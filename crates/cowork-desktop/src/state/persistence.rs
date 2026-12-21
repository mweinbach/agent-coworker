use super::*;

impl AppState {
    pub(super) fn reconcile_deleted_thread(&mut self, workspace_id: &str, thread_id: &str) {
        let mut removed_ids: Vec<String> = vec![thread_id.to_string()];
        let mut transcript_ids: Vec<String> = vec![thread_id.to_string()];
        let push_unique = |list: &mut Vec<String>, id: &str| {
            let trimmed = id.trim();
            if !trimmed.is_empty() && !list.iter().any(|existing| existing == trimmed) {
                list.push(trimmed.to_string());
            }
        };

        for t in &self.threads {
            if t.id == thread_id || t.session_id.as_deref() == Some(thread_id) {
                push_unique(&mut removed_ids, &t.id);
                push_unique(&mut transcript_ids, &t.id);
                if let Some(sid) = t.session_id.as_deref() {
                    push_unique(&mut removed_ids, sid);
                    push_unique(&mut transcript_ids, sid);
                }
                if let Some(legacy_id) = t.legacy_transcript_id.as_deref() {
                    push_unique(&mut transcript_ids, legacy_id);
                }
            }
        }

        self.threads
            .retain(|t| !removed_ids.iter().any(|id| id == &t.id));
        self.bump_threads_rev();
        self.workflow_runs.retain(|run| {
            run.session_id
                .as_deref()
                .is_none_or(|sid| !removed_ids.iter().any(|id| id == sid))
        });
        self.archived_threads
            .retain(|t| !removed_ids.iter().any(|id| id == &t.id));
        for id in &removed_ids {
            self.thread_runtime_by_id.remove(id);
            self.composer_drafts.remove(id);
            self.attachment_previews_by_key.remove(id);
            self.pending_upload_stages_by_key.remove(id);
            self.pending_thread_messages.remove(id);
            self.pending_local_transcript_request_by_thread.remove(id);
            self.chat_ui.prune_for_removed_thread(id);
            if let Some(subs) = self.subscribed_threads_by_workspace.get_mut(workspace_id) {
                subs.remove(id);
            }
        }
        if self
            .agent_viewer
            .as_ref()
            .is_some_and(|viewer| removed_ids.iter().any(|id| id == &viewer.thread_id))
        {
            self.agent_viewer = None;
        }
        if self
            .chat_ui
            .cancel_subagents_thread_id
            .as_deref()
            .is_some_and(|tid| removed_ids.iter().any(|id| id == tid))
        {
            self.chat_ui.cancel_subagents_thread_id = None;
            self.chat_ui.cancel_subagents_open = false;
        }
        if self
            .thread_window_target
            .as_deref()
            .is_some_and(|tid| removed_ids.iter().any(|id| id == tid))
        {
            self.thread_window_target = None;
        }
        if self
            .shell_ui
            .pending_delete_thread_id
            .as_deref()
            .is_some_and(|tid| removed_ids.iter().any(|id| id == tid))
        {
            self.shell_ui.pending_delete_thread_id = None;
        }
        if self
            .settings_ui
            .chats_confirm_delete_id
            .as_deref()
            .is_some_and(|tid| removed_ids.iter().any(|id| id == tid))
        {
            self.settings_ui.chats_confirm_delete_id = None;
        }

        let was_active_thread = self
            .nav
            .current()
            .active_thread_id
            .as_deref()
            .is_some_and(|tid| removed_ids.iter().any(|id| id == tid));
        self.nav.clear_thread_ids(&removed_ids);
        if was_active_thread {
            let new_key = self.composer_key();
            let next_text = self
                .composer_drafts
                .get(&new_key)
                .map(|d| d.text.as_str())
                .unwrap_or("");
            self.composer_edit = TextEdit::new(next_text);
        }
        if self
            .persisted_active_thread_id
            .as_deref()
            .is_some_and(|tid| removed_ids.iter().any(|id| id == tid))
        {
            self.persisted_active_thread_id = None;
        }

        if !transcript_ids.is_empty() {
            self.send_native(NativeCommand::DeleteLocalTranscripts {
                thread_ids: transcript_ids,
            });
        }

        if !self.scene_mode {
            self.persist_state();
        }
    }

    pub(super) fn enqueue_pending_workspace_defaults(
        &mut self,
        workspace_id: &str,
        params: SessionDefaultsApplyParams,
    ) {
        if let Some(existing) = self
            .pending_defaults_apply_by_workspace
            .get_mut(workspace_id)
        {
            merge_session_defaults_apply_params(&mut existing.params, params);
            existing.generation = existing.generation.saturating_add(1);
        } else {
            self.pending_defaults_apply_by_workspace.insert(
                workspace_id.to_string(),
                PendingWorkspaceDefaultsApply {
                    params,
                    generation: 1,
                },
            );
        }
    }

    pub(super) fn flush_pending_workspace_defaults(
        &mut self,
        workspace_id: &str,
        connection_ready: bool,
    ) {
        if !connection_ready && !self.is_workspace_ws_connected(workspace_id) {
            return;
        }
        let Some(pending) = self
            .pending_defaults_apply_by_workspace
            .get(workspace_id)
            .cloned()
        else {
            return;
        };
        let already_in_flight =
            self.in_flight_defaults_apply_by_rpc_id
                .values()
                .any(|(ws_id, in_flight_gen)| {
                    ws_id == workspace_id && *in_flight_gen == pending.generation
                });
        if already_in_flight {
            return;
        }
        let mut params = pending.params;
        if params.cwd.is_none() {
            params.cwd = self.workspace_path(workspace_id);
        }
        // Drop any stale thread_id that is no longer an active non-draft, non-task thread in this workspace.
        params.thread_id = params.thread_id.filter(|tid| {
            self.threads.iter().find(|t| t.id == *tid).is_some_and(|t| {
                t.workspace_id == workspace_id && !t.draft && t.source_task_id.is_none()
            })
        });
        if let Some(req_id) = self.send_ws_typed(
            workspace_id,
            "cowork/session/defaults/apply",
            &params,
            false,
        ) {
            self.in_flight_defaults_apply_by_rpc_id
                .insert(req_id, (workspace_id.to_string(), pending.generation));
        }
    }

    pub(super) fn flush_pending_expired_archived_deletes(&mut self, workspace_id: &str) {
        let mut to_delete: Vec<String> = Vec::new();
        self.pending_expired_archived_deletes
            .retain(|(ws_id, tid)| {
                if ws_id == workspace_id {
                    if !to_delete.iter().any(|existing| existing == tid) {
                        to_delete.push(tid.clone());
                    }
                    false
                } else {
                    true
                }
            });
        if to_delete.is_empty() {
            return;
        }
        let cwd = self.workspace_path(workspace_id);
        for target_session_id in to_delete {
            if self
                .pending_delete_threads_by_rpc_id
                .values()
                .any(|existing| existing == &target_session_id)
            {
                continue;
            }
            let params = SessionDeleteParams {
                cwd: cwd.clone(),
                target_session_id: target_session_id.clone(),
                if_archived_at: None,
            };
            if let Some(req_id) =
                self.send_ws_typed(workspace_id, "cowork/session/delete", &params, false)
            {
                self.pending_delete_threads_by_rpc_id
                    .insert(req_id, target_session_id);
            }
        }
    }

    /// Enforces `desktop_settings.archived_chats_auto_delete_days` by pruning expired archived
    /// threads, removing their local transcripts, and requesting server-side session deletion
    /// (immediately when connected, or once the workspace WS initializes).
    pub(super) fn enforce_archived_chat_retention(&mut self, workspace_filter: Option<&str>) {
        let days = self.desktop_settings.archived_chats_auto_delete_days;
        if days == 0 {
            return;
        }
        let threshold_ms = i64::from(days).saturating_mul(86_400_000);
        let now_ms = self.wall_clock_ms();

        // Collect `(workspace_id, thread_id, server_session_id, is_draft)`.
        let mut expired: Vec<(String, String, Option<String>, bool)> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();

        for t in &self.threads {
            if !t.archived {
                continue;
            }
            if workspace_filter.is_some_and(|ws| t.workspace_id != ws) {
                continue;
            }
            let archived_at = t.archived_at.unwrap_or(t.updated_at);
            if archived_at > 0
                && now_ms.saturating_sub(archived_at) > threshold_ms
                && seen_ids.insert(t.id.clone())
            {
                let server_sid = if t.draft {
                    None
                } else {
                    Some(
                        t.session_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(t.id.as_str())
                            .to_string(),
                    )
                };
                expired.push((t.workspace_id.clone(), t.id.clone(), server_sid, t.draft));
            }
        }

        for a in &self.archived_threads {
            if workspace_filter.is_some_and(|ws| a.workspace_id != ws) {
                continue;
            }
            if a.archived_at > 0
                && now_ms.saturating_sub(a.archived_at) > threshold_ms
                && seen_ids.insert(a.id.clone())
            {
                expired.push((
                    a.workspace_id.clone(),
                    a.id.clone(),
                    Some(a.id.clone()),
                    false,
                ));
            }
        }

        if expired.is_empty() {
            return;
        }

        for (ws_id, thread_id, server_sid, is_draft) in expired {
            self.reconcile_deleted_thread(&ws_id, &thread_id);
            if !is_draft
                && let Some(target_session_id) = server_sid
                && !self
                    .pending_delete_threads_by_rpc_id
                    .values()
                    .any(|existing| existing == &target_session_id)
            {
                if self.is_workspace_ws_connected(&ws_id) {
                    let params = SessionDeleteParams {
                        cwd: self.workspace_path(&ws_id),
                        target_session_id: target_session_id.clone(),
                        if_archived_at: None,
                    };
                    if let Some(req_id) =
                        self.send_ws_typed(&ws_id, "cowork/session/delete", &params, false)
                    {
                        self.pending_delete_threads_by_rpc_id
                            .insert(req_id, target_session_id);
                    }
                } else if !self
                    .pending_expired_archived_deletes
                    .iter()
                    .any(|(w, t)| w == &ws_id && t == &target_session_id)
                {
                    self.pending_expired_archived_deletes
                        .push((ws_id, target_session_id));
                }
            }
        }
    }

    pub(super) fn record_thread_workspace(&mut self, thread_id: &str, workspace_id: &str) {
        if !workspace_id.is_empty()
            && let Some(rt) = self.thread_runtime_by_id.get_mut(thread_id)
        {
            rt.workspace_id = Some(workspace_id.to_string());
        }
    }

    pub(super) fn pending_thread_rpc_belongs_to_workspace(
        &self,
        rpc_id: u64,
        thread_id: &str,
        workspace_id: &str,
    ) -> bool {
        match self.pending_rpc_meta.get(&rpc_id) {
            Some(meta) => meta.workspace_id == workspace_id,
            None => self.workspace_for_thread_strict(thread_id) == Some(workspace_id),
        }
    }

    pub(super) fn workspace_for_thread_strict(&self, thread_id: &str) -> Option<&str> {
        self.threads
            .iter()
            .find(|t| t.id == thread_id)
            .map(|t| t.workspace_id.as_str())
            .or_else(|| {
                self.archived_threads
                    .iter()
                    .find(|t| t.id == thread_id)
                    .map(|t| t.workspace_id.as_str())
            })
            .or_else(|| {
                self.agent_viewer
                    .as_ref()
                    .filter(|v| v.agent_id == thread_id && v.thread_id != thread_id)
                    .and_then(|v| {
                        self.threads
                            .iter()
                            .find(|t| t.id == v.thread_id)
                            .map(|t| t.workspace_id.as_str())
                            .or_else(|| {
                                self.archived_threads
                                    .iter()
                                    .find(|t| t.id == v.thread_id)
                                    .map(|t| t.workspace_id.as_str())
                            })
                            .or_else(|| {
                                self.thread_runtime_by_id
                                    .get(&v.thread_id)
                                    .and_then(|rt| rt.workspace_id.as_deref())
                            })
                    })
            })
            .or_else(|| {
                self.thread_runtime_by_id
                    .iter()
                    .find_map(|(parent_id, rt)| {
                        if rt.agents.iter().any(|a| a.agent_id == thread_id) {
                            self.threads
                                .iter()
                                .find(|t| t.id == *parent_id)
                                .map(|t| t.workspace_id.as_str())
                                .or_else(|| {
                                    self.archived_threads
                                        .iter()
                                        .find(|t| t.id == *parent_id)
                                        .map(|t| t.workspace_id.as_str())
                                })
                                .or(rt.workspace_id.as_deref())
                        } else {
                            None
                        }
                    })
            })
            .or_else(|| {
                self.thread_runtime_by_id
                    .get(thread_id)
                    .and_then(|rt| rt.workspace_id.as_deref())
            })
    }

    pub(super) fn workspace_for_thread(&self, thread_id: &str) -> Option<String> {
        self.workspace_for_thread_strict(thread_id)
            .map(str::to_owned)
            .or_else(|| self.active_workspace_id.clone())
    }

    pub(crate) fn workspace_path(&self, workspace_id: &str) -> Option<String> {
        self.workspaces
            .iter()
            .find(|w| w.id == workspace_id)
            .map(|w| w.path.clone())
    }

    pub(super) fn persistable_composer_drafts(&self) -> HashMap<String, ComposerDraft> {
        let mut drafts = self.composer_drafts.clone();
        // `begin_window_turn` already brought this window's composer up to date with a newer
        // draft from another window, so its live text is this window's own latest edit.
        let active_key = self.composer_key();
        let live_text = self.composer_edit.text.clone();
        if !live_text.is_empty() || drafts.contains_key(&active_key) {
            drafts.entry(active_key).or_default().text = live_text;
        }
        // An archived chat can be restored, so its unsent draft is saved with it.
        let valid_threads: HashSet<&str> = self
            .threads
            .iter()
            .filter(|t| !t.draft && t.source_task_id.is_none())
            .map(|t| t.id.as_str())
            .collect();
        let valid_project_workspaces: HashSet<&str> = self
            .workspaces
            .iter()
            .filter(|w| !w.one_off_chat && !w.archived)
            .map(|w| w.id.as_str())
            .collect();
        drafts
            .into_iter()
            .filter(|(k, d)| {
                let valid_key = k == "new:oneOff"
                    || k.strip_prefix("new:project:")
                        .is_some_and(|ws_id| valid_project_workspaces.contains(ws_id))
                    || valid_threads.contains(k.as_str());
                valid_key
                    && (!d.text.is_empty()
                        || !d.attachments.is_empty()
                        || !d.references.is_empty()
                        || d.provider.is_some()
                        || d.model.is_some()
                        || d.reasoning_effort.is_some())
            })
            .collect()
    }

    /// Captures ephemeral navigation, pane, and unsaved composer state for `App::dev_state`.
    #[cfg(debug_assertions)]
    pub(crate) fn capture_dev_restart_state(
        &self,
        active_workspace_id: Option<String>,
        composer_key: String,
    ) -> DevRestartState {
        DevRestartState {
            version: DEV_RESTART_STATE_VERSION,
            nav: self.nav.current().clone(),
            active_workspace_id,
            sidebar_open: self.sidebar.is_open(),
            sidebar_width: self.sidebar.width(),
            context_sidebar_open: self.context_sidebar.is_open(),
            context_sidebar_width: self.context_sidebar.width(),
            command_palette_open: self.command_palette_open,
            command_palette_query: self.command_palette_query.clone(),
            search_overlay_open: self.shell_ui.search_overlay_open,
            composer_key,
            composer_text: self.composer_edit.text.clone(),
        }
    }

    /// Re-applies ephemeral UI state captured right before a dev restart once persisted data loads.
    #[cfg(debug_assertions)]
    pub(crate) fn apply_pending_dev_state(&mut self) {
        let Some(saved) = self.pending_dev_state.take() else {
            return;
        };
        if saved.version != DEV_RESTART_STATE_VERSION {
            return;
        }
        if let Some(ws_id) = saved.active_workspace_id
            && self.active_workspace_id.as_deref() != Some(ws_id.as_str())
            && let Some((path, yolo)) = self
                .workspaces
                .iter()
                .find(|w| w.id == ws_id && !w.archived)
                .map(|w| (w.path.clone(), w.yolo))
        {
            self.active_workspace_id = Some(ws_id.clone());
            self.clear_mcp_auth_drafts();
            self.send_native(NativeCommand::StartWorkspaceServer {
                workspace_id: ws_id,
                path,
                yolo,
            });
        }
        let mut nav = saved.nav;
        if let Some(ref tid) = nav.active_thread_id {
            let valid = self.threads.iter().any(|t| t.id == *tid && !t.archived);
            if !valid {
                nav.active_thread_id = self.nav.current().active_thread_id.clone();
            } else if self.persisted_active_thread_id.as_deref() != Some(tid.as_str()) {
                self.request_local_transcript(tid);
            }
        }
        self.nav.replace_current(nav);
        self.sidebar.set_open(saved.sidebar_open);
        if saved.sidebar_width.is_finite() && saved.sidebar_width > 0.0 {
            self.sidebar.set_width(saved.sidebar_width);
        }
        self.context_sidebar.set_open(saved.context_sidebar_open);
        if saved.context_sidebar_width.is_finite() && saved.context_sidebar_width > 0.0 {
            self.context_sidebar.set_width(saved.context_sidebar_width);
        }
        self.command_palette_open = saved.command_palette_open;
        self.command_palette_query = saved.command_palette_query.clone();
        if !saved.command_palette_query.is_empty() {
            self.command_palette_edit = TextEdit::new(&saved.command_palette_query);
        }
        self.shell_ui.search_overlay_open = saved.search_overlay_open;
        if !saved.composer_text.is_empty() && self.composer_key() == saved.composer_key {
            self.composer_edit = TextEdit::new(&saved.composer_text);
            self.composer_drafts
                .entry(saved.composer_key)
                .or_default()
                .text = saved.composer_text;
        }
        self.settle_after_navigation = true;
    }

    pub(crate) fn persist_state_for_shutdown(&mut self) {
        if self.services.native_tx.is_some() && !self.native_ready {
            return;
        }
        self.flush_persist_state_now();
    }

    /// Relative delay in seconds until a debounced `persist_state()` flush is due (`tx.wake_at`).
    pub(crate) fn next_persist_wake_delay_secs(&self) -> Option<f64> {
        if self.services.native_tx.is_some() && !self.native_ready {
            return None;
        }
        self.persist_dirty_since.map(|since| {
            PERSIST_DEBOUNCE
                .saturating_sub(since.elapsed())
                .as_secs_f64()
        })
    }

    /// Flushes a coalesced `persist_state()` snapshot once the debounce window has elapsed.
    pub(crate) fn tick_persist_timer(&mut self) {
        if self
            .persist_dirty_since
            .is_some_and(|since| since.elapsed() >= PERSIST_DEBOUNCE)
        {
            if self.services.native_tx.is_some() && !self.native_ready {
                return;
            }
            self.flush_persist_state_now();
        }
    }

    pub(super) fn persist_state(&mut self) {
        if self.window_mode == WindowMode::Thread {
            return;
        }
        if self.services.native_tx.is_some() {
            if !self.native_ready {
                return;
            }
            if self.pending_removed_workspace_ids.is_empty() {
                if self.persist_dirty_since.is_none() {
                    self.persist_dirty_since = Some(std::time::Instant::now());
                    if let Some(waker) = self
                        .services
                        .poll_waker
                        .as_ref()
                        .or(self.services.waker.as_ref())
                        && self
                            .services
                            .wake_pending
                            .as_ref()
                            .is_none_or(|flag| !flag.swap(true, Ordering::AcqRel))
                    {
                        (waker)();
                    }
                }
                return;
            }
        }
        self.flush_persist_state_now();
    }

    /// Loads a saved task-creation draft into the (shared) task form.
    pub(super) fn apply_task_creation_draft(&mut self, draft: &TaskCreationDraftState) {
        self.shell_ui.task_create_open = true;
        self.shell_ui.task_create_title_edit = TextEdit::new(&draft.title);
        self.shell_ui.task_create_objective_edit = TextEdit::new(&draft.objective);
        if !draft.idempotency_key.trim().is_empty() {
            self.shell_ui.task_create_idempotency_key =
                Some((draft.workspace_id.clone(), draft.idempotency_key.clone()));
        }
    }

    /// Restores a draft saved for another project once that project becomes active, as long
    /// as the task form is not already holding a different draft.
    pub(super) fn restore_deferred_task_creation_draft(&mut self) {
        let Some(draft) = self.deferred_task_creation_draft.as_ref() else {
            return;
        };
        if self.active_workspace_id.as_deref() != Some(draft.workspace_id.as_str()) {
            return;
        }
        let form_empty = self.shell_ui.task_create_title_edit.text.trim().is_empty()
            && self
                .shell_ui
                .task_create_objective_edit
                .text
                .trim()
                .is_empty();
        if !form_empty {
            return;
        }
        if let Some(draft) = self.deferred_task_creation_draft.take() {
            self.apply_task_creation_draft(&draft);
        }
    }

    pub(super) fn current_task_creation_draft(&self) -> TaskCreationDraftState {
        let title = self.shell_ui.task_create_title_edit.text.trim().to_owned();
        let objective = self
            .shell_ui
            .task_create_objective_edit
            .text
            .trim()
            .to_owned();
        let (workspace_id, idempotency_key) = self
            .shell_ui
            .task_create_idempotency_key
            .clone()
            .unwrap_or_else(|| {
                (
                    self.active_workspace_id.clone().unwrap_or_default(),
                    String::new(),
                )
            });
        let draft = TaskCreationDraftState {
            workspace_id,
            title,
            objective,
            idempotency_key,
        };
        if !draft.is_empty() {
            draft
        } else if let Some(deferred) = self.deferred_task_creation_draft.as_ref() {
            deferred.clone()
        } else {
            TaskCreationDraftState::default()
        }
    }

    fn flush_persist_state_now(&mut self) {
        self.persist_dirty_since = None;
        let raw_active_tid = if self.window_mode == WindowMode::Main {
            self.nav.current().active_thread_id.clone()
        } else {
            self.persisted_active_thread_id.clone()
        };
        let active_thread_id = raw_active_tid.filter(|tid| {
            self.threads
                .iter()
                .find(|t| &t.id == tid)
                .is_none_or(|t| !t.draft && t.source_task_id.is_none())
        });
        if self.window_mode == WindowMode::Main {
            self.persisted_active_thread_id = active_thread_id.clone();
        }
        let snapshot = PersistedDesktopState {
            settings: self.desktop_settings.clone(),
            workspaces: self.workspaces.clone(),
            threads: self.persistable_threads(),
            workspace_order: self.workspace_order.clone(),
            collapsed_workspace_ids: self.collapsed_workspace_ids.iter().cloned().collect(),
            collapsed_sidebar_sections: self.collapsed_sidebar_sections.iter().copied().collect(),
            active_workspace_id: self.active_workspace_id.clone(),
            active_thread_id,
            onboarding: self.onboarding.clone(),
            feature_flags: self.feature_flag_overrides.clone(),
            product_analytics: self.product_analytics.clone(),
            composer_drafts: self.persistable_composer_drafts(),
            task_creation_draft: self.current_task_creation_draft(),
            legacy_research_draft: None,
            preserve_unlisted_workspaces: true,
            removed_workspace_ids: self.pending_removed_workspace_ids.drain().collect(),
        };
        self.send_native(NativeCommand::SavePersistedState(Box::new(snapshot)));
    }

    pub(super) fn request_workspace_list_refresh(&mut self, workspace_id: &str) {
        if self
            .pending_workspace_list_rpcs
            .values()
            .any(|(ws_id, _)| ws_id == workspace_id)
        {
            self.workspace_list_refresh_queued
                .insert(workspace_id.to_owned());
            return;
        }
        let req_id = self.send_ws_request(workspace_id, "workspace/list", json!({}), true);
        self.pending_workspace_list_rpcs.insert(
            req_id,
            (workspace_id.to_owned(), self.workspace_mutation_seq),
        );
    }

    pub(super) fn reconcile_workspace_list_response(&mut self, entries: &[Value]) {
        let mut existing_ids: HashSet<String> =
            self.workspaces.iter().map(|w| w.id.clone()).collect();
        let mut existing_paths: HashSet<String> = self
            .workspaces
            .iter()
            .map(|w| crate::native::persistence::normalize_workspace_path_key(&w.path))
            .collect();
        let mut added_ids: Vec<String> = Vec::new();

        for entry in entries {
            let Some(ws) = crate::native::persistence::core_workspace_from_value(entry) else {
                continue;
            };
            if ws.id.trim().is_empty() || ws.path.trim().is_empty() {
                continue;
            }
            let path_key = crate::native::persistence::normalize_workspace_path_key(&ws.path);
            if existing_ids.contains(&ws.id) || existing_paths.contains(&path_key) {
                continue;
            }
            existing_ids.insert(ws.id.clone());
            existing_paths.insert(path_key);
            if !self.workspace_order.iter().any(|id| id == &ws.id) {
                self.workspace_order.push(ws.id.clone());
            }
            added_ids.push(ws.id.clone());
            self.workspaces.push(ws);
        }

        if !added_ids.is_empty() {
            self.bump_workspaces_rev();
            if self.active_workspace_id.is_none() {
                self.active_workspace_id = added_ids.first().cloned();
                self.clear_mcp_auth_drafts();
            }
            self.persist_state();
            for ws_id in added_ids {
                self.ensure_workspace_server_started(&ws_id);
            }
        }
    }

    pub fn skill_improvement_status_for_workspace(&self, workspace_id: &str) -> Option<&Value> {
        self.workspace_runtime_by_id
            .get(workspace_id)
            .and_then(|rt| rt.skill_improvement_status.as_ref())
    }

    pub(super) fn reconcile_source_task_locks_for_workspace(&mut self, workspace_id: &str) {
        let mut active_locks: HashMap<String, SourceTaskLock> = HashMap::new();
        for task in self
            .tasks
            .iter()
            .filter(|t| t.workspace_id == workspace_id && !t.is_terminal())
        {
            let Some(src_sid) = task
                .source_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let lock = SourceTaskLock {
                task_id: task.id.clone(),
                task_title: task.title.clone(),
                read_only: true,
            };
            active_locks.insert(src_sid.to_string(), lock.clone());
            // Also key by local thread ID when a thread's canonical session_id differs.
            for thread in self.threads.iter().filter(|th| {
                th.workspace_id == workspace_id
                    && (th.id == src_sid || th.session_id.as_deref() == Some(src_sid))
            }) {
                active_locks.insert(thread.id.clone(), lock.clone());
            }
        }

        let ws_thread_ids: HashSet<String> = self
            .threads
            .iter()
            .filter(|th| th.workspace_id == workspace_id)
            .map(|th| th.id.clone())
            .collect();
        let ws_task_ids: HashSet<String> = self
            .tasks
            .iter()
            .filter(|t| t.workspace_id == workspace_id)
            .map(|t| t.id.clone())
            .collect();

        for (tid, rt) in self.thread_runtime_by_id.iter_mut() {
            if let Some(lock) = active_locks.get(tid) {
                if rt.source_task.as_ref() != Some(lock) {
                    rt.source_task = Some(lock.clone());
                    rt.bump_error_items();
                }
            } else if rt.source_task.as_ref().is_some_and(|existing| {
                ws_thread_ids.contains(tid) || ws_task_ids.contains(&existing.task_id)
            }) {
                rt.source_task = None;
                rt.bump_error_items();
            }
        }

        for (tid, lock) in active_locks {
            let rt = self.thread_runtime_by_id.entry(tid).or_default();
            if rt.source_task.as_ref() != Some(&lock) {
                rt.source_task = Some(lock);
                rt.bump_error_items();
            }
        }
    }

    fn upsert_task_summary(&mut self, summary: TaskSummaryView) {
        if let Some(existing) = self.tasks.iter_mut().find(|t| t.id == summary.id) {
            *existing = summary;
        } else {
            self.tasks.insert(0, summary);
        }
    }

    pub(super) fn apply_task_record_update(&mut self, workspace_id: &str, val: &Value) {
        self.apply_task_record_update_inner(workspace_id, val, None);
    }

    pub(super) fn apply_task_record_update_inner(
        &mut self,
        workspace_id: &str,
        val: &Value,
        skip_artifact_refresh_id: Option<&str>,
    ) {
        let Some(mut task) = parse_task_record(val, workspace_id) else {
            return;
        };
        if val
            .get("questions")
            .is_some_and(|q| q.is_array() || q.is_object())
            && !self.pending_task_questions_rpcs.values().any(|pending| {
                pending.workspace_id == workspace_id && pending.task_id == task.summary.id
            })
        {
            let open_qids: HashSet<String> =
                crate::views::shell::tasks::extract_task_questions(&task.questions)
                    .into_iter()
                    .map(|q| q.id)
                    .collect();
            self.shell_ui
                .task_question_answers
                .retain(|(tid, qid), _| tid != &task.summary.id || open_qids.contains(qid));
            self.shell_ui
                .task_question_reply_edits
                .retain(|(tid, qid), _| tid != &task.summary.id || open_qids.contains(qid));
        }
        let mut stale_artifact_ids_to_refresh: Vec<String> = Vec::new();
        if let Some(existing) = self
            .active_task
            .as_ref()
            .filter(|t| t.summary.id == task.summary.id)
        {
            if task.runs.is_empty() && !existing.runs.is_empty() {
                task.runs = existing.runs.clone();
            }
            let revision_changed = task.summary.revision != existing.summary.revision;
            for (vid, preview) in &existing.artifact_previews_by_version_id {
                task.artifact_previews_by_version_id
                    .entry(vid.clone())
                    .or_insert_with(|| preview.clone());
            }
            if !revision_changed {
                if task.active_artifact_detail.is_none() {
                    task.active_artifact_detail = existing.active_artifact_detail.clone();
                }
                if task.selected_artifact_version_id.is_none() {
                    task.selected_artifact_version_id =
                        existing.selected_artifact_version_id.clone();
                }
                for (k, v) in &existing.artifact_details_by_id {
                    task.artifact_details_by_id
                        .entry(k.clone())
                        .or_insert_with(|| v.clone());
                }
                for (aid, detail) in &task.artifact_details_by_id {
                    if task
                        .artifacts
                        .iter()
                        .find(|art| art.id == *aid)
                        .is_some_and(|art| {
                            art.latest_version_id.is_none() && art.accepted_version_id.is_none()
                        })
                    {
                        reconcile_artifact_detail_into_list(&mut task.artifacts, aid, detail);
                    }
                }
            } else {
                // Task revision changed (for example after `capture_artifact_version` or a remote
                // update): invalidate cached artifact details so stale `acceptedVersionId` /
                // `latestVersionId` are never treated as authoritative, and re-fetch them.
                let mut to_refresh: Vec<String> = existing
                    .artifact_details_by_id
                    .keys()
                    .filter(|aid| task.artifacts.iter().any(|art| art.id == **aid))
                    .cloned()
                    .collect();
                if let Some(active_aid) = existing
                    .active_artifact_detail
                    .as_ref()
                    .and_then(|d| {
                        d.get("artifact")
                            .and_then(|a| a.get("id"))
                            .or_else(|| d.get("id").or_else(|| d.get("artifactId")))
                            .and_then(Value::as_str)
                    })
                    .filter(|aid| task.artifacts.iter().any(|art| art.id == *aid))
                    && !to_refresh
                        .iter()
                        .any(|existing_id| existing_id == active_aid)
                {
                    to_refresh.push(active_aid.to_string());
                }
                to_refresh.sort();
                to_refresh.retain(|aid| Some(aid.as_str()) != skip_artifact_refresh_id);
                stale_artifact_ids_to_refresh = to_refresh;
            }
        }
        self.upsert_task_summary(task.summary.clone());
        self.reconcile_source_task_locks_for_workspace(workspace_id);
        // The server deliberately leaves these sessions out of ordinary thread/list responses.
        let mut linked_threads_changed = false;
        for linked in &task.threads {
            if let Some(thread) = self
                .threads
                .iter_mut()
                .find(|thread| thread.id == linked.session_id)
            {
                if thread.source_task_id.as_deref() != Some(task.summary.id.as_str()) {
                    thread.source_task_id = Some(task.summary.id.clone());
                    linked_threads_changed = true;
                }
                if thread.title != linked.title {
                    thread.title.clone_from(&linked.title);
                    linked_threads_changed = true;
                }
            } else {
                self.threads.push(ThreadRecord {
                    id: linked.session_id.clone(),
                    session_id: Some(linked.session_id.clone()),
                    workspace_id: workspace_id.to_owned(),
                    source_task_id: Some(task.summary.id.clone()),
                    title: linked.title.clone(),
                    ..Default::default()
                });
                linked_threads_changed = true;
            }
        }
        if linked_threads_changed {
            self.bump_threads_rev();
        }
        let viewing_this_task = match self.nav.current().active_task_id.as_deref() {
            Some(nav_tid) => nav_tid == task.summary.id,
            None => self
                .active_task
                .as_ref()
                .is_some_and(|t| t.summary.id == task.summary.id),
        };
        let task_id_for_refresh = task.summary.id.clone();
        if viewing_this_task {
            self.active_task = Some(task);
            for artifact_id in stale_artifact_ids_to_refresh {
                if let Some(req_id) = self.send_task_ws(
                    workspace_id,
                    "task/artifact/read",
                    json!({
                        "taskId": task_id_for_refresh,
                        "artifactId": artifact_id,
                    }),
                ) {
                    self.pending_task_artifact_rpcs.insert(
                        req_id,
                        PendingTaskArtifactRpc {
                            workspace_id: workspace_id.to_string(),
                            task_id: task_id_for_refresh.clone(),
                            artifact_id,
                            version_id: None,
                        },
                    );
                }
            }
        }
    }

    pub(super) fn request_artifact_version_preview(
        &mut self,
        workspace_id: &str,
        task_id: &str,
        artifact_id: &str,
        version_id: &str,
    ) {
        if let Some(req_id) = self.send_task_ws(
            workspace_id,
            "task/artifact/version/preview",
            json!({
                "taskId": task_id,
                "artifactId": artifact_id,
                "versionId": version_id,
            }),
        ) {
            self.pending_task_artifact_rpcs.insert(
                req_id,
                PendingTaskArtifactRpc {
                    workspace_id: workspace_id.to_string(),
                    task_id: task_id.to_string(),
                    artifact_id: artifact_id.to_string(),
                    version_id: Some(version_id.to_string()),
                },
            );
        }
    }
}
