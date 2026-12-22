//! Runs a test in a child process, for tests that leave a VM thread spinning: it ends with the child.

use std::process::Command;
use std::time::{Duration, Instant};

const CHILD_ENV: &str = "COWORK_JS_VM_TEST_CHILD";

/// Runs the test `name` again in a child process and checks it passed there. Returns `false` in that
/// child, where the caller runs the test's body.
pub(crate) fn ran_in_child(name: &str) -> bool {
    if std::env::var_os(CHILD_ENV).is_some_and(|child| child == name) {
        return false;
    }
    let exe = std::env::current_exe().expect("test binary path");
    let mut child = Command::new(exe)
        .args([name, "--exact", "--nocapture"])
        .env(CHILD_ENV, name)
        .spawn()
        .expect("start the child test");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait().expect("wait for the child test") {
            assert!(status.success(), "{name} failed in its child process");
            return true;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{name} did not finish in its child process");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
