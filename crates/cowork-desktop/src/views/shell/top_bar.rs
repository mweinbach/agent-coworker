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
    COMPACT_BREAKPOINT, NARROW_BREAKPOINT, format_estimated_cost_usd, format_tokens,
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
        toolbar.trailing(
            el().key("topbar-caption-reserve")
                .w(chrome.trailing)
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
    let motion = s.motion_tokens();
    let reduce_motion = motion.reduced;
    let active_thread_id = s.route().active_thread_id.as_deref();

    let heading_ver = {
        let mut h = DefaultHasher::new();
        (
            t.dark,
            s.effective_reduced_transparency(),
            s.effective_high_contrast(),
            std::mem::discriminant(&s.desktop_settings.accent_palette),
            s.desktop_settings.motion_style,
            s.ui_scale.to_bits(),
            (compact, mode),
            workspace_label,
            title,
            is_busy,
            active_thread_id,
            reduce_motion,
        )
            .hash(&mut h);
        h.finish()
    };

    let heading = memo("topbar-thread-meta", heading_ver, || {
        let mut heading = row().gap(6.0).center_y().shrink().min_w(0.0);

        if !compact && let Some(ws_name) = workspace_label {
            heading = heading
                .child(
                    text(ws_name.to_owned())
                        .font(k.ty.ui)
                        .color(t.text_muted)
                        .max_w(180.0)
                        .truncate(),
                )
                .child(text("/").font(k.ty.ui).color(t.text_faint));
        }

        if !mode.icons_only() {
            heading = heading.child(
                text(title.to_owned())
                    .key("topbar-title")
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .min_w(0.0)
                    .shrink()
                    .truncate()
                    .help(title.to_owned()),
            );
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
            // An accent status badge with a leading spinner (the base badge has no icon slot).
            heading = heading.child(
                row()
                    .key("topbar-busy-indicator")
                    .gap(5.0)
                    .px(layout::BADGE_PX)
                    .h(layout::BADGE_HEIGHT)
                    .radius(layout::RADIUS_SM)
                    .fill(Tone::Accent.fill(k, t))
                    .center_y()
                    .transition(motion.floating_pill_transition())
                    .motion_intent(motion.overshoot_intent())
                    .child(busy_glyph)
                    .child(
                        text("Busy")
                            .font(k.ty.small_medium)
                            .color(Tone::Accent.ink(t)),
                    ),
            );
        }
        if is_busy && let Some(thread_id) = active_thread_id.map(str::to_owned) {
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
    });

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

    let usage = active_rt.and_then(|rt| rt.usage.as_ref().map(|summary| (rt, summary)));
    if mode.actions_menu() || usage.is_some() {
        toolbar = toolbar.trailing(build_thread_popover(s, usage, mode, k, t, layer));
    }
    if mode.actions_menu() {
        return append_caption_reserve(toolbar, chrome);
    }

    let right_overlay_mode = super::state::right_rail_uses_overlay(s);
    let canvas_active = super::state::has_active_canvas_target(s);
    let canvas_max = canvas_active && crate::views::chat::is_canvas_maximized(s);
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
        let quick_chat_btn = ToolbarButton::new(&icons::POPOUT, "Quick Chat")
            .help("Quick Chat")
            .on_click(|s: &mut AppState| {
                s.dispatch(Action::Shell(ShellAction::OpenQuickChatWindow));
            })
            .build(k, t)
            .key("topbar-quick-chat");

        // The pane toggle holds the soft pressed wash while its pane is shown (ref: Files).
        let inspector_btn = ToolbarButton::new(&shell::INSPECTOR, "Inspector")
            .toggled(inspector_open || canvas_max)
            .help(if canvas_active {
                if inspector_open || canvas_max {
                    "Hide canvas"
                } else {
                    "Show canvas"
                }
            } else if inspector_open {
                "Hide context sidebar"
            } else {
                "Show context sidebar"
            })
            .shortcut(crate::shortcut_label("Opt+Cmd+I"))
            .on_click(move |s: &mut AppState| {
                super::state::toggle_right_inspector(s);
            })
            .build(k, t)
            .key("topbar-inspector-toggle");

        row()
            .gap(2.0)
            .center_y()
            .child(quick_chat_btn)
            .child(inspector_btn)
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
        let cost = format_estimated_cost_usd(usage.estimated_cost_usd);
        let details = format!("{cost} · {} tok", format_tokens(total_tokens));
        let button = match (rt.usage_hard_cap_reached, mode) {
            (true, ToolbarMode::Compact) => danger_button("Usage cap"),
            (true, _) => danger_button(format!("{details} · Cap")),
            (false, ToolbarMode::Compact) => quiet_button("Usage"),
            (false, _) => quiet_button(details.clone()),
        };
        button
            .control_size(ControlSize::Small)
            .on_press_tx(move |s: &mut AppState, _| toggle(s))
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
            format!(
                "{} · {} in / {} out",
                format_estimated_cost_usd(last_turn.estimated_cost_usd),
                format_tokens(last_turn.input_tokens),
                format_tokens(last_turn.output_tokens),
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
            .on_press_tx(|s: &mut AppState, _| {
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
                            text(format!(
                                "{} · {turns} turn{}",
                                format_estimated_cost_usd(entry.estimated_cost_usd),
                                if turns == 1 { "" } else { "s" }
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
                .on_press_tx(move |s: &mut AppState, _| {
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
