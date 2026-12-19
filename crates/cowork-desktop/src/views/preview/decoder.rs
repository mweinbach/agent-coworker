//! Bounded spreadsheet preview decoder for `.xlsx`, `.xlsm`, `.xls`, `.xlsb`, `.ods`, and `.csv`.
//!
//! File bytes must be supplied by `native::file_preview_read` after workspace path-boundary,
//! canonical identity, and `O_NOFOLLOW` checks.

use std::io::{Cursor, Read};
use std::path::Path;

use calamine::{
    Data, ExcelDateTime, Ods, Range, Reader, Sheets, Xls, Xlsb, Xlsx, open_workbook_auto_from_rs,
    open_workbook_from_rs,
};

use super::state::{
    MAX_PREVIEW_CELLS, MAX_PREVIEW_COLS, MAX_PREVIEW_ROWS, MAX_SHEET_TABS, SpreadsheetCellAlign,
    SpreadsheetPreviewData, SpreadsheetSheetData,
};

const MIN_DATA_COL_WIDTH: usize = 84;
const MAX_DATA_COL_WIDTH: usize = 240;
const MAX_ZIP_ENTRIES: usize = 4096;
const MAX_ZIP_ENTRY_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SHEET_XML_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ZIP_EXPANSION_RATIO: u64 = 100;
const MIN_ZIP_RATIO_CHECK_BYTES: u64 = 64 * 1024;
const SHEET_BUF_INITIAL_CAP: usize = 64 * 1024;
const MAX_SHEET_BOUNDING_CELLS: u64 = 1_000_000;

/// Decodes bounded bytes from an authorized spreadsheet file into [`SpreadsheetPreviewData`].
pub fn decode_spreadsheet_preview(
    safe_path: &Path,
    bytes: &[u8],
    byte_truncated: bool,
) -> Result<SpreadsheetPreviewData, String> {
    let ext = safe_path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    if ext == "csv" {
        return decode_csv_preview(safe_path, bytes, byte_truncated);
    }

    if byte_truncated {
        return Err(
            "Spreadsheet exceeds the 15 MiB inline preview limit. Open it in your default app instead."
                .to_string(),
        );
    }

    let mut workbook = open_workbook_for_extension(&ext, bytes)?;
    let sheet_names = workbook.sheet_names();
    let total_sheets = sheet_names.len();
    let sheets_truncated = total_sheets > MAX_SHEET_TABS;

    let mut sheets = Vec::with_capacity(total_sheets.min(MAX_SHEET_TABS));
    for name in sheet_names.into_iter().take(MAX_SHEET_TABS) {
        let range = workbook.worksheet_range(&name).map_err(|err| {
            format!(
                "Unable to preview sheet \"{name}\" ({err}). Open it in your default app instead."
            )
        })?;
        let mut sheet = extract_calamine_sheet(name, &range);
        if ext == "xlsx"
            && let Ok(formulas) = workbook.worksheet_formula(&sheet.name)
        {
            for r in sheet.start_row..sheet.start_row + sheet.rows.len() {
                for c in sheet.start_col..sheet.start_col + sheet.headers.len() {
                    if let Some(formula) = formulas
                        .get_value((r as u32, c as u32))
                        .filter(|f| !f.is_empty())
                    {
                        let address = format!("{}{}", excel_column_name(c), r + 1);
                        sheet.raw_inputs.insert(address, format!("={formula}"));
                    }
                }
            }
        }
        sheets.push(sheet);
    }

    let format = match ext.as_str() {
        "xlsx" | "xlsm" | "xlam" => ext.to_ascii_uppercase(),
        "xls" | "xla" => "XLS".to_string(),
        "xlsb" => "XLSB".to_string(),
        "ods" => "ODS".to_string(),
        _ => "XLSX".to_string(),
    };

    Ok(SpreadsheetPreviewData {
        file_version: None,
        format,
        sheets,
        total_sheets,
        sheets_truncated,
        max_rows_cap: MAX_PREVIEW_ROWS,
        max_cols_cap: MAX_PREVIEW_COLS,
        max_cells_cap: MAX_PREVIEW_CELLS,
    })
}

fn open_workbook_for_extension<'a>(
    ext: &str,
    bytes: &'a [u8],
) -> Result<Sheets<Cursor<&'a [u8]>>, String> {
    if matches!(ext, "xlsx" | "xlsm" | "xlam" | "xlsb" | "ods")
        || (!matches!(ext, "xls" | "xla") && is_zip_magic(bytes))
    {
        validate_spreadsheet_zip(ext, bytes)?;
    }

    let cur = Cursor::new(bytes);
    let opened = match ext {
        "xls" | "xla" => open_workbook_from_rs::<Xls<_>, _>(cur)
            .map(Sheets::Xls)
            .map_err(|e| e.to_string()),
        "xlsx" | "xlsm" | "xlam" => open_workbook_from_rs::<Xlsx<_>, _>(cur)
            .map(Sheets::Xlsx)
            .map_err(|e| e.to_string()),
        "xlsb" => open_workbook_from_rs::<Xlsb<_>, _>(cur)
            .map(Sheets::Xlsb)
            .map_err(|e| e.to_string()),
        "ods" => open_workbook_from_rs::<Ods<_>, _>(cur)
            .map(Sheets::Ods)
            .map_err(|e| e.to_string()),
        _ => open_workbook_auto_from_rs(cur).map_err(|e| e.to_string()),
    };

    opened.map_err(|err| {
        format!("Unable to preview spreadsheet ({err}). Open it in your default app instead.")
    })
}

fn is_zip_magic(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(..4),
        Some(b"PK\x03\x04" | b"PK\x05\x06" | b"PK\x07\x08")
    )
}

fn is_worksheet_xml_part(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("xl/worksheets/") && lower.ends_with(".xml")
}

fn check_zip_ratio(compressed: u64, uncompressed: u64) -> Result<(), String> {
    if uncompressed == 0 {
        return Ok(());
    }
    if compressed == 0 {
        return Err(
            "Unable to preview spreadsheet (invalid zero-length compressed archive entry). Open it in your default app instead."
                .to_string(),
        );
    }
    if uncompressed > MIN_ZIP_RATIO_CHECK_BYTES
        && uncompressed > compressed.saturating_mul(MAX_ZIP_EXPANSION_RATIO)
    {
        return Err(
            "Spreadsheet archive exceeds the maximum compression ratio for inline preview. Open it in your default app instead."
                .to_string(),
        );
    }
    Ok(())
}

fn validate_spreadsheet_zip(ext: &str, bytes: &[u8]) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|err| {
        format!("Unable to preview spreadsheet ({err}). Open it in your default app instead.")
    })?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(
            "Spreadsheet archive has too many entries for inline preview. Open it in your default app instead."
                .to_string(),
        );
    }
    let check_sheet_dimensions = matches!(ext, "xlsx" | "xlsm" | "xlam")
        || (!matches!(ext, "xls" | "xla" | "xlsb" | "ods") && is_zip_magic(bytes));
    let mut total_uncompressed: u64 = 0;
    let mut scratch = [0u8; 8192];

    for idx in 0..archive.len() {
        let entry = archive.by_index(idx).map_err(|err| {
            format!("Unable to preview spreadsheet ({err}). Open it in your default app instead.")
        })?;
        let name = entry
            .name()
            .map_err(|err| {
                format!(
                    "Unable to preview spreadsheet ({err}). Open it in your default app instead."
                )
            })?
            .into_owned();
        if entry.is_dir() || name.ends_with('/') {
            continue;
        }
        let is_sheet_xml = check_sheet_dimensions && is_worksheet_xml_part(&name);
        let entry_limit = if is_sheet_xml {
            MAX_SHEET_XML_BYTES
        } else {
            MAX_ZIP_ENTRY_BYTES
        };
        let compressed = entry.compressed_size();
        let declared = entry.size();
        if declared > entry_limit {
            return Err(
                "Spreadsheet part exceeds the inline preview size limit. Open it in your default app instead."
                    .to_string(),
            );
        }
        check_zip_ratio(compressed, declared)?;
        if total_uncompressed.saturating_add(declared) > MAX_ZIP_UNCOMPRESSED_BYTES {
            return Err(
                "Spreadsheet exceeds the uncompressed inline preview limit. Open it in your default app instead."
                    .to_string(),
            );
        }
        let remaining = MAX_ZIP_UNCOMPRESSED_BYTES - total_uncompressed;
        let read_cap = entry_limit.min(remaining);
        let mut sheet_buf = if is_sheet_xml {
            Vec::with_capacity((declared as usize).min(SHEET_BUF_INITIAL_CAP))
        } else {
            Vec::new()
        };
        let mut actual: u64 = 0;
        let mut limited = entry.take(read_cap + 1);
        loop {
            let n = limited.read(&mut scratch).map_err(|err| {
                format!(
                    "Unable to preview spreadsheet ({err}). Open it in your default app instead."
                )
            })?;
            if n == 0 {
                break;
            }
            actual = actual.saturating_add(n as u64);
            if actual > read_cap {
                return Err(
                    "Spreadsheet exceeds the uncompressed inline preview limit. Open it in your default app instead."
                        .to_string(),
                );
            }
            if is_sheet_xml {
                sheet_buf.extend_from_slice(&scratch[..n]);
            }
        }
        check_zip_ratio(compressed, actual)?;
        total_uncompressed = total_uncompressed.saturating_add(actual);
        if is_sheet_xml {
            check_worksheet_xml_bounds(&sheet_buf)?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct SheetBounds {
    min_row: u64,
    max_row: u64,
    min_col: u64,
    max_col: u64,
    has_cell: bool,
}

impl SheetBounds {
    fn include(&mut self, row: u64, col: u64) -> Result<(), String> {
        if !self.has_cell {
            self.min_row = row;
            self.max_row = row;
            self.min_col = col;
            self.max_col = col;
            self.has_cell = true;
            return Ok(());
        }
        self.min_row = self.min_row.min(row);
        self.max_row = self.max_row.max(row);
        self.min_col = self.min_col.min(col);
        self.max_col = self.max_col.max(col);
        let rows = u128::from(self.max_row - self.min_row) + 1;
        let cols = u128::from(self.max_col - self.min_col) + 1;
        if rows.saturating_mul(cols) > u128::from(MAX_SHEET_BOUNDING_CELLS) {
            return Err(
                "Spreadsheet sheet dimensions exceed the inline preview limit. Open it in your default app instead."
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// Quote-aware streaming scan over bounded worksheet XML bytes checking actual bounding-box
/// dimensions across `<c r="...">` (falling back to `<row r="...">` and sequential columns when
/// `<c>` omits `r`) plus `<dimension ref="...">`, since `calamine` ignores `<dimension>` when
/// materializing sparse ranges.
fn check_worksheet_xml_bounds(xml: &[u8]) -> Result<(), String> {
    let mut bounds = SheetBounds::default();
    let mut current_row: u64 = 0;
    let mut next_col: u64 = 1;
    let mut i = 0;

    while i < xml.len() {
        let Some(rel) = xml[i..].iter().position(|&b| b == b'<') else {
            break;
        };
        i += rel + 1;
        if i >= xml.len() {
            break;
        }
        if xml[i..].starts_with(b"!--") {
            i += 3;
            let Some(end) = xml[i..].windows(3).position(|w| w == b"-->") else {
                break;
            };
            i += end + 3;
            continue;
        }
        if xml[i..].starts_with(b"![CDATA[") {
            i += 8;
            let Some(end) = xml[i..].windows(3).position(|w| w == b"]]>") else {
                break;
            };
            i += end + 3;
            continue;
        }
        if xml[i] == b'?' {
            i += 1;
            let Some(end) = xml[i..].windows(2).position(|w| w == b"?>") else {
                break;
            };
            i += end + 2;
            continue;
        }
        if xml[i] == b'!' {
            i = skip_xml_declaration(xml, i + 1);
            continue;
        }
        if xml[i] == b'/' {
            i = skip_xml_tag_body(xml, i + 1);
            continue;
        }

        let name_start = i;
        while i < xml.len() && !xml[i].is_ascii_whitespace() && xml[i] != b'/' && xml[i] != b'>' {
            i += 1;
        }
        let raw_name = &xml[name_start..i];
        let local_name = raw_name.rsplit(|&b| b == b':').next().unwrap_or(raw_name);

        if local_name.eq_ignore_ascii_case(b"c") {
            let (next_i, r_attr) = read_xml_tag_attr(xml, i, b"r");
            i = next_i;
            if let Some((row, col)) = r_attr
                .and_then(|v| std::str::from_utf8(v).ok())
                .and_then(parse_cell_ref)
            {
                bounds.include(row, col)?;
                next_col = col.saturating_add(1);
            } else if current_row > 0 {
                bounds.include(current_row, next_col)?;
                next_col = next_col.saturating_add(1);
            }
        } else if local_name.eq_ignore_ascii_case(b"row") {
            let (next_i, r_attr) = read_xml_tag_attr(xml, i, b"r");
            i = next_i;
            if let Some(row) = r_attr
                .and_then(|v| std::str::from_utf8(v).ok())
                .and_then(parse_row_number)
            {
                current_row = row;
            } else {
                current_row = current_row.saturating_add(1);
            }
            next_col = 1;
        } else if local_name.eq_ignore_ascii_case(b"dimension") {
            let (next_i, ref_attr) = read_xml_tag_attr(xml, i, b"ref");
            i = next_i;
            if let Some(((r0, c0), (r1, c1))) = ref_attr
                .and_then(|v| std::str::from_utf8(v).ok())
                .and_then(parse_dimension_bounds)
            {
                bounds.include(r0, c0)?;
                bounds.include(r1, c1)?;
            }
        } else {
            i = skip_xml_tag_body(xml, i);
        }
    }
    Ok(())
}

fn skip_xml_declaration(xml: &[u8], mut i: usize) -> usize {
    let mut quote: Option<u8> = None;
    let mut bracket_depth: usize = 0;
    while i < xml.len() {
        let b = xml[i];
        i += 1;
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'[' => bracket_depth = bracket_depth.saturating_add(1),
                b']' => bracket_depth = bracket_depth.saturating_sub(1),
                b'>' if bracket_depth == 0 => break,
                _ => {}
            }
        }
    }
    i
}

fn skip_xml_tag_body(xml: &[u8], mut i: usize) -> usize {
    let mut quote: Option<u8> = None;
    while i < xml.len() {
        let b = xml[i];
        i += 1;
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            break;
        }
    }
    i
}

fn read_xml_tag_attr<'a>(xml: &'a [u8], mut i: usize, target: &[u8]) -> (usize, Option<&'a [u8]>) {
    let mut found = None;
    while i < xml.len() {
        while i < xml.len() && xml[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= xml.len() {
            break;
        }
        let b = xml[i];
        if b == b'>' {
            i += 1;
            break;
        }
        if b == b'/' || b == b'=' {
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            i += 1;
            while i < xml.len() && xml[i] != b {
                i += 1;
            }
            if i < xml.len() {
                i += 1;
            }
            continue;
        }
        let name_start = i;
        while i < xml.len()
            && !xml[i].is_ascii_whitespace()
            && !matches!(xml[i], b'=' | b'/' | b'>' | b'"' | b'\'')
        {
            i += 1;
        }
        let name = &xml[name_start..i];
        while i < xml.len() && xml[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= xml.len() || xml[i] != b'=' {
            continue;
        }
        i += 1;
        while i < xml.len() && xml[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= xml.len() {
            break;
        }
        if xml[i] == b'"' || xml[i] == b'\'' {
            let q = xml[i];
            i += 1;
            let val_start = i;
            while i < xml.len() && xml[i] != q {
                i += 1;
            }
            if found.is_none() && name == target {
                found = Some(&xml[val_start..i]);
            }
            if i < xml.len() {
                i += 1;
            }
        } else {
            while i < xml.len() && !xml[i].is_ascii_whitespace() && !matches!(xml[i], b'/' | b'>') {
                i += 1;
            }
        }
    }
    (i, found)
}

fn parse_row_number(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let row = s.parse::<u64>().unwrap_or(u64::MAX);
    (row > 0).then_some(row)
}

fn parse_cell_ref(raw: &str) -> Option<(u64, u64)> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    let mut i = 0;
    if bytes.get(i) == Some(&b'$') {
        i += 1;
    }
    let col_start = i;
    let mut col: u64 = 0;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        let digit = u64::from(bytes[i].to_ascii_uppercase() - b'A' + 1);
        col = col.saturating_mul(26).saturating_add(digit);
        i += 1;
    }
    if i == col_start {
        return None;
    }
    if bytes.get(i) == Some(&b'$') {
        i += 1;
    }
    let row_str = &s[i..];
    if row_str.is_empty() || !row_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let row = row_str.parse::<u64>().unwrap_or(u64::MAX);
    if row == 0 {
        return None;
    }
    Some((row, col))
}

fn parse_dimension_bounds(dim_ref: &str) -> Option<((u64, u64), (u64, u64))> {
    let trimmed = dim_ref.trim();
    let (start_str, end_str) = trimmed.split_once(':').unwrap_or((trimmed, trimmed));
    let (r0, c0) = parse_cell_ref(start_str)?;
    let (r1, c1) = parse_cell_ref(end_str)?;
    if r1 < r0 || c1 < c0 {
        return None;
    }
    Some(((r0, c0), (r1, c1)))
}

#[cfg(test)]
fn parse_dimension_cell_count(dim_ref: &str) -> Option<u64> {
    let ((r0, c0), (r1, c1)) = parse_dimension_bounds(dim_ref)?;
    let rows = (r1 - r0).saturating_add(1);
    let cols = (c1 - c0).saturating_add(1);
    Some(rows.saturating_mul(cols))
}

fn decode_csv_preview(
    safe_path: &Path,
    bytes: &[u8],
    byte_truncated: bool,
) -> Result<SpreadsheetPreviewData, String> {
    if bytes.contains(&0) {
        return Err(
            "CSV file contains binary data and cannot be previewed as a table. Open it in your default app instead."
                .to_string(),
        );
    }

    let utf8 = decode_utf8_prefix_for_csv(bytes, byte_truncated)?;
    let trimmed_bom = utf8.strip_prefix('\u{FEFF}').unwrap_or(utf8);
    let csv_text = if byte_truncated && !trimmed_bom.ends_with('\n') {
        match trimmed_bom.rfind('\n') {
            Some(idx) => &trimmed_bom[..=idx],
            None => trimmed_bom,
        }
    } else {
        trimmed_bom
    };

    let dialect = cowork_protocol::spreadsheet_csv::read_csv_dialect(csv_text);
    let mut parsed_rows: Vec<Vec<String>> = Vec::new();
    let mut total_rows: usize = 0;
    let mut total_cols: usize = 0;
    let mut raw_values = std::collections::BTreeMap::new();
    cowork_protocol::spreadsheet_csv::visit_rows(
        dialect.content,
        dialect.delimiter,
        MAX_PREVIEW_COLS,
        |mut row, columns| {
            total_rows += 1;
            total_cols = total_cols.max(columns);
            let capped_cols = total_cols.clamp(1, MAX_PREVIEW_COLS);
            let max_kept_rows = MAX_PREVIEW_ROWS.min(MAX_PREVIEW_CELLS / capped_cols).max(1);
            if parsed_rows.len() < max_kept_rows {
                for (c, val) in row.iter_mut().enumerate() {
                    if val.contains(['\r', '\n', '\t']) {
                        let display = normalize_cell_whitespace(val);
                        raw_values.insert(
                            format!("{}{}", excel_column_name(c), total_rows),
                            std::mem::replace(val, display),
                        );
                    }
                }
                parsed_rows.push(row);
            }
        },
    );
    let col_count = total_cols.min(MAX_PREVIEW_COLS);
    let row_cap = MAX_PREVIEW_ROWS
        .min(MAX_PREVIEW_CELLS / col_count.max(1))
        .max(1);
    if parsed_rows.len() > row_cap {
        parsed_rows.truncate(row_cap);
    }
    for row_vals in &mut parsed_rows {
        row_vals.truncate(col_count);
        if row_vals.len() < col_count {
            row_vals.resize(col_count, String::new());
        }
    }

    let headers: Vec<String> = (0..col_count).map(excel_column_name).collect();
    let (col_alignments, col_widths) =
        compute_sheet_metrics(&headers, &parsed_rows, |_r, _c, val| {
            looks_numeric_text(val)
        });
    let rows_truncated = byte_truncated || total_rows > parsed_rows.len();
    let cols_truncated = total_cols > col_count;
    let cells_truncated = total_rows > parsed_rows.len() && parsed_rows.len() < MAX_PREVIEW_ROWS;

    let sheet_name = safe_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Sheet1")
        .to_string();

    Ok(SpreadsheetPreviewData {
        file_version: None,
        format: "CSV".to_string(),
        sheets: vec![SpreadsheetSheetData {
            raw_inputs: raw_values,
            name: sheet_name,
            headers,
            rows: parsed_rows,
            col_alignments,
            col_widths,
            total_rows,
            total_cols,
            start_row: 0,
            start_col: 0,
            rows_truncated,
            cols_truncated,
            cells_truncated,
        }],
        total_sheets: 1,
        sheets_truncated: false,
        max_rows_cap: MAX_PREVIEW_ROWS,
        max_cols_cap: MAX_PREVIEW_COLS,
        max_cells_cap: MAX_PREVIEW_CELLS,
    })
}

fn decode_utf8_prefix_for_csv(bytes: &[u8], byte_truncated: bool) -> Result<&str, String> {
    match std::str::from_utf8(bytes) {
        Ok(s) => Ok(s),
        Err(err) if byte_truncated && err.error_len().is_none() && err.valid_up_to() > 0 => {
            std::str::from_utf8(&bytes[..err.valid_up_to()])
                .map_err(|_| "CSV file is not valid UTF-8.".to_string())
        }
        Err(_) => Err(
            "CSV file is not valid UTF-8 and cannot be previewed inline. Open it in your default app instead."
                .to_string(),
        ),
    }
}

fn extract_calamine_sheet(name: String, range: &Range<Data>) -> SpreadsheetSheetData {
    let (Some((sr_u32, sc_u32)), Some((er_u32, ec_u32))) = (range.start(), range.end()) else {
        return SpreadsheetSheetData {
            name,
            ..Default::default()
        };
    };

    let sr = sr_u32 as usize;
    let sc = sc_u32 as usize;
    let er = er_u32 as usize;
    let ec = ec_u32 as usize;

    // Anchor near A1 when leading empty margin is modest so row/column coords match Excel.
    let start_row = if sr <= 20 { 0 } else { sr };
    let start_col = if sc <= 10 { 0 } else { sc };

    let total_rows = er.saturating_sub(start_row) + 1;
    let total_cols = ec.saturating_sub(start_col) + 1;
    let col_count = total_cols.min(MAX_PREVIEW_COLS);
    let max_rows = MAX_PREVIEW_ROWS
        .min(MAX_PREVIEW_CELLS / col_count.max(1))
        .max(1);
    let row_count = total_rows.min(max_rows);

    let headers: Vec<String> = (0..col_count)
        .map(|c| excel_column_name(start_col + c))
        .collect();

    let mut rows = Vec::with_capacity(row_count);
    let mut cell_numeric = Vec::with_capacity(row_count);
    for r in 0..row_count {
        let abs_r = (start_row + r) as u32;
        let mut row_vals = Vec::with_capacity(col_count);
        let mut row_nums = Vec::with_capacity(col_count);
        for c in 0..col_count {
            let abs_c = (start_col + c) as u32;
            let cell = range.get_value((abs_r, abs_c));
            row_vals.push(cell.map(format_calamine_cell).unwrap_or_default());
            row_nums.push(cell.is_some_and(is_calamine_numeric));
        }
        rows.push(row_vals);
        cell_numeric.push(row_nums);
    }

    let (col_alignments, col_widths) = compute_sheet_metrics(&headers, &rows, |r, c, _val| {
        cell_numeric
            .get(r)
            .and_then(|row_nums| row_nums.get(c))
            .copied()
            .unwrap_or(false)
    });

    SpreadsheetSheetData {
        raw_inputs: Default::default(),
        name,
        headers,
        rows,
        col_alignments,
        col_widths,
        total_rows,
        total_cols,
        start_row,
        start_col,
        rows_truncated: total_rows > row_count,
        cols_truncated: total_cols > col_count,
        cells_truncated: total_rows > row_count && row_count < MAX_PREVIEW_ROWS,
    }
}

fn compute_sheet_metrics(
    headers: &[String],
    rows: &[Vec<String>],
    is_numeric: impl Fn(usize, usize, &str) -> bool,
) -> (Vec<SpreadsheetCellAlign>, Vec<u16>) {
    let col_count = headers.len();
    let mut seen_non_empty_after_header = vec![false; col_count];
    let mut all_numeric_after_header = vec![true; col_count];
    let mut first_row_non_empty = vec![false; col_count];
    let mut first_row_numeric = vec![false; col_count];
    let mut max_chars: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();

    for (r, row_vals) in rows.iter().enumerate() {
        for c in 0..col_count {
            let val = row_vals.get(c).map(String::as_str).unwrap_or("");
            let char_len = val.chars().count();
            if char_len > max_chars[c] {
                max_chars[c] = char_len.min(36);
            }
            if !val.is_empty() {
                let numeric = is_numeric(r, c, val);
                if r == 0 {
                    first_row_non_empty[c] = true;
                    first_row_numeric[c] = numeric;
                } else {
                    seen_non_empty_after_header[c] = true;
                    if !numeric {
                        all_numeric_after_header[c] = false;
                    }
                }
            }
        }
    }

    let aligns = (0..col_count)
        .map(|c| {
            let numeric = if seen_non_empty_after_header[c] {
                all_numeric_after_header[c]
            } else {
                first_row_non_empty[c] && first_row_numeric[c]
            };
            if numeric {
                SpreadsheetCellAlign::Right
            } else {
                SpreadsheetCellAlign::Left
            }
        })
        .collect();

    let widths = max_chars
        .into_iter()
        .map(|chars| (chars * 8 + 26).clamp(MIN_DATA_COL_WIDTH, MAX_DATA_COL_WIDTH) as u16)
        .collect();

    (aligns, widths)
}

/// Returns true if a trimmed cell string represents a number, currency figure, or percentage.
///
/// Zero-allocation on the fast path (all ASCII strings up to 64 bytes, with or without commas).
/// Rejects double-signed inputs (`"+-100"`) and malformed comma grouping (`"1,,000"`).
pub(crate) fn looks_numeric_text(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let (had_leading_sign, without_sign) = match trimmed.strip_prefix(['+', '-']) {
        Some(rest) => (true, rest.trim_start()),
        None => (false, trimmed),
    };
    let (had_currency, without_currency) = match without_sign.strip_prefix(['$', '€', '£', '¥'])
    {
        Some(rest) => (true, rest.trim_start()),
        None => (false, without_sign),
    };
    let clean = if !had_leading_sign && had_currency {
        without_currency
            .strip_prefix(['+', '-'])
            .unwrap_or(without_currency)
    } else {
        without_currency
    };
    let clean = clean.strip_suffix('%').unwrap_or(clean).trim();
    if clean.is_empty() || !clean.is_ascii() {
        return false;
    }
    let bytes = clean.as_bytes();
    if matches!(bytes[0], b'+' | b'-') {
        return false;
    }
    if !bytes.contains(&b',') {
        return clean.parse::<f64>().is_ok_and(f64::is_finite);
    }
    let split_idx = bytes
        .iter()
        .position(|&b| matches!(b, b'.' | b'e' | b'E'))
        .unwrap_or(bytes.len());
    let (int_bytes, rest_bytes) = bytes.split_at(split_idx);
    if rest_bytes.contains(&b',') {
        return false;
    }
    for (group_idx, group) in int_bytes.split(|&b| b == b',').enumerate() {
        if group.is_empty() || !group.iter().all(u8::is_ascii_digit) {
            return false;
        }
        if group_idx == 0 {
            if group.len() > 3 {
                return false;
            }
        } else if group.len() != 3 {
            return false;
        }
    }
    if bytes.len() <= 64 {
        let mut buf = [0u8; 64];
        let mut n = 0usize;
        for &b in bytes {
            if b != b',' {
                buf[n] = b;
                n += 1;
            }
        }
        return std::str::from_utf8(&buf[..n])
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .is_some_and(f64::is_finite);
    }
    let normalized = clean.replace(',', "");
    normalized.parse::<f64>().is_ok_and(f64::is_finite)
}

fn is_calamine_numeric(cell: &Data) -> bool {
    matches!(cell, Data::Int(_) | Data::Float(_))
}

fn format_calamine_cell(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => normalize_cell_whitespace(s),
        Data::Int(v) => v.to_string(),
        Data::Float(v) => format_float_cell(*v),
        Data::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Data::DateTime(dt) => format_excel_datetime(dt),
        Data::DateTimeIso(s) | Data::DurationIso(s) => normalize_cell_whitespace(s),
        Data::Error(err) => err.to_string(),
    }
}

fn format_float_cell(v: f64) -> String {
    if !v.is_finite() {
        return v.to_string();
    }
    if v == 0.0 {
        return "0".to_string();
    }
    let abs = v.abs();
    if !(1e-4..1e15).contains(&abs) {
        return format!("{v:e}");
    }
    v.to_string()
}

fn format_excel_datetime(dt: &ExcelDateTime) -> String {
    if dt.is_duration() {
        let total_secs = (dt.as_f64() * 86_400.0).round() as i64;
        let sign = if total_secs < 0 { "-" } else { "" };
        let abs = total_secs.unsigned_abs();
        let hours = abs / 3600;
        let mins = (abs % 3600) / 60;
        let secs = abs % 60;
        return format!("{sign}{hours:02}:{mins:02}:{secs:02}");
    }

    let (year, month, day, hour, min, sec, _milli) = dt.to_ymd_hms_milli();
    if dt.as_f64() >= 0.0 && dt.as_f64() < 1.0 {
        format!("{hour:02}:{min:02}:{sec:02}")
    } else if hour == 0 && min == 0 && sec == 0 {
        format!("{year:04}-{month:02}-{day:02}")
    } else {
        format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}")
    }
}

fn normalize_cell_whitespace(raw: &str) -> String {
    if !raw.contains(['\r', '\n', '\t']) {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t') {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

/// Converts a zero-based column index into an Excel column header (`0 -> "A"`, `26 -> "AA"`).
pub fn excel_column_name(mut index: usize) -> String {
    let mut chars = Vec::new();
    loop {
        let rem = index % 26;
        chars.push((b'A' + rem as u8) as char);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::format_float_cell;

    #[test]
    fn format_float_cell_preserves_significant_digits_and_uses_scientific_for_extremes() {
        assert_eq!(format_float_cell(0.0), "0");
        assert_eq!(format_float_cell(-0.0), "0");
        assert_eq!(format_float_cell(42.0), "42");
        assert_eq!(format_float_cell(std::f64::consts::PI), "3.141592653589793");
        assert_eq!(format_float_cell(1e-12), "1e-12");
        assert_eq!(format_float_cell(-1.25e-12), "-1.25e-12");
        assert_eq!(
            format_float_cell(1.23456789012345e-12),
            "1.23456789012345e-12"
        );
        assert_eq!(format_float_cell(1.5e20), "1.5e20");

        for &val in &[
            1e-12_f64,
            -1e-12,
            std::f64::consts::PI,
            1.23456789012345e-12,
            1.5e20,
        ] {
            let formatted = format_float_cell(val);
            let parsed: f64 = formatted.parse().expect("formatted float must parse");
            assert_eq!(parsed, val, "value must round-trip losslessly: {formatted}");
        }
    }

    #[test]
    fn dimension_parser_handles_normal_and_huge_ranges() {
        assert_eq!(super::parse_dimension_cell_count("A1"), Some(1));
        assert_eq!(super::parse_dimension_cell_count("A1:D3"), Some(12));
        assert_eq!(super::parse_dimension_cell_count("$A$1:$Z$10"), Some(260));
        assert_eq!(
            super::parse_dimension_cell_count("A1:XFD1048576"),
            Some(16_384 * 1_048_576)
        );
        assert_eq!(
            super::parse_dimension_cell_count("A1:A99999999999999999999999"),
            Some(u64::MAX)
        );
        assert_eq!(super::parse_dimension_cell_count("A0:B2"), None);
        assert_eq!(super::parse_dimension_cell_count("B2:A1"), None);

        let xml = b"<?xml version=\"1.0\"?><worksheet><sheetPr/><!-- <dimension ref=\"A1:A1\"/> --><x:dimension ref='A1:XFD1048576'/><sheetData/></worksheet>";
        let err = super::check_worksheet_xml_bounds(xml)
            .expect_err("namespaced oversized dimension should be rejected");
        assert!(err.contains("dimensions"), "{err}");

        let commented_only = b"<?xml version=\"1.0\"?><worksheet><!-- <dimension ref=\"A1:XFD1048576\"/> --><sheetData><row r=\"1\"><c r=\"A1\" label=\"&gt;\"/></row></sheetData><![CDATA[<c r=\"XFD1048576\"/>]]></worksheet>";
        assert!(super::check_worksheet_xml_bounds(commented_only).is_ok());

        let after_data = b"<worksheet><sheetData><c r=\"A1\"/></sheetData><dimension ref=\"A1:XFD1048576\"/></worksheet>";
        assert!(super::check_worksheet_xml_bounds(after_data).is_err());

        let quoted_gt =
            b"<worksheet><dimension ref=\"A1:A1\"/><sheetData><row r=\"1\"><c r=\"A1\"/><c note=\"1>2\" r=\"CV1000000\"/></row></sheetData></worksheet>";
        assert!(super::check_worksheet_xml_bounds(quoted_gt).is_err());

        let attr_fake_tag =
            b"<worksheet><other note=\"<c r='XFD1048576'/>\"/><sheetData><row r=\"1\"><c r=\"A1\"/></row></sheetData></worksheet>";
        assert!(super::check_worksheet_xml_bounds(attr_fake_tag).is_ok());

        let implicit_row_cells =
            b"<worksheet><dimension ref=\"A1:A1\"/><sheetData><row r=\"1\"><c/></row><row r=\"1000000\"><c/><c/></row></sheetData></worksheet>";
        assert!(super::check_worksheet_xml_bounds(implicit_row_cells).is_err());

        let exact_limit =
            b"<worksheet><sheetData><row r=\"1\"><c r=\"A1\"/></row><row r=\"1000000\"><c r=\"A1000000\"/></row></sheetData></worksheet>";
        assert!(super::check_worksheet_xml_bounds(exact_limit).is_ok());
    }

    #[test]
    fn zip_validation_rejects_sparse_cells_behind_lying_dimension() {
        use std::io::Write as _;
        use zip::write::SimpleFileOptions;

        let stored =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let padding = " ".repeat(70 * 1024);
        let xml = format!(
            "<worksheet><dimension ref=\"A1:A1\"/><sheetData><row r=\"1\"><c r=\"A1\"/></row>{padding}<row r=\"1000000\"><c r=\"CV1000000\"/></row></sheetData></worksheet>"
        );
        let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        archive
            .start_file("xl/worksheets/sheet1.xml", stored)
            .unwrap();
        archive.write_all(xml.as_bytes()).unwrap();
        let bytes = archive.finish().unwrap().into_inner();
        let err = super::validate_spreadsheet_zip("xlsx", &bytes)
            .expect_err("sparse cells exceeding limit must be rejected despite lying dimension");
        assert!(err.contains("dimensions"), "{err}");

        let mut ok_archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        ok_archive
            .start_file("xl/worksheets/sheet1.xml", stored)
            .unwrap();
        ok_archive
            .write_all(
                b"<worksheet><dimension ref=\"A1:B2\"/><sheetData><row r=\"1\"><c r=\"A1\"/><c r=\"B2\"/></row></sheetData></worksheet>",
            )
            .unwrap();
        let ok_bytes = ok_archive.finish().unwrap().into_inner();
        assert!(super::validate_spreadsheet_zip("xlsx", &ok_bytes).is_ok());
    }

    #[test]
    fn zip_validation_rejects_high_ratio_and_oversized_sheet_dimensions() {
        use std::io::Write as _;
        use zip::write::SimpleFileOptions;

        // 256 KiB of zeroes deflates to a few hundred bytes (> 100x expansion ratio).
        let mut bomb = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let deflated =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        bomb.start_file("xl/sharedStrings.xml", deflated).unwrap();
        bomb.write_all(&vec![b'0'; 256 * 1024]).unwrap();
        let bomb_bytes = bomb.finish().unwrap().into_inner();
        let err = super::validate_spreadsheet_zip("xlsx", &bomb_bytes)
            .expect_err("high-ratio zip entry should be rejected");
        assert!(err.contains("compression ratio"), "{err}");

        // Huge sparse worksheet dimension bounding box is rejected before calamine allocates.
        let mut sparse = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let stored =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        sparse
            .start_file("xl/worksheets/sheet1.xml", stored)
            .unwrap();
        sparse
            .write_all(b"<worksheet><dimension ref=\"A1:XFD1048576\"/><sheetData/></worksheet>")
            .unwrap();
        let sparse_bytes = sparse.finish().unwrap().into_inner();
        let err = super::validate_spreadsheet_zip("xlsx", &sparse_bytes)
            .expect_err("huge sparse dimension should be rejected");
        assert!(err.contains("dimensions"), "{err}");

        // Zero-length compressed entry claiming nonzero uncompressed bytes fails ratio check.
        assert!(super::check_zip_ratio(0, 10).is_err());
        assert!(super::check_zip_ratio(0, 0).is_ok());

        // Entry count cap rejects archives with more than MAX_ZIP_ENTRIES entries.
        let mut many = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for i in 0..=super::MAX_ZIP_ENTRIES {
            many.start_file(format!("e{i}"), stored).unwrap();
        }
        let many_bytes = many.finish().unwrap().into_inner();
        let err = super::validate_spreadsheet_zip("ods", &many_bytes)
            .expect_err("too many zip entries should be rejected");
        assert!(err.contains("too many entries"), "{err}");
    }
}
