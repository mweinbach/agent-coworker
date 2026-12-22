//! The workbook part of an .xlsb, and the texts that all sheets share.

use super::looks::RawLooks;
use super::records::{Record, Records, maybe_text, read_area, read_formula, text};
use crate::sheets::older::book::Book;
use crate::sheets::older::bytes::Bytes;
use crate::sheets::older::formula::TableName;
use crate::sheets::older::names::{Links, Name, Source};
use crate::sheets::older::notes::Note;
use crate::sheets::older::texts::{reading_aid, rich_text, split_looks};
use crate::sheets::package::Package;
use crate::sheets::xml::Element;

const MAX_WINDOWS: usize = 16;

pub struct Entry {
    pub state: u32,
    /// The connection to the part with the sheet.
    pub link: Option<String>,
    pub name: String,
}

#[derive(Default)]
pub struct Globals {
    pub looks: RawLooks,
    pub links: Links,
    pub string_count: usize,
    pub sheets: Vec<Entry>,
    /// The connections to parts for other workbooks, with the place of each in the links.
    pub outside: Vec<(usize, String)>,
    /// The windows with their settings.
    pub windows: Vec<Element>,
}

impl Globals {
    pub fn read(part: &[u8], book: &mut Book) -> Self {
        let mut own = Self::default();
        for record in Records::new(part) {
            let _ = own.record(record, book);
        }
        own
    }

    fn record(&mut self, record: Record<'_>, book: &mut Book) -> Option<()> {
        let mut b = record.bytes();
        match record.kind {
            0x99 => read_properties(&mut b, &mut book.properties)?,
            0x9C => {
                let state = b.u32()?;
                b.skip(4)?;
                self.sheets.push(Entry {
                    state,
                    link: maybe_text(&mut b)?,
                    name: text(&mut b)?,
                });
            }
            0x9E if self.windows.len() < MAX_WINDOWS => {
                self.windows.push(read_window(&mut b)?);
            }
            0x9D => read_calculation(&mut b, book)?,
            0x27 => self.links.names.push(read_name(&mut b)?),
            0x163 => {
                let link = text(&mut b)?;
                self.outside.push((self.links.books.len(), link));
                self.links.add(Source::Unused);
            }
            0x165 | 0x166 => self.links.add(Source::Own),
            0x29B => self.links.add(Source::AddIn),
            0x169 => self.links.books.last_mut()?.names.push(text(&mut b)?),
            0x16A => {
                b.skip(4)?;
                while let Some(book) = b.len32() {
                    self.links.places.push((book, b.i32()?, b.i32()?));
                }
            }
            0x216 => {
                let password = b.u16()?;
                b.skip(2)?;
                let mut e = protection(b.u16()?)?;
                if password != 0 {
                    e.set_attr("workbookPassword", &format!("{password:04X}"));
                }
                book.settings.push(e);
            }
            0x2A5 => {
                let spins = b.u32()?;
                b.skip(4)?;
                let mut e = protection(b.u16()?)?;
                read_password(&mut b, spins, "workbook", &mut e)?;
                book.settings.push(e);
            }
            0x224 => {
                let (is_advised, password) = (b.u16()? != 0, b.u16()?);
                let mut e = Element::new("fileSharing");
                if is_advised {
                    e.set_attr("readOnlyRecommended", "1");
                }
                if let Some(user) = maybe_text(&mut b)?.filter(|u| !u.is_empty()) {
                    e.set_attr("userName", &user);
                }
                if password != 0 {
                    e.set_attr("reservationPassword", &format!("{password:04X}"));
                }
                if is_advised || password != 0 {
                    book.settings.push(e);
                }
            }
            _ => {}
        }
        Some(())
    }

    /// Reads the texts that cells refer to by number.
    pub fn read_strings(&mut self, part: &[u8], book: &mut Book) {
        for record in Records::new(part).filter(|r| r.kind == 0x13) {
            // The place of a damaged text is kept.
            match self.rich(&mut record.bytes(), "si").unwrap_or_default() {
                Rich::Plain(text) => book.strings.add(&text),
                Rich::Parts(item) => book.strings.add_element(&item),
            }
        }
        self.string_count = book.strings.count();
    }

    /// Text that can have several looks.
    pub fn rich(&self, b: &mut Bytes<'_>, name: &str) -> Option<Rich> {
        let (own, looks, sounds) = self.read_rich(b)?;
        if looks.is_empty() && sounds.is_none() {
            return Some(Rich::Plain(own));
        }
        let mut item = rich_text(name, &split_looks(&own, looks));
        sounds.into_iter().flatten().for_each(|s| item.push(s));
        Some(Rich::Parts(item))
    }

    fn read_rich(&self, b: &mut Bytes<'_>) -> Option<RichParts> {
        let flags = b.u8()?;
        let own = text(b)?;
        let mut looks = Vec::new();
        if flags & 1 != 0 {
            let count = b.u32()?;
            for _ in 0..count {
                let (at, font) = (b.len16()?, b.len16()?);
                let font = self.looks.fonts.get(font);
                looks.push((at, font.map(|f| f.element("rPr", "rFont"))));
            }
        }
        let sounds = if flags & 2 != 0 { read_sounds(b) } else { None };
        Some((own, looks, sounds))
    }

    /// Reads the part with the notes of a sheet.
    pub fn read_notes(&self, part: &[u8]) -> Vec<Note> {
        let mut authors = Vec::new();
        let mut notes: Vec<Note> = Vec::new();
        for record in Records::new(part) {
            let b = &mut record.bytes();
            match record.kind {
                632 => authors.push(text(b).unwrap_or_default()),
                635 => {
                    let author = b.len32().and_then(|i| authors.get(i));
                    let author = author.cloned().unwrap_or_default();
                    if let Some(area) = read_area(b) {
                        notes.push(Note {
                            row: area.top,
                            col: area.left,
                            author,
                            ..Note::default()
                        });
                    }
                }
                637 => {
                    if let (Some(note), Some((own, looks, _))) =
                        (notes.last_mut(), self.read_rich(b))
                    {
                        note.text = split_looks(&own, looks);
                    }
                }
                _ => {}
            }
        }
        notes
    }

    /// Learns the names of all tables, which formulas of other sheets can use.
    pub fn read_tables(&mut self, package: &mut Package<'_>) -> Result<(), String> {
        for part in package.part_names() {
            let is_table = part.starts_with("xl/tables/") && part.ends_with(".bin");
            let Some(content) = is_table
                .then(|| package.bytes(&part))
                .transpose()?
                .flatten()
            else {
                continue;
            };
            let mut own = None;
            for record in Records::new(&content) {
                match record.kind {
                    0x157 => own = super::lists::table_name(&mut record.bytes()),
                    0x15B => {
                        if let Some((_, table)) = &mut own {
                            let name = super::lists::column_name(&mut record.bytes());
                            table.columns.push(name.unwrap_or_default());
                        }
                    }
                    _ => {}
                }
            }
            if let Some((id, table)) = own {
                let table: TableName = table;
                self.links.tables.insert(id, table);
            }
        }
        Ok(())
    }
}

/// A text, the places where its looks change, and how it is read aloud.
type RichParts = (String, Vec<(usize, Option<Element>)>, Option<Vec<Element>>);

pub enum Rich {
    Plain(String),
    Parts(Element),
}

impl Default for Rich {
    fn default() -> Self {
        Self::Plain(String::new())
    }
}

fn read_sounds(b: &mut Bytes<'_>) -> Option<Vec<Element>> {
    let sounds = text(b)?;
    let count = b.u32()?;
    let mut runs = Vec::new();
    let (mut font, mut flags) = (0, 0);
    for _ in 0..count {
        runs.push((b.len16()?, b.len16()?, b.len16()?));
        font = b.len16()?;
        flags = b.u16()?;
    }
    reading_aid(&sounds, &runs, font, flags)
}

fn read_properties(b: &mut Bytes<'_>, e: &mut Element) -> Option<()> {
    let flags = b.u32()?;
    let version = b.u32()?;
    for (bit, name) in [
        (0, "date1904"),
        (3, "filterPrivacy"),
        (5, "showInkAnnotation"),
        (6, "backupFile"),
        (10, "hidePivotFieldList"),
        (12, "checkCompatibility"),
        (18, "refreshAllConnections"),
    ] {
        // Ink is shown unless the workbook says otherwise.
        let usual = bit == 5;
        let on = flags >> bit & 1 != 0;
        if on != usual {
            e.set_attr(name, if on { "1" } else { "0" });
        }
    }
    match flags >> 8 & 3 {
        1 => e.set_attr("updateLinks", "never"),
        2 => e.set_attr("updateLinks", "always"),
        _ => {}
    }
    match flags >> 13 & 3 {
        1 => e.set_attr("showObjects", "placeholders"),
        2 => e.set_attr("showObjects", "none"),
        _ => {}
    }
    if version != 0 {
        e.set_attr("defaultThemeVersion", &version.to_string());
    }
    if let Some(name) = text(b).filter(|n| !n.is_empty()) {
        e.set_attr("codeName", &name);
    }
    Some(())
}

fn read_window(b: &mut Bytes<'_>) -> Option<Element> {
    let mut e = Element::new("workbookView");
    for name in ["xWindow", "yWindow", "windowWidth", "windowHeight"] {
        e.set_attr(name, &b.i32()?.to_string());
    }
    e.set_attr("tabRatio", &b.u32()?.min(1_000).to_string());
    for name in ["firstSheet", "activeTab"] {
        let index = b.u32()?;
        if index > 0 {
            e.set_attr(name, &index.to_string());
        }
    }
    let flags = b.u8()?;
    let on = |bit: u8| flags >> bit & 1 != 0;
    if on(0) || on(1) {
        let state = if on(1) { "veryHidden" } else { "hidden" };
        e.set_attr("visibility", state);
    }
    if on(2) {
        e.set_attr("minimized", "1");
    }
    for (bit, name) in [
        (3, "showHorizontalScroll"),
        (4, "showVerticalScroll"),
        (5, "showSheetTabs"),
        (6, "autoFilterDateGrouping"),
    ] {
        if !on(bit) {
            e.set_attr(name, "0");
        }
    }
    Some(e)
}

fn read_calculation(b: &mut Bytes<'_>, book: &mut Book) -> Option<()> {
    b.skip(4)?;
    let mode = b.u32()?;
    let count = b.u32()?;
    let delta = b.f64()?;
    b.skip(4)?;
    let flags = b.u16()?;
    let on = |bit: u16| flags >> bit & 1 != 0;
    let mut e = Element::default();
    match mode {
        0 => e.set_attr("calcMode", "manual"),
        2 => e.set_attr("calcMode", "autoNoTable"),
        _ => {}
    }
    if !on(1) {
        e.set_attr("refMode", "R1C1");
    }
    if on(2) {
        e.set_attr("iterate", "1");
    }
    if count != 100 {
        e.set_attr("iterateCount", &count.min(32_767).to_string());
    }
    if delta.is_finite() && delta != 0.001 {
        e.set_attr("iterateDelta", &delta.to_string());
    }
    if on(0) {
        e.set_attr("fullCalcOnLoad", "1");
    }
    if !on(5) {
        e.set_attr("calcOnSave", "0");
    }
    book.calculation = Some(e);
    if !on(3) {
        book.precision = Some("0");
    }
    Some(())
}

fn read_name(b: &mut Bytes<'_>) -> Option<Name> {
    let flags = b.u32()?;
    let key = b.u8()?;
    let sheet = b.u32()?;
    let mut name = text(b)?;
    let formula = read_formula(b)?;
    if flags & 0x20 != 0 && !name.starts_with("_xlnm.") {
        name.insert_str(0, "_xlnm.");
    }
    Some(Name {
        // The last flags have other places in an .xls.
        flags: (flags & 0x3F | (flags >> 15 & 3) << 13) as u16,
        key,
        sheet: if sheet == u32::MAX {
            0
        } else {
            sheet as usize + 1
        },
        name,
        formula: [formula.tokens, formula.extra].concat(),
        formula_size: formula.tokens.len(),
        comment: maybe_text(b).flatten().filter(|c| !c.is_empty()),
    })
}

fn protection(flags: u16) -> Option<Element> {
    let mut e = Element::new("workbookProtection");
    for (bit, name) in [
        (0, "lockStructure"),
        (1, "lockWindows"),
        (2, "lockRevision"),
    ] {
        if flags >> bit & 1 != 0 {
            e.set_attr(name, "1");
        }
    }
    let is_protected = e.attrs().next().is_some();
    is_protected.then_some(e)
}

/// The scrambled password of a protection. The names of its attributes start with `prefix`.
pub fn read_password(b: &mut Bytes<'_>, spins: u32, prefix: &str, e: &mut Element) -> Option<()> {
    let mut data = || {
        let count = b.len32()?;
        b.take(count)
    };
    let (hash, salt) = (data()?, data()?);
    let method = maybe_text(b)?;
    if hash.is_empty() {
        return Some(());
    }
    let encode = |data: &[u8]| data_encoding::BASE64.encode(data);
    for (name, value) in [
        ("AlgorithmName", method?),
        ("HashValue", encode(hash)),
        ("SaltValue", encode(salt)),
        ("SpinCount", spins.to_string()),
    ] {
        let name = format!("{prefix}{name}");
        // Names without a prefix start with a small letter.
        let name = match prefix {
            "" => name[..1].to_lowercase() + &name[1..],
            _ => name,
        };
        e.set_attr(&name, &value);
    }
    Some(())
}
