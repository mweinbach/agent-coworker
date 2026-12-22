//! `cowork/workspace/fileChanged` producer for the server's workspace.
//!
//! Port of `src/server/runtime/WorkspaceFileChangeMonitor.ts` (wired in `ServerRuntime.ts`): one
//! monitor watches the server's working directory for its whole lifetime, ignores the top-level
//! `.cowork`, `.cowork-trash`, `.git` and `node_modules` trees, debounces raw events per path
//! (25 ms by default), and then publishes the path plus its parent directory. A path that still
//! stats as a file or directory is published as `changed` with its canonical path and
//! [`FileChangeVersion`]; anything else is published as `deleted` with the raw path and a `null`
//! version. The runtime broadcasts each event to every connection with the workspace `cwd`.
//!
//! The `/cowork/fs/rename` and `/cowork/fs/trash` routes emit the same events directly through
//! [`broadcast_workspace_file_changed`] (`webDesktopRoutes.ts` parity), so previews refresh even
//! before the watcher reports the move.
//!
//! Platform notes:
//! - Raw events reach a dedicated worker thread over a channel; the `notify` callback only filters
//!   and forwards, so the watcher's event loop is never blocked by stat calls or broadcasts.
//! - Pure `Access` events (open, read, non-writing close) are dropped in the callback. inotify
//!   reports one for every file open in the tree, and reacting to them is what livelocked the
//!   skill watcher (see `cowork-harness` `extensions/watcher.rs`). A writing close is kept.
//! - On Linux, `notify`'s recursive mode puts an inotify watch on every directory, including
//!   `node_modules` and `.git`, and fails the whole call when one of them cannot be watched. The
//!   monitor instead adds one non-recursive watch per directory, skipping the ignored top-level
//!   trees, and watches directories as they are created or moved in. macOS (FSEvents) and Windows
//!   (`ReadDirectoryChangesW`) watch the whole tree with one handle, so they use recursive mode and
//!   only filter.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TrySendError};
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cowork_config::canonicalize_sync;
use cowork_config::sync::{Condvar, Mutex};
pub use cowork_harness::ooxml::{
    FileChangeVersion, file_change_version_from_metadata, read_file_change_version,
};
use cowork_protocol::{
    JsonRpcLiteNotification, JsonRpcLiteOutbound, WorkspaceFileChangedNotification,
};
use notify::event::{AccessKind, AccessMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::registry::ServerRuntimeState;

/// JSON-RPC notification method carrying [`WorkspaceFileChangeEvent`]s.
/// Opt-out for the workspace watcher (route-emitted `fileChanged` events still fire). Useful for
/// very large workspaces or tight inotify limits, and for tests that assert route ordering.
pub const DISABLE_WORKSPACE_FILE_MONITOR_ENV: &str = "COWORK_DISABLE_WORKSPACE_FILE_MONITOR";
pub const WORKSPACE_FILE_CHANGED_METHOD: &str = "cowork/workspace/fileChanged";

/// Per-path quiet period before a change is published (`debounceMs ?? 25` in the TS monitor).
pub const DEFAULT_WORKSPACE_FILE_CHANGE_DEBOUNCE: Duration = Duration::from_millis(25);

/// Maximum buffered raw `notify` messages between the OS watcher callback and the worker thread.
const MAX_MONITOR_CHANNEL_CAPACITY: usize = 4096;

/// Maximum distinct pending paths retained in the debounce map at once.
const MAX_PENDING_MONITOR_PATHS: usize = 4096;

/// Top-level workspace entries whose subtrees never produce events.
pub const IGNORED_WORKSPACE_DIRECTORIES: [&str; 4] =
    [".cowork", ".cowork-trash", ".git", "node_modules"];

#[cfg(any(target_os = "linux", target_os = "android"))]
const ROOT_RECURSIVE_MODE: RecursiveMode = RecursiveMode::NonRecursive;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const ROOT_RECURSIVE_MODE: RecursiveMode = RecursiveMode::Recursive;

/// `kind` discriminant of a `cowork/workspace/fileChanged` payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceFileChangeKind {
    Changed,
    Deleted,
}

impl WorkspaceFileChangeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Changed => "changed",
            Self::Deleted => "deleted",
        }
    }
}

/// One workspace file change (`WorkspaceFileChangeEvent` in `src/shared/fileVersion.ts`).
///
/// `version` is `Some` exactly when `kind` is [`WorkspaceFileChangeKind::Changed`].
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceFileChangeEvent {
    pub kind: WorkspaceFileChangeKind,
    pub path: PathBuf,
    pub version: Option<FileChangeVersion>,
}

impl WorkspaceFileChangeEvent {
    pub fn changed(path: PathBuf, version: FileChangeVersion) -> Self {
        Self {
            kind: WorkspaceFileChangeKind::Changed,
            path,
            version: Some(version),
        }
    }

    pub fn deleted(path: PathBuf) -> Self {
        Self {
            kind: WorkspaceFileChangeKind::Deleted,
            path,
            version: None,
        }
    }

    /// The `cowork/workspace/fileChanged` notification: `{ cwd, kind, path, version }`.
    pub fn to_notification(&self, cwd: &Path) -> JsonRpcLiteNotification {
        let version = self
            .version
            .as_ref()
            .and_then(|v| serde_json::to_value(v).ok());
        JsonRpcLiteNotification {
            method: WORKSPACE_FILE_CHANGED_METHOD.to_owned(),
            params: Some(
                WorkspaceFileChangedNotification::new(
                    cwd.to_string_lossy().into_owned(),
                    self.kind.as_str(),
                    self.path.to_string_lossy().into_owned(),
                    version,
                )
                .to_json_value(),
            ),
        }
    }
}

/// Broadcasts `event` to every connection allowed to receive workspace control events, tagged
/// with `reported_cwd`: the workspace directory as the server was given it (TS
/// `config.workingDirectory`), not its canonical form. A paired mobile device without the
/// `workspaceSettings` grant never receives workspace file paths; its connection additionally
/// withholds them until its JSON-RPC handshake completes (`mobile_h3::connection`).
pub fn broadcast_workspace_file_changed(
    runtime: &ServerRuntimeState,
    reported_cwd: &Path,
    event: &WorkspaceFileChangeEvent,
) {
    let outbound = JsonRpcLiteOutbound::Notification(event.to_notification(reported_cwd));
    runtime.broadcast_to_all(&outbound);
}

/// Starts the runtime's workspace monitor on `runtime.working_directory`; events carry
/// `reported_cwd` as their `cwd`. The OS watch is armed in the background, so this never delays
/// server startup. A watch that cannot be armed is logged and leaves the monitor stopped; the
/// server runs without file-change events, as `ServerRuntime.ts` does.
pub fn start_for_runtime(
    runtime: &Arc<ServerRuntimeState>,
    reported_cwd: &Path,
) -> Option<WorkspaceFileChangeMonitor> {
    if runtime
        .env
        .get(DISABLE_WORKSPACE_FILE_MONITOR_ENV)
        .is_some_and(|value| matches!(value.trim(), "1" | "true" | "yes"))
    {
        return None;
    }
    let cwd = runtime.working_directory.clone();
    let reported_cwd = reported_cwd.to_path_buf();
    let weak: Weak<ServerRuntimeState> = Arc::downgrade(runtime);
    let started = WorkspaceFileChangeMonitor::start(
        &cwd,
        DEFAULT_WORKSPACE_FILE_CHANGE_DEBOUNCE,
        move |event| {
            if let Some(runtime) = weak.upgrade() {
                broadcast_workspace_file_changed(&runtime, &reported_cwd, &event);
            }
        },
    );
    match started {
        Ok(monitor) => Some(monitor),
        Err(err) => {
            tracing::warn!(
                "[workspace-files] unable to monitor {}: {err}",
                cwd.display()
            );
            None
        }
    }
}

/// Whether `candidate` is inside `cwd` and outside the ignored top-level directories.
pub fn should_monitor_workspace_path(cwd: &Path, candidate: &Path) -> bool {
    let Ok(relative) = candidate.strip_prefix(cwd) else {
        return false;
    };
    match relative.components().next() {
        None => true,
        Some(Component::Normal(first)) => !IGNORED_WORKSPACE_DIRECTORIES
            .iter()
            .any(|name| first == OsStr::new(name)),
        Some(_) => false,
    }
}

enum MonitorMessage {
    Event(notify::Result<Event>),
    Stop,
}

struct MonitorShared {
    stopped: AtomicBool,
    watcher: Mutex<Option<RecommendedWatcher>>,
    ready: Mutex<bool>,
    ready_changed: Condvar,
}

impl MonitorShared {
    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// Marks the monitor stopped and releases the OS watcher; returns whether this call stopped it.
    fn stop_watching(&self) -> bool {
        let first = !self.stopped.swap(true, Ordering::SeqCst);
        drop(self.watcher.lock().take());
        self.mark_ready();
        first
    }

    fn mark_ready(&self) {
        *self.ready.lock() = true;
        self.ready_changed.notify_all();
    }
}

/// Watches one workspace directory and reports debounced [`WorkspaceFileChangeEvent`]s.
///
/// Stopping (explicitly or on drop) releases the OS watcher and joins the worker thread, so no
/// event is delivered after [`WorkspaceFileChangeMonitor::stop`] returns.
pub struct WorkspaceFileChangeMonitor {
    cwd: PathBuf,
    shared: Arc<MonitorShared>,
    control: mpsc::SyncSender<MonitorMessage>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl WorkspaceFileChangeMonitor {
    /// Starts watching `cwd` (canonicalized). `on_change` runs on the monitor's worker thread.
    ///
    /// Returns as soon as the worker thread exists. The OS watch is armed on that thread, because
    /// registering it is a synchronous call into the platform's file-event service (`fseventsd`
    /// on macOS) that can take many seconds when that service is busy, and the caller is server
    /// startup. Use [`Self::wait_until_ready`] to wait for the watch. If it cannot be armed, the
    /// failure is logged and the monitor ends up stopped ([`Self::is_stopped`]).
    pub fn start<F>(cwd: &Path, debounce: Duration, on_change: F) -> notify::Result<Self>
    where
        F: Fn(WorkspaceFileChangeEvent) + Send + 'static,
    {
        let cwd = canonicalize_sync(cwd);
        let (tx, rx) = mpsc::sync_channel::<MonitorMessage>(MAX_MONITOR_CHANNEL_CAPACITY);
        let event_tx = tx.clone();

        let shared = Arc::new(MonitorShared {
            stopped: AtomicBool::new(false),
            watcher: Mutex::new(None),
            ready: Mutex::new(false),
            ready_changed: Condvar::new(),
        });
        let worker = MonitorWorker {
            cwd: cwd.clone(),
            debounce,
            on_change,
            shared: Arc::clone(&shared),
            pending: HashMap::new(),
            pending_overflow_warned: false,
            #[cfg(any(target_os = "linux", target_os = "android"))]
            watch_limit_reached: false,
        };
        let handle = std::thread::Builder::new()
            .name("cowork-workspace-files".to_owned())
            .spawn(move || {
                if worker.arm(event_tx) {
                    worker.run(rx);
                }
            })
            .map_err(notify::Error::io)?;

        Ok(Self {
            cwd,
            shared,
            control: tx,
            worker: Mutex::new(Some(handle)),
        })
    }

    /// The canonical workspace directory being watched.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Waits until the initial watch set is armed (on Linux, after every existing directory has
    /// its own watch). Returns `false` on timeout.
    pub fn wait_until_ready(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut ready = self.shared.ready.lock();
        while !*ready {
            if self
                .shared
                .ready_changed
                .wait_until(&mut ready, deadline)
                .timed_out()
            {
                return *ready;
            }
        }
        true
    }

    pub fn is_stopped(&self) -> bool {
        self.shared.is_stopped()
    }

    /// Stops watching and discards pending (not yet published) changes. Idempotent.
    pub fn stop(&self) {
        // A worker that is still arming the OS watch has delivered nothing and will not: it
        // checks `stopped` when the registration returns and exits. Joining it would make
        // shutdown wait on the same slow platform call that `start` avoids, so let it go.
        let was_armed = *self.shared.ready.lock();
        self.shared.stop_watching();
        // `stop_watching` already set `stopped` with `SeqCst`. Use `try_send` so stopping from
        // inside `on_change` or while the worker is still arming cannot deadlock on a full
        // bounded channel; if the channel is full the worker cannot stay parked in `recv` and
        // will observe `stopped`.
        let _ = self.control.try_send(MonitorMessage::Stop);
        let handle = self.worker.lock().take();
        if let Some(handle) = handle
            && was_armed
            && handle.thread().id() != std::thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for WorkspaceFileChangeMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

/// `Access` events other than a writing close never mutate anything.
fn is_pure_access(kind: &EventKind) -> bool {
    matches!(kind, EventKind::Access(access) if *access != AccessKind::Close(AccessMode::Write))
}

struct MonitorWorker<F> {
    cwd: PathBuf,
    debounce: Duration,
    on_change: F,
    shared: Arc<MonitorShared>,
    /// Path -> publish deadline. A new raw event for a pending path pushes its deadline back.
    pending: HashMap<PathBuf, Instant>,
    pending_overflow_warned: bool,
    #[cfg(any(target_os = "linux", target_os = "android"))]
    watch_limit_reached: bool,
}

impl<F> MonitorWorker<F>
where
    F: Fn(WorkspaceFileChangeEvent),
{
    /// Creates the OS watcher and arms the root watch. Returns `false`, with the monitor stopped,
    /// when the watch could not be armed or the monitor was stopped in the meantime.
    fn arm(&self, event_tx: mpsc::SyncSender<MonitorMessage>) -> bool {
        let cwd_for_log = self.cwd.clone();
        let overflow_warned = AtomicBool::new(false);
        let armed = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(event) = &res
                && is_pure_access(&event.kind)
            {
                return;
            }
            if matches!(
                event_tx.try_send(MonitorMessage::Event(res)),
                Err(TrySendError::Full(_))
            ) && !overflow_warned.swap(true, Ordering::Relaxed)
            {
                tracing::warn!(
                    "[workspace-files] monitor event queue full for {}; dropping excess events",
                    cwd_for_log.display()
                );
            }
        })
        .and_then(|mut watcher| {
            watcher.watch(&self.cwd, ROOT_RECURSIVE_MODE)?;
            Ok(watcher)
        });
        let watcher = match armed {
            Ok(watcher) => watcher,
            Err(err) => {
                if self.shared.stop_watching() {
                    tracing::warn!(
                        "[workspace-files] unable to monitor {}: {err}",
                        self.cwd.display()
                    );
                }
                return false;
            }
        };
        // `stop_watching` sets `stopped` before it takes the watcher under this lock, so either
        // it sees the watcher stored here and drops it, or this sees `stopped` and drops it.
        let mut slot = self.shared.watcher.lock();
        if self.shared.is_stopped() {
            return false;
        }
        *slot = Some(watcher);
        true
    }

    fn run(mut self, rx: mpsc::Receiver<MonitorMessage>) {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let cwd = self.cwd.clone();
            self.watch_directory_tree(&cwd);
        }
        self.shared.mark_ready();

        loop {
            if self.shared.is_stopped() {
                break;
            }
            let received = match self.pending.values().min().copied() {
                Some(deadline) => {
                    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                }
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match received {
                Ok(MonitorMessage::Event(_)) if self.shared.is_stopped() => break,
                Ok(MonitorMessage::Event(Ok(event))) => self.handle_event(event),
                Ok(MonitorMessage::Event(Err(err))) => {
                    // `watcher.on("error", () => this.stop())`.
                    if self.shared.stop_watching() {
                        tracing::warn!(
                            "[workspace-files] stopped monitoring {}: {err}",
                            self.cwd.display()
                        );
                    }
                }
                Ok(MonitorMessage::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.shared.is_stopped() {
                break;
            }
            self.publish_due();
        }
        self.pending.clear();
    }

    fn should_monitor(&self, candidate: &Path) -> bool {
        should_monitor_workspace_path(&self.cwd, candidate)
    }

    fn handle_event(&mut self, event: Event) {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let may_add_directory = matches!(
            event.kind,
            EventKind::Any
                | EventKind::Create(_)
                | EventKind::Modify(notify::event::ModifyKind::Name(_))
        );
        for path in event.paths {
            if !self.should_monitor(&path) {
                continue;
            }
            #[cfg(any(target_os = "linux", target_os = "android"))]
            if may_add_directory
                && path != self.cwd
                && std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir())
            {
                self.watch_directory_tree(&path);
            }
            self.record_pending_path(path, Instant::now() + self.debounce);
        }
    }

    fn record_pending_path(&mut self, path: PathBuf, deadline: Instant) {
        if let Some(existing) = self.pending.get_mut(&path) {
            *existing = deadline;
            return;
        }
        if self.pending.len() >= MAX_PENDING_MONITOR_PATHS {
            if let Some(parent) = path.parent()
                && parent != path
                && self.should_monitor(parent)
                && let Some(existing) = self.pending.get_mut(parent)
            {
                *existing = deadline;
                return;
            }
            if !self.pending_overflow_warned {
                self.pending_overflow_warned = true;
                tracing::warn!(
                    "[workspace-files] pending debounce queue reached {} paths under {}; \
                     dropping excess events",
                    MAX_PENDING_MONITOR_PATHS,
                    self.cwd.display()
                );
            }
            return;
        }
        self.pending.insert(path, deadline);
    }

    fn publish_due(&mut self) {
        let now = Instant::now();
        let mut due: Vec<PathBuf> = self
            .pending
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(path, _)| path.clone())
            .collect();
        if due.is_empty() {
            return;
        }
        due.sort();
        for path in due {
            self.pending.remove(&path);
            self.publish_path_and_parent(&path);
        }
    }

    fn publish_path_and_parent(&self, changed_path: &Path) {
        self.publish_path(changed_path);
        if let Some(parent) = changed_path.parent()
            && parent != changed_path
            && self.should_monitor(parent)
        {
            self.publish_path(parent);
        }
    }

    fn publish_path(&self, changed_path: &Path) {
        if self.shared.is_stopped() {
            return;
        }
        let resolved = canonicalize_sync(changed_path);
        if !self.should_monitor(&resolved) {
            return;
        }
        let event = match std::fs::metadata(&resolved) {
            Ok(meta) if meta.is_file() || meta.is_dir() => WorkspaceFileChangeEvent::changed(
                resolved,
                file_change_version_from_metadata(&meta),
            ),
            _ => WorkspaceFileChangeEvent::deleted(changed_path.to_path_buf()),
        };
        self.emit(event);
    }

    fn emit(&self, event: WorkspaceFileChangeEvent) {
        if self.shared.is_stopped() {
            return;
        }
        // Filesystem monitoring is best-effort and must not take the worker down.
        let _ = catch_unwind(AssertUnwindSafe(|| (self.on_change)(event)));
    }

    /// Adds a non-recursive watch to `root` (unless it is the already-watched workspace root) and
    /// every directory below it, skipping ignored trees and symlinks.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn watch_directory_tree(&mut self, root: &Path) {
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            if self.shared.is_stopped() || self.watch_limit_reached {
                return;
            }
            if !self.should_monitor(&dir) {
                continue;
            }
            if dir != self.cwd {
                let result = match self.shared.watcher.lock().as_mut() {
                    Some(watcher) => watcher.watch(&dir, RecursiveMode::NonRecursive),
                    None => return,
                };
                match result {
                    Ok(()) => {}
                    Err(err) if matches!(err.kind, notify::ErrorKind::MaxFilesWatch) => {
                        self.watch_limit_reached = true;
                        tracing::warn!(
                            "[workspace-files] inotify watch limit reached under {}; \
                             deeper changes will not be reported",
                            self.cwd.display()
                        );
                        return;
                    }
                    // The directory vanished or is unreadable; its siblings are still watched.
                    Err(_) => continue,
                }
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    stack.push(entry.path());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ignores_only_top_level_ignored_directories() {
        let cwd = Path::new("/ws");
        assert!(should_monitor_workspace_path(cwd, Path::new("/ws")));
        assert!(should_monitor_workspace_path(cwd, Path::new("/ws/a.md")));
        assert!(should_monitor_workspace_path(
            cwd,
            Path::new("/ws/src/node_modules/x")
        ));
        assert!(should_monitor_workspace_path(
            cwd,
            Path::new("/ws/.gitignore")
        ));
        for ignored in IGNORED_WORKSPACE_DIRECTORIES {
            assert!(!should_monitor_workspace_path(cwd, &cwd.join(ignored)));
            assert!(!should_monitor_workspace_path(
                cwd,
                &cwd.join(ignored).join("f")
            ));
        }
        assert!(!should_monitor_workspace_path(
            cwd,
            Path::new("/other/a.md")
        ));
        assert!(!should_monitor_workspace_path(cwd, Path::new("/wsx/a.md")));
        assert!(!should_monitor_workspace_path(
            cwd,
            Path::new("/ws/../a.md")
        ));
    }

    #[test]
    fn notification_payload_matches_ts_shape() {
        let version = FileChangeVersion {
            modified_at_ms: 1.5,
            change_time_ms: 2.0,
            size: 3,
            fingerprint: "1:2:1.5:2:3".to_owned(),
        };
        let changed = WorkspaceFileChangeEvent::changed(PathBuf::from("/ws/a.md"), version)
            .to_notification(Path::new("/ws"));
        assert_eq!(changed.method, WORKSPACE_FILE_CHANGED_METHOD);
        assert_eq!(
            changed.params.unwrap(),
            json!({
                "cwd": "/ws",
                "kind": "changed",
                "path": "/ws/a.md",
                "version": {
                    "modifiedAtMs": 1.5,
                    "changeTimeMs": 2.0,
                    "size": 3,
                    "fingerprint": "1:2:1.5:2:3",
                },
            })
        );
        let deleted = WorkspaceFileChangeEvent::deleted(PathBuf::from("/ws/a.md"))
            .to_notification(Path::new("/ws"));
        assert_eq!(
            deleted.params.unwrap(),
            json!({ "cwd": "/ws", "kind": "deleted", "path": "/ws/a.md", "version": null })
        );
    }

    #[test]
    fn drops_pure_access_events_but_keeps_writing_close() {
        assert!(is_pure_access(&EventKind::Access(AccessKind::Open(
            AccessMode::Any
        ))));
        assert!(is_pure_access(&EventKind::Access(AccessKind::Close(
            AccessMode::Read
        ))));
        assert!(!is_pure_access(&EventKind::Access(AccessKind::Close(
            AccessMode::Write
        ))));
        assert!(!is_pure_access(&EventKind::Modify(
            notify::event::ModifyKind::Any
        )));
    }

    #[test]
    fn pending_paths_are_capped_and_refresh_existing_or_parent() {
        let cwd = PathBuf::from("/ws");
        let shared = Arc::new(MonitorShared {
            stopped: AtomicBool::new(false),
            watcher: Mutex::new(None),
            ready: Mutex::new(false),
            ready_changed: Condvar::new(),
        });
        let mut worker = MonitorWorker {
            cwd: cwd.clone(),
            debounce: Duration::from_millis(25),
            on_change: |_| {},
            shared,
            pending: HashMap::new(),
            pending_overflow_warned: false,
            #[cfg(any(target_os = "linux", target_os = "android"))]
            watch_limit_reached: false,
        };
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(1);
        let dir = cwd.join("dir");
        worker.record_pending_path(dir.clone(), t0);
        for i in 1..MAX_PENDING_MONITOR_PATHS {
            worker.record_pending_path(cwd.join(format!("file-{i}")), t0);
        }
        assert_eq!(worker.pending.len(), MAX_PENDING_MONITOR_PATHS);

        let existing = cwd.join("file-1");
        worker.record_pending_path(existing.clone(), t1);
        assert_eq!(worker.pending.len(), MAX_PENDING_MONITOR_PATHS);
        assert_eq!(worker.pending.get(&existing), Some(&t1));

        let child = dir.join("nested.txt");
        worker.record_pending_path(child.clone(), t1);
        assert_eq!(worker.pending.len(), MAX_PENDING_MONITOR_PATHS);
        assert!(!worker.pending.contains_key(&child));
        assert_eq!(worker.pending.get(&dir), Some(&t1));

        let overflow = cwd.join("other/extra.txt");
        worker.record_pending_path(overflow.clone(), t1);
        assert_eq!(worker.pending.len(), MAX_PENDING_MONITOR_PATHS);
        assert!(!worker.pending.contains_key(&overflow));
        assert!(worker.pending_overflow_warned);
    }

    #[test]
    fn worker_exits_when_stopped_with_full_bounded_channel() {
        let (tx, rx) = mpsc::sync_channel::<MonitorMessage>(2);
        for _ in 0..2 {
            tx.try_send(MonitorMessage::Event(Err(notify::Error::io(
                std::io::Error::other("fill"),
            ))))
            .unwrap();
        }
        let shared = Arc::new(MonitorShared {
            stopped: AtomicBool::new(false),
            watcher: Mutex::new(None),
            ready: Mutex::new(false),
            ready_changed: Condvar::new(),
        });
        shared.stop_watching();
        assert!(matches!(
            tx.try_send(MonitorMessage::Stop),
            Err(TrySendError::Full(_))
        ));
        let worker = MonitorWorker {
            cwd: PathBuf::from("/ws"),
            debounce: Duration::from_millis(25),
            on_change: |_| {},
            shared: Arc::clone(&shared),
            pending: HashMap::new(),
            pending_overflow_warned: false,
            #[cfg(any(target_os = "linux", target_os = "android"))]
            watch_limit_reached: false,
        };
        worker.run(rx);
        assert!(shared.is_stopped());
        assert!(matches!(
            tx.try_send(MonitorMessage::Stop),
            Err(TrySendError::Disconnected(_))
        ));
    }
}
