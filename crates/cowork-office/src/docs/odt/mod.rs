//! Reads OpenDocument text for [`super::wml`] to write as .docx.
//!
//! [`styles`] puts styles together from what they are based on, [`pages`] finds out which text is on
//! pages of which kind, and [`reader`] goes through the text.

mod looks;
mod pages;
mod reader;
mod shapes;
mod styles;
mod tables;
#[cfg(test)]
mod tests;
mod values;

// Spreadsheets have shapes of the same kind.
pub(crate) use self::shapes::{crop, preset_of, transform};

use roxmltree::{Document, ParsingOptions};

use crate::zip_guard::{BoundedZipArchive, open_document_zip, read_zip_bytes, read_zip_text};

use super::convert::left_out;
use super::wml::{Parts, Properties};

use self::pages::{Masters, Plan};
use self::reader::Reader;
use self::styles::Styles;
use self::values::{Node, child, text_of};

const PASSWORD: &str = "The document has a password. Save it without one first.";

/// The archive, when it holds an OpenDocument text.
fn open(bytes: &[u8]) -> Option<BoundedZipArchive<'_>> {
    let mut zip = open_document_zip(bytes).ok()?;
    if zip.contains_part("word/document.xml") || !zip.contains_part("mimetype") {
        return None;
    }
    let kind = read_zip_text(&mut zip, "mimetype").ok()?;
    kind.contains("opendocument.text").then_some(zip)
}

pub fn is_odt(bytes: &[u8]) -> bool {
    open(bytes).is_some()
}

/// The part with the text, when it can be read.
fn content_of(zip: &mut BoundedZipArchive<'_>) -> Result<String, String> {
    let list = read_zip_text(zip, "META-INF/manifest.xml").unwrap_or_default();
    if list.contains("encryption-data") {
        return Err(PASSWORD.into());
    }
    read_zip_text(zip, "content.xml")
}

/// The XML of the text, when it is an .odt file.
pub fn content(bytes: &[u8]) -> Option<Result<String, String>> {
    Some(content_of(&mut open(bytes)?))
}

/// The document and notes on what a reader would miss in it, when it is an .odt file.
pub fn read(bytes: &[u8]) -> Option<Result<(Parts, Vec<String>), String>> {
    Some(read_zip(open(bytes)?))
}

fn parse(text: &str) -> Result<Document<'_>, String> {
    let options = ParsingOptions {
        nodes_limit: 2_000_000,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(text, options).map_err(|_| "The .odt file is damaged.".to_owned())
}

fn read_zip(mut zip: BoundedZipArchive<'_>) -> Result<(Parts, Vec<String>), String> {
    let content = content_of(&mut zip)?;
    let shared = read_zip_text(&mut zip, "styles.xml").unwrap_or_default();
    let about = read_zip_text(&mut zip, "meta.xml").unwrap_or_default();
    let content = parse(&content)?;
    // A document without these still has its text.
    let (shared, about) = (parse(&shared).ok(), parse(&about).ok());

    let about = about.as_ref().and_then(|a| child(a.root_element(), "meta"));
    let of = |name: &str| {
        about
            .and_then(|a| child(a, name))
            .map(text_of)
            .unwrap_or_default()
    };
    let is_apple = of("generator").starts_with("Cocoa");
    let shared = shared.as_ref().map(Document::root_element);
    let root = content.root_element();
    let styles = Styles::read(root, shared, is_apple);
    let mut masters = shared.map(Masters::read).unwrap_or_default();

    let mut picture = |name: &str| read_zip_bytes(&mut zip, name).ok();
    let mut reader = Reader::new(&styles, root, &mut picture);
    let bands = reader.bands(&mut masters);
    let body = child(root, "body").and_then(|b| child(b, "text"));
    let plan = body
        .map(|b| Plan::read(b, &styles, &masters))
        .unwrap_or_default();
    let section = plan.last.clone();
    let text = reader.body(body, plan)?;
    let notes = left_out(reader.skipped, reader.has_objects);
    let parts = Parts {
        body: text,
        section,
        chars: styles.chars.clone(),
        styles: styles.write(),
        lists: styles.lists.clone(),
        list_uses: std::mem::take(&mut reader.uses),
        bands,
        footnotes: std::mem::take(&mut reader.notes[0]),
        endnotes: std::mem::take(&mut reader.notes[1]),
        comments: std::mem::take(&mut reader.comments),
        media: std::mem::take(&mut reader.media),
        even_and_odd: masters.has_even(),
        mirror_margins: masters.is_mirrored(),
        track_changes: reader.tracks_changes,
        note_formats: note_formats(shared),
        properties: Properties {
            title: of("title"),
            author: Some(of("creator"))
                .filter(|c| !c.is_empty())
                .unwrap_or_else(|| of("initial-creator")),
            subject: of("subject"),
            keywords: of("keyword"),
        },
        ..Parts::default()
    };
    Ok((parts, notes))
}

/// The number formats of footnotes and endnotes.
fn note_formats(shared: Option<Node<'_>>) -> [Option<&'static str>; 2] {
    let nodes = || shared.into_iter().flat_map(|s| s.descendants());
    ["footnote", "endnote"].map(|class| {
        let of = |n: &Node<'_>| {
            n.tag_name().name() == "notes-configuration"
                && values::attr(*n, "note-class") == Some(class)
        };
        let format = values::attr(nodes().find(of)?, "num-format")?;
        (!format.is_empty()).then(|| values::number_format(format))
    })
}
