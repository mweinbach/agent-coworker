use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use chrono::Utc;
use cowork_config::{
    AiCoworkerPaths, CachedModelDiscoveryModel, CachedModelReasoning, ConnectionMode,
    ConnectionStore, CustomModelEntry, LmStudioDiscoveryEndpoint, ModelCompactionMode,
    ModelDiscoveryCacheFile, ModelDiscoveryResult, ModelDiscoverySource, ModelPreferenceEntry,
    ModelRegistry, ProviderDiscoveryMode, ProviderName, ProviderWireProtocol, SupportedModel,
    get_ai_coworker_paths, is_model_discovery_cache_fresh, normalize_lmstudio_base_url,
    read_connection_store, read_custom_model_store, read_model_discovery_cache,
    read_model_preferences_store, resolve_lmstudio_discovery_endpoint, write_model_discovery_cache,
};
pub use cowork_config::{ProviderAuthMethod, ProviderAuthMethodField};
use futures_util::future::join_all;
use regex::Regex;
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::antigravity_acp::{
    antigravity_acp_override_configured, antigravity_adc_requested, list_antigravity_acp_models,
    resolve_antigravity_acp_status,
};
use crate::bedrock::{
    compute_bedrock_auth_fingerprint, discover_bedrock_models, mask_bedrock_field_values,
    resolve_bedrock_auth_config,
};
use crate::chat_completions::{LmStudioControlClient, ProviderQuirks, resolve_lmstudio_options};
use crate::codex_app_server::{
    CodexAppServerClient, list_codex_models, resolve_codex_app_server_status,
};
use crate::google_reasoning::{
    GoogleApiThinkingHint, apply_google_reasoning_metadata, extract_google_api_model_thinking,
    google_api_hint_from_runtime_options, resolve_google_model_reasoning,
};
use crate::sse::{
    build_http_client, client_for_endpoint, read_body_limited, validate_provider_endpoint_url,
};

const DEFAULT_DISCOVERY_TIMEOUT_MS: u64 = 10_000;
const MAX_CATALOG_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

async fn read_catalog_json(resp: reqwest::Response) -> Result<Value, String> {
    let body = read_body_limited(resp, MAX_CATALOG_RESPONSE_BYTES).await?;
    serde_json::from_slice(&body).map_err(|e| e.to_string())
}

fn resolve_bedrock_discovery_client(
    default_client: &reqwest::Client,
    base_url_override: Option<&str>,
) -> Result<reqwest::Client, String> {
    match base_url_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(override_url) => {
            validate_provider_endpoint_url(override_url)?;
            client_for_endpoint(override_url, default_client).map_err(|e| e.message)
        }
        None => Ok(default_client.clone()),
    }
}

/// `ProviderCatalogModelEntry::runtime_options` key recording a model's compaction mode when
/// enabled (`"auto"`; omitted when `"disabled"`).
pub const MODEL_COMPACTION_RUNTIME_OPTION_KEY: &str = "compaction";

/// Masks a secret for display: `abcd...wxyz` for 20+ chars (at least 12 stay hidden),
/// `****...yz` for 12-19 chars, and a fixed `****` below that.
pub fn mask_api_key(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() >= 20 {
        let first4: String = chars[..4].iter().collect();
        let last4: String = chars[chars.len() - 4..].iter().collect();
        return format!("{first4}...{last4}");
    }
    if chars.len() >= 12 {
        let last2: String = chars[chars.len() - 2..].iter().collect();
        return format!("****...{last2}");
    }
    "****".to_owned()
}

/// User-facing provider name (`displayName` in `config/providers.json`).
pub fn provider_display_label(provider: ProviderName) -> &'static str {
    provider.spec().display_name.as_str()
}

/// Static auth methods of `provider` (`authMethods` in `config/providers.json`).
pub fn default_provider_auth_methods_for(provider: ProviderName) -> Vec<ProviderAuthMethod> {
    provider.spec().auth_methods.clone()
}

pub fn default_provider_auth_methods() -> Map<String, Value> {
    let mut out = Map::new();
    for provider in ProviderName::ALL {
        let methods = default_provider_auth_methods_for(provider);
        out.insert(
            provider.as_str().to_string(),
            serde_json::to_value(methods).unwrap_or_else(|_| Value::Array(Vec::new())),
        );
    }
    out
}

pub fn resolve_provider_auth_method(
    provider: ProviderName,
    method_id: &str,
) -> Option<ProviderAuthMethod> {
    let trimmed = method_id.trim();
    default_provider_auth_methods_for(provider)
        .into_iter()
        .find(|m| m.id == trimmed)
}

pub fn validate_structured_provider_config(
    provider: ProviderName,
    method: &ProviderAuthMethod,
    values: &HashMap<String, String>,
) -> Result<HashMap<String, String>, String> {
    let fields = method.fields.as_deref().unwrap_or(&[]);
    let allowed: HashSet<&str> = fields.iter().map(|f| f.id.as_str()).collect();
    let mut normalized = HashMap::new();
    for (raw_k, raw_v) in values {
        let k = raw_k.trim();
        if k.is_empty() || (!allowed.is_empty() && !allowed.contains(k)) {
            continue;
        }
        normalized.insert(k.to_string(), raw_v.trim().to_string());
    }

    for field in fields {
        if field.required == Some(true)
            && normalized
                .get(&field.id)
                .is_none_or(|v| v.trim().is_empty())
        {
            return Err(format!("{} is required.", field.label));
        }
    }

    if provider == ProviderName::Bedrock {
        let non_empty = |k: &str| normalized.get(k).is_some_and(|v| !v.trim().is_empty());
        match method.id.as_str() {
            "aws_default" => {}
            "aws_profile" => {
                if !non_empty("profile") {
                    return Err("AWS profile is required.".into());
                }
            }
            "aws_keys" => {
                if !non_empty("accessKeyId") {
                    return Err("Access key ID is required.".into());
                }
                if !non_empty("secretAccessKey") {
                    return Err("Secret access key is required.".into());
                }
                if !non_empty("region") {
                    return Err("AWS region is required.".into());
                }
            }
            "api_key" => {
                if !non_empty("apiKey") {
                    return Err("Bedrock API key is required.".into());
                }
                if !non_empty("region") {
                    return Err("AWS region is required.".into());
                }
            }
            _ => {}
        }
    }

    Ok(normalized)
}

pub fn stored_provider_api_key(store: &ConnectionStore, provider: ProviderName) -> Option<String> {
    store.provider_api_key(provider)
}

fn env_non_empty<'a>(env: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    env.get(key)
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Providers whose catalog comes from generic HTTP model-list discovery (`discovery: "api"`).
pub fn is_api_discovery_provider(provider: ProviderName) -> bool {
    provider.spec().discovery == ProviderDiscoveryMode::Api
}

pub fn resolve_provider_api_key(
    provider: ProviderName,
    store: Option<&ConnectionStore>,
    env: &HashMap<String, String>,
) -> Option<String> {
    if let Some(st) = store
        && let Some(saved) = stored_provider_api_key(st, provider)
    {
        return Some(saved);
    }

    let from_env = provider
        .spec()
        .api_key_env_vars
        .iter()
        .find_map(|key| env_non_empty(env, key));

    from_env.map(ToOwned::to_owned)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCatalogReasoning {
    pub default_effort: String,
    pub available_efforts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCatalogModelEntry {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub knowledge_cutoff: String,
    pub supports_image_input: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ProviderCatalogReasoning>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_options: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_overrides: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCatalogEntry {
    pub id: ProviderName,
    pub name: String,
    pub models: Vec<ProviderCatalogModelEntry>,
    pub default_model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCatalogPayload {
    pub all: Vec<ProviderCatalogEntry>,
    pub default: BTreeMap<String, String>,
    pub connected: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CatalogBuildOptions {
    pub built_in_dir: PathBuf,
    pub homedir: PathBuf,
    pub env: HashMap<String, String>,
    pub provider_options: Option<Map<String, Value>>,
    pub refresh: bool,
    pub discovery_timeout_ms: Option<u64>,
    pub base_url_overrides: HashMap<ProviderName, String>,
}

/// The LM Studio endpoint the catalog discovers against. Its
/// [`LmStudioDiscoveryEndpoint::cache_scope`] keys the discovery cache this catalog writes; it is
/// resolved with the same `cowork_config::resolve_lmstudio_discovery_endpoint` that config
/// default-model resolution uses to read that cache back, so the two cannot drift apart.
/// `base_url_overrides` (derived by the server from the same trusted `providerOptions`/env)
/// take precedence when present.
pub fn lmstudio_catalog_endpoint(
    opts: &CatalogBuildOptions,
    store: &ConnectionStore,
) -> LmStudioDiscoveryEndpoint {
    let saved_key = stored_provider_api_key(store, ProviderName::Lmstudio);
    let mut endpoint = resolve_lmstudio_discovery_endpoint(
        &opts.env,
        opts.provider_options.as_ref(),
        saved_key.as_deref(),
    );
    if let Some(ov) = opts.base_url_overrides.get(&ProviderName::Lmstudio) {
        endpoint.base_url = normalize_lmstudio_base_url(Some(ov));
    }
    endpoint
}

/// The layered registry models of `provider` (curated `config/models` overlays first, then
/// models.dev-only models; `cowork_config::load_bundled_models_for`).
fn load_builtin_models_for(built_in_dir: &Path, provider: ProviderName) -> Vec<SupportedModel> {
    let mut out = cowork_config::load_bundled_models_for(built_in_dir, provider);
    if out.is_empty() && provider != ProviderName::Lmstudio {
        let reg = ModelRegistry::shared(built_in_dir);
        out.push(reg.default_for(provider));
    }
    out
}

/// models.dev's one-line description of a discovered model.
fn models_dev_description(provider: ProviderName, model_id: &str) -> Option<String> {
    cowork_config::models_dev::model_capabilities(provider, model_id).and_then(|c| c.description)
}

fn model_deny_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(embedding|embed|rerank|whisper|tts|text[-_ ]?to[-_ ]?speech|speech|audio|transcrib|image|imagen|dall[-_ ]?e|moderation|guard|safety|stable[-_ ]?diffusion|flux|veo|lyria|aqa|bison)",
        )
        .expect("valid model deny regex")
    })
}

/// Non-chat Google model families surfaced by `/v1beta/models` with `generateContent`.
fn is_excluded_google_model(model_id: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[-_])(robotics|computer[-_ ]?use)(?:$|[-_])")
            .expect("valid google model exclude regex")
    });
    re.is_match(model_id.trim())
}

/// Strips Google's redundant leading `[Confidential] ` tag from display labels while keeping the
/// model ID and remaining qualifiers (such as `EAP`) intact.
fn normalize_google_display_name(raw: &str) -> String {
    static PREFIX_RE: OnceLock<Regex> = OnceLock::new();
    let re = PREFIX_RE.get_or_init(|| {
        Regex::new(r"(?i)^\[confidential\]\s*").expect("valid confidential prefix regex")
    });
    let trimmed = raw.trim();
    let stripped = re.replace(trimmed, "");
    let cleaned = stripped.trim();
    if cleaned.is_empty() {
        trimmed.to_string()
    } else {
        cleaned.to_string()
    }
}

/// True for Google EAP or `[Confidential]` models that should never outrank stable/curated
/// models in picker ordering or automatic default-model selection.
fn is_google_eap_or_confidential_model(
    model_id: &str,
    display_name: &str,
    description: Option<&str>,
) -> bool {
    static EAP_RE: OnceLock<Regex> = OnceLock::new();
    let eap_re = EAP_RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[-_])(eap|confidential)(?:$|[-_])").expect("valid google eap regex")
    });
    if eap_re.is_match(model_id.trim()) {
        return true;
    }
    let has_confidential_tag = |s: &str| s.to_ascii_lowercase().contains("[confidential]");
    has_confidential_tag(display_name) || description.is_some_and(has_confidential_tag)
}

/// Sort rank for Google models:
/// 0. Known models with a `release_date` (curated or models.dev-only), newest date first;
///    ties prefer curated overlays (`!catalog_only`), then `is_default`.
/// 1. Known models without a `release_date` (curated before catalog-only, `is_default` first).
/// 2. Other non-EAP, non-confidential discovered models.
/// 3. EAP / `[Confidential]` models.
fn google_model_rank<'a>(
    id: &str,
    display_name: &str,
    description: Option<&str>,
    supported_by_id: &'a HashMap<String, SupportedModel>,
) -> (u8, std::cmp::Reverse<&'a str>, bool, bool) {
    if let Some(sup) = supported_by_id.get(id) {
        if let Some(release) = sup.origin.release_date.as_deref().filter(|s| !s.is_empty()) {
            return (
                0,
                std::cmp::Reverse(release),
                sup.origin.catalog_only,
                !sup.is_default,
            );
        }
        return (
            1,
            std::cmp::Reverse(""),
            sup.origin.catalog_only,
            !sup.is_default,
        );
    }
    if is_google_eap_or_confidential_model(id, display_name, description) {
        (3, std::cmp::Reverse(""), false, false)
    } else {
        (2, std::cmp::Reverse(""), false, false)
    }
}

fn compare_google_models(
    a: (&str, &str, Option<&str>),
    b: (&str, &str, Option<&str>),
    supported_by_id: &HashMap<String, SupportedModel>,
) -> std::cmp::Ordering {
    google_model_rank(a.0, a.1, a.2, supported_by_id)
        .cmp(&google_model_rank(b.0, b.1, b.2, supported_by_id))
        .then_with(|| locale_compare_ids(a.1, b.1))
        .then_with(|| locale_compare_ids(a.0, b.0))
}

fn is_openai_reasoning_id(model_id: &str) -> bool {
    let lower = model_id.trim().to_ascii_lowercase();
    lower.starts_with("gpt-5")
        || lower.starts_with("gpt-6")
        || lower == "o1"
        || lower == "o3"
        || lower == "o4"
        || lower.starts_with("o1-")
        || lower.starts_with("o1.")
        || lower.starts_with("o3-")
        || lower.starts_with("o3.")
        || lower.starts_with("o4-")
        || lower.starts_with("o4.")
}

fn claude_reasoning_for_model(
    provider: ProviderName,
    model_id: &str,
) -> Option<ProviderCatalogReasoning> {
    let lower = model_id.trim().to_ascii_lowercase();
    if !lower.contains("claude") {
        return None;
    }
    // models.dev ladder first (toggle -> `none`, budget-only -> low/medium/high).
    if let Some(ladder) = cowork_config::models_dev::model_capabilities(provider, model_id)
        .and_then(|caps| caps.supported_reasoning_efforts)
        .filter(|ladder| !ladder.is_empty())
    {
        let default_effort = if ladder.iter().any(|e| e == "high") {
            "high".to_string()
        } else {
            ladder
                .iter()
                .rev()
                .find(|e| *e != "none")
                .cloned()
                .unwrap_or_else(|| ladder[0].clone())
        };
        return Some(ProviderCatalogReasoning {
            default_effort,
            available_efforts: ladder,
        });
    }
    let adaptive = lower.contains("claude-opus-4-6")
        || lower.contains("claude-sonnet-4-6")
        || lower.contains("claude-opus-4-7")
        || lower.contains("claude-sonnet-4-7")
        || lower.contains("claude-opus-4-8")
        || lower.contains("claude-sonnet-4-8")
        || lower.contains("claude-opus-5")
        || lower.contains("claude-sonnet-5")
        || lower.contains("claude-fable-5");
    if adaptive {
        return Some(ProviderCatalogReasoning {
            default_effort: "high".to_string(),
            available_efforts: vec![
                "none".to_string(),
                "low".to_string(),
                "medium".to_string(),
                "high".to_string(),
                "max".to_string(),
            ],
        });
    }
    let budgeted = lower.contains("claude-3-7-sonnet")
        || lower.contains("claude-opus-4")
        || lower.contains("claude-sonnet-4")
        || lower.contains("claude-haiku-4-5");
    if budgeted {
        return Some(ProviderCatalogReasoning {
            default_effort: "high".to_string(),
            available_efforts: vec![
                "none".to_string(),
                "low".to_string(),
                "medium".to_string(),
                "high".to_string(),
            ],
        });
    }
    None
}

fn static_reasoning_for_supported(
    model: &SupportedModel,
    paths: Option<&AiCoworkerPaths>,
    google_base_url: Option<&str>,
) -> Option<ProviderCatalogReasoning> {
    if model.provider == ProviderName::Google {
        return resolve_google_model_reasoning(paths, google_base_url, &model.id, None).reasoning;
    }

    let default_effort = model
        .provider_options_defaults
        .get("reasoningEffort")
        .or_else(|| model.provider_options_defaults.get("effort"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let available = model
        .supported_reasoning_efforts
        .clone()
        .filter(|v| !v.is_empty())
        .or_else(|| {
            if matches!(
                model.provider,
                ProviderName::Anthropic | ProviderName::Bedrock
            ) {
                return claude_reasoning_for_model(model.provider, &model.id)
                    .map(|r| r.available_efforts);
            }
            default_effort
                .as_ref()
                .map(|_| vec!["low".to_string(), "medium".to_string(), "high".to_string()])
        })?;

    let default = default_effort.unwrap_or_else(|| {
        if matches!(
            model.provider,
            ProviderName::Anthropic | ProviderName::Bedrock
        ) {
            claude_reasoning_for_model(model.provider, &model.id)
                .map(|r| r.default_effort)
                .unwrap_or_else(|| available[0].clone())
        } else {
            available[0].clone()
        }
    });
    let mut deduped = Vec::new();
    for item in available {
        if !deduped.contains(&item) {
            deduped.push(item);
        }
    }
    if !deduped.contains(&default) {
        deduped.insert(0, default.clone());
    }
    Some(ProviderCatalogReasoning {
        default_effort: default,
        available_efforts: deduped,
    })
}

fn stamp_google_built_in_reasoning(
    runtime_options: &mut Option<Map<String, Value>>,
    model_id: &str,
    reasoning: &Option<ProviderCatalogReasoning>,
) {
    if reasoning.is_none()
        && cowork_config::models_dev::model_capabilities(ProviderName::Google, model_id)
            .is_some_and(|c| c.supports_reasoning)
    {
        runtime_options
            .get_or_insert_with(Map::new)
            .insert("reasoningSupported".to_string(), Value::Bool(true));
    }
}

fn static_catalog_entry(
    provider: ProviderName,
    all: &[SupportedModel],
    paths: Option<&AiCoworkerPaths>,
    google_base_url: Option<&str>,
) -> ProviderCatalogEntry {
    // Without live discovery the catalog lists the curated overlays plus the models.dev
    // successors enabled by default (`default_enabled_model_ids`), not every models.dev model.
    let enabled = cowork_config::default_enabled_model_ids(all);
    let supported: Vec<&SupportedModel> = all.iter().filter(|m| enabled.contains(&m.id)).collect();
    let default_model = if provider.is_runtime_discovery_provider() {
        String::new()
    } else {
        supported
            .iter()
            .find(|m| m.is_default)
            .or_else(|| supported.first())
            .map(|m| m.id.clone())
            .unwrap_or_default()
    };
    let models = supported
        .into_iter()
        .map(|m| {
            let mut runtime_options = None;
            let reasoning = if provider == ProviderName::Google {
                let resolved = resolve_google_model_reasoning(paths, google_base_url, &m.id, None);
                apply_google_reasoning_metadata(&mut runtime_options, &resolved, None);
                stamp_google_built_in_reasoning(&mut runtime_options, &m.id, &resolved.reasoning);
                resolved.reasoning
            } else {
                static_reasoning_for_supported(m, paths, google_base_url)
            };
            ProviderCatalogModelEntry {
                id: m.id.clone(),
                model: None,
                display_name: m.display_name.clone(),
                description: None,
                knowledge_cutoff: m.knowledge_cutoff.clone(),
                supports_image_input: m.supports_image_input,
                reasoning,
                runtime_options,
                runtime_overrides: None,
                enabled: None,
            }
        })
        .collect();
    ProviderCatalogEntry {
        id: provider,
        name: provider_display_label(provider).to_string(),
        models,
        default_model,
        state: None,
        message: None,
    }
}

fn humanize_model_id(model_id: &str) -> String {
    let shortened = model_id
        .strip_prefix("models/")
        .unwrap_or(model_id)
        .strip_prefix("accounts/fireworks/models/")
        .or_else(|| model_id.strip_prefix("accounts/fireworks/routers/"))
        .unwrap_or(model_id.strip_prefix("models/").unwrap_or(model_id));

    shortened
        .split(['/', '_', '-', ' '])
        .filter(|s| !s.is_empty())
        .map(|tok| match tok.to_ascii_lowercase().as_str() {
            "gpt" | "glm" | "qwen" | "vl" | "mcp" | "oss" | "ai" => tok.to_ascii_uppercase(),
            "claude" => "Claude".into(),
            "gemini" => "Gemini".into(),
            "kimi" => "Kimi".into(),
            "minimax" => "MiniMax".into(),
            "nemotron" => "Nemotron".into(),
            "deepseek" => "DeepSeek".into(),
            "mistral" => "Mistral".into(),
            "llama" => "Llama".into(),
            _ => {
                let mut chars = tok.chars();
                match chars.next() {
                    None => String::new(),
                    Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn should_include_openai_compat_model(
    provider: ProviderName,
    model_id: &str,
    record: &Map<String, Value>,
    supported_ids: &HashSet<String>,
) -> bool {
    if supported_ids.contains(model_id) {
        return true;
    }
    if model_deny_regex().is_match(model_id) {
        return false;
    }
    if let Some(source_type) = record.get("type").and_then(Value::as_str) {
        let lower_t = source_type.to_ascii_lowercase();
        if !matches!(
            lower_t.as_str(),
            "chat" | "language" | "text" | "model" | "serverless"
        ) {
            return false;
        }
    }

    let lower = model_id.trim().to_ascii_lowercase();
    match provider {
        ProviderName::Openai => {
            lower.starts_with("gpt-")
                || (lower.starts_with('o')
                    && lower.as_bytes().get(1).is_some_and(u8::is_ascii_digit))
        }
        ProviderName::Minimax => lower.starts_with("minimax-"),
        ProviderName::Fireworks | ProviderName::Firepass => {
            lower.starts_with("accounts/fireworks/models/")
                || lower.starts_with("accounts/fireworks/routers/")
                || lower.starts_with("fireworks/")
        }
        ProviderName::Nvidia => lower.starts_with("nvidia/"),
        ProviderName::OpencodeGo | ProviderName::OpencodeZen => true,
        _ => {
            static ALLOW_RE: OnceLock<Regex> = OnceLock::new();
            let re = ALLOW_RE.get_or_init(|| {
                Regex::new(
                    r"(?i)chat|instruct|kimi|qwen|glm|deepseek|llama|mistral|mixtral|gemma|nemotron|minimax|moonshot|claude|gpt",
                )
                .expect("valid allow regex")
            });
            re.is_match(model_id)
        }
    }
}

/// Default model-list endpoint (`discoveryBaseUrl` in `config/providers.json`).
fn default_discovery_base_url(provider: ProviderName) -> &'static str {
    provider
        .spec()
        .discovery_base_url
        .as_deref()
        .unwrap_or_default()
}

fn extract_records_from_payload(payload: &Value) -> Vec<Map<String, Value>> {
    let arr = if let Some(obj) = payload.as_object() {
        obj.get("data")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .or_else(|| {
                obj.get("models")
                    .and_then(Value::as_array)
                    .filter(|a| !a.is_empty())
            })
    } else {
        payload.as_array()
    };
    arr.map(|items| items.iter().filter_map(Value::as_object).cloned().collect())
        .unwrap_or_default()
}

async fn discover_api_models_http(
    client: &reqwest::Client,
    supported: &[SupportedModel],
    provider: ProviderName,
    api_key: Option<&str>,
    base_url_override: Option<&str>,
    timeout: Duration,
    paths: Option<&AiCoworkerPaths>,
) -> Result<ModelDiscoveryResult, String> {
    let supported_by_id: HashMap<String, SupportedModel> = supported
        .iter()
        .cloned()
        .map(|m| (m.id.clone(), m))
        .collect();
    let supported_ids: HashSet<String> = supported_by_id.keys().cloned().collect();
    let static_default_id = supported
        .iter()
        .find(|m| m.is_default)
        .map(|m| m.id.clone());

    if provider == ProviderName::Google {
        let key =
            api_key.ok_or_else(|| "Google API key unavailable for model discovery.".to_string())?;
        let raw_endpoint = base_url_override
            .unwrap_or_else(|| default_discovery_base_url(provider))
            .trim()
            .trim_end_matches('/');
        let endpoint = if raw_endpoint.ends_with("/models") {
            raw_endpoint.to_string()
        } else if raw_endpoint.ends_with("/v1beta") || raw_endpoint.ends_with("/v1") {
            format!("{raw_endpoint}/models")
        } else {
            format!("{raw_endpoint}/v1beta/models")
        };
        let url = format!("{endpoint}?pageSize=1000");
        validate_provider_endpoint_url(&url)?;
        let req_client = client_for_endpoint(&url, client).map_err(|e| e.message)?;
        let resp = req_client
            .get(&url)
            .header(ACCEPT, "application/json")
            .header("x-goog-api-key", key)
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("google model list failed: {}", resp.status()));
        }
        let payload = read_catalog_json(resp).await?;
        let mut models = Vec::new();
        for rec in extract_records_from_payload(&payload) {
            let Some(raw_name) = rec
                .get("name")
                .and_then(Value::as_str)
                .map(|s| s.strip_prefix("models/").unwrap_or(s))
                .or_else(|| rec.get("baseModelId").and_then(Value::as_str))
            else {
                continue;
            };
            let methods: Vec<&str> = rec
                .get("supportedGenerationMethods")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if (!methods.contains(&"generateContent")
                && !methods.contains(&"streamGenerateContent"))
                || !raw_name.to_ascii_lowercase().starts_with("gemini-")
                || (!supported_ids.contains(raw_name)
                    && (model_deny_regex().is_match(raw_name)
                        || is_excluded_google_model(raw_name)))
            {
                continue;
            }
            let sup = supported_by_id.get(raw_name);
            let rec_val = Value::Object(rec.clone());
            let api_hint: GoogleApiThinkingHint = extract_google_api_model_thinking(&rec_val);
            let resolved =
                resolve_google_model_reasoning(paths, base_url_override, raw_name, Some(&api_hint));
            let mut runtime_options = Some(Map::from_iter([(
                "source".to_string(),
                Value::String("models-api".to_string()),
            )]));
            apply_google_reasoning_metadata(&mut runtime_options, &resolved, Some(&api_hint));
            let raw_display_name = rec
                .get("displayName")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| sup.map(|s| s.display_name.clone()))
                .unwrap_or_else(|| humanize_model_id(raw_name));
            models.push(CachedModelDiscoveryModel {
                id: raw_name.to_string(),
                model: None,
                display_name: normalize_google_display_name(&raw_display_name),
                description: rec
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                knowledge_cutoff: sup.map(|s| s.knowledge_cutoff.clone()),
                supports_image_input: Some(sup.map(|s| s.supports_image_input).unwrap_or(true)),
                is_default: (static_default_id.as_deref() == Some(raw_name)).then_some(true),
                reasoning: resolved.reasoning.map(|gr| CachedModelReasoning {
                    default_effort: Some(gr.default_effort),
                    available_efforts: Some(gr.available_efforts),
                }),
                runtime_options,
                runtime_overrides: None,
            });
        }
        models.sort_by(|a, b| {
            compare_google_models(
                (&a.id, &a.display_name, a.description.as_deref()),
                (&b.id, &b.display_name, b.description.as_deref()),
                &supported_by_id,
            )
        });
        return Ok(ModelDiscoveryResult {
            provider,
            source: ModelDiscoverySource::Api,
            models,
            updated_at: None,
            expires_at: None,
            message: None,
        });
    }

    if provider == ProviderName::Anthropic {
        let key = api_key
            .ok_or_else(|| "Anthropic API key unavailable for model discovery.".to_string())?;
        let raw_endpoint = base_url_override
            .unwrap_or_else(|| default_discovery_base_url(provider))
            .trim()
            .trim_end_matches('/');
        let endpoint = if raw_endpoint.ends_with("/models") {
            raw_endpoint.to_string()
        } else if raw_endpoint.ends_with("/v1") {
            format!("{raw_endpoint}/models")
        } else {
            format!("{raw_endpoint}/v1/models")
        };
        validate_provider_endpoint_url(&endpoint)?;
        let req_client = client_for_endpoint(&endpoint, client).map_err(|e| e.message)?;
        let is_oauth = key.contains("sk-ant-oat");
        let mut models = Vec::new();
        let mut after_id: Option<String> = None;
        for _ in 0..10 {
            let url = match &after_id {
                Some(cursor) => format!(
                    "{endpoint}?limit=100&after_id={}",
                    url::form_urlencoded::byte_serialize(cursor.as_bytes()).collect::<String>()
                ),
                None => format!("{endpoint}?limit=100"),
            };
            let mut req = req_client
                .get(&url)
                .header(ACCEPT, "application/json")
                .header("anthropic-version", "2023-06-01")
                .timeout(timeout);
            if is_oauth {
                req = req
                    .header(AUTHORIZATION, format!("Bearer {key}"))
                    .header("anthropic-beta", "oauth-2025-04-20");
            } else {
                req = req.header("x-api-key", key);
            }
            let resp = req.send().await.map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("anthropic model list failed: {}", resp.status()));
            }
            let payload = read_catalog_json(resp).await?;
            for rec in extract_records_from_payload(&payload) {
                let Some(model_id) = rec.get("id").and_then(Value::as_str) else {
                    continue;
                };
                if !model_id.to_ascii_lowercase().starts_with("claude-") {
                    continue;
                }
                let sup = supported_by_id.get(model_id);
                let reasoning = sup
                    .and_then(|s| static_reasoning_for_supported(s, paths, None))
                    .or_else(|| claude_reasoning_for_model(provider, model_id))
                    .map(|r| CachedModelReasoning {
                        default_effort: Some(r.default_effort),
                        available_efforts: Some(r.available_efforts),
                    });
                models.push(CachedModelDiscoveryModel {
                    id: model_id.to_string(),
                    model: None,
                    display_name: rec
                        .get("display_name")
                        .or_else(|| rec.get("displayName"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                        .or_else(|| sup.map(|s| s.display_name.clone()))
                        .unwrap_or_else(|| humanize_model_id(model_id)),
                    description: models_dev_description(provider, model_id),
                    knowledge_cutoff: sup.map(|s| s.knowledge_cutoff.clone()),
                    supports_image_input: Some(sup.map(|s| s.supports_image_input).unwrap_or(true)),
                    is_default: (static_default_id.as_deref() == Some(model_id)).then_some(true),
                    reasoning,
                    runtime_options: Some(Map::from_iter([(
                        "source".to_string(),
                        Value::String("models-api".to_string()),
                    )])),
                    runtime_overrides: None,
                });
            }
            let has_more = payload
                .get("has_more")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let next_cursor = payload
                .get("last_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if !has_more || next_cursor.is_none() || next_cursor == after_id {
                break;
            }
            after_id = next_cursor;
        }
        return Ok(ModelDiscoveryResult {
            provider,
            source: ModelDiscoverySource::Api,
            models,
            updated_at: None,
            expires_at: None,
            message: None,
        });
    }

    let quirks = ProviderQuirks::for_provider(provider);
    let is_public = quirks.as_ref().is_some_and(|q| q.is_public_catalog);
    if !is_public && api_key.is_none() {
        return Err(format!(
            "{} API key unavailable for model discovery.",
            provider_display_label(provider)
        ));
    }

    let base_url = base_url_override
        .unwrap_or_else(|| default_discovery_base_url(provider))
        .trim()
        .trim_end_matches('/');
    let url = if base_url.ends_with("/models") {
        base_url.to_string()
    } else {
        format!("{base_url}/models")
    };
    validate_provider_endpoint_url(&url)?;
    let req_client = client_for_endpoint(&url, client).map_err(|e| e.message)?;

    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    if let Some(k) = api_key {
        let prefix = quirks
            .as_ref()
            .map_or("Bearer", |q| q.discovery_auth_prefix);
        if let Ok(hv) = HeaderValue::from_str(&format!("{prefix} {k}")) {
            headers.insert(AUTHORIZATION, hv);
        }
    }

    let resp = req_client
        .get(&url)
        .headers(headers)
        .timeout(timeout)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!(
            "{} model list failed: {}",
            provider.as_str(),
            resp.status()
        ));
    }

    let payload = read_catalog_json(resp).await?;
    let mut models = Vec::new();
    for rec in extract_records_from_payload(&payload) {
        let Some(model_id) = rec
            .get("id")
            .or_else(|| rec.get("model"))
            .or_else(|| rec.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !should_include_openai_compat_model(provider, model_id, &rec, &supported_ids) {
            continue;
        }
        let sup = supported_by_id.get(model_id);
        let reasoning = if provider == ProviderName::Openai && is_openai_reasoning_id(model_id) {
            if let Some(sr) = sup.and_then(|s| static_reasoning_for_supported(s, paths, None)) {
                Some(CachedModelReasoning {
                    default_effort: Some(sr.default_effort),
                    available_efforts: Some(sr.available_efforts),
                })
            } else {
                Some(CachedModelReasoning {
                    default_effort: Some("high".into()),
                    available_efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
                })
            }
        } else {
            None
        };

        let mut runtime_opts = Map::new();
        runtime_opts.insert("source".into(), Value::String("models-api".into()));
        if let Some(obj_s) = rec.get("object").and_then(Value::as_str) {
            runtime_opts.insert("object".into(), Value::String(obj_s.to_string()));
        }

        let lower_id = model_id.to_ascii_lowercase();
        let vision = sup.map(|s| s.supports_image_input).unwrap_or_else(|| {
            lower_id.contains("vision")
                || lower_id.contains("vl")
                || lower_id.contains("multimodal")
                || lower_id.contains("omni")
                || (provider == ProviderName::Openai
                    && (lower_id.starts_with("gpt-5")
                        || lower_id.starts_with("gpt-6")
                        || lower_id.starts_with("gpt-4o")))
        });

        models.push(CachedModelDiscoveryModel {
            id: model_id.to_string(),
            model: None,
            display_name: rec
                .get("display_name")
                .or_else(|| rec.get("displayName"))
                .or_else(|| rec.get("name"))
                .and_then(Value::as_str)
                .filter(|d| *d != model_id)
                .map(ToOwned::to_owned)
                .or_else(|| sup.map(|s| s.display_name.clone()))
                .unwrap_or_else(|| humanize_model_id(model_id)),
            description: rec
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| models_dev_description(provider, model_id)),
            knowledge_cutoff: sup.map(|s| s.knowledge_cutoff.clone()),
            supports_image_input: Some(vision),
            is_default: (static_default_id.as_deref() == Some(model_id)).then_some(true),
            reasoning,
            runtime_options: Some(runtime_opts),
            runtime_overrides: None,
        });
    }

    Ok(ModelDiscoveryResult {
        provider,
        source: ModelDiscoverySource::Api,
        models,
        updated_at: None,
        expires_at: None,
        message: None,
    })
}

async fn discover_lmstudio_models_read_only(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
    timeout: Duration,
) -> Result<ModelDiscoveryResult, String> {
    let mut lm_opts = resolve_lmstudio_options(&HashMap::new(), None, api_key);
    let normalized = crate::chat_completions::normalize_lmstudio_base_url(Some(base_url));
    validate_provider_endpoint_url(&normalized)?;
    lm_opts.inference_base_url = format!("{normalized}/v1");
    lm_opts.api_base_url = format!("{normalized}/api/v1");
    lm_opts.base_url = normalized.clone();

    let v1_url = format!("{}/models", lm_opts.inference_base_url);
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    if let Some(tok) = lm_opts.api_key.as_deref().filter(|s| !s.trim().is_empty())
        && let Ok(hv) = HeaderValue::from_str(&format!("Bearer {}", tok.trim()))
    {
        headers.insert(AUTHORIZATION, hv);
    }

    let v1_client = client_for_endpoint(&v1_url, client).map_err(|e| e.message)?;
    let v1_resp = v1_client
        .get(&v1_url)
        .headers(headers)
        .timeout(timeout.min(Duration::from_millis(2_500)))
        .send()
        .await
        .map_err(|e| format!("LM Studio server is unreachable at {normalized}: {e}"))?;

    if v1_resp.status() == StatusCode::NOT_FOUND {
        // Fallback for mock servers that only mount `/api/v1/models`
        let ctl = LmStudioControlClient::new(lm_opts);
        let native = ctl.list_native_models().await.map_err(|e| e.message)?;
        let default_key = native
            .iter()
            .find(|m| !m.loaded_instances.is_empty())
            .or_else(|| native.first())
            .map(|m| m.key.clone());
        let models = native
            .into_iter()
            .map(|m| CachedModelDiscoveryModel {
                id: m.key.clone(),
                model: None,
                display_name: m.display_name.unwrap_or_else(|| m.key.clone()),
                description: m.description,
                knowledge_cutoff: Some("Unknown".into()),
                supports_image_input: Some(m.vision.unwrap_or(false)),
                is_default: (default_key.as_deref() == Some(m.key.as_str())).then_some(true),
                reasoning: None,
                runtime_options: None,
                runtime_overrides: None,
            })
            .collect();
        return Ok(ModelDiscoveryResult {
            provider: ProviderName::Lmstudio,
            source: ModelDiscoverySource::LocalHttp,
            models,
            updated_at: None,
            expires_at: None,
            message: None,
        });
    }

    if !v1_resp.status().is_success() {
        return Err(format!(
            "LM Studio request failed at {v1_url} ({})",
            v1_resp.status().as_u16()
        ));
    }

    let payload = read_catalog_json(v1_resp).await?;
    let mut raw_ids = Vec::new();
    for rec in extract_records_from_payload(&payload) {
        let Some(id) = rec
            .get("id")
            .or_else(|| rec.get("key"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let rec_type = rec.get("type").and_then(Value::as_str).unwrap_or("");
        if rec_type.eq_ignore_ascii_case("embedding") || model_deny_regex().is_match(id) {
            continue;
        }
        raw_ids.push(id.to_string());
    }

    // Best-effort enrich with native `/api/v1/models` capabilities (vision + loaded instances).
    struct LmStudioNativeMeta {
        display_name: Option<String>,
        description: Option<String>,
        vision: Option<bool>,
        loaded: bool,
    }
    let native_meta: HashMap<String, LmStudioNativeMeta> = {
        let ctl = LmStudioControlClient::new(lm_opts);
        match ctl.list_native_models().await {
            Ok(native) => native
                .into_iter()
                .map(|m| {
                    let loaded = !m.loaded_instances.is_empty();
                    (
                        m.key,
                        LmStudioNativeMeta {
                            display_name: m.display_name,
                            description: m.description,
                            vision: m.vision,
                            loaded,
                        },
                    )
                })
                .collect(),
            Err(_) => HashMap::new(),
        }
    };

    let default_id = raw_ids
        .iter()
        .find(|id| native_meta.get(*id).is_some_and(|meta| meta.loaded))
        .or_else(|| raw_ids.first())
        .cloned();

    let models = raw_ids
        .into_iter()
        .map(|id| {
            let meta = native_meta.get(&id);
            let display_name = meta
                .and_then(|m| m.display_name.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| id.clone());
            let description = meta.and_then(|m| m.description.clone());
            let supports_image_input = meta.and_then(|m| m.vision).unwrap_or(false);
            CachedModelDiscoveryModel {
                id: id.clone(),
                model: None,
                display_name,
                description,
                knowledge_cutoff: Some("Unknown".into()),
                supports_image_input: Some(supports_image_input),
                is_default: (default_id.as_deref() == Some(id.as_str())).then_some(true),
                reasoning: None,
                runtime_options: Some(Map::from_iter([(
                    "source".into(),
                    Value::String("local-http".into()),
                )])),
                runtime_overrides: None,
            }
        })
        .collect();

    Ok(ModelDiscoveryResult {
        provider: ProviderName::Lmstudio,
        source: ModelDiscoverySource::LocalHttp,
        models,
        updated_at: None,
        expires_at: None,
        message: None,
    })
}

fn cache_to_discovery(cache: &ModelDiscoveryCacheFile) -> ModelDiscoveryResult {
    ModelDiscoveryResult {
        provider: cache.provider,
        source: cache.source,
        models: cache.models.clone(),
        updated_at: Some(cache.updated_at.clone()),
        expires_at: cache.expires_at.clone(),
        message: None,
    }
}

fn catalog_entry_from_discovery(
    supported: &[SupportedModel],
    provider: ProviderName,
    discovery: &ModelDiscoveryResult,
    state: Option<String>,
    message: Option<String>,
    paths: Option<&AiCoworkerPaths>,
    google_base_url: Option<&str>,
) -> ProviderCatalogEntry {
    let supported_by_id: HashMap<String, SupportedModel> = supported
        .iter()
        .cloned()
        .map(|m| (m.id.clone(), m))
        .collect();
    let static_default = supported
        .iter()
        .find(|m| m.is_default)
        .map(|m| m.id.clone());

    let mut seen = HashSet::new();
    let mut models = Vec::new();
    let mut discovered_default: Option<String> = None;

    for dm in &discovery.models {
        let sup = dm
            .model
            .as_deref()
            .and_then(|mid| supported_by_id.get(mid))
            .or_else(|| supported_by_id.get(&dm.id));
        let resolved_id = sup
            .map(|s| s.id.clone())
            .or_else(|| dm.model.clone())
            .unwrap_or_else(|| dm.id.clone());
        if provider == ProviderName::Google
            && sup.is_none()
            && is_excluded_google_model(&resolved_id)
        {
            continue;
        }
        if dm.is_default == Some(true) && discovered_default.is_none() {
            discovered_default = Some(resolved_id.clone());
        }
        if !seen.insert(resolved_id.clone()) {
            continue;
        }
        let mut runtime_options = dm.runtime_options.clone();
        let reasoning = if provider == ProviderName::Google {
            // Always recompute Google reasoning from the single source of truth so stale
            // discovery caches containing `"dynamic"` or missing `xhigh` never leak through.
            let api_hint = google_api_hint_from_runtime_options(runtime_options.as_ref());
            let resolved = resolve_google_model_reasoning(
                paths,
                google_base_url,
                &resolved_id,
                api_hint.as_ref(),
            );
            apply_google_reasoning_metadata(&mut runtime_options, &resolved, api_hint.as_ref());
            stamp_google_built_in_reasoning(
                &mut runtime_options,
                &resolved_id,
                &resolved.reasoning,
            );
            resolved.reasoning
        } else {
            dm.reasoning
                .as_ref()
                .and_then(|r| {
                    let avail = r.available_efforts.clone().unwrap_or_default();
                    let def = r
                        .default_effort
                        .clone()
                        .or_else(|| avail.first().cloned())?;
                    let mut next = avail;
                    if !next.contains(&def) {
                        next.insert(0, def.clone());
                    }
                    Some(ProviderCatalogReasoning {
                        default_effort: def,
                        available_efforts: next,
                    })
                })
                .or_else(|| {
                    sup.and_then(|s| static_reasoning_for_supported(s, paths, google_base_url))
                })
        };

        let raw_display_name = if dm.display_name.trim().is_empty() {
            sup.map(|s| s.display_name.clone())
                .unwrap_or_else(|| resolved_id.clone())
        } else {
            dm.display_name.clone()
        };
        let display_name = if provider == ProviderName::Google {
            normalize_google_display_name(&raw_display_name)
        } else {
            raw_display_name
        };

        models.push(ProviderCatalogModelEntry {
            id: resolved_id.clone(),
            model: dm.model.clone().filter(|m| m != &resolved_id),
            display_name,
            description: dm.description.clone(),
            knowledge_cutoff: sup
                .map(|s| s.knowledge_cutoff.clone())
                .or_else(|| dm.knowledge_cutoff.clone())
                .unwrap_or_else(|| "Unknown".into()),
            supports_image_input: if provider == ProviderName::AntigravityAcp {
                dm.supports_image_input
                    .or_else(|| sup.map(|s| s.supports_image_input))
                    .unwrap_or(false)
            } else {
                sup.map(|s| s.supports_image_input)
                    .or(dm.supports_image_input)
                    .unwrap_or(false)
            },
            reasoning,
            runtime_options,
            runtime_overrides: dm.runtime_overrides.clone(),
            enabled: None,
        });
    }

    if provider == ProviderName::Google {
        models.sort_by(|a, b| {
            compare_google_models(
                (&a.id, &a.display_name, a.description.as_deref()),
                (&b.id, &b.display_name, b.description.as_deref()),
                &supported_by_id,
            )
        });
    } else if !matches!(
        provider,
        ProviderName::Bedrock | ProviderName::CodexCli | ProviderName::AntigravityAcp
    ) {
        let default_id = discovered_default.as_deref().or(static_default.as_deref());
        models.sort_by(|a, b| {
            let a_is_default = default_id == Some(a.id.as_str());
            let b_is_default = default_id == Some(b.id.as_str());
            (!a_is_default)
                .cmp(&!b_is_default)
                .then_with(|| locale_compare_ids(&a.display_name, &b.display_name))
                .then_with(|| locale_compare_ids(&a.id, &b.id))
        });
    }

    let default_model = discovered_default
        .or_else(|| static_default.filter(|sd| models.iter().any(|m| &m.id == sd)))
        .or_else(|| models.first().map(|m| m.id.clone()))
        .unwrap_or_default();

    ProviderCatalogEntry {
        id: provider,
        name: provider_display_label(provider).to_string(),
        models,
        default_model,
        state,
        message,
    }
}

fn is_curated_open_model_default(model_id: &str) -> bool {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        vec![
            Regex::new(r"^nemotron-3-ultra(?:$|[-.])").unwrap(),
            Regex::new(r"^minimax-m3(?:$|[-.])").unwrap(),
            Regex::new(r"^glm-5\.2(?:$|[-.])").unwrap(),
            Regex::new(r"^kimi-k2[.p]6(?:$|[-.])").unwrap(),
            Regex::new(r"^deepseek-v4-pro(?:$|[-.])").unwrap(),
            Regex::new(r"^deepseek-v4-flash(?:$|[-.])").unwrap(),
        ]
    });
    let lower = model_id.trim().to_ascii_lowercase();
    let last_segment = lower.rsplit('/').next().unwrap_or(&lower);
    patterns.iter().any(|re| re.is_match(last_segment))
}

/// OpenAI-compatible aggregators with API discovery: their catalogs are curated to the
/// bundled registry plus the curated open-model defaults.
fn is_curated_aggregator(provider: ProviderName) -> bool {
    let spec = provider.spec();
    spec.transport == ProviderWireProtocol::ChatCompletions
        && spec.discovery == ProviderDiscoveryMode::Api
}

fn merge_custom_models_and_preferences(
    supported: &[SupportedModel],
    mut entry: ProviderCatalogEntry,
    custom_models: Option<&Vec<CustomModelEntry>>,
    preferences: Option<&Vec<ModelPreferenceEntry>>,
    paths: Option<&AiCoworkerPaths>,
    google_base_url: Option<&str>,
) -> ProviderCatalogEntry {
    let provider = entry.id;
    // Curated overlays and their models.dev successors are enabled by default; other
    // models.dev-only models are listed (when discovered) but start disabled.
    let supported_ids: HashSet<String> = cowork_config::default_enabled_model_ids(supported);
    let static_default_id = supported
        .iter()
        .find(|m| m.is_default)
        .or_else(|| supported.first())
        .map(|m| m.id.clone())
        .unwrap_or_default();

    // 1. Merge custom models
    let mut custom_ids = HashSet::new();
    if provider.supports_custom_model_ids()
        && let Some(custom_list) = custom_models.filter(|l| !l.is_empty())
    {
        for cm in custom_list {
            custom_ids.insert(cm.id.clone());
        }
        let existing_ids: HashSet<String> = entry.models.iter().map(|m| m.id.clone()).collect();
        for model in &mut entry.models {
            if custom_ids.contains(&model.id) {
                let mut ro = model.runtime_options.clone().unwrap_or_default();
                ro.insert("source".into(), Value::String("custom".into()));
                model.runtime_options = Some(ro);
            }
        }
        for cm in custom_list {
            if existing_ids.contains(&cm.id) {
                continue;
            }
            let mut runtime_options = Some(Map::from_iter([(
                "source".into(),
                Value::String("custom".into()),
            )]));
            let reasoning = if matches!(provider, ProviderName::Openai)
                && is_openai_reasoning_id(&cm.id)
            {
                Some(ProviderCatalogReasoning {
                    default_effort: "high".into(),
                    available_efforts: vec![
                        "none".into(),
                        "minimal".into(),
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "xhigh".into(),
                    ],
                })
            } else if matches!(provider, ProviderName::Anthropic | ProviderName::Bedrock) {
                claude_reasoning_for_model(provider, &cm.id)
            } else if provider == ProviderName::Google
                && cm.id.trim().to_ascii_lowercase().starts_with("gemini-")
            {
                let resolved = resolve_google_model_reasoning(paths, google_base_url, &cm.id, None);
                apply_google_reasoning_metadata(&mut runtime_options, &resolved, None);
                stamp_google_built_in_reasoning(&mut runtime_options, &cm.id, &resolved.reasoning);
                resolved.reasoning
            } else {
                None
            };
            entry.models.push(ProviderCatalogModelEntry {
                id: cm.id.clone(),
                model: None,
                display_name: cm.display_name.clone().unwrap_or_else(|| cm.id.clone()),
                description: Some("Custom model ID".into()),
                knowledge_cutoff: "Unknown".into(),
                supports_image_input: false,
                reasoning,
                runtime_options,
                runtime_overrides: None,
                enabled: None,
            });
        }
        if entry.default_model.is_empty()
            && let Some(first) = entry.models.first()
        {
            entry.default_model = first.id.clone();
        }
    }

    // 2. Apply model preferences (`enabled: false` only; omit when enabled; repair `defaultModel`)
    if !provider.supports_model_preferences() || entry.models.is_empty() {
        return entry;
    }

    let overrides: HashMap<String, bool> = preferences
        .map(|prefs| {
            prefs
                .iter()
                .filter_map(|p| p.enabled.map(|enabled| (p.id.clone(), enabled)))
                .collect()
        })
        .unwrap_or_default();

    let compaction_overrides: HashMap<String, ModelCompactionMode> =
        if provider.supports_model_compaction() {
            preferences
                .map(|prefs| {
                    prefs
                        .iter()
                        .filter_map(|p| p.compaction.map(|mode| (p.id.clone(), mode)))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
    for m in &mut entry.models {
        match compaction_overrides.get(&m.id).copied() {
            Some(ModelCompactionMode::Auto) => {
                let mut ro = m.runtime_options.take().unwrap_or_default();
                ro.insert(
                    MODEL_COMPACTION_RUNTIME_OPTION_KEY.to_string(),
                    Value::String(ModelCompactionMode::Auto.as_str().to_string()),
                );
                m.runtime_options = Some(ro);
            }
            Some(ModelCompactionMode::Disabled) | None => {
                if let Some(mut ro) = m.runtime_options.take() {
                    ro.remove(MODEL_COMPACTION_RUNTIME_OPTION_KEY);
                    if !ro.is_empty() {
                        m.runtime_options = Some(ro);
                    }
                }
            }
        }
    }

    let discovery_authoritative = matches!(
        provider,
        ProviderName::CodexCli | ProviderName::AntigravityAcp
    );
    let use_curated = is_curated_aggregator(provider)
        && entry
            .models
            .iter()
            .any(|m| is_curated_open_model_default(&m.id));

    let is_default_enabled = |model_id: &str| -> bool {
        discovery_authoritative
            || supported_ids.contains(model_id)
            || (use_curated && is_curated_open_model_default(model_id))
            || custom_ids.contains(model_id)
    };

    let fail_open = !entry.models.iter().any(|m| is_default_enabled(&m.id));
    if fail_open && overrides.is_empty() {
        return entry;
    }

    let mut enabled_by_id = HashMap::new();
    for m in &entry.models {
        let def_en = if fail_open {
            true
        } else {
            is_default_enabled(&m.id)
        };
        let eff = overrides.get(&m.id).copied().unwrap_or(def_en);
        enabled_by_id.insert(m.id.clone(), eff);
    }

    let any_enabled = enabled_by_id.values().any(|&v| v);
    for m in &mut entry.models {
        if enabled_by_id.get(&m.id) == Some(&false) {
            m.enabled = Some(false);
        } else {
            m.enabled = None;
        }
    }

    if !entry.default_model.is_empty()
        && any_enabled
        && enabled_by_id.get(&entry.default_model) == Some(&false)
    {
        if enabled_by_id.get(&static_default_id) == Some(&true) {
            entry.default_model = static_default_id;
        } else if let Some(preferred) = entry.models.iter().find(|m| {
            m.enabled != Some(false)
                && (provider != ProviderName::Google
                    || !is_google_eap_or_confidential_model(
                        &m.id,
                        &m.display_name,
                        m.description.as_deref(),
                    ))
        }) {
            entry.default_model = preferred.id.clone();
        } else if let Some(first_enabled) = entry.models.iter().find(|m| m.enabled != Some(false)) {
            entry.default_model = first_enabled.id.clone();
        }
    }

    entry
}

async fn client_logins(
    opts: &CatalogBuildOptions,
    paths: &AiCoworkerPaths,
    store: &ConnectionStore,
    workspace_roots: &[PathBuf],
    refresh: bool,
    only_provider: Option<ProviderName>,
) -> HashMap<ProviderName, crate::native_login::Client> {
    let check = |provider| async move {
        if only_provider.is_some_and(|target| target != provider) {
            return None;
        }
        if resolve_provider_api_key(provider, Some(store), &opts.env).is_some() {
            return None;
        }
        crate::native_login::detect(
            provider,
            &paths.root_dir,
            &opts.env,
            workspace_roots,
            refresh,
        )
        .await
        .map(|login| (provider, login))
    };
    let (codex, claude, agy) = tokio::join!(
        check(ProviderName::CodexCli),
        check(ProviderName::ClaudeSdk),
        check(ProviderName::AntigravityAcp)
    );
    [codex, claude, agy].into_iter().flatten().collect()
}

pub async fn build_provider_catalog(opts: &CatalogBuildOptions) -> ProviderCatalogPayload {
    build_provider_catalog_for_workspaces(opts, &default_workspace_roots(opts)).await
}

fn default_workspace_roots(opts: &CatalogBuildOptions) -> Vec<PathBuf> {
    std::env::current_dir()
        .ok()
        .into_iter()
        .chain(opts.env.get("AGENT_WORKING_DIR").map(PathBuf::from))
        .collect()
}

pub async fn build_provider_catalog_for_workspaces(
    opts: &CatalogBuildOptions,
    workspace_roots: &[PathBuf],
) -> ProviderCatalogPayload {
    build_provider_catalog_for_workspaces_scoped(opts, workspace_roots, None).await
}

pub async fn build_provider_catalog_for_workspaces_scoped(
    opts: &CatalogBuildOptions,
    workspace_roots: &[PathBuf],
    only_provider: Option<ProviderName>,
) -> ProviderCatalogPayload {
    let built_in_dir = opts.built_in_dir.as_path();
    let paths: AiCoworkerPaths = get_ai_coworker_paths(Some(&opts.homedir), &opts.env);
    let store = read_connection_store(&paths)
        .await
        .unwrap_or_else(|_| ConnectionStore::empty());
    let (logins, custom_store, prefs_store) = tokio::join!(
        client_logins(
            opts,
            &paths,
            &store,
            workspace_roots,
            opts.refresh,
            only_provider
        ),
        async {
            read_custom_model_store(&paths)
                .await
                .unwrap_or_else(|_| cowork_config::CustomModelStore::empty())
        },
        async {
            read_model_preferences_store(&paths)
                .await
                .unwrap_or_else(|_| cowork_config::ModelPreferencesStore::empty())
        },
    );

    let client = build_http_client().expect("rustls HTTP client");
    let timeout = Duration::from_millis(
        opts.discovery_timeout_ms
            .unwrap_or(DEFAULT_DISCOVERY_TIMEOUT_MS),
    );
    let google_base_url = opts
        .base_url_overrides
        .get(&ProviderName::Google)
        .map(String::as_str);

    let paths = &paths;
    let store = &store;
    let logins = &logins;
    let custom_store = &custom_store;
    let prefs_store = &prefs_store;
    let client = &client;

    let provider_results = join_all(ProviderName::ALL.into_iter().map(|provider| async move {
        let builtin_models = load_builtin_models_for(built_in_dir, provider);
        let (raw_entry, is_connected) = if only_provider.is_some_and(|target| target != provider) {
            let has_saved = store.services.get(&provider).is_some_and(|e| {
                matches!(e.mode, ConnectionMode::ApiKey | ConnectionMode::Oauth)
            });
            match provider {
                ProviderName::Lmstudio => {
                    let lm_opts = lmstudio_catalog_endpoint(opts, store);
                    let cached =
                        read_model_discovery_cache(paths, provider, Some(&lm_opts.cache_scope()))
                            .await;
                    let entry = match cached {
                        Some(c) => catalog_entry_from_discovery(
                            &builtin_models,
                            provider,
                            &cache_to_discovery(&c),
                            None,
                            None,
                            Some(paths),
                            google_base_url,
                        ),
                        None => static_catalog_entry(
                            provider,
                            &builtin_models,
                            Some(paths),
                            google_base_url,
                        ),
                    };
                    let is_conn = lm_opts.api_key.is_some() || !entry.models.is_empty();
                    (entry, is_conn)
                }
                ProviderName::Bedrock => (
                    static_catalog_entry(provider, &builtin_models, Some(paths), google_base_url),
                    has_saved,
                ),
                ProviderName::CodexCli => {
                    let cached = read_model_discovery_cache(paths, provider, None).await;
                    let entry = match cached {
                        Some(c) => catalog_entry_from_discovery(
                            &builtin_models,
                            provider,
                            &cache_to_discovery(&c),
                            None,
                            None,
                            Some(paths),
                            google_base_url,
                        ),
                        None => static_catalog_entry(
                            provider,
                            &builtin_models,
                            Some(paths),
                            google_base_url,
                        ),
                    };
                    let is_conn = paths.codex_auth_dir.join("auth.json").is_file()
                        || has_saved
                        || crate::native_login::cached(provider, &paths.root_dir, &opts.env);
                    (entry, is_conn)
                }
                ProviderName::AntigravityAcp => {
                    let api_key = resolve_provider_api_key(provider, Some(store), &opts.env);
                    let adc = api_key.is_none() && antigravity_adc_requested(&opts.env);
                    let cached = read_model_discovery_cache(paths, provider, None).await;
                    let entry = match cached {
                        Some(c) => catalog_entry_from_discovery(
                            &builtin_models,
                            provider,
                            &cache_to_discovery(&c),
                            None,
                            None,
                            Some(paths),
                            google_base_url,
                        ),
                        None => static_catalog_entry(
                            provider,
                            &builtin_models,
                            Some(paths),
                            google_base_url,
                        ),
                    };
                    let is_conn = api_key.is_some()
                        || adc
                        || has_saved
                        || crate::native_login::cached(provider, &paths.root_dir, &opts.env);
                    (entry, is_conn)
                }
                _ => {
                    let cached = read_model_discovery_cache(paths, provider, None).await;
                    let entry = match cached {
                        Some(c) => catalog_entry_from_discovery(
                            &builtin_models,
                            provider,
                            &cache_to_discovery(&c),
                            None,
                            None,
                            Some(paths),
                            google_base_url,
                        ),
                        None => static_catalog_entry(
                            provider,
                            &builtin_models,
                            Some(paths),
                            google_base_url,
                        ),
                    };
                    let is_conn = has_configured_credentials(provider, store, &opts.env)
                        || (provider == ProviderName::ClaudeSdk
                            && crate::native_login::cached(provider, &paths.root_dir, &opts.env));
                    (entry, is_conn)
                }
            }
        } else {
            match provider {
            ProviderName::Lmstudio => {
                let lm_opts = lmstudio_catalog_endpoint(opts, store);
                let scope = lm_opts.cache_scope();
                let cached = read_model_discovery_cache(paths, provider, Some(&scope)).await;
                match discover_lmstudio_models_read_only(
                    client,
                    &lm_opts.base_url,
                    lm_opts.api_key.as_deref(),
                    timeout,
                )
                .await
                {
                    Ok(disc) => {
                        let _ = write_model_discovery_cache(
                            paths,
                            provider,
                            disc.clone(),
                            Some(&scope),
                            Some(0),
                        )
                        .await;
                        let st = if disc.models.is_empty() {
                            "empty"
                        } else {
                            "ready"
                        };
                        let msg = disc.models.is_empty().then(|| {
                            format!(
                                "LM Studio server at {} is reachable, but no LLMs are available.",
                                lm_opts.base_url
                            )
                        });
                        (
                            catalog_entry_from_discovery(
                                &builtin_models,
                                provider,
                                &disc,
                                Some(st.into()),
                                msg,
                                Some(paths),
                                google_base_url,
                            ),
                            true,
                        )
                    }
                    Err(err_msg) => {
                        if let Some(c) = cached {
                            let disc = cache_to_discovery(&c);
                            (
                                catalog_entry_from_discovery(
                                    &builtin_models,
                                    provider,
                                    &disc,
                                    Some("unreachable".into()),
                                    Some(format!(
                                        "LM Studio model discovery failed: {err_msg} Using cached model catalog from {}.",
                                        c.updated_at
                                    )),
                                    Some(paths),
                                    google_base_url,
                                ),
                                false,
                            )
                        } else {
                            (
                                ProviderCatalogEntry {
                                    id: provider,
                                    name: provider_display_label(provider).into(),
                                    models: Vec::new(),
                                    default_model: String::new(),
                                    state: Some("unreachable".into()),
                                    message: Some(err_msg),
                                },
                                false,
                            )
                        }
                    }
                }
            }
            ProviderName::Bedrock => {
                let auth_opt = {
                    let homedir = opts.homedir.clone();
                    let env = opts.env.clone();
                    let store_c = (*store).clone();
                    tokio::task::spawn_blocking(move || {
                        resolve_bedrock_auth_config(&homedir, &env, Some(&store_c))
                    })
                    .await
                    .ok()
                    .flatten()
                };
                let is_conn = auth_opt.is_some();
                if let Some(auth) = auth_opt {
                    let scope = compute_bedrock_auth_fingerprint(&auth);
                    let cached = read_model_discovery_cache(paths, provider, Some(&scope)).await;
                    if let Some(c) = cached.as_ref()
                        && !opts.refresh
                        && is_model_discovery_cache_fresh(Some(c), None)
                    {
                        let disc = cache_to_discovery(c);
                        (
                            catalog_entry_from_discovery(
                                &builtin_models,
                                provider,
                                &disc,
                                Some("ready".into()),
                                None,
                                Some(paths),
                                google_base_url,
                            ),
                            true,
                        )
                    } else if opts.refresh {
                        let base_ov = opts
                            .base_url_overrides
                            .get(&ProviderName::Bedrock)
                            .map(String::as_str)
                            .filter(|u| !u.to_ascii_lowercase().contains("bedrock-runtime."));
                        let bedrock_res = match resolve_bedrock_discovery_client(client, base_ov) {
                            Ok(bedrock_client) => {
                                discover_bedrock_models(&bedrock_client, &auth, base_ov).await
                            }
                            Err(msg) => {
                                Err(cowork_inference::ProviderTransportError::protocol(msg))
                            }
                        };
                        match bedrock_res {
                            Ok(models) => {
                                let disc = ModelDiscoveryResult {
                                    provider,
                                    source: ModelDiscoverySource::Api,
                                    models,
                                    updated_at: None,
                                    expires_at: None,
                                    message: None,
                                };
                                let written = write_model_discovery_cache(
                                    paths,
                                    provider,
                                    disc.clone(),
                                    Some(&scope),
                                    None,
                                )
                                .await
                                .ok();
                                let final_disc =
                                    written.as_ref().map(cache_to_discovery).unwrap_or(disc);
                                let st = if final_disc.models.is_empty() {
                                    "empty"
                                } else {
                                    "ready"
                                };
                                (
                                    catalog_entry_from_discovery(
                                        &builtin_models,
                                        provider,
                                        &final_disc,
                                        Some(st.into()),
                                        None,
                                        Some(paths),
                                        google_base_url,
                                    ),
                                    true,
                                )
                            }
                            Err(err) => {
                                if let Some(c) = cached {
                                    let disc = cache_to_discovery(&c);
                                    (
                                        catalog_entry_from_discovery(
                                            &builtin_models,
                                            provider,
                                            &disc,
                                            Some("unreachable".into()),
                                            Some(format!(
                                                "Amazon Bedrock model discovery failed: {} Using cached model catalog from {}.",
                                                err.message, c.updated_at
                                            )),
                                            Some(paths),
                                            google_base_url,
                                        ),
                                        true,
                                    )
                                } else {
                                    let mut fallback = static_catalog_entry(
                                        provider,
                                        &builtin_models,
                                        Some(paths),
                                        google_base_url,
                                    );
                                    fallback.state = Some("unreachable".into());
                                    fallback.message = Some(format!(
                                        "Bedrock model discovery failed: {}",
                                        err.message
                                    ));
                                    (fallback, true)
                                }
                            }
                        }
                    } else if let Some(c) = cached {
                        let disc = cache_to_discovery(&c);
                        (
                            catalog_entry_from_discovery(
                                &builtin_models,
                                provider,
                                &disc,
                                Some("ready".into()),
                                None,
                                Some(paths),
                                google_base_url,
                            ),
                            true,
                        )
                    } else {
                        let mut static_e = static_catalog_entry(
                            provider,
                            &builtin_models,
                            Some(paths),
                            google_base_url,
                        );
                        static_e.state = Some("ready".into());
                        (static_e, true)
                    }
                } else {
                    (
                        static_catalog_entry(
                            provider,
                            &builtin_models,
                            Some(paths),
                            google_base_url,
                        ),
                        is_conn,
                    )
                }
            }
            ProviderName::CodexCli => {
                let has_auth_file = paths.codex_auth_dir.join("auth.json").is_file();
                let has_saved = store.services.get(&provider).is_some_and(|e| {
                    matches!(e.mode, ConnectionMode::ApiKey | ConnectionMode::Oauth)
                });
                let login = logins.get(&provider);
                let is_conn = has_auth_file || has_saved || login.is_some();
                let has_codex_override = env_non_empty(&opts.env, "COWORK_CODEX_APP_SERVER_BIN")
                    .or_else(|| env_non_empty(&opts.env, "COWORK_CODEX_APP_SERVER_COMMAND"))
                    .is_some();
                let cached = read_model_discovery_cache(paths, provider, None).await;
                let cached_fresh = is_model_discovery_cache_fresh(cached.as_ref(), None);
                let should_use_live = cached.is_some()
                    || (is_conn && opts.refresh)
                    || (has_codex_override && opts.refresh);

                let entry = if !should_use_live {
                    static_catalog_entry(provider, &builtin_models, Some(paths), google_base_url)
                } else if !is_conn && !has_codex_override {
                    let c = cached.expect("checked cached.is_some()");
                    let disc = cache_to_discovery(&c);
                    let stale = !cached_fresh || opts.refresh;
                    catalog_entry_from_discovery(
                        &builtin_models,
                        provider,
                        &disc,
                        Some(if stale { "unreachable" } else { "ready" }.into()),
                        stale.then(|| {
                            format!(
                                "Codex account unavailable. Using cached model catalog from {}.",
                                c.updated_at
                            )
                        }),
                        Some(paths),
                        google_base_url,
                    )
                } else if let Some(c) = cached.as_ref()
                    && !opts.refresh
                    && cached_fresh
                {
                    let disc = cache_to_discovery(c);
                    catalog_entry_from_discovery(
                        &builtin_models,
                        provider,
                        &disc,
                        Some(
                            if disc.models.is_empty() {
                                "empty"
                            } else {
                                "ready"
                            }
                            .into(),
                        ),
                        None,
                        Some(paths),
                        google_base_url,
                    )
                } else {
                    let spawn_cwd = opts
                        .env
                        .get("AGENT_WORKING_DIR")
                        .map(PathBuf::from)
                        .filter(|p| p.is_dir())
                        .unwrap_or_else(|| opts.homedir.clone());
                    let resolved_cmd = match login {
                        Some(client) => Ok((
                            client.command.clone(),
                            client.args.clone(),
                            client.spawn_env(&opts.env),
                        )),
                        None => {
                            let root = paths.root_dir.clone();
                            let env = opts.env.clone();
                            let roots = workspace_roots.to_vec();
                            match tokio::task::spawn_blocking(move || {
                                resolve_codex_app_server_status(&root, &env, &roots)
                            })
                            .await
                            {
                                Ok(status) if status.available => Ok((
                                    status.command.unwrap_or_default(),
                                    status.args.unwrap_or_default(),
                                    crate::codex_app_server::build_codex_spawn_env(
                                        &paths.root_dir,
                                        &opts.env,
                                    ),
                                )),
                                Ok(status) => Err(status.message),
                                Err(err) => Err(format!("Codex CLI status probe failed: {err}")),
                            }
                        }
                    };
                    let live_res: Result<ModelDiscoveryResult, String> = match resolved_cmd {
                        Err(msg) => Err(msg),
                        Ok((cmd, args, spawn_env)) => match CodexAppServerClient::spawn_with_env(
                            &cmd,
                            &args,
                            &spawn_cwd,
                            spawn_env,
                            None,
                            Some(Vec::new()),
                        )
                        .await
                        {
                            Ok(codex_client) => {
                                let res = list_codex_models(&codex_client, timeout).await;
                                codex_client.close().await;
                                res.map(|models| ModelDiscoveryResult {
                                    provider,
                                    source: ModelDiscoverySource::AppServer,
                                    models,
                                    updated_at: None,
                                    expires_at: None,
                                    message: None,
                                })
                                .map_err(|e| e.message)
                            }
                            Err(e) => Err(e.message),
                        },
                    };

                    match live_res {
                        Ok(disc) => {
                            if disc.models.is_empty()
                                && let Some(c) = cached.as_ref()
                                && c.source != ModelDiscoverySource::Static
                            {
                                let c_disc = cache_to_discovery(c);
                                catalog_entry_from_discovery(
                                    &builtin_models,
                                    provider,
                                    &c_disc,
                                    Some("unreachable".into()),
                                    Some(format!(
                                        "Codex model discovery returned no usable models. Using cached model catalog from {}.",
                                        c.updated_at
                                    )),
                                    Some(paths),
                                    google_base_url,
                                )
                            } else {
                                let written = write_model_discovery_cache(
                                    paths,
                                    provider,
                                    disc.clone(),
                                    None,
                                    None,
                                )
                                .await
                                .ok();
                                let final_disc =
                                    written.as_ref().map(cache_to_discovery).unwrap_or(disc);
                                let st = if final_disc.models.is_empty() {
                                    "empty"
                                } else {
                                    "ready"
                                };
                                catalog_entry_from_discovery(
                                    &builtin_models,
                                    provider,
                                    &final_disc,
                                    Some(st.into()),
                                    None,
                                    Some(paths),
                                    google_base_url,
                                )
                            }
                        }
                        Err(err_msg) => {
                            if let Some(c) = cached {
                                let c_disc = cache_to_discovery(&c);
                                catalog_entry_from_discovery(
                                    &builtin_models,
                                    provider,
                                    &c_disc,
                                    Some("unreachable".into()),
                                    Some(format!(
                                        "Codex model discovery failed: {err_msg} Using cached model catalog from {}.",
                                        c.updated_at
                                    )),
                                    Some(paths),
                                    google_base_url,
                                )
                            } else {
                                let mut se = static_catalog_entry(
                                    provider,
                                    &builtin_models,
                                    Some(paths),
                                    google_base_url,
                                );
                                se.state = Some("unreachable".into());
                                se.message =
                                    Some(format!("Codex model discovery failed: {err_msg}"));
                                se
                            }
                        }
                    }
                };
                (entry, is_conn)
            }
            ProviderName::AntigravityAcp => {
                let api_key = resolve_provider_api_key(provider, Some(store), &opts.env);
                let adc = api_key.is_none() && antigravity_adc_requested(&opts.env);
                let login = logins.get(&provider);
                let has_saved = store.services.get(&provider).is_some_and(|e| {
                    matches!(e.mode, ConnectionMode::ApiKey | ConnectionMode::Oauth)
                });
                let is_conn = api_key.is_some() || adc || login.is_some() || has_saved;
                let has_override = antigravity_acp_override_configured(&opts.env);
                let cached = read_model_discovery_cache(paths, provider, None).await;
                let cached_fresh = is_model_discovery_cache_fresh(cached.as_ref(), None);
                let should_use_live =
                    cached.is_some() || (is_conn && opts.refresh) || (has_override && opts.refresh);

                let entry = if !should_use_live {
                    static_catalog_entry(provider, &builtin_models, Some(paths), google_base_url)
                } else if !is_conn && !has_override {
                    let c = cached.expect("checked cached.is_some()");
                    let disc = cache_to_discovery(&c);
                    let stale = !cached_fresh || opts.refresh;
                    catalog_entry_from_discovery(
                        &builtin_models,
                        provider,
                        &disc,
                        Some(if stale { "unreachable" } else { "ready" }.into()),
                        stale.then(|| {
                            format!(
                                "Antigravity ACP credentials unavailable. Using cached model catalog from {}.",
                                c.updated_at
                            )
                        }),
                        Some(paths),
                        google_base_url,
                    )
                } else if let Some(c) = cached.as_ref()
                    && !opts.refresh
                    && cached_fresh
                {
                    let disc = cache_to_discovery(c);
                    catalog_entry_from_discovery(
                        &builtin_models,
                        provider,
                        &disc,
                        Some(
                            if disc.models.is_empty() {
                                "empty"
                            } else {
                                "ready"
                            }
                            .into(),
                        ),
                        None,
                        Some(paths),
                        google_base_url,
                    )
                } else {
                    let resolved_cmd: Result<(String, Vec<String>), String> = match login {
                        Some(client) => Ok((client.command.clone(), client.args.clone())),
                        None => {
                            let root = paths.root_dir.clone();
                            let env = opts.env.clone();
                            let roots = workspace_roots.to_vec();
                            match tokio::task::spawn_blocking(move || {
                                resolve_antigravity_acp_status(&root, &env, &roots)
                            })
                            .await
                            {
                                Ok(status) if status.available => Ok((
                                    status.command.unwrap_or_default(),
                                    status.args.unwrap_or_default(),
                                )),
                                Ok(status) => Err(status.message),
                                Err(err) => Err(format!(
                                    "Antigravity ACP runtime status probe failed: {err}"
                                )),
                            }
                        }
                    };
                    let live_res: Result<ModelDiscoveryResult, String> = match resolved_cmd {
                        Ok((cmd, args)) => {
                            // Use a non-project directory so discovery never indexes a workspace.
                            let spawn_cwd = if paths.root_dir.is_dir() {
                                paths.root_dir.clone()
                            } else if opts.homedir.is_dir() {
                                opts.homedir.clone()
                            } else {
                                std::env::temp_dir()
                            };
                            let base_ov =
                                opts.base_url_overrides.get(&provider).map(String::as_str);
                            list_antigravity_acp_models(
                                &paths.root_dir,
                                &cmd,
                                &args,
                                &spawn_cwd,
                                &opts.env,
                                api_key.as_deref(),
                                base_ov,
                                timeout,
                            )
                            .await
                            .map(|models| ModelDiscoveryResult {
                                provider,
                                source: ModelDiscoverySource::AppServer,
                                models,
                                updated_at: None,
                                expires_at: None,
                                message: None,
                            })
                        }
                        Err(err) => Err(err),
                    };

                    match live_res {
                        Ok(disc) => {
                            if disc.models.is_empty()
                                && let Some(c) = cached.as_ref()
                                && c.source != ModelDiscoverySource::Static
                            {
                                let c_disc = cache_to_discovery(c);
                                catalog_entry_from_discovery(
                                    &builtin_models,
                                    provider,
                                    &c_disc,
                                    Some("unreachable".into()),
                                    Some(format!(
                                        "Antigravity ACP model discovery returned no usable models. Using cached model catalog from {}.",
                                        c.updated_at
                                    )),
                                    Some(paths),
                                    google_base_url,
                                )
                            } else if disc.models.is_empty() {
                                let mut se = static_catalog_entry(
                                    provider,
                                    &builtin_models,
                                    Some(paths),
                                    google_base_url,
                                );
                                se.state = Some("unreachable".into());
                                se.message = Some(
                                    "Antigravity ACP model discovery returned no usable models. Showing bundled model catalog."
                                        .into(),
                                );
                                se
                            } else {
                                let written = write_model_discovery_cache(
                                    paths,
                                    provider,
                                    disc.clone(),
                                    None,
                                    None,
                                )
                                .await
                                .ok();
                                let final_disc =
                                    written.as_ref().map(cache_to_discovery).unwrap_or(disc);
                                catalog_entry_from_discovery(
                                    &builtin_models,
                                    provider,
                                    &final_disc,
                                    Some("ready".into()),
                                    None,
                                    Some(paths),
                                    google_base_url,
                                )
                            }
                        }
                        Err(err_msg) => {
                            if let Some(c) = cached {
                                let c_disc = cache_to_discovery(&c);
                                catalog_entry_from_discovery(
                                    &builtin_models,
                                    provider,
                                    &c_disc,
                                    Some("unreachable".into()),
                                    Some(format!(
                                        "Antigravity ACP model discovery failed: {err_msg} Using cached model catalog from {}.",
                                        c.updated_at
                                    )),
                                    Some(paths),
                                    google_base_url,
                                )
                            } else {
                                let mut se = static_catalog_entry(
                                    provider,
                                    &builtin_models,
                                    Some(paths),
                                    google_base_url,
                                );
                                se.state = Some("unreachable".into());
                                se.message = Some(format!(
                                    "Antigravity ACP model discovery failed: {err_msg}"
                                ));
                                se
                            }
                        }
                    }
                };
                (entry, is_conn)
            }
            _ => {
                let api_key = resolve_provider_api_key(provider, Some(store), &opts.env);
                let has_creds = api_key.is_some()
                    || logins.contains_key(&provider)
                    || store.services.get(&provider).is_some_and(|e| {
                        matches!(e.mode, ConnectionMode::ApiKey | ConnectionMode::Oauth)
                    });
                let cached = read_model_discovery_cache(paths, provider, None).await;
                let cached_fresh = is_model_discovery_cache_fresh(cached.as_ref(), None);
                let is_public =
                    ProviderQuirks::for_provider(provider).is_some_and(|q| q.is_public_catalog);
                let should_use_live = cached.is_some()
                    || (api_key.is_some() && opts.refresh)
                    || (is_public && opts.refresh);

                let entry = if !should_use_live {
                    static_catalog_entry(provider, &builtin_models, Some(paths), google_base_url)
                } else if api_key.is_none() && !is_public {
                    let c = cached.expect("checked cached.is_some()");
                    let disc = cache_to_discovery(&c);
                    let stale = !cached_fresh || opts.refresh;
                    catalog_entry_from_discovery(
                        &builtin_models,
                        provider,
                        &disc,
                        Some(if stale { "unreachable" } else { "ready" }.into()),
                        stale.then(|| {
                            format!(
                                "{} API key unavailable. Using cached model catalog from {}.",
                                provider_display_label(provider),
                                c.updated_at
                            )
                        }),
                        Some(paths),
                        google_base_url,
                    )
                } else if let Some(c) = cached.as_ref()
                    && !opts.refresh
                    && cached_fresh
                {
                    let disc = cache_to_discovery(c);
                    catalog_entry_from_discovery(
                        &builtin_models,
                        provider,
                        &disc,
                        Some(
                            if disc.models.is_empty() {
                                "empty"
                            } else {
                                "ready"
                            }
                            .into(),
                        ),
                        None,
                        Some(paths),
                        google_base_url,
                    )
                } else {
                    let base_ov = opts.base_url_overrides.get(&provider).map(String::as_str);
                    match discover_api_models_http(
                        client,
                        &builtin_models,
                        provider,
                        api_key.as_deref(),
                        base_ov,
                        timeout,
                        Some(paths),
                    )
                    .await
                    {
                        Ok(disc) => {
                            if disc.models.is_empty()
                                && let Some(c) = cached.as_ref()
                                && c.source != ModelDiscoverySource::Static
                            {
                                let c_disc = cache_to_discovery(c);
                                catalog_entry_from_discovery(
                                    &builtin_models,
                                    provider,
                                    &c_disc,
                                    Some("unreachable".into()),
                                    Some(format!(
                                        "{} model discovery returned no usable models. Using cached model catalog from {}.",
                                        provider_display_label(provider),
                                        c.updated_at
                                    )),
                                    Some(paths),
                                    google_base_url,
                                )
                            } else {
                                let written = write_model_discovery_cache(
                                    paths,
                                    provider,
                                    disc.clone(),
                                    None,
                                    None,
                                )
                                .await
                                .ok();
                                let final_disc =
                                    written.as_ref().map(cache_to_discovery).unwrap_or(disc);
                                let st = if final_disc.models.is_empty() {
                                    "empty"
                                } else {
                                    "ready"
                                };
                                let msg = final_disc.models.is_empty().then(|| {
                                    format!(
                                        "{} model discovery returned no usable generation models.",
                                        provider_display_label(provider)
                                    )
                                });
                                catalog_entry_from_discovery(
                                    &builtin_models,
                                    provider,
                                    &final_disc,
                                    Some(st.into()),
                                    msg,
                                    Some(paths),
                                    google_base_url,
                                )
                            }
                        }
                        Err(err_msg) => {
                            if let Some(c) = cached {
                                let c_disc = cache_to_discovery(&c);
                                catalog_entry_from_discovery(
                                    &builtin_models,
                                    provider,
                                    &c_disc,
                                    Some("unreachable".into()),
                                    Some(format!(
                                        "{} model discovery failed: {err_msg} Using cached model catalog from {}.",
                                        provider_display_label(provider),
                                        c.updated_at
                                    )),
                                    Some(paths),
                                    google_base_url,
                                )
                            } else {
                                let mut fallback = static_catalog_entry(
                                    provider,
                                    &builtin_models,
                                    Some(paths),
                                    google_base_url,
                                );
                                fallback.state = Some("unreachable".into());
                                fallback.message = Some(format!(
                                    "{} model discovery failed: {err_msg}. Showing bundled model catalog.",
                                    provider_display_label(provider)
                                ));
                                fallback
                            }
                        }
                    }
                };
                (entry, has_creds)
            }
        }
        };

        let finalized = merge_custom_models_and_preferences(
            &builtin_models,
            raw_entry,
            custom_store.providers.get(&provider),
            prefs_store.providers.get(&provider),
            Some(paths),
            google_base_url,
        );
        (provider, is_connected, finalized)
    }))
    .await;

    let mut all = Vec::with_capacity(ProviderName::ALL.len());
    let mut connected = Vec::new();
    for (provider, is_connected, finalized) in provider_results {
        if is_connected {
            connected.push(provider.as_str().to_string());
        }
        all.push(finalized);
    }

    let mut default_map = BTreeMap::new();
    for entry in &all {
        default_map.insert(entry.id.as_str().to_string(), entry.default_model.clone());
    }

    ProviderCatalogPayload {
        all,
        default: default_map,
        connected,
    }
}

/// Legacy `ProviderCatalogSnapshot` (`src/providers/connectionCatalog.ts`): prompt/model
/// candidates read from disk only, with `configured` (saved or ambient credentials) in place of
/// a live `connected` check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCatalogSnapshot {
    /// Always `"cache-only"`.
    pub source: String,
    pub all: Vec<ProviderCatalogEntry>,
    pub default: BTreeMap<String, String>,
    pub configured: Vec<ProviderName>,
}

/// Legacy `hasConfiguredCredentials`: a resolvable discovery API key, or a saved API-key /
/// OAuth connection.
fn has_configured_credentials(
    provider: ProviderName,
    store: &ConnectionStore,
    env: &HashMap<String, String>,
) -> bool {
    if is_api_discovery_provider(provider)
        && resolve_provider_api_key(provider, Some(store), env).is_some()
    {
        return true;
    }
    store
        .services
        .get(&provider)
        .is_some_and(|e| matches!(e.mode, ConnectionMode::ApiKey | ConnectionMode::Oauth))
}

/// Approximates JS `localeCompare` for registry ids (legacy `listSupportedModels` order):
/// case-insensitive, then byte order.
fn locale_compare_ids(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

/// Legacy `readProviderCatalogSnapshot`: reads prompt/model candidates without refreshing
/// providers, probing LM Studio, or starting app servers. Each provider uses its cached
/// discovery result (any age) when present, else its bundled static entry; custom models and
/// model preferences are then applied. `configured` lists providers with saved or ambient
/// credentials (LM Studio: an API key or cached models; Bedrock: resolvable auth; Codex: an
/// `auth.json`) or a recent, positive sign-in check from an installed client.
pub async fn read_provider_catalog_snapshot(opts: &CatalogBuildOptions) -> ProviderCatalogSnapshot {
    let built_in_dir = opts.built_in_dir.as_path();
    let paths: AiCoworkerPaths = get_ai_coworker_paths(Some(&opts.homedir), &opts.env);
    let store = read_connection_store(&paths)
        .await
        .unwrap_or_else(|_| ConnectionStore::empty());
    let custom_store = read_custom_model_store(&paths)
        .await
        .unwrap_or_else(|_| cowork_config::CustomModelStore::empty());
    let prefs_store = read_model_preferences_store(&paths)
        .await
        .unwrap_or_else(|_| cowork_config::ModelPreferencesStore::empty());
    let has_codex_auth_file = paths.codex_auth_dir.join("auth.json").is_file();

    let lmstudio = lmstudio_catalog_endpoint(opts, &store);
    let lmstudio_scope = lmstudio.cache_scope();

    // Profile-based Bedrock auth may run a credential process / SSO / STS exchange (cached per
    // credential lifetime); keep it off the async executor.
    let bedrock_auth = {
        let homedir = opts.homedir.clone();
        let env = opts.env.clone();
        let store = store.clone();
        tokio::task::spawn_blocking(move || {
            resolve_bedrock_auth_config(&homedir, &env, Some(&store))
        })
        .await
        .ok()
        .flatten()
    };
    let bedrock_scope = bedrock_auth.as_ref().map(compute_bedrock_auth_fingerprint);

    let google_base_url = opts
        .base_url_overrides
        .get(&ProviderName::Google)
        .map(String::as_str);
    let mut all = Vec::with_capacity(ProviderName::ALL.len());
    let mut configured = Vec::new();
    for provider in ProviderName::ALL {
        let builtin_models = load_builtin_models_for(built_in_dir, provider);
        let cached = match provider {
            ProviderName::Lmstudio => {
                read_model_discovery_cache(&paths, provider, Some(&lmstudio_scope)).await
            }
            ProviderName::Bedrock => match bedrock_scope.as_deref() {
                Some(scope) => read_model_discovery_cache(&paths, provider, Some(scope)).await,
                None => None,
            },
            _ => read_model_discovery_cache(&paths, provider, None).await,
        };
        let raw_entry = match cached {
            Some(cache) => catalog_entry_from_discovery(
                &builtin_models,
                provider,
                &cache_to_discovery(&cache),
                None,
                None,
                Some(&paths),
                google_base_url,
            ),
            None => {
                let mut entry =
                    static_catalog_entry(provider, &builtin_models, Some(&paths), google_base_url);
                entry
                    .models
                    .sort_by(|a, b| locale_compare_ids(&a.id, &b.id));
                entry
            }
        };
        let entry = merge_custom_models_and_preferences(
            &builtin_models,
            raw_entry,
            custom_store.providers.get(&provider),
            prefs_store.providers.get(&provider),
            Some(&paths),
            google_base_url,
        );
        let is_configured = match provider {
            ProviderName::Lmstudio => lmstudio.api_key.is_some() || !entry.models.is_empty(),
            ProviderName::Bedrock => bedrock_auth.is_some(),
            ProviderName::CodexCli if has_codex_auth_file => true,
            ProviderName::CodexCli | ProviderName::ClaudeSdk | ProviderName::AntigravityAcp
                if crate::native_login::cached(provider, &paths.root_dir, &opts.env) =>
            {
                true
            }
            _ => has_configured_credentials(provider, &store, &opts.env),
        };
        if is_configured {
            configured.push(provider);
        }
        all.push(entry);
    }

    let default = all
        .iter()
        .map(|entry| (entry.id.as_str().to_owned(), entry.default_model.clone()))
        .collect();
    ProviderCatalogSnapshot {
        source: "cache-only".to_owned(),
        all,
        default,
        configured,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatusEntry {
    pub provider: ProviderName,
    pub authorized: bool,
    pub verified: bool,
    pub mode: String,
    pub account: Option<Value>,
    pub message: String,
    pub checked_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_api_key_masks: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_field_masks: Option<BTreeMap<String, String>>,
}

fn build_saved_api_key_masks(
    provider: ProviderName,
    store: &ConnectionStore,
) -> Option<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    if let Some(k) = stored_provider_api_key(store, provider) {
        out.insert("api_key".into(), mask_api_key(&k));
    }
    if provider == ProviderName::Google
        && let Some(tools) = &store.tool_api_keys
    {
        if let Some(exa) = tools
            .exa
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.insert("exa_api_key".into(), mask_api_key(exa));
        }
        if let Some(par) = tools
            .parallel
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.insert("parallel_api_key".into(), mask_api_key(par));
        }
        if let Some(pplx) = tools
            .perplexity
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.insert("perplexity_api_key".into(), mask_api_key(pplx));
        }
    }
    (!out.is_empty()).then_some(out)
}

fn build_saved_field_masks(
    provider: ProviderName,
    store: &ConnectionStore,
) -> Option<BTreeMap<String, String>> {
    if provider != ProviderName::Bedrock {
        return None;
    }
    let entry = store.services.get(&ProviderName::Bedrock)?;
    if entry.mode != ConnectionMode::Credentials {
        return None;
    }
    let values = entry.values.as_ref()?;
    let masked = mask_bedrock_field_values(values);
    let btree: BTreeMap<String, String> = masked.into_iter().collect();
    (!btree.is_empty()).then_some(btree)
}

pub async fn build_provider_statuses(
    opts: &CatalogBuildOptions,
    refresh_bedrock_discovery: bool,
) -> Vec<ProviderStatusEntry> {
    build_provider_statuses_for_workspaces(
        opts,
        refresh_bedrock_discovery,
        &default_workspace_roots(opts),
    )
    .await
}

pub async fn build_provider_statuses_for_workspaces(
    opts: &CatalogBuildOptions,
    refresh_bedrock_discovery: bool,
    workspace_roots: &[PathBuf],
) -> Vec<ProviderStatusEntry> {
    let paths = get_ai_coworker_paths(Some(&opts.homedir), &opts.env);
    let store = read_connection_store(&paths)
        .await
        .unwrap_or_else(|_| ConnectionStore::empty());
    let logins = client_logins(opts, &paths, &store, workspace_roots, true, None).await;
    let checked_at = Utc::now().to_rfc3339();
    let client = build_http_client().expect("rustls HTTP client");
    let timeout = Duration::from_millis(
        opts.discovery_timeout_ms
            .unwrap_or(DEFAULT_DISCOVERY_TIMEOUT_MS),
    );

    let mut out = Vec::with_capacity(ProviderName::ALL.len());

    for provider in ProviderName::ALL {
        let saved_api_key_masks = build_saved_api_key_masks(provider, &store);
        let saved_field_masks = build_saved_field_masks(provider, &store);

        if provider == ProviderName::Lmstudio {
            let lm_opts = lmstudio_catalog_endpoint(opts, &store);
            match discover_lmstudio_models_read_only(
                &client,
                &lm_opts.base_url,
                lm_opts.api_key.as_deref(),
                timeout,
            )
            .await
            {
                Ok(disc) => {
                    let scope = lm_opts.cache_scope();
                    let _ = write_model_discovery_cache(
                        &paths,
                        ProviderName::Lmstudio,
                        disc.clone(),
                        Some(&scope),
                        Some(0),
                    )
                    .await;
                    let msg = if disc.models.is_empty() {
                        format!(
                            "LM Studio server reachable at {}, but no LLMs are available.",
                            lm_opts.base_url
                        )
                    } else {
                        format!("LM Studio server reachable at {}.", lm_opts.base_url)
                    };
                    out.push(ProviderStatusEntry {
                        provider,
                        authorized: true,
                        verified: true,
                        mode: "local".into(),
                        account: None,
                        message: msg,
                        checked_at: checked_at.clone(),
                        method_id: None,
                        saved_api_key_masks,
                        saved_field_masks,
                    });
                }
                Err(err_msg) => {
                    out.push(ProviderStatusEntry {
                        provider,
                        authorized: false,
                        verified: false,
                        mode: "error".into(),
                        account: None,
                        message: err_msg,
                        checked_at: checked_at.clone(),
                        method_id: None,
                        saved_api_key_masks,
                        saved_field_masks,
                    });
                }
            }
            continue;
        }

        if provider == ProviderName::Bedrock {
            let auth_opt = {
                let homedir = opts.homedir.clone();
                let env = opts.env.clone();
                let store_c = store.clone();
                tokio::task::spawn_blocking(move || {
                    resolve_bedrock_auth_config(&homedir, &env, Some(&store_c))
                })
                .await
                .ok()
                .flatten()
            };
            if let Some(auth) = auth_opt {
                let mut verified = false;
                let mut msg = "Amazon Bedrock credentials detected.".to_string();
                if store.services.contains_key(&ProviderName::Bedrock) {
                    msg = "Credentials saved.".to_string();
                }
                if refresh_bedrock_discovery {
                    let base_ov = opts
                        .base_url_overrides
                        .get(&ProviderName::Bedrock)
                        .map(String::as_str)
                        .filter(|u| !u.to_ascii_lowercase().contains("bedrock-runtime."));
                    if let Ok(bedrock_client) = resolve_bedrock_discovery_client(&client, base_ov)
                        && let Ok(models) =
                            discover_bedrock_models(&bedrock_client, &auth, base_ov).await
                    {
                        verified = true;
                        let scope = compute_bedrock_auth_fingerprint(&auth);
                        let _ = write_model_discovery_cache(
                            &paths,
                            ProviderName::Bedrock,
                            ModelDiscoveryResult {
                                provider: ProviderName::Bedrock,
                                source: ModelDiscoverySource::Api,
                                models,
                                updated_at: None,
                                expires_at: None,
                                message: None,
                            },
                            Some(&scope),
                            None,
                        )
                        .await;
                    }
                }
                let entry_mode = store
                    .services
                    .get(&ProviderName::Bedrock)
                    .map(|e| match e.mode {
                        ConnectionMode::ApiKey => "api_key",
                        ConnectionMode::Oauth => "oauth",
                        ConnectionMode::OauthPending => "oauth_pending",
                        ConnectionMode::Credentials => "credentials",
                    })
                    .unwrap_or("credentials");
                out.push(ProviderStatusEntry {
                    provider,
                    authorized: true,
                    verified,
                    mode: entry_mode.into(),
                    account: None,
                    message: msg,
                    checked_at: checked_at.clone(),
                    method_id: Some(auth.method_id),
                    saved_api_key_masks,
                    saved_field_masks,
                });
                continue;
            }
        }

        if logins.contains_key(&provider) {
            let client = match provider {
                ProviderName::CodexCli => "Codex",
                ProviderName::ClaudeSdk => "Claude Code",
                ProviderName::AntigravityAcp => "Antigravity CLI",
                _ => unreachable!(),
            };
            out.push(ProviderStatusEntry {
                provider,
                authorized: true,
                verified: true,
                mode: "oauth".into(),
                account: None,
                message: format!("Signed in through {client}."),
                checked_at: checked_at.clone(),
                method_id: Some("oauth_client".into()),
                saved_api_key_masks,
                saved_field_masks,
            });
            continue;
        }

        if provider == ProviderName::CodexCli {
            // Cowork's own browser login takes precedence over the installed client.
            if paths.codex_auth_dir.join("auth.json").is_file() {
                out.push(ProviderStatusEntry {
                    provider,
                    authorized: true,
                    verified: true,
                    mode: "oauth".into(),
                    account: None,
                    message: "ChatGPT account verified.".into(),
                    checked_at: checked_at.clone(),
                    method_id: Some("oauth_cli".into()),
                    saved_api_key_masks,
                    saved_field_masks,
                });
                continue;
            }
        }

        if matches!(
            provider,
            ProviderName::ClaudeSdk | ProviderName::AntigravityAcp
        ) {
            let key = resolve_provider_api_key(provider, Some(&store), &opts.env);
            let adc = key.is_none()
                && provider == ProviderName::AntigravityAcp
                && crate::antigravity_acp::antigravity_adc_requested(&opts.env);
            if key.is_some() || adc {
                let oauth = provider == ProviderName::ClaudeSdk
                    && crate::claude_sdk::claude_sdk_uses_oauth_token(key.as_deref());
                let (mode, method, message) = if adc {
                    (
                        "credentials",
                        "adc",
                        "Google Cloud application default credentials configured.",
                    )
                } else if oauth {
                    ("oauth", "api_key", "Using a configured Claude OAuth token.")
                } else if saved_api_key_masks.is_some() {
                    ("api_key", "api_key", "Credentials saved.")
                } else {
                    ("api_key", "api_key", "Using an environment API key.")
                };
                out.push(ProviderStatusEntry {
                    provider,
                    authorized: true,
                    verified: false,
                    mode: mode.into(),
                    account: None,
                    message: message.into(),
                    checked_at: checked_at.clone(),
                    method_id: Some(method.into()),
                    saved_api_key_masks,
                    saved_field_masks,
                });
                continue;
            }
        }

        if is_api_discovery_provider(provider)
            && stored_provider_api_key(&store, provider).is_none()
            && resolve_provider_api_key(provider, None, &opts.env).is_some()
        {
            out.push(ProviderStatusEntry {
                provider,
                authorized: true,
                verified: false,
                mode: "api_key".into(),
                account: None,
                message: "Using an environment API key.".into(),
                checked_at: checked_at.clone(),
                method_id: None,
                saved_api_key_masks,
                saved_field_masks,
            });
            continue;
        }

        let Some(entry) = store.services.get(&provider) else {
            out.push(ProviderStatusEntry {
                provider,
                authorized: false,
                verified: false,
                mode: "missing".into(),
                account: None,
                message: "Not connected.".into(),
                checked_at: checked_at.clone(),
                method_id: None,
                saved_api_key_masks,
                saved_field_masks,
            });
            continue;
        };

        let (authorized, mode, message) = match entry.mode {
            ConnectionMode::ApiKey => {
                let has = entry
                    .api_key
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());
                (
                    has,
                    "api_key",
                    if has {
                        "API key saved."
                    } else {
                        "API key missing."
                    },
                )
            }
            ConnectionMode::OauthPending => (
                false,
                "oauth_pending",
                "Pending connection (no credentials).",
            ),
            ConnectionMode::Oauth => (true, "oauth", "OAuth connected."),
            ConnectionMode::Credentials => (true, "credentials", "Credentials saved."),
        };

        out.push(ProviderStatusEntry {
            provider,
            authorized,
            verified: false,
            mode: mode.into(),
            account: None,
            message: message.into(),
            checked_at: checked_at.clone(),
            method_id: entry.method_id.clone(),
            saved_api_key_masks,
            saved_field_masks,
        });
    }

    out
}

#[cfg(test)]
mod google_catalog_tests {
    use super::*;

    #[test]
    fn google_display_name_strips_only_leading_confidential_prefix() {
        assert_eq!(
            normalize_google_display_name("[Confidential] Gemini 4 Example B EAP"),
            "Gemini 4 Example B EAP"
        );
        assert_eq!(
            normalize_google_display_name("  [confidential]   Gemini 4 Example A EAP  "),
            "Gemini 4 Example A EAP"
        );
        assert_eq!(
            normalize_google_display_name("[Confidential]"),
            "[Confidential]"
        );
        assert_eq!(
            normalize_google_display_name("Gemini 4 Neon"),
            "Gemini 4 Neon"
        );
    }

    #[test]
    fn google_exclusions_and_eap_classification_avoid_false_positives() {
        assert!(!is_excluded_google_model(
            "gemini-example-compaction-preview"
        ));
        assert!(is_excluded_google_model("gemini-robotics-er-2-preview"));
        assert!(is_excluded_google_model(
            "gemini-2.5-computer-use-preview-10-2025"
        ));
        assert!(!is_excluded_google_model("gemini-nano-banana-2.1"));
        assert!(!is_excluded_google_model("gemini-4-neon"));
        assert!(!is_excluded_google_model("gemini-4-example-b-eap"));

        assert!(is_google_eap_or_confidential_model(
            "gemini-4-example-a-eap",
            "Gemini 4 Example A EAP",
            None
        ));
        assert!(is_google_eap_or_confidential_model(
            "gemini-4-internal",
            "Gemini 4 Internal",
            Some("[Confidential] Gemini 4 Internal")
        ));
        assert!(!is_google_eap_or_confidential_model(
            "gemini-4-leap",
            "Gemini 4 Leap",
            None
        ));
        assert!(!is_google_eap_or_confidential_model(
            "gemini-4-neon",
            "Gemini 4 Neon",
            Some("Gemini 4 Neon")
        ));
    }

    #[test]
    fn merge_preferences_repairs_unsorted_google_default_past_eap_models() {
        let entry = ProviderCatalogEntry {
            id: ProviderName::Google,
            name: "Google".into(),
            models: vec![
                ProviderCatalogModelEntry {
                    id: "gemini-4-example-a-eap".into(),
                    model: None,
                    display_name: "Gemini 4 Example A EAP".into(),
                    description: Some("[Confidential] Gemini 4 Example A EAP".into()),
                    knowledge_cutoff: "Unknown".into(),
                    supports_image_input: true,
                    reasoning: None,
                    runtime_options: None,
                    runtime_overrides: None,
                    enabled: None,
                },
                ProviderCatalogModelEntry {
                    id: "gemini-4-carbon".into(),
                    model: None,
                    display_name: "Gemini 4 Carbon".into(),
                    description: None,
                    knowledge_cutoff: "March 2026".into(),
                    supports_image_input: true,
                    reasoning: None,
                    runtime_options: None,
                    runtime_overrides: None,
                    enabled: None,
                },
                ProviderCatalogModelEntry {
                    id: "gemini-3.1-pro-preview".into(),
                    model: None,
                    display_name: "Gemini 3.1 Pro Preview".into(),
                    description: None,
                    knowledge_cutoff: "January 2025".into(),
                    supports_image_input: true,
                    reasoning: None,
                    runtime_options: None,
                    runtime_overrides: None,
                    enabled: None,
                },
            ],
            default_model: "gemini-3.1-pro-preview".into(),
            state: None,
            message: None,
        };
        let prefs = vec![
            ModelPreferenceEntry {
                id: "gemini-3.1-pro-preview".into(),
                enabled: Some(false),
                compaction: None,
                updated_at: "2026-12-16T00:00:00Z".into(),
            },
            ModelPreferenceEntry {
                id: "gemini-4-example-a-eap".into(),
                enabled: Some(true),
                compaction: None,
                updated_at: "2026-12-16T00:00:00Z".into(),
            },
            ModelPreferenceEntry {
                id: "gemini-4-carbon".into(),
                enabled: Some(true),
                compaction: None,
                updated_at: "2026-12-16T00:00:00Z".into(),
            },
        ];
        let merged =
            merge_custom_models_and_preferences(&[], entry, None, Some(&prefs), None, None);
        assert_eq!(merged.default_model, "gemini-4-carbon");
    }

    #[test]
    fn google_stale_discovery_cache_recomputes_without_dynamic() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = get_ai_coworker_paths(Some(dir.path()), &HashMap::new());
        let disc = ModelDiscoveryResult {
            provider: ProviderName::Google,
            source: ModelDiscoverySource::Api,
            models: vec![
                CachedModelDiscoveryModel {
                    id: "gemini-4-neon".into(),
                    model: None,
                    display_name: "Gemini 4 Neon".into(),
                    description: None,
                    knowledge_cutoff: None,
                    supports_image_input: Some(true),
                    is_default: None,
                    reasoning: Some(CachedModelReasoning {
                        default_effort: Some("dynamic".into()),
                        available_efforts: Some(vec![
                            "dynamic".into(),
                            "low".into(),
                            "medium".into(),
                            "high".into(),
                        ]),
                    }),
                    runtime_options: None,
                    runtime_overrides: None,
                },
                CachedModelDiscoveryModel {
                    id: "gemini-4-no-think".into(),
                    model: None,
                    display_name: "Gemini 4 No Think".into(),
                    description: None,
                    knowledge_cutoff: None,
                    supports_image_input: Some(false),
                    is_default: None,
                    reasoning: Some(CachedModelReasoning {
                        default_effort: Some("dynamic".into()),
                        available_efforts: Some(vec!["dynamic".into(), "low".into()]),
                    }),
                    runtime_options: Some(Map::from_iter([(
                        "googleApiThinkingSupported".into(),
                        Value::Bool(false),
                    )])),
                    runtime_overrides: None,
                },
                CachedModelDiscoveryModel {
                    id: "gemini-2.5-pro".into(),
                    model: None,
                    display_name: "Gemini 2.5 Pro".into(),
                    description: None,
                    knowledge_cutoff: None,
                    supports_image_input: Some(true),
                    is_default: None,
                    reasoning: Some(CachedModelReasoning {
                        default_effort: Some("dynamic".into()),
                        available_efforts: Some(vec!["dynamic".into(), "low".into()]),
                    }),
                    runtime_options: None,
                    runtime_overrides: None,
                },
            ],
            updated_at: None,
            expires_at: None,
            message: None,
        };
        let entry = catalog_entry_from_discovery(
            &[],
            ProviderName::Google,
            &disc,
            None,
            None,
            Some(&paths),
            None,
        );
        let neon = entry
            .models
            .iter()
            .find(|m| m.id == "gemini-4-neon")
            .unwrap();
        assert_eq!(
            neon.reasoning,
            Some(ProviderCatalogReasoning {
                default_effort: "high".into(),
                available_efforts: vec![
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                    "xhigh".into()
                ],
            })
        );
        assert_eq!(
            neon.runtime_options
                .as_ref()
                .and_then(|o| o.get("reasoningSource"))
                .and_then(Value::as_str),
            Some("models-dev")
        );
        let no_think = entry
            .models
            .iter()
            .find(|m| m.id == "gemini-4-no-think")
            .unwrap();
        assert_eq!(no_think.reasoning, None);
        assert_eq!(
            no_think
                .runtime_options
                .as_ref()
                .and_then(|o| o.get("reasoningSource"))
                .and_then(Value::as_str),
            Some("models-api-no-thinking")
        );
        let legacy = entry
            .models
            .iter()
            .find(|m| m.id == "gemini-2.5-pro")
            .unwrap();
        assert_eq!(legacy.reasoning, None);
        assert_eq!(
            legacy
                .runtime_options
                .as_ref()
                .and_then(|o| o.get("reasoningSource"))
                .and_then(Value::as_str),
            Some("legacy-unsupported")
        );
    }

    #[tokio::test]
    async fn catalog_discovery_rejects_invalid_endpoints_and_accepts_loopback() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let app = axum::Router::new().fallback(move || {
            let hits = Arc::clone(&hits_clone);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                (
                    axum::http::StatusCode::OK,
                    axum::Json(serde_json::json!({ "data": [], "models": [] })),
                )
            }
        });
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let proxied_client = reqwest::Client::builder()
            .use_rustls_tls()
            .proxy(reqwest::Proxy::all("http://127.0.0.1:9").unwrap())
            .build()
            .unwrap();
        let timeout = Duration::from_secs(2);
        let userinfo_url = format!("http://user:pass@127.0.0.1:{port}/v1");

        for provider in [
            ProviderName::Google,
            ProviderName::Anthropic,
            ProviderName::Openai,
        ] {
            for bad in [
                "http://api.example.com/v1",
                "http://127.0.0.2:8080/v1",
                userinfo_url.as_str(),
                "https://user:pass@api.example.com/v1",
            ] {
                assert!(
                    discover_api_models_http(
                        &proxied_client,
                        &[],
                        provider,
                        Some("test-key"),
                        Some(bad),
                        timeout,
                        None,
                    )
                    .await
                    .is_err(),
                    "{provider:?} {bad}"
                );
            }
        }
        for bad in [
            "http://192.168.1.20:1234",
            userinfo_url.as_str(),
            "ftp://127.0.0.1:1234",
        ] {
            assert!(
                discover_lmstudio_models_read_only(&proxied_client, bad, Some("test-key"), timeout)
                    .await
                    .is_err(),
                "{bad}"
            );
            assert!(
                resolve_bedrock_discovery_client(&proxied_client, Some(bad)).is_err(),
                "{bad}"
            );
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        let loopback_base = format!("http://127.0.0.1:{port}");
        let loopback_v1 = format!("http://127.0.0.1:{port}/v1");
        for (provider, url) in [
            (ProviderName::Google, loopback_base.as_str()),
            (ProviderName::Anthropic, loopback_base.as_str()),
            (ProviderName::Openai, loopback_v1.as_str()),
        ] {
            assert!(
                discover_api_models_http(
                    &proxied_client,
                    &[],
                    provider,
                    Some("test-key"),
                    Some(url),
                    timeout,
                    None,
                )
                .await
                .is_ok(),
                "{provider:?}"
            );
        }
        assert_eq!(hits.load(Ordering::SeqCst), 3);

        assert!(
            discover_lmstudio_models_read_only(
                &proxied_client,
                &loopback_base,
                Some("test-key"),
                timeout,
            )
            .await
            .is_ok()
        );
        assert!(hits.load(Ordering::SeqCst) >= 4);

        let bedrock_client =
            resolve_bedrock_discovery_client(&proxied_client, Some(&loopback_base)).unwrap();
        assert_eq!(
            bedrock_client
                .get(&loopback_base)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert!(resolve_bedrock_discovery_client(&proxied_client, None).is_ok());

        server.abort();
    }
}

#[cfg(test)]
mod blood_interop_tests;
