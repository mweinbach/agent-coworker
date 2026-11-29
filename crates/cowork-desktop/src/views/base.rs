//! Base UI primitives shared by the chat, shell, and settings views.
//!
//! These follow the Claude desktop apps' visual language: opaque floating cards with soft wide
//! shadows and generous corners, quiet sentence-case section labels, borderless soft badges,
//! and ghost triggers that only fill on hover or while open. Views reach for these instead of
//! hand-rolling radii, fills, and borders so every popover, menu, and badge reads the same.

use rune::{Color, El, Shadow, el, row, text};
use rune_kit::Kit;

use crate::theme::{ThemeTokens, layout};

/// Paints `content` as a floating popover or menu card: opaque popover fill, the popover corner
/// radius, and the kit's floating elevation (soft drop shadow plus hairline ring). Clip inner
/// content to [`popover_inner_radius`] when it paints its own fills up to the edge.
pub fn popover_surface(k: &Kit, t: &ThemeTokens, content: El) -> El {
    k.elevate(
        content.radius(layout::RADIUS_POPOVER).fill(t.popover_bg),
        &k.elevation.floating,
    )
}

/// Corner radius for content clipped inside a [`popover_surface`] with 1 point of padding.
pub const fn popover_inner_radius() -> f32 {
    layout::RADIUS_POPOVER - 1.0
}

/// A quiet, sentence-case group label inside a menu or popover ("Local", "Cloud").
pub fn menu_section_label(k: &Kit, t: &ThemeTokens, label: impl Into<String>) -> El {
    el().w_full()
        .px(10.0)
        .pt(8.0)
        .pb(4.0)
        .child(text(label.into()).font(k.ty.small).color(t.text_muted))
}

/// A hairline between groups of menu rows, inset by the menu's own padding.
pub fn menu_separator(t: &ThemeTokens) -> El {
    el().w_full()
        .h(1.0)
        .my(layout::MENU_PADDING)
        .fill(t.border_muted)
        .a11y_hidden()
}

/// Fill behind a soft badge or a quiet chip: a light ink wash rather than an outline.
pub fn soft_fill(k: &Kit, t: &ThemeTokens) -> Color {
    k.alpha(t.text_base, if t.dark { 0.09 } else { 0.06 })
}

/// A small borderless rounded badge ("Beta", "Local only", "Not configured").
pub fn soft_badge(k: &Kit, t: &ThemeTokens, label: impl Into<String>) -> El {
    tinted_badge(k, label, soft_fill(k, t), t.text_muted)
}

/// A borderless badge in a status tone: `ink` on a light wash of itself, or on `fill`.
pub fn tinted_badge(k: &Kit, label: impl Into<String>, fill: Color, ink: Color) -> El {
    row()
        .h(20.0)
        .px(7.0)
        .radius(layout::RADIUS_SM)
        .fill(fill)
        .center_y()
        .shrink()
        .child(text(label.into()).font(k.ty.small_medium).color(ink))
}

/// Re-fills a built `rune_kit::SegmentedControl` with a soft groove so the selected pill (the
/// kit's `bg_base` fill) reads as a raised white (or charcoal) tab, as Claude's toggles do.
pub fn segmented_groove(k: &Kit, built: El) -> El {
    built.fill(if k.dark {
        Color::BLACK.alpha(0.24)
    } else {
        k.alpha(k.c.text_base, 0.05)
    })
}

/// Fill for a ghost trigger (model picker, toolbar toggle): clear at rest, the pressed wash
/// while its popover is open or the toggle is on.
pub fn ghost_trigger_fill(t: &ThemeTokens, active: bool) -> Color {
    if active {
        t.pressed
    } else {
        Color::TRANSPARENT
    }
}

/// The composer card's soft resting shadow: a faint ambient lift under its hairline border.
pub fn composer_shadows(t: &ThemeTokens) -> [Shadow; 2] {
    let (ambient, drop) = if t.dark { (0.20, 0.24) } else { (0.03, 0.05) };
    [
        Shadow {
            y: 1.0,
            blur: 2.0,
            color: Color::BLACK.alpha(ambient),
            ..Shadow::default()
        },
        Shadow {
            y: 4.0,
            blur: 16.0,
            color: Color::BLACK.alpha(drop),
            ..Shadow::default()
        },
    ]
}
