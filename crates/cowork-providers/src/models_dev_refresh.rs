//! Runtime refresh of the models.dev catalog (`cowork_config::models_dev`).
//!
//! Once a day the server downloads `https://models.dev/api.json` (a plain anonymous GET; no user
//! or account data is sent), trims it to the mapped providers, validates it against the bundled
//! snapshot and installs it for this process and the next start
//! (`~/.cowork/cache/models-dev.json`). `COWORK_MODELS_DEV_REFRESH=0` disables the download; the
//! bundled snapshot and any earlier cache still apply.

use std::collections::HashMap;
use std::time::Duration;

use cowork_config::AiCoworkerPaths;
use cowork_config::models_dev::{
    MODELS_DEV_API_URL, install_models_dev_catalog, is_models_dev_cache_fresh,
    is_models_dev_refresh_disabled, load_models_dev_cache, parse_models_dev_api,
    read_models_dev_cache_sync, write_models_dev_cache_sync,
};
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, ETAG, IF_NONE_MATCH, USER_AGENT};

use crate::sse::{build_http_client, build_loopback_http_client};

/// Overrides the catalog URL (tests and mirrors): must be `https://…` or a loopback `http://`.
pub const MODELS_DEV_URL_ENV: &str = "COWORK_MODELS_DEV_URL";
const MAX_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// What a refresh did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelsDevRefreshOutcome {
    /// `COWORK_MODELS_DEV_REFRESH` turned the download off.
    Disabled,
    /// The cached catalog is younger than the TTL.
    Fresh,
    /// models.dev answered 304; the cached catalog was re-stamped.
    NotModified,
    /// A new catalog was downloaded and installed.
    Updated { models: usize },
    /// The download or validation failed; the previous catalog stays in effect.
    Failed(String),
}

fn is_loopback_host(parsed: &url::Url) -> bool {
    match parsed.host() {
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip == std::net::Ipv4Addr::LOCALHOST,
        Some(url::Host::Ipv6(ip)) => ip == std::net::Ipv6Addr::LOCALHOST,
        None => false,
    }
}

fn is_allowed_catalog_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    match parsed.scheme() {
        "https" => parsed.host().is_some(),
        "http" => is_loopback_host(&parsed),
        _ => false,
    }
}

fn uses_loopback_http_client(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|parsed| is_loopback_host(&parsed))
}

fn build_catalog_client(url: &str) -> Result<reqwest::Client, String> {
    let client = if uses_loopback_http_client(url) {
        build_loopback_http_client()
    } else {
        build_http_client()
    };
    client.map_err(|e| e.to_string())
}

fn catalog_url(env: &HashMap<String, String>) -> String {
    env.get(MODELS_DEV_URL_ENV)
        .map(|u| u.trim().to_owned())
        .filter(|u| is_allowed_catalog_url(u))
        .unwrap_or_else(|| MODELS_DEV_API_URL.to_owned())
}

/// Loads the cached catalog, then downloads a newer one when the cache is stale.
pub async fn refresh_models_dev_catalog(
    paths: &AiCoworkerPaths,
    env: &HashMap<String, String>,
) -> ModelsDevRefreshOutcome {
    let paths_c = paths.clone();
    let cached = tokio::task::spawn_blocking(move || {
        load_models_dev_cache(&paths_c);
        read_models_dev_cache_sync(&paths_c)
    })
    .await
    .ok()
    .flatten();
    if is_models_dev_refresh_disabled(env) {
        return ModelsDevRefreshOutcome::Disabled;
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    if cached
        .as_ref()
        .is_some_and(|c| is_models_dev_cache_fresh(c, now_ms))
    {
        return ModelsDevRefreshOutcome::Fresh;
    }
    match fetch(paths, env, cached).await {
        Ok(outcome) => outcome,
        Err(err) => ModelsDevRefreshOutcome::Failed(err),
    }
}

async fn fetch(
    paths: &AiCoworkerPaths,
    env: &HashMap<String, String>,
    cached: Option<cowork_config::models_dev::ModelsDevSnapshot>,
) -> Result<ModelsDevRefreshOutcome, String> {
    let url = catalog_url(env);
    let client = build_catalog_client(&url)?;
    let mut req = client
        .get(url)
        .header(ACCEPT, "application/json")
        .header(USER_AGENT, "cowork-models-catalog")
        .timeout(FETCH_TIMEOUT);
    if let Some(etag) = cached.as_ref().and_then(|c| c.etag.as_deref()) {
        req = req.header(IF_NONE_MATCH, etag);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let now = cowork_config::now_iso();
    if resp.status() == StatusCode::NOT_MODIFIED {
        let Some(mut snapshot) = cached else {
            return Err("models.dev answered 304 without a cached catalog".into());
        };
        snapshot.fetched_at = Some(now);
        persist_and_install(paths, snapshot).await?;
        return Ok(ModelsDevRefreshOutcome::NotModified);
    }
    if !resp.status().is_success() {
        return Err(format!(
            "models.dev catalog request failed: {}",
            resp.status()
        ));
    }
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_PAYLOAD_BYTES as u64)
    {
        return Err("models.dev catalog is too large".into());
    }
    let etag = resp
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);
    let mut resp = resp;
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if body.len().saturating_add(chunk.len()) > MAX_PAYLOAD_BYTES {
            return Err("models.dev catalog is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    let raw = String::from_utf8_lossy(&body).into_owned();
    let snapshot = tokio::task::spawn_blocking(move || parse_models_dev_api(&raw, now, etag))
        .await
        .map_err(|e| e.to_string())??;
    let models = snapshot.model_count();
    persist_and_install(paths, snapshot).await?;
    Ok(ModelsDevRefreshOutcome::Updated { models })
}

async fn persist_and_install(
    paths: &AiCoworkerPaths,
    snapshot: cowork_config::models_dev::ModelsDevSnapshot,
) -> Result<(), String> {
    let paths = paths.clone();
    tokio::task::spawn_blocking(move || {
        cowork_config::models_dev::validate_models_dev_catalog(&snapshot)
            .map_err(|e| e.to_string())?;
        write_models_dev_cache_sync(&paths, &snapshot).map_err(|e| e.to_string())?;
        install_models_dev_catalog(snapshot).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_url_override_requires_https_or_loopback() {
        let mut env = HashMap::new();
        assert_eq!(catalog_url(&env), MODELS_DEV_API_URL);
        env.insert(
            MODELS_DEV_URL_ENV.into(),
            "http://evil.example/api.json".into(),
        );
        assert_eq!(catalog_url(&env), MODELS_DEV_API_URL);
        env.insert(
            MODELS_DEV_URL_ENV.into(),
            "http://127.0.0.1:9/api.json".into(),
        );
        assert_eq!(catalog_url(&env), "http://127.0.0.1:9/api.json");

        for spoofed in [
            "http://localhost.attacker.example/api.json",
            "http://127.0.0.1@attacker.example/api.json",
            "http://127.0.0.1.attacker.example/api.json",
            "http://[::1]@attacker.example/api.json",
            "https://user:pass@models.dev/api.json",
        ] {
            env.insert(MODELS_DEV_URL_ENV.into(), spoofed.into());
            assert_eq!(
                catalog_url(&env),
                MODELS_DEV_API_URL,
                "spoofed URL should be rejected: {spoofed}"
            );
        }

        env.insert(
            MODELS_DEV_URL_ENV.into(),
            "http://[::1]:8080/api.json".into(),
        );
        assert_eq!(catalog_url(&env), "http://[::1]:8080/api.json");
    }

    #[tokio::test]
    async fn disabled_refresh_does_not_touch_the_network() {
        let home = tempfile::tempdir().unwrap();
        let mut env = HashMap::new();
        env.insert(
            cowork_config::models_dev::MODELS_DEV_REFRESH_ENV.into(),
            "0".into(),
        );
        // An unroutable override would fail if it were fetched.
        env.insert(
            MODELS_DEV_URL_ENV.into(),
            "http://127.0.0.1:9/api.json".into(),
        );
        let paths = cowork_config::get_ai_coworker_paths(Some(home.path()), &env);
        assert_eq!(
            refresh_models_dev_catalog(&paths, &env).await,
            ModelsDevRefreshOutcome::Disabled
        );
    }

    #[tokio::test]
    async fn unreachable_catalog_reports_failure_and_keeps_bundle() {
        let home = tempfile::tempdir().unwrap();
        let mut env = HashMap::new();
        env.insert(
            MODELS_DEV_URL_ENV.into(),
            "http://127.0.0.1:9/api.json".into(),
        );
        let paths = cowork_config::get_ai_coworker_paths(Some(home.path()), &env);
        let outcome = refresh_models_dev_catalog(&paths, &env).await;
        assert!(
            matches!(outcome, ModelsDevRefreshOutcome::Failed(_)),
            "{outcome:?}"
        );
        assert!(read_models_dev_cache_sync(&paths).is_none());
    }

    #[test]
    fn loopback_catalog_urls_select_no_proxy_client() {
        for loopback in [
            "http://127.0.0.1:8080/api.json",
            "https://127.0.0.1:8443/api.json",
            "http://localhost:8080/api.json",
            "http://LOCALHOST/api.json",
            "http://[::1]:8080/api.json",
            "https://[::1]/api.json",
        ] {
            assert!(
                uses_loopback_http_client(loopback),
                "expected loopback client for {loopback}"
            );
            assert!(build_catalog_client(loopback).is_ok(), "{loopback}");
        }
        for remote in [
            MODELS_DEV_API_URL,
            "https://localhost.attacker.example/api.json",
            "https://127.0.0.2/api.json",
            "https://[::ffff:127.0.0.1]/api.json",
        ] {
            assert!(
                !uses_loopback_http_client(remote),
                "expected standard client for {remote}"
            );
        }
    }
}
