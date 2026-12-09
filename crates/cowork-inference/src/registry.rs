use std::collections::HashMap;
use std::path::Path;

use cowork_config::models_dev::models_dev_catalog;
use cowork_config::{
    ModelRegistry, ProviderName, SupportedModel, layer_catalog_models, legacy_model_alias,
    read_model_overlays_strict, resolve_model_overlay,
};

use crate::error::InferenceError;

/// Validated model registry loaded from `config/models/<provider>/*.json`, bridging static
/// manifests, legacy model aliases, runtime discovery caches, and custom model stores.
#[derive(Debug, Clone)]
pub struct InferenceModelRegistry {
    inner: ModelRegistry,
    models: Vec<SupportedModel>,
    by_provider: HashMap<ProviderName, Vec<SupportedModel>>,
}

impl InferenceModelRegistry {
    /// Strictly loads and validates every `config/models/<provider>/*.json` manifest under `repo_root`.
    pub fn load_from_repo_root(repo_root: &Path) -> Result<Self, InferenceError> {
        let models_root = repo_root.join("config").join("models");
        Self::load_from_models_dir(&models_root)
    }

    /// Loads manifests from an explicit `config/models` directory: every overlay must parse, then
    /// they are resolved against the models.dev catalog (`cowork_config::models_dev`) and layered
    /// over it. [`Self::all_models`] lists the curated overlays only.
    pub fn load_from_models_dir(models_dir: &Path) -> Result<Self, InferenceError> {
        let overlays =
            read_model_overlays_strict(models_dir).map_err(InferenceError::RegistryLoad)?;
        let catalog = models_dev_catalog();
        let curated: Vec<SupportedModel> = overlays
            .into_iter()
            .map(|o| resolve_model_overlay(o, &catalog))
            .collect();
        let mut by_provider: HashMap<ProviderName, Vec<SupportedModel>> = HashMap::new();
        for model in &curated {
            by_provider
                .entry(model.provider)
                .or_default()
                .push(model.clone());
        }
        let inner = ModelRegistry::from_models(layer_catalog_models(curated.clone(), &catalog));
        Ok(Self {
            inner,
            models: curated,
            by_provider,
        })
    }

    pub fn all_models(&self) -> &[SupportedModel] {
        &self.models
    }

    pub fn get(&self, provider: ProviderName, model_id: &str) -> Option<&SupportedModel> {
        let trimmed = model_id.trim();
        let effective = legacy_model_alias(provider, trimmed).unwrap_or(trimmed);
        self.inner.get(provider, effective).or_else(|| {
            self.by_provider
                .get(&provider)?
                .iter()
                .find(|m| m.id == effective)
        })
    }

    pub fn default_for(&self, provider: ProviderName) -> SupportedModel {
        self.inner.default_for(provider)
    }

    pub fn resolve_for_session(
        &self,
        provider: ProviderName,
        requested_model: Option<&str>,
        homedir: &Path,
        env: &HashMap<String, String>,
    ) -> SupportedModel {
        self.inner
            .resolve_model_for_config(provider, requested_model, homedir, env)
    }
}
