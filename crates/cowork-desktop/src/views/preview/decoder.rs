//! Bounded spreadsheet preview decoder for `.xlsx`, `.xlsm`, `.xlam`, and `.csv`. The binary Excel
//! and OpenDocument formats are read by `other_formats`.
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

use super::other_formats;
use super::state::{
    MAX_PREVIEW_CELLS, MAX_PREVIEW_COLS, MAX_PREVIEW_ROWS, MAX_SHEET_TABS, SpreadsheetCellAlign,
    SpreadsheetPreviewData, SpreadsheetSheetData,
};

const MIN_DATA_COL_WIDTH: usize = 84;
const MAX_DATA_COL_WIDTH: usize = 240;
const MAX_ZIP_ENTRIES: usize = 4096;
pub(super) const MAX_ZIP_ENTRY_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SHEET_XML_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ZIP_EXPANSION_RATIO: u64 = 100;
const MIN_ZIP_RATIO_CHECK_BYTES: u64 = 64 * 1024;
const SHEET_BUF_INITIAL_CAP: usize = 64 * 1024;
const MAX_SHEET_BOUNDING_CELLS: u64 = 1_000_000;
/// Total formula text produced per sheet by repeating shared and array formulas.
const MAX_EXPANDED_FORMULA_BYTES: usize = 32 * 1024 * 1024;
/// Total cell text kept per sheet. A string stored once can appear in every visible cell.
const MAX_SHEET_TEXT_BYTES: usize = 32 * 1024 * 1024;
pub(super) const EXCEL_MAX_ROWS: i64 = 1_048_576;
pub(super) const EXCEL_MAX_COLS: i64 = 16_384;
const DEFAULT_WORKBOOK_PART: &str = "xl/workbook.xml";
const BINARY_WORKBOOK_PART: &str = "xl/workbook.bin";
/// Byte length of an `_xHHHH_` escape.
const EXCEL_ESCAPE_LEN: usize = 7;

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

    let wrap_err = |err: String| {
        format!("Unable to preview spreadsheet ({err}). Open it in your default app instead.")
    };
    // Exports are often saved under another Excel extension, so the contents choose the reader.
    if other_formats::is_compound_file(bytes) {
        return other_formats::decode_xls(bytes)
            .map(|book| book.into_preview("XLS"))
            .map_err(wrap_err);
    }
    let is_zip = is_zip_magic(bytes);
    let format = match ext.as_str() {
        "xls" | "xla" if !is_zip => {
            return Err(wrap_err(
                "the file is not an Excel workbook and may be a web page or text export".into(),
            ));
        }
        "xlsx" | "xlsm" | "xlam" | "xls" | "xla" | "xlsb" | "ods" => ext.to_ascii_uppercase(),
        _ if is_zip => "XLSX".to_string(),
        _ => {
            return Err(
                "Unable to preview spreadsheet (unsupported format). Open it in your default app instead."
                    .to_string(),
            );
        }
    };

    validate_spreadsheet_zip(&ext, bytes)?;

    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|err| wrap_err(err.to_string()))?;
    if let Some(book) = other_formats::decode_ods(&mut archive).map_err(wrap_err)? {
        return Ok(book.into_preview("ODS"));
    }
    let workbook_part = locate_workbook_part(&mut archive).map_err(wrap_err)?;
    if workbook_part.to_ascii_lowercase().ends_with(".bin") {
        return other_formats::decode_xlsb(bytes)
            .map(|book| book.into_preview("XLSB"))
            .map_err(wrap_err);
    }
    let (workbook_dir, workbook_file) = workbook_part
        .rsplit_once('/')
        .unwrap_or(("", workbook_part.as_str()));
    let (date1904, sheet_defs) = read_zip_xml(
        &mut archive,
        &workbook_part,
        MAX_ZIP_ENTRY_BYTES,
        parse_workbook,
    )
    .and_then(|opt| opt.ok_or_else(|| format!("missing {workbook_part}")))
    .map_err(wrap_err)?;
    let rels_part = resolve_rel_target(workbook_dir, &format!("_rels/{workbook_file}.rels"))
        .map_err(wrap_err)?;
    let rels = read_zip_xml(
        &mut archive,
        &rels_part,
        MAX_ZIP_ENTRY_BYTES,
        parse_relationships,
    )
    .and_then(|opt| opt.ok_or_else(|| format!("missing {rels_part}")))
    .and_then(|rels| WorkbookRels::resolve(workbook_dir, rels))
    .map_err(wrap_err)?;
    let shared_strings = read_zip_xml(
        &mut archive,
        &rels.shared_strings,
        MAX_ZIP_ENTRY_BYTES,
        parse_shared_strings,
    )
    .map_err(wrap_err)?
    .unwrap_or_default();
    let styles = read_zip_xml(
        &mut archive,
        &rels.styles,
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

    Ok(DecodedBook {
        sheets,
        total_sheets,
    }
    .into_preview(&format))
}

/// The sheets shown in the preview and how many the workbook has.
pub(super) struct DecodedBook {
    pub(super) sheets: Vec<SpreadsheetSheetData>,
    pub(super) total_sheets: usize,
}

impl DecodedBook {
    fn into_preview(self, format: &str) -> SpreadsheetPreviewData {
        SpreadsheetPreviewData {
            file_version: None,
            format: format.to_string(),
            sheets: self.sheets,
            total_sheets: self.total_sheets,
            sheets_truncated: self.total_sheets > MAX_SHEET_TABS,
            max_rows_cap: MAX_PREVIEW_ROWS,
            max_cols_cap: MAX_PREVIEW_COLS,
            max_cells_cap: MAX_PREVIEW_CELLS,
        }
    }
}

pub(super) type ZipXmlReader<'a, R> = Reader<BufReader<std::io::Take<zip::read::ZipFile<'a, R>>>>;

/// An internal (non-external) entry from a `.rels` part.
struct Relationship {
    id: String,
    rel_type: String,
    target: String,
}

struct WorkbookRels {
    worksheets: HashMap<String, String>,
    shared_strings: String,
    styles: String,
}

impl WorkbookRels {
    fn resolve(workbook_dir: &str, rels: Vec<Relationship>) -> Result<Self, String> {
        let mut out = Self {
            worksheets: HashMap::new(),
            shared_strings: resolve_rel_target(workbook_dir, "sharedStrings.xml")?,
            styles: resolve_rel_target(workbook_dir, "styles.xml")?,
        };
        for rel in rels {
            if rel.rel_type.ends_with("/worksheet") {
                out.worksheets
                    .insert(rel.id, resolve_rel_target(workbook_dir, &rel.target)?);
            } else if rel.rel_type.ends_with("/sharedStrings") {
                out.shared_strings = resolve_rel_target(workbook_dir, &rel.target)?;
            } else if rel.rel_type.ends_with("/styles") {
                out.styles = resolve_rel_target(workbook_dir, &rel.target)?;
            }
        }
        Ok(out)
    }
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

/// Inclusive one-based `((first_row, first_col), (last_row, last_col))`.
type CellRange = ((u64, u64), (u64, u64));

#[derive(Clone, Copy)]
enum FormulaKind {
    Normal,
    Shared { index: u32, is_anchor: bool },
    Array(CellRange),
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
    formula_kind: FormulaKind,
    inline_text: String,
    /// Where the current `<t>` run starts in `inline_text`.
    inline_run_start: usize,
}

impl ActiveCell {
    /// Whether text of the current field is stored. Shared formula anchors are stored even
    /// outside the preview window because cells inside it may depend on them.
    fn captures_text(&self) -> bool {
        self.keep
            || (self.field == Some(CellField::Formula)
                && matches!(self.formula_kind, FormulaKind::Shared { .. }))
    }

    fn field_buf(&mut self, field: CellField) -> &mut String {
        match field {
            CellField::Value => &mut self.value,
            CellField::Formula => &mut self.formula,
            CellField::InlineText => &mut self.inline_text,
        }
    }
}

struct SharedFormula {
    row: usize,
    col: usize,
    text: String,
}

/// Formulas stored on one cell of a worksheet that also apply to other cells.
#[derive(Default)]
struct SheetFormulas {
    shared: HashMap<u32, SharedFormula>,
    arrays: Vec<(CellRange, String)>,
    expanded_bytes: usize,
}

impl SheetFormulas {
    fn array_at(&self, row: usize, col: usize) -> Option<&str> {
        let (row, col) = (row as u64 + 1, col as u64 + 1);
        self.arrays
            .iter()
            .find(|(((r0, c0), (r1, c1)), _)| {
                (*r0..=*r1).contains(&row) && (*c0..=*c1).contains(&col)
            })
            .map(|(_, text)| text.as_str())
    }

    /// Remembers the cell's formula text if other cells can refer to it.
    fn record(&mut self, cell: &ActiveCell) {
        if cell.formula.is_empty() {
            return;
        }
        match cell.formula_kind {
            FormulaKind::Shared { index, is_anchor }
                if is_anchor || !self.shared.contains_key(&index) =>
            {
                self.shared.insert(
                    index,
                    SharedFormula {
                        row: cell.row,
                        col: cell.col,
                        text: cell.formula.clone(),
                    },
                );
            }
            FormulaKind::Array(range)
                if range.0 != range.1 && self.array_at(cell.row, cell.col).is_none() =>
            {
                self.arrays.push((range, cell.formula.clone()));
            }
            _ => {}
        }
    }

    /// Returns the formula that applies to the cell. Shared formulas are translated to the
    /// cell's position; every cell of an array formula reports the array's text unchanged.
    fn resolve(&mut self, cell: &ActiveCell) -> Result<Option<String>, String> {
        let shared = match cell.formula_kind {
            FormulaKind::Shared { index, .. } => self.shared.get(&index),
            _ => None,
        };
        let expanded = if let Some(anchor) = shared {
            shift_formula(
                &anchor.text,
                cell.row as i64 - anchor.row as i64,
                cell.col as i64 - anchor.col as i64,
            )
        } else if !cell.formula.is_empty() {
            return Ok(Some(cell.formula.clone()));
        } else if let Some(text) = self.array_at(cell.row, cell.col) {
            text.to_string()
        } else {
            return Ok(None);
        };
        self.expanded_bytes = self.expanded_bytes.saturating_add(expanded.len());
        if self.expanded_bytes > MAX_EXPANDED_FORMULA_BYTES {
            return Err("formulas exceed the inline preview size limit".to_string());
        }
        Ok(Some(expanded))
    }
}

pub(super) struct ParsedCell {
    pub(super) row: usize,
    pub(super) col: usize,
    pub(super) display: String,
    pub(super) numeric: bool,
    pub(super) formula: Option<String>,
}

impl ParsedCell {
    fn text_len(&self) -> usize {
        self.display.len() + self.formula.as_ref().map_or(0, String::len)
    }
}

/// Collects one sheet's cells, keeping only those the preview can show. Everything else just
/// counts towards the sheet's size.
#[derive(Default)]
pub(super) struct SheetWindow {
    /// Zero-based first row, first column, last row, and last column with content.
    bounds: Option<(usize, usize, usize, usize)>,
    cells: Vec<ParsedCell>,
    text_bytes: usize,
}

impl SheetWindow {
    pub(super) fn contains(&self, row: usize, col: usize) -> bool {
        self.bounds.is_none_or(|(first_row, first_col, ..)| {
            row < first_row.saturating_add(MAX_PREVIEW_ROWS)
                && col < first_col.saturating_add(MAX_PREVIEW_COLS)
        })
    }

    /// Counts a cell with content without keeping its text.
    pub(super) fn extend(&mut self, row: usize, col: usize) {
        let (r0, c0, r1, c1) = self.bounds.unwrap_or((row, col, row, col));
        self.bounds = Some((r0.min(row), c0.min(col), r1.max(row), c1.max(col)));
    }

    pub(super) fn push(&mut self, cell: ParsedCell) -> Result<(), String> {
        self.extend(cell.row, cell.col);
        if !self.contains(cell.row, cell.col) {
            return Ok(());
        }
        self.text_bytes = self.text_bytes.saturating_add(cell.text_len());
        self.cells.push(cell);
        if self.cells.len() > MAX_PREVIEW_CELLS * 4 || self.text_bytes > MAX_SHEET_TEXT_BYTES {
            // The window moves when a cell turns up before the first one seen so far.
            let mut cells = std::mem::take(&mut self.cells);
            cells.retain(|entry| self.contains(entry.row, entry.col));
            self.text_bytes = cells.iter().map(ParsedCell::text_len).sum();
            self.cells = cells;
            if self.text_bytes > MAX_SHEET_TEXT_BYTES {
                return Err("cell text exceeds the inline preview size limit".to_string());
            }
        }
        Ok(())
    }

    pub(super) fn finish(self, name: String) -> SpreadsheetSheetData {
        build_parsed_sheet(name, self.bounds, self.cells)
    }
}

struct WorksheetCtx<'a> {
    shared_strings: &'a [String],
    styles: &'a [CellNumFormat],
    date1904: bool,
    include_formulas: bool,
}

pub(super) fn local_xml_name(raw: &str) -> &str {
    raw.rsplit(':').next().unwrap_or(raw)
}

pub(super) fn unescape_xml_str(raw: &str) -> String {
    quick_xml::escape::unescape(raw)
        .map(Cow::into_owned)
        .unwrap_or_else(|_| raw.to_string())
}

pub(super) fn push_xml_text(out: &mut String, t: &BytesText<'_>) {
    let raw = t.xml10_content();
    match quick_xml::escape::unescape(&raw) {
        Ok(s) => out.push_str(&s),
        Err(_) => out.push_str(&raw),
    }
}

pub(super) fn push_xml_ref(out: &mut String, g: &BytesRef<'_>) {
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

pub(super) fn read_zip_xml<R: Read + Seek, T>(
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

/// Finds the workbook through the package relationships, falling back to the conventional path
/// when they are absent or name a part that is not in the archive.
fn locate_workbook_part<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
) -> Result<String, String> {
    let rels = read_zip_xml(
        archive,
        "_rels/.rels",
        MAX_ZIP_ENTRY_BYTES,
        parse_relationships,
    )?
    .unwrap_or_default();
    if let Some(rel) = rels
        .iter()
        .find(|rel| rel.rel_type.ends_with("/relationships/officeDocument"))
    {
        let part = resolve_rel_target("", &rel.target)?;
        if resolve_zip_entry_name(archive, &part).is_some() {
            return Ok(part);
        }
    }
    if resolve_zip_entry_name(archive, DEFAULT_WORKBOOK_PART).is_none()
        && resolve_zip_entry_name(archive, BINARY_WORKBOOK_PART).is_some()
    {
        return Ok(BINARY_WORKBOOK_PART.to_string());
    }
    Ok(DEFAULT_WORKBOOK_PART.to_string())
}

/// Resolves a relationship target to an archive entry name. Targets starting with `/` are
/// relative to the package root, all others to `base_dir`.
fn resolve_rel_target(base_dir: &str, target: &str) -> Result<String, String> {
    let normalized = target.replace('\\', "/");
    let joined = match normalized.strip_prefix('/') {
        Some(abs) => abs.to_string(),
        None => format!("{base_dir}/{normalized}"),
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

fn parse_relationships<R: Read>(
    reader: &mut ZipXmlReader<'_, R>,
) -> Result<Vec<Relationship>, String> {
    let mut buf = Vec::new();
    let mut rels = Vec::new();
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
                if !external
                    && let (Some(id), Some(rel_type), Some(target)) = (id, rel_type, target)
                {
                    rels.push(Relationship {
                        id,
                        rel_type,
                        target,
                    });
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(format!("invalid relationships XML: {err}")),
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
    let mut run_start = 0;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match local_xml_name(e.name().as_ref()) {
                "si" => {
                    in_si = true;
                    cur.clear();
                }
                "rPh" if in_si => phonetic_depth += 1,
                "t" if in_si && phonetic_depth == 0 => {
                    in_t = true;
                    run_start = cur.len();
                }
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
                "t" => {
                    if in_t {
                        decode_excel_escapes_from(&mut cur, run_start);
                    }
                    in_t = false;
                }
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
        // 27..=36 and 50..=58 are the East Asian locale date and time formats.
        14..=22 | 27..=36 | 45 | 47 | 50..=58 => CellNumFormat::DateTime,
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

fn parse_formula_kind(e: &BytesStart<'_>) -> FormulaKind {
    let (mut kind, mut index, mut range, mut is_anchor) = (None, None, None, false);
    for attr in e.attributes().flatten() {
        match local_xml_name(attr.key.as_ref()) {
            "t" => kind = Some(attr.value.trim().to_string()),
            "si" => index = attr.value.trim().parse::<u32>().ok(),
            "ref" => {
                is_anchor = true;
                range = parse_dimension_bounds(&attr.value);
            }
            _ => {}
        }
    }
    match (kind.as_deref(), index, range) {
        (Some("shared"), Some(index), _) => FormulaKind::Shared { index, is_anchor },
        (Some("array"), _, Some(range)) => FormulaKind::Array(range),
        _ => FormulaKind::Normal,
    }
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
        CellType::Str => (
            normalize_cell_whitespace(&decode_excel_escapes(&cell.value)),
            false,
        ),
        CellType::DateIso => (normalize_cell_whitespace(&cell.value), false),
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
    // Self-closing `<f/>` and `<c/>` can carry a shared or array formula, so handle them like any
    // other element.
    reader.config_mut().expand_empty_elements = true;
    let mut buf = Vec::new();
    let mut formulas = SheetFormulas::default();
    let mut sheet_bounds = SheetBounds::default();
    let mut in_sheet_data = false;
    let (mut current_row, mut next_col) = (0u64, 1u64);
    let mut active: Option<ActiveCell> = None;
    let mut window = SheetWindow::default();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match local_xml_name(e.name().as_ref()) {
                "dimension" => {
                    for attr in e.attributes().flatten() {
                        if local_xml_name(attr.key.as_ref()) == "ref"
                            && let Some(((r0, c0), (r1, c1))) = parse_dimension_bounds(&attr.value)
                        {
                            sheet_bounds.include(r0, c0)?;
                            sheet_bounds.include(r1, c1)?;
                        }
                    }
                }
                "sheetData" => in_sheet_data = true,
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
                    let (cell_ref, cell_type, style_idx) = parse_cell_attrs(&e);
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
                        if let (Ok(row), Ok(col)) =
                            (usize::try_from(r1 - 1), usize::try_from(c1 - 1))
                        {
                            let keep = window.contains(row, col);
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
                                formula_kind: FormulaKind::Normal,
                                inline_text: String::new(),
                                inline_run_start: 0,
                            });
                        }
                    }
                }
                tag => {
                    if let Some(cell) = active.as_mut() {
                        match tag {
                            "v" if !cell.in_inline_str => cell.field = Some(CellField::Value),
                            "f" if !cell.in_inline_str && ctx.include_formulas => {
                                cell.field = Some(CellField::Formula);
                                cell.formula_kind = parse_formula_kind(&e);
                                if matches!(cell.formula_kind, FormulaKind::Shared { .. }) {
                                    cell.has_content = true;
                                }
                            }
                            "is" => cell.in_inline_str = true,
                            "rPh" if cell.in_inline_str => cell.phonetic_depth += 1,
                            "t" if cell.in_inline_str && cell.phonetic_depth == 0 => {
                                cell.field = Some(CellField::InlineText);
                                cell.inline_run_start = cell.inline_text.len();
                            }
                            _ => {}
                        }
                    }
                }
            },
            Ok(Event::Text(t)) => {
                if let Some(cell) = active.as_mut()
                    && let Some(field) = cell.field
                {
                    if cell.captures_text() {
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
                    if cell.captures_text() {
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
                    if cell.captures_text() {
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
                        if cell.field == Some(CellField::InlineText) {
                            decode_excel_escapes_from(&mut cell.inline_text, cell.inline_run_start);
                        }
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
                        formulas.record(&cell);
                        if cell.keep {
                            let (display, numeric) = format_parsed_cell(&cell, ctx);
                            let formula = formulas.resolve(&cell)?;
                            if !display.is_empty() || formula.is_some() {
                                window.push(ParsedCell {
                                    row: cell.row,
                                    col: cell.col,
                                    display,
                                    numeric,
                                    formula,
                                })?;
                            }
                        } else if cell.has_content {
                            window.extend(cell.row, cell.col);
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

    Ok(window.finish(name.to_string()))
}

fn is_zip_magic(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(..4),
        Some(b"PK\x03\x04" | b"PK\x05\x06" | b"PK\x07\x08")
    )
}

fn is_worksheet_xml_part(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.starts_with("worksheets/") || lower.contains("/worksheets/")) && lower.ends_with(".xml")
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

pub(super) fn format_float_cell(v: f64) -> String {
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

pub(super) fn format_excel_serial(serial: f64, is_duration: bool, is_1904: bool) -> String {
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

fn leading_excel_escape(raw: &str) -> Option<u16> {
    let hex = raw
        .as_bytes()
        .get(..EXCEL_ESCAPE_LEN)?
        .strip_prefix(b"_x")?
        .strip_suffix(b"_")?;
    if !hex.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u16::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()
}

/// Decodes Excel's `_xHHHH_` escapes, where each escape is one UTF-16 code unit. A literal
/// underscore that would otherwise start an escape is itself stored as `_x005F_`.
fn decode_excel_escapes(raw: &str) -> Cow<'_, str> {
    if !raw.contains("_x") {
        return Cow::Borrowed(raw);
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(pos) = rest.find("_x") {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        // Collect adjacent escapes so surrogate pairs decode together.
        let mut units = Vec::new();
        while let Some(unit) = leading_excel_escape(rest) {
            units.push(unit);
            rest = &rest[EXCEL_ESCAPE_LEN..];
        }
        if units.is_empty() {
            out.push_str("_x");
            rest = &rest[2..];
        } else {
            out.extend(
                char::decode_utf16(units).map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER)),
            );
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Decodes escapes in the text run that starts at byte `start` of `buf`.
fn decode_excel_escapes_from(buf: &mut String, start: usize) {
    if let Cow::Owned(decoded) = decode_excel_escapes(&buf[start..]) {
        buf.truncate(start);
        buf.push_str(&decoded);
    }
}

/// One side of an A1-style reference: a cell (`B$2`), a column (`$B`) or a row (`2`).
/// Each axis is `(is_absolute, one_based_index)`.
#[derive(Clone, Copy)]
struct A1Ref {
    col: Option<(bool, i64)>,
    row: Option<(bool, i64)>,
}

impl A1Ref {
    fn parse(token: &str) -> Option<Self> {
        let (first_absolute, rest) = split_dollar(token);
        let letters = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
        let (letters, rest) = rest.split_at(letters);
        if letters.is_empty() {
            return Some(Self {
                col: None,
                row: Some((first_absolute, parse_a1_row(rest)?)),
            });
        }
        if letters.len() > 3 {
            return None;
        }
        let col = letters.bytes().fold(0, |acc, b| {
            acc * 26 + i64::from(b.to_ascii_uppercase() - b'A') + 1
        });
        if col > EXCEL_MAX_COLS {
            return None;
        }
        let row = if rest.is_empty() {
            None
        } else {
            let (row_absolute, digits) = split_dollar(rest);
            Some((row_absolute, parse_a1_row(digits)?))
        };
        Some(Self {
            col: Some((first_absolute, col)),
            row,
        })
    }

    fn is_cell(self) -> bool {
        self.col.is_some() && self.row.is_some()
    }

    fn same_kind(self, other: Self) -> bool {
        self.col.is_some() == other.col.is_some() && self.row.is_some() == other.row.is_some()
    }

    /// Moves the relative axes, or returns `None` if that leaves the worksheet.
    fn shifted(self, d_row: i64, d_col: i64) -> Option<String> {
        let shift = |(absolute, index): (bool, i64), delta: i64, max: i64| {
            let index = if absolute { index } else { index + delta };
            (1..=max)
                .contains(&index)
                .then_some((if absolute { "$" } else { "" }, index))
        };
        let mut out = String::new();
        if let Some(col) = self.col {
            let (dollar, col) = shift(col, d_col, EXCEL_MAX_COLS)?;
            out.push_str(dollar);
            out.push_str(&excel_column_name(col as usize - 1));
        }
        if let Some(row) = self.row {
            let (dollar, row) = shift(row, d_row, EXCEL_MAX_ROWS)?;
            out.push_str(dollar);
            out.push_str(&row.to_string());
        }
        Some(out)
    }
}

fn split_dollar(raw: &str) -> (bool, &str) {
    raw.strip_prefix('$').map_or((false, raw), |s| (true, s))
}

fn parse_a1_row(digits: &str) -> Option<i64> {
    if digits.is_empty() || digits.len() > 7 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let row = digits.parse::<i64>().ok()?;
    (1..=EXCEL_MAX_ROWS).contains(&row).then_some(row)
}

/// Bytes of names, numbers and references. Every non-ASCII byte counts, so formula text is only
/// ever split at ASCII characters.
fn is_formula_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'\\' | b'$' | b'?') || !b.is_ascii()
}

fn formula_word_end(bytes: &[u8], start: usize) -> usize {
    bytes[start..]
        .iter()
        .position(|&b| !is_formula_word_byte(b))
        .map_or(bytes.len(), |len| start + len)
}

/// Returns the index after the bracket group opening at `start`. An apostrophe escapes the next
/// character inside structured references.
fn skip_formula_brackets(bytes: &[u8], start: usize) -> usize {
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => i += 1,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// Moves the relative references of a formula by `d_row` rows and `d_col` columns, as Excel does
/// when filling. References that leave the worksheet become `#REF!`. String literals, sheet
/// names, structured references, function names and defined names are copied unchanged.
fn shift_formula(formula: &str, d_row: i64, d_col: i64) -> String {
    if d_row == 0 && d_col == 0 {
        return formula.to_string();
    }
    let bytes = formula.as_bytes();
    let mut out = String::with_capacity(formula.len() + 16);
    let push_ref = |out: &mut String, shifted: Option<String>| {
        out.push_str(shifted.as_deref().unwrap_or("#REF!"));
    };
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        match bytes[i] {
            quote @ (b'"' | b'\'') => {
                // A doubled quote reads as two adjacent literals, which copies the same text.
                i = bytes[i + 1..]
                    .iter()
                    .position(|&b| b == quote)
                    .map_or(bytes.len(), |len| start + len + 2);
                out.push_str(&formula[start..i]);
            }
            b'[' => {
                i = skip_formula_brackets(bytes, i);
                out.push_str(&formula[start..i]);
            }
            b if is_formula_word_byte(b) => {
                i = formula_word_end(bytes, i);
                let word = &formula[start..i];
                let reference = A1Ref::parse(word);
                if let Some(first) = reference
                    && bytes.get(i) == Some(&b':')
                {
                    let end = formula_word_end(bytes, i + 1);
                    if let Some(second) = A1Ref::parse(&formula[i + 1..end]) {
                        let next = bytes.get(end);
                        if next == Some(&b'!') && second.is_cell() {
                            // Sheet span of a 3D reference such as `Q1:Q4!A1`.
                            i = end;
                            out.push_str(&formula[start..i]);
                            continue;
                        }
                        if first.same_kind(second) && !matches!(next, Some(b'(' | b'!' | b'[')) {
                            i = end;
                            let range = first
                                .shifted(d_row, d_col)
                                .zip(second.shifted(d_row, d_col))
                                .map(|(a, b)| format!("{a}:{b}"));
                            push_ref(&mut out, range);
                            continue;
                        }
                    }
                }
                match reference.filter(|r| r.is_cell()) {
                    // Function, sheet or table names can look like cells: `LOG10(`, `Q1!`.
                    Some(cell) if !matches!(bytes.get(i), Some(b'(' | b'!' | b'[')) => {
                        push_ref(&mut out, cell.shifted(d_row, d_col));
                    }
                    _ => out.push_str(word),
                }
            }
            b => {
                out.push(char::from(b));
                i += 1;
            }
        }
    }
    out
}

pub(super) fn normalize_cell_whitespace(raw: &str) -> String {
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
    use super::{SpreadsheetSheetData, format_float_cell};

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

        // Add-ins are ordinary packages; they are shown but not edited.
        let xlam = super::decode_spreadsheet_preview(Path::new("book.xlam"), &bytes, false)
            .expect("xlam should decode");
        assert_eq!(xlam.format, "XLAM");
        assert_eq!(xlam.sheets[0].rows, xlsx.sheets[0].rows);

        for name in ["old.xls", "old.xla", "bin.xlsb", "calc.ods", "book.xlam"] {
            let err = super::decode_spreadsheet_preview(Path::new(name), b"x", false).unwrap_err();
            assert!(err.contains("default app"), "{name}: {err}");
        }
    }

    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    /// Builds a one-sheet workbook whose workbook part lives at `workbook`. `office_target` is
    /// the `_rels/.rels` target, which is left out entirely when `None`.
    fn build_book(
        workbook: &str,
        office_target: Option<&str>,
        sheet_target: &str,
        sheet_data: &str,
        shared_strings: &str,
        styles: &str,
    ) -> Vec<u8> {
        let (dir, name) = workbook.rsplit_once('/').unwrap_or(("", workbook));
        let part = |rel: &str| super::resolve_rel_target(dir, rel).unwrap();
        let mut entries = vec![
            (
                workbook.to_string(),
                format!(
                    r#"<workbook xmlns:r="{REL_NS}"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#
                ),
            ),
            (
                part(&format!("_rels/{name}.rels")),
                format!(
                    r#"<Relationships><Relationship Id="rId1" Type="{REL_NS}/worksheet" Target="{sheet_target}"/></Relationships>"#
                ),
            ),
            (
                part("worksheets/sheet1.xml"),
                format!("<worksheet><sheetData>{sheet_data}</sheetData></worksheet>"),
            ),
            (
                part("sharedStrings.xml"),
                format!("<sst>{shared_strings}</sst>"),
            ),
            (
                part("styles.xml"),
                format!("<styleSheet>{styles}</styleSheet>"),
            ),
        ];
        if let Some(target) = office_target {
            entries.push((
                "_rels/.rels".to_string(),
                format!(
                    r#"<Relationships><Relationship Id="r1" Type="{REL_NS}/officeDocument" Target="{target}"/></Relationships>"#
                ),
            ));
        }
        let entries: Vec<(&str, &[u8])> = entries
            .iter()
            .map(|(name, data)| (name.as_str(), data.as_bytes()))
            .collect();
        crate::views::preview::tests::build_stored_zip(&entries)
    }

    fn decode_sheet(sheet_data: &str, shared_strings: &str, styles: &str) -> SpreadsheetSheetData {
        let bytes = build_book(
            "xl/workbook.xml",
            Some("xl/workbook.xml"),
            "worksheets/sheet1.xml",
            sheet_data,
            shared_strings,
            styles,
        );
        decode_book(&bytes).expect("workbook should decode")
    }

    fn decode_book(bytes: &[u8]) -> Result<SpreadsheetSheetData, String> {
        super::decode_spreadsheet_preview(std::path::Path::new("book.xlsx"), bytes, false)
            .map(|mut data| data.sheets.remove(0))
    }

    fn raw_inputs(sheet: &SpreadsheetSheetData) -> Vec<(&str, &str)> {
        sheet
            .raw_inputs
            .iter()
            .map(|(cell, input)| (cell.as_str(), input.as_str()))
            .collect()
    }

    #[test]
    fn shared_formulas_expand_for_every_dependent_cell() {
        let sheet = decode_sheet(
            r#"<row r="1"><c r="A1"><v>1</v></c><c r="B1"><f t="shared" ref="B1:B3" si="0">A1*2&amp;"A1"</f><v>2</v></c></row>
               <row r="2"><c r="A2"><v>2</v></c><c r="B2"><f t="shared" si="0"/><v>4</v></c></row>
               <row r="3"><c r="A3"><v>3</v></c><c r="B3"><f t="shared" si="0"></f><v>6</v></c><c r="C3"><f t="shared" ref="C3:D3" si="1">SUM($A3:B$3)</f></c><c r="D3"><f si="1" t="shared"/></c></row>
               <row r="4"><c r="B4"><f t="shared" si="9"/><v>8</v></c></row>"#,
            "",
            "",
        );
        assert_eq!(sheet.rows[1][..2], ["2", "4"]);
        assert_eq!(
            raw_inputs(&sheet),
            [
                ("B1", r#"=A1*2&"A1""#),
                ("B2", r#"=A2*2&"A1""#),
                ("B3", r#"=A3*2&"A1""#),
                ("C3", "=SUM($A3:B$3)"),
                ("D3", "=SUM($A3:C$3)"),
            ]
        );
    }

    #[test]
    fn shared_formula_anchor_outside_the_preview_window_still_expands() {
        // AP1 is past the 40-column window that starts at A1.
        let sheet = decode_sheet(
            r#"<row r="1"><c r="A1"><v>1</v></c><c r="AP1"><f t="shared" ref="A1:AP2" si="0">AP5+1</f><v>2</v></c></row>
               <row r="2"><c r="A2"><f t="shared" si="0"/><v>3</v></c></row>"#,
            "",
            "",
        );
        assert_eq!(raw_inputs(&sheet), [("A2", "=A6+1")]);
        assert_eq!(sheet.total_cols, 42);
    }

    #[test]
    fn array_formula_text_applies_to_every_cell_of_its_range() {
        let sheet = decode_sheet(
            r#"<row r="1"><c r="A1"><f t="array" ref="A1:A3">B1:B3*2</f><v>1</v></c><c r="B1"><v>5</v></c></row>
               <row r="2"><c r="A2"><v>2</v></c><c r="B2"><f>B1</f><v>5</v></c></row>
               <row r="3"><c r="A3" s="0"/><c r="B3"><v>5</v></c></row>
               <row r="4"><c r="A4"><v>4</v></c></row>"#,
            "",
            "",
        );
        assert_eq!(
            raw_inputs(&sheet),
            [
                ("A1", "=B1:B3*2"),
                ("A2", "=B1:B3*2"),
                ("A3", "=B1:B3*2"),
                ("B2", "=B1"),
            ]
        );
    }

    #[test]
    fn repeated_formula_text_is_bounded() {
        let long = format!("A1&amp;\"{}\"", "x".repeat(1024 * 1024));
        let dependents: String = (2..=40)
            .map(|row| format!(r#"<row r="{row}"><c r="B{row}"><f t="shared" si="0"/></c></row>"#))
            .collect();
        let bytes = build_book(
            "xl/workbook.xml",
            None,
            "worksheets/sheet1.xml",
            &format!(
                r#"<row r="1"><c r="B1"><f t="shared" ref="B1:B40" si="0">{long}</f></c></row>{dependents}"#
            ),
            "",
            "",
        );
        let err = decode_book(&bytes).expect_err("formula expansion must be capped");
        assert!(err.contains("formulas exceed"), "{err}");
    }

    #[test]
    fn shift_formula_moves_only_relative_references() {
        for (formula, d_row, d_col, expected) in [
            ("A1+$B1+C$1+$D$1", 2, 3, "D3+$B3+F$1+$D$1"),
            ("SUM(A1:B5,E:F,$5:6)", 1, 1, "SUM(B2:C6,F:G,$5:7)"),
            ("Z9", 1, 1, "AA10"),
            // Not references: functions, strings, sheet names, tables, defined names, numbers.
            ("LOG10(A1)+ATAN2(B1,C1)", 1, 0, "LOG10(A2)+ATAN2(B2,C2)"),
            (r#"A1&"A1 ""B2"" '"&B1"#, 1, 0, r#"A2&"A1 ""B2"" '"&B2"#),
            (
                "'It''s A1'!B2+Sheet1!C3+Q1!D4",
                1,
                1,
                "'It''s A1'!C3+Sheet1!D4+Q1!E5",
            ),
            ("SUM(Q1:Q4!A1,'Q1:Q4'!A1)", 1, 0, "SUM(Q1:Q4!A2,'Q1:Q4'!A2)"),
            ("[1]Sheet1!A1+Données!A1", 1, 0, "[1]Sheet1!A2+Données!A2"),
            (
                "SUM(T1[[#This Row],[A1]],T1[a'[A1])+A1",
                1,
                0,
                "SUM(T1[[#This Row],[A1]],T1[a'[A1])+A2",
            ),
            (
                "A1_x+NO1.V+_A1+XFE1+A1048577+ABCD1+1E5+A0",
                1,
                1,
                "A1_x+NO1.V+_A1+XFE1+A1048577+ABCD1+1E5+A0",
            ),
            ("A1:INDEX(B:B,3)", 1, 0, "A2:INDEX(B:B,3)"),
            ("A1:Sheet1!B2", 1, 0, "A2:Sheet1!B3"),
            ("IF(A1=#N/A,#REF!,A1#)", 1, 0, "IF(A2=#N/A,#REF!,A2#)"),
            // References pushed off the sheet.
            ("A1+B2", -1, 0, "#REF!+B1"),
            ("Sheet1!XFD1", 0, 1, "Sheet1!#REF!"),
            ("SUM(A1:A1048576)", 1, 0, "SUM(#REF!)"),
            ("SUM(A:B)+$A$1", 0, -1, "SUM(#REF!)+$A$1"),
            // Malformed input is copied rather than panicking.
            ("\"A1", 1, 0, "\"A1"),
            ("'A1", 1, 0, "'A1"),
            ("T1[A1'", 1, 0, "T1[A1'"),
        ] {
            assert_eq!(
                super::shift_formula(formula, d_row, d_col),
                expected,
                "{formula} by ({d_row}, {d_col})"
            );
        }
    }

    #[test]
    fn east_asian_builtin_formats_are_dates() {
        let ids = [14, 27, 31, 36, 50, 57, 58, 45, 46, 26, 37, 49, 59];
        let xfs: String = ids
            .iter()
            .map(|id| format!(r#"<xf numFmtId="{id}"/>"#))
            .collect();
        let cells: String = (0..ids.len())
            .map(|s| format!(r#"<c s="{s}"><v>46000</v></c>"#))
            .collect();
        let sheet = decode_sheet(
            &format!("<row>{cells}</row>"),
            "",
            &format!("<cellXfs>{xfs}</cellXfs>"),
        );
        let mut expected = vec!["2025-12-09"; 8];
        expected.push("1104000:00:00");
        expected.extend(["46000"; 4]);
        assert_eq!(sheet.rows[0], expected);
    }

    #[test]
    fn workbook_part_is_located_through_package_relationships() {
        let row = r#"<row><c t="s"><v>0</v></c></row>"#;
        let sst = "<si><t>found</t></si>";
        for (workbook, office_target, sheet_target) in [
            ("xl/workbook.xml", None, "worksheets/sheet1.xml"),
            (
                "xl/workbook.xml",
                Some("xl/missing.xml"),
                "worksheets/sheet1.xml",
            ),
            (
                "xl/workbook2.xml",
                Some("xl/workbook2.xml"),
                "worksheets/sheet1.xml",
            ),
            (
                "book/main.xml",
                Some("/book/main.xml"),
                "/book/worksheets/sheet1.xml",
            ),
            ("main.xml", Some("main.xml"), "worksheets/sheet1.xml"),
        ] {
            let bytes = build_book(workbook, office_target, sheet_target, row, sst, "");
            let sheet = decode_book(&bytes).unwrap_or_else(|err| panic!("{workbook}: {err}"));
            assert_eq!(sheet.rows, [["found"]], "{workbook}");
        }

        for (office_target, sheet_target) in [
            ("../xl/workbook.xml", "worksheets/sheet1.xml"),
            ("/xl/../xl/workbook.xml", "worksheets/sheet1.xml"),
            ("xl/workbook.xml", "/xl/../xl/worksheets/sheet1.xml"),
        ] {
            let bytes = build_book(
                "xl/workbook.xml",
                Some(office_target),
                sheet_target,
                row,
                sst,
                "",
            );
            let err = decode_book(&bytes).expect_err("parent traversal must be rejected");
            assert!(err.contains("parent-directory"), "{err}");
        }
    }

    #[test]
    fn worksheet_limits_apply_outside_the_xl_directory() {
        let bytes = build_book(
            "book/main.xml",
            Some("book/main.xml"),
            "worksheets/sheet1.xml",
            r#"<row r="1"><c r="A1"/></row><row r="1000000"><c r="CV1000000"/></row>"#,
            "",
            "",
        );
        let err = super::validate_spreadsheet_zip("xlsx", &bytes)
            .expect_err("sparse sheet must be rejected before decoding");
        assert!(err.contains("dimensions"), "{err}");
    }

    #[test]
    fn excel_character_escapes_decode_in_text_but_not_formulas() {
        for (raw, expected) in [
            ("plain", "plain"),
            ("a_x000D_b", "a\rb"),
            ("_x005F_x000D_", "_x000D_"),
            ("_xD83D__xDE00_!", "\u{1F600}!"),
            ("_xD83D_x_xDE00_", "\u{FFFD}x\u{FFFD}"),
            ("_x_x0041__x00e9_", "_xA\u{e9}"),
            ("_x00G0_ _x000D _X000D_ é_x", "_x00G0_ _x000D _X000D_ é_x"),
        ] {
            assert_eq!(super::decode_excel_escapes(raw), expected, "{raw}");
        }

        let sheet = decode_sheet(
            "<row><c t=\"s\"><v>0</v></c><c t=\"s\"><v>1</v></c><c t=\"str\"><f>\"_x0041_\"</f><v>a_x000D_\nb</v></c><c t=\"inlineStr\"><is><r><t>q_x000D_\nz</t></r><r><t>_x0021_</t></r></is></c></row>",
            "<si><t>line1_x000D_\nline2</t></si><si><r><t>_x00</t></r><r><t>41_</t></r></si>",
            "",
        );
        assert_eq!(sheet.rows[0], ["line1 line2", "_x0041_", "a b", "q z!"]);
        assert_eq!(raw_inputs(&sheet), [("C1", "=\"_x0041_\"")]);
    }
}
