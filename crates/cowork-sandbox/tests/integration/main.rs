use std::sync::OnceLock;

use tokio::sync::RwLock;

// bwrap re-executes the current binary as `__sandbox-exec --linux-seccomp`; dispatch it pre-libtest.
cowork_sandbox::install_sandbox_exec_test_hook!();

/// Serializes tests that reset/poison process-global backend detection caches against tests that
/// probe live OS sandbox backends.
pub(crate) fn detection_cache_lock() -> &'static RwLock<()> {
    static LOCK: OnceLock<RwLock<()>> = OnceLock::new();
    LOCK.get_or_init(|| RwLock::new(()))
}

mod backends_and_seccomp;
mod blood_interop;
mod credential_read_deny;
mod policy_and_floors;
#[cfg(unix)]
mod protected_metadata_symlinks;
mod protected_paths_cache;
#[cfg(unix)]
mod runner_background_pipe_holder;
#[cfg(unix)]
mod runner_overflow_and_precancel;
mod sandbox_exec_cli_credential_deny;
#[cfg(target_os = "macos")]
mod seatbelt_live_macos;
