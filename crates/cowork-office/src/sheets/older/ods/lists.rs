//! Names, and ranges that are filtered, sorted, or used as tables.

use super::Reader;
use super::sheet::Table;
use crate::sheets::model::{Area, cell_name};
use crate::sheets::older::book::is_name;
use crate::sheets::older::filters::{
    Column, Filter, FilterColumn, SortKey, Sorting, Table as List, auto_filter,
};
use crate::sheets::xml::{Document, Element};

const MAX_RANGES: usize = 10_000;
const MAX_NAMES: usize = 60_000;
const MAX_VALUES: usize = 10_000;

/// A range that the file has a name, a filter, or an order for.
pub struct Range {
    name: Option<String>,
    sheet: String,
    area: Area,
    has_buttons: bool,
    has_header: bool,
    source: Element,
}

/// The last element with a name, which is behind all tables.
pub fn last_part(content: &str, name: &str) -> Option<Element> {
    let start = content.rfind(&format!("<{name}>"))?;
    let close = format!("</{name}>");
    let end = start + content[start..].find(&close)? + close.len();
    Some(Document::parse(&content[start..end]).ok()?.root)
}

/// What a filter compares with, with its operator as Excel numbers it.
fn test(e: &Element) -> Option<(u8, String)> {
    let value = e.attr("table:value").unwrap_or_default();
    // These characters stand for others in the filters of Excel.
    let text = value
        .replace('~', "~~")
        .replace('*', "~*")
        .replace('?', "~?");
    Some(match e.attr("table:operator")?.as_str() {
        "=" => (2, text),
        "!=" => (5, text),
        "<" => (1, value),
        "<=" => (3, value),
        ">" => (4, value),
        ">=" => (6, value),
        "empty" => (2, String::new()),
        "!empty" => (5, " ".into()),
        "contains" => (2, format!("*{text}*")),
        "!contains" => (5, format!("*{text}*")),
        "begins" => (2, format!("{text}*")),
        "!begins" => (5, format!("{text}*")),
        "ends" => (2, format!("*{text}")),
        "!ends" => (5, format!("*{text}")),
        _ => return None,
    })
}

/// The filters of the columns, or none when they join in a way that Excel does not have.
fn filters(e: &Element) -> Option<Vec<FilterColumn>> {
    let mut conditions: Vec<(&Element, bool)> = Vec::new();
    for part in e.elements() {
        match part.local() {
            "filter-condition" => conditions.push((part, true)),
            "filter-and" | "filter-or" => {
                for inner in part.elements() {
                    if inner.local() != "filter-condition" {
                        return None;
                    }
                    conditions.push((inner, part.local() == "filter-and"));
                }
            }
            _ => {}
        }
    }
    let field = |e: &Element| e.index("table:field-number").unwrap_or(0) as u32;
    let first = conditions.first()?.0;
    let is_one_column = conditions.iter().all(|c| field(c.0) == field(first));
    if conditions.iter().any(|c| !c.1) && !is_one_column {
        return None;
    }
    let mut columns: Vec<FilterColumn> = Vec::new();
    for (e, joins) in conditions.into_iter().take(MAX_VALUES) {
        let index = field(e);
        let operator = e.attr("table:operator").unwrap_or_default();
        let items: Vec<String> = e
            .all("filter-set-item")
            .take(MAX_VALUES)
            .filter_map(|i| i.attr("table:value"))
            .collect();
        let filter = if operator.starts_with("top ") || operator.starts_with("bottom ") {
            Filter::Top {
                is_top: operator.starts_with("top"),
                is_percent: operator.ends_with("percent"),
                count: e.number("table:value")?.clamp(1.0, 500.0) as u16,
            }
        } else if !items.is_empty() || operator == "=" {
            let texts = if items.is_empty() {
                vec![e.attr("table:value").unwrap_or_default()]
            } else {
                items
            };
            Filter::Values {
                blanks: texts.iter().any(String::is_empty),
                texts: texts.into_iter().filter(|t| !t.is_empty()).collect(),
                dates: Vec::new(),
            }
        } else {
            Filter::Tests {
                joins,
                tests: vec![test(e)?],
            }
        };
        let known = columns.iter_mut().find(|c| c.index == index);
        let Some(known) = known.and_then(|c| c.filter.as_mut()) else {
            columns.push(FilterColumn {
                index,
                hides_button: false,
                filter: Some(filter),
            });
            continue;
        };
        match (known, filter) {
            (Filter::Tests { tests, .. }, Filter::Tests { tests: more, .. }) if tests.len() < 2 => {
                tests.extend(more);
            }
            (
                Filter::Values { blanks, texts, .. },
                Filter::Values {
                    blanks: more_blanks,
                    texts: more,
                    ..
                },
            ) if !joins => {
                *blanks |= more_blanks;
                texts.extend(more);
            }
            _ => return None,
        }
    }
    Some(columns)
}

impl Range {
    /// The rows without the names of the columns.
    fn data(&self) -> Area {
        let mut area = self.area;
        if self.has_header && area.top < area.bottom {
            area.top += 1;
        }
        area
    }

    fn sorting(&self) -> Option<Element> {
        let sort = self.source.child("sort")?;
        let area = self.data();
        let by_column = self.source.attr("table:orientation").as_deref() == Some("column");
        let keys = sort.all("sort-by").take(64).filter_map(|key| {
            let place = key.index("table:field-number")? as u32;
            let own = if by_column {
                let row = area.top.checked_add(place).filter(|r| *r <= area.bottom)?;
                Area::new((row, area.left), (row, area.right))
            } else {
                let col = area.left.checked_add(place).filter(|c| *c <= area.right)?;
                Area::new((area.top, col), (area.bottom, col))
            };
            Some(SortKey {
                area: own,
                is_descending: key.attr("table:order").as_deref() == Some("descending"),
                list: None,
                look: None,
            })
        });
        let sorting = Sorting {
            area: Some(area),
            by_column,
            minds_case: sort.flag("table:case-sensitive", false),
            keys: keys.collect(),
        };
        sorting.element()
    }
}

impl Reader<'_, '_> {
    /// Reads the ranges before the tables, which they are written behind.
    pub fn read_ranges(&mut self, content: &str) {
        let Some(list) = last_part(content, "table:database-ranges") else {
            return;
        };
        for e in list.all("database-range").take(MAX_RANGES) {
            let address = e.attr("table:target-range-address");
            let Some((sheet, area)) = address.and_then(|a| self.formulas.area(&a)) else {
                continue;
            };
            let name = e.attr("table:name");
            let name = name.filter(|n| !n.is_empty() && !n.starts_with("__Anonymous"));
            self.ranges.push(Range {
                name,
                sheet,
                area,
                has_buttons: e.flag("table:display-filter-buttons", false),
                has_header: e.flag("table:contains-header", true),
                source: e.clone(),
            });
            if e.elements()
                .any(|c| c.local().starts_with("database-source"))
            {
                self.book
                    .note("Data from databases stays as it is now, and cannot be fetched again.");
            }
        }
    }

    /// The rows of a sheet that have the names of columns.
    pub fn header_rows(&self, sheet: &str) -> impl Iterator<Item = u32> {
        let own = self
            .ranges
            .iter()
            .filter(move |r| r.sheet == sheet && r.has_buttons);
        own.map(|r| r.area.top)
    }

    /// The names of the columns, when the cells can be a table to Excel.
    fn list_columns(&self, range: &Range, table: &Table, others: &[Area]) -> Option<Vec<Column>> {
        let name = range.name.as_ref()?;
        if !is_name(name) || self.taken.contains(&name.to_lowercase()) || !range.has_header {
            return None;
        }
        let joined = table.settings.merges.iter().chain(others);
        if range.area.rows() < 2
            || joined
                .into_iter()
                .any(|a| a.intersect(range.area).is_some())
        {
            return None;
        }
        let mut names = std::collections::HashSet::new();
        (range.area.left..=range.area.right)
            .map(|col| {
                let head = table.heads.get(&(range.area.top, col))?;
                (!head.is_empty() && names.insert(head.to_lowercase())).then(|| Column {
                    name: head.clone(),
                    ..Column::default()
                })
            })
            .collect()
    }

    /// Adds the filter of a sheet and its tables. Other ranges only keep their name.
    pub fn add_lists(&mut self, table: &mut Table) {
        let ranges = std::mem::take(&mut self.ranges);
        let mut lists: Vec<List> = Vec::new();
        let mut areas: Vec<Area> = Vec::new();
        let mut has_filter = false;
        for range in ranges.iter().filter(|r| r.sheet == table.name) {
            let source = range.source.child("filter");
            let own = source.map(filters);
            if range.has_buttons && matches!(own, Some(None)) {
                self.book.note("Some filters are left out because Excel has no such ones. The rows they hide stay hidden.");
            }
            let columns = own.flatten().unwrap_or_default();
            let columns = columns
                .into_iter()
                .filter(|c| c.index < range.area.cols())
                .collect();
            let names = range
                .has_buttons
                .then(|| self.list_columns(range, table, &areas))
                .flatten();
            if let Some((names, name)) = names.zip(range.name.clone()) {
                self.taken.insert(name.to_lowercase());
                areas.push(range.area);
                lists.push(List {
                    name,
                    comment: None,
                    area: range.area,
                    has_header: true,
                    has_totals: false,
                    columns: names,
                    filter: Some(auto_filter(range.area, columns, None, &mut self.book.looks)),
                    sorting: range.sorting(),
                    style: None,
                    parts: [false; 4],
                    looks: Vec::new(),
                });
                continue;
            }
            let is_free = areas.iter().all(|a| a.intersect(range.area).is_none());
            if range.has_buttons && !has_filter && is_free {
                has_filter = true;
                areas.push(range.area);
                let filter =
                    auto_filter(range.area, columns, range.sorting(), &mut self.book.looks);
                table.sheet.add(filter);
                let place = fixed(&table.name, range.area);
                let name = Element::new("definedName")
                    .with("name", "_xlnm._FilterDatabase")
                    .with("localSheetId", table.place)
                    .with("hidden", "1");
                self.book.names.push(name.with_text(&place));
            }
            if let Some(name) = &range.name {
                self.add_name(name, None, &fixed(&table.name, range.area));
            }
        }
        self.ranges = ranges;
        self.book.add_tables(&mut table.sheet, lists);
    }

    /// Adds a name unless Excel would not take it. `place` is the number of its sheet.
    fn add_name(&mut self, name: &str, place: Option<usize>, formula: &str) {
        let key = match place {
            Some(place) => format!("{place}!{}", name.to_lowercase()),
            None => name.to_lowercase(),
        };
        if self.taken.len() >= MAX_NAMES || !self.taken.insert(key) {
            return;
        }
        if !is_name(name) {
            self.book.note(format!(
                "The name \"{name}\" is left out, because Excel does not allow it."
            ));
            return;
        }
        let mut e = Element::new("definedName").with("name", name);
        if let Some(place) = place {
            e.set_attr("localSheetId", &place.to_string());
        }
        self.book.names.push(e.with_text(formula));
    }

    /// Reads names for the whole workbook or for one sheet.
    pub fn read_names(&mut self, list: &Element, place: Option<usize>) {
        for e in list.elements().take(MAX_NAMES) {
            let Some(name) = e.attr("table:name") else {
                continue;
            };
            let base = e
                .attr("table:base-cell-address")
                .and_then(|a| self.formulas.area(&a));
            let (sheet, base) =
                base.map_or((None, Area::cell(0, 0)), |(sheet, a)| (Some(sheet), a));
            self.formulas.own_sheet = sheet
                .filter(|s| !s.is_empty())
                .or_else(|| self.names.get(place.unwrap_or(0)).cloned());
            let formula = match e.local() {
                "named-range" => e
                    .attr("table:cell-range-address")
                    .and_then(|r| self.formulas.ranges(&r)),
                "named-expression" => e.attr("table:expression").and_then(|x| {
                    let x = x.trim();
                    if x.contains(":=") || x.starts_with('=') {
                        self.formulas.formula(x)
                    } else {
                        let x = x.strip_prefix("of:").unwrap_or(x);
                        self.formulas.expression(x)
                    }
                }),
                _ => continue,
            };
            self.formulas.own_sheet = None;
            let Some(formula) = formula else {
                self.book.note(format!(
                    "The name \"{name}\" is left out, because it could not be read."
                ));
                continue;
            };
            // Names count from the first cell of a sheet.
            let formula = self.formulas.moved(&formula, (base.top, base.left), (0, 0));
            self.add_name(&name, place, &formula);
        }
    }
}

/// A range with its sheet that never moves.
fn fixed(sheet: &str, area: Area) -> String {
    let own = crate::sheets::formula::rewrite::quote_sheet(sheet);
    let cell = |row: u32, col: u32| {
        let name = cell_name(row, col);
        let at = name
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(name.len());
        format!("${}${}", &name[..at], &name[at..])
    };
    format!(
        "{own}!{}:{}",
        cell(area.top, area.left),
        cell(area.bottom, area.right)
    )
}
