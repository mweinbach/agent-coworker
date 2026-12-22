//! Files of older formats: .doc, .rtf, and .odt documents, and presentations of PowerPoint 97-2003.
//! The editor works on a converted file, and saving puts that into a new file next to the old one,
//! which is never written.
use cowork_office::slides::{self, Deck};
use rune::{El, col, row, text};
use rune_kit::{ControlSize, Kit};

use super::OfficeEditor;
use crate::state::{AppState, NotificationRecord, NotificationTone};
use crate::theme::ThemeTokens;
use crate::views::base::ghost_button;

/// How many names are tried before saving gives up.
const MAX_NAMES: u32 = 100;

/// What the user has to know about an old file that is open.
pub(super) struct Old {
    /// What the new file does not keep.
    left_out: Vec<String>,
    is_explained: bool,
}

impl Old {
    pub(super) fn new(left_out: Vec<String>) -> Self {
        Self {
            left_out,
            is_explained: false,
        }
    }
}

/// The type that a file of an older Word format gets.
fn word_extension(old: &str) -> Option<&'static str> {
    let is_old = ["doc", "rtf", "odt"]
        .iter()
        .any(|o| old.eq_ignore_ascii_case(o));
    is_old.then_some("docx")
}

pub(super) fn is_word(path: &str) -> bool {
    split(path).1 == Some("docx")
}

/// Opens a presentation, and tells whether it has to be saved as a new file.
pub(super) fn open_slides(bytes: &[u8], path: &str) -> Result<(Deck, Option<Old>), String> {
    let (deck, left_out) = slides::open_any(bytes)?;
    // A new presentation can have an old name. It does not fit under that either.
    let is_old = slides::is_old(bytes) || split(path).1.is_some();
    Ok((deck, is_old.then(|| Old::new(left_out))))
}

/// A path without its extension, and the extension that belongs there instead of an old one.
fn split(path: &str) -> (&str, Option<&'static str>) {
    match path.rsplit_once('.') {
        Some((stem, extension)) if !extension.contains(['/', '\\']) => {
            let new = slides::new_extension(extension).or_else(|| word_extension(extension));
            (stem, new)
        }
        _ => (path, None),
    }
}

/// Where saving puts the new file: `Plan.docx` for `Plan.doc`, then `Plan 2.docx`.
pub(super) fn new_path(path: &str, number: u32) -> String {
    let count = match number {
        0 | 1 => String::new(),
        n => format!(" {n}"),
    };
    match split(path) {
        (stem, Some(extension)) => format!("{stem}{count}.{extension}"),
        // An old presentation can have the name of a new one already.
        (stem, None) => format!("{stem} converted{count}.pptx"),
    }
}

/// The next name to try after one was taken. `None` when the name was the person's own choice.
pub(super) fn next_name(e: &OfficeEditor) -> Option<u32> {
    (1..MAX_NAMES).contains(&e.beside).then_some(e.beside + 1)
}

fn name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Says where the changes went, because the open file is another one from now on.
pub(super) fn tell_saved(s: &mut AppState, old: &str, new: &str) {
    s.push_toast(NotificationRecord {
        key: "office-new-file".into(),
        title: format!("Saved as {}", name(new)),
        description: Some(format!("{} stays as it was.", name(old))),
        tone: NotificationTone::Success,
        ..Default::default()
    });
}

/// Explains what saving does, until the user has read it.
pub(super) fn banner(old: &Old, path: &str, k: &Kit, t: &ThemeTokens) -> Option<El> {
    if old.is_explained {
        return None;
    }
    let intro = format!(
        "This file has an older format. Save puts your changes into a new file, {}. The old file stays as it is.",
        name(&new_path(path, 1))
    );
    let mut words = col()
        .min_w(0.0)
        .grow(1.0)
        .gap(3.0)
        .child(text(intro).font(t.ui_small).color(t.text_base).wrap());
    for note in &old.left_out {
        words = words.child(
            text(note.as_str())
                .font(t.ui_small)
                .color(t.text_muted)
                .wrap(),
        );
    }
    let close = ghost_button("Got it")
        .control_size(ControlSize::Small)
        .on_press(|s: &mut AppState| {
            let office = s.preview_ui.office.as_deref_mut();
            if let Some(old) = office.and_then(|e| e.old.as_mut()) {
                old.is_explained = true;
            }
        })
        .build(k)
        .key("office-old-close");
    Some(
        row()
            .key("office-old")
            .w_full()
            .items_center()
            .gap(8.0)
            .px(12.0)
            .py(6.0)
            .fill(t.fill_soft)
            .child(words)
            .child(close),
    )
}
