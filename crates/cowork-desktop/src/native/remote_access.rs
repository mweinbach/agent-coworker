//! Native mobile H3 Remote Access coordinator matching
//! `apps/desktop/electron/services/mobileRelayBridge.ts` and `cowork-server`'s `/mobile-h3/*` endpoints.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::DateTime;
use serde_json::{Map, Value, json};
use tokio::sync::Mutex as AsyncMutex;

use crate::actions::StoreEvent;
use crate::state::{PrivacyTelemetrySettings, RemoteAccessState, TrustedPhoneSummary};

use super::local_logs::{LocalLogFileName, LocalLogLevel, LocalLogger};
use super::product_analytics::ProductAnalyticsService;
use super::server_manager::{
    ServerManager, StartWorkspaceServerOptions, WorkspaceServerFeatureFlags,
};

pub const TRUSTED_PHONE_PERMISSION_KEYS: &[&str] = &[
    "turns",
    "serverRequests",
    "providerAuth",
    "mcpAuth",
    "workspaceSettings",
    "backups",
    "conversations",
];

/// Builds the body for `PATCH /mobile-h3/trusted/<id>/permissions` that changes exactly one
/// permission. The server merges the patch into the stored grants, so keys left out keep
/// their current server-side value.
pub fn single_permission_patch(key: &str, enabled: bool) -> Result<Map<String, Value>, String> {
    let Some(canonical) = TRUSTED_PHONE_PERMISSION_KEYS
        .iter()
        .copied()
        .find(|k| k.eq_ignore_ascii_case(key.trim()))
    else {
        return Err(format!("Unrecognized permission: {}", key.trim()));
    };
    let mut patch = Map::new();
    patch.insert(canonical.to_string(), Value::Bool(enabled));
    Ok(patch)
}

/// Formats a `MobileDevicePermissions` JSON object as a canonical comma-separated string.
pub fn format_mobile_permissions(perms: &Value) -> String {
    let Some(obj) = perms.as_object() else {
        return "none".to_string();
    };
    let enabled: Vec<&str> = TRUSTED_PHONE_PERMISSION_KEYS
        .iter()
        .copied()
        .filter(|k| obj.get(*k).and_then(Value::as_bool) == Some(true))
        .collect();
    if enabled.is_empty() {
        "none".to_string()
    } else {
        enabled.join(", ")
    }
}

fn parse_epoch_millis(raw: Option<&Value>) -> i64 {
    let Some(s) = raw
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return 0;
    };
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0)
}

fn trusted_devices_from_mobile_h3(mobile_h3: &Value) -> Vec<TrustedPhoneSummary> {
    let mut records: Vec<&Value> = mobile_h3
        .get("trustedDevices")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().collect())
        .unwrap_or_default();

    if records.is_empty()
        && let Some(single) = mobile_h3.get("trustedDevice")
        && single.is_object()
    {
        records.push(single);
    }

    records
        .into_iter()
        .filter_map(|dev| {
            let obj = dev.as_object()?;
            let id = obj.get("deviceId").and_then(Value::as_str)?.to_string();
            let name = obj
                .get("displayName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Trusted Phone")
                .to_string();
            let paired_at = parse_epoch_millis(obj.get("lastPairedAt"));
            let permissions = obj
                .get("permissions")
                .map(format_mobile_permissions)
                .unwrap_or_else(|| "none".to_string());
            Some(TrustedPhoneSummary {
                id,
                name,
                paired_at,
                permissions,
            })
        })
        .collect()
}

/// Converts a `cowork-server` `mobileH3` listening/snapshot object into UI [`RemoteAccessState`].
pub fn remote_access_state_from_mobile_h3(
    available: bool,
    mobile_h3: Option<&Value>,
    error: Option<String>,
) -> RemoteAccessState {
    let Some(h3) = mobile_h3.filter(|v| v.is_object()) else {
        return RemoteAccessState {
            available,
            running: false,
            pairing_url: None,
            trusted_phones: Vec::new(),
            error,
            relay_url: None,
            workspace_id: None,
        };
    };

    let relay_url = h3
        .get("url")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let ticket_url = h3
        .get("ticket")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let pairing_url = ticket_url.or_else(|| relay_url.clone());
    let trusted_phones = trusted_devices_from_mobile_h3(h3);

    RemoteAccessState {
        available,
        running: pairing_url.is_some(),
        pairing_url,
        trusted_phones,
        error,
        relay_url,
        workspace_id: None,
    }
}

const DEFAULT_TRUSTED_DEVICE_POLL_INTERVAL: Duration = Duration::from_secs(3);

/// One permission toggle waiting for its turn on the mutation lock.
struct PendingPermissionChange {
    phone_id: String,
    key: String,
    enabled: bool,
}

#[derive(Default)]
struct RemoteAccessRuntime {
    available: bool,
    desired_enabled: bool,
    active_workspace_id: Option<String>,
    known_workspaces: HashMap<String, (PathBuf, bool)>,
    preferred_workspace_id: Option<String>,
    last_state: RemoteAccessState,
    pending_permission_changes: VecDeque<PendingPermissionChange>,
    poll_generation: u64,
    poll_task: Option<tokio::task::JoinHandle<()>>,
}

/// Serialized coordinator controlling `--mobile-h3` pairing and `/mobile-h3/trusted` updates.
#[derive(Clone)]
pub struct RemoteAccessBridge {
    server_manager: ServerManager,
    logger: Option<Arc<LocalLogger>>,
    analytics: Option<ProductAnalyticsService>,
    emit: Arc<dyn Fn(StoreEvent) + Send + Sync>,
    state: Arc<Mutex<RemoteAccessRuntime>>,
    mutation_lock: Arc<AsyncMutex<()>>,
    poll_interval: Duration,
}

impl RemoteAccessBridge {
    pub fn new(
        server_manager: ServerManager,
        logger: Option<Arc<LocalLogger>>,
        emit: Arc<dyn Fn(StoreEvent) + Send + Sync>,
        available: bool,
    ) -> Self {
        Self {
            server_manager,
            logger,
            analytics: None,
            emit,
            state: Arc::new(Mutex::new(RemoteAccessRuntime {
                available,
                last_state: RemoteAccessState {
                    available,
                    ..RemoteAccessState::default()
                },
                ..RemoteAccessRuntime::default()
            })),
            mutation_lock: Arc::new(AsyncMutex::new(())),
            poll_interval: DEFAULT_TRUSTED_DEVICE_POLL_INTERVAL,
        }
    }

    pub fn with_analytics(mut self, analytics: ProductAnalyticsService) -> Self {
        self.analytics = Some(analytics);
        self
    }

    #[cfg(test)]
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval.max(Duration::from_millis(10));
        self
    }

    pub fn stop_polling(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.poll_generation = guard.poll_generation.wrapping_add(1);
        if let Some(handle) = guard.poll_task.take() {
            handle.abort();
        }
    }

    fn sync_poller(&self) {
        let should_poll = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let active =
                guard.available && guard.last_state.running && guard.active_workspace_id.is_some();
            if !active {
                guard.poll_generation = guard.poll_generation.wrapping_add(1);
                if let Some(handle) = guard.poll_task.take() {
                    handle.abort();
                }
                None
            } else if guard
                .poll_task
                .as_ref()
                .is_some_and(|handle| !handle.is_finished())
            {
                None
            } else {
                guard.poll_generation = guard.poll_generation.wrapping_add(1);
                Some(guard.poll_generation)
            }
        };

        let Some(generation) = should_poll else {
            return;
        };
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };

        let bridge = self.clone();
        let interval = self.poll_interval;
        let handle = rt.spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let keep_polling = {
                    let guard = bridge.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.poll_generation == generation
                        && guard.available
                        && guard.last_state.running
                        && guard.active_workspace_id.is_some()
                };
                if !keep_polling {
                    break;
                }
                bridge.refresh_trusted_devices_inner(false).await;
            }
        });

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.poll_generation == generation {
            guard.poll_task = Some(handle);
        } else {
            handle.abort();
        }
    }

    pub fn current_state(&self) -> RemoteAccessState {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_state
            .clone()
    }

    pub fn desired_for_workspace(&self, workspace_id: &str) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.available
            && guard.desired_enabled
            && guard.active_workspace_id.as_deref() == Some(workspace_id)
    }

    pub fn sync_catalog(
        &self,
        available: bool,
        preferred_workspace_id: Option<&str>,
        workspaces: &[(String, PathBuf, bool)],
    ) {
        let next_emit = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev_avail = guard.available;
            guard.available = available;
            guard.preferred_workspace_id = preferred_workspace_id.map(ToString::to_string);
            guard.known_workspaces.clear();
            for (id, path, yolo) in workspaces {
                guard
                    .known_workspaces
                    .insert(id.clone(), (path.clone(), *yolo));
            }
            // A failed shutdown must keep its owner and Stop action until the endpoint closes.
            if !available && !guard.last_state.running {
                guard.desired_enabled = false;
                guard.active_workspace_id = None;
                let stopped = RemoteAccessState {
                    available: false,
                    ..RemoteAccessState::default()
                };
                if guard.last_state != stopped {
                    guard.last_state = stopped.clone();
                    Some(stopped)
                } else {
                    None
                }
            } else if prev_avail != available {
                guard.last_state.available = available;
                Some(guard.last_state.clone())
            } else {
                None
            }
        };
        if let Some(ev) = next_emit {
            self.emit_state(ev);
        }
        self.sync_poller();
    }

    pub fn on_server_started(&self, workspace_id: &str, mobile_h3: Option<&Value>) {
        let next_emit = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let is_owner = guard.active_workspace_id.as_deref() == Some(workspace_id);
            if mobile_h3.is_some() || is_owner {
                if mobile_h3.is_some() {
                    guard.active_workspace_id = Some(workspace_id.to_string());
                } else {
                    guard.active_workspace_id = None;
                }
                let next = remote_access_state_from_mobile_h3(guard.available, mobile_h3, None);
                guard.last_state = next.clone();
                Some(next)
            } else {
                None
            }
        };
        if let Some(ev) = next_emit {
            self.emit_state(ev);
        }
        self.sync_poller();
    }

    pub fn on_server_exited(&self, workspace_id: &str) {
        // Callers also report a start or stop that failed, which can leave the previous server
        // running with its endpoint open. Ownership follows the endpoint, not the report: while
        // a live server still serves it, Remote Access stays on and Stop can still find it.
        if self.server_manager.has_live_mobile_h3_server(workspace_id) {
            return;
        }
        let next_emit = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.active_workspace_id.as_deref() == Some(workspace_id) {
                guard.active_workspace_id = None;
                let next = RemoteAccessState {
                    available: guard.available,
                    ..RemoteAccessState::default()
                };
                guard.last_state = next.clone();
                Some(next)
            } else {
                None
            }
        };
        if let Some(ev) = next_emit {
            self.emit_state(ev);
        }
        self.sync_poller();
    }

    fn resolve_target(&self) -> Option<(String, PathBuf, bool)> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(preferred) = guard
            .active_workspace_id
            .as_deref()
            .or(guard.preferred_workspace_id.as_deref())
        {
            if let Some(target) = self.server_manager.running_workspace_target(preferred) {
                return Some(target);
            }
            if let Some((path, yolo)) = guard.known_workspaces.get(preferred) {
                return Some((preferred.to_string(), path.clone(), *yolo));
            }
        }
        if let Some(target) = self.server_manager.preferred_workspace_target(None) {
            return Some(target);
        }
        guard
            .known_workspaces
            .iter()
            .next()
            .map(|(id, (path, yolo))| (id.clone(), path.clone(), *yolo))
    }

    pub async fn set_enabled(
        &self,
        enabled: bool,
        feature_flags: WorkspaceServerFeatureFlags,
        privacy_telemetry: Option<PrivacyTelemetrySettings>,
    ) {
        let _lock = self.mutation_lock.lock().await;
        let available = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.desired_enabled = enabled && guard.available;
            guard.available
        };

        if !enabled {
            self.stop(available, feature_flags, privacy_telemetry).await;
            return;
        }

        if !available {
            self.emit_error(false, "Turn on Remote access in Settings → Desktop first.");
            return;
        }

        let Some((ws_id, path, yolo)) = self.resolve_target() else {
            self.emit_error(
                true,
                "Open or add a workspace before enabling Remote Access.",
            );
            return;
        };

        self.start_or_rotate(ws_id, path, yolo, false, feature_flags, privacy_telemetry)
            .await;
    }

    /// Serialize preference changes with pairing. A Start already in flight must finish
    /// before its endpoint is closed, and a queued Start must observe the new preference.
    pub async fn disable_feature(
        &self,
        feature_flags: WorkspaceServerFeatureFlags,
        privacy_telemetry: Option<PrivacyTelemetrySettings>,
    ) {
        let _lock = self.mutation_lock.lock().await;
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.available = false;
            guard.desired_enabled = false;
        }
        self.stop(false, feature_flags, privacy_telemetry).await;
    }

    async fn stop(
        &self,
        available: bool,
        feature_flags: WorkspaceServerFeatureFlags,
        privacy_telemetry: Option<PrivacyTelemetrySettings>,
    ) {
        let active_ws = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_workspace_id
            .clone();
        if let Some(ws_id) = active_ws {
            if let Err(err) = self
                .close_endpoint(&ws_id, feature_flags, privacy_telemetry)
                .await
            {
                // The endpoint may still be live: keep the owner so another Stop can
                // reach it, and keep reporting it as running alongside the error.
                self.emit_error(available, &err);
                return;
            }
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.active_workspace_id.as_deref() == Some(ws_id.as_str()) {
                guard.active_workspace_id = None;
            }
        }
        self.publish_state(RemoteAccessState {
            available,
            running: false,
            pairing_url: None,
            trusted_phones: Vec::new(),
            error: None,
            relay_url: None,
            workspace_id: None,
        });
    }

    /// Closes the mobile H3 endpoint of `workspace_id`'s server. It restarts the server
    /// without the endpoint and, when that restart cannot run (for example because the
    /// workspace directory was moved or deleted), shuts the server down instead. Returns an
    /// error only while a server serving the endpoint is still running.
    async fn close_endpoint(
        &self,
        workspace_id: &str,
        feature_flags: WorkspaceServerFeatureFlags,
        privacy_telemetry: Option<PrivacyTelemetrySettings>,
    ) -> Result<(), String> {
        let restart_error = match self.server_manager.running_workspace_target(workspace_id) {
            Some((_, path, yolo)) => self
                .server_manager
                .start_workspace_server(StartWorkspaceServerOptions {
                    workspace_id: workspace_id.to_string(),
                    workspace_path: path,
                    yolo,
                    force_restart: false,
                    mobile_h3: Some(false),
                    rotate_mobile_h3_tls: false,
                    feature_flags,
                    privacy_telemetry,
                })
                .await
                .err(),
            None => None,
        };
        if let Some(err) = &restart_error
            && let Some(logger) = &self.logger
        {
            let meta = json!({ "workspaceId": workspace_id, "error": err });
            logger.write(
                LocalLogFileName::Server,
                LocalLogLevel::Warn,
                "remote-access",
                "failed to restart workspace server without mobile H3",
                Some(&meta),
            );
        }

        if let Err(err) = self
            .server_manager
            .shut_down_mobile_h3_server(workspace_id)
            .await
        {
            let detail = restart_error.map(|e| format!(" {e}")).unwrap_or_default();
            return Err(format!(
                "Remote Access could not be turned off: {err}{detail}"
            ));
        }

        // The restart failed and no server is left for the workspace: say so, as a failed
        // start does, so the workspace does not keep showing a server that is gone.
        if let Some(message) = restart_error
            && self
                .server_manager
                .running_workspace_target(workspace_id)
                .is_none()
        {
            (self.emit)(StoreEvent::ServerExited {
                workspace_id: workspace_id.to_string(),
                code: None,
                message: Some(message),
            });
        }
        Ok(())
    }

    pub async fn rotate_session(
        &self,
        feature_flags: WorkspaceServerFeatureFlags,
        privacy_telemetry: Option<PrivacyTelemetrySettings>,
    ) {
        let _lock = self.mutation_lock.lock().await;
        let available = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .available;
        if !available {
            self.emit_error(false, "Remote access is unavailable.");
            return;
        }
        let Some((ws_id, path, yolo)) = self.resolve_target() else {
            self.emit_error(
                true,
                "No workspace server is available to rotate Remote Access.",
            );
            return;
        };
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.desired_enabled = true;
        }
        self.start_or_rotate(ws_id, path, yolo, true, feature_flags, privacy_telemetry)
            .await;
    }

    async fn start_or_rotate(
        &self,
        workspace_id: String,
        workspace_path: PathBuf,
        yolo: bool,
        rotate_tls: bool,
        feature_flags: WorkspaceServerFeatureFlags,
        privacy_telemetry: Option<PrivacyTelemetrySettings>,
    ) {
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.active_workspace_id = Some(workspace_id.clone());
        }

        let started_at = Instant::now();
        if let Some(analytics) = &self.analytics {
            let mut props = BTreeMap::new();
            props.insert("status".into(), json!("requested"));
            props.insert("mobilePairingEnabled".into(), json!(true));
            analytics.capture_event("mobile_pairing_started", &props);
        }

        let result = self
            .server_manager
            .start_workspace_server(StartWorkspaceServerOptions {
                workspace_id: workspace_id.clone(),
                workspace_path,
                yolo,
                force_restart: rotate_tls,
                mobile_h3: Some(true),
                rotate_mobile_h3_tls: rotate_tls,
                feature_flags,
                privacy_telemetry,
            })
            .await;

        let duration_ms = started_at.elapsed().as_millis() as u64;
        match result {
            Ok(started) => {
                let next =
                    remote_access_state_from_mobile_h3(true, started.mobile_h3.as_ref(), None);
                if let Some(analytics) = &self.analytics {
                    let mut props = BTreeMap::new();
                    props.insert("durationMs".into(), json!(duration_ms));
                    props.insert(
                        "status".into(),
                        json!(if next.running { "ok" } else { "error" }),
                    );
                    props.insert("mobilePairingEnabled".into(), json!(next.running));
                    analytics.capture_event("mobile_pairing_completed", &props);
                }
                self.publish_state(next);
            }
            Err(err) => {
                if let Some(analytics) = &self.analytics {
                    let mut props = BTreeMap::new();
                    props.insert("durationMs".into(), json!(duration_ms));
                    props.insert("status".into(), json!("error"));
                    props.insert("mobilePairingEnabled".into(), json!(false));
                    analytics.capture_event("mobile_pairing_completed", &props);
                }
                if let Some(logger) = &self.logger {
                    let meta = serde_json::json!({ "workspaceId": workspace_id, "error": err });
                    logger.write(
                        LocalLogFileName::Server,
                        LocalLogLevel::Warn,
                        "remote-access",
                        "failed to start/rotate mobile H3 relay",
                        Some(&meta),
                    );
                }
                self.emit_error(true, &err);
            }
        }
    }

    async fn apply_trusted_device_mutation<F, Fut>(&self, op: F)
    where
        F: FnOnce(String) -> Fut,
        Fut: std::future::Future<Output = Result<Option<Value>, String>>,
    {
        let (available, active_ws) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (guard.available, guard.active_workspace_id.clone())
        };
        let Some(ws_id) = active_ws else {
            self.emit_error(available, "Remote access is not currently running.");
            return;
        };
        match op(ws_id).await {
            Ok(updated_h3) => {
                let next = remote_access_state_from_mobile_h3(available, updated_h3.as_ref(), None);
                self.publish_state(next);
            }
            Err(err) => {
                self.emit_error(available, &err);
            }
        }
    }

    /// Queues a one-key permission change in the order the UI dispatched it. The caller then
    /// spawns [`Self::apply_next_trusted_phone_permission`] once per queued change; each run
    /// applies the oldest change, so a later toggle never reaches the server before an
    /// earlier one even when the spawned tasks are scheduled out of order.
    pub fn queue_trusted_phone_permission(&self, phone_id: &str, key: &str, enabled: bool) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .pending_permission_changes
            .push_back(PendingPermissionChange {
                phone_id: phone_id.to_string(),
                key: key.to_string(),
                enabled,
            });
    }

    /// Sends the oldest queued permission change as a single-key
    /// `PATCH /mobile-h3/trusted/<id>/permissions`. Permissions the user did not touch are
    /// never re-sent, so an acknowledgement that briefly shows a stale grant cannot turn into
    /// a request that re-enables it.
    pub async fn apply_next_trusted_phone_permission(&self) {
        let _lock = self.mutation_lock.lock().await;
        let (available, change) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                guard.available,
                guard.pending_permission_changes.pop_front(),
            )
        };
        let Some(change) = change else {
            return;
        };
        let patch = match single_permission_patch(&change.key, change.enabled) {
            Ok(patch) => patch,
            Err(err) => {
                self.emit_error(available, &err);
                return;
            }
        };

        let mgr = self.server_manager.clone();
        let phone_id = change.phone_id;
        self.apply_trusted_device_mutation(|ws_id| async move {
            mgr.update_mobile_h3_trusted_device_permissions(&ws_id, &phone_id, Value::Object(patch))
                .await
        })
        .await;
    }

    pub async fn forget_trusted_phone(&self, phone_id: &str) {
        let _lock = self.mutation_lock.lock().await;
        let mgr = self.server_manager.clone();
        self.apply_trusted_device_mutation(|ws_id| async move {
            mgr.forget_mobile_h3_trusted_device(&ws_id, phone_id).await
        })
        .await;
    }

    pub async fn refresh_trusted_devices(&self) {
        self.refresh_trusted_devices_inner(true).await;
    }

    async fn refresh_trusted_devices_inner(&self, wait_for_mutations: bool) {
        let _lock = if wait_for_mutations {
            self.mutation_lock.lock().await
        } else {
            let Ok(guard) = self.mutation_lock.try_lock() else {
                return;
            };
            guard
        };

        let (available, active_ws) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.available || !guard.last_state.running {
                return;
            }
            (guard.available, guard.active_workspace_id.clone())
        };
        let Some(ws_id) = active_ws else {
            return;
        };

        match self
            .server_manager
            .refresh_mobile_h3_trusted_devices(&ws_id)
            .await
        {
            Ok(updated_h3) => {
                let (next_emit, newly_paired) = {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if !guard.available
                        || !guard.last_state.running
                        || guard.active_workspace_id.as_deref() != Some(ws_id.as_str())
                    {
                        return;
                    }
                    let next =
                        remote_access_state_from_mobile_h3(available, updated_h3.as_ref(), None);
                    let newly_paired = guard.last_state.trusted_phones.is_empty()
                        && !next.trusted_phones.is_empty();
                    if next != guard.last_state {
                        guard.last_state = next.clone();
                        (Some(next), newly_paired)
                    } else {
                        (None, false)
                    }
                };
                if newly_paired && let Some(analytics) = &self.analytics {
                    let mut props = BTreeMap::new();
                    props.insert("status".into(), json!("connected"));
                    props.insert("mobilePairingEnabled".into(), json!(true));
                    analytics.capture_event("mobile_pairing_completed", &props);
                }
                if let Some(ev) = next_emit {
                    (self.emit)(StoreEvent::RemoteAccessChanged(ev));
                }
            }
            Err(err) => {
                if let Some(logger) = &self.logger {
                    let meta = serde_json::json!({ "workspaceId": ws_id, "error": err });
                    logger.write(
                        LocalLogFileName::Server,
                        LocalLogLevel::Warn,
                        "remote-access",
                        "failed refreshing trusted devices",
                        Some(&meta),
                    );
                }
            }
        }
    }

    pub async fn revoke_all_trusted_phones(&self) {
        let _lock = self.mutation_lock.lock().await;
        let mgr = self.server_manager.clone();
        self.apply_trusted_device_mutation(|ws_id| async move {
            mgr.revoke_all_mobile_h3_trusted_devices(&ws_id).await
        })
        .await;
    }

    /// Sends `state` to the UI with the workspace whose server carries the endpoint.
    fn emit_state(&self, mut state: RemoteAccessState) {
        state.workspace_id = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_workspace_id
            .clone();
        (self.emit)(StoreEvent::RemoteAccessChanged(state));
    }

    fn publish_state(&self, state: RemoteAccessState) {
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.last_state = state.clone();
        }
        self.emit_state(state);
        self.sync_poller();
    }

    fn emit_error(&self, available: bool, message: &str) {
        let mut next = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_state
            .clone();
        next.available = available;
        next.error = Some(message.to_string());
        self.publish_state(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_and_formats_trusted_phone_permissions() {
        let revoke = single_permission_patch("providerAuth", false).unwrap();
        assert_eq!(Value::Object(revoke), json!({ "providerAuth": false }));
        let grant = single_permission_patch(" turns ", true).unwrap();
        assert_eq!(Value::Object(grant), json!({ "turns": true }));

        assert_eq!(
            format_mobile_permissions(&json!({ "turns": true, "backups": true, "mcpAuth": false })),
            "turns, backups"
        );
        assert_eq!(format_mobile_permissions(&json!({})), "none");
        assert!(single_permission_patch("invalid_perm", true).is_err());
    }

    #[test]
    fn maps_mobile_h3_payload_into_remote_access_state() {
        let h3 = json!({
            "url": "https://192.168.1.5:8443",
            "ticket": "cowork://pair?v=1&t=abc",
            "trustedDevices": [
                {
                    "deviceId": "dev-1",
                    "displayName": "iPhone 16",
                    "lastPairedAt": "2026-01-02T00:00:00.000Z",
                    "permissions": {
                        "turns": true,
                        "serverRequests": true,
                        "providerAuth": false,
                        "mcpAuth": false,
                        "workspaceSettings": false,
                        "backups": false,
                        "conversations": true
                    }
                }
            ]
        });

        let state = remote_access_state_from_mobile_h3(true, Some(&h3), None);
        assert!(state.available);
        assert!(state.running);
        assert_eq!(
            state.pairing_url.as_deref(),
            Some("cowork://pair?v=1&t=abc")
        );
        assert_eq!(state.relay_url.as_deref(), Some("https://192.168.1.5:8443"));
        assert_eq!(state.trusted_phones.len(), 1);
        assert_eq!(state.trusted_phones[0].id, "dev-1");
        assert_eq!(state.trusted_phones[0].name, "iPhone 16");
        assert!(state.trusted_phones[0].paired_at > 0);
        assert_eq!(
            state.trusted_phones[0].permissions,
            "turns, serverRequests, conversations"
        );
    }

    #[tokio::test]
    async fn polls_and_publishes_newly_paired_trusted_devices_while_running() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let paired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let paired_srv = Arc::clone(&paired);

        let server_task = tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(req.starts_with("GET /mobile-h3/trusted "));
                assert!(
                    req.contains("authorization: Bearer adm-poll")
                        || req.contains("Authorization: Bearer adm-poll")
                );

                let body = if paired_srv.load(std::sync::atomic::Ordering::Acquire) {
                    json!({
                        "trustedDevices": [{
                            "deviceId": "phone-99",
                            "displayName": "Pixel 10",
                            "lastPairedAt": "2026-11-21T02:00:00.000Z",
                            "permissions": { "turns": true, "conversations": true }
                        }]
                    })
                    .to_string()
                } else {
                    json!({ "trustedDevices": [] }).to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let tmp = tempfile::tempdir().unwrap();
        let manager = ServerManager::new(
            crate::native::server_manager::ServerManagerRuntime {
                user_data_dir: tmp.path().to_path_buf(),
                resources_dir: None,
                current_exe_dir: None,
                repo_root: None,
                is_packaged: false,
            },
            None,
            None,
        );
        manager.insert_test_mobile_h3_handle(
            "ws-1",
            addr.port(),
            json!({
                "url": "https://relay.example",
                "ticket": "cowork://pair/xyz",
                "adminToken": "adm-poll",
                "trustedDevices": []
            }),
        );

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let bridge = RemoteAccessBridge::new(
            manager,
            None,
            Arc::new(move |ev| {
                let _ = tx.send(ev);
            }),
            true,
        )
        .with_poll_interval(Duration::from_millis(25));

        bridge.on_server_started(
            "ws-1",
            Some(&json!({
                "url": "https://relay.example",
                "ticket": "cowork://pair/xyz",
                "trustedDevices": []
            })),
        );
        // Drain initial started snapshot (0 trusted devices).
        let initial = rx.recv().await.unwrap();
        let StoreEvent::RemoteAccessChanged(initial_state) = initial else {
            panic!("expected RemoteAccessChanged");
        };
        assert!(initial_state.running);
        assert!(initial_state.trusted_phones.is_empty());

        // Phone pairs on the server after startup; background poller must pick it up.
        paired.store(true, std::sync::atomic::Ordering::Release);
        let updated = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("expected poller update after phone pairing")
            .unwrap();
        let StoreEvent::RemoteAccessChanged(updated_state) = updated else {
            panic!("expected RemoteAccessChanged");
        };
        assert_eq!(updated_state.trusted_phones.len(), 1);
        assert_eq!(updated_state.trusted_phones[0].id, "phone-99");
        assert_eq!(updated_state.trusted_phones[0].name, "Pixel 10");

        bridge.stop_polling();
        server_task.abort();
    }

    /// Reads one HTTP/1.1 request (headers plus `Content-Length` body) from a test socket.
    async fn read_test_http_request(stream: &mut tokio::net::TcpStream) -> (String, String) {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = stream.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&buf).to_string();
            if let Some(split) = text.find("\r\n\r\n") {
                let head = &text[..split];
                let len = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if text.len() >= split + 4 + len {
                    return (
                        head.to_string(),
                        text[split + 4..split + 4 + len].to_string(),
                    );
                }
            }
        }
        let text = String::from_utf8_lossy(&buf).to_string();
        (text, String::new())
    }

    #[tokio::test]
    async fn permission_toggles_send_one_key_patches_in_dispatch_order() {
        use tokio::io::AsyncWriteExt;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // The mock server merges PATCH bodies into its stored grants, like `pairing_store`.
        let grants = Arc::new(Mutex::new(json!({
            "conversations": true,
            "turns": true,
            "providerAuth": true,
            "mcpAuth": true,
        })));
        let patches: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let (grants_srv, patches_srv) = (Arc::clone(&grants), Arc::clone(&patches));
        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let (head, body) = read_test_http_request(&mut stream).await;
                if head.starts_with("PATCH /mobile-h3/trusted/phone-1/permissions ") {
                    let patch =
                        serde_json::from_str::<Value>(&body).unwrap()["permissions"].clone();
                    let mut stored = grants_srv.lock().unwrap();
                    for (k, v) in patch.as_object().unwrap() {
                        stored[k] = v.clone();
                    }
                    patches_srv.lock().unwrap().push(patch);
                }
                let device = json!({
                    "deviceId": "phone-1",
                    "displayName": "Phone",
                    "permissions": grants_srv.lock().unwrap().clone(),
                });
                let body =
                    json!({ "trustedDevice": device, "trustedDevices": [device] }).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let tmp = tempfile::tempdir().unwrap();
        let manager = ServerManager::new(
            crate::native::server_manager::ServerManagerRuntime {
                user_data_dir: tmp.path().to_path_buf(),
                resources_dir: None,
                current_exe_dir: None,
                repo_root: None,
                is_packaged: false,
            },
            None,
            None,
        );
        let h3 = json!({
            "url": "https://relay.example",
            "ticket": "cowork://pair/xyz",
            "adminToken": "adm-perm",
            "trustedDevices": [],
        });
        manager.insert_test_mobile_h3_handle("ws-1", addr.port(), h3.clone());
        let bridge = RemoteAccessBridge::new(manager, None, Arc::new(|_| {}), true)
            .with_poll_interval(Duration::from_secs(600));
        bridge.on_server_started("ws-1", Some(&h3));

        // Revoke three grants in quick succession; the tasks race for the lock in any order.
        for key in ["turns", "providerAuth", "mcpAuth"] {
            bridge.queue_trusted_phone_permission("phone-1", key, false);
        }
        let tasks: Vec<_> = (0..3)
            .map(|_| {
                let b = bridge.clone();
                tokio::spawn(async move { b.apply_next_trusted_phone_permission().await })
            })
            .collect();
        for task in tasks {
            task.await.unwrap();
        }

        assert_eq!(
            *patches.lock().unwrap(),
            vec![
                json!({ "turns": false }),
                json!({ "providerAuth": false }),
                json!({ "mcpAuth": false }),
            ],
            "each toggle must send only its own key, in dispatch order"
        );
        assert_eq!(
            *grants.lock().unwrap(),
            json!({
                "conversations": true,
                "turns": false,
                "providerAuth": false,
                "mcpAuth": false,
            }),
            "no later toggle may re-grant a revoked permission"
        );

        bridge.stop_polling();
        server_task.abort();
    }

    fn test_server_manager(user_data_dir: &std::path::Path) -> ServerManager {
        ServerManager::new(
            crate::native::server_manager::ServerManagerRuntime {
                user_data_dir: user_data_dir.to_path_buf(),
                resources_dir: None,
                current_exe_dir: None,
                repo_root: None,
                is_packaged: false,
            },
            None,
            None,
        )
    }

    fn test_mobile_h3() -> Value {
        json!({
            "url": "https://relay.example",
            "ticket": "cowork://pair/xyz",
            "adminToken": "adm-stop",
            "trustedDevices": [],
        })
    }

    /// A bridge that records every event it emits and owns Remote Access for `ws-1`.
    fn running_test_bridge(
        manager: ServerManager,
    ) -> (RemoteAccessBridge, Arc<Mutex<Vec<StoreEvent>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        let bridge = RemoteAccessBridge::new(
            manager,
            None,
            Arc::new(move |ev| sink.lock().unwrap().push(ev)),
            true,
        )
        .with_poll_interval(Duration::from_secs(600));
        bridge.on_server_started("ws-1", Some(&test_mobile_h3()));
        assert!(bridge.current_state().running);
        (bridge, events)
    }

    fn remote_access_owner(bridge: &RemoteAccessBridge) -> Option<String> {
        bridge.state.lock().unwrap().active_workspace_id.clone()
    }

    #[tokio::test]
    async fn disabling_the_feature_stops_a_session_and_prevents_a_queued_start() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = test_server_manager(tmp.path());
        let server = manager.insert_test_server_process(
            "ws-1",
            tmp.path().join("moved-away"),
            Some(test_mobile_h3()),
            true,
        );
        let (bridge, _events) = running_test_bridge(manager);
        bridge
            .disable_feature(WorkspaceServerFeatureFlags::default(), None)
            .await;
        assert!(server.has_exited());
        assert!(!bridge.current_state().running);
        assert!(!bridge.current_state().available);
        assert_eq!(remote_access_owner(&bridge), None);
        bridge
            .set_enabled(true, WorkspaceServerFeatureFlags::default(), None)
            .await;
        assert!(!bridge.current_state().running);
        assert!(!bridge.desired_for_workspace("ws-1"));
    }

    #[tokio::test]
    async fn stop_shuts_down_remote_access_server_when_workspace_directory_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("moved-away");
        let manager = test_server_manager(tmp.path());
        let server = manager.insert_test_server_process(
            "ws-1",
            workspace.clone(),
            Some(test_mobile_h3()),
            true,
        );
        let (bridge, events) = running_test_bridge(manager.clone());
        assert!(!workspace.exists());

        bridge
            .set_enabled(false, WorkspaceServerFeatureFlags::default(), None)
            .await;

        assert!(
            server.saw_stdin_eof() && server.has_exited(),
            "the server serving the endpoint must be shut down"
        );
        assert!(manager.running_workspace_target("ws-1").is_none());
        let state = bridge.current_state();
        assert!(!state.running);
        assert_eq!(state.error, None);
        assert_eq!(remote_access_owner(&bridge), None);
        let exited = events.lock().unwrap().iter().find_map(|ev| match ev {
            StoreEvent::ServerExited {
                workspace_id,
                message,
                ..
            } if workspace_id == "ws-1" => message.clone(),
            _ => None,
        });
        assert!(
            exited.is_some_and(|m| m.contains("unavailable")),
            "the workspace must learn its server is gone and why"
        );
    }

    /// A failed start or stop is reported through `on_server_exited` even though the previous
    /// server, and its endpoint, may still be running.
    #[tokio::test]
    async fn a_failed_start_or_stop_keeps_ownership_while_the_endpoint_is_still_served() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = test_server_manager(tmp.path());
        let server = manager.insert_test_server_process(
            "ws-1",
            tmp.path().join("moved-away"),
            Some(test_mobile_h3()),
            true,
        );
        let (bridge, _events) = running_test_bridge(manager.clone());

        bridge.on_server_exited("ws-1");
        assert!(
            bridge.current_state().running,
            "the endpoint is still open, so Remote Access is still on"
        );
        assert_eq!(remote_access_owner(&bridge).as_deref(), Some("ws-1"));

        // Stop can still find the endpoint and close it.
        bridge
            .set_enabled(false, WorkspaceServerFeatureFlags::default(), None)
            .await;
        assert!(server.has_exited());
        assert!(!bridge.current_state().running);
        assert_eq!(remote_access_owner(&bridge), None);
    }

    #[tokio::test]
    async fn a_server_that_really_exited_releases_remote_access() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = test_server_manager(tmp.path());
        let server = manager.insert_test_server_process(
            "ws-1",
            tmp.path().join("ws"),
            Some(test_mobile_h3()),
            true,
        );
        let (bridge, _events) = running_test_bridge(manager.clone());

        server.exit_now();
        bridge.on_server_exited("ws-1");
        assert!(!bridge.current_state().running);
        assert_eq!(remote_access_owner(&bridge), None);
    }

    #[tokio::test]
    async fn stop_keeps_remote_access_running_with_error_when_server_does_not_stop() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = test_server_manager(tmp.path());
        // A server that ignores both stdin EOF and the forced kill.
        let server = manager.insert_test_server_process(
            "ws-1",
            tmp.path().join("moved-away"),
            Some(test_mobile_h3()),
            false,
        );
        let (bridge, _events) = running_test_bridge(manager.clone());

        bridge
            .set_enabled(false, WorkspaceServerFeatureFlags::default(), None)
            .await;

        assert!(server.saw_stdin_eof() && !server.has_exited());
        let state = bridge.current_state();
        assert!(
            state.running,
            "must not report stopped while the endpoint is live"
        );
        assert!(
            state
                .error
                .as_deref()
                .is_some_and(|e| e.contains("could not be turned off")),
            "unexpected error: {:?}",
            state.error
        );
        assert_eq!(remote_access_owner(&bridge).as_deref(), Some("ws-1"));
        assert!(manager.running_workspace_target("ws-1").is_some());

        // Once the server is finally gone, a second Stop still finds it and finishes.
        server.exit_now();
        bridge
            .set_enabled(false, WorkspaceServerFeatureFlags::default(), None)
            .await;
        let state = bridge.current_state();
        assert!(!state.running);
        assert_eq!(state.error, None);
        assert_eq!(remote_access_owner(&bridge), None);
    }

    #[tokio::test]
    async fn stop_with_workspace_directory_present_restarts_without_remote_access() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("project");
        std::fs::create_dir_all(&workspace).unwrap();
        let manager = test_server_manager(tmp.path());
        let server =
            manager.insert_test_server_process("ws-1", workspace, Some(test_mobile_h3()), true);
        let (bridge, _events) = running_test_bridge(manager.clone());

        bridge
            .set_enabled(false, WorkspaceServerFeatureFlags::default(), None)
            .await;

        // The restart replaces the server; whether a new one could spawn here or not, the
        // one serving the endpoint is gone and Remote Access reports stopped.
        assert!(server.has_exited());
        let state = bridge.current_state();
        assert!(!state.running);
        assert_eq!(state.error, None);
        assert_eq!(remote_access_owner(&bridge), None);
    }

    #[tokio::test]
    async fn start_enables_remote_access_on_the_running_workspace_server() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("project");
        std::fs::create_dir_all(&workspace).unwrap();
        let manager = test_server_manager(tmp.path());
        let server = manager.insert_test_server_process(
            "ws-1",
            workspace.clone(),
            Some(test_mobile_h3()),
            true,
        );
        let bridge = RemoteAccessBridge::new(manager, None, Arc::new(|_| {}), true)
            .with_poll_interval(Duration::from_secs(600));
        bridge.sync_catalog(
            true,
            Some("ws-1"),
            &[("ws-1".to_string(), workspace, false)],
        );

        bridge
            .set_enabled(true, WorkspaceServerFeatureFlags::default(), None)
            .await;

        let state = bridge.current_state();
        assert!(state.running);
        assert_eq!(state.pairing_url.as_deref(), Some("cowork://pair/xyz"));
        assert_eq!(state.error, None);
        assert_eq!(remote_access_owner(&bridge).as_deref(), Some("ws-1"));
        assert!(!server.saw_stdin_eof(), "the running server is reused");
        bridge.stop_polling();
    }

    #[test]
    fn resolve_target_prefers_selected_known_workspace_over_unrelated_running_server() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = ServerManager::new(
            crate::native::server_manager::ServerManagerRuntime {
                user_data_dir: tmp.path().to_path_buf(),
                resources_dir: None,
                current_exe_dir: None,
                repo_root: None,
                is_packaged: false,
            },
            None,
            None,
        );
        // Workspace A has a running server, while selected workspace B has not started yet.
        manager.insert_test_mobile_h3_handle("ws-a", 17337, json!({}));

        let bridge = RemoteAccessBridge::new(manager, None, Arc::new(|_| {}), true);
        bridge.sync_catalog(
            true,
            Some("ws-b"),
            &[
                ("ws-a".to_string(), tmp.path().join("proj-a"), false),
                ("ws-b".to_string(), tmp.path().join("proj-b"), true),
            ],
        );

        let (target_id, target_path, target_yolo) = bridge
            .resolve_target()
            .expect("selected known workspace B must resolve");
        assert_eq!(target_id, "ws-b");
        assert_eq!(target_path, tmp.path().join("proj-b"));
        assert!(target_yolo);
    }
}
