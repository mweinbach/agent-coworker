//! Word documents: reading, editing, pagination, and drawing.

mod content;
pub mod create;
mod document;
pub mod edit;
pub mod layout;
mod look;
mod markdown;
mod numbering;
mod package;
mod plain;
mod props;
pub mod read;
pub mod session;
mod styles;
#[cfg(test)]
mod tests;
mod theme;
mod xml;

pub use self::document::Docx;

use self::layout::{Cache, Options};
use crate::render::{LaidOut, PageSelection};

/// The file's contents as text a model can read, without layout. Also reads .doc, .rtf, and .odt,
/// which it tells apart by their contents.
pub fn to_text(bytes: &[u8], _file_name: &str) -> Result<String, String> {
    if let Some(text) = plain::text(bytes) {
        return text;
    }
    Ok(read::to_markdown(&Docx::open(bytes)?))
}

/// Pages of the document as they would print.
pub fn layout(bytes: &[u8], _file_name: &str, pages: PageSelection) -> Result<LaidOut, String> {
    let docx = Docx::open(bytes)?;
    let options = Options {
        pages,
        ..Options::default()
    };
    Ok(layout::lay_out(&docx, options, &mut Cache::default())?.into_laid_out())
}
