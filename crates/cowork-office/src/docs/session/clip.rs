//! Copying inside a document, which keeps everything in the text. Other apps get plain text.

use std::sync::Arc;

use super::super::edit::Copied;
use super::{Session, Spot};

/// Content copied from a document.
#[derive(Debug, Clone)]
pub struct Clip {
    text: String,
    /// The content itself, and the document it is from.
    copied: Result<(Copied, Arc<()>), String>,
}

impl Clip {
    /// What another app gets. It is a space for a picture, because a clipboard has to hold something.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Why pasting it in its document would not give back all that was copied, if so.
    pub(super) fn loss(&self) -> Option<&str> {
        self.copied.as_ref().err().map(String::as_str)
    }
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
        Some(Clip {
            text,
            copied: copied.map(|c| (c, self.name.clone())),
        })
    }

    /// Puts copied content in, with its formatting, pictures, tables, and notes. Paragraphs that
    /// were copied whole keep their style and list where they don't join other text. A copy from
    /// another document is pasted as text.
    pub fn paste(&mut self, clip: &Clip) -> Result<(), String> {
        let copied = clip.copied.as_ref().ok();
        let Some((copied, _)) = copied.filter(|c| Arc::ptr_eq(&c.1, &self.name)) else {
            return self.insert(&clip.text);
        };
        self.change(None, |s| {
            s.remove_selection()?;
            s.pending = None;
            let at = s.editor.find_para(&s.focus.block)?;
            let (at, offset) = s.editor.paste(&at, s.focus.offset, copied)?;
            s.focus = Spot {
                block: s.editor.id_of(&at.part, at.node),
                offset,
            };
            s.anchor = s.focus.clone();
            Ok(())
        })
    }
}
