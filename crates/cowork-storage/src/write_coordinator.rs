use std::collections::HashSet;
use std::fs;
use std::future::Future;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

pub(crate) use cowork_config::now_iso;
use cowork_config::sync::Mutex as SyncMutex;
use cowork_config::{FileLockOptions, with_file_lock};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::error::{Result, StorageError};
use crate::hardening::{ensure_private_directory, harden_private_file};

pub const DEFAULT_ACQUIRE_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_RETRY_DELAY_MS: u64 = 50;
pub const DEFAULT_STALE_LOCK_MS: u64 = 30_000;
pub const DEFAULT_HEARTBEAT_MS: u64 = 1_000;

tokio::task_local! {
    static ACTIVE_WRITE_LOCKS: HashSet<PathBuf>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LockOwnerMetadata {
    pid: u32,
    started_at: String,
    updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    owner_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SessionDbWriteCoordinatorOptions {
    pub root_dir: PathBuf,
    pub acquire_timeout_ms: Option<u64>,
    pub retry_delay_ms: Option<u64>,
    pub stale_lock_ms: Option<u64>,
    pub heartbeat_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDbWriteLockDiagnostics {
    pub wait_count: u64,
    pub timeout_count: u64,
    pub sqlite_lock_error_count: u64,
    pub stale_recovery_count: u64,
    pub last_wait_ms: u64,
    pub max_wait_ms: u64,
}

/// Cross-process write lock coordinator compatible with `src/server/sessionDb/writeCoordinator.ts`.
///
/// Acquires `<rootDir>/locks/session-db-write.lock` (`0700`) and writes `owner.json` (`0600`)
/// containing `{ pid, ownerId, operation, startedAt, updatedAt }`.
pub struct SessionDbWriteCoordinator {
    lock_root_dir: PathBuf,
    lock_dir: PathBuf,
    owner_file_path: PathBuf,
    acquire_timeout_ms: u64,
    retry_delay_ms: u64,
    stale_lock_ms: u64,
    heartbeat_ms: u64,
    local_mutex: AsyncMutex<()>,
    diagnostics: Arc<SyncMutex<SessionDbWriteLockDiagnostics>>,
}

impl SessionDbWriteCoordinator {
    pub fn new(opts: SessionDbWriteCoordinatorOptions) -> Self {
        let lock_root_dir = opts.root_dir.join("locks");
        let lock_dir = lock_root_dir.join("session-db-write.lock");
        let owner_file_path = lock_dir.join("owner.json");
        Self {
            lock_root_dir,
            lock_dir,
            owner_file_path,
            acquire_timeout_ms: opts
                .acquire_timeout_ms
                .unwrap_or(DEFAULT_ACQUIRE_TIMEOUT_MS),
            retry_delay_ms: opts.retry_delay_ms.unwrap_or(DEFAULT_RETRY_DELAY_MS).max(1),
            stale_lock_ms: opts.stale_lock_ms.unwrap_or(DEFAULT_STALE_LOCK_MS),
            heartbeat_ms: opts.heartbeat_ms.unwrap_or(DEFAULT_HEARTBEAT_MS).max(50),
            local_mutex: AsyncMutex::new(()),
            diagnostics: Arc::new(SyncMutex::new(SessionDbWriteLockDiagnostics::default())),
        }
    }

    pub fn owns_current_context(&self) -> bool {
        ACTIVE_WRITE_LOCKS
            .try_with(|locks| locks.contains(&self.lock_dir))
            .unwrap_or(false)
    }

    pub fn diagnostics(&self) -> SessionDbWriteLockDiagnostics {
        *self.diagnostics.lock()
    }

    pub async fn run_exclusive<T, F, Fut>(&self, operation: &str, callback: F) -> Result<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        if self.owns_current_context() {
            return callback().await;
        }

        let _local_guard = self.local_mutex.lock().await;
        let _handle = self.acquire(operation).await?;

        let mut next_locks = ACTIVE_WRITE_LOCKS
            .try_with(|locks| locks.clone())
            .unwrap_or_default();
        next_locks.insert(self.lock_dir.clone());

        let outcome = ACTIVE_WRITE_LOCKS.scope(next_locks, callback()).await;
        if let Err(ref err) = outcome
            && err.is_database_locked()
        {
            self.diagnostics.lock().sqlite_lock_error_count += 1;
        }

        outcome
    }

    async fn acquire(&self, operation: &str) -> Result<AcquiredLockHandle> {
        ensure_private_directory(&self.lock_root_dir)?;

        let started = Instant::now();
        let mut stale_recoveries: u64 = 0;

        loop {
            let owner = make_owner_metadata(operation);
            match create_lock_dir(&self.lock_dir) {
                Ok(()) => {
                    if let Err(err) = write_owner_metadata(&self.owner_file_path, &owner) {
                        // Only remove an empty directory so we can never clobber another writer's
                        // populated lock directory if a race ever occurred.
                        let _ = fs::remove_dir(&self.lock_dir);
                        return Err(err);
                    }

                    let waited_ms = started.elapsed().as_millis() as u64;
                    if waited_ms > 0 || stale_recoveries > 0 {
                        self.record_wait(waited_ms, stale_recoveries);
                    }

                    let owner = Arc::new(SyncMutex::new(Some(owner)));
                    let heartbeat = self.spawn_heartbeat(Arc::clone(&owner));
                    return Ok(AcquiredLockHandle {
                        lock_dir: self.lock_dir.clone(),
                        owner_file_path: self.owner_file_path.clone(),
                        owner,
                        heartbeat,
                    });
                }
                Err(err) if is_contention_io_error(&err) => {
                    if err.kind() == std::io::ErrorKind::AlreadyExists {
                        match self.try_recover_stale_lock(operation).await? {
                            StaleRecoveryOutcome::Acquired(handle) => {
                                stale_recoveries += 1;
                                let waited_ms = started.elapsed().as_millis() as u64;
                                self.record_wait(waited_ms, stale_recoveries);
                                return Ok(handle);
                            }
                            StaleRecoveryOutcome::Cleared => {
                                stale_recoveries += 1;
                                continue;
                            }
                            StaleRecoveryOutcome::NotStale => {}
                        }
                    }

                    let waited_ms = started.elapsed().as_millis() as u64;
                    if waited_ms >= self.acquire_timeout_ms {
                        let blocking = read_owner_metadata(&self.owner_file_path);
                        let details = if let Some(b) = blocking {
                            format!(
                                "; blocking owner pid={} operation={:?} startedAt={} updatedAt={}",
                                b.pid,
                                b.operation.as_deref().unwrap_or("unknown"),
                                b.started_at,
                                b.updated_at
                            )
                        } else {
                            String::new()
                        };
                        self.record_wait(waited_ms, stale_recoveries);
                        self.diagnostics.lock().timeout_count += 1;
                        return Err(StorageError::LockTimeout {
                            operation: operation.to_string(),
                            waited_ms,
                            details,
                        });
                    }

                    tokio::time::sleep(Duration::from_millis(self.retry_delay_ms)).await;
                }
                Err(err) => return Err(StorageError::Io(err)),
            }
        }
    }

    /// Serializes stale-lock inspection and takeover across processes using `with_file_lock`
    /// so two contending processes can never both observe a dead lock and have the slower one
    /// delete the winner's newly created live lock directory.
    async fn try_recover_stale_lock(&self, operation: &str) -> Result<StaleRecoveryOutcome> {
        // Fast path: avoid opening a recovery lock file on ordinary live-owner contention.
        if let Some(owner) = read_owner_metadata(&self.owner_file_path) {
            if process_alive(owner.pid) {
                return Ok(StaleRecoveryOutcome::NotStale);
            }
        } else if let Ok(meta) = fs::metadata(&self.lock_dir)
            && let Ok(modified) = meta.modified()
            && let Ok(age) = SystemTime::now().duration_since(modified)
            && (age.as_millis() as u64) < self.stale_lock_ms
        {
            return Ok(StaleRecoveryOutcome::NotStale);
        }

        let recovery_target = self.lock_root_dir.join("session-db-write.recovery");
        let lock_dir = self.lock_dir.clone();
        let owner_file_path = self.owner_file_path.clone();
        let stale_lock_ms = self.stale_lock_ms;
        let operation_owned = operation.to_string();

        let lock_res = with_file_lock(
            &recovery_target,
            || async {
                let is_stale = if let Some(owner) = read_owner_metadata(&owner_file_path) {
                    // A stalled heartbeat is NOT proof that a live writer released its lock!
                    !process_alive(owner.pid)
                } else {
                    match fs::metadata(&lock_dir) {
                        Ok(meta) => meta
                            .modified()
                            .ok()
                            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
                            .is_some_and(|age| {
                                age.as_millis() as u64 >= stale_lock_ms
                                    && read_owner_metadata(&owner_file_path).is_none()
                            }),
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                            return Ok::<_, StorageError>(None);
                        }
                        Err(_) => false,
                    }
                };

                if !is_stale {
                    return Ok(None);
                }

                // Atomically move the stale lock directory out of the way before removing it so
                // deletion cannot race with another writer creating a fresh `lock_dir`.
                let trash_dir = lock_dir.with_extension(format!("stale.{}", Uuid::new_v4()));
                match fs::rename(&lock_dir, &trash_dir) {
                    Ok(()) => {
                        let _ = fs::remove_dir_all(&trash_dir);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        return Ok(None);
                    }
                    Err(_) => {
                        // Fallback if rename fails on a non-empty dir on some FS: re-verify dead
                        // before removing.
                        if let Some(owner) = read_owner_metadata(&owner_file_path)
                            && process_alive(owner.pid)
                        {
                            return Ok(None);
                        }
                        let _ = fs::remove_dir_all(&lock_dir);
                    }
                }

                // Attempt to claim the freshly freed lock dir while still holding the recovery
                // mutex so a second recovering process sees our live `owner.json` immediately.
                let new_owner = make_owner_metadata(&operation_owned);
                match create_lock_dir(&lock_dir) {
                    Ok(()) => {
                        if let Err(err) = write_owner_metadata(&owner_file_path, &new_owner) {
                            let _ = fs::remove_dir(&lock_dir);
                            return Err(err);
                        }
                        Ok(Some(Some(new_owner)))
                    }
                    Err(err) if is_contention_io_error(&err) => Ok(Some(None)),
                    Err(err) => Err(StorageError::Io(err)),
                }
            },
            FileLockOptions {
                acquire_timeout_ms: Some(self.acquire_timeout_ms.clamp(50, 5_000)),
                retry_delay_ms: Some(self.retry_delay_ms.min(25)),
                lock_root: Some(self.lock_root_dir.join("files")),
            },
        )
        .await;

        match lock_res {
            Ok(Some(Some(owner))) => {
                let owner = Arc::new(SyncMutex::new(Some(owner)));
                let heartbeat = self.spawn_heartbeat(Arc::clone(&owner));
                Ok(StaleRecoveryOutcome::Acquired(AcquiredLockHandle {
                    lock_dir: self.lock_dir.clone(),
                    owner_file_path: self.owner_file_path.clone(),
                    owner,
                    heartbeat,
                }))
            }
            Ok(Some(None)) => Ok(StaleRecoveryOutcome::Cleared),
            Ok(None) | Err(_) => Ok(StaleRecoveryOutcome::NotStale),
        }
    }

    fn record_wait(&self, waited_ms: u64, stale_recoveries: u64) {
        let mut diag = self.diagnostics.lock();
        diag.wait_count += 1;
        diag.stale_recovery_count += stale_recoveries;
        diag.last_wait_ms = waited_ms;
        diag.max_wait_ms = diag.max_wait_ms.max(waited_ms);
    }

    fn spawn_heartbeat(&self, owner: Arc<SyncMutex<Option<LockOwnerMetadata>>>) -> JoinHandle<()> {
        let owner_path = self.owner_file_path.clone();
        let interval_ms = self.heartbeat_ms;
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(interval_ms));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let mut guard = owner.lock();
                let Some(owner) = guard.as_mut() else { break };
                owner.updated_at = now_iso();
                let _ = write_owner_metadata(&owner_path, owner);
            }
        })
    }
}

enum StaleRecoveryOutcome {
    Acquired(AcquiredLockHandle),
    Cleared,
    NotStale,
}

struct AcquiredLockHandle {
    lock_dir: PathBuf,
    owner_file_path: PathBuf,
    owner: Arc<SyncMutex<Option<LockOwnerMetadata>>>,
    heartbeat: JoinHandle<()>,
}

impl Drop for AcquiredLockHandle {
    fn drop(&mut self) {
        self.heartbeat.abort();
        // An already-running heartbeat must finish before another writer can claim this path.
        let Some(owner) = self.owner.lock().take() else {
            return;
        };
        // Only remove `lock_dir` if `owner.json` is present and matches OUR exact `owner_id`.
        // If `owner.json` is missing (e.g., a racing winner created `lock_dir` and has not yet
        // finished writing its `owner.json`) or names another owner, NEVER delete `lock_dir`.
        let Some(live) = read_owner_metadata(&self.owner_file_path) else {
            return;
        };
        if live.owner_id != owner.owner_id {
            return;
        }
        let release_dir = self
            .lock_dir
            .with_extension(format!("release.{}", Uuid::new_v4()));
        if fs::rename(&self.lock_dir, &release_dir).is_ok() {
            let _ = fs::remove_dir_all(&release_dir);
        } else if read_owner_metadata(&self.owner_file_path)
            .is_some_and(|cur| cur.owner_id == owner.owner_id)
        {
            let _ = fs::remove_dir_all(&self.lock_dir);
        }
    }
}

fn create_lock_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    fs::create_dir(path)
}

fn is_contention_io_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied
    )
}

fn make_owner_metadata(operation: &str) -> LockOwnerMetadata {
    let at = now_iso();
    LockOwnerMetadata {
        pid: std::process::id(),
        started_at: at.clone(),
        updated_at: at,
        owner_id: Some(Uuid::new_v4().to_string()),
        operation: Some(operation.to_string()),
    }
}

fn write_owner_metadata(owner_path: &Path, owner: &LockOwnerMetadata) -> Result<()> {
    let payload = format!("{}\n", serde_json::to_string_pretty(owner)?);
    let parent = owner_path
        .parent()
        .ok_or_else(|| StorageError::InvalidPath("owner.json has no parent directory".into()))?;
    // Write to a sibling temp file with 0o600 and atomically rename into place. This guarantees:
    // 1. Readers never observe a truncated 0-byte or partial `owner.json` during heartbeats.
    // 2. Adding/renaming an entry inside `lock_dir` refreshes `lock_dir`'s mtime on POSIX.
    // 3. We do NOT recreate `lock_dir` if it was already removed.
    let tmp_path = parent.join(format!(".owner.{}.tmp", Uuid::new_v4().simple()));
    let mut open_opts = fs::OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    open_opts.mode(0o600);
    let mut file = open_opts.open(&tmp_path)?;
    if let Err(err) = file
        .write_all(payload.as_bytes())
        .and_then(|()| file.flush())
    {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    drop(file);
    harden_private_file(&tmp_path);
    if let Err(err) = fs::rename(&tmp_path, owner_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    harden_private_file(owner_path);
    Ok(())
}

fn read_owner_metadata(owner_path: &Path) -> Option<LockOwnerMetadata> {
    let raw = fs::read_to_string(owner_path).ok()?;
    let parsed: LockOwnerMetadata = serde_json::from_str(&raw).ok()?;
    if parsed.pid == 0 || parsed.started_at.is_empty() || parsed.updated_at.is_empty() {
        return None;
    }
    Some(parsed)
}

pub fn process_alive(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    #[cfg(unix)]
    {
        // SAFETY: kill(pid, 0) sends no signal and only probes process existence/permission.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if rc == 0 {
            return true;
        }
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        errno != libc::ESRCH
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE,
        };
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: plain Win32 calls; the handle is closed before returning.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                // A process we may not query still exists; any other failure (notably
                // ERROR_INVALID_PARAMETER) means there is no such PID.
                return GetLastError() == ERROR_ACCESS_DENIED;
            }
            let mut exit_code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut exit_code);
            CloseHandle(handle);
            // A handle can outlive the process; only STILL_ACTIVE means it is running.
            ok == 0 || exit_code == STILL_ACTIVE as u32
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        true
    }
}
