//! In-app notices: one per key, newest shown first in line, and a time limit for the ones that
//! only report something that went well.

use super::*;

/// How long a success or info notice stays. Warnings, errors and notices that carry a link stay
/// until they are dismissed or replaced.
const TOAST_SECS: f64 = 6.0;
/// Longer for a notice with an Undo button, which has to be read and reached.
const UNDO_TOAST_SECS: f64 = 10.0;

impl NotificationRecord {
    fn expires_at_secs(&self) -> Option<f64> {
        if self.link.is_some()
            || !matches!(
                self.tone,
                NotificationTone::Success | NotificationTone::Info
            )
        {
            return None;
        }
        let secs = if self.undo_archive_thread_id.is_some() {
            UNDO_TOAST_SECS
        } else {
            TOAST_SECS
        };
        Some(self.created_at_secs as f64 + secs)
    }
}

impl AppState {
    /// Shows a notice, replacing an earlier one with the same key.
    pub(crate) fn push_toast(&mut self, mut toast: NotificationRecord) {
        toast.created_at_secs = self.wall_clock_secs();
        self.toasts.retain(|t| t.key != toast.key);
        self.toasts.push(toast);
        self.shared_dirty = true;
    }

    /// Shows a failure that stays until it is dismissed or replaced.
    pub(crate) fn push_error_toast(&mut self, key: &str, title: &str, detail: &str) {
        let detail = detail.trim();
        self.push_toast(NotificationRecord {
            key: key.to_owned(),
            title: title.to_owned(),
            description: (!detail.is_empty()).then(|| detail.to_owned()),
            tone: NotificationTone::Error,
            ..NotificationRecord::default()
        });
    }

    /// Removes notices whose time is up. Returns whether one went (the caller commits) and the
    /// delay until the next one is due (the caller wakes then), so an idle window with no timed
    /// notice does nothing.
    pub(crate) fn tick_toasts(&mut self) -> (bool, Option<f64>) {
        let now = self.now_secs;
        let before = self.toasts.len();
        self.toasts
            .retain(|toast| toast.expires_at_secs().is_none_or(|at| at > now));
        let changed = self.toasts.len() != before;
        self.shared_dirty |= changed;
        let next = self
            .toasts
            .iter()
            .filter_map(NotificationRecord::expires_at_secs)
            .reduce(f64::min);
        (changed, next.map(|at| at - now + 0.005))
    }
}
