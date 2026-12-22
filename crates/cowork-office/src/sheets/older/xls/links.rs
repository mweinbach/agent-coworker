//! What formulas of an .xls refer to by number: sheets, names, other workbooks, and programs.

use super::globals::Text;
use super::records::Record;
use crate::sheets::model::{Area, cell_name};
use crate::sheets::older::book::{Book, Links as Connections, counted};
use crate::sheets::older::bytes::{Bytes, error_name};
use crate::sheets::older::formula::{Formulas, Names, Offsets, Tokens, Version, sheet_prefix};
use crate::sheets::older::outside::{Item, Known, Outside, OutsideName};
use crate::sheets::xml::Element;

/// More links to other files than this are left out.
const MAX_OUTSIDE: usize = 1_000;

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

enum Source {
    /// This workbook.
    Own,
    /// Functions that an add-in brings, which formulas name without saying where they are from.
    AddIn,
    Outside(Outside),
    Unused,
}

struct Linked {
    source: Source,
    /// The number that formulas have for it, counted from one.
    number: usize,
    names: Vec<String>,
}

pub struct Name {
    flags: u16,
    key: u8,
    /// The sheet it belongs to, counted from one.
    sheet: usize,
    pub name: String,
    formula: Vec<u8>,
    formula_size: usize,
    comment: Option<String>,
}

#[derive(Default)]
pub struct Links {
    books: Vec<Linked>,
    places: Vec<(usize, i16, i16)>,
    /// The names of all sheets. None for one that the new workbook leaves out.
    pub sheets: Vec<Option<String>>,
    pub names: Vec<Name>,
    outside: usize,
    /// The sheet that the values after it come from.
    known_sheet: usize,
    pub is_cut: bool,
}

impl Links {
    fn add(&mut self, source: Source) {
        let mut source = source;
        let mut number = 0;
        if matches!(source, Source::Outside(_)) {
            if self.outside < MAX_OUTSIDE {
                self.outside += 1;
                number = self.outside;
            } else {
                self.is_cut = true;
                source = Source::Unused;
            }
        }
        self.books.push(Linked {
            source,
            number,
            names: Vec::new(),
        });
    }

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
            self.places.push((book, b.i16()?, b.i16()?));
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
                    at = i16::try_from(index).unwrap_or(-1);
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
                    outside_formula(&mut b, sheets)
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

    /// Writes the names of the workbook. `places` has the new number of each sheet.
    pub fn write_names(&self, book: &mut Book, version: Version, places: &[Option<usize>]) {
        let formulas = Formulas {
            version,
            names: self,
        };
        let mut unread = 0;
        for name in &self.names {
            // Functions that are newer than the file are names in it, and functions of macros too.
            if name.formula_size == 0 || name.name.starts_with("_xlfn.") {
                continue;
            }
            let sheet = match name.sheet.checked_sub(1) {
                None => None,
                Some(sheet) => match places.get(sheet) {
                    Some(Some(place)) => Some(*place),
                    _ => continue,
                },
            };
            let size = name.formula_size.min(name.formula.len());
            let (tokens, extra) = name.formula.split_at(size);
            let tokens = Tokens { tokens, extra };
            let Some(text) = formulas.text(tokens, (0, 0), Offsets::All) else {
                unread += 1;
                continue;
            };
            let mut e = Element::new("definedName").with("name", &name.name);
            if let Some(sheet) = sheet {
                e.set_attr("localSheetId", &sheet.to_string());
            }
            if let Some(comment) = &name.comment {
                e.set_attr("comment", comment);
            }
            let is_macro = name.flags & 8 != 0;
            for (bit, attribute, is_known) in [
                (0, "hidden", true),
                (1, "function", is_macro),
                (2, "vbProcedure", is_macro),
                (13, "publishToServer", true),
                (14, "workbookParameter", true),
            ] {
                if is_known && name.flags >> bit & 1 != 0 {
                    e.set_attr(attribute, "1");
                }
            }
            if is_macro && name.key.is_ascii_alphabetic() {
                e.set_attr("shortcutKey", &char::from(name.key).to_string());
            }
            book.names.push(e.with_text(&text));
        }
        if unread > 0 {
            book.note(format!(
                "{} could not be read, so the new file does not have what is missing.",
                counted(unread, "defined name")
            ));
        }
    }

    /// Writes the other workbooks and programs that formulas use.
    pub fn write_outside(&mut self, book: &mut Book) {
        for linked in &mut self.books {
            if let Source::Outside(outside) = &mut linked.source {
                if let Outside::Book { cells, .. } = outside {
                    cells.sort_by_key(|c| (c.0, c.1, c.2));
                    cells.dedup_by_key(|c| (c.0, c.1, c.2));
                }
                let mut links = Connections::default();
                let e = outside.element(&mut links);
                book.add_outside(e, &links);
            }
        }
        if self.is_cut {
            book.note(format!(
                "Only the first {MAX_OUTSIDE} links to other files are kept."
            ));
        }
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

impl Names for Links {
    fn sheet(&self, link: u16) -> Option<String> {
        let (book, first, last) = *self.places.get(usize::from(link))?;
        let first = usize::try_from(first).ok()?;
        let last = usize::try_from(last).unwrap_or(first);
        let linked = self.books.get(book)?;
        match &linked.source {
            Source::Own => {
                let name = |i: usize| self.sheets.get(i)?.as_deref();
                Some(sheet_prefix(None, name(first)?, Some(name(last)?)))
            }
            Source::Outside(Outside::Book { sheets, .. }) => {
                let last = sheets.get(last).map(String::as_str);
                Some(sheet_prefix(Some(linked.number), sheets.get(first)?, last))
            }
            _ => None,
        }
    }

    fn old_sheet(&self, link: i16, first: u16, last: u16) -> Option<String> {
        if let Some(outer) = u16::try_from(link).ok().filter(|l| *l > 0) {
            return self.sheet(outer - 1);
        }
        let name = |i: u16| self.sheets.get(usize::from(i))?.as_deref();
        Some(sheet_prefix(None, name(first)?, Some(name(last)?)))
    }

    fn name(&self, number: u32) -> Option<String> {
        let index = (number as usize).checked_sub(1)?;
        self.names.get(index).map(|n| n.name.clone())
    }

    fn outer_name(&self, link: u16, number: u32) -> Option<String> {
        let (book, sheet, _) = *self.places.get(usize::from(link))?;
        let linked = self.books.get(book)?;
        let index = (number as usize).checked_sub(1)?;
        match &linked.source {
            Source::Own => {
                let name = self.name(number)?;
                let own = usize::try_from(sheet).ok().and_then(|s| self.sheets.get(s));
                Some(match own {
                    Some(Some(sheet)) => format!("{}!{name}", sheet_prefix(None, sheet, None)),
                    _ => name,
                })
            }
            Source::AddIn => linked.names.get(index).cloned(),
            Source::Outside(Outside::Program { .. }) => {
                let name = linked.names.get(index)?.replace('\'', "''");
                Some(format!("[{}]!'{name}'", linked.number))
            }
            Source::Outside(_) => Some(format!("[{}]!{}", linked.number, linked.names.get(index)?)),
            Source::Unused => None,
        }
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

/// What a name in another workbook stands for, when that is a cell or an area.
fn outside_formula(b: &mut Bytes<'_>, sheets: &[String]) -> Option<String> {
    b.skip(2)?;
    let is_area = match b.u8()? {
        0x3A => false,
        0x3B => true,
        _ => return None,
    };
    let (first, last) = (b.len16()?, b.len16()?);
    let sheet = sheet_prefix(
        None,
        sheets.get(first)?,
        sheets.get(last).map(String::as_str),
    );
    let top = b.u16()?;
    let bottom = if is_area { b.u16()? } else { top };
    let left = b.u16()? & 0xFF;
    let right = if is_area { b.u16()? & 0xFF } else { left };
    let place = |row: u16, col: u16| {
        let name = cell_name(row.into(), col.into());
        let digits = name.find(|c: char| c.is_ascii_digit()).unwrap_or(0);
        format!("${}${}", &name[..digits], &name[digits..])
    };
    let mut text = format!("{sheet}!{}", place(top, left));
    if is_area {
        text = format!("{text}:{}", place(bottom, right));
    }
    Some(text)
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
