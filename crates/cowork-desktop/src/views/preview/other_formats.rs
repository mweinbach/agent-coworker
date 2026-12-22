//! Preview readers for spreadsheets that are not Office Open XML: `.xls`, `.xlsb`, and `.ods`.
//!
//! `calamine` parses the two binary Excel formats. It expands each `.xls` sheet into a full grid,
//! so cells the preview cannot show are blanked before it sees the file. OpenDocument files store
//! the text of every cell as the author saw it, which is read directly.

use std::io::{Cursor, Read, Seek, Write as _};

use calamine::{DataType, Reader as _, Sheet, SheetType, Xls, Xlsb, open_workbook_from_rs};
use quick_xml::events::{BytesStart, Event};

use super::decoder::{
    DecodedBook, EXCEL_MAX_COLS, EXCEL_MAX_ROWS, MAX_ZIP_ENTRY_BYTES, ParsedCell, SheetWindow,
    ZipXmlReader, format_excel_serial, format_float_cell, local_xml_name,
    normalize_cell_whitespace, push_xml_ref, push_xml_text, read_zip_xml, unescape_xml_str,
};
use super::state::{MAX_PREVIEW_COLS, MAX_PREVIEW_ROWS, MAX_SHEET_TABS};

const COMPOUND_FILE_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const PASSWORD_PROTECTED: &str = "the workbook is password protected";
/// Room for the 32,767 characters a cell can hold.
const MAX_CELL_TEXT_BYTES: usize = 128 * 1024;

/// Whether the bytes are an OLE compound file: an `.xls` workbook or an encrypted package.
pub(super) fn is_compound_file(bytes: &[u8]) -> bool {
    bytes.starts_with(&COMPOUND_FILE_MAGIC)
}

/// The name of each sheet in workbook order, or `None` for charts, macros, and dialogs.
fn worksheet_names(sheets: &[Sheet]) -> Vec<Option<String>> {
    sheets
        .iter()
        .map(|sheet| (sheet.typ == SheetType::WorkSheet).then(|| sheet.name.clone()))
        .collect()
}

fn format_cell(value: &impl DataType, date1904: bool) -> (String, bool) {
    if let Some(v) = value.get_int() {
        (v.to_string(), true)
    } else if let Some(v) = value.get_float() {
        (format_float_cell(v), true)
    } else if let Some(v) = value.get_datetime() {
        (
            format_excel_serial(v.as_f64(), v.is_duration(), date1904),
            false,
        )
    } else if let Some(v) = value.get_bool() {
        (if v { "TRUE" } else { "FALSE" }.to_string(), false)
    } else if let Some(v) = value.get_error() {
        (v.to_string(), false)
    } else if let Some(v) = value
        .get_string()
        .or_else(|| value.get_datetime_iso())
        .or_else(|| value.get_duration_iso())
    {
        (normalize_cell_whitespace(v), false)
    } else {
        (String::new(), false)
    }
}

fn push_value(
    window: &mut SheetWindow,
    (row, col): (u32, u32),
    value: &impl DataType,
    date1904: bool,
) -> Result<(), String> {
    let (row, col) = (row as usize, col as usize);
    if value.is_empty() {
        return Ok(());
    }
    if !window.contains(row, col) {
        window.extend(row, col);
        return Ok(());
    }
    let (display, numeric) = format_cell(value, date1904);
    if display.is_empty() {
        return Ok(());
    }
    window.push(ParsedCell {
        row,
        col,
        display,
        numeric,
        formula: None,
    })
}

pub(super) fn decode_xlsb(bytes: &[u8]) -> Result<DecodedBook, String> {
    let mut book: Xlsb<_> = open_workbook_from_rs(Cursor::new(bytes))
        .map_err(|err: calamine::XlsbError| err.to_string())?;
    let date1904 = book.has_1904_epoch();
    let names: Vec<String> = worksheet_names(book.sheets_metadata())
        .into_iter()
        .flatten()
        .collect();
    let total_sheets = names.len();
    let mut sheets = Vec::with_capacity(total_sheets.min(MAX_SHEET_TABS));
    for name in names.into_iter().take(MAX_SHEET_TABS) {
        let mut window = SheetWindow::default();
        let in_sheet = |err: calamine::XlsbError| format!("sheet \"{name}\": {err}");
        let mut cells = book.worksheet_cells_reader(&name).map_err(in_sheet)?;
        while let Some(cell) = cells.next_cell().map_err(in_sheet)? {
            push_value(&mut window, cell.get_position(), cell.get_value(), date1904)?;
        }
        sheets.push(window.finish(name));
    }
    Ok(DecodedBook {
        sheets,
        total_sheets,
    })
}

pub(super) fn decode_xls(bytes: &[u8]) -> Result<DecodedBook, String> {
    let mut stream = read_workbook_stream(bytes)?;
    let extents = blank_hidden_cells(&mut stream)?;
    let trimmed = write_workbook_stream(&stream).map_err(|err| err.to_string())?;
    drop(stream);

    let mut book: Xls<_> =
        open_workbook_from_rs(Cursor::new(trimmed)).map_err(|err| match err {
            calamine::XlsError::Password => PASSWORD_PROTECTED.to_string(),
            err => err.to_string(),
        })?;
    let date1904 = book.has_1904_epoch();
    let names = worksheet_names(book.sheets_metadata());
    let total_sheets = names.iter().flatten().count();
    let mut sheets = Vec::with_capacity(total_sheets.min(MAX_SHEET_TABS));
    let shown = names
        .into_iter()
        .zip(extents)
        .filter_map(|(name, extent)| Some((name?, extent)))
        .take(MAX_SHEET_TABS);
    for (name, extent) in shown {
        let mut window = SheetWindow::default();
        let range = book
            .worksheet_range(&name)
            .map_err(|err| format!("sheet \"{name}\": {err}"))?;
        if let Some((first_row, first_col)) = range.start() {
            for (row, col, value) in range.used_cells() {
                let position = (first_row + row as u32, first_col + col as u32);
                push_value(&mut window, position, value, date1904)?;
            }
        }
        // The blanked cells still count towards the size shown above the grid.
        if let Some(extent) = extent {
            window.extend(extent.first_row, extent.first_col);
            window.extend(extent.last_row, extent.last_col);
        }
        sheets.push(window.finish(name));
    }
    Ok(DecodedBook {
        sheets,
        total_sheets,
    })
}

fn read_workbook_stream(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut container =
        cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|err| err.to_string())?;
    if container.is_stream("EncryptedPackage") {
        return Err(PASSWORD_PROTECTED.to_string());
    }
    let name = ["Workbook", "Book"]
        .into_iter()
        .find(|name| container.is_stream(name))
        .ok_or("the file has no workbook")?;
    let mut stream = Vec::new();
    container
        .open_stream(name)
        .and_then(|mut entry| entry.read_to_end(&mut stream))
        .map_err(|err| err.to_string())?;
    Ok(stream)
}

fn write_workbook_stream(stream: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut container = cfb::CompoundFile::create(Cursor::new(Vec::new()))?;
    container.create_stream("Workbook")?.write_all(stream)?;
    container.flush()?;
    Ok(container.into_inner().into_inner())
}

const RECORD_FORMULA: u16 = 0x0006;
const RECORD_EOF: u16 = 0x000A;
const RECORD_BOUND_SHEET: u16 = 0x0085;
const RECORD_MUL_RK: u16 = 0x00BD;
const RECORD_BLANK: u16 = 0x0201;
const RECORD_STRING: u16 = 0x0207;
const RECORD_BOF: u16 = 0x0809;

/// Cells with content in one `.xls` sheet, before any are blanked.
#[derive(Clone, Copy)]
struct SheetExtent {
    first_row: usize,
    first_col: usize,
    last_row: usize,
    last_col: usize,
}

/// A cell record in the workbook stream.
struct CellRecord {
    offset: usize,
    row: usize,
    col: usize,
    last_col: usize,
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    let pair = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([pair[0], pair[1]]))
}

/// The type and body of the record at `offset`, or `None` at the end of the stream.
fn record_at(stream: &[u8], offset: usize) -> Option<(u16, &[u8])> {
    let kind = u16_at(stream, offset)?;
    let len = usize::from(u16_at(stream, offset + 2)?);
    Some((kind, stream.get(offset + 4..offset + 4 + len)?))
}

/// Turns every cell record outside the preview window into an unused blank cell. Returns the
/// original extent of each sheet, in workbook order.
fn blank_hidden_cells(stream: &mut [u8]) -> Result<Vec<Option<SheetExtent>>, String> {
    let mut starts = Vec::new();
    let mut worksheets = 0;
    let mut offset = 0;
    while let Some((kind, body)) = record_at(stream, offset) {
        match kind {
            RECORD_BOUND_SHEET => {
                let start = body
                    .first_chunk::<4>()
                    .ok_or("a sheet entry is incomplete")?;
                let is_worksheet = body.get(5) == Some(&0);
                worksheets += usize::from(is_worksheet);
                let shown = is_worksheet && worksheets <= MAX_SHEET_TABS;
                starts.push((u32::from_le_bytes(*start) as usize, shown));
            }
            RECORD_EOF => break,
            _ => {}
        }
        offset += 4 + body.len();
    }

    let mut extents = Vec::with_capacity(starts.len());
    // Sheets never overlap, so reading them all covers the stream at most once.
    let mut unread = stream.len();
    for (start, shown) in starts {
        let (cells, read) = sheet_cells(stream, start);
        unread = unread
            .checked_sub(read)
            .ok_or("the workbook's sheets overlap")?;
        let extent = cells
            .iter()
            .fold(None, |extent: Option<SheetExtent>, cell| {
                let seen = extent.unwrap_or(SheetExtent {
                    first_row: cell.row,
                    first_col: cell.col,
                    last_row: cell.row,
                    last_col: cell.last_col,
                });
                Some(SheetExtent {
                    first_row: seen.first_row.min(cell.row),
                    first_col: seen.first_col.min(cell.col),
                    last_row: seen.last_row.max(cell.row),
                    last_col: seen.last_col.max(cell.last_col),
                })
            });
        if let Some(extent) = extent {
            for cell in cells {
                if !shown
                    || cell.row >= extent.first_row + MAX_PREVIEW_ROWS
                    || cell.col >= extent.first_col + MAX_PREVIEW_COLS
                {
                    stream[cell.offset..cell.offset + 2]
                        .copy_from_slice(&RECORD_BLANK.to_le_bytes());
                }
            }
        }
        extents.push(extent);
    }
    Ok(extents)
}

/// Lists the cell records of the sheet at `start` and how many bytes were read.
fn sheet_cells(stream: &[u8], start: usize) -> (Vec<CellRecord>, usize) {
    let mut cells = Vec::new();
    let mut offset = start;
    let mut in_sheet = false;
    // Charts placed on the sheet are nested streams with cell records of their own.
    let mut nested = 0usize;
    let mut formula_cell = None;
    while let Some((kind, body)) = record_at(stream, offset) {
        let record = offset;
        offset += 4 + body.len();
        match kind {
            RECORD_BOF if in_sheet => nested += 1,
            RECORD_BOF => in_sheet = true,
            RECORD_EOF if nested > 0 => nested -= 1,
            RECORD_EOF => break,
            _ if nested > 0 => {}
            // The text result of the formula before it.
            RECORD_STRING => {
                if let Some((row, col)) = formula_cell {
                    cells.push(CellRecord {
                        offset: record,
                        row,
                        col,
                        last_col: col,
                    });
                }
            }
            // Formula, LabelSst, RString, Number, Label, BoolErr, Rk, MulRk
            RECORD_FORMULA | 0x00FD | 0x00D6 | 0x0203 | 0x0204 | 0x0205 | 0x027E
            | RECORD_MUL_RK => {
                let (Some(row), Some(col)) = (u16_at(body, 0), u16_at(body, 2)) else {
                    continue;
                };
                let (row, col) = (usize::from(row), usize::from(col));
                let last_col = (kind == RECORD_MUL_RK)
                    .then(|| u16_at(body, body.len() - 2))
                    .flatten()
                    .map_or(col, |last| usize::from(last).max(col));
                if kind == RECORD_FORMULA {
                    formula_cell = Some((row, col));
                }
                cells.push(CellRecord {
                    offset: record,
                    row,
                    col,
                    last_col,
                });
            }
            _ => {}
        }
    }
    (cells, offset - start)
}

/// Reads an OpenDocument spreadsheet, or returns `None` when the archive is something else.
pub(super) fn decode_ods<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
) -> Result<Option<DecodedBook>, String> {
    let encrypted = read_zip_xml(
        archive,
        "META-INF/manifest.xml",
        MAX_ZIP_ENTRY_BYTES,
        has_encrypted_part,
    )?;
    if encrypted == Some(true) {
        return Err(PASSWORD_PROTECTED.to_string());
    }
    read_zip_xml(
        archive,
        "content.xml",
        MAX_ZIP_ENTRY_BYTES,
        parse_ods_content,
    )
}

fn has_encrypted_part<R: Read>(reader: &mut ZipXmlReader<'_, R>) -> Result<bool, String> {
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e))
                if local_xml_name(e.name().as_ref()) == "encryption-data" =>
            {
                return Ok(true);
            }
            Ok(Event::Eof) => return Ok(false),
            Err(err) => return Err(format!("invalid manifest XML: {err}")),
            _ => {}
        }
        buf.clear();
    }
}

#[derive(Default)]
struct OdsSheet {
    name: String,
    window: SheetWindow,
    next_row: usize,
    /// A saved copy of a sheet from another file, which the author does not see.
    is_external_copy: bool,
}

#[derive(Default)]
struct OdsRow {
    repeat: usize,
    next_col: usize,
    cells: Vec<OdsCell>,
}

#[derive(Default)]
struct OdsCell {
    col: usize,
    repeat: usize,
    /// Hidden beneath a merged cell.
    covered: bool,
    kind: String,
    value: String,
    /// The cell as displayed, one line per paragraph. Some writers only store the value.
    text: Option<String>,
    /// Where the current paragraph starts in `text`.
    paragraph_start: usize,
}

impl OdsCell {
    fn new(e: &BytesStart<'_>, col: usize) -> Self {
        let mut cell = Self {
            col,
            repeat: 1,
            covered: local_xml_name(e.name().as_ref()) == "covered-table-cell",
            ..Default::default()
        };
        for attr in e.attributes().flatten() {
            match attr.key.as_ref() {
                "table:number-columns-repeated" => cell.repeat = parse_repeat(&attr.value),
                "office:value-type" => cell.kind = unescape_xml_str(&attr.value),
                "office:value"
                | "office:date-value"
                | "office:time-value"
                | "office:boolean-value"
                | "office:string-value" => {
                    cell.value = unescape_xml_str(&attr.value);
                }
                _ => {}
            }
        }
        cell.repeat = cell
            .repeat
            .min((EXCEL_MAX_COLS as usize).saturating_sub(col));
        cell
    }

    fn start_paragraph(&mut self) {
        let text = match &mut self.text {
            Some(text) => {
                text.push('\n');
                text
            }
            none => none.insert(String::new()),
        };
        self.paragraph_start = text.len();
    }

    /// Appends document text. A line break in the XML is only layout and reads as one space.
    /// Repeated spaces are kept: LibreOffice writes them as they are, not as `text:s`.
    fn push_text(&mut self, raw: &str) {
        let Some(text) = &mut self.text else { return };
        let mut rest = raw;
        while !rest.is_empty() && text.len() < MAX_CELL_TEXT_BYTES {
            let is_space = |ch: char| matches!(ch, ' ' | '\t' | '\r' | '\n');
            let starts_with_space = rest.starts_with(is_space);
            let end = rest
                .find(|ch| is_space(ch) != starts_with_space)
                .unwrap_or(rest.len());
            let (run, tail) = rest.split_at(end);
            rest = tail;
            if !starts_with_space || !run.contains(['\t', '\r', '\n']) {
                let room = MAX_CELL_TEXT_BYTES - text.len();
                text.push_str(&run[..run.floor_char_boundary(room)]);
            } else if text.len() > self.paragraph_start && !text.ends_with(' ') {
                text.push(' ');
            }
        }
    }

    fn push_repeated(&mut self, ch: char, count: usize) {
        if let Some(text) = &mut self.text {
            let room = MAX_CELL_TEXT_BYTES.saturating_sub(text.len());
            text.extend(std::iter::repeat_n(ch, count.min(room)));
        }
    }

    fn display(&self) -> (String, bool) {
        let numeric = matches!(self.kind.as_str(), "float" | "percentage" | "currency");
        let display = match (&self.text, self.kind.as_str()) {
            (Some(text), _) => normalize_cell_whitespace(text),
            (None, "boolean") => self.value.to_ascii_uppercase(),
            (None, _) if numeric => self
                .value
                .trim()
                .parse::<f64>()
                .map_or_else(|_| self.value.clone(), format_float_cell),
            (None, _) => normalize_cell_whitespace(&self.value),
        };
        (display, numeric)
    }
}

fn parse_repeat(raw: &str) -> usize {
    raw.trim().parse::<usize>().unwrap_or(1).max(1)
}

impl OdsSheet {
    fn new(e: &BytesStart<'_>) -> Self {
        let name = e
            .attributes()
            .flatten()
            .find(|attr| attr.key.as_ref() == "table:name")
            .map(|attr| unescape_xml_str(&attr.value))
            .unwrap_or_default();
        Self {
            name,
            ..Default::default()
        }
    }

    fn finish_row(&mut self, row: OdsRow) -> Result<(), String> {
        let first_row = self.next_row;
        let repeat = row
            .repeat
            .min((EXCEL_MAX_ROWS as usize).saturating_sub(first_row));
        self.next_row += repeat;
        if repeat == 0 {
            return Ok(());
        }
        for cell in &row.cells {
            let (display, numeric) = cell.display();
            if display.is_empty() || cell.repeat == 0 {
                continue;
            }
            for r in first_row..first_row + repeat {
                if !self.window.contains(r, cell.col) {
                    break;
                }
                for c in cell.col..cell.col + cell.repeat {
                    if !self.window.contains(r, c) {
                        break;
                    }
                    self.window.push(ParsedCell {
                        row: r,
                        col: c,
                        display: display.clone(),
                        numeric,
                        formula: None,
                    })?;
                }
            }
            self.window
                .extend(first_row + repeat - 1, cell.col + cell.repeat - 1);
        }
        Ok(())
    }
}

fn parse_ods_content<R: Read>(reader: &mut ZipXmlReader<'_, R>) -> Result<DecodedBook, String> {
    // Cells and rows without content are usually self-closing.
    reader.config_mut().expand_empty_elements = true;
    let xml_err = |err: quick_xml::Error| format!("invalid spreadsheet XML: {err}");
    let mut buf = Vec::new();
    let mut skipped = Vec::new();
    let mut book = DecodedBook {
        sheets: Vec::new(),
        total_sheets: 0,
    };
    let mut sheet: Option<OdsSheet> = None;
    let mut row: Option<OdsRow> = None;
    let mut cell: Option<OdsCell> = None;
    let mut in_paragraph = false;

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf).map_err(xml_err)? {
            Event::Start(e) => {
                let qname = e.name();
                let raw_name = qname.as_ref();
                // Comments, pictures, and controls carry text that is not cell content, and links
                // to other files carry whole tables.
                if raw_name.starts_with("draw:")
                    || matches!(
                        raw_name,
                        "office:annotation"
                            | "office:forms"
                            | "table:shapes"
                            | "table:dde-links"
                            | "table:tracked-changes"
                            | "text:ruby-text"
                    )
                {
                    skipped.clear();
                    reader
                        .read_to_end_into(qname, &mut skipped)
                        .map_err(xml_err)?;
                    continue;
                }
                match raw_name {
                    "table:table" if sheet.is_none() => sheet = Some(OdsSheet::new(&e)),
                    "table:table-source" => {
                        if let Some(sheet) = &mut sheet {
                            sheet.is_external_copy = true;
                        }
                    }
                    "table:table-row" if sheet.is_some() => {
                        let repeat = e
                            .attributes()
                            .flatten()
                            .find(|attr| attr.key.as_ref() == "table:number-rows-repeated")
                            .map_or(1, |attr| parse_repeat(&attr.value));
                        row = Some(OdsRow {
                            repeat,
                            ..Default::default()
                        });
                    }
                    "table:table-cell" | "table:covered-table-cell" => {
                        if let Some(row) = &mut row {
                            let started = OdsCell::new(&e, row.next_col);
                            row.next_col += started.repeat;
                            cell = Some(started);
                        }
                    }
                    "text:p" | "text:h" => {
                        if let Some(cell) = &mut cell {
                            cell.start_paragraph();
                            in_paragraph = true;
                        }
                    }
                    "text:s" if in_paragraph => {
                        let count = e
                            .attributes()
                            .flatten()
                            .find(|attr| attr.key.as_ref() == "text:c")
                            .map_or(1, |attr| parse_repeat(&attr.value));
                        if let Some(cell) = &mut cell {
                            cell.push_repeated(' ', count);
                        }
                    }
                    "text:tab" | "text:line-break" if in_paragraph => {
                        if let Some(cell) = &mut cell {
                            cell.push_repeated('\n', 1);
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(t) if in_paragraph => {
                if let Some(cell) = &mut cell {
                    let mut text = String::new();
                    push_xml_text(&mut text, &t);
                    cell.push_text(&text);
                }
            }
            Event::GeneralRef(g) if in_paragraph => {
                if let Some(cell) = &mut cell {
                    let mut text = String::new();
                    push_xml_ref(&mut text, &g);
                    cell.push_text(&text);
                }
            }
            Event::End(e) => match e.name().as_ref() {
                "text:p" | "text:h" => in_paragraph = false,
                "table:table-cell" | "table:covered-table-cell" => {
                    in_paragraph = false;
                    if let (Some(row), Some(cell)) = (&mut row, cell.take())
                        && !cell.covered
                    {
                        row.cells.push(cell);
                    }
                }
                "table:table-row" => {
                    if let (Some(sheet), Some(row)) = (&mut sheet, row.take()) {
                        sheet.finish_row(row)?;
                    }
                }
                "table:table" => {
                    if let Some(done) = sheet.take().filter(|sheet| !sheet.is_external_copy) {
                        book.total_sheets += 1;
                        if book.sheets.len() < MAX_SHEET_TABS {
                            book.sheets.push(done.window.finish(done.name));
                        }
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(book)
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write as _};
    use std::path::Path;

    use super::super::decoder::decode_spreadsheet_preview;
    use super::super::state::{SpreadsheetPreviewData, SpreadsheetSheetData};
    use super::super::tests::build_stored_zip;

    // Both files were saved by LibreOffice from the same workbook.
    const XLS: &[u8] = include_bytes!("../../../tests/fixtures/spreadsheets/workbook.xls");
    const ODS: &[u8] = include_bytes!("../../../tests/fixtures/spreadsheets/workbook.ods");

    fn decode(name: &str, bytes: &[u8]) -> Result<SpreadsheetPreviewData, String> {
        decode_spreadsheet_preview(Path::new(name), bytes, false)
    }

    fn assert_shared_content(book: &SpreadsheetPreviewData) {
        let names: Vec<&str> = book.sheets.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Sales", "Notes & more", "Long"]);
        assert_eq!(book.total_sheets, 3);

        let notes = &book.sheets[1];
        assert_eq!((notes.total_rows, notes.total_cols), (4, 5));
        assert_eq!(notes.rows[0], [""; 5]);
        assert_eq!(notes.rows[2][1..4], ["Größe — 東京"; 3]);
        // The comment on this cell is not part of its text.
        assert_eq!(notes.rows[2][4], "First line Second   line");
        assert_eq!(notes.rows[3][1..], ["#DIV/0!", "Merged", "", ""]);

        let long = &book.sheets[2];
        assert_eq!((long.total_rows, long.total_cols), (1200, 49));
        assert_eq!(long.headers.len(), 40);
        assert!(long.rows_truncated && long.cols_truncated);
        assert_eq!(long.rows[0][39], "wide");
        assert_eq!(long.rows[249][0], "250");
    }

    #[test]
    fn xls_workbook_opens_with_values_dates_and_true_size() {
        let book = decode("workbook.xls", XLS).unwrap();
        assert_eq!(book.format, "XLS");
        assert_shared_content(&book);
        let sales = &book.sheets[0];
        assert_eq!(sales.rows[0], ["Region", "Date", "Revenue", "Share"]);
        assert_eq!(sales.rows[1], ["North", "2026-01-15", "1234.5", "0.25"]);
        assert_eq!(sales.rows[5], ["Total", "", "99579.93", "TRUE"]);
    }

    #[test]
    fn ods_workbook_shows_cells_as_the_author_formatted_them() {
        let book = decode("workbook.ods", ODS).unwrap();
        assert_eq!(book.format, "ODS");
        assert_shared_content(&book);
        let sales = &book.sheets[0];
        assert_eq!(sales.rows[1], ["North", "2026-01-15", "$1,234.50", "25.0%"]);
        assert_eq!(sales.rows[5], ["Total", "", "$99,579.93", "TRUE"]);
        assert_eq!(
            sales.col_alignments[2],
            super::super::state::SpreadsheetCellAlign::Right
        );
    }

    #[test]
    fn the_contents_decide_the_reader_when_the_extension_is_wrong() {
        assert_eq!(decode("export.xlsx", XLS).unwrap().format, "XLS");
        assert_eq!(decode("export.xls", ODS).unwrap().format, "ODS");
        let err = decode("report.xls", b"<html><table></table></html>").unwrap_err();
        assert!(err.contains("web page or text export"), "{err}");
    }

    fn ods(content: &str) -> Vec<u8> {
        let content = format!(
            r#"<office:document-content><office:body><office:spreadsheet>{content}</office:spreadsheet></office:body></office:document-content>"#
        );
        build_stored_zip(&[("content.xml", content.as_bytes())])
    }

    fn ods_sheet(content: &str) -> SpreadsheetSheetData {
        decode("t.ods", &ods(content)).unwrap().sheets.remove(0)
    }

    #[test]
    fn ods_repeats_are_counted_without_being_expanded() {
        // Editors pad sheets with empty rows, which are not content.
        let sheet = ods_sheet(
            r#"<table:table table:name="S">
            <table:table-row table:number-rows-repeated="900000"><table:table-cell table:number-columns-repeated="16384" office:value-type="float" office:value="7"/></table:table-row>
            <table:table-row table:number-rows-repeated="4000000000"><table:table-cell table:number-columns-repeated="4000000000"/></table:table-row>
            </table:table>"#,
        );
        assert_eq!((sheet.total_rows, sheet.total_cols), (900_000, 16_384));
        assert_eq!((sheet.rows.len(), sheet.headers.len()), (250, 40));
        assert!(sheet.rows.iter().flatten().all(|v| v == "7"));

        // A space count far beyond what a cell can hold.
        let sheet = ods_sheet(
            r#"<table:table table:name="S"><table:table-row><table:table-cell><text:p>a<text:s text:c="4000000000"/>b</text:p></table:table-cell></table:table-row></table:table>"#,
        );
        assert_eq!(sheet.rows[0][0].len(), super::MAX_CELL_TEXT_BYTES);

        let long = "x".repeat(100_000);
        let err = decode(
            "t.ods",
            &ods(&format!(
                r#"<table:table table:name="S"><table:table-row table:number-rows-repeated="500"><table:table-cell table:number-columns-repeated="20"><text:p>{long}</text:p></table:table-cell></table:table-row></table:table>"#
            )),
        )
        .unwrap_err();
        assert!(err.contains("size limit"), "{err}");
    }

    #[test]
    fn ods_leaves_out_content_the_author_does_not_see_in_cells() {
        let book = decode(
            "t.ods",
            &ods(
                r#"<table:table table:name="S">
                <table:shapes><draw:frame><draw:text-box><text:p>floating</text:p></draw:text-box></draw:frame></table:shapes>
                <table:table-header-rows><table:table-row><table:table-cell office:value-type="string"><text:p>A &amp; <text:span>B</text:span>
                   C</text:p><draw:frame><text:p>caption</text:p></draw:frame></table:table-cell><table:covered-table-cell><text:p>under</text:p></table:covered-table-cell><table:table-cell office:value-type="boolean" office:boolean-value="false"/></table:table-row></table:table-header-rows>
                </table:table>
                <table:table table:name="'file:///other.ods'#$Data"><table:table-source/><table:table-row><table:table-cell><text:p>cached</text:p></table:table-cell></table:table-row></table:table>
                <table:dde-links><table:dde-link><table:table><table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row></table:table></table:dde-link></table:dde-links>"#,
            ),
        )
        .unwrap();
        assert_eq!(book.total_sheets, 1);
        assert_eq!(book.sheets[0].rows, [["A & B C", "", "FALSE"]]);
    }

    #[test]
    fn password_protected_workbooks_say_so() {
        let mut container = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        container
            .create_stream("EncryptedPackage")
            .unwrap()
            .write_all(b"secret")
            .unwrap();
        let encrypted = container.into_inner().into_inner();
        let manifest = r#"<manifest:manifest><manifest:file-entry><manifest:encryption-data/></manifest:file-entry></manifest:manifest>"#;
        let ods = build_stored_zip(&[
            ("META-INF/manifest.xml", manifest.as_bytes()),
            ("content.xml", b"\x01\x02"),
        ]);
        for (name, bytes) in [
            ("a.xlsx", &encrypted),
            ("a.xlsb", &encrypted),
            ("a.ods", &ods),
        ] {
            let err = decode(name, bytes).unwrap_err();
            assert!(err.contains("password protected"), "{name}: {err}");
        }
    }

    fn xls_record(kind: u16, body: &[u8]) -> Vec<u8> {
        let mut out = kind.to_le_bytes().to_vec();
        out.extend((body.len() as u16).to_le_bytes());
        out.extend(body);
        out
    }

    fn xls_number(row: u16, col: u16, value: f64) -> Vec<u8> {
        let mut body = Vec::new();
        for part in [row, col, 0] {
            body.extend(part.to_le_bytes());
        }
        body.extend(value.to_le_bytes());
        xls_record(0x0203, &body)
    }

    /// A workbook whose sheet entries all point at one sheet stream made of `cells`.
    fn xls(sheet_entries: usize, cells: &[Vec<u8>]) -> Vec<u8> {
        let bof = |kind: u8| xls_record(0x0809, &[0, 6, kind, 0, 0, 0, 0, 0]);
        let eof = xls_record(0x000A, &[]);
        let entry_len = 4 + 10;
        let start = bof(5).len() + entry_len * sheet_entries + eof.len();
        let mut stream = bof(5);
        for index in 0..sheet_entries {
            let mut body = (start as u32).to_le_bytes().to_vec();
            body.extend([0, 0, 2, 0, b'S', b'0' + index as u8]);
            stream.extend(xls_record(0x0085, &body));
        }
        stream.extend(&eof);
        stream.extend(bof(0x10));
        stream.extend(cells.concat());
        stream.extend(&eof);
        super::write_workbook_stream(&stream).unwrap()
    }

    #[test]
    fn xls_far_apart_cells_do_not_allocate_the_area_between_them() {
        let book = decode(
            "sparse.xls",
            &xls(
                1,
                &[
                    xls_number(0, 0, 1.5),
                    // A chart on the sheet has number records of its own.
                    xls_record(0x0809, &[0, 6, 0x20, 0, 0, 0, 0, 0]),
                    xls_number(3, 3, 99.0),
                    xls_record(0x000A, &[]),
                    xls_number(65_535, 255, 2.0),
                ],
            ),
        )
        .unwrap();
        let sheet = &book.sheets[0];
        assert_eq!((sheet.total_rows, sheet.total_cols), (65_536, 256));
        assert_eq!(sheet.rows[0][0], "1.5");
        assert_eq!(sheet.rows[3][3], "");

        let err = decode("overlap.xls", &xls(9, &[xls_number(0, 0, 1.0)])).unwrap_err();
        assert!(err.contains("overlap"), "{err}");
    }

    fn xlsb_record(kind: u16, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        if kind < 0x80 {
            out.push(kind as u8);
        } else {
            out.extend([(kind & 0x7F) as u8 | 0x80, (kind >> 7) as u8]);
        }
        let mut len = body.len();
        loop {
            let byte = (len & 0x7F) as u8;
            len >>= 7;
            out.push(if len > 0 { byte | 0x80 } else { byte });
            if len == 0 {
                break;
            }
        }
        out.extend(body);
        out
    }

    fn u32s(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn wide(text: &str) -> Vec<u8> {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut out = u32s(&[units.len() as u32]);
        out.extend(units.iter().flat_map(|u| u.to_le_bytes()));
        out
    }

    pub(super) fn xlsb() -> Vec<u8> {
        const RELS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let workbook = [
            xlsb_record(0x83, &[]),
            xlsb_record(0x8F, &[]),
            xlsb_record(
                0x9C,
                &[u32s(&[0, 1]), wide("rId1"), wide("Données")].concat(),
            ),
            xlsb_record(0x90, &[]),
            xlsb_record(0x84, &[]),
        ]
        .concat();
        let xf = |format: u16| {
            let mut body = vec![0u8; 16];
            body[2..4].copy_from_slice(&format.to_le_bytes());
            xlsb_record(0x2F, &body)
        };
        let styles = [
            xlsb_record(0x116, &[]),
            xlsb_record(0x269, &u32s(&[2])),
            xf(0),
            xf(14),
            xlsb_record(0x26A, &[]),
            xlsb_record(0x117, &[]),
        ]
        .concat();
        let strings = [
            xlsb_record(0x9F, &u32s(&[1, 1])),
            xlsb_record(0x13, &[vec![0], wide("Größe")].concat()),
            xlsb_record(0xA0, &[]),
        ]
        .concat();
        let row = |index: u32| {
            let mut body = u32s(&[index, 0]);
            body.extend([0u8; 9]);
            xlsb_record(0x00, &body)
        };
        let real = |col: u32, style: u32, value: f64| {
            let mut body = u32s(&[col, style]);
            body.extend(value.to_le_bytes());
            xlsb_record(0x05, &body)
        };
        let sheet = [
            xlsb_record(0x81, &[]),
            xlsb_record(0x94, &u32s(&[0, 1_048_575, 0, 16_383])),
            xlsb_record(0x91, &[]),
            row(0),
            xlsb_record(0x07, &u32s(&[0, 0, 0])),
            real(1, 0, 0.125),
            real(2, 1, 46_341.0),
            xlsb_record(0x04, &[u32s(&[3, 0]), vec![1]].concat()),
            xlsb_record(0x03, &[u32s(&[4, 0]), vec![0x07]].concat()),
            row(1_048_575),
            real(16_383, 0, 9.0),
            xlsb_record(0x92, &[]),
            xlsb_record(0x82, &[]),
        ]
        .concat();
        let root_rels = format!(
            r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{RELS}/officeDocument" Target="xl/workbook.bin"/></Relationships>"#
        );
        let book_rels = format!(
            r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{RELS}/worksheet" Target="worksheets/sheet1.bin"/><Relationship Id="rId2" Type="{RELS}/styles" Target="styles.bin"/><Relationship Id="rId3" Type="{RELS}/sharedStrings" Target="sharedStrings.bin"/></Relationships>"#
        );
        let types = r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.bin" ContentType="application/vnd.ms-excel.sheet.binary.macroEnabled.main"/><Override PartName="/xl/worksheets/sheet1.bin" ContentType="application/vnd.ms-excel.worksheet"/><Override PartName="/xl/styles.bin" ContentType="application/vnd.ms-excel.styles"/><Override PartName="/xl/sharedStrings.bin" ContentType="application/vnd.ms-excel.sharedStrings"/></Types>"#;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body) in [
            ("[Content_Types].xml", types.as_bytes()),
            ("_rels/.rels", root_rels.as_bytes()),
            ("xl/workbook.bin", &workbook),
            ("xl/_rels/workbook.bin.rels", book_rels.as_bytes()),
            ("xl/styles.bin", &styles),
            ("xl/sharedStrings.bin", &strings),
            ("xl/worksheets/sheet1.bin", &sheet),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(body).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn xlsb_workbook_reads_cells_without_expanding_the_sheet() {
        let bytes = xlsb();
        for name in ["book.xlsb", "book.xlsx"] {
            let book = decode(name, &bytes).unwrap();
            assert_eq!(book.format, "XLSB");
            let sheet = &book.sheets[0];
            assert_eq!(sheet.name, "Données");
            assert_eq!((sheet.total_rows, sheet.total_cols), (1_048_576, 16_384));
            assert_eq!(
                sheet.rows[0][..5],
                ["Größe", "0.125", "2026-11-15", "TRUE", "#DIV/0!"]
            );
        }
    }
}
