use cowork_protocol::{
    JSONRPC_PROTOCOL_VERSION, JsonRpcLiteClientMessage, JsonRpcLiteError, JsonRpcLiteId,
    JsonRpcLiteNotification, JsonRpcLiteOutbound, JsonRpcLiteRequest, JsonRpcLiteResponse,
    NAMESPACE_NAMES, PersistedJournalEventView, ThreadTurnProjector, TurnInterruptParams,
    WEBSOCKET_PROTOCOL_VERSION, WEBSOCKET_SUBPROTOCOL, decode_client_message_bytes, error_codes,
    export_protocol_schema_manifest, is_evictable_stream_delta, occurrence_item_id,
    parse_client_message, parse_initialize_params, parse_initialized_params,
    project_tool_retry_compatibility,
};
use serde_json::json;

#[test]
fn outbound_envelopes_omit_jsonrpc_2_0_field() {
    let ok_resp = JsonRpcLiteOutbound::Response(JsonRpcLiteResponse::success(
        JsonRpcLiteId::Number(1),
        json!({"ok": true}),
    ));
    let serialized = serde_json::to_value(&ok_resp).unwrap();
    assert!(serialized.get("jsonrpc").is_none());
    assert_eq!(serialized, json!({"id": 1, "result": {"ok": true}}));

    let err_resp = JsonRpcLiteOutbound::Response(JsonRpcLiteResponse::error(
        Some(JsonRpcLiteId::String("req-9".into())),
        JsonRpcLiteError::new(error_codes::NOT_INITIALIZED, "Not initialized"),
    ));
    let err_val = serde_json::to_value(&err_resp).unwrap();
    assert!(err_val.get("jsonrpc").is_none());
    assert_eq!(
        err_val,
        json!({"id": "req-9", "error": {"code": -32002, "message": "Not initialized"}})
    );

    let notif = JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
        method: "thread/started".into(),
        params: Some(json!({"thread": {"id": "t1"}})),
    });
    let notif_val = serde_json::to_value(&notif).unwrap();
    assert!(notif_val.get("jsonrpc").is_none());
    assert_eq!(
        notif_val,
        json!({"method": "thread/started", "params": {"thread": {"id": "t1"}}})
    );

    let srv_req = JsonRpcLiteOutbound::ServerRequest(JsonRpcLiteRequest {
        id: JsonRpcLiteId::String("srv-1".into()),
        method: "item/commandExecution/requestApproval".into(),
        params: Some(json!({"command": "ls"})),
    });
    let srv_val = serde_json::to_value(&srv_req).unwrap();
    assert!(srv_val.get("jsonrpc").is_none());
}

#[test]
fn inbound_parser_enforces_strict_envelope_and_error_codes() {
    // 1. Parse error (-32700)
    let bad_json = parse_client_message("{not-json");
    let err = bad_json.unwrap_err();
    assert_eq!(err.id, None);
    assert_eq!(err.error.code, error_codes::PARSE_ERROR);
    assert_eq!(err.error.message, "Invalid JSON");

    // Invalid UTF-8 bytes -> Parse error (-32700)
    let bad_utf8 = decode_client_message_bytes(&[0xff, 0xfe]);
    assert_eq!(bad_utf8.unwrap_err().error.code, error_codes::PARSE_ERROR);

    // 2. Non-object / batch array -> Invalid Request (-32600 "Expected object")
    for raw in [
        r#"[{"id":1,"method":"ping"}]"#,
        "42",
        r#""hello""#,
        "null",
        "true",
    ] {
        let res = parse_client_message(raw).unwrap_err();
        assert_eq!(res.id, None);
        assert_eq!(res.error.code, error_codes::INVALID_REQUEST);
        assert_eq!(res.error.message, "Expected object");
    }

    // 3. Rejects "jsonrpc": "2.0" and any unknown top-level envelope key (-32600), preserving valid id
    let with_jsonrpc =
        parse_client_message(r#"{"jsonrpc":"2.0","id":7,"method":"initialize","params":{}}"#)
            .unwrap_err();
    assert_eq!(with_jsonrpc.id, Some(JsonRpcLiteId::Number(7)));
    assert_eq!(with_jsonrpc.error.code, error_codes::INVALID_REQUEST);
    assert_eq!(with_jsonrpc.error.message, "Invalid JSON-RPC-lite envelope");

    let extra_notif_key =
        parse_client_message(r#"{"method":"initialized","extra":123}"#).unwrap_err();
    assert_eq!(extra_notif_key.id, None);
    assert_eq!(extra_notif_key.error.code, error_codes::INVALID_REQUEST);

    // 4. Rejects whitespace-only method
    let blank_method = parse_client_message(r#"{"id":"a","method":"   "}"#).unwrap_err();
    assert_eq!(blank_method.id, Some(JsonRpcLiteId::String("a".into())));
    assert_eq!(blank_method.error.code, error_codes::INVALID_REQUEST);

    // 5. Rejects client response with neither result nor error
    let empty_resp = parse_client_message(r#"{"id":"r1"}"#).unwrap_err();
    assert_eq!(empty_resp.id, Some(JsonRpcLiteId::String("r1".into())));
    assert_eq!(empty_resp.error.code, error_codes::INVALID_REQUEST);

    // 6. Accepts valid request (trimming method), notification, and client response with null result
    let valid_req =
        parse_client_message(r#"{"id":10,"method":"  thread/list  ","params":{"limit":5}}"#)
            .unwrap();
    match valid_req {
        JsonRpcLiteClientMessage::Request(req) => {
            assert_eq!(req.id, JsonRpcLiteId::Number(10));
            assert_eq!(req.method, "thread/list");
            assert_eq!(req.params, Some(json!({"limit": 5})));
        }
        other => panic!("expected request, got {other:?}"),
    }

    let valid_notif = parse_client_message(r#"{"method":"initialized"}"#).unwrap();
    assert!(matches!(
        valid_notif,
        JsonRpcLiteClientMessage::Notification(n) if n.method == "initialized" && n.params.is_none()
    ));

    let null_result_resp = parse_client_message(r#"{"id":"ask-1","result":null}"#).unwrap();
    match null_result_resp {
        JsonRpcLiteClientMessage::ClientResponse(resp) => {
            assert_eq!(resp.id, JsonRpcLiteId::String("ask-1".into()));
            assert_eq!(resp.result, Some(json!(null)));
            assert!(resp.error.is_none());
        }
        other => panic!("expected client response, got {other:?}"),
    }
}

#[test]
fn initialize_and_initialized_params_enforce_strict_schemas() {
    let ok = parse_initialize_params(Some(&json!({
        "clientInfo": { "name": "cowork-cli", "version": "0.1.0" },
        "capabilities": {
            "experimentalApi": true,
            "toolRetryLineage": true,
            "optOutNotificationMethods": ["item/reasoning/delta"]
        }
    })))
    .unwrap();
    assert_eq!(ok.client_info.name, "cowork-cli");
    assert_eq!(
        ok.capabilities.as_ref().and_then(|c| c.tool_retry_lineage),
        Some(true)
    );

    // Missing clientInfo -> -32602
    assert_eq!(
        parse_initialize_params(Some(&json!({}))).unwrap_err().code,
        error_codes::INVALID_PARAMS
    );

    // Unknown field in initialize -> -32602
    assert_eq!(
        parse_initialize_params(Some(&json!({
            "clientInfo": { "name": "cli" },
            "unknownField": true
        })))
        .unwrap_err()
        .code,
        error_codes::INVALID_PARAMS
    );

    // Desktop/Mobile JsonRpcSocket default capabilities (experimentalApi: false, toolRetryLineage: false/true) succeed
    let desktop_default = parse_initialize_params(Some(&json!({
        "clientInfo": { "name": "cowork-desktop", "title": "Cowork Desktop", "version": "0.1.0" },
        "capabilities": { "experimentalApi": false, "toolRetryLineage": true }
    })))
    .unwrap();
    assert_eq!(desktop_default.client_info.name, "cowork-desktop");
    assert_eq!(
        desktop_default
            .capabilities
            .as_ref()
            .and_then(|c| c.experimental_api),
        Some(false)
    );
    assert_eq!(
        desktop_default
            .capabilities
            .as_ref()
            .and_then(|c| c.tool_retry_lineage),
        Some(true)
    );

    let legacy_false = parse_initialize_params(Some(&json!({
        "clientInfo": { "name": "mobile" },
        "capabilities": { "experimentalApi": false, "toolRetryLineage": false }
    })))
    .unwrap();
    assert_eq!(
        legacy_false
            .capabilities
            .as_ref()
            .and_then(|c| c.tool_retry_lineage),
        Some(false)
    );

    // Non-boolean capability or empty optOutNotificationMethods entry -> -32602
    assert_eq!(
        parse_initialize_params(Some(&json!({
            "clientInfo": { "name": "cli" },
            "capabilities": { "experimentalApi": "nope" }
        })))
        .unwrap_err()
        .code,
        error_codes::INVALID_PARAMS
    );
    assert_eq!(
        parse_initialize_params(Some(&json!({
            "clientInfo": { "name": "cli" },
            "capabilities": { "optOutNotificationMethods": ["   "] }
        })))
        .unwrap_err()
        .code,
        error_codes::INVALID_PARAMS
    );

    // initialized accepts None or {} and rejects extra fields
    assert!(parse_initialized_params(None).is_ok());
    assert!(parse_initialized_params(Some(&json!({}))).is_ok());
    assert_eq!(
        parse_initialized_params(Some(&json!({"unexpected": 1})))
            .unwrap_err()
            .code,
        error_codes::INVALID_PARAMS
    );
}

#[test]
fn stream_delta_classification_matches_socket_send_queue_rules() {
    // The TS-era `model_stream_chunk` notification is never emitted and is not special-cased.
    assert!(!is_evictable_stream_delta(
        &json!({"method": "model_stream_chunk", "params": {}})
    ));
    assert!(is_evictable_stream_delta(
        &json!({"method": "item/agentMessage/delta", "params": {"delta": "hi"}})
    ));
    assert!(is_evictable_stream_delta(
        &json!({"method": "item/reasoning/delta", "params": {"delta": "hmm"}})
    ));
    assert!(is_evictable_stream_delta(
        &json!({"method": "legacy", "params": {"type": "agentMessage/delta"}})
    ));

    // Lifecycle, requests, and responses are NEVER evictable deltas
    assert!(!is_evictable_stream_delta(
        &json!({"method": "turn/started", "params": {}})
    ));
    assert!(!is_evictable_stream_delta(
        &json!({"method": "item/started", "params": {}})
    ));
    assert!(!is_evictable_stream_delta(
        &json!({"method": "item/completed", "params": {}})
    ));
    assert!(!is_evictable_stream_delta(
        &json!({"method": "turn/completed", "params": {}})
    ));
    assert!(!is_evictable_stream_delta(
        &json!({"id": "req-1", "method": "item/commandExecution/requestApproval", "params": {}})
    ));
    assert!(!is_evictable_stream_delta(
        &json!({"id": 1, "result": {"ok": true}})
    ));
}

#[test]
fn projector_assigns_occurrence_ids_and_strips_retry_lineage_when_unsupported() {
    assert_eq!(occurrence_item_id("msg-1", 1), "msg-1");
    assert_eq!(occurrence_item_id("msg-1", 2), "msg-1:2");

    let mut projector = ThreadTurnProjector::new();
    projector.handle(&PersistedJournalEventView {
        event_type: "turn/started",
        turn_id: Some("turn-1"),
        item_id: None,
        payload: &json!({"turn": {"id": "turn-1", "status": "inProgress"}}),
    });
    projector.handle(&PersistedJournalEventView {
        event_type: "item/started",
        turn_id: Some("turn-1"),
        item_id: Some("assistant-msg"),
        payload: &json!({"turnId": "turn-1", "item": {"id": "assistant-msg", "type": "agentMessage", "text": ""}}),
    });
    projector.handle(&PersistedJournalEventView {
        event_type: "item/agentMessage/delta",
        turn_id: Some("turn-1"),
        item_id: Some("assistant-msg"),
        payload: &json!({"turnId": "turn-1", "itemId": "assistant-msg", "delta": "First segment"}),
    });
    projector.handle(&PersistedJournalEventView {
        event_type: "item/started",
        turn_id: Some("turn-1"),
        item_id: Some("tool-1"),
        payload: &json!({"turnId": "turn-1", "item": {"id": "tool-1", "type": "toolCall", "toolName": "read"}}),
    });
    projector.handle(&PersistedJournalEventView {
        event_type: "item/started",
        turn_id: Some("turn-1"),
        item_id: Some("assistant-msg"),
        payload: &json!({"turnId": "turn-1", "item": {"id": "assistant-msg", "type": "agentMessage", "text": ""}}),
    });
    projector.handle(&PersistedJournalEventView {
        event_type: "item/agentMessage/delta",
        turn_id: Some("turn-1"),
        item_id: Some("assistant-msg"),
        payload: &json!({"turnId": "turn-1", "itemId": "assistant-msg", "delta": "Second segment"}),
    });
    projector.handle(&PersistedJournalEventView {
        event_type: "turn/completed",
        turn_id: Some("turn-1"),
        item_id: None,
        payload: &json!({"turn": {"id": "turn-1", "status": "completed"}}),
    });

    let turns = projector.build();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].status, "completed");
    assert_eq!(turns[0].items.len(), 3);
    assert_eq!(turns[0].items[0]["id"], "assistant-msg");
    assert_eq!(turns[0].items[0]["text"], "First segment");
    assert_eq!(turns[0].items[1]["id"], "tool-1");
    assert_eq!(turns[0].items[2]["id"], "assistant-msg:2");
    assert_eq!(turns[0].items[2]["text"], "Second segment");

    // Retry lineage stripping
    let tool_payload = json!({
        "method": "item/completed",
        "params": {
            "item": {
                "id": "tc-1",
                "type": "toolCall",
                "toolName": "bash",
                "retryOf": "tc-0",
                "inputDigest": "sha256:abc"
            }
        }
    });
    let stripped = project_tool_retry_compatibility(false, &tool_payload).unwrap();
    assert!(stripped["params"]["item"].get("retryOf").is_none());
    assert!(stripped["params"]["item"].get("inputDigest").is_none());

    let preserved = project_tool_retry_compatibility(true, &tool_payload).unwrap();
    assert_eq!(preserved["params"]["item"]["retryOf"], "tc-0");

    // Hidden retry user message is omitted when unsupported
    let hidden_retry_msg = json!({
        "id": "u-retry",
        "type": "userMessage",
        "annotations": [{"type": "cowork.toolRetryTurn"}]
    });
    assert!(project_tool_retry_compatibility(false, &hidden_retry_msg).is_none());
}

#[test]
fn schema_manifest_exports_all_21_namespaces_and_method_registries() {
    use cowork_protocol::{
        NOTIFICATION_METHODS, REQUEST_METHODS, RESULT_METHODS, SERVER_REQUEST_METHODS,
        export_websocket_jsonrpc_schema,
    };
    use std::collections::BTreeSet;

    assert_eq!(NAMESPACE_NAMES.len(), 21);
    let manifest = export_protocol_schema_manifest();
    assert_eq!(manifest["protocolVersion"], JSONRPC_PROTOCOL_VERSION);
    assert_eq!(
        manifest["websocketProtocolVersion"],
        WEBSOCKET_PROTOCOL_VERSION
    );
    assert_eq!(manifest["subprotocol"], WEBSOCKET_SUBPROTOCOL);
    assert_eq!(manifest["namespaces"].as_array().unwrap().len(), 21);

    let ws_schema = export_websocket_jsonrpc_schema();
    let req_keys: BTreeSet<&str> = ws_schema["properties"]["requests"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let res_keys: BTreeSet<&str> = ws_schema["properties"]["results"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let notif_keys: BTreeSet<&str> = ws_schema["properties"]["notifications"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let srv_req_keys: BTreeSet<&str> = ws_schema["properties"]["serverRequests"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();

    assert_eq!(
        req_keys,
        REQUEST_METHODS.iter().copied().collect::<BTreeSet<_>>()
    );
    assert_eq!(
        res_keys,
        RESULT_METHODS.iter().copied().collect::<BTreeSet<_>>()
    );
    assert_eq!(
        notif_keys,
        NOTIFICATION_METHODS
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
    );
    assert_eq!(
        srv_req_keys,
        SERVER_REQUEST_METHODS
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
    );

    let expected_results: BTreeSet<&str> = REQUEST_METHODS
        .iter()
        .copied()
        .filter(|m| *m != "initialized")
        .collect();
    assert_eq!(res_keys, expected_results);

    assert_eq!(
        manifest["methods"]["requests"].as_array().unwrap().len(),
        REQUEST_METHODS.len()
    );
    assert_eq!(
        manifest["methods"]["notifications"]
            .as_array()
            .unwrap()
            .len(),
        NOTIFICATION_METHODS.len()
    );
    assert_eq!(
        manifest["methods"]["serverRequests"]
            .as_array()
            .unwrap()
            .len(),
        SERVER_REQUEST_METHODS.len()
    );
}

#[test]
fn turn_start_params_tools_mode_enforces_strict_contract() {
    use cowork_protocol::{TurnStartParams, TurnToolsMode, export_websocket_jsonrpc_schema};

    let omitted: TurnStartParams = serde_json::from_value(json!({
        "threadId": "thr-1",
        "input": [{ "type": "text", "text": "hello" }]
    }))
    .unwrap();
    assert_eq!(omitted.tools, None);
    let omitted_val = serde_json::to_value(&omitted).unwrap();
    assert!(omitted_val.get("tools").is_none());

    let none_mode: TurnStartParams = serde_json::from_value(json!({
        "threadId": "thr-1",
        "input": [{ "type": "text", "text": "repair" }],
        "tools": "none"
    }))
    .unwrap();
    assert_eq!(none_mode.tools, Some(TurnToolsMode::None));
    let none_val = serde_json::to_value(&none_mode).unwrap();
    assert_eq!(none_val["tools"], json!("none"));

    for invalid in [json!("all"), json!("auto"), json!(true), json!([])] {
        let res = serde_json::from_value::<TurnStartParams>(json!({
            "threadId": "thr-1",
            "input": "hi",
            "tools": invalid,
        }));
        assert!(res.is_err(), "expected invalid tools value to fail");
    }

    let ws_schema = export_websocket_jsonrpc_schema();
    assert_eq!(
        ws_schema["properties"]["requests"]["properties"]["turn/start"]["properties"]["tools"],
        json!({
            "type": "string",
            "enum": ["none"]
        })
    );

    let manifest = export_protocol_schema_manifest();
    assert!(
        manifest["schemas"].get("TurnToolsMode").is_some(),
        "TurnToolsMode must be exported in protocol schema manifest"
    );
}

#[test]
fn provider_capabilities_check_params_contract() {
    use cowork_protocol::{
        ProviderCapabilitiesCheckParams, RESULT_METHODS, export_websocket_jsonrpc_schema,
    };

    let empty: ProviderCapabilitiesCheckParams = serde_json::from_value(json!({})).unwrap();
    assert_eq!(empty, ProviderCapabilitiesCheckParams::default());
    assert_eq!(serde_json::to_value(&empty).unwrap(), json!({}));

    let full: ProviderCapabilitiesCheckParams = serde_json::from_value(json!({
        "cwd": "/tmp/ws",
        "threadId": "thr-1",
        "provider": "anthropic",
        "model": "claude-sonnet-4-6",
        "baseUrl": "https://api.anthropic.com",
        "strategy": "native",
        "refresh": true
    }))
    .unwrap();
    assert_eq!(full.provider.as_deref(), Some("anthropic"));
    assert_eq!(full.model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(full.strategy.as_deref(), Some("native"));
    assert_eq!(full.refresh, Some(true));

    // Reject unknown fields (`deny_unknown_fields`).
    assert!(
        serde_json::from_value::<ProviderCapabilitiesCheckParams>(json!({
            "provider": "openai",
            "unexpectedField": true
        }))
        .is_err()
    );

    assert!(RESULT_METHODS.contains(&"cowork/provider/capabilities/check"));
    let ws_schema = export_websocket_jsonrpc_schema();
    assert!(
        ws_schema["properties"]["requests"]["properties"]
            .get("cowork/provider/capabilities/check")
            .is_some()
    );
    let manifest = export_protocol_schema_manifest();
    assert!(
        manifest["schemas"]
            .get("ProviderCapabilitiesCheckParams")
            .is_some()
    );
}

#[test]
fn typed_notifications_roundtrip_and_export_schemas() {
    use cowork_protocol::{
        AlertCode, AlertSeverity, AlertSource, HarnessAlert, SessionBudgetEventType,
        SessionBudgetNotification, SessionErrorNotification, SessionLogNotification,
        SessionSteerAcceptedNotification, SessionTodosNotification,
        WorkspaceFileChangedNotification, WorkspaceListChangedNotification,
    };

    let alert = HarnessAlert::new(
        AlertSeverity::Warning,
        AlertCode::RateLimit,
        AlertSource::Provider,
        "Rate limited by upstream provider",
    )
    .with_session_id("thr-1")
    .with_turn_id("turn-1")
    .with_data(json!({ "retryAfterMs": 1500 }))
    .with_ts(1_700_000_000);
    let alert_val = alert.to_json_value();
    assert_eq!(alert_val["severity"], json!("warning"));
    assert_eq!(alert_val["code"], json!("rate_limit"));
    assert_eq!(alert_val["source"], json!("provider"));
    assert_eq!(alert_val["sessionId"], json!("thr-1"));
    assert_eq!(alert_val["turnId"], json!("turn-1"));
    assert_eq!(
        serde_json::from_value::<HarnessAlert>(alert_val).unwrap(),
        alert
    );

    let log = SessionLogNotification::warn("thr-1", "[warn] approval timed out").with_ts(42);
    let log_val = log.to_json_value();
    assert_eq!(
        log_val,
        json!({
            "type": "log",
            "sessionId": "thr-1",
            "level": "warn",
            "line": "[warn] approval timed out",
            "ts": 42
        })
    );
    assert!(log_val.get("message").is_none());
    assert_eq!(
        serde_json::from_value::<SessionLogNotification>(log_val).unwrap(),
        log
    );

    let warn_budget = SessionBudgetNotification::warning(
        "thr-1",
        1.25,
        1.0,
        "Session cost reached warning threshold.",
    );
    let warn_val = warn_budget.to_json_value();
    assert_eq!(warn_budget.method_name(), "cowork/session/budgetWarning");
    assert_eq!(warn_val["type"], json!("budget_warning"));
    assert_eq!(warn_val["sessionId"], json!("thr-1"));
    assert_eq!(warn_val["currentCostUsd"], json!(1.25));
    assert_eq!(warn_val["thresholdUsd"], json!(1.0));
    assert_eq!(warn_val["severity"], json!("warning"));
    assert_eq!(
        serde_json::from_value::<SessionBudgetNotification>(warn_val).unwrap(),
        warn_budget
    );

    let exceeded_budget =
        SessionBudgetNotification::exceeded("thr-1", 2.5, 2.0, "Session cost budget exceeded.");
    let exceeded_val = exceeded_budget.to_json_value();
    assert_eq!(
        exceeded_budget.method_name(),
        "cowork/session/budgetExceeded"
    );
    assert_eq!(exceeded_val["type"], json!("budget_exceeded"));
    assert_eq!(exceeded_val["severity"], json!("error"));
    let parsed_legacy_budget: SessionBudgetNotification = serde_json::from_value(json!({
        "type": "budget_exceeded",
        "sessionId": "thr-1",
        "currentCostUsd": 2.5,
        "thresholdUsd": 2.0,
        "message": "Budget exceeded"
    }))
    .unwrap();
    assert_eq!(
        parsed_legacy_budget.event_type,
        SessionBudgetEventType::BudgetExceeded
    );
    assert_eq!(parsed_legacy_budget.severity, None);

    let err = SessionErrorNotification::new("thr-1", "Tool execution failed")
        .with_code("tool_failure")
        .with_source("tool")
        .with_turn_id("turn-2")
        .with_steer_request_id("steer-1")
        .with_client_message_id("cm-1")
        .with_data(json!({ "tool": "bash" }));
    let err_val = err.to_json_value();
    assert_eq!(err_val["type"], json!("error"));
    assert_eq!(err_val["sessionId"], json!("thr-1"));
    assert_eq!(err_val["steerRequestId"], json!("steer-1"));
    assert_eq!(err_val["clientMessageId"], json!("cm-1"));
    assert_eq!(
        serde_json::from_value::<SessionErrorNotification>(err_val).unwrap(),
        err
    );

    let steer = SessionSteerAcceptedNotification::new("thr-1", "turn-1", "Focus on tests")
        .with_steer_request_id("sr-1")
        .with_client_message_id("cm-9")
        .with_queued(true);
    let steer_val = steer.to_json_value();
    assert_eq!(
        steer_val,
        json!({
            "type": "steer_accepted",
            "sessionId": "thr-1",
            "turnId": "turn-1",
            "steerRequestId": "sr-1",
            "clientMessageId": "cm-9",
            "text": "Focus on tests",
            "queued": true
        })
    );
    assert_eq!(
        serde_json::from_value::<SessionSteerAcceptedNotification>(steer_val).unwrap(),
        steer
    );

    let todos = SessionTodosNotification::new(
        "thr-1",
        vec![json!({ "content": "Ship fix", "status": "in_progress" })],
    );
    let todos_val = todos.to_json_value();
    assert_eq!(todos_val["type"], json!("todos"));
    assert_eq!(todos_val["sessionId"], json!("thr-1"));
    assert_eq!(
        serde_json::from_value::<SessionTodosNotification>(todos_val).unwrap(),
        todos
    );

    let ws_list = WorkspaceListChangedNotification::new(7);
    let ws_list_val = ws_list.to_json_value();
    assert_eq!(ws_list_val, json!({ "revision": 7 }));
    assert_eq!(
        serde_json::from_value::<WorkspaceListChangedNotification>(ws_list_val).unwrap(),
        ws_list
    );

    let ws_changed = WorkspaceFileChangedNotification::changed(
        "/tmp/ws",
        "src/lib.rs",
        json!({ "modifiedAtMs": 1, "changeTimeMs": 1, "size": 10, "fingerprint": "abc" }),
    );
    let ws_changed_val = ws_changed.to_json_value();
    assert_eq!(ws_changed_val["kind"], json!("changed"));
    assert_eq!(
        serde_json::from_value::<WorkspaceFileChangedNotification>(ws_changed_val).unwrap(),
        ws_changed
    );

    let ws_deleted = WorkspaceFileChangedNotification::deleted("/tmp/ws", "src/old.rs");
    let ws_deleted_val = ws_deleted.to_json_value();
    assert_eq!(
        ws_deleted_val,
        json!({
            "cwd": "/tmp/ws",
            "kind": "deleted",
            "path": "src/old.rs",
            "version": null
        })
    );
    assert_eq!(
        serde_json::from_value::<WorkspaceFileChangedNotification>(ws_deleted_val).unwrap(),
        ws_deleted
    );

    let manifest = export_protocol_schema_manifest();
    let schemas = manifest["schemas"].as_object().unwrap();
    for name in [
        "AlertSeverity",
        "AlertCode",
        "AlertSource",
        "HarnessAlert",
        "SessionBudgetEventType",
        "SessionLogNotification",
        "SessionBudgetNotification",
        "SessionErrorNotification",
        "SessionSteerAcceptedNotification",
        "SessionTodosNotification",
        "WorkspaceListChangedNotification",
        "WorkspaceFileChangedNotification",
    ] {
        assert!(
            schemas.contains_key(name),
            "missing {name} in protocol schema manifest"
        );
    }
}

#[test]
fn canonical_ws_schema_required_matches_properties_and_methods() {
    let schema = cowork_protocol::export_websocket_jsonrpc_schema();
    for (section, expected) in [
        ("requests", cowork_protocol::REQUEST_METHODS),
        ("results", cowork_protocol::RESULT_METHODS),
        ("notifications", cowork_protocol::NOTIFICATION_METHODS),
        ("serverRequests", cowork_protocol::SERVER_REQUEST_METHODS),
    ] {
        let sub = schema["properties"][section]
            .as_object()
            .expect("section object");
        let props: std::collections::BTreeSet<&str> = sub["properties"]
            .as_object()
            .expect("properties object")
            .keys()
            .map(String::as_str)
            .collect();
        let req: std::collections::BTreeSet<&str> = sub["required"]
            .as_array()
            .expect("required array")
            .iter()
            .map(|v| v.as_str().expect("required key string"))
            .collect();
        let exp: std::collections::BTreeSet<&str> = expected.iter().copied().collect();
        assert_eq!(props, req, "{section}: required must equal properties");
        assert_eq!(props, exp, "{section}: properties must equal methods.rs");
    }
}

#[test]
fn envelope_rejects_lossy_float_ids_and_dual_result_error_responses() {
    // 2^63 as f64 previously saturated to i64::MAX
    let saturated = parse_client_message(r#"{"id":9223372036854775808.0,"method":"ping"}"#);
    assert_eq!(
        saturated.unwrap_err().error.code,
        error_codes::INVALID_REQUEST
    );

    // 2^53 as f64 is lossy and must be rejected
    let at_2_53 = parse_client_message(r#"{"id":9007199254740992.0,"method":"ping"}"#);
    assert_eq!(
        at_2_53.unwrap_err().error.code,
        error_codes::INVALID_REQUEST
    );

    // -2^53 as f64 is lossy and must be rejected
    let neg_2_53 = parse_client_message(r#"{"id":-9007199254740992.0,"method":"ping"}"#);
    assert_eq!(
        neg_2_53.unwrap_err().error.code,
        error_codes::INVALID_REQUEST
    );

    // Exact safe float integer and exact i64 integer still succeed
    let safe_float = parse_client_message(r#"{"id":1000000000000.0,"method":"ping"}"#).unwrap();
    assert_eq!(
        safe_float,
        JsonRpcLiteClientMessage::Request(JsonRpcLiteRequest {
            id: JsonRpcLiteId::Number(1_000_000_000_000),
            method: "ping".into(),
            params: None,
        })
    );
    let exact_i64 = parse_client_message(r#"{"id":9223372036854775807,"method":"ping"}"#).unwrap();
    assert!(matches!(
        exact_i64,
        JsonRpcLiteClientMessage::Request(r) if r.id == JsonRpcLiteId::Number(i64::MAX)
    ));

    // ClientResponse carrying both result and error must be rejected
    let both = parse_client_message(
        r#"{"id":"req-1","result":{"ok":true},"error":{"code":-32000,"message":"boom"}}"#,
    );
    assert_eq!(both.unwrap_err().error.code, error_codes::INVALID_REQUEST);
}

#[test]
fn thread_list_rejects_zero_limit_and_section_upsert_rejects_oversized_position() {
    let zero_limit = serde_json::from_value::<cowork_protocol::ThreadListParams>(json!({
        "limit": 0
    }));
    assert!(zero_limit.is_err(), "thread/list must reject limit: 0");

    let valid_limit = serde_json::from_value::<cowork_protocol::ThreadListParams>(json!({
        "limit": 1
    }))
    .unwrap();
    assert_eq!(valid_limit.limit, Some(1));

    let bad_pos = serde_json::from_value::<cowork_protocol::ThreadSectionUpsertParams>(json!({
        "projectId": "p1",
        "sectionId": "s1",
        "name": "Later",
        "position": 9_223_372_036_854_775_808u64
    }));
    assert!(bad_pos.is_err(), "position >= 2^63 must be rejected");

    let over_max_safe =
        serde_json::from_value::<cowork_protocol::ThreadSectionUpsertParams>(json!({
            "projectId": "p1",
            "sectionId": "s1",
            "name": "Later",
            "position": 9_007_199_254_740_992u64
        }));
    assert!(
        over_max_safe.is_err(),
        "position > MAX_SAFE_INTEGER must be rejected"
    );

    let ok_pos = serde_json::from_value::<cowork_protocol::ThreadSectionUpsertParams>(json!({
        "projectId": "p1",
        "sectionId": "s1",
        "name": "Later",
        "position": 9_007_199_254_740_991u64
    }))
    .unwrap();
    assert_eq!(ok_pos.position, Some(9_007_199_254_740_991));
}

#[test]
fn methods_registry_doc_comments_do_not_hardcode_counts() {
    let methods_rs = include_str!("../../src/methods.rs");
    for (idx, line) in methods_rs.lines().enumerate() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("/// All ") {
            let starts_with_digit = rest.chars().next().is_some_and(|c| c.is_ascii_digit());
            assert!(
                !starts_with_digit,
                "methods.rs:{} hardcodes a method count (`{trimmed}`), which rots whenever methods change",
                idx + 1
            );
        }
    }
}

#[test]
fn turn_interrupt_names_a_turn_only_when_the_client_does() {
    let old_client: TurnInterruptParams =
        serde_json::from_value(json!({ "threadId": "t1" })).unwrap();
    assert_eq!(old_client.turn_id, None);
    assert_eq!(
        serde_json::to_value(&old_client).unwrap().get("turnId"),
        None
    );

    let named: TurnInterruptParams =
        serde_json::from_value(json!({ "threadId": "t1", "turnId": "turn-1" })).unwrap();
    assert_eq!(named.turn_id.as_deref(), Some("turn-1"));
    assert_eq!(
        serde_json::to_value(&named).unwrap()["turnId"],
        json!("turn-1")
    );

    let schema: serde_json::Value =
        serde_json::from_str(include_str!("../../src/ws_jsonrpc_schema.json")).unwrap();
    let request = &schema["properties"]["requests"]["properties"]["turn/interrupt"];
    assert_eq!(request["properties"]["turnId"]["type"], "string");
    assert!(
        !request["required"]
            .as_array()
            .unwrap()
            .contains(&json!("turnId"))
    );
}

#[test]
fn schemars_min_length_fields_have_serde_deserializer() {
    let schemas_rs = include_str!("../../src/schemas.rs");
    let lines: Vec<&str> = schemas_rs.lines().collect();
    let mut violations = Vec::new();
    let mut attr_start: Option<usize> = None;
    let mut paren_depth: i32 = 0;
    for (idx, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        if paren_depth > 0 || trimmed.starts_with("#[") {
            if attr_start.is_none() {
                attr_start = Some(idx);
            }
            for ch in trimmed.chars() {
                match ch {
                    '(' | '[' => paren_depth += 1,
                    ')' | ']' => paren_depth = (paren_depth - 1).max(0),
                    _ => {}
                }
            }
            continue;
        }
        if trimmed.starts_with("pub ")
            && let Some(start) = attr_start
        {
            let attrs = lines[start..idx].join("\n");
            if attrs.contains("length(min =") && !attrs.contains("deserialize_with") {
                violations.push(format!("schemas.rs:{}: {}", idx + 1, trimmed));
            }
        }
        if !trimmed.is_empty() && !trimmed.starts_with("//") {
            attr_start = None;
        }
    }
    assert!(
        violations.is_empty(),
        "schemars `length(min = ...)` only affects JSON Schema; add `#[serde(deserialize_with = ...)]` so Rust enforces non-empty strings too:\n{}",
        violations.join("\n")
    );
}
