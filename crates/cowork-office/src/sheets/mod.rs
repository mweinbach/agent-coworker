//! Spreadsheets: values, number formats, calculation, editing, and drawing.

pub mod charts;
mod drawings;
pub mod edit;
pub mod formula;
pub mod input;
mod measure;
pub mod model;
pub mod numfmt;
mod package;
mod sheet_xml;
pub mod styles;
pub mod write;
mod xlsx;
pub mod xml;

use crate::render::{LaidOut, PageSelection};

/// The file's contents as text a model can read, without layout.
pub fn to_text(bytes: &[u8], file_name: &str) -> Result<String, String> {
    let _ = file_name;
    let book = crate::extract_xlsx_snapshot(bytes)?;
    let mut out = String::new();
    for sheet in &book.sheets {
        out.push_str(&format!("# {}\n", sheet.name));
        for cell in &sheet.cells {
            out.push_str(&format!("{}: {}\n", cell.address, cell.value));
        }
    }
    Ok(out)
}

/// Lays out the selected pages for drawing.
pub fn layout(_bytes: &[u8], _file_name: &str, _pages: PageSelection) -> Result<LaidOut, String> {
    Err("Spreadsheets cannot be drawn yet.".into())
}
