//! Formulas that several cells have in common: shared ones, arrays, and what-if tables.

use std::collections::{HashMap, HashSet};

use super::cells::Formula;
use super::formula::{Formulas, Offsets, Tokens, shared_cell};
use crate::sheets::model::{Area, cell_name};
use crate::sheets::xml::Element;

struct Common<'a> {
    area: Area,
    tokens: Tokens<'a>,
}

/// The common formulas of a sheet by their first cell, whose place the others have.
#[derive(Default)]
pub struct Commons<'a> {
    shared: HashMap<(u32, u32), Common<'a>>,
    arrays: HashMap<(u32, u32), Common<'a>>,
    tables: HashMap<(u32, u32), Element>,
    /// The number of each shared formula that was written once.
    started: HashMap<(u32, u32), usize>,
    /// Shared formulas whose text differs from cell to cell in ways a shared one cannot say.
    spread: HashSet<(u32, u32)>,
    pub unread: usize,
}

/// A formula ready to be written.
pub enum Written {
    None,
    Own(String),
    SharedStart(String, Area, usize),
    Shared(usize),
    Array(String, Area),
    Data(Element),
}

impl Written {
    pub fn borrow(&self) -> Option<Formula<'_>> {
        Some(match self {
            Self::None => return None,
            Self::Own(text) => Formula::Own(text),
            Self::SharedStart(text, area, number) => Formula::SharedStart {
                text,
                area: *area,
                number: *number,
            },
            Self::Shared(number) => Formula::Shared(*number),
            Self::Array(text, area) => Formula::Array { text, area: *area },
            Self::Data(element) => Formula::Data(element.clone()),
        })
    }
}

impl<'a> Commons<'a> {
    pub fn add_shared(&mut self, first: (u32, u32), area: Area, tokens: Tokens<'a>) {
        self.shared.insert(first, Common { area, tokens });
    }

    pub fn add_array(&mut self, area: Area, tokens: Tokens<'a>) {
        let first = (area.top, area.left);
        self.arrays.insert(first, Common { area, tokens });
    }

    /// Adds a table that repeats a calculation with other values in one or two cells. The flags
    /// say whether the values are in a row, whether there are two, and which cells are gone.
    pub fn add_table(&mut self, area: Area, cells: [(u32, u32); 2], flags: u16) {
        let [is_row, is_both, is_first_gone, is_second_gone] =
            [0, 1, 2, 3].map(|bit| flags >> bit & 1 != 0);
        let mut e = Element::new("f").with("t", "dataTable").with("ref", area);
        for (name, is_on) in [("dt2D", is_both), ("dtr", is_row || is_both)] {
            if is_on {
                e.set_attr(name, "1");
            }
        }
        for (name, cell, is_used) in [("r1", cells[0], true), ("r2", cells[1], is_both)] {
            if is_used {
                e.set_attr(name, &cell_name(cell.0, cell.1));
            }
        }
        for (name, is_gone) in [("del1", is_first_gone), ("del2", is_second_gone && is_both)] {
            if is_gone {
                e.set_attr(name, "1");
            }
        }
        self.tables.insert((area.top, area.left), e);
    }

    /// The formula of a cell, as the new workbook has it.
    pub fn written(
        &mut self,
        formulas: &Formulas<'_>,
        cell: (u32, u32),
        own: Tokens<'_>,
    ) -> Written {
        let written = match own.tokens.first() {
            Some(1) => self.common(formulas, cell, own),
            // A cell of a what-if table. Only its first one has the table.
            Some(2) => {
                let table = self.tables.get(&cell);
                return table.map_or(Written::None, |t| Written::Data(t.clone()));
            }
            _ => text(formulas, own, cell),
        };
        written.unwrap_or_else(|| {
            self.unread += 1;
            Written::None
        })
    }

    fn common(
        &mut self,
        formulas: &Formulas<'_>,
        cell: (u32, u32),
        own: Tokens<'_>,
    ) -> Option<Written> {
        let first = shared_cell(own, formulas.version)?;
        if let Some(array) = self.arrays.get(&first) {
            if first != cell {
                return Some(Written::None);
            }
            let text = formulas.text(array.tokens, cell, Offsets::Marked)?;
            return Some(Written::Array(text, array.area));
        }
        if let Some(table) = self.tables.get(&first) {
            return Some(if first == cell {
                Written::Data(table.clone())
            } else {
                Written::None
            });
        }
        let shared = self.shared.get(&first)?;
        if let Some(number) = self.started.get(&first) {
            return Some(Written::Shared(*number));
        }
        let area = shared.area;
        if !self.spread.contains(&first) {
            let ends = ((area.top, area.left), (area.bottom, area.right));
            if area.contains(cell.0, cell.1) && formulas.moves_freely(shared.tokens, ends.0, ends.1)
            {
                let text = formulas.text(shared.tokens, cell, Offsets::Marked)?;
                let number = self.started.len();
                self.started.insert(first, number);
                return Some(Written::SharedStart(text, area, number));
            }
            self.spread.insert(first);
        }
        text(formulas, shared.tokens, cell)
    }
}

fn text(formulas: &Formulas<'_>, tokens: Tokens<'_>, cell: (u32, u32)) -> Option<Written> {
    formulas
        .text(tokens, cell, Offsets::Marked)
        .map(Written::Own)
}
