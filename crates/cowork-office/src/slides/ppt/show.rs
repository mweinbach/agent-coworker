//! How the slide show runs: transitions, custom shows, and the settings of the whole show.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::Book;
use super::motion::timing;
use super::parts::Parts;
use super::props::Color;
use super::record::Record;
use super::shape::Drawing;
use super::sheet::Sheet;
use crate::slides::edit::XMLNS;
use crate::slides::xml::escape;

const SLIDE_INFO: u16 = 1017;
const DOCUMENT_INFO: u16 = 1025;
const SHOWS: u16 = 0x410;
const SHOW_SLIDES: u16 = 0x412;
const MAX_SHOWS: usize = 1_000;
const MAX_SHOW_SLIDES: usize = 100_000;

pub struct CustomShow {
    pub name: String,
    slides: Vec<u32>,
}

pub fn custom_shows(document: Record<'_>) -> Vec<CustomShow> {
    let mut left = MAX_SHOW_SLIDES;
    document
        .child(SHOWS)
        .into_iter()
        .flat_map(|list| list.children())
        .take(MAX_SHOWS)
        .map(|show| {
            let ids = show.child(SHOW_SLIDES).map_or(&[][..], |r| r.data);
            let slides: Vec<u32> = ids
                .as_chunks::<4>()
                .0
                .iter()
                .take(left)
                .map(|id| u32::from_le_bytes(*id))
                .collect();
            left -= slides.len();
            CustomShow {
                name: show.string(0).unwrap_or_default(),
                slides,
            }
        })
        .collect()
}

/// The list of custom shows. `rels` has the link to each slide by its old number.
pub fn custom_shows_xml(shows: &[CustomShow], rels: &HashMap<u32, String>) -> String {
    if shows.is_empty() {
        return String::new();
    }
    let mut out = String::from("<p:custShowLst>");
    for (i, show) in shows.iter().enumerate() {
        let _ = write!(
            out,
            r#"<p:custShow name="{}" id="{i}"><p:sldLst>"#,
            escape(&show.name)
        );
        for rel in show.slides.iter().filter_map(|id| rels.get(id)) {
            let _ = write!(out, r#"<p:sld r:id="{rel}"/>"#);
        }
        out.push_str("</p:sldLst></p:custShow>");
    }
    out.push_str("</p:custShowLst>");
    out
}

#[derive(Default)]
pub struct SlideSettings {
    pub is_hidden: bool,
    /// The transition and animations.
    pub xml: String,
}

pub fn settings<'a>(
    book: &Book<'a>,
    sheet: &Sheet<'_, 'a>,
    drawing: &Drawing<'a>,
    slide: Record<'a>,
) -> SlideSettings {
    let mut out = SlideSettings::default();
    if let Some(info) = slide.child(SLIDE_INFO) {
        out.is_hidden = info.u16(10).is_some_and(|flags| flags & 4 != 0);
        out.xml = transition(book, sheet.part, info).unwrap_or_default();
    }
    out.xml.push_str(&timing(sheet, drawing, slide));
    out
}

fn transition(book: &Book<'_>, part: &str, info: Record<'_>) -> Option<String> {
    let flags = info.u16(10)?;
    let has = |bit: u32| flags >> bit & 1 != 0;
    let turn = usize::from(info.u8(8)?);
    let line = |first: &'static str, second: &'static str| if turn == 0 { first } else { second };
    let side = ["l", "u", "r", "d", "lu", "ru", "ld", "rd"][turn.min(7)];
    let effect = match info.u8(9)? {
        0 if turn == 1 => r#"<p:cut thruBlk="1"/>"#.to_owned(),
        1 => "<p:random/>".into(),
        2 => format!(r#"<p:blinds dir="{}"/>"#, line("vert", "horz")),
        3 => format!(r#"<p:checker dir="{}"/>"#, line("horz", "vert")),
        4 => format!(r#"<p:cover dir="{side}"/>"#),
        5 => "<p:dissolve/>".into(),
        6 => r#"<p:fade thruBlk="1"/>"#.into(),
        7 => format!(r#"<p:pull dir="{side}"/>"#),
        8 => format!(r#"<p:randomBar dir="{}"/>"#, line("horz", "vert")),
        9 => format!(
            r#"<p:strips dir="{}"/>"#,
            if turn < 4 { "lu" } else { side }
        ),
        10 => format!(r#"<p:wipe dir="{}"/>"#, if turn < 4 { side } else { "l" }),
        11 => format!(r#"<p:zoom dir="{}"/>"#, line("out", "in")),
        13 => format!(
            r#"<p:split orient="{}" dir="{}"/>"#,
            if turn < 2 { "horz" } else { "vert" },
            if turn.is_multiple_of(2) { "out" } else { "in" }
        ),
        17 => "<p:diamond/>".into(),
        18 => "<p:plus/>".into(),
        19 => "<p:wedge/>".into(),
        20 => format!(r#"<p:push dir="{}"/>"#, if turn < 4 { side } else { "l" }),
        21 => format!(r#"<p:comb dir="{}"/>"#, line("horz", "vert")),
        22 => "<p:newsflash/>".into(),
        23 => "<p:fade/>".into(),
        26 => format!(r#"<p:wheel spokes="{}"/>"#, turn.clamp(1, 8)),
        27 => "<p:circle/>".into(),
        _ => String::new(),
    };
    let sound = if has(4) {
        book.sound(part, info.u32(4)?).map(|(rel, name)| {
            format!(
                r#"<p:sndAc><p:stSnd{}><p:snd r:embed="{rel}" name="{}"/></p:stSnd></p:sndAc>"#,
                if has(6) { r#" loop="1""# } else { "" },
                escape(&name)
            )
        })
    } else if has(8) {
        Some("<p:sndAc><p:endSnd/></p:sndAc>".into())
    } else {
        None
    }
    .unwrap_or_default();
    let mut attrs = String::new();
    if !has(0) {
        attrs.push_str(r#" advClick="0""#);
    }
    if has(10) {
        let _ = write!(attrs, r#" advTm="{}""#, info.u32(0)?.min(86_399_000));
    }
    if effect.is_empty() && sound.is_empty() && attrs.is_empty() {
        return None;
    }
    let speed = ["slow", "med", "fast"][usize::from(info.u8(12).unwrap_or(2)).min(2)];
    Some(format!(
        r#"<p:transition spd="{speed}"{attrs}>{effect}{sound}</p:transition>"#
    ))
}

/// The settings of the whole show, such as whether it starts over at the end.
pub fn write_settings(
    document: Record<'_>,
    shows: &[CustomShow],
    parts: &mut Parts,
    main: &str,
) -> Result<(), String> {
    const PART: &str = "ppt/presProps.xml";
    let Some(info) = document.child(DOCUMENT_INFO) else {
        return Ok(());
    };
    let flags = info.u16(76).unwrap_or(1);
    let has = |bit: u32| flags >> bit & 1 != 0;
    let mut attrs = String::new();
    if has(7) {
        attrs.push_str(r#" loop="1""#);
    }
    if !has(6) {
        attrs.push_str(r#" showNarration="1""#);
    }
    if has(1) {
        attrs.push_str(r#" showAnimation="0""#);
    }
    if !has(0) {
        attrs.push_str(r#" useTimings="0""#);
    }
    let kind = if has(5) {
        let restart = info.u32(4).unwrap_or(300_000);
        format!(r#"<p:kiosk restart="{restart}"/>"#)
    } else if has(4) {
        format!(r#"<p:browse showScrollbar="{}"/>"#, u8::from(!has(8)))
    } else {
        "<p:present/>".into()
    };
    let named = info.data.get(12..76).map(super::record::utf16);
    let named = shows.iter().position(|s| Some(&s.name) == named.as_ref());
    let slides = match (info.u16(8), info.u16(10), named) {
        (Some(from), Some(to), _) if has(2) && from > 0 && from <= to => {
            format!(r#"<p:sldRg st="{from}" end="{to}"/>"#)
        }
        (_, _, Some(show)) if has(3) => format!(r#"<p:custShow id="{show}"/>"#),
        _ => "<p:sldAll/>".into(),
    };
    let pen = info
        .u32(0)
        .and_then(Color::of_text)
        .map(|color| format!("<p:penClr>{}</p:penClr>", color.to_xml()))
        .unwrap_or_default();
    let source = format!(
        "<p:presentationPr {XMLNS}><p:showPr{attrs}>{kind}{slides}{pen}</p:showPr></p:presentationPr>"
    );
    parts.add(
        PART,
        "application/vnd.openxmlformats-officedocument.presentationml.presProps+xml",
        source.into_bytes(),
    )?;
    parts.relate(main, "presProps", PART);
    Ok(())
}
