//! Pictures and shapes: the records that hold them, and what they become.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Read as _;

use flate2::read::ZlibDecoder;

use super::super::wml::{Content, Drawing, Finished, Media, Shape};
use super::bytes::{i16_at, i32_at, part, u8_at, u16_at, u32_at};
use super::file::{File, Table};

const MAX_DEPTH: usize = 16;
const MAX_RECORDS: usize = 200_000;
const MAX_DRAWN: usize = 20_000;
/// An unpacked metafile.
const MAX_PICTURE: usize = 64 * 1024 * 1024;
/// All pictures that are looked at, whether or not they are kept.
const MAX_PICTURES: usize = 512 * 1024 * 1024;
pub const EMU_PER_TWIP: i64 = 635;

const GROUP: u16 = 0xf003;
const SHAPE: u16 = 0xf004;
const STORE_ENTRY: u16 = 0xf007;
const GROUP_AREA: u16 = 0xf009;
const SHAPE_HEAD: u16 = 0xf00a;
const OPTIONS: u16 = 0xf00b;
const CHILD_PLACE: u16 = 0xf00f;
const MORE_OPTIONS: u16 = 0xf122;
/// The kind of shape that a plain picture is.
const PICTURE_FRAME: u16 = 75;

/// One record of the drawing layer.
#[derive(Clone, Copy)]
struct Record<'a> {
    kind: u16,
    /// A number whose meaning depends on the kind.
    instance: u16,
    data: &'a [u8],
    /// The whole record with its head.
    whole: &'a [u8],
}

fn records(data: &[u8]) -> impl Iterator<Item = Record<'_>> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let head = u16_at(data, at)?;
        let kind = u16_at(data, at + 2)?;
        let size = u32_at(data, at + 4)? as usize;
        let record = Record {
            kind,
            instance: head >> 4,
            data: part(data, at + 8, size),
            whole: part(data, at, size.saturating_add(8)),
        };
        at = at.saturating_add(8).saturating_add(size);
        Some(record)
    })
}

/// The settings of a shape by their number. Long ones have bytes of their own.
#[derive(Debug, Default, Clone)]
struct Options<'a> {
    values: HashMap<u16, (u32, &'a [u8])>,
}

impl<'a> Options<'a> {
    fn read(&mut self, record: Record<'a>) {
        let count = usize::from(record.instance);
        let mut at = count * 6;
        for index in 0..count {
            let (Some(id), Some(value)) = (
                u16_at(record.data, index * 6),
                u32_at(record.data, index * 6 + 2),
            ) else {
                break;
            };
            let mut long = &[][..];
            if id & 0x8000 != 0 {
                long = part(record.data, at, value as usize);
                at = at.saturating_add(value as usize);
            }
            self.values.insert(id & 0x3fff, (value, long));
        }
    }

    fn number(&self, id: u16) -> Option<u32> {
        self.values.get(&id).map(|v| v.0)
    }

    fn length(&self, id: u16) -> Option<i64> {
        self.number(id).map(|v| v.cast_signed().into())
    }

    /// A share stored in 65,536ths, in thousandths of a percent.
    fn share(&self, id: u16) -> i32 {
        let raw = i64::from(self.number(id).unwrap_or(0).cast_signed());
        (raw * 100_000 / 65_536).clamp(-1_000_000, 99_000) as i32
    }

    fn text(&self, id: u16) -> String {
        let long = self.values.get(&id).map_or(&[][..], |v| v.1);
        let text = super::bytes::wide_text(long, 0, (long.len() / 2).min(2000));
        text.trim_end_matches('\0').to_owned()
    }

    /// A setting that is one bit of a group; another bit says whether it is set at all.
    fn flag(&self, id: u16, bit: u32) -> Option<bool> {
        let value = self.number(id)?;
        (value & (bit << 16) != 0).then_some(value & bit != 0)
    }

    fn color(&self, id: u16) -> Option<[u8; 3]> {
        let [r, g, b, kind] = self.number(id)?.to_le_bytes();
        match kind {
            0 | 2 => Some([r, g, b]),
            // A color of the system: window text is black and the rest come close to white.
            0x10 => Some(if matches!(r, 6 | 8 | 18) {
                [0, 0, 0]
            } else {
                [255, 255, 255]
            }),
            _ => None,
        }
    }
}

/// A shape as the file has it.
#[derive(Debug, Default, Clone)]
struct Found<'a> {
    id: u32,
    kind: u16,
    flags: u32,
    /// Shapes with a higher number are on top.
    order: u32,
    options: Options<'a>,
    /// Its place in the group around it: left, top, right, bottom.
    place: Option<[i32; 4]>,
    /// The picture record that a picture in the line of text has with it.
    picture: Option<&'a [u8]>,
    /// The area that the shapes in a group are placed in, and the shapes.
    area: [i32; 4],
    inside: Vec<Found<'a>>,
}

fn rectangle(data: &[u8]) -> Option<[i32; 4]> {
    Some([
        i32_at(data, 0)?,
        i32_at(data, 4)?,
        i32_at(data, 8)?,
        i32_at(data, 12)?,
    ])
}

fn read_shape(data: &[u8]) -> Found<'_> {
    let mut out = Found::default();
    for record in records(data) {
        match record.kind {
            SHAPE_HEAD => {
                out.kind = record.instance;
                out.id = u32_at(record.data, 0).unwrap_or(0);
                out.flags = u32_at(record.data, 4).unwrap_or(0);
            }
            OPTIONS | MORE_OPTIONS => out.options.read(record),
            GROUP_AREA => out.area = rectangle(record.data).unwrap_or_default(),
            CHILD_PLACE => out.place = rectangle(record.data),
            _ => {}
        }
    }
    out
}

/// The shapes in a drawing or group. The first shape of a group is the group itself.
fn shapes<'a>(data: &'a [u8], depth: usize, left: &mut usize) -> Vec<Found<'a>> {
    let mut out = Vec::new();
    for record in records(data) {
        if *left == 0 || depth > MAX_DEPTH {
            break;
        }
        *left -= 1;
        match record.kind {
            SHAPE => out.push(read_shape(record.data)),
            GROUP => {
                let mut inside = shapes(record.data, depth + 1, left);
                if !inside.is_empty() {
                    let mut group = inside.remove(0);
                    group.inside = inside;
                    out.push(group);
                }
            }
            _ => {}
        }
    }
    out
}

/// The picture in a record of the drawing layer.
fn blip(record: Record<'_>) -> Option<Vec<u8>> {
    // One or two 16-byte marks come first; the instance says which.
    let second = match record.kind {
        0xf01a => record.instance == 0x3d5,
        0xf01b => record.instance == 0x217,
        0xf01c => record.instance == 0x543,
        0xf01d | 0xf02a => matches!(record.instance, 0x46b | 0x6e3),
        0xf01e => record.instance == 0x6e1,
        0xf01f => record.instance == 0x7a9,
        0xf029 => record.instance == 0x6e5,
        _ => return None,
    };
    let marks = if second { 32 } else { 16 };
    if !matches!(record.kind, 0xf01a..=0xf01c) {
        let bytes = record.data.get(marks + 1..)?;
        return Some(match record.kind {
            0xf01f => bitmap_file(bytes)?,
            _ => bytes.to_vec(),
        });
    }
    let head = record.data.get(marks..)?;
    let size = u32_at(head, 0)? as usize;
    let packed = u8_at(head, 32)? == 0;
    let body = part(head, 34, u32_at(head, 28)? as usize);
    let mut bytes = if packed {
        let mut out = Vec::new();
        let limit = size.min(MAX_PICTURE) as u64;
        // A picture that is cut short may still show most of itself.
        let _ = ZlibDecoder::new(body).take(limit).read_to_end(&mut out);
        out
    } else {
        body.to_vec()
    };
    if record.kind == 0xf01b && !bytes.starts_with(&[0xd7, 0xcd]) {
        let area = rectangle(head.get(4..)?)?;
        let width = i64::from(i32_at(head, 20)?);
        let units = i64::from(area[2]) - i64::from(area[0]);
        bytes = placeable(&bytes, area, units * 914_400 / width.max(1));
    }
    (!bytes.is_empty()).then_some(bytes)
}

/// Puts the head on a Windows metafile that says how large it is. Without it nothing would.
fn placeable(bytes: &[u8], area: [i32; 4], units_per_inch: i64) -> Vec<u8> {
    let short = |v: i32| v.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
    let mut out = vec![0xd7, 0xcd, 0xc6, 0x9a, 0, 0];
    for side in area {
        out.extend(short(side).to_le_bytes());
    }
    out.extend((units_per_inch.clamp(1, 65_535) as u16).to_le_bytes());
    out.extend([0; 4]);
    let sum = out.as_chunks::<2>().0.iter();
    let sum = sum.fold(0, |sum, c| sum ^ u16::from_le_bytes(*c));
    out.extend(sum.to_le_bytes());
    out.extend(bytes);
    out
}

/// A bitmap as a file. These are stored without their first 14 bytes.
fn bitmap_file(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.starts_with(b"BM") {
        return Some(bytes.to_vec());
    }
    let head = u32_at(bytes, 0)? as usize;
    let (depth, packing, colors) = if head == 12 {
        (u16_at(bytes, 10)?, 0, 0)
    } else {
        (u16_at(bytes, 14)?, u32_at(bytes, 16)?, u32_at(bytes, 32)?)
    };
    let colors = match depth {
        1..=8 if colors == 0 || colors > 256 => 1 << depth,
        _ => colors.min(256) as usize,
    };
    let entry = if head == 12 { 3 } else { 4 };
    let masks = if packing == 3 && head == 40 { 12 } else { 0 };
    let start = 14 + head.min(bytes.len()) + colors * entry + masks;
    let mut out = b"BM".to_vec();
    out.extend((bytes.len() as u32).wrapping_add(14).to_le_bytes());
    out.extend([0; 4]);
    out.extend((start as u32).to_le_bytes());
    out.extend(bytes);
    Some(out)
}

/// Everything in the file's drawing layer.
pub struct Drawings<'a> {
    file: &'a File,
    shapes: HashMap<u32, Found<'a>>,
    /// The records that say where the shared pictures are.
    store: Vec<Record<'a>>,
    /// Pictures that can't be shown.
    skipped: Cell<usize>,
    /// How many more shapes are drawn, and bytes of pictures read. The same ones can be asked
    /// for many times.
    left: Cell<usize>,
    bytes_left: Cell<usize>,
    /// Stored pictures that were read, by their number, and their place in the document's media.
    known: RefCell<HashMap<u32, Option<usize>>>,
}

impl<'a> Drawings<'a> {
    pub fn read(file: &'a File) -> Self {
        let mut out = Self {
            file,
            shapes: HashMap::new(),
            store: Vec::new(),
            skipped: Cell::new(0),
            left: Cell::new(MAX_DRAWN),
            bytes_left: Cell::new(MAX_PICTURES),
            known: RefCell::default(),
        };
        let data = file.table(Table::Drawings);
        let Some(first) = records(data).next().filter(|r| r.kind == 0xf000) else {
            return out;
        };
        for record in records(first.data).filter(|r| r.kind == 0xf001) {
            out.store.extend(records(record.data).take(MAX_RECORDS));
        }
        let mut left = MAX_RECORDS;
        // A byte before each drawing says whether it is of the body or the headers.
        let mut at = first.whole.len() + 1;
        while let Some(record) = records(data.get(at..).unwrap_or_default()).next() {
            if record.kind == 0xf002 {
                for shape in shapes(record.data, 0, &mut left) {
                    // The outermost group is the page itself.
                    for mut shape in shape.inside {
                        shape.order = out.shapes.len() as u32 + 1;
                        out.shapes.entry(shape.id).or_insert(shape);
                    }
                }
            }
            at += record.whole.len().max(8) + 1;
        }
        out
    }

    /// The bytes of a stored picture. Pictures count from 1.
    fn stored(&self, index: u32) -> Option<Vec<u8>> {
        let record = self.store.get((index as usize).checked_sub(1)?)?;
        if record.kind == STORE_ENTRY {
            self.entry(record.data)
        } else {
            self.blip(*record)
        }
    }

    /// The picture of a store entry, which is in the entry or somewhere in the main stream.
    fn entry(&self, data: &[u8]) -> Option<Vec<u8>> {
        let name = usize::from(u8_at(data, 33)?);
        if let Some(record) = records(data.get(36 + name..).unwrap_or_default()).next()
            && let Some(bytes) = self.blip(record)
        {
            return Some(bytes);
        }
        let place = u32_at(data, 28)?;
        if place == u32::MAX {
            return None;
        }
        self.blip(records(self.file.main.get(place as usize..)?).next()?)
    }

    pub fn shape(&self, id: u32) -> Option<Placed<'_>> {
        let found = self.shapes.get(&id)?;
        // Deleted shapes stay in the file.
        (found.flags & 8 == 0).then_some(Placed {
            found,
            drawings: self,
        })
    }

    pub fn skipped(&self) -> usize {
        self.skipped.get()
    }
}

/// A shape with a place on the page.
pub struct Placed<'a> {
    found: &'a Found<'a>,
    drawings: &'a Drawings<'a>,
}

/// The text of text boxes. Each goes into the one shape it belongs to.
#[derive(Default)]
pub struct BoxTexts {
    pub list: Vec<Finished>,
    /// The place of a shape's text in the list.
    pub by_shape: HashMap<u32, usize>,
    /// The ones that shapes took, in that order.
    pub taken: RefCell<Vec<usize>>,
}

impl BoxTexts {
    fn take(&self, shape: &Found<'_>) -> Option<String> {
        // Files of other programs only give the number of the text, counted from 1 in the upper
        // half. The lower half counts the further boxes that the same text runs through.
        let numbered = || {
            let number = shape.options.number(0x80)?;
            let index = (number >> 16).checked_sub(1)? as usize;
            (number & 0xffff == 0).then_some(index)
        };
        let index = self.by_shape.get(&shape.id).copied().or_else(numbered)?;
        let text = self.list.get(index)?;
        let mut taken = self.taken.borrow_mut();
        if taken.contains(&index) {
            return None;
        }
        taken.push(index);
        Some(text.xml.clone())
    }
}

impl Placed<'_> {
    pub fn order(&self) -> u32 {
        self.found.order
    }

    /// Alignment and what it is measured from, where the shape says so: horizontally, vertically.
    pub fn position(&self) -> [(Option<u32>, Option<u32>); 2] {
        let number = |id| self.found.options.number(id);
        [
            (number(0x38f), number(0x390)),
            (number(0x391), number(0x392)),
        ]
    }

    /// Space to the text around it: top, left, bottom, right.
    pub fn distance(&self) -> [i64; 4] {
        let length = |id, usual| self.found.options.length(id).unwrap_or(usual);
        [
            length(0x385, 0),
            length(0x384, 114_300),
            length(0x387, 0),
            length(0x386, 114_300),
        ]
    }

    /// What to draw in an area of this size.
    pub fn draw(
        &self,
        width: i64,
        height: i64,
        media: &mut Media,
        texts: &BoxTexts,
    ) -> Option<Drawing> {
        self.drawings
            .draw(self.found, (width, height), media, texts, 0)
    }
}

impl Drawings<'_> {
    fn draw(
        &self,
        shape: &Found<'_>,
        (width, height): (i64, i64),
        media: &mut Media,
        texts: &BoxTexts,
        depth: usize,
    ) -> Option<Drawing> {
        let options = &shape.options;
        let hidden = options.flag(0x3bf, 2) == Some(true);
        if hidden || depth > MAX_DEPTH || self.left.get() == 0 {
            return None;
        }
        self.left.set(self.left.get() - 1);
        let content = if shape.flags & 1 != 0 {
            let [left, top, right, bottom] = shape.area.map(i64::from);
            let scale = |value: i64, from: i64, size: i64, to: i64| {
                (value - from).saturating_mul(to) / size.max(1)
            };
            let mut items = Vec::new();
            for item in &shape.inside {
                let Some(place) = item.place.map(|p| p.map(i64::from)) else {
                    continue;
                };
                let x = |v| scale(v, left, right - left, width);
                let y = |v| scale(v, top, bottom - top, height);
                let (from, to) = ((x(place[0]), y(place[1])), (x(place[2]), y(place[3])));
                let (w, h) = (to.0 - from.0, to.1 - from.1);
                if let Some(drawing) = self.draw(item, (w, h), media, texts, depth + 1) {
                    items.push((from.0, from.1, drawing));
                }
            }
            Content::Group(items)
        } else if let Some(media) = self.picture(shape, media) {
            Content::Picture {
                media,
                crop: [
                    options.share(0x102),
                    options.share(0x100),
                    options.share(0x103),
                    options.share(0x101),
                ],
            }
        } else if shape.kind == PICTURE_FRAME || options.number(0x104).is_some_and(|i| i > 0) {
            self.skipped.set(self.skipped.get() + 1);
            return None;
        } else {
            Content::Shape(plain(shape, texts))
        };
        let mut drawing = Drawing::new(width, height, content);
        let turn = i64::from(options.number(4).unwrap_or(0).cast_signed());
        drawing.rotation = (turn * 60_000 / 65_536) as i32;
        // The area of a shape that is turned on its side is that of the shape before turning.
        let quarter = drawing.rotation.rem_euclid(21_600_000);
        if matches!(quarter, 2_700_000..8_100_000 | 13_500_000..18_900_000) {
            std::mem::swap(&mut drawing.width, &mut drawing.height);
        }
        drawing.flip = (shape.flags & 0x40 != 0, shape.flags & 0x80 != 0);
        drawing.name = options.text(0x380);
        drawing.alt = options.text(0x381);
        Some(drawing)
    }

    fn picture(&self, shape: &Found<'_>, media: &mut Media) -> Option<usize> {
        if let Some(bytes) = shape.picture {
            return media.add(self.picture_in(bytes)?);
        }
        let index = shape.options.number(0x104).filter(|i| *i > 0)?;
        if let Some(known) = self.known.borrow().get(&index) {
            return *known;
        }
        let found = self.stored(index).and_then(|bytes| media.add(bytes));
        self.known.borrow_mut().insert(index, found);
        found
    }

    /// The picture in a record, while there is room for more.
    fn blip(&self, record: Record<'_>) -> Option<Vec<u8>> {
        if record.data.len() > self.bytes_left.get() {
            return None;
        }
        let bytes = blip(record)?;
        let used = bytes.len().max(record.data.len());
        self.bytes_left
            .set(self.bytes_left.get().saturating_sub(used));
        Some(bytes)
    }

    fn picture_in(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        let record = records(bytes).next()?;
        if record.kind == STORE_ENTRY {
            self.entry(record.data)
        } else {
            self.blip(record)
        }
    }

    /// A picture in the line of text, which is in the data stream.
    pub fn inline(&self, place: usize, media: &mut Media, texts: &BoxTexts) -> Option<Drawing> {
        let source = if self.file.is_old() {
            &self.file.main
        } else {
            &self.file.data
        };
        let size = u32_at(source, place)? as usize;
        let data = part(source, place, size);
        let head = usize::from(u16_at(data, 4)?);
        let kind = u16_at(data, 6)?;
        // Size in twips, and how much of it is shown, in tenths of a percent.
        let goal = |at| i64::from(i16_at(data, at).unwrap_or(0).max(0));
        let share = |at| match i64::from(u16_at(data, at).unwrap_or(1000)) {
            0 => 1000,
            share => share,
        };
        // Older files cut the picture first and scale what is left.
        let cut = |at| i64::from(i16_at(data, at).unwrap_or(0));
        let (mut across, mut down) = (goal(28), goal(30));
        if self.file.is_old() {
            across -= cut(36) + cut(40);
            down -= cut(38) + cut(42);
        }
        let width = across * share(32) / 1000 * EMU_PER_TWIP;
        let height = down * share(34) / 1000 * EMU_PER_TWIP;
        if width <= 0 || height <= 0 {
            return None;
        }
        let body = data.get(head..)?;
        match kind {
            // A shape, with the name of a file first when it was linked.
            0x64 | 0x66 => {
                let name = if kind == 0x66 {
                    1 + usize::from(u8_at(body, 0)?)
                } else {
                    0
                };
                let mut found: Option<Found<'_>> = None;
                for record in records(body.get(name..)?).take(16) {
                    match (record.kind, &mut found) {
                        (SHAPE, None) => found = Some(read_shape(record.data)),
                        (_, Some(shape)) if shape.picture.is_none() => {
                            shape.picture = Some(record.whole);
                        }
                        _ => {}
                    }
                }
                let mut found = found?;
                // Its turning is not shown in the line of text.
                found.options.values.remove(&4);
                self.draw(&found, (width, height), media, texts, 0)
            }
            // A bare Windows metafile, or another picture file.
            _ => {
                let area = [0, 0, goal(28) as i32, goal(30) as i32];
                if body.len() > self.bytes_left.get() {
                    return None;
                }
                self.bytes_left.set(self.bytes_left.get() - body.len());
                let bytes = match body {
                    [1 | 2, 0, 9, 0, ..] => placeable(body, area, 1440),
                    _ => body.to_vec(),
                };
                let media = media.add(bytes)?;
                let content = Content::Picture {
                    media,
                    crop: [0; 4],
                };
                Some(Drawing::new(width, height, content))
            }
        }
    }
}

/// A drawn shape, with its text if it is a text box.
fn plain(shape: &Found<'_>, texts: &BoxTexts) -> Shape {
    let options = &shape.options;
    let is_line = matches!(shape.kind, 20 | 32..=40);
    let filled = options.flag(0x1bf, 0x10).unwrap_or(!is_line);
    let outlined = options.flag(0x1ff, 8).unwrap_or(true);
    let mut out = Shape {
        preset: preset(shape.kind),
        fill: filled.then(|| options.color(0x181).unwrap_or([255; 3])),
        line: outlined.then(|| {
            (
                options.color(0x1c0).unwrap_or([0; 3]),
                options.length(0x1cb).unwrap_or(9525),
            )
        }),
        dash: match options.number(0x1ce) {
            Some(1) => Some("sysDash"),
            Some(2) => Some("sysDot"),
            Some(3) => Some("sysDashDot"),
            Some(4) => Some("sysDashDotDot"),
            Some(5) => Some("dot"),
            Some(6) => Some("dash"),
            Some(7) => Some("lgDash"),
            Some(8) => Some("dashDot"),
            Some(9) => Some("lgDashDot"),
            Some(10) => Some("lgDashDotDot"),
            _ => None,
        },
        align: match options.number(0x87) {
            Some(1 | 4) => "ctr",
            Some(2 | 5) => "b",
            _ => "t",
        },
        text: texts.take(shape),
        ..Shape::default()
    };
    for (inset, id) in out.insets.iter_mut().zip([0x82, 0x81, 0x84, 0x83]) {
        *inset = options.length(id).unwrap_or(*inset);
    }
    // Word art has its text as a setting. It stays readable, without the curves.
    let art = options.text(0xc0);
    if !art.is_empty() && out.text.is_none() {
        out = Shape {
            text: Some(word_art(&art, out.fill)),
            align: "ctr",
            insets: [0; 4],
            ..Shape::default()
        };
    }
    out
}

fn word_art(text: &str, color: Option<[u8; 3]>) -> String {
    use super::super::wml::{Change, Chars, Look, Paint, Para, Story};
    let look = Look::new(
        &Chars {
            size: Some(56),
            color: color.map(Paint::Rgb),
            ..Chars::default()
        },
        Change::default(),
    );
    let para = Para {
        align: Some("center"),
        ..Para::default()
    };
    let mut story = Story::new(0);
    for line in text.split(['\r', '\n']).take(100) {
        story.text(line, &look);
        story.end_para(0, &para, &look, None);
    }
    story.finish().xml
}

/// The name of a shape in the newer format.
fn preset(kind: u16) -> &'static str {
    match kind {
        2 => "roundRect",
        3 => "ellipse",
        4 => "diamond",
        5 => "triangle",
        6 => "rtTriangle",
        7 => "parallelogram",
        8 => "trapezoid",
        9 => "hexagon",
        10 => "octagon",
        11 => "plus",
        12 => "star5",
        13 => "rightArrow",
        15 => "homePlate",
        16 => "cube",
        19 => "arc",
        20 => "line",
        22 => "can",
        23 => "donut",
        32 => "straightConnector1",
        33 => "bentConnector2",
        34 => "bentConnector3",
        38 => "curvedConnector3",
        55 => "chevron",
        56 => "pentagon",
        61 => "wedgeRectCallout",
        62 => "wedgeRoundRectCallout",
        63 => "wedgeEllipseCallout",
        65 => "foldedCorner",
        66 => "leftArrow",
        67 => "downArrow",
        68 => "upArrow",
        69 => "leftRightArrow",
        70 => "upDownArrow",
        73 => "lightningBolt",
        74 => "heart",
        84 => "bevel",
        85 => "leftBracket",
        86 => "rightBracket",
        87 => "leftBrace",
        88 => "rightBrace",
        96 => "smileyFace",
        97 => "verticalScroll",
        98 => "horizontalScroll",
        106 => "cloudCallout",
        109 => "flowChartProcess",
        110 => "flowChartDecision",
        111 => "flowChartInputOutput",
        112 => "flowChartPredefinedProcess",
        113 => "flowChartInternalStorage",
        114 => "flowChartDocument",
        115 => "flowChartMultidocument",
        116 => "flowChartTerminator",
        117 => "flowChartPreparation",
        118 => "flowChartManualInput",
        119 => "flowChartManualOperation",
        120 => "flowChartConnector",
        177 => "flowChartOffpageConnector",
        183 => "sun",
        184 => "moon",
        _ => "rect",
    }
}
