//! Presentations in the format of PowerPoint 97-2003. The editor works on a converted deck, and
//! saving puts that into a new file next to the old one, which stays as it is.
use cowork_office::slides::{self, Deck};
use rune::{El, col, row, text};
use rune_kit::{ControlSize, Kit};

use crate::state::{AppState, NotificationRecord, NotificationTone};
use crate::theme::ThemeTokens;
use crate::views::base::ghost_button;

/// What the user has to know about an old file that is open.
pub(super) struct Old {
    /// What the new file does not keep.
    left_out: Vec<String>,
    is_explained: bool,
}

/// Opens a presentation, and tells whether it has to be saved as a new file.
pub(super) fn open(bytes: &[u8], path: &str) -> Result<(Deck, Option<Old>), String> {
    let (deck, left_out) = slides::open_any(bytes)?;
    // A new presentation can have an old name. It does not fit under that either.
    let is_old = slides::is_old(bytes) || split(path).1.is_some();
    let old = is_old.then_some(Old {
        left_out,
        is_explained: false,
    });
    Ok((deck, old))
}

/// A path without its extension, and the extension that belongs there instead of an old one.
fn split(path: &str) -> (&str, Option<&'static str>) {
    match path.rsplit_once('.') {
        Some((stem, extension)) if !extension.contains(['/', '\\']) => {
            (stem, slides::new_extension(extension))
        }
        _ => (path, None),
    }
}

/// Where saving puts the new file.
pub(super) fn new_path(path: &str) -> String {
    match split(path) {
        (stem, Some(extension)) => format!("{stem}.{extension}"),
        // The old file has the name of a new one already.
        (stem, None) => format!("{stem} converted.pptx"),
    }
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
        "This file has an old PowerPoint format. Save puts your changes into a new file, {}. The old file stays as it is.",
        name(&new_path(path))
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
