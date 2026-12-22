//! Paragraph and run formatting as written in the file, before styles are resolved.
//!
//! Every property is optional, so a style, a numbering level, and direct formatting can be layered
//! with [`ParaProps::over`] and [`RunProps::over`]. Lengths are in points.

use crate::render::Color;
use crate::render::text::TabAlign;

use super::theme::Theme;
use super::xml::{NodeId, Xml};

/// Twentieths of a point, or a measurement with a unit in strict files.
pub fn twips(raw: &str) -> Option<f32> {
    let raw = raw.trim();
    for (unit, scale) in [
        ("pt", 1.0),
        ("in", 72.0),
        ("cm", 72.0 / 2.54),
        ("mm", 72.0 / 25.4),
        ("pc", 12.0),
        ("pi", 12.0),
    ] {
        if let Some(number) = raw.strip_suffix(unit) {
            return finite(number.trim().parse::<f32>().ok()? * scale);
        }
    }
    finite(raw.parse::<f32>().ok()? / 20.0)
}

/// Keeps absurd values from a damaged file out of the layout.
fn finite(value: f32) -> Option<f32> {
    (value.is_finite() && value.abs() < 50_000.0).then_some(value)
}

/// A number that arithmetic and comparison can rely on: "NaN" and "inf" also parse.
pub fn number(raw: &str) -> Option<f32> {
    raw.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

pub fn emu(raw: &str) -> Option<f32> {
    finite(raw.trim().parse::<f32>().ok()? / 12_700.0)
}

pub fn on(raw: Option<&str>) -> bool {
    !matches!(raw, Some("0" | "false" | "off" | "none"))
}

/// An on/off child element.
pub fn flag(xml: &Xml, node: NodeId, tag: &str) -> Option<bool> {
    let child = xml.child(node, tag)?;
    Some(on(xml.attr(child, "val").as_deref()))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineRule {
    Multiple,
    Exact,
    AtLeast,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Justify {
    Start,
    End,
    Left,
    Right,
    Center,
    Both,
}

impl Justify {
    fn parse(raw: &str) -> Self {
        match raw {
            "center" => Self::Center,
            "right" => Self::Right,
            "left" => Self::Left,
            "end" => Self::End,
            "both" | "distribute" | "thaiDistribute" | "lowKashida" | "mediumKashida"
            | "highKashida" => Self::Both,
            _ => Self::Start,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Start | Self::Left => "left",
            Self::End | Self::Right => "right",
            Self::Center => "center",
            Self::Both => "justify",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tab {
    pub position: f32,
    /// `None` removes a tab set by a style.
    pub align: Option<TabAlign>,
    pub leader: Option<char>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    /// Points. Zero for an explicit "no border".
    pub width: f32,
    pub color: Color,
    pub style: BorderStyle,
    /// Points between the border and the text.
    pub space: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderStyle {
    None,
    Single,
    Double,
    Dotted,
    Dashed,
}

impl Border {
    pub fn visible(&self) -> bool {
        self.style != BorderStyle::None && self.width > 0.0
    }
}

pub fn border(xml: &Xml, node: NodeId, theme: &Theme) -> Border {
    let style = match xml.attr(node, "val").as_deref().unwrap_or("none") {
        "nil" | "none" => BorderStyle::None,
        "double" | "triple" | "doubleWave" => BorderStyle::Double,
        "dotted" => BorderStyle::Dotted,
        "dashed" | "dashSmallGap" | "dotDash" | "dotDotDash" | "dashDotStroked" => {
            BorderStyle::Dashed
        }
        _ => BorderStyle::Single,
    };
    let number = |name: &str| xml.attr(node, name).and_then(|v| number(&v));
    Border {
        width: (number("sz").unwrap_or(4.0) / 8.0).clamp(0.25, 12.0),
        color: theme
            .color(xml, node, "color", "themeColor")
            .unwrap_or(Color::BLACK),
        style,
        space: number("space").unwrap_or(0.0).clamp(0.0, 31.0),
    }
}

/// The fill of a `w:shd` element. `Some(None)` is an explicit "no fill".
pub fn shading(xml: &Xml, parent: NodeId, theme: &Theme) -> Option<Option<Color>> {
    let shd = xml.child(parent, "shd")?;
    let fill = theme.color(xml, shd, "fill", "themeFill");
    let pattern = xml.attr(shd, "val").unwrap_or_default().into_owned();
    let front = theme.color(xml, shd, "color", "themeColor");
    let percent = match &*pattern {
        "solid" => 100.0,
        "nil" => return Some(None),
        p => p.strip_prefix("pct").and_then(number).unwrap_or(0.0),
    };
    if percent <= 0.0 {
        return Some(fill);
    }
    let front = front.unwrap_or(Color::BLACK);
    let back = fill.unwrap_or(Color::WHITE);
    let mix = |f: u8, b: u8| {
        (f32::from(b) + (f32::from(f) - f32::from(b)) * (percent / 100.0).min(1.0)).round() as u8
    };
    Some(Some(Color::rgb(
        mix(front.r, back.r),
        mix(front.g, back.g),
        mix(front.b, back.b),
    )))
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ParaProps {
    pub style: Option<String>,
    pub justify: Option<Justify>,
    pub left: Option<f32>,
    pub right: Option<f32>,
    /// Negative for a hanging indent.
    pub first: Option<f32>,
    pub before: Option<f32>,
    pub after: Option<f32>,
    pub before_auto: Option<bool>,
    pub after_auto: Option<bool>,
    /// A multiple of the line height, or points.
    pub line: Option<(f32, LineRule)>,
    pub keep_next: Option<bool>,
    pub keep_lines: Option<bool>,
    pub page_break_before: Option<bool>,
    pub widow_control: Option<bool>,
    pub contextual: Option<bool>,
    pub bidi: Option<bool>,
    pub num_id: Option<i64>,
    pub num_level: Option<usize>,
    /// 0 for Heading 1.
    pub outline: Option<usize>,
    pub tabs: Vec<Tab>,
    pub top: Option<Border>,
    pub bottom: Option<Border>,
    pub left_border: Option<Border>,
    pub right_border: Option<Border>,
    pub between: Option<Border>,
    pub fill: Option<Option<Color>>,
}

macro_rules! layer {
    ($top:expr, $under:expr, $($field:ident),+) => {
        $( $top.$field = $top.$field.take().or($under.$field.clone()); )+
    };
}

impl ParaProps {
    pub fn read(xml: &Xml, ppr: NodeId, theme: &Theme) -> Self {
        let ind = xml.child(ppr, "ind");
        let ind = |names: [&str; 2]| {
            let ind = ind?;
            names
                .iter()
                .find_map(|n| xml.attr(ind, n))
                .and_then(|v| twips(&v))
        };
        let spacing = xml.child(ppr, "spacing");
        let space = |name: &str| spacing.and_then(|s| xml.attr(s, name));
        let line = space("line").and_then(|raw| {
            let value = twips(&raw)?;
            Some(match space("lineRule").as_deref() {
                Some("exact") => (value.abs(), LineRule::Exact),
                Some("atLeast") => (value, LineRule::AtLeast),
                _ if value < 0.0 => (-value, LineRule::Exact),
                _ => (value / 12.0, LineRule::Multiple),
            })
        });
        let num = xml.child(ppr, "numPr");
        let num_val = |tag: &str| {
            num.and_then(|n| xml.val(n, tag))
                .and_then(|v| v.parse().ok())
        };
        let borders = xml.child(ppr, "pBdr");
        let side = |tag: &str| {
            borders
                .and_then(|b| xml.child(b, tag))
                .map(|b| border(xml, b, theme))
        };
        let mut tabs = Vec::new();
        if let Some(list) = xml.child(ppr, "tabs") {
            for tab in xml.all(list, "tab") {
                let Some(position) = xml.attr(tab, "pos").and_then(|p| twips(&p)) else {
                    continue;
                };
                tabs.push(Tab {
                    position,
                    align: match xml.attr(tab, "val").as_deref() {
                        Some("clear") => None,
                        Some("center") => Some(TabAlign::Center),
                        Some("right" | "end") => Some(TabAlign::Right),
                        Some("decimal") => Some(TabAlign::Decimal),
                        // A bar tab draws a line and does not stop the text.
                        Some("bar") => continue,
                        _ => Some(TabAlign::Left),
                    },
                    leader: match xml.attr(tab, "leader").as_deref() {
                        Some("dot") => Some('.'),
                        Some("hyphen") => Some('-'),
                        Some("underscore" | "heavy") => Some('_'),
                        Some("middleDot") => Some('\u{b7}'),
                        _ => None,
                    },
                });
            }
        }
        Self {
            style: xml.val(ppr, "pStyle").map(|v| v.into_owned()),
            justify: xml.val(ppr, "jc").map(|v| Justify::parse(&v)),
            left: ind(["left", "start"]),
            right: ind(["right", "end"]),
            first: ind(["hanging", "hanging"])
                .map(|v| -v)
                .or_else(|| ind(["firstLine", "firstLine"])),
            before: space("before").and_then(|v| twips(&v)),
            after: space("after").and_then(|v| twips(&v)),
            before_auto: space("beforeAutospacing").map(|v| on(Some(&v))),
            after_auto: space("afterAutospacing").map(|v| on(Some(&v))),
            line,
            keep_next: flag(xml, ppr, "keepNext"),
            keep_lines: flag(xml, ppr, "keepLines"),
            page_break_before: flag(xml, ppr, "pageBreakBefore"),
            widow_control: flag(xml, ppr, "widowControl"),
            contextual: flag(xml, ppr, "contextualSpacing"),
            bidi: flag(xml, ppr, "bidi"),
            num_id: num_val("numId"),
            num_level: num_val("ilvl").map(|l| l.clamp(0, 8) as usize),
            outline: xml
                .val(ppr, "outlineLvl")
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|l| *l < 9),
            tabs,
            top: side("top"),
            bottom: side("bottom"),
            left_border: side("left").or_else(|| side("start")),
            right_border: side("right").or_else(|| side("end")),
            between: side("between"),
            fill: shading(xml, ppr, theme),
        }
    }

    /// These properties with the gaps filled from `under`.
    pub fn over(mut self, under: &Self) -> Self {
        layer!(
            self,
            under,
            style,
            justify,
            left,
            right,
            first,
            before,
            after,
            before_auto,
            after_auto,
            line,
            keep_next,
            keep_lines,
            page_break_before,
            widow_control,
            contextual,
            bidi,
            num_id,
            num_level,
            outline,
            top,
            bottom,
            left_border,
            right_border,
            between,
            fill
        );
        for tab in &under.tabs {
            if !self
                .tabs
                .iter()
                .any(|t| (t.position - tab.position).abs() < 0.5)
            {
                self.tabs.push(*tab);
            }
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VertAlign {
    Baseline,
    Super,
    Sub,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunProps {
    pub style: Option<String>,
    pub font: Option<String>,
    pub font_east_asia: Option<String>,
    pub font_complex: Option<String>,
    pub size: Option<f32>,
    pub size_complex: Option<f32>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub caps: Option<bool>,
    pub small_caps: Option<bool>,
    pub strike: Option<bool>,
    pub hidden: Option<bool>,
    pub underline: Option<bool>,
    /// `Some(None)` is the automatic color.
    pub color: Option<Option<Color>>,
    pub highlight: Option<Option<Color>>,
    pub fill: Option<Option<Color>>,
    pub vert_align: Option<VertAlign>,
    pub position: Option<f32>,
    pub spacing: Option<f32>,
    pub kern: Option<bool>,
    pub rtl: Option<bool>,
}

pub const HIGHLIGHTS: &[(&str, Color)] = &[
    ("yellow", Color::rgb(255, 255, 0)),
    ("green", Color::rgb(0, 255, 0)),
    ("cyan", Color::rgb(0, 255, 255)),
    ("magenta", Color::rgb(255, 0, 255)),
    ("blue", Color::rgb(0, 0, 255)),
    ("red", Color::rgb(255, 0, 0)),
    ("darkBlue", Color::rgb(0, 0, 128)),
    ("darkCyan", Color::rgb(0, 128, 128)),
    ("darkGreen", Color::rgb(0, 128, 0)),
    ("darkMagenta", Color::rgb(128, 0, 128)),
    ("darkRed", Color::rgb(128, 0, 0)),
    ("darkYellow", Color::rgb(128, 128, 0)),
    ("darkGray", Color::rgb(128, 128, 128)),
    ("lightGray", Color::rgb(192, 192, 192)),
    ("black", Color::BLACK),
    ("white", Color::WHITE),
];

impl RunProps {
    pub fn read(xml: &Xml, rpr: NodeId, theme: &Theme) -> Self {
        let fonts = xml.child(rpr, "rFonts");
        let font = |themed: &[&str], named: &[&str]| {
            let fonts = fonts?;
            themed
                .iter()
                .find_map(|n| theme.font(&xml.attr(fonts, n)?))
                .or_else(|| {
                    let name = named.iter().find_map(|n| xml.attr(fonts, n))?;
                    (!name.trim().is_empty()).then(|| name.into_owned())
                })
        };
        let half_points = |tag: &str| {
            let raw = xml.val(rpr, tag)?;
            let size = match raw.parse::<f32>() {
                Ok(half) => half / 2.0,
                Err(_) => twips(&raw)?,
            };
            size.is_finite().then(|| size.clamp(1.0, 1638.0))
        };
        let highlight = xml.val(rpr, "highlight").map(|name| {
            HIGHLIGHTS
                .iter()
                .find(|h| h.0.eq_ignore_ascii_case(&name))
                .map(|h| h.1)
        });
        Self {
            style: xml.val(rpr, "rStyle").map(|v| v.into_owned()),
            font: font(&["asciiTheme", "hAnsiTheme"], &["ascii", "hAnsi"]),
            font_east_asia: font(&["eastAsiaTheme"], &["eastAsia"]),
            font_complex: font(&["cstheme"], &["cs"]),
            size: half_points("sz"),
            size_complex: half_points("szCs"),
            bold: flag(xml, rpr, "b"),
            italic: flag(xml, rpr, "i"),
            caps: flag(xml, rpr, "caps"),
            small_caps: flag(xml, rpr, "smallCaps"),
            strike: flag(xml, rpr, "strike").or_else(|| flag(xml, rpr, "dstrike")),
            hidden: flag(xml, rpr, "vanish"),
            underline: xml
                .child(rpr, "u")
                .map(|u| xml.attr(u, "val").is_some_and(|v| v != "none")),
            color: xml
                .child(rpr, "color")
                .map(|c| theme.color(xml, c, "val", "themeColor")),
            highlight,
            fill: shading(xml, rpr, theme),
            vert_align: xml.val(rpr, "vertAlign").map(|v| match &*v {
                "superscript" => VertAlign::Super,
                "subscript" => VertAlign::Sub,
                _ => VertAlign::Baseline,
            }),
            position: xml
                .val(rpr, "position")
                .and_then(|v| number(&v))
                .and_then(|v| finite(v / 2.0)),
            spacing: xml.val(rpr, "spacing").and_then(|v| twips(&v)),
            kern: xml
                .val(rpr, "kern")
                .map(|v| v.parse::<f32>().is_ok_and(|v| v > 0.0)),
            rtl: flag(xml, rpr, "rtl"),
        }
    }

    /// These properties with the gaps filled from `under`.
    pub fn over(mut self, under: &Self) -> Self {
        layer!(
            self,
            under,
            style,
            font,
            font_east_asia,
            font_complex,
            size,
            size_complex,
            bold,
            italic,
            caps,
            small_caps,
            strike,
            hidden,
            underline,
            color,
            highlight,
            fill,
            vert_align,
            position,
            spacing,
            kern,
            rtl
        );
        self
    }

    /// Like [`Self::over`] for a character style on top of a paragraph style. There, bold on bold
    /// turns bold off.
    pub fn over_style(mut self, under: &Self) -> Self {
        let toggle = |top: &mut Option<bool>, under: Option<bool>| {
            if let (Some(a), Some(b)) = (*top, under) {
                *top = Some(a != b);
            }
        };
        toggle(&mut self.bold, under.bold);
        toggle(&mut self.italic, under.italic);
        toggle(&mut self.caps, under.caps);
        toggle(&mut self.small_caps, under.small_caps);
        toggle(&mut self.strike, under.strike);
        self.over(under)
    }
}
