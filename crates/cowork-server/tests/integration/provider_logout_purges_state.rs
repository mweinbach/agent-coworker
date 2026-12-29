use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use cowork_config::{
    CachedModelDiscoveryModel, ConnectionMode, ModelDiscoveryResult, ModelDiscoverySource,
    ModelPreferenceUpdate, ProviderName, StoredConnection, get_ai_coworker_paths,
    read_custom_model_store, read_model_discovery_cache, read_model_preferences_store,
    save_provider_connection, set_model_preferences, upsert_custom_model,
    write_model_discovery_cache,
};
use cowork_server::{ServerOptions, start_server};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::Message as WsMessage;
use uuid::Uuid;

struct IsolatedEnv {
    base_dir: PathBuf,
    home_dir: PathBuf,
    workspace_dir: PathBuf,
    env: HashMap<String, String>,
}

impl IsolatedEnv {
    fn new() -> Self {
        let base = if cfg!(target_os = "macos") {
            PathBuf::from("/private/tmp")
        } else {
            std::env::temp_dir()
        };
        let base_dir = base.join(format!("cowork-logout-purge-{id}", id = Uuid::new_v4()));
        let home_dir = base_dir.join("home");
        let userdata_dir = base_dir.join("userdata");
        let workspace_dir = base_dir.join("workspace");
        std::fs::create_dir_all(&home_dir).unwrap();
        std::fs::create_dir_all(&userdata_dir).unwrap();
        std::fs::create_dir_all(&workspace_dir).unwrap();
        let home_dir = std::fs::canonicalize(&home_dir).unwrap();
        let userdata_dir = std::fs::canonicalize(&userdata_dir).unwrap();
        let workspace_dir = std::fs::canonicalize(&workspace_dir).unwrap();

        let mut env = HashMap::new();
        env.insert("HOME".into(), home_dir.to_string_lossy().into_owned());
        env.insert(
            "COWORK_HOME_OVERRIDE".into(),
            home_dir.to_string_lossy().into_owned(),
        );
        env.insert(
            "COWORK_ELECTRON_USER_DATA_DIR".into(),
            userdata_dir.to_string_lossy().into_owned(),
        );
        env.insert(
            "COWORK_DESKTOP_USER_DATA_DIR".into(),
            userdata_dir.to_string_lossy().into_owned(),
        );
        env.insert("COWORK_DISABLE_RUNTIME".into(), "1".into());
        env.insert("COWORK_APPLE_FOUNDATION_TITLES".into(), "0".into());
        env.insert("COWORK_RUNTIME_ALLOW_NETWORK".into(), "0".into());
        env.insert("COWORK_DISABLE_BROWSER_OPEN".into(), "1".into());
        env.insert(
            "OPENCODE_GO_BASE_URL".into(),
            "http://127.0.0.1:9/v1".into(),
        );

        Self {
            base_dir,
            home_dir,
            workspace_dir,
            env,
        }
    }

    fn server_options(&self) -> ServerOptions {
        ServerOptions {
            working_directory: self.workspace_dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            mobile_h3: false,
            mobile_h3_host: "127.0.0.1".into(),
            mobile_h3_port: 0,
            yolo: false,
            homedir: Some(self.home_dir.clone()),
            built_in_dir: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")),
            env: self.env.clone(),
        }
    }
}

impl Drop for IsolatedEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base_dir);
    }
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect_initialized_ws(ws_url: &str) -> WsStream {
    let mut req = ws_url.into_client_request().unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_static("cowork.jsonrpc.v1"),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    ws.send(WsMessage::Text(
        json!({
            "id": "init-1",
            "method": "initialize",
            "params": {
                "clientInfo": { "name": "logout-purge-test", "version": "1.0.0" },
                "capabilities": { "experimentalApi": true, "toolRetryLineage": true }
            }
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    match ws.next().await.unwrap().unwrap() {
        WsMessage::Text(_) => {}
        other => panic!("unexpected ws message: {other:?}"),
    }
    ws.send(WsMessage::Text(
        json!({ "method": "initialized", "params": {} })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    ws
}

async fn ws_rpc(ws: &mut WsStream, id: &str, method: &str, params: Value) -> Value {
    ws.send(WsMessage::Text(
        json!({ "id": id, "method": method, "params": params })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(20), ws.next())
            .await
            .expect("ws response timeout")
            .expect("ws open")
            .expect("ws frame ok");
        if let WsMessage::Text(txt) = msg {
            let val: Value = serde_json::from_str(&txt).unwrap();
            if val.get("id").and_then(Value::as_str) == Some(id) {
                return val;
            }
        }
    }
}

/// `cowork/provider/auth/logout` must not leave provider-scoped state behind: a disconnected
/// provider's custom models, preferences, discovery cache, OAuth credentials and workspace config
/// refs would otherwise keep steering new chats at it.
#[tokio::test]
async fn logout_purges_every_provider_scoped_store_and_config_ref() {
    let iso = IsolatedEnv::new();
    let paths = get_ai_coworker_paths(Some(&iso.home_dir), &iso.env);

    save_provider_connection(
        &paths,
        StoredConnection {
            service: ProviderName::OpencodeGo,
            mode: ConnectionMode::ApiKey,
            method_id: Some("api_key".into()),
            api_key: Some("oc-secret".into()),
            values: None,
            updated_at: "2026-12-03T00:00:00.000Z".into(),
        },
    )
    .await
    .unwrap();
    upsert_custom_model(&paths, ProviderName::OpencodeGo, "glm-5.1")
        .await
        .unwrap();
    upsert_custom_model(&paths, ProviderName::Google, "gemini-4-neon")
        .await
        .unwrap();
    set_model_preferences(
        &paths,
        ProviderName::OpencodeGo,
        &[ModelPreferenceUpdate {
            id: "glm-5.1".into(),
            enabled: false,
        }],
    )
    .await
    .unwrap();
    write_model_discovery_cache(
        &paths,
        ProviderName::OpencodeGo,
        ModelDiscoveryResult {
            provider: ProviderName::OpencodeGo,
            source: ModelDiscoverySource::Api,
            models: vec![CachedModelDiscoveryModel {
                id: "glm-5.1".into(),
                model: None,
                display_name: "GLM 5.1".into(),
                description: None,
                knowledge_cutoff: None,
                supports_image_input: None,
                is_default: None,
                reasoning: None,
                runtime_options: None,
                runtime_overrides: None,
            }],
            updated_at: None,
            expires_at: None,
            message: None,
        },
        None,
        None,
    )
    .await
    .unwrap();
    let oauth_file = paths.auth_dir.join("oauth-opencode-go.json");
    std::fs::create_dir_all(&paths.auth_dir).unwrap();
    std::fs::write(&oauth_file, r#"{"access_token":"tok"}"#).unwrap();

    let project_cowork_dir = iso.workspace_dir.join(".cowork");
    std::fs::create_dir_all(&project_cowork_dir).unwrap();
    std::fs::write(
        project_cowork_dir.join("config.json"),
        format!(
            "{}
",
            serde_json::to_string_pretty(&json!({
                "provider": "opencode-go",
                "model": "glm-5.1",
                "preferredChildModelRef": "opencode-go:glm-5.1",
                "allowedChildModelRefs": ["opencode-go:glm-5.1", "google:gemini-4-neon"],
                "providerOptions": { "opencode-go": { "reasoningEffort": "high" } }
            }))
            .unwrap()
        ),
    )
    .unwrap();

    let server = start_server(iso.server_options()).await.unwrap();
    let mut ws = connect_initialized_ws(server.ws_url()).await;
    let cwd = iso.workspace_dir.to_string_lossy().into_owned();

    let logout = ws_rpc(
        &mut ws,
        "logout-1",
        "cowork/provider/auth/logout",
        json!({ "cwd": cwd, "provider": "opencode-go" }),
    )
    .await;
    assert_eq!(logout["result"]["event"]["ok"], true, "{logout}");

    let custom = read_custom_model_store(&paths).await.unwrap();
    assert!(!custom.providers.contains_key(&ProviderName::OpencodeGo));
    assert_eq!(custom.providers[&ProviderName::Google].len(), 1);

    let prefs = read_model_preferences_store(&paths).await.unwrap();
    assert!(!prefs.providers.contains_key(&ProviderName::OpencodeGo));

    assert!(
        read_model_discovery_cache(&paths, ProviderName::OpencodeGo, None)
            .await
            .is_none()
    );
    assert!(!oauth_file.exists(), "oauth credentials must be removed");

    let config: Value = serde_json::from_str(
        &std::fs::read_to_string(project_cowork_dir.join("config.json")).unwrap(),
    )
    .unwrap();
    assert!(config.get("provider").is_none(), "{config}");
    assert!(config.get("model").is_none(), "{config}");
    assert!(config.get("preferredChildModelRef").is_none(), "{config}");
    assert_eq!(
        config["allowedChildModelRefs"],
        json!(["google:gemini-4-neon"])
    );
    assert!(config.get("providerOptions").is_none(), "{config}");

    server.shutdown().await;
}
