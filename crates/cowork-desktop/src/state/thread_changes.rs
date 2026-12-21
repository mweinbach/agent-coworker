//! Chat changes made here first and confirmed by the server afterwards: rename, pin, unread,
//! section, archive, restore, delete and fork.
//!
//! The workspace server may be stopped or reconnecting when the user makes one, so each change
//! starts the server when needed and is held by the connection until it is ready. The server runs
//! requests concurrently, so at most one change of a kind is in flight per chat: a newer one waits
//! for the answer and only the latest value is sent.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThreadChange {
    Title,
    Pinned,
    Unread(bool),
    Section,
    Archived(bool),
    Delete,
    Fork,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PendingThreadChange {
    workspace_id: String,
    pub(super) thread_id: String,
    change: ThreadChange,
    /// A newer change of the same kind, sent once this one is answered.
    next: Option<(ThreadChange, Value)>,
}

impl PendingThreadChange {
    /// The value the chat should end up with.
    fn latest(&self) -> ThreadChange {
        self.next
            .as_ref()
            .map_or(self.change, |(change, _)| *change)
    }
}

impl ThreadChange {
    fn method(self) -> &'static str {
        match self {
            Self::Title => "cowork/session/title/set",
            Self::Pinned => "thread/pinned/set",
            Self::Unread(_) => "thread/unread/set",
            Self::Section => "thread/section/set",
            Self::Archived(_) => "thread/archived/set",
            Self::Delete => "cowork/session/delete",
            Self::Fork => "thread/fork",
        }
    }

    fn same_kind(self, other: Self) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&other)
    }

    /// The verb for "Couldn't … the chat". Marking a chat read happens on its own when it is
    /// opened, so a failure there is not worth a notice.
    fn verb(self) -> Option<&'static str> {
        Some(match self {
            Self::Title => "rename",
            Self::Pinned => "update the pin on",
            Self::Unread(true) => "mark as unread",
            Self::Unread(false) => return None,
            Self::Section => "move",
            Self::Archived(true) => "archive",
            Self::Archived(false) => "restore",
            Self::Delete => "delete",
            Self::Fork => "fork",
        })
    }
}

impl AppState {
    /// Sends a chat change, starting the workspace server when it is not running.
    pub(super) fn send_thread_change(
        &mut self,
        workspace_id: &str,
        thread_id: &str,
        change: ThreadChange,
        params: Value,
    ) -> Option<u64> {
        send_thread_change_impl(self, workspace_id, thread_id, change, params)
    }

    /// Applies the answer to a chat change. Returns true when a newer change of the same kind
    /// replaces it, so the answer no longer describes what the user wants.
    pub(super) fn settle_thread_change(
        &mut self,
        request_id: u64,
        error: Option<&WsRpcError>,
    ) -> bool {
        settle_thread_change_impl(self, request_id, error)
    }

    /// Whether the server has yet to confirm that this chat was restored from the archive.
    pub(super) fn has_unconfirmed_restore(&self, thread_id: &str) -> bool {
        self.threads
            .iter()
            .any(|thread| thread.id == thread_id && thread.restore_unconfirmed)
            || self
                .pending_thread_changes(thread_id)
                .any(|change| change == ThreadChange::Archived(false))
    }

    pub(super) fn pending_thread_changes(
        &self,
        thread_id: &str,
    ) -> impl Iterator<Item = ThreadChange> {
        self.pending_thread_change_by_rpc_id
            .values()
            .filter(move |pending| pending.thread_id == thread_id)
            .map(PendingThreadChange::latest)
    }

    /// Reads the project's chat list again so a rejected change shows the server's value.
    fn refresh_thread_list_after_rejection(&mut self, thread_id: &str) {
        let Some(project_id) = self
            .threads
            .iter()
            .find(|thread| thread.id == thread_id)
            .map(|thread| thread.effective_project_id().to_owned())
        else {
            return;
        };
        if self.is_workspace_ws_connected(&project_id) {
            self.dispatch(Action::Settings(SettingsAction::ListArchivedThreads {
                workspace_id: project_id,
            }));
        }
    }
}

fn send_thread_change_impl(
    state: &mut AppState,
    workspace_id: &str,
    thread_id: &str,
    change: ThreadChange,
    params: Value,
) -> Option<u64> {
    state.ensure_workspace_server_started(workspace_id);
    if change != ThreadChange::Fork
        && let Some(pending) = state
            .pending_thread_change_by_rpc_id
            .values_mut()
            .find(|pending| pending.thread_id == thread_id && pending.change.same_kind(change))
    {
        if change != ThreadChange::Delete {
            pending.next = Some((change, params));
        }
        return None;
    }
    let request_id = state.send_ws_request(workspace_id, change.method(), params, true);
    state.pending_thread_change_by_rpc_id.insert(
        request_id,
        PendingThreadChange {
            workspace_id: workspace_id.to_owned(),
            thread_id: thread_id.to_owned(),
            change,
            next: None,
        },
    );
    Some(request_id)
}

fn settle_thread_change_impl(
    state: &mut AppState,
    request_id: u64,
    error: Option<&WsRpcError>,
) -> bool {
    let Some(pending) = state.pending_thread_change_by_rpc_id.remove(&request_id) else {
        return false;
    };
    let PendingThreadChange {
        workspace_id,
        thread_id,
        change,
        next,
    } = pending;
    if let Some((change, params)) = next {
        let _ = state.send_thread_change(&workspace_id, &thread_id, change, params);
        return true;
    }
    let disconnected = error.is_some_and(|err| err.code == WsRpcError::DISCONNECTED);
    // An unreached server still has the chat archived: keep the mark, so the next chat list
    // sends the restore again instead of archiving (and later deleting) the chat.
    if change == ThreadChange::Archived(false)
        && !disconnected
        && let Some(thread) = state.threads.iter_mut().find(|t| t.id == thread_id)
        && std::mem::take(&mut thread.restore_unconfirmed)
        && !state.scene_mode
    {
        state.persist_state();
    }
    let Some(error) = error else {
        return false;
    };
    if let Some(verb) = change.verb() {
        let title = state
            .threads
            .iter()
            .find(|thread| thread.id == thread_id)
            .map(|thread| thread.title.trim())
            .filter(|title| !title.is_empty())
            .map_or_else(
                || format!("Couldn’t {verb} the chat"),
                |title| format!("Couldn’t {verb} “{title}”"),
            );
        let description = if !disconnected {
            error.message.clone()
        } else if change == ThreadChange::Archived(false) {
            "The workspace server isn’t running. The restore is sent again when it reconnects."
                .to_owned()
        } else {
            "The workspace server isn’t running. Restart it and try again.".to_owned()
        };
        state.push_toast(NotificationRecord {
            key: format!("chat-change:{thread_id}"),
            title,
            description: Some(description),
            tone: NotificationTone::Error,
            ..NotificationRecord::default()
        });
    }
    if !disconnected {
        state.refresh_thread_list_after_rejection(&thread_id);
    }
    false
}
