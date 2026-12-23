// bwrap re-executes the current binary as `__sandbox-exec --linux-seccomp`; dispatch it pre-libtest.
cowork_sandbox::install_sandbox_exec_test_hook!();

#[cfg(unix)]
mod blood_interop;
#[cfg(unix)]
mod runtime_packs_and_uv;
#[cfg(unix)]
mod runtime_review_hardening_tests;
mod runtime_review_round_tests;
#[cfg(unix)]
mod runtime_target_version_tests;
#[cfg(unix)]
mod runtime_with_libreoffice_tests;
mod shell_and_env;
#[cfg(unix)]
mod v2_pack_set_promotion_tests;
mod windows_shell_plan;
