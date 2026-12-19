//! models.dev catalog layer.
//!
//! [models.dev](https://models.dev) publishes community-maintained model metadata (reasoning effort
//! ladders, context/output limits, modalities, temperature support, knowledge cutoffs, pricing)
//! for most HTTP providers. This module is the single reader of that data:
//!
//! 1. **Bundled snapshot** — `config/models-dev.json`, trimmed by `bun run models:sync` to the
//!    models.dev providers named in `config/providers.json` (`modelsDev.provider`). It is embedded
//!    so every process (and every test) has the same offline baseline.
//! 2. **Runtime refresh** — the server fetches `https://models.dev/api.json` about once a day
//!    (`cowork_providers::models_dev_refresh`), trims it to the same shape, validates it, writes
//!    `~/.cowork/cache/models-dev.json` and [`install_models_dev_catalog`]s it. A refreshed cache
//!    is only accepted when it is newer than the bundled snapshot and not suspiciously smaller.
//!    Every server start (binary or embedded, e.g. the CLI) installs that cache from its own
//!    home before resolving models ([`ensure_models_dev_cache_loaded`]); only the binary
//!    downloads. `COWORK_MODELS_DEV_REFRESH=0` turns the network refresh off.
//!
//! Local `config/models/<provider>/*.json` overlays (see [`crate::models`]) always win over
//! models.dev values, and everything read here is clamped by [`ModelsDevSnapshot::sanitize`].

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::paths::AiCoworkerPaths;
use crate::provider_specs::ProviderWireProtocol;
use crate::providers::ProviderName;
use crate::stores::read_regular_file_to_string_bounded;

/// Public models.dev catalog endpoint.
pub const MODELS_DEV_API_URL: &str = "https://models.dev/api.json";
/// Environment variable that disables the runtime models.dev refresh (`0`, `false`, `off`, `no`).
pub const MODELS_DEV_REFRESH_ENV: &str = "COWORK_MODELS_DEV_REFRESH";
/// How long a refreshed catalog is considered fresh.
pub const MODELS_DEV_CACHE_TTL_MS: i64 = 24 * 60 * 60 * 1000;

const BUNDLED_SNAPSHOT_JSON: &str = include_str!("../../../config/models-dev.json");
const MAX_MODELS_DEV_CACHE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TEXT_CHARS: usize = 300;
const MAX_NAME_CHARS: usize = 120;
const KNOWN_EFFORTS: [&str; 8] = [
    "none", "minimal", "light", "low", "medium", "high", "xhigh", "max",
];
const KNOWN_MODALITIES: [&str; 5] = ["text", "image", "audio", "video", "pdf"];
/// Bedrock cross-region inference-profile prefixes (`us.anthropic.claude-…`).
const BEDROCK_REGION_PREFIXES: [&str; 6] = ["us.", "eu.", "apac.", "au.", "jp.", "global."];

/// The trimmed models.dev catalog: models.dev provider id -> models.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsDevSnapshot {
    #[serde(default)]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default)]
    pub providers: BTreeMap<String, ModelsDevProviderModels>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelsDevProviderModels {
    #[serde(default)]
    pub models: BTreeMap<String, ModelsDevModel>,
    /// Precomputed `id.to_ascii_lowercase() -> canonical id` index for O(1) case-insensitive lookup.
    #[serde(skip)]
    lowercase_index: HashMap<String, String>,
}

impl PartialEq for ModelsDevProviderModels {
    fn eq(&self, other: &Self) -> bool {
        self.models == other.models
    }
}

impl ModelsDevProviderModels {
    fn rebuild_lowercase_index(&mut self) {
        self.lowercase_index.clear();
        self.lowercase_index.reserve(self.models.len());
        for id in self.models.keys() {
            self.lowercase_index
                .entry(id.to_ascii_lowercase())
                .or_insert_with(|| id.clone());
        }
    }

    fn find_model(&self, id: &str) -> Option<&ModelsDevModel> {
        self.models.get(id).or_else(|| {
            if !self.lowercase_index.is_empty() {
                self.lowercase_index
                    .get(&id.to_ascii_lowercase())
                    .and_then(|canonical| self.models.get(canonical))
            } else {
                self.models.values().find(|m| m.id.eq_ignore_ascii_case(id))
            }
        })
    }
}

/// One models.dev model, limited to the fields the catalog layer reads (models.dev field names).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelsDevModel {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_options: Vec<ModelsDevReasoningOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knowledge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modalities: Option<ModelsDevModalities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<ModelsDevLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<ModelsDevCost>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ModelsDevReasoningOption {
    /// Reasoning can be switched off entirely.
    Toggle,
    /// Discrete effort levels.
    Effort {
        #[serde(default)]
        values: Vec<String>,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelsDevModalities {
    #[serde(default)]
    pub input: Vec<String>,
    #[serde(default)]
    pub output: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelsDevLimit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
}

/// USD per million tokens.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelsDevCost {
    pub input: f64,
    pub output: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_over_200k: Option<ModelsDevLongContextCost>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelsDevLongContextCost {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
}

fn clamp_text(value: Option<String>, max: usize) -> Option<String> {
    let trimmed = value?.trim().to_owned();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(max).collect())
}

fn is_iso_date(value: &str) -> bool {
    let b = value.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    match b.len() {
        7 => digits(0..4) && b[4] == b'-' && digits(5..7),
        10 => digits(0..4) && b[4] == b'-' && digits(5..7) && b[7] == b'-' && digits(8..10),
        _ => false,
    }
}

fn clamp_date(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_owned())
        .filter(|v| is_iso_date(v))
}

fn clamp_price(value: f64) -> Option<f64> {
    (value.is_finite() && (0.0..10_000.0).contains(&value)).then_some(value)
}

fn clamp_count(value: Option<u64>) -> Option<u64> {
    value.filter(|v| (1..1_000_000_000).contains(v))
}

impl ModelsDevModel {
    /// Clamps every field to a known-safe shape; `None` when the model is unusable.
    fn sanitize(mut self) -> Option<Self> {
        self.id = self.id.trim().to_owned();
        self.name = clamp_text(Some(self.name), MAX_NAME_CHARS)?;
        if self.id.is_empty() || self.id.len() > 200 {
            return None;
        }
        self.description = clamp_text(self.description, MAX_TEXT_CHARS);
        self.family = clamp_text(self.family, 80);
        self.status = clamp_text(self.status, 40);
        self.knowledge = clamp_date(self.knowledge);
        self.release_date = clamp_date(self.release_date);
        self.reasoning_options = self
            .reasoning_options
            .into_iter()
            .filter_map(|option| match option {
                ModelsDevReasoningOption::Toggle => Some(ModelsDevReasoningOption::Toggle),
                ModelsDevReasoningOption::Effort { values } => {
                    let mut kept: Vec<String> = Vec::new();
                    for value in values {
                        if KNOWN_EFFORTS.contains(&value.as_str()) && !kept.contains(&value) {
                            kept.push(value);
                        }
                    }
                    (!kept.is_empty()).then_some(ModelsDevReasoningOption::Effort { values: kept })
                }
                ModelsDevReasoningOption::Other => None,
            })
            .collect();
        if let Some(modalities) = self.modalities.as_mut() {
            modalities
                .input
                .retain(|m| KNOWN_MODALITIES.contains(&m.as_str()));
            modalities
                .output
                .retain(|m| KNOWN_MODALITIES.contains(&m.as_str()));
        }
        if let Some(limit) = self.limit.as_mut() {
            limit.context = clamp_count(limit.context);
            limit.output = clamp_count(limit.output);
        }
        self.cost = self.cost.and_then(|cost| {
            Some(ModelsDevCost {
                input: clamp_price(cost.input)?,
                output: clamp_price(cost.output)?,
                cache_read: cost.cache_read.and_then(clamp_price),
                cache_write: cost.cache_write.and_then(clamp_price),
                context_over_200k: cost.context_over_200k.map(|long| ModelsDevLongContextCost {
                    input: long.input.and_then(clamp_price),
                    output: long.output.and_then(clamp_price),
                    cache_read: long.cache_read.and_then(clamp_price),
                }),
            })
        });
        Some(self)
    }

    /// Whether models.dev marks the model deprecated.
    pub fn is_deprecated(&self) -> bool {
        self.status
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("deprecated"))
    }

    fn effort_values(&self) -> Vec<String> {
        self.reasoning_options
            .iter()
            .find_map(|o| match o {
                ModelsDevReasoningOption::Effort { values } => Some(values.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn has_reasoning_toggle(&self) -> bool {
        self.reasoning_options
            .iter()
            .any(|o| matches!(o, ModelsDevReasoningOption::Toggle))
    }

    fn input_modalities(&self) -> &[String] {
        self.modalities.as_ref().map_or(&[], |m| m.input.as_slice())
    }
}

impl ModelsDevSnapshot {
    /// Drops unusable models and clamps every value (applied to bundled, cached and fetched data).
    pub fn sanitize(mut self) -> Self {
        self.source = clamp_text(Some(self.source), MAX_TEXT_CHARS).unwrap_or_default();
        self.etag = clamp_text(self.etag, 200);
        self.fetched_at = self
            .fetched_at
            .as_deref()
            .map(str::trim)
            .filter(|ts| chrono::DateTime::parse_from_rfc3339(ts).is_ok())
            .map(ToOwned::to_owned);
        for provider in self.providers.values_mut() {
            let models = std::mem::take(&mut provider.models);
            provider.models = models
                .into_values()
                .filter_map(ModelsDevModel::sanitize)
                .map(|m| (m.id.clone(), m))
                .collect();
            provider.rebuild_lowercase_index();
        }
        self
    }

    /// Total model count across providers.
    pub fn model_count(&self) -> usize {
        self.providers.values().map(|p| p.models.len()).sum()
    }

    /// The models.dev models of `provider`'s mapped models.dev provider.
    pub fn provider_models(
        &self,
        provider: ProviderName,
    ) -> Option<&BTreeMap<String, ModelsDevModel>> {
        let mapping = provider.spec().models_dev.as_ref()?;
        self.providers.get(&mapping.provider).map(|p| &p.models)
    }

    /// Looks `model_id` up for `provider`: exact key, then case-insensitive id, then (Bedrock)
    /// without a cross-region inference-profile prefix.
    pub fn model(&self, provider: ProviderName, model_id: &str) -> Option<&ModelsDevModel> {
        let mapping = provider.spec().models_dev.as_ref()?;
        let provider_models = self.providers.get(&mapping.provider)?;
        let trimmed = model_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lookup = |id: &str| provider_models.find_model(id);
        lookup(trimmed).or_else(|| {
            if provider != ProviderName::Bedrock {
                return None;
            }
            BEDROCK_REGION_PREFIXES
                .iter()
                .find_map(|prefix| trimmed.strip_prefix(prefix))
                .and_then(lookup)
        })
    }

    /// Normalized capabilities for `(provider, model_id)`.
    pub fn capabilities(
        &self,
        provider: ProviderName,
        model_id: &str,
    ) -> Option<ModelCapabilities> {
        self.model(provider, model_id)
            .map(|m| ModelCapabilities::from_models_dev(provider, m))
    }
}

/// Capabilities derived from a models.dev entry, in the shape transports and the registry use.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModelCapabilities {
    pub id: String,
    pub display_name: String,
    pub description: Option<String>,
    pub family: Option<String>,
    /// Human-readable cutoff (`January 2026`, `December 01, 2025`).
    pub knowledge_cutoff: Option<String>,
    /// ISO release date (`2026-05-28`).
    pub release_date: Option<String>,
    pub deprecated: bool,
    pub supports_image_input: bool,
    pub supports_pdf_input: bool,
    pub supports_reasoning: bool,
    /// Reasoning can be disabled outright (models.dev `toggle`).
    pub reasoning_toggle: bool,
    /// models.dev effort values, in models.dev order.
    pub effort_values: Vec<String>,
    /// Effort ladder in this provider's transport vocabulary, when the transport exposes efforts.
    pub supported_reasoning_efforts: Option<Vec<String>>,
    pub supports_tool_calls: bool,
    pub supports_temperature: Option<bool>,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub cost: Option<ModelsDevCost>,
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// `2026-01` -> `January 2026`; `2025-12-01` -> `December 01, 2025`.
pub fn format_knowledge_cutoff(iso: &str) -> Option<String> {
    if !is_iso_date(iso) {
        return None;
    }
    let year = &iso[0..4];
    let month: usize = iso[5..7].parse().ok()?;
    let month_name = MONTHS.get(month.checked_sub(1)?)?;
    if iso.len() == 10 {
        Some(format!("{month_name} {}, {year}", &iso[8..10]))
    } else {
        Some(format!("{month_name} {year}"))
    }
}

/// Whether `model_id` uses Anthropic thinking semantics on `provider`.
fn uses_anthropic_thinking(provider: ProviderName, model_id: &str) -> bool {
    match provider.spec().transport {
        ProviderWireProtocol::AnthropicMessages | ProviderWireProtocol::ClaudeSdk => true,
        ProviderWireProtocol::BedrockConverse => model_id.to_ascii_lowercase().contains("claude"),
        _ => false,
    }
}

/// The effort ladder in `provider`'s transport vocabulary.
///
/// - OpenAI Responses / Codex / Antigravity: the models.dev values as published.
/// - Anthropic Messages / Claude SDK / Bedrock Claude: a reasoning `toggle` becomes the leading
///   `none` (thinking disabled); a toggle-only model gets the budgeted ladder the transport maps
///   to `budget_tokens` (`low`/`medium`/`high`).
/// - Gemini Interactions: `None`; its ladder (with `dynamic`) is built by the catalog from
///   [`ModelCapabilities::effort_values`].
/// - Chat Completions providers: `None`; their reasoning knobs are gateway quirks, not ladders.
fn transport_reasoning_efforts(
    provider: ProviderName,
    model: &ModelsDevModel,
) -> Option<Vec<String>> {
    if model.reasoning != Some(true) {
        return None;
    }
    let values = model.effort_values();
    match provider.spec().transport {
        ProviderWireProtocol::OpenaiResponses
        | ProviderWireProtocol::CodexAppServer
        | ProviderWireProtocol::AntigravityAcp => (!values.is_empty()).then_some(values),
        ProviderWireProtocol::AnthropicMessages
        | ProviderWireProtocol::ClaudeSdk
        | ProviderWireProtocol::BedrockConverse
            if uses_anthropic_thinking(provider, &model.id) =>
        {
            let mut ladder = Vec::new();
            if model.has_reasoning_toggle() {
                ladder.push("none".to_owned());
            }
            if values.is_empty() {
                ladder.extend(["low", "medium", "high"].map(str::to_owned));
            } else {
                ladder.extend(values.into_iter().filter(|v| v != "none"));
            }
            Some(ladder)
        }
        _ => None,
    }
}

impl ModelCapabilities {
    pub fn from_models_dev(provider: ProviderName, model: &ModelsDevModel) -> Self {
        let inputs = model.input_modalities();
        Self {
            id: model.id.clone(),
            display_name: model.name.clone(),
            description: model.description.clone(),
            family: model.family.clone(),
            knowledge_cutoff: model.knowledge.as_deref().and_then(format_knowledge_cutoff),
            release_date: model.release_date.clone(),
            deprecated: model.is_deprecated(),
            supports_image_input: inputs.iter().any(|m| m == "image"),
            supports_pdf_input: inputs.iter().any(|m| m == "pdf"),
            supports_reasoning: model.reasoning == Some(true),
            reasoning_toggle: model.has_reasoning_toggle(),
            effort_values: model.effort_values(),
            supported_reasoning_efforts: transport_reasoning_efforts(provider, model),
            supports_tool_calls: model.tool_call == Some(true),
            supports_temperature: model.temperature,
            context_window: model.limit.as_ref().and_then(|l| l.context),
            max_output_tokens: model.limit.as_ref().and_then(|l| l.output),
            cost: model.cost.clone(),
        }
    }

    /// Whether models.dev lists `effort` for the model.
    pub fn supports_effort(&self, effort: &str) -> bool {
        self.effort_values.iter().any(|v| v == effort)
    }
}

/// Whether a models.dev-only model may join `provider`'s registry: the provider lists models.dev
/// models (`listModels`), and the model is current, tool-capable and text-producing.
pub fn is_listable_catalog_model(provider: ProviderName, model: &ModelsDevModel) -> bool {
    let lists = provider
        .spec()
        .models_dev
        .as_ref()
        .is_some_and(|m| m.list_models);
    let text_output = model
        .modalities
        .as_ref()
        .is_none_or(|m| m.output.is_empty() || m.output.iter().any(|o| o == "text"));
    lists && !model.is_deprecated() && model.tool_call == Some(true) && text_output
}

fn parse_bundled_snapshot() -> ModelsDevSnapshot {
    serde_json::from_str::<ModelsDevSnapshot>(BUNDLED_SNAPSHOT_JSON)
        .expect("config/models-dev.json must be a valid models.dev snapshot")
        .sanitize()
}

static BUNDLED: LazyLock<Arc<ModelsDevSnapshot>> =
    LazyLock::new(|| Arc::new(parse_bundled_snapshot()));
static ACTIVE: LazyLock<RwLock<Arc<ModelsDevSnapshot>>> =
    LazyLock::new(|| RwLock::new(Arc::clone(&BUNDLED)));
/// Bumped (under the `ACTIVE` write lock) whenever the active catalog is replaced.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Changes every time a catalog is installed or reset. Caches of data derived from
/// [`models_dev_catalog`] read it *before* deriving and rebuild when it moves.
pub fn models_dev_catalog_generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// The embedded `config/models-dev.json` snapshot.
pub fn bundled_models_dev_catalog() -> Arc<ModelsDevSnapshot> {
    Arc::clone(&BUNDLED)
}

/// The catalog in effect: the newest accepted refresh, else the bundled snapshot.
pub fn models_dev_catalog() -> Arc<ModelsDevSnapshot> {
    Arc::clone(&ACTIVE.read())
}

/// Capabilities of `(provider, model_id)` from the active catalog.
pub fn model_capabilities(provider: ProviderName, model_id: &str) -> Option<ModelCapabilities> {
    models_dev_catalog().capabilities(provider, model_id)
}

/// Why a refreshed catalog was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelsDevRejection {
    /// Older than (or as old as) the catalog already in effect.
    NotNewer,
    /// Missing mapped providers or far fewer models than the bundled snapshot.
    Incomplete(String),
}

impl std::fmt::Display for ModelsDevRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotNewer => f.write_str("not newer than the catalog in effect"),
            Self::Incomplete(why) => write!(f, "incomplete catalog: {why}"),
        }
    }
}

fn mapped_models_dev_providers() -> Vec<String> {
    let mut ids: Vec<String> = ProviderName::ALL
        .iter()
        .filter_map(|p| p.spec().models_dev.as_ref().map(|m| m.provider.clone()))
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Validates a refreshed catalog against the bundled baseline: every mapped models.dev provider
/// must be present and the catalog must keep at least half of the bundled model count, so a
/// truncated or broken upstream payload cannot wipe out model metadata.
pub fn validate_models_dev_catalog(snapshot: &ModelsDevSnapshot) -> Result<(), ModelsDevRejection> {
    let missing: Vec<String> = mapped_models_dev_providers()
        .into_iter()
        .filter(|id| !snapshot.providers.contains_key(id))
        .collect();
    if !missing.is_empty() {
        return Err(ModelsDevRejection::Incomplete(format!(
            "missing models.dev providers {}",
            missing.join(", ")
        )));
    }
    let bundled = BUNDLED.model_count();
    if snapshot.model_count() * 2 < bundled {
        return Err(ModelsDevRejection::Incomplete(format!(
            "{} models, bundled snapshot has {bundled}",
            snapshot.model_count()
        )));
    }
    Ok(())
}

/// Installs a refreshed catalog when it validates and is strictly newer in UTC than the
/// catalog in effect. Rejects missing or invalid RFC 3339 `fetchedAt` timestamps so a malformed
/// cache entry can never replace or lock out future refreshes.
pub fn install_models_dev_catalog(snapshot: ModelsDevSnapshot) -> Result<(), ModelsDevRejection> {
    let snapshot = snapshot.sanitize();
    let candidate_at = snapshot
        .fetched_at
        .as_deref()
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
        .map(|dt| dt.with_timezone(&chrono::Utc))
        .ok_or_else(|| {
            ModelsDevRejection::Incomplete("missing or invalid RFC 3339 fetchedAt".to_owned())
        })?;
    validate_models_dev_catalog(&snapshot)?;
    let mut active = ACTIVE.write();
    let current_at = active
        .fetched_at
        .as_deref()
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
        .map(|dt| dt.with_timezone(&chrono::Utc));
    if current_at.is_some_and(|cur| candidate_at <= cur) {
        return Err(ModelsDevRejection::NotNewer);
    }
    *active = Arc::new(snapshot);
    GENERATION.fetch_add(1, Ordering::AcqRel);
    Ok(())
}

/// Restores the bundled snapshot (tests).
pub fn reset_models_dev_catalog() {
    {
        let mut active = ACTIVE.write();
        *active = Arc::clone(&BUNDLED);
        GENERATION.fetch_add(1, Ordering::AcqRel);
    }
    LOADED_CACHES.lock().clear();
}

/// Trims a raw `https://models.dev/api.json` payload to the mapped providers and catalog fields.
pub fn parse_models_dev_api(
    raw: &str,
    fetched_at: String,
    etag: Option<String>,
) -> Result<ModelsDevSnapshot, String> {
    let payload: HashMap<String, Value> =
        serde_json::from_str(raw).map_err(|err| format!("invalid models.dev payload: {err}"))?;
    let mut providers = BTreeMap::new();
    for provider_id in mapped_models_dev_providers() {
        let Some(models) = payload
            .get(&provider_id)
            .and_then(|p| p.get("models"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        let models = models
            .values()
            .filter_map(|m| serde_json::from_value::<ModelsDevModel>(m.clone()).ok())
            .map(|m| (m.id.clone(), m))
            .collect();
        providers.insert(
            provider_id,
            ModelsDevProviderModels {
                models,
                lowercase_index: HashMap::new(),
            },
        );
    }
    Ok(ModelsDevSnapshot {
        source: MODELS_DEV_API_URL.to_owned(),
        fetched_at: Some(fetched_at),
        etag,
        providers,
    }
    .sanitize())
}

/// `~/.cowork/cache/models-dev.json`.
pub fn models_dev_cache_path(paths: &AiCoworkerPaths) -> PathBuf {
    paths.root_dir.join("cache").join("models-dev.json")
}

/// Reads the refreshed catalog cache; a missing or invalid file reads as `None`.
pub fn read_models_dev_cache_sync(paths: &AiCoworkerPaths) -> Option<ModelsDevSnapshot> {
    let path = models_dev_cache_path(paths);
    let raw = read_regular_file_to_string_bounded(&path, MAX_MODELS_DEV_CACHE_BYTES).ok()?;
    serde_json::from_str::<ModelsDevSnapshot>(&raw)
        .ok()
        .map(ModelsDevSnapshot::sanitize)
}

/// Atomically writes the refreshed catalog cache (`0600`).
pub fn write_models_dev_cache_sync(
    paths: &AiCoworkerPaths,
    snapshot: &ModelsDevSnapshot,
) -> std::io::Result<()> {
    let json = serde_json::to_string(snapshot).map_err(std::io::Error::other)?;
    crate::write_text_file_atomic(&models_dev_cache_path(paths), &json, Some(0o600))
        .map_err(std::io::Error::other)
}

/// Loads the cached refresh into the active catalog when it is valid and newer than the bundle.
pub fn load_models_dev_cache(paths: &AiCoworkerPaths) -> bool {
    read_models_dev_cache_sync(paths).is_some_and(|cache| install_models_dev_catalog(cache).is_ok())
}

/// Cache files [`ensure_models_dev_cache_loaded`] already read, with the `(mtime, len)` seen.
static LOADED_CACHES: LazyLock<parking_lot::Mutex<HashMap<PathBuf, CacheStamp>>> =
    LazyLock::new(Default::default);
type CacheStamp = (Option<std::time::SystemTime>, u64);

/// Server startup: installs the on-disk refresh cache under `paths` (no network) once per file
/// version. A missing, invalid or not-newer cache is ignored, so an older cache never replaces a
/// newer catalog already in effect; repeat calls for an unchanged file cost one `stat`.
/// Returns whether this call installed a catalog.
pub fn ensure_models_dev_cache_loaded(paths: &AiCoworkerPaths) -> bool {
    let path = models_dev_cache_path(paths);
    let Ok(meta) = std::fs::metadata(&path) else {
        return false;
    };
    let stamp = (meta.modified().ok(), meta.len());
    // Held across the load so a concurrent start of the same home waits for the install.
    let mut loaded = LOADED_CACHES.lock();
    if loaded.get(&path) == Some(&stamp) {
        return false;
    }
    loaded.insert(path, stamp);
    load_models_dev_cache(paths)
}

/// Whether `snapshot` was fetched less than [`MODELS_DEV_CACHE_TTL_MS`] before `now_ms`.
pub fn is_models_dev_cache_fresh(snapshot: &ModelsDevSnapshot, now_ms: i64) -> bool {
    snapshot
        .fetched_at
        .as_deref()
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .is_some_and(|at| {
            let age = now_ms - at.timestamp_millis();
            (0..MODELS_DEV_CACHE_TTL_MS).contains(&age)
        })
}

/// Whether the runtime refresh is disabled (`COWORK_MODELS_DEV_REFRESH=0|false|off|no`).
pub fn is_models_dev_refresh_disabled(env: &HashMap<String, String>) -> bool {
    env.get(MODELS_DEV_REFRESH_ENV).is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_snapshot_covers_every_mapped_provider() {
        let bundled = bundled_models_dev_catalog();
        assert!(validate_models_dev_catalog(&bundled).is_ok());
        assert!(bundled.fetched_at.is_some());
        for provider in ProviderName::ALL {
            if provider.spec().models_dev.is_some() {
                assert!(bundled.provider_models(provider).is_some(), "{provider:?}");
            }
        }
    }

    #[test]
    fn formats_knowledge_cutoffs() {
        assert_eq!(
            format_knowledge_cutoff("2026-01").as_deref(),
            Some("January 2026")
        );
        assert_eq!(
            format_knowledge_cutoff("2025-12-01").as_deref(),
            Some("December 01, 2025")
        );
        assert_eq!(format_knowledge_cutoff("2025-13"), None);
        assert_eq!(format_knowledge_cutoff("soon"), None);
    }

    fn model(json: Value) -> ModelsDevModel {
        serde_json::from_value::<ModelsDevModel>(json)
            .unwrap()
            .sanitize()
            .unwrap()
    }

    #[test]
    fn anthropic_toggle_becomes_none_and_budget_ladder_fills_toggle_only_models() {
        let adaptive = model(serde_json::json!({
            "id": "claude-x", "name": "Claude X", "reasoning": true,
            "reasoning_options": [{"type": "toggle"}, {"type": "effort", "values": ["low", "high", "max"]}]
        }));
        assert_eq!(
            transport_reasoning_efforts(ProviderName::Anthropic, &adaptive),
            Some(vec![
                "none".into(),
                "low".into(),
                "high".into(),
                "max".into()
            ])
        );
        let budgeted = model(serde_json::json!({
            "id": "claude-y", "name": "Claude Y", "reasoning": true,
            "reasoning_options": [{"type": "toggle"}]
        }));
        assert_eq!(
            transport_reasoning_efforts(ProviderName::Anthropic, &budgeted),
            Some(vec![
                "none".into(),
                "low".into(),
                "medium".into(),
                "high".into()
            ])
        );
        // Chat Completions gateways expose no ladder.
        assert_eq!(
            transport_reasoning_efforts(ProviderName::OpencodeZen, &adaptive),
            None
        );
    }

    #[test]
    fn sanitize_drops_unknown_efforts_bad_dates_and_bad_prices() {
        let m = model(serde_json::json!({
            "id": " gpt-x ", "name": "GPT X", "reasoning": true,
            "reasoning_options": [{"type": "effort", "values": ["low", "turbo", "low"]}, {"type": "weird"}],
            "knowledge": "last year", "release_date": "2026-01-02",
            "cost": {"input": -1, "output": 2},
            "limit": {"context": 0, "output": 1000}
        }));
        assert_eq!(m.id, "gpt-x");
        assert_eq!(m.effort_values(), vec!["low".to_string()]);
        assert_eq!(m.knowledge, None);
        assert_eq!(m.release_date.as_deref(), Some("2026-01-02"));
        assert_eq!(m.cost, None);
        assert_eq!(m.limit.as_ref().unwrap().context, None);
        assert_eq!(m.limit.as_ref().unwrap().output, Some(1000));
    }

    #[test]
    fn bedrock_lookup_strips_cross_region_prefix() {
        let mut snapshot = ModelsDevSnapshot::default();
        let mut models = BTreeMap::new();
        models.insert(
            "anthropic.claude-z".to_owned(),
            model(serde_json::json!({"id": "anthropic.claude-z", "name": "Claude Z"})),
        );
        snapshot.providers.insert(
            "amazon-bedrock".into(),
            ModelsDevProviderModels {
                models,
                ..Default::default()
            },
        );
        assert!(
            snapshot
                .model(ProviderName::Bedrock, "us.anthropic.claude-z")
                .is_some()
        );
        assert!(
            snapshot
                .model(ProviderName::Bedrock, "ANTHROPIC.CLAUDE-Z")
                .is_some()
        );
        assert!(
            snapshot
                .model(ProviderName::Anthropic, "anthropic.claude-z")
                .is_none()
        );
    }

    #[test]
    fn refreshed_catalog_must_be_complete_and_newer() {
        let mut stale = (*bundled_models_dev_catalog()).clone();
        assert_eq!(
            install_models_dev_catalog(stale.clone()),
            Err(ModelsDevRejection::NotNewer)
        );
        // STG-24 Witness A: timezone-offset timestamp earlier in UTC must be rejected even if
        // its raw string sorts lexicographically after the active `Z` timestamp.
        let bundled_utc = chrono::DateTime::parse_from_rfc3339(
            stale.fetched_at.as_deref().expect("bundled fetched_at"),
        )
        .expect("valid bundled fetched_at")
        .with_timezone(&chrono::Utc);
        let earlier_utc = bundled_utc - chrono::Duration::hours(1);
        let offset_plus_5 = chrono::FixedOffset::east_opt(5 * 3600).unwrap();
        let offset_str = earlier_utc.with_timezone(&offset_plus_5).to_rfc3339();
        assert!(
            offset_str.as_str() > stale.fetched_at.as_deref().unwrap(),
            "expected {offset_str} to sort lexicographically after {:?}",
            stale.fetched_at
        );
        let mut tz_downgrade = stale.clone();
        tz_downgrade.fetched_at = Some(offset_str);
        assert_eq!(
            install_models_dev_catalog(tz_downgrade),
            Err(ModelsDevRejection::NotNewer)
        );

        // STG-24 Witness B: malformed timestamp like "zzzz" must be rejected instead of
        // replacing the active catalog and permanently locking out future refreshes.
        let mut malformed_ts = stale.clone();
        malformed_ts.fetched_at = Some("zzzz".into());
        assert!(matches!(
            install_models_dev_catalog(malformed_ts),
            Err(ModelsDevRejection::Incomplete(_))
        ));

        stale.providers.clear();
        stale.fetched_at = Some("2999-01-01T00:00:00Z".into());
        assert!(matches!(
            install_models_dev_catalog(stale),
            Err(ModelsDevRejection::Incomplete(_))
        ));
    }

    #[test]
    fn parse_api_keeps_only_mapped_providers() {
        let raw = serde_json::json!({
            "anthropic": {"id": "anthropic", "models": {"claude-a": {"id": "claude-a", "name": "Claude A", "extra": 1}}},
            "unmapped": {"id": "unmapped", "models": {"m": {"id": "m", "name": "M"}}}
        })
        .to_string();
        let parsed = parse_models_dev_api(&raw, "2099-01-01T00:00:00Z".into(), None).unwrap();
        assert!(parsed.providers.contains_key("anthropic"));
        assert!(!parsed.providers.contains_key("unmapped"));
    }

    #[test]
    fn refresh_opt_out_env() {
        let mut env = HashMap::new();
        assert!(!is_models_dev_refresh_disabled(&env));
        env.insert(MODELS_DEV_REFRESH_ENV.into(), "off".into());
        assert!(is_models_dev_refresh_disabled(&env));
    }
    #[test]
    fn sanitized_snapshot_builds_lowercase_index_for_case_insensitive_lookup() {
        let mut snapshot = ModelsDevSnapshot::default();
        let mut models = BTreeMap::new();
        models.insert(
            "MiniMax-M3".to_owned(),
            model(serde_json::json!({"id": "MiniMax-M3", "name": "MiniMax M3"})),
        );
        snapshot.providers.insert(
            "minimax".into(),
            ModelsDevProviderModels {
                models,
                ..Default::default()
            },
        );
        let sanitized = snapshot.sanitize();
        let provider_models = sanitized.providers.get("minimax").unwrap();
        assert_eq!(
            provider_models
                .lowercase_index
                .get("minimax-m3")
                .map(String::as_str),
            Some("MiniMax-M3")
        );
        assert_eq!(
            sanitized
                .model(ProviderName::Minimax, "MINIMAX-M3")
                .map(|m| m.id.as_str()),
            Some("MiniMax-M3")
        );
        assert_eq!(
            sanitized
                .model(ProviderName::Minimax, "minimax-m3")
                .map(|m| m.id.as_str()),
            Some("MiniMax-M3")
        );
        assert!(sanitized.model(ProviderName::Minimax, "unknown").is_none());
    }

    #[test]
    fn read_models_dev_cache_sync_rejects_oversized_and_symlinked_files() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::get_ai_coworker_paths(Some(dir.path()), &HashMap::new());
        assert!(read_models_dev_cache_sync(&paths).is_none());

        let snapshot = ModelsDevSnapshot::default();
        write_models_dev_cache_sync(&paths, &snapshot).unwrap();
        assert!(read_models_dev_cache_sync(&paths).is_some());

        let cache_path = models_dev_cache_path(&paths);
        std::fs::File::create(&cache_path)
            .unwrap()
            .set_len(MAX_MODELS_DEV_CACHE_BYTES + 1)
            .unwrap();
        assert!(read_models_dev_cache_sync(&paths).is_none());

        #[cfg(unix)]
        {
            let outside = dir.path().join("outside.json");
            std::fs::write(&outside, serde_json::to_string(&snapshot).unwrap()).unwrap();
            std::fs::remove_file(&cache_path).unwrap();
            std::os::unix::fs::symlink(&outside, &cache_path).unwrap();
            assert!(read_models_dev_cache_sync(&paths).is_none());
        }
    }
}
