//! What a person does in a form, and the events that follow.

use std::rc::Rc;

use super::super::ast::ProcedureKind;
use super::super::convert::to_long;
use super::super::designer::{ControlKind, MatchEntry, MultiSelect, Range};
use super::super::fault::Res;
use super::super::host::{Button, Message, MessageIcon};
use super::super::machine::Machine;
use super::super::objects::{Content, Object};
use super::super::value::{Type, Value, Variable};
use super::life::BY_PERSON;
use super::{FormState, Piece, Returned, takes_focus};

/// Something that a person did in an open form.
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    /// Counts up, so that the app knows which of its actions the forms it gets include.
    pub number: u64,
    pub form: u32,
    /// Nothing for the form itself.
    pub control: Option<u32>,
    pub act: Act,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    /// The close button of the window.
    Close,
    /// The window was put somewhere else.
    Move {
        left: f32,
        top: f32,
    },
    Focus,
    Click,
    DoubleClick,
    /// The text was changed, and this is the selection in it now, in characters.
    Text {
        text: String,
        start: usize,
        length: usize,
    },
    /// Only the selection in the text changed.
    Select {
        start: usize,
        length: usize,
    },
    /// A row of a list.
    Choose(Option<usize>),
    /// The rows that are on in a list with several choices, and the one that was clicked.
    ChooseMany {
        rows: Vec<usize>,
        row: usize,
    },
    /// The list of a combo box was opened.
    Open,
    /// The thumb of a scroll bar.
    Slide {
        value: i32,
        is_moving: bool,
    },
    /// A button of a spin button: up or right, or the other one.
    Step {
        is_up: bool,
    },
    Tab(usize),
    Key(Press),
    /// A letter together with Alt.
    Letter(char),
    Mouse {
        what: Mouse,
        /// 1 for the left button, 2 for the right one, 4 for the middle one.
        button: i16,
        shift: i16,
        x: f32,
        y: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mouse {
    Down,
    Up,
    Move,
}

/// A key as the events get it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Press {
    /// The number that Windows has for the key.
    pub code: i32,
    /// 1 for Shift, 2 for Control, and 4 for Alt, added up.
    pub shift: i16,
    /// The letter that the key types.
    pub letter: Option<char>,
}

const BACKSPACE: i32 = 8;
const TAB: i32 = 9;
const ENTER: i32 = 13;
const ESCAPE: i32 = 27;
const SPACE: i32 = 32;
const END: i32 = 35;
const HOME: i32 = 36;
const LEFT: i32 = 37;
const UP: i32 = 38;
const RIGHT: i32 = 39;
const DOWN: i32 = 40;
const DELETE: i32 = 46;

fn returned(value: i32, is_truth: bool) -> (Rc<Object>, Rc<Variable>) {
    let object = Object::new(Content::Returned(Returned::new(value, is_truth)));
    let variable = Variable::new(Value::Object(object.clone()), Type::Variant);
    (object, variable)
}

fn answer(object: &Object) -> i32 {
    match &object.content {
        Content::Returned(returned) => returned.number(),
        _ => 0,
    }
}

fn single(value: f32) -> Rc<Variable> {
    Variable::new(Value::Single(value), Type::Single)
}

fn whole(value: i16) -> Rc<Variable> {
    Variable::new(Value::Integer(value), Type::Integer)
}

/// Moves a value by a step, inside its limits. The limits can be the other way around.
fn stepped(range: &Range, step: i32, is_forward: bool) -> i32 {
    let is_up = is_forward == (range.min <= range.max);
    let value = if is_up {
        range.value.saturating_add(step)
    } else {
        range.value.saturating_sub(step)
    };
    value.clamp(range.min.min(range.max), range.min.max(range.max))
}

impl Machine<'_> {
    /// Runs the procedures for an event of a form or of one of its controls.
    pub(super) fn form_event(
        &mut self,
        state: &Rc<FormState>,
        at: Option<u32>,
        event: &str,
        values: &[Rc<Variable>],
    ) -> Res<()> {
        let name = match at {
            Some(at) => state.parts.borrow()[at as usize]
                .control
                .name
                .to_lowercase(),
            None => "userform".to_owned(),
        };
        let own = self
            .module(state.module)
            .procedure(&format!("{name}_{event}"), &[ProcedureKind::Sub]);
        if let (Some(own), Some(owner)) = (own, state.owner()) {
            self.run_handler(state.module, own as u32, Some(owner), values)?;
        }
        let is_source = |object: &Rc<Object>| match &object.content {
            Content::Form(form, Piece::Control(control)) => {
                form.id == state.id && Some(*control) == at
            }
            Content::Instance {
                form: Some(form), ..
            } => form.id == state.id && at.is_none(),
            _ => false,
        };
        for (module, procedure, owner) in self.listeners(event, &is_source)? {
            self.run_handler(module, procedure, owner, values)?;
        }
        Ok(())
    }

    /// Asks the procedures of an event. True when one of them says no.
    fn is_refused(&mut self, state: &Rc<FormState>, at: Option<u32>, event: &str) -> Res<bool> {
        let (object, variable) = returned(0, true);
        let mut values = self.tab_argument(state, at);
        values.push(variable);
        self.form_event(state, at, event, &values)?;
        Ok(answer(&object) != 0)
    }

    /// Events of tabs tell first which tab it is.
    fn tab_argument(&self, state: &FormState, at: Option<u32>) -> Vec<Rc<Variable>> {
        let Some(at) = at else { return Vec::new() };
        let selected = match &state.parts.borrow()[at as usize].control.kind {
            ControlKind::MultiPage(pages) => pages.tabs.selected,
            ControlKind::TabStrip(strip) => strip.look.selected,
            _ => return Vec::new(),
        };
        let index = selected.map_or(-1, |i| i as i32);
        vec![Variable::new(Value::Long(index), Type::Long)]
    }

    /// Runs what a person did. Actions for forms or controls that are gone or turned off by now
    /// are left out.
    pub fn act(&mut self, action: &Action) -> Res<()> {
        self.forms.seen = self.forms.seen.max(action.number);
        self.rest();
        let Some(state) = self.forms.shown(action.form) else {
            return Ok(());
        };
        let state = &state;
        let at = action.control;
        match &action.act {
            Act::Close => return self.unload_form(state, BY_PERSON),
            Act::Move { left, top } => {
                let mut form = state.form.borrow_mut();
                (form.left, form.top) = (*left, *top);
                return Ok(());
            }
            Act::Letter(letter) => return self.press_letter(state, *letter),
            _ => {}
        }
        if let Some(at) = at
            && (at as usize >= state.parts.borrow().len() || !state.can_use(at))
        {
            return Ok(());
        }
        if let Act::Mouse {
            what,
            button,
            shift,
            x,
            y,
        } = &action.act
        {
            let event = match what {
                Mouse::Down => "mousedown",
                Mouse::Up => "mouseup",
                Mouse::Move => "mousemove",
            };
            let mut values = self.tab_argument(state, at);
            values.extend([whole(*button), whole(*shift), single(*x), single(*y)]);
            return self.form_event(state, at, event, &values);
        }
        let Some(at) = at else {
            return match &action.act {
                Act::Click => self.form_event(state, None, "click", &[]),
                Act::DoubleClick => self.is_refused(state, None, "dblclick").map(drop),
                Act::Key(press) => self.press(state, None, press),
                _ => Ok(()),
            };
        };
        if !self.focus_for(state, at)? || !state.is_shown() || !state.can_use(at) {
            return Ok(());
        }
        match &action.act {
            Act::Click => self.click(state, at),
            Act::DoubleClick => self.is_refused(state, Some(at), "dblclick").map(drop),
            Act::Text {
                text,
                start,
                length,
            } => self.type_text(state, at, text, (*start, *length)),
            Act::Select { start, length } => {
                state.parts.borrow_mut()[at as usize].selection = (*start, *length);
                Ok(())
            }
            Act::Choose(row) => self.choose_row(state, at, *row),
            Act::ChooseMany { rows, row } => {
                {
                    let mut parts = state.parts.borrow_mut();
                    let part = &mut parts[at as usize];
                    if part.control.is_locked || !part.has_many() {
                        return Ok(());
                    }
                    part.rows_changed();
                    part.chosen.fill(false);
                    for row in rows {
                        if let Some(chosen) = part.chosen.get_mut(*row) {
                            *chosen = true;
                        }
                    }
                    part.row = Some(*row).filter(|row| *row < part.rows.cells.len());
                    part.is_edited = true;
                }
                self.form_event(state, Some(at), "change", &[])
            }
            Act::Open => self.form_event(state, Some(at), "dropbuttonclick", &[]),
            Act::Slide { value, is_moving } => self.slide(state, at, *value, *is_moving),
            Act::Step { is_up } => self.step_value(state, at, *is_up),
            Act::Tab(tab) => self.open_tab(state, at, *tab),
            Act::Key(press) => self.press(state, Some(at), press),
            _ => Ok(()),
        }
    }

    /// Gives a control the focus when it takes it. False when the one before keeps it.
    fn focus_for(&mut self, state: &Rc<FormState>, at: u32) -> Res<bool> {
        let takes = match &state.parts.borrow()[at as usize].control.kind {
            ControlKind::CommandButton(button) => button.take_focus_on_click,
            kind => takes_focus(kind),
        };
        if takes {
            self.move_focus(state, at)
        } else {
            Ok(true)
        }
    }

    /// Leaves the control with the focus, and goes to another one. False when code said no.
    pub(super) fn move_focus(&mut self, state: &Rc<FormState>, to: u32) -> Res<bool> {
        let from = state.focus.get();
        if from == Some(to) {
            return Ok(true);
        }
        if !state.is_shown() {
            state.focus.set(Some(to));
            return Ok(true);
        }
        let (old, new) = (state.chain(from), state.chain(Some(to)));
        if let Some(from) = from
            && !self.update(state, from)?
        {
            return Ok(false);
        }
        for at in old.iter().filter(|at| !new.contains(at)) {
            if self.is_refused(state, Some(*at), "exit")? {
                return Ok(false);
            }
        }
        state.focus.set(Some(to));
        for at in new.iter().rev().filter(|at| !old.contains(at)) {
            self.form_event(state, Some(*at), "enter", &[])?;
        }
        Ok(true)
    }

    /// Ends the changes of a person to a control, with its events and its cell. False when they
    /// are not accepted.
    fn update(&mut self, state: &Rc<FormState>, at: u32) -> Res<bool> {
        let (is_edited, is_wrong) = {
            let parts = state.parts.borrow();
            let part = &parts[at as usize];
            let is_wrong = part.list().is_some_and(|l| l.match_required)
                && part.row.is_none()
                && !part.control.value.is_empty();
            (part.is_edited, is_wrong)
        };
        if !is_edited {
            return Ok(true);
        }
        if is_wrong {
            let message = Message {
                title: state.form.borrow().caption.clone(),
                text: "Choose something from the list.".into(),
                icon: MessageIcon::Warning,
                buttons: vec![Button::Ok],
                default: 0,
            };
            self.wait(|host| host.show_message(message))?;
            return Ok(false);
        }
        if self.is_refused(state, Some(at), "beforeupdate")? {
            return Ok(false);
        }
        state.parts.borrow_mut()[at as usize].is_edited = false;
        self.write_linked(state, at)?;
        self.form_event(state, Some(at), "afterupdate", &[])?;
        Ok(true)
    }

    /// Writes the value of a control to its cell.
    pub(super) fn write_linked(&mut self, state: &Rc<FormState>, at: u32) -> Res<()> {
        let (source, value) = {
            let parts = state.parts.borrow();
            let part = &parts[at as usize];
            (part.control.control_source.clone(), part.value())
        };
        if source.is_empty() {
            return Ok(());
        }
        if let Value::Object(cell) = self.linked_cell(&source)? {
            self.put_member(&cell, None, &Default::default(), value, false)?;
        }
        Ok(())
    }

    fn click(&mut self, state: &Rc<FormState>, at: u32) -> Res<()> {
        let next = {
            let parts = state.parts.borrow();
            let part = &parts[at as usize];
            let is_on = part.control.value == "1";
            match &part.control.kind {
                _ if part.control.is_locked => return Ok(()),
                ControlKind::OptionButton(_) => Some(Value::Bool(true)),
                ControlKind::CheckBox(choice) | ControlKind::ToggleButton(choice) => {
                    // Off, on, and then neither.
                    Some(match part.control.value.as_str() {
                        "1" if choice.is_triple_state => Value::Null,
                        _ => Value::Bool(!is_on),
                    })
                }
                _ => None,
            }
        };
        let Some(next) = next else {
            return self.form_event(state, Some(at), "click", &[]);
        };
        state.parts.borrow_mut()[at as usize].is_edited = true;
        if self.change_value(state, at, &next)? {
            self.update(state, at)?;
            self.form_event(state, Some(at), "click", &[])?;
        }
        Ok(())
    }

    /// Gives a control a value and tells about the change. True when there was one.
    pub(super) fn change_value(
        &mut self,
        state: &Rc<FormState>,
        at: u32,
        value: &Value,
    ) -> Res<bool> {
        if !state.parts.borrow_mut()[at as usize].put_value(value)? {
            return Ok(false);
        }
        self.form_event(state, Some(at), "change", &[])?;
        // Only one option button of a group can be on.
        let others: Vec<u32> = {
            let parts = state.parts.borrow();
            let part = &parts[at as usize];
            match &part.control.kind {
                ControlKind::OptionButton(own) if part.control.value == "1" => parts
                    .iter()
                    .zip(0..)
                    .filter(|(other, place)| {
                        *place != at
                            && other.parent == part.parent
                            && other.control.value == "1"
                            && matches!(&other.control.kind, ControlKind::OptionButton(o)
                                if o.group_name.eq_ignore_ascii_case(&own.group_name))
                    })
                    .map(|(_, place)| place)
                    .collect(),
                _ => Vec::new(),
            }
        };
        for other in others {
            state.parts.borrow_mut()[other as usize].control.value = "0".into();
            self.form_event(state, Some(other), "change", &[])?;
            self.write_linked(state, other)?;
        }
        Ok(true)
    }

    fn type_text(
        &mut self,
        state: &Rc<FormState>,
        at: u32,
        text: &str,
        selection: (usize, usize),
    ) -> Res<()> {
        let is_full = {
            let mut parts = state.parts.borrow_mut();
            let part = &mut parts[at as usize];
            let old_start = part.selection.0;
            let (limit, goes_on) = match &part.control.kind {
                ControlKind::TextBox(text) => (text.max_length, text.auto_tab),
                ControlKind::ComboBox(list) if !list.is_drop_down_list => (list.max_length, false),
                _ => return Ok(()),
            };
            if part.control.is_locked {
                return Ok(());
            }
            let limit = if limit == 0 {
                usize::MAX
            } else {
                limit as usize
            };
            let mut text: String = text.chars().take(limit).collect();
            let mut count = text.chars().count();
            part.selection = (selection.0.min(count), selection.1.min(count));
            // Deleting does not bring back what was deleted.
            let is_longer = count > old_start;
            if is_longer
                && part.selection == (count, 0)
                && let Some(whole) = part.completed(&text)
            {
                part.selection = (count, whole.chars().count() - count);
                text = whole;
                count += part.selection.1;
            }
            if text == part.control.value {
                return Ok(());
            }
            part.row = part.row_of(&text, true).filter(|_| part.list().is_some());
            part.control.value = text;
            part.is_edited = true;
            goes_on && count == limit
        };
        self.form_event(state, Some(at), "change", &[])?;
        if is_full {
            self.go_to_next(state, true)?;
        }
        Ok(())
    }

    pub(super) fn choose_row(
        &mut self,
        state: &Rc<FormState>,
        at: u32,
        row: Option<usize>,
    ) -> Res<()> {
        let is_new = {
            let mut parts = state.parts.borrow_mut();
            let part = &mut parts[at as usize];
            if part.list().is_none() || part.control.is_locked {
                return Ok(());
            }
            let is_new = part.row != row;
            part.choose(row);
            part.is_edited |= is_new;
            is_new
        };
        if is_new {
            self.form_event(state, Some(at), "change", &[])?;
        }
        self.form_event(state, Some(at), "click", &[])
    }

    fn slide(&mut self, state: &Rc<FormState>, at: u32, value: i32, is_moving: bool) -> Res<()> {
        {
            let mut parts = state.parts.borrow_mut();
            let part = &mut parts[at as usize];
            let (ControlKind::ScrollBar(range) | ControlKind::SpinButton(range)) =
                &mut part.control.kind
            else {
                return Ok(());
            };
            range.value = value.clamp(range.min.min(range.max), range.min.max(range.max));
            part.is_edited = true;
        }
        let event = if is_moving { "scroll" } else { "change" };
        self.form_event(state, Some(at), event, &[])
    }

    fn step_value(&mut self, state: &Rc<FormState>, at: u32, is_up: bool) -> Res<()> {
        let is_new = {
            let mut parts = state.parts.borrow_mut();
            let part = &mut parts[at as usize];
            let (ControlKind::ScrollBar(range) | ControlKind::SpinButton(range)) =
                &mut part.control.kind
            else {
                return Ok(());
            };
            let old = range.value;
            range.value = stepped(range, range.small_change, is_up);
            let is_new = range.value != old;
            part.is_edited |= is_new;
            is_new
        };
        if is_new {
            self.form_event(state, Some(at), "change", &[])?;
        }
        let is_spin = matches!(
            state.parts.borrow()[at as usize].control.kind,
            ControlKind::SpinButton(_)
        );
        if is_spin {
            let event = if is_up { "spinup" } else { "spindown" };
            self.form_event(state, Some(at), event, &[])?;
        }
        Ok(())
    }

    pub(super) fn open_tab(&mut self, state: &Rc<FormState>, at: u32, tab: usize) -> Res<()> {
        let value = Value::Long(tab as i32);
        self.change_value(state, at, &value)?;
        let index = self.tab_argument(state, Some(at));
        self.form_event(state, Some(at), "click", &index)
    }

    /// Goes to the next or previous control in the order of the Tab key.
    fn go_to_next(&mut self, state: &Rc<FormState>, is_forward: bool) -> Res<bool> {
        let order = state.tab_order();
        let Some(count) = Some(order.len()).filter(|c| *c > 0) else {
            return Ok(true);
        };
        let now = order.iter().position(|at| Some(*at) == state.focus.get());
        let next = match now {
            Some(now) if is_forward => (now + 1) % count,
            Some(now) => (now + count - 1) % count,
            None if is_forward => 0,
            None => count - 1,
        };
        self.enter_field(state, order[next])
    }

    /// Goes to a control with the keyboard, which selects the text of a box.
    fn enter_field(&mut self, state: &Rc<FormState>, to: u32) -> Res<bool> {
        // Code for the event of this can choose another selection.
        let old = state.parts.borrow_mut()[to as usize].select_all();
        let is_there = self.move_focus(state, to)?;
        if !is_there {
            state.parts.borrow_mut()[to as usize].selection = old;
        }
        Ok(is_there)
    }

    /// A letter with Alt presses the control that shows it, or goes to the one after a label.
    fn press_letter(&mut self, state: &Rc<FormState>, letter: char) -> Res<()> {
        let is_it = |other: char| other.to_lowercase().eq(letter.to_lowercase());
        let found = {
            let parts = state.parts.borrow();
            let mut all = parts.iter().zip(0..);
            all.find(|(p, at)| p.control.accelerator.is_some_and(is_it) && state.can_use(*at))
                .map(|(p, at)| (at, matches!(p.control.kind, ControlKind::Label), p.parent))
        };
        let Some((at, is_label, parent)) = found else {
            return Ok(());
        };
        if is_label {
            let next = {
                let parts = state.parts.borrow();
                let own = parts[at as usize].control.tab_index;
                let after = parts.iter().zip(0..).filter(|(p, place)| {
                    p.parent == parent
                        && p.control.tab_index > own
                        && takes_focus(&p.control.kind)
                        && state.can_use(*place)
                });
                after.min_by_key(|(p, _)| p.control.tab_index).map(|n| n.1)
            };
            if let Some(next) = next {
                self.enter_field(state, next)?;
            }
            return Ok(());
        }
        if self.focus_for(state, at)? && state.is_shown() {
            self.click(state, at)?;
        }
        Ok(())
    }

    fn press(&mut self, state: &Rc<FormState>, at: Option<u32>, press: &Press) -> Res<()> {
        let (code, down) = returned(press.code, false);
        self.form_event(state, at, "keydown", &[down, whole(press.shift)])?;
        let mut press = press.clone();
        press.code = answer(&code);
        if press.code != 0 {
            let typed = press.letter.map(|l| l as i32).or(match press.code {
                BACKSPACE | ENTER | ESCAPE => Some(press.code),
                _ => None,
            });
            if let Some(typed) = typed {
                let (letter, variable) = returned(typed, false);
                self.form_event(state, at, "keypress", &[variable])?;
                match answer(&letter) {
                    0 => press.code = 0,
                    new if new != typed => {
                        press.letter = u32::try_from(new).ok().and_then(char::from_u32);
                    }
                    _ => {}
                }
            }
        }
        if press.code != 0 && state.is_shown() {
            self.use_key(state, at, &press)?;
        }
        let gone = at.is_some_and(|at| !state.can_use(at));
        if gone || !state.is_shown() {
            return Ok(());
        }
        let (_, up) = returned(press.code, false);
        self.form_event(state, at, "keyup", &[up, whole(press.shift)])
    }

    /// What a key does when code leaves it as it is.
    fn use_key(&mut self, state: &Rc<FormState>, at: Option<u32>, press: &Press) -> Res<()> {
        let has_shift = press.shift & 1 != 0;
        let has_control = press.shift & 2 != 0;
        let kind = at.map(|at| state.parts.borrow()[at as usize].control.kind.clone());
        let new_text = |new: &str| at.map(|at| state.parts.borrow()[at as usize].typed(new));
        let is_box = matches!(&kind, Some(ControlKind::TextBox(_)))
            || matches!(&kind, Some(ControlKind::ComboBox(list)) if !list.is_drop_down_list);
        let text = match (press.code, &kind) {
            (TAB, Some(ControlKind::TextBox(text)))
                if text.tab_types_tab && text.is_multi_line && !has_control =>
            {
                new_text("\t")
            }
            (TAB, _) => return self.go_to_next(state, !has_shift).map(drop),
            (ENTER, Some(ControlKind::TextBox(text)))
                if text.is_multi_line && (text.enter_makes_line || has_control) =>
            {
                new_text("\r\n")
            }
            (ENTER, Some(ControlKind::CommandButton(_))) => {
                return at.map_or(Ok(()), |at| self.click(state, at));
            }
            (ENTER | ESCAPE, _) => {
                let button = {
                    let parts = state.parts.borrow();
                    let is_it = |kind: &ControlKind| {
                        matches!(kind, ControlKind::CommandButton(b)
                            if if press.code == ENTER { b.is_default } else { b.is_cancel })
                    };
                    let mut all = parts.iter().zip(0..);
                    all.find(|(p, at)| is_it(&p.control.kind) && state.can_use(*at))
                        .map(|f| f.1)
                };
                return match button {
                    Some(button) => {
                        // The control with the focus is done first, as with a click.
                        if let Some(focus) = state.focus.get()
                            && press.code == ENTER
                            && !self.update(state, focus)?
                        {
                            return Ok(());
                        }
                        self.click(state, button)
                    }
                    None if press.code == ENTER => self.go_to_next(state, true).map(drop),
                    None => Ok(()),
                };
            }
            (BACKSPACE, _) if is_box => at.map(|at| state.parts.borrow()[at as usize].erased(true)),
            (DELETE, _) if is_box => at.map(|at| state.parts.borrow()[at as usize].erased(false)),
            _ if is_box => match press.letter {
                Some(letter) if !has_control => new_text(&letter.to_string()),
                _ => None,
            },
            _ => None,
        };
        let Some(at) = at else { return Ok(()) };
        if let Some((text, cursor)) = text {
            return self.type_text(state, at, &text, (cursor, 0));
        }
        match (kind, press.code) {
            (
                Some(
                    ControlKind::CommandButton(_)
                    | ControlKind::CheckBox(_)
                    | ControlKind::OptionButton(_)
                    | ControlKind::ToggleButton(_),
                ),
                SPACE,
            ) => self.click(state, at),
            (Some(ControlKind::ListBox(list)), _) if list.multi_select != MultiSelect::Single => {
                Ok(())
            }
            (
                Some(ControlKind::ListBox(_) | ControlKind::ComboBox(_)),
                code @ (UP | DOWN | HOME | END),
            ) => {
                let (now, count) = {
                    let parts = state.parts.borrow();
                    let part = &parts[at as usize];
                    (part.row, part.rows.cells.len())
                };
                let last = count.saturating_sub(1);
                let next = match (code, now) {
                    (UP, Some(now)) => now.saturating_sub(1),
                    (DOWN, Some(now)) => (now + 1).min(last),
                    (END, _) => last,
                    _ => 0,
                };
                if count > 0 && now != Some(next) {
                    self.choose_row(state, at, Some(next))?;
                }
                Ok(())
            }
            (Some(ControlKind::ListBox(list) | ControlKind::ComboBox(list)), _)
                if list.match_entry != MatchEntry::None && !has_control =>
            {
                let found = press.letter.and_then(|letter| {
                    let parts = state.parts.borrow();
                    parts[at as usize].next_with(letter)
                });
                match found {
                    Some(row) => self.choose_row(state, at, Some(row)),
                    None => Ok(()),
                }
            }
            (Some(ControlKind::ScrollBar(_)), code @ (UP | DOWN | LEFT | RIGHT)) => {
                // Down goes forward in a scroll bar, and back in a spin button.
                self.step_value(state, at, code == RIGHT || code == DOWN)
            }
            (Some(ControlKind::SpinButton(_)), code @ (UP | DOWN | LEFT | RIGHT)) => {
                self.step_value(state, at, code == RIGHT || code == UP)
            }
            (Some(ControlKind::MultiPage(_) | ControlKind::TabStrip(_)), code @ (LEFT | RIGHT)) => {
                let now = self.tab_argument(state, Some(at));
                let now = now.first().map_or(Ok(0), |v| to_long(&v.get()))?;
                let next = if code == LEFT { now - 1 } else { now + 1 };
                let count = state.tab_count(at) as i32;
                if (0..count).contains(&next) {
                    self.open_tab(state, at, next as usize)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
