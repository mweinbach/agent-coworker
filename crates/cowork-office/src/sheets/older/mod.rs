//! Workbooks in older formats and in those of other programs, turned into .xlsx.
//!
//! Everything else in the app works on an .xlsx, so an older file is converted in memory when it is
//! opened: what is shown, edited, and saved is the new workbook, and the old file stays as it is.
//! Whatever the new workbook leaves out is said in its notes.

mod book;
mod bytes;
mod cells;
mod changes;
mod common;
mod corners;
mod extras;
mod filters;
mod formula;
mod functions;
mod kinds;
mod links;
mod looks;
mod names;
mod notes;
pub mod ods;
mod outside;
mod print;
mod rules;
mod runs;
mod settings;
#[cfg(test)]
mod tests;
mod texts;
mod views;
mod xls;
mod xlsb;

use std::borrow::Cow;

pub use kinds::{can_hold_macros, fit_file_kind, has_old_name, is_workbook, new_path};

use super::model::FileKind;

const COMPOUND_FILE_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
pub const PASSWORD_PROTECTED: &str = "The workbook is protected with a password.";

/// Whether the bytes are an OLE compound file: an .xls workbook or an encrypted package.
pub fn is_compound_file(bytes: &[u8]) -> bool {
    bytes.starts_with(&COMPOUND_FILE_MAGIC)
}

/// A workbook as .xlsx, or as .xlsm when it has macros.
pub struct Converted {
    pub bytes: Vec<u8>,
    /// What the new workbook leaves out, in plain words.
    pub notes: Vec<String>,
    pub has_macros: bool,
}

/// Whether a file has one of the older formats, whatever its name says.
pub fn is_old(bytes: &[u8], file_name: &str) -> bool {
    matches!(
        super::kind(bytes, file_name),
        Ok(FileKind::Xls | FileKind::Xlsb | FileKind::Ods)
    )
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
        Ok(FileKind::Ods) => Some(ods::convert(bytes)),
        Ok(FileKind::Xlsb) => Some(xlsb::convert(bytes, keeps_macros)),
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
