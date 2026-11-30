//! Navigation: sidebar and settings nav rows, collapsible section headers, the footer bar, the
//! quiet empty hint, a small avatar, and the kit variant for `rune_kit::shell::SidebarRow`.
//!
//! [`NavRow`] is a plain element builder with the same cost as `SidebarRow` (no state, no
//! caching of its own), so it drops into `memo`'d sidebar subtrees unchanged. It sets the same
//! keyboard contract as the kit's rows (focusable, `focus_selected`, list item role), so it
//! works inside `rune_kit::shell::Sidebar`'s focus group. Rows that need the kit's drag
//! reordering, inline rename or hover close button stay on `SidebarRow`: build them with
//! [`nav_kit`] and finish them with [`nav_selected_fill`] so they match.

use rune::{Current, El, Icon, Tx, el, icon, row, text};
use rune_kit::Kit;

use super::menu::lead_slot;
use super::trailing::{self, Trailing};
use super::{DISABLED_OPACITY, Handler, attach_press, badges, handler};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};

/// A sidebar or settings navigation row: icon, label, optional inline badge ("Beta"), trailing
/// marks, selected / open / muted states, nesting.
///
/// ```ignore
/// NavRow::new("Projects").icon(&FOLDER).badge("Beta").on_click(..).build(k, t)
/// NavRow::new("Code").icon(&CODE).selected(true).build(k, t)          // neutral gray fill
/// NavRow::new("More").icon(&MORE).open(flyout_open).build(k, t)       // pressed wash while open
/// NavRow::new("New chat").icon(&PLUS).trailing(Trailing::Shortcut("Cmd+N".into()))
/// NavRow::new("View all").muted(true).build(k, t)                      // quiet text-only row
/// ```
///
/// Rest ink is `text_base` (as in the Claude sidebar); selected rows add the theme's neutral
/// `nav_selected` fill, never an accent wash. The row is a hover group, so a trailing element
/// built with `.group_opacity(0.0, 1.0)` shows only under the pointer.
pub struct NavRow {
    label: String,
    icon: Option<&'static Icon>,
    leading: Option<El>,
    badge: Option<String>,
    trailing: Vec<Trailing>,
    selected: bool,
    open: bool,
    muted: bool,
    disabled: bool,
    depth: u8,
    help: Option<String>,
    on_click: Option<Handler>,
}

impl NavRow {
    /// A row labelled `label`.
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            icon: None,
            leading: None,
            badge: None,
            trailing: Vec::new(),
            selected: false,
            open: false,
            muted: false,
            disabled: false,
            depth: 0,
            help: None,
            on_click: None,
        }
    }

    /// A leading line icon (18 pt, in the label's ink).
    pub fn icon(mut self, glyph: &'static Icon) -> Self {
        self.icon = Some(glyph);
        self
    }

    /// Any leading element (an [`avatar`], a project glyph) in place of the icon; it is centred
    /// in the 18 pt icon slot.
    pub fn leading(mut self, e: El) -> Self {
        self.leading = Some(e);
        self
    }

    /// A soft badge right after the label ("Beta", "Preview").
    pub fn badge(mut self, b: impl Into<String>) -> Self {
        self.badge = Some(b.into());
        self
    }

    /// Adds a trailing mark (shortcut, count, status dot, chevron, any element).
    pub fn trailing(mut self, mark: Trailing) -> Self {
        self.trailing.push(mark);
        self
    }

    /// The current page / thread: the neutral `nav_selected` fill.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Holds the pressed wash while the menu or flyout this row opens is open ("More").
    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// Muted ink for quiet rows ("View all", "Show 5 more").
    pub fn muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }

    /// Dims the row and makes it inert.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Nesting level; each indents the row by `layout::NAV_INDENT`.
    pub fn depth(mut self, depth: u8) -> Self {
        self.depth = depth;
        self
    }

    /// Tooltip text, also read as the row's description.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Called when the row is pressed (or activated from the keyboard).
    pub fn on_click(mut self, f: impl Fn(&mut AppState) + 'static) -> Self {
        self.on_click = Some(handler(f));
        self
    }

    /// Called with the commit's [`Tx`] when the row is pressed.
    pub fn on_click_tx(mut self, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> Self {
        self.on_click = Some(Box::new(f));
        self
    }

    /// Builds the row. Key it by its item's id.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let ink = if self.muted && !self.selected {
            t.text_muted
        } else {
            t.text_base
        };
        let (marks, mut words) = trailing::build_all(self.trailing, k, t, ink);
        if let Some(b) = &self.badge {
            words = if words.is_empty() {
                b.clone()
            } else {
                format!("{b}, {words}")
            };
        }
        if let Some(h) = &self.help {
            words = if words.is_empty() {
                h.clone()
            } else {
                format!("{h}, {words}")
            };
        }

        let mut r = row()
            .label(self.label.clone())
            .description(words)
            .w_full()
            .h(layout::NAV_ROW_HEIGHT)
            .pl(layout::ROW_PX + f32::from(self.depth) * layout::NAV_INDENT)
            .pr(layout::ROW_PX)
            .gap(layout::ROW_GAP)
            .center_y()
            .radius(layout::RADIUS_MD)
            .hover_group()
            .focusable(!self.disabled)
            .focus_selected(self.selected);
        if let Some(h) = self.help {
            r = r.help(h);
        }
        let lead = match (self.leading, self.icon) {
            (Some(e), _) => Some(lead_slot(e)),
            (None, Some(g)) => Some(lead_slot(icon(g, layout::ROW_ICON).color(ink))),
            _ => None,
        };
        r = r.children(lead);
        let label = text(self.label)
            .key("label")
            .font(t.body)
            .color(ink)
            .truncate()
            .shrink()
            .min_w(0.0)
            .a11y_hidden();
        r = match self.badge {
            Some(b) => r
                .child(label)
                .child(badges::soft_badge(k, t, b).key("badge").a11y_hidden())
                .child(el().key("spacer").grow(1.0).a11y_hidden()),
            None => r.child(label.grow(1.0)),
        };
        r = r.children(marks);

        if self.disabled {
            return r
                .disabled(true)
                .layer_opacity(DISABLED_OPACITY)
                .role("listitem");
        }
        r = k.interactive(r);
        if self.selected {
            r = r
                .fill(t.nav_selected)
                .hover(t.nav_selected_hover)
                .current(Current::Page);
        } else if self.open {
            r = r.fill(t.pressed).expanded(true);
        }
        // After the handler, which would make it a button: the kit's sidebar list reads rows as
        // list items and steps them with the arrow keys.
        attach_press(r, self.on_click).role("listitem")
    }
}

/// A collapsible section header ("Pinned ⌄", "Older ›") with an optional trailing action (a
/// small "+" icon button). Without `on_toggle` it is a plain heading.
pub struct NavHeader {
    label: String,
    collapsed: Option<bool>,
    action: Option<El>,
    on_toggle: Option<Handler>,
}

impl NavHeader {
    /// A header labelled `label`.
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            collapsed: None,
            action: None,
            on_toggle: None,
        }
    }

    /// Shows the disclosure chevron for this state (pointing down while open, right while
    /// collapsed; it turns on the kit's disclosure spring).
    pub fn collapsed(mut self, collapsed: bool) -> Self {
        self.collapsed = Some(collapsed);
        self
    }

    /// A trailing element (a small "+" icon button). Give it `.group_opacity(0.0, 1.0)` to show
    /// it only while the pointer is on the header.
    pub fn action(mut self, e: El) -> Self {
        self.action = Some(e);
        self
    }

    /// Called when the header is pressed; makes it a disclosure button.
    pub fn on_toggle(mut self, f: impl Fn(&mut AppState) + 'static) -> Self {
        self.on_toggle = Some(handler(f));
        self.collapsed.get_or_insert(false);
        self
    }

    /// Called with the commit's [`Tx`] when the header is pressed.
    pub fn on_toggle_tx(mut self, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> Self {
        self.on_toggle = Some(Box::new(f));
        self.collapsed.get_or_insert(false);
        self
    }

    /// Builds the header.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let mut title = row()
            .key("section-title")
            .gap(4.0)
            .center_y()
            .shrink()
            .child(
                text(self.label.clone())
                    .font(t.ui_small)
                    .color(t.text_muted)
                    .truncate()
                    .shrink(),
            );
        if let Some(collapsed) = self.collapsed {
            title = title.child(
                crate::views::disclosure_chevron(
                    &super::icons::CHEVRON_RIGHT,
                    !collapsed,
                    14.0,
                    k.motion.disclosure,
                )
                .key("disclosure")
                .color(t.text_muted),
            );
        }
        let mut header = row()
            .key("section-header")
            .label(self.label)
            .w_full()
            .h(layout::NAV_ROW_HEIGHT)
            .px(layout::ROW_PX)
            .center_y()
            .radius(layout::RADIUS_MD)
            .hover_group()
            .child(title.a11y_hidden())
            .child(el().key("spacer").grow(1.0).a11y_hidden());
        if let Some(a) = self.action {
            header = header.child(a);
        }
        match self.on_toggle {
            // Pointer only, as the kit's own section headers: in a sidebar list the arrows step
            // through rows.
            Some(h) => attach_press(k.interactive(header), Some(h))
                .role("button")
                .expanded(!self.collapsed.unwrap_or(false))
                .focusable(false),
            None => header.role("heading"),
        }
    }
}

/// The bar at the foot of a sidebar or nav column: a hairline across the top, then `content`
/// (the account row, a settings row, an icon button).
pub fn nav_footer(t: &ThemeTokens, content: El) -> El {
    row()
        .key("nav-footer")
        .w_full()
        .px(layout::SPACE_SM)
        .py(layout::SPACE_SM)
        .gap(layout::SPACE_XS)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
        .child(content)
}

/// A quiet, inert line where a list has nothing to show ("No chats yet").
pub fn nav_empty_hint(t: &ThemeTokens, hint: impl Into<String>) -> El {
    row()
        .key("empty-hint")
        .w_full()
        .h(layout::NAV_ROW_HEIGHT)
        .px(layout::ROW_PX)
        .center_y()
        .child(
            text(hint.into())
                .font(t.body)
                .color(t.text_faint)
                .truncate(),
        )
}

/// A small round avatar with one or two initials (the account row, a person).
pub fn avatar(k: &Kit, t: &ThemeTokens, initials: impl Into<String>) -> El {
    row()
        .size(layout::AVATAR_SM, layout::AVATAR_SM)
        .radius(layout::AVATAR_SM / 2.0)
        .fill(t.text_muted)
        .center()
        .shrink()
        .child(
            text(initials.into())
                .font(k.ty.small_medium)
                .color(t.panel_bg),
        )
        .a11y_hidden()
}

/// A copy of the kit for building `rune_kit::shell::SidebarRow`s that match [`NavRow`]: rest
/// rows in `text_base` rather than the kit's muted ink. Build it once per list (it clones the
/// kit), not once per row.
pub fn nav_kit(k: &Kit, t: &ThemeTokens) -> Kit {
    let mut nk = k.clone();
    nk.c.text_muted = t.text_base;
    nk.c.icon_muted = t.text_base;
    nk
}

/// Finishes a built `SidebarRow` the way [`NavRow`] paints selection: the neutral
/// `nav_selected` fill, a shade stronger under the pointer.
pub fn nav_selected_fill(row_el: El, selected: bool, t: &ThemeTokens) -> El {
    if selected {
        row_el.fill(t.nav_selected).hover(t.nav_selected_hover)
    } else {
        row_el
    }
}
