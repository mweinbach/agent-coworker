//! Looks as lists of single properties, which .xlsb files use for changes to a format and .xls files
//! for the formats of Excel 2007 and later.

use super::bytes::Bytes;
use super::looks::{
    Align, Border, Change, Color, Edge, Fill, Gradient, MAX_STOPS, scheme_name, script_name,
    underline_name,
};
use crate::sheets::numfmt::builtin_format;
use crate::sheets::xml::Element;

/// Reads the list after the header of its record.
pub fn read_change(bytes: &mut Bytes<'_>) -> Option<Change> {
    bytes.skip(2)?;
    let count = bytes.u16()?;
    let mut parts = Parts::default();
    for _ in 0..count {
        let kind = bytes.u16()?;
        let length = bytes.len16()?.checked_sub(4)?;
        let mut data = Bytes(bytes.take(length)?);
        // A property that is damaged is left out.
        let _ = parts.add(kind, &mut data);
    }
    Some(parts.finish())
}

#[derive(Default)]
struct Parts {
    fill: Fill,
    has_fill: bool,
    border: Border,
    has_border: bool,
    align: Align,
    font: Vec<(&'static str, Element)>,
    number: Option<u32>,
    code: Option<String>,
    protection: Element,
}

fn read_edge(data: &mut Bytes<'_>) -> Option<Edge> {
    let color = Color::read(data)?;
    Some(Edge {
        line: data.u16()?.into(),
        color: Some(color),
    })
}

impl Parts {
    fn font(&mut self, name: &'static str, value: impl std::fmt::Display) {
        self.font
            .push((name, Element::new(name).with("val", value)));
    }

    fn add(&mut self, kind: u16, data: &mut Bytes<'_>) -> Option<()> {
        let mut on = || data.u8().map(|b| b != 0);
        match kind {
            0x00..=0x04 => {
                self.has_fill = true;
                match kind {
                    0x00 => self.fill.pattern = Some(data.u8()?.into()),
                    0x01 => self.fill.front = Some(Color::read(data)?),
                    0x02 => self.fill.back = Some(Color::read(data)?),
                    0x03 => self.fill.gradient = Some(Gradient::read(data)?),
                    _ => {
                        data.skip(2)?;
                        let place = data.f64()?;
                        let color = Color::read(data)?;
                        let gradient = self.fill.gradient.as_mut()?;
                        if gradient.stops.len() < MAX_STOPS {
                            gradient.stops.push((place, color));
                        }
                    }
                }
            }
            0x05 => {
                let color = Color::read(data)?.element("color");
                self.font.push(("color", color));
            }
            0x06..=0x0E => {
                self.has_border = true;
                let border = &mut self.border;
                match kind {
                    0x0D => border.is_up = on()?,
                    0x0E => border.is_down = on()?,
                    _ => {
                        let edge = Some(read_edge(data)?);
                        *match kind {
                            0x06 => &mut border.top,
                            0x07 => &mut border.bottom,
                            0x08 => &mut border.left,
                            0x09 => &mut border.right,
                            0x0A => &mut border.diagonal,
                            0x0B => &mut border.vertical,
                            _ => &mut border.horizontal,
                        } = edge;
                    }
                }
            }
            0x0F => self.align.horizontal = Some(data.u8()?),
            0x10 => self.align.vertical = Some(data.u8()?),
            0x11 => self.align.rotation = Some(data.u8()?.into()),
            0x12 => self.align.indent = Some(data.u16()?),
            0x13 => self.align.reading_order = Some(data.u8()?),
            0x14 => self.align.is_wrapped = Some(on()?),
            0x15 => self.align.justifies_last = Some(on()?),
            0x16 => self.align.shrinks = Some(on()?),
            0x18 => {
                let count = data.len16()?;
                let name = data.wide(count)?;
                self.font("name", name);
            }
            0x19 => {
                let weight = data.u16()?;
                self.font("b", u8::from(weight >= 600));
            }
            0x1A => {
                let line = underline_name(data.u16()? as u8).unwrap_or("none");
                self.font("u", line);
            }
            0x1B => {
                let script = script_name(data.u16()?).unwrap_or("baseline");
                self.font("vertAlign", script);
            }
            0x1C..=0x21 => {
                let name = ["i", "strike", "outline", "shadow", "condense", "extend"]
                    [usize::from(kind - 0x1C)];
                let is_on = on()?;
                self.font(name, u8::from(is_on));
            }
            0x22 => {
                let charset = data.u8()?;
                self.font("charset", charset);
            }
            0x23 => {
                let family = data.u8()?;
                self.font("family", family);
            }
            0x24 => {
                let size = f64::from(data.u32()?.min(8_191)) / 20.0;
                self.font("sz", size);
            }
            0x25 => {
                let scheme = scheme_name(data.u8()?).unwrap_or("none");
                self.font("scheme", scheme);
            }
            0x26 => {
                let count = data.len16()?;
                self.code = Some(data.wide(count)?);
            }
            0x29 => self.number = Some(data.u16()?.into()),
            0x2A => self.align.relative_indent = Some(data.i16()?.into()),
            0x2B | 0x2C => {
                let name = if kind == 0x2B { "locked" } else { "hidden" };
                let is_on = on()?;
                self.protection.name = "protection".into();
                self.protection
                    .set_attr(name, if is_on { "1" } else { "0" });
            }
            _ => {}
        }
        Some(())
    }

    fn finish(self) -> Change {
        Change {
            font: font_element(self.font),
            number: number_format(self.number, self.code),
            fill: self.has_fill.then(|| self.fill.element()),
            align: self.align.element(),
            border: self.has_border.then(|| self.border.element(true)),
            protection: (!self.protection.name.is_empty()).then_some(self.protection),
        }
    }
}

/// The parts of a font that change, in the order files need.
pub fn font_element(mut parts: Vec<(&'static str, Element)>) -> Option<Element> {
    const ORDER: [&str; 15] = [
        "b",
        "i",
        "strike",
        "condense",
        "extend",
        "outline",
        "shadow",
        "u",
        "vertAlign",
        "sz",
        "color",
        "name",
        "family",
        "charset",
        "scheme",
    ];
    parts.sort_by_key(|(name, _)| ORDER.iter().position(|o| o == name));
    parts.dedup_by_key(|(name, _)| *name);
    let mut font = Element::new("font");
    parts.into_iter().for_each(|(_, part)| font.push(part));
    (!font.children.is_empty()).then_some(font)
}

/// A number format from its number, its text, or both.
pub fn number_format(number: Option<u32>, code: Option<String>) -> Option<(u32, String)> {
    match (number, code) {
        (Some(number), Some(code)) => Some((number, code)),
        (Some(number), None) => {
            let code = builtin_format(number)?;
            Some((number, code.to_owned()))
        }
        // A number that no other format has.
        (None, Some(code)) => Some((
            crate::sheets::numfmt::builtin_id(&code).unwrap_or(400),
            code,
        )),
        (None, None) => None,
    }
}
