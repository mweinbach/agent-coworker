//! Buttons. Views pick a role, not a kit variant:
//!
//! | Constructor | Look | Use for |
//! |---|---|---|
//! | [`secondary_button`] | soft gray fill, no border | the default button ("Open Appearance", "Cancel") |
//! | [`primary_button`] | accent CTA | the one primary action of a view or dialog |
//! | [`ghost_button`] | clear, gray wash on hover | low-emphasis actions in toolbars and rows |
//! | [`quiet_button`] | clear, muted ink | tertiary actions next to content |
//! | [`danger_button`] | soft gray fill, danger ink | destructive actions |
//! | [`LinkButton`] | accent text, no fill | inline links ("What's new", "Learn more") |
//! | [`ToolbarButton`] | 28 pt ghost icon, pressed wash when active | top bar and pane toolbar icons |
//!
//! The text constructors return the kit's [`Button`] preconfigured, so `.icon(..)`,
//! `.control_size(..)` (Regular is 30 pt), `.shortcut(..)`, `.help(..)`, `.expanded(..)`,
//! `.disabled(..)` and `.on_press(..)` all stay available: `secondary_button("Open").on_press(..)
//! .build(k)`.
//!
//! Never reach for `ButtonVariant::Outline`: the kit draws it clear with a hairline ring, which
//! is not the Claude look (and cannot be re-skinned from theme tokens).

use rune::{El, Icon, Tx, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit};

use super::{DISABLED_OPACITY, Handler, attach_press, handler};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};

/// The default button: a soft gray fill with no border (`ButtonVariant::Neutral`).
pub fn secondary_button(label: impl Into<String>) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
}

/// The one primary action: the accent CTA fill (`ButtonVariant::Submit`).
pub fn primary_button(label: impl Into<String>) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
}

/// A clear button that shows the gray wash on hover and holds it while `.expanded(true)`.
pub fn ghost_button(label: impl Into<String>) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
}

/// A clear button in muted ink, for tertiary actions beside content.
pub fn quiet_button(label: impl Into<String>) -> Button {
    Button::new(label)
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
}

/// A destructive action: the soft gray fill with danger ink (`ButtonVariant::Danger`).
pub fn danger_button(label: impl Into<String>) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Danger)
        .control_size(ControlSize::Regular)
}

/// A small disclosure button ("Advanced ›", "Show"): a chevron before the label that turns down
/// while `open` (with the kit's disclosure spring), read as expanded. `quiet` draws it as a
/// [`ghost_button`], otherwise as the filled [`secondary_button`]. Chain `.on_press(..)` and
/// `.build(k)` like any kit button.
pub fn disclosure_button(label: impl Into<String>, open: bool, quiet: bool, k: &Kit) -> Button {
    let label = label.into();
    let visible_label = label.clone();
    let motion = k.motion.disclosure;
    let base = if quiet {
        ghost_button(label)
    } else {
        secondary_button(label)
    };
    base.control_size(ControlSize::Small)
        .expanded(open)
        .label_with(move |font, ink| {
            row()
                .items_center()
                .gap(6.0)
                .child(
                    crate::views::disclosure_chevron(
                        &super::icons::CHEVRON_RIGHT,
                        open,
                        14.0,
                        motion,
                    )
                    .color(ink),
                )
                .child(text(visible_label).font(font).color(ink))
        })
}

/// An inline text link in the accent ink ("What's new", "Learn more"): no fill at rest, a
/// faint wash under the pointer.
pub struct LinkButton {
    label: String,
    help: Option<String>,
    disabled: bool,
    on_click: Option<Handler>,
}

impl LinkButton {
    /// A link labelled `label`.
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            help: None,
            disabled: false,
            on_click: None,
        }
    }

    /// Tooltip text, also read as the description.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Dims the link and makes it inert.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Called when the link is pressed.
    pub fn on_click(mut self, f: impl Fn(&mut AppState) + 'static) -> Self {
        self.on_click = Some(handler(f));
        self
    }

    /// Called with the commit's [`Tx`] when the link is pressed.
    pub fn on_click_tx(mut self, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> Self {
        self.on_click = Some(Box::new(f));
        self
    }

    /// Builds the link.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let mut e = row()
            .role("button")
            .label(self.label.clone())
            .h(layout::BUTTON_HEIGHT)
            .px(6.0)
            .center()
            .radius(layout::RADIUS_SM)
            .focusable(!self.disabled)
            .child(
                text(self.label)
                    .key("label")
                    .font(t.body)
                    .color(t.accent)
                    .a11y_hidden(),
            );
        if let Some(h) = self.help {
            e = e.help(h.clone()).description(h);
        }
        if self.disabled {
            return e.disabled(true).layer_opacity(DISABLED_OPACITY);
        }
        attach_press(k.interactive(e), self.on_click)
    }
}

/// A toolbar icon button: a 28 pt square ghost button with an 18 pt glyph in the base ink. It
/// holds the pressed wash while `active` (its pane is shown, its popover is open).
///
/// ```ignore
/// ToolbarButton::new(&FOLDER, "Files").toggled(files_open).on_click(..).build(k, t)
/// ToolbarButton::new(&MORE, "More actions").open(menu_open).on_click(..).build(k, t)
/// ```
pub struct ToolbarButton {
    glyph: &'static Icon,
    label: String,
    help: Option<String>,
    shortcut: Option<String>,
    toggled: Option<bool>,
    open: Option<bool>,
    muted: bool,
    disabled: bool,
    on_click: Option<Handler>,
}

impl ToolbarButton {
    /// A button drawing `glyph`, named `label` for assistive technology and the tooltip.
    pub fn new(glyph: &'static Icon, label: impl Into<String>) -> Self {
        Self {
            glyph,
            label: label.into(),
            help: None,
            shortcut: None,
            toggled: None,
            open: None,
            muted: false,
            disabled: false,
            on_click: None,
        }
    }

    /// Tooltip text in place of the label.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// A shortcut appended to the tooltip (`"cmd+b"` → `⌘B`).
    pub fn shortcut(mut self, s: impl Into<String>) -> Self {
        self.shortcut = Some(s.into());
        self
    }

    /// A toggle (a pane shown or hidden): the pressed wash while on, read as pressed.
    pub fn toggled(mut self, on: bool) -> Self {
        self.toggled = Some(on);
        self
    }

    /// The trigger of a menu or popover: the pressed wash while open, read as expanded.
    pub fn open(mut self, open: bool) -> Self {
        self.open = Some(open);
        self
    }

    /// Muted glyph ink for secondary toolbar icons.
    pub fn muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }

    /// Dims the button and makes it inert.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Called when the button is pressed.
    pub fn on_click(mut self, f: impl Fn(&mut AppState) + 'static) -> Self {
        self.on_click = Some(handler(f));
        self
    }

    /// Called with the commit's [`Tx`] when the button is pressed.
    pub fn on_click_tx(mut self, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> Self {
        self.on_click = Some(Box::new(f));
        self
    }

    /// Builds the button.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let mut b = IconButton::new(self.glyph)
            .variant(if self.muted {
                IconButtonVariant::GhostMuted
            } else {
                IconButtonVariant::Ghost
            })
            .control_size(ControlSize::Large)
            .label(self.label)
            .disabled(self.disabled);
        if let Some(h) = self.help {
            b = b.help(h);
        }
        if let Some(s) = self.shortcut {
            b = b.shortcut(s);
        }
        if let Some(open) = self.open {
            b = b.expanded(open);
        }
        if let Some(h) = self.on_click {
            b = b.on_press_tx(move |s: &mut AppState, tx: &mut Tx| h(s, tx));
        }
        let mut e = b.build(k);
        if let Some(on) = self.toggled {
            e = e.checked(on);
            if on && !self.disabled {
                e = e.fill(t.pressed);
            }
        }
        e
    }
}
