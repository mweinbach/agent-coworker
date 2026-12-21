use super::super::*;
use super::uploaded;

#[test]
fn canvas_rename_reopens_harness_session_and_preserves_unsaved_edits() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.open_canvas_document("ws-1".to_string(), "/tmp/demo/notes.md".to_string());
    let open_req_1 = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/workspace/document/open" => Some(*request_id),
            _ => None,
        })
        .unwrap();
    let initial_gen = state.canvas_document.as_ref().unwrap().generation;
    state.apply_canvas_rpc_response(
        open_req_1,
        "cowork/workspace/document/open",
        &json!({
            "ok": true,
            "document": {
                "documentId": state.canvas_document.as_ref().unwrap().document_id,
                "generation": initial_gen,
                "path": "/tmp/demo/notes.md",
                "content": "original",
                "truncated": false
            }
        }),
    );
    // Simulate unsaved user edit before renaming the file.
    {
        let doc = state.canvas_document.as_mut().unwrap();
        doc.draft_content = "unsaved edits".to_string();
        doc.edit_revision += 1;
        doc.dirty_since_secs = Some(10.0);
    }
    let cmds_before = state.services.emitted_ws_commands.len();

    state.apply_store_event(StoreEvent::WorkspaceEntryRenamed {
        workspace_id: "ws-1".to_string(),
        old_path: "/tmp/demo/notes.md".to_string(),
        new_path: "/tmp/demo/renamed.md".to_string(),
    });

    let new_cmds = &state.services.emitted_ws_commands[cmds_before..];
    assert!(new_cmds.iter().any(|c| matches!(
        c,
        WsCommand::SendRequest { method, params, .. }
            if method == "cowork/workspace/document/close"
                && params["generation"] == json!(initial_gen)
    )));
    let (reopen_req_id, reopen_gen) = new_cmds
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "cowork/workspace/document/open"
                && params["path"] == json!("/tmp/demo/renamed.md") =>
            {
                Some((*request_id, params["generation"].as_u64().unwrap()))
            }
            _ => None,
        })
        .expect("rename must reopen canvas session at new path");
    assert!(reopen_gen > initial_gen);

    state.apply_canvas_rpc_response(
        reopen_req_id,
        "cowork/workspace/document/open",
        &json!({
            "ok": true,
            "document": {
                "documentId": state.canvas_document.as_ref().unwrap().document_id,
                "generation": reopen_gen,
                "path": "/tmp/demo/renamed.md",
                "content": "original",
                "truncated": false
            }
        }),
    );
    let doc = state.canvas_document.as_ref().unwrap();
    assert_eq!(doc.path, "/tmp/demo/renamed.md");
    assert_eq!(doc.generation, reopen_gen);
    assert_eq!(doc.disk_content, "original");
    assert_eq!(doc.draft_content, "unsaved edits");
    assert!(doc.dirty());
    assert_eq!(doc.status, CanvasDocumentStatus::Ready);

    // Saving now targets the reopened generation.
    state.request_canvas_save();
    assert!(state.services.emitted_ws_commands.iter().rev().any(|c| {
        matches!(
            c,
            WsCommand::SendRequest { method, params, .. }
                if method == "cowork/workspace/document/save"
                    && params["generation"] == json!(reopen_gen)
                    && params["content"] == json!("unsaved edits")
        )
    }));
}

/// Opens `/tmp/demo/notes.md` holding `content` at revision `fp-1` and returns the state.
fn canvas_rename_fixture(content: &str) -> AppState {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.now_secs = 100.0;
    state.open_canvas_document("ws-1".to_string(), "/tmp/demo/notes.md".to_string());
    let open_req = last_canvas_request(&state, "cowork/workspace/document/open")
        .expect("open request")
        .0;
    let (document_id, generation) = {
        let doc = state.canvas_document.as_ref().unwrap();
        (doc.document_id.clone(), doc.generation)
    };
    state.apply_canvas_rpc_response(
        open_req,
        "cowork/workspace/document/open",
        &json!({
            "ok": true,
            "document": {
                "documentId": document_id,
                "generation": generation,
                "path": "/tmp/demo/notes.md",
                "content": content,
                "truncated": false,
                "revision": { "modifiedAtMs": 1000.0, "changeTimeMs": 1000.0, "size": 8, "fingerprint": "fp-1" }
            }
        }),
    );
    assert_eq!(
        state.canvas_document.as_ref().unwrap().status,
        CanvasDocumentStatus::Ready
    );
    state
}

fn last_canvas_request(state: &AppState, wanted: &str) -> Option<(u64, Value)> {
    state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == wanted => Some((*request_id, params.clone())),
            _ => None,
        })
}

fn edit_canvas_draft(state: &mut AppState, content: &str) {
    let (document_id, generation) = {
        let doc = state.canvas_document.as_ref().unwrap();
        (doc.document_id.clone(), doc.generation)
    };
    state.dispatch(Action::Chat(ChatAction::UpdateCanvasDraft {
        document_id,
        generation,
        content: content.to_string(),
    }));
}

/// Renames the open document and answers the reopen with `disk_content` at revision `fp-2`.
fn rename_and_reopen_canvas(state: &mut AppState, disk_content: &str) {
    state.apply_store_event(StoreEvent::WorkspaceEntryRenamed {
        workspace_id: "ws-1".to_string(),
        old_path: "/tmp/demo/notes.md".to_string(),
        new_path: "/tmp/demo/renamed.md".to_string(),
    });
    let (reopen_req, params) = last_canvas_request(state, "cowork/workspace/document/open")
        .filter(|(_, params)| params["path"] == json!("/tmp/demo/renamed.md"))
        .expect("rename must reopen the canvas session at the new path");
    state.apply_canvas_rpc_response(
        reopen_req,
        "cowork/workspace/document/open",
        &json!({
            "ok": true,
            "document": {
                "documentId": params["documentId"],
                "generation": params["generation"],
                "path": "/tmp/demo/renamed.md",
                "content": disk_content,
                "truncated": false,
                "revision": { "modifiedAtMs": 2000.0, "changeTimeMs": 2000.0, "size": 14, "fingerprint": "fp-2" }
            }
        }),
    );
}

fn canvas_save_count(state: &AppState) -> usize {
    state
        .services
        .emitted_ws_commands
        .iter()
        .filter(|c| {
            matches!(c, WsCommand::SendRequest { method, .. }
                if method == "cowork/workspace/document/save")
        })
        .count()
}

#[test]
fn canvas_rename_reopen_keeps_known_conflict_and_never_autosaves_over_external_edits() {
    let mut state = canvas_rename_fixture("original");
    edit_canvas_draft(&mut state, "my edits");
    // A revision poll reports an external edit while the draft is unsaved.
    let (document_id, generation) = {
        let doc = state.canvas_document.as_ref().unwrap();
        (doc.document_id.clone(), doc.generation)
    };
    state.apply_canvas_rpc_response(
        900,
        "cowork/workspace/document/revision",
        &json!({
            "ok": true,
            "documentId": document_id,
            "generation": generation,
            "revision": { "modifiedAtMs": 2000.0, "changeTimeMs": 2000.0, "size": 14, "fingerprint": "fp-2" }
        }),
    );
    assert!(matches!(
        state.canvas_document.as_ref().unwrap().status,
        CanvasDocumentStatus::Conflict { .. }
    ));
    let saves_before = canvas_save_count(&state);

    rename_and_reopen_canvas(&mut state, "external edits");

    let doc = state.canvas_document.as_ref().unwrap();
    assert_eq!(doc.path, "/tmp/demo/renamed.md");
    assert_eq!(doc.draft_content, "my edits");
    assert!(doc.dirty());
    assert!(
        matches!(doc.status, CanvasDocumentStatus::Conflict { .. }),
        "a conflicted draft must stay in conflict after the rename reopen, got {:?}",
        doc.status
    );
    state.now_secs += 60.0;
    state.drain_events();
    // An explicit save (Cmd+S) must not slip past the conflict either: the reopened server
    // session already holds the external revision, so it would accept the overwrite.
    state.dispatch(Action::Chat(ChatAction::SaveCanvasDocument));
    assert_eq!(
        canvas_save_count(&state),
        saves_before,
        "no save may overwrite the external edits"
    );
    // The ordinary conflict choices still apply: Reload from disk discards the draft.
    state.dispatch(Action::Chat(ChatAction::ReloadCanvasDocument));
    let (reload_req, params) =
        last_canvas_request(&state, "cowork/workspace/document/open").unwrap();
    state.apply_canvas_rpc_response(
        reload_req,
        "cowork/workspace/document/open",
        &json!({
            "ok": true,
            "document": {
                "documentId": params["documentId"],
                "generation": params["generation"],
                "path": "/tmp/demo/renamed.md",
                "content": "external edits",
                "truncated": false
            }
        }),
    );
    let doc = state.canvas_document.as_ref().unwrap();
    assert_eq!(doc.status, CanvasDocumentStatus::Ready);
    assert_eq!(doc.draft_content, "external edits");
    assert!(!doc.dirty());
}

#[test]
fn canvas_rename_reopen_flags_external_edit_the_dirty_draft_was_not_based_on() {
    let mut state = canvas_rename_fixture("original");
    edit_canvas_draft(&mut state, "my edits");
    // No poll has seen the external edit yet; the reopen is the first read of it.
    assert_eq!(
        state.canvas_document.as_ref().unwrap().status,
        CanvasDocumentStatus::Ready
    );
    let saves_before = canvas_save_count(&state);

    rename_and_reopen_canvas(&mut state, "external edits");

    let doc = state.canvas_document.as_ref().unwrap();
    assert_eq!(doc.draft_content, "my edits");
    assert!(
        matches!(doc.status, CanvasDocumentStatus::Conflict { .. }),
        "reopened content that differs from the draft's baseline is a conflict, got {:?}",
        doc.status
    );
    state.now_secs += 60.0;
    state.drain_events();
    assert_eq!(
        canvas_save_count(&state),
        saves_before,
        "autosave must not overwrite the external edits"
    );
}

#[test]
fn canvas_rename_reopen_with_unchanged_disk_autosaves_the_dirty_draft() {
    let mut state = canvas_rename_fixture("original");
    edit_canvas_draft(&mut state, "my edits");

    rename_and_reopen_canvas(&mut state, "original");

    let doc = state.canvas_document.as_ref().unwrap();
    assert_eq!(doc.status, CanvasDocumentStatus::Ready);
    assert_eq!(doc.draft_content, "my edits");
    assert!(doc.dirty());
    let reopen_gen = doc.generation;
    state.now_secs += 60.0;
    state.drain_events();
    let (_, params) = last_canvas_request(&state, "cowork/workspace/document/save")
        .expect("the preserved draft autosaves to the renamed file");
    assert_eq!(params["generation"], json!(reopen_gen));
    assert_eq!(params["content"], json!("my edits"));
}

#[test]
fn canvas_rename_reopen_reading_back_an_in_flight_save_is_not_a_conflict() {
    let mut state = canvas_rename_fixture("original");
    edit_canvas_draft(&mut state, "my edits v1");
    state.dispatch(Action::Chat(ChatAction::SaveCanvasDocument));
    assert_eq!(
        state.canvas_document.as_ref().unwrap().status,
        CanvasDocumentStatus::Saving
    );
    edit_canvas_draft(&mut state, "my edits v2");

    // The rename lands before the save's response; the file now holds our own save.
    rename_and_reopen_canvas(&mut state, "my edits v1");

    let doc = state.canvas_document.as_ref().unwrap();
    assert_eq!(doc.status, CanvasDocumentStatus::Ready);
    assert_eq!(doc.draft_content, "my edits v2");
    assert!(doc.dirty());
}

#[test]
fn canvas_rename_reopen_of_clean_document_loads_new_content_as_ready() {
    let mut state = canvas_rename_fixture("original");

    rename_and_reopen_canvas(&mut state, "external edits");

    let doc = state.canvas_document.as_ref().unwrap();
    assert_eq!(doc.status, CanvasDocumentStatus::Ready);
    assert_eq!(doc.disk_content, "external edits");
    assert_eq!(doc.draft_content, "external edits");
    assert!(!doc.dirty());
}

#[test]
fn canonical_idless_todo_entries_deserialize_in_live_events_and_snapshots() {
    let mut state = AppState::default();
    let canonical_todos = json!([
        { "content": "Inspect bug", "status": "in_progress", "activeForm": "Inspecting bug" },
        { "content": "Write fix", "status": "pending", "activeForm": "Writing fix" }
    ]);

    state.reduce_cowork_event(
        "ws-1",
        &json!({
            "type": "todos",
            "sessionId": "th-live",
            "todos": canonical_todos
        }),
        100,
    );
    let live_rt = state.thread_runtime_by_id.get("th-live").unwrap();
    assert_eq!(live_rt.todos.len(), 2);
    assert_eq!(live_rt.todos[0].content, "Inspect bug");
    assert_eq!(live_rt.todos[0].status, "in_progress");
    assert!(!live_rt.todos[0].id.is_empty());
    assert_ne!(live_rt.todos[0].id, live_rt.todos[1].id);

    state.apply_thread_snapshot_response(
        "ws-1",
        &json!({
            "coworkSnapshot": {
                "sessionId": "th-snap",
                "lastEventSeq": 5,
                "todos": canonical_todos
            }
        }),
    );
    let snap_rt = state.thread_runtime_by_id.get("th-snap").unwrap();
    assert_eq!(snap_rt.todos.len(), 2);
    assert_eq!(snap_rt.todos[1].content, "Write fix");
    assert_ne!(snap_rt.todos[0].id, snap_rt.todos[1].id);
}

#[test]
fn clear_thread_usage_hard_cap_updates_server_budget_and_reconciles_response() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Budget test".to_string(),
        ..Default::default()
    });

    state.reduce_cowork_event(
        "ws-1",
        &json!({
            "type": "budget_exceeded",
            "sessionId": "th-1",
            "thresholdUsd": 2.5
        }),
        10,
    );
    let rt = state.thread_runtime_by_id.get("th-1").unwrap();
    assert_eq!(rt.usage_hard_cap, Some(2.5));
    assert!(rt.usage_hard_cap_reached);

    state.dispatch(Action::Chat(ChatAction::ClearThreadUsageHardCap(
        "th-1".to_string(),
    )));
    let (rpc_id, params) = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "cowork/session/usageBudget/set" => Some((*request_id, params.clone())),
            _ => None,
        })
        .expect("expected cowork/session/usageBudget/set RPC");
    assert_eq!(params["threadId"], json!("th-1"));
    assert_eq!(params.get("stopAtUsd"), Some(&Value::Null));
    // Must wait for server acknowledgement before clearing cap state.
    assert!(
        state
            .thread_runtime_by_id
            .get("th-1")
            .unwrap()
            .usage_hard_cap_reached
    );

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: rpc_id,
        method: "cowork/session/usageBudget/set".to_string(),
        result: Ok(json!({
            "event": {
                "type": "session_usage",
                "sessionId": "th-1",
                "usage": {
                    "totalPromptTokens": 500,
                    "totalCompletionTokens": 200,
                    "estimatedTotalCostUsd": 2.6,
                    "budgetStatus": {
                        "configured": false,
                        "warnAtUsd": Value::Null,
                        "stopAtUsd": Value::Null,
                        "warningTriggered": false,
                        "stopTriggered": false,
                        "currentCostUsd": 2.6
                    }
                }
            }
        })),
    });
    let rt = state.thread_runtime_by_id.get("th-1").unwrap();
    assert_eq!(rt.usage_hard_cap, None);
    assert!(!rt.usage_hard_cap_reached);
}

#[test]
fn replayed_server_interaction_requests_upsert_by_request_id() {
    let mut state = AppState::default();
    let req_input = json!({
        "threadId": "th-1",
        "itemId": "item-ask",
        "questions": [{ "id": "q1", "question": "Proceed?" }]
    });
    let req_approval = json!({
        "threadId": "th-1",
        "itemId": "item-cmd",
        "command": "git status"
    });

    state.apply_ws_server_request(
        "ws-1",
        JsonRpcLiteId::Number(42),
        "item/tool/requestUserInput",
        req_input.clone(),
    );
    state.apply_ws_server_request(
        "ws-1",
        JsonRpcLiteId::Number(43),
        "item/commandExecution/requestApproval",
        req_approval.clone(),
    );
    // Replaying the same request IDs after reconnect must upsert instead of duplicating.
    state.apply_ws_server_request(
        "ws-1",
        JsonRpcLiteId::Number(42),
        "item/tool/requestUserInput",
        req_input,
    );
    state.apply_ws_server_request(
        "ws-1",
        JsonRpcLiteId::Number(43),
        "item/commandExecution/requestApproval",
        req_approval,
    );
    let rt = state.thread_runtime_by_id.get("th-1").unwrap();
    assert_eq!(rt.pending_interactions.len(), 2);
}

#[test]
fn mcp_server_snapshots_stay_isolated_per_workspace() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Project A", "/tmp/a", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Project B", "/tmp/b", 2));
    state.active_workspace_id = Some("ws-a".to_string());
    state
        .workspace_socket_by_id
        .insert("ws-a".to_string(), WsConnectionState::Connected);
    state
        .workspace_socket_by_id
        .insert("ws-b".to_string(), WsConnectionState::Connected);

    // Project A loads its workspace-scoped connector `shared-name`.
    state.apply_ws_response(
        "ws-a",
        1,
        "cowork/mcp/servers/read",
        Ok(json!({
            "event": {
                "type": "mcp_servers",
                "servers": [{
                    "name": "shared-name",
                    "transport": { "type": "stdio", "command": "node", "args": ["a.js"] },
                    "enabled": true,
                    "source": "workspace"
                }]
            }
        })),
    );
    assert_eq!(state.mcp_servers_for_workspace("ws-a").len(), 1);
    assert_eq!(
        state.mcp_servers_for_workspace("ws-a")[0].name,
        "shared-name"
    );
    assert!(state.mcp_servers_for_workspace("ws-b").is_empty());

    // Switching to already-connected project B must clear active mirror and request B's snapshot.
    let before_switch = state.services.emitted_ws_commands.len();
    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-b".to_string(),
    )));
    assert!(state.mcp_servers.is_empty());
    assert!(state.mcp_servers_for_workspace("ws-b").is_empty());
    assert!(
        state.services.emitted_ws_commands[before_switch..]
            .iter()
            .any(|c| matches!(
                c,
                WsCommand::SendRequest {
                    workspace_id,
                    method,
                    ..
                } if workspace_id == "ws-b" && method == "cowork/mcp/servers/read"
            ))
    );

    // A late response from project A must NOT pollute project B's visible list.
    state.apply_ws_response(
        "ws-a",
        2,
        "cowork/mcp/servers/read",
        Ok(json!({
            "event": {
                "type": "mcp_servers",
                "servers": [{
                    "name": "only-in-a",
                    "transport": { "type": "stdio", "command": "node" },
                    "enabled": true,
                    "source": "workspace"
                }]
            }
        })),
    );
    assert!(state.mcp_servers.is_empty());
    assert!(state.mcp_servers_for_workspace("ws-b").is_empty());
    assert_eq!(state.mcp_servers_for_workspace("ws-a")[0].name, "only-in-a");

    // Project B's own response updates B without affecting A.
    state.apply_ws_response(
        "ws-b",
        3,
        "cowork/mcp/servers/read",
        Ok(json!({
            "event": {
                "type": "mcp_servers",
                "servers": [{
                    "name": "only-in-b",
                    "transport": { "type": "stdio", "command": "python" },
                    "enabled": true,
                    "source": "user"
                }]
            }
        })),
    );
    assert_eq!(state.mcp_servers.len(), 1);
    assert_eq!(state.mcp_servers[0].name, "only-in-b");
    assert_eq!(state.mcp_servers_for_workspace("ws-b")[0].name, "only-in-b");
    assert_eq!(state.mcp_servers_for_workspace("ws-a")[0].name, "only-in-a");
}

#[test]
fn opening_thread_in_unstarted_workspace_starts_server_and_hydrates_on_connect() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Project A", "/tmp/a", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Project B", "/tmp/b", 2));
    state.active_workspace_id = Some("ws-a".to_string());
    state.workspace_runtime_by_id.insert(
        "ws-a".to_string(),
        WorkspaceRuntime {
            server_state: ServerLifecycleState::Running {
                ws_url: "ws://127.0.0.1:7337/ws".to_string(),
                port: 7337,
            },
            ..Default::default()
        },
    );
    state
        .workspace_socket_by_id
        .insert("ws-a".to_string(), WsConnectionState::Connected);
    state.threads.push(ThreadRecord {
        id: "th-b-1".to_string(),
        workspace_id: "ws-b".to_string(),
        title: "Saved B chat".to_string(),
        ..Default::default()
    });

    // Clicking a saved conversation under project B directly starts B's server.
    state.dispatch(Action::Navigate(NavAction::OpenThread(
        "th-b-1".to_string(),
    )));

    assert_eq!(state.active_workspace_id.as_deref(), Some("ws-b"));
    assert!(state.services.emitted_native_commands.iter().any(|cmd| {
        matches!(
            cmd,
            NativeCommand::StartWorkspaceServer {
                workspace_id,
                path,
                ..
            } if workspace_id == "ws-b" && path == "/tmp/b"
        )
    }));
    assert!(state.services.emitted_native_commands.iter().any(|cmd| {
        matches!(
            cmd,
            NativeCommand::ReadLocalTranscript { thread_id, .. } if thread_id == "th-b-1"
        )
    }));

    // Once B finishes starting and initializes its WebSocket, stale pre-connect hydrate state
    // is cleared and a fresh `thread/hydrate` is emitted over the connected socket.
    let before_init = state.services.emitted_ws_commands.len();
    state.apply_store_event(StoreEvent::ServerListening {
        workspace_id: "ws-b".to_string(),
        ws_url: "ws://127.0.0.1:7338/ws".to_string(),
        port: 7338,
        browser_access_token: None,
    });
    state
        .workspace_socket_by_id
        .insert("ws-b".to_string(), WsConnectionState::Connected);
    let init_res: InitializeResult = serde_json::from_value(json!({
        "protocolVersion": "1",
        "serverInfo": { "name": "cowork-server" },
        "capabilities": { "experimentalApi": true },
        "transport": { "type": "websocket", "protocolMode": "jsonrpc-lite" }
    }))
    .unwrap();
    state.apply_store_event(StoreEvent::WsInitialized {
        workspace_id: "ws-b".to_string(),
        epoch: 0,
        result: Box::new(init_res),
    });

    assert!(
        state.services.emitted_ws_commands[before_init..]
            .iter()
            .any(|cmd| {
                matches!(
                    cmd,
                    WsCommand::SendRequest {
                        workspace_id,
                        method,
                        params,
                        ..
                    } if workspace_id == "ws-b"
                        && method == "thread/hydrate"
                        && params.get("threadId") == Some(&json!("th-b-1"))
                )
            })
    );
}

#[test]
fn enabling_shared_settings_copies_all_workspace_defaults_and_clears_inherited_overrides() {
    use crate::views::settings::workspaces::sync_workspace_defaults_everywhere;

    let mut state = AppState::default();
    state.desktop_settings.per_workspace_settings = false;

    let mut ws_a = WorkspaceRecord::new("ws-a", "Project A", "/tmp/a", 1);
    ws_a.default_provider = Some("openai".to_string());
    ws_a.default_model = Some("gpt-5".to_string());
    ws_a.default_preferred_child_model = Some("gpt-5-mini".to_string());
    ws_a.default_child_model_routing_mode = Some("cross-provider-allowlist".to_string());
    ws_a.default_preferred_child_model_ref = Some("openai:gpt-5-mini".to_string());
    ws_a.default_allowed_child_model_refs = vec![
        "openai:gpt-5-mini".to_string(),
        "anthropic:claude-sonnet-4-6".to_string(),
    ];
    ws_a.default_enable_mcp = false;
    ws_a.default_backups_enabled = true;
    ws_a.provider_options = Some(json!({ "openai": { "reasoningEffort": "high" } }));
    ws_a.user_name = Some("Ada".to_string());
    ws_a.user_profile = Some(json!({
        "instructions": "Be concise",
        "work": "Systems",
        "details": ""
    }));
    // Project A sets workflow concurrency, advanced memory, and skill improvement,
    // while inheriting overflow, tool calling, memory model, and skill improvement model.
    ws_a.defaults = json!({
        "defaultWorkflowMaxConcurrentAgents": 6,
        "defaultAdvancedMemory": true,
        "defaultSkillImprovementEnabled": true,
        "defaultSkillImprovementScope": "global",
        "defaultSkillImprovementExcludedSkills": ["noisy-skill"],
        "reasoningEffort": "high"
    });

    let mut ws_b = WorkspaceRecord::new("ws-b", "Project B", "/tmp/b", 2);
    ws_b.default_provider = Some("anthropic".to_string());
    ws_b.default_model = Some("claude-sonnet-4-6".to_string());
    ws_b.default_preferred_child_model = Some("claude-haiku-4-5".to_string());
    ws_b.default_child_model_routing_mode = Some("same-provider".to_string());
    ws_b.default_preferred_child_model_ref = Some("anthropic:claude-haiku-4-5".to_string());
    ws_b.default_allowed_child_model_refs = vec!["google:gemini-2.5-flash".to_string()];
    ws_b.default_enable_mcp = true;
    ws_b.default_backups_enabled = false;
    ws_b.provider_options = Some(json!({ "anthropic": { "thinking": true } }));
    ws_b.defaults = json!({
        "defaultToolOutputOverflowChars": 12000,
        "toolOutputOverflowChars": 12000,
        "defaultToolCalling": { "codeMode": true, "deferredToolSearch": true, "strategy": "harness" },
        "toolCalling": { "codeMode": true, "deferredToolSearch": true, "strategy": "harness" },
        "defaultMemoryGenerationModel": "anthropic:claude-haiku-4-5",
        "memoryGenerationModel": "anthropic:claude-haiku-4-5",
        "defaultSkillImprovementModel": "anthropic:claude-haiku-4-5",
        "skillImprovementModel": "anthropic:claude-haiku-4-5",
        "defaultWorkflowMaxConcurrentAgents": 2,
        "workflowMaxConcurrentAgents": 2,
        "defaultAdvancedMemory": false,
        "advancedMemory": false,
        "defaultSkillImprovementEnabled": false,
        "skillImprovementEnabled": false,
        "defaultSkillImprovementScope": "workspace",
        "skillImprovementScope": "workspace",
        "defaultSkillImprovementExcludedSkills": ["other-skill"],
        "skillImprovementExcludedSkills": ["other-skill"],
        "lmStudioEnabled": false
    });

    state.workspaces.push(ws_a);
    state.workspaces.push(ws_b);
    state
        .workspace_socket_by_id
        .insert("ws-a".to_string(), WsConnectionState::Connected);
    state
        .workspace_socket_by_id
        .insert("ws-b".to_string(), WsConnectionState::Connected);
    state.active_workspace_id = Some("ws-a".to_string());

    sync_workspace_defaults_everywhere(&mut state, "ws-a");

    // Desktop workspace B must now match A across all fields and have cleared inherited keys.
    let b = state.workspaces.iter().find(|w| w.id == "ws-b").unwrap();
    assert_eq!(b.default_provider.as_deref(), Some("openai"));
    assert_eq!(b.default_model.as_deref(), Some("gpt-5"));
    assert_eq!(
        b.default_preferred_child_model.as_deref(),
        Some("gpt-5-mini")
    );
    assert_eq!(
        b.default_child_model_routing_mode.as_deref(),
        Some("cross-provider-allowlist")
    );
    assert_eq!(
        b.default_preferred_child_model_ref.as_deref(),
        Some("openai:gpt-5-mini")
    );
    assert_eq!(
        b.default_allowed_child_model_refs,
        vec![
            "openai:gpt-5-mini".to_string(),
            "anthropic:claude-sonnet-4-6".to_string()
        ]
    );
    assert_eq!(
        b.provider_options,
        Some(json!({ "openai": { "reasoningEffort": "high" } }))
    );
    assert_eq!(b.defaults["workflowMaxConcurrentAgents"], json!(6));
    assert_eq!(b.defaults["advancedMemory"], json!(true));
    assert_eq!(b.defaults["skillImprovementEnabled"], json!(true));
    assert_eq!(b.defaults["skillImprovementScope"], json!("global"));
    assert_eq!(
        b.defaults["skillImprovementExcludedSkills"],
        json!(["noisy-skill"])
    );
    assert_eq!(b.defaults["reasoningEffort"], json!("high"));
    assert!(b.defaults.get("lmStudioEnabled").is_none());
    assert!(b.defaults.get("defaultToolOutputOverflowChars").is_none());
    assert!(b.defaults.get("toolOutputOverflowChars").is_none());
    assert!(b.defaults.get("defaultToolCalling").is_none());
    assert!(b.defaults.get("toolCalling").is_none());
    assert!(b.defaults.get("defaultMemoryGenerationModel").is_none());
    assert!(b.defaults.get("memoryGenerationModel").is_none());
    assert!(b.defaults.get("defaultSkillImprovementModel").is_none());
    assert!(b.defaults.get("skillImprovementModel").is_none());

    // Harness RPC sent to ws-b must carry all fields AND explicit clear sentinels.
    let b_rpcs: Vec<&Value> = state
        .services
        .emitted_ws_commands
        .iter()
        .filter_map(|c| match c {
            WsCommand::SendRequest {
                workspace_id,
                method,
                params,
                ..
            } if workspace_id == "ws-b" && method == "cowork/session/defaults/apply" => {
                Some(params)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        b_rpcs.len(),
        1,
        "expected exactly one defaults/apply RPC for ws-b"
    );
    let cfg = &b_rpcs[0]["config"];
    assert_eq!(
        cfg["childModelRoutingMode"],
        json!("cross-provider-allowlist")
    );
    assert_eq!(cfg["preferredChildModel"], json!("gpt-5-mini"));
    assert_eq!(cfg["preferredChildModelRef"], json!("openai:gpt-5-mini"));
    assert_eq!(
        cfg["allowedChildModelRefs"],
        json!(["openai:gpt-5-mini", "anthropic:claude-sonnet-4-6"])
    );
    assert_eq!(cfg["workflowMaxConcurrentAgents"], json!(6));
    assert_eq!(cfg["advancedMemory"], json!(true));
    assert_eq!(cfg["skillImprovementEnabled"], json!(true));
    assert_eq!(cfg["skillImprovementScope"], json!("global"));
    assert_eq!(
        cfg["skillImprovementExcludedSkills"],
        json!(["noisy-skill"])
    );
    assert_eq!(
        cfg["providerOptions"],
        json!({ "openai": { "reasoningEffort": "high" } })
    );
    assert_eq!(cfg["clearToolOutputOverflowChars"], json!(true));
    assert!(cfg.get("toolOutputOverflowChars").is_none());
    assert_eq!(cfg["clearToolCalling"], json!(true));
    assert!(cfg.get("toolCalling").is_none());
    assert_eq!(cfg["clearMemoryGenerationModel"], json!(true));
    assert!(cfg.get("memoryGenerationModel").is_none());
    assert_eq!(cfg["clearSkillImprovementModel"], json!(true));
    assert!(cfg.get("skillImprovementModel").is_none());

    // Now clear provider options on Project A and re-share to Project B: both desktop state
    // and the harness `cowork/session/defaults/apply` RPC must carry `clearProviderOptions: true`.
    state
        .workspaces
        .iter_mut()
        .find(|w| w.id == "ws-a")
        .unwrap()
        .provider_options = None;
    state.services.emitted_ws_commands.clear();
    sync_workspace_defaults_everywhere(&mut state, "ws-a");

    let b_after_clear = state.workspaces.iter().find(|w| w.id == "ws-b").unwrap();
    assert_eq!(b_after_clear.provider_options, None);
    assert!(b_after_clear.defaults.get("providerOptions").is_none());
    assert!(b_after_clear.defaults.get("clearProviderOptions").is_none());

    let b_clear_rpc = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                workspace_id,
                method,
                params,
                ..
            } if workspace_id == "ws-b" && method == "cowork/session/defaults/apply" => {
                Some(params)
            }
            _ => None,
        })
        .expect("expected defaults/apply RPC for ws-b after clearing providerOptions");
    assert_eq!(b_clear_rpc["config"]["clearProviderOptions"], json!(true));
    assert!(b_clear_rpc["config"].get("providerOptions").is_none());
}

#[test]
fn generate_memory_uses_the_conversation_workspace_and_waits_for_its_server() {
    const METHOD: &str = "cowork/memory/advanced/generate";
    let mut state = AppState {
        workspaces: vec![
            WorkspaceRecord::new("ws-a", "Project A", "/project-a", 1),
            WorkspaceRecord::new("ws-b", "Project B", "/project-b", 1),
        ],
        active_workspace_id: Some("ws-b".into()),
        ..Default::default()
    };
    state.threads.push(ThreadRecord {
        id: "th-a".into(),
        workspace_id: "ws-a".into(),
        project_id: Some("ws-b".into()),
        ..Default::default()
    });

    state.generate_memory_for_thread("th-a");
    assert!(state.pending_memory_generation.is_empty());
    assert!(state.toasts.is_empty());
    state.threads[0].message_count = 1;
    state.generate_memory_for_thread("th-a");
    assert!(state.pending_memory_generation.is_empty());
    assert_eq!(state.toasts.last().unwrap().title, "Advanced memory is off");
    state.workspaces[0].defaults = json!({"defaultAdvancedMemory": true});
    state.generate_memory_for_thread("th-a");
    assert!(state.pending_memory_generation["ws-a"].1.is_none());
    assert!(state.services.emitted_native_commands.iter().any(|cmd| matches!(
        cmd, NativeCommand::StartWorkspaceServer { workspace_id, .. } if workspace_id == "ws-a"
    )));
    state
        .workspace_socket_by_id
        .insert("ws-a".into(), WsConnectionState::Connected);
    state.apply_store_event(StoreEvent::WsInitialized {
        workspace_id: "ws-a".into(),
        epoch: 0,
        result: Box::new(
            serde_json::from_value(json!({
                "protocolVersion": "1",
                "serverInfo": { "name": "cowork-server" },
                "capabilities": { "experimentalApi": true },
                "transport": { "type": "websocket", "protocolMode": "jsonrpc-lite" }
            }))
            .unwrap(),
        ),
    });
    let id = state.pending_memory_generation["ws-a"].1.unwrap();
    assert!(state.services.emitted_ws_commands.iter().any(|cmd| matches!(
        cmd, WsCommand::SendRequest { workspace_id, request_id, method, params, retry_on_disconnect: false, .. }
            if workspace_id == "ws-a" && *request_id == id && method == METHOD
            && params == &json!({"cwd": "/project-a", "threadId": "th-a"})
    )));
    let count = state.services.emitted_ws_commands.len();
    state.generate_memory_for_thread("th-a");
    assert_eq!(state.services.emitted_ws_commands.len(), count);
    assert!(!state.apply_ws_response("ws-b", id, METHOD, Ok(json!({}))));
    assert!(!state.apply_ws_response("ws-a", id + 1, METHOD, Ok(json!({}))));
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".into(),
        request_id: id,
        method: METHOD.into(),
        result: Ok(
            json!({"event": {"type": "advanced_memory_list", "memories": [{"slug": "notes"}]}}),
        ),
    });
    assert!(state.pending_memory_generation.is_empty());
    assert_eq!(
        state.workspace_runtime_by_id["ws-a"].advanced_memories[0]["slug"],
        "notes"
    );
    assert_eq!(state.toasts.last().unwrap().tone, NotificationTone::Success);

    state.generate_memory_for_thread("th-a");
    let retry = state.pending_memory_generation["ws-a"].1.unwrap();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".into(),
        request_id: retry,
        method: METHOD.into(),
        result: Err(WsRpcError {
            code: -32000,
            message: "Model unavailable".into(),
            data: None,
        }),
    });
    assert!(state.pending_memory_generation.is_empty());
    let toast = state.toasts.last().unwrap();
    assert_eq!(toast.tone, NotificationTone::Error);
    assert_eq!(toast.description.as_deref(), Some("Model unavailable"));

    state.workspace_socket_by_id.remove("ws-a");
    state.generate_memory_for_thread("th-a");
    assert!(state.pending_memory_generation["ws-a"].1.is_none());
    state.apply_store_event(StoreEvent::WsStateChanged {
        workspace_id: "ws-a".into(),
        epoch: 1,
        state: WsConnectionState::Exhausted {
            reason: "Offline".into(),
        },
    });
    assert!(state.pending_memory_generation.is_empty());
    assert_eq!(state.toasts.last().unwrap().tone, NotificationTone::Error);
}

#[test]
fn memory_upserts_keep_drafts_open_until_acknowledged() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Project A", "/tmp/a", 1));
    state.settings_ui.memory_dialog_open = true;
    state.settings_ui.memory_content_edit = TextEdit::new("Remember this fact");
    state.dispatch(Action::Settings(SettingsAction::UpsertScopedMemory {
        workspace_id: "ws-a".to_string(),
        scope: "workspace".to_string(),
        id: Some("fact-a".to_string()),
        content: "Remember this fact".to_string(),
        mode: Some("create".to_string()),
    }));
    assert!(state.settings_ui.memory_dialog_open);
    assert_eq!(
        state.settings_ui.memory_content_edit.text,
        "Remember this fact"
    );
    let scoped_rpc = state
        .pending_memory_upsert_rpc
        .as_ref()
        .map(|p| p.request_id)
        .expect("scoped upsert should be correlated");

    state.apply_ws_response(
        "ws-a",
        scoped_rpc,
        "cowork/memory/upsert",
        Err(crate::ws::WsRpcError {
            code: -32000,
            message: "duplicate memory title".to_string(),
            data: None,
        }),
    );
    assert!(state.settings_ui.memory_dialog_open);
    assert_eq!(
        state.settings_ui.memory_content_edit.text,
        "Remember this fact"
    );

    state.dispatch(Action::Settings(SettingsAction::UpsertScopedMemory {
        workspace_id: "ws-a".to_string(),
        scope: "workspace".to_string(),
        id: Some("fact-a".to_string()),
        content: "Remember this fact".to_string(),
        mode: Some("create".to_string()),
    }));
    let scoped_retry = state
        .pending_memory_upsert_rpc
        .as_ref()
        .map(|p| p.request_id)
        .expect("scoped retry should be correlated");
    state.apply_ws_response(
        "ws-a",
        scoped_retry,
        "cowork/memory/upsert",
        Ok(json!({ "ok": true })),
    );
    assert!(!state.settings_ui.memory_dialog_open);

    state.settings_ui.advanced_memory_dialog_open = true;
    state.settings_ui.advanced_memory_editing_slug = Some("guide-a".to_string());
    state.dispatch(Action::Settings(SettingsAction::UpsertAdvancedMemory {
        workspace_id: "ws-a".to_string(),
        entry: json!({
            "slug": "guide-a",
            "name": "Guide A",
            "description": "remembered guidance",
            "type": "project",
            "body": "Advanced body"
        }),
    }));
    assert!(state.settings_ui.advanced_memory_dialog_open);
    assert_eq!(
        state.settings_ui.advanced_memory_editing_slug.as_deref(),
        Some("guide-a")
    );
    let advanced_rpc = state
        .pending_advanced_memory_upsert_rpc
        .as_ref()
        .map(|p| p.request_id)
        .expect("advanced upsert should be correlated");
    state.apply_ws_response(
        "ws-a",
        advanced_rpc,
        "cowork/memory/advanced/upsert",
        Err(crate::ws::WsRpcError {
            code: -32000,
            message: "connection dropped".to_string(),
            data: None,
        }),
    );
    assert!(state.settings_ui.advanced_memory_dialog_open);
    assert_eq!(
        state.settings_ui.advanced_memory_editing_slug.as_deref(),
        Some("guide-a")
    );
}

#[test]
fn late_memory_save_acks_close_only_the_unchanged_originating_editor() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Project A", "/tmp/a", 1));
    let open_fact = |state: &mut AppState, key: &str, content: &str| {
        state.settings_ui.memory_dialog_open = true;
        state.settings_ui.memory_editor_generation += 1;
        state.settings_ui.memory_editing_key = Some(key.to_string());
        state.settings_ui.memory_key_edit = TextEdit::new(key);
        state.settings_ui.memory_content_edit = TextEdit::new(content);
    };
    let save_fact = |state: &mut AppState| -> u64 {
        state.dispatch(Action::Settings(SettingsAction::UpsertScopedMemory {
            workspace_id: "ws-a".to_string(),
            scope: "workspace".to_string(),
            id: state.settings_ui.memory_editing_key.clone(),
            content: state.settings_ui.memory_content_edit.text.clone(),
            mode: Some("upsert".to_string()),
        }));
        state.pending_memory_upsert_rpc.as_ref().unwrap().request_id
    };
    let ack = |state: &mut AppState, rpc: u64, method: &str| {
        state.apply_ws_response("ws-a", rpc, method, Ok(json!({ "ok": true })));
    };

    // Save fact A, cancel, then open fact B and start typing before A's ack arrives.
    open_fact(&mut state, "fact-a", "Alpha");
    let rpc_a = save_fact(&mut state);
    state.settings_ui.memory_dialog_open = false;
    open_fact(&mut state, "fact-b", "Beta draft");
    ack(&mut state, rpc_a, "cowork/memory/upsert");
    assert!(
        state.settings_ui.memory_dialog_open,
        "B's editor must stay open"
    );
    assert_eq!(
        state.settings_ui.memory_editing_key.as_deref(),
        Some("fact-b")
    );
    assert_eq!(state.settings_ui.memory_content_edit.text, "Beta draft");
    assert!(state.pending_memory_upsert_rpc.is_none());

    // Editing the same draft after submitting keeps it open on the ack too.
    let rpc_b = save_fact(&mut state);
    state.settings_ui.memory_content_edit = TextEdit::new("Beta draft, revised");
    ack(&mut state, rpc_b, "cowork/memory/upsert");
    assert!(state.settings_ui.memory_dialog_open);
    assert_eq!(
        state.settings_ui.memory_content_edit.text,
        "Beta draft, revised"
    );

    // An unchanged draft closes when its own save is acknowledged.
    let rpc_b2 = save_fact(&mut state);
    ack(&mut state, rpc_b2, "cowork/memory/upsert");
    assert!(!state.settings_ui.memory_dialog_open);
    assert!(state.settings_ui.memory_editing_key.is_none());

    // Same rules for memory files.
    let save_guide = |state: &mut AppState| -> u64 {
        state.dispatch(Action::Settings(SettingsAction::UpsertAdvancedMemory {
            workspace_id: "ws-a".to_string(),
            entry: json!({ "slug": "guide-a", "name": "Guide A", "body": "body" }),
        }));
        state
            .pending_advanced_memory_upsert_rpc
            .as_ref()
            .unwrap()
            .request_id
    };
    state.settings_ui.advanced_memory_dialog_open = true;
    state.settings_ui.advanced_memory_editor_generation += 1;
    state.settings_ui.advanced_memory_editing_slug = Some("guide-a".to_string());
    let rpc_guide = save_guide(&mut state);
    // Reopen the editor (Add memory) before the ack: a new editor generation.
    state.settings_ui.advanced_memory_editor_generation += 1;
    state.settings_ui.advanced_memory_editing_slug = None;
    state.settings_ui.advanced_memory_content_edit = TextEdit::new("new note");
    ack(&mut state, rpc_guide, "cowork/memory/advanced/upsert");
    assert!(state.settings_ui.advanced_memory_dialog_open);
    assert_eq!(
        state.settings_ui.advanced_memory_content_edit.text,
        "new note"
    );

    let rpc_note = save_guide(&mut state);
    ack(&mut state, rpc_note, "cowork/memory/advanced/upsert");
    assert!(!state.settings_ui.advanced_memory_dialog_open);
}

#[test]
fn backup_reads_wait_for_workspace_opt_in_and_skip_late_disabled_errors() {
    const READ: &str = "cowork/backups/workspace/read";
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Project A", "/tmp/a", 1));
    state.active_workspace_id = Some("ws-a".into());
    state
        .workspace_socket_by_id
        .insert("ws-a".into(), WsConnectionState::Connected);
    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Backup,
    ))));
    let requests = |state: &AppState, rpc: &str| {
        state
            .services
            .emitted_ws_commands
            .iter()
            .filter_map(|cmd| match cmd {
                WsCommand::SendRequest {
                    request_id, method, ..
                } if method == rpc => Some(*request_id),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(requests(&state, READ).is_empty());
    let set = |state: &mut AppState, enabled| {
        state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
            workspace_id: "ws-a".into(),
            defaults: json!({"defaultBackupsEnabled": enabled}),
        }));
    };
    set(&mut state, true);
    state.dispatch(Action::Settings(SettingsAction::ListBackups {
        workspace_id: "ws-a".into(),
    }));
    assert!(requests(&state, READ).is_empty());
    let apply = "cowork/session/defaults/apply";
    let request_id = requests(&state, apply)[0];
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".into(),
        request_id,
        method: apply.into(),
        result: Ok(json!({"event":{"type":"session_config","config":{"backupsEnabled":true}}})),
    });
    let read_ids = requests(&state, READ);
    assert_eq!(read_ids.len(), 1);
    set(&mut state, false);
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".into(),
        request_id: read_ids[0],
        method: READ.into(),
        result: Err(WsRpcError {
            code: -32600,
            message: "Workspace backup APIs are disabled".into(),
            data: None,
        }),
    });
    assert!(
        state
            .toasts
            .iter()
            .all(|t| t.tone != NotificationTone::Error)
    );
    assert!(
        !state
            .toasts
            .iter()
            .any(|toast| toast.key == "backup-error-ws-a")
    );
    state.apply_ws_response(
        "ws-a",
        124,
        "cowork/backups/workspace/restore",
        Err(WsRpcError {
            code: -32600,
            message: "Busy workspace".into(),
            data: None,
        }),
    );
    assert!(
        state
            .toasts
            .iter()
            .all(|t| !t.key.starts_with("settings-error:"))
    );
    let toast = state.toasts.last().unwrap();
    assert_eq!(toast.title, "Could not restore backup for Project A");
    assert_eq!(toast.description.as_deref(), Some("Busy workspace"));
}

#[test]
fn backup_snapshots_and_deltas_stay_isolated_per_workspace() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Project A", "/tmp/a", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Project B", "/tmp/b", 2));
    for ws in &mut state.workspaces {
        ws.default_backups_enabled = true;
    }
    state.active_workspace_id = Some("ws-a".to_string());
    state
        .workspace_socket_by_id
        .insert("ws-a".to_string(), WsConnectionState::Connected);
    state
        .workspace_socket_by_id
        .insert("ws-b".to_string(), WsConnectionState::Connected);

    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Backup,
    ))));
    state.apply_ws_response(
        "ws-a",
        1,
        "cowork/backups/workspace/read",
        Ok(json!({
            "entries": [{
                "targetSessionId": "sess-a",
                "sessionTitle": "Project A refactor",
                "createdAt": 1700000000000i64,
                "sizeBytes": 1024,
                "checkpoints": [{
                    "id": "cp-a1",
                    "label": "A checkpoint",
                    "createdAt": 1700000001000i64
                }]
            }]
        })),
    );
    state.apply_ws_response(
        "ws-a",
        2,
        "cowork/backups/workspace/delta/read",
        Ok(json!({
            "targetSessionId": "sess-a",
            "checkpointId": "cp-a1",
            "added": 1,
            "modified": 2,
            "deleted": 0,
            "files": [{ "change": "modified", "path": "src/a.rs" }]
        })),
    );
    assert_eq!(state.backups_for_workspace("ws-a").len(), 1);
    assert!(state.backup_delta_for_workspace("ws-a").is_some());
    assert!(state.backups_for_workspace("ws-b").is_empty());
    assert!(state.backup_delta_for_workspace("ws-b").is_none());

    // Switching to project B while on Backups clears active mirror, clears selected ID,
    // and requests B's backup list.
    state.settings_ui.backup_selected_id = Some("sess-a::cp-a1".to_string());
    state.settings_ui.backup_delete_confirm_id = state.settings_ui.backup_selected_id.clone();
    state.settings_ui.backup_restore_confirm_id =
        Some(("ws-a".to_string(), "sess-a::cp-a1".to_string()));
    let before_switch = state.services.emitted_ws_commands.len();
    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-b".to_string(),
    )));
    assert!(state.backups.is_empty());
    assert!(state.backup_delta.is_none());
    assert!(state.settings_ui.backup_selected_id.is_none());
    assert!(state.settings_ui.backup_delete_confirm_id.is_none());
    assert!(state.settings_ui.backup_restore_confirm_id.is_none());
    assert!(state.backups_for_workspace("ws-b").is_empty());
    assert!(
        state.services.emitted_ws_commands[before_switch..]
            .iter()
            .any(|c| matches!(
                c,
                WsCommand::SendRequest {
                    workspace_id,
                    method,
                    ..
                } if workspace_id == "ws-b" && method == "cowork/backups/workspace/read"
            ))
    );

    // A late response or delta from project A must NOT pollute project B's visible backups.
    state.apply_ws_response(
        "ws-a",
        3,
        "cowork/backups/workspace/read",
        Ok(json!({
            "entries": [{
                "targetSessionId": "sess-a-late",
                "sessionTitle": "Late A",
                "createdAt": 1700000005000i64,
                "sizeBytes": 512,
                "checkpoints": []
            }]
        })),
    );
    state.apply_ws_response(
        "ws-a",
        4,
        "cowork/backups/workspace/delta/read",
        Ok(json!({
            "targetSessionId": "sess-a-late",
            "checkpointId": "cp-late",
            "added": 0,
            "modified": 1,
            "deleted": 0,
            "files": []
        })),
    );
    assert!(state.backups.is_empty());
    assert!(state.backup_delta.is_none());
    assert!(state.backups_for_workspace("ws-b").is_empty());
    assert_eq!(
        state.backups_for_workspace("ws-a")[0].target_session_id,
        "sess-a-late"
    );

    // Project B's own snapshot populates B without affecting A.
    state.apply_ws_response(
        "ws-b",
        5,
        "cowork/backups/workspace/read",
        Ok(json!({
            "entries": [{
                "targetSessionId": "sess-b",
                "sessionTitle": "Project B work",
                "createdAt": 1700000010000i64,
                "sizeBytes": 2048,
                "checkpoints": []
            }]
        })),
    );
    assert_eq!(state.backups.len(), 1);
    assert_eq!(state.backups[0].target_session_id, "sess-b");
    assert_eq!(
        state.backups_for_workspace("ws-b")[0].target_session_id,
        "sess-b"
    );
    assert_eq!(
        state.backups_for_workspace("ws-a")[0].target_session_id,
        "sess-a-late"
    );
}

#[test]
fn agent_profiles_catalogs_stay_isolated_per_workspace() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Project A", "/tmp/a", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Project B", "/tmp/b", 2));
    state.active_workspace_id = Some("ws-a".to_string());
    state
        .workspace_socket_by_id
        .insert("ws-a".to_string(), WsConnectionState::Connected);
    state
        .workspace_socket_by_id
        .insert("ws-b".to_string(), WsConnectionState::Connected);

    let catalog_payload = |id: &str, name: &str, ws_dir: &str, mcp: &str| {
        json!({
            "event": {
                "type": "agent_profiles_catalog",
                "catalog": {
                    "profiles": [
                        {
                            "scope": "workspace",
                            "builtIn": false,
                            "locked": false,
                            "effective": true,
                            "shadowed": false,
                            "profile": {
                                "version": 1,
                                "id": id,
                                "displayName": name,
                                "description": format!("{name} desc"),
                                "enabled": true,
                                "baseRole": "worker",
                                "prompt": format!("{name} prompt"),
                                "allowedBuiltInTools": ["read"],
                                "allowedMcpServers": [mcp],
                                "skillNames": []
                            }
                        }
                    ],
                    "effectiveProfiles": [],
                    "diagnostics": [],
                    "roots": {
                        "globalDir": "/tmp/.cowork/agent-profiles",
                        "workspaceDir": ws_dir
                    }
                }
            }
        })
    };

    state.apply_ws_response(
        "ws-a",
        1,
        "cowork/agentProfiles/catalog/read",
        Ok(catalog_payload(
            "reviewer",
            "Project A Reviewer",
            "/tmp/a/.cowork/agent-profiles",
            "mcp-a",
        )),
    );
    assert_eq!(
        state
            .agent_profiles_catalog_for_workspace("ws-a")
            .profiles
            .len(),
        1
    );
    assert_eq!(
        state.agent_profiles_catalog_for_workspace("ws-a").profiles[0]
            .profile
            .display_name,
        "Project A Reviewer"
    );
    assert!(
        state
            .agent_profiles_catalog_for_workspace("ws-b")
            .profiles
            .is_empty(),
        "unloaded workspace B must not inherit workspace A's subagent catalog"
    );
    assert!(state.subagents_for_workspace("ws-b").is_empty());

    // Switching the Subagents target picker to workspace B clears the active mirror and
    // loads workspace B's catalog without leaking workspace A's profiles.
    state.settings_ui.subagent_workspace_id = Some("ws-b".to_string());
    state.sync_active_workspace_agent_profiles();
    assert!(state.agent_profiles_catalog.profiles.is_empty());
    assert!(state.subagents.is_empty());

    // A late catalog response from workspace A must NOT overwrite workspace B's view.
    state.apply_ws_response(
        "ws-a",
        2,
        "cowork/agentProfiles/catalog/read",
        Ok(catalog_payload(
            "reviewer",
            "Project A Late",
            "/tmp/a/.cowork/agent-profiles",
            "mcp-a-late",
        )),
    );
    assert!(state.agent_profiles_catalog.profiles.is_empty());
    assert!(
        state
            .agent_profiles_catalog_for_workspace("ws-b")
            .profiles
            .is_empty()
    );
    assert_eq!(
        state.agent_profiles_catalog_for_workspace("ws-a").profiles[0]
            .profile
            .display_name,
        "Project A Late"
    );

    // Workspace B's own response populates B without affecting A.
    state.apply_ws_response(
        "ws-b",
        3,
        "cowork/agentProfiles/catalog/read",
        Ok(catalog_payload(
            "reviewer",
            "Project B Reviewer",
            "/tmp/b/.cowork/agent-profiles",
            "mcp-b",
        )),
    );
    assert_eq!(
        state.agent_profiles_catalog.profiles[0]
            .profile
            .display_name,
        "Project B Reviewer"
    );
    assert_eq!(
        state.agent_profiles_catalog_for_workspace("ws-b").profiles[0]
            .profile
            .display_name,
        "Project B Reviewer"
    );
    assert_eq!(
        state.agent_profiles_catalog_for_workspace("ws-a").profiles[0]
            .profile
            .display_name,
        "Project A Late"
    );

    // UpsertSubagent against workspace A consults A's catalog metadata (not B's active mirror).
    let mut a_profile = state.subagents_for_workspace("ws-a")[0].clone();
    a_profile.system_prompt = "Updated A prompt".to_string();
    state.dispatch(Action::Settings(SettingsAction::UpsertSubagent {
        workspace_id: "ws-a".to_string(),
        profile: a_profile,
    }));
    let upsert_a = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                workspace_id,
                method,
                params,
                ..
            } if workspace_id == "ws-a" && method == "cowork/agentProfiles/upsert" => {
                Some(params.clone())
            }
            _ => None,
        })
        .expect("upsert sent for ws-a");
    assert_eq!(
        upsert_a["profile"]["allowedMcpServers"],
        json!(["mcp-a-late"])
    );
}

#[test]
fn live_tool_items_reconcile_canonical_args_across_start_and_completion() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));

    // 1. Initial `item/started` with canonical `args` empty/partial while streaming.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/started".to_string(),
        params: json!({
            "threadId": "th-1",
            "item": {
                "id": "tool-live-1",
                "type": "toolCall",
                "toolName": "bash",
                "state": "input-streaming",
                "args": {}
            }
        }),
    });
    assert!(matches!(
        &state.thread_runtime_by_id["th-1"].feed[0],
        FeedItem::Tool {
            status: ToolRunStatus::Running,
            streaming: true,
            input,
            ..
        } if *input == json!({})
    ));

    // 2. Intermediate `item/completed` carrying canonical `args` once input finishes streaming.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/completed".to_string(),
        params: json!({
            "threadId": "th-1",
            "item": {
                "id": "tool-live-1",
                "type": "toolCall",
                "toolName": "bash",
                "state": "input-available",
                "args": { "command": "cargo test" }
            }
        }),
    });
    assert!(matches!(
        &state.thread_runtime_by_id["th-1"].feed[0],
        FeedItem::Tool {
            status: ToolRunStatus::Running,
            streaming: true,
            completed_at_ms: None,
            input,
            ..
        } if input["command"] == "cargo test"
    ));

    // 3. Final `item/completed` with `output-available`, preserving/reconciling `args` and `result`.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/completed".to_string(),
        params: json!({
            "threadId": "th-1",
            "item": {
                "id": "tool-live-1",
                "type": "toolCall",
                "toolName": "bash",
                "state": "output-available",
                "args": { "command": "cargo test", "cwd": "/tmp/demo" },
                "result": { "stdout": "ok", "diff": "@@ -1 +1 @@" }
            }
        }),
    });
    assert!(matches!(
        &state.thread_runtime_by_id["th-1"].feed[0],
        FeedItem::Tool {
            status: ToolRunStatus::Completed,
            streaming: false,
            completed_at_ms: Some(_),
            input,
            output: Some(out),
            diff: Some(diff),
            ..
        } if input["command"] == "cargo test"
            && input["cwd"] == "/tmp/demo"
            && out["stdout"] == "ok"
            && diff == "@@ -1 +1 @@"
    ));

    // 4. Fallback creation on `item/completed` without prior `item/started` also reads `args`.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/completed".to_string(),
        params: json!({
            "threadId": "th-1",
            "item": {
                "id": "tool-live-2",
                "type": "toolCall",
                "toolName": "read",
                "state": "output-available",
                "args": { "path": "src/main.rs" },
                "result": { "content": "fn main() {}" }
            }
        }),
    });
    assert!(matches!(
        &state.thread_runtime_by_id["th-1"].feed[1],
        FeedItem::Tool {
            id,
            tool_name,
            status: ToolRunStatus::Completed,
            input,
            ..
        } if id == "tool-live-2" && tool_name == "read" && input["path"] == "src/main.rs"
    ));
}

#[test]
fn accepted_steer_is_retained_until_consumed_or_rejected_and_retryable() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Steer thread".to_string(),
        ..ThreadRecord::default()
    });
    state
        .thread_runtime_by_id
        .entry("th-1".to_string())
        .or_default()
        .streaming = true;

    let att = TurnAttachmentInputPart::UploadedFile {
        filename: "brief.md".to_string(),
        path: "/tmp/repo/uploads/brief.md".to_string(),
        mime_type: "text/markdown".to_string(),
    };
    let reference = TurnReference {
        kind: "plugin".to_string(),
        name: "plug-a".to_string(),
    };

    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".to_string()),
        text: "Include summary table".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: vec![att.clone()],
        references: vec![reference.clone()],
    }));

    let (steer_rpc_id, client_msg_id) = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "turn/steer" => Some((
                *request_id,
                params["clientMessageId"].as_str().unwrap().to_string(),
            )),
            _ => None,
        })
        .expect("turn/steer rpc");

    // 1. RPC acceptance + `cowork/session/steerAccepted` MUST retain submission until consumed.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: steer_rpc_id,
        method: "turn/steer".to_string(),
        result: Ok(json!({ "accepted": true, "steerRequestId": "steer-req-9" })),
    });
    state.apply_ws_notification(
        "ws-1",
        "cowork/session/steerAccepted",
        json!({
            "threadId": "th-1",
            "steerRequestId": "steer-req-9",
            "clientMessageId": client_msg_id,
        }),
    );
    {
        let rt = &state.thread_runtime_by_id["th-1"];
        assert!(!rt.sending_composer_message());
        assert!(rt.pending_steer.is_some());
        assert_eq!(
            rt.composer_submission.as_ref().map(|s| &s.status),
            Some(&ComposerSubmissionStatus::AcceptedSteer {
                steer_request_id: Some("steer-req-9".to_string()),
            })
        );
    }

    // 2. Harness rejects unconsumed steer before `turn/completed`: transitions to retryable Failed.
    state.apply_ws_notification(
        "ws-1",
        "item/completed",
        json!({
            "threadId": "th-1",
            "item": {
                "id": "err-steer-9",
                "type": "error",
                "message": "Steer was not applied because the turn ended before another step ran.",
                "code": "validation_failed",
                "steerRequestId": "steer-req-9",
                "clientMessageId": client_msg_id,
            }
        }),
    );
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({ "threadId": "th-1", "turnId": "turn-1", "status": "completed" }),
    );
    {
        let rt = &state.thread_runtime_by_id["th-1"];
        assert!(rt.pending_steer.is_none());
        let sub = rt
            .composer_submission
            .as_ref()
            .expect("unconsumed steer must remain retryable");
        assert_eq!(sub.message.text, "Include summary table");
        assert_eq!(sub.message.attachments, vec![att]);
        assert_eq!(sub.message.references, vec![reference]);
        assert_eq!(
            sub.status,
            ComposerSubmissionStatus::Failed(
                "Steer was not applied because the turn ended before another step ran.".to_string()
            )
        );
    }

    // 3. When a subsequent steer IS consumed (`userMessage` echo), submission clears cleanly.
    state
        .thread_runtime_by_id
        .get_mut("th-1")
        .unwrap()
        .streaming = true;
    state.services.emitted_ws_commands.clear();
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".to_string()),
        text: "Steer consumed".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    let (steer_rpc_2, cid_2) = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "turn/steer" => Some((
                *request_id,
                params["clientMessageId"].as_str().unwrap().to_string(),
            )),
            _ => None,
        })
        .expect("second turn/steer rpc");
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: steer_rpc_2,
        method: "turn/steer".to_string(),
        result: Ok(json!({ "accepted": true, "steerRequestId": "steer-req-10" })),
    });
    state.apply_ws_notification(
        "ws-1",
        "item/started",
        json!({
            "threadId": "th-1",
            "item": {
                "id": "um-steer-10",
                "type": "userMessage",
                "text": "Steer consumed",
                "clientMessageId": cid_2,
            }
        }),
    );
    let rt = &state.thread_runtime_by_id["th-1"];
    assert!(rt.pending_steer.is_none());
    assert!(rt.composer_submission.is_none());
}

fn streaming_steer_state() -> AppState {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Steer thread".to_string(),
        ..ThreadRecord::default()
    });
    let rt = state
        .thread_runtime_by_id
        .entry("th-1".to_string())
        .or_default();
    rt.streaming = true;
    rt.active_turn_id = Some("turn-1".to_string());
    state
}

/// Sends a steer from the composer and returns its `(rpc id, client message id)`.
fn send_steer(
    state: &mut AppState,
    text: &str,
    attachments: Vec<TurnAttachmentInputPart>,
) -> (u64, String) {
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".to_string()),
        text: text.to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments,
        references: vec![TurnReference {
            kind: "plugin".to_string(),
            name: "plug-a".to_string(),
        }],
    }));
    state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "turn/steer" && params["input"].to_string().contains(text) => Some((
                *request_id,
                params["clientMessageId"].as_str().unwrap().to_string(),
            )),
            _ => None,
        })
        .expect("turn/steer rpc")
}

fn ack_steer(state: &mut AppState, rpc_id: u64, steer_request_id: &str) {
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: rpc_id,
        method: "turn/steer".to_string(),
        result: Ok(json!({ "accepted": true, "steerRequestId": steer_request_id })),
    });
}

#[test]
fn steer_keeps_files_and_references_even_when_delivery_beats_the_ack() {
    for completion_only in [false, true] {
        let mut state = streaming_steer_state();
        let file = uploaded("brief.md");
        let (rpc, cid) = send_steer(&mut state, "Use the brief", vec![file.clone()]);
        let item = json!({
            "threadId": "th-1",
            "item": {
                "id": "um-brief", "type": "userMessage", "text": "Use the brief",
                "clientMessageId": cid, "steerRequestId": "req-brief"
            }
        });
        if !completion_only {
            ack_steer(&mut state, rpc, "req-brief");
            state.apply_ws_notification("ws-1", "item/started", item.clone());
        }
        state.apply_ws_notification("ws-1", "item/completed", item);
        if completion_only {
            ack_steer(&mut state, rpc, "req-brief");
        }
        let rt = &state.thread_runtime_by_id["th-1"];
        assert!(rt.pending_steer.is_none() && rt.composer_submission.is_none());
        assert_eq!(rt.feed.len(), 1);
        let FeedItem::Message {
            attachments,
            references,
            ..
        } = &rt.feed[0]
        else {
            panic!("expected a delivered steer");
        };
        assert_eq!(attachments, &[file]);
        assert_eq!(
            references,
            &[TurnReference {
                kind: "plugin".into(),
                name: "plug-a".into()
            }]
        );
    }
}

/// The harness rejects an unconsumed steer with its originating ids (both lifecycle
/// notifications carry the same error item).
fn reject_steer(state: &mut AppState, steer_request_id: &str, client_message_id: &str) {
    for method in ["item/started", "item/completed"] {
        state.apply_ws_notification(
            "ws-1",
            method,
            json!({
                "threadId": "th-1",
                "item": {
                    "id": format!("err-{steer_request_id}"),
                    "type": "error",
                    "message": "Steer was not applied because the turn was interrupted.",
                    "code": "validation_failed",
                    "steerRequestId": steer_request_id,
                    "clientMessageId": client_message_id,
                }
            }),
        );
    }
}

fn consume_steer(state: &mut AppState, text: &str, client_message_id: &str) {
    state.apply_ws_notification(
        "ws-1",
        "item/started",
        json!({
            "threadId": "th-1",
            "item": {
                "id": format!("um-{client_message_id}"),
                "type": "userMessage",
                "text": text,
                "clientMessageId": client_message_id,
            }
        }),
    );
}

#[test]
fn every_accepted_steer_rejected_by_an_interrupt_comes_back_in_send_order() {
    let mut state = streaming_steer_state();
    let (rpc_a, cid_a) = send_steer(&mut state, "First steer", vec![uploaded("a.md")]);
    ack_steer(&mut state, rpc_a, "steer-a");
    // The first acknowledgement re-enables sending, so a second steer goes out.
    assert!(!state.thread_runtime_by_id["th-1"].sending_composer_message());
    let (rpc_b, cid_b) = send_steer(&mut state, "Second steer", vec![uploaded("b.md")]);
    ack_steer(&mut state, rpc_b, "steer-b");

    // Interrupt: the harness rejects both unconsumed steers, then completes the turn.
    reject_steer(&mut state, "steer-a", &cid_a);
    reject_steer(&mut state, "steer-b", &cid_b);
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({ "threadId": "th-1", "turnId": "turn-1", "status": "interrupted" }),
    );

    let rt = &state.thread_runtime_by_id["th-1"];
    assert!(rt.pending_steer.is_none());
    let sub = rt
        .composer_submission
        .as_ref()
        .expect("rejected steers stay retryable");
    assert_eq!(
        sub.status,
        ComposerSubmissionStatus::Failed(
            "Steer was not applied because the turn was interrupted.".to_string()
        )
    );
    assert_eq!(sub.message.text, "First steer\n\nSecond steer");
    assert_eq!(
        sub.message.attachments,
        vec![uploaded("a.md"), uploaded("b.md")]
    );
    assert_eq!(
        sub.message.references,
        vec![TurnReference {
            kind: "plugin".to_string(),
            name: "plug-a".to_string(),
        }]
    );

    // Retrying sends both messages, and their attachments, exactly once.
    state.services.emitted_ws_commands.clear();
    state.dispatch(Action::Chat(ChatAction::RetryComposerSubmission(
        "th-1".to_string(),
    )));
    let starts: Vec<&Value> = state
        .services
        .emitted_ws_commands
        .iter()
        .filter_map(|c| match c {
            WsCommand::SendRequest { method, params, .. } if method == "turn/start" => Some(params),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 1);
    let input = starts[0]["input"].to_string();
    assert_eq!(input.matches("First steer").count(), 1);
    assert_eq!(input.matches("Second steer").count(), 1);
    assert!(input.contains("a.md") && input.contains("b.md"));
    let rt = &state.thread_runtime_by_id["th-1"];
    assert!(rt.sending_composer_message());
    let optimistic: Vec<&FeedItem> = rt
        .feed
        .iter()
        .filter(|f| {
            matches!(
                f,
                FeedItem::Message {
                    role: FeedMessageRole::User,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(
        optimistic.len(),
        1,
        "one retried user message, no duplicates"
    );
}

#[test]
fn a_consumed_steer_is_not_restored_when_a_later_steer_is_rejected() {
    let mut state = streaming_steer_state();
    let (rpc_a, cid_a) = send_steer(&mut state, "First steer", vec![uploaded("a.md")]);
    ack_steer(&mut state, rpc_a, "steer-a");
    let (rpc_b, cid_b) = send_steer(&mut state, "Second steer", vec![uploaded("b.md")]);
    ack_steer(&mut state, rpc_b, "steer-b");

    consume_steer(&mut state, "First steer", &cid_a);
    {
        let rt = &state.thread_runtime_by_id["th-1"];
        assert_eq!(
            rt.composer_submission.as_ref().map(|s| &s.status),
            Some(&ComposerSubmissionStatus::AcceptedSteer {
                steer_request_id: Some("steer-b".to_string()),
            })
        );
        assert_eq!(
            rt.pending_steer
                .as_ref()
                .map(|s| s.client_message_id.as_str()),
            Some(cid_b.as_str())
        );
    }
    reject_steer(&mut state, "steer-b", &cid_b);
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({ "threadId": "th-1", "turnId": "turn-1", "status": "interrupted" }),
    );

    let rt = &state.thread_runtime_by_id["th-1"];
    let sub = rt.composer_submission.as_ref().expect("second steer kept");
    assert!(matches!(sub.status, ComposerSubmissionStatus::Failed(_)));
    assert_eq!(sub.message.text, "Second steer");
    assert_eq!(
        sub.message.client_message_id.as_deref(),
        Some(cid_b.as_str())
    );
    assert_eq!(sub.message.attachments, vec![uploaded("b.md")]);
}

#[test]
fn a_steer_rejected_while_a_newer_one_is_still_sending_is_kept() {
    let mut state = streaming_steer_state();
    let (rpc_a, cid_a) = send_steer(&mut state, "First steer", vec![uploaded("a.md")]);
    ack_steer(&mut state, rpc_a, "steer-a");
    let (rpc_b, cid_b) = send_steer(&mut state, "Second steer", vec![uploaded("b.md")]);

    // The first steer is rejected before the second one's acknowledgement arrives.
    reject_steer(&mut state, "steer-a", &cid_a);
    {
        let rt = &state.thread_runtime_by_id["th-1"];
        assert!(
            rt.sending_composer_message(),
            "the newer steer is still sending"
        );
        assert_eq!(
            rt.pending_steer
                .as_ref()
                .map(|s| s.client_message_id.as_str()),
            Some(cid_b.as_str())
        );
    }

    ack_steer(&mut state, rpc_b, "steer-b");
    consume_steer(&mut state, "Second steer", &cid_b);
    let rt = &state.thread_runtime_by_id["th-1"];
    assert!(rt.pending_steer.is_none());
    let sub = rt
        .composer_submission
        .as_ref()
        .expect("the rejected first steer surfaces once the newer one settles");
    assert!(matches!(sub.status, ComposerSubmissionStatus::Failed(_)));
    assert_eq!(sub.message.text, "First steer");
    assert_eq!(
        sub.message.client_message_id.as_deref(),
        Some(cid_a.as_str())
    );
    assert_eq!(sub.message.attachments, vec![uploaded("a.md")]);
}

#[test]
fn a_snapshot_showing_a_displaced_steer_consumed_stops_tracking_only_that_steer() {
    let mut state = streaming_steer_state();
    let (rpc_a, cid_a) = send_steer(&mut state, "First steer", vec![uploaded("a.md")]);
    ack_steer(&mut state, rpc_a, "steer-a");
    let (rpc_b, cid_b) = send_steer(&mut state, "Second steer", vec![uploaded("b.md")]);
    ack_steer(&mut state, rpc_b, "steer-b");

    // The live `userMessage` for the first steer was lost; a snapshot carries it.
    state
        .pending_hydrate_threads_by_rpc_id
        .insert(900, "th-1".to_string());
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 900,
        method: "thread/hydrate".to_string(),
        result: Ok(json!({
            "thread": { "id": "th-1" },
            "coworkSnapshot": {
                "sessionId": "th-1",
                "lastEventSeq": 12,
                "feed": [{
                    "id": "u-srv-a",
                    "kind": "message",
                    "role": "user",
                    "ts": "2026-11-15T12:00:05Z",
                    "text": "First steer",
                    "clientMessageId": cid_a,
                }]
            }
        })),
    });
    reject_steer(&mut state, "steer-b", &cid_b);
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({ "threadId": "th-1", "turnId": "turn-1", "status": "interrupted" }),
    );

    let rt = &state.thread_runtime_by_id["th-1"];
    assert!(rt.displaced_submissions.is_empty());
    let sub = rt.composer_submission.as_ref().expect("second steer kept");
    assert!(matches!(sub.status, ComposerSubmissionStatus::Failed(_)));
    assert_eq!(sub.message.text, "Second steer");
    assert_eq!(sub.message.attachments, vec![uploaded("b.md")]);
}

#[test]
fn a_steer_failed_at_turn_end_survives_the_queued_follow_up_flush() {
    let mut state = streaming_steer_state();
    let (rpc_a, _cid_a) = send_steer(&mut state, "Steer text", vec![uploaded("a.md")]);
    ack_steer(&mut state, rpc_a, "steer-a");
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".to_string()),
        text: "Queued follow-up".to_string(),
        busy_policy: ThreadBusyPolicy::Queue,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    state.services.emitted_ws_commands.clear();
    // The turn ends without consuming the steer; the queued follow-up is sent next.
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({ "threadId": "th-1", "turnId": "turn-1", "status": "completed" }),
    );
    let start_rpc = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "turn/start" => Some(*request_id),
            _ => None,
        })
        .expect("queued follow-up sent");
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: start_rpc,
        method: "turn/start".to_string(),
        result: Ok(json!({})),
    });

    let rt = &state.thread_runtime_by_id["th-1"];
    let sub = rt
        .composer_submission
        .as_ref()
        .expect("the unapplied steer stays retryable");
    assert!(matches!(sub.status, ComposerSubmissionStatus::Failed(_)));
    assert_eq!(sub.message.text, "Steer text");
    assert_eq!(sub.message.attachments, vec![uploaded("a.md")]);
}

/// A steer the turn ended without applying, then the queued follow-up whose `turn/start`
/// is lost to a disconnect, so both failures are joined into one retry. Reconnect recovers
/// through a full snapshot that does (`accepted`) or does not contain the follow-up's user
/// item. Returns the state after the user presses Retry (with only the commands Retry
/// emitted), the steer's client id, and the follow-up's client id.
fn follow_up_lost_to_disconnect_after_failed_steer(accepted: bool) -> (AppState, String, String) {
    let mut state = streaming_steer_state();
    let (rpc_a, cid_steer) = send_steer(&mut state, "Steer text", vec![uploaded("a.md")]);
    ack_steer(&mut state, rpc_a, "steer-a");
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".to_string()),
        text: "Queued follow-up".to_string(),
        busy_policy: ThreadBusyPolicy::Queue,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    state.services.emitted_ws_commands.clear();
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({ "threadId": "th-1", "turnId": "turn-1", "status": "completed" }),
    );
    let (start_rpc, cid_follow_up) = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "turn/start" => Some((
                *request_id,
                params["clientMessageId"].as_str().unwrap().to_string(),
            )),
            _ => None,
        })
        .expect("queued follow-up sent");
    // The server accepts the follow-up, but the socket drops before its ack arrives.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: start_rpc,
        method: "turn/start".to_string(),
        result: Err(WsRpcError {
            code: WsRpcError::DISCONNECTED,
            message: "WebSocket disconnected".to_string(),
            data: None,
        }),
    });
    let joined = state.thread_runtime_by_id["th-1"]
        .composer_submission
        .as_ref()
        .expect("both failures are offered for retry");
    assert_eq!(joined.message.text, "Steer text\n\nQueued follow-up");

    let mut feed = vec![json!({
        "id": "u-srv-1",
        "kind": "message",
        "role": "user",
        "ts": "2026-11-15T12:00:00Z",
        "text": "Write the release notes"
    })];
    if accepted {
        feed.push(json!({
            "id": "u-srv-2",
            "kind": "message",
            "role": "user",
            "ts": "2026-11-15T12:00:10Z",
            "text": "Queued follow-up",
            "clientMessageId": cid_follow_up
        }));
    }
    state
        .pending_hydrate_threads_by_rpc_id
        .insert(902, "th-1".to_string());
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 902,
        method: "thread/hydrate".to_string(),
        result: Ok(json!({
            "thread": { "id": "th-1" },
            "coworkSnapshot": { "sessionId": "th-1", "lastEventSeq": 20, "feed": feed }
        })),
    });

    state.services.emitted_ws_commands.clear();
    state.dispatch(Action::Chat(ChatAction::RetryComposerSubmission(
        "th-1".to_string(),
    )));
    (state, cid_steer, cid_follow_up)
}

fn retried_turn_starts(state: &AppState) -> Vec<Value> {
    state
        .services
        .emitted_ws_commands
        .iter()
        .filter_map(|c| match c {
            WsCommand::SendRequest { method, params, .. } if method == "turn/start" => {
                Some(params.clone())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn snapshot_recovery_of_an_accepted_follow_up_drops_it_from_the_joined_retry() {
    let (state, cid_steer, cid_follow_up) = follow_up_lost_to_disconnect_after_failed_steer(true);
    let starts = retried_turn_starts(&state);
    assert_eq!(starts.len(), 1, "{starts:?}");
    let params = &starts[0];
    assert!(
        !params["input"].to_string().contains("Queued follow-up"),
        "Retry must not run the follow-up the server already accepted: {params}"
    );
    assert!(params["input"].to_string().contains("Steer text"));
    // The steer is retried as itself, under its own client message id.
    assert_eq!(params["clientMessageId"], cid_steer.as_str());
    assert_ne!(params["clientMessageId"], cid_follow_up.as_str());
    let rt = &state.thread_runtime_by_id["th-1"];
    let sub = rt.composer_submission.as_ref().expect("retry is sending");
    assert_eq!(sub.message.attachments, vec![uploaded("a.md")]);
}

#[test]
fn snapshot_recovery_without_the_follow_up_keeps_the_joined_retry() {
    let (state, cid_steer, cid_follow_up) = follow_up_lost_to_disconnect_after_failed_steer(false);
    let starts = retried_turn_starts(&state);
    assert_eq!(starts.len(), 1, "{starts:?}");
    let input = starts[0]["input"].to_string();
    assert!(input.contains("Steer text"), "{input}");
    assert!(input.contains("Queued follow-up"), "{input}");
    let cid = starts[0]["clientMessageId"].as_str().unwrap();
    assert_ne!(cid, cid_steer);
    assert_ne!(cid, cid_follow_up);
}
