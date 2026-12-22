//! Range.AdvancedFilter: filters a list by criteria that are written in cells.

use std::collections::HashSet;

use super::super::book::Written;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::Range;
use super::range::region;
use super::worksheet_function::BUDGET;
use crate::sheets::formula::rewrite::copy_shift;
use crate::sheets::formula::{Calculator, Criteria};
use crate::sheets::model::{self, Area, Cell, MAX_ROWS, Sheet, Workbook};

const COPY: i32 = 2;

/// What a cell of the criteria asks of a row.
enum Rule {
    Column(u32, Criteria),
    /// A formula that is true for the rows to show. It is written for the first of them.
    Formula {
        sheet: usize,
        at: (u32, u32),
        text: String,
    },
}

fn shown(book: &Workbook, sheet: &Sheet, row: u32, col: u32) -> String {
    let cell = sheet.cell(row, col);
    let text = cell.map(|c| book.shown(c).text).unwrap_or_default();
    text.trim().to_lowercase()
}

/// The condition of a cell. Text without a sign fits everything that begins with it.
fn criteria(cell: &Cell) -> Criteria {
    match &cell.value {
        model::Value::Text(text) if !text.starts_with(['=', '<', '>']) => {
            match Criteria::new(&cell.value) {
                plain if plain.is_text() => Criteria::new(&model::Value::text(format!("{text}*"))),
                plain => plain,
            }
        }
        value => Criteria::new(value),
    }
}

/// The rules of the criteria, one list for each row of them. One list has to fit completely.
fn rules(book: &Workbook, list: (usize, Area), from: (usize, Area)) -> Res<Vec<Vec<Rule>>> {
    let (cells, own) = (&book.sheets[list.0], list.1);
    let (criteria_cells, area) = (&book.sheets[from.0], from.1);
    if area.rows() < 2 {
        return Err(Fault::excel(
            "The criteria need a row with column names and a row below it.",
        ));
    }
    let mut columns = Vec::new();
    for col in area.left..=area.right {
        let name = shown(book, criteria_cells, area.top, col);
        let mut own = (own.left..=own.right).filter(|c| shown(book, cells, own.top, *c) == name);
        columns.push(own.next().filter(|_| !name.is_empty()));
    }
    let mut all = Vec::new();
    for row in area.top + 1..=area.bottom {
        let mut rules = Vec::new();
        for (col, column) in (area.left..=area.right).zip(&columns) {
            let Some(cell) = criteria_cells.cell(row, col).filter(|c| c.has_content()) else {
                continue;
            };
            rules.push(match (column, &cell.formula) {
                (Some(column), _) => Rule::Column(*column, criteria(cell)),
                (None, Some(formula)) => Rule::Formula {
                    sheet: from.0,
                    at: (row, col),
                    text: formula.to_string(),
                },
                (None, None) => {
                    let name = shown(book, criteria_cells, area.top, col);
                    return Err(Fault::excel(format!(
                        "The list has no column \"{name}\" for the criteria."
                    )));
                }
            });
        }
        all.push(rules);
    }
    Ok(all)
}

impl Machine<'_> {
    pub(super) fn advanced_filter(&mut self, range: &Range, args: &Args) -> Res {
        let [action, criteria, target, unique] =
            args.bind(["action", "criteriarange", "copytorange", "unique"])?;
        let is_copy = self.long(&action, 1)? == COPY;
        let is_unique = self.truth(&unique, false)?;
        let area = range.first()?;
        let sheet = self.excel.book.sheet(range.sheet)?;
        let area = if area.cells() == 1 {
            region(sheet, area)
        } else {
            let used = sheet.stored_area();
            used.and_then(|u| u.intersect(area)).unwrap_or(area)
        };
        self.excel.book.calculate();
        let list = (self.excel.book.index(range.sheet)?, area);
        let rules = if criteria.is_missing() {
            vec![Vec::new()]
        } else {
            let from = self.range_argument(&criteria)?;
            let index = self.excel.book.index(from.sheet)?;
            let own = from.first()?;
            let used = self.excel.book.sheet(from.sheet)?.stored_area();
            let own = used.and_then(|u| u.intersect(own)).unwrap_or(own);
            rules(&self.excel.book.model, list, (index, own))?
        };
        let count: usize = rules.iter().map(Vec::len).sum();
        self.charge_steps(area.rows() as usize * (count + 1))?;
        let mut rows = self.fitting(list, &rules);
        if !is_copy {
            if is_unique {
                let columns: Vec<u32> = (area.left..=area.right).collect();
                self.keep_unique(list.0, &columns, &mut rows);
            }
            return self.hide_others(range.sheet, area, &rows);
        }
        if target.is_missing() {
            return Err(Fault::excel(
                "Say where the rows should be copied to (CopyToRange).",
            ));
        }
        let target = self.range_argument(&target)?;
        self.copy_rows(range.sheet, area, rows, &target, is_unique)?;
        Ok(Value::Bool(true))
    }

    /// The rows of a list that fit one of the lists of rules.
    fn fitting(&self, list: (usize, Area), rules: &[Vec<Rule>]) -> Vec<u32> {
        let book = &self.excel.book.model;
        let (sheet, area) = (&book.sheets[list.0], list.1);
        let calculator = Calculator::new(book, BUDGET);
        let empty = model::Value::Empty;
        let fits = |rule: &Rule, row: u32| match rule {
            Rule::Column(col, criteria) => {
                criteria.matches(sheet.cell(row, *col).map_or(&empty, |c| &c.value))
            }
            Rule::Formula { sheet, at, text } => {
                let text = copy_shift(text, i64::from(row) - i64::from(area.top + 1), 0);
                match calculator.value((*sheet, at.0, at.1), &text) {
                    Some(model::Value::Bool(v)) => v,
                    Some(model::Value::Number(v)) => v != 0.0,
                    _ => false,
                }
            }
        };
        let rows = area.top + 1..=area.bottom;
        let is_wanted = |row: &u32| rules.iter().any(|all| all.iter().all(|r| fits(r, *row)));
        rows.filter(is_wanted).collect()
    }

    /// Leaves out rows that show the same as one before them.
    fn keep_unique(&self, sheet: usize, columns: &[u32], rows: &mut Vec<u32>) {
        let book = &self.excel.book.model;
        let sheet = &book.sheets[sheet];
        let mut seen = HashSet::new();
        rows.retain(|row| {
            let texts = columns.iter().map(|col| shown(book, sheet, *row, *col));
            seen.insert(texts.collect::<Vec<_>>())
        });
    }

    fn hide_others(&mut self, id: u32, area: Area, rows: &[u32]) -> Res {
        self.clear_filter(id)?;
        let shown: HashSet<u32> = rows.iter().copied().collect();
        let mut start = area.top + 1;
        while start <= area.bottom {
            let is_shown = shown.contains(&start);
            let mut end = start;
            while end < area.bottom && shown.contains(&(end + 1)) == is_shown {
                end += 1;
            }
            let book = &mut self.excel.book;
            let known = book.sheet(id)?;
            let is_so = |r: u32| known.rows.get(r).is_some_and(|r| r.hidden) != is_shown;
            if !(start..=end).all(is_so) {
                book.rows(id, start, end, None, Some(!is_shown))?;
            }
            start = end + 1;
        }
        if shown.len() as u32 + 1 < area.rows() {
            self.excel.note_filter(id, area);
        }
        Ok(Value::Bool(true))
    }

    /// Copies values and looks of rows below the names of the columns. The first row of the
    /// target can say which columns are wanted.
    fn copy_rows(
        &mut self,
        id: u32,
        area: Area,
        mut rows: Vec<u32>,
        target: &Range,
        is_unique: bool,
    ) -> Res<()> {
        let place = target.first()?;
        let index = self.excel.book.index(id)?;
        let book = &self.excel.book.model;
        let sheet = &book.sheets[index];
        let to = self.excel.book.sheet(target.sheet)?;
        let names: Vec<String> = (place.left..=place.right)
            .take(area.cols() as usize)
            .map(|col| shown(book, to, place.top, col))
            .collect();
        let columns: Vec<u32> = if names.iter().all(String::is_empty) {
            (area.left..=area.right).collect()
        } else {
            let find = |name: &String| {
                let mut all = area.left..=area.right;
                let found = all.find(|c| shown(book, sheet, area.top, *c) == *name);
                found.ok_or_else(|| {
                    Fault::excel(format!("The list has no column \"{name}\" to copy."))
                })
            };
            names.iter().map(find).collect::<Res<_>>()?
        };
        if is_unique {
            self.keep_unique(index, &columns, &mut rows);
        }
        let left = place.left;
        let right = left + columns.len() as u32 - 1;
        let last = place.top + rows.len() as u32;
        if right >= model::MAX_COLS || last >= MAX_ROWS {
            return Err(Fault::excel("The rows do not fit there."));
        }
        // They are read before anything is written, since the target can touch the list.
        let mut copied = Vec::new();
        for row in std::iter::once(area.top).chain(rows) {
            for col in &columns {
                let cell = self.excel.book.sheet(id)?.cell(row, *col).cloned();
                copied.push(cell.unwrap_or_default());
            }
        }
        self.charge_steps(copied.len())?;
        let used = self.excel.book.sheet(target.sheet)?.stored_area();
        if let Some(used) = used.filter(|u| u.bottom > place.top) {
            // What an earlier filter left there goes away.
            let below = Area::new((place.top + 1, left), (used.bottom, right));
            self.clear_contents(target.sheet, below)?;
        }
        for (at, cell) in copied.into_iter().enumerate() {
            let row = place.top + (at / columns.len()) as u32;
            let col = left + (at % columns.len()) as u32;
            let value = match &cell.value {
                model::Value::Empty => Written::Empty,
                model::Value::Number(v) => Written::Number(*v, None),
                model::Value::Bool(v) => Written::Bool(*v),
                model::Value::Text(text) => Written::Text(text.to_string()),
                model::Value::Error(error) => Written::Typed(error.as_str().to_owned()),
            };
            self.excel.book.write(target.sheet, row, col, value)?;
        }
        self.copy_formats(id, area.top, &columns, target.sheet, place, last)
    }

    /// Number formats follow from the first row of data, so that dates stay dates.
    fn copy_formats(
        &mut self,
        id: u32,
        header: u32,
        columns: &[u32],
        to: u32,
        place: Area,
        last: u32,
    ) -> Res<()> {
        if last == place.top {
            return Ok(());
        }
        for (at, col) in columns.iter().enumerate() {
            let book = &self.excel.book;
            let style = book.sheet(id)?.style_at(header + 1, *col);
            let format = book.model.style(style).number_format.to_string();
            let col = place.left + at as u32;
            let below = Area::new((place.top + 1, col), (last, col));
            if format != "General" {
                let look =
                    serde_json::Map::from_iter([("number_format".to_owned(), format.into())]);
                self.excel.book.look(to, below, look)?;
            }
        }
        Ok(())
    }
}
