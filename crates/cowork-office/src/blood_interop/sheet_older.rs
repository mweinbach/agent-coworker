//! Fixtures for `blood/sheet_older`, see [`super`].

use serde_json::{Value, json};

use super::expect;
use crate::sheets::xml::Element;

// What the older formats share is private in its module, so this loads those of its files that need
// nothing else that is private.
#[path = "../sheets/older"]
#[allow(dead_code, clippy::duplicate_mod)]
mod shared {
    #[path = "bytes.rs"]
    pub mod bytes;
    #[path = "changes.rs"]
    pub mod changes;
    #[path = "corners.rs"]
    pub mod corners;
    #[path = "formula.rs"]
    pub mod formula;
    #[path = "functions.rs"]
    pub mod functions;
    #[path = "looks.rs"]
    pub mod looks;
    #[path = "runs.rs"]
    pub mod runs;
}

use shared::bytes::Bytes;
use shared::changes::{number_format, read_change};
use shared::corners::Corner;
use shared::formula::{Formulas, Names, Offsets, TableName, Tokens, Version, sheet_prefix};
use shared::looks::*;
use shared::runs::run_look;

const AREA: &str = "sheet_older";

/// Numbers that look random and are the same in Blood.
struct Noise(u64);

impl Noise {
    fn pick(&mut self, limit: u64) -> u64 {
        self.0 = (self.0 * 1_103_515_245 + 12_345) & 0xFFFF_FFFF;
        (self.0 >> 8) % limit
    }

    fn flag(&mut self) -> bool {
        self.pick(2) == 1
    }

    fn some(&mut self) -> bool {
        self.pick(3) > 0
    }

    fn number(&mut self) -> f64 {
        const NUMBERS: [f64; 12] = [
            0.0,
            0.5,
            1.0,
            -1.0,
            12.75,
            1e-9,
            1e20,
            f64::NAN,
            f64::INFINITY,
            -0.25,
            400.0,
            0.1,
        ];
        NUMBERS[self.pick(12) as usize]
    }

    fn text(&mut self) -> &'static str {
        const TEXTS: [&str; 11] = [
            "",
            "a",
            " b ",
            "x<y>&\"'",
            "_x0041_",
            "Größe\u{a0}",
            "line\nbreak",
            "日本",
            "A1",
            "=1+1",
            "R1C1",
        ];
        TEXTS[self.pick(11) as usize]
    }

    fn color(&mut self) -> Color {
        let tone = match self.pick(5) {
            0 => Tone::Auto,
            1 => Tone::Indexed(self.pick(90) as u32),
            2 => Tone::Indexed(self.pick(100_000) as u32),
            3 => Tone::Rgb([0; 3].map(|_| self.pick(256) as u8)),
            _ => Tone::Theme(self.pick(14) as u32),
        };
        Color {
            tone,
            tint: self.number(),
        }
    }

    fn font(&mut self) -> Font {
        Font {
            name: self.text().into(),
            size: self.number(),
            bold: self.flag(),
            italic: self.flag(),
            strike: self.flag(),
            outline: self.flag(),
            shadow: self.flag(),
            condense: self.flag(),
            extend: self.flag(),
            underline: self.pick(40) as u8,
            script: self.pick(4) as u16,
            family: self.pick(8) as u8,
            charset: self.pick(200) as u8,
            scheme: self.pick(4) as u8,
            color: self.some().then(|| self.color()),
        }
    }

    fn fill(&mut self) -> Fill {
        let gradient = (self.pick(3) == 0).then(|| Gradient {
            is_path: self.flag(),
            degree: self.number(),
            inner: [0; 4].map(|_| self.number()),
            stops: (0..self.pick(4))
                .map(|_| (self.number(), self.color()))
                .collect(),
        });
        Fill {
            pattern: self.some().then(|| self.pick(21) as u32),
            front: self.some().then(|| self.color()),
            back: self.some().then(|| self.color()),
            gradient,
        }
    }

    fn edge(&mut self) -> Option<Edge> {
        self.some().then(|| Edge {
            line: self.pick(16) as u32,
            color: self.some().then(|| self.color()),
        })
    }

    fn border(&mut self) -> Border {
        Border {
            left: self.edge(),
            right: self.edge(),
            top: self.edge(),
            bottom: self.edge(),
            diagonal: self.edge(),
            vertical: self.edge(),
            horizontal: self.edge(),
            is_up: self.flag(),
            is_down: self.flag(),
        }
    }

    fn align(&mut self) -> Align {
        Align {
            horizontal: self.some().then(|| self.pick(10) as u8),
            vertical: self.some().then(|| self.pick(7) as u8),
            is_wrapped: self.some().then(|| self.flag()),
            rotation: self.some().then(|| self.pick(260) as u16),
            indent: self.some().then(|| self.pick(300) as u16),
            relative_indent: self.some().then(|| self.pick(40) as i32 - 20),
            justifies_last: self.some().then(|| self.flag()),
            shrinks: self.some().then(|| self.flag()),
            reading_order: self.some().then(|| self.pick(5) as u8),
        }
    }

    fn format(&mut self) -> Format {
        Format {
            number: self.pick(200) as u32,
            font: self.pick(9) as usize,
            fill: self.pick(9) as usize,
            border: self.pick(9) as usize,
            parent: self.some().then(|| self.pick(9) as usize),
            align: self.align(),
            is_locked: self.flag(),
            is_hidden: self.flag(),
            is_quoted: self.flag(),
            has_button: self.flag(),
            used: self.pick(64) as u8,
        }
    }

    /// A list of properties, most of which have the size that belongs to them.
    fn change(&mut self) -> Vec<u8> {
        let count = self.pick(6);
        let mut out = vec![0, 0, count as u8, 0];
        for _ in 0..count {
            let kind = self.pick(48);
            let size = match kind {
                0x01 | 0x02 | 0x05 => 8,
                0x03 => 44,
                0x04 => 18,
                0x06..=0x0C => 10,
                0x18 | 0x26 => 2 + 2 * self.pick(4),
                _ => 1 + self.pick(4),
            };
            out.extend([kind as u8, 0, size as u8 + 4, 0]);
            for i in 0..size {
                let value = match (kind, i) {
                    // The length of a text.
                    (0x18 | 0x26, 0) => (size - 2) / 2,
                    (0x18 | 0x26, i) if i % 2 == 0 => b'a'.into(),
                    (0x18 | 0x26, _) => 0,
                    _ => self.pick(5),
                };
                out.push(value as u8);
            }
        }
        out
    }

    fn looks(&mut self) -> Looks {
        let mut looks = Looks::new();
        for _ in 0..self.pick(4) {
            let code = self.text().to_owned();
            looks.numbers.insert(164 + self.pick(20) as u32, code);
        }
        for _ in 0..self.pick(3) {
            looks.fonts.push(self.font().element("font", "name"));
        }
        for _ in 0..self.pick(5) {
            let fill = looks.add_fill(&self.fill());
            let border = looks.add_border(&self.border());
            let format = Format {
                fill,
                border,
                ..self.format()
            };
            looks.cells.push(format.element());
        }
        for _ in 0..self.pick(3) {
            looks.bases.push(self.format().element());
            looks.styles.push(self.style().element());
        }
        for _ in 0..self.pick(5) {
            if let Some(change) = read_change(&mut Bytes(&self.change())) {
                looks.add_change(change);
            }
        }
        for _ in 0..self.pick(2) * 64 {
            let color = [0; 3].map(|_| self.pick(256) as u8);
            looks.palette.push(color);
        }
        looks
    }

    fn style(&mut self) -> NamedStyle {
        NamedStyle {
            name: self.text().into(),
            base: self.pick(5) as usize,
            builtin: self
                .some()
                .then(|| (self.pick(60) as u8, self.pick(9) as u8)),
            is_hidden: self.flag(),
            is_custom: self.flag(),
        }
    }
}

fn xml(e: Option<Element>) -> Value {
    e.map_or(Value::Null, |e| e.to_xml().into())
}

fn look(kind: &str, noise: &mut Noise) -> Value {
    match kind {
        "color" => xml(Some(noise.color().element("color"))),
        "font" => xml(Some(noise.font().element("font", "name"))),
        "run font" => xml(Some(noise.font().element("rPr", "rFont"))),
        "fill" => xml(Some(noise.fill().element())),
        "border" => xml(Some(noise.border().element(false))),
        "changed border" => xml(Some(noise.border().element(true))),
        "align" => xml(noise.align().element()),
        "format" => xml(Some(noise.format().element())),
        "change" => xml(read_change(&mut Bytes(&noise.change())).map(Change::element)),
        "style" => xml(Some(noise.style().element())),
        "style name" => json!(style_name(noise.pick(60) as u8, noise.pick(9) as u8)),
        "table part" => xml(table_part(
            noise.pick(40) as u32,
            noise.pick(12) as u32,
            noise.pick(9) as u32,
        )),
        "number format" => {
            let number = noise.some().then(|| noise.pick(180) as u32);
            let code = noise.some().then(|| noise.text().to_owned());
            json!(number_format(number, code))
        }
        "run" => {
            let palette: Vec<[u8; 3]> =
                (0..noise.pick(2) * 70).map(|i| [i as u8, 1, 200]).collect();
            run_look("a:rPr", &noise.font(), &palette).into()
        }
        "corner" => {
            let corner = Corner {
                col: noise.pick(300) as usize,
                row: noise.pick(300) as usize,
                dx: noise.number() * 1_000.0,
                dy: noise.number() * 1_000.0,
            };
            json!([corner.to_xml("xdr:from"), corner.pixels()])
        }
        "sheet" => {
            let book = noise.flag().then(|| noise.pick(20) as usize);
            let (first, last) = (noise.text(), noise.text());
            sheet_prefix(book, first, noise.some().then_some(last)).into()
        }
        _ => noise.looks().into_document().to_xml().into(),
    }
}

/// Writes one case to a line, so that differences can be read.
fn lines(area: &str, name: &str, cases: &[Value]) {
    let lines: Vec<String> = cases.iter().map(Value::to_string).collect();
    expect(area, name, format!("[\n{}\n]\n", lines.join(",\n")));
}

#[test]
fn looks() {
    let mut cases = Vec::new();
    for (kind, count) in [
        ("color", 30),
        ("font", 60),
        ("run font", 30),
        ("fill", 60),
        ("border", 30),
        ("changed border", 30),
        ("align", 60),
        ("format", 60),
        ("change", 150),
        ("style", 40),
        ("style name", 60),
        ("table part", 60),
        ("number format", 40),
        ("run", 40),
        ("corner", 40),
        ("sheet", 40),
        ("style sheet", 20),
    ] {
        for seed in 1..=count {
            cases.push(json!([kind, seed, look(kind, &mut Noise(seed * 7_919))]));
        }
    }
    lines(AREA, "looks.json", &cases);
}

struct Known(TableName);

impl Names for Known {
    fn sheet(&self, link: u16) -> Option<String> {
        let names = ["Data", "'My sheet'"];
        names.get(usize::from(link)).map(|s| (*s).to_owned())
    }

    fn old_sheet(&self, link: i16, first: u16, last: u16) -> Option<String> {
        (link < 0 && first < 5).then(|| format!("'{first}:{last}'"))
    }

    fn name(&self, number: u32) -> Option<String> {
        (number < 5).then(|| format!("Name{number}"))
    }

    fn outer_name(&self, link: u16, number: u32) -> Option<String> {
        match number {
            1 => Some("_xlfn.IFERROR".into()),
            2 => Some(" _xlfn.CONCAT".into()),
            3 => Some(format!("[{link}]!Rate")),
            _ => None,
        }
    }

    fn table(&self, number: u32) -> Option<&TableName> {
        (number == 1).then_some(&self.0)
    }
}

/// A formula whose operations have the values that they need.
struct Maker<'n> {
    version: Version,
    noise: &'n mut Noise,
    tokens: Vec<u8>,
    extra: Vec<u8>,
}

impl Maker<'_> {
    fn u16(&mut self, value: u64) {
        self.tokens.extend((value as u16).to_le_bytes());
    }

    fn u32(&mut self, value: u64) {
        self.tokens.extend((value as u32).to_le_bytes());
    }

    fn zeros(&mut self, count: usize) {
        self.tokens.resize(self.tokens.len() + count, 0);
    }

    fn row(&mut self) {
        let far = [0, 3, 0x3FFF, 0xFFFF, 0xF_FFFF, 0xFFFF_FFFF];
        let row = match self.noise.pick(3) {
            0 => far[self.noise.pick(6) as usize],
            _ => self.noise.pick(40),
        };
        match self.version {
            Version::Xlsb => self.u32(row),
            _ => self.u16(row & 0xFFFF),
        }
    }

    fn col(&mut self) {
        let far = [0xFF, 0x3FFF, 2, 0];
        let col = match self.noise.pick(3) {
            0 => far[self.noise.pick(4) as usize],
            _ => self.noise.pick(30),
        };
        match self.version {
            Version::Old => self.tokens.push(col as u8),
            _ => {
                let marks = self.noise.pick(4) << 14;
                self.u16(col | marks);
            }
        }
    }

    fn cell(&mut self) {
        self.row();
        self.col();
    }

    fn area(&mut self) {
        if self.noise.pick(4) == 0 {
            // All rows, or all columns.
            let (rows, cols) = self.version.size();
            let is_rows = self.noise.flag();
            let ends = if is_rows {
                [0, rows - 1, 2, 4]
            } else {
                [3, 5, 0, cols - 1]
            };
            for row in &ends[..2] {
                match self.version {
                    Version::Xlsb => self.u32(u64::from(*row)),
                    _ => self.u16(u64::from(*row)),
                }
            }
            for col in &ends[2..] {
                match self.version {
                    Version::Old => self.tokens.push(*col as u8),
                    _ => self.u16(u64::from(*col)),
                }
            }
            return;
        }
        self.row();
        self.row();
        self.col();
        self.col();
    }

    fn text(&mut self) {
        let text = ["", "a\"b", "x y", "é"][self.noise.pick(4) as usize];
        let count = text.chars().count() as u8;
        self.tokens.push(count);
        match self.version {
            Version::Old => {}
            Version::Xls => self.tokens.push(1),
            Version::Xlsb => self.tokens.push(0),
        }
        for unit in text.encode_utf16() {
            match self.version {
                Version::Old => self.tokens.push(unit as u8),
                _ => self.u16(unit.into()),
            }
        }
    }

    fn array(&mut self) {
        let (rows, cols) = (1 + self.noise.pick(3), 1 + self.noise.pick(3));
        let extra = &mut self.extra;
        match self.version {
            Version::Xlsb => {
                extra.extend((rows as u32).to_le_bytes());
                extra.extend((cols as u32).to_le_bytes());
            }
            Version::Xls => extra.extend([cols as u8 - 1, rows as u8 - 1, 0]),
            Version::Old => extra.extend([cols as u8, rows as u8, 0]),
        }
        for _ in 0..rows * cols {
            let kind = self.noise.pick(4);
            let number = self.noise.number().to_le_bytes();
            match (self.version, kind) {
                (Version::Xlsb, 0) => {
                    extra.push(0);
                    extra.extend(number);
                }
                (Version::Xlsb, 1) => extra.extend([1, 1, 0, b'q', 0]),
                (Version::Xlsb, 2) => extra.extend([2, 1]),
                (Version::Xlsb, _) => extra.extend([4, 0x2A, 0, 0, 0]),
                (_, 0) => {
                    extra.push(1);
                    extra.extend(number);
                }
                (Version::Old, 1) => extra.extend([2, 1, b'q']),
                (_, 1) => extra.extend([2, 1, 0, 0, b'q']),
                (_, 2) => extra.extend([4, 1, 0, 0, 0, 0, 0, 0, 0]),
                _ => extra.extend([16, 7, 0, 0, 0, 0, 0, 0, 0]),
            }
        }
    }

    fn value(&mut self, depth: u32) {
        if self.noise.pick(5) == 0 {
            let (place, count) = (self.noise.pick(8), self.noise.pick(3));
            self.tokens.extend([0x19, 0x40, place as u8, count as u8]);
        }
        let group = (self.noise.pick(3) as u8) * 0x20;
        let kind = self.noise.pick(if depth > 4 { 14 } else { 22 });
        match kind {
            0 => {
                self.tokens.push(0x1E);
                let value = self.noise.pick(70_000);
                self.u16(value);
            }
            1 => {
                self.tokens.push(0x1F);
                let value = self.noise.number();
                self.tokens.extend(value.to_le_bytes());
            }
            2 => {
                self.tokens.push(0x17);
                self.text();
            }
            3 => {
                let value = self.noise.pick(2) as u8;
                self.tokens.extend([0x1D, value]);
            }
            4 => self.tokens.extend([0x1C, 0x2A]),
            5 | 6 => {
                self.tokens.push(0x24 + group);
                self.cell();
            }
            7 => {
                self.tokens.push(0x25 + group);
                self.area();
            }
            8 => {
                self.tokens.push(0x2C + group);
                self.cell();
            }
            9 => {
                self.tokens.push(0x2D + group);
                self.area();
            }
            10 => {
                let token = self.noise.pick(4) as u8;
                self.tokens.push(0x3A + token);
                if self.version == Version::Old {
                    let link = self.noise.pick(2) * 0xFFFF;
                    self.u16(link);
                    self.zeros(8);
                    let first = self.noise.pick(6);
                    self.u16(first);
                    self.u16(first + 1);
                } else {
                    let link = self.noise.pick(3);
                    self.u16(link);
                }
                if token.is_multiple_of(2) {
                    self.cell();
                } else {
                    self.area();
                }
            }
            11 => {
                self.tokens.push(0x23 + group);
                let number = self.noise.pick(6);
                self.u16(number);
                let is_old = self.version == Version::Old;
                self.zeros(if is_old { 12 } else { 2 });
            }
            12 => {
                self.tokens.push(0x20 + group);
                let is_xlsb = self.version == Version::Xlsb;
                self.zeros(if is_xlsb { 14 } else { 7 });
                self.array();
            }
            13 => {
                if self.version != Version::Xlsb {
                    self.tokens.push(0x2A);
                    self.cell();
                    return;
                }
                self.tokens.extend([0x18, 0x19, 0, 0]);
                let flags = self.noise.pick(0x10) | self.noise.pick(8) << 2;
                self.u16(flags);
                let number = u64::from(self.noise.pick(8) > 0);
                self.u32(number);
                let (first, last) = (self.noise.pick(2), self.noise.pick(3));
                self.u16(first);
                self.u16(last);
            }
            14 => {
                self.value(depth + 1);
                let token = 0x12 + self.noise.pick(4) as u8;
                self.tokens.push(token);
            }
            15..=18 => {
                self.value(depth + 1);
                self.value(depth + 1);
                let token = 3 + self.noise.pick(15) as u8;
                self.tokens.push(token);
            }
            19 => {
                self.value(depth + 1);
                self.tokens.extend([0x19, 0x10, 0, 0]);
            }
            20 => {
                // ROUND, with two arguments of which one can be missing.
                self.value(depth + 1);
                if self.noise.flag() {
                    self.value(depth + 1);
                } else {
                    self.tokens.push(0x16);
                }
                self.tokens.extend([0x41, 27, 0]);
            }
            _ => {
                let count = self.noise.pick(4);
                let is_named = self.noise.flag() && self.version != Version::Old;
                if is_named {
                    let number = 1 + self.noise.pick(2);
                    self.tokens.push(0x39);
                    self.u16(1);
                    self.u32(number);
                }
                for _ in 0..count {
                    self.value(depth + 1);
                }
                let own = count as u8 + u8::from(is_named);
                let number = if is_named { 255 } else { 4 };
                self.tokens.extend([0x42, own, number, 0]);
            }
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Formulas with their tokens. The numbers are the version, the row and the column of the cell, and
/// how far the last cell of an area is from it. Then come the text for a cell and for a name, and
/// whether the formula can be shared by the area.
#[test]
fn formulas() {
    let names = Known(TableName {
        name: "Sales".into(),
        columns: vec!["City".into(), "Net [EUR] #1's".into()],
    });
    let mut cases = Vec::new();
    for (number, version) in [Version::Old, Version::Xls, Version::Xlsb]
        .into_iter()
        .enumerate()
    {
        for seed in 1..=260u64 {
            let mut noise = Noise(seed * 104_729 + number as u64);
            let (row, col) = (noise.pick(40) as u32, noise.pick(20) as u32);
            let mut maker = Maker {
                version,
                noise: &mut noise,
                tokens: Vec::new(),
                extra: Vec::new(),
            };
            maker.value(0);
            let (mut tokens, mut extra) = (maker.tokens, maker.extra);
            if seed % 5 == 0 {
                // Damaged in one place.
                let at = noise.pick(tokens.len() as u64) as usize;
                tokens[at] = noise.pick(256) as u8;
            }
            if seed % 11 == 0 {
                tokens.truncate(tokens.len() - 1);
                extra.truncate(extra.len() / 2);
            }
            let formulas = Formulas {
                version,
                names: &names,
            };
            let own = Tokens {
                tokens: &tokens,
                extra: &extra,
            };
            let (rows, cols) = (noise.pick(9) as u32, noise.pick(4) as u32);
            cases.push(json!([
                number,
                hex(&tokens),
                hex(&extra),
                row,
                col,
                rows,
                cols,
                formulas.text(own, (row, col), Offsets::Marked),
                formulas.text(own, (row, col), Offsets::All),
                formulas.moves_freely(own, (row, col), (row + rows, col + cols)),
            ]));
        }
    }
    let read = cases.iter().filter(|c| !c[7].is_null()).count();
    assert!(read > 500, "only {read} formulas can be read");
    lines(AREA, "formulas.json", &cases);
}

/// A binary part of a made-up .xlsb. Its records have a pattern, with a letter for each value.
struct Records<'n> {
    noise: &'n mut Noise,
    out: Vec<u8>,
}

const NONE: u32 = u32::MAX;

const WORKBOOK: &[(u16, &str)] = &[
    (0x99, "ddt"),
    (0x9E, "iiiidkkb"),
    (0x9D, "ikixiw"),
    (0x27, "mbotfn"),
    (0x27, "mbotfn"),
    (0x27, "mbotfn"),
    (0x165, ""),
    (0x29B, ""),
    (0x169, "t"),
    (0x216, "hhS"),
    (0x2A5, "iiSp"),
    (0x224, "Shn"),
    (0x999, "dd"),
];

const STYLES: &[(u16, &str)] = &[
    (0x2C, "Ct"),
    (0x2B, "hwhSssb0cst"),
    (0x2B, "hwhSssb0cst"),
    (0x2D, "Pcckxxxxxkcxcx"),
    (0x2D, "Pcckxxxxxkcxcx"),
    (0x2E, "sScScScScSc"),
    (0x2E, "sScScScScSc"),
    (0x272, ""),
    (0x273, ""),
    (0x2F, "SCSSSbbd"),
    (0x2F, "SCSSSbbd"),
    (0x2F, "SCSSSbbd"),
    (0x2F, "SCSSSbbd"),
    (0x30, "iSsst"),
    (0x1FB, "Sq"),
    (0x1FB, "Sq"),
    (0x493, "iSq"),
    (0x1FC, "inn"),
    (0x1FE, "Sit"),
    (0x200, "iii"),
    (0x1DB, "bbbb"),
];

const SHEET: &[(u16, &str)] = &[
    (147, "wscjjn"),
    (651, "Scn"),
    (137, "wijjb000ZZZZ"),
    (137, "wijjb000ZZZZ"),
    (141, "SY"),
    (151, "xxjjis"),
    (152, "ijjiA"),
    (152, "ijjiA"),
    (485, "oShSss"),
    (60, "iiYiw"),
    (60, "iiYiw"),
    (176, "a"),
    (176, "a"),
    (494, "arnnn"),
    (494, "annnn"),
    (476, "xxxxxx"),
    (477, "S"),
    (478, "iYiiiiiiw"),
    (652, "iiiiSw"),
    (479, "Snnnnnn"),
    (396, "iii1"),
    (392, ""),
    (394, ""),
    (535, "h1111111111111111"),
    (678, "i1111111111111111p"),
    (669, "h11"),
    (536, "hAtn"),
    (680, "iAtnp"),
    (649, "dA"),
    (550, "@"),
    (551, "!"),
    (552, "!"),
    (562, "#"),
    (639, "iiiltf"),
    (639, "iiivt%"),
    (644, "i&t"),
    (423, ""),
    (424, ""),
    (424, ""),
    (424, ""),
    (495, ""),
    (500, ""),
    (554, ""),
    (661, "r"),
    // Filters and sorting.
    (161, "a"),
    (163, "iS"),
    (165, "1"),
    (167, "t"),
    (168, "i1"),
    (169, "io"),
    (163, "iS"),
    (170, "sx"),
    (171, "i"),
    (163, "iS"),
    (172, "1"),
    (174, "Dsx"),
    (174, "Tsiit"),
    (174, "Lsii"),
    (174, "Esii"),
    (165, "1"),
    (175, "SSiSSSiSi"),
    (530, "Sa"),
    (532, "Saion"),
    // Rules.
    (461, "iiA"),
    (463, "yiiiiiiwR"),
    (464, ""),
    (463, "4iiiiiiwR"),
    (467, "bbs"),
    (471, "M"),
    (471, "M"),
    (564, "c"),
    (464, ""),
    (463, "3iiiiiiwR"),
    (471, "M"),
    (471, "M"),
    (564, "c"),
    (564, "c"),
    (464, ""),
    (463, "6iiiiiiwR"),
    (465, "iS"),
    (471, "M"),
    (471, "M"),
    (471, "M"),
    (464, ""),
    (1146, "iz"),
    (64, "dAnnnnff"),
    (1046, "Nii"),
    (1048, "Nyiiiiiiwiiiizin"),
    (1049, ""),
    (1048, "N4iioiiiwiiiizin"),
    (1051, "ibbsssb"),
    (1050, "Nixkkk"),
    (1050, "Nixkkk"),
    (1055, "ic"),
    (1055, "ic"),
    (1055, "ic"),
    (1049, ""),
    (1048, "N6iiiiiiwiiiizin"),
    (1052, "iVS"),
    (1050, "Nixkkk"),
    (1050, "Nixkkk"),
    (1050, "Nixkkk"),
    (1049, ""),
    (1053, "Ndnnnn"),
    // Small charts.
    (1041, "Nwccccccccxxxk"),
    (1043, "N"),
    (1043, "N"),
    (0x3FFF, "dd"),
];

impl Records<'_> {
    fn u16(&mut self, value: u64) {
        self.out.extend((value as u16).to_le_bytes());
    }

    fn u32(&mut self, value: u64) {
        self.out.extend((value as u32).to_le_bytes());
    }

    fn write_text(&mut self, text: &str) {
        let units: Vec<u16> = text.encode_utf16().collect();
        self.u32(units.len() as u64);
        units.iter().for_each(|unit| self.u16((*unit).into()));
    }

    fn formula(&mut self) -> (Vec<u8>, Vec<u8>) {
        let mut maker = Maker {
            version: Version::Xlsb,
            noise: self.noise,
            tokens: Vec::new(),
            extra: Vec::new(),
        };
        maker.value(1);
        (maker.tokens, maker.extra)
    }

    fn write_formula(&mut self, (tokens, extra): (Vec<u8>, Vec<u8>)) {
        self.u32(tokens.len() as u64);
        self.out.extend(tokens);
        self.u32(extra.len() as u64);
        self.out.extend(extra);
    }

    fn area(&mut self) {
        let (top, left) = (self.noise.pick(30), self.noise.pick(20));
        let (rows, cols) = (self.noise.pick(8), self.noise.pick(4));
        // Some are past the end of a sheet, and some end before they start.
        let bottom = match self.noise.pick(25) {
            0 => 1 << 20,
            1 => top.saturating_sub(1),
            _ => top + rows,
        };
        for value in [top, bottom, left, left + cols] {
            self.u32(value);
        }
    }

    fn areas(&mut self, count: u64) {
        self.u32(count);
        (0..count).for_each(|_| self.area());
    }

    fn value(&mut self, letter: char) {
        match letter {
            // Numbers of one byte.
            '0' => self.out.push(0),
            's' => self.byte(8),
            'b' => self.byte(256),
            'D' => self.out.push(4),
            'T' => self.out.push(6),
            'L' => self.out.push(8),
            'E' => {
                let kind = 0x0C + 2 * self.noise.pick(2) as u8;
                self.out.push(kind);
            }
            // Of two.
            'S' => self.short(8),
            'h' => self.short(800),
            'C' => self.short(180),
            'Z' => self.short(425),
            'w' => self.short(1 << 16),
            'l' => self.u16(1),
            'v' => self.u16(2),
            // And of four.
            '1' => self.long(2),
            'k' => self.long(3),
            'i' => self.long(12),
            'V' => self.long(25),
            'Y' => self.long(425),
            '3' | '4' | '6' => self.u32(letter as u64 - '0' as u64),
            'y' => {
                let kind = 1 + self.noise.pick(6);
                self.u32(kind);
            }
            'j' => {
                let place = self.noise.pick(60);
                let is_far = self.noise.pick(12) == 0;
                self.u32(if is_far { 1 << 21 } else { place });
            }
            'm' => {
                let flags = self.noise.pick(64) | self.noise.pick(4) << 15;
                self.u32(flags);
            }
            'P' => {
                let pattern = self.noise.pick(20);
                let is_gradient = self.noise.flag();
                self.u32(if is_gradient { 0x28 } else { pattern });
            }
            'd' => {
                self.short(1 << 16);
                self.short(1 << 16);
            }
            'o' => {
                let number = self.noise.pick(12);
                let has_one = self.noise.some();
                self.u32(if has_one { number } else { NONE.into() });
            }
            'x' => {
                let number = self.noise.number();
                self.out.extend(number.to_le_bytes());
            }
            'a' => self.area(),
            'A' => {
                let count = self.noise.pick(4);
                self.areas(count);
            }
            'c' => {
                let kind = self.noise.pick(4) as u8;
                self.out.push(kind << 1 | 1);
                self.byte(70);
                let tint = [0, 0x4000, 0xC000][self.noise.pick(3) as usize];
                self.u16(tint);
                (0..3).for_each(|_| self.byte(256));
                self.out.push(255);
            }
            't' => {
                let text = self.noise.text();
                self.write_text(text);
            }
            'n' => {
                let has_one = self.noise.flag();
                if has_one {
                    self.value('t');
                } else {
                    self.u32(NONE.into());
                }
            }
            'r' => {
                let id = format!("rId{}", 1 + self.noise.pick(14));
                self.write_text(&id);
            }
            // Parts of the kind that the record is for. Rust also takes others, and then nothing can
            // open the new workbook. See `blood/sheet_older`.
            '@' | '!' | '#' | '%' | '&' => {
                let is_even = self.noise.pick(14).is_multiple_of(2);
                self.write_text(match letter {
                    '@' if is_even => "rId2",
                    '@' => "rId14",
                    '!' => "rId3",
                    '#' => "rId10",
                    '%' => "rId6",
                    _ => "rId7",
                });
            }
            'f' => {
                let formula = self.formula();
                self.write_formula(formula);
            }
            'q' => {
                let change = self.noise.change();
                self.out.extend(change);
            }
            'p' => {
                self.u32(3);
                self.out.extend([1, 200, 3]);
                self.u32(4);
                self.out.extend([9, 8, 7, 6]);
                self.write_text("SHA-512");
            }
            'z' => {
                let first = self.noise.pick(3) as u8;
                self.out.extend((0..16).map(|i| i * 13 + first));
            }
            'M' => {
                let kind = 1 + self.noise.pick(7);
                self.u32(kind);
                self.value('x');
                self.long(3);
                self.long(2);
                let has_formula = self.noise.pick(3) == 0;
                self.u32(has_formula.into());
                if has_formula {
                    self.value('f');
                }
            }
            'R' => {
                let count = self.noise.pick(4);
                (0..3).for_each(|i| self.u32((i < count).into()));
                self.value('n');
                (0..count).for_each(|_| self.value('f'));
            }
            'N' => {
                let (areas, formulas) = (self.noise.pick(3) + 1, self.noise.pick(3));
                self.u32(if formulas > 0 { 6 } else { 2 });
                self.u32(1);
                self.u32(0);
                self.areas(areas);
                if formulas > 0 {
                    self.u32(formulas);
                }
                for _ in 0..formulas {
                    let (tokens, extra) = self.formula();
                    self.u32(0);
                    self.u32(tokens.len() as u64);
                    self.u32(extra.len() as u64);
                    self.out.extend(tokens);
                    self.out.extend(extra);
                }
            }
            _ => unreachable!("{letter}"),
        }
    }

    fn byte(&mut self, limit: u64) {
        let value = self.noise.pick(limit) as u8;
        self.out.push(value);
    }

    fn short(&mut self, limit: u64) {
        let value = self.noise.pick(limit);
        self.u16(value);
    }

    fn long(&mut self, limit: u64) {
        let value = self.noise.pick(limit);
        self.u32(value);
    }

    /// Writes a record around everything that `fill` adds.
    fn record(&mut self, kind: u16, fill: impl FnOnce(&mut Self)) {
        let mut before = std::mem::take(&mut self.out);
        fill(self);
        let data = std::mem::take(&mut self.out);
        match kind {
            0..=127 => before.push(kind as u8),
            _ => before.extend([kind as u8 | 0x80, (kind >> 7) as u8]),
        }
        let mut size = data.len();
        while size > 127 {
            before.push(size as u8 | 0x80);
            size >>= 7;
        }
        before.push(size as u8);
        before.extend(data);
        self.out = before;
    }

    fn pattern(&mut self, kind: u16, pattern: &str) {
        self.record(kind, |own| pattern.chars().for_each(|c| own.value(c)));
    }

    /// Writes most of the records, and some of them twice. A second drawing of the same kind only
    /// comes along in Rust, and Excel does not open such a workbook. See `blood/sheet_older`.
    fn some_of(&mut self, all: &[(u16, &str)]) {
        for (kind, pattern) in all {
            let most = if matches!(kind, 550..=552 | 562) {
                1
            } else {
                2
            };
            for _ in 0..most.min([0, 1, 1, 1, 1, 2][self.noise.pick(6) as usize]) {
                self.pattern(*kind, pattern);
            }
        }
    }

    /// Text that can have several looks and a guide to how it is read.
    fn rich(&mut self) {
        let flags = self.noise.pick(4) as u8;
        self.out.push(flags);
        self.value('t');
        if flags & 1 != 0 {
            let count = self.noise.pick(4);
            self.u32(count);
            for i in 0..count {
                self.u16(i * 2);
                self.short(6);
            }
        }
        if flags & 2 != 0 {
            self.value('t');
            self.u32(2);
            for i in 0..2 {
                self.u16(i);
                self.u16(i);
                self.u16(1);
                self.short(4);
                self.short(16);
            }
        }
    }

    fn cells(&mut self) {
        let mut row = 0;
        for _ in 0..14 {
            row += self.noise.pick(3);
            // A damaged file goes back.
            if self.noise.pick(30) == 0 {
                row = 1;
            }
            self.record(0, |own| {
                own.u32(row);
                own.value('i');
                own.value('h');
                own.value('s');
                own.value('b');
                own.u32(0);
            });
            let mut col = 0;
            for _ in 0..self.noise.pick(7) {
                col += self.noise.pick(3);
                let kind = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 7, 9, 9, 9, 62];
                let kind = kind[self.noise.pick(16) as usize];
                // Cells right after another one need not say where they are.
                let is_short = kind < 8 && self.noise.pick(4) == 0;
                self.cell(if is_short { kind + 11 } else { kind }, (row, col));
                col += 1;
            }
        }
    }

    fn cell(&mut self, kind: u16, (row, col): (u64, u64)) {
        // Whether the formula is one that several cells have.
        let common = if (8..=11).contains(&kind) {
            self.noise.pick(8)
        } else {
            9
        };
        self.record(kind, |own| {
            if !(12..=18).contains(&kind) {
                own.u32(col);
            }
            own.value('i');
            match kind {
                2 | 13 => own.value('d'),
                3 | 14 | 11 => {
                    let error = [0, 7, 0x17, 0x1D, 0x24, 0x2A, 0x2B, 99];
                    let error = error[own.noise.pick(8) as usize];
                    own.out.push(error);
                }
                4 | 15 | 10 => own.byte(2),
                5 | 16 | 9 => own.value('x'),
                6 | 17 | 8 => own.value('t'),
                7 | 18 => own.value('i'),
                62 => own.rich(),
                _ => {}
            }
            if (8..=11).contains(&kind) {
                own.u16(0);
                match common {
                    0..=2 => {
                        let start = [1, row as u8, 0, 0, 0].to_vec();
                        own.write_formula((start, vec![col as u8, 0, 0, 0]));
                    }
                    3 => {
                        let start = [1, row.saturating_sub(1) as u8, 0, 0, 0].to_vec();
                        own.write_formula((start, vec![col as u8, 0, 0, 0]));
                    }
                    _ => own.value('f'),
                }
            }
        });
        if common > 2 {
            return;
        }
        let kind = 426 + common as u16;
        self.record(kind, |own| {
            let (rows, cols) = (own.noise.pick(4), own.noise.pick(3));
            for value in [row, row + rows, col, col + cols] {
                own.u32(value);
            }
            match kind {
                426 => own.out.push(0),
                427 => {}
                _ => {
                    (0..4).for_each(|_| own.value('j'));
                    own.byte(16);
                    return;
                }
            }
            own.value('f');
        });
    }
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";
const SPREADSHEET_DRAWING: &str =
    "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";

fn made_drawing(has_slicer: bool) -> String {
    let slicer = r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="sle15"><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/drawing/2012/timeslicer"/></a:graphic></mc:Choice></mc:AlternateContent>"#;
    format!(
        r#"<xdr:wsDr xmlns:xdr="{SPREADSHEET_DRAWING}" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><xdr:oneCellAnchor><xdr:from><xdr:col>4</xdr:col></xdr:from><xdr:sp macro=""><a:t>a &amp; b</a:t></xdr:sp></xdr:oneCellAnchor>{}</xdr:wsDr>"#,
        if has_slicer { slicer } else { "" }
    )
}

fn made_chart(has_pivot: bool) -> String {
    let (source, formats) = if has_pivot {
        (
            "<c:pivotSource><c:name>P</c:name></c:pivotSource>",
            r#"<c:pivotFmts><c:pivotFmt/></c:pivotFmts>"#,
        )
    } else {
        ("", "")
    };
    format!(
        r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart">{source}<c:chart>{formats}<c:plotArea><c:layout/></c:plotArea></c:chart></c:chartSpace>"#
    )
}

/// A part of a made-up file: its name, its type without what most have in common, and what it has.
type MadePart = (String, &'static str, Vec<u8>);

struct MadeFile {
    parts: Vec<MadePart>,
    links: Vec<(String, String)>,
}

impl MadeFile {
    fn add(&mut self, name: &str, kind: &'static str, content: impl Into<Vec<u8>>) {
        self.parts.push((name.into(), kind, content.into()));
    }

    /// Connects a part. Each connection has its id, the end of its type, and its target.
    fn link(&mut self, owner: &str, links: &[(&str, &str, &str)]) {
        let mut xml = String::from(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        );
        for (id, kind, target) in links {
            let mode = if target.contains("://") {
                r#" TargetMode="External""#
            } else {
                ""
            };
            let base = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
            xml += &format!(
                r#"<Relationship Id="{id}" Type="{base}/{kind}" Target="{target}"{mode}/>"#
            );
        }
        let (folder, name) = owner.rsplit_once('/').unwrap_or(("", owner));
        let folder = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        self.links.push((
            format!("{folder}_rels/{name}.rels"),
            xml + "</Relationships>",
        ));
    }

    fn parts(&self) -> Vec<(String, Vec<u8>)> {
        let mut types = String::from(
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="png" ContentType="image/png"/><Default Extension="vml" ContentType="application/vnd.openxmlformats-officedocument.vmlDrawing"/>"#,
        );
        for (name, kind, _) in &self.parts {
            if !kind.is_empty() {
                types += &format!(r#"<Override PartName="/{name}" ContentType="{kind}"/>"#);
            }
        }
        let mut all = vec![("[Content_Types].xml".into(), (types + "</Types>").into())];
        let parts = self.parts.iter().map(|(n, _, c)| (n.clone(), c.clone()));
        all.extend(parts);
        let links = self.links.iter();
        all.extend(links.map(|(name, xml)| (name.clone(), xml.clone().into())));
        all
    }
}

fn zip_of(parts: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .last_modified_time(zip::DateTime::default())
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, content) in parts {
        writer.start_file(name.as_str(), options).unwrap();
        std::io::Write::write_all(&mut writer, content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

const BINARY: &str = "application/vnd.ms-excel.worksheet";
const DRAWING: &str = "application/vnd.openxmlformats-officedocument.drawing+xml";
const CHART: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";

/// An .xlsb with all kinds of parts and records.
fn made_workbook(seed: u64) -> Vec<(String, Vec<u8>)> {
    let noise = &mut Noise(seed * 7_368_787);
    let make = |noise: &mut Noise, fill: &dyn Fn(&mut Records<'_>)| {
        let mut records = Records {
            noise,
            out: Vec::new(),
        };
        fill(&mut records);
        records.out
    };
    let mut file = MadeFile {
        parts: Vec::new(),
        links: Vec::new(),
    };
    let sheets = [
        ("rId1", "Data"),
        ("rId2", "It's <new>"),
        ("rId3", "Chart"),
        ("rId4", "Macros"),
        ("rId5", "Dialog"),
        ("rId6", "Gone"),
        ("", "Nowhere"),
    ];
    let workbook = make(noise, &|own| {
        for (id, name) in sheets {
            own.record(0x9C, |own| {
                own.long(3);
                own.u32(1);
                own.write_text(id);
                own.write_text(name);
            });
        }
        own.record(0x165, |_| {});
        for id in ["rId20", "rId21", "rId22"] {
            own.record(0x163, |own| own.write_text(id));
        }
        own.record(0x16A, |own| {
            own.u32(9);
            for place in 0..9u64 {
                let book = if place < 5 { 0 } else { place - 4 };
                own.u32(book);
                let first = own.noise.pick(8);
                let more = own.noise.pick(3);
                // Blood says which sheet has a name for itself, also where a place names no sheet.
                let is_whole = own.noise.pick(9) == 0 && book != 0;
                own.u32(if is_whole { u64::from(NONE) - 1 } else { first });
                own.u32(if is_whole {
                    u64::from(NONE) - 1
                } else {
                    first + more
                });
            }
        });
        own.some_of(WORKBOOK);
    });
    file.add("xl/workbook.bin", "application/vnd.ms-excel.main", workbook);
    let styles = make(noise, &|own| {
        (0..4).for_each(|_| own.some_of(STYLES));
    });
    file.add("xl/styles.bin", "application/vnd.ms-excel.styles", styles);
    let strings = make(noise, &|own| {
        (0..9).for_each(|_| own.record(0x13, |own| own.rich()));
        own.record(0x13, |own| own.out.extend([0, 9, 0]));
    });
    file.add("xl/sharedStrings.bin", "", strings);
    for number in 1..=5 {
        let sheet = make(noise, &|own| {
            if number != 3 {
                own.cells();
            }
            own.some_of(SHEET);
            own.pattern(464, "");
        });
        file.add(&format!("xl/worksheets/sheet{number}.bin"), BINARY, sheet);
    }
    let table = |noise: &mut Noise, number: u64| {
        make(noise, &|own| {
            own.record(343, |own| {
                [10, 14, 0, 2].iter().for_each(|n| own.u32(*n));
                own.u32(0);
                own.u32(number);
                own.long(2);
                own.long(2);
                own.u32(0);
                "ooooooinnn".chars().for_each(|c| own.value(c));
            });
            own.pattern(161, "a");
            own.pattern(163, "iS");
            own.pattern(165, "1");
            own.pattern(167, "t");
            own.pattern(530, "Sa");
            own.pattern(532, "Saion");
            for _ in 0..3 {
                own.pattern(347, "iiooointnn");
                own.some_of(&[(351, "0f"), (352, "0f")]);
                own.record(348, |_| {});
            }
            own.pattern(513, "Sn");
        })
    };
    let first = table(noise, 1);
    file.add("xl/tables/table1.bin", "", first);
    let second = table(noise, 2);
    file.add("xl/tables/table2.bin", "", second);
    let notes = make(noise, &|own| {
        own.pattern(632, "t");
        own.pattern(632, "t");
        for _ in 0..5 {
            own.pattern(635, "kaz");
            own.record(637, |own| own.rich());
        }
    });
    file.add("xl/comments1.bin", "", notes);
    for (number, kind) in [(1, 0), (2, 1), (3, 2)] {
        let part = make(noise, &|own| {
            own.record(0x168, |own| {
                own.u16(kind);
                own.write_text(if kind == 1 { "Excel" } else { "rId1" });
                own.value('n');
            });
            own.record(0x167, |own| {
                own.u32(2);
                own.write_text("Prices");
                own.write_text("It's");
            });
            for _ in 0..3 {
                own.pattern(0x241, "t");
                own.record(0x242, |own| {
                    own.u32(1);
                    own.u32(2);
                });
                own.pattern(0x244, "x");
                own.some_of(&[(0x245, "s"), (0x246, "t"), (0x247, ""), (0x248, "s")]);
                own.record(0x249, |own| {
                    own.u32(9);
                    own.out.push(0x3A);
                    own.short(3);
                    own.short(3);
                    own.u16(4);
                    own.u16(1);
                });
                own.pattern(0x24A, "Sk");
                own.pattern(0x24B, "");
            }
            for _ in 0..4 {
                own.pattern(0x16B, "k");
                own.pattern(0x16E, "j");
                own.some_of(&[
                    (0x16F, "i"),
                    (0x170, "ix"),
                    (0x171, "is"),
                    (0x172, "is"),
                    (0x173, "it"),
                ]);
            }
        });
        let name = format!("xl/externalLinks/externalLink{number}.bin");
        file.link(
            &name,
            &[("rId1", "externalLinkPath", "file:///c://a%20b.xlsx")],
        );
        file.add(&name, "", part);
    }
    let has_slicer = noise.flag();
    file.add(
        "xl/drawings/drawing1.xml",
        DRAWING,
        made_drawing(has_slicer),
    );
    file.add(
        "xl/drawings/drawing2.xml",
        DRAWING,
        made_drawing(!has_slicer),
    );
    file.add("xl/drawings/vmlDrawing1.vml", "", "<xml/>");
    file.add("xl/charts/chart1.xml", CHART, made_chart(noise.flag()));
    file.add(
        "xl/charts/style1.xml",
        "application/vnd.ms-office.chartstyle+xml",
        "<cs/>",
    );
    file.add("xl/media/image1.png", "", PNG);
    file.add(
        "xl/ctrlProps/ctrlProp1.xml",
        "application/vnd.ms-excel.controlproperties+xml",
        "<c/>",
    );
    file.add("xl/threadedComments/threadedComment1.xml", "", "<t/>");
    file.add("xl/persons/person.xml", "", "<p/>");
    file.add("xl/embeddings/oleObject1.bin", "", b"object".to_vec());
    file.add("xl/theme/theme1.xml", "", "<a:theme/>");
    file.add("docProps/core.xml", "", "<c/>");
    file.add("docProps/custom.xml", "", "<c/>");
    file.add("customXml/item1.xml", "application/xml", "<i/>");
    file.add("customXml/itemProps1.xml", "", "<i/>");
    if noise.flag() {
        file.add("xl/vbaProject.bin", "", b"macros".to_vec());
        file.link(
            "xl/vbaProject.bin",
            &[("rId1", "vbaProjectSignature", "vbaProjectSignature.bin")],
        );
    }
    file.link(
        "",
        &[
            ("rId1", "officeDocument", "xl/workbook.bin"),
            ("rId2", "core-properties", "docProps/core.xml"),
            ("rId3", "custom-properties", "/docProps/custom.xml"),
            ("rId4", "extended-properties", "docProps/app.xml"),
        ],
    );
    file.link(
        "xl/workbook.bin",
        &[
            ("rId1", "worksheet", "worksheets/sheet1.bin"),
            ("rId2", "worksheet", "/xl/worksheets/sheet2.bin"),
            ("rId3", "chartsheet", "worksheets/sheet3.bin"),
            ("rId4", "xlMacrosheet", "worksheets/sheet4.bin"),
            ("rId5", "dialogsheet", "worksheets/sheet5.bin"),
            ("rId6", "worksheet", "worksheets/sheet6.bin"),
            ("rId7", "styles", "styles.bin"),
            ("rId8", "sharedStrings", "sharedStrings.bin"),
            ("rId9", "theme", "theme/theme1.xml"),
            ("rId10", "connections", "connections.bin"),
            ("rId11", "person", "persons/person.xml"),
            ("rId12", "customXml", "../customXml/item1.xml"),
            ("rId13", "vbaProject", "vbaProject.bin"),
            ("rId20", "externalLink", "externalLinks/externalLink1.bin"),
            ("rId21", "externalLink", "externalLinks/externalLink2.bin"),
            ("rId22", "externalLink", "externalLinks/externalLink3.bin"),
        ],
    );
    let common = [
        ("rId1", "comments", "../comments1.bin"),
        ("rId2", "drawing", "../drawings/drawing1.xml"),
        ("rId3", "vmlDrawing", "../drawings/vmlDrawing1.vml"),
        ("rId4", "table", "../tables/table1.bin"),
        ("rId5", "table", "../tables/table2.bin"),
        ("rId6", "oleObject", "../embeddings/oleObject1.bin"),
        ("rId7", "ctrlProp", "../ctrlProps/ctrlProp1.xml"),
        (
            "rId8",
            "threadedComment",
            "../threadedComments/threadedComment1.xml",
        ),
        ("rId9", "hyperlink", "https://example.com/?a=1&amp;b=2"),
        ("rId10", "image", "../media/image1.png"),
        ("rId11", "pivotTable", "../pivotTables/pivotTable1.bin"),
        ("rId12", "queryTable", "../queryTables/queryTable1.bin"),
        ("rId13", "slicer", "../slicers/slicer1.bin"),
        ("rId14", "drawing", "../drawings/gone.xml"),
    ];
    file.link("xl/worksheets/sheet1.bin", &common);
    file.link(
        "xl/worksheets/sheet2.bin",
        &[("rId2", "drawing", "../drawings/drawing2.xml")],
    );
    file.link(
        "xl/worksheets/sheet3.bin",
        &[("rId2", "drawing", "../drawings/drawing2.xml")],
    );
    file.link(
        "xl/drawings/drawing1.xml",
        &[
            ("rId1", "chart", "../charts/chart1.xml"),
            ("rId2", "image", "../media/image1.png"),
            ("rId3", "image", "https://example.com/a.png"),
            ("rId4", "unknownKind", "../media/image1.png"),
        ],
    );
    file.link(
        "xl/charts/chart1.xml",
        &[("rId1", "chartStyle", "style1.xml")],
    );
    file.link(
        "xl/theme/theme1.xml",
        &[("rId1", "image", "../media/image1.png")],
    );
    file.link(
        "customXml/item1.xml",
        &[("rId1", "customXmlProps", "itemProps1.xml")],
    );
    file.parts()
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

fn converted(file: &[u8], keeps_macros: bool) -> Result<crate::sheets::older::Converted, String> {
    crate::sheets::older::convert_for(file, "a.xlsb", keeps_macros).expect("an .xlsb")
}

/// How many made-up workbooks there are.
const MADE: u64 = 4;

/// The file of a case.
fn workbook_file(seed: u64) -> Vec<u8> {
    match seed {
        0 => include_bytes!("../../tests/fixtures/macros.xlsb").to_vec(),
        _ => zip_of(&made_workbook(seed)),
    }
}

/// New workbooks with all of their parts, and what is said about them. The first one is from the
/// tests of the reader itself.
#[test]
fn workbooks() {
    let mut cases = Vec::new();
    for seed in 0..=MADE {
        let file = workbook_file(seed);
        let keeps_macros = !seed.is_multiple_of(3) || seed == 0;
        let new = converted(&file, keeps_macros).unwrap();
        let parts: Vec<Value> = parts_of(&new.bytes)
            .into_iter()
            .filter(|(name, _)| name != "xl/vbaProject.bin")
            .map(|(name, content)| match String::from_utf8(content) {
                Ok(text) => json!([name, text]),
                Err(e) => json!([name, hex(e.as_bytes())]),
            })
            .collect();
        cases.push(json!([
            if seed == 0 {
                String::new()
            } else {
                data_encoding::BASE64.encode(&file)
            },
            keeps_macros,
            new.has_macros,
            new.notes,
            parts
        ]));
    }
    lines(AREA, "workbooks.json", &cases);
}

/// Damages one binary part. Blood does the same to its copy.
fn damage(noise: &mut Noise, content: &mut Vec<u8>) {
    let length = content.len() as u64;
    match noise.pick(5) {
        0 => content.truncate(noise.pick(length) as usize),
        1 => {
            let at = noise.pick(length - 4) as usize;
            content[at..at + 4].fill(255);
        }
        2 => {
            // A stretch that is there twice.
            let at = noise.pick(length) as usize;
            let end = (at + noise.pick(200) as usize).min(content.len());
            let stretch = content[at..end].to_vec();
            content.splice(at..at, stretch);
        }
        _ => {
            for _ in 0..=noise.pick(6) {
                let at = noise.pick(length) as usize;
                content[at] = noise.pick(256) as u8;
            }
        }
    }
}

/// How many damaged workbooks there are.
const DAMAGED: u64 = 600;

/// The same workbooks with changed bytes. Only a checksum of everything that comes out is kept.
#[test]
fn damaged() {
    let packages: Vec<_> = (0..=MADE).map(|s| parts_of(&workbook_file(s))).collect();
    let mut cases = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for seed in 0..DAMAGED {
        let noise = &mut Noise(seed * 48_271 + 11);
        let mut parts = packages[(seed % (MADE + 1)) as usize].clone();
        let is_binary = |name: &str| name.ends_with(".bin") && !name.contains("vbaProject");
        let binary: Vec<usize> = (0..parts.len())
            .filter(|i| is_binary(&parts[*i].0))
            .collect();
        for _ in 0..=noise.pick(2) {
            let part = binary[noise.pick(binary.len() as u64) as usize];
            if parts[part].1.len() > 4 {
                damage(noise, &mut parts[part].1);
            }
        }
        let outcome = match converted(&zip_of(&parts), true) {
            Ok(new) => {
                let mut all = Vec::new();
                for (name, content) in parts_of(&new.bytes) {
                    all.extend(name.into_bytes());
                    all.extend(content);
                }
                let own = new.notes.iter().map(|note| {
                    notes.iter().position(|n| n == note).unwrap_or_else(|| {
                        notes.push(note.clone());
                        notes.len() - 1
                    })
                });
                let own: Vec<usize> = own.collect();
                json!([&crate::sha256_hex(&all)[..12], own])
            }
            Err(e) => json!(e),
        };
        cases.push(outcome);
    }
    // The texts of the notes, whose numbers stand with each workbook.
    cases.push(json!(notes));
    lines(AREA, "damaged.json", &cases);
}
