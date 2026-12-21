use super::super::*;

#[test]
fn ws_server_response_result_is_scoped_to_workspace_threads() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "A", "/tmp/a", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "B", "/tmp/b", 2));
    state.active_workspace_id = Some("ws-b".into());
    state.threads.push(ThreadRecord {
        id: "th-a".into(),
        workspace_id: "ws-a".into(),
        ..Default::default()
    });
    state.threads.push(ThreadRecord {
        id: "th-b".into(),
        workspace_id: "ws-b".into(),
        ..Default::default()
    });
    let make_ask = |n: i64, item_id: &str| ChatInteraction::UserInput {
        request_id: JsonRpcLiteId::Number(n),
        item_id: item_id.into(),
        questions: json!([]),
    };
    state.thread_runtime_by_id.insert(
        "th-a".into(),
        ThreadRuntime {
            pending_interactions: vec![make_ask(2, "item-a-2")],
            ..Default::default()
        },
    );
    state.thread_runtime_by_id.insert(
        "th-b".into(),
        ThreadRuntime {
            pending_interactions: vec![make_ask(1, "item-b-1"), make_ask(2, "item-b-2")],
            ..Default::default()
        },
    );
    state.chat_ui.ask_active_question_idx.insert("1".into(), 0);
    state
        .chat_ui
        .ask_text_edits
        .insert("1:q1".into(), TextEdit::new("keep"));

    // Workspace A completing request_id=1 (no matching thread in A) must not touch B or its ask UI.
    state.apply_store_event(StoreEvent::WsServerResponseResult {
        workspace_id: "ws-a".into(),
        request_id: JsonRpcLiteId::Number(1),
        ok: true,
        error: None,
    });
    assert_eq!(
        state.thread_runtime_by_id["th-b"]
            .pending_interactions
            .len(),
        2
    );
    assert!(state.chat_ui.ask_active_question_idx.contains_key("1"));
    assert!(state.chat_ui.ask_text_edits.contains_key("1:q1"));

    // Workspace A completing request_id=2 clears only A's thread.
    state.apply_store_event(StoreEvent::WsServerResponseResult {
        workspace_id: "ws-a".into(),
        request_id: JsonRpcLiteId::Number(2),
        ok: true,
        error: None,
    });
    assert!(
        state.thread_runtime_by_id["th-a"]
            .pending_interactions
            .is_empty()
    );
    assert_eq!(
        state.thread_runtime_by_id["th-b"]
            .pending_interactions
            .len(),
        2
    );

    // Workspace B completing request_id=1 removes it from B and clears the ask UI buffer.
    state.apply_store_event(StoreEvent::WsServerResponseResult {
        workspace_id: "ws-b".into(),
        request_id: JsonRpcLiteId::Number(1),
        ok: true,
        error: None,
    });
    assert_eq!(
        state.thread_runtime_by_id["th-b"]
            .pending_interactions
            .len(),
        1
    );
    assert!(!state.chat_ui.ask_active_question_idx.contains_key("1"));
    assert!(!state.chat_ui.ask_text_edits.contains_key("1:q1"));
}

#[test]
fn removed_workspace_events_and_responses_are_ignored() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "One", "/tmp/one", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-2", "Two", "/tmp/two", 2));
    state.active_workspace_id = Some("ws-1".into());
    let p1 = FilePreviewState {
        workspace_id: "ws-1".into(),
        path: "/shared/a.txt".into(),
        title: "a.txt".into(),
        ..Default::default()
    };
    let p2 = FilePreviewState {
        workspace_id: "ws-2".into(),
        path: "/shared/a.txt".into(),
        title: "a.txt".into(),
        ..Default::default()
    };
    state
        .shell_ui
        .open_file_previews
        .insert(("ws-1".into(), "/shared/a.txt".into()), p1.clone());
    state
        .shell_ui
        .open_file_previews
        .insert(("ws-2".into(), "/shared/a.txt".into()), p2);
    state.active_file_preview = Some(p1);

    state.dispatch(Action::Native(NativeAction::RemoveWorkspace("ws-1".into())));
    assert!(
        !state
            .shell_ui
            .open_file_previews
            .contains_key(&("ws-1".into(), "/shared/a.txt".into()))
    );
    assert!(
        state
            .shell_ui
            .open_file_previews
            .contains_key(&("ws-2".into(), "/shared/a.txt".into()))
    );
    assert!(state.active_file_preview.is_none());

    state.pending_rpc_meta.insert(
        88,
        PendingRpcMeta {
            workspace_id: "ws-1".into(),
            method: "cowork/settings/save".into(),
        },
    );
    assert!(
        !state.apply_store_event_tracked(StoreEvent::ServerStarting {
            workspace_id: "ws-1".into(),
            stage: "boot".into(),
            message: "starting".into(),
        })
    );
    assert!(!state.apply_store_event_tracked(StoreEvent::ServerExited {
        workspace_id: "ws-1".into(),
        code: Some(1),
        message: Some("boom".into()),
    }));
    assert!(
        !state.apply_store_event_tracked(StoreEvent::WsStateChanged {
            workspace_id: "ws-1".into(),
            epoch: 1,
            state: WsConnectionState::Connected,
        })
    );
    assert!(
        !state.apply_store_event_tracked(StoreEvent::WsNotification {
            workspace_id: "ws-1".into(),
            method: "item/agentMessage/delta".into(),
            params: json!({ "threadId": "th-ghost", "seq": 1, "delta": "x" }),
        })
    );
    assert!(!state.apply_store_event_tracked(StoreEvent::WsDeltaBatch {
        workspace_id: "ws-1".into(),
        method: "item/agentMessage/delta".into(),
        params: json!({ "threadId": "th-ghost", "itemId": "m-1" }),
        chunks: vec![CoalescedDeltaChunk {
            seq: Some(2),
            delta: "y".into(),
        }],
    }));
    assert!(
        !state.apply_store_event_tracked(StoreEvent::WsServerRequest {
            workspace_id: "ws-1".into(),
            id: JsonRpcLiteId::Number(9),
            method: "item/commandExecution/requestApproval".into(),
            params: json!({ "threadId": "th-ghost", "itemId": "c-1", "command": "ls" }),
        })
    );
    assert!(
        !state.apply_store_event_tracked(StoreEvent::WsInvalidMessage {
            workspace_id: "ws-1".into(),
            message: "bad json".into(),
        })
    );
    assert!(!state.apply_store_event_tracked(StoreEvent::WsResponse {
        workspace_id: "ws-1".into(),
        request_id: 88,
        method: "cowork/settings/save".into(),
        result: Err(WsRpcError {
            code: WsRpcError::DISCONNECTED,
            message: "disconnected".into(),
            data: None,
        }),
    }));
    state.apply_ws_response(
        "ws-1",
        89,
        "cowork/settings/save",
        Err(WsRpcError {
            code: WsRpcError::DISCONNECTED,
            message: "disconnected".into(),
            data: None,
        }),
    );
    assert!(!state.workspace_runtime_by_id.contains_key("ws-1"));
    assert!(!state.workspace_socket_by_id.contains_key("ws-1"));
    assert!(!state.thread_runtime_by_id.contains_key("th-ghost"));
    assert!(!state.pending_rpc_meta.contains_key(&88));
    assert!(
        state
            .toasts
            .iter()
            .all(|t| t.tone != NotificationTone::Error)
    );
}

#[test]
fn lmstudio_start_modal_correlates_pending_rpc_and_clears_on_lifecycle() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "One", "/tmp/one", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-2", "Two", "/tmp/two", 2));
    let open_modal = |s: &mut AppState| {
        s.dispatch(Action::Shell(ShellAction::OpenLmStudioStartModal(
            LmStudioStartModalState {
                workspace_id: "ws-1".into(),
                thread_id: Some("th-1".into()),
                ..Default::default()
            },
        )));
    };

    open_modal(&mut state);
    state.dispatch(Action::Chat(ChatAction::StartLmStudioAndRetry {
        workspace_id: "ws-1".into(),
        thread_id: "th-1".into(),
    }));
    let (req_id, ws_id) = state
        .pending_lmstudio_start_rpc
        .clone()
        .expect("pending lmstudio start rpc recorded");
    assert_eq!(ws_id, "ws-1");

    // Wrong workspace or wrong request id must not resolve or mutate the modal.
    state.apply_ws_response(
        "ws-2",
        req_id,
        "cowork/provider/lmstudio/local/start",
        Ok(json!({ "status": { "ok": true, "running": true } })),
    );
    state.apply_ws_response(
        "ws-1",
        req_id + 1,
        "cowork/provider/lmstudio/local/start",
        Err(WsRpcError {
            code: -32000,
            message: "stale failure".into(),
            data: None,
        }),
    );
    let modal = state.lmstudio_start_modal.as_ref().expect("modal kept");
    assert!(modal.starting);
    assert!(modal.error.is_none());

    // Matching error clears pending RPC and records error on modal.
    state.apply_ws_response(
        "ws-1",
        req_id,
        "cowork/provider/lmstudio/local/start",
        Err(WsRpcError {
            code: -32000,
            message: "launch failed".into(),
            data: None,
        }),
    );
    assert!(state.pending_lmstudio_start_rpc.is_none());
    let modal = state.lmstudio_start_modal.as_ref().expect("modal kept");
    assert!(!modal.starting);
    assert_eq!(modal.error.as_deref(), Some("launch failed"));

    // Matching success closes modal and clears pending RPC.
    state.dispatch(Action::Chat(ChatAction::StartLmStudioAndRetry {
        workspace_id: "ws-1".into(),
        thread_id: "th-1".into(),
    }));
    let (ok_req_id, _) = state.pending_lmstudio_start_rpc.clone().unwrap();
    state.apply_ws_response(
        "ws-1",
        ok_req_id,
        "cowork/provider/lmstudio/local/start",
        Ok(json!({ "status": { "ok": true, "running": true } })),
    );
    assert!(state.pending_lmstudio_start_rpc.is_none());
    assert!(state.lmstudio_start_modal.is_none());

    // Disconnect clears pending RPC and resets modal starting state.
    open_modal(&mut state);
    state.dispatch(Action::Chat(ChatAction::StartLmStudioAndRetry {
        workspace_id: "ws-1".into(),
        thread_id: "th-1".into(),
    }));
    state.apply_store_event(StoreEvent::WsStateChanged {
        workspace_id: "ws-1".into(),
        epoch: 1,
        state: WsConnectionState::Disconnected,
    });
    assert!(state.pending_lmstudio_start_rpc.is_none());
    let modal = state.lmstudio_start_modal.as_ref().unwrap();
    assert!(!modal.starting);
    assert!(modal.error.is_some());

    // Dismiss and RemoveWorkspace both clear pending RPC and modal.
    state.dispatch(Action::Chat(ChatAction::StartLmStudioAndRetry {
        workspace_id: "ws-1".into(),
        thread_id: "th-1".into(),
    }));
    state.dispatch(Action::Shell(ShellAction::DismissLmStudioStartModal));
    assert!(state.pending_lmstudio_start_rpc.is_none());
    assert!(state.lmstudio_start_modal.is_none());

    open_modal(&mut state);
    state.dispatch(Action::Chat(ChatAction::StartLmStudioAndRetry {
        workspace_id: "ws-1".into(),
        thread_id: "th-1".into(),
    }));
    state.dispatch(Action::Native(NativeAction::RemoveWorkspace("ws-1".into())));
    assert!(state.pending_lmstudio_start_rpc.is_none());
    assert!(state.lmstudio_start_modal.is_none());
}

#[test]
fn image_bytes_cache_enforces_entry_and_byte_caps_and_updates_replacements() {
    let mut state = AppState::default();
    let load = |s: &mut AppState, key: &str, bytes: Vec<u8>| {
        s.apply_store_event(StoreEvent::ImageBytesLoaded {
            request_id: key.to_string(),
            mime_type: Some("image/png".to_string()),
            result: Ok(bytes),
        });
    };

    load(&mut state, "too-big", vec![0u8; MAX_CACHED_IMAGE_BYTES + 1]);
    assert!(state.image_bytes_by_request.is_empty());
    assert_eq!(state.image_bytes_total, 0);

    load(&mut state, "dup", vec![1u8; 10]);
    load(&mut state, "dup", vec![2u8; 4]);
    assert_eq!(state.image_bytes_by_request.len(), 1);
    assert_eq!(state.image_bytes_order.len(), 1);
    assert_eq!(state.image_bytes_total, 4);

    for i in 0..(MAX_CACHED_IMAGE_ENTRIES + 5) {
        load(&mut state, &format!("img-{i}"), vec![1u8; 1]);
    }
    assert_eq!(state.image_bytes_by_request.len(), MAX_CACHED_IMAGE_ENTRIES);
    assert_eq!(state.image_bytes_order.len(), MAX_CACHED_IMAGE_ENTRIES);
    assert_eq!(state.image_bytes_total, MAX_CACHED_IMAGE_ENTRIES);
    assert!(!state.image_bytes_by_request.contains_key("dup"));
    assert!(!state.image_bytes_by_request.contains_key("img-0"));
    assert!(
        state
            .image_bytes_by_request
            .contains_key(&format!("img-{}", MAX_CACHED_IMAGE_ENTRIES + 4))
    );

    let six_mib = 6 * 1024 * 1024;
    load(&mut state, "big-0", vec![0u8; six_mib]);
    load(&mut state, "big-1", vec![0u8; six_mib]);
    load(&mut state, "big-2", vec![0u8; six_mib]);
    assert!(state.image_bytes_total <= MAX_CACHED_IMAGE_BYTES);
    assert_eq!(state.image_bytes_total, 2 * six_mib);
    assert!(!state.image_bytes_by_request.contains_key("big-0"));
    assert!(state.image_bytes_by_request.contains_key("big-1"));
    assert!(state.image_bytes_by_request.contains_key("big-2"));
}

#[test]
fn strict_workspace_for_thread_isolates_unindexed_threads_and_guards_ws_initialized() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Alpha", "/tmp/alpha", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Beta", "/tmp/beta", 2));
    state.active_workspace_id = Some("ws-a".into());

    // Unindexed runtime with no recorded workspace must not match active workspace `ws-a`.
    state.thread_runtime_by_id.insert(
        "th-unknown".into(),
        ThreadRuntime {
            pending_interactions: vec![ChatInteraction::UserInput {
                request_id: JsonRpcLiteId::Number(7),
                item_id: "item-7".into(),
                questions: json!([]),
            }],
            ..Default::default()
        },
    );
    assert_eq!(state.workspace_for_thread_strict("th-unknown"), None);
    assert_eq!(
        state.workspace_for_thread("th-unknown").as_deref(),
        Some("ws-a")
    );
    state.apply_store_event(StoreEvent::WsServerResponseResult {
        workspace_id: "ws-a".into(),
        request_id: JsonRpcLiteId::Number(7),
        ok: true,
        error: None,
    });
    assert_eq!(
        state.thread_runtime_by_id["th-unknown"]
            .pending_interactions
            .len(),
        1
    );

    // Live server request, delta batch, and notification record workspace ownership.
    state.apply_store_event(StoreEvent::WsServerRequest {
        workspace_id: "ws-b".into(),
        id: JsonRpcLiteId::Number(8),
        method: "item/commandExecution/requestApproval".into(),
        params: json!({ "threadId": "th-b-srv", "itemId": "c-8", "command": "ls" }),
    });
    assert_eq!(state.workspace_for_thread_strict("th-b-srv"), Some("ws-b"));
    state.apply_store_event(StoreEvent::WsServerResponseResult {
        workspace_id: "ws-a".into(),
        request_id: JsonRpcLiteId::Number(8),
        ok: true,
        error: None,
    });
    assert_eq!(
        state.thread_runtime_by_id["th-b-srv"]
            .pending_interactions
            .len(),
        1
    );
    state.apply_store_event(StoreEvent::WsServerResponseResult {
        workspace_id: "ws-b".into(),
        request_id: JsonRpcLiteId::Number(8),
        ok: true,
        error: None,
    });
    assert!(
        state.thread_runtime_by_id["th-b-srv"]
            .pending_interactions
            .is_empty()
    );

    state.apply_store_event(StoreEvent::WsDeltaBatch {
        workspace_id: "ws-b".into(),
        method: "item/agentMessage/delta".into(),
        params: json!({ "threadId": "th-b-delta", "itemId": "m-1" }),
        chunks: vec![CoalescedDeltaChunk {
            seq: Some(1),
            delta: "hi".into(),
        }],
    });
    assert_eq!(
        state.workspace_for_thread_strict("th-b-delta"),
        Some("ws-b")
    );

    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-b".into(),
        method: "turn/started".into(),
        params: json!({ "threadId": "th-b-notif", "turnId": "turn-1" }),
    });
    assert_eq!(
        state.workspace_for_thread_strict("th-b-notif"),
        Some("ws-b")
    );

    // Pending resume/hydrate RPCs for unindexed threads respect pending_rpc_meta & strict lookup.
    state
        .pending_resume_threads_by_rpc_id
        .insert(100, "th-unindexed-no-meta".into());
    state
        .pending_hydrate_threads_by_rpc_id
        .insert(101, "th-unindexed-meta-b".into());
    state.pending_rpc_meta.insert(
        101,
        PendingRpcMeta {
            workspace_id: "ws-b".into(),
            method: "thread/hydrate".into(),
        },
    );
    state
        .thread_runtime_by_id
        .entry("th-unindexed-meta-b".into())
        .or_default()
        .hydrating = true;
    state
        .pending_resume_threads_by_rpc_id
        .insert(102, "th-b-srv".into());

    state.apply_store_event(StoreEvent::WsStateChanged {
        workspace_id: "ws-a".into(),
        epoch: 1,
        state: WsConnectionState::Disconnected,
    });
    assert!(state.pending_resume_threads_by_rpc_id.contains_key(&100));
    assert!(state.pending_hydrate_threads_by_rpc_id.contains_key(&101));
    assert!(state.pending_resume_threads_by_rpc_id.contains_key(&102));

    state.apply_store_event(StoreEvent::WsStateChanged {
        workspace_id: "ws-b".into(),
        epoch: 1,
        state: WsConnectionState::Disconnected,
    });
    assert!(state.pending_resume_threads_by_rpc_id.contains_key(&100));
    assert!(!state.pending_hydrate_threads_by_rpc_id.contains_key(&101));
    assert!(!state.thread_runtime_by_id["th-unindexed-meta-b"].hydrating);
    assert!(!state.pending_resume_threads_by_rpc_id.contains_key(&102));

    // WsInitialized for an unknown workspace is ignored without allocating runtime or RPCs.
    let init_res: InitializeResult = serde_json::from_value(json!({
        "protocolVersion": "1",
        "serverInfo": { "name": "cowork-server" },
        "capabilities": { "experimentalApi": true },
        "transport": { "type": "websocket", "protocolMode": "jsonrpc-lite" }
    }))
    .unwrap();
    state.services.emitted_ws_commands.clear();
    assert!(!state.apply_store_event_tracked(StoreEvent::WsInitialized {
        workspace_id: "ws-missing".into(),
        epoch: 1,
        result: Box::new(init_res.clone()),
    }));
    assert!(!state.workspace_runtime_by_id.contains_key("ws-missing"));
    assert!(state.services.emitted_ws_commands.is_empty());

    // WsInitialized for ws-a still does not prune unindexed RPC 100.
    assert!(state.apply_store_event_tracked(StoreEvent::WsInitialized {
        workspace_id: "ws-a".into(),
        epoch: 1,
        result: Box::new(init_res),
    }));
    assert!(state.pending_resume_threads_by_rpc_id.contains_key(&100));
}

#[test]
fn local_transcript_loaded_accepts_restored_archived_and_subagents_and_clears_hydrating() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "One", "/tmp/one", 1));
    state.active_workspace_id = Some("ws-1".into());
    state.archived_threads.push(ArchivedThreadSummary {
        id: "th-arch".into(),
        workspace_id: "ws-1".into(),
        title: "Archived".into(),
        ..Default::default()
    });
    state.agent_viewer = Some(AgentViewerState {
        thread_id: "th-parent".into(),
        agent_id: "ag-viewer".into(),
        title: "Agent".into(),
    });
    state.thread_runtime_by_id.insert(
        "th-parent".into(),
        ThreadRuntime {
            workspace_id: Some("ws-1".into()),
            agents: vec![ThreadAgentSummary {
                agent_id: "ag-child".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    state.persisted_active_thread_id = Some("th-persisted".into());
    state.nav.replace_current(NavigationSnapshot {
        active_thread_id: Some("th-routed".into()),
        ..NavigationSnapshot::default()
    });

    let load_ok = |s: &mut AppState, tid: &str| {
        s.request_local_transcript(tid);
        let req_id = s.pending_local_transcript_request_by_thread[tid].clone();
        s.apply_store_event_tracked(StoreEvent::LocalTranscriptLoaded {
            request_id: req_id,
            thread_id: tid.into(),
            result: Ok(vec![TranscriptLogEntry {
                ts: "2026-01-01T00:00:00Z".into(),
                thread_id: tid.into(),
                direction: "client".into(),
                payload: json!({ "type": "user_message", "text": "hello" }),
            }]),
        })
    };

    for tid in [
        "th-arch",
        "ag-viewer",
        "ag-child",
        "th-persisted",
        "th-routed",
    ] {
        assert!(load_ok(&mut state, tid), "{tid} should be accepted");
        assert!(state.thread_runtime_by_id[tid].hydrated);
        assert!(state.thread_runtime_by_id[tid].transcript_only);
    }

    // Unknown thread without a runtime is rejected and does not insert one.
    assert!(!load_ok(&mut state, "th-gone"));
    assert!(!state.thread_runtime_by_id.contains_key("th-gone"));

    // Unknown thread with an existing runtime clears `hydrating` without hydrating it.
    state.thread_runtime_by_id.insert(
        "th-gone-rt".into(),
        ThreadRuntime {
            hydrating: true,
            ..Default::default()
        },
    );
    assert!(load_ok(&mut state, "th-gone-rt"));
    assert!(!state.thread_runtime_by_id["th-gone-rt"].hydrating);
    assert!(!state.thread_runtime_by_id["th-gone-rt"].hydrated);
}

#[test]
fn remove_workspace_and_switch_clear_active_file_tab_manage_models_and_provider_drafts() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "One", "/tmp/one", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-2", "Two", "/tmp/two", 2));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-3", "Three", "/tmp/three", 3));
    state.active_workspace_id = Some("ws-1".into());

    let p1 = FilePreviewState {
        workspace_id: "ws-1".into(),
        path: "/shared/a.txt".into(),
        title: "a.txt".into(),
        ..Default::default()
    };
    let p2 = FilePreviewState {
        workspace_id: "ws-2".into(),
        path: "/shared/a.txt".into(),
        title: "a.txt".into(),
        ..Default::default()
    };
    let shared_tab = crate::views::shell::side_tabs::SideTab::File {
        path: "/shared/a.txt".into(),
        title: "a.txt".into(),
    };
    state
        .shell_ui
        .open_file_previews
        .insert(("ws-1".into(), "/shared/a.txt".into()), p1.clone());
    state
        .shell_ui
        .open_file_previews
        .insert(("ws-2".into(), "/shared/a.txt".into()), p2);
    state.active_file_preview = Some(p1);
    state.shell_ui.side_tabs = vec![shared_tab.clone()];
    state.shell_ui.active_side_tab = Some(shared_tab.clone());

    state.settings_ui.manage_models_provider_id = Some("openai".into());
    state.settings_ui.manage_models_workspace_id = Some("ws-1".into());
    state.settings_ui.manage_models_for = Some("openai".into());
    state.settings_ui.models_search_edit = TextEdit::new("gpt");
    state.settings_ui.custom_model_id_edit = TextEdit::new("m-1");
    state.settings_ui.custom_model_name_edit = TextEdit::new("Model 1");
    state
        .settings_ui
        .provider_config_field_edits
        .insert("bedrock:secret".into(), TextEdit::new("top-secret"));
    state.settings_ui.api_key_revealed = true;

    state.dispatch(Action::Native(NativeAction::RemoveWorkspace("ws-1".into())));
    assert!(state.active_file_preview.is_none());
    assert!(state.shell_ui.side_tabs.contains(&shared_tab));
    assert!(state.shell_ui.active_side_tab.is_none());
    assert!(state.settings_ui.manage_models_provider_id.is_none());
    assert!(state.settings_ui.manage_models_workspace_id.is_none());
    assert!(state.settings_ui.manage_models_for.is_none());
    assert!(state.settings_ui.manage_models_context_menu.is_none());
    assert!(state.settings_ui.models_search_edit.text.is_empty());
    assert!(state.settings_ui.custom_model_id_edit.text.is_empty());
    assert!(state.settings_ui.custom_model_name_edit.text.is_empty());
    assert!(state.settings_ui.provider_config_field_edits.is_empty());
    assert!(!state.settings_ui.api_key_revealed);

    // Switching away from the pinned workspace clears manage_models_* and provider drafts.
    state.settings_ui.manage_models_provider_id = Some("openai".into());
    state.settings_ui.manage_models_workspace_id = Some("ws-2".into());
    state.settings_ui.manage_models_for = Some("openai".into());
    state.settings_ui.models_search_edit = TextEdit::new("gpt");
    state
        .settings_ui
        .provider_config_field_edits
        .insert("bedrock:secret".into(), TextEdit::new("secret-2"));
    state.settings_ui.api_key_revealed = true;
    state.dispatch(Action::Navigate(NavAction::SelectWorkspace("ws-3".into())));
    assert!(state.settings_ui.manage_models_provider_id.is_none());
    assert!(state.settings_ui.manage_models_workspace_id.is_none());
    assert!(state.settings_ui.models_search_edit.text.is_empty());
    assert!(state.settings_ui.provider_config_field_edits.is_empty());
    assert!(!state.settings_ui.api_key_revealed);

    // Removing an unrelated workspace preserves manage_models_* pinned to the active workspace.
    state.settings_ui.manage_models_provider_id = Some("openai".into());
    state.settings_ui.manage_models_workspace_id = Some("ws-3".into());
    state.settings_ui.models_search_edit = TextEdit::new("keep");
    state.dispatch(Action::Native(NativeAction::RemoveWorkspace("ws-2".into())));
    assert_eq!(
        state.settings_ui.manage_models_workspace_id.as_deref(),
        Some("ws-3")
    );
    assert_eq!(state.settings_ui.models_search_edit.text, "keep");
}

#[test]
fn ingest_composer_path_sources_reads_regular_file_and_rejects_symlink() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("note.txt");
    std::fs::write(&file, b"hello").unwrap();

    let mut state = AppState::default();
    let key = state.landing_composer_key();
    state.ingest_composer_path_sources(&key, vec![(file.clone(), None)]);
    let draft = &state.composer_drafts[&key];
    assert_eq!(draft.attachments.len(), 1);
    assert!(matches!(
        &draft.attachments[0],
        TurnAttachmentInputPart::InlineFile { filename, .. } if filename == "note.txt"
    ));

    #[cfg(unix)]
    {
        let link = temp.path().join("note-link.txt");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        state.ingest_composer_path_sources(&key, vec![(link, None)]);
        let draft = &state.composer_drafts[&key];
        assert_eq!(draft.attachments.len(), 1);
        assert!(draft.submission_error.is_some());
    }
}

#[test]
fn set_enabled_does_not_discard_inflight_catalog_read_and_preserves_toggle() {
    let mut state = AppState::default();
    let ws = WorkspaceRecord::new("ws-1", "Reports", "/tmp/reports", 1);
    state.workspaces.push(ws);
    state.active_workspace_id = Some("ws-1".into());
    state
        .workspace_socket_by_id
        .insert("ws-1".into(), WsConnectionState::Connected);
    state.provider_catalog = vec![
        ProviderSummary {
            id: "google".into(),
            name: "Google".into(),
            configured: true,
            config: json!({ "state": "unreachable", "message": "Google offline" }),
            models: vec![
                ProviderModelSummary {
                    id: "gemini-4-neon".into(),
                    name: "Gemini 4 Neon".into(),
                    enabled: true,
                    ..Default::default()
                },
                ProviderModelSummary {
                    id: "gemini-4-argon".into(),
                    name: "Gemini 4 Argon".into(),
                    enabled: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
        ProviderSummary {
            id: "antigravity-acp".into(),
            name: "Antigravity ACP".into(),
            configured: true,
            models: Vec::new(),
            ..Default::default()
        },
    ];

    // 1. Start a full catalog refresh (older RPC).
    state.dispatch(Action::Settings(SettingsAction::RefreshProviderCatalog {
        workspace_id: "ws-1".into(),
    }));
    let read_req_id = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/provider/catalog/read" => Some(*request_id),
            _ => None,
        })
        .expect("expected catalog/read request");

    // 2. While catalog/read is in flight, disable gemini-4-neon (newer RPC).
    state.dispatch(Action::Settings(SettingsAction::SetModelEnabled {
        workspace_id: "ws-1".into(),
        provider: "google".into(),
        model: "gemini-4-neon".into(),
        enabled: false,
    }));
    let toggle_req_id = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/provider/model/setEnabled" => Some(*request_id),
            _ => None,
        })
        .expect("expected setEnabled request");
    assert!(toggle_req_id > read_req_id);

    // 3. setEnabled resolves FIRST with reordered models, no state, and without antigravity-acp.
    state.apply_ws_response(
        "ws-1",
        toggle_req_id,
        "cowork/provider/model/setEnabled",
        Ok(json!({
            "event": {
                "type": "provider_catalog",
                "all": [{
                    "id": "google",
                    "name": "Google",
                    "models": [
                        { "id": "gemini-4-argon", "displayName": "Gemini 4 Argon", "enabled": false },
                        { "id": "gemini-4-neon", "displayName": "Gemini 4 Neon", "enabled": false }
                    ]
                }],
                "default": { "google": "gemini-4-neon" },
                "connected": ["google"]
            }
        })),
    );
    let google = state
        .provider_catalog
        .iter()
        .find(|p| p.id == "google")
        .unwrap();
    assert_eq!(
        google
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["gemini-4-neon", "gemini-4-argon"],
        "setEnabled must not reorder models in place"
    );
    assert_eq!(google.catalog_state(), Some("unreachable"));
    assert!(!google.models[0].enabled);
    assert!(
        state
            .provider_catalog
            .iter()
            .any(|p| p.id == "antigravity-acp"),
        "setEnabled must not drop unrelated providers"
    );

    // 4. Older catalog/read resolves later with a new model and stale enabled: true on neon.
    state.apply_ws_response(
        "ws-1",
        read_req_id,
        "cowork/provider/catalog/read",
        Ok(json!({
            "event": {
                "type": "provider_catalog",
                "all": [
                    {
                        "id": "google",
                        "name": "Google",
                        "state": "ready",
                        "models": [
                            { "id": "gemini-4-neon", "displayName": "Gemini 4 Neon" },
                            { "id": "gemini-4-carbon", "displayName": "Gemini 4 Carbon" },
                            {
                                "id": "gemini-2.5-pro",
                                "displayName": "Gemini 2.5 Pro",
                                "reasoning": null,
                                "runtimeOptions": { "reasoningSupported": true }
                            }
                        ]
                    },
                    {
                        "id": "antigravity-acp",
                        "name": "Antigravity ACP",
                        "state": "ready",
                        "models": []
                    }
                ],
                "default": { "google": "gemini-4-neon" },
                "connected": ["google", "antigravity-acp"]
            }
        })),
    );
    let google = state
        .provider_catalog
        .iter()
        .find(|p| p.id == "google")
        .unwrap();
    assert_eq!(google.catalog_state(), Some("ready"));
    assert!(google.models.iter().any(|m| m.id == "gemini-4-carbon"));
    assert!(
        !google
            .models
            .iter()
            .find(|m| m.id == "gemini-4-neon")
            .unwrap()
            .enabled,
        "confirmed toggle must survive older in-flight catalog/read"
    );
    let g25 = google
        .models
        .iter()
        .find(|m| m.id == "gemini-2.5-pro")
        .unwrap();
    assert!(
        !g25.supports_reasoning,
        "reasoning: null must not enable effort slider"
    );
    assert!(
        g25.built_in_reasoning,
        "reasoningSupported must set built_in_reasoning"
    );
    assert!(state.recently_confirmed_model_prefs.is_empty());

    // 5. Scoped provider refresh sends only catalog/read with `provider` and merges that entry.
    state.services.emitted_ws_commands.clear();
    state.dispatch(Action::Settings(SettingsAction::RefreshProviderModels {
        workspace_id: "ws-1".into(),
        provider: "google".into(),
    }));
    let sent_methods: Vec<(&str, &Value)> = state
        .services
        .emitted_ws_commands
        .iter()
        .filter_map(|c| match c {
            WsCommand::SendRequest { method, params, .. } => Some((method.as_str(), params)),
            _ => None,
        })
        .collect();
    assert_eq!(sent_methods.len(), 1);
    assert_eq!(sent_methods[0].0, "cowork/provider/catalog/read");
    assert_eq!(sent_methods[0].1["provider"], "google");
    assert!(state.is_provider_catalog_refreshing_for("ws-1", "google"));
    assert!(!state.is_provider_catalog_refreshing_for("ws-1", "openai"));
    let scoped_id = match state.services.emitted_ws_commands.last().unwrap() {
        WsCommand::SendRequest { request_id, .. } => *request_id,
        _ => unreachable!(),
    };
    state.apply_ws_response(
        "ws-1",
        scoped_id,
        "cowork/provider/catalog/read",
        Ok(json!({
            "event": {
                "type": "provider_catalog",
                "all": [{ "id": "google", "name": "Google", "state": "ready", "models": [] }],
                "default": {},
                "connected": ["google"]
            }
        })),
    );
    assert!(
        state
            .provider_catalog
            .iter()
            .any(|p| p.id == "antigravity-acp"),
        "scoped refresh must leave other providers untouched"
    );

    // 6. Ready preflight clears dismissed readiness banner signature.
    state.shell_ui.dismissed_readiness_signature = Some("ws-1:provider:blocked:old".into());
    let preflight_id = state.latest_creation_preflight_rpc_id.unwrap_or(999);
    state.apply_ws_response(
        "ws-1",
        preflight_id,
        "cowork/creation/preflight",
        Ok(json!({ "ready": true, "checks": [{ "id": "provider", "status": "ready", "message": "ok" }] })),
    );
    assert!(
        state
            .workspace_creation_preflight
            .as_ref()
            .is_some_and(|p| p.ready)
    );
    assert!(state.shell_ui.dismissed_readiness_signature.is_none());
}
