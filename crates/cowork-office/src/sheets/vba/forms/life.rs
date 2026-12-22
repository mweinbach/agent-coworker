//! Loads, shows, hides, and unloads forms, and waits while one is open.

use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use super::super::ast::{Module, ProcedureKind};
use super::super::convert::{to_long, to_text};
use super::super::designer::{ControlKind, Form};
use super::super::eval::Args;
use super::super::excel::Thing;
use super::super::fault::{Fault, FaultKind, Res};
use super::super::machine::Machine;
use super::super::objects::{Content, Object};
use super::super::project::ModuleKind;
use super::super::value::{Array, Type, Value, Variable};
use super::{FormState, FormView, Part, PartView, Stage, takes_focus};

/// While a macro works, the app gets the forms at most this often.
const BETWEEN_VIEWS: Duration = Duration::from_millis(30);
/// More forms than this are not kept in memory at once.
const MAX_FORMS: usize = 200;

/// How a form was closed, as QueryClose gets it.
pub const BY_PERSON: i16 = 0;
pub const BY_CODE: i16 = 1;

#[derive(Debug)]
struct Loaded {
    owner: Weak<Object>,
    /// A form on the screen stays, also when no variable has it.
    shown: Option<Rc<Object>>,
    state: Rc<FormState>,
}

/// The forms of a workbook with macros.
#[derive(Debug, Default)]
pub struct Forms {
    pub designs: Rc<Vec<Form>>,
    /// In the order in which they were loaded or last shown.
    loaded: Vec<Loaded>,
    next_id: u32,
    /// The number of the last action of the person that code knows about.
    pub seen: u64,
    /// What the app has, and since when.
    published: Vec<FormView>,
    published_seen: u64,
    published_at: Option<Instant>,
    /// The state of the workbook when lists last took their rows from it.
    rows_of: Option<(usize, u64)>,
}

impl Forms {
    pub fn design(&self, name: &str) -> Option<&Form> {
        self.designs
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(name))
    }

    /// The forms for the workbook when it is read anew.
    pub fn kept(self) -> Self {
        Self {
            rows_of: None,
            ..self
        }
    }

    pub fn has_shown(&self) -> bool {
        self.loaded.iter().any(|l| l.state.is_shown())
    }

    /// The form that a person can use now, or all of them when none is modal.
    fn blocks(&self, state: &FormState) -> bool {
        let is_modal = |l: &&Loaded| matches!(l.state.stage.get(), Stage::Shown { is_modal: true });
        let top = self.loaded.iter().rev().find(is_modal);
        top.is_some_and(|top| top.state.id != state.id)
    }

    pub fn shown(&self, id: u32) -> Option<Rc<FormState>> {
        let mut loaded = self.loaded.iter();
        let found = loaded.find(|l| l.state.id == id && l.state.is_shown())?;
        (!self.blocks(&found.state)).then(|| found.state.clone())
    }

    /// The loaded forms, for the collection UserForms.
    pub fn owners(&self) -> Vec<Rc<Object>> {
        let owners = self.loaded.iter().filter_map(|l| l.owner.upgrade());
        owners.collect()
    }

    /// Closes everything without asking or telling the code.
    pub fn close_all(&mut self) {
        for loaded in self.loaded.drain(..) {
            loaded.state.stage.set(Stage::Unloaded);
        }
    }

    fn top(&self) -> Option<Rc<FormState>> {
        let mut shown = self.loaded.iter().rev().filter(|l| l.state.is_shown());
        shown.next().map(|l| l.state.clone())
    }
}

fn whole(value: i16) -> Rc<Variable> {
    Variable::new(Value::Integer(value), Type::Integer)
}

impl Machine<'_> {
    /// Loads a form, and runs its UserForm_Initialize.
    pub fn new_form(&mut self, module: u32, is_default: bool) -> Res<Rc<Object>> {
        let name = self.module(module).name.shown.to_string();
        self.forms.loaded.retain(|l| l.owner.strong_count() > 0);
        if self.forms.loaded.len() >= MAX_FORMS {
            return Err(Fault::limit("The macro loads too many forms."));
        }
        let design = match self.forms.design(&name) {
            Some(design) => match &design.error {
                None => design.clone(),
                Some(error) => {
                    return Err(Fault::with(
                        424,
                        format!("The form \"{name}\" cannot be used: {error}"),
                    ));
                }
            },
            None => {
                return Err(Fault::with(
                    424,
                    format!("The file has no design for the form \"{name}\"."),
                ));
            }
        };
        self.forms.next_id += 1;
        let state = Rc::new(FormState::new(self.forms.next_id, module, &design));
        let modules = self.modules.clone();
        let storage = self.storage(module, &modules[module as usize])?;
        let object = Object::new(Content::Instance {
            module,
            storage,
            form: Some(state.clone()),
        });
        state.set_owner(&object);
        if is_default {
            self.keep_default(module, object.clone());
        }
        self.forms.loaded.push(Loaded {
            owner: Rc::downgrade(&object),
            shown: None,
            state: state.clone(),
        });
        self.fill_form(&state)?;
        self.form_event(&state, None, "initialize", &[])?;
        Ok(object)
    }

    /// Gives the controls what cells and their designer have for them.
    fn fill_form(&mut self, state: &Rc<FormState>) -> Res<()> {
        self.take_rows(state)?;
        let count = state.parts.borrow().len() as u32;
        for at in 0..count {
            let mut parts = state.parts.borrow_mut();
            let part = &mut parts[at as usize];
            if part.list().is_some() {
                let value = part.control.value.clone();
                part.row = part.row_of(&value, false).filter(|_| !value.is_empty());
                part.rows_changed();
            }
            let source = part.control.control_source.clone();
            drop(parts);
            if source.is_empty() {
                continue;
            }
            let value = self.linked_cell(&source)?;
            let value = self.plain(value)?;
            let mut parts = state.parts.borrow_mut();
            // A cell with something that the control cannot show leaves the control as it is.
            let _ = parts[at as usize].put_value(&value);
        }
        Ok(())
    }

    /// The cells that a control is linked to.
    pub fn linked_cell(&mut self, source: &str) -> Res {
        self.sheet_range(self.excel.shown_sheet(), source.trim_start_matches('='))
    }

    /// Fills the lists that show cells.
    pub(super) fn take_rows(&mut self, state: &Rc<FormState>) -> Res<()> {
        let count = state.parts.borrow().len();
        for at in 0..count {
            let source = {
                let parts = state.parts.borrow();
                match parts[at].control.row_source.as_str() {
                    "" => continue,
                    source => source.to_owned(),
                }
            };
            // Cells that are gone leave an empty list, as in Excel.
            let Ok(Value::Object(range)) = self.linked_cell(&source) else {
                continue;
            };
            let Some(thing) = range.as_excel().cloned() else {
                continue;
            };
            let value = self.excel_get(&thing, "value", &Args::default())?;
            let array = match value {
                Value::Array(array) => array,
                value => Rc::new(Array::table(1, 1, |_, _| value.clone())?),
            };
            let has_heads = state.parts.borrow()[at]
                .list()
                .is_some_and(|l| l.column_heads);
            let heads = if has_heads {
                self.texts_above(&thing)?
            } else {
                Vec::new()
            };
            let mut parts = state.parts.borrow_mut();
            parts[at].rows.link(&array, heads)?;
            parts[at].rows_changed();
        }
        Ok(())
    }

    /// The texts in the row above a range, which are the heads of a list.
    fn texts_above(&mut self, range: &Thing) -> Res<Vec<String>> {
        let up = Args::new(vec![Value::Long(-1), Value::Long(0)]);
        let Ok(Value::Object(above)) = self.excel_get(range, "offset", &up) else {
            return Ok(Vec::new());
        };
        let Some(above) = above.as_excel().cloned() else {
            return Ok(Vec::new());
        };
        let Thing::Range(cells) = &above else {
            return Ok(Vec::new());
        };
        let area = cells.first()?;
        let mut texts = Vec::new();
        for column in 1..=(area.right - area.left + 1).min(100) {
            let at = Args::new(vec![Value::Long(1), Value::Long(column as i32)]);
            let cell = self.excel_get(&above, "cells", &at)?;
            let value = self.plain(cell)?;
            texts.push(to_text(&value)?.to_string());
        }
        Ok(texts)
    }

    /// Shows a form. A modal one keeps the macro here until it is hidden or closed.
    pub(super) fn show_form(&mut self, state: &Rc<FormState>, is_modal: Option<bool>) -> Res<()> {
        let is_modal = is_modal.unwrap_or(state.form.borrow().is_modal);
        let Some(owner) = state.owner() else {
            return Err(Fault::new(424));
        };
        if !self.host.has_forms() {
            let name = state.form.borrow().name.clone();
            return self.refuse(&format!("show the form {name}"));
        }
        if state.is_shown() {
            if is_modal {
                return Err(Fault::with(400, "This form is shown already."));
            }
            return Ok(());
        }
        let has_modal = self
            .forms
            .loaded
            .iter()
            .any(|l| matches!(l.state.stage.get(), Stage::Shown { is_modal: true }));
        if has_modal && !is_modal {
            return Err(Fault::with(
                401,
                "A form that leaves the workbook usable cannot open over one that does not.",
            ));
        }
        if state.stage.get() == Stage::Unloaded {
            self.load_again(state, &owner)?;
        }
        let before = self.forms.top();
        let at = self
            .forms
            .loaded
            .iter()
            .position(|l| l.state.id == state.id);
        if let Some(at) = at {
            let mut loaded = self.forms.loaded.remove(at);
            loaded.shown = Some(owner);
            self.forms.loaded.push(loaded);
        }
        state.stage.set(Stage::Shown { is_modal });
        if state.focus.get().is_none() {
            let first = state.tab_order().first().copied();
            state.focus.set(first);
            if let Some(first) = first {
                state.parts.borrow_mut()[first as usize].select_all();
            }
        }
        if let Some(before) = before {
            self.form_event(&before, None, "deactivate", &[])?;
        }
        self.form_event(state, None, "activate", &[])?;
        if let Some(focus) = state.focus.get() {
            self.form_event(state, Some(focus), "enter", &[])?;
        }
        if is_modal {
            self.wait_for_form(state)?;
        } else {
            self.publish_forms(true)?;
        }
        Ok(())
    }

    /// Brings an unloaded form back, with everything as its designer left it.
    pub(super) fn load_again(&mut self, state: &Rc<FormState>, owner: &Rc<Object>) -> Res<()> {
        let design = self.forms.design(&state.form.borrow().name).cloned();
        let design = design.ok_or_else(|| Fault::new(424))?;
        state.reset(&design);
        state.stage.set(Stage::Loaded);
        self.forms.loaded.push(Loaded {
            owner: Rc::downgrade(owner),
            shown: None,
            state: state.clone(),
        });
        self.fill_form(state)?;
        self.form_event(state, None, "initialize", &[])
    }

    /// Runs what a person does in a modal form until it is gone.
    fn wait_for_form(&mut self, state: &Rc<FormState>) -> Res<()> {
        while state.is_shown() {
            self.publish_forms(true)?;
            let start = Instant::now();
            let action = self.host.next_action(true);
            self.waited(start.elapsed());
            if self.host.is_stopped() {
                return Err(Fault::stopped());
            }
            let Some(action) = action else {
                let name = state.form.borrow().name.clone();
                return Err(Fault::limit(&format!(
                    "The form \"{name}\" waits for a person."
                )));
            };
            self.act(&action).map_err(|mut fault| {
                // Code that shows a form does not handle the errors inside of it.
                if fault.kind == FaultKind::Error {
                    fault.kind = FaultKind::Unhandled;
                }
                fault
            })?;
        }
        self.publish_forms(true)
    }

    /// Lets the forms show their changes and answer, in the middle of a macro.
    pub fn let_forms_work(&mut self) -> Res<()> {
        if !self.forms.has_shown() {
            return Ok(());
        }
        self.publish_forms(false)?;
        while let Some(action) = self.host.next_action(false) {
            self.act(&action)?;
        }
        Ok(())
    }

    pub(super) fn hide_form(&mut self, state: &Rc<FormState>) -> Res<()> {
        if !state.is_shown() {
            return Ok(());
        }
        state.stage.set(Stage::Loaded);
        for loaded in &mut self.forms.loaded {
            if loaded.state.id == state.id {
                loaded.shown = None;
            }
        }
        self.form_left()
    }

    /// Tells the form that is in front now.
    fn form_left(&mut self) -> Res<()> {
        match self.forms.top() {
            Some(top) => self.form_event(&top, None, "activate", &[]),
            None => Ok(()),
        }
    }

    /// Closes a form, unless its UserForm_QueryClose says no. Its UserForm_Terminate follows when
    /// nothing uses the form any more.
    pub fn unload_form(&mut self, state: &Rc<FormState>, how: i16) -> Res<()> {
        if state.stage.get() == Stage::Unloaded {
            return Ok(());
        }
        let cancel = whole(0);
        self.form_event(state, None, "queryclose", &[cancel.clone(), whole(how)])?;
        let answer = cancel.get();
        if to_long(&answer)? != 0 {
            return Ok(());
        }
        let was_shown = state.is_shown();
        state.stage.set(Stage::Unloaded);
        let owner = state.owner();
        self.forms.loaded.retain(|l| l.state.id != state.id);
        if let Some(owner) = &owner {
            self.forget_default(state.module, owner);
        }
        if was_shown { self.form_left() } else { Ok(()) }
    }

    /// Loads or unloads the form that a statement names.
    pub fn load_or_unload(&mut self, value: &Value, is_load: bool) -> Res {
        let Value::Object(object) = value else {
            return Err(Fault::new(424));
        };
        let Content::Instance {
            form: Some(state), ..
        } = &object.content
        else {
            return Err(Fault::with(361, "Only forms can be loaded and unloaded."));
        };
        if !is_load {
            self.unload_form(state, BY_CODE)?;
        } else if state.stage.get() == Stage::Unloaded {
            self.load_again(state, object)?;
        }
        Ok(Value::Empty)
    }

    /// Members of the collection UserForms.
    pub fn forms_get(&mut self, name: &str, args: &Args) -> Res {
        let forms = self.forms.owners();
        match name {
            "count" => Ok(forms.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = to_long(&self.plain(index)?)?;
                let form = usize::try_from(index).ok().and_then(|i| forms.get(i));
                form.cloned()
                    .map(Value::Object)
                    .ok_or_else(|| Fault::new(9))
            }
            "add" => {
                let [name] = args.bind(["name"])?;
                let name = to_text(&self.plain(name)?)?.to_lowercase();
                let modules = self.modules.clone();
                let is_it = |m: &Module| m.kind == ModuleKind::Form && *m.name.lower == *name;
                let module = modules.iter().position(is_it);
                let module = module.ok_or_else(|| Fault::new(424))?;
                self.new_form(module as u32, false).map(Value::Object)
            }
            _ => Err(Fault::new(438)),
        }
    }

    /// Gives the app the forms as they are now.
    pub fn publish_forms(&mut self, is_due: bool) -> Res<()> {
        let is_new = |at: Option<Instant>| at.is_some_and(|at| at.elapsed() < BETWEEN_VIEWS);
        if !self.forms.has_shown() && self.forms.published.is_empty()
            || !is_due && is_new(self.forms.published_at)
        {
            return Ok(());
        }
        let shown = self.forms.loaded.iter().filter(|l| l.state.is_shown());
        let shown: Vec<Rc<FormState>> = shown.map(|l| l.state.clone()).collect();
        let now = self.excel.book.stamp();
        if self.forms.rows_of.replace(now) != Some(now) {
            for state in &shown {
                self.take_rows(state)?;
            }
        }
        let views: Vec<FormView> = shown.iter().map(|s| self.view_of(s)).collect();
        let seen = self.forms.seen;
        if views != self.forms.published || seen != self.forms.published_seen {
            self.host.show_forms(&views, seen);
            self.forms.published = views;
            self.forms.published_seen = seen;
        }
        self.forms.published_at = Some(Instant::now());
        Ok(())
    }

    fn view_of(&self, state: &FormState) -> FormView {
        let parts = state.parts.borrow();
        let mut order: Vec<(i64, u32)> = parts
            .iter()
            .zip(0..)
            .filter(|(part, _)| !part.is_removed)
            .map(|(part, at)| (part.order, at))
            .collect();
        order.sort_unstable();
        let part = |at: u32| {
            let part: &Part = &parts[at as usize];
            let name = part.control.name.to_lowercase();
            let hears = |events: &[&str]| self.hears(state.module, &name, events);
            PartView {
                id: at,
                parent: part.parent,
                control: part.control.clone(),
                rows: part.rows.shown(),
                heads: part.rows.heads.clone(),
                row: part.row,
                chosen: part.chosen.clone(),
                top_row: part.top_row,
                selection: part.selection,
                wants_keys: takes_focus(&part.control.kind)
                    && hears(&["keydown", "keypress", "keyup"]),
                wants_mouse: hears(&["mousedown", "mouseup"]),
                wants_moves: hears(&["mousemove"])
                    && !matches!(part.control.kind, ControlKind::Unknown(_)),
            }
        };
        FormView {
            id: state.id,
            form: state.form.borrow().clone(),
            parts: order.into_iter().map(|(_, at)| part(at)).collect(),
            focus: state.focus.get(),
            is_modal: matches!(state.stage.get(), Stage::Shown { is_modal: true }),
        }
    }

    /// Whether code listens to one of these events of a control.
    fn hears(&self, module: u32, name: &str, events: &[&str]) -> bool {
        let kinds = [ProcedureKind::Sub];
        events.iter().any(|event| {
            let own = format!("{name}_{event}");
            self.module(module).procedure(&own, &kinds).is_some()
                || self.modules.iter().any(|m| {
                    let mut variables = m.variables.iter().filter(|v| v.has_events);
                    variables.any(|v| {
                        let own = format!("{}_{event}", v.name.lower);
                        m.procedure(&own, &kinds).is_some()
                    })
                })
        })
    }
}
