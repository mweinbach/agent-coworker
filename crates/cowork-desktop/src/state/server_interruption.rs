//! Asks before a server restart ends chats that are still running.
//!
//! One server process runs every chat of a workspace, so replacing it (a restart, a stop, a
//! Remote Access or sandbox change) cuts off their turns. Those actions wait here for a
//! confirmation that names the chats; with nothing running they go straight through.

use super::*;

const CONFIRM_ID: &str = "interrupt-turns";
/// Chats named in the prompt before the rest are counted.
const NAMED_CHATS: usize = 3;

impl AppState {
    /// Holds `action` behind a confirmation when it would interrupt running chats. Returns the
    /// action when it can run now.
    pub(super) fn hold_interrupting_action(&mut self, action: Action) -> Option<Action> {
        hold_interrupting_action_impl(self, action)
    }

    /// Runs the held action, or drops it when the user cancelled. Returns false for a dialog
    /// that is not this one.
    pub(super) fn resolve_interrupting_action(&mut self, id: &str, confirmed: bool) -> bool {
        if id != CONFIRM_ID {
            return false;
        }
        if let Some(action) = self.pending_interrupting_action.take()
            && confirmed
        {
            self.dispatch_confirmed(action);
        }
        true
    }

    /// Runs an action without asking about the chats it interrupts.
    pub(crate) fn dispatch_confirmed(&mut self, action: Action) {
        dispatch_unguarded(self, action);
    }

    fn remote_access_workspace_id(&self) -> Option<String> {
        self.remote_access
            .workspace_id
            .clone()
            .or_else(|| self.active_workspace_id.clone())
    }

    /// The titles of chats with a turn running on this workspace's server.
    fn running_chat_titles(&self, workspace_id: &str) -> Vec<String> {
        let server_up = self
            .workspace_runtime_by_id
            .get(workspace_id)
            .is_some_and(|rt| matches!(rt.server_state, ServerLifecycleState::Running { .. }))
            || self.is_workspace_ws_connected(workspace_id);
        if !server_up {
            return Vec::new();
        }
        self.threads
            .iter()
            .filter(|thread| thread.workspace_id == workspace_id)
            .filter(|thread| {
                self.thread_runtime_by_id.get(&thread.id).is_some_and(|rt| {
                    rt.streaming || rt.active_turn_id.is_some() || rt.sending_composer_message()
                })
            })
            .map(|thread| match thread.title.trim() {
                "" => "Untitled chat".to_owned(),
                title => title.to_owned(),
            })
            .collect()
    }
}

/// What an action does to a running server, as a dialog title and button, and to which
/// workspaces. `None` when it leaves servers alone.
fn restart_effect(
    state: &AppState,
    action: &Action,
) -> Option<(&'static str, &'static str, Vec<String>)> {
    match action {
        Action::Native(NativeAction::RestartWorkspaceServer(id)) => {
            Some(("Restart the workspace server?", "Restart", vec![id.clone()]))
        }
        Action::Native(NativeAction::StopWorkspaceServer(id)) => Some((
            "Stop the workspace server?",
            "Stop server",
            vec![id.clone()],
        )),
        Action::Settings(SettingsAction::SetRemoteAccessEnabled(enabled)) => {
            let (title, label) = if *enabled {
                ("Turn on Remote Access?", "Turn on")
            } else {
                ("Turn off Remote Access?", "Turn off")
            };
            let workspaces = state.remote_access_workspace_id().into_iter().collect();
            Some((title, label, workspaces))
        }
        Action::Settings(SettingsAction::RotateRemoteAccessSession) => Some((
            "Create a new pairing session?",
            "Create new session",
            state.remote_access_workspace_id().into_iter().collect(),
        )),
        Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
            workspace_id,
            defaults,
        }) => {
            let workspaces = state.workspaces_restarted_by_defaults(workspace_id, defaults);
            (!workspaces.is_empty()).then_some((
                "Restart to change permissions?",
                "Change and restart",
                workspaces,
            ))
        }
        _ => None,
    }
}

fn hold_interrupting_action_impl(state: &mut AppState, action: Action) -> Option<Action> {
    let Some((title, confirm_label, workspace_ids)) = restart_effect(state, &action) else {
        return Some(action);
    };
    let titles: Vec<String> = workspace_ids
        .iter()
        .flat_map(|id| state.running_chat_titles(id))
        .collect();
    if titles.is_empty() {
        return Some(action);
    }
    let mut named: Vec<String> = titles
        .iter()
        .take(NAMED_CHATS)
        .map(|title| format!("“{title}”"))
        .collect();
    if titles.len() > NAMED_CHATS {
        named.push(format!("{} more", titles.len() - NAMED_CHATS));
    }
    let last = named.pop().unwrap_or_default();
    let named = if named.is_empty() {
        last
    } else {
        format!("{} and {last}", named.join(", "))
    };
    let effect = if matches!(action, Action::Native(NativeAction::StopWorkspaceServer(_))) {
        "This stops the workspace server."
    } else {
        "This restarts the workspace server."
    };
    let verb = if titles.len() == 1 { "is" } else { "are" };
    let replies = if titles.len() == 1 {
        "its current response"
    } else {
        "their current responses"
    };
    state.pending_confirm_dialog = Some(ConfirmDialogRequest {
        id: CONFIRM_ID.to_owned(),
        title: title.to_owned(),
        message: format!("{effect} {named} {verb} still running, and {replies} will stop."),
        confirm_label: confirm_label.to_owned(),
        cancel_label: "Cancel".to_owned(),
        destructive: true,
    });
    state.pending_interrupting_action = Some(action);
    None
}
