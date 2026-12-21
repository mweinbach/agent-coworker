use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use chrono::Utc;
use cowork_config::{AiCoworkerPaths, ProviderName, write_text_file_atomic};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::catalog::ProviderCatalogReasoning;
use crate::sse::{
    MAX_ERROR_BODY_BYTES, client_for_endpoint, read_body_capped, read_body_limited,
    validate_provider_endpoint_url,
};

/// Canonical Google Gemini `thinking_level` values in ascending order.
/// `"dynamic"` and `"none"` are never real Gemini 3+ `thinking_level` values.
pub const GOOGLE_THINKING_LEVELS: [&str; 5] = ["minimal", "low", "medium", "high", "xhigh"];

/// Relative path under `AiCoworkerPaths::root_dir` storing persisted probe results.
pub const GOOGLE_REASONING_CACHE_REL_PATH: &str = "cache/models/google-reasoning.json";

/// `ProviderCatalogModelEntry::runtime_options` key recording how reasoning efforts were resolved.
pub const GOOGLE_REASONING_SOURCE_OPTION_KEY: &str = "reasoningSource";
/// `ProviderCatalogModelEntry::runtime_options` key preserving explicit API `thinkingLevels`.
pub const GOOGLE_API_THINKING_LEVELS_OPTION_KEY: &str = "googleApiThinkingLevels";
/// `ProviderCatalogModelEntry::runtime_options` key preserving Google's `thinking` boolean flag.
pub const GOOGLE_API_THINKING_SUPPORTED_OPTION_KEY: &str = "googleApiThinkingSupported";

const PROBE_TTL_SUPPORTED_MS: i64 = 7 * 24 * 60 * 60 * 1000; // 7 days
const PROBE_TTL_UNAVAILABLE_MS: i64 = 60 * 60 * 1000; // 1 hour
const CACHE_SCHEMA_VERSION: u32 = 1;
const MAX_GLOBAL_IN_MEMORY_ENTRIES: usize = 512;
const MAX_GOOGLE_MODEL_METADATA_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Provenance of a resolved Gemini reasoning-effort configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GoogleReasoningSource {
    Probe,
    ProbeUnavailable,
    ModelsApiExplicit,
    ModelsApiNoThinking,
    ModelsDev,
    KnownTable,
    LegacyUnsupported,
    Fallback,
}

impl GoogleReasoningSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Probe => "probe",
            Self::ProbeUnavailable => "probe-unavailable",
            Self::ModelsApiExplicit => "models-api-explicit",
            Self::ModelsApiNoThinking => "models-api-no-thinking",
            Self::ModelsDev => "models-dev",
            Self::KnownTable => "known-table",
            Self::LegacyUnsupported => "legacy-unsupported",
            Self::Fallback => "fallback",
        }
    }
}

/// Result of resolving a Gemini model's supported `thinking_level`s and default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedGoogleReasoning {
    pub reasoning: Option<ProviderCatalogReasoning>,
    pub source: GoogleReasoningSource,
}

impl ResolvedGoogleReasoning {
    /// True when the model's reasoning levels came from the heuristic fallback and should be
    /// verified via live probing when the model is selected/enabled.
    pub fn needs_probe(&self) -> bool {
        self.source == GoogleReasoningSource::Fallback
    }
}

/// Thinking capability hint extracted from a Google `/v1beta/models` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoogleApiThinkingHint {
    ExplicitLevels(Vec<String>),
    NoThinking,
    Unknown { thinking_supported: Option<bool> },
}

/// Result of a live probe against Google's models/interactions endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoogleReasoningProbeOutcome {
    Updated,
    Unchanged,
    SkippedFresh,
    Inconclusive,
}

/// Classification of an error returned for a request carrying `thinking_level`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoogleThinkingErrorKind {
    UnsupportedLevel,
    ModelUnsupported,
    Unrelated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum CachedGoogleReasoningEntry {
    Supported {
        levels: Vec<String>,
        checked_at_ms: i64,
        expires_at_ms: i64,
    },
    NoThinking {
        checked_at_ms: i64,
        expires_at_ms: i64,
    },
    Unavailable {
        checked_at_ms: i64,
        expires_at_ms: i64,
    },
}

impl CachedGoogleReasoningEntry {
    fn is_fresh(&self, now_ms: i64) -> bool {
        let expires_at_ms = match self {
            Self::Supported { expires_at_ms, .. }
            | Self::NoThinking { expires_at_ms, .. }
            | Self::Unavailable { expires_at_ms, .. } => *expires_at_ms,
        };
        expires_at_ms > now_ms
    }

    fn matches_result(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Supported { levels: a, .. }, Self::Supported { levels: b, .. }) => a == b,
            (Self::NoThinking { .. }, Self::NoThinking { .. })
            | (Self::Unavailable { .. }, Self::Unavailable { .. }) => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GoogleReasoningCacheFile {
    #[serde(default = "default_cache_version")]
    version: u32,
    #[serde(default)]
    entries: BTreeMap<String, CachedGoogleReasoningEntry>,
    #[serde(default)]
    rejected_levels: BTreeMap<String, Vec<String>>,
}

fn default_cache_version() -> u32 {
    CACHE_SCHEMA_VERSION
}

impl Default for GoogleReasoningCacheFile {
    fn default() -> Self {
        Self {
            version: CACHE_SCHEMA_VERSION,
            entries: BTreeMap::new(),
            rejected_levels: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Default)]
struct RootCacheState {
    hydrated: bool,
    entries: BTreeMap<String, CachedGoogleReasoningEntry>,
    rejected_levels: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Default)]
struct GlobalCacheState {
    entries: HashMap<String, CachedGoogleReasoningEntry>,
    rejected_levels: HashMap<String, Vec<String>>,
}

#[derive(Debug, Default)]
struct GoogleReasoningMemoryCache {
    by_root: HashMap<PathBuf, RootCacheState>,
    global: GlobalCacheState,
}

static GOOGLE_REASONING_CACHE: OnceLock<cowork_config::sync::RwLock<GoogleReasoningMemoryCache>> =
    OnceLock::new();

fn memory_cache() -> &'static cowork_config::sync::RwLock<GoogleReasoningMemoryCache> {
    GOOGLE_REASONING_CACHE
        .get_or_init(|| cowork_config::sync::RwLock::new(GoogleReasoningMemoryCache::default()))
}

pub fn clear_google_reasoning_cache_for_tests() {
    let mut guard = memory_cache().write();
    guard.by_root.clear();
    guard.global.entries.clear();
    guard.global.rejected_levels.clear();
}

fn effective_google_base_url(base_url: Option<&str>) -> String {
    base_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| crate::default_inference_base_url(ProviderName::Google))
        .trim_end_matches('/')
        .to_string()
}

pub fn effective_google_base_url_key(base_url: Option<&str>) -> String {
    effective_google_base_url(base_url).to_ascii_lowercase()
}

fn normalize_google_model_id(model_id: &str) -> String {
    let lower = model_id.trim().to_ascii_lowercase();
    lower.strip_prefix("models/").unwrap_or(&lower).to_string()
}

fn cache_entry_key(base_url: Option<&str>, model_id: &str) -> String {
    format!(
        "{}\n{}",
        effective_google_base_url_key(base_url),
        normalize_google_model_id(model_id)
    )
}

fn cache_file_path(paths: &AiCoworkerPaths) -> PathBuf {
    paths.root_dir.join(GOOGLE_REASONING_CACHE_REL_PATH)
}

fn load_cache_file_from_disk(path: &Path) -> GoogleReasoningCacheFile {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return GoogleReasoningCacheFile::default();
    };
    let Ok(parsed) = serde_json::from_str::<GoogleReasoningCacheFile>(&raw) else {
        return GoogleReasoningCacheFile::default();
    };
    if parsed.version != CACHE_SCHEMA_VERSION {
        return GoogleReasoningCacheFile::default();
    }
    parsed
}

fn persist_cache_file(
    path: &Path,
    entries: &BTreeMap<String, CachedGoogleReasoningEntry>,
    rejected: &BTreeMap<String, Vec<String>>,
) {
    let file = GoogleReasoningCacheFile {
        version: CACHE_SCHEMA_VERSION,
        entries: entries.clone(),
        rejected_levels: rejected.clone(),
    };
    let Ok(json) = serde_json::to_string_pretty(&file) else {
        return;
    };
    let _ = write_text_file_atomic(path, &json, Some(0o600));
}

fn ensure_root_hydrated(guard: &mut GoogleReasoningMemoryCache, paths: &AiCoworkerPaths) {
    let root = &paths.root_dir;
    if guard.by_root.get(root).is_some_and(|s| s.hydrated) {
        return;
    }
    let disk = load_cache_file_from_disk(&cache_file_path(paths));
    let state = guard.by_root.entry(root.clone()).or_default();
    state.hydrated = true;
    state.entries = disk.entries;
    state.rejected_levels = disk.rejected_levels;
}

fn insert_global_entry(
    global: &mut GlobalCacheState,
    key: String,
    entry: CachedGoogleReasoningEntry,
) {
    if !global.entries.contains_key(&key) && global.entries.len() >= MAX_GLOBAL_IN_MEMORY_ENTRIES {
        let now = Utc::now().timestamp_millis();
        global.entries.retain(|_, v| v.is_fresh(now));
        if global.entries.len() >= MAX_GLOBAL_IN_MEMORY_ENTRIES {
            global.entries.clear();
        }
    }
    global.entries.insert(key, entry);
}

fn insert_global_rejected(global: &mut GlobalCacheState, key: String, level: &str) {
    if !global.rejected_levels.contains_key(&key)
        && global.rejected_levels.len() >= MAX_GLOBAL_IN_MEMORY_ENTRIES
    {
        global.rejected_levels.clear();
    }
    let list = global.rejected_levels.entry(key).or_default();
    if !list.iter().any(|existing| existing == level) {
        list.push(level.to_string());
    }
}

fn store_probe_entry(
    paths: &AiCoworkerPaths,
    key: &str,
    entry: CachedGoogleReasoningEntry,
    clear_rejected: bool,
) -> bool {
    let (changed, snapshot) = {
        let mut guard = memory_cache().write();
        ensure_root_hydrated(&mut guard, paths);
        let now = Utc::now().timestamp_millis();
        let state = guard.by_root.entry(paths.root_dir.clone()).or_default();
        let prev = state.entries.get(key);
        let changed = match prev {
            Some(old) if old.is_fresh(now) => !old.matches_result(&entry),
            _ => true,
        };
        state.entries.insert(key.to_string(), entry.clone());
        if clear_rejected {
            state.rejected_levels.remove(key);
        }
        let snapshot = (state.entries.clone(), state.rejected_levels.clone());
        insert_global_entry(&mut guard.global, key.to_string(), entry);
        if clear_rejected {
            guard.global.rejected_levels.remove(key);
        }
        (changed, snapshot)
    };
    persist_cache_file(&cache_file_path(paths), &snapshot.0, &snapshot.1);
    changed
}

fn canonicalize_thinking_level_token(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    let stripped = lower.strip_prefix("thinking_level_").unwrap_or(&lower);
    GOOGLE_THINKING_LEVELS
        .iter()
        .copied()
        .find(|&lvl| lvl == stripped)
}

fn canonicalize_levels<I, S>(raw: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut found = [false; GOOGLE_THINKING_LEVELS.len()];
    for item in raw {
        if let Some(canon) = canonicalize_thinking_level_token(item.as_ref())
            && let Some(idx) = GOOGLE_THINKING_LEVELS.iter().position(|&l| l == canon)
        {
            found[idx] = true;
        }
    }
    GOOGLE_THINKING_LEVELS
        .iter()
        .enumerate()
        .filter(|(idx, _)| found[*idx])
        .map(|(_, lvl)| (*lvl).to_string())
        .collect()
}

fn subtract_rejected(levels: Vec<String>, rejected: &[String]) -> Vec<String> {
    if rejected.is_empty() {
        return levels;
    }
    levels
        .into_iter()
        .filter(|lvl| !rejected.iter().any(|r| r == lvl))
        .collect()
}

/// Extracts explicit thinking-level metadata or `thinking: false` from a Google `/v1beta/models`
/// record (top-level or under `capabilities`).
pub fn extract_google_api_model_thinking(rec: &Value) -> GoogleApiThinkingHint {
    const LEVEL_KEYS: [&str; 4] = [
        "supportedThinkingLevels",
        "supported_thinking_levels",
        "thinkingLevels",
        "thinking_levels",
    ];
    let containers = [Some(rec), rec.get("capabilities")];
    for container in containers.into_iter().flatten() {
        let Some(obj) = container.as_object() else {
            continue;
        };
        for key in LEVEL_KEYS {
            let Some(arr) = obj.get(key).and_then(Value::as_array) else {
                continue;
            };
            let levels = canonicalize_levels(arr.iter().filter_map(Value::as_str));
            if !levels.is_empty() {
                return GoogleApiThinkingHint::ExplicitLevels(levels);
            }
        }
    }
    let thinking_supported = rec.get("thinking").and_then(Value::as_bool).or_else(|| {
        rec.pointer("/capabilities/thinking")
            .and_then(Value::as_bool)
    });
    if thinking_supported == Some(false) {
        return GoogleApiThinkingHint::NoThinking;
    }
    GoogleApiThinkingHint::Unknown { thinking_supported }
}

/// Reconstructs a preserved [`GoogleApiThinkingHint`] from `runtime_options` stored during
/// `/v1beta/models` discovery.
pub fn google_api_hint_from_runtime_options(
    ro: Option<&Map<String, Value>>,
) -> Option<GoogleApiThinkingHint> {
    let obj = ro?;
    if let Some(arr) = obj
        .get(GOOGLE_API_THINKING_LEVELS_OPTION_KEY)
        .and_then(Value::as_array)
    {
        let levels = canonicalize_levels(arr.iter().filter_map(Value::as_str));
        if !levels.is_empty() {
            return Some(GoogleApiThinkingHint::ExplicitLevels(levels));
        }
    }
    if let Some(supported) = obj
        .get(GOOGLE_API_THINKING_SUPPORTED_OPTION_KEY)
        .and_then(Value::as_bool)
    {
        return Some(if supported {
            GoogleApiThinkingHint::Unknown {
                thinking_supported: Some(true),
            }
        } else {
            GoogleApiThinkingHint::NoThinking
        });
    }
    None
}

/// Stamps `reasoningSource` (and any API thinking hint fields) onto `runtime_options`.
pub fn apply_google_reasoning_metadata(
    runtime_options: &mut Option<Map<String, Value>>,
    resolved: &ResolvedGoogleReasoning,
    api_hint: Option<&GoogleApiThinkingHint>,
) {
    let ro = runtime_options.get_or_insert_with(Map::new);
    ro.insert(
        GOOGLE_REASONING_SOURCE_OPTION_KEY.to_string(),
        Value::String(resolved.source.as_str().to_string()),
    );
    match api_hint {
        Some(GoogleApiThinkingHint::ExplicitLevels(levels)) if !levels.is_empty() => {
            ro.insert(
                GOOGLE_API_THINKING_LEVELS_OPTION_KEY.to_string(),
                Value::Array(levels.iter().cloned().map(Value::String).collect()),
            );
            ro.remove(GOOGLE_API_THINKING_SUPPORTED_OPTION_KEY);
        }
        Some(GoogleApiThinkingHint::NoThinking) => {
            ro.insert(
                GOOGLE_API_THINKING_SUPPORTED_OPTION_KEY.to_string(),
                Value::Bool(false),
            );
            ro.remove(GOOGLE_API_THINKING_LEVELS_OPTION_KEY);
        }
        Some(GoogleApiThinkingHint::Unknown {
            thinking_supported: Some(true),
        }) => {
            ro.insert(
                GOOGLE_API_THINKING_SUPPORTED_OPTION_KEY.to_string(),
                Value::Bool(true),
            );
            ro.remove(GOOGLE_API_THINKING_LEVELS_OPTION_KEY);
        }
        _ => {}
    }
}

fn is_legacy_non_thinking_level_model(lower_id: &str) -> bool {
    lower_id.starts_with("gemini-1.")
        || lower_id.starts_with("gemini-2.")
        || (lower_id.starts_with("gemini-pro") && lower_id != "gemini-pro-latest")
}

/// Exact documented Gemini thinking-level table (December 2026), returning `(levels, default)`.
fn known_google_thinking_table(lower_id: &str) -> Option<(&'static [&'static str], &'static str)> {
    if lower_id == "gemini-4-neon"
        || lower_id.starts_with("gemini-4-neon-")
        || lower_id == "gemini-4-hydrogen"
        || lower_id.starts_with("gemini-4-hydrogen-")
    {
        return Some((&["low", "medium", "high", "xhigh"], "high"));
    }
    if lower_id == "gemini-4-carbon"
        || lower_id.starts_with("gemini-4-carbon-")
        || lower_id == "gemini-4-argon"
        || lower_id.starts_with("gemini-4-argon-")
    {
        let def = if lower_id.contains("cyber") {
            "high"
        } else {
            "medium"
        };
        return Some((&["low", "medium", "high"], def));
    }
    if lower_id == "gemini-3.8-flash"
        || lower_id.starts_with("gemini-3.8-flash-")
        || lower_id == "gemini-3.7-flash"
        || lower_id.starts_with("gemini-3.7-flash-")
    {
        return Some((&["low", "medium", "high"], "medium"));
    }
    if matches!(lower_id, "gemini-3.6-flash" | "gemini-3.5-flash") {
        return Some((&["minimal", "low", "medium", "high"], "medium"));
    }
    if matches!(
        lower_id,
        "gemini-3.5-flash-lite" | "gemini-3.1-flash-lite" | "gemini-3.1-flash-lite-preview"
    ) {
        return Some((&["minimal", "low", "medium", "high"], "minimal"));
    }
    if lower_id == "gemini-3-flash-preview" {
        return Some((&["minimal", "low", "medium", "high"], "high"));
    }
    if matches!(
        lower_id,
        "gemini-3.1-pro-preview" | "gemini-3.1-pro-preview-customtools"
    ) {
        return Some((&["low", "medium", "high"], "high"));
    }
    if lower_id == "gemini-3-pro-preview" {
        return Some((&["low", "high"], "high"));
    }
    if matches!(lower_id, "gemini-nano-banana-3" | "gemini-nano-banana-2.1") {
        return Some((&["minimal", "medium", "high"], "medium"));
    }
    if matches!(
        lower_id,
        "gemini-3.1-flash-lite-image" | "gemini-3.1-flash-image"
    ) {
        return Some((&["minimal", "high"], "minimal"));
    }
    if lower_id == "gemini-3-pro-image" {
        return Some((&["high"], "high"));
    }
    if lower_id.starts_with("gemini-robotics-er-2") {
        return Some((&["minimal", "low", "medium", "high"], "high"));
    }
    if lower_id == "gemini-pro-latest" {
        return Some((&["low", "medium", "high"], "high"));
    }
    if lower_id == "gemini-flash-latest" {
        return Some((&["low", "medium", "high"], "medium"));
    }
    if lower_id == "gemini-flash-lite-latest" {
        return Some((&["minimal", "low", "medium", "high"], "minimal"));
    }
    None
}

fn fallback_google_thinking_levels(lower_id: &str) -> &'static [&'static str] {
    if lower_id.contains("flash-lite-image") || lower_id.contains("flash-image") {
        &["minimal", "high"]
    } else if lower_id.starts_with("gemini-4") || lower_id.starts_with("gemini-5") {
        &["low", "medium", "high"]
    } else if lower_id.contains("flash") {
        &["minimal", "low", "medium", "high"]
    } else {
        &["low", "medium", "high"]
    }
}

/// Picks the discrete default `thinking_level` for `model_id` within `levels` (never `"dynamic"`).
pub fn default_google_thinking_level(model_id: &str, levels: &[String]) -> String {
    if levels.is_empty() {
        return "medium".to_string();
    }
    let lower = normalize_google_model_id(model_id);
    let preferred = if let Some((_, def)) = known_google_thinking_table(&lower) {
        def
    } else if lower.contains("flash-lite") || lower.contains("flash-image") {
        "minimal"
    } else if lower.starts_with("gemini-4")
        || lower.starts_with("gemini-5")
        || lower.contains("pro")
        || lower.contains("robotics")
    {
        "high"
    } else {
        "medium"
    };
    for candidate in [preferred, "medium", "high", "low"] {
        if levels.iter().any(|l| l == candidate) {
            return candidate.to_string();
        }
    }
    levels[0].clone()
}

fn read_cached_state(
    paths: Option<&AiCoworkerPaths>,
    key: &str,
    now_ms: i64,
) -> (Option<CachedGoogleReasoningEntry>, Vec<String>) {
    if let Some(paths) = paths {
        let needs_hydrate = !memory_cache()
            .read()
            .by_root
            .get(&paths.root_dir)
            .is_some_and(|s| s.hydrated);
        if needs_hydrate {
            let mut guard = memory_cache().write();
            ensure_root_hydrated(&mut guard, paths);
        }
        let guard = memory_cache().read();
        let root_state = guard.by_root.get(&paths.root_dir);
        let entry = root_state
            .and_then(|s| s.entries.get(key))
            .filter(|e| e.is_fresh(now_ms))
            .cloned();
        let mut rejected = root_state
            .and_then(|s| s.rejected_levels.get(key))
            .cloned()
            .unwrap_or_default();
        if let Some(global_rej) = guard.global.rejected_levels.get(key) {
            for lvl in global_rej {
                if !rejected.iter().any(|r| r == lvl) {
                    rejected.push(lvl.clone());
                }
            }
        }
        (entry, rejected)
    } else {
        let guard = memory_cache().read();
        let entry = guard
            .global
            .entries
            .get(key)
            .filter(|e| e.is_fresh(now_ms))
            .cloned();
        let rejected = guard
            .global
            .rejected_levels
            .get(key)
            .cloned()
            .unwrap_or_default();
        (entry, rejected)
    }
}

fn build_reasoning(model_id: &str, levels: Vec<String>) -> Option<ProviderCatalogReasoning> {
    if levels.is_empty() {
        return None;
    }
    let default_effort = default_google_thinking_level(model_id, &levels);
    Some(ProviderCatalogReasoning {
        default_effort,
        available_efforts: levels,
    })
}

/// Resolves a Gemini model's supported `thinking_level`s and discrete default in priority order:
/// 1. Fresh live-probe cache entry
/// 2. Explicit `/v1beta/models` API hint (`ExplicitLevels` / `NoThinking`)
/// 3. Legacy non-`thinking_level` models (`gemini-1.*`, `gemini-2.*`, `gemini-pro*` except `-latest`)
/// 4. `models.dev` capabilities
/// 5. Exact documented Gemini model table
/// 6. Heuristic fallback (marks `needs_probe() == true`, unless a fresh 404 probe is cached)
pub fn resolve_google_model_reasoning(
    paths: Option<&AiCoworkerPaths>,
    base_url: Option<&str>,
    model_id: &str,
    api_hint: Option<&GoogleApiThinkingHint>,
) -> ResolvedGoogleReasoning {
    let lower_id = normalize_google_model_id(model_id);
    let key = cache_entry_key(base_url, &lower_id);
    let now_ms = Utc::now().timestamp_millis();
    let (cached_entry, rejected) = read_cached_state(paths, &key, now_ms);

    let mut probe_unavailable = false;
    // 1. Fresh probe cache entry.
    if let Some(entry) = cached_entry {
        match entry {
            CachedGoogleReasoningEntry::Supported { levels, .. } => {
                let filtered = subtract_rejected(canonicalize_levels(levels), &rejected);
                return ResolvedGoogleReasoning {
                    reasoning: build_reasoning(&lower_id, filtered),
                    source: GoogleReasoningSource::Probe,
                };
            }
            CachedGoogleReasoningEntry::NoThinking { .. } => {
                return ResolvedGoogleReasoning {
                    reasoning: None,
                    source: GoogleReasoningSource::Probe,
                };
            }
            CachedGoogleReasoningEntry::Unavailable { .. } => {
                probe_unavailable = true;
            }
        }
    }

    // 2. Explicit `/v1beta/models` hint.
    if let Some(hint) = api_hint {
        match hint {
            GoogleApiThinkingHint::ExplicitLevels(levels) => {
                let filtered = subtract_rejected(canonicalize_levels(levels), &rejected);
                if !filtered.is_empty() {
                    return ResolvedGoogleReasoning {
                        reasoning: build_reasoning(&lower_id, filtered),
                        source: GoogleReasoningSource::ModelsApiExplicit,
                    };
                }
            }
            GoogleApiThinkingHint::NoThinking => {
                return ResolvedGoogleReasoning {
                    reasoning: None,
                    source: GoogleReasoningSource::ModelsApiNoThinking,
                };
            }
            GoogleApiThinkingHint::Unknown { .. } => {}
        }
    }

    // 3. Legacy non-`thinking_level` models (`gemini-1.*`, `gemini-2.*`, `gemini-pro*` except `gemini-pro-latest`).
    if is_legacy_non_thinking_level_model(&lower_id) {
        return ResolvedGoogleReasoning {
            reasoning: None,
            source: GoogleReasoningSource::LegacyUnsupported,
        };
    }

    // 4. `models.dev`.
    if let Some(caps) =
        cowork_config::models_dev::model_capabilities(ProviderName::Google, &lower_id)
    {
        if !caps.supports_reasoning {
            return ResolvedGoogleReasoning {
                reasoning: None,
                source: GoogleReasoningSource::ModelsDev,
            };
        }
        let levels = subtract_rejected(canonicalize_levels(caps.effort_values), &rejected);
        if !levels.is_empty() {
            return ResolvedGoogleReasoning {
                reasoning: build_reasoning(&lower_id, levels),
                source: GoogleReasoningSource::ModelsDev,
            };
        }
    }

    // 5. Exact documented Gemini model table.
    if let Some((table_levels, _)) = known_google_thinking_table(&lower_id) {
        let levels = subtract_rejected(canonicalize_levels(table_levels), &rejected);
        return ResolvedGoogleReasoning {
            reasoning: build_reasoning(&lower_id, levels),
            source: GoogleReasoningSource::KnownTable,
        };
    }

    // 5b. Non-thinking Gemini media families (e.g. Omni video-generation models) should not be
    // treated as reasoning models by the generic `*flash*` heuristic fallback unless an explicit
    // API hint or probe above opted them in.
    if lower_id.starts_with("gemini-omni") {
        return ResolvedGoogleReasoning {
            reasoning: None,
            source: GoogleReasoningSource::KnownTable,
        };
    }

    // 6. Heuristic fallback for unlisted Gemini 3+/4+/5+/EAP/custom models.
    let levels = subtract_rejected(
        canonicalize_levels(fallback_google_thinking_levels(&lower_id)),
        &rejected,
    );
    ResolvedGoogleReasoning {
        reasoning: build_reasoning(&lower_id, levels),
        source: if probe_unavailable {
            GoogleReasoningSource::ProbeUnavailable
        } else {
            GoogleReasoningSource::Fallback
        },
    }
}

/// Convenience helper returning only the resolved [`ProviderCatalogReasoning`].
pub fn google_reasoning_for_model(
    paths: Option<&AiCoworkerPaths>,
    base_url: Option<&str>,
    model_id: &str,
) -> Option<ProviderCatalogReasoning> {
    resolve_google_model_reasoning(paths, base_url, model_id, None).reasoning
}

/// Convenience helper returning the accepted `thinking_level` values for `google_interactions`.
pub fn google_thinking_levels_for_model(base_url: Option<&str>, model_id: &str) -> Vec<String> {
    resolve_google_model_reasoning(None, base_url, model_id, None)
        .reasoning
        .map(|r| r.available_efforts)
        .unwrap_or_default()
}

type DirtyCacheSnapshot = (
    PathBuf,
    BTreeMap<String, CachedGoogleReasoningEntry>,
    BTreeMap<String, Vec<String>>,
);

/// Records a runtime-rejected `thinking_level` returned by Google's API for `(base_url, model_id)`
/// and strips it from any matching cached entry.
pub fn record_rejected_google_thinking_level(base_url: Option<&str>, model_id: &str, level: &str) {
    let Some(canon) = canonicalize_thinking_level_token(level) else {
        return;
    };
    let key = cache_entry_key(base_url, model_id);
    let mut dirty_roots: Vec<DirtyCacheSnapshot> = Vec::new();
    {
        let mut guard = memory_cache().write();
        insert_global_rejected(&mut guard.global, key.clone(), canon);
        if let Some(entry) = guard.global.entries.get_mut(&key)
            && let CachedGoogleReasoningEntry::Supported { levels, .. } = entry
        {
            levels.retain(|l| l != canon);
            if levels.is_empty() {
                let (checked_at_ms, expires_at_ms) = match entry {
                    CachedGoogleReasoningEntry::Supported {
                        checked_at_ms,
                        expires_at_ms,
                        ..
                    } => (*checked_at_ms, *expires_at_ms),
                    _ => (0, 0),
                };
                *entry = CachedGoogleReasoningEntry::NoThinking {
                    checked_at_ms,
                    expires_at_ms,
                };
            }
        }
        for (root, state) in &mut guard.by_root {
            let mut touched = false;
            if let Some(entry) = state.entries.get_mut(&key) {
                touched = true;
                if let CachedGoogleReasoningEntry::Supported { levels, .. } = entry {
                    levels.retain(|l| l != canon);
                    if levels.is_empty() {
                        let (checked_at_ms, expires_at_ms) = match entry {
                            CachedGoogleReasoningEntry::Supported {
                                checked_at_ms,
                                expires_at_ms,
                                ..
                            } => (*checked_at_ms, *expires_at_ms),
                            _ => (0, 0),
                        };
                        *entry = CachedGoogleReasoningEntry::NoThinking {
                            checked_at_ms,
                            expires_at_ms,
                        };
                    }
                }
            }
            if touched {
                let list = state.rejected_levels.entry(key.clone()).or_default();
                if !list.iter().any(|r| r == canon) {
                    list.push(canon.to_string());
                }
                dirty_roots.push((
                    root.clone(),
                    state.entries.clone(),
                    state.rejected_levels.clone(),
                ));
            }
        }
    }
    for (root, entries, rejected) in dirty_roots {
        persist_cache_file(
            &root.join(GOOGLE_REASONING_CACHE_REL_PATH),
            &entries,
            &rejected,
        );
    }
}

fn contains_whole_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let needle_bytes = needle.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let end = abs + needle_bytes.len();
        let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let after_ok = end >= bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Classifies a Google HTTP 400 or stream error to distinguish thinking-level rejections from
/// unrelated argument errors so unrelated 400s never drop valid thinking levels.
pub fn classify_google_thinking_error(
    status: Option<u16>,
    code: Option<&str>,
    message: &str,
    level: &str,
) -> GoogleThinkingErrorKind {
    let status_allows = match status {
        Some(400) => true,
        Some(_) => return GoogleThinkingErrorKind::Unrelated,
        None => match code.map(|c| c.trim().to_ascii_lowercase()) {
            None => true,
            Some(ref c) => matches!(
                c.as_str(),
                "invalid_argument"
                    | "invalid_request"
                    | "bad_request"
                    | "failed_precondition"
                    | "400"
            ),
        },
    };
    if !status_allows {
        return GoogleThinkingErrorKind::Unrelated;
    }

    let lower_msg = message.to_ascii_lowercase();
    if !lower_msg.contains("thinking") {
        return GoogleThinkingErrorKind::Unrelated;
    }

    let lower_level = level.trim().to_ascii_lowercase();
    let mentions_specific_level = (!lower_level.is_empty()
        && contains_whole_word(&lower_msg, &lower_level))
        || GOOGLE_THINKING_LEVELS
            .iter()
            .any(|lvl| contains_whole_word(&lower_msg, lvl));

    const MODEL_UNSUPPORTED_PHRASES: [&str; 8] = [
        "thinking_level is not supported",
        "thinking level is not supported",
        "thinking is not supported",
        "does not support thinking",
        "thinking_level is not available",
        "thinking level is not available",
        "thinking not supported",
        "cannot use thinking",
    ];
    if !mentions_specific_level
        && MODEL_UNSUPPORTED_PHRASES
            .iter()
            .any(|phrase| lower_msg.contains(phrase))
    {
        return GoogleThinkingErrorKind::ModelUnsupported;
    }

    const LEVEL_REJECTION_PHRASES: [&str; 8] = [
        "unsupported",
        "not supported",
        "invalid",
        "must be one of",
        "allowed",
        "unknown",
        "not allowed",
        "not available",
    ];
    if LEVEL_REJECTION_PHRASES
        .iter()
        .any(|phrase| lower_msg.contains(phrase))
    {
        return GoogleThinkingErrorKind::UnsupportedLevel;
    }

    GoogleThinkingErrorKind::Unrelated
}

fn extract_google_error_fields(raw_body: &str) -> (Option<String>, String) {
    if let Ok(val) = serde_json::from_str::<Value>(raw_body) {
        let err_obj = val.get("error").and_then(Value::as_object);
        let code = err_obj
            .and_then(|e| e.get("status").or_else(|| e.get("code")))
            .and_then(|v| {
                v.as_str()
                    .map(ToOwned::to_owned)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .or_else(|| {
                val.get("status")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            });
        let msg = err_obj
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .or_else(|| val.get("message").and_then(Value::as_str))
            .unwrap_or(raw_body);
        let combined = if msg == raw_body {
            raw_body.to_string()
        } else {
            format!("{msg} {raw_body}")
        };
        return (code, combined);
    }
    (None, raw_body.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LevelProbeResult {
    Supported,
    UnsupportedLevel,
    ModelUnsupported,
    ModelNotFound,
    Inconclusive,
}

fn build_google_model_url(base_url: Option<&str>, model_id: &str) -> String {
    let raw = effective_google_base_url(base_url);
    let models_base = if raw.ends_with("/models") {
        raw
    } else if raw.ends_with("/v1beta") || raw.ends_with("/v1") || raw.ends_with("/v1alpha") {
        format!("{raw}/models")
    } else {
        format!("{raw}/v1beta/models")
    };
    let encoded_model: String = url::form_urlencoded::byte_serialize(model_id.as_bytes()).collect();
    format!("{models_base}/{encoded_model}")
}

fn build_google_interactions_url(base_url: Option<&str>) -> String {
    let raw = effective_google_base_url(base_url);
    if raw.ends_with("/v1beta") || raw.ends_with("/v1alpha") {
        format!("{raw}/interactions")
    } else if let Some(stripped) = raw.strip_suffix("/models") {
        format!("{stripped}/interactions")
    } else {
        format!("{raw}/v1beta/interactions")
    }
}

async fn probe_single_thinking_level(
    client: &reqwest::Client,
    interactions_url: &str,
    api_key: &str,
    model_id: &str,
    level: &str,
    timeout: Duration,
) -> LevelProbeResult {
    if validate_provider_endpoint_url(interactions_url).is_err() {
        return LevelProbeResult::Inconclusive;
    }
    let Ok(client) = client_for_endpoint(interactions_url, client) else {
        return LevelProbeResult::Inconclusive;
    };
    let body = json!({
        "model": model_id,
        "input": ".",
        "store": false,
        "stream": false,
        "generation_config": {
            "thinking_level": level,
            "max_output_tokens": 1,
        },
    });
    let resp = match client
        .post(interactions_url)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json")
        .header("x-goog-api-key", api_key)
        .json(&body)
        .timeout(timeout)
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return LevelProbeResult::Inconclusive,
    };

    let status = resp.status().as_u16();
    let text = read_body_capped(resp, MAX_ERROR_BODY_BYTES).await;
    match status {
        200..=299 => {
            if let Ok(val) = serde_json::from_str::<Value>(&text)
                && val
                    .get("status")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case("failed"))
            {
                let (code, msg) = extract_google_error_fields(&text);
                return match classify_google_thinking_error(Some(400), code.as_deref(), &msg, level)
                {
                    GoogleThinkingErrorKind::ModelUnsupported => LevelProbeResult::ModelUnsupported,
                    GoogleThinkingErrorKind::UnsupportedLevel => LevelProbeResult::UnsupportedLevel,
                    GoogleThinkingErrorKind::Unrelated => LevelProbeResult::Inconclusive,
                };
            }
            LevelProbeResult::Supported
        }
        400 => {
            let (code, msg) = extract_google_error_fields(&text);
            match classify_google_thinking_error(Some(400), code.as_deref(), &msg, level) {
                GoogleThinkingErrorKind::ModelUnsupported => LevelProbeResult::ModelUnsupported,
                GoogleThinkingErrorKind::UnsupportedLevel => LevelProbeResult::UnsupportedLevel,
                GoogleThinkingErrorKind::Unrelated => LevelProbeResult::Inconclusive,
            }
        }
        404 => {
            let lower = text.to_ascii_lowercase();
            if lower.contains("not_found") || lower.contains("not found") || lower.contains("model")
            {
                LevelProbeResult::ModelNotFound
            } else {
                LevelProbeResult::Inconclusive
            }
        }
        _ => LevelProbeResult::Inconclusive,
    }
}

/// Probes Google's `/v1beta/models/{model}` metadata endpoint and, if needed, sends minimal
/// stateless `POST /v1beta/interactions` probes across all 5 canonical `thinking_level` values.
///
/// Results are cached in memory and persisted atomically to `cache/models/google-reasoning.json`.
pub async fn probe_google_model_reasoning_efforts(
    paths: &AiCoworkerPaths,
    client: &reqwest::Client,
    base_url: Option<&str>,
    api_key: &str,
    model_id: &str,
    timeout: Duration,
    force_refresh: bool,
) -> GoogleReasoningProbeOutcome {
    let key_str = api_key.trim();
    let norm_model = normalize_google_model_id(model_id);
    if key_str.is_empty() || norm_model.is_empty() {
        return GoogleReasoningProbeOutcome::Inconclusive;
    }
    if is_legacy_non_thinking_level_model(&norm_model) {
        return GoogleReasoningProbeOutcome::SkippedFresh;
    }

    let model_url = build_google_model_url(base_url, &norm_model);
    let interactions_url = build_google_interactions_url(base_url);
    if validate_provider_endpoint_url(&model_url).is_err()
        || validate_provider_endpoint_url(&interactions_url).is_err()
    {
        return GoogleReasoningProbeOutcome::Inconclusive;
    }

    let entry_key = cache_entry_key(base_url, &norm_model);
    let now_ms = Utc::now().timestamp_millis();
    if !force_refresh
        && read_cached_state(Some(paths), &entry_key, now_ms)
            .0
            .is_some()
    {
        return GoogleReasoningProbeOutcome::SkippedFresh;
    }

    let Ok(request_client) = client_for_endpoint(&model_url, client) else {
        return GoogleReasoningProbeOutcome::Inconclusive;
    };
    let client = &request_client;

    // Step 1: Check `GET /v1beta/models/{encoded_model}` metadata.
    let get_resp = match client
        .get(&model_url)
        .header(ACCEPT, "application/json")
        .header("x-goog-api-key", key_str)
        .timeout(timeout)
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return GoogleReasoningProbeOutcome::Inconclusive,
    };

    let get_status = get_resp.status().as_u16();
    match get_status {
        200..=299 => {
            if let Ok(body) =
                read_body_limited(get_resp, MAX_GOOGLE_MODEL_METADATA_BODY_BYTES).await
                && let Ok(json_val) = serde_json::from_slice::<Value>(&body)
            {
                match extract_google_api_model_thinking(&json_val) {
                    GoogleApiThinkingHint::ExplicitLevels(levels) => {
                        let checked = Utc::now().timestamp_millis();
                        let entry = CachedGoogleReasoningEntry::Supported {
                            levels,
                            checked_at_ms: checked,
                            expires_at_ms: checked + PROBE_TTL_SUPPORTED_MS,
                        };
                        let changed = store_probe_entry(paths, &entry_key, entry, true);
                        return if changed {
                            GoogleReasoningProbeOutcome::Updated
                        } else {
                            GoogleReasoningProbeOutcome::Unchanged
                        };
                    }
                    GoogleApiThinkingHint::NoThinking => {
                        let checked = Utc::now().timestamp_millis();
                        let entry = CachedGoogleReasoningEntry::NoThinking {
                            checked_at_ms: checked,
                            expires_at_ms: checked + PROBE_TTL_SUPPORTED_MS,
                        };
                        let changed = store_probe_entry(paths, &entry_key, entry, true);
                        return if changed {
                            GoogleReasoningProbeOutcome::Updated
                        } else {
                            GoogleReasoningProbeOutcome::Unchanged
                        };
                    }
                    GoogleApiThinkingHint::Unknown { .. } => {}
                }
            }
        }
        404 => {
            let checked = Utc::now().timestamp_millis();
            let entry = CachedGoogleReasoningEntry::Unavailable {
                checked_at_ms: checked,
                expires_at_ms: checked + PROBE_TTL_UNAVAILABLE_MS,
            };
            let changed = store_probe_entry(paths, &entry_key, entry, false);
            return if changed {
                GoogleReasoningProbeOutcome::Updated
            } else {
                GoogleReasoningProbeOutcome::Unchanged
            };
        }
        401 | 403 | 429 | 500..=599 => {
            return GoogleReasoningProbeOutcome::Inconclusive;
        }
        _ => {}
    }

    // Step 2: Probe `POST /v1beta/interactions` — fail fast on `"low"` first.
    let low_res = probe_single_thinking_level(
        client,
        &interactions_url,
        key_str,
        &norm_model,
        "low",
        timeout,
    )
    .await;

    match low_res {
        LevelProbeResult::ModelNotFound => {
            let checked = Utc::now().timestamp_millis();
            let entry = CachedGoogleReasoningEntry::Unavailable {
                checked_at_ms: checked,
                expires_at_ms: checked + PROBE_TTL_UNAVAILABLE_MS,
            };
            let changed = store_probe_entry(paths, &entry_key, entry, false);
            return if changed {
                GoogleReasoningProbeOutcome::Updated
            } else {
                GoogleReasoningProbeOutcome::Unchanged
            };
        }
        LevelProbeResult::ModelUnsupported => {
            let checked = Utc::now().timestamp_millis();
            let entry = CachedGoogleReasoningEntry::NoThinking {
                checked_at_ms: checked,
                expires_at_ms: checked + PROBE_TTL_SUPPORTED_MS,
            };
            let changed = store_probe_entry(paths, &entry_key, entry, true);
            return if changed {
                GoogleReasoningProbeOutcome::Updated
            } else {
                GoogleReasoningProbeOutcome::Unchanged
            };
        }
        LevelProbeResult::Inconclusive => return GoogleReasoningProbeOutcome::Inconclusive,
        LevelProbeResult::Supported | LevelProbeResult::UnsupportedLevel => {}
    }

    let (min_res, med_res, high_res, xhigh_res) = tokio::join!(
        probe_single_thinking_level(
            client,
            &interactions_url,
            key_str,
            &norm_model,
            "minimal",
            timeout
        ),
        probe_single_thinking_level(
            client,
            &interactions_url,
            key_str,
            &norm_model,
            "medium",
            timeout
        ),
        probe_single_thinking_level(
            client,
            &interactions_url,
            key_str,
            &norm_model,
            "high",
            timeout
        ),
        probe_single_thinking_level(
            client,
            &interactions_url,
            key_str,
            &norm_model,
            "xhigh",
            timeout
        ),
    );

    let all_results = [
        ("minimal", min_res),
        ("low", low_res),
        ("medium", med_res),
        ("high", high_res),
        ("xhigh", xhigh_res),
    ];

    if all_results
        .iter()
        .any(|(_, r)| *r == LevelProbeResult::ModelNotFound)
    {
        let checked = Utc::now().timestamp_millis();
        let entry = CachedGoogleReasoningEntry::Unavailable {
            checked_at_ms: checked,
            expires_at_ms: checked + PROBE_TTL_UNAVAILABLE_MS,
        };
        let changed = store_probe_entry(paths, &entry_key, entry, false);
        return if changed {
            GoogleReasoningProbeOutcome::Updated
        } else {
            GoogleReasoningProbeOutcome::Unchanged
        };
    }

    if all_results
        .iter()
        .any(|(_, r)| *r == LevelProbeResult::ModelUnsupported)
    {
        let checked = Utc::now().timestamp_millis();
        let entry = CachedGoogleReasoningEntry::NoThinking {
            checked_at_ms: checked,
            expires_at_ms: checked + PROBE_TTL_SUPPORTED_MS,
        };
        let changed = store_probe_entry(paths, &entry_key, entry, true);
        return if changed {
            GoogleReasoningProbeOutcome::Updated
        } else {
            GoogleReasoningProbeOutcome::Unchanged
        };
    }

    if all_results
        .iter()
        .any(|(_, r)| *r == LevelProbeResult::Inconclusive)
    {
        return GoogleReasoningProbeOutcome::Inconclusive;
    }

    let supported: Vec<String> = all_results
        .iter()
        .filter(|(_, res)| *res == LevelProbeResult::Supported)
        .map(|(lvl, _)| (*lvl).to_string())
        .collect();
    let checked = Utc::now().timestamp_millis();
    let entry = if supported.is_empty() {
        CachedGoogleReasoningEntry::NoThinking {
            checked_at_ms: checked,
            expires_at_ms: checked + PROBE_TTL_SUPPORTED_MS,
        }
    } else {
        CachedGoogleReasoningEntry::Supported {
            levels: supported,
            checked_at_ms: checked,
            expires_at_ms: checked + PROBE_TTL_SUPPORTED_MS,
        }
    };
    let changed = store_probe_entry(paths, &entry_key, entry, true);
    if changed {
        GoogleReasoningProbeOutcome::Updated
    } else {
        GoogleReasoningProbeOutcome::Unchanged
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::extract::{Path as AxumPath, State};
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use cowork_config::get_ai_coworker_paths;
    use tempfile::TempDir;

    use super::*;

    fn isolated_paths() -> (TempDir, AiCoworkerPaths) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = get_ai_coworker_paths(Some(dir.path()), &HashMap::new());
        (dir, paths)
    }

    #[test]
    fn no_gemini_model_advertises_or_defaults_to_dynamic() {
        let (_tmp, paths) = isolated_paths();
        let models = [
            "gemini-4-neon",
            "gemini-4-neon-exp",
            "gemini-4-hydrogen",
            "gemini-4-hydrogen-preview",
            "gemini-4-carbon",
            "gemini-4-carbon-cyber",
            "gemini-4-argon",
            "gemini-4-argon-cyber",
            "gemini-3.8-flash",
            "gemini-3.8-flash-001",
            "gemini-3.7-flash",
            "gemini-3.6-flash",
            "gemini-3.5-flash",
            "gemini-3.5-flash-lite",
            "gemini-3.1-flash-lite",
            "gemini-3.1-flash-lite-preview",
            "gemini-3-flash-preview",
            "gemini-3.1-pro-preview",
            "gemini-3.1-pro-preview-customtools",
            "gemini-3-pro-preview",
            "gemini-nano-banana-3",
            "gemini-nano-banana-2.1",
            "gemini-3.1-flash-lite-image",
            "gemini-3.1-flash-image",
            "gemini-3-pro-image",
            "gemini-robotics-er-2-preview",
            "gemini-pro-latest",
            "gemini-flash-latest",
            "gemini-flash-lite-latest",
            "gemini-4-example-b-eap",
            "gemini-5-alpha",
            "gemini-unlisted-flash-preview",
            "gemini-unlisted-model",
        ];
        for id in models {
            let resolved = resolve_google_model_reasoning(Some(&paths), None, id, None);
            let r = resolved
                .reasoning
                .unwrap_or_else(|| panic!("expected reasoning for {id}"));
            assert_ne!(
                r.default_effort, "dynamic",
                "{id} defaulted to dynamic: {r:?}"
            );
            assert!(
                !r.available_efforts
                    .iter()
                    .any(|e| e == "dynamic" || e == "none"),
                "{id} advertised dynamic/none: {r:?}"
            );
            assert!(
                r.available_efforts.contains(&r.default_effort),
                "{id} default {} not in {:?}",
                r.default_effort,
                r.available_efforts
            );
        }
    }

    #[test]
    fn known_table_and_models_dev_match_documented_ladders() {
        let (_tmp, paths) = isolated_paths();
        let cases: Vec<(&str, &[&str], &str)> = vec![
            ("gemini-4-neon", &["low", "medium", "high", "xhigh"], "high"),
            (
                "gemini-4-neon-001",
                &["low", "medium", "high", "xhigh"],
                "high",
            ),
            (
                "gemini-4-hydrogen",
                &["low", "medium", "high", "xhigh"],
                "high",
            ),
            ("gemini-4-carbon", &["low", "medium", "high"], "medium"),
            ("gemini-4-carbon-cyber", &["low", "medium", "high"], "high"),
            ("gemini-4-argon", &["low", "medium", "high"], "medium"),
            (
                "gemini-4-argon-cyber-preview",
                &["low", "medium", "high"],
                "high",
            ),
            ("gemini-3.8-flash", &["low", "medium", "high"], "medium"),
            ("gemini-3.7-flash", &["low", "medium", "high"], "medium"),
            (
                "gemini-3.6-flash",
                &["minimal", "low", "medium", "high"],
                "medium",
            ),
            (
                "gemini-3.5-flash",
                &["minimal", "low", "medium", "high"],
                "medium",
            ),
            (
                "gemini-3.5-flash-lite",
                &["minimal", "low", "medium", "high"],
                "minimal",
            ),
            (
                "gemini-3.1-flash-lite",
                &["minimal", "low", "medium", "high"],
                "minimal",
            ),
            (
                "gemini-3.1-flash-lite-preview",
                &["minimal", "low", "medium", "high"],
                "minimal",
            ),
            (
                "gemini-3-flash-preview",
                &["minimal", "low", "medium", "high"],
                "high",
            ),
            ("gemini-3.1-pro-preview", &["low", "medium", "high"], "high"),
            ("gemini-3-pro-preview", &["low", "high"], "high"),
            (
                "gemini-nano-banana-3",
                &["minimal", "medium", "high"],
                "medium",
            ),
            (
                "gemini-nano-banana-2.1",
                &["minimal", "medium", "high"],
                "medium",
            ),
            (
                "gemini-3.1-flash-lite-image",
                &["minimal", "high"],
                "minimal",
            ),
            ("gemini-3.1-flash-image", &["minimal", "high"], "minimal"),
            (
                "gemini-robotics-er-2-preview",
                &["minimal", "low", "medium", "high"],
                "high",
            ),
            ("gemini-pro-latest", &["low", "medium", "high"], "high"),
            ("gemini-flash-latest", &["low", "medium", "high"], "medium"),
            (
                "gemini-flash-lite-latest",
                &["minimal", "low", "medium", "high"],
                "minimal",
            ),
        ];
        for (id, expected_levels, expected_default) in cases {
            let resolved = resolve_google_model_reasoning(Some(&paths), None, id, None);
            let r = resolved.reasoning.as_ref().expect(id);
            let got: Vec<&str> = r.available_efforts.iter().map(String::as_str).collect();
            assert_eq!(got.as_slice(), expected_levels, "{id} levels mismatch");
            assert_eq!(r.default_effort, expected_default, "{id} default mismatch");
            assert!(!resolved.needs_probe(), "{id} should not need probe");
        }

        // Legacy models never advertise `thinking_level`, while `gemini-pro-latest` does.
        for legacy in [
            "gemini-1.5-pro",
            "gemini-2.0-flash",
            "gemini-2.5-pro",
            "gemini-2.5-flash",
            "gemini-pro",
            "gemini-pro-vision",
        ] {
            let resolved = resolve_google_model_reasoning(Some(&paths), None, legacy, None);
            assert_eq!(resolved.reasoning, None, "{legacy} must be None");
            assert_eq!(resolved.source, GoogleReasoningSource::LegacyUnsupported);
            assert!(!resolved.needs_probe());
        }

        // Unlisted Gemini 4 EAP falls back to low/medium/high default high and needs probing.
        let example_b =
            resolve_google_model_reasoning(Some(&paths), None, "gemini-4-example-b-eap", None);
        assert_eq!(example_b.source, GoogleReasoningSource::Fallback);
        assert!(example_b.needs_probe());
        assert_eq!(
            example_b.reasoning,
            Some(ProviderCatalogReasoning {
                default_effort: "high".into(),
                available_efforts: vec!["low".into(), "medium".into(), "high".into()],
            })
        );
    }

    #[test]
    fn api_hints_and_corrupt_cache_behave_correctly() {
        let (_tmp, paths) = isolated_paths();
        let cache_path = cache_file_path(&paths);
        std::fs::create_dir_all(cache_path.parent().unwrap()).unwrap();
        std::fs::write(&cache_path, "{ not valid json").unwrap();

        let no_think = extract_google_api_model_thinking(&json!({ "thinking": false }));
        assert_eq!(no_think, GoogleApiThinkingHint::NoThinking);
        let r_none = resolve_google_model_reasoning(
            Some(&paths),
            None,
            "gemini-4-custom-nothink",
            Some(&no_think),
        );
        assert_eq!(r_none.reasoning, None);
        assert_eq!(r_none.source, GoogleReasoningSource::ModelsApiNoThinking);
        assert!(!r_none.needs_probe());

        let explicit = extract_google_api_model_thinking(&json!({
            "capabilities": {
                "supportedThinkingLevels": ["THINKING_LEVEL_XHIGH", "dynamic", "low", "none", "high"]
            }
        }));
        assert_eq!(
            explicit,
            GoogleApiThinkingHint::ExplicitLevels(vec![
                "low".into(),
                "high".into(),
                "xhigh".into()
            ])
        );
        let r_exp = resolve_google_model_reasoning(
            Some(&paths),
            None,
            "gemini-4-custom-explicit",
            Some(&explicit),
        );
        assert_eq!(r_exp.source, GoogleReasoningSource::ModelsApiExplicit);
        assert!(!r_exp.needs_probe());
        assert_eq!(
            r_exp.reasoning,
            Some(ProviderCatalogReasoning {
                default_effort: "high".into(),
                available_efforts: vec!["low".into(), "high".into(), "xhigh".into()],
            })
        );
    }

    #[test]
    fn error_classifier_distinguishes_level_model_and_unrelated_errors() {
        assert_eq!(
            classify_google_thinking_error(
                Some(400),
                Some("INVALID_ARGUMENT"),
                "Thinking level MINIMAL is not supported for this model.",
                "minimal"
            ),
            GoogleThinkingErrorKind::UnsupportedLevel
        );
        assert_eq!(
            classify_google_thinking_error(
                Some(400),
                Some("INVALID_ARGUMENT"),
                "thinking_level is not supported for this model.",
                "low"
            ),
            GoogleThinkingErrorKind::ModelUnsupported
        );
        assert_eq!(
            classify_google_thinking_error(
                Some(400),
                Some("INVALID_ARGUMENT"),
                "This model does not support thinking.",
                "low"
            ),
            GoogleThinkingErrorKind::ModelUnsupported
        );
        assert_eq!(
            classify_google_thinking_error(
                Some(400),
                Some("INVALID_ARGUMENT"),
                "Invalid argument: max_output_tokens must be positive.",
                "low"
            ),
            GoogleThinkingErrorKind::Unrelated
        );
        assert_eq!(
            classify_google_thinking_error(
                Some(429),
                Some("RESOURCE_EXHAUSTED"),
                "Thinking level minimal is not supported",
                "minimal"
            ),
            GoogleThinkingErrorKind::Unrelated
        );
    }

    #[derive(Clone, Default)]
    struct MockGoogleState {
        get_hits: Arc<AtomicUsize>,
        post_hits: Arc<AtomicUsize>,
    }

    async fn mock_get_model(
        State(st): State<MockGoogleState>,
        AxumPath(model): AxumPath<String>,
    ) -> impl IntoResponse {
        st.get_hits.fetch_add(1, Ordering::SeqCst);
        match model.as_str() {
            "gemini-4-example-b-eap" => (
                StatusCode::OK,
                Json(json!({ "name": "models/gemini-4-example-b-eap", "thinking": true })),
            ),
            "gemini-4-nothink-eap" => (
                StatusCode::OK,
                Json(json!({ "name": "models/gemini-4-nothink-eap", "thinking": false })),
            ),
            "gemini-4-explicit-eap" => (
                StatusCode::OK,
                Json(json!({
                    "name": "models/gemini-4-explicit-eap",
                    "supportedThinkingLevels": ["low", "medium", "xhigh"]
                })),
            ),
            "gemini-4-example-a-eap" => (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": { "code": 404, "message": "Model not found" } })),
            ),
            "gemini-4-bad400-eap" => (
                StatusCode::OK,
                Json(json!({ "name": "models/gemini-4-bad400-eap", "thinking": true })),
            ),
            "gemini-4-ratelimit-eap" => (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({ "error": { "code": 429, "message": "Rate limited" } })),
            ),
            _ => (
                StatusCode::OK,
                Json(json!({ "name": format!("models/{model}"), "thinking": true })),
            ),
        }
    }

    async fn mock_post_interactions(
        State(st): State<MockGoogleState>,
        Json(body): Json<Value>,
    ) -> impl IntoResponse {
        st.post_hits.fetch_add(1, Ordering::SeqCst);
        let model = body["model"].as_str().unwrap_or_default();
        let level = body["generation_config"]["thinking_level"]
            .as_str()
            .unwrap_or_default();
        match (model, level) {
            ("gemini-4-example-b-eap", "minimal") => (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "code": 400,
                        "status": "INVALID_ARGUMENT",
                        "message": "Thinking level MINIMAL is not supported for this model."
                    }
                })),
            ),
            ("gemini-4-example-b-eap", _) => (
                StatusCode::OK,
                Json(json!({ "id": "int_1", "status": "incomplete" })),
            ),
            ("gemini-4-bad400-eap", _) => (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "code": 400,
                        "status": "INVALID_ARGUMENT",
                        "message": "Invalid value for max_output_tokens: must be >= 16."
                    }
                })),
            ),
            _ => (
                StatusCode::OK,
                Json(json!({ "id": "int_ok", "status": "incomplete" })),
            ),
        }
    }

    async fn start_mock_google() -> (String, MockGoogleState, tokio::task::JoinHandle<()>) {
        let st = MockGoogleState::default();
        let app = Router::new()
            .route("/v1beta/models/{model}", get(mock_get_model))
            .route("/v1beta/interactions", post(mock_post_interactions))
            .with_state(st.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), st, handle)
    }

    #[tokio::test]
    async fn live_probe_caches_example_b_handles_hints_404_and_inconclusive() {
        let (_tmp, paths) = isolated_paths();
        let (base_url, st, srv) = start_mock_google().await;
        let client = crate::sse::build_http_client().unwrap();
        let timeout = Duration::from_secs(3);

        // 1. gemini-4-example-b-eap: probes all 5 levels, caches low/medium/high/xhigh, persists to disk.
        let outcome = probe_google_model_reasoning_efforts(
            &paths,
            &client,
            Some(&base_url),
            "test-key",
            "gemini-4-example-b-eap",
            timeout,
            false,
        )
        .await;
        assert_eq!(outcome, GoogleReasoningProbeOutcome::Updated);
        assert_eq!(st.get_hits.load(Ordering::SeqCst), 1);
        assert_eq!(st.post_hits.load(Ordering::SeqCst), 5);

        let resolved = resolve_google_model_reasoning(
            Some(&paths),
            Some(&base_url),
            "gemini-4-example-b-eap",
            None,
        );
        assert_eq!(resolved.source, GoogleReasoningSource::Probe);
        assert!(!resolved.needs_probe());
        assert_eq!(
            resolved.reasoning,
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
            google_thinking_levels_for_model(Some(&base_url), "gemini-4-example-b-eap"),
            vec!["low", "medium", "high", "xhigh"]
        );

        // File exists on disk with 0600 permissions on unix.
        let cache_path = cache_file_path(&paths);
        assert!(cache_path.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&cache_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Subsequent call hits cache without extra HTTP calls.
        let second = probe_google_model_reasoning_efforts(
            &paths,
            &client,
            Some(&base_url),
            "test-key",
            "gemini-4-example-b-eap",
            timeout,
            false,
        )
        .await;
        assert_eq!(second, GoogleReasoningProbeOutcome::SkippedFresh);
        assert_eq!(st.get_hits.load(Ordering::SeqCst), 1);
        assert_eq!(st.post_hits.load(Ordering::SeqCst), 5);

        // Runtime rejection strips the rejected level from both global and root caches.
        record_rejected_google_thinking_level(Some(&base_url), "gemini-4-example-b-eap", "xhigh");
        assert_eq!(
            google_thinking_levels_for_model(Some(&base_url), "gemini-4-example-b-eap"),
            vec!["low", "medium", "high"]
        );
        assert_eq!(
            resolve_google_model_reasoning(
                Some(&paths),
                Some(&base_url),
                "gemini-4-example-b-eap",
                None
            )
            .reasoning
            .unwrap()
            .available_efforts,
            vec!["low", "medium", "high"]
        );

        // 2. GET /models returning `thinking: false` short-circuits without POST /interactions.
        let posts_before = st.post_hits.load(Ordering::SeqCst);
        let nothink_out = probe_google_model_reasoning_efforts(
            &paths,
            &client,
            Some(&base_url),
            "test-key",
            "gemini-4-nothink-eap",
            timeout,
            false,
        )
        .await;
        assert_eq!(nothink_out, GoogleReasoningProbeOutcome::Updated);
        assert_eq!(st.post_hits.load(Ordering::SeqCst), posts_before);
        let nt_res = resolve_google_model_reasoning(
            Some(&paths),
            Some(&base_url),
            "gemini-4-nothink-eap",
            None,
        );
        assert_eq!(nt_res.source, GoogleReasoningSource::Probe);
        assert_eq!(nt_res.reasoning, None);

        // 3. GET /models returning explicit supportedThinkingLevels short-circuits without POST.
        let exp_out = probe_google_model_reasoning_efforts(
            &paths,
            &client,
            Some(&base_url),
            "test-key",
            "gemini-4-explicit-eap",
            timeout,
            false,
        )
        .await;
        assert_eq!(exp_out, GoogleReasoningProbeOutcome::Updated);
        assert_eq!(st.post_hits.load(Ordering::SeqCst), posts_before);
        assert_eq!(
            google_thinking_levels_for_model(Some(&base_url), "gemini-4-explicit-eap"),
            vec!["low", "medium", "xhigh"]
        );

        // 4. 404 aborts after 1 GET and caches Unavailable (no re-probe needed).
        let example_a_out = probe_google_model_reasoning_efforts(
            &paths,
            &client,
            Some(&base_url),
            "test-key",
            "gemini-4-example-a-eap",
            timeout,
            false,
        )
        .await;
        assert_eq!(example_a_out, GoogleReasoningProbeOutcome::Updated);
        assert_eq!(st.post_hits.load(Ordering::SeqCst), posts_before);
        let example_a_res = resolve_google_model_reasoning(
            Some(&paths),
            Some(&base_url),
            "gemini-4-example-a-eap",
            None,
        );
        assert_eq!(
            example_a_res.source,
            GoogleReasoningSource::ProbeUnavailable
        );
        assert!(!example_a_res.needs_probe());

        // 5. Unrelated 400 returns Inconclusive and does NOT cache.
        let bad_out = probe_google_model_reasoning_efforts(
            &paths,
            &client,
            Some(&base_url),
            "test-key",
            "gemini-4-bad400-eap",
            timeout,
            false,
        )
        .await;
        assert_eq!(bad_out, GoogleReasoningProbeOutcome::Inconclusive);
        assert_eq!(
            resolve_google_model_reasoning(
                Some(&paths),
                Some(&base_url),
                "gemini-4-bad400-eap",
                None
            )
            .source,
            GoogleReasoningSource::Fallback
        );

        // 6. 429 returns Inconclusive and does NOT cache.
        let rl_out = probe_google_model_reasoning_efforts(
            &paths,
            &client,
            Some(&base_url),
            "test-key",
            "gemini-4-ratelimit-eap",
            timeout,
            false,
        )
        .await;
        assert_eq!(rl_out, GoogleReasoningProbeOutcome::Inconclusive);
        assert_eq!(
            resolve_google_model_reasoning(
                Some(&paths),
                Some(&base_url),
                "gemini-4-ratelimit-eap",
                None
            )
            .source,
            GoogleReasoningSource::Fallback
        );

        srv.abort();
    }

    #[tokio::test]
    async fn google_reasoning_probe_rejects_invalid_endpoints_and_accepts_loopback() {
        let (_dir, paths) = isolated_paths();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let app = Router::new().fallback(move || {
            let hits = Arc::clone(&hits_clone);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                StatusCode::UNAUTHORIZED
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
        let userinfo_url = format!("http://user:pass@127.0.0.1:{port}");
        for bad in [
            "http://api.example.com",
            "http://127.0.0.2:8080",
            userinfo_url.as_str(),
            "https://user:pass@generativelanguage.googleapis.com",
        ] {
            assert_eq!(
                probe_google_model_reasoning_efforts(
                    &paths,
                    &proxied_client,
                    Some(bad),
                    "test-key",
                    "gemini-4-endpoint-guard",
                    timeout,
                    true,
                )
                .await,
                GoogleReasoningProbeOutcome::Inconclusive,
                "{bad}"
            );
            assert_eq!(
                probe_single_thinking_level(
                    &proxied_client,
                    bad,
                    "test-key",
                    "gemini-4-endpoint-guard",
                    "low",
                    timeout,
                )
                .await,
                LevelProbeResult::Inconclusive,
                "{bad}"
            );
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        let loopback_url = format!("http://127.0.0.1:{port}");
        assert_eq!(
            probe_google_model_reasoning_efforts(
                &paths,
                &proxied_client,
                Some(&loopback_url),
                "test-key",
                "gemini-4-endpoint-guard",
                timeout,
                true,
            )
            .await,
            GoogleReasoningProbeOutcome::Inconclusive
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let interactions_url = format!("{loopback_url}/v1beta/interactions");
        assert_eq!(
            probe_single_thinking_level(
                &proxied_client,
                &interactions_url,
                "test-key",
                "gemini-4-endpoint-guard",
                "low",
                timeout,
            )
            .await,
            LevelProbeResult::Inconclusive
        );
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        server.abort();
    }
}
