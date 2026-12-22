//! Copying, cutting, and pasting shapes and slides.
//!
//! The copy itself stays in this process, because it can hold whole charts and layouts. The system
//! clipboard gets its text for other apps, and a token that tells whether it is still the latest.

use std::path::Path;

use cowork_office::slides::Clip;
use rune::{ClipboardContent, ClipboardOffer, Tx};
use serde_json::json;
use uuid::Uuid;

use super::{DeckEditor, Reach, keys, with};
use crate::state::AppState;

const TOKEN: &str = "application/x-cowork-slides";
/// Text beyond this would not fit on a slide in any size.
const MAX_TEXT: usize = 20_000;
pub(super) const PICTURES: [&str; 9] = [
    "png", "jpg", "jpeg", "gif", "bmp", "webp", "tif", "tiff", "svg",
];

/// The last shapes or slides copied. It outlives the editor, to be pasted into another deck.
pub(crate) struct Copied {
    token: String,
    clip: Clip,
}

/// Copies the selected shapes, or else the chosen slides. `cut` also removes them.
pub(super) fn copy(s: &mut AppState, cut: bool, tx: &mut Tx) {
    let Some(clip) = with(s, |e| if cut { e.cut() } else { e.copy() }).flatten() else {
        return;
    };
    let token = Uuid::new_v4().to_string();
    let mut offer = ClipboardOffer::new().mime(TOKEN, token.as_bytes());
    let text = clip.text();
    if !text.is_empty() {
        offer = offer.text(text);
    }
    tx.copy_formats(offer);
    s.preview_ui.copied_slides = Some(Copied { token, clip });
}

/// Pastes what was copied last, here or in another app.
pub(super) fn paste(tx: &mut Tx) {
    tx.read_clipboard_format(TOKEN, |s: &mut AppState, token, tx| {
        let copied = s.preview_ui.copied_slides.as_ref();
        let own = copied.filter(|c| token.as_deref() == Some(c.token.as_bytes()));
        if let Some(clip) = own.map(|c| c.clip.clone()) {
            with(s, |e| e.paste(&clip));
            keys::show_pasted(s, tx);
        } else {
            tx.read_clipboard(|s: &mut AppState, content, tx| {
                with(s, |e| e.paste_content(content));
                keys::show_pasted(s, tx);
            });
        }
    });
}

/// A paste while typing. Text goes into the field, and anything else onto the slide.
pub(super) fn paste_in_text(content: &ClipboardContent, tx: &mut Tx) -> bool {
    let is_text = !content.text().is_empty() && content.files().is_empty();
    if !is_text {
        paste(tx);
    }
    !is_text
}

impl DeckEditor {
    fn copy(&mut self) -> Option<Clip> {
        if !self.finish_editing() {
            return None;
        }
        let deck = &self.now.deck;
        let clip = if self.selected.is_empty() {
            Clip::slides(deck, &self.chosen_slides())
        } else {
            Clip::shapes(deck, &self.slide, &self.selected)
        };
        self.error = None;
        clip.map_err(|message| self.error = Some(message)).ok()
    }

    fn cut(&mut self) -> Option<Clip> {
        let clip = self.copy()?;
        let is_cut = if self.selected.is_empty() {
            self.delete_slide()
        } else {
            self.delete_selected()
        };
        is_cut.then_some(clip)
    }

    fn paste(&mut self, clip: &Clip) {
        if !self.finish_editing() {
            return;
        }
        if !clip.has_slides() && self.part().is_none() {
            self.error = Some("Add a slide to paste on first.".into());
            return;
        }
        let slide = self.slide.clone();
        let pasted = self.change(Reach::Slide, "", |deck| deck.paste(clip, &slide));
        let Some(ids) = pasted else { return };
        if clip.has_slides() {
            self.open_new_slides(ids);
        } else {
            self.selected = ids;
        }
    }

    /// Pastes what another app copied: pictures, or text in a box of its own.
    fn paste_content(&mut self, content: &ClipboardContent) {
        if !self.finish_editing() {
            return;
        }
        let has_content =
            !content.files().is_empty() || !content.text().is_empty() || content.image().is_some();
        if has_content && self.part().is_none() {
            self.error = Some("Add a slide to paste on first.".into());
        } else if !content.files().is_empty() {
            let is_picture = |path: &&std::path::PathBuf| {
                let kind = path.extension().unwrap_or_default().to_string_lossy();
                PICTURES.contains(&kind.to_ascii_lowercase().as_str())
            };
            let mut pictures = content.files().iter().filter(is_picture).peekable();
            self.error = pictures
                .peek()
                .is_none()
                .then(|| "Only pictures can be pasted from files.".into());
            for path in pictures {
                self.worker.load(path.clone(), None);
            }
        } else if !content.text().is_empty() {
            self.paste_text(content.text());
        } else if let Some(image) = content.image() {
            self.place_picture(Path::new("Pasted picture.png"), Ok(image.png().to_vec()));
        }
    }

    fn paste_text(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n");
        let text = text.trim_end_matches('\n');
        let count = text.chars().count();
        if count > MAX_TEXT {
            self.error = Some("This is too much text for one slide.".into());
            return;
        }
        if text.trim().is_empty() {
            return;
        }
        // About how many lines the text takes, so that the box starts high enough on the slide.
        let lines: usize = text.lines().map(|l| l.chars().count() / 60 + 1).sum();
        let mut op = self.middle(0.6, (lines as f32 * 0.05).clamp(0.1, 0.9));
        op["op"] = "add_text_box".into();
        op["text"] = text.split('\n').collect::<Vec<_>>().into();
        // Without a height the box grows with its text.
        op.as_object_mut().map(|op| op.remove("height"));
        self.select_new(vec![op]);
    }

    /// Copies the selected shapes beside themselves.
    pub(super) fn duplicate_selected(&mut self) {
        let op = match self.selected.as_slice() {
            [] => return,
            [one] => json!({ "op": "duplicate_shape", "slide": self.slide, "shape": one }),
            many => json!({ "op": "copy_shapes", "slide": self.slide, "shapes": many }),
        };
        self.select_new(vec![op]);
    }
}
