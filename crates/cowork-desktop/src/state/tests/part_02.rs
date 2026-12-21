use super::super::*;

#[test]
fn api_only_providers_never_get_a_synthetic_oauth_method() {
    let state = AppState::default();
    for provider in ["google", "openai", "anthropic"] {
        assert_eq!(state.resolve_provider_oauth_method(provider), None);
    }
    assert_eq!(
        state.resolve_provider_oauth_method("codex-cli").as_deref(),
        Some("oauth_cli")
    );
}

#[test]
fn start_provider_auth_and_set_provider_config_respect_method_specs() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 10,
        method: "cowork/provider/authMethods/read".to_string(),
        result: Ok(json!({
            "event": {
                "type": "provider_auth_methods",
                "methods": {
                    "anthropic": [
                        { "id": "api_key", "type": "api", "label": "API key" },
                        { "id": "claude-oauth", "type": "oauth", "label": "Claude Pro/Max" }
                    ],
                    "codex-cli": [
                        { "id": "oauth_cli", "type": "oauth", "label": "Codex CLI" }
                    ],
                    "bedrock": [
                        {
                            "id": "aws_profile",
                            "type": "api",
                            "label": "AWS Profile",
                            "fields": [{ "id": "profile", "label": "Profile" }]
                        }
                    ]
                }
            }
        })),
    });

    state.dispatch(Action::Settings(SettingsAction::StartProviderAuth {
        workspace_id: "ws-1".to_string(),
        provider: "anthropic".to_string(),
    }));
    let auth_params = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. }
                if method == "cowork/provider/auth/authorize" =>
            {
                Some(params.clone())
            }
            _ => None,
        })
        .expect("expected authorize request for anthropic");
    assert_eq!(auth_params["methodId"], "claude-oauth");

    state.dispatch(Action::Settings(SettingsAction::StartProviderAuth {
        workspace_id: "ws-1".to_string(),
        provider: "codex-cli".to_string(),
    }));
    let codex_params = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. }
                if method == "cowork/provider/auth/authorize" =>
            {
                Some(params.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(codex_params["methodId"], "oauth_cli");

    state.dispatch(Action::Settings(SettingsAction::SetProviderConfig {
        workspace_id: "ws-1".to_string(),
        provider: "bedrock".to_string(),
        config: json!({ "profile": "prod" }),
    }));
    let bedrock_params = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. }
                if method == "cowork/provider/auth/setConfig" =>
            {
                Some(params.clone())
            }
            _ => None,
        })
        .expect("expected setConfig for bedrock");
    assert_eq!(bedrock_params["methodId"], "aws_profile");

    let before_invalid = state.services.emitted_ws_commands.len();
    state.dispatch(Action::Settings(SettingsAction::SetProviderConfig {
        workspace_id: "ws-1".to_string(),
        provider: "anthropic".to_string(),
        config: json!({ "baseUrl": "https://example.test" }),
    }));
    assert_eq!(state.services.emitted_ws_commands.len(), before_invalid);
    assert_eq!(
        state.last_auth_result.as_ref().and_then(|r| r.get("ok")),
        Some(&json!(false))
    );
}

/// Clears the previous retry, as its answer and the end of its turn would.
fn settle_retry(state: &mut AppState) {
    let rt = state.thread_runtime_by_id.get_mut("th-1").unwrap();
    rt.composer_submission = None;
    rt.pending_turn_count = 0;
}

#[test]
fn retry_failed_turn_preserves_attachments_references_and_tool_retry_lineage() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        ..Default::default()
    });
    let rt = state
        .thread_runtime_by_id
        .entry("th-1".to_string())
        .or_default();
    rt.feed.push(FeedItem::Message {
        id: "u-1".to_string(),
        role: FeedMessageRole::User,
        content: "Check attachment and skill".to_string(),
        client_message_id: Some("cm-1".to_string()),
        attachments: vec![TurnAttachmentInputPart::UploadedFile {
            filename: "spec.txt".to_string(),
            path: "/tmp/demo/spec.txt".to_string(),
            mime_type: "text/plain".to_string(),
        }],
        references: vec![TurnReference {
            kind: "skill".to_string(),
            name: "rust-review".to_string(),
        }],
        citations: Vec::new(),
        streaming: false,
        timestamp_ms: 1,
    });
    rt.feed.push(FeedItem::Error {
        id: "err-1".to_string(),
        message: "Network timeout".to_string(),
        code: None,
        timestamp_ms: 2,
    });

    state.dispatch(Action::Chat(ChatAction::RetryFailedTurn {
        thread_id: "th-1".to_string(),
    }));
    let retry_full = state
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
        .expect("expected full-turn retry turn/start");
    let parts = retry_full["input"].as_array().expect("multipart input");
    assert!(parts.iter().any(|p| p["type"] == "uploadedFile"));
    assert_eq!(retry_full["references"][0]["name"], "rust-review");
    assert!(retry_full["retry"].is_null());

    state
        .thread_runtime_by_id
        .get_mut("th-1")
        .unwrap()
        .feed
        .push(FeedItem::Tool {
            id: "tool-fail-1".to_string(),
            tool_name: "read_file".to_string(),
            title: None,
            call_id: None,
            status: ToolRunStatus::Failed,
            input: json!({}),
            output: None,
            error: Some("EACCES".to_string()),
            diff: None,
            streaming: false,
            timestamp_ms: 3,
            completed_at_ms: Some(4),
            output_truncated: false,
        });
    settle_retry(&mut state);
    state.dispatch(Action::Chat(ChatAction::RetryFailedTurn {
        thread_id: "th-1".to_string(),
    }));
    let retry_tool = state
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
        .expect("expected tool-retry turn/start");
    assert_eq!(retry_tool["input"], HIDDEN_RETRY_TURN_PROMPT);
    assert_eq!(retry_tool["retry"]["toolItemIds"], json!(["tool-fail-1"]));

    // Nested Code Mode child failures are skipped when their parent `codeMode` is present
    // (both when the parent caught the error and succeeded, and when the parent itself failed).
    let feed = &mut state.thread_runtime_by_id.get_mut("th-1").unwrap().feed;
    feed.push(FeedItem::Tool {
        id: "toolCall:t1:cm-ok".to_string(),
        tool_name: "codeMode".to_string(),
        title: None,
        call_id: None,
        status: ToolRunStatus::Completed,
        input: json!({ "code": "try { await tools.read('x'); } catch {}" }),
        output: Some(json!({ "ok": true })),
        error: None,
        diff: None,
        streaming: false,
        timestamp_ms: 5,
        completed_at_ms: Some(6),
        output_truncated: false,
    });
    feed.push(FeedItem::Tool {
        id: "toolCall:t1:cm-ok:codeMode:child-1".to_string(),
        tool_name: "read".to_string(),
        title: None,
        call_id: None,
        status: ToolRunStatus::Failed,
        input: json!({ "filePath": "x" }),
        output: None,
        error: Some("ENOENT".to_string()),
        diff: None,
        streaming: false,
        timestamp_ms: 5,
        completed_at_ms: Some(6),
        output_truncated: false,
    });
    feed.push(FeedItem::Tool {
        id: "toolCall:t1:cm-fail".to_string(),
        tool_name: "codeMode".to_string(),
        title: None,
        call_id: None,
        status: ToolRunStatus::Failed,
        input: json!({ "code": "await tools.read('y');" }),
        output: None,
        error: Some("ENOENT".to_string()),
        diff: None,
        streaming: false,
        timestamp_ms: 7,
        completed_at_ms: Some(8),
        output_truncated: false,
    });
    feed.push(FeedItem::Tool {
        id: "toolCall:t1:cm-fail:codeMode:child-2".to_string(),
        tool_name: "read".to_string(),
        title: None,
        call_id: None,
        status: ToolRunStatus::Failed,
        input: json!({ "filePath": "y" }),
        output: None,
        error: Some("ENOENT".to_string()),
        diff: None,
        streaming: false,
        timestamp_ms: 7,
        completed_at_ms: Some(8),
        output_truncated: false,
    });
    settle_retry(&mut state);
    state.dispatch(Action::Chat(ChatAction::RetryFailedTurn {
        thread_id: "th-1".to_string(),
    }));
    let retry_nested = state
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
        .expect("expected nested tool-retry turn/start");
    assert_eq!(
        retry_nested["retry"]["toolItemIds"],
        json!(["tool-fail-1", "toolCall:t1:cm-fail"])
    );
}

#[test]
fn resolve_server_request_retains_pending_on_failure_and_populates_interaction_errors() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        ..Default::default()
    });
    state.apply_store_event(StoreEvent::WsServerRequest {
        workspace_id: "ws-1".to_string(),
        id: JsonRpcLiteId::Number(77),
        method: "item/commandExecution/requestApproval".to_string(),
        params: json!({
            "threadId": "th-1",
            "itemId": "cmd-1",
            "command": "cargo check"
        }),
    });
    assert_eq!(
        state.thread_runtime_by_id["th-1"]
            .pending_interactions
            .len(),
        1
    );

    state.dispatch(Action::Chat(ChatAction::ResolveServerRequest {
        workspace_id: "ws-1".to_string(),
        thread_id: "th-1".to_string(),
        id: JsonRpcLiteId::Number(77),
        response: cowork_protocol::ServerRequestReceiptResponse::Approval { approved: true },
    }));
    assert_eq!(
        state.thread_runtime_by_id["th-1"]
            .pending_interactions
            .len(),
        1
    );

    state.apply_store_event(StoreEvent::WsServerResponseResult {
        workspace_id: "ws-1".to_string(),
        request_id: JsonRpcLiteId::Number(77),
        ok: false,
        error: Some("WebSocket write failed".to_string()),
    });
    let rt = &state.thread_runtime_by_id["th-1"];
    assert_eq!(rt.pending_interactions.len(), 1);
    assert_eq!(
        rt.interaction_errors.get("77").map(String::as_str),
        Some("WebSocket write failed")
    );

    state.dispatch(Action::Chat(ChatAction::ResolveServerRequest {
        workspace_id: "ws-1".to_string(),
        thread_id: "th-1".to_string(),
        id: JsonRpcLiteId::Number(77),
        response: cowork_protocol::ServerRequestReceiptResponse::Approval { approved: true },
    }));
    assert!(
        state.thread_runtime_by_id["th-1"]
            .interaction_errors
            .is_empty()
    );

    state.apply_store_event(StoreEvent::WsServerResponseResult {
        workspace_id: "ws-1".to_string(),
        request_id: JsonRpcLiteId::Number(77),
        ok: true,
        error: None,
    });
    assert!(
        state.thread_runtime_by_id["th-1"]
            .pending_interactions
            .is_empty()
    );
}

#[test]
fn restore_backup_checkpoint_and_diagnostics_actions_emit_expected_commands() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));

    state.dispatch(Action::Settings(SettingsAction::RestoreBackupCheckpoint {
        workspace_id: "ws-1".to_string(),
        target_session_id: "sess-1".to_string(),
        checkpoint_id: None,
    }));
    let restore_params = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. }
                if method == "cowork/backups/workspace/restore" =>
            {
                Some(params.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(restore_params["targetSessionId"], "sess-1");
    assert!(restore_params.get("checkpointId").is_none());

    let bundle = DiagnosticsBundleState {
        path: "/tmp/diag.json".to_string(),
        created_at: "2026-11-15T00:00:00Z".to_string(),
        summary: "ok".to_string(),
        upload_configured: true,
        upload_enabled: true,
        ..Default::default()
    };
    state.apply_store_event(StoreEvent::DiagnosticsBundleUpdated(Some(bundle.clone())));
    assert_eq!(state.diagnostics_bundle, Some(bundle));

    state.dispatch(Action::Settings(SettingsAction::OpenLogsFolder));
    state.dispatch(Action::Settings(SettingsAction::UploadDiagnosticsBundle {
        path: None,
        confirmed: true,
    }));
    state.dispatch(Action::Settings(SettingsAction::RevokeAllTrustedPhones));
    assert!(
        state
            .services
            .emitted_native_commands
            .iter()
            .any(|c| matches!(c, NativeCommand::OpenLogsFolder))
    );
    assert!(
        state
            .services
            .emitted_native_commands
            .iter()
            .any(|c| matches!(
                c,
                NativeCommand::UploadDiagnosticsBundle {
                    path: Some(p),
                    confirmed: true,
                } if p == "/tmp/diag.json"
            ))
    );
    assert!(
        state
            .services
            .emitted_native_commands
            .iter()
            .any(|c| matches!(c, NativeCommand::RevokeAllTrustedPhones))
    );
}

#[test]
fn agent_profiles_and_memory_schemas_match_server() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 1,
        method: "cowork/agentProfiles/catalog/read".to_string(),
        result: Ok(json!({
            "event": {
                "type": "agent_profiles_catalog",
                "sessionId": "s-1",
                "catalog": {
                    "profiles": [
                        {
                            "scope": "global",
                            "builtIn": false,
                            "locked": false,
                            "effective": true,
                            "shadowed": false,
                            "workspaceDisabled": true,
                            "profile": {
                                "version": 1,
                                "id": "reviewer",
                                "displayName": "Code Reviewer",
                                "description": "Checks correctness",
                                "enabled": true,
                                "baseRole": "reviewer",
                                "prompt": "Review carefully.",
                                "allowedBuiltInTools": ["read_file"],
                                "allowedMcpServers": ["github"],
                                "skillNames": ["rust-audit"],
                                "model": "anthropic/claude-sonnet-4-5",
                                "reasoningEffort": "high"
                            }
                        }
                    ],
                    "effectiveProfiles": [],
                    "diagnostics": [
                        {
                            "scope": "workspace",
                            "path": "/tmp/demo/.cowork/agent-profiles/bad.json",
                            "severity": "warning",
                            "message": "Invalid profile JSON"
                        }
                    ],
                    "roots": {
                        "globalDir": "/tmp/.cowork/agent-profiles",
                        "workspaceDir": "/tmp/demo/.cowork/agent-profiles"
                    }
                }
            }
        })),
    });

    assert_eq!(state.agent_profiles_catalog.profiles.len(), 1);
    assert_eq!(
        state.agent_profiles_catalog.profiles[0].workspace_disabled,
        Some(true)
    );
    assert_eq!(state.agent_profiles_catalog.diagnostics.len(), 1);
    assert_eq!(
        state
            .agent_profiles_catalog
            .roots
            .as_ref()
            .map(|r| r.workspace_dir.as_str()),
        Some("/tmp/demo/.cowork/agent-profiles")
    );
    assert_eq!(state.subagents.len(), 1);
    assert_eq!(state.subagents[0].name, "Code Reviewer");
    assert_eq!(state.subagents[0].scope.as_deref(), Some("global"));
    assert_eq!(state.subagents[0].tool_preset.as_deref(), Some("reviewer"));

    state.dispatch(Action::Settings(SettingsAction::UpsertAgentProfile {
        workspace_id: "ws-1".to_string(),
        input: AgentProfileUpsertInputWire {
            scope: "workspace".to_string(),
            id: "auditor".to_string(),
            display_name: "Security Auditor".to_string(),
            description: "Finds security issues".to_string(),
            enabled: true,
            base_role: "explorer".to_string(),
            prompt: "Audit carefully".to_string(),
            allowed_built_in_tools: vec!["read_file".to_string()],
            allowed_mcp_servers: vec![],
            skill_names: vec!["sec".to_string()],
            model: None,
            reasoning_effort: Some("medium".to_string()),
            default_task_type: None,
            default_context_mode: None,
        },
    }));
    let upsert_params = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. }
                if method == "cowork/agentProfiles/upsert" =>
            {
                Some(params.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(upsert_params["profile"]["version"], 1);
    assert_eq!(upsert_params["profile"]["displayName"], "Security Auditor");
    assert_eq!(upsert_params["profile"]["baseRole"], "explorer");
    assert!(upsert_params["profile"].get("model").is_none());

    state.dispatch(Action::Settings(
        SettingsAction::SetAgentProfileWorkspaceAvailability {
            workspace_id: "ws-1".to_string(),
            id: "reviewer".to_string(),
            disabled: false,
        },
    ));
    let avail_params = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. }
                if method == "cowork/agentProfiles/workspaceAvailability/set" =>
            {
                Some(params.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(avail_params["id"], "reviewer");
    assert_eq!(avail_params["disabled"], false);

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 2,
        method: "cowork/memory/list".to_string(),
        result: Ok(json!({
            "event": {
                "type": "memory_list",
                "scope": null,
                "memories": [
                    {
                        "id": "mem-ws",
                        "scope": "workspace",
                        "content": "Use Bun in this repo",
                        "createdAt": "2026-11-15T00:00:00Z",
                        "updatedAt": "2026-11-15T01:00:00Z"
                    },
                    {
                        "id": "mem-user",
                        "scope": "user",
                        "content": "Prefer concise answers",
                        "createdAt": "2026-11-15T00:00:00Z",
                        "updatedAt": "2026-11-15T02:00:00Z"
                    }
                ]
            }
        })),
    });
    assert_eq!(state.scoped_memories.len(), 2);
    assert_eq!(state.memory_entries.len(), 2);
    assert_eq!(state.memory_entries[0].key, "mem-ws");
    assert!(state.memory_entries[0].updated_at.is_some());

    // Scoped list for "user" updates user entries without dropping workspace entries.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 3,
        method: "cowork/memory/list".to_string(),
        result: Ok(json!({
            "event": {
                "type": "memory_list",
                "scope": "user",
                "memories": [
                    {
                        "id": "mem-user",
                        "scope": "user",
                        "content": "Updated user preference",
                        "createdAt": "2026-11-15T00:00:00Z",
                        "updatedAt": "2026-11-15T03:00:00Z"
                    }
                ]
            }
        })),
    });
    assert_eq!(state.scoped_memories.len(), 2);
    assert!(state.scoped_memories.iter().any(|m| m.id == "mem-ws"));

    state.dispatch(Action::Settings(SettingsAction::UpsertMemory {
        workspace_id: "ws-1".to_string(),
        key: "mem-user".to_string(),
        content: "New user memory".to_string(),
    }));
    let mem_upsert = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. } if method == "cowork/memory/upsert" => {
                Some(params.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(mem_upsert["scope"], "user");
    assert_eq!(mem_upsert["mode"], "upsert");
    assert_eq!(mem_upsert["id"], "mem-user");
}

#[test]
fn plugins_skills_and_mcp_schemas_match_server() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 10,
        method: "cowork/plugins/catalog/read".to_string(),
        result: Ok(json!({
            "event": {
                "type": "plugins_catalog",
                "sessionId": "s-1",
                "catalog": {
                    "plugins": [
                        {
                            "id": "plug-a",
                            "name": "plug-a",
                            "displayName": "Plugin Alpha",
                            "description": "Tools for alpha",
                            "scope": "user",
                            "discoveryKind": "marketplace",
                            "installed": true,
                            "enabled": true,
                            "version": "1.2.0",
                            "updateAvailable": null,
                            "skills": [{ "name": "alpha-skill" }],
                            "mcpServers": ["alpha-mcp"],
                            "apps": [],
                            "warnings": []
                        }
                    ],
                    "availablePlugins": [
                        {
                            "id": "plug-b",
                            "name": "plug-b",
                            "displayName": "Plugin Beta"
                        }
                    ],
                    "warnings": ["partial refresh"]
                }
            }
        })),
    });
    assert_eq!(state.plugins.len(), 1);
    assert_eq!(state.plugins[0].name, "plug-a");
    assert_eq!(state.plugins[0].display_label(), "Plugin Alpha");
    assert_eq!(state.plugins[0].scope.as_deref(), Some("user"));
    assert_eq!(state.plugins[0].skill_count, 1);
    assert_eq!(state.plugins[0].mcp_count, 1);
    assert_eq!(state.available_plugins.len(), 1);
    assert_eq!(state.plugin_catalog_warnings, vec!["partial refresh"]);

    // Scoped plugin disable inherits "user" scope from parsed plugin summary.
    state.dispatch(Action::Settings(SettingsAction::SetPluginEnabled {
        workspace_id: "ws-1".to_string(),
        id: "plug-a".to_string(),
        enabled: false,
    }));
    let plugin_disable = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. } if method == "cowork/plugins/disable" => {
                Some(params.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(plugin_disable["pluginId"], "plug-a");
    assert_eq!(plugin_disable["scope"], "user");

    // Plugin mutation multi-event array updates plugins, skills_catalog, and mcp_servers together.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 11,
        method: "cowork/plugins/disable".to_string(),
        result: Ok(json!({
            "events": [
                {
                    "type": "plugins_catalog",
                    "catalog": {
                        "plugins": [
                            {
                                "id": "plug-a",
                                "name": "plug-a",
                                "displayName": "Plugin Alpha",
                                "description": "Tools for alpha",
                                "scope": "user",
                                "enabled": false,
                                "skills": [],
                                "mcpServers": [],
                                "warnings": []
                            }
                        ],
                        "availablePlugins": [],
                        "warnings": []
                    }
                },
                {
                    "type": "skills_catalog",
                    "catalog": {
                        "scopes": [{ "scope": "workspace", "writable": true, "readable": true }],
                        "installations": [
                            {
                                "installationId": "inst-1",
                                "name": "custom-skill",
                                "description": "Custom skill",
                                "scope": "user",
                                "enabled": true,
                                "diagnostics": []
                            }
                        ],
                        "effectiveSkills": [
                            {
                                "installationId": "inst-1",
                                "name": "custom-skill",
                                "description": "Custom skill",
                                "scope": "user",
                                "enabled": true,
                                "diagnostics": []
                            }
                        ],
                        "availableSkills": [{ "id": "avail-1", "name": "avail-skill" }]
                    }
                },
                {
                    "type": "mcp_servers",
                    "userServers": [
                        {
                            "name": "github",
                            "transport": "http",
                            "enabled": true
                        }
                    ],
                    "workspaceServers": []
                }
            ]
        })),
    });
    assert!(!state.plugins[0].enabled);
    assert_eq!(state.skill_installations.len(), 1);
    assert_eq!(state.available_skills.len(), 1);
    assert_eq!(state.skills.len(), 1);
    assert_eq!(state.skills[0].installation_id.as_deref(), Some("inst-1"));
    assert_eq!(state.mcp_servers.len(), 1);
    assert_eq!(state.mcp_servers[0].source.as_deref(), Some("user"));

    state.dispatch(Action::Settings(SettingsAction::UpsertScopedMcpServer {
        workspace_id: "ws-1".to_string(),
        name: "github-enterprise".to_string(),
        source: "user".to_string(),
        previous_name: Some("github".to_string()),
        server: json!({ "transport": { "type": "http", "url": "https://example.com" } }),
    }));
    let mcp_upsert = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. }
                if method == "cowork/mcp/server/upsert" =>
            {
                Some(params.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(mcp_upsert["source"], "user");
    assert_eq!(mcp_upsert["previousName"], "github");
    assert_eq!(mcp_upsert["server"]["name"], "github-enterprise");
}

#[test]
fn child_routing_defaults_subagent_colon_delimiter_and_partial_catalogs() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), WsConnectionState::Connected);

    // 1. UpdateWorkspaceDefaults syncs child model routing fields + remaps server keys.
    state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: "ws-1".to_string(),
        defaults: json!({
            "defaultChildModelRoutingMode": "custom",
            "defaultPreferredChildModel": "claude-haiku-4-5",
            "defaultPreferredChildModelRef": "anthropic:claude-haiku-4-5",
            "defaultAllowedChildModelRefs": ["anthropic:claude-haiku-4-5", "openai:gpt-4.1-mini"],
            "defaultBackupsEnabled": false
        }),
    }));
    let (defaults_rpc_id, params) = state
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
            } if method == "cowork/session/defaults/apply" => Some((*request_id, params.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(params["config"]["childModelRoutingMode"], "custom");
    assert_eq!(params["config"]["preferredChildModel"], "claude-haiku-4-5");
    assert_eq!(
        params["config"]["preferredChildModelRef"],
        "anthropic:claude-haiku-4-5"
    );
    assert_eq!(
        params["config"]["allowedChildModelRefs"],
        json!(["anthropic:claude-haiku-4-5", "openai:gpt-4.1-mini"])
    );
    assert_eq!(params["config"]["backupsEnabled"], false);
    assert!(
        params["config"]
            .get("defaultPreferredChildModelRef")
            .is_none()
    );
    let ws = state.workspaces.iter().find(|w| w.id == "ws-1").unwrap();
    assert_eq!(
        ws.default_child_model_routing_mode.as_deref(),
        Some("custom")
    );
    assert_eq!(
        ws.default_preferred_child_model.as_deref(),
        Some("claude-haiku-4-5")
    );
    assert_eq!(
        ws.default_preferred_child_model_ref.as_deref(),
        Some("anthropic:claude-haiku-4-5")
    );
    assert_eq!(
        ws.default_allowed_child_model_refs,
        vec![
            "anthropic:claude-haiku-4-5".to_string(),
            "openai:gpt-4.1-mini".to_string()
        ]
    );
    assert!(!ws.default_backups_enabled);

    // Acknowledge the initial defaults mutation before testing a subsequent server push.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: defaults_rpc_id,
        method: "cowork/session/defaults/apply".to_string(),
        result: Ok(json!({
            "event": {
                "type": "session_config",
                "config": {
                    "childModelRoutingMode": "custom",
                    "preferredChildModel": "claude-haiku-4-5",
                    "preferredChildModelRef": "anthropic:claude-haiku-4-5",
                    "allowedChildModelRefs": ["anthropic:claude-haiku-4-5", "openai:gpt-4.1-mini"],
                    "backupsEnabled": false
                }
            }
        })),
    });

    // Incoming session_config syncs updated defaults back onto WorkspaceRecord.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "cowork/control/event".to_string(),
        params: json!({
            "type": "session_config",
            "config": {
                "childModelRoutingMode": "inherit",
                "preferredChildModel": "gpt-4.1",
                "preferredChildModelRef": "openai:gpt-4.1",
                "allowedChildModelRefs": ["openai:gpt-4.1"],
                "backupsEnabled": true
            }
        }),
    });
    let ws = state.workspaces.iter().find(|w| w.id == "ws-1").unwrap();
    assert_eq!(
        ws.default_child_model_routing_mode.as_deref(),
        Some("inherit")
    );
    assert_eq!(ws.default_preferred_child_model.as_deref(), Some("gpt-4.1"));
    assert_eq!(
        ws.default_preferred_child_model_ref.as_deref(),
        Some("openai:gpt-4.1")
    );
    assert_eq!(
        ws.default_allowed_child_model_refs,
        vec!["openai:gpt-4.1".to_string()]
    );
    assert!(ws.default_backups_enabled);

    // 2. Colon provider delimiter parsing + UpsertSubagent preservation of existing fields.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 21,
        method: "cowork/agentProfiles/catalog/read".to_string(),
        result: Ok(json!({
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
                                "id": "reviewer",
                                "displayName": "Reviewer",
                                "description": "Review code",
                                "enabled": false,
                                "baseRole": "reviewer",
                                "prompt": "Old prompt",
                                "allowedBuiltInTools": ["read_file"],
                                "allowedMcpServers": ["github"],
                                "skillNames": ["rust-audit"],
                                "model": "anthropic:claude-sonnet-4-5"
                            }
                        },
                        {
                            "scope": "workspace",
                            "effective": true,
                            "shadowed": false,
                            "profile": {
                                "version": 1,
                                "id": "local-ollama",
                                "displayName": "Local",
                                "description": "",
                                "enabled": true,
                                "baseRole": "worker",
                                "prompt": "",
                                "allowedBuiltInTools": [],
                                "allowedMcpServers": [],
                                "skillNames": [],
                                "model": "llama3:8b"
                            }
                        }
                    ]
                }
            }
        })),
    });
    assert_eq!(state.subagents[0].provider.as_deref(), Some("anthropic"));
    assert_eq!(state.subagents[1].provider, None);

    let mut updated = state.subagents[0].clone();
    updated.system_prompt = "New prompt".to_string();
    state.dispatch(Action::Settings(SettingsAction::UpsertSubagent {
        workspace_id: "ws-1".to_string(),
        profile: updated,
    }));
    let subagent_upsert = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. }
                if method == "cowork/agentProfiles/upsert" =>
            {
                Some(params.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(subagent_upsert["profile"]["enabled"], false);
    assert_eq!(
        subagent_upsert["profile"]["allowedMcpServers"],
        json!(["github"])
    );
    assert_eq!(
        subagent_upsert["profile"]["skillNames"],
        json!(["rust-audit"])
    );

    // 3. Partial marketplace responses preserve un-installed entries.
    state.available_plugins = vec![json!({ "id": "plug-a" }), json!({ "id": "plug-keep" })];
    state.available_skills = vec![
        json!({ "name": "skill-a" }),
        json!({ "name": "skill-keep" }),
    ];
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 22,
        method: "cowork/plugins/install".to_string(),
        result: Ok(json!({
            "events": [
                {
                    "type": "plugins_catalog",
                    "availablePluginsPartial": true,
                    "catalog": {
                        "plugins": [{ "id": "plug-a", "name": "plug-a" }],
                        "availablePlugins": [],
                        "warnings": []
                    }
                },
                {
                    "type": "skills_catalog",
                    "availableSkillsPartial": true,
                    "catalog": {
                        "scopes": [],
                        "installations": [{ "installationId": "i1", "name": "skill-a" }],
                        "effectiveSkills": [],
                        "availableSkills": []
                    }
                }
            ]
        })),
    });
    assert_eq!(state.available_plugins, vec![json!({ "id": "plug-keep" })]);
    assert_eq!(
        state.available_skills,
        vec![json!({ "name": "skill-keep" })]
    );

    // 4. Clearing memory/skill/toolCalling defaults strips both desktop & server keys.
    state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: "ws-1".to_string(),
        defaults: json!({
            "memoryGenerationModel": "openai:gpt-4.1-mini",
            "skillImprovementModel": "anthropic:claude-sonnet-4-5",
            "defaultToolCalling": { "enabled": true }
        }),
    }));
    {
        let ws = state.workspaces.iter().find(|w| w.id == "ws-1").unwrap();
        assert_eq!(ws.defaults["memoryGenerationModel"], "openai:gpt-4.1-mini");
        assert_eq!(
            ws.defaults["defaultMemoryGenerationModel"],
            "openai:gpt-4.1-mini"
        );
        assert_eq!(
            ws.defaults["skillImprovementModel"],
            "anthropic:claude-sonnet-4-5"
        );
        assert_eq!(ws.defaults["toolCalling"]["enabled"], true);
    }
    state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: "ws-1".to_string(),
        defaults: json!({
            "clearMemoryGenerationModel": true,
            "clearSkillImprovementModel": true,
            "clearToolCalling": true
        }),
    }));
    {
        let ws = state.workspaces.iter().find(|w| w.id == "ws-1").unwrap();
        for cleared_key in [
            "memoryGenerationModel",
            "defaultMemoryGenerationModel",
            "clearMemoryGenerationModel",
            "skillImprovementModel",
            "defaultSkillImprovementModel",
            "clearSkillImprovementModel",
            "toolCalling",
            "defaultToolCalling",
            "clearToolCalling",
        ] {
            assert!(
                ws.defaults.get(cleared_key).is_none(),
                "expected {cleared_key} cleared from ws.defaults"
            );
        }
    }
    let clear_defaults_req = state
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
        clear_defaults_req["config"]["clearMemoryGenerationModel"],
        json!(true)
    );
    assert_eq!(
        clear_defaults_req["config"]["clearSkillImprovementModel"],
        json!(true)
    );
    assert_eq!(
        clear_defaults_req["config"]["clearToolCalling"],
        json!(true)
    );
}

#[test]
fn ws_server_response_result_clears_ask_buffers_only_on_ok() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        ..Default::default()
    });
    let req_id = JsonRpcLiteId::String("ask-req-1".to_string());
    state.thread_runtime_by_id.insert(
        "th-1".to_string(),
        ThreadRuntime {
            pending_interactions: vec![ChatInteraction::UserInput {
                request_id: req_id.clone(),
                item_id: "item-ask-1".to_string(),
                questions: json!([{
                    "id": "q1",
                    "question": "Pick one",
                    "options": ["A", "B"],
                }]),
            }],
            ..Default::default()
        },
    );
    state
        .chat_ui
        .ask_active_question_idx
        .insert("ask-req-1".to_string(), 1);
    state.chat_ui.ask_text_edits.insert(
        "ask-req-1:q1".to_string(),
        rune::TextEdit::new("custom draft"),
    );
    state
        .chat_ui
        .ask_selected_options
        .insert("ask-req-1:q1".to_string(), vec!["A".to_string()]);

    state.apply_store_event(StoreEvent::WsServerResponseResult {
        workspace_id: "ws-1".to_string(),
        request_id: req_id.clone(),
        ok: false,
        error: Some("Disconnected".to_string()),
    });
    assert_eq!(
        state.chat_ui.ask_active_question_idx.get("ask-req-1"),
        Some(&1)
    );
    assert_eq!(
        state
            .chat_ui
            .ask_text_edits
            .get("ask-req-1:q1")
            .map(|te| te.text.as_str()),
        Some("custom draft")
    );

    state.apply_store_event(StoreEvent::WsServerResponseResult {
        workspace_id: "ws-1".to_string(),
        request_id: req_id,
        ok: true,
        error: None,
    });
    assert!(
        !state
            .chat_ui
            .ask_active_question_idx
            .contains_key("ask-req-1")
    );
    assert!(!state.chat_ui.ask_text_edits.contains_key("ask-req-1:q1"));
    assert!(
        !state
            .chat_ui
            .ask_selected_options
            .contains_key("ask-req-1:q1")
    );
}

#[test]
fn mcp_server_catalog_entry_preserves_plugin_transport_and_auth() {
    let mut state = AppState::default();
    let evt = json!({
        "type": "mcp_servers",
        "sessionId": "s-1",
        "servers": [
            {
                "name": "linear",
                "transport": { "type": "http", "url": "https://mcp.linear.app/mcp" },
                "enabled": true,
                "auth": { "type": "oauth" },
                "source": "plugin",
                "inherited": false,
                "authMode": "oauth_pending",
                "authScope": "user",
                "authMessage": "Sign in required",
                "pluginId": "linear@official",
                "pluginName": "linear",
                "pluginDisplayName": "Linear",
                "pluginScope": "user",
                "authState": { "status": "needs_authorization", "message": "Sign in required" }
            },
            {
                "name": "broken-sse",
                "transport": { "type": "sse", "url": "https://example.com/sse" },
                "enabled": true,
                "source": "user",
                "inherited": true,
                "authMode": "error",
                "authScope": "user",
                "authMessage": "Token expired",
                "authState": { "status": "expired", "message": "Token expired" }
            }
        ]
    });

    state.reduce_cowork_event("ws-1", &evt, 1);
    assert_eq!(state.mcp_servers.len(), 2);

    let linear = &state.mcp_servers[0];
    assert_eq!(linear.name, "linear");
    assert_eq!(linear.transport, "http");
    assert_eq!(linear.source.as_deref(), Some("plugin"));
    assert_eq!(linear.plugin_id.as_deref(), Some("linear@official"));
    assert_eq!(linear.plugin_scope.as_deref(), Some("user"));
    assert_eq!(linear.plugin_display_name.as_deref(), Some("Linear"));
    assert_eq!(linear.auth_mode.as_deref(), Some("oauth_pending"));
    assert_eq!(linear.auth_status.as_deref(), Some("oauth_pending"));
    assert_eq!(linear.auth_message.as_deref(), Some("Sign in required"));
    assert!(!linear.inherited);
    assert_eq!(
        linear
            .config
            .pointer("/transport/url")
            .and_then(Value::as_str),
        Some("https://mcp.linear.app/mcp")
    );

    let broken = &state.mcp_servers[1];
    assert_eq!(broken.transport, "sse");
    assert_eq!(broken.source.as_deref(), Some("user"));
    assert!(broken.inherited);
    assert_eq!(broken.error.as_deref(), Some("Token expired"));
}

#[test]
fn plugin_mcp_actions_forward_plugin_metadata_and_handle_validation_and_auth() {
    let mut state = AppState::default();
    state.workspaces.push(WorkspaceRecord {
        id: "ws-1".to_string(),
        name: "Demo".to_string(),
        path: "/tmp/ws-1".to_string(),
        ..Default::default()
    });
    state.active_workspace_id = Some("ws-1".to_string());
    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), WsConnectionState::Connected);
    state.reduce_cowork_event(
        "ws-1",
        &json!({
            "type": "mcp_servers",
            "servers": [{
                "name": "github",
                "transport": { "type": "http", "url": "https://api.github.com/mcp" },
                "enabled": true,
                "source": "plugin",
                "inherited": false,
                "authMode": "missing",
                "authScope": "workspace",
                "authMessage": "Sign in",
                "pluginId": "github@corp",
                "pluginScope": "workspace",
                "authState": { "status": "not_configured" }
            }]
        }),
        1,
    );

    let before = state.services.emitted_ws_commands.len();
    state.dispatch(Action::Settings(SettingsAction::SetMcpServerEnabled {
        workspace_id: "ws-1".to_string(),
        name: "github".to_string(),
        source: "plugin".to_string(),
        enabled: false,
    }));
    state.dispatch(Action::Settings(SettingsAction::SetMcpServerApiKey {
        workspace_id: "ws-1".to_string(),
        name: "github".to_string(),
        source: "plugin".to_string(),
        api_key: "secret-key".to_string(),
    }));
    state.dispatch(Action::Settings(SettingsAction::ValidateMcpServer {
        workspace_id: "ws-1".to_string(),
        name: "github".to_string(),
        source: "plugin".to_string(),
    }));
    state.dispatch(Action::Settings(SettingsAction::AuthorizeMcpOAuth {
        workspace_id: "ws-1".to_string(),
        name: "github".to_string(),
        source: "plugin".to_string(),
    }));
    state.dispatch(Action::Settings(SettingsAction::CompleteMcpOAuthCallback {
        workspace_id: "ws-1".to_string(),
        name: "github".to_string(),
        source: "plugin".to_string(),
        callback_url: "code-123".to_string(),
    }));

    let sent: Vec<(u64, String, Value)> = state.services.emitted_ws_commands[before..]
        .iter()
        .filter_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } => Some((*request_id, method.clone(), params.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(sent.len(), 5);
    for (req_id, method, params) in &sent {
        assert_eq!(params["pluginId"], "github@corp", "{method}");
        assert_eq!(params["pluginScope"], "workspace", "{method}");
        if method == "cowork/mcp/server/validate" {
            state.apply_ws_response(
                "ws-1",
                *req_id,
                method,
                Ok(json!({
                    "event": {
                        "type": "mcp_server_validation",
                        "name": "github",
                        "ok": true,
                        "mode": "http",
                        "message": "3 tools discovered",
                        "toolCount": 3
                    }
                })),
            );
        } else if method == "cowork/mcp/server/auth/authorize" {
            state.apply_ws_response(
                "ws-1",
                *req_id,
                method,
                Ok(json!({
                    "event": {
                        "type": "mcp_server_auth_challenge",
                        "name": "github",
                        "challenge": { "method": "manual", "url": "https://github.com/login", "instructions": "Open browser" }
                    }
                })),
            );
        } else if method == "cowork/mcp/server/auth/callback" {
            state.apply_ws_response(
                "ws-1",
                *req_id,
                method,
                Ok(json!({
                    "event": {
                        "type": "mcp_server_auth_result",
                        "name": "github",
                        "ok": true,
                        "mode": "oauth",
                        "message": "Connected"
                    }
                })),
            );
        }
    }

    assert_eq!(
        state
            .mcp_validation_by_server
            .get("github")
            .and_then(|v| v.get("toolCount"))
            .and_then(Value::as_u64),
        Some(3)
    );
    assert_eq!(state.mcp_servers[0].status.as_deref(), Some("connected"));
    assert_eq!(state.mcp_servers[0].auth_status.as_deref(), Some("oauth"));
    assert_eq!(
        state
            .mcp_auth_challenge
            .as_ref()
            .and_then(|v| v.pointer("/challenge/url"))
            .and_then(Value::as_str),
        Some("https://github.com/login")
    );
    assert_eq!(
        state
            .mcp_auth_result
            .as_ref()
            .and_then(|v| v.get("ok"))
            .and_then(Value::as_bool),
        Some(true)
    );

    state.apply_ws_response(
        "ws-1",
        999,
        "cowork/mcp/list",
        Ok(json!({
            "event": {
                "type": "mcp_servers",
                "servers": [{
                    "name": "local-mcp",
                    "transport": { "type": "stdio", "command": "npx" },
                    "enabled": true,
                    "source": "workspace",
                    "inherited": false,
                    "authMode": "none",
                    "authScope": "workspace",
                    "authMessage": "",
                    "authState": { "status": "not_configured" }
                }]
            }
        })),
    );
    assert_eq!(state.mcp_servers.len(), 1);
    assert_eq!(state.mcp_servers[0].name, "local-mcp");
}

#[test]
fn tool_access_catalogs_bootstrap_and_skills_list_preserves_metadata() {
    let mut state = AppState::default();
    state.workspaces.push(WorkspaceRecord {
        id: "ws-1".to_string(),
        name: "Demo".to_string(),
        path: "/tmp/ws-1".to_string(),
        ..Default::default()
    });
    state.active_workspace_id = Some("ws-1".to_string());
    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), WsConnectionState::Connected);
    state.workspace_runtime_by_id.insert(
        "ws-1".to_string(),
        WorkspaceRuntime {
            server_state: ServerLifecycleState::Running {
                ws_url: "ws://127.0.0.1:7337/ws".to_string(),
                port: 7337,
            },
            ..Default::default()
        },
    );

    let before_init = state.services.emitted_ws_commands.len();
    let init_res: InitializeResult = serde_json::from_value(json!({
        "protocolVersion": "1",
        "serverInfo": { "name": "cowork-server" },
        "capabilities": { "experimentalApi": true },
        "transport": { "type": "websocket", "protocolMode": "jsonrpc-lite" }
    }))
    .unwrap();
    state.apply_store_event(StoreEvent::WsInitialized {
        workspace_id: "ws-1".to_string(),
        epoch: 0,
        result: Box::new(init_res),
    });
    let init_methods: Vec<String> = state.services.emitted_ws_commands[before_init..]
        .iter()
        .filter_map(|cmd| match cmd {
            WsCommand::SendRequest { method, .. } => Some(method.clone()),
            _ => None,
        })
        .collect();
    for required in [
        "cowork/plugins/catalog/read",
        "cowork/skills/catalog/read",
        "cowork/marketplaces/read",
        "cowork/mcp/servers/read",
    ] {
        assert!(
            init_methods.iter().any(|m| m == required),
            "WsInitialized must bootstrap {required}"
        );
    }

    let before_nav = state.services.emitted_ws_commands.len();
    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::ToolAccess,
    ))));
    let nav_methods: Vec<String> = state.services.emitted_ws_commands[before_nav..]
        .iter()
        .filter_map(|cmd| match cmd {
            WsCommand::SendRequest { method, .. } => Some(method.clone()),
            _ => None,
        })
        .collect();
    for required in [
        "cowork/plugins/catalog/read",
        "cowork/skills/catalog/read",
        "cowork/marketplaces/read",
        "cowork/mcp/servers/read",
    ] {
        assert!(
            nav_methods.iter().any(|m| m == required),
            "Opening Tool Access must refresh {required}"
        );
    }

    state.reduce_cowork_event(
        "ws-1",
        &json!({
            "type": "skills_catalog",
            "catalog": {
                "installations": [{
                    "installationId": "inst-user-1",
                    "name": "pdf-reader",
                    "scope": "user",
                    "source": "marketplace",
                    "version": "1.2.0"
                }],
                "effectiveSkills": [{
                    "id": "sk-pdf",
                    "installationId": "inst-user-1",
                    "name": "pdf-reader",
                    "description": "Reads PDFs",
                    "scope": "user",
                    "enabled": true,
                    "source": "marketplace",
                    "version": "1.2.0"
                }]
            }
        }),
        1,
    );
    state.reduce_cowork_event(
        "ws-1",
        &json!({
            "type": "skills_list",
            "skills": [{
                "name": "pdf-reader",
                "description": "Reads PDFs",
                "enabled": false
            }]
        }),
        2,
    );
    assert_eq!(state.skills.len(), 1);
    assert_eq!(state.skills[0].scope, "user");
    assert_eq!(
        state.skills[0].installation_id.as_deref(),
        Some("inst-user-1")
    );
    assert_eq!(state.skills[0].source.as_deref(), Some("marketplace"));
    assert_eq!(state.skills[0].version.as_deref(), Some("1.2.0"));
    assert!(!state.skills[0].enabled);
}

#[test]
fn provider_catalog_and_status_parse_live_server_payloads() {
    let mut state = AppState::default();
    state.apply_ws_response(
        "ws-1",
        1,
        "cowork/provider/catalog/read",
        Ok(json!({
            "event": {
                "type": "provider_catalog",
                "sessionId": "s-1",
                "all": [{
                    "id": "openai",
                    "name": "OpenAI",
                    "defaultModel": "gpt-5.4",
                    "state": "ready",
                    "models": [{
                        "id": "gpt-5.4",
                        "displayName": "GPT-5.4",
                        "knowledgeCutoff": "2025-03",
                        "supportsImageInput": true,
                        "reasoning": {
                            "defaultEffort": "medium",
                            "availableEfforts": ["low", "medium", "high"]
                        }
                    }, {
                        "id": "gpt-custom-e2e",
                        "displayName": "Custom E2E",
                        "runtimeOptions": { "source": "custom" }
                    }]
                }],
                "default": { "openai": "gpt-5.4" },
                "connected": ["openai"]
            }
        })),
    );
    assert_eq!(state.provider_catalog.len(), 1);
    assert_eq!(state.provider_catalog[0].id, "openai");
    assert!(state.provider_catalog[0].configured);
    assert_eq!(state.provider_catalog[0].models.len(), 2);
    assert_eq!(state.provider_catalog[0].models[0].name, "GPT-5.4");
    assert!(!state.provider_catalog[0].models[0].custom);
    assert!(state.provider_catalog[0].models[0].enabled);
    assert!(state.provider_catalog[0].models[0].supports_reasoning);
    assert_eq!(state.provider_catalog[0].models[1].id, "gpt-custom-e2e");
    assert!(state.provider_catalog[0].models[1].custom);
    assert_eq!(
        state.provider_catalog[0].models[0].reasoning_efforts,
        vec!["low", "medium", "high"]
    );
    assert_eq!(
        state.provider_catalog[0].models[0]
            .default_reasoning_effort
            .as_deref(),
        Some("medium")
    );
    assert_eq!(
        state.provider_catalog[0].models[1].default_reasoning_effort,
        None
    );
    assert_eq!(
        state
            .default_model_by_provider
            .get("openai")
            .map(String::as_str),
        Some("gpt-5.4")
    );

    state.apply_ws_response(
        "ws-1",
        2,
        "cowork/provider/status/refresh",
        Ok(json!({
            "event": {
                "type": "provider_status",
                "sessionId": "s-1",
                "providers": [{
                    "provider": "openai",
                    "authorized": true,
                    "verified": true,
                    "mode": "api_key",
                    "account": null,
                    "message": "Configured via API key",
                    "checkedAt": "2026-01-01T00:00:00Z",
                    "methodId": "api_key",
                    "savedApiKeyMasks": {
                        "exa_api_key": "exa-...tool",
                        "api_key": "sk-...mock"
                    }
                }, {
                    "provider": "google",
                    "authorized": false,
                    "verified": false,
                    "savedApiKeyMasks": {
                        "exa_api_key": "exa-...only"
                    }
                }]
            }
        })),
    );
    let statuses = &state.workspace_runtime_by_id["ws-1"].provider_statuses;
    assert_eq!(statuses.len(), 2);
    assert_eq!(statuses[0].provider, "openai");
    assert!(statuses[0].connected);
    assert!(statuses[0].healthy);
    assert_eq!(statuses[0].auth_method.as_deref(), Some("api_key"));
    assert_eq!(
        statuses[0].detail.as_deref(),
        Some("Configured via API key")
    );
    assert_eq!(
        statuses[0].saved_api_key_mask.as_deref(),
        Some("sk-...mock")
    );
    assert_eq!(statuses[1].provider, "google");
    assert!(statuses[1].saved_api_key_mask.is_none());
}

#[test]
fn public_catalog_ready_state_without_credentials_is_not_configured() {
    let mut state = AppState::default();
    state.apply_ws_response(
        "ws-1",
        1,
        "cowork/provider/catalog/read",
        Ok(json!({
            "event": {
                "type": "provider_catalog",
                "sessionId": "s-1",
                "all": [
                    { "id": "opencode-go", "name": "OpenCode Go", "defaultModel": "m", "state": "ready", "models": [] },
                    { "id": "google", "name": "Google", "defaultModel": "g", "state": "ready", "models": [] }
                ],
                "default": {},
                "connected": ["google"]
            }
        })),
    );
    assert!(!state.provider_catalog[0].configured);
    assert!(state.provider_catalog[1].configured);
}

#[test]
fn wave2_zoom_window_commands_and_shared_core_swap() {
    let mut main_state = AppState::default();
    assert!((main_state.ui_scale - DEFAULT_UI_SCALE).abs() < f32::EPSILON);

    for _ in 0..20 {
        main_state.dispatch(Action::Shell(ShellAction::ZoomIn));
    }
    assert!((main_state.ui_scale - MAX_UI_SCALE).abs() < f32::EPSILON);

    for _ in 0..25 {
        main_state.apply_store_event(StoreEvent::MenuInvoked("zoom_out".to_string()));
    }
    assert!((main_state.ui_scale - MIN_UI_SCALE).abs() < f32::EPSILON);

    main_state.apply_store_event(StoreEvent::MenuInvoked("reset_zoom".to_string()));
    assert!((main_state.ui_scale - DEFAULT_UI_SCALE).abs() < f32::EPSILON);

    assert_eq!(
        main_state.desktop_settings.quick_chat_shortcut,
        "CommandOrControl+Shift+Space"
    );

    main_state.apply_store_event(StoreEvent::QuickChatToggled);
    main_state.apply_store_event(StoreEvent::MenuInvoked("open_quick_chat".to_string()));
    main_state.apply_store_event(StoreEvent::MenuInvoked("open_utility".to_string()));
    main_state.apply_store_event(StoreEvent::MenuInvoked("tray_click".to_string()));
    assert_eq!(
        main_state.services.emitted_window_commands,
        vec![
            WindowCommand::ToggleQuickChat,
            WindowCommand::OpenQuickChat,
            WindowCommand::OpenUtility,
            WindowCommand::ToggleUtility,
        ]
    );

    let mut quick_state = AppState {
        window_mode: WindowMode::QuickChat,
        nav: NavigationHistory::default(),
        ..Default::default()
    };
    quick_state.composer_edit = TextEdit::new("local draft");
    quick_state.now_secs = 42.0;

    main_state.workspaces.push(WorkspaceRecord {
        id: "ws-shared".to_string(),
        name: "Shared".to_string(),
        path: "/tmp/shared".to_string(),
        ..Default::default()
    });
    main_state.dispatch(Action::Shell(ShellAction::ZoomIn));
    main_state.swap_shared_core(&mut quick_state);

    assert_eq!(quick_state.window_mode, WindowMode::QuickChat);
    assert_eq!(quick_state.composer_edit.text, "local draft");
    assert_eq!(quick_state.now_secs, 42.0);
    assert_eq!(quick_state.workspaces.len(), 1);
    assert!((quick_state.ui_scale - 1.1).abs() < 1e-5);
    assert!(main_state.workspaces.is_empty());

    let initial_quick_snap = quick_state.nav.current().clone();
    quick_state.dispatch(Action::Shell(ShellAction::FocusMainWindow {
        open_new_chat_workspace: Some("ws-shared".to_string()),
        open_thread_id: None,
    }));
    assert_eq!(quick_state.nav.current(), &initial_quick_snap);
    let focus_target = match quick_state.services.emitted_window_commands.last().cloned() {
        Some(WindowCommand::FocusMain {
            open_new_chat_workspace,
            open_thread_id,
        }) => (open_new_chat_workspace, open_thread_id),
        other => panic!("expected WindowCommand::FocusMain, got {other:?}"),
    };
    assert_eq!(focus_target.0.as_deref(), Some("ws-shared"));
    assert_eq!(focus_target.1, None);

    quick_state.swap_shared_core(&mut main_state);
    assert_eq!(main_state.window_mode, WindowMode::Main);
    assert_eq!(main_state.workspaces.len(), 1);
    main_state.apply_main_focus_nav(focus_target.0, focus_target.1);
    assert_eq!(main_state.nav.current().view, ViewId::Chat);
}

#[test]
fn review127_should_open_in_canvas_matches_markdown_text_config_and_excludes_spreadsheets() {
    let mut state = AppState::default();
    assert!(!state.should_open_in_canvas("notes.markdown"));

    state.feature_flags.insert("canvas".to_string(), true);
    for path in [
        "notes.markdown",
        "README.md",
        ".env",
        ".gitignore",
        "Makefile",
        "src/main.rs",
    ] {
        assert!(
            state.should_open_in_canvas(path),
            "expected Canvas support for {path}"
        );
    }
    for path in [
        "budget.xlsx",
        "sheet.xls",
        "deck.pptx",
        "scan.pdf",
        "img.png",
    ] {
        assert!(
            !state.should_open_in_canvas(path),
            "expected native preview (not Canvas) for {path}"
        );
    }
}

#[test]
fn review127_canvas_revision_rpc_guards_in_flight_transient_errors_and_session_expiry() {
    let rev1 = CanvasDocumentRevision {
        modified_at_ms: 100.0,
        change_time_ms: 100.0,
        size: 12,
        fingerprint: "fp-1".to_string(),
    };
    let rev2 = CanvasDocumentRevision {
        modified_at_ms: 200.0,
        change_time_ms: 200.0,
        size: 15,
        fingerprint: "fp-2".to_string(),
    };
    let make_doc =
        |generation: u64, draft: &str, status: CanvasDocumentStatus| CanvasDocumentSession {
            workspace_id: "ws-1".to_string(),
            document_id: "doc-1".to_string(),
            generation,
            path: "/tmp/note.md".to_string(),
            disk_content: "initial".to_string(),
            draft_content: draft.to_string(),
            edit_revision: 1,
            last_saved_edit_revision: 0,
            truncated: false,
            revision: Some(rev1.clone()),
            status,
            last_saved_at_secs: None,
            dirty_since_secs: Some(10.0),
            last_poll_secs: 10.0,
        };

    // 1. Transport error on `/revision` must preserve dirty_since_secs and Ready status.
    let mut state = AppState {
        canvas_document: Some(make_doc(1, "edited", CanvasDocumentStatus::Ready)),
        ..Default::default()
    };
    state.pending_canvas_rpcs.insert(
        7,
        PendingCanvasRpc {
            document_id: "doc-1".to_string(),
            generation: 1,
            edit_revision: 1,
            target_path: None,
            submitted_content: None,
            preserved_draft: None,
        },
    );
    state.apply_canvas_rpc_error(
        7,
        "cowork/workspace/document/revision",
        &WsRpcError {
            code: -32000,
            message: "timeout".to_string(),
            data: None,
        },
    );
    let doc = state.canvas_document.as_ref().expect("doc kept");
    assert_eq!(doc.dirty_since_secs, Some(10.0));
    assert_eq!(doc.status, CanvasDocumentStatus::Ready);

    // 2. Transient `ok: false` response on `/revision` leaves doc intact (not LoadError/Conflict).
    state.apply_canvas_rpc_response(
        8,
        "cowork/workspace/document/revision",
        &json!({
            "ok": false,
            "documentId": "doc-1",
            "generation": 1,
            "error": { "kind": "io_error", "message": "temporary stat failure" }
        }),
    );
    let doc = state.canvas_document.as_ref().expect("doc kept");
    assert_eq!(doc.dirty_since_secs, Some(10.0));
    assert_eq!(doc.status, CanvasDocumentStatus::Ready);

    // 3. `ok: true` with newer revision must be ignored while `Saving` (in_flight guard).
    state.canvas_document = Some(make_doc(1, "edited", CanvasDocumentStatus::Saving));
    state.apply_canvas_rpc_response(
        9,
        "cowork/workspace/document/revision",
        &json!({
            "ok": true,
            "documentId": "doc-1",
            "generation": 1,
            "revision": rev2,
        }),
    );
    assert_eq!(
        state.canvas_document.as_ref().expect("doc kept").status,
        CanvasDocumentStatus::Saving
    );

    // 4. `session_not_found` sets SaveError when dirty, or triggers reload when clean.
    state.canvas_document = Some(make_doc(1, "edited", CanvasDocumentStatus::Ready));
    state.apply_canvas_rpc_response(
        10,
        "cowork/workspace/document/revision",
        &json!({
            "ok": false,
            "documentId": "doc-1",
            "generation": 1,
            "error": { "kind": "session_not_found", "message": "expired" }
        }),
    );
    assert!(matches!(
        state.canvas_document.as_ref().expect("doc kept").status,
        CanvasDocumentStatus::SaveError {
            kind: Some(ref k),
            ..
        } if k == "session_not_found"
    ));

    state.canvas_document = Some(make_doc(1, "initial", CanvasDocumentStatus::Ready));
    state.apply_canvas_rpc_response(
        11,
        "cowork/workspace/document/revision",
        &json!({
            "ok": false,
            "documentId": "doc-1",
            "generation": 1,
            "error": { "kind": "session_not_found", "message": "expired" }
        }),
    );
    let reloaded = state.canvas_document.as_ref().expect("doc reloaded");
    assert!(reloaded.generation > 1);
    assert_eq!(reloaded.status, CanvasDocumentStatus::Loading);
}
