use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use cowork_config::sync::Mutex;
use cowork_inference::{MediaKind, MediaSource, ProviderTransportError, ToolResultPart};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::codex_app_server::isolation::{build_codex_spawn_env, resolve_codex_home};
use crate::codex_app_server::policy::from_codex_mcp_tool_name;
use crate::managed_runtime::{
    MAX_STDIO_STDERR_LINE_BYTES, MAX_STDIO_STDOUT_LINE_BYTES, format_stderr_tail,
    kill_managed_process_tree, push_stderr_tail, read_bounded_line_into,
    read_bounded_line_lossy_truncated,
};

const DEFAULT_RPC_TIMEOUT_MS: u64 = 30_000;
/// How long `close` waits for the app-server to exit on stdin EOF before signalling its tree.
const CLOSE_EOF_GRACE: Duration = Duration::from_millis(1_000);
/// How long an unexpected stdout close waits for the stderr drain to catch the last lines.
const STDERR_DRAIN_GRACE: Duration = Duration::from_millis(250);

#[derive(Debug, Clone)]
pub struct DynamicToolCallOutput {
    pub parts: Vec<ToolResultPart>,
    pub is_error: bool,
}

impl DynamicToolCallOutput {
    pub fn text(text: impl Into<String>, is_error: bool) -> Self {
        Self {
            parts: vec![ToolResultPart::Text { text: text.into() }],
            is_error,
        }
    }

    /// Native runtimes support text and inline images. Never turn a file/URL reference
    /// into an instruction for the host to open a local file or fetch a URL.
    pub(crate) fn into_content_items(
        self,
        text_item: impl Fn(String) -> Value,
        image_item: impl Fn(String, String) -> Value,
    ) -> Vec<Value> {
        self.parts
            .into_iter()
            .map(|part| match part {
                ToolResultPart::Text { text } => text_item(text),
                ToolResultPart::Media {
                    kind: MediaKind::Image,
                    source: MediaSource::Base64 { mime_type, data },
                } => image_item(mime_type, data),
                ToolResultPart::Media { kind, .. } => {
                    text_item(format!("[Unsupported {} tool result]", kind.as_wire_str()))
                }
            })
            .collect()
    }
}

/// What a dynamic tool bridge knows about the Cowork tool context that must also bound Codex's
/// native tools, which bypass Cowork's own tool checks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodexNativeToolContext {
    /// A Cowork mutation guard (`before_tool_invocation`, TS `assertCanMutate`, e.g. the
    /// `createTask` source-chat lock) is installed. With dynamic tools on the turn, YOLO then keeps
    /// `approvalPolicy: "on-request"` so native effects still cross the guard via approvals.
    pub has_mutation_guard: bool,
    /// Writable roots of Cowork's resolved workspace-write sandbox (workspace, output and uploads
    /// directories, tool-runtime roots); see [`super::policy::codex_workspace_write_roots`].
    pub writable_roots: Vec<PathBuf>,
}

#[async_trait]
pub trait DynamicToolHandler: Send + Sync {
    /// Cowork tool-context facts for the native sandbox/approval policy. The default (no guard,
    /// no extra roots) only ever narrows Codex.
    fn native_tool_context(&self) -> CodexNativeToolContext {
        CodexNativeToolContext::default()
    }

    async fn call_tool(&self, name: &str, arguments: Map<String, Value>) -> DynamicToolCallOutput;

    /// Native approval requests fail closed: a handler that does not evaluate the request
    /// (or a missing handler) must never turn into an unsandboxed `accept`.
    async fn request_approval(&self, _method: &str, _params: &Value) -> bool {
        false
    }

    async fn request_user_input(&self, _method: &str, _params: &Value) -> Value {
        json!({ "answers": {} })
    }
}

#[derive(Debug, Clone)]
pub struct CodexTurnSteerParams {
    pub thread_id: String,
    pub expected_turn_id: String,
    pub input_text: String,
    /// Structured Codex `UserInput` items (text, `image`, `localImage`), e.g. from
    /// [`super::codex_steer_input`]. When empty, `input_text` is sent as a single text item.
    pub input: Vec<Value>,
}

#[derive(Debug, Clone)]
pub struct CodexNotification {
    pub method: String,
    pub params: Value,
}

type RpcReceiver = oneshot::Receiver<Result<Value, ProviderTransportError>>;
type PendingRpcMap = HashMap<String, oneshot::Sender<Result<Value, ProviderTransportError>>>;

/// A `turn/steer` input the app-server accepted for a live turn.
#[derive(Debug, Clone)]
struct AcceptedNativeSteer {
    seq: u64,
    thread_id: String,
    turn_id: String,
    input: Vec<Value>,
}

struct PendingRequestGuard {
    pending: Arc<Mutex<PendingRpcMap>>,
    pending_steers: Arc<Mutex<HashMap<String, AcceptedNativeSteer>>>,
    id_key: Option<String>,
}

impl PendingRequestGuard {
    fn disarm(&mut self) {
        self.id_key = None;
    }
}

impl Drop for PendingRequestGuard {
    fn drop(&mut self) {
        if let Some(id_key) = self.id_key.take() {
            self.pending.lock().remove(&id_key);
            self.pending_steers.lock().remove(&id_key);
        }
    }
}

pub struct CodexAppServerClient {
    stdin_tx: mpsc::UnboundedSender<String>,
    pending: Arc<Mutex<PendingRpcMap>>,
    subscribers: Arc<Mutex<Vec<mpsc::UnboundedSender<CodexNotification>>>>,
    child: AsyncMutex<Option<Child>>,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
    /// Cancels the stdout reader and every in-flight server-initiated request handler (dynamic
    /// tool calls, approvals, user-input prompts) when the client closes or is dropped.
    shutdown: CancellationToken,
    /// `turn/steer` requests awaiting their response, keyed by request id. The reader loop moves
    /// each one to `accepted_steers` when its success response arrives, i.e. in stdout order and
    /// therefore before the `turn/completed` that ends the steered turn is dispatched.
    pending_steers: Arc<Mutex<HashMap<String, AcceptedNativeSteer>>>,
    accepted_steers: Arc<Mutex<Vec<AcceptedNativeSteer>>>,
    /// The last few stderr lines, for diagnosing an unexpected exit.
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
}

impl CodexAppServerClient {
    pub async fn spawn_stdio(
        command: &str,
        args: &[String],
        cwd: &Path,
        cowork_home: &Path,
        env: &HashMap<String, String>,
        tool_handler: Option<Arc<dyn DynamicToolHandler>>,
    ) -> Result<Arc<Self>, ProviderTransportError> {
        Self::spawn_stdio_with_authorized_tools(
            command,
            args,
            cwd,
            cowork_home,
            env,
            tool_handler,
            None,
        )
        .await
    }

    pub async fn spawn_stdio_with_authorized_tools(
        command: &str,
        args: &[String],
        cwd: &Path,
        cowork_home: &Path,
        env: &HashMap<String, String>,
        tool_handler: Option<Arc<dyn DynamicToolHandler>>,
        authorized_tool_names: Option<Vec<String>>,
    ) -> Result<Arc<Self>, ProviderTransportError> {
        Self::spawn_with_env(
            command,
            args,
            cwd,
            build_codex_spawn_env(cowork_home, env),
            tool_handler,
            authorized_tool_names,
        )
        .await
    }

    // Login, logout and pooled account management always use the isolated spawn path above.
    pub(crate) async fn spawn_with_env(
        command: &str,
        args: &[String],
        cwd: &Path,
        spawn_env: HashMap<String, String>,
        tool_handler: Option<Arc<dyn DynamicToolHandler>>,
        authorized_tool_names: Option<Vec<String>>,
    ) -> Result<Arc<Self>, ProviderTransportError> {
        let authorized_tool_names = Arc::new(authorized_tool_names);
        let spawn_env =
            crate::managed_runtime::spawn_env_without_code_paths_inside(&spawn_env, cwd);

        let mut cmd = Command::new(command);
        cmd.args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(spawn_env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Own process group so closing the client can kill the whole app-server tree (its
        // sandboxed shells, code-mode host, MCP servers) instead of orphaning grandchildren.
        #[cfg(unix)]
        cmd.process_group(0);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|err| {
            ProviderTransportError::protocol(format!(
                "Failed to spawn codex app-server ({command}): {err}"
            ))
        })?;

        let mut child_stdin = child.stdin.take().ok_or_else(|| {
            ProviderTransportError::protocol("Failed to capture codex app-server stdin")
        })?;
        let child_stdout = child.stdout.take().ok_or_else(|| {
            ProviderTransportError::protocol("Failed to capture codex app-server stdout")
        })?;
        let child_stderr = child.stderr.take();

        // Drain stderr asynchronously so child never blocks on pipe backpressure, keeping a
        // bounded tail for diagnosing an unexpected exit.
        let stderr_tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
        let stderr_task = child_stderr.map(|stderr| {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                while let Ok(Some(line)) =
                    read_bounded_line_lossy_truncated(&mut reader, MAX_STDIO_STDERR_LINE_BYTES)
                        .await
                {
                    push_stderr_tail(&mut tail.lock(), line);
                }
            })
        });

        let closed = Arc::new(AtomicBool::new(false));
        let shutdown = CancellationToken::new();

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        let shutdown_writer = shutdown.clone();
        tokio::spawn(async move {
            // Exiting on shutdown drops stdin, so the app-server sees EOF and can exit cleanly.
            loop {
                let mut line = tokio::select! {
                    biased;
                    () = shutdown_writer.cancelled() => break,
                    next = stdin_rx.recv() => match next {
                        Some(line) => line,
                        None => break,
                    },
                };
                if !line.ends_with('\n') {
                    line.push('\n');
                }
                if child_stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                let _ = child_stdin.flush().await;
            }
        });

        let pending: Arc<Mutex<PendingRpcMap>> = Arc::new(Mutex::new(HashMap::new()));
        let subscribers: Arc<Mutex<Vec<mpsc::UnboundedSender<CodexNotification>>>> =
            Arc::new(Mutex::new(Vec::new()));

        let client = Arc::new(Self {
            stdin_tx: stdin_tx.clone(),
            pending: pending.clone(),
            subscribers: subscribers.clone(),
            child: AsyncMutex::new(Some(child)),
            next_id: AtomicU64::new(1),
            closed: closed.clone(),
            shutdown: shutdown.clone(),
            pending_steers: Arc::new(Mutex::new(HashMap::new())),
            accepted_steers: Arc::new(Mutex::new(Vec::new())),
            stderr_tail: Arc::clone(&stderr_tail),
        });

        // Reader loop for newline-delimited JSON-RPC-lite messages from codex app-server
        let pending_reader = pending.clone();
        let subs_reader = subscribers.clone();
        let tx_for_server_reqs = stdin_tx;
        let closed_reader = closed;
        let shutdown_reader = shutdown;
        let pending_steers_reader = Arc::clone(&client.pending_steers);
        let accepted_steers_reader = Arc::clone(&client.accepted_steers);

        tokio::spawn(async move {
            let mut reader = BufReader::new(child_stdout);
            let mut line_buf = Vec::new();
            loop {
                let line = tokio::select! {
                    biased;
                    () = shutdown_reader.cancelled() => break,
                    next = read_bounded_line_into(
                        &mut reader,
                        &mut line_buf,
                        MAX_STDIO_STDOUT_LINE_BYTES,
                    ) => match next {
                        Ok(Some(line)) => line,
                        _ => break,
                    },
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                let Some(obj) = msg.as_object() else {
                    continue;
                };

                let id_opt = obj.get("id").cloned();
                let method_opt = obj
                    .get("method")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);

                match (id_opt, method_opt) {
                    // Server-initiated JSON-RPC request (e.g. dynamic tool call or approval)
                    (Some(req_id), Some(method)) => {
                        let params = obj.get("params").cloned().unwrap_or(Value::Null);
                        let tx_reply = tx_for_server_reqs.clone();
                        let handler = tool_handler.clone();
                        let authorized = Arc::clone(&authorized_tool_names);
                        let shutdown_req = shutdown_reader.clone();
                        tokio::spawn(async move {
                            // Closing the client aborts the handler (e.g. a dynamic tool call or
                            // a pending approval prompt) instead of leaving it detached.
                            let response = tokio::select! {
                                biased;
                                () = shutdown_req.cancelled() => return,
                                res = handle_server_initiated_request(
                                    &method,
                                    &params,
                                    handler,
                                    authorized.as_deref(),
                                ) => res,
                            };
                            let reply = match response {
                                Ok(res) => json!({ "id": req_id, "result": res }),
                                Err(err_msg) => json!({
                                    "id": req_id,
                                    "error": { "code": -32603, "message": err_msg }
                                }),
                            };
                            let _ = tx_reply.send(reply.to_string());
                        });
                    }
                    // Response to our outbound request
                    (Some(resp_id), None) => {
                        let id_key = id_value_to_key(&resp_id);
                        let steer = pending_steers_reader.lock().remove(&id_key);
                        if let Some(steer) = steer
                            && obj.get("error").is_none()
                        {
                            accepted_steers_reader.lock().push(steer);
                        }
                        let sender = pending_reader.lock().remove(&id_key);
                        if let Some(tx) = sender {
                            if let Some(err_obj) = obj.get("error") {
                                let _ = tx.send(Err(format_codex_rpc_error(err_obj)));
                            } else {
                                let result = obj.get("result").cloned().unwrap_or(Value::Null);
                                let _ = tx.send(Ok(result));
                            }
                        }
                    }
                    // Server notification
                    (None, Some(method)) => {
                        let params = obj.get("params").cloned().unwrap_or(Value::Null);
                        let notif = CodexNotification { method, params };
                        let mut subs = subs_reader.lock();
                        subs.retain(|s| s.send(notif.clone()).is_ok());
                    }
                    _ => {}
                }
            }

            let unexpected = !shutdown_reader.is_cancelled();
            closed_reader.store(true, Ordering::SeqCst);
            pending_steers_reader.lock().clear();
            let mut message = "Codex app-server closed stdio stream unexpectedly.".to_owned();
            if unexpected {
                // Always let the stderr drain catch the dying process's last lines before waking
                // notification subscribers or failing pending RPCs, so `stderr_tail()` captures
                // crash diagnostics even when no RPC is currently pending.
                if let Some(task) = stderr_task {
                    let _ = tokio::time::timeout(STDERR_DRAIN_GRACE, task).await;
                }
                if let Some(tail) = format_stderr_tail(&stderr_tail.lock()) {
                    message.push_str(" stderr: ");
                    message.push_str(&tail);
                }
            }
            // Drop every notification sender so subscribers observe the closed stream instead of
            // waiting for a `turn/completed` that a dead app-server can never send.
            subs_reader.lock().clear();
            let mut remaining = pending_reader.lock();
            for (_, tx) in remaining.drain() {
                let _ = tx.send(Err(ProviderTransportError::protocol(message.clone())));
            }
        });

        // Perform JSON-RPC-lite `initialize` -> `initialized` handshake
        if let Err(err) = client
            .request(
                "initialize",
                Some(json!({
                    "clientInfo": {
                        "name": "agent-coworker",
                        "title": "Agent Coworker",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "capabilities": {
                        "experimentalApi": true
                    }
                })),
            )
            .await
        {
            client.close().await;
            return Err(err);
        }
        client.notify("initialized", Some(json!({})));

        Ok(client)
    }

    pub fn subscribe_notifications(&self) -> mpsc::UnboundedReceiver<CodexNotification> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut subs = self.subscribers.lock();
        // Once the reader loop has exited, hand back an already-closed receiver.
        if !self.closed.load(Ordering::SeqCst) {
            subs.push(tx);
        }
        rx
    }

    pub fn notify(&self, method: &str, params: Option<Value>) {
        // Omit `"jsonrpc": "2.0"` per Cowork JSON-RPC-lite wire rule
        let frame = match params {
            Some(p) => json!({ "method": method, "params": p }),
            None => json!({ "method": method }),
        };
        let _ = self.stdin_tx.send(frame.to_string());
    }

    pub async fn request(
        &self,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value, ProviderTransportError> {
        self.request_with_timeout(
            method,
            params,
            Duration::from_millis(DEFAULT_RPC_TIMEOUT_MS),
        )
        .await
    }

    pub async fn request_with_timeout(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, ProviderTransportError> {
        self.request_tracking_steer(method, params, timeout, None)
            .await
    }

    fn request_tracking_steer<'a>(
        &self,
        method: &'a str,
        params: Option<Value>,
        timeout: Duration,
        steer: Option<AcceptedNativeSteer>,
    ) -> impl Future<Output = Result<Value, ProviderTransportError>> + use<'a> {
        // Enqueue synchronously so admission order also determines stdio order. Only
        // waiting for the reply runs concurrently with other requests.
        let request = self
            .send_request(method, params, steer)
            .map(|(id_key, rx)| {
                let guard = PendingRequestGuard {
                    pending: Arc::clone(&self.pending),
                    pending_steers: Arc::clone(&self.pending_steers),
                    id_key: Some(id_key),
                };
                (guard, rx)
            });
        async move {
            let (mut guard, rx) = request?;
            match tokio::time::timeout(timeout, rx).await {
                Ok(Ok(res)) => {
                    guard.disarm();
                    res
                }
                Ok(Err(_)) => {
                    guard.disarm();
                    Err(ProviderTransportError::protocol(format!(
                        "Codex app-server dropped response channel for {method}"
                    )))
                }
                Err(_) => Err(ProviderTransportError::timeout(format!(
                    "Codex app-server request {method} timed out"
                ))),
            }
        }
    }

    fn send_request(
        &self,
        method: &str,
        params: Option<Value>,
        steer: Option<AcceptedNativeSteer>,
    ) -> Result<(String, RpcReceiver), ProviderTransportError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(ProviderTransportError::protocol(
                "Codex app-server client is closed.",
            ));
        }

        let numeric_id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let id_key = numeric_id.to_string();
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id_key.clone(), tx);
        if let Some(mut steer) = steer {
            // Registered before the frame is written so the reader can never miss the response.
            steer.seq = numeric_id;
            self.pending_steers.lock().insert(id_key.clone(), steer);
        }

        let frame = match params {
            Some(p) => json!({ "id": numeric_id, "method": method, "params": p }),
            None => json!({ "id": numeric_id, "method": method }),
        };

        if self.stdin_tx.send(frame.to_string()).is_err() {
            self.pending.lock().remove(&id_key);
            self.pending_steers.lock().remove(&id_key);
            return Err(ProviderTransportError::protocol(
                "Failed to write request to codex app-server stdin.",
            ));
        }

        Ok((id_key, rx))
    }

    /// Queue the frame immediately and return a future for the app-server's acknowledgement.
    pub fn steer_turn(
        &self,
        params: CodexTurnSteerParams,
    ) -> impl Future<Output = Result<Value, ProviderTransportError>> + use<> {
        let input = if params.input.is_empty() {
            vec![json!({
                "type": "text",
                "text": params.input_text,
                "text_elements": [],
            })]
        } else {
            params.input
        };
        let payload = json!({
            "threadId": params.thread_id,
            "expectedTurnId": params.expected_turn_id,
            "input": input,
        });
        self.request_tracking_steer(
            "turn/steer",
            Some(payload),
            Duration::from_millis(DEFAULT_RPC_TIMEOUT_MS),
            Some(AcceptedNativeSteer {
                seq: 0,
                thread_id: params.thread_id,
                turn_id: params.expected_turn_id,
                input,
            }),
        )
    }

    /// Removes and returns (in send order) the `turn/steer` inputs the app-server accepted for
    /// `turn_id` of `thread_id`. They were consumed by that turn, so the continuation recorded
    /// for it must cover them.
    pub fn take_accepted_steer_inputs(&self, thread_id: &str, turn_id: &str) -> Vec<Vec<Value>> {
        let mut accepted = self.accepted_steers.lock();
        let (mut mine, rest): (Vec<_>, Vec<_>) = accepted
            .drain(..)
            .partition(|s| s.thread_id == thread_id && s.turn_id == turn_id);
        *accepted = rest;
        mine.sort_by_key(|s| s.seq);
        mine.into_iter().map(|s| s.input).collect()
    }

    pub async fn interrupt_turn(
        &self,
        thread_id: &str,
        turn_id: Option<&str>,
    ) -> Result<(), ProviderTransportError> {
        let mut p = Map::new();
        p.insert("threadId".into(), Value::String(thread_id.to_string()));
        if let Some(tid) = turn_id {
            p.insert("turnId".into(), Value::String(tid.to_string()));
        }
        let _ = self
            .request("turn/interrupt", Some(Value::Object(p)))
            .await?;
        Ok(())
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// The last few app-server stderr lines, if any were written.
    pub fn stderr_tail(&self) -> Option<String> {
        format_stderr_tail(&self.stderr_tail.lock())
    }

    /// Closes the app-server: aborts in-flight server-initiated request handlers and drops its
    /// stdin so it can exit (and persist thread state) on EOF, then, after a short grace,
    /// terminates the whole process tree (`TERM` then `KILL` to its process group on Unix,
    /// `taskkill /T /F` on Windows).
    pub async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.pending_steers.lock().clear();
        self.accepted_steers.lock().clear();
        // Also stops the stdin writer task, which drops the child's stdin.
        self.shutdown.cancel();
        if let Some(mut child) = self.child.lock().await.take()
            && !matches!(
                tokio::time::timeout(CLOSE_EOF_GRACE, child.wait()).await,
                Ok(Ok(_))
            )
        {
            kill_managed_process_tree(child).await;
        }
    }
}

impl Drop for CodexAppServerClient {
    fn drop(&mut self) {
        self.pending_steers.lock().clear();
        self.accepted_steers.lock().clear();
        self.shutdown.cancel();
        if let Some(child) = self.child.get_mut().as_mut()
            && let Some(pid) = child.id()
        {
            kill_process_tree_blocking(pid);
            let _ = child.start_kill();
        }
    }
}

#[cfg(unix)]
fn process_tree_kill_command(pid: u32) -> std::process::Command {
    // The app-server leads its own process group (`process_group(0)`): signal the group.
    let mut cmd = std::process::Command::new("kill");
    cmd.args(["-s", "KILL", "--", &format!("-{pid}")]);
    cmd
}

#[cfg(windows)]
fn process_tree_kill_command(pid: u32) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new("taskkill");
    cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW);
    cmd
}

fn kill_process_tree_blocking(pid: u32) {
    #[cfg(any(unix, windows))]
    {
        let _ = process_tree_kill_command(pid)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(any(unix, windows)))]
    let _ = pid;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PoolKey {
    cwd: PathBuf,
    codex_home: PathBuf,
}

#[derive(Default)]
pub struct CodexAppServerPool {
    entries: AsyncMutex<HashMap<PoolKey, Arc<CodexAppServerClient>>>,
}

impl CodexAppServerPool {
    pub fn new() -> Self {
        Self {
            entries: AsyncMutex::new(HashMap::new()),
        }
    }

    /// Returns the live pooled client for `(cwd, codex_home)`, spawning one from the override or
    /// system `codex` CLI (`codex app-server --listen stdio://`) when needed.
    pub async fn get_or_spawn(
        &self,
        cwd: &Path,
        cowork_home: &Path,
        env: &HashMap<String, String>,
    ) -> Result<Arc<CodexAppServerClient>, ProviderTransportError> {
        let codex_home = resolve_codex_home(cowork_home);
        let key = PoolKey {
            cwd: cwd.to_path_buf(),
            codex_home,
        };

        {
            let mut map = self.entries.lock().await;
            if let Some(existing) = map.get(&key) {
                if !existing.is_closed() {
                    return Ok(Arc::clone(existing));
                }
                map.remove(&key);
            }
        }

        // Resolve the system Codex CLI without holding the pool lock so probing `--version` never
        // blocks `close_for_home` / other workspaces.
        let (command, args) = super::resolve_codex_runtime_command(
            cowork_home,
            env,
            std::slice::from_ref(&cwd.to_path_buf()),
        )
        .await?;
        let client =
            CodexAppServerClient::spawn_stdio(&command, &args, cwd, cowork_home, env, None).await?;

        let mut map = self.entries.lock().await;
        if let Some(existing) = map.get(&key)
            && !existing.is_closed()
        {
            // A concurrent caller won the race; keep its client and discard ours.
            let existing = Arc::clone(existing);
            drop(map);
            client.close().await;
            return Ok(existing);
        }
        map.insert(key, Arc::clone(&client));
        Ok(client)
    }

    pub async fn first_active_for_home(
        &self,
        codex_home: &Path,
    ) -> Option<Arc<CodexAppServerClient>> {
        let mut map = self.entries.lock().await;
        map.retain(|_, c| !c.is_closed());
        map.iter()
            .find(|(k, _)| k.codex_home == codex_home)
            .map(|(_, c)| Arc::clone(c))
    }

    pub async fn close_for_home(&self, codex_home: &Path) {
        let to_close: Vec<Arc<CodexAppServerClient>> = {
            let mut map = self.entries.lock().await;
            let keys: Vec<PoolKey> = map
                .keys()
                .filter(|k| k.codex_home == codex_home)
                .cloned()
                .collect();
            keys.into_iter().filter_map(|k| map.remove(&k)).collect()
        };
        // Each close may wait out a short EOF grace; close them concurrently.
        futures_util::future::join_all(to_close.iter().map(|client| client.close())).await;
    }

    pub async fn close_all(&self) {
        let to_close: Vec<Arc<CodexAppServerClient>> = {
            let mut map = self.entries.lock().await;
            map.drain().map(|(_, c)| c).collect()
        };
        // Each close may wait out a short EOF grace; close them concurrently.
        futures_util::future::join_all(to_close.iter().map(|client| client.close())).await;
    }
}

fn format_codex_rpc_error(err_obj: &Value) -> ProviderTransportError {
    let base_msg = err_obj
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Codex JSON-RPC error");
    let rpc_code = err_obj.get("code").map(|c| match c.as_str() {
        Some(s) => s.to_owned(),
        None => c.to_string(),
    });
    let data_type = err_obj
        .get("data")
        .and_then(|d| d.get("type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let full_msg = match (rpc_code.as_deref(), data_type) {
        (Some(code), Some(dtype)) => format!("{base_msg} (code={code}, type={dtype})"),
        (Some(code), None) => format!("{base_msg} (code={code})"),
        (None, Some(dtype)) => format!("{base_msg} (type={dtype})"),
        (None, None) => base_msg.to_owned(),
    };

    let mut err = ProviderTransportError::protocol(full_msg);
    err.code = data_type.map(ToOwned::to_owned).or(rpc_code);
    err
}

fn id_value_to_key(val: &Value) -> String {
    match val {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn authorized_allows_any(authorized_tool_names: Option<&[String]>, names: &[&str]) -> bool {
    let Some(allowlist) = authorized_tool_names else {
        return true;
    };
    allowlist.iter().any(|allowed| {
        let trimmed = allowed.trim();
        names
            .iter()
            .any(|candidate| trimmed.eq_ignore_ascii_case(candidate))
    })
}

async fn handle_server_initiated_request(
    method: &str,
    params: &Value,
    tool_handler: Option<Arc<dyn DynamicToolHandler>>,
    authorized_tool_names: Option<&[String]>,
) -> Result<Value, String> {
    match method {
        "item/tool/call" => {
            let Some(handler) = tool_handler else {
                return Ok(json!({
                    "contentItems": [{ "type": "inputText", "text": "Dynamic tool handler unavailable." }],
                    "success": false
                }));
            };
            let raw_tool_name = params
                .get("tool")
                .or_else(|| params.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let canonical_name = from_codex_mcp_tool_name(raw_tool_name);
            // Defense in depth: enforce `authorized_tool_names` inbound on `item/tool/call`
            // so a runtime subprocess cannot invoke unadvertised tools on a broader handler.
            if let Some(allowlist) = authorized_tool_names
                && !allowlist
                    .iter()
                    .any(|allowed| allowed.trim().eq_ignore_ascii_case(&canonical_name))
            {
                return Ok(json!({
                    "contentItems": [{
                        "type": "inputText",
                        "text": format!("Tool '{canonical_name}' is not authorized for this turn.")
                    }],
                    "success": false
                }));
            }
            let args = params
                .get("arguments")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();

            let out = handler.call_tool(&canonical_name, args).await;
            let success = !out.is_error;
            let content_items = out.into_content_items(
                |text| json!({ "type": "inputText", "text": text }),
                |mime, data| json!({ "type": "inputImage", "imageUrl": format!("data:{mime};base64,{data}") }),
            );
            Ok(json!({
                "contentItems": content_items,
                "success": success
            }))
        }
        "item/commandExecution/requestApproval" | "execCommandApproval" => {
            let approved = if !authorized_allows_any(authorized_tool_names, &["bash", "shell"]) {
                false
            } else {
                match tool_handler {
                    Some(h) => h.request_approval(method, params).await,
                    None => false,
                }
            };
            Ok(json!({ "decision": if approved { "accept" } else { "decline" } }))
        }
        "item/fileChange/requestApproval" | "applyPatchApproval" => {
            let approved = if !authorized_allows_any(authorized_tool_names, &["write", "edit"]) {
                false
            } else {
                match tool_handler {
                    Some(h) => h.request_approval(method, params).await,
                    None => false,
                }
            };
            Ok(json!({ "decision": if approved { "accept" } else { "decline" } }))
        }
        "item/permissions/requestApproval" => {
            tracing::info!("[codex-app-server] Declined permissions approval request fail-closed.");
            Ok(json!({ "permissions": {} }))
        }
        // TS `handleServerRequest`: MCP elicitations are unsupported and always declined; they
        // carry no `questions`, so they must never reach the user-input bridge.
        "mcpServer/elicitation/request" => {
            let server = params
                .get("serverName")
                .and_then(Value::as_str)
                .unwrap_or("unknown MCP server");
            tracing::info!(
                "[codex-app-server] Declined unsupported MCP elicitation from {server}."
            );
            Ok(json!({ "action": "decline", "content": null, "_meta": null }))
        }
        "item/tool/requestUserInput" => {
            if !authorized_allows_any(
                authorized_tool_names,
                &["AskUserQuestion", "ask_user_question"],
            ) {
                Ok(json!({ "answers": {} }))
            } else {
                match tool_handler {
                    Some(h) => Ok(h.request_user_input(method, params).await),
                    None => Ok(json!({ "answers": {} })),
                }
            }
        }
        other => Err(format!("Unsupported server request method: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_codex_rpc_error_preserves_code_and_data_type() {
        let err = format_codex_rpc_error(&json!({
            "code": -32600,
            "message": "no rollout found for thread thr-123",
            "data": { "type": "thread_not_found" }
        }));
        assert!(err.message.contains("no rollout found for thread thr-123"));
        assert!(err.message.contains("code=-32600"));
        assert!(err.message.contains("type=thread_not_found"));
        assert_eq!(err.code.as_deref(), Some("thread_not_found"));

        let err_code_only = format_codex_rpc_error(&json!({
            "code": -32601,
            "message": "Method not found"
        }));
        assert_eq!(err_code_only.message, "Method not found (code=-32601)");
        assert_eq!(err_code_only.code.as_deref(), Some("-32601"));
    }

    #[tokio::test]
    async fn permissions_request_approval_answers_fail_closed() {
        let res = handle_server_initiated_request(
            "item/permissions/requestApproval",
            &json!({ "permissions": { "fileSystem": { "write": ["/etc"] } } }),
            None,
            None,
        )
        .await
        .expect("permissions approval must return fail-closed result");
        assert_eq!(res, json!({ "permissions": {} }));
    }

    #[tokio::test]
    async fn inbound_tool_call_and_approvals_enforce_authorized_tool_names() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingHandler(Arc<AtomicUsize>);

        #[async_trait::async_trait]
        impl DynamicToolHandler for CountingHandler {
            async fn call_tool(
                &self,
                name: &str,
                _arguments: serde_json::Map<String, Value>,
            ) -> DynamicToolCallOutput {
                self.0.fetch_add(1, Ordering::SeqCst);
                DynamicToolCallOutput::text(format!("called:{name}"), false)
            }

            async fn request_approval(&self, _method: &str, _params: &Value) -> bool {
                self.0.fetch_add(1, Ordering::SeqCst);
                true
            }
        }

        let calls = Arc::new(AtomicUsize::new(0));
        let handler: Arc<dyn DynamicToolHandler> = Arc::new(CountingHandler(Arc::clone(&calls)));
        let allowlist = vec!["read".to_string()];

        // Disallowed MCP tool via item/tool/call must be rejected without invoking handler.
        let denied = handle_server_initiated_request(
            "item/tool/call",
            &json!({ "tool": "cowork_mcp__prod__deploy", "arguments": {} }),
            Some(Arc::clone(&handler)),
            Some(&allowlist),
        )
        .await
        .unwrap();
        assert_eq!(denied["success"], json!(false));
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // Disallowed native shell & fileChange approvals must decline without invoking handler.
        for method in [
            "item/commandExecution/requestApproval",
            "item/fileChange/requestApproval",
        ] {
            let dec = handle_server_initiated_request(
                method,
                &json!({}),
                Some(Arc::clone(&handler)),
                Some(&allowlist),
            )
            .await
            .unwrap();
            assert_eq!(dec, json!({ "decision": "decline" }));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // Allowed tool succeeds.
        let ok = handle_server_initiated_request(
            "item/tool/call",
            &json!({ "tool": "read", "arguments": {} }),
            Some(handler),
            Some(&allowlist),
        )
        .await
        .unwrap();
        assert_eq!(ok["success"], json!(true));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn request_user_input_enforces_authorized_tool_names() {
        use std::sync::atomic::AtomicUsize;

        struct InputHandler(Arc<AtomicUsize>);

        #[async_trait::async_trait]
        impl DynamicToolHandler for InputHandler {
            async fn call_tool(
                &self,
                _name: &str,
                _arguments: Map<String, Value>,
            ) -> DynamicToolCallOutput {
                DynamicToolCallOutput::text(String::new(), false)
            }

            async fn request_user_input(&self, _method: &str, _params: &Value) -> Value {
                self.0.fetch_add(1, Ordering::SeqCst);
                json!({ "answers": { "q1": "yes" } })
            }
        }

        let calls = Arc::new(AtomicUsize::new(0));
        let handler: Arc<dyn DynamicToolHandler> = Arc::new(InputHandler(Arc::clone(&calls)));

        let denied = handle_server_initiated_request(
            "item/tool/requestUserInput",
            &json!({}),
            Some(Arc::clone(&handler)),
            Some(&["read".to_string()]),
        )
        .await
        .unwrap();
        assert_eq!(denied, json!({ "answers": {} }));
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        for allowed in [
            Some(vec!["AskUserQuestion".to_string()]),
            Some(vec!["ask_user_question".to_string()]),
            None,
        ] {
            let res = handle_server_initiated_request(
                "item/tool/requestUserInput",
                &json!({}),
                Some(Arc::clone(&handler)),
                allowed.as_deref(),
            )
            .await
            .unwrap();
            assert_eq!(res, json!({ "answers": { "q1": "yes" } }));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        let no_handler = handle_server_initiated_request(
            "item/tool/requestUserInput",
            &json!({}),
            None,
            Some(&["AskUserQuestion".to_string()]),
        )
        .await
        .unwrap();
        assert_eq!(no_handler, json!({ "answers": {} }));
    }

    #[tokio::test]
    async fn request_tracking_steer_drop_cleans_pending_maps() {
        let (stdin_tx, _stdin_rx) = mpsc::unbounded_channel();
        let client = CodexAppServerClient {
            stdin_tx,
            pending: Arc::default(),
            subscribers: Arc::default(),
            child: AsyncMutex::new(None),
            next_id: AtomicU64::new(1),
            closed: Arc::new(AtomicBool::new(false)),
            shutdown: CancellationToken::new(),
            pending_steers: Arc::default(),
            accepted_steers: Arc::default(),
            stderr_tail: Arc::default(),
        };
        let steer = || AcceptedNativeSteer {
            seq: 0,
            thread_id: "thr-1".to_owned(),
            turn_id: "turn-1".to_owned(),
            input: Vec::new(),
        };

        // Dropped before first poll.
        let unpolled = client.request_tracking_steer(
            "turn/steer",
            None,
            Duration::from_secs(30),
            Some(steer()),
        );
        assert_eq!(client.pending.lock().len(), 1);
        assert_eq!(client.pending_steers.lock().len(), 1);
        drop(unpolled);
        assert!(client.pending.lock().is_empty());
        assert!(client.pending_steers.lock().is_empty());

        // Dropped while suspended awaiting a reply.
        let in_flight = client.request_tracking_steer(
            "turn/steer",
            None,
            Duration::from_secs(30),
            Some(steer()),
        );
        let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
        let _ = cancel_tx.send(());
        tokio::select! {
            biased;
            res = in_flight => panic!("unexpected completion: {res:?}"),
            _ = cancel_rx => {}
        }
        assert!(client.pending.lock().is_empty());
        assert!(client.pending_steers.lock().is_empty());

        // Normal completion disarms guard and returns response.
        let fut = client.request_tracking_steer(
            "turn/steer",
            None,
            Duration::from_secs(30),
            Some(steer()),
        );
        let (key, tx) = {
            let mut guard = client.pending.lock();
            let key = guard.keys().next().cloned().unwrap();
            let tx = guard.remove(&key).unwrap();
            (key, tx)
        };
        client.pending_steers.lock().remove(&key);
        let _ = tx.send(Ok(json!({ "ok": true })));
        assert_eq!(fut.await.unwrap(), json!({ "ok": true }));
    }
}
