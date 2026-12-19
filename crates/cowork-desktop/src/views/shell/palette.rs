//! Command Palette (`Cmd/Ctrl+K`): unified quick switcher for shell actions,
//! threads, tasks, workspaces, settings sections, and slash commands.

use std::collections::HashMap;

use rune::{El, Icon, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::{ControlSize, Kit, TextInput};

use crate::actions::{Action, NativeAction, NavAction, ShellAction};
use crate::router::{SettingsPageId, ViewId};
use crate::state::AppState;
use crate::theme::{ThemePreference, ThemeTokens, layout};
use crate::views::base::{
    EmptyState, FilledInput, MenuRow, Tone, Trailing, dialog_sheet, ghost_button, hairline,
    menu_section_label, soft_badge,
};
use crate::views::chat::components::status_presentation;

use super::icons;

pub(crate) struct PaletteItem {
    pub(crate) key: String,
    pub(crate) section: &'static str,
    pub(crate) title: String,
    pub(crate) subtitle: String,
    pub(crate) icon_glyph: &'static Icon,
    pub(crate) status_tone: Option<Tone>,
    pub(crate) action: Action,
}

/// Open the Command Palette with a clean search query and focused input.
pub(crate) fn open_command_palette(s: &mut AppState) {
    super::state::close_search(s);
    super::state::close_thread_context_menu(s);
    s.shell_ui.left_overlay_open = false;
    s.shell_ui.right_overlay_open = false;
    s.settings_ui.mobile_nav_open = false;
    s.shell_ui.command_palette_selected = 0;
    s.command_palette_edit = rune::TextEdit::new("");
    s.command_palette_edit.focused = true;
    s.dispatch(Action::Shell(ShellAction::SetCommandPaletteQuery(
        String::new(),
    )));
    s.dispatch(Action::Shell(ShellAction::SetCommandPaletteOpen(true)));
}

/// Close the Command Palette and clear its search query/selection state.
pub(crate) fn close_command_palette(s: &mut AppState) {
    s.shell_ui.command_palette_selected = 0;
    s.command_palette_edit = rune::TextEdit::new("");
    s.command_palette_edit.focused = false;
    s.dispatch(Action::Shell(ShellAction::SetCommandPaletteQuery(
        String::new(),
    )));
    s.dispatch(Action::Shell(ShellAction::SetCommandPaletteOpen(false)));
}

/// Toggle the Command Palette, resetting query/selection on both open and close.
pub(crate) fn toggle_command_palette(s: &mut AppState) {
    if s.command_palette_open {
        close_command_palette(s);
    } else {
        open_command_palette(s);
    }
}

/// Both the text field and the shell can receive navigation keys. Use the same selection
/// and reveal logic regardless of focus, without moving focus off the query.
pub(super) fn move_highlight(s: &mut AppState, down: bool, tx: &mut rune::Tx) {
    let step = |idx: &mut usize, count: usize| {
        let next = idx.saturating_add_signed(if down { 1 } else { -1 });
        *idx = next.min(count.saturating_sub(1));
        *idx
    };
    if s.command_palette_open {
        let items = collect_palette_items(s, &s.command_palette_query.trim().to_lowercase());
        let i = step(&mut s.shell_ui.command_palette_selected, items.len());
        if let Some(item) = items.get(i) {
            tx.scroll_into_view_in("command-palette-results", item.key.clone());
        }
    } else if s.shell_ui.search_overlay_open {
        let items = super::overlays::collect_search_overlay_items(s);
        let i = step(&mut s.shell_ui.search_selected, items.len());
        if let Some(item) = items.get(i) {
            tx.scroll_into_view_in("search-overlay-results-scroll", item.key.clone());
        }
    }
}

/// Submit from either the focused text field or the shell's keyboard handler.
pub(super) fn submit_highlight(s: &mut AppState, tx: &mut rune::Tx) {
    if s.command_palette_open {
        let items = collect_palette_items(s, &s.command_palette_query.trim().to_lowercase());
        let index = s
            .shell_ui
            .command_palette_selected
            .min(items.len().saturating_sub(1));
        if let Some(item) = items.into_iter().nth(index) {
            close_command_palette(s);
            s.dispatch_tx(item.action, tx);
        }
    } else if s.shell_ui.search_overlay_open {
        let items = super::overlays::collect_search_overlay_items(s);
        let index = s
            .shell_ui
            .search_selected
            .min(items.len().saturating_sub(1));
        if let Some(item) = items.into_iter().nth(index) {
            super::state::close_search(s);
            s.dispatch_tx(item.action, tx);
        }
    }
}

/// Constrain both search surfaces to the available window. The header and footer stay
/// pinned while the results take the remaining height, even below the usual sheet size.
///
/// Pushes the dimming scrim and the card layer as sibling overlays (matching `rune_kit::Dialog`)
/// so the scrim's fade never multiplies onto the card and double-fades it translucent.
pub(super) fn push_search_sheet(
    k: &Kit,
    t: &ThemeTokens,
    motion: crate::motion::MotionTokens,
    scrim_key: &'static str,
    on_close: fn(&mut AppState),
    panel: El,
    overlays: &mut Vec<El>,
) {
    overlays.push(
        el().key(scrim_key)
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .fill(t.scrim)
            .transition(motion.scrim_transition())
            .a11y_hidden(),
    );
    overlays.push(
        col()
            .key(format!("{scrim_key}-layer"))
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .pt(52.0)
            .pb(layout::SPACE_LG)
            .px(layout::SPACE_LG)
            .items_center()
            .transition(motion.overlay_card_transition())
            .motion_intent(motion.overshoot_intent())
            .child(
                dialog_sheet(
                    k,
                    t,
                    panel
                        .w_full()
                        .max_h(520.0)
                        .min_h(0.0)
                        .shrink()
                        .continuous_corners()
                        .instant_changes(),
                )
                .fill(t.popover_bg)
                .modal(true, on_close),
            ),
    );
}

/// Push the floating Command Palette modal overlay when `s.command_palette_open` is true.
pub fn push_command_palette(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    force_open: bool,
    overlays: &mut Vec<El>,
) {
    if !s.command_palette_open && !force_open {
        return;
    }

    let query = s.command_palette_query.trim().to_lowercase();
    let tasks_enabled = super::helpers::tasks_feature_enabled(s);
    let items = collect_palette_items(s, &query);
    let selected_idx = s
        .shell_ui
        .command_palette_selected
        .min(items.len().saturating_sub(1));

    let placeholder = if s.shell_ui.layout_width() < super::helpers::NARROW_BREAKPOINT {
        "Search or run…"
    } else if tasks_enabled {
        "Search chats, projects, tasks, commands, or settings…"
    } else {
        "Search chats, projects, commands, or settings…"
    };
    let search_input = TextInput::new(&s.command_palette_edit)
        .placeholder(placeholder)
        .label("Command palette search")
        .leading_icon(&icons::SEARCH)
        .active_descendant(items.get(selected_idx).map(|item| item.key.clone()))
        .on_edit(|s: &mut AppState| &mut s.command_palette_edit)
        .on_change(|s: &mut AppState, tx| {
            let val = s.command_palette_edit.text.clone();
            s.shell_ui.command_palette_selected = 0;
            tx.scroll_to_instant("command-palette-results", 0.0, 0.0);
            s.dispatch(Action::Shell(ShellAction::SetCommandPaletteQuery(val)));
        })
        .on_key(|s: &mut AppState, ev, tx| match ev.key {
            rune::Key::Up | rune::Key::Down => {
                move_highlight(s, matches!(ev.key, rune::Key::Down), tx);
                true
            }
            rune::Key::Escape => {
                close_command_palette(s);
                true
            }
            _ => false,
        })
        .on_submit(submit_highlight);
    let search_input = if s.command_palette_edit.text.is_empty() {
        search_input
    } else {
        search_input
            .clear_button()
            .clear_button_label("Clear command search")
            .on_action(|s: &mut AppState, tx| {
                s.dispatch(Action::Shell(ShellAction::SetCommandPaletteOpen(true)));
                tx.scroll_to_instant("command-palette-results", 0.0, 0.0);
                tx.focus("input", false);
            })
    };
    let search_input = FilledInput::new(search_input, &s.command_palette_edit).build(k, t);

    let mut list_children: Vec<El> = Vec::new();
    if items.is_empty() {
        list_children.push(
            EmptyState::new("No matching actions, threads, or settings.")
                .icon(&icons::SEARCH)
                .build(k, t),
        );
    } else {
        let mut last_section: Option<&'static str> = None;
        for (idx, item) in items.into_iter().enumerate() {
            if last_section != Some(item.section) {
                last_section = Some(item.section);
                list_children.push(
                    menu_section_label(k, t, item.section).key(format!("pal-sec-{}", item.section)),
                );
            }
            list_children.push(palette_row(item, idx == selected_idx, k, t));
        }
    }

    let footer = row()
        .key("command-palette-footer")
        .w_full()
        .h(layout::PANE_HEADER_HEIGHT)
        .px(layout::SPACE_LG)
        .gap(layout::SPACE_MD)
        .center_y()
        .child(
            text("↑↓ navigate · Enter run")
                .font(t.caption)
                .color(t.text_faint),
        )
        .child(spacer())
        .child(soft_badge(k, t, "Esc close"));

    let inner = col()
        .w_full()
        .shrink()
        .min_h(0.0)
        .max_h(518.0)
        .child(
            row()
                .w_full()
                .padding(layout::SPACE_MD)
                .gap(layout::SPACE_SM)
                .center_y()
                .child(el().grow(1.0).min_w(0.0).child(search_input))
                .child(
                    ghost_button("Close")
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut AppState| {
                            close_command_palette(s);
                        })
                        .build(k),
                ),
        )
        .child(hairline(t))
        .child(
            k.scroll_bar(
                col()
                    .key("command-palette-results")
                    .w_full()
                    .shrink()
                    .min_h(0.0)
                    .max_h(410.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .scroll_edge_fade(12.0)
                    .padding(layout::MENU_PADDING)
                    .gap(1.0)
                    .children(list_children),
            ),
        )
        .child(hairline(t))
        .child(footer);

    push_search_sheet(
        k,
        t,
        s.motion_tokens(),
        "command-palette-backdrop",
        |s: &mut AppState| {
            close_command_palette(s);
        },
        col()
            .key("command-palette-card")
            .role("dialog")
            .label("Command palette")
            .max_w(580.0)
            .child(inner),
        overlays,
    );
}

/// One palette result: a [`MenuRow`] (two lines when it has a subtitle). The keyboard
/// highlight holds the pressed wash and shows the Return hint.
fn palette_row(item: PaletteItem, highlighted: bool, k: &Kit, t: &ThemeTokens) -> El {
    let act = item.action.clone();
    let lead = icon(item.icon_glyph, layout::ROW_ICON)
        .color(item.status_tone.map_or(t.text_base, |tone| tone.ink(t)));
    let mut r = MenuRow::new(item.title).leading(lead).active(highlighted);
    if !item.subtitle.is_empty() {
        r = r.sublabel(item.subtitle);
    }
    if highlighted {
        r = r.trailing(Trailing::Detail("↵".into()));
    }
    r.on_click_tx(move |s: &mut AppState, tx| {
        close_command_palette(s);
        s.dispatch_tx(act.clone(), tx);
    })
    .build(k, t)
    .key(item.key)
}

fn matches_query(query: &str, title: &str, subtitle: &str) -> bool {
    query.is_empty()
        || super::helpers::contains_case_insensitive(title, query)
        || super::helpers::contains_case_insensitive(subtitle, query)
}

pub(crate) fn collect_palette_items(s: &AppState, query: &str) -> Vec<PaletteItem> {
    let mut out = Vec::new();
    let tasks_enabled = super::helpers::tasks_feature_enabled(s);
    let active_ws_id = s
        .active_workspace_id
        .as_deref()
        .or_else(|| s.workspaces.first().map(|w| w.id.as_str()));

    let system_dark = s
        .shell_ui
        .os_accessibility
        .system_dark
        .get()
        .unwrap_or(false);
    let (next_theme, theme_title) = if s.effective_dark(system_dark) {
        (ThemePreference::Light, "Switch to Light theme")
    } else {
        (ThemePreference::Dark, "Switch to Dark theme")
    };

    let push_static = |out: &mut Vec<PaletteItem>,
                       key: &'static str,
                       title: &'static str,
                       subtitle: &'static str,
                       icon_glyph: &'static Icon,
                       action: Action| {
        if matches_query(query, title, subtitle) {
            out.push(PaletteItem {
                key: key.to_owned(),
                section: "Actions",
                title: title.to_owned(),
                subtitle: subtitle.to_owned(),
                icon_glyph,
                status_tone: None,
                action,
            });
        }
    };

    push_static(
        &mut out,
        "pal-act-new-chat",
        "New chat",
        "Start a fresh conversation in the active workspace",
        &icons::PLUS,
        Action::Navigate(NavAction::OpenNewChat {
            workspace_id: active_ws_id.map(str::to_owned),
        }),
    );
    if tasks_enabled {
        push_static(
            &mut out,
            "pal-act-new-task",
            "New task",
            "Create or inspect a structured workspace task",
            &icons::CHECK_SQUARE,
            Action::Navigate(NavAction::OpenView(ViewId::Task)),
        );
    }
    push_static(
        &mut out,
        "pal-act-quick-chat",
        "Open Quick Chat",
        "Launch compact floating Quick Chat",
        &icons::POPOUT,
        Action::Shell(ShellAction::OpenQuickChatWindow),
    );
    for (key, title, subtitle_prefix, accel, icon_glyph, action) in [
        (
            "pal-act-zoom-in",
            "Zoom In",
            "Increase interface scale",
            "Cmd+=",
            &icons::ZOOM_IN,
            Action::Shell(ShellAction::ZoomIn),
        ),
        (
            "pal-act-zoom-out",
            "Zoom Out",
            "Decrease interface scale",
            "Cmd+-",
            &icons::ZOOM_OUT,
            Action::Shell(ShellAction::ZoomOut),
        ),
        (
            "pal-act-zoom-reset",
            "Actual Size",
            "Reset interface zoom scale to 100%",
            "Cmd+0",
            &icons::REFRESH,
            Action::Shell(ShellAction::ResetZoom),
        ),
    ] {
        // Match against static title/prefix first; only format shortcut label if needed.
        if matches_query(query, title, subtitle_prefix) {
            out.push(PaletteItem {
                key: key.to_owned(),
                section: "Actions",
                title: title.to_owned(),
                subtitle: format!("{subtitle_prefix} ({})", crate::shortcut_label(accel)),
                icon_glyph,
                status_tone: None,
                action,
            });
        } else if !query.is_empty() {
            let subtitle = format!("{subtitle_prefix} ({})", crate::shortcut_label(accel));
            if super::helpers::contains_case_insensitive(&subtitle, query) {
                out.push(PaletteItem {
                    key: key.to_owned(),
                    section: "Actions",
                    title: title.to_owned(),
                    subtitle,
                    icon_glyph,
                    status_tone: None,
                    action,
                });
            }
        }
    }
    push_static(
        &mut out,
        "pal-act-add-folder",
        "Add project folder...",
        "Choose a workspace directory from disk",
        &icons::FOLDER_PLUS,
        Action::Native(NativeAction::PickWorkspaceFolder),
    );
    push_static(
        &mut out,
        "pal-act-toggle-sidebar",
        "Toggle left sidebar",
        "Show or collapse workspace and thread navigation",
        &icons::FOLDER,
        Action::Shell(ShellAction::ToggleSidebar),
    );
    push_static(
        &mut out,
        "pal-act-toggle-inspector",
        "Toggle context inspector",
        "Show or hide usage, subagents, workflows, and files",
        &icons::FILE_TEXT,
        Action::Shell(ShellAction::ToggleContextSidebar),
    );
    push_static(
        &mut out,
        "pal-act-theme",
        theme_title,
        "Toggle appearance mode",
        &icons::SPARKLES,
        Action::Shell(ShellAction::SetTheme(next_theme)),
    );
    push_static(
        &mut out,
        "pal-act-settings",
        "Open Settings",
        "Configure providers, models, MCP, tools, and privacy",
        &icons::SETTINGS,
        Action::Navigate(NavAction::OpenSettings(None)),
    );

    let ws_names: HashMap<&str, &str> = s
        .workspaces
        .iter()
        .filter(|w| !w.one_off_chat)
        .map(|w| (w.id.as_str(), w.name.as_str()))
        .collect();

    let mut thread_count = 0usize;
    for th in s.threads.iter().filter(|t| t.is_standard_chat()) {
        if thread_count >= 8 {
            break;
        }
        let ws_name = ws_names
            .get(th.effective_project_id())
            .copied()
            .unwrap_or("Chat");
        if matches_query(query, &th.title, ws_name) {
            out.push(PaletteItem {
                key: format!("pal-th-{}", th.id),
                section: "Recent Chats",
                title: th.title.clone(),
                subtitle: ws_name.to_owned(),
                icon_glyph: &icons::MESSAGE,
                status_tone: None,
                action: Action::Navigate(NavAction::OpenThread(th.id.clone())),
            });
            thread_count += 1;
        }
    }

    if tasks_enabled {
        for task in s
            .tasks
            .iter()
            .filter(|task| matches_query(query, &task.title, &task.status))
            .take(6)
        {
            let status = status_presentation(&task.status);
            out.push(PaletteItem {
                key: format!("pal-task-{}", task.id),
                section: "Tasks",
                title: task.title.clone(),
                subtitle: status.label,
                icon_glyph: status.icon,
                status_tone: Some(status.tone),
                action: Action::Navigate(NavAction::OpenTask(task.id.clone())),
            });
        }
    }

    for ws in s.workspaces.iter().filter(|w| !w.one_off_chat) {
        if matches_query(query, &ws.name, &ws.path) {
            out.push(PaletteItem {
                key: format!("pal-ws-{}", ws.id),
                section: "Workspaces",
                title: ws.name.clone(),
                subtitle: ws.path.clone(),
                icon_glyph: &icons::FOLDER,
                status_tone: None,
                action: Action::Navigate(NavAction::SelectWorkspace(ws.id.clone())),
            });
        }
    }

    for page in SettingsPageId::all_canonical() {
        if (*page == SettingsPageId::RemoteAccess
            && !s.remote_access.running
            && !crate::views::settings::experiments::is_flag_enabled(s, "remoteAccess"))
            || (*page == SettingsPageId::Experiments && s.is_packaged)
        {
            continue;
        }
        let title = page.title();
        let desc = page.description();
        if matches_query(query, title, desc) {
            out.push(PaletteItem {
                key: format!("pal-set-{page:?}"),
                section: "Settings",
                title: format!("Settings: {title}"),
                subtitle: desc.to_owned(),
                icon_glyph: &icons::SETTINGS,
                status_tone: None,
                action: Action::Navigate(NavAction::OpenSettingsIntent {
                    page: *page,
                    tab: None,
                    section: None,
                    new_provider: false,
                }),
            });
        }
    }

    if let Some(ws_id) = active_ws_id
        && let Some(cmds) = s.commands_by_workspace.get(ws_id)
    {
        for cmd in cmds
            .iter()
            .filter(|cmd| {
                let desc = cmd.description.as_deref().unwrap_or("");
                matches_query(query, &cmd.name, desc)
            })
            .take(6)
        {
            let desc = cmd.description.as_deref().unwrap_or("");
            out.push(PaletteItem {
                key: format!("pal-cmd-{}", cmd.name),
                section: "Commands",
                title: format!("/{}", cmd.name),
                subtitle: desc.to_owned(),
                icon_glyph: &icons::TERMINAL,
                status_tone: None,
                action: Action::Navigate(NavAction::OpenNewChat {
                    workspace_id: Some(ws_id.to_owned()),
                }),
            });
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::TaskSummaryView;

    #[test]
    fn tasks_palette_entries_require_tasks_feature_flag() {
        let mut s = AppState::default();
        s.tasks.push(TaskSummaryView {
            id: "task-1".into(),
            workspace_id: "ws-1".into(),
            title: "Build native shell".into(),
            status: "running".into(),
            ..Default::default()
        });

        let default_items = collect_palette_items(&s, "");
        assert!(!default_items.iter().any(|i| i.key == "pal-act-new-task"));
        assert!(!default_items.iter().any(|i| i.key == "pal-task-task-1"));

        s.feature_flags.insert("tasks".into(), true);
        let enabled_items = collect_palette_items(&s, "");
        assert!(enabled_items.iter().any(|i| i.key == "pal-act-new-task"));
        assert!(enabled_items.iter().any(|i| i.key == "pal-task-task-1"));
    }

    #[test]
    fn zoom_palette_entries_are_searchable() {
        let s = AppState::default();
        let zoom_items = collect_palette_items(&s, "zoom");
        let zoom_keys: Vec<_> = zoom_items.iter().map(|i| i.key.as_str()).collect();
        assert!(zoom_keys.contains(&"pal-act-zoom-in"));
        assert!(zoom_keys.contains(&"pal-act-zoom-out"));
        assert!(zoom_keys.contains(&"pal-act-zoom-reset"));
    }

    #[test]
    fn packaged_palette_offers_only_available_settings_pages() {
        let mut s = AppState {
            is_packaged: true,
            ..Default::default()
        };
        let items = collect_palette_items(&s, "");
        assert!(!items.iter().any(|item| item.key == "pal-set-Experiments"));
        assert!(!items.iter().any(|item| item.key == "pal-set-RemoteAccess"));
        let setup = collect_palette_items(&s, "remote access");
        assert!(setup.iter().any(|item| item.key == "pal-set-Desktop"));
        s.feature_flags.insert("remoteAccess".into(), true);
        let items = collect_palette_items(&s, "remote access");
        assert!(items.iter().any(|item| item.key == "pal-set-RemoteAccess"));
    }

    #[test]
    fn appearance_action_offers_the_opposite_of_the_visible_theme() {
        let mut s = AppState::default();
        for (preference, system_dark, expected) in [
            (ThemePreference::System, true, ThemePreference::Light),
            (ThemePreference::System, false, ThemePreference::Dark),
            (ThemePreference::Light, true, ThemePreference::Dark),
            (ThemePreference::Dark, false, ThemePreference::Light),
        ] {
            s.desktop_settings.theme = preference;
            s.shell_ui
                .os_accessibility
                .system_dark
                .set(Some(system_dark));
            let action = collect_palette_items(&s, "theme")
                .into_iter()
                .find(|item| item.key == "pal-act-theme")
                .unwrap();
            assert!(
                matches!(action.action, Action::Shell(ShellAction::SetTheme(theme)) if theme == expected)
            );
            assert_eq!(action.title, format!("Switch to {expected:?} theme"));
        }
    }

    #[test]
    fn command_palette_and_search_overlay_top_and_bottom_corners_match() {
        use std::path::PathBuf;

        use rune::render::{Gpu, OFFSCREEN_FORMAT, Offscreen, Renderer, write_png};
        use rune::{Cx, Env, Runtime};

        const VP: (f32, f32) = (1280.0, 820.0);

        fn shell_root(state: &AppState, cx: &mut Cx<AppState>) -> El {
            let dark = state.effective_dark(cx.system_dark());
            let (k, t) = crate::theme::build_kit_with_accent(
                dark,
                state.desktop_settings.reduced_transparency,
                state.desktop_settings.high_contrast,
                state.desktop_settings.accent_palette,
            );
            cx.foreground(t.text_base);
            cx.focus_ring(2.0, 2.5, t.focus_ring);
            cx.web_focus();
            crate::views::shell::view(state, cx, &k, &t)
        }

        let gpu = Gpu::headless();
        let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);

        for dark in [false, true] {
            let suffix = if dark { "dark" } else { "light" };
            for (is_palette, card_key, snap_prefix) in [
                (true, "command-palette-card", "command_palette"),
                (false, "sidebar-search-overlay-card", "sidebar_search"),
            ] {
                let mut s = AppState::default();
                s.onboarding.completed = true;
                s.desktop_settings.theme = if dark {
                    ThemePreference::Dark
                } else {
                    ThemePreference::Light
                };
                if is_palette {
                    open_command_palette(&mut s);
                } else {
                    s.shell_ui.search_overlay_open = true;
                }

                let scale = 2.0_f32;
                let dw = (VP.0 * scale) as u32;
                let dh = (VP.1 * scale) as u32;
                let mut rt = Runtime::new(s, shell_root, VP, Env::new(dark, scale));
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);

                let (rect, _) = rt
                    .presented(card_key)
                    .unwrap_or_else(|| panic!("expected `{card_key}` to be mounted"));

                let target = Offscreen::new(&gpu.device, dw, dh);
                renderer.upload_images(&gpu.device, &gpu.queue, &mut rt.images);
                renderer.prepare(
                    &gpu.device,
                    &gpu.queue,
                    &mut rt.text.atlas,
                    &rt.instances,
                    (dw, dh),
                );
                let tokens = crate::theme::resolve_tokens_with_accent(
                    dark,
                    rt.state.desktop_settings.reduced_transparency,
                    rt.state.desktop_settings.high_contrast,
                    rt.state.desktop_settings.accent_palette,
                );
                let clear = [
                    tokens.panel_bg.r,
                    tokens.panel_bg.g,
                    tokens.panel_bg.b,
                    tokens.panel_bg.a,
                ];
                let mut enc = gpu.device.create_command_encoder(&Default::default());
                renderer.draw(&mut enc, &target.view, clear);
                target.copy(&mut enc);
                renderer.submit(&gpu.queue, enc);
                let rgba = target.read(&gpu.device);

                if let Ok(dir) = std::env::var("COWORK_PALETTE_SNAP_DIR") {
                    let dir = PathBuf::from(dir);
                    std::fs::create_dir_all(&dir).expect("create palette snap dir");
                    write_png(
                        &dir.join(format!("{snap_prefix}_{suffix}.png")),
                        dw,
                        dh,
                        &rgba,
                    )
                    .expect("write palette snap");
                }

                let px = |x: u32, y: u32| -> [u8; 3] {
                    let idx = ((y * dw + x) * 4) as usize;
                    [rgba[idx], rgba[idx + 1], rgba[idx + 2]]
                };

                let x0 = (rect[0] * scale).round() as u32;
                let y0 = (rect[1] * scale).round() as u32;
                let x1 = ((rect[0] + rect[2]) * scale).round() as u32 - 1;
                let y1 = ((rect[1] + rect[3]) * scale).round() as u32 - 1;

                // Compare interior footer fill pixel vs outermost bottom-left/bottom-right corner pixels:
                // rounded bottom corners must NOT paint the interior footer fill out to (x0 + 1, y1 - 1).
                let footer_interior = px(x0 + 40, y1 - 16);
                let bl_outer_corner = px(x0 + 1, y1 - 1);
                let br_outer_corner = px(x1 - 1, y1 - 1);
                let tl_outer_corner = px(x0 + 1, y0 + 1);

                assert_ne!(
                    bl_outer_corner, footer_interior,
                    "{card_key} ({suffix}) bottom-left corner must be rounded, not sharp footer fill"
                );
                assert_ne!(
                    br_outer_corner, footer_interior,
                    "{card_key} ({suffix}) bottom-right corner must be rounded, not sharp footer fill"
                );
                // Top-left and bottom-left outermost corner pixels sit outside the 12pt continuous curve
                // over the uniform scrim (modulo vertical drop shadow alpha, within small shadow delta).
                let luma_diff =
                    (i16::from(tl_outer_corner[0]) - i16::from(bl_outer_corner[0])).abs();
                assert!(
                    luma_diff <= 28,
                    "{card_key} ({suffix}) top-left ({tl_outer_corner:?}) and bottom-left ({bl_outer_corner:?}) outer corner pixels diverged by {luma_diff}"
                );
            }
        }
    }
}
