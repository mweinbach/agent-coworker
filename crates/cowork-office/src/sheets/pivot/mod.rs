//! Pivot tables: what a file says about them, and the work of filling them again.
//!
//! [`read`] turns the parts of a file into the model below. [`cache`] holds the rows a pivot table
//! summarizes, [`compute`] adds them up and lays them out, and [`write`] stores the result in the
//! parts. [`change`] turns a wish such as "Region in the rows" into a new layout. Nothing here
//! touches cells; that is the work of `edit::pivots`. Other code starts at [`api`].

pub mod api;
pub mod cache;
pub mod change;
pub mod compute;
pub mod filter;
pub mod find;
pub mod group;
pub mod items;
pub mod looks;
pub mod outside;
pub mod ranges;
pub mod read;
mod tree;
pub mod values;
pub mod words;
pub mod write;

use std::sync::Arc;

use super::model::{Area, ErrorKind, Value};
pub use tree::compare_items;

/// The number the file uses for the place of the values among the rows or columns.
pub const VALUES: i64 = -2;
const NO_ROWS: &str = "The file has no copy of its data, which is somewhere else. Refresh it from a file with the data.";
/// Rows of data one pivot table may summarize.
pub const MAX_RECORDS: usize = 1_048_576;
/// Records times fields.
pub const MAX_CACHED_VALUES: usize = 16_000_000;
/// Different values of one field in the rows, columns, or filters. Excel has the same limit.
pub const MAX_ITEMS: usize = 1_048_576;
pub const MAX_FIELDS: usize = 16_384;
/// Row lines times column lines.
pub const MAX_CELLS: usize = 1_000_000;

/// One value of a field. Records name items by their number.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Blank,
    Number(f64),
    /// A day and time as Excel counts them.
    Date(f64),
    Text(Arc<str>),
    Bool(bool),
    Error(ErrorKind),
}

impl Item {
    pub fn value(&self) -> Value {
        match self {
            Self::Blank => Value::Empty,
            Self::Number(v) | Self::Date(v) => Value::Number(*v),
            Self::Text(text) => Value::Text(text.clone()),
            Self::Bool(v) => Value::Bool(*v),
            Self::Error(e) => Value::Error(*e),
        }
    }
}

/// Where the rows of a pivot table come from.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Range {
        sheet: String,
        area: Area,
    },
    /// A table or a defined name.
    Name(String),
    /// Several places put together.
    Ranges(Vec<ranges::Part>),
    /// Another workbook, and the cells, table, or name in it when the file says so.
    File {
        file: String,
        place: Option<Box<Source>>,
    },
    /// Something that cannot be read here, in plain words.
    Other(String),
}

impl Source {
    /// Whether the rows are not in this workbook. The file mostly has a copy of them.
    pub fn is_outside(&self) -> bool {
        matches!(self, Self::File { .. } | Self::Other(_))
    }

    /// Why the rows cannot be read again without help, if that is so.
    pub fn why_unread(&self) -> Option<String> {
        match self {
            Self::File { file, .. } => {
                Some(format!("Its data comes from another workbook, \"{file}\"."))
            }
            Self::Other(reason) => Some(reason.clone()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    Range,
    Seconds,
    Minutes,
    Hours,
    Days,
    Months,
    Quarters,
    Years,
}

impl GroupBy {
    pub const NAMES: [(&'static str, Self); 8] = [
        ("range", Self::Range),
        ("seconds", Self::Seconds),
        ("minutes", Self::Minutes),
        ("hours", Self::Hours),
        ("days", Self::Days),
        ("months", Self::Months),
        ("quarters", Self::Quarters),
        ("years", Self::Years),
    ];

    pub fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|n| n.1 == self)
            .map_or("range", |n| n.0)
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|n| n.0 == name).map(|n| n.1)
    }
}

/// Steps between two ends, for numbers and dates.
#[derive(Debug, Clone, PartialEq)]
pub struct Steps {
    pub by: GroupBy,
    pub start: f64,
    pub end: f64,
    pub interval: f64,
    /// Whether the ends follow the data.
    pub auto_start: bool,
    pub auto_end: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GroupKind {
    Steps(Steps),
    /// The group of each item of the base field.
    Picked(Vec<u32>),
}

/// How a field puts the items of another field, or its own, together.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// The field with the values that are grouped.
    pub base: usize,
    pub kind: GroupKind,
    pub items: Vec<Item>,
}

/// A column of the data, a group of one, or a calculation.
#[derive(Debug, Clone, PartialEq)]
pub struct CacheField {
    pub name: Arc<str>,
    pub items: Vec<Item>,
    /// The number format of the column.
    pub format: Arc<str>,
    pub formula: Option<String>,
    pub group: Option<Group>,
    /// Whether the records have a value for it.
    pub is_stored: bool,
    /// Whether the file lists the items. Records of other fields hold the values themselves.
    pub lists_items: bool,
}

impl CacheField {
    /// The items a pivot table shows for the field.
    pub fn shown_items(&self) -> &[Item] {
        self.group.as_ref().map_or(&self.items, |g| &g.items)
    }

    pub fn has_dates(&self) -> bool {
        self.items.iter().any(|i| matches!(i, Item::Date(_)))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cache {
    pub id: u32,
    pub part: String,
    pub records_part: Option<String>,
    pub source: Source,
    pub fields: Vec<CacheField>,
    /// Items that formulas work out, in the order in which that is done.
    pub calculated: Vec<items::CalculatedItem>,
    /// Why layouts of this data cannot be worked out here, in plain words.
    pub obstacle: Option<String>,
}

impl Cache {
    pub fn field(&self, name: &str) -> Option<usize> {
        let same = |f: &CacheField| *f.name == *name;
        self.fields.iter().position(same).or_else(|| {
            let lower = name.trim().to_lowercase();
            self.fields
                .iter()
                .position(|f| f.name.trim().to_lowercase() == lower)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Function {
    #[default]
    Sum,
    Count,
    Average,
    Max,
    Min,
    Product,
    CountNumbers,
    StdDev,
    StdDevP,
    Var,
    VarP,
}

impl Function {
    /// As data fields name it, as subtotals name it, as operations name it, and in a caption.
    pub const NAMES: [(Self, &'static str, &'static str, &'static str, &'static str); 11] = [
        (Self::Sum, "sum", "sum", "sum", "Sum"),
        (Self::Count, "count", "countA", "count", "Count"),
        (Self::Average, "average", "avg", "average", "Average"),
        (Self::Max, "max", "max", "max", "Max"),
        (Self::Min, "min", "min", "min", "Min"),
        (Self::Product, "product", "product", "product", "Product"),
        (
            Self::CountNumbers,
            "countNums",
            "count",
            "count_numbers",
            "Count",
        ),
        (Self::StdDev, "stdDev", "stdDev", "std_dev", "StdDev"),
        (Self::StdDevP, "stdDevp", "stdDevP", "std_dev_p", "StdDevp"),
        (Self::Var, "var", "var", "var", "Var"),
        (Self::VarP, "varp", "varP", "var_p", "Varp"),
    ];

    fn row(self) -> &'static (Self, &'static str, &'static str, &'static str, &'static str) {
        Self::NAMES
            .iter()
            .find(|n| n.0 == self)
            .unwrap_or(&Self::NAMES[0])
    }

    pub fn data_name(self) -> &'static str {
        self.row().1
    }

    pub fn subtotal_name(self) -> &'static str {
        self.row().2
    }

    pub fn op_name(self) -> &'static str {
        self.row().3
    }

    pub fn caption(self) -> &'static str {
        self.row().4
    }

    pub fn parse_op(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|n| n.3 == name).map(|n| n.0)
    }
}

/// How a value is shown in relation to others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShowAs {
    #[default]
    Normal,
    PercentOfTotal,
    PercentOfRow,
    PercentOfColumn,
    PercentOf,
    Difference,
    PercentDifference,
    RunningTotal,
    PercentRunningTotal,
    Index,
    PercentOfParentRow,
    PercentOfParentColumn,
    PercentOfParent,
    RankAscending,
    RankDescending,
}

impl ShowAs {
    /// The name in the file, the name in operations, and whether the file keeps it in an extension.
    pub const NAMES: [(Self, &'static str, &'static str, bool); 15] = [
        (Self::Normal, "normal", "normal", false),
        (
            Self::PercentOfTotal,
            "percentOfTotal",
            "percent_of_total",
            false,
        ),
        (Self::PercentOfRow, "percentOfRow", "percent_of_row", false),
        (
            Self::PercentOfColumn,
            "percentOfCol",
            "percent_of_column",
            false,
        ),
        (Self::PercentOf, "percent", "percent_of", false),
        (Self::Difference, "difference", "difference", false),
        (
            Self::PercentDifference,
            "percentDiff",
            "percent_difference",
            false,
        ),
        (Self::RunningTotal, "runTotal", "running_total", false),
        (
            Self::PercentRunningTotal,
            "percentOfRunningTotal",
            "percent_running_total",
            true,
        ),
        (Self::Index, "index", "index", false),
        (
            Self::PercentOfParentRow,
            "percentOfParentRow",
            "percent_of_parent_row",
            true,
        ),
        (
            Self::PercentOfParentColumn,
            "percentOfParentCol",
            "percent_of_parent_column",
            true,
        ),
        (
            Self::PercentOfParent,
            "percentOfParent",
            "percent_of_parent",
            true,
        ),
        (Self::RankAscending, "rankAscending", "rank_ascending", true),
        (
            Self::RankDescending,
            "rankDescending",
            "rank_descending",
            true,
        ),
    ];

    pub fn op_name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|n| n.0 == self)
            .map_or("normal", |n| n.2)
    }

    pub fn parse_op(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|n| n.2 == name).map(|n| n.0)
    }

    /// Whether it compares with an item of a field that has to be named.
    pub fn needs_field(self) -> bool {
        matches!(
            self,
            Self::PercentOf
                | Self::Difference
                | Self::PercentDifference
                | Self::RunningTotal
                | Self::PercentRunningTotal
                | Self::PercentOfParent
                | Self::RankAscending
                | Self::RankDescending
        )
    }

    pub fn needs_item(self) -> bool {
        matches!(
            self,
            Self::PercentOf | Self::Difference | Self::PercentDifference
        )
    }

    pub fn is_percent(self) -> bool {
        !matches!(
            self,
            Self::Normal
                | Self::Difference
                | Self::RunningTotal
                | Self::Index
                | Self::RankAscending
                | Self::RankDescending
        )
    }
}

/// The item that others are compared with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseItem {
    Previous,
    Next,
    Item(u32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct DataField {
    pub field: usize,
    pub name: Arc<str>,
    pub function: Function,
    pub show_as: ShowAs,
    pub base_field: usize,
    pub base_item: BaseItem,
    /// Empty when cells keep the format they have.
    pub format: Option<Arc<str>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Order {
    /// The order of the items, which a person can change.
    #[default]
    Manual,
    Ascending,
    Descending,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PivotItem {
    /// Its number among the items the cache shows for the field.
    pub item: u32,
    pub hidden: bool,
    pub collapsed: bool,
    /// Whether the data no longer has it.
    pub gone: bool,
    pub caption: Option<Arc<str>>,
}

impl PivotItem {
    pub fn new(item: u32) -> Self {
        Self {
            item,
            hidden: false,
            collapsed: false,
            gone: false,
            caption: None,
        }
    }
}

/// What a pivot table says about one field of its data.
#[derive(Debug, Clone, PartialEq)]
pub struct PivotField {
    pub caption: Option<Arc<str>>,
    /// Shares its column with the field after it.
    pub compact: bool,
    /// Starts each item on a row of its own.
    pub outline: bool,
    pub subtotal_on_top: bool,
    /// Whether it has the subtotal that follows the function of the values.
    pub default_subtotal: bool,
    pub subtotals: Vec<Function>,
    pub items: Vec<PivotItem>,
    pub order: Order,
    /// The data field whose values give the order.
    pub order_by: Option<usize>,
    /// The one column or row whose values count, as fields of the other axis with an item of each,
    /// from the outside in. Empty for the totals.
    pub order_in: Vec<(usize, u32)>,
    /// Shows items without data.
    pub show_empty: bool,
    pub blank_line: bool,
    pub repeat_labels: bool,
    pub include_new: bool,
    /// For a filter: whether several items can be chosen.
    pub several: bool,
}

impl Default for PivotField {
    fn default() -> Self {
        Self {
            caption: None,
            compact: true,
            outline: true,
            subtotal_on_top: true,
            default_subtotal: true,
            subtotals: Vec::new(),
            items: Vec::new(),
            order: Order::Manual,
            order_by: None,
            order_in: Vec::new(),
            show_empty: false,
            blank_line: false,
            repeat_labels: false,
            include_new: false,
            several: false,
        }
    }
}

impl PivotField {
    pub fn is_compact(&self) -> bool {
        self.compact && self.outline
    }

    pub fn has_subtotal(&self) -> bool {
        self.default_subtotal || !self.subtotals.is_empty()
    }
}

/// A place among the rows or columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Field(usize),
    /// The names of the data fields, when there are several.
    Values,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub field: usize,
    /// The one item that is shown, by its number in the cache.
    pub item: Option<u32>,
}

/// A filter by name, date, value, or rank.
#[derive(Debug, Clone, PartialEq)]
pub struct Filter {
    pub field: usize,
    pub kind: FilterKind,
    /// The data field that is compared.
    pub measure: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compare {
    Equal,
    NotEqual,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
    Between,
    NotBetween,
    BeginsWith,
    NotBeginsWith,
    EndsWith,
    NotEndsWith,
    Contains,
    NotContains,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FilterKind {
    Name(Compare, String, String),
    /// Compares the dates under a field, whose items may be groups of them.
    Date {
        compare: Compare,
        first: f64,
        second: f64,
        /// Whether the time of day does not count.
        whole_days: bool,
    },
    Period(filter::Period),
    Value(Compare, f64, f64),
    /// The first or last items by their value.
    Top {
        count: f64,
        top: bool,
    },
    /// The first items that make up a part of the total, in percent.
    TopPercent {
        percent: f64,
        top: bool,
    },
    /// The first items that add up to a sum.
    TopSum {
        sum: f64,
        top: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PivotStyle {
    pub name: Option<Arc<str>>,
    pub row_headers: bool,
    pub column_headers: bool,
    pub row_stripes: bool,
    pub column_stripes: bool,
}

impl Default for PivotStyle {
    fn default() -> Self {
        Self {
            name: Some("PivotStyleLight16".into()),
            row_headers: true,
            column_headers: true,
            row_stripes: false,
            column_stripes: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineKind {
    #[default]
    Item,
    /// A subtotal, with its own function unless it follows the values.
    Subtotal(Option<Function>),
    Grand,
    Blank,
}

/// One row below the headers, or one column of values.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Line {
    pub kind: LineKind,
    /// For each level the position in the field's items, or the number of the data field. Shorter
    /// than the axis for headers and totals, and empty for grand totals.
    pub path: Vec<u32>,
    pub data: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Captions {
    pub values: Arc<str>,
    pub grand: Option<Arc<str>>,
    pub rows: Option<Arc<str>>,
    pub columns: Option<Arc<str>>,
    /// Shown for cells without data.
    pub missing: Option<Arc<str>>,
    /// Shown for cells with an error.
    pub error: Option<Arc<str>>,
}

impl Default for Captions {
    fn default() -> Self {
        Self {
            values: "Values".into(),
            grand: None,
            rows: None,
            columns: None,
            missing: None,
            error: None,
        }
    }
}

/// Where a pivot table stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// The cells with headers and values, without the filters above them.
    pub area: Area,
    pub pages: u32,
    /// How many filters stand in a row or column before the next one starts. Zero is all of them.
    pub wrap: u32,
    pub across: bool,
}

impl Frame {
    /// Rows and blocks of columns that the filters take.
    fn page_size(self) -> (u32, u32) {
        if self.pages == 0 {
            return (0, 0);
        }
        let wrap = match self.wrap {
            0 => self.pages,
            n => n.min(self.pages),
        };
        let other = self.pages.div_ceil(wrap);
        if self.across && self.wrap > 0 {
            (other, wrap)
        } else {
            (wrap, other)
        }
    }

    /// Rows above the headers that belong to the pivot table, with the empty one.
    pub fn rows_above(self) -> u32 {
        match self.page_size().0 {
            0 => 0,
            rows => rows + 1,
        }
    }

    /// The cell with the name of each filter. What it shows stands right of it.
    pub fn page_cells(self) -> Vec<(u32, u32)> {
        let (down, across) = self.page_size();
        let top = self.area.top.saturating_sub(self.rows_above());
        (0..self.pages)
            .map(|at| {
                let (row, block) = if self.across && self.wrap > 0 {
                    (at / across, at % across)
                } else {
                    (at % down, at / down)
                };
                (top + row, self.area.left + block * 3)
            })
            .collect()
    }

    fn page_areas(self) -> impl Iterator<Item = Area> {
        let cells = self.page_cells().into_iter();
        cells.map(|(row, col)| Area::new((row, col), (row, col + 1)))
    }

    pub fn page_area(self) -> Option<Area> {
        self.page_areas().reduce(Area::union)
    }

    /// Everything that belongs to the pivot table.
    pub fn whole(self) -> Area {
        self.page_area().map_or(self.area, |p| p.union(self.area))
    }

    pub fn touches(self, area: Area) -> bool {
        self.area.intersect(area).is_some()
            || self.page_areas().any(|p| p.intersect(area).is_some())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pivot {
    pub name: String,
    pub part: String,
    pub cache: Arc<Cache>,
    /// Whether the workbook counts days from 1904.
    pub date1904: bool,
    /// The cells with headers and values, without the filters above them.
    pub area: Area,
    pub first_header_row: u32,
    pub first_data_row: u32,
    pub first_data_col: u32,
    pub fields: Vec<PivotField>,
    /// Fields that a slicer or timeline filters, also when they are nowhere in the table.
    pub sliced: Vec<usize>,
    pub rows: Vec<Axis>,
    pub columns: Vec<Axis>,
    pub pages: Vec<Page>,
    /// How many filters stand below each other before the next column starts. None is all of them.
    pub page_wrap: u32,
    pub page_across: bool,
    pub data: Vec<DataField>,
    pub filters: Vec<Filter>,
    /// The row of grand totals at the bottom.
    pub total_row: bool,
    /// The column of grand totals at the right.
    pub total_column: bool,
    pub show_headers: bool,
    pub indent: u32,
    /// Whether a label is one merged cell beside or above everything that belongs to it.
    pub merge_labels: bool,
    /// The form that new fields take.
    pub compact: bool,
    pub outline: bool,
    pub fits_columns: bool,
    /// Whether the names of several values stand in the first row, without a heading above them.
    pub hides_values_row: bool,
    pub captions: Captions,
    pub style: PivotStyle,
    pub row_lines: Vec<Line>,
    pub column_lines: Vec<Line>,
    /// Why this layout cannot be worked out here, in plain words.
    pub obstacle: Option<String>,
}

impl Pivot {
    pub fn frame(&self) -> Frame {
        Frame {
            area: self.area,
            pages: self.pages.len() as u32,
            wrap: self.page_wrap,
            across: self.page_across,
        }
    }

    /// The filters above the pivot table, as the label cells of each.
    pub fn page_cells(&self) -> Vec<(u32, u32)> {
        self.frame().page_cells()
    }

    /// Rows above the headers that belong to the pivot table, with the empty one.
    pub fn rows_above(&self) -> u32 {
        self.frame().rows_above()
    }

    /// The area of the filters.
    pub fn page_area(&self) -> Option<Area> {
        self.frame().page_area()
    }

    pub fn contains(&self, row: u32, col: u32) -> bool {
        self.frame().touches(Area::cell(row, col))
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.columns.is_empty() && self.data.is_empty()
    }

    pub fn field_name(&self, field: usize) -> Arc<str> {
        let own = self.fields.get(field).and_then(|f| f.caption.clone());
        own.or_else(|| self.cache.fields.get(field).map(|f| f.name.clone()))
            .unwrap_or_default()
    }

    /// The name an item has in lists and labels.
    pub fn item_name(&self, field: usize, item: &PivotItem) -> String {
        tree::item_name(self, field, item)
    }

    /// Finds a field by the name in the data or the one shown here.
    pub fn field(&self, name: &str) -> Option<usize> {
        self.cache.field(name).or_else(|| {
            let lower = name.trim().to_lowercase();
            self.fields.iter().position(|f| {
                f.caption
                    .as_ref()
                    .is_some_and(|c| c.trim().to_lowercase() == lower)
            })
        })
    }

    pub fn is_on_axis(&self, field: usize) -> bool {
        let named = |axis: &Axis| *axis == Axis::Field(field);
        self.rows.iter().any(named)
            || self.columns.iter().any(named)
            || self.pages.iter().any(|p| p.field == field)
    }

    /// Whether something chooses among the items of a field: its place in the table, or a slicer.
    pub fn can_filter(&self, field: usize) -> bool {
        self.is_on_axis(field) || self.sliced.contains(&field)
    }

    /// Whether the choice of items leaves this one in.
    pub fn is_chosen(&self, field: usize, item: &PivotItem) -> bool {
        let page = self.pages.iter().find(|p| p.field == field);
        match page.and_then(|p| p.item) {
            Some(only) => item.item == only,
            None => !item.hidden,
        }
    }

    /// Why the pivot table can only show its last values, if that is so.
    pub fn why_fixed(&self) -> Option<&str> {
        self.why_only_excel()
            .or_else(|| self.lacks_data().then_some(NO_ROWS))
    }

    /// Why nothing about it can be worked out here, also not with new data.
    pub fn why_only_excel(&self) -> Option<&str> {
        self.obstacle.as_deref().or(self.cache.obstacle.as_deref())
    }

    /// Whether its data is somewhere else and the file has no copy of it.
    pub fn lacks_data(&self) -> bool {
        self.cache.source.is_outside() && self.cache.records_part.is_none()
    }
}
