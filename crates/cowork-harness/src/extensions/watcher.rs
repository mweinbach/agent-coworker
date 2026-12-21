use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};

use chrono::Utc;
use cowork_config::sync::Mutex;
use cowork_config::{
    FileLockOptions, file_lock_root_for_cowork_home, harden_private_file_sync, with_file_lock_sync,
    write_text_file_atomic,
};
use notify::event::{AccessKind, AccessMode};
use notify::{Event, EventKind, PathOp, RecommendedWatcher, Watcher};

use crate::extensions::types::SkillMutationSignal;

/// Watches the skill, plugin and marketplace directories and reports each mutation as a revision.
///
/// The OS watcher lives on a dedicated registrar thread. Adding a watch is a synchronous call
/// into the platform's file-event service (`fseventsd` on macOS) that can take many seconds when
/// that service is busy, and [`SkillMutationBus::watch_dir`] is reached from request handlers, so
/// it only queues the directory and returns.
pub struct SkillMutationBus {
    user_cowork_dir: PathBuf,
    revision: Arc<AtomicU64>,
    last_token: Arc<Mutex<Option<String>>>,
    stopped: Arc<AtomicBool>,
    watched_dirs: Mutex<BTreeSet<PathBuf>>,
    /// Feeds the registrar thread, which owns the OS watcher. `None` once stopped.
    watch_requests: Mutex<Option<mpsc::Sender<PathOp>>>,
    callback: Arc<dyn Fn(u64) + Send + Sync>,
}

impl SkillMutationBus {
    pub fn start<F>(
        user_cowork_dir: &Path,
        initial_dirs: &[PathBuf],
        on_change: F,
    ) -> Result<Arc<Self>, String>
    where
        F: Fn(u64) + Send + Sync + 'static,
    {
        fs::create_dir_all(user_cowork_dir.join("locks"))
            .map_err(|e| format!("failed creating locks dir: {e}"))?;

        let (initial_token, initial_num) = read_signal_state(user_cowork_dir);
        let revision = Arc::new(AtomicU64::new(initial_num));
        let last_token = Arc::new(Mutex::new(initial_token));
        let stopped = Arc::new(AtomicBool::new(false));
        let callback: Arc<dyn Fn(u64) + Send + Sync> = Arc::new(on_change);

        let rev_for_watcher = Arc::clone(&revision);
        let token_for_watcher = Arc::clone(&last_token);
        let stopped_for_watcher = Arc::clone(&stopped);
        let cb_for_watcher = Arc::clone(&callback);
        let user_dir_for_watcher = user_cowork_dir.to_path_buf();

        let watcher = notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
            if stopped_for_watcher.load(Ordering::SeqCst) {
                return;
            }
            let Ok(event) = res else {
                return;
            };
            // Linux inotify reports opens/reads/non-writing closes as `Access` events. They never
            // mutate skills, and reacting to them would self-trigger: `read_signal_state` below
            // opens `shared-skill-mutation.json`, which emits another `Access(Open)` and livelocks
            // the notify event loop. Only a writing close carries a mutation.
            if let EventKind::Access(kind) = event.kind
                && kind != AccessKind::Close(AccessMode::Write)
            {
                return;
            }
            let is_signal_only = !event.paths.is_empty()
                && event.paths.iter().all(|p| {
                    p.file_name()
                        .map(|n| n.to_string_lossy() == "shared-skill-mutation.json")
                        .unwrap_or(false)
                });
            let relevant = event.paths.iter().any(|p| {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default();
                if name.ends_with(".lock")
                    || name.ends_with(".sqlite")
                    || name.ends_with("-wal")
                    || name.ends_with("-shm")
                    || name.starts_with(".incoming-")
                    || name.contains(".tmp.")
                {
                    return false;
                }
                name == "shared-skill-mutation.json"
                    || name == "SKILL.md"
                    || name == "openai.yaml"
                    || name == "plugin.json"
                    || name == "plugins.json"
                    || name == "marketplaces.json"
                    || name == ".mcp.json"
                    || p.components().any(|c| {
                        let s = c.as_os_str().to_string_lossy();
                        s == "skills" || s == "disabled-skills" || s == "plugins"
                    })
            });
            if !relevant {
                return;
            }
            let (disk_tok, disk_rev) = read_signal_state(&user_dir_for_watcher);
            if is_signal_only && let Some(ref dt) = disk_tok {
                let mut guard = token_for_watcher.lock();
                if guard.as_deref() == Some(dt.as_str()) {
                    return;
                }
                *guard = Some(dt.clone());
            } else if let Some(dt) = disk_tok {
                *token_for_watcher.lock() = Some(dt);
            }
            let next = rev_for_watcher
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |cur| {
                    Some(cur.max(disk_rev).saturating_add(1))
                })
                .map(|prev| prev.max(disk_rev).saturating_add(1))
                .unwrap_or(1);
            (cb_for_watcher)(next);
        })
        .map_err(|e| format!("failed starting skill notify watcher: {e}"))?;

        let (watch_tx, watch_rx) = mpsc::channel::<PathOp>();
        let stopped_for_registrar = Arc::clone(&stopped);
        std::thread::Builder::new()
            .name("cowork-skill-watcher".to_owned())
            .spawn(move || run_watch_registrar(watcher, &watch_rx, &stopped_for_registrar))
            .map_err(|e| format!("failed starting skill watcher thread: {e}"))?;

        let bus = Arc::new(Self {
            user_cowork_dir: user_cowork_dir.to_path_buf(),
            revision,
            last_token,
            stopped,
            watched_dirs: Mutex::new(BTreeSet::new()),
            watch_requests: Mutex::new(Some(watch_tx)),
            callback,
        });

        bus.watch_dir(user_cowork_dir);
        bus.watch_dir(&user_cowork_dir.join("locks"));
        bus.watch_dir(&user_cowork_dir.join("skills"));
        bus.watch_dir(&user_cowork_dir.join("disabled-skills"));
        bus.watch_dir(&user_cowork_dir.join("plugins"));
        for d in initial_dirs {
            bus.watch_dir(d);
        }

        Ok(bus)
    }

    pub fn watch_workspace(&self, workspace_dir: &Path) {
        self.watch_dir(&workspace_dir.join(".cowork/skills"));
        self.watch_dir(&workspace_dir.join(".cowork/disabled-skills"));
        self.watch_dir(&workspace_dir.join(".cowork/plugins"));
        self.watch_dir(&workspace_dir.join(".agents/skills"));
        self.watch_dir(&workspace_dir.join(".claude/skills"));
    }

    /// Queues `dir` (or its parent, when `dir` does not exist yet) to be watched. Returns at once;
    /// the registrar thread arms the watch.
    pub fn watch_dir(&self, dir: &Path) {
        let target = if dir.exists() {
            dir.to_path_buf()
        } else if let Some(parent) = dir.parent().filter(|p| p.exists()) {
            parent.to_path_buf()
        } else {
            return;
        };
        let mut set = self.watched_dirs.lock();
        if !set.insert(target.clone()) {
            return;
        }
        if let Some(requests) = self.watch_requests.lock().as_ref() {
            let op = if target == self.user_cowork_dir {
                PathOp::watch_non_recursive(target)
            } else {
                PathOp::watch_recursive(target)
            };
            let _ = requests.send(op);
        }
    }

    /// Atomically bumps `shared-skill-mutation.json` (in both `<userCoworkDir>` and `<userCoworkDir>/locks`)
    /// and notifies local subscribers immediately.
    pub fn publish_mutation(&self) -> Result<u64, String> {
        let primary = self.user_cowork_dir.join("shared-skill-mutation.json");
        let mirror = self
            .user_cowork_dir
            .join("locks/shared-skill-mutation.json");
        let lock_root = file_lock_root_for_cowork_home(&self.user_cowork_dir);
        let user_dir = self.user_cowork_dir.clone();

        let (next_rev, next_tok) =
            with_file_lock_sync::<(u64, String), cowork_config::ConfigError, _>(
                &primary,
                || {
                    let (_, current) = read_signal_state(&user_dir);
                    let next = current
                        .max(self.revision.load(Ordering::SeqCst))
                        .saturating_add(1);
                    let rev_str = next.to_string();
                    let signal = SkillMutationSignal {
                        revision: rev_str.clone(),
                        pid: std::process::id(),
                        at: Utc::now().to_rfc3339(),
                    };
                    let serialized = format!(
                        "{}\n",
                        serde_json::to_string_pretty(&signal).unwrap_or_else(|_| "{}".to_owned())
                    );
                    write_text_file_atomic(&primary, &serialized, Some(0o600))?;
                    harden_private_file_sync(&primary);
                    write_text_file_atomic(&mirror, &serialized, Some(0o600))?;
                    harden_private_file_sync(&mirror);
                    Ok((next, rev_str))
                },
                FileLockOptions {
                    lock_root: Some(lock_root),
                    ..Default::default()
                },
            )
            .map_err(|e| format!("failed writing shared-skill-mutation.json: {e}"))?;

        *self.last_token.lock() = Some(next_tok);
        self.revision.fetch_max(next_rev, Ordering::SeqCst);
        (self.callback)(next_rev);
        Ok(next_rev)
    }

    pub fn current_revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// Stops reporting mutations. The registrar thread sees its channel close, releases the OS
    /// watcher and exits; this does not wait for it.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        *self.watch_requests.lock() = None;
    }
}

/// Owns the OS watcher and applies queued watch requests until the bus is stopped or dropped.
///
/// Everything queued is applied as one batch, so the FSEvents backend rebuilds its stream once
/// rather than once per directory. A directory that cannot be watched is skipped, as before.
fn run_watch_registrar(
    mut watcher: RecommendedWatcher,
    requests: &mpsc::Receiver<PathOp>,
    stopped: &AtomicBool,
) {
    while let Ok(first) = requests.recv() {
        let mut batch = vec![first];
        batch.extend(requests.try_iter());
        while !batch.is_empty() && !stopped.load(Ordering::SeqCst) {
            let attempted = batch.len();
            match watcher.update_paths(batch) {
                Ok(()) => break,
                // Carry on with what was not attempted, unless the failure made no progress.
                Err(err) if err.remaining.len() < attempted => batch = err.remaining,
                Err(_) => break,
            }
        }
    }
}

fn read_signal_state(user_cowork_dir: &Path) -> (Option<String>, u64) {
    for candidate in [
        user_cowork_dir.join("shared-skill-mutation.json"),
        user_cowork_dir.join("locks/shared-skill-mutation.json"),
    ] {
        if let Ok(raw) = fs::read_to_string(candidate)
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        {
            if let Some(s) = val.get("revision").and_then(serde_json::Value::as_str) {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    let num = trimmed.parse::<u64>().unwrap_or(1);
                    return (Some(trimmed.to_owned()), num);
                }
            } else if let Some(n) = val.get("revision").and_then(serde_json::Value::as_u64) {
                return (Some(n.to_string()), n);
            }
        }
    }
    (None, 0)
}
