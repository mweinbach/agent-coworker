//! Fixtures for `blood/sheet_xls`, see [`super`].

use serde_json::{Value, json};

use self::build::*;

/// Puts small .xls files together, record by record, as the tests of the reader do.
mod build {
    use std::io::{Cursor, Write as _};

    use crate::render::{RasterPage, encode_png};

    /// How the records of an .xls hold text.
    pub trait Texts: Sized {
        /// Narrow text after the byte that says so.
        fn text(self, text: &str) -> Self;
        fn short_text(self, text: &str) -> Self;
        fn long_text(self, text: &str) -> Self;
        fn record(self, kind: u16) -> Vec<u8>;
    }

    impl Texts for Data {
        fn text(self, text: &str) -> Self {
            self.u8(&[0]).u8(text.as_bytes())
        }

        fn short_text(self, text: &str) -> Self {
            self.u8(&[text.len() as u8]).text(text)
        }

        fn long_text(self, text: &str) -> Self {
            self.u16(&[text.len() as u16]).text(text)
        }

        fn record(self, kind: u16) -> Vec<u8> {
            record(kind, &self.0)
        }
    }

    pub fn record(kind: u16, data: &[u8]) -> Vec<u8> {
        let mut out = [kind, data.len() as u16].map(u16::to_le_bytes).concat();
        out.extend(data);
        out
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
    }

    pub fn data() -> Data {
        Data::default()
    }
}

fn usual_formats() -> Vec<Vec<u8>> {
    let mut out: Vec<_> = (0..4).map(|_| font(10, 400, 0x7FFF, "Arial")).collect();
    out.push(font(14, 700, RED, "Times New Roman"));
    out.push(data().u16(&[164]).long_text("0.0 \"kg\"").record(0x41E));
    out.extend((0..15).map(|_| format(true, 0, 0, [0, 0], 0x20C0)));
    out.push(format(false, 0, 0, [0, 0], 0x20C0));
    // Bold and red with a yellow fill and thin lines, and a format of its own.
    out.push(format(false, 5, 0, [0x2040_1111, 0x0400_2040], 0x200D));
    out.push(format(false, 0, 164, [0, 0], 0x20C0));
    out
}

fn own_links() -> Vec<Vec<u8>> {
    vec![
        data().u16(&[1, 0x0401]).record(0x1AE),
        data().u16(&[1, 0, 0, 0]).record(0x17),
    ]
}

fn sheet(records: Vec<Vec<u8>>) -> SheetPart {
    SheetPart {
        name: "Data",
        kind: 0,
        records,
    }
}

fn table() -> Vec<Vec<u8>> {
    let mut cells = vec![label(0, 0, 16, "City"), label(0, 1, 16, "Weight")];
    for (row, (city, weight)) in [("Bern", 12.0), ("Oslo", 31.5), ("Rome", 24.0)]
        .into_iter()
        .enumerate()
    {
        cells.push(label(row as u16 + 1, 0, 15, city));
        cells.push(number(row as u16 + 1, 1, 17, weight));
    }
    cells
}

fn column_chart() -> Vec<Vec<u8>> {
    let blue = data()
        .u32(&[0xC0_4020, 0xFF_FFFF])
        .u16(&[1, 0, 8, 9])
        .record(0x100A);
    let look = part(data().u16(&[0xFFFF, 0, 0, 0]).record(0x1006), &[blue]);
    let bars = data().u16(&[0, 80, 0]).record(0x1017);
    let legend = data().u32(&[0; 4]).u8(&[3, 1]).u16(&[0x1F]).record(0x1015);
    let inner = [
        series("Weight", 1, (1, 3), &[look]),
        axes(vec![bars, legend]),
        chart_text([1, 0, 0], "Weights & sizes", 0, 0),
        chart_text([4, 0, 0xFFFF], "", 4, 1),
        data().u16(&[0x0002, 0]).record(0x1044),
    ];
    let values: Vec<_> = [12.0, 31.5, 24.0]
        .iter()
        .enumerate()
        .map(|(i, v)| number(i as u16, 0, 0, *v))
        .collect();
    chart(&inner, &values)
}

fn drawn_workbook() -> Vec<u8> {
    let macro_name = data()
        .u16(&[0x000E])
        .u8(&[0, 5])
        .u16(&[0, 0, 0])
        .u8(&[0; 4])
        .text("Click")
        .record(0x18);
    let mut chart_records = vec![object(5, 4, &[])];
    chart_records.push(start(0x600, 0x20));
    chart_records.extend(column_chart());
    chart_records.push(record(0x0A, &[]));
    let mut boxed = vec![object(6, 1, &[])];
    boxed.extend(text("Hello world", &[(0, 0), (6, 5)]));
    let mut button = vec![object(7, 3, &[0x43, 1, 0, 0, 0])];
    button.extend(text("Run", &[(0, 0)]));
    let mut remark = vec![object(0x19, 6, &[])];
    remark.extend(text("Ann:\nCheck this", &[(0, 5), (4, 0)]));
    let shapes = [
        (
            shape(
                1,
                202,
                &[(0x181, 0x00CC_FFFF), (0x1C0, 0x0800_000A)],
                [3, 0, 5, 3],
            ),
            boxed,
        ),
        (
            shape(2, 75, &[(0x4104, 1)], [3, 4, 4, 8]),
            vec![object(8, 2, &[])],
        ),
        (shape(3, 201, &[], [5, 4, 6, 6]), button),
        (shape(4, 201, &[], [0, 9, 5, 24]), chart_records),
        (shape(6, 202, &[(0x181, 0x0800_0050)], [2, 1, 4, 5]), remark),
        (
            shape(7, 20, &[(0x1CB, 25_400)], [5, 7, 7, 9]),
            vec![object(1, 7, &[])],
        ),
    ];
    let mut records = vec![data().u16(&[0, 0, 5_120, 15, 0, 0]).record(0x7D)];
    records.extend(table());
    records.extend(drawing(&shapes));
    records.push(note(1, 1, 6, "Ann"));
    let after = [own_links(), vec![macro_name, picture_store([0, 128, 0])]].concat();
    workbook(
        0x600,
        &usual_formats(),
        &after,
        &[
            sheet(records),
            SheetPart {
                name: "Chart1",
                kind: 2,
                records: column_chart(),
            },
        ],
    )
}

fn kinds() -> Vec<(Vec<Vec<u8>>, &'static str)> {
    let view = data()
        .u16(&[20, 15, 30, 100, 100, 150, 0x0014])
        .record(0x103A);
    let split = data()
        .u8(&[2, 0])
        .u16(&[0, 2, 0, 75, 100])
        .f64(&[0.0])
        .u16(&[0])
        .record(0x1061);
    let line = |id: u16| {
        let look = data().u32(&[0]).u16(&[0, 0, 0, 8]).record(0x1007);
        [data().u16(&[id]).record(0x101C), look].concat()
    };
    let bar = |flags: u16| data().u16(&[0xFF9C, 50, flags]).record(0x1017);
    vec![
        (vec![bar(3)], "barChart"),
        (vec![bar(0), view.clone()], "bar3DChart"),
        (vec![data().u16(&[1]).record(0x1018), line(1)], "lineChart"),
        (
            vec![data().u16(&[0]).record(0x1018), view.clone()],
            "line3DChart",
        ),
        (vec![data().u16(&[45, 0, 2]).record(0x1019)], "pieChart"),
        (
            vec![data().u16(&[0, 0, 0]).record(0x1019), view.clone()],
            "pie3DChart",
        ),
        (
            vec![data().u16(&[0, 60, 0]).record(0x1019)],
            "doughnutChart",
        ),
        (vec![split], "ofPieChart"),
        (vec![data().u16(&[2]).record(0x101A)], "areaChart"),
        (
            vec![data().u16(&[0]).record(0x101A), view.clone()],
            "area3DChart",
        ),
        (
            vec![data().u16(&[100, 1, 0]).record(0x101B)],
            "scatterChart",
        ),
        (vec![data().u16(&[100, 1, 1]).record(0x101B)], "bubbleChart"),
        (vec![data().u16(&[0, 0]).record(0x103E)], "radarChart"),
        (vec![data().u16(&[1]).record(0x103F)], "surfaceChart"),
        (
            vec![data().u16(&[1]).record(0x103F), view],
            "surface3DChart",
        ),
    ]
}

fn additions() -> Vec<Vec<u8>> {
    let own = |more: Vec<u8>| {
        let head = data().u16(&[1, 1, 0, 0, 1, 0]).record(0x1003);
        let parent = data().u16(&[1]).record(0x104A);
        part(head, &[source(1, None), parent, more])
    };
    let trend = data()
        .u8(&[0, 1])
        .f64(&[f64::NAN])
        .u8(&[1, 1])
        .f64(&[2.0, 0.0])
        .record(0x104B);
    let error = data()
        .u8(&[3, 1, 1, 1])
        .f64(&[5.0])
        .u16(&[1])
        .record(0x105B);
    vec![own(trend), own(error)]
}

fn chart_of(kind: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    let mut inner = vec![
        series("Weight", 1, (1, 3), &[]),
        series("Again", 1, (1, 3), &[]),
    ];
    inner.extend(additions());
    inner.push(axes(kind));
    let values: Vec<_> = (0..3)
        .map(|i| number(i, 0, 0, f64::from(i) + 1.0))
        .collect();
    chart(&inner, &values)
}

fn every_kind() -> Vec<u8> {
    let mut sheets = vec![sheet(table())];
    for (kind, name) in kinds() {
        sheets.push(SheetPart {
            name,
            kind: 2,
            records: chart_of(kind),
        });
    }
    workbook(0x600, &usual_formats(), &own_links(), &sheets)
}

fn shared_formulas() -> Vec<u8> {
    let mut cells: Vec<_> = (0..3).map(|row| number(row, 0, 15, 7.0)).collect();
    // The cells of a shared formula only point at its first one.
    let shared = |row: u16| formula(row, 1, 14.0, &[1, 0, 0, 1, 0]);
    cells.insert(1, shared(0));
    let area = data().u16(&[0, 2]).u8(&[1, 1, 0, 3]);
    let tokens = data()
        .u8(&[OFFSET])
        .u16(&[0])
        .u8(&[0xFF, 0xC0, 0x1E, 2, 0, TIMES]);
    let start = area.u16(&[tokens.0.len() as u16]).u8(&tokens.0);
    cells.insert(2, start.record(0x4BC));
    cells.insert(4, shared(1));
    cells.push(shared(2));
    // An array over two cells of the first row.
    let array = |col: u16| formula(4, col, 49.0, &[1, 4, 0, 2, 0]);
    let side = data().u8(&[0x65]).u16(&[0, 2]).u8(&[0, 0xC0, 0, 0xC0]).0;
    let tokens = [side.clone(), side, vec![TIMES]].concat();
    let whole = data()
        .u16(&[4, 4])
        .u8(&[2, 3])
        .u16(&[0, 0, 0, tokens.len() as u16])
        .u8(&tokens);
    cells.extend([array(2), whole.record(0x221), array(3)]);
    workbook(0x600, &usual_formats(), &[], &[sheet(cells)])
}

fn settings() -> Vec<u8> {
    let mut records = vec![
        // Three rows and one column that stay in view.
        data().u16(&[0x06BE, 0, 0, 64, 0, 0, 0, 0, 0]).record(0x23E),
        data().u16(&[1, 3, 3, 1, 0]).record(0x41),
        data().u16(&[1, 2, 2_560, 15, 0x0101, 0]).record(0x7D),
        data().u16(&[2, 0, 1, 900, 0, 0, 0x0160, 15]).record(0x208),
        data().u16(&[1]).record(0x12),
        data().u16(&[1, 5, 5, 0, 2]).record(0xE5),
        data()
            .u16(&[1, 80, 1, 1, 1, 0, 600, 600])
            .f64(&[0.3, 0.3])
            .u16(&[1])
            .record(0xA1),
    ];
    records.extend(table());
    // A rule that colors cells above 20, and a list to choose from.
    let area = data().u16(&[1, 1, 3, 1, 1]);
    let head = data().u16(&[1, 3, 1, 3, 1, 1]).u8(&area.0).record(0x1B0);
    let fill = data()
        .u8(&[1, 5])
        .u16(&[3, 0])
        .u32(&[0x203F_FFFF])
        .u16(&[0x8002])
        .u16(&[0, 0x200D])
        .u8(&[0x1E, 20, 0]);
    records.extend([head, fill.record(0x1B1)]);
    records.push(data().u16(&[4]).u32(&[0, 0, u32::MAX, 1]).record(0x1B2));
    let choice = data()
        .u32(&[0x000C_0183])
        .long_text("Pick")
        .long_text("\0")
        .long_text("\0")
        .long_text("\0")
        .u16(&[8, 0])
        .u8(&[0x17, 5, 0])
        .u8(b"a\0b\0c")
        .u16(&[0, 0])
        .u16(&[1, 1, 3, 0, 0]);
    records.push(choice.record(0x1BE));
    let filter = data()
        .u16(&[0x20])
        .u8(&[0, 1])
        .u16(&[11, 0, 1])
        .u8(&[0; 4])
        .u8(&[0, 0x0D, 0x3B])
        .u16(&[0, 0, 3, 0, 1])
        .record(0x18);
    let after = [own_links(), vec![filter]].concat();
    workbook(0x600, &usual_formats(), &after, &[sheet(records)])
}

fn old_workbook() -> Vec<u8> {
    let old_font = |name: &str| {
        data()
            .u16(&[200, 0, 0x7FFF, 400, 0])
            .u8(&[0, 2, 0, 0, name.len() as u8])
            .u8(name.as_bytes())
            .record(0x31)
    };
    let old_format = |number: u16, is_style: bool| {
        data()
            .u16(&[0, number, if is_style { 0xFFF5 } else { 1 }])
            .u8(&[0x20, 0])
            .u32(&[0x20C0, 0])
            .record(0xE0)
    };
    let mut before = vec![data().u16(&[1_252]).record(0x42)];
    before.extend((0..4).map(|_| old_font("Arial")));
    before.push(data().u16(&[164]).u8(&[4]).u8(b"0.00").record(0x41E));
    before.extend((0..15).map(|_| old_format(0, true)));
    before.extend([old_format(0, false), old_format(164, false)]);
    let label = data().u16(&[0, 0, 15, 4]).u8(b"Caf\xE9").record(0x204);
    let sum = formula(2, 1, 3.5, &[0x25, 0, 0xC0, 1, 0xC0, 1, 1, 0x19, 0x10, 0, 0]);
    let note = data().u16(&[0, 0, 4]).u8(b"Warm").record(0x1C);
    let cells = vec![
        label,
        number(0, 1, 16, 1.5),
        number(1, 1, 16, 2.0),
        sum,
        note,
    ];
    workbook(0x500, &before, &[], &[sheet(cells)])
}

const OFFSET: u8 = 0x4C;
const TIMES: u8 = 5;
const RED: u16 = 10;

/// Numbers that look random and are the same in Blood.
struct Noise {
    state: u64,
    /// Whether the workbook is from before Excel 97.
    is_old: bool,
}

/// What a record holds, a letter for each part: `b`, `w`, `i` and `d` are numbers with 1, 2, 4 and 8
/// bytes, `f` and `g` are flags with 2 and 4, `z` is a zero byte, `r`, `c` and `x` are a row, a
/// column and a format, `s`, `t` and `u` are texts with a short length, a long one, and without
/// their kind, `k` is a number format, `a`, `A` and `e` are areas, and `m` and `M` formulas with
/// their size in front, the second one with an area.
type Layout = (u16, &'static str);

const GLOBAL_RECORDS: [Layout; 41] = [
    (0x0E, "w"),
    (0x12, "w"),
    (0x13, "w"),
    (0x19, "w"),
    (0x22, "w"),
    (0x31, "wfwwwbbbzs"),
    (0x31, "wfwwwbbbzs"),
    (0x3D, "wwwwfwwww"),
    (0x40, "w"),
    (0x5B, "wwt"),
    (0x8D, "w"),
    (0xB0, "wwww"),
    (0xDA, "w"),
    (0xE0, "wwfbbbbggf"),
    (0xE0, "wwfbbbbggf"),
    (0xE0, "wwfbbbbggf"),
    (0x1B7, "w"),
    (0x1BA, "t"),
    (0x293, "qbb"),
    (0x293, "wt"),
    (0x41E, "k"),
    (0x41E, "k"),
    (0x892, "hbbbbu"),
    (0x88E, "hiwwuu"),
    (0x88F, "hfiu"),
    (0x890, "hiii"),
    (0x890, "hiii"),
    (0x87D, "hwxwC"),
    (0x87D, "hwxwC"),
    (0x88D, "hzzD"),
    (0x88D, "hzzD"),
    (0x17, "P"),
    (0x18, "N"),
    (0x18, "N"),
    (0x18, "N"),
    (0x23, "fwwsm"),
    (0x59, "ww"),
    (0x5A, "K"),
    (0x1AE, "B"),
    (0x1AE, "B"),
    (0x894, "hG"),
];

const SHEET_RECORDS: [Layout; 86] = [
    (0x0C, "w"),
    (0x0D, "w"),
    (0x0F, "w"),
    (0x10, "d"),
    (0x11, "w"),
    (0x12, "w"),
    (0x13, "w"),
    (0x63, "w"),
    (0xDD, "w"),
    (0x867, "hTzoi"),
    (0x867, "hTzog"),
    (0x14, "y"),
    (0x15, "y"),
    (0x1A, "Rrcc"),
    (0x1B, "Rcrr"),
    (0x26, "d"),
    (0x27, "d"),
    (0x28, "d"),
    (0x29, "d"),
    (0x2A, "w"),
    (0x2B, "w"),
    (0x83, "w"),
    (0x84, "w"),
    (0x89C, "hzzzzzzzzzzzzzzzzfwwwwtttt"),
    (0xA1, "wwwwwfwwddw"),
    (0x1D, "brcwRe"),
    (0x41, "wwrcw"),
    (0xA0, "ww"),
    (0x23E, "frcwwwwww"),
    (0x23E, "frcwwwwww"),
    (0x55, "w"),
    (0x99, "w"),
    (0x7D, "ccwxfw"),
    (0x7D, "ccwxfw"),
    (0x80, "wwww"),
    (0x81, "f"),
    (0x225, "fw"),
    (0xE5, "A"),
    (0x1B8, "aL"),
    (0x1B8, "aL"),
    (0x800, "waU"),
    (0x862, "hii"),
    (0x862, "hSiiiid"),
    (0x1BA, "t"),
    (0x9B, ""),
    (0xAF, "w"),
    (0xE9, "w"),
    (0x1AD, "w"),
    (0x866, "w"),
    (0x208, "rwwwwwfx"),
    (0x208, "rwwwwwfx"),
    (0x201, "rcx"),
    (0xBE, "rcxxxw"),
    (0x203, "rcxd"),
    (0x203, "rcxd"),
    (0x27E, "rcxi"),
    (0xBD, "rcxixixiw"),
    (0x204, "rcxt"),
    (0x204, "rcxt"),
    (0xD6, "rcxtRww"),
    (0xFD, "rcxi"),
    (0xFD, "rcxi"),
    (0x205, "rcxbb"),
    (0x006, "rcxdfzzzzm"),
    (0x006, "rcxdfzzzzm"),
    (0x006, "rcxEfzzzzm"),
    (0x006, "rcxdfzzzzX"),
    (0x207, "t"),
    (0x4BC, "ezbm"),
    (0x221, "efzzzzm"),
    (0x236, "efrcrc"),
    (0x9D, "w"),
    (0x9E, "cfFF"),
    (0x872, "hV"),
    (0x877, "hwift"),
    (0x877, "hwitt"),
    (0x87E, "hciiiizzzzzzizzzzzzzzzzzzzzzzO"),
    (0x87E, "hciiHHzzzzzzizzzzzzzzzzzzzzzzFFI"),
    (0x895, "hfjzzzzi"),
    (0x87F, "hfjiiW"),
    (0x1B0, "wwaA"),
    (0x1B1, "YO"),
    (0x1BE, "gttttMMA"),
    (0x879, "hwwaA"),
    (0x87A, "hQ"),
    (0x87B, "hzzzzwwbbwbbzzzzzzbww"),
];

/// Records of charts, by what they say more about.
const CHART_RECORDS: [(u16, &[Layout]); 11] = [
    (
        0x1002,
        &[
            (0x1003, "wwwwwwww"),
            (0x1003, "wwwwwwww"),
            (0x1041, "wzzzzzzzzzzzzzzzz"),
            (0x1041, "wzzzzzzzzzzzzzzzz"),
            (0x1025, "bbwiiiiifwww"),
            (0x1025, "bbwiiiiifwww"),
            (0x1024, "w"),
            (0x1032, "ww"),
            (0x1044, "fw"),
            (0x1063, "f"),
            (0x08A7, "hzzzzfzzzzzzzzvvvvdddd"),
        ],
    ),
    (
        0x1003,
        &[
            (0x1051, "zofwm"),
            (0x1051, "oofwm"),
            (0x1051, "oofwm"),
            (0x1051, "oofwm"),
            (0x100D, "ws"),
            (0x1006, "pwwf"),
            (0x1006, "pwwf"),
            (0x1006, "pwwf"),
            (0x1045, "w"),
            (0x104A, "w"),
            (0x104B, "bbdbbdd"),
            (0x105B, "bbbbdw"),
            (0x1043, "pf"),
        ],
    ),
    (
        0x1006,
        &[
            (0x1007, "iwwf"),
            (0x100A, "iiwfww"),
            (0x1009, "iiwfwwi"),
            (0x100B, "w"),
            (0x100C, "f"),
            (0x105D, "f"),
            (0x105F, "bb"),
            (0x1066, "Z"),
            (0x08A4, "hvwiJ"),
        ],
    ),
    (
        0x1041,
        &[
            (0x101D, "vzzzzzzzzzzzzzzzz"),
            (0x101D, "vzzzzzzzzzzzzzzzz"),
            (0x101D, "vzzzzzzzzzzzzzzzz"),
            (0x1014, "zzzzzzzzzzzzzzzzfw"),
            (0x1014, "zzzzzzzzzzzzzzzzfw"),
            (0x1025, "bbwiiiiifwww"),
            (0x1035, ""),
            (0x1032, "ww"),
            (0x104F, "wwwwwwwwww"),
        ],
    ),
    (
        0x101D,
        &[
            (0x101F, "dddddn"),
            (0x1020, "wwwf"),
            (0x101E, "bbbbiiiiifww"),
            (0x1021, "v"),
            (0x1021, "v"),
            (0x1007, "iwwf"),
            (0x1007, "iwwf"),
            (0x104E, "w"),
            (0x1026, "w"),
            (0x1062, "wwwwwwwwl"),
            (0x0856, "wwwww"),
            (0x0857, "wwwdf"),
            (0x100A, "iiwfww"),
            (0x08A4, "hvwiJ"),
            (0x08A5, "hiJ"),
        ],
    ),
    (
        0x1014,
        &[
            (0x1017, "wwf"),
            (0x1018, "f"),
            (0x1019, "wwf"),
            (0x101A, "f"),
            (0x101B, "wwf"),
            (0x103E, "fw"),
            (0x1040, "fw"),
            (0x103F, "f"),
            (0x1061, "bbvwwwwdw"),
            (0x103A, "wwwwwwf"),
            (0x1015, "iiiibbf"),
            (0x1006, "pwwf"),
            (0x101C, "v"),
            (0x1007, "iwwf"),
            (0x103D, "w"),
            (0x103D, "w"),
        ],
    ),
    (
        0x1015,
        &[
            (0x1032, "ww"),
            (0x1025, "bbwiiiiifwww"),
            (0x104F, "wwwwwwwwww"),
            (0x08A5, "hiJ"),
        ],
    ),
    (
        0x1025,
        &[
            (0x1026, "w"),
            (0x1027, "vww"),
            (0x1027, "vwp"),
            (0x1051, "zofwm"),
            (0x100D, "ws"),
            (0x1050, "Rww"),
            (0x1032, "ww"),
            (0x086B, "hft"),
            (0x08A5, "hiJ"),
        ],
    ),
    (0x1032, FRAME_RECORDS),
    (0x103D, FRAME_RECORDS),
    (
        0,
        &[
            (0x1065, "v"),
            (0x203, "wwwd"),
            (0x204, "wwwt"),
            (0x27E, "wwwi"),
        ],
    ),
];

const FRAME_RECORDS: &[Layout] = &[
    (0x1007, "iwwf"),
    (0x100A, "iiwfww"),
    (0x1066, "Z"),
    (0x08A4, "hzzwiJ"),
];

impl Noise {
    fn pick(&mut self, limit: usize) -> usize {
        self.state = (self.state * 1_103_515_245 + 12_345) & 0xFFFF_FFFF;
        (self.state >> 8) as usize % limit
    }

    fn some(&mut self) -> bool {
        self.pick(4) > 0
    }

    fn of<T: Copy>(&mut self, list: &[T]) -> T {
        list[self.pick(list.len())]
    }

    /// Mostly a small number, as numbers in files are.
    fn number(&mut self) -> u32 {
        match self.pick(12) {
            0 => self.of(&[
                0xFFFF,
                0x7FFF,
                0x8000,
                0xFFFF_FFFF,
                0x4000,
                0xFFFE,
                0x8000_0000,
            ]),
            1 => self.pick(0x1_0000) as u32,
            2 => (self.pick(0x1_0000) << 16 | self.pick(0x1_0000)) as u32,
            3 | 4 => self.pick(400) as u32,
            _ => self.pick(7) as u32,
        }
    }

    fn double(&mut self) -> f64 {
        self.of(&[
            0.0,
            1.0,
            0.5,
            -1.0,
            2.0,
            3.0,
            12.75,
            1e-9,
            1e20,
            f64::NAN,
            f64::INFINITY,
            -0.25,
            40.0,
            0.1,
        ])
    }

    fn words(&mut self) -> &'static str {
        self.of(&[
            "",
            "a",
            "Data",
            "x<y>&\"'",
            "\0",
            "Größe\u{a0}",
            "line\nbreak",
            "日本",
            "A1",
            "\u{6}",
            "R1C1",
            "0.0 \"kg\"",
            "&L&B&\"Arial,Bold\"left&Rright",
            "\u{1}Book 1.xls",
            "Excel\u{3}Topic",
            "[a.xls]One",
            "🙂 long enough to be cut somewhere",
            "http://a.example/b c.xls",
            "$#,##0.00;[Red]-0",
            "Data",
        ])
    }

    /// Characters, and what says how many there are and how they are stored.
    fn text(&mut self, out: &mut Vec<u8>, length: usize, has_kind: bool) {
        let words = self.words();
        if self.is_old {
            let own: Vec<u8> = words.chars().map(|c| c as u32 as u8).collect();
            out.extend(&(own.len() as u32).to_le_bytes()[..length]);
            out.extend(own);
            return;
        }
        let units: Vec<u16> = words.encode_utf16().collect();
        let is_wide = !has_kind || units.iter().any(|u| *u > 255) || self.pick(5) == 0;
        out.extend(&(units.len() as u32).to_le_bytes()[..length]);
        if has_kind {
            out.push(is_wide.into());
        }
        for unit in units {
            out.extend(&unit.to_le_bytes()[..if is_wide { 2 } else { 1 }]);
        }
    }

    /// A formula, mostly a fine one.
    fn formula(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        for _ in 0..=self.pick(3) {
            self.operand(&mut out);
            match self.pick(6) {
                0 => out.extend([0x15]),
                1 => out.extend([0x12 + self.pick(3) as u8]),
                2 => {
                    self.operand(&mut out);
                    out.push(3 + self.pick(15) as u8);
                }
                3 => {
                    self.operand(&mut out);
                    let function = self.of(&[0, 4, 5, 6, 7, 36, 78, 148, 255, 347, 900]) as u16;
                    out.extend([0x42, 2]);
                    out.extend(function.to_le_bytes());
                }
                4 => {
                    let function = self.of(&[15, 16, 19, 24, 65, 77, 111]) as u16;
                    out.push(0x41);
                    out.extend(function.to_le_bytes());
                }
                _ => {}
            }
        }
        if self.pick(12) == 0 {
            let at = self.pick(out.len());
            out[at] = self.pick(256) as u8;
        }
        out
    }

    fn operand(&mut self, out: &mut Vec<u8>) {
        let kind = self.pick(16);
        let class = 0x20 * (1 + self.pick(3)) as u8;
        match kind {
            0 => {
                out.push(0x17);
                self.text(out, 1, true);
            }
            1 => {
                out.push(0x1F);
                out.extend(self.double().to_le_bytes());
            }
            2 => out.extend([0x1D, self.pick(2) as u8]),
            3 => out.extend([0x1C, self.of(&[0, 7, 15, 23, 29, 36, 42, 9])]),
            4 => out.push(0x16),
            5 | 6 => {
                out.push(0x04 + class + if kind == 5 { 0 } else { 8 });
                self.fields(out, "r");
                self.column(out);
            }
            7 | 8 => {
                out.push(0x05 + class + if kind == 7 { 0 } else { 8 });
                self.fields(out, "rr");
                self.column(out);
                self.column(out);
            }
            9 if !self.is_old => {
                out.push(0x1A + class);
                self.fields(out, "wr");
                self.column(out);
            }
            10 if !self.is_old => {
                out.push(0x1B + class);
                self.fields(out, "wrr");
                self.column(out);
                self.column(out);
            }
            11 => {
                out.push(0x03 + class);
                self.fields(out, if self.is_old { "wzzzzzzzzzzzz" } else { "wzz" });
            }
            12 if !self.is_old => {
                out.push(0x19 + class);
                self.fields(out, "wwzz");
            }
            _ => {
                out.push(0x1E);
                self.fields(out, "w");
            }
        }
    }

    fn column(&mut self, out: &mut Vec<u8>) {
        let col = self.pick(9) as u8;
        out.push(col);
        if !self.is_old {
            out.push(self.of(&[0, 0x40, 0x80, 0xC0]));
        }
    }

    fn area(&mut self, out: &mut Vec<u8>, col_size: usize) {
        let (top, left) = (self.pick(8), self.pick(6));
        let (bottom, right) = (top + self.pick(4), left + self.pick(3));
        let [top, bottom] = if self.pick(25) == 0 {
            [bottom, top]
        } else {
            [top, bottom]
        };
        for row in [top, bottom] {
            out.extend((row as u16).to_le_bytes());
        }
        for col in [left, right] {
            out.extend(&(col as u16).to_le_bytes()[..col_size]);
        }
    }

    fn fields(&mut self, out: &mut Vec<u8>, layout: &str) {
        for part in layout.chars() {
            match part {
                'z' => out.push(0),
                'o' => out.push(self.of(&[1, 2, 2, 2, 3, 0])),
                'v' => out.extend((self.of(&[0, 1, 1, 2, 2, 3, 4, 7]) as u16).to_le_bytes()),
                'p' => out.extend(self.of(&[0xFFFF_u16, 0xFFFF, 0, 1, 2]).to_le_bytes()),
                'q' => out.extend((0x8000 | self.pick(30) as u16).to_le_bytes()),
                'b' => out.push(self.number() as u8),
                'w' => out.extend((self.number() as u16).to_le_bytes()),
                'i' => out.extend(self.number().to_le_bytes()),
                'f' => out.extend((self.pick(0x1_0000) as u16).to_le_bytes()),
                // The flags of an axis with numbers. A logarithmic one chooses its steps and its crossing
                // itself, where Rust forgets that the file has powers of ten.
                'n' => {
                    let flags = self.pick(0x1_0000) as u16;
                    let more = if flags & 0x20 == 0 { 0 } else { 0x1C };
                    out.extend((flags | more).to_le_bytes());
                }
                // The flags of an axis that has no dates. Rust takes their months and years for days.
                'l' => out.extend((self.pick(0x1_0000) as u16 & !0x10).to_le_bytes()),
                'g' => {
                    let flags = self.pick(0x1_0000) << 16 | self.pick(0x1_0000);
                    out.extend((flags as u32).to_le_bytes());
                }
                'd' => out.extend(self.double().to_le_bytes()),
                'r' => out.extend((self.pick(12) as u16).to_le_bytes()),
                'c' => out.extend((self.pick(7) as u16).to_le_bytes()),
                'x' => out.extend((self.pick(24) as u16).to_le_bytes()),
                'R' => out.extend([1, 0]),
                'S' => out.extend([0x28, 0, 0, 0]),
                'T' => out.extend([2, 0]),
                'H' => out.extend([0; 4]),
                'I' => out.extend([0; 40]),
                'h' => out.extend([0; 12]),
                's' => self.text(out, 1, true),
                't' => self.text(out, 2, true),
                'u' => self.text(out, 2, false),
                'U' => self.text(out, 0, false),
                'W' => self.text(out, 4, true),
                'y' => self.text(out, if self.is_old { 1 } else { 2 }, true),
                'k' => {
                    let id = self.of(&[164_u16, 165, 166, 14, 0, 2]);
                    out.extend(id.to_le_bytes());
                    self.fields(out, "y");
                }
                'a' => self.area(out, 2),
                'e' => self.area(out, 1),
                'A' => {
                    let count = 1 + self.pick(3);
                    out.extend((count as u16).to_le_bytes());
                    (0..count).for_each(|_| self.area(out, 2));
                }
                'j' => {
                    let mut own = Vec::new();
                    self.area(&mut own, 2);
                    out.extend(own.chunks(2).flat_map(|n| [n[0], n[1], 0, 0]));
                }
                'm' | 'M' => {
                    let own = if part == 'M' && self.pick(3) == 0 {
                        Vec::new()
                    } else {
                        self.formula()
                    };
                    out.extend((own.len() as u16).to_le_bytes());
                    if part == 'M' {
                        out.extend([0; 2]);
                    }
                    out.extend(own);
                }
                // A cell with a shared formula, an array or a table.
                'X' => {
                    out.extend([5, 0, self.of(&[1, 1, 2])]);
                    self.fields(out, "rc");
                }
                // A result that is no number.
                'E' => out.extend([
                    self.pick(5) as u8,
                    0,
                    self.of(&[0, 1, 7, 42]),
                    0,
                    0,
                    0,
                    255,
                    255,
                ]),
                'F' => self.comparison(out),
                'P' if self.is_old => self.text(out, 1, true),
                'P' => {
                    let count = self.pick(4);
                    out.extend((count as u16).to_le_bytes());
                    for _ in 0..count {
                        self.fields(out, "ccc");
                    }
                }
                'N' => self.name(out),
                'K' => {
                    let first = self.pick(3) as u8;
                    let last = first + self.pick(3) as u8;
                    out.extend([last, first]);
                    self.fields(out, "r");
                    (first..=last).for_each(|_| self.known(out));
                }
                'B' => match self.pick(4) {
                    0 => out.extend([2, 0, 1, 4]),
                    1 => out.extend([1, 0, 1, 0x3A]),
                    _ => {
                        let sheets = self.pick(3);
                        out.extend((sheets as u16).to_le_bytes());
                        (0..=sheets).for_each(|_| self.fields(out, "t"));
                    }
                },
                'G' => {
                    let names: Vec<u16> = ["Data", "a", "note"].concat().encode_utf16().collect();
                    out.extend([4, 0, 5, 0, 0]);
                    out.extend(names[..4].iter().map(|u| *u as u8));
                    out.push(0);
                    out.extend(names[4..].iter().map(|u| *u as u8));
                }
                'C' => {
                    let count = self.pick(4);
                    out.extend((count as u16).to_le_bytes());
                    (0..count).for_each(|_| self.extension(out));
                }
                'D' => {
                    let count = self.pick(5);
                    out.extend((count as u16).to_le_bytes());
                    (0..count).for_each(|_| self.change(out));
                }
                'O' => self.old_change(out),
                'Y' => {
                    // The formulas come after the look, and so do their sizes here.
                    out.extend([self.of(&[1, 2]), self.pick(9) as u8, 3, 0, 3, 0]);
                }
                'L' => self.link(out),
                'V' => self.table(out),
                'Q' => self.rule(out),
                'Z' => out.extend(
                    self.properties(&[0x180, 0x181, 0x183, 0x184, 0x185, 0x18B, 0x18C, 0x1BF]),
                ),
                'J' => {
                    let xml = self.of(&[
                        "<a><a:solidFill><a:srgbClr val=\"FF0000\"/></a:solidFill><a:ln w=\"12\"/></a>",
                        "<c:spPr xmlns:c=\"c\"><a:noFill/>text &amp; more<!-- no --></c:spPr>",
                        "<a><b:c/></a>",
                        "<a r:id=\"1\"/>",
                        "<a><a:p x=\"a&quot;b\" y=\"'\">  </a:p></a>\0\0",
                        "<a>",
                    ]);
                    out.extend((xml.len() as u32).to_le_bytes());
                    out.extend(xml.bytes());
                }
                other => unreachable!("no field is called {other}"),
            }
        }
    }

    fn known(&mut self, out: &mut Vec<u8>) {
        let kind = self.of(&[0, 1, 2, 4, 16]);
        out.push(kind);
        if kind == 2 {
            self.fields(out, "t");
        } else {
            self.fields(out, "d");
        }
    }

    fn name(&mut self, out: &mut Vec<u8>) {
        let is_built_in = self.pick(3) == 0;
        let mut name = Vec::new();
        self.text(&mut name, 1, true);
        // Blood gives names that are cells an underscore, so there is none here.
        let end = name.len() - 1;
        if name.ends_with(b"A1") {
            name[end] = b'b';
        } else if name.ends_with(b"A\x001\0") {
            name[end - 1] = b'b';
        }
        if is_built_in {
            let own = self.of(&[6, 7, 13, 13, 1, 20]);
            name = if self.is_old {
                vec![1, own]
            } else {
                vec![1, 0, own]
            };
        }
        let formula = self.formula();
        let flags =
            self.of(&[0_u16, 0, 1, 2, 0xE, 0x40, 0x1000]) | if is_built_in { 0x20 } else { 0 };
        out.extend(flags.to_le_bytes());
        out.push(self.of(&[0, 0, 65]));
        out.push(name.remove(0));
        out.extend((formula.len() as u16).to_le_bytes());
        out.extend([0, 0, self.pick(3) as u8, 0, 0, 0, 0, 0]);
        out.extend(name);
        out.extend(formula);
    }

    /// A color with its kind and its shade.
    fn color(&mut self, out: &mut Vec<u8>) {
        out.extend([self.pick(5) as u8, 0]);
        self.fields(out, "wizzzzzzzz");
    }

    fn sized(&mut self, out: &mut Vec<u8>, kind: u16, own: &[u8]) {
        out.extend(kind.to_le_bytes());
        out.extend((own.len() as u16 + 4).to_le_bytes());
        out.extend(own);
    }

    fn extension(&mut self, out: &mut Vec<u8>) {
        let kind = self.of(&[4, 5, 6, 7, 8, 9, 10, 11, 13, 14, 15, 3]);
        let mut own = Vec::new();
        match kind {
            6 => {
                self.fields(&mut own, "bzzzddddd");
                let count = self.pick(4) as u32;
                own.extend(count.to_le_bytes());
                (0..count).for_each(|_| self.fields(&mut own, "vidd"));
            }
            14 | 15 => self.fields(&mut own, "w"),
            _ => self.color(&mut own),
        }
        self.sized(out, kind, &own);
    }

    fn change(&mut self, out: &mut Vec<u8>) {
        let kind = self.pick(46) as u16;
        let mut own = Vec::new();
        match kind {
            1 | 2 | 5 | 21 => self.fields(&mut own, "bbwi"),
            6..=10 => self.fields(&mut own, "bbwiw"),
            24 | 38 => self.fields(&mut own, "u"),
            _ => self.fields(&mut own, "wdi"),
        }
        self.sized(out, kind, &own);
    }

    fn old_change(&mut self, out: &mut Vec<u8>) {
        let parts = self.pick(64) as u32;
        let kept = (self.pick(0x1_0000) << 4 | self.pick(16)) as u32 & 0x7_FFFF;
        out.extend((parts << 25 | kept).to_le_bytes());
        let has = |bit: u32| parts >> bit & 1 != 0;
        self.fields(out, "zz");
        if has(0) {
            self.fields(out, "zb");
        }
        if has(1) {
            let mut name = Vec::new();
            self.text(&mut name, 1, true);
            name.resize(64, 0);
            out.extend(name);
            self.fields(out, "igwwbzzziiiiii");
            out.extend([0; 14]);
        }
        if has(2) {
            self.fields(out, "bbbzi");
        }
        if has(3) {
            self.fields(out, "gg");
        }
        if has(4) {
            self.fields(out, "g");
        }
        if has(5) {
            self.fields(out, "f");
        }
        // The formulas of an older rule, or more that is newer.
        self.fields(out, "mzzzz");
        out.extend([0; 2]);
    }

    fn comparison(&mut self, out: &mut Vec<u8>) {
        out.extend([self.of(&[0, 2, 4, 4, 8, 12, 14]), 1 + self.pick(6) as u8]);
        self.fields(out, "d");
    }

    fn link(&mut self, out: &mut Vec<u8>) {
        const URL: [u8; 16] = [
            0xE0, 0xC9, 0xEA, 0x79, 0xF9, 0xBA, 0xCE, 0x11, 0x8C, 0x82, 0, 0xAA, 0, 0x4B, 0xA9,
            0x0B,
        ];
        const FILE: [u8; 16] = [3, 3, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];
        let flags = self.of(&[1_u32, 3, 8, 9, 0x14 | 1, 0x80 | 1, 0x100 | 1, 0x1B, 0xFFFF]);
        out.extend([0; 16]);
        out.extend([2, 0, 0, 0]);
        out.extend(flags.to_le_bytes());
        let text = |own: &str, out: &mut Vec<u8>| {
            let units: Vec<u16> = own.encode_utf16().chain([0]).collect();
            out.extend((units.len() as u32).to_le_bytes());
            out.extend(units.iter().flat_map(|u| u.to_le_bytes()));
        };
        for bit in [4, 7] {
            if flags >> bit & 1 != 0 {
                text(self.words(), out);
            }
        }
        if flags & 1 != 0 && flags & 0x100 == 0 {
            if self.some() {
                let own: Vec<u8> = self
                    .words()
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect();
                out.extend(URL);
                out.extend((own.len() as u32).to_le_bytes());
                out.extend(own);
            } else {
                out.extend(FILE);
                out.extend([1, 0, 6, 0, 0, 0]);
                out.extend(b"a\\b.x\0");
                out.extend([0; 28]);
            }
        } else if flags & 1 != 0 {
            text(self.words(), out);
        }
        if flags & 8 != 0 {
            text("Data!A1", out);
        }
    }

    fn table(&mut self, out: &mut Vec<u8>) {
        out.extend([0; 7]);
        out.extend([1, 0]);
        out.extend([0; 6]);
        self.area(out, 2);
        let source = self.of(&[0_u32, 0, 0, 1, 3]);
        let has_header = self.pick(4) > 0;
        out.extend(source.to_le_bytes());
        out.extend((self.pick(4) as u32).to_le_bytes());
        out.extend([has_header.into(), 0, 0, 0, self.pick(2) as u8, 0, 0, 0]);
        out.extend([0; 12]);
        let flags = self.of(&[0_u32, 2, 2, 0x10_4000, 0x200]);
        out.extend(flags.to_le_bytes());
        out.extend([0; 32]);
        self.fields(out, "t");
        let count = self.pick(3);
        out.extend((count as u16).to_le_bytes());
        if flags >> 14 & 1 != 0 {
            self.fields(out, "tt");
        }
        for _ in 0..count {
            let own = self.of(&[0_u32, 1, 3, 4, 8, 0x80, 0x400, 0x100]);
            out.extend([0; 12]);
            self.fields(out, "izzzzzzzz");
            out.extend(own.to_le_bytes());
            out.extend([0; 8]);
            self.fields(out, "tt");
            if own & 1 != 0 {
                let mut filter = Vec::new();
                self.fields(&mut filter, "cfFF");
                out.extend((filter.len() as u32).to_le_bytes());
                out.extend([0; 2]);
                out.extend(filter);
            }
            if own & 4 != 0 {
                self.fields(out, "Rzzzzzzzzt");
            }
            if own & 0x88 != 0 {
                self.fields(out, "m");
            }
            if own & 0x400 != 0 {
                self.fields(out, "t");
            }
            if source == 3 {
                out.extend([0; 4]);
            }
            if !has_header {
                out.extend([0; 4]);
            }
        }
    }

    fn rule(&mut self, out: &mut Vec<u8>) {
        let kind = self.of(&[1, 2, 3, 4, 5, 6, 7]);
        let formulas = [0; 2].map(|_| {
            if self.pick(3) == 0 {
                self.formula()
            } else {
                Vec::new()
            }
        });
        out.extend([kind, self.pick(9) as u8]);
        for own in &formulas {
            out.extend((own.len() as u16).to_le_bytes());
        }
        if self.some() {
            out.extend([0; 6]);
        } else {
            let mut look = Vec::new();
            self.old_change(&mut look);
            out.extend((look.len() as u32).to_le_bytes());
            out.extend(look);
        }
        out.extend(formulas.concat());
        self.fields(out, "zzbwv");
        out.push(16);
        self.fields(out, "bw");
        out.extend([0; 13]);
        let mark = |noise: &mut Self, out: &mut Vec<u8>| {
            let own = noise.of(&[1, 2, 3, 4, 5, 7]);
            out.push(own);
            if noise.pick(3) == 0 {
                noise.fields(out, "m");
            } else {
                out.extend([0; 2]);
                if own != 2 && own != 3 {
                    noise.fields(out, "d");
                }
            }
        };
        match kind {
            3 => {
                let count = self.of(&[2, 3, 3, 1]);
                out.extend([0, 0, 0, count, count, 0]);
                for _ in 0..count {
                    mark(self, out);
                    self.fields(out, "d");
                }
                for _ in 0..count {
                    self.fields(out, "dvzzid");
                }
            }
            4 => {
                self.fields(out, "zzzbbbvzzid");
                mark(self, out);
                mark(self, out);
            }
            6 => {
                let count = self.of(&[3, 4, 5]);
                out.extend([0, 0, 0, count]);
                self.fields(out, "bb");
                for _ in 0..count {
                    mark(self, out);
                    self.fields(out, "bzzzz");
                }
            }
            _ => {}
        }
    }

    /// Some properties of a shape, texts among them.
    fn properties(&mut self, ids: &[u16]) -> Vec<u8> {
        let mut head = Vec::new();
        let mut more = Vec::new();
        let count = self.pick(ids.len().min(12) + 1);
        for _ in 0..count {
            let id = self.of(ids);
            if matches!(id, 0xC0 | 0x380 | 0x381) {
                let own: Vec<u8> = self
                    .words()
                    .encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect();
                head.extend((id | 0x8000).to_le_bytes());
                head.extend((own.len() as u32).to_le_bytes());
                more.extend(own);
            } else {
                head.extend(id.to_le_bytes());
                let value = match self.pick(4) {
                    0 => self.number(),
                    1 => 0x0800_0000 | self.pick(90) as u32,
                    2 => self.pick(0x1_0000) as u32 * 20,
                    _ => self.pick(10) as u32,
                };
                head.extend(value.to_le_bytes());
            }
        }
        head.extend(more);
        piece((count as u16) << 4 | 3, 0xF00B, &head)
    }

    fn record(&mut self, (kind, layout): Layout) -> Vec<u8> {
        let mut own = Vec::new();
        self.fields(&mut own, layout);
        // Now and then a record is too short.
        if self.pick(40) == 0 {
            own.truncate(self.pick(own.len() + 1));
        }
        record(kind, &own)
    }

    fn chart_part(&mut self, layout: Layout, depth: usize) -> Vec<u8> {
        let own = self.record(layout);
        let found = CHART_RECORDS.iter().find(|c| c.0 == layout.0);
        let Some((_, list)) = found.filter(|_| depth < 5) else {
            return own;
        };
        let count = self.pick(if depth < 3 { 9 } else { 5 });
        let inner: Vec<_> = (0..count)
            .map(|_| {
                let next = self.of(list);
                self.chart_part(next, depth + 1)
            })
            .collect();
        part(own, &inner)
    }

    fn chart(&mut self) -> Vec<Vec<u8>> {
        let mut out = vec![self.chart_part((0x1002, "iiii"), 0)];
        for _ in 0..self.pick(20) {
            let next = self.of(CHART_RECORDS[10].1);
            out.push(self.record(next));
        }
        out
    }

    fn drawn(&mut self) -> Vec<Vec<u8>> {
        const IDS: [u16; 46] = [
            0x4, 0x7F, 0x81, 0x82, 0x83, 0x84, 0x85, 0xC0, 0xC2, 0xC3, 0xFF, 0x100, 0x101, 0x104,
            0x4104, 0x108, 0x109, 0x10A, 0x13F, 0x147, 0x148, 0x149, 0x17F, 0x180, 0x181, 0x182,
            0x183, 0x184, 0x186, 0x4186, 0x18B, 0x18C, 0x1BF, 0x1C0, 0x1C4, 0x1CB, 0x1CD, 0x1CE,
            0x1D0, 0x1D1, 0x1FF, 0x201, 0x23F, 0x380, 0x381, 0x3BF,
        ];
        let mut shapes = Vec::new();
        for id in 1..=1 + self.pick(6) as u16 {
            let kind = self.of(&[1, 1, 3, 20, 33, 75, 75, 136, 144, 201, 202, 202, 61, 0]);
            let corners = [
                self.pick(5),
                self.pick(8),
                5 + self.pick(5),
                8 + self.pick(9),
            ]
            .map(|n| n as u16);
            let mut own = [
                piece(
                    kind << 4 | 2,
                    0xF00A,
                    &data().u32(&[1_024 + u32::from(id), 0xA00]).0,
                ),
                self.properties(&IDS),
                piece(
                    0,
                    0xF010,
                    &data()
                        .u16(&[
                            id % 4,
                            corners[0],
                            90,
                            corners[1],
                            7,
                            corners[2],
                            500,
                            corners[3],
                            40,
                        ])
                        .0,
                ),
                piece(0, 0xF011, &[]),
            ]
            .concat();
            own = piece(15, 0xF004, &own);
            let what = self.of(&[1, 2, 5, 5, 6, 7, 8, 8, 0x19, 0x19, 0x14, 0x0B]);
            let action = if self.pick(3) == 0 {
                self.formula()
            } else {
                Vec::new()
            };
            let mut records = vec![object(what, id, &action)];
            if what == 5 {
                records.push(start(0x600, 0x20));
                records.extend(self.chart());
                records.push(record(0x0A, &[]));
            } else if self.some() {
                let words = self.of(&["Hello world", "a\nb", "Run"]);
                let at = self.pick(9) as u16;
                records.extend(text(
                    words,
                    &[(0, self.number() as u16), (at, self.pick(9) as u16)],
                ));
            }
            if what == 0x19 {
                records.push(note(self.pick(9) as u16, self.pick(5) as u16, id, "Ann"));
            }
            shapes.push((own, records));
        }
        // The last shapes can be in a group, or in groups inside of each other.
        for _ in 0..self.pick(3) {
            let from = self.pick(shapes.len());
            let list = &mut shapes[from..];
            let mut anchor = piece(0, 0xF010, &data().u16(&[1, 1, 0, 2, 0, 6, 0, 12, 0]).0);
            if self.pick(2) == 0 {
                anchor.extend(piece(0, 0xF00F, &data().u32(&[10, 20, 500, 400]).0));
            }
            let members: Vec<_> = list.iter().map(|s| s.0.clone()).collect();
            let own = [
                piece(1, 0xF009, &data().u32(&[0, 0, 1_000, self.of(&[0, 900])]).0),
                piece(2, 0xF00A, &data().u32(&[1_024 + 40 + from as u32, 0x201]).0),
                self.properties(&IDS),
                anchor,
            ]
            .concat();
            let own = piece(15, 0xF004, &own);
            let size = own.len() + members.concat().len();
            let head = data().u16(&[15, 0xF003]).u32(&[size as u32]).0;
            list[0].0 = [head, own, std::mem::take(&mut list[0].0)].concat();
        }
        drawing(&shapes)
    }

    /// The pictures of the workbook, and what its shapes have in common.
    fn pictures(&mut self) -> Vec<Vec<u8>> {
        let mut list = Vec::new();
        for _ in 0..self.pick(6) {
            let kind = self.of(&[6_u16, 6, 7, 7, 5, 3, 2, 4]);
            let mut own = vec![self.pick(256) as u8; 16];
            match kind {
                2..=4 => {
                    let drawing = [self.pick(256) as u8; 40];
                    own.extend(
                        data()
                            .u32(&[40, 0, 0, 100, 90, 0, 0, 40])
                            .u8(&[0xFE, 0xFE])
                            .u8(&drawing)
                            .0,
                    );
                }
                5 => own.extend([&[9, 0xFF, 0xD8, 0xFF, 0xE0, 0, 16][..], b"JFIF\0"].concat()),
                6 => {
                    let page = crate::render::RasterPage {
                        width: 3,
                        height: 2,
                        rgba: [9, self.pick(256) as u8, 7, 255].repeat(6),
                    };
                    own.push(1);
                    own.extend(crate::render::encode_png(&page).unwrap());
                }
                _ => {
                    // A pattern of eight by eight points in two colors.
                    let rows = [0; 8].map(|_| self.of(&[0x88_u8, 0x22, 0xFF, 0, 0x55, 0xAA]));
                    let own_head = data()
                        .u8(&[2])
                        .u32(&[40, 8, 8])
                        .u16(&[1, 1])
                        .u32(&[0, 0, 0, 0, 0, 0]);
                    let own_head = own_head.u32(&[0, 0xFF_FFFF]).0;
                    own.extend(own_head);
                    own.extend(rows.iter().flat_map(|r| [*r, 0, 0, 0]));
                }
            }
            let instance = [0x3D4, 0x216, 0x542, 0x46A, 0x6E0, 0x7A8][usize::from(kind) - 2];
            let picture = piece(instance << 4, 0xF018 + kind, &own);
            let entry = data()
                .u8(&[kind as u8; 2])
                .u8(&[7; 16])
                .u16(&[0])
                .u32(&[picture.len() as u32, 1, 0])
                .u8(&[0; 4])
                .u8(&picture);
            list.push(piece(kind << 4 | 2, 0xF007, &entry.0));
        }
        let store = piece((list.len() as u16) << 4 | 15, 0xF001, &list.concat());
        let defaults = self.properties(&[0x181, 0x1C0, 0x1CB, 0x1BF, 0x1FF, 0xBF, 0x81]);
        continued(0xEB, &piece(15, 0xF000, &[store, defaults].concat()), 0x3C)
    }

    /// A list of shared texts, which can go on in more records.
    fn strings(&mut self) -> Vec<Vec<u8>> {
        let count = self.pick(9) as u32;
        let mut records = vec![[count.to_le_bytes(), count.to_le_bytes()].concat()];
        for _ in 0..count {
            let mut own = Vec::new();
            self.text(&mut own, 2, true);
            match self.pick(4) {
                0 => {
                    own[2] |= 8;
                    own.splice(3..3, [2, 0]);
                    self.fields(&mut own, "zzwww");
                }
                1 => {
                    own[2] |= 4;
                    own.splice(3..3, [28, 0, 0, 0]);
                    // How the text is read aloud.
                    own.extend([1, 0, 24, 0]);
                    self.fields(&mut own, "ww");
                    own.extend([
                        1, 0, 2, 0, 2, 0, 0xCA, 0x30, 0xAB, 0x30, 0, 0, 0, 0, 1, 0, 0, 0,
                    ]);
                    own.extend([0; 2]);
                }
                _ => {}
            }
            let last = records.len() - 1;
            if self.pick(3) > 0 {
                records[last].extend(own);
                continue;
            }
            // Characters that go on in the next record say again how they are stored.
            let is_wide = own[2] & 1;
            let length = usize::from(u16::from_le_bytes([own[0], own[1]]));
            let is_plain = own[2] & 12 == 0;
            let cut = if is_plain && length > 1 {
                3 + (1 + self.pick(length - 1)) * (1 + usize::from(is_wide))
            } else {
                0
            };
            records[last].extend(&own[..cut]);
            let mut rest = if cut > 0 { vec![is_wide] } else { Vec::new() };
            rest.extend(&own[cut..]);
            records.push(rest);
        }
        let kinds = [0xFC].into_iter().chain(std::iter::repeat(0x3C));
        kinds
            .zip(records)
            .map(|(kind, own)| record(kind, &own))
            .collect()
    }
}

/// A long record goes on in the ones after it.
fn continued(kind: u16, content: &[u8], next: u16) -> Vec<Vec<u8>> {
    let kinds = std::iter::once(kind).chain(std::iter::repeat(next));
    kinds
        .zip(content.chunks(300))
        .map(|(kind, own)| record(kind, own))
        .collect()
}

/// A workbook with random records of every kind that the reader knows.
fn made_workbook(seed: u64) -> Vec<u8> {
    let noise = &mut Noise {
        state: seed * 48_271 + 11,
        is_old: seed % 5 == 4,
    };
    let version = if noise.is_old { 0x500 } else { 0x600 };
    let mut before = Vec::new();
    if noise.is_old {
        let page = noise.of(&[1_252_u16, 1_251, 932, 0x8000, 1_250]);
        before.push(data().u16(&[page]).record(0x42));
    } else {
        before.extend(usual_formats());
    }
    for _ in 0..noise.pick(30) {
        let own = noise.of(&GLOBAL_RECORDS);
        before.push(noise.record(own));
    }
    if noise.pick(3) == 0 {
        let colors: Vec<u32> = (0..56).map(|_| noise.pick(0x100_0000) as u32).collect();
        before.push(data().u16(&[56]).u32(&colors).record(0x92));
    }
    let mut after = Vec::new();
    if !noise.is_old {
        after.extend(noise.strings());
        after.extend(own_links());
        if noise.some() {
            after.extend(noise.pictures());
        }
    }
    for _ in 0..noise.pick(12) {
        let own = noise.of(&GLOBAL_RECORDS);
        after.push(noise.record(own));
    }
    let mut sheets = Vec::new();
    for name in &["Data", "Two", "x<y"][..=noise.pick(3)] {
        if noise.pick(4) == 0 && !noise.is_old {
            let records = noise.chart();
            sheets.push(SheetPart {
                name,
                kind: 2,
                records,
            });
            continue;
        }
        let mut records = Vec::new();
        for _ in 0..noise.pick(70) {
            let own = noise.of(&SHEET_RECORDS);
            records.push(noise.record(own));
            // Rust writes every pane that a damaged view has, and Blood only the first.
            let is_pane = |r: &&Vec<u8>| r[..2] == [0x41, 0];
            if records.iter().filter(is_pane).count() > 1 {
                records.pop();
            }
        }
        if noise.some() {
            records.extend(noise.drawn());
        }
        sheets.push(SheetPart {
            name,
            kind: 0,
            records,
        });
    }
    workbook(version, &before, &after, &sheets)
}

/// How many workbooks of random records there are among the fixtures.
const MADE: u64 = 25;
/// How many damaged workbooks there are.
const DAMAGED: usize = 1_400;

fn fixtures() -> [Vec<u8>; 2] {
    [
        include_bytes!("../../tests/fixtures/workbook.xls").to_vec(),
        include_bytes!("../../tests/fixtures/macros.xls").to_vec(),
    ]
}

/// The workbooks that the tests of the reader build.
fn built() -> [Vec<u8>; 5] {
    [
        drawn_workbook(),
        every_kind(),
        shared_formulas(),
        settings(),
        old_workbook(),
    ]
}

fn converted(file: &[u8], keeps_macros: bool) -> Result<crate::sheets::older::Converted, String> {
    crate::sheets::older::convert_for(file, "a.xls", keeps_macros).expect("an .xls")
}

/// A part as text. The points of a picture can be packed in many ways, so they are compared as they
/// are when unpacked.
fn shown(name: &str, content: Vec<u8>) -> String {
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
    if name.ends_with(".png")
        && let Ok(image) = crate::render::image::ImageData::decode(&content)
    {
        return format!("{} by {}: {}", image.width, image.height, hex(&image.rgba));
    }
    String::from_utf8(content).unwrap_or_else(|e| hex(e.as_bytes()))
}

/// The parts of a new workbook but its macros, which can be packed in many ways as well.
fn shown_parts(new: &crate::sheets::older::Converted) -> Vec<(String, String)> {
    let parts = parts_of(&new.bytes).into_iter();
    let parts = parts.filter(|(name, _)| name != "xl/vbaProject.bin");
    parts
        .map(|(name, content)| {
            let text = shown(&name, content);
            (name, text)
        })
        .collect()
}

/// A checksum of all parts of a new workbook, without its notes.
fn sum_of(new: &crate::sheets::older::Converted) -> String {
    let mut all = String::new();
    for (name, text) in shown_parts(new) {
        all.push_str(&name);
        all.push_str(&text);
    }
    crate::sha256_hex(all.as_bytes())[..12].to_owned()
}

/// Whether a chart has several labels for one point. Blood writes one.
fn has_double_labels(new: &crate::sheets::older::Converted) -> bool {
    shown_parts(new).iter().any(|(name, text)| {
        name.starts_with("xl/charts/")
            && text.split("</c:ser>").any(|series| {
                let ids = series.split("<c:dLbl><c:idx val=\"").skip(1);
                let mut ids: Vec<_> = ids.map(|id| id.split('"').next()).collect();
                let count = ids.len();
                ids.sort();
                ids.dedup();
                ids.len() < count
            })
    })
}

/// Workbooks with all their new parts, and ones with random records with a checksum.
#[test]
fn workbooks() {
    // Most of a small file is empty, which is zeros or ones.
    let base64 = |file: &[u8]| {
        let text = data_encoding::BASE64.encode(file);
        text.replace(&"A".repeat(64), "*")
            .replace(&"/".repeat(64), "-")
    };
    let mut cases = Vec::new();
    for (i, file) in fixtures().iter().chain(&built()).enumerate() {
        let keeps_macros = i != 2;
        let new = converted(file, keeps_macros).unwrap();
        let own = (i > 1).then(|| base64(file));
        cases.push(json!([
            own,
            keeps_macros,
            new.has_macros,
            new.notes,
            // The second one is the first one with macros.
            if i == 1 {
                json!(sum_of(&new))
            } else {
                json!(shown_parts(&new))
            }
        ]));
    }
    for seed in 0..MADE {
        let file = made_workbook(seed);
        let new = converted(&file, true).unwrap();
        assert!(!has_double_labels(&new), "{seed}");
        cases.push(json!([
            base64(&file),
            true,
            new.has_macros,
            new.notes,
            sum_of(&new)
        ]));
    }
    lines("workbooks.json", &cases);
}

/// Damages the records of a workbook where they are in the file. Blood does the same to its copy.
fn damage_in_place(noise: &mut Noise, records: &mut [u8]) {
    let length = records.len();
    match noise.pick(6) {
        0 => {
            // A stretch that is missing.
            let at = noise.pick(length);
            let size = noise.pick(200).min(length - at);
            records.copy_within(at + size.., at);
            records[length - size..].fill(0);
        }
        1 => {
            let at = noise.pick(length - 4);
            records[at..at + 4].fill(255);
        }
        2 => {
            // A stretch that is there twice.
            let at = noise.pick(length);
            let size = noise.pick(200).min(length - at);
            records.copy_within(at..length - size, at + size);
        }
        _ => {
            for _ in 0..=noise.pick(8) {
                let at = noise.pick(length);
                records[at] = noise.pick(256) as u8;
            }
        }
    }
}

/// Where the records of a workbook are in its file, and how many bytes they have.
fn place_of_records(file: &[u8]) -> (usize, usize) {
    let mut all = cfb::CompoundFile::open(std::io::Cursor::new(file)).unwrap();
    let name = ["Workbook", "Book"].into_iter().find(|n| all.exists(n));
    let mut stream = Vec::new();
    let mut open = all.open_stream(name.unwrap()).unwrap();
    std::io::Read::read_to_end(&mut open, &mut stream).unwrap();
    let mut places = file.windows(stream.len()).enumerate();
    let at = places.find(|(_, own)| *own == stream).unwrap().0;
    (at, stream.len())
}

/// Checksums of what becomes of damaged workbooks with the numbers of their notes, or the message
/// when nothing does. There is nothing for those where Rust stops in tests, or where Blood differs
/// on purpose. All notes are at the end.
#[test]
fn damaged() {
    let mut files = [fixtures().to_vec(), built().to_vec()].concat();
    files.extend((0..MADE).map(made_workbook));
    let places: Vec<_> = files.iter().map(|f| place_of_records(f)).collect();
    let mut cases = vec![json!(places)];
    let mut notes: Vec<String> = Vec::new();
    for seed in 0..DAMAGED {
        let noise = &mut Noise {
            state: seed as u64 * 48_271 + 11,
            is_old: false,
        };
        let mut file = files[seed % files.len()].clone();
        let (at, length) = places[seed % files.len()];
        for _ in 0..=noise.pick(3) {
            damage_in_place(noise, &mut file[at..at + length]);
        }
        cases.push(match std::panic::catch_unwind(|| converted(&file, true)) {
            Ok(Ok(new)) if !has_double_labels(&new) => {
                let own = new.notes.iter().map(|note| {
                    notes.iter().position(|n| n == note).unwrap_or_else(|| {
                        notes.push(note.clone());
                        notes.len() - 1
                    })
                });
                let own: Vec<usize> = own.collect();
                json!([sum_of(&new), own])
            }
            Ok(Err(e)) => json!(e),
            _ => Value::Null,
        });
    }
    cases.push(json!(notes));
    lines("damaged.json", &cases);
}

fn lines(name: &str, cases: &[Value]) {
    let lines: Vec<String> = cases.iter().map(Value::to_string).collect();
    super::expect("sheet_xls", name, format!("[\n{}\n]\n", lines.join(",\n")));
}

/// All parts of a new workbook, sorted by their names.
fn parts_of(file: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(file)).unwrap();
    let mut parts: Vec<_> = (0..archive.len())
        .map(|i| {
            let mut entry = archive.by_index(i).unwrap();
            let mut content = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut content).unwrap();
            (entry.name().unwrap().into_owned(), content)
        })
        .collect();
    parts.sort();
    parts
}
