//! Formatting of text, paragraphs, borders, and shading, and its XML.
//!
//! Every property is optional. Children are written in the order the schema asks for.

use std::fmt::Write as _;
use std::sync::Arc;

use super::super::xml::escape;

/// The longest length Word takes, 22 inches.
const MAX_TWIPS: i32 = 31_680;

pub(super) fn length(twips: i32) -> i32 {
    twips.clamp(-MAX_TWIPS, MAX_TWIPS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Paint {
    #[default]
    Auto,
    Rgb([u8; 3]),
}

impl std::fmt::Display for Paint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auto => f.write_str("auto"),
            Self::Rgb([r, g, b]) => write!(f, "{r:02X}{g:02X}{b:02X}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Border {
    /// A border style of the format, such as `single`. `nil` for an explicit "no border".
    pub style: &'static str,
    /// Eighths of a point.
    pub size: u8,
    /// Points between the border and the text.
    pub space: u8,
    pub color: Paint,
    pub shadow: bool,
}

impl Border {
    pub const NONE: Self = Self {
        style: "nil",
        size: 0,
        space: 0,
        color: Paint::Auto,
        shadow: false,
    };

    pub(super) fn write(&self, tag: &str, out: &mut String) {
        if self.style == "nil" {
            let _ = write!(out, r#"<w:{tag} w:val="nil"/>"#);
            return;
        }
        let _ = write!(
            out,
            r#"<w:{tag} w:val="{}" w:sz="{}" w:space="{}" w:color="{}""#,
            self.style,
            self.size.clamp(2, 96),
            self.space.min(31),
            self.color
        );
        if self.shadow {
            out.push_str(r#" w:shadow="1""#);
        }
        out.push_str("/>");
    }
}

/// Borders of a paragraph, cell, table, or page. The inside ones are for tables; a paragraph uses
/// `inside_h` for the line between it and the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Edges {
    pub top: Option<Border>,
    pub left: Option<Border>,
    pub bottom: Option<Border>,
    pub right: Option<Border>,
    pub inside_h: Option<Border>,
    pub inside_v: Option<Border>,
}

impl Edges {
    pub(super) fn write(&self, tag: &str, inside: [&str; 2], out: &mut String) {
        if *self == Self::default() {
            return;
        }
        let _ = write!(out, "<w:{tag}>");
        for (border, tag) in [
            (self.top, "top"),
            (self.left, "left"),
            (self.bottom, "bottom"),
            (self.right, "right"),
            (self.inside_h, inside[0]),
            (self.inside_v, inside[1]),
        ] {
            if let Some(border) = border
                && !tag.is_empty()
            {
                border.write(tag, out);
            }
        }
        let _ = write!(out, "</w:{tag}>");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shade {
    pub pattern: &'static str,
    pub front: Paint,
    pub back: Paint,
}

impl Shade {
    pub fn solid(color: Paint) -> Self {
        Self {
            pattern: "clear",
            front: Paint::Auto,
            back: color,
        }
    }

    pub(super) fn write(&self, out: &mut String) {
        let _ = write!(
            out,
            r#"<w:shd w:val="{}" w:color="{}" w:fill="{}"/>"#,
            self.pattern, self.front, self.back
        );
    }
}

/// The shading pattern for a number that .doc and .rtf files use.
pub fn shade_name(index: u16) -> &'static str {
    const NAMES: [&str; 26] = [
        "clear",
        "solid",
        "pct5",
        "pct10",
        "pct20",
        "pct25",
        "pct30",
        "pct40",
        "pct50",
        "pct60",
        "pct70",
        "pct75",
        "pct80",
        "pct90",
        "horzStripe",
        "vertStripe",
        "reverseDiagStripe",
        "diagStripe",
        "horzCross",
        "diagCross",
        "thinHorzStripe",
        "thinVertStripe",
        "thinReverseDiagStripe",
        "thinDiagStripe",
        "thinHorzCross",
        "thinDiagCross",
    ];
    // From 2.5 to 97.5 percent, by the nearest name there is.
    const FINE: [&str; 27] = [
        "pct5", "pct10", "pct12", "pct15", "pct15", "pct20", "pct25", "pct30", "pct35", "pct37",
        "pct40", "pct45", "pct45", "pct50", "pct55", "pct55", "pct62", "pct65", "pct65", "pct70",
        "pct75", "pct80", "pct85", "pct87", "pct90", "pct95", "pct95",
    ];
    match usize::from(index) {
        index @ 0..26 => NAMES[index],
        index @ 35..62 => FINE[index - 35],
        _ => "clear",
    }
}

/// The name of one of the 16 colors that older files number.
pub fn highlight_name(index: u8) -> &'static str {
    match index {
        1 => "black",
        2 => "blue",
        3 => "cyan",
        4 => "green",
        5 => "magenta",
        6 => "red",
        7 => "yellow",
        8 => "white",
        9 => "darkBlue",
        10 => "darkCyan",
        11 => "darkGreen",
        12 => "darkMagenta",
        13 => "darkRed",
        14 => "darkYellow",
        15 => "darkGray",
        16 => "lightGray",
        _ => "none",
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fonts {
    pub latin: Option<Arc<str>>,
    /// Characters beyond ASCII that are neither East Asian nor complex.
    pub other: Option<Arc<str>>,
    pub east_asia: Option<Arc<str>>,
    pub complex: Option<Arc<str>>,
}

impl Fonts {
    /// One font for everything.
    pub fn all(name: &Arc<str>) -> Self {
        Self {
            latin: Some(name.clone()),
            other: Some(name.clone()),
            east_asia: Some(name.clone()),
            complex: Some(name.clone()),
        }
    }
}

/// Formatting of text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Chars {
    /// The id of a character style.
    pub style: Option<Arc<str>>,
    pub fonts: Fonts,
    pub bold: Option<bool>,
    pub bold_complex: Option<bool>,
    pub italic: Option<bool>,
    pub italic_complex: Option<bool>,
    pub caps: Option<bool>,
    pub small_caps: Option<bool>,
    pub strike: Option<bool>,
    pub double_strike: Option<bool>,
    pub outline: Option<bool>,
    pub shadow: Option<bool>,
    pub emboss: Option<bool>,
    pub imprint: Option<bool>,
    pub hidden: Option<bool>,
    pub color: Option<Paint>,
    /// Extra space after each character.
    pub spacing: Option<i32>,
    /// Width in percent.
    pub scale: Option<u16>,
    /// The size, in half points, from which pairs of letters are kerned.
    pub kern: Option<u16>,
    /// Half points above the line.
    pub raised: Option<i32>,
    /// Half points.
    pub size: Option<u16>,
    pub size_complex: Option<u16>,
    pub highlight: Option<&'static str>,
    pub underline: Option<&'static str>,
    pub underline_color: Option<Paint>,
    pub border: Option<Border>,
    pub shade: Option<Shade>,
    /// `superscript`, `subscript`, or `baseline`.
    pub vertical: Option<&'static str>,
    pub rtl: Option<bool>,
    pub language: Option<Arc<str>>,
}

fn flag(tag: &str, value: Option<bool>, out: &mut String) {
    match value {
        Some(true) => {
            let _ = write!(out, "<w:{tag}/>");
        }
        Some(false) => {
            let _ = write!(out, r#"<w:{tag} w:val="0"/>"#);
        }
        None => {}
    }
}

fn value(tag: &str, value: Option<impl std::fmt::Display>, out: &mut String) {
    if let Some(value) = value {
        let _ = write!(out, r#"<w:{tag} w:val="{value}"/>"#);
    }
}

impl Chars {
    /// The children of `w:rPr`.
    pub fn xml(&self) -> String {
        let mut out = String::new();
        value("rStyle", self.style.as_deref().map(escape), &mut out);
        let fonts = &self.fonts;
        if *fonts != Fonts::default() {
            out.push_str("<w:rFonts");
            for (name, font) in [
                ("ascii", &fonts.latin),
                ("hAnsi", &fonts.other),
                ("eastAsia", &fonts.east_asia),
                ("cs", &fonts.complex),
            ] {
                if let Some(font) = font {
                    let _ = write!(out, r#" w:{name}="{}""#, escape(font));
                }
            }
            out.push_str("/>");
        }
        flag("b", self.bold, &mut out);
        flag("bCs", self.bold_complex, &mut out);
        flag("i", self.italic, &mut out);
        flag("iCs", self.italic_complex, &mut out);
        flag("caps", self.caps, &mut out);
        flag("smallCaps", self.small_caps, &mut out);
        flag("strike", self.strike, &mut out);
        flag("dstrike", self.double_strike, &mut out);
        flag("outline", self.outline, &mut out);
        flag("shadow", self.shadow, &mut out);
        flag("emboss", self.emboss, &mut out);
        flag("imprint", self.imprint, &mut out);
        flag("vanish", self.hidden, &mut out);
        value("color", self.color, &mut out);
        value("spacing", self.spacing.map(length), &mut out);
        value("w", self.scale.map(|s| s.clamp(1, 600)), &mut out);
        value("kern", self.kern.map(|k| k.min(3276)), &mut out);
        value(
            "position",
            self.raised.map(|p| p.clamp(-3168, 3168)),
            &mut out,
        );
        value("sz", self.size.map(|s| s.clamp(2, 3276)), &mut out);
        value(
            "szCs",
            self.size_complex.map(|s| s.clamp(2, 3276)),
            &mut out,
        );
        value("highlight", self.highlight, &mut out);
        if self.underline.is_some() || self.underline_color.is_some() {
            out.push_str("<w:u");
            if let Some(kind) = self.underline {
                let _ = write!(out, r#" w:val="{kind}""#);
            }
            if let Some(color) = self.underline_color {
                let _ = write!(out, r#" w:color="{color}""#);
            }
            out.push_str("/>");
        }
        if let Some(border) = &self.border {
            border.write("bdr", &mut out);
        }
        if let Some(shade) = &self.shade {
            shade.write(&mut out);
        }
        value("vertAlign", self.vertical, &mut out);
        flag("rtl", self.rtl, &mut out);
        value("lang", self.language.as_deref().map(escape), &mut out);
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tab {
    pub position: i32,
    /// `clear` removes a tab that a style sets.
    pub align: &'static str,
    pub leader: &'static str,
}

/// A paragraph that is placed on the page apart from the text around it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frame {
    pub width: Option<i32>,
    /// Twips, and whether the frame can't grow.
    pub height: Option<(i32, bool)>,
    /// An offset, or an alignment such as `center`.
    pub x: Option<Result<i32, &'static str>>,
    pub y: Option<Result<i32, &'static str>>,
    pub horizontal: Option<&'static str>,
    pub vertical: Option<&'static str>,
    pub wrap: Option<&'static str>,
    pub space_h: Option<i32>,
    pub space_v: Option<i32>,
    /// Lines that a dropped capital takes up, and whether it stands in the margin.
    pub drop_cap: Option<(u8, bool)>,
}

impl Frame {
    fn write(&self, out: &mut String) {
        out.push_str("<w:framePr");
        if let Some((lines, margin)) = self.drop_cap {
            let kind = if margin { "margin" } else { "drop" };
            let _ = write!(
                out,
                r#" w:dropCap="{kind}" w:lines="{}""#,
                lines.clamp(1, 10)
            );
        }
        if let Some(width) = self.width {
            let _ = write!(out, r#" w:w="{}""#, length(width));
        }
        if let Some((height, exact)) = self.height {
            let rule = if exact { "exact" } else { "atLeast" };
            let _ = write!(out, r#" w:h="{}" w:hRule="{rule}""#, length(height));
        }
        for (name, value) in [("hSpace", self.space_h), ("vSpace", self.space_v)] {
            if let Some(value) = value {
                let _ = write!(out, r#" w:{name}="{}""#, length(value));
            }
        }
        for (name, value) in [
            ("wrap", self.wrap),
            ("hAnchor", self.horizontal),
            ("vAnchor", self.vertical),
        ] {
            if let Some(value) = value {
                let _ = write!(out, r#" w:{name}="{value}""#);
            }
        }
        for (name, place) in [("x", self.x), ("y", self.y)] {
            match place {
                Some(Ok(at)) => {
                    let _ = write!(out, r#" w:{name}="{}""#, length(at));
                }
                Some(Err(align)) => {
                    let _ = write!(out, r#" w:{name}Align="{align}""#);
                }
                None => {}
            }
        }
        out.push_str("/>");
    }
}

/// Formatting of a paragraph.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Para {
    /// The id of a paragraph style.
    pub style: Option<Arc<str>>,
    pub keep_next: Option<bool>,
    pub keep_lines: Option<bool>,
    pub page_break_before: Option<bool>,
    pub frame: Option<Frame>,
    pub widow_control: Option<bool>,
    /// The list and level it is numbered by. List 0 takes away the number a style gives.
    pub list: Option<(u32, u8)>,
    pub no_line_numbers: Option<bool>,
    pub borders: Edges,
    pub shade: Option<Shade>,
    pub tabs: Vec<Tab>,
    pub no_hyphens: Option<bool>,
    pub rtl: Option<bool>,
    pub before: Option<i32>,
    pub after: Option<i32>,
    pub before_auto: Option<bool>,
    pub after_auto: Option<bool>,
    /// The number and rule of `w:spacing`: `auto` in 240ths of a line, `exact`, or `atLeast`.
    pub line: Option<(i32, &'static str)>,
    pub left: Option<i32>,
    pub right: Option<i32>,
    /// Negative for a hanging indent.
    pub first: Option<i32>,
    pub contextual: Option<bool>,
    pub mirror: Option<bool>,
    pub align: Option<&'static str>,
    /// 0 for the level of Heading 1, 9 for body text.
    pub outline: Option<u8>,
}

impl Para {
    /// The children of `w:pPr` that come before `w:rPr`.
    pub fn xml(&self) -> String {
        let mut out = String::new();
        value("pStyle", self.style.as_deref().map(escape), &mut out);
        flag("keepNext", self.keep_next, &mut out);
        flag("keepLines", self.keep_lines, &mut out);
        flag("pageBreakBefore", self.page_break_before, &mut out);
        if let Some(frame) = &self.frame {
            frame.write(&mut out);
        }
        flag("widowControl", self.widow_control, &mut out);
        if let Some((list, level)) = self.list {
            let _ = write!(
                out,
                r#"<w:numPr><w:ilvl w:val="{}"/><w:numId w:val="{list}"/></w:numPr>"#,
                level.min(8)
            );
        }
        flag("suppressLineNumbers", self.no_line_numbers, &mut out);
        self.borders.write("pBdr", ["between", ""], &mut out);
        if let Some(shade) = &self.shade {
            shade.write(&mut out);
        }
        if !self.tabs.is_empty() {
            let mut tabs = self.tabs.clone();
            tabs.sort_by_key(|t| t.position);
            tabs.dedup_by_key(|t| t.position);
            out.push_str("<w:tabs>");
            for tab in tabs.iter().take(128) {
                let _ = write!(out, r#"<w:tab w:val="{}""#, tab.align);
                if tab.leader != "none" {
                    let _ = write!(out, r#" w:leader="{}""#, tab.leader);
                }
                let _ = write!(out, r#" w:pos="{}"/>"#, length(tab.position));
            }
            out.push_str("</w:tabs>");
        }
        flag("suppressAutoHyphens", self.no_hyphens, &mut out);
        flag("bidi", self.rtl, &mut out);
        let mut spacing = String::new();
        for (name, space) in [("before", self.before), ("after", self.after)] {
            if let Some(space) = space {
                let _ = write!(spacing, r#" w:{name}="{}""#, length(space.max(0)));
            }
        }
        for (name, auto) in [
            ("beforeAutospacing", self.before_auto),
            ("afterAutospacing", self.after_auto),
        ] {
            if let Some(auto) = auto {
                let _ = write!(spacing, r#" w:{name}="{}""#, u8::from(auto));
            }
        }
        if let Some((line, rule)) = self.line {
            let _ = write!(
                spacing,
                r#" w:line="{}" w:lineRule="{rule}""#,
                length(line.max(1))
            );
        }
        if !spacing.is_empty() {
            let _ = write!(out, "<w:spacing{spacing}/>");
        }
        let mut indent = String::new();
        for (name, by) in [("left", self.left), ("right", self.right)] {
            if let Some(by) = by {
                let _ = write!(indent, r#" w:{name}="{}""#, length(by));
            }
        }
        if let Some(first) = self.first {
            let name = if first < 0 { "hanging" } else { "firstLine" };
            let _ = write!(indent, r#" w:{name}="{}""#, length(first).abs());
        }
        if !indent.is_empty() {
            let _ = write!(out, "<w:ind{indent}/>");
        }
        flag("contextualSpacing", self.contextual, &mut out);
        flag("mirrorIndents", self.mirror, &mut out);
        value("jc", self.align, &mut out);
        value("outlineLvl", self.outline.map(|o| o.min(9)), &mut out);
        out
    }
}
