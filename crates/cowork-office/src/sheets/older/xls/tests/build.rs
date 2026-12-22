//! Puts small .xls files together, record by record.

use std::io::{Cursor, Write as _};

use crate::render::{RasterPage, encode_png};

/// The contents of a record while it grows.
#[derive(Default, Clone)]
pub struct Data(pub Vec<u8>);

impl Data {
    pub fn u8(mut self, values: &[u8]) -> Self {
        self.0.extend(values);
        self
    }

    pub fn u16(mut self, values: &[u16]) -> Self {
        self.0.extend(values.iter().flat_map(|v| v.to_le_bytes()));
        self
    }

    pub fn u32(mut self, values: &[u32]) -> Self {
        self.0.extend(values.iter().flat_map(|v| v.to_le_bytes()));
        self
    }

    pub fn f64(mut self, values: &[f64]) -> Self {
        self.0.extend(values.iter().flat_map(|v| v.to_le_bytes()));
        self
    }

    /// Narrow text after the byte that says so.
    pub fn text(self, text: &str) -> Self {
        self.u8(&[0]).u8(text.as_bytes())
    }

    pub fn short_text(self, text: &str) -> Self {
        self.u8(&[text.len() as u8]).text(text)
    }

    pub fn long_text(self, text: &str) -> Self {
        self.u16(&[text.len() as u16]).text(text)
    }

    pub fn record(self, kind: u16) -> Vec<u8> {
        record(kind, &self.0)
    }
}

pub fn record(kind: u16, data: &[u8]) -> Vec<u8> {
    let mut out = [kind, data.len() as u16].map(u16::to_le_bytes).concat();
    out.extend(data);
    out
}

pub fn data() -> Data {
    Data::default()
}

pub fn start(version: u16, kind: u16) -> Vec<u8> {
    data()
        .u16(&[version, kind, 0x0DBB, 0x07CC])
        .u32(&[0, 0x0600])
        .record(0x0809)
}

pub struct SheetPart {
    pub name: &'static str,
    /// Zero for cells and two for a chart.
    pub kind: u8,
    pub records: Vec<Vec<u8>>,
}

/// A workbook with these records in front of the list of sheets and after it.
pub fn workbook(
    version: u16,
    before: &[Vec<u8>],
    after: &[Vec<u8>],
    sheets: &[SheetPart],
) -> Vec<u8> {
    let entry = |place: usize, sheet: &SheetPart| {
        let own = data().u32(&[place as u32]).u8(&[0, sheet.kind]);
        let own = if version < 0x600 {
            own.u8(&[sheet.name.len() as u8]).u8(sheet.name.as_bytes())
        } else {
            own.short_text(sheet.name)
        };
        own.record(0x0085)
    };
    let end = record(0x0A, &[]);
    let head = [start(version, 5), before.concat()].concat();
    let tail = [after.concat(), end.clone()].concat();
    let list: usize = sheets.iter().map(|s| entry(0, s).len()).sum();
    let mut place = head.len() + list + tail.len();
    let mut entries = Vec::new();
    let mut contents = Vec::new();
    for sheet in sheets {
        entries.extend(entry(place, sheet));
        let kind = if sheet.kind == 2 { 0x20 } else { 0x10 };
        let own = [start(version, kind), sheet.records.concat(), end.clone()].concat();
        place += own.len();
        contents.extend(own);
    }
    let name = if version < 0x600 { "Book" } else { "Workbook" };
    container(name, &[head, entries, tail, contents].concat())
}

pub fn container(name: &str, stream: &[u8]) -> Vec<u8> {
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    file.create_stream(name).unwrap().write_all(stream).unwrap();
    file.flush().unwrap();
    file.into_inner().into_inner()
}

pub fn font(size: u16, weight: u16, color: u16, name: &str) -> Vec<u8> {
    data()
        .u16(&[size * 20, 0, color, weight, 0])
        .u8(&[0, 2, 0, 0])
        .short_text(name)
        .record(0x31)
}

/// A format of cells. The styles come before those of cells.
pub fn format(is_style: bool, font: u16, number: u16, more: [u32; 2], fill: u16) -> Vec<u8> {
    data()
        .u16(&[font, number, if is_style { 0xFFF5 } else { 1 }])
        .u8(&[0x20, 0, 0, 0xFC])
        .u32(&more)
        .u16(&[fill])
        .record(0xE0)
}

pub fn number(row: u16, col: u16, format: u16, value: f64) -> Vec<u8> {
    data().u16(&[row, col, format]).f64(&[value]).record(0x203)
}

pub fn label(row: u16, col: u16, format: u16, text: &str) -> Vec<u8> {
    data()
        .u16(&[row, col, format])
        .long_text(text)
        .record(0x204)
}

pub fn formula(row: u16, col: u16, value: f64, tokens: &[u8]) -> Vec<u8> {
    data()
        .u16(&[row, col, 15])
        .f64(&[value])
        .u8(&[0; 6])
        .u16(&[tokens.len() as u16])
        .u8(tokens)
        .record(6)
}

/// A piece of a drawing. The low four bits of `head` are its version, and the rest its instance.
pub fn piece(head: u16, kind: u16, content: &[u8]) -> Vec<u8> {
    data()
        .u16(&[head, kind])
        .u32(&[content.len() as u32])
        .u8(content)
        .0
}

pub fn properties(list: &[(u16, u32)]) -> Vec<u8> {
    let mut own = data();
    for (id, value) in list {
        own = own.u16(&[*id]).u32(&[*value]);
    }
    piece((list.len() as u16) << 4 | 3, 0xF00B, &own.0)
}

/// A shape over cells from one corner to the other, each with a column and a row.
pub fn shape(id: u32, kind: u16, look: &[(u16, u32)], corners: [u16; 4]) -> Vec<u8> {
    let [left, top, right, bottom] = corners;
    let own = [
        piece(kind << 4 | 2, 0xF00A, &data().u32(&[1_024 + id, 0xA00]).0),
        properties(look),
        piece(
            0,
            0xF010,
            &data().u16(&[0, left, 0, top, 0, right, 0, bottom, 0]).0,
        ),
        piece(0, 0xF011, &[]),
    ];
    piece(15, 0xF004, &own.concat())
}

/// The drawing of a sheet, with the records of Excel after the shape they belong to.
pub fn drawing(shapes: &[(Vec<u8>, Vec<Vec<u8>>)]) -> Vec<Vec<u8>> {
    let base = [
        piece(1, 0xF009, &data().u32(&[0; 4]).0),
        piece(2, 0xF00A, &data().u32(&[1_024, 5]).0),
    ];
    let base = piece(15, 0xF004, &base.concat());
    let head = piece(
        1 << 4,
        0xF008,
        &data().u32(&[shapes.len() as u32 + 1, 2_048]).0,
    );
    let inner: usize = shapes.iter().map(|s| s.0.len()).sum::<usize>() + base.len();
    let group = data().u16(&[15, 0xF003]).u32(&[inner as u32]).0;
    let all = head.len() + group.len() + inner;
    let start = data().u16(&[15, 0xF002]).u32(&[all as u32]).0;
    let mut first = [start, head, group, base].concat();
    let mut out = Vec::new();
    for (shape, records) in shapes {
        first.extend(shape);
        out.push(record(0xEC, &std::mem::take(&mut first)));
        out.extend(records.iter().cloned());
    }
    out
}

/// What a shape is to Excel. `action` is the formula with its macro.
pub fn object(kind: u16, id: u16, action: &[u8]) -> Vec<u8> {
    let mut own = data().u16(&[0x15, 0x12, kind, id, 0x6011]).u8(&[0; 12]);
    if !action.is_empty() {
        let size = action.len() + action.len() % 2;
        own = own
            .u16(&[4, 6 + size as u16, action.len() as u16])
            .u32(&[0])
            .u8(action);
        own = own.u8(&vec![0; size - action.len()]);
    }
    own.u32(&[0]).record(0x5D)
}

/// The text of a shape, with a font from some characters on.
pub fn text(text: &str, runs: &[(u16, u16)]) -> Vec<Vec<u8>> {
    let size = (runs.len() as u16 + 1) * 8;
    let mut looks = data();
    for (at, font) in runs.iter().copied().chain([(text.len() as u16, 0)]) {
        looks = looks.u16(&[at, font, 0, 0]);
    }
    vec![
        data()
            .u16(&[0x212, 0, 0, 0, 0, text.len() as u16, size])
            .u32(&[0])
            .record(0x1B6),
        data().text(text).record(0x3C),
        looks.record(0x3C),
    ]
}

/// A note on a cell, whose box has a number.
pub fn note(row: u16, col: u16, id: u16, author: &str) -> Vec<u8> {
    data()
        .u16(&[row, col, 0, id])
        .long_text(author)
        .u8(&[0])
        .record(0x1C)
}

/// A square of one color as the store of pictures has it.
pub fn picture_store(color: [u8; 3]) -> Vec<u8> {
    let page = RasterPage {
        width: 8,
        height: 8,
        rgba: [color[0], color[1], color[2], 255].repeat(64),
    };
    let png = encode_png(&page).unwrap();
    let picture = piece(0x6E00, 0xF01E, &[&[7; 17][..], &png].concat());
    let entry = data()
        .u8(&[6, 6])
        .u8(&[7; 16])
        .u16(&[0])
        .u32(&[picture.len() as u32, 1, 0])
        .u8(&[0; 4])
        .u8(&picture);
    let store = piece(1 << 4 | 15, 0xF001, &piece(6 << 4 | 2, 0xF007, &entry.0));
    let group = piece(15, 0xF000, &store);
    record(0xEB, &group)
}

/// A record of a chart with others that say more about it.
pub fn part(own: Vec<u8>, inner: &[Vec<u8>]) -> Vec<u8> {
    [
        own,
        record(0x1033, &[]),
        inner.concat(),
        record(0x1034, &[]),
    ]
    .concat()
}

/// Where values are: cells of the first sheet in one column.
pub fn source(id: u8, cells: Option<(u16, u16, u16)>) -> Vec<u8> {
    let own = data()
        .u8(&[id, if cells.is_some() { 2 } else { 1 }])
        .u16(&[0, 0]);
    match cells {
        Some((top, bottom, col)) => own
            .u16(&[11])
            .u8(&[0x3B])
            .u16(&[0, top, bottom, col, col])
            .record(0x1051),
        None => own.u16(&[0]).record(0x1051),
    }
}

/// A series with a name, over the rows of a column. Its values are remembered elsewhere.
pub fn series(name: &str, col: u16, rows: (u16, u16), more: &[Vec<u8>]) -> Vec<u8> {
    let count = rows.1 - rows.0 + 1;
    let inner = [
        source(0, None),
        data().u16(&[0]).short_text(name).record(0x100D),
        source(1, Some((rows.0, rows.1, col))),
        source(2, Some((rows.0, rows.1, 0))),
        source(3, None),
        more.concat(),
        data().u16(&[0]).record(0x1045),
    ];
    let own = data().u16(&[3, 1, count, count, 1, 0]).record(0x1003);
    part(own, &inner)
}

/// Text that belongs to a part of the chart.
pub fn chart_text(link: [u16; 3], text: &str, flags: u16, place: u16) -> Vec<u8> {
    let own = data()
        .u8(&[2, 2])
        .u16(&[1])
        .u32(&[0, 0, 0, 0, 0])
        .u16(&[flags, 0x4D, place, 0])
        .record(0x1025);
    let mut inner = vec![source(0, None)];
    if !text.is_empty() {
        inner.push(data().u16(&[0]).short_text(text).record(0x100D));
    }
    inner.push(data().u16(&link).record(0x1027));
    part(own, &inner)
}

/// The two usual axes with the way that series are drawn on them.
pub fn axes(kind: Vec<Vec<u8>>) -> Vec<u8> {
    let category = part(
        data().u16(&[0]).u8(&[0; 16]).record(0x101D),
        &[data().u16(&[1, 1, 1, 1]).record(0x1020)],
    );
    let line = data().u32(&[0xC0C0C0]).u16(&[0, 0, 0, 22]).record(0x1007);
    let values = part(
        data().u16(&[1]).u8(&[0; 16]).record(0x101D),
        &[
            data()
                .f64(&[0.0, 50.0, 10.0, 2.0, 0.0])
                .u16(&[0x11A])
                .record(0x101F),
            data().u16(&[1]).record(0x1021),
            line,
        ],
    );
    let mut inner = vec![category, values];
    inner.push(part(data().u32(&[0; 4]).u16(&[0, 0]).record(0x1014), &kind));
    part(data().u16(&[0]).u8(&[0; 16]).record(0x1041), &inner)
}

/// The records of a chart from its first one to its last.
pub fn chart(inner: &[Vec<u8>], values: &[Vec<u8>]) -> Vec<Vec<u8>> {
    vec![
        part(
            data().u32(&[0, 0, 0x0100_0000, 0x0100_0000]).record(0x1002),
            inner,
        ),
        data().u16(&[1]).record(0x1065),
        values.concat(),
    ]
}
