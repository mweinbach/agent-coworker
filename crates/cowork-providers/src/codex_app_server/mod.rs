mod citations;
pub mod client;
mod code_mode;
pub mod connectors;
pub mod isolation;
pub mod policy;
pub mod tool_activity;
pub mod turn_output;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use cowork_config::{
    ModelRegistry, ProviderName, SandboxMode, cowork_home, env_map_from_process, host_platform,
    resolve_home_dir,
};
use cowork_inference::{
    CanonicalMessage, ContentBlock, ContinuationFingerprintInput, MediaKind, MediaSource,
    MessageRole, ProviderContinuationState, ProviderOpaqueMeta, ProviderTransportError,
    ReasoningStreamMode, StepBudget, StopReason, StreamEvent, compute_continuation_fingerprint,
    filter_persisted_assistant_history, validate_continuation_state,
};
use serde_json::{Value, json};
use uuid::Uuid;

use code_mode::CodexCodeModeActivity;
use tool_activity::{CodexToolActivity, is_codex_tool_notification};
use turn_output::codex_text_phase;

use crate::transport::{
    ProviderStepRequest, ProviderStepResult, ProviderTransport, StreamEventCallback,
    candidate_continuation_splits,
};

pub use client::{
    CodexAppServerClient, CodexAppServerPool, CodexNativeToolContext, CodexNotification,
    CodexTurnSteerParams, DynamicToolCallOutput, DynamicToolHandler,
};
pub use connectors::{
    CodexAccountInfo, CodexChatGptLoginChallenge, OpenAiNativeConnectorInfo,
    OpenAiNativeConnectorsEvent, await_codex_chatgpt_login_completion, list_codex_models,
    logout_codex_account, parse_codex_chatgpt_login_challenge, read_codex_account,
    read_openai_native_connectors, set_openai_native_connector_enabled, start_codex_chatgpt_login,
};
pub use isolation::{
    CODEX_APP_SERVER_STDIO_ARGS, CodexInstallStatus, SystemCodexRuntime, build_codex_spawn_env,
    clear_codex_version_cache, codex_app_server_override_configured, codex_missing_install_message,
    discover_system_codex_cli, resolve_codex_app_server_status, resolve_codex_home,
};
pub use policy::{
    CodexSandboxNarrowingInput, CodexSandboxNarrowingOutput, codex_workspace_write_roots,
    filter_codex_dynamic_tools, from_codex_mcp_tool_name,
    resolve_codex_sandbox_and_approval_policy, to_codex_mcp_tool_name,
};
pub use turn_output::{
    CodexAssistantItems, CodexTurnUsageTracker, assistant_text_from_codex_turn, parse_codex_usage,
};

/// Receives the normalized todo list (`{ content, status, activeForm }` items) whenever the
/// app-server reports a plan/todo update (TS `params.updateTodos`). Same shape as the
/// `todoWrite` tool's `on_todos_updated` callback.
pub type CodexTodosCallback = Arc<dyn Fn(Vec<Value>) + Send + Sync>;

pub trait CodexTurnObserver: Send + Sync {
    fn on_turn_started(
        &self,
        client: Arc<CodexAppServerClient>,
        codex_thread_id: &str,
        codex_turn_id: Option<&str>,
    );
}

#[derive(Clone, Default)]
pub struct CodexAppServerTransport {
    pub command_override: Option<(String, Vec<String>)>,
    pub tool_handler: Option<Arc<dyn DynamicToolHandler>>,
    pub env_override: Option<HashMap<String, String>>,
    pub turn_observer: Option<Arc<dyn CodexTurnObserver>>,
    /// Effective Cowork tool-context restrictions (read-only role, `targetPaths`, sandbox mode)
    /// that must also bound Codex's native shell/file tools, which bypass Cowork's tool checks.
    pub sandbox_restrictions: Option<CodexSandboxRestrictions>,
    /// Bundled install dir whose `config/models` registry gates per-model Codex options
    /// (`normalizeSummaryForModel`). Unset, every model is treated as unknown to the registry.
    pub built_in_dir: Option<PathBuf>,
    /// Session todo sink for app-server `todoList` updates.
    pub todos_handler: Option<CodexTodosCallback>,
    /// Disables all Codex native and dynamic tools for turns executed on this transport.
    pub disable_tools: bool,
}

/// Trusted tool-context grants for the native Codex sandbox. Only the server supplies writable
/// roots. Workspace provider options may further restrict access or require approvals.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodexSandboxRestrictions {
    pub mode: Option<SandboxMode>,
    pub network: Option<bool>,
    pub yolo: Option<bool>,
    pub read_only_role: bool,
    pub target_paths: Vec<PathBuf>,
}

impl std::fmt::Debug for CodexAppServerTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodexAppServerTransport")
            .field("command_override", &self.command_override)
            .field("has_tool_handler", &self.tool_handler.is_some())
            .field("has_env_override", &self.env_override.is_some())
            .field("has_turn_observer", &self.turn_observer.is_some())
            .field("sandbox_restrictions", &self.sandbox_restrictions)
            .field("built_in_dir", &self.built_in_dir)
            .field("has_todos_handler", &self.todos_handler.is_some())
            .field("disable_tools", &self.disable_tools)
            .finish()
    }
}

impl CodexAppServerTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_env(env: HashMap<String, String>) -> Self {
        Self {
            env_override: Some(env),
            ..Self::default()
        }
    }

    pub fn with_env_and_bridges(
        env: HashMap<String, String>,
        tool_handler: Option<Arc<dyn DynamicToolHandler>>,
        turn_observer: Option<Arc<dyn CodexTurnObserver>>,
    ) -> Self {
        Self {
            command_override: None,
            tool_handler,
            env_override: Some(env),
            turn_observer,
            sandbox_restrictions: None,
            built_in_dir: None,
            todos_handler: None,
            disable_tools: false,
        }
    }

    /// Resolves per-model Codex options against the model registry under `built_in_dir`.
    pub fn with_built_in_dir(mut self, built_in_dir: Option<PathBuf>) -> Self {
        self.built_in_dir = built_in_dir;
        self
    }

    /// Forwards app-server todo-list updates to the session's todo state.
    pub fn with_todos_handler(mut self, handler: Option<CodexTodosCallback>) -> Self {
        self.todos_handler = handler;
        self
    }

    /// Bounds Codex's native sandbox by the caller's effective tool-context restrictions.
    pub fn with_sandbox_restrictions(mut self, restrictions: CodexSandboxRestrictions) -> Self {
        self.sandbox_restrictions = Some(restrictions);
        self
    }

    /// Disables all Codex native and dynamic tools for turns executed on this transport.
    pub fn with_tools_disabled(mut self, disable_tools: bool) -> Self {
        self.disable_tools = disable_tools;
        self
    }

    pub fn with_command_override(command: String, args: Vec<String>) -> Self {
        Self {
            command_override: Some((command, args)),
            ..Self::default()
        }
    }

    pub fn with_command_and_handler(
        command: String,
        args: Vec<String>,
        tool_handler: Option<Arc<dyn DynamicToolHandler>>,
    ) -> Self {
        Self {
            command_override: Some((command, args)),
            tool_handler,
            ..Self::default()
        }
    }
}

/// Resolves the Codex app-server executable without downloading or bundling a managed binary:
/// an explicit override wins; otherwise Cowork discovers the system `codex` CLI and runs it via
/// `codex app-server --listen stdio://`.
pub(crate) async fn resolve_codex_runtime_command(
    cowork_home: &Path,
    env: &HashMap<String, String>,
    workspace_roots: &[PathBuf],
) -> Result<(String, Vec<String>), ProviderTransportError> {
    let root = cowork_home.to_path_buf();
    let env = env.clone();
    let roots = workspace_roots.to_vec();
    let status =
        tokio::task::spawn_blocking(move || resolve_codex_app_server_status(&root, &env, &roots))
            .await
            .map_err(|err| {
                ProviderTransportError::protocol(format!("Codex CLI status probe failed: {err}"))
            })?;
    match status.command {
        Some(command) => Ok((command, status.args.unwrap_or_default())),
        None => Err(ProviderTransportError::protocol(status.message)),
    }
}

impl CodexAppServerTransport {
    async fn resolve_runtime_command(
        &self,
        cowork_home: &Path,
        env: &HashMap<String, String>,
        cwd: &Path,
    ) -> Result<(String, Vec<String>), ProviderTransportError> {
        resolve_codex_runtime_command(cowork_home, env, std::slice::from_ref(&cwd.to_path_buf()))
            .await
    }
}

#[async_trait]
impl ProviderTransport for CodexAppServerTransport {
    fn native_tool_capabilities(
        &self,
        base_url: Option<&str>,
        model_id: &str,
        strategy: cowork_config::ToolCallingStrategy,
    ) -> crate::endpoint_capabilities::EndpointToolCapabilities {
        crate::endpoint_capabilities::resolve_endpoint_tool_capabilities(
            ProviderName::CodexCli,
            base_url,
            model_id,
            strategy,
        )
    }

    async fn stream_step(
        &self,
        request: ProviderStepRequest,
        budget: &StepBudget,
        on_event: &mut StreamEventCallback<'_>,
    ) -> Result<ProviderStepResult, ProviderTransportError> {
        let env = self
            .env_override
            .clone()
            .unwrap_or_else(env_map_from_process);
        let homedir = resolve_home_dir(&env, host_platform());
        let resolved_cowork_home = request
            .provider_options
            .get("coworkHome")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .unwrap_or_else(|| cowork_home(&env));
        let cwd = request
            .provider_options
            .get("cwd")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| homedir.clone());

        let login = if self.command_override.is_none() {
            crate::native_login::detect(
                ProviderName::CodexCli,
                &resolved_cowork_home,
                &env,
                std::slice::from_ref(&cwd),
                false,
            )
            .await
        } else {
            None
        };
        let (command, args) = match &self.command_override {
            Some((cmd, a)) => (cmd.clone(), a.clone()),
            None if let Some(client) = &login => (client.command.clone(), client.args.clone()),
            None => {
                let cancel = budget.cancellation_token().clone();
                tokio::select! {
                    resolved = self.resolve_runtime_command(&resolved_cowork_home, &env, &cwd) => resolved?,
                    () = cancel.cancelled() => {
                        return Err(ProviderTransportError::aborted("Model turn aborted."));
                    }
                }
            }
        };

        let mut restrictions = resolve_effective_codex_restrictions(
            self.sandbox_restrictions.as_ref(),
            &request.provider_options,
        );
        let authorized_is_empty = request
            .authorized_tool_names
            .as_deref()
            .is_some_and(|names| names.is_empty());
        let tools_disabled = self.disable_tools
            || crate::transport::request_disables_all_tools(&request.provider_options)
            || authorized_is_empty;
        if tools_disabled {
            restrictions.mode = Some(SandboxMode::ReadOnly);
            restrictions.network = Some(false);
            restrictions.yolo = Some(false);
            restrictions.read_only_role = true;
        } else if let Some(authorized) = request.authorized_tool_names.as_deref() {
            let allow_shell = codex_authorized_allows(Some(authorized), &["bash", "shell"]);
            let allow_file_edits = codex_authorized_allows(Some(authorized), &["write", "edit"]);
            if !allow_file_edits {
                restrictions.mode = Some(SandboxMode::ReadOnly);
                restrictions.read_only_role = true;
            }
            if !allow_shell || !allow_file_edits {
                restrictions.yolo = Some(false);
            }
        }
        // Scoped children keep Cowork's path-checked read/glob/grep (`runTurn.ts` parity).
        let dynamic_tools = if tools_disabled {
            Vec::new()
        } else {
            let mut filtered =
                filter_codex_dynamic_tools(&request.tools, !restrictions.target_paths.is_empty());
            // Defense in depth: never advertise a tool outside the per-turn allowlist, even if a
            // caller forgot to pre-filter `request.tools`.
            if let Some(authorized) = request.authorized_tool_names.as_deref() {
                filtered.retain(|tool| {
                    let canonical = from_codex_mcp_tool_name(&tool.name);
                    authorized
                        .iter()
                        .any(|name| name.trim().eq_ignore_ascii_case(&canonical))
                });
            }
            filtered
        };
        let effective_tool_handler = (!tools_disabled)
            .then(|| self.tool_handler.clone())
            .flatten();
        let native_ctx = effective_tool_handler
            .as_ref()
            .map(|h| h.native_tool_context())
            .unwrap_or_default();
        let policy = resolve_codex_sandbox_and_approval_policy(&CodexSandboxNarrowingInput {
            mode: restrictions.mode.unwrap_or(SandboxMode::WorkspaceWrite),
            network: restrictions.network.unwrap_or(false),
            yolo: restrictions.yolo.unwrap_or(false),
            workspace_dir: cwd.clone(),
            agent_target_paths: restrictions.target_paths.clone(),
            read_only_role: restrictions.read_only_role,
            // TS `codexApprovalPolicy`: YOLO keeps approvals on when a mutation guard is
            // installed and the turn exposes Cowork dynamic tools, so native effects still cross
            // `assertCanMutate` (the `createTask` source-chat lock) through `request_approval`.
            has_mutation_guard_with_dynamic_tools: native_ctx.has_mutation_guard
                && !dynamic_tools.is_empty(),
            extra_writable_roots: native_ctx.writable_roots,
        });
        let wire_dynamic_tools: Vec<Value> = dynamic_tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "inputSchema": t.parameters,
                })
            })
            .collect();

        let resume_plan = resolve_codex_resume_plan(
            &request,
            &wire_dynamic_tools,
            self.disable_tools,
            self.sandbox_restrictions.as_ref(),
        );

        let inbound_authorized_tools = if tools_disabled {
            Some(Vec::new())
        } else {
            request.authorized_tool_names.clone()
        };
        let spawn_env = match login {
            Some(client) => client.spawn_env(&env),
            None => build_codex_spawn_env(&resolved_cowork_home, &env),
        };
        let client = CodexAppServerClient::spawn_with_env(
            &command,
            &args,
            &cwd,
            spawn_env,
            effective_tool_handler,
            inbound_authorized_tools,
        )
        .await?;

        // Pre-arm notification subscription BEFORE `thread/start` and `turn/start` so fast turns never race!
        let mut notif_rx = client.subscribe_notifications();

        let config_overrides = codex_thread_config(
            &request.provider_options,
            !policy.force_disable_web_search,
            tools_disabled,
            request.authorized_tool_names.as_deref(),
        );

        let thread_payload = json!({
            "model": request.model_id,
            "cwd": cwd.to_string_lossy(),
            "approvalPolicy": policy.approval_policy,
            "sandbox": policy.thread_sandbox,
            "developerInstructions": codex_developer_instructions(
                &request.system_prompt,
                &env,
                &dynamic_tools,
                tools_disabled,
            ),
            "dynamicTools": wire_dynamic_tools,
            "config": config_overrides,
            // Code-mode `exec`/`wait` calls only surface as raw response items (`runTurn.ts`).
            "experimentalRawEvents": true,
        });

        // Any failure before the turn is running (thread start/resume, turn/start) or a caller
        // abort during startup must not leak the spawned app-server.
        let startup = async {
            // Resume the stored Codex thread when the continuation fingerprint still matches the
            // canonical prefix; otherwise (missing/invalid continuation, model switch, edited history)
            // start a fresh thread seeded with the full serialized canonical history.
            let mut resumed_thread_id: Option<String> = None;
            let thread_res = match &resume_plan {
                Some((stored_thread_id, _)) => {
                    let mut resume_payload = thread_payload.clone();
                    if let Some(obj) = resume_payload.as_object_mut() {
                        obj.insert("threadId".into(), Value::String(stored_thread_id.clone()));
                        // Avoid deprecated full-history payloads; Cowork only needs the resumed id.
                        obj.insert("excludeTurns".into(), Value::Bool(true));
                        // `dynamicTools` (persisted in the rollout) and `experimentalRawEvents`
                        // belong to `thread/start`, not `thread/resume`.
                        obj.remove("dynamicTools");
                        obj.remove("experimentalRawEvents");
                    }
                    match client.request("thread/resume", Some(resume_payload)).await {
                        Ok(res) => {
                            resumed_thread_id = Some(stored_thread_id.clone());
                            res
                        }
                        Err(err) if is_invalid_codex_thread_error(&err.message) => {
                            client
                                .request("thread/start", Some(thread_payload.clone()))
                                .await?
                        }
                        Err(err) => return Err(err),
                    }
                }
                None => {
                    client
                        .request("thread/start", Some(thread_payload.clone()))
                        .await?
                }
            };

            let thread_id = thread_res
                .get("thread")
                .and_then(|t| t.get("id"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| resumed_thread_id.clone())
                .ok_or_else(|| {
                    ProviderTransportError::protocol("Codex thread/start did not return thread.id")
                })?;

            let turn_input = match (&resumed_thread_id, &resume_plan) {
                (Some(_), Some((_, delta_start))) => {
                    build_codex_turn_input(&request.messages[*delta_start..], false)
                }
                _ => build_codex_turn_input(&request.messages, true),
            };
            if turn_input.is_empty() {
                return Err(ProviderTransportError::protocol(
                    "codex app-server runtime requires a user message.",
                ));
            }

            let turn_res = client
                .request(
                    "turn/start",
                    Some({
                        let mut params = json!({
                            "threadId": thread_id,
                            "input": turn_input,
                            "sandboxPolicy": policy.turn_sandbox_policy,
                            "approvalPolicy": policy.approval_policy,
                        });
                        if let Some(effort) = codex_reasoning_effort(&request.provider_options) {
                            params["effort"] = Value::String(effort);
                        }
                        if let Some(summary) = codex_reasoning_summary(
                            &request.provider_options,
                            codex_model_declares_reasoning_summary(
                                self.built_in_dir.as_deref(),
                                &request.model_id,
                            ),
                        ) {
                            params["summary"] = Value::String(summary);
                        }
                        params
                    }),
                )
                .await?;

            let codex_turn_id = turn_res
                .get("turn")
                .and_then(|t| t.get("id"))
                .or_else(|| turn_res.get("turnId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Ok::<_, ProviderTransportError>((thread_id, codex_turn_id))
        };
        let cancel = budget.cancellation_token().clone();
        let started = tokio::select! {
            res = startup => res,
            () = cancel.cancelled() => Err(ProviderTransportError::aborted("Model turn aborted.")),
        };
        let (thread_id, codex_turn_id) = match started {
            Ok(started) => started,
            Err(err) => {
                client.close().await;
                return Err(err);
            }
        };
        if let Some(obs) = &self.turn_observer {
            obs.on_turn_started(Arc::clone(&client), &thread_id, codex_turn_id.as_deref());
        }

        let turn_id = request.turn_id.clone();
        let mut reasoning = CodexReasoningStream::new(turn_id.clone());
        let mut items = CodexAssistantItems::new();
        let mut text_started: Vec<bool> = Vec::new();
        let mut text_ended: Vec<bool> = Vec::new();
        let mut usage_tracker = CodexTurnUsageTracker::new();
        let mut tool_activity = CodexToolActivity::new();
        let mut code_mode = CodexCodeModeActivity::new();
        let mut completed_turn: Option<Value> = None;
        let raw_events = Vec::new();

        // Codex turns are whole agentic loops: like the TS Codex runtime they are bounded only
        // by the step budget the harness hands us (unbounded for Codex) and cancellation.
        let wait_res = budget
            .run(async {
                while let Some(notif) = notif_rx.recv().await {
                    let params = &notif.params;
                    let item = params.get("item");
                    let item_type = item.and_then(|i| i.get("type")).and_then(Value::as_str);
                    let is_agent_message = item_type == Some("agentMessage");
                    match notif.method.as_str() {
                        "item/reasoning/summaryPartAdded" => {
                            if !targets_codex_turn(params, &thread_id, codex_turn_id.as_deref()) {
                                continue;
                            }
                            reasoning.on_summary_part_added();
                        }
                        "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                            if !targets_codex_turn(params, &thread_id, codex_turn_id.as_deref()) {
                                continue;
                            }
                            if let Some(d) = params.get("delta").and_then(Value::as_str) {
                                reasoning.on_delta(d, on_event);
                            }
                        }
                        // Every agentMessage item streams live as its own text block carrying its
                        // `phase` (commentary included); only non-commentary items are joined into
                        // the persisted final text (`notifications.ts` parity).
                        "item/started" if is_agent_message => {
                            if !targets_codex_turn(params, &thread_id, codex_turn_id.as_deref()) {
                                continue;
                            }
                            let item = item.unwrap_or(&Value::Null);
                            let index = items.ensure(
                                item.get("id").and_then(Value::as_str),
                                item.get("text").and_then(Value::as_str).unwrap_or(""),
                            );
                            let phase = items
                                .remember_phase(index, item.get("phase").and_then(Value::as_str));
                            text_started.resize(items.len(), false);
                            text_ended.resize(items.len(), false);
                            if !text_started[index] {
                                reasoning.close(on_event);
                                text_started[index] = true;
                                on_event(StreamEvent::TextStart {
                                    turn_id: turn_id.clone(),
                                    block_index: index,
                                    phase: codex_text_phase(phase.as_deref()),
                                });
                            }
                        }
                        "item/agentMessage/delta" => {
                            if !targets_codex_turn(params, &thread_id, codex_turn_id.as_deref()) {
                                continue;
                            }
                            let index =
                                items.ensure(params.get("itemId").and_then(Value::as_str), "");
                            let phase = items
                                .remember_phase(index, params.get("phase").and_then(Value::as_str));
                            text_started.resize(items.len(), false);
                            text_ended.resize(items.len(), false);
                            let delta = params.get("delta").and_then(Value::as_str).unwrap_or("");
                            items.append(index, delta);
                            if delta.is_empty() {
                                continue;
                            }
                            reasoning.close(on_event);
                            let phase = codex_text_phase(phase.as_deref());
                            if !text_started[index] {
                                text_started[index] = true;
                                on_event(StreamEvent::TextStart {
                                    turn_id: turn_id.clone(),
                                    block_index: index,
                                    phase,
                                });
                            }
                            on_event(StreamEvent::TextDelta {
                                turn_id: turn_id.clone(),
                                block_index: index,
                                delta: delta.to_string(),
                                phase,
                            });
                        }
                        "item/completed" if is_agent_message => {
                            if !targets_codex_turn(params, &thread_id, codex_turn_id.as_deref()) {
                                continue;
                            }
                            let item = item.unwrap_or(&Value::Null);
                            let index = items.ensure(item.get("id").and_then(Value::as_str), "");
                            let phase = codex_text_phase(
                                items
                                    .remember_phase(
                                        index,
                                        item.get("phase").and_then(Value::as_str),
                                    )
                                    .as_deref(),
                            );
                            items.set_text(
                                index,
                                item.get("text").and_then(Value::as_str).unwrap_or(""),
                            );
                            text_started.resize(items.len(), false);
                            text_ended.resize(items.len(), false);
                            if text_ended[index] {
                                continue;
                            }
                            let text = items.text(index).to_owned();
                            if !text_started[index] {
                                if text.is_empty() {
                                    continue;
                                }
                                // Completed without streamed deltas: surface the whole item.
                                reasoning.close(on_event);
                                text_started[index] = true;
                                on_event(StreamEvent::TextStart {
                                    turn_id: turn_id.clone(),
                                    block_index: index,
                                    phase,
                                });
                                on_event(StreamEvent::TextDelta {
                                    turn_id: turn_id.clone(),
                                    block_index: index,
                                    delta: text.clone(),
                                    phase,
                                });
                            }
                            text_ended[index] = true;
                            on_event(StreamEvent::TextEnd {
                                turn_id: turn_id.clone(),
                                block_index: index,
                                text,
                                phase,
                                citations: Vec::new(),
                                annotations: Vec::new(),
                            });
                        }
                        // Plan/todo updates replace the session todo list (`updateTodos`).
                        // `turn/plan/updated` is the v2 protocol's checklist notification; the
                        // other names are tolerated legacy shapes.
                        "turn/plan/updated" | "todoList/updated" | "item/todoList/updated" => {
                            if !targets_codex_turn(params, &thread_id, codex_turn_id.as_deref()) {
                                continue;
                            }
                            if !tools_disabled
                                && let (Some(handler), Some(todos)) =
                                    (&self.todos_handler, normalize_codex_todo_list(params))
                            {
                                handler(todos);
                            }
                        }
                        "item/completed" if item_type == Some("todoList") => {
                            if !targets_codex_turn(params, &thread_id, codex_turn_id.as_deref()) {
                                continue;
                            }
                            if !tools_disabled
                                && let (Some(handler), Some(todos)) = (
                                    &self.todos_handler,
                                    item.and_then(normalize_codex_todo_list),
                                )
                            {
                                handler(todos);
                            }
                        }
                        // `turn_error` parity: the turn's in-flight native tools fail; the turn
                        // outcome itself still comes from `turn/completed`.
                        "error" => {
                            if !targets_codex_turn(params, &thread_id, codex_turn_id.as_deref()) {
                                continue;
                            }
                            // `willRetry: true` means the app-server retries the request itself
                            // and the turn continues, so in-flight tools are not failed.
                            if params.get("willRetry").and_then(Value::as_bool) == Some(true) {
                                continue;
                            }
                            let message = codex_error_notification_message(params);
                            tool_activity.fail_open_tools(&message, &turn_id, &mut *on_event);
                        }
                        // Code-mode `exec` / `wait` calls (`notifications.ts` raw-item routing).
                        "rawResponseItem/completed" => {
                            if !targets_codex_turn(params, &thread_id, codex_turn_id.as_deref()) {
                                continue;
                            }
                            let Some(item) = item else {
                                continue;
                            };
                            let mut events = Vec::new();
                            code_mode.handle_raw_response_item(item, &turn_id, &mut |ev| {
                                events.push(ev)
                            });
                            if !events.is_empty() {
                                reasoning.close(on_event);
                                events.into_iter().for_each(&mut *on_event);
                            }
                        }
                        // Native shell/patch/MCP/dynamic tool items and their streamed output
                        // become tool stream events (`notifications.ts` parity).
                        method if is_codex_tool_notification(method, item) => {
                            if !targets_codex_turn(params, &thread_id, codex_turn_id.as_deref()) {
                                continue;
                            }
                            // Dynamic tools a visible code-mode script calls fold into it.
                            if item_type == Some("dynamicToolCall")
                                && let Some(item) = item
                                && code_mode.intercept_dynamic_tool(method, item)
                            {
                                continue;
                            }
                            reasoning.close(on_event);
                            tool_activity.handle(method, params, &turn_id, &mut |event| {
                                // The projector announces each native call once, even for a
                                // completion that arrived without an item/started.
                                if item_type == Some("commandExecution")
                                    && matches!(event, StreamEvent::ToolCallStart { .. })
                                {
                                    code_mode.observe_native_command();
                                }
                                on_event(event);
                            });
                        }
                        "thread/tokenUsage/updated" => {
                            if !token_usage_targets_codex_turn(
                                params,
                                &thread_id,
                                codex_turn_id.as_deref(),
                            ) {
                                continue;
                            }
                            if let Some(token_usage) = params.get("tokenUsage") {
                                usage_tracker.record(token_usage);
                            }
                        }
                        "turn/completed" => {
                            let turn = params.get("turn").unwrap_or(&Value::Null);
                            let other_thread = params
                                .get("threadId")
                                .and_then(Value::as_str)
                                .is_some_and(|t| t != thread_id);
                            let other_turn = match (
                                codex_turn_id.as_deref(),
                                turn.get("id").and_then(Value::as_str),
                            ) {
                                (Some(expected), Some(got)) => expected != got,
                                _ => false,
                            };
                            if other_thread || other_turn {
                                continue;
                            }
                            completed_turn = Some(turn.clone());
                            return codex_turn_outcome(
                                turn,
                                budget.cancellation_token().is_cancelled(),
                            );
                        }
                        _ => {}
                    }
                }
                // The notification channel only closes when the app-server stdio stream ends
                // (process exit/crash); a turn that never reported `turn/completed` is incomplete.
                let mut message = "Codex app-server exited before the turn completed.".to_owned();
                if let Some(tail) = client.stderr_tail() {
                    message.push_str(" stderr: ");
                    message.push_str(&tail);
                }
                Err(ProviderTransportError::protocol(message))
            })
            .await;

        // Cancelled (or out of budget) mid-turn: like TS, interrupt the live turn and give the
        // app-server a bounded grace period to settle it (persisting the interrupted thread)
        // before the hard close kills its process tree.
        if wait_res.is_err() && completed_turn.is_none() && !client.is_closed() {
            interrupt_codex_turn_gracefully(
                &client,
                &mut notif_rx,
                &thread_id,
                codex_turn_id.as_deref(),
            )
            .await;
        }
        // Steers the app-server accepted for this turn were consumed by it; the harness records
        // them ahead of the assistant output, so the continuation fingerprint must cover them.
        let accepted_steers = codex_turn_id
            .as_deref()
            .map(|t| client.take_accepted_steer_inputs(&thread_id, t))
            .unwrap_or_default();
        client.close().await;
        wait_res?;

        let thinking_text = reasoning.finish(on_event);
        for index in 0..items.len() {
            if text_started.get(index).copied().unwrap_or(false)
                && !text_ended.get(index).copied().unwrap_or(false)
            {
                on_event(StreamEvent::TextEnd {
                    turn_id: turn_id.clone(),
                    block_index: index,
                    text: items.text(index).to_owned(),
                    phase: codex_text_phase(items.phase(index)),
                    citations: Vec::new(),
                    annotations: Vec::new(),
                });
            }
        }

        // `assistantTextFromTurn(finalTurn) || router.assistantText()`: commentary items were only
        // streamed; the persisted answer joins the remaining items with newlines.
        let final_text = completed_turn
            .as_ref()
            .map(assistant_text_from_codex_turn)
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| items.assistant_text());
        let usage = usage_tracker.usage().unwrap_or_default();

        let mut content = Vec::new();
        if !thinking_text.is_empty() {
            content.push(ContentBlock::Thinking {
                text: thinking_text,
                summary: None,
                redacted: false,
                signature: None,
                provider_meta: ProviderOpaqueMeta::default(),
            });
        }
        if !final_text.is_empty() {
            content.push(ContentBlock::Text {
                text: final_text,
                phase: None,
                citations: Vec::new(),
                provider_meta: ProviderOpaqueMeta::default(),
            });
        }

        let assistant = CanonicalMessage {
            id: format!("msg-{}", Uuid::new_v4()),
            role: MessageRole::Assistant,
            content,
            phase: None,
            provider: Some("codex-cli".to_string()),
            api: Some("codex-app-server".to_string()),
            model: Some(request.model_id.clone()),
            stop_reason: Some(StopReason::Stop),
            provider_meta: ProviderOpaqueMeta::default(),
            created_at: Utc::now().to_rfc3339(),
        };
        let persisted_assistant = filter_persisted_assistant_history(&assistant);
        // The harness's next history: this request's messages, the natively steered user
        // messages (inserted ahead of the assistant output), then the persisted assistant.
        let mut next_prefix: Vec<CanonicalMessage> = request
            .messages
            .iter()
            .map(codex_fingerprint_message)
            .collect();
        next_prefix.extend(
            accepted_steers
                .iter()
                .map(|input| codex_fingerprint_steer(input)),
        );
        next_prefix.push(codex_fingerprint_message(
            persisted_assistant.as_ref().unwrap_or(&assistant),
        ));
        let fp = codex_continuation_fingerprint(
            &request,
            &wire_dynamic_tools,
            &next_prefix,
            self.disable_tools,
            self.sandbox_restrictions.as_ref(),
        );
        let continuation = Some(ProviderContinuationState::CodexCli {
            model: request.model_id,
            thread_id,
            updated_at: Utc::now().to_rfc3339(),
            request_fingerprint: Some(fp),
        });

        Ok(ProviderStepResult {
            assistant,
            persisted_assistant,
            usage,
            continuation,
            raw_events,
            model_usages: Vec::new(),
        })
    }
}

/// `targetsActiveCodexTurn` parity: drops item notifications that name another thread or turn.
fn targets_codex_turn(params: &Value, thread_id: &str, codex_turn_id: Option<&str>) -> bool {
    let other_thread = params
        .get("threadId")
        .and_then(Value::as_str)
        .is_some_and(|t| t != thread_id);
    let other_turn = match (codex_turn_id, params.get("turnId").and_then(Value::as_str)) {
        (Some(expected), Some(got)) => expected != got,
        _ => false,
    };
    !other_thread && !other_turn
}

/// `thread/tokenUsage/updated` ownership (`notifications.ts` parity): the report must name this
/// turn, or, when it carries no turn id, explicitly name this thread.
fn token_usage_targets_codex_turn(
    params: &Value,
    thread_id: &str,
    codex_turn_id: Option<&str>,
) -> bool {
    let payload_thread = params.get("threadId").and_then(Value::as_str);
    if payload_thread.is_some_and(|t| t != thread_id) {
        return false;
    }
    match (codex_turn_id, params.get("turnId").and_then(Value::as_str)) {
        (Some(expected), Some(got)) => expected == got,
        (Some(_), None) => payload_thread == Some(thread_id),
        (None, _) => true,
    }
}

/// Maps a `turn/completed` payload to the step outcome. Failed turns and turns interrupted without
/// a caller abort are errors (`runTurn.ts` / `notifications.ts` parity); an interruption that the
/// caller requested surfaces as an abort so the harness records the turn as `interrupted`.
fn codex_turn_outcome(turn: &Value, caller_cancelled: bool) -> Result<(), ProviderTransportError> {
    let status = turn.get("status").and_then(Value::as_str).unwrap_or("");
    let detail = turn
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .filter(|m| !m.trim().is_empty());
    match status {
        "failed" => Err(codex_turn_error(
            turn.get("error"),
            detail.unwrap_or("codex app-server turn failed."),
        )),
        "interrupted" | "cancelled" | "canceled" => {
            if caller_cancelled {
                Err(ProviderTransportError::aborted("Model turn aborted."))
            } else {
                Err(ProviderTransportError::protocol(match detail {
                    Some(d) => format!("Codex app-server turn was {status} before completion: {d}"),
                    None => format!("Codex app-server turn was {status} before completion."),
                }))
            }
        }
        _ => Ok(()),
    }
}

/// Classifies a failed turn's `TurnError.codexErrorInfo` (a camelCase string, or a one-key object
/// carrying `httpStatusCode`) so the harness's retry policy sees the real failure kind instead of
/// an opaque protocol error. The raw Codex code is kept as the error `code`.
fn codex_turn_error(error: Option<&Value>, message: &str) -> ProviderTransportError {
    let info = error.and_then(|e| e.get("codexErrorInfo"));
    let (code, http_status) = match info {
        Some(Value::String(code)) => (Some(code.as_str()), None),
        Some(Value::Object(map)) if map.len() == 1 => {
            let (code, detail) = map.iter().next().expect("one entry");
            let status = detail
                .get("httpStatusCode")
                .and_then(Value::as_u64)
                .and_then(|s| u16::try_from(s).ok());
            (Some(code.as_str()), status)
        }
        _ => (None, None),
    };
    let Some(code) = code else {
        return ProviderTransportError::protocol(message);
    };
    let status = http_status.or(match code {
        "unauthorized" => Some(401),
        _ => None,
    });
    let mut err = match status {
        Some(status) => {
            let mut err = ProviderTransportError::http(status, message, HashMap::new());
            err.code = Some(code.to_owned());
            err
        }
        None => ProviderTransportError::stream_error(Some(code), message),
    };
    // Codex-specific transient kinds the shared stream-code table does not name. Without an
    // upstream status, a dropped/unreachable Responses stream or an overloaded server is retryable.
    if status.is_none()
        && matches!(
            code,
            "serverOverloaded"
                | "httpConnectionFailed"
                | "responseStreamConnectionFailed"
                | "responseStreamDisconnected"
        )
    {
        err.is_network_transient = true;
    }
    err
}

/// Returns `(stored_thread_id, delta_start_index)` when the stored Codex continuation is for this
/// model and its fingerprint matches a canonical prefix of `request.messages`.
fn resolve_codex_resume_plan(
    request: &ProviderStepRequest,
    wire_dynamic_tools: &[Value],
    disable_tools: bool,
    sandbox_restrictions: Option<&CodexSandboxRestrictions>,
) -> Option<(String, usize)> {
    let stored = request.continuation.as_ref()?;
    let ProviderContinuationState::CodexCli {
        thread_id,
        request_fingerprint: Some(_),
        ..
    } = stored
    else {
        return None;
    };
    for (prefix, delta) in candidate_continuation_splits(&request.messages) {
        if !delta.iter().any(|m| m.role == MessageRole::User) {
            continue;
        }
        let normalized: Vec<CanonicalMessage> =
            prefix.iter().map(codex_fingerprint_message).collect();
        let fp = codex_continuation_fingerprint(
            request,
            wire_dynamic_tools,
            &normalized,
            disable_tools,
            sandbox_restrictions,
        );
        if validate_continuation_state(Some(stored), "codex-cli", &request.model_id, &fp).is_some()
        {
            return Some((thread_id.clone(), prefix.len()));
        }
    }
    None
}

/// Continuation fingerprint over a prefix already normalized by [`codex_fingerprint_message`] /
/// [`codex_fingerprint_steer`]. Covers transport-level `disable_tools` and `sandbox_restrictions`
/// in addition to `request.provider_options` so tightening sandbox/tool policy never resumes a
/// more permissive Codex thread.
fn codex_continuation_fingerprint(
    request: &ProviderStepRequest,
    wire_dynamic_tools: &[Value],
    normalized_prefix: &[CanonicalMessage],
    disable_tools: bool,
    sandbox_restrictions: Option<&CodexSandboxRestrictions>,
) -> String {
    let mut stream_options = request.provider_options.clone();
    if disable_tools {
        stream_options.insert("__coworkTransportDisableTools".into(), Value::Bool(true));
    }
    if let Some(restrictions) = sandbox_restrictions {
        let mut target_paths: Vec<String> = restrictions
            .target_paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        target_paths.sort();
        stream_options.insert(
            "__coworkSandboxRestrictions".into(),
            json!({
                "mode": restrictions.mode.map(|m| format!("{m:?}")),
                "network": restrictions.network,
                "yolo": restrictions.yolo,
                "readOnlyRole": restrictions.read_only_role,
                "targetPaths": target_paths,
            }),
        );
    }
    compute_continuation_fingerprint(&ContinuationFingerprintInput {
        provider: "codex-cli",
        model_id: &request.model_id,
        system_prompt: &request.system_prompt,
        tools: wire_dynamic_tools,
        authorized_tool_names: request.authorized_tool_names.as_deref(),
        canonical_prefix: normalized_prefix,
        stream_options: &stream_options,
    })
}

/// Fingerprint form of a canonical message: storage identity (`id`, `createdAt`) is dropped, and a
/// user message is reduced to the Codex input it is delivered as. That makes a user message the
/// harness records for a natively accepted `turn/steer` (fresh id, new timestamp) fingerprint
/// identically to the steer input the app-server consumed ([`codex_fingerprint_steer`]).
fn codex_fingerprint_message(message: &CanonicalMessage) -> CanonicalMessage {
    if message.role == MessageRole::User {
        return codex_fingerprint_user_input(&codex_input_parts_for_message(message, false));
    }
    CanonicalMessage {
        id: String::new(),
        created_at: String::new(),
        ..message.clone()
    }
}

/// Fingerprint form of a `turn/steer` input the app-server accepted for the turn.
fn codex_fingerprint_steer(input: &[Value]) -> CanonicalMessage {
    codex_fingerprint_user_input(input)
}

fn codex_fingerprint_user_input(input: &[Value]) -> CanonicalMessage {
    CanonicalMessage {
        id: String::new(),
        role: MessageRole::User,
        content: vec![ContentBlock::Text {
            text: Value::Array(input.to_vec()).to_string(),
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
        created_at: String::new(),
    }
}

/// How long a cancelled turn waits for the app-server to settle `turn/interrupt` before the
/// process tree is killed.
const CODEX_INTERRUPT_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Sends `turn/interrupt` for the live turn and waits (bounded by [`CODEX_INTERRUPT_GRACE`]) for
/// its `turn/completed`. A concurrent `SteerCoordinator::interrupt_codex_if_bound` interrupt is
/// harmless: the app-server settles the turn once.
async fn interrupt_codex_turn_gracefully(
    client: &CodexAppServerClient,
    notif_rx: &mut tokio::sync::mpsc::UnboundedReceiver<CodexNotification>,
    thread_id: &str,
    codex_turn_id: Option<&str>,
) {
    let settle = async {
        let _ = client.interrupt_turn(thread_id, codex_turn_id).await;
        while let Some(notif) = notif_rx.recv().await {
            if notif.method != "turn/completed" {
                continue;
            }
            let other_thread = notif
                .params
                .get("threadId")
                .and_then(Value::as_str)
                .is_some_and(|t| t != thread_id);
            let other_turn = match (
                codex_turn_id,
                notif
                    .params
                    .get("turn")
                    .and_then(|t| t.get("id"))
                    .and_then(Value::as_str),
            ) {
                (Some(expected), Some(got)) => expected != got,
                _ => false,
            };
            if !other_thread && !other_turn {
                return;
            }
        }
    };
    let _ = tokio::time::timeout(CODEX_INTERRUPT_GRACE, settle).await;
}

/// TS `stripPromptSection`: removes the first `## <heading>` section (from the blank lines before
/// it through the next `## ` heading or the end) and leaves a single newline in its place.
fn strip_prompt_section(text: &str, heading: &str) -> String {
    let wanted = format!("## {heading}");
    let mut line_start = 0usize;
    let mut found: Option<(usize, usize)> = None;
    while line_start <= text.len() {
        let line_end = text[line_start..]
            .find('\n')
            .map_or(text.len(), |i| line_start + i);
        let line = &text[line_start..line_end];
        if line.strip_suffix('\r').unwrap_or(line) == wanted {
            found = Some((line_start, line_end));
            break;
        }
        if line_end >= text.len() {
            break;
        }
        line_start = line_end + 1;
    }
    let Some((heading_start, heading_end)) = found else {
        return text.to_owned();
    };
    // `\n*` before the heading.
    let start = text[..heading_start].trim_end_matches('\n').len();
    // Lazily up to the next line starting with `## `, or the end of the text.
    let mut end = text.len();
    let mut cursor = heading_end;
    while let Some(i) = text[cursor..].find('\n') {
        let next_line = cursor + i + 1;
        if text[next_line..].starts_with("## ") {
            end = next_line;
            break;
        }
        cursor = next_line;
    }
    format!("{}\n{}", &text[..start], &text[end..])
}

const COWORK_RUNTIME_INSTRUCTIONS_HEADING: &str = "## Cowork Runtime";

/// TS `renderCoworkRuntimeInstructions`: guidance for Cowork's versioned tool runtime, when one
/// is wired into the environment.
fn render_cowork_runtime_instructions(env: &HashMap<String, String>) -> Option<String> {
    let value = |key: &str| {
        env.get(key)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    value("COWORK_RUNTIME_NODE_MODULES")?;
    let mut lines = vec![
        COWORK_RUNTIME_INSTRUCTIONS_HEADING.to_owned(),
        String::new(),
        "Cowork's versioned runtime is already active for this turn. Its tools and dependencies are immutable shared runtime files; create artifacts in a writable workspace or scratch directory.".to_owned(),
        "Bare Node imports resolve through the configured runtime resolver; do not install, copy, link, or search for a second copy of a package that it provides.".to_owned(),
    ];
    if let Some(node) = value("COWORK_RUNTIME_NODE") {
        lines.push(format!(
            "Use bundled Node at `{node}` when a skill requires Node."
        ));
    }
    if let Some(python) = value("COWORK_RUNTIME_PYTHON") {
        lines.push(format!(
            "Use bundled Python at `{python}` when a skill requires Python. Never run `pip install` directly into the bundled Python environment (modifying the signed runtime directory invalidates its integrity signature); if extra packages are needed, create a `venv` or use `pip install --target` inside a writable workspace or `/tmp` directory."
        ));
    }
    lines.push(
        "Cowork's own tools read, edit, create, and render Word, Excel, PowerPoint, and PDF files; prefer them to scripts for these formats.".to_owned(),
    );
    Some(lines.join("\n"))
}

/// TS `codexDeveloperInstructions`: drops Cowork's host-shell guidance (Codex runs commands
/// through its own shell) and prepends the Codex app-server tool boundary.
fn codex_developer_instructions(
    system: &str,
    env: &HashMap<String, String>,
    dynamic_tools: &[crate::transport::ToolDefinition],
    tools_disabled: bool,
) -> String {
    let system = strip_prompt_section(system, "Shell Execution Policy");
    if tools_disabled {
        let boundary = [
            "## Codex App-Server Tool Boundary",
            "",
            "Tools are disabled for this turn.",
            "Do not call any tools or attempt shell, file, web, or MCP actions; respond directly in plain text.",
        ]
        .join("\n");
        return format!("{boundary}\n\n{system}");
    }
    let runtime_instructions = if system.contains(COWORK_RUNTIME_INSTRUCTIONS_HEADING) {
        None
    } else {
        render_cowork_runtime_instructions(env)
    };
    let names: Vec<&str> = dynamic_tools.iter().map(|t| t.name.as_str()).collect();
    let mut boundary = vec![
        "## Codex App-Server Tool Boundary".to_owned(),
        String::new(),
        "Codex app-server handles shell, filesystem, sandboxing, approvals, and native web search/fetch for this turn.".to_owned(),
        "Use Codex-native tools for local files, commands, and web access.".to_owned(),
    ];
    if names.is_empty() {
        boundary.push("No Cowork dynamic tools are available for this turn.".to_owned());
    } else {
        let listed: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
        boundary.push(format!(
            "Available Cowork dynamic tools for this turn: {}.",
            listed.join(", ")
        ));
        boundary.push(
            "Use only the listed Cowork dynamic tools for capabilities described in their tool definitions.".to_owned(),
        );
    }
    if names.contains(&"AskUserQuestion") {
        boundary.push(
            "For user clarification, call Cowork's dynamic `AskUserQuestion` tool directly."
                .to_owned(),
        );
    }
    boundary.push(
        "Never call the native `request_user_input` tool, which is unavailable on Cowork's Default-mode turns.".to_owned(),
    );
    if names.iter().any(|n| n.starts_with("cowork_mcp__")) {
        boundary.push(
            "Cowork MCP tools are exposed with `cowork_mcp__{serverName}__{toolName}` names and routed back to the original `mcp__{serverName}__{toolName}` harness tools.".to_owned(),
        );
    }
    let mut sections = vec![boundary.join("\n")];
    sections.extend(runtime_instructions);
    sections.push(system);
    sections.join("\n\n")
}

/// Tracks Codex reasoning stream segments and paragraph breaks between summary parts.
struct CodexReasoningStream {
    turn_id: String,
    segment: usize,
    stream_id: String,
    started: bool,
    closed: bool,
    total_text: String,
    segment_text: String,
    pending_summary_part_break: bool,
}

impl CodexReasoningStream {
    fn new(turn_id: String) -> Self {
        let stream_id = format!("{turn_id}:codex-think");
        Self {
            turn_id,
            segment: 0,
            stream_id,
            started: false,
            closed: false,
            total_text: String::new(),
            segment_text: String::new(),
            pending_summary_part_break: false,
        }
    }

    fn on_summary_part_added(&mut self) {
        if self.started && !self.closed && !self.segment_text.is_empty() {
            self.pending_summary_part_break = true;
        }
    }

    fn on_delta(&mut self, delta: &str, on_event: &mut StreamEventCallback<'_>) {
        if delta.is_empty() {
            return;
        }
        if !self.started || self.closed {
            if self.closed {
                self.segment += 1;
                self.stream_id = format!("{}:codex-think-{}", self.turn_id, self.segment);
                self.closed = false;
            }
            self.started = true;
            self.segment_text.clear();
            self.pending_summary_part_break = false;
            on_event(StreamEvent::ThinkingStart {
                turn_id: self.turn_id.clone(),
                stream_id: self.stream_id.clone(),
                mode: ReasoningStreamMode::Summary,
            });
        }
        let separator = if self.pending_summary_part_break {
            self.pending_summary_part_break = false;
            if self.segment_text.is_empty() || self.segment_text.ends_with("\n\n") {
                ""
            } else if self.segment_text.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            }
        } else {
            ""
        };
        let emitted = if separator.is_empty() {
            self.total_text.push_str(delta);
            self.segment_text.push_str(delta);
            delta.to_owned()
        } else {
            let mut combined = String::with_capacity(separator.len() + delta.len());
            combined.push_str(separator);
            combined.push_str(delta);
            self.total_text.push_str(&combined);
            self.segment_text.push_str(&combined);
            combined
        };
        on_event(StreamEvent::ThinkingDelta {
            turn_id: self.turn_id.clone(),
            stream_id: self.stream_id.clone(),
            mode: ReasoningStreamMode::Summary,
            delta: emitted,
        });
    }

    fn close(&mut self, on_event: &mut StreamEventCallback<'_>) {
        self.pending_summary_part_break = false;
        if self.started && !self.closed {
            self.closed = true;
            on_event(StreamEvent::ThinkingEnd {
                turn_id: self.turn_id.clone(),
                stream_id: self.stream_id.clone(),
                mode: ReasoningStreamMode::Summary,
                text: std::mem::take(&mut self.segment_text),
                signature: None,
                redacted: false,
            });
        }
    }

    fn finish(mut self, on_event: &mut StreamEventCallback<'_>) -> String {
        self.close(on_event);
        self.total_text
    }
}

/// `isInvalidCodexThreadError` parity: a stored thread the app-server no longer knows about.
fn is_invalid_codex_thread_error(message: &str) -> bool {
    let normalized = message.to_lowercase();
    normalized.contains("no rollout")
        || normalized.contains("invalid session id")
        || (normalized.contains("thread")
            && [
                "not found",
                "not_found",
                "invalid",
                "expired",
                "unknown",
                "does not exist",
                "does_not_exist",
            ]
            .iter()
            .any(|needle| normalized.contains(needle)))
}

/// Builds Codex `turn/start` input parts (`turnInput.ts` parity). For a resumed thread only the new
/// user messages are sent; a fresh thread is seeded with the full canonical history (role-labelled
/// text, historical tool records, and image attachments) so follow-ups never lose context.
/// Builds the native `turn/steer` input for a steered user message (`runTurn.ts` parity:
/// `buildCodexTurnInput([{ role: "user", content: steer.content ?? steer.text }], { resumedThread:
/// true })`, falling back to a single text item). Text blocks (including injected reference
/// context) join into one text item and images become `image` / `localImage` items.
///
/// Returns `None` when `content` holds something the native input cannot carry faithfully
/// (non-text/non-media blocks, or inline non-image data), so the caller must not mark the steer
/// as natively delivered and should resubmit it through the regular step path instead.
pub fn codex_steer_input(text: &str, content: &[ContentBlock]) -> Option<Vec<Value>> {
    let fallback = || vec![json!({ "type": "text", "text": text, "text_elements": [] })];
    if content.is_empty() {
        return Some(fallback());
    }
    let deliverable = content.iter().all(|block| match block {
        ContentBlock::Text { .. } => true,
        ContentBlock::Media { kind, source, .. } => {
            codex_media_input_part(*kind, source).is_some()
                || !matches!(source, MediaSource::Base64 { .. })
        }
        _ => false,
    });
    if !deliverable {
        return None;
    }
    let message = CanonicalMessage {
        id: String::new(),
        role: MessageRole::User,
        content: content.to_vec(),
        phase: None,
        provider: None,
        api: None,
        model: None,
        stop_reason: None,
        provider_meta: ProviderOpaqueMeta::default(),
        created_at: String::new(),
    };
    let input = build_codex_turn_input(std::slice::from_ref(&message), false);
    Some(if input.is_empty() { fallback() } else { input })
}

fn build_codex_turn_input(messages: &[CanonicalMessage], full_history: bool) -> Vec<Value> {
    let include_role = full_history
        && messages.iter().any(|m| {
            !matches!(
                m.role,
                MessageRole::User | MessageRole::System | MessageRole::Developer
            )
        });
    let mut parts = Vec::new();
    for message in messages {
        match message.role {
            MessageRole::System | MessageRole::Developer => continue,
            MessageRole::User => {}
            _ if !full_history => continue,
            _ => {}
        }
        parts.extend(codex_input_parts_for_message(message, include_role));
    }
    parts
}

fn codex_input_parts_for_message(message: &CanonicalMessage, include_role: bool) -> Vec<Value> {
    let mut texts: Vec<String> = Vec::new();
    let mut media_parts: Vec<Value> = Vec::new();
    for block in &message.content {
        match block {
            ContentBlock::Text { text, .. } => {
                if !text.trim().is_empty() {
                    texts.push(text.clone());
                }
            }
            ContentBlock::Thinking { .. } => {}
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
                ..
            } if include_role => texts.push(format!(
                "[Historical tool call] {}",
                json!({ "toolCallId": id, "toolName": name, "input": arguments })
            )),
            ContentBlock::ProviderNativeTool {
                id,
                name,
                arguments,
                result,
                is_error,
                ..
            } if include_role => texts.push(format!(
                "[Historical tool call] {}",
                json!({
                    "toolCallId": id,
                    "toolName": name,
                    "input": arguments,
                    "output": result,
                    "isError": is_error,
                })
            )),
            ContentBlock::ToolResult {
                tool_call_id,
                tool_name,
                content,
                is_error,
                ..
            } if include_role => {
                let output: Vec<Value> = content
                    .iter()
                    .map(|part| match part {
                        cowork_inference::ToolResultPart::Text { text } => json!(text),
                        cowork_inference::ToolResultPart::Media { kind, .. } => {
                            json!(format!("[{} data omitted]", kind.as_wire_str()))
                        }
                    })
                    .collect();
                texts.push(format!(
                    "[Historical tool result] {}",
                    json!({
                        "toolCallId": tool_call_id,
                        "toolName": tool_name,
                        "output": output,
                        "isError": is_error,
                    })
                ));
            }
            ContentBlock::Media { kind, source, .. } => {
                if let Some(part) = codex_media_input_part(*kind, source) {
                    media_parts.push(part);
                } else {
                    texts.push(codex_attachment_note(*kind, source));
                }
            }
            _ => {}
        }
    }
    let text = texts.join("\n").trim().to_string();
    if text.is_empty() && media_parts.is_empty() {
        return Vec::new();
    }
    let body = if text.is_empty() {
        "[attachment]".to_string()
    } else {
        text
    };
    let label = match message.role {
        MessageRole::User => "User",
        MessageRole::Assistant => "Assistant",
        MessageRole::Tool => "tool",
        MessageRole::System => "system",
        MessageRole::Developer => "developer",
    };
    let text = if include_role {
        format!("{label}: {body}")
    } else {
        body
    };
    let mut parts = vec![json!({ "type": "text", "text": text, "text_elements": [] })];
    parts.extend(media_parts);
    parts
}

fn codex_media_input_part(kind: MediaKind, source: &MediaSource) -> Option<Value> {
    let is_image = kind == MediaKind::Image
        || source
            .mime_type()
            .is_some_and(|m| m.to_ascii_lowercase().starts_with("image/"));
    if !is_image {
        return None;
    }
    Some(match source {
        MediaSource::FileRef { path, .. } => json!({ "type": "localImage", "path": path }),
        MediaSource::Url { url, .. } => json!({ "type": "image", "url": url }),
        MediaSource::Base64 { mime_type, data } => {
            let mime = if mime_type.to_ascii_lowercase().starts_with("image/") {
                mime_type.as_str()
            } else {
                "image/png"
            };
            json!({ "type": "image", "url": format!("data:{mime};base64,{data}") })
        }
    })
}

/// Codex turn input only accepts text and images; other attachments are referenced by location so
/// the agent can still open local files with its own tools.
fn codex_attachment_note(kind: MediaKind, source: &MediaSource) -> String {
    let kind = kind.as_wire_str();
    match source {
        MediaSource::FileRef { path, mime_type } => match mime_type {
            Some(m) => format!("[Attached {kind} file: {path} ({m})]"),
            None => format!("[Attached {kind} file: {path}]"),
        },
        MediaSource::Url { url, .. } => format!("[Attached {kind}: {url}]"),
        MediaSource::Base64 { mime_type, .. } => {
            format!("[Attached {kind} ({mime_type}) omitted: inline data not supported]")
        }
    }
}

/// `codex-cli.<key>` provider option, falling back to the top-level key.
fn codex_provider_option<'a>(
    provider_options: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Option<&'a Value> {
    provider_options
        .get("codex-cli")
        .and_then(|o| o.get(key))
        .or_else(|| provider_options.get(key))
}

/// String `codex-cli.<key>` provider option, falling back to the top-level key.
fn codex_provider_option_str<'a>(
    provider_options: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Option<&'a str> {
    codex_provider_option(provider_options, key).and_then(Value::as_str)
}

fn codex_authorized_allows(authorized_tool_names: Option<&[String]>, names: &[&str]) -> bool {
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

/// `codexThreadConfig` parity: the `thread/start` / `thread/resume` `config` overrides.
/// Without network access web search is forced off and its tool config dropped; otherwise
/// `webSearchMode` and the `webSearch` tool options (`contextSize`, `allowedDomains`,
/// `location`) pass through when valid. Also propagates per-turn `authorized_tool_names`
/// restrictions to disable native Codex shell, file-edit, `view_image`, MCP/apps/plugins,
/// `experimental_request_user_input`, code-mode, and web-search tools when disallowed.
fn codex_thread_config(
    provider_options: &serde_json::Map<String, Value>,
    web_search_allowed: bool,
    tools_disabled: bool,
    authorized_tool_names: Option<&[String]>,
) -> serde_json::Map<String, Value> {
    let mut config = serde_json::Map::new();
    let effective_tools_disabled =
        tools_disabled || authorized_tool_names.is_some_and(|names| names.is_empty());
    if effective_tools_disabled {
        config.insert(
            "features".into(),
            json!({
                "multi_agent": false,
                "multi_agent_v2": false,
                "goals": false,
                "shell_tool": false,
                "unified_exec": false,
                "apply_patch_freeform": false,
                "view_image": false,
                "sleep_tool": false,
                "apps": false,
                "enable_mcp_apps": false,
                "plugins": false,
                "code_mode": false,
            }),
        );
        config.insert("web_search".into(), Value::String("disabled".into()));
        config.insert("mcp_servers".into(), json!({}));
        config.insert(
            "tools".into(),
            json!({ "experimental_request_user_input": { "enabled": false } }),
        );
        if let Some(verbosity) = codex_text_verbosity(provider_options) {
            config.insert("model_verbosity".into(), Value::String(verbosity));
        }
        return config;
    }

    let allow_shell = codex_authorized_allows(authorized_tool_names, &["bash", "shell"]);
    let allow_file_edits = codex_authorized_allows(authorized_tool_names, &["write", "edit"]);
    let allow_web_search = web_search_allowed
        && codex_authorized_allows(authorized_tool_names, &["webSearch", "web_search"]);
    let allow_code_mode =
        codex_authorized_allows(authorized_tool_names, &["codeMode", "code_mode"]);
    let (allow_mcp, allow_view_image, allow_request_user_input) = match authorized_tool_names {
        Some(list) => (
            codex_authorized_allows(Some(list), &["mcpCall", "mcp_call"])
                || list.iter().any(|n| n.trim().starts_with("mcp__")),
            codex_authorized_allows(Some(list), &["read", "read_file"]),
            codex_authorized_allows(Some(list), &["AskUserQuestion", "ask_user_question"]),
        ),
        None => (true, true, true),
    };

    // Child lifecycle, scopes, and budgets belong to Cowork's agent control.
    let mut features = serde_json::Map::new();
    features.insert("multi_agent".into(), Value::Bool(false));
    features.insert("multi_agent_v2".into(), Value::Bool(false));
    // With a goal Codex begins turns by itself, which nobody would see.
    features.insert("goals".into(), Value::Bool(false));
    if !allow_shell {
        features.insert("shell_tool".into(), Value::Bool(false));
        features.insert("unified_exec".into(), Value::Bool(false));
    }
    if !allow_file_edits {
        features.insert("apply_patch_freeform".into(), Value::Bool(false));
    }
    if !allow_view_image {
        features.insert("view_image".into(), Value::Bool(false));
    }
    if !allow_mcp {
        features.insert("apps".into(), Value::Bool(false));
        features.insert("enable_mcp_apps".into(), Value::Bool(false));
        features.insert("plugins".into(), Value::Bool(false));
    }
    let explicit_code_mode =
        crate::endpoint_capabilities::read_native_tool_calling_plan(provider_options)
            .and_then(|plan| plan.codex_code_mode)
            .or_else(|| {
                provider_options
                    .get("codex-cli")
                    .and_then(|o| o.get("codeMode"))
                    .and_then(Value::as_bool)
            });
    if !allow_code_mode {
        features.insert("code_mode".into(), Value::Bool(false));
    } else if let Some(cm) = explicit_code_mode {
        features.insert("code_mode".into(), Value::Bool(cm));
    }
    config.insert("features".into(), Value::Object(features));
    if !allow_mcp {
        config.insert("mcp_servers".into(), json!({}));
    }
    if !allow_web_search {
        config.insert("web_search".into(), Value::String("disabled".into()));
    } else if let Some(mode) = codex_provider_option_str(provider_options, "webSearchMode")
        .filter(|v| matches!(*v, "disabled" | "cached" | "live"))
    {
        config.insert("web_search".into(), Value::String(mode.to_owned()));
    }
    if let Some(verbosity) = codex_text_verbosity(provider_options) {
        config.insert("model_verbosity".into(), Value::String(verbosity));
    }
    let mut tools = serde_json::Map::new();
    if allow_web_search && let Some(tool_config) = codex_web_search_tool_config(provider_options) {
        tools.insert("web_search".into(), tool_config);
    }
    if !allow_request_user_input {
        tools.insert(
            "experimental_request_user_input".into(),
            json!({ "enabled": false }),
        );
    }
    if !tools.is_empty() {
        config.insert("tools".into(), Value::Object(tools));
    }
    config
}

/// `codexWebSearchToolConfig` parity: `codex-cli.webSearch` as Codex's `tools.web_search`.
fn codex_web_search_tool_config(
    provider_options: &serde_json::Map<String, Value>,
) -> Option<Value> {
    let web_search = codex_provider_option(provider_options, "webSearch")?.as_object()?;
    let mut tool_config = serde_json::Map::new();
    if let Some(size) = web_search
        .get("contextSize")
        .and_then(Value::as_str)
        .filter(|v| matches!(*v, "low" | "medium" | "high"))
    {
        tool_config.insert("context_size".into(), Value::String(size.to_owned()));
    }
    let allowed_domains: Vec<Value> = web_search
        .get("allowedDomains")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|d| d.as_str().is_some_and(|d| !d.is_empty()))
        .cloned()
        .collect();
    if !allowed_domains.is_empty() {
        tool_config.insert("allowed_domains".into(), Value::Array(allowed_domains));
    }
    if let Some(location) = web_search.get("location").and_then(Value::as_object) {
        let location: serde_json::Map<String, Value> = ["country", "region", "city", "timezone"]
            .iter()
            .filter_map(|key| {
                let value = location.get(*key)?.as_str().filter(|v| !v.is_empty())?;
                Some(((*key).to_owned(), Value::String(value.to_owned())))
            })
            .collect();
        if !location.is_empty() {
            tool_config.insert("location".into(), Value::Object(location));
        }
    }
    (!tool_config.is_empty()).then_some(Value::Object(tool_config))
}

/// `normalizeTodoList` parity: the `plan` (`turn/plan/updated`), `todos` or `items` array of a
/// todo-list payload, or the payload itself when it is an array, as
/// `{ content, status, activeForm }` items. `None` when entries exist but none is a usable todo;
/// an empty list clears the todos.
fn normalize_codex_todo_list(value: &Value) -> Option<Vec<Value>> {
    let non_empty_array = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
    };
    let candidates: &[Value] = match non_empty_array("plan")
        .or_else(|| non_empty_array("todos"))
        .or_else(|| non_empty_array("items"))
    {
        Some(items) => items,
        None => value.as_array().map(Vec::as_slice).unwrap_or_default(),
    };
    let todos: Vec<Value> = candidates
        .iter()
        .filter_map(normalize_codex_todo_item)
        .collect();
    (!todos.is_empty() || candidates.is_empty()).then_some(todos)
}

/// `normalizeTodoItem` parity; also accepts the v2 `TurnPlanStep` shape
/// (`{ step, status: "pending" | "inProgress" | "completed" }`).
fn normalize_codex_todo_item(value: &Value) -> Option<Value> {
    let record = value.as_object()?;
    let content = ["content", "step", "title", "text", "task"]
        .iter()
        .find_map(|key| record.get(*key).and_then(Value::as_str))
        .filter(|c| !c.is_empty())?;
    let status = match record.get("status").and_then(Value::as_str) {
        Some(s @ ("completed" | "in_progress" | "pending")) => s,
        Some("in-progress" | "inProgress") => "in_progress",
        Some("done") => "completed",
        _ => "pending",
    };
    let active_form = record
        .get("activeForm")
        .and_then(Value::as_str)
        .or_else(|| record.get("active_form").and_then(Value::as_str))
        .unwrap_or(content);
    Some(json!({ "content": content, "status": status, "activeForm": active_form }))
}

/// Human-readable message of an app-server `error` notification (`payload.error ?? payload`).
fn codex_error_notification_message(params: &Value) -> String {
    let error = params
        .get("error")
        .filter(|e| !e.is_null())
        .unwrap_or(params);
    error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| error.as_str())
        .filter(|m| !m.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| "codex app-server error".to_owned())
}

/// Normalized `codex-cli.reasoningEffort` (top-level fallback) forwarded as `turn/start.effort`.
/// `none` is a real app-server effort and must be sent: omitting `effort` keeps the thread's
/// previous effort. Unknown values are omitted.
fn codex_reasoning_effort(provider_options: &serde_json::Map<String, Value>) -> Option<String> {
    let raw = codex_provider_option_str(provider_options, "reasoningEffort")?
        .trim()
        .to_ascii_lowercase();
    matches!(
        raw.as_str(),
        "none" | "minimal" | "light" | "low" | "medium" | "high" | "xhigh" | "max"
    )
    .then_some(raw)
}

/// `codex-cli.reasoningSummary` forwarded as `turn/start.summary` (`normalizeSummaryForModel`
/// parity): omitted for a registry model that declares no `reasoningSummary` default, otherwise
/// passed through when it is one of the app-server's summary modes.
fn codex_reasoning_summary(
    provider_options: &serde_json::Map<String, Value>,
    model_declares_summary: Option<bool>,
) -> Option<String> {
    if model_declares_summary == Some(false) {
        return None;
    }
    if codex_provider_option_str(provider_options, "reasoningEffort")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("none"))
    {
        return None;
    }
    codex_provider_option_str(provider_options, "reasoningSummary")
        .filter(|v| matches!(*v, "auto" | "concise" | "detailed" | "none"))
        .map(ToOwned::to_owned)
}

/// `codex-cli.textVerbosity` forwarded as thread `config.model_verbosity`
/// (`normalizeTextVerbosity` parity).
fn codex_text_verbosity(provider_options: &serde_json::Map<String, Value>) -> Option<String> {
    codex_provider_option_str(provider_options, "textVerbosity")
        .filter(|v| matches!(*v, "low" | "medium" | "high"))
        .map(ToOwned::to_owned)
}

/// Whether the bundled registry entry for `model_id` declares a `reasoningSummary` default;
/// `None` when no registry is configured or the model is not in it (`getSupportedModel` miss).
fn codex_model_declares_reasoning_summary(
    built_in_dir: Option<&Path>,
    model_id: &str,
) -> Option<bool> {
    let registry = ModelRegistry::shared(built_in_dir?);
    registry.get(ProviderName::CodexCli, model_id).map(|model| {
        model
            .provider_options_defaults
            .contains_key("reasoningSummary")
    })
}

/// Provider options can come from the workspace and cannot grant native tool permissions.
fn resolve_effective_codex_restrictions(
    transport: Option<&CodexSandboxRestrictions>,
    provider_options: &serde_json::Map<String, Value>,
) -> CodexSandboxRestrictions {
    let mut restrictions = transport
        .cloned()
        .unwrap_or_else(|| CodexSandboxRestrictions {
            mode: Some(SandboxMode::ReadOnly),
            ..Default::default()
        });
    if provider_options.get("sandboxMode").and_then(Value::as_str) == Some("read-only") {
        restrictions.mode = Some(SandboxMode::ReadOnly);
    }
    if provider_options
        .get("sandboxNetwork")
        .and_then(Value::as_bool)
        == Some(false)
    {
        restrictions.network = Some(false);
    }
    if provider_options.get("yolo").and_then(Value::as_bool) == Some(false) {
        restrictions.yolo = Some(false);
    }
    if provider_options
        .get("readOnlyRole")
        .and_then(Value::as_bool)
        == Some(true)
    {
        restrictions.read_only_role = true;
    }
    restrictions
}

#[cfg(all(test, unix))]
mod blood_interop_tests;

#[cfg(test)]
mod turn_outcome_tests {
    use super::*;

    fn failed(error: Value) -> ProviderTransportError {
        codex_turn_outcome(&json!({ "status": "failed", "error": error }), false)
            .expect_err("failed turn")
    }

    #[test]
    fn failed_turn_codex_error_info_drives_retry_classification() {
        let err = failed(json!({ "message": "slow down", "codexErrorInfo": "rateLimitExceeded" }));
        assert_eq!(err.code.as_deref(), Some("rateLimitExceeded"));
        assert!(err.is_retryable());

        let err = failed(json!({ "message": "busy", "codexErrorInfo": "serverOverloaded" }));
        assert!(err.is_retryable());

        let err = failed(json!({ "message": "dropped",
            "codexErrorInfo": { "responseStreamDisconnected": { "httpStatusCode": null } } }));
        assert_eq!(err.code.as_deref(), Some("responseStreamDisconnected"));
        assert!(err.is_retryable());

        let err = failed(json!({ "message": "upstream",
            "codexErrorInfo": { "responseStreamConnectionFailed": { "httpStatusCode": 502 } } }));
        assert_eq!(err.status, Some(502));
        assert!(err.is_retryable());

        let err = failed(json!({ "message": "sign in again", "codexErrorInfo": "unauthorized" }));
        assert_eq!(err.status, Some(401));
        assert!(!err.is_retryable());

        let err =
            failed(json!({ "message": "too long", "codexErrorInfo": "contextWindowExceeded" }));
        assert_eq!(err.code.as_deref(), Some("contextWindowExceeded"));
        assert_eq!(err.message, "too long");
        assert!(!err.is_retryable());

        let err = failed(json!({ "message": "boom" }));
        assert!(err.code.is_none() && err.status.is_none());
        assert_eq!(err.message, "boom");
    }

    #[test]
    fn effort_none_is_forwarded() {
        let mut opts = serde_json::Map::new();
        opts.insert("codex-cli".into(), json!({ "reasoningEffort": "none" }));
        assert_eq!(codex_reasoning_effort(&opts).as_deref(), Some("none"));
    }

    #[test]
    fn invalid_codex_thread_error_matches_no_rollout_and_rpc_metadata() {
        assert!(is_invalid_codex_thread_error(
            "no rollout found for thread thr-123"
        ));
        assert!(is_invalid_codex_thread_error(
            "no rollout found for thread thr-123 (code=-32600)"
        ));
        assert!(is_invalid_codex_thread_error(
            "resume failed (code=-32600, type=thread_not_found)"
        ));
        assert!(is_invalid_codex_thread_error("Thread does not exist"));
        assert!(!is_invalid_codex_thread_error("rate limit exceeded"));
        assert!(!is_invalid_codex_thread_error("connection reset by peer"));
    }

    #[test]
    fn reasoning_summary_part_added_inserts_paragraph_boundary_only_between_parts() {
        let mut reasoning = CodexReasoningStream::new("t1".to_owned());
        let mut events = Vec::new();
        let mut emit = |ev: StreamEvent| events.push(ev);

        // Leading summaryPartAdded (index 0) before any text must not add leading newlines.
        reasoning.on_summary_part_added();
        reasoning.on_delta("First summary.", &mut emit);
        // Subsequent summaryPartAdded inserts a paragraph break before the next part's delta.
        reasoning.on_summary_part_added();
        reasoning.on_delta("Second summary.\n", &mut emit);
        // If prior part already ended in one newline, only one additional newline is added.
        reasoning.on_summary_part_added();
        reasoning.on_delta("Third summary.", &mut emit);
        // Trailing summaryPartAdded with no following delta leaves no trailing newlines.
        reasoning.on_summary_part_added();
        let total = reasoning.finish(&mut emit);

        let expected = "First summary.\n\nSecond summary.\n\nThird summary.";
        assert_eq!(total, expected);
        let streamed_deltas: String = events
            .iter()
            .filter_map(|ev| match ev {
                StreamEvent::ThinkingDelta { delta, .. } => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(streamed_deltas, expected);
        let ended = events
            .iter()
            .find_map(|ev| match ev {
                StreamEvent::ThinkingEnd { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .expect("ThinkingEnd emitted");
        assert_eq!(ended, expected);
    }

    #[test]
    fn codex_thread_config_and_fingerprint_respect_authorized_tools_and_restrictions() {
        let mut opts = serde_json::Map::new();
        opts.insert(
            "codex-cli".into(),
            json!({ "webSearchMode": "live", "codeMode": true }),
        );

        // Empty allowlist disables all tools identically to tools_disabled == true.
        let empty_cfg = codex_thread_config(&opts, true, false, Some(&[]));
        assert_eq!(empty_cfg["web_search"], json!("disabled"));
        assert_eq!(empty_cfg["features"]["goals"], json!(false));
        assert_eq!(empty_cfg["features"]["shell_tool"], json!(false));
        assert_eq!(empty_cfg["features"]["unified_exec"], json!(false));
        assert_eq!(empty_cfg["features"]["apply_patch_freeform"], json!(false));
        assert_eq!(empty_cfg["features"]["code_mode"], json!(false));

        // Read-only allowlist disables shell, file edits, web search, code mode, MCP/apps/plugins,
        // and experimental_request_user_input while keeping view_image enabled via `read`.
        let ro_tools = vec!["read".to_string(), "glob".to_string(), "grep".to_string()];
        let ro_cfg = codex_thread_config(&opts, true, false, Some(&ro_tools));
        assert_eq!(ro_cfg["web_search"], json!("disabled"));
        assert_eq!(ro_cfg["features"]["shell_tool"], json!(false));
        assert_eq!(ro_cfg["features"]["unified_exec"], json!(false));
        assert_eq!(ro_cfg["features"]["apply_patch_freeform"], json!(false));
        assert_eq!(ro_cfg["features"]["code_mode"], json!(false));
        assert_eq!(ro_cfg["features"]["apps"], json!(false));
        assert_eq!(ro_cfg["features"]["enable_mcp_apps"], json!(false));
        assert_eq!(ro_cfg["features"]["plugins"], json!(false));
        assert_eq!(ro_cfg["mcp_servers"], json!({}));
        assert!(ro_cfg["features"].get("view_image").is_none());
        assert_eq!(
            ro_cfg["tools"]["experimental_request_user_input"]["enabled"],
            json!(false)
        );

        // Allowlist without read/mcp/AskUserQuestion disables view_image, MCP, and user input
        // while preserving allowed web_search tool config alongside it.
        let mut search_opts = serde_json::Map::new();
        search_opts.insert(
            "codex-cli".into(),
            json!({ "webSearchMode": "live", "webSearch": { "contextSize": "low" } }),
        );
        let search_tools = vec!["write".to_string(), "webSearch".to_string()];
        let search_cfg = codex_thread_config(&search_opts, true, false, Some(&search_tools));
        assert_eq!(search_cfg["features"]["view_image"], json!(false));
        assert_eq!(search_cfg["mcp_servers"], json!({}));
        assert_eq!(
            search_cfg["tools"]["web_search"],
            json!({ "context_size": "low" })
        );
        assert_eq!(
            search_cfg["tools"]["experimental_request_user_input"]["enabled"],
            json!(false)
        );

        // Allowing `mcp__*` (or `mcpCall`), `read_file`, and `AskUserQuestion` leaves them enabled.
        for mcp_tools in [
            vec![
                "mcp__github__search".to_string(),
                "read_file".to_string(),
                "AskUserQuestion".to_string(),
            ],
            vec![
                "mcpCall".to_string(),
                "read".to_string(),
                "ask_user_question".to_string(),
            ],
        ] {
            let cfg = codex_thread_config(&opts, true, false, Some(&mcp_tools));
            assert!(cfg["features"].get("apps").is_none());
            assert!(cfg["features"].get("enable_mcp_apps").is_none());
            assert!(cfg["features"].get("plugins").is_none());
            assert!(cfg["features"].get("view_image").is_none());
            assert!(!cfg.contains_key("mcp_servers"));
            assert!(!cfg.contains_key("tools"));
        }

        // Unfiltered (`None`) leaves MCP/view_image/user-input unset.
        let unrestricted = codex_thread_config(&opts, true, false, None);
        assert_eq!(unrestricted["features"]["goals"], json!(false));
        assert!(unrestricted["features"].get("apps").is_none());
        assert!(unrestricted["features"].get("view_image").is_none());
        assert!(!unrestricted.contains_key("mcp_servers"));
        assert!(!unrestricted.contains_key("tools"));

        // Continuation fingerprint changes when disable_tools or sandbox_restrictions changes.
        let req = ProviderStepRequest {
            model_id: "gpt-5.4".into(),
            base_url: None,
            api_key: None,
            extra_headers: HashMap::new(),
            system_prompt: "Sys".into(),
            messages: Vec::new(),
            tools: Vec::new(),
            authorized_tool_names: None,
            provider_options: opts,
            continuation: None,
            policy: cowork_inference::RequestPolicy::default(),
            turn_id: "t1".into(),
        };
        let fp_base = codex_continuation_fingerprint(&req, &[], &[], false, None);
        let fp_disabled = codex_continuation_fingerprint(&req, &[], &[], true, None);
        let restricted = CodexSandboxRestrictions {
            mode: Some(SandboxMode::ReadOnly),
            network: Some(false),
            yolo: Some(false),
            read_only_role: true,
            target_paths: Vec::new(),
        };
        let fp_restricted =
            codex_continuation_fingerprint(&req, &[], &[], false, Some(&restricted));
        assert_ne!(fp_base, fp_disabled);
        assert_ne!(fp_base, fp_restricted);
    }
}
