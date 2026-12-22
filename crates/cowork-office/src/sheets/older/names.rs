//! What the formulas of binary workbooks refer to by number: sheets, names, tables, other workbooks,
//! and programs.

use std::collections::HashMap;

use super::book::{Book, Links as Connections, counted};
use super::formula::{Formulas, Names, Offsets, TableName, Tokens, Version, sheet_prefix};
use super::outside::Outside;
use crate::sheets::xml::Element;

/// More links to other files than this are left out.
const MAX_OUTSIDE: usize = 1_000;

pub enum Source {
    /// This workbook.
    Own,
    /// Functions that an add-in brings, which formulas name without saying where they are from.
    AddIn,
    Outside(Outside),
    Unused,
}

pub struct Linked {
    pub source: Source,
    /// The number that formulas have for it, counted from one.
    number: usize,
    pub names: Vec<String>,
}

pub struct Name {
    /// As an .xls has them.
    pub flags: u16,
    /// The key that starts a macro.
    pub key: u8,
    /// The sheet it belongs to, counted from one.
    pub sheet: usize,
    pub name: String,
    /// The tokens, and then the values of its arrays.
    pub formula: Vec<u8>,
    pub formula_size: usize,
    pub comment: Option<String>,
}

/// The numbers that formulas have for things in this workbook and in others.
#[derive(Default)]
pub struct Links {
    pub books: Vec<Linked>,
    /// What formulas name by number: a book, and its first and last sheet.
    pub places: Vec<(usize, i32, i32)>,
    /// The names of all sheets. None for one that the new workbook leaves out.
    pub sheets: Vec<Option<String>>,
    pub names: Vec<Name>,
    outside: usize,
    /// The sheet that the values after it come from.
    pub known_sheet: usize,
    is_cut: bool,
    /// The tables that formulas can name, by their number.
    pub tables: HashMap<u32, TableName>,
}

impl Links {
    pub fn add(&mut self, source: Source) {
        self.books.push(Linked {
            source: Source::Unused,
            number: 0,
            names: Vec::new(),
        });
        match source {
            Source::Outside(outside) => {
                self.set_outside(self.books.len() - 1, outside, Vec::new());
            }
            source => {
                if let Some(book) = self.books.last_mut() {
                    book.source = source;
                }
            }
        }
    }

    /// Fills the place of a book or program that was added before.
    pub fn set_outside(&mut self, index: usize, outside: Outside, names: Vec<String>) {
        if self.outside >= MAX_OUTSIDE {
            self.is_cut = true;
            return;
        }
        if let Some(book) = self.books.get_mut(index) {
            self.outside += 1;
            *book = Linked {
                source: Source::Outside(outside),
                number: self.outside,
                names,
            };
        }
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
                "What could not be read is left out: {}.",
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
            // Some workbooks have a list of their own names for this.
            Source::Own if !linked.names.is_empty() => linked.names.get(index).cloned(),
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

    fn table(&self, number: u32) -> Option<&TableName> {
        self.tables.get(&number)
    }
}
