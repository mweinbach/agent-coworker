use super::super::*;

#[test]
fn canvas_save_advances_disk_baseline_when_user_undoes_while_save_in_flight() {
    let mut state = AppState {
        now_secs: 10.0,
        canvas_document: Some(CanvasDocumentSession {
            workspace_id: "ws-1".to_string(),
            document_id: "doc-1".to_string(),
            generation: 1,
            path: "notes.md".to_string(),
            disk_content: "A".to_string(),
            draft_content: "B".to_string(),
            edit_revision: 1,
            last_saved_edit_revision: 0,
            truncated: false,
            revision: None,
            status: CanvasDocumentStatus::Ready,
            last_saved_at_secs: None,
            dirty_since_secs: Some(9.0),
            last_poll_secs: 10.0,
        }),
        ..AppState::default()
    };

    // Start saving "B".
    state.request_canvas_save();
    let save_rpc_id = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/workspace/document/save" => Some(*request_id),
            _ => None,
        })
        .expect("canvas save rpc");

    // Before the save response returns, user undoes back to "A".
    {
        let doc = state.canvas_document.as_mut().unwrap();
        doc.draft_content = "A".to_string();
        doc.edit_revision = 2;
    }

    // Server confirms "B" was written to disk.
    state.now_secs = 10.5;
    state.apply_canvas_rpc_response(
        save_rpc_id,
        "cowork/workspace/document/save",
        &json!({
            "ok": true,
            "status": "saved",
            "documentId": "doc-1",
            "generation": 1,
            "editRevision": 1,
            "revision": { "mtimeMs": 1234.0, "size": 1 }
        }),
    );

    let doc = state.canvas_document.as_ref().unwrap();
    assert_eq!(doc.disk_content, "B");
    assert_eq!(doc.draft_content, "A");
    assert!(
        doc.dirty(),
        "undo back to A must remain dirty against disk B"
    );
    assert_eq!(doc.dirty_since_secs, Some(10.5));
    assert_eq!(doc.status, CanvasDocumentStatus::Ready);
}

#[test]
fn update_workspace_defaults_resolves_effective_provider_when_only_default_model_changes() {
    let mut state = AppState::default();
    let mut ws = WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1);
    ws.default_provider = Some("openai".to_string());
    ws.default_model = Some("gpt-5.2".to_string());
    state.workspaces.push(ws);
    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), WsConnectionState::Connected);
    state.active_workspace_id = Some("ws-1".to_string());

    state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: "ws-1".to_string(),
        defaults: json!({ "defaultModel": "gpt-5.4" }),
    }));

    let params = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. }
                if method == "cowork/session/defaults/apply" =>
            {
                Some(params.clone())
            }
            _ => None,
        })
        .expect("cowork/session/defaults/apply request");
    assert_eq!(params["provider"], json!("openai"));
    assert_eq!(params["model"], json!("gpt-5.4"));
}

#[test]
fn picked_file_authorization_token_flows_through_inline_read_and_staging() {
    let tmp = tempfile::tempdir().unwrap();
    let ws_dir = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let picked = tmp.path().join("picked.txt");
    std::fs::write(&picked, "picked").unwrap();

    let mut state = AppState::default();
    state.workspaces.push(WorkspaceRecord::new(
        "ws-1",
        "Workspace",
        ws_dir.to_string_lossy().as_ref(),
        1,
    ));
    state.active_workspace_id = Some("ws-1".to_string());
    state.landing_workspace_id = Some("ws-1".to_string());
    let (native_tx, mut native_rx) = mpsc::unbounded_channel();
    state.services.native_tx = Some(native_tx);
    state
        .pending_picker_composer_by_request
        .insert("pick-1".to_string(), "__new__".to_string());

    state.apply_store_event(StoreEvent::FilesPicked {
        request_id: "pick-1".to_string(),
        paths: vec![(picked.clone(), "upload-token-1".to_string())],
    });
    let read_cmd = native_rx.try_recv().expect("inline read command");
    let read_key = match read_cmd {
        NativeCommand::ReadComposerInlineAttachment {
            key,
            path,
            upload_token,
            ..
        } => {
            assert_eq!(path, picked);
            assert_eq!(upload_token.as_deref(), Some("upload-token-1"));
            key
        }
        other => panic!("expected inline read command, got {other:?}"),
    };

    state.apply_store_event(StoreEvent::ComposerInlineAttachmentLoaded {
        key: read_key,
        filename: "picked.txt".to_string(),
        mime_type: "text/plain".to_string(),
        result: Ok(ComposerInlineReadOutcome::ExceedsInlineLimit {
            source_path: picked.clone(),
            upload_token: Some("upload-token-1".to_string()),
        }),
    });
    let stage_cmd = native_rx.try_recv().expect("stage command");
    match stage_cmd {
        NativeCommand::StageComposerUpload {
            source_path,
            upload_token,
            ..
        } => {
            assert_eq!(source_path, picked);
            assert_eq!(upload_token.as_deref(), Some("upload-token-1"));
        }
        other => panic!("expected stage command, got {other:?}"),
    }
}

#[test]
fn large_selected_attachment_stages_via_native_worker_before_attaching() {
    let tmp = tempfile::tempdir().unwrap();
    let ws_dir = tmp.path().join("workspace");
    let downloads_dir = tmp.path().join("downloads");
    std::fs::create_dir_all(&ws_dir).unwrap();
    std::fs::create_dir_all(&downloads_dir).unwrap();
    let big_file = downloads_dir.join("dataset.csv");
    // Create a sparse >10 MiB file cheaply so metadata reports > MAX_INLINE_BYTES.
    let f = std::fs::File::create(&big_file).unwrap();
    f.set_len(11 * 1024 * 1024).unwrap();
    drop(f);

    let mut state = AppState::default();
    state.workspaces.push(WorkspaceRecord::new(
        "ws-1",
        "Workspace",
        ws_dir.to_string_lossy().as_ref(),
        1,
    ));
    state.active_workspace_id = Some("ws-1".to_string());
    state.landing_workspace_id = Some("ws-1".to_string());

    state.dispatch(Action::Native(NativeAction::IngestDroppedFiles {
        key: "__new__".to_string(),
        paths: vec![big_file.clone()],
    }));

    // Must NOT attach the raw outside-workspace path directly; must stage via NativeWorker.
    assert!(
        state
            .composer_drafts
            .get("new:project:ws-1")
            .is_none_or(|d| d.attachments.is_empty())
    );
    let stage_cmd = state
        .services
        .emitted_native_commands
        .iter()
        .find_map(|c| match c {
            NativeCommand::StageComposerUpload {
                key,
                workspace_id,
                source_path,
                filename,
                ..
            } => Some((
                key.clone(),
                workspace_id.clone(),
                source_path.clone(),
                filename.clone(),
            )),
            _ => None,
        })
        .expect("expected StageComposerUpload command");
    assert_eq!(stage_cmd.0, "new:project:ws-1");
    assert_eq!(stage_cmd.1, "ws-1");
    assert_eq!(stage_cmd.2, big_file);
    assert_eq!(stage_cmd.3, "dataset.csv");

    let staged_path = ws_dir
        .join("uploads")
        .join("User Uploads")
        .join("dataset.csv");
    state.apply_store_event(StoreEvent::ComposerUploadStaged {
        key: "new:project:ws-1".to_string(),
        filename: "dataset.csv".to_string(),
        mime_type: "text/csv".to_string(),
        result: Ok(staged_path.clone()),
    });
    let draft = state.composer_drafts.get("new:project:ws-1").unwrap();
    assert_eq!(draft.attachments.len(), 1);
    match &draft.attachments[0] {
        TurnAttachmentInputPart::UploadedFile { filename, path, .. } => {
            assert_eq!(filename, "dataset.csv");
            assert_eq!(path, &staged_path.to_string_lossy());
        }
        other => panic!("expected UploadedFile, got {other:?}"),
    }
}

fn inline_image_loaded(key: &str, filename: &str, content_base64: &str) -> StoreEvent {
    StoreEvent::ComposerInlineAttachmentLoaded {
        key: key.to_string(),
        filename: filename.to_string(),
        mime_type: "image/png".to_string(),
        result: Ok(ComposerInlineReadOutcome::Inline(
            crate::actions::ComposerInlineAttachmentPayload {
                content_base64: content_base64.to_string(),
                data_url: Some(format!("data:image/png;base64,{content_base64}")),
                width: Some(4),
                height: Some(4),
            },
        )),
    }
}

fn large_image_read(key: &str, filename: &str) -> StoreEvent {
    StoreEvent::ComposerInlineAttachmentLoaded {
        key: key.to_string(),
        filename: filename.to_string(),
        mime_type: "image/png".to_string(),
        result: Ok(ComposerInlineReadOutcome::ExceedsInlineLimit {
            source_path: PathBuf::from(format!("/tmp/demo/{filename}")),
            upload_token: None,
        }),
    }
}

fn image_staged(key: &str, filename: &str) -> StoreEvent {
    StoreEvent::ComposerUploadStaged {
        key: key.to_string(),
        filename: filename.to_string(),
        mime_type: "image/png".to_string(),
        result: Ok(PathBuf::from(format!("/tmp/demo/uploads/{filename}"))),
    }
}

fn composer_attachment_names(state: &AppState, key: &str) -> Vec<String> {
    state
        .composer_drafts
        .get(key)
        .map_or_else(Vec::new, |draft| {
            draft
                .attachments
                .iter()
                .map(|part| match part {
                    TurnAttachmentInputPart::InlineFile { filename, .. }
                    | TurnAttachmentInputPart::UploadedFile { filename, .. } => filename.clone(),
                })
                .collect()
        })
}

/// The filename of the preview the composer card at `idx` would show.
fn composer_preview_name(state: &AppState, key: &str, idx: usize) -> Option<String> {
    let draft = state.composer_drafts.get(key)?;
    let previews = state.attachment_previews_by_key.get(key).map(Vec::as_slice);
    draft_attachment_preview(previews, draft.attachments.get(idx)?).map(|m| m.filename.clone())
}

/// Submits a first message from the landing so the composer is keyed by a provisional
/// draft thread, then starts reading attachments on it. Returns the draft thread id and
/// the `thread/start` request id.
fn draft_thread_with_attachments_in_flight(state: &mut AppState) -> (String, u64) {
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: None,
        text: "First".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    let draft_id = state
        .threads
        .iter()
        .find(|t| t.draft)
        .map(|t| t.id.clone())
        .expect("draft thread from landing submit");
    assert_eq!(state.composer_key(), draft_id);
    let rpc_id = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "thread/start" => Some(*request_id),
            _ => None,
        })
        .expect("thread/start request");
    let (native_tx, _native_rx) = mpsc::unbounded_channel();
    state.services.native_tx = Some(native_tx);
    state.dispatch(Action::Native(NativeAction::IngestDroppedFiles {
        key: draft_id.clone(),
        paths: vec![
            PathBuf::from("/tmp/demo/small.png"),
            PathBuf::from("/tmp/demo/big.png"),
        ],
    }));
    // The large file's read comes back over the inline limit before the server answers, so
    // its stage request is issued under the provisional key.
    state.apply_store_event(large_image_read(&draft_id, "big.png"));
    assert_eq!(state.pending_upload_stages_by_key.get(&draft_id), Some(&2));
    (draft_id, rpc_id)
}

fn answer_thread_start(state: &mut AppState, rpc_id: u64, server_id: &str) {
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: rpc_id,
        method: "thread/start".to_string(),
        result: Ok(json!({ "thread": { "id": server_id, "title": "First" } })),
    });
}

#[test]
fn attachment_completions_follow_a_draft_thread_rekey_to_the_live_composer() {
    let mut state = AppState::default();
    let (draft_id, rpc_id) = draft_thread_with_attachments_in_flight(&mut state);

    answer_thread_start(&mut state, rpc_id, "th-server-1");
    assert_eq!(state.composer_key(), "th-server-1");
    // Sending stays blocked on the live composer while its uploads are still copying.
    assert_eq!(
        state.pending_upload_stages_by_key.get("th-server-1"),
        Some(&2)
    );
    assert!(!state.pending_upload_stages_by_key.contains_key(&draft_id));

    // Both completions still carry the provisional key they were started under.
    state.apply_store_event(inline_image_loaded(&draft_id, "small.png", "c21hbGw="));
    state.apply_store_event(image_staged(&draft_id, "big.png"));

    assert_eq!(
        composer_attachment_names(&state, "th-server-1"),
        ["small.png", "big.png"]
    );
    assert_eq!(
        composer_preview_name(&state, "th-server-1", 0).as_deref(),
        Some("small.png")
    );
    assert_eq!(composer_preview_name(&state, "th-server-1", 1), None);
    assert!(state.pending_upload_stages_by_key.is_empty());
    assert!(!state.composer_drafts.contains_key(&draft_id));
    assert!(!state.attachment_previews_by_key.contains_key(&draft_id));
}

#[test]
fn attachment_completions_for_a_discarded_composer_are_dropped() {
    // The chat the provisional draft became is deleted before its attachments finish.
    let mut state = AppState::default();
    let (draft_id, rpc_id) = draft_thread_with_attachments_in_flight(&mut state);
    answer_thread_start(&mut state, rpc_id, "th-server-1");
    state.reconcile_deleted_thread("ws-1", "th-server-1");
    state.apply_store_event(inline_image_loaded(&draft_id, "small.png", "c21hbGw="));
    state.apply_store_event(image_staged(&draft_id, "big.png"));
    for key in [draft_id.as_str(), "th-server-1"] {
        assert!(!state.composer_drafts.contains_key(key), "{key}");
        assert!(!state.attachment_previews_by_key.contains_key(key), "{key}");
    }
    assert!(state.pending_upload_stages_by_key.is_empty());

    // The draft is cleared while a read is still in flight.
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        ..Default::default()
    });
    let (native_tx, _native_rx) = mpsc::unbounded_channel();
    state.services.native_tx = Some(native_tx);
    state.dispatch(Action::Native(NativeAction::IngestDroppedFiles {
        key: "th-1".to_string(),
        paths: vec![PathBuf::from("/tmp/demo/small.png")],
    }));
    state.dispatch(Action::Chat(ChatAction::ClearComposerDraft(
        "th-1".to_string(),
    )));
    state.apply_store_event(inline_image_loaded("th-1", "small.png", "c21hbGw="));
    assert!(!state.composer_drafts.contains_key("th-1"));
    assert!(!state.attachment_previews_by_key.contains_key("th-1"));
    assert!(state.pending_upload_stages_by_key.is_empty());
}

#[test]
fn composer_attachment_previews_stay_with_their_own_attachment() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        ..Default::default()
    });
    let (native_tx, _native_rx) = mpsc::unbounded_channel();
    state.services.native_tx = Some(native_tx);
    state.dispatch(Action::Native(NativeAction::IngestDroppedFiles {
        key: "th-1".to_string(),
        paths: vec![
            PathBuf::from("/tmp/demo/big.png"),
            PathBuf::from("/tmp/demo/small.png"),
            PathBuf::from("/tmp/demo/other.png"),
        ],
    }));

    // An image over the inline limit is staged and has no inline preview; a small image
    // after it does.
    state.apply_store_event(large_image_read("th-1", "big.png"));
    state.apply_store_event(image_staged("th-1", "big.png"));
    state.apply_store_event(inline_image_loaded("th-1", "small.png", "c21hbGw="));
    assert_eq!(
        composer_attachment_names(&state, "th-1"),
        ["big.png", "small.png"]
    );
    assert_eq!(composer_preview_name(&state, "th-1", 0), None);
    assert_eq!(
        composer_preview_name(&state, "th-1", 1).as_deref(),
        Some("small.png")
    );

    // Removing the staged image leaves each remaining image with its own preview.
    state.apply_store_event(inline_image_loaded("th-1", "other.png", "b3RoZXI="));
    state.dispatch(Action::Chat(ChatAction::RemoveComposerAttachment {
        key: "th-1".to_string(),
        index: 0,
    }));
    assert_eq!(
        composer_attachment_names(&state, "th-1"),
        ["small.png", "other.png"]
    );
    assert_eq!(
        composer_preview_name(&state, "th-1", 0).as_deref(),
        Some("small.png")
    );
    assert_eq!(
        composer_preview_name(&state, "th-1", 1).as_deref(),
        Some("other.png")
    );
}

#[test]
fn update_workspace_defaults_propagates_across_shared_and_grouped_chat_scopes() {
    let mut state = AppState::default();
    state.desktop_settings.per_workspace_settings = false;
    let ws_a = WorkspaceRecord::new("ws-a", "Alpha", "/tmp/alpha", 1);
    let ws_b = WorkspaceRecord::new("ws-b", "Beta", "/tmp/beta", 2);
    let mut ws_chat_1 = WorkspaceRecord::new("ws-chat-1", "Chats 1", "/tmp/chats/1", 3);
    ws_chat_1.one_off_chat = true;
    let mut ws_chat_2 = WorkspaceRecord::new("ws-chat-2", "Chats 2", "/tmp/chats/2", 4);
    ws_chat_2.one_off_chat = true;
    state.workspaces = vec![ws_a, ws_b, ws_chat_1, ws_chat_2];
    for id in ["ws-a", "ws-b", "ws-chat-1", "ws-chat-2"] {
        state
            .workspace_socket_by_id
            .insert(id.to_string(), WsConnectionState::Connected);
    }

    // Shared settings (default) must propagate to all workspaces and emit RPCs for each.
    state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: "ws-a".to_string(),
        defaults: json!({ "defaultEnableMcp": false }),
    }));
    assert!(state.workspaces.iter().all(|w| !w.default_enable_mcp));
    let shared_targets: Vec<String> = state
        .services
        .emitted_ws_commands
        .iter()
        .filter_map(|c| match c {
            WsCommand::SendRequest {
                workspace_id,
                method,
                ..
            } if method == "cowork/session/defaults/apply" => Some(workspace_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(shared_targets.len(), 4);
    for id in ["ws-a", "ws-b", "ws-chat-1", "ws-chat-2"] {
        assert!(shared_targets.contains(&id.to_string()));
    }

    // Per-workspace settings on a grouped Chats workspace propagates only to one-off chats.
    state.desktop_settings.per_workspace_settings = true;
    state.services.emitted_ws_commands.clear();
    state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: "ws-chat-1".to_string(),
        defaults: json!({ "defaultEnableMcp": true }),
    }));
    assert!(!state.workspaces[0].default_enable_mcp);
    assert!(!state.workspaces[1].default_enable_mcp);
    assert!(state.workspaces[2].default_enable_mcp);
    assert!(state.workspaces[3].default_enable_mcp);
    let chat_targets: Vec<String> = state
        .services
        .emitted_ws_commands
        .iter()
        .filter_map(|c| match c {
            WsCommand::SendRequest {
                workspace_id,
                method,
                ..
            } if method == "cowork/session/defaults/apply" => Some(workspace_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(chat_targets, vec!["ws-chat-1", "ws-chat-2"]);
}

#[test]
fn landing_draft_reasoning_effort_is_applied_before_first_turn_starts() {
    let mut state = AppState::default();
    let mut ws = WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1);
    ws.default_provider = Some("openai".to_string());
    ws.default_model = Some("gpt-5.4".to_string());
    state.workspaces.push(ws);
    state.active_workspace_id = Some("ws-1".to_string());
    state.landing_workspace_id = Some("ws-1".to_string());

    state.dispatch(Action::Chat(ChatAction::SetComposerDraftEffort {
        key: "__new__".to_string(),
        effort: Some(ReasoningEffortValue::Xhigh),
    }));
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: None,
        text: "Solve carefully".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));

    let start_rpc_id = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "thread/start" => Some(*request_id),
            _ => None,
        })
        .expect("thread/start rpc");

    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: start_rpc_id,
        method: "thread/start".to_string(),
        result: Ok(json!({
            "thread": {
                "id": "th-srv-effort",
                "modelProvider": "openai",
                "model": "gpt-5.4"
            }
        })),
    });

    // Must send `cowork/session/config/set` with reasoningEffort BEFORE `turn/start`.
    assert!(
        !state
            .services
            .emitted_ws_commands
            .iter()
            .any(|c| matches!(c, WsCommand::SendRequest { method, .. } if method == "turn/start")),
        "turn/start must wait until draft reasoningEffort config/set settles"
    );
    let (cfg_rpc_id, cfg_params) = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "cowork/session/config/set" => Some((*request_id, params.clone())),
            _ => None,
        })
        .expect("cowork/session/config/set rpc");
    assert_eq!(cfg_params["threadId"], json!("th-srv-effort"));
    assert_eq!(
        cfg_params["config"]["providerOptions"]["openai"]["reasoningEffort"],
        json!("xhigh")
    );

    state.apply_thread_list_response("ws-1", &json!({"threads": []}));
    assert_eq!(state.composer_key(), "th-srv-effort");

    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: cfg_rpc_id,
        method: "cowork/session/config/set".to_string(),
        result: Ok(json!({ "event": { "config": {} } })),
    });
    assert!(state.services.emitted_ws_commands.iter().any(|c| {
        matches!(
            c,
            WsCommand::SendRequest { method, params, .. }
                if method == "turn/start" && params["threadId"] == json!("th-srv-effort")
        )
    }));

    state.apply_thread_list_response("ws-1", &json!({"threads": []}));
    assert_eq!(state.composer_key(), "th-srv-effort");

    // Google models use `providerOptions.google.thinkingConfig.thinkingLevel`.
    let google_patch = build_reasoning_effort_config_patch("google", "high");
    assert_eq!(
        google_patch["providerOptions"]["google"]["thinkingConfig"]["thinkingLevel"],
        json!("high")
    );
}

#[test]
fn refresh_preserves_the_open_stream_until_it_settles() {
    let mut state = AppState {
        active_workspace_id: Some("ws".into()),
        ..Default::default()
    };
    state.nav.update(NavigationPatch {
        active_thread_id: Some(Some("live".into())),
        ..Default::default()
    });
    for id in ["live", "old"] {
        state.threads.push(ThreadRecord {
            workspace_id: "ws".into(),
            id: id.into(),
            ..Default::default()
        });
    }
    state
        .thread_runtime_by_id
        .entry("live".into())
        .or_default()
        .streaming = true;
    state.apply_thread_list_response("ws", &json!({"threads": []}));
    assert_eq!(state.threads.len(), 1);
    assert_eq!(state.active_thread().unwrap().id, "live");

    state
        .thread_runtime_by_id
        .get_mut("live")
        .unwrap()
        .streaming = false;
    state.apply_thread_list_response("ws", &json!({"threads": []}));
    assert!(state.threads.is_empty());
    assert!(state.nav.current().active_thread_id.is_none());
}

#[test]
fn failed_steer_retains_submission_for_retry_after_turn_finishes() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Active".to_string(),
        ..ThreadRecord::default()
    });
    state.thread_runtime_by_id.insert(
        "th-1".to_string(),
        ThreadRuntime {
            streaming: true,
            active_turn_id: Some("turn-1".to_string()),
            ..Default::default()
        },
    );

    let att = TurnAttachmentInputPart::UploadedFile {
        filename: "report.pdf".to_string(),
        path: "/tmp/repo/uploads/report.pdf".to_string(),
        mime_type: "application/pdf".to_string(),
    };
    let reference = TurnReference {
        kind: "skill".to_string(),
        name: "audit".to_string(),
    };
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".to_string()),
        text: "Actually include charts".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: vec![att.clone()],
        references: vec![reference.clone()],
    }));

    let steer_rpc_id = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "turn/steer" => Some(*request_id),
            _ => None,
        })
        .expect("turn/steer rpc");

    // Turn finishes right before steer arrives at the server.
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({ "threadId": "th-1", "turnId": "turn-1", "status": "completed" }),
    );
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: steer_rpc_id,
        method: "turn/steer".to_string(),
        result: Err(WsRpcError {
            code: -32602,
            message: "No active turn to steer.".to_string(),
            data: None,
        }),
    });

    let rt = state.thread_runtime_by_id.get("th-1").unwrap();
    assert!(rt.pending_steer.is_none());
    let sub = rt
        .composer_submission
        .as_ref()
        .expect("failed steer must remain retryable");
    assert_eq!(sub.message.text, "Actually include charts");
    assert_eq!(sub.message.attachments, vec![att]);
    assert_eq!(sub.message.references, vec![reference]);
    assert_eq!(
        sub.status,
        ComposerSubmissionStatus::Failed("No active turn to steer.".to_string())
    );

    // Retrying sends the retained submission as a normal turn/start.
    state.services.emitted_ws_commands.clear();
    state.dispatch(Action::Chat(ChatAction::RetryComposerSubmission(
        "th-1".to_string(),
    )));
    assert!(state.services.emitted_ws_commands.iter().any(|c| {
        matches!(
            c,
            WsCommand::SendRequest { method, params, .. }
                if method == "turn/start" && params["threadId"] == json!("th-1")
        )
    }));
}

/// A steer whose ack and projected `userMessage` are both lost to a disconnect, followed by a
/// full-snapshot recovery (`thread/hydrate`) and the end of the turn. `consumed` controls
/// whether the server's snapshot contains the steered user item. Returns the state after the
/// user presses Retry, with only the commands Retry emitted.
fn steer_lost_to_disconnect_then_snapshot_recovery(consumed: bool) -> AppState {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Active".to_string(),
        ..ThreadRecord::default()
    });
    state.thread_runtime_by_id.insert(
        "th-1".to_string(),
        ThreadRuntime {
            hydrated: true,
            streaming: true,
            active_turn_id: Some("turn-1".to_string()),
            ..Default::default()
        },
    );
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".to_string()),
        text: "Also update the changelog".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    let (steer_rpc_id, client_message_id) = state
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

    // The socket drops before the ack arrives; the in-flight steer fails locally.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: steer_rpc_id,
        method: "turn/steer".to_string(),
        result: Err(WsRpcError {
            code: WsRpcError::DISCONNECTED,
            message: "WebSocket connection closed".to_string(),
            data: None,
        }),
    });
    assert!(matches!(
        state.thread_runtime_by_id["th-1"]
            .composer_submission
            .as_ref()
            .map(|s| &s.status),
        Some(ComposerSubmissionStatus::Failed(_))
    ));

    // Reconnect recovers through the full-snapshot fallback.
    let mut feed = vec![json!({
        "id": "u-srv-1",
        "kind": "message",
        "role": "user",
        "ts": "2026-11-15T12:00:00Z",
        "text": "Write the release notes"
    })];
    if consumed {
        feed.push(json!({
            "id": "u-srv-2",
            "kind": "message",
            "role": "user",
            "ts": "2026-11-15T12:00:05Z",
            "text": "Also update the changelog",
            "clientMessageId": client_message_id
        }));
    }
    state
        .pending_hydrate_threads_by_rpc_id
        .insert(900, "th-1".to_string());
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 900,
        method: "thread/hydrate".to_string(),
        result: Ok(json!({
            "thread": { "id": "th-1" },
            "coworkSnapshot": { "sessionId": "th-1", "lastEventSeq": 12, "feed": feed }
        })),
    });
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({ "threadId": "th-1", "turnId": "turn-1", "status": "completed" }),
    );

    state.services.emitted_ws_commands.clear();
    state.dispatch(Action::Chat(ChatAction::RetryComposerSubmission(
        "th-1".to_string(),
    )));
    state
}

fn retry_sent_turn_start(state: &AppState) -> bool {
    state.services.emitted_ws_commands.iter().any(|c| {
        matches!(
            c,
            WsCommand::SendRequest { method, params, .. }
                if method == "turn/start" && params["threadId"] == json!("th-1")
        )
    })
}

#[test]
fn snapshot_recovery_of_a_consumed_steer_clears_its_failed_submission() {
    let state = steer_lost_to_disconnect_then_snapshot_recovery(true);
    let rt = &state.thread_runtime_by_id["th-1"];
    assert!(
        rt.composer_submission.is_none(),
        "a steer the snapshot shows as consumed must not stay retryable"
    );
    assert!(rt.pending_steer.is_none());
    assert!(
        !retry_sent_turn_start(&state),
        "Retry must not run an accepted steer a second time"
    );
    let users = rt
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
        .count();
    assert_eq!(users, 2);
}

#[test]
fn snapshot_recovery_without_the_steer_keeps_it_retryable() {
    let state = steer_lost_to_disconnect_then_snapshot_recovery(false);
    assert!(
        retry_sent_turn_start(&state),
        "a steer the server never recorded must still be retryable"
    );
}

#[test]
fn snapshot_recovery_of_an_accepted_turn_start_clears_its_failed_submission() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Idle".to_string(),
        ..ThreadRecord::default()
    });
    state.thread_runtime_by_id.insert(
        "th-1".to_string(),
        ThreadRuntime {
            hydrated: true,
            ..Default::default()
        },
    );
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".to_string()),
        text: "Run the tests".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    let (start_rpc_id, client_message_id) = state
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
        .expect("turn/start rpc");
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: start_rpc_id,
        method: "turn/start".to_string(),
        result: Err(WsRpcError {
            code: WsRpcError::DISCONNECTED,
            message: "WebSocket connection closed".to_string(),
            data: None,
        }),
    });
    state
        .pending_hydrate_threads_by_rpc_id
        .insert(901, "th-1".to_string());
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 901,
        method: "thread/hydrate".to_string(),
        result: Ok(json!({
            "thread": { "id": "th-1" },
            "coworkSnapshot": {
                "sessionId": "th-1",
                "lastEventSeq": 4,
                "feed": [{
                    "id": "u-srv-1",
                    "kind": "message",
                    "role": "user",
                    "ts": "2026-11-15T12:00:00Z",
                    "text": "Run the tests",
                    "clientMessageId": client_message_id
                }]
            }
        })),
    });
    assert!(
        state.thread_runtime_by_id["th-1"]
            .composer_submission
            .is_none(),
        "a turn the snapshot shows as accepted must not offer Retry"
    );
}

#[test]
fn thread_fork_response_inserts_and_opens_forked_thread() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state.threads.push(ThreadRecord {
        id: "th-parent".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Parent".to_string(),
        ..ThreadRecord::default()
    });

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 77,
        method: "thread/fork".to_string(),
        result: Ok(json!({
            "sourceThreadId": "th-parent",
            "forked": true,
            "queued": false,
            "thread": {
                "id": "th-fork-1",
                "title": "Parent (branch)",
                "modelProvider": "anthropic",
                "model": "claude-sonnet-4-6"
            }
        })),
    });

    assert!(state.threads.iter().any(|t| t.id == "th-fork-1"));
    assert_eq!(
        state.nav.current().active_thread_id.as_deref(),
        Some("th-fork-1")
    );
    assert!(state.is_thread_subscribed("ws-1", "th-fork-1"));
}

#[test]
fn fallback_local_transcript_includes_preserved_legacy_transcript_id() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state.threads.push(ThreadRecord {
        id: "srv-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Legacy".to_string(),
        session_id: Some("srv-1".to_string()),
        legacy_transcript_id: Some("electron-old-99".to_string()),
        ..ThreadRecord::default()
    });

    // A thread/list refresh from the server must preserve client-side legacy_transcript_id.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 1,
        method: "thread/list".to_string(),
        result: Ok(json!({
            "threads": [{
                "id": "srv-1",
                "title": "Legacy",
                "archived": false,
                "pinned": false
            }]
        })),
    });
    assert_eq!(
        state.threads[0].legacy_transcript_id.as_deref(),
        Some("electron-old-99")
    );

    // Disconnected hydration fallback includes legacyTranscriptId in candidate_ids.
    state.dispatch(Action::Chat(ChatAction::HydrateThread("srv-1".to_string())));
    let candidates = state
        .services
        .emitted_native_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            NativeCommand::ReadLocalTranscript {
                thread_id,
                candidate_ids,
                ..
            } if thread_id == "srv-1" => Some(candidate_ids.clone()),
            _ => None,
        })
        .expect("ReadLocalTranscript command");
    assert!(candidates.contains(&"srv-1".to_string()));
    assert!(candidates.contains(&"electron-old-99".to_string()));
}

#[test]
fn failed_draft_thread_start_retains_retry_path_with_same_client_thread_id() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.landing_workspace_id = Some("ws-1".to_string());

    let attachment = TurnAttachmentInputPart::UploadedFile {
        filename: "report.pdf".to_string(),
        path: "/tmp/repo/uploads/User Uploads/report.pdf".to_string(),
        mime_type: "application/pdf".to_string(),
    };
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: None,
        text: "Analyze attached report".to_string(),
        busy_policy: ThreadBusyPolicy::Queue,
        attachments: vec![attachment.clone()],
        references: Vec::new(),
    }));

    let (start_rpc_id, draft_id) = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "thread/start" => Some((
                *request_id,
                params["clientThreadId"].as_str().unwrap().to_string(),
            )),
            _ => None,
        })
        .expect("initial thread/start rpc");

    // Simulate disconnect/timeout error on `thread/start`.
    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: start_rpc_id,
        method: "thread/start".to_string(),
        result: Err(WsRpcError {
            code: -32000,
            message: "WebSocket disconnected".to_string(),
            data: None,
        }),
    });

    let rt = state.thread_runtime_by_id.get(&draft_id).unwrap();
    assert_eq!(rt.pending_turn_count, 0);
    assert!(
        rt.feed.is_empty(),
        "failed draft must clear optimistic bubble"
    );
    let failed = rt
        .composer_submission
        .as_ref()
        .expect("retryable submission retained on draft failure");
    assert_eq!(failed.message.text, "Analyze attached report");
    assert_eq!(failed.message.attachments, vec![attachment.clone()]);
    assert!(matches!(
        failed.status,
        ComposerSubmissionStatus::Failed(ref msg) if msg == "WebSocket disconnected"
    ));

    // Clicking Retry must re-issue `thread/start` with the SAME `clientThreadId`.
    state.dispatch(Action::Chat(ChatAction::RetryComposerSubmission(
        draft_id.clone(),
    )));
    let (retry_rpc_id, retry_client_thread_id) = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "thread/start" => Some((
                *request_id,
                params["clientThreadId"].as_str().unwrap().to_string(),
            )),
            _ => None,
        })
        .expect("retried thread/start rpc");
    assert_eq!(retry_client_thread_id, draft_id);

    // Once `thread/start` succeeds, the queued initial message (with attachment) flushes.
    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: retry_rpc_id,
        method: "thread/start".to_string(),
        result: Ok(json!({ "thread": { "id": "srv-recovered" } })),
    });
    assert!(state.services.emitted_ws_commands.iter().any(|c| {
        matches!(
            c,
            WsCommand::SendRequest { method, params, .. }
                if method == "turn/start" && params["threadId"] == json!("srv-recovered")
        )
    }));
}

#[test]
fn live_tool_completion_reads_canonical_state_field_for_error_and_denied() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    let start_error = json!({
        "threadId": "th-1",
        "item": {
            "id": "tool-err-1",
            "type": "toolCall",
            "toolName": "bash",
            "state": "input-available",
            "input": { "command": "false" }
        }
    });
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/started".to_string(),
        params: start_error,
    });
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/completed".to_string(),
        params: json!({
            "threadId": "th-1",
            "item": {
                "id": "tool-err-1",
                "type": "toolCall",
                "toolName": "bash",
                "state": "output-error",
                "result": { "error": "Command exited with status 1" }
            }
        }),
    });
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/completed".to_string(),
        params: json!({
            "threadId": "th-1",
            "item": {
                "id": "tool-denied-1",
                "type": "toolCall",
                "toolName": "write",
                "state": "output-denied"
            }
        }),
    });

    let feed = &state.thread_runtime_by_id.get("th-1").unwrap().feed;
    assert!(matches!(
        &feed[0],
        FeedItem::Tool {
            id,
            status: ToolRunStatus::Failed,
            error: Some(err),
            ..
        } if id == "tool-err-1" && err == "Command exited with status 1"
    ));
    assert!(matches!(
        &feed[1],
        FeedItem::Tool {
            id,
            tool_name,
            status: ToolRunStatus::Declined,
            ..
        } if id == "tool-denied-1" && tool_name == "write"
    ));
}

#[test]
fn assistant_message_reconciliation_preserves_url_citation_annotations() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/started".to_string(),
        params: json!({
            "threadId": "th-1",
            "item": {
                "id": "msg-1",
                "type": "agentMessage",
                "text": "See docs"
            }
        }),
    });
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/completed".to_string(),
        params: json!({
            "threadId": "th-1",
            "item": {
                "id": "msg-1",
                "type": "agentMessage",
                "text": "See [Rust Docs](https://doc.rust-lang.org) and [Example](https://example.com).",
                "annotations": [
                    {
                        "type": "url_citation",
                        "url": "https://doc.rust-lang.org",
                        "title": "Rust Docs",
                        "cited_text": "ownership rules"
                    },
                    {
                        "type": "url_citation",
                        "url_citation": {
                            "url": "https://example.com",
                            "title": "Example"
                        }
                    },
                    {
                        "type": "cowork.internal",
                        "url": "https://ignored.invalid"
                    }
                ]
            }
        }),
    });

    let feed = &state.thread_runtime_by_id.get("th-1").unwrap().feed;
    let FeedItem::Message { citations, .. } = &feed[0] else {
        panic!("expected assistant message");
    };
    assert_eq!(citations.len(), 2);
    assert_eq!(citations[0].url, "https://doc.rust-lang.org");
    assert_eq!(citations[0].title.as_deref(), Some("Rust Docs"));
    assert_eq!(citations[0].snippet.as_deref(), Some("ownership rules"));
    assert_eq!(citations[1].url, "https://example.com");
    assert_eq!(citations[1].title.as_deref(), Some("Example"));
}

#[test]
fn hydrate_and_resume_reconcile_running_status_with_stale_response_guard() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/alpha", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), WsConnectionState::Connected);
    state.threads.push(ThreadRecord {
        id: "th-run".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Running elsewhere".to_string(),
        session_id: Some("th-run".to_string()),
        ..ThreadRecord::default()
    });
    state.dispatch(Action::Navigate(NavAction::OpenThread(
        "th-run".to_string(),
    )));

    // Opening an already-running thread hydrates `rt.streaming = true` from `thread.status.type`.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 101,
        method: "thread/hydrate".to_string(),
        result: Ok(json!({
            "thread": {
                "id": "th-run",
                "status": { "type": "running" },
                "lastEventSeq": 12
            },
            "coworkSnapshot": {
                "sessionId": "th-run",
                "lastEventSeq": 12,
                "feed": [
                    { "id": "u-1", "kind": "user", "content": "Run long tool" }
                ]
            }
        })),
    });
    let rt = state.thread_runtime_by_id.get("th-run").unwrap();
    assert!(rt.streaming);
    assert_eq!(rt.last_event_seq, 12);

    // Sending a follow-up while running steers instead of starting a new turn.
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-run".to_string()),
        text: "Use quick mode".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: vec![],
        references: vec![],
    }));
    assert!(
        state
            .services
            .emitted_ws_commands
            .iter()
            .any(|cmd| matches!(
                cmd,
                WsCommand::SendRequest { method, params, .. }
                    if method == "turn/steer" && params["threadId"] == "th-run"
            ))
    );

    // Live turn/completed advances last_event_seq to 15 and clears streaming.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "turn/completed".to_string(),
        params: json!({ "threadId": "th-run", "seq": 15 }),
    });
    assert!(!state.thread_runtime_by_id.get("th-run").unwrap().streaming);

    // A stale out-of-order hydrate or resume response (seq 12 < 15) must NOT flip streaming back to true.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 102,
        method: "thread/hydrate".to_string(),
        result: Ok(json!({
            "thread": {
                "id": "th-run",
                "status": { "type": "running" },
                "lastEventSeq": 12
            },
            "coworkSnapshot": {
                "sessionId": "th-run",
                "lastEventSeq": 12,
                "feed": []
            }
        })),
    });
    assert!(!state.thread_runtime_by_id.get("th-run").unwrap().streaming);

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 103,
        method: "thread/resume".to_string(),
        result: Ok(json!({
            "thread": {
                "id": "th-run",
                "status": { "type": "running" },
                "lastEventSeq": 14
            }
        })),
    });
    assert!(!state.thread_runtime_by_id.get("th-run").unwrap().streaming);

    // A fresh thread/resume response at seq 20 reconciles running status to true, then loaded clears it.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 104,
        method: "thread/resume".to_string(),
        result: Ok(json!({
            "thread": {
                "id": "th-run",
                "status": { "type": "running" },
                "lastEventSeq": 20
            }
        })),
    });
    assert!(state.thread_runtime_by_id.get("th-run").unwrap().streaming);

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 105,
        method: "thread/resume".to_string(),
        result: Ok(json!({
            "thread": {
                "id": "th-run",
                "status": { "type": "loaded" },
                "lastEventSeq": 21
            }
        })),
    });
    assert!(!state.thread_runtime_by_id.get("th-run").unwrap().streaming);
}

#[test]
fn delete_thread_response_reconciles_state_navigation_and_deletes_local_transcripts() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/alpha", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), WsConnectionState::Connected);
    state.threads.push(ThreadRecord {
        id: "th-del".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Delete me".to_string(),
        session_id: Some("sess-del".to_string()),
        legacy_transcript_id: Some("legacy-del".to_string()),
        archived: true,
        ..ThreadRecord::default()
    });
    state.archived_threads.push(ArchivedThreadSummary {
        id: "th-del".to_string(),
        workspace_id: "ws-1".to_string(),
        project_id: None,
        title: "Delete me".to_string(),
        archived_at: 10,
    });
    state.thread_runtime_by_id.insert(
        "th-del".to_string(),
        ThreadRuntime {
            hydrated: true,
            feed: vec![FeedItem::Message {
                id: "m1".to_string(),
                role: FeedMessageRole::User,
                content: "hi".to_string(),
                client_message_id: None,
                attachments: vec![],
                references: vec![],
                citations: vec![],
                streaming: false,
                timestamp_ms: 1,
            }],
            ..ThreadRuntime::default()
        },
    );
    state.dispatch(Action::Navigate(NavAction::OpenThread(
        "th-del".to_string(),
    )));
    state.persisted_active_thread_id = Some("th-del".to_string());

    state.dispatch(Action::Chat(ChatAction::DeleteThread("th-del".to_string())));
    let delete_req_id = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/session/delete" => Some(*request_id),
            _ => None,
        })
        .expect("expected cowork/session/delete RPC");

    state.services.emitted_native_commands.clear();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: delete_req_id,
        method: "cowork/session/delete".to_string(),
        result: Ok(json!({
            "event": {
                "type": "session_deleted",
                "sessionId": "ws-state-1",
                "targetSessionId": "th-del"
            }
        })),
    });

    assert!(state.threads.iter().all(|t| t.id != "th-del"));
    assert!(state.archived_threads.iter().all(|t| t.id != "th-del"));
    assert!(!state.thread_runtime_by_id.contains_key("th-del"));
    assert!(state.route().active_thread_id.is_none());
    assert!(state.persisted_active_thread_id.is_none());
    assert!(
        state
            .services
            .emitted_native_commands
            .iter()
            .any(|cmd| matches!(
                cmd,
                NativeCommand::DeleteLocalTranscripts { thread_ids }
                    if thread_ids.iter().any(|id| id == "th-del")
                        && thread_ids.iter().any(|id| id == "sess-del")
                        && thread_ids.iter().any(|id| id == "legacy-del")
            )),
        "expected DeleteLocalTranscripts for all cached transcript IDs"
    );
    assert!(
        state
            .services
            .emitted_native_commands
            .iter()
            .any(|cmd| matches!(cmd, NativeCommand::SavePersistedState(_))),
        "expected persisted state update after thread deletion"
    );
}

#[test]
fn a_project_added_to_a_fresh_profile_does_not_turn_backups_on() {
    // Nothing has enabled backups, and the first project's server has not reported its
    // configuration yet, so a second project has no opt-in to inherit.
    let mut state = AppState::default();
    state.desktop_settings.per_workspace_settings = false;
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-first", "First", "/tmp/first", 1));
    state.active_workspace_id = Some("ws-first".to_string());

    state.dispatch(Action::Native(NativeAction::AddWorkspace {
        path: std::path::PathBuf::from("/tmp/second"),
        name: Some("Second".to_string()),
    }));
    let added = state
        .workspaces
        .iter()
        .find(|w| w.path == "/tmp/second")
        .expect("added workspace");
    assert!(!added.default_backups_enabled);
}

#[test]
fn adding_workspace_and_quick_chat_inherit_shared_defaults() {
    let mut state = AppState::default();
    state.desktop_settings.per_workspace_settings = false;
    let mut source = WorkspaceRecord::new("ws-src", "Source", "/tmp/src", 1);
    source.default_provider = Some("anthropic".to_string());
    source.default_model = Some("claude-sonnet-4-6".to_string());
    source.default_preferred_child_model = Some("claude-haiku-4-5".to_string());
    source.default_child_model_routing_mode = Some("allowlist".to_string());
    source.default_preferred_child_model_ref = Some("anthropic:claude-haiku-4-5".to_string());
    source.default_allowed_child_model_refs = vec!["anthropic:claude-haiku-4-5".to_string()];
    source.default_enable_mcp = false;
    source.default_backups_enabled = false;
    source.yolo = true;
    source.user_name = Some("Ada".to_string());
    source.defaults = json!({ "provider": "anthropic", "model": "claude-sonnet-4-6" });
    state.workspaces.push(source);
    state.active_workspace_id = Some("ws-src".to_string());

    state.dispatch(Action::Native(NativeAction::AddWorkspace {
        path: std::path::PathBuf::from("/tmp/new-folder"),
        name: Some("New Folder".to_string()),
    }));
    let added = state
        .workspaces
        .iter()
        .find(|w| w.path == "/tmp/new-folder")
        .expect("added workspace");
    assert_eq!(added.default_provider.as_deref(), Some("anthropic"));
    assert_eq!(added.default_model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(
        added.default_preferred_child_model.as_deref(),
        Some("claude-haiku-4-5")
    );
    assert_eq!(
        added.default_child_model_routing_mode.as_deref(),
        Some("allowlist")
    );
    assert_eq!(
        added.default_preferred_child_model_ref.as_deref(),
        Some("anthropic:claude-haiku-4-5")
    );
    assert_eq!(
        added.default_allowed_child_model_refs,
        vec!["anthropic:claude-haiku-4-5".to_string()]
    );
    assert!(!added.default_enable_mcp);
    assert!(!added.default_backups_enabled);
    assert!(added.yolo);
    assert_eq!(added.user_name.as_deref(), Some("Ada"));

    let qc_id = state.ensure_or_create_quick_chat_workspace();
    let qc = state
        .workspaces
        .iter()
        .find(|w| w.id == qc_id)
        .expect("quick chat workspace");
    assert!(qc.one_off_chat);
    assert_eq!(qc.default_provider.as_deref(), Some("anthropic"));
    assert_eq!(qc.default_model.as_deref(), Some("claude-sonnet-4-6"));
    assert!(!qc.default_enable_mcp);
    assert!(qc.yolo);
}

#[test]
fn archived_chat_retention_deletes_only_what_a_fresh_list_still_shows_as_expired() {
    let mut state = AppState::default();
    let now_ms: i64 = 1_750_000_000_000;
    state.now_secs = 1_750_000_000.0;
    let expired_ts = now_ms - 40 * 86_400_000;
    let recent_ts = now_ms - 5 * 86_400_000;
    let archived = |id: &str, archived_at: i64| ThreadRecord {
        id: id.to_string(),
        workspace_id: "ws-1".to_string(),
        title: id.to_string(),
        archived: true,
        archived_at: Some(archived_at),
        updated_at: archived_at,
        created_at: archived_at,
        ..ThreadRecord::default()
    };
    state.apply_store_event(StoreEvent::NativeReady {
        persisted: Box::new(PersistedDesktopState {
            settings: DesktopSettings {
                archived_chats_auto_delete_days: 30,
                ..DesktopSettings::default()
            },
            workspaces: vec![WorkspaceRecord::new("ws-1", "Alpha", "/tmp/alpha", 1)],
            workspace_order: vec!["ws-1".to_string()],
            threads: vec![
                archived("th-expired", expired_ts),
                archived("th-restored", expired_ts),
                archived("th-recent", recent_ts),
            ],
            active_workspace_id: Some("ws-1".to_string()),
            ..PersistedDesktopState::default()
        }),
        is_packaged: false,
        system_dark: None,
    });
    let deletes = |state: &AppState| -> Vec<(u64, Value)> {
        state
            .services
            .emitted_ws_commands
            .iter()
            .filter_map(|cmd| match cmd {
                WsCommand::SendRequest {
                    method,
                    request_id,
                    params,
                    ..
                } if method == "cowork/session/delete" => Some((*request_id, params.clone())),
                _ => None,
            })
            .collect()
    };
    // The saved copy can be stale, so nothing is deleted before the server lists its chats.
    assert_eq!(state.threads.len(), 3);
    assert!(deletes(&state).is_empty());

    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), WsConnectionState::Connected);
    let listed = |id: &str, archived_at: Option<&str>| {
        json!({
            "id": id,
            "title": id,
            "archived": archived_at.is_some(),
            "archivedAt": archived_at,
            "createdAt": "2025-01-01T00:00:00.000Z",
            "updatedAt": "2025-01-01T00:00:00.000Z",
        })
    };
    let expired_at = "2025-05-06T15:06:40.123Z";
    let threads = vec![
        listed("th-expired", Some(expired_at)),
        listed("th-restored", None),
        listed("th-recent", Some("2025-06-10T15:06:40.000Z")),
    ];
    state.apply_ws_response(
        "ws-1",
        900,
        "thread/list",
        Ok(json!({ "threads": threads })),
    );
    let sent = deletes(&state);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["targetSessionId"], "th-expired");
    // The server checks this against its own value, unchanged.
    assert_eq!(sent[0].1["ifArchivedAt"], expired_at);
    // The chat stays until the server confirms.
    assert!(state.threads.iter().any(|t| t.id == "th-expired"));

    state.apply_ws_response("ws-1", sent[0].0, "cowork/session/delete", Ok(json!({})));
    assert!(state.threads.iter().all(|t| t.id != "th-expired"));
    assert!(state.archived_threads.iter().all(|t| t.id != "th-expired"));
    assert_eq!(state.threads.len(), 2);

    // A shorter period reads the list again instead of trusting the copy here.
    state.services.emitted_ws_commands.clear();
    let mut tighter = state.desktop_settings.clone();
    tighter.archived_chats_auto_delete_days = 3;
    state.dispatch(Action::Settings(SettingsAction::UpdateDesktopSettings(
        tighter,
    )));
    assert!(deletes(&state).is_empty());
    assert!(state.services.emitted_ws_commands.iter().any(
        |cmd| matches!(cmd, WsCommand::SendRequest { method, .. } if method == "thread/list")
    ));
}

#[test]
fn legacy_transcript_preserves_repeated_prompts_without_client_message_ids() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/alpha", 1));
    state.threads.push(ThreadRecord {
        id: "th-legacy".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Legacy".to_string(),
        ..ThreadRecord::default()
    });

    let entries = vec![
        TranscriptLogEntry {
            ts: "2026-01-01T00:00:01Z".to_string(),
            thread_id: "th-legacy".to_string(),
            direction: "client".to_string(),
            payload: json!({ "type": "user_message", "text": "continue" }),
        },
        TranscriptLogEntry {
            ts: "2026-01-01T00:00:02Z".to_string(),
            thread_id: "th-legacy".to_string(),
            direction: "server".to_string(),
            payload: json!({ "type": "assistant_message", "text": "step 1 done" }),
        },
        TranscriptLogEntry {
            ts: "2026-01-01T00:00:03Z".to_string(),
            thread_id: "th-legacy".to_string(),
            direction: "client".to_string(),
            payload: json!({ "type": "user_message", "text": "continue" }),
        },
        TranscriptLogEntry {
            ts: "2026-01-01T00:00:04Z".to_string(),
            thread_id: "th-legacy".to_string(),
            direction: "client".to_string(),
            payload: json!({
                "type": "user_message",
                "text": "with id",
                "clientMessageId": "cid-1"
            }),
        },
        TranscriptLogEntry {
            ts: "2026-01-01T00:00:05Z".to_string(),
            thread_id: "th-legacy".to_string(),
            direction: "client".to_string(),
            payload: json!({
                "type": "user_message",
                "text": "with id",
                "clientMessageId": "cid-1"
            }),
        },
    ];

    state
        .pending_local_transcript_request_by_thread
        .insert("th-legacy".to_string(), "req-legacy".to_string());
    state.apply_store_event(StoreEvent::LocalTranscriptLoaded {
        request_id: "req-legacy".to_string(),
        thread_id: "th-legacy".to_string(),
        result: Ok(entries),
    });

    let rt = state
        .thread_runtime_by_id
        .get("th-legacy")
        .expect("hydrated runtime");
    let user_texts: Vec<&str> = rt
        .feed
        .iter()
        .filter_map(|item| match item {
            FeedItem::Message {
                role: FeedMessageRole::User,
                content,
                ..
            } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(user_texts, vec!["continue", "continue", "with id"]);
}

#[test]
fn replay_local_transcript_deduplicates_projected_user_items_and_client_entries() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/a", 1));
    state.threads.push(ThreadRecord {
        id: "th-steer".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Steer replay".to_string(),
        ..ThreadRecord::default()
    });

    let entries = vec![
        // Case 1: projected `item/started` with `clientMessageId` followed by client
        // `user_message` emitted when the accepted steer was consumed.
        TranscriptLogEntry {
            ts: "2026-01-01T00:00:01Z".to_string(),
            thread_id: "th-steer".to_string(),
            direction: "server".to_string(),
            payload: json!({
                "method": "item/started",
                "params": {
                    "threadId": "th-steer",
                    "item": {
                        "id": "item-user-1",
                        "type": "userMessage",
                        "clientMessageId": "steer-cid-1",
                        "content": [{ "type": "text", "text": "Switch to strict mode" }]
                    }
                }
            }),
        },
        TranscriptLogEntry {
            ts: "2026-01-01T00:00:01Z".to_string(),
            thread_id: "th-steer".to_string(),
            direction: "client".to_string(),
            payload: json!({
                "type": "user_message",
                "text": "Switch to strict mode",
                "clientMessageId": "steer-cid-1"
            }),
        },
        // Case 2: projected `item/started` without `clientMessageId` immediately followed
        // by client `user_message` carrying the steer's `clientMessageId`.
        TranscriptLogEntry {
            ts: "2026-01-01T00:00:02Z".to_string(),
            thread_id: "th-steer".to_string(),
            direction: "server".to_string(),
            payload: json!({
                "method": "item/started",
                "params": {
                    "threadId": "th-steer",
                    "item": {
                        "id": "item-user-2",
                        "type": "userMessage",
                        "content": [{ "type": "text", "text": "Focus on tests" }]
                    }
                }
            }),
        },
        TranscriptLogEntry {
            ts: "2026-01-01T00:00:02Z".to_string(),
            thread_id: "th-steer".to_string(),
            direction: "client".to_string(),
            payload: json!({
                "type": "user_message",
                "text": "Focus on tests",
                "clientMessageId": "steer-cid-2"
            }),
        },
        // Case 3: client `user_message` before projected `item/started` with matching ID.
        TranscriptLogEntry {
            ts: "2026-01-01T00:00:03Z".to_string(),
            thread_id: "th-steer".to_string(),
            direction: "client".to_string(),
            payload: json!({
                "type": "user_message",
                "text": "Normal follow-up",
                "clientMessageId": "msg-cid-3"
            }),
        },
        TranscriptLogEntry {
            ts: "2026-01-01T00:00:03Z".to_string(),
            thread_id: "th-steer".to_string(),
            direction: "server".to_string(),
            payload: json!({
                "method": "item/started",
                "params": {
                    "threadId": "th-steer",
                    "item": {
                        "id": "item-user-3",
                        "type": "userMessage",
                        "clientMessageId": "msg-cid-3",
                        "content": [{ "type": "text", "text": "Normal follow-up" }]
                    }
                }
            }),
        },
    ];

    state
        .pending_local_transcript_request_by_thread
        .insert("th-steer".to_string(), "req-steer".to_string());
    state.apply_store_event(StoreEvent::LocalTranscriptLoaded {
        request_id: "req-steer".to_string(),
        thread_id: "th-steer".to_string(),
        result: Ok(entries),
    });

    let rt = state
        .thread_runtime_by_id
        .get("th-steer")
        .expect("hydrated runtime");
    let user_texts: Vec<&str> = rt
        .feed
        .iter()
        .filter_map(|item| match item {
            FeedItem::Message {
                role: FeedMessageRole::User,
                content,
                ..
            } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        user_texts,
        vec![
            "Switch to strict mode",
            "Focus on tests",
            "Normal follow-up"
        ]
    );
}

#[test]
fn transcript_logs_approvals_skips_streaming_and_deduplicates_tool_args() {
    let mut state = AppState::default();
    let big_args = json!({"command": "python3 - <<'EOF'\nprint(1)\nEOF"});
    for (tc_state, result) in [
        ("input-streaming", None),
        ("input-available", None),
        ("output-available", Some(json!({"exitCode": 0}))),
    ] {
        let mut item = json!({
            "id": "tc-1",
            "type": "toolCall",
            "toolName": "bash",
            "state": tc_state,
            "args": big_args.clone(),
        });
        if let Some(res) = result {
            item["result"] = res;
        }
        state.emit_server_transcript_notification(
            "item/completed",
            &json!({"threadId": "th-dedup", "item": item}),
        );
    }
    state.emit_server_transcript_request(
        "th-dedup",
        &JsonRpcLiteId::String("req-1".to_string()),
        "item/commandExecution/requestApproval",
        &json!({"threadId": "th-dedup", "itemId": "tc-1", "reason": "requires_manual_review"}),
    );
    state.emit_client_transcript_approval_response(
        "th-dedup",
        &JsonRpcLiteId::String("req-1".to_string()),
        Some("tc-1"),
        &json!({"approved": true}),
    );

    let logged: Vec<TranscriptLogEntry> =
        std::mem::take(&mut state.services.emitted_native_commands)
            .into_iter()
            .filter_map(|cmd| match cmd {
                NativeCommand::AppendTranscriptEvent(entry) => Some(entry),
                _ => None,
            })
            .collect();
    assert_eq!(
        logged.len(),
        4,
        "expected input-available, output-available, request, response"
    );
    assert_eq!(
        logged[0].payload["params"]["item"]["state"],
        "input-available"
    );
    assert_eq!(logged[0].payload["params"]["item"]["args"], big_args);
    assert_eq!(
        logged[1].payload["params"]["item"]["state"],
        "output-available"
    );
    assert!(logged[1].payload["params"]["item"].get("args").is_none());
    assert_eq!(logged[2].payload["type"], "approval_requested");
    assert_eq!(logged[3].payload["type"], "approval_responded");

    // Replaying preserves args from input-available and does not resurrect approval prompts.
    let mut replayed = AppState::default();
    replayed.replay_local_transcript("th-dedup", logged);
    let rt = &replayed.thread_runtime_by_id["th-dedup"];
    assert!(rt.pending_interactions.is_empty());
    let tool = rt.feed.iter().find_map(|f| match f {
        FeedItem::Tool { id, input, .. } if id == "tc-1" => Some(input.clone()),
        _ => None,
    });
    assert_eq!(tool, Some(big_args));
}
