//! The cells of a sheet in an .xlsb, which come in the order that the new sheet has them.

use super::globals::{Globals, Rich};
use super::records::{Record, read_area, read_formula, text};
use crate::sheets::older::bytes::{Bytes, error_name, packed_number};
use crate::sheets::older::cells::{Cells, Content, RowLook};
use crate::sheets::older::common::Commons;
use crate::sheets::older::formula::{Formulas, Tokens, Version};
use crate::sheets::xml::Element;

enum Value {
    Empty,
    Number(f64),
    Shared(u32),
    Text(String),
    Rich(Element),
    Bool(bool),
    Error(u8),
}

struct Cell<'a> {
    col: u32,
    look: u32,
    value: Value,
    formula: Option<Tokens<'a>>,
}

pub struct SheetCells<'a, 'g> {
    globals: &'g Globals,
    row: u32,
    /// The column of the last cell, after which some cells do not say where they are.
    col: Option<u32>,
    /// The last cell, until it is clear that nothing more belongs to it.
    waiting: Option<Cell<'a>>,
    pub common: Commons<'a>,
    pub is_cut: bool,
}

impl<'a, 'g> SheetCells<'a, 'g> {
    pub fn new(globals: &'g Globals) -> Self {
        Self {
            globals,
            row: 0,
            col: None,
            waiting: None,
            common: Commons::default(),
            is_cut: false,
        }
    }

    /// Reads a record when it is about cells, and writes the cell before it into the new sheet.
    /// `left` is how many more the workbook may have.
    pub fn read(&mut self, record: Record<'a>, out: &mut Cells, left: &mut usize) -> Option<()> {
        let mut b = record.bytes();
        match record.kind {
            0 => {
                self.finish(out);
                self.row = b.u32()?;
                self.col = None;
                let look = self.look(b.u32()?);
                let height = b.u16()?;
                let (edges, flags) = (b.u8()?, b.u8()?);
                let on = |bit: u8| flags >> bit & 1 != 0;
                let row = RowLook {
                    height: Some(f64::from(height) / 20.0),
                    has_own_height: on(5),
                    is_hidden: on(4),
                    level: flags & 7,
                    is_collapsed: on(3),
                    style: on(6).then_some(look),
                    is_thick_top: edges & 1 != 0,
                    is_thick_bottom: edges & 2 != 0,
                };
                out.row(self.row, &row);
            }
            1..=18 | 62 => {
                self.finish(out);
                let is_short = (12..=18).contains(&record.kind);
                let col = if is_short {
                    self.col.map_or(0, |c| c + 1)
                } else {
                    b.u32()?
                };
                self.col = Some(col);
                let look = self.look(b.u32()? & 0xFF_FFFF);
                if *left == 0 {
                    self.is_cut = true;
                    return None;
                }
                *left -= 1;
                let mut cell = Cell {
                    col,
                    look,
                    value: Value::Empty,
                    formula: None,
                };
                // A cell keeps its look even when its value cannot be read.
                let _ = self.read_value(record.kind, &mut b, &mut cell);
                self.waiting = Some(cell);
            }
            // These come after the first of the cells that they are for.
            426 => {
                let area = read_area(&mut b)?;
                b.skip(1)?;
                self.common.add_array(area, read_formula(&mut b)?);
            }
            427 => {
                let first = (self.row, self.waiting.as_ref()?.col);
                let area = read_area(&mut b)?;
                self.common.add_shared(first, area, read_formula(&mut b)?);
            }
            428 => {
                let area = read_area(&mut b)?;
                let cells = [(b.u32()?, b.u32()?), (b.u32()?, b.u32()?)];
                self.common.add_table(area, cells, b.u8()?.into());
            }
            _ => {}
        }
        Some(())
    }

    fn read_value(&self, kind: u16, b: &mut Bytes<'a>, cell: &mut Cell<'a>) -> Option<()> {
        cell.value = match kind {
            2 | 13 => Value::Number(packed_number(b.u32()?)),
            3 | 14 | 11 => Value::Error(b.u8()?),
            4 | 15 | 10 => Value::Bool(b.u8()? != 0),
            5 | 16 | 9 => Value::Number(b.f64()?),
            6 | 17 | 8 => Value::Text(text(b)?),
            7 | 18 => {
                let number = b.u32()?;
                if (number as usize) < self.globals.string_count {
                    Value::Shared(number)
                } else {
                    Value::Empty
                }
            }
            62 => match self.globals.rich(b, "is")? {
                Rich::Plain(text) => Value::Text(text),
                Rich::Parts(item) => Value::Rich(item),
            },
            _ => Value::Empty,
        };
        if (8..=11).contains(&kind) {
            // The number of a formula that is too damaged to read is kept.
            cell.formula = Some(Tokens::default());
            b.skip(2)?;
            cell.formula = Some(read_formula(b)?);
        }
        Some(())
    }

    fn look(&self, number: u32) -> u32 {
        if (number as usize) < self.globals.looks.formats {
            number
        } else {
            0
        }
    }

    /// Writes the last cell.
    pub fn finish(&mut self, out: &mut Cells) {
        let Some(cell) = self.waiting.take() else {
            return;
        };
        let formulas = Formulas {
            version: Version::Xlsb,
            names: &self.globals.links,
        };
        let formula = cell
            .formula
            .map(|f| self.common.written(&formulas, (self.row, cell.col), f));
        let content = match &cell.value {
            Value::Empty => Content::Empty,
            Value::Number(v) => Content::Number(*v),
            Value::Shared(number) => Content::Shared(*number),
            Value::Text(text) => Content::Text(text),
            Value::Rich(item) => Content::Rich(item),
            Value::Bool(v) => Content::Bool(*v),
            Value::Error(code) => Content::Error(error_name(*code)),
        };
        let formula = formula.as_ref().and_then(|f| f.borrow());
        out.cell(cell.col, cell.look, content, formula);
    }
}
