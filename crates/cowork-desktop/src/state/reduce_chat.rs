use super::*;

impl AppState {
    pub(super) fn reduce_chat(&mut self, action: ChatAction) {
        reduce_chat_impl(self, action)
    }

    fn submit_chat_message(
        &mut self,
        thread_id: Option<String>,
        text: String,
        busy_policy: ThreadBusyPolicy,
        attachments: Vec<TurnAttachmentInputPart>,
        references: Vec<TurnReference>,
    ) {
        submit_chat_message_impl(self, thread_id, text, busy_policy, attachments, references)
    }

    pub(super) fn resolve_landing_target_workspace(&self) -> Option<&WorkspaceRecord> {
        resolve_landing_target_workspace_impl(self)
    }

    fn supports_tool_retry_lineage(&self, workspace_id: &str) -> bool {
        self.workspace_runtime_by_id
            .get(workspace_id)
            .and_then(|w| w.capabilities.as_ref())
            .and_then(|c| c.get("toolRetryLineage"))
            .and_then(Value::as_bool)
            != Some(false)
    }

    fn is_workspace_preflight_ready(&self, workspace_id: &str) -> bool {
        self.is_workspace_ws_connected(workspace_id)
            || self
                .workspace_runtime_by_id
                .get(workspace_id)
                .is_some_and(|rt| rt.capabilities.is_some())
    }

    fn resolve_creation_preflight_request(&self) -> Option<(String, CreationPreflightParams)> {
        resolve_creation_preflight_request_impl(self)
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
        is_provider_enabled_for_workspace_impl(provider, ws)
    }

    /// Resolves the workspace record whose provider enablement settings (`lmStudioEnabled`, etc.)
    /// govern model selection, falling back to the grouped Chats or active management workspace
    /// when `ws` is `None` (e.g., on the one-off quick-chat landing screen).
    pub fn resolve_provider_settings_workspace<'a>(
        &'a self,
        ws: Option<&'a WorkspaceRecord>,
    ) -> Option<&'a WorkspaceRecord> {
        resolve_provider_settings_workspace_impl(self, ws)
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
        resolve_submission_model_impl(self, thread, draft, ws)
    }

    pub(super) fn resolve_effective_provider_for_model(
        &self,
        workspace_id: &str,
        model_id: &str,
    ) -> Option<String> {
        resolve_effective_provider_for_model_impl(self, workspace_id, model_id)
    }

    pub(super) fn resolve_effective_model_for_provider(
        &self,
        workspace_id: &str,
        provider_id: &str,
        prev_provider: Option<&str>,
    ) -> Option<String> {
        resolve_effective_model_for_provider_impl(self, workspace_id, provider_id, prev_provider)
    }

    pub(super) fn is_thread_subscribed(&self, workspace_id: &str, thread_id: &str) -> bool {
        self.subscribed_threads_by_workspace
            .get(workspace_id)
            .is_some_and(|set| set.contains(thread_id))
    }

    pub(super) fn resume_thread_on_ws(&mut self, workspace_id: &str, thread_id: &str) {
        resume_thread_on_ws_impl(self, workspace_id, thread_id)
    }

    fn start_draft_thread_creation(&mut self, workspace_id: &str, draft_id: &str) {
        start_draft_thread_creation_impl(self, workspace_id, draft_id)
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
        pending: PendingThreadMessage,
        keep_failure: bool,
    ) {
        send_composer_turn_keeping_impl(self, workspace_id, thread_id, pending, keep_failure)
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
        send_turn_held_for_setting_change_impl(self, workspace_id, thread_id, request_id)
    }

    pub(super) fn finish_composer_turn(&mut self, request_id: u64, result: Result<&Value, &str>) {
        finish_composer_turn_impl(self, request_id, result)
    }

    pub(super) fn finish_composer_steer(
        &mut self,
        request_id: u64,
        result: &Result<Value, WsRpcError>,
    ) {
        finish_composer_steer_impl(self, request_id, result)
    }
}

// Free-function bodies for non-trivial `AppState` methods above so `rustc` places them
// in this module's CGU instead of collapsing every inherent method into `state::types`.

fn reduce_chat_impl(state: &mut AppState, action: ChatAction) {
    match action {
        ChatAction::SelectThread(thread_id) => {
            state.dispatch(Action::Navigate(NavAction::OpenThread(thread_id)));
        }
        ChatAction::SetComposerDraftText { key, text } => {
            let key = state.resolve_composer_draft_key(&key);
            if key == state.composer_key() && state.composer_edit.text != text {
                state.composer_edit = TextEdit::new(&text);
            }
            state.composer_drafts.entry(key).or_default().text = text;
        }
        ChatAction::SetComposerDraftModel {
            key,
            provider,
            model,
        } => {
            let key = state.resolve_composer_draft_key(&key);
            let is_landing_draft = AppState::is_new_chat_composer_key(&key);
            let (prev_provider, prev_model) = {
                let existing_draft = state.composer_drafts.get(&key);
                let thread_fallback = (!is_landing_draft)
                    .then(|| state.threads.iter().find(|t| t.id == key))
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
            let catalog = &state.provider_catalog;
            let draft = state.composer_drafts.entry(key).or_default();
            draft.provider = Some(provider.clone());
            draft.model = Some(model.clone());
            if model_changed
                && let Some(eff) = draft.reasoning_effort
                && (provider_changed
                    || !model_supports_reasoning_effort(catalog, &provider, &model, eff.as_str()))
            {
                draft.reasoning_effort = None;
            }
            if is_landing_draft {
                state.refresh_creation_preflight();
            }
        }
        ChatAction::SetComposerDraftEffort { key, effort } => {
            let key = state.resolve_composer_draft_key(&key);
            state
                .composer_drafts
                .entry(key)
                .or_default()
                .reasoning_effort = effort;
        }
        ChatAction::AddComposerAttachment { key, attachment } => {
            let key = state.resolve_composer_draft_key(&key);
            state
                .composer_drafts
                .entry(key)
                .or_default()
                .attachments
                .push(attachment);
        }
        ChatAction::RemoveComposerAttachment { key, index } => {
            let key = state.resolve_composer_draft_key(&key);
            let removed = state
                .composer_drafts
                .get_mut(&key)
                .filter(|draft| index < draft.attachments.len())
                .map(|draft| draft.attachments.remove(index));
            if let Some(removed) = removed
                && let Some(previews) = state.attachment_previews_by_key.get_mut(&key)
                && let Some(pos) = previews.iter().position(|m| m.belongs_to(&removed))
            {
                previews.remove(pos);
            }
        }
        ChatAction::ClearComposerDraft(key) => {
            let key = state.resolve_composer_draft_key(&key);
            state.composer_drafts.remove(&key);
            state.attachment_previews_by_key.remove(&key);
            state.pending_upload_stages_by_key.remove(&key);
            if key == state.composer_key() {
                state.composer_edit = TextEdit::new("");
            }
        }
        ChatAction::SendMessage {
            thread_id,
            text,
            busy_policy,
            attachments,
            references,
        } => {
            state.submit_chat_message(thread_id, text, busy_policy, attachments, references);
        }
        ChatAction::CancelTurn {
            thread_id,
            include_subagents,
        } => {
            // Stop must also cancel a send waiting for a model or effort change. There is no
            // server turn to interrupt yet, and a later acknowledgement must not send it.
            if let Some(ComposerSubmissionStatus::Sending(id)) = state
                .thread_runtime_by_id
                .get(&thread_id)
                .and_then(|rt| rt.composer_submission.as_ref())
                .map(|sub| &sub.status)
                && state.is_pending_turn_setting_change(*id)
            {
                state.finish_composer_turn(*id, Err("Stopped before sending."));
                return;
            }
            if let Some(ws_id) = state.workspace_for_thread(&thread_id) {
                // Naming the turn keeps a late Stop from ending the one that follows it.
                let turn_id = state
                    .thread_runtime_by_id
                    .get(&thread_id)
                    .and_then(|rt| rt.active_turn_id.clone());
                let params = TurnInterruptParams {
                    thread_id,
                    turn_id,
                    include_subagents: Some(include_subagents),
                };
                let _ = state.send_ws_typed(&ws_id, "turn/interrupt", &params, false);
            }
        }
        ChatAction::ClearThreadUsageHardCap(thread_id) => {
            if let Some(ws_id) = state.workspace_for_thread(&thread_id) {
                let _ = state.send_ws_request(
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
            if let Some(ws_id) = state.workspace_for_thread(&thread_id) {
                state.ensure_workspace_server_started(&ws_id);
                let after_seq = {
                    let rt = state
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
                if let Some(req_id) = state.send_ws_typed(&ws_id, "thread/hydrate", &params, true) {
                    state
                        .pending_hydrate_threads_by_rpc_id
                        .insert(req_id, thread_id.clone());
                }
                let cmd_params = CommandListParams {
                    thread_id: thread_id.clone(),
                };
                let _ = state.send_ws_typed(&ws_id, "command/list", &cmd_params, true);
                let already_hydrated = state
                    .thread_runtime_by_id
                    .get(&thread_id)
                    .is_some_and(|rt| rt.hydrated && !rt.transcript_only);
                if !state.is_workspace_ws_connected(&ws_id) && !already_hydrated {
                    state.request_local_transcript(&thread_id);
                }
            } else {
                state.request_local_transcript(&thread_id);
            }
        }
        ChatAction::CreateThread {
            workspace_id,
            title: _,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let client_thread_id = Some(format!("client-thread-{}", uuid::Uuid::new_v4()));
            let ws = state.workspaces.iter().find(|w| w.id == workspace_id);
            let (provider, model) = state
                .resolve_submission_model(None, None, ws)
                .map(|(p, m)| (Some(p), Some(m)))
                .unwrap_or((None, None));
            let params = ThreadStartParams {
                cwd,
                client_thread_id,
                provider,
                model,
            };
            state.ensure_workspace_server_started(&workspace_id);
            let _ = state.send_ws_typed(&workspace_id, "thread/start", &params, true);
        }
        ChatAction::RenameThread { thread_id, title } => {
            let mut changed = false;
            if let Some(t) = state.threads.iter_mut().find(|t| t.id == thread_id) {
                t.title = title.clone();
                t.title_source = Some(ThreadTitleSource::Manual);
                changed = !t.draft;
                state.bump_threads_rev();
            }
            if let Some(ws_id) = state.workspace_for_thread(&thread_id) {
                let params = json!({ "threadId": thread_id, "title": title });
                let _ = state.send_thread_change(&ws_id, &thread_id, ThreadChange::Title, params);
            }
            if changed && !state.scene_mode {
                state.persist_state();
            }
        }
        ChatAction::SetThreadPinned { thread_id, pinned } => {
            let mut changed = false;
            if let Some(t) = state.threads.iter_mut().find(|t| t.id == thread_id) {
                t.pinned = pinned;
                changed = !t.draft;
                state.bump_threads_rev();
            }
            if let Some(ws_id) = state.workspace_for_thread(&thread_id) {
                let params = json!({ "threadId": thread_id, "pinned": pinned });
                let _ = state.send_thread_change(&ws_id, &thread_id, ThreadChange::Pinned, params);
            }
            if changed && !state.scene_mode {
                state.persist_state();
            }
        }
        ChatAction::SetThreadUnread { thread_id, unread } => {
            if let Some(thread) = state
                .threads
                .iter_mut()
                .find(|thread| thread.id == thread_id)
            {
                thread.unread = unread;
            }
            if unread && let Some(runtime) = state.thread_runtime_by_id.get_mut(&thread_id) {
                runtime.unread = true;
            }
            state.bump_threads_rev();
            if let Some(workspace_id) = state.workspace_for_thread(&thread_id) {
                let _ = state.send_thread_change(
                    &workspace_id,
                    &thread_id,
                    ThreadChange::Unread(unread),
                    json!({ "threadId": thread_id, "unread": unread }),
                );
            }
            if !state.scene_mode {
                state.persist_state();
            }
        }
        ChatAction::MoveThreadToProject {
            thread_id,
            project_id,
        } => {
            let mut previous_placement = None;
            if let Some(thread) = state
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
                state.bump_threads_rev();
                if let Some(workspace_id) = state.workspace_for_thread(&thread_id) {
                    // The destination's chat list is fetched only after the server confirms
                    // the move: a list read before then omits the chat and would drop it,
                    // with its unsent draft, from the sidebar.
                    state.ensure_workspace_server_started(&workspace_id);
                    let request_id = state.send_ws_request(
                        &workspace_id,
                        "thread/project/set",
                        json!({ "threadId": thread_id, "projectId": project_id }),
                        true,
                    );
                    state.pending_project_move_by_rpc_id.insert(
                        request_id,
                        PendingThreadProjectMove {
                            thread_id: thread_id.clone(),
                            project_id: project_id.clone(),
                            previous_project_id,
                            previous_section_id,
                        },
                    );
                }
                if !state.scene_mode {
                    state.persist_state();
                }
            }
        }
        ChatAction::SetThreadSection {
            thread_id,
            section_id,
        } => {
            if let Some(thread) = state
                .threads
                .iter_mut()
                .find(|thread| thread.id == thread_id)
            {
                thread.section_id = section_id.clone();
            }
            state.bump_threads_rev();
            if let Some(workspace_id) = state.workspace_for_thread(&thread_id) {
                let _ = state.send_thread_change(
                    &workspace_id,
                    &thread_id,
                    ThreadChange::Section,
                    json!({ "threadId": thread_id, "sectionId": section_id }),
                );
            }
            if !state.scene_mode {
                state.persist_state();
            }
        }
        ChatAction::CreateThreadSection { thread_id, name } => {
            let Some(thread) = state.threads.iter().find(|thread| thread.id == thread_id) else {
                return;
            };
            let project_id = thread.effective_project_id().to_string();
            if let Some(existing_id) = state
                .thread_sections
                .iter()
                .find(|section| {
                    section.project_id == project_id
                        && section.name.eq_ignore_ascii_case(name.trim())
                })
                .map(|section| section.id.clone())
            {
                if let Some(thread) = state
                    .threads
                    .iter_mut()
                    .find(|thread| thread.id == thread_id)
                {
                    thread.section_id = Some(existing_id.clone());
                }
                state.bump_threads_rev();
                if let Some(workspace_id) = state.workspace_for_thread(&thread_id) {
                    let _ = state.send_thread_change(
                        &workspace_id,
                        &thread_id,
                        ThreadChange::Section,
                        json!({ "threadId": thread_id, "sectionId": existing_id }),
                    );
                }
                if !state.scene_mode {
                    state.persist_state();
                }
            } else {
                let section_id = format!("section-{}", uuid::Uuid::new_v4());
                let position = state
                    .thread_sections
                    .iter()
                    .filter(|section| section.project_id == project_id)
                    .map(|section| section.position)
                    .max()
                    .unwrap_or(-1)
                    + 1;
                state.thread_sections.push(ThreadSection {
                    id: section_id.clone(),
                    project_id: project_id.clone(),
                    name: name.clone(),
                    position,
                });
                let mut previous_section_id = None;
                if let Some(thread) = state
                    .threads
                    .iter_mut()
                    .find(|thread| thread.id == thread_id)
                {
                    previous_section_id = thread.section_id.replace(section_id.clone());
                }
                state.bump_threads_rev();
                if let Some(workspace_id) = state.workspace_for_thread(&thread_id) {
                    let cwd = state.workspace_path(&workspace_id);
                    // `thread/section/set` follows only after the server acknowledges the
                    // section: requests run concurrently there, and assigning a chat to a
                    // section that does not exist yet fails.
                    state.ensure_workspace_server_started(&workspace_id);
                    let request_id = state.send_ws_request(
                        &workspace_id,
                        "thread/section/upsert",
                        json!({
                            "cwd": cwd,
                            "projectId": project_id,
                            "sectionId": section_id,
                            "name": name,
                            "position": position,
                        }),
                        true,
                    );
                    state.pending_section_create_by_rpc_id.insert(
                        request_id,
                        PendingThreadSectionCreate {
                            thread_id: thread_id.clone(),
                            section_id: section_id.clone(),
                            previous_section_id,
                        },
                    );
                }
                if !state.scene_mode {
                    state.persist_state();
                }
            }
        }
        ChatAction::OpenThreadWindow { thread_id } => {
            let can_open = state
                .threads
                .iter()
                .any(|thread| thread.id == thread_id && !thread.draft && thread.is_standard_chat());
            if can_open {
                state.send_window(WindowCommand::OpenThreadWindow { thread_id });
            }
        }
        ChatAction::ArchiveThread(thread_id) => {
            let mut changed = false;
            let now = state.wall_clock_ms();
            let mut archived_entry: Option<ArchivedThreadSummary> = None;
            if let Some(t) = state.threads.iter_mut().find(|t| t.id == thread_id) {
                t.archived = true;
                t.archived_at = Some(now);
                t.restore_unconfirmed = false;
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
                state.bump_threads_rev();
            }
            if let Some(entry) = archived_entry {
                state.push_toast(NotificationRecord {
                    key: format!("chat-change:{}", entry.id),
                    title: format!("Archived “{}”", entry.title.trim()),
                    undo_archive_thread_id: Some(entry.id.clone()),
                    ..NotificationRecord::default()
                });
                state.archived_threads.retain(|t| t.id != entry.id);
                state.archived_threads.insert(0, entry);
            }
            if let Some(ws_id) = state.workspace_for_thread(&thread_id) {
                let params = json!({ "threadId": thread_id, "archived": true });
                let _ = state.send_thread_change(
                    &ws_id,
                    &thread_id,
                    ThreadChange::Archived(true),
                    params,
                );
            }
            if changed && !state.scene_mode {
                state.persist_state();
            }
        }
        ChatAction::RestoreThread(thread_id) => {
            // Read before the archive entry goes: it can be the only record of the workspace.
            let workspace_id = state.workspace_for_thread(&thread_id);
            let mut changed = false;
            if let Some(t) = state.threads.iter_mut().find(|t| t.id == thread_id) {
                t.archived = false;
                t.archived_at = None;
                t.restore_unconfirmed = !t.draft;
                changed = !t.draft;
                state.bump_threads_rev();
            }
            state.archived_threads.retain(|t| t.id != thread_id);
            state
                .toasts
                .retain(|toast| toast.undo_archive_thread_id.as_ref() != Some(&thread_id));
            if let Some(ws_id) = workspace_id {
                let params = json!({ "threadId": thread_id, "archived": false });
                let _ = state.send_thread_change(
                    &ws_id,
                    &thread_id,
                    ThreadChange::Archived(false),
                    params,
                );
            }
            if changed && !state.scene_mode {
                state.persist_state();
            }
        }
        ChatAction::DeleteThread(thread_id) => {
            let is_draft = state
                .threads
                .iter()
                .find(|t| t.id == thread_id)
                .is_some_and(|t| t.draft);
            if let Some(ws_id) = state.workspace_for_thread(&thread_id) {
                if is_draft {
                    state.reconcile_deleted_thread(&ws_id, &thread_id);
                } else {
                    let cwd = state.workspace_path(&ws_id);
                    // The user asked for this delete: it is unconditional.
                    let params = json!({ "cwd": cwd, "targetSessionId": thread_id });
                    if let Some(req_id) =
                        state.send_thread_change(&ws_id, &thread_id, ThreadChange::Delete, params)
                    {
                        state
                            .pending_delete_threads_by_rpc_id
                            .insert(req_id, thread_id);
                    }
                }
            }
        }
        ChatAction::ForkThread { thread_id, .. } => {
            if let Some(ws_id) = state.workspace_for_thread(&thread_id) {
                let params = json!({ "threadId": thread_id });
                let _ = state.send_thread_change(&ws_id, &thread_id, ThreadChange::Fork, params);
            }
        }
        ChatAction::SetThreadModel {
            thread_id,
            provider,
            model,
            rollback,
        } => {
            let previous = state.threads.iter().find(|t| t.id == thread_id).map(|t| {
                (
                    t.provider.clone(),
                    t.model.clone(),
                    t.reasoning_effort.clone(),
                )
            });
            let changed =
                state.apply_thread_model_update(&thread_id, Some(&provider), Some(&model));
            let optimistic_thread_reasoning_effort = state
                .threads
                .iter()
                .find(|t| t.id == thread_id)
                .and_then(|t| t.reasoning_effort.clone());
            let optimistic_composer_reasoning_effort = rollback
                .as_ref()
                .and_then(|snapshot| state.composer_drafts.get(&snapshot.key))
                .and_then(|draft| draft.reasoning_effort);
            if let Some(ws_id) = state.workspace_for_thread(&thread_id) {
                let params = SessionModelSetParams {
                    thread_id: thread_id.clone(),
                    provider: Some(provider.clone()),
                    model: model.clone(),
                };
                state.ensure_workspace_server_started(&ws_id);
                if let Some(rpc_id) =
                    state.send_ws_typed(&ws_id, "cowork/session/model/set", &params, true)
                    && let Some((previous_provider, previous_model, previous_reasoning_effort)) =
                        previous
                {
                    state.pending_model_set_by_rpc_id.insert(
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
            if changed && !state.scene_mode {
                state.persist_state();
            }
        }
        ChatAction::SetThreadReasoningEffort {
            thread_id,
            provider,
            effort,
        } => {
            let mut changed = false;
            let mut previous_effort = None;
            if let Some(t) = state.threads.iter_mut().find(|t| t.id == thread_id) {
                previous_effort = t.reasoning_effort.clone();
                t.reasoning_effort = Some(effort.as_str().to_string());
                changed = !t.draft;
                state.bump_threads_rev();
            }
            if let Some(ws_id) = state.workspace_for_thread(&thread_id) {
                let config = build_reasoning_effort_config_patch(&provider, effort.as_str());
                let params = SessionConfigSetParams {
                    thread_id: thread_id.clone(),
                    config,
                };
                state.ensure_workspace_server_started(&ws_id);
                if let Some(rpc_id) =
                    state.send_ws_typed(&ws_id, "cowork/session/config/set", &params, true)
                {
                    state.pending_reasoning_effort_config_by_rpc_id.insert(
                        rpc_id,
                        (
                            thread_id.clone(),
                            previous_effort,
                            effort.as_str().to_string(),
                        ),
                    );
                }
            }
            if changed && !state.scene_mode {
                state.persist_state();
            }
        }
        ChatAction::ResolveServerRequest {
            workspace_id,
            thread_id,
            id,
            response,
        } => {
            if let Ok(result) = serde_json::to_value(response) {
                state.send_interaction_server_response(workspace_id, &thread_id, id, result);
            }
        }
        ChatAction::SubmitUserInput {
            workspace_id,
            thread_id,
            id,
            answers,
        } => {
            let result = json!({ "answers": answers });
            state.send_interaction_server_response(workspace_id, &thread_id, id, result);
        }
        ChatAction::OpenAgentViewer { agent_id, title }
        | ChatAction::OpenAgentThread { agent_id, title } => {
            let normalized_agent_id = agent_id.trim().to_string();
            if normalized_agent_id.is_empty() {
                return;
            }
            let thread_id = state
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
            state.agent_viewer = Some(AgentViewerState {
                thread_id: thread_id.clone(),
                agent_id: normalized_agent_id.clone(),
                title: resolved_title,
            });
            let ws_id = state
                .workspace_for_thread(&thread_id)
                .or_else(|| state.active_workspace_id.clone());
            if let Some(ws_id) = ws_id {
                let (needs_hydrate, is_hydrating) = state
                    .thread_runtime_by_id
                    .get(&normalized_agent_id)
                    .map(|rt| (!rt.hydrated || rt.transcript_only, rt.hydrating))
                    .unwrap_or((true, false));
                if needs_hydrate && !is_hydrating {
                    state.dispatch(Action::Chat(ChatAction::HydrateThread(normalized_agent_id)));
                } else if !needs_hydrate
                    && state.is_workspace_ws_connected(&ws_id)
                    && !state.is_thread_subscribed(&ws_id, &normalized_agent_id)
                {
                    state.resume_thread_on_ws(&ws_id, &normalized_agent_id);
                }
            }
        }
        ChatAction::CloseAgentViewer => {
            state.agent_viewer = None;
        }
        ChatAction::RetryTranscriptDelivery { thread_id } => {
            state.dispatch(Action::Chat(ChatAction::HydrateThread(thread_id)));
        }
        ChatAction::RetryComposerSubmission(thread_id) => {
            let Some(workspace_id) = state.workspace_for_thread(&thread_id) else {
                return;
            };
            let is_draft = state
                .threads
                .iter()
                .find(|t| t.id == thread_id)
                .is_some_and(|t| t.draft);
            let submission = {
                let Some(rt) = state.thread_runtime_by_id.get_mut(&thread_id) else {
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
                    let queue = state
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
                    state.start_draft_thread_creation(&workspace_id, &thread_id);
                } else {
                    state.send_composer_turn(&workspace_id, &thread_id, submission.message);
                }
            }
        }
        ChatAction::DismissComposerFailure(thread_id) => {
            let dismissed = if let Some(rt) = state.thread_runtime_by_id.get_mut(&thread_id) {
                rt.composer_submission
                    .take_if(|sub| matches!(sub.status, ComposerSubmissionStatus::Failed(_)))
                    .is_some()
            } else {
                false
            };
            if dismissed
                && state
                    .threads
                    .iter()
                    .find(|t| t.id == thread_id)
                    .is_some_and(|t| t.draft)
                && !state
                    .pending_draft_threads_by_rpc_id
                    .values()
                    .any(|d| d == &thread_id)
            {
                state.pending_thread_messages.remove(&thread_id);
            }
        }
        ChatAction::DismissTranscriptDeliveryFailure { thread_id } => {
            if let Some(rt) = state.thread_runtime_by_id.get_mut(&thread_id) {
                rt.transcript_delivery_failure = None;
            }
        }
        ChatAction::RetryFailedTurn { thread_id } => {
            if state
                .thread_runtime_by_id
                .get(&thread_id)
                .is_some_and(|rt| {
                    rt.streaming
                        || rt.active_turn_id.is_some()
                        || rt.sending_composer_message()
                        || rt.read_only_notice.is_some()
                        || rt.source_task.is_some()
                        || rt.transcript_only
                        || rt.hydrating
                        || rt.usage_hard_cap_reached
                })
            {
                return;
            }
            let Some(ws_id) = state.workspace_for_thread(&thread_id) else {
                return;
            };
            state.ensure_workspace_server_started(&ws_id);
            if state
                .pending_thread_messages
                .get(&thread_id)
                .is_some_and(|queue| !queue.is_empty())
            {
                state.flush_next_pending_message(&ws_id, &thread_id);
                return;
            }
            let message = state.thread_runtime_by_id.get(&thread_id).and_then(|rt| {
                if state.supports_tool_retry_lineage(&ws_id)
                    && !failed_tool_ids_to_retry(rt).is_empty()
                {
                    return Some(PendingThreadMessage {
                        text: HIDDEN_RETRY_TURN_PROMPT.to_string(),
                        ..PendingThreadMessage::default()
                    });
                }
                let FeedItem::Message {
                    content,
                    attachments,
                    references,
                    ..
                } = &rt.feed[last_user_message_index(rt)?]
                else {
                    return None;
                };
                (!content.trim().is_empty() || !attachments.is_empty()).then(|| {
                    PendingThreadMessage {
                        text: content.clone(),
                        attachments: attachments.clone(),
                        references: references.clone(),
                        ..PendingThreadMessage::default()
                    }
                })
            });
            if let Some(mut message) = message {
                message.client_message_id = Some(format!("retry-{}", uuid::Uuid::new_v4()));
                state.send_composer_turn(&ws_id, &thread_id, message);
            }
        }
        ChatAction::StartLmStudioAndRetry {
            workspace_id,
            thread_id,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let base_url = state
                .lmstudio_start_modal
                .as_ref()
                .and_then(|m| m.base_url.clone());
            if let Some(ref mut modal) = state.lmstudio_start_modal {
                modal.starting = true;
                modal.error = None;
                modal.thread_id = Some(thread_id);
            }
            let params = ProviderLmStudioLocalStartParams {
                cwd,
                base_url,
                timeout_ms: None,
            };
            state.pending_lmstudio_start_rpc = state
                .send_ws_typed(
                    &workspace_id,
                    "cowork/provider/lmstudio/local/start",
                    &params,
                    false,
                )
                .map(|req_id| (req_id, workspace_id));
        }
        ChatAction::OpenCanvasDocument { workspace_id, path } => {
            state.open_canvas_document(workspace_id, path);
        }
        ChatAction::ReloadCanvasDocument => {
            state.reload_canvas_document();
        }
        ChatAction::UpdateCanvasDraft {
            document_id,
            generation,
            content,
        } => {
            if let Some(ref mut doc) = state.canvas_document
                && doc.document_id == document_id
                && doc.generation == generation
                && !doc.truncated
                && doc.draft_content != content
            {
                doc.draft_content = content;
                doc.edit_revision += 1;
                if doc.dirty() {
                    if doc.dirty_since_secs.is_none() {
                        doc.dirty_since_secs = Some(state.now_secs);
                    }
                } else {
                    doc.dirty_since_secs = None;
                }
                if matches!(doc.status, CanvasDocumentStatus::SaveError { .. }) {
                    doc.status = CanvasDocumentStatus::Ready;
                }
                state.canvas_discard_confirm = None;
            }
        }
        ChatAction::SaveCanvasDocument => {
            state.request_canvas_save();
        }
        ChatAction::SaveCanvasDocumentAs { path } => {
            state.request_canvas_save_as(path, None, None);
        }
        ChatAction::CloseCanvasDocument => {
            state.close_canvas_document();
        }
        ChatAction::ConfirmDiscardCanvasTransition => {
            if let Some(transition) = state
                .canvas_discard_confirm
                .take()
                .or_else(|| state.pending_canvas_transition.take())
            {
                state.complete_canvas_transition(transition);
            }
        }
        ChatAction::CancelCanvasTransition => {
            state.canvas_discard_confirm = None;
            state.pending_canvas_transition = None;
        }
        ChatAction::SubmitCanvasEditRequest {
            thread_id,
            request,
            text,
            busy_policy,
            references,
        } => {
            state.submit_canvas_edit_request(PendingCanvasPrompt {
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
                let tid = state.nav.current().active_thread_id.clone();
                state.submit_chat_message(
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

fn submit_chat_message_impl(
    state: &mut AppState,
    thread_id: Option<String>,
    text: String,
    busy_policy: ThreadBusyPolicy,
    attachments: Vec<TurnAttachmentInputPart>,
    references: Vec<TurnReference>,
) {
    let draft_key = thread_id
        .clone()
        .unwrap_or_else(|| state.landing_composer_key());
    if state
        .pending_upload_stages_by_key
        .get(&draft_key)
        .copied()
        .unwrap_or(0)
        > 0
    {
        state.report_composer_attachment_error(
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
    let timestamp_ms = state.wall_clock_ms();

    match thread_id {
        Some(tid) => {
            if let Some(ws_id) = state.workspace_for_thread(&tid) {
                state.ensure_workspace_server_started(&ws_id);
            }
            if state
                .thread_runtime_by_id
                .get(&tid)
                .is_some_and(ThreadRuntime::sending_composer_message)
            {
                return;
            }
            let is_draft = state
                .threads
                .iter()
                .find(|t| t.id == tid)
                .is_some_and(|t| t.draft);
            let (streaming, pending_turn_count, active_turn_id) = state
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
                state.queue_pending_thread_message(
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
                let creation_in_flight = state
                    .pending_draft_threads_by_rpc_id
                    .values()
                    .any(|d| d == &tid);
                if creation_in_flight {
                    let rt = state.thread_runtime_by_id.entry(tid.clone()).or_default();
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
                } else if let Some(ws_id) = state.workspace_for_thread(&tid) {
                    state.start_draft_thread_creation(&ws_id, &tid);
                }
                if let Some(draft) = state.composer_drafts.get_mut(&tid) {
                    draft.text.clear();
                    draft.attachments.clear();
                    draft.references.clear();
                }
                state.attachment_previews_by_key.remove(&tid);
                if state.composer_key() == tid {
                    state.composer_edit = TextEdit::new("");
                }
                return;
            }

            if (streaming || pending_turn_count > 0) && busy_policy == ThreadBusyPolicy::Queue {
                state.queue_pending_thread_message(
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
                let rt = state.thread_runtime_by_id.entry(tid.clone()).or_default();
                rt.pending_turn_count += 1;
                rt.bump_error_items();
                if let Some(draft) = state.composer_drafts.get_mut(&tid) {
                    draft.text.clear();
                    draft.attachments.clear();
                    draft.references.clear();
                }
                state.attachment_previews_by_key.remove(&tid);
                if state.composer_key() == tid {
                    state.composer_edit = TextEdit::new("");
                }
                return;
            }

            if streaming
                && busy_policy == ThreadBusyPolicy::Steer
                && let Some(ws_id) = state.workspace_for_thread(&tid)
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
                if let Some(request_id) = state.send_ws_typed(&ws_id, "turn/steer", &params, false)
                {
                    let rt = state.thread_runtime_by_id.entry(tid.clone()).or_default();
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
                    if let Some(draft) = state.composer_drafts.get_mut(&tid) {
                        draft.text.clear();
                        draft.attachments.clear();
                        draft.references.clear();
                    }
                    state.attachment_previews_by_key.remove(&tid);
                    if state.composer_key() == tid {
                        state.composer_edit = TextEdit::new("");
                    }
                }
                return;
            }

            let Some(ws_id) = state.workspace_for_thread(&tid) else {
                return;
            };
            state.send_composer_turn(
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
            if let Some(draft) = state.composer_drafts.get_mut(&tid) {
                draft.text.clear();
                draft.attachments.clear();
                draft.references.clear();
                draft.submission_error = None;
            }
            state.attachment_previews_by_key.remove(&tid);
            if state.composer_key() == tid {
                state.composer_edit = TextEdit::new("");
            }
        }
        None => {
            let target_ws = state.resolve_landing_target_workspace();
            let (chosen_provider, chosen_model) = match state.resolve_submission_model(
                None,
                state.composer_drafts.get(&draft_key),
                target_ws,
            ) {
                Some((provider, model)) => (Some(provider), Some(model)),
                None if !state.provider_catalog.is_empty() => {
                    let message = "No configured provider or model is available. Connect a provider in Settings before sending.".to_string();
                    let draft = state.composer_drafts.entry(draft_key.clone()).or_default();
                    draft.submission_error = Some(message.clone());
                    state.push_toast(NotificationRecord {
                        key: "no-configured-model".to_string(),
                        title: "Select or connect a model".to_string(),
                        description: Some(message),
                        tone: NotificationTone::Warning,
                        ..NotificationRecord::default()
                    });
                    return;
                }
                None => (None, None),
            };
            let ws_id = if state.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL) {
                let id = state.ensure_or_create_quick_chat_workspace();
                state.landing_workspace_id = Some(id.clone());
                id
            } else {
                match state
                    .landing_workspace_id
                    .clone()
                    .filter(|id| state.workspaces.iter().any(|w| &w.id == id && !w.archived))
                    .or_else(|| {
                        state.active_workspace_id.clone().filter(|id| {
                            state.workspaces.iter().any(|w| &w.id == id && !w.archived)
                        })
                    })
                    .or_else(|| state.resolve_management_workspace_id().map(str::to_string))
                {
                    Some(id) => id,
                    None => {
                        let id = state.ensure_or_create_quick_chat_workspace();
                        state.landing_workspace_id = Some(id.clone());
                        id
                    }
                }
            };
            let draft_thread_id = format!("__draft-{}", uuid::Uuid::new_v4());
            let title = derive_thread_title(&trimmed);
            let draft_reasoning_effort = state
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
            state.threads.insert(0, draft_thread);
            state.bump_threads_rev();
            state.queue_pending_thread_message(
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
            if let Some(draft) = state.composer_drafts.get_mut(&draft_key) {
                draft.text.clear();
                draft.attachments.clear();
                draft.references.clear();
                draft.submission_error = None;
            }
            state.attachment_previews_by_key.remove(&draft_key);
            state.composer_edit = TextEdit::new("");
            state.nav.update(NavigationPatch {
                view: Some(ViewId::Chat),
                active_thread_id: Some(Some(draft_thread_id.clone())),
                ..Default::default()
            });
            state.start_draft_thread_creation(&ws_id, &draft_thread_id);
        }
    }
}

/// The newest message the user wrote, skipping the prompts Retry sent on their behalf.
fn last_user_message_index(rt: &ThreadRuntime) -> Option<usize> {
    rt.feed.iter().rposition(|item| {
        matches!(
            item,
            FeedItem::Message {
                role: FeedMessageRole::User,
                content,
                ..
            } if content.trim() != HIDDEN_RETRY_TURN_PROMPT
        )
    })
}

/// The failed tool calls of the last turn, without the ones a listed parent call ran.
fn failed_tool_ids_to_retry(rt: &ThreadRuntime) -> Vec<String> {
    let tail = &rt.feed[last_user_message_index(rt).map_or(0, |index| index + 1)..];
    let tool_ids: HashSet<&str> = tail
        .iter()
        .filter_map(|item| match item {
            FeedItem::Tool { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    tail.iter()
        .filter_map(|item| match item {
            FeedItem::Tool {
                id,
                status: ToolRunStatus::Failed,
                ..
            } if !cowork_protocol::code_mode::code_mode_parent_item_id(id)
                .is_some_and(|parent| tool_ids.contains(parent)) =>
            {
                Some(id.clone())
            }
            _ => None,
        })
        .collect()
}

fn resolve_landing_target_workspace_impl(state: &AppState) -> Option<&WorkspaceRecord> {
    if state.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL) {
        return None;
    }
    let id = state
        .landing_workspace_id
        .as_deref()
        .or(state.active_workspace_id.as_deref())
        .or_else(|| state.resolve_management_workspace_id());
    id.and_then(|target| {
        state
            .workspaces
            .iter()
            .find(|w| w.id == target && !w.archived)
    })
    .or_else(|| state.resolve_workspace_display_targets().into_iter().next())
}

fn resolve_creation_preflight_request_impl(
    state: &AppState,
) -> Option<(String, CreationPreflightParams)> {
    let cur = state.nav.current();
    let landing_key = state.landing_composer_key();
    if cur.view == ViewId::Task && cur.active_task_id.is_none() {
        let ws = state
            .active_workspace()
            .or_else(|| state.resolve_landing_target_workspace())?;
        let draft = state.composer_drafts.get(&landing_key);
        let resolved = state.resolve_submission_model(None, draft, Some(ws));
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

    let draft = state.composer_drafts.get(&landing_key);
    if state.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL) {
        let transport_ws = state
            .resolve_management_workspace_id()
            .and_then(|id| state.workspaces.iter().find(|w| w.id == id && !w.archived))
            .filter(|w| state.is_workspace_preflight_ready(&w.id))
            .or_else(|| {
                state
                    .workspaces
                    .iter()
                    .find(|w| !w.archived && state.is_workspace_preflight_ready(&w.id))
            })?;
        let resolved = state.resolve_submission_model(None, draft, Some(transport_ws));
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

    let ws = state.resolve_landing_target_workspace()?;
    let resolved = state.resolve_submission_model(None, draft, Some(ws));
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

fn is_provider_enabled_for_workspace_impl(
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

fn resolve_provider_settings_workspace_impl<'a>(
    state: &'a AppState,
    ws: Option<&'a WorkspaceRecord>,
) -> Option<&'a WorkspaceRecord> {
    if let Some(record) = ws {
        return Some(record);
    }
    if state.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL)
        && let Some(chat_ws) = state
            .workspaces
            .iter()
            .find(|w| !w.archived && w.one_off_chat)
    {
        return Some(chat_ws);
    }
    state
        .resolve_management_workspace_id()
        .and_then(|id| state.workspaces.iter().find(|w| w.id == id && !w.archived))
}

fn resolve_submission_model_impl(
    state: &AppState,
    thread: Option<&ThreadRecord>,
    draft: Option<&ComposerDraft>,
    ws: Option<&WorkspaceRecord>,
) -> Option<(String, String)> {
    let settings_ws = state.resolve_provider_settings_workspace(ws);
    let lmstudio_allowed = state.is_lmstudio_allowed_for_workspace(settings_ws);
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
        match state.provider_catalog.iter().find(|p| p.id == pid) {
            None => true,
            Some(provider) => AppState::is_provider_enabled_for_workspace(provider, settings_ws),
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
    let user_hidden = state.desktop_settings.lmstudio_hidden_models.as_slice();

    if let Some(pid) = preferred_provider
        && let Some(prov) = state.provider_catalog.iter().find(|p| p.id == pid)
    {
        let fallback_mid = state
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

    for provider in state
        .provider_catalog
        .iter()
        .filter(|p| AppState::is_provider_enabled_for_workspace(p, settings_ws))
    {
        if let Some(mid) = state.default_model_by_provider.get(&provider.id)
            && provider.models.iter().any(|m| {
                m.id == *mid
                    && m.enabled
                    && !is_model_hidden_from_picker(&provider.id, &m.id, user_hidden)
            })
        {
            return Some((provider.id.clone(), mid.clone()));
        }
        if let Some(m) = provider
            .models
            .iter()
            .find(|m| m.enabled && !is_model_hidden_from_picker(&provider.id, &m.id, user_hidden))
        {
            return Some((provider.id.clone(), m.id.clone()));
        }
    }

    None
}

fn resolve_effective_provider_for_model_impl(
    state: &AppState,
    workspace_id: &str,
    model_id: &str,
) -> Option<String> {
    let ws = state.workspaces.iter().find(|w| w.id == workspace_id);
    if let Some(pid) = ws
        .and_then(|w| w.default_provider.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(pid.to_string());
    }
    if let Some(pid) = state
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
    if let Some(active_tid) = state.nav.current().active_thread_id.as_deref()
        && let Some(pid) = state
            .threads
            .iter()
            .find(|t| t.id == active_tid && t.workspace_id == workspace_id)
            .and_then(|t| t.provider.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(pid.to_string());
    }
    if let Some(prov) = state
        .provider_catalog
        .iter()
        .filter(|p| p.configured)
        .find(|p| p.models.iter().any(|m| m.id == model_id))
        .or_else(|| {
            state
                .provider_catalog
                .iter()
                .find(|p| p.models.iter().any(|m| m.id == model_id))
        })
    {
        return Some(prov.id.clone());
    }
    state
        .resolve_submission_model(None, None, ws)
        .map(|(provider, _)| provider)
}

fn resolve_effective_model_for_provider_impl(
    state: &AppState,
    workspace_id: &str,
    provider_id: &str,
    prev_provider: Option<&str>,
) -> Option<String> {
    if let Some(mid) = state
        .default_model_by_provider
        .get(provider_id)
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(mid.to_string());
    }
    if let Some(prov) = state.provider_catalog.iter().find(|p| p.id == provider_id)
        && let Some(m) = prov
            .models
            .iter()
            .find(|m| {
                m.enabled
                    && !is_model_hidden_from_picker(
                        &prov.id,
                        &m.id,
                        &state.desktop_settings.lmstudio_hidden_models,
                    )
            })
            .or_else(|| prov.models.first())
    {
        return Some(m.id.clone());
    }
    if prev_provider == Some(provider_id) {
        return state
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

fn resume_thread_on_ws_impl(state: &mut AppState, workspace_id: &str, thread_id: &str) {
    if state
        .pending_resume_threads_by_rpc_id
        .values()
        .any(|tid| tid == thread_id)
    {
        return;
    }
    let after_seq = state
        .thread_runtime_by_id
        .get(thread_id)
        .map(|rt| rt.last_event_seq)
        .filter(|&seq| seq > 0);
    let params = ThreadResumeParams {
        thread_id: thread_id.to_string(),
        after_seq,
    };
    if let Some(req_id) = state.send_ws_typed(workspace_id, "thread/resume", &params, false) {
        state
            .pending_resume_threads_by_rpc_id
            .insert(req_id, thread_id.to_string());
    }
}

fn start_draft_thread_creation_impl(state: &mut AppState, workspace_id: &str, draft_id: &str) {
    let (provider, model) = state
        .threads
        .iter()
        .find(|t| t.id == draft_id)
        .map(|t| (t.provider.clone(), t.model.clone()))
        .unwrap_or((None, None));
    let cwd = state.workspace_path(workspace_id);
    let params = ThreadStartParams {
        cwd,
        client_thread_id: Some(draft_id.to_string()),
        provider,
        model,
    };
    let queued: Vec<PendingThreadMessage> = state
        .pending_thread_messages
        .get(draft_id)
        .map(|q| q.iter().cloned().collect())
        .unwrap_or_default();
    let first_msg = queued.first().cloned();
    let timestamp_ms = state.wall_clock_ms();

    // The server answers a repeated `clientThreadId` with the same chat, so this can wait for
    // the workspace to start or reconnect.
    state.ensure_workspace_server_started(workspace_id);
    if let Some(rpc_id) = state.send_ws_typed(workspace_id, "thread/start", &params, true) {
        state
            .pending_draft_threads_by_rpc_id
            .insert(rpc_id, draft_id.to_string());
        let rt = state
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
        let rt = state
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

fn send_composer_turn_keeping_impl(
    state: &mut AppState,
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
            state
                .commands_by_workspace
                .get(workspace_id)
                .map(Vec::as_slice),
        )
    } else {
        None
    };
    state.ensure_workspace_server_started(workspace_id);
    // The server may execute adjacent requests concurrently. Keep the optimistic
    // message on screen, but do not start a turn with the previous model or effort.
    let request_id = if let Some(id) = state.pending_turn_setting_change(thread_id) {
        Some(id)
    } else if let Some((command_name, command_args)) = slash_command {
        let params = CommandExecuteParams {
            thread_id: thread_id.to_string(),
            name: command_name,
            arguments: Some(command_args),
            client_message_id: Some(client_id.clone()),
        };
        state.send_ws_typed(workspace_id, "command/execute", &params, true)
    } else {
        // Retry's hidden prompt only makes sense with the tool calls it asks to run again.
        let retry = state
            .thread_runtime_by_id
            .get(thread_id)
            .filter(|_| pending.text == HIDDEN_RETRY_TURN_PROMPT)
            .map(|rt| TurnRetrySpec {
                tool_item_ids: failed_tool_ids_to_retry(rt),
            })
            .filter(|spec| !spec.tool_item_ids.is_empty());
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
            retry,
            tools: None,
        };
        // A repeated `clientMessageId` is answered without starting a second turn, so the
        // send can wait for the workspace to start or reconnect.
        state.send_ws_typed(workspace_id, "turn/start", &params, true)
    };
    let Some(request_id) = request_id else {
        return;
    };
    let timestamp_ms = state.wall_clock_ms();
    let rt = state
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

fn send_turn_held_for_setting_change_impl(
    state: &mut AppState,
    workspace_id: &str,
    thread_id: &str,
    request_id: u64,
) {
    let Some(held) = state
        .thread_runtime_by_id
        .get_mut(thread_id)
        .and_then(|rt| {
            rt.remove_submission_where(|sub| {
                sub.status == ComposerSubmissionStatus::Sending(request_id)
            })
        })
    else {
        return;
    };
    // Reuse the client id so the existing optimistic row and retry state survive.
    state.send_composer_turn_keeping(workspace_id, thread_id, held.message, true);
}

fn finish_composer_turn_impl(state: &mut AppState, request_id: u64, result: Result<&Value, &str>) {
    let is_request =
        |sub: &ComposerSubmissionState| sub.status == ComposerSubmissionStatus::Sending(request_id);
    let Some((thread_id, rt)) = state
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
            state.emit_client_transcript_user_message(&thread_id, &text, cid.as_deref());
        }
        if replayed {
            state.dispatch(Action::Chat(ChatAction::HydrateThread(thread_id)));
        }
    }
}

fn finish_composer_steer_impl(
    state: &mut AppState,
    request_id: u64,
    result: &Result<Value, WsRpcError>,
) {
    let is_request =
        |sub: &ComposerSubmissionState| sub.status == ComposerSubmissionStatus::Sending(request_id);
    let Some(rt) = state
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
