//! Word documents: reading, editing, pagination, and drawing.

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
pub fn layout(_bytes: &[u8], _file_name: &str, _pages: PageSelection) -> Result<LaidOut, String> {
    Err("Documents cannot be drawn yet.".into())
}
