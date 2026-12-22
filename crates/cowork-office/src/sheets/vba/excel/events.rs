//! Events: tells the procedures of the workbook what happened to it.
//!
//! Nothing here is used unless a person turned macros on for the workbook. What macros change is
//! noticed after each member of Excel that they use, so that one statement gives one event.

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use serde_json::Value as Json;

use super::super::ast::{Module, ProcedureKind};
use super::super::book::Areas;
use super::super::changes::changed_cells;
use super::super::fault::{Fault, Res};
use super::super::machine::{Machine, Passed};
use super::super::objects::Object;
use super::super::project::ModuleKind;
use super::super::value::{Type, Value, Variable};
use super::{By, Excel, Thing, is_same};
use crate::sheets::model::Area;

/// Events that start each other. Excel would go on until its memory is used up.
const MAX_DEPTH: u32 = 100;

/// Something that a person did to the open workbook.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Macros were turned on, which is when the workbook opens for them.
    Open,
    BeforeClose,
    BeforeSave,
    AfterSave,
    /// The operations of an edit. They are part of the workbook already.
    Edited(Vec<Json>),
    /// Other cells were chosen. The task says which.
    Selected,
    /// Another sheet is shown than the one with this name.
    Activated {
        from: String,
    },
    /// A sheet is about to be deleted.
    BeforeDelete {
        sheet: String,
    },
    BeforeDoubleClick {
        row: u32,
        col: u32,
    },
    BeforeRightClick,
    FollowHyperlink {
        row: u32,
        col: u32,
    },
    /// Something happened to a chart, by its name and its place among those with that name.
    Chart {
        name: String,
        nth: usize,
        what: ChartEvent,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartEvent {
    Activate,
    Deactivate,
    BeforeDoubleClick,
    BeforeRightClick,
    Resize,
}

/// What is known about events while macros are on.
pub struct Events {
    names: HashSet<String>,
    /// Whether a member of Excel is at work, whose changes are told when it is done.
    is_inside: bool,
    /// The sheet, the chosen cells, and the sheets that events were last about.
    sheet: u32,
    selection: Option<Areas>,
    sheets: Vec<u32>,
}

/// The names of the events that code listens to, in lower case and without the object before them.
pub fn heard(modules: &[Module]) -> HashSet<String> {
    let mut names = HashSet::new();
    for module in modules {
        let own: &[&str] = match module.kind {
            ModuleKind::Document => &["workbook", "worksheet", "chart"],
            _ => &[],
        };
        let variables = module.variables.iter().filter(|v| v.has_events);
        let sources: Vec<&str> = (own.iter().copied())
            .chain(variables.map(|v| &*v.name.lower))
            .collect();
        for procedure in &module.procedures {
            let name = &*procedure.name.lower;
            let event = sources.iter().find_map(|source| {
                let rest = name.strip_prefix(source)?;
                rest.strip_prefix('_')
            });
            names.extend(event.map(str::to_owned));
            if module.kind == ModuleKind::Standard && matches!(name, "auto_open" | "auto_close") {
                names.insert(name.to_owned());
            }
        }
    }
    names
}

/// Whether code listens to an event of a sheet, there or for all sheets of the workbook.
pub fn is_heard(names: &HashSet<String>, event: &str) -> bool {
    let (sheet, workbook) = (format!("sheet{event}"), format!("workbook{event}"));
    [event, &sheet, &workbook]
        .iter()
        .any(|n| names.contains(*n))
}

fn given(value: Value) -> Rc<Variable> {
    Variable::new(value, Type::Variant)
}

/// The argument that a procedure sets to say no.
fn cancel() -> Rc<Variable> {
    Variable::new(Value::Bool(false), Type::Boolean)
}

fn is_set(cancel: &Variable) -> bool {
    matches!(*cancel.value.borrow(), Value::Bool(true))
}

impl Excel<'_> {
    /// Lets events happen from now on.
    pub fn turn_on_events(&mut self, names: HashSet<String>) {
        self.book.track(true);
        self.events = Some(Events {
            names,
            is_inside: false,
            sheet: 0,
            selection: None,
            sheets: Vec::new(),
        });
        self.see();
    }

    /// Turns events on again after code failed that had turned them off for a moment.
    pub fn forgive(&mut self) {
        self.settings.remove("enableevents");
    }

    /// Takes what is there now as known.
    pub fn see(&mut self) {
        let selection = self.chosen();
        let sheets = (0..self.book.model.sheets.len()).map(|i| self.book.id(i));
        let sheets = sheets.collect();
        if let Some(events) = &mut self.events {
            events.sheet = self.active;
            events.selection = selection;
            events.sheets = sheets;
            self.book.take_touched();
        }
    }

    fn chosen(&self) -> Option<Areas> {
        let selection = self.selections.get(&self.active);
        selection.map(|s| s.areas.clone())
    }

    fn is_heard(&self, event: &str) -> bool {
        self.events
            .as_ref()
            .is_some_and(|e| is_heard(&e.names, event))
    }

    /// Whether macros are on and did not turn events off themselves.
    fn has_events(&self) -> bool {
        self.events.is_some()
            && !matches!(self.settings.get("enableevents"), Some(Value::Bool(false)))
    }

    /// Says that a member of Excel is at work. False when one was at work already.
    pub fn enter(&mut self) -> bool {
        match &mut self.events {
            Some(events) => !std::mem::replace(&mut events.is_inside, true),
            None => false,
        }
    }

    /// Says whether a member is at work, and gives what was said before.
    pub fn set_inside(&mut self, is_inside: bool) -> bool {
        match &mut self.events {
            Some(events) => std::mem::replace(&mut events.is_inside, is_inside),
            None => false,
        }
    }

    /// Whether something happened that events are about.
    fn has_news(&self) -> bool {
        let Some(events) = &self.events else {
            return false;
        };
        let is_same_selection = match (&events.selection, self.selections.get(&self.active)) {
            (Some(old), Some(new)) => Rc::ptr_eq(old, &new.areas),
            (None, None) => true,
            _ => false,
        };
        self.book.has_touched()
            || events.sheet != self.active
            || events.sheets.len() != self.book.model.sheets.len()
            || !is_same_selection
    }
}

impl Machine<'_> {
    /// Runs the procedures for what the last member of Excel did.
    pub fn tell_events(&mut self) -> Res<()> {
        if !self.excel.has_news() {
            return Ok(());
        }
        if !self.excel.has_events() {
            self.excel.see();
            return Ok(());
        }
        let Some(events) = &mut self.excel.events else {
            return Ok(());
        };
        let old_sheet = events.sheet;
        let old_selection = events.selection.take();
        let old_sheets = std::mem::take(&mut events.sheets);
        let touched = self.excel.book.take_touched();
        self.excel.see();
        let mut by_sheet: BTreeMap<u32, Vec<Area>> = BTreeMap::new();
        for (sheet, area) in touched {
            by_sheet.entry(sheet).or_default().push(area);
        }
        let is_changed = !by_sheet.is_empty();
        for (sheet, areas) in by_sheet {
            self.cells_changed(sheet, areas)?;
        }
        if is_changed {
            self.calculated()?;
        }
        let count = self.excel.book.model.sheets.len();
        let now: Vec<u32> = (0..count).map(|i| self.excel.book.id(i)).collect();
        for sheet in now.into_iter().filter(|s| !old_sheets.contains(s)) {
            let sheet = given(Object::excel(Thing::Sheet(sheet)));
            self.raise_workbook("newsheet", &[sheet])?;
        }
        let active = self.excel.active;
        if active != old_sheet {
            return self.sheet_shown(old_sheet, active);
        }
        let chosen = self.excel.chosen();
        let is_new = match (&old_selection, &chosen) {
            (Some(old), Some(new)) => *old.borrow() != *new.borrow(),
            (None, Some(_)) => true,
            _ => false,
        };
        if is_new {
            self.cells_chosen()?;
        }
        Ok(())
    }

    fn cells_changed(&mut self, sheet: u32, areas: Vec<Area>) -> Res<()> {
        if !self.excel.is_heard("change") || self.excel.book.index(sheet).is_err() {
            return Ok(());
        }
        let target = self.excel.range(sheet, areas, By::Cells);
        self.raise_sheet(sheet, "change", &[given(target)])
    }

    /// Formulas follow each change, so every sheet that has some was calculated.
    fn calculated(&mut self) -> Res<()> {
        if !self.excel.is_heard("calculate") {
            return Ok(());
        }
        self.excel.book.calculate();
        let sheets = self.excel.book.model.sheets.iter().enumerate();
        let with_formulas = sheets.filter(|(_, sheet)| {
            let mut cells = sheet.rows.values().flat_map(|r| &r.cells);
            cells.any(|(_, cell)| cell.formula.is_some())
        });
        let ids: Vec<u32> = with_formulas.map(|(i, _)| self.excel.book.id(i)).collect();
        for sheet in ids {
            self.raise_sheet(sheet, "calculate", &[])?;
        }
        Ok(())
    }

    fn sheet_shown(&mut self, from: u32, to: u32) -> Res<()> {
        if self.excel.book.index(from).is_ok() {
            self.raise_sheet(from, "deactivate", &[])?;
        }
        self.raise_sheet(to, "activate", &[])
    }

    fn cells_chosen(&mut self) -> Res<()> {
        if !self.excel.is_heard("selectionchange") {
            return Ok(());
        }
        let selection = self.excel.selection();
        let sheet = selection.sheet;
        let target = Object::excel(Thing::Range(selection));
        self.raise_sheet(sheet, "selectionchange", &[given(target)])
    }

    /// Runs the procedures for an event of a sheet: those of the sheet, then those that listen to
    /// all sheets of the workbook, and then those that listen to Application.
    pub(super) fn raise_sheet(
        &mut self,
        sheet: u32,
        event: &str,
        values: &[Rc<Variable>],
    ) -> Res<()> {
        if !self.excel.has_events() || !self.excel.is_heard(event) {
            return Ok(());
        }
        let own = Thing::Sheet(sheet);
        self.raise(&own, event, values)?;
        let mut all = vec![given(Object::excel(own))];
        all.extend(values.iter().cloned());
        let event = format!("sheet{event}");
        self.raise(&Thing::Workbook, &event, &all)?;
        self.raise(&Thing::Application, &event, &all)
    }

    pub(super) fn raise_workbook(&mut self, event: &str, values: &[Rc<Variable>]) -> Res<()> {
        if !self.excel.has_events() || !self.excel.is_heard(event) {
            return Ok(());
        }
        self.raise(&Thing::Workbook, event, values)?;
        let mut all = vec![given(Object::excel(Thing::Workbook))];
        all.extend(values.iter().cloned());
        self.raise(&Thing::Application, &format!("workbook{event}"), &all)
    }

    /// Runs what listens to an event of one object.
    fn raise(&mut self, source: &Thing, event: &str, values: &[Rc<Variable>]) -> Res<()> {
        let modules = self.modules.clone();
        let mut calls = Vec::new();
        if let Some(name) = self.excel.code_name(source) {
            let is_it = |m: &Module| m.kind == ModuleKind::Document && *m.name.lower == *name;
            let prefixes: &[&str] = match source {
                Thing::Workbook => &["workbook"],
                _ => &["worksheet", "chart"],
            };
            if let Some(at) = modules.iter().position(is_it) {
                let own = prefixes.iter().find_map(|prefix| {
                    modules[at].procedure(&format!("{prefix}_{event}"), &[ProcedureKind::Sub])
                });
                calls.extend(own.map(|procedure| (at as u32, procedure as u32, None)));
            }
        }
        calls.extend(self.listeners(event, &|object| {
            object
                .as_excel()
                .is_some_and(|thing| is_same(thing, source))
        })?);
        for (module, at, me) in calls {
            self.run_handler(module, at, me, values)?;
        }
        Ok(())
    }

    /// Runs one procedure of an event.
    pub fn run_handler(
        &mut self,
        module: u32,
        at: u32,
        me: Option<Rc<Object>>,
        values: &[Rc<Variable>],
    ) -> Res<()> {
        let modules = self.modules.clone();
        let procedure = &modules[module as usize].procedures[at as usize];
        if procedure.parameters.len() != values.len() {
            return Err(Fault::with(
                450,
                format!(
                    "\"{}\" has other arguments than its event gives it.",
                    procedure.name.shown
                ),
            ));
        }
        let passed = values.iter().zip(&procedure.parameters).map(|(value, p)| {
            if p.is_value || matches!(*value.value.borrow(), Value::Object(_)) {
                Passed::Value(value.get())
            } else {
                Passed::Variable(value.clone())
            }
        });
        let passed = passed.collect();
        self.event_depth += 1;
        let result = if self.event_depth > MAX_DEPTH {
            Err(Fault::limit(
                "The events of this workbook start each other without an end. The code can prevent that with Application.EnableEvents = False.",
            ))
        } else {
            self.invoke(module, at, me, passed)
        };
        self.event_depth -= 1;
        result.map(|_| ())
    }

    /// Runs the procedures for something that a person did. True when one of them said no.
    pub fn happened(&mut self, event: &Event) -> Res<bool> {
        let active = self.excel.active;
        let answer = cancel();
        match event {
            Event::Open => {
                self.raise_workbook("open", &[])?;
                self.raise_workbook("activate", &[])?;
                self.run_automatic("auto_open")?;
            }
            Event::BeforeClose => {
                self.raise_workbook("beforeclose", std::slice::from_ref(&answer))?;
                if !is_set(&answer) {
                    self.run_automatic("auto_close")?;
                    self.raise_workbook("deactivate", &[])?;
                }
            }
            Event::BeforeSave => {
                let with_dialog = given(Value::Bool(false));
                self.raise_workbook("beforesave", &[with_dialog, answer.clone()])?;
            }
            Event::AfterSave => {
                self.raise_workbook("aftersave", &[given(Value::Bool(true))])?;
            }
            Event::Edited(ops) => self.edited(ops)?,
            Event::Selected => self.cells_chosen()?,
            Event::Activated { from } => {
                let from = self.excel.book.model.sheet_index(from);
                // The sheet may be gone, but another one is shown in any case.
                let from = from.map_or(u32::MAX, |i| self.excel.book.id(i));
                self.sheet_shown(from, active)?;
            }
            Event::BeforeDelete { sheet } => {
                if let Some(index) = self.excel.book.model.sheet_index(sheet) {
                    self.before_delete(self.excel.book.id(index))?;
                }
            }
            Event::BeforeDoubleClick { row, col } => {
                let target = given(self.excel.cells(active, Area::cell(*row, *col)));
                self.raise_sheet(active, "beforedoubleclick", &[target, answer.clone()])?;
            }
            Event::BeforeRightClick => {
                let target = given(Object::excel(Thing::Range(self.excel.selection())));
                self.raise_sheet(active, "beforerightclick", &[target, answer.clone()])?;
            }
            Event::FollowHyperlink { row, col } => {
                let range = self
                    .excel
                    .new_range(active, vec![Area::cell(*row, *col)], By::Cells);
                let link = given(Object::excel(Thing::Links(active, Some(range))));
                self.raise_sheet(active, "followhyperlink", &[link])?;
            }
            Event::Chart { name, nth, what } => {
                let chart = Thing::Chart(self.know_shape(active, name, *nth)?);
                let (event, values): (_, &[_]) = match what {
                    ChartEvent::Activate => ("activate", &[]),
                    ChartEvent::Deactivate => ("deactivate", &[]),
                    ChartEvent::Resize => ("resize", &[]),
                    ChartEvent::BeforeRightClick => {
                        ("beforerightclick", std::slice::from_ref(&answer))
                    }
                    ChartEvent::BeforeDoubleClick => {
                        // The part of the chart is not known, so it is the chart area.
                        let part = || given(Value::Long(2));
                        let values = [part(), given(Value::Long(0)), given(Value::Long(0))];
                        let values = [&values[..], std::slice::from_ref(&answer)].concat();
                        self.raise(&chart, "beforedoubleclick", &values)?;
                        return Ok(is_set(&answer));
                    }
                };
                if self.excel.has_events() {
                    self.raise(&chart, event, values)?;
                }
            }
        }
        Ok(is_set(&answer))
    }

    fn edited(&mut self, ops: &[Json]) -> Res<()> {
        let mut by_sheet: BTreeMap<u32, Vec<Area>> = BTreeMap::new();
        let mut added = Vec::new();
        for op in ops {
            let sheet_of = |name: Option<&str>| match name {
                Some(name) => {
                    (self.excel.book.model.sheet_index(name)).map(|i| self.excel.book.id(i))
                }
                None => Some(self.excel.active),
            };
            for (sheet, area) in changed_cells(op) {
                if let Some(sheet) = sheet_of(sheet.as_deref()) {
                    let areas = by_sheet.entry(sheet).or_default();
                    if !areas.iter().any(|a| a.covers(area)) {
                        areas.push(area);
                    }
                }
            }
            if op["op"] == "add_sheet" {
                added.extend(sheet_of(op["name"].as_str()));
            }
        }
        let is_changed = !by_sheet.is_empty();
        for (sheet, areas) in by_sheet {
            self.cells_changed(sheet, areas)?;
        }
        for sheet in added {
            let sheet = given(Object::excel(Thing::Sheet(sheet)));
            self.raise_workbook("newsheet", &[sheet])?;
        }
        if is_changed {
            self.calculated()?;
        }
        Ok(())
    }

    /// Tells that a sheet is about to be deleted, which nothing can prevent.
    pub(super) fn before_delete(&mut self, sheet: u32) -> Res<()> {
        self.raise_sheet(sheet, "beforedelete", &[])
    }

    /// Runs a procedure that has its name from old versions of Excel.
    fn run_automatic(&mut self, name: &str) -> Res<()> {
        let modules = self.modules.clone();
        for (i, module) in modules.iter().enumerate() {
            if module.kind == ModuleKind::Standard
                && self.excel.has_events()
                && let Some(at) = module.procedure(name, &[ProcedureKind::Sub])
            {
                self.run_handler(i as u32, at as u32, None, &[])?;
            }
        }
        Ok(())
    }
}
