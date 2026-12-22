//! The notice that a large file is still being opened, with a way to stop that.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use cowork_office::progress::Progress;
use rune::{El, Tx, icon};
use rune_kit::{Kit, Toast};

use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::shell::icons;

/// Most files are open before anyone would read a notice.
const QUIET_SECS: f64 = 0.4;
const NOTICE: &str = "file-preview-opening";

/// How far a file is read. Two are the same when they are about the same read.
#[derive(Clone, Debug, Default)]
pub struct ReadProgress(pub Arc<Progress>);

impl PartialEq for ReadProgress {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A file that is being read for the preview.
pub(crate) struct Opening {
    request_id: String,
    name: String,
    progress: ReadProgress,
    since: f64,
    /// What the notice says, once there is one.
    shown: Option<String>,
}

/// Starts to follow a read. An earlier one is not needed anymore.
pub(crate) fn begin(s: &mut AppState, request_id: &str, path: &str) -> ReadProgress {
    stop(s);
    let progress = ReadProgress::default();
    let name = Path::new(path).file_name().unwrap_or_default();
    s.opening_file = Some(Opening {
        request_id: request_id.to_owned(),
        name: name.to_string_lossy().into_owned(),
        progress: progress.clone(),
        since: s.app_elapsed_secs,
        shown: None,
    });
    progress
}

/// The notice for a scene, which has no time to wait for it.
pub(crate) fn pose(s: &mut AppState, path: &str) {
    begin(s, "sample", path);
    s.active_file_preview_request_id = Some("sample".into());
    if let Some(opening) = &mut s.opening_file {
        opening.shown = Some("42% read".into());
    }
}

fn stop(s: &mut AppState) {
    if let Some(opening) = s.opening_file.take() {
        opening.progress.0.stop();
    }
}

pub(super) fn cancel(s: &mut AppState) {
    stop(s);
    s.active_file_preview_request_id = None;
    s.sync_preview_ui();
}

/// Updates the notice. A read whose result is not wanted anymore is stopped.
pub(crate) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let now = s.app_elapsed_secs;
    let Some(opening) = &mut s.opening_file else {
        return false;
    };
    if s.active_file_preview_request_id.as_ref() != Some(&opening.request_id) {
        let was_shown = opening.shown.is_some();
        stop(s);
        return was_shown;
    }
    let wait = opening.since + QUIET_SECS - now;
    if wait > 0.0 {
        tx.wake_after(Duration::from_secs_f64(wait));
        return false;
    }
    tx.wake_after(Duration::from_millis(100));
    let text = match opening.progress.0.share() {
        // The rest of the work is not measured.
        Some(share) if share < 1.0 => format!("{:.0}% read", f64::from(share) * 100.0),
        Some(_) => "Almost done".into(),
        None => "This can take a moment".into(),
    };
    let is_changed = opening.shown.as_ref() != Some(&text);
    opening.shown = Some(text);
    is_changed
}

pub(crate) fn notice(s: &AppState, k: &Kit, t: &ThemeTokens) -> Option<El> {
    let opening = s.opening_file.as_ref()?;
    let text = opening.shown.as_ref()?;
    let notice = Toast::new(NOTICE, format!("Opening {}", opening.name))
        .lead(
            icon(&icons::INFO, layout::ICON_SM)
                .color(t.info)
                .a11y_hidden(),
        )
        .description(text.clone())
        .action(k, "Cancel", true, |s: &mut AppState, _tx| cancel(s));
    Some(notice.build(k))
}
