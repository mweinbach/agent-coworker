//! Copying, cutting, and pasting shapes and slides.
//!
//! The copy itself stays in this process, because it can hold whole charts and layouts. The system
//! clipboard gets its text for other apps, and a token that tells whether it is still the latest.

use std::path::Path;

use cowork_office::html::{self, Rich};
use cowork_office::slides::Clip;
use rune::{ClipboardContent, ClipboardOffer, Tx};
use serde_json::{Value, json};
use uuid::Uuid;

use super::worker::Goal;
use super::{DeckEditor, Reach, keys, media, rich, with};
use crate::state::AppState;
use crate::views::preview::sheet::{DRAWING_TOKEN, copied_chart};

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

/// Pastes what was copied last, here or in another app. `is_plain` pastes only its text.
pub(super) fn paste(tx: &mut Tx, is_plain: bool) {
    tx.read_clipboard_format(TOKEN, move |s: &mut AppState, token, tx| {
        let copied = s.preview_ui.copied_slides.as_ref();
        let own = copied.filter(|c| !is_plain && token.as_deref() == Some(c.token.as_bytes()));
        if let Some(clip) = own.map(|c| c.clip.clone()) {
            with(s, |e| e.paste(&clip));
            keys::show_pasted(s, tx);
        } else {
            paste_foreign(s, tx, is_plain);
        }
    });
}

/// Pastes a chart from a sheet as a chart, and anything else as what another app would paste.
fn paste_foreign(s: &AppState, tx: &mut Tx, is_plain: bool) {
    if is_plain || s.preview_ui.copied_drawing.is_none() {
        read_foreign(tx, is_plain);
        return;
    }
    tx.read_clipboard_format(DRAWING_TOKEN, |s: &mut AppState, token, tx| {
        let chart = copied_chart(s, token.as_deref());
        if chart.is_some_and(|op| with(s, |e| e.paste_chart(op)) == Some(true)) {
            keys::show_pasted(s, tx);
        } else {
            read_foreign(tx, false);
        }
    });
}

fn read_foreign(tx: &mut Tx, is_plain: bool) {
    tx.read_clipboard(move |s: &mut AppState, content, tx| {
        with(s, |e| e.paste_content(content, is_plain));
        keys::show_pasted(s, tx);
    });
}

/// A paste while typing. Text goes into the field, and anything else onto the slide.
pub(super) fn paste_in_text(content: &ClipboardContent, tx: &mut Tx) -> bool {
    let is_text = !content.text().is_empty() && content.files().is_empty();
    if !is_text {
        paste(tx, false);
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

    /// Pastes what another app copied: pictures, tables, or text in a box of its own.
    fn paste_content(&mut self, content: &ClipboardContent, is_plain: bool) {
        if !self.finish_editing() {
            return;
        }
        let from_web = content.html().filter(|_| !is_plain);
        let from_web = from_web.map(html::read).filter(Rich::has_content);
        let has_content = !content.files().is_empty()
            || !content.text().is_empty()
            || content.image().is_some()
            || from_web.is_some();
        if has_content && self.part().is_none() {
            self.error = Some("Add a slide to paste on first.".into());
        } else if !content.files().is_empty() {
            let fits = |path: &&std::path::PathBuf| {
                let kind = path.extension().unwrap_or_default().to_string_lossy();
                PICTURES.contains(&kind.to_ascii_lowercase().as_str()) || media::is_media(path)
            };
            let mut files = content.files().iter().filter(fits).peekable();
            self.error = files
                .peek()
                .is_none()
                .then(|| "Only pictures, video, and sound can be pasted from files.".into());
            for path in files {
                self.load(path.clone(), Goal::Slide);
            }
        } else if from_web.is_some_and(|rich| self.paste_rich(&rich)) {
            // It is on the slide, or the reason why not is shown.
        } else if !content.text().is_empty() {
            self.paste_text(content.text());
        } else if let Some(image) = content.image() {
            self.place_picture(Path::new("Pasted picture.png"), Ok(image.png().to_vec()));
        }
    }

    /// False when the slide can only take a picture of the chart.
    fn paste_chart(&mut self, mut op: Value) -> bool {
        if !self.finish_editing() || self.part().is_none() {
            return false;
        }
        for (name, value) in self.middle(0.6, 0.6).as_object().into_iter().flatten() {
            op[name] = value.clone();
        }
        self.select_new(vec![op])
    }

    fn is_too_long(&mut self, text: &str) -> bool {
        let is_long = text.chars().count() > MAX_TEXT;
        if is_long {
            self.error = Some("This is too much text for one slide.".into());
        }
        is_long
    }

    /// False when the content can only be pasted as plain text.
    fn paste_rich(&mut self, rich: &Rich) -> bool {
        if self.is_too_long(&rich.text()) {
            return true;
        }
        let size = self.now.deck.size();
        let content = rich::read(rich, &self.slide, size);
        let is_done = content.is_some_and(|c| self.select_new_with(c.operations, &c.files));
        if is_done {
            self.error = rich.left_out();
        }
        is_done
    }

    fn paste_text(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n");
        let text = text.trim_end_matches('\n');
        if self.is_too_long(text) {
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
