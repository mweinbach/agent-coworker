//! Reads comma, tab, semicolon, and pipe separated text.

use cowork_protocol::spreadsheet_csv::{read_csv_dialect, visit_rows};

use super::model::{FileKind, MAX_COLS, MAX_ROWS, Row, Sheet, Value, Workbook};
use super::xlsx::MAX_CELLS;

/// Text files come in many encodings. The usual ones are told apart by their first bytes, and
/// anything that is not Unicode is read as Western European.
pub fn decode(bytes: &[u8]) -> String {
    let wide = |read: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| read([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, ..] => wide(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => wide(u16::from_be_bytes),
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => bytes.iter().map(|b| char::from(*b)).collect(),
        },
    }
}

/// The value a field stands for. Only plain numbers count, so that codes such as `007` and
/// `1-2` stay as they are.
pub fn field_value(text: &str) -> Value {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let is_code = digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.");
    let is_plain = digits.starts_with(|c: char| c.is_ascii_digit())
        && digits.len() <= 24
        && digits
            .bytes()
            .all(|b| b.is_ascii_digit() || b"eE+-.".contains(&b))
        && digits.bytes().filter(u8::is_ascii_digit).count() <= 15;
    match text.parse::<f64>() {
        Ok(v) if is_plain && !is_code && v.is_finite() => Value::Number(v),
        _ => Value::text(text),
    }
}

pub fn read_csv(bytes: &[u8], file_name: &str) -> Workbook {
    let text = decode(bytes);
    let dialect = read_csv_dialect(&text);
    let is_tsv = file_name.to_ascii_lowercase().ends_with(".tsv");
    let delimiter = if is_tsv && dialect.preamble.is_empty() {
        '\t'
    } else {
        dialect.delimiter
    };
    let mut book = Workbook::new(FileKind::Csv);
    let stem = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    let mut sheet = Sheet {
        name: stem.rsplit_once('.').map_or(stem, |s| s.0).to_owned(),
        ..Sheet::default()
    };
    let mut row = 0u32;
    let mut count = 0usize;
    visit_rows(
        dialect.content,
        delimiter,
        MAX_COLS as usize,
        |fields, columns| {
            sheet.truncated |= columns > MAX_COLS as usize || row >= MAX_ROWS || count > MAX_CELLS;
            if row >= MAX_ROWS || count > MAX_CELLS {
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
                cell.value = field_value(&field);
                if let Value::Number(v) = cell.value
                    && super::numfmt::general(v) != field
                {
                    cell.extra_mut().shown = Some(field);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_recognized_and_shown_as_written() {
        let book = read_csv(
            b"\xEF\xBB\xBFname;n\r\n\r\nAda;1.50\r\n007;\"a;\"\"b\"\"\"",
            "dir/People.csv",
        );
        let sheet = &book.sheets[0];
        assert_eq!(sheet.name, "People");
        let cell = |r, c| sheet.cell(r, c).unwrap();
        assert_eq!(
            (cell(2, 1).value.clone(), book.shown(cell(2, 1)).text),
            (Value::Number(1.5), "1.50".into())
        );
        assert_eq!(cell(3, 0).value, Value::text("007"));
        assert_eq!(cell(3, 1).value, Value::text("a;\"b\""));
        assert!(!sheet.rows.contains_key(&1));
        for (text, is_number) in [
            ("12", true),
            ("-0.5", true),
            ("1e3", true),
            ("1-2", false),
            ("+1", false),
            ("1,5", false),
            ("12345678901234567", false),
            ("inf", false),
        ] {
            assert_eq!(
                matches!(field_value(text), Value::Number(_)),
                is_number,
                "{text}"
            );
        }
    }

    #[test]
    fn other_encodings_are_read() {
        assert_eq!(decode(b"caf\xE9"), "café");
        assert_eq!(decode(b"\xFF\xFEa\0\xE9\0"), "aé");
    }
}
