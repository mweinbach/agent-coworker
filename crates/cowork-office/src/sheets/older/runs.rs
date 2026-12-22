//! The font of texts in shapes and charts.

use std::fmt::Write as _;

use super::looks::{Font, Tone};
use crate::sheets::xml::escape;

/// The font of some text in a shape.
pub fn run_look(tag: &str, font: &Font, palette: &[[u8; 3]]) -> String {
    let mut out = format!(
        r#"<{tag} lang="en-US" sz="{:.0}""#,
        (font.size * 100.0).clamp(100.0, 400_000.0)
    );
    let _ = write!(
        out,
        r#" b="{}" i="{}""#,
        u8::from(font.bold),
        u8::from(font.italic)
    );
    match font.underline {
        1 | 0x21 => out.push_str(r#" u="sng""#),
        2 | 0x22 => out.push_str(r#" u="dbl""#),
        _ => {}
    }
    if font.strike {
        out.push_str(r#" strike="sngStrike""#);
    }
    match font.script {
        1 => out.push_str(r#" baseline="30000""#),
        2 => out.push_str(r#" baseline="-25000""#),
        _ => {}
    }
    out.push('>');
    let color = match font.color.map(|c| c.tone) {
        Some(Tone::Indexed(index)) => palette.get(index as usize).copied(),
        Some(Tone::Rgb(color)) => Some(color),
        _ => None,
    };
    if let Some([r, g, b]) = color {
        let _ = write!(
            out,
            r#"<a:solidFill><a:srgbClr val="{r:02X}{g:02X}{b:02X}"/></a:solidFill>"#
        );
    }
    if !font.name.is_empty() {
        let name = escape(&font.name);
        let _ = write!(
            out,
            r#"<a:latin typeface="{name}"/><a:cs typeface="{name}"/>"#
        );
    }
    let _ = write!(out, "</{tag}>");
    out
}
