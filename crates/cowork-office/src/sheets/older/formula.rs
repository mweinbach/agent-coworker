//! Turns the formulas of binary workbooks into text.
//!
//! They are stored as a list of tokens, each value or reference before the operation that uses it.
//! The three binary formats have the same tokens with numbers of different sizes.

use super::bytes::{Bytes, error_name};
use super::functions::{NAMED, file_name, function};
use crate::sheets::edit::format_number;
use crate::sheets::formula::rewrite::quote_sheet;
use crate::sheets::model::{MAX_COLS, MAX_ROWS, col_name};

/// Longer formulas than Excel accepts, so that only broken ones reach it.
const MAX_TEXT: usize = 1 << 15;
/// Characters copied while one formula is put together.
const MAX_WORK: usize = 1 << 21;
const MAX_STACK: usize = 1 << 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    /// Excel 5 and 95.
    Old,
    /// Excel 97 to 2003.
    Xls,
    Xlsb,
}

impl Version {
    /// How many rows and columns a sheet has, which are powers of two.
    pub fn size(self) -> (u32, u32) {
        match self {
            Self::Old => (1 << 14, 1 << 8),
            Self::Xls => (1 << 16, 1 << 8),
            Self::Xlsb => (MAX_ROWS, MAX_COLS),
        }
    }
}

/// A table that a formula names, for references such as `Table1[Price]`.
pub struct TableName {
    pub name: String,
    pub columns: Vec<String>,
}

/// The things that formulas name by number.
pub trait Names {
    /// What stands before the exclamation mark of a reference, quoted if needed. None when the sheet
    /// is gone.
    fn sheet(&self, link: u16) -> Option<String>;

    /// The sheet of a reference from before Excel 97, where the link of the own workbook is negative.
    fn old_sheet(&self, _link: i16, _first: u16, _last: u16) -> Option<String> {
        None
    }

    /// A defined name, counted from one.
    fn name(&self, number: u32) -> Option<String>;

    /// A name of another workbook or an add-in, with what stands before it.
    fn outer_name(&self, link: u16, number: u32) -> Option<String>;

    fn table(&self, _number: u32) -> Option<&TableName> {
        None
    }
}

/// A formula as a record has it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Tokens<'a> {
    pub tokens: &'a [u8],
    /// The values of its arrays, which follow the tokens.
    pub extra: &'a [u8],
}

/// The sheet part of a reference, for one sheet or a row of them, in a workbook with a number.
pub fn sheet_prefix(book: Option<usize>, first: &str, last: Option<&str>) -> String {
    let is_plain = |name: &str| quote_sheet(name) == name;
    let last = last.filter(|l| *l != first);
    let is_plain = is_plain(first) && last.is_none_or(is_plain);
    let book = book.map(|n| format!("[{n}]")).unwrap_or_default();
    let last = last.map(|l| format!(":{l}")).unwrap_or_default();
    if is_plain {
        format!("{book}{first}{last}")
    } else {
        format!(
            "'{book}{}{}'",
            first.replace('\'', "''"),
            last.replace('\'', "''")
        )
    }
}

/// The first cell of the shared or array formula that a cell uses.
pub fn shared_cell(formula: Tokens<'_>, version: Version) -> Option<(u32, u32)> {
    let mut tokens = Bytes(formula.tokens);
    if tokens.u8()? != 0x01 {
        return None;
    }
    match version {
        Version::Xlsb => Some((tokens.u32()?, Bytes(formula.extra).u32()?)),
        _ => Some((tokens.u16()?.into(), tokens.u16()?.into())),
    }
}

pub struct Formulas<'n> {
    pub version: Version,
    pub names: &'n dyn Names,
}

/// How a formula stores references to other cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offsets {
    /// Only the references that say so count from the cell.
    Marked,
    /// References to other sheets do so too.
    All,
}

struct Corner {
    row: u32,
    col: u32,
    is_row_relative: bool,
    is_col_relative: bool,
}

/// The parts of a formula that are not used yet.
struct Stack {
    texts: Vec<String>,
    /// Spaces before the next part, and inside the next parentheses.
    before: String,
    open: String,
    close: String,
    work: usize,
}

impl Stack {
    fn push(&mut self, text: impl Into<String>) -> Option<()> {
        let mut text = text.into();
        if !self.before.is_empty() {
            text.insert_str(0, &std::mem::take(&mut self.before));
        }
        self.work += text.len();
        let is_fine =
            text.len() <= MAX_TEXT && self.work <= MAX_WORK && self.texts.len() < MAX_STACK;
        is_fine.then(|| self.texts.push(text))
    }

    fn pop(&mut self) -> Option<String> {
        self.texts.pop()
    }

    fn join(&mut self, operator: &str) -> Option<()> {
        let right = self.pop()?;
        let left = self.texts.last_mut()?;
        left.push_str(&std::mem::take(&mut self.before));
        left.push_str(operator);
        left.push_str(&right);
        self.work += right.len() + 1;
        (left.len() <= MAX_TEXT && self.work <= MAX_WORK).then_some(())
    }

    fn call(&mut self, name: &str, count: usize) -> Option<()> {
        let from = self.texts.len().checked_sub(count)?;
        let text = format!("{name}({}{})", self.texts[from..].join(","), self.close);
        self.close.clear();
        self.texts.truncate(from);
        self.push(text)
    }
}

const OPERATORS: [&str; 15] = [
    "+", "-", "*", "/", "^", "&", "<", "<=", "=", ">=", ">", "<>", " ", ",", ":",
];

impl Formulas<'_> {
    /// The text of a formula without its equals sign, the way an .xlsx stores it. None when it has
    /// something that cannot be written as text.
    pub fn text(&self, formula: Tokens<'_>, cell: (u32, u32), offsets: Offsets) -> Option<String> {
        let mut tokens = Bytes(formula.tokens);
        let mut extra = Bytes(formula.extra);
        let mut stack = Stack {
            texts: Vec::new(),
            before: String::new(),
            open: String::new(),
            close: String::new(),
            work: 0,
        };
        let is_xlsb = self.version == Version::Xlsb;
        let is_old = self.version == Version::Old;
        while let Some(token) = tokens.u8() {
            // Three groups of tokens differ only in what kind of value they stand for.
            let token = if token >= 0x40 {
                (token & 0x1F) | 0x20
            } else {
                token
            };
            match token {
                0x03..=0x11 => stack.join(OPERATORS[usize::from(token - 3)])?,
                0x12 | 0x13 => {
                    let sign = if token == 0x12 { "+" } else { "-" };
                    let value = stack.pop()?;
                    stack.push(format!("{sign}{value}"))?;
                }
                0x14 => stack.texts.last_mut()?.push('%'),
                0x15 => {
                    let value = stack.pop()?;
                    let text = format!("({}{value}{})", stack.open, stack.close);
                    stack.open.clear();
                    stack.close.clear();
                    stack.push(text)?;
                }
                0x16 => stack.push("")?,
                0x17 => {
                    let text = match self.version {
                        Version::Old => {
                            let count = tokens.u8()?;
                            tokens.narrow(count.into())?
                        }
                        Version::Xls => {
                            let count = tokens.u8()?;
                            tokens.text(count.into())?
                        }
                        Version::Xlsb => {
                            let count = tokens.len16()?;
                            tokens.wide(count)?
                        }
                    };
                    stack.push(quoted(&text))?;
                }
                0x18 if is_xlsb => {
                    if tokens.u8()? != 0x19 {
                        return None;
                    }
                    stack.push(self.table(&mut tokens)?)?;
                }
                0x19 => attribute(&mut tokens, &mut stack)?,
                0x1C => stack.push(error_name(tokens.u8()?))?,
                0x1D => stack.push(if tokens.u8()? == 0 { "FALSE" } else { "TRUE" })?,
                0x1E => stack.push(tokens.u16()?.to_string())?,
                0x1F => stack.push(format_number(tokens.f64()?))?,
                0x20 => {
                    tokens.skip(if is_xlsb { 14 } else { 7 })?;
                    stack.push(self.array(&mut extra)?)?;
                }
                0x21 => {
                    let own = function(tokens.u16()?)?;
                    stack.call(own.name, own.arguments?.into())?;
                }
                0x22 => {
                    let count = usize::from(tokens.u8()? & 0x7F);
                    let number = tokens.u16()?;
                    // The commands of old macro sheets have the highest bit.
                    if number & 0x8000 != 0 {
                        return None;
                    }
                    if number == NAMED {
                        let at = stack.texts.len().checked_sub(count)?;
                        let name = (count > 0).then(|| stack.texts.remove(at))?;
                        let blank = name.len() - name.trim_start().len();
                        stack.before.push_str(&name[..blank]);
                        stack.call(file_name(&name[blank..]), count - 1)?;
                    } else {
                        stack.call(function(number)?.name, count)?;
                    }
                }
                0x23 => {
                    let number = if is_old {
                        let number = tokens.u16()?.into();
                        tokens.skip(12)?;
                        number
                    } else {
                        tokens.u32()?
                    };
                    let number = if is_xlsb { number } else { number & 0xFFFF };
                    stack.push(self.names.name(number)?)?;
                }
                0x24 | 0x2C => {
                    let place = self.place(&mut tokens, cell, token == 0x2C, false)?;
                    stack.push(place)?;
                }
                0x25 | 0x2D => {
                    let place = self.place(&mut tokens, cell, token == 0x2D, true)?;
                    stack.push(place)?;
                }
                // The areas that the tokens after this one were found to cover.
                0x26 => {
                    tokens.skip(6)?;
                    let (count, size) = match self.version {
                        Version::Xlsb => (extra.len32()?, 16),
                        Version::Xls => (extra.len16()?, 8),
                        Version::Old => (extra.len16()?, 6),
                    };
                    extra.skip(count.checked_mul(size)?)?;
                }
                0x27 | 0x28 => tokens.skip(6)?,
                0x29 | 0x2E | 0x2F => tokens.skip(2)?,
                0x2A => {
                    self.place(&mut tokens, cell, false, false)?;
                    stack.push("#REF!")?;
                }
                0x2B => {
                    self.place(&mut tokens, cell, false, true)?;
                    stack.push("#REF!")?;
                }
                0x39 => {
                    let link = tokens.u16()?;
                    let name = if is_old {
                        tokens.skip(8)?;
                        let number = tokens.u16()?;
                        tokens.skip(12)?;
                        self.names.outer_name(link, number.into())
                    } else {
                        self.names.outer_name(link, tokens.u32()?)
                    };
                    stack.push(name?)?;
                }
                0x3A..=0x3D => {
                    let sheet = if is_old {
                        let link = tokens.i16()?;
                        tokens.skip(8)?;
                        self.names.old_sheet(link, tokens.u16()?, tokens.u16()?)
                    } else {
                        self.names.sheet(tokens.u16()?)
                    };
                    let is_area = token & 1 == 1;
                    let place = self.place(&mut tokens, cell, offsets == Offsets::All, is_area)?;
                    let text = match sheet {
                        Some(sheet) if token < 0x3C => format!("{sheet}!{place}"),
                        Some(sheet) => format!("{sheet}!#REF!"),
                        None => "#REF!".into(),
                    };
                    stack.push(text)?;
                }
                _ => return None,
            }
        }
        let text = stack.pop()?;
        (stack.texts.is_empty() && !text.trim().is_empty()).then(|| text.trim().to_owned())
    }

    /// Whether every cell of an area gives a shared formula the same references, so that its text
    /// can be moved from cell to cell. References that reach past an edge continue at the other one.
    pub fn moves_freely(&self, formula: Tokens<'_>, first: (u32, u32), last: (u32, u32)) -> bool {
        let shift = |formula: Option<String>| {
            formula.map(|f| {
                let by = |a: u32, b: u32| i64::from(a) - i64::from(b);
                let (rows, cols) = (by(last.0, first.0), by(last.1, first.1));
                crate::sheets::formula::rewrite::copy_shift(&f, rows, cols)
            })
        };
        let start = self.text(formula, first, Offsets::All);
        let end = self.text(formula, last, Offsets::All);
        end.is_some() && shift(start) == end
    }

    fn row(&self, bytes: &mut Bytes<'_>) -> Option<u32> {
        match self.version {
            Version::Xlsb => bytes.u32(),
            _ => bytes.u16().map(u32::from),
        }
    }

    /// A cell or an area, as text.
    fn place(
        &self,
        bytes: &mut Bytes<'_>,
        cell: (u32, u32),
        is_offset: bool,
        is_area: bool,
    ) -> Option<String> {
        let (rows, cols) = self.version.size();
        let mut top = self.row(bytes)?;
        let mut bottom = if is_area { self.row(bytes)? } else { top };
        let mut flags = [0u32; 2];
        let mut columns = [0u32; 2];
        for i in 0..if is_area { 2 } else { 1 } {
            if self.version == Version::Old {
                let row = if i == 0 { &mut top } else { &mut bottom };
                flags[i] = *row & 0xC000;
                *row &= 0x3FFF;
                columns[i] = bytes.u8()?.into();
            } else {
                let col = u32::from(bytes.u16()?);
                flags[i] = col & 0xC000;
                columns[i] = col & 0x3FFF;
            }
        }
        let corner = |row: u32, col: u32, flags: u32| {
            let is_row_relative = flags & 0x8000 != 0;
            let is_col_relative = flags & 0x4000 != 0;
            let place = |value: u32, start: u32, count: u32, is_relative: bool| {
                if is_offset && is_relative {
                    start.wrapping_add(value) & (count - 1)
                } else {
                    value.min(count - 1)
                }
            };
            Corner {
                row: place(row, cell.0, rows, is_row_relative),
                col: place(col, cell.1, cols, is_col_relative),
                is_row_relative,
                is_col_relative,
            }
        };
        let first = corner(top, columns[0], flags[0]);
        if !is_area {
            return Some(format!("{}{}", first.col_text(), first.row_text()));
        }
        let last = corner(bottom, columns[1], flags[1]);
        Some(if (first.row, last.row) == (0, rows - 1) {
            format!("{}:{}", first.col_text(), last.col_text())
        } else if (first.col, last.col) == (0, cols - 1) {
            format!("{}:{}", first.row_text(), last.row_text())
        } else {
            format!(
                "{}{}:{}{}",
                first.col_text(),
                first.row_text(),
                last.col_text(),
                last.row_text()
            )
        })
    }

    fn array(&self, extra: &mut Bytes<'_>) -> Option<String> {
        let (rows, cols) = match self.version {
            Version::Xlsb => (extra.len32()?, extra.len32()?),
            Version::Xls => {
                let cols = usize::from(extra.u8()?) + 1;
                (extra.len16()? + 1, cols)
            }
            Version::Old => {
                let cols = extra.u8()?;
                let cols = if cols == 0 { 256 } else { cols.into() };
                (extra.len16()?, cols)
            }
        };
        // Every value has two bytes or more.
        if rows == 0 || cols == 0 || rows.checked_mul(cols)? > extra.0.len() / 2 {
            return None;
        }
        let mut out = String::from("{");
        for row in 0..rows {
            for col in 0..cols {
                if col > 0 {
                    out.push(',');
                } else if row > 0 {
                    out.push(';');
                }
                out.push_str(&self.array_value(extra)?);
                if out.len() > MAX_TEXT {
                    return None;
                }
            }
        }
        out.push('}');
        Some(out)
    }

    fn array_value(&self, extra: &mut Bytes<'_>) -> Option<String> {
        if self.version == Version::Xlsb {
            return Some(match extra.u8()? {
                0 => format_number(extra.f64()?),
                1 => {
                    let count = extra.len16()?;
                    quoted(&extra.wide(count)?)
                }
                2 => boolean(extra.u8()?).into(),
                4 => {
                    let code = extra.u8()?;
                    extra.skip(3)?;
                    error_name(code).into()
                }
                _ => return None,
            });
        }
        let kind = extra.u8()?;
        if kind == 2 {
            return Some(quoted(&if self.version == Version::Old {
                let count = extra.u8()?;
                extra.narrow(count.into())?
            } else {
                extra.long_text()?
            }));
        }
        let mut value = Bytes(extra.take(8)?);
        Some(match kind {
            0 => "\"\"".into(),
            1 => format_number(value.f64()?),
            4 => boolean(value.u8()?).into(),
            16 => error_name(value.u8()?).into(),
            _ => return None,
        })
    }

    /// A reference to a table by the names of its columns.
    fn table(&self, tokens: &mut Bytes<'_>) -> Option<String> {
        tokens.skip(2)?;
        let flags = tokens.u16()?;
        let number = tokens.u32()?;
        let (first, last) = (tokens.len16()?, tokens.len16()?);
        if flags >> 12 & 1 != 0 {
            return Some("#REF!".into());
        }
        // The table is in another workbook.
        if flags >> 13 & 1 != 0 {
            return None;
        }
        let table = self.names.table(number)?;
        let rows: &[&str] = match flags >> 2 & 0x1F {
            0x00 => &[],
            0x01 => &["#All"],
            0x02 => &["#Headers"],
            0x04 => &["#Data"],
            0x06 => &["#Headers", "#Data"],
            0x08 => &["#Totals"],
            0x0C => &["#Data", "#Totals"],
            0x10 => &["#This Row"],
            _ => return None,
        };
        let column = |i: usize| Some(format!("[{}]", column_text(table.columns.get(i)?)));
        let columns = match flags & 3 {
            0 => None,
            1 => Some(column(first)?),
            2 => Some(format!("{}:{}", column(first)?, column(last)?)),
            _ => return None,
        };
        let mut parts: Vec<String> = rows.iter().map(|r| format!("[{r}]")).collect();
        parts.extend(columns);
        Some(match parts.as_slice() {
            [] => format!("{}[]", table.name),
            [one] if flags & 3 != 2 => format!("{}{one}", table.name),
            _ => format!("{}[{}]", table.name, parts.join(",")),
        })
    }
}

/// The name of a table's column in a formula, where some characters need a mark.
fn column_text(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(c, '[' | ']' | '#' | '\'') {
            out.push('\'');
        }
        out.push(c);
    }
    out
}

fn boolean(value: u8) -> &'static str {
    if value == 0 { "FALSE" } else { "TRUE" }
}

fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// Tokens that say how Excel should calculate or show the formula.
fn attribute(tokens: &mut Bytes<'_>, stack: &mut Stack) -> Option<()> {
    let kind = tokens.u8()?;
    if kind & 0x40 != 0 {
        let place = tokens.u8()?;
        let count = tokens.u8()?;
        let (target, blank) = match place {
            0 | 6 => (&mut stack.before, " "),
            1 => (&mut stack.before, "\n"),
            2 => (&mut stack.open, " "),
            3 => (&mut stack.open, "\n"),
            4 => (&mut stack.close, " "),
            5 => (&mut stack.close, "\n"),
            _ => return Some(()),
        };
        if target.len() < MAX_TEXT {
            target.push_str(&blank.repeat(count.into()));
        }
        return Some(());
    }
    let count = tokens.len16()?;
    if kind & 0x04 != 0 {
        // Where the parts of CHOOSE start.
        return tokens.skip(2 * (count + 1));
    }
    if kind & 0x10 != 0 {
        return stack.call("SUM", 1);
    }
    Some(())
}

impl Corner {
    fn col_text(&self) -> String {
        let mark = if self.is_col_relative { "" } else { "$" };
        format!("{mark}{}", col_name(self.col))
    }

    fn row_text(&self) -> String {
        let mark = if self.is_row_relative { "" } else { "$" };
        format!("{mark}{}", self.row + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Known(TableName);

    impl Names for Known {
        fn sheet(&self, link: u16) -> Option<String> {
            ["Data", "'My sheet'"]
                .get(usize::from(link))
                .map(|s| (*s).to_owned())
        }

        fn name(&self, number: u32) -> Option<String> {
            (number == 1).then(|| "Rate".into())
        }

        fn outer_name(&self, _link: u16, number: u32) -> Option<String> {
            (number == 1).then(|| "_xlfn.IFERROR".into())
        }

        fn table(&self, number: u32) -> Option<&TableName> {
            (number == 1).then_some(&self.0)
        }
    }

    fn known() -> Known {
        Known(TableName {
            name: "Sales".into(),
            columns: vec!["City".into(), "Net [EUR]".into()],
        })
    }

    fn text(version: Version, tokens: &[u8], extra: &[u8]) -> Option<String> {
        let names = known();
        let formulas = Formulas {
            version,
            names: &names,
        };
        formulas.text(Tokens { tokens, extra }, (4, 2), Offsets::Marked)
    }

    #[test]
    fn tokens_become_text_in_the_order_of_reading() {
        let xls = |tokens: &[u8]| text(Version::Xls, tokens, &[]);
        // (A1+$B$2)*-3%
        let sum = [
            0x44, 0, 0, 0, 0xC0, 0x44, 1, 0, 1, 0, 3, 0x15, 0x1E, 3, 0, 0x14, 0x13, 5,
        ];
        assert_eq!(xls(&sum).as_deref(), Some("(A1+$B$2)*-3%"));
        // Text with a quotation mark, joined with a name.
        let joined = [0x17, 2, 0, b'a', b'"', 0x43, 1, 0, 0, 0, 8];
        assert_eq!(xls(&joined).as_deref(), Some("\"a\"\"\"&Rate"));
        // A sum over another sheet, and a function that newer versions added.
        let area = [0x3B, 1, 0, 0, 0, 0xFF, 0xFF, 1, 0xC0, 1, 0xC0];
        let sum = [&area[..], &[0x19, 0x10, 0, 0]].concat();
        assert_eq!(xls(&sum).as_deref(), Some("SUM('My sheet'!B:B)"));
        let newer = [
            &[0x39, 0, 0, 1, 0, 0, 0][..],
            &[0x43, 1, 0, 0, 0, 0x1D, 1, 0x42, 3, 255, 0],
        ]
        .concat();
        assert_eq!(xls(&newer).as_deref(), Some("IFERROR(Rate,TRUE)"));
    }

    #[test]
    fn references_of_the_same_kind_differ_by_version() {
        // The cell above the one with the formula, which is C5.
        let xls = [0x4C, 0xFF, 0xFF, 0, 0xC0];
        assert_eq!(text(Version::Xls, &xls, &[]).as_deref(), Some("C4"));
        let xlsb = [0x4C, 0xFF, 0xFF, 0x0F, 0, 0, 0xC0];
        assert_eq!(text(Version::Xlsb, &xlsb, &[]).as_deref(), Some("C4"));
        let old = [0x44, 4, 0xC0, 2];
        assert_eq!(text(Version::Old, &old, &[]).as_deref(), Some("C5"));
    }

    #[test]
    fn arrays_and_tables_are_spelled_out() {
        let numbers = |first: f64, second: f64| {
            let value = |n: f64| [&[1][..], &n.to_le_bytes()].concat();
            [value(first), value(second)].concat()
        };
        let extra = [&[1, 0, 0][..], &numbers(1.0, 2.5)].concat();
        let tokens = [0x60, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            text(Version::Xls, &tokens, &extra).as_deref(),
            Some("{1,2.5}")
        );
        // An array that says it is much larger than the file.
        assert_eq!(text(Version::Xls, &tokens, &[255, 255, 255, 1]), None);
        let table = |flags: u8, column: u8| {
            let tokens = [0x18, 0x19, 0, 0, flags, 0, 1, 0, 0, 0, column, 0, column, 0];
            text(Version::Xlsb, &tokens, &[])
        };
        assert_eq!(table(1, 0).as_deref(), Some("Sales[City]"));
        assert_eq!(table(1, 1).as_deref(), Some("Sales[Net '[EUR']]"));
        assert_eq!(
            table(0x10 << 2 | 1, 0).as_deref(),
            Some("Sales[[#This Row],[City]]")
        );
        assert_eq!(table(1, 2), None);
    }

    #[test]
    fn formulas_that_grow_without_end_are_given_up() {
        // Each token doubles nothing but adds to the text, far more often than Excel allows.
        let mut tokens = vec![0x1E, 1, 0];
        for _ in 0..40_000 {
            tokens.extend([0x1E, 1, 0, 3]);
        }
        assert_eq!(text(Version::Xls, &tokens, &[]), None);
        assert_eq!(text(Version::Xls, &vec![0x16; 10_000], &[]), None);
        assert_eq!(text(Version::Xls, &[], &[]), None);
    }

    #[test]
    fn random_tokens_never_stop_the_reader() {
        let mut state = 7u32;
        let mut byte = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) as u8
        };
        for round in 0..30_000 {
            let tokens: Vec<u8> = (0..round % 60)
                .map(|_| {
                    if byte() % 3 == 0 {
                        byte() % 0x7E
                    } else {
                        byte() % 0x40
                    }
                })
                .collect();
            let extra: Vec<u8> = (0..24).map(|_| byte() % 5).collect();
            for version in [Version::Old, Version::Xls, Version::Xlsb] {
                let _ = text(version, &tokens, &extra);
            }
        }
    }
}
