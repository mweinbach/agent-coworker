use super::*;

impl AppState {
    pub(super) fn apply_ws_response(
        &mut self,
        workspace_id: &str,
        request_id: u64,
        method: &str,
        result: Result<Value, WsRpcError>,
    ) -> bool {
        if method == "cowork/memory/advanced/generate" {
            if !self
                .pending_memory_generation
                .get(workspace_id)
                .is_some_and(|(_, pending)| *pending == Some(request_id))
            {
                return false;
            }
            self.pending_memory_generation.remove(workspace_id);
            match result {
                Ok(payload) => {
                    let event = payload.get("event").unwrap_or(&payload);
                    self.apply_advanced_memory_list_event(workspace_id, event);
                    self.memory_generation_notice(
                        workspace_id,
                        NotificationTone::Success,
                        "Memory generation complete",
                        "Review saved memories in Profile & Memory.",
                    );
                }
                Err(error) => self.memory_generation_notice(
                    workspace_id,
                    NotificationTone::Error,
                    "Could not generate memory",
                    &error.message,
                ),
            }
            return true;
        }
        if crate::views::settings::tool_access::receive(
            self,
            workspace_id,
            request_id,
            method,
            &result,
        ) {
            return true;
        }
        if matches!(
            method,
            conversation_import::LIST_SOURCES
                | conversation_import::PREVIEW
                | conversation_import::IMPORT
        ) {
            conversation_import::receive(self, workspace_id, request_id, method, result);
            return true;
        }
        if matches!(method, "turn/start" | "command/execute")
            || (matches!(
                method,
                "cowork/session/model/set" | "cowork/session/config/set"
            ) && result.is_err())
        {
            self.finish_composer_turn(
                request_id,
                result.as_ref().map_err(|err| err.message.as_str()),
            );
        } else if method == "turn/steer" {
            self.finish_composer_steer(request_id, &result);
        }
        let payload = match result {
            Ok(v) => v,
            Err(err) => {
                self.apply_ws_error(workspace_id, request_id, method, err);
                return true;
            }
        };

        if self.handle_provider_response(workspace_id, request_id, method, &payload)
            || self.handle_spreadsheet_response(workspace_id, request_id, method, Ok(&payload))
            || self.handle_office_response(workspace_id, request_id, method, Ok(&payload))
        {
            return true;
        }

        if method.starts_with("cowork/provider/") {
            let errors = &mut self
                .workspace_runtime_by_id
                .entry(workspace_id.to_owned())
                .or_default()
                .provider_errors;
            let event = payload.get("event").unwrap_or(&payload);
            if event.get("ok").and_then(Value::as_bool) == Some(false) {
                let message = event
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Provider request failed. Try again.");
                errors.insert(method.to_owned(), message.to_owned());
            } else {
                errors.remove(method);
            }
        }

        if method == "cowork/memory/upsert"
            && let Some(pending) = self
                .pending_memory_upsert_rpc
                .take_if(|p| p.request_id == request_id)
        {
            let unchanged_draft = self.settings_ui.memory_dialog_open
                && pending.editor_generation == self.settings_ui.memory_editor_generation
                && pending.draft_fingerprint == self.settings_ui.memory_editor_fingerprint();
            if unchanged_draft {
                self.settings_ui.memory_dialog_open = false;
                self.settings_ui.memory_editing_key = None;
            }
        }
        if method == "cowork/memory/advanced/upsert"
            && let Some(pending) = self
                .pending_advanced_memory_upsert_rpc
                .take_if(|p| p.request_id == request_id)
        {
            let unchanged_draft = self.settings_ui.advanced_memory_dialog_open
                && pending.editor_generation == self.settings_ui.advanced_memory_editor_generation
                && pending.draft_fingerprint
                    == self.settings_ui.advanced_memory_editor_fingerprint();
            if unchanged_draft {
                self.settings_ui.advanced_memory_dialog_open = false;
                self.settings_ui.advanced_memory_editing_slug = None;
            }
        }

        if method == "cowork/session/model/set"
            && let Some(change) = self.pending_model_set_by_rpc_id.remove(&request_id)
        {
            self.send_turn_held_for_setting_change(workspace_id, &change.thread_id, request_id);
        }
        if method == "thread/section/upsert"
            && let Some(pending) = self.pending_section_create_by_rpc_id.remove(&request_id)
        {
            self.assign_thread_to_created_section(workspace_id, pending);
        }
        if method == "thread/project/set"
            && let Some(pending) = self.pending_project_move_by_rpc_id.remove(&request_id)
        {
            self.refresh_thread_move_destination(&pending.project_id);
        }

        match method {
            "command/list" => {
                if let Some(cmds) = payload
                    .get("commands")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<Vec<CommandInfo>>(v).ok())
                {
                    self.commands_by_workspace
                        .insert(workspace_id.to_string(), cmds);
                }
            }
            "thread/list" => self.apply_thread_list_response(workspace_id, &payload),
            "thread/start" => self.apply_thread_start_response(workspace_id, request_id, &payload),
            "thread/fork" => self.apply_thread_fork_response(workspace_id, &payload),
            "thread/read" | "thread/hydrate" => {
                let pending_tid = self.pending_hydrate_threads_by_rpc_id.remove(&request_id);
                if payload.get("coworkSnapshot").is_some() {
                    self.apply_thread_snapshot_response(workspace_id, &payload);
                } else if let Some(tid) = payload
                    .get("thread")
                    .and_then(|t| t.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or(pending_tid)
                {
                    let thread_seq = payload
                        .get("thread")
                        .and_then(|t| t.get("lastEventSeq"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let already_hydrated = self
                        .thread_runtime_by_id
                        .get(&tid)
                        .is_some_and(|rt| rt.hydrated && !rt.feed.is_empty());
                    if let Some(rt) = self.thread_runtime_by_id.get_mut(&tid) {
                        if !workspace_id.is_empty() {
                            rt.workspace_id = Some(workspace_id.to_string());
                        }
                        let stale = thread_seq > 0 && rt.last_event_seq > thread_seq;
                        if !stale {
                            reconcile_thread_running_status(rt, &payload);
                        }
                        if already_hydrated {
                            rt.hydrating = false;
                        }
                    } else if extract_thread_running_status(&payload).is_some() {
                        let rt = self.thread_runtime_by_id.entry(tid.clone()).or_default();
                        if !workspace_id.is_empty() {
                            rt.workspace_id = Some(workspace_id.to_string());
                        }
                        reconcile_thread_running_status(rt, &payload);
                    }
                    if !already_hydrated {
                        self.request_local_transcript(&tid);
                    }
                }
            }
            "thread/resume" => {
                let pending_tid = self
                    .pending_resume_threads_by_rpc_id
                    .remove(&request_id)
                    .or_else(|| self.pending_hydrate_threads_by_rpc_id.remove(&request_id));
                let resumed_tid = payload
                    .get("thread")
                    .and_then(|t| t.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or(pending_tid);
                if let Some(tid) = resumed_tid {
                    self.subscribed_threads_by_workspace
                        .entry(workspace_id.to_string())
                        .or_default()
                        .insert(tid.clone());
                    let needs_snapshot = payload.get("replayHealth").is_some_and(|rh| {
                        rh.get("snapshotRequired").and_then(Value::as_bool) == Some(true)
                            || rh.get("trusted").and_then(Value::as_bool) == Some(false)
                    });
                    if payload.get("coworkSnapshot").is_some() {
                        self.apply_thread_snapshot_response(workspace_id, &payload);
                    } else if needs_snapshot {
                        let rt = self.thread_runtime_by_id.entry(tid.clone()).or_default();
                        if !workspace_id.is_empty() {
                            rt.workspace_id = Some(workspace_id.to_string());
                        }
                        rt.last_event_seq = 0;
                        rt.hydrating = true;
                        rt.snapshot_required = true;
                        rt.stale_snapshot_retries = 0;
                        let params = ThreadHydrateParams {
                            thread_id: tid.clone(),
                            after_seq: None,
                            include_turns: Some(true),
                        };
                        if let Some(req_id) =
                            self.send_ws_typed(workspace_id, "thread/hydrate", &params, true)
                        {
                            self.pending_hydrate_threads_by_rpc_id.insert(req_id, tid);
                        }
                    } else if extract_thread_running_status(&payload).is_some() {
                        let thread_seq = payload
                            .get("thread")
                            .and_then(|t| t.get("lastEventSeq"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let rt = self.thread_runtime_by_id.entry(tid).or_default();
                        if !workspace_id.is_empty() {
                            rt.workspace_id = Some(workspace_id.to_string());
                        }
                        let stale = thread_seq > 0 && rt.last_event_seq > thread_seq;
                        if !stale {
                            reconcile_thread_running_status(rt, &payload);
                        }
                    }
                }
            }
            "cowork/session/title/set" => {
                self.apply_thread_title(
                    payload.get("event").unwrap_or(&payload),
                    Some(ThreadTitleSource::Manual),
                );
            }
            "cowork/session/delete" => {
                let pending_tid = self.pending_delete_threads_by_rpc_id.remove(&request_id);
                let evt = payload.get("event").unwrap_or(&payload);
                let target_id = evt
                    .get("targetSessionId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or(pending_tid);
                if let Some(tid) = target_id {
                    self.reconcile_deleted_thread(workspace_id, &tid);
                }
            }
            "cowork/creation/preflight" => {
                if self
                    .latest_creation_preflight_rpc_id
                    .is_none_or(|latest| latest == request_id)
                    && let Ok(preflight) =
                        serde_json::from_value::<CreationPreflightResult>(payload.clone())
                {
                    if preflight.ready
                        && preflight
                            .checks
                            .iter()
                            .all(|c| c.status == "ready" || c.status == "ok")
                    {
                        self.shell_ui.dismissed_readiness_signature = None;
                    }
                    self.workspace_creation_preflight = Some(preflight);
                }
            }
            "cowork/runtime/diagnostics/read" => {
                if let Ok(diag) = serde_json::from_value::<RuntimeDiagnosticsReadResult>(payload) {
                    self.runtime_diagnostics = Some(diag);
                }
            }
            "cowork/runtime/libreoffice/check" => {
                let target = payload.get("event").unwrap_or(&payload);
                if let Ok(parsed) =
                    serde_json::from_value::<RuntimeLibreOfficeCheckResult>(target.clone())
                {
                    self.libreoffice_status = serde_json::to_value(&parsed).ok();
                    self.libreoffice_check = Some(parsed);
                } else {
                    self.libreoffice_status = Some(payload);
                }
            }
            "cowork/session/defaults/apply" => {
                let target = payload.get("event").unwrap_or(&payload);
                if let Some((ws_id, ack_gen)) =
                    self.in_flight_defaults_apply_by_rpc_id.remove(&request_id)
                {
                    let has_newer = self
                        .pending_defaults_apply_by_workspace
                        .get(&ws_id)
                        .is_some_and(|pending| pending.generation > ack_gen);
                    if has_newer {
                        if self.is_workspace_ws_connected(&ws_id) {
                            self.flush_pending_workspace_defaults(&ws_id, false);
                        } else {
                            self.ensure_workspace_server_started(&ws_id);
                        }
                    } else {
                        self.pending_defaults_apply_by_workspace.remove(&ws_id);
                        self.apply_session_config_event(workspace_id, target);
                        self.refresh_visible_backups_for(workspace_id);
                        self.flush_memory_generation(workspace_id);
                    }
                } else {
                    self.apply_session_config_event(workspace_id, target);
                }
            }
            "cowork/session/config/set" => {
                let target = payload.get("event").unwrap_or(&payload);
                let effort_change = self
                    .pending_reasoning_effort_config_by_rpc_id
                    .remove(&request_id);
                self.apply_session_config_event(workspace_id, target);
                if let Some((tid, _, _)) = effort_change {
                    self.send_turn_held_for_setting_change(workspace_id, &tid, request_id);
                }
                if let Some(tid) = self.pending_draft_config_by_rpc_id.remove(&request_id) {
                    self.flush_next_pending_message(workspace_id, &tid);
                }
            }
            "cowork/session/usageBudget/set" => {
                let target = payload.get("event").unwrap_or(&payload);
                self.apply_session_usage_event(target);
            }
            "cowork/provider/catalog/read" => {
                let scope = self
                    .pending_provider_catalog_read_rpcs
                    .remove(&request_id)
                    .and_then(|(_, provider)| provider);
                if let Some(provider_id) = scope {
                    let prev_for_provider = self
                        .last_applied_provider_catalog_by_provider
                        .get(&provider_id)
                        .copied()
                        .unwrap_or(0);
                    if request_id == 0
                        || (request_id >= self.last_applied_provider_catalog_rpc_id
                            && request_id >= prev_for_provider)
                    {
                        if request_id > 0 {
                            self.last_applied_provider_catalog_by_provider
                                .insert(provider_id.clone(), request_id);
                        }
                        self.apply_provider_catalog_event_scoped(
                            &payload,
                            Some(&provider_id),
                            request_id,
                            false,
                        );
                    }
                } else if request_id == 0 || request_id >= self.last_applied_provider_catalog_rpc_id
                {
                    self.last_applied_provider_catalog_rpc_id =
                        self.last_applied_provider_catalog_rpc_id.max(request_id);
                    self.apply_provider_catalog_event_scoped(&payload, None, request_id, false);
                }
                self.finish_provider_catalog_refresh_rpc(workspace_id, request_id);
            }
            "cowork/provider/model/setEnabled" => {
                // Do not advance `last_applied_provider_catalog_rpc_id` — an in-flight
                // `catalog/read` issued earlier must still land when it finishes.
                if let Some((_, provider_id, entries)) =
                    self.pending_model_pref_updates.remove(&request_id)
                {
                    if request_id > 0 && !self.pending_provider_catalog_read_rpcs.is_empty() {
                        for (model_id, _, requested_enabled) in entries {
                            let key = (provider_id.clone(), model_id);
                            let keep = self
                                .recently_confirmed_model_prefs
                                .get(&key)
                                .is_none_or(|&(_, prev_id)| request_id >= prev_id);
                            if keep {
                                self.recently_confirmed_model_prefs
                                    .insert(key, (requested_enabled, request_id));
                            }
                        }
                    }
                    if !self.apply_model_set_enabled_response(&provider_id, &payload) {
                        self.apply_provider_catalog_event_scoped(&payload, None, 0, true);
                    }
                } else {
                    self.apply_provider_catalog_event_scoped(&payload, None, 0, true);
                }
            }
            "cowork/provider/customModel/add"
            | "cowork/provider/customModel/delete"
            | "cowork/provider/model/resetEnabled"
            | "cowork/provider/model/setCompaction" => {
                // Snapshot responses preserve previously fetched reachability state and never
                // discard an in-flight `catalog/read`.
                self.apply_provider_catalog_event_scoped(&payload, None, 0, true);
            }
            "cowork/provider/authMethods/read" => {
                self.apply_provider_auth_methods_event(&payload);
            }
            "cowork/provider/status/refresh" => {
                self.apply_provider_status_event(workspace_id, &payload);
            }
            "cowork/provider/auth/authorize" => {
                self.apply_provider_auth_authorize_response(workspace_id, payload);
            }
            "cowork/provider/auth/callback"
            | "cowork/provider/auth/setApiKey"
            | "cowork/provider/auth/setConfig" => {
                if method == "cowork/provider/auth/setApiKey" {
                    self.pending_provider_api_key_rpcs.remove(&request_id);
                }
                let evt = payload.get("event").unwrap_or(&payload);
                self.last_auth_result = Some(evt.clone());
                if evt.get("ok").and_then(Value::as_bool) != Some(false) {
                    if method == "cowork/provider/auth/callback" {
                        let done_provider = evt.get("provider").and_then(Value::as_str);
                        let matches_active = self.last_auth_challenge.as_ref().is_some_and(|ch| {
                            let target = ch.get("event").unwrap_or(ch);
                            done_provider.is_none()
                                || target.get("provider").and_then(Value::as_str) == done_provider
                        });
                        if matches_active {
                            self.last_auth_challenge = None;
                        }
                    }
                    self.request_provider_catalog_refresh(workspace_id, true);
                }
            }
            "cowork/provider/auth/logout" => {
                let evt = payload.get("event").unwrap_or(&payload);
                self.last_auth_result = Some(evt.clone());
                if evt.get("ok").and_then(Value::as_bool) != Some(false) {
                    // The server dropped the provider's models and config refs; drop the ones this
                    // client owns too, so no draft or default keeps aiming new chats at it.
                    if let Some(provider) = evt.get("provider").and_then(Value::as_str)
                        && self.purge_provider_references(provider)
                    {
                        self.bump_workspaces_rev();
                        self.persist_state();
                    }
                    self.request_provider_catalog_refresh(workspace_id, true);
                }
            }
            "cowork/provider/codexAppServer/status" | "cowork/provider/codexAppServer/update" => {
                self.codex_app_server_status = Some(payload.clone());
                let status_val = payload.get("status").cloned().unwrap_or(payload);
                self.provider_runtime_status_by_id
                    .insert("codex-cli".to_string(), status_val);
            }
            "cowork/provider/runtime/status" | "cowork/provider/runtime/update" => {
                if method == "cowork/provider/runtime/status" {
                    self.pending_provider_runtime_status_rpcs
                        .remove(&request_id);
                }
                if let Some(provider_id) = payload
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let status_val = payload
                        .get("status")
                        .cloned()
                        .unwrap_or_else(|| payload.clone());
                    let prev_version = self
                        .provider_runtime_status_by_id
                        .get(provider_id)
                        .and_then(|v| v.get("version"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let new_version = status_val
                        .get("version")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    if provider_id == "codex-cli" {
                        self.codex_app_server_status = Some(payload.clone());
                    }
                    self.provider_runtime_status_by_id
                        .insert(provider_id.to_string(), status_val);
                    let should_refresh_catalog = method == "cowork/provider/runtime/update"
                        || (matches!(provider_id, "antigravity-acp" | "codex-cli")
                            && prev_version.is_some()
                            && prev_version != new_version);
                    if should_refresh_catalog {
                        self.request_provider_catalog_refresh(workspace_id, true);
                    }
                }
            }
            "cowork/provider/lmstudio/local/status" => {
                self.apply_lmstudio_local_status(workspace_id, &payload);
            }
            "cowork/provider/lmstudio/local/start" => {
                self.apply_lmstudio_local_status(workspace_id, &payload);
                if self
                    .pending_lmstudio_start_rpc
                    .as_ref()
                    .is_some_and(|(id, ws)| *id == request_id && ws == workspace_id)
                {
                    self.pending_lmstudio_start_rpc = None;
                    let status_obj = payload.get("status").unwrap_or(&payload);
                    let ok = status_obj
                        .get("ok")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    if ok {
                        if let Some(modal) = self.lmstudio_start_modal.take()
                            && let Some(thread_id) = modal.thread_id
                        {
                            self.dispatch(Action::Chat(ChatAction::RetryFailedTurn { thread_id }));
                        }
                    } else if let Some(modal) = self.lmstudio_start_modal.as_mut() {
                        modal.starting = false;
                        modal.error = status_obj
                            .get("message")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .or_else(|| Some("Failed to start LM Studio server.".to_string()));
                    }
                }
            }
            "cowork/mcp/list"
            | "cowork/mcp/servers/read"
            | "cowork/mcp/server/upsert"
            | "cowork/mcp/server/delete"
            | "cowork/mcp/server/setEnabled" => {
                let evt = payload.get("event").unwrap_or(&payload);
                self.update_mcp_servers_from_event(workspace_id, evt);
                if method == "cowork/mcp/server/upsert"
                    && self
                        .pending_mcp_upsert_rpc
                        .as_ref()
                        .is_some_and(|(id, ws)| *id == request_id && ws == workspace_id)
                {
                    self.pending_mcp_upsert_rpc = None;
                    self.settings_ui.mcp_editor_open = false;
                    self.settings_ui.mcp_editor_saving = false;
                    self.settings_ui.mcp_editing_name = None;
                    self.settings_ui.mcp_editing_source = None;
                    self.settings_ui.mcp_editing_base_config = None;
                    self.settings_ui.mcp_editor_error = None;
                }
            }
            "thread/archived/set" => {
                if let Some(thread_val) = payload.get("thread")
                    && let Some(tid) = thread_val.get("id").and_then(Value::as_str)
                {
                    let archived = thread_val
                        .get("archived")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let archived_at = thread_val
                        .get("archivedAt")
                        .and_then(Value::as_i64)
                        .or_else(|| {
                            thread_val
                                .get("archivedAt")
                                .and_then(Value::as_str)
                                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                                .map(|dt| dt.timestamp_millis())
                        })
                        .unwrap_or_else(|| self.wall_clock_ms());
                    let title = thread_val
                        .get("title")
                        .or_else(|| thread_val.get("name"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| {
                            self.threads
                                .iter()
                                .find(|t| t.id == tid)
                                .map(|t| t.title.clone())
                        })
                        .unwrap_or_default();
                    if let Some(t) = self.threads.iter_mut().find(|t| t.id == tid) {
                        t.archived = archived;
                        t.archived_at = archived.then_some(archived_at);
                        self.bump_threads_rev();
                    }
                    self.archived_threads.retain(|t| t.id != tid);
                    if archived {
                        self.archived_threads.insert(
                            0,
                            ArchivedThreadSummary {
                                id: tid.to_string(),
                                workspace_id: workspace_id.to_string(),
                                project_id: self
                                    .threads
                                    .iter()
                                    .find(|thread| thread.id == tid)
                                    .and_then(|thread| thread.project_id.clone()),
                                title,
                                archived_at,
                            },
                        );
                    }
                    if !self.scene_mode {
                        self.persist_state();
                    }
                }
            }
            "cowork/mcp/server/validate" => {
                let evt = payload.get("event").unwrap_or(&payload);
                self.apply_mcp_validation_event(workspace_id, evt);
            }
            "cowork/mcp/server/auth/authorize"
            | "cowork/mcp/server/auth/callback"
            | "cowork/mcp/server/auth/setApiKey" => {
                let evt = payload.get("event").unwrap_or(&payload);
                self.apply_mcp_auth_event(workspace_id, evt);
            }
            "cowork/agentProfiles/catalog/read"
            | "cowork/agentProfiles/upsert"
            | "cowork/agentProfiles/delete"
            | "cowork/agentProfiles/copy"
            | "cowork/agentProfiles/workspaceAvailability/set" => {
                let evt = payload.get("event").unwrap_or(&payload);
                self.apply_agent_profiles_catalog_event(workspace_id, evt);
                if method == "cowork/agentProfiles/upsert"
                    && self
                        .pending_agent_profile_upsert_rpc
                        .as_ref()
                        .is_some_and(|(id, ws)| *id == request_id && ws == workspace_id)
                {
                    self.pending_agent_profile_upsert_rpc = None;
                    self.settings_ui.subagent_saving = false;
                    self.settings_ui.subagent_save_error = None;
                    self.settings_ui.subagent_dialog_open = false;
                    self.settings_ui.subagent_editing_id = None;
                }
            }
            "cowork/memory/list" | "cowork/memory/upsert" | "cowork/memory/delete" => {
                let target = payload.get("event").unwrap_or(&payload);
                self.apply_memory_list_event(workspace_id, target);
            }
            "cowork/memory/advanced/list"
            | "cowork/memory/advanced/upsert"
            | "cowork/memory/advanced/delete" => {
                let target = payload.get("event").unwrap_or(&payload);
                self.apply_advanced_memory_list_event(workspace_id, target);
            }
            "cowork/connectors/openai-native/list"
            | "cowork/connectors/openai-native/refresh"
            | "cowork/connectors/openai-native/setEnabled" => {
                if request_id == 0 || request_id >= self.last_applied_openai_connectors_rpc_id {
                    self.last_applied_openai_connectors_rpc_id =
                        self.last_applied_openai_connectors_rpc_id.max(request_id);
                    let target = payload.get("event").unwrap_or(&payload);
                    if let Some(arr) = target.get("connectors").and_then(Value::as_array) {
                        self.openai_native_connectors = arr.clone();
                    }
                }
            }
            "cowork/plugins/read"
            | "cowork/plugins/catalog/read"
            | "cowork/plugins/enable"
            | "cowork/plugins/disable"
            | "cowork/plugins/delete"
            | "cowork/plugins/install"
            | "cowork/plugins/update" => {
                if let Some(events) = payload.get("events").and_then(Value::as_array) {
                    let now_ms = self.wall_clock_ms();
                    for ev in events {
                        self.reduce_cowork_event(workspace_id, ev, now_ms);
                    }
                } else {
                    let target = payload.get("event").unwrap_or(&payload);
                    self.apply_plugins_catalog_event(workspace_id, target);
                }
            }
            "cowork/skills/list"
            | "cowork/skills/catalog/read"
            | "cowork/skills/enable"
            | "cowork/skills/disable"
            | "cowork/skills/delete"
            | "cowork/skills/install"
            | "cowork/skills/installation/enable"
            | "cowork/skills/installation/disable"
            | "cowork/skills/installation/delete"
            | "cowork/skills/installation/update"
            | "cowork/skills/installation/copy" => {
                let target = payload.get("event").unwrap_or(&payload);
                if target.get("catalog").is_some() {
                    self.apply_skills_catalog_event(workspace_id, target);
                } else {
                    self.apply_skills_list_event(workspace_id, target);
                }
            }
            "cowork/marketplaces/read"
            | "cowork/marketplaces/add"
            | "cowork/marketplaces/remove" => {
                if request_id == 0 || request_id >= self.last_applied_marketplaces_rpc_id {
                    self.last_applied_marketplaces_rpc_id =
                        self.last_applied_marketplaces_rpc_id.max(request_id);
                    let target = payload.get("event").unwrap_or(&payload);
                    if let Some(arr) = target.get("marketplaces").and_then(Value::as_array) {
                        self.marketplaces = arr.clone();
                    }
                }
            }
            "cowork/skills/improvement/status"
            | "cowork/skills/improvement/run"
            | "cowork/skills/improvement/restore" => {
                self.workspace_runtime_by_id
                    .entry(workspace_id.to_string())
                    .or_default()
                    .skill_improvement_status = Some(payload);
            }
            "cowork/backups/workspace/read"
            | "cowork/backups/workspace/checkpoint"
            | "cowork/backups/workspace/deleteCheckpoint"
            | "cowork/backups/workspace/deleteEntry"
            | "cowork/backups/workspace/restore" => {
                let target = payload.get("event").unwrap_or(&payload);
                if let Some(arr) = target
                    .get("entries")
                    .or_else(|| target.get("backups"))
                    .and_then(Value::as_array)
                {
                    let parsed = arr.iter().filter_map(parse_backup_summary).collect();
                    self.apply_workspace_backups_snapshot(
                        workspace_id,
                        parsed,
                        method == "cowork/backups/workspace/deleteEntry",
                    );
                }
                if method == "cowork/backups/workspace/restore" {
                    self.apply_workspace_backup_restore(workspace_id, payload);
                }
            }
            "cowork/backups/workspace/delta/read" => {
                let target = payload.get("event").unwrap_or(&payload);
                if let Some(delta) = parse_backup_delta(target) {
                    self.apply_workspace_backup_delta(workspace_id, delta);
                }
            }
            "workspace/list" => {
                let pending = self.pending_workspace_list_rpcs.remove(&request_id);
                let stale = pending
                    .as_ref()
                    .is_some_and(|(_, seq)| *seq != self.workspace_mutation_seq);
                if !stale && let Some(arr) = payload.get("workspaces").and_then(Value::as_array) {
                    self.reconcile_workspace_list_response(arr);
                }
                let queued = self.workspace_list_refresh_queued.remove(workspace_id);
                if (stale || queued) && self.workspaces.iter().any(|w| w.id == workspace_id) {
                    self.request_workspace_list_refresh(workspace_id);
                }
            }
            "task/list" => {
                if let Some(arr) = payload.get("tasks").and_then(Value::as_array) {
                    self.tasks.retain(|task| task.workspace_id != workspace_id);
                    self.tasks.extend(
                        arr.iter()
                            .filter_map(|v| parse_task_summary(v, workspace_id)),
                    );
                    self.reconcile_source_task_locks_for_workspace(workspace_id);
                }
            }
            "task/read"
            | "task/create"
            | "task/updateBrief"
            | "task/questions/resolve"
            | "task/accept"
            | "task/requestChanges"
            | "task/cancel"
            | "task/reopen"
            | "task/retry"
            | "task/thread/create" => {
                let task_val = payload.get("task").unwrap_or(&payload);
                if method == "task/create" {
                    if self
                        .pending_task_create_rpc
                        .as_ref()
                        .is_none_or(|(id, _)| *id == request_id)
                    {
                        self.pending_task_create_rpc = None;
                        self.shell_ui.reset_task_create_draft();
                    }
                    if let Some(tid) = task_val.get("id").and_then(Value::as_str) {
                        let old_key = self.composer_key();
                        self.nav.update(NavigationPatch {
                            view: Some(ViewId::Task),
                            active_task_id: Some(Some(tid.to_string())),
                            active_thread_id: Some(None),
                            ..Default::default()
                        });
                        self.sync_composer_edit_across_switch(&old_key, &self.composer_key());
                    }
                }
                if method == "task/questions/resolve"
                    && let Some(pending) = self.pending_task_questions_rpcs.remove(&request_id)
                {
                    for qid in &pending.question_ids {
                        let key = (pending.task_id.clone(), qid.clone());
                        self.shell_ui.task_question_answers.remove(&key);
                        self.shell_ui.task_question_reply_edits.remove(&key);
                    }
                }
                if method == "task/requestChanges" {
                    if let Some((fb_ws_id, fb_task_id)) =
                        self.pending_task_feedback_rpcs.remove(&request_id)
                    {
                        self.shell_ui.clear_task_feedback(&fb_ws_id, &fb_task_id);
                    } else if let Some(tid) = task_val.get("id").and_then(Value::as_str) {
                        self.shell_ui.clear_task_feedback(workspace_id, tid);
                    }
                }
                self.apply_task_record_update(workspace_id, task_val);
                if matches!(method, "task/read" | "task/create" | "task/thread/create")
                    && self.route().view == ViewId::Task
                    && let Some(task) = self.active_task.as_ref()
                    && self.route().active_task_id.as_deref() == Some(task.summary.id.as_str())
                    && task_val.get("id").and_then(Value::as_str) == Some(task.summary.id.as_str())
                {
                    let selected = if method == "task/thread/create" {
                        payload
                            .get("thread")
                            .and_then(|v| v.get("id"))
                            .and_then(Value::as_str)
                    } else {
                        self.route().active_thread_id.as_deref()
                    };
                    let next = task
                        .threads
                        .iter()
                        .find(|t| Some(t.session_id.as_str()) == selected)
                        .or_else(|| task.threads.first());
                    if let Some(thread) = next
                        && (self.route().active_thread_id.as_ref() != Some(&thread.session_id)
                            || method == "task/thread/create")
                    {
                        self.dispatch(Action::Navigate(NavAction::OpenThread(
                            thread.session_id.clone(),
                        )));
                    }
                }
            }
            "task/artifact/read"
            | "task/artifact/version/accept"
            | "task/artifact/version/restore" => {
                let pending = self.pending_task_artifact_rpcs.remove(&request_id);
                let detail = payload.get("detail").cloned().unwrap_or(payload.clone());
                let artifact_id = detail
                    .get("artifact")
                    .and_then(|a| a.get("id"))
                    .or_else(|| detail.get("id").or_else(|| detail.get("artifactId")))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| pending.as_ref().map(|p| p.artifact_id.clone()));
                let response_task_id = detail
                    .get("artifact")
                    .and_then(|a| a.get("taskId"))
                    .or_else(|| detail.get("taskId"))
                    .or_else(|| payload.get("task").and_then(|t| t.get("id")))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let preview_version_id = detail
                    .get("latestVersionId")
                    .or_else(|| detail.get("currentVersionId"))
                    .or_else(|| {
                        detail.get("artifact").and_then(|a| {
                            a.get("latestVersionId")
                                .or_else(|| a.get("currentVersionId"))
                        })
                    })
                    .and_then(Value::as_str)
                    .or_else(|| {
                        detail
                            .get("versions")
                            .and_then(Value::as_array)
                            .and_then(|arr| arr.last())
                            .and_then(|v| v.get("id"))
                            .and_then(Value::as_str)
                    })
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string);
                if let Some(task_val) = payload.get("task") {
                    self.apply_task_record_update_inner(
                        workspace_id,
                        task_val,
                        artifact_id.as_deref(),
                    );
                }
                let mut preview_to_fetch: Option<(String, String, String)> = None;
                if let Some(active) = self.active_task.as_mut() {
                    let nav_matches = self
                        .nav
                        .current()
                        .active_task_id
                        .as_deref()
                        .is_none_or(|nav_tid| nav_tid == active.summary.id);
                    let ws_matches = active.summary.workspace_id == workspace_id
                        && pending
                            .as_ref()
                            .is_none_or(|p| p.workspace_id == active.summary.workspace_id);
                    let has_owner_identity = response_task_id.is_some() || pending.is_some();
                    let task_matches = has_owner_identity
                        && response_task_id
                            .as_deref()
                            .is_none_or(|tid| active.summary.id == tid)
                        && pending
                            .as_ref()
                            .is_none_or(|p| active.summary.id == p.task_id);
                    if nav_matches && ws_matches && task_matches {
                        if let Some(aid) = artifact_id.as_ref() {
                            reconcile_artifact_detail_into_list(
                                &mut active.artifacts,
                                aid,
                                &detail,
                            );
                            active
                                .artifact_details_by_id
                                .insert(aid.clone(), detail.clone());
                        }
                        active.active_artifact_detail = Some(detail);
                        active.selected_artifact_version_id = preview_version_id.clone();
                        if let (Some(aid), Some(vid)) = (artifact_id, preview_version_id) {
                            let has_valid_preview = active
                                .artifact_previews_by_version_id
                                .get(&vid)
                                .is_some_and(|p| {
                                    p.get("kind").and_then(Value::as_str) != Some("error")
                                });
                            if !has_valid_preview {
                                active.artifact_previews_by_version_id.remove(&vid);
                                preview_to_fetch = Some((active.summary.id.clone(), aid, vid));
                            }
                        }
                    }
                }
                if let Some((tid, aid, vid)) = preview_to_fetch {
                    self.request_artifact_version_preview(workspace_id, &tid, &aid, &vid);
                }
            }
            "task/artifact/version/preview" => {
                let Some(pending) = self.pending_task_artifact_rpcs.remove(&request_id) else {
                    return false;
                };
                let response_version_id = payload
                    .get("versionId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string)
                    .or_else(|| pending.version_id.clone());
                let Some(version_id) = response_version_id else {
                    return false;
                };
                if let Some(expected_vid) = pending.version_id.as_deref()
                    && expected_vid != version_id
                {
                    return false;
                }
                let Some(preview) = payload.get("preview").filter(|v| v.is_object()) else {
                    return false;
                };
                if let Some(active) = self.active_task.as_mut() {
                    let nav_matches = self
                        .nav
                        .current()
                        .active_task_id
                        .as_deref()
                        .is_none_or(|nav_tid| nav_tid == active.summary.id);
                    let ws_matches = active.summary.workspace_id == workspace_id
                        && pending.workspace_id == active.summary.workspace_id;
                    let task_matches = active.summary.id == pending.task_id;
                    if nav_matches && ws_matches && task_matches {
                        active
                            .artifact_previews_by_version_id
                            .insert(version_id, preview.clone());
                    }
                }
            }
            "cowork/workspace/document/open"
            | "cowork/workspace/document/revision"
            | "cowork/workspace/document/save"
            | "cowork/workspace/document/saveAs" => {
                return self.apply_canvas_rpc_response(request_id, method, &payload);
            }
            "cowork/workspace/document/close" => {
                self.pending_canvas_rpcs.remove(&request_id);
                return false;
            }
            "cowork/workspace/presentation/preview" => {
                self.apply_presentation_preview_response(request_id, &payload);
            }
            _ => {}
        }
        true
    }

    /// Sends the deferred `thread/section/set` once the server has created the section,
    /// unless the chat has since been moved out of it.
    fn assign_thread_to_created_section(
        &mut self,
        workspace_id: &str,
        pending: PendingThreadSectionCreate,
    ) {
        let still_placed = self.threads.iter().any(|thread| {
            thread.id == pending.thread_id
                && thread.section_id.as_deref() == Some(pending.section_id.as_str())
        });
        if still_placed {
            let _ = self.send_ws_request(
                workspace_id,
                "thread/section/set",
                json!({ "threadId": pending.thread_id, "sectionId": pending.section_id }),
                false,
            );
        }
    }

    /// Undoes the optimistic section and placement after the server rejected the section,
    /// so the sidebar does not show a chat inside a section the server does not have.
    fn roll_back_thread_section_create(&mut self, pending: PendingThreadSectionCreate) {
        self.thread_sections
            .retain(|section| section.id != pending.section_id);
        for thread in self
            .threads
            .iter_mut()
            .filter(|thread| thread.section_id.as_deref() == Some(pending.section_id.as_str()))
        {
            thread.section_id = if thread.id == pending.thread_id {
                pending.previous_section_id.clone()
            } else {
                None
            };
        }
        self.bump_threads_rev();
        if !self.scene_mode {
            self.persist_state();
        }
    }

    /// Fetches the destination project's chats once the server has moved a chat there, so
    /// the sidebar picks up the server's record of the moved chat.
    fn refresh_thread_move_destination(&mut self, project_id: &str) {
        let Some(cwd) = self.workspace_path(project_id) else {
            return;
        };
        let params = ThreadListParams {
            cwd: Some(cwd),
            project_id: Some(project_id.to_string()),
            limit: None,
            offset: None,
        };
        let _ = self.send_ws_typed(project_id, "thread/list", &params, false);
    }

    /// Puts a chat back in the project and section it came from after the server refused to
    /// move it, unless it has been moved elsewhere since.
    fn roll_back_thread_project_move(&mut self, pending: PendingThreadProjectMove) {
        let Some(thread) = self.threads.iter_mut().find(|thread| {
            thread.id == pending.thread_id
                && thread.project_id.as_deref() == Some(pending.project_id.as_str())
        }) else {
            return;
        };
        thread.project_id = pending.previous_project_id;
        thread.section_id = pending.previous_section_id;
        self.bump_threads_rev();
        if !self.scene_mode {
            self.persist_state();
        }
    }

    fn apply_ws_error(
        &mut self,
        workspace_id: &str,
        request_id: u64,
        method: &str,
        err: WsRpcError,
    ) {
        if self.handle_provider_error(workspace_id, request_id, method, &err.message)
            || self.handle_spreadsheet_response(workspace_id, request_id, method, Err(&err.message))
            || self.handle_office_response(workspace_id, request_id, method, Err(&err.message))
        {
            return;
        }
        if method == "thread/section/upsert"
            && let Some(pending) = self.pending_section_create_by_rpc_id.remove(&request_id)
        {
            self.roll_back_thread_section_create(pending);
        }
        if method == "thread/project/set"
            && let Some(pending) = self.pending_project_move_by_rpc_id.remove(&request_id)
        {
            self.roll_back_thread_project_move(pending);
        }
        if method.starts_with("cowork/backups/workspace/") {
            // An earlier read can fail after the user has turned backups off.
            if method == "cowork/backups/workspace/read" && !self.backups_enabled(workspace_id) {
                return;
            }
            let name = self
                .workspaces
                .iter()
                .find(|w| w.id == workspace_id)
                .map(|w| w.name.as_str())
                .unwrap_or(workspace_id);
            let operation = match method {
                "cowork/backups/workspace/read" => "load backups",
                "cowork/backups/workspace/delta/read" => "inspect changes",
                "cowork/backups/workspace/checkpoint" => "create checkpoint",
                "cowork/backups/workspace/restore" => "restore backup",
                _ => "delete backup",
            };
            self.dispatch(Action::Shell(ShellAction::PushToast {
                key: format!("backup-error-{workspace_id}"),
                title: format!("Could not {operation} for {name}"),
                description: Some(err.message),
                tone: NotificationTone::Error,
            }));
            return;
        }
        if method == "cowork/workspace/presentation/preview" {
            self.apply_presentation_preview_error(request_id, &err);
            return;
        }
        if let Some(draft_id) = self.pending_draft_threads_by_rpc_id.remove(&request_id) {
            let queued_cids: Vec<String> = self
                .pending_thread_messages
                .get(&draft_id)
                .map(|q| {
                    q.iter()
                        .filter_map(|m| m.client_message_id.clone())
                        .collect()
                })
                .unwrap_or_default();
            let first_msg = self
                .pending_thread_messages
                .get(&draft_id)
                .and_then(|q| q.front())
                .cloned();
            let rt = self.thread_runtime_by_id.entry(draft_id).or_default();
            for cid in &queued_cids {
                let optimistic_id = format!("optimistic-{cid}");
                rt.retain_feed(|item| feed_item_id(item) != optimistic_id);
            }
            rt.pending_turn_count = 0;
            rt.bump_error_items();
            rt.last_error = Some(err.message.clone());
            if let Some(mut sub) = rt
                .composer_submission
                .take_if(|s| s.status == ComposerSubmissionStatus::Sending(request_id))
            {
                sub.status = ComposerSubmissionStatus::Failed(err.message.clone());
                rt.composer_submission = Some(sub);
            } else if let Some(msg) = first_msg {
                rt.composer_submission = Some(ComposerSubmissionState {
                    message: msg,
                    status: ComposerSubmissionStatus::Failed(err.message.clone()),
                    merged_from: Vec::new(),
                });
            }
        }
        if method == "cowork/session/model/set"
            && let Some(pending) = self.pending_model_set_by_rpc_id.remove(&request_id)
        {
            let mut restored = false;
            if let Some(t) = self.threads.iter_mut().find(|t| t.id == pending.thread_id)
                && t.provider.as_deref() == Some(pending.requested_provider.as_str())
                && t.model.as_deref() == Some(pending.requested_model.as_str())
            {
                t.provider = pending.previous_thread_provider.clone();
                t.model = pending.previous_thread_model.clone();
                if t.reasoning_effort == pending.optimistic_thread_reasoning_effort {
                    t.reasoning_effort = pending.previous_thread_reasoning_effort.clone();
                }
                self.bump_threads_rev();
                restored = true;
            }

            let composer_snapshot =
                pending
                    .composer
                    .clone()
                    .unwrap_or_else(|| ComposerModelRollbackSnapshot {
                        key: pending.thread_id.clone(),
                        provider: pending.previous_thread_provider.clone(),
                        model: pending.previous_thread_model.clone(),
                        reasoning_effort: pending
                            .previous_thread_reasoning_effort
                            .as_deref()
                            .and_then(|effort| {
                                crate::views::chat::model::parse_reasoning_effort(Some(effort))
                            }),
                    });
            if let Some(draft) = self.composer_drafts.get_mut(&composer_snapshot.key)
                && draft.provider.as_deref() == Some(pending.requested_provider.as_str())
                && draft.model.as_deref() == Some(pending.requested_model.as_str())
            {
                let restore_effort =
                    draft.reasoning_effort == pending.optimistic_composer_reasoning_effort;
                draft.provider = composer_snapshot.provider;
                draft.model = composer_snapshot.model;
                if restore_effort {
                    draft.reasoning_effort = composer_snapshot.reasoning_effort;
                }
                restored = true;
            }
            if restored && !self.scene_mode {
                self.persist_state();
            }
        }
        if method == "cowork/session/config/set"
            && let Some((tid, previous_effort, requested_effort)) = self
                .pending_reasoning_effort_config_by_rpc_id
                .remove(&request_id)
        {
            let mut restored = false;
            if let Some(t) = self.threads.iter_mut().find(|t| t.id == tid)
                && t.reasoning_effort.as_deref() == Some(requested_effort.as_str())
            {
                t.reasoning_effort = previous_effort.clone();
                self.bump_threads_rev();
                restored = true;
            }
            // The draft kept the rejected pick while it was in flight, so it takes the chat's
            // current effort, which may be a value the server reported in the meantime.
            let restored_effort = self
                .threads
                .iter()
                .find(|t| t.id == tid)
                .map_or(previous_effort, |t| t.reasoning_effort.clone());
            let requested_value =
                crate::views::chat::model::parse_reasoning_effort(Some(requested_effort.as_str()));
            if let Some(requested_value) = requested_value
                && let Some(draft) = self.composer_drafts.get_mut(&tid)
                && draft.reasoning_effort == Some(requested_value)
            {
                draft.reasoning_effort =
                    crate::views::chat::model::parse_reasoning_effort(restored_effort.as_deref());
                restored = true;
            }
            if restored && !self.scene_mode {
                self.persist_state();
            }
        }
        if method == "cowork/session/config/set"
            && let Some(tid) = self.pending_draft_config_by_rpc_id.remove(&request_id)
        {
            self.flush_next_pending_message(workspace_id, &tid);
        }
        if method == "cowork/session/defaults/apply"
            && let Some((ws_id, failed_gen)) =
                self.in_flight_defaults_apply_by_rpc_id.remove(&request_id)
        {
            let lower_msg = err.message.to_ascii_lowercase();
            let transient_disconnect = !self.is_workspace_ws_connected(&ws_id)
                || lower_msg.contains("not connected")
                || lower_msg.contains("disconnected")
                || lower_msg.contains("closed");
            if transient_disconnect {
                self.ensure_workspace_server_started(&ws_id);
                return;
            }
            let has_newer = self
                .pending_defaults_apply_by_workspace
                .get(&ws_id)
                .is_some_and(|pending| pending.generation > failed_gen);
            if has_newer {
                self.flush_pending_workspace_defaults(&ws_id, false);
            } else {
                self.pending_defaults_apply_by_workspace.remove(&ws_id);
                if matches!(self.pending_memory_generation.get(&ws_id), Some((_, None))) {
                    self.fail_pending_memory_generation(&ws_id, "Could not apply workspace settings. Check your memory settings and try again.");
                }
            }
        }
        if method == "workspace/list" {
            self.pending_workspace_list_rpcs.remove(&request_id);
            self.workspace_list_refresh_queued.remove(workspace_id);
        }
        if method == "cowork/provider/catalog/read" {
            self.finish_provider_catalog_refresh_rpc(workspace_id, request_id);
        }
        if method == "cowork/provider/auth/setApiKey" {
            self.pending_provider_api_key_rpcs.remove(&request_id);
        }
        if method == "cowork/provider/model/setEnabled"
            && let Some((_, provider, entries)) =
                self.pending_model_pref_updates.remove(&request_id)
        {
            self.rollback_model_pref_entries(&provider, &entries);
        }
        if method == "cowork/provider/runtime/status" {
            self.pending_provider_runtime_status_rpcs
                .remove(&request_id);
        }
        if method == "task/questions/resolve" {
            self.pending_task_questions_rpcs.remove(&request_id);
        }
        if method == "task/requestChanges"
            && let Some(key) = self.pending_task_feedback_rpcs.remove(&request_id)
        {
            let still_pending = self
                .pending_task_feedback_rpcs
                .values()
                .any(|other| other == &key);
            if !still_pending {
                self.shell_ui.task_feedback_submitting_tasks.remove(&key);
            }
        }
        if method == "task/create"
            && self
                .pending_task_create_rpc
                .as_ref()
                .is_some_and(|(id, _)| *id == request_id)
        {
            self.pending_task_create_rpc = None;
            self.shell_ui.task_create_submitting = false;
        }
        if method == "cowork/memory/upsert"
            && self
                .pending_memory_upsert_rpc
                .as_ref()
                .is_some_and(|p| p.request_id == request_id)
        {
            self.pending_memory_upsert_rpc = None;
        }
        if method == "cowork/memory/advanced/upsert"
            && self
                .pending_advanced_memory_upsert_rpc
                .as_ref()
                .is_some_and(|p| p.request_id == request_id)
        {
            self.pending_advanced_memory_upsert_rpc = None;
        }
        if method == "cowork/agentProfiles/upsert"
            && self
                .pending_agent_profile_upsert_rpc
                .as_ref()
                .is_some_and(|(id, ws)| *id == request_id && ws == workspace_id)
        {
            self.pending_agent_profile_upsert_rpc = None;
            self.settings_ui.subagent_saving = false;
            self.settings_ui.subagent_save_error = Some(err.message.clone());
        }
        if method == "cowork/mcp/server/upsert"
            && self
                .pending_mcp_upsert_rpc
                .as_ref()
                .is_some_and(|(id, ws)| *id == request_id && ws == workspace_id)
        {
            self.pending_mcp_upsert_rpc = None;
            self.settings_ui.mcp_editor_saving = false;
            self.settings_ui.mcp_editor_error = Some(err.message.clone());
        }
        if matches!(
            method,
            "task/artifact/read"
                | "task/artifact/version/preview"
                | "task/artifact/version/accept"
                | "task/artifact/version/restore"
        ) && let Some(pending) = self.pending_task_artifact_rpcs.remove(&request_id)
            && method == "task/artifact/version/preview"
            && let Some(version_id) = pending.version_id
            && let Some(active) = self.active_task.as_mut()
        {
            let nav_matches = self
                .nav
                .current()
                .active_task_id
                .as_deref()
                .is_none_or(|nav_tid| nav_tid == active.summary.id);
            if nav_matches
                && active.summary.workspace_id == workspace_id
                && pending.workspace_id == active.summary.workspace_id
                && active.summary.id == pending.task_id
            {
                active.artifact_previews_by_version_id.insert(
                    version_id,
                    json!({
                        "kind": "error",
                        "error": err.message.clone(),
                    }),
                );
            }
        }
        if method == "thread/resume" {
            self.pending_resume_threads_by_rpc_id.remove(&request_id);
        }
        if method == "cowork/session/delete" {
            self.pending_delete_threads_by_rpc_id.remove(&request_id);
        }
        if matches!(method, "thread/read" | "thread/hydrate" | "thread/resume")
            && let Some(tid) = self.pending_hydrate_threads_by_rpc_id.remove(&request_id)
        {
            let already_hydrated = self
                .thread_runtime_by_id
                .get(&tid)
                .is_some_and(|rt| rt.hydrated && !rt.feed.is_empty());
            if let Some(rt) = self.thread_runtime_by_id.get_mut(&tid) {
                rt.hydrating = false;
            }
            if !already_hydrated {
                self.request_local_transcript(&tid);
            }
        }
        if method.starts_with("cowork/workspace/document/") {
            self.apply_canvas_rpc_error(request_id, method, &err);
        }
        if method == "cowork/provider/lmstudio/local/status"
            || method == "cowork/provider/lmstudio/local/start"
        {
            self.apply_lmstudio_local_status(
                workspace_id,
                &json!({
                    "status": {
                        "installed": true,
                        "running": false,
                        "message": err.message,
                    }
                }),
            );
            if method == "cowork/provider/lmstudio/local/start"
                && self
                    .pending_lmstudio_start_rpc
                    .as_ref()
                    .is_some_and(|(id, ws)| *id == request_id && ws == workspace_id)
            {
                self.pending_lmstudio_start_rpc = None;
                if let Some(modal) = self.lmstudio_start_modal.as_mut() {
                    modal.starting = false;
                    modal.error = Some(err.message.clone());
                }
            }
        }
        if !self.workspaces.iter().any(|w| w.id == workspace_id) {
            return;
        }
        let rt = self
            .workspace_runtime_by_id
            .entry(workspace_id.to_string())
            .or_default();
        if method.starts_with("cowork/provider/") {
            match (err.code, method) {
                // The live connection notice covers offline reads. Initialization reloads them.
                (
                    WsRpcError::DISCONNECTED,
                    "cowork/provider/catalog/read"
                    | "cowork/provider/status/refresh"
                    | "cowork/provider/authMethods/read",
                ) => {}
                (WsRpcError::DISCONNECTED, _) => {
                    let message = if method.ends_with("/status") {
                        "The workspace disconnected. Try checking the status again."
                    } else {
                        "The workspace disconnected. Check whether your change was saved before trying again."
                    };
                    rt.provider_errors.insert(method.to_owned(), message.into());
                }
                _ => {
                    rt.provider_errors
                        .insert(method.to_owned(), err.message.clone());
                }
            }
        } else if method.starts_with("cowork/") && !method.starts_with("cowork/workspace/document/")
        {
            self.settings_mutation_error = Some(err.message.clone());
        }
        rt.last_error = Some(err.message);
    }

    pub(super) fn apply_thread_list_response(&mut self, workspace_id: &str, payload: &Value) {
        let Some(arr) = payload.get("threads").and_then(Value::as_array) else {
            return;
        };
        let response_project_id = payload
            .get("projectId")
            .and_then(Value::as_str)
            .unwrap_or(workspace_id)
            .to_string();
        let execution_workspace_by_id: HashMap<String, String> = self
            .threads
            .iter()
            .map(|thread| (thread.id.clone(), thread.workspace_id.clone()))
            .collect();
        let mut prev_legacy_ids: HashMap<String, String> = HashMap::new();
        let mut prev_archived_at: HashMap<String, i64> = HashMap::new();
        let mut prev_reasoning_effort: HashMap<String, String> = HashMap::new();
        for t in &self.threads {
            if let Some(ref legacy) = t.legacy_transcript_id {
                prev_legacy_ids.insert(t.id.clone(), legacy.clone());
                if let Some(ref sid) = t.session_id {
                    prev_legacy_ids.insert(sid.clone(), legacy.clone());
                }
            }
            if let Some(ref effort) = t.reasoning_effort
                && !effort.trim().is_empty()
            {
                prev_reasoning_effort.insert(t.id.clone(), effort.clone());
                if let Some(ref sid) = t.session_id {
                    prev_reasoning_effort.insert(sid.clone(), effort.clone());
                }
            }
            if t.archived {
                let ts = t.archived_at.unwrap_or(t.updated_at);
                if ts > 0 {
                    prev_archived_at.insert(t.id.clone(), ts);
                    if let Some(ref sid) = t.session_id {
                        prev_archived_at.insert(sid.clone(), ts);
                    }
                }
            }
        }
        for a in &self.archived_threads {
            if a.archived_at > 0 {
                prev_archived_at
                    .entry(a.id.clone())
                    .or_insert(a.archived_at);
            }
        }
        let incoming_ids: HashSet<&str> = arr
            .iter()
            .filter_map(|thread| thread.get("id").and_then(Value::as_str))
            .collect();
        // A chat whose move is still unanswered keeps its optimistic placement: a list read
        // before the move lands still shows it under the old project and omits it from the new.
        let moving_thread_ids: HashSet<String> = self
            .pending_project_move_by_rpc_id
            .values()
            .map(|pending| pending.thread_id.clone())
            .collect();
        // Likewise a chat whose new section is still unacknowledged keeps its local section:
        // a list read before the upsert lands still shows the old one, and taking it would make
        // the acknowledgement think the user moved the chat and skip its `thread/section/set`.
        let section_creating_thread_ids: HashSet<String> = self
            .pending_section_create_by_rpc_id
            .values()
            .map(|pending| pending.thread_id.clone())
            .collect();
        // A workspace refresh can return a list taken before thread/start. The
        // draft already has its server id by then, but its first turn may still
        // be waiting for config/set. Don't navigate away mid-send or mid-reply.
        let busy_chat = self
            .nav
            .current()
            .active_thread_id
            .as_deref()
            .filter(|&id| {
                self.pending_thread_messages
                    .get(id)
                    .is_some_and(|q| !q.is_empty())
                    || self.thread_runtime_by_id.get(id).is_some_and(|rt| {
                        rt.sending_composer_message() || rt.streaming || rt.active_turn_id.is_some()
                    })
            });
        self.threads.retain(|thread| {
            if thread.draft
                || busy_chat == Some(thread.id.as_str())
                || thread.source_task_id.is_some()
                || moving_thread_ids.contains(&thread.id)
            {
                return true;
            }
            if thread.effective_project_id() != response_project_id {
                return true;
            }
            incoming_ids.contains(thread.id.as_str())
        });

        let mut archived = Vec::new();
        for v in arr {
            let Some(id) = v.get("id").and_then(Value::as_str) else {
                continue;
            };
            if self
                .pending_delete_threads_by_rpc_id
                .values()
                .any(|tid| tid == id)
                || self
                    .pending_expired_archived_deletes
                    .iter()
                    .any(|(ws_id, tid)| ws_id == workspace_id && tid == id)
            {
                continue;
            }
            let title = v
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("New Chat")
                .to_string();
            let is_archived = v.get("archived").and_then(Value::as_bool).unwrap_or(false);
            let pinned = v.get("pinned").and_then(Value::as_bool).unwrap_or(false);
            let updated_at = parse_timestamp_ms(v.get("updatedAt"));
            let archived_at = if is_archived {
                let parsed = parse_timestamp_ms(v.get("archivedAt"));
                if parsed > 0 {
                    Some(parsed)
                } else {
                    prev_archived_at
                        .get(id)
                        .copied()
                        .or((updated_at > 0).then_some(updated_at))
                }
            } else {
                None
            };
            let execution_workspace_id = execution_workspace_by_id
                .get(id)
                .cloned()
                .or_else(|| {
                    let cwd = v.get("cwd").and_then(Value::as_str)?;
                    self.workspaces
                        .iter()
                        .find(|workspace| workspace.path == cwd)
                        .map(|workspace| workspace.id.clone())
                })
                .unwrap_or_else(|| workspace_id.to_string());
            let mut record = ThreadRecord {
                id: id.to_string(),
                workspace_id: execution_workspace_id,
                title,
                title_source: ThreadTitleSource::from_event(v),
                status: ThreadStatus::Active,
                session_id: Some(id.to_string()),
                legacy_transcript_id: prev_legacy_ids.get(id).cloned(),
                pinned,
                archived: is_archived,
                project_id: v
                    .get("projectId")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                section_id: v
                    .get("sectionId")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                unread: v.get("unread").and_then(Value::as_bool).unwrap_or(false),
                archived_at,
                draft: false,
                provider: v
                    .get("modelProvider")
                    .or_else(|| v.get("provider"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                model: v.get("model").and_then(Value::as_str).map(str::to_string),
                reasoning_effort: v
                    .get("reasoningEffort")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| prev_reasoning_effort.get(id).cloned()),
                message_count: v.get("messageCount").and_then(Value::as_u64).unwrap_or(0),
                preview: v
                    .get("lastMessagePreview")
                    .or_else(|| v.get("preview"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                updated_at,
                created_at: parse_timestamp_ms(v.get("createdAt")),
                source_task_id: v
                    .get("sourceTaskId")
                    .or_else(|| v.get("taskId"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                last_event_seq: v.get("lastEventSeq").and_then(Value::as_u64).unwrap_or(0),
            };
            let existing = self.threads.iter_mut().find(|thread| thread.id == id);
            if let Some(old) = existing.as_deref() {
                if moving_thread_ids.contains(id) {
                    record.project_id.clone_from(&old.project_id);
                }
                if moving_thread_ids.contains(id) || section_creating_thread_ids.contains(id) {
                    record.section_id.clone_from(&old.section_id);
                }
                if !old.accepts_title(&record.title, record.title_source, updated_at) {
                    record.title.clone_from(&old.title);
                    record.title_source = old.title_source;
                } else if record.title == old.title {
                    record.title_source = record.title_source.or(old.title_source);
                }
                record.updated_at = updated_at.max(old.updated_at);
            }
            if is_archived {
                archived.push(ArchivedThreadSummary {
                    id: id.to_string(),
                    workspace_id: record.workspace_id.clone(),
                    project_id: record.project_id.clone(),
                    title: record.title.clone(),
                    archived_at: record.archived_at.unwrap_or(record.updated_at),
                });
            }
            if let Some(existing) = existing {
                *existing = record;
            } else {
                self.threads.push(record);
            }
        }
        self.archived_threads.retain(|archived| {
            archived
                .project_id
                .as_deref()
                .unwrap_or(&archived.workspace_id)
                != response_project_id
        });
        self.archived_threads.extend(archived);
        if let Some(sections) = payload.get("sections").and_then(Value::as_array) {
            // Sections still awaiting their upsert acknowledgement are not in a list read
            // before it; keep them unless the server already lists them.
            let pending_section_ids: HashSet<&str> = self
                .pending_section_create_by_rpc_id
                .values()
                .map(|pending| pending.section_id.as_str())
                .collect();
            let listed_section_ids: HashSet<&str> = sections
                .iter()
                .filter_map(|section| section.get("id").and_then(Value::as_str))
                .collect();
            self.thread_sections.retain(|section| {
                section.project_id != response_project_id
                    || (pending_section_ids.contains(section.id.as_str())
                        && !listed_section_ids.contains(section.id.as_str()))
            });
            for section in sections {
                let Some(id) = section.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let Some(name) = section.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let project_id = section
                    .get("projectId")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .unwrap_or(response_project_id.as_str());
                if project_id != response_project_id {
                    continue;
                }
                self.thread_sections.push(ThreadSection {
                    id: id.to_string(),
                    project_id: project_id.to_string(),
                    name: name.to_string(),
                    position: section.get("position").and_then(Value::as_i64).unwrap_or(0),
                });
            }
        }
        self.bump_threads_rev();
        self.enforce_archived_chat_retention(Some(workspace_id));

        if let Some(active_tid) = self.nav.current().active_thread_id.clone() {
            if let Some(active_thread) = self.threads.iter().find(|t| t.id == active_tid) {
                if !active_thread.draft
                    && !active_thread.archived
                    && self
                        .thread_runtime_by_id
                        .get(&active_tid)
                        .is_none_or(|rt| (!rt.hydrated || rt.transcript_only) && !rt.hydrating)
                    && self.is_workspace_ws_connected(&active_thread.workspace_id)
                {
                    self.dispatch(Action::Chat(ChatAction::HydrateThread(active_tid)));
                }
            } else if self.active_workspace_id.as_deref() == Some(workspace_id)
                && !self
                    .pending_draft_threads_by_rpc_id
                    .values()
                    .any(|id| id == &active_tid)
            {
                let mut cur = self.nav.current().clone();
                cur.active_thread_id = None;
                self.nav.replace_current(cur);
                if self.window_mode == WindowMode::Main {
                    self.persisted_active_thread_id = None;
                }
            }
        }

        if let Some(cancel_tid) = self.chat_ui.cancel_subagents_thread_id.clone()
            && !self.threads.iter().any(|t| t.id == cancel_tid)
            && !self
                .pending_draft_threads_by_rpc_id
                .values()
                .any(|id| id == &cancel_tid)
        {
            self.chat_ui.cancel_subagents_thread_id = None;
            self.chat_ui.cancel_subagents_open = false;
        }
        if let Some(target_tid) = self.thread_window_target.clone()
            && !self.threads.iter().any(|t| t.id == target_tid)
            && !self
                .pending_draft_threads_by_rpc_id
                .values()
                .any(|id| id == &target_tid)
        {
            self.thread_window_target = None;
        }

        if !self.scene_mode {
            self.persist_state();
        }
    }

    fn apply_thread_start_response(
        &mut self,
        workspace_id: &str,
        request_id: u64,
        payload: &Value,
    ) {
        if !self.workspaces.iter().any(|w| w.id == workspace_id) {
            self.pending_draft_threads_by_rpc_id.remove(&request_id);
            return;
        }
        let thread_val = payload.get("thread").unwrap_or(payload);
        let Some(server_id) = thread_val
            .get("id")
            .or_else(|| payload.get("threadId"))
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return;
        };

        let draft_id = self.pending_draft_threads_by_rpc_id.remove(&request_id);
        let (draft_reasoning_effort, draft_provider) = draft_id
            .as_ref()
            .and_then(|old_id| self.threads.iter().find(|t| t.id == *old_id))
            .map(|t| (t.reasoning_effort.clone(), t.provider.clone()))
            .unwrap_or((None, None));
        if let Some(ref old_id) = draft_id {
            self.rekey_thread_runtime_maps(old_id, &server_id);
            if let Some(rt) = self.thread_runtime_by_id.get_mut(&server_id) {
                rt.composer_submission
                    .take_if(|sub| sub.status == ComposerSubmissionStatus::Sending(request_id));
            }
            self.threads.retain(|t| t.id != *old_id);
        }

        let server_provider = thread_val
            .get("modelProvider")
            .or_else(|| thread_val.get("provider"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(draft_provider);
        let server_reasoning_effort = thread_val
            .get("reasoningEffort")
            .and_then(Value::as_str)
            .map(str::to_string);
        let record = ThreadRecord {
            id: server_id.clone(),
            workspace_id: workspace_id.to_string(),
            title_source: ThreadTitleSource::from_event(thread_val),
            title: thread_val
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("New Chat")
                .to_string(),
            status: ThreadStatus::Active,
            session_id: Some(server_id.clone()),
            legacy_transcript_id: None,
            pinned: thread_val
                .get("pinned")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            archived: false,
            archived_at: None,
            project_id: thread_val
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::to_string),
            section_id: thread_val
                .get("sectionId")
                .and_then(Value::as_str)
                .map(str::to_string),
            unread: thread_val
                .get("unread")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            draft: false,
            provider: server_provider.clone(),
            model: thread_val
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string),
            reasoning_effort: server_reasoning_effort.or_else(|| draft_reasoning_effort.clone()),
            preview: None,
            message_count: thread_val
                .get("messageCount")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            updated_at: parse_timestamp_ms(thread_val.get("updatedAt")),
            created_at: parse_timestamp_ms(thread_val.get("createdAt")),
            source_task_id: None,
            last_event_seq: 0,
        };
        if let Some(existing) = self.threads.iter_mut().find(|t| t.id == server_id) {
            *existing = record;
        } else {
            self.threads.insert(0, record);
        }
        self.bump_threads_rev();

        self.subscribed_threads_by_workspace
            .entry(workspace_id.to_string())
            .or_default()
            .insert(server_id.clone());

        let cmd_params = CommandListParams {
            thread_id: server_id.clone(),
        };
        let _ = self.send_ws_typed(workspace_id, "command/list", &cmd_params, true);

        if draft_id.is_some() {
            let applied_draft_effort = if let (Some(effort), Some(provider)) = (
                draft_reasoning_effort
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                server_provider
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
            ) {
                let config = build_reasoning_effort_config_patch(provider, effort);
                let cfg_params = SessionConfigSetParams {
                    thread_id: server_id.clone(),
                    config,
                };
                if let Some(cfg_rpc_id) = self.send_ws_typed(
                    workspace_id,
                    "cowork/session/config/set",
                    &cfg_params,
                    false,
                ) {
                    self.pending_draft_config_by_rpc_id
                        .insert(cfg_rpc_id, server_id.clone());
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if !applied_draft_effort {
                self.flush_next_pending_message(workspace_id, &server_id);
            }
        } else {
            self.dispatch(Action::Navigate(NavAction::OpenThread(server_id)));
        }
        if !self.scene_mode {
            self.persist_state();
        }
    }

    fn apply_thread_fork_response(&mut self, workspace_id: &str, payload: &Value) {
        let thread_val = payload.get("thread").unwrap_or(payload);
        let Some(server_id) = thread_val
            .get("id")
            .or_else(|| payload.get("threadId"))
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return;
        };

        let record = ThreadRecord {
            id: server_id.clone(),
            workspace_id: workspace_id.to_string(),
            title_source: ThreadTitleSource::from_event(thread_val),
            title: thread_val
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("New Chat")
                .to_string(),
            status: ThreadStatus::Active,
            session_id: Some(server_id.clone()),
            legacy_transcript_id: None,
            pinned: thread_val
                .get("pinned")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            archived: thread_val
                .get("archived")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            project_id: thread_val
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::to_string),
            section_id: thread_val
                .get("sectionId")
                .and_then(Value::as_str)
                .map(str::to_string),
            unread: thread_val
                .get("unread")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            archived_at: {
                let parsed = parse_timestamp_ms(thread_val.get("archivedAt"));
                (parsed > 0).then_some(parsed)
            },
            draft: false,
            provider: thread_val
                .get("modelProvider")
                .or_else(|| thread_val.get("provider"))
                .and_then(Value::as_str)
                .map(str::to_string),
            model: thread_val
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string),
            reasoning_effort: thread_val
                .get("reasoningEffort")
                .and_then(Value::as_str)
                .map(str::to_string),
            message_count: thread_val
                .get("messageCount")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            preview: thread_val
                .get("lastMessagePreview")
                .or_else(|| thread_val.get("preview"))
                .and_then(Value::as_str)
                .map(str::to_string),
            updated_at: parse_timestamp_ms(thread_val.get("updatedAt")),
            created_at: parse_timestamp_ms(thread_val.get("createdAt")),
            source_task_id: None,
            last_event_seq: thread_val
                .get("lastEventSeq")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        };
        if let Some(existing) = self.threads.iter_mut().find(|t| t.id == server_id) {
            *existing = record;
        } else {
            self.threads.insert(0, record);
        }
        self.bump_threads_rev();

        self.subscribed_threads_by_workspace
            .entry(workspace_id.to_string())
            .or_default()
            .insert(server_id.clone());

        let cmd_params = CommandListParams {
            thread_id: server_id.clone(),
        };
        let _ = self.send_ws_typed(workspace_id, "command/list", &cmd_params, true);
        self.dispatch(Action::Navigate(NavAction::OpenThread(server_id)));
        if !self.scene_mode {
            self.persist_state();
        }
    }

    pub(super) fn apply_thread_snapshot_response(&mut self, workspace_id: &str, payload: &Value) {
        let Some(snapshot) = payload.get("coworkSnapshot") else {
            return;
        };
        let Some(session_id) = snapshot
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return;
        };
        let snap_seq = snapshot
            .get("lastEventSeq")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .max(
                payload
                    .get("thread")
                    .and_then(|t| t.get("lastEventSeq"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );

        let is_agent_session = snapshot.get("sessionKind").and_then(Value::as_str) == Some("agent")
            || snapshot
                .get("parentSessionId")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            || self
                .agent_viewer
                .as_ref()
                .is_some_and(|v| v.agent_id == session_id);

        let snapshot_provider = snapshot.get("provider").and_then(Value::as_str);
        let snapshot_reasoning_effort = snapshot
            .get("config")
            .and_then(|c| extract_reasoning_effort_from_config(c, snapshot_provider))
            .or_else(|| extract_reasoning_effort_from_config(snapshot, snapshot_provider));
        let mut metadata_changed = false;
        if let Some(t) = self.threads.iter_mut().find(|t| t.id == session_id) {
            if let Some(title) = snapshot.get("title").and_then(Value::as_str) {
                metadata_changed |= t.apply_title(
                    title,
                    ThreadTitleSource::from_event(snapshot),
                    parse_timestamp_ms(snapshot.get("updatedAt")),
                );
            }
            if let Some(p) = snapshot_provider
                && t.provider.as_deref() != Some(p)
            {
                t.provider = Some(p.to_string());
                metadata_changed = true;
            }
            if let Some(m) = snapshot.get("model").and_then(Value::as_str)
                && t.model.as_deref() != Some(m)
            {
                t.model = Some(m.to_string());
                metadata_changed = true;
            }
            if let Some(eff) = snapshot_reasoning_effort.clone()
                && t.reasoning_effort.as_deref() != Some(eff.as_str())
            {
                t.reasoning_effort = Some(eff);
                metadata_changed = true;
            }
            let next_seq = t.last_event_seq.max(snap_seq);
            if next_seq != t.last_event_seq {
                t.last_event_seq = next_seq;
                metadata_changed = true;
            }
            if t.draft {
                t.draft = false;
                metadata_changed = true;
            }
        } else if !is_agent_session {
            self.threads.push(ThreadRecord {
                id: session_id.clone(),
                workspace_id: workspace_id.to_string(),
                title_source: ThreadTitleSource::from_event(snapshot),
                updated_at: parse_timestamp_ms(snapshot.get("updatedAt")),
                title: snapshot
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("Chat")
                    .to_string(),
                provider: snapshot_provider.map(str::to_string),
                model: snapshot
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                reasoning_effort: snapshot_reasoning_effort,
                last_event_seq: snap_seq,
                ..ThreadRecord::default()
            });
            metadata_changed = true;
        }

        if metadata_changed {
            self.bump_threads_rev();
        }
        if metadata_changed && !self.scene_mode && !is_agent_session {
            self.persist_state();
        }

        let rt = self
            .thread_runtime_by_id
            .entry(session_id.clone())
            .or_default();
        if !workspace_id.is_empty() {
            rt.workspace_id = Some(workspace_id.to_string());
        }
        let was_hydrated = rt.hydrated;
        let was_snapshot_required = rt.snapshot_required;
        // Guard against out-of-order stale snapshots when live events already advanced `last_event_seq`.
        let stale_snapshot = snap_seq > 0 && rt.last_event_seq > snap_seq;
        let schedule_stale_rehydrate = if stale_snapshot {
            if was_snapshot_required || !was_hydrated {
                rt.snapshot_required = true;
                if rt.stale_snapshot_retries < 5 {
                    rt.stale_snapshot_retries = rt.stale_snapshot_retries.saturating_add(1);
                    true
                } else {
                    rt.hydrating = false;
                    false
                }
            } else {
                rt.hydrating = false;
                false
            }
        } else {
            rt.hydrating = false;
            rt.hydrated = true;
            rt.snapshot_required = false;
            rt.stale_snapshot_retries = 0;
            rt.transcript_only = false;
            false
        };
        if is_agent_session {
            rt.child_session = true;
        }
        if !stale_snapshot {
            rt.last_event_seq = rt.last_event_seq.max(snap_seq);
            reconcile_thread_running_status(rt, payload);
        }

        if !stale_snapshot && let Some(feed_arr) = snapshot.get("feed").and_then(Value::as_array) {
            let mut next_feed: Vec<FeedItem> = feed_arr
                .iter()
                .filter_map(parse_snapshot_feed_item)
                .collect();
            // Keep only truly unpersisted optimistic local user messages (never re-append confirmed items).
            let seen_ids: HashSet<String> = next_feed
                .iter()
                .map(|item| feed_item_id(item).to_string())
                .collect();
            let seen_cids: HashSet<String> = next_feed
                .iter()
                .filter_map(|item| match item {
                    FeedItem::Message {
                        client_message_id: Some(c),
                        ..
                    } => Some(c.clone()),
                    _ => None,
                })
                .collect();
            // A user item carrying a submission's client id proves the server accepted it,
            // even when the ack and projected `userMessage` were lost (a consumed steer has no
            // durable receipt, so Retry would run it again as a new `turn/start`).
            let snapshot_user_cids: HashSet<&str> = next_feed
                .iter()
                .filter_map(|item| match item {
                    FeedItem::Message {
                        role: FeedMessageRole::User,
                        client_message_id: Some(c),
                        ..
                    } => Some(c.as_str()),
                    _ => None,
                })
                .collect();
            let in_snapshot = |sub: &ComposerSubmissionState| {
                sub.message
                    .client_message_id
                    .as_deref()
                    .is_some_and(|cid| snapshot_user_cids.contains(cid))
            };
            let mut reconciled = false;
            while let Some(sub) = rt.remove_submission_where(in_snapshot) {
                reconciled = true;
                if rt
                    .pending_steer
                    .as_ref()
                    .map(|s| s.client_message_id.as_str())
                    == sub.message.client_message_id.as_deref()
                {
                    rt.pending_steer = None;
                }
            }
            if reconciled {
                rt.settle_composer_submissions();
            }
            let mut snapshot_user_counts: HashMap<String, usize> = HashMap::new();
            for item in &next_feed {
                if let FeedItem::Message {
                    role: FeedMessageRole::User,
                    content,
                    ..
                } = item
                {
                    *snapshot_user_counts
                        .entry(content.trim().to_string())
                        .or_insert(0) += 1;
                }
            }
            let mut rt_user_counts: HashMap<String, usize> = HashMap::new();
            for item in &rt.feed {
                if let FeedItem::Message {
                    id,
                    role: FeedMessageRole::User,
                    content,
                    client_message_id,
                    ..
                } = item
                {
                    let trimmed = content.trim().to_string();
                    let seen_count = rt_user_counts.entry(trimmed.clone()).or_insert(0);
                    *seen_count += 1;
                    if let Some(c) = client_message_id {
                        let snapshot_count =
                            snapshot_user_counts.get(&trimmed).copied().unwrap_or(0);
                        if id.starts_with("optimistic-")
                            && !seen_ids.contains(id)
                            && !seen_cids.contains(c)
                            && *seen_count > snapshot_count
                        {
                            next_feed.push(item.clone());
                        }
                    }
                }
            }
            rt.replace_feed(next_feed);
        }
        if !stale_snapshot && let Some(todos_arr) = snapshot.get("todos").and_then(Value::as_array)
        {
            rt.todos = parse_todo_items(todos_arr);
        }
        if !stale_snapshot
            && let Some(agents_arr) = snapshot.get("agents").and_then(Value::as_array)
        {
            rt.agents = agents_arr
                .iter()
                .filter_map(|v| parse_thread_agent_summary(v, "completed", None))
                .collect();
        }
        if !stale_snapshot
            && let Some(usage_val) = snapshot
                .get("sessionUsage")
                .or_else(|| snapshot.get("lastTurnUsage"))
                .filter(|v| !v.is_null())
        {
            rt.usage = Some(parse_usage_summary(usage_val));
            reconcile_usage_budget_status(rt, usage_val);
        }
        let snapshot_workflow_runs = (!stale_snapshot)
            .then(|| snapshot.get("workflowRuns").and_then(Value::as_array))
            .flatten()
            .cloned();
        if let Some(runs_arr) = snapshot_workflow_runs {
            let now_ms = self.wall_clock_ms();
            let rt = self
                .thread_runtime_by_id
                .entry(session_id.clone())
                .or_default();
            for run_val in &runs_arr {
                upsert_workflow_run_progress(
                    &mut rt.workflow_runs,
                    run_val,
                    now_ms,
                    Some(workspace_id),
                    Some(session_id.as_str()),
                );
                upsert_workflow_run_progress(
                    &mut self.workflow_runs,
                    run_val,
                    now_ms,
                    Some(workspace_id),
                    Some(session_id.as_str()),
                );
            }
        }
        if !stale_snapshot {
            self.pending_local_transcript_request_by_thread
                .remove(&session_id);
        }
        if schedule_stale_rehydrate
            && self.is_workspace_ws_connected(workspace_id)
            && !self
                .pending_hydrate_threads_by_rpc_id
                .values()
                .any(|pending| pending == &session_id)
        {
            if let Some(rt) = self.thread_runtime_by_id.get_mut(&session_id) {
                rt.hydrating = true;
            }
            let hydrate_params = ThreadHydrateParams {
                thread_id: session_id.clone(),
                after_seq: None,
                include_turns: Some(true),
            };
            if let Some(req_id) =
                self.send_ws_typed(workspace_id, "thread/hydrate", &hydrate_params, true)
            {
                self.pending_hydrate_threads_by_rpc_id
                    .insert(req_id, session_id.clone());
            } else if let Some(rt) = self.thread_runtime_by_id.get_mut(&session_id) {
                rt.hydrating = false;
            }
        } else if schedule_stale_rehydrate
            && let Some(rt) = self.thread_runtime_by_id.get_mut(&session_id)
        {
            rt.hydrating = false;
        }
        if self.is_workspace_ws_connected(workspace_id)
            && !self.is_thread_subscribed(workspace_id, &session_id)
            && (self.nav.current().active_thread_id.as_deref() == Some(session_id.as_str())
                || self.thread_window_target.as_deref() == Some(session_id.as_str())
                || self
                    .agent_viewer
                    .as_ref()
                    .is_some_and(|v| v.agent_id == session_id)
                || self
                    .thread_runtime_by_id
                    .get(&session_id)
                    .is_some_and(|rt| {
                        rt.streaming
                            || rt.pending_turn_count > 0
                            || !rt.pending_interactions.is_empty()
                    }))
        {
            self.resume_thread_on_ws(workspace_id, &session_id);
        }
    }

    pub(super) fn apply_agent_profiles_catalog_event(&mut self, workspace_id: &str, evt: &Value) {
        let Some(catalog_val) = evt.get("catalog") else {
            return;
        };
        let (parsed_catalog, parsed_subagents) = if let Ok(catalog) =
            serde_json::from_value::<AgentProfilesCatalogState>(catalog_val.clone())
        {
            let subagents = if !catalog.profiles.is_empty() {
                catalog
                    .profiles
                    .iter()
                    .map(catalog_entry_to_subagent_profile)
                    .collect()
            } else if let Some(profiles) = catalog_val.get("profiles").and_then(Value::as_array) {
                profiles
                    .iter()
                    .filter_map(|v| {
                        serde_json::from_value::<AgentProfileCatalogEntry>(v.clone())
                            .ok()
                            .map(|entry| catalog_entry_to_subagent_profile(&entry))
                            .or_else(|| serde_json::from_value::<SubagentProfile>(v.clone()).ok())
                    })
                    .collect()
            } else {
                Vec::new()
            };
            (catalog, subagents)
        } else if let Some(profiles) = catalog_val.get("profiles").and_then(Value::as_array) {
            let subagents = profiles
                .iter()
                .filter_map(|v| {
                    serde_json::from_value::<AgentProfileCatalogEntry>(v.clone())
                        .ok()
                        .map(|entry| catalog_entry_to_subagent_profile(&entry))
                        .or_else(|| serde_json::from_value::<SubagentProfile>(v.clone()).ok())
                })
                .collect();
            (AgentProfilesCatalogState::default(), subagents)
        } else {
            return;
        };

        {
            let rt = self
                .workspace_runtime_by_id
                .entry(workspace_id.to_string())
                .or_default();
            rt.agent_profiles_catalog = parsed_catalog.clone();
            rt.subagents = parsed_subagents.clone();
            rt.agent_profiles_loaded = true;
        }
        if self.is_effective_subagent_workspace(workspace_id) {
            self.agent_profiles_catalog = parsed_catalog;
            self.subagents = parsed_subagents;
        }
    }

    fn apply_provider_auth_authorize_response(&mut self, workspace_id: &str, payload: Value) {
        self.last_auth_challenge = Some(payload.clone());
        let evt = payload.get("event").unwrap_or(&payload);
        let Some(provider) = evt
            .get("provider")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let Some(method_id) = evt
            .get("methodId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.resolve_provider_oauth_method(provider))
        else {
            return;
        };
        let challenge = evt.get("challenge").unwrap_or(evt);
        let challenge_is_auto = challenge
            .get("method")
            .or_else(|| challenge.get("mode"))
            .and_then(Value::as_str)
            .is_some_and(|mode| mode.eq_ignore_ascii_case("auto"));
        let spec_is_auto = self
            .provider_auth_method_specs
            .get(provider)
            .is_some_and(|specs| {
                specs.iter().any(|spec| {
                    spec.id == method_id
                        && spec
                            .oauth_mode
                            .as_deref()
                            .is_some_and(|mode| mode.eq_ignore_ascii_case("auto"))
                })
            });
        if challenge_is_auto || spec_is_auto {
            // Automatic OAuth methods (such as Codex `oauth_cli`) run browser sign-in and
            // completion inside `cowork/provider/auth/callback` with `code` omitted/null.
            let params = ProviderAuthCallbackParams {
                cwd: self.workspace_path(workspace_id),
                provider: provider.to_string(),
                method_id,
                code: None,
            };
            let _ = self.send_ws_typed_with_timeout(
                workspace_id,
                "cowork/provider/auth/callback",
                &params,
                Some(330_000),
                false,
            );
        }
    }
}
