//! The trailing slot shared by [`MenuRow`](super::MenuRow), [`NavRow`](super::NavRow) and
//! [`ListRow`](super::ListRow).

use rune::{Color, El, el, icon, row, text};
use rune_kit::Kit;

use super::{badges, icons};
use crate::theme::{ThemeTokens, layout};

/// What a row shows at its trailing edge. A row can take several (a count, then a chevron).
pub enum Trailing {
    /// A check mark in the row's ink: the selected option of a menu.
    Check,
    /// A right chevron in muted ink: the row opens a submenu or another page.
    Chevron,
    /// A faint keyboard shortcut ("⌘,"); accelerator strings are formatted for the platform.
    Shortcut(String),
    /// A muted count followed by a chevron ("More  4 ›").
    Count(String),
    /// Faint trailing text: a time ("11h ago"), a short value.
    Detail(String),
    /// An arrow out of a box: the row opens a browser page.
    External,
    /// A soft badge ("Beta", "Not configured").
    Badge(String),
    /// A round status dot in the given colour (unread, attention, connected).
    Dot(Color),
    /// Any element (a spinner, an icon button that shows on hover).
    El(El),
}

impl Trailing {
    /// Builds the mark. `ink` is the row's label ink, which a check follows.
    pub(crate) fn build(self, k: &Kit, t: &ThemeTokens, ink: Color) -> El {
        match self {
            Trailing::Check => icon(&icons::CHECK, layout::ICON_SM)
                .key("check")
                .color(ink)
                .shrink()
                .a11y_hidden(),
            Trailing::Chevron => chevron(t),
            Trailing::Shortcut(s) => badges::shortcut_hint(k, t, &s).key("shortcut"),
            Trailing::Count(n) => row()
                .key("count")
                .gap(6.0)
                .center_y()
                .shrink()
                .child(text(n).font(t.body).color(t.text_muted))
                .child(chevron(t))
                .a11y_hidden(),
            Trailing::Detail(d) => text(d)
                .key("detail")
                .font(t.body)
                .color(t.text_faint)
                .shrink()
                .a11y_hidden(),
            Trailing::External => icon(&icons::EXTERNAL_LINK, layout::ICON_SM)
                .key("external")
                .color(t.text_muted)
                .a11y_hidden(),
            Trailing::Badge(b) => badges::soft_badge(k, t, b).key("badge").a11y_hidden(),
            Trailing::Dot(c) => row()
                .key("dot")
                .size(layout::ICON_SM, layout::ICON_SM)
                .center()
                .child(badges::status_dot(c)),
            Trailing::El(e) => e,
        }
    }

    /// Words assistive technology reads for this mark, appended to the row's description.
    pub(crate) fn words(&self) -> Option<String> {
        match self {
            Trailing::Shortcut(s) => Some(crate::shortcut_label(s)),
            Trailing::Count(n) | Trailing::Detail(n) | Trailing::Badge(n) => Some(n.clone()),
            Trailing::External => Some("Opens in browser".to_string()),
            _ => None,
        }
    }
}

fn chevron(t: &ThemeTokens) -> El {
    icon(&icons::CHEVRON_RIGHT, layout::ICON_SM)
        .key("chevron")
        .color(t.text_muted)
        .a11y_hidden()
}

/// Empty slot matching [`Trailing::Check`] width so preceding trailing marks stay vertically aligned.
pub(crate) fn empty_check_slot() -> El {
    el().size(layout::ICON_SM, layout::ICON_SM)
        .shrink()
        .a11y_hidden()
}

/// Lays out `marks` after a row's label, and returns them with their spoken words.
pub(crate) fn build_all(
    marks: Vec<Trailing>,
    k: &Kit,
    t: &ThemeTokens,
    ink: Color,
) -> (Vec<El>, String) {
    let words: Vec<String> = marks.iter().filter_map(Trailing::words).collect();
    let els = marks.into_iter().map(|m| m.build(k, t, ink)).collect();
    (els, words.join(", "))
}
