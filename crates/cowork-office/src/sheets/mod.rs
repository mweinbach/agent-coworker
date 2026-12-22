//! Spreadsheets: values, number formats, calculation, editing, and drawing.
//!
//! [`read`] turns any spreadsheet file into one [`model::Workbook`]. Editing works on the parts of an
//! .xlsx instead of the model, so that whatever the model leaves out stays in the file.

mod binary;
pub mod chart_data;
pub mod charts;
pub mod convert;
pub mod csv;
pub mod describe;
mod drawings;
pub mod edit;
pub mod find;
pub mod formula;
pub mod html;
pub mod input;
pub mod layout;
pub mod looks;
mod measure;
pub mod model;
pub mod numfmt;
mod ods;
pub mod older;
mod package;
mod packed;
pub mod pivot;
mod read_cells;
mod rows;
pub mod session;
mod sheet_xml;
pub mod styles;
pub mod text;
pub mod text_file;
pub mod vba;
pub mod write;
mod xlsx;
pub mod xml;

use crate::render::{LaidOut, PageSelection};
use model::{FileKind, Workbook};
use package::Package;

/// Reads a spreadsheet. The contents decide the format, because exports are often saved with the
/// extension of another one.
pub fn read(bytes: &[u8], file_name: &str) -> Result<Workbook, String> {
    let kind = kind(bytes, file_name)?;
    match kind {
        FileKind::Csv => {
            let book = csv::read_csv(bytes, file_name);
            crate::progress::add(0)?;
            Ok(book)
        }
        FileKind::Xls => {
            let (new, mut notes) = older::modern(bytes, file_name)?;
            let mut book = xlsx::XlsxFile::open(&new)?.read()?;
            book.kind = kind;
            notes.append(&mut book.notes);
            book.notes = notes;
            Ok(book)
        }
        FileKind::Xlsb => binary::read_xlsb(bytes),
        FileKind::Ods => ods::read_ods(Package::open(bytes)?),
        FileKind::Xlsx => xlsx::XlsxFile::open(bytes)?.read(),
    }
}

/// The format of a file.
pub fn kind(bytes: &[u8], file_name: &str) -> Result<FileKind, String> {
    if binary::is_compound_file(bytes) {
        return Ok(FileKind::Xls);
    }
    if bytes.starts_with(b"PK") {
        let mut package = Package::open(bytes)?;
        if ods::is_ods(&mut package) {
            return Ok(FileKind::Ods);
        }
        let is_binary = package
            .relationships("")?
            .iter()
            .any(|r| r.kind == "officeDocument" && r.target.to_ascii_lowercase().ends_with(".bin"));
        return Ok(if is_binary {
            FileKind::Xlsb
        } else {
            FileKind::Xlsx
        });
    }
    let extension = file_name
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "csv" | "tsv" | "tab" | "txt" => Ok(FileKind::Csv),
        _ => Err("The file is not a spreadsheet. It may be a web page or a text export.".into()),
    }
}

/// The picture or other part of a file that a drawing names.
pub fn part_bytes(bytes: &[u8], part: &str) -> Option<Vec<u8>> {
    Package::open(bytes).ok()?.bytes(part).ok()?
}

/// The file's contents as text a model can read, without layout.
pub fn to_text(bytes: &[u8], file_name: &str) -> Result<String, String> {
    Ok(text::workbook_text(&read(bytes, file_name)?))
}

/// Lays out the selected pages for drawing.
pub fn layout(bytes: &[u8], file_name: &str, pages: PageSelection) -> Result<LaidOut, String> {
    layout::pages(bytes, file_name, pages)
}
