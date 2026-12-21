use super::*;

impl AppState {
    pub(super) fn reduce_native(&mut self, action: NativeAction) {
        match action {
            NativeAction::PickWorkspaceFolder => {
                let request_id = self.next_tag("folder");
                self.send_native(NativeCommand::PickFolder { request_id });
            }
            NativeAction::PickFiles { allow_multiple } => {
                let request_id = self.next_tag("files");
                self.send_native(NativeCommand::PickFiles {
                    request_id,
                    allow_multiple,
                });
            }
            NativeAction::PickComposerAttachments { key } => {
                let request_id = self.next_tag("files");
                self.pending_picker_composer_by_request
                    .insert(request_id.clone(), key);
                self.send_native(NativeCommand::PickFiles {
                    request_id,
                    allow_multiple: true,
                });
            }
            NativeAction::IngestDroppedFiles { key, paths } => {
                self.ingest_composer_paths(&key, paths);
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
                    filename.unwrap_or_else(|| format!("{}.{ext}", self.next_tag("clipboard")));
                self.attach_bytes_to_composer(&key, resolved_name, mime_type, &bytes);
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
                let now = self.wall_clock_ms();
                let had_defaults_source = self.resolve_workspace_defaults_source().is_some();
                let ws = self.build_workspace_record_with_defaults(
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
                self.pending_removed_workspace_ids.remove(&id);
                self.workspace_mutation_seq = self.workspace_mutation_seq.wrapping_add(1);
                self.workspaces.push(ws);
                self.workspace_order.push(id.clone());
                self.bump_workspaces_rev();
                self.active_workspace_id = Some(id.clone());
                if let Some(params) = inherited_defaults {
                    self.enqueue_pending_workspace_defaults(&id, params);
                }
                self.clear_mcp_auth_drafts();
                self.sync_active_workspace_mcp_servers();
                self.sync_active_workspace_plugins();
                self.sync_active_workspace_skills();
                self.sync_active_workspace_agent_profiles();
                self.sync_active_workspace_memories();
                self.sync_active_workspace_backups();
                self.sync_active_explorer_dir();
                self.persist_state();
                self.send_native(NativeCommand::StartWorkspaceServer {
                    workspace_id: id,
                    path: path_str,
                    yolo,
                });
            }
            NativeAction::RemoveWorkspace(workspace_id) => {
                let prev_active_ws = self.active_workspace_id.clone();
                let prev_mgmt_ws = self.resolve_management_workspace_id().map(str::to_owned);
                let old_composer_key = self.composer_key();
                let mut removed_thread_ids: Vec<String> = Vec::new();
                let push_unique_id = |list: &mut Vec<String>, id: &str| {
                    let trimmed = id.trim();
                    if !trimmed.is_empty() && !list.iter().any(|existing| existing == trimmed) {
                        list.push(trimmed.to_string());
                    }
                };
                for t in &self.threads {
                    if t.workspace_id == workspace_id {
                        push_unique_id(&mut removed_thread_ids, &t.id);
                        if let Some(sid) = t.session_id.as_deref() {
                            push_unique_id(&mut removed_thread_ids, sid);
                        }
                    }
                }
                for t in &self.archived_threads {
                    if t.workspace_id == workspace_id {
                        push_unique_id(&mut removed_thread_ids, &t.id);
                    }
                }
                let mut removed_task_ids: Vec<String> = Vec::new();
                for task in &self.tasks {
                    if task.workspace_id == workspace_id {
                        push_unique_id(&mut removed_task_ids, &task.id);
                    }
                }
                if let Some(active_task) = &self.active_task
                    && active_task.summary.workspace_id == workspace_id
                {
                    push_unique_id(&mut removed_task_ids, &active_task.summary.id);
                }

                let before_len = self.workspaces.len();
                self.workspaces.retain(|w| w.id != workspace_id);
                let removed = self.workspaces.len() < before_len;
                self.workspace_mutation_seq = self.workspace_mutation_seq.wrapping_add(1);
                self.pending_removed_workspace_ids
                    .insert(workspace_id.clone());
                self.pending_workspace_list_rpcs
                    .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                self.pending_provider_catalog_refresh_rpcs
                    .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                self.pending_provider_catalog_read_rpcs
                    .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                self.pending_provider_api_key_rpcs
                    .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                self.queued_provider_catalog_refresh.remove(&workspace_id);
                self.pending_model_pref_updates
                    .retain(|_, (ws_id, _, _)| ws_id != &workspace_id);
                self.prune_recently_confirmed_model_prefs();
                self.pending_provider_runtime_status_rpcs
                    .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                self.workspace_list_refresh_queued.remove(&workspace_id);
                self.workspace_order.retain(|id| id != &workspace_id);
                self.collapsed_workspace_ids.remove(&workspace_id);
                self.threads.retain(|t| t.workspace_id != workspace_id);
                self.bump_workspaces_rev();
                self.bump_threads_rev();
                self.archived_threads
                    .retain(|t| t.workspace_id != workspace_id);
                self.tasks.retain(|t| t.workspace_id != workspace_id);
                if self
                    .active_task
                    .as_ref()
                    .is_some_and(|t| t.summary.workspace_id == workspace_id)
                {
                    self.active_task = None;
                }
                self.workflow_runs.retain(|run| {
                    run.workspace_id.as_deref() != Some(workspace_id.as_str())
                        && run
                            .session_id
                            .as_deref()
                            .is_none_or(|sid| !removed_thread_ids.iter().any(|id| id == sid))
                });
                self.workspace_runtime_by_id.remove(&workspace_id);
                self.pending_memory_generation.remove(&workspace_id);
                self.workspace_socket_by_id.remove(&workspace_id);
                self.pending_workspace_server_starts.remove(&workspace_id);
                self.subscribed_threads_by_workspace.remove(&workspace_id);
                self.commands_by_workspace.remove(&workspace_id);
                self.pending_defaults_apply_by_workspace
                    .remove(&workspace_id);
                self.in_flight_defaults_apply_by_rpc_id
                    .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                self.pending_task_artifact_rpcs
                    .retain(|_, pending| pending.workspace_id != workspace_id);
                self.pending_task_questions_rpcs
                    .retain(|_, pending| pending.workspace_id != workspace_id);
                self.shell_ui
                    .task_question_answers
                    .retain(|(tid, _), _| !removed_task_ids.iter().any(|id| id == tid));
                self.shell_ui
                    .task_question_reply_edits
                    .retain(|(tid, _), _| !removed_task_ids.iter().any(|id| id == tid));
                self.pending_task_feedback_rpcs
                    .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                self.shell_ui
                    .prune_task_feedback_for_workspace(&workspace_id);
                if self
                    .pending_task_create_rpc
                    .as_ref()
                    .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
                {
                    self.pending_task_create_rpc = None;
                    self.shell_ui.task_create_submitting = false;
                }
                if self
                    .shell_ui
                    .task_create_idempotency_key
                    .as_ref()
                    .is_some_and(|(ws_id, _)| ws_id == &workspace_id)
                {
                    self.shell_ui.task_create_idempotency_key = None;
                }
                let removed_canvas_gen = self
                    .canvas_document
                    .as_ref()
                    .filter(|d| d.workspace_id == workspace_id)
                    .map(|d| d.generation);
                let removed_rpc_ids: HashSet<u64> = self
                    .pending_rpc_meta
                    .iter()
                    .filter(|(_, meta)| meta.workspace_id == workspace_id)
                    .map(|(&id, _)| id)
                    .collect();
                self.pending_rpc_meta
                    .retain(|_, meta| meta.workspace_id != workspace_id);
                let removed_thread_set: HashSet<&str> =
                    removed_thread_ids.iter().map(String::as_str).collect();
                self.pending_resume_threads_by_rpc_id.retain(|id, tid| {
                    !removed_rpc_ids.contains(id) && !removed_thread_set.contains(tid.as_str())
                });
                self.pending_hydrate_threads_by_rpc_id.retain(|id, tid| {
                    !removed_rpc_ids.contains(id) && !removed_thread_set.contains(tid.as_str())
                });
                self.pending_delete_threads_by_rpc_id.retain(|id, tid| {
                    !removed_rpc_ids.contains(id) && !removed_thread_set.contains(tid.as_str())
                });
                self.pending_draft_threads_by_rpc_id.retain(|id, tid| {
                    !removed_rpc_ids.contains(id) && !removed_thread_set.contains(tid.as_str())
                });
                self.pending_draft_config_by_rpc_id.retain(|id, tid| {
                    !removed_rpc_ids.contains(id) && !removed_thread_set.contains(tid.as_str())
                });
                self.pending_reasoning_effort_config_by_rpc_id
                    .retain(|id, (tid, _, _)| {
                        !removed_rpc_ids.contains(id) && !removed_thread_set.contains(tid.as_str())
                    });
                self.pending_model_set_by_rpc_id.retain(|id, pending| {
                    !removed_rpc_ids.contains(id)
                        && !removed_thread_set.contains(pending.thread_id.as_str())
                });
                self.pending_section_create_by_rpc_id.retain(|id, pending| {
                    !removed_rpc_ids.contains(id)
                        && !removed_thread_set.contains(pending.thread_id.as_str())
                });
                self.pending_project_move_by_rpc_id.retain(|id, pending| {
                    !removed_rpc_ids.contains(id)
                        && !removed_thread_set.contains(pending.thread_id.as_str())
                });
                self.pending_canvas_rpcs.retain(|id, pending| {
                    !removed_rpc_ids.contains(id) && removed_canvas_gen != Some(pending.generation)
                });
                for id in &removed_thread_ids {
                    self.thread_runtime_by_id.remove(id);
                    self.composer_drafts.remove(id);
                    self.pending_thread_messages.remove(id);
                    self.usage_by_thread.remove(id);
                    self.attachment_previews_by_key.remove(id);
                    self.pending_upload_stages_by_key.remove(id);
                    self.pending_local_transcript_request_by_thread.remove(id);
                    self.chat_ui.prune_for_removed_thread(id);
                }
                let removed_landing_key = format!("new:project:{workspace_id}");
                self.composer_drafts.remove(&removed_landing_key);
                self.attachment_previews_by_key.remove(&removed_landing_key);
                self.pending_upload_stages_by_key
                    .remove(&removed_landing_key);
                self.chat_ui
                    .cached_composer_edits
                    .remove(&removed_landing_key);
                self.explorer_entries_by_workspace
                    .retain(|(ws_id, _), _| ws_id != &workspace_id);
                let expanded_prefix = format!("{workspace_id}::");
                self.explorer_expanded_dirs
                    .retain(|key| !key.starts_with(&expanded_prefix));
                if self.active_workspace_id.as_deref() == Some(workspace_id.as_str()) {
                    self.active_workspace_id = self.workspaces.first().map(|w| w.id.clone());
                }
                if self.landing_workspace_id.as_deref() == Some(workspace_id.as_str()) {
                    self.landing_workspace_id = None;
                }
                if self.agent_viewer.as_ref().is_some_and(|viewer| {
                    removed_thread_ids.iter().any(|id| id == &viewer.thread_id)
                }) {
                    self.agent_viewer = None;
                }
                if self
                    .chat_ui
                    .cancel_subagents_thread_id
                    .as_deref()
                    .is_some_and(|tid| removed_thread_ids.iter().any(|id| id == tid))
                {
                    self.chat_ui.cancel_subagents_thread_id = None;
                    self.chat_ui.cancel_subagents_open = false;
                }
                if self
                    .thread_window_target
                    .as_deref()
                    .is_some_and(|tid| removed_thread_ids.iter().any(|id| id == tid))
                {
                    self.thread_window_target = None;
                }
                if self
                    .shell_ui
                    .pending_delete_thread_id
                    .as_deref()
                    .is_some_and(|tid| removed_thread_ids.iter().any(|id| id == tid))
                {
                    self.shell_ui.pending_delete_thread_id = None;
                }
                if self
                    .shell_ui
                    .pending_trash_entry
                    .as_ref()
                    .is_some_and(|entry| entry.workspace_id == workspace_id)
                {
                    self.shell_ui.pending_trash_entry = None;
                }
                if self
                    .settings_ui
                    .chats_confirm_delete_id
                    .as_deref()
                    .is_some_and(|tid| removed_thread_ids.iter().any(|id| id == tid))
                {
                    self.settings_ui.chats_confirm_delete_id = None;
                }
                if self
                    .persisted_active_thread_id
                    .as_deref()
                    .is_some_and(|tid| removed_thread_ids.iter().any(|id| id == tid))
                {
                    self.persisted_active_thread_id = None;
                }
                self.nav.clear_thread_ids(&removed_thread_ids);
                self.nav.clear_task_ids(&removed_task_ids);
                let new_composer_key = self.composer_key();
                if old_composer_key == removed_landing_key
                    || removed_thread_ids.iter().any(|id| id == &old_composer_key)
                {
                    let next_text = self
                        .composer_drafts
                        .get(&new_composer_key)
                        .map(|d| d.text.as_str())
                        .unwrap_or("");
                    self.composer_edit = TextEdit::new(next_text);
                } else if old_composer_key != new_composer_key {
                    self.sync_composer_edit_across_switch(&old_composer_key, &new_composer_key);
                }
                if self.settings_ui.subagent_workspace_id.as_deref() == Some(workspace_id.as_str())
                {
                    self.settings_ui.subagent_workspace_id = None;
                    self.settings_ui.subagent_delete_confirm = None;
                    self.settings_ui.subagent_dialog_open = false;
                    self.settings_ui.subagent_editing_id = None;
                    self.settings_ui.subagent_saving = false;
                    self.settings_ui.subagent_save_error = None;
                }
                if self
                    .pending_agent_profile_upsert_rpc
                    .as_ref()
                    .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
                {
                    self.pending_agent_profile_upsert_rpc = None;
                    self.settings_ui.subagent_saving = false;
                    self.settings_ui.subagent_save_error = None;
                }
                if self
                    .pending_mcp_upsert_rpc
                    .as_ref()
                    .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
                {
                    self.pending_mcp_upsert_rpc = None;
                    self.settings_ui.mcp_editor_saving = false;
                    self.settings_ui.mcp_editor_error = None;
                }
                if self
                    .pending_lmstudio_start_rpc
                    .as_ref()
                    .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
                {
                    self.pending_lmstudio_start_rpc = None;
                }
                if self
                    .lmstudio_start_modal
                    .as_ref()
                    .is_some_and(|m| m.workspace_id == workspace_id)
                {
                    self.lmstudio_start_modal = None;
                }
                let previews_before = self.shell_ui.open_file_previews.len();
                self.shell_ui
                    .open_file_previews
                    .retain(|(ws_id, _), _| ws_id != &workspace_id);
                let mut removed_preview = self.shell_ui.open_file_previews.len() < previews_before;
                let mut removed_active_preview = false;
                if self
                    .active_file_preview
                    .as_ref()
                    .is_some_and(|p| p.workspace_id == workspace_id)
                {
                    self.active_file_preview = None;
                    self.active_file_preview_request_id = None;
                    self.shell_ui.preview_maximized = false;
                    removed_preview = true;
                    removed_active_preview = true;
                }
                if removed_preview {
                    self.shell_ui.side_tabs.retain(|tab| match tab {
                        crate::views::shell::side_tabs::SideTab::File { path, .. } => {
                            self.shell_ui
                                .open_file_previews
                                .keys()
                                .any(|(_, p)| p == path)
                                || self
                                    .active_file_preview
                                    .as_ref()
                                    .is_some_and(|p| &p.path == path)
                        }
                        _ => true,
                    });
                    if self.shell_ui.active_side_tab.as_ref().is_some_and(|tab| {
                        matches!(tab, crate::views::shell::side_tabs::SideTab::File { .. })
                            && (removed_active_preview || !self.shell_ui.side_tabs.contains(tab))
                    }) {
                        self.shell_ui.active_side_tab = None;
                    }
                    self.sync_preview_ui();
                }
                if self.settings_ui.manage_models_workspace_id.as_deref()
                    == Some(workspace_id.as_str())
                {
                    self.clear_manage_models_state();
                }
                if self
                    .settings_ui
                    .developer_overflow_threshold_workspace
                    .as_deref()
                    == Some(workspace_id.as_str())
                {
                    self.settings_ui.developer_overflow_threshold_workspace = None;
                    self.settings_ui.developer_overflow_threshold_synced = None;
                    self.settings_ui.developer_overflow_threshold_edit = TextEdit::new("");
                }
                if self.active_workspace_id != prev_active_ws
                    || self.resolve_management_workspace_id() != prev_mgmt_ws.as_deref()
                {
                    self.clear_mcp_auth_drafts();
                }
                self.sync_active_workspace_mcp_servers();
                self.sync_active_workspace_plugins();
                self.sync_active_workspace_skills();
                self.sync_active_workspace_agent_profiles();
                self.sync_active_workspace_memories();
                self.sync_active_workspace_backups();
                if self
                    .canvas_document
                    .as_ref()
                    .is_some_and(|d| d.workspace_id == workspace_id)
                {
                    self.force_close_canvas_document();
                    self.pending_rpc_meta
                        .retain(|_, meta| meta.workspace_id != workspace_id);
                }
                self.sync_active_explorer_dir();
                self.persist_state();
                self.send_native(NativeCommand::StopWorkspaceServer {
                    workspace_id: workspace_id.clone(),
                });
                if removed {
                    self.send_native(NativeCommand::TrackAnalyticsEvent {
                        name: "workspace_removed".to_string(),
                        properties: json!({
                            "eventSource": "renderer",
                            "workspaceCount": self.workspaces.len(),
                        }),
                    });
                }
                self.send_ws(WsCommand::DisconnectWorkspace { workspace_id });
            }
            NativeAction::RestartWorkspaceServer(workspace_id) => {
                if let Some((path, yolo)) = self
                    .workspaces
                    .iter()
                    .find(|w| w.id == workspace_id)
                    .map(|w| (w.path.clone(), w.yolo))
                {
                    self.send_native(NativeCommand::StopWorkspaceServer {
                        workspace_id: workspace_id.clone(),
                    });
                    self.send_native(NativeCommand::StartWorkspaceServer {
                        workspace_id,
                        path,
                        yolo,
                    });
                }
            }
            NativeAction::StopWorkspaceServer(workspace_id) => {
                self.send_native(NativeCommand::StopWorkspaceServer { workspace_id });
            }
            NativeAction::ListWorkspaceFiles { workspace_id, dir } => {
                if let Some(root) = self.workspace_path(&workspace_id) {
                    let request_id = self.next_tag("ls");
                    let show_hidden = self.desktop_settings.show_hidden_files;
                    let resolved_dir = self.resolve_workspace_fs_path(&workspace_id, &dir);
                    if self.active_workspace_id.as_deref() == Some(workspace_id.as_str()) {
                        self.sync_watched_explorer_scope();
                    }
                    self.send_native(NativeCommand::ListWorkspaceFiles {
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
                    && let Some(root) = self.workspace_path(&workspace_id)
                {
                    let show_hidden = self.desktop_settings.show_hidden_files;
                    let resolved_dir = self.resolve_workspace_fs_path(&workspace_id, &dir);
                    self.send_native(NativeCommand::CopyDroppedFilesToWorkspace {
                        workspace_id,
                        workspace_root: root,
                        dir: resolved_dir,
                        paths,
                        show_hidden,
                    });
                }
            }
            NativeAction::LoadFilePreview { workspace_id, path } => {
                if let Some(root) = self.workspace_path(&workspace_id) {
                    let resolved_path = self.resolve_workspace_fs_path(&workspace_id, &path);
                    if self.should_open_in_canvas(&resolved_path) {
                        self.open_canvas_document(workspace_id, resolved_path);
                    } else if is_presentation_preview_path(&resolved_path) {
                        self.open_presentation_preview(workspace_id, root, resolved_path);
                    } else {
                        self.pending_presentation_rpcs.clear();
                        if self.canvas_document.as_ref().is_some_and(|d| !d.dirty()) {
                            self.close_canvas_document();
                        }
                        self.sync_watched_explorer_scope();
                        let request_id = self.next_tag("preview");
                        self.active_file_preview_request_id = Some(request_id.clone());
                        self.send_native(NativeCommand::ReadFilePreview {
                            request_id,
                            workspace_id,
                            workspace_root: root,
                            path: resolved_path,
                        });
                    }
                }
            }
            NativeAction::FetchImageBytes { request_id, url } => {
                self.send_native(NativeCommand::FetchImageBytes { request_id, url });
            }
            NativeAction::CopyText(text) => {
                self.send_native(NativeCommand::CopyText(text));
            }
            NativeAction::OpenExternalUrl(url) => {
                self.send_native(NativeCommand::OpenExternalUrl(url));
            }
            NativeAction::RevealInOs(path) => {
                let resolved = self.resolve_active_workspace_fs_path(&path);
                self.send_native(NativeCommand::RevealInOs(resolved));
            }
            NativeAction::OpenInDefaultApp(path) => {
                let resolved = self.resolve_active_workspace_fs_path(&path);
                self.last_launchable_window = self.window_mode;
                self.send_native(NativeCommand::OpenInDefaultApp {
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
                self.last_launchable_window = self.window_mode;
                self.send_native(NativeCommand::OpenArtifactPreview {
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
                    self.send_native(NativeCommand::TrashPath(path));
                }
            }
            NativeAction::RenameWorkspaceEntry {
                workspace_id,
                path,
                new_name,
            } => {
                if let Some(root) = self.workspace_path(&workspace_id) {
                    let request_id = self.next_tag("rename");
                    let resolved_path = self.resolve_workspace_fs_path(&workspace_id, &path);
                    self.send_native(NativeCommand::RenameWorkspaceEntry {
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
}
