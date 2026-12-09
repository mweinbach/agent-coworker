//! One desktop process per profile.
//!
//! Two desktop processes on the same `<userData>` directory each keep their own copy of settings
//! and composer drafts, and whichever quits last saves its copy over the other's changes. The
//! first process to start therefore takes an exclusive advisory lock on
//! `<userData>/instance.lock` and holds it until it exits; the OS drops the lock if it crashes,
//! so a stale file never blocks a launch.
//!
//! A later launch finds the lock taken, leaves `<userData>/instance.activate` for the running
//! process, and exits. The running process notices the request and shows its main window.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const LOCK_FILENAME: &str = "instance.lock";
const ACTIVATE_FILENAME: &str = "instance.activate";

/// How often the running process looks for an activation request from a later launch.
const ACTIVATION_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// The outcome of claiming a profile.
pub enum InstanceClaim {
    /// No other process owns the profile; it is this process's for as long as the guard lives.
    Primary(InstanceGuard),
    /// Another process owns the profile.
    AlreadyRunning,
}

/// Ownership of a profile. Dropping it (or exiting) lets the next launch claim the profile.
pub struct InstanceGuard {
    lock: File,
    user_data_dir: PathBuf,
}

impl InstanceGuard {
    /// Consumes a pending activation request from a later launch, if there is one.
    pub fn take_activation_request(&self) -> bool {
        fs::remove_file(self.user_data_dir.join(ACTIVATE_FILENAME)).is_ok()
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        let _ = self.lock.unlock();
    }
}

/// Claims `user_data_dir` for this process without waiting.
pub fn claim(user_data_dir: &Path) -> io::Result<InstanceClaim> {
    fs::create_dir_all(user_data_dir)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(user_data_dir.join(LOCK_FILENAME))?;
    match lock.try_lock() {
        Ok(()) => {
            let guard = InstanceGuard {
                lock,
                user_data_dir: user_data_dir.to_path_buf(),
            };
            // A request left for a process that has since exited is not meant for this one.
            guard.take_activation_request();
            Ok(InstanceClaim::Primary(guard))
        }
        Err(TryLockError::WouldBlock) => Ok(InstanceClaim::AlreadyRunning),
        Err(TryLockError::Error(err)) => Err(err),
    }
}

/// Asks the process that owns `user_data_dir` to show its main window.
pub fn request_activation(user_data_dir: &Path) -> io::Result<()> {
    fs::write(user_data_dir.join(ACTIVATE_FILENAME), b"")
}

fn process_guard() -> &'static Mutex<Option<Arc<InstanceGuard>>> {
    static GUARD: OnceLock<Mutex<Option<Arc<InstanceGuard>>>> = OnceLock::new();
    GUARD.get_or_init(|| Mutex::new(None))
}

fn held_guard() -> Option<Arc<InstanceGuard>> {
    process_guard()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Claims `user_data_dir` for the life of this process. Returns `false` when another process
/// already owns it: that process has been asked to show its window and this one should exit.
///
/// A profile that cannot be locked at all (a read-only or lock-less filesystem) does not stop
/// the app from starting.
pub fn claim_for_process(user_data_dir: &Path) -> bool {
    match claim(user_data_dir) {
        Ok(InstanceClaim::Primary(guard)) => {
            *process_guard().lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(guard));
            true
        }
        Ok(InstanceClaim::AlreadyRunning) => {
            if let Err(err) = request_activation(user_data_dir) {
                eprintln!("[native] could not ask the running Cowork to show its window: {err}");
            }
            false
        }
        Err(err) => {
            eprintln!(
                "[native] could not lock profile `{}`; starting without a single-instance guard: {err}",
                user_data_dir.display()
            );
            true
        }
    }
}

/// Calls `on_activate` whenever a later launch asks this process to show itself, for as long as
/// this process owns its profile. Does nothing when it owns none.
pub fn watch_activation_requests(on_activate: impl Fn() + Send + 'static) {
    if held_guard().is_none() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("cowork-instance-activation".into())
        .spawn(move || {
            while let Some(guard) = held_guard() {
                if guard.take_activation_request() {
                    on_activate();
                }
                drop(guard);
                std::thread::sleep(ACTIVATION_POLL_INTERVAL);
            }
        });
    if let Err(err) = spawned {
        eprintln!("[native] could not watch for later Cowork launches: {err}");
    }
}

/// Gives the profile up ahead of exit, so a process started by this one during shutdown (the
/// relaunch after an update) can claim it.
pub fn release_for_process() {
    let guard = process_guard()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(guard) = guard {
        // The watcher thread may hold another reference for a moment; unlock now regardless.
        let _ = guard.lock.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_primary(claim: &InstanceClaim) -> bool {
        matches!(claim, InstanceClaim::Primary(_))
    }

    #[test]
    fn a_profile_has_one_owner_until_that_owner_lets_go() {
        let profile = tempfile::tempdir().unwrap();
        let first = claim(profile.path()).unwrap();
        assert!(is_primary(&first));

        // A second launch on the same profile is turned away, however often it tries.
        assert!(!is_primary(&claim(profile.path()).unwrap()));
        assert!(!is_primary(&claim(profile.path()).unwrap()));

        // The lock file outliving its owner must not block the next launch.
        drop(first);
        assert!(profile.path().join(LOCK_FILENAME).exists());
        assert!(is_primary(&claim(profile.path()).unwrap()));
    }

    #[test]
    fn separate_profiles_run_side_by_side() {
        let one = tempfile::tempdir().unwrap();
        let two = tempfile::tempdir().unwrap();
        let first = claim(one.path()).unwrap();
        let second = claim(two.path()).unwrap();
        assert!(is_primary(&first));
        assert!(is_primary(&second));
    }

    #[test]
    fn a_profile_directory_that_does_not_exist_yet_is_created_and_claimed() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("fresh").join("Cowork");
        assert!(is_primary(&claim(&profile).unwrap()));
        assert!(profile.join(LOCK_FILENAME).exists());
    }

    #[test]
    fn a_later_launch_reaches_the_owner_exactly_once() {
        let profile = tempfile::tempdir().unwrap();
        let InstanceClaim::Primary(owner) = claim(profile.path()).unwrap() else {
            panic!("first launch owns the profile");
        };
        assert!(!owner.take_activation_request());

        assert!(!is_primary(&claim(profile.path()).unwrap()));
        request_activation(profile.path()).unwrap();
        assert!(owner.take_activation_request());
        assert!(!owner.take_activation_request());
    }

    /// The only test that touches the process-wide guard.
    #[test]
    fn the_process_owner_hears_a_later_launch_and_frees_the_profile_on_release() {
        let profile = tempfile::tempdir().unwrap();
        assert!(claim_for_process(profile.path()));
        // A second launch is told to exit and leaves its request behind.
        assert!(!claim_for_process(profile.path()));

        let (heard_tx, heard_rx) = std::sync::mpsc::channel();
        watch_activation_requests(move || {
            let _ = heard_tx.send(());
        });
        heard_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the owner hears the later launch");

        release_for_process();
        assert!(is_primary(&claim(profile.path()).unwrap()));
        // With the profile given up, the watcher stops and drops its callback.
        assert_eq!(
            heard_rx.recv_timeout(Duration::from_secs(10)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn a_request_left_for_an_exited_owner_does_not_reach_the_next_one() {
        let profile = tempfile::tempdir().unwrap();
        request_activation(profile.path()).unwrap();
        let InstanceClaim::Primary(owner) = claim(profile.path()).unwrap() else {
            panic!("first launch owns the profile");
        };
        assert!(!owner.take_activation_request());
    }
}
