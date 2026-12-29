//! Client handling for the `cowork/view/show` server request (`showFile`).

use super::*;
use cowork_config::is_inside;

/// A `cowork/view/show` the user will see when they come back to this thread.
#[derive(Clone, Debug)]
pub(crate) struct LaterViewShow {
    pub workspace_id: String,
    pub path: String,
}

pub(super) fn apply(state: &mut AppState, workspace_id: &str, id: JsonRpcLiteId, params: &Value) {
    let Some(thread_id) = params.get("threadId").and_then(Value::as_str) else {
        reply(
            state,
            workspace_id,
            "",
            id,
            "failed",
            Some("The request did not name a chat."),
        );
        return;
    };
    let Some(path) = params
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        reply(
            state,
            workspace_id,
            thread_id,
            id,
            "failed",
            Some("The request did not name a file."),
        );
        return;
    };
    let has_place = params.get("page").is_some_and(|v| !v.is_null())
        || params.get("slide").is_some_and(|v| !v.is_null())
        || params
            .get("range")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        || params.get("line").is_some_and(|v| !v.is_null())
        || params
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());

    if !path_in_workspace(state, workspace_id, path) {
        reply(
            state,
            workspace_id,
            thread_id,
            id,
            "failed",
            Some("That file is not in this project."),
        );
        return;
    }

    let active = state.route().active_thread_id.as_deref() == Some(thread_id);
    if !active {
        state.later_view_shows.insert(
            thread_id.to_owned(),
            LaterViewShow {
                workspace_id: workspace_id.to_owned(),
                path: path.to_owned(),
            },
        );
        reply(state, workspace_id, thread_id, id, "later", None);
        return;
    }

    if state.command_palette_open || state.pending_confirm_dialog.is_some() {
        reply(
            state,
            workspace_id,
            thread_id,
            id,
            "offered",
            Some("A dialog is open."),
        );
        return;
    }

    open_path(state, workspace_id, path);
    if has_place {
        reply(
            state,
            workspace_id,
            thread_id,
            id,
            "opened",
            Some("The file is open. Go to the place in it."),
        );
    } else {
        reply(state, workspace_id, thread_id, id, "shown", None);
    }
}

pub(super) fn open_later_if_any(state: &mut AppState, thread_id: &str) {
    let Some(later) = state.later_view_shows.remove(thread_id) else {
        return;
    };
    if state.command_palette_open || state.pending_confirm_dialog.is_some() {
        state.later_view_shows.insert(thread_id.to_owned(), later);
        return;
    }
    open_path(state, &later.workspace_id, &later.path);
}

fn open_path(state: &mut AppState, workspace_id: &str, path: &str) {
    state.dispatch(Action::Native(NativeAction::LoadFilePreview {
        workspace_id: workspace_id.to_owned(),
        path: path.to_owned(),
    }));
}

fn path_in_workspace(state: &AppState, workspace_id: &str, path: &str) -> bool {
    let Some(root) = state.workspace_path(workspace_id) else {
        return false;
    };
    let resolved = state.resolve_workspace_fs_path(workspace_id, path);
    is_inside(Path::new(&root), Path::new(&resolved))
}

fn reply(
    state: &mut AppState,
    workspace_id: &str,
    thread_id: &str,
    id: JsonRpcLiteId,
    status: &str,
    detail: Option<&str>,
) {
    let mut result = json!({ "status": status });
    if let Some(detail) = detail.filter(|s| !s.is_empty()) {
        result["detail"] = Value::String(detail.to_owned());
    }
    if workspace_id.is_empty() {
        state.send_ws(WsCommand::SendServerResponse {
            workspace_id: String::new(),
            id,
            result,
        });
        return;
    }
    state.send_interaction_server_response(workspace_id.to_owned(), thread_id, id, result);
}
