//! Desktop telemetry consent and status snapshot resolution matching
//! `apps/desktop/electron/services/telemetryStatus.ts` and `src/telemetry/config.ts`.

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};

use serde_json::{Map, Value, json};
use url::{Host, Url};

use crate::state::{PersistedDesktopState, PrivacyTelemetrySettings};

use super::cloud_sync::{CloudSyncRuntimeStatus, resolve_cloud_sync_config};

const DEFAULT_LANGFUSE_BASE_URL: &str = "https://cloud.langfuse.com";

pub(crate) fn normalize_env_value(value: Option<&String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn build_time_env(value: Option<&'static str>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn build_time_http_url(value: Option<&'static str>) -> Option<String> {
    let owned = build_time_env(value)?;
    normalize_http_url(Some(&owned))
}

pub(crate) fn parse_env_bool(value: Option<&String>) -> Option<bool> {
    let raw = value?.trim().to_ascii_lowercase();
    match raw.as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

pub(crate) fn coalesce_env(env: &HashMap<String, String>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = normalize_env_value(env.get(*key)) {
            return Some(val);
        }
    }
    None
}

pub(crate) fn coalesce_env_or_build(
    env: &HashMap<String, String>,
    keys: &[&str],
    build_fallbacks: &[Option<&'static str>],
) -> Option<String> {
    coalesce_env(env, keys).or_else(|| build_fallbacks.iter().find_map(|raw| build_time_env(*raw)))
}

pub(crate) fn is_strict_loopback_url(parsed: &Url) -> bool {
    match parsed.host() {
        Some(Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip == Ipv4Addr::LOCALHOST,
        Some(Host::Ipv6(ip)) => ip == Ipv6Addr::LOCALHOST,
        None => false,
    }
}

pub(crate) fn normalize_http_url(raw: Option<&String>) -> Option<String> {
    let candidate = normalize_env_value(raw)?;
    let parsed = Url::parse(&candidate).ok()?;
    match parsed.scheme() {
        "https" => {}
        "http" if is_strict_loopback_url(&parsed) => {}
        _ => return None,
    }
    Some(parsed.as_str().trim_end_matches('/').to_string())
}

/// Returns true when the process-wide `COWORK_DISABLE_NETWORK_TELEMETRY` kill switch is set.
pub fn is_network_telemetry_globally_disabled(env: &HashMap<String, String>) -> bool {
    parse_env_bool(env.get("COWORK_DISABLE_NETWORK_TELEMETRY")) == Some(true)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTelemetryConsent {
    pub crash_reports_enabled: bool,
    pub product_analytics_enabled: bool,
    pub ai_trace_telemetry_enabled: bool,
    pub ai_trace_payloads_enabled: bool,
    pub diagnostics_upload_enabled: bool,
    pub cloud_sync_enabled: bool,
    pub mode: String,
    pub network_telemetry_disabled: bool,
}

pub(crate) fn resolve_packaging_mode(env: &HashMap<String, String>, is_packaged: bool) -> String {
    if let Some(raw) = normalize_env_value(env.get("COWORK_TELEMETRY_MODE")) {
        let lower = raw.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "local-dev" | "packaged-public" | "self-hosted" | "enterprise/offline"
        ) {
            return lower;
        }
    }
    if is_network_telemetry_globally_disabled(env) {
        return "enterprise/offline".to_string();
    }
    if is_packaged {
        "packaged-public".to_string()
    } else {
        "local-dev".to_string()
    }
}

fn resolve_trace_payload_env(env: &HashMap<String, String>) -> Option<bool> {
    if let Some(v) = parse_env_bool(env.get("AGENT_OBSERVABILITY_RECORD_PAYLOADS")) {
        return Some(v);
    }
    let rec_in = parse_env_bool(env.get("AGENT_OBSERVABILITY_RECORD_INPUTS"));
    let rec_out = parse_env_bool(env.get("AGENT_OBSERVABILITY_RECORD_OUTPUTS"));
    if rec_in == Some(true) || rec_out == Some(true) {
        return Some(true);
    }
    if rec_in == Some(false) && rec_out == Some(false) {
        return Some(false);
    }
    None
}

pub fn resolve_telemetry_consent(
    settings: &PrivacyTelemetrySettings,
    env: &HashMap<String, String>,
    is_packaged: bool,
) -> ResolvedTelemetryConsent {
    let mode = resolve_packaging_mode(env, is_packaged);
    let network_disabled = is_network_telemetry_globally_disabled(env);
    if network_disabled {
        return ResolvedTelemetryConsent {
            crash_reports_enabled: false,
            product_analytics_enabled: false,
            ai_trace_telemetry_enabled: false,
            ai_trace_payloads_enabled: false,
            diagnostics_upload_enabled: false,
            cloud_sync_enabled: false,
            mode,
            network_telemetry_disabled: true,
        };
    }

    let allow_env_opt_in = mode == "local-dev" || mode == "self-hosted";
    let crash_reports_enabled = settings.crash_reports_enabled
        || (allow_env_opt_in
            && parse_env_bool(env.get("COWORK_CRASH_REPORTS_ENABLED")) == Some(true));
    let product_analytics_enabled = settings.product_analytics_enabled
        || (allow_env_opt_in
            && parse_env_bool(env.get("COWORK_PRODUCT_ANALYTICS_ENABLED")) == Some(true));
    let ai_trace_telemetry_enabled = settings.ai_trace_telemetry_enabled
        || (allow_env_opt_in
            && parse_env_bool(env.get("AGENT_OBSERVABILITY_ENABLED")) == Some(true));
    let ai_trace_payloads_enabled = ai_trace_telemetry_enabled
        && (settings.ai_trace_payloads_enabled
            || (allow_env_opt_in && resolve_trace_payload_env(env) == Some(true)));
    let cloud_sync_env = parse_env_bool(env.get("COWORK_CLOUD_SYNC_ENABLED"));
    let cloud_sync_enabled = cloud_sync_env != Some(false)
        && (settings.cloud_sync_enabled || (allow_env_opt_in && cloud_sync_env == Some(true)));

    ResolvedTelemetryConsent {
        crash_reports_enabled,
        product_analytics_enabled,
        ai_trace_telemetry_enabled,
        ai_trace_payloads_enabled,
        diagnostics_upload_enabled: settings.diagnostics_upload_enabled,
        cloud_sync_enabled,
        mode,
        network_telemetry_disabled: false,
    }
}

fn status_label(status: &str) -> &'static str {
    match status {
        "disabled" => "Disabled",
        "not_configured" => "Not configured",
        "enabled" => "Enabled",
        "metadata_only" => "Metadata only",
        "full_payload" => "Full payload",
        "local_only" => "Local only",
        "upload_configured" => "Upload configured",
        "queued" => "Syncing",
        "connected" => "Connected",
        "error" => "Error",
        _ => "Disabled",
    }
}

fn status_entry(status: &str, configured: bool, enabled: bool, message: Option<&str>) -> Value {
    let mut obj = Map::new();
    obj.insert("label".into(), Value::String(status_label(status).into()));
    obj.insert("status".into(), Value::String(status.into()));
    obj.insert("configured".into(), Value::Bool(configured));
    obj.insert("enabled".into(), Value::Bool(enabled));
    if let Some(msg) = message.map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("message".into(), Value::String(msg.to_string()));
    }
    Value::Object(obj)
}

/// Builds a sanitized `TelemetryStatusSnapshot` JSON object matching `desktopApi.getTelemetryStatus`.
pub fn resolve_desktop_telemetry_status(
    snapshot: &PersistedDesktopState,
    raw_state_doc: Option<&Value>,
    env: &HashMap<String, String>,
    is_packaged: bool,
) -> Value {
    resolve_desktop_telemetry_status_with_runtime(snapshot, raw_state_doc, env, is_packaged, None)
}

/// Builds a sanitized `TelemetryStatusSnapshot` incorporating live cloud-sync uploader state so
/// `"connected"` is only reported once the configured endpoint actually succeeds and transport
/// errors surface accurately.
pub fn resolve_desktop_telemetry_status_with_runtime(
    snapshot: &PersistedDesktopState,
    raw_state_doc: Option<&Value>,
    env: &HashMap<String, String>,
    is_packaged: bool,
    cloud_sync_runtime: Option<&CloudSyncRuntimeStatus>,
) -> Value {
    let consent = resolve_telemetry_consent(&snapshot.settings.privacy_telemetry, env, is_packaged);
    let kill_switch = consent.network_telemetry_disabled;

    let sentry_dsn = coalesce_env(env, &["COWORK_SENTRY_DSN", "SENTRY_DSN"])
        .or_else(|| build_time_env(option_env!("COWORK_SENTRY_DSN")));
    let crash_enabled = !kill_switch && consent.crash_reports_enabled && sentry_dsn.is_some();
    let crash_status = if kill_switch || !consent.crash_reports_enabled {
        "disabled"
    } else if sentry_dsn.is_some() {
        "enabled"
    } else {
        "not_configured"
    };

    let posthog_key = normalize_env_value(env.get("COWORK_POSTHOG_KEY"))
        .or_else(|| build_time_env(option_env!("COWORK_POSTHOG_KEY")));
    let anon_id = raw_state_doc
        .and_then(|d| d.get("productAnalytics"))
        .and_then(|pa| pa.get("anonymousInstallationId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| normalize_env_value(env.get("COWORK_PRODUCT_ANALYTICS_INSTALLATION_ID")));
    let product_enabled = !kill_switch
        && consent.product_analytics_enabled
        && posthog_key.is_some()
        && anon_id.is_some();
    let product_status = if kill_switch || !consent.product_analytics_enabled {
        "disabled"
    } else if posthog_key.is_some() && anon_id.is_some() {
        "enabled"
    } else {
        "not_configured"
    };

    let langfuse_base = normalize_http_url(env.get("LANGFUSE_BASE_URL"))
        .unwrap_or_else(|| DEFAULT_LANGFUSE_BASE_URL.into());
    let langfuse_public = normalize_env_value(env.get("LANGFUSE_PUBLIC_KEY"));
    let langfuse_secret = normalize_env_value(env.get("LANGFUSE_SECRET_KEY"));
    let langfuse_public_ready = !langfuse_base.is_empty() && langfuse_public.is_some();
    let langfuse_configured = langfuse_public_ready && langfuse_secret.is_some();
    let ai_entry = if kill_switch || !consent.ai_trace_telemetry_enabled {
        status_entry("disabled", false, false, None)
    } else if !langfuse_public_ready || !langfuse_configured {
        status_entry("not_configured", false, false, None)
    } else if consent.ai_trace_payloads_enabled {
        status_entry("full_payload", true, true, None)
    } else {
        status_entry("metadata_only", true, true, None)
    };

    let diag_url = if kill_switch {
        None
    } else {
        normalize_http_url(env.get("COWORK_DIAGNOSTICS_UPLOAD_URL"))
    };
    let diag_enabled = !kill_switch && consent.diagnostics_upload_enabled && diag_url.is_some();
    let diag_status = if kill_switch || !consent.diagnostics_upload_enabled {
        "disabled"
    } else if diag_url.is_some() {
        "upload_configured"
    } else {
        "local_only"
    };

    let cloud_cfg = resolve_cloud_sync_config(
        &snapshot.settings.privacy_telemetry,
        raw_state_doc,
        env,
        is_packaged,
    );

    let cloud_entry =
        if cloud_cfg.network_telemetry_disabled || !cloud_cfg.enabled || !cloud_cfg.sync_settings {
            status_entry("disabled", false, false, None)
        } else if !cloud_cfg.provider_custom || cloud_cfg.endpoint.is_none() {
            status_entry("not_configured", false, cloud_cfg.enabled, None)
        } else if let Some(rt) = cloud_sync_runtime {
            match rt.status {
                "connected" => status_entry("connected", true, true, None),
                "error" => status_entry("error", true, true, rt.message.as_deref()),
                "queued" => status_entry("queued", true, true, rt.message.as_deref()),
                "not_configured" => status_entry(
                    "not_configured",
                    false,
                    cloud_cfg.enabled,
                    rt.message.as_deref(),
                ),
                _ => status_entry("disabled", false, false, None),
            }
        } else {
            // Never report "connected" without live confirmation from the cloud sync uploader.
            status_entry("queued", true, true, None)
        };

    json!({
        "globalKillSwitchActive": kill_switch,
        "crashReports": status_entry(crash_status, sentry_dsn.is_some(), crash_enabled, None),
        "productAnalytics": status_entry(
            product_status,
            posthog_key.is_some(),
            product_enabled,
            None,
        ),
        "aiTraces": ai_entry,
        "diagnosticsUpload": status_entry(diag_status, diag_url.is_some(), diag_enabled, None),
        "cloudSync": cloud_entry,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_disabled_states_by_default_and_under_kill_switch() {
        let state = PersistedDesktopState::default();
        let env = HashMap::new();
        let snap = resolve_desktop_telemetry_status(&state, None, &env, false);

        assert_eq!(snap["globalKillSwitchActive"], false);
        assert_eq!(snap["crashReports"]["status"], "disabled");
        assert_eq!(snap["aiTraces"]["status"], "disabled");
        assert_eq!(snap["diagnosticsUpload"]["status"], "disabled");

        let mut env_kill = HashMap::new();
        env_kill.insert("COWORK_DISABLE_NETWORK_TELEMETRY".into(), "1".into());
        env_kill.insert("COWORK_SENTRY_DSN".into(), "https://dsn.example/1".into());
        let mut enabled_state = PersistedDesktopState::default();
        enabled_state
            .settings
            .privacy_telemetry
            .crash_reports_enabled = true;
        enabled_state
            .settings
            .privacy_telemetry
            .diagnostics_upload_enabled = true;
        let killed = resolve_desktop_telemetry_status(&enabled_state, None, &env_kill, false);
        assert_eq!(killed["globalKillSwitchActive"], true);
        assert_eq!(killed["crashReports"]["enabled"], false);
        assert_eq!(killed["crashReports"]["status"], "disabled");
        assert_eq!(killed["diagnosticsUpload"]["status"], "disabled");
    }

    #[test]
    fn resolves_configured_opt_in_statuses() {
        let mut state = PersistedDesktopState::default();
        state.settings.privacy_telemetry.crash_reports_enabled = true;
        state.settings.privacy_telemetry.ai_trace_telemetry_enabled = true;
        state.settings.privacy_telemetry.ai_trace_payloads_enabled = true;
        state.settings.privacy_telemetry.diagnostics_upload_enabled = true;

        let mut env = HashMap::new();
        env.insert(
            "COWORK_SENTRY_DSN".into(),
            "https://sentry.example/1".into(),
        );
        env.insert("LANGFUSE_PUBLIC_KEY".into(), "pk-lf-1".into());
        env.insert("LANGFUSE_SECRET_KEY".into(), "sk-lf-secret".into());

        let snap = resolve_desktop_telemetry_status(&state, None, &env, false);
        assert_eq!(snap["crashReports"]["status"], "enabled");
        assert_eq!(snap["crashReports"]["enabled"], true);
        assert_eq!(snap["aiTraces"]["status"], "full_payload");
        assert_eq!(snap["aiTraces"]["label"], "Full payload");
        assert_eq!(snap["diagnosticsUpload"]["status"], "local_only");
        // Secrets must never appear in telemetry snapshot output.
        assert!(!snap.to_string().contains("sk-lf-secret"));
    }

    #[test]
    fn cloud_sync_requires_runtime_confirmation_before_reporting_connected() {
        let mut state = PersistedDesktopState::default();
        state.settings.privacy_telemetry.cloud_sync_enabled = true;
        let mut env = HashMap::new();
        env.insert(
            "COWORK_CLOUD_SYNC_ENDPOINT".into(),
            "https://sync.example.com".into(),
        );
        env.insert("COWORK_CLOUD_SYNC_TOKEN".into(), "secret-sync-token".into());

        // Without live uploader confirmation, never falsely advertise Connected.
        let unconfirmed = resolve_desktop_telemetry_status(&state, None, &env, false);
        assert_eq!(unconfirmed["cloudSync"]["status"], "queued");
        assert_eq!(unconfirmed["cloudSync"]["label"], "Syncing");
        assert!(!unconfirmed.to_string().contains("secret-sync-token"));

        let err_rt = CloudSyncRuntimeStatus {
            status: "error",
            configured: true,
            enabled: true,
            queued: 0,
            message: Some("HTTP 502".into()),
        };
        let failed =
            resolve_desktop_telemetry_status_with_runtime(&state, None, &env, false, Some(&err_rt));
        assert_eq!(failed["cloudSync"]["status"], "error");
        assert_eq!(failed["cloudSync"]["message"], "HTTP 502");

        let ok_rt = CloudSyncRuntimeStatus {
            status: "connected",
            configured: true,
            enabled: true,
            queued: 0,
            message: None,
        };
        let connected =
            resolve_desktop_telemetry_status_with_runtime(&state, None, &env, false, Some(&ok_rt));
        assert_eq!(connected["cloudSync"]["status"], "connected");
        assert_eq!(connected["cloudSync"]["label"], "Connected");
    }

    #[test]
    fn normalize_http_url_requires_https_for_non_loopback_hosts() {
        assert!(normalize_http_url(None).is_none());

        for (raw, expected) in [
            ("https://example.com/", "https://example.com"),
            ("https://127.0.0.1:8443", "https://127.0.0.1:8443"),
            ("http://127.0.0.1:8787/", "http://127.0.0.1:8787"),
            ("http://[::1]:8787/", "http://[::1]:8787"),
            ("http://localhost:8787/", "http://localhost:8787"),
            ("http://LOCALHOST:8787", "http://localhost:8787"),
        ] {
            let owned = raw.to_string();
            assert_eq!(
                normalize_http_url(Some(&owned)).as_deref(),
                Some(expected),
                "expected {raw} to normalize to {expected}"
            );
        }

        for rejected in [
            "",
            "   ",
            "http://example.com",
            "http://10.0.0.1:8787",
            "http://127.0.0.2:8787",
            "http://0.0.0.0:8787",
            "http://localhost.evil.com",
            "http://foo.localhost:8787",
            "http://127.0.0.1@evil.com",
            "http://[::ffff:127.0.0.1]:8787",
            "ftp://127.0.0.1/upload",
            "ws://localhost:8080",
            "file://localhost/etc/passwd",
            "not a url",
        ] {
            let owned = rejected.to_string();
            assert!(
                normalize_http_url(Some(&owned)).is_none(),
                "expected {rejected} to be rejected"
            );
        }
    }
}
