//! Lengths, colors, and other values as attributes say them.

use super::super::wml::{Border, Paint};

pub type Node<'a> = roxmltree::Node<'a, 'a>;

pub fn attr<'a>(node: Node<'a>, name: &str) -> Option<&'a str> {
    let found = node.attributes().find(|a| a.name() == name);
    found.map(|a| a.value())
}

pub fn elements<'a>(node: Node<'a>) -> impl Iterator<Item = Node<'a>> {
    node.children().filter(Node::is_element)
}

pub fn child<'a>(node: Node<'a>, name: &str) -> Option<Node<'a>> {
    elements(node).find(|n| n.tag_name().name() == name)
}

/// All the text in an element.
pub fn text_of(node: Node<'_>) -> String {
    let parts = node.descendants().filter(Node::is_text);
    parts.filter_map(|n| n.text()).take(1000).collect()
}

/// A count in an attribute, or 1.
pub fn count(node: Node<'_>, name: &str, most: usize) -> usize {
    let value = attr(node, name).and_then(|v| v.parse::<usize>().ok());
    value.unwrap_or(1).clamp(1, most)
}

fn points(raw: &str) -> Option<f64> {
    let raw = raw.trim();
    let split = raw.find(|c: char| c.is_ascii_alphabetic())?;
    let number: f64 = raw[..split].parse().ok()?;
    let points = match &raw[split..] {
        "pt" => 1.0,
        "in" | "inch" => 72.0,
        "cm" => 72.0 / 2.54,
        "mm" => 7.2 / 2.54,
        "pc" => 12.0,
        "px" => 0.75,
        _ => return None,
    };
    Some(number * points).filter(|p| p.abs() < 100_000.0)
}

pub fn twips(raw: &str) -> Option<i32> {
    Some((points(raw)? * 20.0).round() as i32)
}

pub fn half_points(raw: &str) -> Option<u16> {
    let size = (points(raw)? * 2.0).round();
    (2.0..=3276.0).contains(&size).then_some(size as u16)
}

/// English metric units.
pub fn emu(raw: &str) -> Option<i64> {
    Some((points(raw)? * 12_700.0).round() as i64)
}

/// `150%` as 1.5.
pub fn share(raw: &str) -> Option<f64> {
    let number: f64 = raw.trim().strip_suffix('%')?.parse().ok()?;
    Some(number / 100.0).filter(|s| s.abs() < 1000.0)
}

pub fn color(raw: &str) -> Option<[u8; 3]> {
    let c = crate::render::Color::from_hex(raw.trim().strip_prefix('#')?)?;
    Some([c.r, c.g, c.b])
}

/// A color, or none for `transparent`.
pub fn paint(raw: &str) -> Paint {
    color(raw).map_or(Paint::Auto, Paint::Rgb)
}

/// The number format for `1`, `a`, `I`, and so on.
pub fn number_format(raw: &str) -> &'static str {
    match raw {
        "1" => "decimal",
        "a" => "lowerLetter",
        "A" => "upperLetter",
        "i" => "lowerRoman",
        "I" => "upperRoman",
        _ => "none",
    }
}

/// A border such as `0.5pt solid #000000`.
pub fn border(raw: &str) -> Border {
    let mut out = Border {
        size: 4,
        ..Border::NONE
    };
    for part in raw.split_whitespace() {
        match part {
            "solid" => out.style = "single",
            "double" | "double-thin" => out.style = "double",
            "dotted" => out.style = "dotted",
            "dashed" => out.style = "dashed",
            "fine-dashed" => out.style = "dashSmallGap",
            "dash-dot" => out.style = "dotDash",
            "dash-dot-dot" => out.style = "dotDotDash",
            "groove" => out.style = "threeDEngrave",
            "ridge" => out.style = "threeDEmboss",
            "inset" => out.style = "inset",
            "outset" => out.style = "outset",
            _ => {
                if let Some(width) = points(part) {
                    out.size = (width * 8.0).round().clamp(2.0, 96.0) as u8;
                } else if let Some(color) = color(part) {
                    out.color = Paint::Rgb(color);
                }
            }
        }
    }
    if out.style == "nil" {
        Border::NONE
    } else {
        out
    }
}

/// The points between a border and the text, for a padding.
pub fn border_space(raw: &str) -> Option<u8> {
    Some(points(raw)?.round().clamp(0.0, 31.0) as u8)
}

/// A date and time in the form that comments and changes need.
pub fn date(raw: &str) -> Option<String> {
    let day = raw.get(..10)?;
    let time = raw.get(11..19).unwrap_or("00:00:00");
    let is_plain = |text: &str, mark: char| text.chars().all(|c| c.is_ascii_digit() || c == mark);
    (is_plain(day, '-') && is_plain(time, ':')).then(|| format!("{day}T{time}Z"))
}
