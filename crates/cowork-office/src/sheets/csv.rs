//! Reads comma, tab, semicolon, and pipe separated text.

use std::collections::HashMap;

use cowork_protocol::spreadsheet_csv::{CsvDialect, read_csv_dialect, visit_rows};

use super::edit::EditOp;
use super::input::{Input, formatted_input, parse_input};
use super::measure::fitting_widths;
use super::model::{
    Area, ColumnSpan, DEFAULT_COLUMN_CHARS, FileKind, MAX_COLS, MAX_ROWS, Row, Sheet, Style, Value,
    Workbook,
};
use super::numfmt::{NumberFormat, full_precision};
use super::package::{from_windows, to_windows, utf16_units};
use super::xlsx::MAX_CELLS;

const ROWS_TO_FIT: u32 = 500;

/// Text files come in many encodings. The usual ones are told apart by their first bytes, and
/// anything that is not Unicode is read as Windows text from Western Europe.
pub fn decode(bytes: &[u8]) -> String {
    if let Some(units) = utf16_units(bytes) {
        return String::from_utf16_lossy(&units);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|b| from_windows(*b)).collect(),
    }
}

/// The value a field stands for, and the number format that shows it as it is written. Only plain
/// numbers count, so that codes such as `007` and `1-2` stay text.
pub fn field_value(text: &str) -> (Value, Option<String>) {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, decimals) = digits.split_once('.').unwrap_or((digits, ""));
    let all_digits = |t: &str| t.bytes().all(|b| b.is_ascii_digit());
    let is_plain = !whole.is_empty()
        && all_digits(whole)
        && all_digits(decimals)
        && whole.len() + decimals.len() <= 15
        && (whole.len() == 1 || !whole.starts_with('0'))
        && !digits.ends_with('.');
    let value = text.parse::<f64>().ok().filter(|_| is_plain);
    match value {
        Some(v) if super::numfmt::general(v) == text => (Value::Number(v), None),
        Some(v) if !decimals.is_empty() && (v != 0.0 || !text.starts_with('-')) => {
            let format = format!("0.{}", "0".repeat(decimals.len()));
            (Value::Number(v), Some(format))
        }
        _ => (Value::text(text), None),
    }
}

fn dialect<'a>(text: &'a str, file_name: &str) -> CsvDialect<'a> {
    let mut dialect = read_csv_dialect(text);
    if file_name.to_ascii_lowercase().ends_with(".tsv") && dialect.preamble.is_empty() {
        dialect.delimiter = '\t';
    }
    dialect
}

pub fn read_csv(bytes: &[u8], file_name: &str) -> Workbook {
    let mut book = read_values(bytes, file_name);
    fit_columns(&mut book);
    book
}

/// The file without column widths, which take most of the time and are not kept in it.
pub fn read_values(bytes: &[u8], file_name: &str) -> Workbook {
    let text = decode(bytes);
    let dialect = dialect(&text, file_name);
    let mut book = Workbook::new(FileKind::Csv);
    let stem = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    let mut sheet = Sheet {
        name: sheet_name(stem.rsplit_once('.').map_or(stem, |s| s.0)),
        ..Sheet::default()
    };
    let mut row = 0u32;
    let mut count = 0usize;
    let limit = MAX_COLS as usize;
    visit_rows(
        dialect.content,
        dialect.delimiter,
        limit,
        |fields, columns| {
            let is_full = row >= MAX_ROWS || count > MAX_CELLS;
            sheet.truncated |= columns > limit || is_full;
            if is_full {
                return;
            }
            let mut data = Row::default();
            for (col, field) in fields
                .into_iter()
                .enumerate()
                .filter(|(_, f)| !f.is_empty())
            {
                count += 1;
                let cell = data.cell_mut(col as u32);
                let (value, format) = field_value(&field);
                cell.value = value;
                if let Some(format) = format {
                    let known = book.styles.iter().position(|s| *s.number_format == *format);
                    cell.style = known.unwrap_or_else(|| {
                        book.styles.push(Style {
                            number_format: format.into(),
                            ..Style::default()
                        });
                        book.styles.len() - 1
                    }) as u32;
                }
            }
            if !data.cells.is_empty() {
                sheet.rows.insert(row, data);
            }
            row += 1;
        },
    );
    if sheet.truncated {
        book.notes
            .push("The file is too large, so its end was not read.".into());
    }
    book.sheets.push(sheet);
    book
}

/// The file has no widths, so columns get the room that their first rows need.
fn fit_columns(book: &mut Workbook) {
    let area = Area::new((0, 0), (ROWS_TO_FIT - 1, MAX_COLS - 1));
    let widths = fitting_widths(book, 0, area).into_iter();
    book.sheets[0].columns = widths
        .filter(|w| w.1 > DEFAULT_COLUMN_CHARS)
        .map(|(col, width)| ColumnSpan {
            first: col,
            last: col,
            width: Some(width),
            hidden: false,
            style: None,
        })
        .collect();
}

/// A file name as a sheet name, which has fewer characters to choose from.
fn sheet_name(stem: &str) -> String {
    let allowed = stem
        .chars()
        .map(|c| if r"[]:*?/\".contains(c) { '_' } else { c });
    let name: String = allowed.take(31).collect();
    let name = name.trim_matches('\'').trim();
    if name.is_empty() {
        "Sheet1".into()
    } else {
        name.into()
    }
}

/// The lines of the content, one for each row. A line break inside quotes does not end a row.
fn raw_rows(content: &str, delimiter: char) -> Vec<&str> {
    let mut rows = Vec::new();
    let mut start = 0;
    let mut is_quoted = false;
    let mut at_field_start = true;
    let mut chars = content.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' if is_quoted => {
                if chars.next_if(|n| n.1 == '"').is_none() {
                    is_quoted = false;
                }
            }
            '"' if at_field_start => is_quoted = true,
            '\n' | '\r' if !is_quoted => {
                rows.push(&content[start..i]);
                let mut end = i + 1;
                if c == '\r' && chars.next_if(|n| n.1 == '\n').is_some() {
                    end += 1;
                }
                start = end;
                at_field_start = true;
                continue;
            }
            _ => {}
        }
        at_field_start = c == delimiter;
    }
    if start < content.len() {
        rows.push(&content[start..]);
    }
    rows
}

fn quote(field: &str, delimiter: char) -> String {
    if field.contains([delimiter, '"', '\n', '\r'])
        || field.starts_with(' ')
        || field.ends_with(' ')
    {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_owned()
    }
}

/// What a file gets for a cell: what it shows, or with `exact` all of its value when the look leaves
/// out a part of it, as 0.00 does for 1.239.
fn cell_text(book: &Workbook, sheet: &Sheet, row: u32, col: u32, exact: bool) -> String {
    let Some(cell) = sheet.cell(row, col) else {
        return String::new();
    };
    let shown = || book.shown(cell).text;
    let Value::Number(v) = cell.value else {
        return shown();
    };
    let format = NumberFormat::cached(&book.style(cell.style).number_format);
    if format.is_general() {
        return full_precision(v);
    }
    let shown = shown();
    let says = match parse_input(&shown, book.date1904) {
        Input::Value(Value::Number(says), _) => Some(full_precision(says)),
        _ => None,
    };
    if exact && says != Some(full_precision(v)) {
        return formatted_input(v, &format, book.date1904).unwrap_or_else(|| full_precision(v));
    }
    shown
}

fn encode_rows(
    book: &Workbook,
    sheet: &Sheet,
    delimiter: char,
    end: &str,
    exact: bool,
    mut known: HashMap<Vec<String>, &str>,
) -> String {
    let used = sheet.used_area();
    let (rows, cols) = used.map_or((0, 0), |a| (a.bottom + 1, a.right + 1));
    let mut out = String::new();
    for row in 0..rows {
        let last = sheet
            .rows
            .get(&row)
            .and_then(|r| r.cells.iter().rev().find(|c| c.1.has_content()));
        let mut fields: Vec<String> = (0..last.map_or(0, |c| c.0 + 1))
            .map(|col| cell_text(book, sheet, row, col, exact))
            .collect();
        if let Some(raw) = known.get_mut(&fields) {
            // A row that is as it was keeps its quotes and its empty fields.
            out.push_str(raw);
        } else {
            fields.resize(cols as usize, String::new());
            let fields: Vec<String> = fields.iter().map(|f| quote(f, delimiter)).collect();
            out.push_str(&fields.join(&delimiter.to_string()));
        }
        out.push_str(end);
    }
    out
}

/// A sheet as a new file, with values as they are shown, or with `exact` without rounding them.
pub fn write_csv(book: &Workbook, sheet: &Sheet, file_name: &str, exact: bool) -> Vec<u8> {
    let delimiter = if file_name.to_ascii_lowercase().ends_with(".tsv") {
        '\t'
    } else {
        ','
    };
    encode_rows(book, sheet, delimiter, "\n", exact, HashMap::new()).into_bytes()
}

/// The file with the cells of `sheet` after `ops`. Rows that did not change stay as they are written,
/// and so do the separator, line ends, blank rows at the end, and encoding.
pub fn rewrite_csv(
    bytes: &[u8],
    file_name: &str,
    book: &Workbook,
    sheet: &Sheet,
    ops: &[EditOp],
) -> Vec<u8> {
    let text = decode(bytes);
    let dialect = dialect(&text, file_name);
    let raw = raw_rows(dialect.content, dialect.delimiter);
    let mut known: HashMap<Vec<String>, &str> = HashMap::new();
    let mut lines = raw.iter();
    let mut blank = 0;
    visit_rows(
        dialect.content,
        dialect.delimiter,
        usize::MAX,
        |mut fields, _| {
            let line = lines.next();
            while fields.last().is_some_and(String::is_empty) {
                fields.pop();
            }
            blank = if fields.is_empty() { blank + 1 } else { 0 };
            if let Some(line) = line {
                known.entry(fields).or_insert(line);
            }
        },
    );
    let content = dialect.content;
    let end = if content.contains("\r\n") {
        "\r\n"
    } else if content.contains('\r') && !content.contains('\n') {
        "\r"
    } else {
        "\n"
    };
    let mut body = encode_rows(book, sheet, dialect.delimiter, end, true, known);
    let rows = ops.iter().fold(raw.len(), |rows, op| op.rows_after(rows));
    let used = sheet.used_area().map_or(0, |a| a.bottom as usize + 1);
    for line in &raw[raw.len() - blank.min(rows.saturating_sub(used)).min(raw.len())..] {
        body.push_str(line);
        body.push_str(end);
    }
    if !content.is_empty() && !content.ends_with(['\n', '\r']) {
        body.truncate(body.len() - end.len().min(body.len()));
    }
    let start = text.len() - content.len();
    let result = format!("{}{body}", &text[..start]);
    match bytes {
        [0xFF, 0xFE, ..] => wide(&result, [0xFF, 0xFE], u16::to_le_bytes),
        [0xFE, 0xFF, ..] => wide(&result, [0xFE, 0xFF], u16::to_be_bytes),
        // Characters the old encoding does not have turn the file into Unicode.
        _ if std::str::from_utf8(bytes).is_err() => {
            let old: Option<Vec<u8>> = result.chars().map(to_windows).collect();
            old.unwrap_or_else(|| result.into_bytes())
        }
        _ => result.into_bytes(),
    }
}

fn wide(text: &str, mark: [u8; 2], write: fn(u16) -> [u8; 2]) -> Vec<u8> {
    let mut out = mark.to_vec();
    out.extend(text.encode_utf16().flat_map(write));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_with_long_text_are_as_wide_as_columns_get() {
        let long = "word ".repeat(20_000);
        let source = format!("{long},b,{long}\n{long},bb,c\nx,a text of some length,c\n");
        let widths = |source: &str| {
            let columns = &read_csv(source.as_bytes(), "a.csv").sheets[0].columns;
            columns
                .iter()
                .map(|c| (c.first, c.width.unwrap()))
                .collect::<Vec<_>>()
        };
        let wide = widths(&source);
        let columns: Vec<_> = wide.iter().map(|w| w.0).collect();
        assert_eq!(columns, [0, 1, 2]);
        assert_eq!((wide[0].1, wide[2].1), (60.0, 60.0));
        assert!((10.0..40.0).contains(&wide[1].1), "{wide:?}");
        // The only column of a file is measured in the same way.
        assert_eq!(widths(&long), [(0, 60.0)]);
    }

    #[test]
    fn numbers_are_recognized_and_shown_as_written() {
        let book = read_csv(
            b"\xEF\xBB\xBFname;n\r\n\r\nAda;1.50\r\n007;\"a;\"\"b\"\"\"",
            "dir/People.csv",
        );
        let sheet = &book.sheets[0];
        assert_eq!(sheet.name, "People");
        let cell = |r, c| sheet.cell(r, c).unwrap();
        assert_eq!(cell(2, 1).value, Value::Number(1.5));
        assert_eq!(book.shown(cell(2, 1)).text, "1.50");
        assert_eq!(cell(3, 0).value, Value::text("007"));
        assert_eq!(cell(3, 1).value, Value::text("a;\"b\""));
        assert!(!sheet.rows.contains_key(&1));
        for (text, is_number) in [
            ("12", true),
            ("-0.5", true),
            ("0", true),
            ("-0", false),
            ("1e3", false),
            ("1-2", false),
            ("+1", false),
            ("1,5", false),
            ("1.", false),
            ("12345678901234567", false),
            ("inf", false),
            ("01", false),
        ] {
            assert_eq!(
                matches!(field_value(text).0, Value::Number(_)),
                is_number,
                "{text}"
            );
        }
    }

    #[test]
    fn columns_are_as_wide_as_their_text() {
        let long = "x".repeat(100_000);
        let source = format!("Name,Note,n\nAlder Studio and Sons,{long},1\n");
        let book = read_csv(source.as_bytes(), "a.csv");
        let columns = &book.sheets[0].columns;
        assert_eq!(columns.len(), 2, "a short column keeps the usual width");
        assert!(columns[0].width.unwrap() > 15.0);
        assert!(columns[1].width.unwrap() <= 60.0);
    }

    #[test]
    fn other_encodings_are_read() {
        assert_eq!(decode(b"caf\xE9"), "café");
        assert_eq!(decode(b"\xFF\xFEa\0\xE9\0"), "aé");
        assert_eq!(decode(b"\x80 \x93a\x94 \x96\x81"), "€ “a” –\u{81}");
        for code in 0..=255 {
            assert_eq!(to_windows(from_windows(code)), Some(code));
        }
    }

    #[test]
    fn windows_text_stays_in_its_encoding() {
        let source = b"name,note\n\x80 5,\x93old\x94 \x96\nx,y\n";
        let set = |text: &str| changed(source, |s| s.cell_mut(2, 1).value = Value::text(text));
        assert_eq!(
            set("Crème – €"),
            b"name,note\n\x80 5,\x93old\x94 \x96\nx,Cr\xE8me \x96 \x80\n"
        );
        // Text it has no room for makes the file Unicode, with the old text intact.
        assert_eq!(
            String::from_utf8(set("→")).unwrap(),
            "name,note\n€ 5,“old” –\nx,→\n"
        );
    }

    fn changed(source: &[u8], change: impl FnOnce(&mut Sheet)) -> Vec<u8> {
        let mut book = read_csv(source, "a.csv");
        let mut sheet = book.sheets.remove(0);
        change(&mut sheet);
        rewrite_csv(source, "a.csv", &book, &sheet, &[])
    }

    #[test]
    fn rows_that_did_not_change_stay_as_they_were() {
        let source = b"sep=;\r\n\"a\";1.50;\r\n\r\n\"two\nlines\";\"x\"\"y\";3\r\nlast;007";
        assert_eq!(changed(source, |_| {}), source);
        let edited = changed(source, |s| {
            s.cell_mut(3, 2).value = Value::text("new; \"text\"")
        });
        let expected = b"sep=;\r\n\"a\";1.50;\r\n\r\n\"two\nlines\";\"x\"\"y\";3\r\nlast;007;\"new; \"\"text\"\"\"";
        assert_eq!(
            String::from_utf8(edited).unwrap(),
            String::from_utf8_lossy(expected)
        );
        for other in [
            &b"\xFF\xFEa\0,\0b\0\n\0"[..],
            b"caf\xE9,1\n",
            b"",
            b"a,b\rc,d\r",
            b"a,b\n,\n\n,",
            b"\n\n",
        ] {
            assert_eq!(changed(other, |_| {}), other);
        }
    }
}
