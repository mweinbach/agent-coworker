//! Makes .doc files byte by byte for tests, following the published layout of the format.

use std::io::{Cursor, Write as _};

/// The inner documents in the order of their text.
pub const BODY: usize = 0;
pub const FOOTNOTES: usize = 1;
pub const HEADERS: usize = 2;
pub const COMMENTS: usize = 4;
pub const ENDNOTES: usize = 5;
pub const BOXES: usize = 6;

pub fn b1(code: u16, value: u8) -> Vec<u8> {
    [&code.to_le_bytes()[..], &[value]].concat()
}

pub fn b2(code: u16, value: i16) -> Vec<u8> {
    [code.to_le_bytes(), value.to_le_bytes()].concat()
}

pub fn b4(code: u16, value: u32) -> Vec<u8> {
    [&code.to_le_bytes()[..], &value.to_le_bytes()].concat()
}

/// A change whose size comes first.
pub fn sized(code: u16, value: &[u8]) -> Vec<u8> {
    [&code.to_le_bytes()[..], &[value.len() as u8], value].concat()
}

pub fn shorts(values: &[i16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

pub fn longs(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Text of 16-bit characters with its length first.
pub fn wide(text: &str) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut out = (units.len() as u16).to_le_bytes().to_vec();
    out.extend(units.iter().flat_map(|u| u.to_le_bytes()));
    out
}

/// A list of names with something after each.
pub fn names(items: &[(&str, &[u8])]) -> Vec<u8> {
    let extra = items.first().map_or(0, |i| i.1.len());
    let mut out = vec![0xff, 0xff];
    out.extend((items.len() as u16).to_le_bytes());
    out.extend((extra as u16).to_le_bytes());
    for (name, more) in items {
        out.extend(wide(name));
        out.extend(*more);
    }
    out
}

/// A record of the drawing layer.
pub fn record(version: u16, instance: u16, kind: u16, data: &[u8]) -> Vec<u8> {
    let mut out = (instance << 4 | version).to_le_bytes().to_vec();
    out.extend(kind.to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

/// A style: its number in every language, kind, base, name, and changes.
pub struct StyleSpec<'a> {
    pub known: u16,
    pub is_para: bool,
    pub base: u16,
    pub name: &'a str,
    pub para: Vec<u8>,
    pub chars: Vec<u8>,
}

fn stretch(positions: &[usize], entries: &[Vec<u8>]) -> Vec<u8> {
    let mut out: Vec<u8> = positions
        .iter()
        .flat_map(|p| (*p as u32).to_le_bytes())
        .collect();
    out.extend(entries.concat());
    out
}

/// A list of positions with something about each stretch between them.
pub fn plc(positions: &[usize], entries: &[Vec<u8>]) -> Vec<u8> {
    stretch(positions, entries)
}

#[derive(Default)]
struct Part {
    text: Vec<u16>,
    /// Where each run or paragraph ends, and its changes.
    runs: Vec<(usize, Vec<u8>)>,
    paras: Vec<(usize, u16, Vec<u8>)>,
}

pub struct Maker {
    parts: [Part; 8],
    pub tables: Vec<(usize, Vec<u8>)>,
    pub data: Vec<u8>,
    pub styles: Vec<u8>,
    pub fonts: Vec<u8>,
    /// The end of each section but the last in the body, and the changes of all.
    pub sections: Vec<(usize, Vec<u8>)>,
    pub last_section: Vec<u8>,
    pub settings: Vec<u8>,
    /// Bytes in the main stream that something names by place.
    pub pictures: Vec<u8>,
    pub flags: u16,
    pub version: u16,
}

/// Where the pictures of [`Maker::pictures`] start in the main stream.
pub const PICTURES: usize = 0x600;
const TEXT: usize = 0x20000;

impl Maker {
    pub fn new() -> Self {
        Self {
            parts: Default::default(),
            tables: Vec::new(),
            data: Vec::new(),
            styles: styles(&[normal()], [0, 0, 0]),
            fonts: fonts(&["Garamond", "Symbol", "Verdana"]),
            sections: Vec::new(),
            last_section: Vec::new(),
            settings: vec![0; 544],
            pictures: Vec::new(),
            flags: 0,
            version: 0x00d9,
        }
    }

    /// Length of a story so far.
    pub fn at(&self, story: usize) -> usize {
        self.parts[story].text.len()
    }

    /// Adds a paragraph of runs with their changes. The last run takes the mark at the end.
    pub fn para(&mut self, story: usize, style: u16, changes: &[u8], runs: &[(&str, &[u8])]) {
        self.ending(story, style, changes, runs, 0x0d);
    }

    pub fn ending(
        &mut self,
        story: usize,
        style: u16,
        changes: &[u8],
        runs: &[(&str, &[u8])],
        end: u16,
    ) {
        let part = &mut self.parts[story];
        for (index, (text, changes)) in runs.iter().enumerate() {
            part.text.extend(text.encode_utf16());
            if index + 1 == runs.len() {
                part.text.push(end);
            }
            part.runs.push((part.text.len(), changes.to_vec()));
        }
        part.paras.push((part.text.len(), style, changes.to_vec()));
    }

    /// A row of cells with one paragraph each.
    pub fn row(&mut self, cells: &[&str], changes: &[u8]) {
        let inside = b1(0x2416, 1);
        for cell in cells {
            self.ending(BODY, 0, &inside, &[(cell, &[])], 0x07);
        }
        let changes = [&inside[..], &b1(0x2417, 1), changes].concat();
        self.ending(BODY, 0, &changes, &[("", &[])], 0x07);
    }

    pub fn table(&mut self, index: usize, data: Vec<u8>) {
        self.tables.push((index, data));
    }

    pub fn build(mut self) -> Vec<u8> {
        // The text of all stories ends with one more mark.
        let lengths = self.parts.each_ref().map(|p| p.text.len());
        let mut text = Vec::new();
        let mut runs = Vec::new();
        let mut paras = Vec::new();
        for part in &mut self.parts {
            let start = text.len();
            text.append(&mut part.text);
            runs.extend(part.runs.drain(..).map(|(end, c)| (start + end, c)));
            paras.extend(part.paras.drain(..).map(|(end, s, c)| {
                let changes = [&s.to_le_bytes()[..], &c].concat();
                (start + end, changes)
            }));
        }
        text.push(0x0d);
        let all = text.len();
        runs.push((all, Vec::new()));
        paras.push((all, vec![0, 0]));
        let mut main = vec![0; PICTURES];
        main.extend(&self.pictures);
        assert!(main.len() <= TEXT);
        main.resize(TEXT, 0);
        main.extend(text.iter().flat_map(|u| u.to_le_bytes()));
        let place = |at: usize| TEXT + at * 2;
        let char_pages = pages(&runs, &mut main, place, false);
        let para_pages = pages(&paras, &mut main, place, true);
        let mut ends = vec![0];
        let mut entries = Vec::new();
        let last = (lengths[BODY], self.last_section.clone());
        for (end, changes) in self.sections.iter().chain([&last]) {
            let at = main.len() as u32;
            main.extend((changes.len() as u16).to_le_bytes());
            main.extend(changes);
            ends.push(*end);
            entries.push([&[0, 0][..], &at.to_le_bytes(), &[0; 6]].concat());
        }
        let mut tables = self.tables;
        tables.push((1, self.styles));
        tables.push((15, self.fonts));
        tables.push((31, self.settings));
        tables.push((6, plc(&ends, &entries)));
        tables.push((12, char_pages));
        tables.push((13, para_pages));
        if tables.iter().all(|t| t.0 != 33) {
            let piece = [&[0, 0][..], &(TEXT as u32).to_le_bytes(), &[0, 0]].concat();
            tables.push((33, clx(&[], &[0, all], &[piece])));
        }
        let mut table = vec![0; 4];
        for (index, mut data) in tables {
            let at = 0x9a + index * 8;
            // Lists have their levels after the end of the table.
            let counted = if index == 73 {
                2 + usize::from(u16::from_le_bytes([data[0], data[1]])) * 28
            } else {
                data.len()
            };
            main[at..at + 4].copy_from_slice(&(table.len() as u32).to_le_bytes());
            main[at + 4..at + 8].copy_from_slice(&(counted as u32).to_le_bytes());
            table.append(&mut data);
        }
        main[0..2].copy_from_slice(&0xa5ec_u16.to_le_bytes());
        main[2..4].copy_from_slice(&self.version.to_le_bytes());
        main[6..8].copy_from_slice(&0x0409_u16.to_le_bytes());
        main[0x0a..0x0c].copy_from_slice(&(self.flags | 0x0200).to_le_bytes());
        for (index, length) in lengths.iter().enumerate() {
            let at = 0x4c + index * 4;
            main[at..at + 4].copy_from_slice(&(*length as u32).to_le_bytes());
        }
        // Sizes of the lists of 16-bit and 32-bit numbers before the list of tables.
        main[0x20] = 14;
        main[0x3e] = 22;
        main[0x98] = 136;
        container(&[
            ("WordDocument", &main),
            ("1Table", &table),
            ("Data", &self.data),
        ])
    }
}

/// The list of pieces, after the changes that they share.
pub fn clx(shared: &[Vec<u8>], positions: &[usize], pieces: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for changes in shared {
        out.push(1);
        out.extend((changes.len() as u16).to_le_bytes());
        out.extend(changes);
    }
    let list = plc(positions, pieces);
    out.push(2);
    out.extend((list.len() as u32).to_le_bytes());
    out.extend(list);
    out
}

/// A piece of the text by its place among the characters of the main stream.
pub fn piece(at: usize, changes: u16) -> Vec<u8> {
    let place = (TEXT + at * 2) as u32;
    [&[0, 0][..], &place.to_le_bytes(), &changes.to_le_bytes()].concat()
}

pub fn container(streams: &[(&str, &[u8])]) -> Vec<u8> {
    let mut file =
        cfb::CompoundFile::create_with_version(cfb::Version::V3, Cursor::new(Vec::new())).unwrap();
    for (name, bytes) in streams {
        let mut stream = file.create_stream(format!("/{name}")).unwrap();
        stream.write_all(bytes).unwrap();
    }
    file.flush().unwrap();
    file.into_inner().into_inner()
}

/// Writes pages of formatting to the main stream, two entries on each, and returns their list.
fn pages(
    items: &[(usize, Vec<u8>)],
    main: &mut Vec<u8>,
    place: impl Fn(usize) -> usize,
    paras: bool,
) -> Vec<u8> {
    let mut positions = vec![place(0)];
    let mut list = Vec::new();
    let mut from = 0;
    for items in items.chunks(2) {
        main.resize(main.len().next_multiple_of(512), 0);
        list.push(((main.len() / 512) as u32).to_le_bytes().to_vec());
        let mut page = vec![0; 512];
        let mut free = 510;
        page[0..4].copy_from_slice(&(place(from) as u32).to_le_bytes());
        let head = (items.len() + 1) * 4;
        for (index, (end, changes)) in items.iter().enumerate() {
            let at = (index + 1) * 4;
            page[at..at + 4].copy_from_slice(&(place(*end) as u32).to_le_bytes());
            from = *end;
            let entry = if paras {
                // An odd size counts words with the byte for the size, an even one without.
                if changes.len() % 2 == 1 {
                    [&[(changes.len() as u8).div_ceil(2)][..], changes].concat()
                } else {
                    [&[0, (changes.len() / 2) as u8][..], changes].concat()
                }
            } else if changes.is_empty() {
                continue;
            } else {
                [&[changes.len() as u8][..], changes].concat()
            };
            free = (free - entry.len()) & !1;
            page[free..free + entry.len()].copy_from_slice(&entry);
            page[head + index * if paras { 13 } else { 1 }] = (free / 2) as u8;
        }
        page[511] = items.len() as u8;
        positions.push(place(from));
        main.extend(page);
    }
    plc(&positions, &list)
}

pub fn normal() -> StyleSpec<'static> {
    StyleSpec {
        known: 0,
        is_para: true,
        base: 0x0fff,
        name: "Normal",
        para: Vec::new(),
        chars: Vec::new(),
    }
}

/// The style sheet. `main_fonts` are the fonts of text that names none.
pub fn styles(list: &[StyleSpec<'_>], main_fonts: [i16; 3]) -> Vec<u8> {
    let mut out = shorts(&[18, list.len() as i16, 10, 1, 91, 15, 0]);
    out.extend(shorts(&main_fonts));
    for (index, style) in list.iter().enumerate() {
        let parts = if style.is_para {
            let own = [&(index as u16).to_le_bytes()[..], &style.para].concat();
            vec![own, style.chars.clone()]
        } else {
            vec![style.chars.clone()]
        };
        let kind = if style.is_para { 1 } else { 2 };
        let mut entry = style.known.to_le_bytes().to_vec();
        entry.extend((style.base << 4 | kind).to_le_bytes());
        entry.extend(((index as u16) << 4 | parts.len() as u16).to_le_bytes());
        entry.extend([0; 4]);
        entry.extend(wide(style.name));
        entry.extend([0, 0]);
        for part in parts {
            entry.resize(entry.len().next_multiple_of(2), 0);
            entry.extend((part.len() as u16).to_le_bytes());
            entry.extend(part);
        }
        entry.resize(entry.len().next_multiple_of(2), 0);
        out.extend((entry.len() as u16).to_le_bytes());
        out.extend(entry);
    }
    out
}

pub fn fonts(list: &[&str]) -> Vec<u8> {
    let mut out = shorts(&[list.len() as i16, 0]);
    for name in list {
        let mut entry = vec![0; 39];
        entry[3] = if *name == "Symbol" { 2 } else { 0 };
        entry.extend(wide(name).split_off(2));
        entry.extend([0, 0]);
        out.push(entry.len() as u8);
        out.extend(entry);
    }
    out
}
