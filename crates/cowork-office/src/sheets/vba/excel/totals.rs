//! Range.Subtotal, Range.RemoveSubtotal, and Range.Consolidate.

use serde_json::json;

use super::super::book::Written;
use super::super::convert::to_long;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::range::region;
use super::{By, Range};
use crate::sheets::formula::cells_used;
use crate::sheets::formula::rewrite::{Shift, quote_sheet};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, col_name};
use crate::sheets::vba::r1c1;

/// The number in Excel, the number for SUBTOTAL, the function, and the word in the labels.
const FUNCTIONS: [(i32, u32, &str, &str); 11] = [
    (-4157, 9, "SUM", "Total"),
    (-4112, 3, "COUNTA", "Count"),
    (-4106, 1, "AVERAGE", "Average"),
    (-4136, 4, "MAX", "Max"),
    (-4139, 5, "MIN", "Min"),
    (-4149, 6, "PRODUCT", "Product"),
    (-4113, 2, "COUNT", "Count Nums"),
    (-4155, 7, "STDEV.S", "StdDev"),
    (-4156, 8, "STDEV.P", "StdDevp"),
    (-4164, 10, "VAR.S", "Var"),
    (-4165, 11, "VAR.P", "Varp"),
];
/// Groups of one call, each of which adds a row.
const MAX_GROUPS: usize = 10_000;
const MAX_SOURCES: usize = 255;

fn function(number: i32) -> Res<&'static (i32, u32, &'static str, &'static str)> {
    let found = FUNCTIONS.iter().find(|f| f.0 == number);
    found.ok_or_else(|| Fault::excel("There is no such function for totals."))
}

/// Rows of a list that are totals, and the rows that belong to each.
struct Group {
    label: String,
    first: u32,
    last: u32,
}

impl Machine<'_> {
    pub(super) fn subtotal(&mut self, range: &Range, args: &Args) -> Res {
        let [by, kind, columns, replace, breaks, below] = args.bind([
            "groupby",
            "function",
            "totallist",
            "replace",
            "pagebreaks",
            "summarybelowdata",
        ])?;
        let id = range.sheet;
        let own = range.first()?;
        let sheet = self.excel.book.sheet(id)?;
        let mut area = if own.cells() == 1 {
            region(sheet, own)
        } else {
            let used = sheet.stored_area();
            used.and_then(|u| u.intersect(own)).unwrap_or(own)
        };
        let kind = function(self.long(&kind, -4157)?)?;
        let is_below = self.long(&below, 1)? != 0;
        let column = |number: i32| {
            let at = u32::try_from(number - 1)
                .ok()
                .filter(|at| *at < area.cols());
            at.map(|at| area.left + at)
                .ok_or_else(|| Fault::excel(format!("The list has no column {number}.")))
        };
        let by = column(self.long(&by, 1)?)?;
        let columns = match self.plain(columns)? {
            Value::Array(list) => {
                let all = list.values().iter().map(|v| column(to_long(v)?));
                all.collect::<Res<Vec<_>>>()?
            }
            one => vec![column(to_long(&one)?)?],
        };
        if self.truth(&replace, true)? {
            area.bottom -= self.remove_totals(id, area)?;
        }
        self.excel.book.calculate();
        let groups = self.groups(id, area, by)?;
        if groups.is_empty() {
            return Err(Fault::excel("The list has no rows below its names."));
        }
        self.charge_steps(area.cells() as usize)?;
        let mut starts = Vec::new();
        // From the end, so that the rows before keep their place.
        let last = area.bottom;
        let grand = if is_below { last + 1 } else { area.top + 1 };
        if is_below {
            self.add_total(id, grand, by, &format!("Grand {}", kind.3))?;
            self.write_totals(id, grand, &columns, kind.1, (area.top + 1, last))?;
        }
        let count = groups.len();
        for (before, group) in groups.iter().enumerate().rev() {
            let label = format!("{} {}", group.label, kind.3);
            let row = if is_below {
                group.last + 1
            } else {
                group.first
            };
            self.add_total(id, row, by, label.trim())?;
            let shift = u32::from(!is_below);
            let rows = (group.first + shift, group.last + shift);
            self.write_totals(id, row, &columns, kind.1, rows)?;
            let lines = Area::new((rows.0, 0), (rows.1, MAX_COLS - 1));
            let rows = self.excel.new_range(id, vec![lines], By::Rows);
            self.outline_do(&rows, "group", &Args::default())?;
            // The totals of the groups before this one push it down.
            let row = row + before as u32;
            let starts_page = if is_below {
                before + 1 < count
            } else {
                before > 0
            };
            if starts_page {
                starts.push(row + 1);
            }
        }
        let added = groups.len() as u32;
        if !is_below {
            self.add_total(id, grand, by, &format!("Grand {}", kind.3))?;
            let rows = (grand + 1, last + added + 1);
            self.write_totals(id, grand, &columns, kind.1, rows)?;
        }
        // The groups with their totals are one more group, which the grand total closes.
        let first = area.top + 1 + u32::from(!is_below);
        let lines = Area::new(
            (first, 0),
            (first + (last - area.top) + added - 1, MAX_COLS - 1),
        );
        self.outline_put(id, "summaryrow", &Value::Long(is_below.into()))?;
        let rows = self.excel.new_range(id, vec![lines], By::Rows);
        self.outline_do(&rows, "group", &Args::default())?;
        if self.truth(&breaks, false)? {
            self.break_pages(id, &starts)?;
        }
        Ok(Value::Bool(true))
    }

    /// Starts a page at each of these rows, besides those that already start one.
    fn break_pages(&mut self, id: u32, starts: &[u32]) -> Res<()> {
        let sheet = self.excel.book.sheet(id)?;
        let mut rows: Vec<u32> = sheet
            .page
            .row_breaks
            .iter()
            .chain(starts)
            .map(|r| r + 1)
            .collect();
        rows.sort_unstable();
        rows.dedup();
        let op = json!({"op": "page_setup", "sheet": sheet.name, "row_breaks": rows});
        self.excel.book.apply(op)
    }

    /// Rows next to each other with the same text in a column.
    fn groups(&mut self, id: u32, area: Area, by: u32) -> Res<Vec<Group>> {
        let book = &self.excel.book;
        let sheet = book.sheet(id)?;
        let mut groups: Vec<Group> = Vec::new();
        for row in area.top + 1..=area.bottom {
            let count = groups.len();
            let cell = sheet.cell(row, by);
            let label = cell.map(|c| book.model.shown(c).text).unwrap_or_default();
            match groups.last_mut() {
                Some(group) if group.label.eq_ignore_ascii_case(&label) => group.last = row,
                _ if count >= MAX_GROUPS => {
                    return Err(Fault::excel("The list has too many groups. Sort it first."));
                }
                _ => groups.push(Group {
                    label,
                    first: row,
                    last: row,
                }),
            }
        }
        Ok(groups)
    }

    /// Adds a row with a bold label.
    fn add_total(&mut self, id: u32, row: u32, by: u32, label: &str) -> Res<()> {
        self.tick()?;
        if row >= MAX_ROWS {
            return Err(Fault::excel("The totals do not fit on the sheet."));
        }
        let shift = Shift {
            columns: false,
            at: row,
            count: 1,
            delete: false,
        };
        self.excel.book.shift(id, shift)?;
        let text = Written::Text(label.to_owned());
        self.excel.book.write(id, row, by, text)?;
        let bold = serde_json::Map::from_iter([("bold".to_owned(), true.into())]);
        self.excel.book.look(id, Area::cell(row, by), bold)
    }

    fn write_totals(
        &mut self,
        id: u32,
        row: u32,
        columns: &[u32],
        function: u32,
        (first, last): (u32, u32),
    ) -> Res<()> {
        for col in columns {
            let name = col_name(*col);
            let formula = format!(
                "=SUBTOTAL({function},{name}{}:{name}{})",
                first + 1,
                last + 1
            );
            self.excel
                .book
                .write(id, row, *col, Written::Typed(formula))?;
        }
        Ok(())
    }

    pub(super) fn remove_subtotal(&mut self, range: &Range) -> Res {
        let area = range.first()?;
        let sheet = self.excel.book.sheet(range.sheet)?;
        let area = if area.cells() == 1 {
            region(sheet, area)
        } else {
            area
        };
        self.remove_totals(range.sheet, area)?;
        Ok(Value::Bool(true))
    }

    /// Deletes the rows with SUBTOTAL formulas about cells of the list, and gives their number.
    fn remove_totals(&mut self, id: u32, area: Area) -> Res<u32> {
        let index = self.excel.book.index(id)?;
        let model = &self.excel.book.model;
        let sheet = &model.sheets[index];
        let mut rows = Vec::new();
        for (row, data) in sheet.rows.range(area.top..=area.bottom) {
            let is_total = data
                .cells_in(area.left, area.right)
                .iter()
                .any(|(col, cell)| {
                    let formula = cell.formula.as_deref();
                    formula.is_some_and(|f| {
                        let is_subtotal = f
                            .get(..9)
                            .is_some_and(|f| f.eq_ignore_ascii_case("SUBTOTAL("));
                        is_subtotal
                            && cells_used(model, (index, row, *col), f)
                                .iter()
                                .all(|(s, a)| *s == index && (a.left, a.right) == (*col, *col))
                    })
                });
            if is_total {
                rows.push(row);
            }
        }
        if rows.is_empty() {
            return Ok(0);
        }
        self.charge_steps(rows.len() * 8)?;
        let lines = Area::new((area.top, 0), (area.bottom, MAX_COLS - 1));
        let lines = self.excel.new_range(id, vec![lines], By::Rows);
        self.outline_do(&lines, "clearoutline", &Args::default())?;
        for row in rows.iter().rev() {
            self.tick()?;
            let shift = Shift {
                columns: false,
                at: *row,
                count: 1,
                delete: true,
            };
            self.excel.book.shift(id, shift)?;
        }
        Ok(rows.len() as u32)
    }

    pub(super) fn consolidate(&mut self, range: &Range, args: &Args) -> Res {
        let [sources, kind, top_row, left_column, links] =
            args.bind(["sources", "function", "toprow", "leftcolumn", "createlinks"])?;
        if self.truth(&links, false)? {
            return Err(Fault::excel(
                "Links to the consolidated cells cannot be made here. Leave CreateLinks out.",
            ));
        }
        let kind = function(self.long(&kind, -4157)?)?;
        let by_row = self.truth(&left_column, false)?;
        let by_column = self.truth(&top_row, false)?;
        let texts = match self.plain(sources)? {
            Value::Array(list) => list.values().to_vec(),
            Value::Missing => {
                return Err(Fault::excel("Say which cells to consolidate (Sources)."));
            }
            one => vec![one],
        };
        if texts.len() > MAX_SOURCES {
            return Err(Fault::excel("At most 255 ranges can be consolidated."));
        }
        let mut areas = Vec::new();
        for text in texts {
            let text = self.text(&text)?;
            // The recorder writes them in the R1C1 style.
            let found = match self.sheet_range(range.sheet, &r1c1::to_a1(&text, 0, 0)) {
                Ok(found) => found,
                Err(_) => self.sheet_range(range.sheet, &text)?,
            };
            let found = self.range_argument(&found)?;
            areas.push((found.sheet, found.first()?));
        }
        self.excel.book.calculate();
        let start = range.first()?;
        // The labels of the result in the order in which they are found, or numbers for places.
        let (mut rows, mut columns): (Vec<String>, Vec<String>) = Default::default();
        let mut parts: std::collections::BTreeMap<(usize, usize), Vec<String>> = Default::default();
        for (id, area) in &areas {
            let book = &self.excel.book;
            let sheet = book.sheet(*id)?;
            let area = sheet.stored_area().and_then(|u| u.intersect(*area));
            let Some(area) = area else { continue };
            let label = |row: u32, col: u32| {
                let cell = sheet.cell(row, col);
                cell.map(|c| book.model.shown(c).text).unwrap_or_default()
            };
            let place = |list: &mut Vec<String>, label: String| {
                let found = list.iter().position(|l| l.eq_ignore_ascii_case(&label));
                found.unwrap_or_else(|| {
                    list.push(label);
                    list.len() - 1
                })
            };
            for row in area.top + u32::from(by_column)..=area.bottom {
                let at = if by_row {
                    place(&mut rows, label(row, area.left))
                } else {
                    (row - area.top) as usize - usize::from(by_column)
                };
                for col in area.left + u32::from(by_row)..=area.right {
                    let to = if by_column {
                        place(&mut columns, label(area.top, col))
                    } else {
                        (col - area.left) as usize - usize::from(by_row)
                    };
                    if sheet.cell(row, col).is_some_and(|c| !c.value.is_empty()) {
                        let cell = Area::cell(row, col);
                        let name = format!("{}!{cell}", quote_sheet(&sheet.name));
                        parts.entry((at, to)).or_default().push(name);
                    }
                }
            }
            if parts.len() > 1_000_000 || rows.len() > 100_000 || columns.len() > 10_000 {
                return Err(Fault::excel("There are too many cells to consolidate."));
            }
        }
        self.charge_steps(parts.len() * (areas.len() + 1))?;
        let (top, left) = (
            start.top + u32::from(by_column),
            start.left + u32::from(by_row),
        );
        let last = parts
            .keys()
            .fold((0, 0), |m, k| (m.0.max(k.0), m.1.max(k.1)));
        if top as usize + last.0 >= MAX_ROWS as usize || left as usize + last.1 >= MAX_COLS as usize
        {
            return Err(Fault::excel("The result does not fit there."));
        }
        // The results are read before the first is written, since the target may touch the sources.
        let mut results = Vec::new();
        for ((row, col), names) in parts {
            let value = self.excel_evaluate(&format!("{}({})", kind.2, names.join(",")))?;
            results.push((top + row as u32, left + col as u32, value));
        }
        let labels = rows.into_iter().enumerate().filter(|_| by_row);
        for (at, text) in labels {
            let text = Written::Text(text);
            self.excel
                .book
                .write(range.sheet, top + at as u32, start.left, text)?;
        }
        for (at, text) in columns.into_iter().enumerate().filter(|_| by_column) {
            let text = Written::Text(text);
            self.excel
                .book
                .write(range.sheet, start.top, left + at as u32, text)?;
        }
        for (row, col, value) in results {
            // Text alone gives nothing to add up.
            if !matches!(value, Value::Error(_)) {
                let value = self.written(&value)?;
                self.excel.book.write(range.sheet, row, col, value)?;
            }
        }
        Ok(Value::Bool(true))
    }
}
