//! How much room text needs in a sheet.

use std::collections::BTreeMap;

use super::model::{Area, Font, HAlign, Workbook};
use crate::render::Color;
use crate::render::fonts::FontBook;
use crate::render::text::{TextStyle, measure};

/// The widest a column gets from its content alone, in characters.
const MAX_FIT: f64 = 60.0;
const MAX_MEASURED: usize = 200_000;

pub fn text_style(font: &Font) -> TextStyle {
    TextStyle {
        family: font.name.to_string(),
        size: font.size.clamp(1.0, 409.0),
        bold: font.bold,
        italic: font.italic,
        underline: font.underline,
        strike: font.strike,
        color: font
            .color
            .map_or(Color::BLACK, |[r, g, b]| Color::rgb(r, g, b)),
        ..TextStyle::default()
    }
}

/// The width in characters that shows all of each column's content.
pub fn fitting_widths(book: &Workbook, sheet: usize, area: Area) -> BTreeMap<u32, f64> {
    let sheet = &book.sheets[sheet];
    let fonts = FontBook::shared();
    let mut widest: BTreeMap<u32, f32> = BTreeMap::new();
    let mut count = 0;
    for (&row, data) in sheet.rows.range(area.top..=area.bottom) {
        for (col, cell) in data.cells_in(area.left, area.right) {
            let style = book.style(cell.style);
            // Wrapped text fits any width, and merged cells have more than one column.
            if cell.value.is_empty() || style.align.wrap || sheet.merge_at(row, *col).is_some() {
                continue;
            }
            count += 1;
            if count > MAX_MEASURED {
                break;
            }
            let look = text_style(&style.font);
            let text = book.shown(cell).text;
            let mut width = text
                .lines()
                .map(|line| measure(fonts, line, &look))
                .fold(0.0, f32::max);
            if style.align.horizontal != HAlign::Center {
                width += f32::from(style.align.indent) * 6.75;
            }
            let has_button = sheet
                .auto_filter
                .is_some_and(|f| f.top == row && f.contains(row, *col))
                || sheet
                    .tables
                    .iter()
                    .any(|t| t.header_rows > 0 && t.area.top == row && t.area.contains(row, *col));
            if has_button {
                width += 13.0;
            }
            let entry = widest.entry(*col).or_default();
            *entry = entry.max(width);
        }
    }
    widest
        .into_iter()
        .map(|(col, points)| {
            // Seven pixels a character, and five around the text. One more character looks calmer.
            let chars = (f64::from(points) / 0.75 + 5.0) / 7.0 + 1.0;
            (col, (chars.clamp(3.0, MAX_FIT) * 100.0).round() / 100.0)
        })
        .collect()
}
