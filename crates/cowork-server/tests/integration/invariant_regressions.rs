use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use cowork_config::get_one_off_chats_root;
use cowork_protocol::{
    JsonRpcLiteNotification, JsonRpcLiteOutbound, WEBSOCKET_SUBPROTOCOL, error_codes,
};
use cowork_server::desktop_state_normalize::normalize_state;
#[cfg(unix)]
use cowork_server::http_fs::handle_fs_list;
use cowork_server::security::{SecurityGateDecision, evaluate_security_gate};
use cowork_server::transport::parse_http_jsonrpc_payload;
use cowork_server::{
    SendEnqueueOutcome, SendSinkOutcome, ServerOptions, SocketSendQueue, start_server,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

struct IsolatedEnv {
    _root: tempfile::TempDir,
    workspace: PathBuf,
    other_workspace: PathBuf,
    homedir: PathBuf,
    env: HashMap<String, String>,
}

impl IsolatedEnv {
    fn new(prefix: &str) -> Self {
        let temp_base = if cfg!(target_os = "macos") {
            PathBuf::from("/private/tmp")
        } else {
            std::env::temp_dir()
        };
        let root = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in(temp_base)
            .unwrap();
        let base = fs::canonicalize(root.path()).unwrap();
        let workspace = base.join("ws-a");
        let other_workspace = base.join("ws-b");
        let homedir = base.join("home");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&other_workspace).unwrap();
        fs::create_dir_all(&homedir).unwrap();
        let mut env = HashMap::new();
        env.insert("HOME".into(), homedir.to_string_lossy().into_owned());
        env.insert(
            "COWORK_HOME_OVERRIDE".into(),
            homedir.join(".cowork").to_string_lossy().into_owned(),
        );
        env.insert(
            "COWORK_DESKTOP_USER_DATA_DIR".into(),
            base.join("desktop").to_string_lossy().into_owned(),
        );
        env.insert("COWORK_DISABLE_RUNTIME".into(), "1".into());
        env.insert("COWORK_APPLE_FOUNDATION_TITLES".into(), "0".into());
        env.insert("COWORK_MODELS_DEV_REFRESH".into(), "0".into());
        env.insert("COWORK_DISABLE_BROWSER_OPEN".into(), "1".into());
        env.insert("COWORK_RUNTIME_ALLOW_NETWORK".into(), "0".into());
        env.insert("COWORK_DEFAULT_PLUGINS_BOOTSTRAP".into(), "0".into());
        Self {
            _root: root,
            workspace,
            other_workspace,
            homedir,
            env,
        }
    }

    fn server_options_for(&self, cwd: &Path) -> ServerOptions {
        ServerOptions {
            working_directory: cwd.to_path_buf(),
            host: "127.0.0.1".into(),
            port: 0,
            mobile_h3: false,
            mobile_h3_host: "127.0.0.1".into(),
            mobile_h3_port: 0,
            yolo: false,
            homedir: Some(self.homedir.clone()),
            built_in_dir: Some(repo_root()),
            env: self.env.clone(),
        }
    }
}

async fn connect_raw_ws(url: &str) -> WsStream {
    let mut req = url.into_client_request().unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        WEBSOCKET_SUBPROTOCOL.parse().unwrap(),
    );
    let (ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    ws
}

async fn connect_ready_ws(url: &str) -> WsStream {
    let mut ws = connect_raw_ws(url).await;
    let init = ws_call(
        &mut ws,
        "init-1",
        "initialize",
        json!({ "clientInfo": { "name": "regression-test" } }),
    )
    .await;
    assert!(init.get("error").is_none(), "init failed: {init}");
    ws.send(WsMessage::Text(
        serde_json::to_string(&json!({ "method": "initialized" }))
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    // Ping forces the server reader loop to finish processing `initialized` before returning.
    let ping = ws_call(&mut ws, "ping-init", "ping", json!({})).await;
    assert!(ping.get("error").is_none(), "ping failed: {ping}");
    ws
}

async fn ws_call(ws: &mut WsStream, id: &str, method: &str, params: Value) -> Value {
    ws.send(WsMessage::Text(
        serde_json::to_string(&json!({ "id": id, "method": method, "params": params }))
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    loop {
        let frame = timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("ws response timeout")
            .expect("ws stream closed")
            .expect("ws frame error");
        let WsMessage::Text(txt) = frame else {
            continue;
        };
        let parsed: Value = serde_json::from_str(txt.as_str()).unwrap();
        if parsed.get("id").and_then(Value::as_str) == Some(id) {
            return parsed;
        }
    }
}

/// SRV-04: Symlinks inside a workspace pointing outside `allowed_roots` must not disclose
/// target existence, file/directory type, size, or mtime via `/cowork/fs/list`.
#[cfg(unix)]
#[tokio::test]
async fn srv04_fs_list_does_not_leak_external_symlink_metadata() {
    use axum::body::to_bytes;

    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&outside).unwrap();

    let secret_file = outside.join("secret.txt");
    fs::write(&secret_file, "top-secret-bytes-12345").unwrap();
    let secret_dir = outside.join("secret-dir");
    fs::create_dir_all(&secret_dir).unwrap();
    let inside_file = workspace.join("inside.txt");
    fs::write(&inside_file, "hello").unwrap();

    std::os::unix::fs::symlink(&secret_file, workspace.join("link-ext-file")).unwrap();
    std::os::unix::fs::symlink(&secret_dir, workspace.join("link-ext-dir")).unwrap();
    std::os::unix::fs::symlink(
        outside.join("does-not-exist"),
        workspace.join("link-dangling"),
    )
    .unwrap();
    std::os::unix::fs::symlink(&inside_file, workspace.join("link-inside")).unwrap();

    let query = format!("path={}", workspace.to_string_lossy());
    let resp = handle_fs_list(std::slice::from_ref(&workspace), &workspace, Some(&query)).unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let entries: Vec<Value> = serde_json::from_slice(&body).unwrap();

    let find = |name: &str| entries.iter().find(|e| e["name"] == name).unwrap();
    for ext_name in ["link-ext-file", "link-ext-dir", "link-dangling"] {
        let e = find(ext_name);
        assert_eq!(e["isDirectory"], false, "{ext_name}: {e}");
        assert!(e["sizeBytes"].is_null(), "{ext_name}: {e}");
        assert!(e["modifiedAtMs"].is_null(), "{ext_name}: {e}");
    }
    let inside = find("link-inside");
    assert_eq!(inside["isDirectory"], false);
    assert_eq!(inside["sizeBytes"], 5);
}

/// SRV-05: `Origin` gate inspects ALL `Origin` headers, fails closed on non-ASCII bytes,
/// and validates tokens cleanly.
#[test]
fn srv05_origin_gate_handles_duplicate_and_non_ascii_origins() {
    // Non-ASCII Origin must fail closed with 403 even on OPTIONS.
    let mut non_ascii = HeaderMap::new();
    non_ascii.insert(
        header::ORIGIN,
        HeaderValue::from_bytes(b"https://evil.example/\x80").unwrap(),
    );
    let decision = evaluate_security_gate(
        &Method::OPTIONS,
        "/cowork/health",
        None,
        &non_ascii,
        false,
        Some("tok"),
    );
    assert!(matches!(
        decision,
        SecurityGateDecision::Reject {
            status: StatusCode::FORBIDDEN,
            ..
        }
    ));

    // Duplicate Origin headers: loopback first + untrusted second must be rejected with 403.
    let mut dup = HeaderMap::new();
    dup.append(
        header::ORIGIN,
        HeaderValue::from_static("http://127.0.0.1:3000"),
    );
    dup.append(
        header::ORIGIN,
        HeaderValue::from_static("https://evil.example"),
    );
    let decision = evaluate_security_gate(
        &Method::GET,
        "/cowork/health",
        None,
        &dup,
        false,
        Some("tok"),
    );
    assert!(matches!(
        decision,
        SecurityGateDecision::Reject {
            status: StatusCode::FORBIDDEN,
            ..
        }
    ));

    // Constant-time token check: valid token allowed, invalid rejected.
    let mut auth_hdr = HeaderMap::new();
    auth_hdr.insert(
        "x-cowork-browser-token",
        HeaderValue::from_static("secret-123"),
    );
    assert!(matches!(
        evaluate_security_gate(
            &Method::GET,
            "/cowork/health",
            None,
            &auth_hdr,
            true,
            Some("secret-123")
        ),
        SecurityGateDecision::Allow
    ));
    assert!(matches!(
        evaluate_security_gate(
            &Method::GET,
            "/cowork/health",
            None,
            &auth_hdr,
            true,
            Some("secret-124")
        ),
        SecurityGateDecision::Reject {
            status: StatusCode::UNAUTHORIZED,
            ..
        }
    ));
}

/// SRV-06: Cross-workspace `threadId` RPCs (`cowork/session/agent/spawn`,
/// `cowork/session/config/set`, `cowork/session/model/set`) must be rejected by
/// `ensure_thread_execution_workspace`.
#[tokio::test]
async fn srv06_cross_workspace_thread_rpcs_are_rejected() {
    let env = IsolatedEnv::new("cowork-srv06-");
    let server_b = start_server(env.server_options_for(&env.other_workspace))
        .await
        .unwrap();
    let mut ws_b = connect_ready_ws(server_b.ws_url()).await;
    let started = ws_call(&mut ws_b, "s1", "thread/start", json!({})).await;
    let thread_b = started["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(ws_b);
    server_b.shutdown().await;

    let server_a = start_server(env.server_options_for(&env.workspace))
        .await
        .unwrap();
    let mut ws_a = connect_ready_ws(server_a.ws_url()).await;

    let spawn = ws_call(
        &mut ws_a,
        "sp1",
        "cowork/session/agent/spawn",
        json!({ "threadId": thread_b, "message": "hello" }),
    )
    .await;
    assert_eq!(spawn["error"]["code"], error_codes::INVALID_PARAMS);
    assert!(
        spawn["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("execution workspace"),
        "unexpected spawn response: {spawn}"
    );

    let cfg_set = ws_call(
        &mut ws_a,
        "cfg1",
        "cowork/session/config/set",
        json!({ "threadId": thread_b, "config": { "advancedMemory": true } }),
    )
    .await;
    assert_eq!(cfg_set["error"]["code"], error_codes::INVALID_PARAMS);
    assert!(
        cfg_set["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("execution workspace"),
        "unexpected config/set response: {cfg_set}"
    );

    let model_set = ws_call(
        &mut ws_a,
        "mod1",
        "cowork/session/model/set",
        json!({ "threadId": thread_b, "provider": "openai", "model": "gpt-4o" }),
    )
    .await;
    assert_eq!(model_set["error"]["code"], error_codes::INVALID_PARAMS);
    assert!(
        model_set["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("execution workspace"),
        "unexpected model/set response: {model_set}"
    );
    assert!(
        !env.other_workspace.join(".cowork/config.json").exists(),
        "foreign workspace config must never be written"
    );

    server_a.shutdown().await;
}

/// SRV-08: Reject invalid enums on memory/MCP routes, unknown keys on strict extension routes,
/// and `limit: 0` on `thread/list`.
#[tokio::test]
async fn srv08_strict_enum_unknown_key_and_limit_validation() {
    let env = IsolatedEnv::new("cowork-srv08-");
    let server = start_server(env.server_options_for(&env.workspace))
        .await
        .unwrap();
    let mut ws = connect_ready_ws(server.ws_url()).await;

    for (id, method, params) in [
        ("m1", "cowork/memory/list", json!({ "scope": "global" })),
        (
            "m2",
            "cowork/memory/upsert",
            json!({ "scope": "usr", "content": "x" }),
        ),
        (
            "m3",
            "cowork/memory/upsert",
            json!({ "scope": "workspace", "mode": "create_only", "content": "x" }),
        ),
        (
            "m4",
            "cowork/memory/delete",
            json!({ "scope": "global", "id": "entry-1" }),
        ),
        (
            "m5",
            "cowork/mcp/server/delete",
            json!({ "source": "plugin", "name": "srv" }),
        ),
        (
            "m6",
            "cowork/skills/list",
            json!({ "unexpectedField": true }),
        ),
        ("m7", "cowork/mcp/servers/read", json!({ "extraKey": 123 })),
        ("m8", "thread/list", json!({ "limit": 0 })),
    ] {
        let resp = ws_call(&mut ws, id, method, params).await;
        assert_eq!(
            resp["error"]["code"],
            error_codes::INVALID_PARAMS,
            "{method} should reject with -32602, got {resp}"
        );
    }

    server.shutdown().await;
}

/// SRV-09: Live hydrated child sessions must be rejected by `thread/project/set`,
/// `thread/unread/set`, and `thread/section/set` with `"Only root chats can be organized"`.
#[tokio::test]
async fn srv09_live_child_sessions_cannot_be_organized() {
    let env = IsolatedEnv::new("cowork-srv09-");
    let server = start_server(env.server_options_for(&env.workspace))
        .await
        .unwrap();
    let runtime = server.runtime();
    let mut ws = connect_ready_ws(server.ws_url()).await;

    let parent_res = ws_call(&mut ws, "p1", "thread/start", json!({})).await;
    let parent_id = parent_res["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let child_id = "child-srv09-1";
    let now = chrono::Utc::now().to_rfc3339();
    let snap = cowork_storage::PersistedSessionSnapshotData {
        session_kind: cowork_storage::SessionKind::Agent,
        parent_session_id: Some(parent_id.clone()),
        role: Some("worker".to_owned()),
        mode: None,
        depth: Some(1),
        nickname: None,
        task_type: None,
        target_paths: None,
        profile: None,
        requested_model: None,
        effective_model: None,
        requested_reasoning_effort: None,
        effective_reasoning_effort: None,
        execution_state: Some(cowork_storage::AgentExecutionState::Completed),
        last_message_preview: None,
        title: "Worker".to_owned(),
        title_source: cowork_storage::SessionTitleSource::Default,
        title_model: None,
        provider: cowork_config::ProviderName::Openai,
        model: "gpt-4o".to_owned(),
        working_directory: env.workspace.to_string_lossy().into_owned(),
        output_directory: None,
        uploads_directory: None,
        provider_options: None,
        sandbox: None,
        enable_mcp: false,
        backups_enabled_override: None,
        created_at: now.clone(),
        updated_at: now.clone(),
        status: cowork_storage::SessionPersistenceStatus::Active,
        has_pending_ask: false,
        has_pending_approval: false,
        system_prompt: String::new(),
        messages: Vec::new(),
        last_memory_generated_index: None,
        provider_state: None,
        todos: Vec::new(),
        harness_context: None,
        cost_tracker: None,
    };
    runtime
        .session_db
        .persist_session_mutation(cowork_storage::PersistedSessionMutation {
            session_id: child_id.to_owned(),
            event_type: "agent/spawned".to_owned(),
            event_ts: Some(now),
            direction: Some("server".to_owned()),
            payload: None,
            snapshot: snap,
        })
        .await
        .unwrap();

    // Hydrate into live memory first — previously `manageable_thread_snapshot` returned early here!
    assert!(runtime.load_thread(child_id).is_some());

    for (id, method, params) in [
        (
            "org1",
            "thread/unread/set",
            json!({ "threadId": child_id, "unread": true }),
        ),
        (
            "org2",
            "thread/section/set",
            json!({ "threadId": child_id, "sectionId": null }),
        ),
        (
            "org3",
            "thread/project/set",
            json!({ "threadId": child_id, "projectId": "any-proj" }),
        ),
    ] {
        let resp = ws_call(&mut ws, id, method, params).await;
        assert_eq!(resp["error"]["code"], error_codes::INVALID_PARAMS, "{resp}");
        assert!(
            resp["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("Only root chats can be organized"),
            "{method} must enforce root-only guard on live child: {resp}"
        );
    }

    server.shutdown().await;
}

/// SRV-10: Uninitialized WebSocket connections must not receive `workspace/listChanged`
/// or `cowork/workspace/fileChanged` prior to completing `initialize` -> `initialized`.
#[tokio::test]
async fn srv10_pre_handshake_ws_receives_no_broadcasts() {
    let env = IsolatedEnv::new("cowork-srv10-");
    let server = start_server(env.server_options_for(&env.workspace))
        .await
        .unwrap();
    let runtime = server.runtime();

    let mut uninit_ws = connect_raw_ws(server.ws_url()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    runtime.broadcast_workspace_list_changed();
    runtime.broadcast_to_all(&JsonRpcLiteOutbound::Notification(
        JsonRpcLiteNotification {
            method: "cowork/workspace/fileChanged".to_owned(),
            params: Some(json!({
                "cwd": env.workspace,
                "kind": "deleted",
                "path": "a.txt",
                "version": null
            })),
        },
    ));

    let pre = timeout(Duration::from_millis(150), uninit_ws.next()).await;
    assert!(
        pre.is_err(),
        "pre-handshake socket must not receive workspace broadcasts, got {pre:?}"
    );

    let _ = ws_call(
        &mut uninit_ws,
        "i1",
        "initialize",
        json!({ "clientInfo": { "name": "test" } }),
    )
    .await;
    uninit_ws
        .send(WsMessage::Text(
            serde_json::to_string(&json!({ "method": "initialized" }))
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
    let _ = ws_call(&mut uninit_ws, "p1", "ping", json!({})).await;

    runtime.broadcast_workspace_list_changed();
    let post = timeout(Duration::from_secs(2), uninit_ws.next())
        .await
        .expect("expected workspace/listChanged post-handshake")
        .unwrap()
        .unwrap();
    let WsMessage::Text(txt) = post else {
        panic!("expected text frame");
    };
    let parsed: Value = serde_json::from_str(txt.as_str()).unwrap();
    assert_eq!(parsed["method"], "workspace/listChanged");

    server.shutdown().await;
}

/// SRV-12: `SocketSendQueue` never silently drops non-delta ("important") frames at capacity;
/// it marks the connection overflowed so the transport cleanly disconnects for resync.
#[test]
fn srv12_send_queue_marks_overflow_instead_of_silently_dropping_important_frames() {
    let queue = SocketSendQueue::new(3);
    for i in 0..3 {
        let outcome = queue.send(
            "conn-1",
            &json!({ "id": i, "result": { "ok": true } }),
            |_| SendSinkOutcome::Backpressured,
        );
        assert_eq!(outcome, SendEnqueueOutcome::Ok);
    }
    assert!(!queue.is_overflowed("conn-1"));

    let delta_outcome = queue.send(
        "conn-1",
        &json!({ "method": "item/agentMessage/delta", "params": { "delta": "hi" } }),
        |_| SendSinkOutcome::Backpressured,
    );
    assert_eq!(delta_outcome, SendEnqueueOutcome::Ok);
    assert!(!queue.is_overflowed("conn-1"));
    assert_eq!(queue.stats().dropped_deltas, 1);

    let overflow_outcome = queue.send(
        "conn-1",
        &json!({ "id": "approval-1", "method": "item/commandExecution/requestApproval", "params": {} }),
        |_| SendSinkOutcome::Backpressured,
    );
    assert_eq!(overflow_outcome, SendEnqueueOutcome::Overflowed);
    assert!(queue.is_overflowed("conn-1"));
    assert_eq!(queue.stats().dropped_important, 1);
}

/// SRV-16: Dead/disconnected connections cannot re-insert zombie subscriber entries after
/// `remove_connection`.
#[tokio::test]
async fn srv16_closed_connection_cannot_resubscribe_zombie_entry() {
    let env = IsolatedEnv::new("cowork-srv16-");
    let server = start_server(env.server_options_for(&env.workspace))
        .await
        .unwrap();
    let runtime = server.runtime();

    let (thread, _) = runtime
        .start_or_get_thread(&env.workspace, None, None, None, "live-conn")
        .await
        .unwrap();
    let tid = thread.id.clone();

    runtime.remove_connection("dead-conn");
    assert!(runtime.is_connection_closed("dead-conn"));
    assert!(runtime.subscribe("dead-conn", &tid).is_none());

    runtime.unsubscribe("live-conn", &tid);
    assert_eq!(runtime.evict_idle_sessions(Duration::ZERO), 1);

    server.shutdown().await;
}

/// SRV-21 + SRV-23: HTTP `/rpc` rejects lossy float IDs and malformed `ClientResponse` frames;
/// `/cowork/desktop/transcript/batch` rejects >272 KiB via fast 413 check.
#[tokio::test]
async fn srv21_and_srv23_http_rpc_envelope_and_route_body_limits() {
    assert!(parse_http_jsonrpc_payload(&json!({ "id": 1e30, "method": "ping" })).is_err());
    assert!(
        parse_http_jsonrpc_payload(&json!({ "id": 9223372036854775808.0_f64, "method": "ping" }))
            .is_err()
    );
    assert!(parse_http_jsonrpc_payload(&json!({ "id": "req-1" })).is_err());
    assert!(
        parse_http_jsonrpc_payload(&json!({
            "id": "req-1",
            "result": {},
            "error": { "code": -32000, "message": "conflict" }
        }))
        .is_err()
    );

    let env = IsolatedEnv::new("cowork-srv23-");
    let server = start_server(env.server_options_for(&env.workspace))
        .await
        .unwrap();
    let base_http = server.ws_url().replacen("ws://", "http://", 1);
    let base_http = base_http.trim_end_matches("/ws");
    let url = format!("{base_http}/cowork/desktop/transcript/batch");
    // Require rejection on the declared length, before any bytes are uploaded.
    // Sending the full body races the early 413 with a connection reset on Windows.
    let oversized = futures_util::stream::pending::<std::io::Result<Vec<u8>>>();
    let resp = reqwest::Client::new()
        .post(&url)
        .header(header::CONTENT_LENGTH, 300 * 1024)
        .timeout(Duration::from_secs(5))
        .body(reqwest::Body::wrap_stream(oversized))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    server.shutdown().await;
}

/// XCORE-04 + XEDGE-05 + CLI-26: `normalize_state` preserves all native top-level and
/// `desktopSettings` keys, preserves workspace `yolo`, and rejects `oneOffChat` at
/// `~/.cowork/chats` itself (strict child only).
#[test]
fn xcore04_xedge05_cli26_desktop_state_normalization_preserves_native_fields_and_strict_one_off() {
    let tmp = tempfile::tempdir().unwrap();
    let homedir = tmp.path();
    let project_dir = homedir.join("project-a");
    let chats_root = get_one_off_chats_root(homedir);
    let child_chat_dir = chats_root.join("chat-123");
    fs::create_dir_all(&project_dir).unwrap();
    fs::create_dir_all(&child_chat_dir).unwrap();

    let raw = json!({
        "version": 2,
        "workspaces": [
            {
                "id": "ws-proj",
                "name": "Project A",
                "path": project_dir.to_string_lossy(),
                "workspaceKind": "project",
                "createdAt": "2026-01-01T00:00:00.000Z",
                "lastOpenedAt": "2026-01-01T00:00:00.000Z",
                "yolo": true
            },
            {
                "id": "ws-chats-root-escape",
                "name": "Bad Root",
                "path": chats_root.to_string_lossy(),
                "workspaceKind": "oneOffChat",
                "createdAt": "2026-01-01T00:00:00.000Z",
                "lastOpenedAt": "2026-01-01T00:00:00.000Z"
            },
            {
                "id": "ws-chat-ok",
                "name": "Good Child",
                "path": child_chat_dir.to_string_lossy(),
                "workspaceKind": "oneOffChat",
                "createdAt": "2026-01-01T00:00:00.000Z",
                "lastOpenedAt": "2026-01-01T00:00:00.000Z"
            }
        ],
        "threads": [],
        "workspaceOrder": ["ws-proj"],
        "collapsedWorkspaceIds": ["ws-proj"],
        "collapsedSidebarSections": ["archived"],
        "activeWorkspaceId": "ws-proj",
        "activeThreadId": "t-1",
        "composerDrafts": { "t-1": { "text": "unsent draft" } },
        "taskCreationDraft": { "title": "draft" },
        "productAnalytics": { "enabled": false },
        "privacyTelemetrySettings": { "crashReports": false },
        "desktopSettings": {
            "theme": "dark",
            "accentPalette": "ocean",
            "motionStyle": "crisp",
            "reducedTransparency": true,
            "highContrast": true,
            "reduceMotion": true,
            "injectContext": false,
            "showMenuBar": true,
            "sidebarSectionOrder": ["projects", "chats"],
            "privacyTelemetry": false,
            "quickChat": { "iconEnabled": true, "shortcutEnabled": false, "shortcutAccelerator": "" },
            "archivedChatsAutoDeleteDays": 30
        }
    });

    let normalized = normalize_state(&raw, homedir);
    let workspaces = normalized["workspaces"].as_array().unwrap();
    let ids: Vec<&str> = workspaces
        .iter()
        .map(|w| w["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec!["ws-proj", "ws-chat-ok"],
        "oneOffChat pointing to ~/.cowork/chats itself must be rejected"
    );
    assert_eq!(workspaces[0]["yolo"], true);

    for top_key in [
        "workspaceOrder",
        "collapsedWorkspaceIds",
        "collapsedSidebarSections",
        "activeWorkspaceId",
        "activeThreadId",
        "composerDrafts",
        "taskCreationDraft",
        "productAnalytics",
        "privacyTelemetrySettings",
    ] {
        assert_eq!(
            normalized[top_key], raw[top_key],
            "top-level key {top_key} must round-trip"
        );
    }
    for setting_key in [
        "theme",
        "accentPalette",
        "motionStyle",
        "reducedTransparency",
        "highContrast",
        "reduceMotion",
        "injectContext",
        "showMenuBar",
        "sidebarSectionOrder",
        "privacyTelemetry",
    ] {
        assert_eq!(
            normalized["desktopSettings"][setting_key], raw["desktopSettings"][setting_key],
            "desktopSettings.{setting_key} must round-trip"
        );
    }
}
