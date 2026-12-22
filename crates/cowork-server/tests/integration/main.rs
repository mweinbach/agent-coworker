//! Consolidated `cowork-server` integration test binary.
//!
//! `models_dev_cache_startup.rs` stays standalone in `tests/` because it mutates the process-wide
//! `models_dev_catalog()` singleton.

#![recursion_limit = "256"]

// bwrap re-executes the current binary as `__sandbox-exec --linux-seccomp`; dispatch it pre-libtest.
cowork_sandbox::install_sandbox_exec_test_hook!();

mod automatic_memory_generation_model;
mod child_direct_turn_system_prompt;
mod child_model_reasoning_reconciliation;
mod child_system_prompt_metadata_persistence;
mod child_turn_partial_results_e2e;
mod codemode_and_workflows_e2e;
mod codex_workflow_cost_bridge;
mod command_execute_and_session_delete;
mod concurrent_agent_control_install;
mod concurrent_thread_hydration;
mod desktop_sidecar_seams;
mod desktop_state_and_transcript_generations;
mod desktop_transcript_batch_receipts;
mod discovered_model_reasoning_reconciliation;
mod explicit_memory_generation_model;
mod explicit_memory_generation_scope;
mod fork_thinking_provider_mapping;
mod google_reasoning_probing;
mod harness_turn_and_tools_e2e;
mod http_fs_case_only_rename;
mod http_fs_concurrent_rename;
mod http_fs_open_directory_links;
mod http_fs_open_streaming;
mod invariant_regressions;
mod keyed_thread_creation_shared_db;
mod legacy_child_sandbox_chain;
mod list_threads_archive_pagination;
mod mcp_oauth_auth_result_events;
mod memory_scopes_and_fork_guards;
mod mobile_h3_and_opentunnel_e2e;
mod mobile_h3_lan_host_hints;
mod office_canvas_backups_imports_telemetry_tests;
mod openai_continuation_rejection_e2e;
mod persisted_sandbox_and_memory_gate;
mod provider_logout_purges_state;
mod provider_rpc_and_lmstudio;
mod provider_set_config_method_guards;
mod root_model_selection_workspace_persistence;
mod runtime_rpc;
#[cfg(unix)]
mod runtime_tool_env_integrity_recheck;
#[cfg(target_os = "macos")]
mod sandbox_exec_e2e;
mod sandbox_exec_print_command;
mod scoped_child_read_roots;
mod server_integration;
mod session_config_inherited_provider_options;
mod session_config_user_profile_merge;
mod session_defaults_budget_and_startup;
mod session_delete_workspace_scope_and_children;
mod session_google_native_tool_options;
mod session_io_dirs_persistence;
mod session_provider_endpoint_overrides;
mod session_provider_options_merge;
mod session_resume_replay_and_mutation_guards;
mod skills_plugins_mcp_and_subagents_e2e;
#[cfg(unix)]
mod skills_read_symlink_confinement_e2e;
mod task_mode_routes_and_lifecycle;
mod thread_model_usage_and_task_scope;
mod thread_tools_create_thread_workspace_scope;
mod thread_tools_model_and_thinking;
mod thread_tools_model_ref_and_fork_cutoff;
mod thread_tools_projects_and_worktree_workspaces;
mod thread_tools_send_busy_and_fork_default;
mod thread_tools_ts_parity;
mod tool_calling_and_capabilities_e2e;
mod turn_admission_receipts_and_task_answers;
mod turn_idempotency_references_and_memory_model;
mod turn_start_concurrency_legacy_history_and_retry;
mod upload_path_safety;
mod usage_budget_mid_turn;
mod workspace_file_changed_notifications;
mod workspace_lmstudio_base_url_trust;

/// The address for a client that knows the access token of the server, if it has one.
fn client_url(server: &cowork_server::ServerHandle) -> String {
    match server.browser_access_token() {
        Some(token) => format!("{}?coworkBrowserToken={token}", server.ws_url()),
        None => server.ws_url().to_owned(),
    }
}
