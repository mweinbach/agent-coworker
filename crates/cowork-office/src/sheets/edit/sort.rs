//! What rows are sorted by, and sorting columns from left to right.

use std::cmp::Ordering;
use std::collections::HashSet;

use super::Editor;
use super::cells::column_index;
use super::ops::SortKey;
use crate::sheets::formula::rewrite::copy_shift;
use crate::sheets::formula::{compare, text_to_number};
use crate::sheets::model::{Area, Cell, CellFill, MAX_ROWS, Rgb, Value, Workbook};
use crate::sheets::styles::hex;

/// Items of an own order, as many as Excel's lists have.
const MAX_ORDER: usize = 254;

/// One thing to compare. A key of an operation can need two: an own order, and then the values
/// that are not in it.
#[derive(Debug)]
pub struct Criterion {
    /// The column, or the row when columns are sorted.
    pub line: u32,
    pub descending: bool,
    by: By,
}

#[derive(Debug)]
enum By {
    Value,
    /// Text such as "12" counts as a number.
    Number,
    /// The place in a list, in lower case.
    Order(Vec<String>),
    /// Small letters come before capitals when the text is the same otherwise.
    Case,
    Fill(Option<Rgb>),
    FontColor(Option<Rgb>),
}

impl Criterion {
    pub fn read(by: &[SortKey], match_case: bool, across: bool) -> Result<Vec<Self>, String> {
        let mut criteria = Vec::new();
        for key in by {
            let line = match (&key.column, key.row, across) {
                (Some(column), None, false) => column_index(column)?,
                (None, Some(row), true) if (1..=MAX_ROWS).contains(&row) => row - 1,
                (_, _, true) => {
                    return Err("To sort columns, every item of \"by\" needs a \"row\".".into());
                }
                _ => return Err("Every item of \"by\" needs a \"column\".".into()),
            };
            let mut add = |by| {
                criteria.push(Self {
                    line,
                    descending: key.descending,
                    by,
                });
            };
            if key.fill.is_some() || key.font_color.is_some() {
                for (text, is_fill) in [(&key.fill, true), (&key.font_color, false)] {
                    let Some(text) = text else { continue };
                    let color = match text.as_str() {
                        "none" => None,
                        text => Some(hex(text).ok_or_else(|| {
                            format!("\"{text}\" is not a color. Write it such as \"#FFFF00\".")
                        })?),
                    };
                    add(if is_fill {
                        By::Fill(color)
                    } else {
                        By::FontColor(color)
                    });
                }
                continue;
            }
            if key.order.len() > MAX_ORDER {
                return Err(format!("An own order has at most {MAX_ORDER} items."));
            }
            if !key.order.is_empty() {
                add(By::Order(
                    key.order.iter().map(|o| o.trim().to_lowercase()).collect(),
                ));
            }
            add(if key.text_as_numbers {
                By::Number
            } else {
                By::Value
            });
            if match_case {
                add(By::Case);
            }
        }
        Ok(criteria)
    }

    /// What is compared for a cell. Cells without it go to the end.
    pub fn value(&self, book: &Workbook, cell: Option<&Cell>) -> Value {
        let own = cell.map_or(Value::Empty, |c| c.value.clone());
        match &self.by {
            By::Value => own,
            By::Number => match &own {
                Value::Text(text) => text_to_number(text).map_or(own, Value::Number),
                _ => own,
            },
            By::Order(_) if own.is_empty() => own,
            By::Order(order) => {
                let shown = cell.map(|c| book.shown(c).text).unwrap_or_default();
                let place = order.iter().position(|o| *o == shown.trim().to_lowercase());
                Value::Number(place.unwrap_or(order.len()) as f64)
            }
            By::Case => match &own {
                Value::Text(text) => {
                    let case = text
                        .chars()
                        .map(|c| if c.is_uppercase() { '1' } else { '0' });
                    Value::text(case.collect::<String>())
                }
                _ => own,
            },
            By::Fill(wanted) => {
                let fill = cell.and_then(|c| book.style(c.style).fill.as_ref());
                self.color(fill.and_then(CellFill::color) == *wanted)
            }
            By::FontColor(wanted) => {
                let color = cell.and_then(|c| book.style(c.style).font.color);
                self.color(color.unwrap_or_default() == wanted.unwrap_or_default())
            }
        }
    }

    /// The color comes first, or last in descending order, and the others keep theirs.
    fn color(&self, is_same: bool) -> Value {
        Value::Number(f64::from(u8::from(!is_same)))
    }
}

/// Compares two lists of values, one for each criterion.
pub fn order<'v>(
    criteria: &[Criterion],
    a: impl IntoIterator<Item = &'v Value>,
    b: impl IntoIterator<Item = &'v Value>,
) -> Ordering {
    for ((x, y), criterion) in a.into_iter().zip(b).zip(criteria) {
        let order = match (x.is_empty(), y.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            _ if criterion.descending => compare(y, x),
            _ => compare(x, y),
        };
        if order.is_ne() {
            return order;
        }
    }
    Ordering::Equal
}

impl Editor<'_> {
    /// Sorts columns by the values in some of their rows.
    pub fn sort_columns(
        &mut self,
        sheet: usize,
        area: Area,
        criteria: &[Criterion],
    ) -> Result<(), String> {
        for criterion in criteria {
            if !(area.top..=area.bottom).contains(&criterion.line) {
                return Err(format!("Row {} is outside {area}.", criterion.line + 1));
            }
        }
        let book = match self.current_values(sheet, area)? {
            Some(book) => book,
            None => self.file.read()?,
        };
        let model = &book.sheets[sheet];
        let is_marked = |a: Area| a.intersect(area).is_some();
        if model.links.iter().any(|l| is_marked(l.0))
            || model.comments.iter().any(|c| area.contains(c.row, c.col))
        {
            return Err("Notes and links cannot move with their column. Remove them first, or sort by rows.".into());
        }
        let mut columns: Vec<(u32, Vec<Value>)> = (area.left..=area.right)
            .map(|col| {
                let value = |c: &Criterion| c.value(&book, model.cell(c.line, col));
                (col, criteria.iter().map(value).collect())
            })
            .collect();
        columns.sort_by(|a, b| order(criteria, &a.1, &b.1));
        let cells = self.xml(sheet)?.cells_in(area);
        let mut groups = HashSet::new();
        for (row, col) in self.xml(sheet)?.marked_formula_cells() {
            let cell = self
                .xml(sheet)?
                .cell(row, col)
                .filter(|_| area.contains(row, col));
            if let Some(f) = cell.as_ref().and_then(|c| c.child("f"))
                && f.attr("t").as_deref() == Some("shared")
            {
                groups.insert(f.attr("si"));
            }
        }
        if !groups.is_empty() {
            self.expand_shared(sheet, |id| groups.contains(&id.map(str::to_owned)))?;
        }
        let mut place = vec![0; area.cols() as usize];
        for (to, (from, _)) in columns.iter().enumerate() {
            place[(from - area.left) as usize] = area.left + to as u32;
        }
        let place = |col: u32| place[(col - area.left) as usize];
        let xml = self.xml_mut(sheet)?;
        let moved: Vec<_> = cells
            .into_iter()
            .filter(|(_, col)| place(*col) != *col)
            .filter_map(|(row, col)| Some((row, col, xml.cell(row, col)?)))
            .collect();
        for (row, col, _) in &moved {
            xml.remove_cell(*row, *col);
        }
        for (row, col, mut cell) in moved {
            let to = place(col);
            if let Some(f) = cell.child_mut("f") {
                let text = copy_shift(&f.text(), 0, i64::from(to) - i64::from(col));
                f.set_text(&text);
            }
            xml.set_cell(row, to, cell);
        }
        let typed = self.typed.iter().map(|&(s, row, col)| {
            let is_inside = s == sheet && area.contains(row, col);
            (s, row, if is_inside { place(col) } else { col })
        });
        self.typed = typed.collect();
        self.touch(sheet, area);
        Ok(())
    }
}
