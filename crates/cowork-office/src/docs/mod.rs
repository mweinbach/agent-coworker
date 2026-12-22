//! Word documents: reading, editing, pagination, and drawing.

pub(crate) mod codepage;
mod content;
mod convert;
pub mod create;
mod doc;
mod document;
pub mod edit;
pub mod layout;
mod look;
mod macros;
mod markdown;
mod numbering;
pub(crate) mod odt;
mod package;
mod plain;
mod props;
pub mod read;
mod rtf;
pub mod session;
mod styles;
#[cfg(test)]
mod tests;
mod theme;
mod wml;
mod xml;

pub use self::convert::{Converted, is_convertible, to_docx};
pub use self::document::Docx;
pub use self::macros::fit_file_kind;

use self::layout::{Cache, Options};
use crate::render::{LaidOut, PageSelection};

/// The file's contents as text a model can read, without layout. Also reads .doc, .rtf, and .odt,
/// which it tells apart by their contents.
pub fn to_text(bytes: &[u8], _file_name: &str) -> Result<String, String> {
    match open_any(bytes) {
        Ok((docx, _)) => Ok(read::to_markdown(&docx)),
        // One that is too long to show with its formatting can still be read.
        Err(error) => plain::text(bytes).unwrap_or(Err(error)),
    }
}

/// Pages of the document as they would print. Also draws .doc, .rtf, and .odt files.
pub fn layout(bytes: &[u8], _file_name: &str, pages: PageSelection) -> Result<LaidOut, String> {
    let (docx, notes) = open_any(bytes)?;
    let options = Options {
        pages,
        ..Options::default()
    };
    let mut laid_out = layout::lay_out(&docx, options, &mut Cache::default())?.into_laid_out();
    laid_out.notes.extend(notes);
    Ok(laid_out)
}

/// Opens a .docx, .doc, .rtf, or .odt file to look at, with notes on what was left out.
pub fn open_any(bytes: &[u8]) -> Result<(Docx, Vec<String>), String> {
    match to_docx(bytes) {
        Some(converted) => {
            let converted = converted?;
            Ok((Docx::open(&converted.bytes)?, converted.notes))
        }
        None => Ok((Docx::open(bytes)?, Vec::new())),
    }
}
