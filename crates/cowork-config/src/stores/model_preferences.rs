use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{ConfigError, Result};
use crate::file_lock::{FileLockOptions, file_lock_root_for_cowork_home, with_file_lock};
use crate::paths::{
    AiCoworkerPaths, ensure_ai_coworker_home, harden_private_file_sync, write_text_file_atomic,
};
use crate::providers::ProviderName;
use crate::stores::{normalize_custom_model_id, read_store_file_to_string};

const MODEL_PREFERENCES_STORE_FILENAME: &str = "model-preferences.json";

/// Per-model server-side context compaction preference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelCompactionMode {
    #[default]
    Disabled,
    Auto,
}

impl ModelCompactionMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "disabled" => Some(Self::Disabled),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Auto => "auto",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPreferenceEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction: Option<ModelCompactionMode>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPreferenceUpdate {
    pub id: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPreferencesStore {
    pub version: u8,
    pub updated_at: String,
    pub providers: BTreeMap<ProviderName, Vec<ModelPreferenceEntry>>,
}

impl ModelPreferencesStore {
    pub fn empty() -> Self {
        Self {
            version: 1,
            updated_at: Utc::now().to_rfc3339(),
            providers: BTreeMap::new(),
        }
    }

    /// Returns the stored context compaction mode for `(provider, model_id)` (`Disabled` by default).
    pub fn compaction_mode(&self, provider: ProviderName, model_id: &str) -> ModelCompactionMode {
        if !provider.supports_model_compaction() {
            return ModelCompactionMode::Disabled;
        }
        let target = model_id.trim();
        if target.is_empty() {
            return ModelCompactionMode::Disabled;
        }
        self.providers
            .get(&provider)
            .and_then(|entries| entries.iter().find(|entry| entry.id == target))
            .and_then(|entry| entry.compaction)
            .unwrap_or(ModelCompactionMode::Disabled)
    }
}

fn model_preferences_store_path(paths: &AiCoworkerPaths) -> PathBuf {
    paths.config_dir.join(MODEL_PREFERENCES_STORE_FILENAME)
}

fn parse_model_preferences_store_json(
    raw: &str,
    file_path: &Path,
) -> Result<ModelPreferencesStore> {
    let val: Value = serde_json::from_str(raw).map_err(|e| ConfigError::InvalidJson {
        path: file_path.to_path_buf(),
        message: e.to_string(),
    })?;
    let Some(obj) = val.as_object() else {
        return Err(ConfigError::Validation(
            "Invalid model preferences store: root must be object".to_string(),
        ));
    };
    for key in obj.keys() {
        if !matches!(key.as_str(), "version" | "updatedAt" | "providers") {
            return Err(ConfigError::Validation(format!(
                "Invalid model preferences store key: {key}"
            )));
        }
    }
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(ConfigError::Validation(
            "Invalid model preferences store version".to_string(),
        ));
    }
    let Some(updated_at) = obj
        .get("updatedAt")
        .and_then(Value::as_str)
        .filter(|s| DateTime::parse_from_rfc3339(s).is_ok())
    else {
        return Err(ConfigError::Validation(
            "Invalid model preferences store updatedAt".to_string(),
        ));
    };
    let Some(raw_providers) = obj.get("providers").and_then(Value::as_object) else {
        return Err(ConfigError::Validation(
            "Invalid model preferences store providers".to_string(),
        ));
    };

    let mut providers = BTreeMap::new();
    for (prov_raw, entries_val) in raw_providers {
        let Some(prov) =
            ProviderName::parse(prov_raw).filter(ProviderName::supports_model_preferences)
        else {
            continue;
        };
        let Some(arr) = entries_val.as_array() else {
            continue;
        };
        let mut by_id: HashMap<String, ModelPreferenceEntry> = HashMap::new();
        for entry_val in arr {
            let Some(eobj) = entry_val.as_object() else {
                continue;
            };
            let Some(id_raw) = eobj.get("id").and_then(Value::as_str) else {
                continue;
            };
            let enabled = match eobj.get("enabled") {
                None => None,
                Some(Value::Bool(b)) => Some(*b),
                Some(_) => continue,
            };
            let compaction = if prov.supports_model_compaction() {
                match eobj.get("compaction") {
                    None => None,
                    Some(Value::String(raw_mode)) => match ModelCompactionMode::parse(raw_mode) {
                        Some(ModelCompactionMode::Auto) => Some(ModelCompactionMode::Auto),
                        Some(ModelCompactionMode::Disabled) => None,
                        None => continue,
                    },
                    Some(_) => continue,
                }
            } else {
                None
            };
            if enabled.is_none() && compaction.is_none() {
                continue;
            }
            let Some(ts) = eobj
                .get("updatedAt")
                .and_then(Value::as_str)
                .filter(|s| DateTime::parse_from_rfc3339(s).is_ok())
            else {
                continue;
            };
            let Ok(id) = normalize_custom_model_id(id_raw, "model id") else {
                continue;
            };
            by_id.insert(
                id.clone(),
                ModelPreferenceEntry {
                    id,
                    enabled,
                    compaction,
                    updated_at: ts.to_string(),
                },
            );
        }
        if !by_id.is_empty() {
            let mut list: Vec<ModelPreferenceEntry> = by_id.into_values().collect();
            list.sort_by(|a, b| a.id.cmp(&b.id));
            providers.insert(prov, list);
        }
    }

    Ok(ModelPreferencesStore {
        version: 1,
        updated_at: updated_at.to_string(),
        providers,
    })
}

fn read_model_preferences_store_from_file_sync(file_path: &Path) -> Result<ModelPreferencesStore> {
    let raw = match read_store_file_to_string(file_path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ModelPreferencesStore::empty());
        }
        Err(source) => {
            return Err(ConfigError::Io {
                path: file_path.to_path_buf(),
                source,
            });
        }
    };
    match parse_model_preferences_store_json(&raw, file_path) {
        Ok(store) => Ok(store),
        Err(ConfigError::InvalidJson { .. } | ConfigError::Validation(_)) => {
            Ok(ModelPreferencesStore::empty())
        }
        Err(e) => Err(e),
    }
}

pub fn read_model_preferences_store_sync(paths: &AiCoworkerPaths) -> Result<ModelPreferencesStore> {
    read_model_preferences_store_from_file_sync(&model_preferences_store_path(paths))
}

/// Reads the persisted compaction mode for `(provider, model_id)` under a Cowork home root
/// directory (`<root_dir>/config/model-preferences.json`), defaulting to `Disabled` on missing
/// or unreadable stores.
pub fn read_model_compaction_mode_for_root_sync(
    root_dir: &Path,
    provider: ProviderName,
    model_id: &str,
) -> ModelCompactionMode {
    if !provider.supports_model_compaction() {
        return ModelCompactionMode::Disabled;
    }
    let file_path = root_dir
        .join("config")
        .join(MODEL_PREFERENCES_STORE_FILENAME);
    read_model_preferences_store_from_file_sync(&file_path)
        .map(|store| store.compaction_mode(provider, model_id))
        .unwrap_or(ModelCompactionMode::Disabled)
}

/// Strict read used before mutating `model-preferences.json`: fails closed on corrupt or
/// unrecognized store versions instead of wiping the existing file.
fn read_model_preferences_store_for_update_sync(
    paths: &AiCoworkerPaths,
) -> Result<ModelPreferencesStore> {
    let file_path = model_preferences_store_path(paths);
    let raw = match read_store_file_to_string(&file_path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ModelPreferencesStore::empty());
        }
        Err(source) => {
            return Err(ConfigError::Io {
                path: file_path,
                source,
            });
        }
    };
    parse_model_preferences_store_json(&raw, &file_path)
}

pub async fn read_model_preferences_store(
    paths: &AiCoworkerPaths,
) -> Result<ModelPreferencesStore> {
    read_model_preferences_store_sync(paths)
}

pub async fn write_model_preferences_store(
    paths: &AiCoworkerPaths,
    store: &ModelPreferencesStore,
) -> Result<()> {
    ensure_ai_coworker_home(paths)?;
    let file_path = model_preferences_store_path(paths);
    let payload =
        serde_json::to_string_pretty(store).map_err(|e| ConfigError::Validation(e.to_string()))?;
    write_text_file_atomic(&file_path, &payload, Some(0o600))?;
    harden_private_file_sync(&file_path);
    Ok(())
}

pub async fn set_model_preferences(
    paths: &AiCoworkerPaths,
    provider: ProviderName,
    models: &[ModelPreferenceUpdate],
) -> Result<()> {
    if !provider.supports_model_preferences() {
        return Err(ConfigError::UnsupportedProvider(
            provider.as_str().to_string(),
            "model preferences",
        ));
    }
    if models.is_empty() {
        return Ok(());
    }
    let file_path = model_preferences_store_path(paths);
    let lock_root = file_lock_root_for_cowork_home(&paths.root_dir);

    with_file_lock(
        &file_path,
        || async {
            let mut store = read_model_preferences_store_for_update_sync(paths)?;
            let now = Utc::now().to_rfc3339();
            let list = store.providers.entry(provider).or_default();
            let mut by_id: HashMap<String, ModelPreferenceEntry> =
                list.drain(..).map(|e| (e.id.clone(), e)).collect();
            for item in models {
                let id = normalize_custom_model_id(&item.id, "model id")?;
                let existing_compaction = by_id.get(&id).and_then(|e| e.compaction);
                by_id.insert(
                    id.clone(),
                    ModelPreferenceEntry {
                        id,
                        enabled: Some(item.enabled),
                        compaction: existing_compaction,
                        updated_at: now.clone(),
                    },
                );
            }
            let mut sorted: Vec<ModelPreferenceEntry> = by_id.into_values().collect();
            sorted.sort_by(|a, b| a.id.cmp(&b.id));
            store.providers.insert(provider, sorted);
            store.updated_at = now;
            write_model_preferences_store(paths, &store).await
        },
        FileLockOptions {
            lock_root: Some(lock_root),
            ..Default::default()
        },
    )
    .await
}

/// Updates the server-side context compaction preference for a single model, preserving any
/// existing `enabled` override without forcing one when none was set.
pub async fn set_model_compaction(
    paths: &AiCoworkerPaths,
    provider: ProviderName,
    model_id: &str,
    compaction: ModelCompactionMode,
) -> Result<()> {
    if !provider.supports_model_compaction() {
        return Err(ConfigError::UnsupportedProvider(
            provider.as_str().to_string(),
            "context compaction",
        ));
    }
    let id = normalize_custom_model_id(model_id, "model id")?;
    let file_path = model_preferences_store_path(paths);
    let lock_root = file_lock_root_for_cowork_home(&paths.root_dir);

    with_file_lock(
        &file_path,
        || async {
            let mut store = read_model_preferences_store_for_update_sync(paths)?;
            let now = Utc::now().to_rfc3339();
            let mut by_id: HashMap<String, ModelPreferenceEntry> = store
                .providers
                .remove(&provider)
                .unwrap_or_default()
                .into_iter()
                .map(|e| (e.id.clone(), e))
                .collect();
            let existing_enabled = by_id.get(&id).and_then(|e| e.enabled);
            let next_compaction = match compaction {
                ModelCompactionMode::Auto => Some(ModelCompactionMode::Auto),
                ModelCompactionMode::Disabled => None,
            };
            if existing_enabled.is_none() && next_compaction.is_none() {
                by_id.remove(&id);
            } else {
                by_id.insert(
                    id.clone(),
                    ModelPreferenceEntry {
                        id: id.clone(),
                        enabled: existing_enabled,
                        compaction: next_compaction,
                        updated_at: now.clone(),
                    },
                );
            }
            if !by_id.is_empty() {
                let mut sorted: Vec<ModelPreferenceEntry> = by_id.into_values().collect();
                sorted.sort_by(|a, b| a.id.cmp(&b.id));
                store.providers.insert(provider, sorted);
            }
            store.updated_at = now;
            write_model_preferences_store(paths, &store).await
        },
        FileLockOptions {
            lock_root: Some(lock_root),
            ..Default::default()
        },
    )
    .await
}

pub async fn reset_model_preferences(
    paths: &AiCoworkerPaths,
    provider: ProviderName,
) -> Result<()> {
    if !provider.supports_model_preferences() {
        return Err(ConfigError::UnsupportedProvider(
            provider.as_str().to_string(),
            "model preferences",
        ));
    }
    let file_path = model_preferences_store_path(paths);
    let lock_root = file_lock_root_for_cowork_home(&paths.root_dir);

    with_file_lock(
        &file_path,
        || async {
            let mut store = read_model_preferences_store_for_update_sync(paths)?;
            if store.providers.remove(&provider).is_none() {
                return Ok(());
            }
            store.updated_at = Utc::now().to_rfc3339();
            write_model_preferences_store(paths, &store).await
        },
        FileLockOptions {
            lock_root: Some(lock_root),
            ..Default::default()
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::get_ai_coworker_paths;

    #[tokio::test]
    async fn compaction_preference_round_trips_and_preserves_enabled_override() {
        let dir = tempfile::tempdir().unwrap();
        let paths = get_ai_coworker_paths(Some(dir.path()), &HashMap::new());

        // Unsupported provider rejected.
        assert!(
            set_model_compaction(
                &paths,
                ProviderName::Openai,
                "gpt-5",
                ModelCompactionMode::Auto
            )
            .await
            .is_err()
        );

        // Setting auto without an enabled override leaves `enabled` unset.
        set_model_compaction(
            &paths,
            ProviderName::Google,
            "gemini-2.5-pro",
            ModelCompactionMode::Auto,
        )
        .await
        .unwrap();
        let store = read_model_preferences_store(&paths).await.unwrap();
        assert_eq!(
            store.compaction_mode(ProviderName::Google, "gemini-2.5-pro"),
            ModelCompactionMode::Auto
        );
        assert_eq!(store.providers[&ProviderName::Google][0].enabled, None);
        assert_eq!(
            read_model_compaction_mode_for_root_sync(
                &paths.root_dir,
                ProviderName::Google,
                "gemini-2.5-pro"
            ),
            ModelCompactionMode::Auto
        );

        // Toggling `enabled` preserves `compaction`.
        set_model_preferences(
            &paths,
            ProviderName::Google,
            &[ModelPreferenceUpdate {
                id: "gemini-2.5-pro".into(),
                enabled: false,
            }],
        )
        .await
        .unwrap();
        let store = read_model_preferences_store(&paths).await.unwrap();
        assert_eq!(
            store.compaction_mode(ProviderName::Google, "gemini-2.5-pro"),
            ModelCompactionMode::Auto
        );
        assert_eq!(
            store.providers[&ProviderName::Google][0].enabled,
            Some(false)
        );

        // Disabling compaction preserves the `enabled` override.
        set_model_compaction(
            &paths,
            ProviderName::Google,
            "gemini-2.5-pro",
            ModelCompactionMode::Disabled,
        )
        .await
        .unwrap();
        let store = read_model_preferences_store(&paths).await.unwrap();
        assert_eq!(
            store.compaction_mode(ProviderName::Google, "gemini-2.5-pro"),
            ModelCompactionMode::Disabled
        );
        assert_eq!(
            store.providers[&ProviderName::Google][0].enabled,
            Some(false)
        );

        // Disabling compaction on a model without an `enabled` override prunes the entry.
        set_model_compaction(
            &paths,
            ProviderName::Google,
            "gemini-2.5-flash",
            ModelCompactionMode::Auto,
        )
        .await
        .unwrap();
        set_model_compaction(
            &paths,
            ProviderName::Google,
            "gemini-2.5-flash",
            ModelCompactionMode::Disabled,
        )
        .await
        .unwrap();
        let store = read_model_preferences_store(&paths).await.unwrap();
        assert_eq!(store.providers[&ProviderName::Google].len(), 1);
    }
}
