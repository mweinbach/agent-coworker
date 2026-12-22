use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use chrono::Utc;
use cowork_config::sync::Mutex;
use cowork_config::{ProviderName, ToolCallingConfig, ToolCallingStrategy};
use cowork_inference::{
    CanonicalMessage, Citation, ClientCapabilities as ProjectorCapabilities, ContentBlock,
    ContinuationFingerprintInput, MessageRole, ProviderContinuationState, ProviderOpaqueMeta,
    RATE_LIMIT_RETRY_DEFAULT_MAX_ATTEMPTS, ReasoningStreamMode, RequestPolicy, SessionCostTracker,
    StepBudget, StreamEvent, StreamEventProjector, TextPhase, ToolDefinition, ToolResultPart,
    TurnUsage, compute_continuation_fingerprint, execute_step_with_sink,
};
use cowork_protocol::SessionBudgetNotification;
use cowork_providers::codex_app_server::{DynamicToolCallOutput, DynamicToolHandler};
use cowork_providers::{
    COWORK_TOOLS_DISABLED_OPTION_KEY, NATIVE_EAGER_CORE_TOOLS, NativeProgrammaticToolCallingKind,
    NativeToolCallingPlan, ProviderStepRequest, ProviderTransport, is_programmatic_eligible_tool,
    retain_google_native_mcp_servers, write_native_tool_calling_plan,
};
use cowork_sandbox::{SandboxPolicy, policy_allows_network};
use cowork_tools::{
    ApprovalDecisionRequest, ApprovalHandler, CatalogToolSearchTool, CodeModeCallEvent,
    CodeModeCallEventSink, CodeModeCells, CodeModeTool, CostTrackerBridge, DeferredToolCatalog,
    StructuredQuestionOption, StructuredUserQuestion, ToolBatchCall, ToolExecutionContext, ToolMap,
    ToolOutput, assert_write_path_allowed, canonicalize_with_missing_tail, create_builtin_tools,
    execute_tool_batch, maybe_spill_tool_output_with_inner, native_mcp_server_allowed,
    normalize_lexical_path, protected_credential_roots,
};
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::compaction::Compaction;
use crate::interactions::{
    HarnessEventSink, InteractionManager, ModelCallOutcome, ModelCallRecord,
};
use crate::native_tool_approval::{
    is_native_runtime_tool_approval, validate_native_runtime_approval,
};
use crate::steer::{
    STEER_REJECTED_INTERRUPTED, STEER_REJECTED_MAX_STEPS, STEER_REJECTED_TURN_ENDED,
    SteerCoordinator,
};
use crate::system_prompt::{
    McpPromptCatalog, McpPromptMode, McpPromptServer, McpPromptTool, insert_mcp_prompt_section,
    render_mcp_prompt_section,
};

#[derive(Debug, Clone)]
pub struct TurnRunConfig {
    pub thread_id: String,
    pub turn_id: String,
    pub provider: ProviderName,
    pub model_id: String,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub extra_headers: HashMap<String, String>,
    pub system_prompt: String,
    pub provider_options: Map<String, Value>,
    pub deferred_tool_search: bool,
    pub max_steps: usize,
    pub step_timeout_ms: u64,
    /// Inline tool-output spill threshold, already resolved from config. `None` means spilling
    /// is disabled (`toolOutputOverflowChars: null`); the 25,000-char default for an absent
    /// setting is applied at config resolution, never here.
    pub overflow_threshold_chars: Option<usize>,
    pub tool_retry_lineage: bool,
    pub initial_user_message: Option<(String, Option<String>)>,
    /// Resolved `modelSettings.maxRetries` (`AGENT_MODEL_MAX_RETRIES` wins at config load):
    /// retries after the initial model call, converted into the harness-owned per-step attempt
    /// budget by `model_call_max_attempts`. `None` keeps the default budget. This never
    /// reaches provider SDK retries, which stay disabled.
    pub model_max_retries: Option<u32>,
}

#[derive(Debug)]
pub struct TurnRunOutcome {
    pub status: String,
    pub messages: Vec<CanonicalMessage>,
    pub usage: TurnUsage,
    pub last_assistant_text: Option<String>,
    pub updated_continuation: Option<ProviderContinuationState>,
}

/// The visible text of one assistant message (TS `contentText` as used by
/// `AgentSession.getLatestAssistantText`): every text block trimmed, blank ones dropped, joined
/// by `\n`. Commentary-phase text is skipped (TS never persisted it), and so are reasoning,
/// tool, and media blocks. `None` when no text remains.
pub fn assistant_content_text(content: &[ContentBlock]) -> Option<String> {
    let text = content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text, phase, .. } if *phase != Some(TextPhase::Commentary) => {
                Some(text.trim())
            }
            _ => None,
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty()).then_some(text)
}

#[derive(Clone)]
pub struct TurnCancellationHandle {
    cancel_token: CancellationToken,
    cancel_tx: watch::Sender<bool>,
}

impl TurnCancellationHandle {
    pub fn interrupt(&self, _reason: &str) {
        self.cancel_token.cancel();
        let _ = self.cancel_tx.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel_token.is_cancelled()
    }
}

pub struct TurnStepRunner {
    cfg: TurnRunConfig,
    cancel_token: CancellationToken,
    cancel_tx: watch::Sender<bool>,
    cancel_rx: watch::Receiver<bool>,
    tool_retry_targets: Vec<ToolRetryTarget>,
    tools_disabled: bool,
    tool_calling_override: Option<ToolCallingConfig>,
    compaction_threshold: Option<u64>,
    codex_catalog: CodexBridgeCatalog,
}

/// The per-turn tool catalog `run_turn` builds (including deferred `toolSearch` / `toolCall`
/// meta-tools and MCP adapters), published so a Codex dynamic-tool bridge created before the
/// turn starts dispatches the same tools the provider is told about.
#[derive(Clone, Default)]
pub struct CodexBridgeCatalog {
    inner: Arc<cowork_config::sync::RwLock<Option<BridgeCatalogState>>>,
}

#[derive(Clone)]
struct BridgeCatalogState {
    tools: ToolMap,
    deferred: Option<(DeferredToolCatalog, Arc<Mutex<BTreeSet<String>>>)>,
    /// The turn's live cost bridge. The Codex bridge clones its tool context before the turn
    /// installs this, so nested tools (e.g. `workflow`) take it from here to charge and
    /// budget-check against the session.
    cost_tracker_bridge: Option<Arc<dyn CostTrackerBridge>>,
}

impl CodexBridgeCatalog {
    fn publish(&self, state: BridgeCatalogState) {
        *self.inner.write() = Some(state);
    }

    fn snapshot(&self) -> Option<BridgeCatalogState> {
        self.inner.read().clone()
    }

    /// Drops the published cost bridge when the turn that installed it ends.
    fn clear_cost_bridge(&self) {
        if let Some(state) = self.inner.write().as_mut() {
            state.cost_tracker_bridge = None;
        }
    }
}

/// Annotation type marking the hidden user message that starts a tool-retry turn.
pub const TOOL_RETRY_TURN_ANNOTATION_TYPE: &str = "cowork.toolRetryTurn";
/// Maximum number of failed tool items one `turn/start.retry` may target.
pub const MAX_TOOL_RETRY_TARGETS: usize = 16;

/// A failed tool item targeted by `turn/start.retry.toolItemIds`, with the input digest a
/// replacement call must match to carry `retryOf` lineage.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolRetryTarget {
    pub item_id: String,
    pub input_digest: Value,
}

impl TurnStepRunner {
    pub fn new(cfg: TurnRunConfig) -> Self {
        let cancel_token = CancellationToken::new();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        Self {
            cfg,
            cancel_token,
            cancel_tx,
            cancel_rx,
            tool_retry_targets: Vec::new(),
            tools_disabled: false,
            tool_calling_override: None,
            compaction_threshold: None,
            codex_catalog: CodexBridgeCatalog::default(),
        }
    }

    /// Slot through which `run_turn` publishes its effective tool catalog to a Codex bridge
    /// built with [`Self::build_codex_dynamic_tool_handler_with_catalog`].
    pub fn codex_bridge_catalog(&self) -> CodexBridgeCatalog {
        self.codex_catalog.clone()
    }

    /// Marks this turn as a tool-retry turn: the initial user message carries the hidden
    /// `cowork.toolRetryTurn` annotation and replacement tool calls whose input digest matches a
    /// target get `retryOf` lineage.
    pub fn with_tool_retry_targets(mut self, targets: Vec<ToolRetryTarget>) -> Self {
        self.tool_retry_targets = targets;
        self
    }

    /// Disables all tool exposure and execution for this turn (`turn/start` with `tools: "none"`).
    pub fn with_tools_disabled(mut self, tools_disabled: bool) -> Self {
        self.tools_disabled = tools_disabled;
        self
    }

    /// Overrides the resolved [`ToolCallingConfig`] (`codeMode`, `deferredToolSearch`, `strategy`)
    /// for this turn.
    pub fn with_tool_calling(mut self, tool_calling: ToolCallingConfig) -> Self {
        self.tool_calling_override = Some(tool_calling);
        self
    }

    /// Opt into an additional, same-model summary call during long tool loops.
    pub fn with_background_compaction(mut self, threshold_tokens: Option<u64>) -> Self {
        self.compaction_threshold = threshold_tokens;
        self
    }

    pub fn cancellation_handle(&self) -> TurnCancellationHandle {
        TurnCancellationHandle {
            cancel_token: self.cancel_token.clone(),
            cancel_tx: self.cancel_tx.clone(),
        }
    }

    /// The events that open a turn: `TurnStarted`, then the user message that started it.
    fn opening_events(&self) -> Vec<StreamEvent> {
        let mut events = vec![StreamEvent::TurnStarted {
            turn_id: self.cfg.turn_id.clone(),
        }];
        if let Some((text, client_message_id)) = &self.cfg.initial_user_message {
            events.push(StreamEvent::UserMessage {
                turn_id: self.cfg.turn_id.clone(),
                text: text.clone(),
                client_message_id: client_message_id.clone(),
                steer_request_id: None,
                annotations: tool_retry_turn_annotation(&self.tool_retry_targets)
                    .into_iter()
                    .collect(),
            });
        }
        events
    }

    /// Emits the turn's opening events for a turn that fails before `run_turn` can, so the
    /// request it accepted still reaches clients and the journal.
    pub fn emit_opening_events(&self, sink: &dyn HarnessEventSink) {
        let mut projector = StreamEventProjector::new(
            &self.cfg.thread_id,
            ProjectorCapabilities {
                tool_retry_lineage: self.cfg.tool_retry_lineage,
            },
        );
        for event in self.opening_events() {
            for notif in projector.project(&event) {
                sink.send_notification(&notif.method, notif.params);
            }
        }
    }

    /// Installs this turn's cancellation receiver on `tool_ctx`. Call before cloning the context
    /// into a provider bridge (e.g. the Codex dynamic-tool handler) so nested tools observe Stop.
    pub fn install_cancellation(&self, tool_ctx: &mut ToolExecutionContext) {
        tool_ctx.cancel_rx = Some(self.cancel_rx.clone());
    }

    /// Creates a `DynamicToolHandler` bridging Codex App-Server dynamic tool calls,
    /// command/file approvals, and `requestUserInput` prompts to `cowork-tools` + `InteractionManager`.
    pub fn build_codex_dynamic_tool_handler(
        tools: ToolMap,
        tool_ctx: ToolExecutionContext,
        interactions: Arc<InteractionManager>,
        overflow_threshold: Option<usize>,
    ) -> Arc<dyn DynamicToolHandler> {
        Self::build_codex_dynamic_tool_handler_with_catalog(
            tools,
            tool_ctx,
            interactions,
            overflow_threshold,
            None,
        )
    }

    /// Like [`Self::build_codex_dynamic_tool_handler`], but dispatches through the catalog the
    /// turn publishes (so deferred `toolSearch` / `toolCall` and MCP tools resolve); `tools` is
    /// only the fallback before the turn publishes its catalog.
    pub fn build_codex_dynamic_tool_handler_with_catalog(
        tools: ToolMap,
        tool_ctx: ToolExecutionContext,
        interactions: Arc<InteractionManager>,
        overflow_threshold: Option<usize>,
        catalog: Option<CodexBridgeCatalog>,
    ) -> Arc<dyn DynamicToolHandler> {
        Arc::new(CodexDynamicBridge {
            tools,
            catalog,
            tool_ctx,
            interactions,
            overflow_threshold,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn run_turn(
        &self,
        transport: Arc<dyn ProviderTransport>,
        history: Vec<CanonicalMessage>,
        tool_ctx: &mut ToolExecutionContext,
        interactions: &Arc<InteractionManager>,
        steer: &Arc<SteerCoordinator>,
        cost_tracker: &mut SessionCostTracker,
        initial_continuation: Option<ProviderContinuationState>,
        sink: Arc<dyn HarnessEventSink>,
    ) -> TurnRunOutcome {
        let shared = SharedTurnCostTracker::new(std::mem::replace(
            cost_tracker,
            SessionCostTracker::new(&self.cfg.thread_id, None),
        ));
        let _restore_cost = RestoreCostTrackerGuard {
            target: cost_tracker,
            shared: shared.clone(),
        };
        self.run_turn_with_shared_cost(
            transport,
            history,
            tool_ctx,
            interactions,
            steer,
            shared,
            initial_continuation,
            sink,
        )
        .await
    }

    /// Like [`Self::run_turn`], but records usage into (and checks the budget of) a cost tracker
    /// shared with the session that owns the turn, so budget changes the session applies while
    /// the turn runs govern its remaining step-boundary checks. The tracker stays in `cost`
    /// when the turn ends; the caller takes it with [`SharedTurnCostTracker::take`].
    #[allow(clippy::too_many_arguments)]
    pub async fn run_turn_with_shared_cost(
        &self,
        transport: Arc<dyn ProviderTransport>,
        mut history: Vec<CanonicalMessage>,
        tool_ctx: &mut ToolExecutionContext,
        interactions: &Arc<InteractionManager>,
        steer: &Arc<SteerCoordinator>,
        cost: SharedTurnCostTracker,
        initial_continuation: Option<ProviderContinuationState>,
        sink: Arc<dyn HarnessEventSink>,
    ) -> TurnRunOutcome {
        self.install_cancellation(tool_ctx);
        tool_ctx.clear_stop_after_step();

        let shared_cost = Arc::clone(&cost.state);
        shared_cost.lock().1 = false;
        let installed_cost_bridge = if tool_ctx.cost_tracker_bridge.is_none() {
            tool_ctx.cost_tracker_bridge = Some(Arc::new(TurnSharedCostBridge {
                state: Arc::clone(&shared_cost),
                sink: Arc::clone(&sink),
                session_id: self.cfg.thread_id.clone(),
                turn_id: self.cfg.turn_id.clone(),
            }));
            true
        } else {
            false
        };
        let code_mode_events_open = Arc::new(AtomicBool::new(true));
        let teardown = TurnTeardownGuard {
            tool_ctx,
            installed_cost_bridge,
            codex_catalog: self.codex_catalog.clone(),
            steer: Arc::clone(steer),
            interactions: Arc::clone(interactions),
            code_mode_events_open: Arc::clone(&code_mode_events_open),
            completed_normally: false,
        };

        let effective_tool_calling = self
            .tool_calling_override
            .clone()
            .or_else(|| {
                teardown
                    .tool_ctx
                    .agent_config
                    .as_ref()
                    .map(|c| c.tool_calling.clone())
            })
            .unwrap_or_else(|| ToolCallingConfig {
                deferred_tool_search: self.cfg.deferred_tool_search,
                strategy: self
                    .cfg
                    .provider_options
                    .get("toolCallingStrategy")
                    .and_then(Value::as_str)
                    .and_then(ToolCallingStrategy::parse)
                    .unwrap_or_default(),
                ..Default::default()
            });

        let shared_activated = Arc::new(Mutex::new(BTreeSet::<String>::new()));
        let mut cells = None;
        let (
            mut tools_map,
            deferred_catalog,
            use_harness_tool_search,
            use_native_tool_search,
            use_harness_code_mode,
            use_native_ptc,
            native_plan,
            standard_mcp_adapters,
            mcp_prompt_catalog,
        ) = if self.tools_disabled {
            let empty_tools = ToolMap::new();
            let empty_catalog = DeferredToolCatalog::new(ToolMap::new());
            self.codex_catalog.publish(BridgeCatalogState {
                tools: empty_tools.clone(),
                deferred: None,
                cost_tracker_bridge: teardown.tool_ctx.cost_tracker_bridge.clone(),
            });
            (
                empty_tools,
                empty_catalog,
                false,
                false,
                false,
                false,
                NativeToolCallingPlan::default(),
                HashMap::new(),
                McpPromptCatalog::default(),
            )
        } else {
            let endpoint_caps = transport.native_tool_capabilities(
                self.cfg.base_url.as_deref(),
                &self.cfg.model_id,
                effective_tool_calling.strategy,
            );
            let native_ts_kind = effective_tool_calling
                .deferred_tool_search
                .then_some(endpoint_caps.native_tool_search)
                .flatten();
            let native_ptc_kind = effective_tool_calling
                .code_mode
                .then_some(endpoint_caps.native_programmatic_tool_calling)
                .flatten();
            let use_native_tool_search = native_ts_kind.is_some();
            let use_native_ptc = native_ptc_kind.is_some();
            let use_harness_tool_search =
                effective_tool_calling.deferred_tool_search && !use_native_tool_search;
            let use_harness_code_mode = effective_tool_calling.code_mode && !use_native_ptc;

            let mut tools_map = create_builtin_tools(teardown.tool_ctx);
            let mut catalog_tools = tools_map.clone();
            catalog_tools.remove("toolSearch");
            catalog_tools.remove("mcpCall");
            catalog_tools.remove("toolCall");
            catalog_tools.remove("codeMode");

            if !use_harness_code_mode {
                tools_map.remove("codeMode");
            }
            if use_native_tool_search || use_harness_tool_search || use_native_ptc {
                tools_map.remove("toolSearch");
                tools_map.remove("toolCall");
            }

            let mcp_enabled = teardown
                .tool_ctx
                .agent_config
                .as_ref()
                .is_some_and(|c| c.enable_mcp)
                && teardown.tool_ctx.mcp_tool_cache.is_some()
                && cowork_tools::mcp_access_enabled(teardown.tool_ctx);

            // Reconcile standard-mode MCP tools against `effective_tool_calling` (not just the
            // base `agent_config` read by `create_builtin_tools`), so overriding
            // `deferredToolSearch` from `true` to `false` still exposes `toolSearch` + `mcpCall`.
            if mcp_enabled && !use_native_tool_search && !use_harness_tool_search && !use_native_ptc
            {
                tools_map
                    .entry("toolSearch".to_owned())
                    .or_insert_with(|| Arc::new(cowork_tools::McpToolSearchTool));
                tools_map
                    .entry("mcpCall".to_owned())
                    .or_insert_with(|| Arc::new(cowork_tools::McpCallTool));
            } else if !mcp_enabled && !use_harness_tool_search && !use_harness_code_mode {
                tools_map.remove("toolSearch");
                tools_map.remove("mcpCall");
            }

            if (effective_tool_calling.deferred_tool_search || effective_tool_calling.code_mode)
                && mcp_enabled
                && (use_native_tool_search || use_harness_tool_search || use_native_ptc)
            {
                tools_map.remove("mcpCall");
            }

            let mut mcp_prompt_catalog = McpPromptCatalog::default();
            let mut mcp_errors: Vec<cowork_mcp::McpToolErrorEntry> = Vec::new();
            let mut standard_mcp_adapters: HashMap<String, Arc<dyn cowork_tools::BuiltinTool>> =
                HashMap::new();

            if mcp_enabled
                && let (Some(cache), Some(agent_cfg)) = (
                    &teardown.tool_ctx.mcp_tool_cache,
                    &teardown.tool_ctx.agent_config,
                )
            {
                let agent_cfg_cloned = Arc::clone(agent_cfg);
                let env_cloned = teardown.tool_ctx.env.clone();
                let read_only_role = teardown.tool_ctx.read_only_role;
                let allowed_servers = teardown.tool_ctx.allowed_mcp_servers.clone();
                let load_fut = cache.with_tools_and_servers(
                    &agent_cfg_cloned,
                    &env_cloned,
                    &teardown.tool_ctx.session_id,
                    move |loaded, servers, errors| {
                        let mut server_map: std::collections::BTreeMap<String, McpPromptServer> =
                            std::collections::BTreeMap::new();
                        for meta in servers {
                            if !cowork_tools::mcp_server_allowed(
                                read_only_role,
                                allowed_servers.as_ref(),
                                &meta.server_name,
                            ) {
                                continue;
                            }
                            let title = meta
                                .server_info
                                .get("title")
                                .or_else(|| meta.server_info.get("name"))
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned);
                            server_map.insert(
                                meta.server_name.clone(),
                                McpPromptServer {
                                    name: meta.server_name.clone(),
                                    title,
                                    instructions: meta.instructions.clone(),
                                    tools: Vec::new(),
                                },
                            );
                        }

                        let mut adapters: Vec<Arc<dyn cowork_tools::BuiltinTool>> = Vec::new();
                        for t in loaded {
                            if !cowork_tools::mcp_server_allowed(
                                read_only_role,
                                allowed_servers.as_ref(),
                                &t.server_name,
                            ) {
                                continue;
                            }
                            let entry =
                                server_map.entry(t.server_name.clone()).or_insert_with(|| {
                                    McpPromptServer {
                                        name: t.server_name.clone(),
                                        title: None,
                                        instructions: t.invoker.server_instructions(),
                                        tools: Vec::new(),
                                    }
                                });
                            if entry.instructions.is_none() {
                                entry.instructions = t.invoker.server_instructions();
                            }
                            entry.tools.push(McpPromptTool {
                                qualified_name: t.qualified_name.clone(),
                                raw_name: t.raw_tool_name.clone(),
                                description: t.description.clone(),
                            });
                            adapters.push(cowork_tools::LoadedMcpBuiltinToolAdapter::into_builtin(
                                t.clone(),
                            ));
                        }

                        let filtered_errors: Vec<cowork_mcp::McpToolErrorEntry> = errors
                            .iter()
                            .filter(|e| {
                                cowork_tools::mcp_server_allowed(
                                    read_only_role,
                                    allowed_servers.as_ref(),
                                    &e.server,
                                )
                            })
                            .cloned()
                            .collect();
                        let prompt_servers: Vec<McpPromptServer> =
                            server_map.into_values().collect();
                        Box::pin(async move { (adapters, prompt_servers, filtered_errors) })
                    },
                );

                let cancelled = self.cancel_token.is_cancelled() || *self.cancel_rx.borrow();
                let load_outcome = if cancelled {
                    None
                } else {
                    let mut rx = self.cancel_rx.clone();
                    tokio::select! {
                        res = load_fut => Some(res),
                        _ = self.cancel_token.cancelled() => None,
                        _ = async {
                            while rx.changed().await.is_ok() {
                                if *rx.borrow() {
                                    break;
                                }
                            }
                        } => None,
                    }
                };

                match load_outcome {
                    Some(Ok((mcp_adapters, prompt_servers, filtered_errors))) => {
                        let existing_keys: BTreeSet<String> =
                            catalog_tools.keys().cloned().collect();
                        mcp_prompt_catalog.servers = prompt_servers;
                        mcp_prompt_catalog.errors = filtered_errors
                            .iter()
                            .map(|e| (e.server.clone(), e.error.clone()))
                            .collect();
                        mcp_errors = filtered_errors;
                        for adapter in mcp_adapters {
                            let name = adapter.name().to_owned();
                            if !existing_keys.contains(&name) {
                                if effective_tool_calling.deferred_tool_search
                                    || effective_tool_calling.code_mode
                                {
                                    catalog_tools.insert(name.clone(), Arc::clone(&adapter));
                                    if use_native_tool_search
                                        || use_harness_tool_search
                                        || use_native_ptc
                                    {
                                        tools_map.insert(name, adapter);
                                    }
                                } else {
                                    standard_mcp_adapters.insert(name, adapter);
                                }
                            }
                        }
                    }
                    Some(Err(err)) => {
                        mcp_prompt_catalog.load_error = Some(err.clone());
                        mcp_errors.push(cowork_mcp::McpToolErrorEntry {
                            server: "mcp".to_owned(),
                            error: err,
                        });
                    }
                    None => {}
                }
            }
            let deferred_catalog =
                DeferredToolCatalog::new(catalog_tools).with_mcp_errors(mcp_errors);
            if use_harness_code_mode {
                let tool = Arc::new(if effective_tool_calling.deferred_tool_search {
                    CodeModeTool::deferred(deferred_catalog.clone())
                } else {
                    CodeModeTool::new(deferred_catalog.clone(), None)
                });
                // Codex's dynamic bridge dispatches outside this step loop.
                if self.cfg.provider != ProviderName::CodexCli {
                    cells = Some(CodeModeCells::new(tool.clone()));
                }
                tools_map.insert("codeMode".to_owned(), tool);
                if !effective_tool_calling.deferred_tool_search {
                    tools_map.insert(
                        "toolSearch".to_owned(),
                        Arc::new(CatalogToolSearchTool::new(deferred_catalog.clone(), None)),
                    );
                }
            }

            let mut deferred_tool_names: Vec<String> = if use_native_tool_search {
                tools_map
                    .keys()
                    .filter(|name| {
                        name.as_str() != "codeMode"
                            && !NATIVE_EAGER_CORE_TOOLS
                                .iter()
                                .any(|core| core.eq_ignore_ascii_case(name))
                    })
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            };
            deferred_tool_names.sort();

            let wire_ptc_kind = match native_ptc_kind {
                Some(NativeProgrammaticToolCallingKind::CodexCodeMode) => None,
                other => other,
            };
            let mut programmatic_tool_names: Vec<String> = if let Some(ptc_kind) = wire_ptc_kind {
                tools_map
                    .values()
                    .map(|t| t.definition())
                    .filter(|def| is_programmatic_eligible_tool(def, ptc_kind))
                    .map(|def| def.name)
                    .collect()
            } else {
                Vec::new()
            };
            programmatic_tool_names.sort();

            let codex_code_mode = if self.cfg.provider == ProviderName::CodexCli
                && effective_tool_calling.code_mode
            {
                Some(matches!(
                    native_ptc_kind,
                    Some(NativeProgrammaticToolCallingKind::CodexCodeMode)
                ))
            } else {
                None
            };

            let native_plan = NativeToolCallingPlan {
                tool_search: native_ts_kind,
                deferred_tool_names,
                programmatic_tool_calling: wire_ptc_kind,
                programmatic_tool_names,
                codex_code_mode,
            };

            self.codex_catalog.publish(BridgeCatalogState {
                tools: tools_map.clone(),
                deferred: use_harness_tool_search
                    .then(|| (deferred_catalog.clone(), Arc::clone(&shared_activated))),
                cost_tracker_bridge: teardown.tool_ctx.cost_tracker_bridge.clone(),
            });
            (
                tools_map,
                deferred_catalog,
                use_harness_tool_search,
                use_native_tool_search,
                use_harness_code_mode,
                use_native_ptc,
                native_plan,
                standard_mcp_adapters,
                mcp_prompt_catalog,
            )
        };

        let mcp_prompt_mode =
            if use_harness_code_mode && effective_tool_calling.deferred_tool_search {
                McpPromptMode::CodeModeDeferred
            } else if use_harness_code_mode {
                McpPromptMode::CodeModeOnly
            } else if use_harness_tool_search {
                McpPromptMode::HarnessDeferred
            } else if use_native_tool_search {
                McpPromptMode::NativeDeferred
            } else {
                McpPromptMode::StandardProxy
            };
        let effective_system_prompt =
            render_mcp_prompt_section(&mcp_prompt_catalog, mcp_prompt_mode)
                .map(|section| insert_mcp_prompt_section(&self.cfg.system_prompt, &section))
                .unwrap_or_else(|| self.cfg.system_prompt.clone());

        let mut step_provider_options = self.cfg.provider_options.clone();
        if self.tools_disabled {
            step_provider_options.insert(
                COWORK_TOOLS_DISABLED_OPTION_KEY.to_owned(),
                Value::Bool(true),
            );
        } else {
            step_provider_options.remove(COWORK_TOOLS_DISABLED_OPTION_KEY);
            if !native_plan.is_empty() {
                write_native_tool_calling_plan(&mut step_provider_options, &native_plan);
            }
        }
        // Provider-executed MCP servers (Gemini `nativeMcpServer(s)`) are called by the provider,
        // never by Cowork, so this session's MCP permissions decide which ones are declared at
        // all: the same rule as the Cowork-executed MCP tools registered above.
        let enable_mcp = teardown
            .tool_ctx
            .agent_config
            .as_ref()
            .is_some_and(|c| c.enable_mcp);
        retain_google_native_mcp_servers(&mut step_provider_options, |server| {
            native_mcp_server_allowed(
                enable_mcp,
                teardown.tool_ctx.read_only_role,
                teardown.tool_ctx.allowed_mcp_servers.as_ref(),
                server,
            )
        });

        let projector = Arc::new(Mutex::new(StreamEventProjector::new(
            &self.cfg.thread_id,
            ProjectorCapabilities {
                tool_retry_lineage: self.cfg.tool_retry_lineage,
            },
        )));

        let retry_tracker = Arc::new(ToolRetryAttemptTracker::new(
            self.tool_retry_targets.clone(),
        ));
        let emit_stream_event = |proj: &mut StreamEventProjector, ev: &StreamEvent| {
            project_and_send(proj, &retry_tracker, sink.as_ref(), ev);
        };
        let make_code_mode_sink = |call_id: &str| -> CodeModeCallEventSink {
            let item_prefix = format!("toolCall:{}:", self.cfg.turn_id);
            let parent_key = projector
                .lock()
                .current_tool_item_id(&self.cfg.turn_id, call_id)
                .and_then(|id| id.strip_prefix(&item_prefix))
                .unwrap_or(call_id)
                .to_owned();
            build_code_mode_call_sink(
                self.cfg.turn_id.clone(),
                parent_key,
                Arc::clone(&projector),
                Arc::clone(&retry_tracker),
                Arc::clone(&sink),
                Arc::clone(&code_mode_events_open),
            )
        };

        for event in self.opening_events() {
            emit_stream_event(&mut projector.lock(), &event);
        }

        let mut current_continuation = initial_continuation;
        let mut total_usage = TurnUsage::default();
        let mut last_assistant_text: Option<String> = None;
        let mut status = "completed".to_owned();
        let max_steps = self.cfg.max_steps.max(1);
        // True only when the final loop iteration ran to completion (no `break`), i.e. the turn
        // used up its step budget.
        let mut steps_exhausted = false;
        // Native steers that could not be recorded into history because their step aborted or
        // failed without partial assistant output; held here so turn-end settlement rejects them
        // with correlated errors.
        let mut unrecorded_native_steers = Vec::new();
        // Precompute static tool definitions once per turn; only harness `toolSearch` mutates them.
        let mut static_step_tools: Option<(Vec<ToolDefinition>, Vec<String>)> =
            if self.tools_disabled {
                Some((Vec::new(), Vec::new()))
            } else if !use_harness_tool_search {
                let mut defs: Vec<ToolDefinition> = if use_native_tool_search {
                    let deferred_set: HashSet<&str> = native_plan
                        .deferred_tool_names
                        .iter()
                        .map(String::as_str)
                        .collect();
                    let mut defs: Vec<ToolDefinition> =
                        tools_map.values().map(|t| t.definition()).collect();
                    defs.sort_by(|a, b| {
                        let a_def = deferred_set.contains(a.name.as_str());
                        let b_def = deferred_set.contains(b.name.as_str());
                        a_def.cmp(&b_def).then_with(|| a.name.cmp(&b.name))
                    });
                    defs
                } else {
                    tools_map.values().map(|t| t.definition()).collect()
                };
                if let Some(cells) = &cells {
                    cells.extend_definitions(&mut defs);
                }
                let names: Vec<String> = defs.iter().map(|d| d.name.clone()).collect();
                Some((defs, names))
            } else {
                None
            };
        let mut cached_deferred_tools: Option<(usize, Vec<ToolDefinition>, Vec<String>)> = None;
        // Only local function dispatch is safe for a speculative request. Provider-side
        // tools, live agent sessions and Gemini interactions can run actions autonomously.
        let local_only = !self.tools_disabled
            && native_plan.is_empty()
            && !matches!(
                self.cfg.provider,
                ProviderName::CodexCli
                    | ProviderName::ClaudeSdk
                    | ProviderName::AntigravityAcp
                    | ProviderName::Google
            );
        let mut compaction = Compaction::new(self.compaction_threshold.filter(|_| local_only));

        'step_loop: for step_index in 0..max_steps {
            steps_exhausted = false;
            if !history_requires_unmixed_continuation(&history)
                && let Some(usage) = compaction.collect(false).await
            {
                accumulate_usage(&mut total_usage, &usage);
                if compaction.is_compacted() {
                    current_continuation = None;
                }
            }
            if self.cancel_token.is_cancelled() || *self.cancel_rx.borrow() {
                status = "interrupted".to_owned();
                break 'step_loop;
            }

            let budget_exceeded_msg = {
                let mut guard = shared_cost.lock();
                if guard.0.is_budget_exceeded() {
                    let b = guard.0.get_budget_status();
                    let cur = b.current_cost_usd.unwrap_or_default();
                    let thr = b.stop_at_usd.unwrap_or_default();
                    let msg =
                        format!("Session cost budget exceeded (${cur:.4} >= ${thr:.4} stopAtUsd).");
                    let emit_notif = !guard.1;
                    guard.1 = true;
                    Some((cur, thr, msg, emit_notif))
                } else {
                    None
                }
            };
            if let Some((cur, thr, msg, emit_notif)) = budget_exceeded_msg {
                if emit_notif {
                    let notif = SessionBudgetNotification::exceeded(
                        self.cfg.thread_id.clone(),
                        cur,
                        thr,
                        msg.clone(),
                    );
                    sink.send_notification(notif.method_name(), notif.to_json_value());
                }
                emit_stream_event(
                    &mut projector.lock(),
                    &StreamEvent::Error {
                        turn_id: self.cfg.turn_id.clone(),
                        message: msg,
                        code: Some("validation_failed".to_owned()),
                        steer_request_id: None,
                        client_message_id: None,
                    },
                );
                status = "failed".to_owned();
                break 'step_loop;
            }

            // Step-boundary injection of any queued `turn/steer` prompts. Deferred when the
            // trailing step is an unmixed provider continuation (`requiresContinuationStep` or an
            // Anthropic programmatic `code_execution` `tool_result` turn that rejects mixed text).
            steer.settle_native_deliveries().await;
            if !history_requires_unmixed_continuation(&history) {
                for entry in steer.drain_pending() {
                    record_steer_message(
                        &self.cfg.turn_id,
                        entry,
                        &mut history,
                        &mut projector.lock(),
                        &emit_stream_event,
                    );
                }
            }

            let (step_tool_defs, auth_names): (Vec<ToolDefinition>, Vec<String>) =
                if let Some((defs, names)) = &static_step_tools {
                    (defs.clone(), names.clone())
                } else {
                    let activated = shared_activated.lock();
                    let act_len = activated.len();
                    if let Some((prev_len, defs, names)) = &cached_deferred_tools
                        && *prev_len == act_len
                    {
                        (defs.clone(), names.clone())
                    } else {
                        let mut defs = deferred_catalog.active_tool_definitions_with_code_mode(
                            &activated,
                            tools_map.get("codeMode"),
                        );
                        if let Some(cells) = &cells {
                            cells.extend_definitions(&mut defs);
                        }
                        // Deferral only hides schemas; it withholds nothing. Providers derive
                        // their native tools and sandbox from this list, so it names every
                        // permitted tool, not just the ones declared so far.
                        let mut names: Vec<String> = defs.iter().map(|d| d.name.clone()).collect();
                        for name in deferred_catalog.inner_tools().keys() {
                            if !activated.contains(name) {
                                names.push(name.clone());
                            }
                        }
                        if enable_mcp && cowork_tools::mcp_access_enabled(teardown.tool_ctx) {
                            names.push("mcpCall".to_owned());
                        }
                        cached_deferred_tools = Some((act_len, defs.clone(), names.clone()));
                        (defs, names)
                    }
                };

            // The stored fingerprint covers the post-assistant prefix, while `history` already
            // holds the new tool results / user message. Fingerprint validation therefore belongs
            // to the transports, which check it against their candidate prefix splits
            // (`candidate_continuation_splits`); here only drop state for another provider/model.
            let valid_cont = current_continuation
                .as_ref()
                .filter(|c| {
                    c.provider_id() == self.cfg.provider.as_str() && c.model() == self.cfg.model_id
                })
                .cloned();

            // The harness owns step retries (TS `runTurn.ts` parity: "Cowork owns retries; SDK
            // retries must not multiply its attempt count"). Transports still bound each HTTP
            // attempt with the same timeouts, but run a single attempt so a persistently
            // failing step costs `max_attempts` requests, not `max_attempts²`.
            //
            // `timeoutMs` (response-header timeout per attempt) and `stepTimeoutMs` (wall clock
            // for every attempt, the whole streamed response and backoff) come from this
            // provider's `providerOptions` section and fail closed when invalid
            // (`resolvePiRequestPolicy` parity); `cfg.step_timeout_ms` is the default step budget.
            //
            // The Codex app-server runs a whole agentic loop per step and TS never capped it at the
            // turn level (only its startup RPCs time out), so it gets no step deadline here.
            let exempt_from_step_budget = matches!(
                self.cfg.provider,
                ProviderName::CodexCli | ProviderName::ClaudeSdk | ProviderName::AntigravityAcp
            );
            let policy = match step_request_policy(&self.cfg, exempt_from_step_budget) {
                Ok(policy) => policy,
                Err(message) => {
                    emit_stream_event(
                        &mut projector.lock(),
                        &StreamEvent::Error {
                            turn_id: self.cfg.turn_id.clone(),
                            message,
                            code: Some("validation_failed".to_owned()),
                            steer_request_id: None,
                            client_message_id: None,
                        },
                    );
                    status = "failed".to_owned();
                    break 'step_loop;
                }
            };
            let req_tools_for_fp = step_tool_defs.clone();
            let req_auth_for_fp = auth_names.clone();
            let view = compaction.view(&history);
            let make_request = |tools, auth_names, continuation| ProviderStepRequest {
                model_id: self.cfg.model_id.clone(),
                base_url: self.cfg.base_url.clone(),
                api_key: self.cfg.api_key.clone(),
                extra_headers: self.cfg.extra_headers.clone(),
                system_prompt: effective_system_prompt.clone(),
                messages: view.to_vec(),
                tools,
                authorized_tool_names: Some(auth_names),
                provider_options: step_provider_options.clone(),
                continuation,
                policy: RequestPolicy {
                    max_attempts: 1,
                    ..policy
                },
                turn_id: self.cfg.turn_id.clone(),
            };
            let mut req_slot = Some(make_request(step_tool_defs, auth_names, valid_cont));

            let budget = if exempt_from_step_budget {
                StepBudget::unbounded(Some(self.cancel_token.clone()))
            } else {
                // A steer can supersede one HTTP generation without stopping its parent turn.
                StepBudget::new(
                    policy.step_timeout_ms,
                    Some(self.cancel_token.child_token()),
                )
            };
            let partial_output = Mutex::new(PartialStepOutput::default());
            let transport_step = Arc::clone(&transport);
            let step_started = std::time::Instant::now();
            let max_attempts = policy.max_attempts.max(1);
            let mut delivered_steers = Vec::new();
            let step_result = {
                // Native acknowledgements, provider tokens, and detached Code Mode cells share one
                // ordered projector; never hold the mutex across an `.await`.
                let mut sink_fn = |ev: StreamEvent| {
                    partial_output.lock().observe(&ev);
                    emit_stream_event(&mut projector.lock(), &ev);
                };
                let step = async {
                    execute_step_with_sink(
                        &policy,
                        &budget,
                        &mut sink_fn,
                        &mut |attempt, mut emit_cb| {
                            // Only the attempt that ends the step can leave partial output behind.
                            partial_output.lock().clear();
                            let t = Arc::clone(&transport_step);
                            // Move without cloning on the final/single attempt (saves cloning full history).
                            let r = if attempt >= max_attempts {
                                req_slot.take().expect("req_slot present on final attempt")
                            } else {
                                req_slot
                                    .as_ref()
                                    .expect("req_slot present on retry attempt")
                                    .clone()
                            };
                            let b = budget.clone();
                            async move { t.stream_step(r, &b, &mut *emit_cb).await }
                        },
                    )
                    .await
                };
                tokio::pin!(step);
                // App-server/SDKs own agent loops. A tool batch or a required protocol
                // continuation must also finish before injecting more user input.
                let can_redirect = !exempt_from_step_budget
                    && step_index + 1 < max_steps
                    && !history_requires_unmixed_continuation(&history);
                loop {
                    tokio::select! {
                        biased;
                        entries = steer.next_native_delivery(), if self.cfg.provider == ProviderName::CodexCli => {
                            for entry in &entries {
                                emit_steer_user_message_event(
                                    &self.cfg.turn_id, entry, &mut projector.lock(), &emit_stream_event,
                                );
                            }
                            delivered_steers.extend(entries);
                        }
                        result = &mut step => break Some(result),
                        () = steer.wait_for_pending(), if can_redirect => {
                            if partial_output.lock().tool_activity || self.cancel_token.is_cancelled() {
                                break Some(step.await);
                            }
                            budget.cancellation_token().cancel();
                            break None;
                        }
                    }
                }
            };

            let model_call = |outcome: ModelCallOutcome<'_>| {
                sink.record_model_call(&ModelCallRecord {
                    step_number: step_index + 1,
                    provider: self.cfg.provider,
                    model_id: &self.cfg.model_id,
                    duration_ms: step_started.elapsed().as_millis() as u64,
                    system_prompt: &effective_system_prompt,
                    messages: &view,
                    outcome,
                });
            };
            let Some(step_result) = step_result else {
                model_call(ModelCallOutcome::Failed {
                    message: "Generation superseded by user steering.",
                    code: Some("steered"),
                    aborted: true,
                });
                // Close the old bubble before the steer, even when no TextEnd arrived.
                for notif in projector.lock().finish_partial_step(&self.cfg.turn_id) {
                    sink.send_notification(&notif.method, notif.params);
                }
                if let Some(partial) = partial_output.into_inner().into_message() {
                    history.push(partial);
                }
                current_continuation = None;
                continue 'step_loop;
            };
            if step_result
                .as_ref()
                .is_err_and(|err| err.is_abort || self.cancel_token.is_cancelled())
            {
                steer.interrupt_codex_if_bound();
            }
            steer.clear_codex_binding();
            // Acknowledgements racing completion still need their user item, but only if the step
            // actually records them into history (so an abort or partial-less failure does not
            // emit a ghost `UserMessage`). Those already shown live are never resubmitted.
            steer.settle_native_deliveries().await;
            let settled_steers = steer.take_natively_delivered();
            let step_ok = match step_result {
                Ok(res) => {
                    for entry in settled_steers {
                        emit_steer_user_message_event(
                            &self.cfg.turn_id,
                            &entry,
                            &mut projector.lock(),
                            &emit_stream_event,
                        );
                        delivered_steers.push(entry);
                    }
                    model_call(ModelCallOutcome::Completed {
                        assistant: &res.assistant,
                        usage: &res.usage,
                    });
                    res
                }
                Err(err) => {
                    let is_abort = err.is_abort || self.cancel_token.is_cancelled();
                    model_call(ModelCallOutcome::Failed {
                        message: &err.message,
                        code: err.code.as_deref(),
                        aborted: is_abort,
                    });
                    if is_abort {
                        status = "interrupted".to_owned();
                        unrecorded_native_steers.extend(delivered_steers);
                        unrecorded_native_steers.extend(settled_steers);
                    } else {
                        status = "failed".to_owned();
                        // Never leave a dangling user tail or include tool calls that didn't run.
                        if let Some(partial) = partial_output.into_inner().into_message() {
                            for entry in settled_steers {
                                emit_steer_user_message_event(
                                    &self.cfg.turn_id,
                                    &entry,
                                    &mut projector.lock(),
                                    &emit_stream_event,
                                );
                                delivered_steers.push(entry);
                            }
                            history
                                .extend(delivered_steers.into_iter().map(build_steer_user_message));
                            history.push(partial);
                        } else {
                            unrecorded_native_steers.extend(delivered_steers);
                            unrecorded_native_steers.extend(settled_steers);
                        }
                        emit_stream_event(
                            &mut projector.lock(),
                            &StreamEvent::Error {
                                turn_id: self.cfg.turn_id.clone(),
                                message: err.message,
                                code: err.code,
                                steer_request_id: None,
                                client_message_id: None,
                            },
                        );
                    }
                    break 'step_loop;
                }
            };

            accumulate_usage(&mut total_usage, &step_ok.usage);
            let (warn_notif, stop_notif) = {
                let mut guard = shared_cost.lock();
                let budget_before = guard.0.get_budget_status();
                let warn_before = budget_before.warning_triggered;
                let stop_before = budget_before.stop_triggered;
                // A step that ran several models (native subagents on another model) prices
                // each model's tokens at its own rates; otherwise this records as one model.
                guard.0.record_turn_by_model(
                    &self.cfg.turn_id,
                    self.cfg.provider,
                    &self.cfg.model_id,
                    step_ok.usage.clone(),
                    &step_ok.model_usages,
                );
                let budget_now = guard.0.get_budget_status();
                let warn_evt = (!warn_before && budget_now.warning_triggered).then(|| {
                    (
                        budget_now.current_cost_usd.unwrap_or_default(),
                        budget_now.warn_at_usd.unwrap_or_default(),
                    )
                });
                let stop_evt = (!stop_before && budget_now.stop_triggered && !guard.1).then(|| {
                    guard.1 = true;
                    (
                        budget_now.current_cost_usd.unwrap_or_default(),
                        budget_now.stop_at_usd.unwrap_or_default(),
                    )
                });
                (warn_evt, stop_evt)
            };
            if let Some((cur, thr)) = warn_notif {
                let notif = SessionBudgetNotification::warning(
                    self.cfg.thread_id.clone(),
                    cur,
                    thr,
                    format!(
                        "Session cost (${cur:.4}) reached budget warning threshold (${thr:.4})."
                    ),
                );
                sink.send_notification(notif.method_name(), notif.to_json_value());
            }
            if let Some((cur, thr)) = stop_notif {
                let notif = SessionBudgetNotification::exceeded(
                    self.cfg.thread_id.clone(),
                    cur,
                    thr,
                    format!("Session cost budget exceeded (${cur:.4} >= ${thr:.4} stopAtUsd)."),
                );
                sink.send_notification(notif.method_name(), notif.to_json_value());
            }

            if let Some(text) = assistant_content_text(&step_ok.assistant.content) {
                last_assistant_text = Some(text);
            }
            let mut tool_calls = Vec::<ToolBatchCall>::new();
            let mut caller_meta_by_index = Vec::<Option<Map<String, Value>>>::new();
            for block in &step_ok.assistant.content {
                if let ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                    provider_meta,
                    ..
                } = block
                {
                    let mut caller_extra = Map::new();
                    for key in ["openaiCaller", "anthropicCaller"] {
                        if let Some(val) = provider_meta.extra.get(key) {
                            caller_extra.insert(key.to_owned(), val.clone());
                        }
                    }
                    caller_meta_by_index.push((!caller_extra.is_empty()).then_some(caller_extra));
                    tool_calls.push(ToolBatchCall {
                        call_id: id.clone(),
                        tool_name: name.clone(),
                        arguments: arguments.clone(),
                    });
                }
            }

            let requires_continuation_step = step_ok
                .assistant
                .provider_meta
                .extra
                .get("requiresContinuationStep")
                .and_then(Value::as_bool)
                == Some(true);

            // Snapshot the exact input of the completed step, before appending the
            // assistant's calls. Their matching results will always stay in the tail.
            if compaction.observe(step_ok.usage.prompt_tokens, &history)
                && !tool_calls.is_empty()
                && step_index + 1 < max_steps
                && !requires_continuation_step
                && !history_requires_unmixed_continuation(&history)
                && !cells.as_ref().is_some_and(CodeModeCells::has_pending)
                && !self.cancel_token.is_cancelled()
                && !shared_cost.lock().0.is_budget_exceeded()
            {
                let request = make_request(req_tools_for_fp.clone(), req_auth_for_fp.clone(), None);
                let provider = self.cfg.provider;
                let model = self.cfg.model_id.clone();
                let bridge = TurnSharedCostBridge {
                    state: shared_cost.clone(),
                    sink: sink.clone(),
                    session_id: self.cfg.thread_id.clone(),
                    turn_id: self.cfg.turn_id.clone(),
                };
                compaction.start(
                    transport.clone(),
                    request,
                    history.len(),
                    &self.cancel_token,
                    move |result| {
                        let _ = bridge.charge(|tracker| {
                            tracker.record_turn_by_model(
                                &bridge.turn_id,
                                provider,
                                &model,
                                result.usage.clone(),
                                &result.model_usages,
                            );
                            Ok(())
                        });
                    },
                );
            }
            history.extend(delivered_steers.into_iter().map(build_steer_user_message));

            let persisted_assistant = step_ok
                .persisted_assistant
                .unwrap_or_else(|| step_ok.assistant.clone());
            history.push(persisted_assistant);

            if let Some(mut next_cont) = step_ok.continuation {
                // Native transports stamp their own prefix; only compute the fallback on a miss.
                if let ProviderContinuationState::OpenAi {
                    request_fingerprint,
                    ..
                }
                | ProviderContinuationState::Google {
                    request_fingerprint,
                    ..
                } = &mut next_cont
                    && request_fingerprint.is_empty()
                {
                    let tools: Vec<_> = req_tools_for_fp
                        .iter()
                        .filter_map(|d| serde_json::to_value(d).ok())
                        .collect();
                    *request_fingerprint =
                        compute_continuation_fingerprint(&ContinuationFingerprintInput {
                            provider: self.cfg.provider.as_str(),
                            model_id: &self.cfg.model_id,
                            system_prompt: &effective_system_prompt,
                            tools: &tools,
                            authorized_tool_names: Some(req_auth_for_fp.as_slice()),
                            canonical_prefix: &compaction.view(&history),
                            stream_options: &step_provider_options,
                        });
                }
                current_continuation = Some(next_cont);
            }

            if tool_calls.is_empty() {
                if requires_continuation_step && !self.cancel_token.is_cancelled() {
                    steps_exhausted = true;
                    continue 'step_loop;
                }
                // End-of-pass race check: if a `turn/steer` arrived while the final response
                // streamed, continue inside the SAME `turnId` instead of closing the turn!
                if steer.has_pending() && !self.cancel_token.is_cancelled() {
                    steps_exhausted = true;
                    continue 'step_loop;
                }
                break 'step_loop;
            }

            // Partition deferred meta-tools (`toolSearch` / `toolCall`) + normal tools,
            // preserving exact call order and parallel-read batching. Pair every result by
            // occurrence index so duplicate `call_id`s stay 1:1 with their own call metadata.
            // When `tools_disabled` is active for this turn, refuse any hallucinated tool call
            // without side effects.
            let mut result_slots: Vec<Option<ContentBlock>> = vec![None; tool_calls.len()];
            let mut interrupted_mid_batch = false;
            if self.tools_disabled {
                for (call_idx, call) in tool_calls.iter().enumerate() {
                    if self.cancel_token.is_cancelled() || *self.cancel_rx.borrow() {
                        interrupted_mid_batch = true;
                        break;
                    }
                    result_slots[call_idx] = Some(finalize_tool_call_result(
                        &self.cfg.turn_id,
                        ToolCallIdent {
                            call_id: &call.call_id,
                            tool_name: &call.tool_name,
                            inner_tool_name: None,
                        },
                        Err(cowork_tools::ToolError::Execution(format!(
                            "Tool '{}' is unavailable because tools are disabled for this turn.",
                            call.tool_name
                        ))),
                        teardown.tool_ctx,
                        None,
                        &mut projector.lock(),
                        &emit_stream_event,
                    ));
                }
            } else {
                let mut idx = 0usize;
                while idx < tool_calls.len() {
                    if self.cancel_token.is_cancelled() || *self.cancel_rx.borrow() {
                        interrupted_mid_batch = true;
                        break;
                    }

                    let call = &tool_calls[idx];
                    if let Some(cells) = &mut cells
                        && cells.handles(call)
                    {
                        let code_mode_ctx = (call.tool_name == "codeMode").then(|| {
                            let mut ctx = teardown.tool_ctx.clone();
                            ctx.on_code_mode_call = Some(make_code_mode_sink(&call.call_id));
                            ctx
                        });
                        let dispatch_ctx = code_mode_ctx.as_ref().unwrap_or(teardown.tool_ctx);
                        let result = cells.dispatch(call, dispatch_ctx).await;
                        result_slots[idx] = Some(finalize_tool_call_result(
                            &self.cfg.turn_id,
                            ToolCallIdent {
                                call_id: &call.call_id,
                                tool_name: &call.tool_name,
                                inner_tool_name: None,
                            },
                            result,
                            teardown.tool_ctx,
                            // A running cell's small control message must always include its id.
                            if cells.has_pending() {
                                None
                            } else {
                                self.cfg.overflow_threshold_chars
                            },
                            &mut projector.lock(),
                            &emit_stream_event,
                        ));
                        if self.cancel_token.is_cancelled() || *self.cancel_rx.borrow() {
                            interrupted_mid_batch = true;
                            break;
                        }
                        idx += 1;
                        continue;
                    }
                    if use_harness_tool_search
                        && matches!(call.tool_name.as_str(), "toolSearch" | "toolCall")
                    {
                        let (inner_name, raw_res) = if call.tool_name == "toolSearch" {
                            match teardown.tool_ctx.check_before_tool_invocation("toolSearch") {
                                Err(e) => (None, Err(e)),
                                Ok(()) => {
                                    match deferred_catalog.execute_tool_search(&call.arguments) {
                                        Ok(found) => {
                                            let mut act = shared_activated.lock();
                                            for n in found.discovered_names {
                                                act.insert(n);
                                            }
                                            (None, Ok(ToolOutput::Json(found.value)))
                                        }
                                        Err(e) => (None, Err(e)),
                                    }
                                }
                            }
                        } else {
                            let inner = call
                                .arguments
                                .get("name")
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                            if let Some(ref n) = inner {
                                shared_activated.lock().insert(n.clone());
                            }
                            let r = deferred_catalog
                                .execute_tool_call(&call.arguments, teardown.tool_ctx)
                                .await;
                            (inner, r)
                        };

                        result_slots[idx] = Some(finalize_tool_call_result(
                            &self.cfg.turn_id,
                            ToolCallIdent {
                                call_id: &call.call_id,
                                tool_name: &call.tool_name,
                                inner_tool_name: inner_name.as_deref(),
                            },
                            raw_res,
                            teardown.tool_ctx,
                            self.cfg.overflow_threshold_chars,
                            &mut projector.lock(),
                            &emit_stream_event,
                        ));
                        if self.cancel_token.is_cancelled() || *self.cancel_rx.borrow() {
                            interrupted_mid_batch = true;
                            break;
                        }
                        idx += 1;
                        continue;
                    }

                    let batch_start = idx;
                    if call.tool_name == "codeMode" {
                        // Isolate each `codeMode` call so its nested observer binds to its own call ID.
                        idx += 1;
                    } else {
                        while idx < tool_calls.len()
                            && !cells.as_ref().is_some_and(|c| c.handles(&tool_calls[idx]))
                            && tool_calls[idx].tool_name != "codeMode"
                            && !(use_harness_tool_search
                                && matches!(
                                    tool_calls[idx].tool_name.as_str(),
                                    "toolSearch" | "toolCall"
                                ))
                        {
                            idx += 1;
                        }
                    }

                    let code_mode_ctx = (idx - batch_start == 1
                        && tool_calls[batch_start].tool_name == "codeMode")
                        .then(|| {
                            let mut ctx = teardown.tool_ctx.clone();
                            ctx.on_code_mode_call =
                                Some(make_code_mode_sink(&tool_calls[batch_start].call_id));
                            ctx
                        });
                    let batch_ctx = code_mode_ctx.as_ref().unwrap_or(teardown.tool_ctx);
                    let batch_results = execute_tool_batch(
                        &tools_map,
                        &tool_calls[batch_start..idx],
                        batch_ctx,
                        None,
                    )
                    .await;

                    let promote_standard_mcp = !use_harness_tool_search
                        && !use_native_tool_search
                        && !use_harness_code_mode
                        && !use_native_ptc
                        && !standard_mcp_adapters.is_empty();
                    for (offset, b_res) in batch_results.into_iter().enumerate() {
                        let call_idx = batch_start + offset;
                        if promote_standard_mcp
                            && b_res.tool_name == "toolSearch"
                            && let Ok(ref out) = b_res.output
                            && let Some(items) =
                                out.to_json_value().get("tools").and_then(Value::as_array)
                        {
                            for item in items {
                                let Some(name) = item.get("name").and_then(Value::as_str) else {
                                    continue;
                                };
                                if !tools_map.contains_key(name)
                                    && let Some(adapter) = standard_mcp_adapters.get(name)
                                {
                                    tools_map.insert(name.to_owned(), Arc::clone(adapter));
                                    if let Some((defs, names)) = static_step_tools.as_mut() {
                                        defs.push(adapter.definition());
                                        names.push(name.to_owned());
                                    }
                                }
                            }
                        }
                        // `mcpCall` runs the MCP tool its arguments name; overflow handling
                        // needs that occurrence's own name, even if call_ids collide.
                        let inner_name = tool_calls.get(call_idx).and_then(|call| {
                            cowork_tools::overflow::wrapped_tool_name(
                                &b_res.tool_name,
                                &call.arguments,
                            )
                        });
                        if call_idx < result_slots.len() {
                            result_slots[call_idx] = Some(finalize_tool_call_result(
                                &self.cfg.turn_id,
                                ToolCallIdent {
                                    call_id: &b_res.call_id,
                                    tool_name: &b_res.tool_name,
                                    inner_tool_name: inner_name,
                                },
                                b_res.output,
                                teardown.tool_ctx,
                                self.cfg.overflow_threshold_chars,
                                &mut projector.lock(),
                                &emit_stream_event,
                            ));
                        }
                    }

                    if self.cancel_token.is_cancelled() || *self.cancel_rx.borrow() {
                        interrupted_mid_batch = true;
                        break;
                    }
                }
            }

            if interrupted_mid_batch {
                // The assistant's tool calls are already in history (and interrupted turns are
                // persisted), so every occurrence must be answered: keep collected results and
                // synthesize an interruption result for each call index that never ran.
                for (call_idx, call) in tool_calls.iter().enumerate() {
                    if result_slots[call_idx].is_some() {
                        continue;
                    }
                    result_slots[call_idx] = Some(finalize_tool_call_result(
                        &self.cfg.turn_id,
                        ToolCallIdent {
                            call_id: &call.call_id,
                            tool_name: &call.tool_name,
                            inner_tool_name: None,
                        },
                        Err(cowork_tools::ToolError::Execution(
                            TOOL_INTERRUPTED_MESSAGE.to_owned(),
                        )),
                        teardown.tool_ctx,
                        None,
                        &mut projector.lock(),
                        &emit_stream_event,
                    ));
                }
            }

            let mut result_blocks = Vec::with_capacity(tool_calls.len());
            for (call_idx, slot) in result_slots.into_iter().enumerate() {
                if let Some(mut rb) = slot {
                    if let ContentBlock::ToolResult { provider_meta, .. } = &mut rb
                        && let Some(Some(caller_extra)) = caller_meta_by_index.get(call_idx)
                    {
                        for (k, v) in caller_extra {
                            provider_meta.extra.insert(k.clone(), v.clone());
                        }
                    }
                    result_blocks.push(rb);
                }
            }

            history.push(CanonicalMessage {
                id: Uuid::new_v4().to_string(),
                role: MessageRole::Tool,
                content: result_blocks,
                phase: None,
                provider: None,
                api: None,
                model: None,
                stop_reason: None,
                provider_meta: ProviderOpaqueMeta::default(),
                created_at: Utc::now().to_rfc3339(),
            });

            if interrupted_mid_batch {
                status = "interrupted".to_owned();
                break 'step_loop;
            }

            if teardown.tool_ctx.should_stop_after_tool_step() {
                break 'step_loop;
            }
            steps_exhausted = true;
        }

        if let Some(usage) = compaction.collect(true).await {
            accumulate_usage(&mut total_usage, &usage);
        }
        // A continuation over a transient view is invalid against the full saved transcript.
        if compaction.is_compacted() {
            current_continuation = None;
        }
        if let Some(cells) = &mut cells {
            cells.cancel_pending().await;
        }
        if status == "interrupted" {
            interactions.cancel_all_pending("Turn interrupted.");
            steer.interrupt_codex_if_bound();
            current_continuation = None;
        }

        // Settle `turn/steer` admission before completing the turn on every exit path. Steers
        // the native Codex turn already consumed are recorded causally before any trailing
        // assistant output (never leaving a dangling `User` tail); anything still queued (e.g.
        // the provider or a tool call was interrupted before the next step boundary) is rejected
        // with its originating ids so clients can clear the pending submission instead of
        // losing the accepted guidance silently.
        steer.clear_codex_binding();
        steer.close_admission();
        steer.settle_native_deliveries().await;
        let mut rejected_steers = unrecorded_native_steers;
        for entry in steer.take_natively_delivered() {
            if let Some(unrecorded) = record_late_native_steer_message(
                &self.cfg.turn_id,
                entry,
                &mut history,
                &mut projector.lock(),
                &emit_stream_event,
            ) {
                rejected_steers.push(unrecorded);
            }
        }
        let unsettled_native = steer.drain_unsettled_native();
        // Re-check after clearing timed-out in-flight entries so a later steer that already
        // succeeded is not left stranded behind a head-of-line-blocked RPC.
        for entry in steer.take_natively_delivered() {
            if let Some(unrecorded) = record_late_native_steer_message(
                &self.cfg.turn_id,
                entry,
                &mut history,
                &mut projector.lock(),
                &emit_stream_event,
            ) {
                rejected_steers.push(unrecorded);
            }
        }
        rejected_steers.extend(unsettled_native);
        rejected_steers.extend(steer.drain_pending());

        let rejection_message = if status == "interrupted" {
            STEER_REJECTED_INTERRUPTED
        } else if steps_exhausted {
            STEER_REJECTED_MAX_STEPS
        } else {
            STEER_REJECTED_TURN_ENDED
        };
        for entry in rejected_steers {
            emit_stream_event(
                &mut projector.lock(),
                &StreamEvent::Error {
                    turn_id: self.cfg.turn_id.clone(),
                    message: rejection_message.to_owned(),
                    code: Some("validation_failed".to_owned()),
                    steer_request_id: Some(entry.request_id),
                    client_message_id: entry.client_message_id,
                },
            );
        }

        // Running out of steps otherwise looks exactly like the model finishing its work.
        if steps_exhausted && status == "completed" {
            emit_stream_event(
                &mut projector.lock(),
                &StreamEvent::Error {
                    turn_id: self.cfg.turn_id.clone(),
                    message: max_steps_notice(max_steps),
                    code: Some("validation_failed".to_owned()),
                    steer_request_id: None,
                    client_message_id: None,
                },
            );
        }

        interactions.cancel_all_pending("Turn ended.");
        teardown.finish();

        emit_stream_event(
            &mut projector.lock(),
            &StreamEvent::TurnCompleted {
                turn_id: self.cfg.turn_id.clone(),
                status: status.clone(),
                usage: Some(total_usage.clone()),
            },
        );

        TurnRunOutcome {
            status,
            messages: history,
            usage: total_usage,
            last_assistant_text,
            updated_continuation: current_continuation,
        }
    }
}

/// A session cost tracker shared between a running turn and the session that owns it (TS
/// parity: the session and its running turn use one `SessionCostTracker`). Budget changes
/// applied here while the turn runs take effect at its next step-boundary budget check, and the
/// turn records its usage here, so the owner never holds a second, diverging copy.
#[derive(Clone)]
pub struct SharedTurnCostTracker {
    /// The tracker, plus whether this turn already announced `budgetExceeded`.
    state: Arc<Mutex<(SessionCostTracker, bool)>>,
}

impl std::fmt::Debug for SharedTurnCostTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedTurnCostTracker")
            .field(
                "budget",
                &self.with_tracker(SessionCostTracker::get_budget_status),
            )
            .finish()
    }
}

impl SharedTurnCostTracker {
    pub fn new(tracker: SessionCostTracker) -> Self {
        Self {
            state: Arc::new(Mutex::new((tracker, false))),
        }
    }

    /// Applies a budget threshold change. Lowering the hard cap to or below the current cost
    /// stops the turn at its next step boundary; clearing or raising it lets the turn continue,
    /// and a later crossing is announced again.
    pub fn update_budget(
        &self,
        update: cowork_inference::BudgetThresholdUpdate,
    ) -> Result<(), cowork_inference::InferenceError> {
        let mut guard = self.state.lock();
        guard.0.update_budget(update)?;
        if !guard.0.is_budget_exceeded() {
            guard.1 = false;
        }
        Ok(())
    }

    /// Runs `f` against the current tracker state.
    pub fn with_tracker<R>(&self, f: impl FnOnce(&SessionCostTracker) -> R) -> R {
        f(&self.state.lock().0)
    }

    /// Moves the tracker out, leaving an empty placeholder behind for any stale clone.
    pub fn take(&self) -> SessionCostTracker {
        let placeholder = SessionCostTracker::new("restoring", None);
        std::mem::replace(&mut self.state.lock().0, placeholder)
    }
}

struct RestoreCostTrackerGuard<'a> {
    target: &'a mut SessionCostTracker,
    shared: SharedTurnCostTracker,
}

impl Drop for RestoreCostTrackerGuard<'_> {
    fn drop(&mut self) {
        *self.target = self.shared.take();
    }
}

struct TurnTeardownGuard<'a> {
    tool_ctx: &'a mut ToolExecutionContext,
    installed_cost_bridge: bool,
    codex_catalog: CodexBridgeCatalog,
    steer: Arc<SteerCoordinator>,
    interactions: Arc<InteractionManager>,
    code_mode_events_open: Arc<AtomicBool>,
    completed_normally: bool,
}

impl TurnTeardownGuard<'_> {
    fn finish(mut self) {
        self.code_mode_events_open.store(false, Ordering::Release);
        if self.installed_cost_bridge {
            self.tool_ctx.cost_tracker_bridge = None;
            self.codex_catalog.clear_cost_bridge();
        }
        self.completed_normally = true;
    }
}

impl Drop for TurnTeardownGuard<'_> {
    fn drop(&mut self) {
        if self.completed_normally {
            return;
        }
        self.code_mode_events_open.store(false, Ordering::Release);
        if self.installed_cost_bridge {
            self.tool_ctx.cost_tracker_bridge = None;
            self.codex_catalog.clear_cost_bridge();
        }
        self.steer.clear_codex_binding();
        self.steer.close_admission();
        self.interactions
            .cancel_all_pending("Turn aborted unexpectedly.");
    }
}

/// Cap for projected nested `codeMode` tool payloads stored in the journal and sent over WS.
/// The JS VM itself still receives the un-truncated value from the tool bridge.
const MAX_NESTED_TOOL_ARGS_BYTES: usize = 128 * 1024;
const MAX_NESTED_TOOL_RESULT_BYTES: usize = 64 * 1024;
const NESTED_TOOL_STRING_LIMITS: [usize; 5] = [60_000, 16_000, 4_000, 1_000, 250];
const NESTED_TOOL_ARRAY_LIMITS: [usize; 3] = [64, 16, 4];

/// What the user sees when a turn stops because it used up its step budget.
fn max_steps_notice(max_steps: usize) -> String {
    let steps = if max_steps == 1 { "step" } else { "steps" };
    format!(
        "Stopped after reaching the limit of {max_steps} {steps} for one turn, so the work may be unfinished. Send another message to continue."
    )
}

fn project_and_send(
    proj: &mut StreamEventProjector,
    retry_tracker: &ToolRetryAttemptTracker,
    sink: &dyn HarnessEventSink,
    ev: &StreamEvent,
) {
    let annotated = retry_tracker.observe(ev);
    for notif in proj.project(annotated.as_ref().unwrap_or(ev)) {
        sink.send_notification(&notif.method, notif.params);
    }
}

fn build_code_mode_call_sink(
    turn_id: String,
    parent_key: String,
    projector: Arc<Mutex<StreamEventProjector>>,
    retry_tracker: Arc<ToolRetryAttemptTracker>,
    sink: Arc<dyn HarnessEventSink>,
    open: Arc<AtomicBool>,
) -> CodeModeCallEventSink {
    Arc::new(move |event| match event {
        CodeModeCallEvent::Start {
            call_id,
            operation,
            name,
            input,
            ..
        } => {
            let raw_args = if operation == "call" {
                input.get("arguments").cloned().unwrap_or(Value::Null)
            } else {
                input
            };
            let bounded =
                bound_nested_tool_value(&name, raw_args, MAX_NESTED_TOOL_ARGS_BYTES, false);
            let args_map = match bounded {
                Value::Object(map) => map,
                Value::Null => Map::new(),
                other => Map::from_iter([("input".to_owned(), other)]),
            };
            let key = cowork_protocol::code_mode::code_mode_child_call_key(&parent_key, &call_id);
            let mut proj = projector.lock();
            if !open.load(Ordering::Acquire) {
                return;
            }
            project_and_send(
                &mut proj,
                &retry_tracker,
                sink.as_ref(),
                &StreamEvent::ToolCallStart {
                    turn_id: turn_id.clone(),
                    key: key.clone(),
                    name: name.clone(),
                    initial_args: (!args_map.is_empty()).then(|| args_map.clone()),
                },
            );
            project_and_send(
                &mut proj,
                &retry_tracker,
                sink.as_ref(),
                &StreamEvent::ToolCallEnd {
                    turn_id: turn_id.clone(),
                    key,
                    name,
                    arguments: Some(args_map),
                    retry_of: None,
                    input_digest: None,
                },
            );
        }
        CodeModeCallEvent::End {
            call_id,
            name,
            status,
            output,
            error,
            ..
        } => {
            let denied = status == "denied";
            let is_error = status != "succeeded";
            let result = if !is_error {
                bound_nested_tool_value(
                    &name,
                    output.unwrap_or(Value::Null),
                    MAX_NESTED_TOOL_RESULT_BYTES,
                    true,
                )
            } else {
                let message = error.unwrap_or_else(|| {
                    if status == "cancelled" {
                        "Tool call cancelled.".to_owned()
                    } else {
                        "Tool call failed.".to_owned()
                    }
                });
                json!({ "error": message })
            };
            let key = cowork_protocol::code_mode::code_mode_child_call_key(&parent_key, &call_id);
            let mut proj = projector.lock();
            if !open.load(Ordering::Acquire) {
                return;
            }
            project_and_send(
                &mut proj,
                &retry_tracker,
                sink.as_ref(),
                &StreamEvent::ToolResult {
                    turn_id: turn_id.clone(),
                    key,
                    name,
                    result,
                    is_error,
                    denied,
                },
            );
        }
    })
}

fn json_byte_len(value: &Value) -> usize {
    #[derive(Default)]
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter::default();
    if serde_json::to_writer(&mut counter, value).is_ok() {
        counter.0
    } else {
        usize::MAX
    }
}

fn shrink_json_for_projection(
    value: &Value,
    max_str_chars: usize,
    max_array_items: Option<usize>,
) -> Value {
    match value {
        Value::String(s) => {
            let len = s.chars().count();
            if len > max_str_chars {
                let omitted = len - max_str_chars;
                let prefix: String = s.chars().take(max_str_chars).collect();
                Value::String(format!("{prefix}… [truncated {omitted} chars]"))
            } else {
                value.clone()
            }
        }
        Value::Array(items) => {
            let cap = max_array_items.unwrap_or(items.len());
            let mut out = Vec::with_capacity(items.len().min(cap) + 1);
            for item in items.iter().take(cap) {
                out.push(shrink_json_for_projection(
                    item,
                    max_str_chars,
                    max_array_items,
                ));
            }
            if items.len() > cap {
                out.push(Value::String(format!(
                    "… [truncated {} items]",
                    items.len() - cap
                )));
            }
            Value::Array(out)
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        shrink_json_for_projection(v, max_str_chars, max_array_items),
                    )
                })
                .collect(),
        ),
        _ => value.clone(),
    }
}

fn bound_nested_tool_value(
    tool_name: &str,
    value: Value,
    max_bytes: usize,
    is_result: bool,
) -> Value {
    // `html_render` / `html_preview` results carry small attachment metadata that the UI must keep
    // intact to mount inline renders.
    if is_result
        && (cowork_protocol::html_render::is_html_render_tool_name(tool_name)
            || cowork_protocol::html_render::is_html_preview_tool_name(tool_name))
    {
        return value;
    }
    if json_byte_len(&value) <= max_bytes {
        return value;
    }
    for str_limit in NESTED_TOOL_STRING_LIMITS {
        let candidate = shrink_json_for_projection(&value, str_limit, None);
        if json_byte_len(&candidate) <= max_bytes {
            return candidate;
        }
    }
    for arr_limit in NESTED_TOOL_ARRAY_LIMITS {
        let candidate = shrink_json_for_projection(&value, 250, Some(arr_limit));
        if json_byte_len(&candidate) <= max_bytes {
            return candidate;
        }
    }
    shrink_json_for_projection(&value, 120, Some(1))
}

struct TurnSharedCostBridge {
    state: Arc<Mutex<(SessionCostTracker, bool)>>,
    sink: Arc<dyn HarnessEventSink>,
    session_id: String,
    /// The turn the bridge serves; model usage recorded through it folds into that turn's entry.
    turn_id: String,
}

impl TurnSharedCostBridge {
    /// Applies `charge` to the session tracker and announces a budget threshold it crosses.
    fn charge(
        &self,
        charge: impl FnOnce(&mut SessionCostTracker) -> Result<(), String>,
    ) -> Result<(), String> {
        let (warn_evt, stop_evt) = {
            let mut guard = self.state.lock();
            let before = guard.0.get_budget_status();
            let warn_before = before.warning_triggered;
            let stop_before = before.stop_triggered;
            charge(&mut guard.0)?;
            let now = guard.0.get_budget_status();
            let warn_evt = (!warn_before && now.warning_triggered).then(|| {
                (
                    now.current_cost_usd.unwrap_or_default(),
                    now.warn_at_usd.unwrap_or_default(),
                )
            });
            let stop_evt = (!stop_before && now.stop_triggered && !guard.1).then(|| {
                guard.1 = true;
                (
                    now.current_cost_usd.unwrap_or_default(),
                    now.stop_at_usd.unwrap_or_default(),
                )
            });
            (warn_evt, stop_evt)
        };
        if let Some((cur, thr)) = warn_evt {
            let notif = SessionBudgetNotification::warning(
                self.session_id.clone(),
                cur,
                thr,
                format!("Session cost (${cur:.4}) reached budget warning threshold (${thr:.4})."),
            );
            self.sink
                .send_notification(notif.method_name(), notif.to_json_value());
        }
        if let Some((cur, thr)) = stop_evt {
            let notif = SessionBudgetNotification::exceeded(
                self.session_id.clone(),
                cur,
                thr,
                format!("Session cost budget exceeded (${cur:.4} >= ${thr:.4} stopAtUsd)."),
            );
            self.sink
                .send_notification(notif.method_name(), notif.to_json_value());
        }
        Ok(())
    }
}

impl CostTrackerBridge for TurnSharedCostBridge {
    fn record_unattributed_cost(&self, amount_usd: f64) -> Result<(), String> {
        self.charge(|tracker| {
            tracker
                .record_unattributed_cost(amount_usd)
                .map_err(|e| e.to_string())
        })
    }

    fn record_model_usage(
        &self,
        provider: cowork_config::ProviderName,
        model: &str,
        usage: cowork_inference::TurnUsage,
    ) -> Result<(), String> {
        self.charge(|tracker| {
            tracker.record_turn(&self.turn_id, provider, model, usage, None);
            Ok(())
        })
    }

    fn get_budget_status(&self) -> cowork_inference::BudgetStatus {
        self.state.lock().0.get_budget_status()
    }
}

/// Total model-call attempts per step (TS `resolveRateLimitMaxAttempts` parity):
/// `modelSettings.maxRetries` counts retries after the initial call and is clamped to the bounded
/// default budget so a turn cannot stall on a persistently failing provider. Unset keeps the
/// default [`RATE_LIMIT_RETRY_DEFAULT_MAX_ATTEMPTS`].
fn model_call_max_attempts(model_max_retries: Option<u32>) -> usize {
    match model_max_retries {
        None => RATE_LIMIT_RETRY_DEFAULT_MAX_ATTEMPTS,
        Some(retries) => {
            let retries = usize::try_from(retries).unwrap_or(usize::MAX);
            1 + retries.min(RATE_LIMIT_RETRY_DEFAULT_MAX_ATTEMPTS - 1)
        }
    }
}

/// Resolves the per-step [`RequestPolicy`]: `cfg.step_timeout_ms` is the default step budget and
/// the provider's `providerOptions` section may override `timeoutMs` / `stepTimeoutMs` /
/// `maxRetryDelayMs` (invalid explicit values fail the turn) and `cfg.model_max_retries` sets the
/// attempt budget. Transports exempt from the step budget (Codex app-server) never read PI
/// request options, so their section is not validated.
fn step_request_policy(
    cfg: &TurnRunConfig,
    exempt_from_step_budget: bool,
) -> Result<RequestPolicy, String> {
    let fallback = RequestPolicy {
        step_timeout_ms: cfg.step_timeout_ms.clamp(1, 1_800_000),
        max_attempts: model_call_max_attempts(cfg.model_max_retries),
        ..RequestPolicy::default()
    };
    let resolved = if exempt_from_step_budget {
        RequestPolicy::from_options_with_fallback(&Map::new(), &fallback)
    } else {
        RequestPolicy::for_provider(cfg.provider, &cfg.provider_options, &fallback)
    };
    resolved.map_err(|err| err.to_string())
}

fn history_requires_unmixed_continuation(history: &[CanonicalMessage]) -> bool {
    let Some(last) = history.last() else {
        return false;
    };
    if last.role == MessageRole::Assistant
        && last
            .provider_meta
            .extra
            .get("requiresContinuationStep")
            .and_then(Value::as_bool)
            == Some(true)
    {
        return true;
    }
    if last.role == MessageRole::Tool {
        return last.content.iter().any(|b| match b {
            ContentBlock::ToolResult { provider_meta, .. } => provider_meta
                .extra
                .get("anthropicCaller")
                .and_then(|c| c.get("type"))
                .and_then(Value::as_str)
                .is_some_and(|t| t != "direct"),
            _ => false,
        });
    }
    false
}

#[allow(clippy::too_many_arguments)]
/// Records a `turn/steer` prompt as a user message in history and on the stream.
fn emit_steer_user_message_event<F>(
    turn_id: &str,
    entry: &crate::steer::SteerEntry,
    projector: &mut StreamEventProjector,
    emit: &F,
) where
    F: Fn(&mut StreamEventProjector, &StreamEvent),
{
    emit(
        projector,
        &StreamEvent::UserMessage {
            turn_id: turn_id.to_owned(),
            text: entry.text.clone(),
            client_message_id: entry.client_message_id.clone(),
            steer_request_id: Some(entry.request_id.clone()),
            annotations: Vec::new(),
        },
    );
}

fn build_steer_user_message(entry: crate::steer::SteerEntry) -> CanonicalMessage {
    let mut msg = new_user_text_message(entry.text);
    if !entry.content.is_empty() {
        msg.content = entry.content;
    }
    msg
}

fn record_steer_message<F>(
    turn_id: &str,
    entry: crate::steer::SteerEntry,
    history: &mut Vec<CanonicalMessage>,
    projector: &mut StreamEventProjector,
    emit: &F,
) where
    F: Fn(&mut StreamEventProjector, &StreamEvent),
{
    emit_steer_user_message_event(turn_id, &entry, projector, emit);
    history.push(build_steer_user_message(entry));
}

/// Inserts a late natively delivered steer before a trailing assistant message and emits its
/// `UserMessage` stream event. Returns `Some(entry)` without emitting or mutating `history` when
/// there is no trailing assistant message (never leaving a dangling `User` tail) so the caller can
/// reject it with a correlated `StreamEvent::Error`.
fn record_late_native_steer_message<F>(
    turn_id: &str,
    entry: crate::steer::SteerEntry,
    history: &mut Vec<CanonicalMessage>,
    projector: &mut StreamEventProjector,
    emit: &F,
) -> Option<crate::steer::SteerEntry>
where
    F: Fn(&mut StreamEventProjector, &StreamEvent),
{
    if history
        .last()
        .is_some_and(|m| m.role == MessageRole::Assistant)
    {
        emit_steer_user_message_event(turn_id, &entry, projector, emit);
        let insert_idx = history.len() - 1;
        history.insert(insert_idx, build_steer_user_message(entry));
        None
    } else {
        Some(entry)
    }
}

/// Synthesized result for a tool call that never ran because the turn was interrupted.
const TOOL_INTERRUPTED_MESSAGE: &str = "Tool call was not executed: the turn was interrupted.";

/// Identity of a tool call whose result is being finalized.
struct ToolCallIdent<'a> {
    call_id: &'a str,
    tool_name: &'a str,
    inner_tool_name: Option<&'a str>,
}

fn finalize_tool_call_result<F>(
    turn_id: &str,
    ident: ToolCallIdent<'_>,
    raw_res: Result<ToolOutput, cowork_tools::ToolError>,
    tool_ctx: &ToolExecutionContext,
    overflow_threshold: Option<usize>,
    projector: &mut StreamEventProjector,
    emit: &F,
) -> ContentBlock
where
    F: Fn(&mut StreamEventProjector, &StreamEvent),
{
    let ToolCallIdent {
        call_id,
        tool_name,
        inner_tool_name,
    } = ident;
    match raw_res {
        Ok(out) => {
            let processed = maybe_spill_tool_output_with_inner(
                tool_name,
                inner_tool_name,
                call_id,
                out,
                tool_ctx,
                overflow_threshold,
            )
            .unwrap_or_else(|e| ToolOutput::Text(format!("Tool output error: {e}")));

            let json_val = processed.to_json_value();
            let parts = processed.to_tool_result_parts();
            emit(
                projector,
                &StreamEvent::ToolResult {
                    turn_id: turn_id.to_owned(),
                    key: call_id.to_owned(),
                    name: tool_name.to_owned(),
                    result: json_val.clone(),
                    is_error: false,
                    denied: false,
                },
            );
            ContentBlock::ToolResult {
                tool_call_id: call_id.to_owned(),
                tool_name: Some(tool_name.to_owned()),
                content: parts,
                structured_meta: Some(json_val),
                is_error: false,
                provider_meta: ProviderOpaqueMeta::default(),
            }
        }
        Err(err) => {
            let denied = matches!(err, cowork_tools::ToolError::PathDenied(_));
            let err_str = err.to_string();
            let json_err = json!({ "error": err_str });
            emit(
                projector,
                &StreamEvent::ToolResult {
                    turn_id: turn_id.to_owned(),
                    key: call_id.to_owned(),
                    name: tool_name.to_owned(),
                    result: json_err.clone(),
                    is_error: true,
                    denied,
                },
            );
            ContentBlock::ToolResult {
                tool_call_id: call_id.to_owned(),
                tool_name: Some(tool_name.to_owned()),
                content: vec![ToolResultPart::Text { text: err_str }],
                structured_meta: Some(json_err),
                is_error: true,
                provider_meta: ProviderOpaqueMeta::default(),
            }
        }
    }
}

#[derive(PartialEq)]
enum PartialBlockKey {
    Text(usize),
    Thinking(String, ReasoningStreamMode),
}

struct PartialBlock {
    key: PartialBlockKey,
    open: bool,
    text: String,
    phase: Option<TextPhase>,
    citations: Vec<Citation>,
    redacted: bool,
}

/// Text and reasoning the in-flight model step has streamed, in stream order.
#[derive(Default)]
struct PartialStepOutput {
    blocks: Vec<PartialBlock>,
    tool_activity: bool,
}

impl PartialStepOutput {
    fn clear(&mut self) {
        self.blocks.clear();
        self.tool_activity = false;
    }

    fn block(&mut self, key: PartialBlockKey) -> &mut PartialBlock {
        let idx = match self.blocks.iter().rposition(|b| b.open && b.key == key) {
            Some(idx) => idx,
            None => {
                self.blocks.push(PartialBlock {
                    key,
                    open: true,
                    text: String::new(),
                    phase: None,
                    citations: Vec::new(),
                    redacted: false,
                });
                self.blocks.len() - 1
            }
        };
        &mut self.blocks[idx]
    }

    fn observe(&mut self, ev: &StreamEvent) {
        match ev {
            StreamEvent::TextStart {
                block_index, phase, ..
            } => {
                let block = self.block(PartialBlockKey::Text(*block_index));
                block.phase = phase.or(block.phase);
            }
            StreamEvent::TextDelta {
                block_index,
                delta,
                phase,
                ..
            } => {
                let block = self.block(PartialBlockKey::Text(*block_index));
                block.text.push_str(delta);
                block.phase = phase.or(block.phase);
            }
            StreamEvent::TextEnd {
                block_index,
                text,
                phase,
                citations,
                ..
            } => {
                let block = self.block(PartialBlockKey::Text(*block_index));
                if !text.is_empty() {
                    block.text.clone_from(text);
                }
                block.phase = phase.or(block.phase);
                block.citations.clone_from(citations);
                block.open = false;
            }
            StreamEvent::ThinkingStart {
                stream_id, mode, ..
            } => {
                self.block(PartialBlockKey::Thinking(stream_id.clone(), *mode));
            }
            StreamEvent::ThinkingDelta {
                stream_id,
                mode,
                delta,
                ..
            } => {
                self.block(PartialBlockKey::Thinking(stream_id.clone(), *mode))
                    .text
                    .push_str(delta);
            }
            StreamEvent::ThinkingEnd {
                stream_id,
                mode,
                text,
                redacted,
                ..
            } => {
                let block = self.block(PartialBlockKey::Thinking(stream_id.clone(), *mode));
                if !text.is_empty() {
                    block.text.clone_from(text);
                }
                block.redacted = *redacted;
                block.open = false;
            }
            StreamEvent::ToolCallStart { .. }
            | StreamEvent::ToolCallDelta { .. }
            | StreamEvent::ToolCallEnd { .. }
            | StreamEvent::ToolApprovalRequested { .. }
            | StreamEvent::ToolResult { .. } => self.tool_activity = true,
            _ => {}
        }
    }

    /// The assistant message to keep for a failed step (`pi/runTurn.ts` + `piMessageBridge.ts`
    /// parity): text and reasoning only, with provider state (signatures, item ids, encrypted
    /// reasoning, redacted thinking, provider/api/model) stripped because the response never
    /// completed, so replay sends it as plain content. Commentary and blank blocks are dropped;
    /// `None` when nothing remains.
    fn into_message(self) -> Option<CanonicalMessage> {
        let content: Vec<ContentBlock> = self
            .blocks
            .into_iter()
            .filter(|b| !b.redacted && !b.text.trim().is_empty())
            .filter_map(|b| match b.key {
                PartialBlockKey::Text(_) if b.phase == Some(TextPhase::Commentary) => None,
                PartialBlockKey::Text(_) => Some(ContentBlock::Text {
                    text: b.text,
                    phase: b.phase,
                    citations: b.citations,
                    provider_meta: ProviderOpaqueMeta::default(),
                }),
                PartialBlockKey::Thinking(..) => Some(ContentBlock::Thinking {
                    text: b.text,
                    summary: None,
                    redacted: false,
                    signature: None,
                    provider_meta: ProviderOpaqueMeta::default(),
                }),
            })
            .collect();
        if content.is_empty() {
            return None;
        }
        let mut msg = new_user_text_message("");
        msg.role = MessageRole::Assistant;
        msg.content = content;
        Some(msg)
    }
}

pub(crate) fn new_user_text_message(text: impl Into<String>) -> CanonicalMessage {
    CanonicalMessage {
        id: Uuid::new_v4().to_string(),
        role: MessageRole::User,
        content: vec![ContentBlock::Text {
            text: text.into(),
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
        created_at: Utc::now().to_rfc3339(),
    }
}

/// Hidden-turn annotation (`{ type: "cowork.toolRetryTurn", version: 1, targetItemIds }`) for a
/// tool-retry turn, or `None` when the turn retries nothing.
pub fn tool_retry_turn_annotation(targets: &[ToolRetryTarget]) -> Option<Value> {
    (!targets.is_empty()).then(|| {
        json!({
            "type": TOOL_RETRY_TURN_ANNOTATION_TYPE,
            "version": 1,
            "targetItemIds": targets.iter().map(|t| t.item_id.clone()).collect::<Vec<_>>(),
        })
    })
}

/// SHA-256 digest of the canonical (sorted-key) JSON encoding of `{ args, toolName }`, matching
/// the `inputDigest` shape (`{ algorithm, value, canonicalBytes }`) clients use for retry lineage.
pub fn digest_tool_input(tool_name: &str, args: &Value) -> Value {
    use sha2::{Digest, Sha256};
    let mut canonical = String::new();
    write_canonical_json(
        &json!({ "args": args, "toolName": tool_name }),
        &mut canonical,
    );
    json!({
        "algorithm": "sha256",
        "value": data_encoding::HEXLOWER.encode(&Sha256::digest(canonical.as_bytes())),
        "canonicalBytes": canonical.len(),
    })
}

fn write_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                write_canonical_json(&map[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Number(n) if n.is_f64() => {
            // Match `JSON.stringify` for integral floats (`1.0` -> `1`) and exponent signs.
            let f = n.as_f64().unwrap_or_default();
            if f.fract() == 0.0 && f.abs() < 1e21 {
                out.push_str(&format!("{f:.0}"));
            } else {
                let raw = n.to_string();
                match raw.split_once('e') {
                    Some((mantissa, exp)) if !exp.starts_with('-') && !exp.starts_with('+') => {
                        out.push_str(&format!("{mantissa}e+{exp}"));
                    }
                    _ => out.push_str(&raw),
                }
            }
        }
        other => out.push_str(&other.to_string()),
    }
}

/// Mirrors the legacy `isFailedToolOutcome` rule used to decide whether a tool item failed.
pub fn is_failed_tool_outcome(tool_name: &str, state: &str, result: Option<&Value>) -> bool {
    if matches!(state, "output-error" | "output-denied") {
        return true;
    }
    match result {
        Some(Value::Object(obj)) => {
            obj.get("denied") == Some(&Value::Bool(true))
                || obj.get("ok") == Some(&Value::Bool(false))
                || obj.contains_key("error")
        }
        Some(Value::String(text)) => {
            tool_name.eq_ignore_ascii_case("skill")
                && text.to_ascii_lowercase().contains("not found")
        }
        _ => false,
    }
}

#[derive(Default)]
struct ToolAttempt {
    name: String,
    input_text: String,
    initial_args: Option<Map<String, Value>>,
    retry_of: Option<String>,
    terminal: bool,
}

#[derive(Default)]
struct ToolRetryAttemptState {
    attempts: HashMap<String, ToolAttempt>,
    resolved_targets: BTreeSet<String>,
}

/// Stamps `inputDigest` (and `retryOf` for retry-target matches) on `ToolCallEnd` events and
/// marks a target resolved once its replacement call succeeds.
struct ToolRetryAttemptTracker {
    targets: Vec<ToolRetryTarget>,
    state: Mutex<ToolRetryAttemptState>,
}

impl ToolRetryAttemptTracker {
    fn new(targets: Vec<ToolRetryTarget>) -> Self {
        Self {
            targets,
            state: Mutex::new(ToolRetryAttemptState::default()),
        }
    }

    fn active_attempt<'a>(state: &'a mut ToolRetryAttemptState, key: &str) -> &'a mut ToolAttempt {
        let entry = state.attempts.entry(key.to_owned()).or_default();
        if entry.terminal {
            *entry = ToolAttempt::default();
        }
        entry
    }

    /// Returns an annotated copy of `ev` when it gains digest/lineage metadata.
    fn observe(&self, ev: &StreamEvent) -> Option<StreamEvent> {
        let mut state = self.state.lock();
        match ev {
            StreamEvent::ToolCallStart {
                key,
                name,
                initial_args,
                ..
            } => {
                let attempt = Self::active_attempt(&mut state, key);
                attempt.name = name.clone();
                attempt.initial_args = initial_args.clone();
                None
            }
            StreamEvent::ToolCallDelta { key, delta, .. } => {
                Self::active_attempt(&mut state, key)
                    .input_text
                    .push_str(delta);
                None
            }
            StreamEvent::ToolCallEnd {
                turn_id,
                key,
                name,
                arguments,
                retry_of,
                input_digest,
            } => {
                if input_digest.is_some() {
                    return None;
                }
                let resolved = state.resolved_targets.clone();
                let attempt = Self::active_attempt(&mut state, key);
                let args = match arguments {
                    Some(explicit) => Some(Value::Object(explicit.clone())),
                    None if !attempt.input_text.trim().is_empty() => {
                        serde_json::from_str::<Value>(&attempt.input_text).ok()
                    }
                    None => Some(Value::Object(
                        attempt.initial_args.clone().unwrap_or_default(),
                    )),
                }?;
                let tool_name = if name.is_empty() || name == "tool" {
                    attempt.name.clone()
                } else {
                    name.clone()
                };
                let digest = digest_tool_input(&tool_name, &args);
                let matched = retry_of.clone().or_else(|| {
                    self.targets
                        .iter()
                        .find(|t| !resolved.contains(&t.item_id) && t.input_digest == digest)
                        .map(|t| t.item_id.clone())
                });
                attempt.retry_of = matched.clone();
                Some(StreamEvent::ToolCallEnd {
                    turn_id: turn_id.clone(),
                    key: key.clone(),
                    name: name.clone(),
                    arguments: arguments.clone(),
                    retry_of: matched,
                    input_digest: Some(digest),
                })
            }
            StreamEvent::ToolResult {
                key,
                name,
                result,
                is_error,
                denied,
                ..
            } => {
                let successful = !*is_error
                    && !*denied
                    && !is_failed_tool_outcome(name, "output-available", Some(result));
                let retry_of = state.attempts.get_mut(key).and_then(|attempt| {
                    attempt.terminal = true;
                    attempt.retry_of.clone()
                });
                if successful && let Some(target) = retry_of {
                    state.resolved_targets.insert(target);
                }
                None
            }
            _ => None,
        }
    }
}

fn accumulate_usage(dst: &mut TurnUsage, src: &TurnUsage) {
    dst.prompt_tokens += src.prompt_tokens;
    dst.completion_tokens += src.completion_tokens;
    dst.total_tokens += src.total_tokens;
    if let Some(v) = src.cached_prompt_tokens {
        dst.cached_prompt_tokens = Some(dst.cached_prompt_tokens.unwrap_or(0) + v);
    }
    if let Some(v) = src.cache_write_prompt_tokens {
        dst.cache_write_prompt_tokens = Some(dst.cache_write_prompt_tokens.unwrap_or(0) + v);
    }
    if let Some(v) = src.reasoning_output_tokens {
        dst.reasoning_output_tokens = Some(dst.reasoning_output_tokens.unwrap_or(0) + v);
    }
}

struct CodexDynamicBridge {
    tools: ToolMap,
    catalog: Option<CodexBridgeCatalog>,
    tool_ctx: ToolExecutionContext,
    interactions: Arc<InteractionManager>,
    overflow_threshold: Option<usize>,
}

#[async_trait]
impl DynamicToolHandler for CodexDynamicBridge {
    async fn call_tool(&self, name: &str, arguments: Map<String, Value>) -> DynamicToolCallOutput {
        if let Err(err) = self.tool_ctx.check_before_tool_invocation(name) {
            return DynamicToolCallOutput::text(err.to_string(), true);
        }
        let published = self.catalog.as_ref().and_then(CodexBridgeCatalog::snapshot);
        // Nested tools charge the turn's live cost bridge, which the turn installs after this
        // bridge cloned its context (so the clone's own bridge is usually unset).
        let tool_ctx: Cow<'_, ToolExecutionContext> = match published
            .as_ref()
            .and_then(|p| p.cost_tracker_bridge.as_ref())
        {
            Some(bridge) if self.tool_ctx.cost_tracker_bridge.is_none() => {
                let mut ctx = self.tool_ctx.clone();
                ctx.cost_tracker_bridge = Some(Arc::clone(bridge));
                Cow::Owned(ctx)
            }
            _ => Cow::Borrowed(&self.tool_ctx),
        };
        let tool_ctx = tool_ctx.as_ref();
        let inner_name =
            cowork_tools::overflow::wrapped_tool_name(name, &arguments).map(str::to_owned);
        let raw_res = match published.as_ref().and_then(|p| p.deferred.as_ref()) {
            // Deferred meta-tools dispatch through the turn's catalog, like the harness loop.
            Some((catalog, activated)) if name == "toolSearch" => {
                catalog.execute_tool_search(&arguments).map(|found| {
                    activated.lock().extend(found.discovered_names);
                    ToolOutput::Json(found.value)
                })
            }
            Some((catalog, activated)) if name == "toolCall" => {
                if let Some(inner) = arguments.get("name").and_then(Value::as_str) {
                    activated.lock().insert(inner.to_owned());
                }
                catalog.execute_tool_call(&arguments, tool_ctx).await
            }
            _ => {
                let tools = published.as_ref().map_or(&self.tools, |p| &p.tools);
                let Some(tool) = tools.get(name) else {
                    return DynamicToolCallOutput::text(
                        format!("Unknown dynamic tool '{name}'"),
                        true,
                    );
                };
                tool.execute(arguments, tool_ctx).await
            }
        };
        match raw_res {
            Ok(out) => {
                let processed = maybe_spill_tool_output_with_inner(
                    name,
                    inner_name.as_deref(),
                    &Uuid::new_v4().to_string(),
                    out,
                    tool_ctx,
                    self.overflow_threshold,
                )
                .unwrap_or_else(|e| ToolOutput::Text(e.to_string()));
                match processed {
                    ToolOutput::Content(parts) => DynamicToolCallOutput {
                        parts,
                        is_error: false,
                    },
                    ToolOutput::Text(text) => DynamicToolCallOutput::text(text, false),
                    ToolOutput::Json(value) => DynamicToolCallOutput::text(
                        serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string()),
                        false,
                    ),
                }
            }
            Err(err) => DynamicToolCallOutput::text(err.to_string(), true),
        }
    }

    /// The task-mutation lock keeps YOLO Codex turns on `approvalPolicy: "on-request"` (TS
    /// `codexApprovalPolicy`), so native effects reach [`Self::request_approval`]; the resolved
    /// sandbox's writable roots bound Codex's native `workspaceWrite` policy.
    fn native_tool_context(&self) -> cowork_providers::codex_app_server::CodexNativeToolContext {
        let ctx = &self.tool_ctx;
        cowork_providers::codex_app_server::CodexNativeToolContext {
            has_mutation_guard: ctx.before_tool_invocation.is_some(),
            writable_roots: cowork_providers::codex_app_server::codex_workspace_write_roots(
                &ctx.sandbox_policy,
                &ctx.working_directory,
                &ctx.output_directory,
                &ctx.uploads_directory,
            ),
        }
    }

    async fn request_approval(&self, method: &str, params: &Value) -> bool {
        if is_native_runtime_tool_approval(method) {
            let prompt =
                match validate_native_runtime_approval(method, params, &self.tool_ctx).await {
                    Ok(prompt) => prompt,
                    Err(reason) => {
                        tracing::warn!(
                            method,
                            %reason,
                            "[native-runtime] Native tool approval declined"
                        );
                        return false;
                    }
                };
            let approved = self.tool_ctx.yolo
                || self
                    .interactions
                    .approve_command(prompt)
                    .await
                    .unwrap_or(false);
            if !approved {
                return false;
            }
            // Re-validate after the wait to prevent TOCTOU symlink or task-lock races.
            if let Err(reason) =
                validate_native_runtime_approval(method, params, &self.tool_ctx).await
            {
                tracing::warn!(
                    method,
                    %reason,
                    "[native-runtime] Native tool approval declined after wait"
                );
                return false;
            }
            return true;
        }
        let is_file_change = is_codex_file_change_approval(method);
        // TS `handleServerRequest`: the task-mutation lock (`assertCanMutate`) and hard-floor
        // checks run before both YOLO and interactive acceptance, so a locked source chat or a
        // floor-violating escalation is never auto-accepted nor shown as approvable.
        if let Err(reason) = self.assert_native_approval_allowed(is_file_change, params) {
            tracing::warn!(
                method,
                %reason,
                "[codex-app-server] Native tool approval declined"
            );
            return false;
        }
        let approved = self.tool_ctx.yolo
            || self
                .prompt_native_approval(method, is_file_change, params)
                .await;
        if !approved {
            return false;
        }
        // Re-check after the wait: a task may have locked this chat, or a path may have been
        // re-pointed (e.g. via symlink), while the user was deciding.
        if let Err(reason) = self.assert_native_approval_allowed(is_file_change, params) {
            tracing::warn!(
                method,
                %reason,
                "[codex-app-server] Native tool approval declined after wait"
            );
            return false;
        }
        true
    }

    async fn request_user_input(&self, _method: &str, params: &Value) -> Value {
        let mut questions = Vec::new();
        if let Some(arr) = params.get("questions").and_then(Value::as_array) {
            for (i, q) in arr.iter().enumerate() {
                questions.push(StructuredUserQuestion {
                    id: q
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("q_{}", i + 1)),
                    header: q.get("header").and_then(Value::as_str).map(str::to_owned),
                    question: q
                        .get("question")
                        .and_then(Value::as_str)
                        .unwrap_or("Input requested")
                        .to_owned(),
                    options: q.get("options").and_then(Value::as_array).map(|opts| {
                        opts.iter()
                            .filter_map(|o| {
                                Some(StructuredQuestionOption {
                                    label: o.get("label").and_then(Value::as_str)?.to_owned(),
                                    description: o
                                        .get("description")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned),
                                })
                            })
                            .collect()
                    }),
                    is_other: q.get("isOther").and_then(Value::as_bool).unwrap_or(true),
                    is_secret: q.get("isSecret").and_then(Value::as_bool).unwrap_or(false),
                });
            }
        }
        match self.interactions.ask_user_structured(questions).await {
            Ok(map) => {
                let mut formatted = Map::new();
                for (k, v) in map {
                    formatted.insert(k, json!({ "answers": [v] }));
                }
                json!({ "answers": formatted })
            }
            Err(_) => json!({ "answers": {} }),
        }
    }
}

/// `item/fileChange/requestApproval` and the legacy `applyPatchApproval` grant file writes; every
/// other native approval (`item/commandExecution/requestApproval`, `execCommandApproval`) can rerun
/// a command outside Codex's sandbox.
fn is_codex_file_change_approval(method: &str) -> bool {
    method.contains("fileChange") || method == "applyPatchApproval"
}

/// Blocks writes targeting protected credential roots, `cowork_home`, or `.git` / `.cowork`
/// segments even on unscoped `DangerFullAccess` Codex file approvals (where arbitrary
/// out-of-workspace roots such as `/somewhere/else` remain permitted). When `is_grant_root` is
/// `true`, also rejects any root that covers a protected root as an ancestor (such as `/`,
/// `<HOME>`, a parent of `cowork_home`, or a strict ancestor of `working_directory`).
fn assert_not_protected_write_target(
    path: &Path,
    ctx: &ToolExecutionContext,
    is_grant_root: bool,
) -> Result<(), String> {
    let lexical = normalize_lexical_path(path);
    let resolved = canonicalize_with_missing_tail(path);
    let path_within = |candidate: &Path, root: &Path| -> bool {
        let mut cand_it = candidate.components();
        for root_comp in root.components() {
            match (cand_it.next(), root_comp) {
                (Some(Component::Normal(a)), Component::Normal(b))
                    if a.to_string_lossy()
                        .eq_ignore_ascii_case(&b.to_string_lossy()) => {}
                (Some(a), b) if a == b => {}
                _ => return false,
            }
        }
        true
    };
    let same_path = |a: &Path, b: &Path| path_within(a, b) && path_within(b, a);
    let ws_lex = normalize_lexical_path(&ctx.working_directory);
    let ws_canon = canonicalize_with_missing_tail(&ctx.working_directory);
    let is_workspace_root = same_path(&lexical, &ws_lex) || same_path(&resolved, &ws_canon);
    let mut ws_auth_roots = vec![ctx.working_directory.join(".cowork").join("auth")];
    if let Some(project_root) = ctx
        .agent_config
        .as_ref()
        .and_then(|c| c.project_cowork_dir.parent())
    {
        ws_auth_roots.push(project_root.join(".cowork").join("auth"));
    }
    let is_ws_auth_root = |root_lex: &Path, root_canon: &Path| {
        ws_auth_roots.iter().any(|wa| {
            let wa_lex = normalize_lexical_path(wa);
            let wa_canon = canonicalize_with_missing_tail(wa);
            same_path(root_lex, &wa_lex) || same_path(root_canon, &wa_canon)
        })
    };

    let mut protected_roots = protected_credential_roots(ctx);
    protected_roots.push(ctx.cowork_home.clone());
    for root in protected_roots {
        let root_lex = normalize_lexical_path(&root);
        let root_canon = canonicalize_with_missing_tail(&root);
        if path_within(&lexical, &root_lex)
            || path_within(&lexical, &root_canon)
            || path_within(&resolved, &root_lex)
            || path_within(&resolved, &root_canon)
        {
            return Err(format!(
                "Write access to protected path is blocked: {}",
                resolved.display()
            ));
        }
        if is_grant_root
            && (path_within(&root_lex, &lexical)
                || path_within(&root_canon, &lexical)
                || path_within(&root_lex, &resolved)
                || path_within(&root_canon, &resolved))
        {
            // An exact `grantRoot` of `working_directory` remains permitted when workspace MCP
            // credentials (`<workspace>/.cowork/auth`) are absent; any strict ancestor of the
            // workspace or any root covering user/home/Cowork-home protected directories is denied.
            let allow_exact_workspace_without_auth = is_workspace_root
                && is_ws_auth_root(&root_lex, &root_canon)
                && std::fs::symlink_metadata(&root_lex).is_err()
                && std::fs::symlink_metadata(&root_canon).is_err();
            if !allow_exact_workspace_without_auth {
                return Err(format!(
                    "Write grant root covering protected path is blocked: {}",
                    resolved.display()
                ));
            }
        }
    }
    if is_grant_root
        && !is_workspace_root
        && (path_within(&ws_lex, &lexical)
            || path_within(&ws_canon, &lexical)
            || path_within(&ws_lex, &resolved)
            || path_within(&ws_canon, &resolved))
    {
        return Err(format!(
            "Write grant root covering workspace root is blocked: {}",
            resolved.display()
        ));
    }
    for (candidate, ws) in [(&lexical, &ws_lex), (&resolved, &ws_canon)] {
        let rel = candidate.strip_prefix(ws).unwrap_or(candidate);
        for comp in rel.components() {
            if let Component::Normal(os) = comp {
                let s = os.to_string_lossy();
                if s.eq_ignore_ascii_case(".git") || s.eq_ignore_ascii_case(".cowork") {
                    return Err(format!(
                        "Write access to protected '{s}' directory is blocked: {}",
                        resolved.display()
                    ));
                }
            }
        }
    }
    Ok(())
}

/// TS `assertApprovalPreservesPolicy`: a native Codex approval must not let the child escape the
/// hard floors `resolve_codex_sandbox_and_approval_policy` put on the turn. Command escalation is
/// refused outright for scoped, read-only and network-disabled turns; file grants validate
/// `grantRoot` and every listed path against `assert_write_path_allowed` whenever scoped or not
/// `DangerFullAccess` (and still block protected credential roots, `cowork_home`, `.git`, and
/// `.cowork` under `DangerFullAccess`).
fn assert_codex_approval_preserves_policy(
    ctx: &ToolExecutionContext,
    is_file_change: bool,
    params: &Value,
) -> Result<(), String> {
    if let Some(allowed) = &ctx.allowed_builtin_tools {
        if !is_file_change {
            let bash_allowed = allowed
                .iter()
                .any(|entry| entry.eq_ignore_ascii_case("bash"));
            if !bash_allowed {
                return Err(
                    "Command approval blocked: 'bash' is not permitted by this turn's allowed_builtin_tools."
                        .into(),
                );
            }
        } else {
            let write_or_edit_allowed = allowed.iter().any(|entry| {
                entry.eq_ignore_ascii_case("write") || entry.eq_ignore_ascii_case("edit")
            });
            if !write_or_edit_allowed {
                return Err(
                    "File approval blocked: neither 'write' nor 'edit' is permitted by this turn's allowed_builtin_tools."
                        .into(),
                );
            }
        }
    }

    let policy = &ctx.sandbox_policy;
    let read_only = ctx.read_only_role
        || matches!(
            policy,
            SandboxPolicy::ReadOnly { .. } | SandboxPolicy::NoProjectWrite { .. }
        );
    let scoped = ctx.target_paths.as_ref().is_some_and(|t| !t.is_empty());
    if !is_file_change {
        // A native approval can rerun a command outside its sandbox. The request does not attest
        // that the hard floors survive accepting it; neither a harmless-looking command nor a
        // human/YOLO approval proves containment.
        if read_only || scoped || !policy_allows_network(policy) || !ctx.sandbox_config.network {
            return Err("Command approval cannot preserve this turn's sandbox hard floors.".into());
        }
        return Ok(());
    }
    if read_only {
        return Err(format!(
            "File approval blocked: sandbox mode is {}.",
            policy.kind_str()
        ));
    }
    let full_access = matches!(policy, SandboxPolicy::DangerFullAccess { .. });

    // Codex grants access to `grantRoot`, not merely the displayed patch paths. Preserve exact
    // bytes (do not trim) so a trailing space such as `"src "` cannot be silently normalized to
    // `"src"` before validation.
    let grant_root = match params.get("grantRoot") {
        None | Some(Value::Null) => {
            if scoped {
                return Err("Scoped file approval requires an explicit grantRoot.".into());
            }
            None
        }
        Some(Value::String(s)) if !s.trim().is_empty() && !s.contains('\0') => Some(s.as_str()),
        Some(_) => {
            return Err(if scoped {
                "Scoped file approval requires an explicit grantRoot.".into()
            } else {
                "Invalid file approval grantRoot.".into()
            });
        }
    };
    let cwd = match params.get("cwd") {
        None | Some(Value::Null) => ctx.working_directory.clone(),
        Some(Value::String(s)) if !s.trim().is_empty() && !s.contains('\0') => PathBuf::from(s),
        Some(_) => return Err("Invalid file approval cwd.".into()),
    };
    let mut targets: Vec<&Value> = Vec::new();
    for key in ["path", "filePath"] {
        if let Some(path) = params.get(key).filter(|v| !v.is_null()) {
            targets.push(path);
        }
    }
    for key in ["paths", "files"] {
        match params.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::Array(entries)) => targets.extend(entries),
            Some(_) => return Err(format!("Invalid file approval {key}.")),
        }
    }
    // Legacy `applyPatchApproval` carries its paths as `fileChanges` keys.
    let change_keys: Vec<Value> = match params.get("fileChanges") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Object(changes)) => changes.keys().cloned().map(Value::String).collect(),
        Some(_) => return Err("Invalid file approval fileChanges.".into()),
    };
    targets.extend(&change_keys);

    if !full_access && ctx.yolo && grant_root.is_none() && targets.is_empty() {
        return Err(
            "File approval under YOLO requires an explicit grantRoot or target path when workspace-write policy is active."
                .into(),
        );
    }

    let grant_root_val = grant_root.map(|s| Value::String(s.to_owned()));
    for (is_grant_root, target) in grant_root_val
        .iter()
        .map(|v| (true, v))
        .chain(targets.into_iter().map(|v| (false, v)))
    {
        let Some(raw) = target
            .as_str()
            .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
        else {
            return Err("File approval contains an ambiguous target.".into());
        };
        // `path.resolve(workingDirectory, cwd, target)`: absolute segments replace the base.
        let resolved = ctx.working_directory.join(&cwd).join(raw);
        if scoped || !full_access {
            assert_write_path_allowed(&resolved, ctx).map_err(|e| e.to_string())?;
        } else {
            assert_not_protected_write_target(&resolved, ctx, is_grant_root)?;
        }
    }
    Ok(())
}

impl CodexDynamicBridge {
    /// TS `assertCanMutate("codex:fileChange" | "codex:commandExecution")` followed by
    /// `assertApprovalPreservesPolicy`: a native approval authorizes a mutation, so it is gated by
    /// the same task-mutation lock as dynamic tool calls as well as the turn's sandbox hard floors.
    fn assert_native_approval_allowed(
        &self,
        is_file_change: bool,
        params: &Value,
    ) -> Result<(), String> {
        let lock_name = if is_file_change {
            "codex:fileChange"
        } else {
            "codex:commandExecution"
        };
        self.tool_ctx
            .check_before_tool_invocation(lock_name)
            .map_err(|e| e.to_string())?;
        assert_codex_approval_preserves_policy(&self.tool_ctx, is_file_change, params)
    }

    /// Shows a native Codex approval to the user. Only reached once
    /// [`assert_codex_approval_preserves_policy`] has accepted the request.
    async fn prompt_native_approval(
        &self,
        method: &str,
        is_file_change: bool,
        params: &Value,
    ) -> bool {
        if is_file_change {
            let target_display = ["grantRoot", "path", "filePath"]
                .iter()
                .find_map(|key| {
                    params
                        .get(*key)
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned)
                })
                .or_else(|| {
                    let changes = params.get("fileChanges").and_then(Value::as_object)?;
                    let mut keys: Vec<&str> = changes
                        .keys()
                        .map(String::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .collect();
                    if keys.is_empty() {
                        return None;
                    }
                    keys.sort_unstable();
                    Some(keys.join(", "))
                })
                .unwrap_or_else(|| self.tool_ctx.working_directory.display().to_string());
            return self
                .interactions
                .approve_command(ApprovalDecisionRequest {
                    title: None,
                    command: format!("apply_patch {target_display}"),
                    reason: params
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("requires_manual_review")
                        .to_owned(),
                    category: Some("filesystem".to_owned()),
                    detail: Some(format!("Modify file {target_display}")),
                    cwd: self.tool_ctx.working_directory.clone(),
                })
                .await
                .unwrap_or(false);
        }
        let cmd = params
            .get("command")
            .and_then(|v| {
                if let Some(s) = v.as_str() {
                    Some(s.to_owned())
                } else {
                    v.as_array().map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                }
            })
            .unwrap_or_else(|| method.to_owned());
        self.interactions
            .approve_command(ApprovalDecisionRequest {
                title: None,
                command: cmd,
                reason: params
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("codex_approval")
                    .to_owned(),
                category: None,
                detail: None,
                cwd: self.tool_ctx.working_directory.clone(),
            })
            .await
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    struct NullSink;
    impl HarnessEventSink for NullSink {
        fn send_notification(&self, _method: &str, _params: Value) {}
        fn send_server_request(&self, _request_id: &str, _method: &str, _params: Value) {}
    }

    fn test_config(provider: ProviderName, model: &str, max_steps: usize) -> TurnRunConfig {
        TurnRunConfig {
            thread_id: "t".to_owned(),
            turn_id: "turn".to_owned(),
            provider,
            model_id: model.to_owned(),
            base_url: None,
            api_key: None,
            extra_headers: HashMap::new(),
            system_prompt: "sys".to_owned(),
            provider_options: Map::new(),
            deferred_tool_search: false,
            max_steps,
            step_timeout_ms: 5_000,
            overflow_threshold_chars: None,
            tool_retry_lineage: false,
            initial_user_message: None,
            model_max_retries: None,
        }
    }

    /// Blocks until the context's cancellation receiver fires.
    struct WaitForStopTool;

    #[async_trait]
    impl cowork_tools::BuiltinTool for WaitForStopTool {
        fn name(&self) -> &str {
            "waitForStop"
        }
        fn description(&self) -> &str {
            "waits for turn cancellation"
        }
        fn input_schema(&self) -> Value {
            json!({ "type": "object" })
        }
        async fn execute(
            &self,
            _raw_args: Map<String, Value>,
            ctx: &ToolExecutionContext,
        ) -> cowork_tools::ToolResult<ToolOutput> {
            let Some(mut rx) = ctx.cancel_rx.clone() else {
                tokio::time::sleep(Duration::from_secs(30)).await;
                return Ok(ToolOutput::Text("never cancelled".to_owned()));
            };
            while !*rx.borrow() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
            Ok(ToolOutput::Text("cancelled".to_owned()))
        }
    }

    #[tokio::test]
    async fn codex_bridge_built_after_install_cancellation_observes_stop() {
        let dir = tempfile::tempdir().unwrap();
        let runner = TurnStepRunner::new(test_config(ProviderName::CodexCli, "m", 1));
        let mut ctx = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            ProviderName::CodexCli,
            "m",
        );
        runner.install_cancellation(&mut ctx);
        let mut tools = ToolMap::new();
        tools.insert("waitForStop".to_owned(), Arc::new(WaitForStopTool));
        let im = Arc::new(InteractionManager::new("t", Arc::new(NullSink)));
        let bridge = TurnStepRunner::build_codex_dynamic_tool_handler(tools, ctx, im, None);

        let call = tokio::spawn(async move { bridge.call_tool("waitForStop", Map::new()).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        runner.cancellation_handle().interrupt("stop");
        let out = tokio::time::timeout(Duration::from_secs(5), call)
            .await
            .expect("nested bridge tool must observe Stop")
            .unwrap();
        assert!(matches!(
            out.parts.as_slice(),
            [cowork_inference::ToolResultPart::Text { text }] if text == "cancelled"
        ));
    }

    #[test]
    fn tool_input_digest_is_canonical_and_key_order_independent() {
        let a = digest_tool_input("read", &json!({ "b": 1.0, "a": "x" }));
        let b = digest_tool_input("read", &json!({ "a": "x", "b": 1 }));
        assert_eq!(a, b);
        // `{"args":{"a":"x","b":1},"toolName":"read"}`
        assert_eq!(a["canonicalBytes"], json!(42));
        assert_ne!(a, digest_tool_input("write", &json!({ "a": "x", "b": 1 })));
    }

    /// Records each step's continuation; validates it the way the OpenAI transport does.
    struct ContinuationProbeTransport {
        seen: Mutex<Vec<(bool, bool)>>,
    }

    #[async_trait]
    impl ProviderTransport for ContinuationProbeTransport {
        async fn stream_step(
            &self,
            req: ProviderStepRequest,
            _budget: &StepBudget,
            _on_event: &mut cowork_providers::StreamEventCallback<'_>,
        ) -> Result<cowork_providers::ProviderStepResult, cowork_inference::ProviderTransportError>
        {
            let step = self.seen.lock().len();
            let tool_values: Vec<Value> = req
                .tools
                .iter()
                .map(|t| serde_json::to_value(t).unwrap())
                .collect();
            let prefix_valid = req.continuation.as_ref().is_some_and(|stored| {
                cowork_providers::candidate_continuation_splits(&req.messages)
                    .into_iter()
                    .any(|(prefix, _)| {
                        let fp = compute_continuation_fingerprint(&ContinuationFingerprintInput {
                            provider: "openai",
                            model_id: &req.model_id,
                            system_prompt: &req.system_prompt,
                            tools: &tool_values,
                            authorized_tool_names: req.authorized_tool_names.as_deref(),
                            canonical_prefix: prefix,
                            stream_options: &req.provider_options,
                        });
                        cowork_inference::validate_continuation_state(
                            Some(stored),
                            "openai",
                            &req.model_id,
                            &fp,
                        )
                        .is_some()
                    })
            });
            self.seen
                .lock()
                .push((req.continuation.is_some(), prefix_valid));
            let content = if step == 0 {
                vec![ContentBlock::ToolCall {
                    id: "call_1".to_owned(),
                    name: "noSuchTool".to_owned(),
                    arguments: Map::new(),
                    partial_json: None,
                    provider_meta: ProviderOpaqueMeta::default(),
                }]
            } else {
                vec![ContentBlock::Text {
                    text: "done".to_owned(),
                    phase: None,
                    citations: Vec::new(),
                    provider_meta: ProviderOpaqueMeta::default(),
                }]
            };
            let mut assistant = new_user_text_message("");
            assistant.role = MessageRole::Assistant;
            assistant.content = content;
            Ok(cowork_providers::ProviderStepResult {
                assistant,
                persisted_assistant: None,
                usage: TurnUsage::default(),
                continuation: Some(ProviderContinuationState::OpenAi {
                    model: req.model_id.clone(),
                    response_id: format!("resp_{step}"),
                    updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
                    request_fingerprint: String::new(),
                }),
                raw_events: Vec::new(),
                model_usages: Vec::new(),
            })
        }
    }

    #[tokio::test]
    async fn continuation_survives_a_tool_iteration() {
        let dir = tempfile::tempdir().unwrap();
        let runner = TurnStepRunner::new(test_config(ProviderName::Openai, "gpt-test", 4));
        let mut ctx = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            ProviderName::Openai,
            "gpt-test",
        );
        let sink: Arc<dyn HarnessEventSink> = Arc::new(NullSink);
        let im = Arc::new(InteractionManager::new("t", Arc::clone(&sink)));
        let steer = Arc::new(SteerCoordinator::new("t", "turn", Arc::clone(&sink), None));
        let transport = Arc::new(ContinuationProbeTransport {
            seen: Mutex::new(Vec::new()),
        });
        let mut cost = SessionCostTracker::new("t", None);
        let outcome = runner
            .run_turn(
                transport.clone(),
                vec![new_user_text_message("hi")],
                &mut ctx,
                &im,
                &steer,
                &mut cost,
                None,
                sink,
            )
            .await;
        assert_eq!(outcome.status, "completed");
        // Step 2 follows a tool iteration: it must still receive the continuation, and the
        // transport's candidate-prefix check must accept it.
        assert_eq!(*transport.seen.lock(), vec![(false, false), (true, true)]);
    }

    /// Answers every step with one fixed assistant message.
    struct FixedAssistantTransport {
        content: Vec<ContentBlock>,
    }

    #[async_trait]
    impl ProviderTransport for FixedAssistantTransport {
        async fn stream_step(
            &self,
            _req: ProviderStepRequest,
            _budget: &StepBudget,
            _on_event: &mut cowork_providers::StreamEventCallback<'_>,
        ) -> Result<cowork_providers::ProviderStepResult, cowork_inference::ProviderTransportError>
        {
            let mut assistant = new_user_text_message("");
            assistant.role = MessageRole::Assistant;
            assistant.content = self.content.clone();
            Ok(cowork_providers::ProviderStepResult {
                assistant,
                persisted_assistant: None,
                usage: TurnUsage::default(),
                continuation: None,
                raw_events: Vec::new(),
                model_usages: Vec::new(),
            })
        }
    }

    fn text_block(text: &str, phase: Option<TextPhase>) -> ContentBlock {
        ContentBlock::Text {
            text: text.to_owned(),
            phase,
            citations: Vec::new(),
            provider_meta: ProviderOpaqueMeta::default(),
        }
    }

    #[tokio::test]
    async fn last_assistant_text_joins_every_text_block_of_the_final_message() {
        let dir = tempfile::tempdir().unwrap();
        let runner = TurnStepRunner::new(test_config(ProviderName::Anthropic, "claude-test", 4));
        let mut ctx = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            ProviderName::Anthropic,
            "claude-test",
        );
        let sink: Arc<dyn HarnessEventSink> = Arc::new(NullSink);
        let im = Arc::new(InteractionManager::new("t", Arc::clone(&sink)));
        let steer = Arc::new(SteerCoordinator::new("t", "turn", Arc::clone(&sink), None));
        // The report spans two text blocks; reasoning and commentary carry decoy reports.
        let transport = Arc::new(FixedAssistantTransport {
            content: vec![
                ContentBlock::Thinking {
                    text:
                        "<agent_report>{\"status\":\"failed\",\"summary\":\"draft\"}</agent_report>"
                            .to_owned(),
                    summary: None,
                    redacted: false,
                    signature: None,
                    provider_meta: ProviderOpaqueMeta::default(),
                },
                text_block(
                    "<agent_report>{\"status\":\"blocked\",\"summary\":\"aside\"}</agent_report>",
                    Some(TextPhase::Commentary),
                ),
                text_block("  Finished the review.  ", None),
                text_block("   ", None),
                text_block("<agent_report>\n{\"status\":\"completed\",", None),
                text_block("\"summary\":\"All checks pass\"}\n</agent_report>\n", None),
            ],
        });
        let mut cost = SessionCostTracker::new("t", None);
        let outcome = runner
            .run_turn(
                transport,
                vec![new_user_text_message("review")],
                &mut ctx,
                &im,
                &steer,
                &mut cost,
                None,
                sink,
            )
            .await;
        assert_eq!(outcome.status, "completed");
        let text = outcome.last_assistant_text.as_deref();
        assert_eq!(
            text,
            Some(
                "Finished the review.\n<agent_report>\n{\"status\":\"completed\",\n\
                 \"summary\":\"All checks pass\"}\n</agent_report>"
            )
        );
        let report = crate::agents::inspect_child_agent_report(text, true);
        assert!(report.report_valid, "{:?}", report.report_diagnostic);
        assert_eq!(report.report_block_count, 1);
        let parsed = report.parsed_report.unwrap();
        assert_eq!(parsed.status, "completed");
        assert_eq!(parsed.summary, "All checks pass");
    }

    #[test]
    fn assistant_content_text_is_none_without_visible_text() {
        let content = vec![
            text_block("only commentary", Some(TextPhase::Commentary)),
            text_block("  \n", Some(TextPhase::FinalAnswer)),
        ];
        assert_eq!(assistant_content_text(&content), None);
    }

    /// Emits two tool calls and interrupts the turn while the step streams.
    struct InterruptDuringStepTransport {
        handle: Mutex<Option<TurnCancellationHandle>>,
    }

    #[async_trait]
    impl ProviderTransport for InterruptDuringStepTransport {
        async fn stream_step(
            &self,
            req: ProviderStepRequest,
            _budget: &StepBudget,
            _on_event: &mut cowork_providers::StreamEventCallback<'_>,
        ) -> Result<cowork_providers::ProviderStepResult, cowork_inference::ProviderTransportError>
        {
            if let Some(h) = self.handle.lock().as_ref() {
                h.interrupt("stop");
            }
            let call = |id: &str| ContentBlock::ToolCall {
                id: id.to_owned(),
                name: "noSuchTool".to_owned(),
                arguments: Map::new(),
                partial_json: None,
                provider_meta: ProviderOpaqueMeta::default(),
            };
            let mut assistant = new_user_text_message("");
            assistant.role = MessageRole::Assistant;
            assistant.content = vec![call("call_a"), call("call_b")];
            let _ = req;
            Ok(cowork_providers::ProviderStepResult {
                assistant,
                persisted_assistant: None,
                usage: TurnUsage::default(),
                continuation: None,
                raw_events: Vec::new(),
                model_usages: Vec::new(),
            })
        }
    }

    #[tokio::test]
    async fn interruption_during_tool_batch_answers_every_tool_call() {
        let dir = tempfile::tempdir().unwrap();
        let runner = TurnStepRunner::new(test_config(ProviderName::Openai, "gpt-test", 4));
        let mut ctx = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            ProviderName::Openai,
            "gpt-test",
        );
        let sink: Arc<dyn HarnessEventSink> = Arc::new(NullSink);
        let im = Arc::new(InteractionManager::new("t", Arc::clone(&sink)));
        let steer = Arc::new(SteerCoordinator::new("t", "turn", Arc::clone(&sink), None));
        let transport = Arc::new(InterruptDuringStepTransport {
            handle: Mutex::new(Some(runner.cancellation_handle())),
        });
        let mut cost = SessionCostTracker::new("t", None);
        let outcome = runner
            .run_turn(
                transport,
                vec![new_user_text_message("hi")],
                &mut ctx,
                &im,
                &steer,
                &mut cost,
                None,
                sink,
            )
            .await;
        assert_eq!(outcome.status, "interrupted");
        let last = outcome.messages.last().expect("tool message");
        assert_eq!(last.role, MessageRole::Tool);
        let ids: Vec<(&str, bool)> = last
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::ToolResult {
                    tool_call_id,
                    is_error,
                    ..
                } => Some((tool_call_id.as_str(), *is_error)),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec![("call_a", true), ("call_b", true)]);
    }

    /// How [`PartialOutputTransport`] ends step 2 after streaming partial output.
    #[derive(Clone, Copy, PartialEq)]
    enum PartialStepEnding {
        /// The provider stream disconnects.
        StreamError,
        /// The user stops generation.
        UserStop,
        /// The provider fails before streaming anything.
        SilentError,
    }

    /// Step 1 completes with a tool call; step 2 streams reasoning, prose, commentary and a tool
    /// call, then ends per `ending` without returning an assistant message.
    struct PartialOutputTransport {
        handle: TurnCancellationHandle,
        ending: PartialStepEnding,
        steps: Mutex<usize>,
    }

    #[async_trait]
    impl ProviderTransport for PartialOutputTransport {
        async fn stream_step(
            &self,
            _req: ProviderStepRequest,
            _budget: &StepBudget,
            on_event: &mut cowork_providers::StreamEventCallback<'_>,
        ) -> Result<cowork_providers::ProviderStepResult, cowork_inference::ProviderTransportError>
        {
            let step = {
                let mut steps = self.steps.lock();
                *steps += 1;
                *steps
            };
            if step == 1 {
                let mut assistant = new_user_text_message("");
                assistant.role = MessageRole::Assistant;
                assistant.content = vec![ContentBlock::ToolCall {
                    id: "call_1".to_owned(),
                    name: "noSuchTool".to_owned(),
                    arguments: Map::new(),
                    partial_json: None,
                    provider_meta: ProviderOpaqueMeta::default(),
                }];
                return Ok(cowork_providers::ProviderStepResult {
                    assistant,
                    persisted_assistant: None,
                    usage: TurnUsage::default(),
                    continuation: None,
                    raw_events: Vec::new(),
                    model_usages: Vec::new(),
                });
            }
            if self.ending == PartialStepEnding::SilentError {
                return Err(cowork_inference::ProviderTransportError::protocol(
                    "provider exploded",
                ));
            }
            let turn_id = "turn".to_owned();
            let mode = ReasoningStreamMode::Reasoning;
            for ev in [
                StreamEvent::ThinkingStart {
                    turn_id: turn_id.clone(),
                    stream_id: "rs_1".to_owned(),
                    mode,
                },
                StreamEvent::ThinkingDelta {
                    turn_id: turn_id.clone(),
                    stream_id: "rs_1".to_owned(),
                    mode,
                    delta: "Weighing ".to_owned(),
                },
                StreamEvent::ThinkingEnd {
                    turn_id: turn_id.clone(),
                    stream_id: "rs_1".to_owned(),
                    mode,
                    text: "Weighing options.".to_owned(),
                    signature: Some("sig-from-unfinished-response".to_owned()),
                    redacted: false,
                },
                StreamEvent::TextDelta {
                    turn_id: turn_id.clone(),
                    block_index: 0,
                    delta: "Working on it".to_owned(),
                    phase: Some(TextPhase::Commentary),
                },
                StreamEvent::TextStart {
                    turn_id: turn_id.clone(),
                    block_index: 1,
                    phase: None,
                },
                StreamEvent::TextDelta {
                    turn_id: turn_id.clone(),
                    block_index: 1,
                    delta: "The answer ".to_owned(),
                    phase: None,
                },
                StreamEvent::TextDelta {
                    turn_id: turn_id.clone(),
                    block_index: 1,
                    delta: "is".to_owned(),
                    phase: None,
                },
                StreamEvent::ToolCallStart {
                    turn_id: turn_id.clone(),
                    key: "call_2".to_owned(),
                    name: "noSuchTool".to_owned(),
                    initial_args: None,
                },
            ] {
                on_event(ev);
            }
            match self.ending {
                PartialStepEnding::StreamError => Err(
                    cowork_inference::ProviderTransportError::network("stream disconnected"),
                ),
                _ => {
                    self.handle.interrupt("stop");
                    Err(cowork_inference::ProviderTransportError::aborted(
                        "Model turn aborted.",
                    ))
                }
            }
        }
    }

    async fn run_partial_output_turn(ending: PartialStepEnding) -> TurnRunOutcome {
        let dir = tempfile::tempdir().unwrap();
        let runner = TurnStepRunner::new(test_config(ProviderName::Openai, "gpt-test", 4));
        let mut ctx = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            ProviderName::Openai,
            "gpt-test",
        );
        let sink: Arc<dyn HarnessEventSink> = Arc::new(NullSink);
        let im = Arc::new(InteractionManager::new("t", Arc::clone(&sink)));
        let steer = Arc::new(SteerCoordinator::new("t", "turn", Arc::clone(&sink), None));
        let transport = Arc::new(PartialOutputTransport {
            handle: runner.cancellation_handle(),
            ending,
            steps: Mutex::new(0),
        });
        let mut cost = SessionCostTracker::new("t", None);
        runner
            .run_turn(
                transport,
                vec![new_user_text_message("hi")],
                &mut ctx,
                &im,
                &steer,
                &mut cost,
                None,
                sink,
            )
            .await
    }

    fn roles(outcome: &TurnRunOutcome) -> Vec<MessageRole> {
        outcome.messages.iter().map(|m| m.role).collect()
    }

    #[tokio::test]
    async fn failed_step_keeps_streamed_text_and_reasoning_but_not_tool_calls() {
        let outcome = run_partial_output_turn(PartialStepEnding::StreamError).await;
        assert_eq!(outcome.status, "failed");
        assert_eq!(
            roles(&outcome),
            vec![
                MessageRole::User,
                MessageRole::Assistant,
                MessageRole::Tool,
                MessageRole::Assistant,
            ]
        );
        let partial = outcome.messages.last().unwrap();
        // The step never completed: no provider state may be replayed from it.
        assert_eq!(partial.provider, None);
        assert_eq!(partial.api, None);
        assert_eq!(partial.model, None);
        assert_eq!(partial.stop_reason, None);
        assert_eq!(
            partial.content,
            vec![
                ContentBlock::Thinking {
                    text: "Weighing options.".to_owned(),
                    summary: None,
                    redacted: false,
                    signature: None,
                    provider_meta: ProviderOpaqueMeta::default(),
                },
                ContentBlock::Text {
                    text: "The answer is".to_owned(),
                    phase: None,
                    citations: Vec::new(),
                    provider_meta: ProviderOpaqueMeta::default(),
                },
            ]
        );
    }

    #[tokio::test]
    async fn failed_step_without_streamed_output_adds_no_assistant_message() {
        let outcome = run_partial_output_turn(PartialStepEnding::SilentError).await;
        assert_eq!(outcome.status, "failed");
        assert_eq!(
            roles(&outcome),
            vec![MessageRole::User, MessageRole::Assistant, MessageRole::Tool]
        );
    }

    #[tokio::test]
    async fn user_stop_discards_the_in_flight_step_output() {
        // TS parity: a stopped step's partial output never entered history
        // (`codexAppServer/runTurn.ts`, `persistCancelledInvocationProgress`).
        let outcome = run_partial_output_turn(PartialStepEnding::UserStop).await;
        assert_eq!(outcome.status, "interrupted");
        assert_eq!(
            roles(&outcome),
            vec![MessageRole::User, MessageRole::Assistant, MessageRole::Tool]
        );
    }

    struct StreamingSteerTransport {
        steer: Arc<SteerCoordinator>,
        tool_active: bool,
        first_token: Mutex<Option<CancellationToken>>,
    }

    #[async_trait]
    impl ProviderTransport for StreamingSteerTransport {
        async fn stream_step(
            &self,
            req: ProviderStepRequest,
            budget: &StepBudget,
            emit: &mut cowork_providers::StreamEventCallback<'_>,
        ) -> Result<cowork_providers::ProviderStepResult, cowork_inference::ProviderTransportError>
        {
            assert_eq!(req.turn_id, "turn");
            assert!(!budget.cancellation_token().is_cancelled());
            let first = self.first_token.lock().is_none();
            let text = if first {
                "Old answer"
            } else {
                "Corrected answer"
            };
            emit(StreamEvent::TextDelta {
                turn_id: req.turn_id.clone(),
                block_index: 0,
                delta: text.into(),
                phase: None,
            });
            if first {
                *self.first_token.lock() = Some(budget.cancellation_token().clone());
                if self.tool_active {
                    emit(StreamEvent::ToolCallStart {
                        turn_id: req.turn_id.clone(),
                        key: "tool".into(),
                        name: "read".into(),
                        initial_args: None,
                    });
                }
                tokio::task::yield_now().await;
                self.steer
                    .enqueue_steer("Use web search".into(), Some("correction".into()))
                    .unwrap();
                if !self.tool_active {
                    // The old response won't produce another token or a completion event.
                    return std::future::pending().await;
                }
                tokio::task::yield_now().await;
                assert!(!budget.cancellation_token().is_cancelled());
                emit(StreamEvent::ToolResult {
                    turn_id: req.turn_id.clone(),
                    key: "tool".into(),
                    name: "read".into(),
                    result: json!("done"),
                    is_error: false,
                    denied: false,
                });
            } else {
                assert_eq!(req.messages.len(), 3);
                assert_eq!(req.messages[1].role, MessageRole::Assistant);
                assert_eq!(req.messages[2].role, MessageRole::User);
                assert_eq!(
                    assistant_content_text(&req.messages[2].content).as_deref(),
                    Some("Use web search")
                );
            }
            let mut assistant = new_user_text_message(text);
            assistant.role = MessageRole::Assistant;
            Ok(cowork_providers::ProviderStepResult {
                assistant,
                persisted_assistant: None,
                usage: TurnUsage::default(),
                continuation: None,
                raw_events: Vec::new(),
                model_usages: Vec::new(),
            })
        }
    }

    #[tokio::test]
    async fn steer_redirects_stalled_text_in_the_same_turn_but_does_not_cancel_tools() {
        for tool_active in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let runner = TurnStepRunner::new(test_config(ProviderName::Openai, "m", 3));
            let mut ctx = ToolExecutionContext::new_for_tests(
                dir.path().into(),
                dir.path().into(),
                ProviderName::Openai,
                "m",
            );
            let recorder = Arc::new(RecordingSink::default());
            let sink: Arc<dyn HarnessEventSink> = recorder.clone();
            let im = Arc::new(InteractionManager::new("t", sink.clone()));
            let steer = Arc::new(SteerCoordinator::new("t", "turn", sink.clone(), None));
            let transport = Arc::new(StreamingSteerTransport {
                steer: steer.clone(),
                tool_active,
                first_token: Mutex::new(None),
            });
            let mut cost = SessionCostTracker::new("t", None);
            let outcome = tokio::time::timeout(
                Duration::from_secs(2),
                runner.run_turn(
                    transport.clone(),
                    vec![new_user_text_message("hi")],
                    &mut ctx,
                    &im,
                    &steer,
                    &mut cost,
                    None,
                    sink,
                ),
            )
            .await
            .expect("steer should wake an idle stream");
            assert_eq!(outcome.status, "completed");
            assert_eq!(
                outcome.last_assistant_text.as_deref(),
                Some("Corrected answer")
            );
            assert_eq!(
                transport
                    .first_token
                    .lock()
                    .as_ref()
                    .unwrap()
                    .is_cancelled(),
                !tool_active
            );
            let events = recorder.notifications.lock();
            let completed: Vec<_> = events
                .iter()
                .filter(|(m, p)| {
                    m == "item/completed"
                        && matches!(
                            p["item"]["type"].as_str(),
                            Some("agentMessage" | "userMessage")
                        )
                })
                .map(|(_, p)| &p["item"])
                .collect();
            assert_eq!(completed.len(), 3, "{events:?}");
            assert_eq!(completed[0]["text"], "Old answer");
            assert_eq!(completed[1]["clientMessageId"], "correction");
            assert_eq!(completed[2]["text"], "Corrected answer");
            assert_ne!(completed[0]["id"], completed[2]["id"]);
            assert_eq!(
                events.iter().filter(|(m, _)| m == "turn/completed").count(),
                1
            );
        }
    }

    /// Simulates a steer accepted by the live native Codex turn during step 1.
    struct NativeSteerTransport {
        steer: Arc<SteerCoordinator>,
        steps: Mutex<usize>,
        recorder: Arc<RecordingSink>,
    }

    #[async_trait]
    impl ProviderTransport for NativeSteerTransport {
        async fn stream_step(
            &self,
            _req: ProviderStepRequest,
            _budget: &StepBudget,
            _on_event: &mut cowork_providers::StreamEventCallback<'_>,
        ) -> Result<cowork_providers::ProviderStepResult, cowork_inference::ProviderTransportError>
        {
            *self.steps.lock() += 1;
            if *self.steps.lock() == 1 {
                let res = self
                    .steer
                    .enqueue_steer("NATIVE-STEER".to_owned(), Some("native-cid".into()))
                    .unwrap();
                self.steer
                    .mark_natively_delivered_for_tests(res["steerRequestId"].as_str().unwrap());
                // The app-server stays busy. Delivery must be visible before it returns.
                tokio::task::yield_now().await;
                assert!(
                    self.recorder
                        .notifications
                        .lock()
                        .iter()
                        .any(|(method, p)| {
                            method == "item/completed"
                                && p["item"]["clientMessageId"] == "native-cid"
                                && p["item"]["steerRequestId"] == res["steerRequestId"]
                        })
                );
            }
            let mut assistant = new_user_text_message("");
            assistant.role = MessageRole::Assistant;
            assistant.content = vec![ContentBlock::Text {
                text: "done".to_owned(),
                phase: None,
                citations: Vec::new(),
                provider_meta: ProviderOpaqueMeta::default(),
            }];
            Ok(cowork_providers::ProviderStepResult {
                assistant,
                persisted_assistant: None,
                usage: TurnUsage::default(),
                continuation: None,
                raw_events: Vec::new(),
                model_usages: Vec::new(),
            })
        }
    }

    #[tokio::test]
    async fn natively_delivered_codex_steer_is_recorded_once_and_not_resubmitted() {
        let dir = tempfile::tempdir().unwrap();
        let runner = TurnStepRunner::new(test_config(ProviderName::CodexCli, "m", 4));
        let mut ctx = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            ProviderName::CodexCli,
            "m",
        );
        let recorder = Arc::new(RecordingSink::default());
        let sink: Arc<dyn HarnessEventSink> = recorder.clone();
        let im = Arc::new(InteractionManager::new("t", Arc::clone(&sink)));
        let steer = Arc::new(SteerCoordinator::new("t", "turn", Arc::clone(&sink), None));
        let transport = Arc::new(NativeSteerTransport {
            steer: Arc::clone(&steer),
            steps: Mutex::new(0),
            recorder: recorder.clone(),
        });
        let mut cost = SessionCostTracker::new("t", None);
        let outcome = runner
            .run_turn(
                transport.clone(),
                vec![new_user_text_message("hi")],
                &mut ctx,
                &im,
                &steer,
                &mut cost,
                None,
                sink,
            )
            .await;
        assert_eq!(outcome.status, "completed");
        assert_eq!(
            *transport.steps.lock(),
            1,
            "native steer must not trigger another step"
        );
        let steer_msgs: Vec<usize> = outcome
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| serde_json::to_string(m).unwrap().contains("NATIVE-STEER"))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(steer_msgs.len(), 1, "steer recorded exactly once");
        let steer_msg = &outcome.messages[steer_msgs[0]];
        assert_eq!(steer_msg.role, MessageRole::User);
        assert!(
            Uuid::parse_str(&steer_msg.id).is_ok(),
            "steer id must be a UUID"
        );
        assert!(
            chrono::DateTime::parse_from_rfc3339(&steer_msg.created_at).is_ok(),
            "steer created_at must be RFC 3339"
        );
        assert_eq!(steer_msg.phase, None);
        assert_eq!(steer_msg.provider, None);
        assert_eq!(steer_msg.api, None);
        assert_eq!(steer_msg.model, None);
        assert_eq!(steer_msg.stop_reason, None);
        assert!(steer_msg.provider_meta.is_empty());
        assert_eq!(steer_msg.content.len(), 1);
        match &steer_msg.content[0] {
            ContentBlock::Text {
                text,
                phase,
                citations,
                provider_meta,
            } => {
                assert_eq!(text, "NATIVE-STEER");
                assert_eq!(*phase, None);
                assert!(citations.is_empty());
                assert!(provider_meta.is_empty());
            }
            other => panic!("expected text block for steer, got {other:?}"),
        }
        // Recorded ahead of the step's assistant output.
        assert_eq!(
            outcome.messages[steer_msgs[0] + 1].role,
            MessageRole::Assistant
        );
        assert!(!steer.has_pending());
        assert_eq!(
            recorder
                .notifications
                .lock()
                .iter()
                .filter(|(m, p)| {
                    m == "item/completed" && p["item"]["clientMessageId"] == "native-cid"
                })
                .count(),
            1
        );
    }

    #[test]
    fn new_user_text_message_moves_owned_string_without_reallocation_and_preserves_shape() {
        let owned = format!("Parent briefing:\n{}", "context ".repeat(16));
        let original_ptr = owned.as_ptr();
        let original_len = owned.len();

        let msg = new_user_text_message(owned);
        let second = new_user_text_message("borrowed");

        assert_eq!(msg.role, MessageRole::User);
        assert!(Uuid::parse_str(&msg.id).is_ok());
        assert!(Uuid::parse_str(&second.id).is_ok());
        assert_ne!(msg.id, second.id);
        assert!(chrono::DateTime::parse_from_rfc3339(&msg.created_at).is_ok());
        assert_eq!(msg.phase, None);
        assert_eq!(msg.provider, None);
        assert_eq!(msg.api, None);
        assert_eq!(msg.model, None);
        assert_eq!(msg.stop_reason, None);
        assert!(msg.provider_meta.is_empty());
        assert_eq!(msg.content.len(), 1);
        match &msg.content[0] {
            ContentBlock::Text {
                text,
                phase,
                citations,
                provider_meta,
            } => {
                assert_eq!(text.as_ptr(), original_ptr);
                assert_eq!(text.len(), original_len);
                assert_eq!(*phase, None);
                assert!(citations.is_empty());
                assert!(provider_meta.is_empty());
            }
            other => panic!("expected text block, got {other:?}"),
        }
    }

    /// Simulates the native Codex turn invoking deferred meta-tools through the dynamic bridge.
    struct CodexMetaToolTransport {
        bridge: Arc<dyn DynamicToolHandler>,
        outputs: Mutex<Vec<DynamicToolCallOutput>>,
    }

    #[async_trait]
    impl ProviderTransport for CodexMetaToolTransport {
        async fn stream_step(
            &self,
            _req: ProviderStepRequest,
            _budget: &StepBudget,
            _on_event: &mut cowork_providers::StreamEventCallback<'_>,
        ) -> Result<cowork_providers::ProviderStepResult, cowork_inference::ProviderTransportError>
        {
            let mut search = Map::new();
            search.insert("query".to_owned(), json!("read"));
            let found = self.bridge.call_tool("toolSearch", search).await;
            let mut call = Map::new();
            call.insert("name".to_owned(), json!("read"));
            call.insert("arguments".to_owned(), json!({ "filePath": "note.txt" }));
            let read = self.bridge.call_tool("toolCall", call).await;
            self.outputs.lock().extend([found, read]);
            let mut assistant = new_user_text_message("");
            assistant.role = MessageRole::Assistant;
            assistant.content = vec![ContentBlock::Text {
                text: "done".to_owned(),
                phase: None,
                citations: Vec::new(),
                provider_meta: ProviderOpaqueMeta::default(),
            }];
            Ok(cowork_providers::ProviderStepResult {
                assistant,
                persisted_assistant: None,
                usage: TurnUsage::default(),
                continuation: None,
                raw_events: Vec::new(),
                model_usages: Vec::new(),
            })
        }
    }

    #[tokio::test]
    async fn codex_bridge_dispatches_deferred_meta_tools_from_turn_catalog() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note.txt"), "META-TOOL-CONTENT").unwrap();
        let mut cfg = test_config(ProviderName::CodexCli, "m", 2);
        cfg.deferred_tool_search = true;
        let runner = TurnStepRunner::new(cfg);
        let mut ctx = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            ProviderName::CodexCli,
            "m",
        );
        let sink: Arc<dyn HarnessEventSink> = Arc::new(NullSink);
        let im = Arc::new(InteractionManager::new("t", Arc::clone(&sink)));
        let steer = Arc::new(SteerCoordinator::new("t", "turn", Arc::clone(&sink), None));
        // Built before the turn, like the server does: the fallback map lacks `toolCall`.
        let bridge = TurnStepRunner::build_codex_dynamic_tool_handler_with_catalog(
            create_builtin_tools(&ctx),
            ctx.clone(),
            Arc::clone(&im),
            None,
            Some(runner.codex_bridge_catalog()),
        );
        let transport = Arc::new(CodexMetaToolTransport {
            bridge,
            outputs: Mutex::new(Vec::new()),
        });
        let mut cost = SessionCostTracker::new("t", None);
        let outcome = runner
            .run_turn(
                transport.clone(),
                vec![new_user_text_message("hi")],
                &mut ctx,
                &im,
                &steer,
                &mut cost,
                None,
                sink,
            )
            .await;
        assert_eq!(outcome.status, "completed");
        let outputs = transport.outputs.lock();
        assert_eq!(outputs.len(), 2);
        for (out, expected) in outputs.iter().zip(["read", "META-TOOL-CONTENT"]) {
            assert!(!out.is_error, "{out:?}");
            assert!(
                matches!(&out.parts[..], [ToolResultPart::Text { text }] if text.contains(expected)),
                "{out:?}"
            );
        }
    }

    /// Two tool iterations then a final answer, each step reporting usage.
    struct ThreeStepUsageTransport {
        steps: Mutex<usize>,
    }

    #[async_trait]
    impl ProviderTransport for ThreeStepUsageTransport {
        async fn stream_step(
            &self,
            _req: ProviderStepRequest,
            _budget: &StepBudget,
            _on_event: &mut cowork_providers::StreamEventCallback<'_>,
        ) -> Result<cowork_providers::ProviderStepResult, cowork_inference::ProviderTransportError>
        {
            let step = {
                let mut steps = self.steps.lock();
                *steps += 1;
                *steps
            };
            let content = if step < 3 {
                vec![ContentBlock::ToolCall {
                    id: format!("call_{step}"),
                    name: "noSuchTool".to_owned(),
                    arguments: Map::new(),
                    partial_json: None,
                    provider_meta: ProviderOpaqueMeta::default(),
                }]
            } else {
                vec![ContentBlock::Text {
                    text: "done".to_owned(),
                    phase: None,
                    citations: Vec::new(),
                    provider_meta: ProviderOpaqueMeta::default(),
                }]
            };
            let mut assistant = new_user_text_message("");
            assistant.role = MessageRole::Assistant;
            assistant.content = content;
            Ok(cowork_providers::ProviderStepResult {
                assistant,
                persisted_assistant: None,
                usage: TurnUsage {
                    prompt_tokens: 100,
                    completion_tokens: 10,
                    total_tokens: 110,
                    ..TurnUsage::default()
                },
                continuation: None,
                raw_events: Vec::new(),
                model_usages: Vec::new(),
            })
        }
    }

    #[tokio::test]
    async fn compaction_overlaps_foreground_keeps_tail_and_charges_even_rejected_summaries() {
        struct Probe {
            foreground: ThreeStepUsageTransport,
            requests: Mutex<Vec<ProviderStepRequest>>,
            summary: Mutex<Option<ProviderStepRequest>>,
            second_step: tokio::sync::Notify,
            reject: bool,
        }
        #[async_trait]
        impl ProviderTransport for Probe {
            async fn stream_step(
                &self,
                req: ProviderStepRequest,
                budget: &StepBudget,
                emit: &mut cowork_providers::StreamEventCallback<'_>,
            ) -> Result<
                cowork_providers::ProviderStepResult,
                cowork_inference::ProviderTransportError,
            > {
                let summary = req.messages.last().is_some_and(|msg| {
                    assistant_content_text(&msg.content)
                        .is_some_and(|t| t.starts_with("Summarize the work so far"))
                });
                if summary {
                    assert!(self.summary.lock().replace(req).is_none());
                    // Would deadlock if the foreground waited as soon as we crossed 70%.
                    self.second_step.notified().await;
                    let mut assistant = new_user_text_message("compact handoff");
                    assistant.role = MessageRole::Assistant;
                    if self.reject {
                        assistant.stop_reason = Some(cowork_inference::StopReason::Length);
                    }
                    return Ok(cowork_providers::ProviderStepResult {
                        assistant,
                        persisted_assistant: None,
                        continuation: None,
                        usage: TurnUsage {
                            prompt_tokens: 7000,
                            completion_tokens: 20,
                            total_tokens: 7020,
                            ..Default::default()
                        },
                        raw_events: Vec::new(),
                        model_usages: Vec::new(),
                    });
                }
                self.requests.lock().push(req.clone());
                let mut result = self.foreground.stream_step(req, budget, emit).await?;
                let input = match self.requests.lock().len() {
                    1 => 7000,
                    2 => {
                        self.second_step.notify_one();
                        10_000
                    }
                    _ => 1000,
                };
                result.usage.prompt_tokens = input;
                result.usage.total_tokens = input + result.usage.completion_tokens;
                Ok(result)
            }
        }
        for reject in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let runner = TurnStepRunner::new(test_config(ProviderName::Openai, "gpt-test", 4))
                .with_background_compaction(Some(10_000));
            let mut ctx = ToolExecutionContext::new_for_tests(
                tmp.path().into(),
                tmp.path().into(),
                ProviderName::Openai,
                "gpt-test",
            );
            let sink: Arc<dyn HarnessEventSink> = Arc::new(NullSink);
            let im = Arc::new(InteractionManager::new("t", sink.clone()));
            let steer = Arc::new(SteerCoordinator::new("t", "turn", sink.clone(), None));
            let probe = Arc::new(Probe {
                foreground: ThreeStepUsageTransport {
                    steps: Mutex::new(0),
                },
                requests: Mutex::new(Vec::new()),
                summary: Mutex::new(None),
                second_step: tokio::sync::Notify::new(),
                reject,
            });
            let mut cost = SessionCostTracker::new("t", None);
            let mut long = new_user_text_message("evidence ".repeat(4000));
            long.role = MessageRole::Assistant;
            let history = vec![
                new_user_text_message("original scope"),
                long,
                new_user_text_message("continue"),
            ];
            let outcome = tokio::time::timeout(
                Duration::from_secs(3),
                runner.run_turn(
                    probe.clone(),
                    history.clone(),
                    &mut ctx,
                    &im,
                    &steer,
                    &mut cost,
                    None,
                    sink,
                ),
            )
            .await
            .expect("foreground must reach the second step while the summary is pending");
            assert_eq!(outcome.status, "completed");
            assert_eq!(outcome.usage.total_tokens, 25_050);
            assert_eq!(cost.get_snapshot().total_tokens, 25_050);
            assert_eq!(&outcome.messages[..3], history.as_slice());
            let requests = probe.requests.lock();
            let summary = probe.summary.lock();
            let snapshot = summary.as_ref().unwrap();
            assert_eq!(requests.len(), 3);
            assert_eq!(snapshot.system_prompt, requests[0].system_prompt);
            assert_eq!(snapshot.tools, requests[0].tools);
            assert_eq!(&snapshot.messages[..3], history.as_slice());
            assert_eq!(&requests[1].messages[..3], history.as_slice());
            let last = &requests[2].messages;
            assert_eq!(
                &last[3..],
                &outcome.messages[3..7],
                "both post-snapshot tool pairs survive"
            );
            if reject {
                assert_eq!(&last[..3], history.as_slice());
            } else {
                assert_eq!(last[0], history[0]);
                assert_eq!(last[1], history[2]);
                assert_eq!(last[2].role, MessageRole::Assistant);
                assert!(
                    assistant_content_text(&last[2].content)
                        .unwrap()
                        .contains("compact handoff")
                );
            }
        }
    }

    #[tokio::test]
    async fn multi_step_turn_records_one_aggregated_cost_entry() {
        let dir = tempfile::tempdir().unwrap();
        let runner = TurnStepRunner::new(test_config(ProviderName::Openai, "gpt-test", 8));
        let mut ctx = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            ProviderName::Openai,
            "gpt-test",
        );
        let sink: Arc<dyn HarnessEventSink> = Arc::new(NullSink);
        let im = Arc::new(InteractionManager::new("t", Arc::clone(&sink)));
        let steer = Arc::new(SteerCoordinator::new("t", "turn", Arc::clone(&sink), None));
        let transport = Arc::new(ThreeStepUsageTransport {
            steps: Mutex::new(0),
        });
        let mut cost = SessionCostTracker::new("t", None);
        let outcome = runner
            .run_turn(
                transport.clone(),
                vec![new_user_text_message("hi")],
                &mut ctx,
                &im,
                &steer,
                &mut cost,
                None,
                sink,
            )
            .await;
        assert_eq!(outcome.status, "completed");
        assert_eq!(*transport.steps.lock(), 3);
        assert_eq!(outcome.usage.total_tokens, 330);

        let snap = cost.get_snapshot();
        assert_eq!(snap.total_turns, 1);
        assert_eq!(snap.turns.len(), 1);
        assert_eq!(snap.turns[0].turn_id, "turn");
        assert_eq!(snap.turns[0].usage.prompt_tokens, 300);
        assert_eq!(snap.turns[0].usage.completion_tokens, 30);
        assert_eq!(snap.turns[0].usage.total_tokens, 330);
        assert_eq!(snap.total_tokens, 330);
        assert_eq!(snap.by_model[0].turns, 1);
    }

    /// One final-answer step that ran an Opus parent and a Haiku subagent.
    struct MixedModelStepTransport;

    fn usage_of(prompt: u64, completion: u64) -> TurnUsage {
        TurnUsage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt + completion,
            ..TurnUsage::default()
        }
    }

    #[async_trait]
    impl ProviderTransport for MixedModelStepTransport {
        async fn stream_step(
            &self,
            _req: ProviderStepRequest,
            _budget: &StepBudget,
            _on_event: &mut cowork_providers::StreamEventCallback<'_>,
        ) -> Result<cowork_providers::ProviderStepResult, cowork_inference::ProviderTransportError>
        {
            let mut assistant = new_user_text_message("");
            assistant.role = MessageRole::Assistant;
            assistant.content = vec![ContentBlock::Text {
                text: "done".to_owned(),
                phase: None,
                citations: Vec::new(),
                provider_meta: ProviderOpaqueMeta::default(),
            }];
            Ok(cowork_providers::ProviderStepResult {
                assistant,
                persisted_assistant: None,
                usage: usage_of(1_100_000, 110_000),
                model_usages: vec![
                    cowork_inference::ModelTurnUsage {
                        model: "claude-opus-4-8".to_owned(),
                        usage: usage_of(100_000, 10_000),
                    },
                    cowork_inference::ModelTurnUsage {
                        model: "claude-haiku-4-5".to_owned(),
                        usage: usage_of(1_000_000, 100_000),
                    },
                ],
                continuation: None,
                raw_events: Vec::new(),
            })
        }
    }

    #[tokio::test]
    async fn mixed_model_step_is_priced_per_model_for_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let model = "claude-opus-4-8";
        let runner = TurnStepRunner::new(test_config(ProviderName::ClaudeSdk, model, 4));
        let mut ctx = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            ProviderName::ClaudeSdk,
            model,
        );
        let recording = Arc::new(RecordingSink::default());
        let sink: Arc<dyn HarnessEventSink> = recording.clone();
        let im = Arc::new(InteractionManager::new("t", Arc::clone(&sink)));
        let steer = Arc::new(SteerCoordinator::new("t", "turn", Arc::clone(&sink), None));
        // Built-in rates: Opus $5/$25 and Haiku $1/$5 per million tokens, so the step costs
        // $0.75 + $1.50 = $2.25. Pricing every token as Opus would be $8.25, past the hard cap.
        let mut cost = SessionCostTracker::new(
            "t",
            Some(cowork_inference::BudgetThresholds {
                warn_at_usd: Some(2.0),
                stop_at_usd: Some(3.0),
            }),
        );
        let outcome = runner
            .run_turn(
                Arc::new(MixedModelStepTransport),
                vec![new_user_text_message("hi")],
                &mut ctx,
                &im,
                &steer,
                &mut cost,
                None,
                sink,
            )
            .await;
        assert_eq!(outcome.status, "completed");
        assert_eq!(outcome.usage.total_tokens, 1_210_000);

        let snap = cost.get_snapshot();
        assert_eq!(snap.total_turns, 1);
        assert_eq!(snap.turns[0].model, model);
        assert_eq!(snap.total_tokens, 1_210_000);
        let models: Vec<_> = snap
            .by_model
            .iter()
            .map(|m| (m.model.as_str(), m.turns, m.total_tokens))
            .collect();
        assert_eq!(
            models,
            [
                ("claude-opus-4-8", 1, 110_000),
                ("claude-haiku-4-5", 1, 1_100_000)
            ]
        );
        let total = snap.estimated_total_cost_usd.unwrap();
        assert!((total - 2.25).abs() < 1e-9, "{total}");

        let notifications = recording.notifications.lock();
        let warning: Vec<_> = notifications
            .iter()
            .filter(|(method, _)| method == "cowork/session/budgetWarning")
            .map(|(_, params)| params["currentCostUsd"].as_f64().unwrap())
            .collect();
        assert_eq!(warning.len(), 1);
        assert!((warning[0] - 2.25).abs() < 1e-9);
        assert!(
            !notifications
                .iter()
                .any(|(method, _)| method == "cowork/session/budgetExceeded")
        );
    }

    #[derive(Default)]
    struct RecordingSink {
        notifications: Mutex<Vec<(String, Value)>>,
    }
    impl HarnessEventSink for RecordingSink {
        fn send_notification(&self, method: &str, params: Value) {
            self.notifications.lock().push((method.to_owned(), params));
        }
        fn send_server_request(&self, _request_id: &str, _method: &str, _params: Value) {}
    }

    #[test]
    fn model_usage_recorded_through_the_cost_bridge_counts_toward_the_turn_and_budget() {
        let usage = |prompt: u64, completion: u64| cowork_inference::TurnUsage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt + completion,
            ..Default::default()
        };
        let mut tracker = SessionCostTracker::new("s", None);
        tracker
            .update_budget(cowork_inference::BudgetThresholdUpdate {
                warn_at_usd: None,
                stop_at_usd: Some(Some(0.01)),
            })
            .unwrap();
        // The turn's own first step.
        tracker.record_turn(
            "turn",
            ProviderName::Anthropic,
            "claude-sonnet-4-5",
            usage(100, 20),
            None,
        );
        let sink = Arc::new(RecordingSink {
            notifications: Mutex::new(Vec::new()),
        });
        let bridge = TurnSharedCostBridge {
            state: Arc::new(Mutex::new((tracker, false))),
            sink: sink.clone(),
            session_id: "s".to_owned(),
            turn_id: "turn".to_owned(),
        };

        // A sampling call during that turn: enough tokens to cross the stop threshold.
        bridge
            .record_model_usage(
                ProviderName::Anthropic,
                "claude-sonnet-4-5",
                usage(1_000_000, 100_000),
            )
            .unwrap();

        let snapshot = bridge.state.lock().0.get_snapshot();
        assert_eq!(
            snapshot.total_turns, 1,
            "it folds into the turn, not a new one"
        );
        assert_eq!(snapshot.total_prompt_tokens, 1_000_100);
        assert_eq!(snapshot.total_completion_tokens, 100_020);
        assert!(bridge.get_budget_status().stop_triggered);
        let exceeded: Vec<_> = sink
            .notifications
            .lock()
            .iter()
            .filter(|(method, _)| method == "cowork/session/budgetExceeded")
            .map(|(_, params)| params["sessionId"].clone())
            .collect();
        assert_eq!(exceeded, vec![json!("s")], "the crossing is announced once");
    }

    /// How [`SteerThenInterruptTransport`] ends its step after queueing a steer.
    #[derive(Clone, Copy)]
    enum SteerStepEnding {
        /// The provider call is interrupted (aborted) mid-stream.
        ProviderAbort,
        /// The provider returns tool calls and the turn is interrupted before they run.
        ToolBatchInterrupt,
        /// The provider call fails with a non-abort error.
        ProviderFailure,
        /// The provider returns a final text answer (no tool calls).
        FinalText,
    }

    /// Accepts a non-native `turn/steer` while the provider call is running, then ends the step
    /// without reaching the next step boundary (where queued steers are normally drained).
    struct SteerThenInterruptTransport {
        steer: Arc<SteerCoordinator>,
        handle: TurnCancellationHandle,
        ending: SteerStepEnding,
    }

    #[async_trait]
    impl ProviderTransport for SteerThenInterruptTransport {
        async fn stream_step(
            &self,
            _req: ProviderStepRequest,
            _budget: &StepBudget,
            _on_event: &mut cowork_providers::StreamEventCallback<'_>,
        ) -> Result<cowork_providers::ProviderStepResult, cowork_inference::ProviderTransportError>
        {
            self.steer
                .enqueue_steer("Also check the tests.".to_owned(), Some("cm-1".to_owned()))
                .expect("steer accepted while the provider call runs");
            match self.ending {
                SteerStepEnding::ProviderAbort => {
                    self.handle.interrupt("stop");
                    Err(cowork_inference::ProviderTransportError::aborted(
                        "aborted by user",
                    ))
                }
                SteerStepEnding::ProviderFailure => Err(
                    cowork_inference::ProviderTransportError::protocol("provider exploded"),
                ),
                SteerStepEnding::ToolBatchInterrupt | SteerStepEnding::FinalText => {
                    let mut assistant = new_user_text_message("done");
                    assistant.role = MessageRole::Assistant;
                    if matches!(self.ending, SteerStepEnding::ToolBatchInterrupt) {
                        self.handle.interrupt("stop");
                        assistant.content = vec![ContentBlock::ToolCall {
                            id: "call_a".to_owned(),
                            name: "noSuchTool".to_owned(),
                            arguments: Map::new(),
                            partial_json: None,
                            provider_meta: ProviderOpaqueMeta::default(),
                        }];
                    }
                    Ok(cowork_providers::ProviderStepResult {
                        assistant,
                        persisted_assistant: None,
                        usage: TurnUsage::default(),
                        continuation: None,
                        raw_events: Vec::new(),
                        model_usages: Vec::new(),
                    })
                }
            }
        }
    }

    async fn run_turn_with_queued_steer(
        ending: SteerStepEnding,
        max_steps: usize,
    ) -> (TurnRunOutcome, Vec<(String, Value)>, Arc<SteerCoordinator>) {
        let dir = tempfile::tempdir().unwrap();
        let runner = TurnStepRunner::new(test_config(ProviderName::Openai, "gpt-test", max_steps));
        let mut ctx = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            ProviderName::Openai,
            "gpt-test",
        );
        let recorder = Arc::new(RecordingSink::default());
        let sink: Arc<dyn HarnessEventSink> = recorder.clone();
        let im = Arc::new(InteractionManager::new("t", Arc::clone(&sink)));
        let steer = Arc::new(SteerCoordinator::new("t", "turn", Arc::clone(&sink), None));
        let transport = Arc::new(SteerThenInterruptTransport {
            steer: Arc::clone(&steer),
            handle: runner.cancellation_handle(),
            ending,
        });
        let mut cost = SessionCostTracker::new("t", None);
        let outcome = runner
            .run_turn(
                transport,
                vec![new_user_text_message("hi")],
                &mut ctx,
                &im,
                &steer,
                &mut cost,
                None,
                sink,
            )
            .await;
        let notifications = recorder.notifications.lock().clone();
        (outcome, notifications, steer)
    }

    /// Asserts the queued steer was rejected with its originating ids before `turn/completed`,
    /// and never recorded as a user message.
    fn assert_steer_rejected(
        outcome: &TurnRunOutcome,
        notifications: &[(String, Value)],
        steer: &SteerCoordinator,
        expected_message: &str,
    ) {
        let steer_request_id = notifications
            .iter()
            .find(|(m, _)| m == "cowork/session/steerAccepted")
            .and_then(|(_, p)| p["steerRequestId"].as_str())
            .expect("steer accepted")
            .to_owned();
        let rejection_idx = notifications
            .iter()
            .position(|(m, p)| {
                m == "item/completed"
                    && p["item"]["type"] == "error"
                    && p["item"]["steerRequestId"] == json!(steer_request_id)
            })
            .expect("queued steer must be rejected with a correlated error item");
        let item = &notifications[rejection_idx].1["item"];
        assert_eq!(item["clientMessageId"], "cm-1");
        assert_eq!(item["message"], expected_message);
        assert_eq!(item["code"], "validation_failed");
        assert_eq!(item["source"], "session");
        let completed_idx = notifications
            .iter()
            .position(|(m, _)| m == "turn/completed")
            .expect("turn completed");
        assert!(
            rejection_idx < completed_idx,
            "steer rejection must precede turn/completed"
        );
        assert!(
            !notifications
                .iter()
                .any(|(_, p)| p["item"]["type"] == "userMessage"),
            "rejected steer must not be recorded as a user message"
        );
        assert!(
            !outcome.messages.iter().any(|m| m.role == MessageRole::User
                && m.content.iter().any(|b| matches!(
                    b,
                    ContentBlock::Text { text, .. } if text.contains("Also check the tests.")
                ))),
            "rejected steer must not enter history"
        );
        assert!(!steer.has_pending());
        let late = steer
            .enqueue_steer("too late".to_owned(), None)
            .expect_err("a settled turn must not admit new steers");
        assert_eq!(late.message, "Active turn no longer accepts steering.");
    }

    #[tokio::test]
    async fn queued_steer_is_rejected_when_provider_call_is_interrupted() {
        let (outcome, notifications, steer) =
            run_turn_with_queued_steer(SteerStepEnding::ProviderAbort, 4).await;
        assert_eq!(outcome.status, "interrupted");
        assert_steer_rejected(&outcome, &notifications, &steer, STEER_REJECTED_INTERRUPTED);
    }

    #[tokio::test]
    async fn queued_steer_is_rejected_when_tool_batch_is_interrupted() {
        let (outcome, notifications, steer) =
            run_turn_with_queued_steer(SteerStepEnding::ToolBatchInterrupt, 4).await;
        assert_eq!(outcome.status, "interrupted");
        assert_steer_rejected(&outcome, &notifications, &steer, STEER_REJECTED_INTERRUPTED);
    }

    #[tokio::test]
    async fn queued_steer_is_rejected_when_provider_call_fails() {
        let (outcome, notifications, steer) =
            run_turn_with_queued_steer(SteerStepEnding::ProviderFailure, 4).await;
        assert_eq!(outcome.status, "failed");
        assert_steer_rejected(&outcome, &notifications, &steer, STEER_REJECTED_TURN_ENDED);
    }

    #[tokio::test]
    async fn queued_steer_is_rejected_when_step_budget_is_exhausted() {
        let (outcome, notifications, steer) =
            run_turn_with_queued_steer(SteerStepEnding::FinalText, 1).await;
        assert_eq!(outcome.status, "completed");
        assert_steer_rejected(&outcome, &notifications, &steer, STEER_REJECTED_MAX_STEPS);
    }

    /// A persistently overloaded provider must cost the policy's `max_attempts` HTTP requests per
    /// step. Harness and transport both looping would multiply that to `max_attempts²`.
    #[tokio::test]
    async fn persistent_503_step_issues_exactly_policy_max_attempts_http_requests() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let app = {
            let hits = Arc::clone(&hits);
            axum::Router::new().route(
                "/v1/chat/completions",
                axum::routing::post(move || {
                    let hits = Arc::clone(&hits);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            [("retry-after-ms", "0")],
                            r#"{"error":{"message":"overloaded"}}"#,
                        )
                    }
                }),
            )
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let mut cfg = test_config(ProviderName::Together, "m", 1);
        cfg.base_url = Some(format!("http://{addr}/v1"));
        cfg.api_key = Some("test-key".to_owned());
        cfg.step_timeout_ms = 30_000;
        let runner = TurnStepRunner::new(cfg);
        let mut ctx = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            ProviderName::Together,
            "m",
        );
        let sink: Arc<dyn HarnessEventSink> = Arc::new(NullSink);
        let im = Arc::new(InteractionManager::new("t", Arc::clone(&sink)));
        let steer = Arc::new(SteerCoordinator::new("t", "turn", Arc::clone(&sink), None));
        let transport: Arc<dyn ProviderTransport> = Arc::new(
            cowork_providers::ChatCompletionsTransport::new(ProviderName::Together)
                .expect("together quirks"),
        );
        let mut cost = SessionCostTracker::new("t", None);
        let outcome = runner
            .run_turn(
                transport,
                vec![new_user_text_message("hi")],
                &mut ctx,
                &im,
                &steer,
                &mut cost,
                None,
                sink,
            )
            .await;
        server.abort();

        assert_eq!(outcome.status, "failed");
        let max_attempts = RequestPolicy::default().max_attempts;
        assert_eq!(
            max_attempts,
            cowork_inference::RATE_LIMIT_RETRY_DEFAULT_MAX_ATTEMPTS
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            max_attempts,
            "one retry loop per step: expected max_attempts requests, not max_attempts²"
        );
    }

    /// Sleeps `delay` per step (ignoring the budget, like a transport that never checks it) and
    /// records the budget/policy the harness handed it.
    struct BudgetProbeTransport {
        delay: Duration,
        seen: Mutex<Vec<(bool, RequestPolicy)>>,
    }

    #[async_trait]
    impl ProviderTransport for BudgetProbeTransport {
        async fn stream_step(
            &self,
            req: ProviderStepRequest,
            budget: &StepBudget,
            _on_event: &mut cowork_providers::StreamEventCallback<'_>,
        ) -> Result<cowork_providers::ProviderStepResult, cowork_inference::ProviderTransportError>
        {
            self.seen.lock().push((budget.is_unbounded(), req.policy));
            tokio::time::sleep(self.delay).await;
            let mut assistant = new_user_text_message("done");
            assistant.role = MessageRole::Assistant;
            Ok(cowork_providers::ProviderStepResult {
                assistant,
                persisted_assistant: None,
                usage: TurnUsage::default(),
                continuation: None,
                raw_events: Vec::new(),
                model_usages: Vec::new(),
            })
        }
    }

    async fn run_budget_probe(
        cfg: TurnRunConfig,
        delay: Duration,
    ) -> (String, Arc<BudgetProbeTransport>) {
        let dir = tempfile::tempdir().unwrap();
        let provider = cfg.provider;
        let runner = TurnStepRunner::new(cfg);
        let mut ctx = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            provider,
            "m",
        );
        let sink: Arc<dyn HarnessEventSink> = Arc::new(NullSink);
        let im = Arc::new(InteractionManager::new("t", Arc::clone(&sink)));
        let steer = Arc::new(SteerCoordinator::new("t", "turn", Arc::clone(&sink), None));
        let transport = Arc::new(BudgetProbeTransport {
            delay,
            seen: Mutex::new(Vec::new()),
        });
        let mut cost = SessionCostTracker::new("t", None);
        let outcome = runner
            .run_turn(
                transport.clone(),
                vec![new_user_text_message("hi")],
                &mut ctx,
                &im,
                &steer,
                &mut cost,
                None,
                sink,
            )
            .await;
        (outcome.status, transport)
    }

    #[tokio::test]
    async fn step_longer_than_timeout_ms_completes_within_step_timeout_ms() {
        let mut cfg = test_config(ProviderName::Openai, "m", 1);
        cfg.provider_options = json!({ "openai": { "timeoutMs": 50, "stepTimeoutMs": 5_000 } })
            .as_object()
            .cloned()
            .unwrap();
        let (status, transport) = run_budget_probe(cfg, Duration::from_millis(300)).await;
        assert_eq!(status, "completed");
        let seen = transport.seen.lock();
        assert!(!seen[0].0, "non-Codex steps are bounded by the step budget");
        assert_eq!(seen[0].1.timeout_ms, 50);
        assert_eq!(seen[0].1.step_timeout_ms, 5_000);
        assert_eq!(seen[0].1.max_attempts, 1, "transports run a single attempt");
    }

    #[tokio::test]
    async fn provider_step_timeout_ms_bounds_the_whole_step() {
        let mut cfg = test_config(ProviderName::Openai, "m", 1);
        cfg.provider_options = json!({ "openai": { "stepTimeoutMs": 100 } })
            .as_object()
            .cloned()
            .unwrap();
        let (status, transport) = run_budget_probe(cfg, Duration::from_secs(5)).await;
        assert_eq!(status, "failed");
        assert_eq!(transport.seen.lock()[0].1.timeout_ms, 100);
    }

    #[tokio::test]
    async fn invalid_request_policy_fails_the_turn_before_any_request() {
        let mut cfg = test_config(ProviderName::Anthropic, "m", 1);
        cfg.provider_options = json!({ "anthropic": { "timeoutMs": 0 } })
            .as_object()
            .cloned()
            .unwrap();
        let (status, transport) = run_budget_probe(cfg, Duration::ZERO).await;
        assert_eq!(status, "failed");
        assert!(transport.seen.lock().is_empty());
    }

    #[tokio::test]
    async fn codex_app_server_steps_have_no_step_deadline() {
        let mut cfg = test_config(ProviderName::CodexCli, "m", 1);
        cfg.step_timeout_ms = 100;
        let (status, transport) = run_budget_probe(cfg, Duration::from_millis(400)).await;
        assert_eq!(status, "completed");
        assert!(transport.seen.lock()[0].0, "Codex gets an unbounded budget");
    }

    #[test]
    fn unscoped_codex_file_approval_enforces_workspace_write_and_protected_roots() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let ws = root.join("ws");
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::create_dir_all(&home).unwrap();

        let mut ctx = ToolExecutionContext::new_for_tests(
            home.clone(),
            ws.clone(),
            ProviderName::CodexCli,
            "m",
        );
        // Default `new_for_tests` policy is unscoped `WorkspaceWrite`, `yolo = false`.
        assert!(
            assert_codex_approval_preserves_policy(&ctx, true, &json!({ "grantRoot": "/etc" }))
                .is_err()
        );
        assert!(
            assert_codex_approval_preserves_policy(
                &ctx,
                true,
                &json!({ "fileChanges": { "/etc/passwd": { "type": "update" } } }),
            )
            .is_err()
        );
        assert!(
            assert_codex_approval_preserves_policy(
                &ctx,
                true,
                &json!({ "path": ws.join(".git/hooks/pre-commit").to_string_lossy() }),
            )
            .is_err()
        );
        assert!(
            assert_codex_approval_preserves_policy(&ctx, true, &json!({ "reason": "edit" }))
                .is_ok()
        );

        // Under YOLO + `WorkspaceWrite`, an explicit target/root is required and stays confined.
        ctx.yolo = true;
        assert!(
            assert_codex_approval_preserves_policy(&ctx, true, &json!({ "reason": "edit" }))
                .is_err()
        );
        assert!(
            assert_codex_approval_preserves_policy(
                &ctx,
                true,
                &json!({ "path": ws.join("src/a.rs").to_string_lossy() }),
            )
            .is_ok()
        );

        // `grantRoot` must not be trimmed before validation.
        let mut scoped_ctx = ctx.clone();
        scoped_ctx.target_paths = Some(vec![ws.join("src")]);
        assert!(
            assert_codex_approval_preserves_policy(
                &scoped_ctx,
                true,
                &json!({ "grantRoot": "src " })
            )
            .is_err()
        );

        // Unscoped `DangerFullAccess` still permits ordinary external roots while blocking
        // credential roots, `cowork_home`, `.git`, and `.cowork`.
        let mut full_ctx = ctx;
        full_ctx.sandbox_policy = SandboxPolicy::DangerFullAccess {
            network: Some(true),
        };
        assert!(
            assert_codex_approval_preserves_policy(
                &full_ctx,
                true,
                &json!({ "grantRoot": "/somewhere/else" }),
            )
            .is_ok()
        );
        for blocked in [
            home.join(".ssh/authorized_keys"),
            home.join(".cowork/sessions.db"),
            ws.join(".git/config"),
            ws.join(".cowork/config.json"),
        ] {
            assert!(
                assert_codex_approval_preserves_policy(
                    &full_ctx,
                    true,
                    &json!({ "path": blocked.to_string_lossy() }),
                )
                .is_err(),
                "DangerFullAccess must still block {}",
                blocked.display()
            );
        }
    }

    #[tokio::test]
    async fn prompt_native_approval_displays_file_changes_keys_for_legacy_patch() {
        #[derive(Default)]
        struct CaptureRequests {
            requests: Mutex<Vec<(String, Value)>>,
            seen: tokio::sync::Notify,
        }
        impl HarnessEventSink for CaptureRequests {
            fn send_notification(&self, _method: &str, _params: Value) {}
            fn send_server_request(&self, request_id: &str, _method: &str, params: Value) {
                self.requests.lock().push((request_id.to_owned(), params));
                self.seen.notify_waiters();
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let ws = root.join("ws");
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::create_dir_all(&home).unwrap();

        let sink = Arc::new(CaptureRequests::default());
        let im = Arc::new(InteractionManager::new(
            "t",
            Arc::clone(&sink) as Arc<dyn HarnessEventSink>,
        ));
        let ctx = ToolExecutionContext::new_for_tests(home, ws, ProviderName::CodexCli, "m");
        let bridge = TurnStepRunner::build_codex_dynamic_tool_handler(
            ToolMap::new(),
            ctx,
            Arc::clone(&im),
            None,
        );

        let notified = sink.seen.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let params = json!({
            "fileChanges": {
                "src/b.rs": { "type": "update" },
                "src/a.rs": { "type": "add" }
            }
        });
        let call =
            tokio::spawn(
                async move { bridge.request_approval("applyPatchApproval", &params).await },
            );
        if sink.requests.lock().is_empty() {
            tokio::time::timeout(Duration::from_secs(2), notified)
                .await
                .expect("prompt emitted");
        }
        let (req_id, payload) = sink.requests.lock()[0].clone();
        im.resolve_client_response(&req_id, &json!({ "approved": false }))
            .unwrap();
        assert!(!call.await.unwrap());
        assert_eq!(payload["command"], json!("apply_patch src/a.rs, src/b.rs"));
    }

    #[test]
    fn record_late_native_steer_only_emits_when_inserted_before_assistant() {
        let mut projector = StreamEventProjector::new(
            "t",
            ProjectorCapabilities {
                tool_retry_lineage: false,
            },
        );
        let emitted = Mutex::new(Vec::<String>::new());
        let emit = |_proj: &mut StreamEventProjector, ev: &StreamEvent| {
            if let StreamEvent::UserMessage { text, .. } = ev {
                emitted.lock().push(text.clone());
            }
        };
        let entry = crate::steer::SteerEntry {
            request_id: "steer_1".to_owned(),
            text: "late".to_owned(),
            client_message_id: Some("cm-late".to_owned()),
            content: Vec::new(),
            delivered_natively: true,
        };

        let mut history = vec![new_user_text_message("hi")];
        let returned = record_late_native_steer_message(
            "turn",
            entry.clone(),
            &mut history,
            &mut projector,
            &emit,
        );
        assert_eq!(
            returned.as_ref().map(|e| e.request_id.as_str()),
            Some("steer_1")
        );
        assert_eq!(history.len(), 1);
        assert!(emitted.lock().is_empty());

        let mut assistant = new_user_text_message("done");
        assistant.role = MessageRole::Assistant;
        history.push(assistant);
        let returned =
            record_late_native_steer_message("turn", entry, &mut history, &mut projector, &emit);
        assert!(returned.is_none());
        assert_eq!(history.len(), 3);
        assert_eq!(history[1].role, MessageRole::User);
        assert_eq!(history[2].role, MessageRole::Assistant);
        assert_eq!(*emitted.lock(), vec!["late".to_owned()]);
    }

    #[tokio::test]
    async fn unsettled_native_steer_and_partial_less_failure_are_rejected_without_user_message() {
        struct FinalTextTransport;
        #[async_trait]
        impl ProviderTransport for FinalTextTransport {
            async fn stream_step(
                &self,
                _req: ProviderStepRequest,
                _budget: &StepBudget,
                _on_event: &mut cowork_providers::StreamEventCallback<'_>,
            ) -> Result<
                cowork_providers::ProviderStepResult,
                cowork_inference::ProviderTransportError,
            > {
                let mut assistant = new_user_text_message("done");
                assistant.role = MessageRole::Assistant;
                Ok(cowork_providers::ProviderStepResult {
                    assistant,
                    persisted_assistant: None,
                    usage: TurnUsage::default(),
                    continuation: None,
                    raw_events: Vec::new(),
                    model_usages: Vec::new(),
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let recorder = Arc::new(RecordingSink::default());
        let sink: Arc<dyn HarnessEventSink> = recorder.clone();
        let im = Arc::new(InteractionManager::new("t", Arc::clone(&sink)));
        let steer = Arc::new(
            SteerCoordinator::new("t", "turn", Arc::clone(&sink), None)
                .with_native_settlement_timeout_for_tests(Duration::from_millis(20)),
        );
        let resp = steer
            .enqueue_steer("Also check the tests.".to_owned(), Some("cm-1".to_owned()))
            .unwrap();
        let guard = steer.mark_native_in_flight_for_tests(resp["steerRequestId"].as_str().unwrap());

        let mut ctx = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            ProviderName::CodexCli,
            "m",
        );
        let mut cost = SessionCostTracker::new("t", None);
        let outcome = TurnStepRunner::new(test_config(ProviderName::CodexCli, "m", 4))
            .run_turn(
                Arc::new(FinalTextTransport),
                vec![new_user_text_message("hi")],
                &mut ctx,
                &im,
                &steer,
                &mut cost,
                None,
                sink,
            )
            .await;
        assert_eq!(outcome.status, "completed");
        let notifs = recorder.notifications.lock().clone();
        assert_steer_rejected(&outcome, &notifs, &steer, STEER_REJECTED_TURN_ENDED);
        drop(guard);
        assert_eq!(steer.native_in_flight_count_for_tests(), 0);

        // Late-settled native steer on a failed step with no partial assistant output must not
        // emit a ghost `UserMessage` and must be rejected with its originating ids.
        struct FailWithDeliveredSteerTransport {
            steer: Arc<SteerCoordinator>,
        }
        #[async_trait]
        impl ProviderTransport for FailWithDeliveredSteerTransport {
            async fn stream_step(
                &self,
                _req: ProviderStepRequest,
                _budget: &StepBudget,
                _on_event: &mut cowork_providers::StreamEventCallback<'_>,
            ) -> Result<
                cowork_providers::ProviderStepResult,
                cowork_inference::ProviderTransportError,
            > {
                let resp = self
                    .steer
                    .enqueue_steer("Also check the tests.".to_owned(), Some("cm-1".to_owned()))
                    .unwrap();
                self.steer
                    .mark_natively_delivered_for_tests(resp["steerRequestId"].as_str().unwrap());
                Err(cowork_inference::ProviderTransportError::protocol("boom"))
            }
        }

        let recorder2 = Arc::new(RecordingSink::default());
        let sink2: Arc<dyn HarnessEventSink> = recorder2.clone();
        let im2 = Arc::new(InteractionManager::new("t", Arc::clone(&sink2)));
        let steer2 = Arc::new(SteerCoordinator::new("t", "turn", Arc::clone(&sink2), None));
        let mut ctx2 = ToolExecutionContext::new_for_tests(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            ProviderName::Openai,
            "gpt-test",
        );
        let mut cost2 = SessionCostTracker::new("t", None);
        let outcome2 = TurnStepRunner::new(test_config(ProviderName::Openai, "gpt-test", 4))
            .run_turn(
                Arc::new(FailWithDeliveredSteerTransport {
                    steer: Arc::clone(&steer2),
                }),
                vec![new_user_text_message("hi")],
                &mut ctx2,
                &im2,
                &steer2,
                &mut cost2,
                None,
                sink2,
            )
            .await;
        assert_eq!(outcome2.status, "failed");
        assert_eq!(outcome2.messages.len(), 1);
        let notifs2 = recorder2.notifications.lock().clone();
        assert_steer_rejected(&outcome2, &notifs2, &steer2, STEER_REJECTED_TURN_ENDED);
    }

    #[test]
    fn danger_full_access_grant_root_blocks_ancestors_of_protected_roots() {
        let home_tmp = tempfile::tempdir().unwrap();
        let ws_tmp = tempfile::tempdir().unwrap();
        let home_parent = home_tmp.path().canonicalize().unwrap();
        let home = home_parent.join("home");
        let cowork_parent = home_parent.join("state");
        let cowork_home = cowork_parent.join(".cowork");
        let ws_parent = ws_tmp.path().canonicalize().unwrap();
        let ws = ws_parent.join("ws");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cowork_home).unwrap();
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::create_dir_all(ws.join(".git")).unwrap();

        let mut ctx = ToolExecutionContext::new_for_tests(
            home.clone(),
            ws.clone(),
            ProviderName::CodexCli,
            "m",
        );
        ctx.cowork_home = cowork_home.clone();
        ctx.sandbox_policy = SandboxPolicy::DangerFullAccess {
            network: Some(true),
        };
        ctx.yolo = true;

        let blocked_roots = [
            home_parent.clone(),
            home.clone(),
            cowork_parent,
            cowork_home,
            ws_parent,
            home.join(".ssh"),
            home.join(".aws"),
            home.join(".gnupg"),
            home.join(".kube"),
            home.join(".azure"),
            ws.join(".git"),
            ws.join(".cowork"),
        ];
        for root in blocked_roots {
            assert!(
                assert_codex_approval_preserves_policy(
                    &ctx,
                    true,
                    &json!({ "grantRoot": root.to_string_lossy() }),
                )
                .is_err(),
                "grantRoot {} must be blocked under DangerFullAccess",
                root.display()
            );
        }
        #[cfg(unix)]
        assert!(
            assert_codex_approval_preserves_policy(&ctx, true, &json!({ "grantRoot": "/" }))
                .is_err(),
            "grantRoot '/' must be blocked under DangerFullAccess"
        );

        // Exact workspace root without `.cowork/auth`, a subdirectory, and an unrelated external
        // root remain permitted.
        assert!(
            assert_codex_approval_preserves_policy(
                &ctx,
                true,
                &json!({ "grantRoot": ws.to_string_lossy() }),
            )
            .is_ok()
        );
        assert!(
            assert_codex_approval_preserves_policy(
                &ctx,
                true,
                &json!({ "grantRoot": ws.join("src").to_string_lossy() }),
            )
            .is_ok()
        );
        assert!(
            assert_codex_approval_preserves_policy(
                &ctx,
                true,
                &json!({ "grantRoot": "/somewhere/else" }),
            )
            .is_ok()
        );

        // Once `<workspace>/.cowork/auth` exists, granting the whole workspace root is blocked.
        std::fs::create_dir_all(ws.join(".cowork/auth")).unwrap();
        assert!(
            assert_codex_approval_preserves_policy(
                &ctx,
                true,
                &json!({ "grantRoot": ws.to_string_lossy() }),
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn mid_step_native_steer_is_rejected_on_abort_and_partial_less_failure() {
        struct MidStepNativeSteerFailTransport {
            steer: Arc<SteerCoordinator>,
            recorder: Arc<RecordingSink>,
            handle: TurnCancellationHandle,
            abort: bool,
        }
        #[async_trait]
        impl ProviderTransport for MidStepNativeSteerFailTransport {
            async fn stream_step(
                &self,
                _req: ProviderStepRequest,
                _budget: &StepBudget,
                _on_event: &mut cowork_providers::StreamEventCallback<'_>,
            ) -> Result<
                cowork_providers::ProviderStepResult,
                cowork_inference::ProviderTransportError,
            > {
                let resp = self
                    .steer
                    .enqueue_steer("Mid-step guidance".to_owned(), Some("cm-mid".to_owned()))
                    .unwrap();
                let req_id = resp["steerRequestId"].as_str().unwrap().to_owned();
                self.steer.mark_natively_delivered_for_tests(&req_id);
                // Ensure the select loop drained the entry into `delivered_steers` before returning.
                for _ in 0..32 {
                    if self.recorder.notifications.lock().iter().any(|(m, p)| {
                        m == "item/completed"
                            && p["item"]["type"] == "userMessage"
                            && p["item"]["steerRequestId"] == req_id
                    }) {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                if self.abort {
                    self.handle.interrupt("stop");
                    Err(cowork_inference::ProviderTransportError::aborted("aborted"))
                } else {
                    Err(cowork_inference::ProviderTransportError::protocol("boom"))
                }
            }
        }

        for (abort, expected_status, expected_msg) in [
            (true, "interrupted", STEER_REJECTED_INTERRUPTED),
            (false, "failed", STEER_REJECTED_TURN_ENDED),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let runner = TurnStepRunner::new(test_config(ProviderName::CodexCli, "m", 4));
            let recorder = Arc::new(RecordingSink::default());
            let sink: Arc<dyn HarnessEventSink> = recorder.clone();
            let im = Arc::new(InteractionManager::new("t", Arc::clone(&sink)));
            let steer = Arc::new(SteerCoordinator::new("t", "turn", Arc::clone(&sink), None));
            let transport = Arc::new(MidStepNativeSteerFailTransport {
                steer: Arc::clone(&steer),
                recorder: Arc::clone(&recorder),
                handle: runner.cancellation_handle(),
                abort,
            });
            let mut ctx = ToolExecutionContext::new_for_tests(
                dir.path().to_path_buf(),
                dir.path().to_path_buf(),
                ProviderName::CodexCli,
                "m",
            );
            let mut cost = SessionCostTracker::new("t", None);
            let outcome = runner
                .run_turn(
                    transport,
                    vec![new_user_text_message("hi")],
                    &mut ctx,
                    &im,
                    &steer,
                    &mut cost,
                    None,
                    sink,
                )
                .await;
            assert_eq!(outcome.status, expected_status);
            assert_eq!(
                outcome.messages.len(),
                1,
                "unrecorded steer must stay out of history"
            );
            assert!(!steer.has_pending());
            let notifs = recorder.notifications.lock().clone();
            let req_id = notifs
                .iter()
                .find(|(m, _)| m == "cowork/session/steerAccepted")
                .and_then(|(_, p)| p["steerRequestId"].as_str())
                .expect("steer accepted")
                .to_owned();
            let err_idx = notifs
                .iter()
                .position(|(m, p)| {
                    m == "item/completed"
                        && p["item"]["type"] == "error"
                        && p["item"]["steerRequestId"] == req_id
                })
                .expect("mid-step delivered steer must be rejected with a correlated error");
            assert_eq!(notifs[err_idx].1["item"]["clientMessageId"], "cm-mid");
            assert_eq!(notifs[err_idx].1["item"]["message"], expected_msg);
            assert_eq!(notifs[err_idx].1["item"]["code"], "validation_failed");
            let completed_idx = notifs
                .iter()
                .position(|(m, _)| m == "turn/completed")
                .expect("turn completed");
            assert!(err_idx < completed_idx);
        }
    }
}
