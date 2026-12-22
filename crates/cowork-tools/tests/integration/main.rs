//! Consolidated `cowork-tools` integration test binary.
//!
//! `bash_approval_parity_tests.rs` stays standalone in `tests/` because Windows CI invokes it
//! directly via `--test bash_approval_parity_tests`.

// bwrap re-executes the current binary as `__sandbox-exec --linux-seccomp`; dispatch it pre-libtest.
cowork_sandbox::install_sandbox_exec_test_hook!();

mod advanced_memory_entry_slug_tests;
mod advanced_memory_legacy_and_shared_folder_tests;
mod advanced_memory_ts_type_and_rename_parity_tests;
#[cfg(target_os = "linux")]
mod bash_resolved_sandbox_policy_tests;
mod bash_web_memory_and_worktree_tests;
mod catalog_web_search_registration_tests;
mod code_mode_rich_result_tests;
mod codemode_and_workflows_tests;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
mod file_mutation_metadata_tests;
#[cfg(unix)]
mod file_mutation_non_regular_and_cancel_tests;
#[cfg(unix)]
mod file_mutation_revalidation_tests;
#[cfg(unix)]
mod file_mutation_task_lock_tests;
mod file_search_spill_and_deferred_tests;
mod glob_windows_pattern_normalization_tests;
#[cfg(unix)]
mod mcp_adapter_cache_lease_tests;
#[cfg(unix)]
mod mcp_call_validation_and_cancel_tests;
#[cfg(unix)]
mod mcp_profile_allowlist_tests;
mod mcp_skill_overflow_exemption_tests;
mod memory_require_approval_tests;
mod memory_sandbox_policy_tests;
mod office_tool_search_tests;
mod overflow_spill_task_lock_tests;
mod path_lexical_gate_and_confinement_tests;
mod read_directory_glob_hint_tests;
mod read_documents_tests;
#[cfg(unix)]
mod read_non_regular_file_tests;
mod read_open_checked_and_parity_tests;
mod read_past_conversation_workspace_match_tests;
mod search_tools_ts_parity_tests;
#[cfg(unix)]
mod skill_discovery_confinement_tests;
mod skill_example_tests;
mod task_tools_tests;
mod thread_tools_fork_turn_index_tests;
mod thread_tools_sandbox_gate_and_environment_tests;
mod thread_tools_send_prompt_and_fork_default_tests;
mod tool_batch_cancellation_tests;
mod web_fetch_downloads_tests;
mod web_fetch_main_content_tests;
mod web_search_exa_request_tests;
mod web_tools_cancellation_tests;
mod workspace_credentials_read_deny_tests;
#[cfg(unix)]
mod workspace_credentials_symlink_deny_tests;
#[cfg(unix)]
mod worktree_ref_validation_tests;
mod write_append_mode_tests;
#[cfg(unix)]
mod write_symlink_target_and_large_file_tests;
