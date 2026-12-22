//! The cells of a sheet in an .xls.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::globals::Globals;
use super::records::{FORMULA, Joined, NEWER_HEADER, Record, read_small_area};
use super::rules::read_color;
use crate::sheets::model::{Area, cell_name};
use crate::sheets::older::bytes::{Bytes, error_name, packed_number};
use crate::sheets::older::cells::{Cells, Content, Formula, RowLook};
use crate::sheets::older::formula::{Formulas, Offsets, Tokens, Version, shared_cell};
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

/// A formula that fills an area, or that several cells use.
struct Common<'a> {
    area: Area,
    tokens: Tokens<'a>,
}

struct DataTable {
    area: Area,
    element: Element,
}

#[derive(Default)]
pub struct SheetCells<'a> {
    cells: Vec<Cell>,
    formulas: Vec<FormulaCell<'a>>,
    shared: HashMap<(u32, u32), Common<'a>>,
    arrays: HashMap<(u32, u32), Common<'a>>,
    tables: HashMap<(u32, u32), DataTable>,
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
                self.shared.insert(self.last?, Common { area, tokens });
            }
            0x0221 => {
                let area = read_small_area(&mut b)?;
                b.skip(6)?;
                let tokens = read_tokens(&mut b)?;
                self.arrays
                    .insert((area.top, area.left), Common { area, tokens });
            }
            0x0236 => {
                let area = read_small_area(&mut b)?;
                let table = DataTable {
                    area,
                    element: data_table(area, &mut b)?,
                };
                self.tables.insert((area.top, area.left), table);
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
        let mut writer = FormulaWriter {
            formulas,
            cells: &self,
            started: HashMap::new(),
            spread: HashSet::new(),
            unread: 0,
        };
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
                        (&own.result, Some(writer.written(place, own)))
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
            unread: writer.unread,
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

fn data_table(area: Area, b: &mut Bytes<'_>) -> Option<Element> {
    let flags = b.u16()?;
    let on = |bit: u16| flags >> bit & 1 != 0;
    let mut e = Element::new("f").with("t", "dataTable").with("ref", area);
    let first = (b.u16()?, b.u16()?);
    let second = (b.u16()?, b.u16()?);
    let (is_row, is_both) = (on(2), on(3));
    let (is_first_gone, is_second_gone) = (on(4), on(5));
    if is_both {
        e.set_attr("dt2D", "1");
    }
    if is_row || is_both {
        e.set_attr("dtr", "1");
    }
    e.set_attr("r1", &cell_name(first.0.into(), first.1.into()));
    if is_both {
        e.set_attr("r2", &cell_name(second.0.into(), second.1.into()));
    }
    for (name, is_gone) in [("del1", is_first_gone), ("del2", is_second_gone && is_both)] {
        if is_gone {
            e.set_attr(name, "1");
        }
    }
    Some(e)
}

/// A formula ready to be written.
enum Written {
    None,
    Own(String),
    SharedStart(String, Area, usize),
    Shared(usize),
    Array(String, Area),
    Data(Element),
}

impl Written {
    fn borrow(&self) -> Option<Formula<'_>> {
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

struct FormulaWriter<'w, 'a> {
    formulas: Formulas<'w>,
    cells: &'w SheetCells<'a>,
    /// The number of each shared formula that was written once.
    started: HashMap<(u32, u32), usize>,
    /// Shared formulas whose text differs from cell to cell in ways a shared one cannot say.
    spread: HashSet<(u32, u32)>,
    unread: usize,
}

impl FormulaWriter<'_, '_> {
    fn written(&mut self, cell: (u32, u32), own: &FormulaCell<'_>) -> Written {
        let kind = own.tokens.tokens.first();
        let written = match kind {
            Some(1) => self.common(cell, own.tokens),
            // A cell of a what-if table. Only its first one has the table.
            Some(2) => {
                let table = self.cells.tables.get(&cell);
                return table.map_or(Written::None, |t| Written::Data(t.element.clone()));
            }
            _ => self.own(own.tokens, cell),
        };
        written.unwrap_or_else(|| {
            self.unread += 1;
            Written::None
        })
    }

    fn own(&self, tokens: Tokens<'_>, cell: (u32, u32)) -> Option<Written> {
        self.formulas
            .text(tokens, cell, Offsets::Marked)
            .map(Written::Own)
    }

    fn common(&mut self, cell: (u32, u32), tokens: Tokens<'_>) -> Option<Written> {
        let first = shared_cell(tokens, self.formulas.version)?;
        if let Some(array) = self.cells.arrays.get(&first) {
            if first != cell {
                return Some(Written::None);
            }
            let text = self.formulas.text(array.tokens, cell, Offsets::Marked)?;
            return Some(Written::Array(text, array.area));
        }
        if let Some(table) = self.cells.tables.get(&first) {
            debug_assert!(table.area.contains(first.0, first.1));
            return Some(Written::None);
        }
        let shared = self.cells.shared.get(&first)?;
        if let Some(number) = self.started.get(&first) {
            return Some(Written::Shared(*number));
        }
        let area = shared.area;
        if !self.spread.contains(&first) {
            let ends = ((area.top, area.left), (area.bottom, area.right));
            if area.contains(cell.0, cell.1)
                && self.formulas.moves_freely(shared.tokens, ends.0, ends.1)
            {
                let text = self.formulas.text(shared.tokens, cell, Offsets::Marked)?;
                let number = self.started.len();
                self.started.insert(first, number);
                return Some(Written::SharedStart(text, area, number));
            }
            self.spread.insert(first);
        }
        self.own(shared.tokens, cell)
    }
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
