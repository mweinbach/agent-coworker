//! The rows of list boxes and combo boxes.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use super::super::convert::to_text;
use super::super::designer::{ControlKind, List, MatchEntry, MultiSelect};
use super::super::fault::{Fault, Res};
use super::super::value::{Array, Dimension, Value, check_memory};
use super::Part;

/// A list that a macro fills row by row has this many columns to put something in, as in Excel.
const ADDED_COLUMNS: usize = 10;
const MAX_ROWS: usize = 1_000_000;

#[derive(Debug, Clone, Default)]
pub struct Rows {
    pub cells: Vec<Vec<Value>>,
    pub heads: Vec<String>,
    /// Whether they come from cells of the workbook. A macro cannot change them then.
    pub is_linked: bool,
    /// The texts for the app, which are made once.
    shown: RefCell<Option<Arc<Vec<Vec<String>>>>>,
}

fn text_of(value: &Value) -> String {
    to_text(value).map(|t| t.to_string()).unwrap_or_default()
}

impl Rows {
    pub fn shown(&self) -> Arc<Vec<Vec<String>>> {
        let mut shown = self.shown.borrow_mut();
        let rows = shown.get_or_insert_with(|| {
            let row = |row: &Vec<Value>| row.iter().map(text_of).collect();
            Arc::new(self.cells.iter().map(row).collect())
        });
        rows.clone()
    }

    fn changed(&mut self) {
        self.shown.take();
    }

    fn check(&self) -> Res<()> {
        if self.is_linked {
            return Err(Fault::with(
                70,
                "Permission denied. The rows of this list come from cells (RowSource).",
            ));
        }
        Ok(())
    }

    pub fn insert(&mut self, at: Option<usize>, value: Value) -> Res<()> {
        self.check()?;
        let at = at.unwrap_or(self.cells.len());
        if at > self.cells.len() || self.cells.len() >= MAX_ROWS {
            return Err(Fault::new(5));
        }
        check_memory(size_of::<Value>() * 2)?;
        self.cells.insert(at, vec![value]);
        self.changed();
        Ok(())
    }

    pub fn remove(&mut self, at: usize) -> Res<()> {
        self.check()?;
        if at >= self.cells.len() {
            return Err(Fault::new(5));
        }
        self.cells.remove(at);
        self.changed();
        Ok(())
    }

    pub fn clear(&mut self) -> Res<()> {
        self.check()?;
        self.cells.clear();
        self.changed();
        Ok(())
    }

    pub fn get(&self, row: i32, column: i32) -> Res {
        let row = usize::try_from(row).ok().and_then(|r| self.cells.get(r));
        let row = row.ok_or_else(|| Fault::with(381, "The list has no such row."))?;
        let column = usize::try_from(column).map_err(|_| Fault::new(381))?;
        match row.get(column) {
            Some(value) => Ok(value.clone()),
            None if column < ADDED_COLUMNS => Ok(Value::Null),
            None => Err(Fault::with(381, "The list has no such column.")),
        }
    }

    pub fn put(&mut self, row: i32, column: i32, value: Value) -> Res<()> {
        self.check()?;
        let width = self.width().max(ADDED_COLUMNS);
        let cells = usize::try_from(row)
            .ok()
            .and_then(|r| self.cells.get_mut(r));
        let cells = cells.ok_or_else(|| Fault::with(381, "The list has no such row."))?;
        let column = usize::try_from(column).ok().filter(|c| *c < width);
        let column = column.ok_or_else(|| Fault::with(381, "The list has no such column."))?;
        if cells.len() <= column {
            check_memory(size_of::<Value>() * column)?;
            cells.resize(column + 1, Value::Null);
        }
        cells[column] = value;
        self.changed();
        Ok(())
    }

    fn width(&self) -> usize {
        self.cells.iter().map(Vec::len).max().unwrap_or(0)
    }

    /// All rows as an array: rows first, or columns first.
    pub fn all(&self, is_turned: bool) -> Res {
        let (rows, columns) = (self.cells.len(), self.width());
        if rows == 0 {
            return Ok(Value::Null);
        }
        let last = |count: usize| Dimension::new(0, count as i32 - 1);
        let cell = |r: usize, c: usize| self.cells[r].get(c).cloned().unwrap_or(Value::Null);
        let mut array = if is_turned {
            Array::table(columns, rows, |c, r| cell(r, c))?
        } else {
            Array::table(rows, columns, cell)?
        };
        array.dimensions = if is_turned {
            vec![last(columns)?, last(rows)?]
        } else {
            vec![last(rows)?, last(columns)?]
        };
        Ok(Value::Array(Rc::new(array)))
    }

    /// Takes the rows of an array, or its columns when it is turned.
    pub fn fill(&mut self, array: &Array, is_turned: bool) -> Res<()> {
        self.check()?;
        self.cells = rows_of(array, is_turned)?;
        self.changed();
        Ok(())
    }

    /// Takes rows of cells, which stay linked to them.
    pub fn link(&mut self, array: &Array, heads: Vec<String>) -> Res<()> {
        *self = Self {
            cells: rows_of(array, false)?,
            heads,
            is_linked: true,
            shown: RefCell::default(),
        };
        Ok(())
    }

    /// The row whose column has a text.
    pub fn find(&self, column: usize, text: &str) -> Option<usize> {
        let has = |row: &Vec<Value>| row.get(column).is_some_and(|v| text_of(v) == text);
        self.cells.iter().position(has)
    }
}

fn rows_of(array: &Array, is_turned: bool) -> Res<Vec<Vec<Value>>> {
    let all = array.values();
    check_memory(size_of_val(all))?;
    match &array.dimensions[..] {
        [_] => Ok(all.iter().map(|v| vec![v.clone()]).collect()),
        [a, b] => {
            let (rows, columns) = if is_turned { (b, a) } else { (a, b) };
            if rows.count as usize > MAX_ROWS {
                return Err(Fault::new(7));
            }
            let row = |r: i32| {
                let cell = |c: i32| {
                    let at = if is_turned { [c, r] } else { [r, c] };
                    Ok(array.get(array.place(&at)?).clone())
                };
                (columns.lower..=columns.upper()).map(cell).collect()
            };
            (rows.lower..=rows.upper()).map(row).collect()
        }
        _ => Err(Fault::new(13)),
    }
}

/// Whether a text starts with a shorter one, in capital letters or not.
fn starts_with(text: &str, start: &str) -> bool {
    let mut letters = text.chars();
    let is_same = |a: char, b: char| a.to_lowercase().eq(b.to_lowercase());
    start
        .chars()
        .all(|wanted| letters.next().is_some_and(|own| is_same(own, wanted)))
}

impl Part {
    pub fn list(&self) -> Option<&List> {
        match &self.control.kind {
            ControlKind::ComboBox(list) | ControlKind::ListBox(list) => Some(list),
            _ => None,
        }
    }

    pub fn has_many(&self) -> bool {
        matches!(self.control.kind, ControlKind::ListBox(_))
            && self
                .list()
                .is_some_and(|l| l.multi_select != MultiSelect::Single)
    }

    /// The column with the text of a row, from 0 on. Nothing for the number of the row.
    fn text_column(&self) -> Option<usize> {
        let list = self.list()?;
        match list.text_column {
            0 => None,
            at if at > 0 => Some(at as usize - 1),
            // The first column that has a width.
            _ => {
                let mut widths = list.column_widths.iter();
                let first = widths.position(|w| w.is_none_or(|w| w > 0.0));
                Some(first.unwrap_or(list.column_widths.len()))
            }
        }
    }

    fn of_row(&self, row: usize, column: Option<usize>) -> Value {
        match column {
            None => Value::Long(row as i32),
            Some(column) => self
                .rows
                .get(row as i32, column as i32)
                .unwrap_or(Value::Null),
        }
    }

    /// The text that a row shows in the box.
    pub fn row_text(&self, row: usize) -> String {
        text_of(&self.of_row(row, self.text_column()))
    }

    /// The value of the chosen row.
    pub fn list_value(&self) -> Value {
        let is_combo = matches!(self.control.kind, ControlKind::ComboBox(_));
        let bound = self.list().map_or(1, |l| usize::from(l.bound_column));
        match self.row {
            _ if self.has_many() => Value::Null,
            Some(row) => self.of_row(row, bound.checked_sub(1)),
            None if is_combo => self.control.value.as_str().into(),
            None => Value::Null,
        }
    }

    /// The row for a value, or for a text.
    pub fn row_of(&self, value: &str, is_text: bool) -> Option<usize> {
        let bound = self.list().map_or(1, |l| usize::from(l.bound_column));
        let column = if is_text {
            self.text_column()
        } else {
            bound.checked_sub(1)
        };
        match column {
            Some(column) => self.rows.find(column, value),
            None => value
                .parse()
                .ok()
                .filter(|row| *row < self.rows.cells.len()),
        }
    }

    /// The text of the first row that starts with what was typed, for a combo box that completes.
    pub fn completed(&self, typed: &str) -> Option<String> {
        let completes = matches!(&self.control.kind, ControlKind::ComboBox(list)
            if list.match_entry == MatchEntry::Complete);
        if !completes || typed.is_empty() {
            return None;
        }
        let rows = 0..self.rows.cells.len();
        let mut texts = rows.map(|row| self.row_text(row));
        texts.find(|text| starts_with(text, typed))
    }

    /// The next row that starts with a letter. After the last one it goes on with the first.
    pub fn next_with(&self, letter: char) -> Option<usize> {
        let count = self.rows.cells.len();
        let start = self.row.map_or(0, |row| row + 1);
        let letter = letter.to_string();
        let mut rows = (start..count).chain(0..start.min(count));
        rows.find(|row| starts_with(&self.row_text(*row), &letter))
    }

    /// Selects the whole text of a box unless it keeps its selection. Returns the old selection.
    pub fn select_all(&mut self) -> (usize, usize) {
        let old = self.selection;
        let keeps = match &self.control.kind {
            ControlKind::TextBox(text) => text.recalls_selection,
            ControlKind::ComboBox(list) => list.recalls_selection,
            _ => true,
        };
        if !keeps {
            self.selection = (0, self.control.value.chars().count());
        }
        old
    }

    /// Chooses a row, and shows its text in a combo box.
    pub fn choose(&mut self, row: Option<usize>) {
        self.row = row.filter(|row| *row < self.rows.cells.len());
        if matches!(self.control.kind, ControlKind::ComboBox(_)) {
            self.control.value = self.row.map(|r| self.row_text(r)).unwrap_or_default();
        }
    }

    /// Makes the choice fit again after rows were added or taken away.
    pub fn rows_changed(&mut self) {
        let count = self.rows.cells.len();
        self.chosen
            .resize(if self.has_many() { count } else { 0 }, false);
        self.top_row = self.top_row.min(count.saturating_sub(1));
        if self.row.is_some_and(|row| row >= count) {
            self.row = None;
        }
    }
}
