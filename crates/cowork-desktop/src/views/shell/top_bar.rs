//! Top application toolbar with history navigation, active thread metadata, usage badge, and rail toggles.
//!
//! Ported from `apps/desktop/src/ui/layout/AppTopBar.tsx` and `PlatformTopBarChrome.tsx`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use rune::{Cx, El, ScrollSpec, col, el, memo, row, spacer, text};
use rune_kit::shell;
use rune_kit::{ControlSize, Kit, Placement, Popover, Spinner};

use crate::actions::{Action, ChatAction, NavAction, ShellAction};
use crate::router::ViewId;
use crate::state::{AppState, ThreadRuntime, UsageSummary};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    MenuRow, Tone, ToolbarButton, danger_button, ghost_button, hairline, quiet_button, soft_badge,
};
use crate::views::shell::helpers::{
    COMPACT_BREAKPOINT, NARROW_BREAKPOINT, format_estimated_cost_usd, format_optional_cost_with,
    format_tokens,
};
use crate::views::shell::icons;
use crate::views::shell::split_frame::ShellToolbar;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum ToolbarMode {
    Full,
    Compact,
    Actions,
    /// Room for the application menu, Stop or Navigation, and Chat actions.
    Icons,
    /// Two buttons. The application menu takes the leading slot while open.
    Minimal,
}

/// Reserve the native buttons and the in-window menu before adding chat controls.
pub(super) fn toolbar_mode(s: &AppState, caption_width: f32) -> ToolbarMode {
    let usable = s.shell_ui.layout_width() - caption_width;
    let available = usable - compact_menu_width(s);
    if usable < 150.0 {
        ToolbarMode::Minimal
    } else if available < 150.0 {
        ToolbarMode::Icons
    } else if available < 380.0 {
        ToolbarMode::Actions
    } else if available < 580.0 {
        ToolbarMode::Compact
    } else {
        ToolbarMode::Full
    }
}

impl ToolbarMode {
    fn icons_only(self) -> bool {
        matches!(self, Self::Icons | Self::Minimal)
    }

    fn actions_menu(self) -> bool {
        self == Self::Actions || self.icons_only()
    }
}

fn append_caption_reserve(toolbar: ShellToolbar, chrome: rune::ChromeInsets) -> ShellToolbar {
    if chrome.trailing > 0.0 {
        // `FullBleedSplit` drops outer trailing padding when `chrome.trailing > 0` so this spacer
        // sits flush with the native caption buttons; `SPACE_XS` plus the toolbar's `4`pt row gap
        // keeps `SPACE_SM` (`8`pt) of clearance beside them, matching secondary window headers.
        toolbar.trailing(
            el().key("topbar-caption-reserve")
                .w(chrome.trailing)
                .ml(layout::SPACE_XS)
                .h(1.0)
                .a11y_hidden(),
        )
    } else {
        toolbar
    }
}

/// The application menu, its divider with margins, and two inter-item gaps.
fn compact_menu_width(s: &AppState) -> f32 {
    if s.shell_ui.layout_width() < NARROW_BREAKPOINT && s.shell_ui.menu_bar.is_bar_visible(s) {
        layout::TOOLBAR_BUTTON_SIZE + 1.0 + 4.0 * layout::SPACE_XS
    } else {
        0.0
    }
}

/// Move the page name into the scrollable introduction if the toolbar only fits icons.
pub(crate) fn settings_title_on_page(s: &AppState, cx: &Cx<AppState>) -> bool {
    let chrome = cx.chrome_insets();
    toolbar_mode(s, chrome.leading.max(cx.titlebar_inset()) + chrome.trailing).icons_only()
}

/// Builds the Settings surface toolbar hosted inside the full-bleed split frame.
#[allow(clippy::too_many_arguments)]
pub fn build_settings_toolbar(
    s: &AppState,
    cx: &Cx<AppState>,
    k: &Kit,
    t: &ThemeTokens,
    narrow: bool,
    primary_width: f32,
    title: &str,
    workspace_badge: Option<&str>,
    header_actions: Vec<El>,
) -> ShellToolbar {
    let chrome = cx.chrome_insets();
    let mut toolbar = ShellToolbar::new();

    if narrow {
        let drawer_open = s.settings_ui.mobile_nav_open;
        toolbar = toolbar.leading(
            ToolbarButton::new(&shell::SIDEBAR, "Settings navigation")
                .muted(true)
                .open(drawer_open)
                .help(if drawer_open {
                    "Close settings navigation"
                } else {
                    "Open settings navigation"
                })
                .on_click(|s: &mut AppState| {
                    s.settings_ui.mobile_nav_open = !s.settings_ui.mobile_nav_open;
                    if s.settings_ui.mobile_nav_open {
                        s.shell_ui.right_overlay_open = false;
                    }
                })
                .build(k, t)
                .key("topbar-narrow-settings-nav-toggle"),
        );
    }

    let title_on_page = settings_title_on_page(s, cx);
    if let Some(menu_strip) =
        super::menu_bar::build_menu_bar_strip(s, k, t, Some(primary_width), chrome.trailing)
    {
        toolbar = toolbar.leading(menu_strip);
        if !title_on_page {
            toolbar = toolbar.leading(menu_strip_divider(t));
        }
    }

    if !title_on_page {
        let mut heading = row()
            .key("settings-toolbar-heading")
            .items_center()
            .gap(8.0)
            .min_w(0.0)
            .shrink()
            .transition(rune::Transition::none())
            .child(
                text(title)
                    .font(t.title_sm)
                    .color(t.text_base)
                    .min_w(0.0)
                    .shrink()
                    .truncate()
                    .help(title.to_owned()),
            );
        if let Some(badge_label) = workspace_badge {
            heading = heading.child(
                soft_badge(k, t, badge_label)
                    .max_w(160.0)
                    .help(badge_label.to_owned()),
            );
        }
        toolbar = toolbar.leading(heading);
    }

    for action in header_actions {
        toolbar = toolbar.trailing(action.transition(rune::Transition::none()));
    }

    append_caption_reserve(toolbar, chrome)
}

/// The short vertical hairline between the in-window menu strip and the toolbar's heading.
fn menu_strip_divider(t: &ThemeTokens) -> El {
    el().w(1.0)
        .h(14.0)
        .mx(layout::SPACE_XS)
        .fill(t.border_muted)
        .a11y_hidden()
}

/// Back and forward history buttons. They sit beside the sidebar toggle in the sidebar's title
/// bar, or in the toolbar when the sidebar is a drawer (narrow windows).
pub fn build_nav_buttons(s: &AppState, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let back_btn = ToolbarButton::new(&icons::ARROW_LEFT, "Back")
        .muted(true)
        .disabled(!s.nav.can_go_back())
        .help("Back")
        .on_click_tx(|s: &mut AppState, tx| {
            s.dispatch_tx(Action::Navigate(NavAction::GoBack), tx);
        })
        .build(k, t)
        .key("topbar-back");

    let forward_btn = ToolbarButton::new(&icons::ARROW_RIGHT, "Forward")
        .muted(true)
        .disabled(!s.nav.can_go_forward())
        .help("Forward")
        .on_click_tx(|s: &mut AppState, tx| {
            s.dispatch_tx(Action::Navigate(NavAction::GoForward), tx);
        })
        .build(k, t)
        .key("topbar-forward");
    vec![back_btn, forward_btn]
}

fn toggle_drawer(s: &mut AppState) {
    s.shell_ui.toolbar_popover_open = false;
    s.shell_ui.left_overlay_open = !s.shell_ui.left_overlay_open;
    if s.shell_ui.left_overlay_open {
        s.shell_ui.right_overlay_open = false;
    }
}

/// Builds the main pane toolbar in the full-bleed title bar.
pub fn build_toolbar(
    s: &AppState,
    cx: &Cx<AppState>,
    k: &Kit,
    t: &ThemeTokens,
    primary_width: f32,
    include_nav: bool,
    layer: &mut Vec<El>,
) -> ShellToolbar {
    let chrome = cx.chrome_insets();
    let narrow = s.shell_ui.layout_width() < NARROW_BREAKPOINT;
    let compact = s.shell_ui.layout_width() < COMPACT_BREAKPOINT;
    let mode = toolbar_mode(s, chrome.leading.max(cx.titlebar_inset()) + chrome.trailing);

    let title: &str = match s.route().view {
        ViewId::Task => s
            .active_task
            .as_ref()
            .map(|task| task.summary.title.as_str())
            .unwrap_or("Tasks"),
        _ => s
            .active_thread()
            .map(|tr| {
                if tr.title.trim().is_empty() {
                    "Untitled chat"
                } else {
                    tr.title.as_str()
                }
            })
            .unwrap_or("New chat"),
    };

    let workspace_label = s
        .active_workspace()
        .filter(|w| !w.one_off_chat)
        .map(|w| w.name.as_str());

    let active_rt = s.active_thread_runtime();
    let is_busy = active_rt
        .is_some_and(|rt| rt.streaming || rt.pending_turn_count > 0 || rt.active_turn_id.is_some());
    let canvas_active = super::state::has_active_canvas_target(s);
    let canvas_max = canvas_active && crate::views::chat::is_canvas_maximized(s);
    // Avoid duplicating the composer Stop button on desktop-width editable chat views; keep
    // top-bar Stop when the composer is hidden/unavailable, when the turn is pending without
    // streaming, or on narrow windows where the title bar layout contract reserves Stop.
    let active_thread = s.active_thread();
    let composer_has_stop = s.route().view == ViewId::Chat
        && !canvas_max
        && active_rt.is_some_and(|rt| rt.streaming)
        && active_thread.is_some_and(|tr| {
            !s.active_task.as_ref().is_some_and(|task| {
                tr.source_task_id.as_ref() == Some(&task.summary.id) && task.summary.is_terminal()
            })
        })
        && !active_rt.is_some_and(|rt| rt.source_task.as_ref().is_some_and(|l| l.read_only));
    let motion = s.motion_tokens();
    let reduce_motion = motion.reduced;
    let active_thread_id = s.route().active_thread_id.as_deref();
    let show_topbar_stop = is_busy && active_thread_id.is_some() && (narrow || !composer_has_stop);

    let usage = active_rt.and_then(|rt| rt.usage.as_ref().map(|summary| (rt, summary)));
    let capped = usage.is_some_and(|(rt, _)| rt.usage_hard_cap_reached);
    let popover_open = s.shell_ui.toolbar_popover_open;

    let heading = {
        let mut heading = row().gap(4.0).center_y().shrink().min_w(0.0);

        if !mode.icons_only() {
            let mut label_row = row()
                .key("topbar-title-trigger")
                .ml(-6.0)
                .gap(5.0)
                .px(6.0)
                .py(3.0)
                .radius(layout::RADIUS_SM)
                .center_y()
                .shrink()
                .min_w(0.0)
                .focusable(true)
                .cursor(rune::Cursor::Pointer)
                .role("button")
                .label(format!("{title} details"))
                .help("Thread details, tokens & cost")
                .fill(if popover_open && !mode.actions_menu() {
                    t.pressed
                } else {
                    rune::Color::TRANSPARENT
                })
                .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                    s.shell_ui.toolbar_popover_open = !s.shell_ui.toolbar_popover_open;
                    tx.settle();
                });
            label_row = k.interactive_with(label_row, t.hover, t.pressed);

            if !compact && let Some(ws_name) = workspace_label {
                label_row = label_row
                    .child(
                        text(ws_name.to_owned())
                            .font(k.ty.ui)
                            .color(t.text_muted)
                            .max_w(160.0)
                            .truncate(),
                    )
                    .child(text("/").font(k.ty.ui).color(t.text_faint));
            }
            label_row = label_row.child(
                text(title.to_owned())
                    .key("topbar-title")
                    .font(k.ty.ui_medium)
                    .color(if capped { t.danger } else { k.c.text_base })
                    .min_w(0.0)
                    .shrink()
                    .truncate(),
            );
            label_row = label_row.child(rune::icon(k.glyph.chevron_down, 12.0).color(t.text_faint));

            if !mode.actions_menu() {
                let body = if !popover_open {
                    el()
                } else {
                    let mut content = col().w_full().gap(8.0);
                    // Thread metadata summary (title, workspace, model/provider).
                    let mut meta = col().w_full().gap(2.0).child(
                        text(title.to_owned())
                            .font(k.ty.ui_medium)
                            .color(t.text_base)
                            .wrap()
                            .w_full(),
                    );
                    if let Some(ws_name) = workspace_label {
                        meta = meta.child(
                            text(ws_name.to_owned())
                                .font(t.caption)
                                .color(t.text_muted)
                                .truncate(),
                        );
                    }
                    if let Some(tr) = active_thread {
                        let model_line = match (
                            tr.provider.as_deref().filter(|s| !s.is_empty()),
                            tr.model.as_deref().filter(|s| !s.is_empty()),
                        ) {
                            (Some(p), Some(m)) => Some(format!("{p} · {m}")),
                            (None, Some(m)) => Some(m.to_string()),
                            _ => None,
                        };
                        if let Some(line) = model_line {
                            meta = meta
                                .child(text(line).font(t.caption).color(t.text_faint).truncate());
                        }
                    }
                    content = content.child(meta).child(hairline(t));
                    if let Some((rt, u)) = usage {
                        content = content.child(usage_body(s, rt, u, k, t));
                    } else {
                        content = content.child(
                            text("No token usage recorded yet.")
                                .font(t.caption)
                                .color(t.text_muted),
                        );
                    }
                    k.scroll_bar(
                        content
                            .key("thread-menu-scroll")
                            .shrink()
                            .min_h(0.0)
                            .scroll(ScrollSpec {
                                stick_bottom: false,
                            })
                            .scroll_edge_fade(6.0),
                    )
                };
                let before_overlays = layer.len();
                let trigger = Popover::new("topbar-usage-popover")
                    .trigger(label_row)
                    .width(320.0)
                    .placement(Placement::BottomStart)
                    .open(popover_open)
                    .on_close(|s: &mut AppState| {
                        s.shell_ui.toolbar_popover_open = false;
                    })
                    .child(body)
                    .build(k, layer);
                s.motion_tokens()
                    .polish_pushed_popover_since(layer, before_overlays, false);
                heading = heading.child(trigger);
            } else {
                heading = heading.child(label_row);
            }
        }

        if is_busy && mode == ToolbarMode::Full {
            let busy_glyph = if reduce_motion {
                crate::views::base::status_dot(Tone::Accent.ink(t))
            } else {
                Spinner::new()
                    .size(12.0)
                    .color(Tone::Accent.ink(t))
                    .build(k)
            };
            heading = heading.child(
                row()
                    .key("topbar-busy-indicator")
                    .gap(5.0)
                    .px(layout::BADGE_PX)
                    .h(layout::BADGE_HEIGHT)
                    .radius(layout::RADIUS_SM)
                    .fill(Tone::Accent.fill(k, t))
                    .center_y()
                    .transition(
                        rune::Transition::opacity()
                            .springs(rune::SpringPair::new(
                                motion.effects.fast,
                                motion.effects.fast,
                            ))
                            .hold_layout(),
                    )
                    .motion_intent(rune::MotionIntent::NONE)
                    .child(busy_glyph)
                    .child(
                        text("Busy")
                            .font(k.ty.small_medium)
                            .color(Tone::Accent.ink(t)),
                    ),
            );
        }
        if show_topbar_stop && let Some(thread_id) = active_thread_id.map(str::to_owned) {
            heading = heading.child(
                ToolbarButton::new(&icons::STOP_CIRCLE, "Stop current turn")
                    .muted(true)
                    .help("Stop current turn")
                    .shortcut(crate::shortcut_label("Cmd+."))
                    .on_click(move |s: &mut AppState| {
                        s.dispatch(Action::Chat(ChatAction::CancelTurn {
                            thread_id: thread_id.clone(),
                            include_subagents: true,
                        }));
                    })
                    .build(k, t)
                    .key("topbar-stop-turn"),
            );
        }
        heading
    };

    // The smallest title bar fits two targets. An idle application menu button gives way to
    // them; a menu in use keeps its anchor and takes the leading target instead.
    let minimal = mode == ToolbarMode::Minimal;
    let menu_in_use = s.shell_ui.menu_bar.temp_revealed || s.shell_ui.menu_bar.is_active();
    let menu_strip = (!minimal || menu_in_use)
        .then(|| {
            super::menu_bar::build_menu_bar_strip(s, k, t, Some(primary_width), chrome.trailing)
        })
        .flatten();
    let menu_takes_leading = minimal && menu_strip.is_some();

    let mut toolbar = ShellToolbar::new();
    if narrow && !(mode.icons_only() && (is_busy || menu_takes_leading)) {
        // `FullBleedSplit` already pads leading toolbar items past traffic lights on narrow viewports.
        toolbar = toolbar.leading(
            ToolbarButton::new(&shell::SIDEBAR, "Toggle navigation drawer")
                .muted(true)
                .open(s.shell_ui.left_overlay_open)
                .help("Toggle navigation drawer")
                .shortcut(crate::shortcut_label("Cmd+B"))
                .on_click(toggle_drawer)
                .build(k, t)
                .key("topbar-narrow-sidebar-toggle"),
        );
    }

    if let Some(menu_strip) = menu_strip {
        toolbar = toolbar.leading(menu_strip);
        if !mode.icons_only() {
            toolbar = toolbar.leading(menu_strip_divider(t));
        }
    }

    if include_nav && !mode.actions_menu() {
        for btn in build_nav_buttons(s, k, t) {
            toolbar = toolbar.leading(btn);
        }
    }
    if !mode.icons_only() || (is_busy && !menu_takes_leading) {
        toolbar = toolbar.leading(heading);
    }

    if mode.actions_menu() {
        toolbar = toolbar.trailing(build_thread_popover(s, usage, mode, k, t, layer));
        return append_caption_reserve(toolbar, chrome);
    }

    let right_overlay_mode = super::state::right_rail_uses_overlay(s);
    let inspector_open = if right_overlay_mode {
        super::state::is_right_overlay_visible(s)
    } else if canvas_active {
        s.shell_ui.canvas_pane.is_open()
    } else {
        s.context_sidebar.is_open()
    };

    let trailing_ver = {
        let mut h = DefaultHasher::new();
        (
            t.dark,
            s.effective_reduced_transparency(),
            s.effective_high_contrast(),
            std::mem::discriminant(&s.desktop_settings.accent_palette),
            s.desktop_settings.motion_style,
            s.effective_reduce_motion(),
            s.ui_scale.to_bits(),
            right_overlay_mode,
            canvas_active,
            canvas_max,
            inspector_open,
        )
            .hash(&mut h);
        h.finish()
    };

    let trailing_actions = memo("topbar-trailing-actions", trailing_ver, || {
        // Keep the button inside a wrapper row so memo never overwrites its key.
        let inspector_active = inspector_open || canvas_max;
        row().center_y().child(
            ToolbarButton::new(&shell::INSPECTOR, "Sidebar")
                .muted(!inspector_active)
                .toggled(inspector_active)
                .help(if canvas_active {
                    if inspector_open || canvas_max {
                        "Hide canvas"
                    } else {
                        "Show canvas"
                    }
                } else if inspector_open {
                    "Hide sidebar"
                } else {
                    "Show sidebar"
                })
                .shortcut(crate::shortcut_label("Opt+Cmd+I"))
                .on_click(move |s: &mut AppState| {
                    super::state::toggle_right_inspector(s);
                })
                .build(k, t)
                .key("topbar-inspector-toggle"),
        )
    });

    toolbar = toolbar.trailing(trailing_actions);

    append_caption_reserve(toolbar, chrome)
}

fn build_thread_popover(
    s: &AppState,
    usage: Option<(&ThreadRuntime, &UsageSummary)>,
    mode: ToolbarMode,
    k: &Kit,
    t: &ThemeTokens,
    layer: &mut Vec<El>,
) -> El {
    let open = s.shell_ui.toolbar_popover_open;
    let toggle =
        |s: &mut AppState| s.shell_ui.toolbar_popover_open = !s.shell_ui.toolbar_popover_open;
    let trigger = if mode.actions_menu() {
        let capped = usage.is_some_and(|(rt, _)| rt.usage_hard_cap_reached);
        let (icon, label) = if capped {
            (&icons::ALERT_TRIANGLE, "Chat actions and usage cap")
        } else {
            (&icons::MORE_HORIZONTAL, "Chat actions")
        };
        ToolbarButton::new(icon, label)
            .help(label)
            .open(open)
            .on_click_tx(move |s, tx| {
                toggle(s);
                tx.settle();
            })
            .build(k, t)
            .key("topbar-actions")
    } else if let Some((rt, usage)) = usage {
        let total_tokens = usage.input_tokens.saturating_add(usage.output_tokens);
        let details = format_optional_cost_with(
            usage.estimated_cost_usd,
            &format!("{} tok", format_tokens(total_tokens)),
        );
        let button = match (rt.usage_hard_cap_reached, mode) {
            (true, ToolbarMode::Compact) => danger_button("Usage cap"),
            (true, _) => danger_button(format!("{details} · Cap")),
            (false, ToolbarMode::Compact) => quiet_button("Usage"),
            (false, _) => quiet_button(details.clone()),
        };
        button
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut AppState| toggle(s))
            .build(k)
            .help(details)
            .key("topbar-usage-chip")
    } else {
        return el();
    };

    // Keep a stable trigger, and defer building or sorting usage rows until opened.
    let body = if !open {
        el()
    } else {
        let mut content = col().w_full().gap(6.0);
        if mode.actions_menu() {
            content = content.child(compact_actions(s, mode, k, t));
            if usage.is_some() {
                content = content.child(hairline(t));
            }
        }
        if let Some((rt, usage)) = usage {
            content = content.child(usage_body(s, rt, usage, k, t));
        }
        k.scroll_bar(
            content
                .key("thread-menu-scroll")
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(6.0),
        )
    };

    let before_overlays = layer.len();
    let trigger = Popover::new("topbar-usage-popover")
        .trigger(trigger)
        .title(if mode.actions_menu() {
            "Chat actions"
        } else {
            "Thread usage"
        })
        .width(if mode.actions_menu() { 268.0 } else { 312.0 })
        .placement(Placement::BottomEnd)
        .open(open)
        .on_close(|s: &mut AppState| {
            s.shell_ui.toolbar_popover_open = false;
        })
        .child(body)
        .build(k, layer);
    s.motion_tokens()
        .polish_pushed_popover_since(layer, before_overlays, false);
    trigger
}

fn compact_actions(s: &AppState, mode: ToolbarMode, k: &Kit, t: &ThemeTokens) -> El {
    let mut items = col().w_full().gap(2.0);
    if mode.icons_only() {
        items = items.child(
            MenuRow::new("Navigation")
                .icon(&shell::SIDEBAR)
                .on_click_tx(|s, tx| {
                    toggle_drawer(s);
                    tx.settle();
                })
                .build(k, t),
        );
    }
    if mode == ToolbarMode::Minimal && s.shell_ui.menu_bar.is_bar_visible(s) {
        items = items.child(
            MenuRow::new("Application menu")
                .icon(&icons::MORE_HORIZONTAL)
                .on_click_tx(|s: &mut AppState, tx| {
                    s.shell_ui.toolbar_popover_open = false;
                    super::menu_bar::open_compact_menu(s, tx);
                    tx.settle();
                })
                .build(k, t)
                .key("topbar-application-menu"),
        );
    }
    if s.nav.can_go_back() {
        items = items.child(
            MenuRow::new("Back")
                .icon(&icons::ARROW_LEFT)
                .on_click_tx(|s, tx| {
                    s.shell_ui.toolbar_popover_open = false;
                    s.dispatch_tx(Action::Navigate(NavAction::GoBack), tx);
                    tx.settle();
                })
                .build(k, t)
                .key("topbar-back"),
        );
    }
    if s.nav.can_go_forward() {
        items = items.child(
            MenuRow::new("Forward")
                .icon(&icons::ARROW_RIGHT)
                .on_click_tx(|s, tx| {
                    s.shell_ui.toolbar_popover_open = false;
                    s.dispatch_tx(Action::Navigate(NavAction::GoForward), tx);
                    tx.settle();
                })
                .build(k, t)
                .key("topbar-forward"),
        );
    }
    let inspector = if super::state::is_right_overlay_visible(s) {
        "Hide inspector"
    } else {
        "Show inspector"
    };
    items
        .child(
            MenuRow::new("Quick Chat")
                .icon(&icons::POPOUT)
                .on_click(|s| {
                    s.shell_ui.toolbar_popover_open = false;
                    s.dispatch(Action::Shell(ShellAction::OpenQuickChatWindow));
                })
                .build(k, t)
                .key("topbar-quick-chat"),
        )
        .child(
            MenuRow::new(inspector)
                .icon(&shell::INSPECTOR)
                .on_click_tx(|s, tx| {
                    s.shell_ui.toolbar_popover_open = false;
                    super::state::toggle_right_inspector(s);
                    tx.settle();
                })
                .build(k, t)
                .key("topbar-inspector-toggle"),
        )
}

fn usage_body(
    s: &AppState,
    rt: &ThreadRuntime,
    usage: &UsageSummary,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let mut body = col()
        .w_full()
        .gap(8.0)
        .child(usage_row(
            "Session tokens",
            format!(
                "{} in · {} out",
                format_tokens(usage.input_tokens),
                format_tokens(usage.output_tokens)
            ),
            t,
        ))
        .child(usage_row(
            "Cached tokens",
            format_tokens(usage.cached_tokens),
            t,
        ))
        .child(usage_row(
            "Estimated cost",
            format_estimated_cost_usd(usage.estimated_cost_usd),
            t,
        ));

    if let Some(last_turn) = &rt.last_turn_usage {
        body = body.child(hairline(t)).child(usage_row(
            "Last turn",
            format_optional_cost_with(
                last_turn.estimated_cost_usd,
                &format!(
                    "{} in / {} out",
                    format_tokens(last_turn.input_tokens),
                    format_tokens(last_turn.output_tokens),
                ),
            ),
            t,
        ));
    }

    if !usage.by_model.is_empty() {
        body = body.child(
            ghost_button(if s.shell_ui.usage_more_details {
                "Hide model breakdown"
            } else {
                "Model breakdown"
            })
            .control_size(ControlSize::Small)
            .on_press(|s: &mut AppState| {
                s.shell_ui.usage_more_details = !s.shell_ui.usage_more_details;
            })
            .build(k)
            .key("usage-more-details-btn"),
        );

        if s.shell_ui.usage_more_details {
            let mut details = usage.by_model.values().collect::<Vec<_>>();
            details.sort_by(|a, b| {
                b.estimated_cost_usd
                    .unwrap_or(-1.0)
                    .total_cmp(&a.estimated_cost_usd.unwrap_or(-1.0))
                    .then_with(|| a.model.cmp(&b.model))
                    .then_with(|| a.provider.cmp(&b.provider))
            });
            let mut models_col = col().w_full().gap(4.0);
            for entry in details {
                let model_label = if entry.provider.is_empty() {
                    entry.model.clone()
                } else {
                    format!("{} · {}", entry.provider, entry.model)
                };
                let turns = entry.turns.max(1);
                models_col = models_col.child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(model_label.clone())
                                .help(model_label)
                                .font(t.caption)
                                .color(t.text_base)
                                .truncate()
                                .grow(1.0)
                                .shrink(),
                        )
                        .child(
                            text(format_optional_cost_with(
                                entry.estimated_cost_usd,
                                &format!("{turns} turn{}", if turns == 1 { "" } else { "s" }),
                            ))
                            .font(t.caption)
                            .color(t.text_muted),
                        ),
                );
            }
            body = body.child(models_col);
        }
    }

    if rt.usage_hard_cap_reached
        && let Some(thread_id) = s.route().active_thread_id.clone()
    {
        body = body.child(
            danger_button("Clear usage hard cap")
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| {
                    s.shell_ui.toolbar_popover_open = false;
                    s.dispatch(Action::Chat(ChatAction::ClearThreadUsageHardCap(
                        thread_id.clone(),
                    )));
                })
                .build(k)
                .key("topbar-clear-hard-cap"),
        );
    }

    body
}

fn usage_row(label: &str, value: String, t: &ThemeTokens) -> El {
    row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(text(label).font(t.caption).color(t.text_muted))
        .child(spacer())
        .child(
            text(value)
                .font(t.caption)
                .color(t.text_base)
                .min_w(0.0)
                .shrink()
                .wrap_anywhere(),
        )
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;
    use crate::state::{SourceTaskLock, ThreadRecord, WorkspaceRecord};
    use crate::theme;

    fn test_root(state: &AppState, cx: &mut Cx<AppState>) -> El {
        cx.zoom(state.ui_scale);
        let dark = state.effective_dark(cx.system_dark());
        let (kit, tokens) = theme::build_kit_with_accent(
            dark,
            state.desktop_settings.reduced_transparency,
            state.desktop_settings.high_contrast,
            state.desktop_settings.accent_palette,
        );
        cx.foreground(tokens.text_base);
        crate::views::shell::view(state, cx, &kit, &tokens)
    }

    fn busy_chat_state(estimated_cost_usd: Option<f64>) -> AppState {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.workspaces
            .push(WorkspaceRecord::new("ws-1", "Project", "/tmp/project", 1));
        s.active_workspace_id = Some("ws-1".into());
        s.threads.push(ThreadRecord {
            id: "t-1".into(),
            workspace_id: "ws-1".into(),
            title: "Active chat".into(),
            ..Default::default()
        });
        s.dispatch(Action::Navigate(NavAction::OpenThread("t-1".into())));
        let rt = s.thread_runtime_by_id.entry("t-1".into()).or_default();
        rt.streaming = true;
        rt.usage = Some(UsageSummary {
            input_tokens: 34_000,
            output_tokens: 1_400,
            estimated_cost_usd,
            ..Default::default()
        });
        s
    }

    fn element_text_contains(rt: &Runtime<AppState>, needle: &str) -> bool {
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref().is_some_and(|t| t.contains(needle)))
    }

    #[test]
    fn title_dropdown_shows_token_usage_and_cost_and_hides_top_bar_chip() {
        let mut s = busy_chat_state(Some(0.42));
        s.shell_ui.toolbar_popover_open = true;
        let mut rt = Runtime::new(s, test_root, (1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("topbar-usage-chip").is_none());
        assert!(rt.find("topbar-quick-chat").is_none());
        assert!(rt.find("topbar-title-trigger").is_some());
        assert!(rt.find("topbar-inspector-toggle").is_some());
        assert!(element_text_contains(&rt, "Session tokens"));
        assert!(element_text_contains(&rt, "34.0k in · 1.4k out"));
        assert!(element_text_contains(&rt, "$0.42"));
    }

    #[test]
    fn topbar_stop_button_only_shows_when_composer_stop_is_unavailable_or_narrow() {
        // Desktop editable streaming chat: composer has Stop, so top bar hides its duplicate.
        let mut rt = Runtime::new(
            busy_chat_state(None),
            test_root,
            (1280.0, 800.0),
            Env::new(true, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("topbar-busy-indicator").is_some());
        assert!(rt.find("topbar-stop-turn").is_none());

        // Pending (non-streaming) busy thread: composer hides Stop, so top bar keeps it.
        let mut pending = busy_chat_state(None);
        let p_rt = pending.thread_runtime_by_id.get_mut("t-1").unwrap();
        p_rt.streaming = false;
        p_rt.pending_turn_count = 1;
        let mut rt_pending = Runtime::new(pending, test_root, (1280.0, 800.0), Env::new(true, 1.0));
        rt_pending.frame(0.0);
        assert!(rt_pending.find("topbar-stop-turn").is_some());

        // Read-only locked task conversation: composer is replaced, so top bar keeps Stop.
        let mut read_only = busy_chat_state(None);
        read_only
            .thread_runtime_by_id
            .get_mut("t-1")
            .unwrap()
            .source_task = Some(SourceTaskLock {
            task_id: "task-1".into(),
            task_title: "Task".into(),
            read_only: true,
        });
        let mut rt_ro = Runtime::new(read_only, test_root, (1280.0, 800.0), Env::new(true, 1.0));
        rt_ro.frame(0.0);
        assert!(rt_ro.find("topbar-stop-turn").is_some());

        // Non-chat view with an active busy thread still attached: no composer, so top bar keeps Stop.
        let mut task_view = busy_chat_state(None);
        task_view.nav.update(crate::router::NavigationPatch {
            view: Some(ViewId::Task),
            ..Default::default()
        });
        let mut rt_task = Runtime::new(task_view, test_root, (1280.0, 800.0), Env::new(true, 1.0));
        rt_task.frame(0.0);
        assert!(rt_task.find("topbar-stop-turn").is_some());

        // Narrow window: title bar layout contract keeps Stop.
        let mut rt_narrow = Runtime::new(
            busy_chat_state(None),
            test_root,
            (680.0, 800.0),
            Env::new(true, 1.0),
        );
        rt_narrow.frame(0.0);
        assert!(rt_narrow.find("topbar-stop-turn").is_some());
    }
}
