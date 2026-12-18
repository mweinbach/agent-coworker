//! Menu content: rows, section labels, separators, the muted header line, the search line and
//! the disclosure row. Put them in a [`menu_card`](super::menu_card) (or
//! [`popover_surface`](super::popover_surface)) and open it with [`anchored_menu`] /
//! [`push_context_menu_at`] (modal, window-fitted, Escape / outside-press dismissal, arrow-key focus).

use rune::{Align, El, Icon, Side, TextEdit, Transition, Tx, col, el, icon, row, text};
use rune_kit::{Kit, TextInput};

use super::trailing::{self, Trailing};
use super::{DISABLED_OPACITY, Handler, attach_press, handler, icons};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};

/// A menu row: leading icon, label, optional muted second line, trailing marks.
///
/// ```ignore
/// MenuRow::new("Settings").icon(&SETTINGS).trailing(Trailing::Shortcut("Cmd+,".into()))
///     .on_click(|s| open_settings(s)).build(k, t)
/// MenuRow::new("Agent Coworker").icon(&LAPTOP).selected(true).build(k, t)   // trailing check
/// MenuRow::new("Auto").sublabel("Chooses based on repository").build(k, t)  // two lines
/// MenuRow::new("Edit sidebar…").inset().build(k, t)                         // text aligned with icon rows
/// ```
///
/// Hover and press paint the neutral washes; `selected` adds a trailing check (never an accent
/// fill); `active` holds the pressed wash (its submenu is open); `disabled` dims the row and
/// drops its handler; `danger` turns label and icon to the danger ink.
pub struct MenuRow {
    label: String,
    sublabel: Option<String>,
    icon: Option<&'static Icon>,
    leading: Option<El>,
    inset: bool,
    trailing: Vec<Trailing>,
    selected: Option<bool>,
    active: bool,
    disabled: bool,
    danger: bool,
    help: Option<String>,
    on_click: Option<Handler>,
}

impl MenuRow {
    /// A row labelled `label`.
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            sublabel: None,
            icon: None,
            leading: None,
            inset: false,
            trailing: Vec::new(),
            selected: None,
            active: false,
            disabled: false,
            danger: false,
            help: None,
            on_click: None,
        }
    }

    /// A leading line icon (18 pt, in the label's ink).
    pub fn icon(mut self, glyph: &'static Icon) -> Self {
        self.icon = Some(glyph);
        self
    }

    /// Any leading element (an avatar, a colour swatch) in place of the icon.
    pub fn leading(mut self, e: El) -> Self {
        self.leading = Some(e);
        self
    }

    /// Reserves the icon's space without drawing one, so a text-only row lines up with the icon
    /// rows around it ("Edit sidebar…").
    pub fn inset(mut self) -> Self {
        self.inset = true;
        self
    }

    /// A muted second line under the label; the row grows to the two-line height.
    pub fn sublabel(mut self, s: impl Into<String>) -> Self {
        self.sublabel = Some(s.into());
        self
    }

    /// Adds a trailing mark; call again to add more (they lay out in order).
    pub fn trailing(mut self, mark: Trailing) -> Self {
        self.trailing.push(mark);
        self
    }

    /// Marks the row as a choice: when `true` it shows a trailing check and reads as checked.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self
    }

    /// Holds the pressed wash: the row's submenu is open, or the keyboard highlights it.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Dims the row and makes it inert.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Paints label and icon in the danger ink ("Delete", "Log out" when destructive).
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    /// Tooltip text, also read as the row's description.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Called when the row is pressed.
    pub fn on_click(mut self, f: impl Fn(&mut AppState) + 'static) -> Self {
        self.on_click = Some(handler(f));
        self
    }

    /// Called with the commit's [`Tx`] when the row is pressed.
    pub fn on_click_tx(mut self, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> Self {
        self.on_click = Some(Box::new(f));
        self
    }

    /// Builds the row.
    pub fn build(mut self, k: &Kit, t: &ThemeTokens) -> El {
        let ink = if self.danger { t.danger } else { t.text_base };
        let two_lines = self.sublabel.is_some();
        if let Some(selected) = self.selected {
            self.trailing.push(if selected {
                Trailing::Check
            } else {
                Trailing::El(trailing::empty_check_slot())
            });
        }
        let (marks, words) = trailing::build_all(self.trailing, k, t, ink);

        let mut r = row()
            .role(match self.selected {
                Some(_) => "menuitemradio",
                None => "menuitem",
            })
            .label(self.label.clone())
            .w_full()
            .h(if two_lines {
                layout::MENU_ROW_TWO_LINE_HEIGHT
            } else {
                layout::NAV_ROW_HEIGHT
            })
            .px(layout::ROW_PX)
            .gap(layout::ROW_GAP)
            .center_y()
            .radius(layout::RADIUS_MD);
        if let Some(sel) = self.selected {
            r = r.checked(sel);
        }
        let mut description = words;
        if let Some(sub) = &self.sublabel {
            description = join_words(sub, &description);
        }
        if let Some(h) = &self.help {
            r = r.help(h.clone());
            description = join_words(h, &description);
        }
        r = r.description(description);

        let lead = match (self.leading, self.icon) {
            (Some(e), _) => Some(lead_slot(e)),
            (None, Some(g)) => Some(lead_slot(icon(g, layout::ROW_ICON).color(ink))),
            (None, None) if self.inset => Some(lead_slot(el())),
            _ => None,
        };
        r = r.children(lead);

        let label = text(self.label)
            .key("label")
            .font(t.body)
            .color(ink)
            .truncate();
        r = match self.sublabel {
            Some(sub) => r.child(
                col()
                    .key("lines")
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(label)
                    .child(
                        text(sub)
                            .key("sublabel")
                            .font(t.body)
                            .color(t.text_muted)
                            .truncate(),
                    )
                    .a11y_hidden(),
            ),
            None => r.child(label.grow(1.0).shrink().min_w(0.0).a11y_hidden()),
        };
        r = r.children(marks);

        if self.disabled {
            return r.disabled(true).layer_opacity(DISABLED_OPACITY);
        }
        if self.active {
            r = r.fill(t.pressed);
        }
        let r = k.interactive(r.focusable(true));
        attach_press(r, self.on_click)
    }
}

fn join_words(first: &str, rest: &str) -> String {
    if rest.is_empty() {
        first.to_string()
    } else {
        format!("{first}, {rest}")
    }
}

/// The fixed-width leading slot of menu and nav rows, so labels line up with or without icons.
pub(crate) fn lead_slot(content: El) -> El {
    row()
        .key("lead")
        .size(layout::ROW_ICON, layout::ROW_ICON)
        .center()
        .shrink()
        .child(content)
        .a11y_hidden()
}

/// A quiet, sentence-case group label inside a menu or popover ("Local", "Cloud").
pub fn menu_section_label(_k: &Kit, t: &ThemeTokens, label: impl Into<String>) -> El {
    el().w_full()
        .px(layout::ROW_PX)
        .pt(8.0)
        .pb(4.0)
        .role("heading")
        .child(text(label.into()).font(t.ui_small).color(t.text_muted))
}

/// A hairline between groups of menu rows, aligned with the rows' content.
pub fn menu_separator(t: &ThemeTokens) -> El {
    el().w_full()
        .px(layout::ROW_PX)
        .py(layout::MENU_SEPARATOR_GAP)
        .a11y_hidden()
        .child(el().w_full().h(1.0).fill(t.border_muted))
}

/// A muted, non-interactive line at the top of a menu (the account's email).
pub fn menu_header(_k: &Kit, t: &ThemeTokens, line: impl Into<String>) -> El {
    el().w_full().px(layout::ROW_PX).pt(6.0).pb(4.0).child(
        text(line.into())
            .font(t.body)
            .color(t.text_muted)
            .truncate(),
    )
}

/// The search line at the top of a menu ("Search environments"): an unboxed field with a
/// hairline under it, spanning the card's full width. Pass it as the header of
/// [`menu_card_with_header`](super::surfaces::menu_card_with_header).
pub fn menu_search(
    edit: &TextEdit,
    placeholder: impl Into<String>,
    on_edit: impl Fn(&mut AppState) -> &mut TextEdit + 'static,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let placeholder = placeholder.into();
    menu_search_input(
        TextInput::new(edit)
            .label(placeholder.clone())
            .placeholder(placeholder)
            .on_edit(on_edit),
        None,
        k,
        t,
    )
}

/// [`menu_search`] around a kit `TextInput` the caller configured itself: for a menu whose
/// listbox the field drives (`on_key` for arrows / Return / Escape, `on_change` to reset the
/// highlight), like the model picker. `trailing` sits after the field (a clear button).
pub fn menu_search_input(input: TextInput, trailing: Option<El>, k: &Kit, t: &ThemeTokens) -> El {
    let input = input
        .plain()
        .leading_icon(&icons::SEARCH)
        .text_style(t.body)
        .width(None)
        .build(k)
        .key("menu-search-input")
        .grow(1.0)
        .min_w(0.0);
    let pr = if trailing.is_some() {
        layout::SPACE_SM + 2.0
    } else {
        layout::MENU_PADDING + layout::ROW_PX - layout::FIELD_PX
    };
    row()
        .key("menu-search")
        .w_full()
        .h(layout::MENU_SEARCH_HEIGHT)
        .pl(layout::MENU_PADDING + layout::ROW_PX - layout::FIELD_PX)
        .pr(pr)
        .gap(layout::SPACE_XS)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_muted)
        .child(input)
        .children(trailing)
}

/// Hosts a [`menu_card`](super::menu_card) of `rows` as a popup menu anchored to the element
/// keyed `anchor_key` (its trigger), `gap` points off its `side`: it fits itself inside the
/// window, is modal (a press outside or Escape calls `on_close`; the background is inert), and
/// steps its rows with the arrow keys (a `menu` focus group). Push the result onto the overlay
/// layer, then give it the app's popover motion
/// (`s.motion_tokens().polish_pushed_popover(layer, opens_upward)`). Chain `.w(..)` /
/// `.label(..)` on the result for a wider or named menu.
#[allow(clippy::too_many_arguments)]
pub fn anchored_menu(
    key: impl Into<String>,
    anchor_key: impl Into<String>,
    side: Side,
    align: Align,
    gap: f32,
    rows: Vec<El>,
    on_close: impl Fn(&mut AppState) + 'static,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    super::menu_card(k, t, rows)
        .key(key.into())
        .focus_group()
        .anchored_fit(anchor_key, side, align, gap)
        .modal(true, on_close)
}

/// A non-modal submenu anchored to a row in an open menu. The parent menu owns dismissal and
/// the background scrim; the submenu stays above it and closes through the same app state.
pub fn anchored_submenu(
    key: impl Into<String>,
    anchor_key: impl Into<String>,
    rows: Vec<El>,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    super::menu_card(k, t, rows)
        .key(key.into())
        .focus_group()
        .anchored_fit(anchor_key, Side::Right, Align::Start, 0.0)
}

/// Pushes a point-anchored [`anchored_menu`] at window point (`x`, `y`), where the secondary
/// press landed, as two sibling overlays: a stationary 1×1 anchor retained through the close
/// transition and the menu card itself carrying Cowork's popover transition (so scaling never
/// pivots around `(0, 0)` and shifts the anchor or flips placement mid-flight).
#[allow(clippy::too_many_arguments)]
pub fn push_context_menu_at(
    key: impl Into<String>,
    x: f32,
    y: f32,
    rows: Vec<El>,
    on_close: impl Fn(&mut AppState) + 'static,
    motion: crate::motion::MotionTokens,
    k: &Kit,
    t: &ThemeTokens,
    layer: &mut Vec<El>,
) {
    let key = key.into();
    let anchor_key = format!("{key}-point");
    layer.push(
        el().key(anchor_key.clone())
            .absolute(x, y)
            .size(1.0, 1.0)
            .transition(
                Transition::identity()
                    .springs(motion.popover_pair())
                    .fade_last(0.01),
            )
            .a11y_hidden()
            .inert(),
    );
    layer.push(
        anchored_menu(
            key,
            anchor_key,
            Side::Bottom,
            Align::Start,
            0.0,
            rows,
            on_close,
            k,
            t,
        )
        .transition(motion.popover_menu_transition())
        .motion_intent(motion.overshoot_intent()),
    );
}

/// A disclosure row at the foot of a menu ("Choose environment ⌄"): label and chevron side by
/// side, the pressed wash while the menu it opens is open.
pub fn menu_disclosure_row(
    label: impl Into<String>,
    open: bool,
    on_click: impl Fn(&mut AppState) + 'static,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let label = label.into();
    let mut r = row()
        .role("button")
        .label(label.clone())
        .expanded(open)
        .w_full()
        .h(layout::NAV_ROW_HEIGHT)
        .px(layout::ROW_PX)
        .gap(4.0)
        .center_y()
        .radius(layout::RADIUS_MD)
        .focusable(true)
        .child(
            text(label)
                .key("label")
                .font(t.body)
                .color(t.text_base)
                .a11y_hidden(),
        )
        .child(
            icon(&icons::CHEVRON_DOWN, layout::ICON_SM)
                .key("chevron")
                .color(t.text_muted)
                .a11y_hidden(),
        );
    if open {
        r = r.fill(t.pressed);
    }
    k.interactive(r).on_press(on_click)
}
