//! Paragraph and character settings: how the file stores them, and how they look in a .pptx.

use std::fmt::Write as _;

use super::props::Color;
use super::record::{Record, i16_at, u16_at, u32_at};
use crate::slides::xml::escape;

/// Settings that may each be missing, so that one layer can go on top of another.
macro_rules! layered {
    ($(#[$doc:meta])* $name:ident { $($field:ident: $type:ty),* $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Default, PartialEq)]
        pub struct $name { $(pub $field: Option<$type>),* }

        impl $name {
            /// Puts `other` on top.
            pub fn apply(&mut self, other: &Self) {
                $(if other.$field.is_some() { self.$field.clone_from(&other.$field); })*
            }

            /// The settings that differ from `base`.
            pub fn beyond(&self, base: &Self) -> Self {
                Self { $($field: self.$field.clone().filter(|v| base.$field.as_ref() != Some(v))),* }
            }
        }
    };
}

layered! {
    /// Lengths are in 576ths of an inch.
    Para {
        has_bullet: bool,
        bullet_has_font: bool,
        bullet_has_color: bool,
        bullet_has_size: bool,
        bullet: u16,
        bullet_font: u16,
        bullet_size: i16,
        bullet_color: Color,
        align: u16,
        line: i16,
        before: i16,
        after: i16,
        left: i16,
        indent: i16,
        tab: i16,
        tabs: Vec<(i16, u16)>,
        font_align: u16,
        rtl: bool,
        number: (u16, u16),
        picture: u16,
    }
}

layered! {
    Char {
        bold: bool,
        italic: bool,
        underline: bool,
        shadow: bool,
        font: u16,
        east_asian: u16,
        symbol: u16,
        size: u16,
        color: Color,
        position: i16,
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Level {
    pub para: Para,
    pub char: Char,
}

impl Level {
    /// What text looks like when the file does not say.
    fn standard() -> Self {
        Self {
            para: Para {
                has_bullet: Some(false),
                align: Some(0),
                line: Some(100),
                before: Some(0),
                after: Some(0),
                left: Some(0),
                indent: Some(0),
                tab: Some(576),
                ..Para::default()
            },
            char: Char {
                bold: Some(false),
                italic: Some(false),
                underline: Some(false),
                font: Some(0),
                size: Some(18),
                color: Some(Color::Scheme(1)),
                ..Char::default()
            },
        }
    }

    pub fn apply(&mut self, other: &Self) {
        self.para.apply(&other.para);
        self.char.apply(&other.char);
    }
}

/// Settings for each outline level.
pub const LEVELS: usize = 5;
pub type Levels = [Level; LEVELS];

pub fn standard_levels() -> Levels {
    std::array::from_fn(|_| Level::standard())
}

/// Reads values one after the other.
pub struct Reader<'a> {
    pub data: &'a [u8],
    pub at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    pub fn u16(&mut self) -> Option<u16> {
        let value = u16_at(self.data, self.at)?;
        self.at += 2;
        Some(value)
    }

    fn i16(&mut self) -> Option<i16> {
        let value = i16_at(self.data, self.at)?;
        self.at += 2;
        Some(value)
    }

    pub fn u32(&mut self) -> Option<u32> {
        let value = u32_at(self.data, self.at)?;
        self.at += 4;
        Some(value)
    }

    fn tabs(&mut self) -> Option<Vec<(i16, u16)>> {
        let count = self.u16()?;
        let mut out = Vec::new();
        for _ in 0..count {
            out.push((self.i16()?, self.u16()?));
        }
        Some(out)
    }

    pub fn para(&mut self) -> Option<Para> {
        let mask = self.u32()?;
        let has = |bit: u32| mask >> bit & 1 != 0;
        let mut out = Para::default();
        if mask & 0xf != 0 {
            let flags = self.u16()?;
            let flag = |bit: u32| has(bit).then_some(flags >> bit & 1 != 0);
            out.has_bullet = flag(0);
            out.bullet_has_font = flag(1);
            out.bullet_has_color = flag(2);
            out.bullet_has_size = flag(3);
        }
        if has(7) {
            out.bullet = Some(self.u16()?);
        }
        if has(4) {
            out.bullet_font = Some(self.u16()?);
        }
        if has(6) {
            out.bullet_size = Some(self.i16()?);
        }
        if has(5) {
            out.bullet_color = Color::of_text(self.u32()?);
        }
        if has(11) {
            out.align = Some(self.u16()?);
        }
        for (bit, slot) in [
            (12, &mut out.line),
            (13, &mut out.before),
            (14, &mut out.after),
            (8, &mut out.left),
            (10, &mut out.indent),
            (15, &mut out.tab),
        ] {
            if has(bit) {
                *slot = Some(self.i16()?);
            }
        }
        if has(20) {
            out.tabs = Some(self.tabs()?);
        }
        if has(16) {
            out.font_align = Some(self.u16()?);
        }
        if mask >> 17 & 7 != 0 {
            self.u16()?;
        }
        if has(21) {
            out.rtl = Some(self.u16()? == 1);
        }
        Some(out)
    }

    /// Character settings, and the place of the paragraph's numbering in a later record.
    pub fn char(&mut self) -> Option<(Char, usize)> {
        let mask = self.u32()?;
        let has = |bit: u32| mask >> bit & 1 != 0;
        let mut out = Char::default();
        let mut extra = 0;
        if mask & 0xffff != 0 {
            let flags = self.u16()?;
            let flag = |bit: u32| has(bit).then_some(flags >> bit & 1 != 0);
            out.bold = flag(0);
            out.italic = flag(1);
            out.underline = flag(2);
            out.shadow = flag(4);
            extra = usize::from(flags >> 10 & 0xf);
        }
        if has(16) {
            out.font = Some(self.u16()?);
        }
        if has(21) {
            out.east_asian = Some(self.u16()?);
        }
        if has(22) {
            self.u16()?;
        }
        if has(23) {
            out.symbol = Some(self.u16()?);
        }
        if has(17) {
            out.size = Some(self.u16()?.clamp(1, 4_000));
        }
        if has(18) {
            out.color = Color::of_text(self.u32()?);
        }
        if has(19) {
            out.position = Some(self.i16()?);
        }
        Some((out, extra))
    }

    /// Numbering and picture bullets, which PowerPoint 2000 added.
    pub fn newer_para(&mut self) -> Option<Para> {
        let mask = self.u32()?;
        let has = |bit: u32| mask >> bit & 1 != 0;
        let mut out = Para::default();
        if has(23) {
            out.picture = self.u16().filter(|p| *p != 0xffff);
        }
        let numbered = if has(25) { self.u16()? != 0 } else { false };
        if has(24) {
            let (kind, start) = (self.u16()?, self.u16()?);
            if numbered {
                out.number = Some((kind, start.max(1)));
            }
        } else if numbered {
            out.number = Some((3, 1));
        }
        Some(out)
    }

    pub fn skip_newer_char(&mut self) -> Option<()> {
        if self.u32()? >> 20 & 1 != 0 {
            self.u32()?;
        }
        Some(())
    }
}

/// Reads a master's settings for one kind of text on top of `levels`.
pub fn read_master_style(atom: Record<'_>, levels: &mut Levels, starts_from_kind: bool) {
    let mut reader = Reader::new(atom.data);
    let mut read = || {
        let count = reader.u16()?;
        for i in 0..usize::from(count).min(LEVELS) {
            // Newer kinds of text name the level.
            let at = if atom.instance >= 5 {
                usize::from(reader.u16()?).min(LEVELS - 1)
            } else {
                i
            };
            if at > 0 && !starts_from_kind {
                levels[at] = levels[at - 1].clone();
            }
            levels[at].para.apply(&reader.para()?);
            levels[at].char.apply(&reader.char()?.0);
        }
        Some(())
    };
    // What was read before a damaged place still counts.
    let _ = read();
}

/// The same for numbering and picture bullets.
pub fn read_newer_master_style(atom: Record<'_>, levels: &mut Levels) {
    let mut reader = Reader::new(atom.data);
    let mut read = || {
        let count = reader.u16()?;
        for i in 0..usize::from(count).min(LEVELS) {
            let at = if atom.instance >= 5 {
                usize::from(reader.u16()?).min(LEVELS - 1)
            } else {
                i
            };
            levels[at].para.apply(&reader.newer_para()?);
            reader.skip_newer_char()?;
        }
        Some(())
    };
    let _ = read();
}

/// Margins and tabs of a text box, per level.
#[derive(Debug, Clone, Default)]
pub struct Ruler(pub [Para; LEVELS]);

pub fn read_ruler(atom: Record<'_>) -> Ruler {
    let mut ruler = Ruler::default();
    let mut reader = Reader::new(atom.data);
    let mut read = || {
        let mask = reader.u32()?;
        let has = |bit: usize| mask >> bit & 1 != 0;
        if has(1) {
            reader.u16()?;
        }
        if has(0) {
            let tab = reader.i16()?;
            ruler.0.iter_mut().for_each(|p| p.tab = Some(tab));
        }
        if has(2) {
            let tabs = reader.tabs()?;
            ruler.0.iter_mut().for_each(|p| p.tabs = Some(tabs.clone()));
        }
        for (i, para) in ruler.0.iter_mut().enumerate() {
            if has(3 + i) {
                para.left = Some(reader.i16()?);
            }
            if has(8 + i) {
                para.indent = Some(reader.i16()?);
            }
        }
        Some(())
    };
    let _ = read();
    ruler
}

/// The fonts of the file, and which of them the theme uses.
#[derive(Debug, Clone, Default)]
pub struct Fonts {
    pub names: Vec<String>,
}

impl Fonts {
    pub fn name(&self, index: u16) -> Option<&str> {
        self.names
            .get(usize::from(index))
            .map(String::as_str)
            .filter(|n| !n.is_empty())
    }
}

/// How fonts are written: by name, or as the theme's font when it is that one.
#[derive(Clone, Copy, Default)]
pub struct ThemeFont {
    pub index: Option<u16>,
    /// `mj` or `mn`.
    pub role: &'static str,
}

const NUMBERS: [&str; 41] = [
    "alphaLcPeriod",
    "alphaUcPeriod",
    "arabicParenR",
    "arabicPeriod",
    "romanLcParenBoth",
    "romanLcParenR",
    "romanLcPeriod",
    "romanUcPeriod",
    "alphaLcParenBoth",
    "alphaLcParenR",
    "alphaUcParenBoth",
    "alphaUcParenR",
    "arabicParenBoth",
    "arabicPlain",
    "romanUcParenBoth",
    "romanUcParenR",
    "ea1ChsPlain",
    "ea1ChsPeriod",
    "circleNumDbPlain",
    "circleNumWdWhitePlain",
    "circleNumWdBlackPlain",
    "ea1ChtPlain",
    "ea1ChtPeriod",
    "arabic1Minus",
    "arabic2Minus",
    "hebrew2Minus",
    "ea1JpnKorPlain",
    "ea1JpnKorPeriod",
    "arabicDbPlain",
    "arabicDbPeriod",
    "thaiAlphaPeriod",
    "thaiAlphaParenR",
    "thaiAlphaParenBoth",
    "thaiNumPeriod",
    "thaiNumParenR",
    "thaiNumParenBoth",
    "hindiAlphaPeriod",
    "hindiNumPeriod",
    "ea1JpnChsDbPeriod",
    "hindiNumParenR",
    "hindiAlpha1Period",
];

fn emu(units: i16) -> i64 {
    super::emu(i32::from(units))
}

fn spacing(name: &str, value: i16, out: &mut String) {
    let _ = if value >= 0 {
        // More than this is not allowed in a .pptx.
        let percent = u32::from(value.unsigned_abs()).min(13_200) * 1_000;
        write!(out, r#"<a:{name}><a:spcPct val="{percent}"/></a:{name}>"#)
    } else {
        let hundredths = (u32::from(value.unsigned_abs()) * 100 / 8).min(158_400);
        write!(
            out,
            r#"<a:{name}><a:spcPts val="{hundredths}"/></a:{name}>"#
        )
    };
}

/// An `a:pPr` or `a:lvlNpPr` element. `set` holds what to write and `all` every setting in force.
/// `inside` goes at the end, for a level's character settings.
pub fn para_xml(
    tag: &str,
    level: Option<usize>,
    set: &Para,
    all: &Para,
    fonts: &Fonts,
    pictures: &dyn Fn(u16) -> Option<String>,
    inside: &str,
) -> String {
    let mut attrs = String::new();
    let left = all.left.unwrap_or(0);
    if set.left.is_some() || set.indent.is_some() {
        let hang = i32::from(all.indent.unwrap_or(0)) - i32::from(left);
        let _ = write!(
            attrs,
            r#" marL="{}" indent="{}""#,
            emu(left).clamp(0, 51_206_400),
            super::emu(hang).clamp(-51_206_400, 51_206_400)
        );
    }
    if let Some(level) = level.filter(|l| *l > 0) {
        let _ = write!(attrs, r#" lvl="{level}""#);
    }
    if let Some(align) = set.align {
        let name = match align {
            1 => "ctr",
            2 => "r",
            3 => "just",
            4 => "dist",
            5 => "thaiDist",
            6 => "justLow",
            _ => "l",
        };
        let _ = write!(attrs, r#" algn="{name}""#);
    }
    if let Some(tab) = set.tab.filter(|t| *t > 0) {
        let _ = write!(attrs, r#" defTabSz="{}""#, emu(tab));
    }
    if let Some(rtl) = set.rtl {
        let _ = write!(attrs, r#" rtl="{}""#, u8::from(rtl));
    }
    if let Some(align) = set.font_align {
        let name = ["base", "t", "ctr", "b"][usize::from(align).min(3)];
        let _ = write!(attrs, r#" fontAlgn="{name}""#);
    }

    let mut body = String::new();
    if let Some(line) = set.line {
        spacing("lnSpc", line, &mut body);
    }
    if let Some(before) = set.before {
        spacing("spcBef", before, &mut body);
    }
    if let Some(after) = set.after {
        spacing("spcAft", after, &mut body);
    }
    bullet_xml(set, all, fonts, pictures, &mut body);
    if let Some(tabs) = &set.tabs {
        body.push_str("<a:tabLst>");
        for (at, kind) in tabs.iter().take(32) {
            let name = ["l", "ctr", "r", "dec"][usize::from(*kind).min(3)];
            let _ = write!(body, r#"<a:tab pos="{}" algn="{name}"/>"#, emu(*at));
        }
        body.push_str("</a:tabLst>");
    }
    body.push_str(inside);
    if attrs.is_empty() && body.is_empty() {
        return String::new();
    }
    format!("<a:{tag}{attrs}>{body}</a:{tag}>")
}

fn bullet_xml(
    set: &Para,
    all: &Para,
    fonts: &Fonts,
    pictures: &dyn Fn(u16) -> Option<String>,
    out: &mut String,
) {
    let on = all.has_bullet == Some(true);
    // Levels without bullets do not mention the look that theirs would have.
    let is_new = set.has_bullet.is_some();
    if on {
        if set.bullet_has_color.is_some()
            || set.bullet_color.is_some()
            || (is_new && all.bullet_has_color.is_some())
        {
            match all
                .bullet_color
                .filter(|_| all.bullet_has_color == Some(true))
            {
                Some(color) => {
                    let _ = write!(out, "<a:buClr>{}</a:buClr>", color.to_xml());
                }
                None => out.push_str("<a:buClrTx/>"),
            }
        }
        if set.bullet_has_size.is_some()
            || set.bullet_size.is_some()
            || (is_new && all.bullet_has_size.is_some())
        {
            let _ = match all
                .bullet_size
                .filter(|_| all.bullet_has_size == Some(true))
            {
                Some(size @ 25..=400) => {
                    write!(out, r#"<a:buSzPct val="{}"/>"#, i32::from(size) * 1_000)
                }
                Some(size @ -4_000..0) => {
                    write!(out, r#"<a:buSzPts val="{}"/>"#, -i32::from(size) * 100)
                }
                _ => write!(out, "<a:buSzTx/>"),
            };
        }
        if set.bullet_has_font.is_some()
            || set.bullet_font.is_some()
            || (is_new && all.bullet_has_font.is_some())
        {
            let font = all
                .bullet_font
                .filter(|_| all.bullet_has_font == Some(true))
                .and_then(|f| fonts.name(f));
            match font {
                Some(name) => {
                    let _ = write!(out, r#"<a:buFont typeface="{}"/>"#, escape(name));
                }
                None => out.push_str("<a:buFontTx/>"),
            }
        }
    }
    let changed =
        is_new || (on && (set.bullet.is_some() || set.number.is_some() || set.picture.is_some()));
    if !changed {
        return;
    }
    if !on {
        out.push_str("<a:buNone/>");
        return;
    }
    if let Some((kind, start)) = all.number {
        let name = NUMBERS.get(usize::from(kind)).unwrap_or(&"arabicPeriod");
        let _ = write!(out, r#"<a:buAutoNum type="{name}""#);
        if start > 1 {
            let _ = write!(out, r#" startAt="{}""#, start.min(32_767));
        }
        out.push_str("/>");
        return;
    }
    if let Some(rel) = all.picture.and_then(pictures) {
        let _ = write!(out, r#"<a:buBlip><a:blip r:embed="{rel}"/></a:buBlip>"#);
        return;
    }
    // Symbol fonts keep their characters in a private range.
    let code = match all.bullet.unwrap_or(0x2022) {
        code @ 0xf000..=0xf0ff => code & 0xff,
        code => code,
    };
    let bullet = char::from_u32(u32::from(code))
        .filter(|c| !c.is_control())
        .unwrap_or('•');
    let _ = write!(
        out,
        r#"<a:buChar char="{}"/>"#,
        escape(bullet.encode_utf8(&mut [0; 4]))
    );
}

/// An `a:rPr`, `a:endParaRPr`, or `a:defRPr` element. `link` goes at the end.
pub fn char_xml(tag: &str, set: &Char, fonts: &Fonts, theme: ThemeFont, link: &str) -> String {
    let mut attrs = String::new();
    if let Some(size) = set.size {
        let _ = write!(attrs, r#" sz="{}""#, u32::from(size) * 100);
    }
    for (name, value) in [("b", set.bold), ("i", set.italic)] {
        if let Some(on) = value {
            let _ = write!(attrs, r#" {name}="{}""#, u8::from(on));
        }
    }
    if let Some(on) = set.underline {
        let _ = write!(attrs, r#" u="{}""#, if on { "sng" } else { "none" });
    }
    if let Some(position) = set.position {
        let _ = write!(attrs, r#" baseline="{}""#, i32::from(position) * 1_000);
    }
    let mut body = String::new();
    if let Some(color) = set.color {
        let _ = write!(body, "<a:solidFill>{}</a:solidFill>", color.to_xml());
    }
    match set.shadow {
        Some(true) => body.push_str(r#"<a:effectLst><a:outerShdw blurRad="38100" dist="38100" dir="2700000" algn="tl"><a:srgbClr val="000000"><a:alpha val="43137"/></a:srgbClr></a:outerShdw></a:effectLst>"#),
        Some(false) => body.push_str("<a:effectLst/>"),
        None => {}
    }
    if let Some(font) = set.font {
        if theme.index == Some(font) {
            let role = theme.role;
            let _ = write!(
                body,
                r#"<a:latin typeface="+{role}-lt"/><a:ea typeface="+{role}-ea"/><a:cs typeface="+{role}-cs"/>"#
            );
        } else if let Some(name) = fonts.name(font) {
            let name = escape(name);
            let _ = write!(body, r#"<a:latin typeface="{name}"/>"#);
            if let Some(east) = set.east_asian.and_then(|f| fonts.name(f)) {
                let _ = write!(body, r#"<a:ea typeface="{}"/>"#, escape(east));
            }
            let _ = write!(body, r#"<a:cs typeface="{name}"/>"#);
        }
    } else if let Some(east) = set.east_asian.and_then(|f| fonts.name(f)) {
        let _ = write!(body, r#"<a:ea typeface="{}"/>"#, escape(east));
    }
    if let Some(symbol) = set.symbol.and_then(|f| fonts.name(f)) {
        let _ = write!(body, r#"<a:sym typeface="{}"/>"#, escape(symbol));
    }
    body.push_str(link);
    if attrs.is_empty() && body.is_empty() {
        return String::new();
    }
    format!("<a:{tag}{attrs}>{body}</a:{tag}>")
}

/// The level elements of a list style: what `levels` sets beyond `base`, or all of it.
pub fn levels_xml(
    levels: &Levels,
    base: Option<&Levels>,
    fonts: &Fonts,
    theme: ThemeFont,
    pictures: &dyn Fn(u16) -> Option<String>,
) -> String {
    let nothing = Levels::default();
    let base = base.unwrap_or(&nothing);
    let mut out = String::new();
    // The old format has five levels and the new one nine.
    for n in 0..9 {
        let at = n.min(LEVELS - 1);
        let (level, under) = (&levels[at], &base[at]);
        let run = char_xml("defRPr", &level.char.beyond(&under.char), fonts, theme, "");
        let set = level.para.beyond(&under.para);
        let tag = format!("lvl{}pPr", n + 1);
        out.push_str(&para_xml(
            &tag,
            None,
            &set,
            &level.para,
            fonts,
            pictures,
            &run,
        ));
    }
    out
}
