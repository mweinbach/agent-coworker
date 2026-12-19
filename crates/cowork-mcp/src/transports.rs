use std::collections::{BTreeSet, HashMap};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use cowork_config::AgentConfig;
use dashmap::DashMap;
use eventsource_stream::Eventsource;
use futures_util::{Stream, StreamExt};
use parking_lot::Mutex;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::oneshot;
use url::Url;

use crate::client::{ClientHandler, ConnectOptions, ListedTool, McpConnection};
use crate::oauth::refresh_oauth_access_token;
use crate::protocol::{METHOD_NOT_FOUND, RpcError};
use crate::registry::resolve_target_mcp_server;
use crate::schema::{normalize_mcp_json_schema, truncate_mcp_description};
use crate::task_store::{TaskStore, server_identity};
use crate::types::{
    HydratedMcpServer, LoadedMcpTool, McpAuthMode, McpAuthScope, McpConfigSource, McpIcon,
    McpOAuthRuntimeContext, McpServerAuthConfig, McpServerTransport, McpToolErrorEntry,
    McpToolInvoker, McpValidatedToolSummary, McpValidationResult,
};

/// Largest stdout frame accepted from a stdio server. Enforced while reading, so a server that
/// streams one unterminated message cannot grow the line buffer without bound.
const MAX_STDIO_LINE_BYTES: usize = 10 * 1024 * 1024;
/// Upper bound on HTTP error response bodies buffered into memory.
const MAX_HTTP_ERROR_BODY_BYTES: usize = 64 * 1024;
/// Upper bound on HTTP JSON-RPC response bodies buffered into memory.
const MAX_HTTP_JSON_BODY_BYTES: usize = MAX_STDIO_LINE_BYTES;
/// Chunk size used to discard stdio stderr without buffering whole lines.
const STDERR_DRAIN_CHUNK_BYTES: usize = 8 * 1024;
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const SSE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const VALIDATION_TIMEOUT: Duration = Duration::from_secs(10);
/// Bounded queue depth for server-initiated JSON-RPC requests read off a legacy SSE stream.
const MAX_PENDING_SSE_SERVER_REQUESTS: usize = 128;
/// Maximum concurrent responder tasks spawned for server-initiated requests per transport.
const MAX_CONCURRENT_SERVER_REQUESTS: usize = 32;

const SAFE_ENV_PASSTHROUGH_KEYS: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "TEMP",
    "TMP",
    "TERM",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "COWORK_HOME_OVERRIDE",
    "SystemRoot",
    "COMSPEC",
    "PATHEXT",
    "APPDATA",
    "LOCALAPPDATA",
    "USERPROFILE",
];

fn build_safe_child_env(
    base_env: &HashMap<String, String>,
    explicit_env: Option<&HashMap<String, String>>,
) -> HashMap<String, String> {
    let mut env = HashMap::new();
    for &key in SAFE_ENV_PASSTHROUGH_KEYS {
        if let Some(val) = base_env.get(key) {
            env.insert(key.to_owned(), val.clone());
        } else if (key == "PATH" || (cfg!(windows) && key == "SystemRoot"))
            && let Ok(value) = std::env::var(key)
        {
            env.insert(key.to_owned(), value);
        }
    }
    if let Some(extra) = explicit_env {
        for (k, v) in extra {
            env.insert(k.clone(), v.clone());
        }
    }
    env.remove("COWORK_DESKTOP_PARENT_MANAGED");
    env
}

/// Deadlines applied by every transport.
#[derive(Clone, Copy, Debug)]
struct TransportTimeouts {
    /// Opening a legacy SSE stream: the GET's response headers, then the `endpoint` event.
    /// The event stream itself stays open indefinitely once established.
    connect: Duration,
    /// One JSON-RPC exchange end to end: writing or POSTing the message (including HTTP
    /// response headers and body) and waiting for the matching response.
    request: Duration,
}

impl Default for TransportTimeouts {
    fn default() -> Self {
        Self {
            connect: SSE_CONNECT_TIMEOUT,
            request: DEFAULT_REQUEST_TIMEOUT,
        }
    }
}

/// Why a JSON-RPC exchange failed, kept structured so the protocol layer can tell a modern
/// server's error (era detection), an expired legacy HTTP session, and a timeout apart.
#[derive(Debug, Clone)]
pub(crate) enum TransportError {
    /// The server answered with a JSON-RPC error.
    Rpc(RpcError),
    /// The HTTP endpoint answered with a non-success status.
    Http {
        status: u16,
        body: String,
    },
    /// Legacy Streamable HTTP: the server no longer knows our `Mcp-Session-Id` (HTTP 404).
    SessionExpired,
    Timeout(String),
    Other(String),
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rpc(err) => f.write_str(&err.message),
            Self::Http { status, body } => write!(f, "MCP HTTP POST returned {status}: {body}"),
            Self::SessionExpired => f.write_str("MCP HTTP session expired"),
            Self::Timeout(msg) | Self::Other(msg) => f.write_str(msg),
        }
    }
}

impl From<String> for TransportError {
    fn from(msg: String) -> Self {
        Self::Other(msg)
    }
}

/// How long one request may take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RequestTimeout {
    /// The transport's [`TransportTimeouts::request`].
    #[default]
    Default,
    /// No deadline: a long-lived request such as `subscriptions/listen`, or one whose caller
    /// enforces its own (progress-extended) deadline.
    Unbounded,
    After(Duration),
}

/// Per-request options beyond method and params.
#[derive(Clone, Debug, Default)]
pub(crate) struct RequestOptions {
    /// Extra HTTP headers (Streamable HTTP only), e.g. `Mcp-Param-*`.
    pub headers: Vec<(String, String)>,
    pub timeout: RequestTimeout,
    /// Receives the JSON-RPC id the transport assigns, so a caller can send
    /// `notifications/cancelled` for it.
    pub id_slot: Option<Arc<AtomicU64>>,
}

type PendingMap = DashMap<u64, oneshot::Sender<Result<Value, TransportError>>>;

/// Handles what a server sends that is not a response to us: its requests (`ping`,
/// `roots/list`, `sampling/createMessage`, `elicitation/create`) and its notifications
/// (progress, logging, list changes, task status).
#[async_trait]
pub(crate) trait ServerMessageSink: Send + Sync {
    /// The result for a server request, or the JSON-RPC error object to answer with.
    async fn handle_request(&self, method: &str, params: Value) -> Result<Value, Value>;
    fn handle_notification(&self, method: &str, params: &Value);
}

/// Answers `ping` and refuses everything else; drops notifications. Used where no protocol
/// client is attached (transport tests).
#[cfg(test)]
pub(crate) struct DefaultServerMessageSink;

#[cfg(test)]
#[async_trait]
impl ServerMessageSink for DefaultServerMessageSink {
    async fn handle_request(&self, method: &str, _params: Value) -> Result<Value, Value> {
        default_request_result(method)
    }
    fn handle_notification(&self, _method: &str, _params: &Value) {}
}

pub(crate) fn default_request_result(method: &str) -> Result<Value, Value> {
    if method == "ping" {
        Ok(json!({}))
    } else {
        Err(json!({ "code": METHOD_NOT_FOUND, "message": format!("Method not found: {method}") }))
    }
}

#[cfg(test)]
pub(crate) fn default_sink() -> Arc<dyn ServerMessageSink> {
    Arc::new(DefaultServerMessageSink)
}

/// A request the server sent us, waiting for its answer.
pub(crate) struct IncomingRequest {
    pub id: Value,
    pub method: String,
    pub params: Value,
}

/// Runs the sink for `req` and builds the JSON-RPC response frame to send back.
async fn answer_server_request(sink: &dyn ServerMessageSink, req: IncomingRequest) -> Value {
    match sink.handle_request(&req.method, req.params).await {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": req.id, "result": result }),
        Err(error) => json!({ "jsonrpc": "2.0", "id": req.id, "error": error }),
    }
}

#[async_trait]
pub(crate) trait RpcTransport: Send + Sync {
    async fn request_raw(
        &self,
        method: &str,
        params: Option<Value>,
        opts: &RequestOptions,
    ) -> Result<Value, TransportError>;
    async fn request(&self, method: &str, params: Option<Value>) -> Result<Value, String> {
        self.request_raw(method, params, &RequestOptions::default())
            .await
            .map_err(|e| e.to_string())
    }
    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), String>;
    fn set_negotiated_protocol_version(&self, _version: String) {}
    /// Undoes an era probe's [`Self::set_modern`] and version before a legacy handshake.
    fn clear_era(&self) {}
    /// Switches the transport to the modern (2026-07-28) era: no sessions, no server stream,
    /// and on HTTP the `Mcp-Method` / `Mcp-Name` headers on every request.
    fn set_modern(&self) {}
    /// Whether `notifications/cancelled` may be sent (modern HTTP cancels by closing the stream).
    fn sends_cancel_notifications(&self) -> bool {
        true
    }
    /// Legacy Streamable HTTP: opens the GET stream for server-initiated messages.
    async fn open_server_stream(self: Arc<Self>) {}
    async fn close(&self);
    /// False once the connection can no longer deliver responses (see
    /// [`McpToolInvoker::is_healthy`]).
    fn is_healthy(&self) -> bool {
        true
    }
}

/// The deadline a request runs under.
fn deadline_for(opts: &RequestOptions, default: Duration) -> Option<Duration> {
    match opts.timeout {
        RequestTimeout::Default => Some(default),
        RequestTimeout::Unbounded => None,
        RequestTimeout::After(d) => Some(d),
    }
}

/// Awaits `fut` under an optional deadline.
async fn with_deadline<T>(
    deadline: Option<Duration>,
    fut: impl std::future::Future<Output = Result<T, TransportError>>,
    what: impl FnOnce() -> String,
) -> Result<T, TransportError> {
    match deadline {
        Some(d) => tokio::time::timeout(d, fut)
            .await
            .unwrap_or_else(|_| Err(TransportError::Timeout(what()))),
        None => fut.await,
    }
}

/// Aborts a spawned task when dropped, so a connect cancelled mid-handshake does not leave its
/// background reader running detached.
struct AbortOnDrop(Option<tokio::task::JoinHandle<()>>);

impl AbortOnDrop {
    fn into_inner(mut self) -> Option<tokio::task::JoinHandle<()>> {
        self.0.take()
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

/// Sends `signal` to the stdio child's whole process group (`-pgid`) and to the child itself.
#[cfg(unix)]
fn signal_process_group(pid: Option<u32>, signal: libc::c_int) {
    let Some(raw_pid) = pid.and_then(|p| i32::try_from(p).ok()) else {
        return;
    };
    // SAFETY: plain `kill(2)` calls with a pid we spawned (and still own: its `Child` has not
    // been reaped, so the pid and its process group id cannot have been reused).
    unsafe {
        let _ = libc::kill(-raw_pid, signal);
        let _ = libc::kill(raw_pid, signal);
    }
}

// ============================================================================
// 1. Stdio MCP Transport
// ============================================================================

type SharedStdin = Arc<tokio::sync::Mutex<Option<ChildStdin>>>;

struct StdioTransport {
    stdin: SharedStdin,
    child: tokio::sync::Mutex<Option<Child>>,
    pid: Option<u32>,
    pending: Arc<PendingMap>,
    next_id: AtomicU64,
    closed: AtomicBool,
    /// Set by the stdout reader when it exits (EOF, read error, oversized frame): the server can
    /// no longer answer, so requests fail fast and the cache reconnects.
    reader_done: Arc<AtomicBool>,
    request_timeout: Duration,
    reader_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    stderr_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Drop for StdioTransport {
    /// A transport dropped without [`RpcTransport::close`] (e.g. a connect or validation
    /// cancelled mid-handshake) must not leak its child process tree or reader tasks:
    /// `kill_on_drop` only reaches the direct child, not the `npx`/`uvx` grandchildren in its
    /// process group.
    fn drop(&mut self) {
        if let Some(handle) = self.reader_task.get_mut().take() {
            handle.abort();
        }
        if let Some(handle) = self.stderr_task.get_mut().take() {
            handle.abort();
        }
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let child = self.child.get_mut().take();
        let Some(mut child) = child else {
            return;
        };
        // `child` is not reaped yet (only `close` and the task below wait on it), so its pid —
        // and with it the process group id — cannot have been reused.
        #[cfg(unix)]
        signal_process_group(self.pid, libc::SIGTERM);
        let pid = self.pid;
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move {
                    if tokio::time::timeout(Duration::from_millis(600), child.wait())
                        .await
                        .is_err()
                    {
                        #[cfg(unix)]
                        signal_process_group(pid, libc::SIGKILL);
                        let _ = child.kill().await;
                    }
                });
            }
            Err(_) => {
                #[cfg(unix)]
                signal_process_group(pid, libc::SIGKILL);
                let _ = pid;
                // `kill_on_drop` kills the direct child as `child` drops here.
            }
        }
    }
}

impl StdioTransport {
    #[cfg(test)]
    async fn connect(
        command_bin: &str,
        args: &[String],
        cwd: Option<&str>,
        base_env: &HashMap<String, String>,
        explicit_env: Option<&HashMap<String, String>>,
        timeouts: TransportTimeouts,
    ) -> Result<Arc<Self>, String> {
        Self::connect_with_sink(
            command_bin,
            args,
            cwd,
            base_env,
            explicit_env,
            timeouts,
            MAX_STDIO_LINE_BYTES,
            default_sink(),
        )
        .await
    }

    /// [`Self::connect`] with an explicit stdout frame cap (tests use a small one).
    #[cfg(all(test, unix))]
    async fn connect_with_line_limit(
        command_bin: &str,
        args: &[String],
        cwd: Option<&str>,
        base_env: &HashMap<String, String>,
        explicit_env: Option<&HashMap<String, String>>,
        timeouts: TransportTimeouts,
        max_line_bytes: usize,
    ) -> Result<Arc<Self>, String> {
        Self::connect_with_sink(
            command_bin,
            args,
            cwd,
            base_env,
            explicit_env,
            timeouts,
            max_line_bytes,
            default_sink(),
        )
        .await
    }

    /// Spawns the server and starts its stdout reader, routing server requests and
    /// notifications to `sink`.
    #[allow(clippy::too_many_arguments)]
    async fn connect_with_sink(
        command_bin: &str,
        args: &[String],
        cwd: Option<&str>,
        base_env: &HashMap<String, String>,
        explicit_env: Option<&HashMap<String, String>>,
        timeouts: TransportTimeouts,
        max_line_bytes: usize,
        sink: Arc<dyn ServerMessageSink>,
    ) -> Result<Arc<Self>, String> {
        let mut cmd = Command::new(command_bin);
        cmd.args(args)
            .env_clear()
            .envs(build_safe_child_env(base_env, explicit_env))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
            cmd.current_dir(dir);
        }

        #[cfg(unix)]
        {
            cmd.process_group(0);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn MCP stdio command \"{command_bin}\": {e}"))?;
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Failed to open stdin pipe for MCP stdio child".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to open stdout pipe for MCP stdio child".to_owned())?;
        let stderr = child.stderr.take();

        let pending: Arc<PendingMap> = Arc::new(DashMap::new());
        let pending_reader = Arc::clone(&pending);
        let stdin: SharedStdin = Arc::new(tokio::sync::Mutex::new(Some(stdin)));
        let reply_stdin = Arc::clone(&stdin);
        let reader_done = Arc::new(AtomicBool::new(false));
        let reader_done_flag = Arc::clone(&reader_done);

        let reply_permits = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_SERVER_REQUESTS));
        let reader_task = tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::with_capacity(4096);
            let exit_reason = loop {
                buf.clear();
                match read_bounded_line(&mut reader, &mut buf, max_line_bytes).await {
                    Ok(BoundedLine::Eof) | Err(_) => {
                        break "MCP stdio server closed stdout".to_owned();
                    }
                    Ok(BoundedLine::Overflow) => {
                        // Stop reading: the frame can never be parsed, and resynchronising on
                        // the next newline would mean consuming an unbounded message.
                        break format!(
                            "MCP stdio message exceeded {} limit; connection closed",
                            describe_byte_limit(max_line_bytes)
                        );
                    }
                    Ok(BoundedLine::Line) => {}
                }
                let Ok(line) = std::str::from_utf8(&buf) else {
                    continue;
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(msg) = serde_json::from_str::<Value>(trimmed) {
                    for req in dispatch_incoming(&pending_reader, &msg, sink.as_ref()) {
                        let Ok(permit) = Arc::clone(&reply_permits).try_acquire_owned() else {
                            tracing::warn!(
                                method = %req.method,
                                "dropping MCP stdio server-initiated request: concurrency limit reached"
                            );
                            continue;
                        };
                        // Off the reader task: answering may wait on the user (elicitation),
                        // and a full stdin pipe must never stall response dispatch.
                        let stdin = Arc::clone(&reply_stdin);
                        let sink = Arc::clone(&sink);
                        tokio::spawn(async move {
                            let _permit = permit;
                            let reply = answer_server_request(sink.as_ref(), req).await;
                            let _ = write_stdio_frame(&stdin, &reply).await;
                        });
                    }
                }
            };
            // Flag first (marks the connection unhealthy), then drain: a request that registers
            // after the drain sees the flag.
            reader_done_flag.store(true, Ordering::SeqCst);
            let keys: Vec<u64> = pending_reader.iter().map(|e| *e.key()).collect();
            for k in keys {
                if let Some((_, tx)) = pending_reader.remove(&k) {
                    let _ = tx.send(Err(TransportError::Other(exit_reason.clone())));
                }
            }
        });

        let stderr_task = stderr.map(|mut err_pipe| {
            tokio::spawn(async move {
                // Discard in fixed-size chunks: a newline-delimited read would buffer an
                // unterminated stderr stream without bound.
                let mut chunk = vec![0u8; STDERR_DRAIN_CHUNK_BYTES];
                while let Ok(n) = err_pipe.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                }
            })
        });

        Ok(Arc::new(Self {
            stdin,
            child: tokio::sync::Mutex::new(Some(child)),
            pid,
            pending,
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            reader_done,
            request_timeout: timeouts.request,
            reader_task: Mutex::new(Some(reader_task)),
            stderr_task: Mutex::new(stderr_task),
        }))
    }

    /// Writes `frame` from a detached task so a caller whose deadline expires mid-write
    /// cannot leave a torn line in the pipe; queued frames still go out whole and in order.
    async fn write_frame(&self, frame: Value) -> Result<(), String> {
        let stdin = Arc::clone(&self.stdin);
        tokio::spawn(async move { write_stdio_frame(&stdin, &frame).await })
            .await
            .unwrap_or_else(|e| Err(format!("MCP stdio write task failed: {e}")))
    }
}

/// Outcome of [`read_bounded_line`].
#[derive(Debug, PartialEq, Eq)]
enum BoundedLine {
    /// A newline-terminated line, or the unterminated tail before EOF, is in the buffer.
    Line,
    /// EOF with nothing buffered.
    Eof,
    /// The line exceeded the cap before its newline; the buffer holds at most the cap.
    Overflow,
}

/// Like `read_until(b'\n')`, but checks `max_len` (excluding the newline) chunk by chunk, so
/// `buf` never grows past `max_len` however long the line is.
async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_len: usize,
) -> std::io::Result<BoundedLine> {
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(if buf.is_empty() {
                BoundedLine::Eof
            } else {
                BoundedLine::Line
            });
        }
        let newline = available.iter().position(|&b| b == b'\n');
        let content_len = newline.unwrap_or(available.len());
        if buf.len() + content_len > max_len {
            return Ok(BoundedLine::Overflow);
        }
        let take = newline.map_or(available.len(), |i| i + 1);
        buf.extend_from_slice(&available[..take]);
        reader.consume(take);
        if newline.is_some() {
            return Ok(BoundedLine::Line);
        }
    }
}

fn describe_byte_limit(bytes: usize) -> String {
    const MIB: usize = 1024 * 1024;
    if bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else {
        format!("{bytes} byte")
    }
}

async fn write_stdio_frame(stdin: &SharedStdin, frame: &Value) -> Result<(), String> {
    let mut line = serde_json::to_vec(frame).map_err(|e| e.to_string())?;
    line.push(b'\n');
    let mut guard = stdin.lock().await;
    let stdin = guard
        .as_mut()
        .ok_or_else(|| "MCP stdio stdin is closed".to_owned())?;
    stdin
        .write_all(&line)
        .await
        .map_err(|e| format!("Failed writing to MCP stdio stdin: {e}"))?;
    stdin
        .flush()
        .await
        .map_err(|e| format!("Failed flushing MCP stdio stdin: {e}"))
}

#[async_trait]
impl RpcTransport for StdioTransport {
    async fn request_raw(
        &self,
        method: &str,
        params: Option<Value>,
        opts: &RequestOptions,
    ) -> Result<Value, TransportError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("MCP stdio connection is closed".to_owned().into());
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        if let Some(slot) = &opts.id_slot {
            slot.store(id, Ordering::SeqCst);
        }
        let (tx, rx) = oneshot::channel();
        self.pending.insert(id, tx);
        if self.reader_done.load(Ordering::SeqCst) {
            self.pending.remove(&id);
            return Err("MCP stdio server closed stdout".to_owned().into());
        }

        let mut payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
        });
        if let Some(p) = params {
            payload["params"] = p;
        }

        // The deadline covers the write too: a server that stops reading stdin fills the
        // pipe and would otherwise block the write forever.
        let outcome = with_deadline(
            deadline_for(opts, self.request_timeout),
            async {
                self.write_frame(payload).await?;
                rx.await.unwrap_or_else(|_| {
                    Err(format!("MCP stdio request \"{method}\" canceled").into())
                })
            },
            || format!("MCP stdio request \"{method}\" timed out"),
        )
        .await;
        self.pending.remove(&id);
        outcome
    }

    fn is_healthy(&self) -> bool {
        !self.closed.load(Ordering::SeqCst) && !self.reader_done.load(Ordering::SeqCst)
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), String> {
        let mut payload = json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        if let Some(p) = params {
            payload["params"] = p;
        }
        tokio::time::timeout(self.request_timeout, self.write_frame(payload))
            .await
            .unwrap_or_else(|_| Err(format!("MCP stdio notification \"{method}\" timed out")))
    }

    async fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        // 1. Close stdin first so well-behaved servers exit cleanly. A write blocked on a full
        //    pipe holds the lock indefinitely; don't wait on it, since killing the process
        //    group below fails that write.
        if let Ok(mut stdin) =
            tokio::time::timeout(Duration::from_millis(200), self.stdin.lock()).await
        {
            stdin.take();
        }

        // 2. Signal the entire process group (`-pgid`) and wait briefly, escalating to SIGKILL
        #[cfg(unix)]
        signal_process_group(self.pid, libc::SIGTERM);

        if let Some(mut child) = self.child.lock().await.take()
            && tokio::time::timeout(Duration::from_millis(600), child.wait())
                .await
                .is_err()
        {
            #[cfg(unix)]
            signal_process_group(self.pid, libc::SIGKILL);
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
        }

        if let Some(handle) = self.reader_task.lock().take() {
            handle.abort();
        }
        if let Some(handle) = self.stderr_task.lock().take() {
            handle.abort();
        }
        // The aborted reader may not have drained in-flight requests; fail them now rather
        // than leaving callers waiting for the request timeout.
        let keys: Vec<u64> = self.pending.iter().map(|e| *e.key()).collect();
        for k in keys {
            if let Some((_, tx)) = self.pending.remove(&k) {
                let _ = tx.send(Err("MCP stdio connection is closed".to_owned().into()));
            }
        }
    }
}

// ============================================================================
// 2. Legacy SSE MCP Transport
// ============================================================================

struct SseTransport {
    client: reqwest::Client,
    endpoint_url: Url,
    headers: Mutex<HashMap<String, String>>,
    oauth_ctx: Option<McpOAuthRuntimeContext>,
    pending: Arc<PendingMap>,
    sink: Arc<dyn ServerMessageSink>,
    next_id: AtomicU64,
    request_timeout: Duration,
    /// Set by the event-stream task when the SSE stream ends or errors: responses can no longer
    /// arrive, so requests fail fast and the cache reconnects.
    stream_done: Arc<AtomicBool>,
    stream_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    reply_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Drop for SseTransport {
    /// Dropping the transport without [`RpcTransport::close`] must still end the open event
    /// stream and the reply task instead of leaving them detached.
    fn drop(&mut self) {
        if let Some(handle) = self.stream_task.get_mut().take() {
            handle.abort();
        }
        if let Some(handle) = self.reply_task.get_mut().take() {
            handle.abort();
        }
    }
}

impl SseTransport {
    #[cfg(test)]
    async fn connect(
        sse_url_str: &str,
        initial_headers: Option<&HashMap<String, String>>,
        oauth_ctx: Option<McpOAuthRuntimeContext>,
        timeouts: TransportTimeouts,
    ) -> Result<Arc<Self>, String> {
        Self::connect_with_sink(
            sse_url_str,
            initial_headers,
            oauth_ctx,
            timeouts,
            default_sink(),
        )
        .await
    }

    async fn connect_with_sink(
        sse_url_str: &str,
        initial_headers: Option<&HashMap<String, String>>,
        oauth_ctx: Option<McpOAuthRuntimeContext>,
        timeouts: TransportTimeouts,
        sink: Arc<dyn ServerMessageSink>,
    ) -> Result<Arc<Self>, String> {
        let sse_url = Url::parse(sse_url_str).map_err(|e| format!("Invalid SSE URL: {e}"))?;
        let client = build_mcp_http_client(&sse_url)?;
        let mut headers = initial_headers.cloned().unwrap_or_default();

        // Bound only the wait for response headers; the event stream body stays unbounded.
        let resp = tokio::time::timeout(
            timeouts.connect,
            Self::open_sse_stream(&client, &sse_url, &mut headers, oauth_ctx.as_ref()),
        )
        .await
        .map_err(|_| "Timed out waiting for MCP SSE stream response".to_owned())??;
        let mut event_stream = safe_eventsource_stream(resp.bytes_stream());

        let (ep_tx, ep_rx) = oneshot::channel::<Result<Url, String>>();
        let mut ep_tx_opt = Some(ep_tx);
        let pending: Arc<PendingMap> = Arc::new(DashMap::new());
        let pending_reader = Arc::clone(&pending);
        let stream_sink = Arc::clone(&sink);
        let base_sse_url = sse_url.clone();
        // Server-initiated requests are answered and POSTed by a responder task that owns the
        // transport (headers/OAuth); the stream task only queues them.
        let (reply_tx, mut reply_rx) =
            tokio::sync::mpsc::channel::<IncomingRequest>(MAX_PENDING_SSE_SERVER_REQUESTS);
        let stream_done = Arc::new(AtomicBool::new(false));
        let stream_done_flag = Arc::clone(&stream_done);

        let stream_task = AbortOnDrop(Some(tokio::spawn(async move {
            while let Some(item) = event_stream.next().await {
                let Ok(ev) = item else {
                    break;
                };
                if ev.event == "endpoint" {
                    if let Some(tx) = ep_tx_opt.take() {
                        let candidate = ev.data.trim();
                        match base_sse_url.join(candidate) {
                            Ok(resolved) => {
                                if same_origin(&base_sse_url, &resolved) {
                                    let _ = tx.send(Ok(resolved));
                                } else {
                                    let _ = tx.send(Err(format!(
                                        "Cross-origin MCP SSE endpoint rejected: {resolved} does not match {base_sse_url}"
                                    )));
                                    break;
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(Err(format!("Invalid SSE endpoint URL: {e}")));
                                break;
                            }
                        }
                    }
                } else if (ev.event.is_empty() || ev.event == "message")
                    && let Ok(msg) = serde_json::from_str::<Value>(ev.data.trim())
                {
                    for req in dispatch_incoming(&pending_reader, &msg, stream_sink.as_ref()) {
                        match reply_tx.try_send(req) {
                            Ok(()) => {}
                            Err(tokio::sync::mpsc::error::TrySendError::Full(dropped)) => {
                                tracing::warn!(
                                    method = %dropped.method,
                                    "dropping MCP SSE server-initiated request: responder queue full"
                                );
                            }
                            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => break,
                        }
                    }
                }
            }
            if let Some(tx) = ep_tx_opt.take() {
                let _ = tx.send(Err(
                    "SSE stream closed before emitting endpoint event".to_owned()
                ));
            }
            // Flag first, then drain: a request that registers after the drain sees the flag.
            stream_done_flag.store(true, Ordering::SeqCst);
            let keys: Vec<u64> = pending_reader.iter().map(|e| *e.key()).collect();
            for k in keys {
                if let Some((_, tx)) = pending_reader.remove(&k) {
                    let _ = tx.send(Err("MCP SSE stream closed".to_owned().into()));
                }
            }
        })));

        // `stream_task` aborts on every early return, and if this connect is cancelled.
        let endpoint_url = match tokio::time::timeout(timeouts.connect, ep_rx).await {
            Ok(Ok(Ok(u))) => u,
            Ok(Ok(Err(e))) => return Err(e),
            _ => return Err("Timed out waiting for MCP SSE endpoint event".to_owned()),
        };

        let transport = Arc::new(Self {
            client,
            endpoint_url,
            headers: Mutex::new(headers),
            oauth_ctx,
            pending,
            sink,
            next_id: AtomicU64::new(1),
            request_timeout: timeouts.request,
            stream_done,
            stream_task: Mutex::new(stream_task.into_inner()),
            reply_task: Mutex::new(None),
        });
        let weak = Arc::downgrade(&transport);
        let reply_permits = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_SERVER_REQUESTS));
        let reply_task = tokio::spawn(async move {
            while let Some(req) = reply_rx.recv().await {
                let Some(transport) = weak.upgrade() else {
                    break;
                };
                let Ok(permit) = Arc::clone(&reply_permits).try_acquire_owned() else {
                    tracing::warn!(
                        method = %req.method,
                        "dropping MCP SSE server-initiated request: concurrency limit reached"
                    );
                    continue;
                };
                // Answer each request on its own task: one waiting on the user must not hold
                // up the others.
                tokio::spawn(async move {
                    let _permit = permit;
                    let reply = answer_server_request(transport.sink.as_ref(), req).await;
                    let _ = tokio::time::timeout(
                        transport.request_timeout,
                        transport.post_json(&reply),
                    )
                    .await;
                });
            }
        });
        *transport.reply_task.lock() = Some(reply_task);
        Ok(transport)
    }

    async fn open_sse_stream(
        client: &reqwest::Client,
        url: &Url,
        headers: &mut HashMap<String, String>,
        oauth_ctx: Option<&McpOAuthRuntimeContext>,
    ) -> Result<reqwest::Response, String> {
        for attempt in 0..2 {
            let mut req = client
                .get(url.clone())
                .header("Accept", "text/event-stream");
            for (k, v) in headers.iter() {
                req = req.header(k, v);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| format!("MCP SSE GET failed: {e}"))?;
            if (resp.status() == StatusCode::UNAUTHORIZED || resp.status() == StatusCode::FORBIDDEN)
                && attempt == 0
                && let Some(ctx) = oauth_ctx
            {
                let fresh = refresh_oauth_access_token(ctx).await?;
                set_bearer_header(headers, &fresh);
                continue;
            }
            if !resp.status().is_success() {
                return Err(format!("MCP SSE GET returned HTTP {}", resp.status()));
            }
            return Ok(resp);
        }
        Err("MCP SSE authentication failed".to_owned())
    }

    async fn post_json(&self, payload: &Value) -> Result<Option<Value>, String> {
        for attempt in 0..2 {
            let hdrs = self.headers.lock().clone();
            let mut req = self
                .client
                .post(self.endpoint_url.clone())
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream");
            for (k, v) in &hdrs {
                req = req.header(k, v);
            }
            let resp = req
                .json(payload)
                .send()
                .await
                .map_err(|e| format!("MCP SSE POST failed: {e}"))?;
            if (resp.status() == StatusCode::UNAUTHORIZED || resp.status() == StatusCode::FORBIDDEN)
                && attempt == 0
                && let Some(ctx) = self.oauth_ctx.as_ref()
            {
                let fresh = refresh_oauth_access_token(ctx).await?;
                set_bearer_header(&mut self.headers.lock(), &fresh);
                continue;
            }
            if !resp.status().is_success() {
                return Err(format!("MCP SSE POST returned HTTP {}", resp.status()));
            }
            let ct = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ct.contains("application/json") {
                let bytes = read_body_limited(resp, MAX_HTTP_JSON_BODY_BYTES)
                    .await
                    .map_err(|e| format!("MCP SSE POST response failed: {e}"))?;
                if let Ok(txt) = std::str::from_utf8(&bytes)
                    && !txt.trim().is_empty()
                    && let Ok(val) = serde_json::from_str::<Value>(txt)
                {
                    return Ok(Some(val));
                }
            }
            return Ok(None);
        }
        Err("MCP SSE POST failed after OAuth refresh".to_owned())
    }
}

#[async_trait]
impl RpcTransport for SseTransport {
    async fn request_raw(
        &self,
        method: &str,
        params: Option<Value>,
        opts: &RequestOptions,
    ) -> Result<Value, TransportError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        if let Some(slot) = &opts.id_slot {
            slot.store(id, Ordering::SeqCst);
        }
        let (tx, rx) = oneshot::channel();
        self.pending.insert(id, tx);
        if self.stream_done.load(Ordering::SeqCst) {
            self.pending.remove(&id);
            return Err("MCP SSE stream closed".to_owned().into());
        }

        let mut payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
        });
        if let Some(p) = params {
            payload["params"] = p;
        }

        // One deadline covers the POST (response headers and body) and the wait for the
        // response on the event stream: a server that accepts the POST but never answers it
        // must not stall the caller.
        let outcome = with_deadline(
            deadline_for(opts, self.request_timeout),
            async {
                if let Some(direct_msg) = self.post_json(&payload).await? {
                    for req in dispatch_incoming(&self.pending, &direct_msg, self.sink.as_ref()) {
                        let reply = answer_server_request(self.sink.as_ref(), req).await;
                        let _ = self.post_json(&reply).await;
                    }
                }
                rx.await.unwrap_or_else(|_| {
                    Err(format!("MCP SSE request \"{method}\" canceled").into())
                })
            },
            || format!("MCP SSE request \"{method}\" timed out"),
        )
        .await;
        self.pending.remove(&id);
        outcome
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), String> {
        let mut payload = json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        if let Some(p) = params {
            payload["params"] = p;
        }
        match tokio::time::timeout(self.request_timeout, self.post_json(&payload)).await {
            Ok(res) => res.map(|_| ()),
            Err(_) => Err(format!("MCP SSE notification \"{method}\" timed out")),
        }
    }

    async fn close(&self) {
        self.stream_done.store(true, Ordering::SeqCst);
        if let Some(handle) = self.stream_task.lock().take() {
            handle.abort();
        }
        if let Some(handle) = self.reply_task.lock().take() {
            handle.abort();
        }
        let keys: Vec<u64> = self.pending.iter().map(|e| *e.key()).collect();
        for k in keys {
            if let Some((_, tx)) = self.pending.remove(&k) {
                let _ = tx.send(Err("MCP SSE transport closed".to_owned().into()));
            }
        }
    }

    fn is_healthy(&self) -> bool {
        !self.stream_done.load(Ordering::SeqCst)
    }
}

// ============================================================================
// 3. StreamableHTTP MCP Transport
// ============================================================================

struct StreamableHttpTransport {
    client: reqwest::Client,
    url: Url,
    headers: Mutex<HashMap<String, String>>,
    oauth_ctx: Option<McpOAuthRuntimeContext>,
    session_id: Mutex<Option<String>>,
    protocol_version: Mutex<Option<String>>,
    next_id: AtomicU64,
    closed: AtomicBool,
    /// Modern (2026-07-28) era: no sessions or server stream, and `Mcp-Method` / `Mcp-Name` on
    /// every request.
    modern: AtomicBool,
    /// The legacy server stream found the session gone: the cache reconnects.
    session_lost: Arc<AtomicBool>,
    /// The legacy server stream could not be reopened and was given up on. Requests may still
    /// work, but server notifications (a changed tool list among them) no longer arrive, so the
    /// connection is unhealthy and the cache replaces it.
    server_stream_lost: Arc<AtomicBool>,
    /// Base delay between attempts to reopen the legacy server stream, in milliseconds.
    server_stream_retry_base_ms: AtomicU64,
    request_timeout: Duration,
    sink: Arc<dyn ServerMessageSink>,
    reply_permits: Arc<tokio::sync::Semaphore>,
    stream_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Drop for StreamableHttpTransport {
    fn drop(&mut self) {
        if let Some(handle) = self.stream_task.get_mut().take() {
            handle.abort();
        }
    }
}

/// How one attempt at the legacy GET server stream ended.
enum ServerStreamEnd {
    /// The server has no GET stream (`405`, or any other refusal): stop trying.
    Unsupported,
    /// `401`/`403`. On the first attempt the server simply does not offer us the stream; after
    /// the stream has been open, the credentials it was opened with (an expired OAuth token,
    /// say) stopped working.
    Unauthorized,
    /// `404` for our session: the session is gone.
    SessionExpired,
    /// The stream ended or broke after opening: reconnect (resuming with `Last-Event-ID`).
    Ended,
    /// The stream could not be opened: retry with backoff.
    Failed,
}

/// Most consecutive failed attempts to (re)open the legacy GET server stream.
const MAX_SERVER_STREAM_FAILURES: u32 = 5;
/// Base delay between those attempts; it doubles per failure, up to sixteen times.
const SERVER_STREAM_RETRY_BASE_MS: u64 = 500;

impl StreamableHttpTransport {
    #[cfg(test)]
    fn new(
        url_str: &str,
        initial_headers: Option<&HashMap<String, String>>,
        oauth_ctx: Option<McpOAuthRuntimeContext>,
        timeouts: TransportTimeouts,
    ) -> Result<Arc<Self>, String> {
        Self::new_with_sink(
            url_str,
            initial_headers,
            oauth_ctx,
            timeouts,
            default_sink(),
        )
    }

    fn new_with_sink(
        url_str: &str,
        initial_headers: Option<&HashMap<String, String>>,
        oauth_ctx: Option<McpOAuthRuntimeContext>,
        timeouts: TransportTimeouts,
        sink: Arc<dyn ServerMessageSink>,
    ) -> Result<Arc<Self>, String> {
        let url = Url::parse(url_str).map_err(|e| format!("Invalid HTTP MCP URL: {e}"))?;
        // No client-wide timeout: each request carries its own deadline, and long-lived
        // streams (GET server stream, `subscriptions/listen`) must stay open.
        let client = build_mcp_http_client(&url)?;
        Ok(Arc::new(Self {
            client,
            url,
            headers: Mutex::new(initial_headers.cloned().unwrap_or_default()),
            oauth_ctx,
            session_id: Mutex::new(None),
            protocol_version: Mutex::new(None),
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            modern: AtomicBool::new(false),
            session_lost: Arc::new(AtomicBool::new(false)),
            server_stream_lost: Arc::new(AtomicBool::new(false)),
            server_stream_retry_base_ms: AtomicU64::new(SERVER_STREAM_RETRY_BASE_MS),
            request_timeout: timeouts.request,
            sink,
            reply_permits: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_SERVER_REQUESTS)),
            stream_task: Mutex::new(None),
        }))
    }

    /// A POST of `payload` with every header the current era requires.
    fn build_post(
        &self,
        payload: &Value,
        extra: &[(String, String)],
        session_id: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let mut req = self
            .client
            .post(self.url.clone())
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        for (k, v) in self.headers.lock().iter() {
            req = req.header(k, v);
        }
        if let Some(proto_ver) = self.protocol_version.lock().clone() {
            req = req.header("MCP-Protocol-Version", proto_ver);
        }
        if self.modern.load(Ordering::SeqCst) {
            if let Some(method) = payload.get("method").and_then(Value::as_str) {
                req = req.header("Mcp-Method", method);
                if let Some(name) = crate::protocol::mcp_name_for(method, payload.get("params")) {
                    req = req.header("Mcp-Name", crate::protocol::encode_header_value(&name));
                }
            }
        } else if let Some(sid) = session_id {
            req = req.header("mcp-session-id", sid);
        }
        for (k, v) in extra {
            req = req.header(k, v);
        }
        req
    }

    fn current_auth_header(&self) -> Option<String> {
        self.headers
            .lock()
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
            .map(|(_, v)| v.clone())
    }

    async fn send_rpc(
        &self,
        payload: &Value,
        expected_id: Option<u64>,
        extra: &[(String, String)],
    ) -> Result<Option<Value>, TransportError> {
        for attempt in 0..2 {
            let sent_auth = self.current_auth_header();
            let sent_session_id = if self.modern.load(Ordering::SeqCst) {
                None
            } else {
                self.session_id.lock().clone()
            };
            let resp = self
                .build_post(payload, extra, sent_session_id.as_deref())
                .json(payload)
                .send()
                .await
                .map_err(|e| TransportError::Other(format!("MCP HTTP POST failed: {e}")))?;

            if (resp.status() == StatusCode::UNAUTHORIZED || resp.status() == StatusCode::FORBIDDEN)
                && attempt == 0
                && let Some(ctx) = self.oauth_ctx.as_ref()
            {
                // If a sibling concurrent request already rotated `Authorization` in-memory,
                // retry immediately with the new bearer token rather than re-refreshing.
                if self.current_auth_header() != sent_auth {
                    continue;
                }
                let fresh = refresh_oauth_access_token(ctx).await?;
                set_bearer_header(&mut self.headers.lock(), &fresh);
                continue;
            }

            let status = resp.status();
            if status == StatusCode::NOT_FOUND
                && !self.modern.load(Ordering::SeqCst)
                && let Some(ref sent_sid) = sent_session_id
            {
                // Compare-and-clear: only clear `self.session_id` if it still holds the expired
                // session ID we sent, so a delayed 404 from an older session never wipes a newly
                // re-initialized `sid2`. Still return `SessionExpired` so concurrent callers
                // synchronize on `reinit_lock` and retry with `sid2`.
                let mut guard = self.session_id.lock();
                if guard.as_deref() == Some(sent_sid.as_str()) {
                    *guard = None;
                }
                return Err(TransportError::SessionExpired);
            }
            if !status.is_success() {
                let body = read_body_capped(resp, MAX_HTTP_ERROR_BODY_BYTES).await;
                return Err(TransportError::Http {
                    status: status.as_u16(),
                    body,
                });
            }

            if !self.modern.load(Ordering::SeqCst)
                && let Some(resp_sid) = resp
                    .headers()
                    .get("mcp-session-id")
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                *self.session_id.lock() = Some(resp_sid.to_owned());
            }

            if resp.status() == StatusCode::ACCEPTED || expected_id.is_none() {
                return Ok(None);
            }

            let want_id = expected_id.unwrap_or_default();
            let ct = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();

            if ct.contains("text/event-stream") {
                let mut stream = safe_eventsource_stream(resp.bytes_stream());
                while let Some(item) = stream.next().await {
                    let ev = item.map_err(|e| {
                        TransportError::Other(format!("MCP StreamableHTTP SSE error: {e}"))
                    })?;
                    if ev.data.trim().is_empty() {
                        continue;
                    }
                    let Ok(msg) = serde_json::from_str::<Value>(ev.data.trim()) else {
                        continue;
                    };
                    let (result, requests) = route_http_message(&msg, want_id, self.sink.as_ref());
                    // Answer server-initiated requests (e.g. `ping`, an elicitation) on the same
                    // session before looking for our response; they may reuse our numeric id.
                    for req in requests {
                        let reply = answer_server_request(self.sink.as_ref(), req).await;
                        let _ = Box::pin(self.send_rpc(&reply, None, &[])).await;
                    }
                    if let Some(res) = result {
                        return res.map(Some);
                    }
                }
                return Err(TransportError::Other(
                    "MCP StreamableHTTP event-stream ended without matching JSON-RPC response"
                        .to_owned(),
                ));
            }
            let bytes = read_body_limited(resp, MAX_HTTP_JSON_BODY_BYTES)
                .await
                .map_err(|e| {
                    TransportError::Other(format!(
                        "Invalid JSON from MCP StreamableHTTP server: {e}"
                    ))
                })?;
            let msg: Value = serde_json::from_slice(&bytes).map_err(|e| {
                TransportError::Other(format!("Invalid JSON from MCP StreamableHTTP server: {e}"))
            })?;
            let (result, requests) = route_http_message(&msg, want_id, self.sink.as_ref());
            for req in requests {
                let reply = answer_server_request(self.sink.as_ref(), req).await;
                let _ = Box::pin(self.send_rpc(&reply, None, &[])).await;
            }
            return match result {
                Some(res) => res.map(Some),
                None => Err(TransportError::Other(
                    "MCP StreamableHTTP JSON response ID mismatch".to_owned(),
                )),
            };
        }
        Err(TransportError::Other(
            "MCP StreamableHTTP request failed after OAuth refresh".to_owned(),
        ))
    }

    /// One attempt at the legacy GET stream that carries server-initiated requests and
    /// notifications. Holds the transport only weakly while the stream is open, so dropping the
    /// transport still ends it.
    async fn server_stream_once(
        weak: &std::sync::Weak<Self>,
        last_event_id: &mut Option<String>,
    ) -> ServerStreamEnd {
        let (request, sink, reply_permits) = {
            let Some(this) = weak.upgrade() else {
                return ServerStreamEnd::Unsupported;
            };
            let Some(session_id) = this.session_id.lock().clone() else {
                return ServerStreamEnd::Unsupported;
            };
            let mut req = this
                .client
                .get(this.url.clone())
                .header("Accept", "text/event-stream")
                .header("mcp-session-id", session_id);
            for (k, v) in this.headers.lock().iter() {
                req = req.header(k, v);
            }
            if let Some(proto_ver) = this.protocol_version.lock().clone() {
                req = req.header("MCP-Protocol-Version", proto_ver);
            }
            if let Some(id) = last_event_id.as_deref() {
                req = req.header("Last-Event-ID", id);
            }
            (req, Arc::clone(&this.sink), Arc::clone(&this.reply_permits))
        };
        let resp = match request.send().await {
            Ok(resp) => resp,
            Err(_) => return ServerStreamEnd::Failed,
        };
        match resp.status() {
            s if s.is_success() => {}
            StatusCode::NOT_FOUND => return ServerStreamEnd::SessionExpired,
            StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::NOT_IMPLEMENTED
            | StatusCode::BAD_REQUEST
            | StatusCode::NOT_ACCEPTABLE => return ServerStreamEnd::Unsupported,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return ServerStreamEnd::Unauthorized;
            }
            _ => return ServerStreamEnd::Failed,
        }
        let mut stream = safe_eventsource_stream(resp.bytes_stream());
        while let Some(item) = stream.next().await {
            let Ok(ev) = item else {
                break;
            };
            if !ev.id.is_empty() {
                *last_event_id = Some(ev.id.clone());
            }
            let Ok(msg) = serde_json::from_str::<Value>(ev.data.trim()) else {
                continue;
            };
            // Responses to our POSTs never travel here unless a POST stream broke, and those
            // requests have already failed; only server requests and notifications matter.
            let (_, requests) = route_http_message(&msg, 0, sink.as_ref());
            for req in requests {
                let Ok(permit) = Arc::clone(&reply_permits).try_acquire_owned() else {
                    tracing::warn!(
                        method = %req.method,
                        "dropping MCP StreamableHTTP server-initiated request: concurrency limit reached"
                    );
                    continue;
                };
                let weak = weak.clone();
                let sink = Arc::clone(&sink);
                tokio::spawn(async move {
                    let _permit = permit;
                    let reply = answer_server_request(sink.as_ref(), req).await;
                    if let Some(this) = weak.upgrade() {
                        let _ = tokio::time::timeout(
                            this.request_timeout,
                            this.send_rpc(&reply, None, &[]),
                        )
                        .await;
                    }
                });
            }
        }
        ServerStreamEnd::Ended
    }
}

#[async_trait]
impl RpcTransport for StreamableHttpTransport {
    async fn request_raw(
        &self,
        method: &str,
        params: Option<Value>,
        opts: &RequestOptions,
    ) -> Result<Value, TransportError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        if let Some(slot) = &opts.id_slot {
            slot.store(id, Ordering::SeqCst);
        }
        let mut payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
        });
        if let Some(p) = params {
            payload["params"] = p;
        }
        // The per-POST work restarts on an OAuth retry and for each nested reply; this deadline
        // bounds the whole exchange.
        with_deadline(
            deadline_for(opts, self.request_timeout),
            self.send_rpc(&payload, Some(id), &opts.headers),
            || format!("MCP HTTP request \"{method}\" timed out"),
        )
        .await?
        .ok_or_else(|| {
            TransportError::Other(format!(
                "MCP HTTP request \"{method}\" returned empty 202 response"
            ))
        })
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), String> {
        // Modern Streamable HTTP has no client notifications: closing a request's stream is its
        // cancellation.
        if self.modern.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut payload = json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        if let Some(p) = params {
            payload["params"] = p;
        }
        match tokio::time::timeout(self.request_timeout, self.send_rpc(&payload, None, &[])).await {
            Ok(res) => res.map(|_| ()).map_err(|e| e.to_string()),
            Err(_) => Err(format!("MCP HTTP notification \"{method}\" timed out")),
        }
    }

    fn set_negotiated_protocol_version(&self, version: String) {
        *self.protocol_version.lock() = Some(version);
    }

    fn set_modern(&self) {
        self.modern.store(true, Ordering::SeqCst);
        *self.session_id.lock() = None;
    }

    fn clear_era(&self) {
        self.modern.store(false, Ordering::SeqCst);
        *self.protocol_version.lock() = None;
        *self.session_id.lock() = None;
    }

    fn sends_cancel_notifications(&self) -> bool {
        !self.modern.load(Ordering::SeqCst)
    }

    async fn open_server_stream(self: Arc<Self>) {
        if self.modern.load(Ordering::SeqCst) || self.session_id.lock().is_none() {
            return;
        }
        let weak = Arc::downgrade(&self);
        let session_lost = Arc::clone(&self.session_lost);
        let stream_lost = Arc::clone(&self.server_stream_lost);
        let retry_base_ms = self.server_stream_retry_base_ms.load(Ordering::SeqCst);
        let task = tokio::spawn(async move {
            let mut last_event_id = None;
            let mut failures = 0u32;
            let mut opened = false;
            loop {
                match Self::server_stream_once(&weak, &mut last_event_id).await {
                    ServerStreamEnd::Unsupported => break,
                    ServerStreamEnd::Unauthorized => {
                        // Refused from the start: the server does not offer us the stream, and
                        // the connection is fine without it. Refused only on reopening: the
                        // credentials expired, and notifications stop for good. Replacing the
                        // connection refreshes them through the handshake's POSTs, and a server
                        // that keeps refusing then lands in the first case, so this cannot loop.
                        if opened {
                            stream_lost.store(true, Ordering::SeqCst);
                        }
                        break;
                    }
                    ServerStreamEnd::SessionExpired => {
                        session_lost.store(true, Ordering::SeqCst);
                        break;
                    }
                    ServerStreamEnd::Ended => {
                        opened = true;
                        failures = 0;
                    }
                    ServerStreamEnd::Failed => {
                        failures += 1;
                        if failures > MAX_SERVER_STREAM_FAILURES {
                            // Giving up silently would leave a connection that still answers
                            // requests but never hears a notification again.
                            stream_lost.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                }
                match weak.upgrade() {
                    Some(this) if !this.closed.load(Ordering::SeqCst) => {}
                    _ => break,
                }
                tokio::time::sleep(Duration::from_millis(retry_base_ms << failures.min(4))).await;
            }
        });
        if let Some(prev) = self.stream_task.lock().replace(task) {
            prev.abort();
        }
    }

    async fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(handle) = self.stream_task.lock().take() {
            handle.abort();
        }
        let sid = self.session_id.lock().take();
        if let Some(session_id) = sid {
            let hdrs = self.headers.lock().clone();
            let mut req = self
                .client
                .delete(self.url.clone())
                .header("mcp-session-id", session_id);
            for (k, v) in &hdrs {
                req = req.header(k, v);
            }
            let _ = tokio::time::timeout(Duration::from_secs(3), req.send()).await;
        }
    }

    fn is_healthy(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
            && !self.session_lost.load(Ordering::SeqCst)
            && !self.server_stream_lost.load(Ordering::SeqCst)
    }
}

// ============================================================================
// Handshake, Tool Discovery & Connection Invoker
// ============================================================================

pub(crate) struct ServerConnectionBundle {
    pub server_name: String,
    pub invoker: Arc<dyn McpToolInvoker>,
    pub raw_tools: Vec<ListedTool>,
}

pub(crate) async fn connect_single_server_with_retries(
    server: &HydratedMcpServer,
    base_env: &HashMap<String, String>,
    opts: &ConnectOptions,
) -> Result<ServerConnectionBundle, String> {
    let retries = server.config.retries.unwrap_or(3).min(5);
    let mut last_err = String::new();
    for attempt in 0..=retries {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(u64::from(attempt.min(3)))).await;
        }
        match connect_and_list_once(server, base_env, opts).await {
            Ok(bundle) => return Ok(bundle),
            Err(err) => {
                last_err = err;
            }
        }
    }
    Err(last_err)
}

/// Opens the transport, runs the protocol client's era detection and handshake, and lists the
/// server's tools.
async fn connect_and_list_once(
    server: &HydratedMcpServer,
    base_env: &HashMap<String, String>,
    opts: &ConnectOptions,
) -> Result<ServerConnectionBundle, String> {
    let timeouts = TransportTimeouts::default();
    let handler = ClientHandler::new(&server.config.name, opts);
    let sink: Arc<dyn ServerMessageSink> = handler.clone();
    let (transport, legacy_only, is_http): (Arc<dyn RpcTransport>, bool, bool) =
        match &server.config.transport {
            McpServerTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                let transport = StdioTransport::connect_with_sink(
                    command,
                    args.as_deref().unwrap_or(&[]),
                    cwd.as_deref(),
                    base_env,
                    env.as_ref(),
                    timeouts,
                    MAX_STDIO_LINE_BYTES,
                    sink,
                )
                .await?;
                (transport, false, false)
            }
            McpServerTransport::Sse { url, headers } => {
                let transport = SseTransport::connect_with_sink(
                    url,
                    headers.as_ref(),
                    server.oauth_context.clone(),
                    timeouts,
                    sink,
                )
                .await?;
                (transport, true, false)
            }
            McpServerTransport::Http { url, headers } => {
                let transport = StreamableHttpTransport::new_with_sink(
                    url,
                    headers.as_ref(),
                    server.oauth_context.clone(),
                    timeouts,
                    sink,
                )?;
                (transport, false, true)
            }
        };

    // Task records are keyed by the server's name and transport, so a renamed or repointed
    // server never resumes another's tasks, while the same server does after a restart.
    let identity = server_identity(&server.config);
    let task_store = opts
        .task_store_path
        .clone()
        .map(|path| TaskStore::new(path, Arc::clone(&opts.task_claims)));
    let (connection, listed) = McpConnection::connect(
        &server.config.name,
        identity,
        transport,
        handler,
        legacy_only,
        is_http,
        task_store,
    )
    .await?;
    let raw_tools = listed
        .into_iter()
        .map(|mut tool| {
            tool.description = truncate_mcp_description(&tool.description);
            tool.input_schema = normalize_mcp_json_schema(&tool.input_schema, true);
            tool
        })
        .collect();
    Ok(ServerConnectionBundle {
        server_name: server.config.name.clone(),
        invoker: connection,
        raw_tools,
    })
}

pub(crate) fn assign_collision_safe_tool_names(
    bundles: &[ServerConnectionBundle],
) -> Vec<LoadedMcpTool> {
    // Assign a unique normalized server slug per bundle FIRST so colliding server names (e.g.
    // `my.srv` and `my_srv`) disambiguate on the server segment (`mcp__my_srv_2__mcp_skill_load`)
    // rather than mangling the tool segment (`mcp__my_srv__mcp_skill_load_2`), preserving
    // overflow exemption for genuine skill tools while maintaining global injectivity.
    let mut used_servers = BTreeSet::new();
    let mut used = BTreeSet::new();
    let mut out = Vec::new();
    for bundle in bundles {
        let base_server = crate::schema::normalize_mcp_name(&bundle.server_name);
        let mut server_slug = base_server.clone();
        let mut server_suffix = 2usize;
        while !used_servers.insert(server_slug.clone()) {
            server_slug = format!("{base_server}_{server_suffix}");
            server_suffix += 1;
        }
        for tool in &bundle.raw_tools {
            let tool_slug = crate::schema::normalize_mcp_name(&tool.name);
            let base = format!("mcp__{server_slug}__{tool_slug}");
            let mut candidate = base.clone();
            let mut suffix = 2usize;
            while !used.insert(candidate.clone()) {
                candidate = format!("{base}_{suffix}");
                suffix += 1;
            }
            out.push(LoadedMcpTool {
                qualified_name: candidate,
                server_name: bundle.server_name.clone(),
                raw_tool_name: tool.name.clone(),
                title: tool.title.clone(),
                description: tool.description.clone(),
                input_schema: tool.input_schema.clone(),
                output_schema: tool.output_schema.clone(),
                annotations: tool.annotations.clone(),
                invoker: Arc::clone(&bundle.invoker),
            });
        }
    }
    out
}

/// Connects to a list of hydrated MCP servers, closing already-connected servers if any `required: true` server fails.
pub async fn load_mcp_tools<F>(
    servers: &[HydratedMcpServer],
    base_env: &HashMap<String, String>,
    mut on_log: F,
) -> Result<(Vec<LoadedMcpTool>, Vec<McpToolErrorEntry>), String>
where
    F: FnMut(String),
{
    let mut bundles: Vec<ServerConnectionBundle> = Vec::new();
    let mut errors: Vec<McpToolErrorEntry> = Vec::new();

    for srv in servers {
        match connect_single_server_with_retries(srv, base_env, &ConnectOptions::default()).await {
            Ok(bundle) => {
                bundles.push(bundle);
            }
            Err(err) => {
                on_log(format!(
                    "[MCP] Failed to connect server \"{}\": {err}",
                    srv.config.name
                ));
                if srv.config.required == Some(true) {
                    for b in &bundles {
                        b.invoker.close().await;
                    }
                    return Err(format!(
                        "Required MCP server \"{}\" failed to initialize: {err}",
                        srv.config.name
                    ));
                }
                errors.push(McpToolErrorEntry {
                    server: srv.config.name.clone(),
                    error: err,
                });
            }
        }
    }

    let tools = assign_collision_safe_tool_names(&bundles);
    Ok((tools, errors))
}

/// Validates a single target MCP server with a 10-second timeout (`cowork/mcp/server/validate`).
pub async fn validate_mcp_server(
    config: &AgentConfig,
    name: &str,
    source: Option<McpConfigSource>,
    plugin_id: Option<&str>,
    plugin_scope: Option<&str>,
) -> Result<McpValidationResult, String> {
    validate_mcp_server_with_env(
        config,
        &HashMap::new(),
        name,
        source,
        plugin_id,
        plugin_scope,
    )
    .await
}

/// Validates a single target MCP server with a 10-second timeout and explicit base environment.
pub async fn validate_mcp_server_with_env(
    config: &AgentConfig,
    base_env: &HashMap<String, String>,
    name: &str,
    source: Option<McpConfigSource>,
    plugin_id: Option<&str>,
    plugin_scope: Option<&str>,
) -> Result<McpValidationResult, String> {
    let mut target = resolve_target_mcp_server(config, name, source, plugin_id, plugin_scope)?;
    if target.auth_scope == McpAuthScope::Workspace && !config.trust_workspace_mcp {
        return Ok(McpValidationResult {
            name: target.config.name,
            ok: false,
            mode: McpAuthMode::Error,
            message: "Workspace MCP servers are untrusted (set trustWorkspaceMcp: true to enable)."
                .to_owned(),
            tool_count: None,
            tools: None,
            latency_ms: Some(0),
            server_icons: None,
        });
    }
    // Validation should not spend 6s retrying inside a 10s check
    target.config.retries = Some(0);
    let mode = match target.config.auth.as_ref() {
        Some(McpServerAuthConfig::ApiKey { .. }) => McpAuthMode::ApiKey,
        Some(McpServerAuthConfig::OAuth { .. }) => McpAuthMode::OAuth,
        _ => McpAuthMode::None,
    };
    let started = std::time::Instant::now();

    match tokio::time::timeout(
        VALIDATION_TIMEOUT,
        connect_single_server_with_retries(&target, base_env, &ConnectOptions::default()),
    )
    .await
    {
        Ok(Ok(bundle)) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            let tools: Vec<McpValidatedToolSummary> = bundle
                .raw_tools
                .iter()
                .map(|tool| McpValidatedToolSummary {
                    name: tool.name.clone(),
                    description: if tool.description.is_empty() {
                        None
                    } else {
                        Some(tool.description.clone())
                    },
                })
                .collect();
            let count = tools.len();
            let icons = McpIcon::list_from_server_info(&bundle.invoker.server_info());
            bundle.invoker.close().await;
            Ok(McpValidationResult {
                name: target.config.name,
                ok: true,
                mode,
                message: format!("Connected ({count} tool(s) discovered)."),
                tool_count: Some(count),
                tools: Some(tools),
                latency_ms: Some(latency_ms),
                server_icons: (!icons.is_empty()).then_some(icons),
            })
        }
        Ok(Err(err)) => Ok(McpValidationResult {
            name: target.config.name,
            ok: false,
            mode: McpAuthMode::Error,
            message: err,
            tool_count: None,
            tools: None,
            latency_ms: Some(started.elapsed().as_millis() as u64),
            server_icons: None,
        }),
        Err(_) => Ok(McpValidationResult {
            name: target.config.name,
            ok: false,
            mode: McpAuthMode::Error,
            message: "Timed out after 10s while validating MCP server.".to_owned(),
            tool_count: None,
            tools: None,
            latency_ms: Some(started.elapsed().as_millis() as u64),
            server_icons: None,
        }),
    }
}

// ============================================================================
// Helpers
// ============================================================================

const MAX_HTTP_REDIRECTS: usize = 5;

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn should_follow_redirect(previous: &[Url], next: &Url) -> bool {
    previous.len() <= MAX_HTTP_REDIRECTS
        && previous.last().is_some_and(|prev| {
            same_origin(prev, next) && !(prev.scheme() == "https" && next.scheme() == "http")
        })
}

fn same_origin_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if should_follow_redirect(attempt.previous(), attempt.url()) {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

fn build_mcp_http_client(url: &Url) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .redirect(same_origin_redirect_policy());
    if url
        .host()
        .as_ref()
        .is_some_and(crate::oauth::is_loopback_host)
    {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|e| e.to_string())
}

/// Reads at most `limit` bytes of `response`'s body (lossily decoded), dropping the rest.
pub(crate) async fn read_body_capped(response: reqwest::Response, limit: usize) -> String {
    let mut buf = Vec::new();
    let mut body = response.bytes_stream();
    while let Some(Ok(chunk)) = body.next().await {
        let room = limit.saturating_sub(buf.len());
        if chunk.len() >= room {
            buf.extend_from_slice(&chunk[..room]);
            break;
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Reads `response`'s body into bytes, failing if reading fails or the body exceeds `max_bytes`.
pub(crate) async fn read_body_limited(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if response
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        return Err(format!("response body exceeded {max_bytes}-byte limit"));
    }
    let mut buf = Vec::new();
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|err| err.to_string())?;
        if chunk.len() > max_bytes.saturating_sub(buf.len()) {
            return Err(format!("response body exceeded {max_bytes}-byte limit"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

#[derive(Debug)]
enum SseStreamError<E> {
    Transport(E),
    EventTooLarge(usize),
}

impl<E: std::fmt::Display> std::fmt::Display for SseStreamError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(err) => std::fmt::Display::fmt(err, f),
            Self::EventTooLarge(limit) => write!(f, "SSE event exceeded {limit}-byte limit"),
        }
    }
}

type BoxedEventStream<E> = Pin<
    Box<
        dyn Stream<
                Item = Result<
                    eventsource_stream::Event,
                    eventsource_stream::EventStreamError<SseStreamError<E>>,
                >,
            > + Send,
    >,
>;

/// Tracks the byte length of the current in-flight SSE event across chunks, resetting whenever a
/// blank line (`\n\n`, `\r\n\r\n`, `\r\r`, or mixed consecutive EOLs) terminates the event.
struct SseEventSizeTracker {
    bytes: usize,
    at_line_start: bool,
    pending_cr: bool,
    /// Deferred reset after a blank-line `\r` so an immediately following `\n` (completing a
    /// `\r\n` terminator) is still counted against the ending event's limit before resetting.
    reset_next: bool,
}

impl SseEventSizeTracker {
    fn new() -> Self {
        Self {
            bytes: 0,
            at_line_start: true,
            pending_cr: false,
            reset_next: false,
        }
    }

    fn push(&mut self, data: &[u8], max_bytes: usize) -> bool {
        for &b in data {
            if self.reset_next && b != b'\n' {
                self.bytes = 0;
                self.reset_next = false;
            }
            self.bytes = self.bytes.saturating_add(1);
            if self.bytes > max_bytes {
                return false;
            }
            match b {
                b'\r' => {
                    if self.at_line_start {
                        self.reset_next = true;
                    } else {
                        self.at_line_start = true;
                    }
                    self.pending_cr = true;
                }
                b'\n' => {
                    if self.pending_cr {
                        self.pending_cr = false;
                        if self.reset_next {
                            self.bytes = 0;
                            self.reset_next = false;
                        }
                    } else if self.at_line_start {
                        self.bytes = 0;
                    } else {
                        self.at_line_start = true;
                    }
                }
                _ => {
                    self.pending_cr = false;
                    self.at_line_start = false;
                }
            }
        }
        true
    }
}

struct SseDecodeState<S> {
    bytes: Pin<Box<S>>,
    decoder: LossyUtf8Decoder,
    tracker: SseEventSizeTracker,
    max_event_bytes: usize,
    seen_non_empty: bool,
    done: bool,
}

/// Decodes a byte stream through a streaming lossy UTF-8 decoder, strips at most one leading
/// UTF-8 BOM (`\u{feff}`), and bounds each buffered SSE event/line to [`MAX_HTTP_JSON_BODY_BYTES`]
/// before handing chunks to `eventsource-stream` (`0.2.3` panics with `&string[1..]` if the first
/// non-empty string starts with a 3-byte UTF-8 BOM, and stalls after invalid UTF-8).
fn safe_eventsource_stream<S, B, E>(bytes: S) -> BoxedEventStream<E>
where
    S: Stream<Item = Result<B, E>> + Send + 'static,
    B: AsRef<[u8]>,
    E: std::fmt::Display + Send + 'static,
{
    safe_eventsource_stream_with_limit(bytes, MAX_HTTP_JSON_BODY_BYTES)
}

fn safe_eventsource_stream_with_limit<S, B, E>(
    bytes: S,
    max_event_bytes: usize,
) -> BoxedEventStream<E>
where
    S: Stream<Item = Result<B, E>> + Send + 'static,
    B: AsRef<[u8]>,
    E: std::fmt::Display + Send + 'static,
{
    let initial = SseDecodeState {
        bytes: Box::pin(bytes),
        decoder: LossyUtf8Decoder::default(),
        tracker: SseEventSizeTracker::new(),
        max_event_bytes,
        seen_non_empty: false,
        done: false,
    };
    let decoded = futures_util::stream::unfold(initial, |mut state| async move {
        if state.done {
            return None;
        }
        match state.bytes.next().await {
            Some(Ok(chunk)) => {
                let mut text = state.decoder.decode(chunk.as_ref());
                if !state.seen_non_empty && !text.is_empty() {
                    state.seen_non_empty = true;
                    if let Some(stripped) = text.strip_prefix('\u{feff}') {
                        // Emit a harmless leading empty line so `eventsource-stream` transitions
                        // out of its initial state even if another BOM immediately follows.
                        let mut safe = String::with_capacity(stripped.len() + 1);
                        safe.push('\n');
                        safe.push_str(stripped);
                        text = safe;
                    }
                }
                if !state.tracker.push(text.as_bytes(), state.max_event_bytes) {
                    state.done = true;
                    return Some((
                        Err(SseStreamError::EventTooLarge(state.max_event_bytes)),
                        state,
                    ));
                }
                Some((Ok(text), state))
            }
            Some(Err(err)) => Some((Err(SseStreamError::Transport(err)), state)),
            None => {
                let tail = state.decoder.finish();
                state.done = true;
                if !state.tracker.push(tail.as_bytes(), state.max_event_bytes) {
                    return Some((
                        Err(SseStreamError::EventTooLarge(state.max_event_bytes)),
                        state,
                    ));
                }
                Some((Ok(tail), state))
            }
        }
    });
    Box::pin(decoded.eventsource())
}

#[derive(Default)]
struct LossyUtf8Decoder {
    pending: Vec<u8>,
}

impl LossyUtf8Decoder {
    fn decode(&mut self, chunk: &[u8]) -> String {
        if self.pending.is_empty()
            && let Ok(valid) = std::str::from_utf8(chunk)
        {
            return valid.to_owned();
        }
        self.pending.extend_from_slice(chunk);
        let mut out = String::with_capacity(self.pending.len());
        let mut rest = self.pending.as_slice();
        loop {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    out.push_str(valid);
                    rest = &[];
                    break;
                }
                Err(err) => {
                    let (valid, after) = rest.split_at(err.valid_up_to());
                    out.push_str(std::str::from_utf8(valid).unwrap_or_default());
                    match err.error_len() {
                        Some(invalid_len) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            rest = &after[invalid_len..];
                        }
                        None => {
                            rest = after;
                            break;
                        }
                    }
                }
            }
        }
        let consumed = self.pending.len() - rest.len();
        self.pending.drain(..consumed);
        out
    }

    fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            String::new()
        } else {
            self.pending.clear();
            char::REPLACEMENT_CHARACTER.to_string()
        }
    }
}

fn set_bearer_header(headers: &mut HashMap<String, String>, token: &str) {
    headers.retain(|k, _| !k.eq_ignore_ascii_case("authorization"));
    headers.insert("Authorization".to_owned(), format!("Bearer {token}"));
}

/// Shape of one incoming JSON-RPC message. Classified before touching `pending` because
/// server-to-client requests use their own id space and may reuse a pending client id.
enum IncomingFrame<'a> {
    /// A response (`result` or `error`, no `method`) to client request `id`.
    Response(u64),
    /// A server-to-client request that must be answered.
    Request { id: &'a Value, method: &'a str },
    /// A server-to-client notification.
    Notification { method: &'a str },
    /// A frame we do not track; ignored.
    Ignored,
}

fn classify_frame(msg: &Value) -> IncomingFrame<'_> {
    if let Some(method) = msg.get("method").and_then(Value::as_str) {
        return match msg.get("id") {
            Some(id) if !id.is_null() => IncomingFrame::Request { id, method },
            _ => IncomingFrame::Notification { method },
        };
    }
    if msg.get("result").is_none() && msg.get("error").is_none() {
        return IncomingFrame::Ignored;
    }
    match msg.get("id").and_then(Value::as_u64) {
        Some(id) => IncomingFrame::Response(id),
        None => IncomingFrame::Ignored,
    }
}

/// The reply a client owes a server-initiated request when no protocol client is attached:
/// `ping` gets an empty result (MCP lifecycle spec); anything else is -32601.
#[cfg(test)]
fn server_request_reply(id: &Value, method: &str) -> Value {
    match default_request_result(method) {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
    }
}

fn frames(msg: &Value) -> &[Value] {
    match msg.as_array() {
        Some(arr) => arr,
        None => std::slice::from_ref(msg),
    }
}

/// The outcome a response frame carries.
fn response_outcome(msg: &Value) -> Result<Value, TransportError> {
    match msg.get("error") {
        Some(err) => Err(TransportError::Rpc(RpcError::from_value(err))),
        None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
    }
}

fn incoming_request(id: &Value, method: &str, frame: &Value) -> IncomingRequest {
    IncomingRequest {
        id: id.clone(),
        method: method.to_owned(),
        params: frame.get("params").cloned().unwrap_or(Value::Null),
    }
}

/// Routes every frame of `msg` (one frame or a batch): responses resolve pending client
/// requests, notifications go to `sink`, and server requests are returned for the caller to
/// answer with [`answer_server_request`].
fn dispatch_incoming(
    pending: &PendingMap,
    msg: &Value,
    sink: &dyn ServerMessageSink,
) -> Vec<IncomingRequest> {
    let mut requests = Vec::new();
    for frame in frames(msg) {
        match classify_frame(frame) {
            IncomingFrame::Response(id) => {
                if let Some((_, tx)) = pending.remove(&id) {
                    let _ = tx.send(response_outcome(frame));
                }
            }
            IncomingFrame::Request { id, method } => {
                requests.push(incoming_request(id, method, frame));
            }
            IncomingFrame::Notification { method } => {
                sink.handle_notification(method, frame.get("params").unwrap_or(&Value::Null));
            }
            IncomingFrame::Ignored => {}
        }
    }
    requests
}

/// [`dispatch_incoming`] for HTTP, which has no pending map: the outcome of response `want_id`
/// if `msg` carries it, plus the server requests to answer.
fn route_http_message(
    msg: &Value,
    want_id: u64,
    sink: &dyn ServerMessageSink,
) -> (Option<Result<Value, TransportError>>, Vec<IncomingRequest>) {
    let mut result = None;
    let mut requests = Vec::new();
    for frame in frames(msg) {
        match classify_frame(frame) {
            IncomingFrame::Response(id) if id == want_id && result.is_none() => {
                result = Some(response_outcome(frame));
            }
            IncomingFrame::Request { id, method } => {
                requests.push(incoming_request(id, method, frame));
            }
            IncomingFrame::Notification { method } => {
                sink.handle_notification(method, frame.get("params").unwrap_or(&Value::Null));
            }
            _ => {}
        }
    }
    (result, requests)
}

/// Test shim over [`dispatch_incoming`] with the default sink: resolves responses and returns
/// the replies owed to server requests.
#[cfg(test)]
fn dispatch_jsonrpc_response(pending: &PendingMap, msg: Value) -> Vec<Value> {
    dispatch_incoming(pending, &msg, &DefaultServerMessageSink)
        .into_iter()
        .map(|req| server_request_reply(&req.id, &req.method))
        .collect()
}

#[cfg(test)]
fn extract_matching_rpc_result(msg: &Value, want_id: u64) -> Option<Result<Value, String>> {
    route_http_message(msg, want_id, &DefaultServerMessageSink)
        .0
        .map(|r| r.map_err(|e| e.to_string()))
}

#[cfg(test)]
mod redirect_policy_tests {
    use super::*;

    #[test]
    fn allows_same_origin_redirects_up_to_limit_and_blocks_cross_origin_or_downgrade() {
        let base = Url::parse("https://mcp.example.com/v1").unwrap();
        let same_path = Url::parse("https://mcp.example.com/v2").unwrap();
        let same_default_port = Url::parse("https://mcp.example.com:443/v2").unwrap();
        let other_host = Url::parse("https://evil.example/v2").unwrap();
        let downgrade = Url::parse("http://mcp.example.com/v2").unwrap();
        let other_port = Url::parse("http://127.0.0.1:8081/mcp").unwrap();
        let local = Url::parse("http://127.0.0.1:8080/mcp").unwrap();

        assert!(should_follow_redirect(
            std::slice::from_ref(&base),
            &same_path
        ));
        assert!(should_follow_redirect(
            std::slice::from_ref(&base),
            &same_default_port
        ));
        let at_limit: [Url; MAX_HTTP_REDIRECTS] = std::array::from_fn(|_| base.clone());
        let over_limit: [Url; MAX_HTTP_REDIRECTS + 1] = std::array::from_fn(|_| base.clone());
        assert!(should_follow_redirect(&at_limit, &same_path));
        assert!(!should_follow_redirect(&over_limit, &same_path));
        assert!(!should_follow_redirect(&[], &same_path));
        assert!(!should_follow_redirect(
            std::slice::from_ref(&base),
            &other_host
        ));
        assert!(!should_follow_redirect(
            std::slice::from_ref(&base),
            &downgrade
        ));
        assert!(!should_follow_redirect(
            std::slice::from_ref(&local),
            &other_port
        ));
    }
}

#[cfg(test)]
mod sse_and_body_limit_tests {
    use std::convert::Infallible;

    use super::*;

    async fn collect_data(chunks: Vec<&'static [u8]>) -> Vec<String> {
        let bytes = futures_util::stream::iter(chunks.into_iter().map(Ok::<_, Infallible>));
        safe_eventsource_stream(bytes)
            .map(|ev| ev.expect("lossy UTF-8 decoding never fails").data)
            .collect()
            .await
    }

    #[tokio::test]
    async fn safe_eventsource_stream_handles_bom_double_bom_and_invalid_utf8() {
        assert_eq!(
            collect_data(vec![b"\xEF\xBB\xBFdata: hello\n\n"]).await,
            vec!["hello"]
        );
        assert_eq!(
            collect_data(vec![b"", b"\xEF", b"\xBB\xBF", b"data: split\n\n"]).await,
            vec!["split"]
        );
        assert_eq!(
            collect_data(vec![
                b"\xEF\xBB\xBF\xEF\xBB\xBFdata: ignored\n\ndata: after\n\n"
            ])
            .await,
            vec!["after"]
        );
        assert_eq!(
            collect_data(vec![
                b"\xEF\xBB\xBF",
                b"\xEF\xBB\xBFdata: ignored\n\ndata: after\n\n",
            ])
            .await,
            vec!["after"]
        );
        assert!(collect_data(vec![b"\xEF\xBB\xBF"]).await.is_empty());
        assert_eq!(
            collect_data(vec![b"data: a\xFFb\n\n"]).await,
            vec!["a\u{FFFD}b"]
        );

        let bytes = futures_util::stream::iter([Ok::<_, Infallible>(
            &b"\xEF\xBB\xBFid: 7\nevent: endpoint\ndata: /msg\n\n"[..],
        )]);
        let events: Vec<_> = safe_eventsource_stream(bytes)
            .map(Result::unwrap)
            .collect()
            .await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, "7");
        assert_eq!(events[0].event, "endpoint");
        assert_eq!(events[0].data, "/msg");
    }

    #[tokio::test]
    async fn safe_eventsource_stream_enforces_max_event_size_across_boundaries() {
        let run = |chunks: Vec<&'static [u8]>, limit: usize| async move {
            let bytes = futures_util::stream::iter(chunks.into_iter().map(Ok::<_, Infallible>));
            safe_eventsource_stream_with_limit(bytes, limit)
                .collect::<Vec<_>>()
                .await
        };

        // Exact limit succeeds; 1 byte over fails.
        let ok = run(vec![b"data: 01234567\n\n"], 16).await;
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].as_ref().unwrap().data, "01234567");

        let over = run(vec![b"data: 012345678\n\n"], 16).await;
        assert_eq!(over.len(), 1);
        assert!(
            matches!(
                over[0],
                Err(eventsource_stream::EventStreamError::Transport(
                    SseStreamError::EventTooLarge(16)
                ))
            ),
            "expected EventTooLarge, got {:?}",
            over[0]
        );

        // Blank-line boundaries (`\n\n`, split `\r\n\r` + `\n`, split `\r` + `\r`) reset the
        // counter so multiple events exceeding the single-event cap in total succeed.
        for chunks in [
            vec![&b"data: 012345\n"[..], &b"\ndata: 6789ab\n\n"[..]],
            vec![&b"data: 0123\r\n\r"[..], &b"\ndata: 4567\r\n\r\n"[..]],
            vec![&b"data: 012345\r"[..], &b"\rdata: 6789ab\n\n"[..]],
        ] {
            let items = run(chunks, 16).await;
            assert_eq!(items.len(), 2, "got {items:?}");
            assert!(items.iter().all(Result::is_ok), "got {items:?}");
        }

        // A single split CRLF (`\r` then `\n`) is NOT a blank line, so bytes stay accumulated.
        let single_crlf = run(vec![b"data: 0123\r", b"\ndata: 4567\r\n\r\n"], 16).await;
        assert_eq!(single_crlf.len(), 1);
        assert!(
            single_crlf[0]
                .as_ref()
                .unwrap_err()
                .to_string()
                .contains("exceeded 16-byte limit"),
            "got {:?}",
            single_crlf[0]
        );

        // CRLF- and CR-terminated events enforce the exact limit including the trailing `\n`.
        let crlf_exact = run(vec![b"data: 012345\r\n\r\n"], 16).await;
        assert_eq!(crlf_exact.len(), 1);
        assert_eq!(crlf_exact[0].as_ref().unwrap().data, "012345");

        for over_crlf in [
            vec![&b"data: 0123456\r\n\r\n"[..]],
            vec![&b"data: 0123456\r\n\r"[..], &b"\n"[..]],
            vec![&b"data: 01234567\n\r\n"[..]],
        ] {
            let items = run(over_crlf, 16).await;
            assert!(
                items.iter().any(|item| matches!(
                    item,
                    Err(eventsource_stream::EventStreamError::Transport(
                        SseStreamError::EventTooLarge(16)
                    ))
                )),
                "expected EventTooLarge(16), got {items:?}"
            );
        }

        let crlf_split_exact =
            run(vec![b"data: 012345\r\n\r", b"\ndata: 012345\r\n\r\n"], 16).await;
        assert_eq!(crlf_split_exact.len(), 2);
        assert!(crlf_split_exact.iter().all(Result::is_ok));

        // `eventsource-stream` uses streaming `tag("\r\n")`, so a stream ending in a lone `\r`
        // waits for one more byte; terminate the second event with `\n\n` to flush both 16-byte
        // events while still verifying `\r\r` resets the tracker at the exact 16-byte boundary.
        let cr_exact = run(vec![b"data: 01234567\r\rdata: 01234567\n\n"], 16).await;
        assert_eq!(cr_exact.len(), 2, "got {cr_exact:?}");
        assert!(cr_exact.iter().all(Result::is_ok), "got {cr_exact:?}");

        let mut tracker = SseEventSizeTracker::new();
        assert!(tracker.push(b"data: 01234567\r\rdata: 01234567\r\r", 16));
        let mut tracker_over = SseEventSizeTracker::new();
        assert!(!tracker_over.push(b"data: 012345678\r\r", 16));
    }

    #[tokio::test]
    async fn read_body_limited_and_capped_enforce_byte_bounds() {
        use axum::Router;
        use axum::body::Body;
        use axum::response::Response;
        use axum::routing::get;
        use tokio::net::TcpListener;

        let app = Router::new()
            .route("/exact", get(|| async { "12345" }))
            .route("/over", get(|| async { "123456" }))
            .route("/long", get(|| async { "abcdefghij" }))
            .route(
                "/chunked",
                get(|| async {
                    let stream = futures_util::stream::iter([
                        Ok::<_, Infallible>(bytes::Bytes::from_static(b"123")),
                        Ok(bytes::Bytes::from_static(b"456")),
                    ]);
                    Response::builder()
                        .status(200)
                        .body(Body::from_stream(stream))
                        .unwrap()
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base_url = Url::parse(&base).unwrap();
        let client = build_mcp_http_client(&base_url).unwrap();

        let resp = client.get(format!("{base}/exact")).send().await.unwrap();
        assert_eq!(read_body_limited(resp, 5).await.unwrap(), b"12345");

        let resp = client.get(format!("{base}/over")).send().await.unwrap();
        let err = read_body_limited(resp, 5).await.unwrap_err();
        assert!(err.contains("5-byte limit"), "{err}");

        let resp = client.get(format!("{base}/chunked")).send().await.unwrap();
        let err = read_body_limited(resp, 5).await.unwrap_err();
        assert!(err.contains("5-byte limit"), "{err}");

        let resp = client.get(format!("{base}/long")).send().await.unwrap();
        assert_eq!(read_body_capped(resp, 4).await, "abcd");

        server.abort();
    }
}

#[cfg(test)]
mod server_request_bound_tests {
    use std::convert::Infallible;
    use std::sync::atomic::AtomicUsize;

    use super::*;

    struct BlockingSink {
        in_flight: Arc<AtomicUsize>,
        max_in_flight: Arc<AtomicUsize>,
        after_count: Arc<AtomicUsize>,
        release: tokio::sync::watch::Receiver<bool>,
    }

    #[async_trait]
    impl ServerMessageSink for BlockingSink {
        async fn handle_request(&self, method: &str, _params: Value) -> Result<Value, Value> {
            if method == "after" {
                self.after_count.fetch_add(1, Ordering::SeqCst);
                return Ok(json!({}));
            }
            let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_in_flight.fetch_max(current, Ordering::SeqCst);
            let mut rx = self.release.clone();
            let _ = rx.wait_for(|&open| open).await;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            Ok(json!({}))
        }

        fn handle_notification(&self, _method: &str, _params: &Value) {}
    }

    #[tokio::test]
    async fn sse_bounds_queued_and_concurrent_server_requests_without_deadlock() {
        use axum::Router;
        use axum::body::Body;
        use axum::response::Response;
        use axum::routing::{get, post};
        use tokio::net::TcpListener;

        let (sse_tx, sse_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        sse_tx
            .send("event: endpoint\ndata: /msg\n\n".to_owned())
            .unwrap();
        let rx_slot = Arc::new(Mutex::new(Some(sse_rx)));
        let tx_for_post = sse_tx.clone();
        let app = Router::new()
            .route(
                "/sse",
                get(move || {
                    let rx_slot = Arc::clone(&rx_slot);
                    async move {
                        let rx = rx_slot.lock().take().expect("single SSE connection");
                        let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                            rx.recv()
                                .await
                                .map(|chunk| (Ok::<_, Infallible>(bytes::Bytes::from(chunk)), rx))
                        });
                        Response::builder()
                            .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
                            .body(Body::from_stream(stream))
                            .unwrap()
                    }
                }),
            )
            .route(
                "/msg",
                post(move |body: String| {
                    let tx = tx_for_post.clone();
                    async move {
                        if let Ok(msg) = serde_json::from_str::<Value>(&body)
                            && msg.get("method").is_some()
                        {
                            let reply = json!({
                                "jsonrpc": "2.0",
                                "id": msg["id"],
                                "result": { "ok": true },
                            });
                            let _ = tx.send(format!("data: {reply}\n\n"));
                        }
                        StatusCode::ACCEPTED
                    }
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let after_count = Arc::new(AtomicUsize::new(0));
        let (release_tx, release_rx) = tokio::sync::watch::channel(false);
        let sink: Arc<dyn ServerMessageSink> = Arc::new(BlockingSink {
            in_flight: Arc::clone(&in_flight),
            max_in_flight: Arc::clone(&max_in_flight),
            after_count: Arc::clone(&after_count),
            release: release_rx,
        });

        let transport = SseTransport::connect_with_sink(
            &format!("http://{addr}/sse"),
            None,
            None,
            TransportTimeouts {
                connect: Duration::from_secs(5),
                request: Duration::from_secs(5),
            },
            sink,
        )
        .await
        .unwrap();

        let mut burst = String::new();
        for id in 1..=(MAX_PENDING_SSE_SERVER_REQUESTS + 64) {
            burst.push_str(&format!(
                "data: {{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"slow\"}}\n\n"
            ));
        }
        sse_tx.send(burst).unwrap();

        for _ in 0..200 {
            if in_flight.load(Ordering::SeqCst) == MAX_CONCURRENT_SERVER_REQUESTS {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            in_flight.load(Ordering::SeqCst),
            MAX_CONCURRENT_SERVER_REQUESTS
        );
        assert_eq!(
            max_in_flight.load(Ordering::SeqCst),
            MAX_CONCURRENT_SERVER_REQUESTS
        );

        // Client responses must keep flowing even while all responder permits are occupied.
        let res = transport.request("echo", None).await.unwrap();
        assert_eq!(res, json!({ "ok": true }));

        release_tx.send(true).unwrap();
        for _ in 0..200 {
            if in_flight.load(Ordering::SeqCst) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(in_flight.load(Ordering::SeqCst), 0);

        for id in 10_000..10_050 {
            let _ = sse_tx.send(format!(
                "data: {{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"after\"}}\n\n"
            ));
            tokio::time::sleep(Duration::from_millis(20)).await;
            if after_count.load(Ordering::SeqCst) > 0 {
                break;
            }
        }
        assert!(
            after_count.load(Ordering::SeqCst) > 0,
            "SSE responder permits must be released after handlers finish"
        );

        transport.close().await;
        server.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdio_bounds_concurrent_server_requests_without_deadlock() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let after_count = Arc::new(AtomicUsize::new(0));
        let (release_tx, release_rx) = tokio::sync::watch::channel(false);
        let sink: Arc<dyn ServerMessageSink> = Arc::new(BlockingSink {
            in_flight: Arc::clone(&in_flight),
            max_in_flight: Arc::clone(&max_in_flight),
            after_count,
            release: release_rx,
        });
        let total = MAX_CONCURRENT_SERVER_REQUESTS + 16;
        let script = format!(
            "i=1; while [ \"$i\" -le {total} ]; do printf '{{\"jsonrpc\":\"2.0\",\"id\":%d,\"method\":\"slow\"}}\\n' \"$i\"; i=$((i + 1)); done; read line; printf '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"ok\":true}}}}\\n'; exec sleep 10"
        );
        let transport = StdioTransport::connect_with_sink(
            "/bin/sh",
            &["-c".to_owned(), script],
            None,
            &HashMap::new(),
            None,
            TransportTimeouts {
                connect: Duration::from_secs(5),
                request: Duration::from_secs(5),
            },
            MAX_STDIO_LINE_BYTES,
            sink,
        )
        .await
        .unwrap();

        for _ in 0..200 {
            if in_flight.load(Ordering::SeqCst) == MAX_CONCURRENT_SERVER_REQUESTS {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            in_flight.load(Ordering::SeqCst),
            MAX_CONCURRENT_SERVER_REQUESTS
        );
        assert_eq!(
            max_in_flight.load(Ordering::SeqCst),
            MAX_CONCURRENT_SERVER_REQUESTS
        );

        let res = transport.request("echo", None).await.unwrap();
        assert_eq!(res, json!({ "ok": true }));

        let _ = release_tx.send(true);
        transport.close().await;
    }
}

#[cfg(test)]
#[path = "transports_tests.rs"]
mod tests;
