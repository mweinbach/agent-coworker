use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::read_store_file_to_string;
use crate::error::{ConfigError, Result};
use crate::file_lock::{FileLockOptions, file_lock_root_for_cowork_home, with_file_lock};
use crate::paths::{
    AiCoworkerPaths, ensure_ai_coworker_home, get_ai_coworker_paths, harden_private_file_sync,
    write_text_file_atomic,
};
use crate::providers::ProviderName;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionMode {
    ApiKey,
    Oauth,
    OauthPending,
    Credentials,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredConnection {
    pub service: ProviderName,
    pub mode: ConnectionMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values: Option<HashMap<String, String>>,
    pub updated_at: String,
}

fn redacted_opt(value: &Option<String>) -> Option<&'static str> {
    value.as_ref().map(|_| "[REDACTED]")
}

impl fmt::Debug for StoredConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_values: Option<BTreeMap<&str, &str>> = self.values.as_ref().map(|map| {
            map.keys()
                .map(|k| (k.as_str(), "[REDACTED]"))
                .collect::<BTreeMap<_, _>>()
        });
        f.debug_struct("StoredConnection")
            .field("service", &self.service)
            .field("mode", &self.mode)
            .field("method_id", &self.method_id)
            .field("api_key", &redacted_opt(&self.api_key))
            .field("values", &redacted_values)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolApiKeys {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exa: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub perplexity: Option<String>,
}

impl fmt::Debug for ToolApiKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolApiKeys")
            .field("exa", &redacted_opt(&self.exa))
            .field("parallel", &redacted_opt(&self.parallel))
            .field("perplexity", &redacted_opt(&self.perplexity))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionStore {
    pub version: u8,
    pub updated_at: String,
    pub services: HashMap<ProviderName, StoredConnection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_api_keys: Option<ToolApiKeys>,
}

impl ConnectionStore {
    pub fn empty() -> Self {
        Self {
            version: 1,
            updated_at: Utc::now().to_rfc3339(),
            services: HashMap::new(),
            tool_api_keys: None,
        }
    }

    /// The trimmed API key saved for `provider`, when its connection is in API-key mode.
    pub fn provider_api_key(&self, provider: ProviderName) -> Option<String> {
        let entry = self.services.get(&provider)?;
        if entry.mode != ConnectionMode::ApiKey {
            return None;
        }
        entry
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    }
}

fn validate_iso_timestamp(ts: &str) -> bool {
    DateTime::parse_from_rfc3339(ts).is_ok()
}

/// Parses and validates `connections.json` identically to `src/store/connections.ts`,
/// skipping unknown service keys while rejecting mismatched `service` fields or unknown top-level keys.
pub fn parse_connection_store_json(raw: &str, file_path: &Path) -> Result<ConnectionStore> {
    let value: Value = serde_json::from_str(raw).map_err(|e| ConfigError::InvalidJson {
        path: file_path.to_path_buf(),
        message: e.to_string(),
    })?;
    let Some(obj) = value.as_object() else {
        return Err(ConfigError::Validation(
            "Invalid connection store schema: root must be object".to_string(),
        ));
    };

    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "version" | "updatedAt" | "services" | "toolApiKeys"
        ) {
            return Err(ConfigError::Validation(format!(
                "Invalid connection store schema: unrecognized key {key}"
            )));
        }
    }

    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(ConfigError::Validation(
            "Invalid connection store schema: version must be 1".to_string(),
        ));
    }
    let Some(updated_at) = obj
        .get("updatedAt")
        .and_then(Value::as_str)
        .filter(|s| validate_iso_timestamp(s))
    else {
        return Err(ConfigError::Validation(
            "Invalid connection store schema: invalid updatedAt".to_string(),
        ));
    };
    let Some(raw_services) = obj.get("services").and_then(Value::as_object) else {
        return Err(ConfigError::Validation(
            "Invalid connection store schema: services must be object".to_string(),
        ));
    };

    let mut services = HashMap::new();
    for (service_key, conn_val) in raw_services {
        let Some(provider) = ProviderName::parse(service_key) else {
            // Unknown provider keys are skipped cleanly per `src/store/connections.ts`.
            continue;
        };
        let Some(conn_obj) = conn_val.as_object() else {
            return Err(ConfigError::Validation(format!(
                "Invalid connection entry for {service_key}"
            )));
        };
        let inner_service = conn_obj
            .get("service")
            .and_then(Value::as_str)
            .and_then(ProviderName::parse);
        if inner_service != Some(provider) {
            return Err(ConfigError::Validation(format!(
                "Connection service mismatch for key {service_key}"
            )));
        }
        // Decode the normalized entry: the TS schema trimmed `service` (`z.string().trim()`), so
        // a legacy `" openai "` must decode as `"openai"` instead of failing the whole store.
        let mut normalized_conn = conn_obj.clone();
        normalized_conn.insert(
            "service".to_string(),
            Value::String(provider.as_str().to_string()),
        );
        let parsed_conn: StoredConnection = serde_json::from_value(Value::Object(normalized_conn))
            .map_err(|e| {
                ConfigError::Validation(format!("Invalid connection entry for {service_key}: {e}"))
            })?;
        if !validate_iso_timestamp(&parsed_conn.updated_at) {
            return Err(ConfigError::Validation(format!(
                "Invalid updatedAt for {service_key}"
            )));
        }
        services.insert(provider, parsed_conn);
    }

    let tool_api_keys = match obj.get("toolApiKeys") {
        Some(v) if !v.is_null() => Some(
            serde_json::from_value::<ToolApiKeys>(v.clone())
                .map_err(|e| ConfigError::Validation(format!("Invalid toolApiKeys: {e}")))?,
        ),
        _ => None,
    };

    Ok(ConnectionStore {
        version: 1,
        updated_at: updated_at.to_string(),
        services,
        tool_api_keys,
    })
}

/// Reads `connections.json` for display/lookup. Like `readConnectionStore` in
/// `src/store/connections.ts`, an unparseable store reads as empty; mutations must use
/// [`read_connection_store_for_update_sync`] instead so they never overwrite it.
pub fn read_connection_store_sync(paths: &AiCoworkerPaths) -> Result<ConnectionStore> {
    match read_connection_store_for_update_sync(paths) {
        Ok(store) => Ok(store),
        Err(ConfigError::InvalidJson { .. } | ConfigError::Validation(_)) => {
            Ok(ConnectionStore::empty())
        }
        Err(other) => Err(other),
    }
}

/// Reads `connections.json` as the base for a read-modify-write. A missing file is an empty
/// store, but an unreadable one is an error: writing an empty store back would silently discard
/// every credential it still holds.
pub fn read_connection_store_for_update_sync(paths: &AiCoworkerPaths) -> Result<ConnectionStore> {
    ensure_ai_coworker_home(paths)?;
    let raw = match read_store_file_to_string(&paths.connections_file) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ConnectionStore::empty()),
        Err(source) => {
            return Err(ConfigError::Io {
                path: paths.connections_file.clone(),
                source,
            });
        }
    };
    parse_connection_store_json(&raw, &paths.connections_file).map_err(|err| match err {
        ConfigError::InvalidJson { .. } | ConfigError::Validation(_) => {
            ConfigError::Validation(format!(
                "Refusing to update unreadable connection store at {}: {err}",
                paths.connections_file.display()
            ))
        }
        other => other,
    })
}

pub async fn read_connection_store(paths: &AiCoworkerPaths) -> Result<ConnectionStore> {
    read_connection_store_sync(paths)
}

/// The entries in `connections.json` for providers this version doesn't know, as they are.
fn unknown_services(path: &Path) -> Result<Map<String, Value>> {
    let raw = match read_store_file_to_string(path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(source) => {
            return Err(ConfigError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let mut file: Value = serde_json::from_str(&raw).unwrap_or_default();
    let Some(Value::Object(services)) = file.get_mut("services").map(Value::take) else {
        return Ok(Map::new());
    };
    Ok(services
        .into_iter()
        .filter(|(key, _)| ProviderName::parse(key).is_none())
        .collect())
}

/// `connections.json` with the entries of unknown providers beside those of `ConnectionStore`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConnectionStoreFile<'a> {
    version: u8,
    updated_at: &'a str,
    services: BTreeMap<&'a str, ServiceEntry<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_api_keys: Option<&'a ToolApiKeys>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum ServiceEntry<'a> {
    Known(&'a StoredConnection),
    Unknown(&'a Value),
}

/// Replaces `connections.json`. Another version of Cowork may have saved providers this one doesn't
/// know, and their entries stay. Call it while holding the file's lock.
pub async fn write_connection_store(
    paths: &AiCoworkerPaths,
    store: &ConnectionStore,
) -> Result<()> {
    ensure_ai_coworker_home(paths)?;
    let unknown = unknown_services(&paths.connections_file)?;
    let known = store.services.iter();
    let file = ConnectionStoreFile {
        version: store.version,
        updated_at: &store.updated_at,
        services: known
            .map(|(provider, entry)| (provider.as_str(), ServiceEntry::Known(entry)))
            .chain(
                unknown
                    .iter()
                    .map(|(key, entry)| (key.as_str(), ServiceEntry::Unknown(entry))),
            )
            .collect(),
        tool_api_keys: store.tool_api_keys.as_ref(),
    };
    let serialized =
        serde_json::to_string_pretty(&file).map_err(|e| ConfigError::Validation(e.to_string()))?;
    write_text_file_atomic(&paths.connections_file, &serialized, Some(0o600))?;
    harden_private_file_sync(&paths.connections_file);
    Ok(())
}

pub async fn save_provider_connection(
    paths: &AiCoworkerPaths,
    connection: StoredConnection,
) -> Result<ConnectionStore> {
    // One bad date would make the whole store unreadable.
    if !validate_iso_timestamp(&connection.updated_at) {
        return Err(ConfigError::Validation(format!(
            "Invalid updatedAt for {}",
            connection.service.as_str()
        )));
    }
    let lock_root = file_lock_root_for_cowork_home(&paths.root_dir);
    with_file_lock(
        &paths.connections_file,
        || async {
            let mut store = read_connection_store_for_update_sync(paths)?;
            store.updated_at = connection.updated_at.clone();
            store.services.insert(connection.service, connection);
            write_connection_store(paths, &store).await?;
            Ok(store)
        },
        FileLockOptions {
            lock_root: Some(lock_root),
            ..Default::default()
        },
    )
    .await
}

pub async fn remove_provider_connection(
    paths: &AiCoworkerPaths,
    provider: ProviderName,
) -> Result<ConnectionStore> {
    let lock_root = file_lock_root_for_cowork_home(&paths.root_dir);
    with_file_lock(
        &paths.connections_file,
        || async {
            let mut store = read_connection_store_for_update_sync(paths)?;
            store.services.remove(&provider);
            store.updated_at = Utc::now().to_rfc3339();
            write_connection_store(paths, &store).await?;
            Ok(store)
        },
        FileLockOptions {
            lock_root: Some(lock_root),
            ..Default::default()
        },
    )
    .await
}

/// Looks up a saved API key for `provider` from `<homedir>/.cowork/auth/connections.json`.
pub fn get_saved_provider_api_key(
    homedir: &Path,
    provider: ProviderName,
) -> Result<Option<String>> {
    let empty_env = HashMap::new();
    let paths = get_ai_coworker_paths(Some(homedir), &empty_env);
    let raw = match read_store_file_to_string(&paths.connections_file) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ConfigError::Io {
                path: paths.connections_file,
                source,
            });
        }
    };
    let parsed = parse_connection_store_json(&raw, &paths.connections_file)?;
    if let Some(conn) = parsed.services.get(&provider)
        && conn.mode == ConnectionMode::ApiKey
        && let Some(key) = conn.api_key.as_ref().filter(|s| !s.trim().is_empty())
    {
        return Ok(Some(key.clone()));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn temp_paths() -> (tempfile::TempDir, AiCoworkerPaths) {
        let tmp = tempfile::tempdir().unwrap();
        let paths = get_ai_coworker_paths(Some(tmp.path()), &HashMap::new());
        ensure_ai_coworker_home(&paths).unwrap();
        (tmp, paths)
    }

    fn anthropic_connection() -> StoredConnection {
        StoredConnection {
            service: ProviderName::Anthropic,
            mode: ConnectionMode::ApiKey,
            method_id: None,
            api_key: Some("sk-ant-new".to_string()),
            values: None,
            updated_at: "2026-01-02T00:00:00.000Z".to_string(),
        }
    }

    #[tokio::test]
    async fn legacy_untrimmed_service_is_normalized_and_kept_on_save() {
        let (_tmp, paths) = temp_paths();
        let legacy = r#"{
  "version": 1,
  "updatedAt": "2026-01-01T00:00:00.000Z",
  "services": {
    "openai": {
      "service": " openai ",
      "mode": "api_key",
      "apiKey": "sk-openai-legacy",
      "updatedAt": "2026-01-01T00:00:00.000Z"
    }
  }
}"#;
        fs::write(&paths.connections_file, legacy).unwrap();

        let parsed = parse_connection_store_json(legacy, &paths.connections_file).unwrap();
        let openai = parsed.services.get(&ProviderName::Openai).unwrap();
        assert_eq!(openai.service, ProviderName::Openai);
        assert_eq!(openai.api_key.as_deref(), Some("sk-openai-legacy"));

        let saved = save_provider_connection(&paths, anthropic_connection())
            .await
            .unwrap();
        assert_eq!(saved.services.len(), 2);

        let raw = fs::read_to_string(&paths.connections_file).unwrap();
        let reread = parse_connection_store_json(&raw, &paths.connections_file).unwrap();
        assert_eq!(
            reread.provider_api_key(ProviderName::Openai).as_deref(),
            Some("sk-openai-legacy")
        );
        assert_eq!(
            reread.provider_api_key(ProviderName::Anthropic).as_deref(),
            Some("sk-ant-new")
        );
        let on_disk: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(on_disk["services"]["openai"]["service"], "openai");
    }

    #[tokio::test]
    async fn mutations_refuse_to_clobber_an_unreadable_store() {
        let (_tmp, paths) = temp_paths();
        let unreadable = r#"{
  "version": 1,
  "updatedAt": "2026-01-01T00:00:00.000Z",
  "services": {
    "openai": { "service": "openai", "mode": "not-a-mode", "apiKey": "sk-keep", "updatedAt": "2026-01-01T00:00:00.000Z" }
  }
}"#;
        fs::write(&paths.connections_file, unreadable).unwrap();

        // Display reads stay lenient, matching `readConnectionStore`.
        assert!(
            read_connection_store_sync(&paths)
                .unwrap()
                .services
                .is_empty()
        );

        let save_err = save_provider_connection(&paths, anthropic_connection())
            .await
            .unwrap_err();
        assert!(
            save_err.to_string().contains("Refusing to update"),
            "{save_err}"
        );
        assert!(
            remove_provider_connection(&paths, ProviderName::Openai)
                .await
                .is_err()
        );
        assert!(read_connection_store_for_update_sync(&paths).is_err());
        assert_eq!(
            fs::read_to_string(&paths.connections_file).unwrap(),
            unreadable
        );

        fs::write(&paths.connections_file, "{ not json").unwrap();
        assert!(
            save_provider_connection(&paths, anthropic_connection())
                .await
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(&paths.connections_file).unwrap(),
            "{ not json"
        );
    }

    #[tokio::test]
    async fn save_into_missing_store_creates_it() {
        let (_tmp, paths) = temp_paths();
        let saved = save_provider_connection(&paths, anthropic_connection())
            .await
            .unwrap();
        assert_eq!(saved.services.len(), 1);
        assert!(paths.connections_file.exists());
    }

    #[test]
    fn debug_redacts_saved_secrets() {
        let mut conn = anthropic_connection();
        conn.api_key = Some("sk-ant-super-secret".into());
        conn.values = Some(HashMap::from([(
            "secretAccessKey".into(),
            "aws-very-secret".into(),
        )]));
        let keys = ToolApiKeys {
            exa: Some("exa-secret".into()),
            parallel: Some("parallel-secret".into()),
            perplexity: Some("perplexity-secret".into()),
        };
        let rendered = format!("{conn:?} {keys:?}");
        for secret in [
            "sk-ant-super-secret",
            "aws-very-secret",
            "exa-secret",
            "parallel-secret",
            "perplexity-secret",
        ] {
            assert!(!rendered.contains(secret), "leaked {secret} in {rendered}");
        }
        assert!(rendered.contains("secretAccessKey"));
        assert!(rendered.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn a_connection_with_a_bad_date_is_refused_and_the_store_stays_readable() {
        let (_tmp, paths) = temp_paths();
        save_provider_connection(&paths, anthropic_connection())
            .await
            .unwrap();
        let before = fs::read_to_string(&paths.connections_file).unwrap();

        let mut bad = anthropic_connection();
        bad.service = ProviderName::Openai;
        bad.updated_at = "yesterday".to_string();
        let err = save_provider_connection(&paths, bad).await.unwrap_err();
        assert!(
            err.to_string().contains("Invalid updatedAt for openai"),
            "{err}"
        );
        assert_eq!(fs::read_to_string(&paths.connections_file).unwrap(), before);
    }

    /// Another version of Cowork may know providers this one doesn't. Their keys must survive.
    #[tokio::test]
    async fn changes_keep_connections_of_unknown_providers() {
        let (_tmp, paths) = temp_paths();
        let future = serde_json::json!({
            "service": "future-provider", "mode": "device_code", "apiKey": "future-key", "extra": { "a": [1, null] }
        });
        let store = serde_json::json!({
            "version": 1, "updatedAt": "2026-01-01T00:00:00.000Z", "services": { "future-provider": future }
        });
        fs::write(&paths.connections_file, store.to_string()).unwrap();
        let on_disk = || -> Value {
            serde_json::from_str(&fs::read_to_string(&paths.connections_file).unwrap()).unwrap()
        };

        let saved = save_provider_connection(&paths, anthropic_connection())
            .await
            .unwrap();
        assert_eq!(saved.services.len(), 1);
        assert_eq!(on_disk()["services"]["future-provider"], future);
        assert_eq!(on_disk()["services"]["anthropic"]["apiKey"], "sk-ant-new");

        remove_provider_connection(&paths, ProviderName::Anthropic)
            .await
            .unwrap();
        assert_eq!(
            on_disk()["services"],
            serde_json::json!({ "future-provider": future })
        );
    }
}
