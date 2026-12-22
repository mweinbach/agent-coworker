//! Filled fields: text and search fields, the same chrome around a preconfigured kit input or
//! text area, select triggers and kit selects. Borderless soft fill at rest, a focus ring (and
//! the plain input fill) while focused, a gray wash under the pointer.

use rune::{El, Icon, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{Kit, Placement, Select, SelectAppearance, TextArea, TextInput};

use super::{DISABLED_OPACITY, Handler, attach_press, handler, icons};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};

type EditAccess = Box<dyn Fn(&mut AppState) -> &mut TextEdit>;

/// A filled single-line text field (Claude's "Branch prefix" input, the settings nav search).
/// Wraps the kit's `TextInput` in its plain form, so editing, IME, selection, clear button and
/// submit behave exactly as the kit's.
///
/// ```ignore
/// FilledField::new(&s.branch_prefix_edit).label("Branch prefix").placeholder("claude")
///     .on_edit(|s| &mut s.branch_prefix_edit).build(k, t)
/// search_field(&s.filter_edit, "Search").on_edit(|s| &mut s.filter_edit)
///     .on_clear(|s, _| s.filter_edit = TextEdit::default()).build(k, t)
/// ```
pub struct FilledField<'a> {
    edit: &'a TextEdit,
    label: Option<String>,
    placeholder: String,
    leading: Option<&'static Icon>,
    width: Option<f32>,
    disabled: bool,
    invalid: bool,
    on_edit: Option<EditAccess>,
    on_submit: Option<Handler>,
    on_clear: Option<Handler>,
}

impl<'a> FilledField<'a> {
    /// A field bound to `edit` (read for its text and focus; route edits with `on_edit`).
    pub fn new(edit: &'a TextEdit) -> Self {
        Self {
            edit,
            label: None,
            placeholder: String::new(),
            leading: None,
            width: None,
            disabled: false,
            invalid: false,
            on_edit: None,
            on_submit: None,
            on_clear: None,
        }
    }

    /// The accessible name (defaults to the placeholder).
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Faint text shown while the field is empty.
    pub fn placeholder(mut self, p: impl Into<String>) -> Self {
        self.placeholder = p.into();
        self
    }

    /// A muted leading glyph (a magnifier for search).
    pub fn leading_icon(mut self, glyph: &'static Icon) -> Self {
        self.leading = Some(glyph);
        self
    }

    /// A fixed width; the field fills its parent otherwise.
    pub fn width(mut self, w: f32) -> Self {
        self.width = Some(w);
        self
    }

    /// Dims the field and makes it inert.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Paints the ring in the danger ink.
    pub fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }

    /// Finds the field's `TextEdit` in the app state so typing updates it.
    pub fn on_edit(mut self, f: impl Fn(&mut AppState) -> &mut TextEdit + 'static) -> Self {
        self.on_edit = Some(Box::new(f));
        self
    }

    /// Called on Return.
    pub fn on_submit(mut self, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> Self {
        self.on_submit = Some(Box::new(f));
        self
    }

    /// Shows a clear button while the field has text; `f` empties it.
    pub fn on_clear(mut self, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> Self {
        self.on_clear = Some(Box::new(f));
        self
    }

    /// Builds the field.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let label = self.label.unwrap_or_else(|| self.placeholder.clone());
        let mut input = TextInput::new(self.edit)
            .label(label)
            .placeholder(self.placeholder);
        if let Some(g) = self.leading {
            input = input.leading_icon(g);
        }
        if let Some(f) = self.on_edit {
            input = input.on_edit(move |s: &mut AppState| f(s));
        }
        if let Some(f) = self.on_submit {
            input = input.on_submit(move |s: &mut AppState, tx: &mut Tx| f(s, tx));
        }
        if let Some(f) = self.on_clear
            && !self.edit.text.is_empty()
        {
            input = input
                .clear_button()
                .on_action(move |s: &mut AppState, tx: &mut Tx| f(s, tx));
        }
        FilledInput {
            input,
            focused: self.edit.focused,
            width: self.width,
            disabled: self.disabled,
            invalid: self.invalid,
        }
        .build(k, t)
    }
}

/// The [`FilledField`] chrome around a kit `TextInput` the caller configured itself: for inputs
/// that need what `FilledField` does not route (`secure`/`revealed`, `on_key`, `on_change`,
/// `on_action`, a custom clear button). The input is switched to its plain form, the 14 pt body
/// style and the 32 pt field height; the soft fill, focus ring and hover wash come from here.
///
/// ```ignore
/// FilledInput::new(
///     TextInput::new(&s.api_key_edit).label("API key").secure().on_edit(|s| &mut s.api_key_edit),
///     &s.api_key_edit,
/// )
/// .width(316.0)
/// .build(k, t)
/// ```
pub struct FilledInput {
    input: TextInput,
    focused: bool,
    width: Option<f32>,
    disabled: bool,
    invalid: bool,
}

impl FilledInput {
    /// Wraps `input`, which edits `edit` (read for its focus).
    pub fn new(input: TextInput, edit: &TextEdit) -> Self {
        Self {
            input,
            focused: edit.focused,
            width: None,
            disabled: false,
            invalid: false,
        }
    }

    /// A fixed width; the field fills its parent otherwise.
    pub fn width(mut self, w: f32) -> Self {
        self.width = Some(w);
        self
    }

    /// Dims the input and makes it inert.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Paints the ring in the danger ink.
    pub fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }

    /// Builds the field.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let focused = self.focused && !self.disabled;
        let mut input = self
            .input
            .plain()
            .text_style(t.body)
            .height(layout::FIELD_HEIGHT)
            .width(None)
            .disabled(self.disabled);
        if self.invalid {
            input = input.invalid(true);
        }
        let input = input.build(k);
        let mut field = row()
            .key("filled-field")
            .h(layout::FIELD_HEIGHT)
            .radius(layout::RADIUS_MD)
            .center_y()
            .fill(if focused { t.input_bg } else { t.fill_soft })
            .child(input);
        field = match self.width {
            Some(w) => field.w(w),
            None => field.w_full(),
        };
        if self.invalid {
            field = field.outline(
                layout::FOCUS_RING_WIDTH,
                -layout::FOCUS_RING_WIDTH,
                t.danger,
            );
        } else if focused {
            field = field.outline(
                layout::FOCUS_RING_WIDTH,
                -layout::FOCUS_RING_WIDTH,
                t.focus_ring,
            );
        } else if !self.disabled {
            field = field.hover(t.hover);
        }
        field
    }
}

/// A filled multi-line field: a kit `TextArea` the caller configured (rows, placeholder,
/// handlers) in the plain form, on the soft fill at rest; the input fill and focus ring while
/// `edit` is focused. Fills its parent's width.
pub fn filled_text_area(area: TextArea, edit: &TextEdit, k: &Kit, t: &ThemeTokens) -> El {
    let focused = edit.focused;
    let field = col()
        .key("filled-text-area")
        .w_full()
        .min_w(0.0)
        .radius(layout::RADIUS_MD)
        .fill(if focused { t.input_bg } else { t.fill_soft })
        .child(area.plain().width(None).build(k));
    if focused {
        field.outline(
            layout::FOCUS_RING_WIDTH,
            -layout::FOCUS_RING_WIDTH,
            t.focus_ring,
        )
    } else {
        field.hover(t.hover)
    }
}

/// A [`FilledField`] with a leading magnifier: the settings nav search, a pane's filter field.
pub fn search_field(edit: &TextEdit, placeholder: impl Into<String>) -> FilledField<'_> {
    FilledField::new(edit)
        .placeholder(placeholder)
        .leading_icon(&icons::SEARCH)
}

/// A filled select trigger: the current value and a trailing chevron on the soft fill ("Always
/// do it here ⌄"). Opens the app's own menu or popover through `on_click`; for a kit
/// `rune_kit::Select` (trigger plus listbox) use [`filled_select`].
pub struct SelectTrigger {
    value: Option<String>,
    placeholder: String,
    label: Option<String>,
    leading: Option<&'static Icon>,
    width: Option<f32>,
    open: bool,
    disabled: bool,
    on_click: Option<Handler>,
}

impl SelectTrigger {
    /// A trigger showing `value` (or the placeholder when `None`).
    pub fn new(value: Option<impl Into<String>>) -> Self {
        Self {
            value: value.map(Into::into),
            placeholder: String::new(),
            label: None,
            leading: None,
            width: None,
            open: false,
            disabled: false,
            on_click: None,
        }
    }

    /// Faint text shown while nothing is chosen.
    pub fn placeholder(mut self, p: impl Into<String>) -> Self {
        self.placeholder = p.into();
        self
    }

    /// The accessible name: what it chooses ("Output style").
    pub fn label(mut self, l: impl Into<String>) -> Self {
        self.label = Some(l.into());
        self
    }

    /// A leading glyph before the value.
    pub fn leading_icon(mut self, glyph: &'static Icon) -> Self {
        self.leading = Some(glyph);
        self
    }

    /// A fixed width; the trigger hugs its value otherwise.
    pub fn width(mut self, w: f32) -> Self {
        self.width = Some(w);
        self
    }

    /// Whether its menu is open: the pressed wash, read as expanded.
    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// Dims the trigger and makes it inert.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Called when the trigger is pressed (toggle the menu here).
    pub fn on_click(mut self, f: impl Fn(&mut AppState) + 'static) -> Self {
        self.on_click = Some(handler(f));
        self
    }

    /// Called with the commit's [`Tx`] when the trigger is pressed.
    pub fn on_click_tx(mut self, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> Self {
        self.on_click = Some(Box::new(f));
        self
    }

    /// Builds the trigger. Key it so a popover can anchor to it.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let (shown, ink) = match &self.value {
            Some(v) => (v.clone(), t.text_base),
            None => (self.placeholder.clone(), t.text_faint),
        };
        let name = self
            .label
            .clone()
            .unwrap_or_else(|| self.placeholder.clone());
        let mut e = row()
            .role("combobox")
            .label(name)
            .expanded(self.open)
            .h(layout::FIELD_HEIGHT)
            .pl(layout::FIELD_PX)
            .pr(layout::FIELD_PX - 2.0)
            .gap(8.0)
            .center_y()
            .radius(layout::RADIUS_MD)
            .fill(if self.open { t.pressed } else { t.fill_soft })
            .focusable(!self.disabled);
        if let Some(v) = &self.value {
            e = e.a11y_value(v.clone());
        }
        e = match self.width {
            Some(w) => e.w(w),
            None => e.shrink(),
        };
        if let Some(g) = self.leading {
            e = e.child(icon(g, layout::ICON_SM).color(t.text_muted).a11y_hidden());
        }
        e = e
            .child(
                text(shown)
                    .key("value")
                    .font(t.body)
                    .color(ink)
                    .truncate()
                    .shrink()
                    .min_w(0.0)
                    .a11y_hidden(),
            )
            .child(el().key("spacer").grow(1.0).a11y_hidden())
            .child(
                icon(&icons::CHEVRON_DOWN, layout::ICON_SM)
                    .key("chevron")
                    .color(t.text_muted)
                    .a11y_hidden(),
            );
        if self.disabled {
            return e.disabled(true).layer_opacity(DISABLED_OPACITY);
        }
        attach_press(k.interactive(e), self.on_click)
    }
}

/// Builds a kit `Select` (trigger plus listbox, pushed to `layer`) with the filled field look:
/// soft fill, no ring at rest, the 32 pt field height; its listbox opens with the app's
/// popover motion (`MotionTokens::build_select`, which honours Reduce Motion from `s`). Clones
/// the kit once per call, so build a handful of these per frame, not hundreds.
pub fn filled_select(
    s: &AppState,
    select: Select,
    k: &Kit,
    t: &ThemeTokens,
    layer: &mut Vec<El>,
) -> El {
    let mut fk = k.clone();
    fk.c.bg_base = t.fill_soft;
    fk.elevation = std::mem::take(&mut fk.elevation).with_input(Vec::new());
    s.motion_tokens()
        .build_select(
            select
                .appearance(SelectAppearance::Field)
                .placement(Placement::BottomStart)
                .match_trigger_width(),
            &fk,
            layer,
        )
        .h(layout::FIELD_HEIGHT)
}
