//! Window-local reading state for a comparison opened from a handoff.

pub(crate) mod detail;

use std::sync::Arc;

use serde_json::Value;

use crate::actions::{Action, ShellAction};
use crate::state::AppState;

pub(crate) struct ComparisonView {
    pub(super) thread_id: String,
    pub(crate) spec: Arc<Value>,
    pub(crate) workspace_id: Option<String>,
    pub(crate) workspace_path: Option<String>,
    pub(crate) differences_only: bool,
}

impl ComparisonView {
    pub(crate) fn open(s: &mut AppState, spec: Arc<Value>, workspace_id: Option<String>) {
        let Some(thread) = s.active_thread() else {
            return;
        };
        if workspace_id
            .as_ref()
            .is_some_and(|id| id != &thread.workspace_id)
        {
            return;
        }
        let view = Self {
            thread_id: thread.id.clone(),
            workspace_path: workspace_id.as_ref().and_then(|id| {
                s.workspaces
                    .iter()
                    .find(|w| w.id == *id)
                    .map(|w| w.path.clone())
            }),
            workspace_id,
            spec,
            differences_only: false,
        };
        Self::dismiss_preview(s);
        s.chat_ui.comparison = Some(view);
    }

    pub(crate) fn close(s: &mut AppState) {
        if s.chat_ui.comparison.take().is_some() {
            Self::dismiss_preview(s);
        }
    }

    fn dismiss_preview(s: &mut AppState) {
        if s.active_file_preview.is_some() || s.active_file_preview_request_id.is_some() {
            s.shell_ui.preview_maximized = false;
            s.dispatch(Action::Shell(ShellAction::CloseFilePreview));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{NativeAction, NavAction, StoreEvent};
    use crate::state::FilePreviewState;

    #[test]
    fn navigating_away_cancels_an_in_flight_report_file_preview() {
        let mut state = AppState::default();
        crate::scene_comparison(&mut state);
        state.dispatch(Action::Native(NativeAction::LoadFilePreview {
            workspace_id: "ws-demo".into(),
            path: "Alder.txt".into(),
        }));
        let request_id = state.active_file_preview_request_id.clone().unwrap();
        state.dispatch(Action::Navigate(NavAction::OpenNewChat {
            workspace_id: None,
        }));
        state.apply_store_event(StoreEvent::FilePreviewLoaded {
            request_id,
            workspace_id: "ws-demo".into(),
            path: "Alder.txt".into(),
            result: Ok(FilePreviewState::default()),
        });
        assert!(state.chat_ui.comparison.is_none());
        assert!(state.active_file_preview.is_none());
    }
}
