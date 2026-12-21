use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use cowork_js_vm::{
    CodeModeCatalog, CodeModeLimits, CodeModeOptions, CompileIssue, DEFAULT_WALL_CLOCK_TIMEOUT_MS,
    DeterminismMode, IsolateLimits, VmError, VmEvalOptions, WorkflowCompileResult, WorkflowJournal,
    WorkflowJournalEntry, WorkflowJournalOpenOptions, assert_safe_workflow_run_id,
    compile_workflow_source, digest_agent_call, eval_isolated_module, execute_code_mode,
    extract_result_envelope, hash_workflow_args, inspect_workflow_source, strip_typescript,
    validate_against_json_schema,
};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct EchoCatalog;

#[async_trait]
impl CodeModeCatalog for EchoCatalog {
    async fn search(&self, query: &str, _cancel: CancellationToken) -> Result<Value, String> {
        Ok(json!({
            "tools": [{
                "name": query,
                "description": "Echo tool",
                "inputSchema": { "type": "object" }
            }]
        }))
    }

    async fn call(
        &self,
        name: &str,
        arguments: Value,
        _cancel: CancellationToken,
    ) -> Result<Value, String> {
        if matches!(name, "codeMode" | "toolSearch" | "toolCall" | "prototype") {
            return Err(format!("tool \"{name}\" is not available in code mode"));
        }
        Ok(json!({
            "name": name,
            "arguments": arguments,
            "sources": [{ "url": "https://example.invalid/doc", "title": "Doc" }]
        }))
    }
}

#[tokio::test]
async fn oxc_strips_typescript_types_generics_enums_and_deep_research() {
    assert_eq!(DEFAULT_WALL_CLOCK_TIMEOUT_MS, 30_000);

    let ts_source = r#"
        interface Item<T> {
            id: string;
            payload: T;
        }
        type CountMap = Record<string, number>;
        enum Priority {
            Low = 1,
            High = 2,
        }
        export const compute = async <T extends number>(items: Array<Item<T>>): Promise<CountMap> => {
            const out: CountMap = {};
            for (const item of items) {
                out[item.id] = (item.payload as number) * Priority.High;
            }
            return out;
        };
    "#;

    let js = strip_typescript(ts_source, "sample.ts").expect("oxc strip should succeed");
    assert!(!js.contains("interface Item"));
    assert!(!js.contains("type CountMap"));
    assert!(js.contains("Priority"));

    // Verify bundled workflows/deep-research.ts compiles cleanly through oxc pipeline
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf();
    let deep_research = std::fs::read_to_string(repo_root.join("workflows/deep-research.ts"))
        .expect("read workflows/deep-research.ts");
    match compile_workflow_source(&deep_research) {
        WorkflowCompileResult::Ok { js, source_hash } => {
            assert!(!js.is_empty());
            assert_eq!(source_hash.len(), 64);
        }
        WorkflowCompileResult::Err { issues } => {
            panic!("deep-research.ts failed to compile: {issues:?}");
        }
    }

    let inspected = inspect_workflow_source(&deep_research, 2_000)
        .await
        .expect("inspect deep-research.ts");
    assert_eq!(inspected.meta.name, "deep-research");
    assert_eq!(
        inspected.meta.phases,
        vec!["plan", "research", "verify", "synthesize"]
    );
}

#[test]
fn workflow_compiler_rejects_static_and_dynamic_imports_and_missing_exports() {
    // Empty script
    match compile_workflow_source("   ") {
        WorkflowCompileResult::Err { issues } => {
            assert!(issues.iter().any(|i: &CompileIssue| i.path == "script"));
        }
        WorkflowCompileResult::Ok { .. } => panic!("expected empty script error"),
    }

    // Static import
    let with_static_import = r#"
        import fs from "node:fs";
        export const meta = { name: "bad", description: "bad", phases: ["one"] };
        export default async function run() { return fs; }
    "#;
    match compile_workflow_source(with_static_import) {
        WorkflowCompileResult::Err { issues } => {
            assert!(
                issues
                    .iter()
                    .any(|i| i.path == "imports" && i.message.contains("node:fs")),
                "unexpected issues: {issues:?}"
            );
        }
        WorkflowCompileResult::Ok { .. } => panic!("expected static import rejection"),
    }

    // Dynamic import() expression
    let with_dynamic_import = r#"
        export const meta = { name: "bad", description: "bad", phases: ["one"] };
        export default async function run() {
            return await import("node:fs");
        }
    "#;
    match compile_workflow_source(with_dynamic_import) {
        WorkflowCompileResult::Err { issues } => {
            assert!(
                issues.iter().any(|i| i.path == "imports"),
                "unexpected issues: {issues:?}"
            );
        }
        WorkflowCompileResult::Ok { .. } => panic!("expected dynamic import rejection"),
    }

    // Missing meta and default exports
    match compile_workflow_source("export const other = 1;") {
        WorkflowCompileResult::Err { issues } => {
            assert!(issues.iter().any(|i| i.path == "exports.meta"));
            assert!(issues.iter().any(|i| i.path == "exports.default"));
        }
        WorkflowCompileResult::Ok { .. } => panic!("expected missing exports rejection"),
    }
}

#[tokio::test]
async fn code_mode_enforces_byte_heap_limit_without_crashing_process() {
    let opts = CodeModeOptions {
        limits: CodeModeLimits {
            max_memory_bytes: 4 * 1024 * 1024, // 4 MiB hard cap
            timeout_ms: 5_000,
            ..CodeModeLimits::default()
        },
        cancel_token: None,
        on_call_event: None,
    };

    let err = execute_code_mode(
        r#"
        const chunks: string[] = [];
        while (true) {
            chunks.push("x".repeat(256 * 1024) + chunks.length);
        }
        "#,
        Arc::new(EchoCatalog),
        opts,
    )
    .await
    .expect_err("runaway heap allocation must fail under max_heap_bytes");

    let msg = err.to_string().to_ascii_lowercase();
    assert!(
        msg.contains("memory") || msg.contains("out of memory"),
        "expected OOM error message, got: {err}"
    );

    // Subsequent isolate must run cleanly in the same process
    let ok = execute_code_mode(
        "const values: number[] = [1, 2, 3]; return values.reduce((a, b) => a + b, 0);",
        Arc::new(EchoCatalog),
        CodeModeOptions::default(),
    )
    .await
    .expect("subsequent isolate should succeed cleanly");
    assert_eq!(ok.value, json!(6));
}

#[tokio::test]
async fn code_mode_terminates_infinite_loop_and_cancellation() {
    let started = Instant::now();
    let err = execute_code_mode(
        "while (true) {}",
        Arc::new(EchoCatalog),
        CodeModeOptions {
            limits: CodeModeLimits {
                timeout_ms: 150,
                ..CodeModeLimits::default()
            },
            cancel_token: None,
            on_call_event: None,
        },
    )
    .await
    .expect_err("while(true){} must be terminated by the timeout");

    assert!(
        started.elapsed() < Duration::from_secs(3),
        "interrupt handler took too long: {:?}",
        started.elapsed()
    );
    let msg = err.to_string().to_ascii_lowercase();
    assert!(
        msg.contains("timed out") || msg.contains("interrupt") || msg.contains("exceeded"),
        "unexpected timeout error: {err}"
    );

    // Also verify external CancellationToken aborts while(true){}
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        cancel_trigger.cancel();
    });
    let cancel_err = execute_code_mode(
        "while (true) {}",
        Arc::new(EchoCatalog),
        CodeModeOptions {
            limits: CodeModeLimits {
                timeout_ms: 10_000,
                ..CodeModeLimits::default()
            },
            cancel_token: Some(cancel),
            on_call_event: None,
        },
    )
    .await
    .expect_err("cancelled execution must abort");
    assert!(
        cancel_err
            .to_string()
            .to_ascii_lowercase()
            .contains("cancel")
            || cancel_err
                .to_string()
                .to_ascii_lowercase()
                .contains("interrupt"),
        "unexpected cancel error: {cancel_err}"
    );

    // Also verify metadata inspection halts top-level infinite loop
    let bad_meta_res = inspect_workflow_source(
        r#"
        const spin = (() => { while (true) {} })();
        export const meta = { name: "hang", description: String(spin), phases: ["main"] };
        export default async function run() { return null; }
        "#,
        150,
    )
    .await;
    assert!(bad_meta_res.is_err());
}

#[tokio::test]
async fn code_mode_has_no_ambient_globals_dynamic_code_or_cross_run_state() {
    // 1. Function-constructor / eval escapes are refused, and no ambient host globals exist.
    let probe_res = execute_code_mode(
        r#"
        const body = "return [typeof process, typeof Bun, typeof fetch]";
        const attempt = (probe: () => unknown) => {
          try {
            const out = probe();
            return Array.isArray(out) ? out : "returned";
          } catch {
            return "blocked";
          }
        };
        const probes = [
          () => (Function as any)(body)(),
          () => (() => {}).constructor(body)(),
          () => (async () => {}).constructor(body)(),
          () => (function* () {}).constructor(body)(),
          () => Object.getPrototypeOf(tools).constructor.constructor(body)(),
          () => (tools as any).__proto__.constructor.constructor(body)(),
          () => (0, (Function as any)("return eval")())(body),
          () => new Error("x").constructor.constructor(body)(),
          () => (tools.call as any).constructor(body)(),
        ].map(attempt);

        let setPrototypeBlocked = false;
        try {
          Object.setPrototypeOf({}, null);
        } catch {
          setPrototypeBlocked = true;
        }

        return {
          probes,
          setPrototypeBlocked,
          ambient: [
            typeof fetch,
            typeof process,
            typeof Bun,
            typeof Intl,
            typeof WebAssembly,
            typeof SharedArrayBuffer,
            typeof WeakRef,
            typeof Proxy,
            typeof Reflect,
            typeof setTimeout,
            typeof eval,
          ],
        };
        "#,
        Arc::new(EchoCatalog),
        CodeModeOptions::default(),
    )
    .await
    .expect("security probe script should succeed");

    for (index, probe) in probe_res.value["probes"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        assert!(
            probe == &json!("blocked") || probe == &json!(["undefined", "undefined", "undefined"]),
            "escape probe {index} reached something: {probe}"
        );
    }
    assert_eq!(probe_res.value["setPrototypeBlocked"], json!(true));
    assert_eq!(probe_res.value["ambient"], json!(vec!["undefined"; 11]));

    // 2. Static and dynamic imports never load anything.
    for source in [
        r#"import fs from "node:fs"; return 1;"#,
        r#"const fs = await import("node:fs"); return typeof fs;"#,
        r#"return Object.keys(import.meta);"#,
        r#"return typeof require("node:fs");"#,
    ] {
        let err = execute_code_mode(source, Arc::new(EchoCatalog), CodeModeOptions::default())
            .await
            .expect_err("imports must not load modules");
        let msg = err.to_string();
        assert!(
            msg.contains("import") || msg.contains("syntax") || msg.contains("module"),
            "unexpected import error for {source:?}: {msg}"
        );
    }

    // 3. Each run gets a fresh VM: prototype pollution never leaks into the next run.
    let polluted = execute_code_mode(
        r#"(Object.prototype as any).polluted = "bad"; return ({} as any).polluted;"#,
        Arc::new(EchoCatalog),
        CodeModeOptions::default(),
    )
    .await
    .expect("pollution run");
    assert_eq!(polluted.value, json!("bad"));
    let clean = execute_code_mode(
        r#"return typeof ({} as any).polluted;"#,
        Arc::new(EchoCatalog),
        CodeModeOptions::default(),
    )
    .await
    .expect("clean run");
    assert_eq!(clean.value, json!("undefined"));
}

#[tokio::test]
async fn realm_supports_workflow_determinism_traps_and_seeded_clock_rng() {
    // 2. Workflow determinism traps vs seeded clock/RNG
    let trap_check = eval_isolated_module(
        r#"
        export default async function main() {
          const errors = [];
          for (const fn of [
            () => Date.now(),
            () => new Date().getTime(),
            () => Date(),
            () => {
              const d = new Date(0);
              const Ctor = d.constructor;
              return new Ctor().getTime();
            },
            () => Math.random(),
          ]) {
            try { fn(); errors.push("ok"); }
            catch (e) { errors.push(String(e.message)); }
          }
          return {
            errors,
            epochIso: new Date(0).toISOString(),
            maxVal: Math.max(2, 9, 4),
          };
        }
        "#,
        VmEvalOptions {
            limits: IsolateLimits::default(),
            determinism: DeterminismMode::WorkflowTraps,
            cancel_token: None,
        },
    )
    .await
    .expect("workflow traps eval");
    let errs = trap_check.value["errors"].as_array().unwrap();
    assert!(errs[0].as_str().unwrap().contains("Date.now()"));
    assert!(errs[1].as_str().unwrap().contains("new Date()"));
    assert!(errs[2].as_str().unwrap().contains("Date()"));
    assert!(
        errs[3].as_str().unwrap().contains("new Date()"),
        "errs = {errs:?}"
    );
    assert!(errs[4].as_str().unwrap().contains("Math.random()"));
    assert_eq!(
        trap_check.value["epochIso"],
        json!("1970-01-01T00:00:00.000Z")
    );
    assert_eq!(trap_check.value["maxVal"], json!(9));

    // Seeded deterministic mode produces identical sequence across runs
    let seeded_script = r#"
        export default async function main() {
          return {
            now: Date.now(),
            iso: new Date().toISOString(),
            r1: Math.random(),
            r2: Math.random(),
            r3: Math.random(),
          };
        }
    "#;
    let run1 = eval_isolated_module(
        seeded_script,
        VmEvalOptions {
            limits: IsolateLimits::default(),
            determinism: DeterminismMode::Seeded {
                epoch_ms: 1_700_000_000_000,
                rng_seed: 42,
            },
            cancel_token: None,
        },
    )
    .await
    .expect("seeded run 1");
    let run2 = eval_isolated_module(
        seeded_script,
        VmEvalOptions {
            limits: IsolateLimits::default(),
            determinism: DeterminismMode::Seeded {
                epoch_ms: 1_700_000_000_000,
                rng_seed: 42,
            },
            cancel_token: None,
        },
    )
    .await
    .expect("seeded run 2");
    assert_eq!(run1.value, run2.value);
    assert_eq!(run1.value["now"], json!(1_700_000_000_000i64));
    assert_ne!(run1.value["r1"], run1.value["r2"]);
}

#[tokio::test]
async fn code_mode_bridges_tools_enforces_concurrency_and_budgets_and_captures_logs() {
    struct ConcurrencyCatalog {
        active: AtomicUsize,
        peak: AtomicUsize,
        calls: AtomicUsize,
        two_active: Notify,
        gate: Notify,
    }

    #[async_trait]
    impl CodeModeCatalog for ConcurrencyCatalog {
        async fn search(&self, query: &str, _cancel: CancellationToken) -> Result<Value, String> {
            Ok(json!({ "tools": [{ "name": query }] }))
        }

        async fn call(
            &self,
            name: &str,
            arguments: Value,
            _cancel: CancellationToken,
        ) -> Result<Value, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let now_active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now_active, Ordering::SeqCst);
            if now_active == 2 {
                self.two_active.notify_waiters();
            }
            self.gate.notified().await;
            self.active.fetch_sub(1, Ordering::SeqCst);
            Ok(json!({ "tool": name, "args": arguments }))
        }
    }

    let catalog = Arc::new(ConcurrencyCatalog {
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        calls: AtomicUsize::new(0),
        two_active: Notify::new(),
        gate: Notify::new(),
    });

    let cat_for_run = Arc::clone(&catalog);
    let handle = tokio::spawn(async move {
        execute_code_mode(
            r#"
            interface LookupOut { tool: string; args: { idx: number } }
            console.log("starting batch", { count: 5 });
            const found = await tools.search("lookup");
            const out: LookupOut[] = await Promise.all(
                [0, 1, 2, 3, 4].map((idx: number) => tools.call("lookup", { idx }) as Promise<LookupOut>)
            );
            console.warn("finished batch");
            return { found, count: out.length, last: out[4] };
            "#,
            cat_for_run,
            CodeModeOptions {
                limits: CodeModeLimits {
                    max_concurrency: 2,
                    ..CodeModeLimits::default()
                },
                cancel_token: None,
                on_call_event: None,
            },
        )
        .await
    });

    catalog.two_active.notified().await;
    assert_eq!(catalog.calls.load(Ordering::SeqCst), 2);
    // Release all 5 calls in waves
    for _ in 0..8 {
        catalog.gate.notify_waiters();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let res = handle.await.unwrap().expect("codeMode parallel run");
    assert_eq!(catalog.peak.load(Ordering::SeqCst), 2);
    assert_eq!(catalog.calls.load(Ordering::SeqCst), 5);
    assert_eq!(res.value["count"], json!(5));
    assert_eq!(
        res.value["last"],
        json!({ "tool": "lookup", "args": { "idx": 4 } })
    );
    assert_eq!(res.logs.len(), 2);
    assert!(res.logs[0].contains("starting batch"));
    assert!(res.logs[1].contains("finished batch"));

    // Budget enforcement: maxCalls
    let call_budget_err = execute_code_mode(
        r#"
        await tools.search("a");
        await tools.search("b");
        await tools.search("c");
        return "unreachable";
        "#,
        Arc::new(EchoCatalog),
        CodeModeOptions {
            limits: CodeModeLimits {
                max_calls: 2,
                ..CodeModeLimits::default()
            },
            cancel_token: None,
            on_call_event: None,
        },
    )
    .await
    .expect_err("exceeding max_calls must fail");
    assert!(call_budget_err.to_string().contains("maxCalls"));

    // Budget enforcement: maxArgumentBytes
    let arg_budget_err = execute_code_mode(
        r#"return await tools.call("echo", { big: "a".repeat(2048) });"#,
        Arc::new(EchoCatalog),
        CodeModeOptions {
            limits: CodeModeLimits {
                max_argument_bytes: 512,
                ..CodeModeLimits::default()
            },
            cancel_token: None,
            on_call_event: None,
        },
    )
    .await
    .expect_err("exceeding max_argument_bytes must fail");
    assert!(arg_budget_err.to_string().contains("maxArgumentBytes"));

    // An intermediate payload may exceed the final response limit without losing its tail.
    let reduce = r#"
        const result = await tools.call("echo", { big: "a".repeat(4096) + "tail" });
        return result.arguments.big.slice(-4);
    "#;
    for transport in [2048, 16384] {
        let reduced = execute_code_mode(
            reduce,
            Arc::new(EchoCatalog),
            CodeModeOptions {
                limits: CodeModeLimits {
                    max_output_bytes: 512,
                    max_transport_bytes: transport,
                    ..CodeModeLimits::default()
                },
                ..Default::default()
            },
        )
        .await;
        if transport == 2048 {
            assert!(
                reduced
                    .unwrap_err()
                    .to_string()
                    .contains("maxTransportBytes")
            );
        } else {
            assert_eq!(reduced.unwrap().value, "tail");
        }
    }

    // Budget enforcement: maxOutputBytes
    let out_budget_err = execute_code_mode(
        r#"return { big: "z".repeat(4096) };"#,
        Arc::new(EchoCatalog),
        CodeModeOptions {
            limits: CodeModeLimits {
                max_output_bytes: 512,
                ..CodeModeLimits::default()
            },
            cancel_token: None,
            on_call_event: None,
        },
    )
    .await
    .expect_err("exceeding max_output_bytes must fail");
    assert!(out_budget_err.to_string().contains("maxOutputBytes"));
}

#[tokio::test]
async fn workflow_journal_replays_occurrences_and_validates_json_schemas() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project_cowork_dir = tmp.path().join(".cowork");

    assert!(assert_safe_workflow_run_id("wf_abc123_def-9").is_ok());
    assert!(assert_safe_workflow_run_id("../escape").is_err());
    assert!(assert_safe_workflow_run_id("not_wf_prefix").is_err());

    let args_hash = hash_workflow_args(&json!({ "query": "rust quickjs" }));
    let d1 = digest_agent_call(&args_hash, "step one", &json!({ "phase": "plan" }));
    let d2 = digest_agent_call(&args_hash, "step two", &json!({ "phase": "research" }));
    assert_ne!(d1, d2);

    // Record out-of-order occurrences of identical digest d1 and verify index-sorted multiset replay
    let journal1 = WorkflowJournal::open(WorkflowJournalOpenOptions {
        project_cowork_dir: project_cowork_dir.clone(),
        run_id: "wf_run000000001".to_owned(),
        resume_from_run_id: None,
        persist: true,
    })
    .await
    .expect("open journal 1");

    journal1
        .append(&WorkflowJournalEntry {
            index: 2,
            digest: d1.clone(),
            phase: Some("plan".to_owned()),
            label: Some("second".to_owned()),
            result: json!("second-occurrence"),
            agent_id: Some("agent-2".to_owned()),
            usd_cost: Some(0.02),
        })
        .await
        .expect("append idx 2");
    journal1
        .append(&WorkflowJournalEntry {
            index: 0,
            digest: d1.clone(),
            phase: Some("plan".to_owned()),
            label: Some("first".to_owned()),
            result: json!("first-occurrence"),
            agent_id: Some("agent-1".to_owned()),
            usd_cost: Some(0.01),
        })
        .await
        .expect("append idx 0");
    journal1.flush().await.expect("flush");

    let resumed = WorkflowJournal::open(WorkflowJournalOpenOptions {
        project_cowork_dir: project_cowork_dir.clone(),
        run_id: "wf_run000000002".to_owned(),
        resume_from_run_id: Some("wf_run000000001".to_owned()),
        persist: true,
    })
    .await
    .expect("open resumed journal");

    let first = resumed.lookup(&d1).expect("first cached hit");
    assert_eq!(first.result, json!("first-occurrence"));
    let second = resumed.lookup(&d1).expect("second cached hit");
    assert_eq!(second.result, json!("second-occurrence"));
    assert!(resumed.lookup(&d1).is_none());

    // JSON schema envelope extraction + validation
    let schema = json!({
        "type": "object",
        "properties": {
            "count": { "type": "integer", "minimum": 1 }
        },
        "required": ["count"],
        "additionalProperties": false
    });
    let raw = extract_result_envelope(Some(
        "thinking...\n<workflow_result>{\"count\": 3}</workflow_result>",
    ));
    assert_eq!(raw.as_deref(), Some("{\"count\": 3}"));
    let ok = validate_against_json_schema(&schema, raw.as_deref()).expect("valid schema");
    assert_eq!(ok.ok_value(), Some(&json!({ "count": 3 })));

    let bad = validate_against_json_schema(&schema, Some("{\"count\": 0}")).expect("valid schema");
    assert!(!bad.issues().is_empty());
}

/// Upper bound for a run stuck on a never-settling promise to return once its deadline (or Stop)
/// fires. QuickJS has no JavaScript left to run, so the isolate's interrupt handler never fires;
/// only the host-side deadline can end these runs.
const PENDING_PROMISE_RETURN_BOUND: Duration = Duration::from_secs(10);

fn realm_options(timeout_ms: u64, cancel_token: Option<CancellationToken>) -> VmEvalOptions {
    VmEvalOptions {
        limits: IsolateLimits {
            wall_clock_timeout_ms: timeout_ms,
            ..IsolateLimits::default()
        },
        determinism: DeterminismMode::Live,
        cancel_token,
    }
}

fn cancel_after(delay: Duration) -> CancellationToken {
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        trigger.cancel();
    });
    cancel
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn realm_times_out_on_pending_top_level_await() {
    let started = Instant::now();
    let res = tokio::time::timeout(
        PENDING_PROMISE_RETURN_BOUND,
        eval_isolated_module(
            "await new Promise(() => {}); export default 1;",
            realm_options(300, None),
        ),
    )
    .await
    .expect("module evaluation must honour the wall-clock timeout");
    let elapsed = started.elapsed();

    assert!(
        matches!(res, Err(VmError::TimedOut { timeout_ms: 300 })),
        "expected TimedOut, got {res:?}"
    );
    assert!(
        elapsed >= Duration::from_millis(250),
        "returned before the deadline: {elapsed:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn realm_times_out_on_pending_default_export() {
    let res = tokio::time::timeout(
        PENDING_PROMISE_RETURN_BOUND,
        eval_isolated_module(
            "export default async () => { await new Promise(() => {}); return 1; };",
            realm_options(300, None),
        ),
    )
    .await
    .expect("the default export's promise must honour the wall-clock timeout");

    assert!(
        matches!(res, Err(VmError::TimedOut { timeout_ms: 300 })),
        "expected TimedOut, got {res:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn realm_cancellation_interrupts_pending_promises() {
    for source in [
        "await new Promise(() => {}); export default 1;",
        "export default async () => { await new Promise(() => {}); return 1; };",
    ] {
        let started = Instant::now();
        // Timeout far beyond the cancellation point, so only Stop ends the run.
        let res = tokio::time::timeout(
            PENDING_PROMISE_RETURN_BOUND,
            eval_isolated_module(
                source,
                realm_options(60_000, Some(cancel_after(Duration::from_millis(200)))),
            ),
        )
        .await
        .expect("cancellation must end a pending isolated module");

        assert!(
            matches!(res, Err(VmError::Cancelled)),
            "expected Cancelled for {source:?}, got {res:?}"
        );
        assert!(
            started.elapsed() >= Duration::from_millis(150),
            "returned before cancellation: {:?}",
            started.elapsed()
        );
    }
}

fn code_mode_options(timeout_ms: u64, cancel_token: Option<CancellationToken>) -> CodeModeOptions {
    CodeModeOptions {
        limits: CodeModeLimits {
            timeout_ms,
            ..CodeModeLimits::default()
        },
        cancel_token,
        on_call_event: None,
    }
}

/// A catalog whose tools never return until cancelled; records that cancellation reached them.
/// A catalog whose calls hang until cancelled, then take a moment to wind down before recording
/// that they saw the cancel: a run that returns without waiting for its calls to settle is caught.
struct HungCatalog {
    saw_cancel: Arc<std::sync::atomic::AtomicBool>,
    /// Signalled when a call starts, so a test can cancel a call that is really in flight
    /// instead of guessing how long the VM takes to reach it.
    entered: Arc<Notify>,
}

#[async_trait]
impl CodeModeCatalog for HungCatalog {
    async fn search(&self, _query: &str, cancel: CancellationToken) -> Result<Value, String> {
        self.entered.notify_one();
        cancel.cancelled().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.saw_cancel.store(true, Ordering::SeqCst);
        Err("cancelled".to_owned())
    }

    async fn call(
        &self,
        _name: &str,
        _arguments: Value,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        self.entered.notify_one();
        cancel.cancelled().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.saw_cancel.store(true, Ordering::SeqCst);
        Err("cancelled".to_owned())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn code_mode_fails_fast_on_a_promise_that_can_never_settle() {
    let started = Instant::now();
    let res = tokio::time::timeout(
        PENDING_PROMISE_RETURN_BOUND,
        execute_code_mode(
            "await new Promise(() => {}); return 1;",
            Arc::new(EchoCatalog),
            code_mode_options(30_000, None),
        ),
    )
    .await
    .expect("a deadlocked await must end the run");

    match res {
        Err(VmError::Execution(message)) => {
            assert!(
                message.contains("never settle"),
                "unexpected error: {message}"
            );
        }
        other => panic!("expected a never-settle error, got {other:?}"),
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "deadlock detection should not wait for the timeout: {:?}",
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn code_mode_times_out_on_a_hung_tool_and_cancels_it() {
    let saw_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let started = Instant::now();
    let res = tokio::time::timeout(
        PENDING_PROMISE_RETURN_BOUND,
        execute_code_mode(
            r#"return await tools.call("hang", {});"#,
            Arc::new(HungCatalog {
                saw_cancel: Arc::clone(&saw_cancel),
                entered: Arc::default(),
            }),
            // Long enough for a loaded machine's VM to reach the call before the deadline.
            code_mode_options(1_500, None),
        ),
    )
    .await
    .expect("code mode must honour its timeout on a pending tool call");

    assert!(
        matches!(res, Err(VmError::TimedOut { timeout_ms: 1_500 })),
        "expected TimedOut, got {res:?}"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(1_400),
        "returned before the deadline: {:?}",
        started.elapsed()
    );
    assert!(
        saw_cancel.load(Ordering::SeqCst),
        "the hung tool must observe cancellation"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn code_mode_cancellation_interrupts_a_hung_tool() {
    let saw_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Cancel once the tool call is in flight. A fixed delay can fire before a slow machine's VM
    // reaches the call, and a call that never started has nothing to observe.
    let entered = Arc::new(Notify::new());
    let cancel = CancellationToken::new();
    tokio::spawn({
        let entered = Arc::clone(&entered);
        let trigger = cancel.clone();
        async move {
            entered.notified().await;
            trigger.cancel();
        }
    });
    let res = tokio::time::timeout(
        PENDING_PROMISE_RETURN_BOUND,
        execute_code_mode(
            r#"return await tools.search("anything");"#,
            Arc::new(HungCatalog {
                saw_cancel: Arc::clone(&saw_cancel),
                entered,
            }),
            code_mode_options(30_000, Some(cancel)),
        ),
    )
    .await
    .expect("cancellation must end a pending code mode run");

    assert!(
        matches!(res, Err(VmError::Cancelled)),
        "expected Cancelled, got {res:?}"
    );
    assert!(
        saw_cancel.load(Ordering::SeqCst),
        "the hung tool must observe cancellation"
    );
}

/// psychoscript checks its clock only between VM steps; near the heap cap a loop of equal large
/// strings spends its time in collections between those checks. The deadline must still return
/// on time (the VM runs on its own thread).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn code_mode_deadline_holds_when_the_vm_stalls_between_clock_checks() {
    let started = Instant::now();
    let res = tokio::time::timeout(
        PENDING_PROMISE_RETURN_BOUND,
        execute_code_mode(
            r#"const chunks: string[] = []; while (true) { chunks.push("x".repeat(256 * 1024)); }"#,
            Arc::new(EchoCatalog),
            CodeModeOptions {
                limits: CodeModeLimits {
                    timeout_ms: 500,
                    max_memory_bytes: 4 * 1024 * 1024,
                    ..CodeModeLimits::default()
                },
                cancel_token: None,
                on_call_event: None,
            },
        ),
    )
    .await
    .expect("the deadline must return even while the VM is stalled");
    assert!(
        matches!(
            res,
            Err(VmError::TimedOut { .. }) | Err(VmError::OutOfMemory { .. })
        ),
        "expected TimedOut or OutOfMemory, got {res:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn code_mode_waits_for_unawaited_tool_calls_and_formats_console_like_json() {
    struct CountingCatalog(AtomicUsize);

    #[async_trait]
    impl CodeModeCatalog for CountingCatalog {
        async fn search(&self, _query: &str, _cancel: CancellationToken) -> Result<Value, String> {
            Ok(json!([]))
        }
        async fn call(
            &self,
            _name: &str,
            _arguments: Value,
            _cancel: CancellationToken,
        ) -> Result<Value, String> {
            tokio::time::sleep(Duration::from_millis(30)).await;
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(json!({ "ok": true }))
        }
    }

    let catalog = Arc::new(CountingCatalog(AtomicUsize::new(0)));
    let res = execute_code_mode(
        r#"
        tools.call("write", { n: 1 });
        tools.call("write", { n: 2 }).then(() => tools.call("write", { n: 3 }));
        console.log("n", 1, 2.5, true, null, undefined, { a: [1, "b"] }, () => 1);
        console.error(new TypeError("bad"));
        return "started";
        "#,
        Arc::clone(&catalog) as Arc<dyn CodeModeCatalog>,
        CodeModeOptions::default(),
    )
    .await
    .expect("fire-and-forget run");
    assert_eq!(res.value, json!("started"));
    assert_eq!(
        catalog.0.load(Ordering::SeqCst),
        3,
        "un-awaited tool calls (and calls they chain) must finish before the run returns"
    );
    assert_eq!(res.call_count, 3);
    assert_eq!(
        res.logs,
        vec![
            r#"n 1 2.5 true null undefined {"a":[1,"b"]} undefined"#.to_owned(),
            "[error] TypeError: bad".to_owned(),
        ]
    );
}

#[tokio::test]
async fn code_mode_calls_listed_tools_directly_with_suggestions_and_string_shorthand() {
    struct ListedCatalog;

    #[async_trait]
    impl CodeModeCatalog for ListedCatalog {
        async fn search(&self, query: &str, _cancel: CancellationToken) -> Result<Value, String> {
            Ok(json!({ "query": query }))
        }
        async fn call(
            &self,
            name: &str,
            arguments: Value,
            _cancel: CancellationToken,
        ) -> Result<Value, String> {
            if name == "fail" {
                return Err("disk full".to_owned());
            }
            Ok(json!({ "tool": name, "args": arguments }))
        }
        fn tools(&self) -> Vec<cowork_js_vm::CodeModeToolInfo> {
            let tool = |name: &str, schema: Value| cowork_js_vm::CodeModeToolInfo {
                name: name.to_owned(),
                description: format!("{name} tool"),
                input_schema: schema,
            };
            vec![
                tool(
                    "read",
                    json!({ "type": "object", "properties": { "filePath": { "type": "string" }, "limit": { "type": "integer" } }, "required": ["filePath"] }),
                ),
                tool(
                    "bash",
                    json!({ "type": "object", "properties": { "command": { "type": "string" } }, "required": ["command"] }),
                ),
                tool("fail", json!({ "type": "object", "properties": {} })),
                tool(
                    "mcp-docs.lookup",
                    json!({ "type": "object", "properties": {} }),
                ),
            ]
        }
    }

    let res = execute_code_mode(
        r#"
        const [a, b, c, d] = await Promise.allSettled([
          tools.read({ filePath: "a.txt", limit: 2 }),
          tools.bash("ls -la"),
          tools.fail(),
          tools["mcp-docs.lookup"]({}),
        ]);
        let unknown = "";
        try { await tools.readFile({ filePath: "x" }); } catch (e) { unknown = String(e.message); }
        let badArgs = "";
        try { await tools.read("a.txt", { limit: 1 }); } catch (e) { badArgs = String(e.message); }
        let nested = "";
        try { await tools.fs.read({}); } catch (e) { nested = String(e.message); }
        const legacy = await tools.call("read", { filePath: "legacy.txt" });
        return {
          a: a.value, b: b.value, c: [c.status, String(c.reason.message)], d: d.value,
          unknown, badArgs, nested, legacy, keys: Object.keys(tools),
        };
        "#,
        Arc::new(ListedCatalog),
        CodeModeOptions::default(),
    )
    .await
    .expect("direct-call run");

    let v = &res.value;
    assert_eq!(
        v["a"],
        json!({ "tool": "read", "args": { "filePath": "a.txt", "limit": 2 } })
    );
    assert_eq!(
        v["b"],
        json!({ "tool": "bash", "args": { "command": "ls -la" } })
    );
    assert_eq!(v["c"], json!(["rejected", "disk full"]));
    assert_eq!(v["d"], json!({ "tool": "mcp-docs.lookup", "args": {} }));
    let unknown = v["unknown"].as_str().unwrap();
    assert!(unknown.contains("Unknown tool 'readFile'"), "{unknown}");
    assert!(unknown.contains("tools.read"), "{unknown}");
    let bad_args = v["badArgs"].as_str().unwrap();
    assert!(bad_args.contains("single input object"), "{bad_args}");
    assert!(
        v["nested"].as_str().unwrap().contains("not a tool"),
        "{}",
        v["nested"]
    );
    assert_eq!(v["legacy"]["args"], json!({ "filePath": "legacy.txt" }));
    assert_eq!(
        v["keys"],
        json!(["call", "search", "bash", "fail", "mcp-docs.lookup", "read"])
    );
    assert_eq!(res.call_count, 5);

    assert_eq!(
        cowork_js_vm::code_mode_tool_expression("mcp-docs.lookup"),
        r#"tools["mcp-docs.lookup"]"#
    );
}

#[tokio::test]
async fn code_mode_search_forwards_structured_options() {
    struct CaptureSearchCatalog;

    #[async_trait]
    impl CodeModeCatalog for CaptureSearchCatalog {
        async fn search(&self, query: &str, _cancel: CancellationToken) -> Result<Value, String> {
            Ok(json!({ "fallback": query }))
        }

        async fn search_with_options(
            &self,
            params: &Value,
            _cancel: CancellationToken,
        ) -> Result<Value, String> {
            Ok(params.clone())
        }

        async fn call(
            &self,
            _name: &str,
            _arguments: Value,
            _cancel: CancellationToken,
        ) -> Result<Value, String> {
            Ok(Value::Null)
        }
    }

    let res = execute_code_mode(
        r#"
        const byStr = await tools.search("gmail");
        const byNs = await tools.search({ namespace: "executor", limit: 25, offset: 5, includeSchema: false });
        return { byStr, byNs };
        "#,
        Arc::new(CaptureSearchCatalog),
        CodeModeOptions::default(),
    )
    .await
    .expect("structured search should succeed");

    assert_eq!(res.value["byStr"], json!({ "query": "gmail" }));
    assert_eq!(
        res.value["byNs"],
        json!({
            "query": "*",
            "namespace": "executor",
            "limit": 25,
            "offset": 5,
            "includeSchema": false
        })
    );
}
