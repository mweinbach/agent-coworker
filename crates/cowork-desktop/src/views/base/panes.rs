//! Pane furniture: the centred empty state, the pane header band, and tile cards.

use rune::{El, Icon, Tx, col, el, icon, row, text};
use rune_kit::Kit;

use super::{Handler, attach_press, handler, surfaces};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};

/// A centred empty state: a muted line icon, a title in base ink, a muted subtitle, and an
/// optional action under them ("Open files appear here — Pick a file in the tree.").
pub struct EmptyState {
    glyph: Option<&'static Icon>,
    title: String,
    subtitle: Option<String>,
    action: Option<El>,
}

impl EmptyState {
    /// An empty state titled `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            glyph: None,
            title: title.into(),
            subtitle: None,
            action: None,
        }
    }

    /// The 24 pt line icon above the title.
    pub fn icon(mut self, glyph: &'static Icon) -> Self {
        self.glyph = Some(glyph);
        self
    }

    /// The muted line under the title.
    pub fn subtitle(mut self, s: impl Into<String>) -> Self {
        self.subtitle = Some(s.into());
        self
    }

    /// An action under the text (usually a [`secondary_button`](super::secondary_button)).
    pub fn action(mut self, e: El) -> Self {
        self.action = Some(e);
        self
    }

    /// Builds the empty state; it fills its parent and centres itself.
    pub fn build(self, _k: &Kit, t: &ThemeTokens) -> El {
        let mut stack = col()
            .key("empty-state")
            .w_full()
            .px(layout::SPACE_XL)
            .py(layout::SPACE_XL)
            .items_center()
            .justify_center()
            .gap(layout::EMPTY_GAP);
        if let Some(g) = self.glyph {
            stack = stack.child(
                icon(g, layout::EMPTY_ICON)
                    .key("icon")
                    .color(t.text_muted)
                    .a11y_hidden()
                    .mb(4.0),
            );
        }
        let mut copy = col().items_center().gap(2.0).child(
            text(self.title)
                .key("title")
                .font(t.body)
                .color(t.text_base)
                .center(),
        );
        if let Some(sub) = self.subtitle {
            copy = copy.child(
                text(sub)
                    .key("subtitle")
                    .font(t.body)
                    .color(t.text_muted)
                    .max_w(420.0)
                    .wrap()
                    .center(),
            );
        }
        stack = stack.child(copy);
        if let Some(a) = self.action {
            stack = stack.child(el().key("action").pt(layout::SPACE_XS).child(a));
        }
        stack
    }
}

/// A pane header band: a medium title on the left, ghost icon buttons on the right, an
/// optional hairline under it ("Files ⤢ ✕").
pub struct PaneHeader {
    title: String,
    leading: Option<El>,
    actions: Vec<El>,
    divider: bool,
}

impl PaneHeader {
    /// A header titled `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            leading: None,
            actions: Vec::new(),
            divider: true,
        }
    }

    /// An element before the title (a back button, an icon).
    pub fn leading(mut self, e: El) -> Self {
        self.leading = Some(e);
        self
    }

    /// Adds a trailing action (usually a [`ToolbarButton`](super::ToolbarButton)).
    pub fn action(mut self, e: El) -> Self {
        self.actions.push(e);
        self
    }

    /// Whether a hairline closes the band off from the pane body (default on).
    pub fn divider(mut self, divider: bool) -> Self {
        self.divider = divider;
        self
    }

    /// Builds the header.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let mut band = row()
            .key("pane-header")
            .w_full()
            .h(layout::PANE_HEADER_HEIGHT)
            .pl(layout::SPACE_LG)
            .pr(layout::SPACE_SM)
            .gap(layout::SPACE_SM)
            .center_y()
            .children(self.leading)
            .child(
                text(self.title)
                    .key("title")
                    .font(k.ty.ui_medium)
                    .color(t.text_base)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .role("heading"),
            )
            .child(
                row()
                    .key("actions")
                    .shrink()
                    .gap(2.0)
                    .center_y()
                    .children(self.actions),
            );
        if self.divider {
            band = band.border_sides([0.0, 0.0, 1.0, 0.0], t.border_muted);
        }
        band
    }
}

/// A tile card: an outlined card with an optional preview band on top and a footer line (title
/// and faint meta, "Daily todo — 11h ago"), or an icon + title + subtitle body for suggestion
/// cards. The whole card presses.
pub struct TileCard {
    title: String,
    meta: Option<String>,
    subtitle: Option<String>,
    glyph: Option<&'static Icon>,
    preview: Option<El>,
    trailing: Option<El>,
    on_click: Option<Handler>,
}

impl TileCard {
    /// A card titled `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            meta: None,
            subtitle: None,
            glyph: None,
            preview: None,
            trailing: None,
            on_click: None,
        }
    }

    /// Faint text at the end of the title line (a date, "11h ago").
    pub fn meta(mut self, m: impl Into<String>) -> Self {
        self.meta = Some(m.into());
        self
    }

    /// A muted line under the title.
    pub fn subtitle(mut self, s: impl Into<String>) -> Self {
        self.subtitle = Some(s.into());
        self
    }

    /// A leading glyph on the title line.
    pub fn icon(mut self, glyph: &'static Icon) -> Self {
        self.glyph = Some(glyph);
        self
    }

    /// The preview band above the footer (`layout::TILE_PREVIEW_HEIGHT` tall, clipped).
    pub fn preview(mut self, e: El) -> Self {
        self.preview = Some(e);
        self
    }

    /// A trailing element on the title line (an arrow, a menu button).
    pub fn trailing(mut self, e: El) -> Self {
        self.trailing = Some(e);
        self
    }

    /// Called when the card is pressed.
    pub fn on_click(mut self, f: impl Fn(&mut AppState) + 'static) -> Self {
        self.on_click = Some(handler(f));
        self
    }

    /// Called with the commit's [`Tx`] when the card is pressed.
    pub fn on_click_tx(mut self, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> Self {
        self.on_click = Some(Box::new(f));
        self
    }

    /// Builds the card; it fills the width it is given.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let mut title_line = row().w_full().gap(layout::SPACE_SM).center_y();
        if let Some(g) = self.glyph {
            title_line =
                title_line.child(icon(g, layout::ICON_SM).color(t.text_muted).a11y_hidden());
        }
        title_line = title_line.child(
            text(self.title.clone())
                .key("title")
                .font(t.body)
                .color(t.text_base)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
        if let Some(m) = &self.meta {
            title_line = title_line.child(
                text(m.clone())
                    .key("meta")
                    .font(t.body)
                    .color(t.text_faint)
                    .shrink(),
            );
        }
        if let Some(tr) = self.trailing {
            title_line = title_line.child(tr);
        }
        let mut footer = col()
            .key("footer")
            .w_full()
            .px(layout::SPACE_MD + 2.0)
            .py(layout::SPACE_MD - 2.0)
            .gap(2.0)
            .child(title_line);
        if let Some(sub) = &self.subtitle {
            footer = footer.child(
                text(sub.clone())
                    .key("subtitle")
                    .font(t.body)
                    .color(t.text_muted)
                    .truncate(),
            );
        }
        let mut card = col().key("tile").w_full().min_w(0.0);
        if let Some(p) = self.preview {
            card = card.child(
                el().key("preview")
                    .w_full()
                    .h(layout::TILE_PREVIEW_HEIGHT)
                    .clip_rounded(0.0)
                    .fill(t.fill_soft)
                    .child(p),
            );
            footer = footer.border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted);
        }
        card = card.child(footer);
        let mut card = surfaces::content_card(t, card)
            .role("button")
            .label(self.title);
        if let Some(sub) = self.subtitle.or(self.meta) {
            card = card.description(sub);
        }
        if self.on_click.is_some() {
            card = k.interactive(card.focusable(true));
        }
        attach_press(card, self.on_click)
    }
}
