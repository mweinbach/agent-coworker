//! One model of a workbook, whatever format it was read from.

use std::fmt;
use std::sync::Arc;

use super::charts::Chart;
use super::filter::Rule;
use super::numfmt::{self, Formatted, NumberFormat};
use super::properties::Properties;
use super::protection::{EditRange, Protection, WorkbookLock};
use super::rows::Rows;
use super::slicers::Slicer;
use crate::xlsx::{MAX_SPREADSHEET_COLS, MAX_SPREADSHEET_ROWS, encode_col_name};

pub const MAX_ROWS: u32 = MAX_SPREADSHEET_ROWS as u32;
pub const MAX_COLS: u32 = MAX_SPREADSHEET_COLS as u32;
/// Excel's column width when a sheet does not set one, in characters.
pub const DEFAULT_COLUMN_CHARS: f64 = 9.140_625;
pub const DEFAULT_ROW_POINTS: f32 = 15.0;

pub type Rgb = [u8; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Xlsx,
    Xls,
    Xlsb,
    Ods,
    Csv,
}

impl FileKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Xlsx => "XLSX",
            Self::Xls => "XLS",
            Self::Xlsb => "XLSB",
            Self::Ods => "ODS",
            Self::Csv => "CSV",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    Null,
    Div0,
    Value,
    Ref,
    Name,
    Num,
    Na,
    Spill,
    Calc,
    GettingData,
}

impl ErrorKind {
    const ALL: [Self; 10] = [
        Self::Null,
        Self::Div0,
        Self::Value,
        Self::Ref,
        Self::Name,
        Self::Num,
        Self::Na,
        Self::Spill,
        Self::Calc,
        Self::GettingData,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Null => "#NULL!",
            Self::Div0 => "#DIV/0!",
            Self::Value => "#VALUE!",
            Self::Ref => "#REF!",
            Self::Name => "#NAME?",
            Self::Num => "#NUM!",
            Self::Na => "#N/A",
            Self::Spill => "#SPILL!",
            Self::Calc => "#CALC!",
            Self::GettingData => "#GETTING_DATA",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|e| e.as_str().eq_ignore_ascii_case(text))
    }

    /// The error whose name starts `text`.
    pub fn at_start_of(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| {
            text.get(..e.as_str().len())
                .is_some_and(|start| start.eq_ignore_ascii_case(e.as_str()))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Value {
    #[default]
    Empty,
    Number(f64),
    Text(Arc<str>),
    Bool(bool),
    Error(ErrorKind),
}

impl Value {
    pub fn text(text: impl AsRef<str>) -> Self {
        Self::Text(Arc::from(text.as_ref()))
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Self::Number(v) => Some(*v),
            _ => None,
        }
    }
}

/// A formatted stretch of a cell's text.
#[derive(Debug, Clone, PartialEq)]
pub struct RichRun {
    pub text: String,
    /// Missing when the run looks like the cell.
    pub font: Option<Font>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CellExtra {
    /// The cells an array formula fills. Set on the cell that holds the formula.
    pub array: Option<Area>,
    /// Whether the array formula fills as many cells as its result needs.
    pub spills: bool,
    pub rich: Vec<RichRun>,
    /// The text the author saw, for formats that store it.
    pub shown: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cell {
    pub value: Value,
    /// Index into [`Workbook::styles`].
    pub style: u32,
    /// Without the equals sign, and without the prefixes files put before newer functions.
    pub formula: Option<Arc<str>>,
    pub extra: Option<Box<CellExtra>>,
}

impl Cell {
    pub fn has_content(&self) -> bool {
        !self.value.is_empty() || self.formula.is_some()
    }

    pub fn array(&self) -> Option<Area> {
        self.extra.as_ref()?.array
    }

    pub fn rich(&self) -> &[RichRun] {
        self.extra.as_ref().map_or(&[], |e| &e.rich)
    }

    pub fn extra_mut(&mut self) -> &mut CellExtra {
        self.extra.get_or_insert_default()
    }
}

/// A rectangle of cells. Rows and columns count from zero and the ends are included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Area {
    pub top: u32,
    pub left: u32,
    pub bottom: u32,
    pub right: u32,
}

impl Area {
    pub const fn cell(row: u32, col: u32) -> Self {
        Self {
            top: row,
            left: col,
            bottom: row,
            right: col,
        }
    }

    pub fn new(a: (u32, u32), b: (u32, u32)) -> Self {
        Self {
            top: a.0.min(b.0),
            left: a.1.min(b.1),
            bottom: a.0.max(b.0),
            right: a.1.max(b.1),
        }
    }

    pub fn rows(self) -> u32 {
        self.bottom - self.top + 1
    }

    pub fn cols(self) -> u32 {
        self.right - self.left + 1
    }

    pub fn cells(self) -> u64 {
        u64::from(self.rows()) * u64::from(self.cols())
    }

    pub fn contains(self, row: u32, col: u32) -> bool {
        (self.top..=self.bottom).contains(&row) && (self.left..=self.right).contains(&col)
    }

    pub fn covers(self, other: Self) -> bool {
        self.contains(other.top, other.left) && self.contains(other.bottom, other.right)
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        let area = Self {
            top: self.top.max(other.top),
            left: self.left.max(other.left),
            bottom: self.bottom.min(other.bottom),
            right: self.right.min(other.right),
        };
        (area.top <= area.bottom && area.left <= area.right).then_some(area)
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            top: self.top.min(other.top),
            left: self.left.min(other.left),
            bottom: self.bottom.max(other.bottom),
            right: self.right.max(other.right),
        }
    }

    pub fn is_all_rows(self) -> bool {
        self.top == 0 && self.bottom == MAX_ROWS - 1
    }

    pub fn is_all_cols(self) -> bool {
        self.left == 0 && self.right == MAX_COLS - 1
    }

    /// Parses `B2`, `A1:C9`, `A:C`, or `2:5`, with or without dollar signs.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (first, last) = text.split_once(':').unwrap_or((text, text));
        let first = parse_corner(first)?;
        let last = parse_corner(last)?;
        match (first, last) {
            ((Some(r0), Some(c0)), (Some(r1), Some(c1))) => Some(Self::new((r0, c0), (r1, c1))),
            ((None, Some(c0)), (None, Some(c1))) if text.contains(':') => {
                Some(Self::new((0, c0), (MAX_ROWS - 1, c1)))
            }
            ((Some(r0), None), (Some(r1), None)) if text.contains(':') => {
                Some(Self::new((r0, 0), (r1, MAX_COLS - 1)))
            }
            _ => None,
        }
    }
}

fn parse_corner(text: &str) -> Option<(Option<u32>, Option<u32>)> {
    let text = text.trim().replace('$', "");
    let letters = text.bytes().take_while(u8::is_ascii_alphabetic).count();
    let (letters, digits) = text.split_at(letters);
    let col = if letters.is_empty() {
        None
    } else {
        Some(parse_col(letters)?)
    };
    let row = if digits.is_empty() {
        None
    } else {
        Some(parse_row(digits)?)
    };
    (row.is_some() || col.is_some()).then_some((row, col))
}

/// A column from its letters, counted from zero.
pub fn parse_col(letters: &str) -> Option<u32> {
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    let col = letters.bytes().try_fold(0u32, |col, b| {
        b.is_ascii_alphabetic()
            .then(|| col * 26 + u32::from(b.to_ascii_uppercase() - b'A') + 1)
    })?;
    (col <= MAX_COLS).then(|| col - 1)
}

/// A row from its number, counted from zero.
pub fn parse_row(digits: &str) -> Option<u32> {
    if digits.is_empty() || digits.len() > 7 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let row: u32 = digits.parse().ok()?;
    (1..=MAX_ROWS).contains(&row).then(|| row - 1)
}

pub fn col_name(col: u32) -> String {
    encode_col_name(col as usize)
}

pub fn cell_name(row: u32, col: u32) -> String {
    format!("{}{}", col_name(col), row + 1)
}

impl fmt::Display for Area {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_all_rows() && self.top != self.bottom {
            write!(f, "{}:{}", col_name(self.left), col_name(self.right))
        } else if self.is_all_cols() && self.left != self.right {
            write!(f, "{}:{}", self.top + 1, self.bottom + 1)
        } else if self.cells() == 1 {
            f.write_str(&cell_name(self.top, self.left))
        } else {
            write!(
                f,
                "{}:{}",
                cell_name(self.top, self.left),
                cell_name(self.bottom, self.right)
            )
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    pub name: Arc<str>,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// Above zero for superscript, below for subscript.
    pub script: i8,
    pub color: Option<Rgb>,
}

impl Default for Font {
    fn default() -> Self {
        Self {
            name: "Calibri".into(),
            size: 11.0,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            script: 0,
            color: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CellFill {
    Solid(Rgb),
    /// Degrees clockwise from left to right, then colors with their place from 0 to 1.
    Gradient(f32, Vec<(f32, Rgb)>),
}

impl CellFill {
    /// One color that stands for the fill.
    pub fn color(&self) -> Option<Rgb> {
        match self {
            Self::Solid(color) => Some(*color),
            Self::Gradient(_, stops) => stops.first().map(|s| s.1),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineStyle {
    Hair,
    Dotted,
    Dashed,
    DashDot,
    DashDotDot,
    Thin,
    Medium,
    MediumDashed,
    MediumDashDot,
    MediumDashDotDot,
    SlantDashDot,
    Double,
    Thick,
}

impl LineStyle {
    pub const NAMES: [(&'static str, Self); 13] = [
        ("hair", Self::Hair),
        ("dotted", Self::Dotted),
        ("dashed", Self::Dashed),
        ("dashDot", Self::DashDot),
        ("dashDotDot", Self::DashDotDot),
        ("thin", Self::Thin),
        ("medium", Self::Medium),
        ("mediumDashed", Self::MediumDashed),
        ("mediumDashDot", Self::MediumDashDot),
        ("mediumDashDotDot", Self::MediumDashDotDot),
        ("slantDashDot", Self::SlantDashDot),
        ("double", Self::Double),
        ("thick", Self::Thick),
    ];

    pub fn parse(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|n| n.0 == name).map(|n| n.1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    pub style: LineStyle,
    pub color: Rgb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Borders {
    pub left: Option<Edge>,
    pub right: Option<Edge>,
    pub top: Option<Edge>,
    pub bottom: Option<Edge>,
    pub diagonal_up: Option<Edge>,
    pub diagonal_down: Option<Edge>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HAlign {
    /// Text to the left, numbers to the right, errors and true/false in the middle.
    #[default]
    General,
    Left,
    Center,
    Right,
    Fill,
    Justify,
    CenterAcross,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VAlign {
    Top,
    Center,
    #[default]
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Alignment {
    pub horizontal: HAlign,
    pub vertical: VAlign,
    pub wrap: bool,
    pub shrink: bool,
    pub indent: u8,
    /// Degrees counterclockwise from -90 to 90, or 255 for letters stacked on each other.
    pub rotation: i16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    pub font: Font,
    pub fill: Option<CellFill>,
    pub borders: Borders,
    pub align: Alignment,
    pub number_format: Arc<str>,
    /// Whether the cell can be changed on a protected sheet.
    pub unlocked: bool,
    /// Whether a protected sheet keeps the formula to itself.
    pub hides_formula: bool,
    /// The cell style that it started from, unless that is the usual one.
    pub cell_style: Option<Arc<str>>,
}

/// Which parts of a cell a cell style decides about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StyleParts {
    pub number: bool,
    pub font: bool,
    pub fill: bool,
    pub border: bool,
    pub alignment: bool,
}

/// A cell style that people choose by its name.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NamedStyle {
    pub name: String,
    pub style: Style,
    pub has: StyleParts,
}

impl NamedStyle {
    /// A style that decides about everything.
    pub fn whole(name: &str, style: Style) -> Self {
        Self {
            name: name.to_owned(),
            style,
            has: StyleParts {
                number: true,
                font: true,
                fill: true,
                border: true,
                alignment: true,
            },
        }
    }
}

impl Default for Style {
    fn default() -> Self {
        Self {
            font: Font::default(),
            fill: None,
            borders: Borders::default(),
            align: Alignment::default(),
            number_format: "General".into(),
            unlocked: false,
            hides_formula: false,
            cell_style: None,
        }
    }
}

/// The parts of a style that a conditional format or table style changes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StyleChange {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    pub color: Option<Rgb>,
    pub fill: Option<CellFill>,
    pub borders: Borders,
    pub number_format: Option<Arc<str>>,
}

impl StyleChange {
    pub fn apply(&self, style: &mut Style) {
        let font = &mut style.font;
        font.bold = self.bold.unwrap_or(font.bold);
        font.italic = self.italic.unwrap_or(font.italic);
        font.underline = self.underline.unwrap_or(font.underline);
        font.strike = self.strike.unwrap_or(font.strike);
        font.color = self.color.or(font.color);
        if self.fill.is_some() {
            style.fill.clone_from(&self.fill);
        }
        if let Some(format) = &self.number_format {
            style.number_format = format.clone();
        }
        let edges = &mut style.borders;
        edges.left = self.borders.left.or(edges.left);
        edges.right = self.borders.right.or(edges.right);
        edges.top = self.borders.top.or(edges.top);
        edges.bottom = self.borders.bottom.or(edges.bottom);
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    /// Points. Missing when the row takes the height of its content.
    pub height: Option<f32>,
    /// Whether a person set the height, so it no longer follows the content.
    pub custom_height: bool,
    pub hidden: bool,
    /// How many groups the row is in, and whether it closes the one beside it.
    pub level: u8,
    pub collapsed: bool,
    /// The style of cells that are not in `cells`.
    pub style: Option<u32>,
    /// Sorted by column.
    pub cells: Vec<(u32, Cell)>,
}

impl Row {
    pub fn cell(&self, col: u32) -> Option<&Cell> {
        let at = self.cells.binary_search_by_key(&col, |c| c.0).ok()?;
        Some(&self.cells[at].1)
    }

    pub fn cell_mut(&mut self, col: u32) -> &mut Cell {
        // Files list cells in order, so the new one nearly always goes last.
        let at = match self.cells.last() {
            Some(last) if last.0 < col => Err(self.cells.len()),
            None => Err(0),
            _ => self.cells.binary_search_by_key(&col, |c| c.0),
        };
        let at = at.unwrap_or_else(|at| {
            self.cells.insert(at, (col, Cell::default()));
            at
        });
        &mut self.cells[at].1
    }

    /// The cells from `left` to `right`.
    pub fn cells_in(&self, left: u32, right: u32) -> &[(u32, Cell)] {
        let start = self.cells.partition_point(|c| c.0 < left);
        let end = self.cells.partition_point(|c| c.0 <= right);
        self.cells.get(start..end).unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ColumnSpan {
    pub first: u32,
    pub last: u32,
    /// Characters, including the padding Excel adds. Missing for the sheet's default.
    pub width: Option<f64>,
    pub hidden: bool,
    /// How many groups the columns are in, and whether they close the one beside them.
    pub level: u8,
    pub collapsed: bool,
    pub style: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    #[default]
    Visible,
    Hidden,
    /// Can only be shown again by a program.
    VeryHidden,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    pub name: String,
    pub area: Area,
    pub columns: Vec<String>,
    pub header_rows: u32,
    pub totals_rows: u32,
    pub style: Option<String>,
    pub row_stripes: bool,
    pub col_stripes: bool,
    pub first_column: bool,
    pub last_column: bool,
    pub part: String,
    /// Whether the header has the buttons of a filter.
    pub shows_filter: bool,
    /// What the last row says about each column, as the file names it, such as `sum`.
    pub totals: Vec<String>,
    /// What columns of its filter show, counted from its first one.
    pub filter_rules: Vec<(u32, Rule)>,
    /// The numbers that slicers know the table and its columns by.
    pub id: usize,
    pub column_ids: Vec<usize>,
}

impl Default for Area {
    fn default() -> Self {
        Self::cell(0, 0)
    }
}

impl Table {
    /// The rows between the header and the totals, if there are any.
    pub fn data_area(&self) -> Option<Area> {
        let top = self.area.top + self.header_rows;
        let bottom = (self.area.bottom + 1).checked_sub(self.totals_rows)?;
        (top < bottom).then(|| Area {
            top,
            bottom: bottom - 1,
            ..self.area
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CondValue {
    Min,
    Max,
    Number(f64),
    Percent(f64),
    Percentile(f64),
    Formula(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum CondKind {
    /// Operator and one or two formulas.
    CellIs(String, Vec<String>),
    Expression(String),
    ColorScale(Vec<(CondValue, Rgb)>),
    DataBar {
        low: CondValue,
        high: CondValue,
        color: Rgb,
        show_value: bool,
    },
    IconSet {
        name: String,
        thresholds: Vec<CondValue>,
        reverse: bool,
        show_value: bool,
    },
    Top {
        rank: u32,
        percent: bool,
        bottom: bool,
    },
    AboveAverage {
        above: bool,
        or_equal: bool,
        deviations: u32,
    },
    Duplicates {
        unique: bool,
    },
    /// Operator (contains, notContains, beginsWith, endsWith) and text.
    Text(String, String),
    Blanks(bool),
    Errors(bool),
    /// Something the drawing leaves out, by its name in the file.
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct CondRule {
    pub areas: Vec<Area>,
    pub kind: CondKind,
    pub priority: i64,
    pub stop: bool,
    pub change: StyleChange,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Validation {
    pub areas: Vec<Area>,
    pub kind: String,
    pub operator: String,
    pub formula1: Option<String>,
    pub formula2: Option<String>,
    /// stop, warning, or information: what happens with other values.
    pub alert: String,
    pub ignore_blank: bool,
    pub hide_dropdown: bool,
    pub show_message: bool,
    pub show_error: bool,
    pub title: String,
    pub message: String,
    pub error_title: String,
    pub error: String,
}

/// Where a drawing sits: cells with offsets in points, and its size when it does not stretch.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Anchor {
    pub from: AnchorPoint,
    pub to: Option<AnchorPoint>,
    pub size: Option<(f32, f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AnchorPoint {
    pub row: u32,
    pub col: u32,
    pub dx: f32,
    pub dy: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DrawingKind {
    /// The file part that holds the picture, and the part of it to show.
    Picture {
        part: String,
        crop: Option<[f32; 4]>,
    },
    Chart(Box<Chart>),
    Shape(Box<Shape>),
    /// Buttons or a timeline that filter pivot tables or a table.
    Slicer(Box<Slicer>),
    /// Something the drawing leaves out, in plain words.
    Other(String),
}

/// A shape, a text box, or a line.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shape {
    /// The name of a built-in outline, such as `roundRect`, or nothing for one that was drawn.
    pub outline: String,
    /// What the handles of the outline are set to.
    pub handles: Vec<(String, f64)>,
    pub is_text_box: bool,
    pub is_line: bool,
    pub text: String,
    pub font: Option<String>,
    /// Points.
    pub size: Option<f32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// The color of the text.
    pub color: Option<Rgb>,
    pub align: HAlign,
    /// Text starts at the top, as in the file when it says nothing.
    pub is_centered: bool,
    pub is_at_bottom: bool,
    pub fill: Option<Rgb>,
    /// From 0 to 1.
    pub transparency: f32,
    pub line: Option<Rgb>,
    /// Points.
    pub weight: f32,
    /// The pattern of the line, by its name in the file.
    pub dash: Option<String>,
    /// Arrows at the start and at the end of a line.
    pub arrows: [bool; 2],
}

/// Whether a drawing follows the cells below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Placement {
    #[default]
    MoveAndSize,
    Move,
    Free,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Drawing {
    pub name: String,
    pub anchor: Anchor,
    pub kind: DrawingKind,
    pub setup: DrawingSetup,
}

/// What every kind of drawing can have.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DrawingSetup {
    /// Degrees clockwise.
    pub rotation: f32,
    pub flips: [bool; 2],
    pub alt_text: String,
    pub placement: Placement,
    pub keeps_ratio: bool,
    /// The macro that a click runs, as the file names it.
    pub macro_name: Option<String>,
    /// Where a click leads, and what is shown for it. Places in the workbook start with `#`.
    pub link: Option<(String, String)>,
}

/// A shape or a button on a sheet that runs a macro.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MacroButton {
    /// The macro as the file names it, such as `Module1.Update`.
    pub macro_name: String,
    pub text: String,
    pub anchor: Anchor,
    /// Whether it is also one of the drawings, or else a plain button.
    pub is_drawing: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PageSetup {
    pub landscape: bool,
    /// Excel's paper number. 1 is Letter and 9 is A4.
    pub paper: u32,
    /// Percent.
    pub scale: u32,
    /// Pages across and down when the sheet shrinks to fit. Zero means as many as needed.
    pub fit: Option<(u32, u32)>,
    /// Inches: left, right, top, bottom.
    pub margins: [f32; 4],
    pub gridlines: bool,
    pub headings: bool,
    pub center_horizontally: bool,
    pub over_then_down: bool,
    pub center_vertically: bool,
    pub black_and_white: bool,
    pub draft: bool,
    /// The number of the first page, when it is not 1.
    pub first_page: Option<u32>,
    /// Inches from the edges of the paper to the header and to the footer.
    pub edges: [f32; 2],
    /// First rows and columns of new pages.
    pub row_breaks: Vec<u32>,
    pub col_breaks: Vec<u32>,
    pub header: String,
    pub footer: String,
}

impl Default for PageSetup {
    fn default() -> Self {
        Self {
            landscape: false,
            paper: 1,
            scale: 100,
            fit: None,
            margins: [0.7, 0.7, 0.75, 0.75],
            gridlines: false,
            headings: false,
            center_horizontally: false,
            over_then_down: false,
            center_vertically: false,
            black_and_white: false,
            draft: false,
            first_page: None,
            edges: [0.3, 0.3],
            row_breaks: Vec::new(),
            col_breaks: Vec::new(),
            header: String::new(),
            footer: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Comment {
    pub row: u32,
    pub col: u32,
    pub author: String,
    pub text: String,
    /// Whether its box stays open.
    pub is_shown: bool,
    /// Width and height of the box in points.
    pub size: Option<(f32, f32)>,
    /// The conversation, when it is not a plain note: the comment and the replies to it.
    pub talk: Vec<Remark>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Remark {
    pub author: String,
    pub text: String,
    /// As in the file, such as `2024-05-01T09:30:00.00`.
    pub date: String,
    pub is_done: bool,
}

/// How a sheet is shown.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct View {
    /// Percent, when it is not 100.
    pub zoom: Option<u32>,
    pub hide_headings: bool,
    pub hide_zeros: bool,
    pub show_formulas: bool,
    /// The name of a view other than the normal one: pageBreakPreview or pageLayout.
    pub mode: Option<String>,
    /// The row and column in the corner.
    pub corner: (u32, u32),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sheet {
    pub name: String,
    /// The name of the sheet's module in the macros of the workbook.
    pub code_name: Option<String>,
    pub visibility: Visibility,
    /// The part of the file that holds the sheet, when it has one.
    pub part: String,
    pub rows: Rows,
    /// Sorted and without overlaps.
    pub columns: Vec<ColumnSpan>,
    pub default_col_width: Option<f64>,
    pub default_row_height: Option<f32>,
    /// Whether totals stand above and left of the rows and columns that are grouped.
    pub summary_above: bool,
    pub summary_left: bool,
    pub merges: Vec<Area>,
    /// Rows and columns that stay in place when scrolling.
    pub freeze: (u32, u32),
    pub hide_gridlines: bool,
    pub right_to_left: bool,
    pub tab_color: Option<Rgb>,
    pub auto_filter: Option<Area>,
    /// What columns of the filter show, counted from its first one.
    pub filter_rules: Vec<(u32, Rule)>,
    pub tables: Vec<Table>,
    pub pivots: Vec<Arc<super::pivot::Pivot>>,
    pub conditional: Vec<CondRule>,
    pub validations: Vec<Validation>,
    pub drawings: Vec<Drawing>,
    /// Drawings that are not shown.
    pub hidden_drawings: Vec<Drawing>,
    pub buttons: Vec<MacroButton>,
    pub links: Vec<(Area, String)>,
    /// What links show when the pointer is over them.
    pub link_tips: Vec<(Area, String)>,
    pub comments: Vec<Comment>,
    pub page: PageSetup,
    pub view: View,
    pub protection: Option<Protection>,
    pub edit_ranges: Vec<EditRange>,
    /// Whether the sheet had more cells than were read.
    pub truncated: bool,
}

impl Sheet {
    pub fn cell(&self, row: u32, col: u32) -> Option<&Cell> {
        self.rows.get(row)?.cell(col)
    }

    pub fn cell_mut(&mut self, row: u32, col: u32) -> &mut Cell {
        self.rows.row_mut(row).cell_mut(col)
    }

    /// The smallest area from the first to the last cell with a value or formula.
    pub fn used_area(&self) -> Option<Area> {
        let blocks = self.rows.blocks().iter();
        blocks.filter_map(|b| b.facts().used).reduce(Area::union)
    }

    /// The smallest area with every stored cell, including empty ones that only have a style.
    pub fn stored_area(&self) -> Option<Area> {
        let blocks = self.rows.blocks().iter();
        blocks.filter_map(|b| b.facts().stored).reduce(Area::union)
    }

    pub fn column(&self, col: u32) -> Option<&ColumnSpan> {
        let at = self.columns.partition_point(|c| c.last < col);
        self.columns.get(at).filter(|c| c.first <= col)
    }

    /// The width of a column in points, or zero when it is hidden.
    pub fn column_points(&self, col: u32) -> f32 {
        let span = self.column(col);
        if span.is_some_and(|c| c.hidden) {
            return 0.0;
        }
        let chars = span
            .and_then(|c| c.width)
            .or(self.default_col_width)
            .unwrap_or(DEFAULT_COLUMN_CHARS);
        chars_to_points(chars)
    }

    /// The style of a cell, falling back to its row and column.
    pub fn style_at(&self, row: u32, col: u32) -> u32 {
        let data = self.rows.get(row);
        data.and_then(|r| r.cell(col))
            .map(|c| c.style)
            .or_else(|| data.and_then(|r| r.style))
            .or_else(|| self.column(col).and_then(|c| c.style))
            .unwrap_or(0)
    }

    pub fn merge_at(&self, row: u32, col: u32) -> Option<Area> {
        self.merges.iter().copied().find(|m| m.contains(row, col))
    }
}

/// Column widths count digits of the default font, which are seven pixels wide at 96 dpi.
pub fn chars_to_points(chars: f64) -> f32 {
    (crate::xlsx::decode_column_width(chars).0 * 0.75) as f32
}

#[derive(Debug, Clone, PartialEq)]
pub struct DefinedName {
    pub name: String,
    /// The sheet the name belongs to, or none for the whole workbook.
    pub sheet: Option<usize>,
    pub formula: String,
    pub hidden: bool,
    pub comment: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    /// In the order Excel's theme numbers use: light 1, dark 1, light 2, dark 2, accents, links.
    pub colors: [Rgb; 12],
    pub major_font: Arc<str>,
    pub minor_font: Arc<str>,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            colors: [
                [255, 255, 255],
                [0, 0, 0],
                [0xEE, 0xEC, 0xE1],
                [0x1F, 0x49, 0x7D],
                [0x4F, 0x81, 0xBD],
                [0xC0, 0x50, 0x4D],
                [0x9B, 0xBB, 0x59],
                [0x80, 0x64, 0xA2],
                [0x4B, 0xAC, 0xC6],
                [0xF7, 0x96, 0x46],
                [0, 0, 0xFF],
                [0x80, 0, 0x80],
            ],
            major_font: "Calibri Light".into(),
            minor_font: "Calibri".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Workbook {
    pub kind: FileKind,
    pub date1904: bool,
    pub sheets: Vec<Sheet>,
    /// The sheet shown when the file opens.
    pub active: usize,
    /// The name of the workbook's own module in its macros.
    pub code_name: Option<String>,
    /// Never empty. The first one is the default.
    pub styles: Vec<Style>,
    /// The cell styles of the workbook, which only macros ask for.
    pub named_styles: Vec<NamedStyle>,
    pub names: Vec<DefinedName>,
    pub lock: WorkbookLock,
    pub properties: Properties,
    pub theme: Theme,
    /// What was not read, in plain words.
    pub notes: Vec<String>,
}

impl Workbook {
    pub fn new(kind: FileKind) -> Self {
        Self {
            kind,
            date1904: false,
            sheets: Vec::new(),
            active: 0,
            code_name: None,
            styles: vec![Style::default()],
            named_styles: Vec::new(),
            names: Vec::new(),
            lock: WorkbookLock::default(),
            properties: Properties::default(),
            theme: Theme::default(),
            notes: Vec::new(),
        }
    }

    pub fn sheet_index(&self, name: &str) -> Option<usize> {
        let same = |s: &Sheet| s.name == name;
        self.sheets.iter().position(same).or_else(|| {
            let lower = name.to_lowercase();
            self.sheets
                .iter()
                .position(|s| s.name.to_lowercase() == lower)
        })
    }

    pub fn style(&self, index: u32) -> &Style {
        self.styles.get(index as usize).unwrap_or(&self.styles[0])
    }

    /// A cell's value as the sheet shows it.
    pub fn shown(&self, cell: &Cell) -> Formatted {
        if let Some(text) = cell.extra.as_ref().and_then(|e| e.shown.as_ref()) {
            return Formatted {
                text: text.clone(),
                ..Formatted::default()
            };
        }
        numfmt::format_value(
            &self.style(cell.style).number_format,
            &cell.value,
            self.date1904,
        )
    }

    /// What a person would type to get the cell's content.
    pub fn input(&self, cell: &Cell) -> String {
        if let Some(formula) = &cell.formula {
            return format!("={formula}");
        }
        let code = &self.style(cell.style).number_format;
        match &cell.value {
            Value::Empty => String::new(),
            Value::Text(text) => {
                let looks_typed = matches!(
                    super::input::parse_typed(text, code, self.date1904),
                    super::input::Input::Text(ref t) if t.as_str() == &**text
                );
                if looks_typed {
                    text.to_string()
                } else {
                    format!("'{text}")
                }
            }
            Value::Bool(v) => if *v { "TRUE" } else { "FALSE" }.into(),
            Value::Error(e) => e.as_str().into(),
            Value::Number(v) => {
                let format = NumberFormat::cached(code);
                super::input::formatted_input(*v, &format, self.date1904)
                    .unwrap_or_else(|| numfmt::full_precision(*v))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_parse_and_print_in_every_form() {
        for text in ["A1", "B2:D9", "A:C", "2:5", "XFD1048576"] {
            assert_eq!(Area::parse(text).unwrap().to_string(), text);
        }
        assert_eq!(Area::parse("$D$9:B2").unwrap().to_string(), "B2:D9");
        for bad in ["", "A", "1", "A0", "XFE1", "A1048577", "A:1", "A1:B", "é1"] {
            assert_eq!(Area::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn used_area_ignores_cells_that_only_have_a_style() {
        let mut sheet = Sheet::default();
        sheet.cell_mut(9, 9).style = 1;
        assert_eq!(sheet.used_area(), None);
        sheet.cell_mut(4, 2).value = Value::Number(1.0);
        sheet.cell_mut(1, 3).value = Value::text("x");
        assert_eq!(sheet.used_area().unwrap().to_string(), "C2:D5");
        assert_eq!(sheet.stored_area().unwrap().to_string(), "C2:J10");
    }
}
