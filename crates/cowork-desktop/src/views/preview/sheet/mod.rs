//! The spreadsheet editor: a grid that draws what is visible from the file itself.
//!
//! A change is made to the open copy at once and then sent to the server, which makes the same change
//! to the file. Each request names the version of the file it builds on, so a change by someone else
//! is never overwritten.

mod bars;
mod chart_card;
mod clipboard;
mod clips;
mod drawings;
mod fill;
mod find;
mod grid;
mod history;
mod icons;
mod keys;
mod links;
mod macros;
mod menus;
mod older;
mod pivots;
mod raw;
mod rich;
mod sample;
mod sample_form;
mod select;
mod slicers;
mod slide_chart;
#[cfg(test)]
pub(crate) mod tests;
mod work;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use cowork_office::sheets::html;
use cowork_office::sheets::layout::SheetCanvas;
use cowork_office::sheets::model::{Area, FileKind, Sheet, Style, Visibility, Workbook};
use cowork_office::sheets::older::{convert, has_old_name, is_workbook};
use cowork_office::sheets::session::OpenFile;
use cowork_office::sheets::{self, edit::full_name};
use rune::{ClipboardContent, Color, El, TextEdit, Tx, col};
use rune_kit::Kit;
use serde_json::{Value, json};

use crate::actions::{Action, ChatAction, NativeAction};
use crate::state::{AppState, FilePreviewState, NotificationRecord, NotificationTone};
use crate::theme::ThemeTokens;
use crate::views::base;
use grid::Tiles;
use history::{Step, Stored, add_step};
pub use macros::Macros;
use select::Cell;
use work::{Changed, Make, Outcome, Save, Work, give_up, is_whole};

pub(crate) use clips::{Copied as CopiedDrawing, TOKEN as DRAWING_TOKEN, copied_chart};
pub(crate) use menus::push_menus;
pub(crate) use sample::{pose_sample, sample_book, sample_old, sample_with_macros};

const PATCH: &str = "cowork/workspace/spreadsheet/patch";
/// The field that has the keyboard while the grid is used.
const INPUT: &str = "spreadsheet-value";
/// Files up to this size are changed while the person waits. At both limits a change takes 7 to 18 ms
/// in a release build: about 3 µs for each cell of a workbook and 4 µs in a text file, whose long
/// texts take another 0.3 ms for each KB.
const MAX_IMMEDIATE_CELLS: usize = 4000;
const MAX_IMMEDIATE_BYTES: usize = 64 * 1024;
/// Choosing more cells than this adds them up in the background.
const MAX_SUMMARY_CELLS: usize = 200_000;
/// Longer text files are split into lines in the background.
const MAX_QUICK_TEXT: usize = 1024 * 1024;
const MAX_CONTEXT_CHARS: usize = 6000;

/// An opened spreadsheet file.
#[derive(Clone, Debug)]
pub struct SpreadsheetPreviewData {
    pub file_version: Option<Value>,
    pub file_name: String,
    pub bytes: Arc<[u8]>,
    pub book: Arc<Workbook>,
    /// The same file for the first change.
    pub file: OpenFile,
    /// Whether only the start of the file was read.
    pub is_partial: bool,
    /// Whether this computer lets the file be read but not changed.
    pub is_read_only: bool,
    pub macros: Option<Arc<Macros>>,
    /// What a new file leaves out, for a file of an older format. The bytes are those of the
    /// converted workbook then.
    pub old: Option<Vec<String>>,
}

impl PartialEq for SpreadsheetPreviewData {
    fn eq(&self, other: &Self) -> bool {
        self.file_version == other.file_version && Arc::ptr_eq(&self.book, &other.book)
    }
}

impl Eq for SpreadsheetPreviewData {}

/// Reads a spreadsheet for the editor.
pub fn read_spreadsheet(
    path: &Path,
    bytes: Vec<u8>,
    is_partial: bool,
) -> Result<SpreadsheetPreviewData, String> {
    let file_name = path
        .file_name()
        .map_or(String::new(), |n| n.to_string_lossy().into_owned());
    if is_partial && !matches!(sheets::kind(&bytes, &file_name), Ok(FileKind::Csv)) {
        return Err(
            "This workbook is over 100 MB, which is too large to open here. Split it into smaller files, or remove large pictures from it."
                .into(),
        );
    }
    let plain = |message: String| {
        // The limits on unpacked data name parts of the file that nobody knows.
        if message.contains("-byte") && message.contains("limit") {
            "This workbook holds too much data to open here. Split it into smaller files.".into()
        } else {
            message
        }
    };
    let converted = match convert(&bytes, &file_name) {
        Some(new) => Some(new.map_err(plain)?),
        None => None,
    };
    let (bytes, mut old) = match converted {
        Some(new) => (new.bytes, Some(new.notes)),
        None => (bytes, None),
    };
    let bytes: Arc<[u8]> = bytes.into();
    let mut file = OpenFile::read(bytes.clone(), &file_name).map_err(plain)?;
    if file.book().kind == FileKind::Xlsx && has_old_name(&file_name) {
        // A new workbook can have an old name. It does not fit under that either.
        old.get_or_insert_default();
    }
    if is_partial {
        let mut book = Workbook::clone(file.book());
        book.notes = vec![
            "Only the first 100 MB of this file are shown, and it can only be read here. Split it into smaller files to change it."
                .into(),
        ];
        file = OpenFile::new(bytes.clone(), &file_name, Arc::new(book));
    }
    Ok(SpreadsheetPreviewData {
        file_version: None,
        file_name,
        macros: Macros::read(&bytes),
        bytes,
        old,
        book: file.book().clone(),
        file,
        is_partial,
        is_read_only: !cowork_office::spreadsheet::can_write(path),
    })
}

/// What typing does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    /// Keys move between cells, and typing replaces the chosen one.
    #[default]
    Ready,
    /// A new value is being typed, and arrow keys finish it.
    Enter,
    /// A value is being corrected, and arrow keys move the caret.
    Edit,
}

/// What the pointer is dragging.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    Cells,
    Rows,
    Columns,
    /// A reference in the formula that is being typed.
    Reference,
    /// The corner of the chosen cells, from its place in the grid.
    Fill {
        from: (f32, f32),
        to: Area,
    },
    Width {
        col: u32,
        points: f32,
    },
    Height {
        row: u32,
        points: f32,
    },
    /// A chart or picture, or an edge of it, from where it was to where it would be.
    Drawing {
        from: drawings::Frame,
        now: drawings::Frame,
    },
    /// A scroll bar, from where the sheet was scrolled to.
    Bar {
        is_vertical: bool,
        from: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
enum Menu {
    Cells {
        x: f32,
        y: f32,
    },
    Tab {
        index: usize,
        x: f32,
        y: f32,
    },
    Drawing {
        x: f32,
        y: f32,
    },
    Chart,
    ChartKind,
    ChartLegend,
    /// The color of a series or slice.
    ChartColor(usize),
    Numbers,
    TextColor,
    FillColor,
    Borders,
    Align,
    Pivot(pivots::Choice),
    /// A setting of the slicer at this place among the drawings.
    Slicer(usize, slicers::Choice),
}

struct Copied {
    text: String,
    sheet: String,
    area: Area,
    is_cut: bool,
}

/// Where a sheet was left.
#[derive(Clone, Copy, Default)]
struct Place {
    scroll: [f64; 2],
    anchor: Cell,
    head: Cell,
}

enum What {
    Edit(Vec<Value>),
    Undo,
    Redo,
}

/// What was in use when a change was asked for. A slow change must not take it away.
#[derive(Clone, Debug, PartialEq)]
struct Spot {
    sheet: String,
    anchor: Cell,
    head: Cell,
    cursor: Cell,
    mode: Mode,
}

/// A value that was typed, and where.
struct Typed {
    spot: Spot,
    input: TextEdit,
}

/// Who makes a change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum By {
    #[default]
    Person,
    /// Code that listens to what a person did. It joins the step of that person.
    Event,
    Macro,
}

struct Change {
    by: By,
    what: What,
    /// The sheet to show afterwards, when it is not the current one.
    show: Option<String>,
    /// What to choose afterwards.
    choose: Option<(Cell, Cell)>,
    /// Where the person was, who may have gone on since then.
    from: Option<Spot>,
    /// The typed value that this change puts into the sheet.
    typed: Option<Typed>,
    /// Whether the cells that were copied stay the same.
    keeps_copy: bool,
    /// Whether this adds a chart or picture, which is chosen then.
    picks_new: bool,
    /// The pivot table that stays in use, even when it shrinks away from the chosen cell.
    pivot: Option<String>,
    /// What to tell the person when it is done.
    note: Option<String>,
}

impl Change {
    fn of(what: What) -> Self {
        Self {
            by: By::Person,
            what,
            show: None,
            choose: None,
            from: None,
            typed: None,
            keeps_copy: false,
            picks_new: false,
            pivot: None,
            note: None,
        }
    }

    fn edit(ops: Vec<Value>) -> Self {
        Self::of(What::Edit(ops))
    }

    /// Whether it brings pictures or whole charts along, which take a while to read.
    fn has_files(&self) -> bool {
        let What::Edit(ops) = &self.what else {
            return false;
        };
        let fields = ["path", "data", "clip"];
        ops.iter()
            .any(|op| fields.iter().any(|f| op.get(f).is_some()))
    }

    fn choosing(self, area: Area) -> Self {
        Self {
            choose: Some(((area.top, area.left), (area.bottom, area.right))),
            ..self
        }
    }

    fn showing(self, sheet: impl Into<String>) -> Self {
        Self {
            show: Some(sheet.into()),
            ..self
        }
    }
}

struct Job {
    change: Change,
    result: mpsc::Receiver<Outcome>,
}

/// An open spreadsheet with everything that is not saved in it.
pub(crate) struct SheetView {
    workspace: String,
    path: String,
    name: String,
    file: OpenFile,
    /// The workbook of `file`.
    book: Arc<Workbook>,
    canvas: SheetCanvas,
    can_edit: bool,
    is_read_only: bool,
    /// An older format, whose changes go into a new file.
    old: Option<Box<older::Old>>,
    /// Whether this is the new file of an older one. Earlier states can have macros that it lost.
    is_converted: bool,

    /// Where the chosen cells start and end.
    anchor: Cell,
    head: Cell,
    /// The chosen cell that typing goes to.
    cursor: Cell,
    /// The column where a row of values entered with Tab started.
    row_start: Option<u32>,
    places: HashMap<String, Place>,
    scroll: [f64; 2],
    zoom: f64,
    size: [f32; 2],
    drag: Option<Drag>,
    /// The pointer in the grid while it drags beyond an edge.
    beyond: Option<(f32, f32)>,
    tiles: Tiles,

    input: TextEdit,
    mode: Mode,
    /// The reference that clicking a cell last put into the formula, and the cells it names.
    pointed: Option<(std::ops::Range<usize>, Cell, Cell)>,
    renaming: Option<(usize, TextEdit)>,
    menu: Option<Menu>,
    copied: Option<Copied>,
    picked: Option<drawings::Picked>,
    pivots: pivots::Panel,
    slicers: slicers::Slicers,
    macros: Option<Arc<Macros>>,
    shown_macros: Option<macros::Shown>,
    live: macros::Live,
    /// The password that opened the code, for as long as the file is open.
    macro_password: Option<String>,
    /// The lines of a text file, while it is shown as text.
    raw: Option<raw::Lines>,
    /// The lines of a large text file, while they are looked for.
    new_raw: Option<mpsc::Receiver<raw::Lines>>,
    /// The sum and more of the chosen cells.
    summary: String,
    /// The same for many cells, while they are added up.
    new_summary: Option<mpsc::Receiver<String>>,
    hides_notes: bool,

    undo: Vec<Step>,
    redo: Vec<Step>,
    job: Option<Job>,
    waiting: VecDeque<Change>,
    /// Typed values that could not be used, to be put back into their cells.
    unused: VecDeque<(Typed, String)>,

    /// The workbook that was opened, to tell a new one from the same one.
    source: Arc<Workbook>,
    /// The version of the file that the next request builds on.
    version: Option<Value>,
    /// Versions this editor wrote, which are not changes by someone else.
    own_versions: VecDeque<Value>,
    unsent: Vec<Value>,
    in_flight: Vec<Value>,
    pending: Option<u64>,
    /// Why the last change was not saved, or could not be made.
    error: Option<String>,
    /// Whether changes are kept here because the server refused them.
    is_refused: bool,
    /// The file as someone else changed it, which is read once nothing here is unsaved.
    missed: Option<Value>,
    /// Whether what is shown was given up, so that nothing can change until the file is read.
    is_loading: bool,
    /// What to do when everything is saved, such as closing the preview.
    next: Option<Action>,
    /// The search, while its bar is open.
    find: Option<find::Find>,
    /// Tells the app that something in the background is done.
    wake: Option<rune::Waker>,
    /// Counts changes to what is shown.
    revision: u64,
}

fn canvas_of(file: &OpenFile, sheet: usize) -> SheetCanvas {
    let sheet = sheet.min(file.book().sheets.len().saturating_sub(1));
    SheetCanvas::new(file.book().clone(), file.bytes().clone(), sheet)
}

fn first_shown(book: &Workbook) -> usize {
    let is_shown = |i: &usize| {
        book.sheets
            .get(*i)
            .is_some_and(|s| s.visibility == Visibility::Visible)
    };
    Some(book.active)
        .filter(is_shown)
        .or_else(|| (0..book.sheets.len()).find(is_shown))
        .unwrap_or(0)
}

impl SheetView {
    fn new(preview: &FilePreviewState, data: &SpreadsheetPreviewData) -> Self {
        let extension = data
            .file_name
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let can_write = match data.book.kind {
            _ if data.old.is_some() => true,
            FileKind::Xlsx => is_workbook(&data.file_name),
            FileKind::Csv => matches!(extension.as_str(), "csv" | "tsv"),
            _ => false,
        };
        let is_whole = !data.is_partial && !data.book.sheets.iter().any(|s| s.truncated);
        // An older file is not written, so nobody has to be allowed to.
        let is_read_only = data.is_read_only && data.old.is_none();
        let can_edit = can_write && is_whole && !is_read_only && data.file_version.is_some();
        let old = data.old.clone().filter(|_| can_edit);
        let shown = first_shown(&data.book);
        let file = data.file.clone();
        let mut view = Self {
            workspace: preview.workspace_id.clone(),
            path: preview.path.clone(),
            name: data.file_name.clone(),
            book: data.book.clone(),
            canvas: canvas_of(&file, shown),
            file,
            can_edit,
            is_read_only,
            old: old.map(|left_out| Box::new(older::Old::new(left_out))),
            is_converted: false,
            anchor: (0, 0),
            head: (0, 0),
            cursor: (0, 0),
            row_start: None,
            places: HashMap::new(),
            scroll: [0.0; 2],
            zoom: 1.0,
            size: [0.0; 2],
            drag: None,
            beyond: None,
            tiles: Tiles::default(),
            input: TextEdit::default(),
            mode: Mode::Ready,
            pointed: None,
            renaming: None,
            menu: None,
            copied: None,
            picked: None,
            pivots: pivots::Panel::default(),
            slicers: slicers::Slicers::default(),
            macros: data.macros.clone(),
            shown_macros: None,
            live: macros::Live::default(),
            macro_password: None,
            raw: None,
            new_raw: None,
            summary: String::new(),
            new_summary: None,
            hides_notes: false,
            undo: Vec::new(),
            redo: Vec::new(),
            job: None,
            waiting: VecDeque::new(),
            unused: VecDeque::new(),
            source: data.book.clone(),
            version: data.file_version.clone(),
            own_versions: VecDeque::new(),
            unsent: Vec::new(),
            in_flight: Vec::new(),
            pending: None,
            error: None,
            is_refused: false,
            missed: None,
            is_loading: false,
            next: None,
            find: None,
            wake: None,
            revision: 0,
        };
        view.show_value();
        view
    }

    fn index(&self) -> usize {
        self.canvas.index()
    }

    fn sheet(&self) -> &Sheet {
        &self.book.sheets[self.index()]
    }

    fn is_text_file(&self) -> bool {
        self.book.kind == FileKind::Csv
    }

    fn area(&self) -> Area {
        select::area(self.sheet(), self.anchor, self.head)
    }

    /// The cell in use, with the chosen cells around it when there are more.
    fn address(&self) -> String {
        let (row, col) = self.cursor;
        let (cell, area) = (Area::cell(row, col), self.area());
        if self.sheet().merge_at(row, col).unwrap_or(cell) == area {
            cell.to_string()
        } else {
            format!("{cell} in {area}")
        }
    }

    /// The name of an area on the current sheet, as formulas and operations write it.
    fn named(&self, area: Area) -> String {
        full_name(&self.sheet().name, area)
    }

    /// The same for a cell that is known by its address.
    fn full(&self, cell: &str) -> String {
        self.named(Area::parse(cell).unwrap_or_default())
    }

    fn style(&self) -> &Style {
        let (row, col) = self.cursor;
        self.book.style(self.sheet().style_at(row, col))
    }

    /// What typing the cell's content would look like.
    fn content(&self, (row, col): Cell) -> String {
        let Some(cell) = self.sheet().cell(row, col) else {
            return String::new();
        };
        if self.is_text_file() {
            self.book.shown(cell).text
        } else {
            self.book.input(cell)
        }
    }

    fn is_ready(&self) -> bool {
        self.mode == Mode::Ready
    }

    /// Puts the chosen cell's content into the field, ready to be typed over. With a chosen chart
    /// the field is empty.
    fn show_value(&mut self) {
        let content = if self.picked.is_some() {
            String::new()
        } else {
            self.content(self.cursor)
        };
        let mut input = TextEdit::new(&content);
        input.set_selection(0, content.len());
        input.focused = self.input.focused;
        self.input = input;
        self.mode = Mode::Ready;
        self.pointed = None;
        self.sum_up();
        self.revision += 1;
    }

    fn sum_up(&mut self) {
        let area = self.area();
        self.new_summary = None;
        let rows = u64::from(area.rows()).min(self.sheet().rows.len() as u64);
        let is_quick = rows * u64::from(area.cols()) <= MAX_SUMMARY_CELLS as u64
            || self.sheet().rows.cell_count() <= MAX_SUMMARY_CELLS;
        let Some(wake) = self.wake.clone().filter(|_| !is_quick) else {
            self.summary = bars::summary(&self.book, self.sheet(), area);
            return;
        };
        self.summary = "Adding up…".into();
        let (book, index) = (self.book.clone(), self.index());
        let work = move || bars::summary(&book, &book.sheets[index], area);
        self.new_summary = Some(work::spawn(wake, work));
    }

    /// Shows a text file as its lines, or as a table again.
    fn show_raw(&mut self, is_raw: bool) {
        self.new_raw = None;
        self.raw = None;
        if !is_raw {
            return;
        }
        let bytes = self.file.bytes().clone();
        let is_quick = bytes.len() <= MAX_QUICK_TEXT;
        let Some(wake) = self.wake.clone().filter(|_| !is_quick) else {
            self.raw = Some(raw::Lines::of(&bytes));
            return;
        };
        self.raw = Some(raw::Lines::default());
        self.new_raw = Some(work::spawn(wake, move || raw::Lines::of(&bytes)));
    }

    /// Takes what was found in the background.
    fn take_results(&mut self) -> bool {
        let summary = self.new_summary.as_ref().and_then(|r| r.try_recv().ok());
        let raw = self.new_raw.as_ref().and_then(|r| r.try_recv().ok());
        let is_changed = summary.is_some() || raw.is_some();
        if let Some(summary) = summary {
            self.summary = summary;
            self.new_summary = None;
        }
        if raw.is_some() {
            self.raw = raw;
            self.new_raw = None;
        }
        self.revision += u64::from(is_changed);
        is_changed
    }

    fn choose(&mut self, anchor: Cell, head: Cell) {
        self.anchor = select::owner(self.sheet(), anchor);
        self.head = head;
        self.cursor = self.anchor;
        self.row_start = None;
        self.picked = None;
        self.show_value();
    }

    fn keep_place(&mut self, name: String) {
        let place = Place {
            scroll: self.scroll,
            anchor: self.anchor,
            head: self.head,
        };
        self.places.insert(name, place);
    }

    fn show_sheet(&mut self, index: usize) {
        self.keep_place(self.sheet().name.clone());
        self.canvas = canvas_of(&self.file, index);
        self.tiles.clear();
        self.go_to_place();
    }

    fn go_to_place(&mut self) {
        let name = &self.sheet().name;
        let place = self.places.get(name).copied().unwrap_or_default();
        self.scroll = place.scroll;
        self.menu = None;
        self.choose(place.anchor, place.head);
    }

    fn spot(&self) -> Spot {
        Spot {
            sheet: self.sheet().name.clone(),
            anchor: self.anchor,
            head: self.head,
            cursor: self.cursor,
            mode: self.mode,
        }
    }

    /// Shows the changed file. Someone who has gone on since then stays where they are.
    fn accept(&mut self, changed: Changed, has_moved: bool) {
        let before = self.sheet().name.clone();
        self.keep_place(before.clone());
        let book = changed.file.book().clone();
        let same = book.sheet_index(&before);
        let is_gone = same.is_none() && book.sheets.len() < self.book.sheets.len();
        let stays = has_moved && !is_gone;
        let index = self.index();
        let is_small = self.is_small();
        let old = (
            std::mem::replace(&mut self.book, book),
            std::mem::replace(&mut self.file, changed.file),
            std::mem::replace(&mut self.canvas, changed.canvas),
        );
        if !is_small {
            // Millions of cells take longer to give back than a frame has time for.
            std::thread::spawn(move || drop(old));
        }
        if stays && self.index() != same.unwrap_or(index) {
            self.canvas = canvas_of(&self.file, same.unwrap_or(index));
        }
        self.take_macros(changed.macros);
        self.tiles.mark_old();
        if self.raw.is_some() {
            self.new_raw = None;
            self.raw = changed.raw.or_else(|| self.raw.take());
        }
        if !stays && self.sheet().name != before {
            self.tiles.clear();
            self.go_to_place();
        }
    }

    /// Puts a typed value that could not be used back into its cell, with the reason.
    fn put_back(&mut self, typed: Typed, message: String) {
        let Typed { spot, input } = typed;
        if self.sheet().name != spot.sheet
            && let Some(index) = self.book.sheet_index(&spot.sheet)
        {
            self.show_sheet(index);
        }
        self.choose(spot.anchor, spot.head);
        self.cursor = spot.cursor;
        let is_focused = self.input.focused;
        self.input = input;
        self.input.focused = is_focused;
        self.mode = spot.mode;
        self.reveal(spot.cursor);
        self.error = Some(message);
        self.revision += 1;
    }

    /// Whether a change is quick enough to wait for.
    fn is_small(&self) -> bool {
        let rows = self.book.sheets.iter().flat_map(|s| s.rows.values());
        let mut cells = 0;
        self.file.bytes().len() <= MAX_IMMEDIATE_BYTES
            && rows.map(|r| r.cells.len()).all(|n| {
                cells += n;
                cells <= MAX_IMMEDIATE_CELLS
            })
    }

    /// Whether changes are still being made, or could not be made yet.
    fn is_changing(&self) -> bool {
        self.is_busy() || !self.waiting.is_empty() || !self.unused.is_empty()
    }

    /// Whether the next change has to wait.
    fn is_busy(&self) -> bool {
        self.job.is_some() || self.old.as_ref().is_some_and(|old| old.is_saving())
    }

    /// Whether changes to an older file are in no file yet.
    fn has_unsaved_copy(&self) -> bool {
        self.old.as_ref().is_some_and(|old| old.is_dirty)
    }

    fn saves(&self) -> bool {
        self.is_changing() || self.pending.is_some() || !self.unsent.is_empty()
    }

    fn has_edits(&self) -> bool {
        !self.is_ready()
            || self.has_typed_chart()
            || self.saves()
            || self.has_unsaved_copy()
            || self.runs_macro()
            || self.has_new_code()
    }

    /// Whether someone else changed the file since it was read here.
    fn has_missed_change(&mut self) -> bool {
        let is_known =
            |n: &Value| self.own_versions.contains(n) || self.version.as_ref() == Some(n);
        if self.missed.as_ref().is_some_and(is_known) {
            self.missed = None;
        }
        self.missed.is_some()
    }
}

fn rgb([r, g, b]: [u8; 3]) -> Color {
    let part = |v: u8| rune::color::srgb_decode(f32::from(v) / 255.0);
    Color {
        r: part(r),
        g: part(g),
        b: part(b),
        a: 1.0,
    }
}

fn view(s: &AppState) -> Option<&SheetView> {
    s.preview_ui.sheet.as_deref()
}

/// The open sheet, for a change to what is shown.
fn view_mut(s: &mut AppState) -> Option<&mut SheetView> {
    let view = s.preview_ui.sheet.as_deref_mut()?;
    view.revision += 1;
    Some(view)
}

fn waker(s: &AppState) -> Option<rune::Waker> {
    let services = &s.services;
    services
        .poll_waker
        .clone()
        .or_else(|| services.waker.clone())
}

/// Makes a change, after any that are still being made. False when it cannot be made.
fn change(s: &mut AppState, mut change: Change) -> bool {
    if let Some(v) = view_mut(s)
        && v.can_edit
        && v.holds_changes()
    {
        // Code that is at work has the workbook as it was, so this comes after it.
        change.from.get_or_insert_with(|| v.spot());
        v.waiting.push_back(change);
        return true;
    }
    let is_made = make_change(s, change);
    macros::go_on(s);
    is_made
}

/// The same for what code did, which nothing holds back.
fn make_change(s: &mut AppState, mut change: Change) -> bool {
    let (home, wake) = (work::home(s), waker(s));
    let Some(v) = view_mut(s) else { return false };
    v.wake = wake;
    if !v.can_edit {
        if !v.is_loading {
            v.error = Some("This file can only be read here.".into());
        }
        return false;
    }
    change.from.get_or_insert_with(|| v.spot());
    if !change.keeps_copy {
        v.copied = None;
    }
    if v.is_busy() {
        v.waiting.push_back(change);
        return true;
    }
    let mut show = change.show.clone();
    let make = match &change.what {
        What::Edit(ops) => Make::Edit(ops.clone()),
        What::Undo | What::Redo => {
            let is_undo = matches!(change.what, What::Undo);
            let Some(step) = if is_undo { &v.undo } else { &v.redo }.last() else {
                return true;
            };
            show = Some(step.sheet.clone());
            Make::Restore(step.file.clone())
        }
    };
    let near = v.undo.last().or(v.redo.last());
    let work = Work {
        file: v.file.clone(),
        name: v.name.clone(),
        make,
        shown: v.index(),
        show: show.unwrap_or_else(|| v.sheet().name.clone()),
        near: near.map_or_else(Stored::default, |step| step.file.clone()),
        is_raw: v.raw.is_some(),
        macros: v.macros.clone(),
        save: if v.old.is_some() {
            Save::Later
        } else if v.is_converted {
            Save::Fitting
        } else {
            Save::Now
        },
        home,
    };
    let is_quick = v.is_small() && !change.has_files();
    let Some(wake) = v.wake.clone().filter(|_| !is_quick) else {
        return finish(s, change, work.run());
    };
    let result = work::spawn(wake, move || work.run());
    v.job = Some(Job { change, result });
    true
}

/// Shows a change that was made to the open copy and sends it to the server.
fn finish(s: &mut AppState, change: Change, outcome: Outcome) -> bool {
    let home = work::home(s);
    let Some(v) = view_mut(s) else { return false };
    let mut changed = match outcome {
        Ok(changed) => changed,
        Err(message) => {
            // Nothing may close or replace the file because of a change that was not made.
            v.next = None;
            if let Some(old) = &mut v.old {
                old.stop();
            }
            v.keep_blocked(&change.what, &message);
            v.stay_at_match();
            match change.typed {
                Some(typed) if v.is_ready() => v.put_back(typed, message),
                Some(typed) => v.unused.push_back((typed, message)),
                None => v.error = Some(message),
            }
            return false;
        }
    };
    let now = v.spot();
    let has_moved = change.from.as_ref().is_some_and(|from| *from != now);
    if !change.keeps_copy {
        v.copied = None;
    }
    let before = Step {
        file: std::mem::take(&mut changed.before),
        sheet: v.sheet().name.clone(),
        anchor: v.anchor,
        head: v.head,
    };
    let mut choose = change.choose;
    match change.what {
        What::Edit(ops) => {
            if change.by == By::Person {
                v.tell_edit(&ops);
            } else {
                // Code knows what it chose itself.
                v.forget_place();
            }
            let joins = change.by == By::Event && !v.undo.is_empty();
            if !joins {
                add_step(&mut v.undo, before);
                v.redo.clear();
            }
            if changed.whole.is_none() && v.old.is_none() {
                let ops = std::mem::take(&mut changed.ops).into_iter();
                v.unsent
                    .extend(ops.map(|op| json!({"type": "edit", "operation": op})));
            }
        }
        What::Undo | What::Redo => {
            v.forget_place();
            let (from, to) = if matches!(change.what, What::Undo) {
                (&mut v.undo, &mut v.redo)
            } else {
                (&mut v.redo, &mut v.undo)
            };
            if let Some(step) = from.pop() {
                choose = Some((step.anchor, step.head));
            }
            add_step(to, before);
        }
    }
    if let Some(whole) = changed.whole.take() {
        // The whole file replaces everything that was not sent yet.
        let old = std::mem::replace(&mut v.unsent, vec![whole]);
        give_up(&home, &old);
    }
    if let Some(old) = &mut v.old {
        old.is_dirty = true;
    }
    let picked = v.picked_name();
    // What was said before is over, but not what this change has to say.
    let said = v.error.take();
    v.accept(changed, has_moved);
    if v.is_refused || (has_moved && !v.is_ready()) {
        v.error = v.error.take().or(said);
    }
    if let Some((anchor, head)) = choose.filter(|_| !has_moved) {
        v.choose(anchor, head);
        v.reveal(head);
        // The changes that wait were asked for at the same place, so they go on from here.
        let there = v.spot();
        for waiting in &mut v.waiting {
            if waiting.from.as_ref() == Some(&now) {
                waiting.from = Some(there.clone());
            }
        }
    } else if v.is_ready() {
        v.show_value();
    }
    if let Some(name) = change.pivot.filter(|_| !has_moved) {
        v.stay_in_pivot(&name);
    }
    v.pick_again(picked.filter(|_| v.sheet().name == now.sheet));
    if change.picks_new && !has_moved {
        let last = v.sheet().drawings.len().saturating_sub(1);
        v.pick(last);
        v.reveal_drawing(last);
    }
    if v.error.is_none() {
        v.error = change.note;
    }
    v.look_for_matches();
    send(s);
    true
}

/// Sends the next changes to the server, one request at a time.
fn send(s: &mut AppState) {
    let Some(v) = view_mut(s) else { return };
    if v.pending.is_some() || v.unsent.is_empty() || v.is_refused {
        return;
    }
    let count = if is_whole(&v.unsent[0]) {
        1
    } else {
        let next = v.unsent.iter().position(is_whole);
        next.unwrap_or(v.unsent.len())
    };
    let ops: Vec<Value> = v.unsent.drain(..count).collect();
    let (workspace, path, version) = (v.workspace.clone(), v.path.clone(), v.version.clone());
    let cwd = s
        .workspaces
        .iter()
        .find(|w| w.id == workspace)
        .map(|w| w.path.clone());
    let id = cwd.map(|cwd| {
        let params = json!({
            "cwd": cwd,
            "path": path,
            "operations": ops,
            "expectedFileVersion": version,
        });
        s.send_ws_request(&workspace, PATCH, params, false)
    });
    let Some(v) = view_mut(s) else { return };
    if id.is_none() {
        v.error = Some("This file's workspace is not open, so the change is not saved.".into());
        v.is_refused = true;
        v.unsent.splice(0..0, ops);
        return;
    }
    v.in_flight = ops;
    v.pending = id;
}

/// Tries again to save what the server refused.
fn retry(s: &mut AppState) {
    if view(s).is_some_and(|v| v.is_loading) {
        reload(s);
        return;
    }
    if let Some(v) = view_mut(s) {
        v.is_refused = false;
        v.error = None;
    }
    send(s);
}

/// Gives up changes that are not saved and shows the file as it is now.
fn reload(s: &mut AppState) {
    let home = work::home(s);
    let Some(v) = s.preview_ui.sheet.as_deref_mut() else {
        return;
    };
    give_up(&home, &std::mem::take(&mut v.unsent));
    v.waiting.clear();
    v.unused.clear();
    v.job = None;
    v.shown_macros = None;
    v.turn_off_macros();
    v.next = None;
    v.is_refused = false;
    v.error = None;
    v.missed = None;
    v.is_loading = true;
    v.can_edit = false;
    v.copied = None;
    v.show_value();
    let (workspace_id, path) = (v.workspace.clone(), v.path.clone());
    s.dispatch(Action::Native(NativeAction::LoadFilePreview {
        workspace_id,
        path,
    }));
    s.sync_sheet();
}

/// Finishes the value that is being typed. False when it cannot be used, which keeps it there.
fn commit(s: &mut AppState) -> bool {
    let Some(v) = view_mut(s) else { return true };
    if v.is_ready() {
        return drawings::commit_chart(s);
    }
    let text = v.input.text.clone();
    if text == v.content(v.cursor) {
        v.show_value();
        return true;
    }
    let (row, col) = v.cursor;
    let op = v.set(Area::cell(row, col), vec![vec![text]]);
    commit_with(s, vec![op])
}

/// Makes the change that a typed value stands for. The value comes back when that fails.
fn commit_with(s: &mut AppState, ops: Vec<Value>) -> bool {
    let Some(v) = view_mut(s) else { return true };
    let typed = Typed {
        spot: v.spot(),
        input: v.input.clone(),
    };
    v.mode = Mode::Ready;
    change(
        s,
        Change {
            typed: Some(typed),
            ..Change::edit(ops)
        },
    )
}

impl SheetView {
    fn entry(&self, text: String) -> Value {
        if text.is_empty() {
            Value::Null
        } else if self.is_text_file() {
            // A text file keeps what was typed, letter for letter.
            json!(format!("'{text}"))
        } else {
            json!(text)
        }
    }

    /// The cells of an area that lie under merged cells and cannot hold anything.
    fn covered(&self, area: Area) -> HashSet<Cell> {
        let merges = &self.sheet().merges;
        let parts = merges.iter().filter_map(|m| Some((m, m.intersect(area)?)));
        parts
            .flat_map(|(merge, part)| {
                let first = (merge.top, merge.left);
                (part.top..=part.bottom)
                    .flat_map(move |row| (part.left..=part.right).map(move |col| (row, col)))
                    .filter(move |cell| *cell != first)
            })
            .collect()
    }

    /// The operation that types values into the cells of an area, but not under merged cells.
    fn set(&self, area: Area, values: Vec<Vec<String>>) -> Value {
        let covered = self.covered(area);
        if covered.is_empty() {
            let rows = values.into_iter().map(|row| {
                let cells = row.into_iter().map(|text| self.entry(text));
                cells.collect::<Value>()
            });
            return json!({
                "op": "set",
                "range": self.named(area),
                "values": rows.collect::<Value>(),
                "as_typed": true,
            });
        }
        let cells: serde_json::Map<String, Value> = (area.top..)
            .zip(values)
            .flat_map(|(row, texts)| {
                (area.left..)
                    .zip(texts)
                    .map(move |(col, t)| ((row, col), t))
            })
            .filter(|(at, _)| !covered.contains(at))
            .map(|((row, col), text)| (self.named(Area::cell(row, col)), self.entry(text)))
            .collect();
        json!({"op": "set", "cells": cells, "as_typed": true})
    }

    /// The operations that type one value into every cell of an area.
    fn set_all(&self, area: Area, text: &str) -> Vec<Value> {
        let merges = &self.sheet().merges;
        if area.cells() > clipboard::MAX_CELLS
            || !merges.iter().any(|m| m.intersect(area).is_some())
        {
            return vec![json!({
                "op": "set",
                "range": self.named(area),
                "value": self.entry(text.to_owned()),
                "as_typed": true,
            })];
        }
        if text.starts_with('=') && !self.is_text_file() {
            // Copies of a formula name other cells, as they do without merged cells.
            let first = Area::cell(area.top, area.left);
            return vec![
                self.set(first, vec![vec![text.to_owned()]]),
                json!({
                    "op": "copy",
                    "from": self.named(first),
                    "to": self.named(area),
                    "what": "contents",
                }),
            ];
        }
        let row = vec![text.to_owned(); area.cols() as usize];
        vec![self.set(area, vec![row; area.rows() as usize])]
    }
}

/// Changes the look of the chosen cells.
fn format(s: &mut AppState, look: Value) {
    if !commit(s) {
        return;
    }
    let Some(v) = view(s) else { return };
    let mut op = json!({"op": "format", "range": v.named(v.area())});
    if let (Some(op), Value::Object(look)) = (op.as_object_mut(), look) {
        op.extend(look);
    }
    change(s, Change::edit(vec![op]));
}

fn undo(s: &mut AppState) {
    // A change that is still being made becomes a step of its own.
    if view(s).is_some_and(|v| !v.undo.is_empty() || v.is_changing()) {
        change(s, Change::of(What::Undo));
    }
}

fn redo(s: &mut AppState) {
    if view(s).is_some_and(|v| !v.redo.is_empty() || v.is_changing()) {
        change(s, Change::of(What::Redo));
    }
}

fn copy(s: &mut AppState, is_cut: bool, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    let area = v.area();
    match clipboard::to_text(&v.book, v.sheet(), area) {
        Ok(text) => {
            let mut content = ClipboardContent::new(text.clone());
            if let Some(table) = html::table(&v.canvas.looks(), v.canvas.metrics(), area) {
                content = content.with_html(table);
            }
            tx.copy_rich(content);
            v.error = None;
            // A change on its way can still move these cells, and then only the text is right.
            v.copied = (!v.is_changing()).then(|| Copied {
                text,
                sheet: v.sheet().name.clone(),
                area,
                is_cut: is_cut && v.can_edit,
            });
        }
        Err(message) => v.error = Some(message),
    }
}

/// Puts copied cells, or the content of another program, where the chosen cells are. A plain paste
/// leaves out looks and formulas.
fn paste(s: &mut AppState, content: &ClipboardContent, is_plain: bool) {
    if !is_plain && clips::paste_pictures(s, content) {
        return;
    }
    // A chosen drawing hides which cells are chosen.
    let Some(v) = view_mut(s).filter(|v| v.picked.is_none()) else {
        return;
    };
    let text = content.text();
    let area = v.area();
    let own = v.copied.take_if(|c| {
        c.text == text.replace("\r\n", "\n") && v.book.sheet_index(&c.sheet).is_some()
    });
    let Some(copied) = own else {
        let formatted = content.html().filter(|_| !is_plain).and_then(rich::read);
        if text.is_empty() && formatted.is_none() {
            return;
        }
        let mut rows = match &formatted {
            Some(cells) => cells.rows.clone(),
            None => clipboard::from_text(text),
        };
        let cols = rows.iter().map(Vec::len).max().unwrap_or(1);
        for row in &mut rows {
            row.resize(cols, String::new());
        }
        let to = target(area, rows.len() as u32, cols as u32);
        let values: Vec<Vec<String>> = (0..to.rows() as usize)
            .map(|r| {
                let row = &rows[r % rows.len()];
                (0..to.cols() as usize)
                    .map(|c| row[c % cols].clone())
                    .collect()
            })
            .collect();
        // One value for a merged cell loses nothing, but several do when it hides some of them.
        let is_lost = (rows.len(), cols) != (1, 1)
            && v.covered(to).iter().any(|(row, col)| {
                !values[(row - to.top) as usize][(col - to.left) as usize].is_empty()
            });
        let mut ops = vec![v.set(to, values)];
        ops.extend(formatted.iter().flat_map(|cells| cells.looks(v, to)));
        let paste = Change {
            note: is_lost.then(|| "Values that belong under merged cells were not pasted.".into()),
            ..Change::edit(ops).choosing(to)
        };
        change(s, paste);
        return;
    };
    let from = copied.area;
    let is_cut = copied.is_cut && !is_plain;
    let source = full_name(&copied.sheet, from);
    let (to, ops) = if is_cut {
        let to = target(Area::cell(area.top, area.left), from.rows(), from.cols());
        let place = v.named(Area::cell(to.top, to.left));
        (to, vec![json!({"op": "move", "from": source, "to": place})])
    } else {
        let to = target(area, from.rows(), from.cols());
        let what = if is_plain || v.is_text_file() {
            "values"
        } else {
            "all"
        };
        let op = json!({"op": "copy", "from": source, "to": v.named(to), "what": what});
        (to, vec![op])
    };
    // What was copied can be pasted again, unless this paste changes it.
    let keeps_copy =
        !is_cut && (copied.sheet != v.sheet().name || copied.area.intersect(to).is_none());
    let paste = Change {
        keeps_copy,
        ..Change::edit(ops).choosing(to)
    };
    let is_made = change(s, paste);
    if let Some(v) = view_mut(s).filter(|_| keeps_copy || !is_made) {
        v.copied = Some(copied);
    }
}

/// Where a block goes: over all chosen cells when it fits into them evenly, or else once.
fn target(area: Area, rows: u32, cols: u32) -> Area {
    use cowork_office::sheets::model::{MAX_COLS, MAX_ROWS};
    let times = |room: u32, size: u32| {
        if room.is_multiple_of(size) {
            room
        } else {
            size
        }
    };
    let (height, width) = if area.rows().is_multiple_of(rows) && area.cols().is_multiple_of(cols) {
        (times(area.rows(), rows), times(area.cols(), cols))
    } else {
        (rows, cols)
    };
    Area {
        top: area.top,
        left: area.left,
        bottom: (area.top + height - 1).min(MAX_ROWS - 1),
        right: (area.left + width - 1).min(MAX_COLS - 1),
    }
}

fn clear_contents(s: &mut AppState) {
    let Some(v) = view(s) else { return };
    let op = json!({"op": "clear", "range": v.named(v.area())});
    change(s, Change::edit(vec![op]));
}

/// Fills the chosen cells from their first row or column.
fn fill_selection(s: &mut AppState, is_down: bool) {
    let Some(v) = view(s) else { return };
    let mut all = v.area();
    let from = if is_down {
        if all.rows() == 1 && all.top > 0 {
            // One row takes what is above it.
            all.top -= 1;
        }
        Area {
            bottom: all.top,
            ..all
        }
    } else {
        if all.cols() == 1 && all.left > 0 {
            all.left -= 1;
        }
        Area {
            right: all.left,
            ..all
        }
    };
    if from == all {
        return;
    }
    let rest = if is_down {
        Area {
            top: all.top + 1,
            ..all
        }
    } else {
        Area {
            left: all.left + 1,
            ..all
        }
    };
    let op = json!({
        "op": "copy",
        "from": v.named(from),
        "to": v.named(rest),
        "what": if v.is_text_file() { "values" } else { "all" },
    });
    change(s, Change::edit(vec![op]));
}

/// Continues the chosen cells to the end of a larger area.
fn fill_to(s: &mut AppState, all: Area) {
    let Some(v) = view(s) else { return };
    let from = v.area();
    if all == from {
        return;
    }
    let ops = fill::fill(&v.book, v.sheet(), from, all, v.is_text_file());
    change(s, Change::edit(ops).choosing(all));
}

/// Adds the chosen cells to the message that is being written.
fn ask(s: &mut AppState, tx: &mut Tx) {
    let Some(v) = view(s) else { return };
    if !s.active_workspace().is_some_and(|w| w.id == v.workspace) {
        return;
    }
    let area = v.area();
    let mut context = format!("In {:?}, look at {}:\n", v.path, v.named(area));
    match clipboard::to_text(&v.book, v.sheet(), area) {
        Ok(text) if text.chars().count() > MAX_CONTEXT_CHARS => {
            context.extend(text.chars().take(MAX_CONTEXT_CHARS));
            context.push_str("\n[The rest of the selection is left out.]");
        }
        Ok(text) => context.push_str(&text),
        Err(_) => context.push_str("[The selection is too large to include.]"),
    }
    let mut draft = s.composer_edit.text.clone();
    if !draft.trim().is_empty() {
        draft.push_str("\n\n");
    }
    draft.push_str(&context);
    s.dispatch(Action::Chat(ChatAction::SetComposerDraftText {
        key: s.composer_key(),
        text: draft,
    }));
    s.shell_ui.preview_maximized = false;
    tx.focus("composer-input", false);
}

/// Does what had to wait for changes to be made or saved.
fn settle_up(s: &mut AppState) -> bool {
    let Some(v) = s.preview_ui.sheet.as_deref_mut() else {
        return false;
    };
    if v.is_ready()
        && let Some((typed, message)) = v.unused.pop_front()
    {
        v.next = None;
        v.put_back(typed, message);
        return true;
    }
    let is_missed = v.has_missed_change();
    if v.runs_macro() {
        return false;
    }
    if v.has_unsaved_copy()
        && !v.is_changing()
        && let Some(action) = v.next.take()
    {
        // This asks what happens to the changes.
        s.dispatch(action);
        return true;
    }
    if v.has_unsaved_copy() && is_missed {
        // Saving makes a new file, so both versions stay.
        v.missed = None;
        v.error = Some("Someone else changed this file. Save to keep your version as a new file, or close it without saving and open it again to see the other one.".into());
        v.revision += 1;
        return true;
    }
    if v.has_edits() {
        let is_new = is_missed && !v.saves() && v.error.is_none();
        if is_new {
            let words = if v.has_new_code() {
                "Someone else changed this file. Copy the code that you want to keep, and close it without saving to see the new version."
            } else {
                "Someone else changed this file. Press Escape to give up this value and see it."
            };
            v.error = Some(words.into());
            v.revision += 1;
        }
        return is_new;
    }
    if let Some(action) = v.next.take() {
        s.dispatch(action);
        return true;
    }
    if v.missed.take().is_some() {
        let (workspace, path) = (v.workspace.clone(), v.path.clone());
        s.refresh_editor_preview(&workspace, &path);
    }
    false
}

/// Takes the result of a change that was made in the background, and draws what is missing.
pub(crate) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let is_scene = s.scene_mode;
    let wake = waker(s);
    let Some(v) = s.preview_ui.sheet.as_deref_mut() else {
        return false;
    };
    v.wake = wake;
    let mut is_changed = v.take_results() | v.look_for_matches();
    if let Some(job) = &v.job {
        let outcome = match job.result.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("The change could not be made.".into()))
            }
        };
        if let Some(outcome) = outcome
            && let Some(job) = v.job.take()
        {
            is_changed = true;
            // What waits for this is made by `macros::poll`.
            finish(s, job.change, outcome);
        }
    }
    is_changed |= macros::poll(s, tx) | older::poll(s);
    is_changed |= settle_up(s);
    let Some(v) = s.preview_ui.sheet.as_deref_mut() else {
        return is_changed;
    };
    if v.follow_pointer() {
        tx.wake_after(Duration::from_millis(16));
        is_changed = true;
    }
    let (drew, is_done) = v.draw(f64::from(tx.scale()), !is_scene);
    if !is_done {
        tx.wake_after(Duration::ZERO);
    }
    is_changed | drew
}

impl AppState {
    pub(crate) fn sheet_has_edits(&self) -> bool {
        view(self).is_some_and(SheetView::has_edits)
    }

    /// Whether the open sheet can be left without losing a change. Finishes a value that is being
    /// typed.
    pub(crate) fn can_leave_sheet(&mut self) -> bool {
        if !commit(self) {
            return false;
        }
        macros::save_code(self);
        let Some(v) = view_mut(self) else { return true };
        if v.asks_before_closing() {
            macros::go_on(self);
            return false;
        }
        if v.is_refused && !v.unsent.is_empty() {
            v.error = Some(
                "Your last changes are not saved. Try again, or load the file to give them up."
                    .into(),
            );
        }
        // A request on its way finishes without the editor.
        !v.is_changing()
            && !v.runs_macro()
            && !v.has_new_code()
            && !v.has_unsaved_copy()
            && v.unsent.is_empty()
    }

    /// Goes on with an action once the open sheet is saved.
    /// False when it cannot be saved without help.
    pub(crate) fn after_sheet_is_saved(&mut self, action: &Action) -> bool {
        let Some(v) = view_mut(self).filter(|v| v.is_ready() && !v.is_refused) else {
            return false;
        };
        older::hold(v, action).unwrap_or_else(|| {
            v.next = Some(action.clone());
            true
        })
    }

    pub(crate) fn rename_sheet_file(&mut self, new_path: &str) {
        let Some(v) = view_mut(self) else { return };
        v.path = new_path.to_owned();
        let name = Path::new(new_path).file_name().unwrap_or_default();
        if Path::new(name).extension() == Path::new(&v.name).extension() {
            v.name = name.to_string_lossy().into_owned();
        }
    }

    /// Whether a notice about a changed file is about a change that this editor made.
    pub(crate) fn is_own_sheet_version(&self, version: Option<&Value>) -> bool {
        view(self).is_some_and(|v| version.is_some_and(|n| v.own_versions.contains(n)))
    }

    /// Keeps a notice about a changed file for later while something here is not saved.
    pub(crate) fn put_off_sheet_change(&mut self, version: Option<&Value>) -> bool {
        let Some(v) = view_mut(self).filter(|v| v.has_edits()) else {
            return false;
        };
        v.missed = Some(version.cloned().unwrap_or_default());
        true
    }

    /// Opens, updates, or closes the editor to match the file preview.
    pub(crate) fn sync_sheet(&mut self) {
        let Some((preview, data)) = self
            .active_file_preview
            .as_ref()
            .and_then(|p| Some((p, p.spreadsheet.as_ref()?)))
        else {
            self.preview_ui.sheet = None;
            return;
        };
        let known = self
            .preview_ui
            .sheet
            .as_deref_mut()
            .filter(|v| v.workspace == preview.workspace_id && v.path == preview.path);
        let Some(v) = known else {
            let mut view = SheetView::new(preview, data);
            let to_open = self.preview_ui.code_to_open.take();
            if to_open.is_some_and(|path| path == view.path) {
                macros::show_first_code(&mut view);
            }
            self.preview_ui.sheet = Some(Box::new(view));
            return;
        };
        if Arc::ptr_eq(&v.source, &data.book) {
            if v.is_loading && self.active_file_preview_request_id.is_none() {
                // The load ended without the file, so what is shown stays out of date.
                v.error = Some("This file could not be loaded.".into());
                v.is_refused = true;
                v.revision += 1;
            }
            return;
        }
        v.source = data.book.clone();
        let version = data.file_version.as_ref();
        if !v.is_loading && version.is_some_and(|n| v.own_versions.contains(n)) {
            return;
        }
        v.revision += 1;
        let is_same = v.name == data.file_name
            && v.is_read_only == data.is_read_only
            && *v.file.bytes() == data.bytes;
        if is_same && !v.saves() && !v.is_loading {
            // Only the version is new, such as after the file got another name.
            v.version = version.cloned();
            v.missed = None;
            return;
        }
        if v.has_edits() {
            // This can be the change that is being saved, so the answer decides what it means.
            v.missed = Some(version.cloned().unwrap_or_default());
            return;
        }
        // Someone else changed the file. Stay at the same place in it.
        let mut fresh = SheetView::new(preview, data);
        let name = v.sheet().name.clone();
        v.keep_place(v.sheet().name.clone());
        fresh.places = std::mem::take(&mut v.places);
        fresh.size = v.size;
        fresh.zoom = v.zoom;
        fresh.wake = v.wake.take();
        fresh.find = v.find.take();
        fresh.show_raw(v.raw.is_some());
        fresh.input.focused = v.input.focused;
        // The report of a macro can be about this very change of the file.
        fresh.shown_macros = v.shown_macros.take();
        fresh.macro_password = v.macro_password.take();
        if let (Some(new), Some(before)) = (&mut fresh.old, &v.old) {
            new.stay_explained(before);
        }
        let new = std::mem::replace(&mut fresh.macros, v.macros.take());
        fresh.take_macros(new);
        fresh.keep_macros(&mut v.live);
        if let Some(index) = fresh.book.sheet_index(&name) {
            fresh.canvas = canvas_of(&fresh.file, index);
            fresh.go_to_place();
        }
        fresh.revision = v.revision + 1;
        *v = fresh;
    }

    pub(crate) fn handle_spreadsheet_response(
        &mut self,
        ws: &str,
        id: u64,
        method: &str,
        result: Result<&Value, &str>,
    ) -> bool {
        if method != PATCH {
            return false;
        }
        if macros::answer_first(self, ws, id, &result) || older::answer(self, ws, id, &result) {
            return true;
        }
        let home = work::home(self);
        let error = match result {
            Ok(v) if v["ok"] == true => None,
            Ok(v) => Some(
                v["error"]["message"]
                    .as_str()
                    .unwrap_or("The change was not saved."),
            ),
            Err(message) => Some(message),
        };
        let error = error.map(|m| m.chars().take(400).collect::<String>());
        let known = self
            .preview_ui
            .sheet
            .as_deref_mut()
            .filter(|v| v.workspace == ws && v.pending == Some(id));
        let Some(v) = known else {
            if let Some(message) = error {
                self.push_toast(NotificationRecord {
                    key: format!("sheet-save-{id}"),
                    title: "A spreadsheet change was not saved".into(),
                    description: Some(message),
                    tone: NotificationTone::Error,
                    ..Default::default()
                });
            }
            return true;
        };
        v.revision += 1;
        v.pending = None;
        let sent = std::mem::take(&mut v.in_flight);
        if let Some(message) = error {
            // A whole file that was made since then counts instead of everything before it.
            if v.unsent.iter().any(is_whole) {
                give_up(&home, &sent);
            } else {
                v.unsent.splice(0..0, sent);
            }
            v.error = Some(message);
            v.is_refused = true;
            v.next = None;
            return true;
        }
        if let Some(version) = result.ok().and_then(|r| r.get("version")).cloned() {
            if v.own_versions.len() >= 32 {
                v.own_versions.pop_front();
            }
            v.own_versions.push_back(version.clone());
            v.version = Some(version);
        }
        send(self);
        settle_up(self);
        self.keep_saved_sheet();
        true
    }

    /// Lets go of the file as it was opened once the changes to it are saved. A large one takes as
    /// much memory as the one on show.
    fn keep_saved_sheet(&mut self) {
        let view = self.preview_ui.sheet.as_deref_mut();
        let Some(v) = view.filter(|v| !v.has_edits() && v.missed.is_none() && !v.is_loading) else {
            return;
        };
        let preview = self.active_file_preview.as_mut();
        let own = preview.filter(|p| v.workspace == p.workspace_id && v.path == p.path);
        if let Some(data) = own.and_then(|p| p.spreadsheet.as_mut()) {
            data.file_version.clone_from(&v.version);
            data.bytes = v.file.bytes().clone();
            data.book = v.file.book().clone();
            data.file = v.file.clone();
            v.source = data.book.clone();
        }
    }
}

/// The editor inside the file preview pane.
pub fn render_spreadsheet_preview(s: &AppState, k: &Kit, t: &ThemeTokens) -> El {
    let root = col()
        .key("spreadsheet-preview-root")
        .w_full()
        .h_full()
        .min_h(0.0)
        .grow(1.0)
        .shrink();
    let Some(v) = view(s) else { return root };
    let mut root = root
        .child(bars::toolbar(s, v, k, t))
        .child(base::hairline(t));
    if v.raw.is_some() {
        root = root.child(raw::text_view(s, v, t));
    } else {
        root = root
            .child(bars::formula_bar(v, k, t))
            .child(base::hairline(t));
        if let Some(find) = find::bar(v, k, t) {
            root = root.child(find).child(base::hairline(t));
        }
        root = root
            .children(bars::notice(v, k, t))
            .children(older::notice(v, k, t));
        root = root.child(pivots::beside(grid::grid(v, k, t), v, k, t));
    }
    root.child(base::hairline(t)).child(bars::footer(v, k, t))
}
