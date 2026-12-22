//! Theme fonts and colors.

use std::collections::HashMap;

use crate::render::Color;

use super::xml::{NodeId, Xml};

#[derive(Debug, Clone, Default)]
pub struct Theme {
    colors: HashMap<String, Color>,
    /// Keyed by `major` or `minor` plus `Latin`, `EastAsia`, or `Bidi`.
    fonts: HashMap<String, String>,
}

impl Theme {
    pub fn read(xml: &Xml) -> Self {
        let mut theme = Self::default();
        let Some(elements) = xml.child(xml.root(), "a:themeElements") else {
            return theme;
        };
        if let Some(scheme) = xml.child(elements, "a:clrScheme") {
            for slot in xml.elements(scheme) {
                let name = xml.tag(slot).trim_start_matches("a:").to_owned();
                let color = xml.elements(slot).next().and_then(|c| {
                    let raw = xml.attr(c, "lastClr").or_else(|| xml.attr(c, "val"))?;
                    Color::from_hex(&raw)
                });
                if let Some(color) = color {
                    theme.colors.insert(name, color);
                }
            }
        }
        for (tag, key) in [("a:majorFont", "major"), ("a:minorFont", "minor")] {
            let Some(font) = xml.path(elements, &["a:fontScheme", tag]) else {
                continue;
            };
            for (tag, script) in [("a:latin", "Latin"), ("a:ea", "EastAsia"), ("a:cs", "Bidi")] {
                let face = xml.child(font, tag).and_then(|f| xml.attr(f, "typeface"));
                if let Some(face) = face.filter(|f| !f.trim().is_empty()) {
                    theme
                        .fonts
                        .insert(format!("{key}{script}"), face.into_owned());
                }
            }
        }
        theme
    }

    /// The font for a value such as `minorHAnsi`.
    pub fn font(&self, raw: &str) -> Option<String> {
        let key = match raw {
            "majorAscii" | "majorHAnsi" => "majorLatin",
            "minorAscii" | "minorHAnsi" => "minorLatin",
            other => other,
        };
        self.fonts.get(key).cloned()
    }

    pub fn named(&self, name: &str) -> Option<Color> {
        // The usual mapping from document colors to theme slots.
        let slot = match name {
            "text1" | "tx1" | "dark1" => "dk1",
            "background1" | "bg1" | "light1" => "lt1",
            "text2" | "tx2" | "dark2" => "dk2",
            "background2" | "bg2" | "light2" => "lt2",
            "hyperlink" => "hlink",
            "followedHyperlink" => "folHlink",
            other => other,
        };
        self.colors.get(slot).copied().or(match slot {
            "dk1" => Some(Color::BLACK),
            "lt1" => Some(Color::WHITE),
            _ => None,
        })
    }

    /// A color given as hex in `plain` or as a theme color in `themed` (with tint and shade
    /// attributes named after it). `None` is the automatic color.
    pub fn color(&self, xml: &Xml, node: NodeId, plain: &str, themed: &str) -> Option<Color> {
        if let Some(color) = xml.attr(node, themed).and_then(|name| self.named(&name)) {
            let amount = |suffix: &str| {
                // `w:themeTint` belongs to `w:themeColor`, `w:themeFillTint` to `w:themeFill`.
                let name = format!("{}{suffix}", themed.trim_end_matches("Color"));
                let raw = xml.attr(node, &name)?;
                Some(f32::from(u8::from_str_radix(&raw, 16).ok()?) / 255.0)
            };
            let mut color = color;
            if let Some(keep) = amount("Tint") {
                color = with_luminance(color, |l| l * keep + (1.0 - keep));
            }
            if let Some(keep) = amount("Shade") {
                color = with_luminance(color, |l| l * keep);
            }
            return Some(color);
        }
        let raw = xml.attr(node, plain)?;
        Color::from_hex(&raw)
    }

    /// The color of a DrawingML fill or line: `a:solidFill` and the elements inside it.
    pub fn drawing_color(&self, xml: &Xml, fill: NodeId) -> Option<Color> {
        let node = xml.elements(fill).next()?;
        let value = xml.attr(node, "val");
        let mut color = match xml.tag(node) {
            "a:srgbClr" => Color::from_hex(&value?)?,
            "a:sysClr" => Color::from_hex(&xml.attr(node, "lastClr")?)?,
            "a:schemeClr" => self.named(&value?)?,
            "a:prstClr" => match &*value? {
                "white" => Color::WHITE,
                "red" => Color::rgb(255, 0, 0),
                "green" => Color::rgb(0, 128, 0),
                "blue" => Color::rgb(0, 0, 255),
                "yellow" => Color::rgb(255, 255, 0),
                "gray" | "grey" => Color::rgb(128, 128, 128),
                _ => Color::BLACK,
            },
            _ => return None,
        };
        for change in xml.elements(node) {
            let amount = xml
                .attr(change, "val")
                .and_then(|v| super::props::number(&v))
                .unwrap_or(100_000.0)
                / 100_000.0;
            color = match xml.tag(change) {
                "a:lumMod" => with_luminance(color, |l| l * amount),
                "a:lumOff" => with_luminance(color, |l| l + amount),
                "a:shade" => with_luminance(color, |l| l * amount),
                "a:tint" => with_luminance(color, |l| l * amount + (1.0 - amount)),
                "a:alpha" => color.with_alpha(amount),
                _ => color,
            };
        }
        Some(color)
    }
}

fn with_luminance(color: Color, change: impl Fn(f32) -> f32) -> Color {
    let [r, g, b] = [color.r, color.g, color.b].map(|c| f32::from(c) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    let d = max - min;
    let s = if d == 0.0 {
        0.0
    } else {
        d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6)
    };
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    let l = change(l).clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let byte = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    Color {
        a: color.a,
        ..Color::rgb(byte(r), byte(g), byte(b))
    }
}
