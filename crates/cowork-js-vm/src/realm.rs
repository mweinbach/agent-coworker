use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use psychoscript::{
    Call, DEFAULT_MAX_SOURCE_BYTES, Diagnostic, DiagnosticKind, DisabledClock, DisabledRandom,
    FixedClock, HostFunction, HostResult, HostValue, Interrupted, Limits, MAX_VALUE_DEPTH_LIMIT,
    Outcome, ProgramOptions, RandomProvider, Runtime, Translate, TranslateFunctions,
    TranslatePromises,
};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::sync::Mutex;
use crate::transpile::{
    ISOLATED_IMPORT_DENY_MESSAGE, MODULE_ENTRY_FUNCTION, lower_es_module_to_function,
    strip_typescript,
};
use crate::{DEFAULT_ISOLATE_HEAP_LIMIT_BYTES, DEFAULT_ISOLATE_MAX_STACK_BYTES};

/// Default wall-clock interrupt timeout in milliseconds (`30s`).
pub const DEFAULT_WALL_CLOCK_TIMEOUT_MS: u64 = 30_000;

/// Default maximum console lines captured per isolate run.
pub const DEFAULT_MAX_CONSOLE_LOGS: usize = 200;

/// Default maximum characters per captured console line.
pub const DEFAULT_MAX_CONSOLE_LINE_CHARS: usize = 2_000;

/// Upper bound passed to [`Runtime::compile_stack_bytes`], matching psychoscript's
/// `RUN_STACK_BUDGET` (`512 KiB`) so in-place compilation fits inside the detached VM thread stack
/// and deeper programs offload to psychoscript's helper thread.
const MAX_IN_PLACE_COMPILE_STACK_BYTES: usize = 512 * 1024;

/// Internal one-shot async host global invoked by the wrapper harness (without awaiting) so
/// psychoscript does not fail fast on permanently-unsettled promises such as
/// `await new Promise(() => {})`; the caller's deadline or cancellation token ends them instead.
pub(crate) const KEEPALIVE_GLOBAL: &str = "__cowork_keepalive";

/// Host-side backstop for the compute limit ([`Limits::slice_ms`]), which psychoscript only checks
/// between VM steps: one built-in call that never returns, such as a backtracking regex match, would
/// otherwise run on until the whole run's deadline.
///
/// psychoscript polls its host calls only while no program code runs, so the calls wrapped in
/// [`Self::watch`] keep reporting that the run is waiting, and time spent in agents or tools does not
/// count. When no report arrives for the limit plus one beat, the program is computing and stuck.
/// Every wait of the run must therefore be on a watched call (workflows: the keepalive).
///
/// Known gap: Rust cannot kill a thread, so the run ends with an error on time but its two VM threads
/// (one computing, one waiting for it) stay until the built-in returns, which may be never. Callers
/// must not retry such a program by themselves: each attempt would leave another busy thread.
pub(crate) struct ComputeWatchdog {
    limit: Duration,
    beat: Duration,
    last_waiting: Mutex<Instant>,
}

impl ComputeWatchdog {
    pub(crate) fn new(limit_ms: u64) -> Arc<Self> {
        let limit = Duration::from_millis(limit_ms);
        Arc::new(Self {
            limit,
            beat: (limit / 10).clamp(Duration::from_millis(10), Duration::from_secs(1)),
            last_waiting: Mutex::new(Instant::now()),
        })
    }

    /// Awaits a host call's work, reporting while it is pending that the run is not computing.
    pub(crate) async fn watch<T>(&self, call: impl Future<Output = T>) -> T {
        let mut call = std::pin::pin!(call);
        loop {
            let finished = tokio::select! {
                biased;
                out = &mut call => Some(out),
                () = tokio::time::sleep(self.beat) => None,
            };
            *self.last_waiting.lock() = Instant::now();
            if let Some(out) = finished {
                return out;
            }
        }
    }

    /// Resolves once the program has computed past the limit without psychoscript stopping it.
    pub(crate) async fn expired(&self) {
        loop {
            let deadline = *self.last_waiting.lock() + self.limit + self.beat;
            if Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep_until(deadline.into()).await;
        }
    }
}

/// Built-in globals exposed by psychoscript that are outside the isolate's strict allowlist.
const STRIPPED_GLOBALS: &[&str] = &[
    "require",
    "URL",
    "URLSearchParams",
    "Headers",
    "Buffer",
    "TextEncoder",
    "TextDecoder",
    "atob",
    "btoa",
    "crypto",
    "structuredClone",
];

const WORKFLOW_CLOCK_DENY_MESSAGE: &str = "Date(), new Date(), and Date.now() are not available in workflow scripts: it would break journal resume. Derive the value from args or the call index instead.";

const WORKFLOW_RANDOM_DENY_MESSAGE: &str = "Math.random() is not available in workflow scripts: it would break journal resume. Derive the value from args or the call index instead.";

#[derive(Debug, Error)]
pub enum VmError {
    #[error("isolate out of memory (exceeded {limit_bytes} byte heap limit): {detail}")]
    OutOfMemory { limit_bytes: usize, detail: String },
    #[error("isolate execution timed out after {timeout_ms}ms")]
    TimedOut { timeout_ms: u64 },
    #[error("isolate execution cancelled")]
    Cancelled,
    #[error("{0}")]
    Execution(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeterminismMode {
    /// Standard clock/RNG (used by `codeMode` unless overridden).
    #[default]
    Live,
    /// Workflow determinism traps (`Date()`, `new Date()`, `Date.now()`, `Math.random()` throw).
    WorkflowTraps,
    /// Seeded deterministic clock & xorshift64* PRNG for reproducible script runs.
    Seeded { epoch_ms: i64, rng_seed: u64 },
}

#[derive(Debug, Clone)]
pub struct IsolateLimits {
    pub max_memory_bytes: usize,
    /// Compile-time in-place stack hint (clamped to psychoscript's 512 KiB run-stack budget).
    /// Runtime recursion is bounded by psychoscript's own call-stack and native-stack guards.
    pub max_stack_bytes: usize,
    pub wall_clock_timeout_ms: u64,
    pub max_console_logs: usize,
    pub max_console_line_chars: usize,
    pub freeze_intrinsics: bool,
}

impl Default for IsolateLimits {
    fn default() -> Self {
        Self {
            max_memory_bytes: DEFAULT_ISOLATE_HEAP_LIMIT_BYTES,
            max_stack_bytes: DEFAULT_ISOLATE_MAX_STACK_BYTES,
            wall_clock_timeout_ms: DEFAULT_WALL_CLOCK_TIMEOUT_MS,
            max_console_logs: DEFAULT_MAX_CONSOLE_LOGS,
            max_console_line_chars: DEFAULT_MAX_CONSOLE_LINE_CHARS,
            freeze_intrinsics: true,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct VmEvalOptions {
    pub limits: IsolateLimits,
    pub determinism: DeterminismMode,
    pub cancel_token: Option<CancellationToken>,
}

#[derive(Debug, Clone)]
pub struct VmEvalResult {
    pub value: Value,
    pub logs: Vec<String>,
    pub logs_truncated: bool,
}

#[derive(Debug, Default)]
pub(crate) struct BoundedConsoleBuffer {
    pub lines: Vec<String>,
    pub truncated: bool,
    pub max_lines: usize,
    pub max_line_chars: usize,
}

impl BoundedConsoleBuffer {
    pub fn new(max_lines: usize, max_line_chars: usize) -> Self {
        Self {
            lines: Vec::new(),
            truncated: false,
            max_lines,
            max_line_chars,
        }
    }

    pub fn push(&mut self, level: &str, message: &str) {
        if self.lines.len() >= self.max_lines {
            self.truncated = true;
            return;
        }
        let clipped: String = message.chars().take(self.max_line_chars).collect();
        if level == "log" {
            self.lines.push(clipped);
        } else {
            self.lines.push(format!("[{level}] {clipped}"));
        }
    }
}

/// Deterministic xorshift64* PRNG matching the prior BigInt implementation bit-for-bit.
struct Xorshift64Star(Mutex<u64>);

impl Xorshift64Star {
    fn new(seed: u64) -> Self {
        let safe_seed = if seed == 0 {
            0x9E37_79B9_7F4A_7C15_u64
        } else {
            seed
        };
        Self(Mutex::new(safe_seed))
    }

    fn next_u64(&self) -> u64 {
        let mut state = self.0.lock();
        let mut x = *state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        *state = x;
        x.wrapping_mul(2_685_821_657_736_338_717)
    }
}

impl RandomProvider for Xorshift64Star {
    fn fill_bytes(&self, out: &mut [u8]) -> Result<(), String> {
        for chunk in out.chunks_mut(8) {
            let bytes = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
        Ok(())
    }

    fn next_f64(&self) -> Result<f64, String> {
        let top53 = self.next_u64() >> 11;
        Ok((top53 as f64) / 9_007_199_254_740_992.0)
    }
}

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

fn console_namespace(console: &Arc<Mutex<BoundedConsoleBuffer>>) -> HostValue {
    HostValue::object(["log", "info", "warn", "error", "debug"].map(|level| {
        let console = Arc::clone(console);
        let logger = HostFunction::new(move |args: Vec<HostValue>, _call: &Call| {
            let line = args
                .iter()
                .map(format_console_arg)
                .collect::<Vec<_>>()
                .join(" ");
            console.lock().push(level, &line);
            HostValue::Undefined
        })
        .named(level);
        (level, HostValue::from(logger))
    }))
}

/// Returns JS that defines a null-prototype `globalThis` object (`const __cw_gt`) populated solely
/// with the allowlisted built-ins present in psychoscript, and optionally freezes JS intrinsics.
pub(crate) fn realm_seal_js(freeze_intrinsics: bool) -> &'static str {
    if freeze_intrinsics {
        REALM_SEAL_FROZEN_JS
    } else {
        REALM_SEAL_UNFROZEN_JS
    }
}

const REALM_SEAL_UNFROZEN_JS: &str = r#"
const __cw_gt = Object.create(null);
(() => {
  const define = Object.defineProperty;
  const add = (name, value, writable, configurable) => {
    define(__cw_gt, name, { value, writable, enumerable: false, configurable });
  };
  define(__cw_gt, "globalThis", {
    get() { return __cw_gt; },
    enumerable: false,
    configurable: true,
  });
  add("undefined", undefined, false, false);
  add("NaN", NaN, false, false);
  add("Infinity", Infinity, false, false);
  const builtins = {
    isNaN, isFinite, parseInt, parseFloat,
    decodeURI, decodeURIComponent, encodeURI, encodeURIComponent,
    Object, Function, Array, String, Boolean, Number, Math, Date, RegExp,
    Error, EvalError, RangeError, SyntaxError, ReferenceError, TypeError,
    URIError, AggregateError, JSON, Promise, Map, Set, WeakMap, WeakSet,
    Symbol, BigInt, Iterator, console, ArrayBuffer, DataView,
    Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array,
    Int32Array, Uint32Array, Float16Array, Float32Array, Float64Array,
    BigInt64Array, BigUint64Array,
  };
  for (const name of Object.keys(builtins)) {
    add(name, builtins[name], true, true);
  }
})();
"#;

const REALM_SEAL_FROZEN_JS: &str = r#"
const __cw_gt = Object.create(null);
(() => {
  const define = Object.defineProperty;
  const add = (name, value, writable, configurable) => {
    define(__cw_gt, name, { value, writable, enumerable: false, configurable });
  };
  define(__cw_gt, "globalThis", {
    get() { return __cw_gt; },
    enumerable: false,
    configurable: true,
  });
  add("undefined", undefined, false, false);
  add("NaN", NaN, false, false);
  add("Infinity", Infinity, false, false);
  const builtins = {
    isNaN, isFinite, parseInt, parseFloat,
    decodeURI, decodeURIComponent, encodeURI, encodeURIComponent,
    Object, Function, Array, String, Boolean, Number, Math, Date, RegExp,
    Error, EvalError, RangeError, SyntaxError, ReferenceError, TypeError,
    URIError, AggregateError, JSON, Promise, Map, Set, WeakMap, WeakSet,
    Symbol, BigInt, Iterator, console, ArrayBuffer, DataView,
    Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array,
    Int32Array, Uint32Array, Float16Array, Float32Array, Float64Array,
    BigInt64Array, BigUint64Array,
  };
  for (const name of Object.keys(builtins)) {
    add(name, builtins[name], true, true);
  }
  const freeze = Object.freeze;
  const targets = [
    Object, Object.prototype,
    Function, Function.prototype,
    Array, Array.prototype,
    String, String.prototype,
    Number, Number.prototype,
    Boolean, Boolean.prototype,
    RegExp, RegExp.prototype,
    Date, Date.prototype,
    Promise, Promise.prototype,
    Map, Map.prototype,
    Set, Set.prototype,
    WeakMap, WeakMap.prototype,
    WeakSet, WeakSet.prototype,
    Error, Error.prototype,
    TypeError, TypeError.prototype,
    RangeError, RangeError.prototype,
    SyntaxError, SyntaxError.prototype,
    ReferenceError, ReferenceError.prototype,
    URIError, URIError.prototype,
    EvalError, EvalError.prototype,
    AggregateError, AggregateError.prototype,
    ArrayBuffer, ArrayBuffer.prototype,
    DataView, DataView.prototype,
    JSON,
    Math,
    console,
  ];
  for (const item of targets) {
    if (item && (typeof item === "object" || typeof item === "function")) {
      try { freeze(item); } catch {}
    }
  }
})();
"#;

pub(crate) struct PsychoscriptRunConfig {
    pub thread_name: &'static str,
    pub limits: IsolateLimits,
    pub slice_timeout_ms: Option<u64>,
    pub determinism: DeterminismMode,
    pub cancel_token: Option<CancellationToken>,
    /// Installs [`KEEPALIVE_GLOBAL`]; required for `slice_timeout_ms` to hold inside one long
    /// built-in call (see [`ComputeWatchdog`]).
    pub keepalive_pending_promises: bool,
}

pub(crate) struct PsychoscriptRunOutput {
    pub outcome: Outcome,
    pub logs: Vec<String>,
    pub logs_truncated: bool,
}

pub(crate) fn compute_limits(
    limits: &IsolateLimits,
    slice_timeout_ms: Option<u64>,
    source_len: usize,
) -> (Limits, u64, Option<u64>) {
    let timeout_ms = limits.wall_clock_timeout_ms.max(1);
    let slice_ms = slice_timeout_ms
        .map(|ms| ms.max(1))
        .filter(|&ms| ms < timeout_ms);
    let max_heap_bytes = (limits.max_memory_bytes > 0).then_some(limits.max_memory_bytes as u64);
    let ps_limits = Limits {
        timeout_ms: Some(timeout_ms),
        slice_ms,
        max_heap_bytes,
        max_value_depth: Some(MAX_VALUE_DEPTH_LIMIT),
        max_source_bytes: Some(source_len.max(DEFAULT_MAX_SOURCE_BYTES).max(1)),
        ..Limits::default()
    };
    (ps_limits, timeout_ms, slice_ms)
}

pub(crate) fn map_diagnostic(
    diagnostic: &Diagnostic,
    timeout_ms: u64,
    slice_timeout_ms: Option<u64>,
    max_memory_bytes: usize,
) -> VmError {
    let message = diagnostic.message_lossy();
    match diagnostic.kind {
        DiagnosticKind::SliceExceeded => VmError::TimedOut {
            timeout_ms: slice_timeout_ms.unwrap_or(timeout_ms),
        },
        DiagnosticKind::TimeoutExceeded => VmError::TimedOut { timeout_ms },
        DiagnosticKind::MemoryLimitExceeded => VmError::OutOfMemory {
            limit_bytes: max_memory_bytes,
            detail: message,
        },
        _ => VmError::Execution(message),
    }
}

pub(crate) fn parse_json_envelope(
    outcome: &Outcome,
    timeout_ms: u64,
    slice_timeout_ms: Option<u64>,
    max_memory_bytes: usize,
    error_prefix: &str,
) -> Result<Value, VmError> {
    let value = outcome
        .json()
        .map_err(|d| map_diagnostic(&d, timeout_ms, slice_timeout_ms, max_memory_bytes))?;
    let payload = value
        .as_str()
        .ok_or_else(|| VmError::Execution(format!("{error_prefix}: expected JSON string")))?;
    serde_json::from_str::<Value>(payload)
        .map_err(|e| VmError::Execution(format!("{error_prefix}: {e}")))
}

type RunResult = Result<Outcome, Interrupted>;
type ThreadRunResult = Result<Option<RunResult>, String>;

/// Executes a JavaScript program on a fresh psychoscript VM running on a dedicated detached
/// `std::thread`, guarded by a wall-clock timeout and optional cancellation token.
///
/// Matches `code_mode.rs`: psychoscript checks its clock between VM steps, so a detached OS thread
/// (with [`ComputeWatchdog`] for the compute limit) ensures deadline/cancellation return promptly
/// without blocking Tokio runtime shutdown if a run stalls near its heap cap. On normal completion the runtime (and every host-global capture) is
/// dropped before the result is sent back over the oneshot channel.
pub(crate) async fn run_psychoscript<F>(
    program: String,
    config: PsychoscriptRunConfig,
    extra_globals: F,
) -> Result<PsychoscriptRunOutput, VmError>
where
    F: Fn() -> Vec<(&'static str, HostValue)> + Send + Sync + 'static,
{
    if config
        .cancel_token
        .as_ref()
        .is_some_and(CancellationToken::is_cancelled)
    {
        return Err(VmError::Cancelled);
    }

    let (ps_limits, timeout_ms, slice_ms) =
        compute_limits(&config.limits, config.slice_timeout_ms, program.len());
    let console = Arc::new(Mutex::new(BoundedConsoleBuffer::new(
        config.limits.max_console_logs,
        config.limits.max_console_line_chars,
    )));
    let console_for_rt = Arc::clone(&console);
    let max_stack_bytes = config.limits.max_stack_bytes;
    let determinism = config.determinism;
    let keepalive = config.keepalive_pending_promises;
    let watchdog = slice_ms.filter(|_| keepalive).map(ComputeWatchdog::new);
    let keepalive_watchdog = watchdog.clone();
    let cancel_token = config.cancel_token;
    let thread_name = config.thread_name;

    let (abort, aborted) = oneshot::channel::<()>();
    let (finished_tx, finished_rx) = oneshot::channel::<ThreadRunResult>();
    let spawned = std::thread::Builder::new()
        .name(thread_name.to_owned())
        .spawn(move || {
            let finished = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let local = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| format!("failed building isolate runtime: {e}"))?;
                let res = local.block_on(async move {
                    let mut runtime = Runtime::make()
                        .globals(move |_run| {
                            let mut entries: Vec<(&'static str, HostValue)> =
                                Vec::with_capacity(STRIPPED_GLOBALS.len() + 3);
                            for &name in STRIPPED_GLOBALS {
                                entries.push((name, HostValue::Undefined));
                            }
                            entries.push(("console", console_namespace(&console_for_rt)));
                            if keepalive {
                                let armed = Arc::new(AtomicBool::new(false));
                                let watchdog = keepalive_watchdog.clone();
                                let keep_fn = HostFunction::new_async(move |_args, _call| {
                                    let first = !armed.swap(true, Ordering::SeqCst);
                                    let watchdog = watchdog.clone();
                                    async move {
                                        if !first {
                                            return Ok(HostValue::Undefined);
                                        }
                                        let forever = std::future::pending::<HostResult>();
                                        match watchdog {
                                            Some(watchdog) => watchdog.watch(forever).await,
                                            None => forever.await,
                                        }
                                    }
                                })
                                .named(KEEPALIVE_GLOBAL);
                                entries.push((KEEPALIVE_GLOBAL, HostValue::from(keep_fn)));
                            }
                            entries.extend(extra_globals());
                            entries
                        })
                        .limits(ps_limits)
                        .translate(Translate {
                            functions: TranslateFunctions::Drop,
                            promises: TranslatePromises::Await,
                        });
                    if max_stack_bytes > 0 {
                        runtime = runtime.compile_stack_bytes(
                            max_stack_bytes.min(MAX_IN_PLACE_COMPILE_STACK_BYTES),
                        );
                    }
                    runtime = match determinism {
                        DeterminismMode::Live => runtime,
                        DeterminismMode::WorkflowTraps => runtime
                            .clock(DisabledClock::new(WORKFLOW_CLOCK_DENY_MESSAGE))
                            .random(DisabledRandom::new(WORKFLOW_RANDOM_DENY_MESSAGE)),
                        DeterminismMode::Seeded { epoch_ms, rng_seed } => runtime
                            .clock(FixedClock::utc(epoch_ms as f64))
                            .random(Xorshift64Star::new(rng_seed)),
                    };
                    let program_options = ProgramOptions::new();
                    tokio::select! {
                        outcome = runtime.execute_async(program.as_str(), &program_options) => Ok(Some(outcome)),
                        _ = aborted => Ok(None),
                    }
                });
                drop(local);
                res
            }))
            .unwrap_or_else(|_| Err("isolate thread panicked".to_owned()));
            let _ = finished_tx.send(finished);
        });
    if let Err(e) = spawned {
        return Err(VmError::Execution(format!(
            "failed starting isolate thread: {e}"
        )));
    }

    let cancelled = async {
        match &cancel_token {
            Some(tok) => tok.cancelled().await,
            None => std::future::pending::<()>().await,
        }
    };
    let stuck = async {
        match &watchdog {
            Some(watchdog) => watchdog.expired().await,
            None => std::future::pending().await,
        }
    };
    let outcome = tokio::select! {
        finished = finished_rx => match finished {
            Ok(Ok(Some(Ok(outcome)))) => outcome,
            Ok(Ok(Some(Err(_interrupted)))) => {
                drop(abort);
                if cancel_token.as_ref().is_some_and(CancellationToken::is_cancelled) {
                    return Err(VmError::Cancelled);
                }
                return Err(VmError::Execution("isolate execution was interrupted".to_owned()));
            }
            Ok(Ok(None)) => {
                drop(abort);
                return Err(VmError::Cancelled);
            }
            Ok(Err(message)) => {
                drop(abort);
                return Err(VmError::Execution(message));
            }
            Err(_) => {
                drop(abort);
                return Err(VmError::Execution("isolate thread ended without a result".to_owned()));
            }
        },
        () = cancelled => {
            drop(abort);
            return Err(VmError::Cancelled);
        }
        () = tokio::time::sleep(Duration::from_millis(timeout_ms)) => {
            drop(abort);
            return Err(VmError::TimedOut { timeout_ms });
        }
        () = stuck => {
            drop(abort);
            return Err(VmError::TimedOut { timeout_ms: slice_ms.unwrap_or(timeout_ms) });
        }
    };
    drop(abort);

    let (logs, logs_truncated) = {
        let guard = console.lock();
        (guard.lines.clone(), guard.truncated)
    };
    Ok(PsychoscriptRunOutput {
        outcome,
        logs,
        logs_truncated,
    })
}

const ISOLATED_EVAL_PREFIX: &str = r#"
const __cw_stringify = JSON.stringify;
const __cw_Error = Error;
const __cw_load = ((globalThis) => {
  const __cowork_keepalive = undefined;
  const __cw_keep = undefined;
  const __cw_gt = undefined;
  const __cw_stringify = undefined;
  const __cw_Error = undefined;
  const __cw_load = undefined;
  const __cw_ns = undefined;
  const __cw_def = undefined;
  const __cw_out = undefined;
  const __cw_serialized = undefined;
"#;

const ISOLATED_EVAL_SUFFIX: &str = r#";
})(__cw_gt);
const __cw_ns = await __cw_load();
const __cw_def = __cw_ns.default;
const __cw_out = typeof __cw_def === "function" ? await __cw_def() : __cw_def;
const __cw_serialized = __cw_stringify(__cw_out === undefined ? null : __cw_out);
if (typeof __cw_serialized !== "string") {
  throw new __cw_Error("return value must be JSON data");
}
return __cw_serialized;
"#;

/// Evaluates an isolated TypeScript/JavaScript ES module exporting `default` (function or value)
/// inside a fresh psychoscript runtime on a dedicated OS thread.
pub async fn eval_isolated_module(
    source: &str,
    options: VmEvalOptions,
) -> Result<VmEvalResult, VmError> {
    let transpiled = strip_typescript(source, "isolated.ts").map_err(|issues| {
        VmError::Execution(
            issues
                .into_iter()
                .map(|i| format!("{}: {}", i.path, i.message))
                .collect::<Vec<_>>()
                .join("; "),
        )
    })?;
    let module_fn_js = lower_es_module_to_function(&transpiled, ISOLATED_IMPORT_DENY_MESSAGE)
        .map_err(VmError::Execution)?;

    let seal = realm_seal_js(options.limits.freeze_intrinsics);
    let mut program = String::with_capacity(
        seal.len()
            + ISOLATED_EVAL_PREFIX.len()
            + module_fn_js.len()
            + ISOLATED_EVAL_SUFFIX.len()
            + 96,
    );
    program.push_str("\"use strict\";\nconst __cw_keep = ");
    program.push_str(KEEPALIVE_GLOBAL);
    program.push_str("();\n");
    program.push_str(seal);
    program.push_str(ISOLATED_EVAL_PREFIX);
    program.push_str(&module_fn_js);
    program.push_str("\n  return ");
    program.push_str(MODULE_ENTRY_FUNCTION);
    program.push_str(ISOLATED_EVAL_SUFFIX);

    let timeout_ms = options.limits.wall_clock_timeout_ms.max(1);
    let max_memory_bytes = options.limits.max_memory_bytes;
    let output = run_psychoscript(
        program,
        PsychoscriptRunConfig {
            thread_name: "cowork-isolate",
            limits: options.limits,
            slice_timeout_ms: None,
            determinism: options.determinism,
            cancel_token: options.cancel_token,
            keepalive_pending_promises: true,
        },
        Vec::new,
    )
    .await?;

    let value = parse_json_envelope(
        &output.outcome,
        timeout_ms,
        None,
        max_memory_bytes,
        "invalid JSON return value",
    )?;
    Ok(VmEvalResult {
        value,
        logs: output.logs,
        logs_truncated: output.logs_truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_child::ran_in_child;

    async fn run_with_compute_limit(body: &str) -> Result<Value, VmError> {
        let output = run_psychoscript(
            format!("const keep = {KEEPALIVE_GLOBAL}();\n{body}"),
            PsychoscriptRunConfig {
                thread_name: "cowork-watchdog-test",
                limits: IsolateLimits {
                    wall_clock_timeout_ms: 60_000,
                    ..IsolateLimits::default()
                },
                slice_timeout_ms: Some(500),
                determinism: DeterminismMode::Live,
                cancel_token: None,
                keepalive_pending_promises: true,
            },
            || {
                let agent = HostFunction::new_async(|_args, _call| async {
                    tokio::time::sleep(Duration::from_millis(1_200)).await;
                    Ok(HostValue::Bool(true))
                });
                vec![("agent", HostValue::from(agent))]
            },
        )
        .await?;
        output
            .outcome
            .json()
            .map_err(|d| map_diagnostic(&d, 60_000, Some(500), 0))
    }

    #[tokio::test]
    async fn compute_limit_stops_a_backtracking_regex_but_not_host_waits() {
        if ran_in_child("realm::tests::compute_limit_stops_a_backtracking_regex_but_not_host_waits")
        {
            return;
        }
        // Two waits, each longer than the limit, with compute in between.
        let waited = run_with_compute_limit(
            "await agent(); for (let i = 0; i < 1e4; i++) {} return await agent();",
        )
        .await;
        assert_eq!(waited.expect("waits do not count"), Value::Bool(true));

        let started = Instant::now();
        let stuck = run_with_compute_limit(
            r#"await agent(); return /^(a+)+$/.test("a".repeat(64) + "b");"#,
        )
        .await;
        assert!(
            matches!(stuck, Err(VmError::TimedOut { timeout_ms: 500 })),
            "{stuck:?}"
        );
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(1_700), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    }

    #[test]
    fn compute_limits_clamps_zero_and_slice() {
        let limits = IsolateLimits {
            max_memory_bytes: 0,
            wall_clock_timeout_ms: 0,
            ..IsolateLimits::default()
        };
        let (ps, timeout_ms, slice_ms) = compute_limits(&limits, Some(5_000), 10);
        assert_eq!(timeout_ms, 1);
        assert_eq!(ps.timeout_ms, Some(1));
        assert_eq!(slice_ms, None);
        assert_eq!(ps.slice_ms, None);
        assert_eq!(ps.max_heap_bytes, None);

        let long = IsolateLimits {
            max_memory_bytes: 8 * 1024 * 1024,
            wall_clock_timeout_ms: 60_000,
            ..IsolateLimits::default()
        };
        let (ps, timeout_ms, slice_ms) =
            compute_limits(&long, Some(DEFAULT_WALL_CLOCK_TIMEOUT_MS), 300_000);
        assert_eq!(timeout_ms, 60_000);
        assert_eq!(slice_ms, Some(DEFAULT_WALL_CLOCK_TIMEOUT_MS));
        assert_eq!(ps.slice_ms, Some(DEFAULT_WALL_CLOCK_TIMEOUT_MS));
        assert_eq!(ps.max_heap_bytes, Some(8 * 1024 * 1024));
        assert_eq!(ps.max_source_bytes, Some(300_000));
    }

    #[test]
    fn xorshift64_star_is_deterministic_and_handles_zero_seed() {
        let a = Xorshift64Star::new(0);
        let b = Xorshift64Star::new(0x9E37_79B9_7F4A_7C15);
        for _ in 0..4 {
            let va = a.next_f64().unwrap();
            let vb = b.next_f64().unwrap();
            assert_eq!(va.to_bits(), vb.to_bits());
            assert!((0.0..1.0).contains(&va));
        }
    }
}
