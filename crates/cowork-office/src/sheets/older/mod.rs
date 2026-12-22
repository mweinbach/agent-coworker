//! Workbooks in older formats and in those of other programs, turned into .xlsx.
//!
//! Everything else in the app works on an .xlsx, so an older file is converted in memory when it is
//! opened: what is shown, edited, and saved is the new workbook, and the old file stays as it is.
//! Whatever the new workbook leaves out is said in its notes.

mod book;
mod bytes;
mod cells;
mod changes;
mod filters;
mod formula;
mod functions;
mod links;
mod looks;
mod notes;
mod outside;
mod print;
mod rules;
mod views;
mod xls;

use std::borrow::Cow;

use super::model::FileKind;

/// A workbook as .xlsx, or as .xlsm when it has macros.
pub struct Converted {
    pub bytes: Vec<u8>,
    /// What the new workbook leaves out, in plain words.
    pub notes: Vec<String>,
    pub has_macros: bool,
}

/// Converts a workbook in one of the older formats. None for any other file.
pub fn convert(bytes: &[u8], file_name: &str) -> Option<Result<Converted, String>> {
    convert_for(bytes, file_name, true)
}

/// Converts a workbook, with or without its macros. Only an .xlsm can have them.
pub fn convert_for(
    bytes: &[u8],
    file_name: &str,
    keeps_macros: bool,
) -> Option<Result<Converted, String>> {
    match super::kind(bytes, file_name) {
        Ok(FileKind::Xls) => Some(xls::convert(bytes, keeps_macros)),
        _ => None,
    }
}

/// The workbook in the format that everything else works with, and notes on what it leaves out.
pub fn modern<'a>(
    bytes: &'a [u8],
    file_name: &str,
) -> Result<(Cow<'a, [u8]>, Vec<String>), String> {
    Ok(match convert(bytes, file_name) {
        Some(new) => {
            let new = new?;
            (new.bytes.into(), new.notes)
        }
        None => (bytes.into(), Vec::new()),
    })
}
