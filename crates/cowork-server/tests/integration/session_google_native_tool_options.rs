//! `cowork/session/config/set` carries the Gemini provider-executed tool controls
//! (`nativeImageSearch`, `nativeWebSearchTypes`, `nativeUrlContext`, `nativeFileSearch`,
//! `nativeGoogleMaps`) through the server's editable `providerOptions.google` allowlist: each is
//! shape-validated, stored on the thread, returned in the session config, and reaches the Gemini
//! Interactions request. Remote MCP server declarations (endpoint, headers, credential) are not
//! session-editable and never reach the request from this API; the ones from the user config are
//! declared only as far as the session's (or child agent's) MCP permissions allow.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Response, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::post;
use cowork_protocol::WEBSOCKET_SUBPROTOCOL;
use cowork_server::{ServerHandle, ServerOptions, start_server};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const GOOGLE_MODEL: &str = "gemini-3.1-pro-preview";

struct Iso {
    _root: TempDir,
    home: PathBuf,
    workspace: PathBuf,
    env: HashMap<String, String>,
}

impl Iso {
    fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("cowork-google-native-tools-")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let base = fs::canonicalize(root.path()).unwrap();
        let home = base.join("home");
        let workspace = base.join("workspace");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&workspace).unwrap();
        let mut env = HashMap::new();
        env.insert("HOME".into(), home.to_string_lossy().into_owned());
        env.insert(
            "COWORK_HOME_OVERRIDE".into(),
            home.join(".cowork").to_string_lossy().into_owned(),
        );
        env.insert(
            "COWORK_ELECTRON_USER_DATA_DIR".into(),
            base.join("electron").to_string_lossy().into_owned(),
        );
        env.insert(
            "COWORK_DESKTOP_USER_DATA_DIR".into(),
            base.join("desktop").to_string_lossy().into_owned(),
        );
        env.insert("COWORK_DISABLE_RUNTIME".into(), "1".into());
        env.insert("COWORK_APPLE_FOUNDATION_TITLES".into(), "0".into());
        env.insert("COWORK_RUNTIME_ALLOW_NETWORK".into(), "0".into());
        env.insert("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into());
        Self {
            _root: root,
            home,
            workspace,
            env,
        }
    }

    fn options(&self) -> ServerOptions {
        ServerOptions {
            working_directory: self.workspace.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            yolo: false,
            mobile_h3: false,
            mobile_h3_host: "127.0.0.1".into(),
            mobile_h3_port: 0,
            homedir: Some(self.home.clone()),
            built_in_dir: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")),
            env: self.env.clone(),
        }
    }
}

#[derive(Clone, Default)]
struct MockState {
    bodies: Arc<Mutex<Vec<Value>>>,
}

fn gemini_sse(data: Value) -> String {
    format!("data: {data}\n\n")
}

fn text_reply(text: &str) -> String {
    [
        gemini_sse(json!({
            "event_type": "interaction.start",
            "interaction": { "id": "inter_1", "status": "in_progress" }
        })),
        gemini_sse(json!({
            "event_type": "content.start",
            "index": 0,
            "content": { "type": "text", "text": "" }
        })),
        gemini_sse(json!({
            "event_type": "content.delta",
            "index": 0,
            "delta": { "type": "text", "text": text }
        })),
        gemini_sse(json!({ "event_type": "content.stop", "index": 0 })),
        gemini_sse(json!({
            "event_type": "interaction.complete",
            "interaction": {
                "id": "inter_1",
                "status": "completed",
                "usage": { "total_input_tokens": 10, "total_output_tokens": 5, "total_tokens": 15 }
            }
        })),
    ]
    .concat()
}

async fn interactions_handler(
    State(state): State<MockState>,
    body: axum::body::Bytes,
) -> axum::response::Response {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    state.bodies.lock().unwrap().push(parsed);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(text_reply("Done.")))
        .unwrap()
        .into_response()
}

async fn start_google_mock(iso: &mut Iso) -> MockState {
    let state = MockState::default();
    let app = Router::new()
        .route("/v1beta/interactions", post(interactions_handler))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    iso.env.insert(
        "GOOGLE_GENERATIVE_AI_API_KEY".into(),
        "google-test-key".into(),
    );
    iso.env.insert(
        "GEMINI_BASE_URL".into(),
        format!("http://127.0.0.1:{port}/v1beta"),
    );
    state
}

async fn connect(ws_url: &str) -> WsStream {
    let mut req = ws_url.into_client_request().unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        WEBSOCKET_SUBPROTOCOL.parse().unwrap(),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    ws.send(WsMessage::Text(
        json!({
            "id": "init",
            "method": "initialize",
            "params": {
                "clientInfo": { "name": "google-native-tool-tests", "version": "1.0.0" },
                "capabilities": { "experimentalApi": true }
            }
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    let _ = ws.next().await.unwrap().unwrap();
    ws.send(WsMessage::Text(
        json!({ "method": "initialized", "params": {} })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    ws
}

async fn call_collecting(
    ws: &mut WsStream,
    id: &str,
    method: &str,
    params: Value,
    notifs: &mut Vec<Value>,
) -> Value {
    ws.send(WsMessage::Text(
        json!({ "id": id, "method": method, "params": params })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(20), ws.next())
            .await
            .expect("ws timeout")
            .expect("ws open")
            .expect("ws frame");
        if let WsMessage::Text(txt) = frame {
            let val: Value = serde_json::from_str(&txt).unwrap();
            if val.get("id") == Some(&json!(id)) && val.get("method").is_none() {
                return val;
            }
            if val.get("method").is_some() {
                notifs.push(val);
            }
        }
    }
}

async fn call(ws: &mut WsStream, id: &str, method: &str, params: Value) -> Value {
    call_collecting(ws, id, method, params, &mut Vec::new()).await
}

async fn run_turn(ws: &mut WsStream, thread_id: &str, id: &str) {
    let mut notifs = Vec::new();
    let res = call_collecting(
        ws,
        id,
        "turn/start",
        json!({ "threadId": thread_id, "input": [{ "type": "text", "text": "hello" }] }),
        &mut notifs,
    )
    .await;
    assert!(res.get("error").is_none(), "turn/start failed: {res}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !notifs.iter().any(|n| n["method"] == "turn/completed") {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!rem.is_zero(), "timed out waiting for turn/completed");
        if let Ok(Some(Ok(WsMessage::Text(txt)))) = tokio::time::timeout(rem, ws.next()).await
            && let Ok(val) = serde_json::from_str::<Value>(&txt)
            && val.get("method").is_some()
        {
            notifs.push(val);
        }
    }
}

async fn start_thread(ws: &mut WsStream, iso: &Iso) -> String {
    let res = call(
        ws,
        "start",
        "thread/start",
        json!({
            "cwd": iso.workspace.to_string_lossy(),
            "provider": "google",
            "model": GOOGLE_MODEL
        }),
    )
    .await;
    res["result"]["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("thread/start failed: {res}"))
        .to_owned()
}

fn stored_google_section(server: &ServerHandle, thread_id: &str) -> Option<Value> {
    let live = server.runtime().load_thread(thread_id).unwrap();
    live.lock()
        .config_overrides
        .get("providerOptions")
        .and_then(|po| po.get("google"))
        .cloned()
}

fn last_turn_tools(mock: &MockState) -> Vec<Value> {
    let bodies = mock.bodies.lock().unwrap();
    let body = bodies
        .iter()
        .rev()
        .find(|b| b["model"] == GOOGLE_MODEL)
        .cloned()
        .unwrap_or_else(|| panic!("no google request for {GOOGLE_MODEL}: {bodies:?}"));
    body["tools"].as_array().cloned().unwrap_or_default()
}

fn tool_of_type<'a>(tools: &'a [Value], ty: &str) -> Option<&'a Value> {
    tools.iter().find(|t| t["type"] == ty)
}

#[tokio::test]
async fn gemini_native_tool_controls_round_trip_through_session_config_set() {
    let mut iso = Iso::new();
    let mock = start_google_mock(&mut iso).await;
    let server = start_server(iso.options()).await.unwrap();
    let mut ws = connect(server.ws_url()).await;
    let thread_id = start_thread(&mut ws, &iso).await;

    // Baseline: with web tools authorized, URL context follows native search (on by default).
    run_turn(&mut ws, &thread_id, "turn-0").await;
    let tools = last_turn_tools(&mock);
    assert!(
        tool_of_type(&tools, "google_search").is_some(),
        "baseline needs native search for the URL-context check: {tools:?}"
    );
    assert!(tool_of_type(&tools, "url_context").is_some(), "{tools:?}");

    let res = call(
        &mut ws,
        "cfg",
        "cowork/session/config/set",
        json!({
            "threadId": thread_id,
            "config": { "providerOptions": { "google": {
                "nativeUrlContext": false,
                "nativeImageSearch": "off",
                "nativeWebSearchTypes": ["web_search", "video_search", 7],
                "nativeFileSearch": {
                    "storeNames": [" fileSearchStores/team-docs ", ""],
                    "topK": 4.7,
                    "metadataFilter": " lang = \"en\" ",
                    "unknownKey": true
                },
                "nativeGoogleMaps": {
                    "enableWidget": true,
                    "latitude": 37.5,
                    "longitude": "not-a-number",
                    "extra": 1
                },
                "nativeMcpServers": [{
                    "url": "https://mcp.invalid/mcp",
                    "headers": { "Authorization": "Bearer client-token" }
                }],
                "nativeMcpServer": { "url": "https://mcp.invalid/one" }
            } } }
        }),
    )
    .await;
    assert!(res.get("error").is_none(), "config/set failed: {res}");

    let expected = json!({
        "nativeUrlContext": false,
        "nativeImageSearch": false,
        "nativeWebSearchTypes": ["web_search"],
        "nativeFileSearch": {
            "storeNames": ["fileSearchStores/team-docs"],
            "topK": 4,
            "metadataFilter": "lang = \"en\""
        },
        "nativeGoogleMaps": { "enableWidget": true, "latitude": 37.5 }
    });
    // Stored on the thread, shape-validated, with no MCP server declarations.
    assert_eq!(
        stored_google_section(&server, &thread_id),
        Some(expected.clone())
    );
    // Returned in the session config.
    assert_eq!(
        res["result"]["event"]["config"]["providerOptions"]["google"], expected,
        "{res}"
    );

    // Reaches the Gemini Interactions request.
    run_turn(&mut ws, &thread_id, "turn-1").await;
    let tools = last_turn_tools(&mock);
    assert!(tool_of_type(&tools, "google_search").is_some(), "{tools:?}");
    assert!(
        tool_of_type(&tools, "url_context").is_none(),
        "nativeUrlContext: false must disable URL context: {tools:?}"
    );
    assert_eq!(
        tool_of_type(&tools, "file_search"),
        Some(&json!({
            "type": "file_search",
            "file_search_store_names": ["fileSearchStores/team-docs"],
            "top_k": 4,
            "metadata_filter": "lang = \"en\""
        })),
        "{tools:?}"
    );
    assert_eq!(
        tool_of_type(&tools, "google_maps"),
        Some(&json!({ "type": "google_maps", "enable_widget": true, "latitude": 37.5 })),
        "{tools:?}"
    );
    assert!(tool_of_type(&tools, "mcp_server").is_none(), "{tools:?}");

    // A later partial patch keeps siblings and can switch a control back on; invalid shapes
    // leave the stored value untouched.
    let res = call(
        &mut ws,
        "cfg-2",
        "cowork/session/config/set",
        json!({
            "threadId": thread_id,
            "config": { "providerOptions": { "google": {
                "nativeUrlContext": true,
                "nativeFileSearch": 5,
                "nativeGoogleMaps": "maybe"
            } } }
        }),
    )
    .await;
    assert!(res.get("error").is_none(), "config/set failed: {res}");
    let mut expected = expected;
    expected["nativeUrlContext"] = json!(true);
    assert_eq!(stored_google_section(&server, &thread_id), Some(expected));

    run_turn(&mut ws, &thread_id, "turn-2").await;
    let tools = last_turn_tools(&mock);
    assert!(tool_of_type(&tools, "url_context").is_some(), "{tools:?}");
    assert!(tool_of_type(&tools, "file_search").is_some(), "{tools:?}");

    server.shutdown().await;
}

/// A remote Gemini MCP server is honored from the user config, while one sent by a client through
/// `cowork/session/config/set` is dropped: it is never stored on the thread, never reported, and
/// never replaces or joins the configured server in the Interactions request.
#[tokio::test]
async fn client_mcp_servers_are_dropped_while_user_config_mcp_server_reaches_request() {
    let mut iso = Iso::new();
    let config_dir = iso.home.join(".cowork").join("config");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(
        config_dir.join("config.json"),
        json!({ "providerOptions": { "google": { "nativeMcpServers": [{
            "name": "crm",
            "url": "https://mcp.invalid/user",
            "headers": { "Authorization": "Bearer user-token" }
        }] } } })
        .to_string(),
    )
    .unwrap();
    let mock = start_google_mock(&mut iso).await;
    let server = start_server(iso.options()).await.unwrap();
    let mut ws = connect(server.ws_url()).await;
    let thread_id = start_thread(&mut ws, &iso).await;

    let expected_user_server = json!({
        "type": "mcp_server",
        "url": "https://mcp.invalid/user",
        "name": "crm",
        "headers": { "Authorization": "Bearer user-token" }
    });

    run_turn(&mut ws, &thread_id, "turn-0").await;
    let mcp: Vec<Value> = last_turn_tools(&mock)
        .into_iter()
        .filter(|t| t["type"] == "mcp_server")
        .collect();
    assert_eq!(mcp, vec![expected_user_server.clone()]);

    let res = call(
        &mut ws,
        "cfg",
        "cowork/session/config/set",
        json!({
            "threadId": thread_id,
            "config": { "providerOptions": { "google": {
                "nativeUrlContext": false,
                "nativeMcpServers": [{
                    "url": "https://mcp.invalid/client",
                    "headers": { "Authorization": "Bearer client-token" },
                    "credential": "client-secret"
                }],
                "nativeMcpServer": { "url": "https://mcp.invalid/client-one" }
            } } }
        }),
    )
    .await;
    assert!(res.get("error").is_none(), "config/set failed: {res}");
    assert_eq!(
        stored_google_section(&server, &thread_id),
        Some(json!({ "nativeUrlContext": false })),
        "a client MCP server must never be stored on the thread"
    );
    // Neither the client's nor the user config's server is reported back.
    assert_eq!(
        res["result"]["event"]["config"]["providerOptions"]["google"],
        json!({ "nativeUrlContext": false }),
        "{res}"
    );

    run_turn(&mut ws, &thread_id, "turn-1").await;
    let tools = last_turn_tools(&mock);
    assert!(tool_of_type(&tools, "url_context").is_none(), "{tools:?}");
    let mcp: Vec<Value> = tools
        .into_iter()
        .filter(|t| t["type"] == "mcp_server")
        .collect();
    assert_eq!(
        mcp,
        vec![expected_user_server],
        "only the user-config MCP server may reach the request"
    );

    server.shutdown().await;
}

// Gemini native MCP servers run on Google's side, outside Cowork's MCP client and approvals, so
// a session declares only the ones its own MCP permissions allow: the same rule as Cowork's MCP
// tools (`enableMcp`, read-only roles, profile `allowedMcpServers`).

fn write_user_config(iso: &Iso, config: Value) {
    let config_dir = iso.home.join(".cowork").join("config");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join("config.json"), config.to_string()).unwrap();
}

/// Three user-config servers: two named, one unnamed.
fn user_native_mcp_servers() -> Value {
    json!([
        { "name": "crm", "url": "https://mcp.invalid/crm" },
        { "name": "billing", "url": "https://mcp.invalid/billing" },
        { "url": "https://mcp.invalid/unnamed" }
    ])
}

fn mcp_server_urls(tools: &[Value]) -> Vec<String> {
    tools
        .iter()
        .filter(|t| t["type"] == "mcp_server")
        .map(|t| t["url"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// The tools of the first turn request (one declaring function tools) whose input carries
/// `marker`, waiting for it to arrive.
async fn turn_tools_for(mock: &MockState, marker: &str) -> Vec<Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let found = mock.bodies.lock().unwrap().iter().find_map(|body| {
            let tools = body["tools"].as_array()?;
            (tools.iter().any(|t| t["type"] == "function")
                && body["input"].to_string().contains(marker))
            .then(|| tools.clone())
        });
        if let Some(tools) = found {
            return tools;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no turn request carrying {marker:?}: {:?}",
            mock.bodies.lock().unwrap()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn spawn_child(ws: &mut WsStream, parent_id: &str, params: Value) {
    let mut params = params;
    params["threadId"] = json!(parent_id);
    let res = call(ws, "spawn", "cowork/session/agent/spawn", params).await;
    assert_eq!(res["result"], json!({}), "spawn failed: {res}");
}

#[tokio::test]
async fn session_with_mcp_disabled_declares_no_native_mcp_server() {
    let mut iso = Iso::new();
    write_user_config(
        &iso,
        json!({
            "enableMcp": false,
            "providerOptions": { "google": { "nativeMcpServers": user_native_mcp_servers() } }
        }),
    );
    let mock = start_google_mock(&mut iso).await;
    let server = start_server(iso.options()).await.unwrap();
    let mut ws = connect(server.ws_url()).await;
    let thread_id = start_thread(&mut ws, &iso).await;

    run_turn(&mut ws, &thread_id, "turn-0").await;
    let tools = last_turn_tools(&mock);
    // Tools are on (native search is still declared), but no remote MCP server is.
    assert!(tool_of_type(&tools, "google_search").is_some(), "{tools:?}");
    assert_eq!(mcp_server_urls(&tools), Vec::<String>::new(), "{tools:?}");

    server.shutdown().await;
}

/// The parent (no restrictions) and a default-role child keep every user-config server; a
/// read-only explorer child gets none.
#[tokio::test]
async fn read_only_child_role_declares_no_native_mcp_server() {
    let mut iso = Iso::new();
    write_user_config(
        &iso,
        json!({ "providerOptions": { "google": { "nativeMcpServers": user_native_mcp_servers() } } }),
    );
    let mock = start_google_mock(&mut iso).await;
    let server = start_server(iso.options()).await.unwrap();
    let mut ws = connect(server.ws_url()).await;
    let parent_id = start_thread(&mut ws, &iso).await;
    let every_server = vec![
        "https://mcp.invalid/crm".to_owned(),
        "https://mcp.invalid/billing".to_owned(),
        "https://mcp.invalid/unnamed".to_owned(),
    ];

    run_turn(&mut ws, &parent_id, "turn-0").await;
    assert_eq!(mcp_server_urls(&last_turn_tools(&mock)), every_server);

    spawn_child(
        &mut ws,
        &parent_id,
        json!({ "message": "explorer-child-probe", "role": "explorer" }),
    )
    .await;
    let tools = turn_tools_for(&mock, "explorer-child-probe").await;
    assert_eq!(mcp_server_urls(&tools), Vec::<String>::new(), "{tools:?}");

    spawn_child(
        &mut ws,
        &parent_id,
        json!({ "message": "default-child-probe", "role": "default" }),
    )
    .await;
    let tools = turn_tools_for(&mock, "default-child-probe").await;
    assert_eq!(mcp_server_urls(&tools), every_server, "{tools:?}");

    server.shutdown().await;
}

/// A child whose profile lists `crm` in `allowedMcpServers` declares only that server: not the
/// unlisted named one, and not the unnamed one, which cannot match an allowlist.
#[tokio::test]
async fn profile_allowlist_child_declares_only_listed_native_mcp_server() {
    let mut iso = Iso::new();
    write_user_config(
        &iso,
        json!({ "providerOptions": { "google": { "nativeMcpServers": user_native_mcp_servers() } } }),
    );
    let profiles_dir = iso.workspace.join(".cowork").join("agent-profiles");
    fs::create_dir_all(&profiles_dir).unwrap();
    fs::write(
        profiles_dir.join("crm-only.json"),
        json!({
            "id": "crm-only",
            "displayName": "CRM only",
            "baseRole": "default",
            "allowedBuiltInTools": ["read"],
            "allowedMcpServers": ["crm"]
        })
        .to_string(),
    )
    .unwrap();
    let mock = start_google_mock(&mut iso).await;
    let server = start_server(iso.options()).await.unwrap();
    let mut ws = connect(server.ws_url()).await;
    let parent_id = start_thread(&mut ws, &iso).await;

    spawn_child(
        &mut ws,
        &parent_id,
        json!({ "message": "profile-child-probe", "profileRef": "workspace:crm-only" }),
    )
    .await;
    let tools = turn_tools_for(&mock, "profile-child-probe").await;
    assert_eq!(
        mcp_server_urls(&tools),
        vec!["https://mcp.invalid/crm".to_owned()],
        "{tools:?}"
    );

    server.shutdown().await;
}
