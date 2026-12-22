//! Designs for new documents, and the styles this module can add to a document that lacks them.

use crate::render::Color;

use super::theme::Theme;
use super::xml::escape;

/// Fonts, colors, and sizes that a document's styles are made from.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub name: &'static str,
    pub about: &'static str,
    /// `None` uses the document's theme fonts.
    pub heading_font: Option<&'static str>,
    pub body_font: Option<&'static str>,
    pub size: f32,
    pub text: Color,
    pub heading: Color,
    pub accent: Color,
    pub muted: Color,
    /// A light tint of the accent for boxes and table bands.
    pub tint: Color,
    pub line: f32,
    pub after: f32,
    pub title_size: f32,
    pub headings: [f32; 6],
    pub bold_headings: bool,
    /// A line under the title and first-level headings.
    pub rules: bool,
    /// Table headings are white on the accent color; otherwise they are bold over a line.
    pub filled_table_header: bool,
}

const fn rgb(value: u32) -> Color {
    Color::rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

pub const LOOKS: &[Look] = &[
    Look {
        name: "modern",
        about: "Clean sans-serif with a blue accent. Good for reports, proposals, and most work.",
        heading_font: Some("Calibri"),
        body_font: Some("Calibri"),
        size: 11.0,
        text: rgb(0x26_2b33),
        heading: rgb(0x1f_3a5f),
        accent: rgb(0x2a_6496),
        muted: rgb(0x5f_6b7a),
        tint: rgb(0xee_f4f9),
        line: 1.15,
        after: 8.0,
        title_size: 28.0,
        headings: [18.0, 14.0, 12.0, 11.0, 11.0, 11.0],
        bold_headings: true,
        rules: false,
        filled_table_header: true,
    },
    Look {
        name: "classic",
        about: "Traditional serif in black and dark gray. Good for letters, contracts, and policies.",
        heading_font: Some("Times New Roman"),
        body_font: Some("Times New Roman"),
        size: 11.5,
        text: rgb(0x1a_1a1a),
        heading: rgb(0x1a_1a1a),
        accent: rgb(0x44_4444),
        muted: rgb(0x59_5959),
        tint: rgb(0xf3_f3f3),
        line: 1.15,
        after: 8.0,
        title_size: 24.0,
        headings: [16.0, 13.5, 12.0, 11.5, 11.5, 11.5],
        bold_headings: true,
        rules: true,
        filled_table_header: false,
    },
    Look {
        name: "editorial",
        about: "Serif headings over sans-serif text with a warm accent. Good for articles and briefs.",
        heading_font: Some("Georgia"),
        body_font: Some("Arial"),
        size: 10.0,
        text: rgb(0x2b_2826),
        heading: rgb(0x2b_2826),
        accent: rgb(0xa8_4a27),
        muted: rgb(0x6e_6660),
        tint: rgb(0xfa_f3ee),
        line: 1.3,
        after: 9.0,
        title_size: 28.0,
        headings: [18.0, 14.0, 11.5, 10.5, 10.0, 10.0],
        bold_headings: false,
        rules: false,
        filled_table_header: false,
    },
    Look {
        name: "minimal",
        about: "Plain sans-serif in black with thin lines. Good for memos, notes, and technical text.",
        heading_font: Some("Arial"),
        body_font: Some("Arial"),
        size: 10.0,
        text: rgb(0x22_2222),
        heading: rgb(0x11_1111),
        accent: rgb(0x11_1111),
        muted: rgb(0x66_6666),
        tint: rgb(0xf5_f5f5),
        line: 1.2,
        after: 7.0,
        title_size: 22.0,
        headings: [15.0, 12.5, 11.0, 10.0, 10.0, 10.0],
        bold_headings: true,
        rules: false,
        filled_table_header: false,
    },
];

pub fn find(name: &str) -> Result<&'static Look, String> {
    LOOKS
        .iter()
        .find(|l| l.name.eq_ignore_ascii_case(name.trim()))
        .ok_or_else(|| {
            let names: Vec<&str> = LOOKS.iter().map(|l| l.name).collect();
            format!(
                "There is no look named \"{name}\". Use one of: {}.",
                names.join(", ")
            )
        })
}

fn hex(color: Color) -> String {
    format!("{:02X}{:02X}{:02X}", color.r, color.g, color.b)
}

fn half(points: f32) -> i64 {
    (points * 2.0).round() as i64
}

fn tw(points: f32) -> i64 {
    (points * 20.0).round() as i64
}

/// Ids and names of the styles in a new document.
pub const NEW_DOCUMENT: &[&str] = &[
    "normal",
    "heading1",
    "heading2",
    "heading3",
    "heading4",
    "heading5",
    "heading6",
    "title",
    "subtitle",
    "quote",
    "listparagraph",
    "caption",
    "header",
    "footer",
    "code",
    "callout",
    "tocheading",
    "toc1",
    "toc2",
    "toc3",
    "footnotetext",
    "hyperlink",
    "footnotereference",
    "tablegrid",
    "cleantable",
];

impl Look {
    /// The look of an existing document, from its theme.
    pub fn of_theme(theme: &Theme) -> Self {
        let accent = theme.named("accent1").unwrap_or(rgb(0x2a_6496));
        let dark = |c: u8| (f32::from(c) * 0.75) as u8;
        let light = |c: u8| 255 - ((255.0 - f32::from(c)) * 0.12) as u8;
        Self {
            heading_font: None,
            body_font: None,
            accent,
            heading: Color::rgb(dark(accent.r), dark(accent.g), dark(accent.b)),
            tint: Color::rgb(light(accent.r), light(accent.g), light(accent.b)),
            ..LOOKS[0].clone()
        }
    }

    fn font(&self, heading: bool) -> String {
        let (font, theme) = if heading {
            (self.heading_font, "major")
        } else {
            (self.body_font, "minor")
        };
        match font {
            Some(f) => {
                format!(r#"<w:rFonts w:ascii="{f}" w:hAnsi="{f}" w:eastAsia="{f}" w:cs="{f}"/>"#)
            }
            None => format!(
                r#"<w:rFonts w:asciiTheme="{theme}HAnsi" w:hAnsiTheme="{theme}HAnsi" w:eastAsiaTheme="{theme}EastAsia" w:cstheme="{theme}Bidi"/>"#
            ),
        }
    }

    /// Document-wide defaults: the body font, size, and spacing.
    pub fn defaults(&self) -> String {
        format!(
            r#"<w:docDefaults><w:rPrDefault><w:rPr>{}<w:color w:val="{}"/><w:sz w:val="{}"/><w:szCs w:val="{}"/><w:lang w:val="en-US" w:eastAsia="en-US" w:bidi="ar-SA"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="{}" w:line="{}" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults>"#,
            self.font(false),
            hex(self.text),
            half(self.size),
            half(self.size),
            tw(self.after),
            (self.line * 240.0).round() as i64,
        )
    }

    /// A style by its squashed name, such as `heading1`.
    pub fn style(&self, key: &str) -> Option<String> {
        let para = |id: &str, name: &str, more: &str, ppr: &str, rpr: &str| {
            let rpr = if rpr.is_empty() {
                String::new()
            } else {
                format!("<w:rPr>{rpr}</w:rPr>")
            };
            format!(
                r#"<w:style w:type="paragraph" w:styleId="{id}"><w:name w:val="{name}"/><w:basedOn w:val="Normal"/>{more}<w:pPr>{ppr}</w:pPr>{rpr}</w:style>"#
            )
        };
        let color = |c: Color| format!(r#"<w:color w:val="{}"/>"#, hex(c));
        let size = |points: f32| {
            let half = half(points);
            format!(r#"<w:sz w:val="{half}"/><w:szCs w:val="{half}"/>"#)
        };
        let rule = |c: Color, eighths: u32, space: u32| {
            format!(
                r#"<w:pBdr><w:bottom w:val="single" w:sz="{eighths}" w:space="{space}" w:color="{}"/></w:pBdr>"#,
                hex(c)
            )
        };
        let next_normal = r#"<w:next w:val="Normal"/><w:uiPriority w:val="9"/><w:qFormat/>"#;
        if let Some(level) = key
            .strip_prefix("heading")
            .and_then(|l| l.parse::<usize>().ok())
        {
            if !(1..=6).contains(&level) {
                return None;
            }
            let before = [20.0, 16.0, 12.0, 10.0, 10.0, 10.0][level - 1];
            let after = [6.0, 4.0, 3.0, 2.0, 2.0, 2.0][level - 1];
            let border = if self.rules && level == 1 {
                rule(self.muted, 4, 2)
            } else {
                String::new()
            };
            let weight = if self.bold_headings || level > 2 {
                "<w:b/><w:bCs/>"
            } else {
                ""
            };
            let slant = if level > 4 { "<w:i/><w:iCs/>" } else { "" };
            let tone = if level == 2 && !self.rules {
                self.accent
            } else if level > 3 {
                self.muted
            } else {
                self.heading
            };
            return Some(para(
                &format!("Heading{level}"),
                &format!("heading {level}"),
                next_normal,
                &format!(
                    r#"<w:keepNext/><w:keepLines/>{border}<w:spacing w:before="{}" w:after="{}" w:line="252" w:lineRule="auto"/><w:outlineLvl w:val="{}"/>"#,
                    tw(before),
                    tw(after),
                    level - 1
                ),
                &format!(
                    "{}{weight}{slant}{}{}",
                    self.font(true),
                    color(tone),
                    size(self.headings[level - 1])
                ),
            ));
        }
        if let Some(level) = key
            .strip_prefix("toc")
            .and_then(|l| l.parse::<usize>().ok())
        {
            if !(1..=6).contains(&level) {
                return None;
            }
            let (weight, before) = if level == 1 {
                ("<w:b/><w:bCs/>", 6.0)
            } else {
                ("", 0.0)
            };
            return Some(para(
                &format!("TOC{level}"),
                &format!("toc {level}"),
                r#"<w:next w:val="Normal"/><w:uiPriority w:val="39"/><w:unhideWhenUsed/>"#,
                &format!(
                    r#"<w:spacing w:before="{}" w:after="{}"/><w:ind w:left="{}"/>"#,
                    tw(before),
                    tw(2.0),
                    tw(12.0 * (level - 1) as f32)
                ),
                weight,
            ));
        }
        let accent = hex(self.accent);
        let muted = hex(self.muted);
        Some(match key {
            "normal" => {
                r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/></w:style>"#.into()
            }
            "title" => para(
                "Title",
                "Title",
                r#"<w:next w:val="Normal"/><w:uiPriority w:val="10"/><w:qFormat/>"#,
                &format!(
                    r#"<w:keepNext/>{}<w:spacing w:before="0" w:after="{}" w:line="240" w:lineRule="auto"/><w:contextualSpacing/>"#,
                    if self.rules { rule(self.heading, 8, 6) } else { String::new() },
                    tw(6.0)
                ),
                &format!(
                    "{}{}{}{}",
                    self.font(true),
                    if self.bold_headings { "<w:b/><w:bCs/>" } else { "" },
                    color(self.heading),
                    size(self.title_size)
                ),
            ),
            "subtitle" => para(
                "Subtitle",
                "Subtitle",
                r#"<w:next w:val="Normal"/><w:uiPriority w:val="11"/><w:qFormat/>"#,
                &format!(r#"<w:spacing w:before="0" w:after="{}"/>"#, tw(18.0)),
                &format!("{}{}", color(self.muted), size(self.size + 2.5)),
            ),
            "quote" => para(
                "Quote",
                "Quote",
                r#"<w:next w:val="Normal"/><w:uiPriority w:val="29"/><w:qFormat/>"#,
                &format!(
                    r#"<w:pBdr><w:left w:val="single" w:sz="18" w:space="10" w:color="{accent}"/></w:pBdr><w:spacing w:before="{}" w:after="{}"/><w:ind w:left="360" w:right="360"/>"#,
                    tw(6.0),
                    tw(10.0)
                ),
                &format!("<w:i/><w:iCs/>{}", color(self.muted)),
            ),
            "callout" => para(
                "Callout",
                "Callout",
                r#"<w:uiPriority w:val="30"/><w:qFormat/>"#,
                &format!(
                    r#"<w:keepLines/><w:pBdr><w:top w:val="single" w:sz="4" w:space="6" w:color="{tint}"/><w:left w:val="single" w:sz="24" w:space="8" w:color="{accent}"/><w:bottom w:val="single" w:sz="4" w:space="6" w:color="{tint}"/><w:right w:val="single" w:sz="4" w:space="8" w:color="{tint}"/></w:pBdr><w:shd w:val="clear" w:color="auto" w:fill="{tint}"/><w:spacing w:before="{}" w:after="{}"/><w:ind w:left="200" w:right="200"/>"#,
                    tw(10.0),
                    tw(14.0),
                    tint = hex(self.tint),
                ),
                "",
            ),
            "code" => para(
                "Code",
                "Code",
                r#"<w:uiPriority w:val="31"/><w:qFormat/>"#,
                r#"<w:keepLines/><w:shd w:val="clear" w:color="auto" w:fill="F5F6F8"/><w:spacing w:before="120" w:after="160" w:line="252" w:lineRule="auto"/><w:ind w:left="120" w:right="120"/>"#,
                &format!(
                    r#"<w:rFonts w:ascii="Consolas" w:hAnsi="Consolas" w:eastAsia="Consolas" w:cs="Consolas"/><w:noProof/>{}"#,
                    size(self.size - 1.5)
                ),
            ),
            "listparagraph" => para(
                "ListParagraph",
                "List Paragraph",
                r#"<w:uiPriority w:val="34"/><w:qFormat/>"#,
                &format!(r#"<w:spacing w:after="{}"/><w:ind w:left="720"/>"#, tw(3.0)),
                "",
            ),
            "caption" => para(
                "Caption",
                "caption",
                r#"<w:next w:val="Normal"/><w:uiPriority w:val="35"/><w:qFormat/>"#,
                &format!(
                    r#"<w:spacing w:before="{}" w:after="{}" w:line="240" w:lineRule="auto"/>"#,
                    tw(4.0),
                    tw(12.0)
                ),
                &format!("{}{}", color(self.muted), size(self.size - 1.5)),
            ),
            "header" | "footer" => {
                let (id, name) = if key == "header" { ("Header", "header") } else { ("Footer", "footer") };
                para(
                    id,
                    name,
                    r#"<w:uiPriority w:val="99"/><w:unhideWhenUsed/>"#,
                    r#"<w:tabs><w:tab w:val="center" w:pos="4680"/><w:tab w:val="right" w:pos="9360"/></w:tabs><w:spacing w:after="0" w:line="240" w:lineRule="auto"/>"#,
                    &format!("{}{}", color(self.muted), size(self.size - 1.5)),
                )
            }
            "tocheading" => para(
                "TOCHeading",
                "TOC Heading",
                r#"<w:next w:val="Normal"/><w:uiPriority w:val="39"/><w:unhideWhenUsed/><w:qFormat/>"#,
                &format!(r#"<w:keepNext/><w:spacing w:before="{}" w:after="{}"/>"#, tw(12.0), tw(6.0)),
                &format!(
                    "{}<w:b/><w:bCs/>{}{}",
                    self.font(true),
                    color(self.heading),
                    size(self.headings[1])
                ),
            ),
            "footnotetext" => para(
                "FootnoteText",
                "footnote text",
                r#"<w:uiPriority w:val="99"/><w:unhideWhenUsed/>"#,
                r#"<w:spacing w:after="40" w:line="240" w:lineRule="auto"/>"#,
                &size(9.0),
            ),
            "annotationtext" => para(
                "CommentText",
                "annotation text",
                r#"<w:uiPriority w:val="99"/><w:unhideWhenUsed/>"#,
                r#"<w:spacing w:after="0" w:line="240" w:lineRule="auto"/>"#,
                &size(10.0),
            ),
            "hyperlink" => format!(
                r#"<w:style w:type="character" w:styleId="Hyperlink"><w:name w:val="Hyperlink"/><w:uiPriority w:val="99"/><w:unhideWhenUsed/><w:rPr><w:color w:val="{}"/><w:u w:val="single"/></w:rPr></w:style>"#,
                if self.accent == self.text || self.muted == self.accent { "1155CC".into() } else { accent }
            ),
            "footnotereference" => r#"<w:style w:type="character" w:styleId="FootnoteReference"><w:name w:val="footnote reference"/><w:uiPriority w:val="99"/><w:unhideWhenUsed/><w:rPr><w:vertAlign w:val="superscript"/></w:rPr></w:style>"#.into(),
            "annotationreference" => r#"<w:style w:type="character" w:styleId="CommentReference"><w:name w:val="annotation reference"/><w:uiPriority w:val="99"/><w:unhideWhenUsed/><w:rPr><w:sz w:val="16"/><w:szCs w:val="16"/></w:rPr></w:style>"#.into(),
            "strong" => r#"<w:style w:type="character" w:styleId="Strong"><w:name w:val="Strong"/><w:uiPriority w:val="22"/><w:qFormat/><w:rPr><w:b/><w:bCs/></w:rPr></w:style>"#.into(),
            "emphasis" => r#"<w:style w:type="character" w:styleId="Emphasis"><w:name w:val="Emphasis"/><w:uiPriority w:val="20"/><w:qFormat/><w:rPr><w:i/><w:iCs/></w:rPr></w:style>"#.into(),
            "tablegrid" => r#"<w:style w:type="table" w:styleId="TableGrid"><w:name w:val="Table Grid"/><w:uiPriority w:val="39"/><w:pPr><w:spacing w:after="0" w:line="240" w:lineRule="auto"/></w:pPr><w:tblPr><w:tblBorders><w:top w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:left w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:bottom w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:right w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:insideH w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:insideV w:val="single" w:sz="4" w:space="0" w:color="auto"/></w:tblBorders><w:tblCellMar><w:left w:w="108" w:type="dxa"/><w:right w:w="108" w:type="dxa"/></w:tblCellMar></w:tblPr></w:style>"#.into(),
            "cleantable" => {
                let line = "D5DAE1";
                let (head_text, head_cell) = if self.filled_table_header {
                    (
                        r#"<w:b/><w:bCs/><w:color w:val="FFFFFF"/>"#.to_owned(),
                        format!(
                            r#"<w:tcBorders><w:top w:val="single" w:sz="4" w:space="0" w:color="{accent}"/><w:bottom w:val="single" w:sz="4" w:space="0" w:color="{accent}"/></w:tcBorders><w:shd w:val="clear" w:color="auto" w:fill="{accent}"/><w:vAlign w:val="bottom"/>"#
                        ),
                    )
                } else {
                    (
                        format!(r#"<w:b/><w:bCs/>{}"#, color(self.heading)),
                        format!(
                            r#"<w:tcBorders><w:top w:val="nil"/><w:bottom w:val="single" w:sz="12" w:space="0" w:color="{accent}"/></w:tcBorders><w:vAlign w:val="bottom"/>"#
                        ),
                    )
                };
                format!(
                    r#"<w:style w:type="table" w:customStyle="1" w:styleId="CleanTable"><w:name w:val="Clean Table"/><w:uiPriority w:val="40"/><w:qFormat/><w:pPr><w:spacing w:before="0" w:after="0" w:line="252" w:lineRule="auto"/></w:pPr><w:tblPr><w:tblStyleRowBandSize w:val="1"/><w:tblBorders><w:bottom w:val="single" w:sz="8" w:space="0" w:color="{muted}"/><w:insideH w:val="single" w:sz="4" w:space="0" w:color="{line}"/></w:tblBorders><w:tblCellMar><w:top w:w="60" w:type="dxa"/><w:left w:w="110" w:type="dxa"/><w:bottom w:w="60" w:type="dxa"/><w:right w:w="110" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblStylePr w:type="firstRow"><w:rPr>{head_text}</w:rPr><w:tcPr>{head_cell}</w:tcPr></w:tblStylePr><w:tblStylePr w:type="lastRow"><w:rPr><w:b/><w:bCs/></w:rPr><w:tcPr><w:tcBorders><w:top w:val="single" w:sz="8" w:space="0" w:color="{muted}"/></w:tcBorders></w:tcPr></w:tblStylePr><w:tblStylePr w:type="firstCol"><w:rPr><w:b/><w:bCs/></w:rPr></w:tblStylePr><w:tblStylePr w:type="band2Horz"><w:tcPr><w:shd w:val="clear" w:color="auto" w:fill="{}"/></w:tcPr></w:tblStylePr></w:style>"#,
                    hex(self.tint)
                )
            }
            _ => return None,
        })
    }

    /// A theme part with this look's colors and fonts, so that Word's menus offer them.
    pub fn theme(&self) -> String {
        let color =
            |slot: &str, c: Color| format!(r#"<a:{slot}><a:srgbClr val="{}"/></a:{slot}>"#, hex(c));
        let colors = [
            color("dk1", rgb(0)),
            color("lt1", rgb(0xff_ffff)),
            color("dk2", self.heading),
            color("lt2", self.tint),
            color("accent1", self.accent),
            color("accent2", rgb(0xd9_7b29)),
            color("accent3", rgb(0x4b_8b6b)),
            color("accent4", rgb(0x8a_5a9e)),
            color("accent5", rgb(0x3d_9fae)),
            color("accent6", rgb(0xb8_4444)),
            color("hlink", rgb(0x11_55cc)),
            color("folHlink", rgb(0x6b_4a8a)),
        ]
        .concat();
        let font = |tag: &str, name: Option<&str>| {
            format!(
                r#"<a:{tag}><a:latin typeface="{}"/><a:ea typeface=""/><a:cs typeface=""/></a:{tag}>"#,
                escape(name.unwrap_or("Calibri"))
            )
        };
        let fill = r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#;
        let line = format!(r#"<a:ln w="6350">{fill}</a:ln>"#);
        let effect = "<a:effectStyle><a:effectLst/></a:effectStyle>";
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="{name}"><a:themeElements><a:clrScheme name="{name}">{colors}</a:clrScheme><a:fontScheme name="{name}">{}{}</a:fontScheme><a:fmtScheme name="{name}"><a:fillStyleLst>{fill}{fill}{fill}</a:fillStyleLst><a:lnStyleLst>{line}{line}{line}</a:lnStyleLst><a:effectStyleLst>{effect}{effect}{effect}</a:effectStyleLst><a:bgFillStyleLst>{fill}{fill}{fill}</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#,
            font("majorFont", self.heading_font),
            font("minorFont", self.body_font),
            name = self.name,
        )
    }
}
