//! Unified OpenCode-style right-side tabbed rail hosting `Files`, `Context`,
//! `Sources & Plugins`, and inline file previews inside one shared pane.

use std::collections::HashSet;

use rune::{Align, Color, Cursor, El, Side, col, el, icon, row, text};
use rune_kit::{Kit, scrim, shell};

use crate::actions::{Action, NativeAction, ShellAction};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{MenuRow, ToolbarButton, menu_card, secondary_button};
use crate::views::chat::icons as chat_icons;
use crate::views::chat::state::{CitationSource, SourcesDrawerState, ToolSourceEntry};

use super::{banners, context_sidebar, icons};

/// A tab hosted inside the right-side panel.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SideTab {
    Files,
    Context,
    Sources,
    File { path: String, title: String },
}

impl SideTab {
    pub fn key_id(&self) -> String {
        match self {
            SideTab::Files => "files".to_string(),
            SideTab::Context => "context".to_string(),
            SideTab::Sources => "sources".to_string(),
            SideTab::File { path, .. } => format!("file:{path}"),
        }
    }

    fn label(&self) -> &str {
        match self {
            SideTab::Files => "Files",
            SideTab::Context => "Context",
            SideTab::Sources => "Sources & Plugins",
            SideTab::File { title, path } => {
                if title.trim().is_empty() {
                    path.rsplit(['/', '\\']).next().unwrap_or(path.as_str())
                } else {
                    title.as_str()
                }
            }
        }
    }

    fn glyph(&self) -> &'static rune::Icon {
        match self {
            SideTab::Files => &icons::FOLDER,
            SideTab::Context => &shell::INSPECTOR,
            SideTab::Sources => &chat_icons::GLOBE,
            SideTab::File { path, .. } => icons::file_type_icon(path).0,
        }
    }

    fn icon_color(&self, t: &ThemeTokens, fallback: Color) -> Color {
        match self {
            SideTab::File { path, .. } => icons::file_type_icon(path).1.color(t),
            _ => fallback,
        }
    }
}

fn ensure_right_rail_open(s: &mut AppState) {
    if super::state::right_rail_uses_overlay(s) {
        s.shell_ui.right_overlay_open = true;
        s.shell_ui.left_overlay_open = false;
    } else {
        s.context_sidebar.set_open(true);
    }
}

fn ensure_root_files_loaded(s: &mut AppState) {
    if s.explorer_entries_by_dir.contains_key(".") {
        return;
    }
    if let Some(ws_id) = s.active_workspace_id.clone() {
        s.dispatch(Action::Native(NativeAction::ListWorkspaceFiles {
            workspace_id: ws_id,
            dir: ".".to_string(),
        }));
    }
}

/// Opens or focuses the `Files` tab in the right side rail and triggers an instant load if needed.
pub fn open_files_tab(s: &mut AppState) {
    if !s.shell_ui.side_tabs.contains(&SideTab::Files) {
        s.shell_ui.side_tabs.insert(0, SideTab::Files);
    }
    s.shell_ui.active_side_tab = Some(SideTab::Files);
    s.shell_ui.side_tab_add_open = false;
    ensure_right_rail_open(s);
    ensure_root_files_loaded(s);
}

fn preserve_default_files_tab(s: &mut AppState) {
    if s.shell_ui.side_tabs.is_empty() {
        s.shell_ui.side_tabs.push(SideTab::Files);
        ensure_root_files_loaded(s);
    }
}

/// Opens or focuses the `Context` tab in the right side rail, preserving the default `Files` tab
/// if the sidebar was opened to its default state.
pub fn open_context_tab(s: &mut AppState) {
    preserve_default_files_tab(s);
    if !s.shell_ui.side_tabs.contains(&SideTab::Context) {
        s.shell_ui.side_tabs.push(SideTab::Context);
    }
    s.shell_ui.active_side_tab = Some(SideTab::Context);
    s.shell_ui.side_tab_add_open = false;
    ensure_right_rail_open(s);
}

/// Opens or focuses a file / image / PDF / media preview tab in the right side rail,
/// ensuring `Files` stays available in the tab bar alongside it.
pub fn open_file_tab(s: &mut AppState, path: String, title: String) {
    if !s.shell_ui.side_tabs.contains(&SideTab::Files) {
        s.shell_ui.side_tabs.insert(0, SideTab::Files);
    }
    let mut updated = false;
    s.shell_ui.side_tabs.retain_mut(|tab| match tab {
        SideTab::File {
            path: existing_path,
            title: existing_title,
        } if *existing_path == path => {
            if updated {
                false
            } else {
                existing_title.clone_from(&title);
                updated = true;
                true
            }
        }
        _ => true,
    });
    if !updated {
        s.shell_ui.side_tabs.push(SideTab::File {
            path: path.clone(),
            title: title.clone(),
        });
    }
    s.shell_ui.side_tab_add_open = false;
    ensure_root_files_loaded(s);
    // A maximized file is shown beside the rail, which stays as it is.
    let active = effective_side_tabs(s).1;
    if s.shell_ui.preview_maximized && !matches!(active, Some(SideTab::File { .. })) {
        s.shell_ui.active_side_tab = active;
        return;
    }
    s.shell_ui.active_side_tab = Some(SideTab::File { path, title });
    ensure_right_rail_open(s);
}

/// Opens or focuses the `Sources & Plugins` tab for the given assistant message.
pub fn open_sources_tab(
    s: &mut AppState,
    message_id: String,
    sources: Vec<CitationSource>,
    tools: Vec<ToolSourceEntry>,
) {
    s.agent_viewer = None;
    s.chat_ui.active_mention_popover = None;
    s.chat_ui.active_citation_popover = None;
    s.chat_ui.active_sources_drawer = Some(SourcesDrawerState {
        message_id,
        sources,
        tools,
    });
    preserve_default_files_tab(s);
    if !s.shell_ui.side_tabs.contains(&SideTab::Sources) {
        s.shell_ui.side_tabs.push(SideTab::Sources);
    }
    s.shell_ui.active_side_tab = Some(SideTab::Sources);
    s.shell_ui.side_tab_add_open = false;
    ensure_right_rail_open(s);
}

/// Toggles the `Sources & Plugins` tab for `message_id`: closes it when already focused
/// for that exact message, otherwise opens/updates it.
pub fn toggle_sources_tab(
    s: &mut AppState,
    message_id: String,
    sources: Vec<CitationSource>,
    tools: Vec<ToolSourceEntry>,
) {
    let rail_open = if super::state::right_rail_uses_overlay(s) {
        s.shell_ui.right_overlay_open
    } else {
        s.context_sidebar.is_open()
    };
    let same_msg = s
        .chat_ui
        .active_sources_drawer
        .as_ref()
        .is_some_and(|d| d.message_id == message_id);
    if rail_open && same_msg && s.shell_ui.active_side_tab == Some(SideTab::Sources) {
        close_side_tab(s, &SideTab::Sources);
    } else {
        open_sources_tab(s, message_id, sources, tools);
    }
}

fn active_preview_workspace_id(s: &AppState) -> Option<&str> {
    s.active_workspace_id.as_deref().or_else(|| {
        s.active_file_preview
            .as_ref()
            .map(|p| p.workspace_id.as_str())
    })
}

/// Returns the cached inline preview for `path` scoped to the active workspace.
pub(crate) fn open_file_preview<'a>(
    s: &'a AppState,
    path: &str,
) -> Option<&'a crate::state::FilePreviewState> {
    let ws_id = active_preview_workspace_id(s)?;
    s.shell_ui
        .open_file_previews
        .get(&(ws_id.to_string(), path.to_string()))
}

/// Whether a tab stands for the file that is open in the preview pane.
pub(crate) fn is_open_file(s: &AppState, tab: &SideTab) -> bool {
    let SideTab::File { path, .. } = tab else {
        return false;
    };
    let workspace = active_preview_workspace_id(s);
    s.active_file_preview
        .as_ref()
        .is_some_and(|p| p.path == *path && workspace == Some(p.workspace_id.as_str()))
}

/// Whether choosing a tab puts its file in the place of the one that is open.
pub(crate) fn replaces_open_file(s: &AppState, tab: &SideTab) -> bool {
    matches!(tab, SideTab::File { path, .. } if open_file_preview(s, path).is_some())
        && !is_open_file(s, tab)
}

/// Brings the open file into view. False when it belongs to a workspace that is not shown.
pub(crate) fn show_open_file(s: &mut AppState) -> bool {
    let Some(open) = s.active_file_preview.as_ref() else {
        return true;
    };
    let is_own = |tab: &&SideTab| matches!(tab, SideTab::File { path, .. } if *path == open.path);
    // A file without a tab fills the main pane, which every workspace shows.
    let Some(tab) = s.shell_ui.side_tabs.iter().find(is_own).cloned() else {
        return true;
    };
    if active_preview_workspace_id(s) != Some(open.workspace_id.as_str()) {
        return false;
    }
    if !s.shell_ui.preview_maximized {
        s.shell_ui.active_side_tab = Some(tab);
        ensure_right_rail_open(s);
    }
    true
}

/// Gives a renamed file its new path in the tabs.
pub(crate) fn rename_file(s: &mut AppState, workspace: &str, old: &str, new: &str, title: &str) {
    let key = |path: &str| (workspace.to_owned(), path.to_owned());
    let Some(mut preview) = s.shell_ui.open_file_previews.remove(&key(old)) else {
        return;
    };
    preview.path = new.to_owned();
    preview.title = title.to_owned();
    s.shell_ui.open_file_previews.insert(key(new), preview);
    let renamed = SideTab::File {
        path: new.to_owned(),
        title: title.to_owned(),
    };
    let is_old = |tab: &SideTab| matches!(tab, SideTab::File { path, .. } if path == old);
    let is_elsewhere = s.shell_ui.open_file_previews.keys().any(|k| k.1 == old);
    if s.shell_ui.active_side_tab.as_ref().is_some_and(is_old) {
        s.shell_ui.active_side_tab = Some(renamed.clone());
    }
    let tabs = &mut s.shell_ui.side_tabs;
    match tabs.iter().position(is_old) {
        Some(at) if is_elsewhere => tabs.insert(at + 1, renamed),
        Some(at) => tabs[at] = renamed,
        None => {}
    }
}

pub(crate) fn apply_select(s: &mut AppState, tab: SideTab) {
    s.shell_ui.side_tab_add_open = false;
    if replaces_open_file(s, &tab)
        && let SideTab::File { path, .. } = &tab
        && let Some(cached) = open_file_preview(s, path).cloned()
    {
        s.active_file_preview = Some(cached);
        s.sync_preview_ui();
    }
    if tab == SideTab::Files {
        ensure_root_files_loaded(s);
    }
    s.shell_ui.active_side_tab = Some(tab);
}

/// Closes a single tab in the right side rail, clearing its backing state and collapsing the rail
/// if no tabs remain.
pub fn close_side_tab(s: &mut AppState, target: &SideTab) {
    s.dispatch(Action::Shell(ShellAction::CloseSideTab(target.clone())));
}

pub(crate) fn apply_close(s: &mut AppState, target: &SideTab) {
    let active_ws = active_preview_workspace_id(s).map(str::to_string);
    let (mut tabs, current_active) = effective_side_tabs(s);
    let Some(pos) = tabs.iter().position(|tab| tab == target) else {
        return;
    };
    tabs.remove(pos);

    match target {
        SideTab::Sources => {
            s.chat_ui.active_sources_drawer = None;
        }
        SideTab::File { path, .. } => {
            if let Some(ws_id) = active_ws.as_deref() {
                s.shell_ui
                    .open_file_previews
                    .remove(&(ws_id.to_string(), path.clone()));
            }
            s.shell_ui.preview_maximized = false;
            if s.active_file_preview.as_ref().is_some_and(|p| {
                p.path == *path && active_ws.as_deref() == Some(p.workspace_id.as_str())
            }) {
                s.dispatch(Action::Shell(ShellAction::CloseFilePreview));
            }
        }
        SideTab::Files | SideTab::Context => {}
    }

    let other_ws_tabs: Vec<SideTab> = s
        .shell_ui
        .side_tabs
        .iter()
        .filter(|tab| match tab {
            SideTab::File { path, .. } => {
                !tabs.contains(tab)
                    && s.shell_ui
                        .open_file_previews
                        .keys()
                        .any(|(ws, p)| p == path && active_ws.as_deref() != Some(ws.as_str()))
            }
            _ => false,
        })
        .cloned()
        .collect();
    let mut persisted_tabs = tabs.clone();
    persisted_tabs.extend(other_ws_tabs);
    s.shell_ui.side_tabs = persisted_tabs;
    s.shell_ui.side_tab_add_open = false;
    if current_active.as_ref() == Some(target) {
        s.shell_ui.active_side_tab = None;
        if let Some(next) = tabs.get(pos.min(tabs.len().saturating_sub(1))).cloned() {
            // This can put another file in the place of an open one that has changes.
            s.dispatch(Action::Shell(ShellAction::SelectSideTab(next)));
        }
    }

    if tabs.is_empty() {
        s.shell_ui.right_overlay_open = false;
        s.context_sidebar.set_open(false);
    }
}

/// Computes the consistent list of open tabs and the active tab by combining explicit tab state
/// with live backing state (`active_sources_drawer`, `active_file_preview`). Defaults to `Files`.
pub fn effective_side_tabs(s: &AppState) -> (Vec<SideTab>, Option<SideTab>) {
    let active_ws = active_preview_workspace_id(s);
    let mut seen_file_paths = HashSet::<&str>::new();
    let mut tabs: Vec<SideTab> = s
        .shell_ui
        .side_tabs
        .iter()
        .filter(|tab| match *tab {
            SideTab::Files | SideTab::Context => true,
            SideTab::Sources => s.chat_ui.active_sources_drawer.is_some(),
            SideTab::File { path, .. } => {
                let backed = open_file_preview(s, path).is_some()
                    || s.active_file_preview.as_ref().is_some_and(|p| {
                        p.path == *path && active_ws == Some(p.workspace_id.as_str())
                    });
                backed && seen_file_paths.insert(path.as_str())
            }
        })
        .cloned()
        .collect();

    if s.chat_ui.active_sources_drawer.is_some() && !tabs.contains(&SideTab::Sources) {
        tabs.push(SideTab::Sources);
    }

    if let Some(preview) = s.active_file_preview.as_ref()
        && active_ws == Some(preview.workspace_id.as_str())
        && !super::state::has_active_canvas_target(s)
        && s.shell_ui
            .side_tabs
            .iter()
            .any(|tab| matches!(tab, SideTab::File { path, .. } if path == &preview.path))
    {
        let title = if preview.title.trim().is_empty() {
            preview
                .path
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(preview.path.as_str())
                .to_string()
        } else {
            preview.title.clone()
        };
        let file_tab = SideTab::File {
            path: preview.path.clone(),
            title,
        };
        if !tabs
            .iter()
            .any(|t| matches!(t, SideTab::File { path, .. } if path == &preview.path))
        {
            tabs.push(file_tab);
        }
    }

    if tabs.is_empty() {
        tabs.push(SideTab::Files);
    }

    let active = s
        .shell_ui
        .active_side_tab
        .as_ref()
        .filter(|a| tabs.contains(a))
        .cloned()
        .or_else(|| tabs.last().cloned());

    (tabs, active)
}

/// Builds the unified right-side tabbed panel (OpenCode-style tab strip + active tab body).
///
/// Pass `in_titlebar = true` only when the panel is hoisted into the window's top titlebar band
/// with no trailing OS window controls (e.g. macOS or Linux server-side decorations); otherwise
/// the tab strip renders below the titlebar with the full pane width.
pub fn build_side_tabs_panel(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    in_titlebar: bool,
    layer: &mut Vec<El>,
) -> El {
    let (tabs, active_opt) = effective_side_tabs(s);
    let active = active_opt.unwrap_or(SideTab::Files);

    let mut tab_strip = row().key("side-tabs-strip").center_y().gap(4.0);

    for tab in &tabs {
        let is_active = *tab == active;
        let tab_for_select = tab.clone();
        let tab_for_close = tab.clone();
        let key_id = tab.key_id();
        let fg = if is_active { t.text_base } else { t.text_muted };
        let fill = if is_active {
            t.fill_soft
        } else {
            Color::TRANSPARENT
        };

        let mut pill = k
            .interactive_with(
                row()
                    .key(format!("side-tab:{key_id}"))
                    .h(28.0)
                    .max_w(220.0)
                    .items_center()
                    .gap(5.0)
                    .pl(7.0)
                    .pr(if is_active { 4.0 } else { 7.0 })
                    .radius(layout::RADIUS_MD)
                    .fill(fill)
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .role("tab")
                    .label(tab.label().to_string())
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Shell(ShellAction::SelectSideTab(
                            tab_for_select.clone(),
                        )));
                    }),
                t.hover,
                t.pressed,
            )
            .child(icon(tab.glyph(), 13.0).color(tab.icon_color(t, fg)))
            .child(
                text(tab.label().to_string())
                    .font(k.ty.small_medium)
                    .color(fg)
                    .truncate()
                    .shrink(),
            );
        if is_active {
            let close_btn = k
                .interactive_with(
                    el().key(format!("side-tab-close:{key_id}"))
                        .size(16.0, 16.0)
                        .shrink()
                        .radius(4.0)
                        .center()
                        .focusable(true)
                        .cursor(Cursor::Pointer)
                        .role("button")
                        .label(format!("Close {}", tab.label()))
                        .help(format!("Close {}", tab.label()))
                        .transition(rune::Transition::none())
                        .on_press(move |s: &mut AppState| {
                            close_side_tab(s, &tab_for_close);
                        }),
                    t.pressed,
                    t.pressed,
                )
                .child(icon(k.glyph.close, 10.0).color(t.text_muted));
            pill = pill.child(close_btn);
        }
        tab_strip = tab_strip.child(pill);
    }

    let add_btn = ToolbarButton::new(&icons::PLUS, "Open tab")
        .muted(true)
        .open(s.shell_ui.side_tab_add_open)
        .help("Open tab")
        .on_click(|s: &mut AppState| {
            s.shell_ui.side_tab_add_open = !s.shell_ui.side_tab_add_open;
        })
        .build(k, t)
        .key("side-tabs-add");

    if s.shell_ui.side_tab_add_open {
        let mut menu_rows = vec![
            MenuRow::new("Files")
                .icon(&icons::FOLDER)
                .selected(tabs.contains(&SideTab::Files))
                .on_click(|s: &mut AppState| {
                    open_files_tab(s);
                })
                .build(k, t)
                .key("side-tab-add-files"),
            MenuRow::new("Context")
                .icon(&shell::INSPECTOR)
                .selected(tabs.contains(&SideTab::Context))
                .on_click(|s: &mut AppState| {
                    open_context_tab(s);
                })
                .build(k, t)
                .key("side-tab-add-context"),
        ];
        if s.chat_ui.active_sources_drawer.is_some() {
            menu_rows.push(
                MenuRow::new("Sources & Plugins")
                    .icon(&chat_icons::GLOBE)
                    .selected(tabs.contains(&SideTab::Sources))
                    .on_click(|s: &mut AppState| {
                        preserve_default_files_tab(s);
                        s.shell_ui.side_tab_add_open = false;
                        if !s.shell_ui.side_tabs.contains(&SideTab::Sources) {
                            s.shell_ui.side_tabs.push(SideTab::Sources);
                        }
                        s.shell_ui.active_side_tab = Some(SideTab::Sources);
                    })
                    .build(k, t)
                    .key("side-tab-add-sources"),
            );
        }
        // Use a transparent scrim + non-modal menu rather than `.modal(true, ..)` so Rune does not
        // hide `NativeViewPlacement::Above` inline HTML/visualization WebViews in the chat feed.
        layer.push(
            scrim("side-tabs-add-scrim", |s: &mut AppState| {
                s.shell_ui.side_tab_add_open = false;
            })
            .transition(rune::Transition::none()),
        );
        let menu = menu_card(k, t, menu_rows)
            .key("side-tabs-add-menu")
            .focus_group()
            .anchored_fit("side-tabs-add", Side::Bottom, Align::End, 6.0);
        layer.push(menu);
        s.motion_tokens().polish_pushed_popover(layer, false);
    }

    let tab_scroll = row()
        .key("side-tabs-scroll")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .center_y()
        .scroll_x()
        .child(tab_strip);

    let is_overlay = super::state::right_rail_uses_overlay(s);
    let in_titlebar = in_titlebar && !is_overlay;
    // Reserve space on the trailing edge for the pinned top-right sidebar toggle when this tab
    // bar sits inside the window's titlebar band; otherwise give tabs the full pane width.
    let trailing_pad = if in_titlebar {
        super::split_frame::INSPECTOR_TITLEBAR_TRAILING_PAD
    } else {
        layout::SPACE_SM
    };
    let mut tab_bar = row()
        .key("side-tabs-bar")
        .w_full()
        .h(layout::SHELL_TOOLBAR_HEIGHT)
        .pl(8.0)
        .pr(trailing_pad)
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_muted)
        .child(tab_scroll)
        .child(add_btn);
    if in_titlebar {
        tab_bar = tab_bar.window_drag();
    }

    if is_overlay {
        let collapse_btn = ToolbarButton::new(&shell::INSPECTOR, "Close sidebar")
            .muted(true)
            .help("Close sidebar")
            .on_click(|s: &mut AppState| {
                s.shell_ui.side_tab_add_open = false;
                s.shell_ui.right_overlay_open = false;
                s.context_sidebar.set_open(false);
            })
            .build(k, t)
            .key("side-tabs-collapse");
        tab_bar = tab_bar.child(collapse_btn);
    }

    let body = match &active {
        SideTab::Files => context_sidebar::build_files_tab_body(s, k, t, layer),
        SideTab::Context => context_sidebar::build_context_sidebar_body(s, k, t, layer),
        SideTab::Sources => crate::views::chat::sources_drawer::build_sources_drawer_body(s, k, t)
            .unwrap_or_else(|| context_sidebar::build_files_tab_body(s, k, t, layer)),
        tab @ SideTab::File { .. } if s.shell_ui.preview_maximized && is_open_file(s, tab) => {
            maximized_hint(k, t)
        }
        SideTab::File { path, .. } => {
            let active_ws = active_preview_workspace_id(s);
            let preview = s
                .active_file_preview
                .as_ref()
                .filter(|p| p.path == *path && active_ws == Some(p.workspace_id.as_str()))
                .or_else(|| open_file_preview(s, path));
            if let Some(preview) = preview {
                banners::build_inline_file_preview(s, preview, k, t, true)
            } else {
                context_sidebar::build_files_tab_body(s, k, t, layer)
            }
        }
    };

    col()
        .key("side-tabs-panel")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(t.panel_bg)
        .child(tab_bar)
        .child(
            col()
                .key("side-tabs-body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(body.transition(rune::Transition::none())),
        )
}

/// Takes the place of a file that is shown in the main area. The same file twice would share its
/// element keys and its layout.
fn maximized_hint(k: &Kit, t: &ThemeTokens) -> El {
    col()
        .key("side-tab-maximized")
        .w_full()
        .grow(1.0)
        .center()
        .gap(layout::SPACE_SM)
        .px(layout::SPACE_LG)
        .child(
            text("This file is open in the main area.")
                .font(t.body)
                .color(t.text_muted),
        )
        .child(
            secondary_button("Show it here")
                .on_press(|s: &mut AppState| s.shell_ui.preview_maximized = false)
                .build(k)
                .key("side-tab-restore"),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{FilePreviewState, ThreadRecord, UsageSummary};

    #[test]
    fn opening_context_from_default_sidebar_keeps_files_tab() {
        let mut s = AppState::default();
        s.shell_ui.viewport_width = 1280.0;
        // Sidebar opens with empty side_tabs, showing default Files.
        assert!(s.shell_ui.side_tabs.is_empty());
        open_context_tab(&mut s);
        let (tabs, active) = effective_side_tabs(&s);
        assert_eq!(tabs, vec![SideTab::Files, SideTab::Context]);
        assert_eq!(active, Some(SideTab::Context));

        // Explicitly closing Files keeps it closed when opening another tab.
        close_side_tab(&mut s, &SideTab::Files);
        open_sources_tab(&mut s, "m-1".into(), Vec::new(), Vec::new());
        let (tabs, active) = effective_side_tabs(&s);
        assert_eq!(tabs, vec![SideTab::Context, SideTab::Sources]);
        assert_eq!(active, Some(SideTab::Sources));
    }

    #[test]
    fn file_type_icons_cover_major_formats() {
        assert_eq!(
            icons::file_type_icon("chart.png").0.name,
            "cowork-file-image"
        );
        assert_eq!(icons::file_type_icon("logo.svg").0.name, "cowork-file-svg");
        assert_eq!(icons::file_type_icon("spec.pdf").0.name, "cowork-file-pdf");
        assert_eq!(
            icons::file_type_icon("brief.docx").0.name,
            "cowork-file-doc"
        );
        assert_eq!(
            icons::file_type_icon("sheet.xlsx").0.name,
            "cowork-file-spreadsheet"
        );
        assert_eq!(
            icons::file_type_icon("deck.pptx").0.name,
            "cowork-file-presentation"
        );
        assert_eq!(
            icons::file_type_icon("README.md").0.name,
            "cowork-file-markdown"
        );
        // Files with macros and templates look like any other of their kind.
        for (name, icon) in [
            ("memo.docm", "cowork-file-doc"),
            ("memo.dotx", "cowork-file-doc"),
            ("book.xlsm", "cowork-file-spreadsheet"),
            ("book.xltx", "cowork-file-spreadsheet"),
            ("deck.pptm", "cowork-file-presentation"),
            ("deck.pot", "cowork-file-presentation"),
        ] {
            assert_eq!(icons::file_type_icon(name).0.name, icon, "{name}");
        }
        assert_eq!(icons::file_type_icon("main.rs").0.name, "cowork-file-code");
        assert_eq!(
            icons::file_type_icon("config.json").0.name,
            "cowork-file-json"
        );
        assert_eq!(
            icons::file_type_icon("bundle.zip").0.name,
            "cowork-file-archive"
        );
        assert_eq!(
            icons::file_type_icon("clip.mp3").0.name,
            "cowork-file-audio"
        );
        assert_eq!(
            icons::file_type_icon("demo.mp4").0.name,
            "cowork-file-video"
        );
        assert_eq!(
            icons::file_type_icon("app.sqlite").0.name,
            "cowork-file-database"
        );
    }

    #[test]
    fn side_tabs_default_to_files_and_separate_context() {
        let mut s = AppState::default();
        s.shell_ui.viewport_width = 1280.0;

        let (tabs, active) = effective_side_tabs(&s);
        assert_eq!(tabs, vec![SideTab::Files]);
        assert_eq!(active, Some(SideTab::Files));

        open_files_tab(&mut s);
        open_context_tab(&mut s);
        assert!(s.context_sidebar.is_open());
        assert_eq!(s.shell_ui.active_side_tab, Some(SideTab::Context));

        open_sources_tab(&mut s, "m-1".into(), Vec::new(), Vec::new());
        assert_eq!(s.shell_ui.side_tabs.len(), 3);
        assert_eq!(s.shell_ui.active_side_tab, Some(SideTab::Sources));

        s.active_workspace_id = Some("ws-1".into());
        s.active_file_preview = Some(FilePreviewState {
            workspace_id: "ws-1".into(),
            path: "/tmp/demo.png".into(),
            title: "demo.png".into(),
            ..Default::default()
        });
        s.shell_ui.open_file_previews.insert(
            ("ws-1".into(), "/tmp/demo.png".into()),
            s.active_file_preview.clone().unwrap(),
        );
        open_file_tab(&mut s, "/tmp/demo.png".into(), "demo.png".into());
        let pdf_preview = FilePreviewState {
            workspace_id: "ws-1".into(),
            path: "/tmp/report.pdf".into(),
            title: "report.pdf".into(),
            ..Default::default()
        };
        s.shell_ui.open_file_previews.insert(
            ("ws-1".into(), "/tmp/report.pdf".into()),
            pdf_preview.clone(),
        );
        s.active_file_preview = Some(pdf_preview);
        open_file_tab(&mut s, "/tmp/report.pdf".into(), "report.pdf".into());
        let (tabs, active) = effective_side_tabs(&s);
        assert_eq!(tabs.len(), 5);
        assert_eq!(
            active,
            Some(SideTab::File {
                path: "/tmp/report.pdf".into(),
                title: "report.pdf".into(),
            })
        );
        close_side_tab(
            &mut s,
            &SideTab::File {
                path: "/tmp/report.pdf".into(),
                title: "report.pdf".into(),
            },
        );
        let (tabs, active) = effective_side_tabs(&s);
        assert_eq!(tabs.len(), 4);
        assert_eq!(
            active,
            Some(SideTab::File {
                path: "/tmp/demo.png".into(),
                title: "demo.png".into(),
            })
        );

        close_side_tab(&mut s, &SideTab::Sources);
        assert!(s.chat_ui.active_sources_drawer.is_none());
        assert!(s.context_sidebar.is_open());

        close_side_tab(
            &mut s,
            &SideTab::File {
                path: "/tmp/demo.png".into(),
                title: "demo.png".into(),
            },
        );
        assert_eq!(s.shell_ui.active_side_tab, Some(SideTab::Context));

        close_side_tab(&mut s, &SideTab::Context);
        assert_eq!(s.shell_ui.active_side_tab, Some(SideTab::Files));

        close_side_tab(&mut s, &SideTab::Files);
        assert!(!s.context_sidebar.is_open());
    }

    #[test]
    fn renders_unified_side_tabs_and_title_usage_dropdown() {
        use rune::{Cx, Env, Runtime};

        let mut s = AppState::default();
        s.onboarding.completed = true;
        s.shell_ui.viewport_width = 1280.0;
        s.threads.push(ThreadRecord {
            id: "t-1".into(),
            title: "New Google Gemini Model Releases".into(),
            provider: Some("google".into()),
            model: Some("gemini-4-example-b-eap".into()),
            ..Default::default()
        });
        s.dispatch(Action::Navigate(crate::actions::NavAction::OpenThread(
            "t-1".into(),
        )));
        let rt_state = s.thread_runtime_by_id.entry("t-1".into()).or_default();
        rt_state.usage = Some(UsageSummary {
            input_tokens: 1_240_000,
            output_tokens: 62_000,
            cached_tokens: 890_000,
            estimated_cost_usd: Some(1.84),
            ..Default::default()
        });
        open_files_tab(&mut s);
        open_context_tab(&mut s);
        open_sources_tab(
            &mut s,
            "m-1".into(),
            vec![CitationSource {
                url: "https://vertexaisearch.cloud.google.com/grounding-api-redirect/tok1".into(),
                title: Some("9to5google.com".into()),
                domain: None,
            }],
            vec![ToolSourceEntry {
                id: "tz-1".into(),
                tool_name: "mcp__gmail__read_message".into(),
                title: None,
                status: crate::state::ToolRunStatus::Completed,
                input: serde_json::json!({}),
                output: None,
                error: None,
            }],
        );
        s.shell_ui.toolbar_popover_open = true;

        fn view(state: &AppState, cx: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            crate::views::shell::view(state, cx, &k, &t)
        }

        let mut rt = Runtime::new(s, view, (1280.0, 760.0), Env::new(false, 2.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        assert!(rt.find("topbar-quick-chat").is_none());
        assert!(rt.find("topbar-usage-chip").is_none());
        assert!(rt.find("topbar-title-trigger").is_some());
        assert!(rt.find("topbar-inspector-toggle").is_some());
        assert!(rt.find("side-tabs-bar").is_some());
        assert!(rt.find("side-tab:files").is_some());
        assert!(rt.find("side-tab:context").is_some());
        assert!(rt.find("side-tab:sources").is_some());
        assert!(rt.find("side-tabs-add").is_some());
    }

    #[test]
    fn effective_side_tabs_deduplicates_file_tab_by_path_when_title_changes() {
        let mut s = AppState {
            active_workspace_id: Some("ws-1".into()),
            ..Default::default()
        };
        s.shell_ui.side_tabs = vec![SideTab::File {
            path: "/tmp/report.pdf".into(),
            title: "report.pdf".into(),
        }];
        s.active_file_preview = Some(FilePreviewState {
            workspace_id: "ws-1".into(),
            path: "/tmp/report.pdf".into(),
            title: "Quarterly Report".into(),
            ..Default::default()
        });

        let (tabs, _) = effective_side_tabs(&s);
        let matching = tabs
            .iter()
            .filter(|t| matches!(t, SideTab::File { path, .. } if path == "/tmp/report.pdf"))
            .count();
        assert_eq!(matching, 1);
    }

    #[test]
    fn a_maximized_file_is_shown_once() {
        let mut s = AppState {
            scene_mode: true,
            active_workspace_id: Some("ws-1".into()),
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.shell_ui.viewport_width = 1280.0;
        let file = |name: &str| FilePreviewState {
            workspace_id: "ws-1".into(),
            path: format!("/tmp/{name}"),
            title: name.into(),
            content: Some("One line".into()),
            ..Default::default()
        };
        let open = |s: &mut AppState, name: &str| {
            s.dispatch(Action::Shell(ShellAction::OpenFilePreview(Box::new(file(
                name,
            )))));
        };
        let view = |s: &AppState, cx: &mut rune::Cx<AppState>| {
            let (kit, tokens) = crate::theme::build_kit(false, false, false);
            crate::views::shell::view(s, cx, &kit, &tokens)
        };
        open_files_tab(&mut s);
        s.shell_ui.preview_maximized = true;
        open(&mut s, "a.txt");
        // The list of files stays in reach.
        assert_eq!(effective_side_tabs(&s).1, Some(SideTab::Files));
        let mut rt = rune::Runtime::new(s, view, (1280.0, 820.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let is_in_rail = |rt: &rune::Runtime<AppState>| {
            let rail = rt.presented("side-tabs-panel").unwrap().0;
            rt.presented("file-preview-header").unwrap().0[0] >= rail[0]
        };
        assert!(!is_in_rail(&rt));
        assert!(rt.find("side-tab-restore").is_none());

        let tab = effective_side_tabs(&rt.state).0.pop().unwrap();
        rt.update(move |s, _| s.dispatch(Action::Shell(ShellAction::SelectSideTab(tab.clone()))));
        rt.frame(0.0);
        assert!(!is_in_rail(&rt));
        let (x, y) = rt.find("side-tab-restore").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(!rt.state.shell_ui.preview_maximized);
        assert!(is_in_rail(&rt));
        assert!(rt.find("side-tab-restore").is_none());
    }

    #[test]
    fn open_file_tab_and_effective_side_tabs_deduplicate_by_path() {
        let mut s = AppState {
            active_workspace_id: Some("ws-1".into()),
            ..Default::default()
        };
        s.shell_ui.viewport_width = 1280.0;
        let path = "/tmp/report.pdf".to_string();
        s.active_file_preview = Some(FilePreviewState {
            workspace_id: "ws-1".into(),
            path: path.clone(),
            title: "Quarterly Report".into(),
            ..Default::default()
        });

        open_file_tab(&mut s, path.clone(), "report.pdf".into());
        open_file_tab(&mut s, path.clone(), "Quarterly Report".into());
        let expected = SideTab::File {
            path: path.clone(),
            title: "Quarterly Report".into(),
        };
        assert_eq!(s.shell_ui.side_tabs, vec![SideTab::Files, expected.clone()]);
        assert_eq!(s.shell_ui.active_side_tab, Some(expected.clone()));

        // Even if duplicate entries with the same path already exist in `side_tabs`,
        // `effective_side_tabs` emits only one tab per path.
        s.shell_ui.side_tabs.push(SideTab::File {
            path: path.clone(),
            title: "Stale Title".into(),
        });
        let (tabs, active) = effective_side_tabs(&s);
        assert_eq!(tabs, vec![SideTab::Files, expected.clone()]);
        assert_eq!(active, Some(expected));

        // Re-opening via `open_file_tab` also collapses any pre-existing duplicate entries.
        open_file_tab(&mut s, path.clone(), "Final Report".into());
        let final_tab = SideTab::File {
            path,
            title: "Final Report".into(),
        };
        assert_eq!(
            s.shell_ui.side_tabs,
            vec![SideTab::Files, final_tab.clone()]
        );
        assert_eq!(s.shell_ui.active_side_tab, Some(final_tab));
    }

    #[test]
    fn open_file_previews_and_active_preview_are_scoped_per_workspace() {
        let mut s = AppState::default();
        let path = "/shared/README.md".to_string();
        let tab = SideTab::File {
            path: path.clone(),
            title: "README.md".into(),
        };
        let preview_a = FilePreviewState {
            workspace_id: "ws-a".into(),
            path: path.clone(),
            title: "README.md".into(),
            content: Some("from-a".into()),
            ..Default::default()
        };
        let preview_b = FilePreviewState {
            workspace_id: "ws-b".into(),
            path: path.clone(),
            title: "README.md".into(),
            content: Some("from-b".into()),
            ..Default::default()
        };
        s.shell_ui
            .open_file_previews
            .insert(("ws-a".into(), path.clone()), preview_a.clone());
        s.shell_ui
            .open_file_previews
            .insert(("ws-b".into(), path.clone()), preview_b);
        s.active_workspace_id = Some("ws-a".into());
        s.active_file_preview = Some(preview_a);
        open_file_tab(&mut s, path.clone(), "README.md".into());

        assert_eq!(
            open_file_preview(&s, &path).and_then(|p| p.content.as_deref()),
            Some("from-a")
        );
        s.active_workspace_id = Some("ws-b".into());
        assert_eq!(
            open_file_preview(&s, &path).and_then(|p| p.content.as_deref()),
            Some("from-b")
        );

        // Switching to a workspace without that file hides the tab even if active_file_preview is stale.
        s.active_workspace_id = Some("ws-c".into());
        let (tabs_c, _) = effective_side_tabs(&s);
        assert!(!tabs_c.contains(&tab));

        // Closing the tab in ws-a leaves ws-b's preview and tab intact.
        s.active_workspace_id = Some("ws-a".into());
        close_side_tab(&mut s, &tab);
        assert!(
            !s.shell_ui
                .open_file_previews
                .contains_key(&("ws-a".into(), path.clone()))
        );
        assert!(
            s.shell_ui
                .open_file_previews
                .contains_key(&("ws-b".into(), path.clone()))
        );
        s.active_workspace_id = Some("ws-b".into());
        let (tabs_b, _) = effective_side_tabs(&s);
        assert!(tabs_b.contains(&tab));
    }
}
