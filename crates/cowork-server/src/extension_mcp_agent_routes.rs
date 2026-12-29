use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use cowork_config::sync::Mutex;
use cowork_config::{
    AgentConfig, ChildModelRoutingMode, ProviderName, ToolCallingConfig, ToolCallingStrategy,
    canonicalize_sync, get_ai_coworker_paths, normalize_child_routing_config,
    read_connection_store, reconcile_reasoning_provider_options,
};
use cowork_harness::agents::ChildTurnReservation;
use cowork_harness::agents::profiles::AgentProfileUpsertInput;
use cowork_harness::extensions::types::MarketplaceSourceInput;
use cowork_harness::{
    AgentControl, AgentControlConfig, AgentProfileScope, AgentProfilesStore, AgentSpawnRequest,
    ChildTurnError, ChildTurnExecutor, ChildTurnInput, ChildTurnResult, ExtensionManager,
    HarnessEventSink, InteractionManager, PromptTemplateContext, SkillMutationBus,
    SteerCoordinator, SystemPromptBuildOptions, TurnRunConfig, TurnStepRunner,
    assistant_content_text, build_layered_system_prompt,
};
use cowork_inference::{BudgetThresholds, MessageRole, SessionCostTracker};
use cowork_mcp::{
    HydratedMcpServer, McpAuthMode, McpConfigSource, McpOAuthChallengeResult, McpServerAuthConfig,
    McpServerConfig, complete_mcp_oauth_callback, delete_mcp_server, read_mcp_servers_snapshot,
    resolve_target_mcp_server, set_mcp_server_api_key, set_mcp_server_enabled,
    start_mcp_oauth_authorization_with_opener, upsert_mcp_server, validate_mcp_server_with_env,
    wait_and_complete_auto_mcp_oauth,
};
use cowork_protocol::{
    JsonRpcLiteError, JsonRpcLiteNotification, JsonRpcLiteOutbound, error_codes,
};
use cowork_providers::bedrock::resolve_bedrock_auth_config;
use cowork_providers::chat_completions::lmstudio::{
    LmStudioControlClient, LmStudioOptions, resolve_lmstudio_options,
};
use cowork_providers::{resolve_provider_api_key, resolve_provider_bedrock_auth};
use cowork_sandbox::{
    ResolveSandboxPolicyInput, SandboxPolicy, resolve_sandbox_policy, scratch_roots,
};
use cowork_storage::SessionKind;
use cowork_tools::{ApprovalHandler, ToolExecutionContext, discover_skills_for_config};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::jsonrpc_turn::{
    ActiveTurnControl, build_memory_prompt_section, new_canonical_message, new_text_block,
    parse_stored_canonical_messages, select_provider_transport,
};
use crate::registry::{
    LiveSession, ServerRuntimeState, map_remove_if, overlay_session_provider_options,
};

/// Points a turn's tool env (`HOME`, `COWORK_HOME_OVERRIDE`) at the user home. Both name the
/// home, not the Cowork dir: consumers such as `windows_sandbox_home` and `resolve_home_dir`
/// append `.cowork` themselves, so passing `~/.cowork` would resolve `~/.cowork/.cowork`.
pub(crate) fn insert_tool_home_env(env: &mut HashMap<String, String>, homedir: &Path) {
    let home = homedir.to_string_lossy().into_owned();
    env.insert("HOME".to_owned(), home.clone());
    env.insert(cowork_config::COWORK_HOME_OVERRIDE_ENV.to_owned(), home);
}

/// LM Studio model preparation before inference (TS `prepareLmStudioModelMetadataForInference`):
/// a loaded model whose context length differs from the requested `contextLength` is reloaded
/// when `reloadOnContextMismatch` is set, and an unloaded one is loaded when `autoLoad` is on.
/// The error fails the turn, as it did in TS.
pub(crate) async fn prepare_lmstudio_model_for_turn(
    options: &LmStudioOptions,
    model_id: &str,
) -> Result<(), String> {
    LmStudioControlClient::new(options.clone())
        .prepare_model_for_inference(model_id)
        .await
        .map(|_| ())
        .map_err(|err| err.message)
}

struct ChildActiveTurnGuard {
    runtime: Arc<ServerRuntimeState>,
    agent_id: String,
    turn_id: String,
}

impl Drop for ChildActiveTurnGuard {
    fn drop(&mut self) {
        drop(map_remove_if(
            &self.runtime.active_turns,
            &self.agent_id,
            |_, ctrl| ctrl.turn_id == self.turn_id,
        ));
        self.runtime.turn_settled_notify.notify_waiters();
    }
}

/// A child's endpoint override. The parent's top-level `baseUrl` belongs to the parent's provider,
/// so a child routed to another provider only honors its own provider section (or env), as the
/// root turn path does (`provider_base_url_override`); otherwise the child provider's API key
/// would be sent to the parent provider's endpoint.
fn child_provider_base_url(
    provider: ProviderName,
    parent_provider: ProviderName,
    provider_opts: &Map<String, Value>,
    env: &HashMap<String, String>,
) -> Option<String> {
    cowork_providers::provider_base_url_override(
        provider,
        provider_opts,
        env,
        provider == parent_provider,
    )
}

const CHILD_MAX_TURN_STEPS: usize = 60;
const CHILD_STEP_TIMEOUT_MS: u64 = 180_000;

struct NoopChildEventSink;

impl HarnessEventSink for NoopChildEventSink {
    fn send_notification(&self, _method: &str, _params: Value) {}
    fn send_server_request(&self, _request_id: &str, _method: &str, _params: Value) {}
}

struct ServerChildTurnExecutor {
    runtime: Weak<ServerRuntimeState>,
}

/// A parent-driven child run's hold on the child thread's `busy` reservation, the one a direct
/// `turn/start` on the child checks and takes. Released on drop.
struct ChildThreadReservation {
    runtime: Weak<ServerRuntimeState>,
    live: Arc<Mutex<LiveSession>>,
}

impl Drop for ChildThreadReservation {
    fn drop(&mut self) {
        {
            let mut live = self.live.lock();
            live.busy = false;
            if live.subscribers.is_empty() {
                live.idle_since = Some(std::time::Instant::now());
            }
        }
        if let Some(runtime) = self.runtime.upgrade() {
            runtime.turn_settled_notify.notify_waiters();
        }
    }
}

impl ServerRuntimeState {
    /// Takes a child thread's turn reservation for a parent-driven run: the live session's
    /// `busy` flag, hydrated from `sessions.db` if needed, so a direct `turn/start` (which checks
    /// and sets the same flag) and the parent's executor exclude each other. A child with no
    /// stored row has nothing a direct turn could start on.
    pub(crate) fn reserve_child_thread(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<ChildTurnReservation, String> {
        loop {
            let Some(live_arc) = self.load_thread(agent_id) else {
                return Ok(ChildTurnReservation::default());
            };
            {
                let mut live = live_arc.lock();
                if live.busy || self.active_turns.read().contains_key(agent_id) {
                    return Err(format!(
                        "Child agent '{agent_id}' is already running a turn; wait for it to finish."
                    ));
                }
                live.busy = true;
                live.idle_since = None;
            }
            let reservation = ChildThreadReservation {
                runtime: Arc::downgrade(self),
                live: Arc::clone(&live_arc),
            };
            // Idle eviction removes only non-busy sessions, atomically; if this instance was
            // evicted before `busy` was set, a later hydration would not see it, so retry.
            if self
                .get_live_thread(agent_id)
                .is_some_and(|current| Arc::ptr_eq(&current, &live_arc))
            {
                return Ok(ChildTurnReservation::new(reservation));
            }
        }
    }
}

#[async_trait]
impl ChildTurnExecutor for ServerChildTurnExecutor {
    fn reserve_child_turn(&self, agent_id: &str) -> Result<ChildTurnReservation, String> {
        self.runtime
            .upgrade()
            .ok_or_else(|| "Server runtime has shut down.".to_owned())?
            .reserve_child_thread(agent_id)
    }

    async fn run_child_turn(
        &self,
        input: ChildTurnInput,
    ) -> Result<ChildTurnResult, ChildTurnError> {
        let runtime = self
            .runtime
            .upgrade()
            .ok_or_else(|| ChildTurnError::from("Server runtime has shut down."))?;

        let (
            live_parent_cwd,
            live_parent_provider,
            parent_provider_opts,
            parent_enable_mcp,
            parent_yolo_override,
        ) = match runtime.get_live_thread(&input.parent_session_id) {
            Some(l) => {
                let guard = l.lock();
                (
                    Some(PathBuf::from(guard.cwd.clone())),
                    Some(guard.provider),
                    // SECURITY BOUNDARY: endpoint overrides are stripped here.
                    guard.provider_options_override(),
                    Some(guard.enable_mcp),
                    guard.config_overrides.get("yolo").and_then(Value::as_bool),
                )
            }
            None => (None, None, None, None, None),
        };
        let effective_yolo = parent_yolo_override.unwrap_or(runtime.yolo);

        let parent_record = if live_parent_cwd.is_none() {
            runtime
                .session_db
                .get_session_record(&input.parent_session_id)
                .ok()
                .flatten()
        } else {
            None
        };
        let parent_cwd = live_parent_cwd
            .or_else(|| {
                parent_record
                    .as_ref()
                    .map(|r| PathBuf::from(&r.working_directory))
            })
            .unwrap_or_else(|| runtime.working_directory.clone());
        let canonical_cwd = canonicalize_sync(&parent_cwd);
        let mut agent_cfg = runtime
            .load_workspace_config(&canonical_cwd)
            .map_err(|e| e.to_string())?;
        // Children inherit the parent's stored dirs (`modelRouter.ts` `...parentConfig`).
        let (parent_output_dir, parent_uploads_dir) =
            runtime.session_io_dirs(&input.parent_session_id);
        crate::jsonrpc_turn::apply_session_io_dirs(
            &mut agent_cfg,
            parent_output_dir.as_deref(),
            parent_uploads_dir.as_deref(),
        );
        let (output_dir, uploads_dir) =
            crate::jsonrpc_turn::workspace_io_dirs(Some(&agent_cfg), &canonical_cwd);
        // The provider the parent's options were written for: the parent session's, or the
        // workspace default when the parent is unknown.
        let parent_provider = live_parent_provider
            .or_else(|| parent_record.as_ref().map(|r| r.provider))
            .unwrap_or(agent_cfg.provider);
        agent_cfg.provider = input.provider;
        agent_cfg.model = input.model_id.clone();
        // The child's complete sandbox (the parent's effective sandbox narrowed for its role and
        // scope); mode, network and backend requirement all replace the workspace defaults.
        agent_cfg.sandbox = input.sandbox.clone();
        if let Some(en) = parent_enable_mcp {
            agent_cfg.enable_mcp = en;
        }

        let mut merged_provider_opts = agent_cfg.provider_options.clone().unwrap_or_default();
        if let Some(over) = parent_provider_opts {
            overlay_session_provider_options(&mut merged_provider_opts, over);
        }
        let child_model_defaults =
            runtime.model_provider_option_defaults(input.provider, &input.model_id);
        // `applyReasoningEffort` (`src/server/agents/modelRouter.ts`): the child model's own
        // defaults fill keys the parent's section leaves unset, then the routed effort (requested,
        // the child model's default, or the parent's current effort for an unchanged child)
        // replaces `reasoningEffort` for OpenAI-compatible providers only.
        if !child_model_defaults.is_empty() {
            let provider_key = input.provider.as_str().to_owned();
            let mut section = child_model_defaults.clone();
            if let Some(Value::Object(parent_section)) = merged_provider_opts.get(&provider_key) {
                for (k, v) in parent_section {
                    section.insert(k.clone(), v.clone());
                }
            }
            merged_provider_opts.insert(provider_key, Value::Object(section));
        }
        if let Some(ref effort) = input.reasoning_effort {
            let sub = merged_provider_opts
                .entry(input.provider.as_str().to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(sub_map) = sub.as_object_mut() {
                match input.provider {
                    ProviderName::Google => {
                        let tc = sub_map
                            .entry("thinkingConfig".to_owned())
                            .or_insert_with(|| Value::Object(Map::new()));
                        if let Some(tc_map) = tc.as_object_mut() {
                            if effort.eq_ignore_ascii_case("dynamic") {
                                tc_map.remove("thinkingLevel");
                            } else {
                                tc_map.insert(
                                    "thinkingLevel".to_owned(),
                                    Value::String(effort.clone()),
                                );
                            }
                        }
                    }
                    ProviderName::Anthropic => {
                        sub_map.insert("effort".to_owned(), Value::String(effort.clone()));
                    }
                    ProviderName::Openai
                    | ProviderName::CodexCli
                    | ProviderName::ClaudeSdk
                    | ProviderName::AntigravityAcp
                    | ProviderName::Bedrock
                    | ProviderName::Lmstudio
                    | ProviderName::Fireworks
                    | ProviderName::Firepass
                    | ProviderName::Together
                    | ProviderName::OpencodeGo
                    | ProviderName::OpencodeZen => {
                        sub_map.insert("reasoningEffort".to_owned(), Value::String(effort.clone()));
                    }
                    _ => {}
                }
            }
        }
        // The merged options are the parent's (workspace + session override), so routing a
        // reasoning parent to a non-reasoning child (e.g. a registered `gpt-4o`) would keep its
        // `reasoningEffort`/`reasoningSummary`/`textVerbosity` and the child's first request
        // would carry a payload the model rejects. Reconcile against the child model's own
        // defaults, as the root turn path does (`routeAgentConfig` →
        // `reconcileReasoningProviderOptions` in `src/server/agents/modelRouter.ts`).
        merged_provider_opts = reconcile_reasoning_provider_options(
            &merged_provider_opts,
            input.provider,
            &child_model_defaults,
        )
        .unwrap_or_default();

        let paths = get_ai_coworker_paths(Some(&runtime.homedir), &runtime.env);
        merged_provider_opts.insert(
            "coworkHome".to_owned(),
            Value::String(paths.root_dir.to_string_lossy().into_owned()),
        );
        merged_provider_opts.insert(
            "cwd".to_owned(),
            Value::String(canonical_cwd.to_string_lossy().into_owned()),
        );
        agent_cfg.provider_options = Some(merged_provider_opts.clone());

        let conn_store = read_connection_store(&paths).await.ok();
        let api_key = resolve_provider_api_key(input.provider, conn_store.as_ref(), &runtime.env);
        let bedrock_auth = resolve_provider_bedrock_auth(
            input.provider,
            &runtime.homedir,
            &runtime.env,
            conn_store.as_ref(),
            Some(&merged_provider_opts),
        );

        let mut lmstudio_prepare = None;
        let base_url = match input.provider {
            ProviderName::Lmstudio => {
                let lms = resolve_lmstudio_options(
                    &runtime.env,
                    Some(&merged_provider_opts),
                    api_key.as_deref(),
                );
                let url = lms.inference_base_url.clone();
                lmstudio_prepare = Some(lms);
                Some(url)
            }
            other => {
                child_provider_base_url(other, parent_provider, &merged_provider_opts, &runtime.env)
            }
        };

        let all_discovered_skills = discover_skills_for_config(&agent_cfg);
        let read_roots = crate::jsonrpc_turn::tool_read_roots(
            &runtime.built_in_dir,
            &paths.root_dir,
            &runtime.homedir,
            &all_discovered_skills,
        );
        let mut available_skills = all_discovered_skills;
        if let Some(allow_skills) = &input.allowed_skill_names {
            available_skills.retain(|name, _| allow_skills.contains(name));
        }

        let sqlite_mem = runtime.memory_store_for_workspace(&canonical_cwd);
        let adv_mem = runtime.advanced_memory_store_for_workspace(&canonical_cwd);
        let memory_section = agent_cfg
            .enable_memory
            .then(|| build_memory_prompt_section(&sqlite_mem, &adv_mem, agent_cfg.advanced_memory))
            .flatten();

        let target_path_strings = input.target_paths.as_ref().map(|paths| {
            paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        });
        let sandbox_policy = resolve_sandbox_policy(&ResolveSandboxPolicyInput {
            config: Some(agent_cfg.sandbox.clone()),
            working_directory: canonical_cwd.clone(),
            project_root: Some(canonical_cwd.clone()),
            output_directory: Some(output_dir.clone()),
            uploads_directory: Some(uploads_dir.clone()),
            tool_runtime_writable_roots: scratch_roots(None),
            target_paths: target_path_strings,
            read_only_role: input.read_only_role,
            yolo: effective_yolo,
            platform: None,
        });
        let (sandbox_mode_label, network_enabled) = match &sandbox_policy {
            SandboxPolicy::DangerFullAccess { network } => {
                ("danger-full-access".to_owned(), network.unwrap_or(true))
            }
            SandboxPolicy::ReadOnly { network } => ("read-only".to_owned(), *network),
            SandboxPolicy::NoProjectWrite { network, .. } => {
                ("no-project-write".to_owned(), *network)
            }
            SandboxPolicy::WorkspaceWrite { network, .. } => {
                ("workspace-write".to_owned(), *network)
            }
        };

        agent_cfg.tool_calling = input.tool_calling;
        let ToolCallingConfig {
            code_mode: code_mode_enabled,
            deferred_tool_search,
            strategy: tool_calling_strategy,
        } = agent_cfg.tool_calling;
        let overflow_threshold = agent_cfg.tool_output_overflow_chars.map(|n| n as usize);

        if tool_calling_strategy == ToolCallingStrategy::Auto
            && (deferred_tool_search || code_mode_enabled)
            && matches!(
                input.provider,
                ProviderName::Openai | ProviderName::Anthropic
            )
            && !cowork_providers::has_cached_endpoint_check(
                input.provider,
                base_url.as_deref(),
                &input.model_id,
            )
        {
            let _ = cowork_providers::check_endpoint_capabilities(
                input.provider,
                base_url.as_deref(),
                &input.model_id,
                api_key.as_deref(),
                None,
                false,
            )
            .await;
        }
        let endpoint_caps = cowork_providers::resolve_endpoint_tool_capabilities(
            input.provider,
            base_url.as_deref(),
            &input.model_id,
            tool_calling_strategy,
        );

        let mention_context = Arc::new(crate::jsonrpc_turn::TurnMentionContext {
            skills: available_skills.clone(),
        });
        let prompts_dir = runtime.built_in_dir.join("prompts");
        let mut child_template_ctx = PromptTemplateContext::from_config(&agent_cfg);
        child_template_ctx.native_tool_search_enabled =
            deferred_tool_search && endpoint_caps.native_tool_search.is_some();
        child_template_ctx.native_code_execution_enabled =
            code_mode_enabled && endpoint_caps.native_programmatic_tool_calling.is_some();
        let system_prompt = build_layered_system_prompt(&SystemPromptBuildOptions {
            prompts_dir: prompts_dir.is_dir().then_some(prompts_dir),
            prompt_template: Some(input.role_prompt.clone()),
            working_directory: canonical_cwd.clone(),
            output_directory: output_dir.clone(),
            uploads_directory: uploads_dir.clone(),
            cowork_home: paths.root_dir.clone(),
            provider: input.provider,
            model: input.model_id.clone(),
            sandbox_mode_label,
            network_enabled,
            available_skills,
            memory_section,
            workspace_context: None,
            harness_context: input.harness_context.clone(),
            task_context_section: None,
            referenced_plugins: Vec::new(),
            deferred_tool_search_enabled: deferred_tool_search,
            code_mode_enabled,
            runtime_summary: runtime.current_runtime_summary(),
            template_context: child_template_ctx,
        });

        let turn_id = Uuid::new_v4().to_string();
        let runner = TurnStepRunner::new(TurnRunConfig {
            thread_id: input.agent_id.clone(),
            turn_id: turn_id.clone(),
            provider: input.provider,
            model_id: input.model_id.clone(),
            base_url,
            api_key,
            extra_headers: HashMap::new(),
            system_prompt,
            provider_options: merged_provider_opts.clone(),
            deferred_tool_search,
            max_steps: CHILD_MAX_TURN_STEPS,
            step_timeout_ms: CHILD_STEP_TIMEOUT_MS,
            overflow_threshold_chars: overflow_threshold,
            tool_retry_lineage: false,
            initial_user_message: Some((input.prompt.clone(), None)),
            model_max_retries: agent_cfg
                .model_settings
                .as_ref()
                .and_then(|m| m.max_retries),
        })
        .with_tool_calling(agent_cfg.tool_calling.clone());

        let cancel_handle = runner.cancellation_handle();
        let (done_tx, done_rx) = oneshot::channel::<()>();
        let cancel_tok = input.cancel_token.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = cancel_tok.cancelled() => {
                    cancel_handle.interrupt("Child agent turn interrupted");
                }
                _ = done_rx => {}
            }
        });

        let noop_sink: Arc<dyn HarnessEventSink> = Arc::new(NoopChildEventSink);
        let child_im = Arc::new(InteractionManager::new(
            &input.agent_id,
            Arc::clone(&noop_sink),
        ));
        let child_steer = Arc::new(SteerCoordinator::new(
            &input.agent_id,
            &turn_id,
            Arc::clone(&noop_sink),
            None,
        ));
        // `AgentControl` holds the child's thread reservation (`reserve_child_turn`) for this
        // run, so no direct turn can own the slot; never replace one that somehow does.
        {
            let mut active_turns = runtime.active_turns.write();
            match active_turns.entry(input.agent_id.clone()) {
                std::collections::hash_map::Entry::Occupied(_) => {
                    return Err(ChildTurnError::from(format!(
                        "Child agent '{}' is already running a turn.",
                        input.agent_id
                    )));
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(ActiveTurnControl {
                        turn_id: turn_id.clone(),
                        cancel: runner.cancellation_handle(),
                        steer: Arc::clone(&child_steer),
                        interactions: Arc::clone(&child_im),
                        mention_context,
                    });
                }
            }
        }
        let _active_turn_guard = ChildActiveTurnGuard {
            runtime: Arc::clone(&runtime),
            agent_id: input.agent_id.clone(),
            turn_id: turn_id.clone(),
        };

        let require_file_approval = merged_provider_opts
            .get("requireFileChangeApproval")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && !effective_yolo;
        let parent_approval: Option<Arc<dyn ApprovalHandler>> = if effective_yolo {
            None
        } else {
            runtime
                .ensure_thread_interaction_manager(
                    &input.parent_session_id,
                    effective_yolo,
                    require_file_approval,
                )
                .map(|im| im as Arc<dyn ApprovalHandler>)
        };

        let mut tool_env = runtime.effective_tool_env();
        insert_tool_home_env(&mut tool_env, &runtime.homedir);

        let rt_for_child_lock = Arc::clone(&runtime);
        let parent_sid_for_lock = input.parent_session_id.clone();
        let child_aid_for_lock = input.agent_id.clone();
        let child_before_tool: cowork_tools::BeforeToolInvocationHook =
            Arc::new(move |tool_name: &str| {
                if let Some(lock) = rt_for_child_lock
                    .get_session_task_lock(&child_aid_for_lock)
                    .or_else(|| rt_for_child_lock.get_session_task_lock(&parent_sid_for_lock))
                {
                    return Err(crate::task_routes::format_tool_task_lock_error(
                        tool_name, &lock,
                    ));
                }
                Ok(())
            });

        let bundled_skills_dir = runtime.built_in_dir.join("skills");
        let mut tool_ctx = ToolExecutionContext {
            session_id: input.agent_id.clone(),
            session_kind: SessionKind::Agent,
            homedir: runtime.homedir.clone(),
            cowork_home: paths.root_dir.clone(),
            working_directory: canonical_cwd,
            output_directory: output_dir,
            uploads_directory: uploads_dir,
            lock_root: paths.root_dir.join("locks").join("files"),
            env: tool_env,
            provider: input.provider,
            model: input.model_id.clone(),
            provider_options: merged_provider_opts,
            sandbox_config: agent_cfg.sandbox.clone(),
            sandbox_policy,
            read_roots,
            yolo: effective_yolo,
            read_only_role: input.read_only_role,
            target_paths: input.target_paths,
            advanced_memory: agent_cfg.advanced_memory,
            bundled_skills_dir: bundled_skills_dir.is_dir().then_some(bundled_skills_dir),
            built_in_dir: Some(runtime.built_in_dir.clone()),
            approval_handler: parent_approval,
            thread_control: None,
            agent_control: None,
            task_bridge: None,
            cost_tracker_bridge: None,
            on_workflow_progress: None,
            on_code_mode_call: None,
            in_task_context: false,
            stop_after_step: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            before_tool_invocation: Some(child_before_tool),
            agent_config: Some(Arc::new(agent_cfg)),
            mcp_tool_cache: Some(Arc::clone(&runtime.mcp_tool_cache)),
            can_ask_user: false,
            allowed_builtin_tools: Some(input.allowed_builtin_tools),
            allowed_mcp_servers: input.allowed_mcp_servers,
            allowed_skill_names: input.allowed_skill_names,
            session_db: Some(Arc::clone(&runtime.session_db)),
            memory_store: Some(Arc::new(sqlite_mem)),
            advanced_memory_store: Some(Arc::new(adv_mem)),
            on_todos_updated: None,
            cancel_rx: None,
            dns_override_for_tests: None,
            mcp_sampler: None,
            html_preview_bridge: Some(
                Arc::new(crate::html_preview::ServerHtmlPreviewBridge::new()),
            ),
        };

        // Install cancellation before the Codex bridge clones `tool_ctx`, so Stop reaches
        // nested tools run through the dynamic-tool bridge.
        runner.install_cancellation(&mut tool_ctx);
        if let Some(lms) = &lmstudio_prepare {
            prepare_lmstudio_model_for_turn(lms, &input.model_id).await?;
        }
        let transport = select_provider_transport(
            input.provider,
            bedrock_auth,
            &runtime.homedir,
            &runtime.env,
            Some((
                &tool_ctx,
                &child_im,
                &child_steer,
                overflow_threshold,
                Some(runner.codex_bridge_catalog()),
            )),
            Some(&runtime.built_in_dir),
        )?;

        let mut history = input.initial_messages;
        history.push(new_canonical_message(
            MessageRole::User,
            vec![new_text_block(&input.prompt)],
        ));

        let mut cost_tracker = SessionCostTracker::new(
            &input.agent_id,
            Some(BudgetThresholds {
                warn_at_usd: None,
                stop_at_usd: None,
            }),
        );

        let outcome = runner
            .run_turn(
                transport,
                history,
                &mut tool_ctx,
                &child_im,
                &child_steer,
                &mut cost_tracker,
                None,
                noop_sink,
            )
            .await;
        let _ = done_tx.send(());

        let failure = match outcome.status.as_str() {
            "interrupted" => Some("Child agent turn interrupted."),
            "failed" => Some("Child agent turn failed."),
            _ => None,
        };
        if let Some(message) = failure {
            // Hand back the partial history (request, completed steps, tool results) and usage:
            // those steps' side effects already happened, so the child must not lose them.
            return Err(ChildTurnError::with_partial(
                message,
                ChildTurnResult {
                    messages: outcome.messages,
                    latest_assistant_text: None,
                    usage: outcome.usage,
                },
            ));
        }

        let latest_assistant_text = outcome.last_assistant_text.or_else(|| {
            outcome
                .messages
                .iter()
                .rev()
                .find(|m| m.role == MessageRole::Assistant)
                .and_then(|m| assistant_content_text(&m.content))
        });

        Ok(ChildTurnResult {
            messages: outcome.messages,
            latest_assistant_text,
            usage: outcome.usage,
        })
    }
}

impl ServerRuntimeState {
    pub fn extension_manager(&self) -> ExtensionManager {
        let mut env = self.effective_tool_env();
        env.insert(
            "HOME".to_owned(),
            self.homedir.to_string_lossy().into_owned(),
        );
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        env.insert(
            "COWORK_HOME_OVERRIDE".to_owned(),
            paths.root_dir.to_string_lossy().into_owned(),
        );
        ExtensionManager::new(env)
    }

    pub fn ensure_skill_mutation_bus(self: &Arc<Self>) -> Option<Arc<SkillMutationBus>> {
        {
            let guard = self.skill_mutation_bus.lock();
            if let Some(ref existing) = *guard {
                return Some(Arc::clone(existing));
            }
        }
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        let weak_rt = Arc::downgrade(self);
        let tokio_handle = tokio::runtime::Handle::try_current().ok();

        let bus = SkillMutationBus::start(&paths.root_dir, &[], move |_rev| {
            let Some(rt) = weak_rt.upgrade() else {
                return;
            };
            let Some(ref handle) = tokio_handle else {
                return;
            };
            let ticket = rt.skill_watcher_seq.fetch_add(1, Ordering::SeqCst) + 1;
            handle.spawn(async move {
                tokio::time::sleep(Duration::from_millis(35)).await;
                if rt.skill_watcher_seq.load(Ordering::SeqCst) != ticket {
                    return;
                }
                rt.broadcast_all_workspace_control_refreshes().await;
            });
        })
        .ok()?;

        bus.watch_workspace(&self.working_directory);
        let mut guard = self.skill_mutation_bus.lock();
        if let Some(ref existing) = *guard {
            bus.stop();
            return Some(Arc::clone(existing));
        }
        *guard = Some(Arc::clone(&bus));
        Some(bus)
    }

    pub(crate) fn subscribe_workspace_control(self: &Arc<Self>, connection_id: &str, cwd: &Path) {
        if !self.add_workspace_subscriber(connection_id, &cwd.to_string_lossy()) {
            return;
        }
        if let Some(bus) = self.ensure_skill_mutation_bus() {
            bus.watch_workspace(cwd);
        }
    }

    pub(crate) fn subscribe_workspace_control_bg(
        self: &Arc<Self>,
        connection_id: &str,
        cwd: &Path,
    ) {
        if !self.add_workspace_subscriber(connection_id, &cwd.to_string_lossy()) {
            return;
        }
        if let Some(ref existing) = *self.skill_mutation_bus.lock() {
            let bus = Arc::clone(existing);
            let cwd_owned = cwd.to_path_buf();
            tokio::task::spawn_blocking(move || {
                bus.watch_workspace(&cwd_owned);
            });
            return;
        }
        let rt = Arc::clone(self);
        let cwd_owned = cwd.to_path_buf();
        let tokio_handle = tokio::runtime::Handle::try_current().ok();
        tokio::task::spawn_blocking(move || {
            let _guard = tokio_handle.as_ref().map(|h| h.enter());
            if let Some(bus) = rt.ensure_skill_mutation_bus() {
                bus.watch_workspace(&cwd_owned);
            }
        });
    }

    pub(crate) fn workspace_mutation_block_reason(&self, cwd: &Path) -> Option<String> {
        let cwd_str = cwd.to_string_lossy();
        let snapshot: Vec<(String, Arc<Mutex<LiveSession>>)> = self
            .sessions
            .read()
            .iter()
            .map(|(k, v)| (k.clone(), Arc::clone(v)))
            .collect();
        for (id, live_arc) in snapshot {
            let (is_cwd, busy) = {
                let live = live_arc.lock();
                (live.cwd == cwd_str, live.busy)
            };
            if !is_cwd {
                continue;
            }
            if busy || self.active_turns.read().contains_key(&id) {
                return Some(
                    "Skills and plugins cannot be modified while a turn is active in this workspace."
                        .to_owned(),
                );
            }
            let ctrl = self.agent_controls.read().get(&id).cloned();
            if let Some(ctrl) = ctrl
                && ctrl.list(false).iter().any(|a| a.busy)
            {
                return Some(
                    "Skills and plugins cannot be modified while a child agent is running in this workspace."
                        .to_owned(),
                );
            }
        }
        None
    }

    fn broadcast_workspace_notification(&self, cwd: &Path, outbound: &JsonRpcLiteOutbound) {
        // Queue overflow disconnects the recipient and sweeps the subscription map.
        // Release the map read guard before sending, and serialize the frame once.
        let recipients: Vec<String> = self
            .workspace_subscribers
            .read()
            .get(cwd.to_string_lossy().as_ref())
            .map(|subs| {
                subs.iter()
                    .filter(|cid| self.is_workspace_control_events_allowed(cid))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if !recipients.is_empty()
            && let Ok(payload) = serde_json::to_value(outbound)
        {
            self.broadcast_value_to_connections(&recipients, &payload);
        }
    }

    pub(crate) fn broadcast_control_event(&self, cwd: &Path, event: &Value) {
        let outbound = JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
            method: "cowork/control/event".to_owned(),
            params: Some(event.clone()),
        });
        self.broadcast_workspace_notification(cwd, &outbound);
    }

    pub async fn broadcast_workspace_control_refresh(self: &Arc<Self>, cwd: &Path) {
        let Ok(cfg) = self.load_workspace_config(cwd) else {
            return;
        };
        let session_id = self.get_or_create_workspace_state_id(cwd);
        let ext = self.extension_manager();

        let skills = ext.list_effective_skills(&cfg);
        self.broadcast_control_event(
            cwd,
            &json!({
                "type": "skills_list",
                "sessionId": session_id,
                "skills": skills,
            }),
        );

        if let Ok((catalog, partial)) = ext.read_skills_catalog_with_meta(&cfg).await {
            let reason = self.workspace_mutation_block_reason(cwd);
            let mut evt = json!({
                "type": "skills_catalog",
                "sessionId": session_id,
                "catalog": catalog,
                "mutationBlocked": reason.is_some(),
            });
            if partial {
                evt["availableSkillsPartial"] = Value::Bool(true);
            }
            if let Some(r) = reason {
                evt["mutationBlockedReason"] = Value::String(r);
            }
            self.broadcast_control_event(cwd, &evt);
        }

        if let Ok((pcat, partial)) = ext.read_plugins_catalog_with_meta(&cfg).await {
            let mut evt = json!({
                "type": "plugins_catalog",
                "sessionId": session_id,
                "catalog": pcat,
            });
            if partial {
                evt["availablePluginsPartial"] = Value::Bool(true);
            }
            self.broadcast_control_event(cwd, &evt);
        }

        if let Ok(mcp_snap) = read_mcp_servers_snapshot(&cfg) {
            self.broadcast_control_event(
                cwd,
                &build_mcp_servers_event(&session_id, mcp_snap, cfg.trust_workspace_mcp),
            );
        }

        let store = AgentProfilesStore::new(&cfg.user_cowork_dir, &cfg.working_directory);
        let ap_cat = store.read_catalog();
        self.broadcast_control_event(
            cwd,
            &json!({
                "type": "agent_profiles_catalog",
                "sessionId": session_id,
                "catalog": ap_cat,
                "cwd": cwd.to_string_lossy(),
            }),
        );
    }

    pub async fn broadcast_all_workspace_control_refreshes(self: &Arc<Self>) {
        let cwds: Vec<PathBuf> = self
            .workspace_subscribers
            .read()
            .iter()
            .filter(|(_, subs)| !subs.is_empty())
            .map(|(k, _)| PathBuf::from(k))
            .collect();
        for cwd in cwds {
            self.broadcast_workspace_control_refresh(&cwd).await;
        }
    }

    pub(crate) async fn connected_providers_set(
        &self,
        primary: ProviderName,
    ) -> BTreeSet<ProviderName> {
        let mut set = BTreeSet::new();
        set.insert(primary);
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        let conn_store = read_connection_store(&paths).await.ok();
        for &p in &ProviderName::ALL {
            let connected = match p {
                ProviderName::Bedrock => {
                    resolve_bedrock_auth_config(&self.homedir, &self.env, conn_store.as_ref())
                        .is_some()
                }
                ProviderName::Lmstudio | ProviderName::CodexCli => conn_store
                    .as_ref()
                    .and_then(|s| s.services.get(&p))
                    .is_some(),
                other => resolve_provider_api_key(other, conn_store.as_ref(), &self.env).is_some(),
            };
            if connected {
                set.insert(p);
            }
        }
        set
    }

    /// Effective parent config for a thread's child-agent controller: the workspace config
    /// with the session's provider/model/MCP choice, `cowork/session/config/set` overrides
    /// (memory, overflow and child model routing) and persisted sandbox layered on top, exactly
    /// as the parent's own turns see them (TS children route from the parent session's
    /// `state.config`), so children never run under a wider sandbox than their parent.
    fn agent_control_config(
        &self,
        cwd: &Path,
        live_arc: &Arc<Mutex<LiveSession>>,
    ) -> Result<AgentConfig, String> {
        let (provider, model, enable_mcp, overrides, sandbox) = {
            let live = live_arc.lock();
            (
                live.provider,
                live.model.clone(),
                live.enable_mcp,
                live.config_overrides.clone(),
                live.sandbox.clone(),
            )
        };
        let mut cfg = self.load_workspace_config(cwd).map_err(|e| e.to_string())?;
        cfg.provider = provider;
        cfg.model = model;
        cfg.enable_mcp = enable_mcp;
        crate::jsonrpc_turn::apply_session_config_overrides(&mut cfg, &overrides);
        crate::jsonrpc_turn::apply_session_sandbox(&mut cfg, sandbox.as_ref());
        apply_session_child_routing_overrides(&mut cfg, &overrides);
        // The parent's current provider options, merged exactly as its own turns merge them
        // (workspace + session `providerOptions` override, reconciled against the thread's
        // model), so child routing can inherit the parent's current `reasoningEffort`
        // (`currentReasoningEffort` in `src/server/agents/modelRouter.ts`).
        let mut provider_opts = cfg.provider_options.take().unwrap_or_default();
        if let Some(over) = overrides.get("providerOptions").and_then(Value::as_object) {
            let mut over = over.clone();
            cowork_config::strip_provider_option_endpoints(&mut over);
            overlay_session_provider_options(&mut provider_opts, over);
        }
        let model_defaults = self.model_provider_option_defaults(cfg.provider, &cfg.model);
        cfg.provider_options =
            reconcile_reasoning_provider_options(&provider_opts, cfg.provider, &model_defaults);
        Ok(cfg)
    }

    /// Pushes a thread's current effective config into its cached child-agent controller, if
    /// one exists, so routing changes apply without waiting for the next turn.
    pub(crate) fn refresh_agent_control_config(&self, thread_id: &str) {
        let Some(ctrl) = self.agent_controls.read().get(thread_id).cloned() else {
            return;
        };
        let Some(live_arc) = self.get_live_thread(thread_id) else {
            return;
        };
        let cwd = PathBuf::from(live_arc.lock().cwd.clone());
        if let Ok(cfg) = self.agent_control_config(&cwd, &live_arc) {
            ctrl.set_agent_config(Arc::new(cfg));
        }
    }

    pub(crate) async fn get_or_create_agent_control(
        self: &Arc<Self>,
        thread_id: &str,
        cwd: &Path,
        live_opt: Option<&Arc<Mutex<LiveSession>>>,
        fallback_conn_id: Option<&str>,
    ) -> Result<Arc<AgentControl>, String> {
        let live_arc = match live_opt {
            Some(arc) => Arc::clone(arc),
            None => self
                .load_thread(thread_id)
                .ok_or_else(|| format!("Unknown thread: {thread_id}"))?,
        };

        let existing = self.agent_controls.read().get(thread_id).cloned();
        if let Some(ctrl) = existing {
            // The cached controller outlives turns; re-derive its parent config so session
            // config changes (e.g. child model routing) apply to the next spawn.
            if let Ok(cfg) = self.agent_control_config(cwd, &live_arc) {
                ctrl.set_agent_config(Arc::new(cfg));
            }
            return Ok(ctrl);
        }

        let parent_depth = {
            let live = live_arc.lock();
            if live.session_kind != SessionKind::Root
                || live.parent_session_id.is_some()
                || live.role.is_some()
            {
                live.depth.unwrap_or(1).max(1) as u32
            } else {
                0
            }
        };

        let agent_cfg = self.agent_control_config(cwd, &live_arc)?;
        let parent_provider = agent_cfg.provider;

        let connected_providers = self.connected_providers_set(parent_provider).await;

        let weak_for_sink = Arc::downgrade(self);
        let tid_for_sink = thread_id.to_owned();
        let fallback_owned = fallback_conn_id.map(str::to_owned);
        let event_sink: cowork_harness::AgentEventSink = Arc::new(move |method, payload| {
            if let Some(rt) = weak_for_sink.upgrade() {
                let outbound = JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
                    method: method.to_owned(),
                    params: Some(payload),
                });
                rt.broadcast_to_thread(&tid_for_sink, fallback_owned.as_deref(), &outbound);
            }
        });

        let executor: Arc<dyn ChildTurnExecutor> = Arc::new(ServerChildTurnExecutor {
            runtime: Arc::downgrade(self),
        });

        let ctrl = Arc::new(AgentControl::new(
            AgentControlConfig {
                parent_session_id: thread_id.to_owned(),
                parent_depth,
                agent_config: Arc::new(agent_cfg),
                session_db: Arc::clone(&self.session_db),
                connected_providers,
            },
            executor,
            event_sink,
        ));

        let live_weak = Arc::downgrade(&live_arc);
        ctrl.set_parent_snapshot_provider(move || {
            if let Some(live_ref) = live_weak.upgrade() {
                let g = live_ref.lock();
                (
                    parse_stored_canonical_messages(&g.messages),
                    g.todos.clone(),
                    g.harness_context.clone(),
                )
            } else {
                (Vec::new(), Vec::new(), None)
            }
        });

        let weak_for_lock = Arc::downgrade(self);
        ctrl.set_task_lock_checker(move |parent_sid| {
            weak_for_lock
                .upgrade()
                .and_then(|rt| rt.get_session_task_lock(parent_sid))
                .map(|l| l.message)
        });

        // Concurrent first-time callers can all reach this point (the lookup above and the
        // `.await` in between are not atomic). Install under the map's write lock and hand
        // every caller the winning controller, so children, list/input/close and the
        // per-parent slot cap all go through one instance. A losing controller has spawned no
        // tasks or watchers (construction only hydrates rows and stores closures), so dropping
        // it is side-effect free.
        let (winner, dropped) = {
            let mut controls = self.agent_controls.write();
            match controls.entry(thread_id.to_owned()) {
                std::collections::hash_map::Entry::Occupied(entry) => {
                    (Arc::clone(entry.get()), Some(ctrl))
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    (Arc::clone(slot.insert(ctrl)), None)
                }
            }
        };
        drop(dropped);
        Ok(winner)
    }

    // =========================================================================
    // 1. cowork/skills/* (15 routes)
    // =========================================================================

    pub async fn handle_skills_rpc(
        self: &Arc<Self>,
        connection_id: &str,
        method: &str,
        raw_params: Option<&Value>,
    ) -> Result<Value, JsonRpcLiteError> {
        let params_obj = parse_optional_obj(method, raw_params)?;
        validate_strict_extension_route_keys(method, &params_obj)?;
        let cwd_raw = opt_str(&params_obj, "cwd");
        let cwd = self
            .resolve_workspace_path(cwd_raw.as_deref(), method)
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        self.subscribe_workspace_control(connection_id, &cwd);

        let cfg = self
            .load_workspace_config(&cwd)
            .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, e.to_string()))?;
        let session_id = self.get_or_create_workspace_state_id(&cwd);
        let ext = self.extension_manager();

        let is_mutation = matches!(
            method,
            "cowork/skills/enable"
                | "cowork/skills/disable"
                | "cowork/skills/delete"
                | "cowork/skills/install"
                | "cowork/skills/installation/enable"
                | "cowork/skills/installation/disable"
                | "cowork/skills/installation/delete"
                | "cowork/skills/installation/update"
                | "cowork/skills/installation/copy"
        );
        if is_mutation && let Some(reason) = self.workspace_mutation_block_reason(&cwd) {
            return Err(JsonRpcLiteError::new(error_codes::INVALID_REQUEST, reason));
        }

        match method {
            "cowork/skills/catalog/read" => {
                let evt = self
                    .build_skills_catalog_event(&ext, &cfg, &cwd, &session_id)
                    .await?;
                Ok(json!({ "event": evt }))
            }
            "cowork/skills/list" => {
                let skills = ext.list_effective_skills(&cfg);
                Ok(json!({
                    "event": {
                        "type": "skills_list",
                        "sessionId": session_id,
                        "skills": skills,
                    }
                }))
            }
            "cowork/skills/read" => {
                let skill_name = req_str(method, &params_obj, "skillName")?;
                let (skill, content) = ext
                    .read_skill_content(&cfg, &skill_name)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                Ok(json!({
                    "event": {
                        "type": "skill_content",
                        "sessionId": session_id,
                        "skill": skill,
                        "content": content,
                    }
                }))
            }
            "cowork/skills/enable" | "cowork/skills/disable" | "cowork/skills/delete" => {
                let skill_name = req_str(method, &params_obj, "skillName")?;
                let res = match method {
                    "cowork/skills/enable" => ext.enable_skill_by_name(&cfg, &skill_name),
                    "cowork/skills/disable" => ext.disable_skill_by_name(&cfg, &skill_name),
                    _ => ext.delete_skill_by_name(&cfg, &skill_name),
                };
                res.map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                self.publish_skill_mutation_and_broadcast(&cwd).await;
                let cfg_after = self.load_workspace_config(&cwd).unwrap_or(cfg);
                let skills = ext.list_effective_skills(&cfg_after);
                Ok(json!({
                    "event": {
                        "type": "skills_list",
                        "sessionId": session_id,
                        "skills": skills,
                    }
                }))
            }
            "cowork/skills/installation/read" => {
                let installation_id = req_str(method, &params_obj, "installationId")?;
                let (installation, content) = ext.read_skill_installation(&cfg, &installation_id);
                Ok(json!({
                    "event": {
                        "type": "skill_installation",
                        "sessionId": session_id,
                        "installation": installation,
                        "content": content,
                    }
                }))
            }
            "cowork/skills/install/preview" => {
                let source_input = req_str_untrimmed(method, &params_obj, "sourceInput")?;
                let target_scope = req_str(method, &params_obj, "targetScope")?;
                let preview = ext
                    .preview_skill_install(&cfg, &source_input, &target_scope)
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                Ok(json!({
                    "event": {
                        "type": "skill_install_preview",
                        "sessionId": session_id,
                        "preview": preview,
                        "fromUserPreviewRequest": true,
                    }
                }))
            }
            "cowork/skills/install" => {
                let source_input = req_str_untrimmed(method, &params_obj, "sourceInput")?;
                let target_scope = req_str(method, &params_obj, "targetScope")?;
                let selected: Option<Vec<String>> = params_obj
                    .get("selectedSkillNames")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|s| s.trim().to_owned())
                            .filter(|s| !s.is_empty())
                            .collect()
                    });
                let overwrite = params_obj
                    .get("overwrite")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                ext.install_skill_with_selection(
                    &cfg,
                    &source_input,
                    &target_scope,
                    selected.as_deref(),
                    overwrite,
                )
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                self.publish_skill_mutation_and_broadcast(&cwd).await;
                let cfg_after = self.load_workspace_config(&cwd).unwrap_or(cfg);
                let evt = self
                    .build_skills_catalog_event(&ext, &cfg_after, &cwd, &session_id)
                    .await?;
                Ok(json!({ "event": evt }))
            }
            "cowork/skills/installation/enable"
            | "cowork/skills/installation/disable"
            | "cowork/skills/installation/delete"
            | "cowork/skills/installation/update" => {
                let installation_id = req_str(method, &params_obj, "installationId")?;
                match method {
                    "cowork/skills/installation/enable" => ext
                        .set_skill_installation_enabled(&cfg, &installation_id, true)
                        .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?,
                    "cowork/skills/installation/disable" => ext
                        .set_skill_installation_enabled(&cfg, &installation_id, false)
                        .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?,
                    "cowork/skills/installation/delete" => ext
                        .delete_skill_installation(&cfg, &installation_id)
                        .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?,
                    _ => {
                        ext.update_skill_installation(&cfg, &installation_id)
                            .await
                            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                    }
                }
                self.publish_skill_mutation_and_broadcast(&cwd).await;
                let cfg_after = self.load_workspace_config(&cwd).unwrap_or(cfg);
                let evt = self
                    .build_skills_catalog_event(&ext, &cfg_after, &cwd, &session_id)
                    .await?;
                Ok(json!({ "event": evt }))
            }
            "cowork/skills/installation/copy" => {
                let installation_id = req_str(method, &params_obj, "installationId")?;
                let target_scope = req_str(method, &params_obj, "targetScope")?;
                ext.copy_skill_installation(&cfg, &installation_id, &target_scope, true)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                self.publish_skill_mutation_and_broadcast(&cwd).await;
                let cfg_after = self.load_workspace_config(&cwd).unwrap_or(cfg);
                let evt = self
                    .build_skills_catalog_event(&ext, &cfg_after, &cwd, &session_id)
                    .await?;
                Ok(json!({ "event": evt }))
            }
            "cowork/skills/installation/checkUpdate" => {
                let installation_id = req_str(method, &params_obj, "installationId")?;
                let result = ext
                    .check_skill_installation_update(&cfg, &installation_id)
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                Ok(json!({
                    "event": {
                        "type": "skill_installation_update_check",
                        "sessionId": session_id,
                        "result": result,
                    }
                }))
            }
            _ => Err(JsonRpcLiteError::new(
                error_codes::METHOD_NOT_FOUND,
                format!("Unknown method: {method}"),
            )),
        }
    }

    pub(crate) async fn build_skills_catalog_event(
        &self,
        ext: &ExtensionManager,
        cfg: &AgentConfig,
        cwd: &Path,
        session_id: &str,
    ) -> Result<Value, JsonRpcLiteError> {
        let (catalog, partial) = ext
            .read_skills_catalog_with_meta(cfg)
            .await
            .map_err(|m| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, m))?;
        let reason = self.workspace_mutation_block_reason(cwd);
        let mut evt = json!({
            "type": "skills_catalog",
            "sessionId": session_id,
            "catalog": catalog,
            "mutationBlocked": reason.is_some(),
        });
        if partial {
            evt["availableSkillsPartial"] = Value::Bool(true);
        }
        if let Some(r) = reason {
            evt["mutationBlockedReason"] = Value::String(r);
        }
        Ok(evt)
    }

    async fn publish_skill_mutation_and_broadcast(self: &Arc<Self>, cwd: &Path) {
        if let Some(bus) = self.ensure_skill_mutation_bus() {
            let _ = bus.publish_mutation();
        }
        self.broadcast_workspace_control_refresh(cwd).await;
    }

    // =========================================================================
    // 2. cowork/plugins/* (9 routes)
    // =========================================================================

    pub async fn handle_plugins_rpc(
        self: &Arc<Self>,
        connection_id: &str,
        method: &str,
        raw_params: Option<&Value>,
    ) -> Result<Value, JsonRpcLiteError> {
        let params_obj = parse_optional_obj(method, raw_params)?;
        validate_strict_extension_route_keys(method, &params_obj)?;
        let cwd_raw = opt_str(&params_obj, "cwd");
        let cwd = self
            .resolve_workspace_path(cwd_raw.as_deref(), method)
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        self.subscribe_workspace_control(connection_id, &cwd);

        let cfg = self
            .load_workspace_config(&cwd)
            .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, e.to_string()))?;
        let session_id = self.get_or_create_workspace_state_id(&cwd);
        let ext = self.extension_manager();

        let is_mutation = matches!(
            method,
            "cowork/plugins/install"
                | "cowork/plugins/update"
                | "cowork/plugins/enable"
                | "cowork/plugins/disable"
                | "cowork/plugins/delete"
        );
        if is_mutation && let Some(reason) = self.workspace_mutation_block_reason(&cwd) {
            return Err(JsonRpcLiteError::new(error_codes::INVALID_REQUEST, reason));
        }

        match method {
            "cowork/plugins/catalog/read" => {
                let (catalog, partial) = ext
                    .read_plugins_catalog_with_meta(&cfg)
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, m))?;
                let mut evt = json!({
                    "type": "plugins_catalog",
                    "sessionId": session_id,
                    "catalog": catalog,
                });
                if partial {
                    evt["availablePluginsPartial"] = Value::Bool(true);
                }
                Ok(json!({ "event": evt }))
            }
            "cowork/plugins/read" => {
                let plugin_id = req_str(method, &params_obj, "pluginId")?;
                let scope = opt_plugin_scope(method, &params_obj)?;
                let plugin = ext
                    .read_plugin_detail(&cfg, &plugin_id, scope.as_deref())
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                Ok(json!({
                    "event": {
                        "type": "plugin_detail",
                        "sessionId": session_id,
                        "plugin": plugin,
                    }
                }))
            }
            "cowork/plugins/install/preview" => {
                let source_input = req_str_untrimmed(method, &params_obj, "sourceInput")?;
                let target_scope = req_str(method, &params_obj, "targetScope")?;
                let preview = ext
                    .preview_plugin_install(&cfg, &source_input, &target_scope)
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                Ok(json!({
                    "event": {
                        "type": "plugin_install_preview",
                        "sessionId": session_id,
                        "preview": preview,
                        "fromUserPreviewRequest": true,
                    }
                }))
            }
            "cowork/plugins/checkUpdate" => {
                let plugin_id = req_str(method, &params_obj, "pluginId")?;
                let scope = opt_plugin_scope(method, &params_obj)?;
                let result = ext
                    .check_plugin_update(&cfg, &plugin_id, scope.as_deref())
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                Ok(json!({
                    "event": {
                        "type": "plugin_update_check",
                        "sessionId": session_id,
                        "result": result,
                    }
                }))
            }
            "cowork/plugins/install"
            | "cowork/plugins/update"
            | "cowork/plugins/enable"
            | "cowork/plugins/disable"
            | "cowork/plugins/delete" => {
                let invalidate_all_mcp;
                match method {
                    "cowork/plugins/install" => {
                        let source_input = req_str_untrimmed(method, &params_obj, "sourceInput")?;
                        let target_scope = req_str(method, &params_obj, "targetScope")?;
                        invalidate_all_mcp = target_scope == "user";
                        ext.install_plugin(&cfg, &source_input, &target_scope)
                            .await
                            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                    }
                    "cowork/plugins/update" => {
                        let plugin_id = req_str(method, &params_obj, "pluginId")?;
                        let scope = opt_plugin_scope(method, &params_obj)?;
                        invalidate_all_mcp = plugin_mutation_invalidates_all_mcp(scope.as_deref());
                        ext.update_plugin(&cfg, &plugin_id, scope.as_deref())
                            .await
                            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                    }
                    "cowork/plugins/enable" => {
                        let plugin_id = req_str(method, &params_obj, "pluginId")?;
                        let scope = opt_plugin_scope(method, &params_obj)?;
                        invalidate_all_mcp = plugin_mutation_invalidates_all_mcp(scope.as_deref());
                        ext.set_plugin_enabled(&cfg, &plugin_id, scope.as_deref(), true)
                            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                    }
                    "cowork/plugins/disable" => {
                        let plugin_id = req_str(method, &params_obj, "pluginId")?;
                        let scope = opt_plugin_scope(method, &params_obj)?;
                        invalidate_all_mcp = plugin_mutation_invalidates_all_mcp(scope.as_deref());
                        ext.set_plugin_enabled(&cfg, &plugin_id, scope.as_deref(), false)
                            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                    }
                    _ => {
                        let plugin_id = req_str(method, &params_obj, "pluginId")?;
                        let scope = opt_plugin_scope(method, &params_obj)?;
                        invalidate_all_mcp = plugin_mutation_invalidates_all_mcp(scope.as_deref());
                        ext.delete_plugin(&cfg, &plugin_id, scope.as_deref())
                            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                    }
                }

                let cfg_after = self.load_workspace_config(&cwd).unwrap_or(cfg);
                if invalidate_all_mcp {
                    self.mcp_tool_cache.invalidate_all().await;
                } else {
                    self.mcp_tool_cache
                        .invalidate_workspace(&cfg_after.working_directory)
                        .await;
                }
                if let Some(bus) = self.ensure_skill_mutation_bus() {
                    let _ = bus.publish_mutation();
                }

                let (pcat, p_partial) = ext
                    .read_plugins_catalog_with_meta(&cfg_after)
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, m))?;
                let mut plugins_evt = json!({
                    "type": "plugins_catalog",
                    "sessionId": session_id,
                    "catalog": pcat,
                });
                if p_partial {
                    plugins_evt["availablePluginsPartial"] = Value::Bool(true);
                }

                let skills_cat_evt = self
                    .build_skills_catalog_event(&ext, &cfg_after, &cwd, &session_id)
                    .await?;
                let skills_list_evt = json!({
                    "type": "skills_list",
                    "sessionId": session_id,
                    "skills": ext.list_effective_skills(&cfg_after),
                });
                let mcp_snap = read_mcp_servers_snapshot(&cfg_after)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, m))?;
                let mcp_evt =
                    build_mcp_servers_event(&session_id, mcp_snap, cfg_after.trust_workspace_mcp);

                let events = vec![plugins_evt, skills_cat_evt, skills_list_evt, mcp_evt];
                for evt in &events {
                    self.broadcast_control_event(&cwd, evt);
                }
                Ok(json!({ "events": events }))
            }
            _ => Err(JsonRpcLiteError::new(
                error_codes::METHOD_NOT_FOUND,
                format!("Unknown method: {method}"),
            )),
        }
    }

    // =========================================================================
    // 3. cowork/marketplaces/* (4 routes)
    // =========================================================================

    pub async fn handle_marketplaces_rpc(
        self: &Arc<Self>,
        connection_id: &str,
        method: &str,
        raw_params: Option<&Value>,
    ) -> Result<Value, JsonRpcLiteError> {
        let params_obj = parse_optional_obj(method, raw_params)?;
        validate_strict_extension_route_keys(method, &params_obj)?;
        let cwd_raw = opt_str(&params_obj, "cwd");
        let cwd = self
            .resolve_workspace_path(cwd_raw.as_deref(), method)
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        self.subscribe_workspace_control(connection_id, &cwd);

        let cfg = self
            .load_workspace_config(&cwd)
            .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, e.to_string()))?;
        let session_id = self.get_or_create_workspace_state_id(&cwd);
        let ext = self.extension_manager();

        match method {
            "cowork/marketplaces/read" => {
                let marketplaces = ext
                    .read_marketplaces(&cfg)
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                Ok(json!({
                    "event": {
                        "type": "marketplaces_list",
                        "sessionId": session_id,
                        "marketplaces": marketplaces,
                    }
                }))
            }
            "cowork/marketplaces/detail" => {
                let id = req_str(method, &params_obj, "id")?;
                let detail = ext
                    .read_marketplace_detail(&cfg, &id)
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                Ok(json!({
                    "event": {
                        "type": "marketplace_detail",
                        "sessionId": session_id,
                        "detail": detail,
                    }
                }))
            }
            "cowork/marketplaces/add" => {
                let source_input = req_str(method, &params_obj, "sourceInput")?;
                let marketplaces = ext
                    .add_marketplace(
                        &cfg,
                        MarketplaceSourceInput {
                            source: source_input,
                            git_ref: opt_str(&params_obj, "ref"),
                            marketplace_path: opt_str(&params_obj, "marketplacePath"),
                        },
                    )
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                self.publish_skill_mutation_and_broadcast(&cwd).await;
                Ok(json!({
                    "event": {
                        "type": "marketplaces_list",
                        "sessionId": session_id,
                        "marketplaces": marketplaces,
                    }
                }))
            }
            "cowork/marketplaces/remove" => {
                let id = req_str(method, &params_obj, "id")?;
                let marketplaces = ext
                    .remove_marketplace(&cfg, &id)
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                self.publish_skill_mutation_and_broadcast(&cwd).await;
                Ok(json!({
                    "event": {
                        "type": "marketplaces_list",
                        "sessionId": session_id,
                        "marketplaces": marketplaces,
                    }
                }))
            }
            _ => Err(JsonRpcLiteError::new(
                error_codes::METHOD_NOT_FOUND,
                format!("Unknown method: {method}"),
            )),
        }
    }

    // =========================================================================
    // 4. cowork/mcp/* (8 routes + cowork/mcp/list legacy alias)
    // =========================================================================

    pub async fn handle_mcp_rpc(
        self: &Arc<Self>,
        connection_id: &str,
        method: &str,
        raw_params: Option<&Value>,
    ) -> Result<Value, JsonRpcLiteError> {
        let params_obj = parse_optional_obj(method, raw_params)?;
        validate_strict_extension_route_keys(method, &params_obj)?;
        let cwd_raw = opt_str(&params_obj, "cwd");
        let cwd = self
            .resolve_workspace_path(cwd_raw.as_deref(), method)
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        self.subscribe_workspace_control(connection_id, &cwd);

        let cfg = self
            .load_workspace_config(&cwd)
            .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, e.to_string()))?;
        let session_id = self.get_or_create_workspace_state_id(&cwd);

        match method {
            "cowork/mcp/list" => {
                crate::mcp_icons::refresh_from_live_connections(
                    self.mcp_tool_cache
                        .reported_server_icons(&cfg.working_directory),
                )
                .await;
                let mut snap = read_mcp_servers_snapshot(&cfg)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                crate::mcp_icons::apply_server_icons(&mut snap.servers);
                let evt =
                    build_mcp_servers_event(&session_id, snap.clone(), cfg.trust_workspace_mcp);
                Ok(json!({
                    "servers": snap.servers,
                    "event": evt,
                }))
            }
            "cowork/mcp/servers/read" => {
                crate::mcp_icons::refresh_from_live_connections(
                    self.mcp_tool_cache
                        .reported_server_icons(&cfg.working_directory),
                )
                .await;
                let snap = read_mcp_servers_snapshot(&cfg)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                Ok(json!({
                    "event": build_mcp_servers_event(&session_id, snap, cfg.trust_workspace_mcp)
                }))
            }
            "cowork/mcp/server/upsert" => {
                let srv_val = params_obj.get("server").ok_or_else(|| {
                    JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: server is required"),
                    )
                })?;
                let srv: McpServerConfig =
                    serde_json::from_value(srv_val.clone()).map_err(|e| {
                        JsonRpcLiteError::new(error_codes::INVALID_PARAMS, format!("{method}: {e}"))
                    })?;
                let source = parse_mcp_writable_source(method, &params_obj)?;
                let previous_name = opt_str(&params_obj, "previousName");
                let snap = upsert_mcp_server(&cfg, source, srv, previous_name.as_deref())
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                if source == McpConfigSource::User {
                    self.mcp_tool_cache.invalidate_all().await;
                } else {
                    self.mcp_tool_cache
                        .invalidate_workspace(&cfg.working_directory)
                        .await;
                }
                let evt = build_mcp_servers_event(&session_id, snap, cfg.trust_workspace_mcp);
                self.broadcast_control_event(&cwd, &evt);
                Ok(json!({ "event": evt }))
            }
            "cowork/mcp/server/delete" => {
                let name = req_str(method, &params_obj, "name")?;
                let source = parse_mcp_writable_source(method, &params_obj)?;
                let snap = delete_mcp_server(&cfg, source, &name)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                if source == McpConfigSource::User {
                    self.mcp_tool_cache.invalidate_all().await;
                } else {
                    self.mcp_tool_cache
                        .invalidate_workspace(&cfg.working_directory)
                        .await;
                }
                let evt = build_mcp_servers_event(&session_id, snap, cfg.trust_workspace_mcp);
                self.broadcast_control_event(&cwd, &evt);
                Ok(json!({ "event": evt }))
            }
            "cowork/mcp/server/setEnabled" => {
                let name = req_str(method, &params_obj, "name")?;
                let source_raw = req_str(method, &params_obj, "source")?;
                let source = parse_mcp_source(method, &source_raw)?;
                let enabled = params_obj
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| {
                        JsonRpcLiteError::new(
                            error_codes::INVALID_PARAMS,
                            format!("{method}: enabled boolean is required"),
                        )
                    })?;
                let plugin_id = opt_str(&params_obj, "pluginId");
                let plugin_scope = opt_plugin_scope_field(method, &params_obj, "pluginScope")?;
                let snap = set_mcp_server_enabled(
                    &cfg,
                    source,
                    &name,
                    enabled,
                    plugin_id.as_deref(),
                    plugin_scope.as_deref(),
                )
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                if mcp_set_enabled_invalidates_all(source, plugin_scope.as_deref()) {
                    self.mcp_tool_cache.invalidate_all().await;
                } else {
                    self.mcp_tool_cache
                        .invalidate_workspace(&cfg.working_directory)
                        .await;
                }
                let evt = build_mcp_servers_event(&session_id, snap, cfg.trust_workspace_mcp);
                self.broadcast_control_event(&cwd, &evt);
                Ok(json!({ "event": evt }))
            }
            "cowork/mcp/server/validate" => {
                let name = req_str(method, &params_obj, "name")?;
                let (source, plugin_id, plugin_scope) = parse_mcp_lookup(method, &params_obj)?;
                let mut tool_env = self.effective_tool_env();
                tool_env.insert(
                    "HOME".to_owned(),
                    self.homedir.to_string_lossy().into_owned(),
                );
                let val_res = validate_mcp_server_with_env(
                    &cfg,
                    &tool_env,
                    &name,
                    source,
                    plugin_id.as_deref(),
                    plugin_scope.as_deref(),
                )
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                let mut evt = json!({
                    "type": "mcp_server_validation",
                    "sessionId": session_id,
                    "name": val_res.name,
                    "ok": val_res.ok,
                    "mode": val_res.mode,
                    "message": val_res.message,
                });
                if let Some(tc) = val_res.tool_count {
                    evt["toolCount"] = json!(tc);
                }
                if let Some(tools) = val_res.tools {
                    evt["tools"] = json!(tools);
                }
                if let Some(lat) = val_res.latency_ms {
                    evt["latencyMs"] = json!(lat);
                }
                if let Some(icons) = &val_res.server_icons {
                    let resolved =
                        crate::mcp_icons::record_server_icons(&val_res.name, icons).await;
                    if !resolved.is_empty() {
                        evt["serverIcons"] = json!(resolved);
                    }
                }
                Ok(json!({ "event": evt }))
            }
            "cowork/mcp/server/auth/authorize" => {
                let name = req_str(method, &params_obj, "name")?;
                let (source, plugin_id, plugin_scope) = parse_mcp_lookup(method, &params_obj)?;
                // TS `McpServerResolver.resolveByName`: an unknown server is a session error
                // (JSON-RPC error); every later failure is an `mcp_server_auth_result` outcome.
                let resolved = resolve_target_mcp_server(
                    &cfg,
                    &name,
                    source,
                    plugin_id.as_deref(),
                    plugin_scope.as_deref(),
                )
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                if !is_oauth_mcp_server(&resolved) {
                    return Ok(json!({
                        "event": mcp_oauth_unsupported_event(&session_id, &resolved.config.name)
                    }));
                }
                // Browser-launch switches (`COWORK_DISABLE_BROWSER_OPEN`,
                // `COWORK_BROWSER_OPENER_COMMAND`) come from the runtime env, not the process env.
                let opener = cowork_mcp::SystemUrlOpener::new(self.env.clone());
                let challenge: McpOAuthChallengeResult =
                    match start_mcp_oauth_authorization_with_opener(
                        &cfg,
                        &name,
                        source,
                        plugin_id.as_deref(),
                        plugin_scope.as_deref(),
                        &opener,
                    )
                    .await
                    {
                        Ok(challenge) => challenge,
                        Err(err) => {
                            return Ok(json!({
                                "event": mcp_server_auth_result_event(
                                    &session_id,
                                    &name,
                                    false,
                                    McpAuthMode::Error,
                                    &format!("MCP OAuth authorization failed: {err}"),
                                )
                            }));
                        }
                    };
                if let Ok(snap) = read_mcp_servers_snapshot(&cfg) {
                    self.broadcast_control_event(
                        &cwd,
                        &build_mcp_servers_event(&session_id, snap, cfg.trust_workspace_mcp),
                    );
                }
                if challenge.challenge.method == "auto" {
                    let rt_bg = Arc::clone(self);
                    let cfg_bg = cfg.clone();
                    let cwd_bg = cwd.clone();
                    let sid_bg = session_id.clone();
                    let name_bg = name.clone();
                    let server_name_bg = challenge.name.clone();
                    let plugin_id_bg = plugin_id.clone();
                    let plugin_scope_bg = plugin_scope.clone();
                    tokio::spawn(async move {
                        // TS `McpAuthFlow.completeAutoOAuthWhenReady`: success emits
                        // `mcp_server_auth_result` (`mode: "oauth"`) then `mcp_servers`; a failed
                        // exchange emits `ok: false, mode: "error"`. A superseded, manually
                        // completed or expired challenge (`Ok(None)`) ends silently.
                        match wait_and_complete_auto_mcp_oauth(
                            &cfg_bg,
                            &name_bg,
                            source,
                            plugin_id_bg.as_deref(),
                            plugin_scope_bg.as_deref(),
                        )
                        .await
                        {
                            Ok(None) => {}
                            Ok(Some(res)) => {
                                rt_bg.mcp_tool_cache.invalidate_all().await;
                                rt_bg.broadcast_control_event(
                                    &cwd_bg,
                                    &mcp_server_auth_result_event(
                                        &sid_bg,
                                        &res.name,
                                        res.ok,
                                        res.mode,
                                        &res.message,
                                    ),
                                );
                                if let Ok(snap) = read_mcp_servers_snapshot(&cfg_bg) {
                                    rt_bg.broadcast_control_event(
                                        &cwd_bg,
                                        &build_mcp_servers_event(
                                            &sid_bg,
                                            snap,
                                            cfg_bg.trust_workspace_mcp,
                                        ),
                                    );
                                }
                            }
                            Err(err) => {
                                rt_bg.broadcast_control_event(
                                    &cwd_bg,
                                    &mcp_server_auth_result_event(
                                        &sid_bg,
                                        &server_name_bg,
                                        false,
                                        McpAuthMode::Error,
                                        &format!("MCP OAuth callback failed: {err}"),
                                    ),
                                );
                            }
                        }
                    });
                }
                Ok(json!({
                    "event": {
                        "type": "mcp_server_auth_challenge",
                        "sessionId": session_id,
                        "name": challenge.name,
                        "challenge": challenge.challenge,
                    }
                }))
            }
            "cowork/mcp/server/auth/callback" => {
                let name = req_str(method, &params_obj, "name")?;
                let (source, plugin_id, plugin_scope) = parse_mcp_lookup(method, &params_obj)?;
                let code = opt_str(&params_obj, "code");
                // Unknown server -> JSON-RPC error (TS resolver session error); everything else
                // is reported as an `mcp_server_auth_result` outcome like TS `McpAuthFlow.callback`.
                let resolved = resolve_target_mcp_server(
                    &cfg,
                    &name,
                    source,
                    plugin_id.as_deref(),
                    plugin_scope.as_deref(),
                )
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                if !is_oauth_mcp_server(&resolved) {
                    return Ok(json!({
                        "event": mcp_oauth_unsupported_event(&session_id, &resolved.config.name)
                    }));
                }
                let res = match complete_mcp_oauth_callback(
                    &cfg,
                    &name,
                    source,
                    plugin_id.as_deref(),
                    plugin_scope.as_deref(),
                    code.as_deref(),
                )
                .await
                {
                    Ok(res) => res,
                    Err(err) => {
                        return Ok(json!({
                            "event": mcp_oauth_callback_failure_event(
                                &session_id,
                                &resolved.config.name,
                                &err,
                            )
                        }));
                    }
                };
                self.mcp_tool_cache.invalidate_all().await;
                if let Ok(snap) = read_mcp_servers_snapshot(&cfg) {
                    self.broadcast_control_event(
                        &cwd,
                        &build_mcp_servers_event(&session_id, snap, cfg.trust_workspace_mcp),
                    );
                }
                Ok(json!({
                    "event": mcp_server_auth_result_event(
                        &session_id,
                        &res.name,
                        res.ok,
                        res.mode,
                        &res.message,
                    )
                }))
            }
            "cowork/mcp/server/auth/setApiKey" => {
                let name = req_str(method, &params_obj, "name")?;
                let (source, plugin_id, plugin_scope) = parse_mcp_lookup(method, &params_obj)?;
                let api_key = req_str(method, &params_obj, "apiKey")?;
                let res = set_mcp_server_api_key(
                    &cfg,
                    &name,
                    source,
                    plugin_id.as_deref(),
                    plugin_scope.as_deref(),
                    &api_key,
                )
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                self.mcp_tool_cache.invalidate_all().await;
                if let Ok(snap) = read_mcp_servers_snapshot(&cfg) {
                    self.broadcast_control_event(
                        &cwd,
                        &build_mcp_servers_event(&session_id, snap, cfg.trust_workspace_mcp),
                    );
                }
                Ok(json!({
                    "event": {
                        "type": "mcp_server_auth_result",
                        "sessionId": session_id,
                        "name": res.name,
                        "ok": res.ok,
                        "mode": res.mode,
                        "message": res.message,
                    }
                }))
            }
            _ => Err(JsonRpcLiteError::new(
                error_codes::METHOD_NOT_FOUND,
                format!("Unknown method: {method}"),
            )),
        }
    }

    // =========================================================================
    // 5. cowork/session/agent/* (7 routes)
    // =========================================================================

    pub async fn handle_session_agent_rpc(
        self: &Arc<Self>,
        connection_id: &str,
        method: &str,
        raw_params: Option<&Value>,
    ) -> Result<Value, JsonRpcLiteError> {
        let params_obj = parse_required_obj(method, raw_params)?;
        validate_strict_extension_route_keys(method, &params_obj)?;
        let thread_id = req_str(method, &params_obj, "threadId")?;
        if matches!(
            method,
            "cowork/session/agent/spawn"
                | "cowork/session/agent/input/send"
                | "cowork/session/agent/resume"
                | "cowork/session/agent/close"
        ) {
            self.ensure_thread_execution_workspace(&thread_id)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        }
        let Some(live_arc) = self.subscribe(connection_id, &thread_id) else {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                format!("Unknown thread: {thread_id}"),
            ));
        };
        if matches!(
            method,
            "cowork/session/agent/spawn"
                | "cowork/session/agent/input/send"
                | "cowork/session/agent/resume"
        ) && let Some(lock) = self.get_session_task_lock(&thread_id)
        {
            return Err(JsonRpcLiteError::with_data(
                error_codes::INVALID_REQUEST,
                lock.message,
                lock.data.to_json_value(),
            ));
        }
        let cwd = PathBuf::from(live_arc.lock().cwd.clone());
        let ctrl = self
            .get_or_create_agent_control(&thread_id, &cwd, Some(&live_arc), Some(connection_id))
            .await
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;

        let map_agent_mut_err = |msg: String| -> JsonRpcLiteError {
            if let Some(lock) = self.get_session_task_lock(&thread_id) {
                return JsonRpcLiteError::with_data(
                    error_codes::INVALID_REQUEST,
                    lock.message,
                    lock.data.to_json_value(),
                );
            }
            JsonRpcLiteError::new(error_codes::INVALID_REQUEST, msg)
        };

        match method {
            "cowork/session/agent/spawn" => {
                let message = req_str(method, &params_obj, "message")?;
                let role = opt_str(&params_obj, "role");
                if let Some(ref r) = role
                    && !matches!(
                        r.as_str(),
                        "default" | "explorer" | "research" | "worker" | "reviewer"
                    )
                {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: invalid role '{r}'"),
                    ));
                }
                // `agentReasoningEffortSchema` (`OPENAI_REASONING_EFFORT_VALUES`): the router
                // passes the request through and the runtime normalizes it per model.
                let reasoning_effort = opt_str(&params_obj, "reasoningEffort");
                if let Some(ref eff) = reasoning_effort
                    && !matches!(
                        eff.as_str(),
                        "none" | "minimal" | "light" | "low" | "medium" | "high" | "xhigh" | "max"
                    )
                {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: invalid reasoningEffort '{eff}'"),
                    ));
                }
                let context_mode = opt_str(&params_obj, "contextMode");
                let briefing = opt_str(&params_obj, "briefing");
                let fork_context = params_obj
                    .get("forkContext")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                // Validate contextMode / briefing / forkContext upfront so malformed combinations return INVALID_PARAMS!
                cowork_tools::resolve_context_mode_and_briefing(
                    context_mode.as_deref(),
                    briefing.as_deref(),
                    fork_context.then_some(true),
                )
                .map_err(|m| {
                    JsonRpcLiteError::new(error_codes::INVALID_PARAMS, format!("{method}: {m}"))
                })?;

                let target_paths =
                    params_obj
                        .get("targetPaths")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect::<Vec<_>>()
                        });

                let (parent_msgs, parent_todos, parent_hctx) = {
                    let g = live_arc.lock();
                    (
                        parse_stored_canonical_messages(&g.messages),
                        g.todos.clone(),
                        g.harness_context.clone(),
                    )
                };

                ctrl.spawn(
                    AgentSpawnRequest {
                        message,
                        role,
                        profile_ref: opt_str(&params_obj, "profileRef"),
                        model: opt_str(&params_obj, "model"),
                        reasoning_effort,
                        nickname: opt_str(&params_obj, "nickname"),
                        task_type: opt_str(&params_obj, "taskType"),
                        target_paths,
                        context_mode,
                        briefing,
                        include_parent_todos: params_obj
                            .get("includeParentTodos")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        include_harness_context: params_obj
                            .get("includeHarnessContext")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        fork_context,
                        system_prompt_suffix: opt_str(&params_obj, "systemPromptSuffix"),
                    },
                    &parent_msgs,
                    &parent_todos,
                    parent_hctx.as_ref(),
                )
                .await
                .map_err(map_agent_mut_err)?;
                Ok(json!({}))
            }
            "cowork/session/agent/list" => {
                ctrl.emit_agent_list();
                Ok(json!({}))
            }
            "cowork/session/agent/input/send" => {
                let agent_id = req_str(method, &params_obj, "agentId")?;
                let message = req_str(method, &params_obj, "message")?;
                let interrupt = params_obj
                    .get("interrupt")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                ctrl.send_input(&agent_id, &message, interrupt)
                    .await
                    .map_err(map_agent_mut_err)?;
                Ok(json!({}))
            }
            "cowork/session/agent/wait" => {
                let ids_val = params_obj
                    .get("agentIds")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        JsonRpcLiteError::new(
                            error_codes::INVALID_PARAMS,
                            format!("{method}: agentIds non-empty array is required"),
                        )
                    })?;
                let agent_ids: Vec<String> = ids_val
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                if agent_ids.is_empty() {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: agentIds must contain at least one id"),
                    ));
                }
                let timeout_ms = params_obj.get("timeoutMs").and_then(Value::as_u64);
                let mode = opt_str(&params_obj, "mode");
                if let Some(ref m) = mode
                    && !matches!(m.as_str(), "any" | "all")
                {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: invalid mode '{m}'"),
                    ));
                }
                let include_final_message = params_obj
                    .get("includeFinalMessage")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let include_report = params_obj
                    .get("includeReport")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                ctrl.wait(
                    &agent_ids,
                    timeout_ms,
                    mode.as_deref(),
                    include_final_message,
                    include_report,
                )
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                Ok(json!({}))
            }
            "cowork/session/agent/inspect" => {
                let agent_id = req_str(method, &params_obj, "agentId")?;
                let inspection = ctrl
                    .inspect(&agent_id)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                Ok(json!({ "event": inspection }))
            }
            "cowork/session/agent/resume" => {
                let agent_id = req_str(method, &params_obj, "agentId")?;
                ctrl.resume(&agent_id).await.map_err(map_agent_mut_err)?;
                Ok(json!({}))
            }
            "cowork/session/agent/close" => {
                let agent_id = req_str(method, &params_obj, "agentId")?;
                ctrl.close(&agent_id)
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                self.mcp_tool_cache.close_session(&agent_id).await;
                Ok(json!({}))
            }
            _ => Err(JsonRpcLiteError::new(
                error_codes::METHOD_NOT_FOUND,
                format!("Unknown method: {method}"),
            )),
        }
    }

    // =========================================================================
    // 6. cowork/agentProfiles/* (5 routes)
    // =========================================================================

    pub fn handle_agent_profiles_rpc(
        self: &Arc<Self>,
        connection_id: &str,
        method: &str,
        raw_params: Option<&Value>,
    ) -> Result<Value, JsonRpcLiteError> {
        let params_obj = parse_optional_obj(method, raw_params)?;
        let cwd_raw = opt_str(&params_obj, "cwd");
        let cwd = self
            .resolve_workspace_path(cwd_raw.as_deref(), method)
            .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
        self.subscribe_workspace_control(connection_id, &cwd);

        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        let session_id = self.get_or_create_workspace_state_id(&cwd);
        let store = AgentProfilesStore::new(&paths.root_dir, &cwd);

        let emit_profile_mutation = |cat: &cowork_harness::AgentProfilesCatalog| {
            let strict_evt = json!({
                "type": "agent_profiles_catalog",
                "sessionId": session_id,
                "catalog": cat,
            });
            let notif = JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
                method: "cowork/agentProfiles/catalog".to_owned(),
                params: Some(strict_evt),
            });
            self.broadcast_workspace_notification(&cwd, &notif);
            self.broadcast_control_event(
                &cwd,
                &json!({
                    "type": "agent_profiles_catalog",
                    "sessionId": session_id,
                    "catalog": cat,
                    "cwd": cwd.to_string_lossy(),
                }),
            );
        };

        match method {
            "cowork/agentProfiles/catalog/read" => {
                ensure_allowed_keys(method, &params_obj, &["cwd"])?;
                let cat = store.read_catalog();
                Ok(json!({
                    "event": {
                        "type": "agent_profiles_catalog",
                        "sessionId": session_id,
                        "catalog": cat,
                    }
                }))
            }
            "cowork/agentProfiles/upsert" => {
                let prof_val = params_obj.get("profile").ok_or_else(|| {
                    JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: profile is required"),
                    )
                })?;
                let input: AgentProfileUpsertInput = serde_json::from_value(prof_val.clone())
                    .map_err(|e| {
                        JsonRpcLiteError::new(error_codes::INVALID_PARAMS, format!("{method}: {e}"))
                    })?;
                let cat = store
                    .upsert(input)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                emit_profile_mutation(&cat);
                Ok(json!({
                    "event": {
                        "type": "agent_profiles_catalog",
                        "sessionId": session_id,
                        "catalog": cat,
                    }
                }))
            }
            "cowork/agentProfiles/delete" => {
                let scope_raw = req_str(method, &params_obj, "scope")?;
                let scope = AgentProfileScope::parse(&scope_raw).map_err(|m| {
                    JsonRpcLiteError::new(error_codes::INVALID_PARAMS, format!("{method}: {m}"))
                })?;
                let id = req_str(method, &params_obj, "id")?;
                let cat = store
                    .delete(scope, &id)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                emit_profile_mutation(&cat);
                Ok(json!({
                    "event": {
                        "type": "agent_profiles_catalog",
                        "sessionId": session_id,
                        "catalog": cat,
                    }
                }))
            }
            "cowork/agentProfiles/copy" => {
                let copy_obj = params_obj
                    .get("copy")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        JsonRpcLiteError::new(
                            error_codes::INVALID_PARAMS,
                            format!("{method}: copy object is required"),
                        )
                    })?;
                let source_ref = req_str(method, copy_obj, "sourceRef")?;
                let target_scope_raw = req_str(method, copy_obj, "targetScope")?;
                let target_scope = AgentProfileScope::parse(&target_scope_raw).map_err(|m| {
                    JsonRpcLiteError::new(error_codes::INVALID_PARAMS, format!("{method}: {m}"))
                })?;
                let target_id = opt_str(copy_obj, "targetId");
                let target_dn = opt_str(copy_obj, "targetDisplayName");
                let cat = store
                    .copy_profile(
                        &source_ref,
                        target_scope,
                        target_id.as_deref(),
                        target_dn.as_deref(),
                    )
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                emit_profile_mutation(&cat);
                Ok(json!({
                    "event": {
                        "type": "agent_profiles_catalog",
                        "sessionId": session_id,
                        "catalog": cat,
                    }
                }))
            }
            "cowork/agentProfiles/workspaceAvailability/set" => {
                let id = req_str(method, &params_obj, "id")?;
                let disabled = params_obj
                    .get("disabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| {
                        JsonRpcLiteError::new(
                            error_codes::INVALID_PARAMS,
                            format!("{method}: disabled boolean is required"),
                        )
                    })?;
                let cat = store
                    .set_workspace_availability(&id, !disabled)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                emit_profile_mutation(&cat);
                Ok(json!({
                    "event": {
                        "type": "agent_profiles_catalog",
                        "sessionId": session_id,
                        "catalog": cat,
                    }
                }))
            }
            _ => Err(JsonRpcLiteError::new(
                error_codes::METHOD_NOT_FOUND,
                format!("Unknown method: {method}"),
            )),
        }
    }
}

/// Builds an `mcp_server_auth_result` event with the exact TS `McpAuthFlow` shape
/// (`src/server/session/mcp/McpAuthFlow.ts`).
fn mcp_server_auth_result_event(
    session_id: &str,
    name: &str,
    ok: bool,
    mode: McpAuthMode,
    message: &str,
) -> Value {
    json!({
        "type": "mcp_server_auth_result",
        "sessionId": session_id,
        "name": name,
        "ok": ok,
        "mode": mode,
        "message": message,
    })
}

fn is_oauth_mcp_server(server: &HydratedMcpServer) -> bool {
    matches!(server.config.auth, Some(McpServerAuthConfig::OAuth { .. }))
}

/// TS `McpAuthFlow.authorize` / `callback` outcome for a server without `auth.type: "oauth"`.
fn mcp_oauth_unsupported_event(session_id: &str, name: &str) -> Value {
    mcp_server_auth_result_event(
        session_id,
        name,
        false,
        McpAuthMode::Missing,
        &format!("MCP server \"{name}\" does not support OAuth authorization."),
    )
}

/// Maps a `complete_mcp_oauth_callback` failure onto the TS `McpAuthFlow.callback` outcomes:
/// no pending challenge -> `missing`, no captured/pasted code yet -> `oauth_pending` (`ok: true`),
/// anything else (state mismatch, expiry, token exchange) -> `error`.
///
/// The prefixes are the error texts `cowork_mcp::oauth` returns for those cases;
/// `tests/mcp_oauth_auth_result_events.rs` pins each mapping.
fn mcp_oauth_callback_failure_event(session_id: &str, name: &str, err: &str) -> Value {
    if err.starts_with("No pending OAuth") {
        return mcp_server_auth_result_event(
            session_id,
            name,
            false,
            McpAuthMode::Missing,
            "No pending OAuth challenge found. Start authorization first.",
        );
    }
    if err.starts_with("Authorization code has not been received yet") {
        return mcp_server_auth_result_event(
            session_id,
            name,
            true,
            McpAuthMode::OauthPending,
            "OAuth callback is still pending. Paste a code to continue manually.",
        );
    }
    mcp_server_auth_result_event(
        session_id,
        name,
        false,
        McpAuthMode::Error,
        &format!("MCP OAuth callback failed: {err}"),
    )
}

pub(crate) fn build_mcp_servers_event(
    session_id: &str,
    snap: cowork_mcp::McpServersSnapshot,
    workspace_trusted: bool,
) -> Value {
    let mut snap = snap;
    crate::mcp_icons::apply_server_icons(&mut snap.servers);
    let mut evt = json!({
        "type": "mcp_servers",
        "sessionId": session_id,
        "servers": snap.servers,
        "files": snap.files,
        "workspaceTrusted": workspace_trusted,
    });
    if !snap.warnings.is_empty() {
        evt["warnings"] = json!(snap.warnings);
    }
    evt
}

fn parse_optional_obj(
    method: &str,
    raw: Option<&Value>,
) -> Result<Map<String, Value>, JsonRpcLiteError> {
    match raw {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(m)) => Ok(m.clone()),
        Some(_) => Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: invalid params"),
        )),
    }
}

fn parse_required_obj(
    method: &str,
    raw: Option<&Value>,
) -> Result<Map<String, Value>, JsonRpcLiteError> {
    match raw {
        Some(Value::Object(m)) => Ok(m.clone()),
        _ => Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: invalid params"),
        )),
    }
}

fn ensure_allowed_keys(
    method: &str,
    map: &Map<String, Value>,
    allowed: &[&str],
) -> Result<(), JsonRpcLiteError> {
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                format!("{method}: unknown field '{key}'"),
            ));
        }
    }
    Ok(())
}

fn parse_mcp_writable_source(
    method: &str,
    obj: &Map<String, Value>,
) -> Result<McpConfigSource, JsonRpcLiteError> {
    match obj.get("source") {
        None | Some(Value::Null) => Ok(McpConfigSource::Workspace),
        Some(Value::String(s)) => match s.trim() {
            "user" => Ok(McpConfigSource::User),
            "workspace" => Ok(McpConfigSource::Workspace),
            other => Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                format!("{method}: invalid source '{other}' (expected 'workspace' or 'user')"),
            )),
        },
        Some(_) => Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: source must be 'workspace' or 'user'"),
        )),
    }
}

/// Enforces `additionalProperties: false` for all strict routes in `extension_mcp_agent_routes.rs`
/// matching `crates/cowork-protocol/src/ws_jsonrpc_schema.json` (`SRV-08`).
fn validate_strict_extension_route_keys(
    method: &str,
    obj: &Map<String, Value>,
) -> Result<(), JsonRpcLiteError> {
    let allowed: Option<&[&str]> = match method {
        "cowork/skills/catalog/read" | "cowork/skills/list" => Some(&["cwd"]),
        "cowork/skills/read"
        | "cowork/skills/disable"
        | "cowork/skills/enable"
        | "cowork/skills/delete" => Some(&["cwd", "skillName"]),
        "cowork/skills/install/preview" => Some(&["cwd", "sourceInput", "targetScope"]),
        "cowork/skills/install" => Some(&[
            "cwd",
            "sourceInput",
            "targetScope",
            "selectedSkillNames",
            "overwrite",
        ]),
        "cowork/skills/installation/read"
        | "cowork/skills/installation/enable"
        | "cowork/skills/installation/disable"
        | "cowork/skills/installation/delete"
        | "cowork/skills/installation/update"
        | "cowork/skills/installation/checkUpdate" => Some(&["cwd", "installationId"]),
        "cowork/skills/installation/copy" => Some(&["cwd", "installationId", "targetScope"]),
        "cowork/plugins/catalog/read" => Some(&["cwd"]),
        "cowork/plugins/read"
        | "cowork/plugins/enable"
        | "cowork/plugins/disable"
        | "cowork/plugins/delete"
        | "cowork/plugins/checkUpdate"
        | "cowork/plugins/update" => Some(&["cwd", "pluginId", "scope"]),
        "cowork/plugins/install/preview" | "cowork/plugins/install" => {
            Some(&["cwd", "sourceInput", "targetScope"])
        }
        "cowork/marketplaces/read" => Some(&["cwd"]),
        "cowork/marketplaces/detail" | "cowork/marketplaces/remove" => Some(&["cwd", "id"]),
        "cowork/marketplaces/add" => Some(&["cwd", "sourceInput", "ref", "marketplacePath"]),
        "cowork/mcp/list" | "cowork/mcp/servers/read" => Some(&["cwd"]),
        "cowork/mcp/server/upsert" => Some(&["cwd", "server", "source", "previousName"]),
        "cowork/mcp/server/delete" => Some(&["cwd", "name", "source"]),
        "cowork/mcp/server/setEnabled" => Some(&[
            "cwd",
            "name",
            "source",
            "enabled",
            "pluginId",
            "pluginScope",
        ]),
        "cowork/mcp/server/validate" | "cowork/mcp/server/auth/authorize" => {
            Some(&["cwd", "name", "source", "pluginId", "pluginScope"])
        }
        "cowork/mcp/server/auth/callback" => {
            Some(&["cwd", "name", "source", "code", "pluginId", "pluginScope"])
        }
        "cowork/mcp/server/auth/setApiKey" => {
            Some(&["cwd", "name", "source", "apiKey", "pluginId", "pluginScope"])
        }
        "cowork/session/agent/list" => Some(&["threadId"]),
        "cowork/session/agent/inspect"
        | "cowork/session/agent/resume"
        | "cowork/session/agent/close" => Some(&["threadId", "agentId"]),
        "cowork/session/agent/input/send" => Some(&["threadId", "agentId", "message", "interrupt"]),
        "cowork/session/agent/wait" => Some(&[
            "threadId",
            "agentIds",
            "timeoutMs",
            "mode",
            "includeFinalMessage",
            "includeReport",
        ]),
        "cowork/session/agent/spawn" => Some(&[
            "threadId",
            "message",
            "role",
            "profileRef",
            "model",
            "reasoningEffort",
            "nickname",
            "taskType",
            "contextMode",
            "briefing",
            "forkContext",
            "targetPaths",
            "includeParentTodos",
            "includeHarnessContext",
            "systemPromptSuffix",
        ]),
        _ => None,
    };
    if let Some(keys) = allowed {
        ensure_allowed_keys(method, obj, keys)?;
    }
    Ok(())
}

fn opt_str(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn req_str(method: &str, map: &Map<String, Value>, key: &str) -> Result<String, JsonRpcLiteError> {
    opt_str(map, key).ok_or_else(|| {
        JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: {key} is required"),
        )
    })
}

fn req_str_untrimmed(
    method: &str,
    map: &Map<String, Value>,
    key: &str,
) -> Result<String, JsonRpcLiteError> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                format!("{method}: {key} is required"),
            )
        })
}

fn plugin_mutation_invalidates_all_mcp(scope: Option<&str>) -> bool {
    // Omitted scope may target a user-scoped plugin, so invalidate every workspace cache.
    scope != Some("workspace")
}

fn mcp_set_enabled_invalidates_all(source: McpConfigSource, plugin_scope: Option<&str>) -> bool {
    source == McpConfigSource::User
        || (source == McpConfigSource::Plugin && plugin_mutation_invalidates_all_mcp(plugin_scope))
}

fn opt_plugin_scope(
    method: &str,
    map: &Map<String, Value>,
) -> Result<Option<String>, JsonRpcLiteError> {
    opt_plugin_scope_field(method, map, "scope")
}

fn opt_plugin_scope_field(
    method: &str,
    map: &Map<String, Value>,
    field: &str,
) -> Result<Option<String>, JsonRpcLiteError> {
    match map.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if matches!(s.as_str(), "workspace" | "user") => Ok(Some(s.clone())),
        Some(_) => Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: {field} must be 'workspace' or 'user'"),
        )),
    }
}

fn parse_mcp_source(method: &str, raw: &str) -> Result<McpConfigSource, JsonRpcLiteError> {
    match raw {
        "workspace" => Ok(McpConfigSource::Workspace),
        "user" => Ok(McpConfigSource::User),
        "plugin" => Ok(McpConfigSource::Plugin),
        "system" => Ok(McpConfigSource::System),
        _ => Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: invalid MCP source '{raw}'"),
        )),
    }
}

type McpLookupFields = (Option<McpConfigSource>, Option<String>, Option<String>);

fn parse_mcp_lookup(
    method: &str,
    map: &Map<String, Value>,
) -> Result<McpLookupFields, JsonRpcLiteError> {
    let source = match map.get("source") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(parse_mcp_source(method, s)?),
        Some(_) => {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                format!("{method}: source must be a string"),
            ));
        }
    };
    let plugin_id = opt_str(map, "pluginId");
    let plugin_scope = opt_plugin_scope_field(method, map, "pluginScope")?;
    Ok((source, plugin_id, plugin_scope))
}

/// Layers session `childModelRoutingMode` / `allowedChildModelRefs` / `preferredChildModelRef`
/// (or legacy `preferredChildModel`) overrides over the workspace routing, re-normalized against
/// the session's provider and model the same way config loading does.
pub(crate) fn apply_session_child_routing_overrides(
    cfg: &mut AgentConfig,
    overrides: &Map<String, Value>,
) {
    let mode = overrides
        .get("childModelRoutingMode")
        .and_then(Value::as_str)
        .and_then(ChildModelRoutingMode::parse);
    let allowed: Option<Vec<String>> = overrides
        .get("allowedChildModelRefs")
        .and_then(Value::as_array)
        .map(|refs| {
            refs.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        });
    let preferred = ["preferredChildModelRef", "preferredChildModel"]
        .iter()
        .find_map(|key| {
            overrides
                .get(*key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(str::to_owned);
    if mode.is_none() && allowed.is_none() && preferred.is_none() {
        return;
    }
    let routing = normalize_child_routing_config(
        cfg.provider,
        &cfg.model,
        mode.unwrap_or(cfg.child_model_routing_mode),
        Some(
            preferred
                .as_deref()
                .unwrap_or(&cfg.preferred_child_model_ref),
        ),
        Some(allowed.as_deref().unwrap_or(&cfg.allowed_child_model_refs)),
    );
    cfg.child_model_routing_mode = routing.child_model_routing_mode;
    cfg.preferred_child_model = routing.preferred_child_model;
    cfg.preferred_child_model_ref = routing.preferred_child_model_ref;
    cfg.allowed_child_model_refs = routing.allowed_child_model_refs;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_home_env_resolves_windows_sandbox_home_to_the_cowork_dir_once() {
        let home = PathBuf::from("/home/someone");
        let mut env = HashMap::new();
        insert_tool_home_env(&mut env, &home);
        assert_eq!(env.get("HOME").map(String::as_str), Some("/home/someone"));
        assert_eq!(
            env.get("COWORK_HOME_OVERRIDE").map(String::as_str),
            Some("/home/someone")
        );
        // Without `COWORK_WIN_SANDBOX_HOME`, sandbox detection appends `.cowork` to the override:
        // it must land on `~/.cowork`, never `~/.cowork/.cowork`.
        let sandbox_home = cowork_sandbox::windows_sandbox_home_for_platform(&env, "linux");
        assert_eq!(sandbox_home, home.join(".cowork"));
        let paths = get_ai_coworker_paths(Some(&home), &HashMap::new());
        assert_eq!(sandbox_home, paths.root_dir);
    }

    #[test]
    fn child_base_url_ignores_parent_top_level_override_for_other_providers() {
        let opts = json!({
            "baseUrl": "https://parent-proxy.example/v1",
            "anthropic": { "reasoningEffort": "high" },
            "google": { "baseUrl": "https://google-section.example" }
        });
        let opts = opts.as_object().unwrap();
        let env = HashMap::from([(
            "ANTHROPIC_BASE_URL".to_owned(),
            "https://anthropic-env.example".to_owned(),
        )]);

        // Same provider as the parent: the top-level override applies, as on the root turn.
        assert_eq!(
            child_provider_base_url(ProviderName::Openai, ProviderName::Openai, opts, &env)
                .as_deref(),
            Some("https://parent-proxy.example/v1")
        );
        // Another provider: never the parent's endpoint; its own section or env only.
        assert_eq!(
            child_provider_base_url(ProviderName::Anthropic, ProviderName::Openai, opts, &env)
                .as_deref(),
            Some("https://anthropic-env.example")
        );
        assert_eq!(
            child_provider_base_url(ProviderName::Google, ProviderName::Openai, opts, &env)
                .as_deref(),
            Some("https://google-section.example")
        );
        assert_eq!(
            child_provider_base_url(
                ProviderName::Anthropic,
                ProviderName::Openai,
                opts,
                &HashMap::new()
            ),
            None
        );
    }

    #[test]
    fn plugin_mutation_invalidates_all_mcp_unless_workspace_scoped() {
        assert!(plugin_mutation_invalidates_all_mcp(Some("user")));
        assert!(plugin_mutation_invalidates_all_mcp(None));
        assert!(!plugin_mutation_invalidates_all_mcp(Some("workspace")));
    }

    #[test]
    fn mcp_set_enabled_invalidates_all_for_user_and_non_workspace_plugins() {
        assert!(mcp_set_enabled_invalidates_all(McpConfigSource::User, None));
        assert!(mcp_set_enabled_invalidates_all(
            McpConfigSource::User,
            Some("workspace")
        ));
        assert!(mcp_set_enabled_invalidates_all(
            McpConfigSource::Plugin,
            Some("user")
        ));
        assert!(mcp_set_enabled_invalidates_all(
            McpConfigSource::Plugin,
            None
        ));
        assert!(!mcp_set_enabled_invalidates_all(
            McpConfigSource::Plugin,
            Some("workspace")
        ));
        assert!(!mcp_set_enabled_invalidates_all(
            McpConfigSource::Workspace,
            None
        ));
        assert!(!mcp_set_enabled_invalidates_all(
            McpConfigSource::Workspace,
            Some("user")
        ));
        assert!(!mcp_set_enabled_invalidates_all(
            McpConfigSource::System,
            None
        ));
    }
}
