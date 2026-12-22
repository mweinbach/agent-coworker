//! The properties of drawn shapes, and the colors they and the text use.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::record::{Record, u16_at, u32_at};

/// Property numbers from the OfficeArt format.
pub mod id {
    pub const ROTATION: u16 = 0x04;
    pub const TEXT_LEFT: u16 = 0x81;
    pub const TEXT_TOP: u16 = 0x82;
    pub const TEXT_RIGHT: u16 = 0x83;
    pub const TEXT_BOTTOM: u16 = 0x84;
    pub const WRAP: u16 = 0x85;
    pub const ANCHOR: u16 = 0x87;
    pub const TEXT_FLOW: u16 = 0x88;
    pub const FONT_ROTATION: u16 = 0x89;
    pub const TEXT_FLAGS: u16 = 0xbf;
    pub const ART_TEXT: u16 = 0xc0;
    pub const ART_ALIGN: u16 = 0xc2;
    pub const ART_FONT: u16 = 0xc5;
    pub const ART_FLAGS: u16 = 0xff;
    pub const CROP_TOP: u16 = 0x100;
    pub const CROP_BOTTOM: u16 = 0x101;
    pub const CROP_LEFT: u16 = 0x102;
    pub const CROP_RIGHT: u16 = 0x103;
    pub const PICTURE: u16 = 0x104;
    pub const CLEAR_COLOR: u16 = 0x107;
    pub const CONTRAST: u16 = 0x108;
    pub const BRIGHTNESS: u16 = 0x109;
    pub const PICTURE_FLAGS: u16 = 0x13f;
    pub const PATH_LEFT: u16 = 0x140;
    pub const PATH_KIND: u16 = 0x144;
    pub const VERTICES: u16 = 0x145;
    pub const SEGMENTS: u16 = 0x146;
    pub const ADJUST: u16 = 0x147;
    pub const GUIDES: u16 = 0x156;
    pub const FILL_KIND: u16 = 0x180;
    pub const FILL_COLOR: u16 = 0x181;
    pub const FILL_OPACITY: u16 = 0x182;
    pub const FILL_BACK: u16 = 0x183;
    pub const FILL_BACK_OPACITY: u16 = 0x184;
    pub const FILL_PICTURE: u16 = 0x186;
    pub const FILL_ANGLE: u16 = 0x18b;
    pub const FILL_FOCUS: u16 = 0x18c;
    pub const FILL_TO_LEFT: u16 = 0x18d;
    pub const FILL_TO_TOP: u16 = 0x18e;
    pub const FILL_TO_RIGHT: u16 = 0x18f;
    pub const FILL_TO_BOTTOM: u16 = 0x190;
    pub const FILL_COLORS: u16 = 0x197;
    pub const FILL_FLAGS: u16 = 0x1bf;
    pub const LINE_COLOR: u16 = 0x1c0;
    pub const LINE_OPACITY: u16 = 0x1c1;
    pub const LINE_WIDTH: u16 = 0x1cb;
    pub const LINE_STYLE: u16 = 0x1cd;
    pub const LINE_DASH: u16 = 0x1ce;
    pub const LINE_START: u16 = 0x1d0;
    pub const LINE_JOIN: u16 = 0x1d6;
    pub const LINE_CAP: u16 = 0x1d7;
    pub const LINE_FLAGS: u16 = 0x1ff;
    pub const SHADOW_COLOR: u16 = 0x201;
    pub const SHADOW_OPACITY: u16 = 0x204;
    pub const SHADOW_X: u16 = 0x205;
    pub const SHADOW_Y: u16 = 0x206;
    pub const SHADOW_BLUR: u16 = 0x21c;
    pub const SHADOW_FLAGS: u16 = 0x23f;
    pub const MASTER_SHAPE: u16 = 0x301;
    pub const NAME: u16 = 0x380;
    pub const DESCRIPTION: u16 = 0x381;
    pub const SHAPE_FLAGS: u16 = 0x3bf;
    pub const TABLE_FLAGS: u16 = 0x39f;
}

const MAX_PROPERTIES: usize = 4_096;

/// The properties one shape sets itself.
#[derive(Debug, Clone, Default)]
pub struct Props<'a> {
    values: BTreeMap<u16, (u32, &'a [u8])>,
}

impl<'a> Props<'a> {
    pub fn read(&mut self, table: Record<'a>) {
        let count = usize::from(table.instance).min(MAX_PROPERTIES);
        // Longer values follow the list, in the same order.
        let mut extra = count * 6;
        for i in 0..count {
            let (Some(head), Some(value)) = (table.u16(i * 6), table.u32(i * 6 + 2)) else {
                break;
            };
            let mut data: &[u8] = &[];
            if head & 0x8000 != 0 {
                let rest = table.data.get(extra..).unwrap_or_default();
                let mut length = value as usize;
                // Some writers do not count the six bytes in front of a list.
                if is_list(head & 0x3fff)
                    && let (Some(count), Some(size)) = (u16_at(rest, 0), u16_at(rest, 4))
                {
                    let items = usize::from(count) * usize::from(item_size(size));
                    if length == items && length != 0 {
                        length += 6;
                    }
                }
                data = rest.get(..length).unwrap_or(rest);
                extra += data.len();
            }
            self.values.insert(head & 0x3fff, (value, data));
        }
    }

    pub fn get(&self, id: u16) -> Option<u32> {
        self.values.get(&id).map(|v| v.0)
    }

    pub fn data(&self, id: u16) -> Option<&'a [u8]> {
        self.values.get(&id).map(|v| v.1).filter(|d| !d.is_empty())
    }

    pub fn has_any(&self, range: std::ops::RangeInclusive<u16>) -> bool {
        self.values.range(range).next().is_some()
    }

    pub fn text(&self, id: u16) -> Option<String> {
        self.data(id)
            .map(super::record::utf16)
            .filter(|t| !t.is_empty())
    }
}

fn is_list(id: u16) -> bool {
    matches!(id, 0x145 | 0x146 | 0x151..=0x157 | 0x197 | 0x1cf | 0x3a0)
}

fn item_size(stored: u16) -> u16 {
    if stored == 0xfff0 { 4 } else { stored }
}

/// The items of a list property, each `size` bytes long.
pub fn list(data: &[u8]) -> (usize, impl Iterator<Item = &[u8]>) {
    let count = usize::from(u16_at(data, 0).unwrap_or(0));
    let size = usize::from(item_size(u16_at(data, 4).unwrap_or(0))).max(1);
    let items = data.get(6..).unwrap_or_default();
    (size, items.chunks_exact(size).take(count))
}

/// A shape's properties, then those of the master shape it follows, then the file's defaults.
#[derive(Clone, Default)]
pub struct Look<'p, 'a> {
    pub layers: Vec<&'p Props<'a>>,
    /// The colors that a workbook names by number, where a presentation has its color scheme.
    pub palette: &'p [[u8; 3]],
}

impl<'a> Look<'_, 'a> {
    pub fn own(&self) -> &Props<'a> {
        self.layers[0]
    }

    pub fn get(&self, id: u16) -> Option<u32> {
        self.layers.iter().find_map(|p| p.get(id))
    }

    pub fn int(&self, id: u16) -> Option<i32> {
        self.get(id).map(u32::cast_signed)
    }

    pub fn data(&self, id: u16) -> Option<&'a [u8]> {
        self.layers.iter().find_map(|p| p.data(id))
    }

    /// A yes or no value. The upper half of a group says which of its bits are set.
    pub fn flag(&self, group: u16, bit: u32) -> Option<bool> {
        flag(&self.layers, group, bit)
    }

    /// The same, without the file's defaults: pictures have other defaults than shapes.
    pub fn flag_of_picture(&self, group: u16, bit: u32) -> Option<bool> {
        flag(&self.layers[..self.layers.len() - 1], group, bit)
    }
}

fn flag(layers: &[&Props<'_>], group: u16, bit: u32) -> Option<bool> {
    layers.iter().find_map(|p| {
        let value = p.get(group)?;
        (value >> (bit + 16) & 1 != 0).then_some(value >> bit & 1 != 0)
    })
}

/// A color, as a place in the color scheme when the file names one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Scheme(u8),
    Rgb([u8; 3]),
}

/// What the eight colors of a scheme are called in a theme.
pub const SLOTS: [&str; 8] = [
    "bg1", "tx1", "bg2", "tx2", "accent1", "accent2", "hlink", "folHlink",
];

impl Color {
    /// A text color: red, green, blue, and which scheme color it is.
    pub fn of_text(value: u32) -> Option<Self> {
        let [r, g, b, index] = value.to_le_bytes();
        match index {
            0..=7 => Some(Self::Scheme(index)),
            0xfe => Some(Self::Rgb([r, g, b])),
            _ => None,
        }
    }

    pub fn to_xml(self) -> String {
        self.with("")
    }

    /// The color with changes such as `a:alpha` inside.
    pub fn with(self, inner: &str) -> String {
        let (name, value) = match self {
            Self::Scheme(slot) => ("schemeClr", SLOTS[usize::from(slot.min(7))].to_owned()),
            Self::Rgb([r, g, b]) => ("srgbClr", format!("{r:02X}{g:02X}{b:02X}")),
        };
        if inner.is_empty() {
            format!(r#"<a:{name} val="{value}"/>"#)
        } else {
            format!(r#"<a:{name} val="{value}">{inner}</a:{name}>"#)
        }
    }
}

/// A shape's color, with what changes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Tone {
    pub color: Color,
    changes: String,
}

impl Tone {
    /// Reads a color that may be made from another one of the same shape.
    pub fn read(look: &Look<'_, '_>, id: u16, default: Color) -> Self {
        let Some(value) = look.get(id) else {
            return Self::plain(default);
        };
        Self::of(look, value, default, 0)
    }

    pub fn plain(color: Color) -> Self {
        Self {
            color,
            changes: String::new(),
        }
    }

    pub fn of(look: &Look<'_, '_>, value: u32, default: Color, depth: usize) -> Self {
        let [r, g, b, flags] = value.to_le_bytes();
        if flags == 0xff {
            return Self::plain(default);
        }
        if flags & 0x08 != 0 {
            let own = look.palette.get(usize::from(r)).copied();
            return Self::plain(own.map_or(Color::Scheme(r & 7), Color::Rgb));
        }
        if flags & 0x10 == 0 {
            return Self::plain(Color::Rgb([r, g, b]));
        }
        let index = u32::from(r) | u32::from(g) << 8;
        let source = match index & 0xff {
            0xf0 | 0xf7 => id::FILL_COLOR,
            0xf1 | 0xf2 => id::LINE_COLOR,
            0xf3 => id::SHADOW_COLOR,
            0xf5 => id::FILL_BACK,
            0xf6 => 0x1c2,
            system => return Self::plain(system_color(system)),
        };
        // A color that is made from itself has no meaning.
        let base = look.get(source).filter(|_| depth < 4);
        let mut out = base.map_or(Self::plain(default), |v| {
            Self::of(look, v, default, depth + 1)
        });
        let amount = u32::from(b) * 100_000 / 255;
        let _ = match index >> 8 & 0xf {
            1 => write!(out.changes, r#"<a:lumMod val="{amount}"/>"#),
            2 => write!(
                out.changes,
                r#"<a:lumMod val="{amount}"/><a:lumOff val="{}"/>"#,
                100_000 - amount
            ),
            _ => Ok(()),
        };
        if index & 0x2000 != 0 {
            out.changes.push_str("<a:inv/>");
        }
        if index & 0x8000 != 0 {
            out.changes.push_str("<a:gray/>");
        }
        out
    }

    /// The color as XML. `opacity` is a 16.16 share.
    pub fn to_xml(&self, opacity: Option<u32>) -> String {
        let mut inner = self.changes.clone();
        if let Some(share) = opacity.filter(|o| *o < 0x1_0000) {
            let _ = write!(
                inner,
                r#"<a:alpha val="{}"/>"#,
                u64::from(share) * 100_000 / 0x1_0000
            );
        }
        self.color.with(&inner)
    }

    pub fn solid(&self, opacity: Option<u32>) -> String {
        format!("<a:solidFill>{}</a:solidFill>", self.to_xml(opacity))
    }
}

/// The colors Windows gives its own parts by default.
fn system_color(index: u32) -> Color {
    Color::Rgb(match index {
        5 | 14 | 20 | 24 => [0xff, 0xff, 0xff],
        2 | 13 => [0x00, 0x00, 0x80],
        1 => [0x00, 0x80, 0x80],
        4 | 10 | 11 | 15 | 22 => [0xc0, 0xc0, 0xc0],
        3 | 12 | 16 | 17 => [0x80, 0x80, 0x80],
        _ => [0x00, 0x00, 0x00],
    })
}

/// A 16.16 number.
pub fn fixed(value: u32) -> f64 {
    f64::from(value.cast_signed()) / 65_536.0
}

/// The color stops of a gradient: a color value and its place from 0 to 1.
pub fn stops(data: &[u8]) -> Vec<(u32, f64)> {
    let (size, items) = list(data);
    if size != 8 {
        return Vec::new();
    }
    items
        .take(256)
        .filter_map(|item| Some((u32_at(item, 0)?, fixed(u32_at(item, 4)?).clamp(0.0, 1.0))))
        .collect()
}
