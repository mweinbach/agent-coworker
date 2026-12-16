use std::collections::HashMap;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use chrono::{Duration as ChronoDuration, Utc};
use cowork_config::{
    ConnectionMode, ModelPreferenceUpdate, ProviderName, StoredConnection, get_ai_coworker_paths,
    model_discovery_cache_path, read_model_discovery_cache_sync, save_provider_connection,
    set_model_preferences, upsert_custom_model, write_text_file_atomic,
};
use cowork_providers::catalog::{
    CatalogBuildOptions, build_provider_catalog, default_provider_auth_methods, mask_api_key,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use uuid::Uuid;

/// Per-test scratch base: the canonical `/private/tmp` Seatbelt scratch root on macOS, the
/// platform temp dir (`/tmp` on Linux) elsewhere.
fn test_temp_base() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from("/private/tmp")
    } else {
        std::env::temp_dir()
    }
}

const BUILTIN_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

#[test]
fn masks_api_keys_and_exposes_all_16_provider_auth_methods() {
    assert_eq!(mask_api_key(""), "****");
    assert_eq!(mask_api_key("abc"), "****");
    assert_eq!(mask_api_key("12345678"), "****");
    assert_eq!(mask_api_key("sk-12345678"), "****");
    assert_eq!(mask_api_key("exa-secret-key-1234"), "****...34");
    assert_eq!(mask_api_key("sk-proj-1234567890abcd"), "sk-p...abcd");

    let methods = default_provider_auth_methods();
    assert_eq!(methods.len(), 16);
    for provider in ProviderName::ALL {
        assert!(
            methods.contains_key(provider.as_str()),
            "missing auth methods for {}",
            provider.as_str()
        );
    }

    let google = methods["google"].as_array().unwrap();
    let google_ids: Vec<&str> = google.iter().filter_map(|m| m["id"].as_str()).collect();
    assert_eq!(
        google_ids,
        vec!["api_key", "exa_api_key", "parallel_api_key"]
    );

    let bedrock = methods["bedrock"].as_array().unwrap();
    let bedrock_ids: Vec<&str> = bedrock.iter().filter_map(|m| m["id"].as_str()).collect();
    assert_eq!(
        bedrock_ids,
        vec!["aws_default", "aws_profile", "aws_keys", "api_key"]
    );
    assert!(bedrock[2]["fields"].as_array().unwrap().len() >= 4);

    assert_eq!(
        methods["firepass"][0]["label"].as_str(),
        Some("Fire Pass API key")
    );
    assert_eq!(
        methods["lmstudio"][0]["label"].as_str(),
        Some("API token (optional)")
    );
    assert_eq!(methods["codex-cli"][0]["id"].as_str(), Some("oauth_cli"));
    assert_eq!(methods["codex-cli"][0]["type"].as_str(), Some("oauth"));
    assert_eq!(methods["codex-cli"][0]["oauthMode"].as_str(), Some("auto"));
}

#[tokio::test]
async fn discovers_live_models_caches_with_24h_ttl_and_falls_back_when_offline() {
    let base = test_temp_base().join(format!("cowork-cat-ttl-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&base).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();

    let mut env = HashMap::new();
    env.insert("HOME".to_string(), base.to_string_lossy().into_owned());
    env.insert(
        "COWORK_HOME_OVERRIDE".to_string(),
        base.to_string_lossy().into_owned(),
    );
    let paths = get_ai_coworker_paths(Some(&base), &env);

    save_provider_connection(
        &paths,
        StoredConnection {
            service: ProviderName::Baseten,
            mode: ConnectionMode::ApiKey,
            method_id: Some("api_key".into()),
            api_key: Some("bst-secret-token-1234".into()),
            values: None,
            updated_at: Utc::now().to_rfc3339(),
        },
    )
    .await
    .unwrap();

    let hits = Arc::new(AtomicUsize::new(0));
    let auth_seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let hits_clone = hits.clone();
    let auth_clone = auth_seen.clone();

    let app = Router::new().route(
        "/v1/models",
        get(move |headers: HeaderMap| {
            let h = hits_clone.clone();
            let a = auth_clone.clone();
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                if let Some(val) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
                    a.lock().unwrap().push(val.to_string());
                }
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "data": [
                                { "id": "moonshotai/Kimi-K2.6", "object": "model" },
                                { "id": "text-embedding-3-small", "object": "model" }
                            ]
                        })
                        .to_string(),
                    ))
                    .unwrap()
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut base_url_overrides = HashMap::new();
    base_url_overrides.insert(ProviderName::Baseten, format!("http://127.0.0.1:{port}/v1"));
    // Point LM Studio and public OpenCode endpoints at an unused loopback port so this test stays deterministic and offline
    base_url_overrides.insert(ProviderName::Lmstudio, "http://127.0.0.1:9".to_string());
    base_url_overrides.insert(
        ProviderName::OpencodeGo,
        "http://127.0.0.1:9/v1".to_string(),
    );
    base_url_overrides.insert(
        ProviderName::OpencodeZen,
        "http://127.0.0.1:9/v1".to_string(),
    );

    // 1. Force refresh populates 24h cache and sends `Api-Key` header for Baseten
    let cat1 = build_provider_catalog(&CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: base.clone(),
        env: env.clone(),
        provider_options: None,
        refresh: true,
        discovery_timeout_ms: Some(3_000),
        base_url_overrides: base_url_overrides.clone(),
    })
    .await;

    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        auth_seen.lock().unwrap().as_slice(),
        &["Api-Key bst-secret-token-1234"]
    );
    let baseten_entry = cat1
        .all
        .iter()
        .find(|e| e.id == ProviderName::Baseten)
        .unwrap();
    assert_eq!(baseten_entry.models.len(), 1);
    assert_eq!(baseten_entry.models[0].id, "moonshotai/Kimi-K2.6");

    let cache_path = model_discovery_cache_path(&paths, ProviderName::Baseten, None);
    assert!(cache_path.is_file());
    #[cfg(unix)]
    assert_eq!(
        std::fs::metadata(&cache_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // 2. Subsequent read without `refresh: true` serves fresh 24h cache with 0 new HTTP hits
    let _cat2 = build_provider_catalog(&CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: base.clone(),
        env: env.clone(),
        provider_options: None,
        refresh: false,
        discovery_timeout_ms: Some(3_000),
        base_url_overrides: base_url_overrides.clone(),
    })
    .await;
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // 3. Expire the cache TTL and verify non-forced read re-fetches from server
    let mut expired = read_model_discovery_cache_sync(&paths, ProviderName::Baseten, None).unwrap();
    expired.expires_at = Some((Utc::now() - ChronoDuration::hours(1)).to_rfc3339());
    write_text_file_atomic(
        &cache_path,
        &serde_json::to_string_pretty(&expired).unwrap(),
        Some(0o600),
    )
    .unwrap();

    let _cat3 = build_provider_catalog(&CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: base.clone(),
        env: env.clone(),
        provider_options: None,
        refresh: false,
        discovery_timeout_ms: Some(3_000),
        base_url_overrides: base_url_overrides.clone(),
    })
    .await;
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    // 4. Stop server and force refresh -> falls back to cached models with state = "unreachable"
    srv.abort();
    let cat4 = build_provider_catalog(&CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: base.clone(),
        env: env.clone(),
        provider_options: None,
        refresh: true,
        discovery_timeout_ms: Some(500),
        base_url_overrides,
    })
    .await;
    let baseten_offline = cat4
        .all
        .iter()
        .find(|e| e.id == ProviderName::Baseten)
        .unwrap();
    assert_eq!(baseten_offline.state.as_deref(), Some("unreachable"));
    assert_eq!(baseten_offline.models[0].id, "moonshotai/Kimi-K2.6");

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn merges_custom_models_applies_preferences_and_repairs_disabled_default_model() {
    let base = test_temp_base().join(format!("cowork-cat-prefs-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&base).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();

    let mut env = HashMap::new();
    env.insert("HOME".to_string(), base.to_string_lossy().into_owned());
    env.insert(
        "COWORK_HOME_OVERRIDE".to_string(),
        base.to_string_lossy().into_owned(),
    );
    let paths = get_ai_coworker_paths(Some(&base), &env);

    // Add a custom GPT-5 deployment on OpenAI
    upsert_custom_model(&paths, ProviderName::Openai, "gpt-5.4-custom-deploy")
        .await
        .unwrap();

    let mut base_url_overrides = HashMap::new();
    base_url_overrides.insert(ProviderName::Lmstudio, "http://127.0.0.1:9".to_string());

    let cat_initial = build_provider_catalog(&CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: base.clone(),
        env: env.clone(),
        provider_options: None,
        refresh: false,
        discovery_timeout_ms: Some(500),
        base_url_overrides: base_url_overrides.clone(),
    })
    .await;
    assert_eq!(cat_initial.all.len(), 16);

    let openai_initial = cat_initial
        .all
        .iter()
        .find(|e| e.id == ProviderName::Openai)
        .unwrap();
    let initial_default = openai_initial.default_model.clone();
    assert!(!initial_default.is_empty());

    let custom_model = openai_initial
        .models
        .iter()
        .find(|m| m.id == "gpt-5.4-custom-deploy")
        .expect("custom model merged");
    assert_eq!(
        custom_model
            .runtime_options
            .as_ref()
            .and_then(|m| m.get("source"))
            .and_then(Value::as_str),
        Some("custom")
    );
    assert!(
        custom_model.reasoning.is_some(),
        "custom gpt-5 model should advertise reasoning efforts"
    );

    // Disable the default OpenAI model -> `defaultModel` and `defaults["openai"]` MUST repair to an enabled model!
    set_model_preferences(
        &paths,
        ProviderName::Openai,
        &[ModelPreferenceUpdate {
            id: initial_default.clone(),
            enabled: false,
        }],
    )
    .await
    .unwrap();

    let cat_after_disable = build_provider_catalog(&CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: base.clone(),
        env: env.clone(),
        provider_options: None,
        refresh: false,
        discovery_timeout_ms: Some(500),
        base_url_overrides,
    })
    .await;

    let openai_after = cat_after_disable
        .all
        .iter()
        .find(|e| e.id == ProviderName::Openai)
        .unwrap();
    let disabled_entry = openai_after
        .models
        .iter()
        .find(|m| m.id == initial_default)
        .unwrap();
    assert_eq!(disabled_entry.enabled, Some(false));
    assert_ne!(openai_after.default_model, initial_default);
    assert_eq!(
        cat_after_disable.default.get("openai"),
        Some(&openai_after.default_model)
    );
    // Enabled models MUST omit `enabled` (`None`), never `Some(true)`
    let repair_target = openai_after
        .models
        .iter()
        .find(|m| m.id == openai_after.default_model)
        .unwrap();
    assert_eq!(repair_target.enabled, None);

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn discovers_codex_cli_models_via_app_server_caches_with_24h_ttl_and_refreshes_on_expiry() {
    let base = test_temp_base().join(format!("cowork-cat-codex-{}", Uuid::new_v4()));
    let home = base.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let home = std::fs::canonicalize(&home).unwrap();

    let mut env = HashMap::new();
    env.insert("HOME".to_string(), home.to_string_lossy().into_owned());
    env.insert(
        "COWORK_HOME_OVERRIDE".to_string(),
        home.to_string_lossy().into_owned(),
    );
    let paths = get_ai_coworker_paths(Some(&home), &env);

    // Populate isolated `<homedir>/.cowork/auth/codex-cli/auth.json`
    std::fs::create_dir_all(&paths.codex_auth_dir).unwrap();
    write_text_file_atomic(
        &paths.codex_auth_dir.join("auth.json"),
        r#"{"access_token":"codex-cat-tok","email":"dev@example.com"}"#,
        Some(0o600),
    )
    .unwrap();

    let counter_file = base.join("model_list_calls.txt");
    let script_path = base.join("mock_codex_catalog.mjs");
    std::fs::write(
        &script_path,
        format!(
            r#"import fs from "node:fs";
import readline from "node:readline";

const counterFile = {counter:?};
const expectedCodexHome = {codex_home:?};
if (process.env.CODEX_HOME !== expectedCodexHome) {{
  process.stderr.write(`Unexpected CODEX_HOME: ${{process.env.CODEX_HOME}}\n`);
  process.exit(2);
}}

const rl = readline.createInterface({{ input: process.stdin, crlfDelay: Infinity }});
function send(obj) {{
  process.stdout.write(JSON.stringify(obj) + "\n");
}}

rl.on("line", (line) => {{
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === "initialize") {{
    send({{ id: msg.id, result: {{ serverInfo: {{ name: "mock-codex", version: "0.160.0" }} }} }});
  }} else if (msg.method === "account/read") {{
    send({{ id: msg.id, result: {{ account: {{ email: "dev@example.com", planType: "pro" }}, requiresOpenaiAuth: false }} }});
  }} else if (msg.method === "model/list") {{
    const prev = fs.existsSync(counterFile) ? Number(fs.readFileSync(counterFile, "utf8")) : 0;
    const next = prev + 1;
    fs.writeFileSync(counterFile, String(next), "utf8");
    if (!msg.params?.cursor) {{
      send({{
        id: msg.id,
        result: {{
          data: [{{
            id: `gpt-5.4-codex-live-p${{next}}`,
            displayName: "GPT-5.4 Codex Live",
            isDefault: true,
            supportsImageInput: true,
            reasoningEfforts: ["low", "medium", "high", "xhigh"],
            defaultReasoningEffort: "high"
          }}],
          nextCursor: "page-2"
        }}
      }});
    }} else {{
      send({{
        id: msg.id,
        result: {{
          data: [{{
            id: "gpt-5.3-codex-mini",
            displayName: "GPT-5.3 Codex Mini",
            isDefault: false,
            supportsImageInput: false,
            reasoningEfforts: ["low", "medium"],
            defaultReasoningEffort: "medium"
          }}],
          nextCursor: null
        }}
      }});
    }}
  }}
}});
"#,
            counter = counter_file.to_string_lossy(),
            codex_home = paths.codex_auth_dir.to_string_lossy(),
        ),
    )
    .unwrap();

    let node = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(format!("node{}", std::env::consts::EXE_SUFFIX)))
        .find(|path| path.is_file())
        .expect("node executable on PATH");
    env.insert(
        "COWORK_CODEX_APP_SERVER_BIN".into(),
        node.display().to_string(),
    );
    env.insert(
        "COWORK_CODEX_APP_SERVER_ARGS".into(),
        json!([script_path]).to_string(),
    );

    let mut base_url_overrides = HashMap::new();
    base_url_overrides.insert(ProviderName::Lmstudio, "http://127.0.0.1:9".to_string());
    base_url_overrides.insert(
        ProviderName::OpencodeGo,
        "http://127.0.0.1:9/v1".to_string(),
    );
    base_url_overrides.insert(
        ProviderName::OpencodeZen,
        "http://127.0.0.1:9/v1".to_string(),
    );

    // 1. `refresh: true` queries `codex app-server` `model/list` (both pages) and writes 24h cache
    let cat1 = build_provider_catalog(&CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: home.clone(),
        env: env.clone(),
        provider_options: None,
        refresh: true,
        discovery_timeout_ms: Some(5_000),
        base_url_overrides: base_url_overrides.clone(),
    })
    .await;

    let calls_after_refresh: usize = std::fs::read_to_string(&counter_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(
        calls_after_refresh, 2,
        "expected 2 paginated model/list calls"
    );

    let codex_entry = cat1
        .all
        .iter()
        .find(|e| e.id == ProviderName::CodexCli)
        .unwrap();
    assert_eq!(codex_entry.state.as_deref(), Some("ready"));
    assert!(
        codex_entry
            .models
            .iter()
            .any(|m| m.id == "gpt-5.4-codex-live-p1")
    );
    assert!(
        codex_entry
            .models
            .iter()
            .any(|m| m.id == "gpt-5.3-codex-mini")
    );
    assert_eq!(codex_entry.default_model, "gpt-5.4-codex-live-p1");

    let cache_path = model_discovery_cache_path(&paths, ProviderName::CodexCli, None);
    assert!(cache_path.is_file());

    // 2. Subsequent read within 24h TTL (`refresh: false`) serves from cache without spawning codex
    let _cat2 = build_provider_catalog(&CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: home.clone(),
        env: env.clone(),
        provider_options: None,
        refresh: false,
        discovery_timeout_ms: Some(5_000),
        base_url_overrides: base_url_overrides.clone(),
    })
    .await;
    let calls_cached: usize = std::fs::read_to_string(&counter_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(calls_cached, 2, "fresh 24h cache must not re-query codex");

    // 3. Expire 24h cache TTL -> authenticated non-forced read (`refresh: false`) re-queries `model/list` and updates cache
    let mut expired =
        read_model_discovery_cache_sync(&paths, ProviderName::CodexCli, None).unwrap();
    expired.expires_at = Some((Utc::now() - ChronoDuration::hours(2)).to_rfc3339());
    write_text_file_atomic(
        &cache_path,
        &serde_json::to_string_pretty(&expired).unwrap(),
        Some(0o600),
    )
    .unwrap();

    let cat3 = build_provider_catalog(&CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: home.clone(),
        env: env.clone(),
        provider_options: None,
        refresh: false,
        discovery_timeout_ms: Some(5_000),
        base_url_overrides,
    })
    .await;
    let calls_after_expiry: usize = std::fs::read_to_string(&counter_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(
        calls_after_expiry, 4,
        "expired 24h cache must trigger live model/list refresh when authenticated"
    );
    let codex_entry_3 = cat3
        .all
        .iter()
        .find(|e| e.id == ProviderName::CodexCli)
        .unwrap();
    assert!(
        codex_entry_3
            .models
            .iter()
            .any(|m| m.id == "gpt-5.4-codex-live-p3")
    );

    let refreshed_cache =
        read_model_discovery_cache_sync(&paths, ProviderName::CodexCli, None).unwrap();
    let refreshed_exp =
        chrono::DateTime::parse_from_rfc3339(refreshed_cache.expires_at.as_deref().unwrap())
            .unwrap();
    assert!(refreshed_exp > Utc::now());

    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[tokio::test]
async fn client_logins_are_detected_refreshed_and_never_imported() {
    use cowork_providers::{build_provider_statuses, read_provider_catalog_snapshot};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let bin = home.join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let mut opts = CatalogBuildOptions {
        homedir: home.clone(),
        built_in_dir: BUILTIN_DIR.into(),
        env: HashMap::from([
            ("HOME".to_owned(), home.display().to_string()),
            (
                "PATH".to_owned(),
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            ),
            (
                "COWORK_ANTIGRAVITY_ACP_BIN".to_owned(),
                bin.join("agy").display().to_string(),
            ),
            ("OPENAI_API_KEY".to_owned(), "unrelated-test-key".to_owned()),
        ]),
        provider_options: None,
        refresh: false,
        discovery_timeout_ms: Some(200),
        base_url_overrides: HashMap::from([(ProviderName::Lmstudio, "http://127.0.0.1:9".into())]),
    };
    for name in ["codex", "claude", "agy"] {
        let file = bin.join(name);
        std::fs::write(&file, r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
home = Path(os.environ["HOME"])
active = not (home / "signed-out").exists()
assert "OPENAI_API_KEY" not in os.environ
name = Path(sys.argv[0]).name
if not (name == "codex" and sys.argv[1:] == ["--version"]):
    with (home / "checks").open("a") as log: print(name, file=log)
if name == "claude":
    assert "CLAUDE_CONFIG_DIR" not in os.environ and sys.argv[-2:] == ["auth", "status"]
    print(json.dumps({"loggedIn": True, "authMethod": "claude.ai" if active else "api_key", "email": "private@example.org"}))
elif name == "agy":
    assert sys.argv[1:] == ["models"]
    print("gemini-4-neon" if active else "sign in required")
    sys.exit(0 if active else 1)
else:
    if sys.argv[1:] == ["--version"]:
        print("codex-cli 0.178.0")
        sys.exit(0)
    assert "CODEX_HOME" not in os.environ and sys.argv[1] == "app-server"
    for line in sys.stdin:
        msg = json.loads(line)
        method = msg["method"]
        if method == "initialized": continue
        if method == "account/read":
            assert msg["params"] == {"refreshToken": False}
            result = {"account":{"type":"chatgpt" if active else "apiKey", "email":"private@example.org"}}
        elif method == "initialize": result = {}
        else: raise AssertionError(method)
        print(json.dumps({"id":msg["id"], "result":result}), flush=True)
"#).unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let clients = [
        ProviderName::CodexCli,
        ProviderName::ClaudeSdk,
        ProviderName::AntigravityAcp,
    ];
    let statuses = build_provider_statuses(&opts, false).await;
    let catalog = build_provider_catalog(&opts).await;
    let snapshot = read_provider_catalog_snapshot(&opts).await;
    for provider in clients {
        let status = statuses.iter().find(|s| s.provider == provider).unwrap();
        assert!(status.authorized && status.verified, "{status:?}");
        assert_eq!(status.mode, "oauth");
        assert_eq!(status.method_id.as_deref(), Some("oauth_client"));
        assert!(status.account.is_none());
        assert!(catalog.connected.iter().any(|id| id == provider.as_str()));
        assert!(snapshot.configured.contains(&provider));
    }
    assert!(
        !serde_json::to_string(&statuses)
            .unwrap()
            .contains("private@example.org")
    );
    let paths = get_ai_coworker_paths(Some(&home), &opts.env);
    assert!(!paths.codex_auth_dir.join("auth.json").exists());
    assert!(!paths.auth_dir.join("connections.json").exists());
    let count = || {
        std::fs::read_to_string(home.join("checks"))
            .unwrap()
            .lines()
            .count()
    };
    assert_eq!(count(), 3, "catalog and snapshots reused status checks");

    std::fs::write(home.join("signed-out"), "").unwrap();
    let refreshed = build_provider_statuses(&opts, false).await;
    assert_eq!(count(), 6);
    let after = read_provider_catalog_snapshot(&opts).await;
    for provider in clients {
        assert!(
            !refreshed
                .iter()
                .find(|s| s.provider == provider)
                .unwrap()
                .authorized
        );
        assert!(!after.configured.contains(&provider));
    }

    // Saved and explicit credentials win and must not launch client probes.
    std::fs::write(paths.codex_auth_dir.join("auth.json"), "{}").unwrap();
    opts.env
        .insert("ANTHROPIC_API_KEY".into(), "explicit-test-key".into());
    opts.env.insert("AGY_ADC_AUTH".into(), "true".into());
    let explicit = build_provider_statuses(&opts, false).await;
    for provider in clients {
        let status = explicit.iter().find(|s| s.provider == provider).unwrap();
        assert!(status.authorized);
        assert_ne!(status.method_id.as_deref(), Some("oauth_client"));
    }
    assert_eq!(count(), 6);
}

#[tokio::test]
async fn google_discovery_filters_normalizes_sorts_and_avoids_eap_default() {
    use cowork_config::{ModelDiscoveryResult, ModelDiscoverySource, write_model_discovery_cache};
    use cowork_providers::catalog::read_provider_catalog_snapshot;

    let base = test_temp_base().join(format!("cowork-cat-google-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&base).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();

    let mut env = HashMap::new();
    env.insert("HOME".to_string(), base.to_string_lossy().into_owned());
    env.insert(
        "COWORK_HOME_OVERRIDE".to_string(),
        base.to_string_lossy().into_owned(),
    );
    let paths = get_ai_coworker_paths(Some(&base), &env);

    save_provider_connection(
        &paths,
        StoredConnection {
            service: ProviderName::Google,
            mode: ConnectionMode::ApiKey,
            method_id: Some("api_key".into()),
            api_key: Some("goog-test-key-123456".into()),
            values: None,
            updated_at: Utc::now().to_rfc3339(),
        },
    )
    .await
    .unwrap();

    let api_payload = json!({
        "models": [
            {
                "name": "models/gemini-4-cobalt-m-eap",
                "displayName": "[Confidential] Gemini 4 Cobalt-M EAP",
                "description": "[Confidential] Gemini 4 Cobalt-M EAP",
                "supportedGenerationMethods": ["generateContent", "streamGenerateContent"]
            },
            {
                "name": "models/gemini-4-helium-eap",
                "displayName": "[Confidential] Gemini 4 Helium EAP",
                "description": "[Confidential] Gemini 4 Helium EAP",
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/gemini-4-hydrogen-compaction-eap",
                "displayName": "[Confidential] Gemini 4 Hydrogen Compaction EAP",
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/gemini-4-flash-compaction-eap",
                "displayName": "[Confidential] Gemini 4 Flash Compaction EAP",
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/gemini-robotics-er-2-preview",
                "displayName": "Gemini Robotics-ER 2 Preview",
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/gemini-2.5-computer-use-preview-10-2025",
                "displayName": "Gemini 2.5 Computer Use Preview 10-2025",
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/gemini-2.5-flash-preview-tts",
                "displayName": "Gemini 2.5 Flash Preview TTS",
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/gemini-embedding-001",
                "displayName": "Gemini Embedding 001",
                "supportedGenerationMethods": ["embedContent"]
            },
            {
                "name": "models/gemma-4-31b-it",
                "displayName": "Gemma 4 31B IT",
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/gemini-nano-banana-2.1",
                "displayName": "Nano Banana 2.1",
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/gemini-3.1-pro-preview",
                "displayName": "Gemini 3.1 Pro Preview",
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/gemini-4-carbon",
                "displayName": "Gemini 4 Carbon",
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/gemini-4-hydrogen",
                "displayName": "Gemini 4 Hydrogen",
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/gemini-4-neon",
                "displayName": "Gemini 4 Neon",
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/gemini-omni-1.2-flash",
                "displayName": "Gemini Omni 1.2 Flash",
                "supportedGenerationMethods": ["generateContent"]
            }
        ]
    });

    let body_text = api_payload.to_string();
    let app = Router::new().route(
        "/v1beta/models",
        get(move || {
            let body = body_text.clone();
            async move {
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap()
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut base_url_overrides = HashMap::new();
    base_url_overrides.insert(
        ProviderName::Google,
        format!("http://127.0.0.1:{port}/v1beta/models"),
    );
    base_url_overrides.insert(ProviderName::Lmstudio, "http://127.0.0.1:9".to_string());
    base_url_overrides.insert(
        ProviderName::OpencodeGo,
        "http://127.0.0.1:9/v1".to_string(),
    );
    base_url_overrides.insert(
        ProviderName::OpencodeZen,
        "http://127.0.0.1:9/v1".to_string(),
    );

    // Reproduce the user's preferences: curated default disabled, Gemini 4 + EAP enabled.
    set_model_preferences(
        &paths,
        ProviderName::Google,
        &[
            ModelPreferenceUpdate {
                id: "gemini-3.1-pro-preview".into(),
                enabled: false,
            },
            ModelPreferenceUpdate {
                id: "gemini-4-carbon".into(),
                enabled: true,
            },
            ModelPreferenceUpdate {
                id: "gemini-4-hydrogen".into(),
                enabled: true,
            },
            ModelPreferenceUpdate {
                id: "gemini-4-neon".into(),
                enabled: true,
            },
            ModelPreferenceUpdate {
                id: "gemini-4-cobalt-m-eap".into(),
                enabled: true,
            },
            ModelPreferenceUpdate {
                id: "gemini-4-helium-eap".into(),
                enabled: true,
            },
        ],
    )
    .await
    .unwrap();

    let opts = CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: base.clone(),
        env: env.clone(),
        provider_options: None,
        refresh: true,
        discovery_timeout_ms: Some(3_000),
        base_url_overrides: base_url_overrides.clone(),
    };
    let cat = build_provider_catalog(&opts).await;
    srv.abort();

    let google = cat
        .all
        .iter()
        .find(|e| e.id == ProviderName::Google)
        .unwrap();
    let ids: Vec<&str> = google.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "gemini-3.1-pro-preview",
            "gemini-4-neon",
            "gemini-4-hydrogen",
            "gemini-4-carbon",
            "gemini-omni-1.2-flash",
            "gemini-nano-banana-2.1",
            "gemini-4-cobalt-m-eap",
            "gemini-4-helium-eap",
        ],
        "expected curated -> models.dev (newest first) -> other non-EAP -> EAP"
    );

    // Leading `[Confidential] ` is stripped while keeping model IDs and `EAP` intact.
    let cobalt = google
        .models
        .iter()
        .find(|m| m.id == "gemini-4-cobalt-m-eap")
        .unwrap();
    assert_eq!(cobalt.display_name, "Gemini 4 Cobalt-M EAP");
    let helium = google
        .models
        .iter()
        .find(|m| m.id == "gemini-4-helium-eap")
        .unwrap();
    assert_eq!(helium.display_name, "Gemini 4 Helium EAP");

    // Disabled static default repairs to the top enabled non-EAP model, never Cobalt-M EAP.
    assert_eq!(google.default_model, "gemini-4-neon");
    assert_eq!(
        cat.default.get("google").map(String::as_str),
        Some("gemini-4-neon")
    );

    let enabled_ids: Vec<&str> = google
        .models
        .iter()
        .filter(|m| m.enabled != Some(false))
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(
        enabled_ids,
        vec![
            "gemini-4-neon",
            "gemini-4-hydrogen",
            "gemini-4-carbon",
            "gemini-4-cobalt-m-eap",
            "gemini-4-helium-eap",
        ]
    );

    // Stale cache written before this fix is normalized, filtered, and sorted on read too.
    write_model_discovery_cache(
        &paths,
        ProviderName::Google,
        ModelDiscoveryResult {
            provider: ProviderName::Google,
            source: ModelDiscoverySource::Api,
            models: serde_json::from_value(json!([
                {
                    "id": "gemini-4-cobalt-m-eap",
                    "displayName": "[Confidential] Gemini 4 Cobalt-M EAP",
                    "description": "[Confidential] Gemini 4 Cobalt-M EAP"
                },
                {
                    "id": "gemini-4-hydrogen-compaction-eap",
                    "displayName": "[Confidential] Gemini 4 Hydrogen Compaction EAP"
                },
                {
                    "id": "gemini-robotics-er-2-preview",
                    "displayName": "Gemini Robotics-ER 2 Preview"
                },
                {
                    "id": "gemini-4-secret-preview",
                    "displayName": "[Confidential] Gemini 4 Secret Preview",
                    "description": "[Confidential] Gemini 4 Secret Preview"
                },
                {
                    "id": "gemini-4-carbon",
                    "displayName": "Gemini 4 Carbon"
                },
                {
                    "id": "gemini-4-neon",
                    "displayName": "Gemini 4 Neon"
                }
            ]))
            .unwrap(),
            updated_at: None,
            expires_at: None,
            message: None,
        },
        None,
        None,
    )
    .await
    .unwrap();

    let snapshot = read_provider_catalog_snapshot(&CatalogBuildOptions {
        refresh: false,
        ..opts.clone()
    })
    .await;
    let snap_google = snapshot
        .all
        .iter()
        .find(|e| e.id == ProviderName::Google)
        .unwrap();
    let snap_ids: Vec<&str> = snap_google.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        snap_ids,
        vec![
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-4-cobalt-m-eap",
            "gemini-4-secret-preview",
        ]
    );
    assert_eq!(snap_google.default_model, "gemini-4-neon");
    assert_eq!(snap_google.models[2].display_name, "Gemini 4 Cobalt-M EAP");
    assert_eq!(
        snap_google.models[3].display_name,
        "Gemini 4 Secret Preview"
    );

    // When the user disables every non-EAP model, default repair still falls back to an enabled EAP model.
    set_model_preferences(
        &paths,
        ProviderName::Google,
        &[
            ModelPreferenceUpdate {
                id: "gemini-4-neon".into(),
                enabled: false,
            },
            ModelPreferenceUpdate {
                id: "gemini-4-carbon".into(),
                enabled: false,
            },
            ModelPreferenceUpdate {
                id: "gemini-4-cobalt-m-eap".into(),
                enabled: true,
            },
        ],
    )
    .await
    .unwrap();
    let only_eap = read_provider_catalog_snapshot(&CatalogBuildOptions {
        refresh: false,
        ..opts
    })
    .await;
    let only_eap_google = only_eap
        .all
        .iter()
        .find(|e| e.id == ProviderName::Google)
        .unwrap();
    assert_eq!(only_eap_google.default_model, "gemini-4-cobalt-m-eap");

    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[tokio::test]
async fn antigravity_acp_discovery_queries_acp_caches_and_isolates_api_key() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let counter_file = home.join("acp-calls");
    let fake_agy = home.join("fake-agy");
    std::fs::write(
        &fake_agy,
        r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

home = Path(os.environ["HOME"])
if sys.argv[1:] == ["models"]:
    print("agy-cobalt")
    sys.exit(0)
counter = home / "acp-calls"
calls = int(counter.read_text().strip()) if counter.exists() else 0
counter.write_text(str(calls + 1))

assert "super-secret-gemini-key" not in os.environ.get("GEMINI_API_KEY", "")
assert "acp" in sys.argv[1:]
assert "--disable-telemetry" in sys.argv[1:]
if os.environ.get("TEST_EXPECT_API_KEY") == "1":
    assert "--gemini-dir" in sys.argv[1:]
    assert os.environ.get("GOOGLE_GEMINI_BASE_URL", "").startswith("http://127.0.0.1:")
else:
    assert "--include-default-customizations=false" in sys.argv[1:]

for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    if method == "initialize":
        result = {
            "protocolVersion": 1,
            "agentCapabilities": {
                "promptCapabilities": {"image": True},
                "sessionCapabilities": {"close": {}},
            },
        }
    elif method == "session/new":
        if os.environ.get("TEST_EXPECT_API_KEY") == "1":
            model_id = "gemini-3.8-flash"
            model_name = "Gemini 3.8 Flash"
        else:
            model_id = "agy-cobalt" if calls == 0 else "agy-helium"
            model_name = "Gemini Cobalt" if calls == 0 else "Gemini Helium"
        result = {
            "sessionId": f"sess-{calls}",
            "models": {
                "currentModelId": f"{model_id}-high",
                "availableModels": [
                    {"modelId": f"{model_id}-low", "name": f"{model_name} (Low)"},
                    {"modelId": f"{model_id}-high", "name": f"{model_name} (High)"},
                    {"modelId": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)"},
                ],
            },
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "currentValue": model_id,
                    "options": [
                        {"value": model_id, "name": model_name},
                        {"value": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)"},
                    ],
                },
                {
                    "id": "thought_level",
                    "category": "thought_level",
                    "currentValue": "high",
                    "options": [{"value": "low"}, {"value": "high"}],
                },
            ],
        }
    elif method == "session/close":
        result = {}
    else:
        continue
    print(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": result}), flush=True)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o700)).unwrap();

    let mut env = HashMap::from([
        ("HOME".to_owned(), home.display().to_string()),
        ("PATH".to_owned(), std::env::var("PATH").unwrap()),
        (
            "COWORK_ANTIGRAVITY_ACP_BIN".to_owned(),
            fake_agy.display().to_string(),
        ),
    ]);
    let base_url_overrides =
        HashMap::from([(ProviderName::Lmstudio, "http://127.0.0.1:9".to_owned())]);
    let paths = get_ai_coworker_paths(Some(&home), &env);

    // 1. Refresh discovers live ACP models, enables them by default, and writes 24h cache.
    let cat1 = build_provider_catalog(&CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: home.clone(),
        env: env.clone(),
        provider_options: None,
        refresh: true,
        discovery_timeout_ms: Some(5_000),
        base_url_overrides: base_url_overrides.clone(),
    })
    .await;
    let agy1 = cat1
        .all
        .iter()
        .find(|e| e.id == ProviderName::AntigravityAcp)
        .unwrap();
    assert_eq!(agy1.state.as_deref(), Some("ready"));
    assert_eq!(agy1.default_model, "agy-cobalt");
    assert_eq!(agy1.models.len(), 2);
    assert_eq!(agy1.models[0].id, "agy-cobalt");
    assert_eq!(agy1.models[0].display_name, "Gemini Cobalt");
    assert!(agy1.models[0].supports_image_input);
    assert_eq!(agy1.models[0].enabled, None);
    assert_eq!(agy1.models[1].id, "gemini-pro-orchestrator-neon");
    assert_eq!(agy1.models[1].reasoning, None);
    assert_eq!(agy1.models[1].enabled, None);
    let cache_path = model_discovery_cache_path(&paths, ProviderName::AntigravityAcp, None);
    assert!(cache_path.is_file());
    assert_eq!(std::fs::read_to_string(&counter_file).unwrap().trim(), "1");

    // 2. Non-refresh read reuses fresh cache without spawning agy.
    let _cat2 = build_provider_catalog(&CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: home.clone(),
        env: env.clone(),
        provider_options: None,
        refresh: false,
        discovery_timeout_ms: Some(5_000),
        base_url_overrides: base_url_overrides.clone(),
    })
    .await;
    assert_eq!(std::fs::read_to_string(&counter_file).unwrap().trim(), "1");

    // 3. Expired cache re-queries ACP even when refresh is false.
    let mut expired =
        read_model_discovery_cache_sync(&paths, ProviderName::AntigravityAcp, None).unwrap();
    expired.expires_at = Some((Utc::now() - ChronoDuration::hours(2)).to_rfc3339());
    write_text_file_atomic(
        &cache_path,
        &serde_json::to_string_pretty(&expired).unwrap(),
        Some(0o600),
    )
    .unwrap();
    let cat3 = build_provider_catalog(&CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: home.clone(),
        env: env.clone(),
        provider_options: None,
        refresh: false,
        discovery_timeout_ms: Some(5_000),
        base_url_overrides: base_url_overrides.clone(),
    })
    .await;
    let agy3 = cat3
        .all
        .iter()
        .find(|e| e.id == ProviderName::AntigravityAcp)
        .unwrap();
    assert_eq!(agy3.default_model, "agy-helium");
    assert_eq!(std::fs::read_to_string(&counter_file).unwrap().trim(), "2");

    // 4. API key mode uses isolated --gemini-dir and loopback credential proxy (never raw key).
    save_provider_connection(
        &paths,
        StoredConnection {
            service: ProviderName::AntigravityAcp,
            mode: ConnectionMode::ApiKey,
            method_id: Some("api_key".into()),
            api_key: Some("super-secret-gemini-key".into()),
            values: None,
            updated_at: Utc::now().to_rfc3339(),
        },
    )
    .await
    .unwrap();
    env.insert("TEST_EXPECT_API_KEY".into(), "1".into());
    let cat4 = build_provider_catalog(&CatalogBuildOptions {
        built_in_dir: BUILTIN_DIR.into(),
        homedir: home,
        env,
        provider_options: None,
        refresh: true,
        discovery_timeout_ms: Some(5_000),
        base_url_overrides,
    })
    .await;
    let agy4 = cat4
        .all
        .iter()
        .find(|e| e.id == ProviderName::AntigravityAcp)
        .unwrap();
    assert_eq!(agy4.default_model, "gemini-3.8-flash");
    assert!(agy4.models[0].supports_image_input);
}
