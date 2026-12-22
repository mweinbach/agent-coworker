use super::super::*;

fn test_provider_summary(id: &str, configured: bool, model_id: &str) -> ProviderSummary {
    ProviderSummary {
        id: id.to_string(),
        name: id.to_string(),
        configured,
        models: vec![ProviderModelSummary {
            id: model_id.to_string(),
            name: model_id.to_string(),
            enabled: true,
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// A stored pick naming a provider the catalog reports as unusable (disconnected, credentials
/// removed) must not win, or the creation preflight aims at a provider that cannot start a
/// chat. While the catalog has not loaded there is nothing to check against, so the pick
/// stands; a sent thread always keeps the model that produced its history.
#[test]
fn a_draft_naming_a_disconnected_provider_falls_back_to_a_connected_one() {
    let mut state = AppState::default();
    let draft = ComposerDraft {
        provider: Some("opencode-go".to_string()),
        model: Some("glm-5.1".to_string()),
        ..Default::default()
    };

    assert_eq!(
        state.resolve_submission_model(None, Some(&draft), None),
        Some(("opencode-go".to_string(), "glm-5.1".to_string()))
    );

    state.provider_catalog = vec![
        test_provider_summary("opencode-go", false, "glm-5.1"),
        test_provider_summary("google", true, "gemini-4-neon"),
    ];
    assert_eq!(
        state.resolve_submission_model(None, Some(&draft), None),
        Some(("google".to_string(), "gemini-4-neon".to_string()))
    );

    let sent_thread = ThreadRecord {
        id: "t1".to_string(),
        workspace_id: "w1".to_string(),
        provider: Some("opencode-go".to_string()),
        model: Some("glm-5.1".to_string()),
        draft: false,
        ..Default::default()
    };
    assert_eq!(
        state.resolve_submission_model(Some(&sent_thread), None, None),
        Some(("opencode-go".to_string(), "glm-5.1".to_string()))
    );
}

#[test]
fn purging_a_disconnected_provider_clears_drafts_defaults_and_unsent_threads() {
    let mut state = AppState::default();
    state.composer_drafts.insert(
        "new:oneOff".to_string(),
        ComposerDraft {
            text: "keep me".to_string(),
            provider: Some("opencode-go".to_string()),
            model: Some("glm-5.1".to_string()),
            ..Default::default()
        },
    );
    state.composer_drafts.insert(
        "thread:t1".to_string(),
        ComposerDraft {
            provider: Some("google".to_string()),
            model: Some("gemini-4-neon".to_string()),
            ..Default::default()
        },
    );

    let mut ws = WorkspaceRecord::new("w1", "Workspace", "/tmp/w1", 0);
    ws.default_provider = Some("opencode-go".to_string());
    ws.default_model = Some("glm-5.1".to_string());
    ws.default_preferred_child_model = Some("glm-5.1".to_string());
    ws.default_preferred_child_model_ref = Some("opencode-go:glm-5.1".to_string());
    ws.default_allowed_child_model_refs = vec![
        "opencode-go:glm-5.1".to_string(),
        "google:gemini-4-neon".to_string(),
    ];
    ws.provider_options = Some(json!({
        "opencode-go": { "reasoningEffort": "high" },
        "google": { "thinkingConfig": { "thinkingLevel": "medium" } }
    }));
    ws.defaults = json!({
        "provider": "opencode-go",
        "model": "glm-5.1",
        "memoryGenerationModel": "opencode-go:glm-5.1",
        "skillImprovementModel": "google:gemini-4-neon",
        "allowedChildModelRefs": ["opencode-go:glm-5.1", "google:gemini-4-neon"],
        "providerOptions": { "opencode-go": { "reasoningEffort": "high" } }
    });
    state.workspaces.push(ws);

    state.threads.push(ThreadRecord {
        id: "draft-thread".to_string(),
        workspace_id: "w1".to_string(),
        draft: true,
        provider: Some("opencode-go".to_string()),
        model: Some("glm-5.1".to_string()),
        ..Default::default()
    });
    state.threads.push(ThreadRecord {
        id: "sent-thread".to_string(),
        workspace_id: "w1".to_string(),
        provider: Some("opencode-go".to_string()),
        model: Some("glm-5.1".to_string()),
        ..Default::default()
    });
    state
        .default_model_by_provider
        .insert("opencode-go".to_string(), "glm-5.1".to_string());

    assert!(state.purge_provider_references("opencode-go"));

    let landing = &state.composer_drafts["new:oneOff"];
    assert_eq!(landing.text, "keep me");
    assert!(landing.provider.is_none());
    assert!(landing.model.is_none());
    assert_eq!(
        state.composer_drafts["thread:t1"].provider.as_deref(),
        Some("google")
    );

    let ws = &state.workspaces[0];
    assert!(ws.default_provider.is_none());
    assert!(ws.default_model.is_none());
    assert!(ws.default_preferred_child_model.is_none());
    assert!(ws.default_preferred_child_model_ref.is_none());
    assert_eq!(
        ws.default_allowed_child_model_refs,
        vec!["google:gemini-4-neon".to_string()]
    );
    assert!(
        ws.provider_options
            .as_ref()
            .and_then(Value::as_object)
            .is_some_and(|sections| !sections.contains_key("opencode-go"))
    );
    let defaults = ws.defaults.as_object().expect("defaults object");
    assert!(!defaults.contains_key("provider"));
    assert!(!defaults.contains_key("model"));
    assert!(!defaults.contains_key("memoryGenerationModel"));
    assert_eq!(
        defaults["skillImprovementModel"],
        json!("google:gemini-4-neon")
    );
    assert_eq!(
        defaults["allowedChildModelRefs"],
        json!(["google:gemini-4-neon"])
    );
    assert!(defaults["providerOptions"].get("opencode-go").is_none());

    let draft_thread = state
        .threads
        .iter()
        .find(|t| t.id == "draft-thread")
        .expect("draft thread");
    assert!(draft_thread.provider.is_none());
    assert!(draft_thread.model.is_none());
    let sent_thread = state
        .threads
        .iter()
        .find(|t| t.id == "sent-thread")
        .expect("sent thread");
    assert_eq!(sent_thread.provider.as_deref(), Some("opencode-go"));

    assert!(!state.default_model_by_provider.contains_key("opencode-go"));
    assert!(!state.purge_provider_references("opencode-go"));
}

#[test]
fn opening_models_settings_without_workspaces_provisions_quick_chat_workspace() {
    let mut state = AppState::default();
    assert!(state.resolve_management_workspace_id().is_none());

    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Models,
    ))));

    assert_eq!(state.workspaces.len(), 1);
    assert!(state.workspaces[0].one_off_chat);
    let ws_id = state.workspaces[0].id.clone();
    assert_eq!(
        state.resolve_management_workspace_id(),
        Some(ws_id.as_str())
    );
    assert!(
        state
            .services
            .emitted_native_commands
            .iter()
            .any(|cmd| matches!(
                cmd,
                NativeCommand::StartWorkspaceServer { workspace_id, .. } if *workspace_id == ws_id
            ))
    );

    // Re-entering the page reuses the provisioned workspace.
    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Usage,
    ))));
    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Providers,
    ))));
    assert_eq!(state.workspaces.len(), 1);
}

#[test]
fn models_refresh_waits_for_initialization_and_coalesces_during_startup() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws", "Demo", "/tmp/demo", 1));
    state.active_workspace_id = Some("ws".into());
    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Models,
    ))));
    let refresh = |state: &mut AppState| {
        state.dispatch(Action::Settings(SettingsAction::RefreshProviderCatalog {
            workspace_id: "ws".into(),
        }))
    };
    refresh(&mut state);
    refresh(&mut state);
    let starts = state.services.emitted_native_commands.iter().filter(|cmd| {
        matches!(cmd, NativeCommand::StartWorkspaceServer { workspace_id, .. } if workspace_id == "ws")
    });
    assert_eq!(starts.count(), 1);
    let listening = || StoreEvent::ServerListening {
        workspace_id: "ws".into(),
        ws_url: "ws://localhost:1/ws".into(),
        browser_access_token: None,
        port: 1,
    };
    state.apply_store_event(listening());
    state.apply_store_event(listening());
    refresh(&mut state);
    assert_eq!(
        state
            .services
            .emitted_ws_commands
            .iter()
            .filter(|cmd| matches!(cmd, WsCommand::ConnectWorkspace { .. }))
            .count(),
        1
    );
    let provider_reads = |state: &AppState| {
        state
            .services
            .emitted_ws_commands
            .iter()
            .filter_map(|cmd| match cmd {
                WsCommand::SendRequest { method, params, .. }
                    if method.starts_with("cowork/provider/") =>
                {
                    Some((method.clone(), params.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(provider_reads(&state).is_empty());
    state.apply_store_event(StoreEvent::WsStateChanged {
        workspace_id: "ws".into(),
        epoch: 1,
        state: WsConnectionState::Connected,
    });
    let result: InitializeResult = serde_json::from_value(json!({
        "protocolVersion": "1",
        "serverInfo": { "name": "cowork-server" },
        "capabilities": { "experimentalApi": true },
        "transport": { "type": "websocket", "protocolMode": "jsonrpc-lite" }
    }))
    .unwrap();
    let init = || StoreEvent::WsInitialized {
        workspace_id: "ws".into(),
        epoch: 1,
        result: Box::new(result.clone()),
    };
    state.apply_store_event(init());
    let reads = provider_reads(&state);
    assert_eq!(reads.len(), 3);
    assert_eq!(reads[0].0, "cowork/provider/catalog/read");
    assert_eq!(reads[0].1["refresh"], true);
    assert!(
        reads
            .iter()
            .any(|(method, _)| method == "cowork/provider/authMethods/read")
    );
    assert!(
        reads
            .iter()
            .any(|(method, _)| method == "cowork/provider/status/refresh")
    );
    state.apply_store_event(init());
    assert_eq!(provider_reads(&state)[3].1["refresh"], false);
}

#[test]
fn provider_errors_survive_unrelated_success_and_clear_on_retry() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws", "Demo", "/tmp/demo", 1));
    let save = "cowork/provider/auth/setApiKey";
    let load = "cowork/provider/catalog/read";
    let disconnected = || {
        Err(WsRpcError {
            code: WsRpcError::DISCONNECTED,
            message: "WebSocket not connected".into(),
            data: None,
        })
    };
    state.apply_ws_response("ws", 1, load, disconnected());
    assert!(
        state.workspace_runtime_by_id["ws"]
            .provider_errors
            .is_empty()
    );
    state.apply_ws_response(
        "ws",
        7,
        load,
        Err(WsRpcError {
            code: cowork_protocol::error_codes::SERVER_OVERLOADED.into(),
            message: "Busy".into(),
            data: None,
        }),
    );
    assert_eq!(
        state.workspace_runtime_by_id["ws"].provider_errors[load],
        "Busy"
    );
    state.apply_ws_response("ws", 2, save, disconnected());
    assert!(state.workspace_runtime_by_id["ws"].provider_errors[save].contains("trying again"));
    state.apply_ws_response(
        "ws",
        3,
        save,
        Ok(json!({"event":{"ok":false,"message":"Key rejected"}})),
    );
    state.apply_ws_response("other", 4, save, Ok(json!({"ok":true})));
    state.apply_ws_response("ws", 5, load, Ok(json!({})));
    assert_eq!(
        state.workspace_runtime_by_id["ws"].provider_errors[save],
        "Key rejected"
    );
    assert!(
        state
            .toasts
            .iter()
            .all(|t| t.tone != NotificationTone::Error)
    );
    state.apply_ws_response("ws", 6, save, Ok(json!({"ok":true})));
    assert!(
        state.workspace_runtime_by_id["ws"]
            .provider_errors
            .is_empty()
    );
}

#[test]
fn dispatch_navigation_and_theme_transitions() {
    let mut state = AppState::default();
    assert_eq!(state.route().view, ViewId::Chat);

    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Providers,
    ))));
    assert_eq!(state.route().view, ViewId::Settings);
    assert_eq!(state.route().settings_page, SettingsPageId::Models);
    assert!(state.nav.can_go_back());

    state.dispatch(Action::Navigate(NavAction::GoBack));
    assert_eq!(state.route().view, ViewId::Chat);

    state.dispatch(Action::Shell(ShellAction::SetTheme(ThemePreference::Dark)));
    assert_eq!(state.desktop_settings.theme, ThemePreference::Dark);
    assert!(!state.services.emitted_native_commands.is_empty());

    state.services.emitted_native_commands.clear();
    state.dispatch(Action::Settings(SettingsAction::SetAccentPalette(
        AccentPalette::OchreAmber,
    )));
    assert_eq!(
        state.desktop_settings.accent_palette,
        AccentPalette::OchreAmber
    );
    assert!(!state.services.emitted_native_commands.is_empty());

    let mut legacy_json =
        serde_json::to_value(DesktopSettings::default()).expect("serialize DesktopSettings");
    legacy_json
        .as_object_mut()
        .expect("object")
        .remove("accentPalette");
    let legacy: DesktopSettings = serde_json::from_value(legacy_json)
        .expect("legacy DesktopSettings without accentPalette must deserialize");
    assert_eq!(legacy.accent_palette, AccentPalette::default());
}

#[test]
fn pending_thread_message_queue_preserves_attachments_references_and_fifo_prepend() {
    let mut state = AppState::default();
    let att = vec![TurnAttachmentInputPart::InlineFile {
        filename: "first.txt".to_string(),
        content_base64: "Zmlyc3Q=".to_string(),
        mime_type: "text/plain".to_string(),
    }];
    let refs = vec![TurnReference {
        kind: "skill".to_string(),
        name: "review".to_string(),
    }];
    state.queue_pending_thread_message(
        "local",
        PendingThreadMessage {
            text: " text only ".to_string(),
            ..Default::default()
        },
        false,
    );
    state.queue_pending_thread_message(
        "local",
        PendingThreadMessage {
            text: " ".to_string(),
            attachments: att.clone(),
            references: refs.clone(),
            client_message_id: Some("client-1".to_string()),
            draft_submission: None,
        },
        false,
    );
    state.queue_pending_thread_message(
        "local",
        PendingThreadMessage {
            text: "last".to_string(),
            ..Default::default()
        },
        false,
    );

    assert_eq!(
        state.shift_pending_thread_message("local").unwrap().text,
        "text only"
    );
    let second = state.shift_pending_thread_message("local").unwrap();
    assert_eq!(second.text, "");
    assert_eq!(second.attachments, att);
    assert_eq!(second.references, refs);
    assert_eq!(second.client_message_id.as_deref(), Some("client-1"));

    // Prepend failed item back to front without disturbing "last".
    state.queue_pending_thread_message("local", second, true);
    assert_eq!(
        state
            .shift_pending_thread_message("local")
            .unwrap()
            .client_message_id
            .as_deref(),
        Some("client-1")
    );
    assert_eq!(
        state.shift_pending_thread_message("local").unwrap().text,
        "last"
    );
    assert!(state.shift_pending_thread_message("local").is_none());
    assert!(!state.pending_thread_messages.contains_key("local"));
}

#[test]
fn pending_queue_ignores_empty_or_reference_only_and_rekey_preserves_destination() {
    let mut state = AppState::default();
    state.queue_pending_thread_message(
        "thread-1",
        PendingThreadMessage {
            text: "   ".to_string(),
            attachments: Vec::new(),
            references: vec![TurnReference {
                kind: "skill".to_string(),
                name: "review".to_string(),
            }],
            ..Default::default()
        },
        false,
    );
    assert!(!state.pending_thread_messages.contains_key("thread-1"));

    state.queue_pending_thread_message(
        "local",
        PendingThreadMessage {
            text: "local".to_string(),
            ..Default::default()
        },
        false,
    );
    state.queue_pending_thread_message(
        "server",
        PendingThreadMessage {
            text: "server".to_string(),
            ..Default::default()
        },
        false,
    );
    state.rekey_thread_runtime_maps("local", "server");
    assert!(!state.pending_thread_messages.contains_key("local"));
    assert_eq!(
        state.shift_pending_thread_message("server").unwrap().text,
        "server"
    );
    assert!(state.shift_pending_thread_message("server").is_none());
}

#[test]
fn thread_event_reducer_handles_streaming_deltas_dedup_tools_and_snapshot_seq() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Test".to_string(),
        ..Default::default()
    });
    state.dispatch(Action::Navigate(NavAction::OpenThread("th-1".to_string())));

    // User sends message -> assigns clientMessageId and sends `turn/start`.
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".to_string()),
        text: "Hello agent".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    let turn_cmd = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. } if method == "turn/start" => {
                Some(params.clone())
            }
            _ => None,
        })
        .expect("expected turn/start request");
    serde_json::from_value::<TurnStartParams>(turn_cmd.clone())
        .expect("turn/start params must match cowork-protocol schema");
    let cid = turn_cmd["clientMessageId"].as_str().unwrap().to_string();

    // Turn starts and echoes userMessage with clientMessageId (deduplicating optimistic item).
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "turn/started".to_string(),
        params: json!({ "threadId": "th-1", "turnId": "t-1", "seq": 5 }),
    });
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/started".to_string(),
        params: json!({
            "threadId": "th-1",
            "seq": 6,
            "item": {
                "id": "usr-srv-1",
                "type": "userMessage",
                "clientMessageId": cid,
                "text": "Hello agent"
            }
        }),
    });
    assert_eq!(state.active_thread_runtime().unwrap().feed.len(), 1);

    // Reasoning + assistant message deltas + tool execution preserving declined terminal status.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/started".to_string(),
        params: json!({
            "threadId": "th-1",
            "item": { "id": "reason-1", "type": "reasoning", "text": "" }
        }),
    });
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/reasoning/delta".to_string(),
        params: json!({ "threadId": "th-1", "itemId": "reason-1", "delta": "Thinking..." }),
    });
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/agentMessage/delta".to_string(),
        params: json!({ "threadId": "th-1", "itemId": "asst-1", "delta": "Hi " }),
    });
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/agentMessage/delta".to_string(),
        params: json!({ "threadId": "th-1", "itemId": "asst-1", "delta": "there!" }),
    });
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/started".to_string(),
        params: json!({
            "threadId": "th-1",
            "item": { "id": "tool-1", "type": "commandExecution", "tool": "bash", "status": "declined" }
        }),
    });
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/completed".to_string(),
        params: json!({
            "threadId": "th-1",
            "item": { "id": "tool-1", "type": "commandExecution", "status": "completed" }
        }),
    });

    // Stale snapshot (seq 4 < 6) must NOT wipe live streamed feed!
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 99,
        method: "thread/hydrate".to_string(),
        result: Ok(json!({
            "coworkSnapshot": {
                "sessionId": "th-1",
                "lastEventSeq": 4,
                "feed": []
            }
        })),
    });

    let rt = state.active_thread_runtime().unwrap();
    assert_eq!(rt.feed.len(), 4);
    assert!(matches!(
        &rt.feed[2],
        FeedItem::Message { content, .. } if content == "Hi there!"
    ));
    assert!(matches!(
        &rt.feed[3],
        FeedItem::Tool {
            status: ToolRunStatus::Declined,
            ..
        }
    ));

    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "turn/completed".to_string(),
        params: json!({ "threadId": "th-1", "turnId": "t-1", "status": "completed" }),
    });
    assert!(!state.active_thread_runtime().unwrap().streaming);
}

#[test]
fn approval_routing_and_draft_persistence_exclusion() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "draft-1".to_string(),
        workspace_id: "ws-1".to_string(),
        draft: true,
        ..Default::default()
    });
    state.threads.push(ThreadRecord {
        id: "task-thread".to_string(),
        workspace_id: "ws-1".to_string(),
        source_task_id: Some("task-1".to_string()),
        ..Default::default()
    });
    state.threads.push(ThreadRecord {
        id: "real-thread".to_string(),
        workspace_id: "ws-1".to_string(),
        ..Default::default()
    });
    let persisted = state.persistable_threads();
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].id, "real-thread");

    state.apply_store_event(StoreEvent::WsServerRequest {
        workspace_id: "ws-1".to_string(),
        id: JsonRpcLiteId::String("req-fs".to_string()),
        method: "item/commandExecution/requestApproval".to_string(),
        params: json!({
            "threadId": "real-thread",
            "itemId": "it-1",
            "category": "filesystem",
            "path": "/tmp/a.txt",
            "reason": "requires_manual_review"
        }),
    });
    let interactions = &state
        .thread_runtime_by_id
        .get("real-thread")
        .unwrap()
        .pending_interactions;
    assert!(matches!(
        &interactions[0],
        ChatInteraction::FileChangeApproval { .. }
    ));
}

#[test]
fn rejected_thread_model_change_restores_thread_composer_and_reasoning_effort() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        provider: Some("openai".to_string()),
        model: Some("gpt-5".to_string()),
        reasoning_effort: Some("medium".to_string()),
        ..Default::default()
    });
    state
        .composer_drafts
        .entry("th-1".to_string())
        .or_default()
        .provider = Some("openai".to_string());
    let draft = state.composer_drafts.get_mut("th-1").unwrap();
    draft.model = Some("gpt-5".to_string());
    draft.reasoning_effort = Some(ReasoningEffortValue::Medium);

    state.dispatch(Action::Chat(ChatAction::SetComposerDraftModel {
        key: "th-1".to_string(),
        provider: "anthropic".to_string(),
        model: "claude-opus-4-6".to_string(),
    }));
    state.dispatch(Action::Chat(ChatAction::SetThreadModel {
        thread_id: "th-1".to_string(),
        provider: "anthropic".to_string(),
        model: "claude-opus-4-6".to_string(),
        rollback: Some(ComposerModelRollbackSnapshot {
            key: "th-1".to_string(),
            provider: Some("openai".to_string()),
            model: Some("gpt-5".to_string()),
            reasoning_effort: Some(ReasoningEffortValue::Medium),
        }),
    }));
    let request_id = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                method, request_id, ..
            } if method == "cowork/session/model/set" => Some(*request_id),
            _ => None,
        })
        .expect("model/set request");
    assert_eq!(state.threads[0].model.as_deref(), Some("claude-opus-4-6"));

    state.apply_ws_response(
        "ws-1",
        request_id,
        "cowork/session/model/set",
        Err(WsRpcError {
            code: -32000,
            message: "connection closed".to_string(),
            data: None,
        }),
    );
    assert_eq!(state.threads[0].provider.as_deref(), Some("openai"));
    assert_eq!(state.threads[0].model.as_deref(), Some("gpt-5"));
    assert_eq!(state.threads[0].reasoning_effort.as_deref(), Some("medium"));
    let draft = state.composer_drafts.get("th-1").unwrap();
    assert_eq!(draft.provider.as_deref(), Some("openai"));
    assert_eq!(draft.model.as_deref(), Some("gpt-5"));
    assert_eq!(draft.reasoning_effort, Some(ReasoningEffortValue::Medium));
}

#[test]
fn rejected_thread_reasoning_effort_restores_thread_and_composer_draft() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        reasoning_effort: Some("medium".to_string()),
        ..Default::default()
    });
    state
        .composer_drafts
        .entry("th-1".to_string())
        .or_default()
        .reasoning_effort = Some(ReasoningEffortValue::Medium);

    state.dispatch(Action::Chat(ChatAction::SetThreadReasoningEffort {
        thread_id: "th-1".to_string(),
        provider: "openai".to_string(),
        effort: ReasoningEffortValue::High,
    }));
    let request_id = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                method, request_id, ..
            } if method == "cowork/session/config/set" => Some(*request_id),
            _ => None,
        })
        .expect("config/set request");
    assert_eq!(state.threads[0].reasoning_effort.as_deref(), Some("high"));

    state.apply_ws_response(
        "ws-1",
        request_id,
        "cowork/session/config/set",
        Err(WsRpcError {
            code: -32000,
            message: "config write failed".to_string(),
            data: None,
        }),
    );
    assert_eq!(state.threads[0].reasoning_effort.as_deref(), Some("medium"));
    assert_eq!(
        state
            .composer_drafts
            .get("th-1")
            .and_then(|d| d.reasoning_effort),
        Some(ReasoningEffortValue::Medium)
    );
}

#[test]
fn cowork_prefixed_settings_and_thread_rpcs_conform_to_protocol() {
    let mut state = AppState::default();
    state
        .workspace_socket_by_id
        .insert("ws-1".into(), WsConnectionState::Connected);
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        ..Default::default()
    });

    state.dispatch(Action::Chat(ChatAction::ArchiveThread("th-1".to_string())));
    state.dispatch(Action::Chat(ChatAction::SetThreadReasoningEffort {
        thread_id: "th-1".to_string(),
        provider: "openai".to_string(),
        effort: ReasoningEffortValue::High,
    }));
    state.dispatch(Action::Settings(SettingsAction::RefreshProviderCatalog {
        workspace_id: "ws-1".to_string(),
    }));

    let sent: Vec<(&str, &Value)> = state
        .services
        .emitted_ws_commands
        .iter()
        .filter_map(|c| match c {
            WsCommand::SendRequest { method, params, .. } => Some((method.as_str(), params)),
            _ => None,
        })
        .collect();

    assert_eq!(sent[0].0, "thread/archived/set");
    assert!(
        serde_json::from_value::<cowork_protocol::ThreadArchivedSetParams>(sent[0].1.clone())
            .is_ok()
    );

    assert_eq!(sent[1].0, "cowork/session/config/set");
    assert!(serde_json::from_value::<SessionConfigSetParams>(sent[1].1.clone()).is_ok());

    assert_eq!(sent[2].0, "cowork/provider/catalog/read");
    assert!(serde_json::from_value::<ProviderCatalogReadParams>(sent[2].1.clone()).is_ok());
}

#[test]
fn composer_sync_and_landing_submit_preserve_and_clear_drafts() {
    let mut state = AppState::default();
    state.workspaces.push(WorkspaceRecord::new(
        "ws-land",
        "Landing WS",
        "/tmp/land",
        1,
    ));
    state.landing_workspace_id = Some("ws-land".to_string());
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-land".to_string(),
        title: "Existing".to_string(),
        ..Default::default()
    });

    // Edit landing draft via SetComposerDraftText -> syncs composer_edit.
    state.dispatch(Action::Chat(ChatAction::SetComposerDraftText {
        key: "__new__".to_string(),
        text: "Landing prompt".to_string(),
    }));
    assert_eq!(state.composer_edit.text, "Landing prompt");

    // Switch to existing thread -> composer_edit loads th-1 draft (empty), then typing persists back.
    state.dispatch(Action::Navigate(NavAction::OpenThread("th-1".to_string())));
    assert_eq!(state.composer_edit.text, "");
    state.dispatch(Action::Chat(ChatAction::SetComposerDraftText {
        key: "th-1".to_string(),
        text: "Thread draft".to_string(),
    }));

    // Return to New Chat landing -> restores landing draft and clears cleanly on ClearComposerDraft.
    state.dispatch(Action::Navigate(NavAction::OpenNewChat {
        workspace_id: None,
    }));
    assert_eq!(state.composer_edit.text, "Landing prompt");

    // SendMessage from landing (thread_id: None) creates draft thread in landing_workspace_id and emits thread/start.
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: None,
        text: "Landing prompt".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    assert_eq!(state.composer_edit.text, "");
    let draft = state
        .threads
        .iter()
        .find(|t| t.draft)
        .expect("expected draft thread from landing submit");
    assert_eq!(draft.workspace_id, "ws-land");

    // Clipboard PNG paste sets inline attachment + image dimensions preview.
    let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
    png.extend_from_slice(&320u32.to_be_bytes());
    png.extend_from_slice(&200u32.to_be_bytes());
    state.dispatch(Action::Native(NativeAction::PasteClipboardImage {
        key: "th-1".to_string(),
        bytes: png,
        mime_type: "image/png".to_string(),
        filename: Some("clip.png".to_string()),
    }));
    let previews = state.attachment_previews_by_key.get("th-1").unwrap();
    assert_eq!(previews[0].width, Some(320));
    assert_eq!(previews[0].height, Some(200));
    assert!(
        previews[0]
            .data_url
            .as_deref()
            .is_some_and(|u| u.starts_with("data:image/png;base64,"))
    );

    state.dispatch(Action::Navigate(NavAction::OpenThread("th-1".to_string())));
    state.dispatch(Action::Chat(ChatAction::ClearComposerDraft(
        "th-1".to_string(),
    )));
    assert_eq!(state.composer_edit.text, "");
    assert!(!state.attachment_previews_by_key.contains_key("th-1"));
}

#[test]
fn usage_turn_vs_session_by_model_and_updater_byte_progress() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "cowork/session/turnUsage".to_string(),
        params: json!({
            "type": "turn_usage",
            "sessionId": "th-1",
            "turnId": "turn-1",
            "usage": {
                "promptTokens": 1200,
                "completionTokens": 300,
                "totalTokens": 1500,
                "cachedPromptTokens": 400,
                "estimatedCostUsd": 0.012
            }
        }),
    });
    let rt = state.thread_runtime_by_id.get("th-1").unwrap();
    let last_turn = rt.last_turn_usage.as_ref().unwrap();
    assert_eq!(last_turn.input_tokens, 1200);
    assert_eq!(last_turn.output_tokens, 300);
    assert_eq!(last_turn.cached_tokens, 400);
    assert!((last_turn.estimated_cost_usd.unwrap() - 0.012).abs() < 1e-9);

    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "cowork/session/usage".to_string(),
        params: json!({
            "type": "session_usage",
            "sessionId": "th-1",
            "usage": {
                "totalPromptTokens": 5000,
                "totalCompletionTokens": 1400,
                "totalCachedPromptTokens": 1200,
                "estimatedTotalCostUsd": 0.085,
                "byModel": [{
                    "provider": "openai",
                    "model": "gpt-5.4",
                    "turns": 3,
                    "totalPromptTokens": 5000,
                    "totalCompletionTokens": 1400,
                    "totalCachedPromptTokens": 1200,
                    "estimatedCostUsd": 0.085
                }]
            }
        }),
    });
    let rt = state.thread_runtime_by_id.get("th-1").unwrap();
    assert_eq!(rt.last_turn_usage.as_ref().unwrap().input_tokens, 1200);
    let total = rt.usage.as_ref().unwrap();
    assert_eq!(total.input_tokens, 5000);
    assert_eq!(total.output_tokens, 1400);
    assert_eq!(total.cached_tokens, 1200);
    let model = total.by_model.get("openai:gpt-5.4").unwrap();
    assert_eq!(model.turns, 3);
    assert_eq!(model.input_tokens, 5000);
    assert_eq!(model.estimated_cost_usd, Some(0.085));

    // An unpriced (custom) model reports a null estimate; it must stay unknown, not $0.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "cowork/session/usage".to_string(),
        params: json!({
            "type": "session_usage",
            "sessionId": "th-unpriced",
            "usage": {
                "totalPromptTokens": 900,
                "totalCompletionTokens": 100,
                "estimatedTotalCostUsd": null,
                "costTrackingAvailable": false,
                "byModel": [{
                    "provider": "lmstudio",
                    "model": "local-model",
                    "turns": 1,
                    "totalPromptTokens": 900,
                    "totalCompletionTokens": 100,
                    "estimatedCostUsd": null
                }]
            }
        }),
    });
    let unpriced = state.thread_runtime_by_id["th-unpriced"]
        .usage
        .as_ref()
        .unwrap();
    assert_eq!(unpriced.estimated_cost_usd, None);
    assert_eq!(
        unpriced.by_model["lmstudio:local-model"].estimated_cost_usd,
        None
    );
    state.thread_runtime_by_id.remove("th-unpriced");

    state.apply_store_event(StoreEvent::UpdaterChanged(UpdaterState {
        status: "downloading".to_string(),
        download_progress: Some(0.5),
        downloaded_bytes: Some(5_000_000),
        total_bytes: Some(10_000_000),
        bytes_per_second: Some(1_250_000),
        ..UpdaterState::default()
    }));
    assert_eq!(state.updater.downloaded_bytes, Some(5_000_000));
    assert_eq!(state.updater.total_bytes, Some(10_000_000));
    assert_eq!(state.updater.bytes_per_second, Some(1_250_000));
}

#[test]
fn sidebar_section_collapse_persists_and_reloads() {
    let mut state = AppState::default();
    state.dispatch(Action::Shell(ShellAction::ToggleSidebarSectionCollapsed(
        crate::actions::SidebarSectionKey::Tasks,
    )));
    assert!(
        state
            .collapsed_sidebar_sections
            .contains(&crate::actions::SidebarSectionKey::Tasks)
    );
    let saved = match state.services.emitted_native_commands.last() {
        Some(NativeCommand::SavePersistedState(snapshot)) => (**snapshot).clone(),
        other => panic!("expected SavePersistedState, got {other:?}"),
    };
    assert_eq!(
        saved.collapsed_sidebar_sections,
        vec![crate::actions::SidebarSectionKey::Tasks]
    );

    let mut reloaded = AppState::default();
    reloaded.apply_store_event(StoreEvent::NativeReady {
        persisted: Box::new(saved),
        is_packaged: false,
        system_dark: Some(false),
    });
    assert!(
        reloaded
            .collapsed_sidebar_sections
            .contains(&crate::actions::SidebarSectionKey::Tasks)
    );
}

#[test]
fn task_actions_and_server_payloads_reduce_cleanly() {
    let mut state = AppState::default();
    state.workspaces.push(WorkspaceRecord {
        id: "ws-1".to_string(),
        name: "Repo".to_string(),
        path: "/tmp/repo".to_string(),
        ..Default::default()
    });
    state.active_workspace_id = Some("ws-1".to_string());

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 10,
        method: "task/list".to_string(),
        result: Ok(json!({
            "tasks": [{
                "id": "task-1",
                "workspacePath": "/tmp/repo",
                "title": "Audit desktop",
                "objective": "Verify task sync",
                "status": "blocked",
                "revision": 2,
                "pendingQuestionCount": 1,
                "blockingQuestionCount": 1,
                "updatedAt": "2026-11-14T00:00:00Z"
            }],
            "total": 1
        })),
    });
    assert_eq!(state.tasks.len(), 1);
    assert_eq!(state.tasks[0].id, "task-1");
    assert_eq!(state.tasks[0].workspace_id, "ws-1");
    assert_eq!(state.tasks[0].revision, 2);

    state.dispatch(Action::Navigate(NavAction::OpenTask("task-1".to_string())));
    let read_cmd = state.services.emitted_ws_commands.last().unwrap();
    match read_cmd {
        WsCommand::SendRequest { method, params, .. } => {
            assert_eq!(method, "task/read");
            assert_eq!(params["cwd"], "/tmp/repo");
            assert_eq!(params["taskId"], "task-1");
        }
        other => panic!("expected SendRequest, got {other:?}"),
    }

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 11,
        method: "task/read".to_string(),
        result: Ok(json!({
            "task": {
                "id": "task-1",
                "workspacePath": "/tmp/repo",
                "title": "Audit desktop",
                "objective": "Verify task sync",
                "status": "blocked",
                "revision": 3,
                "questions": [{ "id": "q-1", "prompt": "Proceed?" }],
                "artifacts": [{
                    "id": "art-1",
                    "title": "Plan.md",
                    "path": "docs/plan.md",
                    "kind": "document"
                }],
                "activity": [{ "id": "act-1", "kind": "created" }]
            }
        })),
    });
    let active = state.active_task.as_ref().unwrap();
    assert_eq!(active.summary.revision, 3);
    assert_eq!(active.artifacts[0].name, "Plan.md");

    state.dispatch(Action::Task(TaskAction::ResolveQuestions {
        workspace_id: "ws-1".to_string(),
        task_id: "task-1".to_string(),
        expected_revision: 3,
        answers: vec![crate::actions::TaskQuestionAnswerParam {
            question_id: "q-1".to_string(),
            option_id: Some("opt-yes".to_string()),
            text: None,
        }],
    }));
    match state.services.emitted_ws_commands.last().unwrap() {
        WsCommand::SendRequest { method, params, .. } => {
            assert_eq!(method, "task/questions/resolve");
            assert_eq!(params["expectedRevision"], 3);
            assert_eq!(params["answers"][0]["questionId"], "q-1");
            assert_eq!(params["answers"][0]["optionId"], "opt-yes");
        }
        other => panic!("expected SendRequest, got {other:?}"),
    }

    state.dispatch(Action::Task(TaskAction::ReadArtifact {
        workspace_id: "ws-1".to_string(),
        task_id: "task-1".to_string(),
        artifact_id: "art-1".to_string(),
    }));
    let read_req_id = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "task/artifact/read" => Some(*request_id),
            _ => None,
        })
        .expect("expected task/artifact/read request");
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: read_req_id,
        method: "task/artifact/read".to_string(),
        result: Ok(json!({
            "detail": {
                "artifact": { "id": "art-1", "taskId": "task-1", "title": "Plan.md" },
                "latestVersionId": "v-2"
            }
        })),
    });
    assert_eq!(
        state
            .active_task
            .as_ref()
            .and_then(|t| t.artifact_details_by_id.get("art-1"))
            .and_then(|d| d.get("latestVersionId"))
            .and_then(Value::as_str),
        Some("v-2")
    );

    state.dispatch(Action::Navigate(NavAction::OpenView(ViewId::Task)));
    assert!(state.active_task.is_none());
    assert_eq!(state.nav.current().active_task_id, None);
}

#[test]
fn create_task_emits_server_valid_payload() {
    let mut state = AppState::default();
    state.workspaces.push(WorkspaceRecord {
        id: "ws-1".to_string(),
        name: "Repo".to_string(),
        path: "/tmp/repo".to_string(),
        ..Default::default()
    });
    state.active_workspace_id = Some("ws-1".to_string());

    state.dispatch(Action::Task(TaskAction::CreateTask {
        workspace_id: "ws-1".to_string(),
        title: "Ship parity".to_string(),
        objective: "Implement full schema alignment".to_string(),
        context: None,
        review_required: Some(true),
        provider: Some("anthropic".to_string()),
        model: None,
        idempotency_key: None,
        requirements: Vec::new(),
        work_items: Vec::new(),
    }));

    match state.services.emitted_ws_commands.last().unwrap() {
        WsCommand::SendRequest { method, params, .. } => {
            assert_eq!(method, "task/create");
            assert_eq!(params["cwd"], "/tmp/repo");
            assert!(!params["idempotencyKey"].as_str().unwrap_or("").is_empty());
            assert_eq!(params["title"], "Ship parity");
            assert_eq!(params["objective"], "Implement full schema alignment");
            assert_eq!(params["context"], "Implement full schema alignment");
            assert_eq!(params["reviewRequired"], true);
            assert_eq!(params["provider"], "anthropic");
            let req = &params["requirements"][0];
            assert_eq!(req["kind"], "acceptance_criterion");
            assert!(!req["text"].as_str().unwrap_or("").is_empty());
            assert_eq!(req["permanence"], "fixed");
            let wi = &params["workItems"][0];
            assert_eq!(wi["key"], "wi-1");
            assert!(!wi["expectedOutputs"][0].as_str().unwrap_or("").is_empty());
        }
        other => panic!("expected SendRequest, got {other:?}"),
    }
}

#[test]
fn settings_protocol_payloads_match_server_schemas() {
    let mut state = AppState::default();
    state.workspaces.push(WorkspaceRecord {
        id: "ws-1".to_string(),
        name: "Repo".to_string(),
        path: "/tmp/repo".to_string(),
        ..Default::default()
    });

    state.dispatch(Action::Settings(SettingsAction::CopyAgentProfile {
        workspace_id: "ws-1".to_string(),
        id: "global:reviewer".to_string(),
        target_scope: "workspace".to_string(),
    }));
    match state.services.emitted_ws_commands.last().unwrap() {
        WsCommand::SendRequest { method, params, .. } => {
            assert_eq!(method, "cowork/agentProfiles/copy");
            assert_eq!(params["copy"]["sourceRef"], "global:reviewer");
            assert_eq!(params["copy"]["targetScope"], "workspace");
            assert!(params.get("id").is_none());
        }
        other => panic!("expected SendRequest, got {other:?}"),
    }

    state.dispatch(Action::Settings(SettingsAction::RestoreSkillImprovement {
        workspace_id: "ws-1".to_string(),
        skill_name: "code-review".to_string(),
    }));
    match state.services.emitted_ws_commands.last().unwrap() {
        WsCommand::SendRequest { method, params, .. } => {
            assert_eq!(method, "cowork/skills/improvement/restore");
            assert_eq!(params["skillName"], "code-review");
            assert!(params.get("backupId").is_none());
        }
        other => panic!("expected SendRequest, got {other:?}"),
    }

    let before = state.services.emitted_ws_commands.len();
    state.dispatch(Action::Settings(SettingsAction::RefreshPluginsAndSkills {
        workspace_id: "ws-1".to_string(),
    }));
    let refresh_methods: Vec<String> = state.services.emitted_ws_commands[before..]
        .iter()
        .filter_map(|cmd| match cmd {
            WsCommand::SendRequest { method, .. } => Some(method.clone()),
            _ => None,
        })
        .collect();
    assert!(!refresh_methods.contains(&"cowork/plugins/read".to_string()));
    assert!(refresh_methods.contains(&"cowork/plugins/catalog/read".to_string()));
    assert!(refresh_methods.contains(&"cowork/skills/list".to_string()));

    state.dispatch(Action::Settings(SettingsAction::SetSkillEnabled {
        workspace_id: "ws-1".to_string(),
        name: "alpha".to_string(),
        enabled: false,
    }));
    match state.services.emitted_ws_commands.last().unwrap() {
        WsCommand::SendRequest { method, params, .. } => {
            assert_eq!(method, "cowork/skills/disable");
            assert_eq!(params["skillName"], "alpha");
            assert!(params.get("name").is_none());
        }
        other => panic!("expected SendRequest, got {other:?}"),
    }

    state.dispatch(Action::Settings(SettingsAction::DeleteSkill {
        workspace_id: "ws-1".to_string(),
        name: "beta".to_string(),
    }));
    match state.services.emitted_ws_commands.last().unwrap() {
        WsCommand::SendRequest { method, params, .. } => {
            assert_eq!(method, "cowork/skills/delete");
            assert_eq!(params["skillName"], "beta");
        }
        other => panic!("expected SendRequest, got {other:?}"),
    }

    state.dispatch(Action::Settings(SettingsAction::AddMarketplace {
        workspace_id: "ws-1".to_string(),
        url: "owner/repo".to_string(),
    }));
    match state.services.emitted_ws_commands.last().unwrap() {
        WsCommand::SendRequest { method, params, .. } => {
            assert_eq!(method, "cowork/marketplaces/add");
            assert_eq!(params["sourceInput"], "owner/repo");
            assert!(params.get("source").is_none());
        }
        other => panic!("expected SendRequest, got {other:?}"),
    }

    state.dispatch(Action::Settings(SettingsAction::CompleteMcpOAuthCallback {
        workspace_id: "ws-1".to_string(),
        name: "linear".to_string(),
        source: "workspace".to_string(),
        callback_url: "http://127.0.0.1/cb?code=abc".to_string(),
    }));
    match state.services.emitted_ws_commands.last().unwrap() {
        WsCommand::SendRequest { method, params, .. } => {
            assert_eq!(method, "cowork/mcp/server/auth/callback");
            assert_eq!(params["code"], "http://127.0.0.1/cb?code=abc");
            assert!(params.get("callbackUrl").is_none());
        }
        other => panic!("expected SendRequest, got {other:?}"),
    }
}

#[test]
fn explorer_entries_are_workspace_scoped_and_normalized() {
    let mut state = AppState::default();
    state.workspaces.push(WorkspaceRecord {
        id: "ws-1".to_string(),
        name: "One".to_string(),
        path: "/tmp/ws1".to_string(),
        ..Default::default()
    });
    state.workspaces.push(WorkspaceRecord {
        id: "ws-2".to_string(),
        name: "Two".to_string(),
        path: "/tmp/ws2".to_string(),
        ..Default::default()
    });
    state.active_workspace_id = Some("ws-1".to_string());

    state.dispatch(Action::Native(NativeAction::ListWorkspaceFiles {
        workspace_id: "ws-1".to_string(),
        dir: ".".to_string(),
    }));
    match state.services.emitted_native_commands.last().unwrap() {
        NativeCommand::ListWorkspaceFiles { dir, .. } => assert_eq!(dir, "/tmp/ws1"),
        other => panic!("expected ListWorkspaceFiles, got {other:?}"),
    }

    state.apply_store_event(StoreEvent::WorkspaceFilesListed {
        workspace_id: "ws-1".to_string(),
        dir: "/tmp/ws1".to_string(),
        entries: vec![WorkspaceFileEntry {
            name: "src".to_string(),
            path: "/tmp/ws1/src".to_string(),
            is_dir: true,
            size_bytes: None,
            git_status: None,
        }],
    });
    state.apply_store_event(StoreEvent::WorkspaceFilesListed {
        workspace_id: "ws-1".to_string(),
        dir: "/tmp/ws1/src/".to_string(),
        entries: vec![WorkspaceFileEntry {
            name: "lib.rs".to_string(),
            path: "/tmp/ws1/src/lib.rs".to_string(),
            is_dir: false,
            size_bytes: Some(42),
            git_status: None,
        }],
    });

    assert_eq!(state.explorer_entries("ws-1", ".").unwrap()[0].path, "src");
    assert_eq!(
        state.explorer_entries("ws-1", "./src").unwrap()[0].path,
        "src/lib.rs"
    );
    assert!(state.explorer_entries_by_dir.contains_key("."));
    assert!(state.explorer_entries_by_dir.contains_key("src"));

    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-2".to_string(),
    )));
    assert!(state.explorer_entries_by_dir.is_empty());

    state.apply_store_event(StoreEvent::WorkspaceFilesListed {
        workspace_id: "ws-2".to_string(),
        dir: ".".to_string(),
        entries: vec![WorkspaceFileEntry {
            name: "README.md".to_string(),
            path: "/tmp/ws2/README.md".to_string(),
            is_dir: false,
            size_bytes: Some(12),
            git_status: None,
        }],
    });
    assert_eq!(
        state.explorer_entries_by_dir.get(".").unwrap()[0].name,
        "README.md"
    );

    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-1".to_string(),
    )));
    assert_eq!(
        state.explorer_entries_by_dir.get(".").unwrap()[0].name,
        "src"
    );

    state.dispatch(Action::Native(NativeAction::RemoveWorkspace(
        "ws-1".to_string(),
    )));
    assert!(state.explorer_entries("ws-1", ".").is_none());
    assert_eq!(
        state.explorer_entries_by_dir.get(".").unwrap()[0].name,
        "README.md"
    );
}

#[test]
fn resolve_feature_flags_and_packaged_gating() {
    let mut overrides = HashMap::new();
    overrides.insert("remoteAccess".to_string(), true);
    overrides.insert("canvas".to_string(), true);

    let dev_flags = resolve_feature_flags_with_env(false, &overrides, |key| match key {
        "COWORK_ENABLE_TASKS" => Some("1".to_string()),
        _ => None,
    });
    assert_eq!(dev_flags.get("remoteAccess"), Some(&true));
    assert_eq!(dev_flags.get("canvas"), Some(&true));
    assert_eq!(dev_flags.get("tasks"), Some(&true));
    assert_eq!(dev_flags.get("menuBar"), Some(&true));

    let pkg_flags = resolve_feature_flags_with_env(true, &overrides, |key| match key {
        "COWORK_ENABLE_REMOTE_ACCESS" => Some("true".to_string()),
        "COWORK_ENABLE_CANVAS" => Some("1".to_string()),
        "COWORK_ENABLE_TASKS" => Some("on".to_string()),
        _ => None,
    });
    assert_eq!(pkg_flags.get("remoteAccess"), Some(&true));
    assert_eq!(pkg_flags.get("canvas"), Some(&true));
    assert_eq!(pkg_flags.get("tasks"), Some(&true));
    let defaults = resolve_feature_flags_with_env(true, &HashMap::new(), |_| None);
    overrides.insert("tasks".into(), true);
    overrides.insert("menuBar".into(), false);
    overrides.insert("unknown".into(), true);
    let stored = resolve_feature_flags_with_env(true, &overrides, |_| None);
    for key in ["remoteAccess", "canvas", "tasks"] {
        assert_eq!(defaults.get(key), Some(&false));
        assert_eq!(stored.get(key), Some(&true));
        for packaged in [true, false] {
            let forced_off =
                resolve_feature_flags_with_env(packaged, &overrides, |_| Some("0".into()));
            assert_eq!(forced_off.get(key), Some(&false));
        }
    }
    assert_eq!(stored.get("menuBar"), Some(&true));
    assert!(!stored.contains_key("unknown"));

    let mut persisted = PersistedDesktopState::default();
    persisted.feature_flags.insert("canvas".to_string(), true);
    let mut state = AppState::default();
    state.apply_store_event(StoreEvent::NativeReady {
        persisted: Box::new(persisted),
        is_packaged: true,
        system_dark: None,
    });
    assert_eq!(
        state.feature_flags.get("canvas").copied(),
        Some(desktop_feature_env_override("canvas").unwrap_or(true))
    );
    assert_eq!(state.feature_flag_overrides.get("canvas"), Some(&true));

    state.dispatch(Action::Settings(SettingsAction::SetFeatureFlag {
        flag_id: "canvas".to_string(),
        enabled: false,
    }));
    assert_eq!(
        state.feature_flag_overrides.get("canvas").copied(),
        Some(desktop_feature_env_override("canvas").is_some())
    );
    assert_eq!(
        state.feature_flags.get("canvas").copied(),
        Some(desktop_feature_env_override("canvas").unwrap_or(false))
    );
    state.dispatch(Action::Settings(SettingsAction::SetFeatureFlag {
        flag_id: "menuBar".to_string(),
        enabled: false,
    }));
    assert!(!state.feature_flag_overrides.contains_key("menuBar"));
    assert_eq!(state.feature_flags.get("menuBar"), Some(&true));

    state.apply_store_event(StoreEvent::DeepLink(
        "cowork://settings/toolAccess".to_string(),
    ));
    assert_eq!(state.nav.current().view, ViewId::Settings);
    assert_eq!(
        state.nav.current().settings_page,
        crate::router::SettingsPageId::ToolAccess
    );
}

#[test]
fn request_user_input_preserves_canonical_question_and_options() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.apply_store_event(StoreEvent::WsServerRequest {
        workspace_id: "ws-1".to_string(),
        id: JsonRpcLiteId::Number(77),
        method: "item/tool/requestUserInput".to_string(),
        params: json!({
            "threadId": "th-1",
            "itemId": "call-1",
            "question": "Pick deployment target",
            "options": ["staging", "production"]
        }),
    });
    let rt = state.thread_runtime_by_id.get("th-1").unwrap();
    match rt.pending_interactions.first().unwrap() {
        ChatInteraction::UserInput {
            item_id, questions, ..
        } => {
            assert_eq!(item_id, "call-1");
            assert_eq!(questions["question"], "Pick deployment target");
            assert_eq!(questions["options"][0], "staging");
        }
        other => panic!("expected UserInput, got {other:?}"),
    }
}

#[test]
fn update_workspace_defaults_remaps_overflow_and_updates_control_session_config() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), WsConnectionState::Connected);
    state.active_workspace_id = Some("ws-1".to_string());

    state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: "ws-1".to_string(),
        defaults: json!({ "defaultToolOutputOverflowChars": 32768 }),
    }));

    let (rpc_id, params) = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id: id,
                method,
                params,
                ..
            } if method == "cowork/session/defaults/apply" => Some((*id, params.clone())),
            _ => None,
        })
        .expect("expected cowork/session/defaults/apply request");
    assert_eq!(params["config"]["toolOutputOverflowChars"], 32768);
    assert!(
        params["config"]
            .get("defaultToolOutputOverflowChars")
            .is_none()
    );

    let ws = state.workspaces.iter().find(|w| w.id == "ws-1").unwrap();
    assert_eq!(ws.defaults["defaultToolOutputOverflowChars"], 32768);
    assert!(
        ws.defaults
            .get("clearDefaultToolOutputOverflowChars")
            .is_none()
    );

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: rpc_id,
        method: "cowork/session/defaults/apply".to_string(),
        result: Ok(json!({
            "event": {
                "type": "session_config",
                "config": {
                    "toolOutputOverflowChars": 32768,
                    "defaultToolOutputOverflowChars": 32768
                }
            }
        })),
    });
    assert_eq!(
        state
            .workspace_runtime_by_id
            .get("ws-1")
            .and_then(|rt| rt.control_session_config.as_ref())
            .and_then(|c| c.get("toolOutputOverflowChars")),
        Some(&json!(32768))
    );

    state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: "ws-1".to_string(),
        defaults: json!({
            "clearDefaultToolOutputOverflowChars": true,
            "defaultToolOutputOverflowChars": 999
        }),
    }));
    let clear_params = state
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
        .unwrap();
    assert_eq!(
        clear_params["config"]["clearToolOutputOverflowChars"],
        json!(true)
    );
    assert!(
        clear_params["config"]
            .get("toolOutputOverflowChars")
            .is_none()
    );
    let ws = state.workspaces.iter().find(|w| w.id == "ws-1").unwrap();
    assert!(ws.defaults.get("defaultToolOutputOverflowChars").is_none());
    assert!(ws.defaults.get("toolOutputOverflowChars").is_none());
}

#[test]
fn check_libreoffice_runtime_sends_smoke_true_and_parses_typed_result() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));

    state.dispatch(Action::Settings(SettingsAction::CheckLibreOfficeRuntime {
        workspace_id: "ws-1".to_string(),
    }));
    let (rpc_id, params) = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id: id,
                method,
                params,
                ..
            } if method == "cowork/runtime/libreoffice/check" => Some((*id, params.clone())),
            _ => None,
        })
        .expect("expected libreoffice check request");
    assert_eq!(params["cwd"], "/tmp/demo");
    assert_eq!(params["smoke"], json!(true));

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: rpc_id,
        method: "cowork/runtime/libreoffice/check".to_string(),
        result: Ok(json!({
            "status": {
                "status": "available",
                "checkedAt": "2026-11-15T00:00:00Z",
                "message": "LibreOffice 24.8 ready",
                "version": "24.8.1",
                "resolvedPath": "/Applications/LibreOffice.app/Contents/MacOS/soffice",
                "smoke": {
                    "ok": true,
                    "durationMs": 42,
                    "sizeBytes": 1234
                }
            }
        })),
    });
    let parsed = state
        .libreoffice_check
        .as_ref()
        .expect("expected parsed RuntimeLibreOfficeCheckResult");
    assert_eq!(parsed.status.status, "available");
    assert_eq!(parsed.status.smoke.as_ref().map(|s| s.ok), Some(true));
    assert!(state.libreoffice_status.is_some());
}

#[test]
fn backup_entries_delta_delete_entry_and_restore_round_trip() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 1,
        method: "cowork/backups/workspace/read".to_string(),
        result: Ok(json!({
            "event": {
                "entries": [{
                    "targetSessionId": "sess-1",
                    "title": "Refactor store",
                    "lifecycle": "active",
                    "status": "ready",
                    "workingDirectory": "/tmp/demo",
                    "originalSnapshotKind": "tar",
                    "totalBytes": 4096,
                    "createdAt": "2026-11-15T00:00:00Z",
                    "updatedAt": "2026-11-15T00:05:00Z",
                    "checkpoints": [{
                        "id": "cp-1",
                        "index": 1,
                        "createdAt": "2026-11-15T00:05:00Z",
                        "trigger": "turn_end",
                        "changed": true,
                        "patchBytes": 512
                    }]
                }]
            }
        })),
    });
    assert_eq!(state.backups.len(), 1);
    assert_eq!(state.backups[0].target_session_id, "sess-1");
    assert_eq!(state.backups[0].label, "Refactor store");
    assert_eq!(state.backups[0].size_bytes, 4096);
    assert_eq!(state.backups[0].checkpoints.len(), 1);
    assert_eq!(state.backups[0].checkpoints[0].id, "cp-1");

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 2,
        method: "cowork/backups/workspace/delta/read".to_string(),
        result: Ok(json!({
            "event": {
                "targetSessionId": "sess-1",
                "checkpointId": "cp-1",
                "baselineLabel": "Baseline",
                "currentLabel": "Checkpoint #1",
                "counts": { "added": 1, "modified": 2, "deleted": 0 },
                "files": [
                    { "path": "src/main.rs", "change": "modified", "kind": "file" }
                ],
                "truncated": false
            }
        })),
    });
    let delta = state.backup_delta.as_ref().expect("expected backup delta");
    assert_eq!(delta.added, 1);
    assert_eq!(delta.modified, 2);
    assert_eq!(delta.files.len(), 1);

    state.dispatch(Action::Settings(SettingsAction::DeleteBackupEntry {
        workspace_id: "ws-1".to_string(),
        target_session_id: "sess-1".to_string(),
    }));
    let delete_req = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id: id,
                method,
                params,
                ..
            } if method == "cowork/backups/workspace/deleteEntry" => Some((*id, params.clone())),
            _ => None,
        });
    let (del_id, del_params) = delete_req.expect("expected deleteEntry request");
    assert_eq!(del_params["targetSessionId"], "sess-1");

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: del_id,
        method: "cowork/backups/workspace/deleteEntry".to_string(),
        result: Ok(json!({ "event": { "entries": [] } })),
    });
    assert!(state.backups.is_empty());
    assert!(state.backup_delta.is_none());

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 99,
        method: "cowork/backups/workspace/restore".to_string(),
        result: Ok(json!({ "restoredCount": 3 })),
    });
    assert_eq!(
        state
            .last_backup_restore
            .as_ref()
            .and_then(|v| v.get("restoredCount")),
        Some(&json!(3))
    );
}

#[test]
fn select_landing_quick_chat_defers_workspace_creation_until_submit() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-work", "Work", "/tmp/work", 1));
    state.active_workspace_id = Some("ws-work".to_string());

    state.dispatch(Action::Shell(ShellAction::SelectLandingQuickChat));
    assert_eq!(
        state.landing_workspace_id.as_deref(),
        Some(ONE_OFF_LANDING_SENTINEL)
    );
    assert_eq!(state.workspaces.len(), 1);
    assert_eq!(state.active_workspace_id.as_deref(), Some("ws-work"));

    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: None,
        text: "Quick question".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));

    let qc_ws = state
        .workspaces
        .iter()
        .find(|w| w.one_off_chat)
        .expect("expected quick-chat workspace created on submit");
    let qc_id = qc_ws.id.clone();
    assert_eq!(state.landing_workspace_id.as_deref(), Some(qc_id.as_str()));
    assert!(state.services.emitted_native_commands.iter().any(|cmd| {
        matches!(
            cmd,
            NativeCommand::StartWorkspaceServer { workspace_id, .. } if workspace_id == &qc_id
        )
    }));
    let start_ws = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                workspace_id,
                method,
                ..
            } if method == "thread/start" => Some(workspace_id.clone()),
            _ => None,
        });
    assert_eq!(start_ws.as_deref(), Some(qc_id.as_str()));
}

#[test]
fn thread_start_response_preserves_reasoning_effort() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.active_workspace_id = Some("ws-1".to_string());

    state.dispatch(Action::Chat(ChatAction::SetComposerDraftEffort {
        key: "__new__".to_string(),
        effort: Some(ReasoningEffortValue::High),
    }));
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: None,
        text: "First draft".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    let rpc_id = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id: id,
                method,
                ..
            } if method == "thread/start" => Some(*id),
            _ => None,
        })
        .expect("expected thread/start request");

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: rpc_id,
        method: "thread/start".to_string(),
        result: Ok(json!({
            "thread": {
                "id": "th-server-1",
                "title": "First draft"
            }
        })),
    });
    let th1 = state
        .threads
        .iter()
        .find(|t| t.id == "th-server-1")
        .expect("expected server thread");
    assert_eq!(th1.reasoning_effort.as_deref(), Some("high"));

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 888,
        method: "thread/start".to_string(),
        result: Ok(json!({
            "thread": {
                "id": "th-server-2",
                "title": "Second",
                "reasoningEffort": "xhigh"
            }
        })),
    });
    let th2 = state
        .threads
        .iter()
        .find(|t| t.id == "th-server-2")
        .expect("expected second server thread");
    assert_eq!(th2.reasoning_effort.as_deref(), Some("xhigh"));
}
