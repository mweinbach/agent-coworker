//! Pivot tables in the spreadsheet editor: the panel with their fields, and what it asks for.

mod form;
mod menus;
mod panel;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use cowork_office::sheets::edit::{is_in_the_way, needs_place};
use cowork_office::sheets::model::{Area, Sheet};
use cowork_office::sheets::pivot::{Axis, Pivot, PivotItem, words};
use rune::{El, FileDialogOptions, TextEdit, Tx};
use rune_kit::Kit;
use serde_json::{Value, json};

use super::{Change, INPUT, Menu, SheetView, What, change, commit, icons, menus::region, view};
use super::{menus as sheet_menus, view_mut};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::ToolbarButton;

use form::Form;
pub(super) use menus::rows as menu_rows;
pub(super) use panel::beside;

const SOURCE: &str = "sheet-pivot-source";
const BUTTON: &str = "sheet-pivot";
/// The kinds of files that a pivot table can take its rows from.
const DATA_FILES: [&str; 7] = ["xlsx", "xlsm", "xls", "xlsb", "ods", "csv", "tsv"];

/// A list of fields in a pivot table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Filters,
    Columns,
    Rows,
    Values,
}

impl Place {
    const ALL: [Self; 4] = [Self::Filters, Self::Columns, Self::Rows, Self::Values];

    /// The name in operations, which is also part of the keys of its buttons.
    fn key(self) -> &'static str {
        match self {
            Self::Filters => "filters",
            Self::Columns => "columns",
            Self::Rows => "rows",
            Self::Values => "values",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Filters => "Filters",
            Self::Columns => "Columns",
            Self::Rows => "Rows",
            Self::Values => "Values",
        }
    }
}

/// The menus of the panel. A field is named by its place in a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Add(Place),
    Field(Place, usize),
    Group(Place, usize),
    Function(usize),
    ShowAs(usize),
    /// The fields to make a slicer or timeline for.
    Slicer,
    /// The answers to a question of the open form.
    Answer(usize),
    More,
}

/// Something in the panel that is finished with a button.
enum Task {
    /// A new pivot table, on a new sheet or at the chosen cell.
    New {
        source: TextEdit,
        on_new_sheet: bool,
    },
    /// Other data for the pivot table.
    Source { pivot: Arc<Pivot>, source: TextEdit },
    /// Where the data is in a chosen file with several sheets.
    File {
        pivot: Arc<Pivot>,
        path: PathBuf,
        source: TextEdit,
    },
    /// The items that a field shows. Ends when the pivot table changes.
    Items {
        pivot: Arc<Pivot>,
        field: usize,
        query: TextEdit,
        hidden: HashSet<usize>,
    },
    /// Settings that need several answers.
    Form(Box<Form>),
}

/// The state of the panel.
#[derive(Default)]
pub(super) struct Panel {
    is_closed: bool,
    /// Whether the panel stays away until the pointer is let go, so that the cells under it do not
    /// move.
    waits: bool,
    task: Option<Task>,
    is_narrow: bool,
    /// The change that failed because other cells were in the way.
    blocked: Option<Vec<Value>>,
}

impl SheetView {
    /// The pivot table that the cell in use belongs to.
    pub(super) fn pivot(&self) -> Option<&Arc<Pivot>> {
        let (row, col) = self.cursor;
        let mut pivots = self.sheet().pivots.iter();
        pivots.find(|p| self.picked.is_none() && p.contains(row, col))
    }

    fn task(&self) -> Option<&Task> {
        self.pivots.task.as_ref().filter(|task| match task {
            Task::New { .. } => true,
            Task::Source { pivot, .. } | Task::File { pivot, .. } | Task::Items { pivot, .. } => {
                self.is_in(pivot)
            }
            Task::Form(form) => self.is_in(&form.pivot),
        })
    }

    /// Opens the filter of the first row field, for a picture.
    pub(super) fn pose_filter(&mut self) {
        let pivot = self.pivot().cloned();
        let field = pivot.as_ref().and_then(|p| field_at(p, Place::Rows, 0));
        self.pivots.task = pivot.zip(field).map(|(pivot, field)| {
            let form = Form::new(pivot, form::Kind::Filter, field);
            Task::Form(Box::new(form))
        });
    }

    /// Whether a pivot table is the one in use, unchanged.
    fn is_in(&self, pivot: &Arc<Pivot>) -> bool {
        self.pivot().is_some_and(|own| Arc::ptr_eq(own, pivot))
    }

    pub(super) fn shows_panel(&self) -> bool {
        let is_new = matches!(self.pivots.task, Some(Task::New { .. }));
        !self.pivots.waits && (is_new || !self.pivots.is_closed && self.pivot().is_some())
    }

    /// Keeps the panel as it is while the pointer chooses cells.
    pub(super) fn hold_panel(&mut self) {
        self.pivots.waits = !self.shows_panel();
    }

    pub(super) fn release_panel(&mut self) {
        self.pivots.waits = false;
    }

    /// Goes to a pivot table that no longer reaches the chosen cell, so that its panel stays.
    pub(super) fn stay_in_pivot(&mut self, name: &str) {
        if self.pivot().is_some_and(|p| p.name == name) {
            return;
        }
        let own = self.sheet().pivots.iter().find(|p| p.name == name);
        if let Some(area) = own.map(|p| p.area) {
            let at = (area.top, area.left);
            self.choose(at, at);
            self.reveal(at);
        }
    }

    /// Remembers a change that only needs leave to replace cells.
    pub(super) fn keep_blocked(&mut self, change: &What, message: &str) {
        self.pivots.blocked = match change {
            What::Edit(ops) if is_in_the_way(message) => Some(ops.clone()),
            _ => None,
        };
        let What::Edit(ops) = change else { return };
        let path = ops.iter().find_map(|op| op["path"].as_str());
        if let Some((path, pivot)) = path.zip(self.pivot().cloned())
            && needs_place(message)
        {
            self.pivots.task = Some(Task::File {
                pivot,
                path: path.into(),
                source: TextEdit::new(""),
            });
            self.pivots.is_closed = false;
        }
    }

    /// Whether the error in the notice is about cells that a pivot table can replace.
    pub(super) fn can_replace(&self) -> bool {
        let is_about = self.error.as_deref().is_some_and(is_in_the_way);
        is_about && self.pivots.blocked.is_some()
    }
}

/// An error without the part that is meant for the agent.
pub(super) fn plain(error: &str) -> String {
    match error.split_once(" Move them away, or let") {
        Some((what, _)) if is_in_the_way(error) => {
            format!("{what} Move them away, or replace them.")
        }
        _ if needs_place(error) => error.replace("with \"source\"", "beside the cells"),
        _ => error.to_owned(),
    }
}

/// Makes the change that failed, over the cells that were in the way.
pub(super) fn replace(s: &mut AppState) {
    let Some(v) = view_mut(s) else { return };
    let Some(mut ops) = v.pivots.blocked.take() else {
        return;
    };
    v.error = None;
    for op in &mut ops {
        let name = op["op"].as_str().unwrap_or_default();
        if name == "slice" || name.ends_with("_pivot") && name != "delete_pivot" {
            op["overwrite"] = json!(true);
        }
    }
    make(s, ops);
}

/// Makes a change to the pivot table in use, which stays in use.
fn make(s: &mut AppState, ops: Vec<Value>) -> bool {
    if !commit(s) {
        return false;
    }
    let pivot = view(s).and_then(|v| v.pivot()).map(|p| p.name.clone());
    let edit = Change {
        pivot,
        ..new_sheet_of(Change::edit(ops))
    };
    change(s, edit)
}

/// Shows where a new pivot table is made.
fn new_sheet_of(change: Change) -> Change {
    let What::Edit(ops) = &change.what else {
        return change;
    };
    let new = ops.iter().find(|op| op["op"] == "create_pivot");
    let Some(new) = new.cloned() else {
        return change;
    };
    match (new["sheet"].as_str(), new["at"].as_str()) {
        (Some(sheet), _) => change.showing(sheet).choosing(Area::cell(2, 0)),
        (_, Some(at)) => match Area::parse(at.rsplit('!').next().unwrap_or(at)) {
            Some(area) => change.choosing(area),
            None => change,
        },
        _ => change,
    }
}

/// An operation on the pivot table in use.
fn op(v: &SheetView, name: &str, wish: Value) -> Option<Value> {
    let pivot = v.pivot()?;
    let mut op = json!({"op": name, "name": pivot.name, "sheet": v.sheet().name});
    if let (Some(op), Value::Object(wish)) = (op.as_object_mut(), wish) {
        op.extend(wish);
    }
    Some(op)
}

/// Changes the layout of the pivot table in use.
fn wish(s: &mut AppState, wish: Value) {
    if let Some(op) = view(s).and_then(|v| op(v, "change_pivot", wish)) {
        make(s, vec![op]);
    }
}

fn set_field(s: &mut AppState, field: &str, settings: Value) {
    wish(s, json!({"fields": {field: settings}}));
}

/// Reads the data again, from a file that the person chooses when it is not in this workbook.
fn refresh(s: &mut AppState, tx: &mut Tx) {
    let Some(pivot) = view(s).and_then(|v| v.pivot()).cloned() else {
        return;
    };
    if !pivot.cache.source.is_outside() {
        if let Some(op) = view(s).and_then(|v| op(v, "refresh_pivot", json!({}))) {
            make(s, vec![op]);
        }
        return;
    }
    let options = FileDialogOptions {
        title: format!("Choose the file with the data of {}", pivot.name),
        filters: vec![(
            "Workbooks and tables".into(),
            DATA_FILES.map(String::from).to_vec(),
        )],
        ..Default::default()
    };
    tx.open_file(options, move |s: &mut AppState, answer, _| {
        let path = match answer {
            Ok(Some(path)) => path,
            Ok(None) => return,
            Err(err) => {
                if let Some(v) = view_mut(s) {
                    v.error = Some(format!("Could not choose a file. {err}"));
                }
                return;
            }
        };
        // Another file or cell can be in use by now.
        let op = view(s)
            .filter(|v| v.is_in(&pivot))
            .and_then(|v| op(v, "refresh_pivot", json!({"path": path})));
        if let Some(op) = op {
            make(s, vec![op]);
        }
    });
}

fn delete(s: &mut AppState) {
    if let Some(op) = view(s).and_then(|v| op(v, "delete_pivot", json!({}))) {
        make(s, vec![op]);
    }
}

/// The names in one of the lists, as operations write them.
fn names(pivot: &Pivot, place: Place) -> Vec<String> {
    let axis = |axes: &[Axis]| {
        let name = |axis: &Axis| match axis {
            Axis::Field(field) => pivot.field_name(*field).to_string(),
            Axis::Values => VALUES_NAME.to_owned(),
        };
        axes.iter().map(name).collect()
    };
    match place {
        Place::Rows => axis(&pivot.rows),
        Place::Columns => axis(&pivot.columns),
        Place::Filters => {
            let pages = pivot.pages.iter();
            pages
                .map(|p| pivot.field_name(p.field).to_string())
                .collect()
        }
        Place::Values => pivot.data.iter().map(|d| d.name.to_string()).collect(),
    }
}

const VALUES_NAME: &str = cowork_office::sheets::pivot::change::VALUES_NAME;

/// The field at a place in a list. None for the names of the values.
fn field_at(pivot: &Pivot, place: Place, at: usize) -> Option<usize> {
    let of_axis = |axis: &Axis| match axis {
        Axis::Field(field) => Some(*field),
        Axis::Values => None,
    };
    match place {
        Place::Rows => pivot.rows.get(at).and_then(of_axis),
        Place::Columns => pivot.columns.get(at).and_then(of_axis),
        Place::Filters => pivot.pages.get(at).map(|p| p.field),
        Place::Values => pivot.data.get(at).map(|d| d.field),
    }
}

/// Puts a field at the end of a list.
fn add(s: &mut AppState, place: Place, field: &str) {
    let Some(pivot) = view(s).and_then(|v| v.pivot()) else {
        return;
    };
    let mut list = names(pivot, place);
    list.push(field.to_owned());
    wish(s, json!({place.key(): list}));
}

/// Moves a field up or down in its list.
fn shift(s: &mut AppState, place: Place, at: usize, to: usize) {
    let Some(pivot) = view(s).and_then(|v| v.pivot()) else {
        return;
    };
    let mut list = names(pivot, place);
    if at < list.len() && to < list.len() {
        list.swap(at, to);
        wish(s, json!({place.key(): list}));
    }
}

/// Takes a field out of its list, and puts it into another one when that is given.
fn put(s: &mut AppState, place: Place, at: usize, to: Option<Place>) {
    let Some(pivot) = view(s).and_then(|v| v.pivot()) else {
        return;
    };
    let mut list = names(pivot, place);
    if at >= list.len() {
        return;
    }
    let mut own = list.remove(at);
    if place == Place::Values
        && let Some(field) = field_at(pivot, place, at)
    {
        own = pivot.field_name(field).to_string();
    }
    let mut lists = json!({place.key(): list});
    if let Some(to) = to {
        let mut list = names(pivot, to);
        // A field stands only once outside of the values.
        if to == Place::Values || !list.contains(&own) {
            list.push(own);
        }
        lists[to.key()] = json!(list);
    }
    wish(s, lists);
}

/// Changes one of the values and leaves the others as they are.
fn set_value(s: &mut AppState, at: usize, settings: Value) {
    let pivot = view(s).and_then(|v| v.pivot());
    if let Some(own) = pivot.and_then(|p| value_wish(p, at, settings)) {
        wish(s, own);
    }
}

/// The list of values with other settings for one of them.
fn value_wish(pivot: &Pivot, at: usize, settings: Value) -> Option<Value> {
    let own = pivot.data.get(at)?;
    let field = pivot.field_name(own.field);
    let mut value = json!({"field": &*field});
    // A name that says the function follows it, and one that a person gave stays.
    let is_usual = own
        .name
        .starts_with(&format!("{} of ", own.function.caption()));
    if !is_usual || settings.get("function").is_none() {
        value["name"] = json!(&*own.name);
    }
    if let (Some(value), Value::Object(settings)) = (value.as_object_mut(), settings) {
        value.extend(settings);
    }
    let mut list: Vec<Value> = names(pivot, Place::Values)
        .into_iter()
        .map(Value::from)
        .collect();
    list[at] = value;
    Some(json!({"values": list}))
}

/// Opens the list of a field's items.
fn choose_items(s: &mut AppState, field: usize, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    let Some(pivot) = v.pivot().cloned() else {
        return;
    };
    let only = pivot.pages.iter().find(|p| p.field == field);
    let only = only.and_then(|p| p.item);
    let items = pivot.fields[field].items.iter().enumerate();
    let hidden = items
        .filter(|(_, i)| i.hidden || only.is_some_and(|only| only != i.item))
        .map(|(at, _)| at)
        .collect();
    v.pivots.task = Some(Task::Items {
        pivot,
        field,
        query: TextEdit::default(),
        hidden,
    });
    tx.focus_when_shown(panel::SEARCH, false);
}

fn apply_items(s: &mut AppState) {
    let Some(v) = view_mut(s) else { return };
    let task = v.pivots.task.take();
    let Some(Task::Items {
        pivot,
        field,
        hidden,
        ..
    }) = task
    else {
        return;
    };
    let items = &pivot.fields[field].items;
    let shown = items.iter().enumerate();
    let (hidden, shown): (Vec<_>, Vec<_>) = shown
        .filter(|(_, item)| !item.gone)
        .partition(|(at, _)| hidden.contains(at));
    let names = |items: &[(usize, &PivotItem)]| -> Vec<String> {
        let name = |(_, item): &(usize, &PivotItem)| pivot.item_name(field, item);
        items.iter().map(name).collect()
    };
    // The shorter list says the same. An empty one shows everything.
    let settings = if hidden.is_empty() {
        json!({"show": []})
    } else if hidden.len() < shown.len() {
        json!({"hide": names(&hidden)})
    } else {
        json!({"show": names(&shown)})
    };
    set_field(s, &pivot.field_name(field), settings);
}

/// Opens the form for another source.
fn choose_source(s: &mut AppState, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    let Some(pivot) = v.pivot().cloned() else {
        return;
    };
    let source = selected(&words::source(&pivot));
    v.pivots.task = Some(Task::Source { pivot, source });
    tx.focus_when_shown(SOURCE, false);
}

fn selected(text: &str) -> TextEdit {
    let mut edit = TextEdit::new(text);
    edit.set_selection(0, text.len());
    edit
}

/// The data that a new pivot table most likely reads: the table or the filled cells around the
/// chosen one.
fn likely_source(v: &SheetView) -> String {
    let own = v.area();
    let table = v.sheet().tables.iter().find(|t| t.area.covers(own));
    match table {
        Some(table) => table.name.clone(),
        None => v.named(region(v)),
    }
}

/// Opens the form for a new pivot table, or shows and hides the panel of the one in use.
fn toggle(s: &mut AppState, tx: &mut Tx) {
    if !commit(s) {
        return;
    }
    let Some(v) = view_mut(s) else { return };
    if v.shows_panel() {
        v.pivots.is_closed = v.pivot().is_some();
        v.pivots.task = None;
        tx.focus(INPUT, false);
    } else if v.pivot().is_some() {
        show(s);
    } else {
        let source = selected(&likely_source(v));
        v.pivots.task = Some(Task::New {
            source,
            on_new_sheet: true,
        });
        tx.focus_when_shown(SOURCE, false);
    }
}

pub(super) fn show(s: &mut AppState) {
    if let Some(v) = view_mut(s) {
        v.pivots.is_closed = false;
    }
}

fn end_task(s: &mut AppState, tx: &mut Tx) {
    if let Some(v) = view_mut(s) {
        v.pivots.task = None;
    }
    tx.focus(INPUT, false);
}

/// A name for a new sheet.
fn free_sheet_name(sheets: &[Sheet]) -> String {
    let is_free = |name: &String| {
        let lower = name.to_lowercase();
        !sheets.iter().any(|s| s.name.to_lowercase() == lower)
    };
    let mut names = (1..).map(|n| format!("Pivot{n}"));
    names.find(is_free).unwrap_or_default()
}

/// Does what the form says. It stays open when that fails.
fn finish_form(s: &mut AppState, tx: &mut Tx) {
    let Some(v) = view(s) else { return };
    let op = match v.task() {
        Some(Task::New {
            source,
            on_new_sheet,
        }) => {
            let mut op = json!({"op": "create_pivot", "source": source.text.trim()});
            if *on_new_sheet {
                op["sheet"] = json!(free_sheet_name(&v.book.sheets));
            } else {
                let (row, col) = v.cursor;
                op["at"] = json!(v.named(Area::cell(row, col)));
            }
            Some(op)
        }
        Some(Task::Source { source, .. }) => {
            op(v, "change_pivot", json!({"source": source.text.trim()}))
        }
        Some(Task::File { path, source, .. }) => op(
            v,
            "refresh_pivot",
            json!({"path": path, "source": source.text.trim()}),
        ),
        Some(Task::Form(form)) => match form.wish() {
            Ok(wish) => op(v, "change_pivot", wish),
            Err(message) => {
                if let Some(v) = view_mut(s) {
                    v.error = Some(message);
                }
                return;
            }
        },
        _ => None,
    };
    finish(s, op, tx);
}

/// Makes the change of a form, and closes the form when that works.
fn finish(s: &mut AppState, op: Option<Value>, tx: &mut Tx) {
    let Some(op) = op else { return };
    if make(s, vec![op])
        && let Some(v) = view_mut(s)
    {
        v.pivots.task = None;
        v.pivots.is_closed = false;
        tx.focus(INPUT, false);
    }
}

/// The button that makes a pivot table, or shows the fields of the one in use.
pub(super) fn button(v: &SheetView, k: &Kit, t: &ThemeTokens) -> El {
    let label = match (v.pivot().is_some(), v.shows_panel()) {
        (true, true) => "Hide pivot table fields",
        (true, false) => "Show pivot table fields",
        (false, _) => "Insert pivot table",
    };
    ToolbarButton::new(&icons::PIVOT, label)
        .toggled(v.shows_panel())
        .disabled(v.picked.is_some())
        .on_click_tx(toggle)
        .build(k, t)
        .key(BUTTON)
}

fn refresh_label(pivot: &Pivot) -> &'static str {
    if pivot.cache.source.is_outside() {
        "Refresh from file…"
    } else {
        "Refresh pivot table"
    }
}

/// The rows for a pivot table in the menu of the cells.
pub(super) fn cell_rows(v: &SheetView, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let Some(pivot) = v.pivot() else {
        return Vec::new();
    };
    let refresh =
        sheet_menus::item(refresh_label(pivot), refresh).disabled(pivot.why_only_excel().is_some());
    let mut rows = vec![refresh.build(k, t)];
    if !v.shows_panel() {
        rows.push(sheet_menus::item("Show pivot table fields", |s, _| show(s)).build(k, t));
    }
    rows
}

fn open(s: &mut AppState, choice: Choice) {
    if commit(s)
        && let Some(v) = view_mut(s)
    {
        v.menu = Some(Menu::Pivot(choice));
    }
}
