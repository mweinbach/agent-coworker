use super::*;

impl AppState {
    /// Applies any pending navigation settle or OKLab theme color-motion to `tx` so view, thread,
    /// task, and settings page swaps land on the triggering frame and live theme changes glide
    /// smoothly along the critically damped Effects S-curve.
    pub fn take_navigation_settle(&mut self, tx: &mut rune::Tx) -> bool {
        if std::mem::take(&mut self.settle_after_navigation) {
            self.pending_color_motion = None;
            tx.settle();
            true
        } else if let Some(spring) = self.pending_color_motion.take() {
            tx.color_motion(spring);
            true
        } else {
            false
        }
    }

    /// Dispatches an action and immediately settles `tx` when it performed a pane-swapping navigation.
    pub fn dispatch_tx(&mut self, action: Action, tx: &mut rune::Tx) {
        self.dispatch(action);
        self.take_navigation_settle(tx);
    }

    /// Synchronous state transition entrypoint called by views, keyboard shortcuts, and tests.
    pub fn dispatch(&mut self, action: Action) {
        dispatch_impl(self, action)
    }

    pub(super) fn ensure_workspace_server_started(&mut self, workspace_id: &str) {
        ensure_workspace_server_started_impl(self, workspace_id)
    }

    fn reduce_nav(&mut self, action: NavAction) {
        reduce_nav_impl(self, action)
    }

    fn reduce_shell(&mut self, action: ShellAction) {
        reduce_shell_impl(self, action)
    }

    /// Pins this popout window to its target chat without changing Main's navigation.
    pub fn bind_thread_window_if_needed(&mut self) -> bool {
        bind_thread_window_if_needed_impl(self)
    }

    pub fn swap_shared_core(&mut self, other: &mut Self) {
        swap_shared_core_impl(self, other)
    }

    /// Starts this window's turn once the shared core has moved in: follows rekeyed chat ids and
    /// brings the composer up to date with a draft another window changed since this window's
    /// last turn. Returns `true` when the rekey changed state the other windows must repaint for.
    pub fn begin_window_turn(&mut self) -> bool {
        begin_window_turn_impl(self)
    }

    /// Ends this window's turn before the shared core moves out: remembers which shared draft
    /// the composer agrees with, so the next turn can tell another window's edit from its own.
    pub fn end_window_turn(&mut self) {
        end_window_turn_impl(self)
    }

    /// Windows share `composer_drafts`, but each keeps its own `composer_edit`. Typing mirrors
    /// the edit into the shared draft at once, so when that draft changed between this window's
    /// turns, another window edited (or sent and cleared) it, and that edit is the newest: show
    /// it here too. Otherwise this window would keep showing its older text, and its next save or
    /// keystroke would write that text back over the newer draft. A composer in the middle of an
    /// input-method composition keeps its text: the edit in progress under the user's fingers is
    /// the newest one.
    fn adopt_composer_draft_from_other_window(&mut self) -> bool {
        adopt_composer_draft_from_other_window_impl(self)
    }

    pub fn apply_main_focus_nav(
        &mut self,
        open_new_chat_workspace: Option<String>,
        open_thread_id: Option<String>,
    ) {
        if let Some(tid) = open_thread_id {
            self.dispatch(Action::Navigate(NavAction::OpenThread(tid)));
        } else if let Some(ws_id) = open_new_chat_workspace {
            self.dispatch(Action::Navigate(NavAction::OpenNewChat {
                workspace_id: (!ws_id.is_empty()).then_some(ws_id),
            }));
        }
    }

    pub(super) fn send_task_ws(
        &mut self,
        workspace_id: &str,
        method: &str,
        mut params: Value,
    ) -> Option<u64> {
        let cwd = self.workspace_path(workspace_id);
        inject_cwd(&mut params, cwd);
        Some(self.send_ws_request(workspace_id, method, params, false))
    }

    fn reduce_task(&mut self, action: TaskAction) {
        reduce_task_impl(self, action)
    }
}

// Free-function bodies for non-trivial `AppState` methods above so `rustc` places them
// in this module's CGU instead of collapsing every inherent method into `state::types`.

fn dispatch_impl(state: &mut AppState, action: Action) {
    if state.defer_editor_navigation(&action) {
        return;
    }
    if !matches!(
        action,
        Action::Navigate(_) | Action::Shell(ShellAction::SetWindowMode(_))
    ) {
        state.shared_dirty = true;
    }
    if let Some(action) = state.hold_interrupting_action(action) {
        dispatch_unguarded(state, action);
    }
}

/// Reduces an action that needs no confirmation, or already has it.
pub(super) fn dispatch_unguarded(state: &mut AppState, action: Action) {
    match action {
        Action::Navigate(nav) => state.reduce_nav(nav),
        Action::Shell(shell) => state.reduce_shell(shell),
        Action::Chat(chat) => state.reduce_chat(chat),
        Action::Task(task) => state.reduce_task(task),
        Action::Settings(settings) => state.reduce_settings(settings),
        Action::Native(native) => state.reduce_native(native),
    }
    if state.deferred_task_creation_draft.is_some() {
        state.restore_deferred_task_creation_draft();
    }
}

fn ensure_workspace_server_started_impl(app_state: &mut AppState, workspace_id: &str) {
    if app_state
        .workspace_socket_by_id
        .get(workspace_id)
        .is_some_and(|state| state.is_connected() || state.is_connecting_or_reconnecting())
        || app_state
            .pending_workspace_server_starts
            .contains(workspace_id)
        || app_state
            .workspace_runtime_by_id
            .get(workspace_id)
            .is_some_and(|rt| matches!(rt.server_state, ServerLifecycleState::Starting { .. }))
    {
        return;
    }
    let Some(ws) = app_state
        .workspaces
        .iter()
        .find(|ws| ws.id == workspace_id && !ws.archived)
    else {
        return;
    };
    let path = ws.path.clone();
    let yolo = ws.yolo;
    app_state.send_native(NativeCommand::StartWorkspaceServer {
        workspace_id: workspace_id.to_string(),
        path,
        yolo,
    });
}

fn reduce_nav_impl(state: &mut AppState, action: NavAction) {
    let prev_tid = state.nav.current().active_thread_id.clone();
    let prev_task_id = state.nav.current().active_task_id.clone();
    let prev_view = state.nav.current().view;
    let prev_settings_page = state.nav.current().settings_page.canonical();
    let prev_ws = state.active_workspace_id.clone();
    let prev_landing = state.landing_workspace_id.clone();
    let restore_task = matches!(
        action,
        NavAction::OpenThread(_)
            | NavAction::GoBack
            | NavAction::GoForward
            | NavAction::ExitSettings
            | NavAction::Replace(_)
    );
    let mut already_persisted = false;

    let nav_target_ws = match &action {
        NavAction::SelectWorkspace(id) => Some(id.clone()),
        NavAction::OpenThread(thread_id) => state.workspace_for_thread(thread_id),
        NavAction::OpenNewChat { workspace_id } => workspace_id.clone(),
        NavAction::OpenTask(task_id) => state
            .tasks
            .iter()
            .find(|task| task.id == *task_id)
            .map(|task| task.workspace_id.clone()),
        _ => None,
    };
    if let Some(ws_id) = nav_target_ws {
        state.ensure_workspace_server_started(&ws_id);
    }

    let action =
        if matches!(action, NavAction::ExitSettings) && !state.nav.can_go_back_to_non_settings() {
            NavAction::OpenView(state.route().last_non_settings_view)
        } else {
            action
        };

    // Use the ordinary chat navigation paths so hydration and draft switching also
    // run when the user reaches a conversation by selecting its project.
    let action = match action {
        NavAction::OpenView(ViewId::Chat)
            if state
                .active_thread()
                .is_some_and(|thread| thread.source_task_id.is_some()) =>
        {
            NavAction::OpenNewChat {
                workspace_id: prev_ws.clone(),
            }
        }
        NavAction::SelectWorkspace(id) if prev_view == ViewId::Chat => {
            let preferred = state
                .threads
                .iter()
                // A moved chat keeps its execution workspace but belongs to its new project.
                .filter(|t| t.effective_project_id() == id && t.is_standard_chat())
                .max_by_key(|t| (prev_tid.as_ref() == Some(&t.id), t.updated_at));
            match preferred {
                Some(thread) => NavAction::OpenThread(thread.id.clone()),
                None => NavAction::OpenNewChat {
                    workspace_id: Some(id),
                },
            }
        }
        action => action,
    };
    let is_open_thread = matches!(action, NavAction::OpenThread(_));

    match action {
        NavAction::OpenView(view) => {
            if view == ViewId::Task {
                state.active_task = None;
                let old_key = state.composer_key();
                state.nav.update(NavigationPatch {
                    view: Some(view),
                    active_task_id: Some(None),
                    active_thread_id: Some(None),
                    ..Default::default()
                });
                state.sync_composer_edit_across_switch(&old_key, &state.composer_key());
                if let Some(ws_id) = state.active_workspace_id.clone() {
                    state.send_task_ws(&ws_id, "task/list", json!({}));
                }
                state.refresh_creation_preflight();
            } else {
                state.nav.update(NavigationPatch {
                    view: Some(view),
                    ..Default::default()
                });
                if view == ViewId::Chat && state.nav.current().active_thread_id.is_none() {
                    state.refresh_creation_preflight();
                }
            }
        }
        NavAction::OpenThread(thread_id) => {
            let old_key = state.composer_key();
            let record = state.threads.iter().find(|t| t.id == thread_id);
            let task_id = record.and_then(|t| t.source_task_id.clone());
            if let Some(thread) = record {
                state.active_workspace_id = Some(thread.effective_project_id().to_string());
                state.sync_active_explorer_dir();
            }
            if task_id.is_some() {
                state.shell_ui.task_conversation_open = true;
            }
            if let Some(rt) = state.thread_runtime_by_id.get_mut(&thread_id) {
                rt.unread = false;
            }
            let clear_manual_unread = state
                .threads
                .iter_mut()
                .find(|thread| thread.id == thread_id)
                .is_some_and(|thread| std::mem::take(&mut thread.unread));
            if clear_manual_unread {
                state.bump_threads_rev();
                if let Some(workspace_id) = state.workspace_for_thread(&thread_id) {
                    let _ = state.send_thread_change(
                        &workspace_id,
                        &thread_id,
                        ThreadChange::Unread(false),
                        json!({ "threadId": thread_id, "unread": false }),
                    );
                }
            }
            if state.route().view == ViewId::Task
                && task_id.is_some()
                && state.route().active_task_id == task_id
                && state.route().active_thread_id.is_none()
            {
                // Hydrating the initial conversation completes the existing task location.
                let mut snapshot = state.route().clone();
                snapshot.active_thread_id = Some(thread_id.clone());
                state.nav.replace_current(snapshot);
            } else {
                state.nav.update(NavigationPatch {
                    view: Some(if task_id.is_some() {
                        ViewId::Task
                    } else {
                        ViewId::Chat
                    }),
                    active_task_id: Some(task_id),
                    active_thread_id: Some(Some(thread_id.clone())),
                    ..Default::default()
                });
            }
            let new_key = state.composer_key();
            let draft_persisted = state.sync_composer_edit_across_switch(&old_key, &new_key);
            let target_changed = state.nav.current().active_thread_id != prev_tid
                || state.active_workspace_id != prev_ws;
            if draft_persisted {
                already_persisted = true;
            } else if !state.scene_mode && state.window_mode == WindowMode::Main && target_changed {
                state.persist_state();
                already_persisted = true;
            }
            crate::state::view_show::open_later_if_any(state, &thread_id);
            let needs_hydrate = state
                .thread_runtime_by_id
                .get(&thread_id)
                .is_none_or(|rt| (!rt.hydrated || rt.transcript_only) && !rt.hydrating);
            let is_non_draft = state
                .threads
                .iter()
                .find(|t| t.id == thread_id)
                .is_some_and(|t| !t.draft);
            if needs_hydrate && is_non_draft {
                state.dispatch(Action::Chat(ChatAction::HydrateThread(thread_id)));
            } else if is_non_draft
                && let Some(ws_id) = state.workspace_for_thread(&thread_id)
                && state.is_workspace_ws_connected(&ws_id)
                && !state.is_thread_subscribed(&ws_id, &thread_id)
            {
                state.resume_thread_on_ws(&ws_id, &thread_id);
            }
        }
        NavAction::OpenNewChat { workspace_id } => {
            let old_key = state.composer_key();
            if let Some(ws_id) = workspace_id {
                state.active_workspace_id = Some(ws_id.clone());
                state.landing_workspace_id = Some(ws_id);
                state.sync_active_explorer_dir();
            }
            state.nav.update(NavigationPatch {
                view: Some(ViewId::Chat),
                active_task_id: Some(None),
                active_thread_id: Some(None),
                ..Default::default()
            });
            let new_key = state.composer_key();
            state.sync_composer_edit_across_switch(&old_key, &new_key);
            state.refresh_creation_preflight();
        }
        NavAction::OpenTask(task_id) => {
            let old_key = state.composer_key();
            if let Some(summary) = state.tasks.iter().find(|task| task.id == task_id) {
                state.active_workspace_id = Some(summary.workspace_id.clone());
                state.sync_active_explorer_dir();
            }
            let selected = state
                .active_thread()
                .filter(|thread| thread.source_task_id.as_deref() == Some(task_id.as_str()))
                .map(|thread| thread.id.clone());
            if state
                .active_task
                .as_ref()
                .is_some_and(|t| t.summary.id != task_id)
            {
                state.active_task = None;
            }
            state.nav.update(NavigationPatch {
                view: Some(ViewId::Task),
                active_task_id: Some(Some(task_id.clone())),
                active_thread_id: Some(selected),
                ..Default::default()
            });
            state.sync_composer_edit_across_switch(&old_key, &state.composer_key());
            if let Some(ws_id) = state.active_workspace_id.clone() {
                state.send_task_ws(&ws_id, "task/read", json!({ "taskId": task_id }));
            }
        }
        NavAction::OpenSettings(page) => {
            let canonical = page.map(SettingsPageId::canonical);
            state.nav.update(NavigationPatch {
                view: Some(ViewId::Settings),
                settings_page: canonical,
                settings_tab: Some(None),
                settings_section: Some(None),
                new_provider_intent: Some(false),
                ..Default::default()
            });
            if canonical == Some(SettingsPageId::ToolAccess) {
                state.bootstrap_active_workspace_tool_access();
            } else if canonical == Some(SettingsPageId::Subagents) {
                state.sync_active_workspace_agent_profiles();
                state.refresh_active_workspace_agent_profiles();
            } else if canonical == Some(SettingsPageId::ProfileMemory) {
                state.sync_active_workspace_memories();
                state.refresh_active_workspace_memories();
            } else if canonical == Some(SettingsPageId::Backup) {
                state.refresh_active_workspace_backups();
            } else if canonical == Some(SettingsPageId::RemoteAccess) && state.remote_access.running
            {
                state.send_native(NativeCommand::RefreshRemoteAccessTrustedDevices);
            }
        }
        NavAction::OpenSettingsIntent {
            page,
            tab,
            section,
            new_provider,
        } => {
            let canonical = page.canonical();
            state.nav.update(NavigationPatch {
                view: Some(ViewId::Settings),
                settings_page: Some(canonical),
                settings_tab: Some(tab),
                settings_section: Some(section),
                new_provider_intent: Some(new_provider),
                ..Default::default()
            });
            if canonical == SettingsPageId::ToolAccess {
                state.bootstrap_active_workspace_tool_access();
            } else if canonical == SettingsPageId::Subagents {
                state.sync_active_workspace_agent_profiles();
                state.refresh_active_workspace_agent_profiles();
            } else if canonical == SettingsPageId::ProfileMemory {
                state.sync_active_workspace_memories();
                state.refresh_active_workspace_memories();
            } else if canonical == SettingsPageId::Backup {
                state.refresh_active_workspace_backups();
            } else if canonical == SettingsPageId::RemoteAccess && state.remote_access.running {
                state.send_native(NativeCommand::RefreshRemoteAccessTrustedDevices);
            }
        }
        NavAction::SelectWorkspace(workspace_id) => {
            if prev_view == ViewId::Task && prev_ws.as_ref() != Some(&workspace_id) {
                let old_key = state.composer_key();
                state.nav.update(NavigationPatch {
                    active_task_id: Some(None),
                    active_thread_id: Some(None),
                    ..Default::default()
                });
                state.active_task = None;
                state.sync_composer_edit_across_switch(&old_key, &state.composer_key());
                if state.is_workspace_ws_connected(&workspace_id) {
                    state.send_task_ws(&workspace_id, "task/list", json!({}));
                }
            }
            state.active_workspace_id = Some(workspace_id);
            state.sync_active_explorer_dir();
            state.refresh_creation_preflight();
        }
        NavAction::GoBack => {
            let old_key = state.composer_key();
            if state.nav.go_back() {
                let new_key = state.composer_key();
                state.sync_composer_edit_across_switch(&old_key, &new_key);
                state.refresh_creation_preflight_if_creation_route();
            }
        }
        NavAction::GoForward => {
            let old_key = state.composer_key();
            if state.nav.go_forward() {
                let new_key = state.composer_key();
                state.sync_composer_edit_across_switch(&old_key, &new_key);
                state.refresh_creation_preflight_if_creation_route();
            }
        }
        NavAction::ExitSettings => {
            let old_key = state.composer_key();
            if state.nav.go_back_to_non_settings() {
                let new_key = state.composer_key();
                state.sync_composer_edit_across_switch(&old_key, &new_key);
                state.refresh_creation_preflight_if_creation_route();
            }
        }
        NavAction::Replace(snapshot) => {
            let old_key = state.composer_key();
            state.nav.replace_current(snapshot);
            let new_key = state.composer_key();
            state.sync_composer_edit_across_switch(&old_key, &new_key);
            state.refresh_creation_preflight_if_creation_route();
        }
    }

    // History and direct session links can restore a chat or task whose workspace or details
    // are no longer active.
    if restore_task && let Some(tid) = state.route().active_thread_id.clone() {
        if let Some(workspace_id) = state.workspace_for_thread(&tid)
            && state.active_workspace_id.as_deref() != Some(workspace_id.as_str())
        {
            state.active_workspace_id = Some(workspace_id);
            state.sync_active_explorer_dir();
        }
        if !is_open_thread {
            let needs_hydrate = state
                .thread_runtime_by_id
                .get(&tid)
                .is_none_or(|rt| (!rt.hydrated || rt.transcript_only) && !rt.hydrating);
            let is_non_draft = state
                .threads
                .iter()
                .find(|t| t.id == tid)
                .is_some_and(|t| !t.draft);
            if needs_hydrate && is_non_draft {
                state.dispatch(Action::Chat(ChatAction::HydrateThread(tid)));
            } else if is_non_draft
                && let Some(ws_id) = state.workspace_for_thread(&tid)
                && state.is_workspace_ws_connected(&ws_id)
                && !state.is_thread_subscribed(&ws_id, &tid)
            {
                state.resume_thread_on_ws(&ws_id, &tid);
            }
        }
    }
    if restore_task
        && state.route().view == ViewId::Task
        && let Some(id) = state.route().active_task_id.clone()
        && state
            .active_task
            .as_ref()
            .is_none_or(|task| task.summary.id != id)
        && let Some(workspace_id) = state
            .tasks
            .iter()
            .find(|task| task.id == id)
            .map(|task| task.workspace_id.clone())
            .or_else(|| state.active_workspace_id.clone())
    {
        state.active_workspace_id = Some(workspace_id.clone());
        state.sync_active_explorer_dir();
        state.send_task_ws(&workspace_id, "task/read", json!({ "taskId": id }));
    }
    if state.route().view == ViewId::Settings
        && state.route().settings_page.canonical() == SettingsPageId::Models
    {
        state.ensure_provider_management_workspace();
    }
    if state.settings_ui.conversation_import.is_some() && !conversation_import::is_current(state) {
        state.settings_ui.conversation_import = None;
    }
    if state.active_workspace_id != prev_ws {
        state.clear_mcp_auth_drafts();
        state.sync_active_workspace_mcp_servers();
        state.sync_active_workspace_plugins();
        state.sync_active_workspace_skills();
        state.sync_active_workspace_agent_profiles();
        state.sync_active_workspace_memories();
        state.sync_active_workspace_backups();
        if let Some(ws_id) = state.active_workspace_id.clone() {
            state.ensure_workspace_server_started(&ws_id);
            if state.is_workspace_ws_connected(&ws_id) {
                let loaded = state.workspace_runtime_by_id.get(&ws_id).is_some_and(|rt| {
                    rt.mcp_servers_loaded && rt.plugins_loaded && rt.skills_loaded
                });
                if !loaded
                    || (state.route().view == ViewId::Settings
                        && state.route().settings_page.canonical() == SettingsPageId::ToolAccess)
                {
                    state.bootstrap_tool_access_catalogs(&ws_id);
                }
                let memories_loaded = state
                    .workspace_runtime_by_id
                    .get(&ws_id)
                    .is_some_and(|rt| rt.memories_loaded && rt.advanced_memories_loaded);
                if !memories_loaded
                    || (state.route().view == ViewId::Settings
                        && state.route().settings_page.canonical() == SettingsPageId::ProfileMemory)
                {
                    state.refresh_workspace_memories(&ws_id);
                }
                if state.route().view == ViewId::Settings
                    && state.route().settings_page.canonical() == SettingsPageId::Subagents
                    && state.settings_ui.subagent_workspace_id.is_none()
                {
                    state.refresh_active_workspace_agent_profiles();
                }
                if state.route().view == ViewId::Settings
                    && state.route().settings_page.canonical() == SettingsPageId::Backup
                {
                    state.refresh_workspace_backups(&ws_id);
                }
            }
        }
    }
    if state.active_workspace_id != prev_ws || state.landing_workspace_id != prev_landing {
        state.shared_dirty = true;
    }
    // Another thread, task, view, or settings page replaces the whole pane. Animating that
    // swap keeps long transcripts or full pages in motion (or dips shell opacity for one
    // frame); land it settled immediately (`dispatch_tx` on the triggering frame, with
    // `poll_app` as a fallback for non-handler navigations).
    if state.nav.current().view != prev_view
        || state.nav.current().active_thread_id != prev_tid
        || state.nav.current().active_task_id != prev_task_id
        || (state.nav.current().view == ViewId::Settings
            && state.nav.current().settings_page.canonical() != prev_settings_page)
    {
        crate::views::chat::comparison::ComparisonView::close(state);
        state.chat_ui.image_viewer.close();
        state.chat_ui.genui.close_popovers();
        state.settle_after_navigation = true;
    }
    if !already_persisted
        && !state.scene_mode
        && state.window_mode == WindowMode::Main
        && (state.nav.current().active_thread_id != prev_tid
            || state.active_workspace_id != prev_ws)
    {
        state.persist_state();
    }
}

fn reduce_shell_impl(app_state: &mut AppState, action: ShellAction) {
    match action {
        ShellAction::SetWindowMode(mode) => app_state.window_mode = mode,
        ShellAction::ToggleSidebar => app_state.sidebar.toggle(),
        ShellAction::SetSidebarOpen(open) => app_state.sidebar.set_open(open),
        ShellAction::ToggleContextSidebar => {
            app_state.context_sidebar.toggle();
            app_state.sync_watched_explorer_scope();
            if app_state.context_sidebar.is_open() {
                app_state.ensure_active_explorer_root_loaded();
            }
        }
        ShellAction::SetContextSidebarOpen(open) => {
            app_state.context_sidebar.set_open(open);
            app_state.sync_watched_explorer_scope();
            if open {
                app_state.ensure_active_explorer_root_loaded();
            }
        }
        ShellAction::SetSidebarSearch(query) => {
            app_state.sidebar_search = query;
        }
        ShellAction::SetSidebarSectionOrder(order) => {
            app_state.desktop_settings.sidebar_section_order = order;
            app_state.bump_settings_rev();
            app_state.persist_state();
        }
        ShellAction::ToggleSidebarSectionCollapsed(section) => {
            if !app_state.collapsed_sidebar_sections.remove(&section) {
                app_state.collapsed_sidebar_sections.insert(section);
            }
            app_state.persist_state();
        }
        ShellAction::ToggleWorkspaceCollapsed(ws_id) => {
            if !app_state.collapsed_workspace_ids.remove(&ws_id) {
                app_state.collapsed_workspace_ids.insert(ws_id);
            }
            app_state.persist_state();
        }
        ShellAction::ReorderWorkspaces(order) => {
            app_state.workspace_order = order;
            app_state.bump_workspaces_rev();
            app_state.persist_state();
        }
        ShellAction::ToggleCommandPalette => {
            app_state.command_palette_open = !app_state.command_palette_open;
            app_state.command_palette_query.clear();
            app_state.command_palette_edit = TextEdit::new("");
            app_state.command_palette_edit.focused = app_state.command_palette_open;
            app_state.shell_ui.command_palette_selected = 0;
        }
        ShellAction::SetCommandPaletteOpen(open) => {
            app_state.command_palette_open = open;
            app_state.command_palette_query.clear();
            app_state.command_palette_edit = TextEdit::new("");
            app_state.command_palette_edit.focused = open;
            app_state.shell_ui.command_palette_selected = 0;
        }
        ShellAction::SetCommandPaletteQuery(query) => {
            app_state.command_palette_query = query;
        }
        ShellAction::ToggleQuickChat => {
            app_state.quick_chat_open = !app_state.quick_chat_open;
        }
        ShellAction::SetQuickChatOpen(open) => {
            app_state.quick_chat_open = open;
        }
        ShellAction::SetTheme(theme) => {
            if app_state.desktop_settings.theme != theme {
                app_state.desktop_settings.theme = theme;
                app_state.arm_theme_color_motion();
                app_state.bump_settings_rev();
                app_state.persist_state();
            }
        }
        ShellAction::PushToast {
            key,
            title,
            description,
            tone,
        } => {
            app_state.push_toast(NotificationRecord {
                key,
                title,
                description,
                tone,
                ..NotificationRecord::default()
            });
        }
        ShellAction::DismissToast(key) => {
            app_state.toasts.retain(|t| t.key != key);
        }
        ShellAction::CompleteOnboardingStep(step) => {
            app_state.onboarding.completed_steps.insert(step);
            app_state.bump_settings_rev();
            app_state.persist_state();
        }
        ShellAction::CompleteOnboarding => {
            app_state.onboarding.completed = true;
            app_state.onboarding.dismissed = false;
            app_state.shell_ui.reset_onboarding_transient();
            app_state.bump_settings_rev();
            app_state.persist_state();
        }
        ShellAction::SkipOnboarding => {
            app_state.onboarding.dismissed = true;
            app_state.onboarding.completed = false;
            app_state.shell_ui.reset_onboarding_transient();
            app_state.bump_settings_rev();
            app_state.persist_state();
        }
        ShellAction::OpenFilePreview(preview) => {
            app_state.pending_presentation_rpcs.clear();
            app_state.active_file_preview_request_id = None;
            let tab_path = preview.path.clone();
            let tab_title = preview.title.clone();
            app_state.active_file_preview = Some(*preview);
            let is_wide_preview = app_state
                .active_file_preview
                .as_ref()
                .is_some_and(|p| p.spreadsheet.is_some() || p.presentation.is_some());
            if !is_wide_preview && !crate::views::shell::state::has_active_canvas_target(app_state)
            {
                if let Some(preview) = app_state.active_file_preview.as_ref() {
                    app_state.shell_ui.open_file_previews.insert(
                        (preview.workspace_id.clone(), tab_path.clone()),
                        preview.clone(),
                    );
                }
                crate::views::shell::side_tabs::open_file_tab(app_state, tab_path, tab_title);
            }
            app_state.sync_preview_ui();
            app_state.request_missing_slides();
        }
        ShellAction::CloseFilePreview => {
            let closed = app_state
                .active_file_preview
                .as_ref()
                .map(|p| (p.workspace_id.clone(), p.path.clone()));
            app_state.pending_presentation_rpcs.clear();
            app_state.active_file_preview_request_id = None;
            app_state.active_file_preview = None;
            app_state.shell_ui.preview_maximized = false;
            if let Some((closed_ws, path)) = closed {
                app_state
                    .shell_ui
                    .open_file_previews
                    .remove(&(closed_ws.clone(), path.clone()));
                let other_ws_has_same_path = app_state
                    .shell_ui
                    .open_file_previews
                    .keys()
                    .any(|(_, p)| p == &path);
                if !other_ws_has_same_path {
                    app_state.shell_ui.side_tabs.retain(|tab| {
                            !matches!(tab, crate::views::shell::side_tabs::SideTab::File { path: p, .. } if p == &path)
                        });
                }
                if matches!(&app_state.shell_ui.active_side_tab, Some(crate::views::shell::side_tabs::SideTab::File { path: p, .. }) if p == &path)
                {
                    app_state.shell_ui.active_side_tab = app_state
                        .shell_ui
                        .side_tabs
                        .iter()
                        .rev()
                        .find(|tab| match tab {
                            crate::views::shell::side_tabs::SideTab::File { path: p, .. } => {
                                app_state
                                    .shell_ui
                                    .open_file_previews
                                    .contains_key(&(closed_ws.clone(), p.clone()))
                            }
                            _ => true,
                        })
                        .cloned();
                    if let Some(crate::views::shell::side_tabs::SideTab::File {
                        path: next_path,
                        ..
                    }) = &app_state.shell_ui.active_side_tab
                    {
                        app_state.active_file_preview = app_state
                            .shell_ui
                            .open_file_previews
                            .get(&(closed_ws, next_path.clone()))
                            .cloned();
                    }
                }
            }
            app_state.sync_preview_ui();
        }
        ShellAction::SelectSideTab(tab) => {
            crate::views::shell::side_tabs::apply_select(app_state, tab);
        }
        ShellAction::CloseSideTab(tab) => {
            crate::views::shell::side_tabs::apply_close(app_state, &tab);
        }
        ShellAction::SetLandingWorkspace(ws_id) => {
            let old_key = app_state.composer_key();
            if let Some(ref id) = ws_id
                && id != ONE_OFF_LANDING_SENTINEL
            {
                app_state.ensure_workspace_server_started(id);
            }
            app_state.landing_workspace_id = ws_id;
            let new_key = app_state.composer_key();
            app_state.sync_composer_edit_across_switch(&old_key, &new_key);
            app_state.refresh_creation_preflight();
        }
        ShellAction::SelectLandingQuickChat => {
            let old_key = app_state.composer_key();
            let existing = app_state
                .workspaces
                .iter()
                .find(|w| w.one_off_chat && !w.archived)
                .map(|w| w.id.clone());
            if let Some(ref id) = existing {
                app_state.ensure_workspace_server_started(id);
            }
            app_state.landing_workspace_id =
                Some(existing.unwrap_or_else(|| ONE_OFF_LANDING_SENTINEL.to_string()));
            let new_key = app_state.composer_key();
            app_state.sync_composer_edit_across_switch(&old_key, &new_key);
            app_state.refresh_creation_preflight();
        }
        ShellAction::RequestExternalUrl(url) => {
            app_state.pending_external_url = Some(url);
        }
        ShellAction::ConfirmExternalUrl => {
            if let Some(url) = app_state.pending_external_url.take() {
                app_state.send_native(NativeCommand::OpenExternalUrl(url));
            }
        }
        ShellAction::DismissExternalUrl => {
            app_state.pending_external_url = None;
        }
        ShellAction::OpenLmStudioStartModal(modal) => {
            app_state.lmstudio_start_modal = Some(modal);
            app_state.pending_lmstudio_start_rpc = None;
        }
        ShellAction::DismissLmStudioStartModal => {
            app_state.lmstudio_start_modal = None;
            app_state.pending_lmstudio_start_rpc = None;
        }
        ShellAction::RecheckCreationReadiness => {
            app_state.lmstudio_start_modal = None;
            app_state.pending_lmstudio_start_rpc = None;
            app_state.refresh_creation_preflight();
        }
        ShellAction::RequestConfirmDialog(req) => {
            app_state.pending_confirm_dialog = Some(req);
        }
        ShellAction::ResolveConfirmDialog { id, confirmed } => {
            app_state.pending_confirm_dialog = None;
            if app_state.resolve_interrupting_action(&id, confirmed) {
                return;
            }
            if id.starts_with("launchable-open:") {
                if let Some(path) = app_state.pending_launchable_open_path.take()
                    && confirmed
                {
                    app_state.send_native(NativeCommand::OpenInDefaultApp {
                        path,
                        confirmed: true,
                    });
                }
            } else if let Some(rest) = id.strip_prefix("window-close:")
                && let Some((window_id, request_id)) = rest.split_once(':')
            {
                app_state.send_native(NativeCommand::ResolveWindowClose {
                    window_id: window_id.to_string(),
                    request_id: request_id.to_string(),
                    confirmed,
                });
            }
        }
        ShellAction::RepairCreationReadiness {
            action,
            workspace_id,
        } => {
            let ws_id = workspace_id.or_else(|| {
                app_state
                    .resolve_management_workspace_id()
                    .map(str::to_string)
            });
            let cwd = ws_id.as_deref().and_then(|id| app_state.workspace_path(id));
            match action {
                CreationRepairAction::ConnectProvider { provider }
                | CreationRepairAction::OpenProviderSettings { provider } => {
                    app_state.dispatch(Action::Navigate(NavAction::OpenSettingsIntent {
                        page: SettingsPageId::Models,
                        tab: None,
                        section: Some(provider),
                        new_provider: true,
                    }));
                }
                CreationRepairAction::StartLmStudio {
                    base_url,
                    can_auto_start,
                } => {
                    if let Some(ws) = ws_id {
                        if can_auto_start {
                            let params = ProviderLmStudioLocalStartParams {
                                cwd,
                                base_url: Some(base_url),
                                timeout_ms: None,
                            };
                            let _ = app_state.send_ws_typed(
                                &ws,
                                "cowork/provider/lmstudio/local/start",
                                &params,
                                false,
                            );
                        } else {
                            app_state.pending_lmstudio_start_rpc = None;
                            app_state.lmstudio_start_modal = Some(LmStudioStartModalState {
                                workspace_id: ws,
                                thread_id: app_state.nav.current().active_thread_id.clone(),
                                base_url: Some(base_url),
                                installed: true,
                                can_auto_start,
                                starting: false,
                                error: None,
                            });
                        }
                    }
                }
                CreationRepairAction::InstallCodexRuntime => {
                    if let Some(ws) = ws_id {
                        let params = ProviderCodexAppServerStatusParams {
                            cwd,
                            check_latest: Some(true),
                        };
                        let _ = app_state.send_ws_typed(
                            &ws,
                            "cowork/provider/codexAppServer/status",
                            &params,
                            true,
                        );
                    }
                }
            }
        }
        ShellAction::ZoomIn => app_state.zoom_in(),
        ShellAction::ZoomOut => app_state.zoom_out(),
        ShellAction::ResetZoom => app_state.reset_zoom(),
        ShellAction::OpenQuickChatWindow => {
            app_state.send_window(WindowCommand::OpenQuickChat);
        }
        ShellAction::ToggleQuickChatWindow => {
            app_state.send_window(WindowCommand::ToggleQuickChat);
        }
        ShellAction::OpenUtilityWindow => {
            app_state.send_window(WindowCommand::OpenUtility);
        }
        ShellAction::ToggleUtilityWindow => {
            app_state.send_window(WindowCommand::ToggleUtility);
        }
        ShellAction::SetShowMenuBar(show) => {
            app_state.desktop_settings.show_menu_bar = show;
            app_state.bump_settings_rev();
            app_state.persist_state();
        }
        ShellAction::ToggleShowMenuBar => {
            app_state.desktop_settings.show_menu_bar = !app_state.desktop_settings.show_menu_bar;
            app_state.bump_settings_rev();
            app_state.persist_state();
        }
        ShellAction::OpenAbout => {
            let version = crate::native::resolve_desktop_app_version();
            app_state.dispatch(Action::Shell(ShellAction::PushToast {
                key: "app-about".to_string(),
                title: "Cowork Desktop".to_string(),
                description: Some(format!("Version {version}")),
                tone: NotificationTone::Info,
            }));
        }
        ShellAction::FocusMainWindow {
            open_new_chat_workspace,
            open_thread_id,
        } => {
            if app_state.window_mode == WindowMode::Main {
                app_state.apply_main_focus_nav(open_new_chat_workspace, open_thread_id);
                app_state.send_window(WindowCommand::FocusMain {
                    open_new_chat_workspace: None,
                    open_thread_id: None,
                });
            } else {
                app_state.send_window(WindowCommand::FocusMain {
                    open_new_chat_workspace,
                    open_thread_id,
                });
            }
        }
    }
}

fn bind_thread_window_if_needed_impl(state: &mut AppState) -> bool {
    let Some(thread_id) = state.thread_window_target.clone() else {
        let had_binding = state.thread_window_bound_thread_id.is_some()
            || state.thread_window_bind_pending
            || state.nav.current().active_thread_id.is_some();
        if had_binding {
            state.thread_window_bound_thread_id = None;
            state.thread_window_bind_pending = false;
            state.nav = NavigationHistory::new(NavigationSnapshot::default());
            state.chat_ui.cancel_subagents_open = false;
            state.chat_ui.cancel_subagents_thread_id = None;
        }
        return had_binding;
    };
    let Some(thread) = state.threads.iter().find(|thread| thread.id == thread_id) else {
        state.thread_window_target = None;
        state.thread_window_bound_thread_id = None;
        state.thread_window_bind_pending = false;
        state.nav = NavigationHistory::new(NavigationSnapshot::default());
        state.chat_ui.cancel_subagents_open = false;
        state.chat_ui.cancel_subagents_thread_id = None;
        return true;
    };
    if state.thread_window_bound_thread_id.as_deref() == Some(thread_id.as_str())
        && state.nav.current().active_thread_id.as_deref() == Some(thread_id.as_str())
        && !state.thread_window_bind_pending
    {
        return false;
    }
    let snapshot = NavigationSnapshot {
        view: ViewId::Chat,
        active_thread_id: Some(thread_id.clone()),
        ..NavigationSnapshot::default()
    };
    state.nav = NavigationHistory::new(snapshot);
    // A retargeted window must not carry the previous chat's text into this chat's composer.
    let draft_text = state
        .composer_drafts
        .get(&thread_id)
        .map_or("", |draft| draft.text.as_str());
    state.composer_edit = TextEdit::new(draft_text);
    state.thread_window_bound_thread_id = Some(thread_id.clone());
    state.thread_window_bind_pending = false;
    if thread.unread {
        state.dispatch(Action::Chat(ChatAction::SetThreadUnread {
            thread_id,
            unread: false,
        }));
    }
    true
}

fn swap_shared_core_impl(state: &mut AppState, other: &mut AppState) {
    std::mem::swap(state, other);
    // Preserve per-window state across shared-core synchronization.
    std::mem::swap(&mut state.window_mode, &mut other.window_mode);
    std::mem::swap(
        &mut state.thread_window_bound_thread_id,
        &mut other.thread_window_bound_thread_id,
    );
    std::mem::swap(
        &mut state.thread_window_bind_pending,
        &mut other.thread_window_bind_pending,
    );
    std::mem::swap(&mut state.nav, &mut other.nav);
    #[cfg(debug_assertions)]
    std::mem::swap(&mut state.pending_dev_state, &mut other.pending_dev_state);
    std::mem::swap(&mut state.sidebar, &mut other.sidebar);
    std::mem::swap(&mut state.context_sidebar, &mut other.context_sidebar);
    std::mem::swap(&mut state.sidebar_search, &mut other.sidebar_search);
    std::mem::swap(
        &mut state.sidebar_search_edit,
        &mut other.sidebar_search_edit,
    );
    std::mem::swap(
        &mut state.command_palette_open,
        &mut other.command_palette_open,
    );
    std::mem::swap(
        &mut state.command_palette_query,
        &mut other.command_palette_query,
    );
    std::mem::swap(
        &mut state.command_palette_edit,
        &mut other.command_palette_edit,
    );
    std::mem::swap(&mut state.quick_chat_open, &mut other.quick_chat_open);
    std::mem::swap(&mut state.composer_edit, &mut other.composer_edit);
    std::mem::swap(
        &mut state.composer_sync_point,
        &mut other.composer_sync_point,
    );
    std::mem::swap(
        &mut state.pending_confirm_dialog,
        &mut other.pending_confirm_dialog,
    );
    std::mem::swap(
        &mut state.pending_launchable_open_path,
        &mut other.pending_launchable_open_path,
    );
    std::mem::swap(
        &mut state.pending_interrupting_action,
        &mut other.pending_interrupting_action,
    );
    std::mem::swap(&mut state.chat_ui, &mut other.chat_ui);
    std::mem::swap(&mut state.settings_ui, &mut other.settings_ui);
    std::mem::swap(&mut state.shell_ui, &mut other.shell_ui);
    std::mem::swap(&mut state.scene_mode, &mut other.scene_mode);
    std::mem::swap(
        &mut state.pending_menu_command,
        &mut other.pending_menu_command,
    );
    std::mem::swap(
        &mut state.settle_after_navigation,
        &mut other.settle_after_navigation,
    );
    std::mem::swap(
        &mut state.pending_color_motion,
        &mut other.pending_color_motion,
    );
    std::mem::swap(
        &mut state.visual_bootstrapped,
        &mut other.visual_bootstrapped,
    );
    std::mem::swap(&mut state.now_secs, &mut other.now_secs);
    std::mem::swap(&mut state.app_elapsed_secs, &mut other.app_elapsed_secs);
    std::mem::swap(
        &mut state.last_reconciled_rekeyed_gen,
        &mut other.last_reconciled_rekeyed_gen,
    );
}

fn begin_window_turn_impl(state: &mut AppState) -> bool {
    let rekeyed = state.reconcile_rekeyed_thread_ids();
    state.adopt_composer_draft_from_other_window();
    if state.chat_ui.cancel_subagents_open {
        let target_exists = state
            .chat_ui
            .cancel_subagents_thread_id
            .as_deref()
            .is_some_and(|tid| {
                state.threads.iter().any(|t| t.id == tid)
                    || state
                        .pending_draft_threads_by_rpc_id
                        .values()
                        .any(|id| id == tid)
            });
        if !target_exists {
            state.chat_ui.cancel_subagents_open = false;
            state.chat_ui.cancel_subagents_thread_id = None;
        }
    }
    rekeyed
}

fn end_window_turn_impl(state: &mut AppState) {
    let key = state.composer_key_cow();
    let text = state
        .composer_drafts
        .get(key.as_ref())
        .map_or("", |draft| draft.text.as_str());
    if state
        .composer_sync_point
        .as_ref()
        .is_some_and(|point| point.key == key.as_ref() && point.text == text)
    {
        return;
    }
    let point = ComposerSyncPoint {
        text: text.to_owned(),
        key: key.into_owned(),
    };
    state.composer_sync_point = Some(point);
}

fn adopt_composer_draft_from_other_window_impl(state: &mut AppState) -> bool {
    let Some(point) = state.composer_sync_point.as_ref() else {
        return false;
    };
    let key = state.composer_key_cow();
    let same_key = point.key == key.as_ref()
        || state.resolve_rekeyed_thread_id(&point.key).as_deref() == Some(key.as_ref());
    if !same_key || state.composer_edit.is_composing() {
        return false;
    }
    let shared = state
        .composer_drafts
        .get(key.as_ref())
        .map_or("", |draft| draft.text.as_str());
    if shared == point.text || shared == state.composer_edit.text {
        return false;
    }
    let shared = shared.to_owned();
    state.composer_edit.replace_text(shared);
    true
}

fn reduce_task_impl(state: &mut AppState, action: TaskAction) {
    match action {
        TaskAction::ListTasks { workspace_id } => {
            state.send_task_ws(&workspace_id, "task/list", json!({}));
        }
        TaskAction::ReadTask {
            workspace_id,
            task_id,
        } => {
            state.send_task_ws(&workspace_id, "task/read", json!({ "taskId": task_id }));
        }
        TaskAction::CreateTask {
            workspace_id,
            title,
            objective,
            context,
            review_required,
            provider,
            model,
            idempotency_key,
            requirements,
            work_items,
        } => {
            let mut params = Map::new();
            let key = idempotency_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(200).collect::<String>())
                .unwrap_or_else(|| {
                    if state.shell_ui.task_create_open {
                        state
                            .shell_ui
                            .ensure_task_create_idempotency_key(&workspace_id)
                    } else {
                        uuid::Uuid::new_v4().to_string()
                    }
                });
            if state.shell_ui.task_create_open {
                state.shell_ui.task_create_idempotency_key =
                    Some((workspace_id.clone(), key.clone()));
            }
            let title_val: String = {
                let t = title.trim();
                let raw = if t.is_empty() { "Untitled task" } else { t };
                raw.chars().take(160).collect()
            };
            let obj_val = {
                let o = objective.trim();
                if o.is_empty() { title_val.as_str() } else { o }
            };
            let ctx_val = context
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(obj_val);
            let reqs_val = if requirements.is_empty() {
                vec![json!({
                    "kind": "acceptance_criterion",
                    "text": format!("Deliver: {obj_val}"),
                    "permanence": "fixed",
                })]
            } else {
                requirements
            };
            let work_items_val = if work_items.is_empty() {
                let wi_title: String = title_val.chars().take(200).collect();
                vec![json!({
                    "key": "wi-1",
                    "title": wi_title,
                    "description": obj_val,
                    "expectedOutputs": ["Primary task deliverable"],
                })]
            } else {
                work_items
            };

            params.insert("idempotencyKey".to_string(), json!(key));
            params.insert("title".to_string(), json!(title_val));
            params.insert("objective".to_string(), json!(obj_val));
            params.insert("context".to_string(), json!(ctx_val));
            params.insert("requirements".to_string(), json!(reqs_val));
            params.insert("workItems".to_string(), json!(work_items_val));
            if let Some(r) = review_required {
                params.insert("reviewRequired".to_string(), json!(r));
            }
            if let Some(p) = provider.filter(|s| !s.trim().is_empty()) {
                params.insert("provider".to_string(), json!(p));
            }
            if let Some(m) = model.filter(|s| !s.trim().is_empty()) {
                params.insert("model".to_string(), json!(m));
            }
            if let Some(req_id) =
                state.send_task_ws(&workspace_id, "task/create", Value::Object(params))
            {
                state.pending_task_create_rpc = Some((req_id, workspace_id));
                state.shell_ui.task_create_submitting = true;
            }
        }
        TaskAction::UpdateBrief {
            workspace_id,
            task_id,
            expected_revision,
            title,
            objective,
        } => {
            let mut params = Map::new();
            params.insert("taskId".to_string(), json!(task_id));
            params.insert("expectedRevision".to_string(), json!(expected_revision));
            if let Some(t) = title.filter(|s| !s.trim().is_empty()) {
                params.insert("title".to_string(), json!(t));
            }
            if let Some(o) = objective.filter(|s| !s.trim().is_empty()) {
                params.insert("objective".to_string(), json!(o));
            }
            state.send_task_ws(&workspace_id, "task/updateBrief", Value::Object(params));
        }
        TaskAction::ResolveQuestions {
            workspace_id,
            task_id,
            expected_revision,
            answers,
        } => {
            let question_ids: Vec<String> = answers.iter().map(|a| a.question_id.clone()).collect();
            let params = json!({
                "taskId": task_id,
                "expectedRevision": expected_revision,
                "answers": answers,
            });
            if let Some(req_id) =
                state.send_task_ws(&workspace_id, "task/questions/resolve", params)
            {
                state.pending_task_questions_rpcs.insert(
                    req_id,
                    PendingTaskQuestionsRpc {
                        workspace_id,
                        task_id,
                        question_ids,
                    },
                );
            }
        }
        TaskAction::ReadArtifact {
            workspace_id,
            task_id,
            artifact_id,
        } => {
            if let Some(req_id) = state.send_task_ws(
                &workspace_id,
                "task/artifact/read",
                json!({ "taskId": task_id, "artifactId": artifact_id }),
            ) {
                state.pending_task_artifact_rpcs.insert(
                    req_id,
                    PendingTaskArtifactRpc {
                        workspace_id,
                        task_id,
                        artifact_id,
                        version_id: None,
                    },
                );
            }
        }
        TaskAction::PreviewArtifactVersion {
            workspace_id,
            task_id,
            artifact_id,
            version_id,
        } => {
            let mut already_cached = false;
            if let Some(active) = state.active_task.as_mut()
                && active.summary.workspace_id == workspace_id
                && active.summary.id == task_id
            {
                active.selected_artifact_version_id = Some(version_id.clone());
                already_cached = active
                    .artifact_previews_by_version_id
                    .get(&version_id)
                    .is_some_and(|p| p.get("kind").and_then(Value::as_str) != Some("error"));
                if !already_cached {
                    active.artifact_previews_by_version_id.remove(&version_id);
                }
            }
            if !already_cached {
                state.request_artifact_version_preview(
                    &workspace_id,
                    &task_id,
                    &artifact_id,
                    &version_id,
                );
            }
        }
        TaskAction::AcceptArtifactVersion {
            workspace_id,
            task_id,
            artifact_id,
            version_id,
            expected_revision,
        } => {
            let mut params = Map::new();
            params.insert("taskId".to_string(), json!(task_id));
            params.insert("artifactId".to_string(), json!(artifact_id));
            params.insert("expectedRevision".to_string(), json!(expected_revision));
            if let Some(v) = version_id.filter(|s| !s.trim().is_empty()) {
                params.insert("versionId".to_string(), json!(v));
            }
            if let Some(req_id) = state.send_task_ws(
                &workspace_id,
                "task/artifact/version/accept",
                Value::Object(params),
            ) {
                state.pending_task_artifact_rpcs.insert(
                    req_id,
                    PendingTaskArtifactRpc {
                        workspace_id,
                        task_id,
                        artifact_id,
                        version_id: None,
                    },
                );
            }
        }
        TaskAction::RestoreArtifactVersion {
            workspace_id,
            task_id,
            artifact_id,
            version_id,
            expected_revision,
            change_summary,
        } => {
            let mut params = Map::new();
            params.insert("taskId".to_string(), json!(task_id));
            params.insert("artifactId".to_string(), json!(artifact_id));
            params.insert("versionId".to_string(), json!(version_id));
            params.insert("expectedRevision".to_string(), json!(expected_revision));
            if let Some(s) = change_summary.filter(|s| !s.trim().is_empty()) {
                params.insert("changeSummary".to_string(), json!(s));
            }
            if let Some(req_id) = state.send_task_ws(
                &workspace_id,
                "task/artifact/version/restore",
                Value::Object(params),
            ) {
                state.pending_task_artifact_rpcs.insert(
                    req_id,
                    PendingTaskArtifactRpc {
                        workspace_id,
                        task_id,
                        artifact_id,
                        version_id: None,
                    },
                );
            }
        }
        TaskAction::CreateTaskThread {
            workspace_id,
            task_id,
            expected_revision,
            title,
            work_item_id,
            provider,
            model,
        } => {
            let mut params = Map::new();
            params.insert("taskId".to_string(), json!(task_id));
            params.insert("expectedRevision".to_string(), json!(expected_revision));
            params.insert("title".to_string(), json!(title));
            if let Some(w) = work_item_id.filter(|s| !s.trim().is_empty()) {
                params.insert("workItemId".to_string(), json!(w));
            }
            if let Some(p) = provider.filter(|s| !s.trim().is_empty()) {
                params.insert("provider".to_string(), json!(p));
            }
            if let Some(m) = model.filter(|s| !s.trim().is_empty()) {
                params.insert("model".to_string(), json!(m));
            }
            state.send_task_ws(&workspace_id, "task/thread/create", Value::Object(params));
        }
        TaskAction::AcceptTask {
            workspace_id,
            task_id,
            expected_revision,
        } => {
            state.send_task_ws(
                &workspace_id,
                "task/accept",
                json!({ "taskId": task_id, "expectedRevision": expected_revision }),
            );
        }
        TaskAction::RequestChanges {
            workspace_id,
            task_id,
            expected_revision,
            feedback,
        } => {
            if let Some(req_id) = state.send_task_ws(
                &workspace_id,
                "task/requestChanges",
                json!({
                    "taskId": task_id,
                    "expectedRevision": expected_revision,
                    "feedback": feedback,
                }),
            ) {
                state
                    .pending_task_feedback_rpcs
                    .insert(req_id, (workspace_id.clone(), task_id.clone()));
                state
                    .shell_ui
                    .task_feedback_submitting_tasks
                    .insert((workspace_id, task_id));
            }
        }
        TaskAction::CancelTask {
            workspace_id,
            task_id,
            expected_revision,
            reason,
        } => {
            let mut params = Map::new();
            params.insert("taskId".to_string(), json!(task_id));
            params.insert("expectedRevision".to_string(), json!(expected_revision));
            if let Some(r) = reason.filter(|s| !s.trim().is_empty()) {
                params.insert("reason".to_string(), json!(r));
            }
            state.send_task_ws(&workspace_id, "task/cancel", Value::Object(params));
        }
        TaskAction::ReopenTask {
            workspace_id,
            task_id,
            expected_revision,
            reason,
        } => {
            let mut params = Map::new();
            params.insert("taskId".to_string(), json!(task_id));
            params.insert("expectedRevision".to_string(), json!(expected_revision));
            if let Some(r) = reason.filter(|s| !s.trim().is_empty()) {
                params.insert("reason".to_string(), json!(r));
            }
            state.send_task_ws(&workspace_id, "task/reopen", Value::Object(params));
        }
        TaskAction::RetryTask {
            workspace_id,
            task_id,
            expected_revision,
        } => {
            state.send_task_ws(
                &workspace_id,
                "task/retry",
                json!({ "taskId": task_id, "expectedRevision": expected_revision }),
            );
        }
    }
}
