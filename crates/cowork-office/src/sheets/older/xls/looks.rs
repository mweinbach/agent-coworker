//! Fonts, formats, and cell styles of an .xls.

use std::collections::HashMap;

use super::globals::Text;
use super::records::Record;
use crate::sheets::older::bytes::Bytes;
use crate::sheets::older::changes::{font_element, number_format, read_change};
use crate::sheets::older::looks::{
    Align, Border, Change, Color, Edge, Fill, Font, Format, Gradient, Looks, MAX_STOPS, NamedStyle,
    script_name, style_name, underline_name,
};
use crate::sheets::xml::Element;

/// The cell format that a cell without its own has.
const USUAL: usize = 15;

/// The records about looks, in the order of the file.
#[derive(Default)]
pub struct RawLooks {
    pub fonts: Vec<Font>,
    numbers: HashMap<u16, String>,
    formats: Vec<RawFormat>,
    styles: Vec<NamedStyle>,
    pub palette: Vec<[u8; 3]>,
    changes: Vec<Change>,
    table_styles: Vec<Element>,
    default_table_style: Option<String>,
    default_pivot_style: Option<String>,
}

struct RawFormat {
    is_style: bool,
    parent: usize,
    font: usize,
    number: u16,
    align: Align,
    is_locked: bool,
    is_hidden: bool,
    is_quoted: bool,
    has_button: bool,
    used: u8,
    border: Border,
    fill: Fill,
    /// What Excel 2007 and later add: a color of the theme, and more.
    font_color: Option<Color>,
    scheme: Option<u8>,
}

/// Which font of the list a number stands for. Number 4 is never used.
pub fn font_index(number: u16) -> usize {
    let number = usize::from(number);
    if number > 4 { number - 1 } else { number }
}

impl RawLooks {
    pub fn read_font(&mut self, record: Record<'_>, text: &Text) -> Option<()> {
        let mut b = record.bytes();
        let size = f64::from(b.u16()?) / 20.0;
        let flags = b.u16()?;
        let color = b.u16()?;
        let weight = b.u16()?;
        let script = b.u16()?;
        let (underline, family, charset, _) = (b.u8()?, b.u8()?, b.u8()?, b.u8()?);
        let count = b.u8()?;
        let on = |bit: u16| flags >> bit & 1 != 0;
        self.fonts.push(Font {
            name: text.read(&mut b, count.into())?,
            size,
            bold: weight >= 600,
            italic: on(1),
            strike: on(3),
            outline: on(4),
            shadow: on(5),
            condense: on(6),
            extend: on(7),
            underline,
            script,
            family,
            charset,
            scheme: 0,
            color: (color != 0x7FFF).then(|| Color::indexed(color.into())),
        });
        Some(())
    }

    pub fn read_number(&mut self, record: Record<'_>, text: &Text) -> Option<()> {
        let mut b = record.bytes();
        let id = b.u16()?;
        let count = if text.is_old() {
            b.u8()?.into()
        } else {
            b.len16()?
        };
        let code = text.read(&mut b, count)?;
        self.numbers.insert(id, code);
        Some(())
    }

    /// The code of a number format, of the workbook or built in.
    pub fn number_code(&self, id: u16) -> Option<String> {
        self.numbers
            .get(&id)
            .cloned()
            .or_else(|| crate::sheets::numfmt::builtin_format(id.into()).map(str::to_owned))
    }

    pub fn read_palette(&mut self, record: Record<'_>) -> Option<()> {
        let (colors, _) = record.data.get(2..)?.as_chunks();
        self.palette = colors
            .iter()
            .take(56)
            .map(|[r, g, b, _]| [*r, *g, *b])
            .collect();
        Some(())
    }

    /// The colors by the numbers that records use: the palette, and then those of Windows.
    pub fn colors(&self) -> Vec<[u8; 3]> {
        const WINDOWS: [(usize, [u8; 3]); 4] = [
            (0x41, [255; 3]),
            (0x4E, [255; 3]),
            (0x50, [255, 255, 225]),
            (0x51, [0; 3]),
        ];
        let usual = |i: usize| {
            crate::xlsx::excel_indexed_color(i)
                .and_then(crate::sheets::styles::hex)
                .unwrap_or_default()
        };
        let mut colors: Vec<[u8; 3]> = (0..64).map(usual).collect();
        colors[8..8 + self.palette.len()].copy_from_slice(&self.palette);
        colors.resize(0x52, [0; 3]);
        for (index, color) in WINDOWS {
            colors[index] = color;
        }
        colors
    }

    pub fn read_format(&mut self, record: Record<'_>, is_old: bool) -> Option<()> {
        let mut b = record.bytes();
        let font = font_index(b.u16()?);
        let number = b.u16()?;
        let flags = b.u16()?;
        let align = b.u8()?;
        let color = |index: u32| Some(Color::indexed(index & 0x7F));
        let edge = |line: u32, index: u32| Edge {
            line,
            color: color(index),
        };
        let mut format = RawFormat {
            is_style: flags & 4 != 0,
            parent: usize::from(flags >> 4),
            font,
            number,
            align: Align {
                horizontal: Some(align & 7),
                is_wrapped: Some(align & 8 != 0),
                vertical: Some(align >> 4 & 7),
                justifies_last: Some(align & 0x80 != 0),
                ..Align::default()
            },
            is_locked: flags & 1 != 0,
            is_hidden: flags & 2 != 0,
            is_quoted: flags & 8 != 0,
            has_button: false,
            used: 0,
            border: Border::default(),
            fill: Fill::default(),
            font_color: None,
            scheme: None,
        };
        if is_old {
            let more = b.u8()?;
            format.align.rotation = Some([0, 255, 90, 180][usize::from(more & 3)]);
            format.used = more >> 2;
            let (area, lines) = (b.u32()?, b.u32()?);
            format.fill = Fill {
                pattern: Some(area >> 16 & 0x3F),
                front: color(area),
                back: color(area >> 7),
                gradient: None,
            };
            format.border.bottom = Some(edge(area >> 22 & 7, area >> 25));
            format.border.top = Some(edge(lines & 7, lines >> 9));
            format.border.left = Some(edge(lines >> 3 & 7, lines >> 16));
            format.border.right = Some(edge(lines >> 6 & 7, lines >> 23));
        } else {
            format.align.rotation = Some(b.u8()?.into());
            let more = b.u8()?;
            format.align.indent = Some((more & 15).into());
            format.align.shrinks = Some(more & 16 != 0);
            format.align.reading_order = Some(more >> 6);
            format.used = b.u8()? >> 2;
            let (sides, others, fill) = (b.u32()?, b.u32()?, b.u16()?);
            let border = &mut format.border;
            border.left = Some(edge(sides & 15, sides >> 16));
            border.right = Some(edge(sides >> 4 & 15, sides >> 23));
            border.top = Some(edge(sides >> 8 & 15, others));
            border.bottom = Some(edge(sides >> 12 & 15, others >> 7));
            border.diagonal = Some(edge(others >> 21 & 15, others >> 14));
            border.is_down = sides >> 30 & 1 != 0;
            border.is_up = sides >> 31 != 0;
            let fill = u32::from(fill);
            format.fill = Fill {
                pattern: Some(others >> 26),
                front: color(fill),
                back: color(fill >> 7),
                gradient: None,
            };
            format.has_button = fill >> 14 & 1 != 0;
        }
        self.formats.push(format);
        Some(())
    }

    /// The looks that Excel 2007 and later keep apart, because older ones do not have them.
    pub fn read_more(&mut self, record: Record<'_>) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(joined.get(super::records::NEWER_HEADER..)?);
        b.skip(2)?;
        let index = b.len16()?;
        b.skip(2)?;
        let count = b.u16()?;
        let format = self.formats.get_mut(index)?;
        for _ in 0..count {
            let kind = b.u16()?;
            let length = b.len16()?.checked_sub(4)?;
            let mut data = Bytes(b.take(length)?);
            let _ = format.extend(kind, &mut data);
        }
        Some(())
    }

    pub fn read_style(&mut self, record: Record<'_>, text: &Text) -> Option<()> {
        let mut b = record.bytes();
        let format = b.u16()?;
        let base = usize::from(format & 0xFFF);
        if format & 0x8000 != 0 {
            let (number, level) = (b.u8()?, b.u8()?);
            self.styles.push(NamedStyle {
                name: style_name(number, level)?,
                base,
                builtin: Some((number, level)),
                is_hidden: false,
                is_custom: false,
            });
        } else {
            let count = if text.is_old() {
                b.u8()?.into()
            } else {
                b.len16()?
            };
            self.styles.push(NamedStyle {
                name: text.read(&mut b, count)?,
                base,
                builtin: None,
                is_hidden: false,
                is_custom: false,
            });
        }
        Some(())
    }

    /// More about the cell style before it, such as which of Excel's own styles it is.
    pub fn read_more_style(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.newer();
        let flags = b.u8()?;
        b.skip(1)?;
        let (number, level) = (b.u8()?, b.u8()?);
        let count = b.len16()?;
        let name = b.wide(count)?;
        let style = self.styles.last_mut().filter(|s| s.name == name)?;
        if flags & 1 != 0 {
            style.builtin = Some((number, level));
        }
        style.is_hidden = flags & 2 != 0;
        style.is_custom = flags & 4 != 0;
        Some(())
    }

    pub fn read_change(&mut self, record: Record<'_>) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(
            joined
                .get(super::records::NEWER_HEADER..)
                .unwrap_or_default(),
        );
        let change = b.skip(2).and_then(|()| read_change(&mut b));
        // Table styles name them by number, so the place of a damaged one is kept.
        self.changes.push(change.unwrap_or_default());
        Some(())
    }

    pub fn read_table_styles(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.newer();
        b.skip(4)?;
        let (table, pivot) = (b.len16()?, b.len16()?);
        self.default_table_style = Some(b.wide(table)?);
        self.default_pivot_style = Some(b.wide(pivot)?);
        Some(())
    }

    pub fn read_table_style(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.newer();
        let flags = b.u16()?;
        b.skip(4)?;
        let count = b.len16()?;
        let mut style = Element::new("tableStyle").with("name", b.wide(count)?);
        if flags & 2 == 0 {
            style.set_attr("pivot", "0");
        }
        if flags & 4 == 0 {
            style.set_attr("table", "0");
        }
        self.table_styles.push(style);
        Some(())
    }

    pub fn read_table_style_part(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.newer();
        let (part, size, change) = (b.u32()?, b.u32()?, b.u32()?);
        let part = table_part(part, size, change)?;
        self.table_styles.last_mut()?.push(part);
        Some(())
    }

    /// Puts everything into the styles of the new workbook. Returns the new number of each cell
    /// format.
    pub fn build(&mut self, looks: &mut Looks) -> Vec<u32> {
        for (id, code) in &self.numbers {
            // The numbers below this one are Excel's own and are written only if they differ.
            let built_in = crate::sheets::numfmt::builtin_format((*id).into());
            if *id >= 164 || built_in.is_none_or(|b| !b.eq_ignore_ascii_case(code)) {
                let is_general = code.eq_ignore_ascii_case("general");
                let code = if is_general { "General" } else { code };
                looks.numbers.insert((*id).into(), code.to_owned());
            }
        }
        if !self.palette.is_empty() {
            looks.palette = self.colors();
            looks.palette.truncate(64);
        }
        let fonts: Vec<Element> = self
            .fonts
            .iter()
            .map(|f| f.element("font", "name"))
            .collect();
        looks.fonts = fonts;
        let mut themed: HashMap<String, usize> = HashMap::new();
        let mut bases: HashMap<usize, usize> = HashMap::new();
        let built: Vec<Format> = self
            .formats
            .iter()
            .map(|raw| {
                let mut font = if raw.font < self.fonts.len() {
                    raw.font
                } else {
                    0
                };
                if (raw.font_color.is_some() || raw.scheme.is_some())
                    && let Some(own) = self.fonts.get(font)
                {
                    let mut own = own.clone();
                    own.color = raw.font_color.or(own.color);
                    own.scheme = raw.scheme.unwrap_or(own.scheme);
                    let own = own.element("font", "name");
                    font = *themed.entry(own.to_xml()).or_insert_with(|| {
                        looks.fonts.push(own);
                        looks.fonts.len() - 1
                    });
                }
                Format {
                    number: raw.number.into(),
                    font,
                    fill: looks.add_fill(&raw.fill),
                    border: looks.add_border(&raw.border),
                    parent: None,
                    align: raw.align.clone(),
                    is_locked: raw.is_locked,
                    is_hidden: raw.is_hidden,
                    is_quoted: raw.is_quoted,
                    has_button: raw.has_button,
                    used: raw.used & 0x3F,
                }
            })
            .collect();
        for (i, format) in built.iter().enumerate() {
            if self.formats[i].is_style {
                bases.insert(i, looks.bases.len());
                looks.bases.push(format.element());
            }
        }
        // The new workbook has the usual format first. Formats that only styles have are at the
        // end, in case a cell of a damaged file names one.
        let is_cell = |i: &usize| !self.formats[*i].is_style;
        let usual = (USUAL < built.len() && is_cell(&USUAL)).then_some(USUAL);
        let all = 0..built.len();
        let order = usual
            .into_iter()
            .chain(all.clone().filter(|i| Some(*i) != usual && is_cell(i)))
            .chain(all.filter(|i| !is_cell(i)));
        let mut numbers = vec![0; built.len()];
        for i in order {
            let mut format = built[i].clone();
            let parent = if is_cell(&i) {
                self.formats[i].parent
            } else {
                i
            };
            format.parent = Some(bases.get(&parent).copied().unwrap_or(0));
            numbers[i] = looks.cells.len() as u32;
            looks.cells.push(format.element());
        }
        let mut names = std::collections::HashSet::new();
        for style in &self.styles {
            let Some(base) = bases.get(&style.base) else {
                continue;
            };
            if names.insert(style.name.to_lowercase()) {
                let style = NamedStyle {
                    name: style.name.clone(),
                    base: *base,
                    ..*style
                };
                looks.styles.push(style.element());
            }
        }
        looks.changes.extend(
            std::mem::take(&mut self.changes)
                .into_iter()
                .map(Change::element),
        );
        looks.table_styles = table_styles(
            std::mem::take(&mut self.table_styles),
            self.default_table_style.take(),
            self.default_pivot_style.take(),
        );
        numbers
    }
}

impl RawFormat {
    fn extend(&mut self, kind: u16, data: &mut Bytes<'_>) -> Option<()> {
        let recolor = |edge: &mut Option<Edge>, color: Color| {
            if let Some(edge) = edge {
                edge.color = Some(color);
            }
        };
        match kind {
            0x04 => self.fill.front = Some(Color::read_full(data)?),
            0x05 => self.fill.back = Some(Color::read_full(data)?),
            0x06 => self.fill.gradient = Some(read_gradient(data)?),
            0x07 => recolor(&mut self.border.top, Color::read_full(data)?),
            0x08 => recolor(&mut self.border.bottom, Color::read_full(data)?),
            0x09 => recolor(&mut self.border.left, Color::read_full(data)?),
            0x0A => recolor(&mut self.border.right, Color::read_full(data)?),
            0x0B => recolor(&mut self.border.diagonal, Color::read_full(data)?),
            0x0D => self.font_color = Some(Color::read_full(data)?),
            0x0E => self.scheme = Some(data.u8()?),
            0x0F => self.align.indent = Some(data.u16()?),
            _ => {}
        }
        Some(())
    }
}

fn read_gradient(data: &mut Bytes<'_>) -> Option<Gradient> {
    let mut gradient = Gradient::read(data)?;
    let count = data.len32()?.min(MAX_STOPS);
    for _ in 0..count {
        let kind = data.u16()?;
        let value = data.u32()?;
        let place = data.f64()?;
        let color = Color::of_kind(kind, value, data.f64()?);
        gradient.stops.push((place, color));
    }
    Some(gradient)
}

/// One part of a table style, such as its header.
pub fn table_part(part: u32, size: u32, change: u32) -> Option<Element> {
    const PARTS: [&str; 28] = [
        "wholeTable",
        "headerRow",
        "totalRow",
        "firstColumn",
        "lastColumn",
        "firstRowStripe",
        "secondRowStripe",
        "firstColumnStripe",
        "secondColumnStripe",
        "firstHeaderCell",
        "lastHeaderCell",
        "firstTotalCell",
        "lastTotalCell",
        "firstSubtotalColumn",
        "secondSubtotalColumn",
        "thirdSubtotalColumn",
        "firstSubtotalRow",
        "secondSubtotalRow",
        "thirdSubtotalRow",
        "blankRow",
        "firstColumnSubheading",
        "secondColumnSubheading",
        "thirdColumnSubheading",
        "firstRowSubheading",
        "secondRowSubheading",
        "thirdRowSubheading",
        "pageFieldLabels",
        "pageFieldValues",
    ];
    let mut e = Element::new("tableStyleElement").with("type", PARTS.get(part as usize)?);
    if (5..=8).contains(&part) && (2..=9).contains(&size) {
        e.set_attr("size", &size.to_string());
    }
    if change != u32::MAX {
        e.set_attr("dxfId", &change.to_string());
    }
    Some(e)
}

pub fn table_styles(
    mut styles: Vec<Element>,
    table: Option<String>,
    pivot: Option<String>,
) -> Option<Element> {
    if styles.is_empty() && table.is_none() {
        return None;
    }
    let mut list = Element::new("tableStyles").with("count", styles.len());
    for (attribute, name) in [("defaultTableStyle", table), ("defaultPivotStyle", pivot)] {
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            list.set_attr(attribute, &name);
        }
    }
    for style in &mut styles {
        let count = style.elements().count();
        style.set_attr("count", &count.to_string());
        list.push(style.clone());
    }
    Some(list)
}

/// Reads what a conditional format of an .xls changes.
pub fn read_old_change(b: &mut Bytes<'_>, raw: &RawLooks) -> Option<Change> {
    let flags = b.u32()?;
    let more = b.u16()?;
    // Most flags say that a value stays as it is.
    let changes = |bit: u32| flags >> bit & 1 == 0;
    let has = |bit: u32| flags >> bit & 1 != 0;
    let mut change = Change::default();
    if has(25) {
        if more & 1 != 0 {
            let size = b.len16()?.checked_sub(2)?;
            let code = Bytes(b.take(size)?).long_text();
            change.number = number_format(None, code);
        } else {
            b.skip(1)?;
            let id = b.u8()?;
            let code = raw.number_code(id.into());
            change.number = number_format(Some(id.into()), code);
        }
    }
    if has(26) {
        let mut b = Bytes(b.take(118)?);
        change.font = read_changed_font(&mut b);
    }
    if has(27) {
        let mut b = Bytes(b.take(8)?);
        let (align, rotation, indent) = (b.u8()?, b.u8()?, b.u8()?);
        b.skip(1)?;
        let relative = b.i32()?;
        change.align = Align {
            horizontal: changes(0).then_some(align & 7),
            vertical: changes(1).then_some(align >> 4 & 7),
            is_wrapped: changes(2).then_some(align & 8 != 0),
            rotation: changes(3).then_some(rotation.into()),
            justifies_last: changes(4).then_some(align & 0x80 != 0),
            indent: (changes(5) && relative == 255).then_some((indent & 15).into()),
            relative_indent: (changes(5) && relative != 255).then_some(relative),
            shrinks: changes(6).then_some(indent & 16 != 0),
            reading_order: (changes(31) && more & 0x8000 != 0).then_some(indent >> 6),
        }
        .element();
    }
    if has(28) {
        let (sides, others) = (b.u32()?, b.u32()?);
        let edge = |line: u32, color: u32| {
            Some(Edge {
                line: line & 15,
                color: Some(Color::indexed(color & 0x7F)),
            })
        };
        let either = |bit: u32, edge: Option<Edge>| edge.filter(|_| changes(bit));
        let is_down = sides >> 30 & 1 != 0;
        let is_up = sides >> 31 != 0;
        change.border = Some(
            Border {
                left: either(10, edge(sides, sides >> 16)),
                right: either(11, edge(sides >> 4, sides >> 23)),
                top: either(12, edge(sides >> 8, others)),
                bottom: either(13, edge(sides >> 12, others >> 7)),
                diagonal: edge(others >> 21, others >> 14).filter(|_| changes(14) || changes(15)),
                is_down: is_down && changes(14),
                is_up: is_up && changes(15),
                ..Border::default()
            }
            .element(true),
        );
    }
    if has(29) {
        let fill = b.u32()?;
        let color = |bit: u32, index: u32| changes(bit).then(|| Color::indexed(index & 0x7F));
        let pattern = changes(16).then_some(fill >> 10 & 0x3F);
        let (front, back) = (color(17, fill >> 16), color(18, fill >> 23));
        change.fill = Some(
            Fill {
                pattern,
                front,
                back,
                gradient: None,
            }
            .element(),
        );
    }
    if has(30) {
        let protection = b.u16()?;
        let mut e = Element::new("protection");
        for (bit, name, value) in [(8, "locked", 1), (9, "hidden", 2)] {
            if changes(bit) {
                e.set_attr(name, if protection & value != 0 { "1" } else { "0" });
            }
        }
        change.protection = Some(e);
    }
    Some(change)
}

fn read_changed_font(b: &mut Bytes<'_>) -> Option<Element> {
    let mut parts = Vec::new();
    let mut add = |name: &'static str, value: &dyn std::fmt::Display| {
        parts.push((name, Element::new(name).with("val", value)));
    };
    let mut name = Bytes(b.take(64)?);
    let count = name.u8()?;
    if count > 0
        && let Some(name) = name.text(count.into())
    {
        add("name", &name);
    }
    let size = b.i32()?;
    if (20..=8_191).contains(&size) {
        add("sz", &(f64::from(size) / 20.0));
    }
    let flags = b.u32()?;
    let (weight, script, underline) = (b.u16()?, b.u16()?, b.u8()?);
    b.skip(3)?;
    let color = b.i32()?;
    b.skip(4)?;
    let kept = b.u32()?;
    let (keeps_script, keeps_line, keeps_weight) = (b.u32()?, b.u32()?, b.u32()?);
    if keeps_weight == 0 && weight != 0xFFFF {
        add("b", &u8::from(weight >= 600));
    }
    for (bit, name) in [(1, "i"), (7, "strike")] {
        if kept >> bit & 1 == 0 {
            add(name, &(flags >> bit & 1));
        }
    }
    if keeps_script == 0 && script != 0xFFFF {
        add("vertAlign", &script_name(script).unwrap_or("baseline"));
    }
    if keeps_line == 0 && underline != 0xFF {
        add("u", &underline_name(underline).unwrap_or("none"));
    }
    if (0..0x7FFF).contains(&color) {
        let color = Color::indexed(color.unsigned_abs()).element("color");
        parts.push(("color", color));
    }
    font_element(parts)
}

/// Adds the newer colors that follow a change in the records of Excel 2007.
pub fn extend_change(b: &mut Bytes<'_>, change: &mut Change) -> Option<()> {
    b.skip(6)?;
    let count = b.u16()?;
    for _ in 0..count {
        let kind = b.u16()?;
        let length = b.len16()?.checked_sub(4)?;
        let mut data = Bytes(b.take(length)?);
        let _ = extend_part(kind, &mut data, change);
    }
    Some(())
}

fn extend_part(kind: u16, data: &mut Bytes<'_>, change: &mut Change) -> Option<()> {
    let recolor = |part: &mut Element, name: &str, color: Color| {
        let color = color.element(name);
        match part.child_mut(name) {
            Some(old) => *old = color,
            None => part.push(color),
        }
    };
    match kind {
        0x04 | 0x05 => {
            let name = if kind == 0x04 { "fgColor" } else { "bgColor" };
            let color = Color::read_full(data)?;
            let fill = change.fill.get_or_insert_with(|| Fill::default().element());
            recolor(fill.child_mut("patternFill")?, name, color);
        }
        0x06 => {
            let gradient = Some(read_gradient(data)?);
            let fill = Fill {
                gradient,
                ..Fill::default()
            };
            change.fill = Some(fill.element());
        }
        0x07..=0x0B => {
            let side = ["top", "bottom", "left", "right", "diagonal"][usize::from(kind - 0x07)];
            let color = Color::read_full(data)?;
            recolor(change.border.as_mut()?.child_mut(side)?, "color", color);
        }
        0x0D => {
            let color = Color::read_full(data)?;
            let font = change.font.get_or_insert_with(|| Element::new("font"));
            recolor(font, "color", color);
        }
        _ => {}
    }
    Some(())
}
