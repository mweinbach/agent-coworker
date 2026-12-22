//! Copying and pasting. A copy keeps everything in the text, for this document and for others that
//! are open here. Other programs get text and HTML, and what they copied comes in as HTML.

use std::sync::Arc;

use super::super::edit::{At, Copied, Editor};
use super::{Session, Spot};
use crate::html::{self, Block, Inline, Rich};

/// The attribute that tells which copy the HTML on the clipboard is from.
const MARK: &str = "data-cowork-copy";
/// Larger HTML does not get through a clipboard. Pictures are left out of it then.
const MAX_HTML: usize = 3 * 1024 * 1024;

/// Content copied from a document.
#[derive(Debug, Clone)]
pub struct Clip {
    text: String,
    html: Option<String>,
    id: String,
    /// The content itself, and the document it is from.
    copied: Result<(Arc<Copied>, Arc<()>), String>,
}

impl Clip {
    /// The text another program gets. It is a space for a picture, because a clipboard has to hold
    /// something.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The formatted text another program gets.
    pub fn html(&self) -> Option<&str> {
        self.html.as_deref()
    }

    /// Whether this is what the clipboard holds now. The text alone could be from anywhere, so the
    /// HTML has to say that it is this copy.
    pub fn is_on_clipboard(&self, text: &str, html: Option<&str>) -> bool {
        text == self.text && html.is_some_and(|h| h.contains(&format!("{MARK}=\"{}\"", self.id)))
    }

    /// Why pasting it in its document would not give back all that was copied, if so.
    pub(super) fn loss(&self) -> Option<&str> {
        self.copied.as_ref().err().map(String::as_str)
    }
}

/// The HTML for other programs.
fn html_of(copied: &Copied, id: &str) -> String {
    let mut rich = copied.rich();
    let mut size = 0;
    for_pictures(&mut rich.blocks, &mut |bytes| {
        // As text, a picture takes four bytes for three.
        size += bytes / 3 * 4;
        size <= MAX_HTML
    });
    let mut html = html::write(&rich);
    if html.len() > MAX_HTML {
        for_pictures(&mut rich.blocks, &mut |_| false);
        html = html::write(&rich);
    }
    format!("<div {MARK}=\"{id}\">{html}</div>")
}

/// Keeps the pictures that `keep` says yes to, by their size.
fn for_pictures(blocks: &mut [Block], keep: &mut impl FnMut(usize) -> bool) {
    for block in blocks {
        match block {
            Block::Paragraph(p) => p.inlines.retain(|inline| match inline {
                Inline::Picture(picture) => keep(picture.bytes.len()),
                Inline::Text(_) => true,
            }),
            Block::Table(t) => {
                for cell in t.rows.iter_mut().flatten() {
                    for_pictures(&mut cell.blocks, keep);
                }
            }
            Block::Rule => {}
        }
    }
}

/// What people should know about formatted content that didn't come in whole.
fn missing(rich: &Rich) -> Option<String> {
    let pictures = match rich.skipped_pictures {
        0 => None,
        1 => Some("A picture was left out because it wasn't on the clipboard.".to_owned()),
        n => Some(format!(
            "{n} pictures were left out because they weren't on the clipboard."
        )),
    };
    let cut = rich
        .is_cut
        .then(|| "The end was left out because there was too much to paste.".to_owned());
    let all: Vec<String> = pictures.into_iter().chain(cut).collect();
    (!all.is_empty()).then(|| all.join(" "))
}

impl Session {
    /// The selection, to paste again with [`Session::paste`].
    pub fn copy(&self) -> Option<Clip> {
        if !self.has_selection() {
            return None;
        }
        let ranges = self
            .selected()
            .into_iter()
            .map(|(id, start, end)| Ok((self.editor.find_para(&id)?, start, end)));
        let copied = ranges
            .collect::<Result<Vec<_>, String>>()
            .and_then(|ranges| self.editor.copy(&ranges));
        let mut text = self.selected_text();
        if text.is_empty() {
            text.push(' ');
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        Some(Clip {
            text,
            html: copied.as_ref().ok().map(|c| html_of(c, &id)),
            id,
            copied: copied.map(|c| (Arc::new(c), self.name.clone())),
        })
    }

    /// Puts copied content in, with its formatting, pictures, tables, and notes. Paragraphs that
    /// were copied whole keep their style and list where they don't join other text. In another
    /// document, styles are matched by name, and styles and lists it doesn't have come along.
    /// Returns what could not come along, for people to read.
    pub fn paste(&mut self, clip: &Clip) -> Result<Option<String>, String> {
        let Ok((copied, name)) = &clip.copied else {
            return self.insert(&clip.text).map(|()| None);
        };
        let is_own = Arc::ptr_eq(name, &self.name);
        let result =
            self.put_content(|editor, at, offset| editor.paste(at, offset, copied, is_own));
        match result {
            Err(error) if !is_own => {
                self.paste_rich(&copied.rich())?;
                Ok(Some(format!("Only basic formatting was kept. {error}")))
            }
            result => result.map(|()| None),
        }
    }

    /// Puts formatted content of another program in, such as what [`html::read`] gives, as one step
    /// to undo. Returns what could not come along, for people to read.
    pub fn paste_rich(&mut self, rich: &Rich) -> Result<Option<String>, String> {
        self.put_content(|editor, at, offset| editor.paste_rich(at, offset, rich))?;
        Ok(missing(rich))
    }

    /// Replaces the selection with what `work` puts in, and goes to the end of it.
    fn put_content(
        &mut self,
        work: impl FnOnce(&mut Editor, &At, usize) -> Result<(At, usize), String>,
    ) -> Result<(), String> {
        self.change(None, |s| {
            s.remove_selection()?;
            s.pending = None;
            let at = s.editor.find_para(&s.focus.block)?;
            let (at, offset) = work(&mut s.editor, &at, s.focus.offset)?;
            s.focus = Spot {
                block: s.editor.id_of(&at.part, at.node),
                offset,
            };
            s.anchor = s.focus.clone();
            Ok(())
        })
    }
}
