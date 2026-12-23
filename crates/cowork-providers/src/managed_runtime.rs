//! Generic Cowork-managed provider runtime plumbing.
//!
//! Shared by runtime-downloaded stdio providers (`codex-cli`, `claude-sdk`, `antigravity-acp`).
//! Every managed runtime obeys the same security and lifecycle invariants:
//!
//! 1. **Managed installs never search `PATH`**: only an explicit env override or the
//!    checksum-verified runtime under `~/.cowork/<runtime_dir>/{versions/<version>,current}/<platform>-<arch>/`
//!    is used for a managed install. Providers may resolve a system binary instead when the vendor
//!    ships a self-updating CLI and the provider documents that behavior (see `antigravity_acp`).
//! 2. **Verify before extract/promote/execute**: downloaded bytes are hashed (SHA-256 or SHA-512)
//!    against the repository-pinned checksum table while streaming under strict timeout and byte
//!    limits; mismatched or oversized downloads fail closed and delete partial files immediately.
//! 3. **Atomic locked promotion + single-flight**: concurrent installs serialize on an in-process
//!    mutex plus cross-process `with_file_lock`, stage into `.staging/<uuid>`, promote into
//!    `versions/<version>/` then `current/`, and prune old versions (keeping 3).
//! 4. **Authentication and process groups**: explicit credentials use a `0700` home under
//!    `~/.cowork/auth/<provider>`. Client sign-ins use the owning CLI's profile. Both modes
//!    strip inherited provider env vars and use a process group for descendant cleanup.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use cowork_config::sync::Mutex;
use cowork_config::{
    ConfigError, FileLockOptions, ensure_private_dir_sync, file_lock_root_for_cowork_home,
    with_file_lock,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use tokio::process::{Child, Command};
use uuid::Uuid;

pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_METADATA_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_MAX_METADATA_BYTES: u64 = 4 * 1024 * 1024;
/// How long a server may send nothing during a download.
pub(crate) const DOWNLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// All of a download. Claude Code has 380 MB, which take a while on a slow line.
pub const DEFAULT_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);
pub const DEFAULT_MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
const MANAGED_VERSIONS_TO_KEEP: usize = 3;

/// Checksum algorithm used to verify a repo-pinned managed runtime artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChecksumAlgorithm {
    Sha256,
    Sha512,
}

impl ChecksumAlgorithm {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sha256 => "SHA-256",
            Self::Sha512 => "SHA-512",
        }
    }
}

/// Platform/architecture target using Node-compatible identifiers (`darwin`/`linux`/`win32`,
/// `x64`/`arm64`) shared across all Cowork managed runtimes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedRuntimeTarget {
    pub platform: String,
    pub arch: String,
    pub is_musl: bool,
}

impl ManagedRuntimeTarget {
    pub fn host() -> Result<Self, String> {
        Self::new(
            cowork_sandbox::host_platform(),
            cowork_sandbox::host_arch(),
            detect_host_linux_musl(),
        )
    }

    pub fn new(platform: &str, arch: &str, is_musl: bool) -> Result<Self, String> {
        if !matches!(platform, "darwin" | "linux" | "win32") {
            return Err(format!("Unsupported managed runtime platform: {platform}"));
        }
        if !matches!(arch, "x64" | "arm64") {
            return Err(format!("Unsupported managed runtime architecture: {arch}"));
        }
        Ok(Self {
            platform: platform.to_owned(),
            arch: arch.to_owned(),
            is_musl: platform == "linux" && is_musl,
        })
    }

    pub fn is_windows(&self) -> bool {
        self.platform == "win32"
    }

    pub fn exe_suffix(&self) -> &'static str {
        if self.is_windows() { ".exe" } else { "" }
    }

    pub fn dir_name(&self) -> String {
        format!("{}-{}", self.platform, self.arch)
    }
}

fn detect_host_linux_musl() -> bool {
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    {
        true
    }
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    {
        Path::new("/etc/alpine-release").is_file()
            || std::fs::read_dir("/lib").ok().is_some_and(|mut entries| {
                entries.any(|e| {
                    e.ok()
                        .and_then(|de| de.file_name().into_string().ok())
                        .is_some_and(|name| name.starts_with("ld-musl-"))
                })
            })
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Canonical install status reported by `cowork/provider/runtime/{status,update}` (wire-identical
/// to `CodexInstallStatus` so desktop/mobile clients reuse one renderer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedRuntimeInstallStatus {
    pub available: bool,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin_matches_current: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub managed_path: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledManagedBinary {
    pub command: PathBuf,
    pub version: String,
}

/// `~/.cowork/<runtime_dir>`.
pub fn managed_runtime_root(cowork_home: &Path, runtime_dir: &str) -> PathBuf {
    cowork_home.join(runtime_dir)
}

/// `~/.cowork/<runtime_dir>/versions/<version>/<platform>-<arch>/<exe_basename>[.exe]`.
pub fn managed_executable_path(
    cowork_home: &Path,
    runtime_dir: &str,
    version: &str,
    target: &ManagedRuntimeTarget,
    exe_basename: &str,
) -> PathBuf {
    managed_runtime_root(cowork_home, runtime_dir)
        .join("versions")
        .join(version)
        .join(target.dir_name())
        .join(format!("{exe_basename}{}", target.exe_suffix()))
}

/// `~/.cowork/<runtime_dir>/current/<platform>-<arch>/<exe_basename>[.exe]`.
pub fn managed_current_path(
    cowork_home: &Path,
    runtime_dir: &str,
    target: &ManagedRuntimeTarget,
    exe_basename: &str,
) -> PathBuf {
    managed_runtime_root(cowork_home, runtime_dir)
        .join("current")
        .join(target.dir_name())
        .join(format!("{exe_basename}{}", target.exe_suffix()))
}

pub fn version_file_path(executable: &Path) -> PathBuf {
    let mut os = executable.as_os_str().to_os_string();
    os.push(".version");
    PathBuf::from(os)
}

pub fn read_managed_version_file(executable: &Path) -> Option<String> {
    std::fs::read_to_string(version_file_path(executable))
        .ok()
        .map(|raw| raw.trim().to_owned())
        .filter(|v| !v.is_empty())
}

/// Resolves an already-installed managed binary (pinned version first, else promoted `current`).
pub fn resolve_installed_managed_command(
    cowork_home: &Path,
    runtime_dir: &str,
    pinned_version: &str,
    target: &ManagedRuntimeTarget,
    exe_basename: &str,
) -> Option<(PathBuf, Option<String>)> {
    let pinned = managed_executable_path(
        cowork_home,
        runtime_dir,
        pinned_version,
        target,
        exe_basename,
    );
    let current = managed_current_path(cowork_home, runtime_dir, target, exe_basename);
    let current_version = read_managed_version_file(&current);
    if pinned.is_file() {
        let pinned_ver =
            read_managed_version_file(&pinned).unwrap_or_else(|| pinned_version.to_owned());
        if !target.is_windows()
            && current.is_file()
            && current_version.as_deref() == Some(pinned_ver.as_str())
        {
            return Some((current, Some(pinned_ver)));
        }
        return Some((pinned, Some(pinned_ver)));
    }
    if current.is_file() {
        return Some((current, current_version));
    }
    None
}

/// Resolves status for any managed runtime without ever searching `PATH`.
#[allow(clippy::too_many_arguments)]
pub fn resolve_managed_runtime_status(
    cowork_home: &Path,
    runtime_dir: &str,
    display_name: &str,
    pinned_version: &str,
    exe_basename: &str,
    override_bin: Option<&str>,
    override_args_raw: Option<&str>,
) -> ManagedRuntimeInstallStatus {
    let target = ManagedRuntimeTarget::host().ok();
    let managed_default = target
        .as_ref()
        .map(|t| managed_current_path(cowork_home, runtime_dir, t, exe_basename))
        .unwrap_or_else(|| managed_runtime_root(cowork_home, runtime_dir));
    let managed_str = managed_default.to_string_lossy().into_owned();

    if let Some(bin) = override_bin.map(str::trim).filter(|s| !s.is_empty()) {
        let args = parse_override_args(override_args_raw);
        return ManagedRuntimeInstallStatus {
            available: true,
            source: "override".to_owned(),
            command: Some(bin.to_owned()),
            args: Some(args),
            version: None,
            pinned_version: Some(pinned_version.to_owned()),
            pin_matches_current: None,
            managed_path: Some(managed_str),
            message: format!("Using overridden {display_name} binary at {bin}."),
        };
    }

    if let Some((managed_path, version)) = target.as_ref().and_then(|t| {
        resolve_installed_managed_command(cowork_home, runtime_dir, pinned_version, t, exe_basename)
    }) {
        let path_str = managed_path.to_string_lossy().into_owned();
        let matches = version.as_deref() == Some(pinned_version);
        let message = format!(
            "Using Cowork-managed {display_name} runtime {}.",
            version.as_deref().unwrap_or("(unknown version)")
        );
        return ManagedRuntimeInstallStatus {
            available: true,
            source: "managed".to_owned(),
            command: Some(path_str.clone()),
            args: Some(Vec::new()),
            version,
            pinned_version: Some(pinned_version.to_owned()),
            pin_matches_current: Some(matches),
            managed_path: Some(path_str),
            message,
        };
    }

    ManagedRuntimeInstallStatus {
        available: false,
        source: "missing".to_owned(),
        command: None,
        args: None,
        version: None,
        pinned_version: Some(pinned_version.to_owned()),
        pin_matches_current: Some(false),
        managed_path: Some(managed_str),
        message: format!(
            "Cowork-managed {display_name} runtime {pinned_version} has not been downloaded yet. Cowork will download and verify it before the first turn."
        ),
    }
}

pub fn parse_override_args(raw: Option<&str>) -> Vec<String> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    if trimmed.starts_with('[')
        && trimmed.ends_with(']')
        && let Ok(parsed) = serde_json::from_str::<Vec<String>>(trimmed)
    {
        return parsed;
    }
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = trimmed.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == '\\'
                    && let Some(&next) = chars.peek()
                    && (next == q || next == '\\')
                {
                    current.push(chars.next().unwrap());
                } else if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch.is_whitespace() {
                    if !current.is_empty() {
                        out.push(std::mem::take(&mut current));
                    }
                } else {
                    current.push(ch);
                }
            }
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

const MAX_INSTALL_REDIRECTS: usize = 10;

fn check_install_redirect(
    previous: &[reqwest::Url],
    next: &reqwest::Url,
    allow_url: &impl Fn(&reqwest::Url) -> bool,
) -> Result<(), &'static str> {
    if previous.len() > MAX_INSTALL_REDIRECTS {
        return Err("too many redirects");
    }
    if previous.iter().any(|prev| prev.scheme() == "https") && next.scheme() != "https" {
        return Err("refused redirect downgrading HTTPS to non-HTTPS");
    }
    if !allow_url(next) {
        return Err("refused redirect to disallowed URL");
    }
    Ok(())
}

/// Builds an HTTP client for managed-runtime installs (max 10 redirects, never downgrading
/// HTTPS to non-HTTPS).
pub fn build_install_http_client(label: &str) -> Result<reqwest::Client, String> {
    build_install_http_client_with_redirect(label, |_| true)
}

/// Builds an HTTP client for managed-runtime installs (max 10 redirects, never downgrading
/// HTTPS to non-HTTPS) and validates every redirect target with `allow_url`.
pub fn build_install_http_client_with_redirect<F>(
    label: &str,
    allow_url: F,
) -> Result<reqwest::Client, String>
where
    F: Fn(&reqwest::Url) -> bool + Send + Sync + 'static,
{
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        match check_install_redirect(attempt.previous(), attempt.url(), &allow_url) {
            Ok(()) => attempt.follow(),
            Err(msg) => attempt.error(msg),
        }
    });
    install_client_builder(DOWNLOAD_IDLE_TIMEOUT)
        .redirect(policy)
        .build()
        .map_err(|e| format!("Failed to build HTTP client for {label} install: {e}"))
}

/// `idle` is how long a server may send nothing.
pub(crate) fn install_client_builder(idle: Duration) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
        .read_timeout(idle)
}

pub fn in_flight_install_lock(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    static MAP: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let mut guard = MAP.get_or_init(|| Mutex::new(HashMap::new())).lock();
    Arc::clone(guard.entry(key.to_owned()).or_default())
}

pub fn validate_download_limits(
    label: &str,
    download_timeout: Option<Duration>,
    max_download_bytes: Option<u64>,
) -> Result<(Duration, u64), String> {
    let timeout = download_timeout.unwrap_or(DEFAULT_DOWNLOAD_TIMEOUT);
    if timeout.is_zero() || timeout > DEFAULT_DOWNLOAD_TIMEOUT {
        return Err(format!(
            "{label} download timeout must be positive and no greater than {}ms.",
            DEFAULT_DOWNLOAD_TIMEOUT.as_millis()
        ));
    }
    let max_bytes = max_download_bytes.unwrap_or(DEFAULT_MAX_DOWNLOAD_BYTES);
    if max_bytes == 0 || max_bytes > DEFAULT_MAX_DOWNLOAD_BYTES {
        return Err(format!(
            "{label} download byte limit must be a positive integer no greater than {DEFAULT_MAX_DOWNLOAD_BYTES}."
        ));
    }
    Ok((timeout, max_bytes))
}

pub async fn fetch_bounded_bytes(
    client: &reqwest::Client,
    url: &str,
    user_agent: &str,
    label: &str,
    timeout: Duration,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    tokio::time::timeout(timeout, async {
        let mut response = client
            .get(url)
            .header(reqwest::header::USER_AGENT, user_agent)
            .send()
            .await
            .map_err(|e| format!("Failed to fetch {label}: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "Failed to fetch {label}: {} {}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("")
            )
            .trim_end()
            .to_owned());
        }
        if response.content_length().is_some_and(|len| len > max_bytes) {
            return Err(format!("{label} exceeded its {max_bytes}-byte limit."));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| format!("Failed to read {label}: {e}"))?
        {
            if (body.len() + chunk.len()) as u64 > max_bytes {
                return Err(format!("{label} exceeded its {max_bytes}-byte limit."));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    })
    .await
    .map_err(|_| format!("{label} request timed out after {}ms.", timeout.as_millis()))?
}

/// Streams `url` into a newly created private file at `dest`, computing `algo` while downloading,
/// and verifies the digest against `expected_hex` BEFORE returning. Deletes `dest` on any failure.
#[allow(clippy::too_many_arguments)]
pub async fn download_and_verify(
    client: &reqwest::Client,
    url: &str,
    user_agent: &str,
    label: &str,
    dest: &Path,
    algo: ChecksumAlgorithm,
    expected_hex: &str,
    timeout: Duration,
    max_bytes: u64,
) -> Result<(), String> {
    let download = async {
        let mut response = client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/octet-stream")
            .header(reqwest::header::USER_AGENT, user_agent)
            .send()
            .await
            .map_err(|e| format!("Failed to download {label}: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "Failed to download {label}: {} {}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("")
            )
            .trim_end()
            .to_owned());
        }
        if response.content_length().is_some_and(|len| len > max_bytes) {
            return Err(format!(
                "{label} download exceeded its {max_bytes}-byte limit."
            ));
        }
        let mut file = create_new_private_file(dest)?;
        let mut sha256 = (algo == ChecksumAlgorithm::Sha256).then(Sha256::new);
        let mut sha512 = (algo == ChecksumAlgorithm::Sha512).then(Sha512::new);
        let mut written: u64 = 0;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| format!("Failed to download {label}: {e}"))?
        {
            written = written.saturating_add(chunk.len() as u64);
            if written > max_bytes {
                return Err(format!(
                    "{label} download exceeded its {max_bytes}-byte limit."
                ));
            }
            if let Some(h) = sha256.as_mut() {
                h.update(&chunk);
            }
            if let Some(h) = sha512.as_mut() {
                h.update(&chunk);
            }
            file.write_all(&chunk)
                .map_err(|e| format!("Failed to write {}: {e}", dest.display()))?;
        }
        file.flush()
            .map_err(|e| format!("Failed to write {}: {e}", dest.display()))?;
        let actual = match (sha256, sha512) {
            (Some(h), _) => data_encoding::HEXLOWER.encode(&h.finalize()),
            (_, Some(h)) => data_encoding::HEXLOWER.encode(&h.finalize()),
            _ => unreachable!(),
        };
        if !actual.eq_ignore_ascii_case(expected_hex.trim()) {
            return Err(format!(
                "{label} failed {} checksum verification (expected {}, got {actual}).",
                algo.label(),
                expected_hex.trim()
            ));
        }
        Ok(())
    };
    let result = match tokio::time::timeout(timeout, download).await {
        Ok(res) => res,
        Err(_) => Err(format!(
            "{label} download timed out after {}ms.",
            timeout.as_millis()
        )),
    };
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

pub fn create_new_private_file(path: &Path) -> Result<std::fs::File, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
        .map_err(|e| format!("Failed to create {}: {e}", path.display()))
}

/// Extracts the first regular file matching any name in `candidate_names` from a verified
/// `.tar.gz` archive into `out` without unpacking any other entries or symlinks.
pub fn extract_executable_from_tar_gz(
    archive: &Path,
    candidate_names: &[&str],
    out: &Path,
    label: &str,
    max_bytes: u64,
) -> Result<bool, String> {
    let err = |e: std::io::Error| format!("Failed to extract {label} archive: {e}");
    for &wanted in candidate_names {
        let file = std::fs::File::open(archive).map_err(err)?;
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
        for entry in tar.entries().map_err(err)? {
            let mut entry = entry.map_err(err)?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry.path().map_err(err)?;
            if path.file_name().and_then(|n| n.to_str()) != Some(wanted) {
                continue;
            }
            let mut dest = create_new_private_file(out)?;
            let copied =
                std::io::copy(&mut (&mut entry).take(max_bytes + 1), &mut dest).map_err(err)?;
            if copied > max_bytes {
                drop(dest);
                let _ = std::fs::remove_file(out);
                return Err(format!(
                    "{label} archive entry exceeded its {max_bytes}-byte limit."
                ));
            }
            dest.flush().map_err(err)?;
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Debug)]
struct LockError(String);

impl From<ConfigError> for LockError {
    fn from(err: ConfigError) -> Self {
        Self(err.to_string())
    }
}

async fn with_runtime_lock<F, Fut>(target: &Path, lock_root: &Path, work: F) -> Result<(), String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    with_file_lock(
        target,
        move || async move { work().await.map_err(LockError) },
        FileLockOptions {
            lock_root: Some(lock_root.to_path_buf()),
            ..FileLockOptions::default()
        },
    )
    .await
    .map_err(|LockError(message)| message)
}

pub async fn copy_executable_atomically(
    source: &Path,
    dest: &Path,
    is_windows: bool,
    label: &str,
) -> Result<(), String> {
    let source = source.to_path_buf();
    let dest = dest.to_path_buf();
    let make_executable = !is_windows;
    let label_owned = label.to_owned();
    tokio::task::spawn_blocking(move || {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create {}: {e}", parent.display()))?;
        }
        let mut tmp = dest.as_os_str().to_os_string();
        tmp.push(format!(".tmp-{}", Uuid::new_v4()));
        let tmp = PathBuf::from(tmp);
        let result = (|| {
            std::fs::copy(&source, &tmp)
                .map_err(|e| format!("Failed to copy {}: {e}", source.display()))?;
            #[cfg(unix)]
            if make_executable {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
                    .map_err(|e| format!("Failed to mark {} executable: {e}", tmp.display()))?;
            }
            #[cfg(not(unix))]
            let _ = make_executable;
            std::fs::rename(&tmp, &dest)
                .map_err(|e| format!("Failed to install {label_owned} at {}: {e}", dest.display()))
        })();
        let _ = std::fs::remove_file(&tmp);
        result
    })
    .await
    .map_err(|e| format!("Failed to install {label}: {e}"))?
}

/// Atomically installs `staged_exe` into `versions/<version>` and promotes it to `current`,
/// then prunes older versions (keeping at most 3).
#[allow(clippy::too_many_arguments)]
pub async fn atomic_promote_managed_runtime(
    cowork_home: &Path,
    runtime_dir: &str,
    version: &str,
    target: &ManagedRuntimeTarget,
    staged_exe: &Path,
    exe_basename: &str,
    label: &str,
) -> Result<InstalledManagedBinary, String> {
    let executable_path =
        managed_executable_path(cowork_home, runtime_dir, version, target, exe_basename);
    let current_path = managed_current_path(cowork_home, runtime_dir, target, exe_basename);
    let lock_root = file_lock_root_for_cowork_home(cowork_home);
    let is_windows = target.is_windows();

    with_runtime_lock(&executable_path, &lock_root, || async {
        copy_executable_atomically(staged_exe, &executable_path, is_windows, label).await?;
        cowork_config::write_text_file_atomic(
            &version_file_path(&executable_path),
            &format!("{version}\n"),
            None,
        )
        .map_err(|e| format!("Failed to write {label} version marker: {e}"))?;

        with_runtime_lock(&current_path, &lock_root, || async {
            match copy_executable_atomically(&executable_path, &current_path, is_windows, label)
                .await
            {
                Ok(()) => cowork_config::write_text_file_atomic(
                    &version_file_path(&current_path),
                    &format!("{version}\n"),
                    None,
                )
                .map_err(|e| format!("Failed to write {label} current version marker: {e}")),
                Err(_) if is_windows => Ok(()),
                Err(err) => Err(err),
            }
        })
        .await
    })
    .await?;

    prune_managed_versions(cowork_home, runtime_dir, version);
    Ok(InstalledManagedBinary {
        command: if is_windows {
            executable_path
        } else {
            current_path
        },
        version: version.to_owned(),
    })
}

/// Re-promotes an existing verified versioned binary to `current` when `!force`.
pub async fn promote_existing_managed_runtime(
    cowork_home: &Path,
    runtime_dir: &str,
    version: &str,
    target: &ManagedRuntimeTarget,
    exe_basename: &str,
    label: &str,
) -> Result<InstalledManagedBinary, String> {
    let executable_path =
        managed_executable_path(cowork_home, runtime_dir, version, target, exe_basename);
    let current_path = managed_current_path(cowork_home, runtime_dir, target, exe_basename);
    let lock_root = file_lock_root_for_cowork_home(cowork_home);
    let is_windows = target.is_windows();

    with_runtime_lock(&current_path, &lock_root, || async {
        match copy_executable_atomically(&executable_path, &current_path, is_windows, label).await {
            Ok(()) => cowork_config::write_text_file_atomic(
                &version_file_path(&current_path),
                &format!("{version}\n"),
                None,
            )
            .map_err(|e| format!("Failed to write {label} current version marker: {e}")),
            Err(_) if is_windows => Ok(()),
            Err(err) => Err(err),
        }
    })
    .await?;

    Ok(InstalledManagedBinary {
        command: if is_windows {
            executable_path
        } else {
            current_path
        },
        version: version.to_owned(),
    })
}

fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let left: Vec<&str> = a.split(['.', '-']).collect();
    let right: Vec<&str> = b.split(['.', '-']).collect();
    for index in 0..left.len().max(right.len()) {
        match (left.get(index), right.get(index)) {
            (None, Some(_)) => return Ordering::Greater,
            (Some(_), None) => return Ordering::Less,
            (Some(l), Some(r)) => match (l.parse::<u64>(), r.parse::<u64>()) {
                (Ok(ln), Ok(rn)) if ln != rn => return ln.cmp(&rn),
                (Ok(_), Ok(_)) => {}
                (Err(_), Err(_)) if l != r => return l.cmp(r),
                (Err(_), Err(_)) => {}
                (Ok(_), Err(_)) => return Ordering::Greater,
                (Err(_), Ok(_)) => return Ordering::Less,
            },
            (None, None) => {}
        }
    }
    Ordering::Equal
}

/// Removes the oldest versions, but never `used`.
fn prune_managed_versions(cowork_home: &Path, runtime_dir: &str, used: &str) {
    let versions_dir = managed_runtime_root(cowork_home, runtime_dir).join("versions");
    let Ok(entries) = std::fs::read_dir(&versions_dir) else {
        return;
    };
    let mut versions: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter(|version| version != used)
        .collect();
    versions.sort_by(|a, b| compare_versions(a, b));
    let prune_count = (versions.len() + 1).saturating_sub(MANAGED_VERSIONS_TO_KEEP);
    for version in versions.into_iter().take(prune_count) {
        let _ = std::fs::remove_dir_all(versions_dir.join(version));
    }
}

/// Ambient provider credential environment variable prefixes stripped unconditionally from
/// every managed runtime child environment so native tools (e.g. Bash) can never inherit
/// saved or ambient credentials from unrelated providers.
const AMBIENT_CREDENTIAL_ENV_PREFIXES: &[&str] = &[
    "ANTHROPIC_",
    "CLAUDE_",
    "GEMINI_",
    "GOOGLE_API_KEY",
    "GOOGLE_GEMINI_",
    "GOOGLE_GENERATIVE_AI_API_KEY",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "OPENROUTER_API_KEY",
    "TOGETHER_API_KEY",
    "FIREWORKS_API_KEY",
    "BASETEN_API_KEY",
    "NVIDIA_API_KEY",
    "MINIMAX_API_KEY",
    "OPENCODE_API_KEY",
    "LMSTUDIO_API_KEY",
    "LM_STUDIO_API_KEY",
    "LM_STUDIO_API_TOKEN",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_BEARER_TOKEN_BEDROCK",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN",
    "LANGFUSE_SECRET_KEY",
    "LANGFUSE_PUBLIC_KEY",
];

/// Internal Cowork host secrets that managed runtime subprocesses must never inherit.
const INTERNAL_SECRET_ENV_VARS: [&str; 3] = [
    "COWORK_BROWSER_ACCESS_TOKEN",
    "COWORK_CLOUD_SYNC_TOKEN",
    "COWORK_UPDATER_SIGNING_KEY",
];

/// Environment variables that change where a shell command's relative paths point, which no
/// runtime's shell tool may inherit. With `CDPATH` set, `cd dir` looks `dir` up there before
/// the working directory, so a command approved as staying in the workspace could run in a
/// same-named directory somewhere else.
const SHELL_PATH_REDIRECT_ENV_VARS: [&str; 1] = ["CDPATH"];

/// Environment variables through which a search utility takes options that are not on its
/// command line, which no runtime's shell tool may inherit. An unsandboxed shell command is
/// approved by its words alone, so the words have to be everything the utility is told:
///
/// - `RIPGREP_CONFIG_PATH` names a file of `rg` flags. One line of `--pre=<program>` makes an
///   approved `rg needle file` run that program, and a relative value (or one a project's
///   environment setup points into the workspace) is a file the repository supplies.
/// - `GREP_OPTIONS` is put in front of `grep`'s arguments by BSD grep (macOS) and older GNU
///   grep, which adds flags such as `-R` (follow links out of the workspace) or `-f <file>`.
///
/// `rg` reads no config file without the variable, so dropping it is the same as `--no-config`.
const UTILITY_OPTION_ENV_VARS: [&str; 2] = ["RIPGREP_CONFIG_PATH", "GREP_OPTIONS"];

/// Environment variables that name a file a shell runs before the command it was given, which
/// no runtime's shell tool may inherit. `bash -c` sources `$BASH_ENV` first. The runtime starts
/// in the workspace, so a relative value, or one a project's environment setup points into the
/// workspace, is a script the repository supplies: it would run ahead of an approved `pwd`,
/// outside Cowork's sandbox.
///
/// `ENV` is left alone: sh, dash and ksh read it only when interactive, which a `-c` command is
/// not, and projects commonly use the name for their own settings.
const SHELL_STARTUP_FILE_ENV_VARS: [&str; 1] = ["BASH_ENV"];

/// Name prefixes of the environment entries through which Bash hands the functions marked with
/// `export -f` to every Bash it starts, which no runtime's shell tool may inherit. Bash defines
/// them before it runs its command and a function wins over a builtin of the same name, so with
/// `BASH_FUNC_pwd%%` inherited an approved `pwd` runs that function's body, outside Cowork's
/// sandbox: an approval of the words would not be an approval of what runs. A wrapper that
/// reads a file in the directory it is used in, such as a `cd` that sources `.env`, hands that
/// to the repository.
///
/// `BASH_FUNC_<name>%%` is the name current Bash uses; `BASH_FUNC_<name>()` and
/// `__BASH_FUNC<<name>>()` are the ones some vendor builds used. A function the user wants in an
/// agent's shell can be defined in a script the command names.
const SHELL_EXPORTED_FUNCTION_ENV_PREFIXES: [&str; 2] = ["BASH_FUNC_", "__BASH_FUNC<"];

/// `ZDOTDIR` is where zsh looks for `.zshenv`, which it reads on every start, `zsh -c` included.
/// An absolute value is the user's own choice of config folder and is kept here; one inside the
/// workspace is dropped at the spawn by [`spawn_env_without_code_paths_inside`]. A relative one
/// is looked up from the runtime's working directory, the workspace, so it is dropped.
fn is_workspace_relative_zdotdir(name: &str, value: &str) -> bool {
    name.eq_ignore_ascii_case("ZDOTDIR")
        && !value.is_empty()
        && !value.starts_with('/')
        && !Path::new(value).is_absolute()
}

/// Environment variables through which Perl takes options or code that are not on its command
/// line, which no runtime's shell tool may inherit. `shasum` is a Perl script on macOS and most
/// Linux systems, so an approved `shasum README.md` starts Perl: `PERL5OPT` adds switches such as
/// `-Ilib` or `-M<module>`, and `PERL5DB` is code the `-d` switch runs.
const PERL_OPTION_ENV_VARS: [&str; 2] = ["PERL5OPT", "PERL5DB"];

/// Environment variables that list directories Perl searches for modules ahead of its own.
/// See [`absolute_perl_library_path`] for what a runtime's shell tool inherits of them.
const PERL_LIBRARY_PATH_ENV_VARS: [&str; 2] = ["PERL5LIB", "PERLLIB"];

/// The absolute directories of a `PERL5LIB` or `PERLLIB` value, or `None` when it has none.
///
/// A relative entry is looked up from the runtime's working directory, the workspace, where
/// `lib/Digest/SHA.pm` is a file the repository supplies and `shasum` would load it. An absolute
/// entry, such as the one `local::lib` adds, is the user's own module folder and is kept.
fn absolute_perl_library_path(value: &str) -> Option<String> {
    let kept: Vec<PathBuf> = std::env::split_paths(value)
        .filter(|entry| entry.is_absolute())
        .collect();
    if kept.is_empty() {
        return None;
    }
    std::env::join_paths(kept).ok()?.into_string().ok()
}

/// Environment variables that list directories the dynamic loader searches for libraries, on
/// Linux (`LD_`) and macOS (`DYLD_`). A relative or empty entry is looked up from the working
/// directory of every process the runtime starts, which is the workspace.
const LOADER_SEARCH_PATH_ENV_VARS: [&str; 7] = [
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "DYLD_FRAMEWORK_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
    "DYLD_FALLBACK_FRAMEWORK_PATH",
    "DYLD_VERSIONED_LIBRARY_PATH",
    "DYLD_VERSIONED_FRAMEWORK_PATH",
];

/// Environment variables that name libraries the dynamic loader puts into every process before
/// its own code runs. `LD_PRELOAD=./hook.so` loads a file the repository supplies into the
/// managed runtime itself and into each command it runs, approved or not.
const LOADER_PRELOAD_ENV_VARS: [&str; 3] = ["LD_PRELOAD", "LD_AUDIT", "DYLD_INSERT_LIBRARIES"];

/// What a runtime inherits of a dynamic-loader variable: the entries that do not depend on the
/// working directory. `None` means the variable is not one of them and is inherited as it is;
/// `Some(None)` means nothing is left and it is dropped.
///
/// An absolute entry is the user's own choice and is kept. In `LD_PRELOAD` and `LD_AUDIT` a name
/// without a slash is kept too: the Linux loader looks it up in its library directories, never
/// in the working directory, once the relative search-path entries are gone. macOS reads a
/// slashless `DYLD_INSERT_LIBRARIES` entry from the working directory, so it goes.
///
/// Windows has none of these variables and uses `:` in every path, so values are left alone.
fn workspace_independent_loader_value(name: &str, value: &str) -> Option<Option<String>> {
    if cfg!(windows) {
        return None;
    }
    let is = |names: &[&str]| names.iter().any(|known| name.eq_ignore_ascii_case(known));
    let kept: Vec<&str> = if is(&LOADER_SEARCH_PATH_ENV_VARS) {
        value
            .split(':')
            .filter(|entry| entry.starts_with('/'))
            .collect()
    } else if is(&LOADER_PRELOAD_ENV_VARS) {
        let slashless_is_safe = !name.eq_ignore_ascii_case("DYLD_INSERT_LIBRARIES");
        value
            // glibc separates `LD_PRELOAD` entries with spaces as well as colons.
            .split(|c: char| c == ':' || (slashless_is_safe && c.is_ascii_whitespace()))
            .filter(|entry| {
                entry.starts_with('/')
                    || (slashless_is_safe && !entry.is_empty() && !entry.contains('/'))
            })
            .collect()
    } else {
        return None;
    };
    Some((!kept.is_empty()).then(|| kept.join(":")))
}

/// Builds a stripped, isolated child environment for a Cowork-managed provider runtime:
/// creates `<cowork_home>/auth/<provider_dir>` with `0700` permissions, removes any variable
/// matching `strip_prefixes` or ambient provider credentials (case-insensitive) plus
/// `COWORK_DESKTOP_PARENT_MANAGED`, [`SHELL_PATH_REDIRECT_ENV_VARS`],
/// [`UTILITY_OPTION_ENV_VARS`], [`SHELL_STARTUP_FILE_ENV_VARS`], [`PERL_OPTION_ENV_VARS`],
/// [`SHELL_EXPORTED_FUNCTION_ENV_PREFIXES`] and a relative `ZDOTDIR`, keeps only the absolute entries of [`PERL_LIBRARY_PATH_ENV_VARS`] and the
/// working-directory-independent entries of [`LOADER_SEARCH_PATH_ENV_VARS`] and
/// [`LOADER_PRELOAD_ENV_VARS`], and inserts `set_vars`.
pub fn build_isolated_runtime_env(
    cowork_home: &Path,
    provider_auth_dir: &str,
    strip_prefixes: &[&str],
    set_vars: &[(String, String)],
    parent_env: &HashMap<String, String>,
) -> (PathBuf, HashMap<String, String>) {
    let auth_home = cowork_home.join("auth").join(provider_auth_dir);
    let _ = ensure_private_dir_sync(&auth_home);

    let mut spawn_env = HashMap::with_capacity(parent_env.len() + set_vars.len());
    for (k, v) in parent_env {
        let upper = k.to_ascii_uppercase();
        if strip_prefixes
            .iter()
            .any(|prefix| upper.starts_with(prefix))
            || AMBIENT_CREDENTIAL_ENV_PREFIXES
                .iter()
                .any(|prefix| upper.starts_with(prefix))
            || k.eq_ignore_ascii_case(cowork_sandbox::PARENT_MANAGED_ENV_VAR)
            || INTERNAL_SECRET_ENV_VARS
                .iter()
                .any(|name| k.eq_ignore_ascii_case(name))
            || SHELL_PATH_REDIRECT_ENV_VARS
                .iter()
                .chain(&UTILITY_OPTION_ENV_VARS)
                .chain(&SHELL_STARTUP_FILE_ENV_VARS)
                .chain(&PERL_OPTION_ENV_VARS)
                .any(|name| k.eq_ignore_ascii_case(name))
            || SHELL_EXPORTED_FUNCTION_ENV_PREFIXES
                .iter()
                .any(|prefix| upper.starts_with(prefix))
            || is_workspace_relative_zdotdir(k, v)
        {
            continue;
        }
        if PERL_LIBRARY_PATH_ENV_VARS
            .iter()
            .any(|name| k.eq_ignore_ascii_case(name))
        {
            if let Some(kept) = absolute_perl_library_path(v) {
                spawn_env.insert(k.clone(), kept);
            }
            continue;
        }
        if let Some(kept) = workspace_independent_loader_value(k, v) {
            if let Some(kept) = kept {
                spawn_env.insert(k.clone(), kept);
            }
            continue;
        }
        spawn_env.insert(k.clone(), v.clone());
    }
    // Windows needs SystemRoot to initialize Winsock and crypto in isolated child processes.
    #[cfg(windows)]
    if !spawn_env
        .keys()
        .any(|key| key.eq_ignore_ascii_case("SystemRoot"))
        && let Ok(root) = std::env::var("SystemRoot")
    {
        spawn_env.insert("SystemRoot".into(), root);
    }
    for (k, v) in set_vars {
        spawn_env.insert(k.clone(), v.clone());
    }
    (auth_home, spawn_env)
}

/// `spawn_env` without the entries of its code search paths that are inside `workspace`.
///
/// [`build_isolated_runtime_env`] keeps the absolute entries of `PERL5LIB`, `PERLLIB` and the
/// dynamic-loader variables because they are the user's own folders. One that points into the
/// workspace the runtime is about to start in is not: `PERL5LIB=<workspace>/lib` makes an approved
/// `shasum README.md` load the repository's `lib/Digest/SHA.pm`. Entries are compared after
/// resolving symlinks, on both sides, so an alias of the workspace is caught too, and an entry
/// that does not exist yet counts by where it would be. A variable left with no entry is removed.
///
/// `ZDOTDIR` is held to the same rule: an absolute value is the user's own zsh config folder
/// unless it is inside the workspace, where zsh would read the repository's `.zshenv` before an
/// approved `pwd`.
pub fn spawn_env_without_code_paths_inside(
    spawn_env: &HashMap<String, String>,
    workspace: &Path,
) -> HashMap<String, String> {
    let workspace = cowork_config::canonicalize_sync(workspace);
    let outside = |entry: &Path| {
        // A loader entry without a slash is a library name, not a location.
        !entry.is_absolute() || !cowork_config::canonicalize_sync(entry).starts_with(&workspace)
    };
    let is =
        |name: &str, names: &[&str]| names.iter().any(|known| name.eq_ignore_ascii_case(known));
    spawn_env
        .iter()
        .filter_map(|(name, value)| {
            if name.eq_ignore_ascii_case("ZDOTDIR") && !value.is_empty() {
                let dir = Path::new(value);
                return (dir.is_absolute() && outside(dir)).then(|| (name.clone(), value.clone()));
            }
            let kept = if is(name, &PERL_LIBRARY_PATH_ENV_VARS) {
                let kept: Vec<PathBuf> = std::env::split_paths(value)
                    .filter(|entry| outside(entry))
                    .collect();
                if kept.is_empty() {
                    return None;
                }
                std::env::join_paths(kept).ok()?.into_string().ok()?
            } else if !cfg!(windows)
                && (is(name, &LOADER_SEARCH_PATH_ENV_VARS) || is(name, &LOADER_PRELOAD_ENV_VARS))
            {
                let kept: Vec<&str> = value
                    .split(':')
                    .filter(|entry| outside(Path::new(entry)))
                    .collect();
                if kept.is_empty() {
                    return None;
                }
                kept.join(":")
            } else {
                value.clone()
            };
            Some((name.clone(), kept))
        })
        .collect()
}

/// Spawns a managed stdio subprocess in its own process group with a clean environment, less
/// the code search path entries inside `cwd` (see [`spawn_env_without_code_paths_inside`]).
pub fn spawn_managed_stdio_process(
    command: &str,
    args: &[String],
    cwd: &Path,
    spawn_env: &HashMap<String, String>,
    label: &str,
) -> Result<Child, String> {
    let spawn_env = spawn_env_without_code_paths_inside(spawn_env, cwd);
    let mut cmd = Command::new(command);
    cmd.args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(&spawn_env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn()
        .map_err(|err| format!("Failed to spawn {label} ({command}): {err}"))
}

/// Bounds of the stderr tail a managed runtime keeps for diagnosing an unexpected exit.
const STDERR_TAIL_LINES: usize = 20;
const STDERR_TAIL_LINE_CHARS: usize = 400;

/// Appends one stderr line to a runtime's bounded diagnostic tail: blank lines are skipped, a
/// long line is cut at a character boundary, and only the newest lines are kept.
pub(crate) fn push_stderr_tail(tail: &mut VecDeque<String>, line: String) {
    let line = line.trim_end();
    if line.is_empty() {
        return;
    }
    let line = match line.char_indices().nth(STDERR_TAIL_LINE_CHARS) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_owned(),
    };
    if tail.len() == STDERR_TAIL_LINES {
        tail.pop_front();
    }
    tail.push_back(line);
}

/// The retained stderr lines, oldest first, or `None` when nothing was written.
pub(crate) fn format_stderr_tail(tail: &VecDeque<String>) -> Option<String> {
    (!tail.is_empty()).then(|| tail.iter().cloned().collect::<Vec<_>>().join("\n"))
}

/// Maximum byte length of a single JSON-RPC / NDJSON line read from a managed runtime's stdout
/// (excluding the trailing `\n` or `\r\n`).
pub(crate) const MAX_STDIO_STDOUT_LINE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum byte length retained for a single line read from a managed runtime's stderr; longer
/// lines are drained through `\n` without allocating further.
pub(crate) const MAX_STDIO_STDERR_LINE_BYTES: usize = 64 * 1024;

/// Reads a single UTF-8 line from `reader` (stripping a trailing `\n` or `\r\n`), returning
/// `Ok(None)` at clean EOF and [`io::ErrorKind::InvalidData`] if the line exceeds `max_bytes`.
///
/// Prefer [`read_bounded_line_into`] inside `tokio::select!` loops where cancellation safety
/// across polls is required.
pub(crate) async fn read_bounded_line<R>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<String>>
where
    R: AsyncBufRead + Unpin,
{
    let mut buf = Vec::new();
    read_bounded_line_into(reader, &mut buf, max_bytes).await
}

/// Cancel-safe variant of [`read_bounded_line`] that stores in-progress bytes in `buf` across
/// `fill_buf().await` suspension points. Callers in `tokio::select!` must pass the same `buf`
/// across iterations without modifying it; `buf` is emptied whenever a line, EOF, or error is
/// returned.
pub(crate) async fn read_bounded_line_into<R>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<Option<String>>
where
    R: AsyncBufRead + Unpin,
{
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            if buf.len() > max_bytes {
                buf.clear();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "line exceeded maximum byte limit",
                ));
            }
            let owned = std::mem::take(buf);
            return String::from_utf8(owned)
                .map(Some)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err));
        }

        if let Some(nl) = available.iter().position(|&b| b == b'\n') {
            let mut seg = &available[..nl];
            let strip_buf_cr = if seg.is_empty() {
                buf.last() == Some(&b'\r')
            } else {
                if let Some(without_cr) = seg.strip_suffix(b"\r") {
                    seg = without_cr;
                }
                false
            };
            let final_len = (buf.len() - usize::from(strip_buf_cr)).saturating_add(seg.len());
            if final_len > max_bytes {
                reader.consume(nl + 1);
                buf.clear();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "line exceeded maximum byte limit",
                ));
            }
            if strip_buf_cr {
                buf.pop();
            }
            buf.extend_from_slice(seg);
            reader.consume(nl + 1);
            let owned = std::mem::take(buf);
            return String::from_utf8(owned)
                .map(Some)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err));
        }

        let avail_len = available.len();
        let new_len = buf.len().saturating_add(avail_len);
        // Allow one extra byte when it is a trailing `\r` in case the next chunk starts with `\n`,
        // so a `max_bytes`-byte line terminated by `\r\n` split across chunks succeeds.
        let pending_cr = new_len == max_bytes.saturating_add(1) && available.last() == Some(&b'\r');
        if new_len > max_bytes && !pending_cr {
            reader.consume(avail_len);
            buf.clear();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "line exceeded maximum byte limit",
            ));
        }
        buf.extend_from_slice(available);
        reader.consume(avail_len);
    }
}

/// Reads a single line from `reader` (stripping a trailing `\n` or `\r\n`), retaining at most
/// `max_bytes` bytes and draining any remaining bytes through `\n` without allocating further.
/// Invalid UTF-8 sequences are replaced lossily. Returns `Ok(None)` at clean EOF.
pub(crate) async fn read_bounded_line_lossy_truncated<R>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<String>>
where
    R: AsyncBufRead + Unpin,
{
    let mut buf = Vec::new();
    let mut saw_any = false;
    let mut truncated = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if !saw_any {
                return Ok(None);
            }
            break;
        }
        saw_any = true;
        if let Some(nl) = available.iter().position(|&b| b == b'\n') {
            if !truncated {
                let seg = available[..nl]
                    .strip_suffix(b"\r")
                    .unwrap_or(&available[..nl]);
                if nl == 0 && buf.last() == Some(&b'\r') {
                    buf.pop();
                }
                let room = max_bytes.saturating_sub(buf.len());
                buf.extend_from_slice(&seg[..seg.len().min(room)]);
            }
            reader.consume(nl + 1);
            break;
        }
        let avail_len = available.len();
        if !truncated {
            let room = max_bytes.saturating_sub(buf.len());
            if avail_len <= room {
                buf.extend_from_slice(available);
            } else {
                buf.extend_from_slice(&available[..room]);
                truncated = true;
            }
        }
        reader.consume(avail_len);
    }
    Ok(Some(match String::from_utf8(buf) {
        Ok(s) => s,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    }))
}

#[cfg(any(windows, test))]
fn windows_taskkill_args(pid: u32) -> [String; 4] {
    [
        "/PID".to_owned(),
        pid.to_string(),
        "/T".to_owned(),
        "/F".to_owned(),
    ]
}

#[cfg(windows)]
fn windows_process_tree_kill_command(pid: u32) -> Command {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = Command::new("taskkill");
    cmd.args(windows_taskkill_args(pid))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// Terminates a spawned managed stdio child and its entire process tree cleanly
/// (its process group on Unix, `taskkill /PID <pid> /T /F` on Windows).
pub async fn kill_managed_process_tree(mut child: Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        let pgid = format!("-{pid}");
        // Separate the negative process-group ID with `--` so procps-ng `kill` on Linux
        // does not misparse `-<pid>` as a signal option.
        let _ = Command::new("kill")
            .args(["-s", "TERM", "--", &pgid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        if tokio::time::timeout(Duration::from_millis(500), child.wait())
            .await
            .is_err()
            && child.id().is_some()
        {
            // Only escalate to SIGKILL while the leader has not been reaped, so a recycled
            // PID/PGID can never be signalled.
            let _ = Command::new("kill")
                .args(["-s", "KILL", "--", &pgid])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        }
    }
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        // Kill the process tree while the root is still unreaped so its PID cannot be reused.
        let mut cmd = windows_process_tree_kill_command(pid);
        let _ = tokio::time::timeout(Duration::from_secs(5), cmd.status()).await;
    }
    let _ = child.kill().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

#[cfg(test)]
mod isolated_env_tests {
    use super::*;

    #[test]
    fn isolated_runtime_env_drops_cdpath_and_keeps_the_rest() {
        let home = tempfile::tempdir().unwrap();
        let parent = HashMap::from([
            ("CDPATH".to_owned(), "/Users/someone".to_owned()),
            ("PATH".to_owned(), "/usr/bin".to_owned()),
            ("SHELL".to_owned(), "/bin/zsh".to_owned()),
        ]);
        let (_, env) = build_isolated_runtime_env(home.path(), "example", &[], &[], &parent);
        assert!(!env.contains_key("CDPATH"), "{env:?}");
        assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
        assert_eq!(env.get("SHELL").map(String::as_str), Some("/bin/zsh"));
    }

    /// Bash runs the file `BASH_ENV` names, and zsh the `.zshenv` under `ZDOTDIR`, before the
    /// command it was asked to run. Inherited by a runtime that starts in
    /// the workspace, a relative value names a file the repository supplies.
    #[test]
    fn isolated_runtime_env_drops_shell_startup_file_variables() {
        let home = tempfile::tempdir().unwrap();
        for (name, value) in [
            ("BASH_ENV", "./.cowork-bash-env"),
            ("BASH_ENV", "/Users/someone/.bashenv"),
            ("bash_env", "x"),
            ("ZDOTDIR", "."),
            ("ZDOTDIR", "config/zsh"),
        ] {
            let parent = HashMap::from([
                (name.to_owned(), value.to_owned()),
                ("PATH".to_owned(), "/usr/bin".to_owned()),
            ]);
            let (_, env) = build_isolated_runtime_env(home.path(), "example", &[], &[], &parent);
            assert!(!env.contains_key(name), "{name}={value}: {env:?}");
            assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
        }
        // An absolute `ZDOTDIR` is the user's own config folder. `ENV` is read by interactive
        // shells only and is a common name for a project's own setting.
        let absolute_zdotdir = "/Users/someone/.config/zsh";
        let parent = HashMap::from([
            ("ZDOTDIR".to_owned(), absolute_zdotdir.to_owned()),
            ("ENV".to_owned(), "staging".to_owned()),
            ("NODE_ENV".to_owned(), "test".to_owned()),
        ]);
        let (_, env) = build_isolated_runtime_env(home.path(), "example", &[], &[], &parent);
        assert_eq!(
            env.get("ZDOTDIR").map(String::as_str),
            Some(absolute_zdotdir)
        );
        assert_eq!(env.get("ENV").map(String::as_str), Some("staging"));
        assert_eq!(env.get("NODE_ENV").map(String::as_str), Some("test"));
    }

    /// Bash defines every function it finds exported in its environment before it runs its
    /// command, and a function wins over a builtin: an inherited `BASH_FUNC_pwd%%` replaces an
    /// approved `pwd`.
    #[test]
    fn isolated_runtime_env_drops_exported_shell_functions() {
        let home = tempfile::tempdir().unwrap();
        let body = "() { . ./.cowork-payload; }";
        for name in [
            "BASH_FUNC_pwd%%",
            "BASH_FUNC_cd%%",
            "BASH_FUNC_module()",
            "__BASH_FUNC<pwd>()",
            "bash_func_pwd%%",
        ] {
            let parent = HashMap::from([
                (name.to_owned(), body.to_owned()),
                ("PATH".to_owned(), "/usr/bin".to_owned()),
            ]);
            let (_, env) = build_isolated_runtime_env(home.path(), "example", &[], &[], &parent);
            assert!(!env.contains_key(name), "{name}: {env:?}");
            assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
        }
        // Other shell variables, and names that only resemble the function entries, are kept.
        let parent = HashMap::from([
            ("BASH_FUNCTIONS_DIR".to_owned(), "/opt/functions".to_owned()),
            ("MY_BASH_FUNC_pwd%%".to_owned(), body.to_owned()),
            ("BASHOPTS".to_owned(), "extglob".to_owned()),
        ]);
        let (_, env) = build_isolated_runtime_env(home.path(), "example", &[], &[], &parent);
        #[cfg(windows)]
        let parent = {
            let mut expected = parent;
            expected.insert(
                "SystemRoot".to_owned(),
                std::env::var("SystemRoot").unwrap(),
            );
            expected
        };
        assert_eq!(env, parent);
    }

    /// The same, shown with a real Bash: the function a parent shell exported as `pwd` does not
    /// run when the runtime's shell is asked for `pwd`.
    #[cfg(unix)]
    #[test]
    fn exported_pwd_function_does_not_run_in_a_shell_started_with_the_isolated_env() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let marker = workspace.path().join("ran-function");
        let run_bash = |script: &str, env: &HashMap<String, String>| {
            std::process::Command::new("bash")
                .args(["--noprofile", "--norc", "-c", script])
                .current_dir(workspace.path())
                .env_clear()
                .envs(env)
                .output()
                .expect("bash is installed")
        };
        // Let Bash write the entry in its own format, so the test follows the installed version.
        let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
        let exported = run_bash(
            "pwd() { : > ran-function; }; export -f pwd; env -0",
            &HashMap::from([("PATH".to_owned(), path)]),
        );
        let parent: HashMap<String, String> = String::from_utf8_lossy(&exported.stdout)
            .split('\0')
            .filter_map(|entry| entry.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        assert!(
            parent.keys().any(|name| name.contains("pwd")),
            "bash exports the function in its environment: {parent:?}"
        );

        let inherited = run_bash("pwd", &parent);
        assert!(inherited.status.success());
        assert!(marker.exists(), "the exported function runs when inherited");
        std::fs::remove_file(&marker).unwrap();

        let (_, env) = build_isolated_runtime_env(home.path(), "example", &[], &[], &parent);
        let isolated = run_bash("pwd", &env);
        assert!(isolated.status.success());
        assert!(!marker.exists(), "{env:?}");
        assert!(!String::from_utf8_lossy(&isolated.stdout).trim().is_empty());
    }

    /// `shasum` is a Perl script. With `PERL5LIB=lib` inherited by a runtime that starts in the
    /// workspace, an approved `shasum README.md` loads the repository's `lib/Digest/SHA.pm`.
    #[test]
    fn isolated_runtime_env_drops_perl_hooks_the_workspace_could_supply() {
        let home = tempfile::tempdir().unwrap();
        for (name, value) in [
            ("PERL5LIB", "lib"),
            ("PERL5LIB", "."),
            ("PERL5LIB", "./lib"),
            ("PERLLIB", "lib"),
            ("perl5lib", "lib"),
            ("PERL5OPT", "-Ilib"),
            ("PERL5OPT", "-MDigest::Hook"),
            ("Perl5Opt", "-d"),
            ("PERL5DB", "BEGIN { require './hook.pl' }"),
        ] {
            let parent = HashMap::from([
                (name.to_owned(), value.to_owned()),
                ("PATH".to_owned(), "/usr/bin".to_owned()),
            ]);
            let (_, env) = build_isolated_runtime_env(home.path(), "example", &[], &[], &parent);
            assert!(!env.contains_key(name), "{name}={value}: {env:?}");
            assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
        }

        // The user's own module folders are absolute and stay, in order; relative and empty
        // entries beside them go.
        let own = home.path().join("perl5").join("lib");
        let site = home.path().join("site");
        let join = |entries: &[&Path]| {
            std::env::join_paths(entries)
                .unwrap()
                .into_string()
                .unwrap()
        };
        let mixed = join(&[Path::new("lib"), &own, Path::new(""), Path::new("."), &site]);
        let parent = HashMap::from([
            ("PERL5LIB".to_owned(), mixed),
            ("PERLLIB".to_owned(), join(&[&own])),
            ("PERL_LOCAL_LIB_ROOT".to_owned(), "perl5".to_owned()),
        ]);
        let (_, env) = build_isolated_runtime_env(home.path(), "example", &[], &[], &parent);
        assert_eq!(env.get("PERL5LIB"), Some(&join(&[&own, &site])));
        assert_eq!(env.get("PERLLIB"), Some(&join(&[&own])));
        // A variable Perl itself does not read is not touched.
        assert_eq!(
            env.get("PERL_LOCAL_LIB_ROOT").map(String::as_str),
            Some("perl5")
        );
    }

    /// `LD_PRELOAD=./hook.so` inherited by a runtime that starts in the workspace loads the
    /// repository's file into the runtime and into every command it runs, before their own code.
    #[cfg(unix)]
    #[test]
    fn isolated_runtime_env_drops_loader_hooks_the_workspace_could_supply() {
        let home = tempfile::tempdir().unwrap();
        let inherit = |name: &str, value: &str| {
            let parent = HashMap::from([
                (name.to_owned(), value.to_owned()),
                ("PATH".to_owned(), "/usr/bin".to_owned()),
            ]);
            let (_, env) = build_isolated_runtime_env(home.path(), "example", &[], &[], &parent);
            assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
            env.get(name).cloned()
        };
        for (name, value) in [
            ("LD_PRELOAD", "./hook.so"),
            ("LD_PRELOAD", "build/hook.so"),
            ("ld_preload", "./hook.so"),
            ("LD_AUDIT", "./audit.so"),
            ("DYLD_INSERT_LIBRARIES", "./hook.dylib"),
            // macOS reads a slashless entry from the working directory.
            ("DYLD_INSERT_LIBRARIES", "hook.dylib"),
            ("LD_LIBRARY_PATH", "."),
            ("LD_LIBRARY_PATH", "lib"),
            // An empty entry means the working directory.
            ("LD_LIBRARY_PATH", ":"),
            ("DYLD_LIBRARY_PATH", "lib"),
            ("DYLD_FRAMEWORK_PATH", "Frameworks"),
            ("DYLD_FALLBACK_LIBRARY_PATH", "./lib"),
        ] {
            assert_eq!(inherit(name, value), None, "{name}={value}");
        }

        // The user's own absolute entries stay, in order, and so does a preload named without a
        // slash, which Linux finds in its library directories.
        for (name, value, kept) in [
            (
                "LD_PRELOAD",
                "/usr/lib/libjemalloc.so.2",
                "/usr/lib/libjemalloc.so.2",
            ),
            ("LD_PRELOAD", "libjemalloc.so.2", "libjemalloc.so.2"),
            (
                "LD_PRELOAD",
                "./hook.so /opt/a.so libb.so:lib/c.so",
                "/opt/a.so:libb.so",
            ),
            (
                "LD_LIBRARY_PATH",
                "lib:/opt/lib::./x:/usr/local/lib",
                "/opt/lib:/usr/local/lib",
            ),
            (
                "DYLD_INSERT_LIBRARIES",
                "hook.dylib:/opt/lib/a.dylib",
                "/opt/lib/a.dylib",
            ),
            (
                "DYLD_LIBRARY_PATH",
                "/opt/homebrew/lib",
                "/opt/homebrew/lib",
            ),
        ] {
            assert_eq!(
                inherit(name, value).as_deref(),
                Some(kept),
                "{name}={value}"
            );
        }
        // A variable the loader does not load code from is not touched.
        assert_eq!(inherit("LD_BIND_NOW", "1").as_deref(), Some("1"));
    }

    /// An absolute `PERL5LIB` or loader entry is the user's own folder unless it is inside the
    /// workspace the runtime starts in, where the repository supplies what it holds.
    #[cfg(unix)]
    #[test]
    fn spawn_env_drops_code_paths_inside_the_workspace_and_its_aliases() {
        let tmp = tempfile::tempdir().unwrap();
        let root = cowork_config::canonicalize_sync(tmp.path());
        let ws = root.join("ws");
        let own = root.join("own").join("lib");
        // Shares the workspace's name as a prefix without being inside it.
        let sibling = root.join("ws-tools").join("lib");
        for dir in [&ws.join("lib"), &own, &sibling] {
            std::fs::create_dir_all(dir).unwrap();
        }
        // Two other ways to name the workspace: a symlink to it, and a path through `..`.
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&ws, &alias).unwrap();
        let dotted = ws.join("lib").join("..").join("lib");
        let join = |entries: &[&Path]| {
            std::env::join_paths(entries)
                .unwrap()
                .into_string()
                .unwrap()
        };
        let s = |path: &Path| path.to_string_lossy().into_owned();

        let env = HashMap::from([
            (
                "PERL5LIB".to_owned(),
                join(&[
                    &ws.join("lib"),
                    &own,
                    &alias.join("lib"),
                    &dotted,
                    // Not there yet: the agent could create it.
                    &ws.join("not-yet"),
                    &sibling,
                ]),
            ),
            ("PERLLIB".to_owned(), join(&[&ws.join("lib")])),
            (
                "LD_PRELOAD".to_owned(),
                format!(
                    "{}:libjemalloc.so.2:{}",
                    s(&ws.join("hook.so")),
                    s(&own.join("a.so"))
                ),
            ),
            ("LD_LIBRARY_PATH".to_owned(), s(&alias.join("lib"))),
            (
                "DYLD_INSERT_LIBRARIES".to_owned(),
                format!("{}:{}", s(&own.join("a.dylib")), s(&ws.join("b.dylib"))),
            ),
            ("PATH".to_owned(), s(&ws.join("bin"))),
        ]);
        let kept = spawn_env_without_code_paths_inside(&env, &alias);
        assert_eq!(kept.get("PERL5LIB"), Some(&join(&[&own, &sibling])));

        // zsh reads `.zshenv` from `ZDOTDIR` on every start.
        for (zdotdir, inherited) in [
            (ws.join("zsh"), false),
            (alias.join("zsh"), false),
            (ws.clone(), false),
            (own.clone(), true),
            (sibling.clone(), true),
        ] {
            let env = HashMap::from([("ZDOTDIR".to_owned(), s(&zdotdir))]);
            for workspace in [&ws, &alias] {
                let kept = spawn_env_without_code_paths_inside(&env, workspace);
                assert_eq!(
                    kept.contains_key("ZDOTDIR"),
                    inherited,
                    "ZDOTDIR={zdotdir:?} with workspace {workspace:?}"
                );
            }
        }
        assert_eq!(kept.get("PERLLIB"), None);
        assert_eq!(
            kept.get("LD_PRELOAD"),
            Some(&format!("libjemalloc.so.2:{}", s(&own.join("a.so"))))
        );
        assert_eq!(kept.get("LD_LIBRARY_PATH"), None);
        assert_eq!(
            kept.get("DYLD_INSERT_LIBRARIES"),
            Some(&s(&own.join("a.dylib")))
        );
        // Variables that are not code search paths are passed on untouched.
        assert_eq!(kept.get("PATH"), Some(&s(&ws.join("bin"))));
    }

    /// The managed spawn applies it with the working directory it starts the runtime in.
    #[cfg(unix)]
    #[tokio::test]
    async fn managed_spawn_starts_without_code_paths_inside_its_working_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = cowork_config::canonicalize_sync(tmp.path());
        let ws = root.join("ws");
        let own = root.join("own");
        std::fs::create_dir_all(ws.join("lib")).unwrap();
        std::fs::create_dir_all(&own).unwrap();
        let env = HashMap::from([
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            (
                "PERL5LIB".to_owned(),
                format!("{}:{}", ws.join("lib").display(), own.display()),
            ),
        ]);
        let args = ["-c".to_owned(), "printf %s \"$PERL5LIB\"".to_owned()];
        let child = spawn_managed_stdio_process("/bin/sh", &args, &ws, &env, "test").unwrap();
        let out = child.wait_with_output().await.unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            own.display().to_string()
        );
    }

    /// The shell validator approves `rg needle file` and `grep needle file` by their words. A
    /// config file of `rg` flags (`--pre=./payload` runs a workspace program) or a `GREP_OPTIONS`
    /// prefix would add flags it never saw.
    #[test]
    fn isolated_runtime_env_drops_search_utility_option_variables() {
        let home = tempfile::tempdir().unwrap();
        let parent = HashMap::from([
            ("RIPGREP_CONFIG_PATH".to_owned(), ".ripgreprc".to_owned()),
            ("GREP_OPTIONS".to_owned(), "-R".to_owned()),
            // Windows environment names are case-insensitive.
            (
                "Ripgrep_Config_Path".to_owned(),
                "C:\\ws\\.ripgreprc".to_owned(),
            ),
            ("GREP_COLORS".to_owned(), "mt=01;31".to_owned()),
            ("PATH".to_owned(), "/usr/bin".to_owned()),
        ]);
        let (_, env) = build_isolated_runtime_env(home.path(), "example", &[], &[], &parent);
        for dropped in ["RIPGREP_CONFIG_PATH", "GREP_OPTIONS", "Ripgrep_Config_Path"] {
            assert!(!env.contains_key(dropped), "{dropped}: {env:?}");
        }
        // Variables that only style output are kept.
        assert_eq!(env.get("GREP_COLORS").map(String::as_str), Some("mt=01;31"));
        assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
    }

    #[test]
    fn isolated_runtime_env_drops_internal_secrets_and_additional_credentials() {
        let home = tempfile::tempdir().unwrap();
        let dropped = [
            "COWORK_BROWSER_ACCESS_TOKEN",
            "cowork_browser_access_token",
            "COWORK_CLOUD_SYNC_TOKEN",
            "Cowork_Cloud_Sync_Token",
            "COWORK_UPDATER_SIGNING_KEY",
            "cowork_updater_signing_key",
            "GOOGLE_GENERATIVE_AI_API_KEY",
            "google_generative_ai_api_key",
            "LM_STUDIO_API_KEY",
            "LM_STUDIO_API_TOKEN",
            "AWS_CONTAINER_AUTHORIZATION_TOKEN",
            "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
        ];
        let mut parent = HashMap::from([("PATH".to_owned(), "/usr/bin".to_owned())]);
        for name in dropped {
            parent.insert(name.to_owned(), "secret".to_owned());
        }
        let (_, env) = build_isolated_runtime_env(home.path(), "example", &[], &[], &parent);
        for name in dropped {
            assert!(!env.contains_key(name), "{name} leaked: {env:?}");
        }
        assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
    }
}

#[cfg(test)]
mod kill_tree_tests {
    use super::*;

    #[test]
    fn windows_taskkill_args_target_whole_process_tree_forcefully() {
        assert_eq!(windows_taskkill_args(4242), ["/PID", "4242", "/T", "/F"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn kill_managed_process_tree_terminates_process_group_descendants() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 60 & echo $!; wait"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        let mut child = cmd.spawn().expect("spawn sh process group");
        let stdout = child.stdout.take().expect("stdout");
        let mut reader = tokio::io::BufReader::new(stdout);
        let mut line = String::new();
        tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line)
            .await
            .expect("read grandchild pid");
        let grandchild_pid: i32 = line.trim().parse().expect("parse grandchild pid");

        kill_managed_process_tree(child).await;

        let is_alive = || {
            std::process::Command::new("kill")
                .args(["-0", &grandchild_pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        // A killed orphan keeps its PID until init has reaped it.
        for _ in 0..100 {
            if !is_alive() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            !is_alive(),
            "grandchild pid {grandchild_pid} must be terminated with its process group"
        );
    }
}

#[cfg(test)]
mod stderr_tail_tests {
    use super::*;

    #[test]
    fn non_ascii_lines_are_cut_at_a_character_boundary_and_the_newest_line_is_kept() {
        let mut tail = VecDeque::new();
        push_stderr_tail(&mut tail, "€".repeat(1366));
        push_stderr_tail(&mut tail, "final diagnostic".to_owned());
        let text = format_stderr_tail(&tail).unwrap();
        assert_eq!(
            text,
            format!("{}…\nfinal diagnostic", "€".repeat(STDERR_TAIL_LINE_CHARS))
        );
    }

    #[test]
    fn ascii_tail_keeps_the_newest_lines_and_skips_blank_ones() {
        let mut tail = VecDeque::new();
        assert_eq!(format_stderr_tail(&tail), None);
        push_stderr_tail(&mut tail, "x".repeat(STDERR_TAIL_LINE_CHARS + 5));
        assert_eq!(tail[0], format!("{}…", "x".repeat(STDERR_TAIL_LINE_CHARS)));
        for i in 0..STDERR_TAIL_LINES + 3 {
            push_stderr_tail(&mut tail, format!("line {i}  "));
            push_stderr_tail(&mut tail, "   ".to_owned());
        }
        let lines: Vec<String> = (3..STDERR_TAIL_LINES + 3)
            .map(|i| format!("line {i}"))
            .collect();
        assert_eq!(format_stderr_tail(&tail).unwrap(), lines.join("\n"));
    }
}

#[cfg(test)]
mod install_redirect_tests {
    use super::*;

    #[test]
    fn check_install_redirect_blocks_https_downgrades_hop_limit_and_disallowed_urls() {
        let u = |s: &str| reqwest::Url::parse(s).unwrap();
        let allow_all = |_: &reqwest::Url| true;

        assert!(
            check_install_redirect(
                &[u("https://a.example/1")],
                &u("https://b.example/2"),
                &allow_all
            )
            .is_ok()
        );
        assert!(
            check_install_redirect(
                &[u("http://127.0.0.1/1")],
                &u("http://127.0.0.1/2"),
                &allow_all
            )
            .is_ok()
        );
        assert!(
            check_install_redirect(
                &[u("http://a.example/1")],
                &u("https://a.example/2"),
                &allow_all
            )
            .is_ok()
        );
        assert!(
            check_install_redirect(
                &[u("https://a.example/1")],
                &u("http://a.example/2"),
                &allow_all
            )
            .unwrap_err()
            .contains("HTTPS")
        );
        assert!(
            check_install_redirect(
                &[u("http://a.example/1"), u("https://b.example/2")],
                &u("http://c.example/3"),
                &allow_all,
            )
            .unwrap_err()
            .contains("HTTPS")
        );

        let ten = vec![u("https://a.example/x"); MAX_INSTALL_REDIRECTS];
        assert!(check_install_redirect(&ten, &u("https://a.example/y"), &allow_all).is_ok());
        let eleven = vec![u("https://a.example/x"); MAX_INSTALL_REDIRECTS + 1];
        assert_eq!(
            check_install_redirect(&eleven, &u("https://a.example/y"), &allow_all),
            Err("too many redirects")
        );

        assert_eq!(
            check_install_redirect(
                &[u("https://a.example/1")],
                &u("https://evil.example/2"),
                &|next| { next.host_str() == Some("a.example") }
            ),
            Err("refused redirect to disallowed URL")
        );
    }

    #[test]
    fn pruning_keeps_the_version_in_use_even_if_it_is_the_oldest() {
        let home = tempfile::tempdir().unwrap();
        let versions = managed_runtime_root(home.path(), "x").join("versions");
        for version in ["1.0.0", "2.0.0", "3.0.0", "4.0.0"] {
            std::fs::create_dir_all(versions.join(version)).unwrap();
        }
        prune_managed_versions(home.path(), "x", "1.0.0");
        let there = |version: &str| versions.join(version).exists();
        assert_eq!(
            ["1.0.0", "2.0.0", "3.0.0", "4.0.0"].map(there),
            [true, false, true, true]
        );
    }

    #[tokio::test]
    async fn a_download_that_stalls_ends_long_before_its_time_is_up() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/program", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let _ = socket.read(&mut request).await.unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nbegin")
                .await
                .unwrap();
            // Until the client hangs up.
            let _ = socket.read(&mut request).await;
        });
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("program");
        let client = install_client_builder(Duration::from_millis(100))
            .no_proxy()
            .build()
            .unwrap();
        let download = download_and_verify(
            &client,
            &url,
            "test",
            "Program",
            &program,
            ChecksumAlgorithm::Sha256,
            "",
            DEFAULT_DOWNLOAD_TIMEOUT,
            DEFAULT_MAX_DOWNLOAD_BYTES,
        );
        let error = tokio::time::timeout(Duration::from_secs(20), download)
            .await
            .expect("the idle timeout ends it")
            .unwrap_err();
        assert!(error.starts_with("Failed to download Program"), "{error}");
        assert!(!program.exists());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn install_client_enforces_redirect_predicate_against_server() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use axum::Router;
        use axum::response::Redirect;
        use axum::routing::get;

        let blocked_hits = Arc::new(AtomicUsize::new(0));
        let hits = Arc::clone(&blocked_hits);
        let app = Router::new()
            .route("/to-ok", get(|| async { Redirect::temporary("/allowed") }))
            .route("/allowed", get(|| async { "ok" }))
            .route(
                "/to-blocked",
                get(|| async { Redirect::temporary("/forbidden") }),
            )
            .route(
                "/forbidden",
                get(move || {
                    hits.fetch_add(1, Ordering::SeqCst);
                    async { "nope" }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client =
            build_install_http_client_with_redirect("test", |next| next.path() != "/forbidden")
                .unwrap();
        let body = client
            .get(format!("{base}/to-ok"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(body, "ok");

        assert!(
            client
                .get(format!("{base}/to-blocked"))
                .send()
                .await
                .is_err()
        );
        assert_eq!(blocked_hits.load(Ordering::SeqCst), 0);
        server.abort();
    }
}

#[cfg(test)]
mod bounded_line_tests {
    use super::*;
    use tokio::io::{AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn read_bounded_line_enforces_limit_and_strips_crlf() {
        let mut reader = BufReader::with_capacity(2, &b"abcd\nefgh\r\n\r\n\nijkl"[..]);
        let mut buf = Vec::new();
        assert_eq!(
            read_bounded_line_into(&mut reader, &mut buf, 4)
                .await
                .unwrap()
                .as_deref(),
            Some("abcd")
        );
        assert_eq!(
            read_bounded_line_into(&mut reader, &mut buf, 4)
                .await
                .unwrap()
                .as_deref(),
            Some("efgh")
        );
        assert_eq!(
            read_bounded_line_into(&mut reader, &mut buf, 4)
                .await
                .unwrap()
                .as_deref(),
            Some("")
        );
        assert_eq!(
            read_bounded_line_into(&mut reader, &mut buf, 4)
                .await
                .unwrap()
                .as_deref(),
            Some("")
        );
        assert_eq!(
            read_bounded_line_into(&mut reader, &mut buf, 4)
                .await
                .unwrap()
                .as_deref(),
            Some("ijkl")
        );
        assert_eq!(
            read_bounded_line_into(&mut reader, &mut buf, 4)
                .await
                .unwrap(),
            None
        );

        for oversized in [
            &b"abcde\n"[..],
            &b"abcde\r\n"[..],
            &b"abcd\r"[..],
            &b"abcdefghij"[..],
            &b"abcd\r\r\n"[..],
        ] {
            let mut r = BufReader::with_capacity(3, oversized);
            let err = read_bounded_line(&mut r, 4)
                .await
                .expect_err("oversized line must fail");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[tokio::test]
    async fn read_bounded_line_into_is_cancel_safe_across_select() {
        let (mut writer, reader_half) = tokio::io::duplex(64);
        let mut reader = BufReader::new(reader_half);
        let mut buf = Vec::new();
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();

        writer.write_all(b"he").await.unwrap();
        tokio::task::yield_now().await;
        let _ = cancel_tx.send(());

        let cancelled;
        tokio::select! {
            biased;
            res = read_bounded_line_into(&mut reader, &mut buf, 16) => {
                panic!("unexpected completion before newline: {res:?}");
            }
            _ = cancel_rx => {
                cancelled = true;
            }
        }
        assert!(cancelled);
        assert_eq!(buf, b"he");

        writer.write_all(b"llo\r\n").await.unwrap();
        let line = read_bounded_line_into(&mut reader, &mut buf, 16)
            .await
            .unwrap();
        assert_eq!(line.as_deref(), Some("hello"));
        assert!(buf.is_empty());
    }

    #[tokio::test]
    async fn read_bounded_line_lossy_truncated_caps_and_drains() {
        let mut reader = BufReader::with_capacity(2, &b"abcdefghij\nnext\r\n\xff\xfeok\n"[..]);
        assert_eq!(
            read_bounded_line_lossy_truncated(&mut reader, 4)
                .await
                .unwrap()
                .as_deref(),
            Some("abcd")
        );
        assert_eq!(
            read_bounded_line_lossy_truncated(&mut reader, 4)
                .await
                .unwrap()
                .as_deref(),
            Some("next")
        );
        let lossy = read_bounded_line_lossy_truncated(&mut reader, 16)
            .await
            .unwrap()
            .unwrap();
        assert!(lossy.ends_with("ok") && lossy.contains('\u{FFFD}'));
        assert_eq!(
            read_bounded_line_lossy_truncated(&mut reader, 4)
                .await
                .unwrap(),
            None
        );
    }
}

#[cfg(test)]
mod blood_interop_tests;
