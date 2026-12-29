use super::*;

impl AppState {
    pub fn route(&self) -> &NavigationSnapshot {
        self.nav.current()
    }

    pub fn effective_dark(&self, system_dark: bool) -> bool {
        let os_dark = self.system_dark_override.unwrap_or(system_dark);
        self.desktop_settings.theme.is_dark(os_dark)
    }

    /// True when either Desktop Settings or the live OS accessibility setting enables Reduce Motion.
    pub fn effective_reduce_motion(&self) -> bool {
        self.desktop_settings.reduce_motion || self.shell_ui.os_accessibility.reduced_motion.get()
    }

    /// True when either Desktop Settings or the live OS accessibility setting enables Reduced Transparency.
    pub fn effective_reduced_transparency(&self) -> bool {
        self.desktop_settings.reduced_transparency
            || self.shell_ui.os_accessibility.reduced_transparency.get()
    }

    /// True when either Desktop Settings or the live OS accessibility setting enables Increased Contrast.
    pub fn effective_high_contrast(&self) -> bool {
        self.desktop_settings.high_contrast || self.shell_ui.os_accessibility.high_contrast.get()
    }

    /// Active physics-based motion token set resolved from user style and effective Reduce Motion.
    pub fn motion_tokens(&self) -> crate::motion::MotionTokens {
        crate::motion::MotionTokens::resolve(
            self.desktop_settings.motion_style,
            self.effective_reduce_motion(),
        )
    }

    /// Arms a critically damped premultiplied-OKLab color crossfade for the next visual commit
    /// when changing themes/palettes at runtime (skipped on boot and under Reduce Motion).
    pub(crate) fn arm_theme_color_motion(&mut self) {
        if (self.visual_bootstrapped || self.shell_ui.os_accessibility.has_presented())
            && !self.effective_reduce_motion()
        {
            let spring = self.motion_tokens().effects.theme_blend;
            if spring != rune::Spring::NONE {
                self.pending_color_motion = Some(spring);
            }
        }
    }

    pub fn active_workspace(&self) -> Option<&WorkspaceRecord> {
        let id = self.active_workspace_id.as_deref()?;
        self.workspaces.iter().find(|w| w.id == id)
    }

    /// Returns cached explorer entries for `workspace_id` and directory `dir`,
    /// normalizing both relative paths (`"./src"`, `""`, `"."`) and canonical/raw root prefixes.
    pub fn explorer_entries(&self, workspace_id: &str, dir: &str) -> Option<&[WorkspaceFileEntry]> {
        let norm = self.normalize_explorer_path(workspace_id, dir);
        self.explorer_entries_by_workspace
            .get(&(workspace_id.to_string(), norm))
            .map(Vec::as_slice)
    }

    fn clean_explorer_slashes(s: &str) -> String {
        let replaced = s.trim().replace('\\', "/");
        if replaced.len() > 1 {
            replaced.trim_end_matches('/').to_string()
        } else {
            replaced
        }
    }

    pub(super) fn bump_threads_rev(&mut self) {
        self.threads_rev = self.threads_rev.wrapping_add(1);
    }

    /// Clears every stored selection that names `provider` after it was disconnected: composer
    /// drafts, workspace defaults (typed fields and the `defaults` mirror), unsent thread stubs and
    /// the in-memory per-provider default model. Sent threads keep their model: they are history
    /// bound to the provider the user removed, and reopening one should say so rather than
    /// silently switch models. Returns whether anything changed.
    pub(super) fn purge_provider_references(&mut self, provider: &str) -> bool {
        purge_provider_references_impl(self, provider)
    }

    pub(super) fn bump_workspaces_rev(&mut self) {
        self.workspaces_rev = self.workspaces_rev.wrapping_add(1);
        self.refresh_workspace_canonical_roots();
    }

    pub(super) fn bump_explorer_rev(&mut self) {
        self.explorer_rev = self.explorer_rev.wrapping_add(1);
    }

    pub(super) fn bump_settings_rev(&mut self) {
        self.settings_rev = self.settings_rev.wrapping_add(1);
    }

    pub(super) fn bump_skills_rev(&mut self) {
        self.skills_rev = self.skills_rev.wrapping_add(1);
    }

    pub(super) fn bump_provider_catalog_rev(&mut self) {
        self.provider_catalog_rev = self.provider_catalog_rev.wrapping_add(1);
    }

    fn refresh_workspace_canonical_roots(&mut self) {
        refresh_workspace_canonical_roots_impl(self)
    }

    pub(super) fn sync_watched_explorer_scope(&mut self) {
        sync_watched_explorer_scope_impl(self)
    }

    pub(super) fn normalize_explorer_path(&self, workspace_id: &str, raw: &str) -> String {
        normalize_explorer_path_impl(self, workspace_id, raw)
    }

    pub fn resolve_workspace_fs_path(&self, workspace_id: &str, raw: &str) -> String {
        resolve_workspace_fs_path_impl(self, workspace_id, raw)
    }

    pub(super) fn resolve_active_workspace_fs_path(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() || Path::new(trimmed).is_absolute() {
            return raw.to_string();
        }
        if let Some(ws_id) = self.active_workspace_id.as_deref() {
            return self.resolve_workspace_fs_path(ws_id, raw);
        }
        raw.to_string()
    }

    pub(super) fn ensure_active_explorer_root_loaded(&mut self) {
        if self.explorer_entries_by_dir.contains_key(".") {
            return;
        }
        if let Some(ws_id) = self.active_workspace_id.clone()
            && self.workspace_path(&ws_id).is_some()
        {
            self.dispatch(Action::Native(NativeAction::ListWorkspaceFiles {
                workspace_id: ws_id,
                dir: ".".to_string(),
            }));
        }
    }

    pub(super) fn sync_active_explorer_dir(&mut self) {
        sync_active_explorer_dir_impl(self)
    }

    pub(super) fn resolve_workspace_defaults_source(&self) -> Option<&WorkspaceRecord> {
        resolve_workspace_defaults_source_impl(self)
    }

    pub(super) fn build_workspace_record_with_defaults(
        &self,
        id: String,
        name: String,
        path: String,
        now_ms: i64,
        one_off_chat: bool,
    ) -> WorkspaceRecord {
        build_workspace_record_with_defaults_impl(self, id, name, path, now_ms, one_off_chat)
    }

    pub(super) fn ensure_or_create_quick_chat_workspace(&mut self) -> String {
        ensure_or_create_quick_chat_workspace_impl(self)
    }

    /// Provider credentials are written through a workspace server, so a fresh install with
    /// no workspaces would leave every connect control disabled. Provision the quick-chat
    /// workspace (shown as "Chats") so keys and OAuth can be saved right away.
    pub(super) fn ensure_provider_management_workspace(&mut self) {
        if self.scene_mode || self.window_mode != WindowMode::Main {
            return;
        }
        if let Some(id) = self.resolve_management_workspace_id().map(str::to_owned) {
            self.ensure_workspace_server_started(&id);
        } else {
            self.ensure_or_create_quick_chat_workspace();
        }
    }

    pub(super) fn apply_session_config_event(&mut self, workspace_id: &str, evt: &Value) {
        self.apply_session_config_event_inner(workspace_id, evt, false, false);
    }

    pub(super) fn apply_session_config_event_inner(
        &mut self,
        workspace_id: &str,
        evt: &Value,
        respect_pending_defaults: bool,
        allow_flat_settings: bool,
    ) {
        apply_session_config_event_inner_impl(
            self,
            workspace_id,
            evt,
            respect_pending_defaults,
            allow_flat_settings,
        )
    }

    /// The composer's effort for a chat wins over the chat's own setting, so once the server
    /// reports a different effort for the chat (set from another client, say) the draft must
    /// follow it, or the picker shows one effort while turns run with another. A local pick the
    /// server has not acknowledged yet stays: its acknowledgement brings the newer value.
    fn sync_composer_draft_effort_with_server(&mut self, thread_id: &str, effort: &str) -> bool {
        sync_composer_draft_effort_with_server_impl(self, thread_id, effort)
    }

    /// Updates a thread's provider/model and clears any stale reasoning preference on the
    /// thread or its composer draft whenever the provider changes or the newly selected model
    /// does not advertise that reasoning effort.
    pub(super) fn apply_thread_model_update(
        &mut self,
        thread_id: &str,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> bool {
        apply_thread_model_update_impl(self, thread_id, provider, model)
    }

    pub(super) fn resolve_provider_oauth_method(&self, provider: &str) -> Option<String> {
        resolve_provider_oauth_method_impl(self, provider)
    }

    pub(super) fn resolve_provider_api_key_method(&self, provider: &str) -> Option<String> {
        let specs = self.provider_auth_method_specs.get(provider)?;
        specs
            .iter()
            .find(|m| m.method_type == "api" && m.fields.is_empty())
            .or_else(|| specs.iter().find(|m| m.method_type == "api"))
            .map(|m| m.id.clone())
    }

    pub(super) fn resolve_provider_config_method(&self, provider: &str) -> Result<String, String> {
        resolve_provider_config_method_impl(self, provider)
    }

    pub(super) fn send_interaction_server_response(
        &mut self,
        workspace_id: String,
        thread_id: &str,
        id: JsonRpcLiteId,
        result: Value,
    ) {
        send_interaction_server_response_impl(self, workspace_id, thread_id, id, result)
    }

    /// Returns workspaces ordered for display (non-archived, respecting `workspace_order`).
    pub fn resolve_workspace_display_targets(&self) -> Vec<&WorkspaceRecord> {
        resolve_workspace_display_targets_impl(self)
    }

    /// Resolves the workspace ID targeted by global/workspace management actions.
    pub fn resolve_management_workspace_id(&self) -> Option<&str> {
        if let Some(id) = self.active_workspace_id.as_deref()
            && self.workspaces.iter().any(|w| w.id == id && !w.archived)
        {
            return Some(id);
        }
        self.resolve_workspace_display_targets()
            .first()
            .map(|w| w.id.as_str())
    }

    pub fn active_thread(&self) -> Option<&ThreadRecord> {
        let id = self.nav.current().active_thread_id.as_deref()?;
        self.threads.iter().find(|t| t.id == id)
    }

    pub fn active_thread_runtime(&self) -> Option<&ThreadRuntime> {
        let id = self.nav.current().active_thread_id.as_deref()?;
        self.thread_runtime_by_id.get(id)
    }

    /// Seconds that live elapsed labels render with: the committed `live_clock_second` while a
    /// thread is busy, else `now_secs` (no live label is on screen then).
    pub fn live_clock_secs(&self) -> f64 {
        self.live_clock_second
            .map_or(self.now_secs, |second| second as f64)
    }

    /// Advances `live_clock_second` while any thread is busy so live elapsed labels tick once a
    /// second even when no stream event arrives (a long tool call). Returns whether the second
    /// changed (the caller commits) and the delay until the next second boundary (the caller
    /// wakes then).
    pub(crate) fn tick_live_clock(&mut self) -> (bool, Option<f64>) {
        let busy = self
            .thread_runtime_by_id
            .values()
            .any(|r| r.streaming || r.active_turn_id.is_some());
        if !busy {
            self.live_clock_second = None;
            return (false, None);
        }
        let second = self.now_secs.floor() as i64;
        let changed = self.live_clock_second.replace(second) != Some(second);
        let until_next = (second as f64 + 1.0 - self.now_secs).max(0.0);
        (changed, Some(until_next + 0.005))
    }

    pub fn landing_composer_key(&self) -> String {
        if self.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL) {
            return "new:oneOff".to_string();
        }
        match self.resolve_landing_target_workspace() {
            Some(ws) if ws.one_off_chat => "new:oneOff".to_string(),
            Some(ws) => format!("new:project:{}", ws.id),
            None => "new:oneOff".to_string(),
        }
    }

    pub(super) fn resolve_composer_draft_key(&self, key: &str) -> String {
        if key == "__new__" {
            return self.landing_composer_key();
        }
        // A provisional draft thread's composer moves to the server thread id once
        // `thread/start` answers; work started under the old key (an attachment read, an open
        // file picker) follows it there.
        self.resolve_rekeyed_thread_id(key)
            .unwrap_or_else(|| key.to_string())
    }

    /// Settles one in-flight attachment read or stage for the composer `key` and returns that
    /// composer's current key. `None` when the composer was discarded meanwhile (its in-flight
    /// count went with it), so the completion must not recreate it.
    pub(super) fn settle_composer_attachment_completion(&mut self, key: &str) -> Option<String> {
        let key = self.resolve_composer_draft_key(key);
        let count = self.pending_upload_stages_by_key.get_mut(&key)?;
        *count = count.saturating_sub(1);
        if *count == 0 {
            self.pending_upload_stages_by_key.remove(&key);
        }
        Some(key)
    }

    pub(super) fn is_new_chat_composer_key(key: &str) -> bool {
        key == "__new__" || key == "new:oneOff" || key.starts_with("new:project:")
    }

    pub fn composer_key(&self) -> String {
        self.composer_key_cow().into_owned()
    }

    /// Zero-allocation composer key accessor for hot view/reducer paths.
    pub(crate) fn composer_key_cow(&self) -> Cow<'_, str> {
        if let Some(id) = self.nav.current().active_thread_id.as_deref() {
            return Cow::Borrowed(id);
        }
        if self.landing_workspace_id.as_deref() == Some(ONE_OFF_LANDING_SENTINEL) {
            return Cow::Borrowed("new:oneOff");
        }
        match self.resolve_landing_target_workspace() {
            Some(ws) if ws.one_off_chat => Cow::Borrowed("new:oneOff"),
            Some(ws) => Cow::Owned(format!("new:project:{}", ws.id)),
            None => Cow::Borrowed("new:oneOff"),
        }
    }

    /// Emits a `NativeCommand` to the attached native worker (or test buffer).
    pub fn send_native(&mut self, cmd: NativeCommand) {
        // New workspaces and restored sessions also start servers directly. Track them before
        // ServerStarting arrives so opening Models cannot race a second start.
        if let NativeCommand::StartWorkspaceServer { workspace_id, .. } = &cmd {
            self.pending_workspace_server_starts
                .insert(workspace_id.clone());
            // Requests made while the server starts wait for its connection instead of failing.
            self.send_ws(WsCommand::AwaitWorkspace {
                workspace_id: workspace_id.clone(),
            });
        }
        if let Some(ref tx) = self.services.native_tx {
            let _ = tx.send(cmd);
        } else {
            self.services.emitted_native_commands.push(cmd);
        }
    }

    /// Emits a `WindowCommand` to `WINDOW_HUB` on the Rune UI thread (or test buffer).
    pub fn send_window(&mut self, cmd: WindowCommand) {
        send_window_impl(self, cmd)
    }

    pub fn is_canvas_enabled(&self) -> bool {
        self.feature_flags.get("canvas").copied().unwrap_or(false)
    }

    /// Mirrors Electron `isCanvasSupportedFile` minus spreadsheets/OOXML decks handled natively.
    /// Returns true when `feature_flags["canvas"]` is enabled AND `path` is a Canvas-editable
    /// markdown/text/code document (keeping spreadsheets/OOXML decks/PDF/images on native preview).
    pub fn should_open_in_canvas(&self, path: &str) -> bool {
        self.is_canvas_enabled() && crate::views::chat::is_canvas_document_path(path)
    }

    pub fn is_workspace_ws_connected(&self, workspace_id: &str) -> bool {
        self.workspace_socket_by_id
            .get(workspace_id)
            .is_some_and(WsConnectionState::is_connected)
    }

    pub fn workflow_runs_for_thread(&self, thread_id: &str) -> Vec<WorkflowRunView> {
        workflow_runs_for_thread_impl(self, thread_id)
    }

    pub fn workflow_runs_for_task(&self, task: &TaskRecordView) -> Vec<WorkflowRunView> {
        workflow_runs_for_task_impl(self, task)
    }

    pub fn workflow_runs_for_workspace(&self, workspace_id: &str) -> Vec<WorkflowRunView> {
        workflow_runs_for_workspace_impl(self, workspace_id)
    }

    pub fn workflow_runs_for_active_context(&self) -> Vec<WorkflowRunView> {
        if self.route().view == ViewId::Task {
            return self
                .active_task
                .as_ref()
                .map(|task| self.workflow_runs_for_task(task))
                .unwrap_or_default();
        }
        if let Some(tid) = self.nav.current().active_thread_id.as_deref() {
            return self.workflow_runs_for_thread(tid);
        }
        Vec::new()
    }

    /// Window-scoped dirty/busy work check for close guards.
    ///
    /// Hide-only secondary windows (`quick-chat`, `utility`) check only work belonging to that
    /// window surface so active turns or dirty Canvas docs in Main do not block hiding Utility.
    pub fn has_unsaved_or_busy_work_for(&self, window_key: &str, will_quit: bool) -> bool {
        if will_quit || window_key == "main" {
            return self.has_unsaved_or_busy_work();
        }
        match window_key {
            WINDOW_QUICK_CHAT => !self.composer_edit.text.trim().is_empty(),
            _ => false,
        }
    }

    /// Routes a confirmation dialog to a specific OS window mode (immediate if active, else queued).
    pub fn set_confirm_dialog_for_window(
        &mut self,
        target: WindowMode,
        dialog: ConfirmDialogRequest,
    ) {
        set_confirm_dialog_for_window_impl(self, target, dialog)
    }

    /// Pulls any queued confirmation dialog/launchable path targeted at the active window mode.
    pub fn sync_pending_confirm_dialog_for_window(&mut self) -> bool {
        sync_pending_confirm_dialog_for_window_impl(self)
    }

    /// True when closing the window risks losing unsent drafts, active turns, approvals, or dirty Canvas edits.
    pub fn has_unsaved_or_busy_work(&self) -> bool {
        has_unsaved_or_busy_work_impl(self)
    }

    pub(crate) fn has_unsaved_canvas_edits(&self) -> bool {
        if let Some(doc) = self.canvas_document.as_ref() {
            let matches_session = self.chat_ui.canvas.synced_doc_identity.as_deref()
                == Some(&format!(
                    "session\0{}\0{}",
                    doc.workspace_id, doc.document_id
                ));
            return doc.dirty()
                || matches!(doc.status, CanvasDocumentStatus::Saving)
                || (matches_session && self.chat_ui.canvas.source_edit.text != doc.draft_content);
        }
        self.chat_ui.canvas.is_dirty()
    }

    fn clamp_ui_scale(scale: f32) -> f32 {
        ((scale * 10.0).round() / 10.0).clamp(MIN_UI_SCALE, MAX_UI_SCALE)
    }

    pub fn zoom_in(&mut self) {
        self.ui_scale = Self::clamp_ui_scale(self.ui_scale + UI_SCALE_STEP);
    }

    pub fn zoom_out(&mut self) {
        self.ui_scale = Self::clamp_ui_scale(self.ui_scale - UI_SCALE_STEP);
    }

    pub fn reset_zoom(&mut self) {
        self.ui_scale = DEFAULT_UI_SCALE;
    }

    pub fn effective_desktop_platform(&self) -> DesktopPlatformOverride {
        self.menu_platform_override
            .unwrap_or_else(DesktopPlatformOverride::current)
    }

    /// Queues a menu command ID to run on the next `poll_app` tick (once modal focus returns).
    pub fn queue_menu_command(&mut self, tx: &mut rune::Tx, command_id: impl Into<String>) {
        self.pending_menu_command = Some(command_id.into());
        tx.wake_after(std::time::Duration::ZERO);
    }

    fn dispatch_menu_window_or_tx(&mut self, tx: Option<&mut rune::Tx>, command_id: &str) -> bool {
        dispatch_menu_window_or_tx_impl(self, tx, command_id)
    }

    /// Executes an application or in-window menu command with access to Rune's `&mut Tx`.
    pub fn dispatch_menu_command_with_tx(&mut self, tx: &mut rune::Tx, command_id: &str) -> bool {
        dispatch_menu_command_with_tx_impl(self, tx, command_id)
    }

    pub(super) fn dispatch_unhandled_menu_event(&mut self, command_id: &str) {
        dispatch_unhandled_menu_event_impl(self, command_id)
    }

    /// Wall-clock Unix epoch milliseconds (`now_secs` when initialized, else system clock).
    pub fn wall_clock_ms(&self) -> i64 {
        if self.now_secs > 0.0 {
            (self.now_secs * 1000.0).round() as i64
        } else {
            (wall_clock_epoch_secs() * 1000.0).round() as i64
        }
    }

    /// Wall-clock Unix epoch seconds (`now_secs` when initialized, else system clock).
    pub fn wall_clock_secs(&self) -> u64 {
        if self.now_secs > 0.0 {
            self.now_secs as u64
        } else {
            wall_clock_epoch_secs() as u64
        }
    }
}

// Free-function bodies for non-trivial `AppState` methods above so `rustc` places them
// in this module's CGU instead of collapsing every inherent method into `state::types`.

fn purge_provider_references_impl(state: &mut AppState, provider: &str) -> bool {
    let provider = provider.trim();
    if provider.is_empty() {
        return false;
    }
    let ref_prefix = format!("{provider}:");
    let names_provider = |value: &str| {
        let value = value.trim();
        value == provider || value.starts_with(ref_prefix.as_str())
    };
    let mut changed = false;

    for draft in state.composer_drafts.values_mut() {
        if draft.provider.as_deref().is_some_and(names_provider) {
            draft.provider = None;
            draft.model = None;
            changed = true;
        }
    }

    for ws in state.workspaces.iter_mut() {
        changed |= purge_workspace_provider_refs(ws, provider, &ref_prefix);
    }

    for thread in state.threads.iter_mut() {
        if thread.draft && thread.provider.as_deref().is_some_and(names_provider) {
            thread.provider = None;
            thread.model = None;
            changed = true;
        }
    }

    if state.default_model_by_provider.remove(provider).is_some() {
        changed = true;
    }
    changed
}

fn refresh_workspace_canonical_roots_impl(state: &mut AppState) {
    let active_ids: HashSet<&str> = state.workspaces.iter().map(|w| w.id.as_str()).collect();
    state
        .workspace_canonical_root_by_id
        .retain(|id, _| active_ids.contains(id.as_str()));
    for ws in &state.workspaces {
        let needs_update = state
            .workspace_canonical_root_by_id
            .get(&ws.id)
            .is_none_or(|(raw, _)| raw != &ws.path);
        if needs_update {
            let canon_clean = std::fs::canonicalize(&ws.path)
                .ok()
                .map(|canon| {
                    let lossy = canon.to_string_lossy();
                    let no_unc = lossy.strip_prefix(r"\\?\").unwrap_or(&lossy);
                    AppState::clean_explorer_slashes(no_unc)
                })
                .unwrap_or_else(|| AppState::clean_explorer_slashes(&ws.path));
            state
                .workspace_canonical_root_by_id
                .insert(ws.id.clone(), (ws.path.clone(), canon_clean));
        }
    }
}

fn sync_watched_explorer_scope_impl(state: &mut AppState) {
    if state.services.native_tx.is_none() {
        return;
    }
    let Some(ws_id) = state.active_workspace_id.clone() else {
        return;
    };
    let visible = state.context_sidebar.is_open() || state.shell_ui.right_overlay_open;
    let prefix = format!("{ws_id}::");
    let expanded_dirs: Vec<String> = state
        .explorer_expanded_dirs
        .iter()
        .filter_map(|key| key.strip_prefix(&prefix))
        .map(|dir| state.normalize_explorer_path(&ws_id, dir))
        .collect();
    state.send_native(NativeCommand::SetWatchedExplorerScope {
        workspace_id: ws_id,
        visible,
        expanded_dirs,
    });
}

fn normalize_explorer_path_impl(state: &AppState, workspace_id: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == "./" {
        return ".".to_string();
    }
    // Fast path for already-normalized relative paths (avoids slash-replace & root lookups).
    let looks_absolute = trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.as_bytes().get(1) == Some(&b':');
    if !looks_absolute
        && !trimmed.contains('\\')
        && !trimmed.starts_with("./")
        && !trimmed.ends_with('/')
    {
        return trimmed.to_string();
    }

    let clean = AppState::clean_explorer_slashes(trimmed);
    if clean.is_empty() || clean == "." || clean == "./" {
        return ".".to_string();
    }

    let mut stripped: &str = &clean;
    let mut owned_relative: Option<String> = None;
    if let Some(root) = state.workspace_path(workspace_id) {
        let raw_clean = AppState::clean_explorer_slashes(&root);
        let cached_canon = state
            .workspace_canonical_root_by_id
            .get(workspace_id)
            .filter(|(cached_raw, _)| cached_raw == &root)
            .map(|(_, canon)| canon.as_str());
        let fallback_canon;
        let canon_str = if let Some(c) = cached_canon {
            Some(c)
        } else {
            fallback_canon = std::fs::canonicalize(&root).ok().map(|canon| {
                let lossy = canon.to_string_lossy();
                let no_unc = lossy.strip_prefix(r"\\?\").unwrap_or(&lossy);
                AppState::clean_explorer_slashes(no_unc)
            });
            fallback_canon.as_deref()
        };
        let candidates = [Some(raw_clean.as_str()), canon_str];
        for prefix in candidates.into_iter().flatten() {
            if clean == prefix {
                return ".".to_string();
            }
            if prefix == "/" {
                if let Some(rest) = clean.strip_prefix('/') {
                    owned_relative = Some(rest.to_string());
                    break;
                }
            } else if clean.starts_with(prefix) && clean.as_bytes().get(prefix.len()) == Some(&b'/')
            {
                owned_relative = Some(clean[prefix.len() + 1..].to_string());
                break;
            }
        }
    }
    if let Some(ref rel) = owned_relative {
        stripped = rel.as_str();
    }
    while let Some(rest) = stripped.strip_prefix("./") {
        stripped = rest;
    }
    let stripped = if stripped.len() > 1 {
        stripped.trim_end_matches('/')
    } else {
        stripped
    };
    if stripped.is_empty() || stripped == "." {
        ".".to_string()
    } else {
        stripped.to_string()
    }
}

fn resolve_workspace_fs_path_impl(state: &AppState, workspace_id: &str, raw: &str) -> String {
    let Some(root) = state.workspace_path(workspace_id) else {
        return raw.to_string();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || matches!(trimmed, "." | "./") {
        return root;
    }
    let mut rel = trimmed;
    while let Some(rest) = rel.strip_prefix("./") {
        rel = rest;
    }
    if rel.is_empty() || rel == "." {
        return root;
    }
    if Path::new(rel).is_absolute() {
        raw.to_string()
    } else {
        Path::new(&root).join(rel).to_string_lossy().into_owned()
    }
}

fn sync_active_explorer_dir_impl(state: &mut AppState) {
    state.explorer_entries_by_dir.clear();
    state.bump_explorer_rev();
    let Some(active_ws) = state.active_workspace_id.as_deref() else {
        return;
    };
    for ((ws_id, dir), entries) in &state.explorer_entries_by_workspace {
        if ws_id == active_ws {
            state
                .explorer_entries_by_dir
                .insert(dir.clone(), entries.clone());
        }
    }
    state.sync_watched_explorer_scope();
    if !state.scene_mode {
        state.ensure_active_explorer_root_loaded();
    }
}

fn resolve_workspace_defaults_source_impl(state: &AppState) -> Option<&WorkspaceRecord> {
    let selected = state
        .active_workspace_id
        .as_deref()
        .and_then(|id| state.workspaces.iter().find(|w| w.id == id && !w.archived));

    if state.desktop_settings.per_workspace_settings
        && let Some(ws) = selected
    {
        return Some(ws);
    }

    if let Some(ws) = selected.filter(|w| !w.one_off_chat) {
        return Some(ws);
    }

    state
        .workspaces
        .iter()
        .find(|w| !w.archived && !w.one_off_chat)
        .or(selected)
        .or_else(|| state.workspaces.iter().find(|w| !w.archived))
        .or_else(|| state.workspaces.first())
}

fn build_workspace_record_with_defaults_impl(
    state: &AppState,
    id: String,
    name: String,
    path: String,
    now_ms: i64,
    one_off_chat: bool,
) -> WorkspaceRecord {
    let mut ws = WorkspaceRecord::new(id, name, path, now_ms);
    ws.one_off_chat = one_off_chat;
    let Some(source) = state.resolve_workspace_defaults_source() else {
        return ws;
    };
    ws.yolo = source.yolo;
    ws.default_provider = source.default_provider.clone();
    ws.default_model = source.default_model.clone();
    ws.default_preferred_child_model = source.default_preferred_child_model.clone();
    ws.default_child_model_routing_mode = source.default_child_model_routing_mode.clone();
    ws.default_preferred_child_model_ref = source.default_preferred_child_model_ref.clone();
    ws.default_allowed_child_model_refs = source.default_allowed_child_model_refs.clone();
    ws.default_enable_mcp = source.default_enable_mcp;
    ws.default_backups_enabled = source.default_backups_enabled;
    ws.provider_options = source.provider_options.clone();
    ws.user_name = source.user_name.clone();
    ws.user_profile = source.user_profile.clone();
    ws.defaults = source.defaults.clone();
    ws
}

fn ensure_or_create_quick_chat_workspace_impl(state: &mut AppState) -> String {
    if let Some(existing) = state
        .workspaces
        .iter()
        .find(|w| w.one_off_chat && !w.archived)
        .map(|w| w.id.clone())
    {
        return existing;
    }
    let env = cowork_config::env_map_from_process();
    let home = cowork_config::resolve_home_dir(&env, cowork_config::host_platform());
    let chats_root = cowork_config::get_one_off_chats_root(&home);
    let id = format!("oneoff-{}", uuid::Uuid::new_v4());
    let path = chats_root.join(&id).to_string_lossy().into_owned();
    let now = state.wall_clock_ms();
    let had_defaults_source = state.resolve_workspace_defaults_source().is_some();
    let ws = state.build_workspace_record_with_defaults(
        id.clone(),
        "Quick chat".to_string(),
        path.clone(),
        now,
        true,
    );
    let yolo = ws.yolo;
    let inherited_defaults = had_defaults_source
        .then(|| build_inherited_defaults_apply_params(&ws))
        .flatten();
    state.workspaces.push(ws);
    state.workspace_order.push(id.clone());
    state.bump_workspaces_rev();
    if let Some(params) = inherited_defaults {
        state.enqueue_pending_workspace_defaults(&id, params);
    }
    state.persist_state();
    state.send_native(NativeCommand::StartWorkspaceServer {
        workspace_id: id.clone(),
        path,
        yolo,
    });
    id
}

fn apply_session_config_event_inner_impl(
    state: &mut AppState,
    workspace_id: &str,
    evt: &Value,
    respect_pending_defaults: bool,
    allow_flat_settings: bool,
) {
    let (cfg_owned, is_flat_patch) = if let Some(cfg) = evt.get("config") {
        (cfg.clone(), false)
    } else if allow_flat_settings {
        let Some(obj) = evt.as_object() else {
            return;
        };
        let mut flat = Map::new();
        for (k, v) in obj {
            if matches!(k.as_str(), "type" | "sessionId" | "threadId" | "ts") {
                continue;
            }
            flat.insert(k.clone(), v.clone());
        }
        if flat.is_empty() {
            return;
        }
        (Value::Object(flat), true)
    } else {
        return;
    };
    let cfg = &cfg_owned;
    let rt = state
        .workspace_runtime_by_id
        .entry(workspace_id.to_string())
        .or_default();
    if is_flat_patch {
        if let Some(patch_obj) = cfg.as_object() {
            let target = rt
                .control_session_config
                .get_or_insert_with(|| Value::Object(Map::new()));
            if let Some(existing) = target.as_object_mut() {
                for (k, v) in patch_obj {
                    existing.insert(k.clone(), v.clone());
                }
            } else {
                *target = cfg.clone();
            }
        }
    } else {
        rt.control_session_config = Some(cfg.clone());
    }
    let has_pending_defaults = respect_pending_defaults
        && state
            .pending_defaults_apply_by_workspace
            .contains_key(workspace_id);
    if !has_pending_defaults
        && let Some(obj) = cfg.as_object()
        && let Some(ws) = state.workspaces.iter_mut().find(|w| w.id == workspace_id)
    {
        apply_defaults_obj_to_workspace(ws, obj, true);
        state.bump_workspaces_rev();
    }
    if let Some(tid) = evt
        .get("sessionId")
        .or_else(|| evt.get("threadId"))
        .and_then(Value::as_str)
    {
        let provider = cfg.get("provider").and_then(Value::as_str);
        let model = cfg.get("model").and_then(Value::as_str);
        state.apply_thread_model_update(tid, provider, model);
        let effective_provider = provider.map(str::to_string).or_else(|| {
            state
                .threads
                .iter()
                .find(|t| t.id == tid)
                .and_then(|t| t.provider.clone())
        });
        if let Some(effort) =
            extract_reasoning_effort_from_config(cfg, effective_provider.as_deref())
        {
            if let Some(t) = state.threads.iter_mut().find(|t| t.id == tid)
                && t.reasoning_effort.as_deref() != Some(effort.as_str())
            {
                t.reasoning_effort = Some(effort.clone());
                state.bump_threads_rev();
            }
            if state.sync_composer_draft_effort_with_server(tid, &effort) && !state.scene_mode {
                state.persist_state();
            }
        }
    }
    state.refresh_creation_preflight();
}

fn sync_composer_draft_effort_with_server_impl(
    state: &mut AppState,
    thread_id: &str,
    effort: &str,
) -> bool {
    let local_pick_in_flight = state
        .pending_reasoning_effort_config_by_rpc_id
        .values()
        .any(|(pending_thread_id, _, _)| pending_thread_id == thread_id);
    if local_pick_in_flight {
        return false;
    }
    let server_effort = crate::views::chat::model::parse_reasoning_effort(Some(effort));
    match state.composer_drafts.get_mut(thread_id) {
        Some(draft)
            if draft.reasoning_effort.is_some() && draft.reasoning_effort != server_effort =>
        {
            draft.reasoning_effort = server_effort;
            true
        }
        _ => false,
    }
}

fn apply_thread_model_update_impl(
    state: &mut AppState,
    thread_id: &str,
    provider: Option<&str>,
    model: Option<&str>,
) -> bool {
    let mut changed = false;
    let mut model_changed = false;
    let mut prev_provider: Option<String> = None;
    let mut next_provider: Option<String> = None;
    let mut next_model: Option<String> = None;

    if let Some(t) = state.threads.iter_mut().find(|t| t.id == thread_id) {
        prev_provider = t.provider.clone();
        let prev_model = t.model.clone();
        if let Some(p) = provider {
            t.provider = Some(p.to_string());
        }
        if let Some(m) = model {
            t.model = Some(m.to_string());
        }
        model_changed = t.provider != prev_provider || t.model != prev_model;
        next_provider = t.provider.clone();
        next_model = t.model.clone();
        if model_changed {
            let provider_changed = prev_provider.as_deref().is_some_and(|prev| {
                next_provider
                    .as_deref()
                    .is_none_or(|next| !prev.eq_ignore_ascii_case(next))
            });
            if let Some(ref eff) = t.reasoning_effort {
                let keep = !provider_changed
                    && matches!(
                        (next_provider.as_deref(), next_model.as_deref()),
                        (Some(p), Some(m))
                            if model_supports_reasoning_effort(&state.provider_catalog, p, m, eff)
                    );
                if !keep {
                    t.reasoning_effort = None;
                }
            }
        }
        changed = !t.draft;
    }

    if model_changed {
        let provider_changed = prev_provider.as_deref().is_some_and(|prev| {
            next_provider
                .as_deref()
                .is_none_or(|next| !prev.eq_ignore_ascii_case(next))
        });
        if let Some(draft) = state.composer_drafts.get_mut(thread_id)
            && let Some(eff) = draft.reasoning_effort
        {
            let keep = !provider_changed
                && matches!(
                    (next_provider.as_deref(), next_model.as_deref()),
                    (Some(p), Some(m))
                        if model_supports_reasoning_effort(
                            &state.provider_catalog,
                            p,
                            m,
                            eff.as_str(),
                        )
                );
            if !keep {
                draft.reasoning_effort = None;
            }
        }
    }
    if model_changed {
        state.bump_threads_rev();
    }

    changed
}

fn resolve_provider_oauth_method_impl(state: &AppState, provider: &str) -> Option<String> {
    if let Some(specs) = state.provider_auth_method_specs.get(provider)
        && specs.iter().any(|m| !m.method_type.is_empty())
    {
        return specs
            .iter()
            .find(|m| m.method_type == "oauth")
            .map(|m| m.id.clone());
    }
    cowork_config::ProviderName::parse(provider)?
        .spec()
        .auth_methods
        .iter()
        .find(|m| m.method_type == "oauth")
        .map(|m| m.id.clone())
}

fn resolve_provider_config_method_impl(state: &AppState, provider: &str) -> Result<String, String> {
    if let Some(specs) = state.provider_auth_method_specs.get(provider)
        && !specs.is_empty()
    {
        if let Some(m) = specs
            .iter()
            .find(|m| m.method_type == "api" && !m.fields.is_empty())
        {
            return Ok(m.id.clone());
        }
        return Err(format!(
            "Provider \"{provider}\" does not support structured configuration."
        ));
    }
    if let Some(ids) = state.provider_auth_methods.get(provider)
        && !ids.is_empty()
    {
        if let Some(id) = ids
            .iter()
            .find(|id| *id != "api_key" && !id.contains("oauth"))
        {
            return Ok(id.clone());
        }
        return Err(format!(
            "Provider \"{provider}\" does not support structured configuration."
        ));
    }
    Ok("config".to_string())
}

fn send_interaction_server_response_impl(
    state: &mut AppState,
    workspace_id: String,
    thread_id: &str,
    id: JsonRpcLiteId,
    result: Value,
) {
    let req_key = request_id_key(&id);
    let item_id = state.thread_runtime_by_id.get(thread_id).and_then(|rt| {
        rt.pending_interactions
            .iter()
            .find(|item| interaction_request_id(item) == &id)
            .map(|item| interaction_item_id(item).to_string())
    });
    if state.services.ws_tx.is_some()
        && !matches!(
            state.workspace_socket_by_id.get(&workspace_id),
            Some(WsConnectionState::Connected)
        )
    {
        let rt = state
            .thread_runtime_by_id
            .entry(thread_id.to_string())
            .or_default();
        rt.interaction_errors.insert(
            req_key,
            "The response could not be sent. Reconnect and retry.".to_string(),
        );
        return;
    }
    if let Some(rt) = state.thread_runtime_by_id.get_mut(thread_id) {
        rt.interaction_errors.remove(&req_key);
        if let Some(ref iid) = item_id {
            rt.interaction_errors.remove(iid);
        }
    }
    // Only a question that waited for the person is an approval. `cowork/view/show` isn't one.
    if let Some(item_id) = item_id.as_deref() {
        state.emit_client_transcript_approval_response(thread_id, &id, Some(item_id), &result);
    }
    state.send_ws(WsCommand::SendServerResponse {
        workspace_id,
        id,
        result,
    });
}

fn resolve_workspace_display_targets_impl(state: &AppState) -> Vec<&WorkspaceRecord> {
    let mut by_id: HashMap<&str, &WorkspaceRecord> = state
        .workspaces
        .iter()
        .filter(|w| !w.archived)
        .map(|w| (w.id.as_str(), w))
        .collect();
    let mut out = Vec::with_capacity(by_id.len());
    for id in &state.workspace_order {
        if let Some(ws) = by_id.remove(id.as_str()) {
            out.push(ws);
        }
    }
    for ws in &state.workspaces {
        if !ws.archived && by_id.remove(ws.id.as_str()).is_some() {
            out.push(ws);
        }
    }
    out
}

fn send_window_impl(state: &mut AppState, cmd: WindowCommand) {
    if let Some(ref tx) = state.services.window_tx {
        let _ = tx.send(cmd);
        if let Some(waker) = state
            .services
            .poll_waker
            .as_ref()
            .or(state.services.waker.as_ref())
        {
            (waker)();
        }
    } else {
        state.services.emitted_window_commands.push(cmd);
    }
}

fn workflow_runs_for_thread_impl(state: &AppState, thread_id: &str) -> Vec<WorkflowRunView> {
    let mut out: Vec<WorkflowRunView> = state
        .thread_runtime_by_id
        .get(thread_id)
        .map(|rt| rt.workflow_runs.clone())
        .unwrap_or_default();
    for run in &state.workflow_runs {
        if run.session_id.as_deref() == Some(thread_id)
            && !out.iter().any(|existing| existing.id == run.id)
        {
            out.push(run.clone());
        }
    }
    out
}

fn workflow_runs_for_task_impl(state: &AppState, task: &TaskRecordView) -> Vec<WorkflowRunView> {
    let mut out: Vec<WorkflowRunView> = task.runs.clone();
    let linked_sessions: HashSet<&str> =
        task.threads.iter().map(|t| t.session_id.as_str()).collect();
    for sid in &linked_sessions {
        for run in state.workflow_runs_for_thread(sid) {
            let ws_ok = run
                .workspace_id
                .as_deref()
                .is_none_or(|ws| ws == task.summary.workspace_id);
            if ws_ok && !out.iter().any(|existing| existing.id == run.id) {
                out.push(run);
            }
        }
    }
    out
}

fn workflow_runs_for_workspace_impl(state: &AppState, workspace_id: &str) -> Vec<WorkflowRunView> {
    let mut out: Vec<WorkflowRunView> = state
        .workflow_runs
        .iter()
        .filter(|r| r.workspace_id.as_deref() == Some(workspace_id))
        .cloned()
        .collect();
    for (tid, rt) in &state.thread_runtime_by_id {
        if state.workspace_for_thread(tid).as_deref() == Some(workspace_id) {
            for run in &rt.workflow_runs {
                if !out.iter().any(|existing| existing.id == run.id) {
                    out.push(run.clone());
                }
            }
        }
    }
    out
}

fn set_confirm_dialog_for_window_impl(
    state: &mut AppState,
    target: WindowMode,
    dialog: ConfirmDialogRequest,
) {
    if target == state.window_mode {
        state.pending_confirm_dialog = Some(dialog);
        return;
    }
    state
        .pending_confirm_dialogs_by_window
        .insert(target, dialog);
    state.shared_dirty = true;
    match target {
        WindowMode::Main => state.send_window(WindowCommand::FocusMain {
            open_new_chat_workspace: None,
            open_thread_id: None,
        }),
        WindowMode::QuickChat => state.send_window(WindowCommand::OpenQuickChat),
        WindowMode::Utility => state.send_window(WindowCommand::OpenUtility),
        WindowMode::Thread => {}
    }
}

fn sync_pending_confirm_dialog_for_window_impl(state: &mut AppState) -> bool {
    let Some(dialog) = state
        .pending_confirm_dialogs_by_window
        .remove(&state.window_mode)
    else {
        return false;
    };
    if dialog.id.starts_with("launchable-open:")
        && let Some(path) = state
            .pending_launchable_paths_by_window
            .remove(&state.window_mode)
    {
        state.pending_launchable_open_path = Some(path);
    }
    state.pending_confirm_dialog = Some(dialog);
    state.shared_dirty = true;
    true
}

fn has_unsaved_or_busy_work_impl(state: &AppState) -> bool {
    if !state.composer_edit.text.trim().is_empty() {
        return true;
    }
    if state
        .composer_drafts
        .values()
        .any(|d| !d.text.trim().is_empty() || !d.attachments.is_empty() || !d.references.is_empty())
    {
        return true;
    }
    if state.thread_runtime_by_id.values().any(|rt| {
        rt.streaming
            || rt.active_turn_id.is_some()
            || rt.pending_turn_count > 0
            || rt.composer_submission.is_some()
            || !rt.displaced_submissions.is_empty()
            || !rt.pending_interactions.is_empty()
    }) {
        return true;
    }
    if state
        .pending_thread_messages
        .values()
        .any(|queue| !queue.is_empty())
    {
        return true;
    }
    state.has_unsaved_canvas_edits()
        || state.office_has_edits()
        || state.sheet_has_edits()
        || state
            .preview_ui
            .pdf
            .docs
            .values()
            .any(|v| v.dirty() || v.saving)
}

fn dispatch_menu_window_or_tx_impl(
    state: &mut AppState,
    tx: Option<&mut rune::Tx>,
    command_id: &str,
) -> bool {
    match command_id {
        "app.quit" | "file.quit" | "quit" => {
            if state.window_mode != WindowMode::Main && state.services.window_tx.is_some() {
                state.send_window(WindowCommand::QuitApp);
            } else if let Some(tx) = tx {
                crate::native::request_app_quit(state, tx);
            } else {
                state.send_window(WindowCommand::QuitApp);
            }
            true
        }
        "file.close_window" | "window.close" | "close_window" => {
            if let Some(tx) = tx {
                tx.close_window();
            } else {
                state.send_window(WindowCommand::CloseMain);
            }
            true
        }
        "window.minimize" | "minimize" => {
            if let Some(tx) = tx {
                tx.minimize();
            } else {
                state.send_window(WindowCommand::MinimizeMain);
            }
            true
        }
        "window.zoom" | "window.maximize" | "zoom_window" | "maximize" => {
            if let Some(tx) = tx {
                tx.toggle_maximized();
            } else {
                state.send_window(WindowCommand::ToggleMaximizeMain);
            }
            true
        }
        "view.toggle_fullscreen" | "toggle_fullscreen" | "window.toggle_fullscreen" => {
            if let Some(tx) = tx {
                tx.toggle_full_screen();
            } else {
                state.send_window(WindowCommand::ToggleFullScreenMain);
            }
            true
        }
        "edit.undo" | "undo" => {
            let Some(tx) = tx else { return false };
            tx.send_key(rune::KeyEvent {
                key: rune::Key::Command('z'),
                mods: rune::Mods {
                    cmd: true,
                    ..Default::default()
                },
            });
            true
        }
        "edit.redo" | "redo" => {
            let Some(tx) = tx else { return false };
            tx.send_key(rune::KeyEvent {
                key: rune::Key::Command('z'),
                mods: rune::Mods {
                    cmd: true,
                    shift: true,
                    ..Default::default()
                },
            });
            true
        }
        "edit.cut" | "cut" => {
            let Some(tx) = tx else { return false };
            tx.send_key(rune::KeyEvent {
                key: rune::Key::Command('x'),
                mods: rune::Mods {
                    cmd: true,
                    ..Default::default()
                },
            });
            true
        }
        "edit.copy" | "copy" => {
            let Some(tx) = tx else { return false };
            tx.send_key(rune::KeyEvent {
                key: rune::Key::Command('c'),
                mods: rune::Mods {
                    cmd: true,
                    ..Default::default()
                },
            });
            true
        }
        "edit.paste" | "paste" => {
            let Some(tx) = tx else { return false };
            tx.request_paste();
            true
        }
        "edit.delete" | "delete" => {
            let Some(tx) = tx else { return false };
            tx.send_key(rune::KeyEvent {
                key: rune::Key::Delete,
                mods: rune::Mods::default(),
            });
            true
        }
        "edit.select_all" | "select_all" => {
            let Some(tx) = tx else { return false };
            tx.send_key(rune::KeyEvent {
                key: rune::Key::Command('a'),
                mods: rune::Mods {
                    cmd: true,
                    ..Default::default()
                },
            });
            true
        }
        "help.github" | "open_github" => {
            const URL: &str = "https://github.com/mweinbach/agent-coworker";
            if let Some(tx) = tx {
                if tx.open_url(URL).is_err() {
                    state.send_native(NativeCommand::OpenExternalUrl(URL.to_string()));
                }
            } else {
                state.send_native(NativeCommand::OpenExternalUrl(URL.to_string()));
            }
            true
        }
        "app.about" | "help.about" | "about" => {
            state.dispatch(Action::Shell(ShellAction::OpenAbout));
            true
        }
        "view.toggle_show_menu_bar" => {
            state.dispatch(Action::Shell(ShellAction::ToggleShowMenuBar));
            true
        }
        _ => false,
    }
}

fn dispatch_menu_command_with_tx_impl(
    state: &mut AppState,
    tx: &mut rune::Tx,
    command_id: &str,
) -> bool {
    if let Some(legacy_id) = match command_id {
        "file.new_chat" | "new_chat" => Some("new_chat"),
        "file.open_quick_chat" | "open_quick_chat" => Some("open_quick_chat"),
        "file.open_skills" | "open_skills" => Some("open_skills"),
        "file.open_command_palette" | "command_palette" => Some("command_palette"),
        "file.open_settings" | "app.settings" | "settings" => Some("settings"),
        "file.open_workspaces_settings" | "open_workspaces_settings" => {
            Some("open_workspaces_settings")
        }
        "view.toggle_sidebar" | "toggle_sidebar" => Some("toggle_sidebar"),
        "view.zoom_in" | "zoom_in" => Some("zoom_in"),
        "view.zoom_out" | "zoom_out" => Some("zoom_out"),
        "view.reset_zoom" | "reset_zoom" => Some("reset_zoom"),
        "help.updates" | "open_updates" => Some("open_updates"),
        "open_utility" => Some("open_utility"),
        "tray_click" | "toggle_utility" => Some("tray_click"),
        _ => None,
    } {
        state.apply_store_event(StoreEvent::MenuInvoked(legacy_id.to_string()));
        state.take_navigation_settle(tx);
        return true;
    }
    state.dispatch_menu_window_or_tx(Some(tx), command_id)
}

fn dispatch_unhandled_menu_event_impl(state: &mut AppState, command_id: &str) {
    let normalized = match command_id {
        "file.new_chat" => Some("new_chat"),
        "file.open_skills" => Some("open_skills"),
        "file.open_command_palette" => Some("command_palette"),
        "file.open_settings" | "app.settings" => Some("settings"),
        "file.open_workspaces_settings" => Some("open_workspaces_settings"),
        "view.toggle_sidebar" => Some("toggle_sidebar"),
        "view.zoom_in" => Some("zoom_in"),
        "view.zoom_out" => Some("zoom_out"),
        "view.reset_zoom" => Some("reset_zoom"),
        "help.updates" => Some("open_updates"),
        _ => None,
    };
    if let Some(legacy_id) = normalized {
        state.apply_store_event(StoreEvent::MenuInvoked(legacy_id.to_string()));
        return;
    }
    let _ = state.dispatch_menu_window_or_tx(None, command_id);
}
