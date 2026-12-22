//! Cells as text that other spreadsheet programs read and write.

use cowork_office::sheets::model::{Area, Sheet, Workbook};

/// Cells one copy may put on the clipboard.
pub(super) const MAX_CELLS: u64 = 500_000;

/// The shown values with a tab between cells, or a reason when there are too many.
pub(super) fn to_text(book: &Workbook, sheet: &Sheet, area: Area) -> Result<String, String> {
    if area.cells() == 1 {
        let cell = sheet.cell(area.top, area.left);
        return Ok(cell.map_or(String::new(), |c| book.shown(c).text));
    }
    // Whole rows and columns end where the content does.
    let used = sheet.used_area().unwrap_or_default();
    let area = Area {
        bottom: area.bottom.min(used.bottom.max(area.top)),
        right: area.right.min(used.right.max(area.left)),
        ..area
    };
    if area.cells() > MAX_CELLS {
        return Err("That is too much to copy at once. Choose fewer cells.".into());
    }
    let mut text = String::new();
    for row in area.top..=area.bottom {
        if row > area.top {
            text.push('\n');
        }
        for col in area.left..=area.right {
            if col > area.left {
                text.push('\t');
            }
            let Some(cell) = sheet.cell(row, col) else {
                continue;
            };
            let shown = book.shown(cell).text;
            if shown.contains(['\t', '\r', '\n', '"']) {
                text.push('"');
                text.push_str(&shown.replace('"', "\"\""));
                text.push('"');
            } else {
                text.push_str(&shown);
            }
        }
    }
    Ok(text)
}

/// Splits copied text into rows of cells.
pub(super) fn from_text(text: &str) -> Vec<Vec<String>> {
    let mut rows = vec![vec![String::new()]];
    let mut chars = text.chars().peekable();
    let mut is_quoted = false;
    let mut at_start = true;
    while let Some(c) = chars.next() {
        let row = rows.last_mut().expect("starts with a row");
        let cell = row.last_mut().expect("starts with a cell");
        if is_quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    cell.push('"');
                }
                '"' => is_quoted = false,
                _ => cell.push(c),
            }
            continue;
        }
        match c {
            '"' if at_start => is_quoted = true,
            '\t' => {
                row.push(String::new());
                at_start = true;
                continue;
            }
            '\r' if chars.peek() == Some(&'\n') => continue,
            '\n' | '\r' => {
                rows.push(vec![String::new()]);
                at_start = true;
                continue;
            }
            _ => cell.push(c),
        }
        at_start = false;
    }
    // Copied cells end with a line break that is not a row of its own.
    if rows.len() > 1 && rows.last().is_some_and(|r| r.len() == 1 && r[0].is_empty()) {
        rows.pop();
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_tabs_and_line_breaks_stay_in_their_cells() {
        let rows = from_text("a\t\"line 1\nline 2\"\r\n5\" pipe\t\"say \"\"hi\"\"\"\r\n");
        assert_eq!(rows, [["a", "line 1\nline 2"], ["5\" pipe", "say \"hi\""]]);
        assert_eq!(from_text("one"), [["one"]]);
        assert_eq!(from_text("a\n\nb"), [["a"], [""], ["b"]]);
    }

    #[test]
    fn copied_cells_come_back_the_same() {
        let csv = b"name,note\nAda,\"a\tb\n\"\"c\"\"\"\n";
        let book = cowork_office::sheets::read(csv, "a.csv").unwrap();
        let area = Area::parse("A1:B2").unwrap();
        let text = to_text(&book, &book.sheets[0], area).unwrap();
        assert_eq!(text, "name\tnote\nAda\t\"a\tb\n\"\"c\"\"\"");
        assert_eq!(from_text(&text)[1][1], "a\tb\n\"c\"");
        let whole = Area::parse("A:B").unwrap();
        assert_eq!(to_text(&book, &book.sheets[0], whole).unwrap(), text);
    }
}
