//! Badges and small marks: soft, tinted and status badges, count badges, monogram tiles, status
//! dots and shortcut hints.

use rune::{Color, El, Icon, el, icon, row, text};
use rune_kit::Kit;

use crate::theme::{ThemeTokens, layout};

/// A small borderless rounded badge ("Beta", "Local only", "Not configured").
pub fn soft_badge(k: &Kit, t: &ThemeTokens, label: impl Into<String>) -> El {
    tinted_badge(k, label, t.fill_soft, t.text_muted)
}

/// A borderless badge in a status tone: `ink` on `fill` (usually a light wash of `ink`).
pub fn tinted_badge(k: &Kit, label: impl Into<String>, fill: Color, ink: Color) -> El {
    row()
        .h(layout::BADGE_HEIGHT)
        .px(layout::BADGE_PX)
        .radius(layout::RADIUS_SM)
        .fill(fill)
        .center_y()
        .shrink()
        .child(
            text(label.into())
                .font(k.ty.small_medium)
                .color(ink)
                .shrink()
                .truncate(),
        )
}

/// Semantic tone of a [`status_badge`] or [`status_dot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Soft gray: "Not configured", "Preview".
    Neutral,
    /// The accent: the one thing to notice ("New").
    Accent,
    Success,
    Warning,
    Danger,
    Info,
}

impl Tone {
    /// The tone's ink (text, icon, dot).
    pub fn ink(self, t: &ThemeTokens) -> Color {
        match self {
            Tone::Neutral => t.text_muted,
            Tone::Accent => t.accent,
            Tone::Success => t.success,
            Tone::Warning => t.warning,
            Tone::Danger => t.danger,
            Tone::Info => t.info,
        }
    }

    /// The tone's badge fill: the soft ink wash for `Neutral`, a 12% wash of the ink otherwise.
    pub fn fill(self, k: &Kit, t: &ThemeTokens) -> Color {
        match self {
            Tone::Neutral => t.fill_soft,
            Tone::Accent => t.accent_soft,
            _ => k.alpha(self.ink(t), 0.12),
        }
    }
}

/// A borderless badge in a semantic tone ("Connected", "Failed", "Not configured").
pub fn status_badge(k: &Kit, t: &ThemeTokens, label: impl Into<String>, tone: Tone) -> El {
    tinted_badge(k, label, tone.fill(k, t), tone.ink(t))
}

/// A status badge with a leading glyph in the tone's ink ("◌ Running", "✓ Completed"): the
/// task / subagent / workflow-run status mark.
pub fn status_badge_with_icon(
    k: &Kit,
    t: &ThemeTokens,
    label: impl Into<String>,
    tone: Tone,
    glyph: &'static Icon,
) -> El {
    let ink = tone.ink(t);
    row()
        .items_center()
        .h(layout::BADGE_HEIGHT)
        .px(layout::BADGE_PX)
        .radius(layout::RADIUS_SM)
        .fill(tone.fill(k, t))
        .gap(4.0)
        .child(icon(glyph, 11.0).color(ink))
        .child(text(label.into()).font(k.ty.small_medium).color(ink))
}

/// A square soft tile holding a monogram or a small glyph: the leading mark of a provider row
/// ("G", "LR", a grid glyph). Small tiles (menu rows, 18 pt) take `RADIUS_XS`, list tiles
/// (`LIST_TILE`, 32 pt) `RADIUS_MD`. Recolour it with `.fill(..)` after building.
pub fn monogram_tile(t: &ThemeTokens, size: f32, content: El) -> El {
    el().size(size, size)
        .radius(if size <= layout::AVATAR_SM {
            layout::RADIUS_XS
        } else {
            layout::RADIUS_MD
        })
        .fill(t.fill_soft)
        .center()
        .shrink()
        .child(content)
}

/// A soft rounded count ("3", "12"): at least as wide as it is tall, so one digit is round.
pub fn count_badge(k: &Kit, t: &ThemeTokens, count: impl Into<String>) -> El {
    row()
        .h(layout::BADGE_HEIGHT)
        .min_w(layout::BADGE_HEIGHT)
        .px(6.0)
        .radius(layout::BADGE_HEIGHT / 2.0)
        .fill(t.fill_soft)
        .center()
        .shrink()
        .child(
            text(count.into())
                .font(k.ty.small_medium)
                .color(t.text_muted),
        )
}

/// A small round status dot (unread, attention, connected) in `color`.
pub fn status_dot(color: Color) -> El {
    el().size(layout::STATUS_DOT, layout::STATUS_DOT)
        .radius(layout::STATUS_DOT / 2.0)
        .fill(color)
        .shrink()
        .a11y_hidden()
}

/// A keyboard shortcut shown as faint text ("⌘,", "⌘N"), the way Claude's menus show them:
/// no keycaps. Accepts accelerator strings too (`"cmd+n"` → `⌘N` on macOS).
pub fn shortcut_hint(_k: &Kit, t: &ThemeTokens, shortcut: &str) -> El {
    text(crate::shortcut_label(shortcut))
        .font(t.body)
        .color(t.text_faint)
        .shrink()
        .a11y_hidden()
}
