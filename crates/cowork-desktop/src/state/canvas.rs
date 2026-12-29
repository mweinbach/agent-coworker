use super::*;

impl AppState {
    fn effective_canvas_revision_poll_secs(&self) -> f64 {
        if self.services.ws_tx.is_some() {
            CANVAS_LIVE_REVISION_POLL_SECS
        } else {
            CANVAS_REVISION_POLL_SECS
        }
    }

    /// Relative delay in seconds until the next Canvas autosave or revision poll (`tx.wake_at`).
    pub fn next_canvas_wake_delay_secs(&self) -> Option<f64> {
        self.next_canvas_wake_at()
            .map(|due| (due - self.now_secs).max(0.0))
    }

    /// Next wall-clock instant (`now_secs` units) when Canvas autosave or revision polling is due.
    pub fn next_canvas_wake_at(&self) -> Option<f64> {
        next_canvas_wake_at_impl(self)
    }

    /// Runs debounced Canvas autosave (`0.6s`) and revision polling (`1.5s` in tests, `15s` fallback
    /// when live WebSocket push notifications are connected).
    pub fn tick_canvas_timers(&mut self) -> bool {
        tick_canvas_timers_impl(self)
    }

    #[doc(hidden)]
    pub fn sync_preview_ui(&mut self) {
        sync_preview_ui_impl(self)
    }

    fn workspace_paths_match(&self, workspace_id: &str, lhs: &str, rhs: &str) -> bool {
        workspace_paths_match_impl(self, workspace_id, lhs, rhs)
    }

    pub(super) fn open_presentation_preview(
        &mut self,
        workspace_id: String,
        workspace_root: String,
        resolved_path: String,
    ) {
        open_presentation_preview_impl(self, workspace_id, workspace_root, resolved_path)
    }

    fn request_presentation_preview(
        &mut self,
        workspace_id: String,
        workspace_root: String,
        resolved_path: String,
    ) {
        request_presentation_preview_impl(self, workspace_id, workspace_root, resolved_path)
    }

    /// Asks for the slides of a presentation that only its contents gave away.
    pub(super) fn request_missing_slides(&mut self) {
        let Some(preview) = self.active_file_preview.as_ref() else {
            return;
        };
        let is_waiting = preview.presentation.as_ref().is_some_and(|p| p.loading);
        if !is_waiting || is_presentation_preview_path(&preview.path) {
            return;
        }
        let (workspace_id, path) = (preview.workspace_id.clone(), preview.path.clone());
        if let Some(root) = self.workspace_path(&workspace_id) {
            self.request_presentation_preview(workspace_id, root, path);
        }
    }

    pub(super) fn apply_presentation_preview_response(&mut self, request_id: u64, payload: &Value) {
        apply_presentation_preview_response_impl(self, request_id, payload)
    }

    pub(super) fn apply_presentation_preview_error(&mut self, request_id: u64, err: &WsRpcError) {
        apply_presentation_preview_error_impl(self, request_id, err)
    }

    pub(super) fn open_canvas_document(&mut self, workspace_id: String, path: String) {
        let resolved_path = self.resolve_workspace_fs_path(&workspace_id, &path);
        self.request_canvas_transition(PendingCanvasTransition::OpenDocument {
            workspace_id,
            path: resolved_path,
        });
    }

    fn open_canvas_document_now(&mut self, workspace_id: String, resolved_path: String) {
        open_canvas_document_now_impl(self, workspace_id, resolved_path)
    }

    fn request_canvas_transition(&mut self, transition: PendingCanvasTransition) {
        request_canvas_transition_impl(self, transition)
    }

    pub(super) fn complete_canvas_transition(&mut self, transition: PendingCanvasTransition) {
        self.pending_canvas_transition = None;
        self.canvas_discard_confirm = None;
        match transition {
            PendingCanvasTransition::Close => self.force_close_canvas_document(),
            PendingCanvasTransition::OpenDocument { workspace_id, path } => {
                self.open_canvas_document_now(workspace_id, path);
            }
        }
    }

    /// Captures `prev`'s unsaved draft together with what it needs to detect, after a
    /// replacement open, that the file changed underneath it. Call before dropping `prev`'s
    /// pending RPCs.
    fn preserve_canvas_draft(&self, prev: &CanvasDocumentSession) -> PreservedCanvasDraft {
        preserve_canvas_draft_impl(self, prev)
    }

    pub(super) fn reopen_canvas_document_after_rename(&mut self, new_path: String) {
        reopen_canvas_document_after_rename_impl(self, new_path)
    }

    pub(super) fn reload_canvas_document(&mut self) {
        reload_canvas_document_impl(self)
    }

    pub(super) fn close_canvas_document(&mut self) {
        self.request_canvas_transition(PendingCanvasTransition::Close);
    }

    pub(super) fn force_close_canvas_document(&mut self) {
        force_close_canvas_document_impl(self)
    }

    /// Starts a Canvas edit request. The prompt only names the file path, so any unsaved
    /// draft is saved first and the request goes out after that save succeeds; when the
    /// draft cannot be saved the request is not sent and the prompt stays in the field.
    pub(super) fn submit_canvas_edit_request(&mut self, pending: PendingCanvasPrompt) {
        submit_canvas_edit_request_impl(self, pending)
    }

    /// Sends a waiting Canvas edit request once its draft revision is on disk.
    fn resume_pending_canvas_prompt(&mut self) {
        resume_pending_canvas_prompt_impl(self)
    }

    /// Drops a waiting Canvas edit request after its save failed, keeping the prompt text.
    fn fail_pending_canvas_prompt(&mut self) {
        if self.pending_canvas_prompt.take().is_some() {
            self.chat_ui.canvas.local_error = Some(
                "The document could not be saved, so the edit request was not sent. Fix the save problem and send again."
                    .to_string(),
            );
        }
    }

    fn dispatch_canvas_edit_request(&mut self, pending: PendingCanvasPrompt) {
        if self.chat_ui.canvas.prompt_edit.text.trim() == pending.request {
            self.chat_ui.canvas.prompt_edit.clear();
        }
        self.chat_ui.canvas.local_error = None;
        self.dispatch(Action::Chat(ChatAction::SendMessage {
            thread_id: Some(pending.thread_id),
            text: pending.text,
            busy_policy: pending.busy_policy,
            attachments: Vec::new(),
            references: pending.references,
        }));
    }

    pub(super) fn request_canvas_save(&mut self) {
        request_canvas_save_impl(self)
    }

    pub(super) fn request_canvas_save_as(
        &mut self,
        path: String,
        document_id: Option<String>,
        generation: Option<u64>,
    ) {
        request_canvas_save_as_impl(self, path, document_id, generation)
    }

    fn request_canvas_revision(&mut self) {
        request_canvas_revision_impl(self)
    }

    pub(super) fn apply_canvas_rpc_response(
        &mut self,
        request_id: u64,
        method: &str,
        payload: &Value,
    ) -> bool {
        apply_canvas_rpc_response_impl(self, request_id, method, payload)
    }

    pub(super) fn apply_canvas_rpc_error(
        &mut self,
        request_id: u64,
        method: &str,
        err: &WsRpcError,
    ) {
        apply_canvas_rpc_error_impl(self, request_id, method, err)
    }

    pub(crate) fn refresh_editor_preview(&mut self, workspace_id: &str, path: &str) {
        refresh_editor_preview_impl(self, workspace_id, path)
    }

    pub(crate) fn apply_workspace_file_changed(&mut self, workspace_id: &str, params: &Value) {
        apply_workspace_file_changed_impl(self, workspace_id, params)
    }

    pub(super) fn iso_timestamp_now(&self) -> String {
        let millis = self.wall_clock_ms();
        chrono::DateTime::<chrono::Utc>::from_timestamp_millis(millis)
            .unwrap_or_else(chrono::Utc::now)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    pub(super) fn emit_client_transcript_user_message(
        &mut self,
        thread_id: &str,
        text: &str,
        client_message_id: Option<&str>,
    ) {
        emit_client_transcript_user_message_impl(self, thread_id, text, client_message_id)
    }

    pub(super) fn emit_server_transcript_notification(&mut self, method: &str, params: &Value) {
        emit_server_transcript_notification_impl(self, method, params)
    }

    pub(super) fn emit_server_transcript_request(
        &mut self,
        thread_id: &str,
        id: &cowork_protocol::JsonRpcLiteId,
        method: &str,
        params: &Value,
    ) {
        emit_server_transcript_request_impl(self, thread_id, id, method, params)
    }

    pub(super) fn emit_client_transcript_approval_response(
        &mut self,
        thread_id: &str,
        id: &cowork_protocol::JsonRpcLiteId,
        item_id: Option<&str>,
        result: &Value,
    ) {
        emit_client_transcript_approval_response_impl(self, thread_id, id, item_id, result)
    }

    pub(super) fn request_local_transcript(&mut self, thread_id: &str) {
        request_local_transcript_impl(self, thread_id)
    }

    pub(super) fn replay_local_transcript(
        &mut self,
        thread_id: &str,
        entries: Vec<TranscriptLogEntry>,
    ) {
        replay_local_transcript_impl(self, thread_id, entries)
    }
}

// Free-function bodies for non-trivial `AppState` methods above so `rustc` places them
// in this module's CGU instead of collapsing every inherent method into `state::types`.

fn next_canvas_wake_at_impl(state: &AppState) -> Option<f64> {
    let doc = state.canvas_document.as_ref()?;
    if !matches!(
        doc.status,
        CanvasDocumentStatus::Ready | CanvasDocumentStatus::SaveError { .. }
    ) {
        return None;
    }
    let mut next: Option<f64> = None;
    if !doc.truncated
        && doc.dirty()
        && !matches!(doc.status, CanvasDocumentStatus::SaveError { .. })
    {
        let autosave_at =
            doc.dirty_since_secs.unwrap_or(state.now_secs) + CANVAS_AUTOSAVE_DEBOUNCE_SECS;
        next = Some(autosave_at);
    }
    if state.is_workspace_ws_connected(&doc.workspace_id) {
        let poll_at = doc.last_poll_secs + state.effective_canvas_revision_poll_secs();
        next = Some(match next {
            Some(existing) => existing.min(poll_at),
            None => poll_at,
        });
    }
    next
}

fn tick_canvas_timers_impl(state: &mut AppState) -> bool {
    let Some(doc) = state.canvas_document.as_ref() else {
        return false;
    };
    let status_ready = matches!(doc.status, CanvasDocumentStatus::Ready);
    let status_pollable = matches!(
        doc.status,
        CanvasDocumentStatus::Ready | CanvasDocumentStatus::SaveError { .. }
    );
    if !status_pollable {
        return false;
    }
    let should_autosave = status_ready
        && !doc.truncated
        && doc.dirty()
        && doc
            .dirty_since_secs
            .is_some_and(|since| state.now_secs >= since + CANVAS_AUTOSAVE_DEBOUNCE_SECS);
    if should_autosave {
        state.request_canvas_save();
        return true;
    }
    let poll_ws_ready =
        state.is_workspace_ws_connected(&doc.workspace_id) || state.services.ws_tx.is_none();
    let poll_interval = state.effective_canvas_revision_poll_secs();
    let should_poll = poll_ws_ready && (state.now_secs >= doc.last_poll_secs + poll_interval);
    if should_poll {
        // Only touches poll bookkeeping (`last_poll_secs`, `pending_canvas_rpcs`) that no view
        // reads; the response arrives as a store event and repaints then if anything changed.
        state.request_canvas_revision();
    }
    false
}

fn sync_preview_ui_impl(state: &mut AppState) {
    let preview_path = state.active_file_preview.as_ref().map(|p| p.path.as_str());
    let presentation = state
        .active_file_preview
        .as_ref()
        .and_then(|p| p.presentation.as_deref());
    state
        .preview_ui
        .sync_for_presentation_data(preview_path, presentation);
    crate::views::preview::pdf::sync_open(state);
    state.sync_sheet();
}

fn workspace_paths_match_impl(state: &AppState, workspace_id: &str, lhs: &str, rhs: &str) -> bool {
    if lhs == rhs {
        return true;
    }
    let norm_lhs = state.normalize_explorer_path(workspace_id, lhs);
    let norm_rhs = state.normalize_explorer_path(workspace_id, rhs);
    if norm_lhs == norm_rhs {
        return true;
    }
    let resolved_lhs = state.resolve_workspace_fs_path(workspace_id, lhs);
    let resolved_rhs = state.resolve_workspace_fs_path(workspace_id, rhs);
    if resolved_lhs == resolved_rhs {
        return true;
    }
    if state
        .workspace_canonical_root_by_id
        .contains_key(workspace_id)
    {
        return false;
    }
    match (
        std::fs::canonicalize(&resolved_lhs),
        std::fs::canonicalize(&resolved_rhs),
    ) {
        (Ok(canon_lhs), Ok(canon_rhs)) => canon_lhs == canon_rhs,
        _ => false,
    }
}

fn open_presentation_preview_impl(
    state: &mut AppState,
    workspace_id: String,
    workspace_root: String,
    resolved_path: String,
) {
    if state.canvas_document.as_ref().is_some_and(|d| !d.dirty()) {
        state.close_canvas_document();
    }
    state.shell_ui.right_overlay_open = false;
    // This makes room for the chat, which a maximized preview covers.
    if !state.shell_ui.preview_maximized {
        state.context_sidebar.set_open(false);
    }
    state.sync_watched_explorer_scope();
    let title = resolved_path
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(&resolved_path)
        .to_string();
    state.active_file_preview_request_id = None;
    state.active_file_preview = Some(FilePreviewState {
        workspace_id: workspace_id.clone(),
        path: resolved_path.clone(),
        title,
        content: None,
        is_binary: true,
        is_markdown: false,
        truncated: false,
        error: None,
        spreadsheet: None,
        image: None,
        presentation: Some(Box::new(
            crate::views::preview::PresentationPreviewData::loading(),
        )),
    });
    state.request_presentation_preview(workspace_id, workspace_root, resolved_path);
}

fn request_presentation_preview_impl(
    state: &mut AppState,
    workspace_id: String,
    workspace_root: String,
    resolved_path: String,
) {
    if let Some(preview) = state.active_file_preview.as_mut()
        && preview.workspace_id == workspace_id
        && preview.path == resolved_path
    {
        preview.error = None;
        preview.presentation = Some(Box::new(
            crate::views::preview::PresentationPreviewData::loading(),
        ));
    }
    state.sync_preview_ui();
    let req_id = state.send_ws_request(
        &workspace_id,
        "cowork/workspace/presentation/preview",
        json!({
            "cwd": workspace_root,
            "path": resolved_path,
        }),
        false,
    );
    state.pending_presentation_rpcs.clear();
    state.pending_presentation_rpcs.insert(
        req_id,
        PendingPresentationRpc {
            workspace_id,
            path: resolved_path,
        },
    );
}

fn apply_presentation_preview_response_impl(
    state: &mut AppState,
    request_id: u64,
    payload: &Value,
) {
    let Some(pending) = state.pending_presentation_rpcs.remove(&request_id) else {
        return;
    };
    let Some(preview) = state.active_file_preview.as_mut() else {
        return;
    };
    if preview.workspace_id != pending.workspace_id
        || preview.path != pending.path
        || preview.presentation.is_none()
    {
        return;
    }
    let parsed = crate::views::preview::PresentationPreviewData::from_rpc_payload(payload);
    preview.error = None;
    preview.presentation = Some(Box::new(parsed));
    state.sync_preview_ui();
}

fn apply_presentation_preview_error_impl(state: &mut AppState, request_id: u64, err: &WsRpcError) {
    let Some(pending) = state.pending_presentation_rpcs.remove(&request_id) else {
        return;
    };
    let Some(preview) = state.active_file_preview.as_mut() else {
        return;
    };
    if preview.workspace_id != pending.workspace_id
        || preview.path != pending.path
        || preview.presentation.is_none()
    {
        return;
    }
    let message = if err.message.trim().is_empty() {
        "Failed to render PowerPoint deck."
    } else {
        err.message.as_str()
    };
    preview.error = None;
    preview.presentation = Some(Box::new(
        crate::views::preview::PresentationPreviewData::from_error("compile_error", message),
    ));
    state.sync_preview_ui();
}

fn open_canvas_document_now_impl(
    state: &mut AppState,
    workspace_id: String,
    resolved_path: String,
) {
    state.force_close_canvas_document();
    state.pending_presentation_rpcs.clear();
    state.active_file_preview_request_id = None;
    state.active_file_preview = None;
    state.sync_preview_ui();
    state.context_sidebar.set_open(true);
    state.sync_watched_explorer_scope();
    state.canvas_generation_seq += 1;
    let generation = state.canvas_generation_seq;
    let document_id = state.next_tag("canvas");
    state.canvas_document = Some(CanvasDocumentSession {
        workspace_id: workspace_id.clone(),
        document_id: document_id.clone(),
        generation,
        path: resolved_path.clone(),
        disk_content: String::new(),
        draft_content: String::new(),
        edit_revision: 0,
        last_saved_edit_revision: 0,
        truncated: false,
        revision: None,
        status: CanvasDocumentStatus::Loading,
        last_saved_at_secs: None,
        dirty_since_secs: None,
        last_poll_secs: state.now_secs,
    });
    let req_id = state.send_ws_request(
        &workspace_id,
        "cowork/workspace/document/open",
        json!({
            "path": resolved_path,
            "documentId": document_id,
            "generation": generation,
        }),
        false,
    );
    state.pending_canvas_rpcs.insert(
        req_id,
        PendingCanvasRpc {
            document_id,
            generation,
            edit_revision: 0,
            target_path: None,
            submitted_content: None,
            preserved_draft: None,
        },
    );
}

fn request_canvas_transition_impl(state: &mut AppState, transition: PendingCanvasTransition) {
    if let PendingCanvasTransition::OpenDocument {
        ref workspace_id,
        ref path,
    } = transition
        && let Some(doc) = state.canvas_document.as_ref()
        && doc.workspace_id == *workspace_id
        && state.workspace_paths_match(workspace_id, &doc.path, path)
    {
        state.pending_canvas_transition = None;
        state.canvas_discard_confirm = None;
        state.context_sidebar.set_open(true);
        return;
    }

    let Some(doc) = state.canvas_document.as_ref() else {
        state.complete_canvas_transition(transition);
        return;
    };

    if doc.truncated || (!doc.dirty() && !matches!(doc.status, CanvasDocumentStatus::Saving)) {
        state.complete_canvas_transition(transition);
        return;
    }

    match doc.status {
        CanvasDocumentStatus::Saving | CanvasDocumentStatus::Loading => {
            // Save (or rename reopen carrying a draft) is already in flight; complete once flushed.
            state.pending_canvas_transition = Some(transition);
            state.canvas_discard_confirm = None;
        }
        CanvasDocumentStatus::Conflict { .. } | CanvasDocumentStatus::SaveError { .. } => {
            // Previous save failed or conflicted; require explicit user confirmation before discarding edits.
            state.pending_canvas_transition = None;
            state.canvas_discard_confirm = Some(transition);
        }
        CanvasDocumentStatus::Ready => {
            // Flush pending edits immediately before closing or opening another document.
            state.pending_canvas_transition = Some(transition);
            state.canvas_discard_confirm = None;
            state.request_canvas_save();
        }
        CanvasDocumentStatus::LoadError { .. } => {
            // A failed rename reopen can still hold the user's preserved unsaved draft.
            // Never treat that recoverable draft as safe to discard silently.
            state.pending_canvas_transition = None;
            state.canvas_discard_confirm = Some(transition);
        }
    }
}

fn preserve_canvas_draft_impl(
    state: &AppState,
    prev: &CanvasDocumentSession,
) -> PreservedCanvasDraft {
    let in_flight_saves = state
        .pending_canvas_rpcs
        .values()
        .filter(|pending| {
            pending.generation == prev.generation && pending.document_id == prev.document_id
        })
        .filter_map(|pending| pending.submitted_content.clone())
        .collect();
    let conflict_message = match &prev.status {
        CanvasDocumentStatus::Conflict { message, .. } => Some(message.clone()),
        _ => None,
    };
    PreservedCanvasDraft {
        draft: prev.draft_content.clone(),
        baseline: prev.disk_content.clone(),
        in_flight_saves,
        conflict_message,
    }
}

fn reopen_canvas_document_after_rename_impl(state: &mut AppState, new_path: String) {
    let Some(prev) = state.canvas_document.take() else {
        return;
    };
    let preserved_draft = prev.dirty().then(|| state.preserve_canvas_draft(&prev));
    let preserved_edit_revision = if preserved_draft.is_some() {
        prev.edit_revision.max(1)
    } else {
        0
    };
    let preserved_dirty_since = preserved_draft
        .as_ref()
        .and_then(|_| prev.dirty_since_secs.or(Some(state.now_secs)));

    let _ = state.send_ws_request(
        &prev.workspace_id,
        "cowork/workspace/document/close",
        json!({
            "documentId": prev.document_id,
            "generation": prev.generation,
        }),
        false,
    );
    state
        .pending_canvas_rpcs
        .retain(|_, pending| pending.generation != prev.generation);

    let resolved_path = state.resolve_workspace_fs_path(&prev.workspace_id, &new_path);
    state.canvas_generation_seq += 1;
    let generation = state.canvas_generation_seq;
    let workspace_id = prev.workspace_id;
    let document_id = prev.document_id;
    state.canvas_document = Some(CanvasDocumentSession {
        workspace_id: workspace_id.clone(),
        document_id: document_id.clone(),
        generation,
        path: resolved_path.clone(),
        disk_content: prev.disk_content,
        draft_content: preserved_draft
            .as_ref()
            .map(|p| p.draft.clone())
            .unwrap_or_default(),
        edit_revision: preserved_edit_revision,
        last_saved_edit_revision: 0,
        truncated: false,
        revision: None,
        status: CanvasDocumentStatus::Loading,
        last_saved_at_secs: prev.last_saved_at_secs,
        dirty_since_secs: preserved_dirty_since,
        last_poll_secs: state.now_secs,
    });
    let req_id = state.send_ws_request(
        &workspace_id,
        "cowork/workspace/document/open",
        json!({
            "path": resolved_path,
            "documentId": document_id,
            "generation": generation,
        }),
        false,
    );
    state.pending_canvas_rpcs.insert(
        req_id,
        PendingCanvasRpc {
            document_id,
            generation,
            edit_revision: preserved_edit_revision,
            target_path: None,
            submitted_content: None,
            preserved_draft,
        },
    );
}

fn reload_canvas_document_impl(state: &mut AppState) {
    state.pending_canvas_transition = None;
    state.canvas_discard_confirm = None;
    let Some(prev) = state.canvas_document.take() else {
        return;
    };
    let preserve_failed_open_draft =
        matches!(prev.status, CanvasDocumentStatus::LoadError { .. }) && prev.dirty();
    let preserved_draft = preserve_failed_open_draft.then(|| state.preserve_canvas_draft(&prev));
    let preserved_edit_revision = if preserved_draft.is_some() {
        prev.edit_revision.max(1)
    } else {
        0
    };
    let preserved_dirty_since = preserved_draft
        .as_ref()
        .and_then(|_| prev.dirty_since_secs.or(Some(state.now_secs)));
    let preserved_disk_content = preserve_failed_open_draft.then(|| prev.disk_content.clone());
    let _ = state.send_ws_request(
        &prev.workspace_id,
        "cowork/workspace/document/close",
        json!({
            "documentId": prev.document_id,
            "generation": prev.generation,
        }),
        false,
    );
    state
        .pending_canvas_rpcs
        .retain(|_, pending| pending.generation != prev.generation);

    state.canvas_generation_seq += 1;
    let generation = state.canvas_generation_seq;
    let workspace_id = prev.workspace_id;
    let document_id = prev.document_id;
    let path = prev.path;
    state.canvas_document = Some(CanvasDocumentSession {
        workspace_id: workspace_id.clone(),
        document_id: document_id.clone(),
        generation,
        path: path.clone(),
        disk_content: preserved_disk_content.unwrap_or_default(),
        draft_content: preserved_draft
            .as_ref()
            .map(|p| p.draft.clone())
            .unwrap_or_default(),
        edit_revision: preserved_edit_revision,
        last_saved_edit_revision: 0,
        truncated: false,
        revision: None,
        status: CanvasDocumentStatus::Loading,
        last_saved_at_secs: prev.last_saved_at_secs,
        dirty_since_secs: preserved_dirty_since,
        last_poll_secs: state.now_secs,
    });
    let req_id = state.send_ws_request(
        &workspace_id,
        "cowork/workspace/document/open",
        json!({
            "path": path,
            "documentId": document_id,
            "generation": generation,
        }),
        false,
    );
    state.pending_canvas_rpcs.insert(
        req_id,
        PendingCanvasRpc {
            document_id,
            generation,
            edit_revision: preserved_edit_revision,
            target_path: None,
            submitted_content: None,
            preserved_draft,
        },
    );
}

fn force_close_canvas_document_impl(state: &mut AppState) {
    state.pending_canvas_transition = None;
    state.pending_canvas_prompt = None;
    state.canvas_discard_confirm = None;
    state.chat_ui.canvas.clear();
    let Some(prev) = state.canvas_document.take() else {
        return;
    };
    state
        .pending_canvas_rpcs
        .retain(|_, pending| pending.generation != prev.generation);
    let _ = state.send_ws_request(
        &prev.workspace_id,
        "cowork/workspace/document/close",
        json!({
            "documentId": prev.document_id,
            "generation": prev.generation,
        }),
        false,
    );
}

fn submit_canvas_edit_request_impl(state: &mut AppState, mut pending: PendingCanvasPrompt) {
    if state.pending_canvas_prompt.is_some() {
        return;
    }
    let Some(doc) = state.canvas_document.as_ref() else {
        state.dispatch_canvas_edit_request(pending);
        return;
    };
    pending.document_id = doc.document_id.clone();
    pending.generation = doc.generation;
    pending.required_edit_revision = doc.edit_revision;
    let dirty = doc.dirty();
    match &doc.status {
        CanvasDocumentStatus::Conflict { .. } => {
            state.chat_ui.canvas.local_error = Some(
                    "This document changed on disk while it has unsaved edits. Resolve the conflict before asking for edits."
                        .to_string(),
                );
        }
        CanvasDocumentStatus::LoadError { .. } if dirty => {
            state.chat_ui.canvas.local_error = Some(
                    "Your edits are not saved yet. Reload or save the document before asking for edits."
                        .to_string(),
                );
        }
        CanvasDocumentStatus::Saving | CanvasDocumentStatus::Loading => {
            // A save (or reopen carrying the draft) is in flight; send once it lands.
            state.chat_ui.canvas.local_error = None;
            state.pending_canvas_prompt = Some(pending);
        }
        CanvasDocumentStatus::Ready | CanvasDocumentStatus::SaveError { .. } if dirty => {
            state.chat_ui.canvas.local_error = None;
            state.pending_canvas_prompt = Some(pending);
            state.request_canvas_save();
        }
        _ => state.dispatch_canvas_edit_request(pending),
    }
}

fn resume_pending_canvas_prompt_impl(state: &mut AppState) {
    let Some(pending) = state.pending_canvas_prompt.as_ref() else {
        return;
    };
    let Some(doc) = state.canvas_document.as_ref() else {
        state.pending_canvas_prompt = None;
        return;
    };
    if doc.document_id != pending.document_id || doc.generation != pending.generation {
        state.pending_canvas_prompt = None;
        return;
    }
    if !matches!(doc.status, CanvasDocumentStatus::Ready) {
        return;
    }
    if doc.dirty() && doc.last_saved_edit_revision < pending.required_edit_revision {
        state.request_canvas_save();
        return;
    }
    if let Some(pending) = state.pending_canvas_prompt.take() {
        state.dispatch_canvas_edit_request(pending);
    }
}

fn request_canvas_save_impl(state: &mut AppState) {
    let Some(doc) = state.canvas_document.as_mut() else {
        return;
    };
    // A conflict is resolved by Reload or Save As, never by saving over the file: after a
    // rename reopen the server session already holds the external revision and would
    // accept the overwrite.
    if doc.truncated
        || matches!(
            doc.status,
            CanvasDocumentStatus::Loading
                | CanvasDocumentStatus::Saving
                | CanvasDocumentStatus::LoadError { .. }
                | CanvasDocumentStatus::Conflict { .. }
        )
    {
        return;
    }
    let workspace_id = doc.workspace_id.clone();
    let document_id = doc.document_id.clone();
    let generation = doc.generation;
    let edit_revision = doc.edit_revision;
    let content = doc.draft_content.clone();
    doc.status = CanvasDocumentStatus::Saving;
    doc.dirty_since_secs = None;
    let req_id = state.send_ws_request(
        &workspace_id,
        "cowork/workspace/document/save",
        json!({
            "documentId": document_id,
            "generation": generation,
            "editRevision": edit_revision,
            "content": content,
        }),
        false,
    );
    state.pending_canvas_rpcs.insert(
        req_id,
        PendingCanvasRpc {
            document_id,
            generation,
            edit_revision,
            target_path: None,
            submitted_content: Some(content),
            preserved_draft: None,
        },
    );
}

fn request_canvas_save_as_impl(
    state: &mut AppState,
    path: String,
    document_id: Option<String>,
    generation: Option<u64>,
) {
    let trimmed = path.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    let Some(doc) = state.canvas_document.as_mut() else {
        return;
    };
    if document_id
        .as_deref()
        .is_some_and(|expected| expected != doc.document_id)
        || generation.is_some_and(|expected| expected != doc.generation)
    {
        return;
    }
    if doc.truncated
        || matches!(
            doc.status,
            CanvasDocumentStatus::Loading
                | CanvasDocumentStatus::Saving
                | CanvasDocumentStatus::LoadError { .. }
        )
    {
        return;
    }
    let workspace_id = doc.workspace_id.clone();
    let document_id = doc.document_id.clone();
    let generation = doc.generation;
    let edit_revision = doc.edit_revision;
    let content = doc.draft_content.clone();
    doc.status = CanvasDocumentStatus::Saving;
    doc.dirty_since_secs = None;
    let req_id = state.send_ws_request(
        &workspace_id,
        "cowork/workspace/document/saveAs",
        json!({
            "documentId": document_id,
            "generation": generation,
            "editRevision": edit_revision,
            "content": content,
            "path": trimmed,
        }),
        false,
    );
    state.pending_canvas_rpcs.insert(
        req_id,
        PendingCanvasRpc {
            document_id,
            generation,
            edit_revision,
            target_path: Some(trimmed),
            submitted_content: Some(content),
            preserved_draft: None,
        },
    );
}

fn request_canvas_revision_impl(state: &mut AppState) {
    let Some(doc) = state.canvas_document.as_mut() else {
        return;
    };
    let workspace_id = doc.workspace_id.clone();
    let document_id = doc.document_id.clone();
    let generation = doc.generation;
    let edit_revision = doc.edit_revision;
    doc.last_poll_secs = state.now_secs;
    let req_id = state.send_ws_request(
        &workspace_id,
        "cowork/workspace/document/revision",
        json!({
            "documentId": document_id,
            "generation": generation,
        }),
        false,
    );
    state.pending_canvas_rpcs.insert(
        req_id,
        PendingCanvasRpc {
            document_id,
            generation,
            edit_revision,
            target_path: None,
            submitted_content: None,
            preserved_draft: None,
        },
    );
}

fn apply_canvas_rpc_response_impl(
    state: &mut AppState,
    request_id: u64,
    method: &str,
    payload: &Value,
) -> bool {
    let pending = state.pending_canvas_rpcs.remove(&request_id);
    let ok = payload.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let resp_doc = payload.get("document");
    let resp_doc_id = payload
        .get("documentId")
        .or_else(|| resp_doc.and_then(|d| d.get("documentId")))
        .and_then(Value::as_str);
    let resp_gen = payload
        .get("generation")
        .or_else(|| resp_doc.and_then(|d| d.get("generation")))
        .and_then(Value::as_u64);

    let expected_gen = resp_gen.or_else(|| pending.as_ref().map(|p| p.generation));
    let expected_doc_id = resp_doc_id
        .map(str::to_string)
        .or_else(|| pending.as_ref().map(|p| p.document_id.clone()));

    let Some(active_doc) = state.canvas_document.as_ref() else {
        return false;
    };
    if expected_gen != Some(active_doc.generation)
        || expected_doc_id
            .as_deref()
            .is_some_and(|id| id != active_doc.document_id)
    {
        return false;
    }

    match method {
        "cowork/workspace/document/open" => {
            let Some(doc) = state.canvas_document.as_mut() else {
                return false;
            };
            if ok && let Some(snap) = resp_doc {
                let path = snap
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or(&doc.path)
                    .to_string();
                let content = snap
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let truncated = snap
                    .get("truncated")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let revision = snap
                    .get("revision")
                    .and_then(|r| serde_json::from_value::<CanvasDocumentRevision>(r.clone()).ok());
                doc.path = path;
                doc.truncated = truncated;
                doc.revision = revision.clone();
                doc.last_poll_secs = state.now_secs;
                let preserved = pending.and_then(|p| p.preserved_draft);
                if let Some(preserved) = preserved.as_ref().filter(|p| p.conflicts_with(&content)) {
                    // The file changed under the unsaved draft. Hold the same conflict state an
                    // ordinary revision poll produces: keep the draft's baseline so it stays
                    // dirty, stop autosave, and let the user Reload or Save As.
                    doc.disk_content = preserved.baseline.clone();
                    doc.draft_content = preserved.draft.clone();
                    doc.dirty_since_secs = None;
                    doc.status = CanvasDocumentStatus::Conflict {
                        message: preserved.conflict_message.clone().unwrap_or_else(|| {
                            "The file changed on disk while you have unsaved edits.".to_string()
                        }),
                        current_revision: revision,
                    };
                    if let Some(transition) = state.pending_canvas_transition.take() {
                        state.canvas_discard_confirm = Some(transition);
                    }
                    state.fail_pending_canvas_prompt();
                    return true;
                }
                doc.disk_content = content.clone();
                if let Some(preserved) = preserved {
                    doc.draft_content = preserved.draft;
                    if doc.dirty() {
                        doc.dirty_since_secs = doc.dirty_since_secs.or(Some(state.now_secs));
                    } else {
                        doc.last_saved_edit_revision = doc.edit_revision;
                        doc.dirty_since_secs = None;
                    }
                } else {
                    doc.draft_content = content;
                    doc.last_saved_edit_revision = doc.edit_revision;
                    doc.dirty_since_secs = None;
                }
                doc.status = CanvasDocumentStatus::Ready;
                let still_dirty = doc.dirty();
                if state.pending_canvas_transition.is_some() {
                    if still_dirty {
                        state.request_canvas_save();
                    } else if let Some(transition) = state.pending_canvas_transition.take() {
                        state.complete_canvas_transition(transition);
                    }
                }
                state.resume_pending_canvas_prompt();
            } else {
                let kind = payload
                    .get("error")
                    .and_then(|e| e.get("kind"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let message = payload
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Unable to open document.")
                    .to_string();
                let still_dirty = doc.dirty();
                doc.status = CanvasDocumentStatus::LoadError { kind, message };
                if let Some(transition) = state.pending_canvas_transition.take() {
                    if still_dirty {
                        state.canvas_discard_confirm = Some(transition);
                    } else {
                        state.complete_canvas_transition(transition);
                    }
                }
                state.fail_pending_canvas_prompt();
            }
            true
        }
        "cowork/workspace/document/revision" => {
            let (dirty, in_flight) = state
                .canvas_document
                .as_ref()
                .map(|d| {
                    (
                        d.dirty(),
                        matches!(
                            d.status,
                            CanvasDocumentStatus::Loading | CanvasDocumentStatus::Saving
                        ),
                    )
                })
                .unwrap_or((false, true));
            if ok {
                let new_rev = payload
                    .get("revision")
                    .and_then(|r| serde_json::from_value::<CanvasDocumentRevision>(r.clone()).ok());
                let Some(new_rev) = new_rev else {
                    return false;
                };
                if in_flight {
                    return false;
                }
                let changed = state
                    .canvas_document
                    .as_ref()
                    .is_some_and(|d| d.revision.as_ref() != Some(&new_rev));
                if !changed {
                    return false;
                }
                if !dirty {
                    state.reload_canvas_document();
                } else if let Some(doc) = state.canvas_document.as_mut() {
                    doc.status = CanvasDocumentStatus::Conflict {
                        message: "The file changed on disk while you have unsaved edits."
                            .to_string(),
                        current_revision: Some(new_rev),
                    };
                    doc.dirty_since_secs = None;
                }
                true
            } else {
                let kind = payload
                    .get("error")
                    .and_then(|e| e.get("kind"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if kind.as_deref() == Some("session_not_found") && !in_flight {
                    if !dirty {
                        state.reload_canvas_document();
                    } else if let Some(doc) = state.canvas_document.as_mut() {
                        let message = payload
                            .get("error")
                            .and_then(|e| e.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or("Document session expired on server.")
                            .to_string();
                        doc.status = CanvasDocumentStatus::SaveError { kind, message };
                    }
                    return true;
                }
                false
            }
        }
        "cowork/workspace/document/save" | "cowork/workspace/document/saveAs" => {
            let save_as = method.ends_with("/saveAs");
            let saved_edit_rev = payload
                .get("editRevision")
                .and_then(Value::as_u64)
                .or_else(|| pending.as_ref().map(|p| p.edit_revision))
                .unwrap_or(0);
            let saved_path = payload
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| pending.as_ref().and_then(|p| p.target_path.clone()));
            if ok {
                let status_str = payload
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("saved");
                let new_rev = payload
                    .get("revision")
                    .and_then(|r| serde_json::from_value::<CanvasDocumentRevision>(r.clone()).ok());
                let Some(doc) = state.canvas_document.as_mut() else {
                    return false;
                };
                if status_str == "saved" {
                    if let Some(p) = saved_path {
                        doc.path = p;
                    }
                    if let Some(rev) = new_rev {
                        doc.revision = Some(rev);
                    }
                    let is_latest_save = saved_edit_rev >= doc.last_saved_edit_revision;
                    doc.last_saved_edit_revision = doc.last_saved_edit_revision.max(saved_edit_rev);
                    doc.last_saved_at_secs = Some(state.now_secs);
                    if is_latest_save {
                        if let Some(saved_content) =
                            pending.as_ref().and_then(|p| p.submitted_content.as_ref())
                        {
                            doc.disk_content = saved_content.clone();
                        } else if doc.edit_revision <= saved_edit_rev {
                            doc.disk_content = doc.draft_content.clone();
                        }
                    }
                    if doc.dirty() {
                        // Newer edits or an undo arrived while this save was in-flight; keep dirty and debounce again.
                        doc.dirty_since_secs = Some(state.now_secs);
                    } else {
                        doc.dirty_since_secs = None;
                    }
                    doc.status = CanvasDocumentStatus::Ready;
                } else {
                    doc.status = CanvasDocumentStatus::Ready;
                    if doc.dirty() {
                        doc.dirty_since_secs = Some(state.now_secs);
                    } else {
                        doc.dirty_since_secs = None;
                    }
                }
                let save_as_refresh = if save_as {
                    Some((doc.workspace_id.clone(), doc.path.clone()))
                } else {
                    None
                };
                if let Some((ws_id, doc_path)) = save_as_refresh {
                    let parent_raw = Path::new(&doc_path)
                        .parent()
                        .and_then(|p| p.to_str())
                        .unwrap_or(".");
                    let dir = state.normalize_explorer_path(&ws_id, parent_raw);
                    state.dispatch(Action::Native(NativeAction::ListWorkspaceFiles {
                        workspace_id: ws_id,
                        dir,
                    }));
                }
                if state.pending_canvas_transition.is_some() {
                    let still_dirty = state
                        .canvas_document
                        .as_ref()
                        .is_some_and(CanvasDocumentSession::dirty);
                    if still_dirty {
                        // Newer edits arrived while the flush save was in flight; flush again before transitioning.
                        state.request_canvas_save();
                    } else if let Some(transition) = state.pending_canvas_transition.take() {
                        state.complete_canvas_transition(transition);
                    }
                }
                state.resume_pending_canvas_prompt();
            } else {
                let kind = payload
                    .get("error")
                    .and_then(|e| e.get("kind"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let message = payload
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Failed to save document.")
                    .to_string();
                let current_revision = payload
                    .get("currentRevision")
                    .and_then(|r| serde_json::from_value::<CanvasDocumentRevision>(r.clone()).ok());
                if let Some(doc) = state.canvas_document.as_mut() {
                    doc.dirty_since_secs = None;
                    if kind.as_deref() == Some("conflict") {
                        doc.status = CanvasDocumentStatus::Conflict {
                            message,
                            current_revision,
                        };
                    } else {
                        doc.status = CanvasDocumentStatus::SaveError { kind, message };
                    }
                }
                if let Some(transition) = state.pending_canvas_transition.take() {
                    state.canvas_discard_confirm = Some(transition);
                }
                state.fail_pending_canvas_prompt();
            }
            true
        }
        _ => false,
    }
}

fn apply_canvas_rpc_error_impl(
    state: &mut AppState,
    request_id: u64,
    method: &str,
    err: &WsRpcError,
) {
    let Some(pending) = state.pending_canvas_rpcs.remove(&request_id) else {
        return;
    };
    let Some(doc) = state.canvas_document.as_mut() else {
        return;
    };
    if doc.document_id != pending.document_id || doc.generation != pending.generation {
        return;
    }
    if method.ends_with("/save") || method.ends_with("/saveAs") {
        doc.dirty_since_secs = None;
        doc.status = CanvasDocumentStatus::SaveError {
            kind: None,
            message: err.message.clone(),
        };
        if let Some(transition) = state.pending_canvas_transition.take() {
            state.canvas_discard_confirm = Some(transition);
        }
        state.fail_pending_canvas_prompt();
    } else if method.ends_with("/open") {
        let still_dirty = doc.dirty();
        if still_dirty {
            doc.dirty_since_secs = doc.dirty_since_secs.or(Some(state.now_secs));
        } else {
            doc.dirty_since_secs = None;
        }
        doc.status = CanvasDocumentStatus::LoadError {
            kind: None,
            message: err.message.clone(),
        };
        if let Some(transition) = state.pending_canvas_transition.take() {
            if still_dirty {
                state.canvas_discard_confirm = Some(transition);
            } else {
                state.complete_canvas_transition(transition);
            }
        }
        state.fail_pending_canvas_prompt();
    }
}

fn refresh_editor_preview_impl(state: &mut AppState, workspace_id: &str, path: &str) {
    let Some(root) = state.workspace_path(workspace_id) else {
        return;
    };
    if is_presentation_preview_path(path) {
        state.request_presentation_preview(workspace_id.to_string(), root, path.to_string());
    } else {
        let request_id = state.next_tag("preview");
        state.active_file_preview_request_id = Some(request_id.clone());
        let progress = crate::views::preview::opening::begin(state, &request_id, path);
        state.send_native(NativeCommand::ReadFilePreview {
            request_id,
            workspace_id: workspace_id.to_string(),
            workspace_root: root,
            path: path.to_owned(),
            progress,
        });
    }
}

fn apply_workspace_file_changed_impl(state: &mut AppState, workspace_id: &str, params: &Value) {
    let Some(changed_path) = params.get("path").and_then(Value::as_str) else {
        return;
    };

    if let Some(preview) = state.active_file_preview.as_ref()
        && preview.workspace_id == workspace_id
        && state.workspace_paths_match(workspace_id, changed_path, &preview.path)
        && !state.is_own_sheet_version(params.get("version"))
    {
        let path = preview.path.clone();
        let is_pdf = matches!(preview.image, Some(PreviewImage::Pdf(_)));
        // Office drafts keep the revision they opened. A subsequent save
        // checks it on the server, even if this notification arrived late.
        if let Some(editor) = state.preview_ui.office.as_deref_mut() {
            editor.preview_changed();
            crate::views::preview::office::look(state);
        } else if is_pdf {
            let incoming_version = params.get("version").and_then(|v| {
                serde_json::from_value::<cowork_protocol::file_change::FileChangeVersion>(v.clone())
                    .ok()
            });
            if !crate::views::preview::pdf::handle_external_change(
                state,
                &path,
                incoming_version.as_ref(),
            ) {
                state.refresh_editor_preview(workspace_id, &path);
            }
        } else if !state.put_off_sheet_change(params.get("version")) {
            state.refresh_editor_preview(workspace_id, &path);
        }
    }

    let Some(doc) = state.canvas_document.as_ref() else {
        return;
    };
    if doc.workspace_id != workspace_id
        || matches!(
            doc.status,
            CanvasDocumentStatus::Loading | CanvasDocumentStatus::Saving
        )
    {
        return;
    }
    if !state.workspace_paths_match(workspace_id, changed_path, &doc.path) {
        return;
    }
    // Ignore our own save echoes when server broadcasts matching revision.
    if let Some(version) = params
        .get("version")
        .and_then(|v| serde_json::from_value::<CanvasDocumentRevision>(v.clone()).ok())
        && doc.revision.as_ref() == Some(&version)
    {
        return;
    }
    state.request_canvas_revision();
}

fn emit_client_transcript_user_message_impl(
    state: &mut AppState,
    thread_id: &str,
    text: &str,
    client_message_id: Option<&str>,
) {
    if thread_id.is_empty() {
        return;
    }
    let ts = state.iso_timestamp_now();
    let payload = json!({
        "type": "user_message",
        "text": text,
        "clientMessageId": client_message_id,
    });
    state.send_native(NativeCommand::AppendTranscriptEvent(TranscriptLogEntry {
        ts,
        thread_id: thread_id.to_string(),
        direction: "client".to_string(),
        payload,
    }));
}

fn truncate_preview_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn emit_server_transcript_request_impl(
    state: &mut AppState,
    thread_id: &str,
    id: &cowork_protocol::JsonRpcLiteId,
    method: &str,
    params: &Value,
) {
    if thread_id.is_empty() {
        return;
    }
    let ts = state.iso_timestamp_now();
    let mut payload = serde_json::Map::new();
    payload.insert("type".to_string(), json!("approval_requested"));
    payload.insert("method".to_string(), json!(method));
    payload.insert("requestId".to_string(), json!(id));
    for key in [
        "itemId",
        "category",
        "reason",
        "riskCode",
        "title",
        "detail",
        "path",
        "dangerous",
    ] {
        if let Some(v) = params.get(key) {
            payload.insert(key.to_string(), v.clone());
        }
    }
    if let Some(cmd) = params.get("command").and_then(Value::as_str) {
        payload.insert(
            "commandPreview".to_string(),
            json!(truncate_preview_str(cmd, 512)),
        );
    }
    state.send_native(NativeCommand::AppendTranscriptEvent(TranscriptLogEntry {
        ts,
        thread_id: thread_id.to_string(),
        direction: "server".to_string(),
        payload: Value::Object(payload),
    }));
}

fn emit_client_transcript_approval_response_impl(
    state: &mut AppState,
    thread_id: &str,
    id: &cowork_protocol::JsonRpcLiteId,
    item_id: Option<&str>,
    result: &Value,
) {
    if thread_id.is_empty() {
        return;
    }
    let ts = state.iso_timestamp_now();
    let mut payload = serde_json::Map::new();
    payload.insert("type".to_string(), json!("approval_responded"));
    payload.insert("requestId".to_string(), json!(id));
    if let Some(iid) = item_id.filter(|s| !s.is_empty()) {
        payload.insert("itemId".to_string(), json!(iid));
    }
    payload.insert("result".to_string(), result.clone());
    state.send_native(NativeCommand::AppendTranscriptEvent(TranscriptLogEntry {
        ts,
        thread_id: thread_id.to_string(),
        direction: "client".to_string(),
        payload: Value::Object(payload),
    }));
}

fn hash_json_value(val: &Value) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    if let Ok(bytes) = serde_json::to_vec(val) {
        bytes.hash(&mut hasher);
    }
    hasher.finish()
}

fn emit_server_transcript_notification_impl(state: &mut AppState, method: &str, params: &Value) {
    let should_log = matches!(
        method,
        "turn/started"
            | "turn/completed"
            | "item/started"
            | "item/agentMessage/delta"
            | "item/reasoning/delta"
            | "item/completed"
            | "serverRequest/resolved"
            | "cowork/session/turnUsage"
            | "cowork/session/usage"
    );
    if !should_log {
        return;
    }
    let thread_id = params
        .get("threadId")
        .or_else(|| params.get("sessionId"))
        .or_else(|| params.get("event").and_then(|e| e.get("sessionId")))
        .and_then(Value::as_str);
    let Some(tid) = thread_id.filter(|id| !id.is_empty()) else {
        return;
    };

    let mut params_for_log = None;
    if method == "item/completed"
        && let Some(item) = params.get("item")
        && item.get("type").and_then(Value::as_str) == Some("toolCall")
    {
        let item_state = item
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or_default();
        // Skip redundant streaming snapshots; `item/started` already logs tool start and
        // `input-available` (or the terminal state) logs the final arguments.
        if item_state == "input-streaming" {
            return;
        }
        if let Some(item_id) = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let args_hash = item
                .get("args")
                .or_else(|| item.get("input"))
                .filter(|v| !v.is_null() && !v.as_object().is_some_and(serde_json::Map::is_empty))
                .map(hash_json_value);
            if item_state == "input-available" {
                if let Some(h) = args_hash {
                    let rt = state
                        .thread_runtime_by_id
                        .entry(tid.to_string())
                        .or_default();
                    if rt.recorded_transcript_tool_inputs.len() >= 1024 {
                        rt.recorded_transcript_tool_inputs.clear();
                    }
                    rt.recorded_transcript_tool_inputs
                        .insert(item_id.to_string(), h);
                }
            } else if matches!(
                item_state,
                "output-available" | "output-denied" | "output-error" | "error"
            ) {
                let prev = state
                    .thread_runtime_by_id
                    .get_mut(tid)
                    .and_then(|rt| rt.recorded_transcript_tool_inputs.remove(item_id));
                if prev.is_some() && prev == args_hash {
                    let mut cloned = params.clone();
                    if let Some(obj) = cloned.get_mut("item").and_then(Value::as_object_mut) {
                        obj.remove("args");
                        obj.remove("input");
                    }
                    params_for_log = Some(cloned);
                }
            }
        }
    }

    let payload = json!({
        "method": method,
        "params": params_for_log.as_ref().unwrap_or(params),
    });
    let ts = state.iso_timestamp_now();
    state.send_native(NativeCommand::AppendTranscriptEvent(TranscriptLogEntry {
        ts,
        thread_id: tid.to_string(),
        direction: "server".to_string(),
        payload,
    }));
}

fn request_local_transcript_impl(state: &mut AppState, thread_id: &str) {
    let mut candidate_ids = vec![thread_id.to_string()];
    if let Some(t) = state.threads.iter().find(|t| t.id == thread_id) {
        if let Some(sid) = t
            .session_id
            .as_ref()
            .filter(|s| !s.is_empty() && !candidate_ids.iter().any(|c| c == *s))
        {
            candidate_ids.push(sid.clone());
        }
        if let Some(legacy_id) = t
            .legacy_transcript_id
            .as_ref()
            .filter(|s| !s.is_empty() && !candidate_ids.iter().any(|c| c == *s))
        {
            candidate_ids.push(legacy_id.clone());
        }
    }
    let request_id = state.next_tag("transcript");
    state
        .pending_local_transcript_request_by_thread
        .insert(thread_id.to_string(), request_id.clone());
    state.send_native(NativeCommand::ReadLocalTranscript {
        request_id,
        thread_id: thread_id.to_string(),
        candidate_ids,
    });
}

fn replay_local_transcript_impl(
    state: &mut AppState,
    thread_id: &str,
    entries: Vec<TranscriptLogEntry>,
) {
    let should_skip_for_live = state.thread_runtime_by_id.get(thread_id).is_some_and(|rt| {
        (rt.hydrated && !rt.transcript_only)
            || rt.streaming
            || rt.active_turn_id.is_some()
            || rt.pending_turn_count > 0
            || !rt.pending_interactions.is_empty()
    });
    if should_skip_for_live {
        if let Some(rt) = state.thread_runtime_by_id.get_mut(thread_id) {
            rt.hydrating = false;
        }
        return;
    }
    let workspace_id = state.workspace_for_thread(thread_id).unwrap_or_default();
    {
        let rt = state
            .thread_runtime_by_id
            .entry(thread_id.to_string())
            .or_default();
        rt.clear_feed();
        rt.agents.clear();
        rt.todos.clear();
        rt.pending_interactions.clear();
        rt.recorded_transcript_tool_inputs.clear();
        rt.usage = None;
        rt.last_turn_usage = None;
        rt.streaming = false;
        rt.active_turn_id = None;
        rt.last_event_seq = 0;
        rt.hydrated = true;
        rt.hydrating = false;
        rt.transcript_only = true;
    }

    let mut seen_user_keys: HashSet<String> = HashSet::new();
    let mut legacy_replay = LegacyTranscriptStreamReplay::default();
    for (idx, entry) in entries.into_iter().enumerate() {
        let ts_ms = chrono::DateTime::parse_from_rfc3339(&entry.ts)
            .map(|dt| dt.timestamp_millis())
            .unwrap_or_else(|_| state.wall_clock_ms());

        if let Some(method) = entry.payload.get("method").and_then(Value::as_str)
            && let Some(params) = entry.payload.get("params")
        {
            let mut params_owned = params.clone();
            if let Some(obj) = params_owned.as_object_mut()
                && !obj.contains_key("threadId")
            {
                obj.insert("threadId".to_string(), json!(thread_id));
            }
            if let Some(item) = params_owned.get("item")
                && item.get("type").and_then(Value::as_str) == Some("userMessage")
                && let Some(cid) = item
                    .get("clientMessageId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
            {
                seen_user_keys.insert(format!("cid:{cid}"));
            }
            state.apply_ws_notification_inner(&workspace_id, method, params_owned, ts_ms, false);
            continue;
        }

        let Some(evt_type) = entry.payload.get("type").and_then(Value::as_str) else {
            continue;
        };
        match evt_type {
            "model_stream_raw"
            | "reset_done"
            | "interaction_resolved"
            | "approval_requested"
            | "approval_responded"
            | "observability_status"
            | "harness_context"
            | "pong" => continue,
            "user_message" => {
                legacy_replay.reset();
                let content = entry
                    .payload
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if content.trim().is_empty() {
                    continue;
                }
                let cid = entry
                    .payload
                    .get("clientMessageId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                    .map(str::to_string);
                if let Some(ref c) = cid
                    && !seen_user_keys.insert(format!("cid:{c}"))
                {
                    continue;
                }
                let rt = state
                    .thread_runtime_by_id
                    .entry(thread_id.to_string())
                    .or_default();
                // Reconcile a client-emitted `user_message` immediately following an ID-less
                // projected `item/started` (`userMessage`) for the same consumed steer.
                if let Some(ref c) = cid
                    && let Some(FeedItem::Message {
                        role: FeedMessageRole::User,
                        content: prev_content,
                        client_message_id: prev_cid @ None,
                        ..
                    }) = rt.feed.last_mut()
                    && prev_content.trim() == content.trim()
                {
                    *prev_cid = Some(c.clone());
                    continue;
                }
                rt.feed.push(FeedItem::Message {
                    id: format!("transcript-user-{idx}"),
                    role: FeedMessageRole::User,
                    content,
                    client_message_id: cid,
                    attachments: Vec::new(),
                    references: Vec::new(),
                    citations: Vec::new(),
                    streaming: false,
                    timestamp_ms: ts_ms,
                });
            }
            "model_stream_chunk" => {
                let rt = state
                    .thread_runtime_by_id
                    .entry(thread_id.to_string())
                    .or_default();
                legacy_replay.apply_chunk(&mut rt.feed, &entry.payload, ts_ms, idx);
            }
            "assistant_message" => {
                let content = entry
                    .payload
                    .get("text")
                    .or_else(|| entry.payload.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if content.trim().is_empty()
                    || legacy_replay.assistant_message_already_streamed(&content)
                {
                    continue;
                }
                let rt = state
                    .thread_runtime_by_id
                    .entry(thread_id.to_string())
                    .or_default();
                rt.feed.push(FeedItem::Message {
                    id: format!("transcript-assistant-{idx}"),
                    role: FeedMessageRole::Assistant,
                    content,
                    client_message_id: None,
                    attachments: Vec::new(),
                    references: Vec::new(),
                    citations: Vec::new(),
                    streaming: false,
                    timestamp_ms: ts_ms,
                });
            }
            "reasoning" | "assistant_reasoning" | "reasoning_summary" => {
                let content = entry
                    .payload
                    .get("text")
                    .or_else(|| entry.payload.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if content.trim().is_empty() || legacy_replay.reasoning_already_streamed(&content) {
                    continue;
                }
                let mode = if evt_type == "reasoning_summary"
                    || entry.payload.get("kind").and_then(Value::as_str) == Some("summary")
                {
                    "summary"
                } else if evt_type == "assistant_reasoning" {
                    "reasoning"
                } else {
                    "summary"
                };
                let rt = state
                    .thread_runtime_by_id
                    .entry(thread_id.to_string())
                    .or_default();
                let insert_at = legacy_replay.reasoning_insert_index(&rt.feed);
                rt.feed.insert(
                    insert_at,
                    FeedItem::Reasoning {
                        id: format!("transcript-reasoning-{idx}"),
                        content,
                        mode: mode.to_string(),
                        streaming: false,
                        timestamp_ms: ts_ms,
                    },
                );
            }
            _ => {
                let mut evt = entry.payload.clone();
                if let Some(obj) = evt.as_object_mut()
                    && !obj.contains_key("sessionId")
                    && !obj.contains_key("threadId")
                {
                    obj.insert("sessionId".to_string(), json!(thread_id));
                }
                state.reduce_cowork_event(&workspace_id, &evt, ts_ms);
            }
        }
    }
    if let Some(rt) = state.thread_runtime_by_id.get_mut(thread_id) {
        rt.streaming = false;
        rt.active_turn_id = None;
        rt.hydrating = false;
        rt.hydrated = true;
        rt.transcript_only = true;
        for item in &mut rt.feed {
            match item {
                FeedItem::Message { streaming, .. }
                | FeedItem::Reasoning { streaming, .. }
                | FeedItem::Tool { streaming, .. } => *streaming = false,
                _ => {}
            }
        }
        rt.sync_item_revs();
    }
}
