//! `cowork-server` — Transport & Entrypoint Layer (`cowork-server-<targetTriple>[.exe]`).
//!
//! Module boundaries owned by this crate:
//! - **Axum HTTP & WebSocket transport**: `GET /ws` (`cowork.jsonrpc.v1`), sticky `POST /rpc`,
//!   `GET /cowork/health`, `/cowork/workspaces`, `/cowork/fs/*`, and `/cowork/desktop/*` guarded
//!   by `Origin` and `browserAccessToken` checks.
//! - **Backpressure-aware `SocketSendQueue`**: Bounded `500`-message per-connection outbound queue
//!   evicting only streaming delta notifications under slow-consumer contention.
//! - **Desktop sidecar lifecycle**: Parses `--dir`, `--host`, `--port`, `--yolo`, `--json`,
//!   `--mobile-h3*`, and `__sandbox-exec`; emits NDJSON `server_startup_progress` and
//!   `server_listening` (`<100ms` cold start) and shuts down cleanly within `<10s` on `stdin` EOF
//!   when `COWORK_DESKTOP_PARENT_MANAGED=1`.
//! - **Mobile TLS & OpenTunnel**: `--mobile-h3` `rustls` + P-256 X.509 pairing metadata and admin routes.

pub mod apple_title;
pub mod desktop_state_normalize;
pub mod desktop_state_watcher;
pub mod desktop_transcript_inbox;
pub mod extension_mcp_agent_routes;
pub mod html_preview;
pub mod http_desktop;
pub mod http_fs;
pub mod jsonrpc;
pub mod jsonrpc_turn;
mod mcp_icons;
mod mcp_sampling;
pub mod memory_and_fork_routes;
pub mod mobile_h3;
pub mod observability;
pub mod office_backups_imports_routes;
pub mod provider_routes;
pub mod registry;
pub mod security;
pub mod send_queue;
pub mod startup;
pub mod task_routes;
pub mod transport;
pub mod workspace_file_monitor;
mod workspace_servers;

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use cowork_config::sync::RwLock;
use cowork_config::{
    canonicalize_sync, ensure_ai_coworker_home, env_map_from_process, get_ai_coworker_paths,
    resolve_builtin_dir, resolve_home_dir,
};
use cowork_storage::{SessionDb, SessionDbOptions, ThreadJournal};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

pub use registry::{
    DEFAULT_IDLE_EVICTION_SWEEP_INTERVAL, DEFAULT_SESSION_IDLE_TIMEOUT, LiveSession,
    ServerRuntimeState,
};
pub use send_queue::{SendEnqueueOutcome, SendQueueStats, SendSinkOutcome, SocketSendQueue};
pub use startup::{
    MobileH3AdminState, MobileH3ListeningInfo, RuntimeBootstrapProgress, ServerListeningEvent,
    ShutdownCoordinator, StartupProgressEvent, resolve_listening_hints,
};

use http_desktop::{WebDesktopService, resolve_user_data_dir};
use security::is_loopback_host;
use transport::{AppState, build_router};

/// Maximum buffered outbound WebSocket frames per client connection before delta eviction.
pub const MAX_OUTBOUND_QUEUE_CAPACITY: usize = 500;

/// Installs the process-wide `tracing` subscriber used by the server binaries.
///
/// Events are written to **stderr only**: stdout carries the NDJSON startup handshake
/// (`server_startup_progress` / `server_listening`) that the desktop sidecar manager parses
/// line-by-line, so log output must never reach it. The filter comes from `RUST_LOG`
/// (falling back to `warn`), and ANSI colors are only used when stderr is a terminal.
/// Calling this more than once (or after another subscriber is set) is a no-op.
pub fn init_tracing() {
    use std::io::IsTerminal;
    use tracing_subscriber::EnvFilter;

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(filter)
        .with_ansi(std::io::stderr().is_terminal())
        .try_init();
}

/// Default loopback bind address for `cowork-server`.
pub const DEFAULT_BIND_HOST: &str = "127.0.0.1";

/// Default standalone port for `cowork-server` (`0` selects an ephemeral OS port).
pub const DEFAULT_BIND_PORT: u16 = 7337;

/// Default bind host for `--mobile-h3`.
pub const DEFAULT_MOBILE_H3_HOST: &str = "0.0.0.0";

const SERVER_CLI_HELP: &str = "\
Cowork native Rust harness server

Usage: cowork-server [OPTIONS]

Options:
  -d, --dir <DIR>                        Workspace root directory served by this instance
  -H, --host <HOST>                      Bind host address [default: 127.0.0.1]
  -p, --port <PORT>                      Bind TCP port (`0` requests an ephemeral OS-assigned port) [default: 7337]
  -y, --yolo                             Disable interactive approval prompts while preserving hard sandbox floors
  -j, --json                             Emit machine-readable NDJSON startup events (`server_listening`) on stdout
      --mobile-h3                        Enable the Mobile TLS pairing and RPC/SSE listener
      --mobile-h3-host <MOBILE_H3_HOST>  Bind host for the Mobile TLS listener [default: 0.0.0.0]
      --mobile-h3-port <MOBILE_H3_PORT>  Bind port for the Mobile TLS listener (`0` selects an ephemeral port) [default: 0]
  -h, --help                             Print help
  -V, --version                          Print version
";

/// Error or early-exit output returned by [`ServerCli::try_parse_from`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    exit_code: i32,
    message: String,
}

impl CliError {
    fn stdout(message: impl Into<String>) -> Self {
        Self {
            exit_code: 0,
            message: message.into(),
        }
    }

    fn usage(message: impl fmt::Display) -> Self {
        Self {
            exit_code: 2,
            message: format!("error: {message}\n\nFor more information, try '--help'.\n"),
        }
    }

    /// Exit status code (`0` for `--help`/`--version`, `2` for invalid arguments).
    pub fn exit_code(&self) -> i32 {
        self.exit_code
    }

    /// Rendered message text destined for stdout (`exit_code == 0`) or stderr.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Writes the message to stdout or stderr and terminates the process with [`Self::exit_code`].
    pub fn exit(&self) -> ! {
        if self.exit_code == 0 {
            let mut out = std::io::stdout().lock();
            let _ = out
                .write_all(self.message.as_bytes())
                .and_then(|()| out.flush());
        } else {
            let mut err = std::io::stderr().lock();
            let _ = err
                .write_all(self.message.as_bytes())
                .and_then(|()| err.flush());
        }
        std::process::exit(self.exit_code);
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

/// Command-line interface for the `cowork-server` sidecar and standalone daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerCli {
    /// Workspace root directory served by this instance.
    pub dir: Option<PathBuf>,

    /// Bind host address.
    pub host: String,

    /// Bind TCP port (`0` requests an ephemeral OS-assigned port).
    pub port: u16,

    /// Disable interactive approval prompts while preserving hard sandbox floors.
    pub yolo: bool,

    /// Emit machine-readable NDJSON startup events (`server_listening`) on stdout.
    pub json: bool,

    /// Enable the Mobile TLS pairing and RPC/SSE listener.
    pub mobile_h3: bool,

    /// Bind host for the Mobile TLS listener.
    pub mobile_h3_host: String,

    /// Bind port for the Mobile TLS listener (`0` selects an ephemeral port).
    pub mobile_h3_port: u16,

    /// Internal self-exec subcommands.
    pub subcommand: Option<ServerSubcommand>,
}

/// Internal subcommands dispatched by `cowork-server`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerSubcommand {
    /// Internal OS sandbox execution helper (`cowork-server __sandbox-exec`).
    SandboxExec {
        /// Serialized sandbox runner arguments.
        args: Vec<String>,
    },
    /// Internal offscreen macOS WKWebView HTML preview helper (`cowork-server __html-preview`).
    HtmlPreview,
    /// Internal JSON-RPC schema & protocol manifest exporter (`cowork-server __export-jsonrpc-schema`).
    ExportJsonRpcSchema {
        /// Emit the protocol method/namespace manifest instead of the full wire JSON Schema.
        manifest: bool,
    },
}

impl ServerCli {
    /// Parses CLI arguments from `std::env::args_os()`, exiting on `--help`, `--version`, or errors.
    pub fn parse() -> Self {
        Self::try_parse_from(std::env::args_os()).unwrap_or_else(|err| err.exit())
    }

    /// Parses CLI arguments from an argv-style iterator (where element 0 is the binary name).
    pub fn try_parse_from<I, T>(itr: I) -> Result<Self, CliError>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString>,
    {
        let mut iter = itr.into_iter().map(Into::into);
        let _bin = iter.next();

        let mut cli = Self {
            dir: None,
            host: DEFAULT_BIND_HOST.to_owned(),
            port: DEFAULT_BIND_PORT,
            yolo: false,
            json: false,
            mobile_h3: false,
            mobile_h3_host: DEFAULT_MOBILE_H3_HOST.to_owned(),
            mobile_h3_port: 0,
            subcommand: None,
        };

        let next_os =
            |iter: &mut dyn Iterator<Item = OsString>, flag: &str| -> Result<OsString, CliError> {
                let value = iter
                    .next()
                    .ok_or_else(|| CliError::usage(format!("a value is required for '{flag}'")))?;
                // `--dir --yolo` is a forgotten value, not a directory named `--yolo`.
                if value.len() > 1 && value.as_encoded_bytes().starts_with(b"-") {
                    return Err(CliError::usage(format!(
                        "a value is required for '{flag}' but '{}' was found",
                        value.to_string_lossy()
                    )));
                }
                Ok(value)
            };
        let next_str =
            |iter: &mut dyn Iterator<Item = OsString>, flag: &str| -> Result<String, CliError> {
                next_os(iter, flag)?
                    .into_string()
                    .map_err(|_| CliError::usage(format!("invalid UTF-8 value for '{flag}'")))
            };
        let parse_port = |raw: &str, flag: &str| -> Result<u16, CliError> {
            raw.parse::<u16>().map_err(|err| {
                CliError::usage(format!("invalid value '{raw}' for '{flag}': {err}"))
            })
        };

        let parse_dir = |value: OsString, flag: &str| -> Result<PathBuf, CliError> {
            // An empty path resolves to the current directory, so `--dir "$UNSET"` would serve it.
            if value.is_empty() {
                return Err(CliError::usage(format!("a value is required for '{flag}'")));
            }
            Ok(PathBuf::from(value))
        };
        let mut seen = Vec::new();
        let mut set_once = |flag: &'static str| -> Result<(), CliError> {
            if seen.contains(&flag) {
                return Err(CliError::usage(format!(
                    "the argument '{flag}' cannot be used multiple times"
                )));
            }
            seen.push(flag);
            Ok(())
        };

        while let Some(raw_arg) = iter.next() {
            let Some(token) = raw_arg.to_str() else {
                return Err(CliError::usage(format!(
                    "invalid UTF-8 argument '{}'",
                    raw_arg.to_string_lossy()
                )));
            };

            if token == "--" {
                if let Some(extra) = iter.next() {
                    return Err(CliError::usage(format!(
                        "unexpected argument '{}'",
                        extra.to_string_lossy()
                    )));
                }
                break;
            }

            if let Some(long_body) = token.strip_prefix("--") {
                let (name, inline) = match long_body.split_once('=') {
                    Some((k, v)) => (k, Some(v)),
                    None => (long_body, None),
                };
                let flag = format!("--{name}");
                let reject_inline = |inline: Option<&str>| -> Result<(), CliError> {
                    if let Some(val) = inline {
                        Err(CliError::usage(format!(
                            "unexpected value '{val}' for '{flag}'"
                        )))
                    } else {
                        Ok(())
                    }
                };
                match name {
                    "help" => {
                        reject_inline(inline)?;
                        return Err(CliError::stdout(SERVER_CLI_HELP));
                    }
                    "version" => {
                        reject_inline(inline)?;
                        return Err(CliError::stdout(format!(
                            "cowork-server {}\n",
                            env!("CARGO_PKG_VERSION")
                        )));
                    }
                    "dir" => {
                        set_once("--dir")?;
                        let value = match inline {
                            Some(v) => OsString::from(v),
                            None => next_os(&mut iter, &flag)?,
                        };
                        cli.dir = Some(parse_dir(value, &flag)?);
                    }
                    "host" => {
                        set_once("--host")?;
                        cli.host = match inline {
                            Some(v) => v.to_owned(),
                            None => next_str(&mut iter, &flag)?,
                        };
                    }
                    "port" => {
                        set_once("--port")?;
                        let raw = match inline {
                            Some(v) => v.to_owned(),
                            None => next_str(&mut iter, &flag)?,
                        };
                        cli.port = parse_port(&raw, &flag)?;
                    }
                    "yolo" => {
                        reject_inline(inline)?;
                        cli.yolo = true;
                    }
                    "json" => {
                        reject_inline(inline)?;
                        cli.json = true;
                    }
                    "mobile-h3" => {
                        reject_inline(inline)?;
                        cli.mobile_h3 = true;
                    }
                    "mobile-h3-host" => {
                        set_once("--mobile-h3-host")?;
                        cli.mobile_h3_host = match inline {
                            Some(v) => v.to_owned(),
                            None => next_str(&mut iter, &flag)?,
                        };
                    }
                    "mobile-h3-port" => {
                        set_once("--mobile-h3-port")?;
                        let raw = match inline {
                            Some(v) => v.to_owned(),
                            None => next_str(&mut iter, &flag)?,
                        };
                        cli.mobile_h3_port = parse_port(&raw, &flag)?;
                    }
                    _ => return Err(CliError::usage(format!("unexpected argument '{flag}'"))),
                }
                continue;
            }

            if let Some(shorts) = token.strip_prefix('-')
                && !shorts.is_empty()
            {
                let mut chars = shorts.chars();
                while let Some(ch) = chars.next() {
                    let rest = chars.as_str();
                    let attached = if rest.is_empty() {
                        None
                    } else {
                        Some(rest.strip_prefix('=').unwrap_or(rest))
                    };
                    match ch {
                        'h' => return Err(CliError::stdout(SERVER_CLI_HELP)),
                        'V' => {
                            return Err(CliError::stdout(format!(
                                "cowork-server {}\n",
                                env!("CARGO_PKG_VERSION")
                            )));
                        }
                        'y' => cli.yolo = true,
                        'j' => cli.json = true,
                        'd' => {
                            set_once("--dir")?;
                            let value = match attached {
                                Some(v) => OsString::from(v),
                                None => next_os(&mut iter, "-d")?,
                            };
                            cli.dir = Some(parse_dir(value, "-d")?);
                            break;
                        }
                        'H' => {
                            set_once("--host")?;
                            cli.host = match attached {
                                Some(v) => v.to_owned(),
                                None => next_str(&mut iter, "-H")?,
                            };
                            break;
                        }
                        'p' => {
                            set_once("--port")?;
                            let raw = match attached {
                                Some(v) => v.to_owned(),
                                None => next_str(&mut iter, "-p")?,
                            };
                            cli.port = parse_port(&raw, "-p")?;
                            break;
                        }
                        _ => return Err(CliError::usage(format!("unexpected argument '-{ch}'"))),
                    }
                }
                continue;
            }

            match token {
                "help" => {
                    return Err(match iter.next() {
                        None => CliError::stdout(SERVER_CLI_HELP),
                        Some(topic) => CliError::usage(format!(
                            "unrecognized subcommand '{}'",
                            topic.to_string_lossy()
                        )),
                    });
                }
                "__sandbox-exec" => {
                    let mut args = Vec::new();
                    for rest in iter {
                        let s = rest.into_string().map_err(|_| {
                            CliError::usage("invalid UTF-8 argument passed to '__sandbox-exec'")
                        })?;
                        args.push(s);
                    }
                    cli.subcommand = Some(ServerSubcommand::SandboxExec { args });
                    break;
                }
                "__html-preview" => {
                    if let Some(rest) = iter.next() {
                        let s = rest.to_str().ok_or_else(|| {
                            CliError::usage("invalid UTF-8 argument passed to '__html-preview'")
                        })?;
                        match s {
                            "-h" | "--help" => {
                                return Err(CliError::stdout(
                                    "Usage: cowork-server __html-preview\n",
                                ));
                            }
                            _ => return Err(CliError::usage(format!("unexpected argument '{s}'"))),
                        }
                    }
                    cli.subcommand = Some(ServerSubcommand::HtmlPreview);
                    break;
                }
                "__export-jsonrpc-schema" => {
                    let mut manifest = false;
                    for rest in iter {
                        let s = rest.to_str().ok_or_else(|| {
                            CliError::usage(
                                "invalid UTF-8 argument passed to '__export-jsonrpc-schema'",
                            )
                        })?;
                        match s {
                            "--manifest" => manifest = true,
                            "-h" | "--help" => {
                                return Err(CliError::stdout(
                                    "Usage: cowork-server __export-jsonrpc-schema [--manifest]\n",
                                ));
                            }
                            _ => return Err(CliError::usage(format!("unexpected argument '{s}'"))),
                        }
                    }
                    cli.subcommand = Some(ServerSubcommand::ExportJsonRpcSchema { manifest });
                    break;
                }
                _ => return Err(CliError::usage(format!("unexpected argument '{token}'"))),
            }
        }

        Ok(cli)
    }
}

/// Programmatic options for launching an in-process `cowork-server` instance.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    pub working_directory: PathBuf,
    pub host: String,
    pub port: u16,
    pub yolo: bool,
    pub mobile_h3: bool,
    pub mobile_h3_host: String,
    pub mobile_h3_port: u16,
    pub homedir: Option<PathBuf>,
    pub built_in_dir: Option<PathBuf>,
    pub env: HashMap<String, String>,
}

/// Gives a server a random access token unless it already has one. It then answers only clients
/// that send it, which is why whoever starts the server has to pass it on. Without a token, a
/// server on loopback answers every program on the computer.
pub fn ensure_access_token(env: &mut HashMap<String, String>) {
    let token = env
        .entry("COWORK_BROWSER_ACCESS_TOKEN".to_owned())
        .or_default();
    if token.trim().is_empty() {
        *token = new_access_token();
    }
}

fn new_access_token() -> String {
    format!("{}{}", Uuid::new_v4(), Uuid::new_v4().simple())
}

/// Handle to a running `cowork-server` listener and runtime.
pub struct ServerHandle {
    bound_addr: SocketAddr,
    host: String,
    ws_url: String,
    rpc_url: String,
    browser_access_token: Option<String>,
    runtime: Arc<ServerRuntimeState>,
    shutdown: ShutdownCoordinator,
    serve_task: JoinHandle<()>,
    evict_task: JoinHandle<()>,
    workspace_file_monitor: Option<workspace_file_monitor::WorkspaceFileChangeMonitor>,
    reported_working_directory: Arc<Path>,
}

impl ServerHandle {
    pub fn port(&self) -> u16 {
        self.bound_addr.port()
    }

    pub fn ws_url(&self) -> &str {
        &self.ws_url
    }

    pub fn rpc_url(&self) -> &str {
        &self.rpc_url
    }

    pub fn browser_access_token(&self) -> Option<&str> {
        self.browser_access_token.as_deref()
    }

    pub fn runtime(&self) -> &Arc<ServerRuntimeState> {
        &self.runtime
    }

    /// The `cowork/workspace/fileChanged` watcher, when the workspace could be watched.
    pub fn workspace_file_monitor(
        &self,
    ) -> Option<&workspace_file_monitor::WorkspaceFileChangeMonitor> {
        self.workspace_file_monitor.as_ref()
    }

    pub fn evict_idle_sessions(&self, max_idle: Duration) -> usize {
        self.runtime.evict_idle_sessions(max_idle)
    }

    pub fn listening_event(&self) -> ServerListeningEvent {
        let host_hints = resolve_listening_hints(&self.host);
        let mobile_h3 = self.runtime.mobile_h3().map(|m| m.info.read().clone());
        ServerListeningEvent {
            event_type: "server_listening",
            url: self.ws_url.clone(),
            ws_url: self.ws_url.clone(),
            rpc_url: self.rpc_url.clone(),
            host: self.host.clone(),
            host_hints,
            port: self.port(),
            cwd: self
                .reported_working_directory
                .to_string_lossy()
                .into_owned(),
            browser_access_token: self.browser_access_token.clone(),
            mobile_h3,
        }
    }

    pub async fn shutdown(self) {
        self.shutdown.trigger();
        self.evict_task.abort();
        if let Some(monitor) = &self.workspace_file_monitor {
            monitor.stop();
        }
        // Side by side, so none of these waits eats into the time running turns have to save
        // their work before the process is killed.
        let _ = tokio::join!(
            self.runtime.settle_turns_for_shutdown(),
            async {
                if let Some(service) = &self.runtime.desktop_service {
                    service.workspace_servers.stop_all().await;
                }
            },
            tokio::time::timeout(Duration::from_secs(5), self.serve_task),
        );
        self.runtime.shutdown().await;
    }
}

fn format_host_port(host: &str, port: u16) -> String {
    let trimmed = host.trim();
    if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("[{trimmed}]:{port}")
    } else {
        format!("{trimmed}:{port}")
    }
}

/// Boots an Axum HTTP/WebSocket `cowork-server` listener and background maintenance tasks.
pub async fn start_server(opts: ServerOptions) -> anyhow::Result<ServerHandle> {
    start_server_with_trusted_keys(opts, None).await
}

/// Boots `cowork-server` with an optional runtime `TrustedKeyRing` override (for deterministic offline tests).
pub async fn start_server_with_trusted_keys(
    opts: ServerOptions,
    trusted_keys_override: Option<cowork_env::TrustedKeyRing>,
) -> anyhow::Result<ServerHandle> {
    start_server_inner(opts, trusted_keys_override, None).await
}

async fn start_server_inner(
    mut opts: ServerOptions,
    trusted_keys_override: Option<cowork_env::TrustedKeyRing>,
    on_runtime_progress: Option<cowork_env::RuntimeProgressCallback>,
) -> anyhow::Result<ServerHandle> {
    opts.env.remove(cowork_sandbox::PARENT_MANAGED_ENV_VAR);

    let meta = std::fs::metadata(&opts.working_directory).map_err(|_| {
        anyhow::anyhow!(
            "--dir is not a directory: {}",
            opts.working_directory.display()
        )
    })?;
    if !meta.is_dir() {
        anyhow::bail!(
            "--dir is not a directory: {}",
            opts.working_directory.display()
        );
    }
    // TS reports `config.workingDirectory` (`path.resolve(--dir)`), not the realpath; on Windows
    // the canonical form is the verbatim `\\?\` long-name path.
    let reported_working_directory: Arc<Path> =
        cowork_config::normalize_lexical_path(&opts.working_directory).into();
    let working_directory = canonicalize_sync(&opts.working_directory);
    opts.env.insert(
        "AGENT_WORKING_DIR".to_owned(),
        working_directory.to_string_lossy().into_owned(),
    );

    let homedir = opts
        .homedir
        .map(|h| canonicalize_sync(&h))
        .unwrap_or_else(|| {
            canonicalize_sync(&resolve_home_dir(&opts.env, cowork_config::host_platform()))
        });
    let built_in_dir = match opts.built_in_dir {
        Some(dir) => dir,
        None => resolve_builtin_dir(&opts.env)?,
    };

    let ai_paths = get_ai_coworker_paths(Some(&homedir), &opts.env);
    ensure_ai_coworker_home(&ai_paths)?;
    // Install this home's accepted models.dev refresh cache (no network) before any model is
    // resolved, so embedded servers (the CLI) know the same models as the binary.
    let cache_paths = ai_paths.clone();
    let _ = tokio::task::spawn_blocking(move || {
        cowork_config::models_dev::ensure_models_dev_cache_loaded(&cache_paths)
    })
    .await;

    let session_db = Arc::new(
        SessionDb::open(SessionDbOptions {
            root_dir: ai_paths.root_dir.clone(),
            db_path: Some(ai_paths.root_dir.join("sessions.db")),
            sessions_dir: ai_paths.sessions_dir.clone(),
            busy_timeout_ms: None,
        })
        .await?,
    );
    let _ = session_db
        .reconcile_stale_execution_states(Some(&working_directory.to_string_lossy()))
        .await;

    let journal = Arc::new(ThreadJournal::new(session_db.clone()));

    let desktop_service = if opts
        .env
        .get("COWORK_WEB_DESKTOP_SERVICE")
        .map(String::as_str)
        == Some("1")
    {
        let user_data_dir = resolve_user_data_dir(&homedir, &opts.env);
        Some(Arc::new(WebDesktopService::new(
            homedir.clone(),
            user_data_dir,
        )))
    } else {
        None
    };

    let mobile_h3_enabled =
        opts.mobile_h3 || opts.env.get("COWORK_H3_MOBILE_PAIRING").map(String::as_str) == Some("1");
    let mobile_h3_rotate_tls =
        opts.env.get("COWORK_H3_ROTATE_TLS").map(String::as_str) == Some("1");
    let mobile_h3_enable_h3 = opts
        .env
        .get("COWORK_H3_MOBILE_DISABLE_H3")
        .map(String::as_str)
        != Some("1");

    let network_exposed_listener = !is_loopback_host(&opts.host);
    let browser_access_token = opts
        .env
        .get("COWORK_BROWSER_ACCESS_TOKEN")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| (desktop_service.is_some() || network_exposed_listener).then(new_access_token));

    let max_pending_requests = opts
        .env
        .get("COWORK_JSONRPC_MAX_PENDING_REQUESTS")
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(128);

    let bind_addr = format_host_port(&opts.host, opts.port);
    let listener = TcpListener::bind(&bind_addr).await?;
    let bound_addr = listener.local_addr()?;
    let actual_port = bound_addr.port();

    let connect_host = match opts.host.trim() {
        "0.0.0.0" | "::" => "127.0.0.1",
        other => other,
    };
    let host_port_for_url = format_host_port(connect_host, actual_port);
    let ws_url = format!("ws://{host_port_for_url}/ws");
    let rpc_url = format!("http://{host_port_for_url}/rpc");

    let runtime = Arc::new(ServerRuntimeState::new(
        working_directory,
        homedir,
        built_in_dir,
        opts.env,
        opts.yolo,
        session_db,
        journal,
        desktop_service,
        None,
        browser_access_token.clone(),
        network_exposed_listener,
        max_pending_requests,
    ));
    runtime.init_task_coordinator().await;
    runtime.start_background_runtime_bootstrap(trusted_keys_override, on_runtime_progress);

    let workspace_file_monitor =
        workspace_file_monitor::start_for_runtime(&runtime, &reported_working_directory);

    if mobile_h3_enabled {
        let mobile_host_hints = resolve_listening_hints(&opts.mobile_h3_host);
        let h3_server = crate::mobile_h3::server::start_mobile_h3_server(
            crate::mobile_h3::server::StartMobileH3ServerOptions {
                runtime: runtime.clone(),
                hostname: opts.mobile_h3_host.clone(),
                port: Some(opts.mobile_h3_port),
                host_hints: mobile_host_hints,
                store_root_path: ai_paths.root_dir.clone(),
                enable_h3: mobile_h3_enable_h3,
                rotate_tls: mobile_h3_rotate_tls,
                sse_keepalive_interval: None,
                open_tunnel: None,
            },
        )
        .await?;
        runtime.set_mobile_h3(Some(h3_server));
    }

    let shutdown = ShutdownCoordinator::new();
    desktop_state_watcher::start_for_runtime(&runtime, &shutdown);
    let app_state = AppState {
        runtime: runtime.clone(),
        http_clients: Arc::new(RwLock::new(HashMap::new())),
        shutdown: shutdown.clone(),
        reported_working_directory: Arc::clone(&reported_working_directory),
    };
    let router = build_router(app_state);

    let serve_shutdown = shutdown.clone();
    let serve_task = tokio::spawn(async move {
        let make_svc = router.into_make_service_with_connect_info::<SocketAddr>();
        let _ = axum::serve(listener, make_svc)
            .with_graceful_shutdown(async move {
                serve_shutdown.cancelled().await;
            })
            .await;
    });

    let evict_runtime = runtime.clone();
    let evict_shutdown = shutdown.clone();
    let evict_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(DEFAULT_IDLE_EVICTION_SWEEP_INTERVAL);
        interval.tick().await;
        loop {
            tokio::select! {
                _ = evict_shutdown.cancelled() => break,
                _ = interval.tick() => {
                    evict_runtime.evict_idle_sessions(DEFAULT_SESSION_IDLE_TIMEOUT);
                }
            }
        }
    });

    Ok(ServerHandle {
        bound_addr,
        host: opts.host,
        ws_url,
        rpc_url,
        browser_access_token,
        runtime,
        shutdown,
        serve_task,
        evict_task,
        workspace_file_monitor,
        reported_working_directory,
    })
}

/// Entrypoint invoked by `crates/cowork-server/src/main.rs` with pre-extracted `parent_managed` flag.
pub async fn run_from_cli_with_parent_flag(
    cli: ServerCli,
    parent_managed: bool,
) -> anyhow::Result<()> {
    if let Some(ServerSubcommand::SandboxExec { args }) = cli.subcommand {
        tracing::debug!(argc = args.len(), "__sandbox-exec invoked");
        let code = tokio::task::spawn_blocking(move || cowork_sandbox::run_sandbox_exec_cli(&args))
            .await?;
        if code != 0 {
            anyhow::bail!("__sandbox-exec exited with status {code}");
        }
        return Ok(());
    }

    let mut env = env_map_from_process();
    env.remove(cowork_sandbox::PARENT_MANAGED_ENV_VAR);

    let models_dev_env = env.clone();
    let shutdown = ShutdownCoordinator::new();
    shutdown.install_process_watchers(parent_managed);

    let working_directory = match cli.dir {
        Some(dir) => {
            if dir.is_absolute() {
                dir
            } else {
                std::env::current_dir()?.join(dir)
            }
        }
        None => std::env::current_dir()?,
    };

    let on_runtime_progress: Option<cowork_env::RuntimeProgressCallback> =
        if cli.json && env.get("COWORK_DESKTOP_STARTUP_EVENTS").map(String::as_str) == Some("1") {
            Some(Arc::new(|event| {
                // An unpinned local archive has no desktop-compatible version until verified.
                if cowork_env::validate_runtime_version(&event.progress.version).is_ok() {
                    let mut out = std::io::stdout().lock();
                    let _ = writeln!(out, "{}", cowork_env::format_ndjson_progress_event(&event))
                        .and_then(|()| out.flush());
                }
            }))
        } else {
            None
        };

    ensure_access_token(&mut env);
    let handle = start_server_inner(
        ServerOptions {
            working_directory,
            host: cli.host,
            port: cli.port,
            yolo: cli.yolo,
            mobile_h3: cli.mobile_h3,
            mobile_h3_host: cli.mobile_h3_host,
            mobile_h3_port: cli.mobile_h3_port,
            homedir: None,
            built_in_dir: None,
            env,
        },
        None,
        on_runtime_progress,
    )
    .await?;

    if shutdown.is_triggered() {
        let _ = tokio::time::timeout(Duration::from_secs(9), handle.shutdown()).await;
        return Ok(());
    }

    // models.dev catalog (`cowork_config::models_dev`): `start_server_inner` already installed
    // the cached refresh; once the server is listening, download a newer one in the background.
    // Only the server binary downloads, so in-process servers (tests, embedders) never touch the
    // network; the short delay keeps the refresh off the cold-start path.
    {
        let homedir = resolve_home_dir(&models_dev_env, cowork_config::host_platform());
        let paths = get_ai_coworker_paths(Some(&homedir), &models_dev_env);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let outcome =
                cowork_providers::refresh_models_dev_catalog(&paths, &models_dev_env).await;
            tracing::debug!(?outcome, "models.dev catalog refresh");
        });
    }

    if cli.json {
        let evt = handle.listening_event();
        let mut out = std::io::stdout().lock();
        writeln!(out, "{}", serde_json::to_string(&evt)?)?;
        out.flush()?;
    } else {
        let mut out = std::io::stdout().lock();
        writeln!(
            out,
            "[cowork-server] listening on {} (cwd={})",
            handle.ws_url(),
            handle.runtime().working_directory.display()
        )?;
        writeln!(out, "[cowork-server] loopback RPC: {}", handle.rpc_url())?;
        if let Some(tok) = handle.browser_access_token() {
            writeln!(
                out,
                "[cowork-server] native client: COWORK_BROWSER_TOKEN={tok}"
            )?;
        }
        if let Some(h3) = handle.runtime().mobile_h3() {
            let info = h3.info.read().clone();
            writeln!(out, "[cowork-server] mobile pairing: {}", info.url)?;
            writeln!(out, "[cowork-server] mobile ticket: {}", info.ticket)?;
        }
        out.flush()?;
    }

    shutdown.cancelled().await;
    let _ = tokio::time::timeout(Duration::from_secs(9), handle.shutdown()).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sidecar_flags_short_aliases_and_sandbox_exec_subcommand() {
        let cli = ServerCli::try_parse_from([
            "cowork-server",
            "-d",
            "/private/tmp/workspace",
            "-H",
            "127.0.0.1",
            "-p",
            "0",
            "-j",
            "-y",
            "--mobile-h3",
            "--mobile-h3-host",
            "127.0.0.1",
            "--mobile-h3-port",
            "17443",
        ])
        .unwrap();

        assert_eq!(cli.dir, Some(PathBuf::from("/private/tmp/workspace")));
        assert_eq!(cli.host, "127.0.0.1");
        assert_eq!(cli.port, 0);
        assert!(cli.json);
        assert!(cli.yolo);
        assert!(cli.mobile_h3);
        assert_eq!(cli.mobile_h3_host, "127.0.0.1");
        assert_eq!(cli.mobile_h3_port, 17443);
        assert_eq!(MAX_OUTBOUND_QUEUE_CAPACITY, 500);

        let sandbox_cli = ServerCli::try_parse_from([
            "cowork-server",
            "__sandbox-exec",
            "--",
            "bash",
            "-c",
            "echo ok",
        ])
        .unwrap();
        assert!(matches!(
            sandbox_cli.subcommand,
            Some(ServerSubcommand::SandboxExec { .. })
        ));

        let eq_cli = ServerCli::try_parse_from([
            "cowork-server",
            "--dir=/tmp/ws",
            "--host=0.0.0.0",
            "--port=8080",
            "-jy",
            "--mobile-h3-host=::1",
            "--mobile-h3-port=9443",
        ])
        .unwrap();
        assert_eq!(eq_cli.dir, Some(PathBuf::from("/tmp/ws")));
        assert_eq!(eq_cli.host, "0.0.0.0");
        assert_eq!(eq_cli.port, 8080);
        assert!(eq_cli.json && eq_cli.yolo);
        assert_eq!(eq_cli.mobile_h3_host, "::1");
        assert_eq!(eq_cli.mobile_h3_port, 9443);

        let schema_cli =
            ServerCli::try_parse_from(["cowork-server", "__export-jsonrpc-schema", "--manifest"])
                .unwrap();
        assert_eq!(
            schema_cli.subcommand,
            Some(ServerSubcommand::ExportJsonRpcSchema { manifest: true })
        );
        let html_cli = ServerCli::try_parse_from(["cowork-server", "__html-preview"]).unwrap();
        assert_eq!(html_cli.subcommand, Some(ServerSubcommand::HtmlPreview));

        let version_err = ServerCli::try_parse_from(["cowork-server", "--version"]).unwrap_err();
        assert_eq!(version_err.exit_code(), 0);
        assert_eq!(
            version_err.message(),
            format!("cowork-server {}\n", env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(
            ServerCli::try_parse_from(["cowork-server", "-V"])
                .unwrap_err()
                .exit_code(),
            0
        );
        assert_eq!(
            ServerCli::try_parse_from(["cowork-server", "--help"])
                .unwrap_err()
                .exit_code(),
            0
        );
        assert_eq!(
            ServerCli::try_parse_from(["cowork-server", "--unknown"])
                .unwrap_err()
                .exit_code(),
            2
        );
        assert_eq!(
            ServerCli::try_parse_from(["cowork-server", "--port=notaport"])
                .unwrap_err()
                .exit_code(),
            2
        );
    }

    #[test]
    fn rejects_missing_swallowed_and_repeated_flag_values() {
        let parse = |args: &[&str]| ServerCli::try_parse_from(["cowork-server"].iter().chain(args));
        for args in [
            &["--yolo", "--dir", ""][..],
            &["--dir="],
            &["-d", ""],
            &["-d="],
            &["-yd="],
            &["--dir", "--yolo"],
            &["--dir", "--"],
            &["-d", "-y"],
            &["--host", "--json"],
            &["-H", "-j"],
            &["--port", "-5"],
            &["--mobile-h3-host", "--yolo"],
            &["--mobile-h3-port", "--yolo"],
            &["--dir", "/a", "-d", "/b"],
            &["--host=a", "-H", "b"],
            &["-p=1", "--port", "2"],
            &["--mobile-h3-host=a", "--mobile-h3-host=b"],
            &["--mobile-h3-port=1", "--mobile-h3-port=2"],
        ] {
            assert_eq!(
                parse(args).map_err(|err| err.exit_code()),
                Err(2),
                "{args:?}"
            );
        }

        let cli = parse(&["-d=/tmp/ws", "-H=::1", "-p=4321"]).unwrap();
        assert_eq!(cli.dir, Some(PathBuf::from("/tmp/ws")));
        assert_eq!((cli.host.as_str(), cli.port), ("::1", 4321));
        assert_eq!(
            parse(&["--dir", "-"]).unwrap().dir,
            Some(PathBuf::from("-"))
        );
        assert_eq!(
            parse(&["--dir=--odd"]).unwrap().dir,
            Some(PathBuf::from("--odd"))
        );
        assert_eq!(parse(&["help"]).unwrap_err().message(), SERVER_CLI_HELP);
    }
}
