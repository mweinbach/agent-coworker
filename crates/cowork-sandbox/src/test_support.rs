//! Support for integration tests that launch a real OS sandbox under `cargo test`.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::ExitStatus;

/// Set in the process [`rerun_test_outside_cargo_environment`] starts, so that process runs the
/// test instead of starting itself again.
const OUTSIDE_CARGO_ENV: &str = "COWORK_SANDBOX_TEST_OUTSIDE_CARGO";

/// `path` without the entries that are `dir` or inside it, compared without regard to case.
fn without_entries_under(path: &OsStr, dir: &Path) -> OsString {
    let dir = dir.to_string_lossy().to_lowercase();
    let dir = dir.trim_end_matches(['/', '\\']);
    let kept = std::env::split_paths(path).filter(|entry| {
        let entry = entry.to_string_lossy().to_lowercase();
        match entry.strip_prefix(dir) {
            Some(rest) => !(rest.is_empty() || rest.starts_with(['/', '\\'])),
            None => true,
        }
    });
    std::env::join_paths(kept).unwrap_or_else(|_| path.to_owned())
}

/// Runs the named test of the calling test binary again in a fresh process, started from the
/// temporary folder and without cargo's own `PATH` entries, and returns how that run ended.
/// Returns `None` when this process already is that second run, which then runs the test body:
///
/// ```ignore
/// if let Some(status) = rerun_test_outside_cargo_environment("my_test") {
///     assert!(status.success(), "{status}");
///     return;
/// }
/// ```
///
/// `cargo test` starts a test binary in its crate folder and puts its build-output folders at
/// the front of `PATH`. The Windows sandbox takes tool folders from `PATH` into its policy, and
/// on a host where the checkout is on a volume it cannot apply policy to (ReFS on the Windows
/// arm64 CI runners) it refuses the whole launch for one existing path there
/// (`CreateProcessSecurityEnvironment failed (HRESULT = 0x8007000F)`). A fresh process without
/// those entries is accepted, with the program file still on that volume. The app is never
/// started with cargo's folders on `PATH`, so a test of the real sandbox runs in such a process.
pub fn rerun_test_outside_cargo_environment(test_name: &str) -> Option<ExitStatus> {
    if std::env::var_os(OUTSIDE_CARGO_ENV).is_some() {
        return None;
    }
    let exe = std::env::current_exe().expect("current_exe");
    let path = std::env::var_os("PATH").unwrap_or_default();
    // `<target>/<profile>/deps/<test>`: cargo's entries are all under `<target>/<profile>`.
    let path = match exe.parent().and_then(Path::parent) {
        Some(cargo_output) => without_entries_under(&path, cargo_output),
        None => path,
    };
    let status = std::process::Command::new(&exe)
        .args(["--exact", test_name, "--nocapture"])
        .env(OUTSIDE_CARGO_ENV, "1")
        .env("PATH", path)
        .current_dir(std::env::temp_dir())
        .status()
        .expect("start the test again outside cargo's environment");
    Some(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn cargo_output_folders_are_dropped_from_path_and_the_rest_keep_their_order() {
        let root = std::env::temp_dir();
        let output = root.join("checkout").join("target").join("debug");
        let entries: Vec<PathBuf> = vec![
            output.join("build").join("zstd-sys-1").join("out"),
            output.join("deps"),
            output.clone(),
            root.join("tools"),
            // A sibling that only shares the prefix is not inside it.
            root.join("checkout").join("target").join("debug-tools"),
            // Windows compares paths without regard to case.
            PathBuf::from(output.join("deps").to_string_lossy().to_uppercase()),
            root.join("bin"),
        ];
        let path = std::env::join_paths(&entries).unwrap();
        let kept: Vec<PathBuf> =
            std::env::split_paths(&without_entries_under(&path, &output)).collect();
        assert_eq!(
            kept,
            [
                root.join("tools"),
                root.join("checkout").join("target").join("debug-tools"),
                root.join("bin"),
            ]
        );
    }
}
