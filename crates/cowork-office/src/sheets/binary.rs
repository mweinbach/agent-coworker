//! Reads the values and formulas of an .xlsb.

use std::io::Cursor;

use calamine::{DataType, Reader as _, SheetType, SheetVisible, Xlsb, open_workbook_from_rs};

use super::formula::parse::parse;
use super::model::{
    Area, DefinedName, ErrorKind, FileKind, Sheet, Style, Value, Visibility, Workbook,
};

const COMPOUND_FILE_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
pub const PASSWORD_PROTECTED: &str = "The workbook is protected with a password.";
const MAX_XLSB_CELLS: usize = super::xlsx::MAX_CELLS;
const DATE_FORMAT: &str = "yyyy-mm-dd";
const DATE_TIME_FORMAT: &str = "yyyy-mm-dd hh:mm";

/// Whether the bytes are an OLE compound file: an .xls workbook or an encrypted package.
pub fn is_compound_file(bytes: &[u8]) -> bool {
    bytes.starts_with(&COMPOUND_FILE_MAGIC)
}

fn read_value(value: &impl DataType) -> Value {
    if let Some(v) = value.get_float() {
        Value::Number(v)
    } else if let Some(v) = value.get_int() {
        Value::Number(v as f64)
    } else if let Some(v) = value.get_datetime() {
        Value::Number(v.as_f64())
    } else if let Some(v) = value.get_bool() {
        Value::Bool(v)
    } else if let Some(v) = value.get_error() {
        ErrorKind::parse(&v.to_string()).map_or(Value::Error(ErrorKind::Value), Value::Error)
    } else if let Some(v) = value
        .get_string()
        .or_else(|| value.get_datetime_iso())
        .or_else(|| value.get_duration_iso())
    {
        Value::text(v)
    } else {
        Value::Empty
    }
}

fn visibility(sheet: &calamine::Sheet) -> Visibility {
    match sheet.visible {
        SheetVisible::Visible => Visibility::Visible,
        SheetVisible::Hidden => Visibility::Hidden,
        SheetVisible::VeryHidden => Visibility::VeryHidden,
    }
}

/// Keeps a formula when it can be read, so that a broken one never replaces a value.
fn set_formula(sheet: &mut Sheet, row: u32, col: u32, formula: &str, unread: &mut usize) {
    let formula = formula.trim().trim_start_matches('=');
    if formula.is_empty() {
        return;
    }
    if parse(formula).is_ok() {
        sheet.cell_mut(row, col).formula = Some(formula.into());
    } else {
        *unread += 1;
    }
}

fn note_unread(book: &mut Workbook, unread: usize) {
    if unread > 0 {
        book.notes.push(format!(
            "{unread} formulas could not be read. Their cells show the last value."
        ));
    }
}

fn read_names(names: &[(String, String)], book: &mut Workbook) {
    for (name, formula) in names {
        let formula = formula.trim_start_matches('=');
        if parse(formula).is_ok() {
            book.names.push(DefinedName {
                name: name.clone(),
                sheet: None,
                formula: formula.to_owned(),
                hidden: false,
            });
        }
    }
}

/// The reader for these formats can panic on a damaged file.
fn guarded(read: impl FnOnce() -> Result<Workbook, String>) -> Result<Workbook, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read))
        .unwrap_or_else(|_| Err("The workbook is damaged and cannot be read.".into()))
}

pub fn read_xlsb(bytes: &[u8]) -> Result<Workbook, String> {
    guarded(|| read_xlsb_file(bytes))
}

fn read_xlsb_file(bytes: &[u8]) -> Result<Workbook, String> {
    let mut file: Xlsb<_> = open_workbook_from_rs(Cursor::new(bytes))
        .map_err(|err: calamine::XlsbError| err.to_string())?;
    let mut book = Workbook::new(FileKind::Xlsb);
    book.date1904 = file.has_1904_epoch();
    for format in [DATE_FORMAT, DATE_TIME_FORMAT] {
        book.styles.push(Style {
            number_format: format.into(),
            ..Style::default()
        });
    }
    read_names(file.defined_names(), &mut book);
    let mut left = MAX_XLSB_CELLS;
    let mut unread = 0;
    for info in file.sheets_metadata().to_vec() {
        if info.typ != SheetType::WorkSheet {
            continue;
        }
        let mut sheet = Sheet {
            name: info.name.clone(),
            visibility: visibility(&info),
            ..Sheet::default()
        };
        let failed = |err: calamine::XlsbError| format!("Sheet \"{}\": {err}", info.name);
        let mut cells = file.worksheet_cells_reader(&info.name).map_err(failed)?;
        while let Some(cell) = cells.next_cell().map_err(failed)? {
            let value = read_value(cell.get_value());
            if value.is_empty() {
                continue;
            }
            if left == 0 {
                sheet.truncated = true;
                break;
            }
            left -= 1;
            let (row, col) = cell.get_position();
            let target = sheet.cell_mut(row, col);
            if let Value::Number(v) = value
                && cell.get_value().get_datetime().is_some()
            {
                target.style = if v.fract() == 0.0 { 1 } else { 2 };
            }
            target.value = value;
        }
        drop(cells);
        let mut cells = file.worksheet_cells_reader(&info.name).map_err(failed)?;
        while let Ok(Some(cell)) = cells.next_formula() {
            let (row, col) = cell.get_position();
            if sheet.truncated && sheet.cell(row, col).is_none() {
                continue;
            }
            set_formula(&mut sheet, row, col, cell.get_value(), &mut unread);
        }
        drop(cells);
        let merges = file
            .merge_cells_by_sheet_name(&info.name)
            .unwrap_or_default();
        sheet.merges = merges.iter().map(|m| Area::new(m.start, m.end)).collect();
        book.sheets.push(sheet);
    }
    note_unread(&mut book, unread);
    note_truncated(&mut book);
    book.notes
        .push("Colors, fonts, and number formats of .xlsb files are not read.".into());
    finish(book)
}

fn note_truncated(book: &mut Workbook) {
    if book.sheets.iter().any(|s| s.truncated) {
        book.notes
            .push("The workbook is too large, so part of it was not read.".into());
    }
}

fn finish(book: Workbook) -> Result<Workbook, String> {
    if book.sheets.is_empty() {
        return Err("The workbook has no sheets.".into());
    }
    Ok(book)
}
