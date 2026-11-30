//! Surfaces: floating cards (menus, popovers, dialogs), outlined content cards, hairlines and the
//! composer's resting shadow.

use rune::{Color, El, Shadow, col, el};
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

/// A menu card: [`popover_surface`] around a column of menu rows with the menu padding and the
/// menu minimum width. Key and anchor it like any popover (`motion.anchored_popover(..)`).
pub fn menu_card(k: &Kit, t: &ThemeTokens, rows: impl IntoIterator<Item = El>) -> El {
    popover_surface(
        k,
        t,
        col()
            .role("menu")
            .min_w(layout::MENU_MIN_WIDTH)
            .padding(layout::MENU_PADDING)
            .children(rows),
    )
}

/// A menu card with a full-width header above its padded rows: the search line of
/// [`menu_search`](super::menu_search) with its hairline running edge to edge.
pub fn menu_card_with_header(
    k: &Kit,
    t: &ThemeTokens,
    header: El,
    rows: impl IntoIterator<Item = El>,
) -> El {
    popover_surface(
        k,
        t,
        col()
            .role("menu")
            .min_w(layout::MENU_MIN_WIDTH)
            .radius(layout::RADIUS_POPOVER)
            .clip_rounded(layout::RADIUS_POPOVER)
            .child(header)
            .child(col().w_full().padding(layout::MENU_PADDING).children(rows)),
    )
}

/// A dialog sheet: the large floating panel behind a modal (settings window, confirmations).
/// Panel fill, `RADIUS_XL` corners, the kit's overlay elevation, clipped so a header band or a
/// split body can paint up to its edges.
pub fn dialog_sheet(k: &Kit, t: &ThemeTokens, content: El) -> El {
    k.elevate(
        content
            .radius(layout::RADIUS_XL)
            .clip_rounded(layout::RADIUS_XL)
            .fill(t.panel_bg),
        &k.elevation.overlay,
    )
}

/// An outlined content card on the page: panel fill, a hairline edge and `RADIUS_LG` corners,
/// no shadow (artifact cards, suggestion cards, grouped panels).
pub fn content_card(t: &ThemeTokens, content: El) -> El {
    content
        .radius(layout::RADIUS_LG)
        .clip_rounded(layout::RADIUS_LG)
        .fill(t.panel_bg)
        .border(1.0, t.border_muted)
}

/// An inset well inside a card or page (an artifact preview, a question, a code sample): the
/// soft ink wash and `RADIUS_MD` corners, no border. Padding is the caller's.
pub fn soft_well(t: &ThemeTokens, content: El) -> El {
    content.radius(layout::RADIUS_MD).fill(t.fill_soft)
}

/// A full-width horizontal hairline (1 pt `border_muted`) between groups.
pub fn hairline(t: &ThemeTokens) -> El {
    el().w_full().h(1.0).fill(t.border_muted).a11y_hidden()
}

/// A full-height vertical hairline (1 pt `border_muted`) between panes.
pub fn vertical_hairline(t: &ThemeTokens) -> El {
    el().w(1.0).h_full().fill(t.border_muted).a11y_hidden()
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
