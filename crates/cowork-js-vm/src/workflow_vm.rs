use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use psychoscript::{Call, HostFunction, HostValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::realm::{
    DEFAULT_WALL_CLOCK_TIMEOUT_MS, DeterminismMode, IsolateLimits, KEEPALIVE_GLOBAL,
    PsychoscriptRunConfig, VmError, parse_json_envelope, realm_seal_js, run_psychoscript,
};
use crate::sync::Mutex;
use crate::transpile::{
    CompileIssue, MODULE_ENTRY_FUNCTION, WorkflowCompileResult, compile_workflow_source,
    prepare_workflow_module_js,
};
use crate::{DEFAULT_ISOLATE_HEAP_LIMIT_BYTES, DEFAULT_ISOLATE_MAX_STACK_BYTES};

pub const DEFAULT_INSPECTION_TIMEOUT_MS: u64 = 2_000;
pub const WORKFLOW_MAX_AGENTS_PER_RUN: usize = 1_000;
const WORKFLOW_BRIDGE_CHANNEL_CAPACITY: usize = 1_024;
const MAX_WORKFLOW_LOG_CHARS: usize = 2_000;
const MAX_WORKFLOW_LOG_BYTES: usize = 8 * 1024;
const MAX_WORKFLOW_PHASE_CHARS: usize = 200;
const MAX_WORKFLOW_PHASE_BYTES: usize = 1024;
const MAX_WORKFLOW_LOG_EVENTS: usize = 500;
const MAX_WORKFLOW_PHASE_EVENTS: usize = 500;
const MAX_WORKFLOW_EVENT_TOTAL_BYTES: usize = 1024 * 1024;

/// One-shot host global returning `{ meta, phase, log, agent }` to the workflow harness once; any
/// subsequent invocation returns `undefined`, and user module code shadows the name.
const WORKFLOW_BOOTSTRAP_GLOBAL: &str = "__cowork_wf_bootstrap";

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn clip_event_string(raw: &str, max_chars: usize, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in raw.chars().take(max_chars) {
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

fn try_reserve_budget(counter: &AtomicUsize, amount: usize, limit: usize) -> bool {
    let mut current = counter.load(Ordering::SeqCst);
    loop {
        let Some(next) = current.checked_add(amount).filter(|&n| n <= limit) else {
            return false;
        };
        match counter.compare_exchange_weak(current, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(observed) => current = observed,
        }
    }
}

fn arg_string(args: &[HostValue], index: usize) -> String {
    match args.get(index) {
        Some(HostValue::String(text)) => text.to_string_lossy().into_owned(),
        _ => String::new(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowMeta {
    pub name: String,
    pub description: String,
    pub phases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedWorkflow {
    pub js: String,
    pub source_hash: String,
    pub meta: WorkflowMeta,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowAgentBridgeReply {
    pub ok: bool,
    pub value: Option<Value>,
    pub message: Option<String>,
    pub spent_usd: f64,
    pub fatal: bool,
}

#[async_trait]
pub trait WorkflowVmBridge: Send + Sync {
    async fn on_meta(&self, meta: WorkflowMeta) -> Result<(), String>;
    async fn on_phase(&self, title: String) -> Result<(), String>;
    async fn on_log(&self, message: String);
    async fn run_agent(
        &self,
        raw_payload: String,
        cancel: CancellationToken,
    ) -> WorkflowAgentBridgeReply;
}

pub fn validate_workflow_meta_value(raw: &Value) -> Result<WorkflowMeta, Vec<CompileIssue>> {
    let Some(obj) = raw.as_object() else {
        return Err(vec![CompileIssue {
            path: "exports.meta".to_owned(),
            message: "expected meta to be an object".to_owned(),
        }]);
    };

    let mut issues = Vec::new();
    for key in obj.keys() {
        if !matches!(key.as_str(), "name" | "description" | "phases") {
            issues.push(CompileIssue {
                path: format!("exports.meta.{key}"),
                message: format!("unrecognized key \"{key}\" in meta"),
            });
        }
    }

    let name = match obj.get("name").and_then(Value::as_str).map(str::trim) {
        Some(s) if !s.is_empty() && s.chars().count() <= 80 => s.to_owned(),
        Some("") => {
            issues.push(CompileIssue {
                path: "exports.meta.name".to_owned(),
                message: "meta.name must not be empty".to_owned(),
            });
            String::new()
        }
        Some(_) => {
            issues.push(CompileIssue {
                path: "exports.meta.name".to_owned(),
                message: "meta.name must be at most 80 characters".to_owned(),
            });
            String::new()
        }
        None => {
            issues.push(CompileIssue {
                path: "exports.meta.name".to_owned(),
                message: "meta.name is required and must be a string".to_owned(),
            });
            String::new()
        }
    };

    let description = match obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
    {
        Some(s) if !s.is_empty() && s.chars().count() <= 500 => s.to_owned(),
        Some("") => {
            issues.push(CompileIssue {
                path: "exports.meta.description".to_owned(),
                message: "meta.description must not be empty".to_owned(),
            });
            String::new()
        }
        Some(_) => {
            issues.push(CompileIssue {
                path: "exports.meta.description".to_owned(),
                message: "meta.description must be at most 500 characters".to_owned(),
            });
            String::new()
        }
        None => {
            issues.push(CompileIssue {
                path: "exports.meta.description".to_owned(),
                message: "meta.description is required and must be a string".to_owned(),
            });
            String::new()
        }
    };

    let mut phases = Vec::new();
    match obj.get("phases").and_then(Value::as_array) {
        Some(arr) if !arr.is_empty() && arr.len() <= 32 => {
            for (idx, item) in arr.iter().enumerate() {
                match item.as_str().map(str::trim) {
                    Some(p) if !p.is_empty() => phases.push(p.to_owned()),
                    _ => issues.push(CompileIssue {
                        path: format!("exports.meta.phases.{idx}"),
                        message: "each phase must be a non-empty string".to_owned(),
                    }),
                }
            }
        }
        Some(arr) if arr.is_empty() => {
            issues.push(CompileIssue {
                path: "exports.meta.phases".to_owned(),
                message: "meta.phases must contain at least 1 phase".to_owned(),
            });
        }
        Some(_) => {
            issues.push(CompileIssue {
                path: "exports.meta.phases".to_owned(),
                message: "meta.phases must contain at most 32 phases".to_owned(),
            });
        }
        None => {
            issues.push(CompileIssue {
                path: "exports.meta.phases".to_owned(),
                message: "meta.phases is required and must be an array of strings".to_owned(),
            });
        }
    }

    if issues.is_empty() {
        Ok(WorkflowMeta {
            name,
            description,
            phases,
        })
    } else {
        Err(issues)
    }
}

const INSPECT_PREFIX: &str = r#"
const __cw_stringify = JSON.stringify;
const __cw_parse = JSON.parse;
const __cw_load = ((globalThis) => {
  const __cowork_keepalive = undefined;
  const __cw_keep = undefined;
  const __cw_gt = undefined;
  const __cw_stringify = undefined;
  const __cw_parse = undefined;
  const __cw_load = undefined;
  const __cw_ns = undefined;
  const __cw_meta = undefined;
"#;

const INSPECT_SUFFIX: &str = r#";
})(__cw_gt);
const __cw_ns = await __cw_load();
const __cw_meta = __cw_ns.meta === undefined ? null : __cw_ns.meta;
return __cw_stringify({
  meta: __cw_parse(__cw_stringify(__cw_meta)),
  hasDefault: typeof __cw_ns.default === "function",
});
"#;

/// Compiles and evaluates top-level `meta` + `default` export inside a sandboxed psychoscript
/// isolate with a strict wall-clock timeout (default `2_000`ms) and zero host capabilities.
pub async fn inspect_workflow_source(
    source: &str,
    timeout_ms: u64,
) -> Result<InspectedWorkflow, Vec<CompileIssue>> {
    let (js, source_hash) = match compile_workflow_source(source) {
        WorkflowCompileResult::Ok { js, source_hash } => (js, source_hash),
        WorkflowCompileResult::Err { issues } => return Err(issues),
    };

    let effective_timeout = timeout_ms.max(1);
    let limits = IsolateLimits {
        max_memory_bytes: DEFAULT_ISOLATE_HEAP_LIMIT_BYTES,
        max_stack_bytes: DEFAULT_ISOLATE_MAX_STACK_BYTES,
        wall_clock_timeout_ms: effective_timeout,
        freeze_intrinsics: true,
        ..IsolateLimits::default()
    };

    let seal = realm_seal_js(limits.freeze_intrinsics);
    let mut program = String::with_capacity(
        seal.len() + INSPECT_PREFIX.len() + js.len() + INSPECT_SUFFIX.len() + 96,
    );
    program.push_str("\"use strict\";\nconst __cw_keep = ");
    program.push_str(KEEPALIVE_GLOBAL);
    program.push_str("();\n");
    program.push_str(seal);
    program.push_str(INSPECT_PREFIX);
    program.push_str(&js);
    program.push_str("\n  return ");
    program.push_str(MODULE_ENTRY_FUNCTION);
    program.push_str(INSPECT_SUFFIX);

    let max_memory_bytes = limits.max_memory_bytes;
    let eval_res = run_psychoscript(
        program,
        PsychoscriptRunConfig {
            thread_name: "cowork-wf-inspect",
            limits,
            slice_timeout_ms: None,
            determinism: DeterminismMode::WorkflowTraps,
            cancel_token: None,
            keepalive_pending_promises: true,
        },
        Vec::new,
    )
    .await
    .and_then(|output| {
        parse_json_envelope(
            &output.outcome,
            effective_timeout,
            None,
            max_memory_bytes,
            "invalid metadata payload",
        )
    });

    let parsed = match eval_res {
        Ok(val) => val,
        Err(VmError::TimedOut { .. }) => {
            return Err(vec![CompileIssue {
                path: "script".to_owned(),
                message: format!("workflow metadata inspection exceeded {effective_timeout}ms"),
            }]);
        }
        Err(other) => {
            return Err(vec![CompileIssue {
                path: "script".to_owned(),
                message: other.to_string(),
            }]);
        }
    };

    if parsed.get("hasDefault").and_then(Value::as_bool) != Some(true) {
        return Err(vec![CompileIssue {
            path: "exports.default".to_owned(),
            message: "the default export must be a function".to_owned(),
        }]);
    }

    let meta = validate_workflow_meta_value(parsed.get("meta").unwrap_or(&Value::Null))?;
    Ok(InspectedWorkflow {
        js,
        source_hash,
        meta,
    })
}

enum WorkflowBridgeCommand {
    Meta {
        meta_json: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Phase {
        title: String,
    },
    Log {
        message: String,
    },
    Agent {
        payload: String,
        reply: oneshot::Sender<String>,
    },
}

#[derive(Debug, Clone)]
pub struct WorkflowVmRunOptions {
    pub js: String,
    pub args_json: String,
    pub budget_total: Option<f64>,
    pub run_timeout_ms: u64,
    pub max_memory_bytes: usize,
    pub cancel_token: Option<CancellationToken>,
}

const WORKFLOW_RUN_PREFIX: &str = r#"
let parallel;
let pipeline;
let compact;
let judge;
const __cw_load = ((globalThis) => {
  const __cowork_keepalive = undefined;
  const __cowork_wf_bootstrap = undefined;
  const __cw_keep = undefined;
  const __cw_gt = undefined;
  const __cw_raw = undefined;
  const __cw_load = undefined;
"#;

const WORKFLOW_RUN_MID_1: &str = r#";
})(__cw_gt);
return await (async () => {
  const rawMeta = __cw_raw.meta;
  const rawPhase = __cw_raw.phase;
  const rawLog = __cw_raw.log;
  const rawAgent = __cw_raw.agent;
  const gt = __cw_gt;

  const stringify = JSON.stringify;
  const parse = JSON.parse;
  const freeze = Object.freeze;
  const defineProperty = Object.defineProperty;
  const sliceString = Function.prototype.call.bind(String.prototype.slice);
  const RealmError = Error;
  const then = Function.prototype.call.bind(Promise.prototype.then);
  const activeRpcs = new Set();

  const drainRpcs = async () => {
    for (;;) {
      await Promise.resolve();
      const active = Array.from(activeRpcs);
      if (active.length === 0) {
        await Promise.resolve();
        if (activeRpcs.size === 0) return;
        continue;
      }
      await Promise.allSettled(active);
    }
  };

  const budgetTotal = "#;

const WORKFLOW_RUN_MID_2: &str = r#";
  const budgetState = { spent: 0 };

  const wfAgent = async (prompt, opts) => {
    const call = (async () => {
      const raw = await rawAgent(stringify({ prompt, opts: opts || {} }));
      const parsed = parse(raw);
      if (typeof parsed.spent_usd === "number" && parsed.spent_usd > budgetState.spent) {
        budgetState.spent = parsed.spent_usd;
      }
      if (!parsed.ok) {
        const err = new RealmError(parsed.message || "workflow agent failed");
        throw err;
      }
      return parsed.value;
    })();
    activeRpcs.add(call);
    then(call, () => activeRpcs.delete(call), () => activeRpcs.delete(call));
    return await call;
  };

  const wfParallel = async (thunks) => {
    const settled = await Promise.allSettled(Array.from(thunks, (t) => t()));
    const out = [];
    for (const r of settled) out.push(r.status === "fulfilled" ? r.value : null);
    return out;
  };

  const wfPipeline = async (items, ...stages) => {
    const runItem = async (item, index) => {
      let acc = item;
      for (const stage of stages) {
        if (acc === null || acc === undefined) return null;
        acc = await stage(acc, item, index);
      }
      return acc;
    };
    const settled = await Promise.allSettled(Array.from(items, runItem));
    const out = [];
    for (const r of settled) out.push(r.status === "fulfilled" ? r.value : null);
    return out;
  };

  const wfCompact = (items) => Array.from(items).filter((v) => v !== null && v !== undefined);

  const wfJudge = async (candidate, opts) => {
    const n = Math.max(1, Math.min(9, (opts && opts.n) || 3));
    const rubric = (opts && opts.rubric) || "Is this correct?";
    const aggregate = (opts && opts.aggregate) || "majority";
    const agentOpts = Object.assign({}, (opts && opts.agent) || {});
    const schema = {
      type: "object",
      properties: {
        pass: { type: "boolean" },
        score: { type: "number" },
        reason: { type: "string" },
      },
      required: ["pass", "score", "reason"],
      additionalProperties: false,
    };
    const votes = wfCompact(
      await wfParallel(
        Array.from({ length: n }, (_unused, i) => () =>
          wfAgent(
            rubric +
              "\n\nCandidate:\n" +
              (typeof candidate === "string" ? candidate : stringify(candidate, null, 1)) +
              "\n\nJudge independently. You are judge " + (i + 1) + " of " + n + ".",
            Object.assign({}, agentOpts, {
              schema,
              label: (agentOpts.label || "judge") + ":" + (i + 1),
              onError: "null",
            })
          )
        )
      )
    );
    if (votes.length === 0) return { verdict: "fail", score: 0, votes: [] };
    const passes = votes.filter((v) => v && v.pass === true).length;
    const scores = votes.map((v) => (v && typeof v.score === "number" ? v.score : 0));
    const mean = scores.reduce((a, b) => a + b, 0) / scores.length;
    let verdict;
    if (aggregate === "unanimous") verdict = passes === votes.length ? "pass" : "fail";
    else if (aggregate === "worst") verdict = passes === votes.length ? "pass" : "fail";
    else if (aggregate === "meanScore") verdict = mean >= 0.5 ? "pass" : "fail";
    else verdict = passes * 2 > votes.length ? "pass" : "fail";
    const score = aggregate === "worst" ? Math.min.apply(null, scores) : mean;
    return { verdict, score, votes };
  };

  let declaredPhases = [];

  const invokePhase = (label) => {
    const title = String(label);
    rawPhase(title.length > 200 ? sliceString(title, 0, 200) : title);
    if (!declaredPhases.includes(title)) {
      const decl = declaredPhases.length ? declaredPhases.join(", ") : "(none)";
      throw new RealmError('unknown phase "' + title + '"; meta.phases declares: ' + decl);
    }
  };

  const wfWorkflow = async (label, fn) => {
    invokePhase(label);
    return await fn();
  };

  // Phase 1: evaluate the module BEFORE installing parallel/pipeline/compact/judge so top-level
  // `meta` cannot access any host or workflow primitives.
  const ns = await __cw_load();

  // Validate meta and notify the host bridge.
  const metaVal = ns.meta === undefined ? null : ns.meta;
  const metaCopy = parse(stringify(metaVal));
  const ackRaw = await rawMeta(stringify(metaCopy));
  const ack = parse(ackRaw);
  if (!ack.ok) throw new RealmError(ack.message || "invalid workflow meta");
  if (metaCopy && Array.isArray(metaCopy.phases)) {
    declaredPhases = metaCopy.phases.map((p) => String(p));
  }
  if (typeof ns.default !== "function") {
    throw new RealmError("the default export must be a function");
  }

  // Phase 2: expose workflow helpers (both bare and on the sealed globalThis) and invoke default.
  parallel = wfParallel;
  pipeline = wfPipeline;
  compact = wfCompact;
  judge = wfJudge;
  defineProperty(gt, "parallel", { value: wfParallel, configurable: false, writable: false });
  defineProperty(gt, "pipeline", { value: wfPipeline, configurable: false, writable: false });
  defineProperty(gt, "compact", { value: wfCompact, configurable: false, writable: false });
  defineProperty(gt, "judge", { value: wfJudge, configurable: false, writable: false });

  const host = freeze({
    agent: wfAgent,
    parallel: wfParallel,
    pipeline: wfPipeline,
    compact: wfCompact,
    judge: wfJudge,
    workflow: wfWorkflow,
    phase: (title) => invokePhase(title),
    log: (message) => {
      const text = String(message);
      rawLog(text.length > 2000 ? sliceString(text, 0, 2000) : text);
    },
    args: freeze(parse("#;

const WORKFLOW_RUN_SUFFIX: &str = r#")),
    budget: freeze({
      total: budgetTotal,
      spent: () => budgetState.spent,
      remaining: () =>
        budgetTotal === null ? Infinity : Math.max(0, budgetTotal - budgetState.spent),
    }),
  });
  const result = await ns.default(host);
  await drainRpcs();
  const serialized = stringify(result === undefined ? null : result);
  if (typeof serialized !== "string") {
    throw new RealmError("workflow return value must be JSON data");
  }
  return serialized;
})();
"#;

fn build_workflow_program(
    module_fn_js: &str,
    budget_total: Option<f64>,
    args_json: &str,
    freeze_intrinsics: bool,
) -> String {
    let seal = realm_seal_js(freeze_intrinsics);
    let budget_total_js = match budget_total {
        Some(v) if v.is_finite() => v.to_string(),
        _ => "null".to_owned(),
    };
    let args_json_escaped =
        serde_json::to_string(args_json).unwrap_or_else(|_| "\"{}\"".to_owned());

    let mut program = String::with_capacity(
        seal.len()
            + WORKFLOW_RUN_PREFIX.len()
            + module_fn_js.len()
            + WORKFLOW_RUN_MID_1.len()
            + budget_total_js.len()
            + WORKFLOW_RUN_MID_2.len()
            + args_json_escaped.len()
            + WORKFLOW_RUN_SUFFIX.len()
            + 128,
    );
    program.push_str("\"use strict\";\nconst __cw_keep = ");
    program.push_str(KEEPALIVE_GLOBAL);
    program.push_str("();\n");
    program.push_str(seal);
    program.push_str("const __cw_raw = ");
    program.push_str(WORKFLOW_BOOTSTRAP_GLOBAL);
    program.push_str("();\n");
    program.push_str(WORKFLOW_RUN_PREFIX);
    program.push_str(module_fn_js);
    program.push_str("\n  return ");
    program.push_str(MODULE_ENTRY_FUNCTION);
    program.push_str(WORKFLOW_RUN_MID_1);
    program.push_str(&budget_total_js);
    program.push_str(WORKFLOW_RUN_MID_2);
    program.push_str(&args_json_escaped);
    program.push_str(WORKFLOW_RUN_SUFFIX);
    program
}

/// Executes a pre-compiled workflow module inside an isolated psychoscript runtime with
/// `DeterminismMode::WorkflowTraps`, frozen intrinsics, `1_000`-agent ceiling, and async host RPCs.
pub async fn execute_workflow_module(
    opts: WorkflowVmRunOptions,
    bridge: Arc<dyn WorkflowVmBridge>,
) -> Result<Value, VmError> {
    if opts
        .cancel_token
        .as_ref()
        .is_some_and(CancellationToken::is_cancelled)
    {
        return Err(VmError::Cancelled);
    }

    let module_fn_js = prepare_workflow_module_js(&opts.js).map_err(VmError::Execution)?;

    // A child token observes the caller's cancellation without spawning a forwarding task that
    // would otherwise outlive the run whenever the (possibly long-lived) parent never fires.
    let run_cancel = opts
        .cancel_token
        .as_ref()
        .map_or_else(CancellationToken::new, CancellationToken::child_token);
    let _cancel_guard = CancelOnDrop(run_cancel.clone());

    let (cmd_tx, mut cmd_rx) =
        mpsc::channel::<WorkflowBridgeCommand>(WORKFLOW_BRIDGE_CHANNEL_CAPACITY);
    let fatal_host_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let fatal_for_host = Arc::clone(&fatal_host_error);
    let cancel_for_host = run_cancel.clone();

    let host_dispatcher = tokio::spawn(async move {
        let mut inflight = Vec::new();
        loop {
            let cmd = tokio::select! {
                biased;
                () = cancel_for_host.cancelled() => break,
                cmd = cmd_rx.recv() => match cmd {
                    Some(cmd) => cmd,
                    None => break,
                },
            };
            match cmd {
                WorkflowBridgeCommand::Meta { meta_json, reply } => {
                    let res = match serde_json::from_str::<Value>(&meta_json) {
                        Ok(val) => match validate_workflow_meta_value(&val) {
                            Ok(meta) => bridge.on_meta(meta).await,
                            Err(issues) => Err(format!(
                                "meta is invalid: {}",
                                issues
                                    .into_iter()
                                    .map(|i| format!("{}: {}", i.path, i.message))
                                    .collect::<Vec<_>>()
                                    .join("; ")
                            )),
                        },
                        Err(e) => Err(format!("meta is invalid: {e}")),
                    };
                    let _ = reply.send(res);
                }
                WorkflowBridgeCommand::Phase { title } => {
                    let clipped: String = title.chars().take(200).collect();
                    let res = bridge.on_phase(clipped).await;
                    if let Err(msg) = res {
                        *fatal_for_host.lock() = Some(msg);
                        cancel_for_host.cancel();
                    }
                }
                WorkflowBridgeCommand::Log { message } => {
                    let clipped: String = message.chars().take(2_000).collect();
                    bridge.on_log(clipped).await;
                }
                WorkflowBridgeCommand::Agent { payload, reply } => {
                    let bridge_ref = Arc::clone(&bridge);
                    let child_cancel = cancel_for_host.child_token();
                    let fatal_slot = Arc::clone(&fatal_for_host);
                    let root_cancel = cancel_for_host.clone();
                    let task = tokio::spawn(async move {
                        let out = bridge_ref.run_agent(payload, child_cancel).await;
                        if out.fatal {
                            let msg = out
                                .message
                                .clone()
                                .unwrap_or_else(|| "workflow fatal error".to_owned());
                            *fatal_slot.lock() = Some(msg);
                            root_cancel.cancel();
                        }
                        let serialized = serde_json::to_string(&out).unwrap_or_else(|_| {
                            "{\"ok\":false,\"value\":null,\"message\":\"failed serializing agent result\",\"spent_usd\":0.0,\"fatal\":false}".to_owned()
                        });
                        let _ = reply.send(serialized);
                    });
                    inflight.push(task);
                }
            }
        }
        drop(cmd_rx);
        for t in inflight {
            let _ = t.await;
        }
    });

    let timeout_ms = opts.run_timeout_ms.max(1);
    let slice_timeout_ms = timeout_ms.min(DEFAULT_WALL_CLOCK_TIMEOUT_MS);
    let max_memory_bytes = opts.max_memory_bytes.max(4 * 1024 * 1024);
    let program = build_workflow_program(&module_fn_js, opts.budget_total, &opts.args_json, true);

    let cancel_for_vm = run_cancel.clone();
    let agent_ceiling_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let ceiling_for_vm = Arc::clone(&agent_ceiling_error);
    let bootstrap_claimed = Arc::new(AtomicBool::new(false));

    let vm_outcome = run_psychoscript(
        program,
        PsychoscriptRunConfig {
            thread_name: "cowork-workflow",
            limits: IsolateLimits {
                max_memory_bytes,
                max_stack_bytes: DEFAULT_ISOLATE_MAX_STACK_BYTES,
                wall_clock_timeout_ms: timeout_ms,
                freeze_intrinsics: true,
                ..IsolateLimits::default()
            },
            slice_timeout_ms: Some(slice_timeout_ms),
            determinism: DeterminismMode::WorkflowTraps,
            cancel_token: Some(run_cancel.clone()),
            keepalive_pending_promises: true,
        },
        move || {
            let claimed = Arc::clone(&bootstrap_claimed);
            let cmd_tx = cmd_tx.clone();
            let cancel_for_vm = cancel_for_vm.clone();
            let ceiling_for_vm = Arc::clone(&ceiling_for_vm);
            let bootstrap_fn = HostFunction::new(move |_args: Vec<HostValue>, _call: &Call| {
                if claimed.swap(true, Ordering::SeqCst) {
                    return HostValue::Undefined;
                }

                let tx_meta = cmd_tx.clone();
                let tok_meta = cancel_for_vm.clone();
                let meta_fn = HostFunction::new_async(move |args: Vec<HostValue>, _call: Call| {
                    let tx_meta = tx_meta.clone();
                    let tok = tok_meta.clone();
                    let meta_json = arg_string(&args, 0);
                    async move {
                        let (reply_tx, reply_rx) = oneshot::channel();
                        let send_res = tokio::select! {
                            res = tx_meta.send(WorkflowBridgeCommand::Meta {
                                meta_json,
                                reply: reply_tx,
                            }) => res,
                            () = tok.cancelled() => return Err(HostValue::Interrupt),
                        };
                        if send_res.is_err() {
                            return Ok(HostValue::from(
                                "{\"ok\":false,\"message\":\"workflow host bridge closed\"}"
                                    .to_owned(),
                            ));
                        }
                        let out = tokio::select! {
                            res = reply_rx => match res {
                                Ok(Ok(())) => "{\"ok\":true}".to_owned(),
                                Ok(Err(msg)) => json!({ "ok": false, "message": msg }).to_string(),
                                Err(_) => "{\"ok\":false,\"message\":\"workflow host bridge closed\"}".to_owned(),
                            },
                            () = tok.cancelled() => return Err(HostValue::Interrupt),
                        };
                        Ok(HostValue::from(out))
                    }
                })
                .named("meta")
                .length(1);

                let event_total_bytes = Arc::new(AtomicUsize::new(0));

                let tx_phase = cmd_tx.clone();
                let phase_count = Arc::new(AtomicUsize::new(0));
                let phase_bytes = Arc::clone(&event_total_bytes);
                let phase_fn = HostFunction::new(move |args: Vec<HostValue>, _call: &Call| {
                    let title = arg_string(&args, 0);
                    let clipped = clip_event_string(
                        &title,
                        MAX_WORKFLOW_PHASE_CHARS,
                        MAX_WORKFLOW_PHASE_BYTES,
                    );
                    let byte_cost = clipped.len().max(1);
                    if !try_reserve_budget(&phase_count, 1, MAX_WORKFLOW_PHASE_EVENTS) {
                        return HostValue::Undefined;
                    }
                    if !try_reserve_budget(&phase_bytes, byte_cost, MAX_WORKFLOW_EVENT_TOTAL_BYTES)
                    {
                        return HostValue::Undefined;
                    }
                    let _ = tx_phase.try_send(WorkflowBridgeCommand::Phase { title: clipped });
                    HostValue::Undefined
                })
                .named("phase")
                .length(1);

                let tx_log = cmd_tx.clone();
                let log_count = Arc::new(AtomicUsize::new(0));
                let log_bytes = Arc::clone(&event_total_bytes);
                let log_fn = HostFunction::new(move |args: Vec<HostValue>, _call: &Call| {
                    let message = arg_string(&args, 0);
                    let clipped =
                        clip_event_string(&message, MAX_WORKFLOW_LOG_CHARS, MAX_WORKFLOW_LOG_BYTES);
                    let byte_cost = clipped.len().max(1);
                    if !try_reserve_budget(&log_count, 1, MAX_WORKFLOW_LOG_EVENTS) {
                        return HostValue::Undefined;
                    }
                    if !try_reserve_budget(&log_bytes, byte_cost, MAX_WORKFLOW_EVENT_TOTAL_BYTES) {
                        return HostValue::Undefined;
                    }
                    let _ = tx_log.try_send(WorkflowBridgeCommand::Log { message: clipped });
                    HostValue::Undefined
                })
                .named("log")
                .length(1);

                let tx_agent = cmd_tx.clone();
                let agent_counter = Arc::new(AtomicUsize::new(0));
                let ceiling_slot = Arc::clone(&ceiling_for_vm);
                let cancel_tok = cancel_for_vm.clone();
                let agent_fn = HostFunction::new_async(move |args: Vec<HostValue>, _call: Call| {
                    let tx_agent = tx_agent.clone();
                    let agent_counter = Arc::clone(&agent_counter);
                    let ceiling_slot = Arc::clone(&ceiling_slot);
                    let tok = cancel_tok.clone();
                    let payload = arg_string(&args, 0);
                    async move {
                        if tok.is_cancelled() {
                            return Err(HostValue::Interrupt);
                        }
                        let idx = agent_counter.fetch_add(1, Ordering::SeqCst);
                        if idx >= WORKFLOW_MAX_AGENTS_PER_RUN {
                            let msg = format!(
                                "workflow exceeded the {WORKFLOW_MAX_AGENTS_PER_RUN}-agent ceiling"
                            );
                            *ceiling_slot.lock() = Some(msg);
                            tok.cancel();
                            return Err(HostValue::Interrupt);
                        }
                        let (reply_tx, reply_rx) = oneshot::channel();
                        let send_res = tokio::select! {
                            res = tx_agent.send(WorkflowBridgeCommand::Agent {
                                payload,
                                reply: reply_tx,
                            }) => res,
                            () = tok.cancelled() => return Err(HostValue::Interrupt),
                        };
                        if send_res.is_err() {
                            return Ok(HostValue::from(
                                "{\"ok\":false,\"value\":null,\"message\":\"workflow host bridge closed\",\"spent_usd\":0.0,\"fatal\":true}"
                                    .to_owned(),
                            ));
                        }
                        let out = tokio::select! {
                            res = reply_rx => match res {
                                Ok(s) => s,
                                Err(_) => "{\"ok\":false,\"value\":null,\"message\":\"workflow cancelled\",\"spent_usd\":0.0,\"fatal\":true}".to_owned(),
                            },
                            () = tok.cancelled() => return Err(HostValue::Interrupt),
                        };
                        Ok(HostValue::from(out))
                    }
                })
                .named("agent")
                .length(1);

                HostValue::object([
                    ("meta", HostValue::from(meta_fn)),
                    ("phase", HostValue::from(phase_fn)),
                    ("log", HostValue::from(log_fn)),
                    ("agent", HostValue::from(agent_fn)),
                ])
            })
            .named(WORKFLOW_BOOTSTRAP_GLOBAL);
            vec![(WORKFLOW_BOOTSTRAP_GLOBAL, HostValue::from(bootstrap_fn))]
        },
    )
    .await
    .and_then(|output| {
        parse_json_envelope(
            &output.outcome,
            timeout_ms,
            Some(slice_timeout_ms),
            max_memory_bytes,
            "workflow returned invalid JSON",
        )
    });

    // The dispatcher joins every in-flight agent call before it exits. On any VM failure
    // (timeout, execution error, cancellation) those calls may still be running, so cancel the run
    // token first; otherwise cleanup would wait for each agent's own deadline (or wait on a
    // detached VM thread still holding `cmd_tx`). A successful run has already dropped `cmd_tx`
    // and drained its RPCs inside the isolate, so the dispatcher drains remaining buffered
    // `phase`/`log` events before returning.
    if vm_outcome.is_err() {
        run_cancel.cancel();
    }
    let _ = host_dispatcher.await;

    if let Some(ceiling_msg) = agent_ceiling_error.lock().clone() {
        return Err(VmError::Execution(ceiling_msg));
    }
    if let Some(fatal_msg) = fatal_host_error.lock().clone() {
        return Err(VmError::Execution(fatal_msg));
    }

    vm_outcome
}
