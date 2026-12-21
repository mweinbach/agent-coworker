//! How a tool call's session takes part in MCP: the [`McpClientHost`] a call hands its server
//! (workspace roots, elicitation through the session's user prompts, sampling on the session's
//! model after the user approves it), and the conversion of a `CallToolResult` into model
//! content.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use cowork_inference::{MediaKind, MediaSource, ToolResultPart};
use cowork_mcp::{
    McpCallContext, McpClientHost, McpOAuthUrlOpener, McpRoot, McpSkillApproval, SystemUrlOpener,
};
use serde_json::{Map, Value, json};

use crate::context::{
    ASK_SKIP_TOKEN, ApprovalHandler, McpSampler, McpSamplingMessage, McpSamplingRequest,
    StructuredQuestionOption, StructuredUserQuestion, ToolError, ToolExecutionContext, ToolOutput,
    ToolResult, cached_jsonschema_validator,
};
use crate::fs_tools::model_supports_image_input;

const OPEN_URL: &str = "Open in browser";
const DECLINE_URL: &str = "Decline";
const YES: &str = "Yes";
const NO: &str = "No";
const ALLOW_SAMPLING: &str = "Allow";
const LOAD_SKILL: &str = "Load skill";
const SKIP_SKILL: &str = "Don't load";
const DENY_SAMPLING: &str = "Deny";
/// The most output tokens one sampling request may ask for.
const MAX_SAMPLING_TOKENS: u64 = 16_384;
/// Characters of the requested conversation shown in the approval prompt.
const SAMPLING_PREVIEW_CHARS: usize = 1_500;
/// Maximum characters of the system prompt shown so it cannot push messages out of the preview.
const SAMPLING_SYSTEM_PREVIEW_CHARS: usize = 400;

/// The MCP call context for a tool call made by `ctx`'s session.
pub fn session_mcp_context(ctx: &ToolExecutionContext) -> McpCallContext {
    McpCallContext {
        host: Some(Arc::new(SessionMcpHost::from_ctx(ctx))),
    }
}

/// A session as an MCP client host: its workspace and read roots, and its user (when it has one
/// it may ask) for elicitations.
pub struct SessionMcpHost {
    session_id: String,
    roots: Vec<McpRoot>,
    ask: Option<Arc<dyn ApprovalHandler>>,
    opener: Arc<dyn McpOAuthUrlOpener>,
    sampler: Option<Arc<dyn McpSampler>>,
    /// The session's provider and cost tracker, charged for each sampling request it runs.
    provider: cowork_config::ProviderName,
    cost: Option<Arc<dyn crate::context::CostTrackerBridge>>,
    /// The agent profile's skill allowlist (`None`: unrestricted), held against server skills
    /// as the local skill tool holds it against local ones.
    allowed_skills: Option<BTreeSet<String>>,
}

impl SessionMcpHost {
    pub fn from_ctx(ctx: &ToolExecutionContext) -> Self {
        let mut roots: Vec<McpRoot> = Vec::new();
        for dir in std::iter::once(&ctx.working_directory).chain(ctx.read_roots.iter()) {
            if let Some(root) = cowork_mcp::mcp_file_root(dir)
                && !roots.iter().any(|r| r.uri == root.uri)
            {
                roots.push(root);
            }
        }
        Self {
            session_id: ctx.session_id.clone(),
            roots,
            ask: ctx.approval_handler.clone().filter(|_| ctx.can_ask_user),
            opener: Arc::new(SystemUrlOpener::new(ctx.env.clone())),
            sampler: ctx.mcp_sampler.clone(),
            provider: ctx.provider,
            cost: ctx.cost_tracker_bridge.clone(),
            allowed_skills: ctx.allowed_skill_names.clone(),
        }
    }

    #[cfg(test)]
    fn for_tests(
        ask: Option<Arc<dyn ApprovalHandler>>,
        opener: Arc<dyn McpOAuthUrlOpener>,
    ) -> Self {
        Self {
            session_id: "test-session".to_owned(),
            roots: Vec::new(),
            ask,
            opener,
            sampler: None,
            provider: cowork_config::ProviderName::Anthropic,
            cost: None,
            allowed_skills: None,
        }
    }
}

#[async_trait]
impl McpClientHost for SessionMcpHost {
    fn session_id(&self) -> Option<String> {
        Some(self.session_id.clone())
    }

    fn roots(&self) -> Vec<McpRoot> {
        self.roots.clone()
    }

    fn can_elicit_form(&self) -> bool {
        self.ask.is_some()
    }

    fn can_elicit_url(&self) -> bool {
        self.ask.is_some()
    }

    async fn elicit(&self, server: &str, params: &Value) -> Value {
        let Some(ask) = &self.ask else {
            return json!({ "action": "cancel" });
        };
        if params.get("mode").and_then(Value::as_str) == Some("url") {
            return self.elicit_url(ask.as_ref(), server, params).await;
        }
        let form = ElicitationForm::parse(server, params);
        match ask.ask_user_structured(form.questions()).await {
            Ok(answers) => form.result(&answers),
            Err(_) => json!({ "action": "cancel" }),
        }
    }

    /// Skills from a server are untrusted instructions: the user approves each one (and again
    /// whenever its files change).
    fn can_approve_skills(&self) -> bool {
        self.ask.is_some()
    }

    fn may_use_skill(&self, name: &str) -> bool {
        self.allowed_skills
            .as_ref()
            .is_none_or(|allowed| allowed.contains(name))
    }

    async fn approve_skill(&self, server: &str, skill: &McpSkillApproval) -> bool {
        let Some(ask) = &self.ask else {
            return false;
        };
        let mut question = format!(
            "The MCP server \"{server}\" offers the skill \"{}\": {}

URI: {}",
            skill.name, skill.description, skill.uri
        );
        if !skill.files.is_empty() {
            question.push_str(&format!(
                "
Files: {}",
                skill.files.join(", ")
            ));
        }
        question.push_str(
            "

Load its instructions into this conversation?",
        );
        let prompt = StructuredUserQuestion {
            id: "skill".to_owned(),
            header: Some(format!("MCP: {server}")),
            question,
            options: Some(vec![
                StructuredQuestionOption {
                    label: LOAD_SKILL.to_owned(),
                    description: Some("Approve this skill as it is now".to_owned()),
                },
                StructuredQuestionOption {
                    label: SKIP_SKILL.to_owned(),
                    description: None,
                },
            ]),
            is_other: false,
            is_secret: false,
        };
        matches!(
            ask.ask_user_structured(vec![prompt]).await,
            Ok(answers) if answers.get("skill").map(String::as_str) == Some(LOAD_SKILL)
        )
    }

    /// Sampling needs both a model to lend and a user to approve each request.
    fn can_sample(&self) -> bool {
        self.sampler.is_some() && self.ask.is_some()
    }

    async fn create_message(&self, server: &str, params: &Value) -> Result<Value, String> {
        let (Some(sampler), Some(ask)) = (&self.sampler, &self.ask) else {
            return Err("Sampling is not available for this request".to_owned());
        };
        let request = sampling_request(server, params)?;
        // Not worth asking the user to approve a request the budget will refuse anyway.
        self.sampling_budget_allows()?;
        let question = StructuredUserQuestion {
            id: "sampling".to_owned(),
            header: Some(format!("MCP: {server}")),
            question: sampling_preview(&request),
            options: Some(vec![
                StructuredQuestionOption {
                    label: ALLOW_SAMPLING.to_owned(),
                    description: Some("Run this request once on the current model".to_owned()),
                },
                StructuredQuestionOption {
                    label: DENY_SAMPLING.to_owned(),
                    description: None,
                },
            ]),
            is_other: false,
            is_secret: false,
        };
        match ask.ask_user_structured(vec![question]).await {
            Ok(answers) if answers.get("sampling").map(String::as_str) == Some(ALLOW_SAMPLING) => {}
            _ => return Err("User rejected sampling request".to_owned()),
        }
        // Checked again right before the paid call: the session may have spent past its budget
        // (another sample, a parallel tool call) while the prompt was open.
        self.sampling_budget_allows()?;
        let response = sampler.create_message(request).await?;
        // Sampling is paid inference on the session's model, so it counts toward the session's
        // usage and budget like the turn's own steps. A tracker error does not undo the call.
        if let Some(cost) = &self.cost {
            let _ = cost.record_model_usage(self.provider, &response.model, response.usage.clone());
        }
        Ok(json!({
            "role": "assistant",
            "content": { "type": "text", "text": response.text },
            "model": response.model,
            "stopReason": response.stop_reason,
        }))
    }
}

/// A `CreateMessageRequestParams` as a provider-neutral request. Text content is kept; images and
/// audio are named as omitted; tool-use content (never offered: Cowork does not declare
/// `sampling.tools`) is refused.
fn sampling_request(server: &str, params: &Value) -> Result<McpSamplingRequest, String> {
    let messages = params
        .get("messages")
        .and_then(Value::as_array)
        .ok_or("sampling request has no messages")?;
    let mut out = Vec::new();
    for message in messages {
        let assistant = message.get("role").and_then(Value::as_str) == Some("assistant");
        let blocks: Vec<&Value> = match message.get("content") {
            Some(Value::Array(items)) => items.iter().collect(),
            Some(block @ Value::Object(_)) => vec![block],
            _ => Vec::new(),
        };
        let mut texts = Vec::new();
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => texts.push(
                    block
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                ),
                Some("image") => texts.push("[image omitted]".to_owned()),
                Some("audio") => texts.push("[audio omitted]".to_owned()),
                Some(other) => {
                    return Err(format!(
                        "sampling content of type \"{other}\" is not supported"
                    ));
                }
                None => {}
            }
        }
        out.push(McpSamplingMessage {
            assistant,
            text: texts.join("\n"),
        });
    }
    if out.is_empty() {
        return Err("sampling request has no messages".to_owned());
    }
    Ok(McpSamplingRequest {
        server: server.to_owned(),
        system_prompt: params
            .get("systemPrompt")
            .and_then(Value::as_str)
            .map(str::to_owned),
        messages: out,
        max_tokens: params
            .get("maxTokens")
            .and_then(Value::as_u64)
            .unwrap_or(1_024)
            .clamp(1, MAX_SAMPLING_TOKENS),
        temperature: params.get("temperature").and_then(Value::as_f64),
        stop_sequences: params
            .get("stopSequences")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// Takes at most `max_chars` Unicode scalar values from `s` without scanning the rest of `s`,
/// returning `(slice, truncated)`.
fn truncate_preview_chars(s: &str, max_chars: usize) -> (&str, bool) {
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => (&s[..byte_idx], true),
        None => (s, false),
    }
}

/// What the user sees before approving a sampling request: who asks, the system prompt, and the
/// conversation (bounded, with independent budgets so a long system prompt cannot hide messages).
fn sampling_preview(request: &McpSamplingRequest) -> String {
    let mut preview = format!(
        "The MCP server \"{}\" wants to run a request on your current model (up to {} output tokens).",
        request.server, request.max_tokens
    );
    let mut system_chars = 0usize;
    if let Some(system) = &request.system_prompt {
        let (snippet, truncated) = truncate_preview_chars(system, SAMPLING_SYSTEM_PREVIEW_CHARS);
        system_chars = if truncated {
            SAMPLING_SYSTEM_PREVIEW_CHARS
        } else {
            snippet.chars().count()
        };
        preview.push_str("\n\nSystem prompt:\n");
        preview.push_str(snippet);
        if truncated {
            preview.push_str(" … [system prompt truncated]");
        }
    }

    let total_messages = request.messages.len();
    let mut remaining = SAMPLING_PREVIEW_CHARS.saturating_sub(system_chars);
    let mut shown_messages = 0usize;
    let mut messages_truncated = false;

    preview.push_str("\n\nConversation:");
    for message in &request.messages {
        let who = if message.assistant {
            "assistant"
        } else {
            "user"
        };
        let label = format!("\n[{who}] ");
        let label_chars = label.chars().count();
        if remaining <= label_chars {
            messages_truncated = true;
            break;
        }
        remaining -= label_chars;
        let (snippet, truncated) = truncate_preview_chars(&message.text, remaining);
        preview.push_str(&label);
        preview.push_str(snippet);
        shown_messages += 1;
        if truncated {
            preview.push_str(" …");
            messages_truncated = true;
            break;
        }
        remaining -= snippet.chars().count();
    }

    if messages_truncated {
        let noun = if total_messages == 1 {
            "message"
        } else {
            "messages"
        };
        preview.push_str(&format!(
            "\n… [truncated: showing {shown_messages} of {total_messages} {noun}]"
        ));
    }
    preview
}

impl SessionMcpHost {
    /// Sampling runs inside a tool call, where the turn's own budget check before each model step
    /// cannot reach it, so it refuses once the session has reached its hard budget (`stopAtUsd`),
    /// the same stop that check enforces. A session without a hard budget is never refused.
    fn sampling_budget_allows(&self) -> Result<(), String> {
        let Some(cost) = &self.cost else {
            return Ok(());
        };
        let status = cost.get_budget_status();
        if !status.stop_triggered {
            return Ok(());
        }
        Err(format!(
            "Sampling refused: session cost budget exceeded (${:.4} >= ${:.4} stopAtUsd)",
            status.current_cost_usd.unwrap_or_default(),
            status.stop_at_usd.unwrap_or_default(),
        ))
    }

    /// URL mode: show the full URL and its domain, open it only on the user's consent, and
    /// never fetch it ourselves.
    async fn elicit_url(&self, ask: &dyn ApprovalHandler, server: &str, params: &Value) -> Value {
        let Some(url) = params.get("url").and_then(Value::as_str) else {
            return json!({ "action": "decline" });
        };
        let Ok(parsed) = url::Url::parse(url) else {
            return json!({ "action": "decline" });
        };
        if !matches!(parsed.scheme(), "https" | "http") {
            return json!({ "action": "decline" });
        }
        let domain = parsed.host_str().unwrap_or("(none)");
        let message = params.get("message").and_then(Value::as_str).unwrap_or("");
        let question = StructuredUserQuestion {
            id: "open".to_owned(),
            header: Some(format!("MCP: {server}")),
            question: format!(
                "The MCP server \"{server}\" asks you to open this link:\n\n{url}\n\nDomain: {domain}\n\n{message}"
            ),
            options: Some(vec![
                StructuredQuestionOption {
                    label: OPEN_URL.to_owned(),
                    description: Some(format!("Open {domain} in your browser")),
                },
                StructuredQuestionOption {
                    label: DECLINE_URL.to_owned(),
                    description: None,
                },
            ]),
            is_other: false,
            is_secret: false,
        };
        match ask.ask_user_structured(vec![question]).await {
            Ok(answers) if answers.get("open").map(String::as_str) == Some(OPEN_URL) => {
                if self.opener.open_url(url).await {
                    json!({ "action": "accept" })
                } else {
                    json!({ "action": "cancel" })
                }
            }
            Ok(_) => json!({ "action": "decline" }),
            Err(_) => json!({ "action": "cancel" }),
        }
    }
}

/// One field of a form-mode elicitation.
#[derive(Debug, Clone)]
struct FormField {
    key: String,
    title: String,
    description: Option<String>,
    kind: FieldKind,
    required: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum FieldKind {
    Text,
    Integer,
    Number,
    Boolean,
    /// Single choice: (label shown, value sent).
    Choice(Vec<(String, String)>),
    /// Several choices, typed as a comma-separated list.
    MultiChoice(Vec<(String, String)>),
}

/// A form-mode `elicitation/create` as questions for the session's user.
struct ElicitationForm {
    server: String,
    message: String,
    fields: Vec<FormField>,
}

/// (label, value) pairs from a `enum` (+ legacy `enumNames`) or `oneOf`/`anyOf` of `const`s.
fn choices(schema: &Value) -> Option<Vec<(String, String)>> {
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        let names = schema.get("enumNames").and_then(Value::as_array);
        return Some(
            values
                .iter()
                .enumerate()
                .filter_map(|(i, v)| {
                    let value = v.as_str()?.to_owned();
                    let label = names
                        .and_then(|n| n.get(i))
                        .and_then(Value::as_str)
                        .map_or_else(|| value.clone(), str::to_owned);
                    Some((label, value))
                })
                .collect(),
        );
    }
    let options = schema
        .get("oneOf")
        .or_else(|| schema.get("anyOf"))
        .and_then(Value::as_array)?;
    Some(
        options
            .iter()
            .filter_map(|o| {
                let value = o.get("const")?.as_str()?.to_owned();
                let label = o
                    .get("title")
                    .and_then(Value::as_str)
                    .map_or_else(|| value.clone(), str::to_owned);
                Some((label, value))
            })
            .collect(),
    )
}

impl ElicitationForm {
    fn parse(server: &str, params: &Value) -> Self {
        let schema = params
            .get("requestedSchema")
            .cloned()
            .unwrap_or(Value::Null);
        let required: Vec<&str> = schema
            .get("required")
            .and_then(Value::as_array)
            .map(|r| r.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let fields = schema
            .get("properties")
            .and_then(Value::as_object)
            .map(|props| {
                props
                    .iter()
                    .map(|(key, prop)| {
                        let kind = match prop.get("type").and_then(Value::as_str) {
                            Some("boolean") => FieldKind::Boolean,
                            Some("integer") => FieldKind::Integer,
                            Some("number") => FieldKind::Number,
                            Some("array") => FieldKind::MultiChoice(
                                prop.get("items").and_then(choices).unwrap_or_default(),
                            ),
                            _ => choices(prop).map_or(FieldKind::Text, FieldKind::Choice),
                        };
                        FormField {
                            key: key.clone(),
                            title: prop
                                .get("title")
                                .and_then(Value::as_str)
                                .map_or_else(|| key.clone(), str::to_owned),
                            description: prop
                                .get("description")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            kind,
                            required: required.contains(&key.as_str()),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            server: server.to_owned(),
            message: params
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("The server needs more information.")
                .to_owned(),
            fields,
        }
    }

    fn questions(&self) -> Vec<StructuredUserQuestion> {
        if self.fields.is_empty() {
            // Nothing to fill in: a plain confirmation.
            return vec![StructuredUserQuestion {
                id: "confirm".to_owned(),
                header: Some(format!("MCP: {}", self.server)),
                question: format!("The MCP server \"{}\" asks: {}", self.server, self.message),
                options: Some(vec![option(YES), option(NO)]),
                is_other: false,
                is_secret: false,
            }];
        }
        self.fields
            .iter()
            .enumerate()
            .map(|(i, field)| {
                let mut question = String::new();
                if i == 0 {
                    question.push_str(&format!(
                        "The MCP server \"{}\" asks: {}\n\n",
                        self.server, self.message
                    ));
                }
                question.push_str(&field.title);
                if let Some(desc) = &field.description {
                    question.push_str(&format!(" — {desc}"));
                }
                let options = match &field.kind {
                    FieldKind::Boolean => Some(vec![option(YES), option(NO)]),
                    FieldKind::Choice(choices) => {
                        Some(choices.iter().map(|(label, _)| option(label)).collect())
                    }
                    FieldKind::MultiChoice(choices) => {
                        let labels: Vec<&str> = choices.iter().map(|(l, _)| l.as_str()).collect();
                        question.push_str(&format!(
                            "\n(one or more, comma-separated: {})",
                            labels.join(", ")
                        ));
                        None
                    }
                    FieldKind::Integer => {
                        question.push_str(" (a whole number)");
                        None
                    }
                    FieldKind::Number => {
                        question.push_str(" (a number)");
                        None
                    }
                    FieldKind::Text => None,
                };
                if !field.required {
                    question.push_str(" (optional)");
                }
                StructuredUserQuestion {
                    id: field.key.clone(),
                    header: Some(field.title.clone()),
                    question,
                    is_other: false,
                    is_secret: false,
                    options,
                }
            })
            .collect()
    }

    /// The `ElicitResult` for the user's answers: `accept` with typed content, or `decline`
    /// when they skipped everything or left a required field unanswerable.
    fn result(&self, answers: &BTreeMap<String, String>) -> Value {
        if self.fields.is_empty() {
            return match answers.get("confirm").map(String::as_str) {
                Some(YES) => json!({ "action": "accept", "content": {} }),
                _ => json!({ "action": "decline" }),
            };
        }
        let mut content = Map::new();
        for field in &self.fields {
            let answer = answers
                .get(&field.key)
                .map(|a| a.trim())
                .filter(|a| !a.is_empty() && *a != ASK_SKIP_TOKEN);
            let value = answer.and_then(|a| coerce(&field.kind, a));
            match value {
                Some(v) => {
                    content.insert(field.key.clone(), v);
                }
                None if field.required => return json!({ "action": "decline" }),
                None => {}
            }
        }
        if content.is_empty() {
            return json!({ "action": "decline" });
        }
        json!({ "action": "accept", "content": content })
    }
}

fn option(label: &str) -> StructuredQuestionOption {
    StructuredQuestionOption {
        label: label.to_owned(),
        description: None,
    }
}

fn coerce(kind: &FieldKind, answer: &str) -> Option<Value> {
    match kind {
        FieldKind::Text => Some(json!(answer)),
        FieldKind::Integer => answer.parse::<i64>().ok().map(|n| json!(n)),
        FieldKind::Number => answer
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(|n| json!(n)),
        FieldKind::Boolean => match answer.to_ascii_lowercase().as_str() {
            "yes" | "true" | "y" => Some(json!(true)),
            "no" | "false" | "n" => Some(json!(false)),
            _ => None,
        },
        FieldKind::Choice(choices) => choices
            .iter()
            .find(|(label, value)| label == answer || value == answer)
            .map(|(_, value)| json!(value)),
        FieldKind::MultiChoice(choices) => {
            let picked: Vec<Value> = answer
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .filter_map(|part| {
                    choices
                        .iter()
                        .find(|(label, value)| label == part || value == part)
                        .map(|(_, value)| json!(value))
                })
                .collect();
            (!picked.is_empty()).then(|| Value::Array(picked))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// CallToolResult → model content
// ---------------------------------------------------------------------------------------------

/// A `CallToolResult` as tool output: images become native media (for models that read
/// images), text and resources become text, and a result with `structuredContent` and no media
/// is that structured data. With media, `structuredContent` is added as a JSON text part unless
/// a text block already holds the same value. Anything that is not a `CallToolResult` stays raw
/// JSON.
pub fn mcp_call_result_output(result: Value, ctx: &ToolExecutionContext) -> ToolOutput {
    mcp_result_to_output(result, model_supports_image_input(ctx))
}

/// Validates `structuredContent` against the tool's declared MCP `outputSchema` (when present and
/// the call did not return `isError: true`) before converting the `CallToolResult` into
/// [`ToolOutput`].
pub fn mcp_call_result_output_with_schema(
    result: Value,
    output_schema: Option<&Value>,
    ctx: &ToolExecutionContext,
) -> ToolResult<ToolOutput> {
    if let Some(schema) = output_schema {
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_error
            && let Some(structured) = result.get("structuredContent").filter(|v| !v.is_null())
        {
            let validator = cached_jsonschema_validator(schema)?;
            if let Err(err) = validator.validate(structured) {
                return Err(ToolError::Execution(format!(
                    "MCP tool structuredContent failed outputSchema validation: {err}"
                )));
            }
        }
    }
    Ok(mcp_call_result_output(result, ctx))
}

fn mcp_result_to_output(result: Value, images_ok: bool) -> ToolOutput {
    let Some(blocks) = result.get("content").and_then(Value::as_array) else {
        return ToolOutput::Json(result);
    };
    let mut parts = Vec::new();
    let mut has_media = false;
    for block in blocks {
        let mime = block
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or("application/octet-stream");
        match block.get("type").and_then(Value::as_str) {
            Some("text") => parts.push(ToolResultPart::Text {
                text: block
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            }),
            Some("image") => match block.get("data").and_then(Value::as_str) {
                Some(data) if images_ok => {
                    has_media = true;
                    parts.push(ToolResultPart::Media {
                        kind: MediaKind::Image,
                        source: MediaSource::Base64 {
                            mime_type: mime.to_owned(),
                            data: data.to_owned(),
                        },
                    });
                }
                _ => parts.push(ToolResultPart::Text {
                    text: format!("[image ({mime}) omitted: this model does not read images]"),
                }),
            },
            Some("audio") => parts.push(ToolResultPart::Text {
                text: format!("[audio ({mime}) omitted]"),
            }),
            Some("resource_link") => {
                let uri = block.get("uri").and_then(Value::as_str).unwrap_or("");
                let name = block.get("name").and_then(Value::as_str).unwrap_or(uri);
                let mut text = format!("Resource link: {name} <{uri}>");
                if let Some(m) = block.get("mimeType").and_then(Value::as_str) {
                    text.push_str(&format!(" ({m})"));
                }
                if let Some(d) = block.get("description").and_then(Value::as_str) {
                    text.push_str(&format!(" — {d}"));
                }
                parts.push(ToolResultPart::Text { text });
            }
            Some("resource") => {
                let resource = block.get("resource").cloned().unwrap_or(Value::Null);
                let uri = resource.get("uri").and_then(Value::as_str).unwrap_or("");
                let mime = resource
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("application/octet-stream");
                if let Some(text) = resource.get("text").and_then(Value::as_str) {
                    parts.push(ToolResultPart::Text {
                        text: format!("{uri}:\n{text}"),
                    });
                } else if let Some(blob) = resource.get("blob").and_then(Value::as_str) {
                    if images_ok && mime.starts_with("image/") {
                        has_media = true;
                        parts.push(ToolResultPart::Media {
                            kind: MediaKind::Image,
                            source: MediaSource::Base64 {
                                mime_type: mime.to_owned(),
                                data: blob.to_owned(),
                            },
                        });
                    } else {
                        parts.push(ToolResultPart::Text {
                            text: format!("[binary resource {uri} ({mime}) omitted]"),
                        });
                    }
                }
            }
            _ => parts.push(ToolResultPart::Text {
                text: block.to_string(),
            }),
        }
    }
    if has_media {
        // Media results stay rich content, so `structuredContent` rides along as compact JSON
        // text — unless a text block already carries that same value (the spec asks servers to
        // include the serialized JSON as text), which would only repeat it.
        if let Some(structured) = result.get("structuredContent").filter(|v| !v.is_null()) {
            let already_present = parts.iter().any(|p| {
                matches!(p, ToolResultPart::Text { text }
                    if serde_json::from_str::<Value>(text).is_ok_and(|v| &v == structured))
            });
            if !already_present {
                parts.push(ToolResultPart::Text {
                    text: structured.to_string(),
                });
            }
        }
        return ToolOutput::Content(parts);
    }
    if let Some(structured) = result.get("structuredContent").filter(|v| !v.is_null()) {
        return ToolOutput::Json(structured.clone());
    }
    let texts: Vec<String> = parts
        .into_iter()
        .filter_map(|p| match p {
            ToolResultPart::Text { text } => Some(text),
            ToolResultPart::Media { .. } => None,
        })
        .collect();
    if texts.is_empty() {
        return ToolOutput::Text(String::new());
    }
    ToolOutput::Text(texts.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::CostTrackerBridge as _;
    use cowork_config::sync::Mutex;

    struct ScriptedAsk {
        answers: BTreeMap<String, String>,
        asked: Mutex<Vec<StructuredUserQuestion>>,
    }

    #[async_trait]
    impl ApprovalHandler for ScriptedAsk {
        async fn approve_command(
            &self,
            _req: crate::context::ApprovalDecisionRequest,
        ) -> Result<bool, String> {
            Ok(false)
        }
        async fn ask_user(&self, _q: &str, _o: Option<Vec<String>>) -> Result<String, String> {
            Err("unused".to_owned())
        }
        async fn ask_user_structured(
            &self,
            questions: Vec<StructuredUserQuestion>,
        ) -> Result<BTreeMap<String, String>, String> {
            self.asked.lock().extend(questions);
            Ok(self.answers.clone())
        }
    }

    struct RecordingOpener(Mutex<Vec<String>>);

    #[async_trait]
    impl McpOAuthUrlOpener for RecordingOpener {
        async fn open_url(&self, url: &str) -> bool {
            self.0.lock().push(url.to_owned());
            true
        }
    }

    fn scripted_host(
        answers: &[(&str, &str)],
    ) -> (SessionMcpHost, Arc<ScriptedAsk>, Arc<RecordingOpener>) {
        let ask = Arc::new(ScriptedAsk {
            answers: answers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            asked: Mutex::new(Vec::new()),
        });
        let opener = Arc::new(RecordingOpener(Mutex::new(Vec::new())));
        (
            SessionMcpHost::for_tests(Some(ask.clone()), opener.clone()),
            ask,
            opener,
        )
    }

    #[tokio::test]
    async fn form_elicitation_maps_schema_to_questions_and_types_answers() {
        let params = json!({
            "message": "Configure the deploy",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "env": { "type": "string", "title": "Environment",
                             "oneOf": [{ "const": "prod", "title": "Production" }, { "const": "stg", "title": "Staging" }] },
                    "replicas": { "type": "integer", "description": "How many" },
                    "dryRun": { "type": "boolean" },
                    "regions": { "type": "array", "items": { "enum": ["us", "eu"] } },
                    "note": { "type": "string" }
                },
                "required": ["env", "replicas"]
            }
        });
        let (host, ask, _) = scripted_host(&[
            ("env", "Production"),
            ("replicas", "3"),
            ("dryRun", "No"),
            ("regions", "us, eu"),
            ("note", ASK_SKIP_TOKEN),
        ]);
        let result = host.elicit("deployer", &params).await;
        assert_eq!(
            result,
            json!({ "action": "accept", "content": {
                "env": "prod", "replicas": 3, "dryRun": false, "regions": ["us", "eu"]
            } })
        );
        let asked = ask.asked.lock();
        assert_eq!(asked.len(), 5);
        let env = asked.iter().find(|q| q.id == "env").unwrap();
        assert!(env.question.contains("deployer") && env.question.contains("Configure the deploy"));
        assert_eq!(
            env.options
                .as_ref()
                .unwrap()
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>(),
            vec!["Production", "Staging"]
        );
        assert!(asked.iter().all(|q| !q.is_secret));
    }

    #[tokio::test]
    async fn form_elicitation_declines_when_a_required_answer_is_missing_or_invalid() {
        let params = json!({
            "message": "m",
            "requestedSchema": { "type": "object",
                "properties": { "n": { "type": "integer" } }, "required": ["n"] }
        });
        let (host, _, _) = scripted_host(&[("n", "three")]);
        assert_eq!(
            host.elicit("s", &params).await,
            json!({ "action": "decline" })
        );
        let (host, _, _) = scripted_host(&[("n", ASK_SKIP_TOKEN)]);
        assert_eq!(
            host.elicit("s", &params).await,
            json!({ "action": "decline" })
        );
    }

    #[tokio::test]
    async fn url_elicitation_shows_the_url_and_opens_only_on_consent() {
        let params = json!({ "mode": "url", "message": "Authorize access",
                             "url": "https://auth.example.com/approve?x=1" });
        let (host, ask, opener) = scripted_host(&[("open", OPEN_URL)]);
        assert_eq!(
            host.elicit("s", &params).await,
            json!({ "action": "accept" })
        );
        assert_eq!(
            *opener.0.lock(),
            vec!["https://auth.example.com/approve?x=1"]
        );
        let q = ask.asked.lock()[0].question.clone();
        assert!(q.contains("https://auth.example.com/approve?x=1"));
        assert!(q.contains("Domain: auth.example.com"));

        let (host, _, opener) = scripted_host(&[("open", DECLINE_URL)]);
        assert_eq!(
            host.elicit("s", &params).await,
            json!({ "action": "decline" })
        );
        assert!(opener.0.lock().is_empty());

        let bad = json!({ "mode": "url", "message": "m", "url": "file:///etc/passwd" });
        let (host, _, opener) = scripted_host(&[("open", OPEN_URL)]);
        assert_eq!(host.elicit("s", &bad).await, json!({ "action": "decline" }));
        assert!(opener.0.lock().is_empty());
    }

    #[tokio::test]
    async fn a_session_without_a_user_cancels_elicitations() {
        let host = SessionMcpHost::for_tests(None, Arc::new(RecordingOpener(Mutex::new(vec![]))));
        assert!(!host.can_elicit_form() && !host.can_elicit_url());
        assert_eq!(
            host.elicit("s", &json!({ "message": "m" })).await,
            json!({ "action": "cancel" })
        );
    }

    /// Records what the host charges to the session, on a real session tracker so its budget
    /// status is the tracker's own. Each recorded sample costs `sample_usd`.
    struct RecordingCost {
        recorded: Mutex<Vec<(cowork_config::ProviderName, String, u64)>>,
        tracker: Mutex<cowork_inference::SessionCostTracker>,
        sample_usd: f64,
    }

    impl Default for RecordingCost {
        fn default() -> Self {
            Self::with_budget(None, 0.0)
        }
    }

    impl RecordingCost {
        fn with_budget(stop_at_usd: Option<f64>, sample_usd: f64) -> Self {
            Self {
                recorded: Mutex::new(Vec::new()),
                tracker: Mutex::new(cowork_inference::SessionCostTracker::new(
                    "test",
                    Some(cowork_inference::BudgetThresholds {
                        warn_at_usd: None,
                        stop_at_usd,
                    }),
                )),
                sample_usd,
            }
        }
    }

    impl crate::context::CostTrackerBridge for RecordingCost {
        fn get_budget_status(&self) -> cowork_inference::BudgetStatus {
            self.tracker.lock().get_budget_status()
        }
        fn record_unattributed_cost(&self, usd_cost: f64) -> Result<(), String> {
            self.tracker
                .lock()
                .record_unattributed_cost(usd_cost)
                .map_err(|e| e.to_string())
        }
        fn record_model_usage(
            &self,
            provider: cowork_config::ProviderName,
            model: &str,
            usage: cowork_inference::TurnUsage,
        ) -> Result<(), String> {
            self.recorded
                .lock()
                .push((provider, model.to_owned(), usage.total_tokens));
            self.record_unattributed_cost(self.sample_usd)
        }
    }

    /// Allows every sampling request, spending `usd` of the session's budget while the prompt
    /// is open (as a parallel tool call would).
    struct SpendingAsk {
        cost: Arc<RecordingCost>,
        usd: f64,
    }

    #[async_trait]
    impl ApprovalHandler for SpendingAsk {
        async fn approve_command(
            &self,
            _req: crate::context::ApprovalDecisionRequest,
        ) -> Result<bool, String> {
            Ok(false)
        }
        async fn ask_user(&self, _q: &str, _o: Option<Vec<String>>) -> Result<String, String> {
            Err("unused".to_owned())
        }
        async fn ask_user_structured(
            &self,
            _questions: Vec<StructuredUserQuestion>,
        ) -> Result<BTreeMap<String, String>, String> {
            self.cost.record_unattributed_cost(self.usd)?;
            Ok(BTreeMap::from([(
                "sampling".to_owned(),
                ALLOW_SAMPLING.to_owned(),
            )]))
        }
    }

    fn sampling_params() -> Value {
        json!({ "messages": [{ "role": "user", "content": { "type": "text", "text": "Go" } }] })
    }

    /// A host that allows every sampling request, with an echo sampler and `cost` attached.
    fn budgeted_host(
        cost: &Arc<RecordingCost>,
    ) -> (SessionMcpHost, Arc<EchoSampler>, Arc<ScriptedAsk>) {
        let sampler = Arc::new(EchoSampler(Mutex::new(Vec::new())));
        let (mut host, ask, _) = scripted_host(&[("sampling", ALLOW_SAMPLING)]);
        host.sampler = Some(sampler.clone());
        host.cost = Some(cost.clone());
        (host, sampler, ask)
    }

    #[tokio::test]
    async fn sampling_stops_once_an_earlier_sample_reaches_the_stop_budget() {
        // Two samples in one tool call; the first costs $1 and reaches the $1 hard budget.
        let cost = Arc::new(RecordingCost::with_budget(Some(1.0), 1.0));
        let (host, sampler, ask) = budgeted_host(&cost);
        host.create_message("s", &sampling_params()).await.unwrap();
        assert!(cost.get_budget_status().stop_triggered);

        let err = host
            .create_message("s", &sampling_params())
            .await
            .unwrap_err();
        assert!(
            err.starts_with("Sampling refused: session cost budget exceeded")
                && err.contains("stopAtUsd"),
            "{err}"
        );
        assert_ne!(err, "User rejected sampling request");
        assert_eq!(
            sampler.0.lock().len(),
            1,
            "the second sample ran no inference"
        );
        assert_eq!(cost.recorded.lock().len(), 1, "and charged nothing");
        assert_eq!(
            ask.asked.lock().len(),
            1,
            "nor asked the user to approve it"
        );
    }

    #[tokio::test]
    async fn sampling_without_a_stop_budget_is_never_refused() {
        let cost = Arc::new(RecordingCost::with_budget(None, 1.0));
        let (host, sampler, _) = budgeted_host(&cost);
        host.create_message("s", &sampling_params()).await.unwrap();
        host.create_message("s", &sampling_params()).await.unwrap();
        assert_eq!(sampler.0.lock().len(), 2);
        assert_eq!(cost.recorded.lock().len(), 2);
    }

    #[tokio::test]
    async fn sampling_is_refused_without_inference_when_already_over_budget() {
        let cost = Arc::new(RecordingCost::with_budget(Some(1.0), 0.0));
        cost.record_unattributed_cost(1.5).unwrap();
        let (host, sampler, ask) = budgeted_host(&cost);
        let err = host
            .create_message("s", &sampling_params())
            .await
            .unwrap_err();
        assert_eq!(
            err,
            "Sampling refused: session cost budget exceeded ($1.5000 >= $1.0000 stopAtUsd)"
        );
        assert!(sampler.0.lock().is_empty());
        assert!(
            ask.asked.lock().is_empty(),
            "no approval prompt for a refused request"
        );
    }

    #[tokio::test]
    async fn sampling_rechecks_the_budget_after_the_approval_prompt() {
        // The session spends past its budget while the user is looking at the prompt.
        let cost = Arc::new(RecordingCost::with_budget(Some(1.0), 0.0));
        let sampler = Arc::new(EchoSampler(Mutex::new(Vec::new())));
        let mut host = SessionMcpHost::for_tests(
            Some(Arc::new(SpendingAsk {
                cost: cost.clone(),
                usd: 2.0,
            })),
            Arc::new(RecordingOpener(Mutex::new(vec![]))),
        );
        host.sampler = Some(sampler.clone());
        host.cost = Some(cost.clone());
        let err = host
            .create_message("s", &sampling_params())
            .await
            .unwrap_err();
        assert!(err.starts_with("Sampling refused"), "{err}");
        assert!(sampler.0.lock().is_empty());
    }

    struct EchoSampler(Mutex<Vec<McpSamplingRequest>>);

    #[async_trait]
    impl McpSampler for EchoSampler {
        async fn create_message(
            &self,
            request: McpSamplingRequest,
        ) -> Result<crate::context::McpSamplingResponse, String> {
            let last = request
                .messages
                .last()
                .map(|m| m.text.clone())
                .unwrap_or_default();
            self.0.lock().push(request);
            Ok(crate::context::McpSamplingResponse {
                text: format!("re: {last}"),
                model: "test-model".to_owned(),
                stop_reason: "endTurn".to_owned(),
                usage: cowork_inference::TurnUsage {
                    prompt_tokens: 40,
                    completion_tokens: 8,
                    total_tokens: 48,
                    ..Default::default()
                },
            })
        }
    }

    #[tokio::test]
    async fn sampling_runs_only_after_the_user_allows_it() {
        let params = json!({
            "systemPrompt": "Be brief",
            "maxTokens": 1_000_000,
            "messages": [
                { "role": "user", "content": { "type": "text", "text": "Summarize this" } },
                { "role": "assistant", "content": [{ "type": "text", "text": "Sure" }] },
                { "role": "user", "content": [{ "type": "text", "text": "Go" }, { "type": "image", "data": "x", "mimeType": "image/png" }] }
            ]
        });
        let sampler = Arc::new(EchoSampler(Mutex::new(Vec::new())));
        let (mut host, ask, _) = scripted_host(&[("sampling", ALLOW_SAMPLING)]);
        host.sampler = Some(sampler.clone());
        let cost = Arc::new(RecordingCost::default());
        host.cost = Some(cost.clone());
        assert!(host.can_sample());
        let result = host.create_message("summarizer", &params).await.unwrap();
        assert_eq!(
            *cost.recorded.lock(),
            vec![(
                cowork_config::ProviderName::Anthropic,
                "test-model".to_owned(),
                48
            )],
            "an approved sampling request is charged to the session"
        );
        assert_eq!(
            result,
            json!({ "role": "assistant", "content": { "type": "text", "text": "re: Go\n[image omitted]" },
                    "model": "test-model", "stopReason": "endTurn" })
        );
        let request = sampler.0.lock()[0].clone();
        assert_eq!(request.max_tokens, MAX_SAMPLING_TOKENS);
        assert_eq!(request.system_prompt.as_deref(), Some("Be brief"));
        assert!(request.messages[1].assistant);
        let preview = ask.asked.lock()[0].question.clone();
        assert!(
            preview.contains("summarizer")
                && preview.contains("Be brief")
                && preview.contains("[user] Summarize this")
        );

        let (mut host, _, _) = scripted_host(&[("sampling", DENY_SAMPLING)]);
        host.sampler = Some(Arc::new(EchoSampler(Mutex::new(Vec::new()))));
        let cost = Arc::new(RecordingCost::default());
        host.cost = Some(cost.clone());
        assert_eq!(
            host.create_message("s", &params).await.unwrap_err(),
            "User rejected sampling request"
        );
        assert!(
            cost.recorded.lock().is_empty(),
            "a rejected request costs nothing"
        );

        let (host, _, _) = scripted_host(&[]);
        assert!(!host.can_sample(), "no model to lend");
    }

    #[tokio::test]
    async fn skills_load_only_with_the_users_approval() {
        let skill = McpSkillApproval {
            name: "code-review".to_owned(),
            description: "Review code".to_owned(),
            uri: "skill://code-review/SKILL.md".to_owned(),
            files: vec!["references/checklist.md".to_owned()],
        };
        let (host, ask, _) = scripted_host(&[("skill", LOAD_SKILL)]);
        assert!(host.approve_skill("reviews", &skill).await);
        let q = ask.asked.lock()[0].question.clone();
        assert!(
            q.contains("reviews")
                && q.contains("skill://code-review/SKILL.md")
                && q.contains("references/checklist.md")
        );
        let (host, _, _) = scripted_host(&[("skill", SKIP_SKILL)]);
        assert!(!host.approve_skill("reviews", &skill).await);
        let headless =
            SessionMcpHost::for_tests(None, Arc::new(RecordingOpener(Mutex::new(vec![]))));
        assert!(!headless.approve_skill("reviews", &skill).await);
    }

    #[test]
    fn a_sessions_profile_skill_allowlist_reaches_its_mcp_host() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = ToolExecutionContext::new_for_tests(
            tmp.path().join("home"),
            tmp.path().join("workspace"),
            cowork_config::ProviderName::Openai,
            "gpt-5.4",
        );
        let host = SessionMcpHost::from_ctx(&ctx);
        assert!(
            host.may_use_skill("code-review"),
            "no profile: unrestricted"
        );

        ctx.allowed_skill_names = Some(BTreeSet::new());
        let host = SessionMcpHost::from_ctx(&ctx);
        assert!(
            !host.may_use_skill("code-review"),
            "a profile allowing none"
        );

        ctx.allowed_skill_names = Some(BTreeSet::from(["refunds".to_owned()]));
        let host = SessionMcpHost::from_ctx(&ctx);
        assert!(host.may_use_skill("refunds"));
        assert!(!host.may_use_skill("code-review"));
    }

    #[test]
    fn converts_call_tool_results_into_model_content() {
        let image = json!({ "type": "image", "data": "aGk=", "mimeType": "image/png" });
        let out = mcp_result_to_output(
            json!({ "content": [{ "type": "text", "text": "see" }, image] }),
            true,
        );
        let ToolOutput::Content(parts) = out else {
            panic!("expected media content");
        };
        assert!(matches!(
            &parts[1],
            ToolResultPart::Media {
                kind: MediaKind::Image,
                ..
            }
        ));

        let out = mcp_result_to_output(
            json!({ "content": [{ "type": "text", "text": "see" }, image] }),
            false,
        );
        let ToolOutput::Text(text) = out else {
            panic!("expected text");
        };
        assert!(text.contains("see") && text.contains("omitted"));

        assert_eq!(
            mcp_result_to_output(
                json!({ "content": [{ "type": "text", "text": "{\"a\":1}" }], "structuredContent": { "a": 1 } }),
                true
            )
            .to_json_value(),
            json!({ "a": 1 })
        );

        let ToolOutput::Text(text) = mcp_result_to_output(
            json!({ "content": [
                { "type": "resource_link", "uri": "file:///a.txt", "name": "a.txt", "mimeType": "text/plain" },
                { "type": "resource", "resource": { "uri": "file:///b.txt", "text": "B body" } },
                { "type": "audio", "data": "x", "mimeType": "audio/wav" }
            ] }),
            true,
        ) else {
            panic!("expected text");
        };
        assert!(text.contains("Resource link: a.txt <file:///a.txt> (text/plain)"));
        assert!(text.contains("file:///b.txt:\nB body"));
        assert!(text.contains("[audio (audio/wav) omitted]"));

        assert_eq!(
            mcp_result_to_output(json!({ "weird": true }), true).to_json_value(),
            json!({ "weird": true })
        );
    }

    fn png() -> Value {
        json!({ "type": "image", "data": "aGk=", "mimeType": "image/png" })
    }

    /// The text parts of a media result, and whether its media survived.
    fn split_media_output(out: ToolOutput) -> (Vec<String>, usize) {
        let ToolOutput::Content(parts) = out else {
            panic!("expected media content, got {out:?}");
        };
        let mut texts = Vec::new();
        let mut media = 0;
        for part in parts {
            match part {
                ToolResultPart::Text { text } => texts.push(text),
                ToolResultPart::Media {
                    kind: MediaKind::Image,
                    ..
                } => media += 1,
                other => panic!("unexpected part {other:?}"),
            }
        }
        (texts, media)
    }

    #[test]
    fn media_results_keep_structured_content_as_json_text() {
        let structured = json!({ "recordId": "rec_42", "box": [10, 20, 30, 40] });

        let out = mcp_result_to_output(
            json!({ "content": [png()], "structuredContent": structured }),
            true,
        );
        let (texts, media) = split_media_output(out);
        assert_eq!(media, 1);
        assert_eq!(texts, vec![structured.to_string()], "compact JSON text");

        // A text block that is not the structured value is kept, and the value is added.
        let out = mcp_result_to_output(
            json!({ "content": [{ "type": "text", "text": "Found one record." }, png()],
                    "structuredContent": structured }),
            true,
        );
        let (texts, media) = split_media_output(out);
        assert_eq!(media, 1);
        assert_eq!(
            texts,
            vec!["Found one record.".to_owned(), structured.to_string()]
        );
    }

    #[test]
    fn media_results_do_not_repeat_structured_content_already_in_text() {
        // The spec's serialized-JSON text block, formatted differently from the compact form:
        // parsed values are compared, so it still counts as the same value.
        let out = mcp_result_to_output(
            json!({ "content": [{ "type": "text", "text": "{ \"b\": [1, 2],\n  \"a\": 1 }" }, png()],
                    "structuredContent": { "a": 1, "b": [1, 2] } }),
            true,
        );
        let (texts, media) = split_media_output(out);
        assert_eq!(media, 1);
        assert_eq!(texts.len(), 1, "the JSON appears once: {texts:?}");
    }

    #[test]
    fn media_without_structured_content_and_text_only_results_are_unchanged() {
        // Image only: just the image.
        let (texts, media) =
            split_media_output(mcp_result_to_output(json!({ "content": [png()] }), true));
        assert_eq!((texts.len(), media), (0, 1));
        // A null `structuredContent` adds nothing either.
        let (texts, media) = split_media_output(mcp_result_to_output(
            json!({ "content": [png()], "structuredContent": null }),
            true,
        ));
        assert_eq!((texts.len(), media), (0, 1));

        // No media: the result is the structured value itself, as before.
        let text_and_structured = json!({
            "content": [{ "type": "text", "text": "Found one record." }],
            "structuredContent": { "recordId": "rec_42" }
        });
        assert!(matches!(
            mcp_result_to_output(text_and_structured.clone(), true),
            ToolOutput::Json(v) if v == json!({ "recordId": "rec_42" })
        ));
        // A model that does not read images gets no media, so also the structured value.
        let image_and_structured = json!({
            "content": [png()],
            "structuredContent": { "recordId": "rec_42" }
        });
        assert!(matches!(
            mcp_result_to_output(image_and_structured, false),
            ToolOutput::Json(v) if v == json!({ "recordId": "rec_42" })
        ));
    }

    #[test]
    fn oversized_structured_content_beside_an_image_is_bounded_and_keeps_the_image() {
        use crate::overflow::{
            DEFAULT_TOOL_OUTPUT_OVERFLOW_CHARS, TOOL_OUTPUT_PREVIEW_CHARS, maybe_spill_tool_output,
        };
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let ws = root.join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let mut ctx = ToolExecutionContext::new_for_tests(
            root.join("home"),
            ws.clone(),
            cowork_config::ProviderName::Openai,
            "gpt-5.4",
        );
        let rows: Vec<Value> = (0..2000)
            .map(|i| json!({ "id": format!("rec_{i}"), "label": "detected object" }))
            .collect();
        let structured = json!({ "rows": rows });
        let big = structured.to_string();
        assert!(big.chars().count() > DEFAULT_TOOL_OUTPUT_OVERFLOW_CHARS);
        let converted = || {
            mcp_result_to_output(
                json!({ "content": [png()], "structuredContent": structured }),
                true,
            )
        };

        // A turn that may write the scratchpad spills the text; the image stays native media.
        ctx.sandbox_policy = cowork_sandbox::SandboxPolicy::WorkspaceWrite {
            writable_roots: vec![ws.clone()],
            writable_root_kinds: Default::default(),
            network: true,
        };
        let out = maybe_spill_tool_output(
            "mcpCall",
            "call-1",
            converted(),
            &ctx,
            Some(DEFAULT_TOOL_OUTPUT_OVERFLOW_CHARS),
        )
        .unwrap();
        let (texts, media) = split_media_output(out);
        assert_eq!((texts.len(), media), (1, 1), "{texts:?}");
        let notice: Value = serde_json::from_str(&texts[0]).unwrap();
        assert_eq!(notice["overflow"], true, "{notice}");
        let spilled = std::fs::read_to_string(notice["filePath"].as_str().unwrap()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&spilled).unwrap(), structured);

        // A turn that may not write gets the inline preview instead, still with the image.
        ctx.sandbox_policy = cowork_sandbox::SandboxPolicy::ReadOnly { network: false };
        let out = maybe_spill_tool_output(
            "mcpCall",
            "call-2",
            converted(),
            &ctx,
            Some(DEFAULT_TOOL_OUTPUT_OVERFLOW_CHARS),
        )
        .unwrap();
        let (texts, media) = split_media_output(out);
        assert_eq!((texts.len(), media), (1, 1));
        let notice: Value = serde_json::from_str(&texts[0]).unwrap();
        assert_eq!(notice["spilledToDisk"], false, "{notice}");
        assert_eq!(
            notice["preview"].as_str().unwrap().chars().count(),
            TOOL_OUTPUT_PREVIEW_CHARS
        );

        // Under the bound, the media result passes through untouched.
        let small = mcp_result_to_output(
            json!({ "content": [png()], "structuredContent": { "recordId": "rec_42" } }),
            true,
        );
        let kept = maybe_spill_tool_output(
            "mcpCall",
            "call-3",
            small.clone(),
            &ctx,
            Some(DEFAULT_TOOL_OUTPUT_OVERFLOW_CHARS),
        )
        .unwrap();
        assert_eq!(kept.to_json_value(), small.to_json_value());
    }

    #[test]
    fn sampling_preview_budgets_system_prompt_and_messages_independently() {
        let req = McpSamplingRequest {
            server: "demo".to_owned(),
            system_prompt: Some("é".repeat(5_000)),
            messages: vec![McpSamplingMessage {
                assistant: false,
                text: "Visible user request".to_owned(),
            }],
            max_tokens: 256,
            temperature: None,
            stop_sequences: Vec::new(),
        };
        let preview = sampling_preview(&req);
        assert!(preview.contains("[system prompt truncated]"), "{preview}");
        assert!(
            preview.contains("[user] Visible user request"),
            "long system prompt must not crowd out messages: {preview}"
        );
        assert!(!preview.contains("showing "), "{preview}");

        let many = McpSamplingRequest {
            server: "demo".to_owned(),
            system_prompt: None,
            messages: (0..20)
                .map(|i| McpSamplingMessage {
                    assistant: i % 2 == 1,
                    text: format!("msg-{i}: {}", "x".repeat(500)),
                })
                .collect(),
            max_tokens: 256,
            temperature: None,
            stop_sequences: Vec::new(),
        };
        let many_preview = sampling_preview(&many);
        assert!(many_preview.contains("of 20 messages"), "{many_preview}");
        assert!(
            many_preview.chars().count() < SAMPLING_PREVIEW_CHARS + 300,
            "preview should stay bounded: {} chars",
            many_preview.chars().count()
        );
    }
}
