//! Reads comma, tab, semicolon, and pipe separated text.

use std::collections::HashMap;
use std::sync::Arc;

use cowork_protocol::spreadsheet_csv::{CsvDialect, read_csv_dialect, visit_rows};

use super::input::{Input, formatted_input, parse_input};
use super::measure::fitting_widths;
use super::model::{
    Area, ColumnSpan, DEFAULT_COLUMN_CHARS, FileKind, MAX_COLS, MAX_ROWS, Row, Sheet, Style, Value,
    Workbook,
};
use super::numfmt::{NumberFormat, full_precision};
use super::package::{from_windows, utf16_units};
use super::rows::{Block, Rows};
use super::xlsx::MAX_CELLS;

const ROWS_TO_FIT: u32 = 500;
/// Rows that are read as one piece of work.
const PIECE_ROWS: usize = 512;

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

pub fn dialect<'a>(text: &'a str, file_name: &str) -> CsvDialect<'a> {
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

/// A workbook around the rows of a text file.
pub fn finish_book(sheet: Sheet, styles: Vec<Style>) -> Workbook {
    let mut book = Workbook::new(FileKind::Csv);
    book.styles = styles;
    book.sheets.push(sheet);
    fit_columns(&mut book);
    book
}

/// The fields of a line as cells. Their style is the place in `formats` plus one, or zero.
fn field_row(fields: Vec<String>, formats: &mut Vec<String>) -> Row {
    let mut data = Row::default();
    let fields = fields.into_iter().enumerate();
    for (col, field) in fields.filter(|(_, f)| !f.is_empty()) {
        let cell = data.cell_mut(col as u32);
        let format;
        (cell.value, format) = field_value(&field);
        if let Some(format) = format {
            let known = formats.iter().position(|f| *f == format);
            cell.style = known.unwrap_or_else(|| {
                formats.push(format);
                formats.len() - 1
            }) as u32
                + 1;
        }
    }
    data.cells.shrink_to_fit();
    data
}

/// The style with a number format, added when it is new.
fn style_of(styles: &mut Vec<Style>, format: &str) -> u32 {
    let known = styles.iter().position(|s| *s.number_format == *format);
    known.unwrap_or_else(|| {
        styles.push(Style {
            number_format: format.into(),
            ..Style::default()
        });
        styles.len() - 1
    }) as u32
}

/// The file without column widths, which take most of the time and are not kept in it.
pub fn read_values(bytes: &[u8], file_name: &str) -> Workbook {
    let text = decode(bytes);
    let dialect = dialect(&text, file_name);
    let raw = raw_rows(dialect.content);
    let mut book = Workbook::new(FileKind::Csv);
    let mut sheet = Sheet {
        name: sheet_name(file_name),
        ..Sheet::default()
    };
    let rows = &raw[..raw.len().min(MAX_ROWS as usize)];
    sheet.truncated = rows.len() < raw.len();
    let pieces: Vec<_> = rows.chunks(PIECE_ROWS).enumerate().collect();
    crate::progress::expect(rows.len() as u64);
    let read = crate::parallel::map(&pieces, |(i, lines)| {
        // Whoever stops this gets the reason in the end.
        if crate::progress::add(lines.len()).is_err() {
            return ReadPiece::default();
        }
        read_piece(lines, (i * PIECE_ROWS) as u32, dialect.delimiter)
    });
    let mut count = 0;
    let mut blocks = Vec::with_capacity(read.len());
    for piece in read {
        sheet.truncated |= piece.is_cut || count > MAX_CELLS;
        if count > MAX_CELLS {
            break;
        }
        count += piece.cells();
        blocks.extend(piece.finish(&mut book.styles));
    }
    sheet.rows = Rows::from_blocks(blocks);
    if sheet.truncated {
        book.notes
            .push("The file is too large, so its end was not read. Split it into smaller files to see and change all of it.".into());
    }
    book.sheets.push(sheet);
    book
}

/// The text of each row. A line break inside quotes does not end a row.
pub fn raw_rows(content: &str) -> Vec<&str> {
    let mut rows = Vec::new();
    let bytes = content.as_bytes();
    let (mut start, mut from, mut is_quoted) = (0, 0, false);
    while let Some(at) = memchr::memchr3(b'"', b'\n', b'\r', &bytes[from..]) {
        let at = from + at;
        from = at + 1;
        if bytes[at] == b'"' {
            if is_quoted && bytes.get(from) == Some(&b'"') {
                from += 1;
            } else {
                is_quoted = !is_quoted;
            }
        } else if !is_quoted {
            rows.push(&content[start..at]);
            if bytes[at] == b'\r' && bytes.get(from) == Some(&b'\n') {
                from += 1;
            }
            start = from;
        }
    }
    if start < content.len() {
        rows.push(&content[start..]);
    }
    rows
}

/// Rows of a text file with their values, before the styles have their final numbers.
#[derive(Default)]
pub struct ReadPiece {
    rows: Vec<(u32, Row)>,
    formats: Vec<String>,
    /// Whether a row has more columns than a sheet.
    is_cut: bool,
}

pub fn read_piece(lines: &[&str], first: u32, delimiter: char) -> ReadPiece {
    let mut piece = ReadPiece {
        rows: Vec::with_capacity(lines.len()),
        formats: Vec::new(),
        is_cut: false,
    };
    for (row, line) in (first..).zip(lines) {
        visit_rows(line, delimiter, MAX_COLS as usize, |fields, columns| {
            piece.is_cut |= columns > MAX_COLS as usize;
            let data = field_row(fields, &mut piece.formats);
            if !data.cells.is_empty() {
                piece.rows.push((row, data));
            }
        });
    }
    piece
}

impl ReadPiece {
    fn cells(&self) -> usize {
        self.rows.iter().map(|r| r.1.cells.len()).sum()
    }

    /// Adds the styles that are missing.
    pub fn finish(mut self, styles: &mut Vec<Style>) -> Option<Arc<Block>> {
        let known: Vec<u32> = self.formats.iter().map(|f| style_of(styles, f)).collect();
        for (_, cell) in self.rows.iter_mut().flat_map(|r| &mut r.1.cells) {
            if cell.style > 0 {
                cell.style = known[cell.style as usize - 1];
            }
        }
        Block::new(self.rows).map(Arc::new)
    }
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
            level: 0,
            collapsed: false,
            style: None,
        })
        .collect();
}

/// A file name as a sheet name, which has fewer characters to choose from.
pub fn sheet_name(file_name: &str) -> String {
    let stem = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    let stem = stem.rsplit_once('.').map_or(stem, |s| s.0);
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

/// The fields of a row up to the last one with something in it.
fn row_fields(book: &Workbook, sheet: &Sheet, row: u32, exact: bool) -> Vec<String> {
    let cells = sheet.rows.get(row).map_or(&[][..], |r| &r.cells);
    let last = cells.iter().rfind(|c| c.1.has_content());
    (0..last.map_or(0, |c| c.0 + 1))
        .map(|col| cell_text(book, sheet, row, col, exact))
        .collect()
}

fn write_fields(mut fields: Vec<String>, cols: usize, delimiter: char, out: &mut String) {
    fields.resize(cols, String::new());
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            out.push(delimiter);
        }
        out.push_str(&quote(field, delimiter));
    }
}

/// Writes a row without rounding its values. A row in `known` is written as it is there.
pub fn encode_row(
    book: &Workbook,
    sheet: &Sheet,
    row: u32,
    cols: usize,
    delimiter: char,
    known: &HashMap<Vec<String>, &str>,
    out: &mut String,
) {
    let fields = row_fields(book, sheet, row, true);
    match known.get(&fields) {
        Some(raw) => out.push_str(raw),
        None => write_fields(fields, cols, delimiter, out),
    }
}

/// A sheet as a new file, with values as they are shown, or with `exact` without rounding them.
pub fn write_csv(book: &Workbook, sheet: &Sheet, file_name: &str, exact: bool) -> Vec<u8> {
    let delimiter = if file_name.to_ascii_lowercase().ends_with(".tsv") {
        '\t'
    } else {
        ','
    };
    let used = sheet.used_area();
    let (rows, cols) = used.map_or((0, 0), |a| (a.bottom + 1, a.right as usize + 1));
    let mut out = String::new();
    for row in 0..rows {
        let fields = row_fields(book, sheet, row, exact);
        write_fields(fields, cols, delimiter, &mut out);
        out.push('\n');
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::super::package::to_windows;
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
        assert!(sheet.rows.get(1).is_none());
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
}
