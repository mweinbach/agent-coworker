//! Consolidated `cowork-cli` integration test binary.

// bwrap re-executes the current binary as `__sandbox-exec --linux-seccomp`; dispatch it pre-libtest.
cowork_sandbox::install_sandbox_exec_test_hook!();

mod cli_repl;
mod provider_auth;
