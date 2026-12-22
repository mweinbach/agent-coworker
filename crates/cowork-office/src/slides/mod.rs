//! Presentations: reading, editing, and drawing slides.

use crate::render::{LaidOut, PageSelection};

/// The file's contents as text a model can read, without layout.
pub fn to_text(bytes: &[u8], file_name: &str) -> Result<String, String> {
    let _ = file_name;
    let content = crate::office_edit::read_office(bytes, "slides")?;
    let mut out = String::new();
    let mut page = None;
    for block in &content.blocks {
        if page != Some(block.page) {
            page = Some(block.page);
            out.push_str(&format!("# Slide {}\n", block.page + 1));
        }
        out.push_str(&block.text);
        out.push('\n');
    }
    Ok(out)
}

/// Lays out the selected pages for drawing.
pub fn layout(_bytes: &[u8], _file_name: &str, _pages: PageSelection) -> Result<LaidOut, String> {
    Err("Slides cannot be drawn yet.".into())
}
