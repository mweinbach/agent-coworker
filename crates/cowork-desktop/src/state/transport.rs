use super::*;

impl AppState {
    /// Emits a `WsCommand` to the attached WS manager (or test buffer).
    pub fn send_ws(&mut self, cmd: WsCommand) {
        if let Some(ref tx) = self.services.ws_tx {
            let _ = tx.send(cmd);
        } else {
            self.services.emitted_ws_commands.push(cmd);
        }
    }

    /// Sends a typed JSON-RPC request to `workspace_id` and records correlation metadata.
    pub fn send_ws_request(
        &mut self,
        workspace_id: &str,
        method: &str,
        params: Value,
        retry_on_disconnect: bool,
    ) -> u64 {
        self.send_ws_request_with_timeout(workspace_id, method, params, None, retry_on_disconnect)
    }

    /// Sends a JSON-RPC request to `workspace_id` with an explicit timeout override.
    pub fn send_ws_request_with_timeout(
        &mut self,
        workspace_id: &str,
        method: &str,
        params: Value,
        timeout_ms: Option<u64>,
        retry_on_disconnect: bool,
    ) -> u64 {
        send_ws_request_with_timeout_impl(
            self,
            workspace_id,
            method,
            params,
            timeout_ms,
            retry_on_disconnect,
        )
    }

    /// Serializes typed `cowork-protocol` params and sends a JSON-RPC request.
    pub fn send_ws_typed<P: Serialize>(
        &mut self,
        workspace_id: &str,
        method: &str,
        params: &P,
        retry_on_disconnect: bool,
    ) -> Option<u64> {
        self.send_ws_typed_with_timeout(workspace_id, method, params, None, retry_on_disconnect)
    }

    /// Serializes typed `cowork-protocol` params and sends a JSON-RPC request with an explicit timeout override.
    pub fn send_ws_typed_with_timeout<P: Serialize>(
        &mut self,
        workspace_id: &str,
        method: &str,
        params: &P,
        timeout_ms: Option<u64>,
        retry_on_disconnect: bool,
    ) -> Option<u64> {
        let value = serde_json::to_value(params).ok()?;
        Some(self.send_ws_request_with_timeout(
            workspace_id,
            method,
            value,
            timeout_ms,
            retry_on_disconnect,
        ))
    }

    pub(crate) fn next_tag(&mut self, prefix: &str) -> String {
        let id = self.services.next_request_tag;
        self.services.next_request_tag += 1;
        format!("{prefix}-{id}")
    }

    /// Enqueues a pending user message (`runtimeState` parity), ignoring empty/reference-only items.
    pub fn queue_pending_thread_message(
        &mut self,
        thread_id: &str,
        msg: PendingThreadMessage,
        prepend: bool,
    ) {
        queue_pending_thread_message_impl(self, thread_id, msg, prepend)
    }

    /// Pops the next queued message for `thread_id`, pruning the map entry once empty.
    pub fn shift_pending_thread_message(
        &mut self,
        thread_id: &str,
    ) -> Option<PendingThreadMessage> {
        let queue = self.pending_thread_messages.get_mut(thread_id)?;
        let item = queue.pop_front();
        if queue.is_empty() {
            self.pending_thread_messages.remove(thread_id);
        }
        item
    }

    /// Rekeys runtime maps, pending queue, drafts, and nav pointers from `old_id` to `new_id`.
    /// Existing destination queue entries stay intact rather than merging queues.
    pub fn rekey_thread_runtime_maps(&mut self, old_id: &str, new_id: &str) {
        rekey_thread_runtime_maps_impl(self, old_id, new_id)
    }

    /// Rewrites any stale draft thread IDs held in this window's navigation history
    /// after another window (or earlier response) rekeyed them to server thread IDs.
    pub fn reconcile_rekeyed_thread_ids(&mut self) -> bool {
        reconcile_rekeyed_thread_ids_impl(self)
    }

    pub(super) fn resolve_rekeyed_thread_id(&self, start: &str) -> Option<String> {
        resolve_rekeyed_thread_id_impl(self, start)
    }

    /// Persists the current `composer_edit` text under `old_key` and loads `new_key`'s draft text.
    /// Returns `true` if `persist_state()` was triggered.
    pub(super) fn sync_composer_edit_across_switch(
        &mut self,
        old_key: &str,
        new_key: &str,
    ) -> bool {
        sync_composer_edit_across_switch_impl(self, old_key, new_key)
    }

    pub(super) fn attach_bytes_to_composer(
        &mut self,
        key: &str,
        filename: String,
        mime_type: String,
        bytes: &[u8],
    ) {
        attach_bytes_to_composer_impl(self, key, filename, mime_type, bytes)
    }

    fn resolve_composer_upload_target(
        &mut self,
        key: &str,
    ) -> Option<(String, String, Option<String>)> {
        resolve_composer_upload_target_impl(self, key)
    }

    /// Tells the user which attachments of a restored legacy prompt were left out.
    fn report_unrestored_legacy_attachments(
        &mut self,
        filenames: &[String],
        prompt_restored: bool,
    ) {
        report_unrestored_legacy_attachments_impl(self, filenames, prompt_restored)
    }

    pub(super) fn report_composer_attachment_error(&mut self, key: &str, message: String) {
        report_composer_attachment_error_impl(self, key, message)
    }

    pub(super) fn ingest_composer_paths(&mut self, key: &str, paths: Vec<PathBuf>) {
        self.ingest_composer_path_sources(
            key,
            paths.into_iter().map(|path| (path, None)).collect(),
        );
    }

    pub(super) fn ingest_composer_path_sources(
        &mut self,
        key: &str,
        paths: Vec<(PathBuf, Option<String>)>,
    ) {
        ingest_composer_path_sources_impl(self, key, paths)
    }

    /// Filters non-draft, non-task threads suitable for desktop persistence (`persistence.ts` parity).
    pub fn persistable_threads(&self) -> Vec<ThreadRecord> {
        self.threads
            .iter()
            .filter(|t| !t.draft && t.source_task_id.is_none())
            .cloned()
            .collect()
    }

    /// Drains all queued `StoreEvent` values pushed by background workers.
    /// Returns `true` if any UI-visible state changed.
    pub fn drain_events(&mut self) -> bool {
        drain_events_impl(self)
    }

    fn cache_image_bytes(&mut self, request_id: String, mime_type: Option<String>, bytes: Vec<u8>) {
        cache_image_bytes_impl(self, request_id, mime_type, bytes)
    }

    /// Applies an asynchronous `StoreEvent` onto `AppState`.
    pub fn apply_store_event(&mut self, event: StoreEvent) {
        if self.apply_store_event_tracked(event) {
            self.shared_dirty = true;
        }
    }

    pub(crate) fn apply_store_event_tracked(&mut self, event: StoreEvent) -> bool {
        apply_store_event_tracked_impl(self, event)
    }
}

// Free-function bodies for non-trivial `AppState` methods above so `rustc` places them
// in this module's CGU instead of collapsing every inherent method into `state::types`.

fn send_ws_request_with_timeout_impl(
    state: &mut AppState,
    workspace_id: &str,
    method: &str,
    params: Value,
    timeout_ms: Option<u64>,
    retry_on_disconnect: bool,
) -> u64 {
    let request_id = state.services.next_rpc_id;
    state.services.next_rpc_id += 1;
    state.pending_rpc_meta.insert(
        request_id,
        PendingRpcMeta {
            workspace_id: workspace_id.to_string(),
            method: method.to_string(),
        },
    );
    state.send_ws(WsCommand::SendRequest {
        workspace_id: workspace_id.to_string(),
        request_id,
        method: method.to_string(),
        params,
        timeout_ms,
        retry_on_disconnect,
    });
    request_id
}

fn queue_pending_thread_message_impl(
    state: &mut AppState,
    thread_id: &str,
    mut msg: PendingThreadMessage,
    prepend: bool,
) {
    let trimmed = msg.text.trim().to_string();
    if trimmed.is_empty() && msg.attachments.is_empty() {
        return;
    }
    msg.text = trimmed;
    let queue = state
        .pending_thread_messages
        .entry(thread_id.to_string())
        .or_default();
    if prepend {
        queue.push_front(msg);
    } else {
        queue.push_back(msg);
    }
}

fn rekey_thread_runtime_maps_impl(state: &mut AppState, old_id: &str, new_id: &str) {
    if old_id == new_id {
        return;
    }
    if let Some(old_rt) = state.thread_runtime_by_id.remove(old_id) {
        state
            .thread_runtime_by_id
            .entry(new_id.to_string())
            .or_insert(old_rt);
    }
    if let Some(old_q) = state.pending_thread_messages.remove(old_id)
        && !state.pending_thread_messages.contains_key(new_id)
        && !old_q.is_empty()
    {
        state
            .pending_thread_messages
            .insert(new_id.to_string(), old_q);
    }
    if let Some(old_draft) = state.composer_drafts.remove(old_id) {
        state
            .composer_drafts
            .entry(new_id.to_string())
            .or_insert(old_draft);
    }
    if let Some(old_previews) = state.attachment_previews_by_key.remove(old_id) {
        state
            .attachment_previews_by_key
            .entry(new_id.to_string())
            .or_insert(old_previews);
    }
    if let Some(in_flight) = state.pending_upload_stages_by_key.remove(old_id) {
        *state
            .pending_upload_stages_by_key
            .entry(new_id.to_string())
            .or_insert(0) += in_flight;
    }
    if let Some(usage) = state.usage_by_thread.remove(old_id) {
        state
            .usage_by_thread
            .entry(new_id.to_string())
            .or_insert(usage);
    }
    state
        .pending_local_transcript_request_by_thread
        .remove(old_id);
    if old_id != new_id {
        state
            .rekeyed_thread_ids
            .insert(old_id.to_string(), new_id.to_string());
        state.rekeyed_gen = state.rekeyed_gen.wrapping_add(1).max(1);
    }
    state.nav.rekey_thread_id(old_id, new_id);
    if state.persisted_active_thread_id.as_deref() == Some(old_id) {
        state.persisted_active_thread_id = Some(new_id.to_string());
    }
}

fn reconcile_rekeyed_thread_ids_impl(state: &mut AppState) -> bool {
    if state.rekeyed_thread_ids.is_empty()
        || (state.rekeyed_gen > 0 && state.last_reconciled_rekeyed_gen == state.rekeyed_gen)
    {
        return false;
    }
    state.last_reconciled_rekeyed_gen = state.rekeyed_gen;
    let pairs: Vec<(String, String)> = state
        .rekeyed_thread_ids
        .keys()
        .filter_map(|old_id| {
            state
                .resolve_rekeyed_thread_id(old_id)
                .map(|new_id| (old_id.clone(), new_id))
        })
        .collect();
    let mut changed = false;
    for (old_id, new_id) in pairs {
        if state.nav.rekey_thread_id(&old_id, &new_id) {
            changed = true;
        }
    }
    if changed
        && state.window_mode == WindowMode::Main
        && let Some(cur_tid) = state.nav.current().active_thread_id.clone()
    {
        state.persisted_active_thread_id = Some(cur_tid).filter(|tid| {
            state
                .threads
                .iter()
                .find(|t| &t.id == tid)
                .is_none_or(|t| !t.draft)
        });
    }
    changed
}

fn resolve_rekeyed_thread_id_impl(state: &AppState, start: &str) -> Option<String> {
    let mut cur = start;
    let mut resolved = None;
    for _ in 0..8 {
        let Some(next) = state.rekeyed_thread_ids.get(cur) else {
            break;
        };
        if next == cur || next == start {
            break;
        }
        cur = next.as_str();
        resolved = Some(next.clone());
    }
    resolved
}

fn sync_composer_edit_across_switch_impl(
    state: &mut AppState,
    old_key: &str,
    new_key: &str,
) -> bool {
    if old_key == new_key {
        return false;
    }
    let current_text = state.composer_edit.text.clone();
    let prev_text = state
        .composer_drafts
        .get(old_key)
        .map(|d| d.text.as_str())
        .unwrap_or("");
    let changed = current_text != prev_text;
    if !current_text.is_empty() || state.composer_drafts.contains_key(old_key) {
        state
            .composer_drafts
            .entry(old_key.to_string())
            .or_default()
            .text = current_text;
    }
    let next_text = state
        .composer_drafts
        .get(new_key)
        .map(|d| d.text.as_str())
        .unwrap_or("");
    state.composer_edit = TextEdit::new(next_text);
    if changed && !state.scene_mode && state.native_ready {
        state.persist_state();
        return true;
    }
    false
}

fn attach_bytes_to_composer_impl(
    state: &mut AppState,
    key: &str,
    filename: String,
    mime_type: String,
    bytes: &[u8],
) {
    let encoded = data_encoding::BASE64.encode(bytes);
    if mime_type.starts_with("image/") {
        let (width, height) = probe_image_dimensions(bytes)
            .map(|(w, h)| (Some(w), Some(h)))
            .unwrap_or((None, None));
        let data_url = Some(format!("data:{mime_type};base64,{encoded}"));
        state
            .attachment_previews_by_key
            .entry(key.to_string())
            .or_default()
            .push(AttachmentPreviewMeta {
                filename: filename.clone(),
                mime_type: mime_type.clone(),
                data_url,
                width,
                height,
            });
    }
    state
        .composer_drafts
        .entry(key.to_string())
        .or_default()
        .attachments
        .push(TurnAttachmentInputPart::InlineFile {
            filename,
            content_base64: encoded,
            mime_type,
        });
}

fn resolve_composer_upload_target_impl(
    state: &mut AppState,
    key: &str,
) -> Option<(String, String, Option<String>)> {
    let ws_id = if let Some(project_ws_id) = key.strip_prefix("new:project:") {
        state
            .workspaces
            .iter()
            .find(|w| w.id == project_ws_id && !w.archived)
            .map(|w| w.id.clone())
            .or_else(|| {
                state
                    .resolve_landing_target_workspace()
                    .map(|w| w.id.clone())
            })
    } else if key == "new:oneOff" {
        let existing = state
            .workspaces
            .iter()
            .find(|w| w.one_off_chat && !w.archived)
            .map(|w| w.id.clone());
        Some(existing.unwrap_or_else(|| {
            let id = state.ensure_or_create_quick_chat_workspace();
            if state.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL) {
                state.landing_workspace_id = Some(id.clone());
            }
            id
        }))
    } else if key == "__new__" {
        if state.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL) {
            let id = state.ensure_or_create_quick_chat_workspace();
            state.landing_workspace_id = Some(id.clone());
            Some(id)
        } else {
            state
                .resolve_landing_target_workspace()
                .map(|w| w.id.clone())
        }
    } else {
        state
            .workspace_for_thread(key)
            .or_else(|| state.active_workspace_id.clone())
    }?;
    let ws_root = state.workspace_path(&ws_id)?;
    let uploads_directory = state
        .workspace_runtime_by_id
        .get(&ws_id)
        .and_then(|rt| rt.control_session_config.as_ref())
        .and_then(|cfg| cfg.get("uploadsDirectory"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some((ws_id, ws_root, uploads_directory))
}

fn report_unrestored_legacy_attachments_impl(
    state: &mut AppState,
    filenames: &[String],
    prompt_restored: bool,
) {
    let noun = if filenames.len() == 1 {
        "attachment"
    } else {
        "attachments"
    };
    let lead = if prompt_restored {
        "Your unfinished prompt was restored without"
    } else {
        "Your unfinished prompt could not be restored because it only had"
    };
    let message = format!(
        "{lead} {} {noun} that could not be kept (missing data or over the attachment \
             limits): {}. Attach them again before sending.",
        filenames.len(),
        filenames.join(", ")
    );
    state.push_toast(NotificationRecord {
        key: "legacy-draft-attachments".to_string(),
        title: "Some draft attachments were not restored".to_string(),
        description: Some(message),
        tone: NotificationTone::Warning,
        ..NotificationRecord::default()
    });
}

fn report_composer_attachment_error_impl(state: &mut AppState, key: &str, message: String) {
    state
        .composer_drafts
        .entry(key.to_string())
        .or_default()
        .submission_error = Some(message.clone());
    state.push_toast(NotificationRecord {
        key: "composer-attachment-error".to_string(),
        title: "Unable to attach file".to_string(),
        description: Some(message),
        tone: NotificationTone::Warning,
        ..NotificationRecord::default()
    });
}

fn ingest_composer_path_sources_impl(
    state: &mut AppState,
    key: &str,
    paths: Vec<(PathBuf, Option<String>)>,
) {
    const MAX_INLINE_BYTES: u64 = 10 * 1024 * 1024;
    let resolved_key = state.resolve_composer_draft_key(key);
    let key = resolved_key.as_str();
    let use_async_reader = state.services.native_tx.is_some();
    for (path, upload_token) in paths {
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment")
            .to_string();
        let mime_type = mime_type_for_path(&path).to_string();
        if use_async_reader {
            *state
                .pending_upload_stages_by_key
                .entry(key.to_string())
                .or_insert(0) += 1;
            state.send_native(NativeCommand::ReadComposerInlineAttachment {
                key: key.to_string(),
                path,
                upload_token,
                filename,
                mime_type,
            });
            continue;
        }
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(err) => {
                state.report_composer_attachment_error(
                    key,
                    format!("Unable to read \"{filename}\": {err}"),
                );
                continue;
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            state.report_composer_attachment_error(
                key,
                format!("\"{filename}\" must be a regular file (not a folder or symlink)."),
            );
            continue;
        }
        if meta.len() <= MAX_INLINE_BYTES {
            use std::io::Read as _;
            let read_result = crate::native::security::open_regular_file_no_follow(&path).and_then(
                |(file, opened_meta)| {
                    if opened_meta.len() > MAX_INLINE_BYTES {
                        return Err(std::io::Error::other("file exceeds the 10 MB inline limit"));
                    }
                    let mut bytes = Vec::new();
                    file.take(MAX_INLINE_BYTES + 1).read_to_end(&mut bytes)?;
                    if bytes.len() as u64 > MAX_INLINE_BYTES {
                        return Err(std::io::Error::other("file exceeds the 10 MB inline limit"));
                    }
                    Ok(bytes)
                },
            );
            match read_result {
                Ok(bytes) => {
                    state.attach_bytes_to_composer(key, filename, mime_type, &bytes);
                }
                Err(err) => {
                    state.report_composer_attachment_error(
                        key,
                        format!("Unable to read \"{filename}\": {err}"),
                    );
                }
            }
            continue;
        }
        let Some((workspace_id, workspace_root, uploads_directory)) =
            state.resolve_composer_upload_target(key)
        else {
            state.report_composer_attachment_error(
                    key,
                    format!(
                        "Select a workspace before attaching \"{filename}\" (files over 10 MB must be staged in workspace uploads)."
                    ),
                );
            continue;
        };
        *state
            .pending_upload_stages_by_key
            .entry(key.to_string())
            .or_insert(0) += 1;
        state.send_native(NativeCommand::StageComposerUpload {
            key: key.to_string(),
            workspace_id,
            workspace_root,
            uploads_directory,
            source_path: path,
            upload_token,
            filename,
            mime_type,
        });
    }
}

fn drain_events_impl(state: &mut AppState) -> bool {
    if let Some(ref flag) = state.services.wake_pending {
        flag.swap(false, Ordering::AcqRel);
    }
    let mut changed = false;
    while let Ok(event) = state.services.event_rx.try_recv() {
        if state.apply_store_event_tracked(event) {
            changed = true;
        }
    }
    state.tick_persist_timer();
    if state.tick_canvas_timers() {
        changed = true;
    }
    if changed {
        state.shared_dirty = true;
    }
    changed
}

fn cache_image_bytes_impl(
    state: &mut AppState,
    request_id: String,
    mime_type: Option<String>,
    bytes: Vec<u8>,
) {
    let len = bytes.len();
    if len > MAX_CACHED_IMAGE_BYTES {
        return;
    }
    if let Some((_, prev)) = state.image_bytes_by_request.remove(&request_id) {
        state.image_bytes_total = state.image_bytes_total.saturating_sub(prev.len());
        state.image_bytes_order.retain(|key| key != &request_id);
    }
    while state.image_bytes_by_request.len() >= MAX_CACHED_IMAGE_ENTRIES
        || state.image_bytes_total.saturating_add(len) > MAX_CACHED_IMAGE_BYTES
    {
        let Some(oldest) = state.image_bytes_order.pop_front() else {
            break;
        };
        if let Some((_, evicted)) = state.image_bytes_by_request.remove(&oldest) {
            state.image_bytes_total = state.image_bytes_total.saturating_sub(evicted.len());
        }
    }
    state.image_bytes_total = state.image_bytes_total.saturating_add(len);
    state.image_bytes_order.push_back(request_id.clone());
    state
        .image_bytes_by_request
        .insert(request_id, (mime_type, bytes));
}

fn apply_store_event_tracked_impl(app_state: &mut AppState, event: StoreEvent) -> bool {
    match event {
        StoreEvent::NativeReady {
            persisted,
            is_packaged,
            system_dark,
        } => {
            app_state.native_ready = true;
            app_state.is_packaged = is_packaged;
            app_state.updater.packaged = is_packaged;
            if app_state.scene_mode {
                return true;
            }
            if let Some(dark) = system_dark {
                app_state.system_dark_override = Some(dark);
            }
            let persisted_task_creation_draft = persisted.task_creation_draft;
            app_state.desktop_settings = persisted.settings;
            app_state.onboarding = persisted.onboarding;
            app_state.product_analytics = persisted.product_analytics;
            app_state.feature_flag_overrides = persisted.feature_flags;
            app_state.feature_flags =
                resolve_feature_flags(is_packaged, &app_state.feature_flag_overrides);
            let prev_active_ws = app_state.active_workspace_id.clone();
            let prev_mgmt_ws = app_state
                .resolve_management_workspace_id()
                .map(str::to_owned);
            app_state.workspaces = persisted.workspaces;
            app_state.workspace_order = persisted.workspace_order;
            app_state.bump_settings_rev();
            app_state.bump_workspaces_rev();
            let ws_ids: HashSet<&str> =
                app_state.workspaces.iter().map(|w| w.id.as_str()).collect();
            if app_state
                .shell_ui
                .pending_trash_entry
                .as_ref()
                .is_some_and(|entry| !ws_ids.contains(entry.workspace_id.as_str()))
            {
                app_state.shell_ui.pending_trash_entry = None;
            }
            app_state.threads = persisted
                .threads
                .into_iter()
                .filter(|t| {
                    !t.draft
                        && t.source_task_id.is_none()
                        && ws_ids.contains(t.workspace_id.as_str())
                })
                .collect();
            app_state.bump_threads_rev();
            if !app_state.onboarding.completed
                && !app_state.onboarding.dismissed
                && (!app_state.workspaces.is_empty() || !app_state.threads.is_empty())
            {
                app_state.onboarding.completed = true;
            }
            app_state.archived_threads = app_state
                .threads
                .iter()
                .filter(|t| t.archived)
                .map(|t| ArchivedThreadSummary {
                    id: t.id.clone(),
                    workspace_id: t.workspace_id.clone(),
                    project_id: t.project_id.clone(),
                    title: t.title.clone(),
                    archived_at: t.archived_at.unwrap_or(t.updated_at),
                })
                .collect();
            app_state.collapsed_workspace_ids =
                persisted.collapsed_workspace_ids.into_iter().collect();
            app_state.collapsed_sidebar_sections =
                persisted.collapsed_sidebar_sections.into_iter().collect();
            app_state.active_workspace_id = persisted.active_workspace_id.filter(|id| {
                app_state
                    .workspaces
                    .iter()
                    .any(|w| w.id == *id && !w.archived)
            });
            let restored_thread = persisted.active_thread_id.and_then(|thread_id| {
                if let Some(t) = app_state.threads.iter().find(|t| t.id == thread_id) {
                    if t.archived {
                        None
                    } else {
                        Some((t.id.clone(), Some(t.workspace_id.clone())))
                    }
                } else if app_state.threads.is_empty() && app_state.active_workspace_id.is_some() {
                    Some((thread_id, app_state.active_workspace_id.clone()))
                } else {
                    None
                }
            });
            if let Some((thread_id, thread_ws_id)) = restored_thread {
                if let Some(ws_id) = thread_ws_id
                    && app_state
                        .workspaces
                        .iter()
                        .any(|w| w.id == ws_id && !w.archived)
                {
                    app_state.active_workspace_id = Some(ws_id);
                }
                app_state.persisted_active_thread_id = Some(thread_id.clone());
                app_state.nav.replace_current(NavigationSnapshot {
                    view: ViewId::Chat,
                    settings_page: app_state.nav.current().settings_page,
                    last_non_settings_view: ViewId::Chat,
                    active_thread_id: Some(thread_id.clone()),
                    ..NavigationSnapshot::default()
                });
                app_state.request_local_transcript(&thread_id);
            } else {
                app_state.persisted_active_thread_id = None;
            }
            let start_ws = app_state
                .active_workspace_id
                .as_deref()
                .and_then(|id| {
                    app_state
                        .workspaces
                        .iter()
                        .find(|w| w.id == id && !w.archived)
                })
                .or_else(|| app_state.workspaces.iter().find(|w| !w.archived))
                .map(|w| (w.id.clone(), w.path.clone(), w.yolo));
            if let Some((workspace_id, path, yolo)) = start_ws {
                app_state.active_workspace_id = Some(workspace_id.clone());
                app_state.send_native(NativeCommand::StartWorkspaceServer {
                    workspace_id,
                    path,
                    yolo,
                });
            }
            if app_state.active_workspace_id != prev_active_ws
                || app_state.resolve_management_workspace_id() != prev_mgmt_ws.as_deref()
            {
                app_state.clear_mcp_auth_drafts();
            }
            // Archived chats keep their drafts: archiving is reversible, and a deleted or
            // expired chat drops its draft when it is removed.
            let valid_draft_threads: HashSet<String> = app_state
                .threads
                .iter()
                .filter(|t| !t.draft && t.source_task_id.is_none())
                .map(|t| t.id.clone())
                .collect();
            let valid_project_workspaces: HashSet<String> = app_state
                .workspaces
                .iter()
                .filter(|w| !w.one_off_chat && !w.archived)
                .map(|w| w.id.clone())
                .collect();
            let mut restored_drafts = HashMap::new();
            let mut legacy_unscoped = None;
            for (k, draft) in persisted.composer_drafts {
                if k == "new:oneOff"
                    || k.strip_prefix("new:project:")
                        .is_some_and(|ws_id| valid_project_workspaces.contains(ws_id))
                    || valid_draft_threads.contains(&k)
                {
                    restored_drafts.insert(k, draft);
                } else if k == "__new__" {
                    legacy_unscoped = Some(draft);
                }
            }
            if let Some(draft) = legacy_unscoped {
                let landing_key = app_state.landing_composer_key();
                restored_drafts.entry(landing_key).or_insert(draft);
            }
            // The previous app's pending new-chat prompt goes into the landing composer, but a
            // draft that composer already holds is newer and wins. Either way the next save
            // drops the legacy entry, so the migration happens once.
            let legacy_research_migrated = match persisted.legacy_research_draft {
                Some(legacy) => {
                    let landing_key = app_state.landing_composer_key();
                    let vacant = !restored_drafts.contains_key(&landing_key);
                    let restorable = !legacy.draft.is_empty();
                    if vacant && restorable {
                        restored_drafts.insert(landing_key, legacy.draft);
                    }
                    if vacant && !legacy.dropped_attachments.is_empty() {
                        app_state.report_unrestored_legacy_attachments(
                            &legacy.dropped_attachments,
                            restorable,
                        );
                    }
                    true
                }
                None => false,
            };
            if !persisted_task_creation_draft.is_empty() {
                let target = persisted_task_creation_draft.workspace_id.as_str();
                if target.is_empty() || app_state.active_workspace_id.as_deref() == Some(target) {
                    app_state.apply_task_creation_draft(&persisted_task_creation_draft);
                } else if app_state.workspaces.iter().any(|w| w.id == target) {
                    // The draft belongs to another project: keep it (and keep saving it)
                    // until that project is selected, instead of dropping it.
                    app_state.deferred_task_creation_draft = Some(persisted_task_creation_draft);
                }
            }
            app_state.composer_drafts = restored_drafts;
            let active_composer_key = app_state.composer_key();
            if let Some(draft) = app_state.composer_drafts.get(&active_composer_key)
                && !draft.text.is_empty()
            {
                app_state.composer_edit = TextEdit::new(&draft.text);
            }
            app_state.sync_active_explorer_dir();
            #[cfg(debug_assertions)]
            app_state.apply_pending_dev_state();
            if legacy_research_migrated {
                // Commit the migration (and drop the legacy entry) without waiting for an edit.
                app_state.persist_state();
            }
        }
        StoreEvent::SystemAppearanceChanged { system_dark } => {
            app_state.system_dark_override = Some(system_dark);
        }
        StoreEvent::FolderPicked {
            path: Some(path), ..
        } => {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_string());
            app_state.dispatch(Action::Native(NativeAction::AddWorkspace { path, name }));
        }
        StoreEvent::FolderPicked { path: None, .. } => {}
        StoreEvent::FilesPicked { request_id, paths } => {
            if let Some(key) = app_state
                .pending_picker_composer_by_request
                .remove(&request_id)
            {
                app_state.ingest_composer_path_sources(
                    &key,
                    paths
                        .into_iter()
                        .map(|(path, token)| (path, Some(token)))
                        .collect(),
                );
            }
        }
        StoreEvent::ComposerUploadStaged {
            key,
            filename,
            mime_type,
            result,
        } => {
            let Some(key) = app_state.settle_composer_attachment_completion(&key) else {
                return false;
            };
            match result {
                Ok(staged_path) => {
                    let draft = app_state.composer_drafts.entry(key).or_default();
                    draft.submission_error = None;
                    draft
                        .attachments
                        .push(TurnAttachmentInputPart::UploadedFile {
                            filename,
                            path: staged_path.to_string_lossy().to_string(),
                            mime_type,
                        });
                }
                Err(err) => {
                    app_state.report_composer_attachment_error(
                        &key,
                        format!("Failed to stage \"{filename}\" into workspace uploads: {err}"),
                    );
                }
            }
        }
        StoreEvent::ComposerInlineAttachmentLoaded {
            key,
            filename,
            mime_type,
            result,
        } => {
            let Some(key) = app_state.settle_composer_attachment_completion(&key) else {
                return false;
            };
            match result {
                Ok(ComposerInlineReadOutcome::Inline(payload)) => {
                    if let Some(data_url) = payload.data_url {
                        app_state
                            .attachment_previews_by_key
                            .entry(key.clone())
                            .or_default()
                            .push(AttachmentPreviewMeta {
                                filename: filename.clone(),
                                mime_type: mime_type.clone(),
                                data_url: Some(data_url),
                                width: payload.width,
                                height: payload.height,
                            });
                    }
                    let draft = app_state.composer_drafts.entry(key).or_default();
                    draft.submission_error = None;
                    draft.attachments.push(TurnAttachmentInputPart::InlineFile {
                        filename,
                        content_base64: payload.content_base64,
                        mime_type,
                    });
                }
                Ok(ComposerInlineReadOutcome::ExceedsInlineLimit {
                    source_path,
                    upload_token,
                }) => {
                    let Some((workspace_id, workspace_root, uploads_directory)) =
                        app_state.resolve_composer_upload_target(&key)
                    else {
                        app_state.report_composer_attachment_error(
                                &key,
                                format!(
                                    "Select a workspace before attaching \"{filename}\" (files over 10 MB must be staged in workspace uploads)."
                                ),
                            );
                        return true;
                    };
                    *app_state
                        .pending_upload_stages_by_key
                        .entry(key.clone())
                        .or_insert(0) += 1;
                    app_state.send_native(NativeCommand::StageComposerUpload {
                        key,
                        workspace_id,
                        workspace_root,
                        uploads_directory,
                        source_path,
                        upload_token,
                        filename,
                        mime_type,
                    });
                }
                Err(err) => {
                    app_state.report_composer_attachment_error(&key, err);
                }
            }
        }
        StoreEvent::ImportedWorkspacesLoaded(workspaces) => {
            let ids: Vec<_> = workspaces.iter().map(|ws| ws.id.clone()).collect();
            for workspace in workspaces {
                if !app_state.workspaces.iter().any(|w| w.id == workspace.id) {
                    app_state.workspace_order.push(workspace.id.clone());
                    app_state.workspaces.push(workspace);
                }
            }
            if !ids.is_empty() {
                app_state.bump_workspaces_rev();
            }
            // Apply the merged, persisted registry to the host before starting its sidecars.
            if !ids.is_empty() && !app_state.scene_mode {
                app_state.persist_state();
            }
            for id in ids {
                conversation_import::refresh_threads(app_state, &id);
            }
        }
        StoreEvent::WorkspaceAdded(workspace) => {
            let prev_active_ws = app_state.active_workspace_id.clone();
            let prev_mgmt_ws = app_state
                .resolve_management_workspace_id()
                .map(str::to_owned);
            let workspace_id = workspace.id.clone();
            let path = workspace.path.clone();
            let yolo = workspace.yolo;
            let mcp_enabled = workspace.default_enable_mcp;
            let mut added_new = false;
            if let Some(existing) = app_state
                .workspaces
                .iter_mut()
                .find(|w| w.id == workspace_id)
            {
                *existing = workspace;
            } else {
                app_state.workspaces.push(workspace);
                app_state.workspace_order.push(workspace_id.clone());
                added_new = true;
            }
            app_state.bump_workspaces_rev();
            app_state.active_workspace_id = Some(workspace_id.clone());
            if app_state.active_workspace_id != prev_active_ws
                || app_state.resolve_management_workspace_id() != prev_mgmt_ws.as_deref()
            {
                app_state.clear_mcp_auth_drafts();
            }
            app_state.sync_active_explorer_dir();
            if !app_state.scene_mode {
                app_state.persist_state();
            }
            app_state.send_native(NativeCommand::StartWorkspaceServer {
                workspace_id,
                path,
                yolo,
            });
            if added_new {
                app_state.send_native(NativeCommand::TrackAnalyticsEvent {
                    name: "workspace_added".to_string(),
                    properties: json!({
                        "eventSource": "renderer",
                        "workspaceCount": app_state.workspaces.len(),
                        "mcpEnabled": mcp_enabled,
                        "yoloEnabled": yolo,
                    }),
                });
            }
        }
        StoreEvent::WorkspaceFilesListed {
            workspace_id,
            dir,
            mut entries,
            ..
        } => {
            let norm_dir = app_state.normalize_explorer_path(&workspace_id, &dir);
            for entry in &mut entries {
                entry.path = app_state.normalize_explorer_path(&workspace_id, &entry.path);
            }
            let is_active = app_state.active_workspace_id.as_deref() == Some(workspace_id.as_str());
            if is_active {
                app_state
                    .explorer_entries_by_dir
                    .insert(norm_dir.clone(), entries.clone());
            }
            app_state
                .explorer_entries_by_workspace
                .insert((workspace_id, norm_dir), entries);
            app_state.bump_explorer_rev();
            return is_active
                && (app_state.context_sidebar.is_open() || app_state.shell_ui.right_overlay_open);
        }
        StoreEvent::FilePreviewLoaded {
            request_id,
            path,
            result,
            ..
        } => {
            if app_state.active_file_preview_request_id.as_deref() != Some(request_id.as_str()) {
                return false;
            }
            app_state.active_file_preview_request_id = None;
            match result {
                // Editing can have gone on in the open file since this one was chosen.
                Ok(preview)
                    if app_state.active_file_preview.as_ref().is_some_and(|open| {
                        (&open.workspace_id, &open.path) != (&preview.workspace_id, &preview.path)
                    }) =>
                {
                    app_state.dispatch(Action::Shell(ShellAction::OpenFilePreview(Box::new(
                        preview,
                    ))));
                }
                Ok(preview) => {
                    let is_wide = preview.spreadsheet.is_some() || preview.presentation.is_some();
                    let tab_path = preview.path.clone();
                    let tab_title = preview.title.clone();
                    if matches!(preview.image, Some(PreviewImage::Pdf(_)))
                        && let Some(prev) = app_state.active_file_preview.as_ref()
                        && prev.path == tab_path
                        && let Some(PreviewImage::Pdf(old_pdf)) = prev.image.as_ref()
                    {
                        let old_id = old_pdf.doc_id();
                        crate::views::preview::pdf::remember_pose(app_state, &tab_path, old_id);
                    }
                    if !is_wide && !crate::views::shell::state::has_active_canvas_target(app_state)
                    {
                        app_state.shell_ui.open_file_previews.insert(
                            (preview.workspace_id.clone(), tab_path.clone()),
                            preview.clone(),
                        );
                        app_state.active_file_preview = Some(preview);
                        crate::views::shell::side_tabs::open_file_tab(
                            app_state, tab_path, tab_title,
                        );
                    } else {
                        app_state.active_file_preview = Some(preview);
                    }
                }
                Err(err) => {
                    if let Some(ref mut preview) = app_state.active_file_preview
                        && preview.path == path
                    {
                        preview.error = Some(err);
                    } else {
                        app_state.dispatch(Action::Shell(ShellAction::PushToast {
                            key: "file-preview-failed".into(),
                            title: "Could not open preview".into(),
                            description: Some(err),
                            tone: NotificationTone::Error,
                        }));
                    }
                }
            }
            app_state.sync_preview_ui();
            app_state.request_missing_slides();
        }
        StoreEvent::PdfPreviewSaved {
            request_id,
            doc_id,
            path,
            result,
        } => {
            crate::views::preview::pdf::apply_saved(app_state, request_id, doc_id, path, result);
            return true;
        }
        StoreEvent::ImageBytesLoaded {
            request_id,
            mime_type,
            result,
        } => {
            if let Ok(bytes) = result {
                app_state.cache_image_bytes(request_id, mime_type, bytes);
            }
        }
        StoreEvent::ServerStarting {
            workspace_id,
            stage,
            message,
        } => {
            if !app_state.workspaces.iter().any(|w| w.id == workspace_id) {
                return false;
            }
            let rt = app_state
                .workspace_runtime_by_id
                .entry(workspace_id)
                .or_default();
            rt.server_state = ServerLifecycleState::Starting { stage, message };
        }
        StoreEvent::ServerListening {
            workspace_id,
            ws_url,
            port,
            browser_access_token,
        } => {
            app_state
                .pending_workspace_server_starts
                .remove(&workspace_id);
            if !app_state.workspaces.iter().any(|w| w.id == workspace_id) {
                return false;
            }
            let rt = app_state
                .workspace_runtime_by_id
                .entry(workspace_id.clone())
                .or_default();
            if browser_access_token.is_some() {
                rt.browser_access_token = browser_access_token.clone();
            }
            // A start can reuse a live server. Leave a healthy socket to that instance alone.
            if matches!(&rt.server_state, ServerLifecycleState::Running { ws_url: url, .. } if url == &ws_url)
                && app_state
                    .workspace_socket_by_id
                    .get(&workspace_id)
                    .is_some_and(|state| {
                        state.is_connected() || state.is_connecting_or_reconnecting()
                    })
            {
                return false;
            }
            rt.server_state = ServerLifecycleState::Running {
                ws_url: ws_url.clone(),
                port,
            };
            app_state
                .workspace_socket_by_id
                .insert(workspace_id.clone(), WsConnectionState::Connecting);
            app_state.send_ws(WsCommand::ConnectWorkspace {
                workspace_id,
                ws_url,
                browser_access_token,
            });
        }
        StoreEvent::ServerExited {
            workspace_id,
            code,
            message,
        } => {
            app_state
                .pending_workspace_server_starts
                .remove(&workspace_id);
            if !app_state.workspaces.iter().any(|w| w.id == workspace_id) {
                return false;
            }
            app_state.fail_pending_memory_generation(
                &workspace_id,
                "The workspace server stopped. Reconnect and try again.",
            );
            let rt = app_state
                .workspace_runtime_by_id
                .entry(workspace_id.clone())
                .or_default();
            rt.browser_access_token = None;
            rt.server_state = ServerLifecycleState::Failed {
                message: message.unwrap_or_else(|| format!("Server exited ({code:?})")),
            };
            app_state
                .workspace_socket_by_id
                .insert(workspace_id.clone(), WsConnectionState::Disconnected);
            app_state.send_ws(WsCommand::DisconnectWorkspace { workspace_id });
        }
        StoreEvent::WsStateChanged {
            workspace_id,
            epoch,
            state,
        } => {
            if !app_state.workspaces.iter().any(|w| w.id == workspace_id) {
                return false;
            }
            let current_epoch = app_state
                .workspace_ws_epoch_by_id
                .get(&workspace_id)
                .copied()
                .unwrap_or(0);
            if epoch < current_epoch {
                return false;
            }
            app_state
                .workspace_ws_epoch_by_id
                .insert(workspace_id.clone(), epoch);
            if matches!(
                state,
                WsConnectionState::Failed { .. } | WsConnectionState::Exhausted { .. }
            ) {
                app_state.fail_pending_memory_generation(
                    &workspace_id,
                    "Could not connect to the workspace. Reconnect and try again.",
                );
            }
            if !matches!(state, WsConnectionState::Connected) {
                app_state
                    .subscribed_threads_by_workspace
                    .remove(&workspace_id);
                let stale_resume_ids: Vec<u64> = app_state
                    .pending_resume_threads_by_rpc_id
                    .iter()
                    .filter(|&(rpc_id, tid)| {
                        app_state.pending_thread_rpc_belongs_to_workspace(
                            *rpc_id,
                            tid,
                            &workspace_id,
                        )
                    })
                    .map(|(&id, _)| id)
                    .collect();
                for id in stale_resume_ids {
                    app_state.pending_resume_threads_by_rpc_id.remove(&id);
                }
                let stale_hydrate_entries: Vec<(u64, String)> = app_state
                    .pending_hydrate_threads_by_rpc_id
                    .iter()
                    .filter(|&(rpc_id, tid)| {
                        app_state.pending_thread_rpc_belongs_to_workspace(
                            *rpc_id,
                            tid,
                            &workspace_id,
                        )
                    })
                    .map(|(&id, tid)| (id, tid.clone()))
                    .collect();
                for (id, tid) in stale_hydrate_entries {
                    app_state.pending_hydrate_threads_by_rpc_id.remove(&id);
                    if let Some(rt) = app_state.thread_runtime_by_id.get_mut(&tid) {
                        rt.hydrating = false;
                    }
                }
                let cleared_feedback_tasks: Vec<(String, String)> = app_state
                    .pending_task_feedback_rpcs
                    .iter()
                    .filter(|(_, (ws_id, _))| ws_id == &workspace_id)
                    .map(|(_, key)| key.clone())
                    .collect();
                app_state
                    .pending_task_feedback_rpcs
                    .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                for key in cleared_feedback_tasks {
                    app_state
                        .shell_ui
                        .task_feedback_submitting_tasks
                        .remove(&key);
                }
                if app_state
                    .pending_task_create_rpc
                    .as_ref()
                    .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
                {
                    app_state.pending_task_create_rpc = None;
                    app_state.shell_ui.task_create_submitting = false;
                }
                if app_state
                    .pending_agent_profile_upsert_rpc
                    .as_ref()
                    .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
                {
                    app_state.pending_agent_profile_upsert_rpc = None;
                    app_state.settings_ui.subagent_saving = false;
                    app_state.settings_ui.subagent_save_error =
                        Some("Connection dropped while saving subagent; please retry.".to_string());
                }
                if app_state
                    .pending_mcp_upsert_rpc
                    .as_ref()
                    .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
                {
                    app_state.pending_mcp_upsert_rpc = None;
                    app_state.settings_ui.mcp_editor_saving = false;
                    app_state.settings_ui.mcp_editor_error = Some(
                        "Connection dropped while saving connector; please retry.".to_string(),
                    );
                }
                if app_state
                    .pending_lmstudio_start_rpc
                    .as_ref()
                    .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
                {
                    app_state.pending_lmstudio_start_rpc = None;
                    if let Some(modal) = app_state.lmstudio_start_modal.as_mut()
                        && modal.workspace_id == workspace_id
                    {
                        modal.starting = false;
                        modal.error = Some(
                            "Connection dropped while starting LM Studio; please retry."
                                .to_string(),
                        );
                    }
                }
                app_state
                    .pending_task_questions_rpcs
                    .retain(|_, pending| pending.workspace_id != workspace_id);
                app_state
                    .pending_workspace_list_rpcs
                    .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                app_state
                    .pending_provider_catalog_refresh_rpcs
                    .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                app_state
                    .pending_provider_catalog_read_rpcs
                    .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                app_state
                    .pending_provider_api_key_rpcs
                    .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                app_state
                    .queued_provider_catalog_refresh
                    .remove(&workspace_id);
                app_state
                    .pending_model_pref_updates
                    .retain(|_, (ws_id, _, _)| ws_id != &workspace_id);
                app_state.prune_recently_confirmed_model_prefs();
                app_state
                    .pending_provider_runtime_status_rpcs
                    .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                app_state
                    .workspace_list_refresh_queued
                    .remove(&workspace_id);
            }
            let reconnecting = matches!(state, WsConnectionState::Reconnecting { .. });
            let attempt = match &state {
                WsConnectionState::Reconnecting { attempt, .. } => *attempt,
                _ => 0,
            };
            app_state
                .workspace_socket_by_id
                .insert(workspace_id.clone(), state);
            let rt = app_state
                .workspace_runtime_by_id
                .entry(workspace_id)
                .or_default();
            rt.reconnecting = reconnecting;
            rt.reconnect_attempt = attempt;
        }
        StoreEvent::WsInitialized {
            workspace_id,
            epoch,
            result,
        } => {
            if !app_state.workspaces.iter().any(|w| w.id == workspace_id) {
                return false;
            }
            let current_epoch = app_state
                .workspace_ws_epoch_by_id
                .get(&workspace_id)
                .copied()
                .unwrap_or(0);
            if epoch < current_epoch {
                return false;
            }
            app_state
                .workspace_ws_epoch_by_id
                .insert(workspace_id.clone(), epoch);
            app_state.apply_ws_initialized(&workspace_id, *result);
        }
        StoreEvent::WsNotification {
            workspace_id,
            method,
            params,
        } => {
            if !app_state.workspaces.iter().any(|w| w.id == workspace_id) {
                return false;
            }
            let suppress_bg_repaint = app_state.should_suppress_bg_delta_repaint(&method, &params);
            app_state.apply_ws_notification(&workspace_id, &method, params);
            return !suppress_bg_repaint;
        }
        StoreEvent::WsDeltaBatch {
            workspace_id,
            method,
            params,
            chunks,
        } => {
            if !app_state.workspaces.iter().any(|w| w.id == workspace_id) {
                return false;
            }
            let suppress_bg_repaint = app_state.should_suppress_bg_delta_repaint(&method, &params);
            let applied = app_state.apply_ws_delta_batch(&workspace_id, &method, params, chunks);
            return applied && !suppress_bg_repaint;
        }
        StoreEvent::WsServerRequest {
            workspace_id,
            id,
            method,
            params,
        } => {
            if !app_state.workspaces.iter().any(|w| w.id == workspace_id) {
                return false;
            }
            app_state.apply_ws_server_request(&workspace_id, id, &method, params);
        }
        StoreEvent::WsResponse {
            workspace_id,
            request_id,
            method,
            result,
        } => {
            if !app_state.workspaces.iter().any(|w| w.id == workspace_id) {
                app_state.pending_rpc_meta.remove(&request_id);
                return false;
            }
            if matches!(
                method.as_str(),
                conversation_import::LIST_SOURCES
                    | conversation_import::PREVIEW
                    | conversation_import::IMPORT
            ) && !app_state
                .pending_rpc_meta
                .get(&request_id)
                .is_some_and(|meta| meta.workspace_id == workspace_id && meta.method == method)
            {
                return false;
            }
            app_state.pending_rpc_meta.remove(&request_id);
            return app_state.apply_ws_response(&workspace_id, request_id, &method, result);
        }
        StoreEvent::WsServerResponseResult {
            workspace_id,
            request_id,
            ok,
            error,
        } => {
            let req_key = request_id_key(&request_id);
            let matching_thread_ids: Vec<String> = app_state
                .thread_runtime_by_id
                .keys()
                .filter(|tid| {
                    app_state.workspace_for_thread_strict(tid) == Some(workspace_id.as_str())
                })
                .cloned()
                .collect();
            let mut matched_any = false;
            for tid in matching_thread_ids {
                let Some(rt) = app_state.thread_runtime_by_id.get_mut(&tid) else {
                    continue;
                };
                let matched_item_id = rt.pending_interactions.iter().find_map(|item| {
                    (interaction_request_id(item) == &request_id)
                        .then(|| interaction_item_id(item).to_string())
                });
                let had_error = rt.interaction_errors.contains_key(&req_key);
                if matched_item_id.is_none() && !had_error {
                    continue;
                }
                matched_any = true;
                if ok {
                    rt.pending_interactions
                        .retain(|item| interaction_request_id(item) != &request_id);
                    rt.interaction_errors.remove(&req_key);
                    if let Some(iid) = matched_item_id {
                        rt.interaction_errors.remove(&iid);
                    }
                } else {
                    let msg = error.clone().unwrap_or_else(|| {
                        "The response could not be sent. Reconnect and retry.".to_string()
                    });
                    rt.interaction_errors.insert(req_key.clone(), msg);
                }
            }
            if ok && matched_any {
                app_state.chat_ui.clear_ask_request_by_key(&req_key);
            }
        }
        StoreEvent::WsInvalidMessage {
            workspace_id,
            message,
        } => {
            if !app_state.workspaces.iter().any(|w| w.id == workspace_id) {
                return false;
            }
            let rt = app_state
                .workspace_runtime_by_id
                .entry(workspace_id)
                .or_default();
            rt.last_error = Some(message);
        }
        StoreEvent::DiagnosticsBundleUpdated(bundle) => {
            app_state.diagnostics_bundle = bundle;
        }
        StoreEvent::UpdaterChanged(updater) => {
            if app_state.updater == updater {
                return false;
            }
            app_state.updater = updater;
        }
        StoreEvent::RemoteAccessChanged(remote) => {
            if app_state.remote_access == remote {
                return false;
            }
            app_state.remote_access = remote;
        }
        StoreEvent::TelemetryStatusChanged(status) => {
            if app_state.telemetry_status.as_ref() == Some(&status) {
                return false;
            }
            app_state.telemetry_status = Some(status);
        }
        StoreEvent::QuickChatShortcutStatus { error } => {
            app_state.quick_chat_shortcut_error = error;
        }
        StoreEvent::StateSaveHealth { error } => {
            const KEY: &str = "desktop-state-save";
            match error {
                Some(error) => app_state.push_toast(NotificationRecord {
                    key: KEY.to_owned(),
                    title: "Your changes aren’t being saved".to_owned(),
                    description: Some(format!(
                        "Settings and chat changes made now may be lost when Cowork quits. {error}"
                    )),
                    tone: NotificationTone::Warning,
                    ..NotificationRecord::default()
                }),
                None => app_state.toasts.retain(|toast| toast.key != KEY),
            }
        }
        StoreEvent::Toast {
            key,
            title,
            description,
            tone,
        } => {
            app_state.dispatch(Action::Shell(ShellAction::PushToast {
                key,
                title,
                description,
                tone,
            }));
        }
        StoreEvent::MenuInvoked(command_id) => match command_id.as_str() {
            "settings" => app_state.dispatch(Action::Navigate(NavAction::OpenSettings(None))),
            "open_skills" => app_state.dispatch(Action::Navigate(NavAction::OpenSettingsIntent {
                page: SettingsPageId::ToolAccess,
                tab: Some("skills".to_string()),
                section: None,
                new_provider: false,
            })),
            "open_updates" => app_state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
                SettingsPageId::Updates,
            )))),
            "new_chat" => {
                let ws = app_state.active_workspace_id.clone();
                app_state.dispatch(Action::Navigate(NavAction::OpenNewChat {
                    workspace_id: ws,
                }));
            }
            "toggle_sidebar" => app_state.dispatch(Action::Shell(ShellAction::ToggleSidebar)),
            "open_workspaces_settings" => {
                app_state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
                    SettingsPageId::Defaults,
                ))));
            }
            "command_palette" => {
                app_state.dispatch(Action::Shell(ShellAction::ToggleCommandPalette));
            }
            "zoom_in" => {
                app_state.dispatch(Action::Shell(ShellAction::ZoomIn));
            }
            "zoom_out" => {
                app_state.dispatch(Action::Shell(ShellAction::ZoomOut));
            }
            "reset_zoom" => {
                app_state.dispatch(Action::Shell(ShellAction::ResetZoom));
            }
            "open_quick_chat" | "file.open_quick_chat" => {
                app_state.dispatch(Action::Shell(ShellAction::OpenQuickChatWindow));
            }
            "open_utility" => {
                app_state.dispatch(Action::Shell(ShellAction::OpenUtilityWindow));
            }
            "tray_click" | "toggle_utility" => {
                app_state.dispatch(Action::Shell(ShellAction::ToggleUtilityWindow));
            }
            _ => {
                app_state.dispatch_unhandled_menu_event(&command_id);
            }
        },
        StoreEvent::QuickChatToggled => {
            app_state.dispatch(Action::Shell(ShellAction::ToggleQuickChatWindow));
        }
        StoreEvent::DeepLink(url) => {
            let trimmed = url.trim();
            if let Some(rest) = trimmed.strip_prefix("cowork://") {
                let path_only = rest.split(['?', '#']).next().unwrap_or("");
                let mut parts = path_only.split('/').filter(|s| !s.is_empty());
                match parts.next() {
                    Some("settings") => {
                        let page = parts.next().map(SettingsPageId::from_route_segment);
                        app_state.dispatch(Action::Navigate(NavAction::OpenSettings(page)));
                    }
                    Some("tasks") => {
                        if app_state
                            .feature_flags
                            .get("tasks")
                            .copied()
                            .unwrap_or(false)
                        {
                            if let Some(task_id) = parts.next() {
                                app_state.dispatch(Action::Navigate(NavAction::OpenTask(
                                    task_id.to_string(),
                                )));
                            } else {
                                app_state
                                    .dispatch(Action::Navigate(NavAction::OpenView(ViewId::Task)));
                            }
                        }
                    }
                    Some("chat") | Some("new") => {
                        app_state.dispatch(Action::Navigate(NavAction::OpenNewChat {
                            workspace_id: None,
                        }));
                    }
                    _ => {}
                }
            }
        }
        StoreEvent::WorkspaceEntryRenamed {
            workspace_id,
            old_path,
            new_path,
        } => {
            let norm_old = app_state.normalize_explorer_path(&workspace_id, &old_path);
            let norm_new = app_state.normalize_explorer_path(&workspace_id, &new_path);
            let new_name = Path::new(&new_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&new_path)
                .to_string();
            for ((ws_id, _), entries) in &mut app_state.explorer_entries_by_workspace {
                if ws_id != &workspace_id {
                    continue;
                }
                for entry in entries.iter_mut() {
                    if entry.path == old_path || entry.path == norm_old {
                        entry.path = norm_new.clone();
                        entry.name = new_name.clone();
                    }
                }
            }
            app_state.sync_active_explorer_dir();
            for old in [&old_path, &norm_old] {
                crate::views::shell::side_tabs::rename_file(
                    app_state,
                    &workspace_id,
                    old,
                    &new_path,
                    &new_name,
                );
            }
            let mut renamed_sheet = None;
            if let Some(ref mut preview) = app_state.active_file_preview
                && preview.workspace_id == workspace_id
                && (preview.path == old_path || preview.path == norm_old)
            {
                preview.path = new_path.clone();
                preview.title = new_name;
                renamed_sheet = Some(preview.spreadsheet.is_some());
            }
            if let Some(is_sheet) = renamed_sheet {
                app_state.rename_open_file(&new_path);
                app_state.sync_preview_ui();
                if is_sheet {
                    // A new name also makes a new version, which the next save has to name.
                    app_state.refresh_editor_preview(&workspace_id, &new_path);
                }
            }
            let renamed_canvas_path = app_state.canvas_document.as_ref().and_then(|doc| {
                if doc.workspace_id != workspace_id {
                    return None;
                }
                if doc.path == old_path || doc.path == norm_old {
                    return Some(new_path.clone());
                }
                let doc_p = Path::new(&doc.path);
                if let Ok(rel) = doc_p.strip_prefix(Path::new(&old_path)) {
                    return Some(Path::new(&new_path).join(rel).to_string_lossy().to_string());
                }
                if let Ok(rel) = doc_p.strip_prefix(Path::new(&norm_old)) {
                    return Some(Path::new(&new_path).join(rel).to_string_lossy().to_string());
                }
                None
            });
            if let Some(next_path) = renamed_canvas_path {
                app_state.reopen_canvas_document_after_rename(next_path);
            }
        }
        StoreEvent::WorkspaceEntryRenameFailed { error, .. } => {
            app_state.dispatch(Action::Shell(ShellAction::PushToast {
                key: "explorer-rename-failed".to_string(),
                title: "Could not rename item".to_string(),
                description: Some(error),
                tone: NotificationTone::Error,
            }));
        }
        StoreEvent::LaunchableFileConfirmRequired { path, file_name } => {
            let target = app_state.last_launchable_window;
            let tag = app_state.next_tag("launchable");
            let req = ConfirmDialogRequest {
                id: format!("launchable-open:{tag}"),
                title: "Open file that can run code?".to_string(),
                message: format!(
                    "\"{file_name}\" can run programs on this computer.\n\nOpening it runs it outside Cowork's sandbox. Only continue if you trust where this file came from."
                ),
                confirm_label: "Open Anyway".to_string(),
                cancel_label: "Cancel".to_string(),
                destructive: true,
            };
            if target == app_state.window_mode {
                app_state.pending_launchable_open_path = Some(path);
                app_state.pending_confirm_dialog = Some(req);
            } else {
                app_state
                    .pending_launchable_paths_by_window
                    .insert(target, path);
                app_state.set_confirm_dialog_for_window(target, req);
            }
        }
        StoreEvent::ConfirmWindowClose {
            window_id,
            request_id,
            title,
            message,
        } => {
            let target = WindowMode::from_window_key(&window_id);
            let req = ConfirmDialogRequest {
                id: format!("window-close:{window_id}:{request_id}"),
                title,
                message,
                confirm_label: "Close Anyway".to_string(),
                cancel_label: "Keep Open".to_string(),
                destructive: true,
            };
            app_state.set_confirm_dialog_for_window(target, req);
        }
        StoreEvent::LocalTranscriptLoaded {
            request_id,
            thread_id,
            result,
        } => {
            if app_state
                .pending_local_transcript_request_by_thread
                .get(&thread_id)
                .is_none_or(|expected| expected.as_str() != request_id)
            {
                return false;
            }
            app_state
                .pending_local_transcript_request_by_thread
                .remove(&thread_id);
            let known_thread = app_state.threads.iter().any(|t| t.id == thread_id)
                || app_state.archived_threads.iter().any(|t| t.id == thread_id)
                || app_state
                    .agent_viewer
                    .as_ref()
                    .is_some_and(|v| v.agent_id == thread_id)
                || app_state
                    .thread_runtime_by_id
                    .values()
                    .any(|rt| rt.agents.iter().any(|a| a.agent_id == thread_id))
                || app_state.route().active_thread_id.as_deref() == Some(thread_id.as_str())
                || app_state.persisted_active_thread_id.as_deref() == Some(thread_id.as_str());
            if !known_thread {
                let cleared = app_state
                    .thread_runtime_by_id
                    .get_mut(&thread_id)
                    .is_some_and(|rt| std::mem::take(&mut rt.hydrating));
                return cleared;
            }
            match result {
                Ok(entries) => app_state.replay_local_transcript(&thread_id, entries),
                Err(err) => {
                    let was_hydrated = app_state
                        .thread_runtime_by_id
                        .get(&thread_id)
                        .is_some_and(|rt| rt.hydrated);
                    let rt = app_state.thread_runtime_by_id.entry(thread_id).or_default();
                    rt.hydrating = false;
                    if !was_hydrated {
                        rt.last_error = Some(err);
                    }
                }
            }
        }
        StoreEvent::ProductAnalyticsStateUpdated(val) => {
            if app_state.product_analytics == val {
                return false;
            }
            app_state.product_analytics = val;
        }
    }
    true
}
