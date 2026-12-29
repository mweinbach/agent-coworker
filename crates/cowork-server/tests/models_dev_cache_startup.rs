//! Every server start (not only the `cowork-server` binary) installs the accepted on-disk
//! models.dev catalog cache before any model is resolved.
//!
//! The CLI embeds the server through `start_server`. When only the binary loaded
//! `~/.cowork/cache/models-dev.json`, a workspace selecting a model that exists only in a
//! downloaded refresh silently fell back to the provider default in the CLI.
//!
//! The installed catalog is process-wide. This file is its own test binary, every test holds
//! [`CATALOG_LOCK`] and restores the bundled snapshot around itself, and the model id below is
//! unique to these tests.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use cowork_config::models_dev::{models_dev_catalog, reset_models_dev_catalog};
use cowork_config::providers::ProviderName;
use cowork_protocol::WEBSOCKET_SUBPROTOCOL;
use cowork_server::{ServerHandle, ServerOptions, start_server};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A model id that only the cached catalog written by these tests knows.
const CACHE_ONLY_MODEL: &str = "gpt-models-dev-cache-startup-probe";
const CACHE_FETCHED_AT: &str = "2099-06-01T00:00:00.000Z";

static CATALOG_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Restores the bundled catalog when dropped, so a failing assertion cannot leak the test
/// catalog into the next test.
struct CatalogReset;

impl Drop for CatalogReset {
    fn drop(&mut self) {
        reset_models_dev_catalog();
    }
}

struct Iso {
    _root: TempDir,
    home: PathBuf,
    workspace: PathBuf,
    env: HashMap<String, String>,
}

impl Iso {
    fn new(prefix: &str) -> Self {
        let root = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let base = fs::canonicalize(root.path()).unwrap();
        let home = base.join("home");
        let workspace = base.join("workspace");
        fs::create_dir_all(home.join(".cowork").join("cache")).unwrap();
        fs::create_dir_all(workspace.join(".cowork")).unwrap();
        fs::write(
            workspace.join(".cowork").join("config.json"),
            json!({ "provider": "openai", "model": CACHE_ONLY_MODEL, "enableMemory": false })
                .to_string(),
        )
        .unwrap();
        let mut env = HashMap::new();
        env.insert("HOME".into(), home.to_string_lossy().into_owned());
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
        // Startup must install the cache without the network refresh.
        env.insert("COWORK_MODELS_DEV_REFRESH".into(), "0".into());
        env.insert("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into());
        Self {
            _root: root,
            home,
            workspace,
            env,
        }
    }

    fn cache_path(&self) -> PathBuf {
        self.home
            .join(".cowork")
            .join("cache")
            .join("models-dev.json")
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

/// The bundled snapshot re-stamped at `fetched_at`, optionally with [`CACHE_ONLY_MODEL`] added
/// to the OpenAI models (a refresh that introduced a model the built-in catalog lacks).
fn cached_catalog(fetched_at: &str, with_probe_model: bool) -> String {
    let raw = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/models-dev.json"),
    )
    .unwrap();
    let mut catalog: Value = serde_json::from_str(&raw).unwrap();
    catalog["fetchedAt"] = json!(fetched_at);
    if with_probe_model {
        let models = catalog["providers"]["openai"]["models"]
            .as_object_mut()
            .unwrap();
        let mut probe = models["gpt-5.5"].clone();
        let probe_obj = probe.as_object_mut().unwrap();
        probe_obj.insert("id".into(), json!(CACHE_ONLY_MODEL));
        probe_obj.insert("name".into(), json!("Cache Startup Probe"));
        probe_obj.insert("release_date".into(), json!("2020-01-01"));
        probe_obj.remove("status");
        models.insert(CACHE_ONLY_MODEL.into(), probe);
    }
    catalog.to_string()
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
                "clientInfo": { "name": "models-dev-cache-startup", "version": "1.0.0" },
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

/// Starts a thread with no provider/model override, so the workspace config selects the model,
/// and returns `(provider, model)`.
async fn workspace_thread_model(server: &ServerHandle, iso: &Iso) -> (String, String) {
    let mut ws = connect(server.ws_url()).await;
    let cwd = iso.workspace.to_string_lossy().into_owned();
    ws.send(WsMessage::Text(
        json!({ "id": "start", "method": "thread/start", "params": { "cwd": cwd } })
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
        let WsMessage::Text(txt) = frame else {
            continue;
        };
        let val: Value = serde_json::from_str(&txt).unwrap();
        if val.get("id") == Some(&json!("start")) && val.get("method").is_none() {
            let thread = &val["result"]["thread"];
            assert!(thread["id"].is_string(), "thread/start failed: {val}");
            return (
                thread["modelProvider"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                thread["model"].as_str().unwrap_or_default().to_owned(),
            );
        }
    }
}

fn probe_in_active_catalog() -> bool {
    models_dev_catalog()
        .provider_models(ProviderName::Openai)
        .is_some_and(|models| models.contains_key(CACHE_ONLY_MODEL))
}

#[tokio::test]
async fn embedded_server_resolves_a_model_known_only_to_the_cached_catalog() {
    let _lock = CATALOG_LOCK.lock().await;
    reset_models_dev_catalog();
    let _reset = CatalogReset;

    let iso = Iso::new("cowork-models-dev-cache-hit-");
    fs::write(iso.cache_path(), cached_catalog(CACHE_FETCHED_AT, true)).unwrap();

    let server = start_server(iso.options()).await.unwrap();
    let (provider, model) = workspace_thread_model(&server, &iso).await;
    assert_eq!(
        (provider.as_str(), model.as_str()),
        ("openai", CACHE_ONLY_MODEL),
        "the workspace model from the cached catalog must not fall back to the provider default"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn embedded_server_without_a_cache_keeps_the_bundled_catalog() {
    let _lock = CATALOG_LOCK.lock().await;
    reset_models_dev_catalog();
    let _reset = CatalogReset;

    let iso = Iso::new("cowork-models-dev-cache-none-");
    let server = start_server(iso.options()).await.unwrap();
    assert!(!probe_in_active_catalog());
    let (provider, model) = workspace_thread_model(&server, &iso).await;
    assert_eq!(provider, "openai");
    assert_ne!(
        model, CACHE_ONLY_MODEL,
        "unknown model resolves to the default"
    );
    assert!(!model.is_empty());
    server.shutdown().await;
}

#[tokio::test]
async fn embedded_server_ignores_a_corrupt_cache() {
    let _lock = CATALOG_LOCK.lock().await;
    reset_models_dev_catalog();
    let _reset = CatalogReset;

    let iso = Iso::new("cowork-models-dev-cache-corrupt-");
    let valid = cached_catalog(CACHE_FETCHED_AT, true);
    fs::write(iso.cache_path(), &valid[..valid.len() / 2]).unwrap();

    let server = start_server(iso.options()).await.unwrap();
    assert!(!probe_in_active_catalog());
    let (provider, model) = workspace_thread_model(&server, &iso).await;
    assert_eq!(provider, "openai");
    assert_ne!(model, CACHE_ONLY_MODEL);
    server.shutdown().await;
}

#[tokio::test]
async fn a_second_server_does_not_downgrade_the_installed_catalog() {
    let _lock = CATALOG_LOCK.lock().await;
    reset_models_dev_catalog();
    let _reset = CatalogReset;

    let newer = Iso::new("cowork-models-dev-cache-newer-");
    fs::write(newer.cache_path(), cached_catalog(CACHE_FETCHED_AT, true)).unwrap();
    let first = start_server(newer.options()).await.unwrap();
    assert!(probe_in_active_catalog());

    // An older (but still newer-than-bundled) cache without the probe, and a home with none.
    let older = Iso::new("cowork-models-dev-cache-older-");
    fs::write(
        older.cache_path(),
        cached_catalog("2098-01-01T00:00:00.000Z", false),
    )
    .unwrap();
    let second = start_server(older.options()).await.unwrap();
    let bare = Iso::new("cowork-models-dev-cache-bare-");
    let third = start_server(bare.options()).await.unwrap();
    // Starting the first home again re-reads nothing new and changes nothing.
    let again = start_server(newer.options()).await.unwrap();

    assert!(
        probe_in_active_catalog(),
        "an older cache must not replace a newer catalog"
    );
    assert_eq!(
        models_dev_catalog().fetched_at.as_deref(),
        Some(CACHE_FETCHED_AT)
    );
    let (_, model) = workspace_thread_model(&first, &newer).await;
    assert_eq!(model, CACHE_ONLY_MODEL);
    let (_, model) = workspace_thread_model(&again, &newer).await;
    assert_eq!(model, CACHE_ONLY_MODEL);

    for server in [first, second, third, again] {
        server.shutdown().await;
    }
}
