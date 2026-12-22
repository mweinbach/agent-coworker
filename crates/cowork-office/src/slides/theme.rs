//! Themes: colors, fonts, and the fill, line, and effect styles shapes refer to.

use std::collections::HashMap;
use std::sync::Arc;

use super::xml::{Element, XmlDoc};
use crate::render::Color;

/// The twelve theme colors in file order.
pub const COLOR_SLOTS: [&str; 12] = [
    "dk1", "lt1", "dk2", "lt2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6",
    "hlink", "folHlink",
];

const DEFAULT_COLORS: [Color; 12] = [
    Color::BLACK,
    Color::WHITE,
    Color::rgb(0x44, 0x54, 0x6a),
    Color::rgb(0xe7, 0xe6, 0xe6),
    Color::rgb(0x44, 0x72, 0xc4),
    Color::rgb(0xed, 0x7d, 0x31),
    Color::rgb(0xa5, 0xa5, 0xa5),
    Color::rgb(0xff, 0xc0, 0x00),
    Color::rgb(0x5b, 0x9b, 0xd5),
    Color::rgb(0x70, 0xad, 0x47),
    Color::rgb(0x05, 0x63, 0xc1),
    Color::rgb(0x95, 0x4f, 0x72),
];

#[derive(Debug, Clone, Default)]
pub struct Fonts {
    pub latin: String,
    pub east_asian: String,
    pub complex: String,
}

#[derive(Debug, Clone)]
pub struct Theme {
    pub name: String,
    pub colors: [Color; 12],
    pub major: Fonts,
    pub minor: Fonts,
    doc: Option<Arc<XmlDoc>>,
}

impl Default for Theme {
    fn default() -> Self {
        let fonts = Fonts {
            latin: "Calibri".into(),
            ..Fonts::default()
        };
        Self {
            name: String::new(),
            colors: DEFAULT_COLORS,
            major: fonts.clone(),
            minor: fonts,
            doc: None,
        }
    }
}

impl Theme {
    pub fn read(doc: Arc<XmlDoc>) -> Self {
        let mut theme = Self {
            name: doc.root.attr("name").unwrap_or_default().to_owned(),
            ..Self::default()
        };
        // An override part holds the schemes directly.
        let base = doc.root.child("themeElements").unwrap_or(&doc.root);
        if let Some(scheme) = base.child("clrScheme") {
            for (slot, color) in COLOR_SLOTS.iter().zip(&mut theme.colors) {
                if let Some(value) = scheme
                    .child(slot)
                    .and_then(|e| e.elements().next())
                    .and_then(fixed_color)
                {
                    *color = value;
                }
            }
        }
        let fonts = |name: &str, fonts: &mut Fonts| {
            let Some(set) = base.path(&["fontScheme", name]) else {
                return;
            };
            let face = |kind| {
                set.child(kind)
                    .and_then(|e| e.attr("typeface"))
                    .unwrap_or_default()
                    .to_owned()
            };
            let script = |script| {
                set.named("font")
                    .find(|f| f.attr("script") == Some(script))
                    .and_then(|f| f.attr("typeface"))
                    .map(str::to_owned)
            };
            let latin = face("latin");
            if !latin.is_empty() {
                fonts.latin = latin;
            }
            fonts.east_asian = face("ea");
            if fonts.east_asian.is_empty() {
                fonts.east_asian = script("Jpan").unwrap_or_default();
            }
            fonts.complex = face("cs");
        };
        fonts("majorFont", &mut theme.major);
        fonts("minorFont", &mut theme.minor);
        theme.doc = Some(doc);
        theme
    }

    /// Entry `index` (from 1) of a list in the format scheme.
    fn style(&self, list: &str, index: usize) -> Option<&Element> {
        let root = &self.doc.as_ref()?.root;
        root.child("themeElements")
            .unwrap_or(root)
            .path(&["fmtScheme", list])?
            .elements()
            .nth(index.checked_sub(1)?)
    }

    pub fn fill(&self, index: usize) -> Option<&Element> {
        if index > 1000 {
            self.style("bgFillStyleLst", index - 1000)
        } else {
            self.style("fillStyleLst", index)
        }
    }

    pub fn line(&self, index: usize) -> Option<&Element> {
        self.style("lnStyleLst", index)
    }

    pub fn effects(&self, index: usize) -> Option<&Element> {
        self.style("effectStyleLst", index)?.child("effectLst")
    }

    /// Resolves a theme font reference such as `+mn-lt`. Other names come back unchanged.
    pub fn font<'a>(&'a self, name: &'a str) -> &'a str {
        let Some(reference) = name.strip_prefix('+') else {
            return name;
        };
        let fonts = if reference.starts_with("mj") {
            &self.major
        } else {
            &self.minor
        };
        match reference.rsplit('-').next() {
            Some("ea") => &fonts.east_asian,
            Some("cs") => &fonts.complex,
            _ => &fonts.latin,
        }
    }
}

/// A theme seen through a master's or slide's color map.
#[derive(Debug, Clone)]
pub struct Scheme {
    pub theme: Arc<Theme>,
    map: HashMap<String, String>,
}

impl Scheme {
    pub fn new(theme: Arc<Theme>, map: Option<&Element>) -> Self {
        let mut names: HashMap<String, String> = [
            ("bg1", "lt1"),
            ("tx1", "dk1"),
            ("bg2", "lt2"),
            ("tx2", "dk2"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .collect();
        if let Some(map) = map {
            for (key, value) in &map.attrs {
                if !key.contains(':') {
                    names.insert(key.clone(), value.clone());
                }
            }
        }
        Self { theme, map: names }
    }

    /// A color by scheme name, such as `accent1` or `tx1`.
    pub fn named(&self, name: &str) -> Option<Color> {
        let slot = self.map.get(name).map_or(name, String::as_str);
        let index = COLOR_SLOTS.iter().position(|s| *s == slot)?;
        Some(self.theme.colors[index])
    }

    pub fn accent(&self, index: usize) -> Color {
        self.named(&format!("accent{}", index % 6 + 1))
            .unwrap_or(Color::BLACK)
    }

    /// The color an element such as `a:solidFill` contains. `placeholder` stands in for `phClr`.
    pub fn child_color(&self, parent: &Element, placeholder: Option<Color>) -> Option<Color> {
        parent.elements().find_map(|e| self.color(e, placeholder))
    }

    pub fn color(&self, element: &Element, placeholder: Option<Color>) -> Option<Color> {
        let base = match element.local() {
            "schemeClr" => match element.attr("val")? {
                "phClr" => placeholder.unwrap_or(Color::BLACK),
                name => self.named(name)?,
            },
            _ => fixed_color(element)?,
        };
        Some(adjust(base, element))
    }
}

/// Colors that do not depend on a theme.
fn fixed_color(element: &Element) -> Option<Color> {
    let percent = |name: &str| percent(element.attr(name)?);
    match element.local() {
        "srgbClr" => Color::from_hex(element.attr("val")?),
        "sysClr" => element
            .attr("lastClr")
            .and_then(Color::from_hex)
            .or_else(|| match element.attr("val")? {
                "window" | "btnHighlight" | "highlightText" => Some(Color::WHITE),
                "btnFace" | "menu" | "scrollBar" => Some(Color::rgb(0xf0, 0xf0, 0xf0)),
                _ => Some(Color::BLACK),
            }),
        "prstClr" => named_color(element.attr("val")?),
        "scrgbClr" => Some(Color::rgb(
            from_linear(percent("r")?),
            from_linear(percent("g")?),
            from_linear(percent("b")?),
        )),
        "hslClr" => {
            let hue = element.num("hue")? / 60_000.0;
            Some(from_hsl(hue, percent("sat")?, percent("lum")?, 255))
        }
        _ => None,
    }
}

/// `50000` or `50%` as 0.5.
pub fn percent(raw: &str) -> Option<f32> {
    let value: f32 = match raw.trim().strip_suffix('%') {
        Some(number) => number.parse::<f32>().ok()? / 100.0,
        None => raw.trim().parse::<f32>().ok()? / 100_000.0,
    };
    value.is_finite().then_some(value)
}

fn to_linear(c: u8) -> f32 {
    let c = f32::from(c) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let c = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (c * 255.0).round() as u8
}

pub(super) fn to_hsl(c: Color) -> (f32, f32, f32) {
    let [r, g, b] = [c.r, c.g, c.b].map(|v| f32::from(v) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    let d = max - min;
    if d < 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6);
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s, l)
}

pub(super) fn from_hsl(h: f32, s: f32, l: f32, a: u8) -> Color {
    let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let h = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let [r, g, b] = [r, g, b].map(|v| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8);
    Color { r, g, b, a }
}

/// Applies the changes nested in a color element, in order.
fn adjust(mut color: Color, element: &Element) -> Color {
    for change in element.elements() {
        let value = change.attr("val").and_then(percent).unwrap_or(1.0);
        let hsl = |edit: &dyn Fn(&mut (f32, f32, f32))| {
            let mut parts = to_hsl(color);
            edit(&mut parts);
            from_hsl(parts.0, parts.1, parts.2, color.a)
        };
        let linear = |edit: &dyn Fn(f32) -> f32| Color {
            r: from_linear(edit(to_linear(color.r))),
            g: from_linear(edit(to_linear(color.g))),
            b: from_linear(edit(to_linear(color.b))),
            a: color.a,
        };
        color = match change.local() {
            "alpha" => color.with_alpha(value),
            "alphaMod" => color.with_alpha(f32::from(color.a) / 255.0 * value),
            "alphaOff" => color.with_alpha(f32::from(color.a) / 255.0 + value),
            "lumMod" => hsl(&|p| p.2 *= value),
            "lumOff" => hsl(&|p| p.2 += value),
            "lum" => hsl(&|p| p.2 = value),
            "satMod" => hsl(&|p| p.1 *= value),
            "satOff" => hsl(&|p| p.1 += value),
            "sat" => hsl(&|p| p.1 = value),
            "hueMod" => hsl(&|p| p.0 *= value),
            "hueOff" => {
                let degrees = change.num("val").unwrap_or(0.0) / 60_000.0;
                hsl(&|p| p.0 += degrees)
            }
            "hue" => {
                let degrees = change.num("val").unwrap_or(0.0) / 60_000.0;
                hsl(&|p| p.0 = degrees)
            }
            "shade" => linear(&|c| c * value),
            "tint" => linear(&|c| c * value + (1.0 - value)),
            "comp" => hsl(&|p| p.0 += 180.0),
            "inv" => linear(&|c| 1.0 - c),
            "gray" => {
                let y = 0.2126 * to_linear(color.r)
                    + 0.7152 * to_linear(color.g)
                    + 0.0722 * to_linear(color.b);
                linear(&|_| y)
            }
            _ => color,
        };
    }
    color
}

/// Mixes two colors, `amount` of the second.
pub fn mix(a: Color, b: Color, amount: f32) -> Color {
    let t = amount.clamp(0.0, 1.0);
    let part = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
    Color {
        r: part(a.r, b.r),
        g: part(a.g, b.g),
        b: part(a.b, b.b),
        a: part(a.a, b.a),
    }
}

/// How light a color looks, from 0 to 1.
pub fn luminance(c: Color) -> f32 {
    0.2126 * to_linear(c.r) + 0.7152 * to_linear(c.g) + 0.0722 * to_linear(c.b)
}

/// The contrast ratio of two colors as WCAG defines it, from 1 to 21.
pub fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

pub fn named_color(name: &str) -> Option<Color> {
    // DrawingML shortens these prefixes in some names.
    let mut full = name.to_ascii_lowercase();
    for (short, long) in [("dk", "dark"), ("lt", "light"), ("med", "medium")] {
        if let Some(rest) = full.strip_prefix(short)
            && !full.starts_with(long)
        {
            full = format!("{long}{rest}");
            break;
        }
    }
    let full = full.replace("grey", "gray");
    let value = NAMED.iter().find(|(n, _)| *n == full)?.1;
    let [_, r, g, b] = value.to_be_bytes();
    Some(Color::rgb(r, g, b))
}

#[rustfmt::skip]
const NAMED: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff), ("antiquewhite", 0xfaebd7), ("aqua", 0x00ffff), ("aquamarine", 0x7fffd4),
    ("azure", 0xf0ffff), ("beige", 0xf5f5dc), ("bisque", 0xffe4c4), ("black", 0x000000),
    ("blanchedalmond", 0xffebcd), ("blue", 0x0000ff), ("blueviolet", 0x8a2be2), ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887), ("cadetblue", 0x5f9ea0), ("chartreuse", 0x7fff00), ("chocolate", 0xd2691e),
    ("coral", 0xff7f50), ("cornflowerblue", 0x6495ed), ("cornsilk", 0xfff8dc), ("crimson", 0xdc143c),
    ("cyan", 0x00ffff), ("darkblue", 0x00008b), ("darkcyan", 0x008b8b), ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9), ("darkgreen", 0x006400), ("darkkhaki", 0xbdb76b), ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f), ("darkorange", 0xff8c00), ("darkorchid", 0x9932cc), ("darkred", 0x8b0000),
    ("darksalmon", 0xe9967a), ("darkseagreen", 0x8fbc8f), ("darkslateblue", 0x483d8b),
    ("darkslategray", 0x2f4f4f), ("darkturquoise", 0x00ced1), ("darkviolet", 0x9400d3),
    ("deeppink", 0xff1493), ("deepskyblue", 0x00bfff), ("dimgray", 0x696969), ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222), ("floralwhite", 0xfffaf0), ("forestgreen", 0x228b22), ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc), ("ghostwhite", 0xf8f8ff), ("gold", 0xffd700), ("goldenrod", 0xdaa520),
    ("gray", 0x808080), ("green", 0x008000), ("greenyellow", 0xadff2f), ("honeydew", 0xf0fff0),
    ("hotpink", 0xff69b4), ("indianred", 0xcd5c5c), ("indigo", 0x4b0082), ("ivory", 0xfffff0),
    ("khaki", 0xf0e68c), ("lavender", 0xe6e6fa), ("lavenderblush", 0xfff0f5), ("lawngreen", 0x7cfc00),
    ("lemonchiffon", 0xfffacd), ("lightblue", 0xadd8e6), ("lightcoral", 0xf08080), ("lightcyan", 0xe0ffff),
    ("lightgoldenrodyellow", 0xfafad2), ("lightgray", 0xd3d3d3), ("lightgreen", 0x90ee90),
    ("lightpink", 0xffb6c1), ("lightsalmon", 0xffa07a), ("lightseagreen", 0x20b2aa),
    ("lightskyblue", 0x87cefa), ("lightslategray", 0x778899), ("lightsteelblue", 0xb0c4de),
    ("lightyellow", 0xffffe0), ("lime", 0x00ff00), ("limegreen", 0x32cd32), ("linen", 0xfaf0e6),
    ("magenta", 0xff00ff), ("maroon", 0x800000), ("mediumaquamarine", 0x66cdaa), ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3), ("mediumpurple", 0x9370db), ("mediumseagreen", 0x3cb371),
    ("mediumslateblue", 0x7b68ee), ("mediumspringgreen", 0x00fa9a), ("mediumturquoise", 0x48d1cc),
    ("mediumvioletred", 0xc71585), ("midnightblue", 0x191970), ("mintcream", 0xf5fffa),
    ("mistyrose", 0xffe4e1), ("moccasin", 0xffe4b5), ("navajowhite", 0xffdead), ("navy", 0x000080),
    ("oldlace", 0xfdf5e6), ("olive", 0x808000), ("olivedrab", 0x6b8e23), ("orange", 0xffa500),
    ("orangered", 0xff4500), ("orchid", 0xda70d6), ("palegoldenrod", 0xeee8aa), ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee), ("palevioletred", 0xdb7093), ("papayawhip", 0xffefd5),
    ("peachpuff", 0xffdab9), ("peru", 0xcd853f), ("pink", 0xffc0cb), ("plum", 0xdda0dd),
    ("powderblue", 0xb0e0e6), ("purple", 0x800080), ("red", 0xff0000), ("rosybrown", 0xbc8f8f),
    ("royalblue", 0x4169e1), ("saddlebrown", 0x8b4513), ("salmon", 0xfa8072), ("sandybrown", 0xf4a460),
    ("seagreen", 0x2e8b57), ("seashell", 0xfff5ee), ("sienna", 0xa0522d), ("silver", 0xc0c0c0),
    ("skyblue", 0x87ceeb), ("slateblue", 0x6a5acd), ("slategray", 0x708090), ("snow", 0xfffafa),
    ("springgreen", 0x00ff7f), ("steelblue", 0x4682b4), ("tan", 0xd2b48c), ("teal", 0x008080),
    ("thistle", 0xd8bfd8), ("tomato", 0xff6347), ("turquoise", 0x40e0d0), ("violet", 0xee82ee),
    ("wheat", 0xf5deb3), ("white", 0xffffff), ("whitesmoke", 0xf5f5f5), ("yellow", 0xffff00),
    ("yellowgreen", 0x9acd32),
];

#[cfg(test)]
mod tests {
    use super::super::xml::snippet;
    use super::*;

    fn color(source: &str) -> Color {
        let scheme = Scheme::new(Arc::new(Theme::default()), None);
        scheme.color(&snippet(source).unwrap(), None).unwrap()
    }

    #[test]
    fn color_changes_match_the_values_powerpoint_shows() {
        // "Blue, Accent 1, Lighter 80%" and "Darker 25%" from the color picker.
        assert_eq!(
            color(
                r#"<a:schemeClr val="accent1"><a:lumMod val="20000"/><a:lumOff val="80000"/></a:schemeClr>"#
            ),
            Color::rgb(0xda, 0xe3, 0xf3)
        );
        assert_eq!(
            color(r#"<a:schemeClr val="accent1"><a:lumMod val="75000"/></a:schemeClr>"#),
            Color::rgb(0x2f, 0x55, 0x97)
        );
        assert_eq!(
            color(r#"<a:srgbClr val="FF0000"><a:alpha val="50%"/></a:srgbClr>"#).a,
            128
        );
        assert_eq!(
            color(r#"<a:prstClr val="dkBlue"/>"#),
            Color::rgb(0, 0, 0x8b)
        );
        assert_eq!(color(r#"<a:schemeClr val="tx1"/>"#), Color::BLACK);
    }

    #[test]
    fn hsl_round_trips() {
        for c in [
            Color::rgb(12, 200, 99),
            Color::rgb(255, 255, 0),
            Color::rgb(7, 7, 7),
        ] {
            let (h, s, l) = to_hsl(c);
            assert_eq!(from_hsl(h, s, l, 255), c);
        }
    }
}
