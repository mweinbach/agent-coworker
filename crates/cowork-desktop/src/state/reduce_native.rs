use super::*;

impl AppState {
    pub(super) fn reduce_native(&mut self, action: NativeAction) {
        reduce_native_impl(self, action)
    }
}

// Free-function bodies for non-trivial `AppState` methods above so `rustc` places them
// in this module's CGU instead of collapsing every inherent method into `state::types`.

fn reduce_native_impl(state: &mut AppState, action: NativeAction) {
    match action {
        NativeAction::PickWorkspaceFolder => {
            let request_id = state.next_tag("folder");
            state.send_native(NativeCommand::PickFolder { request_id });
        }
        NativeAction::PickFiles { allow_multiple } => {
            let request_id = state.next_tag("files");
            state.send_native(NativeCommand::PickFiles {
                request_id,
                allow_multiple,
            });
        }
        NativeAction::PickComposerAttachments { key } => {
            let request_id = state.next_tag("files");
            state
                .pending_picker_composer_by_request
                .insert(request_id.clone(), key);
            state.send_native(NativeCommand::PickFiles {
                request_id,
                allow_multiple: true,
            });
        }
        NativeAction::IngestDroppedFiles { key, paths } => {
            state.ingest_composer_paths(&key, paths);
        }
        NativeAction::PasteClipboardImage {
            key,
            bytes,
            mime_type,
            filename,
        } => {
            let ext = mime_type
                .split('/')
                .nth(1)
                .unwrap_or("png")
                .split(';')
                .next()
                .unwrap_or("png");
            let resolved_name =
                filename.unwrap_or_else(|| format!("{}.{ext}", state.next_tag("clipboard")));
            state.attach_bytes_to_composer(&key, resolved_name, mime_type, &bytes);
        }
        NativeAction::AddWorkspace { path, name } => {
            let path_str = path.to_string_lossy().to_string();
            let resolved_name = name.unwrap_or_else(|| {
                path.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Workspace")
                    .to_string()
            });
            let id = uuid::Uuid::new_v4().to_string();
            let now = state.wall_clock_ms();
            let had_defaults_source = state.resolve_workspace_defaults_source().is_some();
            let ws = state.build_workspace_record_with_defaults(
                id.clone(),
                resolved_name,
                path_str.clone(),
                now,
                false,
            );
            let yolo = ws.yolo;
            let inherited_defaults = had_defaults_source
                .then(|| build_inherited_defaults_apply_params(&ws))
                .flatten();
            state.pending_removed_workspace_ids.remove(&id);
            state.workspace_mutation_seq = state.workspace_mutation_seq.wrapping_add(1);
            state.workspaces.push(ws);
            state.workspace_order.push(id.clone());
            state.bump_workspaces_rev();
            state.active_workspace_id = Some(id.clone());
            if let Some(params) = inherited_defaults {
                state.enqueue_pending_workspace_defaults(&id, params);
            }
            state.clear_mcp_auth_drafts();
            state.sync_active_workspace_mcp_servers();
            state.sync_active_workspace_plugins();
            state.sync_active_workspace_skills();
            state.sync_active_workspace_agent_profiles();
            state.sync_active_workspace_memories();
            state.sync_active_workspace_backups();
            state.sync_active_explorer_dir();
            state.persist_state();
            state.send_native(NativeCommand::StartWorkspaceServer {
                workspace_id: id,
                path: path_str,
                yolo,
            });
        }
        NativeAction::RemoveWorkspace(workspace_id) => {
            let prev_active_ws = state.active_workspace_id.clone();
            let prev_mgmt_ws = state.resolve_management_workspace_id().map(str::to_owned);
            let old_composer_key = state.composer_key();
            let mut removed_thread_ids: Vec<String> = Vec::new();
            let push_unique_id = |list: &mut Vec<String>, id: &str| {
                let trimmed = id.trim();
                if !trimmed.is_empty() && !list.iter().any(|existing| existing == trimmed) {
                    list.push(trimmed.to_string());
                }
            };
            for t in &state.threads {
                if t.workspace_id == workspace_id {
                    push_unique_id(&mut removed_thread_ids, &t.id);
                    if let Some(sid) = t.session_id.as_deref() {
                        push_unique_id(&mut removed_thread_ids, sid);
                    }
                }
            }
            for t in &state.archived_threads {
                if t.workspace_id == workspace_id {
                    push_unique_id(&mut removed_thread_ids, &t.id);
                }
            }
            let mut removed_task_ids: Vec<String> = Vec::new();
            for task in &state.tasks {
                if task.workspace_id == workspace_id {
                    push_unique_id(&mut removed_task_ids, &task.id);
                }
            }
            if let Some(active_task) = &state.active_task
                && active_task.summary.workspace_id == workspace_id
            {
                push_unique_id(&mut removed_task_ids, &active_task.summary.id);
            }

            let before_len = state.workspaces.len();
            state.workspaces.retain(|w| w.id != workspace_id);
            let removed = state.workspaces.len() < before_len;
            state.workspace_mutation_seq = state.workspace_mutation_seq.wrapping_add(1);
            state
                .pending_removed_workspace_ids
                .insert(workspace_id.clone());
            state
                .pending_workspace_list_rpcs
                .retain(|_, (ws_id, _)| ws_id != &workspace_id);
            state
                .pending_provider_catalog_refresh_rpcs
                .retain(|_, (ws_id, _)| ws_id != &workspace_id);
            state
                .pending_provider_catalog_read_rpcs
                .retain(|_, (ws_id, _)| ws_id != &workspace_id);
            state
                .pending_provider_api_key_rpcs
                .retain(|_, (ws_id, _)| ws_id != &workspace_id);
            state.queued_provider_catalog_refresh.remove(&workspace_id);
            state
                .pending_model_pref_updates
                .retain(|_, (ws_id, _, _)| ws_id != &workspace_id);
            state.prune_recently_confirmed_model_prefs();
            state
                .pending_provider_runtime_status_rpcs
                .retain(|_, (ws_id, _)| ws_id != &workspace_id);
            state.workspace_list_refresh_queued.remove(&workspace_id);
            state.workspace_order.retain(|id| id != &workspace_id);
            state.collapsed_workspace_ids.remove(&workspace_id);
            state.threads.retain(|t| t.workspace_id != workspace_id);
            state.bump_workspaces_rev();
            state.bump_threads_rev();
            state
                .archived_threads
                .retain(|t| t.workspace_id != workspace_id);
            state.tasks.retain(|t| t.workspace_id != workspace_id);
            if state
                .active_task
                .as_ref()
                .is_some_and(|t| t.summary.workspace_id == workspace_id)
            {
                state.active_task = None;
            }
            state.workflow_runs.retain(|run| {
                run.workspace_id.as_deref() != Some(workspace_id.as_str())
                    && run
                        .session_id
                        .as_deref()
                        .is_none_or(|sid| !removed_thread_ids.iter().any(|id| id == sid))
            });
            state.workspace_runtime_by_id.remove(&workspace_id);
            state.pending_memory_generation.remove(&workspace_id);
            state.workspace_socket_by_id.remove(&workspace_id);
            state.pending_workspace_server_starts.remove(&workspace_id);
            state.subscribed_threads_by_workspace.remove(&workspace_id);
            state.commands_by_workspace.remove(&workspace_id);
            state
                .pending_defaults_apply_by_workspace
                .remove(&workspace_id);
            state
                .in_flight_defaults_apply_by_rpc_id
                .retain(|_, (ws_id, _)| ws_id != &workspace_id);
            state
                .pending_task_artifact_rpcs
                .retain(|_, pending| pending.workspace_id != workspace_id);
            state
                .pending_task_questions_rpcs
                .retain(|_, pending| pending.workspace_id != workspace_id);
            state
                .shell_ui
                .task_question_answers
                .retain(|(tid, _), _| !removed_task_ids.iter().any(|id| id == tid));
            state
                .shell_ui
                .task_question_reply_edits
                .retain(|(tid, _), _| !removed_task_ids.iter().any(|id| id == tid));
            state
                .pending_task_feedback_rpcs
                .retain(|_, (ws_id, _)| ws_id != &workspace_id);
            state
                .shell_ui
                .prune_task_feedback_for_workspace(&workspace_id);
            if state
                .pending_task_create_rpc
                .as_ref()
                .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
            {
                state.pending_task_create_rpc = None;
                state.shell_ui.task_create_submitting = false;
            }
            if state
                .shell_ui
                .task_create_idempotency_key
                .as_ref()
                .is_some_and(|(ws_id, _)| ws_id == &workspace_id)
            {
                state.shell_ui.task_create_idempotency_key = None;
            }
            let removed_canvas_gen = state
                .canvas_document
                .as_ref()
                .filter(|d| d.workspace_id == workspace_id)
                .map(|d| d.generation);
            let removed_rpc_ids: HashSet<u64> = state
                .pending_rpc_meta
                .iter()
                .filter(|(_, meta)| meta.workspace_id == workspace_id)
                .map(|(&id, _)| id)
                .collect();
            state
                .pending_rpc_meta
                .retain(|_, meta| meta.workspace_id != workspace_id);
            let removed_thread_set: HashSet<&str> =
                removed_thread_ids.iter().map(String::as_str).collect();
            state.pending_resume_threads_by_rpc_id.retain(|id, tid| {
                !removed_rpc_ids.contains(id) && !removed_thread_set.contains(tid.as_str())
            });
            state.pending_hydrate_threads_by_rpc_id.retain(|id, tid| {
                !removed_rpc_ids.contains(id) && !removed_thread_set.contains(tid.as_str())
            });
            state.pending_delete_threads_by_rpc_id.retain(|id, tid| {
                !removed_rpc_ids.contains(id) && !removed_thread_set.contains(tid.as_str())
            });
            state.pending_thread_change_by_rpc_id.retain(|id, pending| {
                !removed_rpc_ids.contains(id)
                    && !removed_thread_set.contains(pending.thread_id.as_str())
            });
            state.pending_draft_threads_by_rpc_id.retain(|id, tid| {
                !removed_rpc_ids.contains(id) && !removed_thread_set.contains(tid.as_str())
            });
            state.pending_draft_config_by_rpc_id.retain(|id, tid| {
                !removed_rpc_ids.contains(id) && !removed_thread_set.contains(tid.as_str())
            });
            state
                .pending_reasoning_effort_config_by_rpc_id
                .retain(|id, (tid, _, _)| {
                    !removed_rpc_ids.contains(id) && !removed_thread_set.contains(tid.as_str())
                });
            state.pending_model_set_by_rpc_id.retain(|id, pending| {
                !removed_rpc_ids.contains(id)
                    && !removed_thread_set.contains(pending.thread_id.as_str())
            });
            state
                .pending_section_create_by_rpc_id
                .retain(|id, pending| {
                    !removed_rpc_ids.contains(id)
                        && !removed_thread_set.contains(pending.thread_id.as_str())
                });
            state.pending_project_move_by_rpc_id.retain(|id, pending| {
                !removed_rpc_ids.contains(id)
                    && !removed_thread_set.contains(pending.thread_id.as_str())
            });
            state.pending_canvas_rpcs.retain(|id, pending| {
                !removed_rpc_ids.contains(id) && removed_canvas_gen != Some(pending.generation)
            });
            for id in &removed_thread_ids {
                state.thread_runtime_by_id.remove(id);
                state.composer_drafts.remove(id);
                state.pending_thread_messages.remove(id);
                state.usage_by_thread.remove(id);
                state.attachment_previews_by_key.remove(id);
                state.pending_upload_stages_by_key.remove(id);
                state.pending_local_transcript_request_by_thread.remove(id);
                state.chat_ui.prune_for_removed_thread(id);
            }
            let removed_landing_key = format!("new:project:{workspace_id}");
            state.composer_drafts.remove(&removed_landing_key);
            state
                .attachment_previews_by_key
                .remove(&removed_landing_key);
            state
                .pending_upload_stages_by_key
                .remove(&removed_landing_key);
            state
                .chat_ui
                .cached_composer_edits
                .remove(&removed_landing_key);
            state
                .explorer_entries_by_workspace
                .retain(|(ws_id, _), _| ws_id != &workspace_id);
            let expanded_prefix = format!("{workspace_id}::");
            state
                .explorer_expanded_dirs
                .retain(|key| !key.starts_with(&expanded_prefix));
            if state.active_workspace_id.as_deref() == Some(workspace_id.as_str()) {
                state.active_workspace_id = state.workspaces.first().map(|w| w.id.clone());
            }
            if state.landing_workspace_id.as_deref() == Some(workspace_id.as_str()) {
                state.landing_workspace_id = None;
            }
            if state
                .agent_viewer
                .as_ref()
                .is_some_and(|viewer| removed_thread_ids.iter().any(|id| id == &viewer.thread_id))
            {
                state.agent_viewer = None;
            }
            if state
                .chat_ui
                .cancel_subagents_thread_id
                .as_deref()
                .is_some_and(|tid| removed_thread_ids.iter().any(|id| id == tid))
            {
                state.chat_ui.cancel_subagents_thread_id = None;
                state.chat_ui.cancel_subagents_open = false;
            }
            if state
                .thread_window_target
                .as_deref()
                .is_some_and(|tid| removed_thread_ids.iter().any(|id| id == tid))
            {
                state.thread_window_target = None;
            }
            if state
                .shell_ui
                .pending_delete_thread_id
                .as_deref()
                .is_some_and(|tid| removed_thread_ids.iter().any(|id| id == tid))
            {
                state.shell_ui.pending_delete_thread_id = None;
            }
            if state
                .shell_ui
                .pending_trash_entry
                .as_ref()
                .is_some_and(|entry| entry.workspace_id == workspace_id)
            {
                state.shell_ui.pending_trash_entry = None;
            }
            if state
                .settings_ui
                .chats_confirm_delete_id
                .as_deref()
                .is_some_and(|tid| removed_thread_ids.iter().any(|id| id == tid))
            {
                state.settings_ui.chats_confirm_delete_id = None;
            }
            if state
                .persisted_active_thread_id
                .as_deref()
                .is_some_and(|tid| removed_thread_ids.iter().any(|id| id == tid))
            {
                state.persisted_active_thread_id = None;
            }
            state.nav.clear_thread_ids(&removed_thread_ids);
            state.nav.clear_task_ids(&removed_task_ids);
            let new_composer_key = state.composer_key();
            if old_composer_key == removed_landing_key
                || removed_thread_ids.iter().any(|id| id == &old_composer_key)
            {
                let next_text = state
                    .composer_drafts
                    .get(&new_composer_key)
                    .map(|d| d.text.as_str())
                    .unwrap_or("");
                state.composer_edit = TextEdit::new(next_text);
            } else if old_composer_key != new_composer_key {
                state.sync_composer_edit_across_switch(&old_composer_key, &new_composer_key);
            }
            if state.settings_ui.subagent_workspace_id.as_deref() == Some(workspace_id.as_str()) {
                state.settings_ui.subagent_workspace_id = None;
                state.settings_ui.subagent_delete_confirm = None;
                state.settings_ui.subagent_dialog_open = false;
                state.settings_ui.subagent_editing_id = None;
                state.settings_ui.subagent_saving = false;
                state.settings_ui.subagent_save_error = None;
            }
            if state
                .pending_agent_profile_upsert_rpc
                .as_ref()
                .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
            {
                state.pending_agent_profile_upsert_rpc = None;
                state.settings_ui.subagent_saving = false;
                state.settings_ui.subagent_save_error = None;
            }
            if state
                .pending_mcp_upsert_rpc
                .as_ref()
                .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
            {
                state.pending_mcp_upsert_rpc = None;
                state.settings_ui.mcp_editor_saving = false;
                state.settings_ui.mcp_editor_error = None;
            }
            if state
                .pending_lmstudio_start_rpc
                .as_ref()
                .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
            {
                state.pending_lmstudio_start_rpc = None;
            }
            if state
                .lmstudio_start_modal
                .as_ref()
                .is_some_and(|m| m.workspace_id == workspace_id)
            {
                state.lmstudio_start_modal = None;
            }
            let previews_before = state.shell_ui.open_file_previews.len();
            state
                .shell_ui
                .open_file_previews
                .retain(|(ws_id, _), _| ws_id != &workspace_id);
            let mut removed_preview = state.shell_ui.open_file_previews.len() < previews_before;
            let mut removed_active_preview = false;
            if state
                .active_file_preview
                .as_ref()
                .is_some_and(|p| p.workspace_id == workspace_id)
            {
                state.active_file_preview = None;
                state.active_file_preview_request_id = None;
                state.shell_ui.preview_maximized = false;
                removed_preview = true;
                removed_active_preview = true;
            }
            if removed_preview {
                state.shell_ui.side_tabs.retain(|tab| match tab {
                    crate::views::shell::side_tabs::SideTab::File { path, .. } => {
                        state
                            .shell_ui
                            .open_file_previews
                            .keys()
                            .any(|(_, p)| p == path)
                            || state
                                .active_file_preview
                                .as_ref()
                                .is_some_and(|p| &p.path == path)
                    }
                    _ => true,
                });
                if state.shell_ui.active_side_tab.as_ref().is_some_and(|tab| {
                    matches!(tab, crate::views::shell::side_tabs::SideTab::File { .. })
                        && (removed_active_preview || !state.shell_ui.side_tabs.contains(tab))
                }) {
                    state.shell_ui.active_side_tab = None;
                }
                state.sync_preview_ui();
            }
            if state.settings_ui.manage_models_workspace_id.as_deref()
                == Some(workspace_id.as_str())
            {
                state.clear_manage_models_state();
            }
            if state
                .settings_ui
                .developer_overflow_threshold_workspace
                .as_deref()
                == Some(workspace_id.as_str())
            {
                state.settings_ui.developer_overflow_threshold_workspace = None;
                state.settings_ui.developer_overflow_threshold_synced = None;
                state.settings_ui.developer_overflow_threshold_edit = TextEdit::new("");
            }
            if state.active_workspace_id != prev_active_ws
                || state.resolve_management_workspace_id() != prev_mgmt_ws.as_deref()
            {
                state.clear_mcp_auth_drafts();
            }
            state.sync_active_workspace_mcp_servers();
            state.sync_active_workspace_plugins();
            state.sync_active_workspace_skills();
            state.sync_active_workspace_agent_profiles();
            state.sync_active_workspace_memories();
            state.sync_active_workspace_backups();
            if state
                .canvas_document
                .as_ref()
                .is_some_and(|d| d.workspace_id == workspace_id)
            {
                state.force_close_canvas_document();
                state
                    .pending_rpc_meta
                    .retain(|_, meta| meta.workspace_id != workspace_id);
            }
            state.sync_active_explorer_dir();
            state.persist_state();
            state.send_native(NativeCommand::StopWorkspaceServer {
                workspace_id: workspace_id.clone(),
            });
            if removed {
                state.send_native(NativeCommand::TrackAnalyticsEvent {
                    name: "workspace_removed".to_string(),
                    properties: json!({
                        "eventSource": "renderer",
                        "workspaceCount": state.workspaces.len(),
                    }),
                });
            }
            state.send_ws(WsCommand::DisconnectWorkspace { workspace_id });
        }
        NativeAction::RestartWorkspaceServer(workspace_id) => {
            if let Some((path, yolo)) = state
                .workspaces
                .iter()
                .find(|w| w.id == workspace_id)
                .map(|w| (w.path.clone(), w.yolo))
            {
                state.send_native(NativeCommand::StopWorkspaceServer {
                    workspace_id: workspace_id.clone(),
                });
                state.send_native(NativeCommand::StartWorkspaceServer {
                    workspace_id,
                    path,
                    yolo,
                });
            }
        }
        NativeAction::StopWorkspaceServer(workspace_id) => {
            state.send_native(NativeCommand::StopWorkspaceServer { workspace_id });
        }
        NativeAction::ListWorkspaceFiles { workspace_id, dir } => {
            if let Some(root) = state.workspace_path(&workspace_id) {
                let request_id = state.next_tag("ls");
                let show_hidden = state.desktop_settings.show_hidden_files;
                let resolved_dir = state.resolve_workspace_fs_path(&workspace_id, &dir);
                if state.active_workspace_id.as_deref() == Some(workspace_id.as_str()) {
                    state.sync_watched_explorer_scope();
                }
                state.send_native(NativeCommand::ListWorkspaceFiles {
                    request_id,
                    workspace_id,
                    workspace_root: root,
                    dir: resolved_dir,
                    show_hidden,
                });
            }
        }
        NativeAction::CopyDroppedFilesToWorkspace {
            workspace_id,
            dir,
            paths,
        } => {
            if !paths.is_empty()
                && let Some(root) = state.workspace_path(&workspace_id)
            {
                let show_hidden = state.desktop_settings.show_hidden_files;
                let resolved_dir = state.resolve_workspace_fs_path(&workspace_id, &dir);
                state.send_native(NativeCommand::CopyDroppedFilesToWorkspace {
                    workspace_id,
                    workspace_root: root,
                    dir: resolved_dir,
                    paths,
                    show_hidden,
                });
            }
        }
        NativeAction::LoadFilePreview { workspace_id, path } => {
            if let Some(root) = state.workspace_path(&workspace_id) {
                let resolved_path = state.resolve_workspace_fs_path(&workspace_id, &path);
                if state.should_open_in_canvas(&resolved_path) {
                    state.open_canvas_document(workspace_id, resolved_path);
                } else if is_presentation_preview_path(&resolved_path) {
                    state.open_presentation_preview(workspace_id, root, resolved_path);
                } else {
                    state.pending_presentation_rpcs.clear();
                    if state.canvas_document.as_ref().is_some_and(|d| !d.dirty()) {
                        state.close_canvas_document();
                    }
                    state.sync_watched_explorer_scope();
                    let request_id = state.next_tag("preview");
                    state.active_file_preview_request_id = Some(request_id.clone());
                    let progress =
                        crate::views::preview::opening::begin(state, &request_id, &resolved_path);
                    state.send_native(NativeCommand::ReadFilePreview {
                        request_id,
                        workspace_id,
                        workspace_root: root,
                        path: resolved_path,
                        progress,
                    });
                }
            }
        }
        NativeAction::FetchImageBytes { request_id, url } => {
            state.send_native(NativeCommand::FetchImageBytes { request_id, url });
        }
        NativeAction::CopyText(text) => {
            state.send_native(NativeCommand::CopyText(text));
        }
        NativeAction::OpenExternalUrl(url) => {
            state.send_native(NativeCommand::OpenExternalUrl(url));
        }
        NativeAction::RevealInOs(path) => {
            let resolved = state.resolve_active_workspace_fs_path(&path);
            state.send_native(NativeCommand::RevealInOs(resolved));
        }
        NativeAction::OpenInDefaultApp(path) => {
            let resolved = state.resolve_active_workspace_fs_path(&path);
            state.last_launchable_window = state.window_mode;
            state.send_native(NativeCommand::OpenInDefaultApp {
                path: resolved,
                confirmed: false,
            });
        }
        NativeAction::OpenArtifactPreview {
            version_id,
            filename,
            mime_type,
            data_url,
        } => {
            state.last_launchable_window = state.window_mode;
            state.send_native(NativeCommand::OpenArtifactPreview {
                version_id,
                filename,
                mime_type,
                data_url,
            });
        }
        NativeAction::TrashPath(path) => {
            // Only accept already-resolved absolute paths so a relative fallback from a
            // removed workspace cannot be re-targeted onto whichever workspace is now active.
            let trimmed = path.trim();
            if !trimmed.is_empty() && Path::new(trimmed).is_absolute() {
                state.send_native(NativeCommand::TrashPath(path));
            }
        }
        NativeAction::RenameWorkspaceEntry {
            workspace_id,
            path,
            new_name,
        } => {
            if let Some(root) = state.workspace_path(&workspace_id) {
                let request_id = state.next_tag("rename");
                let resolved_path = state.resolve_workspace_fs_path(&workspace_id, &path);
                state.send_native(NativeCommand::RenameWorkspaceEntry {
                    request_id,
                    workspace_id,
                    workspace_root: root,
                    path: resolved_path,
                    new_name,
                });
            }
        }
    }
}
