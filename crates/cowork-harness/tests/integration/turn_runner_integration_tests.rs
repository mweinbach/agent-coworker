use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use cowork_config::sync::Mutex;
use cowork_config::{LoadConfigOptions, ProviderName, load_config};
use cowork_harness::{
    HarnessEventSink, InteractionManager, MemoryGenerator, SteerCoordinator,
    SystemPromptBuildOptions, TurnIdempotencyLedger, TurnRunConfig, TurnStepRunner,
    build_layered_system_prompt, generate_heuristic_session_title, generate_remote_session_title,
    installed_plugin_catalog, materialize_turn_attachments,
    resolve_turn_references_with_plugin_catalog,
};
use cowork_inference::{
    BudgetThresholds, CanonicalMessage, ContentBlock, MessageRole, ProviderContinuationState,
    ProviderOpaqueMeta, ProviderTransportError, SessionCostTracker, StepBudget, StopReason,
    StreamEvent, TurnUsage,
};
use cowork_protocol::TurnInput;
use cowork_providers::{
    ProviderStepRequest, ProviderStepResult, ProviderTransport, StreamEventCallback,
};
use cowork_storage::{MemoryScope, MemoryStore, SessionTitleSource};
use cowork_tools::{ASK_SKIP_TOKEN, ToolExecutionContext, discover_skills};
use serde_json::{Value, json};
use uuid::Uuid;

/// Whether `pid` is still running. A zombie (`Z`) has already been killed and only awaits
/// reaping by its (re)parent, which can lag in minimal containers whose PID 1 reaps lazily.
#[cfg(unix)]
fn process_running(pid: i32) -> bool {
    if unsafe { libc::kill(pid, 0) } != 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        let state = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| {
                stat.rsplit_once(')')
                    .map(|(_, rest)| rest.trim_start().to_owned())
            })
            .and_then(|rest| rest.chars().next());
        if matches!(state, Some('Z' | 'X')) {
            return false;
        }
    }
    true
}

/// Host PIDs of live (non-zombie) processes whose argv is exactly `argv`. When `bwrap` is
/// usable the Bash tool runs in its own PID namespace, so the `$!` the sandboxed shell reports
/// is a namespace PID that means nothing on the host; Linux finds the process by its command
/// line instead.
#[cfg(target_os = "linux")]
fn live_pids_with_argv(argv: &[&str]) -> Vec<i32> {
    let mut expected = argv.join("\0");
    expected.push('\0');
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| {
            fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|cmd| cmd == expected.as_bytes())
                && process_running(*pid)
        })
        .collect()
}

/// Per-test scratch base: the canonical `/private/tmp` Seatbelt scratch root on macOS, the
/// platform temp dir (`/tmp` on Linux) elsewhere.
fn test_temp_base() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from("/private/tmp")
    } else {
        std::env::temp_dir()
    }
}

fn isolated_dirs(prefix: &str) -> (PathBuf, PathBuf) {
    let root = test_temp_base().join(format!("cowork-harness-{prefix}-{}", Uuid::new_v4()));
    let home = root.join("home");
    let ws = root.join("workspace");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();
    (
        fs::canonicalize(home).unwrap(),
        fs::canonicalize(ws).unwrap(),
    )
}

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

type ScriptedStepFn = Box<
    dyn FnOnce(
            ProviderStepRequest,
            &mut dyn FnMut(StreamEvent),
        ) -> Result<ProviderStepResult, ProviderTransportError>
        + Send,
>;

struct ScriptedTransport {
    step_counter: AtomicUsize,
    steps: Mutex<Vec<ScriptedStepFn>>,
}

impl ScriptedTransport {
    fn new(steps: Vec<ScriptedStepFn>) -> Self {
        Self {
            step_counter: AtomicUsize::new(0),
            steps: Mutex::new(steps),
        }
    }
}

#[async_trait]
impl ProviderTransport for ScriptedTransport {
    async fn stream_step(
        &self,
        req: ProviderStepRequest,
        budget: &StepBudget,
        on_event: &mut StreamEventCallback<'_>,
    ) -> Result<ProviderStepResult, ProviderTransportError> {
        if budget.cancellation_token().is_cancelled() {
            return Err(ProviderTransportError::aborted("aborted"));
        }
        self.step_counter.fetch_add(1, Ordering::SeqCst);
        let handler = {
            let mut guard = self.steps.lock();
            if guard.is_empty() {
                return Err(ProviderTransportError::protocol(
                    "no scripted steps remaining",
                ));
            }
            guard.remove(0)
        };
        handler(req, on_event)
    }
}

fn assistant_msg(blocks: Vec<ContentBlock>) -> CanonicalMessage {
    CanonicalMessage {
        id: Uuid::new_v4().to_string(),
        role: MessageRole::Assistant,
        content: blocks,
        phase: None,
        provider: Some("openai".to_owned()),
        api: None,
        model: Some("gpt-5.4".to_owned()),
        stop_reason: Some(StopReason::Stop),
        provider_meta: ProviderOpaqueMeta::default(),
        created_at: "2026-10-30T12:00:00.000Z".to_owned(),
    }
}

#[test]
fn layered_system_prompt_assembles_agents_claude_workspace_map_skills_and_mentions() {
    let (home, ws) = isolated_dirs("prompt");
    let cowork_home = home.join(".cowork");

    fs::write(ws.join("AGENTS.md"), "Always follow AGENTS instructions.\n").unwrap();
    fs::write(ws.join("CLAUDE.md"), "Also honor CLAUDE guidelines.\n").unwrap();
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::write(ws.join("src/main.rs"), "fn main() {}\n").unwrap();

    // Skill + Plugin
    let skill_dir = ws.join(".cowork/skills/lint-helper");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: lint-helper\ndescription: Run workspace lints\n---\nUse `cargo clippy`.\n",
    )
    .unwrap();

    // A catalog plugin (manifest only; no PLUGIN.md / README.md needed).
    let plugin_dir = cowork_home.join("plugins/github-sync");
    fs::create_dir_all(plugin_dir.join(".cowork-plugin")).unwrap();
    fs::write(
        plugin_dir.join(".cowork-plugin/plugin.json"),
        r#"{ "name": "github-sync", "interface": { "displayName": "GitHub Sync" } }"#,
    )
    .unwrap();
    let cfg = load_config(LoadConfigOptions {
        cwd: Some(ws.clone()),
        homedir: Some(home.clone()),
        built_in_dir: Some(home.join("builtin")),
        env: Some(
            [
                ("HOME".to_owned(), home.to_string_lossy().into_owned()),
                (
                    "COWORK_HOME_OVERRIDE".to_owned(),
                    cowork_home.to_string_lossy().into_owned(),
                ),
            ]
            .into_iter()
            .collect(),
        ),
    })
    .unwrap();

    let skills = discover_skills(None, &cowork_home, &ws);
    let mentions = resolve_turn_references_with_plugin_catalog(
        "Please run @lint-helper and configure @github-sync now",
        &[],
        &skills,
        || installed_plugin_catalog(&cfg),
    );
    assert_eq!(mentions.injected_skill_blocks.len(), 1);
    assert!(mentions.injected_skill_blocks[0].contains("cargo clippy"));
    assert_eq!(mentions.referenced_plugins.len(), 1);
    assert_eq!(mentions.referenced_plugins[0].name, "github-sync");

    let prompt = build_layered_system_prompt(&SystemPromptBuildOptions {
        prompts_dir: None,
        prompt_template: None,
        working_directory: ws.clone(),
        output_directory: ws.join("output"),
        uploads_directory: ws.join("uploads"),
        cowork_home: cowork_home.clone(),
        provider: ProviderName::Openai,
        model: "gpt-5.4".to_owned(),
        sandbox_mode_label: "workspace-write".to_owned(),
        network_enabled: true,
        available_skills: skills,
        memory_section: Some("Remember: zero warnings.".to_owned()),
        task_context_section: None,
        workspace_context: Some(json!({ "activeFile": "src/main.rs" })),
        harness_context: Some(json!({ "locale": "en-US" })),
        referenced_plugins: mentions.referenced_plugins,
        deferred_tool_search_enabled: true,
        code_mode_enabled: false,
        runtime_summary: None,
        template_context: Default::default(),
    });

    assert!(prompt.contains("Always follow AGENTS instructions."));
    // CLAUDE.md is only a fallback; AGENTS.md in the same directory supersedes it.
    assert!(!prompt.contains("Also honor CLAUDE guidelines."));
    assert!(prompt.contains("## Workspace Map"));
    assert!(prompt.contains("src/"));
    assert!(prompt.contains("## Skill Loading Policy"));
    assert!(prompt.contains("## Shell Execution Policy"));
    assert!(prompt.contains("## Office and PDF Files"));
    assert!(prompt.contains("lint-helper"));
    assert!(prompt.contains("Remember: zero warnings."));
    assert!(prompt.contains("## Active Workspace Context"));
    assert!(prompt.contains("## Active Harness Context"));
    assert!(prompt.contains("## Referenced Plugins"));
    assert!(prompt.contains("- GitHub Sync\n"));
    assert!(prompt.contains("toolSearch"));

    let _ = fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn idempotency_ledger_and_multimodal_attachments_stage_and_rollback_cleanly() {
    let (_home, ws) = isolated_dirs("attach");
    let uploads = ws.join("uploads");
    fs::create_dir_all(&uploads).unwrap();

    // 1. Idempotency ledger + journal hydration
    let ledger = TurnIdempotencyLedger::new();
    ledger.hydrate_from_journal_payload(&json!({
        "clientMessageId": "msg-hydrated",
        "turnId": "turn-001",
        "payloadFingerprint": TurnIdempotencyLedger::fingerprint_input("hello", &[])
    }));
    let dup = ledger
        .check_or_record("msg-hydrated", "turn-999", "hello", &[])
        .unwrap();
    assert_eq!(dup.turn_id, "turn-001");
    assert!(dup.was_duplicate);

    let conflict = ledger.check_or_record("msg-hydrated", "turn-999", "different text", &[]);
    assert!(
        conflict.is_err(),
        "reused clientMessageId with different text must conflict"
    );

    // 2. Inline PNG + PDF attachments materialize into `uploads/User Uploads/`
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4//8/AwAI/AL+X6ixAAAAAElFTkSuQmCC";
    let input = TurnInput::Parts(vec![
        json!({ "type": "text", "text": "Inspect this image" }),
        json!({
            "type": "file",
            "filename": "chart.png",
            "mimeType": "image/png",
            "contentBase64": png_b64
        }),
    ]);
    let extracted = input.extract_payload().unwrap();
    let materialized =
        materialize_turn_attachments(&extracted, &uploads, &ws, ProviderName::Openai).unwrap();
    assert_eq!(materialized.staged_files.len(), 1);
    assert!(materialized.staged_files[0].exists());
    assert!(materialized.staged_files[0].starts_with(uploads.join("User Uploads")));
    assert!(
        materialized
            .content_blocks
            .iter()
            .any(|b| matches!(b, ContentBlock::Media { .. }))
    );

    // Rollback cleans staged files if pre-turn validation aborts
    let staged_path = materialized.staged_files[0].clone();
    materialized.rollback();
    assert!(!staged_path.exists());

    let _ = fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn turn_step_runner_drives_multi_step_tools_mid_turn_steer_deferred_search_and_cost_budget() {
    let (home, ws) = isolated_dirs("runner");
    fs::write(ws.join("target.txt"), "secret-value-42\n").unwrap();

    let sink = Arc::new(RecordingSink::default());
    let interactions = Arc::new(InteractionManager::new("thread-1", sink.clone()));
    let steer = Arc::new(SteerCoordinator::new(
        "thread-1",
        "turn-1",
        sink.clone(),
        None,
    ));

    // Queue a steer message before step 2 so TurnStepRunner injects it at step boundary
    let steer_clone = Arc::clone(&steer);
    let transport = Arc::new(ScriptedTransport::new(vec![
        // Step 1: Model searches deferred catalog via `toolSearch`, then calls `read` via `toolCall`
        Box::new(move |req, emit| {
            // Initial deferred surface only exposes toolSearch + toolCall
            let names: Vec<&str> = req.tools.iter().map(|t| t.name.as_str()).collect();
            assert_eq!(names, vec!["toolSearch", "toolCall"]);

            let call_search_id = "call_s1".to_owned();
            let call_read_id = "call_r1".to_owned();
            emit(StreamEvent::ToolCallStart {
                turn_id: req.turn_id.clone(),
                key: call_search_id.clone(),
                name: "toolSearch".to_owned(),
                initial_args: None,
            });
            emit(StreamEvent::ToolCallEnd {
                turn_id: req.turn_id.clone(),
                key: call_search_id.clone(),
                name: "toolSearch".to_owned(),
                arguments: serde_json::from_value(json!({ "query": "read" })).unwrap(),
                input_digest: None,
                retry_of: None,
            });
            emit(StreamEvent::ToolCallStart {
                turn_id: req.turn_id.clone(),
                key: call_read_id.clone(),
                name: "toolCall".to_owned(),
                initial_args: None,
            });
            emit(StreamEvent::ToolCallEnd {
                turn_id: req.turn_id.clone(),
                key: call_read_id.clone(),
                name: "toolCall".to_owned(),
                arguments: serde_json::from_value(json!({
                    "name": "read",
                    "arguments": { "filePath": "target.txt" }
                }))
                .unwrap(),
                input_digest: None,
                retry_of: None,
            });

            // Queue mid-turn steer while tool execution is about to run!
            steer_clone
                .enqueue_steer(
                    "Also format output in uppercase!".to_owned(),
                    Some("steer-cid-1".to_owned()),
                )
                .unwrap();

            Ok(ProviderStepResult {
                assistant: assistant_msg(vec![
                    ContentBlock::ToolCall {
                        id: call_search_id,
                        name: "toolSearch".to_owned(),
                        arguments: serde_json::from_value(json!({ "query": "read" })).unwrap(),
                        partial_json: None,
                        provider_meta: ProviderOpaqueMeta::default(),
                    },
                    ContentBlock::ToolCall {
                        id: call_read_id,
                        name: "toolCall".to_owned(),
                        arguments: serde_json::from_value(json!({
                            "name": "read",
                            "arguments": { "filePath": "target.txt" }
                        }))
                        .unwrap(),
                        partial_json: None,
                        provider_meta: ProviderOpaqueMeta::default(),
                    },
                ]),
                persisted_assistant: None,
                usage: TurnUsage {
                    prompt_tokens: 1_000,
                    completion_tokens: 500,
                    total_tokens: 1_500,
                    ..Default::default()
                },
                continuation: Some(ProviderContinuationState::OpenAi {
                    model: "gpt-5.4".to_owned(),
                    response_id: "resp_step1".to_owned(),
                    updated_at: "2026-10-30T12:00:01Z".to_owned(),
                    request_fingerprint: String::new(),
                }),
                raw_events: Vec::new(),
                model_usages: Vec::new(),
            })
        }),
        // Step 2: Sees `read` dynamically activated in `req.tools`, sees tool result + injected steer message!
        Box::new(|req, emit| {
            let names: Vec<&str> = req.tools.iter().map(|t| t.name.as_str()).collect();
            assert!(
                names.contains(&"read"),
                "read tool should be dynamically activated after toolSearch: {names:?}"
            );
            let serialized_msgs = serde_json::to_string(&req.messages).unwrap();
            assert!(serialized_msgs.contains("secret-value-42"));
            assert!(serialized_msgs.contains("Also format output in uppercase!"));

            emit(StreamEvent::TextDelta {
                turn_id: req.turn_id.clone(),
                block_index: 0,
                delta: "SECRET-VALUE-42".to_owned(),
                phase: None,
            });
            Ok(ProviderStepResult {
                assistant: assistant_msg(vec![ContentBlock::Text {
                    text: "SECRET-VALUE-42".to_owned(),
                    phase: None,
                    citations: Vec::new(),
                    provider_meta: ProviderOpaqueMeta::default(),
                }]),
                persisted_assistant: None,
                usage: TurnUsage {
                    prompt_tokens: 1_200,
                    completion_tokens: 300,
                    total_tokens: 1_500,
                    ..Default::default()
                },
                continuation: None,
                raw_events: Vec::new(),
                model_usages: Vec::new(),
            })
        }),
    ]));

    let mut tool_ctx = ToolExecutionContext::new_for_tests(
        home.clone(),
        ws.clone(),
        ProviderName::Openai,
        "gpt-5.4",
    );
    tool_ctx.approval_handler = Some(interactions.clone());

    let mut cost_tracker = SessionCostTracker::new(
        "thread-1",
        Some(BudgetThresholds {
            warn_at_usd: Some(0.0001),
            stop_at_usd: Some(10.0),
        }),
    );

    let runner = TurnStepRunner::new(TurnRunConfig {
        thread_id: "thread-1".to_owned(),
        turn_id: "turn-1".to_owned(),
        provider: ProviderName::Openai,
        model_id: "gpt-5.4".to_owned(),
        base_url: None,
        api_key: Some("test-key".to_owned()),
        extra_headers: HashMap::new(),
        system_prompt: "Test system prompt".to_owned(),
        provider_options: Default::default(),
        deferred_tool_search: true,
        max_steps: 10,
        step_timeout_ms: 30_000,
        overflow_threshold_chars: Some(25_000),
        tool_retry_lineage: true,
        initial_user_message: None,
        model_max_retries: None,
    })
    .with_tool_calling(cowork_config::ToolCallingConfig {
        code_mode: false,
        deferred_tool_search: true,
        ..Default::default()
    });

    let initial_messages = vec![CanonicalMessage {
        id: "u1".to_owned(),
        role: MessageRole::User,
        content: vec![ContentBlock::Text {
            text: "Read target.txt".to_owned(),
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
        created_at: "2026-10-30T12:00:00Z".to_owned(),
    }];

    let outcome = runner
        .run_turn(
            transport,
            initial_messages,
            &mut tool_ctx,
            &interactions,
            &steer,
            &mut cost_tracker,
            None,
            sink.clone(),
        )
        .await;

    assert_eq!(outcome.status, "completed");
    assert_eq!(
        outcome.last_assistant_text.as_deref(),
        Some("SECRET-VALUE-42")
    );
    assert!(
        sink.notifications
            .lock()
            .iter()
            .any(|(m, _)| m == "cowork/session/steerAccepted"),
        "expected cowork/session/steerAccepted notification"
    );
    assert!(
        sink.notifications
            .lock()
            .iter()
            .any(|(m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
    );

    let _ = fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn interactions_emit_receipts_and_resolved() {
    let sink = Arc::new(RecordingSink::default());
    let interactions = Arc::new(InteractionManager::new("thread-int", sink.clone()));

    // Test `requestUserInput` empty rejection, `ASK_SKIP_TOKEN`, receipt idempotency, and `-32602` conflict
    let im_ask = Arc::clone(&interactions);
    let ask_fut = tokio::spawn(async move {
        use cowork_tools::ApprovalHandler;
        im_ask.ask_user("Pick a deployment target", None).await
    });

    for _ in 0..50 {
        if !sink.server_requests.lock().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let req_id = sink.server_requests.lock()[0].0.clone();

    // Whitespace-only answer is rejected while keeping prompt alive
    let empty_err = interactions
        .resolve_client_response(&req_id, &json!({ "answer": "   " }))
        .unwrap_err();
    assert_eq!(empty_err.code, -32602);

    // Valid `[skipped]` answer resolves prompt and emits `serverRequest/resolved`
    let receipt1 = interactions
        .resolve_client_response(&req_id, &json!({ "answer": ASK_SKIP_TOKEN }))
        .unwrap();
    assert_eq!(receipt1["status"], json!("applied"));
    assert_eq!(ask_fut.await.unwrap().unwrap(), ASK_SKIP_TOKEN);

    // Duplicate identical response is idempotent
    let receipt2 = interactions
        .resolve_client_response(&req_id, &json!({ "answer": ASK_SKIP_TOKEN }))
        .unwrap();
    assert_eq!(receipt2["status"], json!("already_applied"));

    // Conflicting response for same requestId returns -32602
    let conflict_err = interactions
        .resolve_client_response(&req_id, &json!({ "answer": "different" }))
        .unwrap_err();
    assert_eq!(conflict_err.code, -32602);
    assert!(
        sink.notifications
            .lock()
            .iter()
            .any(|(m, p)| m == "serverRequest/resolved" && p["requestId"] == json!(req_id))
    );
}

#[cfg(unix)]
#[tokio::test]
async fn turn_interrupt_kills_child_process_tree() {
    let (home, ws) = isolated_dirs("interrupt");
    let sink = Arc::new(RecordingSink::default());
    let interactions = Arc::new(InteractionManager::new("thread-int", sink.clone()));
    let pid_file = ws.join("sleep_tree.pid");
    let pid_file_str = pid_file.to_string_lossy().into_owned();
    // A duration unique to this run, so the `sleep` can be found by its command line.
    let sleep_secs = format!(
        "120.{:06}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_micros()
    );
    let sleep_for_turn = sleep_secs.clone();
    let steer = Arc::new(SteerCoordinator::new(
        "thread-int",
        "turn-int",
        sink.clone(),
        None,
    ));
    let transport = Arc::new(ScriptedTransport::new(vec![Box::new(
        move |_req, _emit| {
            Ok(ProviderStepResult {
                assistant: assistant_msg(vec![ContentBlock::ToolCall {
                    id: "call_bash_sleep".to_owned(),
                    name: "bash".to_owned(),
                    arguments: serde_json::from_value(json!({
                        "command": format!("sleep {sleep_for_turn} & echo $! > '{pid_file_str}'; wait")
                    }))
                    .unwrap(),
                    partial_json: None,
                    provider_meta: ProviderOpaqueMeta::default(),
                }]),
                persisted_assistant: None,
                usage: TurnUsage::default(),
                continuation: Some(ProviderContinuationState::OpenAi {
                    model: "gpt-5.4".to_owned(),
                    response_id: "resp_should_be_cleared".to_owned(),
                    updated_at: "2026-10-30T12:00:00Z".to_owned(),
                    request_fingerprint: String::new(),
                }),
                raw_events: Vec::new(),
                model_usages: Vec::new(),
            })
        },
    )]));

    let mut tool_ctx = ToolExecutionContext::new_for_tests(
        home.clone(),
        ws.clone(),
        ProviderName::Openai,
        "gpt-5.4",
    );
    tool_ctx.yolo = true;
    tool_ctx.approval_handler = Some(interactions.clone());

    let runner = Arc::new(TurnStepRunner::new(TurnRunConfig {
        thread_id: "thread-int".to_owned(),
        turn_id: "turn-int".to_owned(),
        provider: ProviderName::Openai,
        model_id: "gpt-5.4".to_owned(),
        base_url: None,
        api_key: Some("test-key".to_owned()),
        extra_headers: HashMap::new(),
        system_prompt: "Test".to_owned(),
        provider_options: Default::default(),
        deferred_tool_search: false,
        max_steps: 5,
        step_timeout_ms: 30_000,
        overflow_threshold_chars: Some(25_000),
        tool_retry_lineage: false,
        initial_user_message: None,
        model_max_retries: None,
    }));

    let cancel_handle = runner.cancellation_handle();
    let interactions_for_turn = Arc::clone(&interactions);
    let sink_for_turn = Arc::clone(&sink);
    let turn_task = tokio::spawn(async move {
        let mut cost = SessionCostTracker::new("thread-int", None);
        runner
            .run_turn(
                transport,
                vec![],
                &mut tool_ctx,
                &interactions_for_turn,
                &steer,
                &mut cost,
                None,
                sink_for_turn,
            )
            .await
    });

    for _ in 0..60 {
        if pid_file.exists()
            && !fs::read_to_string(&pid_file)
                .unwrap_or_default()
                .trim()
                .is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let reported_pid: i32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    #[cfg(target_os = "linux")]
    let child_pids = {
        // `$!` is written as soon as bash forks, possibly before the child has exec'd
        // `sleep`, so give the argv a moment to appear.
        let mut pids = live_pids_with_argv(&["sleep", &sleep_secs]);
        for _ in 0..50 {
            if !pids.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            pids = live_pids_with_argv(&["sleep", &sleep_secs]);
        }
        assert!(
            !pids.is_empty(),
            "sleep {sleep_secs} must be running before the interrupt"
        );
        pids
    };
    #[cfg(not(target_os = "linux"))]
    let child_pids = vec![reported_pid];
    let _ = reported_pid;

    cancel_handle.interrupt("user_interrupted");
    let outcome = turn_task.await.unwrap();
    assert_eq!(outcome.status, "interrupted");
    assert!(
        outcome.updated_continuation.is_none(),
        "cancelled/interrupted turn MUST clear continuation state"
    );

    let mut alive = true;
    for _ in 0..30 {
        if !child_pids.iter().any(|pid| process_running(*pid)) {
            alive = false;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    if alive {
        for pid in &child_pids {
            unsafe {
                let _ = libc::kill(*pid, libc::SIGKILL);
            }
        }
    }
    assert!(
        !alive,
        "child sleep process {child_pids:?} must be killed on turn/interrupt"
    );

    let _ = fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn title_and_memory_generation_from_transcript() {
    let (home, ws) = isolated_dirs("title-memory");
    let heuristic = generate_heuristic_session_title(
        "```rust\nfn main() {}\n```\nFix race condition in WebSocket reconnect handler",
    );
    assert!(!heuristic.is_empty() && heuristic.len() <= 60);

    let manual_preserved = generate_remote_session_title(
        SessionTitleSource::Manual,
        "My Custom Title",
        "Fix race condition",
        None,
    )
    .await;
    assert_eq!(manual_preserved.0, "My Custom Title");
    assert_eq!(manual_preserved.1, SessionTitleSource::Manual);

    let mem_store = MemoryStore::new(
        ws.join(".cowork/memory.sqlite"),
        home.join(".cowork/memory.sqlite"),
    );
    let mem_gen = MemoryGenerator::new();
    let messages_json = vec![
        json!({ "role": "user", "content": [{ "type": "text", "text": "Remember: always use bun run test in this repo." }] }),
        json!({ "role": "assistant", "content": [{ "type": "text", "text": "Noted, we will use bun run test." }] }),
    ];
    let new_cursor = mem_gen
        .maybe_generate_from_transcript(&messages_json, 0, Some(&mem_store), None, None)
        .await
        .unwrap();
    assert_eq!(new_cursor, 2);
    let saved = mem_store.list(Some(MemoryScope::Workspace)).unwrap();
    assert!(!saved.is_empty());

    let _ = fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn canonical_interactions_sequential_ask_budget_events_and_strict_steer_contracts() {
    use cowork_tools::{ApprovalDecisionRequest, ApprovalHandler, StructuredUserQuestion};

    let (home, ws) = isolated_dirs("canonical-wire");
    let sink = Arc::new(RecordingSink::default());
    let interactions = Arc::new(
        InteractionManager::new("thread-canon", sink.clone()).with_file_change_approval(true),
    );

    // 1. Canonical `item/tool/requestUserInput`: single `question`, `options` omitted when None, sequential multi-question!
    let im_seq = Arc::clone(&interactions);
    let seq_fut = tokio::spawn(async move {
        im_seq
            .ask_user_structured(vec![
                StructuredUserQuestion {
                    id: "first_q".to_owned(),
                    header: Some("First".to_owned()),
                    question: "First question?".to_owned(),
                    options: None,
                    is_other: false,
                    is_secret: false,
                },
                StructuredUserQuestion {
                    id: "second_q".to_owned(),
                    header: Some("Second".to_owned()),
                    question: "Second question?".to_owned(),
                    options: Some(vec![cowork_tools::StructuredQuestionOption {
                        label: "optA".to_owned(),
                        description: None,
                    }]),
                    is_other: false,
                    is_secret: false,
                },
            ])
            .await
    });

    for _ in 0..50 {
        if !sink.server_requests.lock().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        sink.server_requests.lock().len(),
        1,
        "multi-question AskUserQuestion must prompt sequentially one request at a time"
    );
    let (q1_id, q1_method, q1_params) = sink.server_requests.lock()[0].clone();
    assert_eq!(q1_method, "item/tool/requestUserInput");
    assert_eq!(q1_params["question"], json!("First question?"));
    assert_eq!(q1_params["requestId"], json!(q1_id));
    assert!(
        q1_params.get("questions").is_none(),
        "must not emit non-canonical questions array: {q1_params}"
    );
    assert!(
        q1_params.get("options").is_none(),
        "None options must be omitted rather than null: {q1_params}"
    );

    interactions
        .resolve_client_response(&q1_id, &json!({ "answer": "ans-1" }))
        .unwrap();

    for _ in 0..50 {
        if sink.server_requests.lock().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (q2_id, q2_method, q2_params) = sink.server_requests.lock()[1].clone();
    assert_eq!(q2_method, "item/tool/requestUserInput");
    assert_eq!(q2_params["question"], json!("Second question?"));
    assert_eq!(q2_params["options"], json!(["optA"]));
    interactions
        .resolve_client_response(&q2_id, &json!({ "answer": "optA" }))
        .unwrap();

    let answers = seq_fut.await.unwrap().unwrap();
    assert_eq!(answers.get("first_q").map(String::as_str), Some("ans-1"));
    assert_eq!(answers.get("second_q").map(String::as_str), Some("optA"));

    // 2. Canonical `approve_command` (no `cwd`, `None` omitted) and `approve_file_change` projected as `item/commandExecution/requestApproval`
    let im_cmd = Arc::clone(&interactions);
    let ws_clone = ws.clone();
    let cmd_fut = tokio::spawn(async move {
        im_cmd
            .approve_command(ApprovalDecisionRequest {
                title: None,
                command: "rm -rf build".to_owned(),
                reason: "matches_dangerous_pattern".to_owned(),
                category: None,
                detail: None,
                cwd: ws_clone,
            })
            .await
    });
    for _ in 0..50 {
        if sink.server_requests.lock().len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (c_id, c_method, c_params) = sink.server_requests.lock()[2].clone();
    assert_eq!(c_method, "item/commandExecution/requestApproval");
    assert_eq!(c_params["requestId"], json!(c_id));
    assert_eq!(c_params["dangerous"], json!(true));
    assert!(
        c_params.get("cwd").is_none(),
        "cwd must be omitted from requestApproval: {c_params}"
    );
    assert!(
        c_params.get("category").is_none() && c_params.get("detail").is_none(),
        "None category/detail must be omitted: {c_params}"
    );
    interactions
        .resolve_client_response(&c_id, &json!({ "approved": true }))
        .unwrap();
    assert!(cmd_fut.await.unwrap().unwrap());

    let im_file = Arc::clone(&interactions);
    let target_file = ws.join("patched.txt");
    let file_fut =
        tokio::spawn(async move { im_file.approve_file_change(&target_file, None).await });
    for _ in 0..50 {
        if sink.server_requests.lock().len() >= 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (f_id, f_method, f_params) = sink.server_requests.lock()[3].clone();
    assert_eq!(
        f_method, "item/commandExecution/requestApproval",
        "approve_file_change must project as item/commandExecution/requestApproval"
    );
    assert_eq!(f_params["category"], json!("filesystem"));
    assert!(f_params.get("cwd").is_none());
    interactions
        .resolve_client_response(&f_id, &json!({ "approved": true }))
        .unwrap();
    assert!(file_fut.await.unwrap().unwrap());

    // 3. Strict `turn/steer` result + unwrapped `cowork/session/steerAccepted`
    let steer = SteerCoordinator::new("thread-canon", "turn-canon", sink.clone(), None);
    let steer_res = steer
        .enqueue_steer(
            "Focus on schema parity".to_owned(),
            Some("cid-s1".to_owned()),
        )
        .unwrap();
    assert!(
        steer_res.get("accepted").is_none() && steer_res.get("alreadyAccepted").is_none(),
        "turn/steer result must not contain undeclared keys: {steer_res}"
    );
    let steer_dup = steer
        .enqueue_steer(
            "Focus on schema parity".to_owned(),
            Some("cid-s1".to_owned()),
        )
        .unwrap();
    assert_eq!(steer_dup["replayed"], json!(true));
    assert!(steer_dup.get("alreadyAccepted").is_none());

    let steer_notif = sink
        .notifications
        .lock()
        .iter()
        .find(|(m, _)| m == "cowork/session/steerAccepted")
        .cloned()
        .expect("expected steerAccepted");
    assert_eq!(steer_notif.1["type"], json!("steer_accepted"));
    assert_eq!(steer_notif.1["sessionId"], json!("thread-canon"));

    // 4. Budget warning & exceeded notifications (`cowork/session/budgetWarning`, `cowork/session/budgetExceeded`)
    let budget_sink = Arc::new(RecordingSink::default());
    let budget_im = Arc::new(InteractionManager::new("thread-b", budget_sink.clone()));
    let budget_steer = Arc::new(SteerCoordinator::new(
        "thread-b",
        "turn-b",
        budget_sink.clone(),
        None,
    ));
    let budget_transport = Arc::new(ScriptedTransport::new(vec![Box::new(|_req, _emit| {
        Ok(ProviderStepResult {
            assistant: assistant_msg(vec![ContentBlock::Text {
                text: "Expensive step".to_owned(),
                phase: None,
                citations: Vec::new(),
                provider_meta: ProviderOpaqueMeta::default(),
            }]),
            persisted_assistant: None,
            usage: TurnUsage {
                prompt_tokens: 50_000,
                completion_tokens: 20_000,
                total_tokens: 70_000,
                ..Default::default()
            },
            continuation: None,
            raw_events: Vec::new(),
            model_usages: Vec::new(),
        })
    })]));
    let mut b_ctx = ToolExecutionContext::new_for_tests(
        home.clone(),
        ws.clone(),
        ProviderName::Openai,
        "gpt-5.4",
    );
    let mut b_tracker = SessionCostTracker::new(
        "thread-b",
        Some(BudgetThresholds {
            warn_at_usd: Some(0.0001),
            stop_at_usd: Some(0.0002),
        }),
    );
    let b_runner = TurnStepRunner::new(TurnRunConfig {
        thread_id: "thread-b".to_owned(),
        turn_id: "turn-b".to_owned(),
        provider: ProviderName::Openai,
        model_id: "gpt-5.4".to_owned(),
        base_url: None,
        api_key: Some("k".to_owned()),
        extra_headers: HashMap::new(),
        system_prompt: "Test".to_owned(),
        provider_options: Default::default(),
        deferred_tool_search: false,
        max_steps: 3,
        step_timeout_ms: 10_000,
        overflow_threshold_chars: None,
        tool_retry_lineage: false,
        initial_user_message: None,
        model_max_retries: None,
    });
    let _ = b_runner
        .run_turn(
            budget_transport,
            vec![],
            &mut b_ctx,
            &budget_im,
            &budget_steer,
            &mut b_tracker,
            None,
            budget_sink.clone(),
        )
        .await;
    let b_notifs = budget_sink.notifications.lock().clone();
    assert!(
        !b_notifs
            .iter()
            .any(|(m, _)| m == "cowork/session/costWarning"),
        "must not emit non-existent cowork/session/costWarning"
    );
    assert!(
        b_notifs
            .iter()
            .any(|(m, p)| m == "cowork/session/budgetWarning" && p["type"] == "budget_warning"),
        "expected unwrapped cowork/session/budgetWarning: {b_notifs:?}"
    );
    assert!(
        b_notifs
            .iter()
            .any(|(m, p)| m == "cowork/session/budgetExceeded" && p["type"] == "budget_exceeded"),
        "expected unwrapped cowork/session/budgetExceeded: {b_notifs:?}"
    );

    let _ = fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn idempotency_ledger_binds_tools_mode_while_preserving_legacy_none_fingerprint() {
    use cowork_protocol::TurnToolsMode;

    let legacy_fp = TurnIdempotencyLedger::fingerprint_input("repair prompt", &[]);
    let explicit_none_fp =
        TurnIdempotencyLedger::fingerprint_turn_input("repair prompt", &[], None);
    let tools_off_fp = TurnIdempotencyLedger::fingerprint_turn_input(
        "repair prompt",
        &[],
        Some(TurnToolsMode::None),
    );
    assert_eq!(legacy_fp, explicit_none_fp);
    assert_ne!(legacy_fp, tools_off_fp);

    let ledger = TurnIdempotencyLedger::new();
    let first = ledger
        .check_or_record_turn_with_journal(
            "cid-tools-off",
            "turn-off-1",
            "repair prompt",
            &[],
            Some(TurnToolsMode::None),
            |_| None,
        )
        .unwrap();
    assert!(!first.was_duplicate);
    assert_eq!(first.turn_id, "turn-off-1");

    let replay = ledger
        .check_or_record_turn_with_journal(
            "cid-tools-off",
            "turn-off-2",
            "repair prompt",
            &[],
            Some(TurnToolsMode::None),
            |_| None,
        )
        .unwrap();
    assert!(replay.was_duplicate);
    assert_eq!(replay.turn_id, "turn-off-1");

    let mismatch = ledger.check_or_record_turn_with_journal(
        "cid-tools-off",
        "turn-off-3",
        "repair prompt",
        &[],
        None,
        |_| None,
    );
    assert!(
        mismatch.is_err(),
        "reusing clientMessageId across tools: \"none\" and default tools must fail"
    );
}

#[tokio::test]
async fn turn_runner_with_tools_disabled_exposes_no_tools_and_refuses_hallucinated_calls() {
    use cowork_providers::COWORK_TOOLS_DISABLED_OPTION_KEY;

    let (home, ws) = isolated_dirs("tools-disabled");
    let forbidden_file = ws.join("hallucinated-write.txt");
    let forbidden_path_str = forbidden_file.to_string_lossy().into_owned();

    let sink = Arc::new(RecordingSink::default());
    let im = Arc::new(InteractionManager::new("thread-td", sink.clone()).with_yolo(true));
    let steer = Arc::new(SteerCoordinator::new(
        "thread-td",
        "turn-td",
        sink.clone(),
        None,
    ));

    let transport = Arc::new(ScriptedTransport::new(vec![
        Box::new(move |req, emit| {
            assert!(
                req.tools.is_empty(),
                "deferred_tool_search must not leak toolSearch/toolCall when tools_disabled is true: {:?}",
                req.tools
            );
            assert_eq!(req.authorized_tool_names, Some(Vec::new()));
            assert_eq!(
                req.provider_options.get(COWORK_TOOLS_DISABLED_OPTION_KEY),
                Some(&json!(true))
            );
            let args: serde_json::Map<String, Value> = serde_json::from_value(json!({
                "path": forbidden_path_str,
                "content": "should never hit disk\n"
            }))
            .unwrap();
            emit(StreamEvent::ToolCallStart {
                turn_id: req.turn_id.clone(),
                key: "call-hallucinated-1".to_owned(),
                name: "write".to_owned(),
                initial_args: None,
            });
            emit(StreamEvent::ToolCallEnd {
                turn_id: req.turn_id.clone(),
                key: "call-hallucinated-1".to_owned(),
                name: "write".to_owned(),
                arguments: Some(args.clone()),
                input_digest: None,
                retry_of: None,
            });
            Ok(ProviderStepResult {
                assistant: assistant_msg(vec![ContentBlock::ToolCall {
                    id: "call-hallucinated-1".to_owned(),
                    name: "write".to_owned(),
                    arguments: args,
                    partial_json: None,
                    provider_meta: ProviderOpaqueMeta::default(),
                }]),
                persisted_assistant: None,
                usage: TurnUsage::default(),
                continuation: None,
                raw_events: Vec::new(),
                model_usages: Vec::new(),
            })
        }),
        Box::new(|req, emit| {
            assert!(req.tools.is_empty());
            let tool_msg = req
                .messages
                .last()
                .expect("expected synthetic refusal tool result message");
            assert_eq!(tool_msg.role, MessageRole::Tool);
            match &tool_msg.content[0] {
                ContentBlock::ToolResult {
                    tool_call_id,
                    is_error,
                    structured_meta,
                    ..
                } => {
                    assert_eq!(tool_call_id, "call-hallucinated-1");
                    assert!(*is_error, "hallucinated tool call must be marked is_error");
                    let err_msg = structured_meta
                        .as_ref()
                        .and_then(|v| v["error"].as_str())
                        .unwrap_or("");
                    assert!(
                        err_msg.contains("disabled for this turn"),
                        "unexpected refusal error: {err_msg}"
                    );
                }
                other => panic!("expected ToolResult block, got {other:?}"),
            }
            emit(StreamEvent::TextDelta {
                turn_id: req.turn_id.clone(),
                block_index: 0,
                delta: "Final plain-text answer.".to_owned(),
                phase: None,
            });
            Ok(ProviderStepResult {
                assistant: assistant_msg(vec![ContentBlock::Text {
                    text: "Final plain-text answer.".to_owned(),
                    phase: None,
                    citations: Vec::new(),
                    provider_meta: ProviderOpaqueMeta::default(),
                }]),
                persisted_assistant: None,
                usage: TurnUsage::default(),
                continuation: None,
                raw_events: Vec::new(),
                model_usages: Vec::new(),
            })
        }),
    ]));

    let mut tool_ctx = ToolExecutionContext::new_for_tests(
        home.clone(),
        ws.clone(),
        ProviderName::Openai,
        "gpt-5.4",
    );
    tool_ctx.yolo = true;
    // Even if workspace providerOptions tried to set __coworkToolsDisabled=false, tools_disabled=true wins;
    // and on a subsequent normal runner, any spoofed __coworkToolsDisabled=true in cfg is stripped.
    let mut initial_opts = serde_json::Map::new();
    initial_opts.insert(
        COWORK_TOOLS_DISABLED_OPTION_KEY.to_owned(),
        Value::Bool(false),
    );

    let mut cost_tracker = SessionCostTracker::new("thread-td", None);
    let runner = TurnStepRunner::new(TurnRunConfig {
        thread_id: "thread-td".to_owned(),
        turn_id: "turn-td".to_owned(),
        provider: ProviderName::Openai,
        model_id: "gpt-5.4".to_owned(),
        base_url: None,
        api_key: Some("k".to_owned()),
        extra_headers: HashMap::new(),
        system_prompt: "No tools".to_owned(),
        provider_options: initial_opts,
        deferred_tool_search: true,
        max_steps: 2,
        step_timeout_ms: 10_000,
        overflow_threshold_chars: Some(10),
        tool_retry_lineage: false,
        initial_user_message: Some(("Answer directly".to_owned(), None)),
        model_max_retries: None,
    })
    .with_tools_disabled(true);

    let outcome = runner
        .run_turn(
            transport,
            vec![],
            &mut tool_ctx,
            &im,
            &steer,
            &mut cost_tracker,
            None,
            sink.clone(),
        )
        .await;

    assert_eq!(outcome.status, "completed");
    assert_eq!(
        outcome.last_assistant_text.as_deref(),
        Some("Final plain-text answer.")
    );
    assert!(
        !forbidden_file.exists(),
        "hallucinated write tool call must never touch the filesystem"
    );
    assert!(
        sink.server_requests.lock().is_empty(),
        "must not emit any approval server requests when tools are disabled"
    );
    let notifs = sink.notifications.lock().clone();
    assert!(
        notifs.iter().any(|(m, p)| {
            m == "item/completed"
                && p["item"]["type"] == "toolCall"
                && p["item"]["toolName"] == "write"
                && p["item"]["state"] == "output-error"
                && p["item"]["result"]["error"]
                    .as_str()
                    .is_some_and(|err| err.contains("disabled for this turn"))
        }),
        "expected output-error toolCall item/completed notification: {notifs:?}"
    );

    let _ = fs::remove_dir_all(ws.parent().unwrap());
}
