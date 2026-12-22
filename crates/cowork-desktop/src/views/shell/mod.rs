//! Desktop application shell: `SplitView`, sidebar, adaptive topbar, context inspector,
//! Command Palette, toasts/dialogs/onboarding overlays, task view, and compact shells.

pub mod banners;
pub mod context_sidebar;
pub mod helpers;
pub mod icons;
pub mod menu_bar;
pub mod onboarding;
pub mod overlays;
pub mod palette;
pub mod side_tabs;
pub mod sidebar;
pub mod split_frame;
pub mod state;
pub mod tasks;
pub mod top_bar;
pub mod windows;

pub use state::{ShellUiState, handle_key};

use rune::{Cx, El, Spring, el};
use rune_kit::Kit;

use crate::router::ViewId;
use crate::state::{AppState, WindowMode};
use crate::theme::ThemeTokens;
use split_frame::FullBleedSplit;

/// Root view of `cowork-desktop`, mounted by `lib.rs` inside the Rune window.
pub fn view(s: &AppState, cx: &mut Cx<AppState>, k: &Kit, t: &ThemeTokens) -> El {
    // Layout callbacks arrive after the draw. Input and every builder already need the
    // zoom-adjusted width of this frame, including on launch and during live resize.
    s.shell_ui
        .render_mirror
        .pending_width
        .set(Some(cx.window_size().0));
    // Windows follows the system theme for caption glyphs unless we supply
    // the foreground from the theme actually painted behind them.
    cx.caption_color(t.text_base);
    match s.window_mode {
        WindowMode::Utility => {
            let base = windows::build_utility_window(s, cx, k, t);
            return rune_kit::root(base, overlays::build_overlays(s, k, t, Vec::new()));
        }
        WindowMode::QuickChat => {
            let chat_out = crate::views::chat::view(s, cx, k);
            return windows::build_quick_chat_window(s, cx, k, t, chat_out);
        }
        WindowMode::Thread => {
            let chat_out = crate::views::chat::view(s, cx, k);
            return windows::build_thread_window(s, cx, k, t, chat_out);
        }
        WindowMode::Main => {
            let tb_height = crate::theme::layout::SHELL_TOOLBAR_HEIGHT * s.ui_scale;
            let tl_y = ((tb_height - 14.0) / 2.0).max(0.0).round();
            cx.set_titlebar(rune::Titlebar::new(tb_height).traffic_lights(16.0, tl_y));
        }
    }

    let route_view = s.route().view;
    let chrome_trailing = cx.chrome_insets().trailing;
    let caption_width = chrome_trailing + cx.chrome_insets().leading.max(cx.titlebar_inset());
    let mut layer = Vec::new();
    let base = match route_view {
        ViewId::Settings => {
            let layout = crate::views::settings::build_layout(s, cx, k, t);
            build_settings_frame(s, cx, k, t, layout, &mut layer)
        }
        ViewId::Chat => {
            let subview = crate::views::chat::view(s, cx, k);
            layer.extend(subview.overlays);
            build_workspace_split_frame(s, cx, k, t, subview.content, &mut layer)
        }
        ViewId::Task => {
            let content = tasks::build_task_view(s, cx, k, t, &mut layer);
            build_workspace_split_frame(s, cx, k, t, content, &mut layer)
        }
    };

    let (hover_enter, hover_exit) = s.motion_tokens().hover_motion();
    rune_kit::root(base, overlays::build_overlays(s, k, t, layer))
        .hover_motion_within(hover_enter, hover_exit)
        .on_layout_tx::<AppState>(move |s, rect, tx| {
            let mut needs_commit = false;
            let mut resized = false;
            let canvas_active = state::has_active_canvas_target(s);
            // Clear the mirror before comparing the old committed layout to this one.
            let width = s
                .shell_ui
                .render_mirror
                .pending_width
                .take()
                .unwrap_or(rect[2]);
            if width > 0.0 && width != s.shell_ui.viewport_width {
                resized = true;
                let before_adaptive = resolve_shell_adaptive_layout(s);
                let before_toolbar = top_bar::toolbar_mode(s, caption_width);
                let before_compact_tb = s.shell_ui.viewport_width < helpers::COMPACT_BREAKPOINT;
                let before_menu_compact = s.shell_ui.menu_bar.is_bar_visible(s)
                    && menu_bar::is_compact_menu_bar(
                        s,
                        Some(before_adaptive.primary_width),
                        chrome_trailing,
                    );
                let before_left_ov = s.shell_ui.left_overlay_open;
                let before_mobile_nav = s.settings_ui.mobile_nav_open;
                let before_right_ov = s.shell_ui.right_overlay_open;
                let before_canvas_drawer_w = if canvas_active
                    && (before_adaptive.tier == helpers::AdaptiveTier::Narrow
                        || before_adaptive.right_overlay)
                    && state::is_right_overlay_visible(s)
                {
                    Some(
                        s.shell_ui
                            .canvas_pane
                            .width()
                            .clamp(320.0, (s.shell_ui.layout_width() - 24.0).max(320.0)),
                    )
                } else {
                    None
                };

                s.shell_ui.viewport_width = width;
                if width >= helpers::NARROW_BREAKPOINT {
                    s.shell_ui.left_overlay_open = false;
                    s.settings_ui.mobile_nav_open = false;
                }
                if !state::right_rail_uses_overlay(s) {
                    s.shell_ui.right_overlay_open = false;
                }

                let after_adaptive = resolve_shell_adaptive_layout(s);
                let toolbar_changed = before_toolbar != top_bar::toolbar_mode(s, caption_width);
                if toolbar_changed {
                    s.shell_ui.toolbar_popover_open = false;
                }
                let after_compact_tb = s.shell_ui.viewport_width < helpers::COMPACT_BREAKPOINT;
                if before_compact_tb
                    && !after_compact_tb
                    && matches!(
                        s.settings_ui.open_select_key.as_deref(),
                        Some("usage-view" | "tool-access-view")
                    )
                {
                    s.settings_ui.open_select_key = None;
                }
                let after_menu_compact = s.shell_ui.menu_bar.is_bar_visible(s)
                    && menu_bar::is_compact_menu_bar(
                        s,
                        Some(after_adaptive.primary_width),
                        chrome_trailing,
                    );
                if before_menu_compact != after_menu_compact {
                    if after_menu_compact {
                        if s.shell_ui.menu_bar.open_menu_idx.is_some() {
                            s.shell_ui.menu_bar.narrow_menu_open = true;
                        }
                    } else {
                        s.shell_ui.menu_bar.narrow_menu_open = false;
                    }
                }
                let after_canvas_drawer_w = if canvas_active
                    && (after_adaptive.tier == helpers::AdaptiveTier::Narrow
                        || after_adaptive.right_overlay)
                    && state::is_right_overlay_visible(s)
                {
                    Some(
                        s.shell_ui
                            .canvas_pane
                            .width()
                            .clamp(320.0, (s.shell_ui.layout_width() - 24.0).max(320.0)),
                    )
                } else {
                    None
                };

                let structural_changed = (before_adaptive.tier == helpers::AdaptiveTier::Narrow)
                    != (after_adaptive.tier == helpers::AdaptiveTier::Narrow)
                    || before_adaptive.left_overlay != after_adaptive.left_overlay
                    || before_adaptive.right_overlay != after_adaptive.right_overlay
                    || before_compact_tb != after_compact_tb
                    || toolbar_changed
                    || before_menu_compact != after_menu_compact
                    || (s.active_file_preview.is_some()
                        && helpers::can_split_preview(before_adaptive.primary_width)
                            != helpers::can_split_preview(after_adaptive.primary_width))
                    || before_left_ov != s.shell_ui.left_overlay_open
                    || before_mobile_nav != s.settings_ui.mobile_nav_open
                    || before_right_ov != s.shell_ui.right_overlay_open
                    || before_canvas_drawer_w != after_canvas_drawer_w;
                if structural_changed {
                    s.shell_ui.render_mirror.suppress_pane_anim_once.set(true);
                    needs_commit = true;
                    tx.instant();
                }
            }
            if resized {
                s.shell_ui.render_mirror.sidebar_anim_until.set(None);
                s.shell_ui.render_mirror.inspector_anim_until.set(None);
                s.shell_ui.render_mirror.agent_viewer_anim_until.set(None);
            }

            let (canvas_key_changed, has_next_canvas, next_canvas_owned) = {
                let next_canvas_ref = state::active_canvas_target_key_ref(s);
                let changed = match next_canvas_ref {
                    Some(key_ref) => !key_ref.matches_stored(s.shell_ui.last_canvas_key.as_deref()),
                    None => s.shell_ui.last_canvas_key.is_some(),
                };
                let owned = if changed {
                    next_canvas_ref.map(state::ActiveCanvasKeyRef::to_owned_key)
                } else {
                    None
                };
                (changed, next_canvas_ref.is_some(), owned)
            };
            if canvas_key_changed {
                let was_dismissed = s.shell_ui.canvas_overlay_dismissed_key.is_some();
                s.shell_ui.last_canvas_key = next_canvas_owned;
                s.shell_ui.canvas_overlay_dismissed_key = None;
                if has_next_canvas {
                    let was_closed = !s.shell_ui.canvas_pane.is_open();
                    s.shell_ui.canvas_pane.set_open(true);
                    if was_closed || was_dismissed {
                        needs_commit = true;
                    }
                }
            }

            if !s.visual_bootstrapped {
                s.visual_bootstrapped = true;
            }

            if !needs_commit {
                tx.live_only();
            }
        })
}

/// Tint alpha over the sidebar's native vibrancy material, or `None` for an opaque sidebar.
///
/// Only macOS composites a material behind the window (Rune's `El::system_material`), and only
/// when the main window was created transparent (`native::main_window_uses_vibrancy`). Reduce
/// Transparency, high contrast and the `COWORK_MACOS_NATIVE_GLASS=0` opt-out keep it opaque.
pub(crate) fn sidebar_vibrancy_alpha(s: &AppState, t: &ThemeTokens) -> Option<f32> {
    if !crate::native::main_window_uses_vibrancy()
        || s.effective_reduced_transparency()
        || s.effective_high_contrast()
        || s.scene_mode
    {
        return None;
    }
    Some(if t.dark {
        crate::theme::layout::SIDEBAR_TINT_ALPHA_DARK
    } else {
        crate::theme::layout::SIDEBAR_TINT_ALPHA_LIGHT
    })
}

fn push_left_drawer_overlay(
    s: &AppState,
    layer: &mut Vec<El>,
    chrome: rune::ChromeInsets,
    leading_lights: f32,
    t: &ThemeTokens,
    sidebar_el: El,
    on_close: fn(&mut AppState),
) {
    let motion = s.motion_tokens();
    let left_drawer_top = if leading_lights > 0.0 || chrome.trailing > 0.0 {
        chrome
            .height
            .max(crate::theme::layout::SHELL_TOOLBAR_HEIGHT)
    } else {
        0.0
    };
    layer.push(drawer_scrim("adaptive-left-drawer-backdrop", s, t));
    layer.push(
        el().key("adaptive-left-drawer-panel")
            .pin(Some(0.0), Some(0.0), None, Some(0.0))
            .w_full()
            .max_w(280.0)
            .min_h(0.0)
            .pt(left_drawer_top)
            .fill(t.popover_bg)
            .transition(motion.drawer_transition(rune::Edge::Leading))
            .motion_intent(rune::MotionIntent::NONE)
            .modal(true, on_close)
            .child(sidebar_el)
            .child(
                el().key("adaptive-left-drawer-divider")
                    .pin(None, Some(0.0), Some(0.0), Some(0.0))
                    .w(1.0)
                    .fill(t.border_muted)
                    .a11y_hidden(),
            ),
    );
}

/// Fading a parent also makes the drawer's labels translucent over the previous screen, and
/// wrapping a sliding drawer in `Transition::none()` cancels its exit animation. Mount the
/// dimming scrim as a sibling overlay so both layers animate open and closed independently.
fn drawer_scrim(key: &'static str, s: &AppState, t: &ThemeTokens) -> El {
    el().key(key)
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(t.scrim)
        .transition(s.motion_tokens().scrim_transition())
        .a11y_hidden()
}

/// Resolves adaptive split-shell layout using identical right-rail and pane rules across frame builders and key handlers.
pub(super) fn resolve_shell_adaptive_layout(s: &AppState) -> helpers::AdaptiveLayout {
    let route_view = s.route().view;
    if route_view == ViewId::Settings {
        return helpers::resolve_adaptive_layout(
            s.shell_ui.layout_width(),
            true,
            s.settings_ui.nav_pane.width(),
            false,
            false,
            0.0,
            helpers::RightRailKind::Context,
        );
    }

    let canvas_active = state::has_active_canvas_target(s);
    let canvas_maximized = canvas_active && crate::views::chat::is_canvas_maximized(s);
    let right_kind = if canvas_active {
        helpers::RightRailKind::Canvas
    } else if route_view == ViewId::Task {
        helpers::RightRailKind::Task
    } else {
        helpers::RightRailKind::Context
    };
    let right_open = if canvas_active {
        !canvas_maximized && s.shell_ui.canvas_pane.is_open()
    } else {
        s.context_sidebar.is_open()
    };
    let right_width_pref = if canvas_active {
        s.shell_ui.canvas_pane.width()
    } else {
        s.context_sidebar.width()
    };
    helpers::resolve_adaptive_layout(
        s.shell_ui.layout_width(),
        s.sidebar.is_open(),
        s.sidebar.width(),
        !canvas_maximized,
        right_open,
        right_width_pref,
        right_kind,
    )
}

fn build_settings_frame(
    s: &AppState,
    cx: &mut Cx<AppState>,
    k: &Kit,
    t: &ThemeTokens,
    layout: crate::views::settings::SettingsLayout,
    layer: &mut Vec<El>,
) -> El {
    let mirror = &s.shell_ui.render_mirror;
    mirror.last_route_view.set(Some(ViewId::Settings));
    mirror.sidebar_anim_until.set(None);
    mirror.inspector_anim_until.set(None);
    mirror.agent_viewer_anim_until.set(None);
    mirror.suppress_pane_anim_once.set(false);

    let chrome = cx.chrome_insets();
    let leading_lights = chrome.leading.max(cx.titlebar_inset());
    layer.extend(layout.overlays);
    let adaptive = resolve_shell_adaptive_layout(s);
    let narrow = adaptive.left_overlay;
    let toolbar = top_bar::build_settings_toolbar(
        s,
        cx,
        k,
        t,
        narrow,
        adaptive.primary_width,
        &layout.title,
        layout.workspace_badge.as_deref(),
        layout.header_actions,
    );

    let mut split = FullBleedSplit::new(layout.main).toolbar(toolbar);
    if narrow {
        if s.settings_ui.mobile_nav_open {
            push_left_drawer_overlay(s, layer, chrome, leading_lights, t, layout.sidebar, |s| {
                s.settings_ui.mobile_nav_open = false;
            });
        }
    } else {
        split = split
            .sidebar(
                &s.settings_ui.nav_pane,
                s.shell_ui.sidebar_resize_start_width.is_some(),
                |s: &mut AppState| &mut s.settings_ui.nav_pane,
                |s: &mut AppState| &mut s.shell_ui.sidebar_resize_start_width,
                layout.sidebar,
            )
            .sidebar_physics(
                s.shell_ui.sidebar_rubber_band_width,
                false,
                |s: &mut AppState| &mut s.shell_ui.sidebar_velocity,
                |s: &mut AppState| &mut s.shell_ui.sidebar_rubber_band_width,
                |s: &AppState| &s.shell_ui.render_mirror.sidebar_anim_until,
            )
            .sidebar_padding(4.0, 4.0);
    }

    menu_bar::push_menu_bar_overlay(
        s,
        k,
        t,
        Some(adaptive.primary_width),
        chrome.trailing,
        layer,
    );

    // Keep the shared `"shell"` key from `FullBleedSplit::build` so swapping between workspace
    // views and Settings preserves the opaque main column and native vibrancy sidebar slot
    // without unmounting or crossfading the entire window frame. Settings never collapses its
    // navigation rail, so keep width motion instant (`Spring::NONE`) to prevent resize lag and
    // Chat <-> Settings pane-width jumps.
    split
        .hide_sidebar_toggle()
        .titlebar_inset(leading_lights)
        .trailing_inset(chrome.trailing)
        .sidebar_vibrancy(sidebar_vibrancy_alpha(s, t))
        .motion_tokens(s.motion_tokens())
        .spring(Spring::NONE)
        .build(k)
}

fn build_workspace_split_frame(
    s: &AppState,
    cx: &mut Cx<AppState>,
    k: &Kit,
    t: &ThemeTokens,
    main_subview: El,
    layer: &mut Vec<El>,
) -> El {
    let next_canvas_ref = state::active_canvas_target_key_ref(s);
    let canvas_active = next_canvas_ref.is_some();
    let canvas_opening_now = next_canvas_ref
        .is_some_and(|key_ref| !key_ref.matches_stored(s.shell_ui.last_canvas_key.as_deref()));
    let canvas_maximized = canvas_active && crate::views::chat::is_canvas_maximized(s);
    let adaptive = resolve_shell_adaptive_layout(s);

    let route_view = s.route().view;
    let mirror = &s.shell_ui.render_mirror;
    let prev_route_view = mirror.last_route_view.get();
    let is_initial_frame = prev_route_view.is_none();
    let route_swapped = prev_route_view.is_some_and(|prev| prev != route_view);
    let suppressed_resize = mirror.suppress_pane_anim_once.replace(false);
    mirror.last_route_view.set(Some(route_view));

    let motion = s.motion_tokens();
    let resized = s.shell_ui.layout_width() != s.shell_ui.viewport_width;
    let suppress_pane_anim =
        is_initial_frame || route_swapped || suppressed_resize || resized || motion.reduced;

    let sidebar_open = s.sidebar.is_open();
    let sidebar_dragging = s.shell_ui.sidebar_resize_start_width.is_some();
    let sidebar_inline_open = !adaptive.left_overlay && sidebar_open;
    let prev_sidebar_open = mirror.sidebar_last_rendered_open.get();
    let sidebar_toggled_now = !suppress_pane_anim
        && !adaptive.left_overlay
        && !sidebar_dragging
        && sidebar_inline_open != prev_sidebar_open;
    if suppress_pane_anim || sidebar_dragging || adaptive.left_overlay {
        mirror.sidebar_anim_until.set(None);
    } else if sidebar_toggled_now {
        let settle_secs = motion.pane_settle_secs(s.sidebar.width());
        mirror
            .sidebar_anim_until
            .set(Some(state::PaneAnimDeadline::after(
                s.app_elapsed_secs,
                settle_secs,
            )));
    } else if mirror
        .sidebar_anim_until
        .get()
        .is_some_and(|d| !d.is_active(s.app_elapsed_secs))
    {
        mirror.sidebar_anim_until.set(None);
    }
    mirror.sidebar_last_rendered_open.set(sidebar_inline_open);
    let sidebar_anim_active = !suppress_pane_anim
        && !adaptive.left_overlay
        && !sidebar_dragging
        && (sidebar_toggled_now
            || mirror
                .sidebar_anim_until
                .get()
                .is_some_and(|d| d.is_active(s.app_elapsed_secs)));
    let sidebar_closing_anim = !sidebar_open && sidebar_anim_active;
    let sidebar_settled_closed = !sidebar_open && !sidebar_dragging && !sidebar_closing_anim;

    let right_is_overlay = adaptive.tier == helpers::AdaptiveTier::Narrow || adaptive.right_overlay;
    let right_overlay_visible = if canvas_active {
        state::is_right_overlay_visible(s)
    } else {
        s.shell_ui.right_overlay_open
    };
    let inspector_dragging = s.shell_ui.inspector_resize_start_width.is_some();
    let inspector_open = if canvas_active {
        s.shell_ui.canvas_pane.is_open() || canvas_opening_now
    } else {
        s.context_sidebar.is_open()
    };
    let inspector_rendered_open = !canvas_maximized && !right_is_overlay && inspector_open;
    let prev_inspector_open = mirror.inspector_last_rendered_open.get();
    let inspector_toggled_now = !suppress_pane_anim
        && !canvas_maximized
        && !right_is_overlay
        && !inspector_dragging
        && inspector_rendered_open != prev_inspector_open;
    if suppress_pane_anim || inspector_dragging || canvas_maximized || right_is_overlay {
        mirror.inspector_anim_until.set(None);
    } else if inspector_toggled_now {
        let insp_width = if canvas_active {
            s.shell_ui.canvas_pane.width()
        } else {
            s.context_sidebar.width()
        };
        let settle_secs = motion.pane_settle_secs(insp_width);
        mirror
            .inspector_anim_until
            .set(Some(state::PaneAnimDeadline::after(
                s.app_elapsed_secs,
                settle_secs,
            )));
    } else if mirror
        .inspector_anim_until
        .get()
        .is_some_and(|d| !d.is_active(s.app_elapsed_secs))
    {
        mirror.inspector_anim_until.set(None);
    }
    mirror
        .inspector_last_rendered_open
        .set(inspector_rendered_open);
    let inspector_anim_active = !suppress_pane_anim
        && !canvas_maximized
        && !right_is_overlay
        && !inspector_dragging
        && (inspector_toggled_now
            || mirror
                .inspector_anim_until
                .get()
                .is_some_and(|d| d.is_active(s.app_elapsed_secs)));
    let inspector_closing_anim = !inspector_open && inspector_anim_active;
    let inspector_settled_closed =
        !inspector_open && !inspector_dragging && !inspector_closing_anim;

    // Gate left sidebar build: skip completely when hidden in a closed overlay drawer or
    // settled closed inline.
    let sidebar_el = if adaptive.left_overlay {
        s.shell_ui
            .left_overlay_open
            .then(|| sidebar::build_sidebar_with_visibility(s, k, t, layer, true))
    } else if sidebar_settled_closed {
        Some(el().key("sidebar-collapsed-empty"))
    } else {
        Some(sidebar::build_sidebar_with_visibility(
            s,
            k,
            t,
            layer,
            sidebar_open,
        ))
    };

    // Gate Canvas and Context Sidebar builds: skip completely when hidden in a closed overlay
    // drawer or settled closed inline.
    let need_right_content = canvas_maximized
        || (right_is_overlay && right_overlay_visible)
        || (!right_is_overlay && !inspector_settled_closed);
    let (canvas_content, canvas_overlays) = if canvas_active && need_right_content {
        match crate::views::chat::canvas_pane(s, cx, k) {
            Some(out) => (Some(out.content), out.overlays),
            None => (None, Vec::new()),
        }
    } else {
        (None, Vec::new())
    };
    layer.extend(canvas_overlays);

    let chrome = cx.chrome_insets();
    let leading_lights = chrome.leading.max(cx.titlebar_inset());
    // Hoist the side-tabs rail into the top titlebar row only when nothing else claims the
    // trailing titlebar (no Windows/Linux CSD/RTL caption buttons, and not Canvas which brings
    // its own header controls).
    let inspector_in_titlebar = !canvas_active && !right_is_overlay && chrome.trailing <= 0.0;

    // Back and forward live beside the sidebar toggle unless the sidebar is a drawer.
    let toolbar = top_bar::build_toolbar(
        s,
        cx,
        k,
        t,
        adaptive.primary_width,
        adaptive.left_overlay,
        layer,
    );
    let (primary_el, right_panel_el) = if canvas_maximized {
        (
            el().key("primary-canvas-maximized")
                .w_full()
                .h_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .children(canvas_content),
            None,
        )
    } else {
        let preview_in_side_tab = !canvas_active
            && !s.shell_ui.preview_maximized
            && s.active_file_preview.as_ref().is_some_and(|p| {
                s.shell_ui.side_tabs.iter().any(
                    |tab| matches!(tab, side_tabs::SideTab::File { path, .. } if path == &p.path),
                )
            });
        let primary = banners::build_primary_content(
            s,
            k,
            t,
            main_subview,
            canvas_active || preview_in_side_tab,
        );
        let right = if canvas_active {
            canvas_content
                .or_else(|| (!right_is_overlay).then(|| el().key("inspector-collapsed-empty")))
        } else if need_right_content {
            Some(side_tabs::build_side_tabs_panel(
                s,
                k,
                t,
                inspector_in_titlebar,
                layer,
            ))
        } else if !right_is_overlay {
            Some(el().key("inspector-collapsed-empty"))
        } else {
            None
        };
        (primary, right)
    };

    let mut split = FullBleedSplit::new(primary_el).toolbar(toolbar);
    let right_drawer_top = if chrome.trailing > 0.0 || leading_lights > 0.0 {
        chrome
            .height
            .max(crate::theme::layout::SHELL_TOOLBAR_HEIGHT)
    } else {
        0.0
    };

    if adaptive.left_overlay {
        if let Some(sb_el) = sidebar_el {
            push_left_drawer_overlay(s, layer, chrome, leading_lights, t, sb_el, |s| {
                s.shell_ui.left_overlay_open = false;
            });
        }
    } else if let Some(sb_el) = sidebar_el {
        split = split
            .sidebar(
                &s.sidebar,
                sidebar_dragging,
                |s: &mut AppState| &mut s.sidebar,
                |s: &mut AppState| &mut s.shell_ui.sidebar_resize_start_width,
                sb_el,
            )
            .sidebar_physics(
                s.shell_ui.sidebar_rubber_band_width,
                true,
                |s: &mut AppState| &mut s.shell_ui.sidebar_velocity,
                |s: &mut AppState| &mut s.shell_ui.sidebar_rubber_band_width,
                |s: &AppState| &s.shell_ui.render_mirror.sidebar_anim_until,
            )
            .sidebar_settled_closed(sidebar_settled_closed)
            .sidebar_padding(4.0, 4.0)
            .sidebar_nav(top_bar::build_nav_buttons(s, k, t))
            .unread(helpers::any_background_unread(s))
            .toggle_shortcut(crate::shortcut_label("Cmd+Shift+B"));
    }

    if let Some(right_panel_el) = right_panel_el {
        if right_is_overlay {
            if right_overlay_visible {
                let drawer_width = if canvas_active {
                    s.shell_ui
                        .canvas_pane
                        .width()
                        .clamp(320.0, (s.shell_ui.layout_width() - 24.0).max(320.0))
                } else {
                    300.0
                };
                let dismiss_canvas_key = state::active_canvas_target_key(s);
                layer.push(drawer_scrim("adaptive-right-drawer-backdrop", s, t));
                layer.push(
                    el().key("adaptive-right-drawer-panel")
                        .pin(None, Some(0.0), Some(0.0), Some(0.0))
                        .w_full()
                        .max_w(drawer_width)
                        .min_h(0.0)
                        .pt(right_drawer_top)
                        .fill(t.popover_bg)
                        .transition(motion.drawer_transition(rune::Edge::Trailing))
                        .motion_intent(rune::MotionIntent::NONE)
                        .modal(true, move |s: &mut AppState| {
                            s.shell_ui.right_overlay_open = false;
                            if dismiss_canvas_key.is_some() {
                                s.shell_ui.canvas_overlay_dismissed_key =
                                    dismiss_canvas_key.clone();
                            }
                        })
                        .child(right_panel_el)
                        .child(
                            el().key("adaptive-right-drawer-divider")
                                .pin(Some(0.0), Some(0.0), None, Some(0.0))
                                .w(1.0)
                                .fill(t.border_muted)
                                .a11y_hidden(),
                        ),
                );
            }
        } else if canvas_active {
            split = split
                .inspector(
                    &s.shell_ui.canvas_pane,
                    inspector_dragging,
                    |s: &mut AppState| &mut s.shell_ui.canvas_pane,
                    |s: &mut AppState| &mut s.shell_ui.inspector_resize_start_width,
                    right_panel_el,
                )
                .inspector_physics(
                    s.shell_ui.inspector_rubber_band_width,
                    true,
                    |s: &mut AppState| &mut s.shell_ui.inspector_velocity,
                    |s: &mut AppState| &mut s.shell_ui.inspector_rubber_band_width,
                    |s: &AppState| &s.shell_ui.render_mirror.inspector_anim_until,
                )
                .inspector_settled_closed(inspector_settled_closed);
        } else {
            split = split
                .inspector(
                    &s.context_sidebar,
                    inspector_dragging,
                    |s: &mut AppState| &mut s.context_sidebar,
                    |s: &mut AppState| &mut s.shell_ui.inspector_resize_start_width,
                    right_panel_el,
                )
                .inspector_physics(
                    s.shell_ui.inspector_rubber_band_width,
                    true,
                    |s: &mut AppState| &mut s.shell_ui.inspector_velocity,
                    |s: &mut AppState| &mut s.shell_ui.inspector_rubber_band_width,
                    |s: &AppState| &s.shell_ui.render_mirror.inspector_anim_until,
                )
                .inspector_settled_closed(inspector_settled_closed);
        }
    }

    menu_bar::push_menu_bar_overlay(
        s,
        k,
        t,
        Some(adaptive.primary_width),
        chrome.trailing,
        layer,
    );

    // Only animate pane widths while a sidebar or inspector open/collapse spring is active on
    // this route; keep OS window resizes and Chat <-> Settings swaps instant so main content
    // never spring-lags or jumps.
    let split_spring = if sidebar_anim_active && inspector_anim_active {
        let insp_width = if canvas_active {
            s.shell_ui.canvas_pane.width()
        } else {
            s.context_sidebar.width()
        };
        motion.pane_spring_for_width(s.sidebar.width().max(insp_width))
    } else if sidebar_anim_active {
        motion.pane_spring_for_width(s.sidebar.width())
    } else if inspector_anim_active {
        let insp_width = if canvas_active {
            s.shell_ui.canvas_pane.width()
        } else {
            s.context_sidebar.width()
        };
        motion.pane_spring_for_width(insp_width)
    } else {
        Spring::NONE
    };

    split
        .titlebar_inset(leading_lights)
        .trailing_inset(chrome.trailing)
        .inspector_in_titlebar(inspector_in_titlebar)
        .sidebar_vibrancy(sidebar_vibrancy_alpha(s, t))
        .motion_tokens(motion)
        .spring(split_spring)
        .build(k)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use rune::{Env, Runtime};

    use super::*;
    use crate::actions::{Action, ShellAction};
    use crate::state::{ConfirmDialogRequest, FilePreviewState};
    use crate::theme;

    fn test_shell_root(state: &AppState, cx: &mut Cx<AppState>) -> El {
        cx.zoom(state.ui_scale);
        let dark = state.effective_dark(cx.system_dark());
        let (kit, tokens) = theme::build_kit_with_accent(
            dark,
            state.desktop_settings.reduced_transparency,
            state.desktop_settings.high_contrast,
            state.desktop_settings.accent_palette,
        );
        cx.foreground(tokens.text_base);
        cx.focus_ring(2.0, 2.5, tokens.focus_ring);
        cx.web_focus();
        view(state, cx, &kit, &tokens)
    }

    #[test]
    fn task_tabs_open_and_create_sessions_inside_the_task_conversation() {
        use crate::actions::{NavAction, StoreEvent};
        use crate::state::WorkspaceRecord;
        use crate::ws::WsCommand;
        use serde_json::json;

        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.workspaces.push(WorkspaceRecord::new(
            "project",
            "Project",
            "/tmp/project",
            1,
        ));
        s.active_workspace_id = Some("project".into());
        s.dispatch(Action::Navigate(NavAction::OpenTask("task".into())));
        let mut task = json!({
            "id": "task", "title": "Review", "status": "working", "revision": 1,
            "threads": [
                {"id": "link-a", "sessionId": "session-a", "title": "Main"},
                {"id": "link-b", "sessionId": "session-b", "title": "Review"}
            ]
        });
        let response = |method: &str, result| StoreEvent::WsResponse {
            workspace_id: "project".into(),
            request_id: 91,
            method: method.into(),
            result: Ok(result),
        };
        s.apply_store_event(response("task/read", json!({"task": task})));
        s.apply_store_event(response(
            "thread/hydrate",
            json!({
                "coworkSnapshot": {"sessionId": "session-a", "feed": [
                    {"id":"answer", "kind":"assistant", "content":"Task transcript"}
                ]}
            }),
        ));
        let mut rt = Runtime::new(s, test_shell_root, (1440.0, 820.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        assert_eq!(
            rt.state.route().active_thread_id.as_deref(),
            Some("session-a")
        );
        assert!(rt.find("chat-feed-frame").is_some());
        assert!(rt.find("composer-input").is_some());
        let (header, _) = rt.presented("task-workspace-header").unwrap();
        let (transcript, _) = rt.presented("chat-view").unwrap();
        assert!(
            transcript[1] - (header[1] + header[3]) <= 40.0,
            "the conversation tabs must leave the rest of the pane to the transcript"
        );
        rt.set_viewport((840.0, 560.0), 1.0);
        rt.frame(0.0);
        rt.settle_all();
        let (all_tasks, _) = rt.presented("task-all-tasks").unwrap();
        assert!(all_tasks[0] + all_tasks[2] <= 840.0);
        let (x, y) = rt
            .find("t-session-b")
            .expect("second task conversation tab");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.route().view, ViewId::Task);
        assert_eq!(
            rt.state.route().active_thread_id.as_deref(),
            Some("session-b")
        );
        assert!(rt.state.services.emitted_ws_commands.iter().any(|cmd| matches!(cmd,
            WsCommand::SendRequest { method, workspace_id, params, .. }
            if method == "thread/hydrate" && workspace_id == "project" && params["threadId"] == "session-b"
        )));

        task["threads"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": "link-c", "sessionId": "session-c", "title": "Follow-up"}));
        rt.state.apply_store_event(response(
            "task/thread/create",
            json!({"task": task, "thread": {"id": "session-c"}}),
        ));
        rt.state
            .apply_store_event(response("thread/list", json!({"threads": []})));
        assert_eq!(rt.state.route().active_task_id.as_deref(), Some("task"));
        assert_eq!(rt.state.active_thread().unwrap().id, "session-c");
        assert!(
            rt.state
                .threads
                .iter()
                .all(|thread| !thread.is_standard_chat())
        );
        task["status"] = json!("failed");
        rt.update(|state, _| {
            state.apply_store_event(StoreEvent::WsNotification {
                workspace_id: "project".into(),
                method: "task/updated".into(),
                params: json!({"task": task}),
            })
        });
        rt.frame(0.0);
        rt.settle_all();
        assert!(rt.find("task-conversation-read-only").is_some());
        assert!(rt.find("composer-input").is_none());
    }

    #[test]
    fn project_disclosure_preserves_draft_and_selection_targets_its_own_chat_or_landing() {
        use crate::actions::NavAction;
        use crate::state::{ThreadRecord, WorkspaceRecord};

        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        for id in ["alpha", "beta", "empty"] {
            s.workspaces
                .push(WorkspaceRecord::new(id, id, format!("/tmp/{id}"), 1));
        }
        for (id, workspace, updated_at) in [
            ("current", "alpha", 1),
            ("other", "alpha", 2),
            ("older", "beta", 3),
            ("recent", "beta", 4),
            ("archived", "beta", 5),
            ("task", "beta", 6),
        ] {
            s.threads.push(ThreadRecord {
                id: id.into(),
                workspace_id: workspace.into(),
                title: id.into(),
                updated_at,
                archived: id == "archived",
                source_task_id: (id == "task").then(|| "task-id".into()),
                ..Default::default()
            });
        }
        s.dispatch(Action::Navigate(NavAction::OpenThread("current".into())));
        s.composer_edit = rune::TextEdit::new("Unsent in alpha");
        let mut rt = Runtime::new(s, test_shell_root, (1280.0, 820.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let click = |rt: &mut Runtime<AppState>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.settle_all();
        };
        click(&mut rt, "ws-toggle-beta");
        assert!(rt.state.collapsed_workspace_ids.contains("beta"));
        assert_eq!(rt.state.active_workspace_id.as_deref(), Some("alpha"));
        assert_eq!(rt.state.composer_edit.text, "Unsent in alpha");
        click(&mut rt, "ws-alpha");
        assert_eq!(
            rt.state.route().active_thread_id.as_deref(),
            Some("current")
        );
        click(&mut rt, "ws-beta");
        assert_eq!(rt.state.route().active_thread_id.as_deref(), Some("recent"));
        assert_eq!(rt.state.active_workspace_id.as_deref(), Some("beta"));
        assert!(rt.state.collapsed_workspace_ids.contains("beta"));
        assert!(rt.state.services.emitted_native_commands.iter().any(|command| matches!(
            command, crate::actions::NativeCommand::StartWorkspaceServer { workspace_id, .. } if workspace_id == "beta"
        )));
        assert_eq!(rt.state.composer_drafts["current"].text, "Unsent in alpha");
        click(&mut rt, "ws-empty");
        assert!(rt.state.route().active_thread_id.is_none());
        assert_eq!(rt.state.landing_workspace_id.as_deref(), Some("empty"));
        assert_eq!(rt.state.threads.len(), 6);
    }

    #[test]
    fn settings_mounts_inside_unified_split_frame_with_toolbar_and_narrow_drawer() {
        use crate::actions::{Action, NavAction};
        use crate::router::{SettingsPageId, ViewId};
        use rune::{Env, Key, KeyEvent, Mods, Runtime, Tx};

        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
            SettingsPageId::Models,
        ))));
        s.shell_ui.viewport_width = 1280.0;

        let mut rt = Runtime::new(s, test_shell_root, (1280.0, 820.0), Env::new(true, 1.0));
        let mut mac_insets = rune::ChromeInsets::default();
        mac_insets.leading = 72.0;
        mac_insets.height = 38.0;
        rt.set_titlebar_inset(72.0);
        rt.set_chrome_insets(mac_insets);
        rt.frame(0.0);

        let (rail_rect, _) = rt
            .presented("settings-nav-rail")
            .expect("settings nav rail should mount inline on wide viewport");
        let (heading_rect, _) = rt
            .presented("settings-toolbar-heading")
            .expect("settings toolbar heading should mount");
        let (main_rect, _) = rt
            .presented("settings-main-pane")
            .expect("settings main pane should mount");
        assert!(
            rail_rect[1] >= 38.0,
            "settings nav rail must clear 38pt traffic light chrome, got y={}",
            rail_rect[1]
        );
        assert!(
            heading_rect[0] >= rail_rect[0] + rail_rect[2] && heading_rect[1] <= 56.0,
            "settings heading should sit in top panel toolbar right of nav rail, got {heading_rect:?}"
        );
        assert!(
            main_rect[0] >= rail_rect[0] + rail_rect[2],
            "settings main pane must sit right of nav rail"
        );

        // Windows/Linux trailing caption reserve keeps page header actions clear of caption buttons.
        let mut win_s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        win_s.onboarding.completed = true;
        win_s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
            SettingsPageId::Models,
        ))));
        win_s.shell_ui.viewport_width = 1280.0;
        let mut win_rt = Runtime::new(win_s, test_shell_root, (1280.0, 820.0), Env::new(true, 1.0));
        let mut win_insets = rune::ChromeInsets::default();
        win_insets.trailing = 136.0;
        win_insets.height = 38.0;
        win_rt.set_titlebar_inset(0.0);
        win_rt.set_chrome_insets(win_insets);
        win_rt.frame(0.0);
        let (reserve_rect, _) = win_rt
            .presented("topbar-caption-reserve")
            .expect("Windows/Linux caption reserve must mount when chrome.trailing > 0");
        assert!(
            reserve_rect[2] >= 135.0
                && reserve_rect[0] >= 1100.0
                && reserve_rect[0] + reserve_rect[2] <= 1280.0,
            "caption reserve must occupy trailing edge without overflow, got {reserve_rect:?}"
        );

        // Narrow viewport (< 720px) collapses nav rail behind narrow drawer toggle & Cmd+B / Escape.
        let mut narrow_s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        narrow_s.onboarding.completed = true;
        narrow_s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
            SettingsPageId::Models,
        ))));
        narrow_s.shell_ui.viewport_width = 640.0;
        let mut narrow_rt = Runtime::new(
            narrow_s,
            test_shell_root,
            (640.0, 820.0),
            Env::new(true, 1.0),
        );
        narrow_rt.set_titlebar_inset(72.0);
        narrow_rt.set_chrome_insets(mac_insets);
        narrow_rt.frame(0.0);
        assert!(
            narrow_rt.presented("settings-nav-rail").is_none(),
            "nav rail must collapse off-canvas below narrow breakpoint"
        );
        let (toggle_rect, _) = narrow_rt
            .presented("topbar-narrow-settings-nav-toggle")
            .expect("narrow settings drawer toggle must render");
        assert!(
            toggle_rect[0] >= 72.0 && toggle_rect[0] <= 112.0,
            "narrow settings drawer toggle should clear traffic lights without double-padding, got x={}",
            toggle_rect[0]
        );

        narrow_rt.pointer_move(
            toggle_rect[0] + toggle_rect[2] * 0.5,
            toggle_rect[1] + toggle_rect[3] * 0.5,
        );
        narrow_rt.pointer_down(
            toggle_rect[0] + toggle_rect[2] * 0.5,
            toggle_rect[1] + toggle_rect[3] * 0.5,
        );
        narrow_rt.pointer_up(
            toggle_rect[0] + toggle_rect[2] * 0.5,
            toggle_rect[1] + toggle_rect[3] * 0.5,
        );
        narrow_rt.frame(0.0);
        assert!(narrow_rt.state.settings_ui.mobile_nav_open);
        assert!(
            narrow_rt.presented("adaptive-left-drawer-panel").is_some()
                && narrow_rt.presented("settings-nav-rail").is_some(),
            "toggling narrow settings button must present nav rail in drawer overlay"
        );

        let esc = KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        };
        let mut tx = Tx::default();
        assert!(handle_key(&mut narrow_rt.state, &esc, &mut tx));
        assert!(!narrow_rt.state.settings_ui.mobile_nav_open);
        assert_eq!(narrow_rt.state.route().view, ViewId::Settings);

        let cmd_b = KeyEvent {
            key: Key::Command('b'),
            mods: Mods {
                cmd: true,
                ..Default::default()
            },
        };
        assert!(handle_key(&mut narrow_rt.state, &cmd_b, &mut tx));
        assert!(narrow_rt.state.settings_ui.mobile_nav_open);
        assert!(handle_key(&mut narrow_rt.state, &esc, &mut tx));
        assert!(!narrow_rt.state.settings_ui.mobile_nav_open);
        assert!(handle_key(&mut narrow_rt.state, &esc, &mut tx));
        assert_eq!(narrow_rt.state.route().view, ViewId::Chat);
    }

    #[test]
    fn narrow_toolbar_toggle_clears_leading_insets_without_double_padding() {
        use rune::{Env, Runtime};

        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.shell_ui.viewport_width = 640.0;

        let mut rt = Runtime::new(s, test_shell_root, (640.0, 820.0), Env::new(true, 1.0));
        let mut insets = rune::ChromeInsets::default();
        insets.leading = 72.0;
        insets.height = 38.0;
        rt.set_titlebar_inset(72.0);
        rt.set_chrome_insets(insets);
        rt.frame(0.0);

        let (toggle_rect, _) = rt
            .presented("topbar-narrow-sidebar-toggle")
            .expect("narrow sidebar toggle should render in narrow shell");
        assert!(
            toggle_rect[0] >= 72.0 && toggle_rect[0] <= 112.0,
            "narrow toggle should clear traffic lights via SplitView titlebar_inset without double-padding, got x={}",
            toggle_rect[0]
        );
    }

    #[test]
    fn canvas_mounts_in_right_rail_suppresses_inline_preview_and_supports_maximize() {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.feature_flags.insert("canvas".into(), true);
        s.dispatch(Action::Shell(ShellAction::OpenFilePreview(Box::new(
            FilePreviewState {
                workspace_id: "ws-1".into(),
                path: "/tmp/ws-1/notes.md".into(),
                title: "notes.md".into(),
                content: Some("# Heading\n\nBody copy".into()),
                is_markdown: true,
                ..Default::default()
            },
        ))));

        let mut rt = Runtime::new(s, test_shell_root, (1280.0, 820.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(
            rt.find("canvas-pane").is_some(),
            "Canvas pane should mount in the right rail when canvas flag is true"
        );
        assert!(
            rt.find("primary-split-with-preview").is_none(),
            "Inline split preview must stay hidden while Canvas handles the document"
        );

        let (mx, my) = rt
            .find("canvas-maximize-btn")
            .expect("canvas maximize button should be mounted");
        rt.pointer_move(mx, my);
        rt.pointer_down(mx, my);
        rt.pointer_up(mx, my);
        rt.frame(0.0);
        assert!(
            rt.find("primary-canvas-maximized").is_some(),
            "Maximizing Canvas should expand into primary-canvas-maximized"
        );
        assert!(rt.find("canvas-pane").is_some());
    }

    #[test]
    fn canvas_mounts_as_compact_overlay_below_full_breakpoint() {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.shell_ui.viewport_width = 900.0;
        s.feature_flags.insert("canvas".into(), true);
        s.dispatch(Action::Shell(ShellAction::OpenFilePreview(Box::new(
            FilePreviewState {
                workspace_id: "ws-1".into(),
                path: "/tmp/ws-1/notes.md".into(),
                title: "notes.md".into(),
                content: Some("# Compact\n\nOverlay canvas".into()),
                is_markdown: true,
                ..Default::default()
            },
        ))));

        let mut rt = Runtime::new(s, test_shell_root, (900.0, 700.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(
            rt.find("adaptive-right-drawer-panel").is_some(),
            "Compact viewport should host Canvas inside adaptive-right-drawer-panel"
        );
        assert!(rt.find("canvas-pane").is_some());
    }

    #[test]
    fn spreadsheet_preview_mounts_in_inline_split_even_with_canvas_flag_enabled() {
        let spreadsheet = crate::views::preview::read_spreadsheet(
            Path::new("budget.csv"),
            b"item,cost\nCoffee,4\nTea,3\n".to_vec(),
            false,
        )
        .expect("csv should decode cleanly");

        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.feature_flags.insert("canvas".into(), true);
        s.dispatch(Action::Shell(ShellAction::OpenFilePreview(Box::new(
            FilePreviewState {
                workspace_id: "ws-1".into(),
                path: "/tmp/ws-1/budget.csv".into(),
                title: "budget.csv".into(),
                content: Some("item,cost\nCoffee,4\nTea,3\n".into()),
                spreadsheet: Some(spreadsheet),
                ..Default::default()
            },
        ))));

        let mut rt = Runtime::new(s, test_shell_root, (1280.0, 820.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("primary-split-with-preview").is_some());
        assert!(rt.find("spreadsheet-preview-root").is_some());
        assert!(rt.find("canvas-pane").is_none());
    }

    #[test]
    fn quick_chat_window_mounts_shell_overlays_for_confirm_dialog() {
        let mut s = AppState {
            scene_mode: true,
            window_mode: WindowMode::QuickChat,
            pending_confirm_dialog: Some(ConfirmDialogRequest {
                id: "qc-confirm-1".into(),
                title: "Open launchable file?".into(),
                message: "Proceed outside sandbox?".into(),
                confirm_label: "Open Anyway".into(),
                cancel_label: "Cancel".into(),
                destructive: true,
            }),
            ..Default::default()
        };
        s.onboarding.completed = true;

        let mut rt = Runtime::new(s, test_shell_root, (440.0, 560.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("quick-chat-shell").is_some());
        assert!(rt.find("shell-confirm-dialog-dialog").is_some());
    }

    #[test]
    fn move_to_trash_confirmation_dialog_mounts_and_resolves_full_path() {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.workspaces.push(crate::state::WorkspaceRecord {
            id: "ws-1".into(),
            name: "Demo".into(),
            // Absolute on every platform, which the dialog requires.
            path: std::env::temp_dir()
                .join("demo-ws")
                .to_string_lossy()
                .into_owned(),
            ..Default::default()
        });
        s.shell_ui.pending_trash_entry = Some(state::PendingTrashEntry {
            workspace_id: "ws-1".into(),
            path: "src/notes.md".into(),
            name: "notes.md".into(),
            is_dir: false,
        });

        let mut rt = Runtime::new(s, test_shell_root, (1280.0, 820.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(
            rt.find("trash-entry-dialog-dialog").is_some(),
            "Move to Trash confirmation dialog should mount before trashing"
        );
        let (tx, ty) = rt
            .find("trash-entry-confirm-btn")
            .expect("Move to Trash confirm button should be mounted");
        rt.pointer_move(tx, ty);
        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.frame(0.0);
        assert!(
            rt.state.shell_ui.pending_trash_entry.is_none(),
            "Confirming Move to Trash should clear pending_trash_entry"
        );
    }

    fn settle_shell(rt: &mut Runtime<AppState>) {
        for _ in 0..3 {
            rt.frame(0.016);
            rt.settle_all();
        }
    }

    fn press_shell(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle_shell(rt);
    }

    #[test]
    fn notices_show_the_newest_and_announce_failures_as_alerts() {
        use crate::state::{NotificationRecord, NotificationTone};

        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        for i in 0..7 {
            s.push_toast(NotificationRecord {
                key: format!("n{i}"),
                title: format!("Notice {i}"),
                tone: if i == 6 {
                    NotificationTone::Error
                } else {
                    NotificationTone::Info
                },
                undo_archive_thread_id: (i == 5).then(|| "th-1".to_owned()),
                ..Default::default()
            });
        }
        let mut rt = Runtime::new(s, test_shell_root, (1280.0, 900.0), Env::new(true, 1.0));
        settle_shell(&mut rt);
        let tree = rt.a11y_json();
        assert!(!tree.contains("Notice 1"));
        for i in 2..7 {
            assert!(tree.contains(&format!("Notice {i}")), "Notice {i}");
        }
        assert!(tree.contains("Undo"));
        let alerts = rt.elements().iter().filter(|e| e.role == "alert").count();
        assert_eq!(alerts, 1);
    }

    #[test]
    fn sidebar_section_headers_fold_from_the_keyboard() {
        use rune::{Key, KeyEvent};

        fn header(s: &AppState, cx: &mut Cx<AppState>) -> El {
            cx.web_focus();
            let (kit, tokens) = theme::build_kit(true, false, false);
            crate::views::base::NavHeader::new("Projects")
                .collapsed(s.command_palette_open)
                .on_toggle(|s: &mut AppState| s.command_palette_open = !s.command_palette_open)
                .build(&kit, &tokens)
        }
        let s = AppState::default();
        let before = s.command_palette_open;
        let mut rt = Runtime::new(s, header, (300.0, 100.0), Env::new(true, 1.0));
        settle_shell(&mut rt);
        rt.key(KeyEvent::from(Key::Tab));
        rt.key(KeyEvent::from(Key::Enter));
        settle_shell(&mut rt);
        assert_ne!(rt.state.command_palette_open, before);
        rt.key(KeyEvent::from(Key::Text(" ".into())));
        settle_shell(&mut rt);
        assert_eq!(rt.state.command_palette_open, before);
    }

    #[test]
    fn lm_studio_dialog_offers_a_start_only_when_cowork_can_do_it() {
        for can_auto_start in [false, true] {
            let mut s = AppState {
                scene_mode: true,
                ..Default::default()
            };
            s.onboarding.completed = true;
            s.lmstudio_start_modal = Some(crate::state::LmStudioStartModalState {
                workspace_id: "ws-1".into(),
                can_auto_start,
                ..Default::default()
            });
            let mut rt = Runtime::new(s, test_shell_root, (1280.0, 900.0), Env::new(true, 1.0));
            settle_shell(&mut rt);
            assert_eq!(rt.find("lmstudio-check-again").is_some(), !can_auto_start);
            assert_eq!(
                rt.a11y_json().contains("Start LM Studio server?"),
                can_auto_start
            );
            if !can_auto_start {
                press_shell(&mut rt, "lmstudio-check-again");
                assert!(rt.state.lmstudio_start_modal.is_none());
            }
        }
    }

    #[test]
    fn packaged_desktop_switches_expose_optional_features_without_pairing() {
        use crate::actions::{NativeCommand, NavAction};
        use crate::router::SettingsPageId;

        let mut s = AppState {
            scene_mode: true,
            is_packaged: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.feature_flags = crate::state::resolve_feature_flags(true, &s.feature_flag_overrides);
        s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
            SettingsPageId::Desktop,
        ))));
        let mut rt = Runtime::new(s, test_shell_root, (1280.0, 2000.0), Env::new(true, 1.0));
        settle_shell(&mut rt);
        for id in ["tasks", "canvas", "remoteAccess"] {
            let key = format!("desktop-feature-{id}");
            let policy = crate::state::desktop_feature_env_override(id);
            assert_eq!(rt.state.feature_flags[id], policy.unwrap_or(false));
            press_shell(&mut rt, &key);
            assert_eq!(rt.state.feature_flags[id], policy.unwrap_or(true));
            if id == "remoteAccess" {
                assert_eq!(
                    rt.find("settings-nav-remote-access").is_some(),
                    policy.unwrap_or(true)
                );
            }
            press_shell(&mut rt, &key);
            assert_eq!(rt.state.feature_flags[id], policy.unwrap_or(false));
        }
        assert!(
            !rt.state
                .services
                .emitted_native_commands
                .iter()
                .any(|cmd| matches!(
                    cmd,
                    NativeCommand::SetRemoteAccessEnabled(true)
                        | NativeCommand::RotateRemoteAccessSession
                ))
        );
    }

    #[test]
    fn settings_reflows_actions_and_metric_pairs_and_preserves_the_chosen_tab() {
        use crate::actions::NavAction;
        use crate::router::SettingsPageId;
        use crate::views::settings::state::UsageViewTab;

        let mut s = AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
            SettingsPageId::Usage,
        ))));
        let mut rt = Runtime::new(s, test_shell_root, (390.0, 900.0), Env::new(false, 1.5));
        let mut insets = rune::ChromeInsets::default();
        insets.leading = 72.0;
        insets.trailing = 138.0;
        insets.height = 38.0;
        rt.set_titlebar_inset(72.0);
        rt.set_chrome_insets(insets);
        rt.frame(0.0);
        assert!(rt.find("usage-view-trigger").is_some());
        assert!(rt.find("topbar-narrow-settings-nav-toggle").is_some());
        assert!(rt.presented("settings-page-actions").unwrap().0[1] >= insets.height);
        settle_shell(&mut rt);
        press_shell(&mut rt, "usage-view-trigger");
        press_shell(&mut rt, "option1");
        assert_eq!(rt.state.settings_ui.usage_tab, UsageViewTab::Sessions);
        press_shell(&mut rt, "usage-view-trigger");
        assert!(rt.find("usage-view-content").is_some());
        for width in [1280.0, 840.0, 720.0, 390.0, 308.0, 720.0, 320.0] {
            rt.set_viewport((width, 900.0), 1.5);
            settle_shell(&mut rt);
            let compact = width < helpers::COMPACT_BREAKPOINT;
            assert_eq!(rt.find("usage-view-trigger").is_some(), compact);
            assert_eq!(rt.state.settings_ui.usage_tab, UsageViewTab::Sessions);
            assert!(rt.state.settings_ui.open_select_key.is_none());
            assert!(rt.find("usage-view-content").is_none());
            let rect = |key| {
                rt.presented(key)
                    .unwrap_or_else(|| panic!("missing {key}"))
                    .0
            };
            let title_on_page =
                width <= 320.0 || (width == 390.0 && rt.find("menu-bar-hamburger").is_some());
            assert_eq!(rt.find("settings-page-title").is_some(), title_on_page);
            assert_eq!(
                rt.find("settings-toolbar-heading").is_some(),
                !title_on_page
            );
            if title_on_page {
                let [x, y, w, h] = rect("settings-page-title");
                assert!(x >= 0.0 && w > 30.0 && x + w <= width);
                assert!(y >= insets.height && y + h <= rect("settings-page-actions")[1]);
            } else {
                let heading = rect("settings-toolbar-heading");
                assert!(
                    heading[2] > 30.0 && heading[0] + heading[2] <= width - insets.trailing + 0.5
                );
            }
            if compact {
                assert!(rect("settings-page-actions")[1] >= insets.height);
            }
            let grid = rect("usage-metrics");
            let [cost, tokens, sessions, providers] = [
                "usage-cost",
                "usage-tokens",
                "usage-sessions",
                "usage-providers",
            ]
            .map(rect);
            assert_eq!(cost[1], tokens[1]);
            assert_eq!(sessions[1], providers[1]);
            assert_eq!(cost[1] == sessions[1], grid[2] >= 530.0);
            assert!(cost[0] + cost[2] < tokens[0]);
            assert!(sessions[0] + sessions[2] < providers[0]);
            assert!(providers[0] + providers[2] <= grid[0] + grid[2] + 0.5);
        }
        for page in [
            SettingsPageId::Models,
            SettingsPageId::Subagents,
            SettingsPageId::ToolAccess,
        ] {
            rt.state
                .dispatch(Action::Navigate(NavAction::OpenSettings(Some(page))));
            rt.invalidate();
            settle_shell(&mut rt);
            assert!(rt.presented("settings-page-actions").unwrap().0[1] >= insets.height);
        }
        press_shell(&mut rt, "tool-access-view-trigger");
        assert!(rt.find("tool-access-view-content").is_some());
    }

    #[test]
    fn keyboard_search_keeps_the_selected_row_and_footer_inside_small_windows() {
        use rune::{Key, KeyEvent, Mods};
        let mut s = AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        for i in 0..18 {
            s.threads.push(crate::state::ThreadRecord {
                id: format!("thread-{i}"),
                title: format!("Project conversation {i}"),
                workspace_id: "ws-demo".into(),
                ..Default::default()
            });
        }
        let mut rt = Runtime::new(s, test_shell_root, (370.0, 390.0), Env::new(true, 1.5));
        rt.on_key = Some(crate::handle_key);
        settle_shell(&mut rt);
        press_shell(&mut rt, "topbar-narrow-sidebar-toggle");
        press_shell(&mut rt, "sidebar-command-palette");
        assert!(rt.state.command_palette_open);
        assert!(!rt.state.shell_ui.left_overlay_open);
        for (panel, viewport, footer) in [
            (
                "command-palette-card",
                "command-palette-results",
                "command-palette-footer",
            ),
            (
                "sidebar-search-overlay-card",
                "search-overlay-results-scroll",
                "search-overlay-footer",
            ),
        ] {
            let is_command = panel == "command-palette-card";
            if !is_command {
                rt.key(KeyEvent {
                    key: Key::Command('f'),
                    mods: Mods {
                        cmd: true,
                        shift: true,
                        ..Default::default()
                    },
                });
                settle_shell(&mut rt);
                assert!(rt.state.shell_ui.search_overlay_open);
                assert!(!rt.state.command_palette_open);
            }
            for (width, height) in [
                (370.0, 390.0),
                (320.0, 328.0),
                (980.0, 740.0),
                (410.0, 480.0),
            ] {
                rt.set_viewport((width, height), 1.5);
                settle_shell(&mut rt);
                let card = rt.presented(panel).unwrap().0;
                let bottom = rt.presented(footer).unwrap().0;
                assert!(
                    card[0] >= 12.0 && card[0] + card[2] <= width - 12.0,
                    "{panel}: {card:?}"
                );
                assert!(
                    card[1] >= 38.0 && card[1] + card[3] <= height - 8.0,
                    "{panel}: {card:?}"
                );
                assert!(
                    bottom[1] + bottom[3] <= card[1] + card[3] + 0.5,
                    "{panel}: {bottom:?}"
                );
                assert!(rt.presented(viewport).unwrap().0[3] >= 72.0);
            }
            for (key, count) in [(Key::Down, 11), (Key::Up, 10)] {
                for _ in 0..count {
                    rt.key(KeyEvent::from(key.clone()));
                    settle_shell(&mut rt);
                }
                let expected = if count == 11 { 11 } else { 1 };
                let row_key = if is_command {
                    assert_eq!(rt.state.shell_ui.command_palette_selected, expected);
                    palette::collect_palette_items(&rt.state, "")[expected]
                        .key
                        .clone()
                } else {
                    assert_eq!(rt.state.shell_ui.search_selected, expected);
                    overlays::collect_search_overlay_items(&rt.state)[expected]
                        .key
                        .clone()
                };
                let row = rt.presented(&row_key).unwrap().0;
                let list = rt.presented(viewport).unwrap().0;
                assert!(
                    row[1] >= list[1] - 1.0 && row[1] + row[3] <= list[1] + list[3] + 1.0,
                    "selected {row_key} at {row:?} should be visible in {list:?}"
                );
            }
        }
        rt.key(KeyEvent::from(Key::Escape));
        settle_shell(&mut rt);
        assert!(!rt.state.shell_ui.search_overlay_open);
        assert!(!rt.state.shell_ui.search_edit.focused);
    }

    #[test]
    fn clear_only_resets_search_and_return_runs_the_focused_result() {
        use rune::{Key, KeyEvent, Mods};
        let mut s = AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.desktop_settings.theme = theme::ThemePreference::Light;
        s.threads.push(crate::state::ThreadRecord {
            id: "notes-id".into(),
            title: "Release notes".into(),
            workspace_id: s.workspaces[0].id.clone(),
            ..Default::default()
        });
        let mut rt = Runtime::new(s, crate::root_view, (410.0, 480.0), Env::new(true, 1.5));
        rt.on_key = Some(crate::handle_key);
        settle_shell(&mut rt);
        for (command, shift, query, clear) in [
            ('k', false, "Switch to Dark", "Clear command search"),
            ('f', true, "Release notes", "Clear conversation search"),
        ] {
            rt.key(KeyEvent {
                key: Key::Command(command),
                mods: Mods {
                    cmd: true,
                    shift,
                    ..Default::default()
                },
            });
            settle_shell(&mut rt);
            rt.key(KeyEvent::from(Key::Text(query.into())));
            settle_shell(&mut rt);
            let clear_rect = rt
                .elements()
                .into_iter()
                .find(|e| e.label.as_deref() == Some(clear))
                .unwrap_or_else(|| panic!("missing {clear} after typing {query}"))
                .rect;
            let x = clear_rect[0] + clear_rect[2] * 0.5;
            let y = clear_rect[1] + clear_rect[3] * 0.5;
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            settle_shell(&mut rt);
            assert!(
                !rt.elements()
                    .iter()
                    .any(|e| e.label.as_deref() == Some(clear))
            );
            if command == 'k' {
                assert!(rt.state.command_palette_open);
                assert!(rt.state.command_palette_query.is_empty());
                assert_eq!(
                    rt.state.desktop_settings.theme,
                    theme::ThemePreference::Light
                );
            } else {
                assert!(rt.state.shell_ui.search_overlay_open);
                assert!(rt.state.shell_ui.search_edit.text.is_empty());
                assert_ne!(
                    rt.state.route().active_thread_id.as_deref(),
                    Some("notes-id")
                );
            }
            rt.key(KeyEvent::from(Key::Text(query.into())));
            settle_shell(&mut rt);
            rt.key(KeyEvent::from(Key::Enter));
            settle_shell(&mut rt);
            assert!(!rt.state.command_palette_open);
            assert!(!rt.state.shell_ui.search_overlay_open);
            assert_eq!(
                rt.state.desktop_settings.theme,
                theme::ThemePreference::Dark
            );
            if command == 'f' {
                assert_eq!(
                    rt.state.route().active_thread_id.as_deref(),
                    Some("notes-id")
                );
            }
        }
    }

    #[test]
    fn long_usage_breakdowns_scroll_within_the_chat_menu_in_short_windows() {
        use crate::state::{ModelUsageBreakdown, UsageSummary};
        let mut s = AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        let thread = s.thread_runtime_by_id.get_mut("release-check").unwrap();
        thread.usage_hard_cap_reached = true;
        thread.usage = Some(UsageSummary {
            input_tokens: 1_250_000,
            output_tokens: 50_000,
            by_model: (0..24)
                .map(|i| {
                    let model = format!("my-very-long-model-name-{i:02}");
                    (
                        model.clone(),
                        ModelUsageBreakdown {
                            provider: "Example".into(),
                            model,
                            turns: i + 1,
                            estimated_cost_usd: Some((24 - i) as f64),
                            ..Default::default()
                        },
                    )
                })
                .collect(),
            ..Default::default()
        });
        s.shell_ui.usage_more_details = true;
        let mut rt = Runtime::new(s, test_shell_root, (356.0, 380.0), Env::new(true, 1.5));
        let mut insets = rune::ChromeInsets::default();
        insets.trailing = 138.0;
        insets.height = 38.0;
        rt.set_chrome_insets(insets);
        settle_shell(&mut rt);
        press_shell(&mut rt, "topbar-actions");
        let panel = rt.presented("topbar-usage-popover-content").unwrap().0;
        assert!(panel[1] >= 0.0 && panel[1] + panel[3] <= 380.5, "{panel:?}");
        let (x, y) = rt.find("topbar-usage-popover-content").unwrap();
        rt.pointer_move(x, y);
        rt.wheel_began();
        rt.wheel(x, y, -2000.0);
        rt.wheel_ended();
        settle_shell(&mut rt);
        let cap = rt.presented("topbar-clear-hard-cap").unwrap().0;
        assert!(
            cap[1] >= panel[1] && cap[1] + cap[3] <= panel[1] + panel[3],
            "last action {cap:?} must scroll into the panel {panel:?}"
        );
        assert!(
            rt.state
                .active_thread_runtime()
                .unwrap()
                .usage_hard_cap_reached
        );
    }

    /// A busy chat with usage on a platform's title bar, sized by `narrow_title_bar_at`.
    fn narrow_title_bar_runtime(
        platform: crate::state::DesktopPlatformOverride,
    ) -> Runtime<AppState> {
        let mut s = AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.menu_platform_override = Some(platform);
        let thread = s.thread_runtime_by_id.get_mut("release-check").unwrap();
        thread.streaming = true;
        thread.usage = Some(crate::state::UsageSummary {
            input_tokens: 17_245_230,
            output_tokens: 90_000,
            estimated_cost_usd: Some(293.174),
            ..Default::default()
        });
        Runtime::new(s, test_shell_root, (950.0, 780.0), Env::new(true, 1.5))
    }

    fn narrow_title_bar_at(rt: &mut Runtime<AppState>, width: f32, leading: f32, trailing: f32) {
        let mut insets = rune::ChromeInsets::default();
        insets.leading = leading;
        insets.trailing = trailing;
        insets.height = 38.0;
        rt.set_titlebar_inset(leading);
        rt.set_chrome_insets(insets);
        rt.set_viewport((width, 780.0), 1.5);
        settle_shell(rt);
    }

    /// Every title bar item on screen sits in order between the two native button groups.
    fn assert_title_bar_items_fit(rt: &Runtime<AppState>, width: f32, leading: f32, trailing: f32) {
        let mut end = leading;
        for key in [
            "topbar-narrow-sidebar-toggle",
            "menu-bar-hamburger",
            "menu-bar-strip",
            "topbar-back",
            "topbar-forward",
            "topbar-title",
            "topbar-busy-indicator",
            "topbar-stop-turn",
            "topbar-usage-chip",
            "topbar-quick-chat",
            "topbar-inspector-toggle",
            "topbar-actions",
        ] {
            if let Some(([x, _, w, _], _)) = rt.presented(key) {
                assert!(
                    x >= end - 0.5 && x + w <= width - trailing + 0.5,
                    "{key} at {x}..{} must fit between {end} and {} (width {width})",
                    x + w,
                    width - trailing
                );
                end = x + w;
            }
        }
    }

    #[test]
    fn first_frame_uses_live_window_width_at_launch_resize_and_zoom() {
        let mut s = AppState {
            menu_platform_override: Some(crate::state::DesktopPlatformOverride::Linux),
            ..Default::default()
        };
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.thread_runtime_by_id
            .get_mut("release-check")
            .unwrap()
            .streaming = true;
        let mut rt = Runtime::new(s, test_shell_root, (308.0, 780.0), Env::new(true, 1.5));
        let mut insets = rune::ChromeInsets::default();
        insets.leading = 76.0;
        insets.trailing = 138.0;
        insets.height = 38.0;
        rt.set_titlebar_inset(insets.leading);
        rt.set_chrome_insets(insets);

        // Deliberately inspect a single draw, before any settling or follow-up commit.
        rt.frame(0.0);
        let mut edge = insets.leading + 4.0;
        assert!(rt.find("menu-bar-hamburger").is_none());
        for key in ["topbar-stop-turn", "topbar-actions"] {
            let [x, _, w, _] = rt
                .presented(key)
                .unwrap_or_else(|| panic!("missing {key} on launch"))
                .0;
            assert!(x >= edge && w >= 27.5 && x + w <= 308.0 - insets.trailing);
            edge = x + w + 1.0;
        }
        assert!(rt.find("sidebar-pane").is_none());
        assert_eq!(rt.state.shell_ui.layout_width(), 308.0);

        rt.set_viewport((1280.0, 780.0), 1.5);
        rt.frame(0.016);
        assert!(rt.find("sidebar-pane").is_some());
        assert!(rt.find("topbar-quick-chat").is_none());
        assert!(rt.find("topbar-inspector-toggle").is_some());
        assert!(rt.find("menu-bar-strip").is_some());

        rt.set_viewport((840.0, 780.0), 1.5);
        rt.state.ui_scale = 1.25;
        rt.invalidate();
        rt.frame(0.016);
        assert!(rt.find("topbar-narrow-sidebar-toggle").is_some());
        assert!(rt.find("menu-bar-hamburger").is_some());
        assert!(state::right_rail_uses_overlay(&rt.state));
        assert_eq!(rt.state.shell_ui.layout_width(), 672.0);
        settle_shell(&mut rt);
        assert_eq!(rt.state.shell_ui.viewport_width, 672.0);
    }

    #[test]
    fn narrow_chat_actions_and_stop_stay_clear_of_window_buttons_during_resize() {
        use crate::state::DesktopPlatformOverride::{Linux, MacOs, Windows};
        // Linux adds its in-window application menu to the same title bar.
        for platform in [MacOs, Windows, Linux] {
            let mut rt = narrow_title_bar_runtime(platform);
            for (width, leading, trailing) in [
                (678.0, 0.0, 138.0),
                (540.0, 72.0, 0.0),
                (308.0, 72.0, 138.0),
                (320.0, 0.0, 138.0),
                (359.0, 72.0, 138.0),
                (360.0, 72.0, 138.0),
                (405.0, 72.0, 138.0),
                (380.0, 0.0, 0.0),
                (425.0, 0.0, 0.0),
                (590.0, 72.0, 138.0),
                (635.0, 72.0, 138.0),
                (396.0, 0.0, 138.0),
                (580.0, 0.0, 0.0),
                (625.0, 0.0, 0.0),
                (680.0, 0.0, 0.0),
                (396.0, 0.0, 138.0),
            ] {
                narrow_title_bar_at(&mut rt, width, leading, trailing);
                assert_title_bar_items_fit(&rt, width, leading, trailing);
                let stop = rt.presented("topbar-stop-turn").expect("Stop").0;
                assert!(stop[2] >= 27.5);
                let available = width - leading - trailing;
                let small = available < if platform == Linux { 425.0 } else { 380.0 };
                assert_eq!(rt.find("topbar-actions").is_some(), small);
                assert!(rt.find("topbar-usage-chip").is_none());
                assert_eq!(
                    rt.find("menu-bar-hamburger").is_some(),
                    platform == Linux && available >= 150.0,
                    "{platform:?} application menu button at width {width}"
                );
            }
            press_shell(&mut rt, "topbar-actions");
            assert!(rt.state.shell_ui.toolbar_popover_open);
            assert!(rt.find("topbar-quick-chat").is_some());
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Estimated cost"))
            );
            press_shell(&mut rt, "topbar-inspector-toggle");
            assert!(!rt.state.shell_ui.toolbar_popover_open);
            assert!(rt.state.shell_ui.right_overlay_open);
            assert!(rt.presented("side-tabs-collapse").unwrap().0[1] >= 38.0);
            assert!(state::handle_escape(&mut rt.state));
            rt.invalidate();
            settle_shell(&mut rt);
            press_shell(&mut rt, "topbar-narrow-sidebar-toggle");
            assert!(rt.state.shell_ui.left_overlay_open);
            assert!(rt.presented("sidebar-new-chat").unwrap().0[1] >= 38.0);
        }
    }

    #[test]
    fn smallest_title_bar_swaps_stop_for_the_linux_menu_only_while_it_is_open() {
        let (width, leading, trailing) = (308.0, 72.0, 138.0);
        let mut rt = narrow_title_bar_runtime(crate::state::DesktopPlatformOverride::Linux);
        rt.on_key = Some(handle_key);
        narrow_title_bar_at(&mut rt, width, leading, trailing);
        assert!(rt.find("menu-bar-hamburger").is_none());
        assert!(rt.find("topbar-stop-turn").is_some());

        // F10 opens the application menu, which needs its button to hang from.
        rt.key(rune::KeyEvent::from(rune::Key::Function(10)));
        settle_shell(&mut rt);
        assert!(rt.state.shell_ui.menu_bar.is_active());
        assert!(rt.presented("menu-bar-hamburger").is_some());
        assert!(rt.find("topbar-stop-turn").is_none());
        assert!(rt.find("topbar-narrow-sidebar-toggle").is_none());
        assert!(rt.presented("topbar-actions").is_some());
        assert_title_bar_items_fit(&rt, width, leading, trailing);

        rt.key(rune::KeyEvent::from(rune::Key::Function(10)));
        settle_shell(&mut rt);
        assert!(!rt.state.shell_ui.menu_bar.is_active());
        assert!(rt.find("menu-bar-hamburger").is_none());
        assert!(rt.find("topbar-stop-turn").is_some());
        assert_title_bar_items_fit(&rt, width, leading, trailing);

        // The same menu must be reachable without a hardware F10 key.
        press_shell(&mut rt, "topbar-actions");
        press_shell(&mut rt, "topbar-application-menu");
        assert!(!rt.state.shell_ui.toolbar_popover_open);
        assert!(rt.state.shell_ui.menu_bar.narrow_menu_open);
        assert!(rt.find("menu-bar-dropdown-modal").is_some());
        assert_title_bar_items_fit(&rt, width, leading, trailing);
        rt.key(rune::KeyEvent::from(rune::Key::Escape));
        settle_shell(&mut rt);
        assert!(!rt.state.shell_ui.menu_bar.is_active());
        assert!(rt.find("topbar-stop-turn").is_some());
        assert_title_bar_items_fit(&rt, width, leading, trailing);
    }

    #[test]
    fn secondary_headers_keep_actions_inside_native_caption_insets() {
        for (mode, width, action, close) in [
            (
                WindowMode::QuickChat,
                360.0,
                "quick-chat-pop-out",
                "quick-chat-close",
            ),
            (
                WindowMode::Thread,
                640.0,
                "thread-window-open-main",
                "thread-window-close",
            ),
            (WindowMode::Utility, 320.0, "utility-open-main", ""),
        ] {
            for (leading, trailing) in [(0.0, 138.0), (72.0, 0.0), (0.0, 0.0)] {
                let mut s = AppState {
                    scene_mode: true,
                    window_mode: mode,
                    ..Default::default()
                };
                s.onboarding.completed = true;
                s.active_workspace_id = Some("ws".into());
                s.workspaces.push(crate::state::WorkspaceRecord::new(
                    "ws",
                    "A very long project name ".repeat(10),
                    "/test",
                    1,
                ));
                let mut rt = Runtime::new(s, test_shell_root, (width, 480.0), Env::new(false, 1.0));
                let mut insets = rune::ChromeInsets::default();
                insets.trailing = trailing;
                insets.height = 38.0;
                rt.set_chrome_insets(insets);
                rt.set_titlebar_inset(leading);
                rt.frame(0.0);
                let (rect, _) = rt.presented(action).expect("window action");
                assert!(
                    rect[0] >= leading && rect[2] > 0.0 && rect[0] + rect[2] <= width - trailing,
                    "{action} {rect:?} with {leading} and {trailing} reserved"
                );
                if !close.is_empty() {
                    assert_eq!(
                        rt.find(close).is_some(),
                        leading + trailing == 0.0,
                        "{close}"
                    );
                }
                if mode == WindowMode::QuickChat {
                    let (title, _) = rt.presented("quick-chat-title").unwrap();
                    assert!(title[0] >= leading && title[2] > 0.0, "{title:?}");
                }
            }
        }
    }

    #[test]
    fn compact_canvas_drawer_clears_only_the_native_caption_band() {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.shell_ui.viewport_width = 900.0;
        s.feature_flags.insert("canvas".into(), true);
        s.dispatch(Action::Shell(ShellAction::OpenFilePreview(Box::new(
            FilePreviewState {
                workspace_id: "ws-1".into(),
                path: "/tmp/ws-1/notes.md".into(),
                title: "notes.md".into(),
                content: Some("# Compact\n\nOverlay canvas".into()),
                is_markdown: true,
                ..Default::default()
            },
        ))));

        let mut rt = Runtime::new(s, test_shell_root, (900.0, 700.0), Env::new(true, 1.0));
        for (leading, trailing) in [(0.0, 0.0), (72.0, 0.0), (0.0, 138.0)] {
            let mut insets = rune::ChromeInsets::default();
            insets.leading = leading;
            insets.trailing = trailing;
            insets.height = 38.0;
            rt.set_titlebar_inset(leading);
            rt.set_chrome_insets(insets);
            settle_shell(&mut rt);
            let (drawer_rect, _) = rt
                .presented("adaptive-right-drawer-panel")
                .expect("compact overlay drawer should be mounted");
            let (canvas_rect, _) = rt
                .presented("canvas-pane")
                .expect("canvas pane should be mounted in drawer");
            assert_eq!(drawer_rect[1], 0.0);
            let expected = if leading + trailing > 0.0 {
                insets
                    .height
                    .max(crate::theme::layout::SHELL_TOOLBAR_HEIGHT)
            } else {
                0.0
            };
            assert!(
                (canvas_rect[1] - expected).abs() <= 2.0,
                "canvas starts at {} with {leading} and {trailing} reserved, expected {expected}",
                canvas_rect[1]
            );
        }
    }

    #[test]
    fn quick_chat_clears_only_titlebar_band() {
        let mut qc = AppState {
            scene_mode: true,
            window_mode: WindowMode::QuickChat,
            ..Default::default()
        };
        qc.onboarding.completed = true;
        let mut qc_rt = Runtime::new(qc, test_shell_root, (440.0, 560.0), Env::new(true, 1.0));
        let mut qc_insets = rune::ChromeInsets::default();
        qc_insets.leading = 72.0;
        qc_insets.height = 38.0;
        qc_rt.set_titlebar_inset(72.0);
        qc_rt.set_chrome_insets(qc_insets);
        qc_rt.frame(0.0);
        let (qc_header_rect, _) = qc_rt
            .presented("quick-chat-header")
            .expect("quick chat header should be mounted");
        assert!(
            qc_header_rect[3] <= 44.0,
            "quick chat header should stay within ~42px titlebar height, got h={}",
            qc_header_rect[3]
        );
    }

    #[test]
    fn resizing_a_report_preview_restores_the_split_and_keeps_the_file_controls_visible() {
        let mut s = AppState::default();
        crate::scene_comparison_csv(&mut s);
        s.onboarding.completed = true;
        let mut rt = Runtime::new(s, test_shell_root, (1320.0, 820.0), Env::new(false, 1.5));
        for (width, split) in [
            (1320.0, true),
            (840.0, false),
            (356.0, false),
            (680.0, true),
            (640.0, false),
            (1280.0, true),
        ] {
            rt.set_viewport((width, 820.0), 1.5);
            for _ in 0..3 {
                rt.frame(0.016);
                rt.settle_all();
            }
            assert!(
                rt.find("spreadsheet-preview-root").is_some(),
                "width {width}"
            );
            assert_eq!(
                rt.find("primary-split-with-preview").is_some(),
                split,
                "width {width}"
            );
            assert_eq!(
                rt.find("file-preview-maximize").is_some(),
                split,
                "width {width}"
            );
            let [left, _, w, _] = rt.presented("inline-file-preview").unwrap().0;
            let [x, _, close_width, _] = rt.presented("file-preview-close").unwrap().0;
            assert!(
                left >= 0.0 && left + w <= width + 1.0,
                "{left} + {w} in {width}"
            );
            assert!(x >= left && close_width > 0.0 && x + close_width <= left + w);
            assert!(!rt.state.shell_ui.preview_maximized);
        }
        let (x, y) = rt.find("file-preview-close").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.active_file_preview.is_none());
        assert!(rt.find("comparison-report").is_some());
    }

    #[test]
    fn inline_spreadsheet_preview_gives_preview_majority_width() {
        let csv = "item,jan,feb,mar,apr\nRent,1200,1200,1200,1200\nFood,350,360,340,370\n";
        let spreadsheet = crate::views::preview::read_spreadsheet(
            Path::new("budget.csv"),
            csv.as_bytes().to_vec(),
            false,
        )
        .expect("csv should decode cleanly");

        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.feature_flags.insert("canvas".into(), true);
        s.dispatch(Action::Shell(ShellAction::SetContextSidebarOpen(false)));
        s.dispatch(Action::Shell(ShellAction::OpenFilePreview(Box::new(
            FilePreviewState {
                workspace_id: "ws-1".into(),
                path: "/tmp/ws-1/budget.csv".into(),
                title: "budget.csv".into(),
                content: Some(csv.into()),
                spreadsheet: Some(spreadsheet),
                ..Default::default()
            },
        ))));

        let mut rt = Runtime::new(s, test_shell_root, (1280.0, 820.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let (chat_rect, _) = rt
            .presented("primary-subview-pane")
            .expect("chat split pane should be mounted");
        let (preview_rect, _) = rt
            .presented("inline-file-preview")
            .expect("inline preview pane should be mounted");
        assert!(
            preview_rect[2] > chat_rect[2] && preview_rect[2] >= 550.0,
            "preview pane should receive ~62% majority width (>=550px), got preview={} vs chat={}",
            preview_rect[2],
            chat_rect[2]
        );
    }

    #[test]
    fn quick_chat_pop_out_switches_main_window_to_new_chat_from_landing() {
        let mut s = AppState {
            scene_mode: true,
            window_mode: WindowMode::QuickChat,
            active_workspace_id: Some("ws-1".into()),
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.workspaces.push(crate::state::WorkspaceRecord {
            id: "ws-1".into(),
            name: "Alpha".into(),
            path: "/tmp/alpha".into(),
            ..Default::default()
        });

        let mut rt = Runtime::new(s, test_shell_root, (440.0, 560.0), Env::new(true, 1.0));
        rt.frame(0.0);

        let (px, py) = rt
            .find("quick-chat-pop-out")
            .expect("Pop out button must render in Quick Chat");
        rt.pointer_move(px, py);
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(0.0);

        assert!(!rt.state.quick_chat_open);
        assert!(matches!(
            rt.state.services.emitted_window_commands.last(),
            Some(crate::state::WindowCommand::FocusMain {
                open_new_chat_workspace: Some(ws),
                open_thread_id: None,
            }) if ws == "ws-1"
        ));
    }

    #[test]
    fn inline_presentation_preview_mounts_and_handles_keys_without_double_dispatch() {
        use crate::views::preview::{PresentationPreviewData, PresentationSlideData};
        use rune::{Key, KeyEvent, Mods};

        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.dispatch(Action::Shell(ShellAction::SetContextSidebarOpen(false)));
        s.dispatch(Action::Shell(ShellAction::OpenFilePreview(
            Box::new(FilePreviewState {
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
                        ..Default::default()
                        })
                        .collect(),
                    rendering_mode: Some("rendered".into()),
                    ..Default::default()
                })),
                ..Default::default()
            }),
        )));

        let mut rt = Runtime::new(s, test_shell_root, (1280.0, 820.0), Env::new(true, 1.0));
        rt.on_key = Some(handle_key);
        rt.frame(0.0);

        assert!(
            rt.find("pptx-preview-root").is_some(),
            "inline presentation preview must mount instead of binary fallback"
        );
        let (preview_rect, _) = rt
            .presented("inline-file-preview")
            .expect("inline preview pane should be mounted");
        assert!(preview_rect[2] >= 550.0);
        assert_eq!(rt.state.preview_ui.active_slide, 0);

        // Unfocused key goes through shell::handle_key once (0 -> 1).
        rt.key(KeyEvent {
            key: Key::Right,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.preview_ui.active_slide, 1);

        // Focus pptx-preview-root: element .on_key handles once without double-dispatch (1 -> 2).
        let (rx, ry) = rt
            .find("pptx-preview-root")
            .expect("pptx-preview-root must be clickable");
        rt.pointer_move(rx, ry);
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Right,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.preview_ui.active_slide, 2);

        // Focus a non-preview text input (composer_edit): slide keys must not hijack it.
        rt.state.composer_edit.focused = true;
        if let Some((cx, cy)) = rt.find("composer-input") {
            rt.pointer_move(cx, cy);
            rt.pointer_down(cx, cy);
            rt.pointer_up(cx, cy);
            rt.frame(0.0);
        }
        rt.key(KeyEvent {
            key: Key::Left,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.preview_ui.active_slide, 2);
    }

    #[test]
    fn swapping_to_settings_and_between_pages_lands_settled_on_first_frame_without_opacity_dip() {
        use crate::state::DesktopPlatformOverride;
        use rune::{Key, KeyEvent, Mods};

        for platform in [
            DesktopPlatformOverride::MacOs,
            DesktopPlatformOverride::Windows,
            DesktopPlatformOverride::Linux,
        ] {
            let mut s = AppState {
                scene_mode: true,
                menu_platform_override: Some(platform),
                ..Default::default()
            };
            s.onboarding.completed = true;
            s.desktop_settings.reduce_motion = false;
            s.workspaces.push(crate::state::WorkspaceRecord::new(
                "ws-1",
                "Demo",
                "/tmp/demo",
                1,
            ));
            s.active_workspace_id = Some("ws-1".into());
            s.threads.push(crate::state::ThreadRecord {
                id: "th-1".into(),
                workspace_id: "ws-1".into(),
                title: "Active chat".into(),
                ..Default::default()
            });
            s.dispatch(Action::Navigate(crate::actions::NavAction::OpenThread(
                "th-1".into(),
            )));

            let mut rt = Runtime::new(s, test_shell_root, (1280.0, 820.0), Env::new(true, 1.0));
            rt.poll = Some(crate::perf_hooks::poll);
            rt.on_key = Some(crate::views::shell::handle_key);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(1.0 / 60.0);

            let click = |rt: &mut Runtime<AppState>, key: &str| {
                let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
            };

            let assert_settled_swap = |rt: &mut Runtime<AppState>, step: &str, keys: &[&str]| {
                let commits_before = rt.stats.commits;
                rt.frame(1.0 / 60.0);
                assert!(
                    !rt.state.settle_after_navigation,
                    "{platform:?} {step}: navigation must settle on the triggering frame, not wait for poll_app"
                );
                let els = rt.elements();
                let exiting: Vec<&str> = els
                    .iter()
                    .filter(|e| e.exiting)
                    .map(|e| e.key.as_deref().unwrap_or(e.path.as_str()))
                    .collect();
                assert!(
                    exiting.is_empty(),
                    "{platform:?} {step}: outgoing elements must unmount immediately without exiting fade: {exiting:?}"
                );
                let moving: Vec<&str> = els
                    .iter()
                    .filter(|e| e.moving)
                    .map(|e| e.key.as_deref().unwrap_or(e.path.as_str()))
                    .collect();
                assert!(
                    moving.is_empty(),
                    "{platform:?} {step}: view swap must not leave elements mid-motion on frame 1: {moving:?}"
                );
                for key in keys {
                    let (_, op) = rt
                        .presented(key)
                        .unwrap_or_else(|| panic!("{platform:?} {step}: missing {key} on frame 1"));
                    assert!(
                        (op - 1.0).abs() < 1e-3,
                        "{platform:?} {step}: {key} dipped opacity to {op} on frame 1"
                    );
                }
                let commits_after_first = rt.stats.commits;
                assert!(
                    commits_after_first > commits_before,
                    "{platform:?} {step}: frame 1 should commit the navigation"
                );
                rt.frame(1.0 / 60.0);
                assert_eq!(
                    rt.stats.commits, commits_after_first,
                    "{platform:?} {step}: frame 2 must not trigger a deferred settle commit"
                );
            };

            // 1. Click sidebar Settings row: Frame 1 must show Settings settled at full opacity with
            //    the shared shell frame intact and zero exiting chat elements.
            click(&mut rt, "sidebar-settings");
            assert_settled_swap(
                &mut rt,
                "sidebar-settings -> Settings",
                &[
                    "shell",
                    "sidebar-pane",
                    "main-column",
                    "settings-nav-rail",
                    "settings-main-pane",
                    "settings-page-models",
                ],
            );
            assert_eq!(rt.state.route().view, ViewId::Settings);
            assert!(
                rt.presented("chat-view").is_none()
                    && rt.presented("sidebar-toolbar-cluster").is_none(),
                "outgoing chat chrome must unmount immediately on settings entry frame"
            );

            // 2. Switch Settings page (Models -> Desktop): Frame 1 must land settled at full opacity.
            click(&mut rt, "settings-nav-desktop");
            assert_settled_swap(
                &mut rt,
                "Models -> Desktop",
                &["shell", "settings-main-pane", "settings-page-desktop"],
            );
            assert!(rt.presented("settings-page-models").is_none());

            // 3. Click Back to chat: Frame 1 must return to Chat settled at full opacity.
            click(&mut rt, "settings-back-button");
            assert_settled_swap(
                &mut rt,
                "settings-back-button -> Chat",
                &["shell", "sidebar-pane", "main-column", "chat-view"],
            );
            assert_eq!(rt.state.route().view, ViewId::Chat);
            assert!(rt.presented("settings-main-pane").is_none());

            // 4. Collapse sidebar in Chat, confirm the removed topbar settings icon is absent,
            // then open Settings via Cmd+, and Escape back.
            assert!(
                rt.presented("topbar-settings").is_none(),
                "topbar-settings must not be rendered on {platform:?}"
            );
            rt.update(|s, _| s.sidebar.set_open(false));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(1.0 / 60.0);
            assert!(
                rt.presented("topbar-settings").is_none(),
                "topbar-settings must remain absent when sidebar is collapsed on {platform:?}"
            );

            rt.key(KeyEvent {
                key: Key::Command(','),
                mods: Mods {
                    cmd: true,
                    ..Default::default()
                },
            });
            assert_settled_swap(
                &mut rt,
                "collapsed Chat Cmd+, -> Settings",
                &["shell", "sidebar-pane", "main-column", "settings-main-pane"],
            );
            assert_eq!(rt.state.route().view, ViewId::Settings);
            let (sb_rect, sb_op) = rt
                .presented("sidebar-pane")
                .expect("settings sidebar-pane must present immediately");
            assert!(
                (sb_op - 1.0).abs() < 1e-3
                    && (sb_rect[2] - rt.state.settings_ui.nav_pane.width()).abs() < 1.0,
                "settings sidebar-pane should snap to full width & opacity on frame 1: rect={sb_rect:?}, op={sb_op}"
            );

            rt.key(KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            });
            assert_settled_swap(
                &mut rt,
                "Escape -> Chat",
                &["shell", "main-column", "chat-view"],
            );
            assert_eq!(rt.state.route().view, ViewId::Chat);

            // 5. Re-opening Settings via Cmd+, settles on frame 1.
            rt.key(KeyEvent {
                key: Key::Command(','),
                mods: Mods {
                    cmd: true,
                    ..Default::default()
                },
            });
            assert_settled_swap(
                &mut rt,
                "Cmd+, -> Settings",
                &["shell", "sidebar-pane", "main-column", "settings-main-pane"],
            );
            assert_eq!(rt.state.route().view, ViewId::Settings);
        }
    }
}
