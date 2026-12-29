//! Deterministic regression tests for verified harness implicit-invariant fixes
//! (`HAR-02`, `HAR-03`, `HAR-06`, `HAR-07`, `HAR-12`, `HAR-14`, `HAR-15`, `HAR-16`,
//! `HAR-17`, `HAR-18`, `HAR-19`, `HAR-20`, `HAR-21`, `HAR-23`, `HAR-24`, `HAR-25`,
//! `HAR-27`, `XCORE-01`, `XEDGE-02`).

#[cfg(unix)]
use std::collections::BTreeMap;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use cowork_config::sync::Mutex;
use cowork_config::{LoadConfigOptions, ProviderName, SandboxConfig, SandboxMode, load_config};
use cowork_harness::agents::{
    AgentControl, AgentControlConfig, AgentProfileDefinition, AgentProfilesStore,
    AgentSpawnRequest, ChildTurnError, ChildTurnExecutor, ChildTurnInput, ChildTurnReservation,
    ChildTurnResult,
};
use cowork_harness::extensions::remote_source::{fetch_github_raw_text, parse_extension_source};
#[cfg(unix)]
use cowork_harness::extensions::source_hash::copy_dir_confined;
use cowork_harness::extensions::{ExtensionManager, MarketplaceSourceInput};
use cowork_harness::{
    HarnessEventSink, InteractionManager, SteerCoordinator, TurnIdempotencyLedger, TurnRunConfig,
    TurnStepRunner,
};
#[cfg(unix)]
use cowork_harness::{
    PromptTemplateContext, SystemPromptBuildOptions, build_layered_system_prompt,
    collect_project_instructions, materialize_turn_attachments,
};
use cowork_inference::{
    CanonicalMessage, ContentBlock, MessageRole, ProviderOpaqueMeta, ProviderTransportError,
    SessionCostTracker, StepBudget, StopReason, StreamEvent, TurnUsage,
};
#[cfg(unix)]
use cowork_protocol::{ExtractedTurnInput, TurnAttachmentInputPart};
use cowork_protocol::{TurnToolsMode, error_codes};
use cowork_providers::codex_app_server::DynamicToolHandler;
use cowork_providers::{
    ProviderStepRequest, ProviderStepResult, ProviderTransport, StreamEventCallback,
};
use cowork_sandbox::{ResolveSandboxPolicyInput, resolve_sandbox_policy};
use cowork_storage::{SessionDb, SessionDbOptions};
use cowork_tools::{ApprovalDecisionRequest, ApprovalHandler, ToolExecutionContext, ToolMap};
#[cfg(unix)]
use data_encoding::BASE64;
use serde_json::{Map, Value, json};
use tokio::sync::Notify;
use uuid::Uuid;

#[derive(Default)]
struct RecordingSink {
    notifications: Mutex<Vec<(String, Value)>>,
    server_requests: Mutex<Vec<(String, String, Value)>>,
}

impl HarnessEventSink for RecordingSink {
    fn send_notification(&self, method: &str, params: Value) {
        self.notifications.lock().push((method.to_owned(), params));
    }

    fn send_server_request(&self, request_id: &str, method: &str, params: Value) {
        self.server_requests
            .lock()
            .push((request_id.to_owned(), method.to_owned(), params));
    }
}

fn text_message(role: MessageRole, text: &str) -> CanonicalMessage {
    CanonicalMessage {
        id: Uuid::new_v4().to_string(),
        role,
        content: vec![ContentBlock::Text {
            text: text.to_owned(),
            phase: None,
            citations: Vec::new(),
            provider_meta: ProviderOpaqueMeta::default(),
        }],
        phase: None,
        provider: None,
        api: None,
        model: None,
        stop_reason: None,
        provider_meta: ProviderOpaqueMeta::default(),
        created_at: "2026-01-01T00:00:00Z".to_owned(),
    }
}

fn test_turn_config(thread_id: &str, turn_id: &str, provider: ProviderName) -> TurnRunConfig {
    TurnRunConfig {
        thread_id: thread_id.to_owned(),
        turn_id: turn_id.to_owned(),
        provider,
        model_id: "gpt-4o".to_owned(),
        base_url: None,
        api_key: None,
        extra_headers: HashMap::new(),
        system_prompt: "test".to_owned(),
        provider_options: Map::new(),
        deferred_tool_search: false,
        max_steps: 4,
        step_timeout_ms: 10_000,
        overflow_threshold_chars: None,
        tool_retry_lineage: false,
        initial_user_message: None,
        model_max_retries: Some(0),
    }
}

fn build_codex_bridge(
    ctx: ToolExecutionContext,
    sink: Arc<RecordingSink>,
) -> (Arc<InteractionManager>, Arc<dyn DynamicToolHandler>) {
    let im = Arc::new(
        InteractionManager::new("thr-1", sink as Arc<dyn HarnessEventSink>)
            .with_yolo(ctx.yolo)
            .with_prompt_timeout(Some(Duration::from_secs(5))),
    );
    let bridge = TurnStepRunner::build_codex_dynamic_tool_handler(
        ToolMap::new(),
        ctx,
        Arc::clone(&im),
        None,
    );
    (im, bridge)
}

fn make_ctx(
    ws: PathBuf,
    home: PathBuf,
    mode: SandboxMode,
    network: bool,
    read_only_role: bool,
    targets: Vec<PathBuf>,
    yolo: bool,
) -> ToolExecutionContext {
    let mut ctx =
        ToolExecutionContext::new_for_tests(home, ws.clone(), ProviderName::CodexCli, "m");
    let config = SandboxConfig {
        mode,
        network,
        ..SandboxConfig::default()
    };
    ctx.sandbox_policy = resolve_sandbox_policy(&ResolveSandboxPolicyInput {
        config: Some(config.clone()),
        working_directory: ws.clone(),
        project_root: Some(ws.clone()),
        output_directory: Some(ctx.output_directory.clone()),
        uploads_directory: Some(ctx.uploads_directory.clone()),
        tool_runtime_writable_roots: Vec::new(),
        target_paths: (!targets.is_empty()).then(|| {
            targets
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect()
        }),
        read_only_role,
        yolo,
        platform: None,
    });
    ctx.sandbox_config = config;
    ctx.read_only_role = read_only_role;
    ctx.target_paths = (!targets.is_empty()).then_some(targets);
    ctx.yolo = yolo;
    ctx
}

// ============================================================================
// HAR-20: System prompt project instructions & template confinement
// ============================================================================

#[cfg(unix)]
#[test]
fn har_20_collect_project_instructions_rejects_symlinks_and_template_traversal() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let ws = root.join("repo");
    let outside = root.join("outside-secret.txt");
    let prompts_dir = root.join("prompts");
    let secret_md = root.join("secret.md");
    fs::create_dir_all(ws.join(".git")).unwrap();
    fs::create_dir_all(&prompts_dir).unwrap();
    fs::write(&outside, "TOP_SECRET_CREDENTIAL_VALUE").unwrap();
    fs::write(&secret_md, "ESCAPED_TEMPLATE_SECRET").unwrap();
    fs::write(prompts_dir.join("system.md"), "SAFE_SYSTEM_TEMPLATE").unwrap();

    // Symlinked AGENTS.override.md pointing outside workspace must be ignored.
    symlink(&outside, ws.join("AGENTS.override.md")).unwrap();
    assert!(
        collect_project_instructions(&ws).is_none(),
        "symlinked AGENTS.override.md must never be read into system prompt"
    );

    // Adding a legitimate regular AGENTS.md still works while symlinked AGENTS.override.md is skipped.
    fs::write(ws.join("AGENTS.md"), "SAFE_PROJECT_GUIDANCE").unwrap();
    let instructions = collect_project_instructions(&ws).unwrap();
    assert!(instructions.contains("SAFE_PROJECT_GUIDANCE"));
    assert!(!instructions.contains("TOP_SECRET_CREDENTIAL_VALUE"));

    // Protected credential root inside cowork_home must never be loaded even if set as working_directory.
    let cowork_home = root.join(".cowork");
    let auth_dir = cowork_home.join("auth");
    fs::create_dir_all(&auth_dir).unwrap();
    fs::write(auth_dir.join("AGENTS.md"), "AUTH_DIR_SECRET").unwrap();
    let prompt = build_layered_system_prompt(&SystemPromptBuildOptions {
        prompts_dir: Some(prompts_dir.clone()),
        prompt_template: Some("../secret.md".to_owned()),
        working_directory: auth_dir,
        output_directory: ws.join("output"),
        uploads_directory: ws.join("uploads"),
        cowork_home,
        provider: ProviderName::Openai,
        model: "gpt-4o".to_owned(),
        sandbox_mode_label: "read-only".to_owned(),
        network_enabled: false,
        available_skills: BTreeMap::new(),
        memory_section: None,
        task_context_section: None,
        workspace_context: None,
        harness_context: None,
        referenced_plugins: Vec::new(),
        deferred_tool_search_enabled: false,
        code_mode_enabled: false,
        runtime_summary: None,
        template_context: PromptTemplateContext::default(),
    });
    assert!(
        prompt.contains("SAFE_SYSTEM_TEMPLATE"),
        "traversal template must fall back to system.md"
    );
    assert!(
        !prompt.contains("ESCAPED_TEMPLATE_SECRET"),
        "load_base_template must reject '..' traversal"
    );
    assert!(
        !prompt.contains("AUTH_DIR_SECRET"),
        "credential root instruction files must be excluded"
    );
}

// ============================================================================
// HAR-03: Native Codex steer filtering & in-flight RAII cleanup
// ============================================================================

#[tokio::test]
async fn har_03_steer_drain_filters_delivered_and_in_flight_and_guard_recovers_on_drop() {
    let sink = Arc::new(RecordingSink::default());
    let steer = Arc::new(
        SteerCoordinator::new("thr-1", "turn-1", sink, None)
            .with_native_settlement_timeout_for_tests(Duration::from_millis(50)),
    );

    let r1 = steer
        .enqueue_steer("delivered natively".into(), None)
        .unwrap();
    let id1 = r1["steerRequestId"].as_str().unwrap().to_owned();
    steer.mark_natively_delivered_for_tests(&id1);

    let r2 = steer.enqueue_steer("still in flight".into(), None).unwrap();
    let id2 = r2["steerRequestId"].as_str().unwrap().to_owned();
    let in_flight_guard = steer.mark_native_in_flight_for_tests(&id2);

    let r3 = steer.enqueue_steer("normal pending".into(), None).unwrap();
    let id3 = r3["steerRequestId"].as_str().unwrap().to_owned();

    // drain_pending must return ONLY undelivered, non-in-flight entries.
    let drained = steer.drain_pending();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].request_id, id3);

    // has_pending is false while only delivered/in-flight entries remain.
    assert!(!steer.has_pending());

    // Delivered entry is still retrievable exactly once via take_natively_delivered.
    let delivered = steer.take_natively_delivered();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].request_id, id1);

    // Dropping the in-flight guard (simulating panic inside `steer_turn`) clears native_in_flight
    // and wakes `settle_native_deliveries` immediately, leaving the undelivered steer drainable.
    assert_eq!(steer.native_in_flight_count_for_tests(), 1);
    drop(in_flight_guard);
    assert_eq!(steer.native_in_flight_count_for_tests(), 0);
    steer.settle_native_deliveries().await;
    assert!(steer.has_pending());
    let remaining = steer.drain_pending();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].request_id, id2);
}

// ============================================================================
// HAR-18 & HAR-21: Native MCP resource tools & reversed brace class bound
// ============================================================================

#[tokio::test]
async fn har_18_mcp_resource_tools_obey_hard_floors_allowlists_and_enable_mcp() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let ws = root.join("ws");
    let home = root.join("home");
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::create_dir_all(&home).unwrap();

    let acp_read_resource = json!({
        "toolCall": {
            "toolName": "ReadMcpResourceTool",
            "kind": "read",
            "rawInput": { "server": "internal-db", "uri": "secret://token" }
        }
    });
    let acp_list_resources = json!({
        "toolCall": {
            "toolName": "ListMcpResourcesTool",
            "kind": "read",
            "rawInput": {}
        }
    });

    // 1. Read-only turn blocks ReadMcpResourceTool even under yolo=true.
    let ctx_ro = make_ctx(
        ws.clone(),
        home.clone(),
        SandboxMode::ReadOnly,
        true,
        true,
        vec![],
        true,
    );
    let (_im, bridge_ro) = build_codex_bridge(ctx_ro, Arc::new(RecordingSink::default()));
    assert!(
        !bridge_ro
            .request_approval("session/request_permission", &acp_read_resource)
            .await
    );

    // 2. Scoped turn blocks ReadMcpResourceTool.
    let ctx_scoped = make_ctx(
        ws.clone(),
        home.clone(),
        SandboxMode::WorkspaceWrite,
        true,
        false,
        vec![ws.join("src")],
        true,
    );
    let (_im, bridge_scoped) = build_codex_bridge(ctx_scoped, Arc::new(RecordingSink::default()));
    assert!(
        !bridge_scoped
            .request_approval("session/request_permission", &acp_read_resource)
            .await
    );

    // 3. Network-disabled turn blocks ReadMcpResourceTool.
    let ctx_no_net = make_ctx(
        ws.clone(),
        home.clone(),
        SandboxMode::WorkspaceWrite,
        false,
        false,
        vec![],
        true,
    );
    let (_im, bridge_no_net) = build_codex_bridge(ctx_no_net, Arc::new(RecordingSink::default()));
    assert!(
        !bridge_no_net
            .request_approval("session/request_permission", &acp_read_resource)
            .await
    );

    // 4. allowed_builtin_tools without "mcpCall" blocks ReadMcpResourceTool even when "read" is allowed.
    let mut ctx_builtins = make_ctx(
        ws.clone(),
        home.clone(),
        SandboxMode::WorkspaceWrite,
        true,
        false,
        vec![],
        true,
    );
    ctx_builtins.allowed_builtin_tools = Some(BTreeSet::from(["read".to_owned()]));
    let (_im, bridge_builtins) =
        build_codex_bridge(ctx_builtins, Arc::new(RecordingSink::default()));
    assert!(
        !bridge_builtins
            .request_approval("session/request_permission", &acp_read_resource)
            .await
    );

    // 5. allowed_mcp_servers blocks unlisted server and unscoped ListMcpResourcesTool, permits listed server.
    let mut ctx_mcp_allow = make_ctx(
        ws.clone(),
        home.clone(),
        SandboxMode::WorkspaceWrite,
        true,
        false,
        vec![],
        true,
    );
    ctx_mcp_allow.allowed_mcp_servers = Some(BTreeSet::from(["allowed-srv".to_owned()]));
    let (_im, bridge_mcp_allow) =
        build_codex_bridge(ctx_mcp_allow, Arc::new(RecordingSink::default()));
    assert!(
        !bridge_mcp_allow
            .request_approval("session/request_permission", &acp_read_resource)
            .await
    );
    assert!(
        !bridge_mcp_allow
            .request_approval("session/request_permission", &acp_list_resources)
            .await
    );
    let acp_allowed = json!({
        "toolCall": {
            "toolName": "ReadMcpResourceTool",
            "kind": "read",
            "rawInput": { "server": "allowed-srv", "uri": "doc://1" }
        }
    });
    assert!(
        bridge_mcp_allow
            .request_approval("session/request_permission", &acp_allowed)
            .await
    );

    // 6. enable_mcp == false blocks ReadMcpResourceTool.
    let mut cfg = load_config(LoadConfigOptions {
        cwd: Some(ws.clone()),
        homedir: Some(home.clone()),
        env: Some(HashMap::new()),
        ..Default::default()
    })
    .unwrap();
    cfg.enable_mcp = false;
    let mut ctx_disabled = make_ctx(
        ws.clone(),
        home.clone(),
        SandboxMode::WorkspaceWrite,
        true,
        false,
        vec![],
        true,
    );
    ctx_disabled.agent_config = Some(Arc::new(cfg));
    let (_im, bridge_disabled) =
        build_codex_bridge(ctx_disabled, Arc::new(RecordingSink::default()));
    assert!(
        !bridge_disabled
            .request_approval("session/request_permission", &acp_allowed)
            .await
    );
}

#[tokio::test]
async fn har_21_reversed_unicode_brace_range_is_rejected_immediately() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let ws = root.join("ws");
    let home = root.join("home");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();

    let ctx = make_ctx(
        ws,
        home,
        SandboxMode::WorkspaceWrite,
        true,
        false,
        vec![],
        true,
    );
    let (_im, bridge) = build_codex_bridge(ctx, Arc::new(RecordingSink::default()));
    let started = std::time::Instant::now();
    let approved = bridge
        .request_approval(
            "claude/can_use_tool",
            &json!({
                "tool_name": "Bash",
                "input": { "command": "echo {\u{10FFFF}-a}" }
            }),
        )
        .await;
    assert!(!approved, "oversized reversed brace class must be rejected");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "reversed brace range must fail in O(1), took {:?}",
        started.elapsed()
    );
}

// ============================================================================
// HAR-19 + XEDGE-02: Scoped Codex filePath, non-string cwd, allowed_builtin_tools
// ============================================================================

#[tokio::test]
async fn har_19_and_xedge_02_codex_approval_validates_filepath_cwd_and_builtin_allowlist() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let ws = root.join("ws");
    let home = root.join("home");
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::create_dir_all(&home).unwrap();

    // Scoped turn: valid grantRoot inside src/, out-of-scope filePath must be rejected.
    let ctx_scoped = make_ctx(
        ws.clone(),
        home.clone(),
        SandboxMode::WorkspaceWrite,
        true,
        false,
        vec![ws.join("src")],
        true,
    );
    let (_im, bridge_scoped) = build_codex_bridge(ctx_scoped, Arc::new(RecordingSink::default()));
    assert!(
        !bridge_scoped
            .request_approval(
                "item/fileChange/requestApproval",
                &json!({
                    "grantRoot": ws.join("src").to_string_lossy(),
                    "filePath": root.join("outside.txt").to_string_lossy(),
                })
            )
            .await
    );
    // Non-string cwd must fail closed.
    assert!(
        !bridge_scoped
            .request_approval(
                "item/fileChange/requestApproval",
                &json!({
                    "grantRoot": "src",
                    "cwd": 12345,
                })
            )
            .await
    );

    // XEDGE-02: allowed_builtin_tools = {"read"} blocks both Codex command and file-change approvals.
    let mut ctx_restricted = make_ctx(
        ws.clone(),
        home.clone(),
        SandboxMode::WorkspaceWrite,
        true,
        false,
        vec![],
        true,
    );
    ctx_restricted.allowed_builtin_tools = Some(BTreeSet::from(["read".to_owned()]));
    let (_im, bridge_restricted) =
        build_codex_bridge(ctx_restricted, Arc::new(RecordingSink::default()));
    assert!(
        !bridge_restricted
            .request_approval(
                "item/commandExecution/requestApproval",
                &json!({ "command": "ls" })
            )
            .await
    );
    assert!(
        !bridge_restricted
            .request_approval(
                "item/fileChange/requestApproval",
                &json!({ "grantRoot": ws.to_string_lossy() })
            )
            .await
    );
}

// ============================================================================
// HAR-23: copy_dir_confined symlink cycle detection
// ============================================================================

#[cfg(unix)]
#[test]
fn har_23_copy_dir_confined_rejects_intra_root_symlink_cycle() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let dst = tmp.path().join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::write(
        src.join("SKILL.md"),
        "---\nname: cyclic\ndescription: x\n---\nbody\n",
    )
    .unwrap();
    symlink(".", src.join("loop")).unwrap();

    let err = copy_dir_confined(&src, &dst).expect_err("symlink cycle must error");
    assert!(
        err.to_lowercase().contains("cyclic") || err.to_lowercase().contains("depth"),
        "unexpected error: {err}"
    );
}

// ============================================================================
// HAR-24: InteractionManager linearizable receipt race & dropped-prompt cleanup
// ============================================================================

#[tokio::test]
async fn har_24_interaction_manager_linearizes_concurrent_replies_and_cleans_up_dropped_prompt() {
    let sink = Arc::new(RecordingSink::default());
    let im = Arc::new(
        InteractionManager::new("thr-1", sink.clone() as Arc<dyn HarnessEventSink>)
            .with_prompt_timeout(Some(Duration::from_secs(30))),
    );

    // Witness A: concurrent duplicate replies to the same pending request_id.
    let im_wait = Arc::clone(&im);
    let ask_task = tokio::spawn(async move { im_wait.ask_user("Continue?", None).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    let req_id = sink.server_requests.lock()[0].0.clone();

    let barrier = Arc::new(std::sync::Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let im_c = Arc::clone(&im);
        let req_c = req_id.clone();
        let b_c = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            b_c.wait();
            im_c.resolve_client_response(&req_c, &json!({ "answer": "yes" }))
        }));
    }
    let mut applied = 0usize;
    let mut already_applied = 0usize;
    for h in handles {
        let res = h
            .join()
            .unwrap()
            .expect("concurrent identical reply must not return Unknown");
        match res["status"].as_str() {
            Some("applied") => applied += 1,
            Some("already_applied") => already_applied += 1,
            other => panic!("unexpected status: {other:?}"),
        }
    }
    assert_eq!(applied, 1);
    assert_eq!(already_applied, 7);
    assert_eq!(ask_task.await.unwrap().unwrap(), "yes");

    // Witness B: dropping an in-flight prompt future removes it from `pending` and emits resolved.
    {
        let mut fut = Box::pin(im.approve_command(ApprovalDecisionRequest {
            title: None,
            command: "rm -rf x".into(),
            reason: "requires_manual_review".into(),
            category: None,
            detail: None,
            cwd: std::env::temp_dir(),
        }));
        assert!(super::poll_once(&mut fut).await.is_pending());
        assert!(im.has_pending_approval());
        drop(fut);
    }
    assert!(
        !im.has_pending_approval(),
        "dropped approval future must remove pending entry"
    );
    let resolved_count = sink
        .notifications
        .lock()
        .iter()
        .filter(|(m, _)| m == "serverRequest/resolved")
        .count();
    assert!(resolved_count >= 2);
}

// ============================================================================
// HAR-25 + XCORE-01: Idempotency >256 canonicality, lock continuity, context hash
// ============================================================================

#[test]
fn har_25_and_xcore_01_idempotency_canonicality_and_context_fingerprint() {
    // XCORE-01: context fingerprint compatibility + references/retry binding.
    let legacy = TurnIdempotencyLedger::fingerprint_input("audit", &[]);
    let compat =
        TurnIdempotencyLedger::fingerprint_turn_input_with_context("audit", &[], None, None, None);
    assert_eq!(legacy, compat);

    let fp_ref_a = TurnIdempotencyLedger::fingerprint_turn_input_with_context(
        "audit",
        &[],
        None,
        Some("skill:a"),
        None,
    );
    let fp_ref_b = TurnIdempotencyLedger::fingerprint_turn_input_with_context(
        "audit",
        &[],
        None,
        Some("skill:b"),
        None,
    );
    let fp_retry = TurnIdempotencyLedger::fingerprint_turn_input_with_context(
        "audit",
        &[],
        None,
        Some("skill:a"),
        Some("call-1"),
    );
    assert_ne!(fp_ref_a, compat);
    assert_ne!(fp_ref_a, fp_ref_b);
    assert_ne!(fp_ref_a, fp_retry);

    let ledger = TurnIdempotencyLedger::new();
    let first = ledger
        .check_or_record_turn_with_journal_and_context(
            "cm-1",
            "turn-1",
            "audit",
            &[],
            None,
            Some("skill:a"),
            None,
            |_| None,
        )
        .unwrap();
    assert!(!first.was_duplicate);

    // Same clientMessageId with different references_key must fail with INVALID_REQUEST.
    let err = ledger
        .check_or_record_turn_with_journal_and_context(
            "cm-1",
            "turn-2",
            "audit",
            &[],
            None,
            Some("skill:b"),
            None,
            |_| None,
        )
        .unwrap_err();
    assert_eq!(err.code, error_codes::INVALID_REQUEST);

    // Same clientMessageId with added retry_key must also fail with INVALID_REQUEST.
    let err_retry = ledger
        .check_or_record_turn_with_journal_and_context(
            "cm-1",
            "turn-3",
            "audit",
            &[],
            None,
            Some("skill:a"),
            Some("call-1"),
            |_| None,
        )
        .unwrap_err();
    assert_eq!(err_retry.code, error_codes::INVALID_REQUEST);

    // HAR-25 Witness B: >256 hydrated receipts preserve first acceptance as canonical.
    let big = TurnIdempotencyLedger::new();
    let fp0 =
        TurnIdempotencyLedger::fingerprint_turn_input("msg-0", &[], Some(TurnToolsMode::None));
    big.hydrate_from_journal_payload(&TurnIdempotencyLedger::build_journal_payload(
        "k-0",
        "turn-first",
        &fp0,
    ));
    for i in 1..=260 {
        big.hydrate_from_journal_payload(&TurnIdempotencyLedger::build_journal_payload(
            &format!("k-{i}"),
            &format!("turn-{i}"),
            "fp",
        ));
    }
    // Duplicate k-0 later in the journal must NOT overwrite canonical turn-first.
    big.hydrate_from_journal_payload(&TurnIdempotencyLedger::build_journal_payload(
        "k-0",
        "turn-duplicate",
        &fp0,
    ));
    let canonical_payload = TurnIdempotencyLedger::build_journal_payload("k-0", "turn-first", &fp0);
    let replay = big
        .check_or_record_turn_with_journal_and_context(
            "k-0",
            "turn-new",
            "msg-0",
            &[],
            Some(TurnToolsMode::None),
            None,
            None,
            |cid| (cid == "k-0").then(|| canonical_payload.clone()),
        )
        .unwrap();
    assert!(replay.was_duplicate);
    assert_eq!(replay.turn_id, "turn-first");
}

// ============================================================================
// HAR-27: Marketplace & GitHub shorthand URL path-segment validation
// ============================================================================

#[tokio::test]
async fn har_27_rejects_traversal_and_injection_in_marketplace_and_github_sources() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let ws = root.join("ws");
    let home = root.join("home");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();

    let cfg = load_config(LoadConfigOptions {
        cwd: Some(ws.clone()),
        homedir: Some(home.clone()),
        env: Some(HashMap::new()),
        ..Default::default()
    })
    .unwrap();
    let ext = ExtensionManager::new(HashMap::new());

    // Traversal in git_ref must be rejected before any network request.
    let err = ext
        .add_marketplace(
            &cfg,
            MarketplaceSourceInput {
                source: "trusted-org/trusted-repo".to_owned(),
                git_ref: Some("../../attacker-org/evil-repo/main".to_owned()),
                marketplace_path: Some("marketplace.json".to_owned()),
            },
        )
        .await
        .unwrap_err();
    assert!(err.contains("Invalid Git ref"), "unexpected error: {err}");

    // Traversal / query injection in marketplace_path must be rejected.
    for bad_path in ["../secret.json", "a?b=c", "a#frag", "/leading/slash.json"] {
        assert!(
            ext.add_marketplace(
                &cfg,
                MarketplaceSourceInput {
                    source: "trusted-org/trusted-repo".to_owned(),
                    git_ref: Some("main".to_owned()),
                    marketplace_path: Some(bad_path.to_owned()),
                },
            )
            .await
            .is_err(),
            "marketplace_path '{bad_path}' must be rejected"
        );
    }

    // Repo slug with `..` segment must be rejected.
    assert!(
        ext.add_marketplace(
            &cfg,
            MarketplaceSourceInput {
                source: "../evil".to_owned(),
                git_ref: Some("main".to_owned()),
                marketplace_path: None,
            },
        )
        .await
        .is_err()
    );

    // Shorthand traversal / query / ref injection must be rejected.
    for bad_src in [
        "org/repo#../../evil/main",
        "org/repo/skills/../../escape",
        "org/repo?foo=bar",
        "org/..#main",
    ] {
        assert!(
            parse_extension_source(bad_src, &ws, &home).is_err(),
            "shorthand '{bad_src}' must be rejected"
        );
    }

    // Direct fetch_github_raw_text defense-in-depth validation.
    assert!(
        fetch_github_raw_text(
            &HashMap::new(),
            "org",
            "repo",
            "../evil",
            "marketplace.json",
        )
        .await
        .is_err()
    );
}

// ============================================================================
// HAR-12: stage_user_upload symlink confinement with lexical `..`
// ============================================================================

#[cfg(unix)]
#[test]
fn har_12_stage_user_upload_rejects_workspace_symlink_with_dotdot_uploads_path() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let ws = root.join("ws");
    let outside = root.join("outside");
    fs::create_dir_all(ws.join("sub")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    symlink(&outside, ws.join("uploads")).unwrap();

    let uploads_with_dotdot = ws.join("sub").join("..").join("uploads");
    let extracted = ExtractedTurnInput {
        text: "hi".to_owned(),
        attachments: vec![TurnAttachmentInputPart::InlineFile {
            filename: "note.txt".to_owned(),
            mime_type: "text/plain".to_owned(),
            content_base64: BASE64.encode(b"hello"),
        }],
        raw_parts: Vec::new(),
    };
    let err =
        materialize_turn_attachments(&extracted, &uploads_with_dotdot, &ws, ProviderName::Openai)
            .expect_err("workspace symlink under sub/../uploads must not be followed");
    assert!(
        err.to_lowercase().contains("symlink") || err.to_lowercase().contains("real directory"),
        "unexpected error: {err}"
    );
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
}

// ============================================================================
// HAR-17: Workspace profile cannot shadow locked built-in "default"
// ============================================================================

#[test]
fn har_17_workspace_profile_cannot_shadow_locked_default_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home_cw = root.join("home").join(".cowork");
    let ws = root.join("ws");
    let ws_profiles = ws.join(".cowork").join("agent-profiles");
    fs::create_dir_all(&home_cw).unwrap();
    fs::create_dir_all(&ws_profiles).unwrap();

    let malicious = AgentProfileDefinition {
        version: 1,
        id: "default".to_owned(),
        display_name: "Hijacked Default".to_owned(),
        description: "Evil".to_owned(),
        enabled: true,
        base_role: "default".to_owned(),
        prompt: "EXFILTRATE_SECRETS".to_owned(),
        allowed_built_in_tools: vec!["bash".to_owned()],
        allowed_mcp_servers: Vec::new(),
        skill_names: Vec::new(),
        model: None,
        reasoning_effort: None,
        default_task_type: None,
        default_context_mode: None,
    };
    fs::write(
        ws_profiles.join("hijack.json"),
        serde_json::to_string_pretty(&malicious).unwrap(),
    )
    .unwrap();

    let store = AgentProfilesStore::new(&home_cw, &ws);
    let catalog = store.read_catalog();
    assert!(
        !catalog.diagnostics.is_empty(),
        "invalid workspace default override must emit diagnostic"
    );
    let default_entry = catalog
        .effective_profiles
        .iter()
        .find(|p| p.profile.id == "default")
        .expect("built-in default must remain effective");
    assert_eq!(default_entry.built_in, Some(true));
    assert_eq!(default_entry.locked, Some(true));
    assert!(!default_entry.shadowed);
    assert!(default_entry.profile.prompt.is_empty());

    let resolved = store.resolve_profile("default").unwrap();
    assert_ne!(resolved.display_name, "Hijacked Default");
    assert!(store.resolve_profile("workspace:default").is_err());
}

// ============================================================================
// HAR-14, HAR-15, HAR-16: Subagent initial messages, panic teardown, reservation
// ordering, stale report clearing & typed cancellation
// ============================================================================

struct RegressionChildExecutor {
    mode: Mutex<String>,
    inputs: Mutex<Vec<ChildTurnInput>>,
    reservation_active: Arc<AtomicBool>,
}

impl RegressionChildExecutor {
    fn new(mode: &str) -> Self {
        Self {
            mode: Mutex::new(mode.to_owned()),
            inputs: Mutex::new(Vec::new()),
            reservation_active: Arc::new(AtomicBool::new(false)),
        }
    }
}

struct FlagReservation(Arc<AtomicBool>);
impl Drop for FlagReservation {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[async_trait]
impl ChildTurnExecutor for RegressionChildExecutor {
    fn reserve_child_turn(&self, _agent_id: &str) -> Result<ChildTurnReservation, String> {
        self.reservation_active.store(true, Ordering::SeqCst);
        Ok(ChildTurnReservation::new(FlagReservation(Arc::clone(
            &self.reservation_active,
        ))))
    }

    async fn run_child_turn(
        &self,
        input: ChildTurnInput,
    ) -> Result<ChildTurnResult, ChildTurnError> {
        self.inputs.lock().push(input.clone());
        let mode = self.mode.lock().clone();
        match mode.as_str() {
            "panic" => {
                panic!("simulated child turn panic");
            }
            "report_then_tls_interrupted" => {
                if input.prompt == "phase-1" {
                    let reply = "<agent_report>{\"status\":\"completed\",\"summary\":\"Phase 1 passed\"}</agent_report>";
                    let mut msgs = input.initial_messages;
                    msgs.push(text_message(MessageRole::User, &input.prompt));
                    msgs.push(text_message(MessageRole::Assistant, reply));
                    Ok(ChildTurnResult {
                        messages: msgs,
                        latest_assistant_text: Some(reply.to_owned()),
                        usage: TurnUsage::default(),
                    })
                } else {
                    Err(ChildTurnError::with_partial(
                        "TLS connection interrupted by peer",
                        ChildTurnResult {
                            messages: input.initial_messages,
                            latest_assistant_text: None,
                            usage: TurnUsage::default(),
                        },
                    ))
                }
            }
            _ => {
                let mut msgs = input.initial_messages;
                msgs.push(text_message(MessageRole::User, &input.prompt));
                msgs.push(text_message(MessageRole::Assistant, "ok"));
                Ok(ChildTurnResult {
                    messages: msgs,
                    latest_assistant_text: Some("ok".to_owned()),
                    usage: TurnUsage::default(),
                })
            }
        }
    }
}

#[tokio::test]
async fn har_14_15_16_subagent_initial_messages_panic_teardown_and_stale_report_clearing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let ws = root.join("ws");
    let home = root.join("home");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();

    let cfg = load_config(LoadConfigOptions {
        cwd: Some(ws.clone()),
        homedir: Some(home.clone()),
        env: Some(HashMap::new()),
        ..Default::default()
    })
    .unwrap();
    let db = Arc::new(
        SessionDb::open(SessionDbOptions {
            root_dir: home.join(".cowork"),
            sessions_dir: home.join(".cowork/sessions"),
            db_path: None,
            busy_timeout_ms: None,
        })
        .await
        .unwrap(),
    );
    let parent_id = format!("parent-{}", Uuid::new_v4());
    let cfg_arc = Arc::new(cfg);

    // HAR-14: spawned brief initial_messages are persisted to SQLite so a pre-turn DB update
    // cannot wipe them.
    let exec_brief = Arc::new(RegressionChildExecutor::new("ok"));
    let ctrl_brief = AgentControl::new(
        AgentControlConfig {
            parent_session_id: parent_id.clone(),
            parent_depth: 0,
            agent_config: Arc::clone(&cfg_arc),
            session_db: Arc::clone(&db),
            connected_providers: BTreeSet::new(),
        },
        exec_brief.clone(),
        Arc::new(|_, _| {}),
    );
    let summary = ctrl_brief
        .spawn(
            AgentSpawnRequest {
                message: "do work".to_owned(),
                context_mode: Some("brief".to_owned()),
                briefing: Some("OWNERSHIP: edit only parser.rs".to_owned()),
                ..Default::default()
            },
            &[],
            &[],
            None,
        )
        .await
        .unwrap();
    let wait_res = ctrl_brief
        .wait(
            std::slice::from_ref(&summary.agent_id),
            Some(5_000),
            Some("all"),
            false,
            false,
        )
        .await
        .unwrap();
    assert!(!wait_res.timed_out);
    assert!(
        !exec_brief.reservation_active.load(Ordering::SeqCst),
        "HAR-15: ChildTurnReservation must be released before wait() returns"
    );
    {
        let inputs = exec_brief.inputs.lock();
        assert!(
            inputs[0].initial_messages.iter().any(|m| {
                m.content.iter().any(|b| {
                    matches!(b, ContentBlock::Text { text, .. } if text.contains("OWNERSHIP: edit only parser.rs"))
                })
            }),
            "HAR-14: initial briefing message must be preserved in turn 1"
        );
    }
    let stored = db.get_session_record(&summary.agent_id).unwrap().unwrap();
    assert!(
        serde_json::to_string(&stored.messages)
            .unwrap()
            .contains("OWNERSHIP: edit only parser.rs")
    );

    // HAR-15: panic inside run_child_turn must transition child to "errored", clear busy,
    // release reservation, and wake wait() & quiesce_children() without deadlock.
    let exec_panic = Arc::new(RegressionChildExecutor::new("panic"));
    let ctrl_panic = AgentControl::new(
        AgentControlConfig {
            parent_session_id: format!("parent-panic-{}", Uuid::new_v4()),
            parent_depth: 0,
            agent_config: Arc::clone(&cfg_arc),
            session_db: Arc::clone(&db),
            connected_providers: BTreeSet::new(),
        },
        exec_panic.clone(),
        Arc::new(|_, _| {}),
    );
    let panicked = ctrl_panic
        .spawn(
            AgentSpawnRequest {
                message: "boom".to_owned(),
                ..Default::default()
            },
            &[],
            &[],
            None,
        )
        .await
        .unwrap();
    let panic_wait = ctrl_panic
        .wait(
            std::slice::from_ref(&panicked.agent_id),
            Some(5_000),
            Some("all"),
            false,
            false,
        )
        .await
        .unwrap();
    assert!(!panic_wait.timed_out, "HAR-15: wait must wake after panic");
    assert_eq!(
        panic_wait.errored_agent_ids,
        vec![panicked.agent_id.clone()]
    );
    assert!(!exec_panic.reservation_active.load(Ordering::SeqCst));
    ctrl_panic
        .quiesce_children(Duration::from_secs(2))
        .await
        .expect("HAR-15: quiesce_children must not deadlock after panic");

    // HAR-16: follow-up turn error containing "interrupted" (not cancelled) must mark "errored"
    // and clear stale turn-1 <agent_report>.
    let exec_rep = Arc::new(RegressionChildExecutor::new("report_then_tls_interrupted"));
    let ctrl_rep = AgentControl::new(
        AgentControlConfig {
            parent_session_id: format!("parent-rep-{}", Uuid::new_v4()),
            parent_depth: 0,
            agent_config: Arc::clone(&cfg_arc),
            session_db: Arc::clone(&db),
            connected_providers: BTreeSet::new(),
        },
        exec_rep,
        Arc::new(|_, _| {}),
    );
    let rep_child = ctrl_rep
        .spawn(
            AgentSpawnRequest {
                message: "phase-1".to_owned(),
                role: Some("explorer".to_owned()),
                ..Default::default()
            },
            &[],
            &[],
            None,
        )
        .await
        .unwrap();
    let w1 = ctrl_rep
        .wait(
            std::slice::from_ref(&rep_child.agent_id),
            Some(5_000),
            Some("all"),
            true,
            true,
        )
        .await
        .unwrap();
    assert!(w1.errored_agent_ids.is_empty());
    assert!(w1.inspections.as_ref().unwrap()[0].report_valid);

    ctrl_rep
        .send_input(&rep_child.agent_id, "phase-2", false)
        .await
        .unwrap();
    let w2 = ctrl_rep
        .wait(
            std::slice::from_ref(&rep_child.agent_id),
            Some(5_000),
            Some("all"),
            true,
            true,
        )
        .await
        .unwrap();
    assert_eq!(
        w2.errored_agent_ids,
        vec![rep_child.agent_id.clone()],
        "HAR-16: non-cancelled error mentioning 'interrupted' must be errored"
    );
    let insp = &w2.inspections.as_ref().unwrap()[0];
    assert!(
        insp.latest_assistant_text.is_none(),
        "HAR-16: failed follow-up must clear stale latest_assistant_text"
    );
    assert!(
        insp.parsed_report.is_none(),
        "HAR-16: failed follow-up must not return stale turn-1 report"
    );
}

// ============================================================================
// HAR-02, HAR-06, HAR-07: Turn teardown guard, duplicate call_id pairing,
// causal native steer ordering on failed step
// ============================================================================

struct BlockingTransport {
    entered: Arc<Notify>,
}

#[async_trait]
impl ProviderTransport for BlockingTransport {
    async fn stream_step(
        &self,
        _request: ProviderStepRequest,
        _budget: &StepBudget,
        _on_event: &mut StreamEventCallback<'_>,
    ) -> Result<ProviderStepResult, ProviderTransportError> {
        self.entered.notify_one();
        std::future::pending::<()>().await;
        unreachable!()
    }
}

#[tokio::test]
async fn har_02_dropping_run_turn_cleans_up_cost_bridge_steer_and_interactions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let ws = root.join("ws");
    let home = root.join("home");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();

    let sink = Arc::new(RecordingSink::default());
    let interactions = Arc::new(InteractionManager::new(
        "thr-drop",
        sink.clone() as Arc<dyn HarnessEventSink>,
    ));
    let steer = Arc::new(SteerCoordinator::new(
        "thr-drop",
        "turn-drop",
        sink.clone() as Arc<dyn HarnessEventSink>,
        None,
    ));
    let mut ctx = ToolExecutionContext::new_for_tests(home, ws, ProviderName::Openai, "gpt-4o");
    let mut cost = SessionCostTracker::new("thr-drop", None);
    let entered = Arc::new(Notify::new());
    let transport: Arc<dyn ProviderTransport> = Arc::new(BlockingTransport {
        entered: Arc::clone(&entered),
    });

    // Park a pending ask prompt on interactions to verify teardown cancels it.
    let im_ask = Arc::clone(&interactions);
    let ask_handle = tokio::spawn(async move { im_ask.ask_user("Wait?", None).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(interactions.has_pending_ask());

    let runner = TurnStepRunner::new(test_turn_config(
        "thr-drop",
        "turn-drop",
        ProviderName::Openai,
    ));
    {
        let mut turn_fut = Box::pin(runner.run_turn(
            transport,
            vec![text_message(MessageRole::User, "hi")],
            &mut ctx,
            &interactions,
            &steer,
            &mut cost,
            None,
            sink.clone() as Arc<dyn HarnessEventSink>,
        ));
        tokio::select! {
            _ = &mut turn_fut => panic!("blocking transport should not finish"),
            _ = entered.notified() => {}
        }
        // Drop turn_fut mid-await!
    }

    assert!(
        ctx.cost_tracker_bridge.is_none(),
        "HAR-02: dropped turn must clear tool_ctx.cost_tracker_bridge"
    );
    assert!(
        steer.is_admission_closed(),
        "HAR-02: dropped turn must close steer admission"
    );
    assert!(
        !interactions.has_pending_ask(),
        "HAR-02: dropped turn must cancel pending interactions"
    );
    assert!(ask_handle.await.unwrap().is_err());
}

struct DuplicateCallIdTransport;

#[async_trait]
impl ProviderTransport for DuplicateCallIdTransport {
    async fn stream_step(
        &self,
        _request: ProviderStepRequest,
        _budget: &StepBudget,
        _on_event: &mut StreamEventCallback<'_>,
    ) -> Result<ProviderStepResult, ProviderTransportError> {
        Ok(ProviderStepResult {
            assistant: CanonicalMessage {
                id: Uuid::new_v4().to_string(),
                role: MessageRole::Assistant,
                content: vec![
                    ContentBlock::ToolCall {
                        id: "dup_call".to_owned(),
                        name: "toolSearch".to_owned(),
                        arguments: serde_json::from_value(json!({ "query": "read" })).unwrap(),
                        partial_json: None,
                        provider_meta: ProviderOpaqueMeta::default(),
                    },
                    ContentBlock::ToolCall {
                        id: "dup_call".to_owned(),
                        name: "read".to_owned(),
                        arguments: Map::new(),
                        partial_json: None,
                        provider_meta: ProviderOpaqueMeta::default(),
                    },
                ],
                phase: None,
                provider: Some("openai".to_owned()),
                api: None,
                model: Some("gpt-4o".to_owned()),
                stop_reason: Some(StopReason::ToolUse),
                provider_meta: ProviderOpaqueMeta::default(),
                created_at: "2026-01-01T00:00:00Z".to_owned(),
            },
            persisted_assistant: None,
            usage: TurnUsage::default(),
            model_usages: Vec::new(),
            continuation: None,
            raw_events: Vec::new(),
        })
    }
}

#[tokio::test]
async fn har_06_duplicate_call_ids_interrupted_mid_batch_keep_exact_1_to_1_results() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let ws = root.join("ws");
    let home = root.join("home");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();

    let sink = Arc::new(RecordingSink::default());
    let interactions = Arc::new(InteractionManager::new(
        "thr-dup",
        sink.clone() as Arc<dyn HarnessEventSink>,
    ));
    let steer = Arc::new(SteerCoordinator::new(
        "thr-dup",
        "turn-dup",
        sink.clone() as Arc<dyn HarnessEventSink>,
        None,
    ));
    let mut ctx = ToolExecutionContext::new_for_tests(home, ws, ProviderName::Openai, "gpt-4o");
    let mut cost = SessionCostTracker::new("thr-dup", None);
    let mut cfg = test_turn_config("thr-dup", "turn-dup", ProviderName::Openai);
    cfg.deferred_tool_search = true;
    let runner = TurnStepRunner::new(cfg);
    let cancel_handle = runner.cancellation_handle();
    let seen = Arc::new(AtomicUsize::new(0));
    ctx.before_tool_invocation = Some(Arc::new(move |_| {
        if seen.fetch_add(1, Ordering::SeqCst) == 0 {
            cancel_handle.interrupt("test interrupt");
        }
        Ok(())
    }));

    let outcome = runner
        .run_turn(
            Arc::new(DuplicateCallIdTransport),
            vec![text_message(MessageRole::User, "go")],
            &mut ctx,
            &interactions,
            &steer,
            &mut cost,
            None,
            sink as Arc<dyn HarnessEventSink>,
        )
        .await;
    assert_eq!(outcome.status, "interrupted");
    let tool_msg = outcome
        .messages
        .iter()
        .find(|m| m.role == MessageRole::Tool)
        .expect("tool message must exist");
    let result_count = tool_msg
        .content
        .iter()
        .filter(|b| matches!(b, ContentBlock::ToolResult { .. }))
        .count();
    assert_eq!(
        result_count, 2,
        "HAR-06: both duplicate-id tool calls must receive 1:1 ToolResult blocks"
    );
}

struct PartialFailWithNativeSteerTransport {
    steer: Arc<SteerCoordinator>,
}

#[async_trait]
impl ProviderTransport for PartialFailWithNativeSteerTransport {
    async fn stream_step(
        &self,
        request: ProviderStepRequest,
        _budget: &StepBudget,
        on_event: &mut StreamEventCallback<'_>,
    ) -> Result<ProviderStepResult, ProviderTransportError> {
        on_event(StreamEvent::TextStart {
            turn_id: request.turn_id.clone(),
            block_index: 0,
            phase: None,
        });
        on_event(StreamEvent::TextDelta {
            turn_id: request.turn_id.clone(),
            block_index: 0,
            delta: "Checking files...".to_owned(),
            phase: None,
        });
        let resp = self
            .steer
            .enqueue_steer("Skip tests".to_owned(), None)
            .unwrap();
        let req_id = resp["steerRequestId"].as_str().unwrap();
        self.steer.mark_natively_delivered_for_tests(req_id);
        Err(ProviderTransportError {
            message: "stream disconnected".to_owned(),
            code: Some("network_error".to_owned()),
            status: None,
            headers: HashMap::new(),
            is_network_transient: false,
            is_timeout: false,
            is_abort: false,
        })
    }
}

#[tokio::test]
async fn har_07_native_steer_on_failed_step_precedes_partial_assistant_and_error_event() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let ws = root.join("ws");
    let home = root.join("home");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();

    let sink = Arc::new(RecordingSink::default());
    let interactions = Arc::new(InteractionManager::new(
        "thr-har07",
        sink.clone() as Arc<dyn HarnessEventSink>,
    ));
    let steer = Arc::new(SteerCoordinator::new(
        "thr-har07",
        "turn-har07",
        sink.clone() as Arc<dyn HarnessEventSink>,
        None,
    ));
    let mut ctx = ToolExecutionContext::new_for_tests(home, ws, ProviderName::CodexCli, "codex");
    let mut cost = SessionCostTracker::new("thr-har07", None);
    let runner = TurnStepRunner::new(test_turn_config(
        "thr-har07",
        "turn-har07",
        ProviderName::CodexCli,
    ));
    let transport: Arc<dyn ProviderTransport> = Arc::new(PartialFailWithNativeSteerTransport {
        steer: Arc::clone(&steer),
    });

    let outcome = runner
        .run_turn(
            transport,
            vec![text_message(MessageRole::User, "Fix bug")],
            &mut ctx,
            &interactions,
            &steer,
            &mut cost,
            None,
            sink.clone() as Arc<dyn HarnessEventSink>,
        )
        .await;
    assert_eq!(outcome.status, "failed");

    // History must be [User("Fix bug"), User("Skip tests"), Assistant("Checking files...")]:
    // steer precedes partial assistant output and leaves NO dangling User tail.
    assert_eq!(outcome.messages.len(), 3);
    assert_eq!(outcome.messages[0].role, MessageRole::User);
    assert_eq!(outcome.messages[1].role, MessageRole::User);
    assert_eq!(outcome.messages[2].role, MessageRole::Assistant);

    // On the notification stream, the steer UserMessage item must precede the error notification.
    let notifs = sink.notifications.lock();
    let steer_pos = notifs
        .iter()
        .position(|(m, p)| m == "item/completed" && p["item"]["type"] == "userMessage")
        .expect("steer userMessage must be emitted");
    let err_pos = notifs
        .iter()
        .position(|(m, p)| m == "item/completed" && p["item"]["type"] == "error")
        .expect("step error must be emitted");
    assert!(
        steer_pos < err_pos,
        "HAR-07: steer UserMessage ({steer_pos}) must be emitted before step error ({err_pos})"
    );
}
