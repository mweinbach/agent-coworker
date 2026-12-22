use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::lmstudio::resolve_lmstudio_discovery_endpoint;
use crate::models_dev::{
    ModelCapabilities, ModelsDevSnapshot, is_listable_catalog_model, models_dev_catalog,
    models_dev_catalog_generation,
};
use crate::paths::{AiCoworkerPaths, get_ai_coworker_paths};
use crate::providers::{ChildModelRoutingMode, ProviderName};
use crate::stores::{
    CachedModelDiscoveryModel, parse_connection_store_json, read_custom_model_store_sync,
    read_model_discovery_cache_sync,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportedModel {
    pub id: String,
    pub provider: ProviderName,
    pub display_name: String,
    pub knowledge_cutoff: String,
    pub supports_image_input: bool,
    pub prompt_template: String,
    #[serde(default)]
    pub provider_options_defaults: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supported_reasoning_efforts: Option<Vec<String>>,
    pub is_default: bool,
    /// Where the entry came from (local overlay or models.dev only); never serialized.
    #[serde(skip)]
    pub origin: ModelOrigin,
}

/// Provenance of a registry entry (`crate::models_dev` layering).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelOrigin {
    /// Listed by models.dev only: no `config/models/<provider>/*.json` overlay curates it.
    pub catalog_only: bool,
    /// models.dev `family` (`claude-opus`, `gpt`, …).
    pub family: Option<String>,
    /// models.dev ISO release date.
    pub release_date: Option<String>,
    /// Optional `modelsDevId` declared by a renamed overlay so `layer_catalog_models` does not
    /// emit a duplicate catalog-only entry for the same underlying models.dev model.
    pub models_dev_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ModelRegistry {
    by_key: HashMap<String, SupportedModel>,
    defaults: HashMap<ProviderName, SupportedModel>,
}

pub fn legacy_model_alias(provider: ProviderName, model_id: &str) -> Option<&'static str> {
    match (provider, model_id.trim()) {
        (ProviderName::Openai, "gpt-5.1" | "gpt-5.2-codex") => Some("gpt-5.4"),
        (
            ProviderName::CodexCli,
            "gpt-5-codex" | "gpt-5.1" | "gpt-5.1-codex" | "gpt-5.1-codex-max"
            | "gpt-5.1-codex-mini" | "gpt-5.2-codex",
        ) => Some("gpt-5.4"),
        (ProviderName::Google, "gemini-3-pro-preview") => {
            Some("gemini-3.1-pro-preview-customtools")
        }
        (ProviderName::Google, "gemini-3.1-flash-lite-preview") => Some("gemini-3.1-flash-lite"),
        _ => None,
    }
}

/// The provider's fallback default model (`defaultModel` in `config/providers.json`), used when
/// the bundled registry has no default for it.
pub fn fallback_default_model_id(provider: ProviderName) -> &'static str {
    provider.spec().default_model.as_str()
}

fn fallback_supported_model(provider: ProviderName, id: &str) -> SupportedModel {
    SupportedModel {
        id: id.to_string(),
        provider,
        display_name: id.to_string(),
        knowledge_cutoff: "End of May 2025".to_string(),
        supports_image_input: matches!(
            provider,
            ProviderName::Google
                | ProviderName::Openai
                | ProviderName::Anthropic
                | ProviderName::CodexCli
                | ProviderName::ClaudeSdk
                | ProviderName::AntigravityAcp
        ),
        prompt_template: "default".to_string(),
        provider_options_defaults: Map::new(),
        supported_reasoning_efforts: None,
        is_default: true,
        origin: ModelOrigin::default(),
    }
}

/// Placeholder metadata for a Bedrock model ID absent from the bundled
/// manifests (inference-profile ARNs, newly released foundation models, …).
/// Matches `buildBedrockPlaceholderMetadata` in the TypeScript
/// `config/models/bedrock/`: the ID is used verbatim, with conservative
/// capabilities (no image input) and the shared `system.md` prompt template.
fn bedrock_placeholder_model(id: &str) -> SupportedModel {
    SupportedModel {
        id: id.to_string(),
        provider: ProviderName::Bedrock,
        display_name: id.to_string(),
        knowledge_cutoff: "Unknown".to_string(),
        supports_image_input: false,
        prompt_template: "system.md".to_string(),
        provider_options_defaults: Map::new(),
        supported_reasoning_efforts: None,
        is_default: false,
        origin: ModelOrigin::default(),
    }
}

/// Placeholder metadata for a non-bundled model ID the resolver accepts.
fn placeholder_supported_model(provider: ProviderName, id: &str) -> SupportedModel {
    match provider {
        ProviderName::Bedrock => bedrock_placeholder_model(id),
        _ => fallback_supported_model(provider, id),
    }
}

/// One `config/models/<provider>/<model>.json` file: a thin local overlay on top of the models.dev
/// catalog (`crate::models_dev`). Only `id` and `provider` are required; every omitted field is
/// filled from models.dev (display name, knowledge cutoff, image input, reasoning ladder) or a
/// conservative default. Fields that are present always win, so an overlay is also how a wrong
/// models.dev value is corrected.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelOverlay {
    pub id: String,
    pub provider: ProviderName,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub knowledge_cutoff: Option<String>,
    #[serde(default)]
    pub supports_image_input: Option<bool>,
    #[serde(default)]
    pub prompt_template: Option<String>,
    #[serde(default)]
    pub provider_options_defaults: Option<Map<String, Value>>,
    #[serde(default)]
    pub supported_reasoning_efforts: Option<Vec<String>>,
    #[serde(default)]
    pub is_default: Option<bool>,
    /// models.dev model id when it differs from `id`.
    #[serde(default)]
    pub models_dev_id: Option<String>,
}

/// Resolves an overlay against the models.dev catalog (overlay fields win).
pub fn resolve_model_overlay(overlay: ModelOverlay, catalog: &ModelsDevSnapshot) -> SupportedModel {
    let provider = overlay.provider;
    let caps = catalog.capabilities(
        provider,
        overlay.models_dev_id.as_deref().unwrap_or(&overlay.id),
    );
    let base = placeholder_supported_model(provider, &overlay.id);
    SupportedModel {
        display_name: overlay
            .display_name
            .or_else(|| caps.as_ref().map(|c| c.display_name.clone()))
            .unwrap_or_else(|| overlay.id.clone()),
        knowledge_cutoff: overlay
            .knowledge_cutoff
            .or_else(|| caps.as_ref().and_then(|c| c.knowledge_cutoff.clone()))
            .unwrap_or_else(|| "Unknown".to_owned()),
        supports_image_input: overlay
            .supports_image_input
            .or_else(|| caps.as_ref().map(|c| c.supports_image_input))
            .unwrap_or(false),
        prompt_template: overlay.prompt_template.unwrap_or(base.prompt_template),
        provider_options_defaults: overlay.provider_options_defaults.unwrap_or_default(),
        supported_reasoning_efforts: overlay.supported_reasoning_efforts.or_else(|| {
            caps.as_ref()
                .and_then(|c| c.supported_reasoning_efforts.clone())
        }),
        is_default: overlay.is_default.unwrap_or(false),
        origin: ModelOrigin {
            catalog_only: false,
            family: caps.as_ref().and_then(|c| c.family.clone()),
            release_date: caps.as_ref().and_then(|c| c.release_date.clone()),
            models_dev_id: overlay.models_dev_id,
        },
        id: overlay.id,
        provider,
    }
}

/// Keeps `effort` when the ladder allows it, else the closest sensible choice.
fn clamp_default_effort(effort: &str, ladder: &[String]) -> Option<String> {
    if ladder.is_empty() || ladder.iter().any(|e| e == effort) {
        return Some(effort.to_owned());
    }
    ["high", "medium", "xhigh", "low"]
        .into_iter()
        .find(|e| ladder.iter().any(|l| l == e))
        .map(str::to_owned)
        .or_else(|| ladder.iter().find(|e| *e != "none").cloned())
}

/// A registry entry for a models.dev model without a local overlay: placeholder metadata filled
/// from models.dev, the prompt template of the newest curated model of the same family, and the
/// provider default model's `providerOptionsDefaults` reduced to what the model supports.
fn catalog_only_model(
    provider: ProviderName,
    caps: &ModelCapabilities,
    curated: &[SupportedModel],
) -> SupportedModel {
    let base = placeholder_supported_model(provider, &caps.id);
    let family_template = caps.family.as_deref().and_then(|family| {
        curated
            .iter()
            .filter(|m| m.origin.family.as_deref() == Some(family))
            .max_by(|a, b| a.origin.release_date.cmp(&b.origin.release_date))
            .map(|m| m.prompt_template.clone())
    });
    let provider_defaults = curated
        .iter()
        .find(|m| m.is_default)
        .map(|m| m.provider_options_defaults.clone())
        .unwrap_or_default();
    let mut defaults = placeholder_provider_option_defaults(
        provider,
        &caps.id,
        &provider_defaults,
        Some(caps.supports_reasoning),
    );
    if let Some(ladder) = caps.supported_reasoning_efforts.as_deref() {
        for key in ["reasoningEffort", "effort"] {
            let clamped = defaults
                .get(key)
                .and_then(Value::as_str)
                .map(|effort| clamp_default_effort(effort, ladder));
            match clamped {
                Some(Some(effort)) => {
                    defaults.insert(key.to_owned(), Value::String(effort));
                }
                Some(None) => {
                    defaults.remove(key);
                }
                None => {}
            }
        }
    }
    SupportedModel {
        display_name: caps.display_name.clone(),
        knowledge_cutoff: caps
            .knowledge_cutoff
            .clone()
            .unwrap_or_else(|| "Unknown".to_owned()),
        supports_image_input: caps.supports_image_input,
        prompt_template: family_template.unwrap_or(base.prompt_template),
        provider_options_defaults: defaults,
        supported_reasoning_efforts: caps.supported_reasoning_efforts.clone(),
        is_default: false,
        origin: ModelOrigin {
            catalog_only: true,
            family: caps.family.clone(),
            release_date: caps.release_date.clone(),
            models_dev_id: None,
        },
        id: caps.id.clone(),
        provider,
    }
}

/// Layers the models.dev catalog under resolved overlays: the curated overlays first, then every
/// listable models.dev model of each provider (`modelsDev.listModels`) that no overlay covers.
pub fn layer_catalog_models(
    curated: Vec<SupportedModel>,
    catalog: &ModelsDevSnapshot,
) -> Vec<SupportedModel> {
    let mut out = curated;
    for provider in ProviderName::ALL {
        let Some(models) = catalog.provider_models(provider) else {
            continue;
        };
        let provider_curated: Vec<SupportedModel> = out
            .iter()
            .filter(|m| m.provider == provider)
            .cloned()
            .collect();
        let mut covered: HashSet<String> = HashSet::with_capacity(provider_curated.len() * 2);
        for m in &provider_curated {
            covered.insert(m.id.to_ascii_lowercase());
            if let Some(md_id) = m.origin.models_dev_id.as_deref() {
                covered.insert(md_id.to_ascii_lowercase());
            }
        }
        for model in models.values() {
            if !is_listable_catalog_model(provider, model)
                || covered.contains(&model.id.to_ascii_lowercase())
                || legacy_model_alias(provider, &model.id).is_some()
            {
                continue;
            }
            let caps = ModelCapabilities::from_models_dev(provider, model);
            out.push(catalog_only_model(provider, &caps, &provider_curated));
        }
    }
    out
}

/// Parses every overlay under `models_root/<provider>/*.json` (sorted), failing on the first
/// unreadable, invalid, misplaced (directory != provider), or duplicate `(provider, id)` file.
pub fn read_model_overlays_strict(
    models_root: &Path,
) -> std::result::Result<Vec<ModelOverlay>, String> {
    let mut provider_dirs: Vec<PathBuf> = fs::read_dir(models_root)
        .map_err(|err| {
            format!(
                "Failed to read model registry directory {}: {err}",
                models_root.display()
            )
        })?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    provider_dirs.sort();
    let mut overlays = Vec::new();
    let mut seen: HashSet<(ProviderName, String)> = HashSet::new();
    for dir in provider_dirs {
        let dir_name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)
            .map_err(|err| {
                format!(
                    "Failed to read provider model directory {}: {err}",
                    dir.display()
                )
            })?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
            .collect();
        files.sort();
        for path in files {
            let raw = fs::read_to_string(&path).map_err(|err| {
                format!("Failed to read model manifest {}: {err}", path.display())
            })?;
            let overlay: ModelOverlay = serde_json::from_str(&raw)
                .map_err(|err| format!("Invalid model manifest {}: {err}", path.display()))?;
            if overlay.provider.as_str() != dir_name {
                return Err(format!(
                    "Model manifest {} declares provider {:?} inside directory {:?}",
                    path.display(),
                    overlay.provider.as_str(),
                    dir_name
                ));
            }
            let dedup_key = (overlay.provider, overlay.id.to_ascii_lowercase());
            if !seen.insert(dedup_key) {
                return Err(format!(
                    "Duplicate model manifest for ({}, {}) at {}",
                    overlay.provider.as_str(),
                    overlay.id,
                    path.display()
                ));
            }
            overlays.push(overlay);
        }
    }
    Ok(overlays)
}

/// Lenient variant of [`read_model_overlays_strict`]: invalid, misplaced, or duplicate files are
/// skipped in deterministic sorted path order.
fn read_model_overlays_lenient(models_root: &Path) -> Vec<ModelOverlay> {
    let Ok(provider_dirs_iter) = fs::read_dir(models_root) else {
        return Vec::new();
    };
    let mut provider_dirs: Vec<PathBuf> = provider_dirs_iter
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    provider_dirs.sort();
    let mut overlays = Vec::new();
    let mut seen: HashSet<(ProviderName, String)> = HashSet::new();
    for dir in provider_dirs {
        let Some(dir_name) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Ok(files_iter) = fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = files_iter
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
            .collect();
        files.sort();
        for path in files {
            let Some(overlay) = fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<ModelOverlay>(&raw).ok())
            else {
                continue;
            };
            if overlay.provider.as_str() != dir_name {
                continue;
            }
            let dedup_key = (overlay.provider, overlay.id.to_ascii_lowercase());
            if !seen.insert(dedup_key) {
                continue;
            }
            overlays.push(overlay);
        }
    }
    overlays.sort_by(|a, b| (a.provider.as_str(), &a.id).cmp(&(b.provider.as_str(), &b.id)));
    overlays
}

/// The layered registry under `built_in_dir`: resolved `config/models` overlays followed by the
/// models.dev-only models. Invalid overlay files are skipped.
pub fn load_bundled_models(built_in_dir: &Path) -> Vec<SupportedModel> {
    let catalog = models_dev_catalog();
    let curated = read_model_overlays_lenient(&built_in_dir.join("config").join("models"))
        .into_iter()
        .map(|o| resolve_model_overlay(o, &catalog))
        .collect();
    layer_catalog_models(curated, &catalog)
}

/// [`load_bundled_models`] for one provider: curated overlays (default first, then by id),
/// then models.dev-only models by id.
pub fn load_bundled_models_for(built_in_dir: &Path, provider: ProviderName) -> Vec<SupportedModel> {
    let reg = ModelRegistry::shared(built_in_dir);
    let mut models: Vec<SupportedModel> = reg
        .models()
        .filter(|m| m.provider == provider)
        .cloned()
        .collect();
    models.sort_by(|a, b| {
        a.origin
            .catalog_only
            .cmp(&b.origin.catalog_only)
            .then_with(|| b.is_default.cmp(&a.is_default))
            .then_with(|| a.id.cmp(&b.id))
    });
    models
}

/// Model ids a catalog enables before the user sets preferences: every curated overlay, plus the
/// newest models.dev-only model of each family a curated model belongs to when it was released
/// after that family's newest curated model (so `claude-opus-5-5` shows up once
/// `claude-opus-4-8` is curated, without enabling every model a provider lists).
pub fn default_enabled_model_ids(models: &[SupportedModel]) -> HashSet<String> {
    let mut enabled: HashSet<String> = models
        .iter()
        .filter(|m| !m.origin.catalog_only)
        .map(|m| m.id.clone())
        .collect();
    let mut newest_curated: HashMap<(ProviderName, &str), &str> = HashMap::new();
    for m in models.iter().filter(|m| !m.origin.catalog_only) {
        if let (Some(family), Some(date)) =
            (m.origin.family.as_deref(), m.origin.release_date.as_deref())
        {
            let entry = newest_curated.entry((m.provider, family)).or_insert(date);
            if date > *entry {
                *entry = date;
            }
        }
    }
    let mut successors: HashMap<(ProviderName, &str), &SupportedModel> = HashMap::new();
    for m in models.iter().filter(|m| m.origin.catalog_only) {
        let (Some(family), Some(date)) =
            (m.origin.family.as_deref(), m.origin.release_date.as_deref())
        else {
            continue;
        };
        let Some(curated_date) = newest_curated.get(&(m.provider, family)) else {
            continue;
        };
        if date <= *curated_date {
            continue;
        }
        let slot = successors.entry((m.provider, family)).or_insert(m);
        if (date, m.id.as_str())
            < (
                slot.origin.release_date.as_deref().unwrap_or_default(),
                slot.id.as_str(),
            )
        {
            continue;
        }
        *slot = m;
    }
    enabled.extend(successors.values().map(|m| m.id.clone()));
    enabled
}

impl ModelRegistry {
    /// The layered registry (`config/models` overlays on the models.dev catalog) under
    /// `built_in_dir`; see [`load_bundled_models`].
    pub fn load_from_builtin_dir(built_in_dir: &Path) -> Self {
        Self::from_models(load_bundled_models(built_in_dir))
    }

    /// [`Self::load_from_builtin_dir`], cached per `built_in_dir` and rebuilt once after each
    /// models.dev catalog install, so long-lived callers see refreshed capabilities. Holders of
    /// an earlier `Arc` keep the registry they started with.
    pub fn shared(built_in_dir: &Path) -> std::sync::Arc<Self> {
        type SharedRegistries = HashMap<PathBuf, (u64, std::sync::Arc<ModelRegistry>)>;
        static SHARED: std::sync::LazyLock<crate::sync::RwLock<SharedRegistries>> =
            std::sync::LazyLock::new(Default::default);
        // Read before building: an install racing the build then costs one extra rebuild
        // instead of tagging a stale registry as current.
        let generation = models_dev_catalog_generation();
        if let Some((built_at, registry)) = SHARED.read().get(built_in_dir)
            && *built_at == generation
        {
            return std::sync::Arc::clone(registry);
        }
        let registry = std::sync::Arc::new(Self::load_from_builtin_dir(built_in_dir));
        let mut shared = SHARED.write();
        let slot = shared
            .entry(built_in_dir.to_path_buf())
            .or_insert_with(|| (generation, std::sync::Arc::clone(&registry)));
        if slot.0 < generation {
            *slot = (generation, std::sync::Arc::clone(&registry));
        }
        registry
    }

    /// Indexes resolved models; the first curated `isDefault` model of a provider is its default.
    pub fn from_models(models: Vec<SupportedModel>) -> Self {
        let mut by_key = HashMap::new();
        let mut defaults = HashMap::new();
        for model in models {
            let key = format!("{}:{}", model.provider.as_str(), model.id);
            if model.is_default && !model.origin.catalog_only {
                defaults
                    .entry(model.provider)
                    .or_insert_with(|| model.clone());
            }
            by_key.entry(key).or_insert(model);
        }
        Self { by_key, defaults }
    }

    /// Every registry entry (unordered).
    pub fn models(&self) -> impl Iterator<Item = &SupportedModel> {
        self.by_key.values()
    }

    pub fn get(&self, provider: ProviderName, model_id: &str) -> Option<&SupportedModel> {
        let trimmed = model_id.trim();
        let effective = legacy_model_alias(provider, trimmed).unwrap_or(trimmed);
        let key = format!("{}:{effective}", provider.as_str());
        self.by_key.get(&key)
    }

    pub fn default_for(&self, provider: ProviderName) -> SupportedModel {
        if let Some(found) = self.defaults.get(&provider) {
            return found.clone();
        }
        fallback_supported_model(provider, fallback_default_model_id(provider))
    }

    /// [`Self::resolve_model_for_config_with_provider_options`] without configured
    /// `providerOptions` (LM Studio defaults then resolve against the env / default endpoint).
    pub fn resolve_model_for_config(
        &self,
        provider: ProviderName,
        requested_model: Option<&str>,
        homedir: &Path,
        env: &HashMap<String, String>,
    ) -> SupportedModel {
        self.resolve_model_for_config_with_provider_options(
            provider,
            requested_model,
            homedir,
            env,
            None,
        )
    }

    /// The provider's default model when none is configured, like `resolveDefaultModelMetadata`
    /// (`src/models/registry.ts`). For LM Studio, TypeScript asks the live server and picks
    /// its default LLM (`selectDefaultLmStudioModel`); config resolution here is synchronous and
    /// offline, so it reads the catalog's discovery snapshot instead — from the cache file
    /// scoped to the same `[baseUrl, apiKey]` the catalog writes — and falls back to the
    /// provider's placeholder default only when nothing has been discovered.
    ///
    /// `provider_options` must be the trusted merged `providerOptions` (untrusted workspace
    /// endpoints already stripped), so the scope names the endpoint the catalog discovers against.
    pub fn default_model_for_config(
        &self,
        provider: ProviderName,
        homedir: &Path,
        env: &HashMap<String, String>,
        provider_options: Option<&Map<String, Value>>,
    ) -> SupportedModel {
        if provider.is_runtime_discovery_provider() {
            let paths = get_ai_coworker_paths(Some(homedir), env);
            let scope = (provider == ProviderName::Lmstudio).then(|| {
                // Read-only: config resolution must not create the cowork home.
                let saved_key = fs::read_to_string(&paths.connections_file)
                    .ok()
                    .and_then(|raw| parse_connection_store_json(&raw, &paths.connections_file).ok())
                    .and_then(|store| store.provider_api_key(provider));
                resolve_lmstudio_discovery_endpoint(env, provider_options, saved_key.as_deref())
                    .cache_scope()
            });
            if let Some(cache) = read_model_discovery_cache_sync(&paths, provider, scope.as_deref())
                && let Some(first) = cache
                    .models
                    .iter()
                    .find(|m| m.is_default == Some(true))
                    .or_else(|| cache.models.first())
            {
                return fallback_supported_model(provider, &first.id);
            }
        }
        self.default_for(provider)
    }

    /// Resolves the configured model (or the provider default when none is configured).
    /// `provider_options` is the trusted merged `providerOptions`; it locates the LM Studio
    /// discovery snapshot used for the default (see [`Self::default_model_for_config`]).
    pub fn resolve_model_for_config_with_provider_options(
        &self,
        provider: ProviderName,
        requested_model: Option<&str>,
        homedir: &Path,
        env: &HashMap<String, String>,
        provider_options: Option<&Map<String, Value>>,
    ) -> SupportedModel {
        let Some(raw_id) = requested_model.map(str::trim).filter(|s| !s.is_empty()) else {
            return self.default_model_for_config(provider, homedir, env, provider_options);
        };
        let paths = get_ai_coworker_paths(Some(homedir), env);

        let normalized_id = legacy_model_alias(provider, raw_id).unwrap_or(raw_id);
        if let Some(static_model) = self.get(provider, normalized_id) {
            return static_model.clone();
        }

        // Runtime discovery providers (lmstudio) accept arbitrary configured model IDs.
        if provider.is_runtime_discovery_provider() {
            return fallback_supported_model(provider, normalized_id);
        }

        // Check provider discovery cache or user custom-models store. A discovered entry wins
        // over a custom-store placeholder so its real capabilities (reasoning) seed the session
        // (`resolveModelMetadata` in `src/models/registry.ts`). Both carry capability-aware
        // `providerOptionsDefaults` so the configured `providerOptions` are reconciled against
        // what the model actually supports (`mergeProviderOptionDefaults` in `src/config.ts`).
        if let Some(cached) = find_discovered_model_sync(&paths, provider, normalized_id) {
            let mut m = placeholder_supported_model(provider, &cached.id);
            if let Some(cutoff) = &cached.knowledge_cutoff {
                m.knowledge_cutoff = cutoff.clone();
            }
            if let Some(img) = cached.supports_image_input {
                m.supports_image_input = img;
            }
            m.provider_options_defaults =
                self.unbundled_provider_option_defaults(provider, &cached.id, Some(&cached));
            if uses_generic_discovery_cache(provider)
                || matches!(
                    provider,
                    ProviderName::CodexCli | ProviderName::AntigravityAcp
                )
            {
                if !cached.display_name.trim().is_empty() {
                    m.display_name = cached.display_name.clone();
                }
                if let Some(available) = cached
                    .reasoning
                    .as_ref()
                    .and_then(|r| r.available_efforts.clone())
                {
                    m.supported_reasoning_efforts = Some(available);
                }
            }
            return m;
        }

        if provider.supports_custom_model_ids()
            && let Ok(custom_store) = read_custom_model_store_sync(&paths)
            && custom_store
                .providers
                .get(&provider)
                .is_some_and(|list| list.iter().any(|e| e.id == normalized_id))
        {
            let mut m = placeholder_supported_model(provider, normalized_id);
            m.provider_options_defaults =
                self.unbundled_provider_option_defaults(provider, normalized_id, None);
            return m;
        }

        // Bedrock resolves models at runtime like TypeScript's
        // `isRuntimeDiscoveryProvider` (`src/models/registry.ts`): any configured
        // identifier — including inference-profile ARNs and foundation models
        // missing from the bundled manifests — is preserved verbatim with
        // placeholder metadata instead of silently switching to the default.
        if provider == ProviderName::Bedrock {
            return bedrock_placeholder_model(normalized_id);
        }

        // Intentional resilience matching `src/config.ts`: fall back to provider default.
        self.default_for(provider)
    }

    /// `providerOptionsDefaults` the model declares, resolved like `getResolvedModelMetadataSync`
    /// (`src/models/registry.ts`): the bundled registry first, then the provider's discovery
    /// cache (whose reasoning info decides whether reasoning keys survive,
    /// `buildDiscoveredModelMetadata`), then the custom-id placeholder heuristics
    /// (`buildProviderPlaceholderMetadata`). lmstudio/bedrock/codex-cli skip the generic
    /// discovery lookup as in TS; none of them has model-gated reasoning keys.
    pub fn resolved_provider_option_defaults(
        &self,
        provider: ProviderName,
        model_id: &str,
        paths: &AiCoworkerPaths,
    ) -> Map<String, Value> {
        if let Some(model) = self.get(provider, model_id) {
            return model.provider_options_defaults.clone();
        }
        let discovered = (uses_generic_discovery_cache(provider)
            || provider == ProviderName::AntigravityAcp)
            .then(|| find_discovered_model_sync(paths, provider, model_id))
            .flatten();
        self.unbundled_provider_option_defaults(provider, model_id, discovered.as_ref())
    }

    /// Defaults for a model absent from the bundled registry, derived from the provider default
    /// model's defaults: a discovery-cache entry's reasoning info when the provider uses the
    /// generic discovery cache, otherwise the custom-id heuristics.
    fn unbundled_provider_option_defaults(
        &self,
        provider: ProviderName,
        model_id: &str,
        discovered: Option<&CachedModelDiscoveryModel>,
    ) -> Map<String, Value> {
        let fallback = self.default_for(provider).provider_options_defaults;
        match discovered.filter(|_| {
            uses_generic_discovery_cache(provider) || provider == ProviderName::AntigravityAcp
        }) {
            Some(cached) => discovered_provider_option_defaults(provider, cached, &fallback),
            None => {
                placeholder_provider_option_defaults(provider, model_id.trim(), &fallback, None)
            }
        }
    }
}

/// Providers whose non-bundled models resolve through the generic discovery cache in
/// `getResolvedModelMetadataSync`; lmstudio/bedrock/codex-cli take their own branches there.
fn uses_generic_discovery_cache(provider: ProviderName) -> bool {
    provider.spec().discovery == crate::provider_specs::ProviderDiscoveryMode::Api
}

/// Drops model-gated reasoning/thinking keys carried over from a previous model when the
/// newly resolved model's `providerOptionsDefaults` does not declare them (`src/models/registry.ts`).
pub fn reconcile_reasoning_provider_options(
    provider_options: &Map<String, Value>,
    provider: ProviderName,
    resolved_defaults: &Map<String, Value>,
) -> Option<Map<String, Value>> {
    let gated_keys: &[&str] = match provider {
        ProviderName::Openai => &["reasoningEffort", "reasoningSummary", "textVerbosity"],
        ProviderName::CodexCli => &["reasoningEffort", "reasoningSummary"],
        ProviderName::AntigravityAcp => &["reasoningEffort"],
        ProviderName::Google => &["thinkingConfig"],
        ProviderName::Anthropic => &["thinking", "effort"],
        _ => &[],
    };

    let mut out = provider_options.clone();
    if !gated_keys.is_empty()
        && let Some(Value::Object(section)) = out.get_mut(provider.as_str())
    {
        for key in gated_keys {
            if !resolved_defaults.contains_key(*key) {
                section.remove(*key);
            }
        }
        if section.is_empty() {
            out.remove(provider.as_str());
        }
    }

    if out.is_empty() { None } else { Some(out) }
}

/// Effort values recognised as OpenAI-style reasoning efforts (`OPENAI_REASONING_EFFORT_VALUES`
/// in `src/shared/openaiCompatibleOptions.ts`), in catalog (ladder) order.
pub const OPENAI_REASONING_EFFORT_VALUES: [&str; 8] = [
    "none", "minimal", "light", "low", "medium", "high", "xhigh", "max",
];

/// Whether `value` is one of [`OPENAI_REASONING_EFFORT_VALUES`].
pub fn is_openai_reasoning_effort(value: &str) -> bool {
    OPENAI_REASONING_EFFORT_VALUES.contains(&value)
}

/// Provider-default keys that make a runtime emit a reasoning/thinking payload
/// (`REASONING_PROVIDER_OPTION_KEYS` in `src/models/registry.ts`).
fn reasoning_provider_option_keys(provider: ProviderName) -> &'static [&'static str] {
    match provider {
        ProviderName::Openai => &["reasoningEffort", "reasoningSummary"],
        ProviderName::Google => &["thinkingConfig"],
        ProviderName::Anthropic => &["thinking", "effort"],
        ProviderName::Bedrock => &["reasoningEffort", "effort", "reasoning"],
        ProviderName::Fireworks
        | ProviderName::Firepass
        | ProviderName::Together
        | ProviderName::Lmstudio
        | ProviderName::OpencodeGo
        | ProviderName::OpencodeZen
        | ProviderName::ClaudeSdk
        | ProviderName::AntigravityAcp => &["reasoningEffort"],
        _ => &[],
    }
}

/// Heuristic for whether a custom (unbundled) model ID likely supports reasoning options.
fn custom_model_id_likely_supports_reasoning(provider: ProviderName, model_id: &str) -> bool {
    let id = model_id.trim().to_ascii_lowercase();
    match provider {
        ProviderName::Openai => {
            id.starts_with('o') || id.starts_with("gpt-5") || id.starts_with("gpt-6")
        }
        ProviderName::Anthropic | ProviderName::Bedrock => id.contains("claude"),
        ProviderName::Google => id.starts_with("gemini-3") || id.starts_with("gemini-4"),
        _ => false,
    }
}

/// `customModelIdLikelySupportsGpt5Params`: verbosity is GPT-5-family only.
fn custom_model_id_likely_supports_gpt5_params(provider: ProviderName, model_id: &str) -> bool {
    if provider == ProviderName::Openai {
        return model_id.trim().to_ascii_lowercase().starts_with("gpt-5");
    }
    true
}

/// `providerOptionsDefaults` for a non-bundled model id, derived from the provider default
/// model's defaults (`buildProviderPlaceholderMetadata` in `src/models/registry.ts`).
///
/// `supports_reasoning` is the explicit capability decision a discovered model carries; `None`
/// falls back to the id heuristic used for custom ids.
pub fn placeholder_provider_option_defaults(
    provider: ProviderName,
    model_id: &str,
    provider_default_options: &Map<String, Value>,
    supports_reasoning: Option<bool>,
) -> Map<String, Value> {
    let mut defaults = provider_default_options.clone();
    let supports_reasoning = supports_reasoning
        .unwrap_or_else(|| custom_model_id_likely_supports_reasoning(provider, model_id));
    if !supports_reasoning {
        for key in reasoning_provider_option_keys(provider) {
            defaults.remove(*key);
        }
    }
    if provider == ProviderName::Openai
        && !custom_model_id_likely_supports_gpt5_params(provider, model_id)
    {
        defaults.remove("textVerbosity");
    }
    defaults
}

/// Whether a discovery-cache entry advertises reasoning support: it carries a default effort or
/// at least one available effort (`cacheHasReasoning` in `buildDiscoveredModelMetadata`).
pub fn discovered_model_supports_reasoning(cached: &CachedModelDiscoveryModel) -> bool {
    cached.reasoning.as_ref().is_some_and(|r| {
        r.default_effort.is_some() || r.available_efforts.as_ref().is_some_and(|e| !e.is_empty())
    })
}

/// `providerOptionsDefaults` for a model found in the provider's discovery cache, honouring the
/// cached entry's reasoning info instead of the custom-id heuristic
/// (`buildDiscoveredModelMetadata` in `src/models/registry.ts`).
pub fn discovered_provider_option_defaults(
    provider: ProviderName,
    cached: &CachedModelDiscoveryModel,
    provider_default_options: &Map<String, Value>,
) -> Map<String, Value> {
    let mut defaults = placeholder_provider_option_defaults(
        provider,
        &cached.id,
        provider_default_options,
        Some(discovered_model_supports_reasoning(cached)),
    );
    if !defaults.contains_key("reasoningEffort") {
        return defaults;
    }
    // Prefer the advertised default, then the provider fallback, then the first advertised
    // choice; never introduce an effort outside the model's declared choices.
    let available = cached
        .reasoning
        .as_ref()
        .and_then(|r| r.available_efforts.as_deref())
        .unwrap_or_default();
    let allowed = |effort: &str| {
        is_openai_reasoning_effort(effort)
            && (available.is_empty() || available.iter().any(|a| a == effort))
    };
    let advertised_default = cached
        .reasoning
        .as_ref()
        .and_then(|r| r.default_effort.clone());
    let fallback_default = defaults
        .get("reasoningEffort")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let chosen = [advertised_default, fallback_default]
        .into_iter()
        .flatten()
        .find(|e| allowed(e))
        .or_else(|| {
            available
                .iter()
                .find(|e| is_openai_reasoning_effort(e))
                .cloned()
        });
    if let Some(effort) = chosen {
        defaults.insert("reasoningEffort".to_owned(), Value::String(effort));
    }
    defaults
}

/// Looks up `model_id` (by `id` or `model`) in the provider's unscoped discovery cache under
/// `paths` (`getDiscoveredModelMetadataSync` in `src/models/registry.ts`). Missing or invalid
/// caches read as `None`.
pub fn find_discovered_model_sync(
    paths: &AiCoworkerPaths,
    provider: ProviderName,
    model_id: &str,
) -> Option<CachedModelDiscoveryModel> {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(cache) = read_model_discovery_cache_sync(paths, provider, None)
        && let Some(found) = cache
            .models
            .into_iter()
            .find(|m| m.id == trimmed || m.model.as_deref() == Some(trimmed))
    {
        return Some(found);
    }
    // Scoped discovery caches (e.g. Bedrock `bedrock-<sha256>.json`): scan matching files
    // newest-first so discovered model capabilities (vision, display name, reasoning) still
    // resolve outside the catalog builder.
    if provider == ProviderName::Bedrock
        && let Some(cache_dir) =
            crate::stores::model_discovery_cache_path(paths, provider, None).parent()
    {
        let prefix = format!("{}-", provider.as_str());
        let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(cache_dir)
            .ok()?
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let name = path.file_name()?.to_str()?;
                if !name.starts_with(&prefix) || !name.ends_with(".json") {
                    return None;
                }
                let modified = entry
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .unwrap_or(std::time::UNIX_EPOCH);
                Some((modified, path))
            })
            .collect();
        candidates.sort_by_key(|b| std::cmp::Reverse(b.0));
        for (_, path) in candidates {
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(cache) = serde_json::from_str::<crate::ModelDiscoveryCacheFile>(&raw) else {
                continue;
            };
            if let Some(found) = cache
                .models
                .into_iter()
                .find(|m| m.id == trimmed || m.model.as_deref() == Some(trimmed))
            {
                return Some(found);
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedChildRouting {
    pub child_model_routing_mode: ChildModelRoutingMode,
    pub preferred_child_model: String,
    pub preferred_child_model_ref: String,
    pub allowed_child_model_refs: Vec<String>,
}

pub fn parse_child_model_ref(
    raw: &str,
    default_provider: Option<ProviderName>,
) -> Option<(ProviderName, String, String, bool)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(colon) = trimmed.find(':') {
        let p_raw = trimmed[..colon].trim();
        let m_raw = trimmed[colon + 1..].trim();
        if let Some(p) = ProviderName::parse(p_raw) {
            if m_raw.is_empty() {
                return None;
            }
            let effective = legacy_model_alias(p, m_raw).unwrap_or(m_raw).to_string();
            let full_ref = format!("{}:{effective}", p.as_str());
            return Some((p, effective, full_ref, true));
        }
    }
    let p = default_provider?;
    let effective = legacy_model_alias(p, trimmed)
        .unwrap_or(trimmed)
        .to_string();
    let full_ref = format!("{}:{effective}", p.as_str());
    Some((p, effective, full_ref, false))
}

pub fn normalize_child_routing_config(
    provider: ProviderName,
    model: &str,
    mode: ChildModelRoutingMode,
    preferred_ref_raw: Option<&str>,
    allowed_refs_raw: Option<&[String]>,
) -> NormalizedChildRouting {
    let fallback_ref = format!("{}:{model}", provider.as_str());
    let mut allowed = Vec::new();
    if let Some(raw_list) = allowed_refs_raw {
        for item in raw_list {
            if let Some((_, _, r, _)) = parse_child_model_ref(item, Some(provider))
                && !allowed.contains(&r)
            {
                allowed.push(r);
            }
        }
    }

    let mut preferred_ref = fallback_ref.clone();
    if let Some(raw_pref) = preferred_ref_raw.map(str::trim).filter(|s| !s.is_empty())
        && let Some((pref_provider, _, full_ref, _)) =
            parse_child_model_ref(raw_pref, Some(provider))
    {
        match mode {
            ChildModelRoutingMode::SameProvider => {
                if pref_provider == provider {
                    preferred_ref = full_ref;
                }
            }
            ChildModelRoutingMode::CrossProviderAllowlist => {
                preferred_ref = full_ref;
            }
        }
    }

    if mode == ChildModelRoutingMode::CrossProviderAllowlist {
        // `normalizeChildRoutingConfig` (`src/models/childModelRouting.ts`): a non-empty
        // allowlist clamps the target to its first entry; an empty one allows no cross-provider
        // target at all, so the parent model is used (an untrusted workspace config must not
        // route subagents to another provider by pairing `[]` with a foreign ref).
        if allowed.is_empty() {
            preferred_ref = fallback_ref.clone();
        } else if !allowed.contains(&preferred_ref) {
            preferred_ref = allowed[0].clone();
        }
    }

    let preferred_child_model = parse_child_model_ref(&preferred_ref, Some(provider))
        .filter(|(p, _, _, _)| *p == provider)
        .map(|(_, m, _, _)| m)
        .unwrap_or_else(|| model.to_string());

    NormalizedChildRouting {
        child_model_routing_mode: mode,
        preferred_child_model,
        preferred_child_model_ref: preferred_ref,
        allowed_child_model_refs: allowed,
    }
}

/// Providers whose catalogs are resolved entirely at runtime, so any configured model id
/// passes through (`isRuntimeDiscoveryProvider` in `src/models/registry.ts`).
fn is_runtime_catalog_provider(provider: ProviderName) -> bool {
    matches!(
        provider,
        ProviderName::Lmstudio | ProviderName::Bedrock | ProviderName::CodexCli
    )
}

impl ModelRegistry {
    /// Catalog check `loadConfig` (`src/config.ts`) applies after `normalizeChildRoutingConfig`:
    /// outside runtime-discovery providers, a preferred child model that differs from the
    /// resolved main model must be in the bundled registry, the provider's discovery cache, or
    /// the user's custom-models store. A retired or mistyped id falls back to
    /// `supported_model_id` (and, in same-provider mode, so does the preferred ref) so
    /// `taskReview`, memory generation, and skill improvement never target an unknown model.
    pub fn validate_preferred_child_model(
        &self,
        routing: NormalizedChildRouting,
        provider: ProviderName,
        supported_model_id: &str,
        paths: &AiCoworkerPaths,
    ) -> NormalizedChildRouting {
        let preferred = routing.preferred_child_model.as_str();
        if is_runtime_catalog_provider(provider)
            || preferred == supported_model_id
            || self.get(provider, preferred).is_some()
            || find_discovered_model_sync(paths, provider, preferred).is_some()
            || is_custom_model_id_sync(paths, provider, preferred)
        {
            return routing;
        }
        let same_provider = routing.child_model_routing_mode == ChildModelRoutingMode::SameProvider;
        NormalizedChildRouting {
            preferred_child_model: supported_model_id.to_owned(),
            preferred_child_model_ref: if same_provider {
                format!("{}:{supported_model_id}", provider.as_str())
            } else {
                routing.preferred_child_model_ref
            },
            ..routing
        }
    }
}

/// `getCustomModelMetadata(provider, id) != null`: the id is in the user's custom-models store.
/// A missing or unreadable store reads as "not configured".
fn is_custom_model_id_sync(
    paths: &AiCoworkerPaths,
    provider: ProviderName,
    model_id: &str,
) -> bool {
    let trimmed = model_id.trim();
    provider.supports_custom_model_ids()
        && !trimmed.is_empty()
        && read_custom_model_store_sync(paths).is_ok_and(|store| {
            store
                .providers
                .get(&provider)
                .is_some_and(|list| list.iter().any(|e| e.id == trimmed))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::CachedModelReasoning;
    use serde_json::json;

    fn bundled_registry() -> ModelRegistry {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let registry = ModelRegistry::load_from_builtin_dir(repo_root);
        assert!(
            registry
                .get(ProviderName::Bedrock, "amazon.nova-lite-v1:0")
                .is_some(),
            "bundled bedrock manifests must load"
        );
        registry
    }

    fn resolve_isolated(provider: ProviderName, model: &str) -> SupportedModel {
        let home = tempfile::tempdir().unwrap();
        bundled_registry().resolve_model_for_config(
            provider,
            Some(model),
            home.path(),
            &HashMap::new(),
        )
    }

    fn assert_bedrock_placeholder(resolved: &SupportedModel, id: &str) {
        assert_eq!(resolved.id, id);
        assert_eq!(resolved.provider, ProviderName::Bedrock);
        assert_eq!(resolved.display_name, id);
        assert_eq!(resolved.knowledge_cutoff, "Unknown");
        assert!(!resolved.supports_image_input);
        assert_eq!(resolved.prompt_template, "system.md");
        assert!(resolved.provider_options_defaults.is_empty());
        assert!(resolved.supported_reasoning_efforts.is_none());
    }

    #[test]
    fn bedrock_inference_profile_arn_is_preserved() {
        let arn = "arn:aws:bedrock:us-east-1:123456789012:inference-profile/us.anthropic.claude-x";
        let resolved = resolve_isolated(ProviderName::Bedrock, arn);
        assert_bedrock_placeholder(&resolved, arn);
    }

    #[test]
    fn bedrock_unlisted_model_id_is_preserved() {
        let resolved = resolve_isolated(
            ProviderName::Bedrock,
            "  meta.llama4-maverick-17b-instruct-v1:0 ",
        );
        assert_bedrock_placeholder(&resolved, "meta.llama4-maverick-17b-instruct-v1:0");
    }

    #[test]
    fn bedrock_bundled_model_keeps_manifest_metadata() {
        let resolved = resolve_isolated(ProviderName::Bedrock, "amazon.nova-micro-v1:0");
        assert_eq!(resolved.display_name, "Amazon Nova Micro");
        assert!(!resolved.is_default);
    }

    #[test]
    fn unknown_model_for_static_provider_still_falls_back_to_default() {
        let resolved = resolve_isolated(ProviderName::Openai, "definitely-not-a-model");
        assert_eq!(
            resolved.id,
            bundled_registry().default_for(ProviderName::Openai).id
        );
    }

    fn discovered(id: &str, reasoning: Option<CachedModelReasoning>) -> CachedModelDiscoveryModel {
        CachedModelDiscoveryModel {
            id: id.to_owned(),
            model: None,
            display_name: id.to_owned(),
            description: None,
            knowledge_cutoff: None,
            supports_image_input: None,
            is_default: None,
            reasoning,
            runtime_options: None,
            runtime_overrides: None,
        }
    }

    fn efforts(default: Option<&str>, available: &[&str]) -> Option<CachedModelReasoning> {
        Some(CachedModelReasoning {
            default_effort: default.map(ToOwned::to_owned),
            available_efforts: (!available.is_empty())
                .then(|| available.iter().map(|s| (*s).to_owned()).collect()),
        })
    }

    #[test]
    fn discovered_google_model_keeps_thinking_config_only_with_reasoning_info() {
        let google_defaults = bundled_registry()
            .default_for(ProviderName::Google)
            .provider_options_defaults;
        assert!(google_defaults.contains_key("thinkingConfig"));

        let reasoning = discovered("gemini-x", efforts(Some("high"), &["low", "high"]));
        assert!(discovered_model_supports_reasoning(&reasoning));
        let kept =
            discovered_provider_option_defaults(ProviderName::Google, &reasoning, &google_defaults);
        assert!(kept.contains_key("thinkingConfig"));
        assert!(!kept.contains_key("reasoningEffort"));

        let available_only = discovered("gemini-y", efforts(None, &["low"]));
        assert!(discovered_model_supports_reasoning(&available_only));

        for plain in [
            discovered("gemini-z", None),
            discovered("gemini-z", efforts(None, &[])),
        ] {
            assert!(!discovered_model_supports_reasoning(&plain));
            let pruned =
                discovered_provider_option_defaults(ProviderName::Google, &plain, &google_defaults);
            assert!(!pruned.contains_key("thinkingConfig"));
        }

        // Custom (non-discovered) Google ids keep the conservative no-reasoning heuristic.
        let custom = placeholder_provider_option_defaults(
            ProviderName::Google,
            "gemini-custom",
            &google_defaults,
            None,
        );
        assert!(!custom.contains_key("thinkingConfig"));
    }

    #[test]
    fn discovered_openai_model_uses_advertised_effort_within_declared_choices() {
        let mut openai_defaults = Map::new();
        openai_defaults.insert("reasoningEffort".into(), json!("high"));
        openai_defaults.insert("reasoningSummary".into(), json!("detailed"));
        openai_defaults.insert("textVerbosity".into(), json!("medium"));

        let advertised = discovered("gpt-4.9", efforts(Some("low"), &["low", "medium"]));
        let out = discovered_provider_option_defaults(
            ProviderName::Openai,
            &advertised,
            &openai_defaults,
        );
        assert_eq!(out["reasoningEffort"], "low");
        assert!(out.contains_key("reasoningSummary"));
        // Verbosity stays GPT-5-family only even when discovery advertises reasoning.
        assert!(!out.contains_key("textVerbosity"));

        // Stale default outside the declared choices falls back to the first advertised effort.
        let stale = discovered("gpt-5-x", efforts(Some("max"), &["minimal", "low"]));
        let out =
            discovered_provider_option_defaults(ProviderName::Openai, &stale, &openai_defaults);
        assert_eq!(out["reasoningEffort"], "minimal");
        assert!(out.contains_key("textVerbosity"));

        // No reasoning info: an `o`-prefixed id still loses reasoning keys once discovered.
        let plain = discovered("o9-plain", None);
        let out =
            discovered_provider_option_defaults(ProviderName::Openai, &plain, &openai_defaults);
        assert!(!out.contains_key("reasoningEffort"));
        assert!(!out.contains_key("reasoningSummary"));
    }

    fn write_cache(
        paths: &AiCoworkerPaths,
        provider: ProviderName,
        models: Vec<CachedModelDiscoveryModel>,
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(crate::stores::write_model_discovery_cache(
            paths,
            provider,
            crate::stores::ModelDiscoveryResult {
                provider,
                source: crate::stores::ModelDiscoverySource::Api,
                models,
                updated_at: None,
                expires_at: None,
                message: None,
            },
            None,
            None,
        ))
        .unwrap();
    }

    #[test]
    fn resolver_seeds_discovered_and_custom_models_with_capability_aware_defaults() {
        let home = tempfile::tempdir().unwrap();
        let env = HashMap::new();
        let paths = get_ai_coworker_paths(Some(home.path()), &env);
        let registry = bundled_registry();
        write_cache(
            &paths,
            ProviderName::Google,
            vec![discovered(
                "gemini-x",
                efforts(Some("high"), &["low", "high"]),
            )],
        );
        write_cache(
            &paths,
            ProviderName::CodexCli,
            vec![discovered("gpt-9-codex", None)],
        );

        let google = registry.resolve_model_for_config(
            ProviderName::Google,
            Some("gemini-x"),
            home.path(),
            &env,
        );
        assert_eq!(google.id, "gemini-x");
        assert!(
            google
                .provider_options_defaults
                .contains_key("thinkingConfig")
        );
        assert_eq!(
            google.supported_reasoning_efforts.as_deref(),
            Some(&["low".to_owned(), "high".to_owned()][..])
        );
        assert_eq!(
            google.provider_options_defaults,
            registry.resolved_provider_option_defaults(ProviderName::Google, "gemini-x", &paths)
        );

        // codex-cli skips the discovered-reasoning rules (`getResolvedModelMetadataSync`): the
        // placeholder keeps the provider default's options.
        let codex = registry.resolve_model_for_config(
            ProviderName::CodexCli,
            Some("gpt-9-codex"),
            home.path(),
            &env,
        );
        assert_eq!(codex.id, "gpt-9-codex");
        assert_eq!(
            codex.provider_options_defaults,
            registry
                .default_for(ProviderName::CodexCli)
                .provider_options_defaults
        );

        // Bedrock custom ids keep the empty bedrock placeholder defaults.
        let bedrock = registry.resolved_provider_option_defaults(
            ProviderName::Bedrock,
            "meta.llama-custom",
            &paths,
        );
        assert!(bedrock.is_empty());
    }

    #[test]
    fn find_discovered_model_matches_id_or_model_field() {
        let home = tempfile::tempdir().unwrap();
        let env = HashMap::new();
        let paths = get_ai_coworker_paths(Some(home.path()), &env);
        let mut aliased = discovered("gemini-alias", efforts(Some("high"), &[]));
        aliased.model = Some("models/gemini-alias-001".into());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(crate::stores::write_model_discovery_cache(
            &paths,
            ProviderName::Google,
            crate::stores::ModelDiscoveryResult {
                provider: ProviderName::Google,
                source: crate::stores::ModelDiscoverySource::Api,
                models: vec![aliased],
                updated_at: None,
                expires_at: None,
                message: None,
            },
            None,
            None,
        ))
        .unwrap();
        assert!(
            find_discovered_model_sync(&paths, ProviderName::Google, " gemini-alias ").is_some()
        );
        assert!(
            find_discovered_model_sync(&paths, ProviderName::Google, "models/gemini-alias-001")
                .is_some()
        );
        assert!(find_discovered_model_sync(&paths, ProviderName::Google, "other").is_none());
        assert!(find_discovered_model_sync(&paths, ProviderName::Openai, "gemini-alias").is_none());
    }

    #[test]
    fn models_dev_layer_adds_catalog_models_with_family_prompts_and_supported_defaults() {
        let registry = bundled_registry();
        let opus = registry
            .get(ProviderName::Anthropic, "claude-opus-5-5")
            .expect("models.dev lists claude-opus-5-5");
        assert!(opus.origin.catalog_only);
        assert!(!opus.is_default);
        assert_eq!(opus.display_name, "Claude Opus 5.5");
        // Newest curated model of the same models.dev family lends its prompt template.
        assert_eq!(opus.prompt_template, "system-models/claude-opus-4-8.md");
        // Opus 5.5 cannot disable thinking (no models.dev toggle), so no `none` in its ladder.
        let ladder = opus.supported_reasoning_efforts.as_deref().unwrap();
        assert!(!ladder.iter().any(|e| e == "none"));
        assert!(ladder.iter().any(|e| e == "xhigh"));
        assert_eq!(opus.provider_options_defaults["effort"], "high");

        // Overlay fields win over models.dev ("Claude Haiku 4.5 (latest)" upstream).
        let haiku = registry
            .get(ProviderName::Anthropic, "claude-haiku-4-5")
            .unwrap();
        assert!(!haiku.origin.catalog_only);
        assert_eq!(haiku.display_name, "Claude Haiku 4.5");
        // Omitted overlay fields come from models.dev.
        assert!(haiku.supports_image_input);
        assert_ne!(haiku.knowledge_cutoff, "Unknown");

        // Agent CLIs only enrich their overlays (`listModels: false`).
        assert!(
            registry
                .get(ProviderName::ClaudeSdk, "claude-opus-5-5")
                .is_none()
        );
    }

    #[test]
    fn configured_catalog_model_resolves_instead_of_falling_back_to_default() {
        let resolved = resolve_isolated(ProviderName::Anthropic, "claude-opus-5-5");
        assert_eq!(resolved.id, "claude-opus-5-5");
        assert!(resolved.supports_image_input);
    }

    #[test]
    fn default_enabled_models_are_curated_plus_newest_family_successor() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap();
        let anthropic = load_bundled_models_for(repo_root, ProviderName::Anthropic);
        let enabled = default_enabled_model_ids(&anthropic);
        for curated in anthropic.iter().filter(|m| !m.origin.catalog_only) {
            assert!(enabled.contains(&curated.id), "{}", curated.id);
        }
        // claude-opus-5-5 is the newest claude-opus; claude-opus-5 is an older successor.
        assert!(enabled.contains("claude-opus-5-5"));
        assert!(!enabled.contains("claude-opus-5"));
        // Catalog-only models sort after the curated overlays.
        let first_catalog = anthropic
            .iter()
            .position(|m| m.origin.catalog_only)
            .unwrap();
        assert!(
            anthropic[first_catalog..]
                .iter()
                .all(|m| m.origin.catalog_only)
        );
    }

    #[test]
    fn overlays_reject_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let provider_dir = dir.path().join("openai");
        std::fs::create_dir_all(&provider_dir).unwrap();
        std::fs::write(
            provider_dir.join("x.json"),
            r#"{"id": "gpt-x", "provider": "openai", "displayname": "typo"}"#,
        )
        .unwrap();
        let err = read_model_overlays_strict(dir.path()).unwrap_err();
        assert!(err.contains("x.json"), "{err}");

        std::fs::write(
            provider_dir.join("x.json"),
            r#"{"id": "gpt-x", "provider": "openai"}"#,
        )
        .unwrap();
        let overlays = read_model_overlays_strict(dir.path()).unwrap();
        let resolved = resolve_model_overlay(
            overlays[0].clone(),
            &crate::models_dev::bundled_models_dev_catalog(),
        );
        assert_eq!(resolved.display_name, "gpt-x");
        assert_eq!(resolved.knowledge_cutoff, "Unknown");
        assert!(!resolved.is_default);
    }

    #[test]
    fn cross_provider_allowlist_with_empty_allowlist_uses_parent_model() {
        for allowed in [None, Some(Vec::new())] {
            let routing = normalize_child_routing_config(
                ProviderName::Openai,
                "gpt-5.4",
                ChildModelRoutingMode::CrossProviderAllowlist,
                Some("anthropic:claude-opus-4-8"),
                allowed.as_deref(),
            );
            assert_eq!(routing.preferred_child_model_ref, "openai:gpt-5.4");
            assert_eq!(routing.preferred_child_model, "gpt-5.4");
            assert!(routing.allowed_child_model_refs.is_empty());
        }
        // A non-empty allowlist still admits a listed cross-provider target.
        let routing = normalize_child_routing_config(
            ProviderName::Openai,
            "gpt-5.4",
            ChildModelRoutingMode::CrossProviderAllowlist,
            Some("anthropic:claude-opus-4-8"),
            Some(&["anthropic:claude-opus-4-8".to_string()]),
        );
        assert_eq!(
            routing.preferred_child_model_ref,
            "anthropic:claude-opus-4-8"
        );
        assert_eq!(routing.preferred_child_model, "gpt-5.4");
    }
    #[test]
    fn reconcile_clears_stale_codex_reasoning_effort_when_model_omits_it() {
        let mut opts = Map::new();
        opts.insert(
            "codex-cli".into(),
            serde_json::json!({
                "reasoningEffort": "high",
                "reasoningSummary": "detailed",
                "textVerbosity": "medium"
            }),
        );
        let mut non_reasoning_defaults = Map::new();
        non_reasoning_defaults.insert("textVerbosity".into(), serde_json::json!("medium"));
        let reconciled = reconcile_reasoning_provider_options(
            &opts,
            ProviderName::CodexCli,
            &non_reasoning_defaults,
        )
        .expect("non-reasoning textVerbosity remains");
        let section = reconciled["codex-cli"].as_object().unwrap();
        assert!(!section.contains_key("reasoningEffort"));
        assert!(!section.contains_key("reasoningSummary"));
        assert_eq!(section["textVerbosity"], serde_json::json!("medium"));

        // When the target model declares reasoningEffort, it is preserved.
        let mut reasoning_defaults = Map::new();
        reasoning_defaults.insert("reasoningEffort".into(), serde_json::json!("medium"));
        let kept = reconcile_reasoning_provider_options(
            &opts,
            ProviderName::CodexCli,
            &reasoning_defaults,
        )
        .unwrap();
        let kept_section = kept["codex-cli"].as_object().unwrap();
        assert_eq!(kept_section["reasoningEffort"], serde_json::json!("high"));
        assert!(!kept_section.contains_key("reasoningSummary"));
    }

    #[test]
    fn antigravity_discovered_model_preserves_display_name_and_reasoning_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let env = HashMap::from([("HOME".into(), home.display().to_string())]);
        let paths = get_ai_coworker_paths(Some(&home), &env);
        let mut example_a_entry = discovered(
            "agy-example-a",
            efforts(Some("high"), &["low", "medium", "high", "xhigh"]),
        );
        example_a_entry.display_name = "Gemini Example A".into();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(crate::stores::write_model_discovery_cache(
            &paths,
            ProviderName::AntigravityAcp,
            crate::stores::ModelDiscoveryResult {
                provider: ProviderName::AntigravityAcp,
                source: crate::stores::ModelDiscoverySource::AppServer,
                models: vec![
                    example_a_entry,
                    discovered("gemini-pro-orchestrator-neon", None),
                ],
                updated_at: None,
                expires_at: None,
                message: None,
            },
            None,
            None,
        ))
        .unwrap();

        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap();
        let registry = ModelRegistry::load_from_builtin_dir(repo_root);
        let example_a = registry.resolve_model_for_config(
            ProviderName::AntigravityAcp,
            Some("agy-example-a"),
            &home,
            &env,
        );
        assert_eq!(example_a.id, "agy-example-a");
        assert_eq!(example_a.display_name, "Gemini Example A");
        assert_eq!(
            example_a.supported_reasoning_efforts.as_deref(),
            Some(
                &[
                    "low".to_string(),
                    "medium".to_string(),
                    "high".to_string(),
                    "xhigh".to_string()
                ][..]
            )
        );
        assert_eq!(
            example_a.provider_options_defaults.get("reasoningEffort"),
            Some(&serde_json::json!("high"))
        );

        let orchestrator = registry.resolve_model_for_config(
            ProviderName::AntigravityAcp,
            Some("gemini-pro-orchestrator-neon"),
            &home,
            &env,
        );
        assert!(
            !orchestrator
                .provider_options_defaults
                .contains_key("reasoningEffort")
        );
    }
}
