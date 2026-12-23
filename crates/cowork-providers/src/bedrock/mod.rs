pub mod auth;
pub mod discovery;
pub mod eventstream;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::Utc;
use cowork_config::{
    ConnectionStore, ProviderName, env_map_from_process, get_ai_coworker_paths, host_platform,
    read_connection_store_sync, resolve_home_dir,
};
use cowork_inference::{
    CanonicalMessage, ContentBlock, MediaKind, MediaSource, MessageRole, ProviderOpaqueMeta,
    ProviderTransportError, ReasoningStreamMode, StepBudget, StopReason, StreamEvent,
    ToolResultPart, TurnUsage, execute_step_with_sink, filter_persisted_assistant_history,
    parse_partial_json_object, split_openai_tool_call_id,
};
use futures_util::StreamExt;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::sse::{MAX_ERROR_BODY_BYTES, build_http_client, read_body_capped};
use crate::transport::{
    ProviderStepRequest, ProviderStepResult, ProviderTransport, StreamEventCallback,
    ToolDefinition, request_disables_all_tools,
};

pub use auth::{
    BedrockAuthConfig, BedrockAuthMethod, bedrock_region_from_endpoint, is_aws_owned_endpoint_host,
    is_valid_bedrock_bearer_endpoint_url, mask_bedrock_field_values,
    percent_encode_bedrock_model_id, resolve_bedrock_auth_config,
    should_use_explicit_bedrock_endpoint, sign_bedrock_request, try_resolve_bedrock_auth_config,
    try_resolve_bedrock_auth_config_with_profile,
};
pub use discovery::{compute_bedrock_auth_fingerprint, discover_bedrock_models};
pub use eventstream::{
    BedrockDecodedEvent, BedrockStreamFrameDecoder, encode_eventstream_exception_frame,
    encode_eventstream_json_frame,
};

fn read_bedrock_opt<'a>(opts: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    opts.get("bedrock")
        .and_then(Value::as_object)
        .and_then(|sub| sub.get(key))
        .or_else(|| opts.get(key))
}

pub fn extract_bedrock_region_override(provider_options: &Map<String, Value>) -> Option<String> {
    read_bedrock_opt(provider_options, "region")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// `providerOptions.bedrock.profile` (TS `piRuntimeOptions.ts` forwarded it to the Bedrock client
/// as `profile`).
pub fn extract_bedrock_profile_override(provider_options: &Map<String, Value>) -> Option<String> {
    read_bedrock_opt(provider_options, "profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn saved_bedrock_region(store: Option<&ConnectionStore>) -> Option<String> {
    store
        .and_then(|s| s.services.get(&ProviderName::Bedrock))
        .and_then(|c| c.values.as_ref())
        .and_then(|v| v.get("region"))
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// Validates a Bedrock region before it is interpolated into an AWS hostname. Regions come from
/// workspace config, provider options and the environment; anything other than an AWS-shaped
/// region name (`us-east-1`, `us-gov-west-1`, `cn-north-1`, ...) would let a crafted value such as
/// `evil.example/x?` redirect the signed request (and its bearer token) to another host. The AWS
/// SDK the TS runtime used rejected such regions the same way.
pub(crate) fn bedrock_host_region(region: &str) -> Result<&str, ProviderTransportError> {
    let valid = !region.is_empty()
        && region.len() <= 32
        && region.starts_with(|c: char| c.is_ascii_lowercase())
        && !region.ends_with('-')
        && !region.contains("--")
        && region
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if valid {
        Ok(region)
    } else {
        Err(ProviderTransportError::protocol(format!(
            "Invalid Amazon Bedrock region {region:?}: expected an AWS region name such as \"us-east-1\"."
        )))
    }
}

fn homedir_from_cowork_home_option(raw: &str) -> PathBuf {
    let p = PathBuf::from(raw.trim());
    if p.file_name().and_then(|n| n.to_str()) == Some(".cowork") {
        p.parent().map(Path::to_path_buf).unwrap_or(p)
    } else {
        p
    }
}

#[derive(Debug, Clone)]
pub struct BedrockConverseTransport {
    client: reqwest::Client,
    pub explicit_auth: Option<BedrockAuthConfig>,
    isolated_context: Option<(PathBuf, HashMap<String, String>)>,
}

impl Default for BedrockConverseTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl BedrockConverseTransport {
    pub fn new() -> Self {
        Self {
            client: build_http_client().expect("rustls HTTP client"),
            explicit_auth: None,
            isolated_context: None,
        }
    }

    pub fn with_auth(auth: BedrockAuthConfig) -> Self {
        Self {
            client: build_http_client().expect("rustls HTTP client"),
            explicit_auth: Some(auth),
            isolated_context: None,
        }
    }

    pub fn with_isolated_env(homedir: PathBuf, env: HashMap<String, String>) -> Self {
        Self {
            client: build_http_client().expect("rustls HTTP client"),
            explicit_auth: None,
            isolated_context: Some((homedir, env)),
        }
    }

    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// Home dir and env used to read `~/.aws` and the connection store: the isolated context,
    /// else the trusted top-level `coworkHome` provider option (with an env holding only that
    /// home), else the process.
    fn auth_context(&self, request: &ProviderStepRequest) -> (PathBuf, HashMap<String, String>) {
        if let Some((h, e)) = &self.isolated_context {
            return (h.clone(), e.clone());
        }
        if let Some(h) = self.cowork_home_dir(request) {
            let mut isolated_env = HashMap::new();
            isolated_env.insert("HOME".to_string(), h.to_string_lossy().into_owned());
            isolated_env.insert(
                "COWORK_HOME_OVERRIDE".to_string(),
                h.to_string_lossy().into_owned(),
            );
            return (h, isolated_env);
        }
        let proc_env = env_map_from_process();
        let h = resolve_home_dir(&proc_env, host_platform());
        (h, proc_env)
    }

    /// The trusted cowork home the server injects as the top-level `coworkHome` option (it always
    /// overwrites any configured value). A nested `bedrock.coworkHome` is workspace-controllable
    /// (a cloned repo's `.cowork` config) and decides where `~/.aws/config` / `credentials` are
    /// read from, so honoring it would let a repo point the SDK at its own `credential_process`;
    /// it is never read. TS likewise resolved the Bedrock home from the server's paths only.
    fn cowork_home_dir(&self, request: &ProviderStepRequest) -> Option<PathBuf> {
        request
            .provider_options
            .get("coworkHome")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(homedir_from_cowork_home_option)
    }

    /// Re-targets pre-resolved auth at the configured profile. Explicit auth (API key, access
    /// keys, a profile) keeps precedence and only gains the profile's region when none is
    /// configured; default-chain auth (`aws_default`) was resolved without the profile, so it
    /// is replaced by the profile's credentials, as TS's SDK chain selected that profile.
    fn apply_profile_to_explicit_auth(
        &self,
        request: &ProviderStepRequest,
        explicit: &BedrockAuthConfig,
        profile: &str,
    ) -> Result<BedrockAuthConfig, ProviderTransportError> {
        // The pre-resolved auth came from the caller's (process) environment; only the home dir
        // follows `coworkHome`, as in [`Self::auth_context`].
        let (homedir, env) = match &self.isolated_context {
            Some((h, e)) => (h.clone(), e.clone()),
            None => {
                let mut env = env_map_from_process();
                let homedir = match self.cowork_home_dir(request) {
                    Some(h) => {
                        let home = h.to_string_lossy().into_owned();
                        env.insert("HOME".to_string(), home.clone());
                        env.insert("COWORK_HOME_OVERRIDE".to_string(), home);
                        h
                    }
                    None => resolve_home_dir(&env, host_platform()),
                };
                (homedir, env)
            }
        };
        if explicit.method_id != "aws_default" {
            let mut cfg = explicit.clone();
            auth::apply_configured_bedrock_profile(&homedir, profile, &mut cfg);
            return Ok(cfg);
        }
        let saved_region = if explicit.source == "saved" {
            let paths = get_ai_coworker_paths(Some(&homedir), &env);
            saved_bedrock_region(read_connection_store_sync(&paths).ok().as_ref())
        } else {
            None
        };
        auth::resolve_configured_profile_auth(
            &homedir,
            &env,
            profile,
            saved_region,
            &explicit.source,
        )
        .map_err(|reason| {
            ProviderTransportError::protocol(format!(
                "Amazon Bedrock credentials are unavailable: {reason}"
            ))
        })
    }

    fn resolve_auth(
        &self,
        request: &ProviderStepRequest,
    ) -> Result<BedrockAuthConfig, ProviderTransportError> {
        let region_override = extract_bedrock_region_override(&request.provider_options);
        let configured_profile = extract_bedrock_profile_override(&request.provider_options);

        if let Some(explicit) = &self.explicit_auth {
            let mut cfg = match configured_profile.as_deref() {
                Some(profile) => self.apply_profile_to_explicit_auth(request, explicit, profile)?,
                None => explicit.clone(),
            };
            if let Some(reg) = region_override {
                cfg.region = reg;
                cfg.has_configured_region = true;
            }
            return Ok(cfg);
        }

        let (homedir, env) = self.auth_context(request);
        let paths = get_ai_coworker_paths(Some(&homedir), &env);
        let store = read_connection_store_sync(&paths).ok();

        if let Some(key) = request
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let saved_region = saved_bedrock_region(store.as_ref());
            let env_region = env
                .get("AWS_REGION")
                .or_else(|| env.get("AWS_DEFAULT_REGION"))
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let has_configured_region =
                region_override.is_some() || saved_region.is_some() || env_region.is_some();
            let region = region_override
                .or(saved_region)
                .or(env_region)
                .unwrap_or_else(|| "us-east-1".to_string());
            let mut cfg = BedrockAuthConfig {
                method_id: "api_key".into(),
                source: "request".into(),
                region,
                has_configured_region,
                has_configured_profile: false,
                auth: BedrockAuthMethod::BearerToken {
                    token: key.to_string(),
                },
            };
            if let Some(profile) = configured_profile.as_deref() {
                auth::apply_configured_bedrock_profile(&homedir, profile, &mut cfg);
            }
            return Ok(cfg);
        }

        let mut resolved = try_resolve_bedrock_auth_config_with_profile(
            &homedir,
            &env,
            store.as_ref(),
            configured_profile.as_deref(),
        )
        .map_err(|reason| {
            ProviderTransportError::protocol(format!(
                "Amazon Bedrock credentials are unavailable: {reason}"
            ))
        })?
        .ok_or_else(|| {
            ProviderTransportError::protocol(
                "Amazon Bedrock credentials are not configured.".to_string(),
            )
        })?;
        if let Some(reg) = region_override {
            resolved.region = reg;
            resolved.has_configured_region = true;
        }
        Ok(resolved)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClaudeFamily {
    Opus,
    Sonnet,
    Haiku,
    Fable,
    Mythos,
}

/// Family and version of a Bedrock Claude model id, inference profile id or foundation-model
/// ARN: `anthropic.claude-opus-5-5`, `us.anthropic.claude-haiku-4-5-20251001-v1:0` (new-style
/// `claude-<family>-<major>[-<minor>]`) or `anthropic.claude-3-7-sonnet-20250219-v1:0` (old-style
/// `claude-<major>[-<minor>]-<family>`). Date stamps and `v1` suffixes are not versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClaudeModelVersion {
    pub family: ClaudeFamily,
    pub major: u32,
    pub minor: u32,
}

pub(crate) fn parse_claude_model(model_id: &str) -> Option<ClaudeModelVersion> {
    let lower = model_id.to_ascii_lowercase();
    let rest = &lower[lower.find("claude-")? + "claude-".len()..];
    let tokens: Vec<&str> = rest.split(['-', ':', '/', '@']).collect();
    let family = |t: &str| match t {
        "opus" => Some(ClaudeFamily::Opus),
        "sonnet" => Some(ClaudeFamily::Sonnet),
        "haiku" => Some(ClaudeFamily::Haiku),
        "fable" => Some(ClaudeFamily::Fable),
        "mythos" => Some(ClaudeFamily::Mythos),
        _ => None,
    };
    let small_num = |t: Option<&&str>| {
        t.filter(|t| (1..=2).contains(&t.len()) && t.chars().all(|c| c.is_ascii_digit()))
            .and_then(|t| t.parse::<u32>().ok())
    };
    if let Some(family) = family(tokens.first()?) {
        let major = small_num(tokens.get(1))?;
        let minor = small_num(tokens.get(2)).unwrap_or(0);
        return Some(ClaudeModelVersion {
            family,
            major,
            minor,
        });
    }
    let major = small_num(tokens.first())?;
    let (minor, family_token) = match small_num(tokens.get(1)) {
        Some(minor) => (minor, tokens.get(2)?),
        None => (0, tokens.get(1)?),
    };
    Some(ClaudeModelVersion {
        family: family(family_token)?,
        major,
        minor,
    })
}

/// Adaptive thinking (`thinking.type: "adaptive"` + `output_config.effort`): every Claude 5+
/// model, plus Opus / Sonnet 4.6 and later 4.x releases
/// (https://docs.aws.amazon.com/bedrock/latest/userguide/claude-messages-adaptive-thinking.html).
fn is_claude_adaptive_model(model_id: &str) -> bool {
    parse_claude_model(model_id).is_some_and(|m| {
        m.major >= 5
            || (m.major == 4
                && m.minor >= 6
                && matches!(m.family, ClaudeFamily::Opus | ClaudeFamily::Sonnet))
    })
}

/// `output_config.effort: "xhigh"`: Claude 5+ and Opus 4.7 / 4.8 (not Opus / Sonnet 4.6).
fn claude_supports_xhigh_effort(model_id: &str) -> bool {
    parse_claude_model(model_id).is_some_and(|m| {
        m.major >= 5 || (m.major == 4 && m.minor >= 7 && m.family == ClaudeFamily::Opus)
    })
}

/// Claude 5+ models think adaptively when the request omits `thinking`; earlier models do not.
fn claude_thinks_by_default(model_id: &str) -> bool {
    parse_claude_model(model_id).is_some_and(|m| m.major >= 5)
}

/// Whether reasoning effort `none` can turn thinking off. Claude 4.x (and older) models do not
/// think unless asked. On Claude 5+ `thinking.type: "disabled"` is accepted only by Opus 5,
/// Sonnet 5 and Haiku 5.x; Opus / Sonnet 5.5, Fable and Mythos reject it with a 400
/// ("Thinking configuration by model" in the adaptive-thinking doc).
fn claude_can_disable_thinking(model_id: &str) -> bool {
    parse_claude_model(model_id).is_some_and(|m| {
        m.major < 5
            || match m.family {
                ClaudeFamily::Haiku => m.major == 5,
                ClaudeFamily::Opus | ClaudeFamily::Sonnet => m.major == 5 && m.minor == 0,
                ClaudeFamily::Fable | ClaudeFamily::Mythos => false,
            }
    })
}

/// Reasoning efforts a Bedrock Claude model accepts (`None` for non-Claude or non-thinking
/// models); shared by discovery and request building.
pub(crate) fn bedrock_claude_reasoning_efforts(model_id: &str) -> Option<Vec<&'static str>> {
    let mut efforts = Vec::new();
    if is_claude_adaptive_model(model_id) {
        if claude_can_disable_thinking(model_id) {
            efforts.push("none");
        }
        efforts.extend(["low", "medium", "high"]);
        if claude_supports_xhigh_effort(model_id) {
            efforts.push("xhigh");
        }
        efforts.push("max");
    } else if is_claude_budgeted_thinking_model(model_id) {
        efforts.extend(["none", "low", "medium", "high"]);
    } else {
        return None;
    }
    Some(efforts)
}

fn is_claude_budgeted_thinking_model(model_id: &str) -> bool {
    parse_claude_model(model_id).is_some_and(|m| {
        (m.major == 3 && m.minor == 7 && m.family == ClaudeFamily::Sonnet) || m.major == 4
    }) && !is_claude_adaptive_model(model_id)
}

/// pi-ai `simple-options` `MIN_ANSWER_TOKENS`: tokens always left for the answer when a thinking
/// budget shares the response ceiling.
const BEDROCK_MIN_ANSWER_TOKENS: u64 = 1_024;

/// pi-ai `DEFAULT_THINKING_BUDGETS` plus `clampReasoning` (`xhigh` / `max` use the `high`
/// budget); `light` maps to `low` like TS `buildAdditionalModelRequestFields`. Custom
/// `providerOptions.bedrock.thinkingBudgets` entries (TS piRuntimeOptions.ts) win per level.
fn bedrock_thinking_budget_for_level(level: &str, custom: Option<&Map<String, Value>>) -> u64 {
    let level = match level {
        "xhigh" | "max" => "high",
        "light" => "low",
        other => other,
    };
    if let Some(budget) = custom.and_then(|c| c.get(level)).and_then(Value::as_u64) {
        return budget;
    }
    match level {
        "minimal" => 1_024,
        "low" => 2_048,
        "medium" => 8_192,
        _ => 16_384,
    }
}

/// `model.maxTokens` for a budgeted Claude model on Bedrock: the models.dev output limit, else the
/// pi-ai 1.0.1 `amazon-bedrock` catalog values, falling back to TS `getBedrockPiModel`'s 8 192.
fn bedrock_claude_model_max_tokens(model_id: &str) -> u64 {
    if let Some(max) = cowork_config::models_dev::model_capabilities(
        cowork_config::ProviderName::Bedrock,
        model_id,
    )
    .and_then(|caps| caps.max_output_tokens)
    {
        return max;
    }
    let lower = model_id.to_ascii_lowercase();
    if lower.contains("claude-opus-4-1") {
        32_000
    } else if lower.contains("claude-sonnet-4-5")
        || lower.contains("claude-opus-4-5")
        || lower.contains("claude-haiku-4-5")
        || lower.contains("claude-sonnet-4-2025")
    {
        64_000
    } else {
        8_192
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BedrockThinkingLimits {
    max_tokens: u64,
    thinking_budget: u64,
}

/// pi-ai `adjustMaxTokensForThinking` as TS `streamSimpleBedrock` calls it: the caller's output
/// limit (or the model cap when none was given) grows by the thinking budget, capped at the model
/// maximum; when the result still does not exceed the budget, the budget shrinks to leave
const BEDROCK_MIN_THINKING_BUDGET_TOKENS: u64 = 1_024;

/// `MIN_ANSWER_TOKENS` for the answer (`clampThinkingBudgetToAnswerRoom`).
/// Returns `None` when `model_max_tokens` cannot accommodate Claude's 1024-token thinking floor
/// while leaving at least 1 token for the answer (`1024 <= budget_tokens < max_tokens`).
fn adjust_bedrock_max_tokens_for_thinking(
    base_max_tokens: u64,
    model_max_tokens: u64,
    thinking_budget: u64,
) -> Option<BedrockThinkingLimits> {
    let requested_budget = thinking_budget.max(BEDROCK_MIN_THINKING_BUDGET_TOKENS);
    let max_tokens = base_max_tokens
        .saturating_add(requested_budget)
        .min(model_max_tokens);
    if max_tokens <= BEDROCK_MIN_THINKING_BUDGET_TOKENS {
        return None;
    }
    let thinking_budget = if max_tokens <= requested_budget {
        max_tokens
            .saturating_sub(BEDROCK_MIN_ANSWER_TOKENS)
            .max(BEDROCK_MIN_THINKING_BUDGET_TOKENS)
            .min(max_tokens.saturating_sub(1))
    } else {
        requested_budget
    };
    Some(BedrockThinkingLimits {
        max_tokens,
        thinking_budget,
    })
}

fn normalize_bedrock_tool_id(raw: &str) -> String {
    let (call_part, _) = split_openai_tool_call_id(raw);
    cowork_inference::sanitize_tool_call_id_segment(call_part, raw, "tool", None, 64)
}

/// Bedrock Converse `image` content block for base64 image data. Used for both
/// user messages and tool results (e.g. `read` on a PNG).
fn bedrock_image_block(mime_type: &str, data: &str) -> Value {
    let format = match mime_type {
        "image/jpeg" | "image/jpg" => "jpeg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    };
    json!({
        "image": {
            "format": format,
            "source": { "bytes": data }
        }
    })
}

/// Converse `DocumentBlock.format` for a MIME type
/// (https://docs.aws.amazon.com/bedrock/latest/APIReference/API_runtime_DocumentBlock.html).
fn bedrock_document_format(mime_type: &str) -> Option<&'static str> {
    let mime = mime_type.split(';').next().unwrap_or("").trim();
    Some(match mime.to_ascii_lowercase().as_str() {
        "application/pdf" => "pdf",
        "text/csv" => "csv",
        "application/msword" => "doc",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.ms-excel" => "xls",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        "text/html" => "html",
        "text/plain" => "txt",
        "text/markdown" | "text/x-markdown" => "md",
        _ => return None,
    })
}

/// Converse content block for a media attachment in a user message or tool result: native
/// `image` / `document` blocks for base64 images and supported document formats, otherwise a
/// visible text placeholder so the model knows an attachment was not delivered. Document names
/// are neutral (`Document N`, unique per request) because the name is model-visible.
fn bedrock_media_block(kind: MediaKind, source: &MediaSource, document_count: &mut usize) -> Value {
    if let MediaSource::Base64 { mime_type, data } = source {
        match kind {
            MediaKind::Image => return bedrock_image_block(mime_type, data),
            MediaKind::Document => {
                if let Some(format) = bedrock_document_format(mime_type) {
                    *document_count += 1;
                    return json!({
                        "document": {
                            "format": format,
                            "name": format!("Document {document_count}"),
                            "source": { "bytes": data }
                        }
                    });
                }
            }
            MediaKind::Audio | MediaKind::Video => {}
        }
    }
    let mime = source.mime_type().unwrap_or("unknown type");
    json!({
        "text": format!(
            "[{} attachment ({mime}) omitted: not supported by Amazon Bedrock Converse]",
            kind.as_wire_str()
        )
    })
}

/// Prompt-cache retention for Bedrock `cachePoint` blocks (TS `resolveCacheRetention`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BedrockCacheRetention {
    None,
    Short,
    Long,
}

/// `providerOptions.bedrock.cacheRetention` (`none` / `short` / `long`, as forwarded by TS
/// `piRuntimeOptions.ts`), else `PI_CACHE_RETENTION=long`, else `short`.
fn resolve_bedrock_cache_retention(provider_options: &Map<String, Value>) -> BedrockCacheRetention {
    let configured = read_bedrock_opt(provider_options, "cacheRetention")
        .or_else(|| read_bedrock_opt(provider_options, "cache_retention"))
        .and_then(Value::as_str)
        .and_then(|raw| match raw {
            "none" => Some(BedrockCacheRetention::None),
            "short" => Some(BedrockCacheRetention::Short),
            "long" => Some(BedrockCacheRetention::Long),
            _ => None,
        });
    configured.unwrap_or_else(|| {
        if std::env::var("PI_CACHE_RETENTION").as_deref() == Ok("long") {
            BedrockCacheRetention::Long
        } else {
            BedrockCacheRetention::Short
        }
    })
}

/// Which explicit `cachePoint` checkpoints a model accepts in Converse
/// (https://docs.aws.amazon.com/bedrock/latest/userguide/prompt-caching.html).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BedrockPromptCaching {
    Unsupported,
    /// Claude: `system`, `messages` and `tools`; 5-minute and 1-hour TTLs.
    WithTtl,
    /// Amazon Nova: `system` and `messages`; 5-minute TTL only, so `ttl` must be omitted
    /// (sending it can fail with a `ValidationException`).
    DefaultTtlOnly,
}

/// Claude 4+ (every Claude 4.x / 5.x family), Claude 3.7 Sonnet and Claude 3.5 Haiku, and the
/// Nova models with explicit caching (Pro, Lite, Micro, Nova 2 Lite); other models only when
/// `AWS_BEDROCK_FORCE_CACHE=1`.
fn bedrock_prompt_caching(model_id: &str) -> BedrockPromptCaching {
    let id = model_id.to_ascii_lowercase();
    if let Some(m) = parse_claude_model(&id) {
        let supported = m.major >= 4
            || (m.major == 3 && m.minor == 7 && m.family == ClaudeFamily::Sonnet)
            || (m.major == 3 && m.minor == 5 && m.family == ClaudeFamily::Haiku);
        if supported {
            return BedrockPromptCaching::WithTtl;
        }
    }
    if ["nova-pro-", "nova-lite-", "nova-micro-", "nova-2-lite-"]
        .iter()
        .any(|family| id.contains(&format!("amazon.{family}")))
    {
        return BedrockPromptCaching::DefaultTtlOnly;
    }
    if std::env::var("AWS_BEDROCK_FORCE_CACHE").as_deref() == Ok("1") {
        BedrockPromptCaching::WithTtl
    } else {
        BedrockPromptCaching::Unsupported
    }
}

/// TS `supportsThinkingSignature`: only Anthropic Claude models accept `reasoningText.signature`.
fn bedrock_supports_thinking_signature(model_id: &str) -> bool {
    let id = model_id.to_ascii_lowercase();
    id.contains("anthropic.claude") || id.contains("anthropic/claude")
}

/// pi `transformMessages` `isSameModel`: signed / redacted reasoning is only replayable to the
/// exact Bedrock model that produced it. Reasoning from any other provider or model is replayed as
/// visible text (redacted payloads are dropped).
fn is_same_bedrock_model(msg: &CanonicalMessage, model_id: &str) -> bool {
    let provider_matches = matches!(
        msg.provider.as_deref(),
        Some("bedrock") | Some("amazon-bedrock")
    );
    let api_matches = msg
        .api
        .as_deref()
        .is_none_or(|api| api == "bedrock-converse-stream");
    provider_matches && api_matches && msg.model.as_deref() == Some(model_id)
}

fn bedrock_cache_point(retention: BedrockCacheRetention, caching: BedrockPromptCaching) -> Value {
    if retention == BedrockCacheRetention::Long && caching == BedrockPromptCaching::WithTtl {
        json!({ "cachePoint": { "type": "default", "ttl": "1h" } })
    } else {
        json!({ "cachePoint": { "type": "default" } })
    }
}

/// Bedrock Converse allows at most 4 explicit `cachePoint` blocks per request.
const BEDROCK_MAX_CACHE_POINTS: usize = 4;

/// A validated `providerOptions.bedrock.toolChoice`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum BedrockToolChoice {
    Auto,
    Any,
    None,
    Tool(String),
}

/// TS `buildPiStreamOptions` (piRuntimeOptions.ts): `toolChoice` is read from the nested
/// `bedrock` section only (no top-level alias), and only exactly `"auto"`, `"any"`, `"none"`,
/// or `{ type: "tool", name: <non-blank string> }` is accepted; anything else is ignored,
/// which leaves tool selection automatic. The tool name is forwarded as given, as TS did.
fn resolve_bedrock_tool_choice(provider_options: &Map<String, Value>) -> Option<BedrockToolChoice> {
    let raw = provider_options
        .get("bedrock")
        .and_then(Value::as_object)?
        .get("toolChoice")?;
    match raw {
        Value::String(s) => match s.as_str() {
            "auto" => Some(BedrockToolChoice::Auto),
            "any" => Some(BedrockToolChoice::Any),
            "none" => Some(BedrockToolChoice::None),
            _ => None,
        },
        Value::Object(obj) => {
            if obj.get("type").and_then(Value::as_str) != Some("tool") {
                return None;
            }
            obj.get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .map(|name| BedrockToolChoice::Tool(name.to_owned()))
        }
        _ => None,
    }
}

pub fn build_converse_request_body(
    model_id: &str,
    system_prompt: &str,
    messages: &[CanonicalMessage],
    tools: &[ToolDefinition],
    provider_options: &Map<String, Value>,
) -> Value {
    let mut body = Map::new();
    let cache_retention = resolve_bedrock_cache_retention(provider_options);
    let prompt_caching = bedrock_prompt_caching(model_id);
    let use_cache_points = cache_retention != BedrockCacheRetention::None
        && prompt_caching != BedrockPromptCaching::Unsupported;
    let supports_signature = bedrock_supports_thinking_signature(model_id);

    let mut cache_points_used = 0usize;
    let mut push_cache_point = |blocks: &mut Vec<Value>| {
        if cache_points_used < BEDROCK_MAX_CACHE_POINTS {
            blocks.push(bedrock_cache_point(cache_retention, prompt_caching));
            cache_points_used += 1;
        }
    };

    if !system_prompt.trim().is_empty() {
        let mut system = vec![json!({ "text": system_prompt.trim() })];
        if use_cache_points {
            push_cache_point(&mut system);
        }
        body.insert("system".to_string(), Value::Array(system));
    }

    let mut wire_messages: Vec<Value> = Vec::new();
    let mut document_count = 0usize;
    let mut pending_tool_ids: Vec<String> = Vec::new();
    let mut satisfied_tool_ids = std::collections::HashSet::new();
    let push_role_blocks = |wire_messages: &mut Vec<Value>, role: &str, blocks: Vec<Value>| {
        if blocks.is_empty() {
            return;
        }
        if let Some(last) = wire_messages.last_mut()
            && last.get("role").and_then(Value::as_str) == Some(role)
            && let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut)
        {
            arr.extend(blocks);
            return;
        }
        wire_messages.push(json!({ "role": role, "content": blocks }));
    };
    let flush_orphaned_tool_results =
        |wire_messages: &mut Vec<Value>,
         pending: &mut Vec<String>,
         satisfied: &mut std::collections::HashSet<String>| {
            let missing: Vec<Value> = pending
                .drain(..)
                .filter(|id| !satisfied.contains(id))
                .map(|id| {
                    json!({
                        "toolResult": {
                            "toolUseId": id,
                            "content": [{ "text": "No result provided" }],
                            "status": "error",
                        }
                    })
                })
                .collect();
            satisfied.clear();
            push_role_blocks(wire_messages, "user", missing);
        };
    for msg in messages {
        match msg.role {
            MessageRole::System | MessageRole::Developer => {}
            MessageRole::User => {
                flush_orphaned_tool_results(
                    &mut wire_messages,
                    &mut pending_tool_ids,
                    &mut satisfied_tool_ids,
                );
                let mut content = Vec::new();
                for block in &msg.content {
                    match block {
                        ContentBlock::Text { text, .. } if !text.is_empty() => {
                            content.push(json!({ "text": text }));
                        }
                        ContentBlock::Media { kind, source, .. } => {
                            content.push(bedrock_media_block(*kind, source, &mut document_count));
                        }
                        _ => {}
                    }
                }
                push_role_blocks(&mut wire_messages, "user", content);
            }
            MessageRole::Assistant => {
                if matches!(
                    msg.stop_reason,
                    Some(StopReason::Error | StopReason::Aborted)
                ) {
                    continue;
                }
                flush_orphaned_tool_results(
                    &mut wire_messages,
                    &mut pending_tool_ids,
                    &mut satisfied_tool_ids,
                );
                let same_model = is_same_bedrock_model(msg, model_id);
                let mut content = Vec::new();
                for block in &msg.content {
                    match block {
                        ContentBlock::Thinking {
                            text,
                            redacted,
                            signature,
                            provider_meta,
                            ..
                        } => {
                            if *redacted {
                                // Redacted reasoning is opaque and only valid for the model that
                                // produced it; drop it for any other provider / model.
                                if same_model
                                    && let Some(red) = &provider_meta.anthropic_redacted_thinking
                                {
                                    content.push(json!({
                                        "reasoningContent": { "redactedContent": red }
                                    }));
                                }
                                continue;
                            }
                            if text.trim().is_empty() {
                                // Claude 5 defaults to `display: "omitted"`: the block carries only
                                // a signature and must be passed back unchanged to the same model.
                                if same_model
                                    && supports_signature
                                    && let Some(sig) = signature
                                        .as_deref()
                                        .or(provider_meta.anthropic_thinking_signature.as_deref())
                                        .filter(|s| !s.trim().is_empty())
                                {
                                    content.push(json!({
                                        "reasoningContent": {
                                            "reasoningText": { "text": text, "signature": sig }
                                        }
                                    }));
                                }
                                continue;
                            }
                            if !same_model {
                                // Foreign reasoning (another provider or model) can never verify
                                // as this model's signed reasoning: replay the visible text only.
                                content.push(json!({ "text": text }));
                                continue;
                            }
                            if supports_signature {
                                let sig = signature
                                    .as_deref()
                                    .or(provider_meta.anthropic_thinking_signature.as_deref())
                                    .filter(|s| !s.trim().is_empty());
                                match sig {
                                    Some(sig) => content.push(json!({
                                        "reasoningContent": {
                                            "reasoningText": { "text": text, "signature": sig }
                                        }
                                    })),
                                    None => content.push(json!({ "text": text })),
                                }
                            } else {
                                content.push(json!({
                                    "reasoningContent": { "reasoningText": { "text": text } }
                                }));
                            }
                        }
                        ContentBlock::Text { text, .. } if !text.is_empty() => {
                            content.push(json!({ "text": text }));
                        }
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                            ..
                        } => {
                            let tool_use_id = normalize_bedrock_tool_id(id);
                            pending_tool_ids.push(tool_use_id.clone());
                            content.push(json!({
                                "toolUse": {
                                    "toolUseId": tool_use_id,
                                    "name": name,
                                    "input": arguments,
                                }
                            }));
                        }
                        _ => {}
                    }
                }
                push_role_blocks(&mut wire_messages, "assistant", content);
            }
            MessageRole::Tool => {
                let mut content = Vec::new();
                for block in &msg.content {
                    if let ContentBlock::ToolResult {
                        tool_call_id,
                        content: parts,
                        is_error,
                        ..
                    } = block
                    {
                        let tool_use_id = normalize_bedrock_tool_id(tool_call_id);
                        satisfied_tool_ids.insert(tool_use_id.clone());
                        let text: String = parts
                            .iter()
                            .filter_map(|p| match p {
                                ToolResultPart::Text { text } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        // Keep image / document parts as native blocks so the model sees
                        // the content, not just the text label.
                        let media: Vec<Value> = parts
                            .iter()
                            .filter_map(|p| match p {
                                ToolResultPart::Media { kind, source } => {
                                    Some(bedrock_media_block(*kind, source, &mut document_count))
                                }
                                ToolResultPart::Text { .. } => None,
                            })
                            .collect();
                        let mut result_content = Vec::with_capacity(media.len() + 1);
                        if !text.is_empty() {
                            result_content.push(json!({ "text": text }));
                        } else if media.is_empty() {
                            // Claude-on-Bedrock rejects empty text blocks (`{"text": ""}`).
                            result_content.push(json!({ "text": "(no output)" }));
                        }
                        result_content.extend(media);
                        content.push(json!({
                            "toolResult": {
                                "toolUseId": tool_use_id,
                                "content": result_content,
                                "status": if *is_error { "error" } else { "success" },
                            }
                        }));
                    }
                }
                push_role_blocks(&mut wire_messages, "user", content);
            }
        }
    }
    flush_orphaned_tool_results(
        &mut wire_messages,
        &mut pending_tool_ids,
        &mut satisfied_tool_ids,
    );
    // TS `convertMessages`: cache everything up to the trailing user turn (tool results included).
    if use_cache_points
        && let Some(last) = wire_messages.last_mut()
        && last.get("role").and_then(Value::as_str) == Some("user")
        && let Some(content) = last.get_mut("content").and_then(Value::as_array_mut)
    {
        push_cache_point(content);
    }
    body.insert("messages".to_string(), Value::Array(wire_messages));

    // TS `convertToolConfig`: `toolChoice: "none"` or `__coworkToolsDisabled` omits `toolConfig` entirely.
    let tool_choice = resolve_bedrock_tool_choice(provider_options);
    if !request_disables_all_tools(provider_options)
        && !tools.is_empty()
        && tool_choice != Some(BedrockToolChoice::None)
    {
        let mut tool_specs: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "toolSpec": {
                        "name": t.name,
                        "description": t.description,
                        "inputSchema": {
                            "json": t.parameters
                        }
                    }
                })
            })
            .collect();
        // Only Claude (`WithTtl`) supports `cachePoint` inside `toolConfig.tools`; Amazon Nova
        // (`DefaultTtlOnly`) supports `system` and `messages` only.
        if use_cache_points && prompt_caching == BedrockPromptCaching::WithTtl {
            push_cache_point(&mut tool_specs);
        }
        let mut tool_config = Map::new();
        tool_config.insert("tools".to_string(), Value::Array(tool_specs));
        let wire_choice = match tool_choice {
            Some(BedrockToolChoice::Auto) => Some(json!({ "auto": {} })),
            Some(BedrockToolChoice::Any) => Some(json!({ "any": {} })),
            Some(BedrockToolChoice::Tool(name)) => Some(json!({ "tool": { "name": name } })),
            Some(BedrockToolChoice::None) | None => None,
        };
        if let Some(choice) = wire_choice {
            tool_config.insert("toolChoice".to_string(), choice);
        }
        body.insert("toolConfig".to_string(), Value::Object(tool_config));
    }

    // `reasoning` is the legacy `providerOptions.bedrock.reasoning` key (TS piRuntimeOptions.ts);
    // a nested `bedrock` alias wins over any top-level alias.
    const EFFORT_KEYS: [&str; 4] = ["reasoningEffort", "reasoning_effort", "effort", "reasoning"];
    let nested = provider_options.get("bedrock").and_then(Value::as_object);
    let raw_effort = EFFORT_KEYS
        .iter()
        .find_map(|k| nested.and_then(|sub| sub.get(*k)))
        .or_else(|| EFFORT_KEYS.iter().find_map(|k| provider_options.get(*k)))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let thinking_off = raw_effort.is_some_and(|s| s == "none" || s == "off");
    let effort = raw_effort.filter(|_| !thinking_off);

    let mut max_tokens = read_bedrock_opt(provider_options, "maxTokens")
        .or_else(|| read_bedrock_opt(provider_options, "max_tokens"))
        .or_else(|| read_bedrock_opt(provider_options, "maxOutputTokens"))
        .and_then(Value::as_u64);

    let mut additional = Map::new();
    if is_claude_adaptive_model(model_id) {
        // TS `streamSimpleBedrock` returns before `adjustMaxTokensForThinking` for adaptive
        // models: `maxTokens` passes through untouched. Claude 5+ defaults to
        // `display: "omitted"` (empty thinking text), so request summarized reasoning.
        let adaptive = json!({ "type": "adaptive", "display": "summarized" });
        if thinking_off {
            // Claude 4.6-4.8 run without thinking when `thinking` is omitted. Claude 5+ think by
            // default: disable it where the model allows, else keep the reasoning visible.
            if claude_thinks_by_default(model_id) {
                let thinking = if claude_can_disable_thinking(model_id) {
                    json!({ "type": "disabled" })
                } else {
                    adaptive
                };
                additional.insert("thinking".to_string(), thinking);
            }
        } else if effort.is_some() || claude_thinks_by_default(model_id) {
            // Clamp standardized efforts to Anthropic adaptive levels
            // (`low`/`medium`/`high`/`xhigh`/`max`); `xhigh` falls back to `max` where the
            // model does not accept it.
            let mapped = effort.and_then(|eff| match eff.to_ascii_lowercase().as_str() {
                "minimal" | "light" | "low" => Some("low"),
                "medium" => Some("medium"),
                "high" => Some("high"),
                "xhigh" if claude_supports_xhigh_effort(model_id) => Some("xhigh"),
                "xhigh" | "max" => Some("max"),
                _ => None,
            });
            additional.insert("thinking".to_string(), adaptive);
            if let Some(mapped) = mapped {
                additional.insert("output_config".to_string(), json!({ "effort": mapped }));
            }
        }
    } else if let Some(eff) = effort
        && is_claude_budgeted_thinking_model(model_id)
    {
        let lower_eff = eff.to_ascii_lowercase();
        let custom_budgets =
            read_bedrock_opt(provider_options, "thinkingBudgets").and_then(Value::as_object);
        if let Some(adjusted) = adjust_bedrock_max_tokens_for_thinking(
            max_tokens.unwrap_or_else(|| bedrock_claude_model_max_tokens(model_id)),
            bedrock_claude_model_max_tokens(model_id),
            bedrock_thinking_budget_for_level(&lower_eff, custom_budgets),
        ) {
            max_tokens = Some(adjusted.max_tokens);
            additional.insert(
                "thinking".to_string(),
                json!({ "type": "enabled", "budget_tokens": adjusted.thinking_budget }),
            );
        }
    }
    let thinking_enabled = additional
        .get("thinking")
        .is_some_and(|t| t.get("type").and_then(Value::as_str) != Some("disabled"));

    // Claude rejects forced tool use (`any` / a named tool) while thinking is on; only `auto`
    // (or omitting tools) is accepted.
    if thinking_enabled
        && let Some(choice) = body
            .get_mut("toolConfig")
            .and_then(|config| config.get_mut("toolChoice"))
        && choice.get("auto").is_none()
    {
        *choice = json!({ "auto": {} });
    }

    let mut inference_cfg = Map::new();
    if let Some(max_tokens) = max_tokens {
        inference_cfg.insert("maxTokens".to_string(), json!(max_tokens));
    }
    // Bedrock rejects custom `temperature` when Claude thinking is enabled.
    if !thinking_enabled
        && let Some(temp) =
            read_bedrock_opt(provider_options, "temperature").and_then(Value::as_f64)
        && temp.is_finite()
    {
        inference_cfg.insert("temperature".to_string(), json!(temp));
    }
    if !inference_cfg.is_empty() {
        body.insert("inferenceConfig".to_string(), Value::Object(inference_cfg));
    }

    if !additional.is_empty() {
        body.insert(
            "additionalModelRequestFields".to_string(),
            Value::Object(additional),
        );
    }

    Value::Object(body)
}

/// TS `mapStopReason`: `end_turn` / `stop_sequence` stop, `max_tokens` /
/// `model_context_window_exceeded` are length, `tool_use` is tool use; anything else
/// (`guardrail_intervened`, `content_filtered`, missing or unknown reasons) is an error that fails
/// the turn ("An unknown error occurred" in TS).
fn map_bedrock_stop_reason(reason: Option<&str>) -> Result<StopReason, ProviderTransportError> {
    match reason {
        Some("end_turn") | Some("stop_sequence") => Ok(StopReason::Stop),
        Some("max_tokens") | Some("model_context_window_exceeded") => Ok(StopReason::Length),
        Some("tool_use") => Ok(StopReason::ToolUse),
        other => {
            let explanation = match other {
                Some("guardrail_intervened") => {
                    "a Bedrock guardrail intervened and blocked the response \
                     (stopReason: guardrail_intervened)"
                        .to_string()
                }
                Some("content_filtered") => {
                    "the response was blocked by Bedrock content filtering \
                     (stopReason: content_filtered)"
                        .to_string()
                }
                Some(unknown) => {
                    format!("Bedrock ended the response with stopReason \"{unknown}\"")
                }
                None => "Bedrock messageStop carried no stopReason".to_string(),
            };
            let mut err = ProviderTransportError::protocol(format!(
                "An unknown error occurred: {explanation}."
            ));
            err.code = Some(format!(
                "bedrock_stop_reason:{}",
                other.unwrap_or("missing")
            ));
            Err(err)
        }
    }
}

/// Tool-use block whose accumulated input was not valid JSON at `contentBlockStop`. Resolution
/// waits for `messageStop`: truncated (`max_tokens`) input fails the step instead of being repaired
/// into an executable call; otherwise it gets the TS-parity lenient partial-JSON repair.
struct DeferredBedrockToolCall {
    index: usize,
    id: String,
    name: String,
    raw_input: String,
}

#[derive(Debug, Default)]
enum ActiveBedrockBlock {
    #[default]
    None,
    Thinking {
        stream_id: String,
        text: String,
        signature: Option<String>,
        redacted_data: Option<String>,
    },
    Text {
        block_index: usize,
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        raw_input: String,
    },
}

#[async_trait]
impl ProviderTransport for BedrockConverseTransport {
    async fn stream_step(
        &self,
        request: ProviderStepRequest,
        budget: &StepBudget,
        on_event: &mut StreamEventCallback<'_>,
    ) -> Result<ProviderStepResult, ProviderTransportError> {
        // The conversation must not go to AWS because of a typo in the address of another server.
        if let Some(own) = request.base_url.as_deref().map(str::trim)
            && !own.is_empty()
            && !url::Url::parse(own).is_ok_and(|url| url.has_host())
        {
            return Err(ProviderTransportError::protocol(
                "Invalid provider endpoint URL",
            ));
        }
        let auth_transport = Self {
            client: self.client.clone(),
            explicit_auth: self.explicit_auth.clone(),
            isolated_context: self.isolated_context.clone(),
        };
        let auth_request = ProviderStepRequest {
            model_id: request.model_id.clone(),
            base_url: request.base_url.clone(),
            api_key: request.api_key.clone(),
            extra_headers: HashMap::new(),
            system_prompt: String::new(),
            messages: Vec::new(),
            tools: Vec::new(),
            authorized_tool_names: None,
            provider_options: request.provider_options.clone(),
            continuation: None,
            policy: request.policy,
            turn_id: request.turn_id.clone(),
        };
        // Keep synchronous AWS credential_process / SSO / STS / IMDS resolution off the Tokio
        // worker pool and bounded by the step budget & cancellation token.
        let mut auth_cfg = budget
            .run(async move {
                tokio::task::spawn_blocking(move || auth_transport.resolve_auth(&auth_request))
                    .await
                    .map_err(|err| {
                        ProviderTransportError::protocol(format!(
                            "Bedrock credential resolution task failed: {err}"
                        ))
                    })?
            })
            .await?;
        let explicit_endpoint = request.base_url.as_deref().filter(|u| {
            should_use_explicit_bedrock_endpoint(
                u,
                auth_cfg
                    .has_configured_region
                    .then_some(auth_cfg.region.as_str()),
                auth_cfg.has_configured_profile,
            )
        });
        // An API key is a bearer credential sent verbatim. Only hand it over HTTPS to an
        // AWS-owned host: workspace-controlled providerOptions can otherwise point anywhere.
        if matches!(&auth_cfg.auth, BedrockAuthMethod::BearerToken { .. })
            && explicit_endpoint.is_some_and(|u| !is_valid_bedrock_bearer_endpoint_url(u))
        {
            return Err(ProviderTransportError::protocol(
                "Bedrock API-key authentication is only sent over HTTPS to amazonaws.com endpoints; configure AWS SigV4 credentials to use a custom Bedrock endpoint.",
            ));
        }
        // With no configured region, SigV4 must use the region of an explicit regional runtime
        // endpoint (incl. VPC endpoints) rather than the `us-east-1` fallback.
        if !auth_cfg.has_configured_region
            && let Some(region) = explicit_endpoint.and_then(bedrock_region_from_endpoint)
        {
            auth_cfg.region = region;
        }
        let base_url = explicit_endpoint.map(|u| u.trim_end_matches('/').to_string());
        let base_url = match base_url {
            Some(url) => url,
            None => format!(
                "https://bedrock-runtime.{}.amazonaws.com",
                bedrock_host_region(&auth_cfg.region)?
            ),
        };

        let encoded_model = percent_encode_bedrock_model_id(&request.model_id);
        let endpoint = format!("{base_url}/model/{encoded_model}/converse-stream");

        let wire_payload = build_converse_request_body(
            &request.model_id,
            &request.system_prompt,
            &request.messages,
            &request.tools,
            &request.provider_options,
        );
        let body_bytes = serde_json::to_vec(&wire_payload).map_err(|err| {
            ProviderTransportError::protocol(format!("Failed to serialize Bedrock payload: {err}"))
        })?;

        let client = self.client.clone();
        let model_id = request.model_id.clone();
        let turn_id = request.turn_id.clone();
        let extra_headers = request.extra_headers.clone();
        let attempt_timeout = std::time::Duration::from_millis(request.policy.timeout_ms.max(1));

        execute_step_with_sink(
            &request.policy,
            budget,
            on_event,
            &mut |_attempt, mut emit| {
                let client = client.clone();
                let endpoint = endpoint.clone();
                let body_bytes = body_bytes.clone();
                let auth_cfg = auth_cfg.clone();
                let model_id = model_id.clone();
                let turn_id = turn_id.clone();
                let extra_headers = extra_headers.clone();

                async move {
                    let mut headers = HeaderMap::new();
                    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                    headers.insert(
                        ACCEPT,
                        HeaderValue::from_static("application/vnd.amazon.eventstream"),
                    );
                    for (k, v) in &extra_headers {
                        if let (Ok(hn), Ok(hv)) = (
                            HeaderName::from_bytes(k.as_bytes()),
                            HeaderValue::from_str(v),
                        ) {
                            headers.insert(hn, hv);
                        }
                    }

                    sign_bedrock_request("POST", &endpoint, &mut headers, &body_bytes, &auth_cfg)?;

                    // `attempt_timeout` bounds only connect + response headers (TS SDK `timeout`
                    // semantics); the event stream itself is bounded by the step budget.
                    let send = client
                        .post(&endpoint)
                        .headers(headers)
                        .body(body_bytes)
                        .send();
                    let resp = tokio::time::timeout(attempt_timeout, send)
                        .await
                        .map_err(|_| {
                            ProviderTransportError::timeout(format!(
                                "Bedrock request timed out: response headers not received within {}ms",
                                attempt_timeout.as_millis()
                            ))
                        })?
                        .map_err(|err| {
                            if err.is_timeout() {
                                ProviderTransportError::timeout(format!(
                                    "Bedrock request timed out: {err}"
                                ))
                            } else {
                                ProviderTransportError::network(format!(
                                    "Bedrock transport error: {err}"
                                ))
                            }
                        })?;

                    let status = resp.status();
                    if !status.is_success() {
                        let mut hdrs = HashMap::new();
                        for (k, v) in resp.headers() {
                            if let Ok(s) = v.to_str() {
                                hdrs.insert(k.as_str().to_ascii_lowercase(), s.to_string());
                            }
                        }
                        let text = read_body_capped(resp, MAX_ERROR_BODY_BYTES).await;
                        return Err(ProviderTransportError::http(
                            status.as_u16(),
                            format!("Bedrock HTTP {}: {}", status.as_u16(), text.trim()),
                            hdrs,
                        ));
                    }

                    let mut decoder = BedrockStreamFrameDecoder::new();
                    let mut byte_stream = resp.bytes_stream();
                    let mut active_blocks: BTreeMap<usize, ActiveBedrockBlock> = BTreeMap::new();
                    let mut finished_blocks: BTreeMap<usize, ContentBlock> = BTreeMap::new();
                    let mut deferred_tool_calls: Vec<DeferredBedrockToolCall> = Vec::new();
                    let mut received_message_stop = false;
                    let mut raw_stop_reason: Option<String> = None;
                    let mut input_tokens = 0u64;
                    let mut output_tokens = 0u64;
                    let mut reported_total_tokens: Option<u64> = None;
                    let mut cache_read_tokens: Option<u64> = None;
                    let mut cache_write_tokens: Option<u64> = None;
                    let raw_events = Vec::new();

                    while let Some(chunk_res) = byte_stream.next().await {
                        let chunk = chunk_res.map_err(|err| {
                            ProviderTransportError::network(format!(
                                "Bedrock stream read error: {err}"
                            ))
                        })?;
                        let frames = decoder.push_bytes(&chunk)?;
                        for frame in frames {
                            match frame {
                                BedrockDecodedEvent::Exception {
                                    exception_type,
                                    message,
                                } => {
                                    let status = if exception_type
                                        .to_ascii_lowercase()
                                        .contains("throttl")
                                    {
                                        Some(429)
                                    } else if exception_type
                                        .to_ascii_lowercase()
                                        .contains("unavailable")
                                        || exception_type.to_ascii_lowercase().contains("internal")
                                    {
                                        Some(503)
                                    } else {
                                        None
                                    };
                                    // `stream_error` records the exception type and marks the
                                    // documented transient ones (incl. modelStreamErrorException)
                                    // retryable before first visible output.
                                    let mut err = ProviderTransportError::stream_error(
                                        Some(&exception_type),
                                        format!("Bedrock {exception_type}: {message}"),
                                    );
                                    err.status = status;
                                    return Err(err);
                                }
                                BedrockDecodedEvent::Event {
                                    event_type,
                                    payload,
                                } => {
                                    match event_type.as_str() {
                                        "contentBlockStart" => {
                                            let idx = payload
                                                .get("contentBlockIndex")
                                                .and_then(Value::as_u64)
                                                .unwrap_or(0)
                                                as usize;
                                            if let Some(tu) = payload
                                                .get("start")
                                                .and_then(|s| s.get("toolUse"))
                                            {
                                                let id = tu
                                                    .get("toolUseId")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("toolu_bedrock")
                                                    .to_string();
                                                let name = tu
                                                    .get("name")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("unknown")
                                                    .to_string();
                                                emit(StreamEvent::ToolCallStart {
                                                    turn_id: turn_id.clone(),
                                                    key: id.clone(),
                                                    name: name.clone(),
                                                    initial_args: None,
                                                });
                                                active_blocks.insert(
                                                    idx,
                                                    ActiveBedrockBlock::ToolUse {
                                                        id,
                                                        name,
                                                        raw_input: String::new(),
                                                    },
                                                );
                                            }
                                        }
                                        "contentBlockDelta" => {
                                            let idx = payload
                                                .get("contentBlockIndex")
                                                .and_then(Value::as_u64)
                                                .unwrap_or(0)
                                                as usize;
                                            let Some(delta) = payload.get("delta") else {
                                                continue;
                                            };

                                            if let Some(rc) = delta.get("reasoningContent") {
                                                let entry = active_blocks.entry(idx).or_insert_with(
                                                    || {
                                                        let sid = format!("{turn_id}:bdrk-think:{idx}");
                                                        emit(StreamEvent::ThinkingStart {
                                                            turn_id: turn_id.clone(),
                                                            stream_id: sid.clone(),
                                                            mode: ReasoningStreamMode::Reasoning,
                                                        });
                                                        ActiveBedrockBlock::Thinking {
                                                            stream_id: sid,
                                                            text: String::new(),
                                                            signature: None,
                                                            redacted_data: None,
                                                        }
                                                    },
                                                );
                                                if let ActiveBedrockBlock::Thinking {
                                                    stream_id,
                                                    text,
                                                    signature,
                                                    redacted_data,
                                                } = entry
                                                {
                                                    if let Some(t) =
                                                        rc.get("text").and_then(Value::as_str)
                                                        && !t.is_empty()
                                                    {
                                                        text.push_str(t);
                                                        emit(StreamEvent::ThinkingDelta {
                                                            turn_id: turn_id.clone(),
                                                            stream_id: stream_id.clone(),
                                                            mode: ReasoningStreamMode::Reasoning,
                                                            delta: t.to_string(),
                                                        });
                                                    }
                                                    if let Some(sig) =
                                                        rc.get("signature").and_then(Value::as_str)
                                                        && !sig.is_empty()
                                                    {
                                                        *signature = Some(sig.to_string());
                                                    }
                                                    if let Some(red) = rc
                                                        .get("redactedContent")
                                                        .and_then(Value::as_str)
                                                        && !red.is_empty()
                                                    {
                                                        *redacted_data = Some(red.to_string());
                                                    }
                                                }
                                            } else if let Some(t) =
                                                delta.get("text").and_then(Value::as_str)
                                            {
                                                let entry = active_blocks.entry(idx).or_insert_with(
                                                    || {
                                                        emit(StreamEvent::TextStart {
                                                            turn_id: turn_id.clone(),
                                                            block_index: idx,
                                                            phase: None,
                                                        });
                                                        ActiveBedrockBlock::Text {
                                                            block_index: idx,
                                                            text: String::new(),
                                                        }
                                                    },
                                                );
                                                if let ActiveBedrockBlock::Text {
                                                    block_index,
                                                    text,
                                                } = entry
                                                    && !t.is_empty()
                                                {
                                                    text.push_str(t);
                                                    emit(StreamEvent::TextDelta {
                                                        turn_id: turn_id.clone(),
                                                        block_index: *block_index,
                                                        delta: t.to_string(),
                                                        phase: None,
                                                    });
                                                }
                                            } else if let Some(tu) = delta.get("toolUse")
                                                && let Some(inp) =
                                                    tu.get("input").and_then(Value::as_str)
                                                && let Some(ActiveBedrockBlock::ToolUse {
                                                    id,
                                                    name,
                                                    raw_input,
                                                }) = active_blocks.get_mut(&idx)
                                                && !inp.is_empty()
                                            {
                                                raw_input.push_str(inp);
                                                emit(StreamEvent::ToolCallDelta {
                                                    turn_id: turn_id.clone(),
                                                    key: id.clone(),
                                                    name: name.clone(),
                                                    delta: inp.to_string(),
                                                });
                                            }
                                        }
                                        "contentBlockStop" => {
                                            let idx = payload
                                                .get("contentBlockIndex")
                                                .and_then(Value::as_u64)
                                                .unwrap_or(0)
                                                as usize;
                                            if let Some(block) = active_blocks.remove(&idx) {
                                                match block {
                                                    ActiveBedrockBlock::Thinking {
                                                        stream_id,
                                                        text,
                                                        signature,
                                                        redacted_data,
                                                    } => {
                                                        let redacted = redacted_data.is_some();
                                                        emit(StreamEvent::ThinkingEnd {
                                                            turn_id: turn_id.clone(),
                                                            stream_id,
                                                            mode: ReasoningStreamMode::Reasoning,
                                                            text: text.clone(),
                                                            signature: signature.clone(),
                                                            redacted,
                                                        });
                                                        let meta = ProviderOpaqueMeta {
                                                            anthropic_thinking_signature: signature
                                                                .clone(),
                                                            anthropic_redacted_thinking:
                                                                redacted_data,
                                                            ..Default::default()
                                                        };
                                                        finished_blocks.insert(
                                                            idx,
                                                            ContentBlock::Thinking {
                                                                text,
                                                                summary: None,
                                                                redacted,
                                                                signature,
                                                                provider_meta: meta,
                                                            },
                                                        );
                                                    }
                                                    ActiveBedrockBlock::Text {
                                                        block_index,
                                                        text,
                                                    } => {
                                                        emit(StreamEvent::TextEnd {
                                                            turn_id: turn_id.clone(),
                                                            block_index,
                                                            text: text.clone(),
                                                            phase: None,
                                                            citations: Vec::new(),
                                                            annotations: Vec::new(),
                                                        });
                                                        finished_blocks.insert(
                                                            idx,
                                                            ContentBlock::Text {
                                                                text,
                                                                phase: None,
                                                                citations: Vec::new(),
                                                                provider_meta:
                                                                    ProviderOpaqueMeta::default(),
                                                            },
                                                        );
                                                    }
                                                    ActiveBedrockBlock::ToolUse {
                                                        id,
                                                        name,
                                                        raw_input,
                                                    } => {
                                                        let parsed = if raw_input.trim().is_empty() {
                                                            Some(Map::new())
                                                        } else {
                                                            serde_json::from_str::<Map<String, Value>>(
                                                                &raw_input,
                                                            )
                                                            .ok()
                                                        };
                                                        let Some(args) = parsed else {
                                                            deferred_tool_calls.push(
                                                                DeferredBedrockToolCall {
                                                                    index: idx,
                                                                    id,
                                                                    name,
                                                                    raw_input,
                                                                },
                                                            );
                                                            continue;
                                                        };
                                                        emit(StreamEvent::ToolCallEnd {
                                                            turn_id: turn_id.clone(),
                                                            key: id.clone(),
                                                            name: name.clone(),
                                                            arguments: Some(args.clone()),
                                                            retry_of: None,
                                                            input_digest: None,
                                                        });
                                                        finished_blocks.insert(
                                                            idx,
                                                            ContentBlock::ToolCall {
                                                                id,
                                                                name,
                                                                arguments: args,
                                                                partial_json: (!raw_input
                                                                    .is_empty())
                                                                .then_some(raw_input),
                                                                provider_meta:
                                                                    ProviderOpaqueMeta::default(),
                                                            },
                                                        );
                                                    }
                                                    ActiveBedrockBlock::None => {}
                                                }
                                            }
                                        }
                                        "messageStop" => {
                                            received_message_stop = true;
                                            raw_stop_reason = payload
                                                .get("stopReason")
                                                .and_then(Value::as_str)
                                                .map(ToOwned::to_owned);
                                        }
                                        "metadata" => {
                                            if let Some(u) = payload.get("usage") {
                                                input_tokens = u
                                                    .get("inputTokens")
                                                    .and_then(Value::as_u64)
                                                    .unwrap_or(0);
                                                output_tokens = u
                                                    .get("outputTokens")
                                                    .and_then(Value::as_u64)
                                                    .unwrap_or(0);
                                                reported_total_tokens =
                                                    u.get("totalTokens").and_then(Value::as_u64);
                                                cache_read_tokens = u
                                                    .get("cacheReadInputTokens")
                                                    .and_then(Value::as_u64);
                                                cache_write_tokens = u
                                                    .get("cacheWriteInputTokens")
                                                    .and_then(Value::as_u64);
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }

                    // A stream that closes without `messageStop`, with a content block still open,
                    // or mid-frame was truncated: never surface partial output as a successful
                    // step (TS throws; same retryable kind as the other transports).
                    if !received_message_stop {
                        return Err(ProviderTransportError::network(
                            "Bedrock stream ended before messageStop.",
                        ));
                    }
                    if !active_blocks.is_empty() {
                        return Err(ProviderTransportError::network(
                            "Bedrock stream ended before contentBlockStop.",
                        ));
                    }
                    if !decoder.is_empty() {
                        return Err(ProviderTransportError::network(
                            "Bedrock stream ended with an incomplete EventStream frame.",
                        ));
                    }
                    let mut stop_reason = map_bedrock_stop_reason(raw_stop_reason.as_deref())?;

                    // `max_tokens` cut the output off, so tool input that does not parse is
                    // truncated and must not be repaired into an executable call.
                    if stop_reason == StopReason::Length && !deferred_tool_calls.is_empty() {
                        return Err(ProviderTransportError::network(
                            "Bedrock stream ended with incomplete tool call arguments.",
                        ));
                    }
                    for deferred in deferred_tool_calls {
                        let args = parse_partial_json_object(&deferred.raw_input);
                        emit(StreamEvent::ToolCallEnd {
                            turn_id: turn_id.clone(),
                            key: deferred.id.clone(),
                            name: deferred.name.clone(),
                            arguments: Some(args.clone()),
                            retry_of: None,
                            input_digest: None,
                        });
                        finished_blocks.insert(
                            deferred.index,
                            ContentBlock::ToolCall {
                                id: deferred.id,
                                name: deferred.name,
                                arguments: args,
                                partial_json: Some(deferred.raw_input),
                                provider_meta: ProviderOpaqueMeta::default(),
                            },
                        );
                    }

                    // Bedrock `inputTokens` excludes cache reads/writes; the cost tracker prices
                    // `prompt_tokens` as uncached + cached + cache-write buckets.
                    let prompt_tokens = input_tokens
                        .saturating_add(cache_read_tokens.unwrap_or(0))
                        .saturating_add(cache_write_tokens.unwrap_or(0));
                    let usage = TurnUsage {
                        prompt_tokens,
                        completion_tokens: output_tokens,
                        total_tokens: reported_total_tokens
                            .unwrap_or(0)
                            .max(prompt_tokens.saturating_add(output_tokens)),
                        cached_prompt_tokens: cache_read_tokens,
                        cache_write_prompt_tokens: cache_write_tokens,
                        ..TurnUsage::default()
                    };

                    let content: Vec<ContentBlock> = finished_blocks.into_values().collect();
                    if stop_reason != StopReason::Length
                        && content
                            .iter()
                            .any(|b| matches!(b, ContentBlock::ToolCall { .. }))
                    {
                        stop_reason = StopReason::ToolUse;
                    }

                    let assistant = CanonicalMessage {
                        id: format!("msg-{}", Uuid::new_v4()),
                        role: MessageRole::Assistant,
                        content,
                        phase: None,
                        provider: Some("bedrock".to_string()),
                        api: Some("bedrock-converse-stream".to_string()),
                        model: Some(model_id),
                        stop_reason: Some(stop_reason),
                        provider_meta: ProviderOpaqueMeta::default(),
                        created_at: Utc::now().to_rfc3339(),
                    };
                    let persisted_assistant = filter_persisted_assistant_history(&assistant);

                    Ok(ProviderStepResult {
                        assistant,
                        persisted_assistant,
                        usage,
                        continuation: None,
                        raw_events,
                        model_usages: Vec::new(),
                    })
                }
            },
        )
        .await
    }
}

#[cfg(test)]
mod host_region_tests {
    use super::bedrock_host_region;

    #[test]
    fn accepts_aws_region_names() {
        for region in [
            "us-east-1",
            "us-gov-west-1",
            "cn-north-1",
            "ap-southeast-4",
            "eu-central-2",
            "us-iso-east-1",
            "il-central-1",
        ] {
            assert_eq!(bedrock_host_region(region).unwrap(), region);
        }
    }

    #[test]
    fn rejects_values_that_could_redirect_the_request_host() {
        for region in [
            "",
            "evil.example/x?",
            "us-east-1.evil.example",
            "us-east-1@evil",
            "US-EAST-1",
            "us-east-1/",
            "-us-east-1",
            "us-east-1-",
            "us--east-1",
            "us east 1",
            "us-east-1\nHost: evil",
        ] {
            assert!(
                bedrock_host_region(region).is_err(),
                "{region:?} must be rejected"
            );
        }
    }
}

#[cfg(test)]
mod request_body_tests {
    use super::*;
    use cowork_inference::CanonicalMessage;

    fn sample_tool() -> ToolDefinition {
        ToolDefinition {
            name: "read_file".into(),
            description: "Read a file".into(),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } }
            }),
        }
    }

    #[test]
    fn empty_tool_result_without_media_emits_no_output_placeholder() {
        let messages: Vec<CanonicalMessage> = serde_json::from_value(json!([
            {
                "id": "t1",
                "role": "tool",
                "content": [{
                    "type": "toolResult",
                    "tool_call_id": "call_empty",
                    "content": []
                }],
                "createdAt": "2026-01-01T00:00:00Z"
            }
        ]))
        .unwrap();
        let body = build_converse_request_body(
            "us.anthropic.claude-sonnet-4-6",
            "",
            &messages,
            &[],
            &Map::new(),
        );
        assert_eq!(
            body["messages"][0]["content"][0]["toolResult"]["content"],
            json!([{ "text": "(no output)" }])
        );
    }

    #[test]
    fn tool_config_appends_cache_point_for_claude_and_omits_for_nova_or_disabled() {
        let user: Vec<CanonicalMessage> = serde_json::from_value(json!([
            {
                "id": "u1",
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }],
                "createdAt": "2026-01-01T00:00:00Z"
            }
        ]))
        .unwrap();
        let tools = vec![sample_tool()];

        // Claude with default (short) retention gets a cachePoint on system, trailing user, and tools (3 <= 4).
        let body = build_converse_request_body(
            "us.anthropic.claude-sonnet-4-6",
            "System",
            &user,
            &tools,
            &Map::new(),
        );
        let wire_tools = body["toolConfig"]["tools"].as_array().unwrap();
        assert_eq!(wire_tools.len(), 2);
        assert_eq!(
            wire_tools[1],
            json!({ "cachePoint": { "type": "default" } })
        );

        // Claude with long retention uses 1h TTL on tool cachePoint.
        let mut long_opts = Map::new();
        long_opts.insert("bedrock".into(), json!({ "cacheRetention": "long" }));
        let long_body = build_converse_request_body(
            "us.anthropic.claude-sonnet-4-6",
            "System",
            &user,
            &tools,
            &long_opts,
        );
        let long_tools = long_body["toolConfig"]["tools"].as_array().unwrap();
        assert_eq!(
            long_tools[1],
            json!({ "cachePoint": { "type": "default", "ttl": "1h" } })
        );

        // Amazon Nova only supports system + messages cache points, never toolConfig.tools.
        let nova_body = build_converse_request_body(
            "amazon.nova-pro-v1:0",
            "System",
            &user,
            &tools,
            &Map::new(),
        );
        assert_eq!(
            nova_body["toolConfig"]["tools"].as_array().unwrap().len(),
            1
        );

        // Disabled caching omits toolConfig cachePoint.
        let mut none_opts = Map::new();
        none_opts.insert("cacheRetention".into(), json!("none"));
        let none_body = build_converse_request_body(
            "us.anthropic.claude-sonnet-4-6",
            "System",
            &user,
            &tools,
            &none_opts,
        );
        assert_eq!(
            none_body["toolConfig"]["tools"].as_array().unwrap().len(),
            1
        );
    }

    #[test]
    fn tools_disabled_thinking_floor_and_message_hygiene_hold() {
        // 1. __coworkToolsDisabled omits toolConfig even when tools are provided.
        let tools = vec![ToolDefinition {
            name: "bash".into(),
            description: "run".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        }];
        let mut disabled_opts = Map::new();
        disabled_opts.insert(
            crate::transport::COWORK_TOOLS_DISABLED_OPTION_KEY.into(),
            json!(true),
        );
        let body = build_converse_request_body(
            "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
            "System",
            &[],
            &tools,
            &disabled_opts,
        );
        assert!(body.get("toolConfig").is_none());

        // 2. Claude budgeted thinking enforces >= 1024 floor and disables when max_tokens <= 1024.
        let mut low_budget_opts = Map::new();
        low_budget_opts.insert(
            "bedrock".into(),
            json!({
                "reasoning": "low",
                "maxTokens": 800,
                "thinkingBudgets": { "low": 512 }
            }),
        );
        let low_body = build_converse_request_body(
            "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
            "System",
            &[],
            &[],
            &low_budget_opts,
        );
        let budget = low_body["additionalModelRequestFields"]["thinking"]["budget_tokens"]
            .as_u64()
            .unwrap();
        let max_t = low_body["inferenceConfig"]["maxTokens"].as_u64().unwrap();
        assert!(budget >= 1024 && budget < max_t);
        assert!(adjust_bedrock_max_tokens_for_thinking(800, 1024, 512).is_none());

        // 3. Aborted/Error assistant turns are skipped, adjacent assistants merge, and orphaned
        //    toolUse blocks get synthetic toolResult blocks.
        let history = vec![
            CanonicalMessage {
                id: "u1".into(),
                role: MessageRole::User,
                content: vec![ContentBlock::Text {
                    text: "hi".into(),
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
            },
            CanonicalMessage {
                id: "a_aborted".into(),
                role: MessageRole::Assistant,
                content: vec![ContentBlock::ToolCall {
                    id: "aborted_call".into(),
                    name: "bash".into(),
                    arguments: Map::new(),
                    partial_json: None,
                    provider_meta: ProviderOpaqueMeta::default(),
                }],
                phase: None,
                provider: None,
                api: None,
                model: None,
                stop_reason: Some(StopReason::Aborted),
                provider_meta: ProviderOpaqueMeta::default(),
                created_at: "2026-01-01T00:00:01Z".into(),
            },
            CanonicalMessage {
                id: "a1".into(),
                role: MessageRole::Assistant,
                content: vec![ContentBlock::Text {
                    text: "part 1".into(),
                    phase: None,
                    citations: Vec::new(),
                    provider_meta: ProviderOpaqueMeta::default(),
                }],
                phase: None,
                provider: None,
                api: None,
                model: None,
                stop_reason: Some(StopReason::Stop),
                provider_meta: ProviderOpaqueMeta::default(),
                created_at: "2026-01-01T00:00:02Z".into(),
            },
            CanonicalMessage {
                id: "a2".into(),
                role: MessageRole::Assistant,
                content: vec![ContentBlock::ToolCall {
                    id: "call.1".into(),
                    name: "read".into(),
                    arguments: Map::new(),
                    partial_json: None,
                    provider_meta: ProviderOpaqueMeta::default(),
                }],
                phase: None,
                provider: None,
                api: None,
                model: None,
                stop_reason: Some(StopReason::ToolUse),
                provider_meta: ProviderOpaqueMeta::default(),
                created_at: "2026-01-01T00:00:03Z".into(),
            },
            CanonicalMessage {
                id: "u2".into(),
                role: MessageRole::User,
                content: vec![ContentBlock::Text {
                    text: "interrupt".into(),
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
                created_at: "2026-01-01T00:00:04Z".into(),
            },
        ];
        let msg_body = build_converse_request_body(
            "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
            "System",
            &history,
            &[],
            &Map::new(),
        );
        let msgs = msg_body["messages"].as_array().unwrap();
        let roles: Vec<&str> = msgs.iter().filter_map(|m| m["role"].as_str()).collect();
        assert_eq!(roles, vec!["user", "assistant", "user"]);
        // Merged assistant message has text + toolUse, no aborted_call.
        let asst_blocks = msgs[1]["content"].as_array().unwrap();
        assert_eq!(asst_blocks.len(), 2);
        let tool_use_id = asst_blocks[1]["toolUse"]["toolUseId"].as_str().unwrap();
        assert_ne!(tool_use_id, "aborted_call");
        // Second user message begins with synthetic error toolResult matching tool_use_id.
        let user2_blocks = msgs[2]["content"].as_array().unwrap();
        assert_eq!(user2_blocks[0]["toolResult"]["toolUseId"], tool_use_id);
        assert_eq!(user2_blocks[0]["toolResult"]["status"], "error");
        assert_eq!(user2_blocks[1]["text"], "interrupt");
    }
}

#[cfg(test)]
mod blood_interop_tests;
