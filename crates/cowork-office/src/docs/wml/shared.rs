//! Pieces of the older formats that .doc and .rtf files have in common.

use std::collections::HashSet;
use std::sync::Arc;

/// Fields that only make sense together with things that don't come along. Their result does.
pub fn is_plain_field(name: &str) -> bool {
    const PLAIN: [&str; 5] = ["FORMCHECKBOX", "FORMDROPDOWN", "EMBED", "SHAPE", "CONTROL"];
    PLAIN.iter().any(|p| name.eq_ignore_ascii_case(p))
}

/// A date and time in the form `2020-01-31T12:00:00Z`. Files don't say the time zone.
pub fn date(value: u32) -> Option<String> {
    let bits = |from: u32, count: u32| (value >> from) & ((1 << count) - 1);
    let (minute, hour, day, month) = (bits(0, 6), bits(6, 5), bits(11, 5), bits(16, 4));
    let valid = minute < 60 && hour < 24 && day > 0 && (1..=12).contains(&month);
    valid.then(|| {
        let year = 1900 + bits(20, 9);
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:00Z")
    })
}

/// A style id made from its name, as Word does.
pub fn style_id(name: &str, used: &mut HashSet<String>) -> Arc<str> {
    let mut id = String::new();
    for word in name.split(|c: char| !c.is_alphanumeric()) {
        let mut chars = word.chars();
        id.extend(chars.next().into_iter().flat_map(char::to_uppercase));
        id.push_str(chars.as_str());
    }
    if id.is_empty() {
        id.push_str("Style");
    }
    let stem = id.clone();
    let mut number = 1;
    while !used.insert(id.clone()) {
        number += 1;
        id = format!("{stem}{number}");
    }
    id.into()
}

/// How a shape is aligned across the page, by its number.
pub fn across(code: Option<u32>) -> Option<&'static str> {
    match code? {
        1 => Some("left"),
        2 => Some("center"),
        3 => Some("right"),
        4 => Some("inside"),
        5 => Some("outside"),
        _ => None,
    }
}

/// How a shape is aligned down the page, by its number.
pub fn down(code: Option<u32>) -> Option<&'static str> {
    match code? {
        1 => Some("top"),
        2 => Some("center"),
        3 => Some("bottom"),
        4 => Some("inside"),
        5 => Some("outside"),
        _ => None,
    }
}

/// The name of a shape in the newer format.
pub fn preset(kind: u16) -> &'static str {
    match kind {
        2 => "roundRect",
        3 => "ellipse",
        4 => "diamond",
        5 => "triangle",
        6 => "rtTriangle",
        7 => "parallelogram",
        8 => "trapezoid",
        9 => "hexagon",
        10 => "octagon",
        11 => "plus",
        12 => "star5",
        13 => "rightArrow",
        15 => "homePlate",
        16 => "cube",
        19 => "arc",
        20 => "line",
        22 => "can",
        23 => "donut",
        32 => "straightConnector1",
        33 => "bentConnector2",
        34 => "bentConnector3",
        38 => "curvedConnector3",
        55 => "chevron",
        56 => "pentagon",
        61 => "wedgeRectCallout",
        62 => "wedgeRoundRectCallout",
        63 => "wedgeEllipseCallout",
        65 => "foldedCorner",
        66 => "leftArrow",
        67 => "downArrow",
        68 => "upArrow",
        69 => "leftRightArrow",
        70 => "upDownArrow",
        73 => "lightningBolt",
        74 => "heart",
        84 => "bevel",
        85 => "leftBracket",
        86 => "rightBracket",
        87 => "leftBrace",
        88 => "rightBrace",
        96 => "smileyFace",
        97 => "verticalScroll",
        98 => "horizontalScroll",
        106 => "cloudCallout",
        109 => "flowChartProcess",
        110 => "flowChartDecision",
        111 => "flowChartInputOutput",
        112 => "flowChartPredefinedProcess",
        113 => "flowChartInternalStorage",
        114 => "flowChartDocument",
        115 => "flowChartMultidocument",
        116 => "flowChartTerminator",
        117 => "flowChartPreparation",
        118 => "flowChartManualInput",
        119 => "flowChartManualOperation",
        120 => "flowChartConnector",
        177 => "flowChartOffpageConnector",
        183 => "sun",
        184 => "moon",
        _ => "rect",
    }
}

/// Puts the head on a Windows metafile that says how large it is. Without it nothing would.
pub fn placeable(bytes: &[u8], area: [i32; 4], units_per_inch: i64) -> Vec<u8> {
    let short = |v: i32| v.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
    let mut out = vec![0xd7, 0xcd, 0xc6, 0x9a, 0, 0];
    for side in area {
        out.extend(short(side).to_le_bytes());
    }
    out.extend((units_per_inch.clamp(1, 65_535) as u16).to_le_bytes());
    out.extend([0; 4]);
    let sum = out.as_chunks::<2>().0.iter();
    let sum = sum.fold(0, |sum, c| sum ^ u16::from_le_bytes(*c));
    out.extend(sum.to_le_bytes());
    out.extend(bytes);
    out
}

/// A bitmap as a file. These are stored without their first 14 bytes.
pub fn bitmap_file(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.starts_with(b"BM") {
        return Some(bytes.to_vec());
    }
    let u16_at = |at: usize| Some(u16::from_le_bytes(*bytes.get(at..)?.first_chunk()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?));
    let head = u32_at(0)? as usize;
    let (depth, packing, colors) = if head == 12 {
        (u16_at(10)?, 0, 0)
    } else {
        (u16_at(14)?, u32_at(16)?, u32_at(32)?)
    };
    let colors = match depth {
        1..=8 if colors == 0 || colors > 256 => 1 << depth,
        _ => colors.min(256) as usize,
    };
    let entry = if head == 12 { 3 } else { 4 };
    let masks = if packing == 3 && head == 40 { 12 } else { 0 };
    let start = 14 + head.min(bytes.len()) + colors * entry + masks;
    let mut out = b"BM".to_vec();
    out.extend((bytes.len() as u32).wrapping_add(14).to_le_bytes());
    out.extend([0; 4]);
    out.extend((start as u32).to_le_bytes());
    out.extend(bytes);
    Some(out)
}
