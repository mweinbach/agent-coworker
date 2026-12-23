//! Antigravity ACP runtime resolution, installation, and isolation ("antigravity-acp").
//!
//! Cowork prefers a compatible "agy" already installed on the machine (>= 1.5.0, the first
//! release with "agy acp") and falls back to a Cowork-managed copy. Managed installs resolve the
//! latest release from the official updater manifest
//! ({manifest_base_url}/manifests/{platform}.json), which publishes version, url, and sha512 for
//! every platform. For the official manifest source, download URLs are restricted to HTTPS on
//! Google's release hosts. The archive is checked against its SHA-512 digest BEFORE
//! extraction/promotion/execution and promoted atomically into ~/.cowork/antigravity-acp.
//!
//! An operator-set COWORK_ANTIGRAVITY_MANIFEST_BASE_URL (process environment only, the same trust
//! level as COWORK_ANTIGRAVITY_ACP_BIN) switches to that updater-style manifest
//! ({manifest_base_url}/manifests/{platform}.json) as the source of version, url, and sha512.
//!
//! Explicit API keys and ADC use an isolated directory. For an existing client login,
//! only the unmodified Antigravity CLI authenticates through its supported ACP interface.
//! See https://antigravity.google/docs/cli/acp/.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cowork_config::sync::Mutex;
use cowork_config::{ensure_private_dir_sync, harden_private_file_sync};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::credential_proxy::merge_loopback_no_proxy;
use crate::managed_runtime::{
    ChecksumAlgorithm, DEFAULT_MAX_METADATA_BYTES, DEFAULT_METADATA_TIMEOUT, DOWNLOAD_IDLE_TIMEOUT,
    InstalledManagedBinary, ManagedRuntimeInstallStatus, ManagedRuntimeTarget,
    atomic_promote_managed_runtime, build_install_http_client_with_redirect,
    build_isolated_runtime_env, download_and_verify, extract_executable_from_tar_gz,
    fetch_bounded_bytes, in_flight_install_lock, install_client_builder, managed_current_path,
    managed_executable_path, managed_runtime_root, promote_existing_managed_runtime,
    resolve_installed_managed_command, resolve_managed_runtime_status, validate_download_limits,
};

/// Minimum Antigravity CLI release that ships the "agy acp" server (1.5.0 changelog).
pub const ANTIGRAVITY_MIN_ACP_VERSION: &str = "1.5.0";

const DEFAULT_ANTIGRAVITY_MANIFEST_BASE_URL: &str =
    "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app";
const ANTIGRAVITY_RUNTIME_DIR: &str = "antigravity-acp";
const ANTIGRAVITY_DISPLAY_NAME: &str = "Antigravity ACP";
const ANTIGRAVITY_EXE_BASENAME: &str = "antigravity";
const ANTIGRAVITY_USER_AGENT: &str = "agent-coworker-antigravity-acp-runtime";
const ANTIGRAVITY_RUNTIME_MODE_ENV: &str = "COWORK_ANTIGRAVITY_ACP_RUNTIME";
const ANTIGRAVITY_VERSION_ENV: &str = "COWORK_ANTIGRAVITY_ACP_VERSION";
const ANTIGRAVITY_MANIFEST_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const ANTIGRAVITY_VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// One official Antigravity CLI release as published by the updater manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AntigravityAcpRelease {
    pub version: String,
    pub url: String,
    pub sha512: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<u64>,
}

/// Where Cowork looks for the agy binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AntigravityRuntimeMode {
    /// Use a compatible system agy when present, otherwise the managed install. Default.
    Auto,
    /// Only run a system agy; never download.
    System,
    /// Only run the Cowork-managed install; ignore system binaries.
    Managed,
}

impl AntigravityRuntimeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::System => "system",
            Self::Managed => "managed",
        }
    }
}

/// A compatible agy found on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemAntigravityRuntime {
    pub command: PathBuf,
    pub version: String,
}

#[derive(Debug, Clone)]
pub struct AntigravityAcpInstallOptions {
    pub manifest_base_url: String,
    pub target: Option<ManagedRuntimeTarget>,
    pub download_timeout: Option<Duration>,
    pub max_download_bytes: Option<u64>,
}

impl AntigravityAcpInstallOptions {
    pub fn from_env(env: &HashMap<String, String>) -> Self {
        let base = env
            .get("COWORK_ANTIGRAVITY_MANIFEST_BASE_URL")
            .map(|v| v.trim().trim_end_matches('/').to_owned())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_ANTIGRAVITY_MANIFEST_BASE_URL.to_owned());
        Self {
            manifest_base_url: base,
            target: None,
            download_timeout: None,
            max_download_bytes: None,
        }
    }

    fn resolved_target(&self) -> Result<ManagedRuntimeTarget, String> {
        match &self.target {
            Some(t) => ManagedRuntimeTarget::new(&t.platform, &t.arch, t.is_musl),
            None => ManagedRuntimeTarget::host(),
        }
    }

    /// True for the built-in official updater manifest. False when
    /// COWORK_ANTIGRAVITY_MANIFEST_BASE_URL names another manifest base.
    pub fn uses_official_source(&self) -> bool {
        self.manifest_base_url.trim().trim_end_matches('/') == DEFAULT_ANTIGRAVITY_MANIFEST_BASE_URL
    }

    fn allows_insecure_http(&self) -> bool {
        validate_antigravity_url(&self.manifest_base_url, true)
            .is_some_and(|parsed| parsed.scheme() == "http")
    }
}

fn is_strict_loopback_url(parsed: &url::Url) -> bool {
    parsed.username().is_empty()
        && parsed.password().is_none()
        && match parsed.host() {
            Some(url::Host::Ipv4(ip)) => ip == std::net::Ipv4Addr::LOCALHOST,
            Some(url::Host::Ipv6(ip)) => ip == std::net::Ipv6Addr::LOCALHOST,
            Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
            None => false,
        }
}

fn validate_antigravity_url(raw: &str, allow_loopback_http: bool) -> Option<url::Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    match parsed.scheme() {
        "https" if parsed.has_host() => Some(parsed),
        "http" if allow_loopback_http && is_strict_loopback_url(&parsed) => Some(parsed),
        _ => None,
    }
}

fn build_custom_antigravity_http_client(
    allow_loopback_http: bool,
    bypass_proxy: bool,
) -> Result<reqwest::Client, String> {
    let allow_redirect = move |next: &url::Url| {
        validate_antigravity_url(next.as_str(), allow_loopback_http).is_some()
    };
    if !bypass_proxy {
        return build_install_http_client_with_redirect(ANTIGRAVITY_DISPLAY_NAME, allow_redirect);
    }
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() > 10 {
            return attempt.error("too many redirects");
        }
        if attempt
            .previous()
            .iter()
            .any(|prev| prev.scheme() == "https")
            && attempt.url().scheme() != "https"
        {
            return attempt.error("refused redirect downgrading HTTPS to non-HTTPS");
        }
        if !allow_redirect(attempt.url()) {
            return attempt.error("refused redirect to disallowed URL");
        }
        attempt.follow()
    });
    install_client_builder(DOWNLOAD_IDLE_TIMEOUT)
        .redirect(policy)
        .no_proxy()
        .build()
        .map_err(|e| {
            format!("Failed to build HTTP client for {ANTIGRAVITY_DISPLAY_NAME} install: {e}")
        })
}

pub fn antigravity_platform_key(target: &ManagedRuntimeTarget) -> Result<&'static str, String> {
    match (
        target.platform.as_str(),
        target.arch.as_str(),
        target.is_musl,
    ) {
        ("darwin", "arm64", _) => Ok("darwin_arm64"),
        ("darwin", "x64", _) => Ok("darwin_amd64"),
        ("linux", "x64", false) => Ok("linux_amd64"),
        ("linux", "arm64", false) => Ok("linux_arm64"),
        ("linux", "x64", true) => Ok("linux_amd64_musl"),
        ("linux", "arm64", true) => Ok("linux_arm64_musl"),
        ("win32", "x64", _) => Ok("windows_amd64"),
        ("win32", "arm64", _) => Ok("windows_arm64"),
        (p, a, _) => Err(format!("Unsupported Antigravity ACP target: {p}/{a}")),
    }
}

/// Isolated Cowork-managed Antigravity ACP auth/config home (<cowork_home>/auth/antigravity-acp).
pub fn resolve_antigravity_acp_home(cowork_home: &Path) -> PathBuf {
    cowork_home.join("auth").join("antigravity-acp")
}

/// "agy --gemini-dir" used for Cowork-driven sessions. Relocating this directory is what keeps a
/// personal ~/.gemini sign-in out of the child process.
pub fn resolve_antigravity_gemini_dir(cowork_home: &Path) -> PathBuf {
    resolve_antigravity_acp_home(cowork_home).join("gemini")
}

/// Ephemeral loopback credential-proxy endpoint and placeholder token supplied to the
/// "antigravity acp" subprocess so the real Gemini API key never enters the CLI
/// or native tool child environments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AntigravityProxyAuth {
    pub base_url: String,
    pub proxy_token: String,
}

fn env_flag(env: &HashMap<String, String>, key: &str) -> bool {
    env.get(key)
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// Whether the caller asked for Google Cloud Application Default Credentials auth.
pub fn antigravity_adc_requested(env: &HashMap<String, String>) -> bool {
    env_flag(env, "AGY_ADC_AUTH") || env_flag(env, "COWORK_ANTIGRAVITY_ADC")
}

/// Builds the isolated environment for "agy acp":
/// - Creates <cowork_home>/auth/antigravity-acp (0700).
/// - Strips inherited ANTIGRAVITY_*, AGY_*, GEMINI_*, GOOGLE_API_KEY, GOOGLE_GEMINI_*,
///   cross-provider API keys, and COWORK_DESKTOP_PARENT_MANAGED.
/// - When AntigravityProxyAuth is provided, injects ONLY the ephemeral loopback proxy URL
///   (GOOGLE_GEMINI_BASE_URL) and per-turn placeholder key (GEMINI_API_KEY) plus loopback
///   NO_PROXY entries - never the saved account credential.
/// - Re-adds AGY_ADC_AUTH=true when ADC auth was requested.
///
/// Account/session isolation itself comes from the --gemini-dir argument (see
/// prepare_antigravity_gemini_dir), because agy resolves its state from $HOME/.gemini
/// and has no config-directory environment variable.
pub fn build_antigravity_acp_spawn_env(
    cowork_home: &Path,
    parent_env: &HashMap<String, String>,
    proxy_auth: Option<&AntigravityProxyAuth>,
) -> HashMap<String, String> {
    let mut set_vars = Vec::new();
    if let Some(proxy) = proxy_auth {
        set_vars.push(("GOOGLE_GEMINI_BASE_URL".to_owned(), proxy.base_url.clone()));
        set_vars.push(("GEMINI_API_KEY".to_owned(), proxy.proxy_token.clone()));
        let existing_no_proxy = parent_env
            .get("NO_PROXY")
            .or_else(|| parent_env.get("no_proxy"))
            .map(String::as_str);
        let merged_no_proxy = merge_loopback_no_proxy(existing_no_proxy);
        set_vars.push(("NO_PROXY".to_owned(), merged_no_proxy.clone()));
        set_vars.push(("no_proxy".to_owned(), merged_no_proxy));
    }
    if antigravity_adc_requested(parent_env) {
        set_vars.push(("AGY_ADC_AUTH".to_owned(), "true".to_owned()));
    }
    let (_, spawn_env) = build_isolated_runtime_env(
        cowork_home,
        "antigravity-acp",
        &[
            "ANTIGRAVITY_",
            "AGY_",
            "GEMINI_",
            "GOOGLE_API_KEY",
            "GOOGLE_GEMINI_",
        ],
        &set_vars,
        parent_env,
    );
    spawn_env
}

/// Prepares <cowork_home>/auth/antigravity-acp/gemini for "agy --gemini-dir" and pins the
/// credential mode in antigravity-cli/settings.json.
///
/// agy only honours GEMINI_API_KEY when modelProvider is "gemini"; without it an account session
/// (personal OAuth) is used instead. With api_key_mode == false the key is removed so ADC
/// (AGY_ADC_AUTH) is the only credential source.
pub fn prepare_antigravity_gemini_dir(
    cowork_home: &Path,
    api_key_mode: bool,
) -> Result<PathBuf, String> {
    let gemini_dir = resolve_antigravity_gemini_dir(cowork_home);
    let cli_dir = gemini_dir.join("antigravity-cli");
    ensure_private_dir_sync(&cli_dir).map_err(|e| {
        format!(
            "Failed to create Antigravity ACP config directory {}: {e}",
            cli_dir.display()
        )
    })?;
    let settings_path = cli_dir.join("settings.json");
    let mut settings = fs::read_to_string(&settings_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Map<String, Value>>(&raw).ok())
        .unwrap_or_default();
    if api_key_mode {
        settings.insert("modelProvider".to_owned(), json!("gemini"));
    } else {
        settings.remove("modelProvider");
    }
    let body = serde_json::to_vec_pretty(&Value::Object(settings))
        .map_err(|e| format!("Failed to serialize Antigravity ACP settings: {e}"))?;
    // Create with 0600 from the start so a pre-existing looser file is never briefly readable.
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&settings_path).map_err(|e| {
        format!(
            "Failed to write Antigravity ACP settings {}: {e}",
            settings_path.display()
        )
    })?;
    file.write_all(&body).map_err(|e| {
        format!(
            "Failed to write Antigravity ACP settings {}: {e}",
            settings_path.display()
        )
    })?;
    drop(file);
    harden_private_file_sync(&settings_path);
    Ok(gemini_dir)
}

pub fn antigravity_acp_override(env: &HashMap<String, String>) -> Option<&str> {
    env.get("COWORK_ANTIGRAVITY_ACP_BIN")
        .or_else(|| env.get("COWORK_ANTIGRAVITY_ACP_COMMAND"))
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn antigravity_acp_override_configured(env: &HashMap<String, String>) -> bool {
    antigravity_acp_override(env).is_some()
}

pub fn antigravity_runtime_mode(env: &HashMap<String, String>) -> AntigravityRuntimeMode {
    match env
        .get(ANTIGRAVITY_RUNTIME_MODE_ENV)
        .map(|v| v.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("system") => AntigravityRuntimeMode::System,
        Some("managed") | Some("download") => AntigravityRuntimeMode::Managed,
        _ => AntigravityRuntimeMode::Auto,
    }
}

fn requested_version_override(env: &HashMap<String, String>) -> Option<String> {
    env.get(ANTIGRAVITY_VERSION_ENV)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("latest"))
}

fn manifest_cache_path(cowork_home: &Path, platform_key: &str) -> PathBuf {
    managed_runtime_root(cowork_home, ANTIGRAVITY_RUNTIME_DIR)
        .join("manifests")
        .join(format!("{platform_key}.json"))
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn validate_release_for_source(
    release: &AntigravityAcpRelease,
    require_allowlisted: bool,
    allow_insecure_http: bool,
) -> Result<(), String> {
    validate_release(release, allow_insecure_http)?;
    // The official updater only publishes Google-hosted archives; refuse anything else so a
    // spoofed manifest or a cached entry from a custom mirror cannot redirect an official install.
    if require_allowlisted && !antigravity_download_url_is_allowlisted(release.url.trim()) {
        return Err(
            "Antigravity ACP manifest returned a download URL outside Google's release hosts."
                .to_owned(),
        );
    }
    Ok(())
}

fn read_cached_release(
    cowork_home: &Path,
    platform_key: &str,
    opts: &AntigravityAcpInstallOptions,
) -> Option<AntigravityAcpRelease> {
    validate_antigravity_url(&opts.manifest_base_url, true)?;
    let raw = fs::read_to_string(manifest_cache_path(cowork_home, platform_key)).ok()?;
    let release: AntigravityAcpRelease = serde_json::from_str(&raw).ok()?;
    validate_release_for_source(
        &release,
        opts.uses_official_source(),
        opts.allows_insecure_http(),
    )
    .ok()?;
    Some(release)
}

fn write_cached_release(
    cowork_home: &Path,
    platform_key: &str,
    release: &AntigravityAcpRelease,
) -> Result<(), String> {
    let path = manifest_cache_path(cowork_home, platform_key);
    if let Some(parent) = path.parent() {
        ensure_private_dir_sync(parent)
            .map_err(|e| format!("Failed to create {}: {e}", parent.display()))?;
    }
    let body = serde_json::to_vec_pretty(release)
        .map_err(|e| format!("Failed to serialize Antigravity ACP manifest cache: {e}"))?;
    fs::write(&path, body).map_err(|e| format!("Failed to write {}: {e}", path.display()))
}

fn manifest_cache_is_fresh(
    cowork_home: &Path,
    platform_key: &str,
    opts: &AntigravityAcpInstallOptions,
) -> bool {
    read_cached_release(cowork_home, platform_key, opts)
        .and_then(|r| r.fetched_at)
        .is_some_and(|at| now_epoch_secs().saturating_sub(at) < ANTIGRAVITY_MANIFEST_TTL.as_secs())
}

/// Whether the cached release manifest is missing, incompatible with `opts`, or older than the
/// refresh window.
pub fn antigravity_manifest_is_stale(
    cowork_home: &Path,
    opts: &AntigravityAcpInstallOptions,
) -> bool {
    let Ok(target) = opts.resolved_target() else {
        return true;
    };
    let Ok(platform_key) = antigravity_platform_key(&target) else {
        return true;
    };
    !manifest_cache_is_fresh(cowork_home, platform_key, opts)
}

/// Whether COWORK_ANTIGRAVITY_ACP_VERSION pins an exact release.
pub fn antigravity_version_pinned(env: &HashMap<String, String>) -> bool {
    requested_version_override(env).is_some()
}

fn validate_release(
    release: &AntigravityAcpRelease,
    allow_insecure_http: bool,
) -> Result<(), String> {
    let version = release.version.trim();
    if version.is_empty()
        || version.contains('/')
        || version.contains('\\')
        || version.contains("..")
    {
        return Err(format!(
            "Antigravity ACP manifest returned an invalid version: '{version}'."
        ));
    }
    if validate_antigravity_url(&release.url, allow_insecure_http).is_none() {
        return Err("Antigravity ACP manifest returned an invalid download URL.".to_owned());
    }
    let sha = release.sha512.trim();
    if sha.len() != 128 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(
            "Antigravity ACP manifest did not include a valid SHA-512 checksum.".to_owned(),
        );
    }
    Ok(())
}

/// Google-operated hosts the official Antigravity CLI archives are served from.
fn antigravity_download_url_is_allowlisted(raw_url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw_url) else {
        return false;
    };
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    matches!(
        host.as_str(),
        "storage.googleapis.com" | "dl.google.com" | "antigravity.google"
    ) || host.ends_with(".antigravity.google")
        || host.ends_with(".gvt1.com")
}

/// Redirect targets allowed when fetching the official Antigravity updater manifest: the official
/// updater origin itself (over HTTPS, without userinfo) or Google's release-archive hosts.
fn antigravity_manifest_redirect_is_allowlisted(next: &url::Url) -> bool {
    if next.scheme() != "https" || !next.username().is_empty() || next.password().is_some() {
        return false;
    }
    let same_manifest_origin = url::Url::parse(DEFAULT_ANTIGRAVITY_MANIFEST_BASE_URL)
        .is_ok_and(|base| base.origin() == next.origin());
    same_manifest_origin || antigravity_download_url_is_allowlisted(next.as_str())
}

/// Latest release Cowork already knows about (explicit env override, else the cached manifest).
pub fn cached_antigravity_latest_version(
    cowork_home: &Path,
    env: &HashMap<String, String>,
) -> Option<String> {
    if let Some(version) = requested_version_override(env) {
        return Some(version);
    }
    let opts = AntigravityAcpInstallOptions::from_env(env);
    let target = ManagedRuntimeTarget::host().ok()?;
    let platform_key = antigravity_platform_key(&target).ok()?;
    read_cached_release(cowork_home, platform_key, &opts).map(|r| r.version)
}

/// Fetches the latest release manifest for this machine, falling back to the cached copy offline.
pub async fn resolve_antigravity_acp_release(
    cowork_home: &Path,
    opts: &AntigravityAcpInstallOptions,
) -> Result<AntigravityAcpRelease, String> {
    let target = opts.resolved_target()?;
    let platform_key = antigravity_platform_key(&target)?;
    match fetch_antigravity_release(cowork_home, opts, platform_key).await {
        Ok(release) => Ok(release),
        Err(err) => match read_cached_release(cowork_home, platform_key, opts) {
            Some(cached) => {
                tracing::warn!(
                    "[antigravity-acp] manifest lookup failed ({err}); using cached release {}",
                    cached.version
                );
                Ok(cached)
            }
            None => Err(err),
        },
    }
}

async fn fetch_antigravity_release(
    cowork_home: &Path,
    opts: &AntigravityAcpInstallOptions,
    platform_key: &str,
) -> Result<AntigravityAcpRelease, String> {
    let manifest_base = validate_antigravity_url(&opts.manifest_base_url, true).ok_or_else(
        || {
            "Antigravity ACP manifest base URL must use https:// (or loopback http://) without userinfo."
                .to_owned()
        },
    )?;
    let client = if opts.uses_official_source() {
        build_install_http_client_with_redirect(
            ANTIGRAVITY_DISPLAY_NAME,
            antigravity_manifest_redirect_is_allowlisted,
        )?
    } else {
        build_custom_antigravity_http_client(
            opts.allows_insecure_http(),
            is_strict_loopback_url(&manifest_base),
        )?
    };
    let manifest_url = format!(
        "{}/manifests/{platform_key}.json",
        manifest_base.as_str().trim_end_matches('/')
    );
    let bytes = fetch_bounded_bytes(
        &client,
        &manifest_url,
        ANTIGRAVITY_USER_AGENT,
        "Antigravity ACP manifest",
        DEFAULT_METADATA_TIMEOUT,
        DEFAULT_MAX_METADATA_BYTES,
    )
    .await?;
    let mut release: AntigravityAcpRelease = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Failed to parse Antigravity ACP manifest: {e}"))?;
    validate_release_for_source(
        &release,
        opts.uses_official_source(),
        opts.allows_insecure_http(),
    )?;
    release.version = release.version.trim().to_owned();
    release.url = release.url.trim().to_owned();
    release.sha512 = release.sha512.trim().to_owned();
    release.fetched_at = Some(now_epoch_secs());
    write_cached_release(cowork_home, platform_key, &release)?;
    Ok(release)
}

/// Resolves the release to install, defaulting to the latest manifest release and honouring an
/// explicit `COWORK_ANTIGRAVITY_ACP_VERSION` override when the manifest (or its cached copy)
/// still serves that version.
async fn resolve_requested_release(
    cowork_home: &Path,
    env: &HashMap<String, String>,
    opts: &AntigravityAcpInstallOptions,
) -> Result<AntigravityAcpRelease, String> {
    let requested = requested_version_override(env);
    let prior_cached = if requested.is_some() {
        let target = opts.resolved_target()?;
        let platform_key = antigravity_platform_key(&target)?;
        read_cached_release(cowork_home, platform_key, opts)
    } else {
        None
    };
    let release = resolve_antigravity_acp_release(cowork_home, opts).await?;
    let Some(requested) = requested else {
        return Ok(release);
    };
    if requested == release.version {
        return Ok(release);
    }
    if let Some(cached) = prior_cached
        && cached.version == requested
    {
        return Ok(cached);
    }
    let source_label = if opts.uses_official_source() {
        "official"
    } else {
        "configured"
    };
    Err(format!(
        "Antigravity ACP {requested} is no longer served by the {source_label} manifest (latest is {}).",
        release.version
    ))
}

/// `workspace_roots` are the project directories the caller is acting for. An installed `agy`
/// is looked for, and run with `--version`, before anything is approved, so one found there
/// is never used (see [`host_path_candidates`]).
pub fn resolve_antigravity_acp_status(
    cowork_home: &Path,
    env: &HashMap<String, String>,
    workspace_roots: &[PathBuf],
) -> ManagedRuntimeInstallStatus {
    let latest = cached_antigravity_latest_version(cowork_home, env);
    let managed_default = ManagedRuntimeTarget::host()
        .ok()
        .map(|t| {
            managed_current_path(
                cowork_home,
                ANTIGRAVITY_RUNTIME_DIR,
                &t,
                ANTIGRAVITY_EXE_BASENAME,
            )
        })
        .unwrap_or_else(|| managed_runtime_root(cowork_home, ANTIGRAVITY_RUNTIME_DIR))
        .to_string_lossy()
        .into_owned();

    if let Some(bin) = antigravity_acp_override(env) {
        let mut status = resolve_managed_runtime_status(
            cowork_home,
            ANTIGRAVITY_RUNTIME_DIR,
            ANTIGRAVITY_DISPLAY_NAME,
            latest.as_deref().unwrap_or("latest"),
            ANTIGRAVITY_EXE_BASENAME,
            Some(bin),
            env.get("COWORK_ANTIGRAVITY_ACP_ARGS").map(String::as_str),
        );
        status.pinned_version = latest;
        status.pin_matches_current = None;
        return status;
    }

    let mode = antigravity_runtime_mode(env);
    if mode != AntigravityRuntimeMode::Managed
        && let Some(system) = discover_system_antigravity_acp(env, workspace_roots)
    {
        let version = system.version;
        return ManagedRuntimeInstallStatus {
            available: true,
            source: "system".to_owned(),
            command: Some(system.command.to_string_lossy().into_owned()),
            args: Some(Vec::new()),
            version: Some(version.clone()),
            pinned_version: latest.clone(),
            pin_matches_current: latest.as_deref().map(|l| l == version),
            managed_path: Some(managed_default),
            message: format!(
                "Using installed Antigravity CLI {version} at {}.",
                system.command.display()
            ),
        };
    }
    if mode == AntigravityRuntimeMode::System {
        return ManagedRuntimeInstallStatus {
            available: false,
            source: "missing".to_owned(),
            command: None,
            args: None,
            version: None,
            pinned_version: latest,
            pin_matches_current: Some(false),
            managed_path: Some(managed_default),
            message: format!(
                "No compatible Antigravity CLI (agy >= {ANTIGRAVITY_MIN_ACP_VERSION}) was found. Install it from https://antigravity.google/cli/install.sh, or set {ANTIGRAVITY_RUNTIME_MODE_ENV}=auto to let Cowork download it."
            ),
        };
    }

    let mut status = resolve_managed_runtime_status(
        cowork_home,
        ANTIGRAVITY_RUNTIME_DIR,
        ANTIGRAVITY_DISPLAY_NAME,
        latest.as_deref().unwrap_or("latest"),
        ANTIGRAVITY_EXE_BASENAME,
        None,
        None,
    );
    status.pinned_version = latest.clone();
    status.pin_matches_current = match (status.version.as_deref(), latest.as_deref()) {
        (Some(installed), Some(latest)) => Some(installed == latest),
        _ => None,
    };
    if status.available {
        status.message = format!(
            "Using Cowork-managed Antigravity ACP runtime {}.",
            status.version.as_deref().unwrap_or("(unknown version)")
        );
    } else {
        status.message = format!(
            "Cowork-managed Antigravity ACP has not been downloaded yet. Cowork will fetch and SHA-512 verify {} before the first turn.",
            latest
                .map(|v| format!("release {v}"))
                .unwrap_or_else(|| "the latest release".to_owned())
        );
    }
    status
}

/// Whether `path` is, or resolves through links to, something inside one of `roots`.
pub(crate) fn path_is_within_any(path: &Path, roots: &[PathBuf]) -> bool {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    roots.iter().any(|root| {
        let root = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        resolved.starts_with(&root) || path.starts_with(&root)
    })
}

/// The directories of `path` in which a program that is asked for its version may look for others.
///
/// Such a program can be a script that starts with `#!/usr/bin/env node`, and that runs before any
/// approval too. So, as for the program itself, relative entries and the ones that lie in one of
/// `roots` are left out.
pub(crate) fn probe_search_path(path: &str, roots: &[PathBuf]) -> String {
    let separator = if cfg!(windows) { ";" } else { ":" };
    path.split(separator)
        .map(str::trim)
        .filter(|entry| Path::new(entry).is_absolute())
        .filter(|entry| !path_is_within_any(Path::new(entry), roots))
        .collect::<Vec<_>>()
        .join(separator)
}

/// Places an installed `agy` may be: the directories on `PATH` and the usual install locations.
///
/// Every candidate is later run with `--version`, with the user's privileges and before any
/// approval, so one a repository can supply must never be on the list. A relative `PATH` entry
/// (`.`, `node_modules/.bin`) resolves against wherever the server happens to run, and an
/// absolute one can point into a project (direnv adds `<project>/bin`); a project can commit an
/// executable `agy` to either. Relative entries are skipped, and so is any candidate that lies
/// in, or links into, one of `workspace_roots`.
fn host_path_candidates(
    env: &HashMap<String, String>,
    workspace_roots: &[PathBuf],
) -> Vec<PathBuf> {
    let exe = if cfg!(windows) { "agy.exe" } else { "agy" };
    let mut candidates = Vec::new();
    if let Some(path) = env.get("PATH").or_else(|| env.get("Path")) {
        let separator = if cfg!(windows) { ';' } else { ':' };
        candidates.extend(
            path.split(separator)
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(Path::new)
                .filter(|entry| entry.is_absolute())
                .map(|entry| entry.join(exe)),
        );
    }
    if let Some(home) = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .map(PathBuf::from)
    {
        candidates.push(home.join(".local").join("bin").join(exe));
    }
    if let Some(local_app_data) = env.get("LOCALAPPDATA").filter(|v| !v.trim().is_empty()) {
        candidates.push(Path::new(local_app_data).join("agy").join("bin").join(exe));
    }
    for dir in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/home/linuxbrew/.linuxbrew/bin",
    ] {
        candidates.push(Path::new(dir).join(exe));
    }
    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter(|candidate| {
            candidate.is_file()
                && !path_is_within_any(candidate, workspace_roots)
                && seen.insert(candidate.clone())
        })
        .collect()
}

fn parse_version(raw: &str) -> Option<String> {
    raw.split_whitespace()
        .map(|token| token.trim_start_matches('v'))
        .find_map(|token| {
            let core = token
                .split(|c: char| !c.is_ascii_digit() && c != '.')
                .next()?;
            let mut parts = core.split('.').filter(|p| !p.is_empty());
            let major = parts.next()?.parse::<u64>().ok()?;
            let minor = parts.next()?.parse::<u64>().ok()?;
            let patch = parts.next()?.parse::<u64>().ok()?;
            Some(format!("{major}.{minor}.{patch}"))
        })
}

fn version_tuple(version: &str) -> Option<(u64, u64, u64)> {
    let parsed = parse_version(version)?;
    let mut parts = parsed.split('.');
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
}

/// True only when both versions parse and "installed" is strictly older than "latest".
pub fn version_is_older(installed: &str, latest: &str) -> bool {
    match (version_tuple(installed), version_tuple(latest)) {
        (Some(a), Some(b)) => a < b,
        _ => false,
    }
}

type AgyVersionCache = Mutex<HashMap<PathBuf, (u64, Option<String>)>>;

fn cached_agy_version(
    path: &Path,
    env: &HashMap<String, String>,
    workspace_roots: &[PathBuf],
) -> Option<String> {
    static CACHE: OnceLock<AgyVersionCache> = OnceLock::new();
    let mtime = fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())?;
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((cached_mtime, version)) = cache.lock().get(path)
        && *cached_mtime == mtime
    {
        return version.clone();
    }
    let version = probe_agy_version(path, env, workspace_roots);
    if version.is_some() {
        cache
            .lock()
            .insert(path.to_owned(), (mtime, version.clone()));
    }
    version
}

/// Runs `agy --version` with a minimal environment (no inherited API keys or tokens) and kills
/// the probe if it outlives ANTIGRAVITY_VERSION_PROBE_TIMEOUT.
fn probe_agy_version(
    path: &Path,
    env: &HashMap<String, String>,
    workspace_roots: &[PathBuf],
) -> Option<String> {
    use std::io::Read as _;

    let mut command = std::process::Command::new(path);
    command
        .arg("--version")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    for key in [
        "HOME",
        "USERPROFILE",
        "SystemRoot",
        "SYSTEMROOT",
        "TMPDIR",
        "TEMP",
        "TMP",
        "LANG",
        "PATHEXT",
        "LOCALAPPDATA",
        "APPDATA",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    if let Some(value) = env.get("PATH").or_else(|| env.get("Path")) {
        command.env("PATH", probe_search_path(value, workspace_roots));
    }
    // Not where the server runs, which may be a workspace.
    if let Some(dir) = path.parent() {
        command.current_dir(dir);
    }
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let mut stderr = child.stderr.take()?;
    let stdout_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.by_ref().take(64 * 1024).read_to_end(&mut buf);
        buf
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.by_ref().take(64 * 1024).read_to_end(&mut buf);
        buf
    });
    let deadline = std::time::Instant::now() + ANTIGRAVITY_VERSION_PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    parse_version(&format!(
        "{}\n{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    ))
}

/// Finds a compatible agy (>= ANTIGRAVITY_MIN_ACP_VERSION) without ever executing an
/// incompatible one.
pub fn discover_system_antigravity_acp(
    env: &HashMap<String, String>,
    workspace_roots: &[PathBuf],
) -> Option<SystemAntigravityRuntime> {
    for candidate in host_path_candidates(env, workspace_roots) {
        let Some(version) = cached_agy_version(&candidate, env, workspace_roots) else {
            continue;
        };
        if version_is_older(&version, ANTIGRAVITY_MIN_ACP_VERSION) {
            continue;
        }
        return Some(SystemAntigravityRuntime {
            command: candidate,
            version,
        });
    }
    None
}

pub async fn update_managed_antigravity_acp(
    cowork_home: &Path,
    env: &HashMap<String, String>,
    force: bool,
    opts: &AntigravityAcpInstallOptions,
) -> Result<ManagedRuntimeInstallStatus, String> {
    let release = resolve_requested_release(cowork_home, env, opts).await?;
    // Avoid silently downgrading a newer managed runtime unless the caller requested a force
    // reinstall or set COWORK_ANTIGRAVITY_ACP_VERSION explicitly.
    if !force && requested_version_override(env).is_none() {
        let target = opts.resolved_target()?;
        if let Some((command, Some(installed))) = resolve_installed_managed_command(
            cowork_home,
            ANTIGRAVITY_RUNTIME_DIR,
            &release.version,
            &target,
            ANTIGRAVITY_EXE_BASENAME,
        ) && version_is_older(&release.version, &installed)
        {
            let command = command.to_string_lossy().into_owned();
            return Ok(ManagedRuntimeInstallStatus {
                available: true,
                source: "managed".to_owned(),
                command: Some(command.clone()),
                args: Some(Vec::new()),
                version: Some(installed.clone()),
                pinned_version: Some(release.version.clone()),
                pin_matches_current: Some(false),
                managed_path: Some(command),
                message: format!(
                    "Keeping Cowork-managed Antigravity ACP runtime {installed}; it is newer than the latest published release ({}).",
                    release.version
                ),
            });
        }
    }
    let installed =
        install_antigravity_acp_release(cowork_home, &release.version, Some(&release), force, opts)
            .await?;
    let command = installed.command.to_string_lossy().into_owned();
    Ok(ManagedRuntimeInstallStatus {
        available: true,
        source: "managed".to_owned(),
        command: Some(command.clone()),
        args: Some(Vec::new()),
        version: Some(installed.version.clone()),
        pinned_version: Some(release.version.clone()),
        pin_matches_current: Some(true),
        managed_path: Some(command),
        message: format!(
            "Installed Cowork-managed Antigravity ACP runtime {}.",
            installed.version
        ),
    })
}

pub async fn install_antigravity_acp(
    cowork_home: &Path,
    version: &str,
    force: bool,
    opts: &AntigravityAcpInstallOptions,
) -> Result<InstalledManagedBinary, String> {
    install_antigravity_acp_release(cowork_home, version, None, force, opts).await
}

async fn install_antigravity_acp_release(
    cowork_home: &Path,
    version: &str,
    resolved: Option<&AntigravityAcpRelease>,
    force: bool,
    opts: &AntigravityAcpInstallOptions,
) -> Result<InstalledManagedBinary, String> {
    let version = version.trim();
    if version.is_empty()
        || version.contains('/')
        || version.contains('\\')
        || version.contains("..")
    {
        return Err(format!("Invalid Antigravity ACP version: {version}"));
    }
    let target = opts.resolved_target()?;
    let platform_key = antigravity_platform_key(&target)?;
    let (download_timeout, max_download_bytes) = validate_download_limits(
        ANTIGRAVITY_DISPLAY_NAME,
        opts.download_timeout,
        opts.max_download_bytes,
    )?;

    let key = format!(
        "antigravity-acp-{}-{}-{}-{version}",
        cowork_home.display(),
        target.platform,
        target.arch
    );
    let gate = in_flight_install_lock(&key);
    let _in_flight = gate.lock().await;

    let existing = managed_executable_path(
        cowork_home,
        ANTIGRAVITY_RUNTIME_DIR,
        version,
        &target,
        ANTIGRAVITY_EXE_BASENAME,
    );
    if existing.is_file() && !force {
        return promote_existing_managed_runtime(
            cowork_home,
            ANTIGRAVITY_RUNTIME_DIR,
            version,
            &target,
            ANTIGRAVITY_EXE_BASENAME,
            ANTIGRAVITY_DISPLAY_NAME,
        )
        .await;
    }

    let release = match resolved.filter(|release| release.version == version) {
        Some(release) => release.clone(),
        None => match read_cached_release(cowork_home, platform_key, opts)
            .filter(|release| release.version == version)
        {
            Some(release) => release,
            None => {
                let release = resolve_antigravity_acp_release(cowork_home, opts).await?;
                if release.version != version {
                    let source_label = if opts.uses_official_source() {
                        "official"
                    } else {
                        "configured"
                    };
                    return Err(format!(
                        "Antigravity ACP {version} is not the release advertised by the {source_label} manifest ({}).",
                        release.version
                    ));
                }
                release
            }
        },
    };
    validate_antigravity_url(&opts.manifest_base_url, true).ok_or_else(|| {
        "Antigravity ACP manifest base URL must use https:// (or loopback http://) without userinfo."
            .to_owned()
    })?;
    let allow_loopback_http = opts.allows_insecure_http();
    validate_release_for_source(&release, opts.uses_official_source(), allow_loopback_http)?;

    let client = if opts.uses_official_source() {
        build_install_http_client_with_redirect(ANTIGRAVITY_DISPLAY_NAME, |next| {
            antigravity_download_url_is_allowlisted(next.as_str())
        })?
    } else {
        let release_is_loopback = validate_antigravity_url(&release.url, allow_loopback_http)
            .is_some_and(|parsed| is_strict_loopback_url(&parsed));
        build_custom_antigravity_http_client(allow_loopback_http, release_is_loopback)?
    };
    let staging_root = managed_runtime_root(cowork_home, ANTIGRAVITY_RUNTIME_DIR).join(".staging");
    fs::create_dir_all(&staging_root)
        .map_err(|e| format!("Failed to create {}: {e}", staging_root.display()))?;
    let temp_root = staging_root.join(Uuid::new_v4().to_string());
    fs::create_dir_all(&temp_root)
        .map_err(|e| format!("Failed to create {}: {e}", temp_root.display()))?;

    let is_tar_gz = release.url.ends_with(".tar.gz") || !target.is_windows();
    let downloaded_path = temp_root.join(if is_tar_gz {
        format!("antigravity-{platform_key}.tar.gz")
    } else {
        format!("antigravity-{platform_key}.exe")
    });

    let result = async {
        download_and_verify(
            &client,
            &release.url,
            ANTIGRAVITY_USER_AGENT,
            ANTIGRAVITY_DISPLAY_NAME,
            &downloaded_path,
            ChecksumAlgorithm::Sha512,
            &release.sha512,
            download_timeout,
            max_download_bytes,
        )
        .await?;

        let staged_exe = if is_tar_gz {
            let extracted = temp_root.join("extracted-antigravity");
            let archive = downloaded_path.clone();
            let out = extracted.clone();
            let found = tokio::task::spawn_blocking(move || {
                extract_executable_from_tar_gz(
                    &archive,
                    &["antigravity", "agy"],
                    &out,
                    ANTIGRAVITY_DISPLAY_NAME,
                    max_download_bytes,
                )
            })
            .await
            .map_err(|e| format!("Failed to extract Antigravity ACP archive: {e}"))??;
            if !found {
                return Err(
                    "Unable to find antigravity or agy executable inside Antigravity ACP archive."
                        .to_owned(),
                );
            }
            extracted
        } else {
            downloaded_path.clone()
        };

        atomic_promote_managed_runtime(
            cowork_home,
            ANTIGRAVITY_RUNTIME_DIR,
            version,
            &target,
            &staged_exe,
            ANTIGRAVITY_EXE_BASENAME,
            ANTIGRAVITY_DISPLAY_NAME,
        )
        .await
    }
    .await;

    let _ = fs::remove_dir_all(&temp_root);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_supported_target_has_a_platform_key() {
        for (platform, arch, musl) in [
            ("darwin", "arm64", false),
            ("darwin", "x64", false),
            ("linux", "x64", false),
            ("linux", "arm64", false),
            ("linux", "x64", true),
            ("linux", "arm64", true),
            ("win32", "x64", false),
            ("win32", "arm64", false),
        ] {
            let target = ManagedRuntimeTarget::new(platform, arch, musl).unwrap();
            assert!(antigravity_platform_key(&target).is_ok());
        }
    }

    #[test]
    fn version_comparison_is_conservative() {
        assert!(version_is_older("1.5.14", "1.5.19"));
        assert!(version_is_older("1.5.9", "1.5.14"));
        assert!(version_is_older("1.4.0", "1.5.0"));
        assert!(!version_is_older("1.5.19", "1.5.19"));
        assert!(!version_is_older("1.5.20", "1.5.19"));
        assert!(!version_is_older("unknown", "1.5.19"));
        assert_eq!(
            parse_version("agy version 1.5.18").as_deref(),
            Some("1.5.18")
        );
        assert_eq!(
            parse_version("v1.5.19-4821414830800896").as_deref(),
            Some("1.5.19")
        );
    }

    #[test]
    fn download_url_allowlist_only_accepts_google_release_hosts() {
        assert!(antigravity_download_url_is_allowlisted(
            "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.19/darwin-arm/cli_mac_arm64.tar.gz"
        ));
        assert!(antigravity_download_url_is_allowlisted(
            "https://dl.google.com/antigravity/cli.tar.gz"
        ));
        for rejected in [
            "http://storage.googleapis.com/antigravity-public/cli.tar.gz",
            "https://storage.googleapis.com.evil.example/cli.tar.gz",
            "https://user@storage.googleapis.com/cli.tar.gz",
            "https://evil.example/cli.tar.gz",
            "https://127.0.0.1/cli.tar.gz",
            "not a url",
        ] {
            assert!(
                !antigravity_download_url_is_allowlisted(rejected),
                "{rejected} must be rejected"
            );
        }
    }

    #[test]
    fn manifest_redirect_allowlist_permits_official_origin_and_google_release_hosts_only() {
        for allowed in [
            "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/v2/manifests/darwin_arm64.json",
            "https://storage.googleapis.com/antigravity-public/manifests/darwin_arm64.json",
            "https://dl.google.com/antigravity/manifest.json",
        ] {
            let parsed = url::Url::parse(allowed).unwrap();
            assert!(
                antigravity_manifest_redirect_is_allowlisted(&parsed),
                "{allowed} must be allowed"
            );
        }
        for rejected in [
            "http://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/darwin_arm64.json",
            "https://user@antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/darwin_arm64.json",
            "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app:8443/manifests/darwin_arm64.json",
            "https://evil.example/manifest.json",
            "https://other-service.us-central1.run.app/manifest.json",
        ] {
            let parsed = url::Url::parse(rejected).unwrap();
            assert!(
                !antigravity_manifest_redirect_is_allowlisted(&parsed),
                "{rejected} must be rejected"
            );
        }
    }

    fn official_opts() -> AntigravityAcpInstallOptions {
        let opts = AntigravityAcpInstallOptions::from_env(&HashMap::new());
        assert!(opts.uses_official_source());
        opts
    }

    #[test]
    fn official_source_has_no_pinned_version_before_manifest_is_cached() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cowork_home = tmp.path().join(".cowork");
        let opts = official_opts();
        let managed_env = HashMap::from([(
            ANTIGRAVITY_RUNTIME_MODE_ENV.to_owned(),
            "managed".to_owned(),
        )]);

        assert!(antigravity_manifest_is_stale(&cowork_home, &opts));
        assert!(cached_antigravity_latest_version(&cowork_home, &HashMap::new()).is_none());
        let status = resolve_antigravity_acp_status(&cowork_home, &managed_env, &[]);
        assert!(status.pinned_version.is_none());
        assert!(
            status.message.contains("the latest release"),
            "{}",
            status.message
        );

        // "latest" in COWORK_ANTIGRAVITY_ACP_VERSION is not treated as a pinned version.
        let latest_env = HashMap::from([(ANTIGRAVITY_VERSION_ENV.to_owned(), "latest".to_owned())]);
        assert!(!antigravity_version_pinned(&latest_env));
        assert!(cached_antigravity_latest_version(&cowork_home, &latest_env).is_none());
    }

    #[test]
    fn official_source_reads_valid_google_cache_and_rejects_other_hosts() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cowork_home = tmp.path().join(".cowork");
        let opts = official_opts();
        let platform_key = antigravity_platform_key(&ManagedRuntimeTarget::host().unwrap())
            .unwrap()
            .to_owned();

        // A cached entry from a non-Google host is ignored by the official source.
        write_cached_release(
            &cowork_home,
            &platform_key,
            &AntigravityAcpRelease {
                version: "9.9.9".to_owned(),
                url: "https://evil.example/agy.tar.gz".to_owned(),
                sha512: "a".repeat(128),
                fetched_at: Some(now_epoch_secs()),
            },
        )
        .unwrap();
        assert!(antigravity_manifest_is_stale(&cowork_home, &opts));
        assert!(cached_antigravity_latest_version(&cowork_home, &HashMap::new()).is_none());

        // Plain HTTP from a local test mirror is also ignored by the official source.
        write_cached_release(
            &cowork_home,
            &platform_key,
            &AntigravityAcpRelease {
                version: "1.5.19".to_owned(),
                url: "http://127.0.0.1:8080/agy.tar.gz".to_owned(),
                sha512: "a".repeat(128),
                fetched_at: Some(now_epoch_secs()),
            },
        )
        .unwrap();
        assert!(cached_antigravity_latest_version(&cowork_home, &HashMap::new()).is_none());

        // A fresh cached entry on an allowlisted Google HTTPS host is accepted.
        write_cached_release(
            &cowork_home,
            &platform_key,
            &AntigravityAcpRelease {
                version: "1.5.32".to_owned(),
                url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.32-1/darwin-arm/cli_mac_arm64.tar.gz".to_owned(),
                sha512: "a".repeat(128),
                fetched_at: Some(now_epoch_secs()),
            },
        )
        .unwrap();
        assert!(!antigravity_manifest_is_stale(&cowork_home, &opts));
        assert_eq!(
            cached_antigravity_latest_version(&cowork_home, &HashMap::new()).as_deref(),
            Some("1.5.32")
        );

        // Expired cache is marked stale so the next turn refreshes it.
        write_cached_release(
            &cowork_home,
            &platform_key,
            &AntigravityAcpRelease {
                version: "1.5.32".to_owned(),
                url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.32-1/darwin-arm/cli_mac_arm64.tar.gz".to_owned(),
                sha512: "a".repeat(128),
                fetched_at: Some(0),
            },
        )
        .unwrap();
        assert!(antigravity_manifest_is_stale(&cowork_home, &opts));
    }

    #[tokio::test]
    async fn update_follows_latest_manifest_and_keeps_newer_install_unless_forced() {
        use axum::Router;
        use axum::routing::get;
        use sha2::{Digest, Sha512};

        let target = ManagedRuntimeTarget::host().unwrap();
        let platform_key = antigravity_platform_key(&target).unwrap().to_owned();
        let archive = if target.is_windows() {
            b"fake-agy-exe".to_vec()
        } else {
            let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
                Vec::new(),
                flate2::Compression::default(),
            ));
            let body = b"#!/bin/sh\necho 1.5.32\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "antigravity", &body[..])
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap()
        };
        let archive_sha = data_encoding::HEXLOWER.encode(&Sha512::digest(&archive));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let artifact_url = format!("{base}/artifacts/antigravity");
        let manifest_body = json!({
            "version": "1.5.32",
            "url": artifact_url,
            "sha512": archive_sha,
        })
        .to_string();
        let app = Router::new()
            .route(
                &format!("/manifests/{platform_key}.json"),
                get(move || {
                    let body = manifest_body.clone();
                    async move { body }
                }),
            )
            .route(
                "/artifacts/antigravity",
                get(move || {
                    let body = archive.clone();
                    async move { body }
                }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::TempDir::new().unwrap();
        let cowork_home = tmp.path().join(".cowork");
        let opts = AntigravityAcpInstallOptions {
            manifest_base_url: base,
            target: Some(target.clone()),
            download_timeout: None,
            max_download_bytes: None,
        };
        let current = managed_current_path(
            &cowork_home,
            ANTIGRAVITY_RUNTIME_DIR,
            &target,
            ANTIGRAVITY_EXE_BASENAME,
        );
        fs::create_dir_all(current.parent().unwrap()).unwrap();
        fs::write(&current, b"newer-agy").unwrap();
        fs::write(
            crate::managed_runtime::version_file_path(&current),
            "99.0.0\n",
        )
        .unwrap();

        // Non-forced update keeps a newer managed install without downgrading.
        let kept = update_managed_antigravity_acp(&cowork_home, &HashMap::new(), false, &opts)
            .await
            .unwrap();
        assert_eq!(kept.version.as_deref(), Some("99.0.0"));
        assert_eq!(kept.pinned_version.as_deref(), Some("1.5.32"));
        assert_eq!(fs::read(&current).unwrap(), b"newer-agy");

        // Forced update installs the latest release published by the manifest.
        let updated = update_managed_antigravity_acp(&cowork_home, &HashMap::new(), true, &opts)
            .await
            .unwrap();
        assert_eq!(updated.version.as_deref(), Some("1.5.32"));
        assert_eq!(updated.pinned_version.as_deref(), Some("1.5.32"));

        // Explicit version override missing from manifest and cache fails clearly.
        let env = HashMap::from([(ANTIGRAVITY_VERSION_ENV.to_owned(), "1.5.10".to_owned())]);
        let err = resolve_requested_release(&cowork_home, &env, &opts)
            .await
            .expect_err("unavailable version override must fail");
        assert!(err.contains("1.5.10") && err.contains("1.5.32"), "{err}");

        server.abort();
    }

    #[test]
    fn official_source_keeps_the_download_host_allowlist() {
        let release = AntigravityAcpRelease {
            version: "1.5.32".to_owned(),
            url: "https://evil.example/agy.tar.gz".to_owned(),
            sha512: "a".repeat(128),
            fetched_at: None,
        };
        let err = validate_release_for_source(&release, true, false)
            .expect_err("non-Google host must be refused");
        assert!(err.contains("outside Google's release hosts"), "{err}");
        let err = validate_release_for_source(
            &AntigravityAcpRelease {
                url: "http://storage.googleapis.com/agy.tar.gz".to_owned(),
                ..release
            },
            true,
            false,
        )
        .expect_err("plain HTTP must be refused for the official source");
        assert!(err.contains("invalid download URL"), "{err}");
    }

    #[test]
    fn prepare_gemini_dir_pins_model_provider() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cowork_home = tmp.path().join(".cowork");
        let dir = prepare_antigravity_gemini_dir(&cowork_home, true).unwrap();
        let settings = fs::read_to_string(dir.join("antigravity-cli/settings.json")).unwrap();
        let parsed: Value = serde_json::from_str(&settings).unwrap();
        assert_eq!(parsed["modelProvider"], json!("gemini"));

        prepare_antigravity_gemini_dir(&cowork_home, false).unwrap();
        let settings = fs::read_to_string(dir.join("antigravity-cli/settings.json")).unwrap();
        let parsed: Value = serde_json::from_str(&settings).unwrap();
        assert!(parsed.get("modelProvider").is_none());
    }

    #[test]
    fn custom_source_url_validation_restricts_http_to_loopback_and_rejects_userinfo() {
        let opts_for = |base: &str| AntigravityAcpInstallOptions {
            manifest_base_url: base.to_owned(),
            target: None,
            download_timeout: None,
            max_download_bytes: None,
        };
        let release_for = |url: &str| AntigravityAcpRelease {
            version: "1.5.32".to_owned(),
            url: url.to_owned(),
            sha512: "a".repeat(128),
            fetched_at: Some(now_epoch_secs()),
        };

        // HTTPS manifest allows HTTPS release URLs only (never plain HTTP or userinfo).
        let https_opts = opts_for("https://mirror.example");
        assert!(validate_antigravity_url(&https_opts.manifest_base_url, true).is_some());
        assert!(!https_opts.allows_insecure_http());
        assert!(
            validate_release_for_source(
                &release_for("https://mirror.example/agy.tar.gz"),
                false,
                https_opts.allows_insecure_http()
            )
            .is_ok()
        );
        for rejected in [
            "http://127.0.0.1:8080/agy.tar.gz",
            "http://localhost:8080/agy.tar.gz",
            "http://mirror.example/agy.tar.gz",
            "https://user:pass@mirror.example/agy.tar.gz",
            "https://user@mirror.example/agy.tar.gz",
            "ftp://mirror.example/agy.tar.gz",
        ] {
            assert!(
                validate_release_for_source(
                    &release_for(rejected),
                    false,
                    https_opts.allows_insecure_http()
                )
                .is_err(),
                "{rejected} must be rejected for HTTPS manifest"
            );
        }

        // Strict loopback HTTP manifest permits strict loopback HTTP (and HTTPS) release URLs,
        // never non-loopback HTTP or userinfo.
        for base in [
            "http://127.0.0.1:8080",
            "http://localhost:8080",
            "http://LOCALHOST:8080",
            "http://[::1]:8080",
        ] {
            let opts = opts_for(base);
            assert!(validate_antigravity_url(base, true).is_some(), "{base}");
            assert!(opts.allows_insecure_http(), "{base}");
            for allowed in [
                "http://127.0.0.1:9000/agy.tar.gz",
                "http://localhost:9000/agy.tar.gz",
                "http://[::1]:9000/agy.tar.gz",
                "https://mirror.example/agy.tar.gz",
            ] {
                assert!(
                    validate_release_for_source(
                        &release_for(allowed),
                        false,
                        opts.allows_insecure_http()
                    )
                    .is_ok(),
                    "{allowed} must be allowed for {base}"
                );
            }
            for rejected in [
                "http://mirror.example/agy.tar.gz",
                "http://127.0.0.2:9000/agy.tar.gz",
                "http://169.254.169.254/agy.tar.gz",
                "http://user@127.0.0.1:9000/agy.tar.gz",
                "http://user:pass@localhost:9000/agy.tar.gz",
                "ftp://127.0.0.1:9000/agy.tar.gz",
            ] {
                assert!(
                    validate_release_for_source(
                        &release_for(rejected),
                        false,
                        opts.allows_insecure_http()
                    )
                    .is_err(),
                    "{rejected} must be rejected for {base}"
                );
            }
        }

        // Non-loopback HTTP, userinfo, and invalid manifest base URLs are rejected.
        for bad_base in [
            "http://mirror.example",
            "http://127.0.0.2:8080",
            "http://localhost.evil.example:8080",
            "http://user@127.0.0.1:8080",
            "https://user:pass@mirror.example",
            "ftp://mirror.example",
            "not-a-url",
        ] {
            let opts = opts_for(bad_base);
            assert!(
                validate_antigravity_url(bad_base, true).is_none(),
                "{bad_base} must be rejected"
            );
            assert!(!opts.allows_insecure_http(), "{bad_base}");
        }

        // Invalid manifest base URLs do not read stale cached releases either.
        let tmp = tempfile::TempDir::new().unwrap();
        let cowork_home = tmp.path().join(".cowork");
        write_cached_release(
            &cowork_home,
            "linux_amd64",
            &release_for("https://mirror.example/agy.tar.gz"),
        )
        .unwrap();
        assert!(read_cached_release(&cowork_home, "linux_amd64", &https_opts).is_some());
        assert!(
            read_cached_release(
                &cowork_home,
                "linux_amd64",
                &opts_for("http://mirror.example")
            )
            .is_none()
        );
    }
}

#[cfg(test)]
mod blood_interop_tests;
