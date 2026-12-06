//! Transient shell UI state and global shell keyboard shortcut handling.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use rune::{Key, KeyEvent, PointerPress, TextEdit, Tx};
use rune_kit::shell::{Reorder, ReorderLanding};

use crate::actions::{Action, ChatAction, NavAction, ShellAction};
use crate::motion::VelocityTracker;
use crate::router::ViewId;
use crate::state::{AppState, WindowMode};

/// Live OS accessibility & appearance signals sampled from `rune::Cx` during `root_view`
/// so views, reducers, and transaction helpers observe the exact same effective preferences.
#[derive(Clone, Debug, Default)]
pub struct OsAccessibilityMirror {
    pub reduced_motion: Cell<bool>,
    pub reduced_transparency: Cell<bool>,
    pub high_contrast: Cell<bool>,
    pub system_dark: Cell<Option<bool>>,
    system_dark_changed: Cell<bool>,
}

impl OsAccessibilityMirror {
    /// Synchronizes live OS accessibility flags and appearance from `rune::Cx`.
    pub fn sync(
        &self,
        reduced_motion: bool,
        reduced_transparency: bool,
        high_contrast: bool,
        system_dark: bool,
    ) {
        self.reduced_motion.set(reduced_motion);
        self.reduced_transparency.set(reduced_transparency);
        self.high_contrast.set(high_contrast);
        if let Some(prev) = self.system_dark.get()
            && prev != system_dark
        {
            self.system_dark_changed.set(true);
        }
        self.system_dark.set(Some(system_dark));
    }

    /// Consumes a recorded OS light/dark flip observed since the previous poll.
    pub fn take_system_dark_changed(&self) -> bool {
        self.system_dark_changed.replace(false)
    }

    /// True once `root_view` has rendered at least one frame against a live `rune::Cx`.
    pub fn has_presented(&self) -> bool {
        self.system_dark.get().is_some()
    }
}

/// Active context menu target for a workspace file explorer row.
#[derive(Clone, Debug)]
pub struct ExplorerContextMenu {
    pub workspace_id: String,
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    /// Pointer coordinates when triggered via secondary press (`None` when anchored to the row `...` button).
    pub point: Option<PointerPress>,
}

/// Pending destructive confirmation target before trashing a workspace file or directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingTrashEntry {
    pub workspace_id: String,
    pub path: String,
    pub name: String,
    pub is_dir: bool,
}

/// Deadline tracking an active split pane open/collapse spring using simulated `app_elapsed_secs`
/// when available (live app & benchmarks) or wall-clock `Instant` in headless `Runtime` tests.
#[derive(Clone, Copy, Debug)]
pub enum PaneAnimDeadline {
    ElapsedSecs(f64),
    WallClock(std::time::Instant),
}

impl PaneAnimDeadline {
    pub(crate) fn after(app_elapsed_secs: f64, duration_secs: f64) -> Self {
        if app_elapsed_secs > 0.0 {
            Self::ElapsedSecs(app_elapsed_secs + duration_secs)
        } else {
            Self::WallClock(
                std::time::Instant::now() + std::time::Duration::from_secs_f64(duration_secs),
            )
        }
    }

    pub(crate) fn is_active(self, app_elapsed_secs: f64) -> bool {
        match self {
            Self::ElapsedSecs(until) => app_elapsed_secs < until,
            Self::WallClock(until) => std::time::Instant::now() < until,
        }
    }
}

/// Per-frame rendered shell state mirrored via interior mutability during `views::shell::view`
/// so inline split-pane open/collapse springs, settled-closed unmounting, and route swaps stay
/// accurate on every commit (not only viewport resizes that fire `root.on_layout_tx`).
#[derive(Clone, Debug)]
pub struct ShellRenderMirror {
    pub last_route_view: Cell<Option<ViewId>>,
    pub sidebar_last_rendered_open: Cell<bool>,
    pub inspector_last_rendered_open: Cell<bool>,
    pub sidebar_anim_until: Cell<Option<PaneAnimDeadline>>,
    pub inspector_anim_until: Cell<Option<PaneAnimDeadline>>,
    /// Suppresses starting a split-pane spring on the next commit (set when a viewport resize
    /// crosses a breakpoint and `on_layout_tx` already requests `tx.instant()`).
    pub suppress_pane_anim_once: Cell<bool>,
}

impl Default for ShellRenderMirror {
    fn default() -> Self {
        Self {
            last_route_view: Cell::new(None),
            sidebar_last_rendered_open: Cell::new(true),
            inspector_last_rendered_open: Cell::new(false),
            sidebar_anim_until: Cell::new(None),
            inspector_anim_until: Cell::new(None),
            suppress_pane_anim_once: Cell::new(false),
        }
    }
}

/// The visible panel of a chat's Claude-style management menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThreadMenuPanel {
    #[default]
    Main,
    Projects,
    Sections,
}

/// Ephemeral UI state owned by `views/shell` (wired onto `AppState` when Step 2 integrates it).
#[derive(Clone)]
pub struct ShellUiState {
    pub viewport_width: f32,
    /// Thread usage, plus navigation and window actions when the title bar is crowded.
    pub toolbar_popover_open: bool,
    pub usage_more_details: bool,
    pub needs_input_only: bool,
    pub chats_expanded: bool,
    pub expanded_thread_workspaces: HashSet<String>,
    pub collapsed_thread_sections: HashSet<String>,
    pub renaming_thread_id: Option<String>,
    pub rename_edit: TextEdit,
    pub context_menu_thread_id: Option<String>,
    pub context_menu_anchor_key: Option<String>,
    pub context_menu_point: Option<PointerPress>,
    pub thread_menu_panel: ThreadMenuPanel,
    pub new_thread_section_thread_id: Option<String>,
    pub new_thread_section_edit: TextEdit,
    pub pending_delete_thread_id: Option<String>,
    pub search_overlay_open: bool,
    pub search_edit: TextEdit,
    pub search_selected: usize,
    pub search_workspace_filter: Option<String>,
    pub command_palette_selected: usize,
    pub sidebar_reorder: Reorder,
    pub onboarding_step: usize,
    pub onboarding_confirm_discard: bool,
    pub onboarding_expanded_provider: Option<String>,
    pub onboarding_api_key_edit: TextEdit,
    pub onboarding_api_key_revealed: bool,
    pub onboarding_oauth_code_edit: TextEdit,
    pub onboarding_lmstudio_url_edit: TextEdit,
    pub onboarding_open_select: Option<String>,
    pub onboarding_completion_error: Option<String>,
    pub selected_workflow_run_id: Option<String>,
    pub preview_maximized: bool,
    pub left_overlay_open: bool,
    pub right_overlay_open: bool,
    pub inline_toast_claims: HashMap<String, usize>,
    pub renaming_file_key: Option<(String, String)>,
    pub renaming_file_edit: TextEdit,
    pub renaming_file_error: Option<String>,
    pub file_context_menu: Option<ExplorerContextMenu>,
    pub pending_trash_entry: Option<PendingTrashEntry>,
    pub sidebar_resize_start_width: Option<f32>,
    pub inspector_resize_start_width: Option<f32>,
    pub sidebar_velocity: VelocityTracker,
    pub inspector_velocity: VelocityTracker,
    pub sidebar_rubber_band_width: Option<f32>,
    pub inspector_rubber_band_width: Option<f32>,
    pub os_accessibility: OsAccessibilityMirror,
    pub render_mirror: ShellRenderMirror,
    pub sidebar_reorder_rev: u64,
    pub menu_bar: super::menu_bar::MenuBarUiState,
}

impl ShellUiState {
    pub fn reset_onboarding_transient(&mut self) {
        self.onboarding_step = 0;
        self.onboarding_confirm_discard = false;
        self.onboarding_expanded_provider = None;
        self.onboarding_api_key_edit = TextEdit::new("");
        self.onboarding_api_key_revealed = false;
        self.onboarding_oauth_code_edit = TextEdit::new("");
        self.onboarding_lmstudio_url_edit = TextEdit::new("");
        self.onboarding_open_select = None;
        self.onboarding_completion_error = None;
    }
}

impl Default for ShellUiState {
    fn default() -> Self {
        Self {
            viewport_width: 1280.0,
            toolbar_popover_open: false,
            usage_more_details: false,
            needs_input_only: false,
            chats_expanded: false,
            expanded_thread_workspaces: HashSet::new(),
            collapsed_thread_sections: HashSet::new(),
            renaming_thread_id: None,
            rename_edit: TextEdit::new(""),
            context_menu_thread_id: None,
            context_menu_anchor_key: None,
            context_menu_point: None,
            thread_menu_panel: ThreadMenuPanel::Main,
            new_thread_section_thread_id: None,
            new_thread_section_edit: TextEdit::new(""),
            pending_delete_thread_id: None,
            search_overlay_open: false,
            search_edit: TextEdit::new(""),
            search_selected: 0,
            search_workspace_filter: None,
            command_palette_selected: 0,
            sidebar_reorder: Reorder::new()
                .gap(2.0)
                .landing(ReorderLanding::HalfRow)
                .cancel_outside_x(72.0),
            onboarding_step: 0,
            onboarding_confirm_discard: false,
            onboarding_expanded_provider: None,
            onboarding_api_key_edit: TextEdit::new(""),
            onboarding_api_key_revealed: false,
            onboarding_oauth_code_edit: TextEdit::new(""),
            onboarding_lmstudio_url_edit: TextEdit::new(""),
            onboarding_open_select: None,
            onboarding_completion_error: None,
            selected_workflow_run_id: None,
            preview_maximized: false,
            left_overlay_open: false,
            right_overlay_open: false,
            inline_toast_claims: HashMap::new(),
            renaming_file_key: None,
            renaming_file_edit: TextEdit::new(""),
            renaming_file_error: None,
            file_context_menu: None,
            pending_trash_entry: None,
            sidebar_resize_start_width: None,
            inspector_resize_start_width: None,
            sidebar_velocity: VelocityTracker::new(),
            inspector_velocity: VelocityTracker::new(),
            sidebar_rubber_band_width: None,
            inspector_rubber_band_width: None,
            os_accessibility: OsAccessibilityMirror::default(),
            render_mirror: ShellRenderMirror::default(),
            sidebar_reorder_rev: 0,
            menu_bar: super::menu_bar::MenuBarUiState::default(),
        }
    }
}

/// True when the active right rail renders as an overlay drawer.
pub(crate) fn right_rail_uses_overlay(s: &AppState) -> bool {
    s.shell_ui.viewport_width < super::helpers::NARROW_BREAKPOINT
}

/// True when the narrow right overlay drawer should be visible.
pub(crate) fn is_right_overlay_visible(s: &AppState) -> bool {
    s.shell_ui.right_overlay_open
}

/// Toggles the right inspector rail.
pub(crate) fn toggle_right_inspector(s: &mut AppState) {
    if right_rail_uses_overlay(s) {
        let next_open = !is_right_overlay_visible(s);
        s.shell_ui.right_overlay_open = next_open;
        if next_open {
            s.shell_ui.left_overlay_open = false;
        }
    } else {
        s.dispatch(Action::Shell(ShellAction::ToggleContextSidebar));
    }
}

impl std::fmt::Debug for ShellUiState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShellUiState")
            .field("viewport_width", &self.viewport_width)
            .field("toolbar_popover_open", &self.toolbar_popover_open)
            .field("needs_input_only", &self.needs_input_only)
            .field("renaming_thread_id", &self.renaming_thread_id)
            .field("search_overlay_open", &self.search_overlay_open)
            .field("onboarding_step", &self.onboarding_step)
            .field("menu_bar", &self.menu_bar)
            .finish()
    }
}

/// True when a blocking modal, dialog, onboarding step, or popup overlay (excluding the
/// application menu bar) is currently active.
pub(crate) fn any_non_menu_overlay_open(s: &AppState) -> bool {
    s.command_palette_open
        || s.chat_ui.image_viewer.is_open()
        || s.shell_ui.search_overlay_open
        || super::overlays::is_onboarding_visible(s)
        || s.lmstudio_start_modal.is_some()
        || s.pending_external_url.is_some()
        || s.pending_confirm_dialog.is_some()
        || s.shell_ui.pending_delete_thread_id.is_some()
        || s.shell_ui.pending_trash_entry.is_some()
        || s.shell_ui.selected_workflow_run_id.is_some()
        || s.shell_ui.context_menu_thread_id.is_some()
        || s.shell_ui.new_thread_section_thread_id.is_some()
        || s.shell_ui.file_context_menu.is_some()
        || s.shell_ui.toolbar_popover_open
        || s.shell_ui.onboarding_confirm_discard
        || s.agent_viewer.is_some()
        || (s.chat_ui.cancel_subagents_open
            && s.chat_ui
                .cancel_subagents_thread_id
                .as_deref()
                .is_some_and(|id| s.threads.iter().any(|t| t.id == id)))
}

/// Starts inline renaming for a chat and seeds the editor with its current title.
pub(crate) fn begin_thread_rename(s: &mut AppState, thread_id: String) {
    let Some(thread) = s.threads.iter().find(|thread| thread.id == thread_id) else {
        return;
    };
    let title = if thread.title.trim().is_empty() {
        "Untitled chat".to_string()
    } else {
        thread.title.clone()
    };
    s.shell_ui.renaming_thread_id = Some(thread_id);
    s.shell_ui.rename_edit.replace_text(&title);
    s.shell_ui.rename_edit.focused = true;
}

/// Global keyboard dispatcher for shell shortcuts (`Cmd/Ctrl+K`, `Cmd/Ctrl+Shift+B`, `Cmd/Ctrl+.`, `Escape`).
pub fn handle_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let handled = handle_key_inner(s, ev, tx);
    s.take_navigation_settle(tx);
    handled
}

fn handle_thread_menu_shortcut(s: &mut AppState, ev: &KeyEvent) -> bool {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    let Some(thread_id) = s.shell_ui.context_menu_thread_id.clone() else {
        return false;
    };
    let Key::Text(key) = &ev.key else {
        return false;
    };
    let Some(action) = (match key.to_ascii_lowercase().as_str() {
        "u" => Some(Action::Chat(ChatAction::SetThreadUnread {
            thread_id,
            unread: true,
        })),
        "p" => {
            let pinned = s
                .threads
                .iter()
                .find(|thread| thread.id == thread_id)
                .is_some_and(|thread| thread.pinned);
            Some(Action::Chat(ChatAction::SetThreadPinned {
                thread_id,
                pinned: !pinned,
            }))
        }
        "a" => Some(Action::Chat(ChatAction::ArchiveThread(thread_id))),
        "d" => {
            s.shell_ui.context_menu_thread_id = None;
            s.shell_ui.context_menu_anchor_key = None;
            s.shell_ui.context_menu_point = None;
            s.shell_ui.thread_menu_panel = ThreadMenuPanel::Main;
            s.shell_ui.pending_delete_thread_id = Some(thread_id);
            return true;
        }
        "r" => {
            s.shell_ui.context_menu_thread_id = None;
            s.shell_ui.context_menu_anchor_key = None;
            s.shell_ui.context_menu_point = None;
            s.shell_ui.thread_menu_panel = ThreadMenuPanel::Main;
            begin_thread_rename(s, thread_id);
            return true;
        }
        _ => None,
    }) else {
        return false;
    };
    s.shell_ui.context_menu_thread_id = None;
    s.shell_ui.context_menu_anchor_key = None;
    s.shell_ui.context_menu_point = None;
    s.shell_ui.thread_menu_panel = ThreadMenuPanel::Main;
    s.dispatch(action);
    true
}

fn handle_key_inner(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if handle_thread_menu_shortcut(s, ev) {
        return true;
    }
    if s.window_mode == WindowMode::Main
        && (rune_kit::shell::is_sidebar_toggle(ev)
            || (ev.is_command('b') && !ev.mods.shift && !ev.mods.alt))
    {
        if s.shell_ui.menu_bar.is_active() || s.shell_ui.menu_bar.temp_revealed {
            super::menu_bar::dismiss_menu_bar(s, tx, false);
        }
        if s.shell_ui.viewport_width < super::helpers::NARROW_BREAKPOINT {
            if s.route().view == ViewId::Settings {
                s.settings_ui.mobile_nav_open = !s.settings_ui.mobile_nav_open;
                if s.settings_ui.mobile_nav_open {
                    s.shell_ui.right_overlay_open = false;
                }
            } else {
                s.shell_ui.left_overlay_open = !s.shell_ui.left_overlay_open;
                if s.shell_ui.left_overlay_open {
                    s.shell_ui.right_overlay_open = false;
                }
            }
        } else if s.route().view != ViewId::Settings {
            s.dispatch(Action::Shell(ShellAction::ToggleSidebar));
        }
        return true;
    }

    if s.window_mode == WindowMode::Main && ev.is_command('k') && !ev.mods.alt && !ev.mods.shift {
        if s.shell_ui.menu_bar.is_active() || s.shell_ui.menu_bar.temp_revealed {
            super::menu_bar::dismiss_menu_bar(s, tx, false);
        }
        super::palette::toggle_command_palette(s);
        return true;
    }

    if s.window_mode == WindowMode::Main && ev.is_command('f') && ev.mods.shift && !ev.mods.alt {
        if s.shell_ui.menu_bar.is_active() || s.shell_ui.menu_bar.temp_revealed {
            super::menu_bar::dismiss_menu_bar(s, tx, false);
        }
        let opening = !s.shell_ui.search_overlay_open;
        s.shell_ui.search_overlay_open = opening;
        s.shell_ui.search_selected = 0;
        s.shell_ui.search_edit.focused = opening;
        return true;
    }

    if s.window_mode == WindowMode::Main && s.command_palette_open {
        match ev.key {
            Key::Up => {
                s.shell_ui.command_palette_selected =
                    s.shell_ui.command_palette_selected.saturating_sub(1);
                return true;
            }
            Key::Down => {
                let query = s.command_palette_query.trim().to_lowercase();
                let items = super::palette::collect_palette_items(s, &query);
                if !items.is_empty() {
                    let max_idx = items.len().saturating_sub(1);
                    s.shell_ui.command_palette_selected =
                        (s.shell_ui.command_palette_selected + 1).min(max_idx);
                }
                return true;
            }
            Key::Enter => {
                let query = s.command_palette_query.trim().to_lowercase();
                let items = super::palette::collect_palette_items(s, &query);
                let max_idx = items.len().saturating_sub(1);
                if let Some(item) = items.get(s.shell_ui.command_palette_selected.min(max_idx)) {
                    let act = item.action.clone();
                    super::palette::close_command_palette(s);
                    s.dispatch(act);
                }
                return true;
            }
            _ => {}
        }
    }

    if s.window_mode == WindowMode::Main && s.shell_ui.search_overlay_open {
        let quick_slot = if !ev.mods.alt && !ev.mods.shift {
            ['1', '2', '3', '4', '5', '6', '7', '8', '9']
                .into_iter()
                .position(|digit| ev.is_command(digit))
        } else {
            None
        };
        if let Some(slot) = quick_slot {
            let items = super::overlays::collect_search_overlay_items(s);
            if let Some(item) = items.get(slot) {
                s.shell_ui.search_overlay_open = false;
                s.shell_ui.search_selected = 0;
                s.dispatch(item.action.clone());
                return true;
            }
        }
        match ev.key {
            Key::Up => {
                s.shell_ui.search_selected = s.shell_ui.search_selected.saturating_sub(1);
                return true;
            }
            Key::Down => {
                let items = super::overlays::collect_search_overlay_items(s);
                if !items.is_empty() {
                    let max_idx = items.len().saturating_sub(1);
                    s.shell_ui.search_selected = (s.shell_ui.search_selected + 1).min(max_idx);
                }
                return true;
            }
            Key::Enter => {
                let items = super::overlays::collect_search_overlay_items(s);
                let max_idx = items.len().saturating_sub(1);
                if let Some(item) = items.get(s.shell_ui.search_selected.min(max_idx)) {
                    s.shell_ui.search_overlay_open = false;
                    s.shell_ui.search_selected = 0;
                    s.dispatch(item.action.clone());
                }
                return true;
            }
            _ => {}
        }
    }

    if s.window_mode == WindowMode::Main && ev.is_command('i') && ev.mods.alt {
        toggle_right_inspector(s);
        return true;
    }

    if (ev.is_command('=') || ev.is_command('+')) && !ev.mods.alt {
        s.dispatch(Action::Shell(ShellAction::ZoomIn));
        return true;
    }

    if ev.is_command('-') && !ev.mods.alt {
        s.dispatch(Action::Shell(ShellAction::ZoomOut));
        return true;
    }

    if ev.is_command('0') && !ev.mods.alt && !ev.mods.shift {
        s.dispatch(Action::Shell(ShellAction::ResetZoom));
        return true;
    }

    if matches!(s.window_mode, WindowMode::Main | WindowMode::QuickChat)
        && ev.is_command('n')
        && !ev.mods.shift
        && !ev.mods.alt
    {
        let ws = s.active_workspace_id.clone();
        s.dispatch(Action::Navigate(NavAction::OpenNewChat {
            workspace_id: ws,
        }));
        return true;
    }

    if s.window_mode == WindowMode::Main && ev.is_command(',') && !ev.mods.shift {
        s.dispatch(Action::Navigate(NavAction::OpenSettings(None)));
        return true;
    }

    if ev.is_command('.')
        && let Some(thread_id) = s.route().active_thread_id.clone()
        && let Some(rt) = s.thread_runtime_by_id.get(&thread_id)
        && (rt.streaming || rt.pending_turn_count > 0 || rt.active_turn_id.is_some())
    {
        s.dispatch(Action::Chat(ChatAction::CancelTurn {
            thread_id,
            include_subagents: true,
        }));
        return true;
    }

    if super::menu_bar::handle_key(s, ev, tx) {
        return true;
    }

    if ev.key == Key::Escape {
        let reading_comparison = s.chat_ui.comparison.is_some();
        if handle_escape(s) {
            if reading_comparison && s.chat_ui.comparison.is_none() {
                tx.settle();
            }
            return true;
        }
        if matches!(
            s.window_mode,
            WindowMode::QuickChat | WindowMode::Utility | WindowMode::Thread
        ) {
            tx.close_window();
            return true;
        }
        return false;
    }

    if route_active_presentation_key(s, ev, tx) {
        return true;
    }

    false
}

fn has_blocking_overlay_or_focused_input(s: &AppState) -> bool {
    s.command_palette_open
        || s.chat_ui.image_viewer.is_open()
        || s.shell_ui.search_overlay_open
        || super::overlays::is_onboarding_visible(s)
        || s.lmstudio_start_modal.is_some()
        || s.pending_external_url.is_some()
        || s.pending_confirm_dialog.is_some()
        || s.shell_ui.pending_delete_thread_id.is_some()
        || s.shell_ui.pending_trash_entry.is_some()
        || s.shell_ui.selected_workflow_run_id.is_some()
        || s.shell_ui.context_menu_thread_id.is_some()
        || s.shell_ui.new_thread_section_thread_id.is_some()
        || s.shell_ui.file_context_menu.is_some()
        || s.shell_ui.toolbar_popover_open
        || s.shell_ui.renaming_thread_id.is_some()
        || s.shell_ui.renaming_file_key.is_some()
        || s.shell_ui.left_overlay_open
        || (s.route().view == ViewId::Settings && s.settings_ui.mobile_nav_open)
        || s.shell_ui.right_overlay_open
        || s.shell_ui.onboarding_confirm_discard
        || s.agent_viewer.is_some()
        || (s.chat_ui.cancel_subagents_open
            && s.chat_ui
                .cancel_subagents_thread_id
                .as_deref()
                .is_some_and(|id| s.threads.iter().any(|t| t.id == id)))
        || s.chat_ui.reasoning_open
        || s.chat_ui.landing_target_open
        || s.chat_ui.model_combobox.is_open()
        || s.chat_ui.model_picker_search.focused
        || s.chat_ui.active_citation_popover.is_some()
        || s.chat_ui.active_mention_popover.is_some()
        || s.composer_edit.focused
        || s.sidebar_search_edit.focused
        || s.command_palette_edit.focused
        || s.shell_ui.search_edit.focused
        || s.shell_ui.rename_edit.focused
        || s.shell_ui.renaming_file_edit.focused
        || s.chat_ui.ask_text_edits.values().any(|e| e.focused)
}

fn is_inline_presentation_preview_visible(s: &AppState) -> bool {
    if s.window_mode != WindowMode::Main || s.route().view == ViewId::Settings {
        return false;
    }
    if let Some(ws_id) = s.active_workspace_id.as_deref()
        && let Some(rt) = s.workspace_runtime_by_id.get(ws_id)
        && !matches!(
            rt.server_state,
            crate::state::ServerLifecycleState::Running { .. }
        )
    {
        return false;
    }
    true
}

fn route_active_presentation_key(s: &mut AppState, ev: &KeyEvent, tx: &Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    // `pptx-preview-root`'s `.on_key` handles slide navigation directly when focus is inside the deck.
    if tx
        .focused()
        .is_some_and(|key| key == "pptx-preview-root" || key.starts_with("pptx-"))
    {
        return false;
    }
    if has_blocking_overlay_or_focused_input(s) || !is_inline_presentation_preview_visible(s) {
        return false;
    }
    let Some(preview) = s.active_file_preview.as_ref() else {
        return false;
    };
    if preview.error.is_some() {
        return false;
    }
    let Some(presentation) = preview.presentation.as_deref() else {
        return false;
    };
    if presentation.loading
        || presentation.error_message.is_some()
        || presentation.slides.is_empty()
    {
        return false;
    }
    s.preview_ui
        .handle_presentation_key(&ev.key, presentation.slides.len())
}

/// Resolves the shared Settings return action for the sidebar button and Escape.
pub(crate) fn settings_back_action(_s: &AppState) -> NavAction {
    NavAction::ExitSettings
}

/// Dismisses the highest-precedence overlay, preview, or modal route cleanly.
pub fn handle_escape(s: &mut AppState) -> bool {
    if s.command_palette_open {
        super::palette::close_command_palette(s);
        return true;
    }
    if s.window_mode == WindowMode::Main && s.shell_ui.search_overlay_open {
        s.shell_ui.search_overlay_open = false;
        s.shell_ui.search_selected = 0;
        return true;
    }
    if s.shell_ui.pending_delete_thread_id.is_some() {
        s.shell_ui.pending_delete_thread_id = None;
        return true;
    }
    if s.shell_ui.pending_trash_entry.is_some() {
        s.shell_ui.pending_trash_entry = None;
        return true;
    }
    if s.shell_ui.new_thread_section_thread_id.is_some() {
        s.shell_ui.new_thread_section_thread_id = None;
        return true;
    }
    if s.shell_ui.context_menu_thread_id.is_some() {
        if s.shell_ui.thread_menu_panel != ThreadMenuPanel::Main {
            s.shell_ui.thread_menu_panel = ThreadMenuPanel::Main;
        } else {
            s.shell_ui.context_menu_thread_id = None;
            s.shell_ui.context_menu_anchor_key = None;
            s.shell_ui.context_menu_point = None;
        }
        return true;
    }
    if s.shell_ui.file_context_menu.is_some() {
        s.shell_ui.file_context_menu = None;
        return true;
    }
    if s.shell_ui.toolbar_popover_open {
        s.shell_ui.toolbar_popover_open = false;
        return true;
    }
    if s.shell_ui.selected_workflow_run_id.is_some() {
        s.shell_ui.selected_workflow_run_id = None;
        return true;
    }
    if s.shell_ui.renaming_thread_id.is_some() {
        s.shell_ui.renaming_thread_id = None;
        return true;
    }
    if s.shell_ui.renaming_file_key.is_some() {
        s.shell_ui.renaming_file_key = None;
        s.shell_ui.renaming_file_error = None;
        return true;
    }
    if s.pending_confirm_dialog.is_some() {
        if let Some(req) = s.pending_confirm_dialog.clone() {
            s.dispatch(Action::Shell(ShellAction::ResolveConfirmDialog {
                id: req.id,
                confirmed: false,
            }));
        }
        return true;
    }
    if s.pending_external_url.is_some() {
        s.dispatch(Action::Shell(ShellAction::DismissExternalUrl));
        return true;
    }
    if s.lmstudio_start_modal.is_some() {
        s.dispatch(Action::Shell(ShellAction::DismissLmStudioStartModal));
        return true;
    }
    if s.shell_ui.onboarding_open_select.is_some() {
        s.shell_ui.onboarding_open_select = None;
        return true;
    }
    if s.shell_ui.onboarding_confirm_discard {
        s.shell_ui.onboarding_confirm_discard = false;
        return true;
    }
    if s.shell_ui.left_overlay_open
        || (s.route().view == ViewId::Settings && s.settings_ui.mobile_nav_open)
        || s.shell_ui.right_overlay_open
    {
        s.shell_ui.left_overlay_open = false;
        s.settings_ui.mobile_nav_open = false;
        s.shell_ui.right_overlay_open = false;
        return true;
    }
    if s.chat_ui.cancel_subagents_open {
        s.chat_ui.cancel_subagents_open = false;
        s.chat_ui.cancel_subagents_thread_id = None;
        return true;
    }
    if s.chat_ui.active_citation_popover.is_some() {
        s.chat_ui.active_citation_popover = None;
        return true;
    }
    if s.chat_ui.active_mention_popover.is_some() {
        s.chat_ui.active_mention_popover = None;
        return true;
    }
    if s.chat_ui.image_viewer.is_open() {
        s.chat_ui.image_viewer.close();
        return true;
    }
    if s.active_file_preview.is_some() {
        s.shell_ui.preview_maximized = false;
        s.dispatch(Action::Shell(ShellAction::CloseFilePreview));
        return true;
    }
    if s.chat_ui.comparison.is_some() {
        crate::views::chat::comparison::ComparisonView::close(s);
        return true;
    }
    if s.agent_viewer.is_some() {
        s.dispatch(Action::Chat(ChatAction::CloseAgentViewer));
        return true;
    }
    if s.route().view == ViewId::Settings {
        let action = settings_back_action(s);
        s.dispatch(Action::Navigate(action));
        return true;
    }
    if super::overlays::is_onboarding_visible(s) {
        super::onboarding::request_dismiss_onboarding(s);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ConfirmDialogRequest, ThreadRecord, WorkspaceRecord};

    #[test]
    fn escape_dismisses_highest_priority_overlay_first() {
        let mut s = AppState {
            command_palette_open: true,
            pending_confirm_dialog: Some(ConfirmDialogRequest {
                id: "c1".into(),
                title: "Confirm".into(),
                message: "Proceed?".into(),
                confirm_label: "Yes".into(),
                cancel_label: "No".into(),
                destructive: false,
            }),
            pending_external_url: Some("https://example.com".into()),
            ..Default::default()
        };

        assert!(handle_escape(&mut s));
        assert!(!s.command_palette_open);
        assert!(s.pending_confirm_dialog.is_some());

        assert!(handle_escape(&mut s));
        assert!(s.pending_confirm_dialog.is_none());
        assert!(s.pending_external_url.is_some());

        assert!(handle_escape(&mut s));
        assert!(s.pending_external_url.is_none());

        s.dispatch(Action::Navigate(NavAction::OpenSettings(None)));
        assert_eq!(s.route().view, ViewId::Settings);
        assert!(handle_escape(&mut s));
        assert_eq!(s.route().view, ViewId::Chat);
    }

    #[test]
    fn settings_back_and_escape_skip_settings_page_history() {
        for use_escape in [false, true] {
            let mut s = AppState::default();
            s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
                crate::router::SettingsPageId::Updates,
            ))));
            s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
                crate::router::SettingsPageId::Usage,
            ))));
            let history_len = s.nav.len();

            if use_escape {
                assert!(handle_escape(&mut s));
            } else {
                let back = settings_back_action(&s);
                assert!(matches!(back, NavAction::ExitSettings));
                s.dispatch(Action::Navigate(back));
            }

            assert_eq!(s.route().view, ViewId::Chat);
            assert_eq!(s.nav.len(), history_len);
            assert!(s.nav.can_go_forward());
        }
    }

    #[test]
    fn slice2_escape_and_keyboard_navigation_priority() {
        let mut s = AppState::default();
        s.shell_ui.search_overlay_open = true;
        s.shell_ui.toolbar_popover_open = true;
        s.shell_ui.selected_workflow_run_id = Some("wf-1".into());
        s.shell_ui.left_overlay_open = true;

        assert!(handle_escape(&mut s));
        assert!(!s.shell_ui.search_overlay_open);
        assert!(s.shell_ui.toolbar_popover_open);

        assert!(handle_escape(&mut s));
        assert!(!s.shell_ui.toolbar_popover_open);
        assert!(s.shell_ui.selected_workflow_run_id.is_some());

        assert!(handle_escape(&mut s));
        assert!(s.shell_ui.selected_workflow_run_id.is_none());
        assert!(s.shell_ui.left_overlay_open);

        assert!(handle_escape(&mut s));
        assert!(!s.shell_ui.left_overlay_open);
    }

    #[test]
    fn cmd_b_toggles_sidebar_or_narrow_drawer() {
        let mut s = AppState::default();
        s.shell_ui.viewport_width = 1280.0;
        let initial_open = s.sidebar.is_open();

        let cmd_b = KeyEvent {
            key: Key::Command('b'),
            mods: rune::Mods {
                cmd: true,
                ..Default::default()
            },
        };
        let mut tx = Tx::default();
        assert!(handle_key(&mut s, &cmd_b, &mut tx));
        assert_eq!(s.sidebar.is_open(), !initial_open);
        assert!(!s.shell_ui.left_overlay_open);

        s.shell_ui.viewport_width = 640.0;
        s.shell_ui.right_overlay_open = true;
        assert!(handle_key(&mut s, &cmd_b, &mut tx));
        assert!(s.shell_ui.left_overlay_open);
        assert!(!s.shell_ui.right_overlay_open);
        assert!(handle_key(&mut s, &cmd_b, &mut tx));
        assert!(!s.shell_ui.left_overlay_open);
    }

    #[test]
    fn zoom_keyboard_shortcuts_adjust_and_reset_ui_scale() {
        let mut s = AppState::default();
        let initial = s.ui_scale;
        let mut tx = Tx::default();
        let cmd_mods = rune::Mods {
            cmd: true,
            ..Default::default()
        };

        let zoom_eq = KeyEvent {
            key: Key::Command('='),
            mods: cmd_mods,
        };
        assert!(handle_key(&mut s, &zoom_eq, &mut tx));
        assert!(s.ui_scale > initial);

        let after_eq = s.ui_scale;
        let zoom_plus = KeyEvent {
            key: Key::Command('+'),
            mods: rune::Mods {
                cmd: true,
                shift: true,
                ..Default::default()
            },
        };
        assert!(handle_key(&mut s, &zoom_plus, &mut tx));
        assert!(s.ui_scale > after_eq);

        let zoom_minus = KeyEvent {
            key: Key::Command('-'),
            mods: cmd_mods,
        };
        assert!(handle_key(&mut s, &zoom_minus, &mut tx));
        assert!((s.ui_scale - after_eq).abs() < 0.001);

        let zoom_zero = KeyEvent {
            key: Key::Command('0'),
            mods: cmd_mods,
        };
        assert!(handle_key(&mut s, &zoom_zero, &mut tx));
        assert!((s.ui_scale - crate::state::DEFAULT_UI_SCALE).abs() < 0.001);
    }

    #[test]
    fn command_palette_resets_query_on_close_and_reopen() {
        let mut s = AppState::default();
        let mut tx = Tx::default();
        let cmd_k = KeyEvent {
            key: Key::Command('k'),
            mods: rune::Mods {
                cmd: true,
                ..Default::default()
            },
        };

        assert!(handle_key(&mut s, &cmd_k, &mut tx));
        assert!(s.command_palette_open);

        s.command_palette_edit = rune::TextEdit::new("Zoom");
        s.dispatch(Action::Shell(ShellAction::SetCommandPaletteQuery(
            "Zoom".into(),
        )));
        s.shell_ui.command_palette_selected = 1;

        assert!(handle_escape(&mut s));
        assert!(!s.command_palette_open);
        assert!(s.command_palette_query.is_empty());
        assert!(s.command_palette_edit.text.is_empty());
        assert_eq!(s.shell_ui.command_palette_selected, 0);

        // Even if external callers left a stale query before Cmd+K open, opening clears it.
        s.command_palette_edit = rune::TextEdit::new("stale");
        s.command_palette_query = "stale".into();
        assert!(handle_key(&mut s, &cmd_k, &mut tx));
        assert!(s.command_palette_open);
        assert!(s.command_palette_query.is_empty());
        assert!(s.command_palette_edit.text.is_empty());
    }

    fn presentation_preview_state() -> AppState {
        use crate::views::preview::{PresentationPreviewData, PresentationSlideData};

        let mut s = AppState::default();
        s.onboarding.completed = true;
        s.active_file_preview = Some(crate::state::FilePreviewState {
            workspace_id: "ws-1".into(),
            path: "/tmp/ws-1/deck.pptx".into(),
            title: "deck.pptx".into(),
            is_binary: true,
            presentation: Some(Box::new(PresentationPreviewData {
                loading: false,
                slides: (0..3)
                    .map(|idx| PresentationSlideData {
                        slide_index: idx,
                        slide_id: Some(format!("s-{idx}")),
                        title: Some(format!("Slide {}", idx + 1)),
                        png_base64: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=".into(),
                    })
                    .collect(),
                rendering_mode: Some("rendered".into()),
                ..Default::default()
            })),
            ..Default::default()
        });
        s
    }

    #[test]
    fn handle_key_routes_presentation_navigation_unless_overlay_or_input_focused() {
        let mut s = presentation_preview_state();
        let mut tx = Tx::default();
        let right = KeyEvent {
            key: Key::Right,
            mods: rune::Mods::default(),
        };
        let left = KeyEvent {
            key: Key::Left,
            mods: rune::Mods::default(),
        };
        let end = KeyEvent {
            key: Key::End,
            mods: rune::Mods::default(),
        };
        let home = KeyEvent {
            key: Key::Home,
            mods: rune::Mods::default(),
        };
        let cmd_right = KeyEvent {
            key: Key::Right,
            mods: rune::Mods {
                cmd: true,
                ..Default::default()
            },
        };

        assert!(handle_key(&mut s, &right, &mut tx));
        assert_eq!(s.preview_ui.active_slide, 1);

        assert!(handle_key(&mut s, &end, &mut tx));
        assert_eq!(s.preview_ui.active_slide, 2);

        assert!(handle_key(&mut s, &left, &mut tx));
        assert_eq!(s.preview_ui.active_slide, 1);

        assert!(handle_key(&mut s, &home, &mut tx));
        assert_eq!(s.preview_ui.active_slide, 0);

        assert!(!handle_key(&mut s, &cmd_right, &mut tx));
        assert_eq!(s.preview_ui.active_slide, 0);

        // Focused text input must block slide routing.
        s.composer_edit.focused = true;
        assert!(!handle_key(&mut s, &right, &mut tx));
        assert_eq!(s.preview_ui.active_slide, 0);
        s.composer_edit.focused = false;

        // Open overlay/dialog/onboarding must block slide routing.
        s.command_palette_open = true;
        assert!(!handle_key(&mut s, &right, &mut tx));
        assert_eq!(s.preview_ui.active_slide, 0);
        s.command_palette_open = false;

        s.pending_confirm_dialog = Some(ConfirmDialogRequest {
            id: "c1".into(),
            title: "Confirm".into(),
            message: "Proceed?".into(),
            confirm_label: "Yes".into(),
            cancel_label: "No".into(),
            destructive: false,
        });
        assert!(!handle_key(&mut s, &right, &mut tx));
        assert_eq!(s.preview_ui.active_slide, 0);
        s.pending_confirm_dialog = None;

        s.onboarding.completed = false;
        assert!(!handle_key(&mut s, &right, &mut tx));
        assert_eq!(s.preview_ui.active_slide, 0);
    }

    #[test]
    fn thread_menu_shortcuts_pin_and_close_the_menu() {
        let mut s = AppState::default();
        s.threads.push(ThreadRecord {
            id: "th-shortcut".into(),
            title: "Shortcut".into(),
            ..Default::default()
        });
        s.shell_ui.context_menu_thread_id = Some("th-shortcut".into());
        let mut tx = Tx::default();
        let pin = KeyEvent {
            key: Key::Text("p".into()),
            mods: Default::default(),
        };

        assert!(handle_key(&mut s, &pin, &mut tx));
        assert!(s.threads[0].pinned);
        assert!(s.shell_ui.context_menu_thread_id.is_none());
    }

    #[test]
    fn thread_window_ignores_main_shell_navigation_shortcuts_and_escape_closes_agent_viewer() {
        let mut s = AppState {
            scene_mode: true,
            window_mode: WindowMode::Thread,
            ..Default::default()
        };
        s.workspaces
            .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
        s.threads.push(ThreadRecord {
            id: "th-1".into(),
            workspace_id: "ws-1".into(),
            title: "Pinned window".into(),
            ..Default::default()
        });
        s.thread_window_target = Some("th-1".into());
        assert!(s.bind_thread_window_if_needed());

        let mut tx = Tx::default();
        let cmd_mods = rune::Mods {
            cmd: true,
            ..Default::default()
        };
        let cmd_shift_mods = rune::Mods {
            cmd: true,
            shift: true,
            ..Default::default()
        };

        // CLI-51: Cmd+N, Cmd+,, Cmd+K, Cmd+Shift+F must NOT unbind or navigate WindowMode::Thread.
        for ev in [
            KeyEvent {
                key: Key::Command('n'),
                mods: cmd_mods,
            },
            KeyEvent {
                key: Key::Command(','),
                mods: cmd_mods,
            },
            KeyEvent {
                key: Key::Command('k'),
                mods: cmd_mods,
            },
            KeyEvent {
                key: Key::Command('f'),
                mods: cmd_shift_mods,
            },
        ] {
            assert!(!handle_key(&mut s, &ev, &mut tx));
            assert_eq!(s.route().active_thread_id.as_deref(), Some("th-1"));
            assert_eq!(s.route().view, ViewId::Chat);
            assert!(!s.command_palette_open);
            assert!(!s.shell_ui.search_overlay_open);
        }

        // CLI-53: Escape dismisses inline AgentRunViewer instead of falling through to close_window.
        s.agent_viewer = Some(crate::state::AgentViewerState {
            thread_id: "th-1".into(),
            agent_id: "sub-1".into(),
            title: "Explorer".into(),
        });
        assert!(handle_escape(&mut s));
        assert!(s.agent_viewer.is_none());
    }

    #[test]
    fn search_overlay_and_palette_hide_one_off_workspaces_and_follow_project_moves() {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.workspaces.push(WorkspaceRecord {
            id: "ws-oneoff".into(),
            name: "one-off-chats".into(),
            path: "/tmp/.cowork/chats".into(),
            one_off_chat: true,
            ..Default::default()
        });
        s.workspaces.push(WorkspaceRecord {
            id: "ws-proj".into(),
            name: "App".into(),
            path: "/tmp/app".into(),
            ..Default::default()
        });
        s.threads.push(ThreadRecord {
            id: "th-moved".into(),
            workspace_id: "ws-oneoff".into(),
            project_id: Some("ws-proj".into()),
            title: "Moved chat".into(),
            updated_at: 100,
            ..Default::default()
        });

        // CLI-52: oneOffChat must not appear under Projects in Search Overlay.
        let all_items = super::super::overlays::collect_search_overlay_items(&s);
        assert!(
            all_items.iter().all(|item| item.key != "sr-ws-ws-oneoff"),
            "hidden oneOffChat workspace must not appear as a Project in Search Overlay"
        );

        // Filtering Search Overlay by ws-proj must include th-moved via effective_project_id().
        s.shell_ui.search_workspace_filter = Some("ws-proj".into());
        let filtered = super::super::overlays::collect_search_overlay_items(&s);
        let moved_item = filtered
            .iter()
            .find(|item| item.key == "sr-th-th-moved")
            .expect("project-moved chat must match its destination project filter");
        assert!(
            moved_item.subtitle.starts_with("App"),
            "moved chat subtitle must reflect effective project name, got {:?}",
            moved_item.subtitle
        );

        // Command palette must also label moved chat using effective_project_id().
        let palette_items = super::super::palette::collect_palette_items(&s, "moved");
        let pal_moved = palette_items
            .iter()
            .find(|item| item.key == "pal-th-th-moved")
            .expect("moved chat should appear in palette");
        assert_eq!(pal_moved.subtitle, "App");
    }
}
