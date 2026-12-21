use super::*;

impl AppState {
    pub(super) fn reduce_chat(&mut self, action: ChatAction) {
        match action {
            ChatAction::SelectThread(thread_id) => {
                self.dispatch(Action::Navigate(NavAction::OpenThread(thread_id)));
            }
            ChatAction::SetComposerDraftText { key, text } => {
                let key = self.resolve_composer_draft_key(&key);
                if key == self.composer_key() && self.composer_edit.text != text {
                    self.composer_edit = TextEdit::new(&text);
                }
                self.composer_drafts.entry(key).or_default().text = text;
            }
            ChatAction::SetComposerDraftModel {
                key,
                provider,
                model,
            } => {
                let key = self.resolve_composer_draft_key(&key);
                let is_landing_draft = Self::is_new_chat_composer_key(&key);
                let (prev_provider, prev_model) = {
                    let existing_draft = self.composer_drafts.get(&key);
                    let thread_fallback = (!is_landing_draft)
                        .then(|| self.threads.iter().find(|t| t.id == key))
                        .flatten();
                    (
                        existing_draft
                            .and_then(|d| d.provider.clone())
                            .or_else(|| thread_fallback.and_then(|t| t.provider.clone())),
                        existing_draft
                            .and_then(|d| d.model.clone())
                            .or_else(|| thread_fallback.and_then(|t| t.model.clone())),
                    )
                };
                let model_changed = prev_provider.as_deref() != Some(provider.as_str())
                    || prev_model.as_deref() != Some(model.as_str());
                let provider_changed = prev_provider
                    .as_deref()
                    .is_some_and(|prev| !prev.eq_ignore_ascii_case(&provider));
                let catalog = &self.provider_catalog;
                let draft = self.composer_drafts.entry(key).or_default();
                draft.provider = Some(provider.clone());
                draft.model = Some(model.clone());
                if model_changed
                    && let Some(eff) = draft.reasoning_effort
                    && (provider_changed
                        || !model_supports_reasoning_effort(
                            catalog,
                            &provider,
                            &model,
                            eff.as_str(),
                        ))
                {
                    draft.reasoning_effort = None;
                }
                if is_landing_draft {
                    self.refresh_creation_preflight();
                }
            }
            ChatAction::SetComposerDraftEffort { key, effort } => {
                let key = self.resolve_composer_draft_key(&key);
                self.composer_drafts
                    .entry(key)
                    .or_default()
                    .reasoning_effort = effort;
            }
            ChatAction::AddComposerAttachment { key, attachment } => {
                let key = self.resolve_composer_draft_key(&key);
                self.composer_drafts
                    .entry(key)
                    .or_default()
                    .attachments
                    .push(attachment);
            }
            ChatAction::RemoveComposerAttachment { key, index } => {
                let key = self.resolve_composer_draft_key(&key);
                let removed = self
                    .composer_drafts
                    .get_mut(&key)
                    .filter(|draft| index < draft.attachments.len())
                    .map(|draft| draft.attachments.remove(index));
                if let Some(removed) = removed
                    && let Some(previews) = self.attachment_previews_by_key.get_mut(&key)
                    && let Some(pos) = previews.iter().position(|m| m.belongs_to(&removed))
                {
                    previews.remove(pos);
                }
            }
            ChatAction::ClearComposerDraft(key) => {
                let key = self.resolve_composer_draft_key(&key);
                self.composer_drafts.remove(&key);
                self.attachment_previews_by_key.remove(&key);
                self.pending_upload_stages_by_key.remove(&key);
                if key == self.composer_key() {
                    self.composer_edit = TextEdit::new("");
                }
            }
            ChatAction::SendMessage {
                thread_id,
                text,
                busy_policy,
                attachments,
                references,
            } => {
                self.submit_chat_message(thread_id, text, busy_policy, attachments, references);
            }
            ChatAction::CancelTurn {
                thread_id,
                include_subagents,
            } => {
                // Stop must also cancel a send waiting for a model or effort change. There is no
                // server turn to interrupt yet, and a later acknowledgement must not send it.
                if let Some(ComposerSubmissionStatus::Sending(id)) = self
                    .thread_runtime_by_id
                    .get(&thread_id)
                    .and_then(|rt| rt.composer_submission.as_ref())
                    .map(|sub| &sub.status)
                    && self.is_pending_turn_setting_change(*id)
                {
                    self.finish_composer_turn(*id, Err("Stopped before sending."));
                    return;
                }
                if let Some(ws_id) = self.workspace_for_thread(&thread_id) {
                    let params = TurnInterruptParams {
                        thread_id,
                        include_subagents: Some(include_subagents),
                    };
                    let _ = self.send_ws_typed(&ws_id, "turn/interrupt", &params, false);
                }
            }
            ChatAction::ClearThreadUsageHardCap(thread_id) => {
                if let Some(ws_id) = self.workspace_for_thread(&thread_id) {
                    let _ = self.send_ws_request(
                        &ws_id,
                        "cowork/session/usageBudget/set",
                        json!({
                            "threadId": thread_id,
                            "stopAtUsd": Value::Null,
                        }),
                        false,
                    );
                }
            }
            ChatAction::HydrateThread(thread_id) => {
                if let Some(ws_id) = self.workspace_for_thread(&thread_id) {
                    self.ensure_workspace_server_started(&ws_id);
                    let after_seq = {
                        let rt = self
                            .thread_runtime_by_id
                            .entry(thread_id.clone())
                            .or_default();
                        rt.hydrating = true;
                        (rt.last_event_seq > 0).then_some(rt.last_event_seq)
                    };
                    let params = ThreadHydrateParams {
                        thread_id: thread_id.clone(),
                        after_seq,
                        include_turns: Some(true),
                    };
                    if let Some(req_id) =
                        self.send_ws_typed(&ws_id, "thread/hydrate", &params, true)
                    {
                        self.pending_hydrate_threads_by_rpc_id
                            .insert(req_id, thread_id.clone());
                    }
                    let cmd_params = CommandListParams {
                        thread_id: thread_id.clone(),
                    };
                    let _ = self.send_ws_typed(&ws_id, "command/list", &cmd_params, true);
                    let already_hydrated = self
                        .thread_runtime_by_id
                        .get(&thread_id)
                        .is_some_and(|rt| rt.hydrated && !rt.transcript_only);
                    if !self.is_workspace_ws_connected(&ws_id) && !already_hydrated {
                        self.request_local_transcript(&thread_id);
                    }
                } else {
                    self.request_local_transcript(&thread_id);
                }
            }
            ChatAction::CreateThread {
                workspace_id,
                title: _,
            } => {
                let cwd = self.workspace_path(&workspace_id);
                let client_thread_id = Some(format!("client-thread-{}", uuid::Uuid::new_v4()));
                let ws = self.workspaces.iter().find(|w| w.id == workspace_id);
                let (provider, model) = self
                    .resolve_submission_model(None, None, ws)
                    .map(|(p, m)| (Some(p), Some(m)))
                    .unwrap_or((None, None));
                let params = ThreadStartParams {
                    cwd,
                    client_thread_id,
                    provider,
                    model,
                };
                let _ = self.send_ws_typed(&workspace_id, "thread/start", &params, false);
            }
            ChatAction::RenameThread { thread_id, title } => {
                let mut changed = false;
                if let Some(t) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    t.title = title.clone();
                    t.title_source = Some(ThreadTitleSource::Manual);
                    changed = !t.draft;
                    self.bump_threads_rev();
                }
                if let Some(ws_id) = self.workspace_for_thread(&thread_id) {
                    let params = SessionTitleSetParams { thread_id, title };
                    let _ = self.send_ws_typed(&ws_id, "cowork/session/title/set", &params, false);
                }
                if changed && !self.scene_mode {
                    self.persist_state();
                }
            }
            ChatAction::SetThreadPinned { thread_id, pinned } => {
                let mut changed = false;
                if let Some(t) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    t.pinned = pinned;
                    changed = !t.draft;
                    self.bump_threads_rev();
                }
                if let Some(ws_id) = self.workspace_for_thread(&thread_id) {
                    let params = ThreadPinnedSetParams { thread_id, pinned };
                    let _ = self.send_ws_typed(&ws_id, "thread/pinned/set", &params, false);
                }
                if changed && !self.scene_mode {
                    self.persist_state();
                }
            }
            ChatAction::SetThreadUnread { thread_id, unread } => {
                if let Some(thread) = self
                    .threads
                    .iter_mut()
                    .find(|thread| thread.id == thread_id)
                {
                    thread.unread = unread;
                }
                if unread && let Some(runtime) = self.thread_runtime_by_id.get_mut(&thread_id) {
                    runtime.unread = true;
                }
                self.bump_threads_rev();
                if let Some(workspace_id) = self.workspace_for_thread(&thread_id) {
                    let _ = self.send_ws_request(
                        &workspace_id,
                        "thread/unread/set",
                        json!({ "threadId": thread_id, "unread": unread }),
                        false,
                    );
                }
                if !self.scene_mode {
                    self.persist_state();
                }
            }
            ChatAction::MoveThreadToProject {
                thread_id,
                project_id,
            } => {
                let mut previous_placement = None;
                if let Some(thread) = self
                    .threads
                    .iter_mut()
                    .find(|thread| thread.id == thread_id)
                {
                    if thread.effective_project_id() != project_id {
                        previous_placement =
                            Some((thread.project_id.clone(), thread.section_id.take()));
                    }
                    thread.project_id = Some(project_id.clone());
                }
                if let Some((previous_project_id, previous_section_id)) = previous_placement {
                    self.bump_threads_rev();
                    if let Some(workspace_id) = self.workspace_for_thread(&thread_id) {
                        // The destination's chat list is fetched only after the server confirms
                        // the move: a list read before then omits the chat and would drop it,
                        // with its unsent draft, from the sidebar.
                        let request_id = self.send_ws_request(
                            &workspace_id,
                            "thread/project/set",
                            json!({ "threadId": thread_id, "projectId": project_id }),
                            false,
                        );
                        self.pending_project_move_by_rpc_id.insert(
                            request_id,
                            PendingThreadProjectMove {
                                thread_id: thread_id.clone(),
                                project_id: project_id.clone(),
                                previous_project_id,
                                previous_section_id,
                            },
                        );
                    }
                    if !self.scene_mode {
                        self.persist_state();
                    }
                }
            }
            ChatAction::SetThreadSection {
                thread_id,
                section_id,
            } => {
                if let Some(thread) = self
                    .threads
                    .iter_mut()
                    .find(|thread| thread.id == thread_id)
                {
                    thread.section_id = section_id.clone();
                }
                self.bump_threads_rev();
                if let Some(workspace_id) = self.workspace_for_thread(&thread_id) {
                    let _ = self.send_ws_request(
                        &workspace_id,
                        "thread/section/set",
                        json!({ "threadId": thread_id, "sectionId": section_id }),
                        false,
                    );
                }
                if !self.scene_mode {
                    self.persist_state();
                }
            }
            ChatAction::CreateThreadSection { thread_id, name } => {
                let Some(thread) = self.threads.iter().find(|thread| thread.id == thread_id) else {
                    return;
                };
                let project_id = thread.effective_project_id().to_string();
                if let Some(existing_id) = self
                    .thread_sections
                    .iter()
                    .find(|section| {
                        section.project_id == project_id
                            && section.name.eq_ignore_ascii_case(name.trim())
                    })
                    .map(|section| section.id.clone())
                {
                    if let Some(thread) = self
                        .threads
                        .iter_mut()
                        .find(|thread| thread.id == thread_id)
                    {
                        thread.section_id = Some(existing_id.clone());
                    }
                    self.bump_threads_rev();
                    if let Some(workspace_id) = self.workspace_for_thread(&thread_id) {
                        let _ = self.send_ws_request(
                            &workspace_id,
                            "thread/section/set",
                            json!({ "threadId": thread_id, "sectionId": existing_id }),
                            false,
                        );
                    }
                    if !self.scene_mode {
                        self.persist_state();
                    }
                } else {
                    let section_id = format!("section-{}", uuid::Uuid::new_v4());
                    let position = self
                        .thread_sections
                        .iter()
                        .filter(|section| section.project_id == project_id)
                        .map(|section| section.position)
                        .max()
                        .unwrap_or(-1)
                        + 1;
                    self.thread_sections.push(ThreadSection {
                        id: section_id.clone(),
                        project_id: project_id.clone(),
                        name: name.clone(),
                        position,
                    });
                    let mut previous_section_id = None;
                    if let Some(thread) = self
                        .threads
                        .iter_mut()
                        .find(|thread| thread.id == thread_id)
                    {
                        previous_section_id = thread.section_id.replace(section_id.clone());
                    }
                    self.bump_threads_rev();
                    if let Some(workspace_id) = self.workspace_for_thread(&thread_id) {
                        let cwd = self.workspace_path(&workspace_id);
                        // `thread/section/set` follows only after the server acknowledges the
                        // section: requests run concurrently there, and assigning a chat to a
                        // section that does not exist yet fails.
                        let request_id = self.send_ws_request(
                            &workspace_id,
                            "thread/section/upsert",
                            json!({
                                "cwd": cwd,
                                "projectId": project_id,
                                "sectionId": section_id,
                                "name": name,
                                "position": position,
                            }),
                            false,
                        );
                        self.pending_section_create_by_rpc_id.insert(
                            request_id,
                            PendingThreadSectionCreate {
                                thread_id: thread_id.clone(),
                                section_id: section_id.clone(),
                                previous_section_id,
                            },
                        );
                    }
                    if !self.scene_mode {
                        self.persist_state();
                    }
                }
            }
            ChatAction::OpenThreadWindow { thread_id } => {
                let can_open = self.threads.iter().any(|thread| {
                    thread.id == thread_id && !thread.draft && thread.is_standard_chat()
                });
                if can_open {
                    self.send_window(WindowCommand::OpenThreadWindow { thread_id });
                }
            }
            ChatAction::ArchiveThread(thread_id) => {
                let mut changed = false;
                let now = self.wall_clock_ms();
                let mut archived_entry: Option<ArchivedThreadSummary> = None;
                if let Some(t) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    t.archived = true;
                    t.archived_at = Some(now);
                    changed = !t.draft;
                    if !t.draft {
                        archived_entry = Some(ArchivedThreadSummary {
                            id: t.id.clone(),
                            workspace_id: t.workspace_id.clone(),
                            project_id: t.project_id.clone(),
                            title: t.title.clone(),
                            archived_at: now,
                        });
                    }
                    self.bump_threads_rev();
                }
                if let Some(entry) = archived_entry {
                    self.archived_threads.retain(|t| t.id != entry.id);
                    self.archived_threads.insert(0, entry);
                }
                if let Some(ws_id) = self.workspace_for_thread(&thread_id) {
                    let params = ThreadArchivedSetParams {
                        thread_id,
                        archived: true,
                    };
                    let _ = self.send_ws_typed(&ws_id, "thread/archived/set", &params, false);
                }
                if changed && !self.scene_mode {
                    self.persist_state();
                }
            }
            ChatAction::RestoreThread(thread_id) => {
                let mut changed = false;
                if let Some(t) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    t.archived = false;
                    t.archived_at = None;
                    changed = !t.draft;
                    self.bump_threads_rev();
                }
                self.archived_threads.retain(|t| t.id != thread_id);
                if let Some(ws_id) = self.workspace_for_thread(&thread_id) {
                    let params = ThreadArchivedSetParams {
                        thread_id,
                        archived: false,
                    };
                    let _ = self.send_ws_typed(&ws_id, "thread/archived/set", &params, false);
                }
                if changed && !self.scene_mode {
                    self.persist_state();
                }
            }
            ChatAction::DeleteThread(thread_id) => {
                let is_draft = self
                    .threads
                    .iter()
                    .find(|t| t.id == thread_id)
                    .is_some_and(|t| t.draft);
                if let Some(ws_id) = self.workspace_for_thread(&thread_id) {
                    if is_draft {
                        self.reconcile_deleted_thread(&ws_id, &thread_id);
                    } else {
                        let cwd = self.workspace_path(&ws_id);
                        // The user asked for this delete: it is unconditional.
                        let params = SessionDeleteParams {
                            cwd,
                            target_session_id: thread_id.clone(),
                            if_archived_at: None,
                        };
                        if let Some(req_id) =
                            self.send_ws_typed(&ws_id, "cowork/session/delete", &params, false)
                        {
                            self.pending_delete_threads_by_rpc_id
                                .insert(req_id, thread_id);
                        }
                    }
                }
            }
            ChatAction::ForkThread { thread_id, .. } => {
                if let Some(ws_id) = self.workspace_for_thread(&thread_id) {
                    let params = ThreadForkParams {
                        thread_id,
                        environment: None,
                        title: None,
                        prompt: None,
                        model: None,
                        thinking: None,
                    };
                    let _ = self.send_ws_typed(&ws_id, "thread/fork", &params, false);
                }
            }
            ChatAction::SetThreadModel {
                thread_id,
                provider,
                model,
                rollback,
            } => {
                let previous = self.threads.iter().find(|t| t.id == thread_id).map(|t| {
                    (
                        t.provider.clone(),
                        t.model.clone(),
                        t.reasoning_effort.clone(),
                    )
                });
                let changed =
                    self.apply_thread_model_update(&thread_id, Some(&provider), Some(&model));
                let optimistic_thread_reasoning_effort = self
                    .threads
                    .iter()
                    .find(|t| t.id == thread_id)
                    .and_then(|t| t.reasoning_effort.clone());
                let optimistic_composer_reasoning_effort = rollback
                    .as_ref()
                    .and_then(|snapshot| self.composer_drafts.get(&snapshot.key))
                    .and_then(|draft| draft.reasoning_effort);
                if let Some(ws_id) = self.workspace_for_thread(&thread_id) {
                    let params = SessionModelSetParams {
                        thread_id: thread_id.clone(),
                        provider: Some(provider.clone()),
                        model: model.clone(),
                    };
                    if let Some(rpc_id) =
                        self.send_ws_typed(&ws_id, "cowork/session/model/set", &params, false)
                        && let Some((previous_provider, previous_model, previous_reasoning_effort)) =
                            previous
                    {
                        self.pending_model_set_by_rpc_id.insert(
                            rpc_id,
                            PendingThreadModelRollback {
                                thread_id,
                                previous_thread_provider: previous_provider,
                                previous_thread_model: previous_model,
                                previous_thread_reasoning_effort: previous_reasoning_effort,
                                requested_provider: provider,
                                requested_model: model,
                                optimistic_thread_reasoning_effort,
                                optimistic_composer_reasoning_effort,
                                composer: rollback,
                            },
                        );
                    }
                }
                if changed && !self.scene_mode {
                    self.persist_state();
                }
            }
            ChatAction::SetThreadReasoningEffort {
                thread_id,
                provider,
                effort,
            } => {
                let mut changed = false;
                let mut previous_effort = None;
                if let Some(t) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    previous_effort = t.reasoning_effort.clone();
                    t.reasoning_effort = Some(effort.as_str().to_string());
                    changed = !t.draft;
                    self.bump_threads_rev();
                }
                if let Some(ws_id) = self.workspace_for_thread(&thread_id) {
                    let config = build_reasoning_effort_config_patch(&provider, effort.as_str());
                    let params = SessionConfigSetParams {
                        thread_id: thread_id.clone(),
                        config,
                    };
                    if let Some(rpc_id) =
                        self.send_ws_typed(&ws_id, "cowork/session/config/set", &params, false)
                    {
                        self.pending_reasoning_effort_config_by_rpc_id.insert(
                            rpc_id,
                            (
                                thread_id.clone(),
                                previous_effort,
                                effort.as_str().to_string(),
                            ),
                        );
                    }
                }
                if changed && !self.scene_mode {
                    self.persist_state();
                }
            }
            ChatAction::ResolveServerRequest {
                workspace_id,
                thread_id,
                id,
                response,
            } => {
                if let Ok(result) = serde_json::to_value(response) {
                    self.send_interaction_server_response(workspace_id, &thread_id, id, result);
                }
            }
            ChatAction::SubmitUserInput {
                workspace_id,
                thread_id,
                id,
                answers,
            } => {
                let result = json!({ "answers": answers });
                self.send_interaction_server_response(workspace_id, &thread_id, id, result);
            }
            ChatAction::OpenAgentViewer { agent_id, title }
            | ChatAction::OpenAgentThread { agent_id, title } => {
                let normalized_agent_id = agent_id.trim().to_string();
                if normalized_agent_id.is_empty() {
                    return;
                }
                let thread_id = self
                    .nav
                    .current()
                    .active_thread_id
                    .clone()
                    .unwrap_or_default();
                let resolved_title = title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| normalized_agent_id.clone());
                self.agent_viewer = Some(AgentViewerState {
                    thread_id: thread_id.clone(),
                    agent_id: normalized_agent_id.clone(),
                    title: resolved_title,
                });
                let ws_id = self
                    .workspace_for_thread(&thread_id)
                    .or_else(|| self.active_workspace_id.clone());
                if let Some(ws_id) = ws_id {
                    let (needs_hydrate, is_hydrating) = self
                        .thread_runtime_by_id
                        .get(&normalized_agent_id)
                        .map(|rt| (!rt.hydrated || rt.transcript_only, rt.hydrating))
                        .unwrap_or((true, false));
                    if needs_hydrate && !is_hydrating {
                        self.dispatch(Action::Chat(ChatAction::HydrateThread(normalized_agent_id)));
                    } else if !needs_hydrate
                        && self.is_workspace_ws_connected(&ws_id)
                        && !self.is_thread_subscribed(&ws_id, &normalized_agent_id)
                    {
                        self.resume_thread_on_ws(&ws_id, &normalized_agent_id);
                    }
                }
            }
            ChatAction::CloseAgentViewer => {
                self.agent_viewer = None;
            }
            ChatAction::RetryTranscriptDelivery { thread_id } => {
                self.dispatch(Action::Chat(ChatAction::HydrateThread(thread_id)));
            }
            ChatAction::RetryComposerSubmission(thread_id) => {
                let Some(workspace_id) = self.workspace_for_thread(&thread_id) else {
                    return;
                };
                let is_draft = self
                    .threads
                    .iter()
                    .find(|t| t.id == thread_id)
                    .is_some_and(|t| t.draft);
                let submission = {
                    let Some(rt) = self.thread_runtime_by_id.get_mut(&thread_id) else {
                        return;
                    };
                    if rt.streaming
                        || rt.usage_hard_cap_reached
                        || rt.source_task.is_some()
                        || rt.read_only_notice.is_some()
                    {
                        return;
                    }
                    rt.composer_submission
                        .take_if(|sub| matches!(sub.status, ComposerSubmissionStatus::Failed(_)))
                };
                if let Some(submission) = submission {
                    if is_draft {
                        let queue = self
                            .pending_thread_messages
                            .entry(thread_id.clone())
                            .or_default();
                        let already_queued = queue.front().is_some_and(|front| {
                            front.client_message_id.is_some()
                                && front.client_message_id == submission.message.client_message_id
                        });
                        if !already_queued {
                            queue.push_front(submission.message);
                        }
                        self.start_draft_thread_creation(&workspace_id, &thread_id);
                    } else {
                        self.send_composer_turn(&workspace_id, &thread_id, submission.message);
                    }
                }
            }
            ChatAction::DismissComposerFailure(thread_id) => {
                let dismissed = if let Some(rt) = self.thread_runtime_by_id.get_mut(&thread_id) {
                    rt.composer_submission
                        .take_if(|sub| matches!(sub.status, ComposerSubmissionStatus::Failed(_)))
                        .is_some()
                } else {
                    false
                };
                if dismissed
                    && self
                        .threads
                        .iter()
                        .find(|t| t.id == thread_id)
                        .is_some_and(|t| t.draft)
                    && !self
                        .pending_draft_threads_by_rpc_id
                        .values()
                        .any(|d| d == &thread_id)
                {
                    self.pending_thread_messages.remove(&thread_id);
                }
            }
            ChatAction::DismissTranscriptDeliveryFailure { thread_id } => {
                if let Some(rt) = self.thread_runtime_by_id.get_mut(&thread_id) {
                    rt.transcript_delivery_failure = None;
                }
            }
            ChatAction::RetryFailedTurn { thread_id } => {
                if self.thread_runtime_by_id.get(&thread_id).is_some_and(|rt| {
                    rt.streaming
                        || rt.active_turn_id.is_some()
                        || rt.sending_composer_message()
                        || rt.read_only_notice.is_some()
                        || rt.source_task.is_some()
                        || rt.transcript_only
                        || rt.hydrating
                        || rt.usage_hard_cap_reached
                }) {
                    return;
                }
                if let Some(pending) = self.shift_pending_thread_message(&thread_id) {
                    if let Some(ws_id) = self.workspace_for_thread(&thread_id) {
                        let input = build_turn_input(&pending.text, &pending.attachments);
                        let references = (!pending.references.is_empty()).then(|| {
                            pending
                                .references
                                .iter()
                                .filter_map(|r| serde_json::to_value(r).ok())
                                .collect()
                        });
                        let params = TurnStartParams {
                            thread_id,
                            client_message_id: pending.client_message_id,
                            input,
                            references,
                            retry: None,
                            tools: None,
                        };
                        let _ = self.send_ws_typed(&ws_id, "turn/start", &params, false);
                    }
                } else if let Some(ws_id) = self.workspace_for_thread(&thread_id) {
                    let supports_retry_lineage = self
                        .workspace_runtime_by_id
                        .get(&ws_id)
                        .and_then(|w| w.capabilities.as_ref())
                        .and_then(|c| c.get("toolRetryLineage"))
                        .and_then(Value::as_bool)
                        != Some(false);
                    let retry_plan = self.thread_runtime_by_id.get(&thread_id).and_then(|rt| {
                        let last_user_idx = rt.feed.iter().rposition(|item| {
                            matches!(
                                item,
                                FeedItem::Message {
                                    role: FeedMessageRole::User,
                                    content,
                                    ..
                                } if content.trim() != HIDDEN_RETRY_TURN_PROMPT
                            )
                        });
                        let tail_start = last_user_idx.map(|i| i + 1).unwrap_or(0);
                        let tail = &rt.feed[tail_start..];
                        let tail_tool_ids: std::collections::HashSet<&str> = tail
                            .iter()
                            .filter_map(|item| match item {
                                FeedItem::Tool { id, .. } => Some(id.as_str()),
                                _ => None,
                            })
                            .collect();
                        let failed_tool_ids: Vec<String> = tail
                            .iter()
                            .filter_map(|item| match item {
                                FeedItem::Tool {
                                    id,
                                    status: ToolRunStatus::Failed,
                                    ..
                                } if !cowork_protocol::code_mode::code_mode_parent_item_id(id)
                                    .is_some_and(|parent| tail_tool_ids.contains(parent)) =>
                                {
                                    Some(id.clone())
                                }
                                _ => None,
                            })
                            .collect();
                        if supports_retry_lineage && !failed_tool_ids.is_empty() {
                            return Some((
                                TurnInput::Text(HIDDEN_RETRY_TURN_PROMPT.to_string()),
                                None,
                                Some(TurnRetrySpec {
                                    tool_item_ids: failed_tool_ids,
                                }),
                            ));
                        }
                        let user_idx = last_user_idx?;
                        if let FeedItem::Message {
                            content,
                            attachments,
                            references,
                            ..
                        } = &rt.feed[user_idx]
                        {
                            if content.trim().is_empty() && attachments.is_empty() {
                                return None;
                            }
                            let refs = (!references.is_empty()).then(|| {
                                references
                                    .iter()
                                    .filter_map(|r| serde_json::to_value(r).ok())
                                    .collect()
                            });
                            return Some((build_turn_input(content, attachments), refs, None));
                        }
                        None
                    });
                    if let Some((input, references, retry)) = retry_plan {
                        let cid = format!("retry-{}", uuid::Uuid::new_v4());
                        let params = TurnStartParams {
                            thread_id,
                            client_message_id: Some(cid),
                            input,
                            references,
                            retry,
                            tools: None,
                        };
                        let _ = self.send_ws_typed(&ws_id, "turn/start", &params, false);
                    }
                }
            }
            ChatAction::StartLmStudioAndRetry {
                workspace_id,
                thread_id,
            } => {
                let cwd = self.workspace_path(&workspace_id);
                let base_url = self
                    .lmstudio_start_modal
                    .as_ref()
                    .and_then(|m| m.base_url.clone());
                if let Some(ref mut modal) = self.lmstudio_start_modal {
                    modal.starting = true;
                    modal.error = None;
                    modal.thread_id = Some(thread_id);
                }
                let params = ProviderLmStudioLocalStartParams {
                    cwd,
                    base_url,
                    timeout_ms: None,
                };
                self.pending_lmstudio_start_rpc = self
                    .send_ws_typed(
                        &workspace_id,
                        "cowork/provider/lmstudio/local/start",
                        &params,
                        false,
                    )
                    .map(|req_id| (req_id, workspace_id));
            }
            ChatAction::OpenCanvasDocument { workspace_id, path } => {
                self.open_canvas_document(workspace_id, path);
            }
            ChatAction::ReloadCanvasDocument => {
                self.reload_canvas_document();
            }
            ChatAction::UpdateCanvasDraft {
                document_id,
                generation,
                content,
            } => {
                if let Some(ref mut doc) = self.canvas_document
                    && doc.document_id == document_id
                    && doc.generation == generation
                    && !doc.truncated
                    && doc.draft_content != content
                {
                    doc.draft_content = content;
                    doc.edit_revision += 1;
                    if doc.dirty() {
                        if doc.dirty_since_secs.is_none() {
                            doc.dirty_since_secs = Some(self.now_secs);
                        }
                    } else {
                        doc.dirty_since_secs = None;
                    }
                    if matches!(doc.status, CanvasDocumentStatus::SaveError { .. }) {
                        doc.status = CanvasDocumentStatus::Ready;
                    }
                    self.canvas_discard_confirm = None;
                }
            }
            ChatAction::SaveCanvasDocument => {
                self.request_canvas_save();
            }
            ChatAction::SaveCanvasDocumentAs { path } => {
                self.request_canvas_save_as(path, None, None);
            }
            ChatAction::CloseCanvasDocument => {
                self.close_canvas_document();
            }
            ChatAction::ConfirmDiscardCanvasTransition => {
                if let Some(transition) = self
                    .canvas_discard_confirm
                    .take()
                    .or_else(|| self.pending_canvas_transition.take())
                {
                    self.complete_canvas_transition(transition);
                }
            }
            ChatAction::CancelCanvasTransition => {
                self.canvas_discard_confirm = None;
                self.pending_canvas_transition = None;
            }
            ChatAction::SubmitCanvasEditRequest {
                thread_id,
                request,
                text,
                busy_policy,
                references,
            } => {
                self.submit_canvas_edit_request(PendingCanvasPrompt {
                    document_id: String::new(),
                    generation: 0,
                    required_edit_revision: 0,
                    thread_id,
                    request,
                    text,
                    busy_policy,
                    references,
                });
            }
            ChatAction::SendCanvasEditPrompt { prompt } => {
                if !prompt.trim().is_empty() {
                    let tid = self.nav.current().active_thread_id.clone();
                    self.submit_chat_message(
                        tid,
                        prompt,
                        ThreadBusyPolicy::Steer,
                        Vec::new(),
                        Vec::new(),
                    );
                }
            }
        }
    }

    fn submit_chat_message(
        &mut self,
        thread_id: Option<String>,
        text: String,
        busy_policy: ThreadBusyPolicy,
        attachments: Vec<TurnAttachmentInputPart>,
        references: Vec<TurnReference>,
    ) {
        let draft_key = thread_id
            .clone()
            .unwrap_or_else(|| self.landing_composer_key());
        if self
            .pending_upload_stages_by_key
            .get(&draft_key)
            .copied()
            .unwrap_or(0)
            > 0
        {
            self.report_composer_attachment_error(
                &draft_key,
                "Large attachment is still copying into workspace uploads. Try sending again in a moment."
                    .to_string(),
            );
            return;
        }
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() && attachments.is_empty() {
            return;
        }
        let client_message_id = uuid::Uuid::new_v4().to_string();
        let timestamp_ms = self.wall_clock_ms();

        match thread_id {
            Some(tid) => {
                if let Some(ws_id) = self.workspace_for_thread(&tid) {
                    self.ensure_workspace_server_started(&ws_id);
                }
                if self
                    .thread_runtime_by_id
                    .get(&tid)
                    .is_some_and(ThreadRuntime::sending_composer_message)
                {
                    return;
                }
                let is_draft = self
                    .threads
                    .iter()
                    .find(|t| t.id == tid)
                    .is_some_and(|t| t.draft);
                let (streaming, pending_turn_count, active_turn_id) = self
                    .thread_runtime_by_id
                    .get(&tid)
                    .map(|rt| {
                        (
                            rt.streaming,
                            rt.pending_turn_count,
                            rt.active_turn_id.clone(),
                        )
                    })
                    .unwrap_or((false, 0, None));

                if is_draft {
                    self.queue_pending_thread_message(
                        &tid,
                        PendingThreadMessage {
                            text: trimmed.clone(),
                            attachments: attachments.clone(),
                            references: references.clone(),
                            client_message_id: Some(client_message_id.clone()),
                            draft_submission: None,
                        },
                        false,
                    );
                    let creation_in_flight = self
                        .pending_draft_threads_by_rpc_id
                        .values()
                        .any(|d| d == &tid);
                    if creation_in_flight {
                        let rt = self.thread_runtime_by_id.entry(tid.clone()).or_default();
                        rt.pending_turn_count += 1;
                        rt.push_feed_item(FeedItem::Message {
                            id: format!("optimistic-{client_message_id}"),
                            role: FeedMessageRole::User,
                            content: trimmed,
                            client_message_id: Some(client_message_id),
                            attachments,
                            references,
                            citations: Vec::new(),
                            streaming: false,
                            timestamp_ms,
                        });
                    } else if let Some(ws_id) = self.workspace_for_thread(&tid) {
                        self.start_draft_thread_creation(&ws_id, &tid);
                    }
                    if let Some(draft) = self.composer_drafts.get_mut(&tid) {
                        draft.text.clear();
                        draft.attachments.clear();
                        draft.references.clear();
                    }
                    self.attachment_previews_by_key.remove(&tid);
                    if self.composer_key() == tid {
                        self.composer_edit = TextEdit::new("");
                    }
                    return;
                }

                if (streaming || pending_turn_count > 0) && busy_policy == ThreadBusyPolicy::Queue {
                    self.queue_pending_thread_message(
                        &tid,
                        PendingThreadMessage {
                            text: trimmed.clone(),
                            attachments,
                            references,
                            client_message_id: Some(client_message_id),
                            draft_submission: None,
                        },
                        false,
                    );
                    let rt = self.thread_runtime_by_id.entry(tid.clone()).or_default();
                    rt.pending_turn_count += 1;
                    rt.bump_error_items();
                    if let Some(draft) = self.composer_drafts.get_mut(&tid) {
                        draft.text.clear();
                        draft.attachments.clear();
                        draft.references.clear();
                    }
                    self.attachment_previews_by_key.remove(&tid);
                    if self.composer_key() == tid {
                        self.composer_edit = TextEdit::new("");
                    }
                    return;
                }

                if streaming
                    && busy_policy == ThreadBusyPolicy::Steer
                    && let Some(ws_id) = self.workspace_for_thread(&tid)
                {
                    let pending_msg = PendingThreadMessage {
                        text: trimmed.clone(),
                        attachments: attachments.clone(),
                        references: references.clone(),
                        client_message_id: Some(client_message_id.clone()),
                        draft_submission: None,
                    };
                    let input = build_turn_input(&trimmed, &attachments);
                    let params = TurnSteerParams {
                        thread_id: tid.clone(),
                        turn_id: active_turn_id,
                        client_message_id: Some(client_message_id.clone()),
                        input,
                        references: (!references.is_empty()).then(|| {
                            references
                                .iter()
                                .filter_map(|r| serde_json::to_value(r).ok())
                                .collect()
                        }),
                    };
                    if let Some(request_id) =
                        self.send_ws_typed(&ws_id, "turn/steer", &params, false)
                    {
                        let rt = self.thread_runtime_by_id.entry(tid.clone()).or_default();
                        rt.pending_steer = Some(PendingSteerState {
                            text: trimmed,
                            client_message_id,
                        });
                        // An earlier accepted steer stays retained until it is consumed or
                        // rejected: the composer is cleared and no feed item holds it.
                        rt.claim_composer_submission(
                            ComposerSubmissionState {
                                message: pending_msg,
                                status: ComposerSubmissionStatus::Sending(request_id),
                                merged_from: Vec::new(),
                            },
                            false,
                        );
                        if let Some(draft) = self.composer_drafts.get_mut(&tid) {
                            draft.text.clear();
                            draft.attachments.clear();
                            draft.references.clear();
                        }
                        self.attachment_previews_by_key.remove(&tid);
                        if self.composer_key() == tid {
                            self.composer_edit = TextEdit::new("");
                        }
                    }
                    return;
                }

                let Some(ws_id) = self.workspace_for_thread(&tid) else {
                    return;
                };
                self.send_composer_turn(
                    &ws_id,
                    &tid,
                    PendingThreadMessage {
                        text: trimmed,
                        client_message_id: Some(client_message_id),
                        attachments,
                        references,
                        draft_submission: None,
                    },
                );
                if let Some(draft) = self.composer_drafts.get_mut(&tid) {
                    draft.text.clear();
                    draft.attachments.clear();
                    draft.references.clear();
                    draft.submission_error = None;
                }
                self.attachment_previews_by_key.remove(&tid);
                if self.composer_key() == tid {
                    self.composer_edit = TextEdit::new("");
                }
            }
            None => {
                let target_ws = self.resolve_landing_target_workspace();
                let (chosen_provider, chosen_model) = match self.resolve_submission_model(
                    None,
                    self.composer_drafts.get(&draft_key),
                    target_ws,
                ) {
                    Some((provider, model)) => (Some(provider), Some(model)),
                    None if !self.provider_catalog.is_empty() => {
                        let message = "No configured provider or model is available. Connect a provider in Settings before sending.".to_string();
                        let draft = self.composer_drafts.entry(draft_key.clone()).or_default();
                        draft.submission_error = Some(message.clone());
                        let toast_ts = self.wall_clock_secs();
                        self.toasts.retain(|t| t.key != "no-configured-model");
                        self.toasts.push(NotificationRecord {
                            key: "no-configured-model".to_string(),
                            title: "Select or connect a model".to_string(),
                            description: Some(message),
                            tone: NotificationTone::Warning,
                            created_at_secs: toast_ts,
                            link: None,
                        });
                        return;
                    }
                    None => (None, None),
                };
                let ws_id =
                    if self.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL) {
                        let id = self.ensure_or_create_quick_chat_workspace();
                        self.landing_workspace_id = Some(id.clone());
                        id
                    } else {
                        match self
                            .landing_workspace_id
                            .clone()
                            .filter(|id| self.workspaces.iter().any(|w| &w.id == id && !w.archived))
                            .or_else(|| {
                                self.active_workspace_id.clone().filter(|id| {
                                    self.workspaces.iter().any(|w| &w.id == id && !w.archived)
                                })
                            })
                            .or_else(|| self.resolve_management_workspace_id().map(str::to_string))
                        {
                            Some(id) => id,
                            None => {
                                let id = self.ensure_or_create_quick_chat_workspace();
                                self.landing_workspace_id = Some(id.clone());
                                id
                            }
                        }
                    };
                let draft_thread_id = format!("__draft-{}", uuid::Uuid::new_v4());
                let title = derive_thread_title(&trimmed);
                let draft_reasoning_effort = self
                    .composer_drafts
                    .get(&draft_key)
                    .and_then(|d| d.reasoning_effort);
                let draft_thread = ThreadRecord {
                    id: draft_thread_id.clone(),
                    workspace_id: ws_id.clone(),
                    title,
                    title_source: Some(ThreadTitleSource::Heuristic),
                    draft: true,
                    provider: chosen_provider.clone(),
                    model: chosen_model.clone(),
                    reasoning_effort: draft_reasoning_effort.map(|e| e.as_str().to_string()),
                    created_at: timestamp_ms,
                    updated_at: timestamp_ms,
                    ..ThreadRecord::default()
                };
                self.threads.insert(0, draft_thread);
                self.bump_threads_rev();
                self.queue_pending_thread_message(
                    &draft_thread_id,
                    PendingThreadMessage {
                        text: trimmed,
                        attachments,
                        references,
                        client_message_id: Some(client_message_id),
                        draft_submission: None,
                    },
                    false,
                );
                if let Some(draft) = self.composer_drafts.get_mut(&draft_key) {
                    draft.text.clear();
                    draft.attachments.clear();
                    draft.references.clear();
                    draft.submission_error = None;
                }
                self.attachment_previews_by_key.remove(&draft_key);
                self.composer_edit = TextEdit::new("");
                self.nav.update(NavigationPatch {
                    view: Some(ViewId::Chat),
                    active_thread_id: Some(Some(draft_thread_id.clone())),
                    ..Default::default()
                });
                self.start_draft_thread_creation(&ws_id, &draft_thread_id);
            }
        }
    }

    pub(super) fn resolve_landing_target_workspace(&self) -> Option<&WorkspaceRecord> {
        if self.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL) {
            return None;
        }
        let id = self
            .landing_workspace_id
            .as_deref()
            .or(self.active_workspace_id.as_deref())
            .or_else(|| self.resolve_management_workspace_id());
        id.and_then(|target| {
            self.workspaces
                .iter()
                .find(|w| w.id == target && !w.archived)
        })
        .or_else(|| self.resolve_workspace_display_targets().into_iter().next())
    }

    fn is_workspace_preflight_ready(&self, workspace_id: &str) -> bool {
        self.is_workspace_ws_connected(workspace_id)
            || self
                .workspace_runtime_by_id
                .get(workspace_id)
                .is_some_and(|rt| rt.capabilities.is_some())
    }

    fn resolve_creation_preflight_request(&self) -> Option<(String, CreationPreflightParams)> {
        let cur = self.nav.current();
        let landing_key = self.landing_composer_key();
        if cur.view == ViewId::Task && cur.active_task_id.is_none() {
            let ws = self
                .active_workspace()
                .or_else(|| self.resolve_landing_target_workspace())?;
            let draft = self.composer_drafts.get(&landing_key);
            let resolved = self.resolve_submission_model(None, draft, Some(ws));
            return Some((
                ws.id.clone(),
                CreationPreflightParams {
                    kind: "task".to_string(),
                    cwd: Some(ws.path.clone()),
                    provider: resolved.as_ref().map(|(p, _)| p.clone()),
                    model: resolved.as_ref().map(|(_, m)| m.clone()),
                },
            ));
        }

        let draft = self.composer_drafts.get(&landing_key);
        if self.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL) {
            let transport_ws = self
                .resolve_management_workspace_id()
                .and_then(|id| self.workspaces.iter().find(|w| w.id == id && !w.archived))
                .filter(|w| self.is_workspace_preflight_ready(&w.id))
                .or_else(|| {
                    self.workspaces
                        .iter()
                        .find(|w| !w.archived && self.is_workspace_preflight_ready(&w.id))
                })?;
            let resolved = self.resolve_submission_model(None, draft, Some(transport_ws));
            return Some((
                transport_ws.id.clone(),
                CreationPreflightParams {
                    kind: "chat".to_string(),
                    cwd: None,
                    provider: resolved.as_ref().map(|(p, _)| p.clone()),
                    model: resolved.as_ref().map(|(_, m)| m.clone()),
                },
            ));
        }

        let ws = self.resolve_landing_target_workspace()?;
        let resolved = self.resolve_submission_model(None, draft, Some(ws));
        Some((
            ws.id.clone(),
            CreationPreflightParams {
                kind: "chat".to_string(),
                cwd: Some(ws.path.clone()),
                provider: resolved.as_ref().map(|(p, _)| p.clone()),
                model: resolved.as_ref().map(|(_, m)| m.clone()),
            },
        ))
    }

    pub(super) fn refresh_creation_preflight(&mut self) {
        if self.scene_mode {
            return;
        }
        let Some((ws_id, params)) = self.resolve_creation_preflight_request() else {
            return;
        };
        if !self.is_workspace_preflight_ready(&ws_id) {
            return;
        }
        self.latest_creation_preflight_rpc_id =
            self.send_ws_typed(&ws_id, "cowork/creation/preflight", &params, true);
    }

    pub(super) fn refresh_creation_preflight_if_creation_route(&mut self) {
        let cur = self.nav.current();
        if (cur.view == ViewId::Chat && cur.active_thread_id.is_none())
            || (cur.view == ViewId::Task && cur.active_task_id.is_none())
        {
            self.refresh_creation_preflight();
        }
    }

    /// Returns whether `provider` is enabled for model selection in `ws`, honoring the
    /// workspace's `lmStudioEnabled` preference for `"lmstudio"` even when a local LM Studio
    /// server is reachable.
    pub fn is_provider_enabled_for_workspace(
        provider: &ProviderSummary,
        ws: Option<&WorkspaceRecord>,
    ) -> bool {
        if !provider.configured {
            return false;
        }
        if provider.id.eq_ignore_ascii_case("lmstudio") {
            let lm_enabled = ws
                .and_then(|w| w.defaults.get("lmStudioEnabled"))
                .and_then(Value::as_bool)
                .unwrap_or(provider.configured);
            if !lm_enabled {
                return false;
            }
        }
        true
    }

    /// Resolves the workspace record whose provider enablement settings (`lmStudioEnabled`, etc.)
    /// govern model selection, falling back to the grouped Chats or active management workspace
    /// when `ws` is `None` (e.g., on the one-off quick-chat landing screen).
    pub fn resolve_provider_settings_workspace<'a>(
        &'a self,
        ws: Option<&'a WorkspaceRecord>,
    ) -> Option<&'a WorkspaceRecord> {
        if let Some(record) = ws {
            return Some(record);
        }
        if self.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL)
            && let Some(chat_ws) = self
                .workspaces
                .iter()
                .find(|w| !w.archived && w.one_off_chat)
        {
            return Some(chat_ws);
        }
        self.resolve_management_workspace_id()
            .and_then(|id| self.workspaces.iter().find(|w| w.id == id && !w.archived))
    }

    fn is_lmstudio_allowed_for_workspace(&self, ws: Option<&WorkspaceRecord>) -> bool {
        if let Some(lm_enabled) = ws
            .and_then(|w| w.defaults.get("lmStudioEnabled"))
            .and_then(Value::as_bool)
        {
            return lm_enabled;
        }
        self.provider_catalog
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case("lmstudio"))
            .is_none_or(|p| p.configured)
    }

    /// Resolves `(provider, model)` from draft, thread, workspace, or provider catalog defaults.
    /// Shared by submission flows, `CreateThread`, and `views::chat::composer::resolve_composer_model`.
    pub fn resolve_submission_model(
        &self,
        thread: Option<&ThreadRecord>,
        draft: Option<&ComposerDraft>,
        ws: Option<&WorkspaceRecord>,
    ) -> Option<(String, String)> {
        let settings_ws = self.resolve_provider_settings_workspace(ws);
        let lmstudio_allowed = self.is_lmstudio_allowed_for_workspace(settings_ws);
        let allow_provider = |pid: &str, from_existing_thread: bool| {
            if from_existing_thread {
                return true;
            }
            if pid.eq_ignore_ascii_case("lmstudio") && !lmstudio_allowed {
                return false;
            }
            // A stored draft or workspace default naming a provider the catalog reports as
            // unusable (disconnected, credentials removed) must not win: it would aim the
            // creation preflight at a provider that cannot start a chat, so fall through to the
            // catalog-backed fallback below. A provider the catalog does not list at all (or a
            // catalog that has not loaded yet) is left alone, so an explicit pick still stands.
            match self.provider_catalog.iter().find(|p| p.id == pid) {
                None => true,
                Some(provider) => Self::is_provider_enabled_for_workspace(provider, settings_ws),
            }
        };

        let draft_disallowed = draft
            .and_then(|d| d.provider.as_deref())
            .map(str::trim)
            .is_some_and(|p| !p.is_empty() && !allow_provider(p, false));
        let thread_disallowed = thread.is_some_and(|t| {
            t.provider
                .as_deref()
                .map(str::trim)
                .is_some_and(|p| !p.is_empty() && !allow_provider(p, !t.draft))
        });
        let ws_disallowed = ws
            .and_then(|w| w.default_provider.as_deref())
            .map(str::trim)
            .is_some_and(|p| !p.is_empty() && !allow_provider(p, false));

        let preferred_provider = draft
            .filter(|_| !draft_disallowed)
            .and_then(|d| d.provider.as_deref())
            .or_else(|| {
                thread
                    .filter(|_| !thread_disallowed)
                    .and_then(|t| t.provider.as_deref())
            })
            .or_else(|| {
                ws.filter(|_| !ws_disallowed)
                    .and_then(|w| w.default_provider.as_deref())
            })
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let preferred_model = draft
            .filter(|_| !draft_disallowed)
            .and_then(|d| d.model.as_deref())
            .or_else(|| {
                thread
                    .filter(|_| !thread_disallowed)
                    .and_then(|t| t.model.as_deref())
            })
            .or_else(|| {
                ws.filter(|_| !ws_disallowed)
                    .and_then(|w| w.default_model.as_deref())
            })
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if let (Some(pid), Some(mid)) = (preferred_provider, preferred_model) {
            return Some((pid.to_string(), mid.to_string()));
        }

        // Fallbacks skip models the picker hides (an explicitly selected one is kept above).
        let user_hidden = self.desktop_settings.lmstudio_hidden_models.as_slice();

        if let Some(pid) = preferred_provider
            && let Some(prov) = self.provider_catalog.iter().find(|p| p.id == pid)
        {
            let fallback_mid = self
                .default_model_by_provider
                .get(pid)
                .map(String::as_str)
                .filter(|mid| !is_model_hidden_from_picker(pid, mid, user_hidden))
                .or_else(|| {
                    prov.models
                        .iter()
                        .find(|m| {
                            m.enabled && !is_model_hidden_from_picker(&prov.id, &m.id, user_hidden)
                        })
                        .map(|m| m.id.as_str())
                });
            if let Some(mid) = fallback_mid {
                return Some((pid.to_string(), mid.to_string()));
            }
        }

        for provider in self
            .provider_catalog
            .iter()
            .filter(|p| Self::is_provider_enabled_for_workspace(p, settings_ws))
        {
            if let Some(mid) = self.default_model_by_provider.get(&provider.id)
                && provider.models.iter().any(|m| {
                    m.id == *mid
                        && m.enabled
                        && !is_model_hidden_from_picker(&provider.id, &m.id, user_hidden)
                })
            {
                return Some((provider.id.clone(), mid.clone()));
            }
            if let Some(m) = provider.models.iter().find(|m| {
                m.enabled && !is_model_hidden_from_picker(&provider.id, &m.id, user_hidden)
            }) {
                return Some((provider.id.clone(), m.id.clone()));
            }
        }

        None
    }

    pub(super) fn resolve_effective_provider_for_model(
        &self,
        workspace_id: &str,
        model_id: &str,
    ) -> Option<String> {
        let ws = self.workspaces.iter().find(|w| w.id == workspace_id);
        if let Some(pid) = ws
            .and_then(|w| w.default_provider.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(pid.to_string());
        }
        if let Some(pid) = self
            .workspace_runtime_by_id
            .get(workspace_id)
            .and_then(|rt| rt.control_session_config.as_ref())
            .and_then(|cfg| cfg.get("provider"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(pid.to_string());
        }
        if let Some(active_tid) = self.nav.current().active_thread_id.as_deref()
            && let Some(pid) = self
                .threads
                .iter()
                .find(|t| t.id == active_tid && t.workspace_id == workspace_id)
                .and_then(|t| t.provider.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return Some(pid.to_string());
        }
        if let Some(prov) = self
            .provider_catalog
            .iter()
            .filter(|p| p.configured)
            .find(|p| p.models.iter().any(|m| m.id == model_id))
            .or_else(|| {
                self.provider_catalog
                    .iter()
                    .find(|p| p.models.iter().any(|m| m.id == model_id))
            })
        {
            return Some(prov.id.clone());
        }
        self.resolve_submission_model(None, None, ws)
            .map(|(provider, _)| provider)
    }

    pub(super) fn resolve_effective_model_for_provider(
        &self,
        workspace_id: &str,
        provider_id: &str,
        prev_provider: Option<&str>,
    ) -> Option<String> {
        if let Some(mid) = self
            .default_model_by_provider
            .get(provider_id)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(mid.to_string());
        }
        if let Some(prov) = self.provider_catalog.iter().find(|p| p.id == provider_id)
            && let Some(m) = prov
                .models
                .iter()
                .find(|m| {
                    m.enabled
                        && !is_model_hidden_from_picker(
                            &prov.id,
                            &m.id,
                            &self.desktop_settings.lmstudio_hidden_models,
                        )
                })
                .or_else(|| prov.models.first())
        {
            return Some(m.id.clone());
        }
        if prev_provider == Some(provider_id) {
            return self
                .workspaces
                .iter()
                .find(|w| w.id == workspace_id)
                .and_then(|w| w.default_model.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
        None
    }

    pub(super) fn is_thread_subscribed(&self, workspace_id: &str, thread_id: &str) -> bool {
        self.subscribed_threads_by_workspace
            .get(workspace_id)
            .is_some_and(|set| set.contains(thread_id))
    }

    pub(super) fn resume_thread_on_ws(&mut self, workspace_id: &str, thread_id: &str) {
        if self
            .pending_resume_threads_by_rpc_id
            .values()
            .any(|tid| tid == thread_id)
        {
            return;
        }
        let after_seq = self
            .thread_runtime_by_id
            .get(thread_id)
            .map(|rt| rt.last_event_seq)
            .filter(|&seq| seq > 0);
        let params = ThreadResumeParams {
            thread_id: thread_id.to_string(),
            after_seq,
        };
        if let Some(req_id) = self.send_ws_typed(workspace_id, "thread/resume", &params, false) {
            self.pending_resume_threads_by_rpc_id
                .insert(req_id, thread_id.to_string());
        }
    }

    fn start_draft_thread_creation(&mut self, workspace_id: &str, draft_id: &str) {
        let (provider, model) = self
            .threads
            .iter()
            .find(|t| t.id == draft_id)
            .map(|t| (t.provider.clone(), t.model.clone()))
            .unwrap_or((None, None));
        let cwd = self.workspace_path(workspace_id);
        let params = ThreadStartParams {
            cwd,
            client_thread_id: Some(draft_id.to_string()),
            provider,
            model,
        };
        let queued: Vec<PendingThreadMessage> = self
            .pending_thread_messages
            .get(draft_id)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default();
        let first_msg = queued.first().cloned();
        let timestamp_ms = self.wall_clock_ms();

        if let Some(rpc_id) = self.send_ws_typed(workspace_id, "thread/start", &params, false) {
            self.pending_draft_threads_by_rpc_id
                .insert(rpc_id, draft_id.to_string());
            let rt = self
                .thread_runtime_by_id
                .entry(draft_id.to_string())
                .or_default();
            rt.last_error = None;
            for msg in &queued {
                if let Some(cid) = msg.client_message_id.as_deref() {
                    let optimistic_id = format!("optimistic-{cid}");
                    if !rt
                        .feed
                        .iter()
                        .any(|item| feed_item_id(item) == optimistic_id)
                    {
                        rt.pending_turn_count += 1;
                        rt.push_feed_item(FeedItem::Message {
                            id: optimistic_id,
                            role: FeedMessageRole::User,
                            content: msg.text.clone(),
                            client_message_id: Some(cid.to_string()),
                            attachments: msg.attachments.clone(),
                            references: msg.references.clone(),
                            citations: Vec::new(),
                            streaming: false,
                            timestamp_ms,
                        });
                    }
                }
            }
            if let Some(msg) = first_msg {
                rt.composer_submission = Some(ComposerSubmissionState {
                    message: msg,
                    status: ComposerSubmissionStatus::Sending(rpc_id),
                    merged_from: Vec::new(),
                });
            }
        } else {
            let reason = "Workspace server is disconnected.".to_string();
            let rt = self
                .thread_runtime_by_id
                .entry(draft_id.to_string())
                .or_default();
            for msg in &queued {
                if let Some(cid) = msg.client_message_id.as_deref() {
                    let optimistic_id = format!("optimistic-{cid}");
                    rt.retain_feed(|item| feed_item_id(item) != optimistic_id);
                }
            }
            rt.pending_turn_count = 0;
            rt.bump_error_items();
            rt.last_error = Some(reason.clone());
            if let Some(msg) = first_msg {
                rt.composer_submission = Some(ComposerSubmissionState {
                    message: msg,
                    status: ComposerSubmissionStatus::Failed(reason),
                    merged_from: Vec::new(),
                });
            }
        }
    }

    pub(super) fn flush_next_pending_message(&mut self, workspace_id: &str, thread_id: &str) {
        let Some(pending) = self.shift_pending_thread_message(thread_id) else {
            return;
        };
        // An automatic send: a steer that just failed at turn end stays retryable behind it.
        self.send_composer_turn_keeping(workspace_id, thread_id, pending, true);
    }

    pub(super) fn send_composer_turn(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        pending: PendingThreadMessage,
    ) {
        self.send_composer_turn_keeping(workspace_id, thread_id, pending, false);
    }

    /// `keep_failure`: see [`ThreadRuntime::claim_composer_submission`].
    fn send_composer_turn_keeping(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        mut pending: PendingThreadMessage,
        keep_failure: bool,
    ) {
        let client_id = pending
            .client_message_id
            .get_or_insert_with(|| uuid::Uuid::new_v4().to_string())
            .clone();
        let slash_command = if pending.attachments.is_empty() && pending.references.is_empty() {
            parse_recognized_slash_command(
                &pending.text,
                self.commands_by_workspace
                    .get(workspace_id)
                    .map(Vec::as_slice),
            )
        } else {
            None
        };
        // The server may execute adjacent requests concurrently. Keep the optimistic
        // message on screen, but do not start a turn with the previous model or effort.
        let request_id = if let Some(id) = self.pending_turn_setting_change(thread_id) {
            Some(id)
        } else if let Some((command_name, command_args)) = slash_command {
            let params = CommandExecuteParams {
                thread_id: thread_id.to_string(),
                name: command_name,
                arguments: Some(command_args),
                client_message_id: Some(client_id.clone()),
            };
            self.send_ws_typed(workspace_id, "command/execute", &params, false)
        } else {
            let input = build_turn_input(&pending.text, &pending.attachments);
            let references = (!pending.references.is_empty()).then(|| {
                pending
                    .references
                    .iter()
                    .filter_map(|r| serde_json::to_value(r).ok())
                    .collect()
            });
            let params = TurnStartParams {
                thread_id: thread_id.to_string(),
                client_message_id: pending.client_message_id.clone(),
                input,
                references,
                retry: None,
                tools: None,
            };
            self.send_ws_typed(workspace_id, "turn/start", &params, false)
        };
        let Some(request_id) = request_id else {
            return;
        };
        let timestamp_ms = self.wall_clock_ms();
        let rt = self
            .thread_runtime_by_id
            .entry(thread_id.to_string())
            .or_default();
        let optimistic_id = format!("optimistic-{client_id}");
        let optimistic_exists = rt
            .feed
            .iter()
            .any(|item| feed_item_id(item) == optimistic_id);
        if !optimistic_exists {
            rt.pending_turn_count += 1;
            rt.push_feed_item(FeedItem::Message {
                id: optimistic_id,
                role: FeedMessageRole::User,
                content: pending.text.clone(),
                client_message_id: Some(client_id),
                attachments: pending.attachments.clone(),
                references: pending.references.clone(),
                citations: Vec::new(),
                streaming: false,
                timestamp_ms,
            });
        } else if rt.pending_turn_count == 0 {
            rt.pending_turn_count = 1;
            rt.bump_error_items();
        }
        rt.claim_composer_submission(
            ComposerSubmissionState {
                message: pending,
                status: ComposerSubmissionStatus::Sending(request_id),
                merged_from: Vec::new(),
            },
            keep_failure,
        );
    }

    /// The newest unacknowledged model or reasoning-effort change for a chat. A turn started
    /// before it lands would run with the previous setting.
    fn pending_turn_setting_change(&self, thread_id: &str) -> Option<u64> {
        let model_changes = self
            .pending_model_set_by_rpc_id
            .iter()
            .filter_map(|(&id, change)| (change.thread_id == thread_id).then_some(id));
        let effort_changes = self
            .pending_reasoning_effort_config_by_rpc_id
            .iter()
            .filter_map(|(&id, (pending_thread_id, _, _))| {
                (pending_thread_id == thread_id).then_some(id)
            });
        model_changes.chain(effort_changes).max()
    }

    fn is_pending_turn_setting_change(&self, request_id: u64) -> bool {
        self.pending_model_set_by_rpc_id.contains_key(&request_id)
            || self
                .pending_reasoning_effort_config_by_rpc_id
                .contains_key(&request_id)
    }

    /// Sends the message that waited for `request_id` (an acknowledged model or effort
    /// change). It waits again if the chat has another change still in flight.
    pub(super) fn send_turn_held_for_setting_change(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        request_id: u64,
    ) {
        let Some(held) = self.thread_runtime_by_id.get_mut(thread_id).and_then(|rt| {
            rt.remove_submission_where(|sub| {
                sub.status == ComposerSubmissionStatus::Sending(request_id)
            })
        }) else {
            return;
        };
        // Reuse the client id so the existing optimistic row and retry state survive.
        self.send_composer_turn_keeping(workspace_id, thread_id, held.message, true);
    }

    pub(super) fn finish_composer_turn(&mut self, request_id: u64, result: Result<&Value, &str>) {
        let is_request = |sub: &ComposerSubmissionState| {
            sub.status == ComposerSubmissionStatus::Sending(request_id)
        };
        let Some((thread_id, rt)) = self
            .thread_runtime_by_id
            .iter_mut()
            .find(|(_, rt)| rt.tracked_submissions().any(is_request))
        else {
            return;
        };
        let Some(submission) = rt.tracked_submissions_mut().find(|sub| is_request(sub)) else {
            return;
        };
        if let Err(error) = result {
            // A failure stays where it is tracked, keeping send order for the retry banner.
            submission.status = ComposerSubmissionStatus::Failed(error.to_owned());
        }
        let cid = submission.message.client_message_id.clone();
        let text = submission.message.text.clone();
        let optimistic_id = format!("optimistic-{}", cid.as_deref().unwrap_or_default());
        let optimistic_index = rt
            .feed
            .iter()
            .rposition(|item| feed_item_id(item) == optimistic_id);
        if result.is_err() {
            if let Some(index) = optimistic_index {
                rt.remove_feed_item(index);
            }
            rt.pending_turn_count = rt.pending_turn_count.saturating_sub(1);
            rt.bump_error_items();
            rt.settle_composer_submissions();
        } else {
            rt.remove_submission_where(is_request);
            rt.settle_composer_submissions();
            let replayed = result.is_ok_and(|v| v["replayed"] == true);
            if replayed {
                // An idempotent replay returns a receipt without broadcasting another turn.
                rt.pending_turn_count = rt.pending_turn_count.saturating_sub(1);
                rt.bump_error_items();
            }
            let thread_id = thread_id.clone();
            if optimistic_index.is_some() {
                self.emit_client_transcript_user_message(&thread_id, &text, cid.as_deref());
            }
            if replayed {
                self.dispatch(Action::Chat(ChatAction::HydrateThread(thread_id)));
            }
        }
    }

    pub(super) fn finish_composer_steer(
        &mut self,
        request_id: u64,
        result: &Result<Value, WsRpcError>,
    ) {
        let is_request = |sub: &ComposerSubmissionState| {
            sub.status == ComposerSubmissionStatus::Sending(request_id)
        };
        let Some(rt) = self
            .thread_runtime_by_id
            .values_mut()
            .find(|rt| rt.tracked_submissions().any(is_request))
        else {
            return;
        };
        let Some(submission) = rt.tracked_submissions_mut().find(|sub| is_request(sub)) else {
            return;
        };
        if let Err(error) = result {
            submission.status = ComposerSubmissionStatus::Failed(error.message.clone());
            let failed_cid = submission.message.client_message_id.clone();
            if rt
                .pending_steer
                .as_ref()
                .map(|s| s.client_message_id.as_str())
                == failed_cid.as_deref()
            {
                rt.pending_steer = None;
            }
        } else {
            let steer_request_id = result
                .as_ref()
                .ok()
                .and_then(|v| v.get("steerRequestId"))
                .and_then(Value::as_str)
                .map(str::to_string);
            // Retain accepted steers until a projected `userMessage` confirms harness consumption
            // or a correlated `error` item transitions them to a retryable failure.
            submission.status = ComposerSubmissionStatus::AcceptedSteer { steer_request_id };
        }
        rt.settle_composer_submissions();
    }
}
