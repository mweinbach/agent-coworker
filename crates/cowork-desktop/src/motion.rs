//! Physics-based motion tokens, settling math, and direct-manipulation velocity helpers.
//!
//! Unifies two complementary motion design systems on top of Rune's analytical spring engine:
//!
//! - **Material 3 Expressive (`MotionStyle::Expressive`, default)**: splits geometry (**Spatial**)
//!   from appearance (**Effects**). Spatial springs carry calibrated underdamped bounce for lively,
//!   tactile controls, overlays, and gesture releases; Effects springs are strictly critically
//!   damped (`bounce = 0.0`, `zeta = 1.0`) so opacity and premultiplied OKLab color transitions
//!   follow a monotonic C² physics S-curve with zero overshoot or contrast flicker.
//! - **Apple Fluid Interfaces (`MotionStyle::Standard`)**: calm, critically damped spatial
//!   settling for desktop chrome with subtle tactile cushioning on micro-controls, plus WWDC18
//!   exponential momentum projection, distance-scaled durations, rubber-band boundary clamping,
//!   and initial-velocity handoff on drag release.
//!
//! For unit mass (`m = 1`), Material 3 `(stiffness k, damping_ratio zeta)` maps cleanly to
//! Apple/Rune `Spring::new(duration, bounce)`:
//!
//! ```text
//! omega = sqrt(k)     duration = 2*pi / omega     bounce = 1 - zeta   (0 < zeta <= 1)
//! ```

use rune::growth::{StreamEdge, edge as growth_edge};
use rune::{
    Anim, AnimExt, Edge, Effect, GrowthSpec, MotionIntent, Reveal, Spring, SpringPair, Transition,
    Vec2, Velocity,
};
use serde::{Deserialize, Serialize};

/// User-selectable desktop motion scheme persisted with [`crate::state::DesktopSettings`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MotionStyle {
    /// Material 3 Expressive: lively spatial springs with calibrated bounce on interactive
    /// controls, overlays, and gestures; strictly zero-overshoot Effects S-curves.
    #[default]
    Expressive,
    /// Apple Fluid / Calm Desktop: critically damped spatial settling with minimal bounce on
    /// micro-controls and identical zero-overshoot Effects S-curves.
    Standard,
}

impl MotionStyle {
    /// All motion styles in Settings display order.
    pub const ALL: [MotionStyle; 2] = [MotionStyle::Expressive, MotionStyle::Standard];

    /// Stable kebab-case identifier used for persistence and CLI/test overrides.
    pub const fn id(self) -> &'static str {
        match self {
            MotionStyle::Expressive => "expressive",
            MotionStyle::Standard => "standard",
        }
    }

    /// Human-facing label shown in Settings.
    pub const fn label(self) -> &'static str {
        match self {
            MotionStyle::Expressive => "Expressive",
            MotionStyle::Standard => "Standard",
        }
    }

    /// Short description shown in Settings.
    pub const fn description(self) -> &'static str {
        match self {
            MotionStyle::Expressive => {
                "Lively Material 3 Expressive spatial bounce with smooth non-overshooting color and fade curves."
            }
            MotionStyle::Standard => {
                "Calm Apple-style critically damped settling with minimal bounce."
            }
        }
    }

    /// Parses a motion style identifier or alias (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "expressive" | "m3" | "material" | "bouncy" => Some(Self::Expressive),
            "standard" | "calm" | "apple" | "smooth" => Some(Self::Standard),
            _ => None,
        }
    }

    /// Compact index `[0..2)` for theme/kit thread-local caches.
    pub const fn cache_index(self) -> usize {
        match self {
            MotionStyle::Expressive => 0,
            MotionStyle::Standard => 1,
        }
    }
}

/// Geometry springs governing position, size, scale, rotation, and direct-manipulation settle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpatialTokens {
    /// Small controls and micro-geometry: switches, segmented indicator, chevrons, micro-scale.
    pub fast: Spring,
    /// Standard surfaces: popovers, command palette, floating pills, adaptive drawers, reorder.
    pub default: Spring,
    /// Large surfaces: onboarding cards, wide modals, deliberate layout transitions.
    pub slow: Spring,
    /// Docked `FullBleedSplit` base pane width spring (scaled by width via
    /// [`MotionTokens::pane_spring_for_width`]). Critically damped so docked split borders never
    /// clip negative widths or shift markdown columns back-and-forth.
    pub pane: Spring,
    /// Tight tracking spring for direct manipulation, press feedback, and rubber-band rebound.
    pub interactive: Spring,
}

/// Appearance springs governing opacity, OKLab color crossfades, washes, focus rings, and scrims.
///
/// Every token in this family is strictly critically damped (`bounce == 0.0`, `zeta == 1.0`) across
/// all motion styles, guaranteeing a monotonic C² S-curve from rest with zero overshoot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectsTokens {
    /// Micro state feedback: hover/press washes, focus highlights, grip indicator dot fades.
    pub fast: Spring,
    /// Standard fades: scrims, overlay opacity, streaming reveal edge.
    pub default: Spring,
    /// Runtime Light/Dark and Accent palette OKLab surface settle (~220 ms physical settle).
    /// Collapses to `Spring::NONE` under Reduce Motion.
    pub theme_blend: Spring,
    /// Deliberate backdrop and ambient surface washes.
    pub slow: Spring,
}

/// Complete resolved motion token set for the active `(MotionStyle, effective_reduce_motion)` pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionTokens {
    pub style: MotionStyle,
    pub reduced: bool,
    pub spatial: SpatialTokens,
    pub effects: EffectsTokens,
}

/// Material 3 Expressive preset (default): desktop-calibrated spatial bounce + zero-overshoot
/// critically damped Effects S-curves.
pub const EXPRESSIVE: MotionTokens = MotionTokens {
    style: MotionStyle::Expressive,
    reduced: false,
    spatial: SpatialTokens {
        // M3 FastSpatial tuned for desktop controls: k ~ 800, zeta = 0.78 (duration 0.22s, bounce
        // 0.22, ~2% peak overshoot) — lively without flinging thumbs, chevrons, or dots past bounds.
        fast: Spring::new(0.22, 0.22),
        // M3 DefaultSpatial: k ~ 380, zeta = 0.80 (duration 0.32s, bounce 0.20).
        default: Spring::new(0.32, 0.20),
        // M3 SlowSpatial: k ~ 200, zeta = 0.80 (duration 0.44s, bounce 0.20).
        slow: Spring::new(0.44, 0.20),
        // Docked split-pane width settle: critically damped S-curve so borders stay flush.
        pane: Spring::new(0.32, 0.0),
        // Tight tracking and rubber-band rebound with subtle elasticity.
        interactive: Spring::new(0.14, 0.12),
    },
    effects: EffectsTokens {
        // M3 FastEffects: k ~ 3800, zeta = 1.0 -> settles in ~150 ms.
        fast: Spring::new(0.10, 0.0),
        // M3 DefaultEffects: k ~ 1600, zeta = 1.0 -> settles in ~235 ms.
        default: Spring::new(0.16, 0.0),
        // Runtime Light/Dark & Accent OKLab blend -> settles in ~220 ms.
        theme_blend: Spring::new(0.15, 0.0),
        // M3 SlowEffects: k ~ 800, zeta = 1.0 -> settles in ~330 ms.
        slow: Spring::new(0.22, 0.0),
    },
};

/// Apple Fluid / Calm Desktop preset: critically damped spatial settling with minimal bounce.
pub const STANDARD: MotionTokens = MotionTokens {
    style: MotionStyle::Standard,
    reduced: false,
    spatial: SpatialTokens {
        fast: Spring::new(0.18, 0.06),
        default: Spring::new(0.26, 0.0),
        slow: Spring::new(0.35, 0.0),
        pane: Spring::new(0.30, 0.0),
        interactive: Spring::new(0.14, 0.0),
    },
    effects: EXPRESSIVE.effects,
};

/// Reduced Motion preset (when either OS Reduce Motion or Desktop Settings Reduce Motion is active):
/// eliminates spatial travel, scale, rotation bounce, and theme fade; preserves crisp minimal fades.
pub const REDUCED: MotionTokens = MotionTokens {
    style: MotionStyle::Standard,
    reduced: true,
    spatial: SpatialTokens {
        fast: Spring::NONE,
        default: Spring::NONE,
        slow: Spring::NONE,
        pane: Spring::NONE,
        interactive: Spring::NONE,
    },
    effects: EffectsTokens {
        fast: Spring::new(0.08, 0.0),
        default: Spring::new(0.10, 0.0),
        theme_blend: Spring::NONE,
        slow: Spring::new(0.12, 0.0),
    },
};

/// Reference sidebar width (points) used when scaling split-pane duration by travel distance.
pub const PANE_REF_WIDTH: f32 = 268.0;

/// Relative position epsilon used to derive physical settling times (`0.002 ≈ 0.5pt` on 268pt).
pub const DEFAULT_SETTLE_EPS: f32 = 0.002;

/// One-frame (60 Hz) safety margin added after analytical settling before unmounting hidden pane trees.
pub const UNMOUNT_MARGIN_SECS: f64 = 0.016;

/// Apple `UIScrollView.DecelerationRate.normal` (per millisecond retention factor).
pub const DECEL_NORMAL: f32 = 0.998;

/// Apple `UIScrollView.DecelerationRate.fast` — well suited to desktop drawers and split-pane flicks.
pub const DECEL_FAST: f32 = 0.990;

/// Apple WWDC18 standard rubber-band resistance constant (`c = 0.55`).
pub const RUBBER_BAND_COEFF: f32 = 0.55;

/// Default horizontal pointer velocity threshold (pt/s) for intentional flick-to-collapse gestures.
pub const DEFAULT_FLICK_VELOCITY: f32 = 480.0;

/// Backward-compatible alias for the docked split-pane width spring.
pub const PANE: Spring = EXPRESSIVE.spatial.pane;

/// Backward-compatible alias for calm chrome transitions.
pub const CHROME: Spring = STANDARD.spatial.default;

/// Backward-compatible alias for expressive interactive transitions.
pub const LIVELY: Spring = EXPRESSIVE.spatial.default;

impl MotionTokens {
    /// Resolves the active motion token set from user style preference and effective Reduce Motion.
    pub const fn resolve(style: MotionStyle, reduce_motion: bool) -> Self {
        if reduce_motion {
            MotionTokens { style, ..REDUCED }
        } else {
            match style {
                MotionStyle::Expressive => EXPRESSIVE,
                MotionStyle::Standard => STANDARD,
            }
        }
    }

    /// Asymmetric enter/exit spring pair for floating overlays, palettes, popovers, and pills.
    ///
    /// Enter carries the active spatial feel; exit runs ~22% quicker with `bounce = 0.0` so
    /// dismissing UI leaves cleanly without bouncing.
    pub const fn overlay_pair(self) -> SpringPair {
        if self.reduced {
            SpringPair::new(self.effects.fast, self.effects.fast)
        } else {
            let enter = self.spatial.default;
            let exit_dur = enter.duration * 0.78;
            let exit = Spring::new(if exit_dur < 0.12 { 0.12 } else { exit_dur }, 0.0);
            SpringPair::new(enter, exit)
        }
    }

    /// Crisp enter/exit spring pair for anchored popovers, dropdown menus, and floating pills.
    ///
    /// Enter stays taut and responsive (`0.18s` Expressive with gentle damping, `0.16s` critically
    /// damped Standard); exit runs on `effects.fast` (`0.10s`, `bounce = 0.0`) so dismissing a
    /// popover gives a real smooth tuck-and-fade that clears before underlying hover feels ghostly.
    pub const fn popover_pair(self) -> SpringPair {
        if self.reduced {
            SpringPair::new(self.effects.fast, self.effects.fast)
        } else {
            let enter = match self.style {
                MotionStyle::Expressive => Spring::new(0.18, 0.12),
                MotionStyle::Standard => Spring::new(0.16, 0.0),
            };
            SpringPair::new(enter, self.effects.fast)
        }
    }

    /// Crisp enter/exit spring pair for centered modal cards, command palette, and dialogs.
    ///
    /// Enter settles quickly without a bouncy slap; exit is strictly critically damped and short
    /// (`0.11s`) so closing feels responsive with no opaque hang.
    pub const fn overlay_card_pair(self) -> SpringPair {
        if self.reduced {
            SpringPair::new(self.effects.fast, self.effects.fast)
        } else {
            let enter = match self.style {
                MotionStyle::Expressive => Spring::new(0.20, 0.10),
                MotionStyle::Standard => Spring::new(0.18, 0.0),
            };
            SpringPair::new(enter, Spring::new(0.11, 0.0))
        }
    }

    /// Non-overshooting enter/exit spring pair for backdrop scrims and pure opacity transitions.
    pub const fn scrim_pair(self) -> SpringPair {
        SpringPair::new(self.effects.default, self.effects.fast)
    }

    /// Default kit hover `(enter, exit)` curves: instant pointer arrival for zero perceived latency,
    /// critically damped S-curve departure on pointer leave (instant under Reduce Motion).
    pub fn hover_motion(self) -> (Anim, Anim) {
        if self.reduced {
            (Anim::INSTANT, Anim::INSTANT)
        } else {
            (Anim::INSTANT, self.effects.fast.into())
        }
    }

    /// Default kit press `(down, up)` curves: snappy tactile down response and critically damped
    /// release settle (instant under Reduce Motion).
    pub fn press_motion(self) -> (Anim, Anim) {
        if self.reduced {
            (Anim::INSTANT, Anim::INSTANT)
        } else {
            (Spring::new(0.06, 0.0).into(), self.effects.fast.into())
        }
    }

    /// `MotionIntent` marker for elements whose active spatial spring intentionally overshoots.
    pub const fn overshoot_intent(self) -> MotionIntent {
        if !self.reduced && matches!(self.style, MotionStyle::Expressive) {
            MotionIntent::OVERSHOOT
        } else {
            MotionIntent::NONE
        }
    }

    /// Critically damped height-fold spring for [`rune::El::fold_glide`] collapsible sections and
    /// folders (`Spring::NONE` under Reduce Motion).
    pub const fn fold_spring(self) -> Spring {
        if self.reduced {
            Spring::NONE
        } else {
            Spring::new(self.spatial.fast.duration, 0.0)
        }
    }

    /// Growth-stack specification for physical height-folding collapsible containers (`Chats`,
    /// `Projects`, project folders, explorer directories): clips cleanly with a soft 14 pt bottom
    /// edge and zero opacity fade.
    pub fn fold_growth_spec(self) -> GrowthSpec {
        if self.reduced {
            GrowthSpec {
                spring: Spring::NONE,
                edge: growth_edge::NO_MASK,
            }
        } else {
            GrowthSpec {
                spring: self.fold_spring(),
                edge: StreamEdge {
                    word_fade: 0.0,
                    clip: true,
                    mask_max: 14.0,
                    floor: 0.0,
                    ..growth_edge::FEATHER
                },
            }
        }
    }

    /// Anchored modal/palette card transition: crisp Spotlight-style fade + gentle scale
    /// (`0.96 -> 1.0`, top-weighted anchor and subtle `-8pt` drop) on open and fast critically
    /// damped tuck-and-fade on close; pure opacity crossfade under Reduce Motion.
    pub fn overlay_card_transition(self) -> Transition {
        if self.reduced {
            Transition::opacity().springs(self.overlay_card_pair())
        } else {
            let enter = Effect {
                opacity: 0.0,
                scale: 0.96,
                anchor: Vec2::new(0.5, 0.35),
                offset: Vec2::new(0.0, -8.0),
                ..Effect::IDENTITY
            };
            let exit = Effect {
                opacity: 0.0,
                scale: 0.96,
                anchor: Vec2::new(0.5, 0.35),
                offset: Vec2::new(0.0, -6.0),
                ..Effect::IDENTITY
            };
            Transition {
                insertion: enter,
                removal: exit,
                pop_layout: true,
                springs: self.overlay_card_pair(),
            }
        }
    }

    /// Centered full-window dialog layer transition (for `rune_kit::Dialog` layer wrappers):
    /// subtle fade + center-anchored scale (`0.96 -> 1.0`) and crisp critically damped exit;
    /// pure opacity crossfade under Reduce Motion.
    pub fn dialog_layer_transition(self) -> Transition {
        if self.reduced {
            Transition::opacity().springs(self.overlay_card_pair())
        } else {
            let enter = Effect {
                opacity: 0.0,
                scale: 0.96,
                anchor: Vec2::new(0.5, 0.5),
                offset: Vec2::new(0.0, -6.0),
                ..Effect::IDENTITY
            };
            let exit = Effect {
                opacity: 0.0,
                scale: 0.96,
                anchor: Vec2::new(0.5, 0.5),
                offset: Vec2::new(0.0, -4.0),
                ..Effect::IDENTITY
            };
            Transition {
                insertion: enter,
                removal: exit,
                pop_layout: true,
                springs: self.overlay_card_pair(),
            }
        }
    }

    /// Builds a `rune_kit::Dialog` and upgrades its scrim and layer container (when open) with
    /// Cowork's zero-overshoot scrim fade and crisp modal card open/close transitions.
    pub fn build_dialog(
        self,
        dialog: rune_kit::Dialog,
        k: &rune_kit::Kit,
        overlays: &mut Vec<rune::El>,
    ) {
        let before = overlays.len();
        dialog.build(k, overlays);
        let added = overlays.len() - before;
        if added >= 2 {
            let scrim_el = std::mem::replace(&mut overlays[before], rune::el());
            overlays[before] = scrim_el.transition(self.scrim_transition());
            let layer_el = std::mem::replace(&mut overlays[before + 1], rune::el());
            overlays[before + 1] = layer_el
                .transition(self.dialog_layer_transition())
                .motion_intent(self.overshoot_intent());
        } else if added == 1 {
            let layer_el = std::mem::replace(&mut overlays[before], rune::el());
            overlays[before] = layer_el
                .transition(self.dialog_layer_transition())
                .motion_intent(self.overshoot_intent());
        }
    }

    /// Collapsible body transition for children directly inside a `.fold_glide()` growth row:
    /// mounts immediately at full opacity so the row's feathered fold clip reveals it, and stays
    /// opaque while leaving layout flow on close so the shrinking clip wipes over real content
    /// instead of collapsing an empty gap. Instant under Reduce Motion.
    pub fn fold_body_transition(self) -> Transition {
        if self.reduced {
            Transition::none()
        } else {
            Transition::identity()
                .springs(SpringPair::new(Spring::NONE, self.fold_spring()))
                .fade_last(0.01)
        }
    }

    /// Adaptive edge drawer transition: flush full-height edge slide at full opacity on a
    /// critically damped spring, holding opacity until the final sliver of exit travel so
    /// leaving drawers never turn translucent over underlying content (opacity-only under Reduce
    /// Motion). Omit `Reveal` here because combining `Reveal` with `offset_fraction` masks out
    /// the leading half of the sliding drawer while it travels.
    pub fn drawer_transition(self, edge: Edge) -> Transition {
        if self.reduced {
            Transition::opacity().springs(self.overlay_card_pair())
        } else {
            let eff = Effect {
                opacity: 1.0,
                scale: 1.0,
                offset_fraction: edge.direction(),
                ..Effect::IDENTITY
            };
            let enter = Spring::new((self.spatial.pane.duration * 0.85).max(0.18), 0.0);
            let exit = Spring::new(0.18, 0.0);
            Transition {
                insertion: eff,
                removal: eff,
                pop_layout: true,
                springs: SpringPair::new(enter, exit),
            }
            .fade_last(0.01)
        }
    }

    /// Docked split-pane content entrance transition when reopening a sidebar or inspector from
    /// its settled-closed (unmounted) state.
    ///
    /// For the leading sidebar, tracks the expanding drawer edge flush (`-(1 - p) * W`,
    /// physically mirroring close) at full opacity and full scale (`1.0`) so the header, divider,
    /// and bottom edge never shrink vertically away from the window chrome. For the trailing
    /// inspector/Canvas, the slot itself glides left from the window edge while `pane-content` is
    /// pinned at `x = 0` under `.clip_soft(0.0)`. Using a non-identity solid entrance
    /// (`opacity: 0.999 -> 1.0`, zero offset/scale/clip) marks `pane-content` as
    /// `Presence::Entering` so newly mounted children ride it at full opacity (`rides_parent`)
    /// instead of playing Rune's default `0 -> 1` opacity fade, keeping the divider, header, and
    /// cards locked 1:1 with the moving edge on both open and close. Collapses to a crisp opacity
    /// fade under Reduce Motion.
    pub fn pane_content_enter_transition(self, leading: bool, pane_spring: Spring) -> Transition {
        if self.reduced || pane_spring == Spring::NONE {
            let enter =
                Transition::opacity().springs(SpringPair::new(self.effects.fast, Spring::NONE));
            return Transition::asymmetric(enter, Transition::none());
        }
        let enter_effect = if leading {
            // Track the expanding leading drawer edge flush (`-(1 - p) * W`, physically mirroring
            // close) at full opacity and full height (`scale: 1.0`).
            Effect {
                opacity: 1.0,
                scale: 1.0,
                offset_fraction: Edge::Leading.direction(),
                ..Effect::IDENTITY
            }
        } else {
            // Trailing slot already glides left from the window edge with `pane-content` pinned at
            // `x = 0` under `.clip_soft(0.0)`. Keep `opacity: 0.999` (non-identity) so `pane-content`
            // mounts as `Presence::Entering` and descendants ride it solidly without fading in.
            Effect {
                opacity: 0.999,
                ..Effect::IDENTITY
            }
        };
        Transition {
            insertion: enter_effect,
            removal: Effect::IDENTITY,
            pop_layout: true,
            springs: SpringPair::new(pane_spring, Spring::NONE),
        }
    }

    /// Collapsible section / folder / panel grow transition: solid full-opacity soft vertical
    /// wipe (`Edge::Top`) anchored flush at the seam (`offset: ZERO`) with zero horizontal pinch
    /// (`scale: 1.0`) and analytical in-flow collapse (`.hold_layout()`) on critically damped
    /// springs so content never overlaps its header. Opacity-only under Reduce Motion.
    pub fn section_grow_transition(self) -> Transition {
        if self.reduced {
            Transition::opacity().springs(SpringPair::new(self.effects.fast, self.effects.fast))
        } else {
            let eff = Effect {
                opacity: 1.0,
                scale: 1.0,
                reveal: Some(Reveal {
                    edge: Edge::Top,
                    feather: 14.0,
                }),
                ..Effect::IDENTITY
            };
            Transition {
                insertion: eff,
                removal: eff,
                pop_layout: false,
                springs: SpringPair::new(self.fold_spring(), self.effects.fast),
            }
        }
    }

    /// Collapsible horizontal/vertical bar or tab-strip reveal from `edge`: solid full-opacity
    /// soft edge wipe anchored flush (`offset: ZERO`) with zero pinch (`scale: 1.0`) and
    /// analytical in-flow collapse (`.hold_layout()`) on critically damped springs so adjacent
    /// chrome is never overlapped. Opacity-only under Reduce Motion.
    pub fn bar_reveal_transition(self, edge: Edge) -> Transition {
        if self.reduced {
            Transition::opacity().springs(SpringPair::new(self.effects.fast, self.effects.fast))
        } else {
            let eff = Effect {
                opacity: 1.0,
                scale: 1.0,
                reveal: Some(Reveal {
                    edge,
                    feather: 10.0,
                }),
                ..Effect::IDENTITY
            };
            Transition {
                insertion: eff,
                removal: eff,
                pop_layout: false,
                springs: SpringPair::new(self.fold_spring(), self.effects.fast),
            }
        }
    }

    /// Floating pill / toast affordance transition (solid physical pop-morph `0.86 -> 1.0` + lift
    /// with crisp popover open/close pacing; opacity-only under Reduce Motion).
    pub fn floating_pill_transition(self) -> Transition {
        if self.reduced {
            Transition::opacity().springs(self.popover_pair())
        } else {
            let enter = Effect {
                opacity: 1.0,
                scale: 0.86,
                small_scale: true,
                anchor: Vec2::new(0.5, 1.0),
                offset: Vec2::new(0.0, 6.0),
                ..Effect::IDENTITY
            };
            let exit = Effect {
                opacity: 0.0,
                scale: 0.88,
                small_scale: true,
                anchor: Vec2::new(0.5, 1.0),
                offset: Vec2::new(0.0, 4.0),
                ..Effect::IDENTITY
            };
            Transition {
                insertion: enter,
                removal: exit,
                pop_layout: true,
                springs: self.popover_pair(),
            }
        }
    }

    /// Backdrop scrim transition: strictly zero-overshoot opacity fade.
    pub fn scrim_transition(self) -> Transition {
        Transition::opacity().springs(self.scrim_pair())
    }

    /// Inline banner, notice, and callout entrance/exit: solid top-down reveal anchored flush at
    /// the seam (`offset: ZERO`) with zero horizontal pinch (`scale: 1.0`) and in-flow collapse
    /// on critically damped springs so banners never bleed into toolbars or headers above
    /// (opacity-only under Reduce Motion).
    pub fn banner_transition(self) -> Transition {
        if self.reduced {
            Transition::opacity().springs(SpringPair::new(self.effects.fast, self.effects.fast))
        } else {
            let eff = Effect {
                opacity: 1.0,
                scale: 1.0,
                reveal: Some(Reveal {
                    edge: Edge::Top,
                    feather: 12.0,
                }),
                ..Effect::IDENTITY
            };
            Transition {
                insertion: eff,
                removal: eff,
                pop_layout: false,
                springs: SpringPair::new(self.fold_spring(), self.effects.fast),
            }
        }
    }

    /// Expanding disclosure / collapsible body transition: solid full-opacity top-down curtain
    /// wipe anchored flush at the seam (`offset: ZERO`) with zero horizontal pinch (`scale: 1.0`)
    /// and analytical in-flow collapse (`.hold_layout()`), driven by critically damped springs so
    /// inline prose and bordered cards never squeeze inward, wobble, or overlap their header
    /// (opacity-only under Reduce Motion).
    pub fn disclosure_body_transition(self) -> Transition {
        if self.reduced {
            Transition::opacity().springs(SpringPair::new(self.effects.fast, self.effects.fast))
        } else {
            let eff = Effect {
                opacity: 1.0,
                scale: 1.0,
                reveal: Some(Reveal {
                    edge: Edge::Top,
                    feather: 12.0,
                }),
                ..Effect::IDENTITY
            };
            Transition {
                insertion: eff,
                removal: eff,
                pop_layout: false,
                springs: SpringPair::new(self.fold_spring(), Spring::new(0.14, 0.0)),
            }
        }
    }

    fn popover_transition_for_origin(self, origin: Vec2, offset: Vec2) -> Transition {
        if self.reduced {
            Transition::opacity().springs(self.popover_pair())
        } else {
            let enter = Effect {
                opacity: 1.0,
                scale: 0.94,
                anchor: origin,
                offset,
                ..Effect::IDENTITY
            };
            let exit = Effect {
                opacity: 0.0,
                scale: 0.95,
                anchor: origin,
                offset,
                ..Effect::IDENTITY
            };
            Transition {
                insertion: enter,
                removal: exit,
                pop_layout: true,
                springs: self.popover_pair(),
            }
        }
    }

    /// Anchored dropdown / menu card transition: crisp top-anchored bloom (`scale: 0.94 -> 1.0`,
    /// `-4pt` glide, solid `1.0` opacity, no `small_scale` distortion) with fast critically damped
    /// tuck-and-fade on close (opacity-only under Reduce Motion).
    pub fn popover_menu_transition(self) -> Transition {
        self.popover_transition_for_origin(Vec2::new(0.18, 0.0), Vec2::new(0.0, -4.0))
    }

    /// Trailing submenu card transition (blooms out from its parent menu row's right edge at
    /// `scale: 0.94 -> 1.0` with fast critically damped tuck-and-fade on close; opacity-only
    /// under Reduce Motion).
    pub fn popover_submenu_transition(self) -> Transition {
        self.popover_transition_for_origin(Vec2::new(0.0, 0.16), Vec2::new(-4.0, 0.0))
    }

    /// Direction-aware origin-anchored popover bloom transition: scales gently (`0.94 -> 1.0`)
    /// at full opacity from the contact edge center on open without `small_scale` distortion or
    /// sideways swoop, and closes with a crisp fast critically damped fade + tuck back toward the
    /// anchor edge (`effects.fast`, `0.10s`). Opacity-only under Reduce Motion.
    pub fn anchored_popover_transition(self, opens_upward: bool) -> Transition {
        let (anchor_y, offset_y) = if opens_upward {
            (1.0, 4.0)
        } else {
            (0.0, -4.0)
        };
        self.popover_transition_for_origin(Vec2::new(0.5, anchor_y), Vec2::new(0.0, offset_y))
    }

    /// Mounts a custom anchored popover (`El::anchored_fit`) with a calm, solid contact-edge
    /// bloom (`0.94 -> 1.0`, zero sideways swoop on top/bottom popovers) and a crisp fast
    /// critically damped fade-and-tuck close, without stamping `El::instant_changes()` on the
    /// container so interactive controls inside (sliders, checkmarks, toggles) keep their spring
    /// physics.
    pub fn anchored_popover(
        self,
        content: rune::El,
        anchor_key: &str,
        placement: rune_kit::Placement,
        gap: f32,
    ) -> rune::El {
        use rune::{Align, Side};
        use rune_kit::Placement;
        let (side, align) = match placement {
            Placement::Top => (Side::Top, Align::Center),
            Placement::TopStart => (Side::Top, Align::Start),
            Placement::TopEnd => (Side::Top, Align::End),
            Placement::Bottom => (Side::Bottom, Align::Center),
            Placement::BottomStart => (Side::Bottom, Align::Start),
            Placement::BottomEnd => (Side::Bottom, Align::End),
            Placement::Left => (Side::Left, Align::Center),
            Placement::LeftStart => (Side::Left, Align::Start),
            Placement::LeftEnd => (Side::Left, Align::End),
            Placement::Right => (Side::Right, Align::Center),
            Placement::RightStart => (Side::Right, Align::Start),
            Placement::RightEnd => (Side::Right, Align::End),
        };
        let along = match align {
            Align::Start => 0.16,
            Align::Center => 0.5,
            Align::End => 0.84,
        };
        let (origin, enter_off) = match side {
            Side::Top => (Vec2::new(0.5, 1.0), Vec2::new(0.0, 4.0)),
            Side::Bottom => (Vec2::new(0.5, 0.0), Vec2::new(0.0, -4.0)),
            Side::Left => (Vec2::new(1.0, along), Vec2::new(4.0, 0.0)),
            Side::Right => (Vec2::new(0.0, along), Vec2::new(-4.0, 0.0)),
        };
        content
            .anchored_fit(anchor_key, side, align, gap)
            .transition(self.popover_transition_for_origin(origin, enter_off))
            .motion_intent(self.overshoot_intent())
    }

    /// Applies Cowork's origin-anchored physics transition onto the most recently pushed overlay
    /// (after `popover::anchored`, `Popover::build`, `PopupList::build`, `Menu::build`, or
    /// `Select::build`), upgrading `rune_kit`'s default instant-cut popover insertion into a solid
    /// trigger-origin bloom morph.
    pub fn polish_pushed_popover(self, overlays: &mut [rune::El], opens_upward: bool) {
        if let Some(last) = overlays.last_mut() {
            let el = std::mem::replace(last, rune::el());
            *last = el
                .transition(self.anchored_popover_transition(opens_upward))
                .motion_intent(self.overshoot_intent());
        }
    }

    /// Polishes any overlay newly pushed into `overlays` since `prev_len` (no-op when a conditional
    /// builder such as `Select::build`, `Menu::build`, or `Popover::build` is currently closed).
    pub fn polish_pushed_popover_since(
        self,
        overlays: &mut [rune::El],
        prev_len: usize,
        opens_upward: bool,
    ) {
        if overlays.len() > prev_len {
            self.polish_pushed_popover(overlays, opens_upward);
        }
    }

    /// Builds a `rune_kit::Select` and upgrades its anchored menu (when open) from `rune_kit`'s
    /// instant-cut default to Cowork's origin-anchored physics transition.
    pub fn build_select(
        self,
        select: rune_kit::Select,
        k: &rune_kit::Kit,
        overlays: &mut Vec<rune::El>,
    ) -> rune::El {
        let before = overlays.len();
        let trigger = select.build(k, overlays);
        self.polish_pushed_popover_since(overlays, before, false);
        trigger
    }

    /// Inline card entrance/exit transition (approvals, ask prompts, feedback panels): solid
    /// top-down reveal anchored flush (`offset: ZERO`) with zero horizontal pinch (`scale: 1.0`)
    /// on critically damped springs so cards never drift into adjacent rows or the composer
    /// (opacity-only under Reduce Motion).
    pub fn inline_card_transition(self) -> Transition {
        if self.reduced {
            Transition::opacity().springs(SpringPair::new(self.effects.fast, self.effects.fast))
        } else {
            let eff = Effect {
                opacity: 1.0,
                scale: 1.0,
                reveal: Some(Reveal {
                    edge: Edge::Top,
                    feather: 14.0,
                }),
                ..Effect::IDENTITY
            };
            Transition {
                insertion: eff,
                removal: eff,
                pop_layout: false,
                springs: SpringPair::new(self.fold_spring(), self.effects.fast),
            }
        }
    }

    /// Subtle tactile press scale factor (`0.975` Expressive, `0.985` Standard, `1.0` Reduced).
    pub const fn press_scale_factor(self) -> f32 {
        if self.reduced {
            1.0
        } else {
            match self.style {
                MotionStyle::Expressive => 0.975,
                MotionStyle::Standard => 0.985,
            }
        }
    }

    /// Applies tactile press scale + interactive spring scale motion to a clickable card, chip,
    /// or pill element (no-op under Reduce Motion).
    pub fn apply_tactile_press(self, el: rune::El) -> rune::El {
        if self.reduced {
            el
        } else {
            el.press_scale(self.press_scale_factor())
                .scale_motion(self.spatial.interactive)
        }
    }

    /// Critically damped spring for stepped slider thumbs and active tracks so snapping to an
    /// endpoint never overshoots past the track rail or surrounding popover bounds.
    pub const fn slider_spring(self) -> Spring {
        if self.reduced {
            Spring::NONE
        } else {
            Spring::new(self.spatial.fast.duration, 0.0)
        }
    }

    /// Distance-adapted split-pane spring for a sidebar or inspector of `width` points.
    pub fn pane_spring_for_width(self, width: f32) -> Spring {
        if self.reduced {
            Spring::NONE
        } else {
            scale_spring_by_distance(self.spatial.pane, width, PANE_REF_WIDTH)
        }
    }

    /// Exact time window (seconds) to keep a closing split-pane mounted until its spring settles,
    /// replacing hardcoded period guesses (`Spring::duration` != settling time).
    pub fn pane_settle_secs(self, width: f32) -> f64 {
        if self.reduced {
            0.0
        } else {
            settling_secs(self.pane_spring_for_width(width), DEFAULT_SETTLE_EPS)
                + UNMOUNT_MARGIN_SECS
        }
    }

    /// Standardized Rune timeline `GrowthSpec` for chat transcripts and virtualized lists.
    pub fn growth_spec(self) -> GrowthSpec {
        if self.reduced {
            GrowthSpec {
                spring: Spring::NONE,
                edge: growth_edge::NO_MASK,
            }
        } else {
            GrowthSpec {
                spring: Spring::new(self.spatial.pane.duration, 0.0),
                edge: StreamEdge {
                    word_fade: self.streaming_reveal_secs(),
                    ..growth_edge::FEATHER
                },
            }
        }
    }

    /// Streaming markdown word-reveal duration in seconds (`0.0` under Reduce Motion).
    pub const fn streaming_reveal_secs(self) -> f32 {
        if self.reduced { 0.0 } else { 0.14 }
    }
}

/// Constructs a Rune [`Spring`] from Material 3 Expressive `(stiffness, damping_ratio)` parameters
/// (unit mass `m = 1`).
pub fn spring_from_m3(stiffness: f32, damping_ratio: f32) -> Spring {
    let k = stiffness.max(1.0);
    let zeta = damping_ratio.max(0.05);
    Spring::from_omega_zeta(k.sqrt(), zeta)
}

/// Analytical physical settling duration (seconds) for `spring` to remain within `epsilon` of a
/// unit step target (`0 -> 1`). Returns `0.0` for `Spring::NONE`.
pub fn settling_secs(spring: Spring, epsilon: f32) -> f64 {
    if spring == Spring::NONE {
        return 0.0;
    }
    spring.settling_duration(epsilon.max(1e-5)).max(0.0) as f64
}

/// Scales a spring's perceptual duration by `sqrt(distance / ref_distance)` clamped to
/// `[0.72, 1.32]`, keeping opening acceleration bounded across narrow and wide panes.
pub fn scale_spring_by_distance(base: Spring, distance: f32, ref_distance: f32) -> Spring {
    if base == Spring::NONE {
        return Spring::NONE;
    }
    let ratio = (distance.abs().max(1.0) / ref_distance.max(1.0))
        .sqrt()
        .clamp(0.72, 1.32);
    Spring::new((base.duration * ratio).max(0.05), base.bounce)
}

/// Converts a physical pointer release velocity (pt/s) across `from -> target` into a normalized
/// Rune [`Anim`] with initial velocity handoff (`Velocity::Uniform`).
pub fn release_anim(spring: Spring, vel_pts_per_sec: f32, from: f32, target: f32) -> Anim {
    if spring == Spring::NONE {
        return Anim::INSTANT;
    }
    let span = target - from;
    if span.abs() < 1.0 || !vel_pts_per_sec.is_finite() {
        return spring.into();
    }
    let normalized = (vel_pts_per_sec / span).clamp(-4.5, 4.5);
    spring.velocity(Velocity::Uniform(normalized))
}

/// Projects where an inertial drag at `pos` moving at `vel_pts_per_sec` coasts to rest under
/// Apple's WWDC18 exponential deceleration rate (`DECEL_NORMAL` or `DECEL_FAST`).
pub fn project_destination(pos: f32, vel_pts_per_sec: f32, decel_rate: f32) -> f32 {
    if !vel_pts_per_sec.is_finite() || decel_rate <= 0.0 || decel_rate >= 1.0 {
        return pos;
    }
    let decay_per_sec = -1000.0 * decel_rate.ln();
    if decay_per_sec <= f32::EPSILON {
        return pos;
    }
    pos + vel_pts_per_sec / decay_per_sec
}

/// Decides whether a binary surface (split pane, drawer, sheet) spanning `closed..open` should
/// snap open (`true`) or closed (`false`) given release position and pointer velocity.
///
/// Honors explicit flicks exceeding `flick_threshold` (pt/s) toward either end; otherwise snaps
/// toward whichever endpoint is closer to the momentum-projected destination.
pub fn snap_binary(
    pos: f32,
    vel_pts_per_sec: f32,
    closed: f32,
    open: f32,
    flick_threshold: f32,
) -> bool {
    let dir = (open - closed).signum();
    if dir == 0.0 {
        return true;
    }
    let signed_vel = vel_pts_per_sec * dir;
    if signed_vel <= -flick_threshold.abs() {
        return false;
    }
    if signed_vel >= flick_threshold.abs() {
        return true;
    }
    let projected = project_destination(pos, vel_pts_per_sec, DECEL_FAST);
    (projected - open).abs() <= (projected - closed).abs()
}

/// Apple WWDC18 sub-linear rubber-band resistance for an overshoot distance beyond a bound.
///
/// Always strictly bounded below `dimension`, preserving sign and matching slope `0.55` at zero.
pub fn rubber_band(overshoot: f32, dimension: f32) -> f32 {
    if dimension <= 0.0 || overshoot == 0.0 {
        return 0.0;
    }
    let mag = overshoot.abs();
    let damped = (RUBBER_BAND_COEFF * mag * dimension) / (dimension + RUBBER_BAND_COEFF * mag);
    damped.copysign(overshoot)
}

/// Clamps `val` to `[min, max]` with smooth Apple rubber-band resistance outside the bounds.
pub fn rubber_band_clamp(val: f32, min: f32, max: f32, dimension: f32) -> f32 {
    let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
    if val < lo {
        lo + rubber_band(val - lo, dimension)
    } else if val > hi {
        hi + rubber_band(val - hi, dimension)
    } else {
        val
    }
}

/// Zero-allocation sliding-window pointer velocity tracker (8-sample ring buffer, 100 ms window,
/// 40 ms pause reset) for direct-manipulation drags such as split-pane and composer resizers.
#[derive(Clone, Debug, Default)]
pub struct VelocityTracker {
    samples: [(f32, f32, f64); 8],
    len: usize,
    head: usize,
}

impl VelocityTracker {
    /// Sliding window kept for velocity estimation (seconds).
    const WINDOW_SECS: f64 = 0.100;
    /// Pause threshold (seconds) after which an older motion impulse is cleared so stopping the
    /// pointer before releasing produces zero velocity.
    const PAUSE_RESET_SECS: f64 = 0.045;
    /// Safety clamp on reported velocity (pt/s).
    const MAX_VELOCITY: f32 = 4000.0;

    pub const fn new() -> Self {
        Self {
            samples: [(0.0, 0.0, 0.0); 8],
            len: 0,
            head: 0,
        }
    }

    /// Clears all recorded samples (call on drag start / cancel).
    pub fn reset(&mut self) {
        self.len = 0;
        self.head = 0;
    }

    /// Records a pointer sample `(x, y)` at monotonic timestamp `now_secs`.
    pub fn push(&mut self, x: f32, y: f32, now_secs: f64) {
        if !x.is_finite() || !y.is_finite() || !now_secs.is_finite() {
            return;
        }
        if self.len > 0 {
            let last_idx = (self.head + self.samples.len() - 1) % self.samples.len();
            let last_t = self.samples[last_idx].2;
            if now_secs < last_t || (now_secs - last_t) > Self::PAUSE_RESET_SECS {
                self.reset();
            } else if (now_secs - last_t) < 1e-4 {
                // Same-timestamp duplicate: overwrite latest position in place.
                self.samples[last_idx] = (x, y, now_secs);
                return;
            }
        }
        self.samples[self.head] = (x, y, now_secs);
        self.head = (self.head + 1) % self.samples.len();
        if self.len < self.samples.len() {
            self.len += 1;
        }
    }

    /// Returns the estimated release velocity `(vx, vy)` in points per second.
    ///
    /// Pass the current timestamp `now_secs` when available so a pointer held still before release
    /// cleanly decays to `(0.0, 0.0)`.
    pub fn velocity_at(&self, now_secs: Option<f64>) -> (f32, f32) {
        if self.len < 2 {
            return (0.0, 0.0);
        }
        let newest_idx = (self.head + self.samples.len() - 1) % self.samples.len();
        let (nx, ny, nt) = self.samples[newest_idx];
        if let Some(now) = now_secs
            && (now - nt) > Self::PAUSE_RESET_SECS
        {
            return (0.0, 0.0);
        }

        // Collect chronological samples within the sliding window and compute recency-weighted
        // finite-difference impulse velocity.
        let oldest_slot = (self.head + self.samples.len() - self.len) % self.samples.len();
        let cutoff = nt - Self::WINDOW_SECS;

        let mut prev: Option<(f32, f32, f64)> = None;
        let mut weight_sum = 0.0_f64;
        let mut vx_sum = 0.0_f64;
        let mut vy_sum = 0.0_f64;

        for offset in 0..self.len {
            let idx = (oldest_slot + offset) % self.samples.len();
            let sample = self.samples[idx];
            if sample.2 < cutoff {
                continue;
            }
            if let Some((px, py, pt)) = prev {
                let dt = sample.2 - pt;
                if dt > 1e-4 {
                    let age = (nt - sample.2).max(0.0);
                    let w = 1.0 - (age / (Self::WINDOW_SECS + 0.02)).clamp(0.0, 0.85);
                    vx_sum += w * ((sample.0 - px) as f64 / dt);
                    vy_sum += w * ((sample.1 - py) as f64 / dt);
                    weight_sum += w;
                }
            }
            prev = Some(sample);
        }

        if weight_sum <= 1e-6 {
            let (ox, oy, ot) = self.samples[oldest_slot];
            let dt = nt - ot;
            if dt <= 1e-4 {
                return (0.0, 0.0);
            }
            return (
                (((nx - ox) as f64 / dt) as f32).clamp(-Self::MAX_VELOCITY, Self::MAX_VELOCITY),
                (((ny - oy) as f64 / dt) as f32).clamp(-Self::MAX_VELOCITY, Self::MAX_VELOCITY),
            );
        }

        let vx = (vx_sum / weight_sum) as f32;
        let vy = (vy_sum / weight_sum) as f32;
        (
            vx.clamp(-Self::MAX_VELOCITY, Self::MAX_VELOCITY),
            vy.clamp(-Self::MAX_VELOCITY, Self::MAX_VELOCITY),
        )
    }

    /// Convenience alias for `velocity_at(None)`.
    pub fn velocity(&self) -> (f32, f32) {
        self.velocity_at(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_springs_are_strictly_monotonic_s_curves_with_zero_overshoot() {
        for tokens in [EXPRESSIVE, STANDARD, REDUCED] {
            for (name, spring) in [
                ("fast", tokens.effects.fast),
                ("default", tokens.effects.default),
                ("theme_blend", tokens.effects.theme_blend),
                ("slow", tokens.effects.slow),
            ] {
                if spring == Spring::NONE {
                    continue;
                }
                assert_eq!(
                    spring.bounce, 0.0,
                    "{:?} effects.{name} must be critically damped",
                    tokens.style
                );
                let mut prev = 0.0_f32;
                for ms in 0..=2000 {
                    let t = ms as f32 / 1000.0;
                    let (x, _) = spring.sample(0.0, 0.0, 1.0, t);
                    assert!(
                        (-1e-5..=1.0 + 1e-5).contains(&x),
                        "{:?} effects.{name} overshot at t={t}: x={x}",
                        tokens.style
                    );
                    assert!(
                        x + 1e-5 >= prev,
                        "{:?} effects.{name} was non-monotonic at t={t}: {x} < {prev}",
                        tokens.style
                    );
                    prev = x;
                }
            }
        }
    }

    #[test]
    fn expressive_spatial_springs_overshoot_while_standard_stays_calm_and_reduced_is_none() {
        for (name, spring) in [
            ("fast", EXPRESSIVE.spatial.fast),
            ("default", EXPRESSIVE.spatial.default),
            ("slow", EXPRESSIVE.spatial.slow),
        ] {
            let peak = (0..=1500)
                .map(|ms| spring.sample(0.0, 0.0, 1.0, ms as f32 / 1000.0).0)
                .fold(0.0_f32, f32::max);
            assert!(
                peak > 1.005 && peak < 1.15,
                "expressive spatial.{name} expected bounded overshoot in (1.005, 1.15), got {peak}"
            );
        }

        for (name, spring) in [
            ("default", STANDARD.spatial.default),
            ("slow", STANDARD.spatial.slow),
            ("pane", STANDARD.spatial.pane),
            ("expressive_pane", EXPRESSIVE.spatial.pane),
        ] {
            let peak = (0..=1500)
                .map(|ms| spring.sample(0.0, 0.0, 1.0, ms as f32 / 1000.0).0)
                .fold(0.0_f32, f32::max);
            assert!(
                peak <= 1.001,
                "calm spatial.{name} should not overshoot, got {peak}"
            );
        }

        assert_eq!(REDUCED.spatial.fast, Spring::NONE);
        assert_eq!(REDUCED.spatial.default, Spring::NONE);
        assert_eq!(REDUCED.spatial.slow, Spring::NONE);
        assert_eq!(REDUCED.spatial.pane, Spring::NONE);
        assert_eq!(REDUCED.effects.theme_blend, Spring::NONE);
    }

    #[test]
    fn m3_stiffness_damping_conversion_matches_analytical_bijection() {
        let s = spring_from_m3(380.0, 0.8);
        assert!((s.stiffness() - 380.0).abs() < 1.0);
        assert!((s.zeta() - 0.8).abs() < 1e-4);
        assert!((s.duration - 0.322).abs() < 0.01);
        assert!((s.bounce - 0.2).abs() < 1e-4);
    }

    #[test]
    fn settling_secs_covers_true_physical_settle_across_pane_widths() {
        for width in [200.0_f32, 268.0, 360.0, 520.0] {
            let spring = EXPRESSIVE.pane_spring_for_width(width);
            let t_settle = settling_secs(spring, DEFAULT_SETTLE_EPS) as f32;
            assert!(
                t_settle > spring.duration,
                "physical settle ({t_settle}s) must exceed undamped period ({}s)",
                spring.duration
            );
            let (x, v) = spring.sample(0.0, 0.0, 1.0, t_settle);
            assert!(
                (1.0 - x).abs() <= DEFAULT_SETTLE_EPS + 1e-4,
                "width={width}: remaining error at t_settle={t_settle}s is {}",
                (1.0 - x).abs()
            );
            assert!(
                v.abs() <= DEFAULT_SETTLE_EPS * 10.0 + 1e-3,
                "width={width}: remaining velocity at t_settle={t_settle}s is {v}"
            );
        }
        assert_eq!(REDUCED.pane_settle_secs(268.0), 0.0);
    }

    #[test]
    fn velocity_tracker_measures_steady_drag_and_resets_after_pause() {
        let mut tracker = VelocityTracker::new();
        for i in 0..6 {
            let t = 1.0 + i as f64 * 0.016;
            tracker.push(100.0 + i as f32 * 8.0, 50.0, t);
        }
        let (vx, vy) = tracker.velocity_at(Some(1.0 + 5.0 * 0.016));
        assert!(
            (vx - 500.0).abs() < 5.0,
            "expected ~500 pt/s horizontal velocity, got {vx}"
        );
        assert!(vy.abs() < 1e-3);

        // Pausing longer than PAUSE_RESET_SECS before release yields zero velocity.
        assert_eq!(tracker.velocity_at(Some(1.25)), (0.0, 0.0));
    }

    #[test]
    fn momentum_projection_and_binary_snap_honor_flicks_and_position() {
        // Resting past midpoint stays open; resting near closed snaps closed.
        assert!(snap_binary(200.0, 0.0, 0.0, 268.0, DEFAULT_FLICK_VELOCITY));
        assert!(!snap_binary(80.0, 0.0, 0.0, 268.0, DEFAULT_FLICK_VELOCITY));

        // Strong leftward flick from near open width collapses the pane.
        assert!(!snap_binary(
            230.0,
            -650.0,
            0.0,
            268.0,
            DEFAULT_FLICK_VELOCITY
        ));
        // Strong rightward flick from near closed width opens the pane.
        assert!(snap_binary(60.0, 650.0, 0.0, 268.0, DEFAULT_FLICK_VELOCITY));

        // Moderate leftward coasting velocity projects well below midpoint.
        let projected = project_destination(180.0, -700.0, DECEL_FAST);
        assert!(
            projected < 120.0,
            "expected projected < 120, got {projected}"
        );
    }

    #[test]
    fn rubber_band_clamp_is_identity_inside_bounds_and_sublinear_outside() {
        assert_eq!(rubber_band_clamp(260.0, 200.0, 420.0, 48.0), 260.0);

        let below_small = rubber_band_clamp(190.0, 200.0, 420.0, 48.0);
        let below_large = rubber_band_clamp(100.0, 200.0, 420.0, 48.0);
        assert!(below_small < 200.0 && below_small > 190.0);
        assert!(below_large < below_small && below_large > 200.0 - 48.0);

        let above_large = rubber_band_clamp(600.0, 200.0, 420.0, 48.0);
        assert!(above_large > 420.0 && above_large < 420.0 + 48.0);
    }

    #[test]
    fn motion_style_parse_and_serde_roundtrip() {
        assert_eq!(MotionStyle::default(), MotionStyle::Expressive);
        for style in MotionStyle::ALL {
            assert_eq!(MotionStyle::parse(style.id()), Some(style));
            let json = serde_json::to_value(style).expect("serialize motion style");
            assert_eq!(json, serde_json::Value::String(style.id().to_string()));
            let back: MotionStyle = serde_json::from_value(json).expect("deserialize");
            assert_eq!(back, style);
        }
        assert_eq!(MotionStyle::parse("apple"), Some(MotionStyle::Standard));
        assert_eq!(MotionStyle::parse("m3"), Some(MotionStyle::Expressive));
        assert_eq!(MotionStyle::parse("unknown"), None);
    }

    #[test]
    fn popovers_have_fast_animated_close_and_zero_small_scale_distortion() {
        for tokens in [EXPRESSIVE, STANDARD] {
            let pop = tokens.popover_pair();
            assert_ne!(pop.enter, Spring::NONE);
            assert_ne!(pop.exit, Spring::NONE);
            assert_eq!(
                pop.exit.bounce, 0.0,
                "popover exit must be critically damped"
            );
            assert!(
                pop.exit.duration <= 0.12,
                "popover exit must stay fast: {:?}",
                pop.exit
            );

            for tr in [
                tokens.anchored_popover_transition(true),
                tokens.anchored_popover_transition(false),
                tokens.popover_menu_transition(),
            ] {
                assert_ne!(tr.springs.enter, Spring::NONE);
                assert_ne!(tr.springs.exit, Spring::NONE);
                assert_eq!(tr.springs.exit.bounce, 0.0);
                assert!(!tr.insertion.small_scale && !tr.removal.small_scale);
                assert!(tr.insertion.scale >= 0.92 && tr.insertion.scale < 1.0);
                assert!(tr.removal.scale >= 0.92 && tr.removal.scale < 1.0);
                assert_eq!(tr.insertion.opacity, 1.0);
                assert_eq!(tr.removal.opacity, 0.0);
                assert_eq!(tr.insertion.offset.x, 0.0);
                assert_eq!(tr.removal.offset.x, 0.0);
            }
        }
    }

    #[test]
    fn inline_disclosures_and_drawers_never_pinch_horizontally_or_bounce() {
        for tokens in [EXPRESSIVE, STANDARD] {
            for (name, tr) in [
                ("disclosure_body", tokens.disclosure_body_transition()),
                ("section_grow", tokens.section_grow_transition()),
                ("banner", tokens.banner_transition()),
                ("inline_card", tokens.inline_card_transition()),
                ("bar_reveal", tokens.bar_reveal_transition(Edge::Top)),
                ("drawer", tokens.drawer_transition(Edge::Leading)),
            ] {
                assert_eq!(
                    tr.insertion.scale, 1.0,
                    "{name} must not scale/pinch horizontally"
                );
                assert_eq!(
                    tr.removal.scale, 1.0,
                    "{name} must not scale/pinch on close"
                );
                assert_eq!(
                    tr.springs.enter.bounce, 0.0,
                    "{name} enter must be critically damped"
                );
                assert_eq!(
                    tr.springs.exit.bounce, 0.0,
                    "{name} exit must be critically damped"
                );
                assert_ne!(tr.springs.enter, Spring::NONE);
                assert_ne!(tr.springs.exit, Spring::NONE);
                assert_eq!(
                    tr.insertion.offset,
                    Vec2::ZERO,
                    "{name} enter must stay flush at seam without cross-seam offset"
                );
                assert_eq!(
                    tr.removal.offset,
                    Vec2::ZERO,
                    "{name} exit must stay flush at seam without cross-seam offset"
                );
            }

            let drawer = tokens.drawer_transition(Edge::Leading);
            assert!(
                drawer.insertion.reveal.is_none() && drawer.removal.reveal.is_none(),
                "drawer_transition must not combine Reveal with offset_fraction"
            );
            assert!(
                drawer.removal.opacity_window.1 <= 0.05,
                "drawer exit must stay opaque until the end of travel: {:?}",
                drawer.removal.opacity_window
            );

            let leading_pane = tokens.pane_content_enter_transition(true, tokens.spatial.pane);
            assert_eq!(
                leading_pane.insertion.scale, 1.0,
                "leading sidebar reopen must stay at full scale"
            );

            assert_eq!(
                tokens.slider_spring().bounce,
                0.0,
                "slider spring must be critically damped to stay inside its track"
            );

            let card = tokens.overlay_card_transition();
            assert_eq!(card.insertion.opacity, 0.0);
            assert_eq!(card.removal.opacity, 0.0);
            assert!(card.insertion.scale >= 0.95 && card.insertion.scale < 1.0);
            assert_eq!(card.springs.exit.bounce, 0.0);
            assert!(card.springs.exit.duration <= 0.12);
        }
    }

    #[test]
    fn reduced_motion_disables_spatial_travel_and_scale_across_transitions() {
        for tr in [
            REDUCED.anchored_popover_transition(true),
            REDUCED.anchored_popover_transition(false),
            REDUCED.popover_menu_transition(),
            REDUCED.overlay_card_transition(),
            REDUCED.dialog_layer_transition(),
            REDUCED.disclosure_body_transition(),
            REDUCED.section_grow_transition(),
            REDUCED.banner_transition(),
            REDUCED.inline_card_transition(),
            REDUCED.bar_reveal_transition(Edge::Top),
            REDUCED.drawer_transition(Edge::Leading),
            REDUCED.floating_pill_transition(),
        ] {
            assert!(
                tr.insertion.is_opacity_only(),
                "reduced enter must be opacity-only: {:?}",
                tr.insertion
            );
            assert!(
                tr.removal.is_opacity_only(),
                "reduced exit must be opacity-only: {:?}",
                tr.removal
            );
            assert_eq!(tr.springs.enter.bounce, 0.0);
            assert_eq!(tr.springs.exit.bounce, 0.0);
        }
    }
}
