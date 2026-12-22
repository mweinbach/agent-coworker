//! The open forms of a macro: what a person typed and moved that the macro does not know yet, and
//! how each click and key gets to it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cowork_office::sheets::vba::designer::{ControlKind, MultiSelect, Range};
use cowork_office::sheets::vba::{Act, Action, FormView, Mouse, PartView, Press};
use rune::{Drag, Key, KeyEvent, Mods, Pixels, TextEdit, Tx};

use super::engine::Decoded;
use super::live::form_due;
use super::run::go_on;
use crate::state::AppState;
#[cfg(test)]
use crate::views::preview::sheet::SheetView;
use crate::views::preview::sheet::{INPUT, view, view_mut};

/// How many points of the window a point of a form takes. Text in forms is small, so this is more
/// than in Excel.
pub(super) const SCALE: f32 = 1.5;

const SHIFT: i16 = 1;
const CONTROL: i16 = 2;
const ALT: i16 = 4;

/// How long a button is held before it steps again, and how often it does then.
const HOLD: Duration = Duration::from_millis(400);
const AGAIN: Duration = Duration::from_millis(50);

/// A button of a spin button or a scroll bar that is held down.
#[derive(Clone)]
struct Held {
    form: u32,
    control: u32,
    is_up: bool,
    next: Instant,
}

#[derive(Default)]
pub(in crate::views::preview::sheet) struct Forms {
    /// From back to front.
    pub(super) open: Vec<OpenForm>,
    /// The number of the last action, and of the last one that the macro answered.
    number: u64,
    seen: u64,
    /// The last move of the pointer or of a thumb. The next one waits until this was answered.
    moving: u64,
    held: Option<Held>,
    pictures: Vec<(Arc<[u8]>, Option<Pixels>)>,
    /// Rows to bring into view, each with its list.
    reveals: Vec<(String, String)>,
    /// Where the spreadsheet is in the window, which forms open in the middle of.
    pub(in crate::views::preview::sheet) room: [f32; 4],
}

/// The text of a control while a person types in it.
struct Field {
    edit: TextEdit,
    /// The last action about it.
    sent: u64,
    /// The selection that the macro knows, as the start and the length in its characters.
    known: (usize, usize),
}

pub(super) struct OpenForm {
    pub view: FormView,
    /// How far it is from the middle of the spreadsheet.
    pub moved: (f32, f32),
    /// The place that the macro knows, in points of the form.
    place: (f32, f32),
    grab: Option<(f32, f32)>,
    fields: HashMap<u32, Field>,
    /// The combo box whose list is open.
    pub list: Option<u32>,
    /// The control that has the keyboard in the window.
    focused: Option<u32>,
}

pub(super) fn form_key(form: u32) -> String {
    format!("macro-form-{form}")
}

pub(super) fn part_key(form: u32, control: u32) -> String {
    format!("macro-form-{form}-{control}")
}

pub(super) fn row_key(form: u32, control: u32, row: usize) -> String {
    format!("macro-form-{form}-{control}-row-{row}")
}

/// A control of the form in front by its name, with its key.
#[cfg(test)]
pub(in crate::views::preview::sheet) fn form_part<'a>(
    v: &'a SheetView,
    name: &str,
) -> Option<(String, &'a PartView)> {
    let form = &v.live.forms.open.last()?.view;
    let part = form.named(name)?;
    Some((part_key(form.id, part.id), part))
}

/// Whether a person types into a control.
pub(super) fn is_typed(kind: &ControlKind) -> bool {
    match kind {
        ControlKind::TextBox(_) => true,
        ControlKind::ComboBox(list) => !list.is_drop_down_list,
        _ => false,
    }
}

/// A line ends with two characters in a form, and with one in a field of this app.
fn to_field(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn from_field(text: &str) -> String {
    text.replace('\n', "\r\n")
}

/// The place in the text of a field for one that is counted in the characters of the form.
fn field_place(text: &str, count: usize) -> usize {
    let mut letters = text.chars().peekable();
    let mut place = 0;
    for _ in 0..count {
        match letters.next() {
            Some('\r') if letters.peek() == Some(&'\n') => {}
            Some(letter) => place += letter.len_utf8(),
            None => break,
        }
    }
    place
}

/// The other way around.
fn form_place(text: &str, place: usize) -> usize {
    let mut letters = text.chars().peekable();
    let (mut count, mut passed) = (0, 0);
    while passed < place {
        match letters.next() {
            Some('\r') if letters.peek() == Some(&'\n') => {}
            Some(letter) => passed += letter.len_utf8(),
            None => break,
        }
        count += 1;
    }
    count
}

impl Field {
    fn new(part: &PartView) -> Self {
        let mut field = Self {
            edit: TextEdit::default(),
            sent: 0,
            known: part.selection,
        };
        field.take(part);
        field
    }

    /// Shows the text and the selection that the macro has.
    fn take(&mut self, part: &PartView) {
        let text = &part.control.value;
        let is_focused = self.edit.focused;
        self.edit = TextEdit::new(to_field(text));
        self.edit.focused = is_focused;
        let (start, length) = part.selection;
        self.edit
            .set_selection(field_place(text, start), field_place(text, start + length));
        self.known = part.selection;
    }

    /// The selection as the macro counts it in `text`, which is what the field shows.
    fn selection(&self, text: &str) -> (usize, usize) {
        let (start, end) = self.edit.range();
        let start = form_place(text, start);
        (start, form_place(text, end).saturating_sub(start))
    }
}

impl OpenForm {
    fn new(view: FormView) -> Self {
        Self {
            place: (view.form.left, view.form.top),
            view,
            moved: (0.0, 0.0),
            grab: None,
            fields: HashMap::new(),
            list: None,
            focused: None,
        }
    }

    pub fn field(&self, control: u32) -> Option<&TextEdit> {
        Some(&self.fields.get(&control)?.edit)
    }

    /// Takes over what the macro changed, and keeps what was typed since then.
    fn update(&mut self, view: FormView, seen: u64) {
        let place = (view.form.left, view.form.top);
        if self.place != place && self.grab.is_none() {
            self.moved.0 += (place.0 - self.place.0) * SCALE;
            self.moved.1 += (place.1 - self.place.1) * SCALE;
            self.place = place;
        }
        for part in &view.parts {
            if !is_typed(&part.control.kind) {
                continue;
            }
            let Some(field) = self.fields.get_mut(&part.id) else {
                self.fields.insert(part.id, Field::new(part));
                continue;
            };
            let is_same = field.edit.text == to_field(&part.control.value);
            if field.sent <= seen && (!is_same || field.known != part.selection) {
                field.take(part);
            }
        }
        self.fields.retain(|id, _| view.part(*id).is_some());
        self.list = self.list.filter(|id| view.part(*id).is_some());
        self.view = view;
    }

    fn focus_key(&self) -> String {
        match self.view.focus {
            Some(control) => part_key(self.view.id, control),
            None => form_key(self.view.id),
        }
    }
}

impl Forms {
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    fn get_mut(&mut self, form: u32) -> Option<&mut OpenForm> {
        self.open.iter_mut().find(|f| f.view.id == form)
    }

    /// The key of what gets the keyboard back after something else had it.
    pub fn focus(&self) -> Option<String> {
        let form = self.open.last()?;
        Some(form.focus_key())
    }

    /// The number of the form in front.
    #[cfg(test)]
    pub fn front(&self) -> Option<u32> {
        Some(self.open.last()?.view.id)
    }

    pub fn picture(&self, bytes: &Arc<[u8]>) -> Option<&Pixels> {
        let mut pictures = self.pictures.iter();
        pictures.find(|p| Arc::ptr_eq(&p.0, bytes))?.1.as_ref()
    }

    pub fn take_reveals(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.reveals)
    }

    /// Shows the forms as they are now. Returns the key of what gets the keyboard.
    pub fn update(
        &mut self,
        forms: Vec<FormView>,
        seen: u64,
        pictures: Vec<Decoded>,
    ) -> Option<String> {
        self.seen = self.seen.max(seen);
        self.pictures.extend(pictures.into_iter().map(|p| {
            let image = p.image;
            let image = image.map(|i| Pixels::from_rgba(i.width, i.height, i.rgba));
            (p.bytes, image)
        }));
        let had_forms = !self.open.is_empty();
        self.open
            .retain(|open| forms.iter().any(|view| view.id == open.view.id));
        let mut focus = None;
        for view in forms {
            let id = view.id;
            let is_new = self.get_mut(id).is_none();
            if is_new {
                self.open.push(OpenForm::new(view.clone()));
            }
            for part in &view.parts {
                let old = self.get_mut(id).and_then(|f| f.view.part(part.id));
                if let Some(row) = part.row
                    && matches!(part.control.kind, ControlKind::ListBox(_))
                    && (is_new || old.is_some_and(|old| old.row != part.row))
                {
                    let list = part_key(id, part.id);
                    self.reveals.push((list, row_key(id, part.id, row)));
                }
            }
            let Some(open) = self.get_mut(id) else {
                continue;
            };
            open.update(view, seen);
            let is_elsewhere = open.focused != open.view.focus;
            let has_keyboard = open.focused.is_some() || open.view.is_modal;
            if is_new || is_elsewhere && has_keyboard {
                focus = Some(open.focus_key());
            }
        }
        if self.open.is_empty() && had_forms {
            focus = Some(INPUT.to_owned());
        }
        focus
    }
}

fn form(s: &AppState, form: u32) -> Option<&OpenForm> {
    let mut open = view(s)?.live.forms.open.iter();
    open.find(|f| f.view.id == form)
}

fn form_mut(s: &mut AppState, form: u32) -> Option<&mut OpenForm> {
    view_mut(s)?.live.forms.get_mut(form)
}

/// The text of a control, for its field.
pub(super) fn field_mut(s: &mut AppState, form: u32, control: u32) -> Option<&mut TextEdit> {
    // The field can only move its caret here, so this is not `view_mut`.
    let forms = &mut s.preview_ui.sheet.as_deref_mut()?.live.forms;
    Some(&mut forms.get_mut(form)?.fields.get_mut(&control)?.edit)
}

/// Tells the macro what a person did. Returns the number of the action.
pub(super) fn act(s: &mut AppState, form: u32, control: Option<u32>, act: Act) -> u64 {
    let Some(v) = view_mut(s) else { return 0 };
    let forms = &mut v.live.forms;
    forms.number += 1;
    let number = forms.number;
    let action = Action {
        number,
        form,
        control,
        act,
    };
    if let (Some(run), Some(engine)) = (&mut v.live.run, &v.live.engine) {
        engine.act(action);
        run.goes_on();
    } else {
        v.live.next.push_back(form_due(action));
        go_on(s);
    }
    number
}

/// Opens a page of the form in front, for a picture of it.
pub(super) fn open_tab(s: &mut AppState, pages: &str, tab: usize) {
    let form = view(s).and_then(|v| v.live.forms.open.last());
    let found = form.and_then(|f| Some((f.view.id, f.view.named(pages)?.id)));
    if let Some((form, control)) = found {
        act(s, form, Some(control), Act::Tab(tab));
    }
}

/// The person typed into a control.
pub(super) fn typed(s: &mut AppState, form: u32, control: u32) {
    let field = form_mut(s, form).and_then(|f| f.fields.get(&control));
    let Some(field) = field else { return };
    let text = from_field(&field.edit.text);
    let (start, length) = field.selection(&text);
    let number = act(
        s,
        form,
        Some(control),
        Act::Text {
            text,
            start,
            length,
        },
    );
    if let Some(field) = form_mut(s, form).and_then(|f| f.fields.get_mut(&control)) {
        field.sent = number;
        field.known = (start, length);
    }
}

/// Tells the macro what is selected in a text before it gets a key for it.
fn select(s: &mut AppState, form: u32, control: u32) {
    let Some(open) = form_mut(s, form) else {
        return;
    };
    let (Some(part), Some(field)) = (open.view.part(control), open.fields.get(&control)) else {
        return;
    };
    let (start, length) = if field.edit.text == to_field(&part.control.value) {
        field.selection(&part.control.value)
    } else {
        field.selection(&from_field(&field.edit.text))
    };
    if (start, length) == field.known {
        return;
    }
    let number = act(s, form, Some(control), Act::Select { start, length });
    if let Some(field) = form_mut(s, form).and_then(|f| f.fields.get_mut(&control)) {
        field.sent = number;
        field.known = (start, length);
    }
}

/// A control got the keyboard, or lost it.
pub(super) fn focused(s: &mut AppState, id: u32, control: Option<u32>, is_on: bool) {
    let Some(v) = view_mut(s) else { return };
    let open = &mut v.live.forms.open;
    let Some(at) = open.iter().position(|f| f.view.id == id) else {
        return;
    };
    if !is_on {
        if open[at].focused == control {
            open[at].focused = None;
        }
        return;
    }
    let mut form = open.remove(at);
    form.focused = control;
    let is_known = control.is_none() || form.view.focus == control;
    // What is in use is in front, but never over a form that has to be answered first.
    let front = if form.view.is_modal {
        open.len()
    } else {
        let modal = open.iter().position(|f| f.view.is_modal);
        modal.unwrap_or(open.len())
    };
    open.insert(front, form);
    if !is_known {
        act(s, id, control, Act::Focus);
    }
}

fn shift_of(mods: Mods) -> i16 {
    let mut shift = 0;
    for (is_held, number) in [
        (mods.shift, SHIFT),
        (mods.ctrl || mods.cmd, CONTROL),
        (mods.alt, ALT),
    ] {
        if is_held {
            shift += number;
        }
    }
    shift
}

/// The number that Windows has for the key that types a letter on a usual keyboard.
fn letter_code(letter: char) -> i32 {
    match letter {
        'a'..='z' | 'A'..='Z' => letter.to_ascii_uppercase() as i32,
        '0'..='9' | ' ' => letter as i32,
        ')' => 48,
        '!' => 49,
        '@' => 50,
        '#' => 51,
        '$' => 52,
        '%' => 53,
        '^' => 54,
        '&' => 55,
        '*' => 56,
        '(' => 57,
        ';' | ':' => 186,
        '=' | '+' => 187,
        ',' | '<' => 188,
        '-' | '_' => 189,
        '.' | '>' => 190,
        '/' | '?' => 191,
        '`' | '~' => 192,
        '[' | '{' => 219,
        '\\' | '|' => 220,
        ']' | '}' => 221,
        '\'' | '"' => 222,
        // Windows says this for letters that no key types alone.
        _ => 231,
    }
}

fn press_of(ev: &KeyEvent) -> Option<Press> {
    let mut letter = None;
    let code = match &ev.key {
        Key::Backspace => 8,
        Key::Tab => 9,
        Key::Enter => 13,
        Key::Escape => 27,
        Key::PageUp => 33,
        Key::PageDown => 34,
        Key::End => 35,
        Key::Home => 36,
        Key::Left => 37,
        Key::Up => 38,
        Key::Right => 39,
        Key::Down => 40,
        Key::Insert => 45,
        Key::Delete => 46,
        Key::Function(number @ 1..=24) => 111 + i32::from(*number),
        Key::Command(letter) => letter_code(*letter),
        Key::Text(text) => {
            let mut letters = text.chars();
            letter = letters.next().filter(|_| letters.next().is_none());
            letter_code(letter?)
        }
        _ => return None,
    };
    Some(Press {
        code,
        shift: shift_of(ev.mods),
        letter,
    })
}

/// The letter of a control that Alt and this key stand for.
fn alt_letter(form: &FormView, ev: &KeyEvent, tx: &Tx) -> Option<char> {
    if !ev.mods.alt {
        return None;
    }
    // Alt types other letters on a Mac, so the key itself counts.
    let base = tx.key_base();
    let typed = match &ev.key {
        Key::Text(text) => text.chars().next(),
        Key::Command(letter) => Some(*letter),
        _ => return None,
    };
    let is_there = |letter: &char| {
        let is_it = |own: char| own.to_lowercase().eq(letter.to_lowercase());
        let mut parts = form.parts.iter();
        parts.any(|p| p.control.accelerator.is_some_and(is_it))
    };
    base.filter(is_there).or(typed.filter(is_there))
}

/// Gives a key to a form. False when it stays with the field that is typed in.
pub(super) fn key(s: &mut AppState, id: u32, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(open) = form(s, id) else {
        return false;
    };
    if let Some(letter) = alt_letter(&open.view, ev, tx) {
        act(s, id, None, Act::Letter(letter));
        return true;
    }
    let Some(press) = press_of(ev) else {
        return false;
    };
    let control = open.focused.or(open.view.focus);
    let part = control.and_then(|c| open.view.part(c));
    let wants = part.is_none_or(|p| p.wants_keys);
    let field = part.filter(|p| is_typed(&p.control.kind));
    let is_combo = field.is_some_and(|p| matches!(p.control.kind, ControlKind::ComboBox(_)));
    let is_command = ev.mods.cmd || matches!(ev.key, Key::Command(_));
    let goes_to_macro = matches!(ev.key, Key::Tab | Key::Enter | Key::Escape)
        || is_combo && matches!(ev.key, Key::Up | Key::Down);
    if let (Some(control), Some(_)) = (control, field) {
        // Copying and the like, and keys for words, are between the person and the field.
        let is_own = is_command || ev.mods.alt && press.letter.is_none();
        if !goes_to_macro && (is_own || !wants) {
            return false;
        }
        select(s, id, control);
        act(s, id, Some(control), Act::Key(press.clone()));
        // The macro can change or refuse a letter, so it puts it into the text.
        let is_put = press.letter.is_some() || matches!(ev.key, Key::Backspace | Key::Delete);
        return goes_to_macro || is_put;
    }
    if is_command && !wants {
        return false;
    }
    act(s, id, control, Act::Key(press));
    true
}

/// A press of a control that does not take the keyboard gives it back to the one that had it.
pub(super) fn press(s: &mut AppState, form_id: u32, control: Option<u32>, tx: &mut Tx) {
    act(s, form_id, control, Act::Click);
    let open = form(s, form_id);
    if let Some(open) = open.filter(|f| f.focused.is_none()) {
        tx.focus(open.focus_key(), false);
    }
}

pub(super) fn mouse(
    s: &mut AppState,
    form: u32,
    control: Option<u32>,
    what: Mouse,
    (button, mods): (i16, Mods),
    (x, y): (f32, f32),
) {
    let is_move = what == Mouse::Move;
    let Some(v) = view(s) else { return };
    if is_move && v.live.forms.moving > v.live.forms.seen {
        return;
    }
    let done = Act::Mouse {
        what,
        button,
        shift: shift_of(mods),
        x: x / SCALE,
        y: y / SCALE,
    };
    let number = act(s, form, control, done);
    if let Some(v) = view_mut(s).filter(|_| is_move) {
        v.live.forms.moving = number;
    }
}

/// Moves the thumb of a scroll bar.
pub(super) fn slide(s: &mut AppState, form: u32, control: u32, value: i32, is_moving: bool) {
    let Some(v) = view(s) else { return };
    if is_moving && v.live.forms.moving > v.live.forms.seen {
        return;
    }
    let number = act(s, form, Some(control), Act::Slide { value, is_moving });
    if let Some(v) = view_mut(s) {
        v.live.forms.moving = number;
    }
}

/// Moves the window of a form.
pub(super) fn drag(s: &mut AppState, id: u32, d: &Drag) {
    let limit = s.shell_ui.viewport_width;
    let Some(v) = view_mut(s) else { return };
    let room = v.live.forms.room;
    let Some(form) = v.live.forms.get_mut(id) else {
        return;
    };
    let from = *form.grab.get_or_insert(form.moved);
    form.moved = if d.cancelled() {
        from
    } else {
        // The title stays in reach.
        let x = limit.max(room[2]) / 2.0;
        (
            (from.0 + d.dx).clamp(-x, x),
            (from.1 + d.dy).clamp(-room[3] / 2.0, room[3] / 2.0),
        )
    };
    if d.phase != rune::Phase::Up {
        return;
    }
    form.grab = None;
    let (x, y) = (form.moved.0 - from.0, form.moved.1 - from.1);
    if (x, y) == (0.0, 0.0) {
        return;
    }
    form.place = (form.place.0 + x / SCALE, form.place.1 + y / SCALE);
    let (left, top) = form.place;
    act(s, id, None, Act::Move { left, top });
}

/// The settings of a scroll bar as they are now.
pub(super) fn range_of(s: &AppState, (id, control): (u32, u32)) -> Option<Range> {
    match &form(s, id)?.view.part(control)?.control.kind {
        ControlKind::ScrollBar(range) => Some(range.clone()),
        _ => None,
    }
}

/// Steps a value once, and again while the button is held.
pub(super) fn hold(s: &mut AppState, form: u32, control: u32, is_up: bool, tx: &mut Tx) {
    act(s, form, Some(control), Act::Step { is_up });
    if let Some(v) = view_mut(s) {
        v.live.forms.held = Some(Held {
            form,
            control,
            is_up,
            next: Instant::now() + HOLD,
        });
    }
    tx.wake_after(HOLD);
}

pub(super) fn let_go(s: &mut AppState) {
    if let Some(v) = view_mut(s) {
        v.live.forms.held = None;
    }
}

/// Goes on with a button that is held.
pub(super) fn step_held(s: &mut AppState, tx: &mut Tx) {
    let forms = view(s).map(|v| &v.live.forms);
    let Some(held) = forms.and_then(|f| f.held.clone()) else {
        return;
    };
    let is_answered = forms.is_some_and(|f| f.seen >= f.number);
    let wait = held.next.saturating_duration_since(Instant::now());
    if !wait.is_zero() || !is_answered {
        tx.wake_after(wait.max(AGAIN));
        return;
    }
    let Held {
        form,
        control,
        is_up,
        ..
    } = held;
    act(s, form, Some(control), Act::Step { is_up });
    if let Some(held) = view_mut(s).and_then(|v| v.live.forms.held.as_mut()) {
        held.next = Instant::now() + AGAIN;
    }
    tx.wake_after(AGAIN);
}

pub(super) fn open_list(s: &mut AppState, form: u32, control: u32) {
    act(s, form, Some(control), Act::Open);
    if let Some(open) = form_mut(s, form) {
        open.list = Some(control);
    }
}

pub(super) fn close_list(s: &mut AppState, form: u32) {
    if let Some(open) = form_mut(s, form) {
        open.list = None;
    }
}

/// Chooses a row of a list with a click.
pub(super) fn press_row(s: &mut AppState, id: u32, control: u32, row: usize, tx: &mut Tx) {
    let part = form(s, id).and_then(|f| f.view.part(control));
    let Some(part) = part else { return };
    let ControlKind::ListBox(list) = &part.control.kind else {
        close_list(s, id);
        act(s, id, Some(control), Act::Choose(Some(row)));
        tx.focus(part_key(id, control), false);
        return;
    };
    let mods = tx.mods();
    let is_on = |row: usize| part.chosen.get(row).copied().unwrap_or(false);
    let count = part.rows.len();
    let rows: Vec<usize> = match list.multi_select {
        MultiSelect::Single => {
            act(s, id, Some(control), Act::Choose(Some(row)));
            return;
        }
        MultiSelect::Extended if mods.shift => {
            let from = part.row.unwrap_or(row);
            (from.min(row)..=from.max(row)).collect()
        }
        MultiSelect::Extended if !mods.cmd => vec![row],
        _ => (0..count).filter(|r| is_on(*r) != (*r == row)).collect(),
    };
    act(s, id, Some(control), Act::ChooseMany { rows, row });
}
