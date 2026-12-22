use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use cowork_config::{
    AiCoworkerPaths, ConnectionMode, FileLockOptions, ModelCompactionMode, ModelPreferenceUpdate,
    ProviderName, StoredConnection, ToolCallingStrategy, clear_model_discovery_cache,
    delete_custom_model, file_lock_root_for_cowork_home, get_ai_coworker_paths,
    purge_provider_config_refs, read_connection_store, read_connection_store_for_update_sync,
    remove_provider_connection, remove_provider_custom_models, reset_model_preferences,
    save_provider_connection, set_model_compaction, set_model_preferences, upsert_custom_model,
    with_file_lock, workspace_config_path_is_confined, write_connection_store,
};
use cowork_protocol::{
    ConnectorsOpenAiNativeSetEnabledParams, JsonRpcLiteError, ProviderAuthAuthorizeParams,
    ProviderAuthCallbackParams, ProviderAuthCopyApiKeyParams, ProviderAuthLogoutParams,
    ProviderAuthSetApiKeyParams, ProviderAuthSetConfigParams, ProviderCapabilitiesCheckParams,
    ProviderCatalogReadParams, ProviderCodexAppServerStatusParams,
    ProviderCodexAppServerUpdateParams, ProviderCustomModelAddParams,
    ProviderCustomModelDeleteParams, ProviderLmStudioLocalStartParams,
    ProviderLmStudioLocalStatusParams, ProviderModelCompactionMode,
    ProviderModelResetEnabledParams, ProviderModelSetCompactionParams,
    ProviderModelSetEnabledParams, ProviderRuntimeStatusParams, ProviderRuntimeUpdateParams,
    ProviderStatusRefreshParams, error_codes,
};
use cowork_providers::CatalogBuildOptions;
use cowork_providers::antigravity_acp::{
    AntigravityAcpInstallOptions, antigravity_acp_override_configured,
    resolve_antigravity_acp_release, resolve_antigravity_acp_status,
    update_managed_antigravity_acp,
};
use cowork_providers::chat_completions::lmstudio::{
    LmStudioLocalService, is_loopback_lmstudio_url, resolve_lmstudio_options,
};
use cowork_providers::claude_sdk::{
    ClaudeSdkInstallOptions, claude_sdk_override_configured, resolve_claude_sdk_status,
    update_managed_claude_sdk,
};
use cowork_providers::codex_app_server::{
    CodexAppServerClient, CodexInstallStatus, CodexNotification,
    await_codex_chatgpt_login_completion, clear_codex_version_cache,
    codex_app_server_override_configured, logout_codex_account,
    parse_codex_chatgpt_login_challenge, read_openai_native_connectors,
    resolve_codex_app_server_status, resolve_codex_home, set_openai_native_connector_enabled,
    start_codex_chatgpt_login,
};
use cowork_providers::oauth::{OAuthMode, PkceOAuthConfig};
use serde_json::{Map, Value, json};
use tokio::io::AsyncReadExt;

use crate::observability::is_strict_loopback_url;
use crate::registry::ServerRuntimeState;

pub(crate) struct PendingCodexLogin {
    pub client: Arc<CodexAppServerClient>,
    pub login_id: String,
    pub auth_url: String,
    pub codex_home: PathBuf,
    pub notif_rx: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<CodexNotification>>,
}

fn validate_external_auth_url(raw: &str) -> Result<(), String> {
    let reject = || {
        "Refused to open an invalid authentication URL (must use https:// or loopback http:// without userinfo or control characters)."
            .to_owned()
    };
    if raw.is_empty()
        || raw != raw.trim()
        || raw.starts_with('-')
        || raw.chars().any(char::is_control)
    {
        return Err(reject());
    }
    let parsed = url::Url::parse(raw).map_err(|_| reject())?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(reject());
    }
    let allowed = match parsed.scheme() {
        "https" => parsed.has_host(),
        "http" => match parsed.host() {
            Some(url::Host::Ipv4(ip)) => ip == std::net::Ipv4Addr::LOCALHOST,
            Some(url::Host::Ipv6(ip)) => ip == std::net::Ipv6Addr::LOCALHOST,
            Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
            None => false,
        },
        _ => false,
    };
    if !allowed {
        return Err(reject());
    }
    Ok(())
}

const BROWSER_OPEN_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BROWSER_OPEN_STDERR_BYTES: usize = 16 * 1024;
const SAFE_BROWSER_OPENER_ENV_KEYS: &[&str] = &[
    "COWORK_TEST_AUTH_OPEN_LOG",
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "XDG_CURRENT_DESKTOP",
    "DBUS_SESSION_BUS_ADDRESS",
    "BROWSER",
    "XAUTHORITY",
    "SystemRoot",
    "WINDIR",
    "LOCALAPPDATA",
    "APPDATA",
    "USERPROFILE",
    "COMSPEC",
    "PATHEXT",
    "XPC_FLAGS",
    "XPC_SERVICE_NAME",
    "__CF_USER_TEXT_ENCODING",
];

fn is_safe_browser_opener_env_key(key: &str) -> bool {
    if cfg!(windows) {
        key.as_bytes()
            .get(..3)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"LC_"))
            || SAFE_BROWSER_OPENER_ENV_KEYS
                .iter()
                .any(|allowed| key.eq_ignore_ascii_case(allowed))
    } else {
        key.starts_with("LC_") || SAFE_BROWSER_OPENER_ENV_KEYS.contains(&key)
    }
}

fn build_provider_probe_http_client(base_url: Option<&str>) -> Option<reqwest::Client> {
    let is_loopback = base_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|raw| url::Url::parse(raw).ok())
        .is_some_and(|parsed| is_strict_loopback_url(&parsed));
    if is_loopback {
        // `cowork_providers::sse::build_loopback_http_client` is `pub(crate)`; build a `.no_proxy()`
        // client directly so loopback probes bypass `HTTP_PROXY`/`ALL_PROXY`.
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .ok()
    } else {
        cowork_providers::build_http_client().ok()
    }
}

async fn open_external_url_for_auth(
    url: &str,
    env: &HashMap<String, String>,
) -> Result<(), String> {
    open_external_url_for_auth_with_timeout(url, env, BROWSER_OPEN_TIMEOUT).await
}

async fn open_external_url_for_auth_with_timeout(
    url: &str,
    env: &HashMap<String, String>,
    timeout: Duration,
) -> Result<(), String> {
    validate_external_auth_url(url)?;

    if env
        .get("COWORK_DISABLE_BROWSER_OPEN")
        .map(|v| v.trim())
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return Ok(());
    }

    let mut cmd = if let Some(custom) = env
        .get("COWORK_BROWSER_OPENER_COMMAND")
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
    {
        let mut c = tokio::process::Command::new(custom);
        c.arg(url);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = tokio::process::Command::new("open");
        c.arg("--").arg(url);
        c
    } else if cfg!(target_os = "windows") {
        let mut c = tokio::process::Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler").arg(url);
        c
    } else {
        let mut c = tokio::process::Command::new("xdg-open");
        c.arg("--").arg(url);
        c
    };

    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .env_clear()
        .envs(
            env.iter()
                .filter(|(k, _)| is_safe_browser_opener_env_key(k)),
        )
        .kill_on_drop(true);

    let mut child = cmd.spawn().map_err(|e| {
        format!("Unable to open the Codex app-server ChatGPT login URL in a browser: {e}")
    })?;
    let stderr = child.stderr.take();
    let (status_res, stderr_bytes) = tokio::time::timeout(timeout, async move {
        let read_stderr = async move {
            let mut buf = Vec::new();
            if let Some(stderr) = stderr {
                let _ = stderr
                    .take(MAX_BROWSER_OPEN_STDERR_BYTES as u64)
                    .read_to_end(&mut buf)
                    .await;
            }
            buf
        };
        tokio::join!(child.wait(), read_stderr)
    })
    .await
    .map_err(|_| {
        "Unable to open the Codex app-server ChatGPT login URL in a browser: timed out.".to_owned()
    })?;
    let status = status_res.map_err(|e| {
        format!("Unable to open the Codex app-server ChatGPT login URL in a browser: {e}")
    })?;
    if !status.success() {
        let detail = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
        return Err(if detail.is_empty() {
            format!(
                "Unable to open the Codex app-server ChatGPT login URL in a browser (exit status {status})."
            )
        } else {
            format!("Unable to open the Codex app-server ChatGPT login URL in a browser: {detail}")
        });
    }
    Ok(())
}

fn is_valid_loopback_lmstudio_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    is_loopback_lmstudio_url(raw)
        && matches!(parsed.scheme(), "http" | "https")
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.fragment().is_none()
}

fn is_opencode_sibling_pair(target: ProviderName, source: ProviderName) -> bool {
    matches!(
        (target, source),
        (ProviderName::OpencodeGo, ProviderName::OpencodeZen)
            | (ProviderName::OpencodeZen, ProviderName::OpencodeGo)
    )
}

fn parse_provider_param(raw: &str) -> Result<ProviderName, JsonRpcLiteError> {
    ProviderName::parse(raw.trim()).ok_or_else(|| {
        JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("Invalid provider: {raw}"),
        )
    })
}

impl ServerRuntimeState {
    /// Project directories an installed client must not be taken from: the request's
    /// workspace and the one this server was started for.
    fn provider_workspace_roots(&self, cwd: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut roots = vec![cwd.to_path_buf()];
        if self.working_directory != cwd {
            roots.push(self.working_directory.clone());
        }
        roots
    }

    pub(crate) fn catalog_build_options(&self, cwd: &Path, refresh: bool) -> CatalogBuildOptions {
        let provider_options = self
            .load_workspace_config(cwd)
            .ok()
            .and_then(|cfg| cfg.provider_options);
        let mut base_url_overrides = HashMap::new();
        for &provider in &ProviderName::ALL {
            let env_key = cowork_providers::provider_base_url_env_key(provider);
            if let Some(po_url) = provider_options
                .as_ref()
                .and_then(|po| po.get(provider.as_str()))
                .and_then(Value::as_object)
                .and_then(|o| o.get("baseUrl").or_else(|| o.get("base_url")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                base_url_overrides.insert(provider, po_url.to_owned());
            } else if let Some(env_url) = self
                .env
                .get(&env_key)
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                base_url_overrides.insert(provider, env_url.to_owned());
            }
        }
        CatalogBuildOptions {
            built_in_dir: self.built_in_dir.clone(),
            homedir: self.homedir.clone(),
            env: self.env.clone(),
            provider_options,
            refresh,
            discovery_timeout_ms: None,
            base_url_overrides,
        }
    }

    pub async fn read_provider_catalog(&self, cwd: &Path, refresh: bool) -> Value {
        self.read_provider_catalog_for_provider(cwd, refresh, None)
            .await
    }

    pub async fn read_provider_catalog_for_provider(
        &self,
        cwd: &Path,
        refresh: bool,
        provider: Option<ProviderName>,
    ) -> Value {
        if refresh {
            self.invalidate_prompt_provider_catalog_cache();
        }
        let opts = self.catalog_build_options(cwd, refresh);
        let payload = cowork_providers::catalog::build_provider_catalog_for_workspaces_scoped(
            &opts,
            &self.provider_workspace_roots(cwd),
            provider,
        )
        .await;
        let mut defaults: Map<String, Value> = payload
            .default
            .into_iter()
            .map(|(k, v)| (k, Value::String(v)))
            .collect();

        // Keep workspace-configured model as default ONLY if it remains enabled in the catalog.
        if let Ok(cfg) = self.load_workspace_config(cwd)
            && let Some(entry) = payload.all.iter().find(|e| e.id == cfg.provider)
        {
            let model_enabled = entry
                .models
                .iter()
                .any(|m| m.id == cfg.model && m.enabled != Some(false));
            if model_enabled {
                defaults.insert(cfg.provider.as_str().to_owned(), Value::String(cfg.model));
            }
        }

        let session_id = self.get_or_create_workspace_state_id(cwd);
        json!({
            "type": "provider_catalog",
            "sessionId": session_id,
            "all": payload.all,
            "default": defaults,
            "connected": payload.connected,
        })
    }

    /// Reads the provider catalog from local caches, static fallbacks, custom models, and model
    /// preferences only (no HTTP requests or CLI subprocess spawns).
    pub async fn read_provider_catalog_snapshot_event(&self, cwd: &Path) -> Value {
        let opts = self.catalog_build_options(cwd, false);
        let snapshot = cowork_providers::read_provider_catalog_snapshot(&opts).await;
        let mut defaults: Map<String, Value> = snapshot
            .default
            .into_iter()
            .map(|(k, v)| (k, Value::String(v)))
            .collect();

        // Keep workspace-configured model as default ONLY if it remains enabled in the catalog.
        if let Ok(cfg) = self.load_workspace_config(cwd)
            && let Some(entry) = snapshot.all.iter().find(|e| e.id == cfg.provider)
        {
            let model_enabled = entry
                .models
                .iter()
                .any(|m| m.id == cfg.model && m.enabled != Some(false));
            if model_enabled {
                defaults.insert(cfg.provider.as_str().to_owned(), Value::String(cfg.model));
            }
        }

        let connected: Vec<String> = snapshot
            .configured
            .into_iter()
            .map(|p| p.as_str().to_owned())
            .collect();
        let session_id = self.get_or_create_workspace_state_id(cwd);
        json!({
            "type": "provider_catalog",
            "sessionId": session_id,
            "all": snapshot.all,
            "default": defaults,
            "connected": connected,
        })
    }

    pub(crate) fn configured_google_base_url(&self, cwd: Option<&Path>) -> Option<String> {
        let target_cwd = cwd.unwrap_or(&self.working_directory);
        let provider_options = self
            .load_workspace_config(target_cwd)
            .ok()
            .and_then(|cfg| cfg.provider_options)
            .unwrap_or_default();
        cowork_providers::provider_base_url_override(
            ProviderName::Google,
            &provider_options,
            &self.env,
            false,
        )
    }

    /// Spawns bounded background reasoning-effort probes for selected/enabled Gemini models that
    /// still rely on heuristic fallback levels (or all passed models when `force_refresh` is true).
    /// Broadcasts an updated `provider_catalog` control event if any cached entry changed.
    pub(crate) fn spawn_google_reasoning_probes(
        self: &Arc<Self>,
        cwd: &Path,
        model_ids: Vec<String>,
        force_refresh: bool,
    ) {
        let base_url = self.configured_google_base_url(Some(cwd));
        let base_url_key = cowork_providers::effective_google_base_url_key(base_url.as_deref());
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);

        let mut seen = HashSet::new();
        let mut to_probe: Vec<(String, String)> = Vec::new();
        for raw in model_ids {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            let norm = lower.strip_prefix("models/").unwrap_or(&lower).to_owned();
            if !norm.starts_with("gemini-") || !seen.insert(norm.clone()) {
                continue;
            }
            if !force_refresh {
                let api_hint = cowork_config::models::find_discovered_model_sync(
                    &paths,
                    ProviderName::Google,
                    &norm,
                )
                .and_then(|cached| {
                    cowork_providers::google_api_hint_from_runtime_options(
                        cached.runtime_options.as_ref(),
                    )
                });
                let resolved = cowork_providers::resolve_google_model_reasoning(
                    Some(&paths),
                    base_url.as_deref(),
                    &norm,
                    api_hint.as_ref(),
                );
                if !resolved.needs_probe() {
                    continue;
                }
            }
            let inflight_key = (base_url_key.clone(), norm.clone());
            if self
                .google_reasoning_probes_in_flight
                .write()
                .insert(inflight_key)
            {
                to_probe.push((norm, trimmed.to_owned()));
            }
        }

        if to_probe.is_empty() {
            return;
        }

        let runtime = Arc::clone(self);
        let cwd_buf = cwd.to_path_buf();
        let inflight_keys: Vec<(String, String)> = to_probe
            .iter()
            .map(|(norm, _)| (base_url_key.clone(), norm.clone()))
            .collect();

        tokio::spawn(async move {
            struct InFlightProbeGuard {
                runtime: Arc<ServerRuntimeState>,
                keys: Vec<(String, String)>,
            }
            impl Drop for InFlightProbeGuard {
                fn drop(&mut self) {
                    let mut inflight = self.runtime.google_reasoning_probes_in_flight.write();
                    for key in &self.keys {
                        inflight.remove(key);
                    }
                }
            }
            let _guard = InFlightProbeGuard {
                runtime: Arc::clone(&runtime),
                keys: inflight_keys,
            };

            let conn_store = read_connection_store(&paths).await.ok();
            let Some(api_key) = cowork_providers::resolve_provider_api_key(
                ProviderName::Google,
                conn_store.as_ref(),
                &runtime.env,
            ) else {
                return;
            };
            let Some(client) = build_provider_probe_http_client(base_url.as_deref()) else {
                return;
            };

            let semaphore = Arc::new(tokio::sync::Semaphore::new(3));
            let timeout = Duration::from_secs(5);
            let mut any_updated = false;
            let futs = to_probe.into_iter().map(|(_, model_id)| {
                let paths = paths.clone();
                let client = client.clone();
                let base_url = base_url.clone();
                let api_key = api_key.clone();
                let sem = Arc::clone(&semaphore);
                async move {
                    let Ok(_permit) = sem.acquire().await else {
                        return cowork_providers::GoogleReasoningProbeOutcome::Inconclusive;
                    };
                    cowork_providers::probe_google_model_reasoning_efforts(
                        &paths,
                        &client,
                        base_url.as_deref(),
                        &api_key,
                        &model_id,
                        timeout,
                        force_refresh,
                    )
                    .await
                }
            });
            for outcome in futures_util::future::join_all(futs).await {
                if outcome == cowork_providers::GoogleReasoningProbeOutcome::Updated {
                    any_updated = true;
                }
            }
            if any_updated {
                runtime.invalidate_prompt_provider_catalog_cache();
                let event = runtime.read_provider_catalog_snapshot_event(&cwd_buf).await;
                runtime.broadcast_control_event(&cwd_buf, &event);
            }
        });
    }

    pub async fn handle_provider_catalog_read(
        self: &Arc<Self>,
        params: &ProviderCatalogReadParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/catalog/read")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let refresh = params.refresh.unwrap_or(false);
        let target_provider = params
            .provider
            .as_deref()
            .map(parse_provider_param)
            .transpose()?;
        let event = self
            .read_provider_catalog_for_provider(&cwd, refresh, target_provider)
            .await;
        if target_provider.is_none_or(|p| p == ProviderName::Google)
            && let Some(google_models) = event
                .get("all")
                .and_then(Value::as_array)
                .and_then(|all| {
                    all.iter()
                        .find(|entry| entry.get("id").and_then(Value::as_str) == Some("google"))
                })
                .and_then(|entry| entry.get("models"))
                .and_then(Value::as_array)
        {
            let to_probe: Vec<String> = google_models
                .iter()
                .filter(|m| m.get("enabled").and_then(Value::as_bool) != Some(false))
                .filter(|m| {
                    let src = m
                        .pointer("/runtimeOptions/reasoningSource")
                        .and_then(Value::as_str);
                    if refresh {
                        matches!(src, Some("fallback" | "probe" | "probe-unavailable"))
                    } else {
                        src == Some("fallback")
                    }
                })
                .filter_map(|m| m.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
                .collect();
            self.spawn_google_reasoning_probes(&cwd, to_probe, refresh);
        }
        Ok(json!({ "event": event }))
    }

    pub fn handle_provider_auth_methods_read(
        &self,
        cwd_raw: Option<&str>,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(cwd_raw, "cowork/provider/authMethods/read")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let session_id = self.get_or_create_workspace_state_id(&cwd);
        let methods = cowork_providers::default_provider_auth_methods();
        Ok(json!({
            "event": {
                "type": "provider_auth_methods",
                "sessionId": session_id,
                "methods": methods,
            }
        }))
    }

    pub async fn handle_provider_status_refresh(
        &self,
        params: &ProviderStatusRefreshParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/status/refresh")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let opts = self.catalog_build_options(&cwd, false);
        let providers = cowork_providers::catalog::build_provider_statuses_for_workspaces(
            &opts,
            params.refresh_bedrock_discovery.unwrap_or(false),
            &self.provider_workspace_roots(&cwd),
        )
        .await;
        let session_id = self.get_or_create_workspace_state_id(&cwd);
        Ok(json!({
            "event": {
                "type": "provider_status",
                "sessionId": session_id,
                "providers": providers,
            }
        }))
    }

    pub async fn handle_provider_capabilities_check(
        &self,
        params: &ProviderCapabilitiesCheckParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let thread_snapshot = params
            .thread_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|tid| self.load_thread(tid))
            .map(|live_arc| {
                let live = live_arc.lock();
                (
                    PathBuf::from(&live.cwd),
                    live.provider,
                    live.model.clone(),
                    live.config_overrides.clone(),
                    live.provider_options_override(),
                )
            });

        let cwd = if params.cwd.as_deref().is_some_and(|c| !c.trim().is_empty())
            || thread_snapshot.is_none()
        {
            self.resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/capabilities/check")
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?
        } else if let Some((ref thread_cwd, ..)) = thread_snapshot {
            thread_cwd.clone()
        } else {
            self.resolve_workspace_path(None, "cowork/provider/capabilities/check")
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?
        };

        let mut workspace_cfg = self.load_workspace_config(&cwd).ok();
        if let (Some(cfg), Some((_, _, _, overrides, _))) =
            (workspace_cfg.as_mut(), thread_snapshot.as_ref())
        {
            crate::jsonrpc_turn::apply_session_config_overrides(cfg, overrides);
        }

        let mut merged_provider_opts = workspace_cfg
            .as_ref()
            .and_then(|cfg| cfg.provider_options.clone())
            .unwrap_or_default();
        if let Some((_, _, _, _, Some(ref session_po))) = thread_snapshot {
            crate::registry::overlay_session_provider_options(
                &mut merged_provider_opts,
                session_po.clone(),
            );
        }

        let provider = if let Some(raw) = params
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parse_provider_param(raw)?
        } else if let Some((_, thr_provider, ..)) = thread_snapshot {
            thr_provider
        } else if let Some(ref cfg) = workspace_cfg {
            cfg.provider
        } else {
            ProviderName::Openai
        };

        let model_id = if let Some(raw) = params
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            raw.to_owned()
        } else if let Some((_, _, ref thr_model, ..)) = thread_snapshot {
            thr_model.clone()
        } else if let Some(ref cfg) = workspace_cfg {
            cfg.model.clone()
        } else {
            "gpt-5.4".to_owned()
        };

        let strategy = if let Some(raw) = params
            .strategy
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            ToolCallingStrategy::parse(raw).ok_or_else(|| {
                JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!("Invalid toolCalling strategy: {raw}"),
                )
            })?
        } else {
            workspace_cfg
                .as_ref()
                .map_or(ToolCallingStrategy::Auto, |c| c.tool_calling.strategy)
        };

        let configured_base_url = match provider {
            ProviderName::Lmstudio => Some(
                resolve_lmstudio_options(&self.env, Some(&merged_provider_opts), None)
                    .inference_base_url,
            ),
            _ => cowork_providers::provider_base_url_override(
                provider,
                &merged_provider_opts,
                &self.env,
                false,
            ),
        };
        let requested_base_url = params
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let client_overrode_base_url = match (&requested_base_url, &configured_base_url) {
            (Some(req), Some(cfg_url)) => {
                req.trim_end_matches('/') != cfg_url.trim_end_matches('/')
            }
            (Some(_), None) => true,
            (None, _) => false,
        };
        let effective_base_url = requested_base_url.or(configured_base_url);

        // SECURITY BOUNDARY: never send saved cloud API keys to an unconfigured client-chosen
        // `baseUrl` supplied on `cowork/provider/capabilities/check`.
        let api_key = if client_overrode_base_url {
            None
        } else {
            let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
            let conn_store = read_connection_store(&paths).await.ok();
            cowork_providers::resolve_provider_api_key(provider, conn_store.as_ref(), &self.env)
        };

        let refresh = params.refresh.unwrap_or(false);
        let probed = cowork_providers::check_endpoint_capabilities(
            provider,
            effective_base_url.as_deref(),
            &model_id,
            api_key.as_deref(),
            None,
            refresh,
        )
        .await;
        let capabilities = probed.apply_strategy(provider, strategy);

        let mut response = json!({
            "provider": provider.as_str(),
            "model": model_id,
            "strategy": strategy.as_str(),
            "capabilities": capabilities,
        });
        if provider == ProviderName::Google {
            let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
            let api_hint =
                cowork_config::models::find_discovered_model_sync(&paths, provider, &model_id)
                    .and_then(|cached| {
                        cowork_providers::google_api_hint_from_runtime_options(
                            cached.runtime_options.as_ref(),
                        )
                    });
            let mut resolved = cowork_providers::resolve_google_model_reasoning(
                Some(&paths),
                effective_base_url.as_deref(),
                &model_id,
                api_hint.as_ref(),
            );
            if let Some(ref key) = api_key
                && (refresh || resolved.needs_probe())
                && let Some(client) =
                    build_provider_probe_http_client(effective_base_url.as_deref())
            {
                let outcome = cowork_providers::probe_google_model_reasoning_efforts(
                    &paths,
                    &client,
                    effective_base_url.as_deref(),
                    key,
                    &model_id,
                    Duration::from_secs(5),
                    refresh,
                )
                .await;
                if outcome == cowork_providers::GoogleReasoningProbeOutcome::Updated {
                    self.invalidate_prompt_provider_catalog_cache();
                }
                resolved = cowork_providers::resolve_google_model_reasoning(
                    Some(&paths),
                    effective_base_url.as_deref(),
                    &model_id,
                    api_hint.as_ref(),
                );
            }
            if let Some(obj) = response.as_object_mut() {
                obj.insert(
                    "reasoning".to_owned(),
                    serde_json::to_value(&resolved.reasoning).unwrap_or(Value::Null),
                );
                obj.insert(
                    "reasoningSource".to_owned(),
                    Value::String(resolved.source.as_str().to_owned()),
                );
            }
        }

        Ok(response)
    }

    async fn resolve_codex_status(
        &self,
        root_dir: &Path,
        cwd: &Path,
    ) -> Result<CodexInstallStatus, JsonRpcLiteError> {
        let root = root_dir.to_path_buf();
        let env = self.env.clone();
        let roots = self.provider_workspace_roots(cwd);
        tokio::task::spawn_blocking(move || resolve_codex_app_server_status(&root, &env, &roots))
            .await
            .map_err(|e| {
                JsonRpcLiteError::new(
                    error_codes::INTERNAL_ERROR,
                    format!("runtime status probe failed: {e}"),
                )
            })
    }

    async fn refresh_or_reject_codex_update(
        &self,
        cwd: &Path,
    ) -> Result<CodexInstallStatus, JsonRpcLiteError> {
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        let codex_home = resolve_codex_home(&paths.root_dir);
        self.codex_pool.close_for_home(&codex_home).await;
        clear_codex_version_cache();
        let status = self.resolve_codex_status(&paths.root_dir, cwd).await?;
        if codex_app_server_override_configured(&self.env) {
            return Ok(status);
        }
        let detail = if status.available {
            format!(
                "{} Cowork uses the system Codex CLI and does not download or update a managed Codex app-server; update Codex CLI directly using your installer or package manager.",
                status.message
            )
        } else {
            format!(
                "Cowork uses the system Codex CLI and does not download a managed Codex app-server. {}",
                status.message
            )
        };
        Err(JsonRpcLiteError::new(error_codes::INVALID_REQUEST, detail))
    }

    pub async fn handle_codex_app_server_status(
        &self,
        params: &ProviderCodexAppServerStatusParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(
                params.cwd.as_deref(),
                "cowork/provider/codexAppServer/status",
            )
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        if params.check_latest == Some(true) {
            clear_codex_version_cache();
        }
        let status = self.resolve_codex_status(&paths.root_dir, &cwd).await?;
        Ok(json!({ "status": status }))
    }

    pub async fn handle_codex_app_server_update(
        &self,
        params: &ProviderCodexAppServerUpdateParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(
                params.cwd.as_deref(),
                "cowork/provider/codexAppServer/update",
            )
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let status = self.refresh_or_reject_codex_update(&cwd).await?;
        Ok(json!({ "status": status }))
    }

    pub async fn handle_provider_runtime_status(
        &self,
        params: &ProviderRuntimeStatusParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/runtime/status")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let provider = parse_provider_param(&params.provider)?;
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        if provider == ProviderName::AntigravityAcp
            && params.check_latest == Some(true)
            && !antigravity_acp_override_configured(&self.env)
        {
            let opts = AntigravityAcpInstallOptions::from_env(&self.env);
            if let Err(err) = resolve_antigravity_acp_release(&paths.root_dir, &opts).await {
                tracing::warn!("[antigravity-acp] runtime status refresh failed: {err}");
            }
        }
        let status = match provider {
            ProviderName::CodexCli => {
                if params.check_latest == Some(true) {
                    clear_codex_version_cache();
                }
                let st = self.resolve_codex_status(&paths.root_dir, &cwd).await?;
                serde_json::to_value(st).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?
            }
            ProviderName::ClaudeSdk => {
                serde_json::to_value(resolve_claude_sdk_status(&paths.root_dir, &self.env))
                    .map_err(|e| {
                        JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                    })?
            }
            ProviderName::AntigravityAcp => {
                // Resolution can run a blocking system `agy --version` probe.
                let root = paths.root_dir.clone();
                let env = self.env.clone();
                let roots = self.provider_workspace_roots(&cwd);
                let status = tokio::task::spawn_blocking(move || {
                    resolve_antigravity_acp_status(&root, &env, &roots)
                })
                .await
                .map_err(|e| {
                    JsonRpcLiteError::new(
                        error_codes::INTERNAL_ERROR,
                        format!("runtime status probe failed: {e}"),
                    )
                })?;
                serde_json::to_value(status).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?
            }
            other => {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!(
                        "Provider '{}' does not use a Cowork-managed downloadable runtime.",
                        other.as_str()
                    ),
                ));
            }
        };
        Ok(json!({
            "provider": provider.as_str(),
            "status": status,
        }))
    }

    pub async fn handle_provider_runtime_update(
        &self,
        params: &ProviderRuntimeUpdateParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/runtime/update")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let provider = parse_provider_param(&params.provider)?;
        let force = params.force.unwrap_or(false);
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        let status = match provider {
            ProviderName::CodexCli => {
                let st = self.refresh_or_reject_codex_update(&cwd).await?;
                serde_json::to_value(st).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?
            }
            ProviderName::ClaudeSdk => {
                let st = if claude_sdk_override_configured(&self.env) {
                    resolve_claude_sdk_status(&paths.root_dir, &self.env)
                } else {
                    update_managed_claude_sdk(
                        &paths.root_dir,
                        force,
                        &ClaudeSdkInstallOptions::from_env(&self.env),
                    )
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, m))?
                };
                serde_json::to_value(st).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?
            }
            ProviderName::AntigravityAcp => {
                let st = if antigravity_acp_override_configured(&self.env) {
                    let root = paths.root_dir.clone();
                    let env = self.env.clone();
                    let roots = self.provider_workspace_roots(&cwd);
                    tokio::task::spawn_blocking(move || {
                        resolve_antigravity_acp_status(&root, &env, &roots)
                    })
                    .await
                    .map_err(|e| {
                        JsonRpcLiteError::new(
                            error_codes::INTERNAL_ERROR,
                            format!("runtime status probe failed: {e}"),
                        )
                    })?
                } else {
                    let updated = update_managed_antigravity_acp(
                        &paths.root_dir,
                        &self.env,
                        force,
                        &AntigravityAcpInstallOptions::from_env(&self.env),
                    )
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, m))?;
                    let _ = clear_model_discovery_cache(&paths, provider);
                    self.invalidate_prompt_provider_catalog_cache();
                    updated
                };
                serde_json::to_value(st).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?
            }
            other => {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!(
                        "Provider '{}' does not use a Cowork-managed downloadable runtime.",
                        other.as_str()
                    ),
                ));
            }
        };
        Ok(json!({
            "provider": provider.as_str(),
            "status": status,
        }))
    }

    pub async fn handle_lmstudio_local_status(
        &self,
        params: &ProviderLmStudioLocalStatusParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(
                params.cwd.as_deref(),
                "cowork/provider/lmstudio/local/status",
            )
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let opts = self.catalog_build_options(&cwd, false);
        let configured_lms =
            resolve_lmstudio_options(&self.env, opts.provider_options.as_ref(), None);
        let requested_base_url = params
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(raw_url) = requested_base_url
            && !is_valid_loopback_lmstudio_url(raw_url)
        {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "Only http/https loopback LM Studio URLs without credentials or fragments may be queried",
            ));
        }
        let client_overrode_base_url = requested_base_url.is_some_and(|raw| {
            cowork_config::normalize_lmstudio_base_url(Some(raw)) != configured_lms.base_url
        });
        // SECURITY BOUNDARY: never send saved LM Studio credentials to an unconfigured
        // client-chosen `baseUrl`.
        let saved_key = if client_overrode_base_url {
            None
        } else {
            let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
            read_connection_store(&paths)
                .await
                .ok()
                .and_then(|store| store.provider_api_key(ProviderName::Lmstudio))
        };
        let svc = LmStudioLocalService::new();
        let status = svc
            .get_status_with_key(
                &self.homedir,
                &self.env,
                opts.provider_options.as_ref(),
                requested_base_url,
                saved_key.as_deref(),
            )
            .await;
        Ok(json!({ "status": status }))
    }

    pub async fn handle_lmstudio_local_start(
        &self,
        params: &ProviderLmStudioLocalStartParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(
                params.cwd.as_deref(),
                "cowork/provider/lmstudio/local/start",
            )
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        if let Some(timeout_ms) = params.timeout_ms
            && (timeout_ms == 0 || timeout_ms > 60_000)
        {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "timeoutMs must be between 1 and 60000",
            ));
        }

        let opts = self.catalog_build_options(&cwd, false);
        let configured_lms =
            resolve_lmstudio_options(&self.env, opts.provider_options.as_ref(), None);
        let requested_base_url = params
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let target_base_url = requested_base_url.unwrap_or(&configured_lms.base_url);

        if !is_valid_loopback_lmstudio_url(target_base_url) {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "Only http/https loopback LM Studio URLs without credentials or fragments may be auto-started",
            ));
        }

        let client_overrode_base_url = requested_base_url.is_some_and(|raw| {
            cowork_config::normalize_lmstudio_base_url(Some(raw)) != configured_lms.base_url
        });
        // SECURITY BOUNDARY: never send saved LM Studio credentials to an unconfigured
        // client-chosen `baseUrl`.
        let saved_key = if client_overrode_base_url {
            None
        } else {
            let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
            read_connection_store(&paths)
                .await
                .ok()
                .and_then(|store| store.provider_api_key(ProviderName::Lmstudio))
        };

        let svc = LmStudioLocalService::new();
        let status = svc
            .start_local_with_key(
                &self.homedir,
                &self.env,
                opts.provider_options.as_ref(),
                Some(target_base_url),
                params.timeout_ms,
                saved_key.as_deref(),
            )
            .await
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
        Ok(json!({ "status": status }))
    }

    fn resolve_oauth_config_from_env(&self, provider: ProviderName) -> Option<PkceOAuthConfig> {
        let p_upper = provider.as_str().to_ascii_uppercase().replace('-', "_");
        let auth_url = self
            .env
            .get(&format!("COWORK_OAUTH_{p_upper}_AUTHORIZE_URL"))
            .or_else(|| self.env.get("COWORK_OAUTH_AUTHORIZE_URL"))?
            .trim()
            .to_owned();
        let token_url = self
            .env
            .get(&format!("COWORK_OAUTH_{p_upper}_TOKEN_URL"))
            .or_else(|| self.env.get("COWORK_OAUTH_TOKEN_URL"))?
            .trim()
            .to_owned();
        if auth_url.is_empty() || token_url.is_empty() {
            return None;
        }
        let client_id = self
            .env
            .get(&format!("COWORK_OAUTH_{p_upper}_CLIENT_ID"))
            .or_else(|| self.env.get("COWORK_OAUTH_CLIENT_ID"))
            .cloned()
            .unwrap_or_else(|| "cowork-desktop".to_owned());
        let redirect_host = self
            .env
            .get("COWORK_OAUTH_REDIRECT_HOST")
            .cloned()
            .unwrap_or_else(|| "localhost".to_owned());

        Some(PkceOAuthConfig {
            client_id,
            authorize_url: auth_url,
            token_url,
            scopes: vec![
                "openid".to_owned(),
                "profile".to_owned(),
                "offline_access".to_owned(),
            ],
            advertised_redirect_host: redirect_host,
            callback_path: "/oauth/callback".to_owned(),
            mode: OAuthMode::Auto,
            resource: None,
        })
    }

    pub async fn handle_provider_auth_authorize(
        &self,
        params: &ProviderAuthAuthorizeParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/auth/authorize")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let provider = parse_provider_param(&params.provider)?;
        let method_id = params.method_id.trim();
        if method_id.is_empty() {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "methodId must not be empty",
            ));
        }

        let Some(method_spec) = cowork_providers::resolve_provider_auth_method(provider, method_id)
        else {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_REQUEST,
                format!(
                    "Unsupported auth method \"{method_id}\" for {}.",
                    provider.as_str()
                ),
            ));
        };
        if method_spec.method_type != "oauth" {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_REQUEST,
                format!(
                    "Auth method \"{method_id}\" for {} does not use OAuth.",
                    provider.as_str()
                ),
            ));
        }

        let session_id = self.get_or_create_workspace_state_id(&cwd);

        if let Some(oauth_cfg) = self.resolve_oauth_config_from_env(provider) {
            let ch = self
                .oauth_manager
                .start_challenge(oauth_cfg)
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, e.message))?;
            // A new authorize supersedes the previous one: drop it so its listeners close.
            let previous = self
                .oauth_challenges_by_provider
                .write()
                .insert((provider, method_id.to_owned()), ch.challenge_id.clone());
            if let Some(previous) = previous {
                self.oauth_manager.cancel_challenge(&previous);
            }
            return Ok(json!({
                "event": {
                    "type": "provider_auth_challenge",
                    "sessionId": session_id,
                    "provider": provider.as_str(),
                    "methodId": method_id,
                    "challenge": {
                        "method": "auto",
                        "url": ch.authorize_url,
                        "instructions": "Complete sign-in in your browser."
                    }
                }
            }));
        }

        if provider == ProviderName::CodexCli && method_id == "oauth_cli" {
            let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
            let codex_home = resolve_codex_home(&paths.root_dir);
            let client = self
                .codex_pool
                .get_or_spawn(&cwd, &paths.root_dir, &self.env)
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, e.message))?;

            // Subscribe BEFORE issuing `account/login/start` so rapid `account/login/completed` notifications cannot race.
            let notif_rx = client.subscribe_notifications();
            let started = start_codex_chatgpt_login(&client)
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, e.message))?;
            let login_challenge = parse_codex_chatgpt_login_challenge(&started)
                .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, e.message))?;
            let auth_url = login_challenge.auth_url.clone();

            let previous = self.pending_codex_logins.write().insert(
                (provider, method_id.to_owned()),
                PendingCodexLogin {
                    client,
                    login_id: login_challenge.login_id,
                    auth_url: auth_url.clone(),
                    codex_home,
                    notif_rx: tokio::sync::Mutex::new(notif_rx),
                },
            );
            drop(previous);

            return Ok(json!({
                "event": {
                    "type": "provider_auth_challenge",
                    "sessionId": session_id,
                    "provider": "codex-cli",
                    "methodId": "oauth_cli",
                    "challenge": {
                        "method": "auto",
                        "url": auth_url,
                        "instructions": "Continue to browser-based ChatGPT sign-in. Codex app-server owns the official login and local credential storage."
                    }
                }
            }));
        }

        Err(JsonRpcLiteError::new(
            error_codes::INVALID_REQUEST,
            format!("OAuth is not configured for {}.", provider.as_str()),
        ))
    }

    pub async fn handle_provider_auth_callback(
        &self,
        params: &ProviderAuthCallbackParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/auth/callback")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let provider = parse_provider_param(&params.provider)?;
        let method_id = params.method_id.trim();
        if method_id.is_empty() {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "methodId must not be empty",
            ));
        }

        let Some(method_spec) = cowork_providers::resolve_provider_auth_method(provider, method_id)
        else {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_REQUEST,
                format!(
                    "Unsupported auth method \"{method_id}\" for {}.",
                    provider.as_str()
                ),
            ));
        };

        let session_id = self.get_or_create_workspace_state_id(&cwd);

        if method_spec.oauth_mode.as_deref() == Some("auto")
            && params.code.as_deref().is_some_and(|c| !c.trim().is_empty())
        {
            return Ok(json!({
                "event": {
                    "type": "provider_auth_result",
                    "sessionId": session_id,
                    "provider": provider.as_str(),
                    "methodId": method_id,
                    "ok": false,
                    "message": format!("Method \"{method_id}\" manages OAuth in-app and does not accept a pasted authorization code."),
                }
            }));
        }

        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        let challenge_id = self
            .oauth_challenges_by_provider
            .write()
            .remove(&(provider, method_id.to_owned()));
        if let Some(challenge_id) = challenge_id {
            let creds_file = paths
                .auth_dir
                .join(format!("oauth-{}.json", provider.as_str()));
            match self
                .oauth_manager
                .complete_challenge(&challenge_id, params.code.as_deref(), Some(&creds_file))
                .await
            {
                Ok(creds) => {
                    let now =
                        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                    save_provider_connection(
                        &paths,
                        StoredConnection {
                            service: provider,
                            mode: ConnectionMode::Oauth,
                            method_id: Some(method_id.to_owned()),
                            api_key: Some(creds.access_token),
                            values: None,
                            updated_at: now,
                        },
                    )
                    .await
                    .map_err(|e| {
                        JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                    })?;
                    self.invalidate_prompt_provider_catalog_cache();
                    return Ok(json!({
                        "event": {
                            "type": "provider_auth_result",
                            "sessionId": session_id,
                            "provider": provider.as_str(),
                            "methodId": method_id,
                            "ok": true,
                            "mode": "oauth",
                            "message": "OAuth connected.",
                        }
                    }));
                }
                Err(err) => {
                    return Ok(json!({
                        "event": {
                            "type": "provider_auth_result",
                            "sessionId": session_id,
                            "provider": provider.as_str(),
                            "methodId": method_id,
                            "ok": false,
                            "message": err.message,
                        }
                    }));
                }
            }
        }

        let pending = self
            .pending_codex_logins
            .write()
            .remove(&(provider, method_id.to_owned()));
        if let Some(pending) = pending {
            let mut rx = pending.notif_rx.lock().await;
            let auth_url = pending.auth_url.clone();
            let env_snapshot = self.env.clone();
            let completion_fut = await_codex_chatgpt_login_completion(
                &pending.client,
                &pending.codex_home,
                &pending.login_id,
                &mut rx,
                Duration::from_secs(300),
            );
            tokio::pin!(completion_fut);

            let outcome = {
                let open_fut = open_external_url_for_auth(&auth_url, &env_snapshot);
                tokio::pin!(open_fut);
                tokio::select! {
                    login_res = &mut completion_fut => {
                        login_res.map_err(|e| e.message)
                    }
                    open_res = &mut open_fut => {
                        match open_res {
                            Ok(()) => completion_fut.await.map_err(|e| e.message),
                            Err(open_err) => Err(open_err),
                        }
                    }
                }
            };

            match outcome {
                Ok(acct) => {
                    self.codex_pool.close_for_home(&pending.codex_home).await;
                    let message = match acct.email.as_deref() {
                        Some(email) => {
                            format!("Codex app-server ChatGPT sign-in completed for {email}.")
                        }
                        None => "Codex app-server ChatGPT sign-in completed.".to_owned(),
                    };
                    return Ok(json!({
                        "event": {
                            "type": "provider_auth_result",
                            "sessionId": session_id,
                            "provider": provider.as_str(),
                            "methodId": method_id,
                            "ok": true,
                            "mode": "oauth",
                            "message": message,
                        }
                    }));
                }
                Err(err_message) => {
                    return Ok(json!({
                        "event": {
                            "type": "provider_auth_result",
                            "sessionId": session_id,
                            "provider": provider.as_str(),
                            "methodId": method_id,
                            "ok": false,
                            "message": err_message,
                        }
                    }));
                }
            }
        }

        Ok(json!({
            "event": {
                "type": "provider_auth_result",
                "sessionId": session_id,
                "provider": provider.as_str(),
                "methodId": method_id,
                "ok": false,
                "message": "No active OAuth challenge found. Call cowork/provider/auth/authorize first.",
            }
        }))
    }

    pub async fn handle_provider_auth_logout(
        &self,
        params: &ProviderAuthLogoutParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/auth/logout")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let provider = parse_provider_param(&params.provider)?;
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        if paths.connections_file.is_file() {
            remove_provider_connection(&paths, provider)
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?;
        }
        self.purge_disconnected_provider_state(provider, &paths, &cwd)
            .await;

        if provider == ProviderName::CodexCli {
            let removed_logins: Vec<_> = {
                let mut logins = self.pending_codex_logins.write();
                let keys: Vec<_> = logins
                    .keys()
                    .filter(|(p, _)| *p == provider)
                    .cloned()
                    .collect();
                keys.into_iter().filter_map(|k| logins.remove(&k)).collect()
            };
            drop(removed_logins);
            let codex_home = resolve_codex_home(&paths.root_dir);
            let active_client = match self.codex_pool.first_active_for_home(&codex_home).await {
                Some(client) => Some(client),
                None if codex_home.join("auth.json").is_file() => self
                    .codex_pool
                    .get_or_spawn(&cwd, &paths.root_dir, &self.env)
                    .await
                    .ok(),
                None => None,
            };
            let _ = logout_codex_account(&codex_home, active_client.as_deref()).await;
            self.codex_pool.close_for_home(&codex_home).await;
        }

        let session_id = self.get_or_create_workspace_state_id(&cwd);
        self.invalidate_prompt_provider_catalog_cache();
        Ok(json!({
            "event": {
                "type": "provider_auth_result",
                "sessionId": session_id,
                "provider": provider.as_str(),
                "methodId": "logout",
                "ok": true,
                "message": format!("Disconnected {}.", cowork_providers::provider_display_label(provider)),
            }
        }))
    }

    /// Drops every provider-scoped trace of a just-disconnected provider so nothing keeps
    /// selecting its models: saved model preferences, custom model ids, cached discovery results,
    /// OAuth credentials and pending challenges, and `provider`/`model`/`provider:model` refs in
    /// the user and workspace config tiers. Best effort: a store that cannot be rewritten is
    /// logged and left alone rather than failing the disconnect the user asked for.
    async fn purge_disconnected_provider_state(
        &self,
        provider: ProviderName,
        paths: &AiCoworkerPaths,
        cwd: &std::path::Path,
    ) {
        let provider_id = provider.as_str();

        if provider.supports_model_preferences()
            && let Err(err) = reset_model_preferences(paths, provider).await
        {
            tracing::warn!(
                provider = provider_id,
                error = %err,
                "failed to clear model preferences for disconnected provider"
            );
        }

        if provider.supports_custom_model_ids()
            && let Err(err) = remove_provider_custom_models(paths, provider).await
        {
            tracing::warn!(
                provider = provider_id,
                error = %err,
                "failed to clear custom models for disconnected provider"
            );
        }

        if let Err(err) = clear_model_discovery_cache(paths, provider) {
            tracing::warn!(
                provider = provider_id,
                error = %err,
                "failed to clear discovery cache for disconnected provider"
            );
        }

        // OAuth tokens live in their own file beside connections.json; leaving one behind would
        // keep the provider refreshable after the user disconnected it.
        let oauth_file = paths.auth_dir.join(format!("oauth-{provider_id}.json"));
        if oauth_file.exists() {
            let _ = std::fs::remove_file(&oauth_file);
        }
        let stale_challenges: Vec<String> = {
            let mut challenges = self.oauth_challenges_by_provider.write();
            let keys: Vec<_> = challenges
                .keys()
                .filter(|(p, _)| *p == provider)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| challenges.remove(&k))
                .collect()
        };
        for challenge_id in stale_challenges {
            self.oauth_manager.cancel_challenge(&challenge_id);
        }

        let lock_root = Some(file_lock_root_for_cowork_home(&paths.root_dir));
        if let Err(err) =
            purge_provider_config_refs(&paths.config_dir, provider, lock_root.clone(), true).await
        {
            tracing::warn!(
                provider = provider_id,
                error = %err,
                "failed to purge disconnected provider from the user config tier"
            );
        }

        for workspace in self.known_workspace_dirs(cwd) {
            let project_cowork_dir = workspace.join(".cowork");
            if !project_cowork_dir.join("config.json").is_file()
                || !workspace_config_path_is_confined(&project_cowork_dir, Some(&paths.root_dir))
            {
                continue;
            }
            if let Err(err) =
                purge_provider_config_refs(&project_cowork_dir, provider, lock_root.clone(), false)
                    .await
            {
                tracing::warn!(
                    provider = provider_id,
                    workspace = %workspace.display(),
                    error = %err,
                    "failed to purge disconnected provider from a workspace config"
                );
            }
        }
    }

    /// Every workspace directory this server may hold config for: the request's workspace, the
    /// server's own, each live session's, and each directory that has a persisted thread.
    fn known_workspace_dirs(&self, cwd: &std::path::Path) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = vec![cwd.to_path_buf(), self.working_directory.clone()];
        let live_sessions: Vec<_> = self.sessions.read().values().cloned().collect();
        for live in live_sessions {
            dirs.push(PathBuf::from(live.lock().cwd.as_str()));
        }
        if let Ok(persisted) = self.session_db.list_workspace_directories() {
            dirs.extend(persisted.into_iter().map(PathBuf::from));
        }
        let mut seen = HashSet::new();
        dirs.retain(|dir| !dir.as_os_str().is_empty() && seen.insert(dir.clone()));
        dirs
    }

    pub async fn handle_provider_auth_set_api_key(
        &self,
        params: &ProviderAuthSetApiKeyParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/auth/setApiKey")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let provider = parse_provider_param(&params.provider)?;
        if params.api_key.is_empty() {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "apiKey must have length >= 1",
            ));
        }

        let method_id = params.method_id.trim();
        if method_id.is_empty() {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "methodId must not be empty",
            ));
        }

        let session_id = self.get_or_create_workspace_state_id(&cwd);
        let trimmed_key = params.api_key.trim();
        if trimmed_key.is_empty() {
            return Ok(json!({
                "event": {
                    "type": "provider_auth_result",
                    "sessionId": session_id,
                    "provider": provider.as_str(),
                    "methodId": method_id,
                    "ok": false,
                    "message": "API key is required.",
                }
            }));
        }

        let Some(method_spec) = cowork_providers::resolve_provider_auth_method(provider, method_id)
        else {
            return Ok(json!({
                "event": {
                    "type": "provider_auth_result",
                    "sessionId": session_id,
                    "provider": provider.as_str(),
                    "methodId": method_id,
                    "ok": false,
                    "message": format!("Unsupported auth method \"{method_id}\"."),
                }
            }));
        };

        if method_spec.method_type != "api"
            || method_spec.fields.as_deref().is_some_and(|f| !f.is_empty())
        {
            return Ok(json!({
                "event": {
                    "type": "provider_auth_result",
                    "sessionId": session_id,
                    "provider": provider.as_str(),
                    "methodId": method_id,
                    "ok": false,
                    "message": format!("Method \"{method_id}\" requires structured credentials via setConfig."),
                }
            }));
        }

        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);

        if provider == ProviderName::Google
            && matches!(
                method_id,
                "exa_api_key" | "parallel_api_key" | "perplexity_api_key"
            )
        {
            let lock_root = file_lock_root_for_cowork_home(&paths.root_dir);
            let paths_clone = paths.clone();
            let method_owned = method_id.to_owned();
            let key_owned = trimmed_key.to_owned();
            with_file_lock(
                &paths.connections_file,
                || async move {
                    // Never rewrite (and so wipe) a store we could not read.
                    let mut store = read_connection_store_for_update_sync(&paths_clone)?;
                    let mut tool_keys = store.tool_api_keys.unwrap_or_default();
                    match method_owned.as_str() {
                        "exa_api_key" => tool_keys.exa = Some(key_owned.clone()),
                        "parallel_api_key" => tool_keys.parallel = Some(key_owned.clone()),
                        "perplexity_api_key" => tool_keys.perplexity = Some(key_owned.clone()),
                        _ => {}
                    }
                    store.tool_api_keys = Some(tool_keys);
                    store.updated_at =
                        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                    write_connection_store(&paths_clone, &store).await?;
                    Ok::<(), cowork_config::ConfigError>(())
                },
                FileLockOptions {
                    lock_root: Some(lock_root),
                    ..Default::default()
                },
            )
            .await
            .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?;

            let msg = match method_id {
                "exa_api_key" => "Exa API key saved for web search.",
                "parallel_api_key" => "Parallel API key saved for web search.",
                _ => "Perplexity API key saved for web and image search.",
            };
            return Ok(json!({
                "event": {
                    "type": "provider_auth_result",
                    "sessionId": session_id,
                    "provider": provider.as_str(),
                    "methodId": method_id,
                    "ok": true,
                    "mode": "api_key",
                    "message": msg,
                }
            }));
        }

        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        save_provider_connection(
            &paths,
            StoredConnection {
                service: provider,
                mode: ConnectionMode::ApiKey,
                method_id: Some(method_id.to_owned()),
                api_key: Some(trimmed_key.to_owned()),
                values: None,
                updated_at: now,
            },
        )
        .await
        .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?;
        if provider == ProviderName::AntigravityAcp {
            let _ = clear_model_discovery_cache(&paths, provider);
        }
        self.invalidate_prompt_provider_catalog_cache();

        let snapshot_event = self.read_provider_catalog_snapshot_event(&cwd).await;
        self.broadcast_control_event(&cwd, &snapshot_event);

        Ok(json!({
            "event": {
                "type": "provider_auth_result",
                "sessionId": session_id,
                "provider": provider.as_str(),
                "methodId": method_id,
                "ok": true,
                "mode": "api_key",
                "message": "Provider key saved.",
            }
        }))
    }

    pub async fn handle_provider_auth_set_config(
        &self,
        params: &ProviderAuthSetConfigParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/auth/setConfig")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let provider = parse_provider_param(&params.provider)?;
        let method_id = params.method_id.trim();
        if method_id.is_empty() {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "methodId must not be empty",
            ));
        }

        let session_id = self.get_or_create_workspace_state_id(&cwd);
        let Some(method_spec) = cowork_providers::resolve_provider_auth_method(provider, method_id)
        else {
            return Ok(json!({
                "event": {
                    "type": "provider_auth_result",
                    "sessionId": session_id,
                    "provider": provider.as_str(),
                    "methodId": method_id,
                    "ok": false,
                    "message": format!("Unsupported auth method \"{method_id}\"."),
                }
            }));
        };

        // TS `setProviderConfig` parity: only structured `api` credential methods may be saved
        // here. These checks run before any write so an OAuth method, or a plain API-key method
        // (no structured fields), can never overwrite a working connection with an empty
        // `credentials` entry.
        let rejection = if method_spec.method_type != "api" {
            Some(format!(
                "Method \"{method_id}\" is not a credential method."
            ))
        } else if method_spec.fields.as_deref().is_none_or(<[_]>::is_empty) {
            Some(format!(
                "Method \"{method_id}\" does not define structured fields."
            ))
        } else {
            None
        };
        if let Some(message) = rejection {
            return Ok(json!({
                "event": {
                    "type": "provider_auth_result",
                    "sessionId": session_id,
                    "provider": provider.as_str(),
                    "methodId": method_id,
                    "ok": false,
                    "message": message,
                }
            }));
        }

        let validated = match cowork_providers::validate_structured_provider_config(
            provider,
            &method_spec,
            &params.values,
        ) {
            Ok(v) => v,
            Err(message) => {
                return Ok(json!({
                    "event": {
                        "type": "provider_auth_result",
                        "sessionId": session_id,
                        "provider": provider.as_str(),
                        "methodId": method_id,
                        "ok": false,
                        "message": message,
                    }
                }));
            }
        };

        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        save_provider_connection(
            &paths,
            StoredConnection {
                service: provider,
                mode: ConnectionMode::Credentials,
                method_id: Some(method_id.to_owned()),
                api_key: None,
                values: Some(validated),
                updated_at: now,
            },
        )
        .await
        .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?;
        self.invalidate_prompt_provider_catalog_cache();

        Ok(json!({
            "event": {
                "type": "provider_auth_result",
                "sessionId": session_id,
                "provider": provider.as_str(),
                "methodId": method_id,
                "ok": true,
                "mode": "credentials",
                "message": "Provider credentials saved.",
            }
        }))
    }

    pub async fn handle_provider_auth_copy_api_key(
        &self,
        params: &ProviderAuthCopyApiKeyParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/auth/copyApiKey")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let provider = parse_provider_param(&params.provider)?;
        let source_provider = parse_provider_param(&params.source_provider)?;

        if !is_opencode_sibling_pair(provider, source_provider) {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_REQUEST,
                "provider_auth_copy_api_key only supports copying between OpenCode Go and OpenCode Zen.",
            ));
        }

        let session_id = self.get_or_create_workspace_state_id(&cwd);
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        let store = read_connection_store(&paths)
            .await
            .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?;

        if store
            .services
            .get(&provider)
            .and_then(|c| c.api_key.as_deref())
            .is_some_and(|k| !k.trim().is_empty())
        {
            return Ok(json!({
                "event": {
                    "type": "provider_auth_result",
                    "sessionId": session_id,
                    "provider": provider.as_str(),
                    "methodId": "api_key",
                    "ok": false,
                    "message": format!("{} already has a saved API key.", provider.as_str()),
                }
            }));
        }

        let Some(src_key) = store
            .services
            .get(&source_provider)
            .and_then(|c| c.api_key.as_deref())
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(str::to_owned)
        else {
            return Ok(json!({
                "event": {
                    "type": "provider_auth_result",
                    "sessionId": session_id,
                    "provider": provider.as_str(),
                    "methodId": "api_key",
                    "ok": false,
                    "message": format!("No saved API key found for {}.", source_provider.as_str()),
                }
            }));
        };

        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        save_provider_connection(
            &paths,
            StoredConnection {
                service: provider,
                mode: ConnectionMode::ApiKey,
                method_id: Some("api_key".to_owned()),
                api_key: Some(src_key),
                values: None,
                updated_at: now,
            },
        )
        .await
        .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?;
        self.invalidate_prompt_provider_catalog_cache();

        Ok(json!({
            "event": {
                "type": "provider_auth_result",
                "sessionId": session_id,
                "provider": provider.as_str(),
                "methodId": "api_key",
                "ok": true,
                "mode": "api_key",
                "message": format!("Copied API key from {} to {}.", source_provider.as_str(), provider.as_str()),
            }
        }))
    }

    pub async fn handle_provider_custom_model_add(
        self: &Arc<Self>,
        params: &ProviderCustomModelAddParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/customModel/add")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let provider = parse_provider_param(&params.provider)?;
        if params.model_id.trim().is_empty() {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "modelId must not be empty",
            ));
        }

        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        upsert_custom_model(&paths, provider, &params.model_id)
            .await
            .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, e.to_string()))?;

        let event = self.read_provider_catalog_snapshot_event(&cwd).await;
        if provider == ProviderName::Google {
            self.spawn_google_reasoning_probes(
                &cwd,
                vec![params.model_id.trim().to_owned()],
                false,
            );
        }
        Ok(json!({ "event": event }))
    }

    pub async fn handle_provider_custom_model_delete(
        &self,
        params: &ProviderCustomModelDeleteParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/customModel/delete")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let provider = parse_provider_param(&params.provider)?;
        if params.model_id.trim().is_empty() {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "modelId must not be empty",
            ));
        }

        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        delete_custom_model(&paths, provider, &params.model_id)
            .await
            .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, e.to_string()))?;

        let event = self.read_provider_catalog_snapshot_event(&cwd).await;
        Ok(json!({ "event": event }))
    }

    pub async fn handle_provider_model_set_enabled(
        self: &Arc<Self>,
        params: &ProviderModelSetEnabledParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/model/setEnabled")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let provider = parse_provider_param(&params.provider)?;
        if params.models.is_empty() || params.models.iter().any(|m| m.id.trim().is_empty()) {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "models must be a non-empty array with non-empty model IDs",
            ));
        }

        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        let patches: Vec<ModelPreferenceUpdate> = params
            .models
            .iter()
            .map(|m| ModelPreferenceUpdate {
                id: m.id.clone(),
                enabled: m.enabled,
            })
            .collect();
        set_model_preferences(&paths, provider, &patches)
            .await
            .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, e.to_string()))?;

        let event = self.read_provider_catalog_snapshot_event(&cwd).await;
        if provider == ProviderName::Google {
            let newly_enabled: HashSet<&str> = params
                .models
                .iter()
                .filter(|m| m.enabled)
                .map(|m| m.id.trim())
                .collect();
            if !newly_enabled.is_empty()
                && let Some(google_models) = event
                    .get("all")
                    .and_then(Value::as_array)
                    .and_then(|all| {
                        all.iter()
                            .find(|entry| entry.get("id").and_then(Value::as_str) == Some("google"))
                    })
                    .and_then(|entry| entry.get("models"))
                    .and_then(Value::as_array)
            {
                let to_probe: Vec<String> = google_models
                    .iter()
                    .filter(|m| {
                        m.get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| newly_enabled.contains(id))
                    })
                    .filter(|m| {
                        m.pointer("/runtimeOptions/reasoningSource")
                            .and_then(Value::as_str)
                            == Some("fallback")
                    })
                    .filter_map(|m| m.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
                    .collect();
                self.spawn_google_reasoning_probes(&cwd, to_probe, false);
            }
        }
        Ok(json!({ "event": event }))
    }

    pub async fn handle_provider_model_reset_enabled(
        &self,
        params: &ProviderModelResetEnabledParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/model/resetEnabled")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let provider = parse_provider_param(&params.provider)?;
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        reset_model_preferences(&paths, provider)
            .await
            .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, e.to_string()))?;

        let event = self.read_provider_catalog_snapshot_event(&cwd).await;
        Ok(json!({ "event": event }))
    }

    pub async fn handle_provider_model_set_compaction(
        &self,
        params: &ProviderModelSetCompactionParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/provider/model/setCompaction")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let provider = parse_provider_param(&params.provider)?;
        if params.model.trim().is_empty() {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "model must not be empty",
            ));
        }
        let mode = match params.compaction {
            ProviderModelCompactionMode::Disabled => ModelCompactionMode::Disabled,
            ProviderModelCompactionMode::Auto => ModelCompactionMode::Auto,
        };
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        set_model_compaction(&paths, provider, &params.model, mode)
            .await
            .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, e.to_string()))?;

        let event = self.read_provider_catalog_snapshot_event(&cwd).await;
        Ok(json!({ "event": event }))
    }

    fn is_openai_native_connectors_enabled(&self, cwd: &Path) -> bool {
        if let Some(flag) = self.env.get("COWORK_EXPERIMENTAL_OPENAI_NATIVE_CONNECTORS") {
            let norm = flag.trim().to_ascii_lowercase();
            if matches!(norm.as_str(), "1" | "true" | "yes" | "on") {
                return true;
            }
            if matches!(norm.as_str(), "0" | "false" | "no" | "off") {
                return false;
            }
        }
        self.load_workspace_config(cwd)
            .ok()
            .and_then(|cfg| serde_json::to_value(cfg.experimental_features).ok())
            .and_then(|v| v.get("openAiNativeConnectors").and_then(Value::as_bool))
            .unwrap_or(false)
    }

    pub async fn handle_connectors_openai_native_list(
        &self,
        cwd_raw: Option<&str>,
        force_refetch: bool,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(cwd_raw, "cowork/connectors/openai-native/list")
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let session_id = self.get_or_create_workspace_state_id(&cwd);

        if !self.is_openai_native_connectors_enabled(&cwd) {
            return Ok(json!({
                "event": {
                    "type": "openai_native_connectors",
                    "sessionId": session_id,
                    "authenticated": false,
                    "connectors": [],
                    "enabledConnectorIds": [],
                    "message": "OpenAI native connectors are disabled.",
                }
            }));
        }

        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        let codex_home = resolve_codex_home(&paths.root_dir);
        let status = self.resolve_codex_status(&paths.root_dir, &cwd).await?;
        let event = if status.available {
            let client = self
                .codex_pool
                .get_or_spawn(&cwd, &paths.root_dir, &self.env)
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.message))?;
            read_openai_native_connectors(&session_id, &codex_home, Some(&client), force_refetch)
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.message))?
        } else {
            read_openai_native_connectors(&session_id, &codex_home, None, force_refetch)
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.message))?
        };

        Ok(json!({ "event": event }))
    }

    pub async fn handle_connectors_openai_native_set_enabled(
        &self,
        params: &ConnectorsOpenAiNativeSetEnabledParams,
    ) -> Result<Value, JsonRpcLiteError> {
        let cwd = self
            .resolve_workspace_path(
                params.cwd.as_deref(),
                "cowork/connectors/openai-native/setEnabled",
            )
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        let connector_id = params.connector_id.trim();
        if connector_id.is_empty() {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "connectorId must not be empty",
            ));
        }

        let session_id = self.get_or_create_workspace_state_id(&cwd);
        if !self.is_openai_native_connectors_enabled(&cwd) {
            return Ok(json!({
                "event": {
                    "type": "openai_native_connectors",
                    "sessionId": session_id,
                    "authenticated": false,
                    "connectors": [],
                    "enabledConnectorIds": [],
                    "message": "OpenAI native connectors are disabled.",
                }
            }));
        }

        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        let codex_home = resolve_codex_home(&paths.root_dir);
        let client = self
            .codex_pool
            .get_or_spawn(&cwd, &paths.root_dir, &self.env)
            .await
            .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.message))?;
        let event = set_openai_native_connector_enabled(
            &session_id,
            &codex_home,
            &client,
            connector_id,
            params.enabled,
        )
        .await
        .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.message))?;

        Ok(json!({ "event": event }))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        is_valid_loopback_lmstudio_url, open_external_url_for_auth, validate_external_auth_url,
    };

    #[tokio::test]
    async fn external_auth_url_validation() {
        let disabled_env = std::collections::HashMap::from([(
            "COWORK_DISABLE_BROWSER_OPEN".to_owned(),
            "1".to_owned(),
        )]);
        for valid in [
            "https://auth.openai.com/authorize?state=abc",
            "https://127.0.0.1:8443/callback",
            "http://127.0.0.1:9/codex-chatgpt-login?state=42",
            "http://localhost:8080/callback",
            "http://LOCALHOST/callback",
            "http://[::1]:8080/callback",
        ] {
            assert!(validate_external_auth_url(valid).is_ok(), "{valid}");
            assert!(
                open_external_url_for_auth(valid, &disabled_env)
                    .await
                    .is_ok(),
                "{valid}"
            );
        }

        for invalid in [
            "",
            "-a",
            "--args=calc",
            " https://auth.openai.com/authorize",
            "https://auth.openai.com/authorize\n",
            "https://auth.openai.com/a\nb",
            "https://auth.openai.com/a\0b",
            "https://auth.openai.com/a\tb",
            "http://auth.openai.com/authorize",
            "http://127.0.0.2/callback",
            "http://169.254.169.254/latest/meta-data",
            "http://localhost.evil.example/callback",
            "https://user:supersecret@auth.openai.com/authorize",
            "https://user@auth.openai.com/authorize",
            "https://:pass@auth.openai.com/authorize",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "not-a-url",
        ] {
            let err = open_external_url_for_auth(invalid, &disabled_env)
                .await
                .expect_err(invalid);
            assert!(
                !err.contains("supersecret"),
                "error must not echo credentials: {err}"
            );
        }
    }

    #[test]
    fn loopback_lmstudio_status_url_validation() {
        for valid in [
            "http://127.0.0.1:1234",
            "https://127.0.0.1:1234",
            "http://localhost:1234/v1",
            "http://[::1]:1234",
            "https://LOCALHOST:1234/api/v1",
        ] {
            assert!(is_valid_loopback_lmstudio_url(valid), "{valid}");
        }

        for invalid in [
            "https://example.com:1234",
            "http://169.254.169.254/latest/meta-data",
            "http://user@127.0.0.1:1234",
            "http://user:pass@127.0.0.1:1234",
            "http://:pass@127.0.0.1:1234",
            "http://127.0.0.1:1234#frag",
            "http://127.0.0.1:1234#",
            "ftp://localhost:1234",
            "file://localhost/etc/passwd",
            "ws://127.0.0.1:1234",
            "not-a-url",
        ] {
            assert!(!is_valid_loopback_lmstudio_url(invalid), "{invalid}");
        }
    }

    #[tokio::test]
    async fn lmstudio_local_start_rejects_invalid_loopback_urls() {
        use std::collections::HashMap;
        use std::path::PathBuf;
        use std::sync::Arc;

        use cowork_storage::{SessionDb, SessionDbOptions, ThreadJournal};

        use super::{ProviderLmStudioLocalStartParams, ServerRuntimeState, error_codes};

        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let cowork_root = home.join(".cowork");
        let env = HashMap::from([
            ("HOME".to_owned(), home.to_string_lossy().into_owned()),
            (
                "COWORK_HOME_OVERRIDE".to_owned(),
                cowork_root.to_string_lossy().into_owned(),
            ),
        ]);
        let db = Arc::new(
            SessionDb::open(SessionDbOptions {
                root_dir: cowork_root.clone(),
                db_path: Some(cowork_root.join("sessions.db")),
                sessions_dir: cowork_root.join("sessions"),
                busy_timeout_ms: None,
            })
            .await
            .unwrap(),
        );
        let journal = Arc::new(ThreadJournal::new(Arc::clone(&db)));
        let runtime = Arc::new(ServerRuntimeState::new(
            ws,
            home,
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."),
            env,
            false,
            db,
            journal,
            None,
            None,
            None,
            false,
            64,
        ));

        for invalid in [
            "https://example.com:1234",
            "http://user:supersecret@127.0.0.1:1234",
            "http://127.0.0.1:1234#frag",
            "ftp://localhost:1234",
            "ws://127.0.0.1:1234",
        ] {
            let err = runtime
                .handle_lmstudio_local_start(&ProviderLmStudioLocalStartParams {
                    cwd: None,
                    base_url: Some(invalid.to_owned()),
                    timeout_ms: Some(100),
                })
                .await
                .expect_err(invalid);
            assert_eq!(err.code, error_codes::INVALID_PARAMS, "{invalid}");
            assert!(
                !err.message.contains("supersecret"),
                "error must not echo credentials: {}",
                err.message
            );
        }

        runtime.shutdown().await;
    }

    #[test]
    fn browser_opener_env_allowlist_and_probe_client_builders() {
        use super::{build_provider_probe_http_client, is_safe_browser_opener_env_key};

        for allowed in [
            "COWORK_TEST_AUTH_OPEN_LOG",
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "TMPDIR",
            "TEMP",
            "TMP",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "LC_MESSAGES",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "XDG_CURRENT_DESKTOP",
            "DBUS_SESSION_BUS_ADDRESS",
            "BROWSER",
            "XAUTHORITY",
            "SystemRoot",
            "WINDIR",
            "LOCALAPPDATA",
            "APPDATA",
            "USERPROFILE",
            "COMSPEC",
            "PATHEXT",
            "XPC_FLAGS",
            "XPC_SERVICE_NAME",
            "__CF_USER_TEXT_ENCODING",
        ] {
            assert!(is_safe_browser_opener_env_key(allowed), "{allowed}");
        }
        for denied in [
            "COWORK_BROWSER_ACCESS_TOKEN",
            "COWORK_DESKTOP_PARENT_MANAGED",
            "COWORK_BROWSER_OPENER_COMMAND",
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "GEMINI_API_KEY",
            "AWS_SECRET_ACCESS_KEY",
            "LC",
        ] {
            assert!(!is_safe_browser_opener_env_key(denied), "{denied}");
        }

        assert!(build_provider_probe_http_client(Some("http://127.0.0.1:8080")).is_some());
        assert!(build_provider_probe_http_client(Some("https://localhost:8443")).is_some());
        assert!(build_provider_probe_http_client(Some("http://[::1]:8080")).is_some());
        assert!(
            build_provider_probe_http_client(Some("https://generativelanguage.googleapis.com"))
                .is_some()
        );
        assert!(build_provider_probe_http_client(None).is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn open_external_url_for_auth_filters_env_caps_stderr_and_times_out() {
        use std::collections::HashMap;
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};

        use super::{MAX_BROWSER_OPEN_STDERR_BYTES, open_external_url_for_auth_with_timeout};

        let tmp = tempfile::tempdir().unwrap();
        let path_env =
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin:/usr/sbin:/sbin".to_owned());

        let env_log = tmp.path().join("env.log");
        let dump_script = tmp.path().join("dump_env.sh");
        std::fs::write(
            &dump_script,
            "#!/bin/sh\nenv > \"$COWORK_TEST_AUTH_OPEN_LOG\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&dump_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = HashMap::from([
            ("PATH".to_owned(), path_env.clone()),
            ("LANG".to_owned(), "en_US.UTF-8".to_owned()),
            ("LC_CTYPE".to_owned(), "UTF-8".to_owned()),
            (
                "COWORK_TEST_AUTH_OPEN_LOG".to_owned(),
                env_log.to_string_lossy().into_owned(),
            ),
            (
                "COWORK_BROWSER_OPENER_COMMAND".to_owned(),
                dump_script.to_string_lossy().into_owned(),
            ),
            (
                "COWORK_BROWSER_ACCESS_TOKEN".to_owned(),
                "supersecret-token".to_owned(),
            ),
            ("COWORK_DESKTOP_PARENT_MANAGED".to_owned(), "1".to_owned()),
            ("OPENAI_API_KEY".to_owned(), "sk-supersecret".to_owned()),
        ]);
        open_external_url_for_auth_with_timeout(
            "http://127.0.0.1:9/callback",
            &env,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        let dumped = std::fs::read_to_string(&env_log).unwrap();
        assert!(dumped.contains("COWORK_TEST_AUTH_OPEN_LOG="), "{dumped}");
        assert!(dumped.contains("LANG=en_US.UTF-8"), "{dumped}");
        assert!(dumped.contains("LC_CTYPE=UTF-8"), "{dumped}");
        assert!(!dumped.contains("COWORK_BROWSER_ACCESS_TOKEN"), "{dumped}");
        assert!(
            !dumped.contains("COWORK_DESKTOP_PARENT_MANAGED"),
            "{dumped}"
        );
        assert!(!dumped.contains("OPENAI_API_KEY"), "{dumped}");
        assert!(
            !dumped.contains("COWORK_BROWSER_OPENER_COMMAND"),
            "{dumped}"
        );

        let noisy_script = tmp.path().join("noisy.sh");
        std::fs::write(
            &noisy_script,
            "#!/bin/sh\ndd if=/dev/zero bs=1024 count=128 >&2 2>/dev/null\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&noisy_script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let noisy_env = HashMap::from([
            ("PATH".to_owned(), path_env.clone()),
            (
                "COWORK_BROWSER_OPENER_COMMAND".to_owned(),
                noisy_script.to_string_lossy().into_owned(),
            ),
        ]);
        let err = open_external_url_for_auth_with_timeout(
            "http://127.0.0.1:9/callback",
            &noisy_env,
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert!(err.contains("Unable to open the Codex app-server ChatGPT login URL"));
        assert!(
            err.len() > MAX_BROWSER_OPEN_STDERR_BYTES
                && err.len() <= MAX_BROWSER_OPEN_STDERR_BYTES + 256,
            "stderr should be capped at 16 KiB, got {} bytes",
            err.len()
        );

        let slow_script = tmp.path().join("slow.sh");
        std::fs::write(&slow_script, "#!/bin/sh\nexec sleep 10\n").unwrap();
        std::fs::set_permissions(&slow_script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let slow_env = HashMap::from([
            ("PATH".to_owned(), path_env),
            (
                "COWORK_BROWSER_OPENER_COMMAND".to_owned(),
                slow_script.to_string_lossy().into_owned(),
            ),
        ]);
        let started = Instant::now();
        let err = open_external_url_for_auth_with_timeout(
            "http://127.0.0.1:9/callback",
            &slow_env,
            Duration::from_millis(200),
        )
        .await
        .unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "slow opener should time out promptly: {:?}",
            started.elapsed()
        );
    }
}
