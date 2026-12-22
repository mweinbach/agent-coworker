//! Sorting, filters, and rows that appear twice.

use std::collections::{BTreeMap, HashSet};

use serde_json::json;

use super::super::book::Written;
use super::super::convert::{to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::range::region;
use super::range_find::Pattern;
use super::{By, Range, Thing, color_text, from_model, no_member, object};
use crate::sheets::formula::rewrite::copy_shift;
use crate::sheets::input::{Input, parse_typed};
use crate::sheets::model::{self, Area, Cell, CellFill, col_name};
use crate::sheets::styles::to_hex;

/// How a sheet is sorted by its Sort object.
#[derive(Debug, Clone, Default)]
pub struct Sorting {
    keys: Vec<(Range, bool)>,
    area: Option<Range>,
    has_header: i32,
}

/// What a column of a filter shows.
#[derive(Debug, Clone)]
struct Filter {
    first: Value,
    second: Value,
    /// The number of the operator in Excel.
    operator: i32,
}

/// The filter of a sheet as the macro set it.
#[derive(Debug, Clone)]
pub struct Filtered {
    area: Range,
    columns: BTreeMap<u32, Filter>,
}

impl Filtered {
    pub fn is_active(&self) -> bool {
        !self.columns.is_empty()
    }
}

impl Machine<'_> {
    pub(super) fn range_sort(&mut self, range: &Range, args: &Args) -> Res {
        let names = [
            "key1",
            "order1",
            "key2",
            "type",
            "order2",
            "key3",
            "order3",
            "header",
            "ordercustom",
            "matchcase",
            "orientation",
            "sortmethod",
            "dataoption1",
            "dataoption2",
            "dataoption3",
        ];
        let values = args.bind(names)?;
        let [
            key1,
            order1,
            key2,
            _,
            order2,
            key3,
            order3,
            header,
            _,
            _,
            orientation,
            ..,
        ] = &values;
        if self.long(orientation, 1)? != 1 {
            return Err(Fault::excel("Only rows can be sorted here, not columns."));
        }
        let area = range.first()?;
        let sheet = self.excel.book.sheet(range.sheet)?;
        let area = if area.cells() == 1 {
            region(sheet, area)
        } else {
            area
        };
        let mut keys = Vec::new();
        for (key, order) in [(key1, order1), (key2, order2), (key3, order3)] {
            if key.is_missing() {
                continue;
            }
            let key = match key {
                Value::Object(_) => self.range_argument(key)?,
                key => {
                    let text = self.text(key)?;
                    let found = self.sheet_range(range.sheet, &text)?;
                    self.range_argument(&found)?
                }
            };
            keys.push((key.first()?.left, self.long(order, 1)? == 2));
        }
        let header = self.long(header, 2)?;
        self.sort_area(range.sheet, area, &keys, header)?;
        Ok(Value::Bool(true))
    }

    /// Sorts rows. `header` is 1 when the first row stays, 2 when not, and 0 to look at the cells.
    fn sort_area(&mut self, id: u32, area: Area, keys: &[(u32, bool)], header: i32) -> Res<()> {
        let sheet = self.excel.book.sheet(id)?;
        let area = match sheet.stored_area() {
            Some(used) if area.is_all_rows() || area.is_all_cols() => match area.intersect(used) {
                Some(area) => area,
                None => return Ok(()),
            },
            _ => area,
        };
        let has_header = match header {
            1 => true,
            0 => looks_like_header(sheet, area),
            _ => false,
        };
        let mut by = Vec::new();
        for (col, descending) in keys {
            if *col < area.left || *col > area.right {
                return Err(Fault::excel(
                    "The key of the sort is outside of the sorted cells.",
                ));
            }
            by.push(json!({"column": col_name(*col), "descending": descending}));
        }
        if by.is_empty() {
            by.push(json!({"column": col_name(area.left)}));
        }
        if area.rows() <= 1 + u32::from(has_header) {
            return Ok(());
        }
        self.charge_steps(area.cells() as usize)?;
        let range = self.excel.book.name(id, area)?;
        self.excel
            .book
            .apply(json!({"op": "sort", "range": range, "by": by, "header": has_header}))
    }

    pub(super) fn sort_get(
        &mut self,
        sheet: u32,
        table: Option<&str>,
        name: &str,
        args: &Args,
    ) -> Res {
        if let Some(table) = table {
            // A table is always sorted as a whole, below its header.
            let (_, table) = self.table(table)?;
            let area = Area {
                bottom: table.area.bottom - table.totals_rows,
                ..table.area
            };
            let range = self.excel.new_range(sheet, vec![area], By::Cells);
            let sorting = self.excel.sorting.entry(sheet).or_default();
            sorting.area = Some(range);
            sorting.has_header = 1;
        }
        match name {
            "sortfields" => object(Thing::SortFields(sheet)),
            "setrange" => {
                let [range] = args.bind(["rng"])?;
                let range = self.range_argument(&range)?;
                self.excel.sorting.entry(sheet).or_default().area = Some(range);
                Ok(Value::Empty)
            }
            "header" => Ok(Value::Long(
                self.excel.sorting.get(&sheet).map_or(0, |s| s.has_header),
            )),
            "apply" => {
                let sorting = self.excel.sorting.get(&sheet).cloned().unwrap_or_default();
                let area = sorting
                    .area
                    .ok_or_else(|| Fault::excel("Set the cells to sort first (Sort.SetRange)."))?;
                let keys = sorting
                    .keys
                    .iter()
                    .map(|(key, order)| Ok((key.first()?.left, *order)));
                let keys = keys.collect::<Res<Vec<_>>>()?;
                self.sort_area(area.sheet, area.first()?, &keys, sorting.has_header)?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn sort_put(&mut self, sheet: u32, name: &str, value: Value) -> Res<()> {
        match name {
            "header" => {
                let header = self.long(&value, 0)?;
                self.excel.sorting.entry(sheet).or_default().has_header = header;
                Ok(())
            }
            "orientation" if self.long(&value, 1)? != 1 => {
                Err(Fault::excel("Only rows can be sorted here, not columns."))
            }
            "matchcase" | "orientation" | "sortmethod" => Ok(()),
            _ => no_member(),
        }
    }

    pub(super) fn sort_fields_get(&mut self, sheet: u32, name: &str, args: &Args) -> Res {
        let sorting = self.excel.sorting.entry(sheet).or_default();
        match name {
            "count" => Ok(sorting.keys.len().into()),
            "clear" => {
                sorting.keys.clear();
                Ok(Value::Empty)
            }
            "add" | "add2" => {
                let [key, on, order, _, _, _] = args.bind([
                    "key",
                    "sorton",
                    "order",
                    "customorder",
                    "dataoption",
                    "subfield",
                ])?;
                if self.long(&on, 0)? != 0 {
                    return Err(Fault::excel(
                        "Cells can only be sorted by their values here.",
                    ));
                }
                let key = self.range_argument(&key)?;
                let descending = self.long(&order, 1)? == 2;
                let sorting = self.excel.sorting.entry(sheet).or_default();
                if sorting.keys.len() >= 64 {
                    return Err(Fault::excel("A sort can have at most 64 keys."));
                }
                sorting.keys.push((key, descending));
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn filter_get(&mut self, sheet: u32, name: &str) -> Res {
        match name {
            "range" => {
                let area = self
                    .excel
                    .book
                    .sheet(sheet)?
                    .auto_filter
                    .ok_or_else(|| Fault::new(91))?;
                Ok(self.excel.cells(sheet, area))
            }
            "filtermode" => Ok(self
                .excel
                .filters
                .get(&sheet)
                .is_some_and(Filtered::is_active)
                .into()),
            "showalldata" => {
                self.clear_filter(sheet)?;
                Ok(Value::Empty)
            }
            "applyfilter" => {
                self.apply_filter(sheet)?;
                Ok(Value::Empty)
            }
            "sort" => object(Thing::Sort(sheet, None)),
            _ => no_member(),
        }
    }

    pub(super) fn range_filter(&mut self, range: &Range, args: &Args) -> Res {
        let [field, first, operator, second, _, _] = args.bind([
            "field",
            "criteria1",
            "operator",
            "criteria2",
            "visibledropdown",
            "subfield",
        ])?;
        let id = range.sheet;
        let own = range.first()?;
        let sheet = self.excel.book.sheet(id)?;
        let name = sheet.name.clone();
        let table = sheet
            .tables
            .iter()
            .find(|t| t.area.intersect(own).is_some());
        let table_area = table.map(|t| Area {
            bottom: t.area.bottom - t.totals_rows,
            ..t.area
        });
        let existing = sheet.auto_filter.filter(|a| a.intersect(own).is_some());
        if field.is_missing() {
            if table_area.is_some() || existing.is_some() {
                self.clear_filter(id)?;
                if existing.is_some() {
                    self.excel
                        .book
                        .apply(json!({"op": "auto_filter", "sheet": name, "remove": true}))?;
                }
                return Ok(Value::Bool(true));
            }
        }
        let area = match (table_area, existing) {
            (Some(area), _) | (None, Some(area)) => area,
            _ if own.cells() == 1 => region(sheet, own),
            _ => match sheet.stored_area() {
                Some(used) => own.intersect(used).unwrap_or(own),
                None => own,
            },
        };
        let is_known = self
            .excel
            .filters
            .get(&id)
            .is_some_and(|f| f.area.first().is_ok_and(|a| a == area));
        if !is_known {
            self.clear_filter(id)?;
            if table_area.is_none() {
                // It also takes the choices away that the file had before.
                let range = self.excel.book.name(id, area)?;
                self.excel
                    .book
                    .apply(json!({"op": "auto_filter", "range": range}))?;
            }
            let area = self.excel.new_range(id, vec![area], By::Cells);
            self.excel.filters.insert(
                id,
                Filtered {
                    area,
                    columns: BTreeMap::new(),
                },
            );
        }
        if field.is_missing() {
            return Ok(Value::Bool(true));
        }
        let field = self.long(&field, 1)?;
        if field < 1 || field as u32 > area.cols() {
            return Err(Fault::excel(format!("The filter has no column {field}.")));
        }
        let filter = Filter {
            first: self.plain(first)?,
            second: self.plain(second)?,
            operator: self.long(&operator, 1)?,
        };
        if let Some(known) = self.excel.filters.get_mut(&id) {
            if filter.first.is_missing() && filter.operator == 1 {
                known.columns.remove(&(field as u32 - 1));
            } else {
                known.columns.insert(field as u32 - 1, filter);
            }
        }
        self.apply_filter(id)?;
        Ok(Value::Bool(true))
    }

    pub(super) fn clear_filter(&mut self, id: u32) -> Res<()> {
        if let Some(filter) = self.excel.filters.get_mut(&id) {
            filter.columns.clear();
            return self.apply_filter(id);
        }
        // Rows that a filter of the file hides are shown again.
        let Some(area) = self.excel.book.sheet(id)?.auto_filter else {
            return Ok(());
        };
        self.show_rows(id, area, |_| true)
    }

    /// Shows the rows that fit and hides the others.
    fn apply_filter(&mut self, id: u32) -> Res<()> {
        let Some(filter) = self.excel.filters.get(&id).cloned() else {
            return Ok(());
        };
        self.excel.book.calculate();
        let area = filter.area.first()?;
        let mut hidden = HashSet::new();
        for (column, rule) in &filter.columns {
            let test = self.filter_test(id, area, area.left + column, rule)?;
            self.charge_steps(area.rows() as usize)?;
            for row in area.top + 1..=area.bottom {
                let book = &self.excel.book;
                let cell = book.sheet(id)?.cell(row, area.left + column);
                if !test.accepts(&book.model, cell) {
                    hidden.insert(row);
                }
            }
        }
        if filter.is_active() {
            self.excel.note(
                "Rows were hidden by a filter. Its choices are not marked in the filter list.",
            );
        }
        self.show_rows(id, area, |row| !hidden.contains(&row))
    }

    fn show_rows(&mut self, id: u32, area: Area, is_shown: impl Fn(u32) -> bool) -> Res<()> {
        let mut start = area.top + 1;
        while start <= area.bottom {
            let shown = is_shown(start);
            let mut end = start;
            while end < area.bottom && is_shown(end + 1) == shown {
                end += 1;
            }
            let sheet = self.excel.book.sheet(id)?;
            let is_so =
                (start..=end).all(|r| sheet.rows.get(&r).is_some_and(|r| r.hidden) != shown);
            if !is_so {
                self.excel.book.rows(id, start, end, None, Some(!shown))?;
            }
            start = end + 1;
        }
        Ok(())
    }

    fn filter_test(&mut self, id: u32, area: Area, col: u32, rule: &Filter) -> Res<Test> {
        Ok(match rule.operator {
            1 | 2 | 0 => {
                let first = Criterion::new(&*to_text(&rule.first)?)?;
                if rule.second.is_missing() {
                    return Ok(Test::One(first));
                }
                Test::Two(
                    first,
                    Criterion::new(&*to_text(&rule.second)?)?,
                    rule.operator == 2,
                )
            }
            3..=6 => {
                let count = if rule.first.is_missing() {
                    10
                } else {
                    to_long(&rule.first)?.clamp(1, 1_000_000) as usize
                };
                let sheet = self.excel.book.sheet(id)?;
                let numbers = (area.top + 1..=area.bottom)
                    .filter_map(|r| sheet.cell(r, col)?.value.as_number());
                let mut numbers: Vec<f64> = numbers.collect();
                numbers.sort_by(f64::total_cmp);
                let is_top = matches!(rule.operator, 3 | 5);
                if is_top {
                    numbers.reverse();
                }
                let count = if rule.operator >= 5 {
                    (numbers.len() * count / 100).max(1)
                } else {
                    count
                };
                let Some(edge) = numbers.get(count.min(numbers.len()).wrapping_sub(1)) else {
                    return Ok(Test::Values(HashSet::new()));
                };
                Test::Edge(*edge, is_top)
            }
            7 => {
                let mut values = HashSet::new();
                match &rule.first {
                    Value::Array(list) => {
                        for value in list.values() {
                            values.insert(to_text(value)?.trim_start_matches('=').to_lowercase());
                        }
                    }
                    value => {
                        values.insert(to_text(value)?.trim_start_matches('=').to_lowercase());
                    }
                }
                Test::Values(values)
            }
            8 => Test::Fill(color_text(&rule.first)?),
            9 => Test::Color(color_text(&rule.first)?),
            _ => return Err(Fault::excel("This kind of filter cannot be used here.")),
        })
    }

    pub(super) fn remove_duplicates(&mut self, range: &Range, args: &Args) -> Res {
        let [columns, header] = args.bind(["columns", "header"])?;
        let id = range.sheet;
        let area = range.first()?;
        let sheet = self.excel.book.sheet(id)?;
        let area = if area.cells() == 1 {
            region(sheet, area)
        } else {
            area
        };
        let Some(area) = sheet.stored_area().and_then(|used| area.intersect(used)) else {
            return Ok(Value::Empty);
        };
        let has_header = match self.long(&header, 2)? {
            1 => true,
            0 => looks_like_header(self.excel.book.sheet(id)?, area),
            _ => false,
        };
        let columns = self.plain(columns)?;
        let mut keys = Vec::new();
        match &columns {
            Value::Missing => keys.extend(area.left..=area.right),
            Value::Array(list) => {
                for column in list.values() {
                    keys.push(area.left + (to_long(column)? - 1).max(0) as u32);
                }
            }
            column => keys.push(area.left + (to_long(column)? - 1).max(0) as u32),
        }
        if keys.iter().any(|k| *k > area.right) {
            return Err(Fault::excel("The range has fewer columns than that."));
        }
        self.excel.book.calculate();
        self.charge_steps(area.cells() as usize)?;
        let top = area.top + u32::from(has_header);
        let mut seen = HashSet::new();
        let mut kept = Vec::new();
        for row in top..=area.bottom {
            let book = &self.excel.book;
            let sheet = book.sheet(id)?;
            let key: Vec<String> = keys
                .iter()
                .map(|col| {
                    sheet
                        .cell(row, *col)
                        .map(|c| book.model.shown(c).text.to_lowercase())
                        .unwrap_or_default()
                })
                .collect();
            if seen.insert(key) {
                kept.push(row);
            }
        }
        if kept.len() == (area.bottom + 1 - top) as usize {
            return Ok(Value::Empty);
        }
        for row in top..=area.bottom {
            let source = kept.get((row - top) as usize).copied();
            if source == Some(row) {
                continue;
            }
            for col in area.left..=area.right {
                let cell =
                    source.and_then(|r| self.excel.book.sheet(id).ok()?.cell(r, col).cloned());
                let new = match cell {
                    None => Written::Empty,
                    Some(cell) => match (&cell.formula, from_model(&cell.value)) {
                        (Some(f), _) => {
                            let up = i64::from(row) - i64::from(source.unwrap_or(row));
                            Written::Typed(format!("={}", copy_shift(f, up, 0)))
                        }
                        (None, Value::Text(text)) => Written::Text(text.to_string()),
                        (None, value) => self.written(&value)?,
                    },
                };
                self.excel.book.write(id, row, col, new)?;
            }
        }
        Ok(Value::Empty)
    }
}

/// Whether the first row names the columns: it holds only text, and the next row does not.
fn looks_like_header(sheet: &model::Sheet, area: Area) -> bool {
    if area.rows() < 2 {
        return false;
    }
    let is_text = |row: u32, col: u32| {
        matches!(
            sheet.cell(row, col).map(|c| &c.value),
            Some(model::Value::Text(_))
        )
    };
    let mut cols = area.left..=area.right;
    cols.clone().all(|c| is_text(area.top, c)) && !cols.all(|c| is_text(area.top + 1, c))
}

/// Which cells a filter shows.
enum Test {
    One(Criterion),
    /// Two rules, of which one is enough when the last part is true.
    Two(Criterion, Criterion, bool),
    Values(HashSet<String>),
    /// Numbers from here on, upwards or downwards.
    Edge(f64, bool),
    Fill(String),
    Color(String),
}

impl Test {
    fn accepts(&self, book: &model::Workbook, cell: Option<&Cell>) -> bool {
        let shown = || cell.map(|c| book.shown(c).text).unwrap_or_default();
        let style = || cell.map(|c| book.style(c.style));
        match self {
            Self::One(rule) => rule.accepts(cell, &shown()),
            Self::Two(a, b, is_either) => {
                let shown = shown();
                let (a, b) = (a.accepts(cell, &shown), b.accepts(cell, &shown));
                if *is_either { a || b } else { a && b }
            }
            Self::Values(values) => values.contains(&shown().to_lowercase()),
            Self::Edge(edge, is_top) => {
                let number = cell.and_then(|c| c.value.as_number());
                number.is_some_and(|n| if *is_top { n >= *edge } else { n <= *edge })
            }
            Self::Fill(color) => {
                let fill = style()
                    .and_then(|s| s.fill.as_ref())
                    .and_then(CellFill::color);
                fill.is_some_and(|c| to_hex(c) == *color)
            }
            Self::Color(color) => {
                style().is_some_and(|s| to_hex(s.font.color.unwrap_or_default()) == *color)
            }
        }
    }
}

/// A rule such as `>=10`, `<>`, or `North*`.
struct Criterion {
    operator: &'static str,
    text: Pattern,
    is_empty: bool,
    number: Option<f64>,
}

impl Criterion {
    fn new(text: &str) -> Res<Self> {
        let operator = ["<>", ">=", "<=", ">", "<", "="]
            .into_iter()
            .find(|o| text.starts_with(o));
        let rest = operator.map_or(text, |o| &text[o.len()..]);
        let number = match parse_typed(rest, "General", false) {
            Input::Value(model::Value::Number(number), _) => Some(number),
            _ => None,
        };
        Ok(Self {
            operator: operator.unwrap_or("="),
            text: Pattern::new(rest, true)?,
            is_empty: rest.is_empty(),
            number,
        })
    }

    fn accepts(&self, cell: Option<&Cell>, shown: &str) -> bool {
        let number = cell.and_then(|c| match c.value {
            model::Value::Number(v) => Some(v),
            _ => None,
        });
        let is_equal = if self.is_empty {
            shown.is_empty()
        } else {
            self.number.is_some_and(|n| number == Some(n)) || self.text.is_whole(shown)
        };
        match self.operator {
            "=" => is_equal,
            "<>" => !is_equal,
            operator => {
                let order = match (self.number, number) {
                    (Some(limit), Some(number)) => number.partial_cmp(&limit),
                    // Text is compared with text only.
                    (None, None) if !shown.is_empty() => {
                        Some(shown.to_lowercase().cmp(&self.text.text().to_lowercase()))
                    }
                    _ => None,
                };
                order.is_some_and(|o| match operator {
                    ">" => o.is_gt(),
                    ">=" => o.is_ge(),
                    "<" => o.is_lt(),
                    _ => o.is_le(),
                })
            }
        }
    }
}
