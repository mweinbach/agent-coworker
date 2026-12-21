use base64::Engine as _;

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
        let request_id = self.services.next_rpc_id;
        self.services.next_rpc_id += 1;
        self.pending_rpc_meta.insert(
            request_id,
            PendingRpcMeta {
                workspace_id: workspace_id.to_string(),
                method: method.to_string(),
            },
        );
        self.send_ws(WsCommand::SendRequest {
            workspace_id: workspace_id.to_string(),
            request_id,
            method: method.to_string(),
            params,
            timeout_ms,
            retry_on_disconnect,
        });
        request_id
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
        mut msg: PendingThreadMessage,
        prepend: bool,
    ) {
        let trimmed = msg.text.trim().to_string();
        if trimmed.is_empty() && msg.attachments.is_empty() {
            return;
        }
        msg.text = trimmed;
        let queue = self
            .pending_thread_messages
            .entry(thread_id.to_string())
            .or_default();
        if prepend {
            queue.push_front(msg);
        } else {
            queue.push_back(msg);
        }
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
        if old_id == new_id {
            return;
        }
        if let Some(old_rt) = self.thread_runtime_by_id.remove(old_id) {
            self.thread_runtime_by_id
                .entry(new_id.to_string())
                .or_insert(old_rt);
        }
        if let Some(old_q) = self.pending_thread_messages.remove(old_id)
            && !self.pending_thread_messages.contains_key(new_id)
            && !old_q.is_empty()
        {
            self.pending_thread_messages
                .insert(new_id.to_string(), old_q);
        }
        if let Some(old_draft) = self.composer_drafts.remove(old_id) {
            self.composer_drafts
                .entry(new_id.to_string())
                .or_insert(old_draft);
        }
        if let Some(old_previews) = self.attachment_previews_by_key.remove(old_id) {
            self.attachment_previews_by_key
                .entry(new_id.to_string())
                .or_insert(old_previews);
        }
        if let Some(in_flight) = self.pending_upload_stages_by_key.remove(old_id) {
            *self
                .pending_upload_stages_by_key
                .entry(new_id.to_string())
                .or_insert(0) += in_flight;
        }
        if let Some(usage) = self.usage_by_thread.remove(old_id) {
            self.usage_by_thread
                .entry(new_id.to_string())
                .or_insert(usage);
        }
        self.pending_local_transcript_request_by_thread
            .remove(old_id);
        if old_id != new_id {
            self.rekeyed_thread_ids
                .insert(old_id.to_string(), new_id.to_string());
            self.rekeyed_gen = self.rekeyed_gen.wrapping_add(1).max(1);
        }
        self.nav.rekey_thread_id(old_id, new_id);
        if self.persisted_active_thread_id.as_deref() == Some(old_id) {
            self.persisted_active_thread_id = Some(new_id.to_string());
        }
    }

    /// Rewrites any stale draft thread IDs held in this window's navigation history
    /// after another window (or earlier response) rekeyed them to server thread IDs.
    pub fn reconcile_rekeyed_thread_ids(&mut self) -> bool {
        if self.rekeyed_thread_ids.is_empty()
            || (self.rekeyed_gen > 0 && self.last_reconciled_rekeyed_gen == self.rekeyed_gen)
        {
            return false;
        }
        self.last_reconciled_rekeyed_gen = self.rekeyed_gen;
        let pairs: Vec<(String, String)> = self
            .rekeyed_thread_ids
            .keys()
            .filter_map(|old_id| {
                self.resolve_rekeyed_thread_id(old_id)
                    .map(|new_id| (old_id.clone(), new_id))
            })
            .collect();
        let mut changed = false;
        for (old_id, new_id) in pairs {
            if self.nav.rekey_thread_id(&old_id, &new_id) {
                changed = true;
            }
        }
        if changed
            && self.window_mode == WindowMode::Main
            && let Some(cur_tid) = self.nav.current().active_thread_id.clone()
        {
            self.persisted_active_thread_id = Some(cur_tid).filter(|tid| {
                self.threads
                    .iter()
                    .find(|t| &t.id == tid)
                    .is_none_or(|t| !t.draft)
            });
        }
        changed
    }

    pub(super) fn resolve_rekeyed_thread_id(&self, start: &str) -> Option<String> {
        let mut cur = start;
        let mut resolved = None;
        for _ in 0..8 {
            let Some(next) = self.rekeyed_thread_ids.get(cur) else {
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

    /// Persists the current `composer_edit` text under `old_key` and loads `new_key`'s draft text.
    /// Returns `true` if `persist_state()` was triggered.
    pub(super) fn sync_composer_edit_across_switch(
        &mut self,
        old_key: &str,
        new_key: &str,
    ) -> bool {
        if old_key == new_key {
            return false;
        }
        let current_text = self.composer_edit.text.clone();
        let prev_text = self
            .composer_drafts
            .get(old_key)
            .map(|d| d.text.as_str())
            .unwrap_or("");
        let changed = current_text != prev_text;
        if !current_text.is_empty() || self.composer_drafts.contains_key(old_key) {
            self.composer_drafts
                .entry(old_key.to_string())
                .or_default()
                .text = current_text;
        }
        let next_text = self
            .composer_drafts
            .get(new_key)
            .map(|d| d.text.as_str())
            .unwrap_or("");
        self.composer_edit = TextEdit::new(next_text);
        if changed && !self.scene_mode && self.native_ready {
            self.persist_state();
            return true;
        }
        false
    }

    pub(super) fn attach_bytes_to_composer(
        &mut self,
        key: &str,
        filename: String,
        mime_type: String,
        bytes: &[u8],
    ) {
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        if mime_type.starts_with("image/") {
            let (width, height) = probe_image_dimensions(bytes)
                .map(|(w, h)| (Some(w), Some(h)))
                .unwrap_or((None, None));
            let data_url = Some(format!("data:{mime_type};base64,{encoded}"));
            self.attachment_previews_by_key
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
        self.composer_drafts
            .entry(key.to_string())
            .or_default()
            .attachments
            .push(TurnAttachmentInputPart::InlineFile {
                filename,
                content_base64: encoded,
                mime_type,
            });
    }

    fn resolve_composer_upload_target(
        &mut self,
        key: &str,
    ) -> Option<(String, String, Option<String>)> {
        let ws_id = if let Some(project_ws_id) = key.strip_prefix("new:project:") {
            self.workspaces
                .iter()
                .find(|w| w.id == project_ws_id && !w.archived)
                .map(|w| w.id.clone())
                .or_else(|| {
                    self.resolve_landing_target_workspace()
                        .map(|w| w.id.clone())
                })
        } else if key == "new:oneOff" {
            let existing = self
                .workspaces
                .iter()
                .find(|w| w.one_off_chat && !w.archived)
                .map(|w| w.id.clone());
            Some(existing.unwrap_or_else(|| {
                let id = self.ensure_or_create_quick_chat_workspace();
                if self.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL) {
                    self.landing_workspace_id = Some(id.clone());
                }
                id
            }))
        } else if key == "__new__" {
            if self.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL) {
                let id = self.ensure_or_create_quick_chat_workspace();
                self.landing_workspace_id = Some(id.clone());
                Some(id)
            } else {
                self.resolve_landing_target_workspace()
                    .map(|w| w.id.clone())
            }
        } else {
            self.workspace_for_thread(key)
                .or_else(|| self.active_workspace_id.clone())
        }?;
        let ws_root = self.workspace_path(&ws_id)?;
        let uploads_directory = self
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

    /// Tells the user which attachments of a restored legacy prompt were left out.
    fn report_unrestored_legacy_attachments(
        &mut self,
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
        let toast_ts = self.wall_clock_secs();
        self.toasts.retain(|t| t.key != "legacy-draft-attachments");
        self.toasts.push(NotificationRecord {
            key: "legacy-draft-attachments".to_string(),
            title: "Some draft attachments were not restored".to_string(),
            description: Some(message),
            tone: NotificationTone::Warning,
            created_at_secs: toast_ts,
            link: None,
        });
    }

    pub(super) fn report_composer_attachment_error(&mut self, key: &str, message: String) {
        self.composer_drafts
            .entry(key.to_string())
            .or_default()
            .submission_error = Some(message.clone());
        let toast_ts = self.wall_clock_secs();
        self.toasts.retain(|t| t.key != "composer-attachment-error");
        self.toasts.push(NotificationRecord {
            key: "composer-attachment-error".to_string(),
            title: "Unable to attach file".to_string(),
            description: Some(message),
            tone: NotificationTone::Warning,
            created_at_secs: toast_ts,
            link: None,
        });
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
        const MAX_INLINE_BYTES: u64 = 10 * 1024 * 1024;
        let resolved_key = self.resolve_composer_draft_key(key);
        let key = resolved_key.as_str();
        let use_async_reader = self.services.native_tx.is_some();
        for (path, upload_token) in paths {
            let filename = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("attachment")
                .to_string();
            let mime_type = mime_type_for_path(&path).to_string();
            if use_async_reader {
                *self
                    .pending_upload_stages_by_key
                    .entry(key.to_string())
                    .or_insert(0) += 1;
                self.send_native(NativeCommand::ReadComposerInlineAttachment {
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
                    self.report_composer_attachment_error(
                        key,
                        format!("Unable to read \"{filename}\": {err}"),
                    );
                    continue;
                }
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                self.report_composer_attachment_error(
                    key,
                    format!("\"{filename}\" must be a regular file (not a folder or symlink)."),
                );
                continue;
            }
            if meta.len() <= MAX_INLINE_BYTES {
                use std::io::Read as _;
                let read_result = crate::native::security::open_regular_file_no_follow(&path)
                    .and_then(|(file, opened_meta)| {
                        if opened_meta.len() > MAX_INLINE_BYTES {
                            return Err(std::io::Error::other(
                                "file exceeds the 10 MB inline limit",
                            ));
                        }
                        let mut bytes = Vec::new();
                        file.take(MAX_INLINE_BYTES + 1).read_to_end(&mut bytes)?;
                        if bytes.len() as u64 > MAX_INLINE_BYTES {
                            return Err(std::io::Error::other(
                                "file exceeds the 10 MB inline limit",
                            ));
                        }
                        Ok(bytes)
                    });
                match read_result {
                    Ok(bytes) => {
                        self.attach_bytes_to_composer(key, filename, mime_type, &bytes);
                    }
                    Err(err) => {
                        self.report_composer_attachment_error(
                            key,
                            format!("Unable to read \"{filename}\": {err}"),
                        );
                    }
                }
                continue;
            }
            let Some((workspace_id, workspace_root, uploads_directory)) =
                self.resolve_composer_upload_target(key)
            else {
                self.report_composer_attachment_error(
                    key,
                    format!(
                        "Select a workspace before attaching \"{filename}\" (files over 10 MB must be staged in workspace uploads)."
                    ),
                );
                continue;
            };
            *self
                .pending_upload_stages_by_key
                .entry(key.to_string())
                .or_insert(0) += 1;
            self.send_native(NativeCommand::StageComposerUpload {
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
        if let Some(ref flag) = self.services.wake_pending {
            flag.swap(false, Ordering::AcqRel);
        }
        let mut changed = false;
        while let Ok(event) = self.services.event_rx.try_recv() {
            if self.apply_store_event_tracked(event) {
                changed = true;
            }
        }
        self.tick_persist_timer();
        if self.tick_canvas_timers() {
            changed = true;
        }
        if changed {
            self.shared_dirty = true;
        }
        changed
    }

    fn cache_image_bytes(&mut self, request_id: String, mime_type: Option<String>, bytes: Vec<u8>) {
        let len = bytes.len();
        if len > MAX_CACHED_IMAGE_BYTES {
            return;
        }
        if let Some((_, prev)) = self.image_bytes_by_request.remove(&request_id) {
            self.image_bytes_total = self.image_bytes_total.saturating_sub(prev.len());
            self.image_bytes_order.retain(|key| key != &request_id);
        }
        while self.image_bytes_by_request.len() >= MAX_CACHED_IMAGE_ENTRIES
            || self.image_bytes_total.saturating_add(len) > MAX_CACHED_IMAGE_BYTES
        {
            let Some(oldest) = self.image_bytes_order.pop_front() else {
                break;
            };
            if let Some((_, evicted)) = self.image_bytes_by_request.remove(&oldest) {
                self.image_bytes_total = self.image_bytes_total.saturating_sub(evicted.len());
            }
        }
        self.image_bytes_total = self.image_bytes_total.saturating_add(len);
        self.image_bytes_order.push_back(request_id.clone());
        self.image_bytes_by_request
            .insert(request_id, (mime_type, bytes));
    }

    /// Applies an asynchronous `StoreEvent` onto `AppState`.
    pub fn apply_store_event(&mut self, event: StoreEvent) {
        if self.apply_store_event_tracked(event) {
            self.shared_dirty = true;
        }
    }

    pub(crate) fn apply_store_event_tracked(&mut self, event: StoreEvent) -> bool {
        match event {
            StoreEvent::NativeReady {
                persisted,
                is_packaged,
                system_dark,
            } => {
                self.native_ready = true;
                self.is_packaged = is_packaged;
                self.updater.packaged = is_packaged;
                if self.scene_mode {
                    return true;
                }
                if let Some(dark) = system_dark {
                    self.system_dark_override = Some(dark);
                }
                let persisted_task_creation_draft = persisted.task_creation_draft;
                self.desktop_settings = persisted.settings;
                self.onboarding = persisted.onboarding;
                self.product_analytics = persisted.product_analytics;
                self.feature_flag_overrides = persisted.feature_flags;
                self.feature_flags =
                    resolve_feature_flags(is_packaged, &self.feature_flag_overrides);
                let prev_active_ws = self.active_workspace_id.clone();
                let prev_mgmt_ws = self.resolve_management_workspace_id().map(str::to_owned);
                self.workspaces = persisted.workspaces;
                self.workspace_order = persisted.workspace_order;
                self.bump_settings_rev();
                self.bump_workspaces_rev();
                let ws_ids: HashSet<&str> = self.workspaces.iter().map(|w| w.id.as_str()).collect();
                if self
                    .shell_ui
                    .pending_trash_entry
                    .as_ref()
                    .is_some_and(|entry| !ws_ids.contains(entry.workspace_id.as_str()))
                {
                    self.shell_ui.pending_trash_entry = None;
                }
                self.threads = persisted
                    .threads
                    .into_iter()
                    .filter(|t| {
                        !t.draft
                            && t.source_task_id.is_none()
                            && ws_ids.contains(t.workspace_id.as_str())
                    })
                    .collect();
                self.bump_threads_rev();
                if !self.onboarding.completed
                    && !self.onboarding.dismissed
                    && (!self.workspaces.is_empty() || !self.threads.is_empty())
                {
                    self.onboarding.completed = true;
                }
                self.archived_threads = self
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
                self.enforce_archived_chat_retention(None);
                self.collapsed_workspace_ids =
                    persisted.collapsed_workspace_ids.into_iter().collect();
                self.collapsed_sidebar_sections =
                    persisted.collapsed_sidebar_sections.into_iter().collect();
                self.active_workspace_id = persisted
                    .active_workspace_id
                    .filter(|id| self.workspaces.iter().any(|w| w.id == *id && !w.archived));
                let restored_thread = persisted.active_thread_id.and_then(|thread_id| {
                    if let Some(t) = self.threads.iter().find(|t| t.id == thread_id) {
                        if t.archived {
                            None
                        } else {
                            Some((t.id.clone(), Some(t.workspace_id.clone())))
                        }
                    } else if self.threads.is_empty() && self.active_workspace_id.is_some() {
                        Some((thread_id, self.active_workspace_id.clone()))
                    } else {
                        None
                    }
                });
                if let Some((thread_id, thread_ws_id)) = restored_thread {
                    if let Some(ws_id) = thread_ws_id
                        && self.workspaces.iter().any(|w| w.id == ws_id && !w.archived)
                    {
                        self.active_workspace_id = Some(ws_id);
                    }
                    self.persisted_active_thread_id = Some(thread_id.clone());
                    self.nav.replace_current(NavigationSnapshot {
                        view: ViewId::Chat,
                        settings_page: self.nav.current().settings_page,
                        last_non_settings_view: ViewId::Chat,
                        active_thread_id: Some(thread_id.clone()),
                        ..NavigationSnapshot::default()
                    });
                    self.request_local_transcript(&thread_id);
                } else {
                    self.persisted_active_thread_id = None;
                }
                let start_ws = self
                    .active_workspace_id
                    .as_deref()
                    .and_then(|id| self.workspaces.iter().find(|w| w.id == id && !w.archived))
                    .or_else(|| self.workspaces.iter().find(|w| !w.archived))
                    .map(|w| (w.id.clone(), w.path.clone(), w.yolo));
                if let Some((workspace_id, path, yolo)) = start_ws {
                    self.active_workspace_id = Some(workspace_id.clone());
                    self.send_native(NativeCommand::StartWorkspaceServer {
                        workspace_id,
                        path,
                        yolo,
                    });
                }
                if self.active_workspace_id != prev_active_ws
                    || self.resolve_management_workspace_id() != prev_mgmt_ws.as_deref()
                {
                    self.clear_mcp_auth_drafts();
                }
                // Archived chats keep their drafts: archiving is reversible, and a deleted or
                // expired chat drops its draft when it is removed.
                let valid_draft_threads: HashSet<String> = self
                    .threads
                    .iter()
                    .filter(|t| !t.draft && t.source_task_id.is_none())
                    .map(|t| t.id.clone())
                    .collect();
                let valid_project_workspaces: HashSet<String> = self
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
                    let landing_key = self.landing_composer_key();
                    restored_drafts.entry(landing_key).or_insert(draft);
                }
                // The previous app's pending new-chat prompt goes into the landing composer, but a
                // draft that composer already holds is newer and wins. Either way the next save
                // drops the legacy entry, so the migration happens once.
                let legacy_research_migrated = match persisted.legacy_research_draft {
                    Some(legacy) => {
                        let landing_key = self.landing_composer_key();
                        let vacant = !restored_drafts.contains_key(&landing_key);
                        let restorable = !legacy.draft.is_empty();
                        if vacant && restorable {
                            restored_drafts.insert(landing_key, legacy.draft);
                        }
                        if vacant && !legacy.dropped_attachments.is_empty() {
                            self.report_unrestored_legacy_attachments(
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
                    if target.is_empty() || self.active_workspace_id.as_deref() == Some(target) {
                        self.apply_task_creation_draft(&persisted_task_creation_draft);
                    } else if self.workspaces.iter().any(|w| w.id == target) {
                        // The draft belongs to another project: keep it (and keep saving it)
                        // until that project is selected, instead of dropping it.
                        self.deferred_task_creation_draft = Some(persisted_task_creation_draft);
                    }
                }
                self.composer_drafts = restored_drafts;
                let active_composer_key = self.composer_key();
                if let Some(draft) = self.composer_drafts.get(&active_composer_key)
                    && !draft.text.is_empty()
                {
                    self.composer_edit = TextEdit::new(&draft.text);
                }
                self.sync_active_explorer_dir();
                #[cfg(debug_assertions)]
                self.apply_pending_dev_state();
                if legacy_research_migrated {
                    // Commit the migration (and drop the legacy entry) without waiting for an edit.
                    self.persist_state();
                }
            }
            StoreEvent::SystemAppearanceChanged { system_dark } => {
                self.system_dark_override = Some(system_dark);
            }
            StoreEvent::FolderPicked {
                path: Some(path), ..
            } => {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|s| s.to_string());
                self.dispatch(Action::Native(NativeAction::AddWorkspace { path, name }));
            }
            StoreEvent::FolderPicked { path: None, .. } => {}
            StoreEvent::FilesPicked { request_id, paths } => {
                if let Some(key) = self.pending_picker_composer_by_request.remove(&request_id) {
                    self.ingest_composer_path_sources(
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
                let Some(key) = self.settle_composer_attachment_completion(&key) else {
                    return false;
                };
                match result {
                    Ok(staged_path) => {
                        let draft = self.composer_drafts.entry(key).or_default();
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
                        self.report_composer_attachment_error(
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
                let Some(key) = self.settle_composer_attachment_completion(&key) else {
                    return false;
                };
                match result {
                    Ok(ComposerInlineReadOutcome::Inline(payload)) => {
                        if let Some(data_url) = payload.data_url {
                            self.attachment_previews_by_key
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
                        let draft = self.composer_drafts.entry(key).or_default();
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
                            self.resolve_composer_upload_target(&key)
                        else {
                            self.report_composer_attachment_error(
                                &key,
                                format!(
                                    "Select a workspace before attaching \"{filename}\" (files over 10 MB must be staged in workspace uploads)."
                                ),
                            );
                            return true;
                        };
                        *self
                            .pending_upload_stages_by_key
                            .entry(key.clone())
                            .or_insert(0) += 1;
                        self.send_native(NativeCommand::StageComposerUpload {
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
                        self.report_composer_attachment_error(&key, err);
                    }
                }
            }
            StoreEvent::ImportedWorkspacesLoaded(workspaces) => {
                let ids: Vec<_> = workspaces.iter().map(|ws| ws.id.clone()).collect();
                for workspace in workspaces {
                    if !self.workspaces.iter().any(|w| w.id == workspace.id) {
                        self.workspace_order.push(workspace.id.clone());
                        self.workspaces.push(workspace);
                    }
                }
                if !ids.is_empty() {
                    self.bump_workspaces_rev();
                }
                // Apply the merged, persisted registry to the host before starting its sidecars.
                if !ids.is_empty() && !self.scene_mode {
                    self.persist_state();
                }
                for id in ids {
                    conversation_import::refresh_threads(self, &id);
                }
            }
            StoreEvent::WorkspaceAdded(workspace) => {
                let prev_active_ws = self.active_workspace_id.clone();
                let prev_mgmt_ws = self.resolve_management_workspace_id().map(str::to_owned);
                let workspace_id = workspace.id.clone();
                let path = workspace.path.clone();
                let yolo = workspace.yolo;
                let mcp_enabled = workspace.default_enable_mcp;
                let mut added_new = false;
                if let Some(existing) = self.workspaces.iter_mut().find(|w| w.id == workspace_id) {
                    *existing = workspace;
                } else {
                    self.workspaces.push(workspace);
                    self.workspace_order.push(workspace_id.clone());
                    added_new = true;
                }
                self.bump_workspaces_rev();
                self.active_workspace_id = Some(workspace_id.clone());
                if self.active_workspace_id != prev_active_ws
                    || self.resolve_management_workspace_id() != prev_mgmt_ws.as_deref()
                {
                    self.clear_mcp_auth_drafts();
                }
                self.sync_active_explorer_dir();
                if !self.scene_mode {
                    self.persist_state();
                }
                self.send_native(NativeCommand::StartWorkspaceServer {
                    workspace_id,
                    path,
                    yolo,
                });
                if added_new {
                    self.send_native(NativeCommand::TrackAnalyticsEvent {
                        name: "workspace_added".to_string(),
                        properties: json!({
                            "eventSource": "renderer",
                            "workspaceCount": self.workspaces.len(),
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
                let norm_dir = self.normalize_explorer_path(&workspace_id, &dir);
                for entry in &mut entries {
                    entry.path = self.normalize_explorer_path(&workspace_id, &entry.path);
                }
                let is_active = self.active_workspace_id.as_deref() == Some(workspace_id.as_str());
                if is_active {
                    self.explorer_entries_by_dir
                        .insert(norm_dir.clone(), entries.clone());
                }
                self.explorer_entries_by_workspace
                    .insert((workspace_id, norm_dir), entries);
                self.bump_explorer_rev();
                return is_active
                    && (self.context_sidebar.is_open() || self.shell_ui.right_overlay_open);
            }
            StoreEvent::FilePreviewLoaded {
                request_id,
                path,
                result,
                ..
            } => {
                if self.active_file_preview_request_id.as_deref() != Some(request_id.as_str()) {
                    return false;
                }
                self.active_file_preview_request_id = None;
                match result {
                    Ok(preview) => {
                        let is_wide =
                            preview.spreadsheet.is_some() || preview.presentation.is_some();
                        let tab_path = preview.path.clone();
                        let tab_title = preview.title.clone();
                        if matches!(preview.image, Some(PreviewImage::Pdf(_)))
                            && let Some(prev) = self.active_file_preview.as_ref()
                            && prev.path == tab_path
                            && let Some(PreviewImage::Pdf(old_pdf)) = prev.image.as_ref()
                        {
                            let old_id = old_pdf.doc_id();
                            crate::views::preview::pdf::remember_pose(self, &tab_path, old_id);
                        }
                        if !is_wide && !crate::views::shell::state::has_active_canvas_target(self) {
                            self.shell_ui.open_file_previews.insert(
                                (preview.workspace_id.clone(), tab_path.clone()),
                                preview.clone(),
                            );
                            self.active_file_preview = Some(preview);
                            crate::views::shell::side_tabs::open_file_tab(
                                self, tab_path, tab_title,
                            );
                        } else {
                            self.active_file_preview = Some(preview);
                        }
                    }
                    Err(err) => {
                        if let Some(ref mut preview) = self.active_file_preview
                            && preview.path == path
                        {
                            preview.error = Some(err);
                        } else {
                            self.dispatch(Action::Shell(ShellAction::PushToast {
                                key: "file-preview-failed".into(),
                                title: "Could not open preview".into(),
                                description: Some(err),
                                tone: NotificationTone::Error,
                            }));
                        }
                    }
                }
                self.sync_preview_ui();
            }
            StoreEvent::PdfPreviewSaved {
                request_id,
                doc_id,
                path,
                result,
            } => {
                crate::views::preview::pdf::apply_saved(self, request_id, doc_id, path, result);
                return true;
            }
            StoreEvent::ImageBytesLoaded {
                request_id,
                mime_type,
                result,
            } => {
                if let Ok(bytes) = result {
                    self.cache_image_bytes(request_id, mime_type, bytes);
                }
            }
            StoreEvent::ServerStarting {
                workspace_id,
                stage,
                message,
            } => {
                if !self.workspaces.iter().any(|w| w.id == workspace_id) {
                    return false;
                }
                let rt = self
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
                self.pending_workspace_server_starts.remove(&workspace_id);
                if !self.workspaces.iter().any(|w| w.id == workspace_id) {
                    return false;
                }
                let rt = self
                    .workspace_runtime_by_id
                    .entry(workspace_id.clone())
                    .or_default();
                if browser_access_token.is_some() {
                    rt.browser_access_token = browser_access_token.clone();
                }
                // A start can reuse a live server. Leave a healthy socket to that instance alone.
                if matches!(&rt.server_state, ServerLifecycleState::Running { ws_url: url, .. } if url == &ws_url)
                    && self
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
                self.workspace_socket_by_id
                    .insert(workspace_id.clone(), WsConnectionState::Connecting);
                self.send_ws(WsCommand::ConnectWorkspace {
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
                self.pending_workspace_server_starts.remove(&workspace_id);
                if !self.workspaces.iter().any(|w| w.id == workspace_id) {
                    return false;
                }
                self.fail_pending_memory_generation(
                    &workspace_id,
                    "The workspace server stopped. Reconnect and try again.",
                );
                let rt = self
                    .workspace_runtime_by_id
                    .entry(workspace_id.clone())
                    .or_default();
                rt.browser_access_token = None;
                rt.server_state = ServerLifecycleState::Failed {
                    message: message.unwrap_or_else(|| format!("Server exited ({code:?})")),
                };
                self.workspace_socket_by_id
                    .insert(workspace_id.clone(), WsConnectionState::Disconnected);
                self.send_ws(WsCommand::DisconnectWorkspace { workspace_id });
            }
            StoreEvent::WsStateChanged {
                workspace_id,
                epoch,
                state,
            } => {
                if !self.workspaces.iter().any(|w| w.id == workspace_id) {
                    return false;
                }
                let current_epoch = self
                    .workspace_ws_epoch_by_id
                    .get(&workspace_id)
                    .copied()
                    .unwrap_or(0);
                if epoch < current_epoch {
                    return false;
                }
                self.workspace_ws_epoch_by_id
                    .insert(workspace_id.clone(), epoch);
                if matches!(
                    state,
                    WsConnectionState::Failed { .. } | WsConnectionState::Exhausted { .. }
                ) {
                    self.fail_pending_memory_generation(
                        &workspace_id,
                        "Could not connect to the workspace. Reconnect and try again.",
                    );
                }
                if !matches!(state, WsConnectionState::Connected) {
                    self.subscribed_threads_by_workspace.remove(&workspace_id);
                    let stale_resume_ids: Vec<u64> = self
                        .pending_resume_threads_by_rpc_id
                        .iter()
                        .filter(|&(rpc_id, tid)| {
                            self.pending_thread_rpc_belongs_to_workspace(
                                *rpc_id,
                                tid,
                                &workspace_id,
                            )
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
                            self.pending_thread_rpc_belongs_to_workspace(
                                *rpc_id,
                                tid,
                                &workspace_id,
                            )
                        })
                        .map(|(&id, tid)| (id, tid.clone()))
                        .collect();
                    for (id, tid) in stale_hydrate_entries {
                        self.pending_hydrate_threads_by_rpc_id.remove(&id);
                        if let Some(rt) = self.thread_runtime_by_id.get_mut(&tid) {
                            rt.hydrating = false;
                        }
                    }
                    let cleared_feedback_tasks: Vec<(String, String)> = self
                        .pending_task_feedback_rpcs
                        .iter()
                        .filter(|(_, (ws_id, _))| ws_id == &workspace_id)
                        .map(|(_, key)| key.clone())
                        .collect();
                    self.pending_task_feedback_rpcs
                        .retain(|_, (ws_id, _)| ws_id != &workspace_id);
                    for key in cleared_feedback_tasks {
                        self.shell_ui.task_feedback_submitting_tasks.remove(&key);
                    }
                    if self
                        .pending_task_create_rpc
                        .as_ref()
                        .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
                    {
                        self.pending_task_create_rpc = None;
                        self.shell_ui.task_create_submitting = false;
                    }
                    if self
                        .pending_agent_profile_upsert_rpc
                        .as_ref()
                        .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
                    {
                        self.pending_agent_profile_upsert_rpc = None;
                        self.settings_ui.subagent_saving = false;
                        self.settings_ui.subagent_save_error = Some(
                            "Connection dropped while saving subagent; please retry.".to_string(),
                        );
                    }
                    if self
                        .pending_mcp_upsert_rpc
                        .as_ref()
                        .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
                    {
                        self.pending_mcp_upsert_rpc = None;
                        self.settings_ui.mcp_editor_saving = false;
                        self.settings_ui.mcp_editor_error = Some(
                            "Connection dropped while saving connector; please retry.".to_string(),
                        );
                    }
                    if self
                        .pending_lmstudio_start_rpc
                        .as_ref()
                        .is_some_and(|(_, ws_id)| ws_id == &workspace_id)
                    {
                        self.pending_lmstudio_start_rpc = None;
                        if let Some(modal) = self.lmstudio_start_modal.as_mut()
                            && modal.workspace_id == workspace_id
                        {
                            modal.starting = false;
                            modal.error = Some(
                                "Connection dropped while starting LM Studio; please retry."
                                    .to_string(),
                            );
                        }
                    }
                    self.pending_task_questions_rpcs
                        .retain(|_, pending| pending.workspace_id != workspace_id);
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
                }
                let reconnecting = matches!(state, WsConnectionState::Reconnecting { .. });
                let attempt = match &state {
                    WsConnectionState::Reconnecting { attempt, .. } => *attempt,
                    _ => 0,
                };
                self.workspace_socket_by_id
                    .insert(workspace_id.clone(), state);
                let rt = self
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
                if !self.workspaces.iter().any(|w| w.id == workspace_id) {
                    return false;
                }
                let current_epoch = self
                    .workspace_ws_epoch_by_id
                    .get(&workspace_id)
                    .copied()
                    .unwrap_or(0);
                if epoch < current_epoch {
                    return false;
                }
                self.workspace_ws_epoch_by_id
                    .insert(workspace_id.clone(), epoch);
                self.apply_ws_initialized(&workspace_id, *result);
            }
            StoreEvent::WsNotification {
                workspace_id,
                method,
                params,
            } => {
                if !self.workspaces.iter().any(|w| w.id == workspace_id) {
                    return false;
                }
                let suppress_bg_repaint = self.should_suppress_bg_delta_repaint(&method, &params);
                self.apply_ws_notification(&workspace_id, &method, params);
                return !suppress_bg_repaint;
            }
            StoreEvent::WsDeltaBatch {
                workspace_id,
                method,
                params,
                chunks,
            } => {
                if !self.workspaces.iter().any(|w| w.id == workspace_id) {
                    return false;
                }
                let suppress_bg_repaint = self.should_suppress_bg_delta_repaint(&method, &params);
                let applied = self.apply_ws_delta_batch(&workspace_id, &method, params, chunks);
                return applied && !suppress_bg_repaint;
            }
            StoreEvent::WsServerRequest {
                workspace_id,
                id,
                method,
                params,
            } => {
                if !self.workspaces.iter().any(|w| w.id == workspace_id) {
                    return false;
                }
                self.apply_ws_server_request(&workspace_id, id, &method, params);
            }
            StoreEvent::WsResponse {
                workspace_id,
                request_id,
                method,
                result,
            } => {
                if !self.workspaces.iter().any(|w| w.id == workspace_id) {
                    self.pending_rpc_meta.remove(&request_id);
                    return false;
                }
                if matches!(
                    method.as_str(),
                    conversation_import::LIST_SOURCES
                        | conversation_import::PREVIEW
                        | conversation_import::IMPORT
                ) && !self
                    .pending_rpc_meta
                    .get(&request_id)
                    .is_some_and(|meta| meta.workspace_id == workspace_id && meta.method == method)
                {
                    return false;
                }
                self.pending_rpc_meta.remove(&request_id);
                return self.apply_ws_response(&workspace_id, request_id, &method, result);
            }
            StoreEvent::WsServerResponseResult {
                workspace_id,
                request_id,
                ok,
                error,
            } => {
                let req_key = request_id_key(&request_id);
                let matching_thread_ids: Vec<String> = self
                    .thread_runtime_by_id
                    .keys()
                    .filter(|tid| {
                        self.workspace_for_thread_strict(tid) == Some(workspace_id.as_str())
                    })
                    .cloned()
                    .collect();
                let mut matched_any = false;
                for tid in matching_thread_ids {
                    let Some(rt) = self.thread_runtime_by_id.get_mut(&tid) else {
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
                    self.chat_ui.clear_ask_request_by_key(&req_key);
                }
            }
            StoreEvent::WsInvalidMessage {
                workspace_id,
                message,
            } => {
                if !self.workspaces.iter().any(|w| w.id == workspace_id) {
                    return false;
                }
                let rt = self
                    .workspace_runtime_by_id
                    .entry(workspace_id)
                    .or_default();
                rt.last_error = Some(message);
            }
            StoreEvent::DiagnosticsBundleUpdated(bundle) => {
                self.diagnostics_bundle = bundle;
            }
            StoreEvent::UpdaterChanged(updater) => {
                if self.updater == updater {
                    return false;
                }
                self.updater = updater;
            }
            StoreEvent::RemoteAccessChanged(remote) => {
                if self.remote_access == remote {
                    return false;
                }
                self.remote_access = remote;
            }
            StoreEvent::TelemetryStatusChanged(status) => {
                if self.telemetry_status.as_ref() == Some(&status) {
                    return false;
                }
                self.telemetry_status = Some(status);
            }
            StoreEvent::QuickChatShortcutStatus { error } => {
                self.quick_chat_shortcut_error = error;
            }
            StoreEvent::Toast {
                key,
                title,
                description,
                tone,
            } => {
                self.dispatch(Action::Shell(ShellAction::PushToast {
                    key,
                    title,
                    description,
                    tone,
                }));
            }
            StoreEvent::MenuInvoked(command_id) => match command_id.as_str() {
                "settings" => self.dispatch(Action::Navigate(NavAction::OpenSettings(None))),
                "open_skills" => self.dispatch(Action::Navigate(NavAction::OpenSettingsIntent {
                    page: SettingsPageId::ToolAccess,
                    tab: Some("skills".to_string()),
                    section: None,
                    new_provider: false,
                })),
                "open_updates" => self.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
                    SettingsPageId::Updates,
                )))),
                "new_chat" => {
                    let ws = self.active_workspace_id.clone();
                    self.dispatch(Action::Navigate(NavAction::OpenNewChat {
                        workspace_id: ws,
                    }));
                }
                "toggle_sidebar" => self.dispatch(Action::Shell(ShellAction::ToggleSidebar)),
                "open_workspaces_settings" => {
                    self.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
                        SettingsPageId::Defaults,
                    ))));
                }
                "command_palette" => {
                    self.dispatch(Action::Shell(ShellAction::ToggleCommandPalette));
                }
                "zoom_in" => {
                    self.dispatch(Action::Shell(ShellAction::ZoomIn));
                }
                "zoom_out" => {
                    self.dispatch(Action::Shell(ShellAction::ZoomOut));
                }
                "reset_zoom" => {
                    self.dispatch(Action::Shell(ShellAction::ResetZoom));
                }
                "open_quick_chat" | "file.open_quick_chat" => {
                    self.dispatch(Action::Shell(ShellAction::OpenQuickChatWindow));
                }
                "open_utility" => {
                    self.dispatch(Action::Shell(ShellAction::OpenUtilityWindow));
                }
                "tray_click" | "toggle_utility" => {
                    self.dispatch(Action::Shell(ShellAction::ToggleUtilityWindow));
                }
                _ => {
                    self.dispatch_unhandled_menu_event(&command_id);
                }
            },
            StoreEvent::QuickChatToggled => {
                self.dispatch(Action::Shell(ShellAction::ToggleQuickChatWindow));
            }
            StoreEvent::DeepLink(url) => {
                let trimmed = url.trim();
                if let Some(rest) = trimmed.strip_prefix("cowork://") {
                    let path_only = rest.split(['?', '#']).next().unwrap_or("");
                    let mut parts = path_only.split('/').filter(|s| !s.is_empty());
                    match parts.next() {
                        Some("settings") => {
                            let page = parts.next().map(SettingsPageId::from_route_segment);
                            self.dispatch(Action::Navigate(NavAction::OpenSettings(page)));
                        }
                        Some("tasks") => {
                            if self.feature_flags.get("tasks").copied().unwrap_or(false) {
                                if let Some(task_id) = parts.next() {
                                    self.dispatch(Action::Navigate(NavAction::OpenTask(
                                        task_id.to_string(),
                                    )));
                                } else {
                                    self.dispatch(Action::Navigate(NavAction::OpenView(
                                        ViewId::Task,
                                    )));
                                }
                            }
                        }
                        Some("chat") | Some("new") => {
                            self.dispatch(Action::Navigate(NavAction::OpenNewChat {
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
                let norm_old = self.normalize_explorer_path(&workspace_id, &old_path);
                let norm_new = self.normalize_explorer_path(&workspace_id, &new_path);
                let new_name = Path::new(&new_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&new_path)
                    .to_string();
                for ((ws_id, _), entries) in &mut self.explorer_entries_by_workspace {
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
                self.sync_active_explorer_dir();
                let mut renamed_preview = false;
                if let Some(ref mut preview) = self.active_file_preview
                    && preview.workspace_id == workspace_id
                    && (preview.path == old_path || preview.path == norm_old)
                {
                    preview.path = new_path.clone();
                    preview.title = new_name;
                    renamed_preview = true;
                }
                if renamed_preview {
                    self.sync_preview_ui();
                }
                let renamed_canvas_path = self.canvas_document.as_ref().and_then(|doc| {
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
                    self.reopen_canvas_document_after_rename(next_path);
                }
            }
            StoreEvent::WorkspaceEntryRenameFailed { error, .. } => {
                self.dispatch(Action::Shell(ShellAction::PushToast {
                    key: "explorer-rename-failed".to_string(),
                    title: "Could not rename item".to_string(),
                    description: Some(error),
                    tone: NotificationTone::Error,
                }));
            }
            StoreEvent::LaunchableFileConfirmRequired { path, file_name } => {
                let target = self.last_launchable_window;
                let tag = self.next_tag("launchable");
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
                if target == self.window_mode {
                    self.pending_launchable_open_path = Some(path);
                    self.pending_confirm_dialog = Some(req);
                } else {
                    self.pending_launchable_paths_by_window.insert(target, path);
                    self.set_confirm_dialog_for_window(target, req);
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
                self.set_confirm_dialog_for_window(target, req);
            }
            StoreEvent::LocalTranscriptLoaded {
                request_id,
                thread_id,
                result,
            } => {
                if self
                    .pending_local_transcript_request_by_thread
                    .get(&thread_id)
                    .is_none_or(|expected| expected.as_str() != request_id)
                {
                    return false;
                }
                self.pending_local_transcript_request_by_thread
                    .remove(&thread_id);
                let known_thread = self.threads.iter().any(|t| t.id == thread_id)
                    || self.archived_threads.iter().any(|t| t.id == thread_id)
                    || self
                        .agent_viewer
                        .as_ref()
                        .is_some_and(|v| v.agent_id == thread_id)
                    || self
                        .thread_runtime_by_id
                        .values()
                        .any(|rt| rt.agents.iter().any(|a| a.agent_id == thread_id))
                    || self.route().active_thread_id.as_deref() == Some(thread_id.as_str())
                    || self.persisted_active_thread_id.as_deref() == Some(thread_id.as_str());
                if !known_thread {
                    let cleared = self
                        .thread_runtime_by_id
                        .get_mut(&thread_id)
                        .is_some_and(|rt| std::mem::take(&mut rt.hydrating));
                    return cleared;
                }
                match result {
                    Ok(entries) => self.replay_local_transcript(&thread_id, entries),
                    Err(err) => {
                        let was_hydrated = self
                            .thread_runtime_by_id
                            .get(&thread_id)
                            .is_some_and(|rt| rt.hydrated);
                        let rt = self.thread_runtime_by_id.entry(thread_id).or_default();
                        rt.hydrating = false;
                        if !was_hydrated {
                            rt.last_error = Some(err);
                        }
                    }
                }
            }
            StoreEvent::ProductAnalyticsStateUpdated(val) => {
                if self.product_analytics == val {
                    return false;
                }
                self.product_analytics = val;
            }
        }
        true
    }
}
