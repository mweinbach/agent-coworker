//! The filters of a table: what each of its columns lets through, and which rows that leaves.

use std::collections::HashSet;

use super::formula::Criteria;
use super::model::{Area, Cell, Sheet, Table, Value, Workbook};
use super::numfmt::{NumberFormat, date_parts};
use super::read_cells::unescape_text;
use super::xml::Element;

/// Choices read for one column. Excel lists fewer than this.
const MAX_CHOICES: usize = 1_048_576;
/// The parts of a date that a filter can name, from the largest one.
const DATE_PARTS: [&str; 6] = ["year", "month", "day", "hour", "minute", "second"];

#[derive(Debug, Clone, PartialEq)]
pub struct ColumnFilter {
    /// The column, counted from the first one of the table.
    pub column: usize,
    pub rule: ColumnRule,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ColumnRule {
    Listed(Choices),
    /// One or two conditions such as `>=10`. All of them have to hold, or any of them.
    Conditions {
        all: bool,
        texts: Vec<String>,
    },
    /// A rule by rank, color, or the current date, which is not worked out here.
    Other,
}

/// The values that a person ticked.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Choices {
    /// What the cells show, in lower case.
    pub texts: HashSet<String>,
    /// A year, or a year and month, and so on.
    pub dates: Vec<Vec<u32>>,
    pub blank: bool,
}

/// What a cell shows when it is one of many choices.
pub fn shown(book: &Workbook, cell: Option<&Cell>) -> String {
    let text = cell.map(|c| book.shown(c).text).unwrap_or_default();
    text.trim().to_owned()
}

/// The date in a cell, as its parts from the year on.
pub fn date_of(book: &Workbook, cell: Option<&Cell>) -> Option<Vec<u32>> {
    let cell = cell?;
    let Value::Number(serial) = cell.value else {
        return None;
    };
    if !NumberFormat::cached(&book.style(cell.style).number_format).is_date() {
        return None;
    }
    let d = date_parts(serial, book.date1904, 0)?;
    let year = u32::try_from(d.year).ok()?;
    Some(vec![year, d.month, d.day, d.hour, d.minute, d.second])
}

impl Choices {
    fn has(&self, book: &Workbook, cell: Option<&Cell>) -> bool {
        let text = shown(book, cell);
        if text.is_empty() {
            return self.blank;
        }
        if self.texts.contains(&text.to_lowercase()) {
            return true;
        }
        if self.dates.is_empty() {
            return false;
        }
        let date = date_of(book, cell);
        date.is_some_and(|date| self.dates.iter().any(|d| date.starts_with(d)))
    }
}

/// A column of a table with the test for its cells.
struct Test<'a> {
    col: u32,
    rule: &'a ColumnRule,
    conditions: Vec<Criteria>,
}

impl<'a> Test<'a> {
    fn new(table: &Table, filter: &'a ColumnFilter) -> Self {
        let conditions = match &filter.rule {
            ColumnRule::Conditions { texts, .. } => {
                let texts = texts.iter().map(|t| Value::text(t.as_str()));
                texts.map(|t| Criteria::new(&t)).collect()
            }
            _ => Vec::new(),
        };
        Self {
            col: table.area.left + filter.column as u32,
            rule: &filter.rule,
            conditions,
        }
    }

    fn accepts(&self, book: &Workbook, sheet: &Sheet, row: u32) -> bool {
        let cell = sheet.cell(row, self.col);
        match self.rule {
            ColumnRule::Listed(choices) => choices.has(book, cell),
            ColumnRule::Conditions { all, .. } => {
                let value = cell.map_or(&Value::Empty, |c| &c.value);
                let mut tests = self.conditions.iter().map(|c| c.matches(value));
                if *all {
                    tests.all(|t| t)
                } else {
                    tests.any(|t| t)
                }
            }
            ColumnRule::Other => true,
        }
    }
}

/// Whether each row between the header and the totals passes the filters, without the one of the
/// column `except`.
pub fn passing(book: &Workbook, sheet: &Sheet, table: &Table, except: Option<usize>) -> Vec<bool> {
    let Some(data) = table.data_area() else {
        return Vec::new();
    };
    let filters = table.filters.iter().filter(|f| Some(f.column) != except);
    let tests: Vec<Test<'_>> = filters.map(|f| Test::new(table, f)).collect();
    (data.top..=data.bottom)
        .map(|row| tests.iter().all(|t| t.accepts(book, sheet, row)))
        .collect()
}

/// Reads the filters of a table from its `autoFilter`.
pub fn read(root: &Element, area: Area) -> Vec<ColumnFilter> {
    let Some(filter) = root.child("autoFilter") else {
        return Vec::new();
    };
    let columns = filter.all("filterColumn").filter_map(|e| {
        let column = e.index("colId").filter(|c| *c < area.cols() as usize)?;
        let rule = rule(e.elements().find(|r| r.local() != "extLst")?);
        Some(ColumnFilter { column, rule })
    });
    columns.take(area.cols() as usize).collect()
}

fn rule(e: &Element) -> ColumnRule {
    match e.local() {
        "filters" => {
            let text = |f: &Element| unescape_text(f.attr("val").unwrap_or_default());
            let texts = e.all("filter").take(MAX_CHOICES);
            let dates = e.all("dateGroupItem").take(MAX_CHOICES);
            ColumnRule::Listed(Choices {
                texts: texts.map(|f| text(f).trim().to_lowercase()).collect(),
                dates: dates
                    .map(|d| {
                        let parts = DATE_PARTS.iter().map_while(|p| d.index(p));
                        parts.map(|v| v as u32).collect()
                    })
                    .filter(|d: &Vec<u32>| !d.is_empty())
                    .collect(),
                blank: e.flag("blank", false),
            })
        }
        "customFilters" => {
            let condition = |f: &Element| {
                let sign = match f.attr("operator").as_deref() {
                    Some("lessThan") => "<",
                    Some("lessThanOrEqual") => "<=",
                    Some("notEqual") => "<>",
                    Some("greaterThan") => ">",
                    Some("greaterThanOrEqual") => ">=",
                    _ => "=",
                };
                let value = unescape_text(f.attr("val").unwrap_or_default());
                // Excel writes a space for cells without content.
                format!("{sign}{}", value.trim())
            };
            ColumnRule::Conditions {
                all: e.flag("and", false),
                texts: e.all("customFilter").take(2).map(condition).collect(),
            }
        }
        _ => ColumnRule::Other,
    }
}

/// The element for the values that were ticked. `prefix` is the one of the table's elements.
pub fn write(
    prefix: &str,
    column: usize,
    texts: &[String],
    dates: &[Vec<u32>],
    blank: bool,
) -> Element {
    let e = |name: &str| Element::new(format!("{prefix}{name}"));
    let mut list = e("filters");
    if blank {
        list.set_attr("blank", "1");
    }
    for text in texts {
        list.push(e("filter").with("val", super::sheet_xml::escape_text(text)));
    }
    for date in dates {
        let mut item = e("dateGroupItem");
        for (name, value) in DATE_PARTS.iter().zip(date) {
            item.set_attr(name, &value.to_string());
        }
        let last = DATE_PARTS[date.len().clamp(1, DATE_PARTS.len()) - 1];
        list.push(item.with("dateTimeGrouping", last));
    }
    e("filterColumn").with("colId", column).with_child(list)
}
