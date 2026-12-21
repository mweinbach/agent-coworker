//! Bounded spreadsheet preview decoder for `.xlsx`, `.xlsm`, and `.csv`.
//!
//! File bytes must be supplied by `native::file_preview_read` after workspace path-boundary,
//! canonical identity, and `O_NOFOLLOW` checks.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::Path;

use chrono::{Datelike as _, NaiveDate, TimeDelta, Timelike as _};
use quick_xml::Reader;
use quick_xml::events::{BytesRef, BytesStart, BytesText, Event};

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

    let format = match ext.as_str() {
        "xlsx" | "xlsm" => ext.to_ascii_uppercase(),
        "xls" | "xla" | "xlsb" | "ods" => {
            return Err(format!(
                "Spreadsheet format \".{ext}\" is not supported for inline preview. Open it in your default app instead."
            ));
        }
        _ if is_zip_magic(bytes) => "XLSX".to_string(),
        _ => {
            return Err(
                "Unable to preview spreadsheet (unsupported format). Open it in your default app instead."
                    .to_string(),
            );
        }
    };

    validate_spreadsheet_zip(&ext, bytes)?;

    let wrap_err = |err: String| {
        format!("Unable to preview spreadsheet ({err}). Open it in your default app instead.")
    };
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|err| wrap_err(err.to_string()))?;
    let (date1904, sheet_defs) = read_zip_xml(
        &mut archive,
        "xl/workbook.xml",
        MAX_ZIP_ENTRY_BYTES,
        parse_workbook,
    )
    .and_then(|opt| opt.ok_or_else(|| "missing xl/workbook.xml".to_string()))
    .map_err(wrap_err)?;
    let rels = read_zip_xml(
        &mut archive,
        "xl/_rels/workbook.xml.rels",
        MAX_ZIP_ENTRY_BYTES,
        parse_workbook_rels,
    )
    .and_then(|opt| opt.ok_or_else(|| "missing xl/_rels/workbook.xml.rels".to_string()))
    .map_err(wrap_err)?;
    let shared_strings = read_zip_xml(
        &mut archive,
        rels.shared_strings
            .as_deref()
            .unwrap_or("xl/sharedStrings.xml"),
        MAX_ZIP_ENTRY_BYTES,
        parse_shared_strings,
    )
    .map_err(wrap_err)?
    .unwrap_or_default();
    let styles = read_zip_xml(
        &mut archive,
        rels.styles.as_deref().unwrap_or("xl/styles.xml"),
        MAX_ZIP_ENTRY_BYTES,
        parse_styles,
    )
    .map_err(wrap_err)?
    .unwrap_or_default();

    let worksheet_entries: Vec<(String, String)> = sheet_defs
        .into_iter()
        .filter_map(|(name, rel_id)| {
            rels.worksheets
                .get(&rel_id)
                .map(|target| (name, target.clone()))
        })
        .collect();
    let total_sheets = worksheet_entries.len();
    let sheets_truncated = total_sheets > MAX_SHEET_TABS;
    let ctx = WorksheetCtx {
        shared_strings: &shared_strings,
        styles: &styles,
        date1904,
        include_formulas: ext == "xlsx",
    };

    let mut sheets = Vec::with_capacity(total_sheets.min(MAX_SHEET_TABS));
    for (name, target) in worksheet_entries.into_iter().take(MAX_SHEET_TABS) {
        let sheet = read_zip_xml(&mut archive, &target, MAX_SHEET_XML_BYTES, |reader| {
            parse_worksheet(&name, reader, &ctx)
        })
        .and_then(|opt| opt.ok_or_else(|| format!("missing worksheet part \"{target}\"")))
        .map_err(|err| {
            format!(
                "Unable to preview sheet \"{name}\" ({err}). Open it in your default app instead."
            )
        })?;
        sheets.push(sheet);
    }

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

type ZipXmlReader<'a, R> = Reader<BufReader<std::io::Take<zip::read::ZipFile<'a, R>>>>;

#[derive(Default)]
struct WorkbookRels {
    worksheets: HashMap<String, String>,
    shared_strings: Option<String>,
    styles: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CellNumFormat {
    Other,
    DateTime,
    Duration,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CellType {
    Number,
    SharedString,
    InlineStr,
    Str,
    Bool,
    Error,
    DateIso,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CellField {
    Value,
    Formula,
    InlineText,
}

struct ActiveCell {
    row: usize,
    col: usize,
    cell_type: CellType,
    style_idx: Option<usize>,
    keep: bool,
    has_content: bool,
    field: Option<CellField>,
    in_inline_str: bool,
    phonetic_depth: usize,
    value: String,
    formula: String,
    inline_text: String,
}

impl ActiveCell {
    fn field_buf(&mut self, field: CellField) -> &mut String {
        match field {
            CellField::Value => &mut self.value,
            CellField::Formula => &mut self.formula,
            CellField::InlineText => &mut self.inline_text,
        }
    }
}

struct ParsedCell {
    row: usize,
    col: usize,
    display: String,
    numeric: bool,
    formula: Option<String>,
}

struct WorksheetCtx<'a> {
    shared_strings: &'a [String],
    styles: &'a [CellNumFormat],
    date1904: bool,
    include_formulas: bool,
}

fn local_xml_name(raw: &str) -> &str {
    raw.rsplit(':').next().unwrap_or(raw)
}

fn unescape_xml_str(raw: &str) -> String {
    quick_xml::escape::unescape(raw)
        .map(Cow::into_owned)
        .unwrap_or_else(|_| raw.to_string())
}

fn push_xml_text(out: &mut String, t: &BytesText<'_>) {
    let raw = t.xml10_content();
    match quick_xml::escape::unescape(&raw) {
        Ok(s) => out.push_str(&s),
        Err(_) => out.push_str(&raw),
    }
}

fn push_xml_ref(out: &mut String, g: &BytesRef<'_>) {
    let content = g.xml10_content();
    let raw = format!("&{content};");
    match quick_xml::escape::unescape(&raw) {
        Ok(s) => out.push_str(&s),
        Err(_) => out.push_str(&raw),
    }
}

fn resolve_zip_entry_name<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    target: &str,
) -> Option<String> {
    if matches!(archive.by_name(target), Ok(entry) if !entry.is_dir()) {
        return Some(target.to_string());
    }
    archive
        .file_names()
        .flatten()
        .find(|name| name.eq_ignore_ascii_case(target))
        .map(Cow::into_owned)
}

fn read_zip_xml<R: Read + Seek, T>(
    archive: &mut zip::ZipArchive<R>,
    target: &str,
    limit: u64,
    parse: impl FnOnce(&mut ZipXmlReader<'_, R>) -> Result<T, String>,
) -> Result<Option<T>, String> {
    let Some(resolved) = resolve_zip_entry_name(archive, target) else {
        return Ok(None);
    };
    let entry = archive.by_name(&resolved).map_err(|e| e.to_string())?;
    if entry.is_dir() {
        return Ok(None);
    }
    if entry.size() > limit {
        return Err("part exceeds the inline preview size limit".to_string());
    }
    let mut reader = Reader::from_reader(BufReader::new(entry.take(limit + 1)));
    let value = parse(&mut reader)?;
    if reader.into_inner().into_inner().limit() == 0 {
        return Err("part exceeds the inline preview size limit".to_string());
    }
    Ok(Some(value))
}

fn resolve_workbook_rel_target(target: &str) -> Result<String, String> {
    let normalized = target.replace('\\', "/");
    let joined = match normalized.strip_prefix('/') {
        Some(abs) => abs.to_string(),
        None => format!("xl/{normalized}"),
    };
    let mut parts = Vec::new();
    for segment in joined.split('/') {
        match segment {
            "" | "." => {}
            ".." => return Err("invalid parent-directory relationship path".to_string()),
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Err("empty relationship path".to_string());
    }
    Ok(parts.join("/"))
}

fn parse_workbook<R: Read>(
    reader: &mut ZipXmlReader<'_, R>,
) -> Result<(bool, Vec<(String, String)>), String> {
    let mut buf = Vec::new();
    let mut date1904 = false;
    let mut sheets = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) => match local_xml_name(e.name().as_ref()) {
                "workbookPr" => {
                    for attr in e.attributes().flatten() {
                        if local_xml_name(attr.key.as_ref()) == "date1904" {
                            let v = unescape_xml_str(&attr.value);
                            date1904 = v == "1" || v.eq_ignore_ascii_case("true");
                        }
                    }
                }
                "sheet" => {
                    let (mut name, mut rel_id) = (None, None);
                    for attr in e.attributes().flatten() {
                        match local_xml_name(attr.key.as_ref()) {
                            "name" => name = Some(unescape_xml_str(&attr.value)),
                            "id" => rel_id = Some(unescape_xml_str(&attr.value)),
                            _ => {}
                        }
                    }
                    if let (Some(name), Some(rel_id)) = (name, rel_id) {
                        sheets.push((name, rel_id));
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(err) => return Err(format!("invalid workbook XML: {err}")),
            _ => {}
        }
        buf.clear();
    }
    Ok((date1904, sheets))
}

fn parse_workbook_rels<R: Read>(reader: &mut ZipXmlReader<'_, R>) -> Result<WorkbookRels, String> {
    let mut buf = Vec::new();
    let mut rels = WorkbookRels::default();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e))
                if local_xml_name(e.name().as_ref()) == "Relationship" =>
            {
                let (mut id, mut rel_type, mut target, mut external) = (None, None, None, false);
                for attr in e.attributes().flatten() {
                    match local_xml_name(attr.key.as_ref()) {
                        "Id" => id = Some(unescape_xml_str(&attr.value)),
                        "Type" => rel_type = Some(unescape_xml_str(&attr.value)),
                        "Target" => target = Some(unescape_xml_str(&attr.value)),
                        "TargetMode" => {
                            external =
                                unescape_xml_str(&attr.value).eq_ignore_ascii_case("external");
                        }
                        _ => {}
                    }
                }
                if external {
                    buf.clear();
                    continue;
                }
                if let (Some(id), Some(rel_type), Some(target)) = (id, rel_type, target) {
                    if rel_type.ends_with("/worksheet") {
                        rels.worksheets
                            .insert(id, resolve_workbook_rel_target(&target)?);
                    } else if rel_type.ends_with("/sharedStrings") {
                        rels.shared_strings = Some(resolve_workbook_rel_target(&target)?);
                    } else if rel_type.ends_with("/styles") {
                        rels.styles = Some(resolve_workbook_rel_target(&target)?);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(format!("invalid workbook relationships XML: {err}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(rels)
}

fn parse_shared_strings<R: Read>(reader: &mut ZipXmlReader<'_, R>) -> Result<Vec<String>, String> {
    let mut buf = Vec::new();
    let mut out = Vec::new();
    let (mut in_si, mut in_t, mut phonetic_depth) = (false, false, 0usize);
    let mut cur = String::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match local_xml_name(e.name().as_ref()) {
                "si" => {
                    in_si = true;
                    cur.clear();
                }
                "rPh" if in_si => phonetic_depth += 1,
                "t" if in_si && phonetic_depth == 0 => in_t = true,
                _ => {}
            },
            Ok(Event::Empty(e)) if !in_si && local_xml_name(e.name().as_ref()) == "si" => {
                out.push(String::new());
            }
            Ok(Event::Text(t)) if in_si && in_t && phonetic_depth == 0 => {
                push_xml_text(&mut cur, &t);
            }
            Ok(Event::CData(c)) if in_si && in_t && phonetic_depth == 0 => {
                cur.push_str(&c.xml10_content());
            }
            Ok(Event::GeneralRef(g)) if in_si && in_t && phonetic_depth == 0 => {
                push_xml_ref(&mut cur, &g);
            }
            Ok(Event::End(e)) => match local_xml_name(e.name().as_ref()) {
                "t" => in_t = false,
                "rPh" => phonetic_depth = phonetic_depth.saturating_sub(1),
                "si" if in_si => {
                    out.push(std::mem::take(&mut cur));
                    in_si = false;
                    in_t = false;
                    phonetic_depth = 0;
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(err) => return Err(format!("invalid sharedStrings XML: {err}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

fn builtin_num_format(id: u32) -> CellNumFormat {
    match id {
        14..=22 | 45 | 47 => CellNumFormat::DateTime,
        46 => CellNumFormat::Duration,
        _ => CellNumFormat::Other,
    }
}

fn detect_custom_num_format(code: &str) -> CellNumFormat {
    let (mut escaped, mut in_quote, mut bracket_hms, mut saw_a) = (false, false, false, false);
    let mut bracket_depth = 0u8;
    let mut prev = '\0';
    for ch in code.chars() {
        if escaped {
            escaped = false;
        } else if in_quote {
            if ch == '"' {
                in_quote = false;
            }
        } else if bracket_depth > 0 {
            match ch {
                '[' => {
                    bracket_depth = bracket_depth.saturating_add(1);
                    bracket_hms = false;
                }
                ']' => {
                    if bracket_depth == 1 && bracket_hms {
                        return CellNumFormat::Duration;
                    }
                    bracket_depth -= 1;
                    bracket_hms = false;
                }
                _ if bracket_depth == 1 => {
                    bracket_hms = if prev == '[' {
                        matches!(ch.to_ascii_lowercase(), 'h' | 'm' | 's')
                    } else {
                        bracket_hms && ch.eq_ignore_ascii_case(&prev)
                    };
                }
                _ => {}
            }
        } else {
            match ch {
                '\\' | '_' | '*' => {
                    escaped = true;
                    saw_a = false;
                }
                '"' => {
                    in_quote = true;
                    saw_a = false;
                }
                ';' => return CellNumFormat::Other,
                '[' => {
                    bracket_depth = 1;
                    bracket_hms = false;
                    saw_a = false;
                }
                'a' | 'A' => saw_a = true,
                'm' | 'M' | 'p' | 'P' | '/' if saw_a => return CellNumFormat::DateTime,
                'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' => {
                    return CellNumFormat::DateTime;
                }
                _ => saw_a = false,
            }
        }
        prev = ch;
    }
    CellNumFormat::Other
}

fn parse_styles<R: Read>(reader: &mut ZipXmlReader<'_, R>) -> Result<Vec<CellNumFormat>, String> {
    let mut buf = Vec::new();
    let (mut in_num_fmts, mut in_cell_xfs) = (false, false);
    let mut custom = HashMap::new();
    let mut xf_ids = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(ev @ (Event::Start(_) | Event::Empty(_))) => {
                let (is_start, e) = match &ev {
                    Event::Start(e) => (true, e),
                    Event::Empty(e) => (false, e),
                    _ => unreachable!(),
                };
                match local_xml_name(e.name().as_ref()) {
                    "numFmts" if is_start => in_num_fmts = true,
                    "cellXfs" if is_start => in_cell_xfs = true,
                    "numFmt" if in_num_fmts => {
                        let (mut id, mut code) = (None, None);
                        for attr in e.attributes().flatten() {
                            match local_xml_name(attr.key.as_ref()) {
                                "numFmtId" => id = attr.value.trim().parse::<u32>().ok(),
                                "formatCode" => code = Some(unescape_xml_str(&attr.value)),
                                _ => {}
                            }
                        }
                        if let (Some(id), Some(code)) = (id, code) {
                            custom.insert(id, detect_custom_num_format(&code));
                        }
                    }
                    "xf" if in_cell_xfs => {
                        let mut num_fmt_id = 0u32;
                        for attr in e.attributes().flatten() {
                            if local_xml_name(attr.key.as_ref()) == "numFmtId"
                                && let Ok(id) = attr.value.trim().parse::<u32>()
                            {
                                num_fmt_id = id;
                            }
                        }
                        xf_ids.push(num_fmt_id);
                    }
                    _ => {}
                }
            }
            Ok(Event::End(e)) => match local_xml_name(e.name().as_ref()) {
                "numFmts" => in_num_fmts = false,
                "cellXfs" => in_cell_xfs = false,
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(err) => return Err(format!("invalid styles XML: {err}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(xf_ids
        .into_iter()
        .map(|id| {
            custom
                .get(&id)
                .copied()
                .unwrap_or_else(|| builtin_num_format(id))
        })
        .collect())
}

fn parse_cell_attrs(e: &BytesStart<'_>) -> (Option<(u64, u64)>, CellType, Option<usize>) {
    let (mut cell_ref, mut cell_type, mut style_idx) = (None, CellType::Number, None);
    for attr in e.attributes().flatten() {
        match local_xml_name(attr.key.as_ref()) {
            "r" => cell_ref = parse_cell_ref(&attr.value),
            "t" => {
                cell_type = match attr.value.trim() {
                    "s" => CellType::SharedString,
                    "inlineStr" => CellType::InlineStr,
                    "str" => CellType::Str,
                    "b" => CellType::Bool,
                    "e" => CellType::Error,
                    "d" => CellType::DateIso,
                    _ => CellType::Number,
                };
            }
            "s" => style_idx = attr.value.trim().parse::<usize>().ok(),
            _ => {}
        }
    }
    (cell_ref, cell_type, style_idx)
}

fn format_parsed_cell(cell: &ActiveCell, ctx: &WorksheetCtx<'_>) -> (String, bool) {
    match cell.cell_type {
        CellType::Number => {
            let trimmed = cell.value.trim();
            if trimmed.is_empty() {
                return (String::new(), false);
            }
            let fmt = cell
                .style_idx
                .and_then(|idx| ctx.styles.get(idx).copied())
                .unwrap_or(CellNumFormat::Other);
            match fmt {
                CellNumFormat::DateTime | CellNumFormat::Duration => match trimmed.parse::<f64>() {
                    Ok(v) => (
                        format_excel_serial(v, fmt == CellNumFormat::Duration, ctx.date1904),
                        false,
                    ),
                    Err(_) => (normalize_cell_whitespace(trimmed), false),
                },
                CellNumFormat::Other => {
                    if let Ok(i) = trimmed.parse::<i64>() {
                        (i.to_string(), true)
                    } else if let Ok(v) = trimmed.parse::<f64>() {
                        (format_float_cell(v), true)
                    } else {
                        (normalize_cell_whitespace(trimmed), false)
                    }
                }
            }
        }
        CellType::SharedString => {
            let text = cell
                .value
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|idx| ctx.shared_strings.get(idx))
                .map(String::as_str)
                .unwrap_or("");
            (normalize_cell_whitespace(text), false)
        }
        CellType::InlineStr => (normalize_cell_whitespace(&cell.inline_text), false),
        CellType::Str | CellType::DateIso => (normalize_cell_whitespace(&cell.value), false),
        CellType::Bool => match cell.value.trim() {
            "" => (String::new(), false),
            v if v == "1" || v.eq_ignore_ascii_case("true") => ("TRUE".to_string(), false),
            _ => ("FALSE".to_string(), false),
        },
        CellType::Error => (cell.value.trim().to_string(), false),
    }
}

fn parse_worksheet<R: Read>(
    name: &str,
    reader: &mut ZipXmlReader<'_, R>,
    ctx: &WorksheetCtx<'_>,
) -> Result<SpreadsheetSheetData, String> {
    let mut buf = Vec::new();
    let mut sheet_bounds = SheetBounds::default();
    let mut in_sheet_data = false;
    let (mut current_row, mut next_col) = (0u64, 1u64);
    let mut active: Option<ActiveCell> = None;
    let (mut min_r, mut min_c): (Option<usize>, Option<usize>) = (None, None);
    let (mut max_r, mut max_c) = (0usize, 0usize);
    let mut cells = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(ev @ (Event::Start(_) | Event::Empty(_))) => {
                let (is_start, e) = match &ev {
                    Event::Start(e) => (true, e),
                    Event::Empty(e) => (false, e),
                    _ => unreachable!(),
                };
                match local_xml_name(e.name().as_ref()) {
                    "dimension" => {
                        for attr in e.attributes().flatten() {
                            if local_xml_name(attr.key.as_ref()) == "ref"
                                && let Some(((r0, c0), (r1, c1))) =
                                    parse_dimension_bounds(&attr.value)
                            {
                                sheet_bounds.include(r0, c0)?;
                                sheet_bounds.include(r1, c1)?;
                            }
                        }
                    }
                    "sheetData" if is_start => in_sheet_data = true,
                    "row" if in_sheet_data => {
                        let explicit = e.attributes().flatten().find_map(|attr| {
                            (local_xml_name(attr.key.as_ref()) == "r")
                                .then(|| parse_row_number(&attr.value))
                                .flatten()
                        });
                        current_row = explicit.unwrap_or_else(|| current_row.saturating_add(1));
                        next_col = 1;
                    }
                    "c" if in_sheet_data && active.is_none() => {
                        let (cell_ref, cell_type, style_idx) = parse_cell_attrs(e);
                        let coords = if let Some((r1, c1)) = cell_ref {
                            next_col = c1.saturating_add(1);
                            Some((r1, c1))
                        } else if current_row > 0 {
                            let c1 = next_col;
                            next_col = next_col.saturating_add(1);
                            Some((current_row, c1))
                        } else {
                            None
                        };
                        if let Some((r1, c1)) = coords {
                            sheet_bounds.include(r1, c1)?;
                            if is_start
                                && let (Ok(row), Ok(col)) =
                                    (usize::try_from(r1 - 1), usize::try_from(c1 - 1))
                            {
                                let keep = min_r
                                    .is_none_or(|mr| row < mr.saturating_add(MAX_PREVIEW_ROWS))
                                    && min_c
                                        .is_none_or(|mc| col < mc.saturating_add(MAX_PREVIEW_COLS));
                                active = Some(ActiveCell {
                                    row,
                                    col,
                                    cell_type,
                                    style_idx,
                                    keep,
                                    has_content: false,
                                    field: None,
                                    in_inline_str: false,
                                    phonetic_depth: 0,
                                    value: String::new(),
                                    formula: String::new(),
                                    inline_text: String::new(),
                                });
                            }
                        }
                    }
                    tag if is_start => {
                        if let Some(cell) = active.as_mut() {
                            match tag {
                                "v" if !cell.in_inline_str => cell.field = Some(CellField::Value),
                                "f" if !cell.in_inline_str && ctx.include_formulas => {
                                    cell.field = Some(CellField::Formula);
                                }
                                "is" => cell.in_inline_str = true,
                                "rPh" if cell.in_inline_str => cell.phonetic_depth += 1,
                                "t" if cell.in_inline_str && cell.phonetic_depth == 0 => {
                                    cell.field = Some(CellField::InlineText);
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(t)) => {
                if let Some(cell) = active.as_mut()
                    && let Some(field) = cell.field
                {
                    if cell.keep {
                        push_xml_text(cell.field_buf(field), &t);
                    } else if !t.xml10_content().is_empty() {
                        cell.has_content = true;
                    }
                }
            }
            Ok(Event::CData(c)) => {
                if let Some(cell) = active.as_mut()
                    && let Some(field) = cell.field
                {
                    let content = c.xml10_content();
                    if cell.keep {
                        cell.field_buf(field).push_str(&content);
                    } else if !content.is_empty() {
                        cell.has_content = true;
                    }
                }
            }
            Ok(Event::GeneralRef(g)) => {
                if let Some(cell) = active.as_mut()
                    && let Some(field) = cell.field
                {
                    if cell.keep {
                        push_xml_ref(cell.field_buf(field), &g);
                    } else {
                        cell.has_content = true;
                    }
                }
            }
            Ok(Event::End(e)) => match local_xml_name(e.name().as_ref()) {
                "sheetData" => in_sheet_data = false,
                "v" | "f" => {
                    if let Some(cell) = active.as_mut()
                        && !cell.in_inline_str
                    {
                        cell.field = None;
                    }
                }
                "t" => {
                    if let Some(cell) = active.as_mut()
                        && cell.in_inline_str
                    {
                        cell.field = None;
                    }
                }
                "rPh" => {
                    if let Some(cell) = active.as_mut() {
                        cell.phonetic_depth = cell.phonetic_depth.saturating_sub(1);
                    }
                }
                "is" => {
                    if let Some(cell) = active.as_mut() {
                        cell.in_inline_str = false;
                        cell.field = None;
                        cell.phonetic_depth = 0;
                    }
                }
                "c" => {
                    if let Some(cell) = active.take() {
                        let (display, numeric, formula, non_empty) = if cell.keep {
                            let (display, numeric) = format_parsed_cell(&cell, ctx);
                            let formula = (ctx.include_formulas && !cell.formula.is_empty())
                                .then_some(cell.formula);
                            let non_empty = !display.is_empty() || formula.is_some();
                            (display, numeric, formula, non_empty)
                        } else {
                            (String::new(), false, None, cell.has_content)
                        };
                        if non_empty {
                            let mr = min_r.map_or(cell.row, |prev| prev.min(cell.row));
                            let mc = min_c.map_or(cell.col, |prev| prev.min(cell.col));
                            min_r = Some(mr);
                            min_c = Some(mc);
                            max_r = max_r.max(cell.row);
                            max_c = max_c.max(cell.col);
                            if cell.keep
                                && cell.row < mr.saturating_add(MAX_PREVIEW_ROWS)
                                && cell.col < mc.saturating_add(MAX_PREVIEW_COLS)
                            {
                                cells.push(ParsedCell {
                                    row: cell.row,
                                    col: cell.col,
                                    display,
                                    numeric,
                                    formula,
                                });
                                if cells.len() > MAX_PREVIEW_CELLS * 4 {
                                    cells.retain(|entry| {
                                        entry.row < mr.saturating_add(MAX_PREVIEW_ROWS)
                                            && entry.col < mc.saturating_add(MAX_PREVIEW_COLS)
                                    });
                                }
                            }
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(err) => return Err(format!("invalid worksheet XML: {err}")),
            _ => {}
        }
        buf.clear();
    }

    let bounds = min_r.zip(min_c).map(|(sr, sc)| (sr, sc, max_r, max_c));
    Ok(build_parsed_sheet(name.to_string(), bounds, cells))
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
    let check_sheet_dimensions = matches!(ext, "xlsx" | "xlsm") || is_zip_magic(bytes);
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
/// `<c>` omits `r`) plus `<dimension ref="...">` so sparse sheets cannot bypass preview caps
/// with an understated `<dimension>` header.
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

fn build_parsed_sheet(
    name: String,
    bounds: Option<(usize, usize, usize, usize)>,
    cells: Vec<ParsedCell>,
) -> SpreadsheetSheetData {
    let Some((sr, sc, er, ec)) = bounds else {
        return SpreadsheetSheetData {
            name,
            ..Default::default()
        };
    };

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

    let mut rows = vec![vec![String::new(); col_count]; row_count];
    let mut cell_numeric = vec![vec![false; col_count]; row_count];
    let mut raw_inputs = BTreeMap::new();
    for cell in cells {
        if cell.row < start_row || cell.col < start_col {
            continue;
        }
        let r = cell.row - start_row;
        let c = cell.col - start_col;
        if r >= row_count || c >= col_count {
            continue;
        }
        if !cell.display.is_empty() {
            rows[r][c] = cell.display;
            cell_numeric[r][c] = cell.numeric;
        }
        if let Some(formula) = cell.formula {
            let address = format!("{}{}", excel_column_name(cell.col), cell.row + 1);
            raw_inputs.insert(address, format!("={formula}"));
        }
    }

    let (col_alignments, col_widths) = compute_sheet_metrics(&headers, &rows, |r, c, _val| {
        cell_numeric
            .get(r)
            .and_then(|row_nums| row_nums.get(c))
            .copied()
            .unwrap_or(false)
    });

    SpreadsheetSheetData {
        raw_inputs,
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

fn format_excel_serial(serial: f64, is_duration: bool, is_1904: bool) -> String {
    if !serial.is_finite() {
        return format_float_cell(serial);
    }
    if is_duration {
        let total_secs = (serial * 86_400.0).round() as i64;
        let sign = if total_secs < 0 { "-" } else { "" };
        let abs = total_secs.unsigned_abs();
        let hours = abs / 3600;
        let mins = (abs % 3600) / 60;
        let secs = abs % 60;
        return format!("{sign}{hours:02}:{mins:02}:{secs:02}");
    }
    // In the 1900 date system, Excel treats 1900 as a leap year (serial 60 = 1900-02-29),
    // so serials below 60 shift forward by 1 day relative to 1899-12-30.
    let adjusted = if is_1904 || serial >= 60.0 {
        serial
    } else {
        serial + 1.0
    };
    let epoch = if is_1904 {
        NaiveDate::from_ymd_opt(1904, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(1899, 12, 30)
    }
    .and_then(|d| d.and_hms_opt(0, 0, 0));
    let millis = (adjusted * 86_400_000.0).round();
    let Some(dt) = epoch.and_then(|base| {
        if !(-8.64e15..=8.64e15).contains(&millis) {
            return None;
        }
        base.checked_add_signed(TimeDelta::milliseconds(millis as i64))
    }) else {
        return format_float_cell(serial);
    };
    let (hour, min, sec) = (dt.hour(), dt.minute(), dt.second());
    if (0.0..1.0).contains(&serial) && (!is_1904 || serial > 0.0) {
        format!("{hour:02}:{min:02}:{sec:02}")
    } else if hour == 0 && min == 0 && sec == 0 {
        format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day())
    } else {
        format!(
            "{:04}-{:02}-{:02} {hour:02}:{min:02}:{sec:02}",
            dt.year(),
            dt.month(),
            dt.day()
        )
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

        // Huge sparse worksheet dimension bounding box is rejected before allocating.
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
        let err = super::validate_spreadsheet_zip("xlsx", &many_bytes)
            .expect_err("too many zip entries should be rejected");
        assert!(err.contains("too many entries"), "{err}");
    }

    #[test]
    fn xlsx_parser_handles_shared_strings_rph_dates_formulas_and_rel_traversal() {
        use std::io::Write as _;
        use std::path::Path;
        use zip::write::SimpleFileOptions;

        let build_zip = |entries: &[(&str, &[u8])]| -> Vec<u8> {
            let stored =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for &(name, data) in entries {
                archive.start_file(name, stored).unwrap();
                archive.write_all(data).unwrap();
            }
            archive.finish().unwrap().into_inner()
        };

        let bytes = build_zip(&[
            (
                "xl/workbook.xml",
                br#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><workbookPr date1904="0"/><sheets><sheet name="A &amp; B" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/sharedStrings.xml",
                br#"<sst><si><t>Hello</t><rPh sb="0" eb="2"><t>RUBY</t></rPh></si><si/><si><r><t>R&amp;</t></r><r><t>D</t></r></si></sst>"#,
            ),
            (
                "xl/styles.xml",
                br#"<styleSheet><numFmts><numFmt numFmtId="164" formatCode="[h]:mm:ss"/><numFmt numFmtId="165" formatCode="[Red]0.00&quot;d&quot;"/></numFmts><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="164"/><xf numFmtId="165"/></cellXfs></styleSheet>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                br#"<worksheet><sheetData><row><c t="s"><v>0</v></c><c t="s"><v>2</v></c><c s="1"><v>59</v></c><c s="2"><v>1.5</v></c><c s="3"><v>7</v></c><c><f>SUM(E1:E1)</f><v>7</v></c></row></sheetData></worksheet>"#,
            ),
        ]);

        let xlsx = super::decode_spreadsheet_preview(Path::new("book.xlsx"), &bytes, false)
            .expect("xlsx should decode");
        assert_eq!(xlsx.format, "XLSX");
        let s = &xlsx.sheets[0];
        assert_eq!(s.name, "A & B");
        assert_eq!(
            s.rows[0],
            vec!["Hello", "R&D", "1900-02-28", "36:00:00", "7", "7"]
        );
        assert_eq!(
            s.raw_inputs.get("F1").map(String::as_str),
            Some("=SUM(E1:E1)")
        );

        let xlsm = super::decode_spreadsheet_preview(Path::new("book.xlsm"), &bytes, false)
            .expect("xlsm should decode");
        assert_eq!(xlsm.format, "XLSM");
        assert!(xlsm.sheets[0].raw_inputs.is_empty());

        // date1904 epoch: serial 0 is 1904-01-01.
        assert_eq!(super::format_excel_serial(0.0, false, true), "1904-01-01");
        assert_eq!(super::format_excel_serial(0.5, false, false), "12:00:00");
        assert_eq!(
            super::format_excel_serial(46341.0, false, false),
            "2026-11-15"
        );

        // Parent-directory traversal in workbook.xml.rels is rejected.
        let bad_rel = build_zip(&[
            (
                "xl/workbook.xml",
                br#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                br#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="../worksheets/sheet1.xml"/></Relationships>"#,
            ),
        ]);
        assert!(super::decode_spreadsheet_preview(Path::new("bad.xlsx"), &bad_rel, false).is_err());

        for legacy in ["old.xls", "bin.xlsb", "calc.ods"] {
            assert!(super::decode_spreadsheet_preview(Path::new(legacy), b"x", false).is_err());
        }
    }
}
