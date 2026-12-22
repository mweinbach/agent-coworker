//! Opens .doc, .rtf, and .odt files as Word documents.

use super::{doc, odt, rtf};
use crate::zip_guard::MAX_DOCUMENT_TEXT;

pub(super) const TOO_LONG: &str = "The document is too long to show with its formatting.";

/// Longest body that a new document gets. Tests reach a lower limit sooner.
pub(super) const MAX_BODY: usize = if cfg!(test) {
    8 * 1024 * 1024
} else {
    MAX_DOCUMENT_TEXT
};

/// A file that was made into a Word document.
#[derive(Debug)]
pub struct Converted {
    pub bytes: Vec<u8>,
    /// What was left out that a reader would miss, in plain words.
    pub notes: Vec<String>,
}

/// Whether [`to_docx`] has something to do, going by the contents.
pub fn is_convertible(bytes: &[u8]) -> bool {
    doc::is_doc(bytes) || rtf::is_rtf(bytes) || odt::is_odt(bytes)
}

/// The file as a Word document, when it is a .doc, .rtf, or .odt file going by its contents.
pub fn to_docx(bytes: &[u8]) -> Option<Result<Converted, String>> {
    let read = if doc::is_doc(bytes) {
        doc::read(bytes)
    } else if rtf::is_rtf(bytes) {
        rtf::read(bytes)
    } else {
        odt::read(bytes)?
    };
    Some(read.and_then(|(parts, notes)| {
        Ok(Converted {
            bytes: parts.build()?,
            notes,
        })
    }))
}

/// Says what a reader of the new document would miss.
pub(super) fn left_out(pictures: usize, has_objects: bool) -> Vec<String> {
    let pictures = match pictures {
        0 => None,
        1 => Some("1 picture is left out because it can't be read.".to_owned()),
        n => Some(format!(
            "{n} pictures are left out because they can't be read."
        )),
    };
    let objects = has_objects.then(|| "Embedded objects show as pictures.".to_owned());
    pictures.into_iter().chain(objects).collect()
}

#[cfg(test)]
#[path = "convert_tests.rs"]
pub mod tests;
