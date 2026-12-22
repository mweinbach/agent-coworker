//! Reads the binary Excel formats, .xls and .xlsb.
//!
//! `calamine` reads values and formulas. It leaves out how cells look, so the records of an .xls that
//! say so are read here. It also expands each .xls sheet into a full grid, so cells that are too far
//! apart are blanked before it sees the file.

use std::collections::HashMap;
use std::io::{Cursor, Read, Write as _};

use calamine::{DataType, Reader as _, SheetType, SheetVisible, Xls, Xlsb, open_workbook_from_rs};

use super::formula::parse::parse;
use super::model::{
    Alignment, Area, Borders, CellFill, ColumnSpan, DefinedName, Edge, ErrorKind, FileKind, Font,
    HAlign, LineStyle, Rgb, Sheet, Style, VAlign, Value, Visibility, Workbook,
};
use super::numfmt::builtin_format;
use crate::xlsx::excel_indexed_color;

const COMPOUND_FILE_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
pub const PASSWORD_PROTECTED: &str = "The workbook is protected with a password.";
/// Cells in the grids that `calamine` makes for the sheets of one .xls.
const MAX_GRID_CELLS: usize = 6_000_000;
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

/// Every cell of an array formula was read with the formula. Only the first one keeps it.
fn join_array(sheet: &mut Sheet, area: Area) {
    for (row, data) in sheet.rows.range_mut(area.top..=area.bottom) {
        for (col, cell) in &mut data.cells {
            if (row, *col) == (area.top, area.left) {
                if cell.formula.is_some() {
                    cell.extra_mut().array = Some(area);
                }
            } else if (area.left..=area.right).contains(col) {
                cell.formula = None;
            }
        }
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
                comment: String::new(),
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

pub fn read_xls(bytes: &[u8]) -> Result<Workbook, String> {
    guarded(|| read_xls_file(bytes))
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

fn read_xls_file(bytes: &[u8]) -> Result<Workbook, String> {
    let mut stream = read_workbook_stream(bytes)?;
    let globals = Globals::read(&stream);
    let looks = blank_far_cells(&mut stream, &globals)?;
    let trimmed = write_workbook_stream(&stream).map_err(|err| err.to_string())?;
    drop(stream);

    let mut file: Xls<_> =
        open_workbook_from_rs(Cursor::new(trimmed)).map_err(|err| match err {
            calamine::XlsError::Password => PASSWORD_PROTECTED.to_owned(),
            err => err.to_string(),
        })?;
    let mut book = Workbook::new(FileKind::Xls);
    book.date1904 = file.has_1904_epoch();
    book.styles = globals.styles();
    // Old files without looks still need their dates to be dates.
    let date_style = book.styles.len() as u32;
    for format in [DATE_FORMAT, DATE_TIME_FORMAT] {
        book.styles.push(Style {
            number_format: format.into(),
            ..Style::default()
        });
    }
    read_names(file.defined_names(), &mut book);
    let mut unread = 0;
    for (info, mut look) in file.sheets_metadata().to_vec().iter().zip(looks) {
        if info.typ != SheetType::WorkSheet {
            continue;
        }
        look.sheet.name.clone_from(&info.name);
        look.sheet.visibility = visibility(info);
        let mut sheet = look.sheet;
        let range = file
            .worksheet_range(&info.name)
            .map_err(|err| format!("Sheet \"{}\": {err}", info.name))?;
        if let Some((top, left)) = range.start() {
            for (row, col, value) in range.used_cells() {
                let (row, col) = (top + row as u32, left + col as u32);
                let cell = sheet.cell_mut(row, col);
                cell.value = read_value(value);
                let is_plain = book
                    .styles
                    .get(cell.style as usize)
                    .is_none_or(|s| &*s.number_format == "General");
                if is_plain
                    && value.get_datetime().is_some()
                    && let Value::Number(v) = cell.value
                {
                    cell.style = if v.fract() == 0.0 {
                        date_style
                    } else {
                        date_style + 1
                    };
                }
            }
        }
        drop(range);
        if let Ok(range) = file.worksheet_formula(&info.name)
            && let Some((top, left)) = range.start()
        {
            for (row, col, formula) in range.used_cells() {
                set_formula(
                    &mut sheet,
                    top + row as u32,
                    left + col as u32,
                    formula,
                    &mut unread,
                );
            }
        }
        look.arrays
            .into_iter()
            .for_each(|area| join_array(&mut sheet, area));
        // Row heights and looks are only useful near cells that are there.
        sheet
            .rows
            .retain(|_, r| !r.cells.is_empty() || r.hidden || r.custom_height || r.level > 0);
        book.sheets.push(sheet);
    }
    note_unread(&mut book, unread);
    note_truncated(&mut book);
    finish(book)
}

fn read_workbook_stream(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut container =
        cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|err| err.to_string())?;
    if container.is_stream("EncryptedPackage") {
        return Err(PASSWORD_PROTECTED.to_owned());
    }
    let name = ["Workbook", "Book"]
        .into_iter()
        .find(|name| container.is_stream(name))
        .ok_or("The file has no workbook in it.")?;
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

const FORMULA: u16 = 0x0006;
const END: u16 = 0x000A;
const FONT: u16 = 0x0031;
const PANE: u16 = 0x0041;
const DEFAULT_WIDTH: u16 = 0x0055;
const COLUMN_INFO: u16 = 0x007D;
const BOUND_SHEET: u16 = 0x0085;
const PALETTE: u16 = 0x0092;
const STANDARD_WIDTH: u16 = 0x0099;
const MULTIPLE_RK: u16 = 0x00BD;
const MULTIPLE_BLANK: u16 = 0x00BE;
const CELL_FORMAT: u16 = 0x00E0;
const MERGED_CELLS: u16 = 0x00E5;
const BLANK: u16 = 0x0201;
const TEXT_RESULT: u16 = 0x0207;
const ROW: u16 = 0x0208;
const ARRAY: u16 = 0x0221;
const WINDOW: u16 = 0x023E;
const FORMAT: u16 = 0x041E;
const BEGIN: u16 = 0x0809;

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    let pair = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([pair[0], pair[1]]))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from(u16_at(bytes, offset)?) | u32::from(u16_at(bytes, offset + 2)?) << 16)
}

/// The type and body of the record at `offset`, or `None` at the end of the stream.
fn record_at(stream: &[u8], offset: usize) -> Option<(u16, &[u8])> {
    let kind = u16_at(stream, offset)?;
    let len = usize::from(u16_at(stream, offset + 2)?);
    Some((kind, stream.get(offset + 4..offset + 4 + len)?))
}

/// Text with `count` characters, in one or two bytes each.
fn read_text(body: &[u8], count: usize) -> Option<String> {
    let (flags, rest) = body.split_first()?;
    if flags & 1 == 0 {
        return Some(rest.get(..count)?.iter().map(|b| char::from(*b)).collect());
    }
    let units: Vec<u16> = rest
        .get(..count * 2)?
        .as_chunks()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    Some(String::from_utf16_lossy(&units))
}

/// The records at the start of an .xls that hold for all sheets.
#[derive(Default)]
struct Globals {
    /// Where each sheet starts, and whether it is a grid of cells.
    sheets: Vec<(usize, bool)>,
    fonts: Vec<Font>,
    formats: HashMap<u16, String>,
    palette: Vec<Rgb>,
    cell_formats: Vec<Vec<u8>>,
}

impl Globals {
    fn read(stream: &[u8]) -> Self {
        let mut globals = Self::default();
        let mut font_colors = Vec::new();
        // Files from before Excel 97 store text and looks in another way.
        let mut is_new = false;
        let mut offset = 0;
        while let Some((kind, body)) = record_at(stream, offset) {
            match kind {
                BEGIN => is_new = u16_at(body, 0) == Some(0x0600),
                BOUND_SHEET => {
                    if let Some(start) = u32_at(body, 0) {
                        globals
                            .sheets
                            .push((start as usize, body.get(5) == Some(&0)));
                    }
                }
                FONT if is_new => {
                    if let Some((font, color)) = read_font(body) {
                        globals.fonts.push(font);
                        font_colors.push(color);
                    }
                }
                FORMAT if is_new => {
                    let text = u16_at(body, 2)
                        .and_then(|count| read_text(body.get(4..)?, usize::from(count)));
                    if let (Some(id), Some(text)) = (u16_at(body, 0), text) {
                        globals.formats.insert(id, text);
                    }
                }
                PALETTE => {
                    let (colors, _) = body.get(2..).unwrap_or_default().as_chunks();
                    globals.palette = colors.iter().map(|[r, g, b, _]| [*r, *g, *b]).collect();
                }
                CELL_FORMAT if is_new && body.len() >= 20 => {
                    globals.cell_formats.push(body.to_vec())
                }
                END => break,
                _ => {}
            }
            offset += 4 + body.len();
        }
        for (i, color) in font_colors.into_iter().enumerate() {
            globals.fonts[i].color = globals.color(color);
        }
        globals
    }

    fn color(&self, index: u16) -> Option<Rgb> {
        match index {
            // The colors of the system's text and window.
            64 | 65 | 0x7FFF => None,
            8..=63 => self
                .palette
                .get(usize::from(index) - 8)
                .copied()
                .or_else(|| indexed(index)),
            index => indexed(index),
        }
    }

    fn styles(&self) -> Vec<Style> {
        if self.cell_formats.is_empty() {
            return vec![Style::default()];
        }
        self.cell_formats.iter().map(|f| self.style(f)).collect()
    }

    fn style(&self, body: &[u8]) -> Style {
        let short = |offset| u16_at(body, offset).unwrap_or(0);
        // Font number 4 is never used, and the ones after it count from 5.
        let font = usize::from(short(0));
        let font = self
            .fonts
            .get(if font > 4 { font - 1 } else { font })
            .cloned();
        let format = short(2);
        let number_format = match self.formats.get(&format) {
            Some(own) => own.as_str().into(),
            None => builtin_format(u32::from(format))
                .unwrap_or("General")
                .into(),
        };
        let (align, rotation, indent) = (body[6], body[7], body[8]);
        let sides = u32_at(body, 10).unwrap_or(0);
        let more = u32_at(body, 14).unwrap_or(0);
        let edge = |style: u32, color: u32| {
            const STYLES: [LineStyle; 13] = [
                LineStyle::Thin,
                LineStyle::Medium,
                LineStyle::Dashed,
                LineStyle::Dotted,
                LineStyle::Thick,
                LineStyle::Double,
                LineStyle::Hair,
                LineStyle::MediumDashed,
                LineStyle::DashDot,
                LineStyle::MediumDashDot,
                LineStyle::DashDotDot,
                LineStyle::MediumDashDotDot,
                LineStyle::SlantDashDot,
            ];
            let style = STYLES.get((style & 15).checked_sub(1)? as usize)?;
            Some(Edge {
                style: *style,
                color: self.color((color & 127) as u16).unwrap_or_default(),
            })
        };
        let fill = (more >> 26 != 0)
            .then(|| self.color(short(18) & 127).unwrap_or([255; 3]))
            .map(CellFill::Solid);
        Style {
            font: font.unwrap_or_default(),
            fill,
            borders: Borders {
                left: edge(sides, sides >> 16),
                right: edge(sides >> 4, sides >> 23),
                top: edge(sides >> 8, more),
                bottom: edge(sides >> 12, more >> 7),
                ..Borders::default()
            },
            align: Alignment {
                horizontal: match align & 7 {
                    1 => HAlign::Left,
                    2 => HAlign::Center,
                    3 => HAlign::Right,
                    4 => HAlign::Fill,
                    5 => HAlign::Justify,
                    6 => HAlign::CenterAcross,
                    _ => HAlign::General,
                },
                vertical: match align >> 4 & 7 {
                    0 => VAlign::Top,
                    1 => VAlign::Center,
                    _ => VAlign::Bottom,
                },
                wrap: align & 8 != 0,
                shrink: indent & 16 != 0,
                indent: indent & 15,
                rotation: match rotation {
                    255 => 255,
                    r if r > 90 => 90 - i16::from(r.min(180)),
                    r => i16::from(r),
                },
            },
            number_format,
            unlocked: short(4) & 1 == 0,
            hides_formula: short(4) & 2 != 0,
            cell_style: None,
        }
    }
}

fn indexed(index: u16) -> Option<Rgb> {
    let color = excel_indexed_color(usize::from(index))?;
    super::styles::hex(color)
}

fn read_font(body: &[u8]) -> Option<(Font, u16)> {
    let flags = u16_at(body, 2)?;
    let font = Font {
        name: read_text(body.get(15..)?, usize::from(*body.get(14)?))?.into(),
        size: f32::from(u16_at(body, 0)?) / 20.0,
        bold: u16_at(body, 6)? >= 600,
        italic: flags & 2 != 0,
        underline: *body.get(10)? != 0,
        strike: flags & 8 != 0,
        script: match u16_at(body, 8)? {
            1 => 1,
            2 => -1,
            _ => 0,
        },
        color: None,
    };
    Some((font, u16_at(body, 4)?))
}

/// The sizes and looks of one .xls sheet, without its values.
#[derive(Default)]
struct SheetLook {
    sheet: Sheet,
    /// Where the records with content are, and the cells they fill.
    records: Vec<(usize, Area)>,
    /// Areas filled by one formula.
    arrays: Vec<Area>,
}

/// Reads how every sheet looks, and turns cells that are too far away into unused blank ones.
fn blank_far_cells(stream: &mut [u8], globals: &Globals) -> Result<Vec<SheetLook>, String> {
    let mut looks = Vec::with_capacity(globals.sheets.len());
    // Sheets never overlap, so reading them all covers the stream at most once.
    let mut unread = stream.len();
    let mut room = MAX_GRID_CELLS;
    for &(start, is_grid) in &globals.sheets {
        let (mut look, read) = read_look(stream, start, globals.cell_formats.len());
        unread = unread
            .checked_sub(read)
            .ok_or("The workbook's sheets overlap.")?;
        let used = look.records.iter().map(|r| r.1).reduce(Area::union);
        if let Some(used) = used {
            let cols = used.cols() as usize;
            let rows = if is_grid {
                (room / cols).min(used.rows() as usize)
            } else {
                0
            };
            room -= rows * cols;
            look.sheet.truncated = rows < used.rows() as usize;
            for (offset, area) in &look.records {
                if (area.top - used.top) as usize >= rows {
                    stream[*offset..*offset + 2].copy_from_slice(&BLANK.to_le_bytes());
                }
            }
        }
        look.records = Vec::new();
        looks.push(look);
    }
    Ok(looks)
}

/// Reads the sheet at `start` and says how many bytes it has.
fn read_look(stream: &[u8], start: usize, formats: usize) -> (SheetLook, usize) {
    let mut look = SheetLook::default();
    let mut offset = start;
    let mut in_sheet = false;
    // Charts placed on the sheet are nested streams with cell records of their own.
    let mut nested = 0usize;
    let mut formula_cell = None;
    let mut is_frozen = false;
    let style = |id: Option<u16>| {
        id.map(usize::from)
            .filter(|id| *id < formats)
            .map(|id| id as u32)
    };
    while let Some((kind, body)) = record_at(stream, offset) {
        let record = offset;
        offset += 4 + body.len();
        let sheet = &mut look.sheet;
        match kind {
            BEGIN if in_sheet => nested += 1,
            BEGIN => in_sheet = true,
            END if nested > 0 => nested -= 1,
            END => break,
            _ if nested > 0 => {}
            // The text result of the formula before it.
            TEXT_RESULT => {
                if let Some(cell) = formula_cell {
                    look.records.push((record, cell));
                }
            }
            // Formula, LabelSst, RString, Number, Label, BoolErr, Rk, and their kind.
            FORMULA | 0x00FD | 0x00D6 | 0x0203 | 0x0204 | 0x0205 | 0x027E | MULTIPLE_RK
            | MULTIPLE_BLANK | BLANK => {
                let (Some(row), Some(col)) = (u16_at(body, 0), u16_at(body, 2)) else {
                    continue;
                };
                let (row, col) = (u32::from(row), u32::from(col));
                let step = if kind == MULTIPLE_RK { 6 } else { 2 };
                let is_multiple = matches!(kind, MULTIPLE_RK | MULTIPLE_BLANK);
                let count = if is_multiple {
                    body.len().saturating_sub(6) / step
                } else {
                    1
                };
                for i in 0..count.min(256) as u32 {
                    let own = style(u16_at(body, 4 + i as usize * step));
                    if let Some(own) = own.filter(|s| *s > 0) {
                        sheet.cell_mut(row, col + i).style = own;
                    }
                }
                if matches!(kind, MULTIPLE_BLANK | BLANK) {
                    continue;
                }
                let area = Area::new((row, col), (row, col + (count.clamp(1, 256) as u32 - 1)));
                if kind == FORMULA {
                    formula_cell = Some(area);
                }
                look.records.push((record, area));
            }
            ARRAY => {
                let row = |i: usize| u16_at(body, i).map(u32::from);
                let col = |i: usize| body.get(i).map(|c| u32::from(*c));
                if let (Some(top), Some(bottom), Some(left), Some(right)) =
                    (row(0), row(2), col(4), col(5))
                    && top <= bottom
                    && left <= right
                {
                    look.arrays.push(Area::new((top, left), (bottom, right)));
                }
            }
            ROW => {
                let (Some(row), Some(height), Some(flags)) =
                    (u16_at(body, 0), u16_at(body, 6), u16_at(body, 12))
                else {
                    continue;
                };
                let data = sheet.rows.row_mut(u32::from(row));
                data.height = Some(f32::from(height & 0x7FFF) / 20.0);
                data.hidden = flags & 0x20 != 0;
                data.level = (flags & 7) as u8;
                data.collapsed = flags & 0x10 != 0;
                data.custom_height = flags & 0x40 != 0;
                if flags & 0x80 != 0 {
                    data.style = style(u16_at(body, 14).map(|s| s & 0x0FFF));
                }
            }
            COLUMN_INFO => {
                let field = |i: usize| u16_at(body, i * 2);
                let (Some(first), Some(last), Some(width)) = (field(0), field(1), field(2)) else {
                    continue;
                };
                if first <= last {
                    sheet.columns.push(ColumnSpan {
                        first: u32::from(first),
                        last: u32::from(last.min(255)),
                        width: Some(f64::from(width) / 256.0),
                        hidden: field(4).is_some_and(|f| f & 1 != 0),
                        level: field(4).map_or(0, |f| (f >> 8 & 7) as u8),
                        collapsed: field(4).is_some_and(|f| f & 0x1000 != 0),
                        style: style(field(3)),
                    });
                }
            }
            DEFAULT_WIDTH if sheet.default_col_width.is_none() => {
                // Without the padding that the width of a column has.
                sheet.default_col_width = u16_at(body, 0).map(|w| f64::from(w) + 0.71);
            }
            STANDARD_WIDTH => {
                sheet.default_col_width = u16_at(body, 0).map(|w| f64::from(w) / 256.0)
            }
            MERGED_CELLS => {
                for range in body.get(2..).unwrap_or_default().as_chunks::<8>().0 {
                    let field = |i: usize| u32::from(u16_at(range, i * 2).unwrap_or(0));
                    sheet
                        .merges
                        .push(Area::new((field(0), field(2)), (field(1), field(3))));
                }
            }
            WINDOW => {
                let flags = u16_at(body, 0).unwrap_or(2);
                sheet.hide_gridlines = flags & 2 == 0;
                is_frozen = flags & 8 != 0;
            }
            PANE if is_frozen => {
                let field = |i: usize| u32::from(u16_at(body, i * 2).unwrap_or(0));
                sheet.freeze = (field(1), field(0));
            }
            _ => {}
        }
    }
    look.sheet.columns.sort_by_key(|c| c.first);
    let mut next = 0;
    look.sheet.columns.retain(|c| {
        let keeps = c.first >= next && c.first <= c.last;
        next = if keeps { c.last + 1 } else { next };
        keeps
    });
    (look, offset - start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_formulas_and_formats_of_an_xls_are_read() {
        let book = read_xls(include_bytes!("../../tests/fixtures/workbook.xls")).unwrap();
        let names: Vec<_> = book
            .sheets
            .iter()
            .take(2)
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(names, ["Sales", "Notes & more"]);
        let shown =
            |sheet: usize, row, col| book.shown(book.sheets[sheet].cell(row, col).unwrap()).text;
        let row: Vec<_> = (0..4).map(|c| shown(0, 1, c)).collect();
        assert_eq!(row, ["North", "2026-01-15", "$1,234.50", "25.0%"]);
        let total = book.sheets[0].cell(5, 2).unwrap();
        assert_eq!(total.formula.as_deref(), Some("SUM(C2:C5)"));
        assert_eq!(total.value, Value::Number(99579.93));
        assert_eq!(book.sheets[1].merges[0].to_string(), "C4:D4");
        assert_eq!(
            book.sheets[1].cell(2, 4).unwrap().value,
            Value::text("First line\nSecond   line")
        );
    }

    fn record(kind: u16, body: &[u8]) -> Vec<u8> {
        let mut out = kind.to_le_bytes().to_vec();
        out.extend((body.len() as u16).to_le_bytes());
        out.extend(body);
        out
    }

    fn number(row: u16, col: u16) -> Vec<u8> {
        let mut body = [row.to_le_bytes(), col.to_le_bytes(), [0, 0]].concat();
        body.extend(7.0f64.to_le_bytes());
        record(0x0203, &body)
    }

    /// A workbook whose sheets all start at the same place.
    fn xls(sheets: usize, cells: &[Vec<u8>]) -> Vec<u8> {
        let begin = |kind: u8| record(BEGIN, &[0, 6, kind, 0, 0, 0, 0, 0]);
        let entry = |start: u32| {
            let mut body = start.to_le_bytes().to_vec();
            body.extend([0, 0, 1, 0, b'S']);
            record(BOUND_SHEET, &body)
        };
        let start = (begin(5).len() + entry(0).len() * sheets + 4) as u32;
        let mut stream = begin(5);
        (0..sheets).for_each(|_| stream.extend(entry(start)));
        stream.extend(record(END, &[]));
        stream.extend(begin(16));
        cells.iter().for_each(|c| stream.extend(c));
        stream.extend(record(END, &[]));
        write_workbook_stream(&stream).unwrap()
    }

    #[test]
    fn cells_that_are_far_apart_do_not_take_the_memory_of_the_cells_between_them() {
        let cells: Vec<_> = (0..200).map(|i| number(i * 300, i % 256)).collect();
        let book = read_xls(&xls(1, &cells)).unwrap();
        let sheet = &book.sheets[0];
        assert!(sheet.truncated && book.notes.iter().any(|n| n.contains("too large")));
        assert_eq!(sheet.cell(300, 1).unwrap().value, Value::Number(7.0));
        assert_eq!(
            read_xls(&xls(9, &cells)).err().unwrap(),
            "The workbook's sheets overlap."
        );
    }

    #[test]
    fn array_formulas_keep_the_area_they_fill() {
        // Both cells point at the record with the formula, A1:B1*A1:B1.
        let formula = |col: u16| {
            let mut body = [[0, 0], col.to_le_bytes(), [0, 0]].concat();
            body.extend(49.0f64.to_le_bytes());
            body.extend([0; 6]);
            body.extend([5, 0, 1, 0, 0, 2, 0]);
            record(FORMULA, &body)
        };
        let area = [0x65, 0, 0, 0, 0, 0, 0xC0, 1, 0xC0];
        let mut array = vec![0, 0, 0, 0, 2, 3, 0, 0, 0, 0, 0, 0, 19, 0];
        array.extend([area, area].concat());
        array.push(5);
        let cells = [
            number(0, 0),
            number(0, 1),
            formula(2),
            record(ARRAY, &array),
            formula(3),
        ];
        let book = read_xls(&xls(1, &cells)).unwrap();
        let cell = |col| book.sheets[0].cell(0, col).unwrap();
        assert_eq!(cell(2).formula.as_deref(), Some("A1:B1*A1:B1"));
        assert_eq!(cell(2).array().unwrap().to_string(), "C1:D1");
        assert_eq!(
            (&cell(3).formula, &cell(3).value),
            (&None, &Value::Number(49.0))
        );
    }

    #[test]
    fn damaged_workbooks_are_an_error() {
        // A list of merged cells that is shorter than it says.
        let bytes = xls(1, &[number(0, 0), record(MERGED_CELLS, &[9, 0, 1])]);
        assert!(read_xls(&bytes).err().unwrap().contains("damaged"));
    }

    #[test]
    fn protected_workbooks_say_so() {
        let mut container = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        container
            .create_stream("EncryptedPackage")
            .unwrap()
            .write_all(b"x")
            .unwrap();
        container.flush().unwrap();
        let bytes = container.into_inner().into_inner();
        assert_eq!(read_xls(&bytes).err().unwrap(), PASSWORD_PROTECTED);
    }
}
