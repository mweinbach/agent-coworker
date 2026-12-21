use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use cowork_config::canonicalize_sync;
use cowork_config::sync::RwLock;
use cowork_sandbox::{
    SandboxCommand, SandboxErrorCode, SandboxExecutionRequest, SandboxManager, SandboxPolicy,
    SandboxRunner, SandboxType, get_env, host_platform, minimal_sandbox_env, scratch_roots,
    set_env,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, watch};
use url::Url;
use uuid::Uuid;

use crate::error::{EnvError, Result};
use crate::shell::{join_path_value, path_entry_matches, redact_secrets, split_path_value};

/// Availability state returned by `cowork/runtime/libreoffice/check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LibreOfficeCheckStatus {
    Available,
    Unavailable,
}

/// Optional conversion smoke-check metrics inside `LibreOfficeCapabilityDiagnostic`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LibreOfficeSmokeResult {
    pub ok: bool,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Wire-compatible payload returned under `result.status` by `cowork/runtime/libreoffice/check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LibreOfficeCapabilityDiagnostic {
    pub status: LibreOfficeCheckStatus,
    pub checked_at: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub smoke: Option<LibreOfficeSmokeResult>,
}

/// Configuration for the bounded, sandboxed `SofficeRunner` pool.
#[derive(Clone)]
pub struct SofficeRunnerConfig {
    pub max_concurrent: usize,
    pub default_timeout: Duration,
    pub sandbox_manager: SandboxManager,
    pub homedir: PathBuf,
}

/// Request parameters for a sandboxed headless LibreOffice conversion.
#[derive(Debug, Clone)]
pub struct SofficeConvertRequest {
    pub input_path: PathBuf,
    pub output_dir: PathBuf,
    pub convert_to: String,
    pub extra_args: Vec<String>,
    pub cwd: PathBuf,
    pub env: HashMap<String, String>,
    pub timeout: Option<Duration>,
}

/// Result of a sandboxed headless LibreOffice conversion.
#[derive(Debug, Clone)]
pub struct SofficeConvertResult {
    pub output_path: PathBuf,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
    pub sandbox: SandboxType,
    pub observed_pool_in_flight: usize,
}

/// Longest edge, in pixels, that managed `pdftoppm` may rasterize any page to (TS preview
/// `-scale-to 1600`). The bitmap a fixed `-r` resolution produces grows with the page's physical
/// size, so an oversized page could exhaust memory or temp space before any PNG byte limit runs.
pub const PDFTOPPM_MAX_LONG_EDGE_PX: u32 = 1600;

/// Request parameters for rendering PDF pages to PNG via managed `pdftoppm`.
#[derive(Debug, Clone)]
pub struct PdftoppmJobRequest {
    pub pdf_path: PathBuf,
    pub output_dir: PathBuf,
    pub first_page: Option<u32>,
    pub last_page: Option<u32>,
    pub cwd: PathBuf,
    pub env: HashMap<String, String>,
    pub timeout: Option<Duration>,
}

struct JobScratchGuard {
    dir: PathBuf,
}

impl JobScratchGuard {
    fn create(prefix: &str) -> Result<(Self, PathBuf, PathBuf)> {
        let scratch_base = scratch_roots(None)
            .into_iter()
            .next()
            .unwrap_or_else(std::env::temp_dir);
        std::fs::create_dir_all(&scratch_base)?;
        let canonical_base = canonicalize_sync(&scratch_base);
        let dir = canonical_base.join(format!("{prefix}{}", Uuid::new_v4().simple()));
        let profile_dir = dir.join("profile");
        let tmp_dir = dir.join("tmp");
        std::fs::create_dir_all(&profile_dir)?;
        std::fs::create_dir_all(&tmp_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&dir, &profile_dir, &tmp_dir] {
                if let Ok(m) = std::fs::metadata(p) {
                    let mut perms = m.permissions();
                    perms.set_mode(0o700);
                    let _ = std::fs::set_permissions(p, perms);
                }
            }
        }
        Ok((Self { dir }, profile_dir, tmp_dir))
    }

    fn path(&self) -> &Path {
        &self.dir
    }

    fn cleanup_now(&self) {
        if self.dir.exists() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

impl Drop for JobScratchGuard {
    fn drop(&mut self) {
        self.cleanup_now();
    }
}

struct InFlightCounterGuard {
    counter: Arc<AtomicUsize>,
}

impl Drop for InFlightCounterGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

struct ActiveCancelGuard {
    active_cancels: Arc<RwLock<HashMap<u64, watch::Sender<bool>>>>,
    job_id: u64,
}

impl ActiveCancelGuard {
    fn register(
        active_cancels: Arc<RwLock<HashMap<u64, watch::Sender<bool>>>>,
        job_id: u64,
    ) -> (Self, watch::Receiver<bool>) {
        let (cancel_tx, cancel_rx) = watch::channel(false);
        active_cancels.write().insert(job_id, cancel_tx);
        let guard = Self {
            active_cancels,
            job_id,
        };
        (guard, cancel_rx)
    }
}

impl Drop for ActiveCancelGuard {
    fn drop(&mut self) {
        let removed = self.active_cancels.write().remove(&self.job_id);
        if let Some(cancel_tx) = removed {
            let _ = cancel_tx.send(true);
        }
    }
}

const FORBIDDEN_SOFFICE_SCHEMES: [&str; 12] = [
    "macro:",
    "vnd.sun.star.script:",
    ".uno:",
    "slot:",
    "service:",
    "http://",
    "https://",
    "ftp://",
    "smb://",
    "dav://",
    "davs://",
    "file://",
];

fn validate_soffice_arg_token(raw: &str, idx: usize) -> Result<()> {
    if raw.contains('\0') {
        return Err(EnvError::SofficeForbiddenFlag(format!(
            "NUL byte in argument at index {idx}"
        )));
    }
    let arg = raw.trim();
    if arg.is_empty() {
        return Err(EnvError::SofficeForbiddenFlag(format!(
            "Empty argument at index {idx}"
        )));
    }
    let lower = arg.to_ascii_lowercase();
    for scheme in FORBIDDEN_SOFFICE_SCHEMES {
        if lower.starts_with(scheme) || lower.contains(&format!("={scheme}")) {
            return Err(EnvError::SofficeForbiddenFlag(format!(
                "Forbidden URI/macro scheme in argument {arg:?}"
            )));
        }
    }
    if lower.starts_with("-env:") || lower.starts_with("--env:") {
        return Err(EnvError::SofficeForbiddenFlag(format!(
            "Caller -env: overrides are forbidden ({arg:?})"
        )));
    }
    Ok(())
}

/// Validates a `--convert-to` value (`<ext>` or `<ext>:<filter>`), ensuring `<ext>` is a safe
/// single filename extension without path separators, traversal segments, or control chars.
fn validate_convert_to_value(raw: &str) -> Result<()> {
    validate_soffice_arg_token(raw, 0)?;
    let trimmed = raw.trim();
    if trimmed.starts_with('-') {
        return Err(EnvError::SofficeForbiddenFlag(format!(
            "Invalid --convert-to format {raw:?}"
        )));
    }
    let ext = trimmed.split(':').next().unwrap_or("").trim();
    if ext.is_empty()
        || ext.starts_with('.')
        || ext.contains("..")
        || ext.contains('/')
        || ext.contains('\\')
        || !ext
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(EnvError::SofficeForbiddenFlag(format!(
            "Invalid --convert-to target extension {raw:?}"
        )));
    }
    Ok(())
}

/// Strictly validates caller-supplied `soffice` arguments before spawn, rejecting interactive UI,
/// macro/script execution, printing, remote URLs, and `-env:UserInstallation` overrides.
pub fn validate_soffice_args(args: &[String]) -> Result<()> {
    let mut idx = 0usize;
    while idx < args.len() {
        validate_soffice_arg_token(&args[idx], idx)?;
        let arg = args[idx].trim();
        let lower = arg.to_ascii_lowercase();

        if arg.starts_with('-') {
            match lower.as_str() {
                "--version"
                | "-h"
                | "--help"
                | "--headless"
                | "--invisible"
                | "--nocrashreport"
                | "--nodefault"
                | "--nofirststartwizard"
                | "--nologo"
                | "--norestore"
                | "--nolockcheck"
                | "--cat" => {
                    idx += 1;
                }
                "--convert-to" | "--outdir" => {
                    let Some(val) = args.get(idx + 1) else {
                        return Err(EnvError::SofficeForbiddenFlag(format!(
                            "Flag {arg} requires a value"
                        )));
                    };
                    validate_soffice_arg_token(val, idx + 1)?;
                    if val.trim().starts_with('-') {
                        return Err(EnvError::SofficeForbiddenFlag(format!(
                            "Invalid value {val:?} for {arg}"
                        )));
                    }
                    if lower == "--convert-to" {
                        validate_convert_to_value(val)?;
                    }
                    idx += 2;
                }
                _ if lower.starts_with("--infilter=") => {
                    let val = arg.split_once('=').map(|(_, v)| v).unwrap_or("");
                    validate_soffice_arg_token(val, idx)?;
                    idx += 1;
                }
                _ if lower.starts_with("--convert-to=") => {
                    let val = arg.split_once('=').map(|(_, v)| v).unwrap_or("");
                    validate_convert_to_value(val)?;
                    idx += 1;
                }
                _ => {
                    return Err(EnvError::SofficeForbiddenFlag(format!(
                        "Disallowed LibreOffice flag {arg:?} (UI, macro, print, and socket modes are blocked)"
                    )));
                }
            }
        } else {
            idx += 1;
        }
    }
    Ok(())
}

/// Builds the `pdftoppm` argv for `req`: PNG output with every page's long edge scaled to
/// [`PDFTOPPM_MAX_LONG_EDGE_PX`] (TS `presentationPreview.ts` parity), the optional page range,
/// then the input PDF and output prefix.
pub fn build_pdftoppm_args(
    req: &PdftoppmJobRequest,
    pdf_path: &Path,
    output_prefix: &Path,
) -> Vec<String> {
    let mut args = vec![
        "-png".to_owned(),
        "-scale-to".to_owned(),
        PDFTOPPM_MAX_LONG_EDGE_PX.to_string(),
    ];
    if let Some(f) = req.first_page {
        args.push("-f".to_owned());
        args.push(f.to_string());
    }
    if let Some(l) = req.last_page {
        args.push("-l".to_owned());
        args.push(l.to_string());
    }
    args.push(pdf_path.to_string_lossy().into_owned());
    args.push(output_prefix.to_string_lossy().into_owned());
    args
}

/// Validates `pdftoppm` arguments before spawn: no empty/NUL arguments, no resolution flags that
/// would size the bitmap from the page's physical dimensions, and exactly one `-scale-to` no
/// larger than [`PDFTOPPM_MAX_LONG_EDGE_PX`].
pub fn validate_pdftoppm_args(args: &[String]) -> Result<()> {
    let mut scale_to: Option<u32> = None;
    let mut idx = 0;
    while idx < args.len() {
        let arg = &args[idx];
        if arg.is_empty() || arg.contains('\0') {
            return Err(EnvError::SofficeForbiddenFlag(
                "Invalid empty/NUL pdftoppm argument".to_owned(),
            ));
        }
        match arg.as_str() {
            "-r" | "-rx" | "-ry" | "-scale-to-x" | "-scale-to-y" => {
                return Err(EnvError::SofficeForbiddenFlag(format!(
                    "pdftoppm {arg} is not allowed; output is bounded by -scale-to"
                )));
            }
            "-scale-to" => {
                let value = args
                    .get(idx + 1)
                    .and_then(|v| v.parse::<u32>().ok())
                    .filter(|v| (1..=PDFTOPPM_MAX_LONG_EDGE_PX).contains(v));
                if value.is_none() || scale_to.is_some() {
                    return Err(EnvError::SofficeForbiddenFlag(format!(
                        "pdftoppm requires a single -scale-to between 1 and {PDFTOPPM_MAX_LONG_EDGE_PX}"
                    )));
                }
                scale_to = value;
                idx += 1;
            }
            _ => {}
        }
        idx += 1;
    }
    if scale_to.is_none() {
        return Err(EnvError::SofficeForbiddenFlag(format!(
            "pdftoppm requires -scale-to (at most {PDFTOPPM_MAX_LONG_EDGE_PX}) to bound the output bitmap"
        )));
    }
    Ok(())
}

fn resolve_managed_soffice(env: &HashMap<String, String>) -> Result<PathBuf> {
    let platform = host_platform();
    let Some(raw) = get_env(env, "COWORK_RUNTIME_SOFFICE", platform)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(EnvError::SofficeUnavailable(
            "COWORK_RUNTIME_SOFFICE is not configured in the active Cowork runtime.".to_owned(),
        ));
    };
    let path = PathBuf::from(raw);
    if !path.is_file() {
        return Err(EnvError::SofficeUnavailable(format!(
            "Managed LibreOffice launcher in active Cowork runtime does not exist: {}",
            path.display()
        )));
    }
    Ok(canonicalize_sync(&path))
}

fn resolve_managed_pdftoppm(env: &HashMap<String, String>) -> Result<PathBuf> {
    let platform = host_platform();
    if let Some(raw) = get_env(env, "COWORK_RUNTIME_PDFTOPPM", platform)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = PathBuf::from(raw);
        if p.is_file() {
            return Ok(canonicalize_sync(&p));
        }
    }
    if let Some(poppler_bin) = get_env(env, "COWORK_RUNTIME_POPPLER_BIN", platform)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let exe_name = if platform == "win32" {
            "pdftoppm.exe"
        } else {
            "pdftoppm"
        };
        let p = PathBuf::from(poppler_bin).join(exe_name);
        if p.is_file() {
            return Ok(canonicalize_sync(&p));
        }
    }
    Err(EnvError::SofficeUnavailable(
        "Managed pdftoppm binary is not configured in the active Cowork runtime.".to_owned(),
    ))
}

fn parse_libreoffice_version(output: &str) -> Option<String> {
    let re = Regex::new(r"(?i)LibreOffice(?:\s+Community)?\s+([0-9]+(?:\.[0-9A-Za-z-]+)+)").ok()?;
    re.captures(output)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_owned())
}

/// Removes every entry naming `dir` from the `PATH` value `path_value` (quote-aware win32 split,
/// tolerant of trailing separators, quoting, win32 `/` vs `\\` and case on case-insensitive
/// platforms), re-joining the remaining entries quote-safely.
fn strip_path_dir(path_value: &str, dir: &str, platform: &str) -> String {
    let kept: Vec<String> = split_path_value(path_value, platform)
        .into_iter()
        .filter(|entry| !path_entry_matches(entry, dir, platform))
        .collect();
    join_path_value(&kept, platform)
}

fn build_isolated_child_env(
    base_env: &HashMap<String, String>,
    scratch_home: &Path,
    scratch_tmp: &Path,
) -> HashMap<String, String> {
    let platform = host_platform();
    let mut env = minimal_sandbox_env(base_env, platform);

    // Ensure LibreOffice's private `program` dir is never on PATH.
    if let Some(lo_bin) = get_env(&env, "COWORK_RUNTIME_LIBREOFFICE_BINARY", platform)
        .and_then(|s| Path::new(s).parent())
        .map(|p| p.to_string_lossy().into_owned())
        && let Some(cur_path) = get_env(&env, "PATH", platform).map(str::to_owned)
    {
        set_env(
            &mut env,
            "PATH",
            strip_path_dir(&cur_path, &lo_bin, platform),
            platform,
        );
    }

    let tmp_str = scratch_tmp.to_string_lossy().into_owned();
    let home_str = scratch_home.to_string_lossy().into_owned();
    set_env(&mut env, "HOME", home_str.clone(), platform);
    set_env(&mut env, "TMPDIR", tmp_str.clone(), platform);
    set_env(&mut env, "TMP", tmp_str.clone(), platform);
    set_env(&mut env, "TEMP", tmp_str, platform);
    if platform == "win32" {
        set_env(&mut env, "USERPROFILE", home_str, platform);
    }
    set_env(
        &mut env,
        "SAL_DISABLE_SYNCHRONOUS_PRINTER_DETECTION",
        "1".to_owned(),
        platform,
    );
    set_env(&mut env, "SAL_USE_VCLPLUGIN", "svp".to_owned(), platform);
    env
}

/// Non-blocking bounded-concurrency pool executing headless LibreOffice (`soffice`) and `pdftoppm`
/// inside OS sandboxes with disposable per-invocation `-env:UserInstallation` profiles.
pub struct SofficeRunner {
    semaphore: Arc<Semaphore>,
    default_timeout: Duration,
    sandbox_runner: SandboxRunner,
    in_flight: Arc<AtomicUsize>,
    next_job_id: AtomicU64,
    active_cancels: Arc<RwLock<HashMap<u64, watch::Sender<bool>>>>,
    /// User home whose credential stores are hidden from every sandboxed run (see
    /// [`soffice_read_denied_roots`]).
    homedir: PathBuf,
}

fn push_unique_path(roots: &mut Vec<PathBuf>, path: PathBuf) {
    if !roots.contains(&path) {
        roots.push(path);
    }
}

fn append_cowork_home_denied_roots(roots: &mut Vec<PathBuf>, home: &Path) {
    let cowork_home = home.join(".cowork");
    for rel in [
        "auth",
        "config",
        "mobile-pairing",
        "sessions.db",
        "sessions.db-wal",
        "sessions.db-shm",
        "memory.sqlite",
        "memory.sqlite-wal",
        "memory.sqlite-shm",
    ] {
        push_unique_path(roots, cowork_home.join(rel));
    }
    for dir_name in [".ssh", ".aws", ".gnupg", ".kube", ".azure"] {
        push_unique_path(roots, home.join(dir_name));
    }
}

/// Discovers the enclosing git project root (handling both subdirectories and git worktrees
/// whose `.git` file points at `<main-repo>/.git/worktrees/<name>`).
fn discover_project_roots(cwd: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut cur = Some(cwd);
    let mut depth = 0usize;
    while let Some(dir) = cur {
        if depth > 64 {
            break;
        }
        depth += 1;
        let git_entry = dir.join(".git");
        if git_entry.is_dir() {
            push_unique_path(&mut found, dir.to_path_buf());
            break;
        }
        if git_entry.is_file() {
            push_unique_path(&mut found, dir.to_path_buf());
            if let Ok(raw) = std::fs::read_to_string(&git_entry)
                && let Some(gitdir_raw) = raw
                    .lines()
                    .find_map(|line| line.trim().strip_prefix("gitdir:"))
                    .map(str::trim)
            {
                let gitdir = if Path::new(gitdir_raw).is_absolute() {
                    PathBuf::from(gitdir_raw)
                } else {
                    dir.join(gitdir_raw)
                };
                // `<main>/.git/worktrees/<name>` -> parent of `.git` is `<main>`.
                if let Some(worktrees_dir) = gitdir.parent()
                    && worktrees_dir.file_name().and_then(|n| n.to_str()) == Some("worktrees")
                    && let Some(main_git_dir) = worktrees_dir.parent()
                    && let Some(main_repo) = main_git_dir.parent()
                {
                    push_unique_path(&mut found, main_repo.to_path_buf());
                }
            }
            break;
        }
        cur = dir.parent();
    }
    found
}

/// Credential directories and sensitive stores hidden from sandboxed LibreOffice / `pdftoppm` runs,
/// so a crafted document using linked sections, frames, or `file://` inclusions cannot render their
/// contents into a preview: `~/.cowork/{auth,config,mobile-pairing,sessions.db,memory.sqlite}`,
/// `<cwd>/.cowork/auth`, `<project>/.cowork/auth`, `COWORK_HOME_OVERRIDE` equivalents, and the
/// well-known SSH/cloud credential stores under `$HOME`.
pub fn soffice_read_denied_roots(homedir: &Path, cwd: &Path) -> Vec<PathBuf> {
    let mut env = HashMap::new();
    if let Ok(val) = std::env::var(cowork_config::COWORK_HOME_OVERRIDE_ENV)
        && !val.trim().is_empty()
    {
        env.insert(cowork_config::COWORK_HOME_OVERRIDE_ENV.to_owned(), val);
    }
    soffice_read_denied_roots_with_env(homedir, cwd, &env)
}

/// Variant of [`soffice_read_denied_roots`] that also honors `COWORK_HOME_OVERRIDE` from `env`.
pub fn soffice_read_denied_roots_with_env(
    homedir: &Path,
    cwd: &Path,
    env: &HashMap<String, String>,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    append_cowork_home_denied_roots(&mut roots, homedir);
    if let Some(override_home) = env
        .get(cowork_config::COWORK_HOME_OVERRIDE_ENV)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        append_cowork_home_denied_roots(&mut roots, Path::new(override_home));
    }
    push_unique_path(&mut roots, cwd.join(".cowork").join("auth"));
    for project_root in discover_project_roots(cwd) {
        push_unique_path(&mut roots, project_root.join(".cowork").join("auth"));
    }
    roots
}

impl SofficeRunner {
    pub fn new(cfg: SofficeRunnerConfig) -> Self {
        let permits = cfg.max_concurrent.max(1);
        Self {
            semaphore: Arc::new(Semaphore::new(permits)),
            default_timeout: cfg.default_timeout,
            sandbox_runner: SandboxRunner::new(cfg.sandbox_manager),
            in_flight: Arc::new(AtomicUsize::new(0)),
            next_job_id: AtomicU64::new(1),
            active_cancels: Arc::new(RwLock::new(HashMap::new())),
            homedir: cfg.homedir,
        }
    }

    /// Cancels all in-flight LibreOffice / `pdftoppm` child process groups immediately.
    pub async fn shutdown(&self) {
        let senders: Vec<_> = {
            let mut guard = self.active_cancels.write();
            guard.drain().map(|(_, tx)| tx).collect()
        };
        for tx in senders {
            let _ = tx.send(true);
        }
    }

    fn verify_full_sandbox_enforcement(&self, env: &HashMap<String, String>) -> Result<()> {
        let caps = self
            .sandbox_runner
            .manager()
            .detect_capabilities(Some(host_platform()), Some(env));
        let enforcement = caps.enforcement;
        if caps.backend == SandboxType::None
            || !enforcement.filesystem
            || !enforcement.network
            || !enforcement.process
            || !enforcement.integrity
        {
            return Err(EnvError::SofficeSandboxUnenforced(
                caps.warning.unwrap_or_else(|| {
                    "Host sandbox lacks full filesystem/network/process/integrity enforcement"
                        .to_owned()
                }),
            ));
        }
        Ok(())
    }

    /// Runs a headless LibreOffice document conversion inside the bounded pool and OS sandbox.
    pub async fn convert_document(
        &self,
        req: SofficeConvertRequest,
    ) -> Result<SofficeConvertResult> {
        let soffice_bin = resolve_managed_soffice(&req.env)?;
        validate_convert_to_value(&req.convert_to)?;

        let canonical_input = canonicalize_sync(&req.input_path);
        if !canonical_input.is_file() {
            return Err(EnvError::SofficeFailed(format!(
                "Input file does not exist: {}",
                req.input_path.display()
            )));
        }
        std::fs::create_dir_all(&req.output_dir)?;
        let canonical_outdir = canonicalize_sync(&req.output_dir);

        let mut user_args = req.extra_args.clone();
        user_args.extend([
            "--convert-to".to_owned(),
            req.convert_to.clone(),
            "--outdir".to_owned(),
            canonical_outdir.to_string_lossy().into_owned(),
            canonical_input.to_string_lossy().into_owned(),
        ]);
        validate_soffice_args(&user_args)?;

        let _permit = self
            .semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| EnvError::SofficeFailed("SofficeRunner pool closed".to_owned()))?;
        let active_now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        let _counter_guard = InFlightCounterGuard {
            counter: self.in_flight.clone(),
        };

        let (scratch_guard, profile_dir, tmp_dir) = JobScratchGuard::create("cowork-soffice-job-")?;
        let profile_url = Url::from_file_path(&profile_dir)
            .map(|u| u.to_string())
            .map_err(|_| {
                EnvError::SofficeFailed(format!(
                    "Failed building file:// URL for {}",
                    profile_dir.display()
                ))
            })?;

        let mut full_args = vec![
            "--headless".to_owned(),
            "--invisible".to_owned(),
            "--nocrashreport".to_owned(),
            "--nodefault".to_owned(),
            "--nofirststartwizard".to_owned(),
            "--nologo".to_owned(),
            "--norestore".to_owned(),
            format!("-env:UserInstallation={profile_url}"),
        ];
        full_args.extend(user_args);

        let policy = SandboxPolicy::WorkspaceWrite {
            writable_roots: vec![scratch_guard.path().to_path_buf(), canonical_outdir.clone()],
            writable_root_kinds: HashMap::new(),
            network: false,
        };
        let child_env = build_isolated_child_env(&req.env, scratch_guard.path(), &tmp_dir);
        self.verify_full_sandbox_enforcement(&req.env)?;

        let timeout = req.timeout.unwrap_or(self.default_timeout);
        let mut sreq = SandboxExecutionRequest::new(
            SandboxCommand::new(soffice_bin.to_string_lossy().into_owned(), full_args),
            policy,
            &req.cwd,
        );
        sreq.yolo = false;
        sreq.require_backend = true;
        sreq.timeout = Some(timeout);
        let read_denied_roots =
            soffice_read_denied_roots_with_env(&self.homedir, &req.cwd, &req.env);
        sreq.env_source = Some(req.env);
        sreq.child_env_source = Some(child_env.clone());
        sreq.extra_env = child_env;
        sreq.read_allowed_roots = vec![canonical_input.clone()];
        sreq.read_denied_roots = read_denied_roots;

        let job_id = self.next_job_id.fetch_add(1, Ordering::Relaxed);
        let (cancel_guard, cancel_rx) =
            ActiveCancelGuard::register(self.active_cancels.clone(), job_id);

        let started = Instant::now();
        let exec_res = self
            .sandbox_runner
            .run_with_approval(
                sreq,
                Some(cancel_rx),
                None::<fn(Option<&str>) -> std::future::Ready<bool>>,
            )
            .await;
        drop(cancel_guard);
        let duration_ms = started.elapsed().as_millis() as u64;

        // Clean up the temporary profile & scratch dir immediately now that the child process group has exited.
        scratch_guard.cleanup_now();

        if exec_res.error_code == Some(SandboxErrorCode::Timeout) {
            return Err(EnvError::SofficeTimeout {
                timeout_ms: timeout.as_millis() as u64,
            });
        }
        if exec_res.unsandboxed || exec_res.sandbox == SandboxType::None {
            return Err(EnvError::SofficeSandboxUnenforced(
                exec_res
                    .sandbox_warning
                    .unwrap_or_else(|| "LibreOffice conversion ran without OS sandbox".to_owned()),
            ));
        }
        if let Some(code) = exec_res.error_code {
            return Err(EnvError::SofficeFailed(format!(
                "Sandbox error ({code:?}): {}",
                redact_secrets(&exec_res.stderr)
            )));
        }
        if exec_res.exit_code != 0 {
            return Err(EnvError::SofficeFailed(format!(
                "soffice exited with code {}: {}",
                exec_res.exit_code,
                redact_secrets(exec_res.stderr.trim())
            )));
        }

        let target_ext = req
            .convert_to
            .split(':')
            .next()
            .unwrap_or(&req.convert_to)
            .trim();
        let stem = canonical_input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("output");
        let expected_out = canonical_outdir.join(format!("{stem}.{target_ext}"));
        if expected_out.parent() != Some(canonical_outdir.as_path())
            || !cowork_config::is_inside(&canonical_outdir, &expected_out)
        {
            return Err(EnvError::SofficeForbiddenFlag(format!(
                "Converted output path escapes output directory: {}",
                expected_out.display()
            )));
        }
        let is_regular_out = std::fs::symlink_metadata(&expected_out)
            .is_ok_and(|m| !m.file_type().is_symlink() && m.file_type().is_file());
        if !is_regular_out {
            return Err(EnvError::SofficeFailed(format!(
                "LibreOffice completed with exit 0 but did not produce {}",
                expected_out.display()
            )));
        }

        Ok(SofficeConvertResult {
            output_path: expected_out,
            stdout: exec_res.stdout,
            stderr: exec_res.stderr,
            duration_ms,
            sandbox: exec_res.sandbox,
            observed_pool_in_flight: active_now,
        })
    }

    /// Renders PDF pages to PNG images via managed `pdftoppm` inside the bounded pool and OS sandbox.
    pub async fn render_pdf_pages(&self, req: PdftoppmJobRequest) -> Result<Vec<PathBuf>> {
        let pdftoppm_bin = resolve_managed_pdftoppm(&req.env)?;
        let canonical_pdf = canonicalize_sync(&req.pdf_path);
        if !canonical_pdf.is_file() {
            return Err(EnvError::SofficeFailed(format!(
                "PDF file does not exist: {}",
                req.pdf_path.display()
            )));
        }
        std::fs::create_dir_all(&req.output_dir)?;
        let canonical_outdir = canonicalize_sync(&req.output_dir);

        let prefix = canonical_outdir.join("page");
        let args = build_pdftoppm_args(&req, &canonical_pdf, &prefix);
        validate_pdftoppm_args(&args)?;

        let _permit = self
            .semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| EnvError::SofficeFailed("SofficeRunner pool closed".to_owned()))?;
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let _counter_guard = InFlightCounterGuard {
            counter: self.in_flight.clone(),
        };

        let (scratch_guard, _, tmp_dir) = JobScratchGuard::create("cowork-pdftoppm-job-")?;
        let policy = SandboxPolicy::WorkspaceWrite {
            writable_roots: vec![scratch_guard.path().to_path_buf(), canonical_outdir.clone()],
            writable_root_kinds: HashMap::new(),
            network: false,
        };
        let child_env = build_isolated_child_env(&req.env, scratch_guard.path(), &tmp_dir);
        self.verify_full_sandbox_enforcement(&req.env)?;

        let timeout = req.timeout.unwrap_or(self.default_timeout);
        let mut sreq = SandboxExecutionRequest::new(
            SandboxCommand::new(pdftoppm_bin.to_string_lossy().into_owned(), args),
            policy,
            &req.cwd,
        );
        sreq.yolo = false;
        sreq.require_backend = true;
        sreq.timeout = Some(timeout);
        let read_denied_roots =
            soffice_read_denied_roots_with_env(&self.homedir, &req.cwd, &req.env);
        sreq.env_source = Some(req.env);
        sreq.child_env_source = Some(child_env.clone());
        sreq.extra_env = child_env;
        sreq.read_allowed_roots = vec![canonical_pdf.clone()];
        sreq.read_denied_roots = read_denied_roots;

        let job_id = self.next_job_id.fetch_add(1, Ordering::Relaxed);
        let (cancel_guard, cancel_rx) =
            ActiveCancelGuard::register(self.active_cancels.clone(), job_id);
        let exec_res = self
            .sandbox_runner
            .run_with_approval(
                sreq,
                Some(cancel_rx),
                None::<fn(Option<&str>) -> std::future::Ready<bool>>,
            )
            .await;
        drop(cancel_guard);
        scratch_guard.cleanup_now();

        if exec_res.error_code == Some(SandboxErrorCode::Timeout) {
            return Err(EnvError::SofficeTimeout {
                timeout_ms: timeout.as_millis() as u64,
            });
        }
        if exec_res.unsandboxed || exec_res.sandbox == SandboxType::None {
            return Err(EnvError::SofficeSandboxUnenforced(
                "pdftoppm ran without OS sandbox".to_owned(),
            ));
        }
        if exec_res.exit_code != 0 {
            return Err(EnvError::SofficeFailed(format!(
                "pdftoppm exited with code {}: {}",
                exec_res.exit_code,
                redact_secrets(exec_res.stderr.trim())
            )));
        }

        let mut pages: Vec<PathBuf> = std::fs::read_dir(&canonical_outdir)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("page-") && n.ends_with(".png"))
            })
            .collect();
        pages.sort();
        Ok(pages)
    }

    /// Executes the non-blocking `cowork/runtime/libreoffice/check` probe (`--version` and optional
    /// sandboxed HTML -> PDF smoke conversion).
    pub async fn check_capability(
        &self,
        cwd: &Path,
        env: &HashMap<String, String>,
        smoke: bool,
    ) -> LibreOfficeCapabilityDiagnostic {
        let checked_at = chrono::Utc::now().to_rfc3339();
        let soffice_bin = match resolve_managed_soffice(env) {
            Ok(p) => p,
            Err(err) => {
                return LibreOfficeCapabilityDiagnostic {
                    status: LibreOfficeCheckStatus::Unavailable,
                    checked_at,
                    message: redact_secrets(&err.to_string()),
                    version: None,
                    resolved_path: None,
                    smoke: None,
                };
            }
        };
        let resolved_str = soffice_bin.to_string_lossy().into_owned();

        // Run quick `--headless --version` probe inside isolated scratch profile.
        let version = match self.run_version_probe(&soffice_bin, cwd, env).await {
            Ok(ver) => ver,
            Err(err) => {
                let err_msg = redact_secrets(&err.to_string());
                return LibreOfficeCapabilityDiagnostic {
                    status: LibreOfficeCheckStatus::Unavailable,
                    checked_at,
                    message: format!("LibreOffice version probe failed: {err_msg}"),
                    version: None,
                    resolved_path: Some(resolved_str),
                    smoke: smoke.then_some(LibreOfficeSmokeResult {
                        ok: false,
                        duration_ms: 0,
                        size_bytes: None,
                        error: Some(err_msg),
                    }),
                };
            }
        };

        if !smoke {
            return LibreOfficeCapabilityDiagnostic {
                status: LibreOfficeCheckStatus::Available,
                checked_at,
                message: "Cowork's managed LibreOffice launcher responds to --version; UI and printing modes are blocked, but conversion readiness is unverified. Request a sandboxed conversion smoke check before relying on document rendering.".to_owned(),
                version,
                resolved_path: Some(resolved_str),
                smoke: None,
            };
        }

        let smoke_started = Instant::now();
        let Ok((smoke_scratch, _, _)) = JobScratchGuard::create("cowork-soffice-smoke-") else {
            return LibreOfficeCapabilityDiagnostic {
                status: LibreOfficeCheckStatus::Unavailable,
                checked_at,
                message:
                    "Failed allocating isolated scratch directory for LibreOffice smoke check."
                        .to_owned(),
                version,
                resolved_path: Some(resolved_str),
                smoke: Some(LibreOfficeSmokeResult {
                    ok: false,
                    duration_ms: smoke_started.elapsed().as_millis() as u64,
                    size_bytes: None,
                    error: Some("Failed creating smoke scratch directory".to_owned()),
                }),
            };
        };

        let smoke_in = smoke_scratch.path().join("cowork-soffice-smoke.html");
        let smoke_out_dir = smoke_scratch.path().join("out");
        let _ = std::fs::create_dir_all(&smoke_out_dir);
        let _ = std::fs::write(
            &smoke_in,
            "<!doctype html><html><body><p>Cowork LibreOffice smoke check</p></body></html>\n",
        );

        let conv_res = self
            .convert_document(SofficeConvertRequest {
                input_path: smoke_in,
                output_dir: smoke_out_dir,
                convert_to: "pdf".to_owned(),
                extra_args: Vec::new(),
                cwd: cwd.to_path_buf(),
                env: env.clone(),
                timeout: Some(Duration::from_secs(20)),
            })
            .await;

        match conv_res {
            Ok(done) => {
                let size_bytes = std::fs::metadata(&done.output_path)
                    .map(|m| m.len())
                    .unwrap_or(0);
                smoke_scratch.cleanup_now();
                if size_bytes == 0 {
                    LibreOfficeCapabilityDiagnostic {
                        status: LibreOfficeCheckStatus::Unavailable,
                        checked_at,
                        message: "LibreOffice smoke conversion produced an empty PDF.".to_owned(),
                        version,
                        resolved_path: Some(resolved_str),
                        smoke: Some(LibreOfficeSmokeResult {
                            ok: false,
                            duration_ms: done.duration_ms,
                            size_bytes: None,
                            error: Some("Produced 0-byte PDF".to_owned()),
                        }),
                    }
                } else {
                    LibreOfficeCapabilityDiagnostic {
                        status: LibreOfficeCheckStatus::Available,
                        checked_at,
                        message: "Cowork's managed LibreOffice launcher completed a sandboxed headless PDF conversion smoke check.".to_owned(),
                        version,
                        resolved_path: Some(resolved_str),
                        smoke: Some(LibreOfficeSmokeResult {
                            ok: true,
                            duration_ms: done.duration_ms,
                            size_bytes: Some(size_bytes),
                            error: None,
                        }),
                    }
                }
            }
            Err(err) => {
                let elapsed = smoke_started.elapsed().as_millis() as u64;
                smoke_scratch.cleanup_now();
                let err_str = redact_secrets(&err.to_string());
                LibreOfficeCapabilityDiagnostic {
                    status: LibreOfficeCheckStatus::Unavailable,
                    checked_at,
                    message: format!("LibreOffice conversion smoke check failed: {err_str}"),
                    version,
                    resolved_path: Some(resolved_str),
                    smoke: Some(LibreOfficeSmokeResult {
                        ok: false,
                        duration_ms: elapsed,
                        size_bytes: None,
                        error: Some(err_str),
                    }),
                }
            }
        }
    }

    async fn run_version_probe(
        &self,
        soffice_bin: &Path,
        cwd: &Path,
        env: &HashMap<String, String>,
    ) -> Result<Option<String>> {
        let _permit = self
            .semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| EnvError::SofficeFailed("SofficeRunner pool closed".to_owned()))?;
        let (scratch_guard, profile_dir, tmp_dir) = JobScratchGuard::create("cowork-soffice-ver-")?;
        let profile_url = Url::from_file_path(&profile_dir)
            .map(|u| u.to_string())
            .unwrap_or_else(|_| format!("file://{}", profile_dir.to_string_lossy()));

        let args = vec![
            "--headless".to_owned(),
            format!("-env:UserInstallation={profile_url}"),
            "--version".to_owned(),
        ];
        let policy = SandboxPolicy::WorkspaceWrite {
            writable_roots: vec![scratch_guard.path().to_path_buf()],
            writable_root_kinds: HashMap::new(),
            network: false,
        };
        let child_env = build_isolated_child_env(env, scratch_guard.path(), &tmp_dir);

        let mut req = SandboxExecutionRequest::new(
            SandboxCommand::new(soffice_bin.to_string_lossy().into_owned(), args),
            policy,
            cwd,
        );
        req.yolo = false;
        req.require_backend = false;
        req.timeout = Some(Duration::from_secs(10));
        req.env_source = Some(env.clone());
        req.child_env_source = Some(child_env.clone());
        req.extra_env = child_env;
        req.read_denied_roots = soffice_read_denied_roots_with_env(&self.homedir, cwd, env);

        // `require_backend = false`: this fixed `--headless --version` probe (TS runs it
        // unsandboxed) may fall back to running unsandboxed on hosts without an enforcing OS
        // sandbox backend, so availability is still reported. Conversions and renders keep
        // `require_backend = true` and never take this fallback.
        let res = self
            .sandbox_runner
            .run_with_approval(req, None, Some(|_: Option<&str>| std::future::ready(true)))
            .await;
        scratch_guard.cleanup_now();

        if res.exit_code != 0 {
            return Err(EnvError::SofficeFailed(format!(
                "soffice --version exited with {}: {}",
                res.exit_code,
                res.stderr.trim()
            )));
        }
        let combined = format!("{}\n{}", res.stdout, res.stderr);
        Ok(parse_libreoffice_version(&combined))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_path_dir_normalizes_before_comparing() {
        let win = strip_path_dir(
            r#"C:\Windows;c:/LO/Program/;"C:\lo\program";"C:\odd;dir";C:\Tools"#,
            r"C:\LO\program",
            "win32",
        );
        assert_eq!(
            split_path_value(&win, "win32"),
            [r"C:\Windows", r"C:\odd;dir", r"C:\Tools"]
        );
        let mac = strip_path_dir(
            "/usr/bin:/Apps/LO/Program/:/apps/lo/program:/bin",
            "/Apps/LO/program",
            "darwin",
        );
        assert_eq!(mac, "/usr/bin:/bin");
        let linux = strip_path_dir(
            "/usr/bin:/lo/program/:/LO/program:/bin",
            "/lo/program",
            "linux",
        );
        assert_eq!(linux, "/usr/bin:/LO/program:/bin");
    }

    #[test]
    fn active_cancel_guard_removes_and_signals_on_drop() {
        let active_cancels = Arc::new(RwLock::new(HashMap::new()));
        let (guard, cancel_rx) = ActiveCancelGuard::register(active_cancels.clone(), 42);
        assert!(active_cancels.read().contains_key(&42));
        assert!(!*cancel_rx.borrow());

        drop(guard);
        assert!(!active_cancels.read().contains_key(&42));
        assert!(*cancel_rx.borrow());
    }

    #[test]
    fn active_cancel_guard_drop_after_shutdown_clear_preserves_newer_jobs() {
        let active_cancels = Arc::new(RwLock::new(HashMap::new()));
        let (guard, cancel_rx) = ActiveCancelGuard::register(active_cancels.clone(), 7);
        for tx in active_cancels.read().values() {
            let _ = tx.send(true);
        }
        active_cancels.write().clear();
        let (_other, _other_rx) = ActiveCancelGuard::register(active_cancels.clone(), 8);

        drop(guard);
        assert!(!active_cancels.read().contains_key(&7));
        assert!(active_cancels.read().contains_key(&8));
        assert!(*cancel_rx.borrow());
    }
}
