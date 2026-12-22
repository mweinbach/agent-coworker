//! The styles part of an .xlsb. Its lists keep their order, so the numbers of cell formats stay.

use super::records::{Record, Records, maybe_text, text};
use crate::sheets::older::bytes::Bytes;
use crate::sheets::older::changes::read_change;
use crate::sheets::older::looks::{
    Align, Border, Color, Edge, Fill, Font, Format, Gradient, Looks, MAX_FORMATS, MAX_STOPS,
    NamedStyle, table_part, table_styles,
};
use crate::sheets::xml::Element;

/// How many fonts, fills, borders, and styles are read.
const MAX_PARTS: usize = 65_000;

/// What formatted texts and cells need from the styles.
#[derive(Default)]
pub struct RawLooks {
    pub fonts: Vec<Font>,
    fills: Vec<usize>,
    borders: Vec<usize>,
    /// How many cell formats there are.
    pub formats: usize,
    /// How many changes to looks there are before those that only newer versions have.
    pub changes: usize,
    in_bases: bool,
    table_styles: Vec<Element>,
    default_styles: (Option<String>, Option<String>),
}

impl RawLooks {
    /// Reads the part and puts everything into the styles of the new workbook.
    pub fn read(part: &[u8], looks: &mut Looks) -> Self {
        let mut own = Self::default();
        for record in Records::new(part) {
            let _ = own.record(record, looks);
        }
        looks.fonts = own
            .fonts
            .iter()
            .map(|f| f.element("font", "name"))
            .collect();
        let (table, pivot) = std::mem::take(&mut own.default_styles);
        looks.table_styles = table_styles(std::mem::take(&mut own.table_styles), table, pivot);
        own
    }

    fn record(&mut self, record: Record<'_>, looks: &mut Looks) -> Option<()> {
        let mut b = record.bytes();
        match record.kind {
            0x2C => {
                let id = b.u16()?.into();
                looks.numbers.insert(id, text(&mut b)?);
            }
            0x2B if self.fonts.len() < MAX_PARTS => {
                self.fonts.push(read_font(&mut b).unwrap_or_default());
            }
            0x2D if self.fills.len() < MAX_PARTS => {
                let fill = read_fill(&mut b).unwrap_or_default();
                self.fills.push(looks.add_fill(&fill));
            }
            0x2E if self.borders.len() < MAX_PARTS => {
                let border = read_border(&mut b).unwrap_or_default();
                self.borders.push(looks.add_border(&border));
            }
            0x272 => self.in_bases = true,
            0x273 => self.in_bases = false,
            0x2F => {
                let format = self.read_format(&mut b).unwrap_or_default();
                let list = if self.in_bases {
                    &mut looks.bases
                } else {
                    self.formats += 1;
                    &mut looks.cells
                };
                if list.len() < MAX_FORMATS {
                    list.push(format.element());
                }
            }
            0x30 if looks.styles.len() < MAX_PARTS => {
                let base = b.len32()?;
                let flags = b.u16()?;
                let builtin = (b.u8()?, b.u8()?);
                let style = NamedStyle {
                    name: text(&mut b)?,
                    base,
                    builtin: (flags & 1 != 0).then_some(builtin),
                    is_hidden: flags & 2 != 0,
                    is_custom: flags & 4 != 0,
                };
                looks.styles.push(style.element());
            }
            0x1FB if looks.changes.len() < MAX_FORMATS => {
                // Other parts name them by number, so the place of a damaged one is kept.
                let change = b.skip(2).and_then(|()| read_change(&mut b));
                looks.changes.push(change.unwrap_or_default().element());
                self.changes = looks.changes.len();
            }
            // The rules of newer versions count these on their own.
            0x493 if looks.changes.len() < MAX_FORMATS => {
                let change = b.skip(6).and_then(|()| read_change(&mut b));
                looks.changes.push(change.unwrap_or_default().element());
            }
            0x1FC => {
                b.skip(4)?;
                self.default_styles = (maybe_text(&mut b)?, maybe_text(&mut b)?);
            }
            0x1FE => {
                let flags = b.u16()?;
                b.skip(4)?;
                let mut style = Element::new("tableStyle").with("name", text(&mut b)?);
                for (bit, name) in [(1, "pivot"), (2, "table")] {
                    if flags >> bit & 1 == 0 {
                        style.set_attr(name, "0");
                    }
                }
                self.table_styles.push(style);
            }
            0x200 => {
                let part = table_part(b.u32()?, b.u32()?, b.u32()?)?;
                self.table_styles.last_mut()?.push(part);
            }
            0x1DB => {
                let rgb = b.take(3)?;
                if looks.palette.len() < 64 {
                    looks.palette.push([rgb[0], rgb[1], rgb[2]]);
                }
            }
            _ => {}
        }
        Some(())
    }

    fn read_format(&self, b: &mut Bytes<'_>) -> Option<Format> {
        let parent = b.u16()?;
        let number = b.u16()?.into();
        let (font, fill, border) = (b.len16()?, b.len16()?, b.len16()?);
        let (rotation, indent) = (b.u8()?, b.u8()?);
        let flags = b.u32()?;
        let on = |bit: u32| flags >> bit & 1 != 0;
        Some(Format {
            number,
            font: if font < self.fonts.len() { font } else { 0 },
            fill: self.fills.get(fill).copied().unwrap_or(0),
            border: self.borders.get(border).copied().unwrap_or(0),
            parent: (!self.in_bases).then_some(if parent == u16::MAX { 0 } else { parent.into() }),
            align: Align {
                horizontal: Some((flags & 7) as u8),
                vertical: Some((flags >> 3 & 7) as u8),
                is_wrapped: Some(on(6)),
                rotation: Some(rotation.into()),
                indent: Some(indent.into()),
                relative_indent: None,
                justifies_last: Some(on(7)),
                shrinks: Some(on(8)),
                reading_order: Some((flags >> 10 & 3) as u8),
            },
            is_locked: on(12),
            is_hidden: on(13),
            has_button: on(14),
            is_quoted: on(15),
            used: (flags >> 16 & 0x3F) as u8,
        })
    }
}

pub fn read_font(b: &mut Bytes<'_>) -> Option<Font> {
    let size = f64::from(b.u16()?) / 20.0;
    let flags = b.u16()?;
    let weight = b.u16()?;
    let script = b.u16()?;
    let (underline, family, charset) = (b.u8()?, b.u8()?, b.u8()?);
    b.skip(1)?;
    let color = Color::read(b)?;
    let scheme = b.u8()?;
    let on = |bit: u16| flags >> bit & 1 != 0;
    Some(Font {
        name: text(b)?,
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
        scheme,
        color: Some(color),
    })
}

fn read_fill(b: &mut Bytes<'_>) -> Option<Fill> {
    const GRADIENT: u32 = 0x28;
    let pattern = b.u32()?;
    let (front, back) = (Color::read(b)?, Color::read(b)?);
    if pattern != GRADIENT {
        return Some(Fill {
            pattern: Some(pattern),
            front: Some(front),
            back: Some(back),
            gradient: None,
        });
    }
    let mut gradient = Gradient::read(b)?;
    let count = b.len32()?.min(MAX_STOPS);
    for _ in 0..count {
        let color = Color::read(b)?;
        gradient.stops.push((b.f64()?, color));
    }
    Some(Fill {
        gradient: Some(gradient),
        ..Fill::default()
    })
}

fn read_border(b: &mut Bytes<'_>) -> Option<Border> {
    let flags = b.u8()?;
    let mut edge = || {
        let line = u32::from(b.u16()?);
        let color = Color::read(b)?;
        Some(Some(Edge {
            line,
            color: Some(color),
        }))
    };
    Some(Border {
        top: edge()?,
        bottom: edge()?,
        left: edge()?,
        right: edge()?,
        diagonal: edge()?,
        is_down: flags & 1 != 0,
        is_up: flags & 2 != 0,
        ..Border::default()
    })
}
