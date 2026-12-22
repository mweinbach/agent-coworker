//! A workbook as text, for models and for search.

use std::fmt::Write as _;

use super::model::{Area, Cell, Sheet, Visibility, Workbook, cell_name, col_name};

const MAX_TEXT_BYTES: usize = 8 << 20;

/// Text on one line. Line breaks inside a cell are written as `\n`.
pub fn one_line(text: &str) -> String {
    if text.contains(['\n', '\r', '\t']) {
        text.replace("\r\n", "\\n")
            .replace(['\n', '\r'], "\\n")
            .replace('\t', " ")
    } else {
        text.to_owned()
    }
}

/// What a cell shows, and its formula when there is one.
fn describe(book: &Workbook, cell: &Cell) -> String {
    let shown = one_line(&book.shown(cell).text);
    match &cell.formula {
        Some(formula) => format!("{shown} {{={}}}", one_line(formula)),
        None => shown,
    }
}

/// Every cell with content, one line for each row, such as `A2: Desk | D2: 201 {=B2*C2}`.
pub fn workbook_text(book: &Workbook) -> String {
    let mut out = String::new();
    for sheet in &book.sheets {
        if !out.is_empty() {
            out.push('\n');
        }
        let area = sheet
            .used_area()
            .map_or_else(|| "empty".to_owned(), |a| a.to_string());
        let hidden = if sheet.visibility == Visibility::Visible {
            ""
        } else {
            ", hidden"
        };
        let _ = writeln!(out, "Sheet \"{}\" ({area}{hidden})", sheet.name);
        for (row, data) in sheet.rows.iter() {
            let mut line = String::new();
            for (col, cell) in data.cells.iter().filter(|c| c.1.has_content()) {
                if !line.is_empty() {
                    line.push_str(" | ");
                }
                let _ = write!(line, "{}: {}", cell_name(row, *col), describe(book, cell));
            }
            if !line.is_empty() {
                out.push_str(&line);
                out.push('\n');
            }
            if out.len() > MAX_TEXT_BYTES {
                out.push_str("The rest of the workbook is left out because it is too long.\n");
                return out;
            }
        }
        for comment in &sheet.comments {
            let _ = writeln!(
                out,
                "Comment on {}: {}",
                cell_name(comment.row, comment.col),
                one_line(&comment.text)
            );
        }
    }
    for note in &book.notes {
        let _ = writeln!(out, "Note: {note}");
    }
    out
}

/// What a grid shows in its cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Show {
    /// The text the sheet shows.
    Values,
    /// Formulas where there are any, and otherwise the text.
    Formulas,
    /// The stored values, without number formats.
    Raw,
}

pub struct Grid {
    pub text: String,
    /// What fit into the text, or none when the area has no content.
    pub shown: Option<Area>,
    pub complete: bool,
}

/// An area as a table with column letters and row numbers, tabs between cells, and rows without
/// content left out. Stops at the first row that would make the text longer than `max_chars`.
pub fn grid(book: &Workbook, sheet: &Sheet, area: Area, show: Show, max_chars: usize) -> Grid {
    let used = sheet.used_area().and_then(|u| u.intersect(area));
    let Some(used) = used else {
        return Grid {
            text: String::new(),
            shown: None,
            complete: true,
        };
    };
    let mut out = String::new();
    for col in used.left..=used.right {
        out.push('\t');
        out.push_str(&col_name(col));
    }
    out.push('\n');
    let mut last = used.top;
    for (row, data) in sheet.rows.range(used.top..=used.bottom) {
        let mut line = (row + 1).to_string();
        let mut next = used.left;
        let mut is_empty = true;
        for (col, cell) in data
            .cells_in(used.left, used.right)
            .iter()
            .filter(|c| c.1.has_content())
        {
            line.extend(std::iter::repeat_n('\t', (col - next + 1) as usize));
            next = col + 1;
            is_empty = false;
            let text = match (show, &cell.formula) {
                (Show::Formulas, Some(formula)) => format!("={formula}"),
                (Show::Raw, _) => match &cell.value {
                    super::model::Value::Number(v) => super::numfmt::full_precision(*v),
                    super::model::Value::Text(text) => text.to_string(),
                    _ => book.shown(cell).text,
                },
                _ => book.shown(cell).text,
            };
            line.push_str(&one_line(&text));
        }
        if is_empty {
            continue;
        }
        if out.len() + line.len() > max_chars && row > used.top {
            return Grid {
                text: out,
                shown: Some(Area {
                    bottom: last,
                    ..used
                }),
                complete: false,
            };
        }
        out.push_str(&line);
        out.push('\n');
        last = row;
    }
    Grid {
        text: out,
        shown: Some(used),
        complete: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets::model::{FileKind, Value};

    fn book() -> Workbook {
        let mut book = Workbook::new(FileKind::Xlsx);
        let mut sheet = Sheet {
            name: "Data".into(),
            ..Sheet::default()
        };
        sheet.cell_mut(1, 1).value = Value::text("a\nb");
        let sum = sheet.cell_mut(1, 3);
        sum.value = Value::Number(3.0);
        sum.formula = Some("1+2".into());
        sheet.cell_mut(4, 1).value = Value::Number(0.5);
        book.sheets.push(sheet);
        book
    }

    #[test]
    fn text_names_sheets_and_cells() {
        assert_eq!(
            workbook_text(&book()),
            "Sheet \"Data\" (B2:D5)\nB2: a\\nb | D2: 3 {=1+2}\nB5: 0.5\n"
        );
    }

    #[test]
    fn grids_have_addresses_and_say_where_they_stop() {
        let book = book();
        let all = Area::parse("A1:Z99").unwrap();
        let full = grid(&book, &book.sheets[0], all, Show::Formulas, 1000);
        assert_eq!(full.text, "\tB\tC\tD\n2\ta\\nb\t\t=1+2\n5\t0.5\n");
        assert!(full.complete);
        let cut = grid(&book, &book.sheets[0], all, Show::Values, 20);
        assert_eq!(
            (cut.complete, cut.shown.unwrap().to_string()),
            (false, "B2:D2".into())
        );
    }
}
