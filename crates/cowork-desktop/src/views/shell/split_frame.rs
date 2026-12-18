//! Full-bleed desktop split shell replacing inset card chrome so panes meet window edges cleanly.

use std::cell::Cell;

use rune::{Align, Anim, Color, Cursor, El, Phase, Side, Spring, Transition, Tx, col, el, row};
use rune_kit::shell::{PaneState, SIDEBAR};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit};

use crate::motion::{
    DEFAULT_FLICK_VELOCITY, MotionTokens, VelocityTracker, release_anim, rubber_band_clamp,
    snap_binary,
};
use crate::state::AppState;
use crate::theme::layout::SHELL_TOOLBAR_HEIGHT as TOOLBAR_HEIGHT;
use crate::views::shell::state::PaneAnimDeadline;

const GRIP_WIDTH: f32 = 6.0;
const GRIP_STEP: f32 = 8.0;
pub(crate) const TOGGLE_SIDE: f32 = 28.0;
/// Back and forward beside the sidebar toggle (base `ToolbarButton`s, the toolbar size).
pub(crate) const NAV_BUTTON_SIDE: f32 = crate::theme::layout::TOOLBAR_BUTTON_SIZE;
const CLUSTER_GAP: f32 = 2.0;
pub(crate) const TOOLBAR_EDGE_PAD: f32 = 12.0;
pub(crate) const TRAILING_ACTION_GAP: f32 = 4.0;
/// Trailing padding a titlebar-hosted inspector tab bar reserves for the pinned top-right
/// inspector toggle plus a `TRAILING_ACTION_GAP` gap beside it.
pub(crate) const INSPECTOR_TITLEBAR_TRAILING_PAD: f32 =
    TOOLBAR_EDGE_PAD + TOGGLE_SIDE + TRAILING_ACTION_GAP;
const POST_LIGHTS_GAP: f32 = 14.0;
const TOGGLE_CONTENT_GAP: f32 = 8.0;
const RUBBER_BAND_DIMENSION: f32 = 48.0;

/// Horizontal toolbar mounted seamlessly at the top of the main column (`48`pt row).
pub struct ShellToolbar {
    leading: Vec<El>,
    trailing: Vec<El>,
}

impl ShellToolbar {
    /// Creates an empty toolbar band.
    pub fn new() -> Self {
        Self {
            leading: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// Appends a control or metadata element to the leading toolbar slot.
    pub fn leading(mut self, e: El) -> Self {
        self.leading.push(e);
        self
    }

    /// Appends a control or indicator element to the trailing toolbar slot.
    pub fn trailing(mut self, e: El) -> Self {
        self.trailing.push(e);
        self
    }

    fn build(self, leading_pad: f32, trailing_pad: f32, motion: Spring) -> El {
        row()
            .key("toolbar")
            .role("toolbar")
            .w_full()
            .h(TOOLBAR_HEIGHT)
            .pl(leading_pad)
            .pr(trailing_pad)
            .gap(4.0)
            .center_y()
            .window_drag()
            .motion(motion)
            .child(
                row()
                    .key("leading")
                    .gap(4.0)
                    .center_y()
                    .shrink()
                    .min_w(0.0)
                    .children(self.leading),
            )
            .child(el().key("spacer").grow(1.0).a11y_hidden())
            .child(
                row()
                    .key("trailing")
                    .gap(TRAILING_ACTION_GAP)
                    .center_y()
                    .children(self.trailing),
            )
    }

    /// Builds a window-spanning transparent toolbar band whose leading cluster (chat title,
    /// inline menu strip, busy pill) tracks `anchor_key`'s live drawn trailing edge 1:1 at
    /// `TOOLBAR_EDGE_PAD` points away and clamps cleanly at `min_leading_x` beside the pinned
    /// sidebar toggle/nav cluster without lagging or colliding during collapse/expand animations.
    fn build_anchored(
        self,
        min_leading_x: f32,
        anchor_key: &str,
        right_reserve_w: f32,
        trailing_pad: f32,
        width_spring: Spring,
    ) -> El {
        // `El::anchored_in` insets its boundary by 8 pt on every side (`MARGIN`), so offsetting
        // `toolbar-title-bounds` left by 8 pt puts `left_min` at `min_leading_x` and `right_max`
        // 8 pt before the right inspector / trailing controls.
        const ANCHOR_MARGIN: f32 = 8.0;
        let left_reserve = (min_leading_x - ANCHOR_MARGIN).max(0.0);
        let leading = row()
            .key("leading")
            .w_full()
            .h(32.0)
            .gap(4.0)
            .center_y()
            .shrink()
            .min_w(0.0)
            .window_drag()
            .children(self.leading)
            .anchored_fit(anchor_key, Side::Right, Align::Center, TOOLBAR_EDGE_PAD)
            .anchored_in("toolbar-title-bounds");

        let title_bounds = el()
            .key("toolbar-title-bounds")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .motion(width_spring)
            .child(
                el().key("toolbar-title-inner")
                    .pin(
                        Some(ANCHOR_MARGIN),
                        Some(0.0),
                        Some(ANCHOR_MARGIN),
                        Some(0.0),
                    )
                    .motion(width_spring)
                    .clip_soft(0.0)
                    .child(leading),
            );

        // Keep the trailing toggle pinned at the top-right window corner, while letting clicks
        // pass directly through to the inspector's top tab bar whenever the right rail is hoisted
        // into the titlebar row. Keep `toolbar-inspector-reserve` mounted at `0` width when closed
        // so its width glides in lockstep with `inspector-pane` instead of snapping on open/close.
        let bar = row()
            .key("toolbar")
            .role("toolbar")
            .pin(Some(0.0), Some(0.0), Some(0.0), None)
            .h(TOOLBAR_HEIGHT)
            .pr(trailing_pad)
            .center_y()
            .child(
                el().key("toolbar-cluster-reserve")
                    .w(left_reserve)
                    .h_full()
                    .a11y_hidden()
                    .inert(),
            )
            .child(title_bounds)
            .child(
                el().key("toolbar-inspector-reserve")
                    .w(right_reserve_w)
                    .h_full()
                    .motion(width_spring)
                    .transition(Transition::none())
                    .a11y_hidden()
                    .inert(),
            );
        bar.child(
            row()
                .key("trailing")
                .gap(TRAILING_ACTION_GAP)
                .center_y()
                .children(self.trailing),
        )
    }
}

impl Default for ShellToolbar {
    fn default() -> Self {
        Self::new()
    }
}

type AnimDeadlineAccess = fn(&AppState) -> &Cell<Option<PaneAnimDeadline>>;

struct SplitPaneSpec {
    state: PaneState,
    content: El,
    padding: [f32; 2],
    dragging: bool,
    settled_closed: bool,
    rubber_band_width: Option<f32>,
    allow_flick_collapse: bool,
    access: fn(&mut AppState) -> &mut PaneState,
    drag_start: fn(&mut AppState) -> &mut Option<f32>,
    velocity_access: Option<fn(&mut AppState) -> &mut VelocityTracker>,
    rubber_band_access: Option<fn(&mut AppState) -> &mut Option<f32>>,
    anim_deadline_access: Option<AnimDeadlineAccess>,
}

/// Full-bleed split window shell without inset frame padding or nested corner radii.
pub struct FullBleedSplit {
    main: El,
    toolbar: ShellToolbar,
    sidebar: Option<SplitPaneSpec>,
    inspector: Option<SplitPaneSpec>,
    titlebar_inset: f32,
    trailing_inset: f32,
    inspector_in_titlebar: bool,
    show_toggle: bool,
    unread: bool,
    toggle_shortcut: Option<String>,
    motion: MotionTokens,
    spring: Spring,
    sidebar_vibrancy: Option<f32>,
    sidebar_nav: Vec<El>,
}

impl FullBleedSplit {
    /// Creates a full-bleed split container wrapping `main`.
    pub fn new(main: El) -> Self {
        Self {
            main,
            toolbar: ShellToolbar::new(),
            sidebar: None,
            inspector: None,
            titlebar_inset: 0.0,
            trailing_inset: 0.0,
            inspector_in_titlebar: false,
            show_toggle: true,
            unread: false,
            toggle_shortcut: None,
            motion: crate::motion::EXPRESSIVE,
            spring: crate::motion::PANE,
            sidebar_vibrancy: None,
            sidebar_nav: Vec::new(),
        }
    }

    /// Buttons that sit beside the sidebar toggle (back and forward), in the sidebar's title
    /// bar while it is open and at the start of the toolbar while it is collapsed. The cluster
    /// never moves, so nothing jumps as the sidebar opens or closes.
    pub fn sidebar_nav(mut self, buttons: Vec<El>) -> Self {
        self.sidebar_nav = buttons;
        self
    }

    /// Backs the sidebar with the platform's vibrancy material (macOS `NSVisualEffectView`)
    /// under a tint of the sidebar colour at `tint_alpha`, so a little of the desktop shows
    /// through the window chrome. Elsewhere, and in opaque windows, the opaque sidebar fill draws.
    pub fn sidebar_vibrancy(mut self, tint_alpha: Option<f32>) -> Self {
        self.sidebar_vibrancy = tint_alpha.map(|a| a.clamp(0.0, 1.0));
        self
    }

    /// Sets the main pane's top toolbar.
    pub fn toolbar(mut self, toolbar: ShellToolbar) -> Self {
        self.toolbar = toolbar;
        self
    }

    /// Configures the collapsible leading sidebar pane.
    pub fn sidebar(
        mut self,
        state: &PaneState,
        dragging: bool,
        access: fn(&mut AppState) -> &mut PaneState,
        drag_start: fn(&mut AppState) -> &mut Option<f32>,
        content: El,
    ) -> Self {
        self.sidebar = Some(SplitPaneSpec {
            state: *state,
            content,
            padding: [0.0; 2],
            dragging,
            settled_closed: false,
            rubber_band_width: None,
            allow_flick_collapse: false,
            access,
            drag_start,
            velocity_access: None,
            rubber_band_access: None,
            anim_deadline_access: None,
        });
        self
    }

    /// Attaches velocity tracking, rubber-band overshoot preview, and flick-to-collapse handoff
    /// to the leading sidebar resize grip.
    pub(crate) fn sidebar_physics(
        mut self,
        rubber_band_width: Option<f32>,
        allow_flick_collapse: bool,
        velocity_access: fn(&mut AppState) -> &mut VelocityTracker,
        rubber_band_access: fn(&mut AppState) -> &mut Option<f32>,
        anim_deadline_access: AnimDeadlineAccess,
    ) -> Self {
        if let Some(sb) = &mut self.sidebar {
            sb.rubber_band_width = rubber_band_width;
            sb.allow_flick_collapse = allow_flick_collapse;
            sb.velocity_access = Some(velocity_access);
            sb.rubber_band_access = Some(rubber_band_access);
            sb.anim_deadline_access = Some(anim_deadline_access);
        }
        self
    }

    /// Marks the leading sidebar as settled closed so its inner content stays unmounted
    /// while preserving the `"sidebar-pane"` slot key for future expand animations.
    pub(crate) fn sidebar_settled_closed(mut self, settled: bool) -> Self {
        if let Some(sb) = &mut self.sidebar {
            sb.settled_closed = settled;
        }
        self
    }

    /// Horizontal padding applied inside the sidebar body (`[start, end]`).
    pub fn sidebar_padding(mut self, start: f32, end: f32) -> Self {
        if let Some(sb) = &mut self.sidebar {
            sb.padding = [start.max(0.0), end.max(0.0)];
        }
        self
    }

    /// Configures the collapsible trailing inspector pane.
    pub fn inspector(
        mut self,
        state: &PaneState,
        dragging: bool,
        access: fn(&mut AppState) -> &mut PaneState,
        drag_start: fn(&mut AppState) -> &mut Option<f32>,
        content: El,
    ) -> Self {
        self.inspector = Some(SplitPaneSpec {
            state: *state,
            content,
            padding: [0.0; 2],
            dragging,
            settled_closed: false,
            rubber_band_width: None,
            allow_flick_collapse: false,
            access,
            drag_start,
            velocity_access: None,
            rubber_band_access: None,
            anim_deadline_access: None,
        });
        self
    }

    /// Attaches velocity tracking, rubber-band overshoot preview, and flick-to-collapse handoff
    /// to the trailing inspector resize grip.
    pub(crate) fn inspector_physics(
        mut self,
        rubber_band_width: Option<f32>,
        allow_flick_collapse: bool,
        velocity_access: fn(&mut AppState) -> &mut VelocityTracker,
        rubber_band_access: fn(&mut AppState) -> &mut Option<f32>,
        anim_deadline_access: AnimDeadlineAccess,
    ) -> Self {
        if let Some(insp) = &mut self.inspector {
            insp.rubber_band_width = rubber_band_width;
            insp.allow_flick_collapse = allow_flick_collapse;
            insp.velocity_access = Some(velocity_access);
            insp.rubber_band_access = Some(rubber_band_access);
            insp.anim_deadline_access = Some(anim_deadline_access);
        }
        self
    }

    /// Marks the trailing inspector as settled closed so its inner content stays unmounted
    /// while preserving the `"inspector-pane"` slot key for future expand animations.
    pub(crate) fn inspector_settled_closed(mut self, settled: bool) -> Self {
        if let Some(insp) = &mut self.inspector {
            insp.settled_closed = settled;
        }
        self
    }

    /// Sets the leading width reserved for window controls (macOS traffic lights).
    pub fn titlebar_inset(mut self, points: f32) -> Self {
        self.titlebar_inset = points.max(0.0);
        self
    }

    /// Sets the trailing width reserved for window controls (Windows / Linux CSD caption buttons).
    pub fn trailing_inset(mut self, points: f32) -> Self {
        self.trailing_inset = points.max(0.0);
        self
    }

    /// Hoists the trailing inspector pane into the top titlebar row when there are no trailing
    /// window controls (`trailing_inset == 0`), allowing a side-tab bar to share the titlebar.
    pub fn inspector_in_titlebar(mut self, in_titlebar: bool) -> Self {
        self.inspector_in_titlebar = in_titlebar;
        self
    }

    /// Hides the floating sidebar toggle button (used by Settings and narrow drawer layouts).
    pub fn hide_sidebar_toggle(mut self) -> Self {
        self.show_toggle = false;
        self
    }

    /// Shows an unread dot on the sidebar toggle when collapsed.
    pub fn unread(mut self, unread: bool) -> Self {
        self.unread = unread;
        self
    }

    /// Sets the tooltip shortcut label for the sidebar toggle.
    pub fn toggle_shortcut(mut self, shortcut: impl Into<String>) -> Self {
        let s = shortcut.into();
        if !s.is_empty() {
            self.toggle_shortcut = Some(s);
        }
        self
    }

    /// Configures active physics tokens (Effects S-curve dot fade, interactive rebound, pane
    /// content entrance morph, and Reduce Motion state) for the split frame.
    pub fn motion_tokens(mut self, tokens: MotionTokens) -> Self {
        self.motion = tokens;
        self
    }

    /// Disables pane open/collapse spring motion when Reduce Motion is active.
    pub fn reduced_motion(mut self, reduced: bool) -> Self {
        self.motion = MotionTokens::resolve(self.motion.style, reduced);
        self
    }

    /// Sets the open/collapse spring used for both pane widths and toolbar leading glide.
    pub fn spring(mut self, spring: Spring) -> Self {
        self.spring = spring;
        self
    }

    /// Builds the full-bleed split view tree.
    pub fn build(mut self, k: &Kit) -> El {
        let motion = self.motion;
        let width_spring = if motion.reduced {
            Spring::NONE
        } else {
            self.spring
        };
        let fade_anim: Anim = if motion.reduced {
            Anim::INSTANT
        } else {
            width_spring.into()
        };
        let dot_fade: Anim = if motion.reduced {
            Anim::INSTANT
        } else {
            motion.effects.fast.into()
        };
        let interactive_spring = if motion.reduced {
            Spring::NONE
        } else {
            motion.spatial.interactive
        };

        let collapsed_toggle_x = if self.titlebar_inset > 0.0 {
            self.titlebar_inset + POST_LIGHTS_GAP
        } else {
            TOOLBAR_EDGE_PAD
        };

        let has_sidebar = self.sidebar.is_some();
        let sidebar_open = self.sidebar.as_ref().is_some_and(|sb| sb.state.is_open());
        let toggle_visible = self.show_toggle && has_sidebar;

        let nav = std::mem::take(&mut self.sidebar_nav);
        let cluster_width = TOGGLE_SIDE + nav.len() as f32 * (NAV_BUTTON_SIDE + CLUSTER_GAP);
        let floating_toggle = self.sidebar.as_ref().filter(|_| toggle_visible).map(|sb| {
            build_floating_toggle(
                k,
                sb,
                collapsed_toggle_x,
                self.unread,
                self.toggle_shortcut.as_deref(),
                dot_fade,
                nav,
            )
        });

        let min_title_x = collapsed_toggle_x + cluster_width + TOGGLE_CONTENT_GAP;
        let toolbar_pl = if toggle_visible {
            if sidebar_open {
                TOOLBAR_EDGE_PAD
            } else {
                min_title_x
            }
        } else if has_sidebar {
            TOOLBAR_EDGE_PAD
        } else {
            collapsed_toggle_x
        };

        let vibrancy = self.sidebar_vibrancy;
        let trailing_pad = if self.trailing_inset > 0.0 {
            0.0
        } else {
            TOOLBAR_EDGE_PAD
        };
        let inspector_in_titlebar = self.inspector_in_titlebar && self.trailing_inset <= 0.0;
        let inspector_shown = self
            .inspector
            .as_ref()
            .is_some_and(|insp| !insp.settled_closed || insp.state.is_open() || insp.dragging);
        let inspector_shown_w = self
            .inspector
            .as_ref()
            .map(|insp| {
                if insp.dragging {
                    insp.rubber_band_width
                        .unwrap_or_else(|| insp.state.shown_width())
                } else {
                    insp.state.shown_width()
                }
            })
            .unwrap_or(0.0);
        // When the inspector shares the titlebar row (no trailing OS caption buttons), reserve
        // an inert slot spanning `inspector_shown_w` up to the pinned toggle so clicks pass
        // straight through to the side-tab strip while the chat title stops at the divider.
        let toolbar_right_reserve = if inspector_in_titlebar && inspector_shown_w > 0.0 {
            (inspector_shown_w - TOOLBAR_EDGE_PAD - TOGGLE_SIDE).max(0.0)
        } else {
            0.0
        };
        let sidebar_el = self.sidebar.map(|sb| {
            build_pane_slot(
                "sidebar-pane",
                sb,
                true,
                motion,
                width_spring,
                interactive_spring,
                fade_anim,
                vibrancy,
                k,
            )
        });
        let mut inspector_el = self.inspector.map(|insp| {
            build_pane_slot(
                "inspector-pane",
                insp,
                false,
                motion,
                width_spring,
                interactive_spring,
                fade_anim,
                None,
                k,
            )
        });

        let (main_toolbar_el, shell_toolbar_el) = if toggle_visible {
            let mut toolbar_spacer = el()
                .key("toolbar-spacer")
                .w_full()
                .h(TOOLBAR_HEIGHT)
                .window_drag()
                .a11y_hidden();
            if !inspector_in_titlebar {
                let border_color = if inspector_shown {
                    k.c.border_muted
                } else {
                    Color::TRANSPARENT
                };
                toolbar_spacer = toolbar_spacer
                    .border_sides([0.0, 0.0, 1.0, 0.0], border_color)
                    .motion(if motion.reduced {
                        Spring::NONE
                    } else {
                        motion.effects.fast
                    });
            }
            (
                toolbar_spacer,
                Some(self.toolbar.build_anchored(
                    min_title_x,
                    "sidebar-toolbar-anchor",
                    toolbar_right_reserve,
                    trailing_pad,
                    width_spring,
                )),
            )
        } else {
            (
                self.toolbar.build(toolbar_pl, trailing_pad, width_spring),
                None,
            )
        };
        // Omit `.hold_landing_width()`: `main-pane`'s full-width child stays at `local.x == 0`,
        // so landing holds compute a `0` offset while snapping the entire chat feed and composer
        // on frame 0 instead of gliding in lockstep with the sidebar and right inspector.
        let main_pane = col()
            .key("main-pane")
            .role("main")
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .h_full()
            .clip_soft(0.0)
            .motion(width_spring)
            .child(self.main.grow(1.0).min_h(0.0));

        // Keep `main-row` unconditionally so `main-pane`'s tree depth never shifts when switching
        // between a docked inspector (Windows/Canvas/trailing CSD) and a titlebar-hosted one.
        // Always pass `width_spring` (which is already `Spring::NONE` at rest, during drags, and
        // on window resizes) so sidebar and titlebar-hosted inspector toggles never snap width in
        // a single frame.
        let mut below = row()
            .key("main-row")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .motion(width_spring)
            .child(main_pane);
        if !inspector_in_titlebar && let Some(insp) = inspector_el.take() {
            below = below.child(insp);
        }

        let main_column = col()
            .key("main-column")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .fill(k.c.bg_base)
            .motion(width_spring)
            .child(main_toolbar_el)
            .child(below);

        // `split` always spans the full viewport; omit `width_spring` so OS window resizes never lag.
        // Hoisting `inspector_el` into `split` (when `inspector_in_titlebar`) lets its tab bar
        // sit right inside the top titlebar row without colliding with trailing OS buttons.
        let mut split = row().key("split").w_full().h_full();
        if let Some(sb) = sidebar_el {
            split = split.child(sb);
        }
        split = split.child(main_column);
        if let Some(insp) = inspector_el {
            split = split.child(insp);
        }

        // With a vibrant sidebar the window is transparent: leave the root unpainted so the
        // material shows, and let the main column and panes paint their own opaque fills.
        let root_fill = if vibrancy.is_some() {
            Color::TRANSPARENT
        } else {
            k.c.bg_base
        };
        let mut root = el()
            .key("shell")
            .w_full()
            .h_full()
            .fill(root_fill)
            .child(split);
        if let Some(toolbar) = shell_toolbar_el {
            root = root.child(toolbar);
        }
        if let Some(toggle) = floating_toggle {
            root = root.child(toggle);
        }
        root
    }
}

fn build_floating_toggle(
    k: &Kit,
    sb: &SplitPaneSpec,
    x: f32,
    unread: bool,
    shortcut: Option<&str>,
    dot_fade: Anim,
    nav: Vec<El>,
) -> El {
    let open = sb.state.is_open();
    let access = sb.access;
    let label = if open { "Hide sidebar" } else { "Show sidebar" };
    let mut button = IconButton::new(&SIDEBAR)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Large)
        .label(label)
        .help(label);
    if let Some(sc) = shortcut {
        button = button.shortcut(sc.to_string());
    }
    let mut toggle_el = button
        .on_press(move |s: &mut AppState| {
            access(s).toggle();
        })
        .build(k)
        .expanded(open)
        .key("sidebar-toggle");

    if unread {
        let dot = el()
            .key("sidebar-toggle-unread")
            .size(7.0, 7.0)
            .radius(3.5)
            .fill(k.c.bg_accent);
        toggle_el = toggle_el.child(
            dot.absolute(TOGGLE_SIDE - 5.0, -2.0)
                .opacity(if open { 0.0 } else { 1.0 })
                .opacity_motion(dot_fade),
        );
    }

    let y = (TOOLBAR_HEIGHT - TOGGLE_SIDE) / 2.0;
    row()
        .key("sidebar-toolbar-cluster")
        .role("toolbar")
        .label("Sidebar and navigation")
        .gap(CLUSTER_GAP)
        .center_y()
        .absolute(x, y)
        .transition(Transition::none())
        .child(toggle_el)
        .children(nav)
}

#[allow(clippy::too_many_arguments)]
fn build_pane_slot(
    key: &'static str,
    pane: SplitPaneSpec,
    leading: bool,
    motion: MotionTokens,
    width_spring: Spring,
    interactive_spring: Spring,
    fade_anim: Anim,
    vibrancy: Option<f32>,
    k: &Kit,
) -> El {
    let s = pane.state;
    let open = s.is_open();
    let shown_w = if pane.dragging {
        pane.rubber_band_width.unwrap_or_else(|| s.shown_width())
    } else {
        s.shown_width()
    };
    let content_w = if pane.dragging {
        pane.rubber_band_width
            .map(|rb| rb.max(s.min_width()))
            .unwrap_or_else(|| s.width())
    } else {
        s.width()
    };
    let sign = if leading { 1.0 } else { -1.0 };

    let slot_corners = if motion.reduced || open || pane.dragging {
        [0.0; 4]
    } else if leading {
        [0.0, 14.0, 14.0, 0.0]
    } else {
        [14.0, 0.0, 0.0, 14.0]
    };

    if !open && !pane.dragging && pane.settled_closed {
        let mut slot = el()
            .key(key)
            .role("region")
            .label(if leading { "Sidebar" } else { "Inspector" })
            .w(0.0)
            .h_full()
            .corners(slot_corners)
            .motion(width_spring)
            .clip_soft(0.0)
            .a11y_hidden()
            .inert();
        if !leading {
            slot = slot.transition(Transition::none());
        } else {
            slot = slot.fill(k.c.bg_deep);
            if let Some(alpha) = vibrancy {
                slot = slot.system_material(rune::SystemMaterial::Sidebar).child(
                    el().key("sidebar-vibrancy-tint")
                        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .motion(width_spring)
                        .fill(k.c.bg_deep.alpha(alpha))
                        .a11y_hidden(),
                );
            }
            slot = slot.child(
                el().key("sidebar-toolbar-anchor")
                    .pin(Some(0.0), Some(0.0), Some(0.0), None)
                    .h(TOOLBAR_HEIGHT)
                    .motion(width_spring)
                    .a11y_hidden()
                    .inert(),
            );
        }
        return slot;
    }

    let mut content_col = col()
        .key("pane-content")
        .w(content_w)
        .h_full()
        .pl(pane.padding[0])
        .pr(pane.padding[1])
        .transition(motion.pane_content_enter_transition(leading, width_spring));

    if leading {
        let titlebar = row()
            .key("sidebar-titlebar")
            .w_full()
            .h(TOOLBAR_HEIGHT)
            .center_y()
            .window_drag()
            .child(el().key("sidebar-titlebar-fill").grow(1.0).a11y_hidden());
        // The leading sidebar slides out under the slot's clip at full opacity instead of fading
        // to zero; `inert()` keeps collapsed content out of focus and pointer hit-testing.
        content_col = content_col
            .pin(None, Some(0.0), Some(0.0), Some(0.0))
            .motion(width_spring)
            .child(titlebar);
        if !open && !pane.dragging {
            content_col = content_col.inert();
        }
    } else {
        // Keep trailing inspector/Canvas content solid during physical morph/slide collapse and
        // expand (only crossfading under Reduce Motion).
        content_col = content_col
            .opacity(if !motion.reduced || open { 1.0 } else { 0.0 })
            .opacity_motion(fade_anim)
            .fill(k.c.bg_base)
            .pin(Some(0.0), Some(0.0), None, Some(0.0))
            .motion(width_spring);
        if !open && !pane.dragging {
            content_col = content_col.inert();
        }
    }

    let mut body = content_col.child(
        col()
            .key("pane-body")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(pane.content.w_full().h_full()),
    );
    let divider = if leading {
        el().key("sidebar-divider")
            .pin(None, Some(0.0), Some(0.0), Some(0.0))
            .w(1.0)
            .fill(k.c.border_muted)
            .a11y_hidden()
    } else {
        el().key("inspector-divider")
            .pin(Some(0.0), Some(0.0), None, Some(0.0))
            .w(1.0)
            .fill(k.c.border_muted)
            .a11y_hidden()
    };
    body = body.child(divider);

    let mut slot = el()
        .key(key)
        .role("region")
        .label(if leading { "Sidebar" } else { "Inspector" })
        .w(shown_w)
        .h_full()
        .corners(slot_corners)
        .motion(width_spring)
        .clip_soft(0.0);
    if !leading {
        slot = slot.transition(Transition::none());
    }

    if leading {
        // Keep the sidebar fill, native vibrancy material, and tint on the slot rather than on
        // the sliding content column: the slot always sits at x = 0 with opacity 1.0 and matches
        // the exact visible width on every animation frame.
        slot = slot.fill(k.c.bg_deep);
        if let Some(alpha) = vibrancy {
            slot = slot.system_material(rune::SystemMaterial::Sidebar).child(
                el().key("sidebar-vibrancy-tint")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .motion(width_spring)
                    .fill(k.c.bg_deep.alpha(alpha))
                    .a11y_hidden(),
            );
        }
        slot = slot.child(
            el().key("sidebar-toolbar-anchor")
                .pin(Some(0.0), Some(0.0), Some(0.0), None)
                .h(TOOLBAR_HEIGHT)
                .motion(width_spring)
                .a11y_hidden()
                .inert(),
        );
    }

    slot = slot.child(body);

    if !open && !pane.dragging {
        slot = slot.a11y_hidden();
    }

    if open {
        let instant = Transition::none();
        if leading {
            slot = slot
                .child(
                    el().key("pane-open-main")
                        .size(0.0, 0.0)
                        .a11y_hidden()
                        .transition(instant)
                        .focus_return("main-column"),
                )
                .child(
                    el().key("pane-open")
                        .size(0.0, 0.0)
                        .a11y_hidden()
                        .transition(instant)
                        .focus_return("sidebar-toggle"),
                );
        } else {
            slot = slot
                .child(
                    el().key("pane-open")
                        .size(0.0, 0.0)
                        .a11y_hidden()
                        .transition(instant)
                        .focus_return("sidebar-toggle"),
                )
                .child(
                    el().key("pane-open-main")
                        .size(0.0, 0.0)
                        .a11y_hidden()
                        .transition(instant)
                        .focus_return("main-pane"),
                );
        }
    }

    if open || pane.dragging {
        let access = pane.access;
        let drag_start = pane.drag_start;
        let velocity_access = pane.velocity_access;
        let rubber_band_access = pane.rubber_band_access;
        let anim_deadline_access = pane.anim_deadline_access;
        let allow_flick_collapse = pane.allow_flick_collapse;
        let mut grip = el()
            .key(if leading {
                "sidebar-grip"
            } else {
                "inspector-grip"
            })
            .role("separator")
            .label(if leading {
                "Resize sidebar"
            } else {
                "Resize inspector"
            })
            .range_value(
                f64::from(s.width()),
                f64::from(s.min_width()),
                f64::from(s.max_width()),
            )
            .range_step(f64::from(GRIP_STEP))
            .w(GRIP_WIDTH)
            .cursor(Cursor::ResizeColumn)
            .fill(Color::TRANSPARENT)
            .opacity(0.02)
            .transition(Transition::none())
            .focusable(false)
            .on_drag(move |app: &mut AppState, d, tx: &mut Tx| match d.phase {
                Phase::Down => {
                    let w = (access)(app).width();
                    *(drag_start)(app) = Some(w);
                    if let Some(rb) = rubber_band_access {
                        *(rb)(app) = None;
                    }
                    if let Some(vel) = velocity_access {
                        let tracker = (vel)(app);
                        tracker.reset();
                        tracker.push(d.x, d.y, tx.clock());
                    }
                }
                Phase::Move => {
                    tx.instant();
                    if let Some(vel) = velocity_access {
                        (vel)(app).push(d.x, d.y, tx.clock());
                    }
                    if let Some(start) = *(drag_start)(app) {
                        let raw = start + sign * d.dx;
                        let (min, max) = {
                            let p = (access)(app);
                            (p.min_width(), p.max_width())
                        };
                        if let Some(rb) = rubber_band_access {
                            if raw < min || raw > max {
                                let clamped_visual =
                                    rubber_band_clamp(raw, min, max, RUBBER_BAND_DIMENSION)
                                        .max(0.0);
                                let p = (access)(app);
                                p.set_open(true);
                                p.set_width(raw.clamp(min, max));
                                *(rb)(app) = Some(clamped_visual);
                            } else {
                                *(rb)(app) = None;
                                (access)(app).drag_to(raw);
                            }
                        } else {
                            (access)(app).drag_to(raw);
                        }
                    }
                }
                Phase::Up => {
                    let start = (drag_start)(app).take();
                    let prev_rb = rubber_band_access.and_then(|rb| (rb)(app).take());
                    let signed_vel = velocity_access
                        .map(|vel| {
                            let tracker = (vel)(app);
                            let (vx, _) = tracker.velocity_at(Some(tx.clock()));
                            tracker.reset();
                            vx * sign
                        })
                        .unwrap_or(0.0);

                    if d.cancelled() {
                        if let Some(start) = start {
                            let p = (access)(app);
                            p.set_open(true);
                            p.set_width(start);
                        }
                        return;
                    }

                    let motion = app.motion_tokens();
                    let (min, rest_width, is_open_now) = {
                        let p = (access)(app);
                        (p.min_width(), p.width(), p.is_open())
                    };
                    let shown = prev_rb.unwrap_or(rest_width);

                    let should_collapse = allow_flick_collapse
                        && is_open_now
                        && ((prev_rb.is_some_and(|rb| rb < min)
                            && !snap_binary(shown, signed_vel, 0.0, min, DEFAULT_FLICK_VELOCITY))
                            || (shown <= min + 48.0 && signed_vel <= -DEFAULT_FLICK_VELOCITY));

                    if should_collapse {
                        (access)(app).set_open(false);
                        let pane_spring = motion.pane_spring_for_width(shown.max(min));
                        let settle = motion.pane_settle_secs(shown.max(min));
                        if let Some(dl) = anim_deadline_access
                            && settle > 0.0
                        {
                            (dl)(app)
                                .set(Some(PaneAnimDeadline::after(app.app_elapsed_secs, settle)));
                            if app.app_elapsed_secs > 0.0 {
                                tx.wake_at(app.app_elapsed_secs + settle);
                            }
                        }
                        tx.motion_curve(release_anim(pane_spring, signed_vel, shown, 0.0));
                    } else if let Some(rb) = prev_rb
                        && (rb - rest_width).abs() > 0.5
                    {
                        let rebound = if motion.reduced {
                            Spring::NONE
                        } else {
                            interactive_spring
                        };
                        tx.motion_curve(release_anim(rebound, signed_vel, rb, rest_width));
                    }
                }
            })
            .on_double_press(move |app: &mut AppState| {
                (access)(app).reset_width();
            })
            .on_step(move |app: &mut AppState, steps, _| {
                let p = (access)(app);
                p.set_width(p.width() + steps as f32 * GRIP_STEP);
            });

        grip = if leading {
            grip.pin(None, Some(0.0), Some(0.0), Some(0.0))
        } else {
            grip.pin(Some(0.0), Some(0.0), None, Some(0.0))
        };
        slot = slot.child(grip);
    }

    slot
}

#[cfg(test)]
mod tests {
    use rune::{Cx, Env, Runtime};

    use crate::state::AppState;
    use crate::theme;

    fn shell_test_root(state: &AppState, cx: &mut Cx<AppState>) -> rune::El {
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
        crate::views::shell::view(state, cx, &kit, &tokens)
    }

    #[test]
    fn full_bleed_split_sidebar_open_collapse_animation_and_collapsed_alignment() {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.shell_ui.viewport_width = 1280.0;
        s.desktop_settings.reduce_motion = false;
        // This pins the title against the sidebar edge under macOS chrome. Linux and Windows
        // put the in-window menu strip between the two, so keep it out of this layout.
        s.desktop_settings.show_menu_bar = false;

        let mut rt = Runtime::new(s, shell_test_root, (1280.0, 820.0), Env::new(true, 1.0));
        let mut mac_insets = rune::ChromeInsets::default();
        mac_insets.leading = 76.0;
        mac_insets.height = 48.0;
        rt.set_titlebar_inset(76.0);
        rt.set_chrome_insets(mac_insets);
        rt.frame(0.0);

        let (sidebar_rect, _) = rt.presented("sidebar-pane").expect("sidebar open");
        let (main_rect, _) = rt.presented("main-column").expect("main column mounted");
        let (toggle_rect, _) = rt
            .presented("sidebar-toggle")
            .expect("sidebar toggle mounted");
        let (back_rect, _) = rt.presented("topbar-back").expect("back btn mounted");

        assert_eq!(sidebar_rect[0], 0.0);
        assert_eq!(sidebar_rect[1], 0.0);
        assert!((main_rect[0] - sidebar_rect[2]).abs() < 0.5);
        assert_eq!(main_rect[1], 0.0);
        assert!((main_rect[0] + main_rect[2] - 1280.0).abs() < 0.5);
        assert!((main_rect[3] - 820.0).abs() < 0.5);
        let band = crate::theme::layout::SHELL_TOOLBAR_HEIGHT;
        let toggle_y = (band - super::TOGGLE_SIDE) / 2.0;
        assert!((toggle_rect[1] - toggle_y).abs() < 0.5);
        let toggle_center_y = toggle_rect[1] + toggle_rect[3] * 0.5;
        let back_center_y = back_rect[1] + back_rect[3] * 0.5;
        assert!(
            (toggle_center_y - band / 2.0).abs() < 0.5 && (back_center_y - band / 2.0).abs() < 0.5,
            "sidebar toggle ({toggle_center_y}) and nav ({back_center_y}) must both center in the toolbar band"
        );
        // Back and forward sit in the sidebar's title bar, right after the toggle.
        assert!(
            back_rect[0] >= toggle_rect[0] + toggle_rect[2]
                && back_rect[0] + back_rect[2] <= sidebar_rect[2],
            "back must sit beside the toggle inside the open sidebar: toggle={toggle_rect:?}, back={back_rect:?}"
        );
        let open_toggle_x = toggle_rect[0];
        let open_back_x = back_rect[0];
        let (fwd_rect, _) = rt.presented("topbar-forward").expect("fwd btn mounted");
        let min_title_x = fwd_rect[0] + fwd_rect[2] + super::TOGGLE_CONTENT_GAP;

        let assert_title_locked = |rt: &Runtime<AppState>, phase: &str| {
            let (sb, _) = rt.presented("sidebar-pane").expect("sidebar-pane");
            let (title, _) = rt.presented("topbar-title").expect("topbar-title");
            let expected_x = (sb[2] + super::TOOLBAR_EDGE_PAD).max(min_title_x);
            assert!(
                (title[0] - expected_x).abs() < 1.0,
                "{phase}: topbar-title must track sidebar edge 1:1 until cluster stop: sb_w={} title_x={} expected={expected_x}",
                sb[2],
                title[0]
            );
        };
        assert_title_locked(&rt, "open-rest");

        // Collapse: the toggle/nav cluster stays put while the sidebar slides away, and the chat
        // title tracks the sidebar edge 1:1 until reaching the toggle/nav cluster.
        rt.update(|s, _| s.sidebar.set_open(false));
        rt.frame(0.0);
        let mut saw_tracking_collapse = false;
        let mut saw_clamped_collapse = false;
        for _ in 0..45 {
            rt.frame(1.0 / 60.0);
            let (mid_toggle, _) = rt.presented("sidebar-toggle").unwrap();
            let (mid_back, _) = rt.presented("topbar-back").unwrap();
            let (sb, _) = rt.presented("sidebar-pane").unwrap();
            assert!(
                (mid_toggle[1] - toggle_y).abs() < 0.5
                    && (mid_toggle[0] - open_toggle_x).abs() < 0.5
                    && (mid_back[0] - open_back_x).abs() < 0.5,
                "toggle and nav must not move mid-collapse: toggle={mid_toggle:?}, back={mid_back:?}"
            );
            assert_title_locked(&rt, "mid-collapse");
            if sb[2] > min_title_x - super::TOOLBAR_EDGE_PAD + 4.0 && sb[2] < 236.0 {
                saw_tracking_collapse = true;
            }
            if sb[2] < min_title_x - super::TOOLBAR_EDGE_PAD - 4.0 && sb[2] > 1.0 {
                saw_clamped_collapse = true;
            }
        }
        assert!(
            saw_tracking_collapse && saw_clamped_collapse,
            "expected both 1:1 sidebar-tracking frames and cluster-clamped frames during collapse"
        );
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        assert_title_locked(&rt, "collapsed-rest");

        let (collapsed_main, _) = rt.presented("main-column").unwrap();
        let (collapsed_toggle, _) = rt.presented("sidebar-toggle").unwrap();
        let (collapsed_fwd, _) = rt.presented("topbar-forward").unwrap();
        let (collapsed_title, _) = rt.presented("topbar-title").unwrap();
        assert!(
            collapsed_main[0].abs() < 0.5
                && collapsed_main[1].abs() < 0.5
                && (collapsed_main[2] - 1280.0).abs() < 0.5
                && (collapsed_main[3] - 820.0).abs() < 0.5,
            "collapsed main column must go full-bleed edge-to-edge: {collapsed_main:?}"
        );
        assert!(
            collapsed_toggle[0] >= 88.0 && (collapsed_toggle[1] - toggle_y).abs() < 0.5,
            "collapsed toggle must sit past 76pt leading chrome, centered vertically: {collapsed_toggle:?}"
        );
        assert!(
            collapsed_title[0] >= collapsed_fwd[0] + collapsed_fwd[2] + 6.0,
            "toolbar title must clear the toggle/nav cluster when collapsed: fwd={collapsed_fwd:?}, title={collapsed_title:?}"
        );

        // Expand back open: title waits beside the cluster until the sidebar catches up, then
        // rides the sidebar divider rightward at the exact same rate.
        rt.update(|s, _| s.sidebar.set_open(true));
        let mut saw_clamped_expand = false;
        let mut saw_tracking_expand = false;
        for _ in 0..45 {
            rt.frame(1.0 / 60.0);
            let (sb, _) = rt.presented("sidebar-pane").unwrap();
            assert_title_locked(&rt, "mid-expand");
            if sb[2] > 1.0 && sb[2] < min_title_x - super::TOOLBAR_EDGE_PAD - 4.0 {
                saw_clamped_expand = true;
            }
            if sb[2] > min_title_x - super::TOOLBAR_EDGE_PAD + 4.0 && sb[2] < 236.0 {
                saw_tracking_expand = true;
            }
        }
        assert!(
            saw_clamped_expand && saw_tracking_expand,
            "expected both cluster-waiting frames and 1:1 sidebar-riding frames during expand"
        );
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        assert_title_locked(&rt, "reopened-rest");
    }

    #[test]
    fn vibrant_sidebar_stays_visible_and_aligned_throughout_collapse_and_expand() {
        use rune::{El, col, el};

        fn vibrant_root(state: &AppState, cx: &mut Cx<AppState>) -> El {
            let (kit, _) = theme::build_kit_with_accent(
                true,
                false,
                false,
                state.desktop_settings.accent_palette,
            );
            cx.web_focus();
            super::FullBleedSplit::new(el().key("main-body").w_full().h_full())
                .sidebar(
                    &state.sidebar,
                    false,
                    |s: &mut AppState| &mut s.sidebar,
                    |s: &mut AppState| &mut s.shell_ui.sidebar_resize_start_width,
                    col().key("sb-items").w_full().h_full().child(
                        rune_kit::Button::new("New chat")
                            .on_press(|_: &mut AppState| {})
                            .build(&kit)
                            .key("sb-item-btn"),
                    ),
                )
                .sidebar_vibrancy(Some(crate::theme::layout::SIDEBAR_TINT_ALPHA_DARK))
                .spring(crate::motion::PANE)
                .build(&kit)
        }

        let mut s = AppState::default();
        s.sidebar.set_width(240.0);
        s.sidebar.set_open(true);

        let mut rt = Runtime::new(s, vibrant_root, (1280.0, 820.0), Env::new(true, 1.0));
        rt.frame(0.0);

        let assert_frame_coherent = |rt: &Runtime<AppState>, phase: &str| {
            let (slot, slot_op) = rt.presented("sidebar-pane").expect("sidebar-pane");
            let (tint, tint_op) = rt
                .presented("sidebar-vibrancy-tint")
                .expect("sidebar-vibrancy-tint");
            let (content, content_op) = rt.presented("pane-content").expect("pane-content");
            let (main, _) = rt.presented("main-column").expect("main-column");

            assert!(
                slot[0].abs() < 0.5 && (slot_op - 1.0).abs() < 1e-3,
                "{phase}: slot must stay at x=0 and full opacity: rect={slot:?}, op={slot_op}"
            );
            assert!(
                (main[0] - slot[2]).abs() < 0.5,
                "{phase}: main column must track slot width: slot={slot:?}, main={main:?}"
            );
            assert!(
                tint[0].abs() < 0.5
                    && (tint[2] - slot[2]).abs() < 0.5
                    && (tint_op - 1.0).abs() < 1e-3,
                "{phase}: vibrancy tint must cover slot at full opacity: slot={slot:?}, tint={tint:?}, op={tint_op}"
            );
            assert!(
                (content_op - 1.0).abs() < 1e-3
                    && ((content[0] + content[2]) - slot[2]).abs() < 0.5,
                "{phase}: sliding content must stay at full opacity pinned to slot edge: slot={slot:?}, content={content:?}, op={content_op}"
            );
        };

        assert_frame_coherent(&rt, "open-rest");

        // Collapse and inspect mid-animation frames.
        rt.update(|s, _| s.sidebar.set_open(false));
        let mut saw_mid_collapse = false;
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
            let (slot, _) = rt.presented("sidebar-pane").unwrap();
            if slot[2] > 20.0 && slot[2] < 220.0 {
                saw_mid_collapse = true;
                assert_frame_coherent(&rt, "mid-collapse");
            }
        }
        assert!(saw_mid_collapse, "expected mid-collapse frames");
        for _ in 0..90 {
            rt.frame(1.0 / 60.0);
        }
        let (collapsed_slot, _) = rt.presented("sidebar-pane").unwrap();
        assert!(
            collapsed_slot[2] < 0.5,
            "sidebar slot should reach 0 width when collapsed: {collapsed_slot:?}"
        );

        // Expand and inspect mid-animation frames.
        rt.update(|s, _| s.sidebar.set_open(true));
        let mut saw_mid_expand = false;
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
            let (slot, _) = rt.presented("sidebar-pane").unwrap();
            if slot[2] > 20.0 && slot[2] < 220.0 {
                saw_mid_expand = true;
                assert_frame_coherent(&rt, "mid-expand");
            }
        }
        assert!(saw_mid_expand, "expected mid-expand frames");
        for _ in 0..90 {
            rt.frame(1.0 / 60.0);
        }
        assert_frame_coherent(&rt, "reopened-rest");
    }

    #[test]
    fn full_bleed_split_preserves_linux_and_windows_leading_trailing_chrome() {
        let mut linux_s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        linux_s.onboarding.completed = true;
        linux_s.shell_ui.viewport_width = 1280.0;
        linux_s.sidebar.set_open(false);
        let mut linux_rt = Runtime::new(
            linux_s,
            shell_test_root,
            (1280.0, 820.0),
            Env::new(true, 1.0),
        );
        linux_rt.set_titlebar_inset(0.0);
        linux_rt.set_chrome_insets(rune::ChromeInsets::default());
        linux_rt.frame(0.0);

        let (linux_toggle, _) = linux_rt.presented("sidebar-toggle").unwrap();
        assert!(
            (linux_toggle[0] - 12.0).abs() < 0.5,
            "Linux collapsed toggle starts 12pt from edge: {linux_toggle:?}"
        );

        let mut win_s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        win_s.onboarding.completed = true;
        win_s.shell_ui.viewport_width = 1280.0;
        let mut win_rt = Runtime::new(win_s, shell_test_root, (1280.0, 820.0), Env::new(true, 1.0));
        let mut win_insets = rune::ChromeInsets::default();
        win_insets.trailing = 138.0;
        win_insets.height = 48.0;
        win_rt.set_titlebar_inset(0.0);
        win_rt.set_chrome_insets(win_insets);
        win_rt.frame(0.0);

        let (reserve_rect, _) = win_rt
            .presented("topbar-caption-reserve")
            .expect("Windows caption reserve must mount");
        assert!(
            (reserve_rect[0] - (1280.0 - 138.0)).abs() < 0.5
                && (reserve_rect[0] + reserve_rect[2] - 1280.0).abs() < 0.5,
            "Windows caption reserve must sit flush on the trailing edge: {reserve_rect:?}"
        );
        let (insp_toggle, _) = win_rt
            .presented("topbar-inspector-toggle")
            .expect("Windows inspector toggle must mount");
        assert!(
            (reserve_rect[0] - (insp_toggle[0] + insp_toggle[2]) - 8.0).abs() < 0.5,
            "Windows inspector toggle should sit 8pt clear of caption buttons: toggle={insp_toggle:?} reserve={reserve_rect:?}"
        );
    }

    fn click_key(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
        a[0] < b[0] + b[2] - 0.5
            && a[0] + a[2] > b[0] + 0.5
            && a[1] < b[1] + b[3] - 0.5
            && a[1] + a[3] > b[1] + 0.5
    }

    #[test]
    fn right_side_tabs_and_canvas_clear_platform_window_controls() {
        use crate::actions::{Action, NavAction, ShellAction};
        use crate::state::{DesktopPlatformOverride, FilePreviewState, ThreadRecord};
        use crate::views::shell::side_tabs;

        let band = super::TOOLBAR_HEIGHT;
        let width = 1280.0_f32;

        let make_side_tabs_rt =
            |platform: DesktopPlatformOverride, leading: f32, trailing: f32, pane_w: f32| {
                let mut s = AppState {
                    scene_mode: true,
                    menu_platform_override: Some(platform),
                    ..Default::default()
                };
                s.onboarding.completed = true;
                s.shell_ui.viewport_width = width;
                s.desktop_settings.show_menu_bar = false;
                s.desktop_settings.reduce_motion = true;
                s.context_sidebar.set_width(pane_w);
                s.threads.push(ThreadRecord {
                    id: "t-1".into(),
                    title: "A very long conversation title that must truncate before the inspector"
                        .into(),
                    ..Default::default()
                });
                s.dispatch(Action::Navigate(NavAction::OpenThread("t-1".into())));
                side_tabs::open_files_tab(&mut s);
                side_tabs::open_context_tab(&mut s);

                let mut rt = Runtime::new(s, shell_test_root, (width, 800.0), Env::new(true, 1.0));
                let mut insets = rune::ChromeInsets::default();
                insets.leading = leading;
                insets.trailing = trailing;
                insets.height = band;
                rt.set_titlebar_inset(leading);
                rt.set_chrome_insets(insets);
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                rt
            };

        // Windows (default + min width) & Linux GNOME CSD (trailing close button):
        // the tab bar and `+` dock below the 40pt titlebar band with full pane width.
        for (platform, trailing, pane_w) in [
            (DesktopPlatformOverride::Windows, 138.0, 340.0),
            (
                DesktopPlatformOverride::Windows,
                138.0,
                theme::layout::CONTEXT_SIDEBAR_MIN_WIDTH,
            ),
            (DesktopPlatformOverride::Linux, 41.0, 340.0),
        ] {
            let mut rt = make_side_tabs_rt(platform, 0.0, trailing, pane_w);
            let (insp_pane, _) = rt.presented("inspector-pane").expect("inspector-pane");
            let (tab_bar, _) = rt.presented("side-tabs-bar").expect("side-tabs-bar");
            let (add_btn, _) = rt.presented("side-tabs-add").expect("side-tabs-add");
            let (toggle, _) = rt
                .presented("topbar-inspector-toggle")
                .expect("topbar-inspector-toggle");
            let caption_rect = [width - trailing, 0.0, trailing, band];

            assert!(
                tab_bar[1] >= band - 0.5,
                "{platform:?} (trailing={trailing}, w={pane_w}): side-tabs-bar must sit below titlebar band {band}, got {tab_bar:?}"
            );
            assert!(
                (tab_bar[2] - insp_pane[2]).abs() < 0.5,
                "{platform:?}: docked side-tabs-bar should span full pane width: bar={tab_bar:?} pane={insp_pane:?}"
            );
            assert!(
                !rects_overlap(add_btn, caption_rect) && !rects_overlap(add_btn, toggle),
                "{platform:?}: `+` button {add_btn:?} must not intersect caption {caption_rect:?} or toggle {toggle:?}"
            );
            assert!(
                toggle[0] + toggle[2] <= caption_rect[0] - 7.5,
                "{platform:?}: inspector toggle {toggle:?} must clear caption {caption_rect:?}"
            );
            for tab_key in ["side-tab:files", "side-tab:context"] {
                let (tab_rect, _) = rt.presented(tab_key).expect(tab_key);
                assert!(
                    tab_rect[1] >= band - 0.5 && !rects_overlap(tab_rect, caption_rect),
                    "{platform:?}: {tab_key} {tab_rect:?} must stay below caption band"
                );
            }
            click_key(&mut rt, "side-tabs-add");
            assert!(
                rt.state.shell_ui.side_tab_add_open,
                "{platform:?}: clicking `+` must open the side-tab menu"
            );
        }

        // macOS (leading traffic lights, trailing = 0) & Windows fullscreen (trailing = 0):
        // the tab bar shares the titlebar row, and `+` leaves a clean gap before the pinned toggle.
        for (platform, leading) in [
            (DesktopPlatformOverride::MacOs, 76.0),
            (DesktopPlatformOverride::Windows, 0.0),
        ] {
            let mut rt = make_side_tabs_rt(platform, leading, 0.0, 340.0);
            let (insp_pane, _) = rt.presented("inspector-pane").expect("inspector-pane");
            let (tab_bar, _) = rt.presented("side-tabs-bar").expect("side-tabs-bar");
            let (add_btn, _) = rt.presented("side-tabs-add").expect("side-tabs-add");
            let (toggle, _) = rt
                .presented("topbar-inspector-toggle")
                .expect("topbar-inspector-toggle");
            let (title, _) = rt.presented("topbar-title").expect("topbar-title");
            let (sb_toggle, _) = rt.presented("sidebar-toggle").expect("sidebar-toggle");

            assert!(
                sb_toggle[0] >= leading + super::TOOLBAR_EDGE_PAD - 0.5,
                "{platform:?}: sidebar toggle {sb_toggle:?} must clear leading inset {leading}"
            );
            assert!(
                tab_bar[1].abs() < 0.5,
                "{platform:?}: side-tabs-bar should share titlebar when trailing=0, got {tab_bar:?}"
            );
            assert!(
                add_btn[0] + add_btn[2] <= toggle[0] - (super::TRAILING_ACTION_GAP - 0.5),
                "{platform:?}: `+` {add_btn:?} must leave a clean gap before pinned toggle {toggle:?}"
            );
            assert!(
                title[0] + title[2] <= insp_pane[0] + 0.5,
                "{platform:?}: title {title:?} must stop before inspector {insp_pane:?}"
            );
            click_key(&mut rt, "side-tabs-add");
            assert!(
                rt.state.shell_ui.side_tab_add_open,
                "{platform:?}: clicks must pass through the anchored toolbar to `+`"
            );
            click_key(&mut rt, "side-tabs-add");
            click_key(&mut rt, "topbar-inspector-toggle");
            assert!(
                !rt.state.context_sidebar.is_open(),
                "{platform:?}: pinned inspector toggle must remain clickable over the tab bar"
            );
        }

        // Inline Canvas brings its own maximize/close header buttons, so it always docks below
        // the titlebar band on both macOS and Windows.
        for (leading, trailing) in [(76.0, 0.0), (0.0, 138.0)] {
            let mut s = AppState {
                scene_mode: true,
                ..Default::default()
            };
            s.onboarding.completed = true;
            s.shell_ui.viewport_width = width;
            s.desktop_settings.reduce_motion = true;
            s.feature_flags.insert("canvas".into(), true);
            s.dispatch(Action::Shell(ShellAction::OpenFilePreview(Box::new(
                FilePreviewState {
                    workspace_id: "ws-1".into(),
                    path: "/tmp/ws-1/notes.md".into(),
                    title: "notes.md".into(),
                    content: Some("# Notes\n\nBody".into()),
                    is_markdown: true,
                    ..Default::default()
                },
            ))));
            let mut rt = Runtime::new(s, shell_test_root, (width, 800.0), Env::new(true, 1.0));
            let mut insets = rune::ChromeInsets::default();
            insets.leading = leading;
            insets.trailing = trailing;
            insets.height = band;
            rt.set_titlebar_inset(leading);
            rt.set_chrome_insets(insets);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);

            let (canvas_close, _) = rt.presented("canvas-close-btn").expect("canvas-close-btn");
            let (toggle, _) = rt
                .presented("topbar-inspector-toggle")
                .expect("topbar-inspector-toggle");
            assert!(
                canvas_close[1] >= band - 0.5 && !rects_overlap(canvas_close, toggle),
                "canvas close {canvas_close:?} must sit below titlebar {band} and clear toggle {toggle:?} (leading={leading}, trailing={trailing})"
            );
        }
    }
}
