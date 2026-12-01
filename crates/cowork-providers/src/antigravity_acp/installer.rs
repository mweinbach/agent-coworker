//! Antigravity ACP runtime resolution, installation, and isolation ("antigravity-acp").
//!
//! Cowork prefers a compatible "agy" already installed on the machine (>= 1.5.0, the first
//! release with "agy acp") and falls back to a Cowork-managed copy. Managed installs from the
//! official source use the release pinned in this file ([`ANTIGRAVITY_PINNED_VERSION`] plus a
//! per-platform archive URL and SHA-512): no live manifest is consulted, because a response that
//! supplies both the archive URL and its digest authenticates nothing. The archive is downloaded
//! from Google's release hosts, checked against the embedded digest BEFORE
//! extraction/promotion/execution, promoted atomically into ~/.cowork/antigravity-acp, and all
//! runtime auth/config state is isolated under ~/.cowork/auth/antigravity-acp/gemini.
//!
//! An operator-set COWORK_ANTIGRAVITY_MANIFEST_BASE_URL (process environment only, the same trust
//! level as COWORK_ANTIGRAVITY_ACP_BIN) switches to that updater-style manifest
//! ({manifest_base_url}/manifests/{platform}.json) as the source of version, url, and sha512.
//!
//! Auth is API-key or ADC only. Google's Antigravity Additional Terms section 6 treats
//! third-party harnesses that access the service with Antigravity OAuth as a breach, so Cowork
//! never selects oauth-personal / oauth-business and never lets agy fall back to a cached
//! account login.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cowork_config::{ensure_private_dir_sync, harden_private_file_sync};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::credential_proxy::merge_loopback_no_proxy;
use crate::managed_runtime::{
    ChecksumAlgorithm, DEFAULT_MAX_METADATA_BYTES, DEFAULT_METADATA_TIMEOUT,
    InstalledManagedBinary, ManagedRuntimeInstallStatus, ManagedRuntimeTarget,
    atomic_promote_managed_runtime, build_install_http_client, build_isolated_runtime_env,
    download_and_verify, extract_executable_from_tar_gz, fetch_bounded_bytes,
    in_flight_install_lock, managed_current_path, managed_executable_path, managed_runtime_root,
    promote_existing_managed_runtime, resolve_installed_managed_command,
    resolve_managed_runtime_status, validate_download_limits,
};

/// Minimum Antigravity CLI release that ships the "agy acp" server (1.5.0 changelog).
pub const ANTIGRAVITY_MIN_ACP_VERSION: &str = "1.5.0";

/// Antigravity CLI release this build of Cowork installs from the official source.
///
/// The version, archive URLs, and SHA-512 digests are reviewed and committed with the source;
/// the live updater manifest is never trusted for the official source. To bump the pin:
/// 1. Read `{DEFAULT_ANTIGRAVITY_MANIFEST_BASE_URL}/manifests/<platform_key>.json` for every
///    platform key in `ANTIGRAVITY_PINNED_ARTIFACTS`.
/// 2. Review them: every platform reports the same version, and every URL is a version-specific
///    `https://storage.googleapis.com/antigravity-public/antigravity-cli/<version>-<build>/...`
///    archive.
/// 3. Update this version and every URL and digest together in one change. The unit tests check
///    that the table covers every platform key and that each entry is well formed.
pub const ANTIGRAVITY_PINNED_VERSION: &str = "1.5.20";

/// One platform's archive of [`ANTIGRAVITY_PINNED_VERSION`].
#[derive(Debug, Clone, Copy)]
struct PinnedAntigravityArtifact {
    platform_key: &'static str,
    url: &'static str,
    sha512: &'static str,
}

/// Per-platform archives of [`ANTIGRAVITY_PINNED_VERSION`]; see that constant for how to bump.
const ANTIGRAVITY_PINNED_ARTIFACTS: &[PinnedAntigravityArtifact] = &[
    PinnedAntigravityArtifact {
        platform_key: "darwin_arm64",
        url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.20-6722198040346624/darwin-arm/cli_mac_arm64.tar.gz",
        sha512: "06e86a6cf6d7a23b81228675603bd7550bdb5d491d78fb01100dad8880b07e87435c40f636399bf3437ab377712d5d35f180041c7324b8a1c4860428e60779c0",
    },
    PinnedAntigravityArtifact {
        platform_key: "darwin_amd64",
        url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.20-6722198040346624/darwin-x64/cli_mac_x64.tar.gz",
        sha512: "3f273dbc3c672ca1b60e70eb817518cad09a382c5db4b418bb9d58ac2a791e0a07be4983a14a8f85ec008c64d2bdb620a7f2be55a6e763a3d69489bf7402472a",
    },
    PinnedAntigravityArtifact {
        platform_key: "linux_amd64",
        url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.20-6722198040346624/linux-x64/cli_linux_x64.tar.gz",
        sha512: "18f3e9fde2aa605762b1b0950915fa6675ec19c2fbc207119ef20b1e8ff02ff6a85e5c7b90e3db44004127dc32bd0b5da717284624d339b7c559a143a30f2f4c",
    },
    PinnedAntigravityArtifact {
        platform_key: "linux_arm64",
        url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.20-6722198040346624/linux-arm/cli_linux_arm64.tar.gz",
        sha512: "03b1ead36217ab57eb10ab7ddeb2957133da12011b8b579786419a35c51a94757a66240af2cbd0e6de20a29020f9c8447d46baf8e812330f3f351e247f3755df",
    },
    PinnedAntigravityArtifact {
        platform_key: "linux_amd64_musl",
        url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.20-6722198040346624/linux-x64-musl/cli_linux_x64_musl.tar.gz",
        sha512: "0d25dec7e1dc0cb27ad18bafcf9ed49a8989f6c5d2449e39f41ea68ec174aaeb841ca8d1164c7615a1fd390bd629f35963d27ff1f9008c31aef85052d4b69b33",
    },
    PinnedAntigravityArtifact {
        platform_key: "linux_arm64_musl",
        url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.20-6722198040346624/linux-arm-musl/cli_linux_arm64_musl.tar.gz",
        sha512: "f474818339e97175d43f31a543bd700f5614ca1b6dfae7794677ecbcd2ab355a2ac1baef9e4294e11f1af33dc219d0d83cd88738d36201c3b5e8ee25c520c645",
    },
    PinnedAntigravityArtifact {
        platform_key: "windows_amd64",
        url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.20-6722198040346624/windows-x64/cli_windows_x64.exe",
        sha512: "6211afaf34960ef8b25650297d160362e1cc3fdab13747f84da1c33f32869a44165666f3fdbf813dc11796fcb9bbe7f7c0eac43d1ccee535bce86b95d0ad3fc5",
    },
    PinnedAntigravityArtifact {
        platform_key: "windows_arm64",
        url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.20-6722198040346624/windows-arm/cli_windows_arm64.exe",
        sha512: "ad77171faa9b01395535d38fab0caaa2917bb7811fccb4babe91150a5c68e27653c6e99b1949c82d3fb03b7f6e736d24ceb471c03e12f9623c5452fbf32b9b3c",
    },
];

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

    /// True for the built-in official source, which installs only the release pinned in this
    /// build. False when COWORK_ANTIGRAVITY_MANIFEST_BASE_URL names another manifest base.
    pub fn uses_official_source(&self) -> bool {
        self.manifest_base_url.trim().trim_end_matches('/') == DEFAULT_ANTIGRAVITY_MANIFEST_BASE_URL
    }

    fn release_source(&self) -> Result<ReleaseSource, String> {
        if !self.uses_official_source() {
            return Ok(ReleaseSource::Manifest);
        }
        let platform_key = antigravity_platform_key(&self.resolved_target()?)?;
        Ok(ReleaseSource::Pinned {
            release: pinned_antigravity_release(platform_key)?,
            enforce_download_allowlist: true,
        })
    }
}

/// Where one resolve/install/update call takes its release from.
#[derive(Debug, Clone)]
enum ReleaseSource {
    /// Official source: the release embedded in this build. No manifest request is made, and the
    /// on-disk manifest cache (written from unauthenticated responses) is neither read nor written.
    Pinned {
        release: AntigravityAcpRelease,
        /// Always true in production (`AntigravityAcpInstallOptions::release_source`); only unit
        /// tests that serve the archive from loopback build a source with it off.
        enforce_download_allowlist: bool,
    },
    /// Operator-supplied COWORK_ANTIGRAVITY_MANIFEST_BASE_URL: that manifest (and its cache)
    /// supplies version, URL, and digest.
    Manifest,
}

fn pinned_antigravity_release(platform_key: &str) -> Result<AntigravityAcpRelease, String> {
    let artifact = ANTIGRAVITY_PINNED_ARTIFACTS
        .iter()
        .find(|artifact| artifact.platform_key == platform_key)
        .ok_or_else(|| {
            format!("This build of Cowork pins no Antigravity CLI release for {platform_key}.")
        })?;
    Ok(AntigravityAcpRelease {
        version: ANTIGRAVITY_PINNED_VERSION.to_owned(),
        url: artifact.url.to_owned(),
        sha512: artifact.sha512.to_owned(),
        fetched_at: None,
    })
}

/// Refusal for any managed version other than the pin when installing from the official source.
fn unpinned_version_error(version: &str) -> String {
    format!(
        "Antigravity CLI {version} cannot be installed: this build of Cowork installs only the Antigravity CLI release it pins ({ANTIGRAVITY_PINNED_VERSION}). Unset {ANTIGRAVITY_VERSION_ENV} to use that release, or install the Antigravity CLI yourself (https://antigravity.google/cli/install.sh); Cowork uses a compatible installed agy unless {ANTIGRAVITY_RUNTIME_MODE_ENV}=managed."
    )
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

fn read_cached_release(cowork_home: &Path, platform_key: &str) -> Option<AntigravityAcpRelease> {
    let raw = fs::read_to_string(manifest_cache_path(cowork_home, platform_key)).ok()?;
    let release: AntigravityAcpRelease = serde_json::from_str(&raw).ok()?;
    // The cache only ever holds releases that were validated when fetched, and test fixtures use
    // loopback HTTP, so trust the cached shape here.
    validate_release(&release, true).ok()?;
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

fn manifest_cache_is_fresh(cowork_home: &Path, platform_key: &str) -> bool {
    read_cached_release(cowork_home, platform_key)
        .and_then(|r| r.fetched_at)
        .is_some_and(|at| now_epoch_secs().saturating_sub(at) < ANTIGRAVITY_MANIFEST_TTL.as_secs())
}

/// Whether the cached release manifest is missing or older than the refresh window. Never true for
/// the official source, whose release is pinned in this build rather than fetched.
pub fn antigravity_manifest_is_stale(
    cowork_home: &Path,
    opts: &AntigravityAcpInstallOptions,
) -> bool {
    if opts.uses_official_source() {
        return false;
    }
    let Ok(target) = ManagedRuntimeTarget::host() else {
        return true;
    };
    let Ok(platform_key) = antigravity_platform_key(&target) else {
        return true;
    };
    !manifest_cache_is_fresh(cowork_home, platform_key)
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
    let https = release.url.starts_with("https://");
    let allowed_http = allow_insecure_http && release.url.starts_with("http://");
    if !(https || allowed_http) {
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

/// Latest release Cowork already knows about: the pinned release for the official source,
/// otherwise the env override, else the cached custom manifest.
pub fn cached_antigravity_latest_version(
    cowork_home: &Path,
    env: &HashMap<String, String>,
) -> Option<String> {
    if AntigravityAcpInstallOptions::from_env(env).uses_official_source() {
        // An override naming any other version is refused when it is installed.
        return Some(ANTIGRAVITY_PINNED_VERSION.to_owned());
    }
    if let Some(version) = requested_version_override(env) {
        return Some(version);
    }
    let target = ManagedRuntimeTarget::host().ok()?;
    let platform_key = antigravity_platform_key(&target).ok()?;
    read_cached_release(cowork_home, platform_key).map(|r| r.version)
}

/// The release to install on this machine: the pinned release for the official source (no
/// network), otherwise the custom manifest (falling back to its cached copy offline).
pub async fn resolve_antigravity_acp_release(
    cowork_home: &Path,
    opts: &AntigravityAcpInstallOptions,
) -> Result<AntigravityAcpRelease, String> {
    match opts.release_source()? {
        ReleaseSource::Pinned { release, .. } => Ok(release),
        ReleaseSource::Manifest => resolve_manifest_release(cowork_home, opts).await,
    }
}

async fn resolve_manifest_release(
    cowork_home: &Path,
    opts: &AntigravityAcpInstallOptions,
) -> Result<AntigravityAcpRelease, String> {
    let target = opts.resolved_target()?;
    let platform_key = antigravity_platform_key(&target)?;
    match fetch_antigravity_release(cowork_home, opts, platform_key).await {
        Ok(release) => Ok(release),
        Err(err) => match read_cached_release(cowork_home, platform_key) {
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
    let client = build_install_http_client(ANTIGRAVITY_DISPLAY_NAME)?;
    let manifest_url = format!(
        "{}/manifests/{platform_key}.json",
        opts.manifest_base_url.trim_end_matches('/')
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
    // Only an operator-supplied manifest base reaches this point (the official source is pinned),
    // so plain HTTP is accepted only when that base is itself plain HTTP (loopback/test mirrors).
    validate_release(&release, opts.manifest_base_url.starts_with("http://"))?;
    release.version = release.version.trim().to_owned();
    release.url = release.url.trim().to_owned();
    release.sha512 = release.sha512.trim().to_owned();
    release.fetched_at = Some(now_epoch_secs());
    write_cached_release(cowork_home, platform_key, &release)?;
    Ok(release)
}

/// Resolves the release to install, honouring an explicit version override: for the official
/// source only the pinned version is accepted; for a custom manifest, any version that manifest
/// (or its cached copy) still serves.
async fn resolve_requested_release(
    cowork_home: &Path,
    env: &HashMap<String, String>,
    opts: &AntigravityAcpInstallOptions,
    source: &ReleaseSource,
) -> Result<AntigravityAcpRelease, String> {
    if let ReleaseSource::Pinned { release, .. } = source {
        if let Some(requested) = requested_version_override(env)
            && requested != release.version
        {
            return Err(unpinned_version_error(&requested));
        }
        return Ok(release.clone());
    }
    let release = resolve_manifest_release(cowork_home, opts).await?;
    let Some(requested) = requested_version_override(env) else {
        return Ok(release);
    };
    if requested == release.version {
        return Ok(release);
    }
    let target = opts.resolved_target()?;
    let platform_key = antigravity_platform_key(&target)?;
    if let Some(cached) = read_cached_release(cowork_home, platform_key)
        && cached.version == requested
    {
        return Ok(cached);
    }
    Err(format!(
        "Antigravity ACP {requested} is no longer served by the configured manifest (latest is {}).",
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
fn path_is_within_any(path: &Path, roots: &[PathBuf]) -> bool {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    roots.iter().any(|root| {
        let root = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        resolved.starts_with(&root) || path.starts_with(&root)
    })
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

fn cached_agy_version(path: &Path) -> Option<String> {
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
    let version = probe_agy_version(path);
    cache
        .lock()
        .insert(path.to_owned(), (mtime, version.clone()));
    version
}

/// Runs `agy --version` with a minimal environment (no inherited API keys or tokens) and kills
/// the probe if it outlives ANTIGRAVITY_VERSION_PROBE_TIMEOUT.
fn probe_agy_version(path: &Path) -> Option<String> {
    use std::io::Read as _;

    let mut command = std::process::Command::new(path);
    command
        .arg("--version")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in [
        "PATH",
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
        let Some(version) = cached_agy_version(&candidate) else {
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
    let source = opts.release_source()?;
    update_managed_antigravity_acp_from(cowork_home, env, force, opts, &source).await
}

async fn update_managed_antigravity_acp_from(
    cowork_home: &Path,
    env: &HashMap<String, String>,
    force: bool,
    opts: &AntigravityAcpInstallOptions,
    source: &ReleaseSource,
) -> Result<ManagedRuntimeInstallStatus, String> {
    let release = resolve_requested_release(cowork_home, env, opts, source).await?;
    // Never downgrade to the pin: a managed runtime newer than it (left by an earlier build that
    // followed the live manifest) stays in place unless a version was requested explicitly.
    if matches!(source, ReleaseSource::Pinned { .. }) && requested_version_override(env).is_none() {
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
                    "Keeping Cowork-managed Antigravity ACP runtime {installed}; it is newer than the release this build pins ({}).",
                    release.version
                ),
            });
        }
    }
    let installed =
        install_antigravity_acp_from(cowork_home, &release.version, force, opts, source).await?;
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
    let source = opts.release_source()?;
    install_antigravity_acp_from(cowork_home, version, force, opts, &source).await
}

async fn install_antigravity_acp_from(
    cowork_home: &Path,
    version: &str,
    force: bool,
    opts: &AntigravityAcpInstallOptions,
    source: &ReleaseSource,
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

    // The official source installs only the embedded release, verified against the embedded
    // digest; decide that before touching disk or the network.
    let pinned_release = match source {
        ReleaseSource::Pinned {
            release,
            enforce_download_allowlist,
        } => {
            if release.version != version {
                return Err(unpinned_version_error(version));
            }
            if *enforce_download_allowlist && !antigravity_download_url_is_allowlisted(&release.url)
            {
                return Err(
                    "Pinned Antigravity CLI download URL is outside Google's release hosts."
                        .to_owned(),
                );
            }
            Some(release.clone())
        }
        ReleaseSource::Manifest => None,
    };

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

    let release = match pinned_release {
        Some(release) => release,
        None => match read_cached_release(cowork_home, platform_key)
            .filter(|release| release.version == version)
        {
            Some(release) => release,
            None => {
                let release = resolve_manifest_release(cowork_home, opts).await?;
                if release.version != version {
                    return Err(format!(
                        "Antigravity ACP {version} is not the release advertised by the configured manifest ({}).",
                        release.version
                    ));
                }
                release
            }
        },
    };

    let client = build_install_http_client(ANTIGRAVITY_DISPLAY_NAME)?;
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

    const ALL_TARGETS: [(&str, &str, bool); 8] = [
        ("darwin", "arm64", false),
        ("darwin", "x64", false),
        ("linux", "x64", false),
        ("linux", "arm64", false),
        ("linux", "x64", true),
        ("linux", "arm64", true),
        ("win32", "x64", false),
        ("win32", "arm64", false),
    ];

    #[test]
    fn pinned_release_covers_every_platform_key_with_well_formed_entries() {
        let mut keys = HashSet::new();
        for (platform, arch, musl) in ALL_TARGETS {
            let target = ManagedRuntimeTarget::new(platform, arch, musl).unwrap();
            let key = antigravity_platform_key(&target).unwrap();
            keys.insert(key);
            let release = pinned_antigravity_release(key)
                .unwrap_or_else(|e| panic!("no pinned artifact for {key}: {e}"));
            assert_eq!(release.version, ANTIGRAVITY_PINNED_VERSION);
            assert_eq!(release.sha512.len(), 128, "{key}");
            assert!(
                release
                    .sha512
                    .chars()
                    .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
                "{key} digest must be lowercase hex"
            );
            assert!(release.url.starts_with("https://"), "{key}");
            assert!(
                antigravity_download_url_is_allowlisted(&release.url),
                "{key} URL must be on the download allowlist"
            );
            assert!(
                release
                    .url
                    .contains(&format!("/{ANTIGRAVITY_PINNED_VERSION}-")),
                "{key} URL must name the pinned version"
            );
        }
        assert_eq!(keys.len(), ALL_TARGETS.len());
        assert_eq!(ANTIGRAVITY_PINNED_ARTIFACTS.len(), keys.len());
        let table_keys: HashSet<_> = ANTIGRAVITY_PINNED_ARTIFACTS
            .iter()
            .map(|a| a.platform_key)
            .collect();
        assert_eq!(table_keys, keys, "table keys must be unique and complete");
    }

    fn official_opts() -> AntigravityAcpInstallOptions {
        let opts = AntigravityAcpInstallOptions::from_env(&HashMap::new());
        assert!(opts.uses_official_source());
        opts
    }

    #[tokio::test]
    async fn official_source_accepts_only_the_pinned_version_override() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cowork_home = tmp.path().join(".cowork");
        let opts = official_opts();
        let source = opts.release_source().unwrap();

        let mut env = HashMap::new();
        env.insert(ANTIGRAVITY_VERSION_ENV.to_owned(), "1.5.19".to_owned());
        let err = resolve_requested_release(&cowork_home, &env, &opts, &source)
            .await
            .expect_err("a version other than the pin must be refused");
        assert!(
            err.contains("installs only") && err.contains(ANTIGRAVITY_PINNED_VERSION),
            "{err}"
        );
        // The public entry points refuse before any network request.
        let err = update_managed_antigravity_acp(&cowork_home, &env, false, &opts)
            .await
            .expect_err("update must refuse an unpinned version");
        assert!(err.contains("installs only"), "{err}");
        let err = install_antigravity_acp(&cowork_home, "1.5.19", false, &opts)
            .await
            .expect_err("install must refuse an unpinned version");
        assert!(err.contains("installs only"), "{err}");

        env.insert(
            ANTIGRAVITY_VERSION_ENV.to_owned(),
            ANTIGRAVITY_PINNED_VERSION.to_owned(),
        );
        let release = resolve_requested_release(&cowork_home, &env, &opts, &source)
            .await
            .expect("the pinned version is accepted");
        assert_eq!(release.version, ANTIGRAVITY_PINNED_VERSION);
    }

    #[tokio::test]
    async fn official_source_ignores_the_manifest_cache_and_never_goes_stale() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cowork_home = tmp.path().join(".cowork");
        let opts = official_opts();
        let platform_key = antigravity_platform_key(&ManagedRuntimeTarget::host().unwrap())
            .unwrap()
            .to_owned();
        // A cache written from an earlier, unauthenticated manifest response.
        write_cached_release(
            &cowork_home,
            &platform_key,
            &AntigravityAcpRelease {
                version: "9.9.9".to_owned(),
                url: "https://storage.googleapis.com/antigravity-public/evil.tar.gz".to_owned(),
                sha512: "a".repeat(128),
                fetched_at: Some(0),
            },
        )
        .unwrap();

        assert!(!antigravity_manifest_is_stale(&cowork_home, &opts));
        assert_eq!(
            cached_antigravity_latest_version(&cowork_home, &HashMap::new()).as_deref(),
            Some(ANTIGRAVITY_PINNED_VERSION)
        );
        let release = resolve_antigravity_acp_release(&cowork_home, &opts)
            .await
            .unwrap();
        assert_eq!(release, pinned_antigravity_release(&platform_key).unwrap());
        // Managed-only mode, so the status check never probes a system agy on this machine.
        let managed_env = HashMap::from([(
            ANTIGRAVITY_RUNTIME_MODE_ENV.to_owned(),
            "managed".to_owned(),
        )]);
        let status = resolve_antigravity_acp_status(&cowork_home, &managed_env, &[]);
        assert_eq!(
            status.pinned_version.as_deref(),
            Some(ANTIGRAVITY_PINNED_VERSION)
        );
    }

    #[tokio::test]
    async fn official_source_never_downgrades_a_newer_managed_runtime() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cowork_home = tmp.path().join(".cowork");
        let opts = official_opts();
        let target = ManagedRuntimeTarget::host().unwrap();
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

        // Returns before any download: the newer install is kept as is.
        let status = update_managed_antigravity_acp(&cowork_home, &HashMap::new(), true, &opts)
            .await
            .unwrap();
        assert_eq!(status.version.as_deref(), Some("99.0.0"));
        assert_eq!(
            status.pinned_version.as_deref(),
            Some(ANTIGRAVITY_PINNED_VERSION)
        );
        assert_eq!(fs::read(&current).unwrap(), b"newer-agy");
    }

    fn mock_archive(target: &ManagedRuntimeTarget, body: &[u8]) -> Vec<u8> {
        if target.is_windows() {
            return body.to_vec();
        }
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder
            .append_data(&mut header, "antigravity", body)
            .unwrap();
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn sha512_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha512};
        hex::encode(Sha512::digest(bytes))
    }

    /// The official source verifies against the embedded digest only. Both a live manifest and a
    /// cached manifest vouch for the tampered archive here, so falling back to either digest
    /// would let it install; the manifest must also never be requested.
    #[tokio::test]
    async fn official_source_refuses_archive_that_only_a_manifest_vouches_for() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        use axum::Router;
        use axum::routing::get;

        let target = ManagedRuntimeTarget::host().unwrap();
        let platform_key = antigravity_platform_key(&target).unwrap().to_owned();
        let good = mock_archive(&target, b"#!/bin/sh\necho genuine-agy\n");
        // A well-formed archive, so only the digest check can stop it.
        let tampered = mock_archive(&target, b"#!/bin/sh\necho attacker-agy\n");
        let tampered_sha = sha512_hex(&tampered);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let artifact_url = format!("{base}/artifacts/antigravity-archive");
        let manifest_hits = Arc::new(AtomicUsize::new(0));
        let serve_tampered = Arc::new(AtomicBool::new(true));
        let manifest_body = json!({
            "version": ANTIGRAVITY_PINNED_VERSION,
            "url": artifact_url,
            "sha512": tampered_sha,
        })
        .to_string();
        let hits = Arc::clone(&manifest_hits);
        let flag = Arc::clone(&serve_tampered);
        let (good_bytes, bad_bytes) = (good.clone(), tampered.clone());
        let app = Router::new()
            .route(
                &format!("/manifests/{platform_key}.json"),
                get(move || {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let body = manifest_body.clone();
                    async move { body }
                }),
            )
            .route(
                "/artifacts/antigravity-archive",
                get(move || {
                    let body = if flag.load(Ordering::SeqCst) {
                        bad_bytes.clone()
                    } else {
                        good_bytes.clone()
                    };
                    async move { body }
                }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::TempDir::new().unwrap();
        let cowork_home = tmp.path().join(".cowork");
        write_cached_release(
            &cowork_home,
            &platform_key,
            &AntigravityAcpRelease {
                version: ANTIGRAVITY_PINNED_VERSION.to_owned(),
                url: artifact_url.clone(),
                sha512: tampered_sha.clone(),
                fetched_at: Some(now_epoch_secs()),
            },
        )
        .unwrap();
        // Any manifest request would reach the mock, which vouches for the tampered archive.
        let opts = AntigravityAcpInstallOptions {
            manifest_base_url: base.clone(),
            target: Some(target.clone()),
            download_timeout: None,
            max_download_bytes: None,
        };
        // Official-source behavior with the archive served from loopback: same pinned version,
        // URL pointed at the mock, digest of the genuine archive.
        let source = ReleaseSource::Pinned {
            release: AntigravityAcpRelease {
                version: ANTIGRAVITY_PINNED_VERSION.to_owned(),
                url: artifact_url.clone(),
                sha512: sha512_hex(&good),
                fetched_at: None,
            },
            enforce_download_allowlist: false,
        };
        let env = HashMap::new();
        let pinned_exe = managed_executable_path(
            &cowork_home,
            ANTIGRAVITY_RUNTIME_DIR,
            ANTIGRAVITY_PINNED_VERSION,
            &target,
            ANTIGRAVITY_EXE_BASENAME,
        );
        let current = managed_current_path(
            &cowork_home,
            ANTIGRAVITY_RUNTIME_DIR,
            &target,
            ANTIGRAVITY_EXE_BASENAME,
        );

        let err = update_managed_antigravity_acp_from(&cowork_home, &env, false, &opts, &source)
            .await
            .expect_err("an archive that does not match the embedded digest must be refused");
        assert!(err.contains("SHA-512"), "unexpected error: {err}");
        assert!(!pinned_exe.exists(), "nothing may be promoted");
        assert!(!current.exists(), "nothing may be promoted");
        assert_eq!(manifest_hits.load(Ordering::SeqCst), 0);

        // The genuine archive installs at the pinned version, still without a manifest request.
        serve_tampered.store(false, Ordering::SeqCst);
        let status = update_managed_antigravity_acp_from(&cowork_home, &env, false, &opts, &source)
            .await
            .expect("archive matching the embedded digest installs");
        assert_eq!(status.version.as_deref(), Some(ANTIGRAVITY_PINNED_VERSION));
        assert!(pinned_exe.is_file());
        assert_eq!(manifest_hits.load(Ordering::SeqCst), 0);

        server.abort();
    }

    #[tokio::test]
    async fn official_source_keeps_the_download_host_allowlist() {
        let tmp = tempfile::TempDir::new().unwrap();
        let source = ReleaseSource::Pinned {
            release: AntigravityAcpRelease {
                version: ANTIGRAVITY_PINNED_VERSION.to_owned(),
                url: "https://evil.example/agy.tar.gz".to_owned(),
                sha512: "a".repeat(128),
                fetched_at: None,
            },
            enforce_download_allowlist: true,
        };
        let err = install_antigravity_acp_from(
            &tmp.path().join(".cowork"),
            ANTIGRAVITY_PINNED_VERSION,
            false,
            &official_opts(),
            &source,
        )
        .await
        .expect_err("non-Google host must be refused");
        assert!(err.contains("outside Google's release hosts"), "{err}");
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
}
