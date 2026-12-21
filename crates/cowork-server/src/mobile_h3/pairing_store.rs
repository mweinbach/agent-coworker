use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use cowork_config::now_iso;
use cowork_config::sync::RwLock;
use cowork_config::{canonicalize_sync, ensure_private_dir_sync, write_text_file_atomic};
use cowork_storage::safe_open::{open_no_follow, restore_blocking_mode};
use data_encoding::BASE64URL_NOPAD;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex as AsyncMutex;

use crate::mobile_h3::cert::resolve_h3_pairing_store_dir;
use crate::security::constant_time_token_eq;
use crate::startup::{MobileDevicePermissions, MobileTrustedDevice};

const DEVICES_FILE_NAME: &str = "devices.json";
const MAX_DEVICES_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct H3TrustedDeviceRecord {
    pub device_id: String,
    pub identity_pub: String,
    pub display_name: Option<String>,
    pub fingerprint: String,
    pub session_token_hash: String,
    pub last_paired_at: String,
    pub last_connected_at: Option<String>,
    pub permissions: MobileDevicePermissions,
}

impl H3TrustedDeviceRecord {
    pub fn to_summary(&self) -> MobileTrustedDevice {
        MobileTrustedDevice {
            device_id: self.device_id.clone(),
            fingerprint: self.fingerprint.clone(),
            display_name: self.display_name.clone(),
            last_paired_at: Some(self.last_paired_at.clone()),
            last_connected_at: self.last_connected_at.clone(),
            permissions: self.permissions.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct H3PairingStoreState {
    pub version: u8,
    pub trusted_devices: Vec<H3TrustedDeviceRecord>,
}

impl Default for H3PairingStoreState {
    fn default() -> Self {
        Self {
            version: 1,
            trusted_devices: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedDeviceId<'a> {
    Any,
    Header(Option<&'a str>),
}

fn store_locks() -> &'static RwLock<HashMap<PathBuf, Arc<AsyncMutex<()>>>> {
    static LOCKS: OnceLock<RwLock<HashMap<PathBuf, Arc<AsyncMutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| RwLock::new(HashMap::new()))
}

fn lock_for_store(store_root: &Path) -> Arc<AsyncMutex<()>> {
    let key = canonicalize_sync(store_root);
    Arc::clone(
        store_locks()
            .write()
            .entry(key)
            .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
    )
}

fn resolve_devices_file(store_root: &Path) -> PathBuf {
    resolve_h3_pairing_store_dir(store_root).join(DEVICES_FILE_NAME)
}

pub fn sha256_base64url(value: &str) -> String {
    BASE64URL_NOPAD.encode(&Sha256::digest(value.as_bytes()))
}

fn trimmed_non_empty(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn normalize_permissions(raw: Option<&Value>) -> MobileDevicePermissions {
    let mut perms = MobileDevicePermissions::default();
    let Some(obj) = raw.and_then(Value::as_object) else {
        return perms;
    };
    perms.turns = obj.get("turns").and_then(Value::as_bool) == Some(true);
    perms.server_requests = obj.get("serverRequests").and_then(Value::as_bool) == Some(true);
    perms.provider_auth = obj.get("providerAuth").and_then(Value::as_bool) == Some(true);
    perms.mcp_auth = obj.get("mcpAuth").and_then(Value::as_bool) == Some(true);
    perms.workspace_settings = obj.get("workspaceSettings").and_then(Value::as_bool) == Some(true);
    perms.backups = obj.get("backups").and_then(Value::as_bool) == Some(true);
    perms.conversations = obj.get("conversations").and_then(Value::as_bool) == Some(true);

    // Grandfather devices paired before `conversations` existed in `devices.json`.
    if !obj.contains_key("conversations") {
        perms.conversations = true;
    }
    perms
}

fn normalize_device_record(raw: &Value) -> Option<H3TrustedDeviceRecord> {
    let obj = raw.as_object()?;
    let device_id = trimmed_non_empty(obj.get("deviceId"))?;
    let identity_pub = trimmed_non_empty(obj.get("identityPub"))?;
    let fingerprint = trimmed_non_empty(obj.get("fingerprint"))?;
    let session_token_hash = trimmed_non_empty(obj.get("sessionTokenHash"))?;
    let display_name = trimmed_non_empty(obj.get("displayName"));
    let last_paired_at = trimmed_non_empty(obj.get("lastPairedAt")).unwrap_or_else(now_iso);
    let last_connected_at = trimmed_non_empty(obj.get("lastConnectedAt"));
    let permissions = normalize_permissions(obj.get("permissions"));

    Some(H3TrustedDeviceRecord {
        device_id,
        identity_pub,
        display_name,
        fingerprint,
        session_token_hash,
        last_paired_at,
        last_connected_at,
        permissions,
    })
}

fn normalize_store_state(raw: &Value) -> H3PairingStoreState {
    let Some(obj) = raw.as_object() else {
        return H3PairingStoreState::default();
    };
    let trusted_devices = obj
        .get("trustedDevices")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(normalize_device_record).collect())
        .unwrap_or_default();
    H3PairingStoreState {
        version: 1,
        trusted_devices,
    }
}

pub(super) fn read_regular_file_bounded(path: &Path, max_bytes: u64) -> io::Result<String> {
    let file = open_no_follow(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is not a regular file",
        ));
    }
    if meta.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds maximum size of {max_bytes} bytes"),
        ));
    }
    restore_blocking_mode(&file);
    let mut buf = Vec::with_capacity(meta.len().min(64 * 1024) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds maximum size of {max_bytes} bytes"),
        ));
    }
    String::from_utf8(buf).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

fn load_store_unlocked(store_root: &Path) -> anyhow::Result<H3PairingStoreState> {
    let path = resolve_devices_file(store_root);
    let raw = match read_regular_file_bounded(&path, MAX_DEVICES_FILE_BYTES) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(H3PairingStoreState::default());
        }
        Err(err) => {
            anyhow::bail!("failed to read pairing store {}: {err}", path.display());
        }
    };
    let val: Value = serde_json::from_str(&raw).map_err(|err| {
        anyhow::anyhow!("failed to parse pairing store {}: {err}", path.display())
    })?;
    if !val.is_object() {
        anyhow::bail!(
            "failed to parse pairing store {}: expected a JSON object",
            path.display()
        );
    }
    Ok(normalize_store_state(&val))
}

fn load_store_or_default(store_root: &Path) -> H3PairingStoreState {
    match load_store_unlocked(store_root) {
        Ok(state) => state,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "failed to read mobile pairing store; treating as empty for read"
            );
            H3PairingStoreState::default()
        }
    }
}

fn persist_store_unlocked(
    store_root: &Path,
    state: &H3PairingStoreState,
) -> anyhow::Result<H3PairingStoreState> {
    let val = serde_json::to_value(state).unwrap_or_else(|_| json!({}));
    let normalized = normalize_store_state(&val);
    let dir = resolve_h3_pairing_store_dir(store_root);
    ensure_private_dir_sync(&dir)?;
    let path = resolve_devices_file(store_root);
    let serialized = serde_json::to_string_pretty(&normalized)?;
    write_text_file_atomic(&path, &serialized, Some(0o600))?;
    Ok(normalized)
}

pub async fn load_h3_pairing_store_state(store_root: &Path) -> H3PairingStoreState {
    load_store_or_default(store_root)
}

pub async fn list_h3_trusted_devices(store_root: &Path) -> Vec<H3TrustedDeviceRecord> {
    load_store_or_default(store_root).trusted_devices
}

pub async fn remember_h3_trusted_device(
    store_root: &Path,
    device_id: &str,
    identity_pub: &str,
    display_name: Option<&str>,
    session_token: &str,
) -> anyhow::Result<H3TrustedDeviceRecord> {
    let mutex = lock_for_store(store_root);
    let _guard = mutex.lock().await;

    let now = now_iso();
    let fp_full = sha256_base64url(identity_pub);
    let fingerprint = fp_full.chars().take(16).collect::<String>();
    let state = load_store_unlocked(store_root)?;
    let existing = state
        .trusted_devices
        .iter()
        .find(|d| d.device_id == device_id);

    let permissions = match existing {
        Some(prev) if prev.identity_pub == identity_pub => prev.permissions.clone(),
        _ => MobileDevicePermissions::default(),
    };

    let record = H3TrustedDeviceRecord {
        device_id: device_id.to_owned(),
        identity_pub: identity_pub.to_owned(),
        display_name: display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        fingerprint,
        session_token_hash: sha256_base64url(session_token),
        last_paired_at: now.clone(),
        last_connected_at: Some(now),
        permissions,
    };

    let mut trusted_devices: Vec<H3TrustedDeviceRecord> = state
        .trusted_devices
        .into_iter()
        .filter(|d| d.device_id != device_id)
        .collect();
    trusted_devices.insert(0, record.clone());
    persist_store_unlocked(
        store_root,
        &H3PairingStoreState {
            version: 1,
            trusted_devices,
        },
    )?;
    Ok(record)
}

pub fn apply_permission_patch(perms: &mut MobileDevicePermissions, patch: &Map<String, Value>) {
    if let Some(v) = patch.get("turns").and_then(Value::as_bool) {
        perms.turns = v;
    }
    if let Some(v) = patch.get("serverRequests").and_then(Value::as_bool) {
        perms.server_requests = v;
    }
    if let Some(v) = patch.get("providerAuth").and_then(Value::as_bool) {
        perms.provider_auth = v;
    }
    if let Some(v) = patch.get("mcpAuth").and_then(Value::as_bool) {
        perms.mcp_auth = v;
    }
    if let Some(v) = patch.get("workspaceSettings").and_then(Value::as_bool) {
        perms.workspace_settings = v;
    }
    if let Some(v) = patch.get("backups").and_then(Value::as_bool) {
        perms.backups = v;
    }
    if let Some(v) = patch.get("conversations").and_then(Value::as_bool) {
        perms.conversations = v;
    }
}

pub async fn update_h3_trusted_device_permissions(
    store_root: &Path,
    device_id: &str,
    permissions_patch: &Map<String, Value>,
) -> anyhow::Result<Option<H3TrustedDeviceRecord>> {
    let normalized_id = device_id.trim();
    if normalized_id.is_empty() {
        return Ok(None);
    }
    let mutex = lock_for_store(store_root);
    let _guard = mutex.lock().await;

    let mut state = load_store_unlocked(store_root)?;
    let Some(target) = state
        .trusted_devices
        .iter_mut()
        .find(|d| d.device_id == normalized_id)
    else {
        return Ok(None);
    };
    apply_permission_patch(&mut target.permissions, permissions_patch);
    let updated = target.clone();
    persist_store_unlocked(store_root, &state)?;
    Ok(Some(updated))
}

fn parse_expected_device_id<'a>(expected: ExpectedDeviceId<'a>) -> Option<Option<&'a str>> {
    match expected {
        ExpectedDeviceId::Any => Some(None),
        ExpectedDeviceId::Header(None) => None,
        ExpectedDeviceId::Header(Some(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(Some(trimmed))
            }
        }
    }
}

pub async fn find_h3_trusted_device_by_session_token(
    store_root: &Path,
    session_token: Option<&str>,
    expected_device_id: ExpectedDeviceId<'_>,
) -> Option<H3TrustedDeviceRecord> {
    let token = session_token.filter(|s| !s.is_empty())?;
    let expected = parse_expected_device_id(expected_device_id)?;
    let token_hash = sha256_base64url(token);
    let state = load_store_or_default(store_root);
    state.trusted_devices.into_iter().find(|d| {
        constant_time_token_eq(Some(token_hash.as_str()), &d.session_token_hash)
            && expected.is_none_or(|expected_id| d.device_id == expected_id)
    })
}

pub async fn verify_h3_session_token(
    store_root: &Path,
    session_token: Option<&str>,
    expected_device_id: ExpectedDeviceId<'_>,
) -> anyhow::Result<Option<H3TrustedDeviceRecord>> {
    let Some(token) = session_token.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let Some(expected) = parse_expected_device_id(expected_device_id) else {
        return Ok(None);
    };
    let mutex = lock_for_store(store_root);
    let _guard = mutex.lock().await;

    let token_hash = sha256_base64url(token);
    let mut state = load_store_unlocked(store_root)?;
    let Some(matched) = state.trusted_devices.iter_mut().find(|d| {
        constant_time_token_eq(Some(token_hash.as_str()), &d.session_token_hash)
            && expected.is_none_or(|expected_id| d.device_id == expected_id)
    }) else {
        return Ok(None);
    };
    matched.last_connected_at = Some(now_iso());
    let updated = matched.clone();
    persist_store_unlocked(store_root, &state)?;
    Ok(Some(updated))
}

pub async fn forget_h3_trusted_device(store_root: &Path, device_id: &str) -> anyhow::Result<bool> {
    let normalized_id = device_id.trim();
    if normalized_id.is_empty() {
        return Ok(false);
    }
    let mutex = lock_for_store(store_root);
    let _guard = mutex.lock().await;

    let mut state = load_store_unlocked(store_root)?;
    let before = state.trusted_devices.len();
    state
        .trusted_devices
        .retain(|d| d.device_id != normalized_id);
    if state.trusted_devices.len() == before {
        return Ok(false);
    }
    persist_store_unlocked(store_root, &state)?;
    Ok(true)
}

pub async fn forget_h3_trusted_devices(store_root: &Path) -> anyhow::Result<()> {
    let mutex = lock_for_store(store_root);
    let _guard = mutex.lock().await;
    persist_store_unlocked(store_root, &H3PairingStoreState::default())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_devices_json_starts_empty_and_verifies_tokens() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        assert!(
            load_h3_pairing_store_state(root)
                .await
                .trusted_devices
                .is_empty()
        );
        assert!(list_h3_trusted_devices(root).await.is_empty());
        assert!(
            find_h3_trusted_device_by_session_token(root, Some("tok-1"), ExpectedDeviceId::Any)
                .await
                .is_none()
        );

        let saved = remember_h3_trusted_device(root, "dev-1", "pub-1", Some("Phone"), "tok-1")
            .await
            .unwrap();
        assert_eq!(saved.device_id, "dev-1");
        assert!(
            find_h3_trusted_device_by_session_token(root, Some("tok-1"), ExpectedDeviceId::Any)
                .await
                .is_some()
        );
        assert!(
            find_h3_trusted_device_by_session_token(root, Some("tok-2"), ExpectedDeviceId::Any)
                .await
                .is_none()
        );
        assert!(
            verify_h3_session_token(root, Some("tok-2"), ExpectedDeviceId::Any)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            verify_h3_session_token(root, Some("tok-1"), ExpectedDeviceId::Header(Some("dev-1")))
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn corrupt_and_non_object_devices_json_are_not_wiped_by_mutations() {
        for raw in ["{not valid json", "[]", "null", "\"str\""] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let dir = resolve_h3_pairing_store_dir(root);
            std::fs::create_dir_all(&dir).unwrap();
            let path = resolve_devices_file(root);
            std::fs::write(&path, raw).unwrap();

            assert!(
                remember_h3_trusted_device(root, "dev-1", "pub-1", None, "tok-1")
                    .await
                    .is_err(),
                "{raw}"
            );
            assert!(
                update_h3_trusted_device_permissions(root, "dev-1", &Map::new())
                    .await
                    .is_err(),
                "{raw}"
            );
            assert!(
                verify_h3_session_token(root, Some("tok-1"), ExpectedDeviceId::Any)
                    .await
                    .is_err(),
                "{raw}"
            );
            assert!(
                forget_h3_trusted_device(root, "dev-1").await.is_err(),
                "{raw}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), raw, "{raw}");

            assert!(
                load_h3_pairing_store_state(root)
                    .await
                    .trusted_devices
                    .is_empty()
            );
            assert!(
                find_h3_trusted_device_by_session_token(root, Some("tok-1"), ExpectedDeviceId::Any)
                    .await
                    .is_none()
            );
        }
    }

    #[tokio::test]
    async fn oversized_devices_json_is_rejected_without_wiping() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = resolve_h3_pairing_store_dir(root);
        std::fs::create_dir_all(&dir).unwrap();
        let path = resolve_devices_file(root);
        let oversized = vec![b' '; (MAX_DEVICES_FILE_BYTES as usize) + 1];
        std::fs::write(&path, &oversized).unwrap();

        assert!(
            remember_h3_trusted_device(root, "dev-1", "pub-1", None, "tok-1")
                .await
                .is_err()
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            oversized.len() as u64
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlink_devices_json_is_rejected_without_following() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let target = tmp.path().join("outside.json");
        let payload = json!({
            "version": 1,
            "trustedDevices": [{
                "deviceId": "dev-1",
                "identityPub": "pub-1",
                "fingerprint": "0123456789abcdef",
                "sessionTokenHash": sha256_base64url("tok-1"),
                "lastPairedAt": "2026-01-01T00:00:00Z",
                "lastConnectedAt": null,
                "permissions": {}
            }]
        })
        .to_string();
        std::fs::write(&target, &payload).unwrap();
        let dir = resolve_h3_pairing_store_dir(root);
        std::fs::create_dir_all(&dir).unwrap();
        let path = resolve_devices_file(root);
        std::os::unix::fs::symlink(&target, &path).unwrap();

        assert!(
            remember_h3_trusted_device(root, "dev-2", "pub-2", None, "tok-2")
                .await
                .is_err()
        );
        assert!(
            find_h3_trusted_device_by_session_token(root, Some("tok-1"), ExpectedDeviceId::Any)
                .await
                .is_none()
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), payload);
    }
}
