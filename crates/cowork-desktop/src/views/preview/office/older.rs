//! Older Word formats: .doc, .rtf, and .odt. The editor opens a .docx made from the file, and
//! saving writes that .docx next to it. The file itself is never written.

use std::path::Path;

use rune::{El, row, text};

use super::OfficeEditor;
use crate::theme::ThemeTokens;

/// How many names are tried before saving gives up.
const MAX_NAMES: u32 = 100;

pub(super) fn is_older(path: &str) -> bool {
    let extension = Path::new(path).extension().and_then(|e| e.to_str());
    extension.is_some_and(|e| {
        ["doc", "rtf", "odt"]
            .iter()
            .any(|o| e.eq_ignore_ascii_case(o))
    })
}

/// The .docx next to a file: `Plan.docx` for `Plan.doc`, then `Plan 2.docx`.
pub(super) fn beside(path: &str, number: u32) -> String {
    let path = Path::new(path);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let name = match number {
        0 | 1 => format!("{stem}.docx"),
        n => format!("{stem} {n}.docx"),
    };
    path.with_file_name(name).to_string_lossy().into_owned()
}

/// The next name to try after one was taken. `None` when the name was the person's own choice.
pub(super) fn next_name(e: &OfficeEditor) -> Option<u32> {
    (1..MAX_NAMES).contains(&e.beside).then_some(e.beside + 1)
}

/// Says what saving will do, and what the .docx leaves out.
pub(super) fn banner(e: &OfficeEditor, t: &ThemeTokens) -> El {
    let name = |path: &str| path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned();
    let mut words = format!(
        "Saving makes a new Word file, {}. {} stays as it is.",
        name(&beside(&e.path, 1)),
        name(&e.path)
    );
    for note in &e.left_out {
        words.push(' ');
        words.push_str(note);
    }
    row()
        .key("office-older")
        .w_full()
        .min_w(0.)
        .px(14.)
        .py(7.)
        .fill(t.fill_soft)
        .child(
            text(words)
                .font(t.ui_small)
                .color(t.text_muted)
                .wrap()
                .grow(1.)
                .shrink()
                .min_w(0.),
        )
}
