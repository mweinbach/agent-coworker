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
        if self.defer_editor_navigation(&action) {
            return;
        }
        if !matches!(
            action,
            Action::Navigate(_) | Action::Shell(ShellAction::SetWindowMode(_))
        ) {
            self.shared_dirty = true;
        }
        match action {
            Action::Navigate(nav) => self.reduce_nav(nav),
            Action::Shell(shell) => self.reduce_shell(shell),
            Action::Chat(chat) => self.reduce_chat(chat),
            Action::Task(task) => self.reduce_task(task),
            Action::Settings(settings) => self.reduce_settings(settings),
            Action::Native(native) => self.reduce_native(native),
        }
        if self.deferred_task_creation_draft.is_some() {
            self.restore_deferred_task_creation_draft();
        }
    }

    pub(super) fn ensure_workspace_server_started(&mut self, workspace_id: &str) {
        if self
            .workspace_socket_by_id
            .get(workspace_id)
            .is_some_and(|state| state.is_connected() || state.is_connecting_or_reconnecting())
            || self.pending_workspace_server_starts.contains(workspace_id)
            || self
                .workspace_runtime_by_id
                .get(workspace_id)
                .is_some_and(|rt| matches!(rt.server_state, ServerLifecycleState::Starting { .. }))
        {
            return;
        }
        let Some(ws) = self
            .workspaces
            .iter()
            .find(|ws| ws.id == workspace_id && !ws.archived)
        else {
            return;
        };
        let path = ws.path.clone();
        let yolo = ws.yolo;
        self.send_native(NativeCommand::StartWorkspaceServer {
            workspace_id: workspace_id.to_string(),
            path,
            yolo,
        });
    }

    fn reduce_nav(&mut self, action: NavAction) {
        let prev_tid = self.nav.current().active_thread_id.clone();
        let prev_task_id = self.nav.current().active_task_id.clone();
        let prev_view = self.nav.current().view;
        let prev_settings_page = self.nav.current().settings_page.canonical();
        let prev_ws = self.active_workspace_id.clone();
        let prev_landing = self.landing_workspace_id.clone();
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
            NavAction::OpenThread(thread_id) => self.workspace_for_thread(thread_id),
            NavAction::OpenNewChat { workspace_id } => workspace_id.clone(),
            NavAction::OpenTask(task_id) => self
                .tasks
                .iter()
                .find(|task| task.id == *task_id)
                .map(|task| task.workspace_id.clone()),
            _ => None,
        };
        if let Some(ws_id) = nav_target_ws {
            self.ensure_workspace_server_started(&ws_id);
        }

        let action = if matches!(action, NavAction::ExitSettings)
            && !self.nav.can_go_back_to_non_settings()
        {
            NavAction::OpenView(self.route().last_non_settings_view)
        } else {
            action
        };

        // Use the ordinary chat navigation paths so hydration and draft switching also
        // run when the user reaches a conversation by selecting its project.
        let action = match action {
            NavAction::OpenView(ViewId::Chat)
                if self
                    .active_thread()
                    .is_some_and(|thread| thread.source_task_id.is_some()) =>
            {
                NavAction::OpenNewChat {
                    workspace_id: prev_ws.clone(),
                }
            }
            NavAction::SelectWorkspace(id) if prev_view == ViewId::Chat => {
                let preferred = self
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
                    self.active_task = None;
                    let old_key = self.composer_key();
                    self.nav.update(NavigationPatch {
                        view: Some(view),
                        active_task_id: Some(None),
                        active_thread_id: Some(None),
                        ..Default::default()
                    });
                    self.sync_composer_edit_across_switch(&old_key, &self.composer_key());
                    if let Some(ws_id) = self.active_workspace_id.clone() {
                        self.send_task_ws(&ws_id, "task/list", json!({}));
                    }
                    self.refresh_creation_preflight();
                } else {
                    self.nav.update(NavigationPatch {
                        view: Some(view),
                        ..Default::default()
                    });
                    if view == ViewId::Chat && self.nav.current().active_thread_id.is_none() {
                        self.refresh_creation_preflight();
                    }
                }
            }
            NavAction::OpenThread(thread_id) => {
                let old_key = self.composer_key();
                let record = self.threads.iter().find(|t| t.id == thread_id);
                let task_id = record.and_then(|t| t.source_task_id.clone());
                if let Some(thread) = record {
                    self.active_workspace_id = Some(thread.effective_project_id().to_string());
                    self.sync_active_explorer_dir();
                }
                if task_id.is_some() {
                    self.shell_ui.task_conversation_open = true;
                }
                if let Some(rt) = self.thread_runtime_by_id.get_mut(&thread_id) {
                    rt.unread = false;
                }
                let clear_manual_unread = self
                    .threads
                    .iter_mut()
                    .find(|thread| thread.id == thread_id)
                    .is_some_and(|thread| std::mem::take(&mut thread.unread));
                if clear_manual_unread {
                    self.bump_threads_rev();
                    if let Some(workspace_id) = self.workspace_for_thread(&thread_id) {
                        let _ = self.send_ws_request(
                            &workspace_id,
                            "thread/unread/set",
                            json!({ "threadId": thread_id, "unread": false }),
                            false,
                        );
                    }
                }
                if self.route().view == ViewId::Task
                    && task_id.is_some()
                    && self.route().active_task_id == task_id
                    && self.route().active_thread_id.is_none()
                {
                    // Hydrating the initial conversation completes the existing task location.
                    let mut snapshot = self.route().clone();
                    snapshot.active_thread_id = Some(thread_id.clone());
                    self.nav.replace_current(snapshot);
                } else {
                    self.nav.update(NavigationPatch {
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
                let new_key = self.composer_key();
                let draft_persisted = self.sync_composer_edit_across_switch(&old_key, &new_key);
                let target_changed = self.nav.current().active_thread_id != prev_tid
                    || self.active_workspace_id != prev_ws;
                if draft_persisted {
                    already_persisted = true;
                } else if !self.scene_mode && self.window_mode == WindowMode::Main && target_changed
                {
                    self.persist_state();
                    already_persisted = true;
                }
                let needs_hydrate = self
                    .thread_runtime_by_id
                    .get(&thread_id)
                    .is_none_or(|rt| (!rt.hydrated || rt.transcript_only) && !rt.hydrating);
                let is_non_draft = self
                    .threads
                    .iter()
                    .find(|t| t.id == thread_id)
                    .is_some_and(|t| !t.draft);
                if needs_hydrate && is_non_draft {
                    self.dispatch(Action::Chat(ChatAction::HydrateThread(thread_id)));
                } else if is_non_draft
                    && let Some(ws_id) = self.workspace_for_thread(&thread_id)
                    && self.is_workspace_ws_connected(&ws_id)
                    && !self.is_thread_subscribed(&ws_id, &thread_id)
                {
                    self.resume_thread_on_ws(&ws_id, &thread_id);
                }
            }
            NavAction::OpenNewChat { workspace_id } => {
                let old_key = self.composer_key();
                if let Some(ws_id) = workspace_id {
                    self.active_workspace_id = Some(ws_id.clone());
                    self.landing_workspace_id = Some(ws_id);
                    self.sync_active_explorer_dir();
                }
                self.nav.update(NavigationPatch {
                    view: Some(ViewId::Chat),
                    active_task_id: Some(None),
                    active_thread_id: Some(None),
                    ..Default::default()
                });
                let new_key = self.composer_key();
                self.sync_composer_edit_across_switch(&old_key, &new_key);
                self.refresh_creation_preflight();
            }
            NavAction::OpenTask(task_id) => {
                let old_key = self.composer_key();
                if let Some(summary) = self.tasks.iter().find(|task| task.id == task_id) {
                    self.active_workspace_id = Some(summary.workspace_id.clone());
                    self.sync_active_explorer_dir();
                }
                let selected = self
                    .active_thread()
                    .filter(|thread| thread.source_task_id.as_deref() == Some(task_id.as_str()))
                    .map(|thread| thread.id.clone());
                if self
                    .active_task
                    .as_ref()
                    .is_some_and(|t| t.summary.id != task_id)
                {
                    self.active_task = None;
                }
                self.nav.update(NavigationPatch {
                    view: Some(ViewId::Task),
                    active_task_id: Some(Some(task_id.clone())),
                    active_thread_id: Some(selected),
                    ..Default::default()
                });
                self.sync_composer_edit_across_switch(&old_key, &self.composer_key());
                if let Some(ws_id) = self.active_workspace_id.clone() {
                    self.send_task_ws(&ws_id, "task/read", json!({ "taskId": task_id }));
                }
            }
            NavAction::OpenSettings(page) => {
                let canonical = page.map(SettingsPageId::canonical);
                self.nav.update(NavigationPatch {
                    view: Some(ViewId::Settings),
                    settings_page: canonical,
                    settings_tab: Some(None),
                    settings_section: Some(None),
                    new_provider_intent: Some(false),
                    ..Default::default()
                });
                if canonical == Some(SettingsPageId::ToolAccess) {
                    self.bootstrap_active_workspace_tool_access();
                } else if canonical == Some(SettingsPageId::Subagents) {
                    self.sync_active_workspace_agent_profiles();
                    self.refresh_active_workspace_agent_profiles();
                } else if canonical == Some(SettingsPageId::ProfileMemory) {
                    self.sync_active_workspace_memories();
                    self.refresh_active_workspace_memories();
                } else if canonical == Some(SettingsPageId::Backup) {
                    self.refresh_active_workspace_backups();
                } else if canonical == Some(SettingsPageId::RemoteAccess)
                    && self.remote_access.running
                {
                    self.send_native(NativeCommand::RefreshRemoteAccessTrustedDevices);
                }
            }
            NavAction::OpenSettingsIntent {
                page,
                tab,
                section,
                new_provider,
            } => {
                let canonical = page.canonical();
                self.nav.update(NavigationPatch {
                    view: Some(ViewId::Settings),
                    settings_page: Some(canonical),
                    settings_tab: Some(tab),
                    settings_section: Some(section),
                    new_provider_intent: Some(new_provider),
                    ..Default::default()
                });
                if canonical == SettingsPageId::ToolAccess {
                    self.bootstrap_active_workspace_tool_access();
                } else if canonical == SettingsPageId::Subagents {
                    self.sync_active_workspace_agent_profiles();
                    self.refresh_active_workspace_agent_profiles();
                } else if canonical == SettingsPageId::ProfileMemory {
                    self.sync_active_workspace_memories();
                    self.refresh_active_workspace_memories();
                } else if canonical == SettingsPageId::Backup {
                    self.refresh_active_workspace_backups();
                } else if canonical == SettingsPageId::RemoteAccess && self.remote_access.running {
                    self.send_native(NativeCommand::RefreshRemoteAccessTrustedDevices);
                }
            }
            NavAction::SelectWorkspace(workspace_id) => {
                if prev_view == ViewId::Task && prev_ws.as_ref() != Some(&workspace_id) {
                    let old_key = self.composer_key();
                    self.nav.update(NavigationPatch {
                        active_task_id: Some(None),
                        active_thread_id: Some(None),
                        ..Default::default()
                    });
                    self.active_task = None;
                    self.sync_composer_edit_across_switch(&old_key, &self.composer_key());
                    if self.is_workspace_ws_connected(&workspace_id) {
                        self.send_task_ws(&workspace_id, "task/list", json!({}));
                    }
                }
                self.active_workspace_id = Some(workspace_id);
                self.sync_active_explorer_dir();
                self.refresh_creation_preflight();
            }
            NavAction::GoBack => {
                let old_key = self.composer_key();
                if self.nav.go_back() {
                    let new_key = self.composer_key();
                    self.sync_composer_edit_across_switch(&old_key, &new_key);
                    self.refresh_creation_preflight_if_creation_route();
                }
            }
            NavAction::GoForward => {
                let old_key = self.composer_key();
                if self.nav.go_forward() {
                    let new_key = self.composer_key();
                    self.sync_composer_edit_across_switch(&old_key, &new_key);
                    self.refresh_creation_preflight_if_creation_route();
                }
            }
            NavAction::ExitSettings => {
                let old_key = self.composer_key();
                if self.nav.go_back_to_non_settings() {
                    let new_key = self.composer_key();
                    self.sync_composer_edit_across_switch(&old_key, &new_key);
                    self.refresh_creation_preflight_if_creation_route();
                }
            }
            NavAction::Replace(snapshot) => {
                let old_key = self.composer_key();
                self.nav.replace_current(snapshot);
                let new_key = self.composer_key();
                self.sync_composer_edit_across_switch(&old_key, &new_key);
                self.refresh_creation_preflight_if_creation_route();
            }
        }

        // History and direct session links can restore a chat or task whose workspace or details
        // are no longer active.
        if restore_task && let Some(tid) = self.route().active_thread_id.clone() {
            if let Some(workspace_id) = self.workspace_for_thread(&tid)
                && self.active_workspace_id.as_deref() != Some(workspace_id.as_str())
            {
                self.active_workspace_id = Some(workspace_id);
                self.sync_active_explorer_dir();
            }
            if !is_open_thread {
                let needs_hydrate = self
                    .thread_runtime_by_id
                    .get(&tid)
                    .is_none_or(|rt| (!rt.hydrated || rt.transcript_only) && !rt.hydrating);
                let is_non_draft = self
                    .threads
                    .iter()
                    .find(|t| t.id == tid)
                    .is_some_and(|t| !t.draft);
                if needs_hydrate && is_non_draft {
                    self.dispatch(Action::Chat(ChatAction::HydrateThread(tid)));
                } else if is_non_draft
                    && let Some(ws_id) = self.workspace_for_thread(&tid)
                    && self.is_workspace_ws_connected(&ws_id)
                    && !self.is_thread_subscribed(&ws_id, &tid)
                {
                    self.resume_thread_on_ws(&ws_id, &tid);
                }
            }
        }
        if restore_task
            && self.route().view == ViewId::Task
            && let Some(id) = self.route().active_task_id.clone()
            && self
                .active_task
                .as_ref()
                .is_none_or(|task| task.summary.id != id)
            && let Some(workspace_id) = self
                .tasks
                .iter()
                .find(|task| task.id == id)
                .map(|task| task.workspace_id.clone())
                .or_else(|| self.active_workspace_id.clone())
        {
            self.active_workspace_id = Some(workspace_id.clone());
            self.sync_active_explorer_dir();
            self.send_task_ws(&workspace_id, "task/read", json!({ "taskId": id }));
        }
        if self.route().view == ViewId::Settings
            && self.route().settings_page.canonical() == SettingsPageId::Models
        {
            self.ensure_provider_management_workspace();
        }
        if self.settings_ui.conversation_import.is_some() && !conversation_import::is_current(self)
        {
            self.settings_ui.conversation_import = None;
        }
        if self.active_workspace_id != prev_ws {
            self.clear_mcp_auth_drafts();
            self.sync_active_workspace_mcp_servers();
            self.sync_active_workspace_plugins();
            self.sync_active_workspace_skills();
            self.sync_active_workspace_agent_profiles();
            self.sync_active_workspace_memories();
            self.sync_active_workspace_backups();
            if let Some(ws_id) = self.active_workspace_id.clone() {
                self.ensure_workspace_server_started(&ws_id);
                if self.is_workspace_ws_connected(&ws_id) {
                    let loaded = self.workspace_runtime_by_id.get(&ws_id).is_some_and(|rt| {
                        rt.mcp_servers_loaded && rt.plugins_loaded && rt.skills_loaded
                    });
                    if !loaded
                        || (self.route().view == ViewId::Settings
                            && self.route().settings_page.canonical() == SettingsPageId::ToolAccess)
                    {
                        self.bootstrap_tool_access_catalogs(&ws_id);
                    }
                    let memories_loaded = self
                        .workspace_runtime_by_id
                        .get(&ws_id)
                        .is_some_and(|rt| rt.memories_loaded && rt.advanced_memories_loaded);
                    if !memories_loaded
                        || (self.route().view == ViewId::Settings
                            && self.route().settings_page.canonical()
                                == SettingsPageId::ProfileMemory)
                    {
                        self.refresh_workspace_memories(&ws_id);
                    }
                    if self.route().view == ViewId::Settings
                        && self.route().settings_page.canonical() == SettingsPageId::Subagents
                        && self.settings_ui.subagent_workspace_id.is_none()
                    {
                        self.refresh_active_workspace_agent_profiles();
                    }
                    if self.route().view == ViewId::Settings
                        && self.route().settings_page.canonical() == SettingsPageId::Backup
                    {
                        self.refresh_workspace_backups(&ws_id);
                    }
                }
            }
        }
        if self.active_workspace_id != prev_ws || self.landing_workspace_id != prev_landing {
            self.shared_dirty = true;
        }
        // Another thread, task, view, or settings page replaces the whole pane. Animating that
        // swap keeps long transcripts or full pages in motion (or dips shell opacity for one
        // frame); land it settled immediately (`dispatch_tx` on the triggering frame, with
        // `poll_app` as a fallback for non-handler navigations).
        if self.nav.current().view != prev_view
            || self.nav.current().active_thread_id != prev_tid
            || self.nav.current().active_task_id != prev_task_id
            || (self.nav.current().view == ViewId::Settings
                && self.nav.current().settings_page.canonical() != prev_settings_page)
        {
            crate::views::chat::comparison::ComparisonView::close(self);
            self.chat_ui.image_viewer.close();
            self.chat_ui.genui.close_popovers();
            self.settle_after_navigation = true;
        }
        if !already_persisted
            && !self.scene_mode
            && self.window_mode == WindowMode::Main
            && (self.nav.current().active_thread_id != prev_tid
                || self.active_workspace_id != prev_ws)
        {
            self.persist_state();
        }
    }

    fn reduce_shell(&mut self, action: ShellAction) {
        match action {
            ShellAction::SetWindowMode(mode) => self.window_mode = mode,
            ShellAction::ToggleSidebar => self.sidebar.toggle(),
            ShellAction::SetSidebarOpen(open) => self.sidebar.set_open(open),
            ShellAction::ToggleContextSidebar => {
                self.context_sidebar.toggle();
                self.sync_watched_explorer_scope();
                if self.context_sidebar.is_open() {
                    self.ensure_active_explorer_root_loaded();
                }
            }
            ShellAction::SetContextSidebarOpen(open) => {
                self.context_sidebar.set_open(open);
                self.sync_watched_explorer_scope();
                if open {
                    self.ensure_active_explorer_root_loaded();
                }
            }
            ShellAction::SetSidebarSearch(query) => {
                self.sidebar_search = query;
            }
            ShellAction::SetSidebarSectionOrder(order) => {
                self.desktop_settings.sidebar_section_order = order;
                self.bump_settings_rev();
                self.persist_state();
            }
            ShellAction::ToggleSidebarSectionCollapsed(section) => {
                if !self.collapsed_sidebar_sections.remove(&section) {
                    self.collapsed_sidebar_sections.insert(section);
                }
                self.persist_state();
            }
            ShellAction::ToggleWorkspaceCollapsed(ws_id) => {
                if !self.collapsed_workspace_ids.remove(&ws_id) {
                    self.collapsed_workspace_ids.insert(ws_id);
                }
                self.persist_state();
            }
            ShellAction::ReorderWorkspaces(order) => {
                self.workspace_order = order;
                self.bump_workspaces_rev();
                self.persist_state();
            }
            ShellAction::ToggleCommandPalette => {
                self.command_palette_open = !self.command_palette_open;
                self.command_palette_query.clear();
                self.command_palette_edit = TextEdit::new("");
                self.command_palette_edit.focused = self.command_palette_open;
                self.shell_ui.command_palette_selected = 0;
            }
            ShellAction::SetCommandPaletteOpen(open) => {
                self.command_palette_open = open;
                self.command_palette_query.clear();
                self.command_palette_edit = TextEdit::new("");
                self.command_palette_edit.focused = open;
                self.shell_ui.command_palette_selected = 0;
            }
            ShellAction::SetCommandPaletteQuery(query) => {
                self.command_palette_query = query;
            }
            ShellAction::ToggleQuickChat => {
                self.quick_chat_open = !self.quick_chat_open;
            }
            ShellAction::SetQuickChatOpen(open) => {
                self.quick_chat_open = open;
            }
            ShellAction::SetTheme(theme) => {
                if self.desktop_settings.theme != theme {
                    self.desktop_settings.theme = theme;
                    self.arm_theme_color_motion();
                    self.bump_settings_rev();
                    self.persist_state();
                }
            }
            ShellAction::PushToast {
                key,
                title,
                description,
                tone,
            } => {
                self.toasts.retain(|t| t.key != key);
                self.toasts.push(NotificationRecord {
                    key,
                    title,
                    description,
                    tone,
                    created_at_secs: self.wall_clock_secs(),
                    link: None,
                });
            }
            ShellAction::DismissToast(key) => {
                self.toasts.retain(|t| t.key != key);
            }
            ShellAction::CompleteOnboardingStep(step) => {
                self.onboarding.completed_steps.insert(step);
                self.bump_settings_rev();
                self.persist_state();
            }
            ShellAction::CompleteOnboarding => {
                self.onboarding.completed = true;
                self.onboarding.dismissed = false;
                self.shell_ui.reset_onboarding_transient();
                self.bump_settings_rev();
                self.persist_state();
            }
            ShellAction::SkipOnboarding => {
                self.onboarding.dismissed = true;
                self.onboarding.completed = false;
                self.shell_ui.reset_onboarding_transient();
                self.bump_settings_rev();
                self.persist_state();
            }
            ShellAction::OpenFilePreview(preview) => {
                self.pending_presentation_rpcs.clear();
                self.active_file_preview_request_id = None;
                let tab_path = preview.path.clone();
                let tab_title = preview.title.clone();
                self.active_file_preview = Some(*preview);
                let is_wide_preview = self
                    .active_file_preview
                    .as_ref()
                    .is_some_and(|p| p.spreadsheet.is_some() || p.presentation.is_some());
                if !is_wide_preview && !crate::views::shell::state::has_active_canvas_target(self) {
                    if let Some(preview) = self.active_file_preview.as_ref() {
                        self.shell_ui.open_file_previews.insert(
                            (preview.workspace_id.clone(), tab_path.clone()),
                            preview.clone(),
                        );
                    }
                    crate::views::shell::side_tabs::open_file_tab(self, tab_path, tab_title);
                }
                self.sync_preview_ui();
            }
            ShellAction::CloseFilePreview => {
                let closed = self
                    .active_file_preview
                    .as_ref()
                    .map(|p| (p.workspace_id.clone(), p.path.clone()));
                self.pending_presentation_rpcs.clear();
                self.active_file_preview_request_id = None;
                self.active_file_preview = None;
                self.shell_ui.preview_maximized = false;
                if let Some((closed_ws, path)) = closed {
                    self.shell_ui
                        .open_file_previews
                        .remove(&(closed_ws.clone(), path.clone()));
                    let other_ws_has_same_path = self
                        .shell_ui
                        .open_file_previews
                        .keys()
                        .any(|(_, p)| p == &path);
                    if !other_ws_has_same_path {
                        self.shell_ui.side_tabs.retain(|tab| {
                            !matches!(tab, crate::views::shell::side_tabs::SideTab::File { path: p, .. } if p == &path)
                        });
                    }
                    if matches!(&self.shell_ui.active_side_tab, Some(crate::views::shell::side_tabs::SideTab::File { path: p, .. }) if p == &path)
                    {
                        self.shell_ui.active_side_tab = self
                            .shell_ui
                            .side_tabs
                            .iter()
                            .rev()
                            .find(|tab| match tab {
                                crate::views::shell::side_tabs::SideTab::File {
                                    path: p, ..
                                } => self
                                    .shell_ui
                                    .open_file_previews
                                    .contains_key(&(closed_ws.clone(), p.clone())),
                                _ => true,
                            })
                            .cloned();
                        if let Some(crate::views::shell::side_tabs::SideTab::File {
                            path: next_path,
                            ..
                        }) = &self.shell_ui.active_side_tab
                        {
                            self.active_file_preview = self
                                .shell_ui
                                .open_file_previews
                                .get(&(closed_ws, next_path.clone()))
                                .cloned();
                        }
                    }
                }
                self.sync_preview_ui();
            }
            ShellAction::SetLandingWorkspace(ws_id) => {
                let old_key = self.composer_key();
                if let Some(ref id) = ws_id
                    && id != ONE_OFF_LANDING_SENTINEL
                {
                    self.ensure_workspace_server_started(id);
                }
                self.landing_workspace_id = ws_id;
                let new_key = self.composer_key();
                self.sync_composer_edit_across_switch(&old_key, &new_key);
                self.refresh_creation_preflight();
            }
            ShellAction::SelectLandingQuickChat => {
                let old_key = self.composer_key();
                let existing = self
                    .workspaces
                    .iter()
                    .find(|w| w.one_off_chat && !w.archived)
                    .map(|w| w.id.clone());
                if let Some(ref id) = existing {
                    self.ensure_workspace_server_started(id);
                }
                self.landing_workspace_id =
                    Some(existing.unwrap_or_else(|| ONE_OFF_LANDING_SENTINEL.to_string()));
                let new_key = self.composer_key();
                self.sync_composer_edit_across_switch(&old_key, &new_key);
                self.refresh_creation_preflight();
            }
            ShellAction::RequestExternalUrl(url) => {
                self.pending_external_url = Some(url);
            }
            ShellAction::ConfirmExternalUrl => {
                if let Some(url) = self.pending_external_url.take() {
                    self.send_native(NativeCommand::OpenExternalUrl(url));
                }
            }
            ShellAction::DismissExternalUrl => {
                self.pending_external_url = None;
            }
            ShellAction::OpenLmStudioStartModal(modal) => {
                self.lmstudio_start_modal = Some(modal);
                self.pending_lmstudio_start_rpc = None;
            }
            ShellAction::DismissLmStudioStartModal => {
                self.lmstudio_start_modal = None;
                self.pending_lmstudio_start_rpc = None;
            }
            ShellAction::RequestConfirmDialog(req) => {
                self.pending_confirm_dialog = Some(req);
            }
            ShellAction::ResolveConfirmDialog { id, confirmed } => {
                self.pending_confirm_dialog = None;
                if id.starts_with("launchable-open:") {
                    if let Some(path) = self.pending_launchable_open_path.take()
                        && confirmed
                    {
                        self.send_native(NativeCommand::OpenInDefaultApp {
                            path,
                            confirmed: true,
                        });
                    }
                } else if let Some(rest) = id.strip_prefix("window-close:")
                    && let Some((window_id, request_id)) = rest.split_once(':')
                {
                    self.send_native(NativeCommand::ResolveWindowClose {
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
                let ws_id = workspace_id
                    .or_else(|| self.resolve_management_workspace_id().map(str::to_string));
                let cwd = ws_id.as_deref().and_then(|id| self.workspace_path(id));
                match action {
                    CreationRepairAction::ConnectProvider { provider }
                    | CreationRepairAction::OpenProviderSettings { provider } => {
                        self.dispatch(Action::Navigate(NavAction::OpenSettingsIntent {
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
                                let _ = self.send_ws_typed(
                                    &ws,
                                    "cowork/provider/lmstudio/local/start",
                                    &params,
                                    false,
                                );
                            } else {
                                self.pending_lmstudio_start_rpc = None;
                                self.lmstudio_start_modal = Some(LmStudioStartModalState {
                                    workspace_id: ws,
                                    thread_id: self.nav.current().active_thread_id.clone(),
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
                            let _ = self.send_ws_typed(
                                &ws,
                                "cowork/provider/codexAppServer/status",
                                &params,
                                true,
                            );
                        }
                    }
                }
            }
            ShellAction::ZoomIn => self.zoom_in(),
            ShellAction::ZoomOut => self.zoom_out(),
            ShellAction::ResetZoom => self.reset_zoom(),
            ShellAction::OpenQuickChatWindow => {
                self.send_window(WindowCommand::OpenQuickChat);
            }
            ShellAction::ToggleQuickChatWindow => {
                self.send_window(WindowCommand::ToggleQuickChat);
            }
            ShellAction::OpenUtilityWindow => {
                self.send_window(WindowCommand::OpenUtility);
            }
            ShellAction::ToggleUtilityWindow => {
                self.send_window(WindowCommand::ToggleUtility);
            }
            ShellAction::SetShowMenuBar(show) => {
                self.desktop_settings.show_menu_bar = show;
                self.bump_settings_rev();
                self.persist_state();
            }
            ShellAction::ToggleShowMenuBar => {
                self.desktop_settings.show_menu_bar = !self.desktop_settings.show_menu_bar;
                self.bump_settings_rev();
                self.persist_state();
            }
            ShellAction::OpenAbout => {
                let version = crate::native::resolve_desktop_app_version();
                self.dispatch(Action::Shell(ShellAction::PushToast {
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
                if self.window_mode == WindowMode::Main {
                    self.apply_main_focus_nav(open_new_chat_workspace, open_thread_id);
                    self.send_window(WindowCommand::FocusMain {
                        open_new_chat_workspace: None,
                        open_thread_id: None,
                    });
                } else {
                    self.send_window(WindowCommand::FocusMain {
                        open_new_chat_workspace,
                        open_thread_id,
                    });
                }
            }
        }
    }

    /// Pins this popout window to its target chat without changing Main's navigation.
    pub fn bind_thread_window_if_needed(&mut self) -> bool {
        let Some(thread_id) = self.thread_window_target.clone() else {
            let had_binding = self.thread_window_bound_thread_id.is_some()
                || self.thread_window_bind_pending
                || self.nav.current().active_thread_id.is_some();
            if had_binding {
                self.thread_window_bound_thread_id = None;
                self.thread_window_bind_pending = false;
                self.nav = NavigationHistory::new(NavigationSnapshot::default());
                self.chat_ui.cancel_subagents_open = false;
                self.chat_ui.cancel_subagents_thread_id = None;
            }
            return had_binding;
        };
        let Some(thread) = self.threads.iter().find(|thread| thread.id == thread_id) else {
            self.thread_window_target = None;
            self.thread_window_bound_thread_id = None;
            self.thread_window_bind_pending = false;
            self.nav = NavigationHistory::new(NavigationSnapshot::default());
            self.chat_ui.cancel_subagents_open = false;
            self.chat_ui.cancel_subagents_thread_id = None;
            return true;
        };
        if self.thread_window_bound_thread_id.as_deref() == Some(thread_id.as_str())
            && self.nav.current().active_thread_id.as_deref() == Some(thread_id.as_str())
            && !self.thread_window_bind_pending
        {
            return false;
        }
        let snapshot = NavigationSnapshot {
            view: ViewId::Chat,
            active_thread_id: Some(thread_id.clone()),
            ..NavigationSnapshot::default()
        };
        self.nav = NavigationHistory::new(snapshot);
        // A retargeted window must not carry the previous chat's text into this chat's composer.
        let draft_text = self
            .composer_drafts
            .get(&thread_id)
            .map_or("", |draft| draft.text.as_str());
        self.composer_edit = TextEdit::new(draft_text);
        self.thread_window_bound_thread_id = Some(thread_id.clone());
        self.thread_window_bind_pending = false;
        if thread.unread {
            self.dispatch(Action::Chat(ChatAction::SetThreadUnread {
                thread_id,
                unread: false,
            }));
        }
        true
    }

    pub fn swap_shared_core(&mut self, other: &mut Self) {
        std::mem::swap(self, other);
        // Preserve per-window state across shared-core synchronization.
        std::mem::swap(&mut self.window_mode, &mut other.window_mode);
        std::mem::swap(
            &mut self.thread_window_bound_thread_id,
            &mut other.thread_window_bound_thread_id,
        );
        std::mem::swap(
            &mut self.thread_window_bind_pending,
            &mut other.thread_window_bind_pending,
        );
        std::mem::swap(&mut self.nav, &mut other.nav);
        #[cfg(debug_assertions)]
        std::mem::swap(&mut self.pending_dev_state, &mut other.pending_dev_state);
        std::mem::swap(&mut self.sidebar, &mut other.sidebar);
        std::mem::swap(&mut self.context_sidebar, &mut other.context_sidebar);
        std::mem::swap(&mut self.sidebar_search, &mut other.sidebar_search);
        std::mem::swap(
            &mut self.sidebar_search_edit,
            &mut other.sidebar_search_edit,
        );
        std::mem::swap(
            &mut self.command_palette_open,
            &mut other.command_palette_open,
        );
        std::mem::swap(
            &mut self.command_palette_query,
            &mut other.command_palette_query,
        );
        std::mem::swap(
            &mut self.command_palette_edit,
            &mut other.command_palette_edit,
        );
        std::mem::swap(&mut self.quick_chat_open, &mut other.quick_chat_open);
        std::mem::swap(&mut self.composer_edit, &mut other.composer_edit);
        std::mem::swap(
            &mut self.composer_sync_point,
            &mut other.composer_sync_point,
        );
        std::mem::swap(
            &mut self.pending_confirm_dialog,
            &mut other.pending_confirm_dialog,
        );
        std::mem::swap(
            &mut self.pending_launchable_open_path,
            &mut other.pending_launchable_open_path,
        );
        std::mem::swap(&mut self.chat_ui, &mut other.chat_ui);
        std::mem::swap(&mut self.settings_ui, &mut other.settings_ui);
        std::mem::swap(&mut self.shell_ui, &mut other.shell_ui);
        std::mem::swap(&mut self.scene_mode, &mut other.scene_mode);
        std::mem::swap(
            &mut self.pending_menu_command,
            &mut other.pending_menu_command,
        );
        std::mem::swap(
            &mut self.settle_after_navigation,
            &mut other.settle_after_navigation,
        );
        std::mem::swap(
            &mut self.pending_color_motion,
            &mut other.pending_color_motion,
        );
        std::mem::swap(
            &mut self.visual_bootstrapped,
            &mut other.visual_bootstrapped,
        );
        std::mem::swap(&mut self.now_secs, &mut other.now_secs);
        std::mem::swap(&mut self.app_elapsed_secs, &mut other.app_elapsed_secs);
        std::mem::swap(
            &mut self.last_reconciled_rekeyed_gen,
            &mut other.last_reconciled_rekeyed_gen,
        );
    }

    /// Starts this window's turn once the shared core has moved in: follows rekeyed chat ids and
    /// brings the composer up to date with a draft another window changed since this window's
    /// last turn. Returns `true` when the rekey changed state the other windows must repaint for.
    pub fn begin_window_turn(&mut self) -> bool {
        let rekeyed = self.reconcile_rekeyed_thread_ids();
        self.adopt_composer_draft_from_other_window();
        if self.chat_ui.cancel_subagents_open {
            let target_exists = self
                .chat_ui
                .cancel_subagents_thread_id
                .as_deref()
                .is_some_and(|tid| {
                    self.threads.iter().any(|t| t.id == tid)
                        || self
                            .pending_draft_threads_by_rpc_id
                            .values()
                            .any(|id| id == tid)
                });
            if !target_exists {
                self.chat_ui.cancel_subagents_open = false;
                self.chat_ui.cancel_subagents_thread_id = None;
            }
        }
        rekeyed
    }

    /// Ends this window's turn before the shared core moves out: remembers which shared draft
    /// the composer agrees with, so the next turn can tell another window's edit from its own.
    pub fn end_window_turn(&mut self) {
        let key = self.composer_key_cow();
        let text = self
            .composer_drafts
            .get(key.as_ref())
            .map_or("", |draft| draft.text.as_str());
        if self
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
        self.composer_sync_point = Some(point);
    }

    /// Windows share `composer_drafts`, but each keeps its own `composer_edit`. Typing mirrors
    /// the edit into the shared draft at once, so when that draft changed between this window's
    /// turns, another window edited (or sent and cleared) it, and that edit is the newest: show
    /// it here too. Otherwise this window would keep showing its older text, and its next save or
    /// keystroke would write that text back over the newer draft. A composer in the middle of an
    /// input-method composition keeps its text: the edit in progress under the user's fingers is
    /// the newest one.
    fn adopt_composer_draft_from_other_window(&mut self) -> bool {
        let Some(point) = self.composer_sync_point.as_ref() else {
            return false;
        };
        let key = self.composer_key_cow();
        let same_key = point.key == key.as_ref()
            || self.resolve_rekeyed_thread_id(&point.key).as_deref() == Some(key.as_ref());
        if !same_key || self.composer_edit.is_composing() {
            return false;
        }
        let shared = self
            .composer_drafts
            .get(key.as_ref())
            .map_or("", |draft| draft.text.as_str());
        if shared == point.text || shared == self.composer_edit.text {
            return false;
        }
        let shared = shared.to_owned();
        self.composer_edit.replace_text(shared);
        true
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
        match action {
            TaskAction::ListTasks { workspace_id } => {
                self.send_task_ws(&workspace_id, "task/list", json!({}));
            }
            TaskAction::ReadTask {
                workspace_id,
                task_id,
            } => {
                self.send_task_ws(&workspace_id, "task/read", json!({ "taskId": task_id }));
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
                        if self.shell_ui.task_create_open {
                            self.shell_ui
                                .ensure_task_create_idempotency_key(&workspace_id)
                        } else {
                            uuid::Uuid::new_v4().to_string()
                        }
                    });
                if self.shell_ui.task_create_open {
                    self.shell_ui.task_create_idempotency_key =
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
                    self.send_task_ws(&workspace_id, "task/create", Value::Object(params))
                {
                    self.pending_task_create_rpc = Some((req_id, workspace_id));
                    self.shell_ui.task_create_submitting = true;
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
                self.send_task_ws(&workspace_id, "task/updateBrief", Value::Object(params));
            }
            TaskAction::ResolveQuestions {
                workspace_id,
                task_id,
                expected_revision,
                answers,
            } => {
                let question_ids: Vec<String> =
                    answers.iter().map(|a| a.question_id.clone()).collect();
                let params = json!({
                    "taskId": task_id,
                    "expectedRevision": expected_revision,
                    "answers": answers,
                });
                if let Some(req_id) =
                    self.send_task_ws(&workspace_id, "task/questions/resolve", params)
                {
                    self.pending_task_questions_rpcs.insert(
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
                if let Some(req_id) = self.send_task_ws(
                    &workspace_id,
                    "task/artifact/read",
                    json!({ "taskId": task_id, "artifactId": artifact_id }),
                ) {
                    self.pending_task_artifact_rpcs.insert(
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
                if let Some(active) = self.active_task.as_mut()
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
                    self.request_artifact_version_preview(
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
                if let Some(req_id) = self.send_task_ws(
                    &workspace_id,
                    "task/artifact/version/accept",
                    Value::Object(params),
                ) {
                    self.pending_task_artifact_rpcs.insert(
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
                if let Some(req_id) = self.send_task_ws(
                    &workspace_id,
                    "task/artifact/version/restore",
                    Value::Object(params),
                ) {
                    self.pending_task_artifact_rpcs.insert(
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
                self.send_task_ws(&workspace_id, "task/thread/create", Value::Object(params));
            }
            TaskAction::AcceptTask {
                workspace_id,
                task_id,
                expected_revision,
            } => {
                self.send_task_ws(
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
                if let Some(req_id) = self.send_task_ws(
                    &workspace_id,
                    "task/requestChanges",
                    json!({
                        "taskId": task_id,
                        "expectedRevision": expected_revision,
                        "feedback": feedback,
                    }),
                ) {
                    self.pending_task_feedback_rpcs
                        .insert(req_id, (workspace_id.clone(), task_id.clone()));
                    self.shell_ui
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
                self.send_task_ws(&workspace_id, "task/cancel", Value::Object(params));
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
                self.send_task_ws(&workspace_id, "task/reopen", Value::Object(params));
            }
            TaskAction::RetryTask {
                workspace_id,
                task_id,
                expected_revision,
            } => {
                self.send_task_ws(
                    &workspace_id,
                    "task/retry",
                    json!({ "taskId": task_id, "expectedRevision": expected_revision }),
                );
            }
        }
    }
}
