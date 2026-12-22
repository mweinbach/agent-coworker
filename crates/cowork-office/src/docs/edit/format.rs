//! Writes formatting into property elements.

use crate::docs::props::HIGHLIGHTS;
use crate::docs::xml::{NodeId, Xml, escape};
use crate::render::Color;

use super::spec::{Align, BorderSpec, ParaFormat, TabSpec, TextFormat};

/// Child names of each property element in schema order.
pub const RUN: &[&str] = &[
    "ins",
    "del",
    "moveFrom",
    "moveTo",
    "rStyle",
    "rFonts",
    "b",
    "bCs",
    "i",
    "iCs",
    "caps",
    "smallCaps",
    "strike",
    "dstrike",
    "outline",
    "shadow",
    "emboss",
    "imprint",
    "noProof",
    "snapToGrid",
    "vanish",
    "webHidden",
    "color",
    "spacing",
    "w",
    "kern",
    "position",
    "sz",
    "szCs",
    "highlight",
    "u",
    "effect",
    "bdr",
    "shd",
    "fitText",
    "vertAlign",
    "rtl",
    "cs",
    "em",
    "lang",
    "eastAsianLayout",
    "specVanish",
    "oMath",
    "rPrChange",
];
pub const PARA: &[&str] = &[
    "pStyle",
    "keepNext",
    "keepLines",
    "pageBreakBefore",
    "framePr",
    "widowControl",
    "numPr",
    "suppressLineNumbers",
    "pBdr",
    "shd",
    "tabs",
    "suppressAutoHyphens",
    "kinsoku",
    "wordWrap",
    "overflowPunct",
    "topLinePunct",
    "autoSpaceDE",
    "autoSpaceDN",
    "bidi",
    "adjustRightInd",
    "snapToGrid",
    "spacing",
    "ind",
    "contextualSpacing",
    "mirrorIndents",
    "suppressOverlap",
    "jc",
    "textDirection",
    "textAlignment",
    "textboxTightWrap",
    "outlineLvl",
    "divId",
    "cnfStyle",
    "rPr",
    "sectPr",
    "pPrChange",
];
pub const TABLE: &[&str] = &[
    "tblStyle",
    "tblpPr",
    "tblOverlap",
    "bidiVisual",
    "tblStyleRowBandSize",
    "tblStyleColBandSize",
    "tblW",
    "jc",
    "tblCellSpacing",
    "tblInd",
    "tblBorders",
    "shd",
    "tblLayout",
    "tblCellMar",
    "tblLook",
    "tblCaption",
    "tblDescription",
    "tblPrChange",
];
pub const CELL: &[&str] = &[
    "cnfStyle",
    "tcW",
    "gridSpan",
    "hMerge",
    "vMerge",
    "tcBorders",
    "shd",
    "noWrap",
    "tcMar",
    "textDirection",
    "tcFitText",
    "vAlign",
    "hideMark",
    "cellIns",
    "cellDel",
    "cellMerge",
    "tcPrChange",
];
pub const SECTION: &[&str] = &[
    "headerReference",
    "footerReference",
    "footnotePr",
    "endnotePr",
    "type",
    "pgSz",
    "pgMar",
    "paperSrc",
    "pgBorders",
    "lnNumType",
    "pgNumType",
    "cols",
    "formProt",
    "vAlign",
    "noEndnote",
    "titlePg",
    "textDirection",
    "bidi",
    "rtlGutter",
    "docGrid",
    "sectPrChange",
];
pub const STYLE: &[&str] = &[
    "name",
    "aliases",
    "basedOn",
    "next",
    "link",
    "autoRedefine",
    "hidden",
    "uiPriority",
    "semiHidden",
    "unhideWhenUsed",
    "qFormat",
    "locked",
    "personal",
    "personalCompose",
    "personalReply",
    "rsid",
    "pPr",
    "rPr",
    "tblPr",
    "trPr",
    "tcPr",
    "tblStylePr",
];
/// The parts of `w:settings` this module writes, with the names around them.
pub const SETTINGS: &[&str] = &[
    "writeProtection",
    "view",
    "zoom",
    "removePersonalInformation",
    "removeDateAndTime",
    "doNotDisplayPageBoundaries",
    "displayBackgroundShape",
    "printPostScriptOverText",
    "printFractionalCharacterWidth",
    "printFormsData",
    "embedTrueTypeFonts",
    "embedSystemFonts",
    "saveSubsetFonts",
    "saveFormsData",
    "mirrorMargins",
    "alignBordersAndEdges",
    "bordersDoNotSurroundHeader",
    "bordersDoNotSurroundFooter",
    "gutterAtTop",
    "hideSpellingErrors",
    "hideGrammaticalErrors",
    "activeWritingStyle",
    "proofState",
    "formsDesign",
    "attachedTemplate",
    "linkStyles",
    "stylePaneFormatFilter",
    "stylePaneSortMethod",
    "documentType",
    "mailMerge",
    "revisionView",
    "trackRevisions",
    "doNotTrackMoves",
    "doNotTrackFormatting",
    "documentProtection",
    "autoFormatOverride",
    "styleLockTheme",
    "styleLockQFSet",
    "defaultTabStop",
    "autoHyphenation",
    "consecutiveHyphenLimit",
    "hyphenationZone",
    "doNotHyphenateCaps",
    "showEnvelope",
    "summaryLength",
    "clickAndTypeStyle",
    "defaultTableStyle",
    "evenAndOddHeaders",
    "bookFoldRevPrinting",
    "bookFoldPrinting",
    "bookFoldPrintingSheets",
    "drawingGridHorizontalSpacing",
    "drawingGridVerticalSpacing",
    "displayHorizontalDrawingGridEvery",
    "displayVerticalDrawingGridEvery",
    "doNotUseMarginsForDrawingGridOrigin",
    "drawingGridHorizontalOrigin",
    "drawingGridVerticalOrigin",
    "doNotShadeFormData",
    "noPunctuationKerning",
    "characterSpacingControl",
    "printTwoOnOne",
    "strictFirstAndLastChars",
    "noLineBreaksAfter",
    "noLineBreaksBefore",
    "savePreviewPicture",
    "doNotValidateAgainstSchema",
    "saveInvalidXml",
    "ignoreMixedContent",
    "alwaysShowPlaceholderText",
    "doNotDemarcateInvalidXml",
    "saveXmlDataOnly",
    "useXSLTWhenSaving",
    "saveThroughXslt",
    "showXMLTags",
    "alwaysMergeEmptyNamespace",
    "updateFields",
    "hdrShapeDefaults",
    "footnotePr",
    "endnotePr",
    "compat",
];

/// Sets one property from an element written with this module's prefixes.
pub fn put(xml: &mut Xml, props: NodeId, item: &str, order: &[&str]) -> Result<(), String> {
    let node = xml.fragment(item)?;
    xml.put(props, node, order);
    Ok(())
}

pub fn hex(raw: &str) -> Result<String, String> {
    let digits = raw.trim().trim_start_matches('#');
    match Color::from_hex(digits) {
        Some(_) if digits.len() == 6 => Ok(digits.to_ascii_uppercase()),
        _ => Err(format!(
            "\"{raw}\" is not a color. Use six hex digits such as 1F4E79, or none."
        )),
    }
}

pub fn is_none(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "none" | "auto" | ""
    )
}

/// Points as twentieths of a point.
pub fn tw(points: f32) -> Result<i64, String> {
    if points.is_finite() && points.abs() <= 1584.0 {
        Ok((points * 20.0).round() as i64)
    } else {
        Err(format!("{points} points is out of range (at most 1584)."))
    }
}

fn toggle(xml: &mut Xml, props: NodeId, tags: &[&str], value: Option<bool>) -> Result<(), String> {
    let Some(value) = value else {
        return Ok(());
    };
    for tag in tags {
        // An explicit "off" also turns off what a style turns on.
        let item = if value {
            format!("<w:{tag}/>")
        } else {
            format!(r#"<w:{tag} w:val="0"/>"#)
        };
        put(xml, props, &item, RUN)?;
    }
    Ok(())
}

/// Applies formatting to a `w:rPr`. Links and named styles are the caller's part.
pub fn text(xml: &mut Xml, rpr: NodeId, f: &TextFormat) -> Result<(), String> {
    if f.clear {
        for child in xml.elements(rpr).collect::<Vec<_>>() {
            if !matches!(
                xml.tag(child),
                "ins" | "del" | "moveFrom" | "moveTo" | "rPrChange" | "lang"
            ) {
                xml.detach(child);
            }
        }
    }
    toggle(xml, rpr, &["b", "bCs"], f.bold)?;
    toggle(xml, rpr, &["i", "iCs"], f.italic)?;
    toggle(xml, rpr, &["strike"], f.strike)?;
    toggle(xml, rpr, &["smallCaps"], f.small_caps)?;
    toggle(xml, rpr, &["caps"], f.all_caps)?;
    if let Some(on) = f.underline {
        let value = if on { "single" } else { "none" };
        put(xml, rpr, &format!(r#"<w:u w:val="{value}"/>"#), RUN)?;
    }
    let vertical = match (f.superscript, f.subscript) {
        (Some(true), Some(true)) => return Err("Text cannot be superscript and subscript.".into()),
        (Some(true), _) => Some("superscript"),
        (_, Some(true)) => Some("subscript"),
        (None, None) => None,
        _ => Some("baseline"),
    };
    if let Some(value) = vertical {
        put(xml, rpr, &format!(r#"<w:vertAlign w:val="{value}"/>"#), RUN)?;
    }
    if let Some(color) = &f.color {
        let value = if is_none(color) {
            "auto".into()
        } else {
            hex(color)?
        };
        put(xml, rpr, &format!(r#"<w:color w:val="{value}"/>"#), RUN)?;
    }
    if let Some(name) = &f.highlight {
        if is_none(name) {
            put(xml, rpr, r#"<w:highlight w:val="none"/>"#, RUN)?;
            // Other programs color the background of text by shading it, and so does code.
            let shade = xml.child(rpr, "shd");
            if let Some(shade) = shade.filter(|s| xml.attr(*s, "fill").as_deref() != Some("F2F2F2"))
            {
                xml.detach(shade);
            }
        } else {
            let known = HIGHLIGHTS.iter().find(|h| h.0.eq_ignore_ascii_case(name));
            let known = known.ok_or_else(|| {
                let names: Vec<&str> = HIGHLIGHTS.iter().map(|h| h.0).collect();
                format!(
                    "\"{name}\" is not a highlight color. Use one of: {}.",
                    names.join(", ")
                )
            })?;
            put(
                xml,
                rpr,
                &format!(r#"<w:highlight w:val="{}"/>"#, known.0),
                RUN,
            )?;
        }
    }
    if let Some(font) = &f.font {
        set_font(xml, rpr, font)?;
    }
    if f.code == Some(true) {
        set_font(xml, rpr, "Consolas")?;
        put(
            xml,
            rpr,
            r#"<w:shd w:val="clear" w:color="auto" w:fill="F2F2F2"/>"#,
            RUN,
        )?;
    }
    if let Some(size) = f.size {
        if !(1.0..=1638.0).contains(&size) {
            return Err(format!("{size} is not a font size. Use 1 to 1638 points."));
        }
        let half = (size * 2.0).round() as i64;
        put(xml, rpr, &format!(r#"<w:sz w:val="{half}"/>"#), RUN)?;
        put(xml, rpr, &format!(r#"<w:szCs w:val="{half}"/>"#), RUN)?;
    }
    Ok(())
}

fn set_font(xml: &mut Xml, rpr: NodeId, font: &str) -> Result<(), String> {
    let name = escape(font.trim());
    if name.is_empty() {
        return Err("A font needs a name.".into());
    }
    put(
        xml,
        rpr,
        &format!(
            r#"<w:rFonts w:ascii="{name}" w:hAnsi="{name}" w:eastAsia="{name}" w:cs="{name}"/>"#
        ),
        RUN,
    )
}

/// The attributes of a border from a spec.
fn border_attrs(spec: &BorderSpec) -> Result<String, String> {
    let style = spec.style.as_deref().unwrap_or("single");
    if is_none(style) {
        return Ok(r#"w:val="nil""#.into());
    }
    if !matches!(style, "single" | "double" | "dashed" | "dotted" | "thick") {
        return Err(format!(
            "\"{style}\" is not a border style. Use single, double, dashed, dotted, thick, or none."
        ));
    }
    let color = match &spec.color {
        Some(c) if !is_none(c) => hex(c)?,
        _ => "auto".into(),
    };
    let eighths = (spec.width.unwrap_or(0.5) * 8.0).round().clamp(2.0, 96.0) as i64;
    Ok(format!(
        r#"w:val="{style}" w:sz="{eighths}" w:space="0" w:color="{color}""#
    ))
}

/// Sets sides in a border container such as `tcBorders`, creating the container.
pub fn borders(
    xml: &mut Xml,
    props: NodeId,
    container: &str,
    spec: &BorderSpec,
    allowed: &[&str],
    order: &[&str],
) -> Result<(), String> {
    let mut attrs = border_attrs(spec)?;
    if container == "pBdr" {
        attrs = attrs.replace(r#"w:space="0""#, r#"w:space="4""#);
    }
    let node = match xml.child(props, container) {
        Some(node) => node,
        None => {
            let node = xml.fragment(&format!("<w:{container}/>"))?;
            xml.put(props, node, order);
            node
        }
    };
    let sides: Vec<&str> = if spec.sides.is_empty() {
        allowed.to_vec()
    } else {
        spec.sides
            .iter()
            .map(|side| {
                let side = match side.as_str() {
                    "inside_h" => "insideH",
                    "inside_v" => "insideV",
                    other => other,
                };
                allowed
                    .iter()
                    .find(|a| **a == side)
                    .copied()
                    .ok_or_else(|| {
                        format!(
                            "\"{side}\" is not a side here. Use: {}.",
                            allowed.join(", ")
                        )
                    })
            })
            .collect::<Result<_, _>>()?
    };
    for side in sides {
        // Newer files can name these start and end.
        match side {
            "left" => xml.remove_all(node, "start"),
            "right" => xml.remove_all(node, "end"),
            _ => {}
        }
        put(xml, node, &format!("<w:{side} {attrs}/>"), allowed)?;
    }
    Ok(())
}

pub fn shade(xml: &mut Xml, props: NodeId, fill: &str, order: &[&str]) -> Result<(), String> {
    let value = if is_none(fill) {
        "auto".into()
    } else {
        hex(fill)?
    };
    put(
        xml,
        props,
        &format!(r#"<w:shd w:val="clear" w:color="auto" w:fill="{value}"/>"#),
        order,
    )
}

/// The child with this name, created in its place when missing.
pub fn ensure(xml: &mut Xml, props: NodeId, tag: &str, order: &[&str]) -> Result<NodeId, String> {
    if let Some(node) = xml.child(props, tag) {
        return Ok(node);
    }
    let node = xml.fragment(&format!("<w:{tag}/>"))?;
    xml.put(props, node, order);
    Ok(node)
}

fn tab(spec: &TabSpec) -> Result<String, String> {
    let align = spec.align.as_deref().unwrap_or("left");
    let leader = spec.leader.as_deref().unwrap_or("none");
    if !matches!(align, "left" | "center" | "right" | "decimal") {
        return Err(format!(
            "\"{align}\" is not a tab alignment. Use left, center, right, or decimal."
        ));
    }
    if !matches!(leader, "none" | "dot" | "hyphen" | "underscore") {
        return Err(format!(
            "\"{leader}\" is not a tab leader. Use dot, hyphen, underscore, or none."
        ));
    }
    Ok(format!(
        r#"<w:tab w:val="{align}" w:leader="{leader}" w:pos="{}"/>"#,
        tw(spec.position)?
    ))
}

/// Applies formatting to a `w:pPr`. The style is the caller's part.
pub fn paragraph(xml: &mut Xml, ppr: NodeId, f: &ParaFormat) -> Result<(), String> {
    if f.clear {
        for child in xml.elements(ppr).collect::<Vec<_>>() {
            if !matches!(
                xml.tag(child),
                "pStyle" | "numPr" | "rPr" | "sectPr" | "pPrChange"
            ) {
                xml.detach(child);
            }
        }
    }
    if let Some(align) = f.align {
        put(
            xml,
            ppr,
            &format!(r#"<w:jc w:val="{}"/>"#, align.value()),
            PARA,
        )?;
    }
    for (tag, value) in [
        ("keepNext", f.keep_with_next),
        ("keepLines", f.keep_together),
        ("pageBreakBefore", f.page_break_before),
        ("bidi", f.right_to_left),
    ] {
        match value {
            Some(true) => put(xml, ppr, &format!("<w:{tag}/>"), PARA)?,
            Some(false) => put(xml, ppr, &format!(r#"<w:{tag} w:val="0"/>"#), PARA)?,
            None => {}
        }
    }
    if f.space_before.is_some() || f.space_after.is_some() || f.line_spacing.is_some() {
        let node = ensure(xml, ppr, "spacing", PARA)?;
        for (name, auto, value) in [
            ("w:before", "beforeAutospacing", f.space_before),
            ("w:after", "afterAutospacing", f.space_after),
        ] {
            if let Some(value) = value {
                xml.remove_attr(node, auto);
                xml.set_attr(node, name, &tw(value.max(0.0))?.to_string());
            }
        }
        if let Some(multiple) = f.line_spacing {
            if !(0.5..=10.0).contains(&multiple) {
                return Err(format!(
                    "{multiple} is not a line spacing. Use a multiple from 0.5 to 10."
                ));
            }
            xml.set_attr(
                node,
                "w:line",
                &((multiple * 240.0).round() as i64).to_string(),
            );
            xml.set_attr(node, "w:lineRule", "auto");
        }
    }
    if f.indent_left.is_some() || f.indent_right.is_some() || f.first_line.is_some() {
        let node = ensure(xml, ppr, "ind", PARA)?;
        if let Some(value) = f.indent_left {
            for name in ["start", "startChars", "leftChars"] {
                xml.remove_attr(node, name);
            }
            xml.set_attr(node, "w:left", &tw(value)?.to_string());
        }
        if let Some(value) = f.indent_right {
            for name in ["end", "endChars", "rightChars"] {
                xml.remove_attr(node, name);
            }
            xml.set_attr(node, "w:right", &tw(value)?.to_string());
        }
        if let Some(value) = f.first_line {
            for name in ["firstLine", "hanging", "firstLineChars", "hangingChars"] {
                xml.remove_attr(node, name);
            }
            let name = if value < 0.0 {
                "w:hanging"
            } else {
                "w:firstLine"
            };
            xml.set_attr(node, name, &tw(value.abs())?.to_string());
        }
    }
    if let Some(fill) = &f.shading {
        shade(xml, ppr, fill, PARA)?;
    }
    if let Some(spec) = &f.border {
        borders(
            xml,
            ppr,
            "pBdr",
            spec,
            &["top", "left", "bottom", "right"],
            PARA,
        )?;
    }
    if let Some(tabs) = &f.tabs {
        let items: String = tabs.iter().map(tab).collect::<Result<_, _>>()?;
        xml.remove_all(ppr, "tabs");
        if !items.is_empty() {
            put(xml, ppr, &format!("<w:tabs>{items}</w:tabs>"), PARA)?;
        }
    }
    Ok(())
}

pub fn align(xml: &mut Xml, props: NodeId, value: Align, order: &[&str]) -> Result<(), String> {
    put(
        xml,
        props,
        &format!(r#"<w:jc w:val="{}"/>"#, value.value()),
        order,
    )
}
