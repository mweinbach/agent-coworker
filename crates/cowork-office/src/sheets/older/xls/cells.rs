//! The cells of a sheet in an .xls.

use std::collections::BTreeMap;

use super::globals::Globals;
use super::records::{FORMULA, Joined, NEWER_HEADER, Record, read_small_area};
use super::rules::read_color;
use crate::sheets::older::bytes::{Bytes, error_name, packed_number};
use crate::sheets::older::cells::{Cells, Content, RowLook};
use crate::sheets::older::common::{Commons, Written};
use crate::sheets::older::formula::{Formulas, Tokens, Version};
use crate::sheets::older::looks::Color;
use crate::sheets::xml::Element;

enum Value {
    Empty,
    Number(f64),
    Shared(u32),
    Text(Box<str>),
    Rich(Box<Element>),
    Bool(bool),
    Error(u8),
    /// A formula and its result.
    Formula(u32),
}

struct Cell {
    row: u16,
    col: u16,
    look: u16,
    value: Value,
}

struct FormulaCell<'a> {
    tokens: Tokens<'a>,
    result: Value,
}

#[derive(Default)]
pub struct SheetCells<'a> {
    cells: Vec<Cell>,
    formulas: Vec<FormulaCell<'a>>,
    common: Commons<'a>,
    pub rows: BTreeMap<u16, (RowLook, Option<u16>)>,
    /// The formula that the records after it belong to.
    last: Option<(u32, u32)>,
    pub is_cut: bool,
}

/// What came of the cells of a sheet.
pub struct Outcome {
    pub unread: usize,
}

fn start<'a>(b: &mut Bytes<'a>) -> Option<(u16, u16, u16)> {
    Some((b.u16()?, b.u16()?, b.u16()?))
}

fn error_or_bool(value: u8, is_error: bool) -> Value {
    if is_error {
        Value::Error(value)
    } else {
        Value::Bool(value != 0)
    }
}

impl<'a> SheetCells<'a> {
    fn add(&mut self, row: u16, col: u16, look: u16, value: Value, left: &mut usize) {
        if *left == 0 {
            self.is_cut = true;
            return;
        }
        *left -= 1;
        self.cells.push(Cell {
            row,
            col,
            look,
            value,
        });
    }

    /// Reads a record when it is about cells. `left` is how many more the workbook may have.
    pub fn read(&mut self, record: Record<'a>, globals: &Globals, left: &mut usize) -> Option<()> {
        let mut b = record.bytes();
        let text = &globals.text;
        match record.kind {
            0x0208 => {
                let row = b.u16()?;
                b.skip(4)?;
                let height = b.u16()?;
                b.skip(4)?;
                let (flags, more) = (b.u16()?, b.u16()?);
                let on = |bit: u16| flags >> bit & 1 != 0;
                let look = RowLook {
                    height: (height & 0x8000 == 0).then(|| f64::from(height) / 20.0),
                    has_own_height: on(6),
                    is_hidden: on(5),
                    level: (flags & 7) as u8,
                    is_collapsed: on(4),
                    style: None,
                    is_thick_top: more >> 12 & 1 != 0,
                    is_thick_bottom: more >> 13 & 1 != 0,
                };
                self.rows.insert(row, (look, on(7).then_some(more & 0xFFF)));
            }
            0x0201 => {
                let (row, col, look) = start(&mut b)?;
                self.add(row, col, look, Value::Empty, left);
            }
            0x00BE => {
                let (row, first) = (b.u16()?, b.u16()?);
                let count = (b.0.len() / 2).saturating_sub(1);
                for col in (first..).take(count) {
                    self.add(row, col, b.u16()?, Value::Empty, left);
                }
            }
            0x0203 => {
                let (row, col, look) = start(&mut b)?;
                self.add(row, col, look, Value::Number(b.f64()?), left);
            }
            0x027E => {
                let (row, col, look) = start(&mut b)?;
                let value = packed_number(b.u32()?);
                self.add(row, col, look, Value::Number(value), left);
            }
            0x00BD => {
                let (row, first) = (b.u16()?, b.u16()?);
                let count = b.0.len().saturating_sub(2) / 6;
                for col in (first..).take(count) {
                    let look = b.u16()?;
                    let value = packed_number(b.u32()?);
                    self.add(row, col, look, Value::Number(value), left);
                }
            }
            // Text of the cell's own, plain or with other looks for some characters.
            0x0204 | 0x00D6 => {
                let (row, col, look) = start(&mut b)?;
                let count = b.len16()?;
                let own = text.read(&mut b, count)?;
                let mut looks = Vec::new();
                if record.kind == 0x00D6 {
                    let is_old = text.is_old();
                    let count = if is_old { b.u8()?.into() } else { b.len16()? };
                    for _ in 0..count {
                        looks.push(if is_old {
                            (b.u8()?.into(), b.u8()?.into())
                        } else {
                            (b.len16()?, b.u16()?)
                        });
                    }
                }
                let value = if looks.is_empty() {
                    Value::Text(own.into())
                } else {
                    Value::Rich(globals.rich("is", &own, &looks).into())
                };
                self.add(row, col, look, value, left);
            }
            0x00FD => {
                let (row, col, look) = start(&mut b)?;
                let number = b.u32()?;
                let value = if (number as usize) < globals.string_count {
                    Value::Shared(number)
                } else {
                    Value::Empty
                };
                self.add(row, col, look, value, left);
            }
            0x0205 => {
                let (row, col, look) = start(&mut b)?;
                let value = error_or_bool(b.u8()?, b.u8()? != 0);
                self.add(row, col, look, value, left);
            }
            FORMULA => self.read_formula(record, left)?,
            0x0207 => {
                let own = if text.is_old() {
                    let count = b.len16()?;
                    text.read(&mut b, count)?
                } else {
                    let mut b = Joined::new(record.pieces());
                    let count = b.u16()?.into();
                    let is_wide = b.u8()? & 1 != 0;
                    b.text(count, is_wide)?
                };
                self.formulas.last_mut()?.result = Value::Text(own.into());
            }
            0x04BC => {
                let area = read_small_area(&mut b)?;
                b.skip(2)?;
                let tokens = read_tokens(&mut b)?;
                self.common.add_shared(self.last?, area, tokens);
            }
            0x0221 => {
                let area = read_small_area(&mut b)?;
                b.skip(6)?;
                let tokens = read_tokens(&mut b)?;
                self.common.add_array(area, tokens);
            }
            0x0236 => {
                let area = read_small_area(&mut b)?;
                let flags = b.u16()?;
                let places = [
                    (b.u16()?.into(), b.u16()?.into()),
                    (b.u16()?.into(), b.u16()?.into()),
                ];
                self.common.add_table(area, places, flags >> 2);
            }
            _ => {}
        }
        Some(())
    }

    fn read_formula(&mut self, record: Record<'a>, left: &mut usize) -> Option<()> {
        let mut b = record.bytes();
        let (row, col, look) = start(&mut b)?;
        let raw = b.take(8)?;
        b.skip(6)?;
        let result = if raw[6..] == [0xFF, 0xFF] {
            match raw[0] {
                0 => Value::Text("".into()),
                1 => Value::Bool(raw[2] != 0),
                2 => Value::Error(raw[2]),
                _ => Value::Empty,
            }
        } else {
            Value::Number(Bytes(raw).f64()?)
        };
        // The number of a formula that is too damaged to read is kept.
        let tokens = read_tokens(&mut b).unwrap_or_default();
        self.last = Some((row.into(), col.into()));
        if *left > 0 {
            self.formulas.push(FormulaCell { tokens, result });
        }
        let number = self.formulas.len().checked_sub(1)?;
        self.add(row, col, look, Value::Formula(number as u32), left);
        Some(())
    }

    /// Writes the cells into the new sheet, with `looks` for the new number of each cell format.
    pub fn write(
        mut self,
        out: &mut Cells,
        looks: &[u32],
        globals: &Globals,
        version: Version,
    ) -> Outcome {
        let look = |old: u16| looks.get(usize::from(old)).copied().unwrap_or(0);
        if !self.cells.is_sorted_by_key(|c| (c.row, c.col)) {
            self.cells.sort_by_key(|c| (c.row, c.col));
        }
        let formulas = Formulas {
            version,
            names: &globals.links,
        };
        let mut common = std::mem::take(&mut self.common);
        let mut rows = self.rows.iter().peekable();
        let add_row = |out: &mut Cells, (row, (own, style)): (&u16, &(RowLook, Option<u16>))| {
            let own = RowLook {
                style: style.map(look),
                ..own.clone()
            };
            out.row((*row).into(), &own);
        };
        for cells in self.cells.chunk_by(|a, b| a.row == b.row) {
            let number = cells[0].row;
            while let Some(row) = rows.next_if(|(row, _)| **row < number) {
                add_row(out, row);
            }
            match rows.next_if(|(row, _)| **row == number) {
                Some(row) => add_row(out, row),
                None => out.row(number.into(), &RowLook::default()),
            }
            for cell in cells {
                let place = (u32::from(cell.row), u32::from(cell.col));
                let (value, formula) = match &cell.value {
                    Value::Formula(number) => {
                        let own = &self.formulas[*number as usize];
                        (
                            &own.result,
                            Some(common.written(&formulas, place, own.tokens)),
                        )
                    }
                    value => (value, None),
                };
                let content = match value {
                    Value::Empty | Value::Formula(_) => Content::Empty,
                    Value::Number(v) => Content::Number(*v),
                    Value::Shared(number) => Content::Shared(*number),
                    Value::Text(text) => Content::Text(text),
                    Value::Rich(text) => Content::Rich(text),
                    Value::Bool(v) => Content::Bool(*v),
                    Value::Error(code) => Content::Error(error_name(*code)),
                };
                let formula = formula.as_ref().and_then(Written::borrow);
                out.cell(place.1, look(cell.look), content, formula);
            }
        }
        for row in rows {
            add_row(out, row);
        }
        Outcome {
            unread: common.unread,
        }
    }
}

fn read_tokens<'a>(b: &mut Bytes<'a>) -> Option<Tokens<'a>> {
    let size = b.len16()?;
    Some(Tokens {
        tokens: b.take(size)?,
        extra: b.0,
    })
}

/// Settings of rows without their own.
pub fn row_defaults(record: Record<'_>, format: &mut Element) -> Option<()> {
    let mut b = record.bytes();
    let (flags, height) = (b.u16()?, b.u16()?);
    format.set_attr("defaultRowHeight", &(f64::from(height) / 20.0).to_string());
    for (bit, name) in [
        (0, "customHeight"),
        (1, "zeroHeight"),
        (2, "thickTop"),
        (3, "thickBottom"),
    ] {
        if flags >> bit & 1 != 0 {
            format.set_attr(name, "1");
        }
    }
    Some(())
}

/// The color of a sheet's tab.
pub fn tab_color(record: Record<'_>) -> Option<Element> {
    let mut b = Bytes(record.data.get(NEWER_HEADER..)?);
    let size = b.u32()?;
    let plain = b.u32()? & 0x7F;
    if size >= 0x28 {
        b.skip(4)?;
        return Some(read_color(&mut b)?.element("tabColor"));
    }
    (plain != 0x7F).then(|| Color::indexed(plain).element("tabColor"))
}
