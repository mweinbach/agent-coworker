//! Ask the installed clients whether they can use their own sign-in. Never read or
//! import a client's tokens, start a login, install software, or send a model prompt.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use cowork_config::ProviderName;
use cowork_config::sync::Mutex;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use crate::antigravity_acp::{
    antigravity_adc_requested, build_antigravity_acp_spawn_env, installer::path_is_within_any,
    resolve_antigravity_acp_status,
};
use crate::claude_sdk::{build_claude_sdk_spawn_env, resolve_claude_sdk_status};
use crate::codex_app_server::{
    CodexAppServerClient, build_codex_spawn_env, resolve_codex_app_server_status,
    resolve_codex_home,
};
use crate::managed_runtime::{kill_managed_process_tree, spawn_managed_stdio_process};

type Env = HashMap<String, String>;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Client {
    provider: ProviderName,
    root: PathBuf,
    profile: Option<PathBuf>,
    pub command: String,
    pub args: Vec<String>,
}

impl Client {
    /// Start from the same credential-stripped environment as an isolated turn.
    /// Only the owning CLI gets its own profile location back.
    pub fn spawn_env(&self, env: &Env) -> Env {
        let (mut child, var) = match self.provider {
            ProviderName::CodexCli => (build_codex_spawn_env(&self.root, env), "CODEX_HOME"),
            ProviderName::ClaudeSdk => (
                build_claude_sdk_spawn_env(&self.root, env, None),
                "CLAUDE_CONFIG_DIR",
            ),
            ProviderName::AntigravityAcp => {
                return build_antigravity_acp_spawn_env(&self.root, env, None);
            }
            _ => unreachable!(),
        };
        child.remove(var);
        if let Some(profile) = &self.profile {
            child.insert(var.into(), profile.to_string_lossy().into_owned());
        }
        child
    }

    async fn signed_in(&self, env: &Env) -> bool {
        let child_env = self.spawn_env(env);
        if self.provider == ProviderName::CodexCli {
            let Ok(client) = CodexAppServerClient::spawn_with_env(
                &self.command,
                &self.args,
                &self.root,
                child_env,
                None,
                Some(Vec::new()),
            )
            .await
            else {
                return false;
            };
            let account = client
                .request("account/read", Some(json!({"refreshToken": false})))
                .await;
            client.close().await;
            return account.is_ok_and(|result| {
                result.pointer("/account/type").and_then(Value::as_str) == Some("chatgpt")
            });
        }
        let mut args = self.args.clone();
        if self.provider == ProviderName::ClaudeSdk {
            args.extend(["--setting-sources", "", "auth", "status"].map(String::from));
        } else {
            // `agy models` requires authentication. ACP initialize succeeds even when signed out.
            args.push("models".into());
        }
        let Ok(mut child) = spawn_managed_stdio_process(
            &self.command,
            &args,
            &self.root,
            &child_env,
            "client sign-in check",
        ) else {
            return false;
        };
        drop(child.stdin.take());
        let Some(stdout) = child.stdout.take() else {
            return false;
        };
        let Some(mut stderr) = child.stderr.take() else {
            return false;
        };
        let mut output = Vec::new();
        let result = tokio::time::timeout(PROBE_TIMEOUT, async {
            let mut stdout_limited = stdout.take(64 * 1024);
            let read_and_drain_stdout = async {
                stdout_limited.read_to_end(&mut output).await?;
                let mut stdout_rest = stdout_limited.into_inner();
                tokio::io::copy(&mut stdout_rest, &mut tokio::io::sink()).await
            };
            let mut stderr_sink = tokio::io::sink();
            let (_, _, status) = tokio::try_join!(
                read_and_drain_stdout,
                tokio::io::copy(&mut stderr, &mut stderr_sink),
                child.wait()
            )?;
            Ok::<_, std::io::Error>(status.success())
        })
        .await;
        if !matches!(result, Ok(Ok(true))) {
            kill_managed_process_tree(child).await;
            return false;
        }
        match self.provider {
            ProviderName::ClaudeSdk => {
                serde_json::from_slice::<Value>(&output).is_ok_and(|status| {
                    status["loggedIn"] == true
                        && matches!(
                            status["authMethod"].as_str(),
                            Some("claude.ai" | "oauth_token")
                        )
                })
            }
            ProviderName::AntigravityAcp => output.iter().any(|c| !c.is_ascii_whitespace()),
            _ => false,
        }
    }
}

// Native desktop launches often have a minimal PATH. Only consider standard install
// locations for Claude when Cowork has no managed runtime or explicit override.
fn installed_cli(home: &Path, name: &str, roots: &[PathBuf]) -> Option<String> {
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut paths = vec![home.join(".local/bin").join(&exe)];
    if cfg!(unix) {
        paths.extend(
            ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"]
                .map(|dir| Path::new(dir).join(&exe)),
        );
    }
    paths
        .into_iter()
        .find(|p| p.is_file() && !path_is_within_any(p, roots))
        .map(|p| p.to_string_lossy().into_owned())
}

fn resolve(provider: ProviderName, root: &Path, env: &Env, roots: &[PathBuf]) -> Option<Client> {
    let home = root.parent()?;
    let (command, mut args, profile) = match provider {
        ProviderName::CodexCli => {
            let status = resolve_codex_app_server_status(root, env, roots);
            (
                status.command?,
                status.args.unwrap_or_default(),
                env.get("CODEX_HOME"),
            )
        }
        ProviderName::ClaudeSdk => {
            let status = resolve_claude_sdk_status(root, env);
            let cmd = status
                .command
                .or_else(|| installed_cli(home, "claude", roots))?;
            (
                cmd,
                status.args.unwrap_or_default(),
                env.get("CLAUDE_CONFIG_DIR"),
            )
        }
        ProviderName::AntigravityAcp => {
            let status = resolve_antigravity_acp_status(root, env, roots);
            (status.command?, status.args.unwrap_or_default(), None)
        }
        _ => return None,
    };
    if !Path::new(&command).is_absolute() {
        return None;
    }
    let profile = profile.filter(|s| !s.trim().is_empty()).map(PathBuf::from);
    if profile
        .as_ref()
        .is_some_and(|p| !p.is_absolute() || path_is_within_any(p, roots))
    {
        return None;
    }
    if provider == ProviderName::CodexCli {
        // A client sign-in must not opt Cowork into the user's hooks, plugins or MCP servers.
        args.extend(
            [
                "-c",
                "features.hooks=false",
                "-c",
                "features.plugins=false",
                "-c",
                "mcp_servers={}",
            ]
            .map(String::from),
        );
    }
    Some(Client {
        provider,
        root: root.to_owned(),
        profile,
        command,
        args,
    })
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const CACHE_TTL: Duration = Duration::from_secs(60);
const NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(10);

#[derive(Default)]
struct ProbeEntry {
    gate: tokio::sync::Mutex<()>,
    last: Mutex<Option<(Instant, bool)>>,
}

type Probe = Arc<ProbeEntry>;
static PROBES: LazyLock<Mutex<HashMap<Client, Probe>>> = LazyLock::new(Default::default);

fn cache_entry_fresh(at: Instant, yes: bool) -> bool {
    let ttl = if yes { CACHE_TTL } else { NEGATIVE_CACHE_TTL };
    at.elapsed() < ttl
}

/// The catalog and status RPCs arrive together. Share in-flight checks, never cache
/// account data, and allow a manual refresh to see a new login or logout immediately.
pub(crate) async fn detect(
    provider: ProviderName,
    root: &Path,
    env: &Env,
    roots: &[PathBuf],
    refresh: bool,
) -> Option<Client> {
    if provider == ProviderName::CodexCli && resolve_codex_home(root).join("auth.json").is_file()
        || provider == ProviderName::AntigravityAcp && antigravity_adc_requested(env)
    {
        return None;
    }
    let home = env.get(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    if !Path::new(home).is_absolute() || !same_home(Path::new(home), root.parent()?) {
        return None;
    }
    let started = Instant::now();
    let client = {
        let (root, env, roots) = (root.to_owned(), env.clone(), roots.to_vec());
        tokio::time::timeout(
            PROBE_TIMEOUT,
            tokio::task::spawn_blocking(move || resolve(provider, &root, &env, &roots)),
        )
        .await
        .ok()?
        .ok()??
    };
    let probe = {
        let mut probes = PROBES.lock();
        probes.retain(|_, entry| {
            entry.gate.try_lock().is_err()
                || entry
                    .last
                    .lock()
                    .is_some_and(|(at, yes)| cache_entry_fresh(at, yes))
        });
        probes.entry(client.clone()).or_default().clone()
    };
    let _guard = probe.gate.lock().await;
    if let Some((at, yes)) = *probe.last.lock()
        && (at >= started || (!refresh && cache_entry_fresh(at, yes)))
    {
        return yes.then_some(client);
    }
    match tokio::time::timeout(
        PROBE_TIMEOUT + Duration::from_secs(1),
        client.signed_in(env),
    )
    .await
    {
        Ok(yes) => {
            *probe.last.lock() = Some((Instant::now(), yes));
            yes.then_some(client)
        }
        Err(_) => {
            // Do not pin a cold-start timeout as a cached negative result so concurrent or
            // follow-up refreshes can immediately re-check once the CLI warms up.
            None
        }
    }
}

fn same_home(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Prompt snapshots must never launch a client or wait for discovery.
pub(crate) fn cached(provider: ProviderName, root: &Path, env: &Env) -> bool {
    let profile = match provider {
        ProviderName::CodexCli => env.get("CODEX_HOME"),
        ProviderName::ClaudeSdk => env.get("CLAUDE_CONFIG_DIR"),
        _ => None,
    }
    .filter(|s| !s.trim().is_empty())
    .map(Path::new);
    PROBES.lock().iter().any(|(client, probe)| {
        client.provider == provider
            && same_home(&client.root, root)
            && client.profile.as_deref() == profile
            && probe
                .last
                .lock()
                .is_some_and(|(at, yes)| yes && cache_entry_fresh(at, yes))
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn signed_in_drains_large_stdout_and_stderr_without_deadlocking() {
        let tmp = tempfile::tempdir().unwrap();
        // 4 * 4^8 = 262_144 bytes on both stdout and stderr (well above 64 KiB and OS pipe buffers).
        let script = "s=aaaa; s=$s$s$s$s; s=$s$s$s$s; s=$s$s$s$s; s=$s$s$s$s; s=$s$s$s$s; s=$s$s$s$s; s=$s$s$s$s; s=$s$s$s$s; printf '%s' \"$s\"; printf '%s' \"$s\" >&2";
        let client = Client {
            provider: ProviderName::AntigravityAcp,
            root: tmp.path().to_path_buf(),
            profile: None,
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), script.to_owned()],
        };
        let env = HashMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]);
        assert!(client.signed_in(&env).await);
    }
}

#[cfg(all(test, unix))]
mod blood_interop_tests;
