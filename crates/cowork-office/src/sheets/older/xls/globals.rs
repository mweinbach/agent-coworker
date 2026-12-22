//! The part of an .xls that all sheets share.

use std::borrow::Cow;

use super::links::{Links, is_link};
use super::looks::{RawLooks, font_index};
use super::records::{BEGIN, EOF, Joined, Record, Records};
use crate::docs::codepage;
use crate::sheets::binary::PASSWORD_PROTECTED;
use crate::sheets::older::book::{Strings, rich_text};
use crate::sheets::older::bytes::Bytes;
use crate::sheets::sheet_xml::text_element;
use crate::sheets::xml::Element;

/// How the text of a workbook is stored.
#[derive(Debug, Clone, Copy, Default)]
pub struct Text {
    /// The code page of the bytes before Excel 97. None since then.
    pub page: Option<u16>,
}

impl Text {
    pub fn is_old(&self) -> bool {
        self.page.is_some()
    }

    /// Text with this many characters, whose length was read already.
    pub fn read(&self, b: &mut Bytes<'_>, count: usize) -> Option<String> {
        match self.page {
            None => b.text(count),
            Some(page) => b
                .take(count)
                .map(|own| codepage::decode(own, page))
                .map(Cow::into_owned),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Cells,
    Chart,
    /// A sheet with macros from before Visual Basic.
    Macros,
    /// Visual Basic, which Excel 95 shows as a sheet.
    Code,
}

pub struct Entry {
    pub place: usize,
    pub state: u8,
    pub kind: Kind,
    pub name: String,
}

#[derive(Default)]
pub struct Globals {
    pub text: Text,
    pub looks: RawLooks,
    pub links: Links,
    pub strings: Strings,
    /// How many texts there are, also once the new workbook has them.
    pub string_count: usize,
    pub sheets: Vec<Entry>,
    /// The windows with their settings.
    pub windows: Vec<Element>,
    pub sharing: Option<Element>,
    pub protection: Option<Element>,
    pub properties: Vec<(&'static str, String)>,
    pub theme: Option<Vec<u8>>,
    /// The pictures of all sheets.
    pub drawings: Vec<u8>,
    /// The colors that shapes and charts name by number.
    pub colors: Vec<[u8; 3]>,
    pub is_exact: bool,
    /// The records of pivot tables were seen.
    pub has_pivots: bool,
}

impl Globals {
    pub fn read(stream: &[u8]) -> Result<Self, String> {
        let mut records = Records::at(stream, 0);
        let first = records
            .next()
            .filter(|r| r.kind == BEGIN)
            .ok_or("This Excel file is older than Excel 5 or damaged, and cannot be read.")?;
        let version = first.bytes().u16().unwrap_or(0);
        let mut globals = Self {
            is_exact: true,
            ..Self::default()
        };
        globals.text.page = (version < 0x0600).then_some(codepage::WESTERN);
        for record in records {
            if record.kind == EOF {
                break;
            }
            // Everything after this one is encrypted.
            if record.kind == 0x2F {
                return Err(PASSWORD_PROTECTED.into());
            }
            globals.record(record);
        }
        globals.string_count = globals.strings.count();
        globals.colors = globals.looks.colors();
        Ok(globals)
    }

    fn record(&mut self, record: Record<'_>) {
        let text = self.text;
        let number = || record.bytes().u16();
        let _ = match record.kind {
            0x0E => number().map(|n| self.is_exact = n != 0),
            0x12 | 0x13 | 0x19 => number().map(|n| self.protect(record.kind, n)),
            0x22 => number().map(|n| self.set("date1904", (n == 1).then_some("1"))),
            0x31 => self.looks.read_font(record, &text),
            0x3D => self.read_window(record),
            0x40 => number().map(|n| self.set("backupFile", (n != 0).then_some("1"))),
            0x42 => number().map(|page| {
                if let Some(own) = &mut self.text.page {
                    *own = if page == 0x8000 { 10_000 } else { page };
                }
            }),
            0x5B => self.read_sharing(record),
            0x85 => self.read_sheet(record),
            0x8D => number().map(|n| {
                let shown = [None, Some("placeholders"), Some("none")];
                self.set("showObjects", shown.get(usize::from(n)).copied().flatten());
            }),
            0x92 => self.looks.read_palette(record),
            0xB0..=0xB9 | 0xD5 => {
                self.has_pivots = true;
                None
            }
            0xDA => number().map(|n| {
                self.set("saveExternalLinkValues", (n & 1 != 0).then_some("0"));
            }),
            0xE0 => self.looks.read_format(record, text.is_old()),
            0xEB => {
                self.drawings.extend(record.joined());
                None
            }
            0xFC => self.read_strings(record),
            0x1B7 => number().map(|n| {
                self.set("refreshAllConnections", (n != 0).then_some("1"));
            }),
            0x1BA => record.bytes().long_text().map(|name| {
                self.set("codeName", Some(&name).filter(|n| !n.is_empty()));
            }),
            0x293 => self.looks.read_style(record, &text),
            0x41E => self.looks.read_number(record, &text),
            0x87D => self.looks.read_more(record),
            0x88D => self.looks.read_change(record),
            0x88E => self.looks.read_table_styles(record),
            0x88F => self.looks.read_table_style(record),
            0x890 => self.looks.read_table_style_part(record),
            0x892 => self.looks.read_more_style(record),
            0x896 => self.read_theme(record),
            kind if is_link(kind) => self.links.read(record, &text),
            _ => None,
        };
    }

    fn set(&mut self, name: &'static str, value: Option<impl AsRef<str>>) {
        if let Some(value) = value {
            self.properties.push((name, value.as_ref().to_owned()));
        }
    }

    fn protect(&mut self, kind: u16, value: u16) {
        if value == 0 {
            return;
        }
        let e = self
            .protection
            .get_or_insert_with(|| Element::new("workbookProtection"));
        match kind {
            0x12 => e.set_attr("lockStructure", "1"),
            0x13 => e.set_attr("workbookPassword", &format!("{value:04X}")),
            _ => e.set_attr("lockWindows", "1"),
        }
    }

    fn read_window(&mut self, record: Record<'_>) -> Option<()> {
        const MAX_WINDOWS: usize = 16;
        if self.windows.len() >= MAX_WINDOWS {
            return None;
        }
        let mut b = record.bytes();
        let mut e = Element::new("workbookView");
        let place = [b.i16()?, b.i16()?, b.i16()?, b.i16()?];
        let flags = b.u16()?;
        for (bit, name, usual) in [
            (0, "visibility", false),
            (1, "minimized", false),
            (3, "showHorizontalScroll", true),
            (4, "showVerticalScroll", true),
            (5, "showSheetTabs", true),
        ] {
            let on = flags >> bit & 1 != 0;
            if on != usual {
                e.set_attr(
                    name,
                    match name {
                        "visibility" => "hidden",
                        _ if on => "1",
                        _ => "0",
                    },
                );
            }
        }
        for (name, value) in ["xWindow", "yWindow", "windowWidth", "windowHeight"]
            .into_iter()
            .zip(place)
        {
            e.set_attr(name, &value.to_string());
        }
        let (active, first) = (b.u16()?, b.u16()?);
        b.skip(2)?;
        e.set_attr("tabRatio", &b.u16()?.min(1_000).to_string());
        e.set_attr("firstSheet", &first.to_string());
        e.set_attr("activeTab", &active.to_string());
        self.windows.push(e);
        Some(())
    }

    fn read_sharing(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.bytes();
        let (is_advised, password) = (b.u16()? != 0, b.u16()?);
        let count = b.len16()?;
        let mut e = Element::new("fileSharing");
        if is_advised {
            e.set_attr("readOnlyRecommended", "1");
        }
        if let Some(user) = self.text.read(&mut b, count).filter(|_| count > 0) {
            e.set_attr("userName", &user);
        }
        if password != 0 {
            e.set_attr("reservationPassword", &format!("{password:04X}"));
        }
        if is_advised || password != 0 {
            self.sharing = Some(e);
        }
        Some(())
    }

    fn read_sheet(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.bytes();
        let place = b.len32()?;
        let state = b.u8()? & 3;
        let kind = match b.u8()? {
            1 => Kind::Macros,
            2 => Kind::Chart,
            6 => Kind::Code,
            _ => Kind::Cells,
        };
        let count = b.u8()?;
        let name = self.text.read(&mut b, count.into())?;
        self.sheets.push(Entry {
            place,
            state,
            kind,
            name,
        });
        Some(())
    }

    fn read_theme(&mut self, record: Record<'_>) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(joined.get(super::records::NEWER_HEADER..)?);
        // Any other number is a theme that Excel has built in.
        if b.u32()? != 0 {
            return None;
        }
        let mut package = crate::sheets::package::Package::open(b.0).ok()?;
        let name = package
            .part_names()
            .into_iter()
            .find(|n| n.ends_with(".xml") && n.contains("theme/theme"))?;
        // Its pictures would need parts of their own.
        let theme = package.document(&name).ok()??;
        let mut has_links = false;
        theme.root.walk(&mut |e| {
            has_links |= e.attrs().any(|(name, _)| name.starts_with("r:"));
        });
        self.theme = (!has_links).then(|| theme.to_xml().into_bytes());
        Some(())
    }

    fn read_strings(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = Joined::new(record.pieces());
        b.skip(4)?;
        let count = b.u32()?;
        for _ in 0..count {
            let length = usize::from(b.u16()?);
            let flags = b.u8()?;
            let runs = if flags & 8 != 0 { b.u16()? } else { 0 };
            let more = if flags & 4 != 0 { b.u32()? as usize } else { 0 };
            let text = b.text(length, flags & 1 != 0)?;
            let mut looks = Vec::new();
            for _ in 0..runs {
                looks.push((usize::from(b.u16()?), b.u16()?));
            }
            let sounds = if more > 0 && more < 1 << 16 {
                (0..more).map_while(|_| b.u8()).collect()
            } else {
                b.skip(more)?;
                Vec::new()
            };
            let sounds = read_sounds(&mut Bytes(&sounds)).unwrap_or_default();
            if looks.is_empty() && sounds.is_empty() {
                self.strings.add(&text);
                continue;
            }
            let mut item = self.rich("si", &text, &looks);
            sounds.into_iter().for_each(|s| item.push(s));
            self.strings.add_element(&item);
        }
        Some(())
    }

    /// Text with other looks from some characters on.
    pub fn rich(&self, name: &str, text: &str, looks: &[(usize, u16)]) -> Element {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut parts = Vec::new();
        let mut from = 0;
        let mut look = None;
        let mut add = |from: usize, to: usize, look: Option<Element>| {
            if from < to {
                parts.push((String::from_utf16_lossy(&units[from..to]), look));
            }
        };
        for (at, font) in looks {
            let at = (*at).clamp(from, units.len());
            add(from, at, look.take());
            from = at;
            let font = self.looks.fonts.get(font_index(*font));
            look = font.map(|f| f.element("rPr", "rFont"));
        }
        add(from, units.len(), look);
        rich_text(name, &parts)
    }
}

/// How Japanese text is read aloud, which Excel can show above it.
fn read_sounds(b: &mut Bytes<'_>) -> Option<Vec<Element>> {
    if b.u16()? != 1 {
        return None;
    }
    b.skip(2)?;
    let (font, flags) = (b.u16()?, b.u16()?);
    let count = b.len16()?;
    b.skip(2)?;
    let length = b.len16()?;
    let units: Vec<u16> = b
        .take(length * 2)?
        .as_chunks()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let mut runs = Vec::new();
    for _ in 0..count {
        runs.push((b.len16()?, b.len16()?, b.len16()?));
    }
    if units.is_empty() || runs.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for (i, (from, start, length)) in runs.iter().enumerate() {
        let to = runs.get(i + 1).map_or(units.len(), |r| r.0);
        let text = String::from_utf16_lossy(units.get(*from..to)?);
        out.push(
            Element::new("rPh")
                .with("sb", start)
                .with("eb", start + length)
                .with_child(text_element("t".into(), &text)),
        );
    }
    let kinds = [
        "halfwidthKatakana",
        "fullwidthKatakana",
        "Hiragana",
        "noConversion",
    ];
    let places = ["noControl", "left", "center", "distributed"];
    out.push(
        Element::new("phoneticPr")
            .with("fontId", font_index(font))
            .with("type", kinds[usize::from(flags & 3)])
            .with("alignment", places[usize::from(flags >> 2 & 3)]),
    );
    Some(out)
}
