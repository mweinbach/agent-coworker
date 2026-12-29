//! End-to-end tests for selected-model Google Gemini reasoning-effort probing, persistence to
//! `cache/models/google-reasoning.json`, and `provider_catalog` broadcast updates.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use cowork_config::{
    CachedModelDiscoveryModel, CachedModelReasoning, ModelDiscoveryResult, ModelDiscoverySource,
    ModelPreferenceUpdate, ProviderName, get_ai_coworker_paths, set_model_preferences,
    write_model_discovery_cache,
};
use cowork_protocol::WEBSOCKET_SUBPROTOCOL;
use cowork_providers::GOOGLE_REASONING_CACHE_REL_PATH;
use cowork_server::{ServerOptions, start_server};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

#[derive(Clone, Default)]
struct MockState {
    probed_get_models: Arc<Mutex<Vec<String>>>,
    probed_post_models: Arc<Mutex<Vec<(String, String)>>>,
}

async fn mock_get_model(
    State(st): State<MockState>,
    AxumPath(model): AxumPath<String>,
) -> impl IntoResponse {
    st.probed_get_models.lock().unwrap().push(model.clone());
    (
        StatusCode::OK,
        Json(json!({ "name": format!("models/{model}"), "thinking": true })),
    )
}

async fn mock_post_interactions(
    State(st): State<MockState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let model = body["model"].as_str().unwrap_or_default().to_owned();
    let level = body["generation_config"]["thinking_level"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    st.probed_post_models
        .lock()
        .unwrap()
        .push((model.clone(), level.clone()));
    if model == "gemini-4-example-b-eap" && level == "minimal" {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": {
                    "code": 400,
                    "status": "INVALID_ARGUMENT",
                    "message": "Thinking level MINIMAL is not supported for this model."
                }
            })),
        )
    } else {
        (
            StatusCode::OK,
            Json(json!({ "id": "int_probe", "status": "incomplete" })),
        )
    }
}

async fn connect(ws_url: &str) -> WsStream {
    let mut req = ws_url.into_client_request().unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        WEBSOCKET_SUBPROTOCOL.parse().unwrap(),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let mut buffered = Vec::new();
    let init = send_rpc(
        &mut ws,
        &mut buffered,
        "init",
        "initialize",
        json!({ "clientInfo": { "name": "google-probe-test", "version": "1.0.0" } }),
    )
    .await;
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    ws.send(WsMessage::Text(
        json!({ "method": "initialized" }).to_string().into(),
    ))
    .await
    .unwrap();
    ws
}

async fn send_rpc(
    ws: &mut WsStream,
    buffered: &mut Vec<Value>,
    id: &str,
    method: &str,
    params: Value,
) -> Value {
    let payload = json!({ "id": id, "method": method, "params": params });
    ws.send(WsMessage::Text(payload.to_string().into()))
        .await
        .unwrap();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("rpc reply timeout")
            .expect("ws closed")
            .expect("ws err");
        let WsMessage::Text(txt) = msg else { continue };
        let parsed: Value = serde_json::from_str(&txt).unwrap();
        if parsed.get("id").and_then(Value::as_str) == Some(id) {
            return parsed;
        }
        buffered.push(parsed);
    }
}

fn matching_catalog_model(parsed: &Value, target_model: &str) -> Option<Value> {
    if parsed.get("method").and_then(Value::as_str) != Some("cowork/control/event") {
        return None;
    }
    let params = &parsed["params"];
    if params.get("type").and_then(Value::as_str) != Some("provider_catalog") {
        return None;
    }
    let model = params["all"]
        .as_array()
        .and_then(|all| all.iter().find(|e| e["id"] == "google"))
        .and_then(|g| g["models"].as_array())
        .and_then(|ms| ms.iter().find(|m| m["id"] == target_model))?;
    (model["runtimeOptions"]["reasoningSource"] == "probe").then(|| model.clone())
}

async fn wait_for_catalog_broadcast(
    ws: &mut WsStream,
    buffered: &mut Vec<Value>,
    target_model: &str,
) -> Value {
    for idx in 0..buffered.len() {
        if let Some(m) = matching_catalog_model(&buffered[idx], target_model) {
            buffered.remove(idx);
            return m;
        }
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        let msg = tokio::time::timeout(rem, ws.next())
            .await
            .expect("timed out waiting for provider_catalog broadcast")
            .expect("ws closed")
            .expect("ws err");
        let WsMessage::Text(txt) = msg else { continue };
        let parsed: Value = serde_json::from_str(&txt).unwrap();
        if let Some(m) = matching_catalog_model(&parsed, target_model) {
            return m;
        }
    }
}

#[tokio::test]
async fn catalog_read_probes_only_enabled_fallback_google_models_and_broadcasts_update() {
    let root = tempfile::Builder::new()
        .prefix("cowork-google-probe-")
        .tempdir_in(std::env::temp_dir())
        .unwrap();
    let base = fs::canonicalize(root.path()).unwrap();
    let home = base.join("home");
    let workspace = base.join("workspace");
    let cowork_home = home.join(".cowork");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&workspace).unwrap();

    let mock_state = MockState::default();
    let app = Router::new()
        .route("/v1beta/models/{model}", get(mock_get_model))
        .route("/v1beta/interactions", post(mock_post_interactions))
        .with_state(mock_state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mock_srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base_url = format!("http://{addr}");

    let mut env = HashMap::new();
    env.insert("HOME".into(), home.to_string_lossy().into_owned());
    env.insert(
        "COWORK_HOME_OVERRIDE".into(),
        cowork_home.to_string_lossy().into_owned(),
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
    env.insert("GEMINI_API_KEY".into(), "test-google-key".into());
    env.insert("GEMINI_BASE_URL".into(), base_url.clone());

    let paths = get_ai_coworker_paths(Some(&home), &env);
    let stale_reasoning = || {
        Some(CachedModelReasoning {
            default_effort: Some("dynamic".into()),
            available_efforts: Some(vec![
                "dynamic".into(),
                "low".into(),
                "medium".into(),
                "high".into(),
            ]),
        })
    };
    write_model_discovery_cache(
        &paths,
        ProviderName::Google,
        ModelDiscoveryResult {
            provider: ProviderName::Google,
            source: ModelDiscoverySource::Api,
            models: vec![
                CachedModelDiscoveryModel {
                    id: "gemini-4-neon".into(),
                    model: None,
                    display_name: "Gemini 4 Neon".into(),
                    description: None,
                    knowledge_cutoff: None,
                    supports_image_input: Some(true),
                    is_default: Some(true),
                    reasoning: stale_reasoning(),
                    runtime_options: None,
                    runtime_overrides: None,
                },
                CachedModelDiscoveryModel {
                    id: "gemini-4-example-b-eap".into(),
                    model: None,
                    display_name: "Gemini 4 Example B EAP".into(),
                    description: None,
                    knowledge_cutoff: None,
                    supports_image_input: Some(true),
                    is_default: None,
                    reasoning: stale_reasoning(),
                    runtime_options: None,
                    runtime_overrides: None,
                },
                CachedModelDiscoveryModel {
                    id: "gemini-4-disabled-eap".into(),
                    model: None,
                    display_name: "Gemini 4 Disabled EAP".into(),
                    description: None,
                    knowledge_cutoff: None,
                    supports_image_input: Some(true),
                    is_default: None,
                    reasoning: stale_reasoning(),
                    runtime_options: None,
                    runtime_overrides: None,
                },
            ],
            updated_at: None,
            expires_at: None,
            message: None,
        },
        None,
        None,
    )
    .await
    .unwrap();
    set_model_preferences(
        &paths,
        ProviderName::Google,
        &[
            ModelPreferenceUpdate {
                id: "gemini-4-example-b-eap".into(),
                enabled: true,
            },
            ModelPreferenceUpdate {
                id: "gemini-4-disabled-eap".into(),
                enabled: false,
            },
        ],
    )
    .await
    .unwrap();

    let server = start_server(ServerOptions {
        working_directory: workspace.clone(),
        host: "127.0.0.1".into(),
        port: 0,
        yolo: false,
        mobile_h3: false,
        mobile_h3_host: "127.0.0.1".into(),
        mobile_h3_port: 0,
        homedir: Some(home.clone()),
        built_in_dir: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")),
        env: env.clone(),
    })
    .await
    .unwrap();
    let mut ws = connect(server.ws_url()).await;
    let mut buffered = Vec::new();
    let cwd = workspace.to_string_lossy().into_owned();

    // Subscribe to workspace control events.
    let sub = send_rpc(
        &mut ws,
        &mut buffered,
        "sub",
        "cowork/session/state/read",
        json!({ "cwd": cwd }),
    )
    .await;
    assert!(sub.get("error").is_none(), "state/read failed: {sub}");

    let cat_resp = send_rpc(
        &mut ws,
        &mut buffered,
        "cat",
        "cowork/provider/catalog/read",
        json!({ "cwd": cwd, "refresh": false }),
    )
    .await;
    assert!(
        cat_resp.get("error").is_none(),
        "catalog/read failed: {cat_resp}"
    );
    let google = cat_resp["result"]["event"]["all"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "google")
        .unwrap();
    for m in google["models"].as_array().unwrap() {
        if let Some(r) = m.get("reasoning").and_then(Value::as_object) {
            assert_ne!(
                r.get("defaultEffort").and_then(Value::as_str),
                Some("dynamic")
            );
            let efforts = r["availableEfforts"].as_array().unwrap();
            assert!(
                !efforts.iter().any(|v| v == "dynamic"),
                "found dynamic in {m}"
            );
        }
    }

    // Background probe updates `gemini-4-example-b-eap` and broadcasts `provider_catalog`.
    let probed_example_b =
        wait_for_catalog_broadcast(&mut ws, &mut buffered, "gemini-4-example-b-eap").await;
    assert_eq!(
        probed_example_b["reasoning"]["defaultEffort"],
        json!("high")
    );
    assert_eq!(
        probed_example_b["reasoning"]["availableEfforts"],
        json!(["low", "medium", "high", "xhigh"])
    );
    assert_eq!(
        probed_example_b["runtimeOptions"]["reasoningSource"],
        json!("probe")
    );

    // Only the enabled fallback model was probed — never disabled or models.dev entries.
    {
        let gets = mock_state.probed_get_models.lock().unwrap();
        assert_eq!(gets.as_slice(), &["gemini-4-example-b-eap".to_owned()]);
    }
    assert!(
        cowork_home.join(GOOGLE_REASONING_CACHE_REL_PATH).is_file(),
        "expected google-reasoning.json to be persisted"
    );

    // capabilities/check exposes the probed reasoning levels.
    let caps = send_rpc(
        &mut ws,
        &mut buffered,
        "caps",
        "cowork/provider/capabilities/check",
        json!({ "cwd": cwd, "provider": "google", "model": "gemini-4-example-b-eap" }),
    )
    .await;
    assert!(
        caps.get("error").is_none(),
        "capabilities/check failed: {caps}"
    );
    assert_eq!(caps["result"]["reasoningSource"], json!("probe"));
    assert_eq!(
        caps["result"]["reasoning"]["availableEfforts"],
        json!(["low", "medium", "high", "xhigh"])
    );

    // Enabling the previously disabled fallback model triggers a background probe for it too.
    let enable_resp = send_rpc(
        &mut ws,
        &mut buffered,
        "enable-disabled",
        "cowork/provider/model/setEnabled",
        json!({
            "cwd": cwd,
            "provider": "google",
            "models": [{ "id": "gemini-4-disabled-eap", "enabled": true }]
        }),
    )
    .await;
    assert!(
        enable_resp.get("error").is_none(),
        "setEnabled failed: {enable_resp}"
    );
    let probed_disabled =
        wait_for_catalog_broadcast(&mut ws, &mut buffered, "gemini-4-disabled-eap").await;
    assert_eq!(
        probed_disabled["runtimeOptions"]["reasoningSource"],
        json!("probe")
    );
    assert_eq!(
        probed_disabled["reasoning"]["availableEfforts"],
        json!(["minimal", "low", "medium", "high", "xhigh"])
    );

    server.shutdown().await;
    mock_srv.abort();
}
