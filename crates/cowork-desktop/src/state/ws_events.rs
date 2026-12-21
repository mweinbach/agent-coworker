use super::*;

impl AppState {
    pub(super) fn apply_ws_initialized(&mut self, workspace_id: &str, result: InitializeResult) {
        self.pending_workspace_server_starts.remove(workspace_id);
        self.subscribed_threads_by_workspace.remove(workspace_id);
        let stale_resume_ids: Vec<u64> = self
            .pending_resume_threads_by_rpc_id
            .iter()
            .filter(|&(rpc_id, tid)| {
                self.pending_thread_rpc_belongs_to_workspace(*rpc_id, tid, workspace_id)
            })
            .map(|(&id, _)| id)
            .collect();
        for id in stale_resume_ids {
            self.pending_resume_threads_by_rpc_id.remove(&id);
        }
        let stale_hydrate_entries: Vec<(u64, String)> = self
            .pending_hydrate_threads_by_rpc_id
            .iter()
            .filter(|&(rpc_id, tid)| {
                self.pending_thread_rpc_belongs_to_workspace(*rpc_id, tid, workspace_id)
            })
            .map(|(&id, tid)| (id, tid.clone()))
            .collect();
        for (id, tid) in stale_hydrate_entries {
            self.pending_hydrate_threads_by_rpc_id.remove(&id);
            if let Some(rt) = self.thread_runtime_by_id.get_mut(&tid) {
                rt.hydrating = false;
            }
        }
        self.in_flight_defaults_apply_by_rpc_id
            .retain(|_, (ws_id, _)| ws_id != workspace_id);
        self.pending_task_artifact_rpcs
            .retain(|_, pending| pending.workspace_id != workspace_id);
        self.pending_workspace_list_rpcs
            .retain(|_, (ws_id, _)| ws_id != workspace_id);
        self.pending_provider_catalog_refresh_rpcs
            .retain(|_, (ws_id, _)| ws_id != workspace_id);
        self.pending_provider_catalog_read_rpcs
            .retain(|_, (ws_id, _)| ws_id != workspace_id);
        self.pending_provider_api_key_rpcs
            .retain(|_, (ws_id, _)| ws_id != workspace_id);
        self.queued_provider_catalog_refresh.remove(workspace_id);
        self.pending_model_pref_updates
            .retain(|_, (ws_id, _, _)| ws_id != workspace_id);
        self.prune_recently_confirmed_model_prefs();
        self.pending_provider_runtime_status_rpcs
            .retain(|_, (ws_id, _)| ws_id != workspace_id);
        self.workspace_list_refresh_queued.remove(workspace_id);
        let rt = self
            .workspace_runtime_by_id
            .entry(workspace_id.to_string())
            .or_default();
        rt.reconnecting = false;
        rt.reconnect_attempt = 0;
        rt.last_error = None;
        rt.capabilities = serde_json::to_value(result.capabilities).ok();
        let refresh_providers = std::mem::take(&mut rt.refresh_providers_on_connect);

        let cwd = self.workspace_path(workspace_id);
        self.flush_pending_workspace_defaults(workspace_id, true);
        self.refresh_visible_backups_for(workspace_id);
        self.flush_memory_generation(workspace_id);
        self.flush_pending_expired_archived_deletes(workspace_id);
        let list_params = ThreadListParams {
            cwd: cwd.clone(),
            project_id: Some(workspace_id.to_string()),
            limit: None,
            offset: None,
        };
        let _ = self.send_ws_typed(workspace_id, "thread/list", &list_params, true);
        self.request_workspace_list_refresh(workspace_id);

        if self.route().view == ViewId::Task
            && self.active_workspace_id.as_deref() == Some(workspace_id)
        {
            self.send_task_ws(workspace_id, "task/list", json!({}));
        }
        self.refresh_creation_preflight();
        if self.latest_creation_preflight_rpc_id.is_none()
            && self.workspaces.iter().all(|w| w.id != workspace_id)
        {
            let landing_key = self.landing_composer_key();
            let resolved =
                self.resolve_submission_model(None, self.composer_drafts.get(&landing_key), None);
            let preflight_params = CreationPreflightParams {
                kind: "chat".to_string(),
                cwd: cwd.clone(),
                provider: resolved.as_ref().map(|(p, _)| p.clone()),
                model: resolved.as_ref().map(|(_, m)| m.clone()),
            };
            self.latest_creation_preflight_rpc_id = self.send_ws_typed(
                workspace_id,
                "cowork/creation/preflight",
                &preflight_params,
                true,
            );
        }

        self.request_provider_catalog(workspace_id, refresh_providers);
        let connectors_params = ConnectorsOpenAiNativeListParams { cwd: cwd.clone() };
        let _ = self.send_ws_typed(
            workspace_id,
            "cowork/connectors/openai-native/list",
            &connectors_params,
            true,
        );
        let _ = self.send_ws_typed(
            workspace_id,
            "cowork/memory/list",
            &MemoryListParams {
                cwd: cwd.clone(),
                scope: None,
            },
            true,
        );
        let _ = self.send_ws_typed(
            workspace_id,
            "cowork/memory/advanced/list",
            &MemoryAdvancedListParams { cwd: cwd.clone() },
            true,
        );
        let _ = self.send_ws_request(
            workspace_id,
            "cowork/agentProfiles/catalog/read",
            json!({ "cwd": cwd }),
            true,
        );
        self.bootstrap_tool_access_catalogs(workspace_id);

        let mut handled_tids: HashSet<String> = HashSet::new();
        for candidate_tid in [
            self.nav.current().active_thread_id.clone(),
            self.thread_window_target.clone(),
        ]
        .into_iter()
        .flatten()
        {
            if !handled_tids.insert(candidate_tid.clone()) {
                continue;
            }
            if self.workspace_for_thread(&candidate_tid).as_deref() == Some(workspace_id)
                && self
                    .threads
                    .iter()
                    .find(|t| t.id == candidate_tid)
                    .is_none_or(|t| !t.draft)
            {
                let (needs_hydrate, is_hydrating) = self
                    .thread_runtime_by_id
                    .get(&candidate_tid)
                    .map(|rt| (!rt.hydrated || rt.transcript_only, rt.hydrating))
                    .unwrap_or((true, false));
                if needs_hydrate && !is_hydrating {
                    self.dispatch(Action::Chat(ChatAction::HydrateThread(candidate_tid)));
                } else if !needs_hydrate {
                    self.resume_thread_on_ws(workspace_id, &candidate_tid);
                    let cmd_params = CommandListParams {
                        thread_id: candidate_tid,
                    };
                    let _ = self.send_ws_typed(workspace_id, "command/list", &cmd_params, true);
                }
            }
        }

        let in_flight_tids: Vec<String> = self
            .threads
            .iter()
            .filter(|t| t.workspace_id == workspace_id && !t.draft)
            .filter(|t| !handled_tids.contains(t.id.as_str()))
            .filter(|t| {
                self.thread_runtime_by_id.get(&t.id).is_some_and(|rt| {
                    rt.hydrated
                        && !rt.transcript_only
                        && (rt.streaming
                            || rt.pending_turn_count > 0
                            || !rt.pending_interactions.is_empty())
                })
            })
            .map(|t| t.id.clone())
            .collect();
        for tid in in_flight_tids {
            self.resume_thread_on_ws(workspace_id, &tid);
        }
        if let Some(viewer_agent_id) = self
            .agent_viewer
            .as_ref()
            .map(|v| v.agent_id.clone())
            .filter(|aid| self.workspace_for_thread(aid).as_deref() == Some(workspace_id))
        {
            let (needs_hydrate, is_hydrating) = self
                .thread_runtime_by_id
                .get(&viewer_agent_id)
                .map(|rt| (!rt.hydrated || rt.transcript_only, rt.hydrating))
                .unwrap_or((true, false));
            if needs_hydrate && !is_hydrating {
                self.dispatch(Action::Chat(ChatAction::HydrateThread(viewer_agent_id)));
            } else if !needs_hydrate {
                self.resume_thread_on_ws(workspace_id, &viewer_agent_id);
            }
        }
    }

    pub(super) fn should_suppress_bg_delta_repaint(&self, method: &str, params: &Value) -> bool {
        matches!(method, "item/agentMessage/delta" | "item/reasoning/delta")
            && params
                .get("threadId")
                .and_then(Value::as_str)
                .is_some_and(|tid| {
                    self.nav.current().active_thread_id.as_deref() != Some(tid)
                        && self.thread_window_target.as_deref() != Some(tid)
                        && self.agent_viewer.as_ref().is_none_or(|v| v.agent_id != tid)
                        && self
                            .thread_runtime_by_id
                            .get(tid)
                            .is_some_and(|rt| rt.streaming)
                })
    }

    pub(super) fn apply_ws_delta_batch(
        &mut self,
        workspace_id: &str,
        method: &str,
        mut params: Value,
        chunks: Vec<CoalescedDeltaChunk>,
    ) -> bool {
        let now_ms = self.wall_clock_ms();
        let tid = params
            .get("threadId")
            .and_then(Value::as_str)
            .map(str::to_string);

        let mut last_seq = tid
            .as_deref()
            .and_then(|id| self.thread_runtime_by_id.get(id))
            .map_or(0, |rt| rt.last_event_seq);
        let mut accepted_positive_seq: Option<u64> = None;
        let mut any_accepted = false;
        let mut merged_delta = String::new();

        for chunk in chunks {
            if let Some(seq) = chunk.seq
                && seq > 0
                && tid.is_some()
            {
                if seq <= last_seq {
                    continue;
                }
                last_seq = seq;
                accepted_positive_seq = Some(seq);
            }
            any_accepted = true;
            merged_delta.push_str(&chunk.delta);
        }

        if !any_accepted {
            return false;
        }

        if let Some(seq) = accepted_positive_seq
            && let Some(tid) = tid.as_deref()
        {
            let rt = self
                .thread_runtime_by_id
                .entry(tid.to_string())
                .or_default();
            rt.last_event_seq = seq;
            rt.transcript_only = false;
        }

        if let Some(obj) = params.as_object_mut() {
            obj.insert("delta".to_string(), Value::String(merged_delta));
            if let Some(seq) = accepted_positive_seq {
                obj.insert("seq".to_string(), json!(seq));
            } else {
                obj.remove("seq");
            }
        }

        self.emit_server_transcript_notification(method, &params);

        match method {
            "item/agentMessage/delta" => self.reduce_agent_message_delta(&params, now_ms),
            "item/reasoning/delta" => self.reduce_reasoning_delta(&params, now_ms),
            _ => {}
        }
        if let Some(tid) = tid.as_deref() {
            self.record_thread_workspace(tid, workspace_id);
        }
        true
    }

    pub(super) fn apply_ws_notification(
        &mut self,
        workspace_id: &str,
        method: &str,
        params: Value,
    ) {
        let now_ms = self.wall_clock_ms();
        self.apply_ws_notification_inner(workspace_id, method, params, now_ms, true);
    }

    pub(super) fn apply_ws_notification_inner(
        &mut self,
        workspace_id: &str,
        method: &str,
        params: Value,
        now_ms: i64,
        record_transcript: bool,
    ) {
        let event_tid = if record_transcript {
            params
                .get("threadId")
                .or_else(|| params.get("sessionId"))
                .or_else(|| {
                    params
                        .get("event")
                        .and_then(|e| e.get("sessionId").or_else(|| e.get("threadId")))
                })
                .and_then(Value::as_str)
                .map(str::to_string)
        } else {
            None
        };
        if let Some(seq) = params.get("seq").and_then(Value::as_u64)
            && seq > 0
            && let Some(tid) = params.get("threadId").and_then(Value::as_str)
        {
            let rt = self
                .thread_runtime_by_id
                .entry(tid.to_string())
                .or_default();
            if seq <= rt.last_event_seq {
                return;
            }
            rt.last_event_seq = seq;
            if record_transcript {
                rt.transcript_only = false;
            }
        }
        if record_transcript {
            self.emit_server_transcript_notification(method, &params);
        }

        match method {
            "turn/started" => self.reduce_turn_started(&params),
            "turn/completed" => self.reduce_turn_completed(workspace_id, &params, now_ms),
            "item/started" => self.reduce_item_started(&params, now_ms),
            "item/agentMessage/delta" => self.reduce_agent_message_delta(&params, now_ms),
            "item/reasoning/delta" => self.reduce_reasoning_delta(&params, now_ms),
            "item/completed" => self.reduce_item_completed(&params, now_ms),
            "serverRequest/resolved" => self.reduce_server_request_resolved(&params),
            "thread/name/updated" => {
                self.apply_thread_title(&params, Some(ThreadTitleSource::Manual));
            }
            "cowork/session/info" => {
                let mut info = params.get("event").cloned().unwrap_or(params);
                if let Some(obj) = info.as_object_mut() {
                    obj.entry("type").or_insert_with(|| json!("session_info"));
                }
                self.reduce_cowork_event(workspace_id, &info, now_ms);
            }
            "thread/status/changed" => {
                if let (Some(tid), Some(status)) = (
                    params.get("threadId").and_then(Value::as_str),
                    params.get("status").and_then(Value::as_str),
                ) {
                    let rt = self
                        .thread_runtime_by_id
                        .entry(tid.to_string())
                        .or_default();
                    if (status == "idle" || status == "completed") && rt.streaming {
                        rt.streaming = false;
                        rt.bump_error_items();
                    }
                }
            }
            "cowork/session/turnUsage" => {
                if params.get("type").is_some() {
                    self.reduce_cowork_event(workspace_id, &params, now_ms);
                } else {
                    let mut normalized = params;
                    if let Some(obj) = normalized.as_object_mut() {
                        obj.insert("type".to_string(), json!("turn_usage"));
                    }
                    self.reduce_cowork_event(workspace_id, &normalized, now_ms);
                }
            }
            "cowork/session/usage" => {
                if params.get("type").is_some() {
                    self.reduce_cowork_event(workspace_id, &params, now_ms);
                } else {
                    let mut normalized = params;
                    if let Some(obj) = normalized.as_object_mut() {
                        obj.insert("type".to_string(), json!("session_usage"));
                    }
                    self.reduce_cowork_event(workspace_id, &normalized, now_ms);
                }
            }
            "cowork/session/steerAccepted" => {
                if params.get("type").is_some() {
                    self.reduce_cowork_event(workspace_id, &params, now_ms);
                } else {
                    let mut normalized = params;
                    if let Some(obj) = normalized.as_object_mut() {
                        obj.insert("type".to_string(), json!("steer_accepted"));
                    }
                    self.reduce_cowork_event(workspace_id, &normalized, now_ms);
                }
            }
            "cowork/session/workflowProgress" => {
                if params.get("type").is_some() {
                    self.reduce_cowork_event(workspace_id, &params, now_ms);
                } else {
                    let mut normalized = params;
                    if let Some(obj) = normalized.as_object_mut() {
                        obj.insert("type".to_string(), json!("workflow_progress"));
                    }
                    self.reduce_cowork_event(workspace_id, &normalized, now_ms);
                }
            }
            "cowork/session/agentSpawned"
            | "cowork/session/agentStatus"
            | "cowork/session/agentList"
            | "cowork/session/agentWaitResult" => {
                if params.get("type").is_some() {
                    self.reduce_cowork_event(workspace_id, &params, now_ms);
                } else {
                    let event_type = match method {
                        "cowork/session/agentSpawned" => "agent_spawned",
                        "cowork/session/agentStatus" => "agent_status",
                        "cowork/session/agentList" => "agent_list",
                        _ => "agent_wait_result",
                    };
                    let mut normalized = params;
                    if let Some(obj) = normalized.as_object_mut() {
                        obj.insert("type".to_string(), json!(event_type));
                    }
                    self.reduce_cowork_event(workspace_id, &normalized, now_ms);
                }
            }
            "task/created" | "task/updated" => {
                let task_val = params.get("task").unwrap_or(&params);
                self.apply_task_record_update(workspace_id, task_val);
            }
            "task/activity" => {
                if let (Some(task_id), Some(activity)) = (
                    params.get("taskId").and_then(Value::as_str),
                    params.get("activity").cloned(),
                ) {
                    if let Some(active) = self
                        .active_task
                        .as_mut()
                        .filter(|t| t.summary.id == task_id)
                    {
                        let dup = activity
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|aid| {
                                active
                                    .activity
                                    .iter()
                                    .any(|a| a.get("id").and_then(Value::as_str) == Some(aid))
                            });
                        if !dup {
                            active.activity.insert(0, activity.clone());
                        }
                    }

                    // Notify the user when any task requests blocking input, regardless of whether
                    // that task is currently open in the main view.
                    if activity.get("kind").and_then(Value::as_str) == Some("input_requested") {
                        let summary = self
                            .active_task
                            .as_ref()
                            .filter(|t| t.summary.id == task_id)
                            .map(|t| &t.summary)
                            .or_else(|| self.tasks.iter().find(|t| t.id == task_id));
                        let has_blocking = summary.is_none_or(|s| s.blocking_question_count > 0);
                        let activity_id = activity
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        let dedup_key = activity_id.map(|aid| format!("task-input:{aid}"));
                        let already_notified = dedup_key
                            .as_ref()
                            .is_some_and(|key| self.notified_task_input_ids.contains(key));
                        if has_blocking && !already_notified {
                            if let Some(key) = dedup_key.clone() {
                                self.notified_task_input_ids.insert(key);
                            }
                            let task_title = summary
                                .map(|s| s.title.trim())
                                .filter(|title| !title.is_empty())
                                .unwrap_or("Task");
                            let title = format!("{task_title} needs input");
                            let body = activity
                                .get("summary")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|text| !text.is_empty())
                                .unwrap_or("A task is waiting for your input.")
                                .to_string();
                            self.toasts.push(NotificationRecord {
                                key: dedup_key
                                    .unwrap_or_else(|| format!("task-input:{task_id}:{now_ms}")),
                                title: title.clone(),
                                description: Some(body.clone()),
                                tone: NotificationTone::Info,
                                created_at_secs: (now_ms.max(0) as u64) / 1000,
                                link: None,
                            });
                            self.send_native(NativeCommand::ShowDesktopNotification {
                                title,
                                body,
                            });
                        }
                    }
                }
            }
            "cowork/workspace/fileChanged" => {
                self.apply_workspace_file_changed(workspace_id, &params);
            }
            "workspace/listChanged" => {
                self.request_workspace_list_refresh(workspace_id);
                let list_params = ThreadListParams {
                    cwd: self.workspace_path(workspace_id),
                    project_id: Some(workspace_id.to_string()),
                    limit: None,
                    offset: None,
                };
                let _ = self.send_ws_typed(workspace_id, "thread/list", &list_params, true);
            }
            _ => {
                if method.starts_with("cowork/") {
                    self.reduce_cowork_event(workspace_id, &params, now_ms);
                }
            }
        }
        if let Some(tid) = event_tid.as_deref() {
            self.record_thread_workspace(tid, workspace_id);
        }
    }

    fn reduce_turn_started(&mut self, params: &Value) {
        let Some(tid) = params
            .get("threadId")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return;
        };
        let turn_id = params
            .get("turnId")
            .or_else(|| params.get("turn").and_then(|t| t.get("id")))
            .and_then(Value::as_str)
            .map(str::to_string);
        let rt = self.thread_runtime_by_id.entry(tid).or_default();
        rt.streaming = true;
        rt.active_turn_id = turn_id;
        rt.pending_turn_count = rt.pending_turn_count.saturating_sub(1);
        rt.last_error = None;
        rt.bump_error_items();
    }

    fn reduce_turn_completed(&mut self, workspace_id: &str, params: &Value, now_ms: i64) {
        let Some(tid) = params
            .get("threadId")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return;
        };
        let status = params
            .get("status")
            .or_else(|| params.get("turn").and_then(|t| t.get("status")))
            .and_then(Value::as_str)
            .unwrap_or("completed");
        let err_msg = params
            .get("error")
            .or_else(|| params.get("turn").and_then(|t| t.get("error")))
            .and_then(|e| {
                e.as_str()
                    .or_else(|| e.get("message").and_then(Value::as_str))
            })
            .map(str::to_string);
        let completed_turn_id = params
            .get("turnId")
            .or_else(|| params.get("turn").and_then(|t| t.get("id")))
            .and_then(Value::as_str);

        let is_active = self.nav.current().active_thread_id.as_deref() == Some(tid.as_str());
        let rt = self.thread_runtime_by_id.entry(tid.clone()).or_default();
        if completed_turn_id.is_none() || rt.active_turn_id.as_deref() == completed_turn_id {
            rt.active_turn_id = None;
        }
        rt.streaming = false;
        rt.pending_turn_count = 0;
        rt.pending_steer = None;
        for sub in rt.tracked_submissions_mut() {
            if matches!(sub.status, ComposerSubmissionStatus::AcceptedSteer { .. }) {
                sub.status =
                    ComposerSubmissionStatus::Failed(err_msg.clone().unwrap_or_else(|| {
                        "Steer was not applied before the turn ended.".to_string()
                    }));
            }
        }
        rt.settle_composer_submissions();
        for idx in 0..rt.feed.len() {
            let flipped = match &mut rt.feed[idx] {
                FeedItem::Message { streaming, .. }
                | FeedItem::Reasoning { streaming, .. }
                | FeedItem::Tool { streaming, .. }
                    if *streaming =>
                {
                    *streaming = false;
                    true
                }
                _ => false,
            };
            if flipped {
                rt.bump_feed_item(idx);
            }
        }
        if status == "failed" {
            let tail_start = rt
                .feed
                .iter()
                .rposition(|item| {
                    matches!(
                        item,
                        FeedItem::Message {
                            role: FeedMessageRole::User,
                            ..
                        }
                    )
                })
                .map_or(0, |idx| idx + 1);
            let prior_turn_error = rt.last_error.is_some()
                && rt.feed[tail_start..]
                    .iter()
                    .any(|item| matches!(item, FeedItem::Error { .. }));
            let has_duplicate_msg = err_msg.as_deref().is_some_and(|m| {
                let trimmed = m.trim();
                trimmed.is_empty()
                    || trimmed == "Turn failed"
                    || rt.feed[tail_start..].iter().any(|item| {
                        matches!(item, FeedItem::Error { message, .. } if message == trimmed)
                    })
            });
            let skip_error_card = prior_turn_error && (err_msg.is_none() || has_duplicate_msg);
            if !skip_error_card {
                let msg = err_msg
                    .filter(|m| !m.trim().is_empty())
                    .unwrap_or_else(|| "Turn failed".to_string());
                rt.last_error = Some(msg.clone());
                rt.push_feed_item(FeedItem::Error {
                    id: format!("turn-err-{now_ms}"),
                    message: msg,
                    code: None,
                    timestamp_ms: now_ms,
                });
            }
        }
        rt.bump_error_items();
        if !is_active {
            rt.unread = true;
        }
        self.flush_next_pending_message(workspace_id, &tid);
        if let Some(remaining) = self
            .pending_thread_messages
            .get(&tid)
            .map(VecDeque::len)
            .filter(|&len| len > 0)
            && let Some(rt) = self.thread_runtime_by_id.get_mut(&tid)
            && rt.pending_turn_count > 0
        {
            rt.pending_turn_count += remaining;
        }
        let needs_rehydrate = self
            .thread_runtime_by_id
            .get(&tid)
            .is_some_and(|rt| rt.snapshot_required && !rt.hydrating)
            && self.is_workspace_ws_connected(workspace_id)
            && !self
                .pending_hydrate_threads_by_rpc_id
                .values()
                .any(|pending| pending == &tid);
        if needs_rehydrate {
            if let Some(rt) = self.thread_runtime_by_id.get_mut(&tid) {
                rt.stale_snapshot_retries = 0;
                rt.hydrating = true;
            }
            let hydrate_params = ThreadHydrateParams {
                thread_id: tid.clone(),
                after_seq: None,
                include_turns: Some(true),
            };
            if let Some(req_id) =
                self.send_ws_typed(workspace_id, "thread/hydrate", &hydrate_params, true)
            {
                self.pending_hydrate_threads_by_rpc_id.insert(req_id, tid);
            } else if let Some(rt) = self.thread_runtime_by_id.get_mut(&tid) {
                rt.hydrating = false;
            }
        }
    }

    fn reduce_item_started(&mut self, params: &Value, now_ms: i64) {
        let Some(tid) = params
            .get("threadId")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return;
        };
        let item = params.get("item").unwrap_or(params);
        let Some(item_id) = item.get("id").and_then(Value::as_str).map(str::to_string) else {
            return;
        };
        let item_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
        let mut consumed_steer: Option<PendingThreadMessage> = None;
        {
            let rt = self.thread_runtime_by_id.entry(tid.clone()).or_default();

            match item_type {
                "userMessage" => {
                    let text = extract_item_text(item);
                    let client_message_id = item
                        .get("clientMessageId")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    if let Some(ref cid) = client_message_id {
                        consumed_steer = rt.confirm_user_submission(cid, item);
                    } else if !text.trim().is_empty()
                        && rt
                            .pending_steer
                            .as_ref()
                            .is_some_and(|s| s.text.trim() == text.trim())
                    {
                        rt.pending_steer = None;
                        if let Some(sub) = rt.remove_submission_where(|sub| {
                            matches!(sub.status, ComposerSubmissionStatus::AcceptedSteer { .. })
                                && sub.message.text.trim() == text.trim()
                        }) {
                            consumed_steer = Some(sub.message);
                        }
                        rt.settle_composer_submissions();
                    }
                    let matched_existing_idx = if let Some(ref cid) = client_message_id {
                        rt.feed.iter().rposition(|f| {
                            matches!(
                                f,
                                FeedItem::Message {
                                    client_message_id: Some(ec),
                                    ..
                                } if ec == cid
                            )
                        })
                    } else {
                        let trimmed_incoming = text.trim();
                        rt.feed.iter().rposition(|f| {
                            matches!(
                                f,
                                FeedItem::Message {
                                    id,
                                    role: FeedMessageRole::User,
                                    content,
                                    client_message_id: Some(_),
                                    ..
                                } if id.starts_with("optimistic-") && content.trim() == trimmed_incoming
                            )
                        })
                    };
                    if let Some(idx) = matched_existing_idx {
                        let mut clear_submission: Option<String> = None;
                        if let FeedItem::Message {
                            id,
                            content,
                            client_message_id: existing_cid,
                            streaming,
                            ..
                        } = &mut rt.feed[idx]
                        {
                            *id = item_id;
                            if !text.is_empty() {
                                *content = text;
                            }
                            let optimistic_cid = existing_cid.take();
                            if client_message_id.is_none() {
                                clear_submission = optimistic_cid;
                            }
                            *streaming = false;
                        }
                        if let Some(cid) = clear_submission {
                            rt.remove_submission_by_client_id(&cid);
                            rt.settle_composer_submissions();
                        }
                        rt.bump_feed_item(idx);
                    } else if !rt.feed.iter().rev().any(|f| feed_item_id(f) == item_id) {
                        let (attachments, references) = consumed_steer
                            .as_mut()
                            .map(PendingThreadMessage::take_parts)
                            .unwrap_or_default();
                        rt.push_feed_item(FeedItem::Message {
                            id: item_id,
                            role: FeedMessageRole::User,
                            content: text,
                            client_message_id,
                            attachments,
                            references,
                            citations: Vec::new(),
                            streaming: false,
                            timestamp_ms: now_ms,
                        });
                    }
                }
                "error" => {
                    let message = item
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("Unknown error")
                        .to_string();
                    let code = item.get("code").and_then(Value::as_str).map(str::to_string);
                    let steer_request_id = item.get("steerRequestId").and_then(Value::as_str);
                    let client_message_id = item.get("clientMessageId").and_then(Value::as_str);
                    reconcile_steer_error(rt, &message, steer_request_id, client_message_id);
                    rt.last_error = Some(message.clone());
                    if !rt.feed.iter().rev().any(|f| feed_item_id(f) == item_id) {
                        rt.push_feed_item(FeedItem::Error {
                            id: item_id,
                            message,
                            code,
                            timestamp_ms: now_ms,
                        });
                    }
                }
                "agentMessage" => {
                    let text = extract_item_text(item);
                    if !rt.feed.iter().rev().any(|f| feed_item_id(f) == item_id) {
                        rt.push_feed_item(FeedItem::Message {
                            id: item_id,
                            role: FeedMessageRole::Assistant,
                            content: text,
                            client_message_id: None,
                            attachments: Vec::new(),
                            references: Vec::new(),
                            citations: parse_citations_from_item(item),
                            streaming: true,
                            timestamp_ms: now_ms,
                        });
                    }
                }
                "reasoning" => {
                    let text = extract_item_text(item);
                    let mode = item
                        .get("mode")
                        .and_then(Value::as_str)
                        .unwrap_or("reasoning")
                        .to_string();
                    if !rt.feed.iter().rev().any(|f| feed_item_id(f) == item_id) {
                        rt.push_feed_item(FeedItem::Reasoning {
                            id: item_id,
                            content: text,
                            mode,
                            streaming: true,
                            timestamp_ms: now_ms,
                        });
                    }
                }
                "commandExecution" | "fileChange" | "mcpToolCall" | "dynamicToolCall"
                | "toolCall" => {
                    let parsed_tool_name = item
                        .get("tool")
                        .or_else(|| item.get("toolName"))
                        .or_else(|| item.get("name"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    let title = item
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let call_id = item
                        .get("callId")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let next_input = extract_tool_input(item);
                    let parsed_status = parse_tool_status_from_item(item);
                    let completed_at = item.get("completedAt").map(|v| parse_timestamp_ms(Some(v)));
                    let truncated = item
                        .get("outputTruncated")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if let Some(idx) = rt.feed.iter().rposition(|f| feed_item_id(f) == item_id) {
                        if let FeedItem::Tool {
                            tool_name,
                            title: existing_title,
                            call_id: existing_call_id,
                            status,
                            input,
                            streaming,
                            completed_at_ms,
                            output_truncated,
                            ..
                        } = &mut rt.feed[idx]
                        {
                            if let Some(name) = parsed_tool_name {
                                *tool_name = name.to_string();
                            }
                            if let Some(t) = title {
                                *existing_title = Some(t);
                            }
                            if let Some(cid) = call_id {
                                *existing_call_id = Some(cid);
                            }
                            if !status.is_terminal()
                                && let Some(next_status) = parsed_status
                            {
                                *status = next_status;
                            }
                            merge_tool_input(input, next_input);
                            if let Some(c) = completed_at {
                                *completed_at_ms = Some(c);
                            }
                            if truncated {
                                *output_truncated = true;
                            }
                            *streaming = !status.is_terminal();
                        }
                        rt.bump_feed_item(idx);
                    } else {
                        let status = parsed_status.unwrap_or(ToolRunStatus::Running);
                        rt.push_feed_item(FeedItem::Tool {
                            id: item_id,
                            tool_name: parsed_tool_name.unwrap_or(item_type).to_string(),
                            title,
                            call_id,
                            status,
                            input: next_input.unwrap_or(Value::Null),
                            output: None,
                            error: None,
                            diff: None,
                            streaming: !status.is_terminal(),
                            timestamp_ms: now_ms,
                            completed_at_ms: completed_at,
                            output_truncated: truncated,
                        });
                    }
                }
                _ => {}
            }
        }
        if let Some(message) = consumed_steer {
            self.emit_client_transcript_user_message(
                &tid,
                &message.text,
                message.client_message_id.as_deref(),
            );
        }
    }

    fn reduce_agent_message_delta(&mut self, params: &Value, now_ms: i64) {
        let Some(tid) = params
            .get("threadId")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return;
        };
        let Some(item_id) = params.get("itemId").and_then(Value::as_str) else {
            return;
        };
        let delta = params
            .get("delta")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if delta.is_empty() {
            return;
        }
        let rt = self.thread_runtime_by_id.entry(tid).or_default();
        rt.streaming = true;
        if let Some(idx) = rt
            .feed
            .iter()
            .rposition(|f| matches!(f, FeedItem::Message { id, .. } if id == item_id))
        {
            if let FeedItem::Message {
                content, streaming, ..
            } = &mut rt.feed[idx]
            {
                content.push_str(delta);
                *streaming = true;
            }
            rt.bump_feed_item(idx);
        } else {
            rt.push_feed_item(FeedItem::Message {
                id: item_id.to_string(),
                role: FeedMessageRole::Assistant,
                content: delta.to_string(),
                client_message_id: None,
                attachments: Vec::new(),
                references: Vec::new(),
                citations: Vec::new(),
                streaming: true,
                timestamp_ms: now_ms,
            });
        }
    }

    fn reduce_reasoning_delta(&mut self, params: &Value, now_ms: i64) {
        let Some(tid) = params
            .get("threadId")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return;
        };
        let Some(item_id) = params.get("itemId").and_then(Value::as_str) else {
            return;
        };
        let delta = params
            .get("delta")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if delta.is_empty() {
            return;
        }
        let rt = self.thread_runtime_by_id.entry(tid).or_default();
        rt.streaming = true;
        if let Some(idx) = rt
            .feed
            .iter()
            .rposition(|f| matches!(f, FeedItem::Reasoning { id, .. } if id == item_id))
        {
            if let FeedItem::Reasoning {
                content, streaming, ..
            } = &mut rt.feed[idx]
            {
                content.push_str(delta);
                *streaming = true;
            }
            rt.bump_feed_item(idx);
        } else {
            rt.push_feed_item(FeedItem::Reasoning {
                id: item_id.to_string(),
                content: delta.to_string(),
                mode: "reasoning".to_string(),
                streaming: true,
                timestamp_ms: now_ms,
            });
        }
    }

    fn reduce_item_completed(&mut self, params: &Value, now_ms: i64) {
        let Some(tid) = params
            .get("threadId")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return;
        };
        let item = params.get("item").unwrap_or(params);
        let Some(item_id) = item.get("id").and_then(Value::as_str) else {
            return;
        };
        let item_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
        let mut consumed_steer: Option<PendingThreadMessage> = None;
        {
            let rt = self.thread_runtime_by_id.entry(tid.clone()).or_default();

            if item_type == "userMessage"
                && let Some(cid) = item.get("clientMessageId").and_then(Value::as_str)
            {
                consumed_steer = rt.confirm_user_submission(cid, item);
            } else if item_type == "error" {
                let message = item
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown error");
                let steer_request_id = item.get("steerRequestId").and_then(Value::as_str);
                let client_message_id = item.get("clientMessageId").and_then(Value::as_str);
                reconcile_steer_error(rt, message, steer_request_id, client_message_id);
                rt.last_error = Some(message.to_string());
            }

            if let Some(idx) = rt.feed.iter().rposition(|f| feed_item_id(f) == item_id) {
                match &mut rt.feed[idx] {
                    FeedItem::Message {
                        content,
                        citations,
                        streaming,
                        ..
                    } => {
                        let final_text = extract_item_text(item);
                        if !final_text.is_empty() {
                            *content = final_text;
                        }
                        let parsed_citations = parse_citations_from_item(item);
                        if !parsed_citations.is_empty() {
                            *citations = parsed_citations;
                        }
                        *streaming = false;
                    }
                    FeedItem::Reasoning {
                        content,
                        mode,
                        streaming,
                        ..
                    } => {
                        let final_text = extract_item_text(item);
                        if !final_text.is_empty() {
                            *content = final_text;
                        }
                        if let Some(m) = item.get("mode").and_then(Value::as_str) {
                            *mode = m.to_string();
                        }
                        *streaming = false;
                    }
                    FeedItem::Error { message, code, .. } => {
                        if let Some(m) = item.get("message").and_then(Value::as_str)
                            && !m.is_empty()
                        {
                            *message = m.to_string();
                        }
                        if let Some(c) = item.get("code").and_then(Value::as_str) {
                            *code = Some(c.to_string());
                        }
                    }
                    FeedItem::Tool {
                        tool_name,
                        title,
                        call_id,
                        status,
                        input,
                        output,
                        error,
                        diff,
                        streaming,
                        completed_at_ms,
                        output_truncated,
                        ..
                    } => {
                        // Terminal status preserved across late completion events (`projectedItems.ts`).
                        if !status.is_terminal() {
                            *status = parse_tool_status_from_item(item)
                                .unwrap_or(ToolRunStatus::Completed);
                        }
                        if let Some(name) = item
                            .get("tool")
                            .or_else(|| item.get("toolName"))
                            .or_else(|| item.get("name"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            *tool_name = name.to_string();
                        }
                        if let Some(cid) = item.get("callId").and_then(Value::as_str) {
                            *call_id = Some(cid.to_string());
                        }
                        merge_tool_input(input, extract_tool_input(item));
                        if let Some(out) = item.get("result").or_else(|| item.get("output")) {
                            *output = Some(out.clone());
                        }
                        if let Some(t) = item
                            .get("title")
                            .or_else(|| output.as_ref().and_then(|out| out.get("title")))
                            .and_then(Value::as_str)
                        {
                            *title = Some(t.to_string());
                        }
                        if let Some(err) = item
                            .get("error")
                            .and_then(|e| {
                                e.as_str()
                                    .or_else(|| e.get("message").and_then(Value::as_str))
                            })
                            .map(str::to_string)
                            .or_else(|| {
                                (*status == ToolRunStatus::Failed)
                                    .then(|| {
                                        output.as_ref().and_then(|out| {
                                            out.as_str().map(str::to_string).or_else(|| {
                                                out.get("error")
                                                    .and_then(Value::as_str)
                                                    .map(str::to_string)
                                            })
                                        })
                                    })
                                    .flatten()
                            })
                        {
                            *error = Some(err);
                        }
                        if let Some(d) = item
                            .get("diff")
                            .or_else(|| output.as_ref().and_then(|out| out.get("diff")))
                            .and_then(Value::as_str)
                        {
                            *diff = Some(d.to_string());
                        }
                        if status.is_terminal() {
                            *completed_at_ms = Some(
                                item.get("completedAt")
                                    .map(|v| parse_timestamp_ms(Some(v)))
                                    .unwrap_or(now_ms),
                            );
                            *streaming = false;
                        } else {
                            if let Some(c) = item.get("completedAt") {
                                *completed_at_ms = Some(parse_timestamp_ms(Some(c)));
                            }
                            *streaming = matches!(*status, ToolRunStatus::Running);
                        }
                        if item
                            .get("outputTruncated")
                            .or_else(|| output.as_ref().and_then(|out| out.get("outputTruncated")))
                            .and_then(Value::as_bool)
                            == Some(true)
                        {
                            *output_truncated = true;
                        }
                    }
                    _ => {}
                }
                rt.bump_feed_item(idx);
            } else {
                // Fallback creation if completion arrived without prior `item/started`.
                match item_type {
                    "userMessage" => {
                        let (attachments, references) = consumed_steer
                            .as_mut()
                            .map(PendingThreadMessage::take_parts)
                            .unwrap_or_default();
                        rt.push_feed_item(FeedItem::Message {
                            id: item_id.to_string(),
                            role: FeedMessageRole::User,
                            content: extract_item_text(item),
                            client_message_id: item
                                .get("clientMessageId")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                            attachments,
                            references,
                            citations: Vec::new(),
                            streaming: false,
                            timestamp_ms: now_ms,
                        });
                    }
                    "error" => {
                        rt.push_feed_item(FeedItem::Error {
                            id: item_id.to_string(),
                            message: item
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("Unknown error")
                                .to_string(),
                            code: item.get("code").and_then(Value::as_str).map(str::to_string),
                            timestamp_ms: now_ms,
                        });
                    }
                    "agentMessage" => {
                        rt.push_feed_item(FeedItem::Message {
                            id: item_id.to_string(),
                            role: FeedMessageRole::Assistant,
                            content: extract_item_text(item),
                            client_message_id: None,
                            attachments: Vec::new(),
                            references: Vec::new(),
                            citations: parse_citations_from_item(item),
                            streaming: false,
                            timestamp_ms: now_ms,
                        });
                    }
                    "reasoning" => {
                        rt.push_feed_item(FeedItem::Reasoning {
                            id: item_id.to_string(),
                            content: extract_item_text(item),
                            mode: item
                                .get("mode")
                                .and_then(Value::as_str)
                                .unwrap_or("reasoning")
                                .to_string(),
                            streaming: false,
                            timestamp_ms: now_ms,
                        });
                    }
                    "commandExecution" | "fileChange" | "mcpToolCall" | "dynamicToolCall"
                    | "toolCall" => {
                        let status =
                            parse_tool_status_from_item(item).unwrap_or(ToolRunStatus::Completed);
                        let output = item.get("result").or_else(|| item.get("output")).cloned();
                        let error = item
                            .get("error")
                            .and_then(|e| {
                                e.as_str()
                                    .or_else(|| e.get("message").and_then(Value::as_str))
                            })
                            .map(str::to_string)
                            .or_else(|| {
                                (status == ToolRunStatus::Failed)
                                    .then(|| {
                                        output.as_ref().and_then(|out| {
                                            out.as_str().map(str::to_string).or_else(|| {
                                                out.get("error")
                                                    .and_then(Value::as_str)
                                                    .map(str::to_string)
                                            })
                                        })
                                    })
                                    .flatten()
                            });
                        let title = item
                            .get("title")
                            .or_else(|| output.as_ref().and_then(|out| out.get("title")))
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        let diff = item
                            .get("diff")
                            .or_else(|| output.as_ref().and_then(|out| out.get("diff")))
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        let output_truncated = item
                            .get("outputTruncated")
                            .or_else(|| output.as_ref().and_then(|out| out.get("outputTruncated")))
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let completed_at_ms = if status.is_terminal() {
                            Some(
                                item.get("completedAt")
                                    .map(|v| parse_timestamp_ms(Some(v)))
                                    .unwrap_or(now_ms),
                            )
                        } else {
                            item.get("completedAt").map(|v| parse_timestamp_ms(Some(v)))
                        };
                        rt.push_feed_item(FeedItem::Tool {
                            id: item_id.to_string(),
                            tool_name: item
                                .get("tool")
                                .or_else(|| item.get("toolName"))
                                .or_else(|| item.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or(item_type)
                                .to_string(),
                            title,
                            call_id: item
                                .get("callId")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                            status,
                            input: extract_tool_input(item).unwrap_or(Value::Null),
                            output,
                            error,
                            diff,
                            streaming: matches!(status, ToolRunStatus::Running),
                            timestamp_ms: now_ms,
                            completed_at_ms,
                            output_truncated,
                        });
                    }
                    _ => {}
                }
            }
        }
        if let Some(message) = consumed_steer {
            self.emit_client_transcript_user_message(
                &tid,
                &message.text,
                message.client_message_id.as_deref(),
            );
        }
    }

    fn reduce_server_request_resolved(&mut self, params: &Value) {
        let Some(tid) = params.get("threadId").and_then(Value::as_str) else {
            return;
        };
        let req_id = params
            .get("requestId")
            .and_then(|v| serde_json::from_value::<JsonRpcLiteId>(v.clone()).ok());
        let item_id = params.get("itemId").and_then(Value::as_str);
        if let Some(rt) = self.thread_runtime_by_id.get_mut(tid) {
            rt.pending_interactions.retain(|interaction| {
                let id_matches = req_id
                    .as_ref()
                    .is_some_and(|id| id == interaction_request_id(interaction));
                let item_matches = item_id.is_some_and(|i| i == interaction_item_id(interaction));
                !(id_matches || item_matches)
            });
            if let Some(ref id) = req_id {
                rt.interaction_errors.remove(&request_id_key(id));
            }
            if let Some(iid) = item_id {
                rt.interaction_errors.remove(iid);
            }
        }
    }

    pub(super) fn apply_thread_title(
        &mut self,
        event: &Value,
        fallback: Option<ThreadTitleSource>,
    ) {
        let Some(tid) = event
            .get("sessionId")
            .or_else(|| event.get("threadId"))
            .and_then(Value::as_str)
        else {
            return;
        };
        let Some(title) = event
            .get("title")
            .or_else(|| event.get("name"))
            .and_then(Value::as_str)
        else {
            return;
        };
        let source = ThreadTitleSource::from_event(event).or(fallback);
        let updated_at = parse_timestamp_ms(event.get("updatedAt"));
        if let Some(thread) = self.threads.iter_mut().find(|thread| thread.id == tid)
            && thread.apply_title(title, source, updated_at)
        {
            let draft = thread.draft;
            if let Some(archived) = self
                .archived_threads
                .iter_mut()
                .find(|entry| entry.id == tid)
            {
                archived.title.clone_from(&thread.title);
            }
            self.bump_threads_rev();
            if !draft && !self.scene_mode {
                self.persist_state();
            }
        }
    }

    pub(super) fn reduce_cowork_event(&mut self, workspace_id: &str, evt: &Value, now_ms: i64) {
        let evt_type = evt.get("type").and_then(Value::as_str).unwrap_or_default();
        let tid = evt
            .get("sessionId")
            .or_else(|| evt.get("threadId"))
            .and_then(Value::as_str)
            .map(str::to_string);

        match evt_type {
            "turn_usage" => {
                let usage = parse_usage_summary(evt.get("usage").unwrap_or(evt));
                if let Some(id) = tid {
                    let rt = self.thread_runtime_by_id.entry(id).or_default();
                    rt.last_turn_usage = Some(usage.clone());
                    if rt.usage.is_none() {
                        rt.usage = Some(usage.clone());
                    }
                }
                if self.usage_summary.is_none() {
                    self.usage_summary = Some(usage);
                }
            }
            "session_usage" => {
                self.apply_session_usage_event(evt);
            }
            "budget_warning" => {
                if let Some(id) = tid {
                    let rt = self.thread_runtime_by_id.entry(id).or_default();
                    if let Some(warn) = evt
                        .get("warnAtUsd")
                        .or_else(|| evt.get("thresholdUsd"))
                        .or_else(|| evt.get("limit"))
                        .and_then(Value::as_f64)
                    {
                        rt.usage_warning_threshold = Some(warn);
                    }
                    rt.usage_warning_reached = true;
                }
            }
            "budget_exceeded" | "usage_hard_cap" => {
                if let Some(id) = tid {
                    let rt = self.thread_runtime_by_id.entry(id).or_default();
                    if let Some(cap) = evt
                        .get("capUsd")
                        .or_else(|| evt.get("stopAtUsd"))
                        .or_else(|| evt.get("thresholdUsd"))
                        .or_else(|| evt.get("limit"))
                        .and_then(Value::as_f64)
                    {
                        rt.usage_hard_cap = Some(cap);
                    }
                    if evt_type == "budget_exceeded"
                        || evt.get("exceeded").and_then(Value::as_bool) == Some(true)
                    {
                        rt.usage_hard_cap_reached = true;
                    }
                }
            }
            "todos" => {
                if let Some(id) = tid
                    && let Some(items_val) = evt.get("todos").and_then(Value::as_array)
                {
                    let todos = parse_todo_items(items_val);
                    let rt = self.thread_runtime_by_id.entry(id).or_default();
                    rt.todos = todos.clone();
                    rt.push_feed_item(FeedItem::Todos {
                        id: format!("todos-{now_ms}"),
                        items: todos,
                        timestamp_ms: now_ms,
                    });
                }
            }
            "log" => {
                if let Some(id) = tid {
                    let level = evt
                        .get("level")
                        .and_then(Value::as_str)
                        .unwrap_or("info")
                        .to_string();
                    let message = evt
                        .get("line")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| evt.get("message").and_then(Value::as_str))
                        .unwrap_or_default()
                        .to_string();
                    self.thread_runtime_by_id
                        .entry(id)
                        .or_default()
                        .push_feed_item(FeedItem::Log {
                            id: format!("log-{now_ms}"),
                            level,
                            message,
                            timestamp_ms: now_ms,
                        });
                }
            }
            "error" => {
                let message = evt
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown error")
                    .to_string();
                let code = evt.get("code").and_then(Value::as_str).map(str::to_string);
                let steer_request_id = evt.get("steerRequestId").and_then(Value::as_str);
                let client_message_id = evt.get("clientMessageId").and_then(Value::as_str);
                if let Some(id) = tid {
                    let rt = self.thread_runtime_by_id.entry(id).or_default();
                    reconcile_steer_error(rt, &message, steer_request_id, client_message_id);
                    rt.last_error = Some(message.clone());
                    rt.push_feed_item(FeedItem::Error {
                        id: format!("err-{now_ms}"),
                        message,
                        code,
                        timestamp_ms: now_ms,
                    });
                }
            }
            "steer_accepted" => {
                if let Some(id) = tid {
                    let rt = self.thread_runtime_by_id.entry(id).or_default();
                    let accepted_cid = evt.get("clientMessageId").and_then(Value::as_str);
                    let steer_req_id = evt
                        .get("steerRequestId")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let target = match accepted_cid {
                        Some(cid) => rt
                            .tracked_submissions_mut()
                            .find(|sub| sub.message.client_message_id.as_deref() == Some(cid)),
                        None => rt.composer_submission.as_mut(),
                    };
                    if let Some(sub) = target {
                        match &mut sub.status {
                            ComposerSubmissionStatus::Sending(_) => {
                                sub.status = ComposerSubmissionStatus::AcceptedSteer {
                                    steer_request_id: steer_req_id,
                                };
                            }
                            ComposerSubmissionStatus::AcceptedSteer { steer_request_id } => {
                                if steer_request_id.is_none() {
                                    *steer_request_id = steer_req_id;
                                }
                            }
                            ComposerSubmissionStatus::Failed(_) => {}
                        }
                    }
                }
            }
            "agent_spawned" | "agent_status" | "agent_started" | "agent_completed"
            | "agent_failed" | "agent_updated" => {
                let agent_val = evt.get("agent").unwrap_or(evt);
                let resolved_tid = tid.or_else(|| {
                    agent_val
                        .get("parentSessionId")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                });
                let default_status = match evt_type {
                    "agent_completed" => "completed",
                    "agent_failed" => "failed",
                    _ => "running",
                };
                if let Some(id) = resolved_tid
                    && let Some(summary) =
                        parse_thread_agent_summary(agent_val, default_status, Some(now_ms))
                {
                    let rt = self.thread_runtime_by_id.entry(id).or_default();
                    upsert_thread_agent(&mut rt.agents, summary);
                }
            }
            "agent_list" => {
                if let Some(agents_arr) = evt.get("agents").and_then(Value::as_array) {
                    let resolved_tid = tid.or_else(|| {
                        agents_arr.iter().find_map(|item| {
                            item.get("parentSessionId")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        })
                    });
                    if let Some(id) = resolved_tid {
                        let rt = self.thread_runtime_by_id.entry(id).or_default();
                        let prev_started: HashMap<String, i64> = rt
                            .agents
                            .iter()
                            .filter_map(|a| a.started_at.map(|ts| (a.agent_id.clone(), ts)))
                            .collect();
                        rt.agents = agents_arr
                            .iter()
                            .filter_map(|item| {
                                let mut summary =
                                    parse_thread_agent_summary(item, "completed", Some(now_ms))?;
                                if summary.started_at.is_none() {
                                    summary.started_at =
                                        prev_started.get(&summary.agent_id).copied();
                                }
                                Some(summary)
                            })
                            .collect();
                    }
                }
            }
            "agent_wait_result" => {
                if let Some(agents_arr) = evt.get("agents").and_then(Value::as_array) {
                    let resolved_tid = tid.or_else(|| {
                        agents_arr.iter().find_map(|item| {
                            item.get("parentSessionId")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        })
                    });
                    if let Some(id) = resolved_tid {
                        let rt = self.thread_runtime_by_id.entry(id).or_default();
                        for item in agents_arr {
                            if let Some(summary) =
                                parse_thread_agent_summary(item, "completed", Some(now_ms))
                            {
                                upsert_thread_agent(&mut rt.agents, summary);
                            }
                        }
                    }
                }
            }
            "workflow_progress" => {
                let resolved_sid = tid.or_else(|| {
                    evt.get("progress")
                        .and_then(|p| p.get("sessionId").or_else(|| p.get("threadId")))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                });
                if let Some(ref sid) = resolved_sid {
                    let rt = self.thread_runtime_by_id.entry(sid.clone()).or_default();
                    upsert_workflow_run_progress(
                        &mut rt.workflow_runs,
                        evt,
                        now_ms,
                        Some(workspace_id),
                        Some(sid.as_str()),
                    );
                }
                upsert_workflow_run_progress(
                    &mut self.workflow_runs,
                    evt,
                    now_ms,
                    Some(workspace_id),
                    resolved_sid.as_deref(),
                );
            }
            "agent_profiles_catalog" => {
                self.apply_agent_profiles_catalog_event(workspace_id, evt);
            }
            "provider_catalog" => {
                self.apply_provider_catalog_event(evt);
            }
            "provider_status" => {
                self.apply_provider_status_event(workspace_id, evt);
            }
            "provider_auth_methods" => {
                self.apply_provider_auth_methods_event(evt);
            }
            "memory_list" => {
                self.apply_memory_list_event(workspace_id, evt);
            }
            "plugins_catalog" => {
                self.apply_plugins_catalog_event(workspace_id, evt);
            }
            "skills_catalog" => {
                self.apply_skills_catalog_event(workspace_id, evt);
            }
            "skills_list" => {
                self.apply_skills_list_event(workspace_id, evt);
            }
            "mcp_servers" => {
                self.update_mcp_servers_from_event(workspace_id, evt);
            }
            "mcp_server_validation" => {
                self.apply_mcp_validation_event(workspace_id, evt);
            }
            "mcp_server_auth_challenge" => {
                self.apply_mcp_auth_challenge_event(evt);
            }
            "mcp_server_auth_result" => {
                self.apply_mcp_auth_result_event(workspace_id, evt);
            }
            "session_config" => {
                self.apply_session_config_event_inner(workspace_id, evt, true, false);
            }
            "workspace_backups" => {
                if let Some(arr) = evt
                    .get("entries")
                    .or_else(|| evt.get("backups"))
                    .and_then(Value::as_array)
                {
                    let parsed = arr.iter().filter_map(parse_backup_summary).collect();
                    self.apply_workspace_backups_snapshot(workspace_id, parsed, false);
                }
            }
            "session_deleted" => {
                if let Some(target_id) = evt
                    .get("targetSessionId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    self.reconcile_deleted_thread(workspace_id, target_id);
                }
            }
            "session_settings" => {
                self.apply_session_config_event_inner(workspace_id, evt, true, true);
                if let Some(id) = tid {
                    let provider = evt.get("provider").and_then(Value::as_str);
                    let model = evt.get("model").and_then(Value::as_str);
                    self.apply_thread_model_update(&id, provider, model);
                }
            }
            "session_info" | "config_updated" => {
                self.apply_session_config_event_inner(workspace_id, evt, true, false);
                if let Some(id) = tid {
                    let provider = evt.get("provider").and_then(Value::as_str);
                    let model = evt.get("model").and_then(Value::as_str);
                    self.apply_thread_model_update(&id, provider, model);
                }
                if evt_type == "session_info" {
                    self.apply_thread_title(evt, None);
                }
            }
            _ => {}
        }
    }

    pub(super) fn apply_ws_server_request(
        &mut self,
        workspace_id: &str,
        id: JsonRpcLiteId,
        method: &str,
        params: Value,
    ) {
        let Some(thread_id) = params
            .get("threadId")
            .and_then(|v| v.as_str())
            .map(str::to_string)
        else {
            return;
        };
        let rt = self.thread_runtime_by_id.entry(thread_id).or_default();
        if !workspace_id.is_empty() {
            rt.workspace_id = Some(workspace_id.to_string());
        }
        match method {
            "item/commandExecution/requestApproval" => {
                let category = params.get("category").and_then(Value::as_str);
                let interaction = if category == Some("filesystem") {
                    ChatInteraction::FileChangeApproval {
                        request_id: id,
                        item_id: params
                            .get("itemId")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        path: params
                            .get("path")
                            .or_else(|| params.get("command"))
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                        reason: params
                            .get("reason")
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                    }
                } else {
                    ChatInteraction::CommandApproval {
                        request_id: id,
                        item_id: params
                            .get("itemId")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        command: params
                            .get("command")
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                        cwd: params
                            .get("cwd")
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                        reason: params
                            .get("reason")
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                        risk_code: params
                            .get("riskCode")
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                        dangerous: params
                            .get("dangerous")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    }
                };
                upsert_pending_interaction(&mut rt.pending_interactions, interaction);
            }
            "item/tool/requestUserInput" => {
                upsert_pending_interaction(
                    &mut rt.pending_interactions,
                    ChatInteraction::UserInput {
                        request_id: id,
                        item_id: params
                            .get("itemId")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        questions: params
                            .get("questions")
                            .cloned()
                            .unwrap_or_else(|| params.clone()),
                    },
                );
            }
            _ => {}
        }
    }
}
