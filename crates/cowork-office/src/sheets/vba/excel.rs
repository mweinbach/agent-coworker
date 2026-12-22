//! The objects of Excel that macros use, on top of the workbook in memory.

mod advanced;
mod application;
mod breaks;
mod cell_parts;
mod cell_styles;
mod charts;
mod comments;
mod conditions;
pub mod events;
mod features;
mod fills;
mod filters;
mod links;
mod looks;
mod names;
mod order;
mod outline;
mod page;
mod paste;
mod pivot_fields;
mod pivot_state;
mod pivot_table;
mod pivots;
mod properties;
mod protect;
mod range;
mod range_edit;
mod range_find;
pub mod schedule;
mod shape_looks;
mod shapes;
mod sheets;
mod solve;
mod split;
mod table_design;
mod tables;
mod totals;
mod validation;
mod windows;
mod worksheet_function;

use std::collections::HashMap;
use std::rc::Rc;

use super::book::{Areas, Book, Known};
use super::convert::{to_long, to_text};
use super::eval::Args;
use super::fault::{Fault, Res, message};
use super::machine::Machine;
use super::objects::{Content, Object};
use super::value::Value;
use crate::sheets::model::{self, Area, ErrorKind};
use cell_parts::CellPart;
use charts::NewChart;
use features::Feature;
use filters::FilterThing;
use order::Sorting;
use pivot_state::OpenPivot;
use pivots::PivotThing;

/// How a range counts and what it gives one by one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Cells,
    Rows,
    Columns,
}

#[derive(Debug, Clone)]
pub struct Range {
    pub sheet: u32,
    pub areas: Areas,
    pub by: By,
}

impl Range {
    /// The first area. A range whose cells were all deleted has none.
    pub fn first(&self) -> Res<Area> {
        let area = self.areas.borrow().first().copied();
        area.ok_or_else(|| Fault::with(424, "The cells of the range were deleted."))
    }

    pub fn all(&self) -> Res<Vec<Area>> {
        self.first()?;
        Ok(self.areas.borrow().clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SheetKind {
    All,
    Worksheets,
    Charts,
    /// The sheets of a list of names, as in `Sheets(Array("A", "B"))`.
    Listed(Rc<[u32]>),
}

/// Something of Excel.
#[derive(Debug, Clone)]
pub enum Thing {
    Application,
    WorksheetFunction,
    Workbooks,
    Workbook,
    Window,
    Sheets(SheetKind),
    Sheet(u32),
    Tab(u32),
    Range(Range),
    Areas(Range),
    CellPart(Range, CellPart),
    Font(Range),
    Interior(Range),
    /// All borders, or those of one side by its number in Excel.
    Borders(Range, Option<i32>),
    Validation(Range),
    Conditions(Range),
    /// A rule that was added, by the place of its operation.
    Condition(usize),
    ConditionFont(usize),
    ConditionFill(usize),
    /// A color of a color scale, or the bar of a data bar.
    ConditionColor(usize, usize),
    Comment(Range),
    Links(u32, Option<Range>),
    /// The names of the workbook, or only those of one sheet.
    Names(Option<u32>),
    Name(String, Option<u32>),
    Tables(u32),
    Table(String),
    TableColumns(String),
    TableColumn(String, u32),
    TableRows(String),
    TableRow(String, u32),
    TableStyle(String),
    Outline(u32),
    Sort(u32, Option<String>),
    SortFields(u32),
    /// One key of a sort, and the color that it looks for.
    SortField(u32, usize),
    SortColor(u32, usize),
    Filter(FilterThing),
    Page(u32),
    /// Charts only, or all drawings of a sheet.
    Drawings(u32, bool),
    /// A chart, picture, or shape of the file, by its name and its place among those with it.
    Drawing(u32, String, usize),
    Chart(u32, String, usize),
    NewDrawing(usize),
    NewChart(usize),
    ChartTitle(Box<Thing>),
    ChartLegend(usize),
    ChartAxis(usize, i32),
    AxisTitle(usize, i32),
    SeriesList(usize),
    Series(usize, usize),
    Pivot(PivotThing),
    Feature(Feature),
    /// A part whose looks stay as they are, whatever the macro asks for.
    Decoration,
}

pub struct Excel<'a> {
    pub book: Book<'a>,
    /// The name of the file, without its folder.
    pub file_name: String,
    /// The names of the module of the workbook and of those of the sheets, in lower case.
    workbook_module: String,
    sheet_modules: HashMap<u32, String>,
    application: Rc<Object>,
    active: u32,
    selections: HashMap<u32, Range>,
    /// The cells that were copied, and whether they were cut.
    clipboard: Option<(Range, bool)>,
    /// Settings that change nothing here, but that a macro may read again.
    settings: HashMap<String, Value>,
    sorting: HashMap<u32, Sorting>,
    /// The cells whose rows an advanced filter hides.
    filters: HashMap<u32, Range>,
    /// What the last look of a cell on the screen was made from.
    known_looks: Option<cell_parts::KnownLooks>,
    /// Orders that a macro made for sorting.
    custom_lists: Vec<Vec<String>>,
    last_find: Option<range_find::Search>,
    charts: Vec<NewChart>,
    /// The charts and pictures that each sheet had at the start. New ones come after them.
    old_drawings: HashMap<u32, usize>,
    active_chart: Option<Thing>,
    shapes: shapes::Shapes,
    /// The sheets that are selected together.
    chosen_sheets: Vec<u32>,
    open_fill: Option<fills::OpenFill>,
    open_rule: Option<validation::OpenRule>,
    /// Cell styles that the macro made or changed.
    styles: Vec<cell_styles::OwnStyle>,
    given_styles: Vec<(u32, Area, String)>,
    /// The name of the shape or button whose click started the macro, when it is known.
    pub caller: Option<String>,
    /// Old and new names of tables, for variables that still know the old one.
    renamed_tables: Vec<(String, String)>,
    /// The same for the values of pivot tables, with the part of the pivot table before them.
    renamed_values: Vec<(String, String, String)>,
    /// The pivot table that is being changed.
    open_pivot: Option<OpenPivot>,
    /// Things that were left out, for the person.
    pub notes: Vec<String>,
    /// Nothing unless a person turned macros on for the workbook.
    events: Option<events::Events>,
    schedule: schedule::Schedule,
}

impl<'a> Excel<'a> {
    pub fn new(book: Book<'a>, file_name: &str, modules: (String, Vec<String>)) -> Self {
        let sheets = modules.1.into_iter().enumerate();
        Self {
            active: book.id(book.model.active.min(book.model.sheets.len() - 1)),
            sheet_modules: sheets.map(|(i, name)| (book.id(i), name)).collect(),
            workbook_module: modules.0,
            old_drawings: book
                .model
                .sheets
                .iter()
                .enumerate()
                .map(|(i, s)| (book.id(i), s.drawings.len()))
                .collect(),
            book,
            file_name: file_name.to_owned(),
            application: Object::new(Content::Excel(Thing::Application)),
            selections: HashMap::new(),
            clipboard: None,
            settings: HashMap::new(),
            sorting: HashMap::new(),
            filters: HashMap::new(),
            custom_lists: Vec::new(),
            known_looks: None,
            last_find: None,
            charts: Vec::new(),
            active_chart: None,
            shapes: shapes::Shapes::default(),
            chosen_sheets: Vec::new(),
            open_fill: None,
            open_rule: None,
            styles: Vec::new(),
            given_styles: Vec::new(),
            caller: None,
            renamed_tables: Vec::new(),
            renamed_values: Vec::new(),
            open_pivot: None,
            notes: Vec::new(),
            events: None,
            schedule: schedule::Schedule::default(),
        }
    }

    pub fn application(&self) -> Rc<Object> {
        self.application.clone()
    }

    /// The workbook or sheet that the module with this name belongs to.
    pub fn document(&self, module: &str) -> Option<Rc<Object>> {
        if module == self.workbook_module {
            return Some(Object::new(Content::Excel(Thing::Workbook)));
        }
        let sheet = self
            .sheet_modules
            .iter()
            .find(|(_, name)| **name == *module)?
            .0;
        self.book.index(*sheet).ok()?;
        Some(Object::new(Content::Excel(Thing::Sheet(*sheet))))
    }

    /// The name of the module of a workbook or sheet, in lower case.
    pub fn code_name(&self, thing: &Thing) -> Option<String> {
        match thing {
            Thing::Workbook => Some(self.workbook_module.clone()),
            Thing::Sheet(id) => self.sheet_modules.get(id).cloned(),
            _ => None,
        }
    }

    /// The sheet to show after the macro, and the cells that are selected on it.
    pub fn view(&self) -> (String, Option<Area>) {
        let name = self
            .book
            .sheet(self.active)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let selection = self.selections.get(&self.active);
        (name, selection.and_then(|s| s.first().ok()))
    }

    /// The name that a table has now.
    fn table_name(&self, name: &str) -> String {
        let mut name = name.to_owned();
        for (old, new) in &self.renamed_tables {
            if old.eq_ignore_ascii_case(&name) {
                name.clone_from(new);
            }
        }
        name
    }

    fn note(&mut self, text: &str) {
        if !self.notes.iter().any(|n| n == text) && self.notes.len() < 50 {
            self.notes.push(text.to_owned());
        }
    }

    fn range(&mut self, sheet: u32, areas: Vec<Area>, by: By) -> Value {
        Object::excel(Thing::Range(self.new_range(sheet, areas, by)))
    }

    fn new_range(&mut self, sheet: u32, areas: Vec<Area>, by: By) -> Range {
        Range {
            sheet,
            areas: self.book.areas(sheet, areas),
            by,
        }
    }

    fn cells(&mut self, sheet: u32, area: Area) -> Value {
        self.range(sheet, vec![area], By::Cells)
    }

    fn selection(&mut self) -> Range {
        if let Some(selection) = self.selections.get(&self.active)
            && selection.first().is_ok()
        {
            return selection.clone();
        }
        self.new_range(self.active, vec![Area::cell(0, 0)], By::Cells)
    }
}

/// What macros keep of Excel between runs, while the workbook is changed by others.
#[derive(Default)]
pub struct Kept {
    pub known: Known,
    settings: HashMap<String, Value>,
    selections: HashMap<u32, Range>,
    renamed_tables: Vec<(String, String)>,
    shapes: Vec<shapes::Known>,
    events: Option<events::Events>,
    schedule: schedule::Schedule,
}

impl Excel<'_> {
    pub fn keep(&mut self) -> Kept {
        Kept {
            known: self.book.known(),
            settings: std::mem::take(&mut self.settings),
            selections: std::mem::take(&mut self.selections),
            renamed_tables: std::mem::take(&mut self.renamed_tables),
            shapes: std::mem::take(&mut self.shapes.known),
            events: self.events.take(),
            schedule: std::mem::take(&mut self.schedule),
        }
    }

    pub fn go_on(&mut self, kept: Kept) {
        self.settings = kept.settings;
        self.selections = kept.selections;
        self.shapes.known = kept.shapes;
        // An undone change can have given a table its old name back.
        let names = kept.renamed_tables.iter().map(|(old, _)| {
            let new = kept.renamed_tables.iter().fold(old, |name, (from, to)| {
                if from.eq_ignore_ascii_case(name) {
                    to
                } else {
                    name
                }
            });
            (old.clone(), new.clone())
        });
        let tables = || self.book.model.sheets.iter().flat_map(|s| &s.tables);
        let has = |name: &str| tables().any(|t| t.name.eq_ignore_ascii_case(name));
        self.renamed_tables = names.filter(|(old, new)| has(new) && !has(old)).collect();
        self.schedule = kept.schedule;
        self.events = kept.events;
        self.book.track(self.events.is_some());
    }

    pub fn shown_sheet(&self) -> u32 {
        self.active
    }

    /// Takes over which sheet is shown and which cells are chosen on it.
    pub fn look_at(&mut self, sheet: &str, areas: &[Area]) {
        let Some(index) = self.book.model.sheet_index(sheet) else {
            return;
        };
        self.active = self.book.id(index);
        let is_known = (self.selections.get(&self.active))
            .is_some_and(|known| *known.areas.borrow() == *areas);
        if !is_known && !areas.is_empty() {
            let range = self.new_range(self.active, areas.to_vec(), By::Cells);
            self.selections.insert(self.active, range);
        }
        self.see();
    }
}

impl Thing {
    /// Whether it still means the same after the workbook was opened again. Others are known by
    /// their place in what one run did.
    pub fn is_lasting(&self) -> bool {
        match self {
            Self::ChartTitle(chart) => chart.is_lasting(),
            Self::Condition(_)
            | Self::ConditionFont(_)
            | Self::ConditionFill(_)
            | Self::ConditionColor(..)
            | Self::NewDrawing(_)
            | Self::NewChart(_)
            | Self::ChartLegend(_)
            | Self::ChartAxis(..)
            | Self::AxisTitle(..)
            | Self::SeriesList(_)
            | Self::Series(..) => false,
            _ => true,
        }
    }
}

/// The value of a cell as a macro gets it.
fn from_model(value: &model::Value) -> Value {
    match value {
        model::Value::Empty => Value::Empty,
        model::Value::Number(v) => Value::Double(*v),
        model::Value::Text(text) => Value::text(&**text),
        model::Value::Bool(v) => Value::Bool(*v),
        model::Value::Error(error) => Value::Error(error_number(*error)),
    }
}

const ERRORS: [(ErrorKind, i32); 9] = [
    (ErrorKind::Null, 2000),
    (ErrorKind::Div0, 2007),
    (ErrorKind::Value, 2015),
    (ErrorKind::Ref, 2023),
    (ErrorKind::Name, 2029),
    (ErrorKind::Num, 2036),
    (ErrorKind::Na, 2042),
    (ErrorKind::Spill, 2045),
    (ErrorKind::Calc, 2050),
];

fn error_number(error: ErrorKind) -> i32 {
    ERRORS.iter().find(|e| e.0 == error).map_or(2015, |e| e.1)
}

fn error_of(number: i32) -> Option<ErrorKind> {
    ERRORS.iter().find(|e| e.1 == number).map(|e| e.0)
}

/// Members of Application that need no object before them.
pub fn is_global(name: &str) -> bool {
    [
        "application",
        "range",
        "cells",
        "rows",
        "columns",
        "activesheet",
        "activecell",
        "selection",
        "activeworkbook",
        "thisworkbook",
        "workbooks",
        "worksheets",
        "sheets",
        "charts",
        "names",
        "worksheetfunction",
        "union",
        "intersect",
        "evaluate",
        "activewindow",
        "windows",
        "calculate",
        "activechart",
    ]
    .contains(&name)
}

/// Members of a sheet or workbook that code in its own module uses without naming it.
pub fn is_own(document: Option<&Rc<Object>>, name: &str) -> bool {
    match document.and_then(|d| d.as_excel()) {
        Some(Thing::Sheet(_)) => [
            "range",
            "cells",
            "rows",
            "columns",
            "usedrange",
            "name",
            "shapes",
            "listobjects",
            "chartobjects",
            "protect",
            "unprotect",
            "pagesetup",
            "autofiltermode",
            "autofilter",
            "visible",
            "index",
            "hyperlinks",
            "codename",
            "showalldata",
            "pivottables",
            "activate",
            "select",
            "sort",
            "outline",
            "comments",
            "commentsthreaded",
            "hpagebreaks",
            "vpagebreaks",
            "resetallpagebreaks",
            "buttons",
            "textboxes",
            "drawingobjects",
            "tab",
            "protectcontents",
            "protection",
            "scrollarea",
            "enableselection",
        ]
        .contains(&name),
        Some(Thing::Workbook) => [
            "sheets",
            "worksheets",
            "names",
            "name",
            "path",
            "fullname",
            "save",
            "saveas",
            "close",
            "activesheet",
            "protect",
            "unprotect",
            "codename",
            "refreshall",
            "saved",
            "styles",
            "theme",
            "builtindocumentproperties",
            "customdocumentproperties",
            "protectstructure",
        ]
        .contains(&name),
        _ => false,
    }
}

const CLASSES: &[&str] = &[
    "application",
    "workbook",
    "workbooks",
    "worksheet",
    "worksheets",
    "sheets",
    "range",
    "areas",
    "outline",
    "font",
    "interior",
    "borders",
    "border",
    "validation",
    "formatconditions",
    "formatcondition",
    "comment",
    "comments",
    "commentthreaded",
    "commentsthreaded",
    "hyperlinks",
    "hyperlink",
    "hpagebreak",
    "hpagebreaks",
    "vpagebreak",
    "vpagebreaks",
    "protection",
    "alloweditrange",
    "alloweditranges",
    "documentproperty",
    "documentproperties",
    "style",
    "styles",
    "names",
    "name",
    "listobjects",
    "listobject",
    "listcolumns",
    "listcolumn",
    "listrows",
    "listrow",
    "tablestyle",
    "sort",
    "sortfields",
    "sortfield",
    "autofilter",
    "filters",
    "filter",
    "pagesetup",
    "chartobjects",
    "chartobject",
    "shapes",
    "shape",
    "shaperange",
    "textframe",
    "textframe2",
    "fillformat",
    "lineformat",
    "button",
    "textbox",
    "picture",
    "chart",
    "charttitle",
    "legend",
    "axis",
    "axistitle",
    "seriescollection",
    "series",
    "window",
    "windows",
    "tab",
    "worksheetfunction",
    "colorscale",
    "databar",
    "top10",
    "pivotcaches",
    "pivotcache",
    "pivottables",
    "pivottable",
    "pivotfields",
    "pivotfield",
    "pivotitems",
    "pivotitem",
];

pub fn is_class(name: &str) -> bool {
    CLASSES.contains(&name)
}

pub fn type_name(thing: &Thing) -> &'static str {
    match thing {
        Thing::Application => "Application",
        Thing::WorksheetFunction => "WorksheetFunction",
        Thing::Workbooks => "Workbooks",
        Thing::Workbook => "Workbook",
        Thing::Window => "Window",
        Thing::Sheets(_) => "Sheets",
        Thing::Sheet(_) => "Worksheet",
        Thing::Tab(_) => "Tab",
        Thing::Range(_) => "Range",
        Thing::Areas(_) => "Areas",
        Thing::Font(_) | Thing::ConditionFont(_) => "Font",
        Thing::CellPart(_, part) => part.type_name(),
        Thing::Interior(_) | Thing::ConditionFill(_) => "Interior",
        Thing::Borders(_, None) => "Borders",
        Thing::Borders(_, Some(_)) => "Border",
        Thing::Validation(_) => "Validation",
        Thing::Conditions(_) => "FormatConditions",
        Thing::Condition(_) => "FormatCondition",
        Thing::Comment(_) => "Comment",
        Thing::Links(..) => "Hyperlinks",
        Thing::Names(_) => "Names",
        Thing::Name(..) => "Name",
        Thing::Tables(_) => "ListObjects",
        Thing::Table(_) => "ListObject",
        Thing::TableColumns(_) => "ListColumns",
        Thing::TableColumn(..) => "ListColumn",
        Thing::TableRows(_) => "ListRows",
        Thing::TableRow(..) => "ListRow",
        Thing::TableStyle(_) => "TableStyle",
        Thing::Outline(_) => "Outline",
        Thing::Sort(..) => "Sort",
        Thing::SortFields(_) => "SortFields",
        Thing::SortField(..) => "SortField",
        Thing::SortColor(..) => "SortOnValue",
        Thing::Filter(part) => filters::type_name(part),
        Thing::Page(_) => "PageSetup",
        Thing::Drawings(_, true) => "ChartObjects",
        Thing::Drawings(_, false) => "Shapes",
        Thing::Drawing(..) | Thing::NewDrawing(_) => "ChartObject",
        Thing::Chart(..) | Thing::NewChart(_) => "Chart",
        Thing::ChartTitle(_) => "ChartTitle",
        Thing::ChartLegend(_) => "Legend",
        Thing::ChartAxis(..) => "Axis",
        Thing::AxisTitle(..) => "AxisTitle",
        Thing::SeriesList(_) => "SeriesCollection",
        Thing::Series(..) => "Series",
        Thing::ConditionColor(..) => "FormatColor",
        Thing::Pivot(part) => pivots::type_name(part),
        Thing::Feature(feature) => features::type_name(feature),
        Thing::Decoration => "Format",
    }
}

/// Whether something is of a class, by the name of the class in lower case.
pub fn is_a(thing: &Thing, class: &str) -> bool {
    let own = type_name(thing).to_lowercase();
    own == class
        || class == "object"
        || match thing {
            Thing::Sheets(_) => class == "worksheets",
            Thing::Drawing(..) | Thing::NewDrawing(_) => class == "shape",
            Thing::Condition(_) => matches!(class, "colorscale" | "databar" | "top10"),
            Thing::Feature(feature) => features::is_a(feature, class),
            _ => false,
        }
}

pub fn is_same(a: &Thing, b: &Thing) -> bool {
    match (a, b) {
        (Thing::Application, Thing::Application) | (Thing::Workbook, Thing::Workbook) => true,
        (Thing::Sheet(a), Thing::Sheet(b)) => a == b,
        (Thing::Table(a), Thing::Table(b)) => a == b,
        (Thing::Name(a, b), Thing::Name(c, d)) => (a, b) == (c, d),
        (Thing::Feature(a), Thing::Feature(b)) => features::is_same(a, b),
        (Thing::Range(a), Thing::Range(b)) => Rc::ptr_eq(&a.areas, &b.areas),
        (Thing::NewDrawing(a), Thing::NewDrawing(b)) | (Thing::NewChart(a), Thing::NewChart(b)) => {
            a == b
        }
        (Thing::Pivot(a), Thing::Pivot(b)) => a == b,
        (Thing::Drawing(a, b, c), Thing::Drawing(d, e, f)) => (a, b, c) == (d, e, f),
        _ => false,
    }
}

fn no_member<T>() -> Res<T> {
    Err(Fault::new(438))
}

/// Says which member is missing.
fn named(mut fault: Box<Fault>, thing: &Thing, name: &str) -> Box<Fault> {
    if fault.number == 438 && fault.text == message(438) {
        fault.text = match name {
            "" => format!("{} has no value of its own.", type_name(thing)),
            name => format!("{}.{name} cannot be used here.", type_name(thing)),
        };
    }
    fault
}

fn object(thing: Thing) -> Res {
    Ok(Object::excel(thing))
}

/// The numbers of an RGB color as VBA puts them in one number.
fn color_number([r, g, b]: [u8; 3]) -> Value {
    Value::Long(i32::from(r) | i32::from(g) << 8 | i32::from(b) << 16)
}

fn color_text(value: &Value) -> Res<String> {
    // Recorded macros have more bits, which say where Excel took the color from.
    let v = to_long(value)?;
    Ok(format!(
        "#{:02X}{:02X}{:02X}",
        v & 255,
        v >> 8 & 255,
        v >> 16 & 255
    ))
}

impl Machine<'_> {
    /// Asks something of Excel for a member. An empty name is the default member.
    pub fn excel_get(&mut self, thing: &Thing, name: &str, args: &Args) -> Res {
        let is_first = self.excel.enter();
        let result = self
            .get(thing, name, args)
            .map_err(|fault| named(fault, thing, name));
        self.leave(is_first, result)
    }

    /// Tells the events what a member did, unless it was used by another member.
    fn leave<T>(&mut self, is_first: bool, result: Res<T>) -> Res<T> {
        if is_first {
            self.excel.set_inside(false);
            if result.is_ok() {
                self.tell_events()?;
            }
        }
        result
    }

    fn get(&mut self, thing: &Thing, name: &str, args: &Args) -> Res {
        self.leave_pivot(thing, name)?;
        match (thing, name) {
            (_, "application") => return Ok(Value::Object(self.excel.application())),
            // Who made it does not matter to a macro.
            (_, "creator") => return Ok(Value::Long(1_480_803_660)),
            _ => {}
        }
        match thing {
            Thing::Application => self.application_get(name, args),
            Thing::WorksheetFunction => self.worksheet_function(name, args.all(), true),
            Thing::Workbooks => self.workbooks_get(name, args),
            Thing::Workbook => self.workbook_get(name, args),
            Thing::Window => self.window_get(name, args),
            Thing::Sheets(kind) => self.sheets_get(kind, name, args),
            Thing::Sheet(id) => self.sheet_get(*id, name, args),
            Thing::Tab(id) => self.tab_get(*id, name),
            Thing::Range(range) => self.range_get(range, name, args),
            Thing::Areas(range) => self.areas_get(range, name, args),
            Thing::CellPart(range, part) => self.cell_part_get(range, *part, name, args),
            Thing::Font(range) => self.font_get(range, name),
            Thing::Interior(range) => self.interior_get(range, name),
            Thing::Borders(range, side) => self.borders_get(range, *side, name, args),
            Thing::Validation(range) => self.validation_get(range, name, args),
            Thing::Conditions(range) => self.conditions_get(range, name, args),
            Thing::Condition(at) => self.condition_get(*at, name, args),
            Thing::ConditionFont(_) | Thing::ConditionFill(_) => no_member(),
            Thing::Comment(range) => self.comment_get(range, name, args),
            Thing::Links(sheet, range) => self.links_get(*sheet, range.as_ref(), name, args),
            Thing::Names(sheet) => self.names_get(*sheet, name, args),
            Thing::Name(defined, sheet) => self.name_get(defined, *sheet, name),
            Thing::Tables(sheet) => self.tables_get(*sheet, name, args),
            Thing::Table(table) => self.table_get(table, name, args),
            Thing::TableColumns(table) => self.table_columns_get(table, name, args),
            Thing::TableColumn(table, at) => self.table_column_get(table, *at, name),
            Thing::TableRows(table) => self.table_rows_get(table, name, args),
            Thing::TableRow(table, at) => self.table_row_get(table, *at, name),
            Thing::TableStyle(style) => self.table_style_get(style, name, args),
            Thing::Outline(sheet) => self.outline_get(*sheet, name, args),
            Thing::Sort(sheet, table) => self.sort_get(*sheet, table.as_deref(), name, args),
            Thing::SortFields(sheet) => self.sort_fields_get(*sheet, name, args),
            Thing::SortField(sheet, at) => self.sort_field_get(*sheet, *at, name, args),
            Thing::SortColor(sheet, at) => self.sort_color_get(*sheet, *at, name),
            Thing::Filter(part) => self.filter_get(part, name, args),
            Thing::Page(sheet) => self.page_get(*sheet, name, args),
            Thing::Drawings(sheet, only_charts) => {
                if name.starts_with("add") {
                    self.excel.book.guard_part(*sheet, "objects")?;
                }
                match only_charts {
                    true => self.drawings_get(*sheet, true, name, args),
                    false => self.shapes_get(*sheet, name, args),
                }
            }
            Thing::Drawing(sheet, drawing, nth) => self.drawing_get(*sheet, drawing, *nth, name),
            Thing::NewDrawing(at) => self.new_drawing_get(*at, name),
            Thing::Chart(..) | Thing::NewChart(_) => self.chart_get(thing, name, args),
            Thing::ChartTitle(chart) => self.chart_title_get(chart, name),
            Thing::ChartLegend(_) | Thing::ChartAxis(..) | Thing::AxisTitle(..) => {
                self.chart_part_get(thing, name)
            }
            Thing::SeriesList(at) => self.series_list_get(*at, name, args),
            Thing::Series(at, nth) => self.series_get(*at, *nth, name),
            Thing::ConditionColor(at, nth) => match name {
                "formatcolor" | "barcolor" => object(Thing::ConditionColor(*at, *nth)),
                _ => no_member(),
            },
            Thing::Pivot(part) => self.pivot_get(part, name, args),
            Thing::Feature(feature) => self.feature_get(feature, name, args),
            Thing::Decoration => {
                args.all();
                object(Thing::Decoration)
            }
        }
    }

    pub fn excel_put(&mut self, thing: &Thing, name: &str, args: &Args, value: Value) -> Res<()> {
        let is_first = self.excel.enter();
        let result = self
            .put(thing, name, args, value)
            .map_err(|fault| named(fault, thing, name));
        self.leave(is_first, result)
    }

    fn put(&mut self, thing: &Thing, name: &str, args: &Args, value: Value) -> Res<()> {
        self.leave_pivot(thing, name)?;
        match thing {
            Thing::Application => self.application_put(name, value),
            Thing::Workbook => self.workbook_put(name, value),
            Thing::Window => self.window_put(name, value),
            Thing::Sheet(id) => self.sheet_put(*id, name, value),
            Thing::Sheets(SheetKind::Listed(sheets)) => {
                for id in sheets.iter() {
                    self.sheet_put(*id, name, value.clone())?;
                }
                Ok(())
            }
            Thing::Tab(id) => self.tab_put(*id, name, value),
            Thing::Range(range) => self.range_put(range, name, args, value),
            Thing::Font(range) => self.font_put(range, name, value),
            Thing::Interior(range) => self.interior_put(range, name, value),
            Thing::CellPart(range, part) => self.cell_part_put(range, *part, name, value),
            Thing::Borders(range, side) => self.borders_put(range, *side, name, value),
            Thing::Validation(range) => self.validation_put(range, name, value),
            Thing::Condition(at) => self.condition_put(*at, name, value),
            Thing::ConditionFont(at) => self.condition_look_put(*at, false, name, value),
            Thing::ConditionFill(at) => self.condition_look_put(*at, true, name, value),
            Thing::Comment(range) => self.comment_put(range, name, &value),
            Thing::Name(defined, sheet) => self.name_put(defined, *sheet, name, value),
            Thing::Table(table) => self.table_put(table, name, value),
            Thing::TableColumn(table, at) => self.table_column_put(table, *at, name, value),
            Thing::Outline(sheet) => self.outline_put(*sheet, name, &value),
            Thing::Sort(sheet, _) => self.sort_put(*sheet, name, &value),
            Thing::SortField(sheet, at) => self.sort_field_put(*sheet, *at, name, value),
            Thing::SortColor(sheet, at) => self.sort_color_put(*sheet, *at, name, value),
            Thing::Page(sheet) => self.page_put(*sheet, name, value),
            Thing::Drawing(sheet, drawing, nth) => {
                self.excel.book.guard_part(*sheet, "objects")?;
                self.drawing_put(*sheet, drawing, *nth, name, value)
            }
            Thing::NewDrawing(at) => self.new_drawing_put(*at, name, value),
            Thing::Chart(..) | Thing::NewChart(_) => self.chart_put(thing, name, value),
            Thing::ChartTitle(chart) => self.chart_title_put(chart, name, value),
            Thing::ChartLegend(at) => self.chart_legend_put(*at, name, value),
            Thing::ChartAxis(at, axis) => self.chart_axis_put(*at, *axis, name, value),
            Thing::AxisTitle(at, axis) => self.axis_title_put(*at, *axis, name, value),
            Thing::Series(at, nth) => self.series_put(*at, *nth, name, value),
            Thing::ConditionColor(at, nth) => self.condition_color_put(*at, *nth, name, value),
            Thing::Pivot(part) => self.pivot_put(part, name, args, value),
            Thing::Feature(feature) => self.feature_put(feature, name, value),
            Thing::Decoration => Ok(()),
            _ => no_member(),
        }
    }

    /// The things that For Each goes through, except for ranges.
    pub fn excel_items(&mut self, thing: &Thing) -> Res<Vec<Value>> {
        let count = self.excel_get(thing, "count", &Args::default())?;
        let count = to_long(&count)?;
        self.charge_steps(count.max(0) as usize)?;
        (1..=count)
            .map(|at| self.excel_get(thing, "item", &Args::new(vec![Value::Long(at)])))
            .collect()
    }

    /// The text of an argument, where a cell means its value.
    fn text(&mut self, value: &Value) -> Res<String> {
        let value = self.plain(value.clone())?;
        Ok(to_text(&value)?.to_string())
    }

    fn long(&mut self, value: &Value, default: i32) -> Res<i32> {
        if value.is_missing() {
            return Ok(default);
        }
        let value = self.plain(value.clone())?;
        to_long(&value)
    }

    fn truth(&mut self, value: &Value, default: bool) -> Res<bool> {
        if value.is_missing() {
            return Ok(default);
        }
        let value = self.plain(value.clone())?;
        super::convert::to_bool(&value)
    }

    fn number(&mut self, value: &Value) -> Res<f64> {
        let value = self.plain(value.clone())?;
        super::convert::to_double(&value)
    }
}
