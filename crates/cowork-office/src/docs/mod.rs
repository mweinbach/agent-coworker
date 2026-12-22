//! Word documents: reading, editing, pagination, and drawing.

mod content;
mod document;
mod layout;
mod numbering;
mod package;
mod props;
mod styles;
mod theme;
mod xml;

use self::document::Docx;
use self::layout::{Cache, Options};
use crate::render::{LaidOut, PageSelection};

/// The file's contents as text a model can read, without layout.
pub fn to_text(bytes: &[u8], file_name: &str) -> Result<String, String> {
    let _ = file_name;
    let content = crate::office_edit::read_office(bytes, "word")?;
    Ok(content
        .blocks
        .iter()
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Lays out the selected pages for drawing.
pub fn layout(bytes: &[u8], file_name: &str, pages: PageSelection) -> Result<LaidOut, String> {
    let docx = Docx::open(bytes)?;
    let options = Options {
        pages,
        ..Options::default()
    };
    Ok(layout::lay_out(&docx, options, &mut Cache::default())?.into_laid_out())
}
