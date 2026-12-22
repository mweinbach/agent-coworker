//! Opens .rtf and .odt files as Word documents, with their basic formatting.

use std::collections::HashMap;

use crate::html::{Block, Inline, Rich};

use super::create::{NewDocument, create};
use super::document::Docx;
use super::edit::{EditOptions, Editor, Op, PageSpec, ParaFormat, TextFormat};
use super::{doc, odt, rtf};

/// What is read from a file of another format.
#[derive(Debug, Default)]
pub(super) struct Source {
    pub content: Rich,
    pub page: PageSpec,
}

/// A file that was made into a Word document.
#[derive(Debug)]
pub struct Converted {
    pub bytes: Vec<u8>,
    /// What was left out that a reader would miss, in plain words.
    pub notes: Vec<String>,
}

const RTF: &[u8] = b"{\\rtf";

/// A page setting in points, if it makes sense.
pub(super) fn page_length(points: f32, least: f32) -> Option<f32> {
    (least..=1584.0).contains(&points).then_some(points)
}

/// Whether [`to_docx`] has something to do, going by the contents.
pub fn is_convertible(bytes: &[u8]) -> bool {
    doc::is_doc(bytes) || bytes.starts_with(RTF) || odt::is_odt(bytes)
}

/// The file as a Word document, when it is an .rtf or .odt file going by its contents. Text,
/// headings, lists, tables, links, and pictures come along. Headers, footers, comments, and exact
/// spacing don't.
pub fn to_docx(bytes: &[u8]) -> Option<Result<Converted, String>> {
    if doc::is_doc(bytes) {
        return Some(doc::read(bytes).and_then(|(parts, notes)| {
            Ok(Converted {
                bytes: parts.build()?,
                notes,
            })
        }));
    }
    let source = if bytes.starts_with(RTF) {
        Ok(rtf::read(bytes))
    } else {
        odt::read(bytes)?
    };
    Some(source.and_then(|source| write(&source)))
}

/// The font of most of the text, for what has none of its own, such as list numbers.
fn main_font(blocks: &[Block]) -> Option<String> {
    let mut used: HashMap<&str, usize> = HashMap::new();
    for block in blocks {
        let Block::Paragraph(paragraph) = block else {
            continue;
        };
        for inline in &paragraph.inlines {
            if let Inline::Text(span) = inline
                && let Some(font) = &span.look.font
            {
                *used.entry(font).or_default() += span.text.len();
            }
        }
    }
    let most = used.into_iter().max_by_key(|(name, count)| (*count, *name));
    most.map(|(name, _)| name.to_owned())
}

fn write(source: &Source) -> Result<Converted, String> {
    if source.content.is_cut {
        return Err("The document is too long to show with its formatting.".into());
    }
    let blank = NewDocument {
        markdown: Some(String::new()),
        look: Some("minimal".into()),
        // An empty footer has no page numbers.
        footer: Some(super::edit::BandSpec::default()),
        page: source.page.clone(),
        ..NewDocument::default()
    };
    let bytes = create(&blank, EditOptions::default())
        .or_else(|_| {
            // Margins that leave no room for text.
            let page = PageSpec::default();
            create(
                &NewDocument {
                    page,
                    ..blank.clone()
                },
                EditOptions::default(),
            )
        })?
        .bytes;
    let mut editor = Editor::new(Docx::open(&bytes)?, EditOptions::default());
    // These formats have no space around paragraphs unless they say so.
    editor.run(&Op::DefineStyle {
        name: "Normal".into(),
        based_on: None,
        next: None,
        text_format: TextFormat {
            size: Some(12.0),
            font: main_font(&source.content.blocks),
            ..TextFormat::default()
        },
        paragraph_format: ParaFormat {
            space_before: Some(0.0),
            space_after: Some(0.0),
            line_spacing: Some(1.0),
            ..ParaFormat::default()
        },
    })?;
    if source.content.has_content() {
        let first = editor.docx.body_blocks()[0].id().to_owned();
        let at = editor.find_para(&first)?;
        editor.fill_with(&at, &source.content)?;
    }
    editor.finish()?;
    let notes = match source.content.skipped_pictures {
        0 => Vec::new(),
        1 => vec!["1 picture is left out because it can't be read.".into()],
        n => vec![format!(
            "{n} pictures are left out because they can't be read."
        )],
    };
    Ok(Converted {
        bytes: editor.docx.save()?,
        notes,
    })
}

#[cfg(test)]
#[path = "convert_tests.rs"]
mod tests;
