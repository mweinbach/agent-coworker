//! The lines around cells of a copied table.

use super::css::{Size, color, size};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Solid,
    Dashed,
    Dotted,
    Double,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub kind: LineKind,
    /// Points.
    pub width: f32,
    pub color: [u8; 3],
}

/// The top, right, bottom, and left line.
pub type Lines = [Option<Line>; 4];

/// The sides that a CSS property is about.
pub(super) fn sides(property: &str) -> Option<&'static [usize]> {
    Some(match property {
        "border" => &[0, 1, 2, 3],
        "border-top" => &[0],
        "border-right" => &[1],
        "border-bottom" => &[2],
        "border-left" => &[3],
        _ => return None,
    })
}

/// Reads `1px solid rgb(0, 0, 0)` in any order. None for no line.
pub(super) fn line(value: &str) -> Option<Line> {
    let mut kind = None;
    let mut width = None;
    let mut ink = None;
    // Spaces inside of parentheses do not end a word.
    let mut depth = 0;
    let words = value.split(move |c: char| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        depth <= 0 && c.is_ascii_whitespace()
    });
    for word in words.filter(|w| !w.is_empty()) {
        match word {
            "solid" => kind = Some(LineKind::Solid),
            "dashed" => kind = Some(LineKind::Dashed),
            "dotted" | "hairline" => kind = Some(LineKind::Dotted),
            "double" => kind = Some(LineKind::Double),
            "thin" => width = Some(0.75),
            "medium" => width = Some(1.5),
            "thick" => width = Some(2.25),
            _ => match (size(word), color(word)) {
                (Some(Size::Points(points)), _) => width = Some(points),
                (_, Some(found)) => ink = found,
                _ => {}
            },
        }
    }
    Some(Line {
        kind: kind?,
        width: width.unwrap_or(1.5),
        color: ink.unwrap_or_default(),
    })
    .filter(|line| line.width > 0.0)
}
