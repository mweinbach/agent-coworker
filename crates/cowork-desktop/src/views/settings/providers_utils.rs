//! Sorting, status, and formatting helpers for Providers (`providersPageUtils.ts`).

use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::Value;

use crate::state::{ProviderModelSummary, ProviderStatusSummary, ProviderSummary};
use crate::views::base::Tone;
use crate::views::settings::primitives::contains_ascii_ci;

fn provider_priority_map() -> &'static HashMap<&'static str, usize> {
    static MAP: OnceLock<HashMap<&'static str, usize>> = OnceLock::new();
    MAP.get_or_init(|| {
        cowork_config::provider_specs()
            .iter()
            .enumerate()
            .map(|(idx, spec)| (spec.id.as_str(), idx))
            .collect()
    })
}

/// Returns the sort rank for a provider id from canonical `config/providers.json` order
/// (lower appears first when connection status ties).
pub fn provider_priority_rank(id: &str) -> usize {
    let trimmed = id.trim();
    let map = provider_priority_map();
    if trimmed.bytes().all(|b| !b.is_ascii_uppercase()) {
        map.get(trimmed).copied().unwrap_or(map.len())
    } else {
        let lower = trimmed.to_ascii_lowercase();
        map.get(lower.as_str()).copied().unwrap_or(map.len())
    }
}

pub(crate) fn uses_client_login(status: Option<&ProviderStatusSummary>) -> bool {
    status.is_some_and(|st| st.connected && st.auth_method.as_deref() == Some("oauth_client"))
}

/// Computes badge label and tone for a provider summary + runtime status snapshot.
pub fn provider_status_badge(
    summary: &ProviderSummary,
    status: Option<&ProviderStatusSummary>,
) -> (&'static str, Tone) {
    if summary.catalog_state() == Some("unreachable") {
        return ("Unreachable", Tone::Warning);
    }
    if uses_client_login(status) {
        return ("Signed in", Tone::Success);
    }
    if let Some(st) = status {
        if st.healthy || st.connected {
            return ("Connected", Tone::Success);
        }
        if st.detail.as_deref().is_some_and(|d| !d.trim().is_empty()) && summary.configured {
            return ("Needs attention", Tone::Warning);
        }
    }
    if summary.configured {
        ("Configured", Tone::Neutral)
    } else {
        ("Not connected", Tone::Neutral)
    }
}

/// Optional third-party web-search tool keys hosted under Google's auth methods for
/// protocol compatibility, configured in Settings → Tool Access → Search instead of
/// Google's provider authentication method switcher.
pub(crate) fn is_optional_search_tool_key(method_id: &str) -> bool {
    matches!(
        method_id.trim(),
        "exa_api_key" | "parallel_api_key" | "perplexity_api_key"
    )
}

/// Human-friendly label for a provider auth method identifier.
pub fn format_auth_method_label(method: &str) -> String {
    match method.trim().to_ascii_lowercase().as_str() {
        "api_key" | "apikey" => "API key".to_string(),
        "exa_api_key" => "Exa API key".to_string(),
        "parallel_api_key" => "Parallel API key".to_string(),
        "perplexity_api_key" => "Perplexity API key".to_string(),
        "oauth_client" => "Client sign-in".to_string(),
        "oauth" | "oauth_cli" => "OAuth sign-in".to_string(),
        "oauth_callback" | "oauth-callback" => "OAuth callback".to_string(),
        "device_code" | "device-code" => "Device code".to_string(),
        "cli" | "codex_cli" => "CLI session".to_string(),
        "aws_default" => "AWS default credentials".to_string(),
        "aws_profile" | "iam" => "AWS profile".to_string(),
        "aws_keys" => "AWS access keys".to_string(),
        "credentials" => "Credentials".to_string(),
        "local" | "none" => "Local server".to_string(),
        "" => "Default".to_string(),
        other => other.replace(['_', '-'], " "),
    }
}

/// Filters and sorts borrowed provider references with connected/configured providers first,
/// then built-in order, avoiding linear status lookups inside the comparator.
pub(crate) fn sort_and_filter_provider_refs<'a>(
    providers: impl IntoIterator<Item = &'a ProviderSummary>,
    status_map: &HashMap<&str, &ProviderStatusSummary>,
    query: &str,
) -> Vec<&'a ProviderSummary> {
    let needle = query.trim().to_ascii_lowercase();
    let mut keyed: Vec<(&'a ProviderSummary, bool, usize)> = providers
        .into_iter()
        .filter(|p| {
            if needle.is_empty() {
                return true;
            }
            contains_ascii_ci(&p.id, &needle)
                || contains_ascii_ci(&p.name, &needle)
                || p.models.iter().any(|m| {
                    contains_ascii_ci(&m.id, &needle) || contains_ascii_ci(&m.name, &needle)
                })
        })
        .map(|p| {
            let conn = status_map
                .get(p.id.as_str())
                .is_some_and(|s| s.healthy || s.connected);
            let rank = provider_priority_rank(&p.id);
            (p, conn, rank)
        })
        .collect();

    keyed.sort_by(|(a, a_conn, a_rank), (b, b_conn, b_rank)| {
        b_conn
            .cmp(a_conn)
            .then_with(|| b.configured.cmp(&a.configured))
            .then_with(|| a_rank.cmp(b_rank))
            .then_with(|| a.name.cmp(&b.name))
    });
    keyed.into_iter().map(|(p, _, _)| p).collect()
}

/// Filters and sorts providers with connected/configured providers first, then built-in order.
pub fn sort_and_filter_providers<'a>(
    providers: &'a [ProviderSummary],
    statuses: &[ProviderStatusSummary],
    query: &str,
) -> Vec<&'a ProviderSummary> {
    let status_map: HashMap<&str, &ProviderStatusSummary> = statuses
        .iter()
        .map(|st| (st.provider.as_str(), st))
        .collect();
    sort_and_filter_provider_refs(providers.iter(), &status_map, query)
}

/// Extracts a concise single-line summary from optional rate-limit JSON metadata.
pub fn extract_rate_limit_hint(rate_limits: Option<&Value>) -> Option<String> {
    let val = rate_limits?;
    if let Some(msg) = val.get("summary").and_then(Value::as_str)
        && !msg.trim().is_empty()
    {
        return Some(msg.trim().to_string());
    }
    let remaining = val
        .get("remainingRequests")
        .or_else(|| val.get("remaining"))
        .and_then(Value::as_u64);
    let limit = val
        .get("limitRequests")
        .or_else(|| val.get("limit"))
        .and_then(Value::as_u64);
    match (remaining, limit) {
        (Some(rem), Some(lim)) => Some(format!("{rem} / {lim} requests remaining")),
        (Some(rem), None) => Some(format!("{rem} requests remaining")),
        _ => None,
    }
}

/// Formats a display label for a provider model, falling back cleanly to `id`.
pub fn model_display_name(model: &ProviderModelSummary) -> &str {
    if model.name.trim().is_empty() {
        model.id.as_str()
    } else {
        model.name.as_str()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ModelSortToken {
    Version(Vec<u64>),
    Text(String),
}

fn tokenize_model_label(label: &str) -> Vec<ModelSortToken> {
    let bytes = label.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i];
        if ch.is_ascii_digit() {
            let mut parts = Vec::new();
            loop {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                let val = label[start..i].parse::<u64>().unwrap_or(u64::MAX);
                parts.push(val);
                if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                    i += 1;
                } else {
                    break;
                }
            }
            tokens.push(ModelSortToken::Version(parts));
        } else if ch.is_ascii_alphabetic() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            tokens.push(ModelSortToken::Text(label[start..i].to_ascii_lowercase()));
        } else {
            i += 1;
        }
    }
    tokens
}

fn compare_version_desc(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let max_len = a.len().max(b.len());
    for idx in 0..max_len {
        let av = a.get(idx).copied().unwrap_or(0);
        let bv = b.get(idx).copied().unwrap_or(0);
        match bv.cmp(&av) {
            std::cmp::Ordering::Equal => {}
            ord => return ord,
        }
    }
    a.len().cmp(&b.len())
}

fn compare_model_tokens(a: &[ModelSortToken], b: &[ModelSortToken]) -> std::cmp::Ordering {
    for (ta, tb) in a.iter().zip(b.iter()) {
        let ord = match (ta, tb) {
            (ModelSortToken::Version(_), ModelSortToken::Text(_)) => std::cmp::Ordering::Less,
            (ModelSortToken::Text(_), ModelSortToken::Version(_)) => std::cmp::Ordering::Greater,
            (ModelSortToken::Version(va), ModelSortToken::Version(vb)) => {
                compare_version_desc(va, vb)
            }
            (ModelSortToken::Text(sa), ModelSortToken::Text(sb)) => sa.cmp(sb),
        };
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

fn has_eap_or_confidential_tag(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("[confidential]") {
        return true;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| matches!(part, "eap" | "confidential"))
}

/// Deterministic display comparator for model lists (Manage Models dialog, Settings preview chips,
/// and onboarding default-model menu). Never sorts by `enabled` so toggling a model cannot jump
/// rows in place.
///
/// Order: built-in before custom, non-EAP before EAP/confidential, numeric version tokens before
/// text tokens with versions descending (`4` > `3.10` > `3.8` > `2.5`) and text ascending, with
/// lowercase ID then raw ID as a total tie-breaker.
pub fn compare_models_for_display(
    a: &ProviderModelSummary,
    b: &ProviderModelSummary,
) -> std::cmp::Ordering {
    let a_label = model_display_name(a);
    let b_label = model_display_name(b);
    let a_eap = has_eap_or_confidential_tag(&a.id) || has_eap_or_confidential_tag(a_label);
    let b_eap = has_eap_or_confidential_tag(&b.id) || has_eap_or_confidential_tag(b_label);
    a.custom
        .cmp(&b.custom)
        .then_with(|| a_eap.cmp(&b_eap))
        .then_with(|| {
            compare_model_tokens(
                &tokenize_model_label(a_label),
                &tokenize_model_label(b_label),
            )
        })
        .then_with(|| {
            a.id.to_ascii_lowercase()
                .cmp(&b.id.to_ascii_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        })
}
