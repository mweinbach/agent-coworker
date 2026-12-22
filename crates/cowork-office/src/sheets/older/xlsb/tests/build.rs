//! Puts small .xlsb files together, part by part.

use crate::sheets::older::tests::Data;
pub use crate::sheets::older::tests::data;
use crate::sheets::package::{NewLink, Package, RELATIONSHIPS};

pub const NONE: u32 = u32::MAX;

/// How the records of an .xlsb hold text and formulas.
pub trait Texts: Sized {
    fn text(self, text: &str) -> Self;
    fn area(self, area: [u32; 4]) -> Self;
    fn areas(self, areas: &[[u32; 4]]) -> Self;
    fn formula(self, tokens: &[u8], extra: &[u8]) -> Self;
    fn record(self, kind: u16) -> Vec<u8>;
}

impl Texts for Data {
    fn text(self, text: &str) -> Self {
        let units: Vec<u16> = text.encode_utf16().collect();
        self.u32(&[units.len() as u32]).u16(&units)
    }

    fn area(self, [top, left, bottom, right]: [u32; 4]) -> Self {
        self.u32(&[top, bottom, left, right])
    }

    fn areas(self, areas: &[[u32; 4]]) -> Self {
        let own = self.u32(&[areas.len() as u32]);
        areas.iter().fold(own, |own, area| own.area(*area))
    }

    fn formula(self, tokens: &[u8], extra: &[u8]) -> Self {
        self.u32(&[tokens.len() as u32])
            .u8(tokens)
            .u32(&[extra.len() as u32])
            .u8(extra)
    }

    fn record(self, kind: u16) -> Vec<u8> {
        let mut out = match kind {
            0..=127 => vec![kind as u8],
            _ => vec![kind as u8 | 0x80, (kind >> 7) as u8],
        };
        let mut size = self.0.len();
        while size > 127 {
            out.push(size as u8 | 0x80);
            size >>= 7;
        }
        out.push(size as u8);
        out.extend(self.0);
        out
    }
}

pub struct Part {
    pub name: String,
    pub kind: String,
    pub content: Vec<u8>,
    /// The id, the last word of the kind, and the target of each connection.
    pub links: Vec<(&'static str, &'static str, &'static str)>,
}

pub fn part(name: &str, kind: &str, content: Vec<u8>) -> Part {
    Part {
        name: name.into(),
        kind: kind.into(),
        content,
        links: Vec::new(),
    }
}

impl Part {
    pub fn with_links(mut self, links: &[(&'static str, &'static str, &'static str)]) -> Self {
        self.links.extend(links);
        self
    }
}

pub fn file(parts: &[Part]) -> Vec<u8> {
    let mut package = Package::empty();
    let mut types = String::from(
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="png" ContentType="image/png"/>"#,
    );
    for part in parts {
        types += &format!(
            r#"<Override PartName="/{}" ContentType="{}"/>"#,
            part.name, part.kind
        );
        package.set(&part.name, part.content.clone());
        connect(&mut package, &part.name, &part.links);
    }
    package.set("[Content_Types].xml", types + "</Types>");
    connect(
        &mut package,
        "",
        &[("rId1", "officeDocument", "xl/workbook.bin")],
    );
    package.save().unwrap()
}

fn connect(package: &mut Package<'_>, owner: &str, links: &[(&str, &str, &str)]) {
    let links: Vec<NewLink> = links
        .iter()
        .map(|(id, kind, target)| NewLink {
            id: (*id).into(),
            kind: format!("{RELATIONSHIPS}/{kind}"),
            target: (*target).into(),
            external: target.contains("://"),
        })
        .collect();
    if !links.is_empty() {
        package.set_relationships(owner, &links);
    }
}

/// The start of a cell: its column and its look.
pub fn cell(col: u32, look: u32) -> Data {
    data().u32(&[col, look])
}

pub fn row(row: u32, height: u16, flags: u8) -> Vec<u8> {
    data()
        .u32(&[row, 0])
        .u16(&[height])
        .u8(&[0, flags, 0])
        .u32(&[0])
        .record(0)
}

/// A formula with a number as its last value.
pub fn sum(col: u32, value: f64, tokens: &[u8], extra: &[u8]) -> Vec<u8> {
    cell(col, 0)
        .f64(&[value])
        .u16(&[0])
        .formula(tokens, extra)
        .record(9)
}

/// The place of a cell that moves along with the formula.
pub fn place(row: u32, col: u16) -> Vec<u8> {
    data().u8(&[0x44]).u32(&[row]).u16(&[col | 0xC000]).0
}

pub fn color(kind: u8, index: u8, rgb: [u8; 3]) -> [u8; 8] {
    let [r, g, b] = rgb;
    [kind << 1 | 1, index, 0, 0, r, g, b, 0xFF]
}

pub fn font(size: u16, weight: u16, color: [u8; 8], name: &str) -> Vec<u8> {
    data()
        .u16(&[size * 20, 0, weight, 0])
        .u8(&[0, 2, 0, 0])
        .u8(&color)
        .u8(&[0])
        .text(name)
        .record(43)
}

/// The number, font, fill, and border of a format.
pub fn format(parent: u16, parts: [u16; 4], flags: u32) -> Vec<u8> {
    data()
        .u16(&[parent])
        .u16(&parts)
        .u8(&[0, 0])
        .u32(&[flags])
        .record(47)
}

/// The formats of the test workbook: an ordinary one, one with everything, and one for numbers.
pub fn styles() -> Vec<u8> {
    let auto = [1; 8];
    let edge = data().u16(&[1]).u8(&color(2, 0, [0, 0, 255])).0;
    let fill = |pattern: u32, front: [u8; 8]| {
        data()
            .u32(&[pattern])
            .u8(&front)
            .u8(&color(1, 65, [0; 3]))
            .u32(&[0; 17])
            .record(45)
    };
    let blank = data().u16(&[0]).u8(&auto).0;
    // A fill of one color, as a list with one property.
    let change = |reserved: &[u8], rgb: [u8; 3]| {
        let own = color(2, 0, rgb);
        data().u8(reserved).u16(&[0, 0, 1, 2, 12]).u8(&own).0
    };
    [
        data().record(278),
        data().u32(&[1]).record(615),
        data().u16(&[164]).text("0.0 \"kg\"").record(44),
        data().record(616),
        font(11, 400, color(3, 1, [0; 3]), "Calibri"),
        font(14, 700, color(2, 0, [255, 0, 0]), "Cambria"),
        fill(0, auto),
        fill(17, auto),
        fill(1, color(2, 0, [255, 255, 0])),
        data().u8(&[0]).u8(&blank.repeat(5)).record(46),
        data().u8(&[0]).u8(&edge.repeat(4)).u8(&blank).record(46),
        data().u32(&[1]).record(626),
        format(0xFFFF, [0; 4], 0x1010),
        data().record(627),
        data().u32(&[3]).record(617),
        format(0, [0; 4], 0x1010),
        // In the middle, with wrapped lines.
        format(0, [0, 1, 2, 1], 0x3F_104A),
        format(0, [164, 0, 0, 0], 0x1_1010),
        data().record(618),
        data()
            .u32(&[0])
            .u16(&[1])
            .u8(&[0, 0])
            .text("Normal")
            .record(48),
        data().u8(&change(&[], [255, 0, 0])).record(507),
        data().u8(&change(&[0; 4], [0, 255, 0])).record(1171),
        data().record(279),
    ]
    .concat()
}
