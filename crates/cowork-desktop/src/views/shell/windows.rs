//! Secondary desktop shells: Menu Bar Utility popover window and Quick Chat floating shell.

use rune::{Cx, El, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::shell::RowStatus;
use rune_kit::{ControlSize, Kit, glyphs};

use crate::actions::{Action, NavAction, ShellAction};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::SubviewOutput;
use crate::views::base::{
    EmptyState, ListRow, NavHeader, NavRow, ToolbarButton, Trailing, content_card, ghost_button,
    hairline, primary_button, secondary_button, soft_badge,
};
use crate::views::chat::components::status_badge_for;

use super::{helpers, icons};

/// The space shared by a secondary window's title and actions, after native controls.
struct Header {
    band: El,
    available: f32,
    native_close: bool,
}

fn window_header(cx: &Cx<AppState>, t: &ThemeTokens, key: &'static str) -> Header {
    let chrome = cx.chrome_insets();
    let leading = chrome.leading.max(cx.titlebar_inset());
    let left = leading + layout::SPACE_MD;
    let right = chrome.trailing + layout::SPACE_SM;
    let available = (cx.window_size().0 - left - right).max(0.0);
    Header {
        band: row()
            .key(key)
            .w_full()
            .h(chrome.height.max(layout::SHELL_TOOLBAR_HEIGHT))
            .pl(left)
            .pr(right)
            .gap(if available < 150.0 {
                2.0
            } else if available < 200.0 {
                4.0
            } else {
                8.0
            })
            .center_y()
            .window_drag()
            .fill(t.panel_bg),
        available,
        native_close: leading > 0.0 || chrome.trailing > 0.0,
    }
}

fn close_button(k: &Kit, t: &ThemeTokens, label: &'static str) -> El {
    ToolbarButton::new(&glyphs::CLOSE, label)
        .muted(true)
        .help(label)
        .on_click_tx(|_, tx| tx.close_window())
        .build(k, t)
}

fn project_label(t: &ThemeTokens, name: &str, width: f32) -> El {
    text(name.to_owned())
        .font(t.caption)
        .color(t.text_muted)
        .max_w(width)
        .min_w(0.0)
        .truncate()
        .help(name.to_owned())
}

/// Render the compact Menu Bar Utility shell when `s.window_mode == WindowMode::Utility`.
pub fn build_utility_window(s: &AppState, cx: &mut Cx<AppState>, k: &Kit, t: &ThemeTokens) -> El {
    let active_ws = s
        .active_workspace_id
        .as_deref()
        .and_then(|id| s.workspaces.iter().find(|w| w.id == id && !w.one_off_chat))
        .or_else(|| s.workspaces.iter().find(|w| !w.one_off_chat));

    let recent_threads: Vec<_> = s
        .threads
        .iter()
        .filter(|th| th.is_standard_chat())
        .take(6)
        .collect();
    let busy_count = s
        .thread_runtime_by_id
        .values()
        .filter(|rt| rt.streaming || rt.pending_turn_count > 0 || rt.active_turn_id.is_some())
        .count();

    let Header {
        band, available, ..
    } = window_header(cx, t, "utility-header");
    let mut header = band
        .children(
            (available >= 124.0).then(|| icon(&icons::SPARKLES, layout::ICON_SM).color(t.accent)),
        )
        .child(
            text("Cowork")
                .font(if available < 112.0 {
                    t.ui_small
                } else {
                    k.ty.ui_medium
                })
                .color(t.text_base)
                .min_w(0.0)
                .truncate(),
        );
    if busy_count > 0 && available >= 210.0 {
        header = header.child(soft_badge(k, t, format!("{busy_count} active")));
    }
    header = header.child(spacer()).child(
        ToolbarButton::new(&icons::POPOUT, "Open main window")
            .muted(true)
            .help("Open main window")
            .on_click_tx(|s: &mut AppState, tx| {
                s.dispatch(Action::Shell(ShellAction::FocusMainWindow {
                    open_new_chat_workspace: None,
                    open_thread_id: None,
                }));
                tx.close_window();
            })
            .build(k, t)
            .key("utility-open-main"),
    );

    // The active project: an outlined card holding a list row (icon, name, muted path).
    let ws_summary = active_ws.map(|ws| {
        content_card(
            t,
            el().w_full().px(layout::SPACE_XS).child(
                ListRow::new(ws.name.clone())
                    .subtitle(ws.path.clone())
                    .leading(icon(&icons::FOLDER, layout::ROW_ICON).color(t.text_muted))
                    .build(k, t),
            ),
        )
    });

    let quick_actions = row()
        .key("utility-quick-actions")
        .w_full()
        .gap(layout::SPACE_SM)
        .child({
            let ws_id = active_ws.map(|w| w.id.clone());
            primary_button("New chat")
                .icon(&icons::PLUS)
                .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                    s.dispatch(Action::Shell(ShellAction::FocusMainWindow {
                        open_new_chat_workspace: Some(ws_id.clone().unwrap_or_default()),
                        open_thread_id: None,
                    }));
                    tx.close_window();
                })
                .build(k)
        })
        .child(
            secondary_button("Quick Chat")
                .icon(&icons::MESSAGE)
                .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                    s.dispatch(Action::Shell(ShellAction::OpenQuickChatWindow));
                    tx.close_window();
                })
                .build(k),
        );

    let thread_list = if recent_threads.is_empty() {
        // Fills the window's remaining height, so an empty recent list reads as a finished
        // empty state rather than one line of text above blank space.
        col()
            .key("utility-recent-empty")
            .w_full()
            .grow(1.0)
            .min_h(132.0)
            .items_center()
            .justify_center()
            .child(
                EmptyState::new("No recent conversations")
                    .icon(&icons::MESSAGE)
                    .subtitle("Chats you start will show up here.")
                    .build(k, t),
            )
    } else {
        col()
            .w_full()
            .gap(1.0)
            .children(recent_threads.into_iter().map(|th| {
                let status = helpers::thread_row_status(s, th);
                let tid = th.id.clone();

                let mut item_row = NavRow::new(th.title.clone()).icon(&icons::MESSAGE);
                if matches!(status, Some(RowStatus::Busy)) {
                    item_row = item_row.trailing(Trailing::El(status_badge_for(k, t, "running")));
                } else if matches!(status, Some(RowStatus::Attention)) {
                    item_row = item_row.trailing(Trailing::El(status_badge_for(
                        k,
                        t,
                        "waiting_for_input",
                    )));
                }
                let row_el = item_row
                    .on_click_tx(move |s: &mut AppState, tx| {
                        s.dispatch(Action::Shell(ShellAction::FocusMainWindow {
                            open_new_chat_workspace: None,
                            open_thread_id: Some(tid.clone()),
                        }));
                        tx.close_window();
                    })
                    .build(k, t)
                    .key(format!("util-th-{}", th.id));
                s.motion_tokens().apply_tactile_press(row_el)
            }))
    };

    let (hover_enter, hover_exit) = s.motion_tokens().hover_motion();
    col()
        .key("menu-bar-utility-shell")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(t.panel_bg)
        .hover_motion_within(hover_enter, hover_exit)
        .child(header)
        .child(hairline(t))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .w_full()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(12.0)
                .padding(layout::SPACE_LG)
                .gap(layout::SPACE_MD)
                .children(ws_summary)
                .child(quick_actions)
                .child(
                    col()
                        .w_full()
                        .grow(1.0)
                        .gap(1.0)
                        .child(NavHeader::new("Recent conversations").build(k, t))
                        .child(thread_list),
                ),
        )
}

/// Render the Quick Chat floating shell when `s.window_mode == WindowMode::QuickChat`.
pub fn build_quick_chat_window(
    s: &AppState,
    cx: &mut Cx<AppState>,
    k: &Kit,
    t: &ThemeTokens,
    chat_subview: SubviewOutput,
) -> El {
    let Header {
        band,
        available,
        native_close,
    } = window_header(cx, t, "quick-chat-header");
    let ws_name = s
        .active_workspace_id
        .as_deref()
        .and_then(|id| s.workspaces.iter().find(|w| w.id == id && !w.one_off_chat))
        .map(|w| w.name.as_str());

    let new_chat_ws = s.active_workspace_id.clone();
    let header = band
        .children(
            (available >= 180.0).then(|| icon(&icons::SPARKLES, layout::ICON_SM).color(t.accent)),
        )
        .child(
            text(if available < 136.0 {
                "Chat"
            } else {
                "Quick Chat"
            })
            .key("quick-chat-title")
            .label("Quick Chat")
            .font(if available < 150.0 {
                t.ui_small
            } else {
                k.ty.ui_medium
            })
            .color(t.text_base)
            .min_w(0.0)
            .truncate(),
        )
        .children(
            ws_name
                .filter(|_| available >= 300.0)
                .map(|name| project_label(t, name, available - 240.0)),
        )
        .child(spacer())
        .child(
            ToolbarButton::new(&icons::PLUS, "New chat")
                .muted(true)
                .help("New chat")
                .on_click_tx(move |s: &mut AppState, tx| {
                    s.dispatch_tx(
                        Action::Navigate(NavAction::OpenNewChat {
                            workspace_id: new_chat_ws.clone(),
                        }),
                        tx,
                    );
                })
                .build(k, t)
                .key("quick-chat-new-chat"),
        )
        .child(
            ToolbarButton::new(&icons::POPOUT, "Pop out")
                .muted(true)
                .help("Open in main window")
                .on_click_tx(|s: &mut AppState, tx| {
                    let active_thread_id = s.route().active_thread_id.clone();
                    let open_new_chat_workspace = if active_thread_id.is_some() {
                        None
                    } else {
                        Some(match s.landing_workspace_id.as_deref() {
                            Some(crate::state::ONE_OFF_LANDING_SENTINEL) => String::new(),
                            Some(ws_id) => ws_id.to_string(),
                            None => s.active_workspace_id.clone().unwrap_or_default(),
                        })
                    };
                    s.dispatch(Action::Shell(ShellAction::FocusMainWindow {
                        open_new_chat_workspace,
                        open_thread_id: active_thread_id,
                    }));
                    s.dispatch(Action::Shell(ShellAction::SetQuickChatOpen(false)));
                    tx.close_window();
                })
                .build(k, t)
                .key("quick-chat-pop-out"),
        )
        .children(
            (!native_close).then(|| close_button(k, t, "Close Quick Chat").key("quick-chat-close")),
        );

    let (hover_enter, hover_exit) = s.motion_tokens().hover_motion();
    let frame = col()
        .key("quick-chat-shell")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(t.app_bg)
        .hover_motion_within(hover_enter, hover_exit)
        .child(header)
        .child(hairline(t))
        .child(
            el().grow(1.0)
                .shrink()
                .min_h(0.0)
                .w_full()
                .child(chat_subview.content),
        );

    rune_kit::root(
        frame,
        super::overlays::build_overlays(s, k, t, chat_subview.overlays),
    )
}

/// Render a focused single-chat window opened from the sidebar.
pub fn build_thread_window(
    s: &AppState,
    cx: &mut Cx<AppState>,
    k: &Kit,
    t: &ThemeTokens,
    chat_subview: SubviewOutput,
) -> El {
    let Header {
        band,
        available,
        native_close,
    } = window_header(cx, t, "thread-window-header");
    let active_thread = s
        .route()
        .active_thread_id
        .as_deref()
        .and_then(|thread_id| s.threads.iter().find(|thread| thread.id == thread_id));
    let title = active_thread
        .map(|thread| {
            if thread.title.trim().is_empty() {
                "Untitled chat"
            } else {
                thread.title.as_str()
            }
        })
        .unwrap_or("Chat unavailable");
    let project_name = active_thread
        .map(|thread| thread.effective_project_id())
        .and_then(|project_id| {
            s.workspaces
                .iter()
                .find(|workspace| workspace.id == project_id)
        })
        .filter(|workspace| !workspace.one_off_chat)
        .map(|workspace| workspace.name.as_str());
    let thread_for_main = s.route().active_thread_id.clone();
    let open_main = move |s: &mut AppState, _: &mut rune::Tx| {
        s.dispatch(Action::Shell(ShellAction::FocusMainWindow {
            open_new_chat_workspace: None,
            open_thread_id: thread_for_main.clone(),
        }));
    };
    let open_main_button = if available < 250.0 {
        ToolbarButton::new(&icons::POPOUT, "Open in main")
            .muted(true)
            .help("Open in main window")
            .on_click_tx(open_main)
            .build(k, t)
    } else {
        ghost_button("Open in main")
            .control_size(ControlSize::Small)
            .on_press(open_main)
            .build(k)
    };

    let header = band
        .child(icon(&icons::MESSAGE, layout::ICON_SM).color(t.accent))
        .child(
            text(title)
                .key("thread-window-title")
                .help(title.to_string())
                .font(k.ty.ui_medium)
                .color(t.text_base)
                .min_w(0.0)
                .truncate()
                .grow(1.0)
                .shrink(),
        )
        .children(
            project_name
                .filter(|_| available >= 400.0)
                .map(|name| project_label(t, name, available * 0.28)),
        )
        .child(open_main_button.key("thread-window-open-main"))
        .children(
            (!native_close)
                .then(|| close_button(k, t, "Close chat window").key("thread-window-close")),
        );

    let body = if active_thread.is_some() {
        el().grow(1.0)
            .shrink()
            .min_h(0.0)
            .w_full()
            .child(chat_subview.content)
    } else {
        EmptyState::new("Chat unavailable")
            .subtitle("This chat was deleted or is no longer available in this window.")
            .build(k, t)
            .key("thread-window-unavailable")
    };

    let (hover_enter, hover_exit) = s.motion_tokens().hover_motion();
    let frame = col()
        .key("thread-window-shell")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(t.app_bg)
        .hover_motion_within(hover_enter, hover_exit)
        .child(header)
        .child(hairline(t))
        .child(body);

    rune_kit::root(
        frame,
        super::overlays::build_overlays(s, k, t, chat_subview.overlays),
    )
}
