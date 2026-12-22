//! What a workbook has in it, in words, for a model that decides what to read or change.

use std::fmt::Write as _;

use super::formula::rewrite::quote_sheet;
use super::model::{
    Area, CellFill, CondKind, DrawingKind, HAlign, Sheet, Style, VAlign, Value, Visibility,
    Workbook, cell_name, col_name,
};
use super::styles::to_hex;
use super::text::{Show, grid, one_line};

const PREVIEW_ROWS: u32 = 8;
const PREVIEW_CHARS: usize = 1_500;
const MAX_LISTED: usize = 40;
/// Cells looked at to describe formats.
const MAX_FORMAT_CELLS: usize = 200_000;

fn list(items: impl Iterator<Item = String>, total: usize) -> String {
    let shown: Vec<String> = items.take(MAX_LISTED).collect();
    let more = total.saturating_sub(shown.len());
    let mut text = shown.join("; ");
    if more > 0 {
        let _ = write!(text, "; and {more} more");
    }
    text
}

fn drawing(d: &super::model::Drawing) -> String {
    let place = cell_name(d.anchor.from.row, d.anchor.from.col);
    let what = match &d.kind {
        DrawingKind::Chart(chart) if !chart.title.is_empty() => {
            format!("chart titled \"{}\"", one_line(&chart.title))
        }
        DrawingKind::Chart(_) => "chart".into(),
        DrawingKind::Picture { .. } => "picture".into(),
        DrawingKind::Shape(shape) if !shape.text.is_empty() => {
            format!(
                "shape \"{}\"",
                one_line(&shape.text).chars().take(80).collect::<String>()
            )
        }
        DrawingKind::Shape(shape) if shape.is_line => "line".into(),
        DrawingKind::Shape(_) => "shape".into(),
        DrawingKind::Slicer(slicer) => one_line(&slicer.describe()),
        DrawingKind::Other(what) => what.clone(),
    };
    format!("\"{}\" at {place}, {what}", d.name)
}

fn describe_sheet(book: &Workbook, sheet: &Sheet, preview: bool, out: &mut String) {
    let used = sheet.used_area();
    let area = used.map_or_else(
        || "empty".to_owned(),
        |a| format!("{a}, {} rows x {} columns", a.rows(), a.cols()),
    );
    let _ = write!(out, "\nSheet \"{}\": {area}", sheet.name);
    match sheet.visibility {
        Visibility::Visible => {}
        Visibility::Hidden | Visibility::VeryHidden => out.push_str(", hidden"),
    }
    if sheet.freeze != (0, 0) {
        let _ = write!(
            out,
            ", frozen: {} rows and {} columns",
            sheet.freeze.0, sheet.freeze.1
        );
    }
    out.push('\n');
    let mut line = |name: &str, text: String| {
        if !text.is_empty() {
            let _ = writeln!(out, "  {name}: {text}");
        }
    };
    let tables = sheet.tables.iter().map(|t| {
        let columns = t
            .columns
            .iter()
            .take(MAX_LISTED)
            .map(|c| one_line(c))
            .collect::<Vec<_>>();
        format!("{} {} ({})", t.name, t.area, columns.join(", "))
    });
    line("Tables", list(tables, sheet.tables.len()));
    for pivot in sheet.pivots.iter().take(MAX_LISTED) {
        line("Pivot table", super::pivot::words::describe(pivot));
    }
    line(
        "Drawings",
        list(sheet.drawings.iter().map(drawing), sheet.drawings.len()),
    );
    if let Some(filter) = sheet.auto_filter {
        line("Filter", filter.to_string());
    }
    line(
        "Merged",
        list(sheet.merges.iter().map(Area::to_string), sheet.merges.len()),
    );
    let formats = sheet.conditional.iter().map(|r| {
        let areas: Vec<String> = r.areas.iter().take(5).map(Area::to_string).collect();
        format!("{} {}", areas.join(" "), rule(&r.kind))
    });
    line(
        "Conditional formats",
        list(formats, sheet.conditional.len()),
    );
    let validations = sheet.validations.iter().map(|v| {
        let areas: Vec<String> = v.areas.iter().take(5).map(Area::to_string).collect();
        let formula = v.formula1.as_deref().map(one_line).unwrap_or_default();
        format!("{} {} {formula}", areas.join(" "), v.kind)
    });
    line("Validation", list(validations, sheet.validations.len()));
    let comments = sheet.comments.iter().map(|c| {
        format!(
            "{} \"{}\"",
            cell_name(c.row, c.col),
            one_line(&c.text).chars().take(200).collect::<String>()
        )
    });
    line("Comments", list(comments, sheet.comments.len()));
    let mut formulas = 0;
    let mut errors = Vec::new();
    for (row, data) in sheet.rows.iter() {
        for (col, cell) in &data.cells {
            formulas += usize::from(cell.formula.is_some());
            if let Value::Error(e) = &cell.value {
                errors.push((row, *col, *e));
            }
        }
    }
    if formulas > 0 {
        line("Formulas", formulas.to_string());
    }
    let found = errors
        .iter()
        .map(|(r, c, e)| format!("{} {}", cell_name(*r, *c), e.as_str()));
    line("Errors", list(found, errors.len()));
    if let Some(used) = used.filter(|_| preview) {
        let top = Area {
            bottom: used.bottom.min(used.top + PREVIEW_ROWS - 1),
            right: used.right.min(used.left + 25),
            ..used
        };
        let shown = grid(book, sheet, top, Show::Values, PREVIEW_CHARS);
        let _ = writeln!(
            out,
            "First rows of {}:\n{}",
            quote_sheet(&sheet.name),
            shown.text.trim_end()
        );
    }
}

fn rule(kind: &CondKind) -> String {
    match kind {
        CondKind::CellIs(operator, formulas) => {
            format!("cell {operator} {}", formulas.join(" and "))
        }
        CondKind::Expression(formula) => format!("formula ={formula}"),
        CondKind::ColorScale(_) => "color scale".into(),
        CondKind::DataBar { .. } => "data bars".into(),
        CondKind::IconSet { name, .. } => format!("icons {name}"),
        CondKind::Top {
            rank,
            percent,
            bottom,
        } => {
            let (side, unit) = (
                if *bottom { "bottom" } else { "top" },
                if *percent { "%" } else { "" },
            );
            format!("{side} {rank}{unit}")
        }
        CondKind::AboveAverage { above, .. } => {
            if *above {
                "above average".into()
            } else {
                "below average".into()
            }
        }
        CondKind::Duplicates { unique } => if *unique {
            "unique values"
        } else {
            "duplicates"
        }
        .into(),
        CondKind::Text(operator, text) => format!("text {operator} \"{text}\""),
        CondKind::Blanks(blank) => if *blank {
            "blank cells"
        } else {
            "cells with content"
        }
        .into(),
        CondKind::Errors(error) => if *error { "errors" } else { "no errors" }.into(),
        CondKind::Other(name) => name.clone(),
    }
}

/// Every sheet with its size, tables, charts, rules, errors, and first rows.
pub fn overview(book: &Workbook) -> String {
    let mut out = format!(
        "{} workbook with {} sheet(s).\n",
        book.kind.label(),
        book.sheets.len()
    );
    let names: Vec<_> = book
        .names
        .iter()
        .filter(|n| !n.hidden && !n.name.starts_with("_xlnm."))
        .collect();
    if !names.is_empty() {
        let shown = names
            .iter()
            .map(|n| format!("{} = {}", n.name, one_line(&n.formula)));
        let _ = writeln!(out, "Defined names: {}", list(shown, names.len()));
    }
    for (i, sheet) in book.sheets.iter().enumerate().take(200) {
        describe_sheet(book, sheet, i < 12, &mut out);
    }
    for note in &book.notes {
        let _ = writeln!(out, "Note: {note}");
    }
    out
}

/// The parts of a style that differ from a plain cell, in the words the format operation uses.
fn look(style: &Style, normal: &Style) -> String {
    let mut parts = Vec::new();
    let mut add = |yes: bool, text: String| {
        if yes {
            parts.push(text);
        }
    };
    let (font, base) = (&style.font, &normal.font);
    add(
        *style.number_format != *"General",
        format!("number_format {:?}", style.number_format),
    );
    add(font.name != base.name, format!("font {}", font.name));
    add(font.size != base.size, format!("size {}", font.size));
    add(font.bold, "bold".into());
    add(font.italic, "italic".into());
    add(font.underline, "underline".into());
    add(font.strike, "strike".into());
    if let Some(color) = font.color.filter(|_| font.color != base.color) {
        add(true, format!("color {}", to_hex(color)));
    }
    if let Some(color) = style.fill.as_ref().and_then(CellFill::color) {
        add(true, format!("fill {}", to_hex(color)));
    }
    let align = style.align;
    add(
        align.horizontal != HAlign::General,
        format!("align {:?}", align.horizontal).to_lowercase(),
    );
    add(
        align.vertical != VAlign::Bottom,
        format!("valign {:?}", align.vertical).to_lowercase(),
    );
    add(align.wrap, "wrap".into());
    add(align.indent > 0, format!("indent {}", align.indent));
    add(align.rotation != 0, format!("rotation {}", align.rotation));
    let b = style.borders;
    let sides = [
        ("top", b.top),
        ("bottom", b.bottom),
        ("left", b.left),
        ("right", b.right),
    ];
    let sides = sides.iter().filter_map(|(name, edge)| {
        Some(format!(
            "{name} {:?} {}",
            edge.as_ref()?.style,
            to_hex(edge.as_ref()?.color)
        ))
    });
    let sides: Vec<String> = sides.collect();
    add(!sides.is_empty(), format!("borders {}", sides.join(" ")));
    parts.join(", ")
}

/// How the cells of an area are formatted, with neighbors that look the same as one range, and the
/// widths of its columns.
pub fn formats(book: &Workbook, sheet: &Sheet, area: Area) -> String {
    let mut runs: Vec<(Area, u32)> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut left = MAX_FORMAT_CELLS;
    for (row, data) in sheet.rows.range(area.top..=area.bottom) {
        let mut now: Vec<(Area, u32)> = Vec::new();
        for (col, cell) in data.cells_in(area.left, area.right) {
            left = left.saturating_sub(1);
            match now.last_mut() {
                Some((run, style)) if *style == cell.style && run.right + 1 == *col => {
                    run.right = *col
                }
                _ => now.push((Area::cell(row, *col), cell.style)),
            }
        }
        // A run that continues the one above it makes that one taller.
        let mut next = Vec::new();
        for (run, style) in now {
            let above = open.iter().copied().find(|i| {
                let (known, own) = runs[*i];
                own == style
                    && known.left == run.left
                    && known.right == run.right
                    && known.bottom + 1 == row
            });
            let index = above.unwrap_or(runs.len());
            match above {
                Some(i) => runs[i].0.bottom = row,
                None => runs.push((run, style)),
            }
            next.push(index);
        }
        open = next;
        if left == 0 {
            break;
        }
    }
    let mut looks: Vec<(String, Vec<Area>)> = Vec::new();
    for (run, style) in runs {
        let text = look(book.style(style), &book.styles[0]);
        if text.is_empty() {
            continue;
        }
        match looks.iter_mut().find(|l| l.0 == text) {
            Some(known) => known.1.push(run),
            None => looks.push((text, vec![run])),
        }
    }
    let mut out = String::from("Formats:\n");
    if looks.is_empty() {
        out.push_str("  All cells have the default format.\n");
    }
    let total = looks.len();
    for (text, areas) in looks.into_iter().take(100) {
        let _ = writeln!(
            out,
            "  {}: {text}",
            list(areas.iter().map(Area::to_string), areas.len())
        );
    }
    if total > 100 {
        let _ = writeln!(
            out,
            "  and {} more. Read a smaller range to see them.",
            total - 100
        );
    }
    let last = sheet
        .used_area()
        .map_or(area.left, |u| u.right.min(area.right));
    let widths = (area.left..=last.max(area.left)).take(60).map(|col| {
        let span = sheet.column(col);
        let width = span.and_then(|s| s.width).or(sheet.default_col_width);
        let width = width.unwrap_or(super::model::DEFAULT_COLUMN_CHARS);
        let hidden = if span.is_some_and(|s| s.hidden) {
            " hidden"
        } else {
            ""
        };
        format!("{} {width:.1}{hidden}", col_name(col))
    });
    let _ = writeln!(
        out,
        "Column widths: {}",
        widths.collect::<Vec<_>>().join(", ")
    );
    out
}

/// The cells whose text or formula contains `query`, ignoring case.
pub fn find(book: &Workbook, query: &str, only: Option<(usize, Area)>, limit: usize) -> String {
    let query = query.to_lowercase();
    let mut out = String::new();
    let mut total = 0;
    for (index, sheet) in book.sheets.iter().enumerate() {
        if only.is_some_and(|o| o.0 != index) {
            continue;
        }
        for (row, data) in sheet.rows.iter() {
            for (col, cell) in data.cells.iter().filter(|c| c.1.has_content()) {
                if only.is_some_and(|o| !o.1.contains(row, *col)) {
                    continue;
                }
                let shown = book.shown(cell).text;
                let formula = cell.formula.as_deref().unwrap_or_default();
                if shown.to_lowercase().contains(&query) || formula.to_lowercase().contains(&query)
                {
                    total += 1;
                    if total <= limit {
                        let place =
                            format!("{}!{}", quote_sheet(&sheet.name), cell_name(row, *col));
                        let shown: String = one_line(&shown).chars().take(300).collect();
                        let _ = write!(out, "{place}: {shown}");
                        if !formula.is_empty() {
                            let _ = write!(out, " {{={}}}", one_line(formula));
                        }
                        out.push('\n');
                    }
                }
            }
        }
    }
    if total > limit {
        let _ = writeln!(
            out,
            "{} more cells match. Narrow the range or the text.",
            total - limit
        );
    }
    format!("{total} cell(s) match.\n{out}")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::sheets::edit::{edit_xlsx, parse_ops};
    use crate::sheets::write::blank_xlsx;

    #[test]
    fn a_model_learns_what_is_where() {
        let ops = json!([
            {"op": "set", "range": "Costs!A1", "values": [["Item", "Cost"], ["Tea", 4], ["Milk", "=B2/0"]]},
            {"op": "format", "range": "Costs!A1:B1", "bold": true, "fill": "#112233"},
            {"op": "format", "range": "Costs!B2:B3", "number_format": "0.00"},
            {"op": "add_table", "range": "Costs!A1:B3", "name": "Costs2"},
            {"op": "add_chart", "sheet": "Costs", "type": "pie", "title": "Split", "series": [{"values": "Costs!B2:B3"}], "at": "D2"},
            {"op": "define_name", "name": "Rate", "refers_to": "=Costs!$B$2"},
        ]);
        let blank = blank_xlsx(&["Costs".to_owned()]).unwrap();
        let bytes = edit_xlsx(&blank, &parse_ops(&ops).unwrap()).unwrap().bytes;
        let book = crate::sheets::read(&bytes, "a.xlsx").unwrap();
        let text = overview(&book);
        for part in [
            "Sheet \"Costs\": A1:B3, 3 rows x 2 columns",
            "Tables: Costs2 A1:B3 (Item, Cost)",
            "at D2, chart titled \"Split\"",
            "Errors: B3 #DIV/0!",
            "Defined names: Rate = Costs!$B$2",
            "2\tTea\t4.00",
        ] {
            assert!(text.contains(part), "{part}\n{text}");
        }
        let looks = formats(&book, &book.sheets[0], Area::parse("A1:B3").unwrap());
        assert!(looks.contains("  A1:B1: bold, fill #112233\n"), "{looks}");
        assert!(
            looks.contains("  B2:B3: number_format \"0.00\"\n"),
            "{looks}"
        );
        assert_eq!(
            find(&book, "b2/", None, 9),
            "1 cell(s) match.\nCosts!B3: #DIV/0! {=B2/0}\n"
        );
        assert!(find(&book, "e", None, 1).contains("more cells match"));
    }
}
