//! The container that Office keeps macros in, which is the same for Word, Excel, and PowerPoint.
//!
//! A project is a compound file. Newer files hold it as a part named `vbaProject.bin`, and older
//! ones, which are compound files themselves, as a folder. Nothing here runs macros.

pub mod dir;
pub mod listing;
pub mod lock;
pub mod pack;
mod signature;
mod storage;

#[cfg(test)]
pub(crate) mod tests;

pub use signature::is_signed;
pub use storage::{Storage, has_project};

pub(crate) const DAMAGED: &str = "The macros in this file are damaged and cannot be read.";
const TOO_LARGE: &str = "The macros in this file are too large to read.";

/// The `vbaProject.bin` for a newer file, made from the project in an older .doc or .xls. None
/// when the file has no macros. A .ppt packs its project once more, so
/// [`crate::slides`] unpacks it first.
///
/// The content is copied as it is, with forms, references, passwords, and compiled code.
pub fn extract_project(ole: &[u8]) -> Result<Option<Vec<u8>>, String> {
    Storage::read(ole)?
        .map(|storage| storage.write())
        .transpose()
}
