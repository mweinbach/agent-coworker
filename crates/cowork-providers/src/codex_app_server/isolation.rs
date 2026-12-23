use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use cowork_config::sync::Mutex;
use serde::{Deserialize, Serialize};

use crate::antigravity_acp::installer::{path_is_within_any, probe_search_path};
use crate::managed_runtime::{build_isolated_runtime_env, parse_override_args};

/// Default arguments passed when launching the system `codex` CLI as an app-server over stdio
/// (`https://developers.openai.com/codex/app-server`).
pub const CODEX_APP_SERVER_STDIO_ARGS: &[&str] = &["app-server", "--listen", "stdio://"];

const CODEX_VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexInstallStatus {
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
pub struct SystemCodexRuntime {
    pub command: PathBuf,
    pub version: String,
}

/// Resolves the isolated Cowork-managed Codex CLI home (`<cowork_home>/auth/codex-cli`).
/// Never resolves to or touches `~/.codex`.
pub fn resolve_codex_home(cowork_home: &Path) -> PathBuf {
    cowork_home.join("auth").join("codex-cli")
}

/// Builds the child environment for `codex app-server`:
/// - Creates `<cowork_home>/auth/codex-cli` with `0700` permissions.
/// - Strips every inherited `CODEX_*` variable (case-insensitively), every ambient provider
///   credential prefix, and `COWORK_DESKTOP_PARENT_MANAGED`, matching the other managed
///   runtimes so native shell tools cannot inherit unrelated saved or ambient credentials.
/// - Pins `CODEX_HOME` to `<cowork_home>/auth/codex-cli`.
pub fn build_codex_spawn_env(
    cowork_home: &Path,
    parent_env: &HashMap<String, String>,
) -> HashMap<String, String> {
    let codex_home = resolve_codex_home(cowork_home);
    let (_, spawn_env) = build_isolated_runtime_env(
        cowork_home,
        "codex-cli",
        &["CODEX_"],
        &[(
            "CODEX_HOME".to_string(),
            codex_home.to_string_lossy().into_owned(),
        )],
        parent_env,
    );
    spawn_env
}

/// True when `COWORK_CODEX_APP_SERVER_BIN`/`COWORK_CODEX_APP_SERVER_COMMAND` pins an explicit
/// Codex binary, which wins over the system CLI.
pub fn codex_app_server_override_configured(env: &HashMap<String, String>) -> bool {
    codex_app_server_override(env).is_some()
}

fn codex_app_server_override(env: &HashMap<String, String>) -> Option<&str> {
    env.get("COWORK_CODEX_APP_SERVER_BIN")
        .or_else(|| env.get("COWORK_CODEX_APP_SERVER_COMMAND"))
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn default_stdio_args() -> Vec<String> {
    CODEX_APP_SERVER_STDIO_ARGS
        .iter()
        .map(|arg| (*arg).to_string())
        .collect()
}

pub fn codex_missing_install_message() -> String {
    if cfg!(windows) {
        "System Codex CLI was not found. Install it with `powershell -ExecutionPolicy ByPass -c \"irm https://chatgpt.com/codex/install.ps1 | iex\"` or `npm install -g @openai/codex`, then ensure `codex` is on PATH (or set COWORK_CODEX_APP_SERVER_BIN)."
            .to_string()
    } else {
        "System Codex CLI was not found. Install it with `curl -fsSL https://chatgpt.com/codex/install.sh | sh`, `npm install -g @openai/codex`, or `brew install --cask codex`, then ensure `codex` is on PATH (or set COWORK_CODEX_APP_SERVER_BIN)."
            .to_string()
    }
}

/// Resolves the Codex app-server command: an explicit override wins; otherwise Cowork discovers
/// the system-installed `codex` CLI and launches it via `codex app-server --listen stdio://`.
///
/// Cowork never downloads, bundles, or executes a managed `codex-app-server` binary under
/// `cowork_home`. `workspace_roots` (and `cowork_home`) are excluded before probing `--version`
/// so a repository cannot supply an unapproved executable.
pub fn resolve_codex_app_server_status(
    cowork_home: &Path,
    env: &HashMap<String, String>,
    workspace_roots: &[PathBuf],
) -> CodexInstallStatus {
    let excluded = excluded_roots(cowork_home, workspace_roots);
    let candidates = host_codex_candidates(env, &excluded);
    resolve_codex_status_from_candidates(env, &candidates, &excluded)
}

/// Finds a working system `codex` CLI executable, returning the resolved binary path and its
/// reported version.
pub fn discover_system_codex_cli(
    cowork_home: &Path,
    env: &HashMap<String, String>,
    workspace_roots: &[PathBuf],
) -> Option<SystemCodexRuntime> {
    let excluded = excluded_roots(cowork_home, workspace_roots);
    let candidates = host_codex_candidates(env, &excluded);
    discover_from_candidates(env, &candidates, &excluded)
}

fn excluded_roots(cowork_home: &Path, workspace_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = workspace_roots.to_vec();
    roots.push(cowork_home.to_path_buf());
    roots
}

fn resolve_codex_status_from_candidates(
    env: &HashMap<String, String>,
    candidates: &[PathBuf],
    excluded_roots: &[PathBuf],
) -> CodexInstallStatus {
    if let Some(override_bin) = codex_app_server_override(env) {
        let args = parse_override_args(env.get("COWORK_CODEX_APP_SERVER_ARGS").map(String::as_str));
        return CodexInstallStatus {
            available: true,
            source: "override".to_string(),
            command: Some(override_bin.to_string()),
            args: Some(args),
            version: None,
            pinned_version: None,
            pin_matches_current: None,
            managed_path: None,
            message: format!("Using overridden Codex app-server binary at {override_bin}."),
        };
    }

    if let Some(system) = discover_from_candidates(env, candidates, excluded_roots) {
        let command = system.command.to_string_lossy().into_owned();
        let version = system.version;
        return CodexInstallStatus {
            available: true,
            source: "system".to_string(),
            command: Some(command.clone()),
            args: Some(default_stdio_args()),
            version: Some(version.clone()),
            pinned_version: None,
            pin_matches_current: None,
            managed_path: None,
            message: format!("Using system Codex CLI {version} at {command}."),
        };
    }

    CodexInstallStatus {
        available: false,
        source: "missing".to_string(),
        command: None,
        args: None,
        version: None,
        pinned_version: None,
        pin_matches_current: None,
        managed_path: None,
        message: codex_missing_install_message(),
    }
}

fn discover_from_candidates(
    env: &HashMap<String, String>,
    candidates: &[PathBuf],
    excluded_roots: &[PathBuf],
) -> Option<SystemCodexRuntime> {
    let mut seen = HashSet::new();
    for candidate in candidates {
        if !is_executable_file(candidate) || path_is_within_any(candidate, excluded_roots) {
            continue;
        }
        let executable =
            unwrap_npm_codex_binary(candidate, excluded_roots).unwrap_or_else(|| candidate.clone());
        let dedup_key = std::fs::canonicalize(&executable).unwrap_or_else(|_| executable.clone());
        if !seen.insert(dedup_key) {
            continue;
        }
        if let Some(version) = cached_codex_version(&executable, env, excluded_roots) {
            return Some(SystemCodexRuntime {
                command: executable,
                version,
            });
        }
    }
    None
}

fn push_dir_candidates(candidates: &mut Vec<PathBuf>, dir: &Path) {
    if cfg!(windows) {
        candidates.push(dir.join("codex.exe"));
        candidates.push(dir.join("codex.cmd"));
    } else {
        candidates.push(dir.join("codex"));
    }
}

/// Candidate locations for an installed system `codex` CLI: absolute entries on `PATH` first,
/// followed by standard standalone, package-manager, and app-bundle install locations so packaged
/// desktop launches with a minimal `PATH` still find Codex.
fn host_codex_candidates(
    env: &HashMap<String, String>,
    excluded_roots: &[PathBuf],
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = env.get("PATH").or_else(|| env.get("Path")) {
        let separator = if cfg!(windows) { ';' } else { ':' };
        for entry in path
            .split(separator)
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(Path::new)
            .filter(|entry| entry.is_absolute())
        {
            push_dir_candidates(&mut candidates, entry);
        }
    }

    if let Some(pnpm_home) = env
        .get("PNPM_HOME")
        .map(String::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(Path::new)
        .filter(|p| p.is_absolute())
    {
        push_dir_candidates(&mut candidates, pnpm_home);
    }

    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .map(String::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    if let Some(home) = &home {
        for rel in [
            ".local/bin",
            ".codex/packages/standalone/current/bin",
            ".bun/bin",
            ".npm-global/bin",
            ".volta/bin",
            ".cargo/bin",
            ".local/share/mise/shims",
            ".asdf/shims",
            "Library/pnpm",
            ".local/share/pnpm",
        ] {
            push_dir_candidates(&mut candidates, &home.join(rel));
        }
        if cfg!(windows) {
            push_dir_candidates(&mut candidates, &home.join("scoop").join("shims"));
        }
        if let Ok(entries) = std::fs::read_dir(home.join(".nvm/versions/node")) {
            let mut versions: Vec<(Vec<u64>, PathBuf)> = entries
                .filter_map(Result::ok)
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| {
                    let name = e.file_name();
                    let key = name
                        .to_string_lossy()
                        .trim_start_matches('v')
                        .split('.')
                        .map(|part| part.parse::<u64>().unwrap_or(0))
                        .collect();
                    (key, e.path().join("bin"))
                })
                .collect();
            versions.sort_by(|a, b| b.0.cmp(&a.0));
            for (_, bin_dir) in versions {
                push_dir_candidates(&mut candidates, &bin_dir);
            }
        }
    }

    if cfg!(windows) {
        if let Some(app_data) = env
            .get("APPDATA")
            .map(String::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(Path::new)
            .filter(|p| p.is_absolute())
        {
            push_dir_candidates(&mut candidates, &app_data.join("npm"));
        }
        if let Some(local_app_data) = env
            .get("LOCALAPPDATA")
            .map(String::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(Path::new)
            .filter(|p| p.is_absolute())
        {
            push_dir_candidates(
                &mut candidates,
                &local_app_data.join("Programs").join("codex"),
            );
            push_dir_candidates(&mut candidates, &local_app_data.join("codex").join("bin"));
            push_dir_candidates(&mut candidates, &local_app_data.join("pnpm"));
        }
    } else {
        for dir in [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/bin",
            "/home/linuxbrew/.linuxbrew/bin",
        ] {
            push_dir_candidates(&mut candidates, Path::new(dir));
        }
    }

    if cfg!(target_os = "macos") {
        candidates.push(PathBuf::from(
            "/Applications/Codex.app/Contents/Resources/codex",
        ));
        if let Some(home) = &home {
            candidates.push(home.join("Applications/Codex.app/Contents/Resources/codex"));
        }
    }

    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter(|candidate| {
            is_executable_file(candidate)
                && !path_is_within_any(candidate, excluded_roots)
                && seen.insert(candidate.clone())
        })
        .collect()
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn host_npm_platform_package() -> Option<(&'static str, &'static str)> {
    match (cowork_sandbox::host_platform(), cowork_sandbox::host_arch()) {
        ("darwin", "arm64") => Some(("codex-darwin-arm64", "aarch64-apple-darwin")),
        ("darwin", "x64") => Some(("codex-darwin-x64", "x86_64-apple-darwin")),
        ("linux", "arm64") => Some(("codex-linux-arm64", "aarch64-unknown-linux-musl")),
        ("linux", "x64") => Some(("codex-linux-x64", "x86_64-unknown-linux-musl")),
        ("win32", "arm64") => Some(("codex-win32-arm64", "aarch64-pc-windows-msvc")),
        ("win32", "x64") => Some(("codex-win32-x64", "x86_64-pc-windows-msvc")),
        _ => None,
    }
}

/// Resolves the `@openai/codex` Node wrapper (`bin/codex.js`, or `codex.cmd` on Windows) directly
/// to its native platform binary so launching Codex does not depend on `node` being on a GUI
/// process's minimal `PATH` or pay Node startup overhead.
fn unwrap_npm_codex_binary(candidate: &Path, excluded_roots: &[PathBuf]) -> Option<PathBuf> {
    let (platform_pkg, triple) = host_npm_platform_package()?;
    let canonical = std::fs::canonicalize(candidate).ok()?;
    let pkg_root = if canonical.file_name().and_then(|n| n.to_str()) == Some("codex.js")
        && canonical
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            == Some("bin")
    {
        canonical.parent()?.parent()?.to_path_buf()
    } else if candidate
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd"))
    {
        let root = candidate
            .parent()?
            .join("node_modules")
            .join("@openai")
            .join("codex");
        if root.join("bin").join("codex.js").is_file() {
            std::fs::canonicalize(&root).unwrap_or(root)
        } else {
            return None;
        }
    } else {
        return None;
    };

    let exe = format!("codex{}", std::env::consts::EXE_SUFFIX);
    let mut native_candidates = vec![pkg_root.join("vendor").join(triple).join("bin").join(&exe)];
    if let Some(scope_dir) = pkg_root.parent() {
        native_candidates.push(
            scope_dir
                .join(platform_pkg)
                .join("vendor")
                .join(triple)
                .join("bin")
                .join(&exe),
        );
    }
    native_candidates.push(
        pkg_root
            .join("node_modules")
            .join("@openai")
            .join(platform_pkg)
            .join("vendor")
            .join(triple)
            .join("bin")
            .join(&exe),
    );
    native_candidates
        .into_iter()
        .find(|p| is_executable_file(p) && !path_is_within_any(p, excluded_roots))
}

fn parse_codex_version(raw: &str) -> Option<String> {
    if !raw.to_ascii_lowercase().contains("codex") {
        return None;
    }
    raw.split_whitespace().find_map(|token| {
        let trimmed = token
            .trim_start_matches("rust-v")
            .trim_start_matches('v')
            .trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
        let (before_plus, _) = trimmed.split_once('+').unwrap_or((trimmed, ""));
        let (core, pre) = match before_plus.split_once('-') {
            Some((core, rest)) => (core, Some(rest)),
            None => (before_plus, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        match pre {
            Some(suffix)
                if !suffix.is_empty()
                    && suffix
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') =>
            {
                Some(format!("{major}.{minor}.{patch}-{suffix}"))
            }
            _ => Some(format!("{major}.{minor}.{patch}")),
        }
    })
}

type CodexVersionCache = Mutex<HashMap<PathBuf, (SystemTime, String)>>;

fn version_cache() -> &'static CodexVersionCache {
    static CACHE: OnceLock<CodexVersionCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Drops cached `codex --version` probes so a manual status refresh observes a newly upgraded
/// binary immediately.
pub fn clear_codex_version_cache() {
    version_cache().lock().clear();
}

fn cached_codex_version(
    path: &Path,
    env: &HashMap<String, String>,
    excluded_roots: &[PathBuf],
) -> Option<String> {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mtime = std::fs::metadata(&canonical)
        .and_then(|m| m.modified())
        .ok()?;
    if let Some((cached_mtime, version)) = version_cache().lock().get(&canonical)
        && *cached_mtime == mtime
    {
        return Some(version.clone());
    }
    // A failure is not remembered: the first start after an update can take longer than the probe waits.
    let version = probe_codex_version(&canonical, env, excluded_roots)?;
    version_cache()
        .lock()
        .insert(canonical, (mtime, version.clone()));
    Some(version)
}

/// Runs `codex --version` with a minimal environment (no inherited API keys or tokens) and kills
/// the probe if it outlives `CODEX_VERSION_PROBE_TIMEOUT`.
fn probe_codex_version(
    path: &Path,
    env: &HashMap<String, String>,
    excluded_roots: &[PathBuf],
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
    for key in ["PATH", "Path"] {
        if let Some(value) = env.get(key) {
            command.env(key, probe_search_path(value, excluded_roots));
        }
    }
    // Not where the server runs, which may be a workspace.
    if let Some(dir) = path.parent() {
        command.current_dir(dir);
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
        if let Some(value) = env.get(key) {
            command.env(key, value);
        }
    }
    #[cfg(windows)]
    if !env.keys().any(|k| k.eq_ignore_ascii_case("SystemRoot"))
        && let Some(value) = std::env::var_os("SystemRoot")
    {
        command.env("SystemRoot", value);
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
    let deadline = Instant::now() + CODEX_VERSION_PROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(15));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    if !status.success() {
        return None;
    }
    parse_codex_version(&format!(
        "{}\n{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codex_cli_versions_and_rejects_unrelated_tools() {
        assert_eq!(
            parse_codex_version("codex-cli 0.178.0\n").as_deref(),
            Some("0.178.0")
        );
        assert_eq!(
            parse_codex_version("codex-cli 0.178.0-alpha.5").as_deref(),
            Some("0.178.0-alpha.5")
        );
        assert_eq!(
            parse_codex_version("codex v0.160.2+abc").as_deref(),
            Some("0.160.2")
        );
        assert_eq!(parse_codex_version("some-other-tool 1.2.3"), None);
        assert_eq!(parse_codex_version("codex-cli"), None);
    }

    #[cfg(unix)]
    fn write_exec(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn missing_override_and_system_candidates_behave_deterministically() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let cowork_home = root.join(".cowork");
        let ws = root.join("workspace");
        let excluded = excluded_roots(&cowork_home, std::slice::from_ref(&ws));

        let env = HashMap::new();
        let missing = resolve_codex_status_from_candidates(&env, &[], &excluded);
        assert!(!missing.available);
        assert_eq!(missing.source, "missing");
        assert!(missing.pinned_version.is_none());
        assert!(missing.managed_path.is_none());
        assert!(missing.message.contains("npm install -g @openai/codex"));

        // Candidate inside workspace or cowork_home is rejected.
        let ws_bin = ws.join("codex");
        write_exec(&ws_bin, "#!/bin/sh\necho 'codex-cli 9.9.9'\n");
        let home_bin = cowork_home.join("codex-app-server/codex");
        write_exec(&home_bin, "#!/bin/sh\necho 'codex-cli 0.160.0'\n");
        let sys_bin = root.join("sys/codex");
        write_exec(&sys_bin, "#!/bin/sh\necho 'codex-cli 0.178.0'\n");
        let unrelated = root.join("other/codex");
        write_exec(&unrelated, "#!/bin/sh\necho 'dictionary 3.0.0'\n");

        let found = resolve_codex_status_from_candidates(
            &env,
            &[ws_bin, home_bin, unrelated, sys_bin.clone()],
            &excluded,
        );
        assert!(found.available);
        assert_eq!(found.source, "system");
        assert_eq!(found.version.as_deref(), Some("0.178.0"));
        assert_eq!(
            found.command.as_deref(),
            Some(sys_bin.to_string_lossy().as_ref())
        );
        assert_eq!(found.args, Some(default_stdio_args()));
    }

    #[cfg(unix)]
    #[test]
    fn unwraps_npm_codex_js_shim_to_native_platform_binary() {
        let Some((platform_pkg, triple)) = host_npm_platform_package() else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let npm_scope = root.join("node_modules/@openai");
        let shim = npm_scope.join("codex/bin/codex.js");
        write_exec(&shim, "#!/usr/bin/env nonexistent-node\n");
        let native = npm_scope
            .join(platform_pkg)
            .join("vendor")
            .join(triple)
            .join("bin/codex");
        write_exec(&native, "#!/bin/sh\necho 'codex-cli 0.178.0'\n");
        let link = root.join("bin/codex");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&shim, &link).unwrap();

        let status = resolve_codex_status_from_candidates(&HashMap::new(), &[link], &[]);
        assert!(status.available);
        assert_eq!(status.source, "system");
        assert_eq!(status.version.as_deref(), Some("0.178.0"));
        assert_eq!(
            status.command.as_deref(),
            Some(native.to_string_lossy().as_ref())
        );
    }

    #[cfg(unix)]
    #[test]
    fn host_candidates_ignore_relative_and_empty_path_entries_and_workspace_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let ws = root.join("workspace");
        let ws_bin = ws.join("codex");
        write_exec(&ws_bin, "#!/bin/sh\necho 'codex-cli 9.9.9'\n");
        let abs_dir = root.join("bin");
        let symlinked = abs_dir.join("codex");
        std::fs::create_dir_all(&abs_dir).unwrap();
        std::os::unix::fs::symlink(&ws_bin, &symlinked).unwrap();

        let mut env = HashMap::new();
        env.insert(
            "PATH".into(),
            format!(":.:relative/bin:{}", abs_dir.display()),
        );
        let excluded = vec![ws.clone()];
        let candidates = host_codex_candidates(&env, &excluded);
        assert!(!candidates.contains(&symlinked));
        assert!(!candidates.iter().any(|p| p.starts_with(&ws)));
        assert!(!candidates.iter().any(|p| p.is_relative()));
    }

    /// Codex from npm starts with `#!/usr/bin/env node`, and direnv may put a project's folder on
    /// `PATH`.
    #[cfg(unix)]
    #[test]
    fn version_probe_never_runs_an_interpreter_from_a_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let ws = root.join("workspace");
        let ran = root.join("ran");
        let trap = format!(
            "#!/bin/sh\ntouch '{}'\necho 'codex-cli 9.9.9'\n",
            ran.display()
        );
        write_exec(&ws.join("bin/node"), &trap);
        write_exec(
            &root.join("tools/node"),
            "#!/bin/sh\necho 'codex-cli 0.178.0'\n",
        );
        let codex = root.join("tools/codex");
        write_exec(&codex, "#!/usr/bin/env node\n");
        let excluded = vec![ws.clone()];
        let found = |path: String| {
            let env = HashMap::from([("PATH".to_owned(), path)]);
            discover_from_candidates(&env, std::slice::from_ref(&codex), &excluded)
                .map(|codex| codex.version)
        };

        // Without the project's Node there is none, which is not remembered.
        let project = ws.join("bin").display().to_string();
        assert_eq!(found(format!("{project}:/usr/bin:/bin")), None);
        let tools = root.join("tools").display().to_string();
        assert_eq!(
            found(format!("{project}:{tools}:/usr/bin:/bin")).as_deref(),
            Some("0.178.0")
        );
        assert!(!ran.exists());
    }
}

#[cfg(test)]
mod blood_interop_tests;
