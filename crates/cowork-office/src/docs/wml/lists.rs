//! Lists and their numbering part.

use std::fmt::Write as _;

use super::super::xml::escape;
use super::props::{Chars, Para};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct ListLevel {
    pub start: i32,
    pub format: &'static str,
    /// The text of the number, with `%1` for the first level's number and so on.
    pub text: String,
    /// What follows the number: `tab`, `space`, or `nothing`.
    pub follow: &'static str,
    pub align: &'static str,
    /// Shows the numbers of the levels above as plain digits.
    pub legal: bool,
    /// Restart only after a level before this one. Zero for never.
    pub restart: Option<u8>,
    /// A paragraph style that belongs to the level.
    pub style: Option<Arc<str>>,
    pub para: Para,
    pub chars: Chars,
}

impl Default for ListLevel {
    fn default() -> Self {
        Self {
            start: 1,
            format: "decimal",
            text: String::new(),
            follow: "tab",
            align: "left",
            legal: false,
            restart: None,
            style: None,
            para: Para::default(),
            chars: Chars::default(),
        }
    }
}

impl ListLevel {
    fn write(&self, index: usize, out: &mut String) {
        let _ = write!(
            out,
            r#"<w:lvl w:ilvl="{index}"><w:start w:val="{}"/><w:numFmt w:val="{}"/>"#,
            self.start.clamp(0, 32_767),
            self.format
        );
        if let Some(restart) = self.restart {
            let _ = write!(out, r#"<w:lvlRestart w:val="{}"/>"#, restart.min(8));
        }
        if let Some(style) = &self.style {
            let _ = write!(out, r#"<w:pStyle w:val="{}"/>"#, escape(style));
        }
        if self.legal {
            out.push_str("<w:isLgl/>");
        }
        let _ = write!(
            out,
            r#"<w:suff w:val="{}"/><w:lvlText w:val="{}"/><w:lvlJc w:val="{}"/><w:pPr>{}</w:pPr><w:rPr>{}</w:rPr></w:lvl>"#,
            self.follow,
            escape(&self.text),
            self.align,
            self.para.xml(),
            self.chars.xml()
        );
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct List {
    pub levels: Vec<ListLevel>,
}

/// A use of a list. Paragraphs name its place in the vector, counted from 1.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListUse {
    pub list: usize,
    /// Per level: where to start again, and a different look.
    pub changes: Vec<(u8, Option<i32>, Option<ListLevel>)>,
}

/// The numbering part, if there are lists.
pub(super) fn numbering(lists: &[List], uses: &[ListUse], namespaces: &str) -> Option<String> {
    if uses.is_empty() {
        return None;
    }
    let mut out = format!("<w:numbering {namespaces}>");
    for (index, list) in lists.iter().enumerate() {
        let kind = match list.levels.len() {
            0 | 1 => "singleLevel",
            _ => "multilevel",
        };
        let _ = write!(
            out,
            r#"<w:abstractNum w:abstractNumId="{index}"><w:multiLevelType w:val="{kind}"/>"#
        );
        for (index, level) in list.levels.iter().take(9).enumerate() {
            level.write(index, &mut out);
        }
        out.push_str("</w:abstractNum>");
    }
    for (index, item) in uses.iter().enumerate() {
        let _ = write!(
            out,
            r#"<w:num w:numId="{}"><w:abstractNumId w:val="{}"/>"#,
            index + 1,
            item.list
        );
        for (level, start, look) in item.changes.iter().filter(|c| c.0 < 9) {
            let _ = write!(out, r#"<w:lvlOverride w:ilvl="{level}">"#);
            if let Some(start) = start {
                let _ = write!(
                    out,
                    r#"<w:startOverride w:val="{}"/>"#,
                    start.clamp(&0, &32_767)
                );
            }
            if let Some(look) = look {
                look.write(usize::from(*level), &mut out);
            }
            out.push_str("</w:lvlOverride>");
        }
        out.push_str("</w:num>");
    }
    out.push_str("</w:numbering>");
    Some(out)
}

/// The number format for a code that .doc and .rtf files use.
pub fn number_format(code: u8) -> &'static str {
    match code {
        0 => "decimal",
        1 => "upperRoman",
        2 => "lowerRoman",
        3 => "upperLetter",
        4 => "lowerLetter",
        5 => "ordinal",
        6 => "cardinalText",
        7 => "ordinalText",
        8 => "hex",
        9 => "chicago",
        10 => "ideographDigital",
        11 => "japaneseCounting",
        12 => "aiueo",
        13 => "iroha",
        14 => "decimalFullWidth",
        15 => "decimalHalfWidth",
        16 => "japaneseLegal",
        17 => "japaneseDigitalTenThousand",
        18 => "decimalEnclosedCircle",
        19 => "decimalFullWidth2",
        20 => "aiueoFullWidth",
        21 => "irohaFullWidth",
        22 => "decimalZero",
        23 => "bullet",
        24 => "ganada",
        25 => "chosung",
        26 => "decimalEnclosedFullstop",
        27 => "decimalEnclosedParen",
        28 => "decimalEnclosedCircleChinese",
        29 => "ideographEnclosedCircle",
        30 => "ideographTraditional",
        31 => "ideographZodiac",
        32 => "ideographZodiacTraditional",
        33 => "taiwaneseCounting",
        34 => "ideographLegalTraditional",
        35 => "taiwaneseCountingThousand",
        36 => "taiwaneseDigital",
        37 => "chineseCounting",
        38 => "chineseLegalSimplified",
        39 => "chineseCountingThousand",
        41 => "koreanDigital",
        42 => "koreanCounting",
        43 => "koreanLegal",
        44 => "koreanDigital2",
        45 => "hebrew1",
        46 => "arabicAlpha",
        47 => "hebrew2",
        48 => "arabicAbjad",
        49 => "hindiVowels",
        50 => "hindiConsonants",
        51 => "hindiNumbers",
        52 => "hindiCounting",
        53 => "thaiLetters",
        54 => "thaiNumbers",
        55 => "thaiCounting",
        56 => "vietnameseCounting",
        57 => "numberInDash",
        58 => "russianLower",
        59 => "russianUpper",
        255 => "none",
        _ => "decimal",
    }
}
