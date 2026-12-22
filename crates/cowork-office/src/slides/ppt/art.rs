//! WordArt as text that keeps its bend.

use super::props::{Look, id};
use crate::sheets::xml::escape;

/// The content of the text body. `size` is the width and height of the shape in points, and
/// `surface` the fill, line, and shadow of its letters.
pub fn body(look: &Look<'_, '_>, kind: u16, text: &str, size: (f64, f64), surface: &str) -> String {
    let lines: Vec<&str> = text.split(['\r', '\n', '\u{b}']).collect();
    // The letters fill the shape, whatever size the file mentions.
    let longest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1);
    let height = size.1 / 1.2 / lines.len() as f64;
    let width = size.0 / 0.55 / longest.max(1) as f64;
    let size = height.min(width).clamp(4.0, 400.0).round();
    let flag = |bit: u32| u8::from(look.flag(id::ART_FLAGS, bit) == Some(true));
    let font = look
        .own()
        .text(id::ART_FONT)
        .map(|name| format!(r#"<a:latin typeface="{}"/>"#, escape(&name)))
        .unwrap_or_default();
    // Lines come before fills inside letters.
    let (outline, rest) = match surface.find("<a:ln") {
        Some(at) => {
            let end = surface[at..]
                .find("</a:ln>")
                .map_or(surface.len(), |e| at + e + "</a:ln>".len());
            (
                surface[at..end].to_owned(),
                format!("{}{}", &surface[..at], &surface[end..]),
            )
        }
        None => (String::new(), surface.to_owned()),
    };
    let align = match look.get(id::ART_ALIGN).unwrap_or(1) {
        2 => "l",
        3 => "r",
        _ => "ctr",
    };
    let paragraphs: String = lines
        .iter()
        .map(|text| {
            format!(
                r#"<a:p><a:pPr algn="{align}"/><a:r><a:rPr sz="{:.0}" b="{}" i="{}">{outline}{rest}{font}</a:rPr><a:t>{}</a:t></a:r></a:p>"#,
                size * 100.0,
                flag(5),
                flag(4),
                escape(text)
            )
        })
        .collect();
    format!(
        r#"<a:bodyPr wrap="none" lIns="0" tIns="0" rIns="0" bIns="0" anchor="ctr" fromWordArt="1"><a:prstTxWarp prst="{}"><a:avLst/></a:prstTxWarp></a:bodyPr><a:lstStyle/>{paragraphs}"#,
        text_warp(kind)
    )
}

fn text_warp(kind: u16) -> &'static str {
    const NAMES: [&str; 40] = [
        "textPlain",
        "textStop",
        "textTriangle",
        "textTriangleInverted",
        "textChevron",
        "textChevronInverted",
        "textRingInside",
        "textRingOutside",
        "textArchUp",
        "textArchDown",
        "textCircle",
        "textButton",
        "textArchUpPour",
        "textArchDownPour",
        "textCirclePour",
        "textButtonPour",
        "textCurveUp",
        "textCurveDown",
        "textCascadeUp",
        "textCascadeDown",
        "textWave1",
        "textWave2",
        "textDoubleWave1",
        "textWave4",
        "textInflate",
        "textDeflate",
        "textInflateBottom",
        "textDeflateBottom",
        "textInflateTop",
        "textDeflateTop",
        "textDeflateInflate",
        "textDeflateInflateDeflate",
        "textFadeRight",
        "textFadeLeft",
        "textFadeUp",
        "textFadeDown",
        "textSlantUp",
        "textSlantDown",
        "textCanUp",
        "textCanDown",
    ];
    usize::from(kind)
        .checked_sub(136)
        .and_then(|i| NAMES.get(i))
        .unwrap_or(&NAMES[0])
}
