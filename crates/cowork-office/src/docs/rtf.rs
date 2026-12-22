//! Reads Rich Text Format with its basic formatting. Reading never fails: what isn't understood is
//! left out.

use std::collections::HashMap;
use std::sync::Arc;

use crate::html::{
    Align, Block, Cell, Inline, Kind, ListMark, Look, Paragraph, Picture, Rich, Span, Table,
    VerticalAlign,
};

use super::convert::{Source, page_length};
use super::package::image_size;
use super::plain::ansi;

/// Deeper than any real file; the rest reads as if it were not nested.
const MAX_GROUPS: usize = 10_000;
const MAX_ITEMS: usize = 200_000;
const MAX_TEXT: usize = 20 * 1024 * 1024;
const MAX_PICTURES: usize = 300;
const MAX_PICTURE_BYTES: usize = 24 * 1024 * 1024;
const MAX_COLUMNS: usize = 63;
/// The list number of paragraphs whose number is only written in front of them.
const OLD_LIST: usize = 1_000_000;

/// Groups with something that isn't the text of the document.
const HIDDEN: &[&str] = &[
    "info",
    "header",
    "headerl",
    "headerr",
    "headerf",
    "footer",
    "footerl",
    "footerr",
    "footerf",
    "listtable",
    "listoverridetable",
    "rsidtbl",
    "themedata",
    "filetbl",
    "revtbl",
    "nonshppict",
    "annotation",
    "xe",
    "tc",
    "pntxta",
    "pntxtb",
    "bkmkstart",
    "bkmkend",
];
/// Groups marked as optional that are read.
const KNOWN: &[&str] = &["shppict", "fldinst", "listtext", "pntext"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Body,
    Skip,
    Fonts,
    Colors,
    Styles,
    Marker,
    Field,
    Picture,
    Note,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Chars {
    look: Look,
    font: i64,
    hidden: bool,
    caps: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct Para {
    style: i64,
    outline: Option<u8>,
    align: Option<Align>,
    right_to_left: bool,
    page_break: bool,
    in_table: bool,
    list: usize,
    level: u8,
}

#[derive(Debug, Clone)]
struct State {
    place: Place,
    /// Characters after a Unicode one that stand in for it.
    spare: usize,
    chars: Chars,
    para: Para,
    link: Option<Arc<str>>,
}

/// A cell as the row describes it.
#[derive(Debug, Clone, Default)]
struct Shape {
    right: i64,
    goes_on: bool,
    is_covered: bool,
    is_tall: bool,
    fill: Option<[u8; 3]>,
    vertical_align: Option<VerticalAlign>,
}

#[derive(Default)]
struct Row {
    left: i64,
    is_header: bool,
    shapes: Vec<Shape>,
    cells: Vec<Vec<Block>>,
}

#[derive(Default)]
struct Drawing {
    bytes: Vec<u8>,
    half: Option<u8>,
    is_known: bool,
    width: i64,
    height: i64,
    scale: (Option<i64>, Option<i64>),
}

struct Reader {
    state: State,
    stack: Vec<State>,
    fonts: HashMap<i64, Arc<str>>,
    colors: Vec<Option<[u8; 3]>>,
    color: [Option<u8>; 3],
    styles: HashMap<i64, Kind>,
    /// The text of a font, style, or field while it is read.
    buffer: String,
    marker: String,
    drawing: Drawing,
    out: Vec<Block>,
    skipped: usize,
    inlines: Vec<Inline>,
    text: usize,
    items: usize,
    pictures: (usize, usize),
    break_before: bool,
    /// The blocks of the cell being read, the row, and the rows of the table before it.
    cell: Vec<Block>,
    row: Row,
    shape: Shape,
    rows: Vec<Row>,
    has_borders: bool,
    /// The number each list has reached at each level.
    numbers: HashMap<(usize, u8), i64>,
    paper: HashMap<&'static str, f32>,
}

pub(super) fn read(bytes: &[u8]) -> Source {
    let mut reader = Reader::new();
    let is_cut = reader.run(bytes);
    reader.end_paragraph(false);
    reader.end_table();
    let paper = |name: &str, least: f32| {
        let points = reader.paper.get(name).copied()?;
        page_length(points, least)
    };
    let page = super::edit::PageSpec {
        width: paper("paperw", 72.0),
        height: paper("paperh", 72.0),
        margin_left: paper("margl", 0.0),
        margin_right: paper("margr", 0.0),
        margin_top: paper("margt", 0.0),
        margin_bottom: paper("margb", 0.0),
        ..Default::default()
    };
    Source {
        page,
        content: Rich {
            blocks: reader.out,
            skipped_pictures: reader.skipped,
            is_cut,
        },
    }
}

/// The family of a font. Mac programs write the name of the exact font, such as `Times-Bold`.
fn family(name: &str) -> &str {
    let (base, face) = name.split_once('-').unwrap_or((name, ""));
    let face = face.trim_end_matches("MT");
    let is_face = matches!(
        face,
        "" | "Roman" | "Regular" | "Bold" | "Italic" | "Oblique" | "BoldItalic" | "BoldOblique"
    );
    match base {
        _ if !is_face => name,
        "ArialMT" => "Arial",
        "TimesNewRomanPS" | "TimesNewRomanPSMT" => "Times New Roman",
        "CourierNewPS" | "CourierNewPSMT" => "Courier New",
        "HelveticaNeue" => "Helvetica Neue",
        base => base,
    }
}

fn kind_of(style: &str) -> Kind {
    let name = style.trim().to_lowercase();
    match name.as_str() {
        "title" => Kind::Title,
        "subtitle" => Kind::Subtitle,
        "quote" | "intense quote" | "quotations" => Kind::Quote,
        "html preformatted" | "preformatted text" => Kind::Code,
        _ => {
            let level = name
                .strip_prefix("heading")
                .and_then(|n| n.trim().parse().ok());
            level
                .filter(|l| (1..=6).contains(l))
                .map_or(Kind::Body, Kind::Heading)
        }
    }
}

/// The address in the instruction of a field.
fn link_of(field: &str) -> Option<Arc<str>> {
    let rest = field.trim().strip_prefix("HYPERLINK")?;
    let quoted = |text: &str| {
        let text = text.trim_start();
        match text.strip_prefix('"') {
            Some(text) => text.split('"').next().map(str::to_owned),
            None => text.split_whitespace().next().map(str::to_owned),
        }
    };
    if let Some((_, place)) = rest.split_once("\\l") {
        return Some(format!("#{}", quoted(place)?).into());
    }
    quoted(rest).filter(|a| a.contains(':')).map(Into::into)
}

impl Reader {
    fn new() -> Self {
        let look = Look {
            size: Some(12.0),
            ..Look::default()
        };
        Self {
            state: State {
                place: Place::Body,
                spare: 1,
                chars: Chars {
                    look,
                    ..Chars::default()
                },
                para: Para::default(),
                link: None,
            },
            stack: Vec::new(),
            fonts: HashMap::new(),
            colors: Vec::new(),
            color: [None; 3],
            styles: HashMap::new(),
            buffer: String::new(),
            marker: String::new(),
            drawing: Drawing::default(),
            out: Vec::new(),
            skipped: 0,
            inlines: Vec::new(),
            text: 0,
            items: 0,
            pictures: (0, 0),
            break_before: false,
            cell: Vec::new(),
            row: Row::default(),
            shape: Shape::default(),
            rows: Vec::new(),
            has_borders: false,
            numbers: HashMap::new(),
            paper: HashMap::new(),
        }
    }

    /// Goes over the file. Returns whether the end was left out because of a limit.
    fn run(&mut self, bytes: &[u8]) -> bool {
        let mut at = 0;
        let mut pending = 0;
        let mut high = None;
        let mut is_optional = false;
        while at < bytes.len() {
            if self.text > MAX_TEXT || self.items > MAX_ITEMS {
                return true;
            }
            let byte = bytes[at];
            at += 1;
            match byte {
                b'{' => {
                    if self.stack.len() < MAX_GROUPS {
                        self.stack.push(self.state.clone());
                    }
                    pending = 0;
                }
                b'}' => {
                    self.end_group();
                    pending = 0;
                }
                b'\r' | b'\n' => {}
                b'\\' => {
                    let Some(&next) = bytes.get(at) else { break };
                    if !next.is_ascii_alphabetic() {
                        at += 1;
                        let c = match next {
                            b'\'' => {
                                let code = bytes
                                    .get(at..at + 2)
                                    .and_then(|h| std::str::from_utf8(h).ok())
                                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                                at += 2;
                                code.map(ansi)
                            }
                            b'*' => {
                                is_optional = true;
                                None
                            }
                            b'~' => Some('\u{a0}'),
                            b'_' => Some('\u{2011}'),
                            b'\\' | b'{' | b'}' => Some(char::from(next)),
                            b'\r' | b'\n' => {
                                self.end_paragraph(true);
                                None
                            }
                            _ => None,
                        };
                        match c {
                            Some(_) if pending > 0 => pending -= 1,
                            Some(c) => self.push(c),
                            None => {}
                        }
                        continue;
                    }
                    let start = at;
                    while bytes.get(at).is_some_and(u8::is_ascii_alphabetic) {
                        at += 1;
                    }
                    let word = std::str::from_utf8(&bytes[start..at]).unwrap_or_default();
                    let digits = at;
                    if bytes.get(at) == Some(&b'-') {
                        at += 1;
                    }
                    while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                        at += 1;
                    }
                    let value = std::str::from_utf8(&bytes[digits..at])
                        .ok()
                        .and_then(|n| n.parse::<i64>().ok())
                        .map(|n| n.clamp(i32::MIN.into(), i32::MAX.into()));
                    if bytes.get(at) == Some(&b' ') {
                        at += 1;
                    }
                    if std::mem::take(&mut is_optional) && !KNOWN.contains(&word) {
                        self.state.place = Place::Skip;
                    }
                    match word {
                        "u" => {
                            // Stored as a signed 16-bit number; two make up a character beyond
                            // that.
                            let unit = value.unwrap_or(0) as u16;
                            let c = match (high.take(), unit) {
                                (_, 0xd800..=0xdbff) => {
                                    high = Some(unit);
                                    None
                                }
                                (Some(first), 0xdc00..=0xdfff) => char::decode_utf16([first, unit])
                                    .next()
                                    .and_then(Result::ok),
                                _ => char::from_u32(u32::from(unit)),
                            };
                            if let Some(c) = c {
                                self.push(c);
                            }
                            pending = self.state.spare;
                        }
                        "uc" => self.state.spare = value.unwrap_or(1).clamp(0, 16) as usize,
                        "bin" => {
                            let length = value.unwrap_or(0).max(0) as usize;
                            let end = at.saturating_add(length).min(bytes.len());
                            if self.state.place == Place::Picture {
                                self.add_picture_bytes(&bytes[at..end]);
                            }
                            at = end;
                        }
                        _ if self.state.place != Place::Skip => self.word(word, value),
                        _ => {}
                    }
                }
                _ if pending > 0 => pending -= 1,
                _ => self.push(ansi(byte)),
            }
        }
        false
    }

    fn add_picture_bytes(&mut self, bytes: &[u8]) {
        if self.pictures.1 + self.drawing.bytes.len() + bytes.len() <= MAX_PICTURE_BYTES {
            self.drawing.bytes.extend_from_slice(bytes);
        }
    }

    fn push(&mut self, c: char) {
        match self.state.place {
            Place::Skip => {}
            Place::Body | Place::Note => self.push_text(c),
            Place::Marker => {
                if self.marker.len() < 64 {
                    self.marker.push(c);
                }
            }
            Place::Field => {
                if self.buffer.len() < 4_000 {
                    self.buffer.push(c);
                }
            }
            Place::Fonts | Place::Styles if c == ';' => {
                let name = std::mem::take(&mut self.buffer);
                let name = name.trim();
                if self.state.place == Place::Styles {
                    self.styles.insert(self.state.para.style, kind_of(name));
                } else if !name.is_empty() {
                    let name = family(name).into();
                    self.fonts.insert(self.state.chars.font, name);
                }
            }
            Place::Fonts | Place::Styles => {
                if self.buffer.len() < 200 {
                    self.buffer.push(c);
                }
            }
            Place::Colors => {
                if c == ';' && self.colors.len() < 10_000 {
                    let [r, g, b] = std::mem::take(&mut self.color);
                    let is_set = r.is_some() || g.is_some() || b.is_some();
                    let part = |c: Option<u8>| c.unwrap_or(0);
                    self.colors
                        .push(is_set.then(|| [part(r), part(g), part(b)]));
                }
            }
            Place::Picture => {
                let Some(digit) = c.to_digit(16).map(|d| d as u8) else {
                    return;
                };
                match self.drawing.half.take() {
                    Some(half) => self.add_picture_bytes(&[half * 16 + digit]),
                    None => self.drawing.half = Some(digit),
                }
            }
        }
    }

    fn push_text(&mut self, c: char) {
        if self.state.chars.hidden || (c < ' ' && !matches!(c, '\n' | '\t')) {
            return;
        }
        let mut look = self.state.chars.look.clone();
        look.font = self.fonts.get(&self.state.chars.font).cloned();
        self.text += c.len_utf8();
        if !matches!(self.inlines.last(), Some(Inline::Text(s)) if s.look == look && s.link == self.state.link)
        {
            self.items += 1;
            self.inlines.push(Inline::Text(Span {
                text: String::new(),
                look,
                link: self.state.link.clone(),
            }));
        }
        if let Some(Inline::Text(span)) = self.inlines.last_mut() {
            if self.state.chars.caps {
                span.text.extend(c.to_uppercase());
            } else {
                span.text.push(c);
            }
        }
    }

    fn end_group(&mut self) {
        let Some(outer) = self.stack.pop() else {
            return;
        };
        let inner = std::mem::replace(&mut self.state, outer);
        if inner.place == self.state.place {
            return;
        }
        match inner.place {
            Place::Field => {
                // The result is in the next group, inside the same field.
                self.state.link = link_of(&std::mem::take(&mut self.buffer));
            }
            Place::Picture => self.end_picture(&inner),
            Place::Note => self.push_text(']'),
            Place::Fonts | Place::Styles => self.buffer.clear(),
            _ => {}
        }
    }

    fn end_picture(&mut self, inner: &State) {
        let drawing = std::mem::take(&mut self.drawing);
        if inner.chars.hidden {
            return;
        }
        let has_room = self.pictures.0 < MAX_PICTURES;
        if !drawing.is_known || !has_room || image_size(&drawing.bytes).is_none() {
            self.skipped += 1;
            return;
        }
        self.pictures.0 += 1;
        self.pictures.1 += drawing.bytes.len();
        self.items += 1;
        let points = |goal: i64, scale: Option<i64>| {
            let size = goal as f32 / 20.0 * scale.unwrap_or(100) as f32 / 100.0;
            (1.0..=5_000.0).contains(&size).then_some(size)
        };
        self.inlines.push(Inline::Picture(Picture {
            bytes: drawing.bytes.into(),
            width: points(drawing.width, drawing.scale.0),
            height: points(drawing.height, drawing.scale.1),
            alt: String::new(),
            link: inner.link.clone(),
        }));
    }

    fn word(&mut self, word: &str, value: Option<i64>) {
        let on = value != Some(0);
        let number = value.unwrap_or(0);
        if HIDDEN.contains(&word) {
            self.state.place = Place::Skip;
            return;
        }
        let in_text = matches!(self.state.place, Place::Body | Place::Note);
        match word {
            "fonttbl" => self.enter(Place::Fonts),
            "colortbl" => self.enter(Place::Colors),
            "stylesheet" => {
                self.enter(Place::Styles);
                self.state.para.style = 0;
            }
            "listtext" | "pntext" => {
                self.marker.clear();
                self.state.place = Place::Marker;
                if word == "pntext" && self.state.para.list == 0 {
                    self.marker.push('\0');
                }
            }
            "fldinst" => self.enter(Place::Field),
            "field" => self.state.link = None,
            "footnote" if in_text => {
                " [".chars().for_each(|c| self.push_text(c));
                self.state.place = Place::Note;
            }
            "pict" => {
                self.state.place = Place::Picture;
                self.drawing = Drawing::default();
            }
            "pngblip" | "jpegblip" => self.drawing.is_known = true,
            "picwgoal" => self.drawing.width = number,
            "pichgoal" => self.drawing.height = number,
            "picscalex" => self.drawing.scale.0 = value,
            "picscaley" => self.drawing.scale.1 = value,
            "red" => self.color[0] = Some(number.clamp(0, 255) as u8),
            "green" => self.color[1] = Some(number.clamp(0, 255) as u8),
            "blue" => self.color[2] = Some(number.clamp(0, 255) as u8),
            "paperw" | "paperh" | "margl" | "margr" | "margt" | "margb" => {
                let names = ["paperw", "paperh", "margl", "margr", "margt", "margb"];
                if let Some(name) = names.iter().find(|n| **n == word) {
                    self.paper.insert(name, number as f32 / 20.0);
                }
            }
            "par" | "sect" if self.state.place == Place::Note => self.push(' '),
            "par" if in_text => self.end_paragraph(true),
            "sect" | "page" if in_text => {
                self.end_paragraph(false);
                self.break_before = true;
            }
            "line" => self.push('\n'),
            "tab" => self.push('\t'),
            "emdash" => self.push('\u{2014}'),
            "endash" => self.push('\u{2013}'),
            "lquote" => self.push('\u{2018}'),
            "rquote" => self.push('\u{2019}'),
            "ldblquote" => self.push('\u{201c}'),
            "rdblquote" => self.push('\u{201d}'),
            "bullet" => self.push('\u{2022}'),
            "cell" if in_text => self.end_cell(),
            // The text of a table in a cell stays in the cell.
            "nestcell" | "nestrow" if in_text => self.end_paragraph(false),
            "row" if in_text => self.end_row(),
            _ => {
                self.character_word(word, value, on);
                self.paragraph_word(word, number, on);
                self.table_word(word, number, on);
            }
        }
    }

    fn enter(&mut self, place: Place) {
        self.state.place = place;
        self.buffer.clear();
    }

    fn color_at(&self, index: i64) -> Option<[u8; 3]> {
        *self.colors.get(usize::try_from(index).ok()?)?
    }

    fn character_word(&mut self, word: &str, value: Option<i64>, on: bool) {
        let number = value.unwrap_or(0);
        let color = self.color_at(number);
        let chars = &mut self.state.chars;
        let look = &mut chars.look;
        match word {
            "plain" => {
                *chars = Chars {
                    look: Look {
                        size: Some(12.0),
                        ..Look::default()
                    },
                    ..Chars::default()
                };
            }
            "b" => look.bold = on,
            "i" => look.italic = on,
            "ul" | "uld" | "uldash" | "uldb" | "ulw" | "ulwave" | "ulth" => look.underline = on,
            "ulnone" => look.underline = false,
            "strike" | "striked" => look.strike = on,
            "super" => (look.superscript, look.subscript) = (on, false),
            "sub" => (look.superscript, look.subscript) = (false, on),
            "nosupersub" => (look.superscript, look.subscript) = (false, false),
            "fs" if (2..=3_276).contains(&number) => look.size = Some(number as f32 / 2.0),
            "f" => chars.font = number,
            "cf" => look.color = color.filter(|c| *c != [0, 0, 0]),
            "highlight" | "cb" | "chcbpat" => look.highlight = color,
            "v" => chars.hidden = on,
            "caps" => chars.caps = on,
            _ => {}
        }
    }

    fn paragraph_word(&mut self, word: &str, number: i64, on: bool) {
        let para = &mut self.state.para;
        match word {
            "pard" => *para = Para::default(),
            "s" => para.style = number,
            "outlinelevel" => para.outline = u8::try_from(number).ok().filter(|l| *l < 6),
            "ql" => para.align = None,
            "qc" => para.align = Some(Align::Center),
            "qr" => para.align = Some(Align::Right),
            "qj" => para.align = Some(Align::Justify),
            "rtlpar" => para.right_to_left = true,
            "ltrpar" => para.right_to_left = false,
            "pagebb" => para.page_break = on,
            "intbl" => para.in_table = on,
            "ls" => para.list = usize::try_from(number).unwrap_or(0).min(OLD_LIST - 1),
            "ilvl" => para.level = number.clamp(0, 8) as u8,
            _ => {}
        }
    }

    fn table_word(&mut self, word: &str, number: i64, on: bool) {
        match word {
            "trowd" => {
                self.row.shapes.clear();
                self.row.left = 0;
                self.row.is_header = false;
                self.shape = Shape::default();
            }
            "trleft" => self.row.left = number,
            "trhdr" => self.row.is_header = on,
            "clmgf" | "clmrg" => self.shape.goes_on = word == "clmrg",
            "clvmgf" => self.shape.is_tall = true,
            "clvmrg" => self.shape.is_covered = true,
            "clcbpat" => self.shape.fill = self.color_at(number),
            "clvertalc" => self.shape.vertical_align = Some(VerticalAlign::Middle),
            "clvertalb" => self.shape.vertical_align = Some(VerticalAlign::Bottom),
            "clbrdrt" | "clbrdrb" | "clbrdrl" | "clbrdrr" | "trbrdrt" | "trbrdrh" => {
                self.has_borders = true;
            }
            "cellx" => {
                let mut shape = std::mem::take(&mut self.shape);
                shape.right = number;
                if self.row.shapes.len() < MAX_COLUMNS {
                    self.row.shapes.push(shape);
                }
            }
            _ => {}
        }
    }

    /// Takes in the paragraph. Without `is_marked`, only when there is something in it.
    fn end_paragraph(&mut self, is_marked: bool) {
        let para = self.state.para;
        let marker = std::mem::take(&mut self.marker);
        if self.inlines.is_empty() && !is_marked {
            return;
        }
        let kind = match para.outline {
            Some(level) => Kind::Heading(level + 1),
            None => self.styles.get(&para.style).copied().unwrap_or_default(),
        };
        let new = Paragraph {
            kind,
            align: match para.align {
                None if para.right_to_left => Some(Align::Right),
                align => align,
            },
            right_to_left: para.right_to_left,
            page_break: std::mem::take(&mut self.break_before) || para.page_break,
            list: self.mark(para, &marker),
            inlines: std::mem::take(&mut self.inlines),
        };
        self.items += 1;
        let block = Block::Paragraph(new);
        if para.in_table {
            self.cell.push(block);
        } else {
            self.end_table();
            self.out.push(block);
        }
    }

    fn mark(&mut self, para: Para, marker: &str) -> Option<ListMark> {
        let is_old = marker.starts_with('\0');
        let list = match para.list {
            0 if is_old => OLD_LIST,
            0 => return None,
            list => list,
        };
        let level = para.level;
        let text = marker.trim_matches(|c: char| c == '\0' || c.is_whitespace());
        let label = text.trim_matches(['(', ')', '.']);
        let ordered = label.len() < text.len()
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
            && !label.is_empty()
            || !label.is_empty() && label.chars().all(|c| c.is_ascii_digit());
        for deeper in level + 1..9 {
            self.numbers.remove(&(list, deeper));
        }
        let mut start = None;
        if ordered {
            let next = self.numbers.get(&(list, level)).map_or(1, |n| n + 1);
            let last = label.rsplit('.').next().and_then(|n| n.parse().ok());
            let number: i64 = last.unwrap_or(next);
            start = (number != next).then_some(number);
            self.numbers.insert((list, level), number.min(1 << 40));
        }
        Some(ListMark {
            list,
            level,
            ordered,
            start,
            continues: false,
        })
    }

    fn end_cell(&mut self) {
        // A cell is part of a table, also when its paragraph does not say so.
        let says_so = std::mem::replace(&mut self.state.para.in_table, true);
        self.end_paragraph(false);
        self.state.para.in_table = says_so;
        let blocks = std::mem::take(&mut self.cell);
        if self.row.cells.len() < MAX_COLUMNS {
            self.row.cells.push(blocks);
        }
    }

    fn end_row(&mut self) {
        let row = Row {
            left: self.row.left,
            is_header: self.row.is_header,
            shapes: self.row.shapes.clone(),
            cells: std::mem::take(&mut self.row.cells),
        };
        self.items += row.cells.len();
        if !row.cells.is_empty() {
            self.rows.push(row);
        }
    }

    fn end_table(&mut self) {
        if !self.row.cells.is_empty() {
            self.end_row();
        }
        self.out.append(&mut self.cell);
        let rows = std::mem::take(&mut self.rows);
        let has_borders = std::mem::take(&mut self.has_borders);
        if !rows.is_empty() {
            self.out.push(Block::Table(table(rows, has_borders)));
        }
    }
}

/// Works out the columns from where the cells of each row end.
fn table(rows: Vec<Row>, has_borders: bool) -> Table {
    /// Cells that end this close to each other, in twentieths of a point, are in one column.
    const NEAR: i64 = 40;
    let mut edges: Vec<i64> = Vec::new();
    for row in &rows {
        edges.push(row.left);
        edges.extend(row.shapes.iter().map(|s| s.right));
    }
    edges.sort_unstable();
    edges.dedup_by(|a, b| *a - *b <= NEAR);
    let column = |x: i64| edges.partition_point(|e| *e < x - NEAR);
    let header_rows = rows.iter().take_while(|r| r.is_header).count();
    /// A cell, its first column, and whether it is one with the cell above it.
    type Placed = (usize, Cell, bool, bool);
    let mut placed: Vec<Vec<Placed>> = Vec::with_capacity(rows.len());
    for row in rows {
        let mut out: Vec<Placed> = Vec::new();
        let mut start = column(row.left);
        for (index, blocks) in row.cells.into_iter().enumerate() {
            let shape = row.shapes.get(index).cloned();
            let end = shape.as_ref().map_or(start + 1, |s| column(s.right));
            let columns = end.saturating_sub(start).max(1);
            let shape = shape.unwrap_or_default();
            if shape.goes_on
                && let Some((_, cell, ..)) = out.last_mut()
            {
                cell.columns += columns;
                cell.blocks.extend(blocks);
            } else {
                let cell = Cell {
                    blocks,
                    columns,
                    rows: 1,
                    fill: shape.fill,
                    align: None,
                    vertical_align: shape.vertical_align,
                    lines: [None; 4],
                };
                out.push((start, cell, shape.is_covered, shape.is_tall));
            }
            start += columns;
        }
        placed.push(out);
    }
    // From the bottom up, so that a cell knows how many rows below belong to it.
    let mut below: HashMap<usize, usize> = HashMap::new();
    for row in placed.iter_mut().rev() {
        let mut covered = HashMap::new();
        for (start, cell, is_covered, is_tall) in row.iter_mut() {
            let rows = below.get(start).copied().unwrap_or(0) + 1;
            if *is_covered {
                covered.insert(*start, rows);
            } else if *is_tall {
                cell.rows = rows;
            }
        }
        below = covered;
    }
    let mut open: HashMap<usize, usize> = HashMap::new();
    let rows = placed.into_iter().map(|row| {
        let mut cells = Vec::with_capacity(row.len());
        for (start, cell, is_covered, _) in row {
            let left = open.get(&start).copied().unwrap_or(0);
            if is_covered && left > 0 {
                open.insert(start, left - 1);
                continue;
            }
            open.insert(start, cell.rows - 1);
            cells.push(cell);
        }
        cells
    });
    let widths = edges.windows(2).map(|w| (w[1] - w[0]) as f32 / 20.0);
    Table {
        rows: rows.collect(),
        widths: widths.collect(),
        header_rows,
        has_borders,
    }
}
