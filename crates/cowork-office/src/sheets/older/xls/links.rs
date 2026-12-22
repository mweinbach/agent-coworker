//! What formulas of an .xls refer to by number: sheets, names, other workbooks, and programs.

use super::globals::Text;
use super::records::Record;
use crate::sheets::model::Area;
use crate::sheets::older::bytes::{Bytes, error_name};
use crate::sheets::older::formula::{Formulas, Offsets, Tokens, Version};
pub use crate::sheets::older::names::Links;
use crate::sheets::older::names::{Name, Source};
use crate::sheets::older::outside::{Item, Known, Outside, OutsideName, read_place};

/// The names that Excel has built in, by their number.
pub const BUILT_IN: [&str; 14] = [
    "Consolidate_Area",
    "Auto_Open",
    "Auto_Close",
    "Extract",
    "Database",
    "Criteria",
    "Print_Area",
    "Print_Titles",
    "Recorder",
    "Data_Form",
    "Auto_Activate",
    "Auto_Deactivate",
    "Sheet_Title",
    "_FilterDatabase",
];

impl Links {
    pub fn read_book(&mut self, record: Record<'_>) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(&joined);
        let sheets = b.len16()?;
        let count = b.u16()?;
        let source = match count {
            0x0401 => Source::Own,
            0x3A01 => Source::AddIn,
            _ => {
                let path = b.text(count.into())?;
                if let Some((program, topic)) = path.split_once('\u{3}').filter(|_| sheets == 0) {
                    Source::Outside(Outside::Program {
                        service: program.trim_start_matches('\u{1}').to_owned(),
                        topic: topic.to_owned(),
                        items: Vec::new(),
                    })
                } else if path == "\0" || path == " " {
                    Source::Unused
                } else {
                    let names = (0..sheets).map_while(|_| b.long_text()).collect();
                    Source::Outside(Outside::Book {
                        address: address(&path),
                        sheets: names,
                        names: Vec::new(),
                        cells: Vec::new(),
                    })
                }
            }
        };
        self.add(source);
        Some(())
    }

    pub fn read_places(&mut self, record: Record<'_>) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(&joined);
        b.skip(2)?;
        while let Some(book) = b.len16() {
            self.places.push((book, b.i16()?.into(), b.i16()?.into()));
        }
        Some(())
    }

    /// Before Excel 97 each sheet that formulas refer to has its own record.
    pub fn read_old_place(&mut self, record: Record<'_>, text: &Text) -> Option<()> {
        let mut b = record.bytes();
        let count = b.u8()?;
        let place = match b.0.first() {
            // A sheet of this workbook, whose number the formula has.
            Some(2 | 3) => {
                self.add(Source::Own);
                (self.books.len() - 1, -1, -1)
            }
            Some(b':') => {
                self.add(Source::AddIn);
                (self.books.len() - 1, -1, -1)
            }
            _ => {
                let path = text.read(&mut b, count.into())?;
                let (path, sheet) = match path.rsplit_once(']') {
                    Some((path, sheet)) => (path.replacen('[', "", 1), sheet.to_owned()),
                    None => (path, String::new()),
                };
                let own = address(&path);
                let known = self.books.iter().position(|b| {
                    matches!(&b.source, Source::Outside(Outside::Book { address, .. }) if *address == own)
                });
                let book = known.unwrap_or_else(|| {
                    self.add(Source::Outside(Outside::Book {
                        address: own,
                        sheets: Vec::new(),
                        names: Vec::new(),
                        cells: Vec::new(),
                    }));
                    self.books.len() - 1
                });
                let mut at = -1;
                if let Source::Outside(Outside::Book { sheets, .. }) = &mut self.books[book].source
                    && !sheet.is_empty()
                {
                    let known = sheets.iter().position(|s| *s == sheet);
                    let index = known.unwrap_or_else(|| {
                        sheets.push(sheet);
                        sheets.len() - 1
                    });
                    at = i32::try_from(index).unwrap_or(-1);
                }
                (book, at, at)
            }
        };
        self.places.push(place);
        self.known_sheet = place.0;
        Some(())
    }

    /// A name or an item of the book that was read last.
    pub fn read_outer_name(&mut self, record: Record<'_>, text: &Text) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(&joined);
        let flags = b.u16()?;
        let sheet = b.len16()?;
        b.skip(2)?;
        let count = b.u8()?;
        let name = text.read(&mut b, count.into())?;
        let last = if text.is_old() {
            self.known_sheet
        } else {
            self.books.len().checked_sub(1)?
        };
        let book = self.books.get_mut(last)?;
        let name = match name.chars().next().and_then(|c| BUILT_IN.get(c as usize)) {
            Some(built_in) if flags & 1 != 0 => format!("_xlnm.{built_in}"),
            _ => name,
        };
        match &mut book.source {
            Source::Outside(Outside::Book { names, sheets, .. }) => {
                let formula = if text.is_old() {
                    None
                } else {
                    b.skip(2).and_then(|()| read_place(&mut b, sheets))
                };
                names.push(OutsideName {
                    name: name.clone(),
                    formula,
                    sheet: sheet.checked_sub(1),
                });
            }
            Source::Outside(Outside::Program { items, .. }) => {
                let mut item = Item {
                    name: name.clone(),
                    is_ole: flags & 8 != 0,
                    updates: flags & 2 != 0,
                    is_picture: flags & 4 != 0,
                    ..Item::default()
                };
                if let (Some(cols), Some(rows)) = (b.u8(), b.u16()) {
                    item.cols = usize::from(cols) + 1;
                    item.rows = usize::from(rows) + 1;
                    let count = item.cols * item.rows;
                    item.values = std::iter::from_fn(|| known(&mut b)).take(count).collect();
                    if item.values.len() < count {
                        item.values.clear();
                    }
                }
                items.push(item);
            }
            _ => {}
        }
        book.names.push(name);
        Some(())
    }

    /// Which sheet of another workbook the values after this record are from.
    pub fn read_known_sheet(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.bytes();
        b.skip(2)?;
        self.known_sheet = b.len16().unwrap_or(0);
        Some(())
    }

    /// A row of values that another workbook had last.
    pub fn read_known_cells(&mut self, record: Record<'_>) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(&joined);
        let (last, first) = (b.u8()?, b.u8()?);
        let row = b.u16()?;
        let Source::Outside(Outside::Book { cells, .. }) = &mut self.books.last_mut()?.source
        else {
            return None;
        };
        for col in first..=last {
            let value = known(&mut b)?;
            cells.push((self.known_sheet, row.into(), col.into(), value));
        }
        Some(())
    }

    pub fn read_name(&mut self, record: Record<'_>, text: &Text) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(&joined);
        let flags = b.u16()?;
        let key = b.u8()?;
        let count = b.u8()?;
        let formula_size = b.len16()?;
        b.skip(2)?;
        let sheet = b.len16()?;
        b.skip(4)?;
        let mut name = text.read(&mut b, count.into())?;
        if flags & 0x20 != 0
            && let Some(own) = name.chars().next().and_then(|c| BUILT_IN.get(c as usize))
        {
            name = format!("_xlnm.{own}");
        }
        self.names.push(Name {
            flags,
            key,
            sheet,
            name,
            formula: b.0.to_vec(),
            formula_size,
            comment: None,
        });
        Some(())
    }

    pub fn read_comment(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.newer();
        let (name, comment) = (b.len16()?, b.len16()?);
        let name = b.text(name)?;
        let own = self.names.iter_mut().rev().find(|n| n.name == name)?;
        own.comment = Some(b.text(comment)?).filter(|c| !c.is_empty());
        Some(())
    }
}

impl Links {
    /// Where the filter of a sheet is, which the workbook has as a hidden name.
    pub fn filter_area(&self, sheet: usize, version: Version) -> Option<Area> {
        let name = self
            .names
            .iter()
            .find(|n| n.sheet == sheet + 1 && n.name == "_xlnm._FilterDatabase")?;
        let size = name.formula_size.min(name.formula.len());
        let (tokens, extra) = name.formula.split_at(size);
        let formulas = Formulas {
            version,
            names: self,
        };
        let text = formulas.text(Tokens { tokens, extra }, (0, 0), Offsets::All)?;
        Area::parse(&text.rsplit('!').next()?.replace('$', ""))
    }
}

/// A value as lists of them have it, with its kind in front.
fn known(b: &mut Bytes<'_>) -> Option<Known> {
    let kind = b.u8()?;
    if kind == 2 {
        return b.long_text().map(Known::Text);
    }
    let mut value = Bytes(b.take(8)?);
    Some(match kind {
        1 => Known::Number(value.f64()?),
        4 => Known::Bool(value.u8()? != 0),
        16 => Known::Error(error_name(value.u8()?)),
        _ => Known::Empty,
    })
}

/// The address of another workbook, from the marks that an .xls has for parts of a path.
pub fn address(path: &str) -> String {
    let mut out = String::new();
    let mut chars = path.strip_prefix('\u{1}').unwrap_or(path).chars();
    let mut is_full = false;
    while let Some(c) = chars.next() {
        match c {
            '\u{1}' => {
                is_full = true;
                match chars.next() {
                    Some('@') => out.push_str("\\\\"),
                    Some(drive) => {
                        out.push(drive);
                        out.push_str(":\\");
                    }
                    None => {}
                }
            }
            '\u{2}' => {
                is_full = true;
                out.push('\\');
            }
            '\u{3}' => out.push(if is_full { '\\' } else { '/' }),
            '\u{4}' => out.push_str("../"),
            // An address on the web follows as it is, after its length.
            '\u{5}' => {
                chars.next();
                return escaped(chars.as_str());
            }
            // Folders of Excel itself, wherever they are.
            '\u{6}'..='\u{8}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    let out = escaped(&out);
    if is_full {
        format!("file:///{out}")
    } else {
        out
    }
}

fn escaped(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        match c {
            ' ' => out.push_str("%20"),
            '%' if !path.contains("://") => out.push_str("%25"),
            '#' if !path.contains("://") => out.push_str("%23"),
            c => out.push(c),
        }
    }
    out
}

/// Reads the values of another workbook that follow its record.
pub fn is_link(kind: u16) -> bool {
    matches!(kind, 0x17 | 0x18 | 0x23 | 0x59 | 0x5A | 0x1AE | 0x894)
}

impl Links {
    /// Reads one of the records that [`is_link`] names.
    pub fn read(&mut self, record: Record<'_>, text: &Text) -> Option<()> {
        match record.kind {
            0x17 if text.is_old() => self.read_old_place(record, text),
            0x17 => self.read_places(record),
            0x18 => self.read_name(record, text),
            0x23 => self.read_outer_name(record, text),
            0x59 => self.read_known_sheet(record),
            0x5A => self.read_known_cells(record),
            0x1AE => self.read_book(record),
            _ => self.read_comment(record),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_spelled_out() {
        for (path, expected) in [
            (
                "\u{1}\u{1}CMy Files\u{3}Book 1.xls",
                "file:///C:\\My%20Files\\Book%201.xls",
            ),
            (
                "\u{1}\u{1}@server\u{3}share\u{3}a.xls",
                "file:///\\\\server\\share\\a.xls",
            ),
            ("\u{1}Book.xls", "Book.xls"),
            ("\u{1}\u{4}up\u{3}Book.xls", "../up/Book.xls"),
            (
                "\u{1}\u{5}\u{14}http://a.example/b.xls",
                "http://a.example/b.xls",
            ),
        ] {
            assert_eq!(address(path), expected);
        }
    }
}
