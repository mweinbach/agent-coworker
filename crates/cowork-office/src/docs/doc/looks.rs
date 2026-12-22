//! What the property changes of the file mean, as formatting for the document writer.

use std::sync::Arc;

use super::super::codepage;
use super::super::wml::{
    self, Border, Chars, Edges, Paint, Para, Shade, Tab, highlight_name, shade_name,
};
use super::bytes::{part, u8_at, u16_at, u32_at};
use super::old;
use super::sprm::{self, Sprm};

/// The font table: names, and the code pages of text from before Unicode.
#[derive(Debug, Default)]
pub struct Fonts {
    pub list: Vec<(Arc<str>, Option<u16>)>,
}

impl Fonts {
    pub fn name(&self, index: u16) -> Option<Arc<str>> {
        let font = self.list.get(usize::from(index))?;
        (!font.0.is_empty()).then(|| font.0.clone())
    }

    pub fn page(&self, index: u16) -> Option<u16> {
        self.list.get(usize::from(index))?.1
    }
}

/// Who changed text, as an index into the list of authors, and when.
pub type ChangedBy = (u16, u32);

/// Formatting of a stretch of text and what else is special about it.
#[derive(Debug, Clone, Default)]
pub struct CharLook {
    pub chars: Chars,
    /// Its characters stand for something else, such as a picture or a note mark.
    pub special: bool,
    pub picture: Option<u32>,
    /// The picture position is that of a form field's settings.
    pub is_form: bool,
    pub is_object: bool,
    /// Font and code of a character from a symbol font.
    pub symbol: Option<(u16, u16)>,
    /// The font, for text from before Unicode.
    pub font: Option<u16>,
    pub language: Option<u16>,
    pub inserted: Option<ChangedBy>,
    pub deleted: Option<ChangedBy>,
}

pub fn paint(value: &[u8]) -> Paint {
    match value {
        [_, _, _, 0xff, ..] => Paint::Auto,
        [r, g, b, ..] => Paint::Rgb([*r, *g, *b]),
        _ => Paint::Auto,
    }
}

/// One of the 16 numbered colors.
pub fn numbered(index: u8) -> Paint {
    const COLORS: [[u8; 3]; 16] = [
        [0, 0, 0],
        [0, 0, 255],
        [0, 255, 255],
        [0, 255, 0],
        [255, 0, 255],
        [255, 0, 0],
        [255, 255, 0],
        [255, 255, 255],
        [0, 0, 128],
        [0, 128, 128],
        [0, 128, 0],
        [128, 0, 128],
        [128, 0, 0],
        [128, 128, 0],
        [128, 128, 128],
        [192, 192, 192],
    ];
    match usize::from(index).checked_sub(1) {
        Some(index) if index < 16 => Paint::Rgb(COLORS[index]),
        _ => Paint::Auto,
    }
}

fn border_name(kind: u8) -> &'static str {
    match kind {
        0 | 0xff => "nil",
        2 => "thick",
        3 => "double",
        6 => "dotted",
        7 => "dashed",
        8 => "dotDash",
        9 => "dotDotDash",
        10 => "triple",
        11 => "thinThickSmallGap",
        12 => "thickThinSmallGap",
        13 => "thinThickThinSmallGap",
        14 => "thinThickMediumGap",
        15 => "thickThinMediumGap",
        16 => "thinThickThinMediumGap",
        17 => "thinThickLargeGap",
        18 => "thickThinLargeGap",
        19 => "thinThickThinLargeGap",
        20 => "wave",
        21 => "doubleWave",
        22 => "dashSmallGap",
        23 => "dashDotStroked",
        24 => "threeDEmboss",
        25 => "threeDEngrave",
        26 => "outset",
        27 => "inset",
        _ => "single",
    }
}

fn border(kind: u8, size: u8, space: u8, color: Paint) -> Border {
    let style = border_name(kind);
    if style == "nil" {
        return Border::NONE;
    }
    Border {
        style,
        // Pictures along the edge of a page count in points; a line stands in for them.
        size: if kind >= 0x40 { 24 } else { size },
        space: space & 0x1f,
        color,
        shadow: space & 0x20 != 0,
    }
}

/// A border of four bytes. `None` when it says nothing.
pub fn short_border(value: &[u8]) -> Option<Border> {
    match value {
        [0xff, 0xff, 0xff, 0xff, ..] => Some(Border::NONE),
        [_, 0, ..] => None,
        [size, kind, color, space, ..] => Some(border(*kind, *size, *space, numbered(*color))),
        _ => None,
    }
}

/// A border of eight bytes, with any color.
pub fn long_border(value: &[u8]) -> Option<Border> {
    match value {
        [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, ..] => Some(Border::NONE),
        [_, _, _, _, _, 0, ..] => None,
        [_, _, _, _, size, kind, space, ..] => Some(border(*kind, *size, *space, paint(value))),
        _ => None,
    }
}

/// Shading of two bytes.
pub fn short_shade(word: u16) -> Shade {
    if word == 0xffff {
        return Shade::solid(Paint::Auto);
    }
    Shade {
        pattern: shade_name(word >> 10),
        front: numbered((word & 0x1f) as u8),
        back: numbered(((word >> 5) & 0x1f) as u8),
    }
}

/// Shading of ten bytes, with any colors.
pub fn long_shade(value: &[u8]) -> Option<Shade> {
    if value.len() < 10 {
        return None;
    }
    if value[..8] == [0xff; 8] {
        return Some(Shade::solid(Paint::Auto));
    }
    Some(Shade {
        pattern: shade_name(u16_at(value, 8)?),
        front: paint(value),
        back: paint(&value[4..]),
    })
}

/// An offset from an edge, or one of the values that mean an alignment.
pub fn place(value: i32, vertical: bool) -> Option<Result<i32, &'static str>> {
    Some(match (value, vertical) {
        (0, true) => return None,
        (0, false) => Err("left"),
        (-4, false) | (-8, true) => Err("center"),
        (-8, false) => Err("right"),
        (-4, true) => Err("top"),
        (-12, true) => Err("bottom"),
        (-12, false) | (-16, true) => Err("inside"),
        (-16, false) | (-20, true) => Err("outside"),
        // Offsets are stored one higher so that they do not look like an alignment.
        (at, _) => Ok(at - 1),
    })
}

/// What a position is measured from: horizontally, then vertically.
pub fn anchors(code: u8) -> (&'static str, &'static str) {
    (
        match code >> 6 {
            1 => "margin",
            2 => "page",
            _ => "text",
        },
        match (code >> 4) & 3 {
            0 => "margin",
            1 => "page",
            _ => "text",
        },
    )
}

/// What the formatting of text refers to.
pub struct Names<'a> {
    pub fonts: &'a Fonts,
    /// What a character style, on top of the paragraph's style, comes to.
    pub style: &'a dyn Fn(Option<u16>) -> Chars,
    pub style_id: &'a dyn Fn(u16) -> Option<Arc<str>>,
}

pub fn apply_chars(look: &mut CharLook, changes: &[u8], names: &Names<'_>) {
    let mut own = None;
    for change in sprm::read(changes) {
        apply_char(look, change, &mut own, names);
    }
}

fn apply_char(look: &mut CharLook, change: Sprm<'_>, own: &mut Option<u16>, names: &Names<'_>) {
    let byte = change.byte();
    let word = change.word();
    let fonts = names.fonts;
    let toggle = |of: fn(&Chars) -> Option<bool>| match byte {
        0 => Some(false),
        1 => Some(true),
        // The opposite of what the style says.
        0x81 => Some(!of(&(names.style)(*own)).unwrap_or(false)),
        _ => None,
    };
    let chars = &mut look.chars;
    match change.code {
        0x0800 => look.deleted = (byte == 1).then(|| look.deleted.unwrap_or_default()),
        0x0801 => look.inserted = (byte == 1).then(|| look.inserted.unwrap_or_default()),
        // Who and when can be left over from a change that is not there any more.
        0x4804 => look.inserted.iter_mut().for_each(|by| by.0 = word),
        0x4863 => look.deleted.iter_mut().for_each(|by| by.0 = word),
        0x6805 => {
            let time = u32_at(change.value, 0).unwrap_or(0);
            look.inserted.iter_mut().for_each(|by| by.1 = time);
        }
        0x6864 => {
            let time = u32_at(change.value, 0).unwrap_or(0);
            look.deleted.iter_mut().for_each(|by| by.1 = time);
        }
        0x6a03 | 0x680e => {
            look.picture = u32_at(change.value, 0);
            look.special = true;
        }
        0x0806 => look.is_form = byte != 0,
        0x080a | 0x0856 => look.is_object = byte != 0,
        0x0855 => look.special = byte == 1,
        0x6a09 => {
            look.symbol = u16_at(change.value, 2).map(|code| (word, code));
            look.special = true;
        }
        0x4a30 => {
            *own = Some(word);
            chars.style = (names.style_id)(word);
        }
        0x2a33 => {
            *chars = Chars {
                style: chars.style.take(),
                ..Chars::default()
            }
        }
        0x0835 => chars.bold = toggle(|c| c.bold),
        0x0836 => chars.italic = toggle(|c| c.italic),
        0x0837 => chars.strike = toggle(|c| c.strike),
        0x0838 => chars.outline = toggle(|c| c.outline),
        0x0839 => chars.shadow = toggle(|c| c.shadow),
        0x083a => chars.small_caps = toggle(|c| c.small_caps),
        0x083b => chars.caps = toggle(|c| c.caps),
        0x083c => chars.hidden = toggle(|c| c.hidden),
        0x2a53 => chars.double_strike = toggle(|c| c.double_strike),
        0x0854 => chars.imprint = toggle(|c| c.imprint),
        0x0858 => chars.emboss = toggle(|c| c.emboss),
        0x085a => chars.rtl = toggle(|c| c.rtl),
        0x085c => chars.bold_complex = toggle(|c| c.bold_complex),
        0x085d => chars.italic_complex = toggle(|c| c.italic_complex),
        0x2a0c => chars.highlight = Some(highlight_name(byte)),
        0x2a3e => chars.underline = Some(underline(byte)),
        0x8840 => chars.spacing = Some(change.number()),
        0x2a42 => chars.color = Some(numbered(byte)),
        0x4a43 => chars.size = Some(word),
        0x4845 => chars.raised = Some(change.number()),
        0x2a48 => {
            chars.vertical = Some(match byte {
                1 => "superscript",
                2 => "subscript",
                _ => "baseline",
            });
        }
        0x484b => chars.kern = Some(word),
        0x4a4f => {
            chars.fonts.latin = fonts.name(word);
            look.font = Some(word);
        }
        0x4a50 => chars.fonts.east_asia = fonts.name(word),
        0x4a51 => chars.fonts.other = fonts.name(word),
        0x4a5e => chars.fonts.complex = fonts.name(word),
        // Before Word 97 there was one font for all characters.
        0x4a3d => {
            look.font = Some(word);
            if let Some(name) = fonts.name(word) {
                chars.fonts = wml::Fonts::all(&name);
            }
        }
        0x4852 => chars.scale = Some(word),
        0x4a61 => chars.size_complex = Some(word),
        0x6865 => chars.border = short_border(change.value),
        0xca72 => chars.border = long_border(change.value),
        0x4866 => chars.shade = Some(short_shade(word)),
        0xca71 => chars.shade = long_shade(change.value),
        0x486d | 0x4873 => {
            look.language = Some(word);
            chars.language = codepage::language(word).map(Into::into);
        }
        0x6870 => chars.color = Some(paint(change.value)),
        0x6877 => chars.underline_color = Some(paint(change.value)),
        _ => {}
    }
}

fn underline(kind: u8) -> &'static str {
    match kind {
        0 | 5 => "none",
        2 => "words",
        3 => "double",
        4 => "dotted",
        6 => "thick",
        7 => "dash",
        9 => "dotDash",
        10 => "dotDotDash",
        11 => "wave",
        20 => "dottedHeavy",
        23 => "dashedHeavy",
        25 => "dashDotHeavy",
        26 => "dashDotDotHeavy",
        27 => "wavyHeavy",
        39 => "dashLong",
        43 => "wavyDouble",
        55 => "dashLongHeavy",
        _ => "single",
    }
}

/// Formatting of a paragraph and its place in tables.
#[derive(Debug, Clone, Default)]
pub struct ParaLook {
    pub para: Para,
    /// Its style, as a place in the style sheet.
    pub style: u16,
    /// The list it is numbered by, counted from 1, and the level.
    pub list: Option<u16>,
    pub level: Option<u8>,
    /// The number of tables it is in.
    pub depth: usize,
    pub ends_row: bool,
    pub ends_inner_cell: bool,
    /// Places in the data stream with more changes.
    pub more: Vec<usize>,
    /// Numbering that is kept in the paragraph itself, and which kind of it applies.
    pub numbering: Option<Vec<u8>>,
    pub numbering_kind: u8,
}

pub fn apply_para(look: &mut ParaLook, changes: &[u8]) {
    for change in sprm::read(changes) {
        apply_para_change(look, change);
    }
}

fn tabs(para: &mut Para, value: &[u8], loose: bool) {
    let mut at = 1;
    let mut positions = |count: usize| -> Vec<i32> {
        let found = part(value, at, count * 2).as_chunks::<2>().0;
        at += count * 2;
        let read = found.iter().map(|b| i16::from_le_bytes(*b).into());
        read.collect()
    };
    let removed = positions(u8_at(value, 0).unwrap_or(0).into());
    // One form also says how close a tab must be to count.
    let near = positions(if loose { removed.len() } else { 0 });
    for (index, position) in removed.iter().enumerate() {
        let near = near.get(index).copied().unwrap_or(0).max(0);
        para.tabs
            .retain(|t| (t.position - position).abs() > near.max(1));
        para.tabs.push(Tab {
            position: *position,
            align: "clear",
            leader: "none",
        });
    }
    let count = usize::from(u8_at(value, at).unwrap_or(0));
    at += 1;
    let added = part(value, at, count * 2).as_chunks::<2>().0;
    for (index, position) in added.iter().enumerate() {
        let kind = u8_at(value, at + count * 2 + index).unwrap_or(0);
        let position = i16::from_le_bytes(*position).into();
        para.tabs.retain(|t| t.position != position);
        para.tabs.push(Tab {
            position,
            align: match kind & 7 {
                1 => "center",
                2 => "right",
                3 => "decimal",
                4 => "bar",
                _ => "left",
            },
            leader: match (kind >> 3) & 7 {
                1 => "dot",
                2 => "hyphen",
                3 => "underscore",
                4 => "heavy",
                5 => "middleDot",
                _ => "none",
            },
        });
    }
}

fn set_side(edges: &mut Edges, index: u16, border: Option<Border>) {
    let border = Some(border.unwrap_or(Border::NONE));
    match index {
        0 => edges.top = border,
        1 => edges.left = border,
        2 => edges.bottom = border,
        3 => edges.right = border,
        _ => edges.inside_h = border,
    }
}

fn apply_para_change(look: &mut ParaLook, change: Sprm<'_>) {
    let para = &mut look.para;
    let on = change.on();
    let number = change.number();
    match change.code {
        0x4600 => look.style = change.word(),
        0x2602 if (1..=9).contains(&look.style) => {
            let level = i32::from(look.style) + i32::from(change.byte().cast_signed());
            look.style = level.clamp(1, 9) as u16;
        }
        // The first one names the side of the page, the other the side the text starts from.
        0x2403 | 0x2461 => {
            let mirrored = change.code == 0x2403 && para.rtl == Some(true);
            para.align = Some(match (change.byte(), mirrored) {
                (0, false) | (2, true) => "left",
                (1, _) => "center",
                (2, false) | (0, true) => "right",
                (4, _) => "distribute",
                (5, _) => "mediumKashida",
                (7, _) => "highKashida",
                (8, _) => "lowKashida",
                (9, _) => "thaiDistribute",
                _ => "both",
            });
        }
        0x2405 => para.keep_lines = Some(on),
        0x2406 => para.keep_next = Some(on),
        0x2407 => para.page_break_before = Some(on),
        0x260a => look.level = Some(change.byte().min(8)),
        0x460b => look.list = Some(change.word()),
        0x240c => para.no_line_numbers = Some(on),
        0xc60d => tabs(para, change.value, false),
        0xc615 => tabs(para, change.value, true),
        0x840e | 0x845d => para.right = Some(number),
        0x840f | 0x845e => para.left = Some(number),
        0x4610 | 0x465f => para.left = Some((para.left.unwrap_or(0) + number).max(0)),
        0x8411 | 0x8460 => para.first = Some(number),
        0x6412 => {
            let many = u16_at(change.value, 2) == Some(1);
            para.line = Some(match (number, many) {
                (n, _) if n < 0 => (-n, "exact"),
                (0, _) => (240, "auto"),
                (n, true) => (n, "auto"),
                (n, false) => (n, "atLeast"),
            });
        }
        0xa413 => para.before = Some(change.word().into()),
        0xa414 => para.after = Some(change.word().into()),
        0x245b => para.before_auto = Some(on),
        0x245c => para.after_auto = Some(on),
        0x246d => para.contextual = Some(on),
        0x2470 => para.mirror = Some(on),
        0x242a => para.no_hyphens = Some(on),
        0x2431 => para.widow_control = Some(on),
        0x2441 => para.rtl = Some(on),
        0x2640 => para.outline = Some(change.byte().min(9)),
        0x442d => para.shade = Some(short_shade(change.word())),
        0xc64d => para.shade = long_shade(change.value),
        0x6424..=0x6428 => {
            let border = short_border(change.value);
            set_side(&mut para.borders, change.code - 0x6424, border);
        }
        0xc64e..=0xc652 => {
            let border = long_border(change.value);
            set_side(&mut para.borders, change.code - 0xc64e, border);
        }
        0x2416 => look.depth = if on { look.depth.max(1) } else { 0 },
        0x6649 => look.depth = u32_at(change.value, 0).unwrap_or(0).min(1000) as usize,
        0x2417 | 0x244c => look.ends_row = on,
        0x244b => look.ends_inner_cell = on,
        0x6645 | 0x6646 | 0x646b => {
            let place = u32_at(change.value, 0).map(|at| at as usize);
            look.more.extend(place);
        }
        old::NUMBERING => look.numbering = Some(change.value.to_vec()),
        old::NUMBERING_LEVEL => look.numbering_kind = change.byte(),
        0x8418 | 0x8419 | 0x841a | 0x261b | 0x2423 | 0x442b | 0x442c | 0x842e | 0x842f => {
            apply_frame(para, change);
        }
        _ => {}
    }
}

/// Changes that place the paragraph apart from the text.
fn apply_frame(para: &mut Para, change: Sprm<'_>) {
    let number = change.number();
    let frame = para.frame.get_or_insert_default();
    match change.code {
        0x8418 => frame.x = place(number, false),
        0x8419 => frame.y = place(number, true),
        0x841a => frame.width = (number > 0).then_some(number),
        0x261b => {
            let (horizontal, vertical) = anchors(change.byte());
            frame.horizontal = Some(horizontal);
            frame.vertical = Some(vertical);
        }
        0x2423 => {
            frame.wrap = Some(match change.byte() {
                1 => "notBeside",
                2 => "around",
                3 => "none",
                4 => "tight",
                5 => "through",
                _ => "auto",
            });
        }
        0x442b => {
            let height = i32::from(change.word() & 0x7fff);
            frame.height = (height > 0).then_some((height, change.word() & 0x8000 == 0));
        }
        0x442c => {
            let kind = change.word() & 7;
            let lines = ((change.word() >> 3) & 0x1f) as u8;
            frame.drop_cap = matches!(kind, 1 | 2).then_some((lines, kind == 2));
        }
        0x842e => frame.space_v = Some(number),
        _ => frame.space_h = Some(number),
    }
}
