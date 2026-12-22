//! `codeMode` on [psychoscript](https://github.com/anomalyco/psychoscript): a confined, pure-Rust
//! JavaScript bytecode VM with no ambient I/O, timers, `eval` or module loader. A program reaches
//! the outside only through the host functions installed here:
//!
//! - `tools.call(name, arguments)` / `tools.search(query)`: bounded RPCs into a [`CodeModeCatalog`];
//! - `console.{log,info,warn,error,debug}`: a bounded line buffer;
//! - `__cowork_drain()`: waits for tool calls the body started but never awaited, so they finish
//!   before the run returns (psychoscript would otherwise interrupt them).
//!
//! Every budget (calls, argument / output / transport bytes, concurrency) is enforced host-side, and
//! each catalog call runs as its own Tokio task with a cancellation token, so a timeout, Stop or
//! budget failure cancels nested tools instead of silently dropping them.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use psychoscript::{
    Diagnostic, DiagnosticKind, Failure, HostError, HostFunction, HostResult, HostString,
    HostValue, Limits, MAX_VALUE_DEPTH_LIMIT, Namespace, ProgramOptions, Resolved, Runtime,
    Translate, TranslateFunctions, TranslatePromises,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Semaphore, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::realm::{
    BoundedConsoleBuffer, ComputeWatchdog, DEFAULT_MAX_CONSOLE_LINE_CHARS,
    DEFAULT_MAX_CONSOLE_LOGS, DEFAULT_WALL_CLOCK_TIMEOUT_MS, VmError,
};
use crate::sync::Mutex;
use crate::transpile::{CODE_MODE_ENTRY_FUNCTION, compile_code_mode_function};
use crate::{DEFAULT_ISOLATE_HEAP_LIMIT_BYTES, DEFAULT_ISOLATE_MAX_STACK_BYTES};

pub const RESERVED_CODE_MODE_TOOL_NAMES: &[&str] = &[
    "toolSearch",
    "toolCall",
    "codeMode",
    "codeModeWait",
    "prototype",
];

pub const MAX_CODE_MODE_WALL_MS: u64 = 600_000;

/// A tool a program can call directly as `tools.<name>(input)` (or `tools["odd-name"](input)`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeModeToolInfo {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[async_trait]
pub trait CodeModeCatalog: Send + Sync {
    async fn search(&self, query: &str, cancel: CancellationToken) -> Result<Value, String>;

    /// Structured search accepting `{ query?, namespace?, limit?, offset?, includeSchema? }`.
    /// Defaults to forwarding `query` to [`Self::search`].
    async fn search_with_options(
        &self,
        params: &Value,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        let query = params.get("query").and_then(Value::as_str).unwrap_or("");
        self.search(query, cancel).await
    }
    async fn call(
        &self,
        name: &str,
        arguments: Value,
        cancel: CancellationToken,
    ) -> Result<Value, String>;

    /// The tools programs may call directly. When empty, any `tools.<name>(input)` is forwarded
    /// to [`CodeModeCatalog::call`] and the catalog decides; when listed, unknown names fail at the
    /// call with a "did you mean" suggestion, and a tool whose input is one required string
    /// property also accepts that string directly (`tools.bash("ls")`).
    fn tools(&self) -> Vec<CodeModeToolInfo> {
        Vec::new()
    }

    /// Large catalogs can enumerate permitted names without constructing every input schema.
    fn tool_names(&self) -> BTreeSet<String> {
        self.tools().into_iter().map(|tool| tool.name).collect()
    }

    /// Only a direct call with a string argument needs to inspect the input schema.
    fn string_parameter(&self, name: &str) -> Option<String> {
        self.tools()
            .into_iter()
            .find(|tool| tool.name == name)
            .and_then(|tool| code_mode_string_parameter(&tool.input_schema))
    }
}

/// The call expression for a tool: `tools.read`, or `tools["mcp-server.tool"]` when the name is
/// not a plain identifier.
pub fn code_mode_tool_expression(name: &str) -> String {
    let is_identifier = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if is_identifier {
        format!("{TOOLS_GLOBAL}.{name}")
    } else {
        format!(
            "{TOOLS_GLOBAL}[{}]",
            serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\""))
        )
    }
}

/// The one required string property of a tool's input, when that is its whole required input;
/// such a tool also takes that string as its argument.
pub fn code_mode_string_parameter(input_schema: &Value) -> Option<String> {
    let required = input_schema.get("required")?.as_array()?;
    let [only] = required.as_slice() else {
        return None;
    };
    let name = only.as_str()?;
    let property = input_schema.get("properties")?.get(name)?;
    (property.get("type").and_then(Value::as_str) == Some("string")).then(|| name.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeModeLimits {
    pub timeout_ms: u64,
    pub max_source_bytes: usize,
    pub max_argument_bytes: usize,
    /// Final JSON returned to the model. Intermediate results share the transport and heap caps.
    pub max_output_bytes: usize,
    /// Reachable-heap cap for the psychoscript run (its `max_heap_bytes`).
    pub max_memory_bytes: usize,
    /// Kept for configuration compatibility; psychoscript bounds recursion with its own call-stack
    /// limit (a `RangeError`), so this value is not used by code mode.
    pub max_stack_bytes: usize,
    pub max_transport_bytes: usize,
    pub max_calls: usize,
    pub max_concurrency: usize,
    pub max_console_logs: usize,
    pub max_console_line_chars: usize,
    /// Kept for configuration compatibility; every code mode run gets a fresh psychoscript VM and
    /// its host bridge lives in Rust, so there are no shared intrinsics to freeze.
    pub freeze_intrinsics: bool,
}

impl Default for CodeModeLimits {
    fn default() -> Self {
        Self {
            timeout_ms: DEFAULT_WALL_CLOCK_TIMEOUT_MS,
            max_source_bytes: 64 * 1024,
            max_argument_bytes: 64 * 1024,
            max_output_bytes: 1024 * 1024,
            max_memory_bytes: DEFAULT_ISOLATE_HEAP_LIMIT_BYTES,
            max_stack_bytes: DEFAULT_ISOLATE_MAX_STACK_BYTES,
            max_transport_bytes: 16 * 1024 * 1024,
            max_calls: 64,
            max_concurrency: 4,
            max_console_logs: DEFAULT_MAX_CONSOLE_LOGS,
            max_console_line_chars: DEFAULT_MAX_CONSOLE_LINE_CHARS,
            freeze_intrinsics: true,
        }
    }
}

impl CodeModeLimits {
    pub fn validate(&self) -> Result<(), VmError> {
        if self.timeout_ms == 0 || self.timeout_ms > MAX_CODE_MODE_WALL_MS {
            return Err(VmError::Execution(format!(
                "code mode timeoutMs must be between 1 and {MAX_CODE_MODE_WALL_MS}"
            )));
        }
        if self.max_source_bytes == 0 || self.max_source_bytes > 256 * 1024 {
            return Err(VmError::Execution(
                "code mode maxSourceBytes must be between 1 and 262144".to_owned(),
            ));
        }
        if self.max_argument_bytes == 0 || self.max_argument_bytes > 256 * 1024 {
            return Err(VmError::Execution(
                "code mode maxArgumentBytes must be between 1 and 262144".to_owned(),
            ));
        }
        if self.max_output_bytes == 0 || self.max_output_bytes > 8 * 1024 * 1024 {
            return Err(VmError::Execution(
                "code mode maxOutputBytes must be between 1 and 8388608".to_owned(),
            ));
        }
        if self.max_memory_bytes == 0 || self.max_memory_bytes > 1024 * 1024 * 1024 {
            return Err(VmError::Execution(
                "code mode maxMemoryBytes must be between 1 and 1073741824".to_owned(),
            ));
        }
        if self.max_transport_bytes == 0 || self.max_transport_bytes > 64 * 1024 * 1024 {
            return Err(VmError::Execution(
                "code mode maxTransportBytes must be between 1 and 67108864".to_owned(),
            ));
        }
        if self.max_calls == 0 || self.max_calls > 1_024 {
            return Err(VmError::Execution(
                "code mode maxCalls must be between 1 and 1024".to_owned(),
            ));
        }
        if self.max_concurrency == 0 || self.max_concurrency > 32 {
            return Err(VmError::Execution(
                "code mode maxConcurrency must be between 1 and 32".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub enum CodeModeCallEvent {
    Start {
        execution_id: String,
        call_id: String,
        operation: String,
        name: String,
        input: Value,
    },
    End {
        execution_id: String,
        call_id: String,
        operation: String,
        name: String,
        status: String,
        duration_ms: u64,
        output: Option<Value>,
        error: Option<String>,
    },
}

pub type CodeModeCallEventSink = Arc<dyn Fn(CodeModeCallEvent) + Send + Sync>;

#[derive(Clone, Default)]
pub struct CodeModeOptions {
    pub limits: CodeModeLimits,
    pub cancel_token: Option<CancellationToken>,
    pub on_call_event: Option<CodeModeCallEventSink>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeModeExecutionResult {
    pub value: Value,
    pub logs: Vec<String>,
    pub logs_truncated: bool,
    pub call_count: usize,
}

/// Host global holding `call` / `search`; the body also receives it as its `tools` parameter.
const TOOLS_GLOBAL: &str = "tools";
/// Host global the program epilogue loops on until no tool call is in flight.
const DRAIN_GLOBAL: &str = "__cowork_drain";
/// Bytes of `{"ok":true,"value":}` around a tool result, counted toward `maxTransportBytes` as the
/// previous JSON-envelope bridge did.
const RESULT_ENVELOPE_BYTES: usize = 20;
/// Longest tool error message handed back to the program.
const MAX_TOOL_ERROR_CHARS: usize = 4_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Search,
    Call,
}

impl Operation {
    fn as_str(self) -> &'static str {
        match self {
            Operation::Search => "search",
            Operation::Call => "call",
        }
    }
}

/// What a catalog call task reports back to the program's pending host call.
enum CallReply {
    Value(Value),
    Error(String),
    /// A run-wide budget was exceeded: the whole run stops with this message.
    Fatal(String),
}

/// Zero-allocation byte counter for measuring serialized JSON size.
#[derive(Default)]
struct JsonByteCounter(usize);

impl std::io::Write for JsonByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn json_serialized_byte_len(value: &Value) -> usize {
    let mut counter = JsonByteCounter::default();
    if serde_json::to_writer(&mut counter, value).is_ok() {
        counter.0
    } else {
        usize::MAX
    }
}

/// State shared by one run's host functions.
struct HostState {
    catalog: Arc<dyn CodeModeCatalog>,
    /// Names only. Schemas stay on the host until a search or shorthand call needs one.
    direct_tools: BTreeSet<String>,
    limits: CodeModeLimits,
    execution_id: String,
    on_event: Option<CodeModeCallEventSink>,
    /// Cancels every catalog call of the run (timeout, Stop, budget failure, run end).
    cancel: CancellationToken,
    /// Runtime the catalog call tasks are spawned on; host futures may be polled off-runtime.
    tokio: tokio::runtime::Handle,
    semaphore: Arc<Semaphore>,
    call_count: AtomicUsize,
    transport_bytes: AtomicUsize,
    fatal: Mutex<Option<String>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    inflight: watch::Sender<usize>,
    /// Holds the compute limit; every host call that can wait goes through it.
    watchdog: Option<Arc<ComputeWatchdog>>,
    console: Mutex<BoundedConsoleBuffer>,
}

impl HostState {
    fn emit(&self, event: CodeModeCallEvent) {
        if let Some(sink) = &self.on_event {
            sink(event);
        }
    }

    /// Records a run-wide budget failure, cancels in-flight tools, and interrupts the run.
    fn fail_run(&self, message: String) -> HostResult {
        {
            let mut slot = self.fatal.lock();
            if slot.is_none() {
                *slot = Some(message);
            }
        }
        self.cancel.cancel();
        Err(HostValue::Interrupt)
    }

    async fn dispatch(
        self: Arc<Self>,
        operation: Operation,
        payload: Result<Value, String>,
    ) -> HostResult {
        if self.cancel.is_cancelled() {
            return Err(program_error("code mode cancelled"));
        }
        let payload = payload.map_err(program_error)?;
        let payload_len = json_serialized_byte_len(&payload);
        if payload_len > self.limits.max_argument_bytes {
            return Err(program_error(
                "code mode tool input exceeds maxArgumentBytes",
            ));
        }
        if self.call_count.fetch_add(1, Ordering::SeqCst) >= self.limits.max_calls {
            return self.fail_run(format!(
                "code mode exceeded maxCalls ({})",
                self.limits.max_calls
            ));
        }
        let transport_in = self
            .transport_bytes
            .fetch_add(payload_len, Ordering::SeqCst)
            .saturating_add(payload_len);
        if transport_in > self.limits.max_transport_bytes {
            return self.fail_run("code mode exceeded maxTransportBytes".to_owned());
        }

        let _inflight = InflightGuard::enter(&self.inflight);
        let (reply_tx, reply_rx) = oneshot::channel();
        let task_state = Arc::clone(&self);
        {
            // Started and registered under the lock the end of the run drains with. A call is
            // then either in the list the run waits on, or, once the run has ended, never
            // started: none can be running unobserved when the run returns.
            let mut tasks = self.tasks.lock();
            if self.cancel.is_cancelled() {
                return Err(program_error("code mode cancelled"));
            }
            let task = self.tokio.spawn(async move {
                let reply = task_state.run_catalog_call(operation, payload).await;
                let _ = reply_tx.send(reply);
            });
            tasks.push(task);
        }

        let reply = match &self.watchdog {
            Some(watchdog) => watchdog.watch(reply_rx).await,
            None => reply_rx.await,
        };
        match reply {
            Ok(CallReply::Value(value)) => Ok(HostValue::from_json(&value)),
            Ok(CallReply::Error(message)) => Err(program_error(message)),
            Ok(CallReply::Fatal(message)) => self.fail_run(message),
            Err(_) => Err(program_error("code mode host call cancelled")),
        }
    }

    async fn run_catalog_call(&self, operation: Operation, payload: Value) -> CallReply {
        let call_cancel = self.cancel.child_token();
        let permit = tokio::select! {
            permit = Arc::clone(&self.semaphore).acquire_owned() => permit.ok(),
            () = call_cancel.cancelled() => None,
        };
        let Some(permit) = permit else {
            return CallReply::Error("code mode cancelled".to_owned());
        };

        let observe = self.on_event.is_some();
        let call_id = observe.then(|| Uuid::new_v4().to_string());
        let name = match operation {
            Operation::Search => "toolSearch".to_owned(),
            Operation::Call => payload
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
        };
        if let Some(cid) = &call_id {
            self.emit(CodeModeCallEvent::Start {
                execution_id: self.execution_id.clone(),
                call_id: cid.clone(),
                operation: operation.as_str().to_owned(),
                name: name.clone(),
                input: payload.clone(),
            });
        }

        let started = observe.then(Instant::now);
        let result = match operation {
            Operation::Search => {
                self.catalog
                    .search_with_options(&payload, call_cancel.clone())
                    .await
            }
            Operation::Call => {
                let arguments = match payload {
                    Value::Object(mut map) => map.remove("arguments").unwrap_or(Value::Null),
                    _ => Value::Null,
                };
                self.catalog
                    .call(&name, arguments, call_cancel.clone())
                    .await
            }
        };
        drop(permit);
        let duration_ms = started.map_or(0, |t| {
            u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX)
        });

        let end = |status: &str, output: Option<Value>, error: Option<String>| {
            if let Some(cid) = &call_id {
                self.emit(CodeModeCallEvent::End {
                    execution_id: self.execution_id.clone(),
                    call_id: cid.clone(),
                    operation: operation.as_str().to_owned(),
                    name: name.clone(),
                    status: status.to_owned(),
                    duration_ms,
                    output,
                    error,
                });
            }
        };
        let settled_status = if call_cancel.is_cancelled() {
            "cancelled"
        } else {
            "succeeded"
        };

        match result {
            Ok(value) => {
                let value_len = json_serialized_byte_len(&value);
                let envelope_len = value_len.saturating_add(RESULT_ENVELOPE_BYTES);
                let transport_out = self
                    .transport_bytes
                    .fetch_add(envelope_len, Ordering::SeqCst)
                    .saturating_add(envelope_len);
                if transport_out > self.limits.max_transport_bytes {
                    let message = "code mode exceeded maxTransportBytes".to_owned();
                    if observe {
                        end("failed", None, Some(message.clone()));
                    }
                    CallReply::Fatal(message)
                } else {
                    if observe {
                        end(settled_status, Some(value.clone()), None);
                    }
                    CallReply::Value(value)
                }
            }
            Err(message) => {
                let clipped: String = message.chars().take(MAX_TOOL_ERROR_CHARS).collect();
                if observe {
                    let status = if call_cancel.is_cancelled() {
                        "cancelled"
                    } else {
                        "failed"
                    };
                    end(status, None, Some(clipped.clone()));
                }
                CallReply::Error(clipped)
            }
        }
    }
}

/// Counts a tool call as in flight from dispatch until the program receives its outcome.
struct InflightGuard<'a>(&'a watch::Sender<usize>);

impl<'a> InflightGuard<'a> {
    fn enter(counter: &'a watch::Sender<usize>) -> Self {
        counter.send_modify(|n| *n += 1);
        Self(counter)
    }
}

impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n = n.saturating_sub(1));
    }
}

/// An `Error` the program can catch.
fn program_error(message: impl Into<String>) -> HostValue {
    HostValue::from(HostError::new(message.into()))
}

/// `tools.call(name, arguments)`: the name-and-arguments form, kept alongside direct calls.
fn call_payload(args: &[HostValue]) -> Result<Value, String> {
    let name = args
        .first()
        .and_then(HostValue::as_str)
        .ok_or("tools.call requires a string tool name as its first argument")?;
    let arguments = args
        .get(1)
        .and_then(HostValue::to_json)
        .unwrap_or(Value::Null);
    Ok(json!({ "name": name, "arguments": arguments }))
}

/// `tools.search(query)` or `tools.search({ query?, namespace?, limit?, offset?, includeSchema? })`.
fn search_payload(args: &[HostValue]) -> Result<Value, String> {
    match args.first() {
        Some(value @ HostValue::String(_)) => {
            let query = value
                .as_str()
                .ok_or("tools.search requires a string query")?;
            Ok(json!({ "query": query }))
        }
        Some(value @ HostValue::Object(_)) => {
            let json_val = value
                .to_json()
                .ok_or_else(|| "tools.search options must be JSON-serializable".to_owned())?;
            let Value::Object(mut obj) = json_val else {
                return Err("tools.search requires a string query or options object".to_owned());
            };
            obj.retain(|k, _| {
                matches!(
                    k.as_str(),
                    "query" | "namespace" | "limit" | "offset" | "includeSchema"
                )
            });
            let has_query = obj.get("query").is_some_and(Value::is_string);
            let has_namespace = obj
                .get("namespace")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            if !has_query && !has_namespace {
                return Err(
                    "tools.search requires a string query or an options object with query/namespace"
                        .to_owned(),
                );
            }
            obj.entry("query".to_owned())
                .or_insert_with(|| Value::String("*".to_owned()));
            Ok(Value::Object(obj))
        }
        _ => Err(
            "tools.search requires a string query or an options object with query/namespace"
                .to_owned(),
        ),
    }
}

/// `tools.<name>(input)`: one input object, or for a single-string tool that string.
fn direct_payload(
    name: &str,
    string_parameter: Option<&str>,
    args: &[HostValue],
) -> Result<Value, String> {
    let expression = code_mode_tool_expression(name);
    if args.len() > 1 {
        return Err(format!(
            "{expression} takes a single input object, e.g. {expression}({{ ... }}); got {} arguments",
            args.len()
        ));
    }
    let arguments = match args.first() {
        None | Some(HostValue::Undefined | HostValue::Null) => json!({}),
        Some(value @ HostValue::String(_)) => match string_parameter {
            Some(parameter) => json!({ parameter: value.to_json().unwrap_or(Value::Null) }),
            None => {
                return Err(format!(
                    "{expression} takes an input object, e.g. {expression}({{ ... }}), not a string"
                ));
            }
        },
        Some(value) => match value.to_json() {
            Some(json @ Value::Object(_)) => json,
            _ => {
                return Err(format!(
                    "{expression} takes an input object, e.g. {expression}({{ ... }})"
                ));
            }
        },
    };
    Ok(json!({ "name": name, "arguments": arguments }))
}

/// Levenshtein distance over lowercased characters, for "did you mean" suggestions.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut current = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != cb);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        previous = current;
    }
    previous[b.len()]
}

/// The known tool closest to `name`: a case-insensitive or punctuation-insensitive match, a
/// name containing it (or contained in it), or one a few edits away.
fn closest_tool<'a>(name: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let squash = |s: &str| {
        s.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let wanted = squash(name);
    known
        .filter_map(|candidate| {
            let have = squash(candidate);
            let score = if have == wanted {
                0
            } else if !wanted.is_empty() && (have.contains(&wanted) || wanted.contains(&have)) {
                1
            } else {
                let distance = edit_distance(name, candidate);
                if distance > 3.max(name.len() / 3) {
                    return None;
                }
                1 + distance
            };
            Some((score, candidate))
        })
        .min_by_key(|(score, candidate)| (*score, candidate.len()))
        .map(|(_, candidate)| candidate)
}

/// What a direct call of an unknown tool throws: the closest name, and how to find the rest.
fn unknown_tool_failure(name: &str, known: &BTreeSet<String>) -> Failure {
    let mut message = format!("Unknown tool '{name}'.");
    if let Some(closest) = closest_tool(name, known.iter().map(String::as_str)) {
        message.push_str(&format!(
            " Did you mean {}?",
            code_mode_tool_expression(closest)
        ));
    }
    Failure::new("UnknownTool", message)
        .suggestions(["Use tools.search(query) to find available tools and their inputs."])
}

/// `console.log` argument formatting: strings as-is, errors as `Name: message`, everything else
/// the way `JSON.stringify` writes it.
fn format_console_arg(value: &HostValue) -> String {
    match value {
        HostValue::String(text) => text.to_string_lossy().into_owned(),
        HostValue::Error(error) | HostValue::Located(error) => error.to_string(),
        other => other
            .to_json()
            .and_then(|json| serde_json::to_string(&json).ok())
            .unwrap_or_else(|| "undefined".to_owned()),
    }
}

fn host_tool_function(
    state: &Arc<HostState>,
    operation: Operation,
    name: &str,
    payload: impl Fn(&[HostValue]) -> Result<Value, String> + Send + Sync + 'static,
) -> HostFunction {
    let state = Arc::clone(state);
    HostFunction::new_async(move |args, _call| {
        Arc::clone(&state).dispatch(operation, payload(&args))
    })
    .named(name)
    .length(1)
}

/// The `tools` global: `tools.<name>(input)` for each catalog tool, plus `tools.call(name, input)`
/// and `tools.search(query)`. A tool literally named `call` or `search` stays reachable through
/// `tools.call("call", ...)`.
fn tools_namespace(state: &Arc<HostState>) -> HostValue {
    let call = host_tool_function(state, Operation::Call, "call", call_payload);
    let search = host_tool_function(state, Operation::Search, "search", search_payload);
    let keys_state = Arc::clone(state);
    let resolve_state = Arc::clone(state);
    HostValue::from(Namespace::new(
        move |path| {
            if path.is_empty() {
                let mut keys: Vec<HostString> = vec!["call".into(), "search".into()];
                keys.extend(
                    keys_state
                        .direct_tools
                        .iter()
                        .filter(|name| *name != "call" && *name != "search")
                        .map(HostString::from),
                );
                Ok(keys)
            } else {
                Ok(Vec::new())
            }
        },
        move |path| -> Resolved {
            let [segment] = path else {
                let shown = path
                    .iter()
                    .map(|s| s.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join(".");
                return Failure::new(
                    "UnknownTool",
                    format!(
                        "tools.{shown} is not a tool: tools are called as tools.<name>(input)."
                    ),
                )
                .suggestions(["Use tools.search(query) to find available tools and their inputs."])
                .into();
            };
            let name = segment.to_string_lossy().into_owned();
            match name.as_str() {
                "call" => return call.clone().into(),
                "search" => return search.clone().into(),
                _ => {}
            }
            let known = &resolve_state.direct_tools;
            if !known.is_empty() && !known.contains(&name) {
                return unknown_tool_failure(&name, known).into();
            }
            let catalog = resolve_state.catalog.clone();
            let tool_name = name.clone();
            host_tool_function(&resolve_state, Operation::Call, &name, move |args| {
                let string_parameter = if matches!(args.first(), Some(HostValue::String(_))) {
                    catalog.string_parameter(&tool_name)
                } else {
                    None
                };
                direct_payload(&tool_name, string_parameter.as_deref(), args)
            })
            .into()
        },
    ))
}

fn console_namespace(state: &Arc<HostState>) -> HostValue {
    HostValue::object(["log", "info", "warn", "error", "debug"].map(|level| {
        let state = Arc::clone(state);
        let logger = HostFunction::new(move |args: Vec<HostValue>, _call: &psychoscript::Call| {
            let line = args
                .iter()
                .map(format_console_arg)
                .collect::<Vec<_>>()
                .join(" ");
            state.console.lock().push(level, &line);
            HostValue::Undefined
        })
        .named(level);
        (level, HostValue::from(logger))
    }))
}

/// Resolves `true` after waiting for in-flight tool calls to settle, `false` when none were
/// running; the epilogue loops until `false` so calls started by `.then` callbacks also finish.
fn drain_function(state: &Arc<HostState>) -> HostValue {
    let state = Arc::clone(state);
    HostValue::from(HostFunction::new_async(move |_args, _call| {
        let mut inflight = state.inflight.subscribe();
        // The calls it waits for are watched themselves (`HostState::dispatch`).
        async move {
            if *inflight.borrow_and_update() == 0 {
                return Ok(HostValue::Bool(false));
            }
            let _ = inflight.wait_for(|n| *n == 0).await;
            Ok(HostValue::Bool(true))
        }
    }))
}

fn map_diagnostic(
    diagnostic: &Diagnostic,
    limits: &CodeModeLimits,
    compute_limit_ms: u64,
) -> VmError {
    let message = diagnostic.message_lossy();
    match diagnostic.kind {
        DiagnosticKind::SliceExceeded => VmError::TimedOut {
            timeout_ms: compute_limit_ms,
        },
        DiagnosticKind::TimeoutExceeded => VmError::TimedOut {
            timeout_ms: limits.timeout_ms,
        },
        DiagnosticKind::MemoryLimitExceeded => VmError::OutOfMemory {
            limit_bytes: limits.max_memory_bytes,
            detail: message,
        },
        DiagnosticKind::ParseError => {
            VmError::Execution(format!("code mode syntax error: {message}"))
        }
        DiagnosticKind::UnsupportedSyntax => {
            VmError::Execution(format!("code mode unsupported syntax: {message}"))
        }
        _ => VmError::Execution(message),
    }
}

type RunResult = Result<psychoscript::Outcome, psychoscript::Interrupted>;

enum RunEnd {
    Finished(RunResult),
    Failed(String),
    Cancelled,
    TimedOut,
    ComputeLimit,
}

/// One run's psychoscript runtime: `tools`, `console` and the drain as its only host globals.
fn build_runtime(
    state: &Arc<HostState>,
    limits: &CodeModeLimits,
    slice_ms: Option<u64>,
) -> Runtime {
    let state = Arc::clone(state);
    Runtime::make()
        .globals(move |_run| {
            [
                (TOOLS_GLOBAL, tools_namespace(&state)),
                ("console", console_namespace(&state)),
                (DRAIN_GLOBAL, drain_function(&state)),
            ]
        })
        .limits(Limits {
            slice_ms,
            timeout_ms: Some(limits.timeout_ms),
            max_heap_bytes: Some(limits.max_memory_bytes as u64),
            max_value_depth: Some(MAX_VALUE_DEPTH_LIMIT),
            ..Limits::default()
        })
        // Tool arguments cross like `JSON.stringify` input: functions vanish, promises settle first.
        .translate(Translate {
            functions: TranslateFunctions::Drop,
            promises: TranslatePromises::Await,
        })
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Strips TypeScript via `oxc` (`SemanticBuilder` + `Transformer`), then runs the `codeMode` async
/// body on a fresh psychoscript VM with heap, time and value-depth caps and bounded
/// `tools.search` / `tools.call` RPCs.
pub async fn execute_code_mode(
    code: &str,
    catalog: Arc<dyn CodeModeCatalog>,
    options: CodeModeOptions,
) -> Result<CodeModeExecutionResult, VmError> {
    execute_with_compute_limit(code, catalog, options, DEFAULT_WALL_CLOCK_TIMEOUT_MS).await
}

async fn execute_with_compute_limit(
    code: &str,
    catalog: Arc<dyn CodeModeCatalog>,
    options: CodeModeOptions,
    compute_limit_ms: u64,
) -> Result<CodeModeExecutionResult, VmError> {
    let limits = options.limits;
    limits.validate()?;
    if code.is_empty() {
        return Err(VmError::Execution("code must not be empty".to_owned()));
    }
    if code.len() > limits.max_source_bytes {
        return Err(VmError::Execution(
            "code mode source exceeds maxSourceBytes".to_owned(),
        ));
    }
    if options
        .cancel_token
        .as_ref()
        .is_some_and(CancellationToken::is_cancelled)
    {
        return Err(VmError::Cancelled);
    }

    let entry_js = compile_code_mode_function(code).map_err(VmError::Execution)?;
    // The body's own value is returned only after every tool call it started has settled.
    let program = format!(
        "{entry_js}\nconst __cowork_value = await {CODE_MODE_ENTRY_FUNCTION}({TOOLS_GLOBAL});\nwhile (await {DRAIN_GLOBAL}()) {{}}\nreturn __cowork_value;\n"
    );

    let execution_id = Uuid::new_v4().to_string();
    let (inflight, _) = watch::channel(0usize);
    // Long-lived cells can wait on host I/O, not compute uninterrupted for ten minutes.
    let slice_ms = (limits.timeout_ms > compute_limit_ms).then_some(compute_limit_ms);
    let watchdog = slice_ms.map(ComputeWatchdog::new);
    let direct_tools = catalog.tool_names();
    let state = Arc::new(HostState {
        catalog,
        direct_tools,
        limits: limits.clone(),
        execution_id: execution_id.clone(),
        on_event: options.on_call_event,
        cancel: CancellationToken::new(),
        tokio: tokio::runtime::Handle::current(),
        semaphore: Arc::new(Semaphore::new(limits.max_concurrency)),
        call_count: AtomicUsize::new(0),
        transport_bytes: AtomicUsize::new(0),
        fatal: Mutex::new(None),
        tasks: Mutex::new(Vec::new()),
        inflight,
        watchdog: watchdog.clone(),
        console: Mutex::new(BoundedConsoleBuffer::new(
            limits.max_console_logs,
            limits.max_console_line_chars,
        )),
    });

    // psychoscript checks its clock between VM steps, and a single poll can compute for a long time
    // (e.g. repeated full collections near the heap cap), so the VM gets a thread of its own: the
    // deadline, Stop and `ComputeWatchdog` below always return on time, and dropping `abort` ends
    // the run at its next yield. Catalog calls still run on the caller's runtime (`HostState::tokio`).
    // A detached `std::thread` rather than `spawn_blocking`, so an abandoned, still-computing VM
    // never holds up the Tokio runtime's shutdown.
    let (abort, aborted) = oneshot::channel::<()>();
    let (finished_tx, finished_rx) = oneshot::channel::<Result<Option<RunResult>, String>>();
    let vm_state = Arc::clone(&state);
    let vm_limits = limits.clone();
    let spawned = std::thread::Builder::new()
        .name("cowork-code-mode".to_owned())
        .spawn(move || {
            let finished = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let local = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| format!("failed building the codeMode runtime: {e}"))?;
                local.block_on(async move {
                    let runtime = build_runtime(&vm_state, &vm_limits, slice_ms);
                    let program_options = ProgramOptions::new().run_id(execution_id);
                    tokio::select! {
                        outcome = runtime.execute_async(program.as_str(), &program_options) => Ok(Some(outcome)),
                        _ = aborted => Ok(None),
                    }
                })
            }))
            .unwrap_or_else(|_| Err("codeMode VM thread panicked".to_owned()));
            let _ = finished_tx.send(finished);
        });
    if let Err(e) = spawned {
        return Err(VmError::Execution(format!(
            "failed starting the codeMode VM thread: {e}"
        )));
    }

    let _cancel_guard = CancelOnDrop(state.cancel.clone());

    let parent_cancel = options.cancel_token;
    let parent_cancelled = async {
        match &parent_cancel {
            Some(token) => token.cancelled().await,
            None => std::future::pending().await,
        }
    };
    let stuck = async {
        match &watchdog {
            Some(watchdog) => watchdog.expired().await,
            None => std::future::pending().await,
        }
    };
    let ended = tokio::select! {
        finished = finished_rx => match finished {
            Ok(Ok(Some(outcome))) => RunEnd::Finished(outcome),
            Ok(Ok(None)) => RunEnd::Cancelled,
            Ok(Err(message)) => RunEnd::Failed(message),
            Err(_) => RunEnd::Failed("codeMode VM thread ended without a result".to_owned()),
        },
        () = parent_cancelled => RunEnd::Cancelled,
        () = tokio::time::sleep(Duration::from_millis(limits.timeout_ms)) => RunEnd::TimedOut,
        () = stuck => RunEnd::ComputeLimit,
    };
    drop(abort);

    // The run is over (or abandoned): cancel stragglers and let every catalog call task settle.
    state.cancel.cancel();
    let tasks = std::mem::take(&mut *state.tasks.lock());
    for task in tasks {
        let _ = task.await;
    }

    if let Some(fatal) = state.fatal.lock().clone() {
        return Err(VmError::Execution(fatal));
    }
    let outcome = match ended {
        RunEnd::Cancelled => return Err(VmError::Cancelled),
        RunEnd::TimedOut => {
            return Err(VmError::TimedOut {
                timeout_ms: limits.timeout_ms,
            });
        }
        RunEnd::ComputeLimit => {
            return Err(VmError::TimedOut {
                timeout_ms: compute_limit_ms,
            });
        }
        RunEnd::Failed(message) => return Err(VmError::Execution(message)),
        RunEnd::Finished(Err(_interrupted)) => {
            return Err(VmError::Execution(
                "code mode run was interrupted".to_owned(),
            ));
        }
        RunEnd::Finished(Ok(outcome)) => outcome,
    };

    let value = outcome
        .json()
        .map_err(|diagnostic| map_diagnostic(&diagnostic, &limits, compute_limit_ms))?;
    let value_len = json_serialized_byte_len(&value);
    if value_len > limits.max_output_bytes {
        return Err(VmError::Execution(
            "code mode output exceeds maxOutputBytes".to_owned(),
        ));
    }

    let (logs, logs_truncated) = {
        let console = state.console.lock();
        (console.lines.clone(), console.truncated)
    };
    Ok(CodeModeExecutionResult {
        value,
        logs,
        logs_truncated,
        call_count: state.call_count.load(Ordering::SeqCst),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_child::ran_in_child;
    use tokio::sync::Notify;

    struct SlowCatalog;

    #[async_trait]
    impl CodeModeCatalog for SlowCatalog {
        async fn search(&self, _query: &str, _cancel: CancellationToken) -> Result<Value, String> {
            Ok(json!([]))
        }

        async fn call(
            &self,
            _name: &str,
            _arguments: Value,
            _cancel: CancellationToken,
        ) -> Result<Value, String> {
            tokio::time::sleep(Duration::from_millis(1_200)).await;
            Ok(json!(true))
        }
    }

    #[tokio::test]
    async fn compute_limit_stops_a_backtracking_regex_but_not_tool_calls() {
        if ran_in_child(
            "code_mode::tests::compute_limit_stops_a_backtracking_regex_but_not_tool_calls",
        ) {
            return;
        }
        let run = |code: &'static str| {
            let options = CodeModeOptions {
                limits: CodeModeLimits {
                    timeout_ms: 60_000,
                    ..CodeModeLimits::default()
                },
                ..CodeModeOptions::default()
            };
            execute_with_compute_limit(code, Arc::new(SlowCatalog), options, 500)
        };
        // An awaited call, then one only the epilogue waits for; both outlast the limit.
        let waited =
            run(r#"const x = await tools.call("slow", {}); tools.call("slow", {}); return x;"#)
                .await
                .expect("tool calls do not count");
        assert_eq!(waited.value, json!(true));
        assert_eq!(waited.call_count, 2);

        let started = Instant::now();
        let stuck =
            run(r#"await tools.call("slow", {}); return /^(a+)+$/.test("a".repeat(64) + "b");"#)
                .await;
        assert!(
            matches!(stuck, Err(VmError::TimedOut { timeout_ms: 500 })),
            "{stuck:?}"
        );
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(1_700), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    }

    struct BlockingCatalog {
        started: Arc<Notify>,
        cancelled: Arc<Notify>,
    }

    #[async_trait]
    impl CodeModeCatalog for BlockingCatalog {
        async fn search(&self, _query: &str, _cancel: CancellationToken) -> Result<Value, String> {
            Ok(json!([]))
        }

        async fn call(
            &self,
            _name: &str,
            _arguments: Value,
            cancel: CancellationToken,
        ) -> Result<Value, String> {
            self.started.notify_one();
            cancel.cancelled().await;
            self.cancelled.notify_one();
            Err("cancelled".to_owned())
        }
    }

    #[tokio::test]
    async fn dropping_execute_code_mode_cancels_inflight_catalog_calls() {
        let started = Arc::new(Notify::new());
        let cancelled = Arc::new(Notify::new());
        let catalog = Arc::new(BlockingCatalog {
            started: Arc::clone(&started),
            cancelled: Arc::clone(&cancelled),
        });
        let started_wait = started.notified();
        let cancelled_wait = cancelled.notified();

        let task = tokio::spawn(async move {
            execute_code_mode(
                r#"return await tools.call("slow", {});"#,
                catalog,
                CodeModeOptions {
                    limits: CodeModeLimits {
                        timeout_ms: 10_000,
                        ..CodeModeLimits::default()
                    },
                    cancel_token: None,
                    on_call_event: None,
                },
            )
            .await
        });

        tokio::time::timeout(Duration::from_secs(5), started_wait)
            .await
            .expect("catalog call should start");
        task.abort();
        let _ = task.await;

        tokio::time::timeout(Duration::from_secs(5), cancelled_wait)
            .await
            .expect("dropping execute_code_mode should cancel in-flight catalog call");
    }
}
