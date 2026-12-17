use std::fs::{self, OpenOptions};
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cowork_config::ConfigError;
use cowork_storage::{FileLockOptions, with_file_lock_sync};
use uuid::Uuid;

use crate::context::{
    ToolError, ToolExecutionContext, ToolResult, assert_visualization_write_path_allowed,
    assert_write_path_allowed, canonicalize_with_missing_tail,
};

mod metadata;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileVersion {
    pub exists: bool,
    pub len: u64,
    pub modified_ns: u128,
    #[cfg(unix)]
    pub ino: u64,
    #[cfg(unix)]
    pub changed: (i64, i64),
    #[cfg(unix)]
    pub dev: u64,
}

/// Stats `path` itself, never a symlink's target (TS `fs.lstat`): a dangling symlink reports
/// `exists: true`, so the mutation reaches the regular-file check and is refused instead of
/// the link being silently replaced by the rename.
pub fn stat_file_version(path: &Path) -> ToolResult<FileVersion> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            let modified_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                Ok(FileVersion {
                    exists: true,
                    len: meta.len(),
                    modified_ns,
                    ino: meta.ino(),
                    changed: (meta.ctime(), meta.ctime_nsec()),
                    dev: meta.dev(),
                })
            }
            #[cfg(not(unix))]
            {
                Ok(FileVersion {
                    exists: true,
                    len: meta.len(),
                    modified_ns,
                })
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(FileVersion {
            exists: false,
            len: 0,
            modified_ns: 0,
            #[cfg(unix)]
            ino: 0,
            #[cfg(unix)]
            changed: (0, 0),
            #[cfg(unix)]
            dev: 0,
        }),
        Err(err) => Err(ToolError::Execution(format!(
            "Failed to stat '{}': {err}",
            path.display()
        ))),
    }
}

pub fn same_file_version(a: &FileVersion, b: &FileVersion) -> bool {
    a == b
}

/// Re-run the write authorization for the originally requested path and make
/// sure it still canonicalizes to the target that was authorized up front.
///
/// Called after every asynchronous gate (approval, lock acquisition), after
/// creating parent directories, and immediately before the atomic rename, so a
/// directory swapped for a symlink while a gate was pending cannot redirect the
/// read, staging file, or publication outside the authorized roots. This
/// mirrors the removed TypeScript `mutationGuard.ts` `assertTargetUnchanged`.
/// It detects changed aliases; it is not a filesystem-wide lock against a
/// directory swap racing the final syscall itself.
fn assert_target_unchanged(
    requested: &Path,
    authorized: &Path,
    ctx: &ToolExecutionContext,
) -> ToolResult<()> {
    assert_target_unchanged_with(requested, authorized, ctx, assert_write_path_allowed)
}

fn assert_target_unchanged_with(
    requested: &Path,
    authorized: &Path,
    ctx: &ToolExecutionContext,
    check_path: fn(&Path, &ToolExecutionContext) -> ToolResult<PathBuf>,
) -> ToolResult<()> {
    let changed = || {
        ToolError::PathDenied(format!(
            "File mutation blocked: path '{}' changed during mutation (was authorized as '{}').",
            requested.display(),
            authorized.display()
        ))
    };
    let rechecked = check_path(requested, ctx)?;
    if rechecked != authorized {
        return Err(changed());
    }
    // The authorized path is canonical; if any existing component of it is now
    // a symlink (or otherwise resolves elsewhere), its spelling changes.
    if canonicalize_with_missing_tail(authorized) != authorized {
        return Err(changed());
    }
    Ok(())
}

/// Re-canonicalize the target's parent directory and require that it is the
/// same real directory as the authorized parent, so the staging file is
/// created there and not behind a swapped-in symlink.
fn assert_parent_unchanged(authorized_parent: &Path) -> ToolResult<PathBuf> {
    let real = fs::canonicalize(authorized_parent).map_err(|e| {
        ToolError::Execution(format!(
            "Failed to resolve parent directory '{}': {e}",
            authorized_parent.display()
        ))
    })?;
    if real != authorized_parent {
        return Err(ToolError::PathDenied(format!(
            "File mutation blocked: parent directory '{}' now resolves to '{}'.",
            authorized_parent.display(),
            real.display()
        )));
    }
    Ok(real)
}

/// Fails with a cancellation error if the turn was stopped. Checked before and
/// after every wait, and immediately before the staged file is published, so a
/// stopped turn never modifies the target. Mirrors `assertCanMutate`'s
/// `abortSignal.throwIfAborted()` in the removed TypeScript `mutationGuard.ts`.
fn assert_not_cancelled(ctx: &ToolExecutionContext, target: &Path) -> ToolResult<()> {
    if ctx.is_cancelled() {
        return Err(ToolError::Execution(format!(
            "File mutation cancelled; '{}' was not modified.",
            target.display()
        )));
    }
    Ok(())
}

/// TS `assertCanMutate(ctx, toolName)` in the removed `mutationGuard.ts`:
/// cancellation, then the task-mutation lock (`before_tool_invocation`, TS
/// `ctx.assertCanMutate(toolName)`), then cancellation again. Code mode can run
/// `write`/`edit` concurrently with `createTask`; task creation may lock the
/// source chat while this mutation waits for approval or another holder's file
/// lock, so the dispatch-time check is stale by the time anything is written.
/// Checked after every wait and immediately before the staged file is published.
pub(crate) fn assert_can_mutate(
    ctx: &ToolExecutionContext,
    tool_name: &str,
    target: &Path,
) -> ToolResult<()> {
    assert_not_cancelled(ctx, target)?;
    ctx.check_before_tool_invocation(tool_name)?;
    assert_not_cancelled(ctx, target)
}

/// Rejects an existing target that is not a regular file before it is opened.
/// Reading a FIFO with no writer (or a device) would block the worker forever.
/// Uses `symlink_metadata` on the canonical target, matching the TypeScript
/// guard's `lstat(...).isFile()`; the canonical path has no symlink components
/// unless one was swapped in, which `assert_target_unchanged` rejects anyway.
fn assert_regular_file(target: &Path) -> ToolResult<fs::Metadata> {
    let meta = fs::symlink_metadata(target).map_err(|e| {
        ToolError::Execution(format!(
            "Failed to read metadata for '{}': {e}",
            target.display()
        ))
    })?;
    if meta.is_dir() {
        return Err(ToolError::InvalidArguments(format!(
            "'{}' is a directory, not a file.",
            target.display()
        )));
    }
    if !meta.is_file() {
        return Err(ToolError::InvalidArguments(format!(
            "File mutation blocked: not a regular file: '{}'.",
            target.display()
        )));
    }
    Ok(meta)
}

/// Total time a mutation waits for the per-file lock.
const MUTATION_LOCK_TIMEOUT_MS: u64 = 15_000;
/// Lock acquisition is attempted in slices this long so a Stop request is
/// noticed while another process holds the lock.
const MUTATION_LOCK_CANCEL_POLL_MS: u64 = 100;

/// Distinguishes lock-acquisition failures (retryable timeouts) from errors
/// raised by the mutation itself.
enum LockedMutationError {
    Lock(ConfigError),
    Tool(ToolError),
}

impl From<ConfigError> for LockedMutationError {
    fn from(err: ConfigError) -> Self {
        Self::Lock(err)
    }
}

impl From<ToolError> for LockedMutationError {
    fn from(err: ToolError) -> Self {
        Self::Tool(err)
    }
}

/// `with_file_lock_sync`, but cancellation-aware: the lock is requested in
/// short slices until it is acquired, the overall timeout elapses, or the turn
/// is cancelled. The callback runs at most once.
pub(crate) fn with_cancellable_file_lock<R>(
    target: &Path,
    lock_root: &Path,
    ctx: &ToolExecutionContext,
    callback: impl FnOnce() -> ToolResult<R>,
) -> ToolResult<R> {
    fs::create_dir_all(lock_root)
        .map_err(|e| ToolError::Execution(format!("Failed to create lock directory: {e}")))?;
    let deadline = Instant::now() + Duration::from_millis(MUTATION_LOCK_TIMEOUT_MS);
    let mut callback = Some(callback);
    loop {
        assert_not_cancelled(ctx, target)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let slice = remaining.min(Duration::from_millis(MUTATION_LOCK_CANCEL_POLL_MS));
        let attempt = with_file_lock_sync(
            target,
            || -> Result<R, LockedMutationError> {
                let callback = callback
                    .take()
                    .expect("file mutation callback runs at most once");
                callback().map_err(LockedMutationError::Tool)
            },
            FileLockOptions {
                acquire_timeout_ms: Some((slice.as_millis() as u64).max(1)),
                retry_delay_ms: Some(10),
                lock_root: Some(lock_root.to_path_buf()),
            },
        );
        match attempt {
            Ok(out) => return Ok(out),
            Err(LockedMutationError::Tool(err)) => return Err(err),
            Err(LockedMutationError::Lock(ConfigError::FileLockTimeout { .. }))
                if callback.is_some() && Instant::now() < deadline => {}
            Err(LockedMutationError::Lock(err)) => return Err(err.into()),
        }
    }
}

pub struct ExistingFileSnapshot {
    pub exists: bool,
    /// The existing file's bytes, as requested by [`ExistingRead`]: the whole file for
    /// [`ExistingRead::Full`], at most the first `n` bytes for [`ExistingRead::Prefix`].
    pub bytes: Option<Vec<u8>>,
    /// True when `bytes` holds only a prefix of a longer file.
    pub bytes_truncated: bool,
    pub permissions: Option<fs::Permissions>,
}

/// How much of an existing target [`with_file_mutation_staged`] reads for the callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExistingRead {
    /// The whole file (`edit`, which rewrites the content it read).
    Full,
    /// At most this many leading bytes (`write`, which only sniffs encoding / line endings and
    /// never needs the rest in memory).
    Prefix(usize),
}

/// What [`with_file_mutation_staged`] publishes over the target.
pub enum StagedContent {
    /// Replace the file with these bytes.
    Replace(Vec<u8>),
    /// Stage a streamed copy of the existing file (none when it does not exist) and append these
    /// bytes, as TS `writeFileAtomic(..., { append: true })` did with `copyFile`, so a large
    /// file is never buffered in memory.
    AppendToExisting(Vec<u8>),
}

/// Reads at most `limit` bytes of the regular file `path` (verified by the caller), reporting
/// whether the file was longer.
fn read_existing(
    mut file: &fs::File,
    path: &Path,
    read: ExistingRead,
) -> ToolResult<(Vec<u8>, bool)> {
    use std::io::Read;
    let read_err = |e: std::io::Error| {
        ToolError::Execution(format!("Failed to read '{}': {e}", path.display()))
    };
    match read {
        ExistingRead::Full => {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).map_err(read_err)?;
            Ok((bytes, false))
        }
        ExistingRead::Prefix(limit) => {
            let mut bytes = Vec::with_capacity(limit.min(1 << 20));
            file.take(limit as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(read_err)?;
            let truncated = bytes.len() > limit;
            bytes.truncate(limit);
            Ok((bytes, truncated))
        }
    }
}

/// Opens an existing target for reading without following a final-component symlink and
/// requires the handle to be a regular file (a FIFO swapped in is opened non-blocking and
/// refused by the handle's `fstat`, never read).
fn open_existing_no_follow(path: &Path) -> std::io::Result<fs::File> {
    let file = crate::fs_tools::open_no_follow(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    crate::fs_tools::restore_blocking_mode(&file);
    Ok(file)
}

/// Coordinates exclusive per-target-file mutations across tasks & processes using
/// `cowork_storage::with_file_lock`, verifying `same_file_version` before staging
/// and immediately before atomic temp-file rename.
///
/// Existing targets must be regular files. Cancellation (`ctx.cancel_rx`) is
/// honoured while waiting for approval or the lock, after the lock is acquired,
/// and immediately before publishing; a cancelled mutation leaves the target
/// untouched. The task-mutation lock for `tool_name` (`write`, `edit`,
/// `webFetch`) is rechecked at the same points, so a chat locked by a task
/// created while this mutation waited never modifies the target.
pub async fn with_file_mutation<F, R>(
    target_path: &Path,
    ctx: &ToolExecutionContext,
    tool_name: &'static str,
    mutate: F,
) -> ToolResult<R>
where
    F: FnOnce(ExistingFileSnapshot) -> ToolResult<(Vec<u8>, R)> + Send + 'static,
    R: Send + 'static,
{
    with_file_mutation_staged(
        target_path,
        ctx,
        tool_name,
        ExistingRead::Full,
        move |snapshot| mutate(snapshot).map(|(bytes, out)| (StagedContent::Replace(bytes), out)),
    )
    .await
}

/// Apply the shared write policy and approval gate, including revalidation after the await.
pub(crate) async fn authorize_file_change(
    target_path: &Path,
    ctx: &ToolExecutionContext,
    tool_name: &str,
) -> ToolResult<PathBuf> {
    authorize_change_with(target_path, ctx, tool_name, assert_write_path_allowed).await
}

/// Same approval and revalidation flow as [`authorize_file_change`], allowing a Quick chat's
/// own `visualizations/` artifact directory under `<cowork_home>/chats/`.
pub(crate) async fn authorize_visualization_change(
    target_path: &Path,
    ctx: &ToolExecutionContext,
    tool_name: &str,
) -> ToolResult<PathBuf> {
    authorize_change_with(
        target_path,
        ctx,
        tool_name,
        assert_visualization_write_path_allowed,
    )
    .await
}

async fn authorize_change_with(
    target_path: &Path,
    ctx: &ToolExecutionContext,
    tool_name: &str,
    check_path: fn(&Path, &ToolExecutionContext) -> ToolResult<PathBuf>,
) -> ToolResult<PathBuf> {
    assert_can_mutate(ctx, tool_name, target_path)?;
    let resolved = check_path(target_path, ctx)?;
    if let Some(handler) = &ctx.approval_handler
        && !ctx.yolo
    {
        let approved = handler
            .approve_file_change(&resolved, None)
            .await
            .map_err(ToolError::Execution)?;
        if !approved {
            return Err(ToolError::Execution(format!(
                "File modification was not approved for '{}'.",
                resolved.display()
            )));
        }
    }

    // The approval prompt is an asynchronous gate: the filesystem may have
    // changed, the turn been stopped, or the chat been locked by a task while
    // it was pending.
    assert_can_mutate(ctx, tool_name, target_path)?;
    assert_target_unchanged_with(target_path, &resolved, ctx, check_path)?;
    Ok(resolved)
}

/// [`with_file_mutation`] with control over how much of the existing file is read
/// ([`ExistingRead`]) and whether the result replaces it or is appended to a streamed copy of it
/// ([`StagedContent`]).
pub async fn with_file_mutation_staged<F, R>(
    target_path: &Path,
    ctx: &ToolExecutionContext,
    tool_name: &'static str,
    read: ExistingRead,
    mutate: F,
) -> ToolResult<R>
where
    F: FnOnce(ExistingFileSnapshot) -> ToolResult<(StagedContent, R)> + Send + 'static,
    R: Send + 'static,
{
    let resolved = authorize_file_change(target_path, ctx, tool_name).await?;

    let lock_root = ctx.lock_root.clone();
    let requested = target_path.to_path_buf();
    let ctx = ctx.clone();

    tokio::task::spawn_blocking(move || {
        with_cancellable_file_lock(&resolved, &lock_root, &ctx, || -> ToolResult<R> {
            // Lock acquisition may have waited; recheck before touching disk.
            assert_can_mutate(&ctx, tool_name, &resolved)?;
            assert_target_unchanged(&requested, &resolved, &ctx)?;
            let parent = resolved.parent().ok_or_else(|| {
                ToolError::InvalidArguments(format!(
                    "Target path '{}' has no parent directory",
                    resolved.display()
                ))
            })?;
            fs::create_dir_all(parent).map_err(|e| {
                ToolError::Execution(format!(
                    "Failed to create parent directory '{}': {e}",
                    parent.display()
                ))
            })?;
            // Creating directories must not have followed a swapped symlink,
            // and the staging file must land in the authorized real parent.
            assert_target_unchanged(&requested, &resolved, &ctx)?;
            let parent = assert_parent_unchanged(parent)?;

            let v_before_read = stat_file_version(&resolved)?;
            let (mut source, existing_bytes, bytes_truncated, permissions) = if v_before_read.exists
            {
                assert_regular_file(&resolved)?;
                let file = open_existing_no_follow(&resolved).map_err(|e| {
                    ToolError::Execution(format!("Failed to open '{}': {e}", resolved.display()))
                })?;
                let perms = file
                    .metadata()
                    .map_err(|e| ToolError::Execution(e.to_string()))?
                    .permissions();
                let (bytes, truncated) = read_existing(&file, &resolved, read)?;
                (Some(file), Some(bytes), truncated, Some(perms))
            } else {
                (None, None, false, None)
            };

            let v_after_read = stat_file_version(&resolved)?;
            if !same_file_version(&v_before_read, &v_after_read) {
                return Err(ToolError::Execution(format!(
                    "Concurrent modification detected while reading '{}'; retry.",
                    resolved.display()
                )));
            }

            let (staged, output) = mutate(ExistingFileSnapshot {
                exists: v_before_read.exists,
                bytes: existing_bytes,
                bytes_truncated,
                permissions,
            })?;

            let tmp_name = format!(
                ".cowork-stage-{}-{}.tmp",
                resolved
                    .file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default(),
                Uuid::new_v4()
            );
            let tmp_path = parent.join(tmp_name);

            let write_res = (|| -> ToolResult<()> {
                let mut opts = OpenOptions::new();
                opts.write(true).create_new(true);
                #[cfg(unix)]
                if source.is_some() {
                    use std::os::unix::fs::OpenOptionsExt;
                    opts.mode(0o600);
                }
                #[cfg(windows)]
                if source.is_some() {
                    use std::os::windows::fs::OpenOptionsExt;
                    use windows_sys::Win32::{
                        Foundation::GENERIC_WRITE, Storage::FileSystem::WRITE_DAC,
                    };
                    opts.access_mode(GENERIC_WRITE | WRITE_DAC).share_mode(0);
                }
                let mut tmp_file = opts.open(&tmp_path).map_err(|e| {
                    ToolError::Execution(format!("Failed to create staging file: {e}"))
                })?;
                if let Some(src) = source.as_ref() {
                    metadata::preserve(src, &tmp_file).map_err(|e| {
                        ToolError::Execution(format!(
                            "Failed to preserve metadata for '{}': {e}",
                            resolved.display()
                        ))
                    })?;
                }
                let new_bytes = match staged {
                    StagedContent::Replace(bytes) => bytes,
                    StagedContent::AppendToExisting(bytes) => {
                        if let Some(src) = source.as_mut() {
                            src.rewind()
                                .and_then(|_| std::io::copy(src, &mut tmp_file))
                                .map_err(|e| {
                                    ToolError::Execution(format!(
                                        "Failed to copy '{}' into the staging file: {e}",
                                        resolved.display()
                                    ))
                                })?;
                        }
                        bytes
                    }
                };
                tmp_file.write_all(&new_bytes).map_err(|e| {
                    ToolError::Execution(format!("Failed to write staging file: {e}"))
                })?;
                drop(source);
                tmp_file.sync_all().map_err(|e| {
                    ToolError::Execution(format!("Failed to sync staging file: {e}"))
                })?;
                drop(tmp_file);

                assert_target_unchanged(&requested, &resolved, &ctx)?;
                assert_parent_unchanged(&parent)?;
                let v_before_rename = stat_file_version(&resolved)?;
                if !same_file_version(&v_before_read, &v_before_rename) {
                    return Err(ToolError::Execution(format!(
                        "File '{}' changed externally before atomic commit; aborting.",
                        resolved.display()
                    )));
                }

                // Last gate before publication: a Stop or task lock that
                // arrived while the mutation was staged must leave the target
                // untouched.
                assert_can_mutate(&ctx, tool_name, &resolved)?;
                metadata::publish(&tmp_path, &resolved, v_before_read.exists).map_err(|e| {
                    ToolError::Execution(format!(
                        "Failed to atomically replace '{}': {e}",
                        resolved.display()
                    ))
                })?;
                Ok(())
            })();

            if write_res.is_err() {
                let _ = fs::remove_file(&tmp_path);
            }
            write_res?;
            Ok(output)
        })
    })
    .await
    .map_err(|e| ToolError::Execution(format!("File mutation worker panicked: {e}")))?
}

#[cfg(test)]
mod staged_read_tests {
    use cowork_config::ProviderName;

    use super::*;

    fn ctx_in(base: &Path) -> (PathBuf, ToolExecutionContext) {
        let home = base.join("home");
        let ws = base.join("ws");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&ws).unwrap();
        let ws = fs::canonicalize(ws).unwrap();
        let ctx = ToolExecutionContext::new_for_tests(
            fs::canonicalize(home).unwrap(),
            ws.clone(),
            ProviderName::Openai,
            "gpt-5.4",
        );
        (ws, ctx)
    }

    /// A prefix read hands the callback at most `n` bytes of a larger file, and an append
    /// publishes the untouched existing bytes (streamed, never handed to the callback) plus the
    /// chunk.
    #[tokio::test]
    async fn prefix_read_is_bounded_and_append_streams_the_existing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let (ws, ctx) = ctx_in(tmp.path());
        let target = ws.join("big.bin");
        let existing: Vec<u8> = (0..3 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
        fs::write(&target, &existing).unwrap();

        let seen = with_file_mutation_staged(
            &target,
            &ctx,
            "write",
            ExistingRead::Prefix(4096),
            |snapshot| {
                let seen = (
                    snapshot.exists,
                    snapshot.bytes.as_ref().map(Vec::len),
                    snapshot.bytes_truncated,
                );
                Ok((StagedContent::AppendToExisting(b"TAIL".to_vec()), seen))
            },
        )
        .await
        .unwrap();
        assert_eq!(seen, (true, Some(4096), true));
        let published = fs::read(&target).unwrap();
        assert_eq!(published.len(), existing.len() + 4);
        assert!(published.starts_with(&existing) && published.ends_with(b"TAIL"));

        // A file no longer than the prefix is handed over whole and not marked truncated.
        let small = ws.join("small.txt");
        fs::write(&small, b"abc").unwrap();
        let seen =
            with_file_mutation_staged(&small, &ctx, "write", ExistingRead::Prefix(3), |snapshot| {
                let seen = (snapshot.bytes.clone(), snapshot.bytes_truncated);
                Ok((StagedContent::Replace(b"new".to_vec()), seen))
            })
            .await
            .unwrap();
        assert_eq!(seen, (Some(b"abc".to_vec()), false));
        assert_eq!(fs::read(&small).unwrap(), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn stat_file_version_does_not_follow_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("dangling");
        std::os::unix::fs::symlink(tmp.path().join("missing"), &link).unwrap();
        assert!(stat_file_version(&link).unwrap().exists);
    }
}
