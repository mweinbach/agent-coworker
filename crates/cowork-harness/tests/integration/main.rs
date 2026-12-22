// bwrap re-executes the current binary as `__sandbox-exec --linux-seccomp`; dispatch it pre-libtest.
cowork_sandbox::install_sandbox_exec_test_hook!();

mod attachment_model_capability_gating;
mod attachment_upload_path_safety;
mod attachment_uploaded_file_confinement;
#[cfg(unix)]
mod backup_archive_symlink_confinement_tests;
mod backup_checkpoint_delta_tests;
mod backup_delete_delta_list_lock_tests;
#[cfg(unix)]
mod backup_fingerprint_ts_parity_tests;
#[cfg(unix)]
mod backup_readonly_directory_restore_tests;
mod backup_workspace_lock_tests;
mod backups_importers_skill_improvement_tests;
mod backups_legacy_tar_snapshots;
mod child_legacy_transcript_hydration_tests;
mod child_model_lmstudio_connected_check;
mod child_model_ref_parent_provider_fallback;
mod child_reasoning_effort_inheritance;
mod child_turn_partial_results_tests;
mod codemode_and_workflow_harness_tests;
mod codex_native_approval_policy_tests;
mod codex_native_steer_content_tests;
mod harness_invariant_regression_tests;
mod idempotency_references_and_memory_model_tests;
mod interaction_reply_parsing_tests;
mod marketplace_registry_ts_compat;
mod memory_generator_batching_tests;
mod memory_generator_note_identity_tests;
mod memory_generator_storage_failure_tests;
mod model_call_retry_budget_tests;
mod office_skill_precedence_tests;
mod ooxml_canvas_spreadsheet_presentation_tests;
mod ooxml_spreadsheet_dollar_literal;
mod plugin_install_path_safety;
mod plugin_legacy_install_metadata;
mod plugin_multiple_skills_dirs;
mod plugin_reference_catalog_resolution;
mod project_instructions_tests;
mod remote_extension_source_refs;
mod scoped_child_readonly_and_review_timeout_tests;
mod skill_improvement_backup_compat_tests;
mod skill_improvement_codex_dynamic_tools_tests;
mod skill_improvement_running_evidence_tests;
mod skill_installation_update_copy_tests;
mod skills_plugins_marketplaces_and_watcher_tests;
mod steer_admission_race_tests;
mod subagent_wait_ready_ids_tests;
mod subagents_profiles_and_routing_tests;
mod task_artifact_revision_capture_failure_tests;
mod task_artifact_revision_restore_failure_tests;
mod task_coordinator_tests;
mod task_early_phase_artifact_revision_restore_tests;
mod task_revision_self_origin_deferral_tests;
mod tool_output_overflow_threshold_tests;
mod turn_runner_integration_tests;
mod xlsx_shared_formula_tests;

pub(crate) async fn poll_once<F: std::future::Future + Unpin>(
    fut: &mut F,
) -> std::task::Poll<F::Output> {
    std::future::poll_fn(|cx| std::task::Poll::Ready(std::pin::Pin::new(&mut *fut).poll(cx))).await
}

pub(crate) fn collect_dir_entries(
    root: &std::path::Path,
    out: &mut Vec<(std::path::PathBuf, bool)>,
) {
    let Ok(read_dir) = std::fs::read_dir(root) else {
        return;
    };
    for entry in read_dir.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let is_dir = file_type.is_dir();
        out.push((path.clone(), is_dir));
        if is_dir {
            collect_dir_entries(&path, out);
        }
    }
}
