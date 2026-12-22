//! Cells as an HTML table, for programs that keep the look of what is pasted.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use super::layout::Metrics;
use super::looks::Looks;
use super::model::{Area, CellFill, Edge, Font, HAlign, LineStyle, Rgb, Style, VAlign, Value};

/// Cells one table may have. Larger blocks are copied as text only.
pub const MAX_CELLS: u64 = 50_000;

/// The cells of an area as they are shown, without hidden rows and columns. None when there are
/// too many of them or none is in view.
pub fn table(looks: &Looks, metrics: &Metrics, area: Area) -> Option<String> {
    let sheet = looks.sheet;
    // Whole rows and columns end where the content does.
    let used = sheet.used_area().unwrap_or_default();
    let area = Area {
        bottom: area.bottom.min(used.bottom.max(area.top)),
        right: area.right.min(used.right.max(area.left)),
        ..area
    };
    if area.cells() > MAX_CELLS {
        return None;
    }
    let height = |row: u32| metrics.y(row + 1) - metrics.y(row);
    let width = |col: u32| metrics.x(col + 1) - metrics.x(col);
    let rows: Vec<u32> = (area.top..=area.bottom)
        .filter(|r| height(*r) > 0.0)
        .collect();
    let cols: Vec<u32> = (area.left..=area.right)
        .filter(|c| width(*c) > 0.0)
        .collect();
    if rows.is_empty() || cols.is_empty() {
        return None;
    }

    // The first cell in view of a merge stands for all of it.
    let mut merges = HashMap::new();
    let mut covered: HashSet<(u32, u32)> = HashSet::new();
    for merge in &sheet.merges {
        let Some(part) = merge.intersect(area) else {
            continue;
        };
        let inner_rows = rows
            .iter()
            .filter(|r| (part.top..=part.bottom).contains(*r));
        let inner_cols = cols
            .iter()
            .filter(|c| (part.left..=part.right).contains(*c));
        let cells: Vec<(u32, u32)> = inner_rows
            .clone()
            .flat_map(|r| inner_cols.clone().map(|c| (*r, *c)))
            .collect();
        if let Some(first) = cells.first() {
            let spans = (inner_rows.count(), inner_cols.count());
            merges.insert(*first, ((merge.top, merge.left), spans));
            covered.extend(&cells[1..]);
        }
    }

    let normal = &looks.book.styles[0].font;
    let mut html = String::from("<meta charset=\"utf-8\"><table style=\"border-collapse:collapse;");
    font_css(&mut html, normal, None);
    html.push_str("\"><colgroup>");
    for col in &cols {
        let _ = write!(html, "<col style=\"width:{:.1}pt\">", width(*col));
    }
    html.push_str("</colgroup><tbody>");
    for row in &rows {
        html.push_str("<tr>");
        for col in &cols {
            if covered.contains(&(*row, *col)) {
                continue;
            }
            let merge = merges.get(&(*row, *col));
            let (from, spans) = merge.map_or(((*row, *col), (1, 1)), |m| *m);
            html.push_str("<td");
            if spans.0 > 1 {
                let _ = write!(html, " rowspan=\"{}\"", spans.0);
            }
            if spans.1 > 1 {
                let _ = write!(html, " colspan=\"{}\"", spans.1);
            }
            if let Some(look) = looks.at(from.0, from.1) {
                let value = sheet.cell(from.0, from.1).map(|c| &c.value);
                let mut css = String::new();
                cell_css(&mut css, &look.style, value, look.text.color, normal);
                // The far sides of a merge are those of its last cells.
                let own = look.style.borders;
                let edges = match merge.filter(|m| m.1 != (1, 1)) {
                    Some(((top, left), _)) => {
                        let last = sheet.merge_at(*top, *left);
                        let last = last.unwrap_or(Area::cell(*top, *left));
                        let borders = |row, col| looks.at(row, col).map(|l| l.style.borders);
                        [
                            own.top,
                            borders(*top, last.right).and_then(|b| b.right),
                            borders(last.bottom, *left).and_then(|b| b.bottom),
                            own.left,
                        ]
                    }
                    None => [own.top, own.right, own.bottom, own.left],
                };
                border_css(&mut css, edges);
                if !css.is_empty() {
                    let _ = write!(html, " style=\"{css}\"");
                }
                html.push('>');
                escape(&mut html, &look.text.text);
            } else {
                html.push('>');
            }
            html.push_str("</td>");
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table>");
    Some(html)
}

fn hex(color: Rgb) -> String {
    let [r, g, b] = color;
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// What a font sets, or only what is different from the one around it.
fn font_css(css: &mut String, font: &Font, around: Option<&Font>) {
    if around.is_none_or(|a| a.name != font.name) {
        // The name comes from the file, so nothing that could end the value stays in it.
        let is_plain = |c: &char| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_');
        let name: String = font.name.chars().filter(is_plain).collect();
        let _ = write!(css, "font-family:'{name}';");
    }
    if around.is_none_or(|a| a.size != font.size) {
        let _ = write!(css, "font-size:{}pt;", font.size);
    }
}

/// The lines at the top, right, bottom, and left. Their widths are those on a screen, which is what
/// other spreadsheet programs tell them apart by.
fn border_css(css: &mut String, edges: [Option<Edge>; 4]) {
    for (side, edge) in ["top", "right", "bottom", "left"].iter().zip(edges) {
        let Some(edge) = edge else { continue };
        let look = match edge.style {
            LineStyle::Thin => "1px solid",
            LineStyle::Medium => "2px solid",
            LineStyle::Thick => "3px solid",
            LineStyle::Double => "3px double",
            LineStyle::Hair | LineStyle::Dotted => "1px dotted",
            LineStyle::Dashed | LineStyle::DashDot | LineStyle::DashDotDot => "1px dashed",
            LineStyle::MediumDashed
            | LineStyle::MediumDashDot
            | LineStyle::MediumDashDotDot
            | LineStyle::SlantDashDot => "2px dashed",
        };
        let _ = write!(css, "border-{side}:{look} {};", hex(edge.color));
    }
}

fn cell_css(
    css: &mut String,
    style: &Style,
    value: Option<&Value>,
    own: Option<Rgb>,
    normal: &Font,
) {
    let font = &style.font;
    font_css(css, font, Some(normal));
    if font.bold {
        css.push_str("font-weight:bold;");
    }
    if font.italic {
        css.push_str("font-style:italic;");
    }
    match (font.underline, font.strike) {
        (true, true) => css.push_str("text-decoration:underline line-through;"),
        (true, false) => css.push_str("text-decoration:underline;"),
        (false, true) => css.push_str("text-decoration:line-through;"),
        (false, false) => {}
    }
    if let Some(color) = own.or(font.color).filter(|c| *c != [0; 3]) {
        let _ = write!(css, "color:{};", hex(color));
    }
    if let Some(color) = style.fill.as_ref().and_then(CellFill::color) {
        let _ = write!(css, "background-color:{};", hex(color));
    }
    let across = match (style.align.horizontal, value) {
        (HAlign::Center | HAlign::CenterAcross, _)
        | (HAlign::General, Some(Value::Bool(_) | Value::Error(_))) => "center",
        (HAlign::Right, _) | (HAlign::General, Some(Value::Number(_))) => "right",
        (HAlign::Justify, _) => "justify",
        _ => "",
    };
    if !across.is_empty() {
        let _ = write!(css, "text-align:{across};");
    }
    // Cells of an HTML table have their text in the middle, and those of a sheet at the bottom.
    css.push_str(match style.align.vertical {
        VAlign::Top => "vertical-align:top;",
        VAlign::Center => "",
        VAlign::Bottom => "vertical-align:bottom;",
    });
    if !style.align.wrap {
        css.push_str("white-space:nowrap;");
    }
}

fn escape(html: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            '"' => html.push_str("&quot;"),
            '\n' => html.push_str("<br>"),
            '\t' => html.push(' '),
            c if c.is_control() => {}
            c => html.push(c),
        }
    }
}
