//! Native Rust `claude-sdk` provider transport speaking Claude Code's bidirectional
//! `--input-format stream-json --output-format stream-json` NDJSON stdio protocol.

pub mod installer;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use cowork_config::{cowork_home, env_map_from_process};
use cowork_inference::{
    CanonicalMessage, ClaudeSdkModelUsageTotals, ContentBlock, ContinuationFingerprintInput,
    MediaKind, MediaSource, MessageRole, ModelTurnUsage, ProviderContinuationState,
    ProviderOpaqueMeta, ProviderTransportError, ReasoningStreamMode, StepBudget, StopReason,
    StreamEvent, TurnUsage, compute_continuation_fingerprint, filter_persisted_assistant_history,
    validate_continuation_state,
};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::codex_app_server::DynamicToolHandler;
use crate::credential_proxy::{CredentialBrokerProxy, UpstreamAuth, merge_loopback_no_proxy};
use crate::harness_mcp_bridge::{
    BridgedToolLookup, HarnessMcpBridge, bridged_tools_fingerprint_values,
    filter_bridged_harness_tools, render_harness_mcp_bridge_instructions,
};
use crate::managed_runtime::{
    MAX_STDIO_STDERR_LINE_BYTES, MAX_STDIO_STDOUT_LINE_BYTES, format_stderr_tail,
    kill_managed_process_tree, push_stderr_tail, read_bounded_line_into,
    read_bounded_line_lossy_truncated, spawn_managed_stdio_process,
};
use crate::native_permission_coordinator::{
    NativePermissionCoordinator, bridged_tool_may_mutate_filesystem,
    canonical_tool_accesses_filesystem, canonical_tool_mutates_filesystem,
};
use crate::transport::{
    ProviderStepRequest, ProviderStepResult, ProviderTransport, StreamEventCallback,
    candidate_continuation_splits, native_runtime_cwd, request_disables_all_tools,
};

pub use installer::{
    CLAUDE_SDK_MANAGED_VERSION, ClaudeSdkInstallOptions, ClaudeSdkProxyAuth,
    build_claude_sdk_spawn_env, claude_sdk_override_configured, claude_sdk_uses_oauth_token,
    install_claude_sdk, resolve_claude_sdk_home, resolve_claude_sdk_status,
    update_managed_claude_sdk,
};

const DEFAULT_ANTHROPIC_API_BASE_URL: &str = "https://api.anthropic.com";
/// How long a run that ended without a result waits for the stderr drain to catch the last lines.
const STDERR_DRAIN_GRACE: Duration = Duration::from_millis(250);

/// CLI-precedence inline settings passed to the managed `claude` subprocess so
/// repository/user hooks (`SessionStart`, `PreToolUse`, etc.), custom status lines,
/// file-suggestion commands, and auto-enabled project MCP servers cannot execute
/// outside Cowork's approval/sandbox boundary.
const CLAUDE_SDK_ISOLATED_SETTINGS_JSON: &str =
    r#"{"disableAllHooks":true,"enableAllProjectMcpServers":false}"#;

#[derive(Clone, Default)]
pub struct ClaudeSdkTransport {
    pub command_override: Option<(String, Vec<String>)>,
    pub env_override: Option<HashMap<String, String>>,
    pub tool_handler: Option<Arc<dyn DynamicToolHandler>>,
    pub install_options: Option<ClaudeSdkInstallOptions>,
    pub disable_tools: bool,
}

impl std::fmt::Debug for ClaudeSdkTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeSdkTransport")
            .field("command_override", &self.command_override)
            .field("has_env_override", &self.env_override.is_some())
            .field("has_tool_handler", &self.tool_handler.is_some())
            .field("disable_tools", &self.disable_tools)
            .finish()
    }
}

impl ClaudeSdkTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_env(env: HashMap<String, String>) -> Self {
        Self {
            env_override: Some(env),
            ..Self::default()
        }
    }

    pub fn with_env_and_handler(
        env: HashMap<String, String>,
        tool_handler: Option<Arc<dyn DynamicToolHandler>>,
    ) -> Self {
        Self {
            env_override: Some(env),
            tool_handler,
            ..Self::default()
        }
    }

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

    pub fn with_install_options(mut self, opts: ClaudeSdkInstallOptions) -> Self {
        self.install_options = Some(opts);
        self
    }
}

pub(crate) async fn ensure_claude_sdk_runtime_command(
    cowork_home_dir: &Path,
    env: &HashMap<String, String>,
    opts: &ClaudeSdkInstallOptions,
) -> Result<(String, Vec<String>), ProviderTransportError> {
    let status = resolve_claude_sdk_status(cowork_home_dir, env);
    let stale_managed = status.source == "managed" && status.pin_matches_current == Some(false);
    if !status.available || stale_managed {
        match install_claude_sdk(cowork_home_dir, CLAUDE_SDK_MANAGED_VERSION, false, opts).await {
            Ok(installed) => {
                return Ok((installed.command.to_string_lossy().into_owned(), Vec::new()));
            }
            Err(err) if status.available => {
                tracing::warn!(
                    "[claude-sdk] could not update the managed runtime to {CLAUDE_SDK_MANAGED_VERSION}; using installed runtime: {err}"
                );
            }
            Err(err) => {
                return Err(ProviderTransportError::protocol(format!(
                    "Failed to install the Cowork-managed Claude SDK runtime {CLAUDE_SDK_MANAGED_VERSION}: {err}"
                )));
            }
        }
    }
    match status.command {
        Some(command) => Ok((command, status.args.unwrap_or_default())),
        None => Err(ProviderTransportError::protocol(status.message)),
    }
}

fn claude_sdk_effort(provider_options: &Map<String, Value>) -> Option<&'static str> {
    let section = provider_options
        .get("claude-sdk")
        .and_then(Value::as_object);
    let raw = section
        .and_then(|s| s.get("reasoningEffort").or_else(|| s.get("effort")))
        .or_else(|| {
            provider_options
                .get("reasoningEffort")
                .or_else(|| provider_options.get("effort"))
        })
        .and_then(Value::as_str)?
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "none" | "off" | "dynamic" => None,
        "minimal" | "light" | "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" => Some("xhigh"),
        "max" => Some("max"),
        _ => None,
    }
}

/// `none` / `off` disables extended thinking. Claude Code has no `--effort` value for that, so
/// the subprocess gets `MAX_THINKING_TOKENS=0` (honoured on the Anthropic API for every model in
/// `config/models/claude-sdk`).
fn claude_sdk_thinking_disabled(provider_options: &Map<String, Value>) -> bool {
    let section = provider_options
        .get("claude-sdk")
        .and_then(Value::as_object);
    section
        .and_then(|s| s.get("reasoningEffort").or_else(|| s.get("effort")))
        .or_else(|| {
            provider_options
                .get("reasoningEffort")
                .or_else(|| provider_options.get("effort"))
        })
        .and_then(Value::as_str)
        .map(|raw| raw.trim().to_ascii_lowercase())
        .is_some_and(|raw| matches!(raw.as_str(), "none" | "off"))
}

/// Maps a native Claude Code tool name (from `can_use_tool`) to Cowork's canonical built-in tool
/// identifier so profile allowlists (`authorized_tool_names`) apply uniformly.
fn claude_native_tool_canonical_name(tool_name: &str) -> Option<&'static str> {
    let trimmed = tool_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("mcp__") || lower.starts_with("mcp_") {
        return Some("mcpCall");
    }
    match lower.as_str() {
        "bash" | "shell" => Some("bash"),
        "read" | "ls" | "notebookread" => Some("read"),
        "write" => Some("write"),
        "edit" | "multiedit" | "notebookedit" => Some("edit"),
        "glob" => Some("glob"),
        "grep" => Some("grep"),
        "webfetch" => Some("webFetch"),
        "websearch" => Some("webSearch"),
        "askuserquestion" => Some("AskUserQuestion"),
        "todowrite" | "todoread" => Some("todoWrite"),
        "skill" => Some("skill"),
        "task" | "agent" => Some("spawnAgent"),
        _ => None,
    }
}

/// Known native Claude Code tools checked against `--disallowedTools` for defense-in-depth
/// alongside the authoritative runtime `can_use_tool` allowlist gate.
const CLAUDE_NATIVE_TOOLS: &[&str] = &[
    "Bash",
    "Read",
    "Write",
    "Edit",
    "MultiEdit",
    "NotebookEdit",
    "NotebookRead",
    "Glob",
    "Grep",
    "LS",
    "WebFetch",
    "WebSearch",
    "TodoWrite",
    "Task",
    "Agent",
    "Skill",
    "AskUserQuestion",
];

fn allowlist_contains_tool(allowlist: &[String], candidate: &str) -> bool {
    allowlist
        .iter()
        .any(|allowed| allowed.trim().eq_ignore_ascii_case(candidate))
}

fn claude_disallowed_native_tools(authorized_tool_names: &[String]) -> Vec<&'static str> {
    CLAUDE_NATIVE_TOOLS
        .iter()
        .copied()
        .filter(|&native| {
            if native == "WebFetch" {
                // Provider-native WebFetch resolves DNS outside Cowork's pinned HTTP client;
                // always disable it so URL fetches route through Cowork's bridged `webFetch` tool.
                return true;
            }
            let canonical_allowed = claude_native_tool_canonical_name(native)
                .is_some_and(|canon| allowlist_contains_tool(authorized_tool_names, canon));
            let direct_allowed = allowlist_contains_tool(authorized_tool_names, native);
            !(canonical_allowed || direct_allowed)
        })
        .collect()
}

fn claude_bridged_tool_if_authorized<'a>(
    req_body: &Value,
    tools_disabled: bool,
    authorized_tool_names: Option<&[String]>,
    lookup: Option<&'a BridgedToolLookup>,
) -> Option<&'a str> {
    if tools_disabled {
        return None;
    }
    if let Some(input) = req_body.get("input")
        && !input.is_null()
        && !input.is_object()
    {
        return None;
    }
    let tool_name = req_body
        .get("tool_name")
        .or_else(|| req_body.get("toolName"))
        .or_else(|| req_body.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let canonical = lookup?.resolve_claude_tool(tool_name)?;
    if let Some(allowlist) = authorized_tool_names
        && !allowlist_contains_tool(allowlist, canonical)
    {
        return None;
    }
    Some(canonical)
}

fn claude_request_tool_name(req_body: &Value) -> Option<&str> {
    req_body
        .get("tool_name")
        .or_else(|| req_body.get("toolName"))
        .or_else(|| req_body.get("name"))
        .and_then(Value::as_str)
}

/// Everything one `can_use_tool` decision needs, detached from the stdout read loop.
struct ClaudeCanUseToolDecision {
    tool_handler: Option<Arc<dyn DynamicToolHandler>>,
    tools_disabled: bool,
    authorized_tool_names: Arc<Option<Vec<String>>>,
    mcp_lookup: Option<Arc<BridgedToolLookup>>,
    coordinator: Arc<NativePermissionCoordinator>,
}

impl ClaudeCanUseToolDecision {
    /// `(approved, deny_message)`. Native filesystem tools are decided one at a time and only
    /// once every earlier approved mutation has produced its `tool_result`, so a later call is
    /// never validated against filesystem state an in-flight call is about to change.
    async fn decide(&self, req_body: &Value) -> (bool, String) {
        let authorized = self.authorized_tool_names.as_deref();
        if self.tool_handler.is_some()
            && let Some(bridged_canonical) = claude_bridged_tool_if_authorized(
                req_body,
                self.tools_disabled,
                authorized,
                self.mcp_lookup.as_deref(),
            )
        {
            if bridged_tool_may_mutate_filesystem(bridged_canonical) {
                let Some(id) = req_body
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                else {
                    return (
                        false,
                        "Tool execution denied: the native runtime did not identify this bridged mutating tool call."
                            .to_owned(),
                    );
                };
                let _serialization_permit = self.coordinator.begin_filesystem_decision().await;
                if !self.coordinator.track_mutation(Some(id)).await {
                    return (
                        false,
                        "Tool execution denied: the native runtime did not identify this bridged mutating tool call."
                            .to_owned(),
                    );
                }
            }
            return (true, String::new());
        }
        let canonical =
            claude_request_tool_name(req_body).and_then(claude_native_tool_canonical_name);
        if !canonical.is_some_and(canonical_tool_accesses_filesystem) {
            return self.validate_and_approve(req_body).await;
        }
        let mutates = canonical.is_some_and(canonical_tool_mutates_filesystem);
        let tool_use_id = req_body
            .get("tool_use_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());
        if mutates && tool_use_id.is_none() {
            // Completion cannot be correlated, so the call could not be serialized: fail closed
            // without prompting.
            return (
                false,
                "Tool execution denied: the native runtime did not identify this filesystem tool call."
                    .to_owned(),
            );
        }
        let _serialization_permit = self.coordinator.begin_filesystem_decision().await;
        let (approved, deny_message) = self.validate_and_approve(req_body).await;
        if approved && mutates {
            self.coordinator.track_mutation(tool_use_id).await;
        }
        (approved, deny_message)
    }

    async fn validate_and_approve(&self, req_body: &Value) -> (bool, String) {
        if let Err(reason) = claude_tool_is_authorized(
            req_body,
            self.tools_disabled,
            self.authorized_tool_names.as_deref(),
        ) {
            return (false, reason);
        }
        let ok = match &self.tool_handler {
            Some(handler) => {
                handler
                    .request_approval("claude/can_use_tool", req_body)
                    .await
            }
            None => false,
        };
        (
            ok,
            "Tool execution denied by Cowork approval policy.".to_owned(),
        )
    }
}

fn claude_can_use_tool_reply(
    req_id: &str,
    req_body: &Value,
    approved: bool,
    deny_message: &str,
) -> Value {
    let response = if approved {
        json!({
            "behavior": "allow",
            "updatedInput": req_body.get("input").cloned().unwrap_or_else(|| json!({})),
        })
    } else {
        json!({ "behavior": "deny", "message": deny_message })
    };
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": req_id,
            "response": response,
        }
    })
}

fn claude_tool_is_authorized(
    req_body: &Value,
    tools_disabled: bool,
    authorized_tool_names: Option<&[String]>,
) -> Result<(), String> {
    if tools_disabled {
        return Err("Tools are disabled for this turn.".to_owned());
    }
    let tool_name = req_body
        .get("tool_name")
        .or_else(|| req_body.get("toolName"))
        .or_else(|| req_body.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Tool execution denied: missing native tool name.".to_owned())?;
    if let Some(input) = req_body.get("input")
        && !input.is_null()
        && !input.is_object()
    {
        return Err(format!(
            "Tool '{tool_name}' execution denied: native tool input must be a JSON object."
        ));
    }
    if claude_native_tool_canonical_name(tool_name) == Some("webFetch") {
        return Err(format!(
            "Native tool '{tool_name}' is disabled because provider-native HTTP clients cannot enforce Cowork's DNS-pinned SSRF protection; use Cowork's bridged webFetch tool instead."
        ));
    }
    let Some(allowlist) = authorized_tool_names else {
        return Ok(());
    };
    if allowlist.is_empty() {
        return Err(format!(
            "Tool '{tool_name}' is not allowed by this session's tool policy."
        ));
    }
    let allowed = allowlist_contains_tool(allowlist, tool_name)
        || claude_native_tool_canonical_name(tool_name)
            .is_some_and(|canon| allowlist_contains_tool(allowlist, canon));
    if allowed {
        Ok(())
    } else {
        Err(format!(
            "Tool '{tool_name}' is not allowed by this session's tool policy."
        ))
    }
}

fn push_claude_history_prefix(blocks: &mut Vec<Value>, prior: &[CanonicalMessage]) {
    let mut pending_text = String::new();
    let mut wrote_header = false;
    let mut has_prior_content = false;

    let ensure_header = |buf: &mut String, wrote_header: &mut bool| {
        if !*wrote_header {
            buf.push_str("Prior conversation context:\n");
            *wrote_header = true;
        }
    };

    for msg in prior {
        let role = match msg.role {
            MessageRole::User => "User",
            MessageRole::Assistant => "Assistant",
            MessageRole::Tool => "Tool",
            MessageRole::System | MessageRole::Developer => "System",
        };
        let mut msg_has_prefix = false;
        let mut wrote_text_since_image = false;

        for block in &msg.content {
            match block {
                ContentBlock::Text { text, .. } if !text.trim().is_empty() => {
                    ensure_header(&mut pending_text, &mut wrote_header);
                    if !msg_has_prefix {
                        if has_prior_content && !pending_text.is_empty() {
                            pending_text.push_str("\n\n");
                        }
                        pending_text.push_str(role);
                        pending_text.push_str(": ");
                        msg_has_prefix = true;
                    } else if wrote_text_since_image {
                        pending_text.push('\n');
                    }
                    pending_text.push_str(text.trim());
                    wrote_text_since_image = true;
                    has_prior_content = true;
                }
                ContentBlock::ToolResult {
                    tool_name,
                    content,
                    is_error,
                    ..
                } => {
                    let rendered = serde_json::to_string(content).unwrap_or_default();
                    if !rendered.is_empty() {
                        ensure_header(&mut pending_text, &mut wrote_header);
                        if !msg_has_prefix {
                            if has_prior_content && !pending_text.is_empty() {
                                pending_text.push_str("\n\n");
                            }
                            pending_text.push_str(role);
                            pending_text.push_str(": ");
                            msg_has_prefix = true;
                        } else if wrote_text_since_image {
                            pending_text.push('\n');
                        }
                        pending_text.push_str(&format!(
                            "[tool_result {} (error={})]: {}",
                            tool_name.as_deref().unwrap_or("tool"),
                            is_error,
                            rendered
                        ));
                        wrote_text_since_image = true;
                        has_prior_content = true;
                    }
                }
                ContentBlock::Media {
                    kind: MediaKind::Image,
                    source: MediaSource::Base64 { data, mime_type },
                    ..
                } => {
                    ensure_header(&mut pending_text, &mut wrote_header);
                    if !msg_has_prefix {
                        if has_prior_content && !pending_text.is_empty() {
                            pending_text.push_str("\n\n");
                        }
                        pending_text.push_str(role);
                        pending_text.push(':');
                        msg_has_prefix = true;
                    }
                    if !pending_text.is_empty() {
                        blocks.push(json!({
                            "type": "text",
                            "text": std::mem::take(&mut pending_text),
                        }));
                    }
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": mime_type,
                            "data": data,
                        }
                    }));
                    wrote_text_since_image = false;
                    has_prior_content = true;
                }
                _ => {}
            }
        }
    }

    if has_prior_content {
        if !pending_text.is_empty() {
            pending_text.push_str("\n\n");
        }
        pending_text.push_str("Latest user message:");
        blocks.push(json!({
            "type": "text",
            "text": pending_text,
        }));
    }
}

fn build_claude_user_content(messages: &[CanonicalMessage], include_history: bool) -> Vec<Value> {
    let mut blocks = Vec::new();
    if include_history && messages.len() > 1 {
        push_claude_history_prefix(&mut blocks, &messages[..messages.len() - 1]);
    }

    let tail: &[CanonicalMessage] = if include_history {
        messages.last().map(std::slice::from_ref).unwrap_or(&[])
    } else {
        messages
    };

    for msg in tail {
        for block in &msg.content {
            match block {
                ContentBlock::Text { text, .. } if !text.is_empty() => {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                ContentBlock::Media {
                    kind: MediaKind::Image,
                    source: MediaSource::Base64 { data, mime_type },
                    ..
                } => {
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": mime_type,
                            "data": data,
                        }
                    }));
                }
                ContentBlock::ToolResult {
                    tool_name,
                    content,
                    is_error,
                    ..
                } => {
                    let rendered = serde_json::to_string(content).unwrap_or_default();
                    if !rendered.is_empty() {
                        blocks.push(json!({
                            "type": "text",
                            "text": format!(
                                "[tool_result {} (error={})]: {}",
                                tool_name.as_deref().unwrap_or("tool"),
                                is_error,
                                rendered
                            )
                        }));
                    }
                }
                _ => {}
            }
        }
    }
    blocks
}

fn claude_fingerprint(
    request: &ProviderStepRequest,
    wire_bridged_tools: &[Value],
    prefix: &[CanonicalMessage],
    disable_tools: bool,
) -> String {
    let mut safe_opts = Map::new();
    if let Some(effort) = claude_sdk_effort(&request.provider_options) {
        safe_opts.insert("reasoningEffort".into(), Value::String(effort.to_owned()));
    }
    if claude_sdk_thinking_disabled(&request.provider_options) {
        safe_opts.insert("thinkingDisabled".into(), Value::Bool(true));
    }
    if disable_tools || request_disables_all_tools(&request.provider_options) {
        safe_opts.insert("toolsDisabled".into(), Value::Bool(true));
    }
    compute_continuation_fingerprint(&ContinuationFingerprintInput {
        provider: "claude-sdk",
        model_id: &request.model_id,
        system_prompt: &request.system_prompt,
        tools: wire_bridged_tools,
        authorized_tool_names: request.authorized_tool_names.as_deref(),
        canonical_prefix: prefix,
        stream_options: &safe_opts,
    })
}

fn resolve_resume_session<'a>(
    request: &'a ProviderStepRequest,
    wire_bridged_tools: &[Value],
    disable_tools: bool,
) -> Option<(&'a str, usize)> {
    let cont = request.continuation.as_ref()?;
    let ProviderContinuationState::ClaudeSdk {
        session_id,
        request_fingerprint: Some(_),
        ..
    } = cont
    else {
        return None;
    };
    for (prefix, delta) in candidate_continuation_splits(&request.messages) {
        let fp = claude_fingerprint(request, wire_bridged_tools, prefix, disable_tools);
        if validate_continuation_state(Some(cont), "claude-sdk", &request.model_id, &fp).is_some()
            && !delta.is_empty()
        {
            return Some((session_id.as_str(), prefix.len()));
        }
    }
    None
}

fn parse_claude_usage(usage_val: &Value) -> TurnUsage {
    turn_usage_from_totals(&claude_usage_totals(usage_val))
}

/// Raw token counts of a Messages API `usage` object (Claude Code's main-loop `usage`).
fn claude_usage_totals(usage_val: &Value) -> ClaudeSdkModelUsageTotals {
    let field = |key: &str| usage_val.get(key).and_then(Value::as_u64).unwrap_or(0);
    ClaudeSdkModelUsageTotals {
        input_tokens: field("input_tokens"),
        output_tokens: field("output_tokens"),
        cache_read_input_tokens: field("cache_read_input_tokens"),
        cache_creation_input_tokens: field("cache_creation_input_tokens"),
    }
}

fn turn_usage_from_totals(t: &ClaudeSdkModelUsageTotals) -> TurnUsage {
    let prompt = t
        .input_tokens
        .saturating_add(t.cache_read_input_tokens)
        .saturating_add(t.cache_creation_input_tokens);
    TurnUsage {
        prompt_tokens: prompt,
        completion_tokens: t.output_tokens,
        total_tokens: prompt.saturating_add(t.output_tokens),
        cached_prompt_tokens: (t.cache_read_input_tokens > 0).then_some(t.cache_read_input_tokens),
        cache_write_prompt_tokens: (t.cache_creation_input_tokens > 0)
            .then_some(t.cache_creation_input_tokens),
        reasoning_output_tokens: None,
        estimated_cost_usd: None,
    }
}

/// Per-model token counts, keyed by the model name Claude Code reports.
type ClaudeModelTotals = BTreeMap<String, ClaudeSdkModelUsageTotals>;

/// Reads the result message's per-model `modelUsage`, which (unlike the main-loop `usage`) also
/// covers subagent and compaction calls. The totals are cumulative for the Claude Code session:
/// a `--resume` run starts from the session's earlier totals, so a resumed run is charged only
/// their growth (see [`claude_resumed_run_totals`]).
fn parse_claude_model_usage_totals(model_usage: &Value) -> Option<ClaudeModelTotals> {
    let models = model_usage.as_object().filter(|m| !m.is_empty())?;
    let field = |entry: &Value, key: &str| entry.get(key).and_then(Value::as_u64).unwrap_or(0);
    Some(
        models
            .iter()
            .map(|(name, entry)| {
                let totals = ClaudeSdkModelUsageTotals {
                    input_tokens: field(entry, "inputTokens"),
                    output_tokens: field(entry, "outputTokens"),
                    cache_read_input_tokens: field(entry, "cacheReadInputTokens"),
                    cache_creation_input_tokens: field(entry, "cacheCreationInputTokens"),
                };
                (name.clone(), totals)
            })
            .collect(),
    )
}

/// The `modelUsage` key of the request model. Claude Code keys `modelUsage` by the model it
/// called: the `--model` id, possibly with a dated or context-window suffix.
fn claude_primary_model_key<'a>(
    totals: &'a ClaudeModelTotals,
    primary_model: &str,
) -> Option<&'a str> {
    if let Some((key, _)) = totals.get_key_value(primary_model) {
        return Some(key);
    }
    let mut suffixed = totals.keys().filter(|key| {
        key.strip_prefix(primary_model)
            .is_some_and(|rest| rest.starts_with('-') || rest.starts_with('['))
    });
    match (suffixed.next(), suffixed.next()) {
        (Some(key), None) => Some(key),
        _ => None,
    }
}

/// What a resumed run added to the session's cumulative `modelUsage` totals.
///
/// Claude Code restores the session's earlier totals on `--resume`, so the run's usage is the
/// growth over `baseline`, the totals stored at the end of the previous run, and a model first
/// used in this run counts in full. When a stored model's count shrank or the model is gone,
/// Claude Code started the count over instead of restoring it, so `current` is this run's usage
/// alone and is charged as is. Either way the request model's share never drops below the run's
/// own main-loop `usage`, which is this run's alone.
fn claude_resumed_run_totals(
    current: &ClaudeModelTotals,
    baseline: &ClaudeModelTotals,
    main_loop: ClaudeSdkModelUsageTotals,
    primary_model: &str,
) -> ClaudeModelTotals {
    let restored = baseline.iter().all(|(model, before)| {
        current.get(model).is_some_and(|now| {
            now.input_tokens >= before.input_tokens
                && now.output_tokens >= before.output_tokens
                && now.cache_read_input_tokens >= before.cache_read_input_tokens
                && now.cache_creation_input_tokens >= before.cache_creation_input_tokens
        })
    });
    let mut run: ClaudeModelTotals = if restored {
        current
            .iter()
            .map(|(model, now)| {
                let before = baseline.get(model).copied().unwrap_or_default();
                let grown = ClaudeSdkModelUsageTotals {
                    input_tokens: now.input_tokens - before.input_tokens,
                    output_tokens: now.output_tokens - before.output_tokens,
                    cache_read_input_tokens: now.cache_read_input_tokens
                        - before.cache_read_input_tokens,
                    cache_creation_input_tokens: now.cache_creation_input_tokens
                        - before.cache_creation_input_tokens,
                };
                (model.clone(), grown)
            })
            .collect()
    } else {
        current.clone()
    };
    let primary_key = claude_primary_model_key(current, primary_model).or_else(|| {
        match current.keys().collect::<Vec<_>>()[..] {
            [only] => Some(only.as_str()),
            _ => None,
        }
    });
    if let Some(key) = primary_key {
        let share = run.entry(key.to_owned()).or_default();
        share.input_tokens = share.input_tokens.max(main_loop.input_tokens);
        share.output_tokens = share.output_tokens.max(main_loop.output_tokens);
        share.cache_read_input_tokens = share
            .cache_read_input_tokens
            .max(main_loop.cache_read_input_tokens);
        share.cache_creation_input_tokens = share
            .cache_creation_input_tokens
            .max(main_loop.cache_creation_input_tokens);
    }
    run.retain(|_, t| *t != ClaudeSdkModelUsageTotals::default());
    run
}

/// Sums per-model counts and, when more than one model ran, returns each model's share with the
/// request model's share listed under `primary_model`. The split is left empty when no entry is
/// recognisably the request model, so the sum is then attributed to it as a whole.
fn claude_model_usage_split(
    totals: &ClaudeModelTotals,
    primary_model: &str,
) -> Option<(TurnUsage, Vec<ModelTurnUsage>)> {
    if totals.is_empty() {
        return None;
    }
    let mut sum = ClaudeSdkModelUsageTotals::default();
    for t in totals.values() {
        sum.input_tokens = sum.input_tokens.saturating_add(t.input_tokens);
        sum.output_tokens = sum.output_tokens.saturating_add(t.output_tokens);
        sum.cache_read_input_tokens = sum
            .cache_read_input_tokens
            .saturating_add(t.cache_read_input_tokens);
        sum.cache_creation_input_tokens = sum
            .cache_creation_input_tokens
            .saturating_add(t.cache_creation_input_tokens);
    }
    let total = turn_usage_from_totals(&sum);
    if totals.len() < 2 {
        return Some((total, Vec::new()));
    }
    let Some(primary_key) = claude_primary_model_key(totals, primary_model) else {
        return Some((total, Vec::new()));
    };
    let per_model = totals
        .iter()
        .map(|(name, t)| ModelTurnUsage {
            model: if name == primary_key {
                primary_model.to_owned()
            } else {
                name.clone()
            },
            usage: turn_usage_from_totals(t),
        })
        .collect();
    Some((total, per_model))
}

/// Maps a Claude Code `result` message to a canonical stop reason. `stop_reason` is the final
/// Messages API stop reason; `error_max_turns` is the agent loop's own turn limit.
fn claude_result_stop_reason(result: &Value) -> StopReason {
    if result.get("subtype").and_then(Value::as_str) == Some("error_max_turns") {
        return StopReason::Length;
    }
    match result.get("stop_reason").and_then(Value::as_str) {
        Some("max_tokens" | "model_context_window_exceeded") => StopReason::Length,
        Some("refusal") => StopReason::Error,
        _ => StopReason::Stop,
    }
}

/// Whether a resumed run failed because Claude Code could not find the stored session
/// transcript (for example after `claude purge` or a config-dir reset).
fn claude_resume_target_missing(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    lower.contains("no conversation found")
        || (lower.contains("session") && lower.contains("not found"))
}

/// Failure of one Claude Code run. `stale_resume` marks a `--resume` run that failed before any
/// output because the stored session is gone, so the caller can retry with full history replay.
struct ClaudeAttemptError {
    error: ProviderTransportError,
    stale_resume: bool,
}

impl From<ProviderTransportError> for ClaudeAttemptError {
    fn from(error: ProviderTransportError) -> Self {
        Self {
            error,
            stale_resume: false,
        }
    }
}

/// Private (`0600`) temp file holding the appended system prompt, so the prompt never appears on
/// the command line (`ps`, Windows' 32K command-line limit). Removed on drop.
struct ClaudePromptFile {
    path: PathBuf,
}

impl ClaudePromptFile {
    fn write(dir: &Path, contents: &str) -> Result<Self, String> {
        use std::io::Write as _;
        std::fs::create_dir_all(dir).map_err(|e| {
            format!(
                "Failed to create Claude SDK prompt dir {}: {e}",
                dir.display()
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let path = dir.join(format!("system-prompt-{}.md", Uuid::new_v4()));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&path).map_err(|e| {
            format!(
                "Failed to create Claude SDK system prompt file {}: {e}",
                path.display()
            )
        })?;
        let prompt_file = Self { path };
        file.write_all(contents.as_bytes())
            .and_then(|()| file.flush())
            .map_err(|e| {
                format!(
                    "Failed to write Claude SDK system prompt file {}: {e}",
                    prompt_file.path.display()
                )
            })?;
        Ok(prompt_file)
    }
}

impl Drop for ClaudePromptFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Default)]
struct StreamBlockState {
    kind: String,
    tool_id: String,
    tool_name: String,
    tool_input_json: String,
    text_buf: String,
    thinking_buf: String,
    text_block_index: usize,
    stream_id: String,
}

/// Tracks whether the current Claude Code assistant message already emitted text via streaming
/// `text_delta` events so multi-message turns do not drop later assistant messages that arrive
/// only as complete `"assistant"` snapshots, while avoiding duplicating streamed text.
#[derive(Default)]
struct ClaudeAssistantTextTracker {
    streamed_text_in_current_message: bool,
    current_message_id: Option<String>,
}

impl ClaudeAssistantTextTracker {
    fn on_message_start(&mut self, message_id: Option<&str>) {
        self.streamed_text_in_current_message = false;
        self.current_message_id = message_id.map(ToOwned::to_owned);
    }

    fn on_text_delta(&mut self) {
        self.streamed_text_in_current_message = true;
    }

    fn on_user_message(&mut self) {
        self.streamed_text_in_current_message = false;
        self.current_message_id = None;
    }

    /// Returns `true` when fallback text from an `"assistant"` snapshot should be emitted.
    fn should_emit_assistant_fallback(&mut self, message_id: Option<&str>) -> bool {
        if let Some(id) = message_id {
            if self.current_message_id.as_deref() != Some(id) {
                if self.current_message_id.is_some() {
                    self.streamed_text_in_current_message = false;
                }
                self.current_message_id = Some(id.to_owned());
            }
            !self.streamed_text_in_current_message
        } else {
            let should_emit = !self.streamed_text_in_current_message;
            self.streamed_text_in_current_message = false;
            self.current_message_id = None;
            should_emit
        }
    }
}

fn parse_claude_tool_input_json(raw_json: &str) -> Result<Map<String, Value>, String> {
    if raw_json.trim().is_empty() {
        return Ok(Map::new());
    }
    serde_json::from_str::<Map<String, Value>>(raw_json).map_err(|err| err.to_string())
}

fn build_claude_sdk_args(
    base_args: Vec<String>,
    request: &ProviderStepRequest,
    resume_session_id: Option<&str>,
    tools_disabled: bool,
    system_prompt_path: Option<&Path>,
    mcp_config_path: Option<&Path>,
    client_login: bool,
) -> Vec<String> {
    let mut args = base_args;
    args.push("--print".to_owned());
    if !client_login && !claude_sdk_uses_oauth_token(request.api_key.as_deref()) {
        // Bare mode skips all auto-discovery of project/user hooks, `CLAUDE.md`, skills,
        // custom commands, subagents, installed plugins, auto-memory, and `.mcp.json`. It
        // intentionally ignores OAuth credentials (`CLAUDE_CODE_OAUTH_TOKEN`), so OAuth runs
        // rely on the setting-source restriction below instead.
        args.push("--bare".to_owned());
    }
    // Client sign-in uses the normal profile but no settings sources. Explicit credentials
    // allow only the user scope inside Cowork's isolated CLAUDE_CONFIG_DIR. In either case,
    // untrusted repository `project` (`.claude/settings.json`, `CLAUDE.md`, project
    // skills/agents) and `local` (`.claude/settings.local.json`) settings are never loaded,
    // paired with CLI-precedence `disableAllHooks`, an explicit `default` permission mode (which
    // overrides any `defaultMode`), `--strict-mcp-config`, and `--disable-slash-commands`.
    args.extend([
        "--setting-sources".to_owned(),
        if client_login { "" } else { "user" }.to_owned(),
        "--permission-mode".to_owned(),
        "default".to_owned(),
        "--settings".to_owned(),
        CLAUDE_SDK_ISOLATED_SETTINGS_JSON.to_owned(),
        "--strict-mcp-config".to_owned(),
    ]);
    if let Some(cfg_path) = mcp_config_path {
        args.push("--mcp-config".to_owned());
        args.push(cfg_path.to_string_lossy().into_owned());
    }
    args.extend([
        "--disable-slash-commands".to_owned(),
        "--input-format".to_owned(),
        "stream-json".to_owned(),
        "--output-format".to_owned(),
        "stream-json".to_owned(),
        "--verbose".to_owned(),
        "--include-partial-messages".to_owned(),
        "--permission-prompt-tool".to_owned(),
        "stdio".to_owned(),
        "--model".to_owned(),
        request.model_id.clone(),
    ]);
    if let Some(effort) = claude_sdk_effort(&request.provider_options) {
        args.push("--effort".to_owned());
        args.push(effort.to_owned());
    }
    if let Some(session_id) = resume_session_id {
        args.push("--resume".to_owned());
        args.push(session_id.to_owned());
    }
    if let Some(prompt_path) = system_prompt_path {
        args.push("--append-system-prompt-file".to_owned());
        args.push(prompt_path.to_string_lossy().into_owned());
    }
    if tools_disabled || request.authorized_tool_names.as_deref() == Some(&[]) {
        args.push("--tools".to_owned());
        args.push(String::new());
    } else {
        let disallowed = match request.authorized_tool_names.as_deref() {
            Some(allowlist) => claude_disallowed_native_tools(allowlist),
            None => vec!["WebFetch"],
        };
        if !disallowed.is_empty() {
            args.push("--disallowedTools".to_owned());
            args.push(disallowed.join(","));
        }
    }
    args
}

#[async_trait]
impl ProviderTransport for ClaudeSdkTransport {
    async fn stream_step(
        &self,
        request: ProviderStepRequest,
        budget: &StepBudget,
        on_event: &mut StreamEventCallback<'_>,
    ) -> Result<ProviderStepResult, ProviderTransportError> {
        match self
            .stream_step_attempt(&request, budget, on_event, true)
            .await
        {
            Err(ClaudeAttemptError {
                error,
                stale_resume: true,
            }) => {
                tracing::warn!(
                    "[claude-sdk] stored session could not be resumed ({}); replaying full history",
                    error.message
                );
                self.stream_step_attempt(&request, budget, on_event, false)
                    .await
                    .map_err(|e| e.error)
            }
            other => other.map_err(|e| e.error),
        }
    }
}

impl ClaudeSdkTransport {
    async fn stream_step_attempt(
        &self,
        request: &ProviderStepRequest,
        budget: &StepBudget,
        on_event: &mut StreamEventCallback<'_>,
        allow_resume: bool,
    ) -> Result<ProviderStepResult, ClaudeAttemptError> {
        let env = self
            .env_override
            .clone()
            .unwrap_or_else(env_map_from_process);
        let cw_home = cowork_home(&env);

        let cwd = native_runtime_cwd(&request.provider_options)?;
        let login = if self.command_override.is_none()
            && request
                .api_key
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
        {
            crate::native_login::detect(
                cowork_config::ProviderName::ClaudeSdk,
                &cw_home,
                &env,
                std::slice::from_ref(&cwd),
                false,
            )
            .await
        } else {
            None
        };
        let (command, base_args) = match &self.command_override {
            Some((cmd, args)) => (cmd.clone(), args.clone()),
            None if let Some(client) = &login => (client.command.clone(), client.args.clone()),
            None => {
                let opts = self
                    .install_options
                    .clone()
                    .unwrap_or_else(|| ClaudeSdkInstallOptions::from_env(&env));
                ensure_claude_sdk_runtime_command(&cw_home, &env, &opts).await?
            }
        };

        let tools_disabled =
            self.disable_tools || request_disables_all_tools(&request.provider_options);
        let bridged_tools = if self.tool_handler.is_some() {
            filter_bridged_harness_tools(
                &request.tools,
                request.authorized_tool_names.as_deref(),
                tools_disabled,
            )
        } else {
            Vec::new()
        };
        let wire_bridged_tools = bridged_tools_fingerprint_values(&bridged_tools);

        let resume_plan = if allow_resume {
            resolve_resume_session(request, &wire_bridged_tools, self.disable_tools)
        } else {
            None
        };
        let user_blocks = match resume_plan {
            Some((_, delta_start)) => {
                build_claude_user_content(&request.messages[delta_start..], false)
            }
            None => build_claude_user_content(&request.messages, true),
        };
        if user_blocks.is_empty() {
            return Err(ProviderTransportError::protocol(
                "Claude SDK runtime requires a user message.",
            )
            .into());
        }

        let permission_coordinator = Arc::new(NativePermissionCoordinator::default());
        let mut mcp_bridge = if !bridged_tools.is_empty()
            && let Some(handler) = self.tool_handler.clone()
        {
            Some(
                HarnessMcpBridge::start(
                    bridged_tools.clone(),
                    handler,
                    Some(Arc::clone(&permission_coordinator)),
                )
                .await
                .map_err(ProviderTransportError::protocol)?,
            )
        } else {
            None
        };
        let mcp_lookup = mcp_bridge.as_ref().map(HarnessMcpBridge::lookup);
        let mcp_config_path = match mcp_bridge.as_mut() {
            Some(bridge) => Some(
                bridge
                    .write_claude_mcp_config_file(&resolve_claude_sdk_home(&cw_home))
                    .map_err(ProviderTransportError::protocol)?,
            ),
            None => None,
        };
        let effective_system_prompt = if mcp_bridge.is_some()
            && let Some(note) = render_harness_mcp_bridge_instructions(&bridged_tools)
        {
            if request.system_prompt.trim().is_empty() {
                note
            } else {
                format!("{}\n\n{note}", request.system_prompt)
            }
        } else {
            request.system_prompt.clone()
        };
        let system_prompt_file = if effective_system_prompt.trim().is_empty() {
            None
        } else {
            Some(
                ClaudePromptFile::write(
                    &resolve_claude_sdk_home(&cw_home),
                    &effective_system_prompt,
                )
                .map_err(ProviderTransportError::protocol)?,
            )
        };

        let args = build_claude_sdk_args(
            base_args,
            request,
            resume_plan.map(|(session_id, _)| session_id),
            tools_disabled,
            system_prompt_file.as_ref().map(|f| f.path.as_path()),
            mcp_config_path.as_deref(),
            login.is_some(),
        );

        let credential_proxy = if let Some(secret) = request
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let upstream = request
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_ANTHROPIC_API_BASE_URL);
            let auth = if claude_sdk_uses_oauth_token(Some(secret)) {
                UpstreamAuth::AnthropicOAuthToken(secret.to_owned())
            } else {
                UpstreamAuth::AnthropicApiKey(secret.to_owned())
            };
            Some(
                CredentialBrokerProxy::start(upstream, auth)
                    .await
                    .map_err(ProviderTransportError::protocol)?,
            )
        } else {
            None
        };
        let proxy_auth = credential_proxy.as_ref().map(|proxy| ClaudeSdkProxyAuth {
            base_url: proxy.base_url().to_owned(),
            proxy_token: proxy.proxy_token().to_owned(),
            uses_oauth: claude_sdk_uses_oauth_token(request.api_key.as_deref()),
        });
        let mut spawn_env = match login {
            Some(client) => client.spawn_env(&env),
            None => build_claude_sdk_spawn_env(&cw_home, &env, proxy_auth.as_ref()),
        };
        if claude_sdk_thinking_disabled(&request.provider_options) {
            spawn_env.insert("MAX_THINKING_TOKENS".to_owned(), "0".to_owned());
        }
        if mcp_bridge.is_some() && proxy_auth.is_none() {
            let existing = spawn_env
                .get("NO_PROXY")
                .or_else(|| spawn_env.get("no_proxy"))
                .map(String::as_str);
            let merged = merge_loopback_no_proxy(existing);
            spawn_env.insert("NO_PROXY".to_owned(), merged.clone());
            spawn_env.insert("no_proxy".to_owned(), merged);
        }
        let mut child =
            spawn_managed_stdio_process(&command, &args, &cwd, &spawn_env, "Claude SDK")
                .map_err(ProviderTransportError::protocol)?;

        let mut child_stdin = child.stdin.take().ok_or_else(|| {
            ProviderTransportError::protocol("Failed to capture Claude SDK stdin")
        })?;
        let child_stdout = child.stdout.take().ok_or_else(|| {
            ProviderTransportError::protocol("Failed to capture Claude SDK stdout")
        })?;
        let child_stderr = child.stderr.take();

        let stderr_tail: Arc<cowork_config::sync::Mutex<VecDeque<String>>> = Arc::default();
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

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(mut line) = stdin_rx.recv().await {
                if !line.ends_with('\n') {
                    line.push('\n');
                }
                if child_stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                let _ = child_stdin.flush().await;
            }
        });

        // 1. Send initialize control request + user message immediately on NDJSON stdin.
        let init_req = json!({
            "type": "control_request",
            "request_id": format!("init-{}", Uuid::new_v4()),
            "request": { "subtype": "initialize" }
        });
        let _ = stdin_tx.send(init_req.to_string());

        let user_msg = json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": user_blocks,
            }
        });
        let _ = stdin_tx.send(user_msg.to_string());

        let turn_id = request.turn_id.clone();
        let mut session_id: Option<String> = resume_plan.map(|(s, _)| s.to_owned());
        let raw_events = Vec::new();
        let mut saw_resume_output = false;
        let mut active_blocks: HashMap<usize, StreamBlockState> = HashMap::new();
        let mut next_text_block_index: usize = 0;
        let mut think_segment: usize = 0;
        let mut announced_tools: HashMap<String, String> = HashMap::new();
        let mut final_text = String::new();
        let mut final_thinking = String::new();
        let mut assistant_text_tracker = ClaudeAssistantTextTracker::default();
        let mut usage = TurnUsage::default();
        let mut model_usages: Vec<ModelTurnUsage> = Vec::new();
        let mut model_usage_totals: Option<ClaudeModelTotals> = None;
        let resume_baseline = match (resume_plan, &request.continuation) {
            (
                Some(_),
                Some(ProviderContinuationState::ClaudeSdk {
                    model_usage_totals, ..
                }),
            ) => model_usage_totals.as_ref(),
            _ => None,
        };
        let mut saw_result = false;
        let mut result_error: Option<String> = None;
        let mut stop_reason = StopReason::Stop;

        let cancel = budget.cancellation_token().clone();
        let tool_handler = self.tool_handler.clone();
        let stdin_for_ctrl = stdin_tx.clone();
        let authorized_tool_names = Arc::new(request.authorized_tool_names.clone());
        let mut approval_tasks = tokio::task::JoinSet::new();

        let stream_res = budget
            .run(async {
                let mut reader = BufReader::new(child_stdout);
                let mut line_buf = Vec::new();
                loop {
                    let line = tokio::select! {
                        biased;
                        () = cancel.cancelled() => {
                            let interrupt = json!({
                                "type": "control_request",
                                "request_id": format!("int-{}", Uuid::new_v4()),
                                "request": { "subtype": "interrupt" }
                            });
                            let _ = stdin_for_ctrl.send(interrupt.to_string());
                            return Err(ProviderTransportError::aborted("Model turn aborted."));
                        }
                        next = read_bounded_line_into(
                            &mut reader,
                            &mut line_buf,
                            MAX_STDIO_STDOUT_LINE_BYTES,
                        ) => match next {
                            Ok(Some(line)) => line,
                            Ok(None) => break,
                            Err(err) => {
                                return Err(ProviderTransportError::protocol(format!(
                                    "Claude SDK stdout read failed: {err}"
                                )));
                            }
                        }
                    };
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                        continue;
                    };
                    saw_resume_output |= matches!(
                        msg.get("type").and_then(Value::as_str),
                        Some("stream_event" | "assistant" | "user")
                    );
                    if let Some(sid) = msg.get("session_id").and_then(Value::as_str)
                        && !sid.trim().is_empty()
                    {
                        session_id = Some(sid.trim().to_owned());
                    }

                    match msg.get("type").and_then(Value::as_str).unwrap_or("") {
                        "control_request" => {
                            let req_id = msg
                                .get("request_id")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            let req_body = msg.get("request").cloned().unwrap_or(Value::Null);
                            let subtype = req_body
                                .get("subtype")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if subtype == "can_use_tool" {
                                // Decided off the read loop so a filesystem decision can wait
                                // for an earlier approved mutation's `tool_result` (read below).
                                let decision = ClaudeCanUseToolDecision {
                                    tool_handler: tool_handler.clone(),
                                    tools_disabled,
                                    authorized_tool_names: Arc::clone(&authorized_tool_names),
                                    mcp_lookup: mcp_lookup.clone(),
                                    coordinator: Arc::clone(&permission_coordinator),
                                };
                                let stdin = stdin_for_ctrl.clone();
                                approval_tasks.spawn(async move {
                                    let (approved, deny_message) = decision.decide(&req_body).await;
                                    let reply = claude_can_use_tool_reply(
                                        &req_id,
                                        &req_body,
                                        approved,
                                        &deny_message,
                                    );
                                    let _ = stdin.send(reply.to_string());
                                });
                            } else if !req_id.is_empty() {
                                let reply = json!({
                                    "type": "control_response",
                                    "response": {
                                        "subtype": "error",
                                        "request_id": req_id,
                                        "error": format!("Unsupported Claude SDK control request: {subtype}"),
                                    }
                                });
                                let _ = stdin_for_ctrl.send(reply.to_string());
                            }
                        }
                        "stream_event" => {
                            let Some(ev) = msg.get("event") else {
                                continue;
                            };
                            let idx = ev
                                .get("index")
                                .and_then(Value::as_u64)
                                .unwrap_or(0) as usize;
                            match ev.get("type").and_then(Value::as_str).unwrap_or("") {
                                "message_start" => {
                                    assistant_text_tracker.on_message_start(
                                        ev.pointer("/message/id").and_then(Value::as_str),
                                    );
                                }
                                "content_block_start" => {
                                    let cb = ev.get("content_block").unwrap_or(&Value::Null);
                                    let kind = cb
                                        .get("type")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_owned();
                                    let mut st = StreamBlockState {
                                        kind: kind.clone(),
                                        ..Default::default()
                                    };
                                    match kind.as_str() {
                                        "thinking" => {
                                            let sid =
                                                format!("{turn_id}:claude-sdk-think-{think_segment}");
                                            think_segment += 1;
                                            st.stream_id = sid.clone();
                                            on_event(StreamEvent::ThinkingStart {
                                                turn_id: turn_id.clone(),
                                                stream_id: sid,
                                                mode: ReasoningStreamMode::Summary,
                                            });
                                        }
                                        "text" => {
                                            let bi = next_text_block_index;
                                            next_text_block_index += 1;
                                            st.text_block_index = bi;
                                            on_event(StreamEvent::TextStart {
                                                turn_id: turn_id.clone(),
                                                block_index: bi,
                                                phase: None,
                                            });
                                        }
                                        "tool_use" => {
                                            st.tool_id = cb
                                                .get("id")
                                                .and_then(Value::as_str)
                                                .unwrap_or("")
                                                .to_owned();
                                            let raw_name = cb
                                                .get("name")
                                                .and_then(Value::as_str)
                                                .unwrap_or("tool");
                                            st.tool_name = mcp_lookup
                                                .as_deref()
                                                .map(|l| l.normalize_stream_tool_name(raw_name))
                                                .unwrap_or_else(|| raw_name.to_owned());
                                            if !st.tool_id.is_empty()
                                                && !announced_tools.contains_key(&st.tool_id)
                                            {
                                                announced_tools.insert(
                                                    st.tool_id.clone(),
                                                    st.tool_name.clone(),
                                                );
                                                on_event(StreamEvent::ToolCallStart {
                                                    turn_id: turn_id.clone(),
                                                    key: st.tool_id.clone(),
                                                    name: st.tool_name.clone(),
                                                    initial_args: None,
                                                });
                                            }
                                        }
                                        _ => {}
                                    }
                                    active_blocks.insert(idx, st);
                                }
                                "content_block_delta" => {
                                    let delta = ev.get("delta").unwrap_or(&Value::Null);
                                    let dtype = delta.get("type").and_then(Value::as_str).unwrap_or("");
                                    if let Some(st) = active_blocks.get_mut(&idx) {
                                        match dtype {
                                            "thinking_delta" => {
                                                if let Some(d) =
                                                    delta.get("thinking").and_then(Value::as_str)
                                                    && !d.is_empty()
                                                {
                                                    st.thinking_buf.push_str(d);
                                                    final_thinking.push_str(d);
                                                    on_event(StreamEvent::ThinkingDelta {
                                                        turn_id: turn_id.clone(),
                                                        stream_id: st.stream_id.clone(),
                                                        mode: ReasoningStreamMode::Summary,
                                                        delta: d.to_owned(),
                                                    });
                                                }
                                            }
                                            "text_delta" => {
                                                if let Some(d) =
                                                    delta.get("text").and_then(Value::as_str)
                                                    && !d.is_empty()
                                                {
                                                    // Separate text from distinct content blocks
                                                    // (agent steps) in the persisted message.
                                                    if st.text_buf.is_empty() && !final_text.is_empty()
                                                    {
                                                        final_text.push_str("\n\n");
                                                    }
                                                    assistant_text_tracker.on_text_delta();
                                                    st.text_buf.push_str(d);
                                                    final_text.push_str(d);
                                                    on_event(StreamEvent::TextDelta {
                                                        turn_id: turn_id.clone(),
                                                        block_index: st.text_block_index,
                                                        delta: d.to_owned(),
                                                        phase: None,
                                                    });
                                                }
                                            }
                                            "input_json_delta" => {
                                                if let Some(part) = delta
                                                    .get("partial_json")
                                                    .and_then(Value::as_str)
                                                {
                                                    st.tool_input_json.push_str(part);
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                                "content_block_stop" => {
                                    if let Some(st) = active_blocks.remove(&idx) {
                                        match st.kind.as_str() {
                                            "thinking" => {
                                                on_event(StreamEvent::ThinkingEnd {
                                                    turn_id: turn_id.clone(),
                                                    stream_id: st.stream_id,
                                                    mode: ReasoningStreamMode::Summary,
                                                    text: st.thinking_buf,
                                                    signature: None,
                                                    redacted: false,
                                                });
                                            }
                                            "text" => {
                                                on_event(StreamEvent::TextEnd {
                                                    turn_id: turn_id.clone(),
                                                    block_index: st.text_block_index,
                                                    text: st.text_buf,
                                                    phase: None,
                                                    citations: Vec::new(),
                                                    annotations: Vec::new(),
                                                });
                                            }
                                            "tool_use" if !st.tool_id.is_empty() => {
                                                let arguments = match parse_claude_tool_input_json(
                                                    &st.tool_input_json,
                                                ) {
                                                    Ok(input) => Some(input),
                                                    Err(err) => {
                                                        let preview: String = st
                                                            .tool_input_json
                                                            .chars()
                                                            .take(200)
                                                            .collect();
                                                        tracing::warn!(
                                                            turn_id = %turn_id,
                                                            tool_id = %st.tool_id,
                                                            tool_name = %st.tool_name,
                                                            error = %err,
                                                            raw_input_preview = %preview,
                                                            "[claude-sdk] Invalid tool_use input_json_delta payload; omitting unparseable arguments"
                                                        );
                                                        None
                                                    }
                                                };
                                                on_event(StreamEvent::ToolCallEnd {
                                                    turn_id: turn_id.clone(),
                                                    key: st.tool_id,
                                                    name: st.tool_name,
                                                    arguments,
                                                    retry_of: None,
                                                    input_digest: None,
                                                });
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        "assistant" => {
                            if let Some(u) = msg.pointer("/message/usage") {
                                usage = parse_claude_usage(u);
                            }
                            let emit_text_fallback = assistant_text_tracker
                                .should_emit_assistant_fallback(
                                    msg.pointer("/message/id").and_then(Value::as_str),
                                );
                            if let Some(blocks) =
                                msg.pointer("/message/content").and_then(Value::as_array)
                            {
                                for block in blocks {
                                    match block.get("type").and_then(Value::as_str).unwrap_or("") {
                                        "text" => {
                                            let txt = block
                                                .get("text")
                                                .and_then(Value::as_str)
                                                .unwrap_or("");
                                            if emit_text_fallback && !txt.is_empty() {
                                                let bi = next_text_block_index;
                                                next_text_block_index += 1;
                                                if !final_text.is_empty() {
                                                    final_text.push_str("\n\n");
                                                }
                                                final_text.push_str(txt);
                                                on_event(StreamEvent::TextStart {
                                                    turn_id: turn_id.clone(),
                                                    block_index: bi,
                                                    phase: None,
                                                });
                                                on_event(StreamEvent::TextDelta {
                                                    turn_id: turn_id.clone(),
                                                    block_index: bi,
                                                    delta: txt.to_owned(),
                                                    phase: None,
                                                });
                                                on_event(StreamEvent::TextEnd {
                                                    turn_id: turn_id.clone(),
                                                    block_index: bi,
                                                    text: txt.to_owned(),
                                                    phase: None,
                                                    citations: Vec::new(),
                                                    annotations: Vec::new(),
                                                });
                                            }
                                        }
                                        "tool_use" => {
                                            let id = block
                                                .get("id")
                                                .and_then(Value::as_str)
                                                .unwrap_or("");
                                            let raw_name = block
                                                .get("name")
                                                .and_then(Value::as_str)
                                                .unwrap_or("tool");
                                            let name = mcp_lookup
                                                .as_deref()
                                                .map(|l| l.normalize_stream_tool_name(raw_name))
                                                .unwrap_or_else(|| raw_name.to_owned());
                                            if !id.is_empty()
                                                && !announced_tools.contains_key(id)
                                            {
                                                announced_tools.insert(id.to_owned(), name.clone());
                                                let input = block
                                                    .get("input")
                                                    .and_then(Value::as_object)
                                                    .cloned()
                                                    .unwrap_or_default();
                                                on_event(StreamEvent::ToolCallStart {
                                                    turn_id: turn_id.clone(),
                                                    key: id.to_owned(),
                                                    name: name.clone(),
                                                    initial_args: (!input.is_empty())
                                                        .then(|| input.clone()),
                                                });
                                                on_event(StreamEvent::ToolCallEnd {
                                                    turn_id: turn_id.clone(),
                                                    key: id.to_owned(),
                                                    name,
                                                    arguments: Some(input),
                                                    retry_of: None,
                                                    input_digest: None,
                                                });
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        "user" => {
                            assistant_text_tracker.on_user_message();
                            if let Some(blocks) =
                                msg.pointer("/message/content").and_then(Value::as_array)
                            {
                                for block in blocks {
                                    if block.get("type").and_then(Value::as_str)
                                        == Some("tool_result")
                                    {
                                        let id = block
                                            .get("tool_use_id")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_owned();
                                        let is_error = block
                                            .get("is_error")
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false);
                                        let content = block
                                            .get("content")
                                            .cloned()
                                            .unwrap_or(Value::Null);
                                        if !id.is_empty() {
                                            permission_coordinator.complete_tool(&id).await;
                                            let name = announced_tools
                                                .get(&id)
                                                .cloned()
                                                .unwrap_or_else(|| "tool".to_owned());
                                            on_event(StreamEvent::ToolResult {
                                                turn_id: turn_id.clone(),
                                                key: id,
                                                name,
                                                result: content,
                                                is_error,
                                                denied: false,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        "result" => {
                            saw_result = true;
                            let main_loop = msg.get("usage").map(claude_usage_totals);
                            if let Some(u) = &main_loop {
                                usage = turn_usage_from_totals(u);
                            }
                            model_usage_totals =
                                msg.get("modelUsage").and_then(parse_claude_model_usage_totals);
                            let run_usage = match (&model_usage_totals, resume_plan) {
                                (Some(current), None) => {
                                    claude_model_usage_split(current, &request.model_id)
                                }
                                (Some(current), Some(_)) => resume_baseline.and_then(|baseline| {
                                    claude_model_usage_split(
                                        &claude_resumed_run_totals(
                                            current,
                                            baseline,
                                            main_loop.unwrap_or_default(),
                                            &request.model_id,
                                        ),
                                        &request.model_id,
                                    )
                                }),
                                // Without a stored baseline (state from before it was kept) the
                                // cumulative totals would bill the whole session again, so a
                                // resumed run keeps its main-loop `usage`.
                                (None, _) => None,
                            };
                            if let Some((u, split)) = run_usage {
                                usage = u;
                                model_usages = split;
                            }
                            stop_reason = claude_result_stop_reason(&msg);
                            if let Some(res_text) = msg.get("result").and_then(Value::as_str)
                                && final_text.is_empty()
                                && !res_text.is_empty()
                                && msg.get("is_error").and_then(Value::as_bool) != Some(true)
                            {
                                let bi = next_text_block_index;
                                next_text_block_index += 1;
                                final_text.push_str(res_text);
                                on_event(StreamEvent::TextStart {
                                    turn_id: turn_id.clone(),
                                    block_index: bi,
                                    phase: None,
                                });
                                on_event(StreamEvent::TextDelta {
                                    turn_id: turn_id.clone(),
                                    block_index: bi,
                                    delta: res_text.to_owned(),
                                    phase: None,
                                });
                                on_event(StreamEvent::TextEnd {
                                    turn_id: turn_id.clone(),
                                    block_index: bi,
                                    text: res_text.to_owned(),
                                    phase: None,
                                    citations: Vec::new(),
                                    annotations: Vec::new(),
                                });
                            }
                            let subtype = msg.get("subtype").and_then(Value::as_str);
                            // Hitting the agent-loop turn limit is a stop condition, not a failure.
                            if subtype != Some("error_max_turns")
                                && (msg.get("is_error").and_then(Value::as_bool) == Some(true)
                                    || subtype.is_some_and(|s| s.starts_with("error")))
                            {
                                let detail = msg
                                    .get("result")
                                    .and_then(Value::as_str)
                                    .or_else(|| {
                                        msg.get("errors")
                                            .and_then(Value::as_array)
                                            .and_then(|arr| arr.first())
                                            .and_then(Value::as_str)
                                    })
                                    .unwrap_or("Claude SDK turn failed.");
                                result_error = Some(detail.to_owned());
                            }
                            break;
                        }
                        _ => {}
                    }
                }
                Ok::<(), ProviderTransportError>(())
            })
            .await;

        // Pending decisions are moot once the stream ends: abort them (never let a woken waiter
        // go on to prompt) before closing stdin.
        drop(approval_tasks);
        permission_coordinator.clear().await;
        drop(stdin_tx);
        kill_managed_process_tree(child).await;
        drop(mcp_bridge);
        drop(credential_proxy);

        stream_res?;
        // A `--resume` run that failed before producing any output (missing session transcript)
        // is retried once by the caller with full history replay.
        let resume_failed_silently = resume_plan.is_some() && !saw_resume_output;
        if let Some(err) = result_error {
            return Err(ClaudeAttemptError {
                stale_resume: resume_failed_silently && claude_resume_target_missing(&err),
                error: ProviderTransportError::protocol(err),
            });
        }
        if !saw_result {
            // The process tree is gone, so the drain ends at EOF once it has read the last lines.
            if let Some(task) = stderr_task {
                let _ = tokio::time::timeout(STDERR_DRAIN_GRACE, task).await;
            }
            let msg = match format_stderr_tail(&stderr_tail.lock()) {
                Some(detail) => {
                    format!("Claude SDK exited before returning a result event: {detail}")
                }
                None => "Claude SDK exited before returning a result event.".to_owned(),
            };
            return Err(ClaudeAttemptError {
                stale_resume: resume_failed_silently,
                error: ProviderTransportError::protocol(msg),
            });
        }

        let mut content = Vec::new();
        if !final_thinking.is_empty() {
            content.push(ContentBlock::Thinking {
                text: final_thinking,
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
            provider: Some("claude-sdk".to_owned()),
            api: Some("claude-sdk".to_owned()),
            model: Some(request.model_id.clone()),
            stop_reason: Some(stop_reason),
            provider_meta: ProviderOpaqueMeta::default(),
            created_at: Utc::now().to_rfc3339(),
        };
        let persisted_assistant = filter_persisted_assistant_history(&assistant);

        let mut next_prefix = request.messages.clone();
        next_prefix.push(persisted_assistant.as_ref().unwrap_or(&assistant).clone());
        let fp = claude_fingerprint(
            request,
            &wire_bridged_tools,
            &next_prefix,
            self.disable_tools,
        );
        let continuation = session_id.map(|sid| ProviderContinuationState::ClaudeSdk {
            model: request.model_id.clone(),
            session_id: sid,
            updated_at: Utc::now().to_rfc3339(),
            request_fingerprint: Some(fp),
            model_usage_totals,
        });

        Ok(ProviderStepResult {
            assistant,
            persisted_assistant,
            usage,
            model_usages,
            continuation,
            raw_events,
        })
    }
}

#[cfg(test)]
mod model_usage_tests {
    use super::*;

    fn entry(input: u64, output: u64) -> Value {
        json!({"inputTokens": input, "outputTokens": output})
    }

    fn parse_claude_model_usage(
        model_usage: &Value,
        primary_model: &str,
    ) -> Option<(TurnUsage, Vec<ModelTurnUsage>)> {
        claude_model_usage_split(
            &parse_claude_model_usage_totals(model_usage)?,
            primary_model,
        )
    }

    fn totals(models: &[(&str, u64, u64)]) -> ClaudeModelTotals {
        models
            .iter()
            .map(|(name, input, output)| {
                let counts = ClaudeSdkModelUsageTotals {
                    input_tokens: *input,
                    output_tokens: *output,
                    ..Default::default()
                };
                ((*name).to_owned(), counts)
            })
            .collect()
    }

    fn main_loop(input: u64, output: u64) -> ClaudeSdkModelUsageTotals {
        ClaudeSdkModelUsageTotals {
            input_tokens: input,
            output_tokens: output,
            ..Default::default()
        }
    }

    #[test]
    fn resumed_run_is_charged_the_growth_including_a_model_new_this_run() {
        let baseline = totals(&[("claude-opus-4-8", 100, 20)]);
        let current = totals(&[("claude-opus-4-8", 160, 32), ("claude-haiku-4-5", 7, 3)]);
        let run =
            claude_resumed_run_totals(&current, &baseline, main_loop(40, 8), "claude-opus-4-8");
        assert_eq!(
            run,
            totals(&[("claude-opus-4-8", 60, 12), ("claude-haiku-4-5", 7, 3)])
        );
    }

    #[test]
    fn models_idle_this_run_are_dropped() {
        let baseline = totals(&[("claude-opus-4-8", 100, 20), ("claude-haiku-4-5", 7, 3)]);
        let current = totals(&[("claude-opus-4-8", 130, 25), ("claude-haiku-4-5", 7, 3)]);
        let run =
            claude_resumed_run_totals(&current, &baseline, main_loop(30, 5), "claude-opus-4-8");
        assert_eq!(run, totals(&[("claude-opus-4-8", 30, 5)]));
    }

    #[test]
    fn totals_that_shrank_or_lost_a_model_are_this_runs_alone() {
        let baseline = totals(&[("claude-opus-4-8", 100, 20), ("claude-haiku-4-5", 7, 3)]);
        let shrank = totals(&[("claude-opus-4-8", 50, 9), ("claude-haiku-4-5", 9, 4)]);
        assert_eq!(
            claude_resumed_run_totals(&shrank, &baseline, main_loop(40, 8), "claude-opus-4-8"),
            shrank
        );
        let lost_model = totals(&[("claude-opus-4-8", 150, 30)]);
        assert_eq!(
            claude_resumed_run_totals(&lost_model, &baseline, main_loop(40, 8), "claude-opus-4-8"),
            lost_model
        );
    }

    #[test]
    fn request_model_share_never_drops_below_the_main_loop_usage() {
        // Counts that grew but by less than this run's own main loop were not restored either.
        let baseline = totals(&[("claude-opus-4-8-20260101", 100, 20)]);
        let current = totals(&[("claude-opus-4-8-20260101", 110, 24)]);
        let run =
            claude_resumed_run_totals(&current, &baseline, main_loop(40, 8), "claude-opus-4-8");
        assert_eq!(run, totals(&[("claude-opus-4-8-20260101", 40, 8)]));
    }

    #[test]
    fn one_model_reports_no_split() {
        let (total, split) =
            parse_claude_model_usage(&json!({"claude-opus-4-8": entry(10, 2)}), "claude-opus-4-8")
                .unwrap();
        assert_eq!(total.total_tokens, 12);
        assert!(split.is_empty());
    }

    #[test]
    fn suffixed_primary_key_is_labelled_with_the_request_model() {
        let (total, split) = parse_claude_model_usage(
            &json!({
                "claude-opus-4-8-20260101": entry(10, 2),
                "claude-haiku-4-5": entry(5, 1),
            }),
            "claude-opus-4-8",
        )
        .unwrap();
        assert_eq!(total.total_tokens, 18);
        let mut models: Vec<_> = split
            .iter()
            .map(|m| (m.model.as_str(), m.usage.total_tokens))
            .collect();
        models.sort_unstable();
        assert_eq!(models, [("claude-haiku-4-5", 6), ("claude-opus-4-8", 12)]);
    }

    #[test]
    fn unrecognised_primary_keeps_the_sum_whole() {
        let (total, split) = parse_claude_model_usage(
            &json!({"claude-sonnet-4-6": entry(10, 2), "claude-haiku-4-5": entry(5, 1)}),
            "claude-opus-4-8",
        )
        .unwrap();
        assert_eq!(total.total_tokens, 18);
        assert!(split.is_empty());
    }

    #[test]
    fn assistant_text_tracker_preserves_multi_message_fallback_without_duplicating_deltas() {
        let mut tracker = ClaudeAssistantTextTracker::default();
        // Message 1 streams via deltas; its matching assistant snapshot must not duplicate text.
        tracker.on_message_start(Some("msg-1"));
        tracker.on_text_delta();
        assert!(!tracker.should_emit_assistant_fallback(Some("msg-1")));
        // A second assistant frame with the same message id still suppresses duplication.
        assert!(!tracker.should_emit_assistant_fallback(Some("msg-1")));

        // Tool result boundary resets per-message state.
        tracker.on_user_message();

        // Message 2 arrives only as an assistant snapshot (no text_delta): must emit fallback.
        assert!(tracker.should_emit_assistant_fallback(Some("msg-2")));

        // Message 3 arrives with a new message id without an intervening user event: still emits.
        assert!(tracker.should_emit_assistant_fallback(Some("msg-3")));

        // Anonymous messages (no message id): streamed snapshot is skipped, next snapshot emits.
        tracker.on_text_delta();
        assert!(!tracker.should_emit_assistant_fallback(None));
        assert!(tracker.should_emit_assistant_fallback(None));
    }

    #[test]
    fn parse_claude_tool_input_json_rejects_invalid_or_non_object_payloads() {
        assert_eq!(parse_claude_tool_input_json("").unwrap(), Map::new());
        assert_eq!(parse_claude_tool_input_json("   ").unwrap(), Map::new());
        let valid = parse_claude_tool_input_json(r#"{"command":"echo hi"}"#).unwrap();
        assert_eq!(valid.get("command"), Some(&json!("echo hi")));
        assert!(parse_claude_tool_input_json(r#"{"command":"#).is_err());
        assert!(parse_claude_tool_input_json(r#"[1, 2, 3]"#).is_err());
    }

    #[test]
    fn claude_resume_requires_fingerprint_and_covers_disable_tools_and_thinking() {
        let user_msg = CanonicalMessage {
            id: "u1".into(),
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: "hello".into(),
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
            created_at: "2026-01-01T00:00:00Z".into(),
        };
        let asst_msg = CanonicalMessage {
            id: "a1".into(),
            role: MessageRole::Assistant,
            content: vec![ContentBlock::Text {
                text: "hi".into(),
                phase: None,
                citations: Vec::new(),
                provider_meta: ProviderOpaqueMeta::default(),
            }],
            phase: None,
            provider: Some("claude-sdk".into()),
            api: None,
            model: Some("claude-sonnet-4-6".into()),
            stop_reason: Some(StopReason::Stop),
            provider_meta: ProviderOpaqueMeta::default(),
            created_at: "2026-01-01T00:00:01Z".into(),
        };
        let req = ProviderStepRequest {
            model_id: "claude-sonnet-4-6".into(),
            base_url: None,
            api_key: None,
            extra_headers: HashMap::new(),
            system_prompt: "Sys".into(),
            messages: vec![user_msg.clone(), asst_msg, user_msg.clone()],
            tools: Vec::new(),
            authorized_tool_names: None,
            provider_options: Map::new(),
            continuation: Some(ProviderContinuationState::ClaudeSdk {
                model: "claude-sonnet-4-6".into(),
                session_id: "sess-1".into(),
                updated_at: "2026-01-01T00:00:01Z".into(),
                request_fingerprint: None,
                model_usage_totals: None,
            }),
            policy: cowork_inference::RequestPolicy::default(),
            turn_id: "t1".into(),
        };
        assert!(resolve_resume_session(&req, &[], false).is_none());

        let fp_on = claude_fingerprint(&req, &[], &req.messages[..2], false);
        let fp_disabled = claude_fingerprint(&req, &[], &req.messages[..2], true);
        assert_ne!(fp_on, fp_disabled);

        let mut no_think_req = req;
        no_think_req
            .provider_options
            .insert("reasoningEffort".into(), json!("off"));
        let fp_no_think =
            claude_fingerprint(&no_think_req, &[], &no_think_req.messages[..2], false);
        assert_ne!(fp_on, fp_no_think);
    }

    #[tokio::test]
    async fn bridged_mutating_tool_without_tool_use_id_is_denied() {
        use crate::codex_app_server::DynamicToolCallOutput;
        use crate::transport::ToolDefinition;

        struct NoopHandler;

        #[async_trait]
        impl DynamicToolHandler for NoopHandler {
            async fn call_tool(
                &self,
                _name: &str,
                _arguments: Map<String, Value>,
            ) -> DynamicToolCallOutput {
                DynamicToolCallOutput::text("ok", false)
            }
        }

        let handler: Arc<dyn DynamicToolHandler> = Arc::new(NoopHandler);
        let coordinator = Arc::new(NativePermissionCoordinator::default());
        let bridge = HarnessMcpBridge::start(
            vec![
                ToolDefinition {
                    name: "codeMode".to_owned(),
                    description: "run".to_owned(),
                    parameters: json!({ "type": "object" }),
                },
                ToolDefinition {
                    name: "webFetch".to_owned(),
                    description: "fetch".to_owned(),
                    parameters: json!({ "type": "object" }),
                },
            ],
            Arc::clone(&handler),
            Some(Arc::clone(&coordinator)),
        )
        .await
        .expect("start bridge");

        let decision = ClaudeCanUseToolDecision {
            tool_handler: Some(handler),
            tools_disabled: false,
            authorized_tool_names: Arc::new(None),
            mcp_lookup: Some(bridge.lookup()),
            coordinator: Arc::clone(&coordinator),
        };

        for req in [
            json!({ "tool_name": "mcp__cowork__codeMode", "input": {} }),
            json!({ "tool_name": "mcp__cowork__codeMode", "tool_use_id": "   ", "input": {} }),
        ] {
            let (approved, msg) = decision.decide(&req).await;
            assert!(!approved, "must deny bridged mutation without id: {req}");
            assert!(!msg.is_empty());
        }

        let (approved, _) = decision
            .decide(&json!({ "tool_name": "mcp__cowork__webFetch", "input": {} }))
            .await;
        assert!(approved);

        let (approved, _) = decision
            .decide(&json!({
                "tool_name": "mcp__cowork__codeMode",
                "tool_use_id": "tu-bridge-1",
                "input": {}
            }))
            .await;
        assert!(approved);
        let waiter = {
            let coord = Arc::clone(&coordinator);
            tokio::spawn(async move {
                let _permit = coord.begin_filesystem_decision().await;
            })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiter.is_finished(), "tracked bridged mutation must block");
        coordinator.complete_tool("tu-bridge-1").await;
        tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("released after completion")
            .unwrap();
    }
}

#[cfg(all(test, unix))]
mod blood_interop_tests;
