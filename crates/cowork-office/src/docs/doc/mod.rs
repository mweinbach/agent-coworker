//! Reads .doc files, from Word 6 to Word 2003, for [`super::wml`] to write as .docx.
//!
//! A file has several documents in one run of text: the body, notes, headers, comments, and text
//! boxes. [`text`] finds the text and where its formatting is said, [`looks`] says what it means,
//! and [`walk`] goes through it all.

mod bytes;
mod details;
mod file;
#[cfg(test)]
mod fixture;
mod lists;
mod looks;
mod old;
mod pictures;
mod rows;
mod sections;
mod sprm;
mod streams;
mod styles;
#[cfg(test)]
mod tests;
mod text;
mod walk;

use super::wml::{Parts, number_format};

use self::details::Settings;
use self::file::File;
use self::pictures::Drawings;
use self::text::Text;
use self::walk::Walker;

pub fn is_doc(bytes: &[u8]) -> bool {
    bytes.starts_with(streams::OLE)
}

/// The document and notes on what a reader would miss in it.
pub fn read(bytes: &[u8]) -> Result<(Parts, Vec<String>), String> {
    let file = File::open(bytes)?;
    let text = Text::read(&file)?;
    let styles = styles::Styles::read(&file);
    let lists = lists::Lists::read(&file, &styles);
    let drawings = Drawings::read(&file);
    let settings = Settings::read(&file);
    let mut sections = sections::read(&file);
    let mut walker = Walker::new(&file, &text, &styles, lists, &drawings);
    walker.text_boxes()?;
    let footnotes = walker.notes(true)?;
    let endnotes = walker.notes(false)?;
    let comments = walker.comments()?;
    let bands = walker.bands(&mut sections, settings.separators)?;
    let body = walker.body(&sections)?;
    let mut notes = Vec::new();
    match drawings.skipped() {
        0 => {}
        1 => notes.push("1 picture is left out because it can't be read.".into()),
        n => notes.push(format!(
            "{n} pictures are left out because they can't be read."
        )),
    }
    if walker.has_objects {
        notes.push("Embedded objects show as pictures.".into());
    }
    let styles_out = styles.write(&|list, level| walker.lists.number(list, level));
    let page = sections.pop().unwrap_or_default().page;
    let parts = Parts {
        body,
        section: page.xml(),
        chars: styles.chars.clone(),
        styles: styles_out,
        lists: walker.lists.lists,
        list_uses: walker.lists.uses,
        bands,
        footnotes,
        endnotes,
        comments,
        media: walker.media,
        tab_width: settings.tab_width,
        even_and_odd: settings.even_and_odd,
        mirror_margins: settings.mirror_margins,
        track_changes: settings.track_changes,
        gutter_at_top: settings.gutter_at_top,
        note_formats: settings.note_formats.map(|f| f.map(number_format)),
        properties: details::properties(bytes),
    };
    Ok((parts, notes))
}

/// The text alone, for documents that are too long to show with their formatting.
pub fn plain_text(bytes: &[u8]) -> Result<String, String> {
    let file = File::open(bytes)?;
    let text = Text::read(&file)?;
    Ok(walk::plain(&file, &text))
}
