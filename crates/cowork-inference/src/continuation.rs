use std::collections::BTreeMap;
use std::io::Write;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::ast::CanonicalMessage;

/// Stored server-side continuation state (`previous_response_id`, `previous_interaction_id`, or
/// Codex CLI `thread_id`) guarded by a SHA-256 request fingerprint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "kebab-case")]
pub enum ProviderContinuationState {
    #[serde(rename = "openai")]
    OpenAi {
        model: String,
        #[serde(rename = "responseId")]
        response_id: String,
        #[serde(rename = "updatedAt")]
        updated_at: String,
        #[serde(rename = "requestFingerprint")]
        request_fingerprint: String,
    },
    #[serde(rename = "google")]
    Google {
        model: String,
        #[serde(rename = "interactionId")]
        interaction_id: String,
        #[serde(rename = "updatedAt")]
        updated_at: String,
        #[serde(rename = "requestFingerprint")]
        request_fingerprint: String,
    },
    #[serde(rename = "codex-cli")]
    CodexCli {
        model: String,
        #[serde(rename = "threadId")]
        thread_id: String,
        #[serde(rename = "updatedAt")]
        updated_at: String,
        #[serde(skip_serializing_if = "Option::is_none", rename = "requestFingerprint")]
        request_fingerprint: Option<String>,
    },
    #[serde(rename = "claude-sdk")]
    ClaudeSdk {
        model: String,
        #[serde(rename = "sessionId")]
        session_id: String,
        #[serde(rename = "updatedAt")]
        updated_at: String,
        #[serde(skip_serializing_if = "Option::is_none", rename = "requestFingerprint")]
        request_fingerprint: Option<String>,
        /// The session's cumulative per-model token totals at the end of the last run, so a
        /// resumed run is charged only what it added. Absent in state stored before it was kept.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "modelUsageTotals"
        )]
        model_usage_totals: Option<BTreeMap<String, ClaudeSdkModelUsageTotals>>,
    },
    #[serde(rename = "antigravity-acp")]
    AntigravityAcp {
        model: String,
        #[serde(rename = "sessionId")]
        session_id: String,
        #[serde(rename = "updatedAt")]
        updated_at: String,
        #[serde(skip_serializing_if = "Option::is_none", rename = "requestFingerprint")]
        request_fingerprint: Option<String>,
        /// The session's cumulative USD cost the runtime last reported (ACP `cost.amount` is a
        /// whole-session total), so a resumed turn is charged only what it added. Absent when the
        /// runtime reported no USD cost, and in state stored before it was kept.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "sessionCostUsd"
        )]
        session_cost_usd: Option<f64>,
    },
}

/// Token counts Claude Code reported for one model in its `result` message's `modelUsage`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeSdkModelUsageTotals {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
}

impl ProviderContinuationState {
    pub fn provider_id(&self) -> &'static str {
        match self {
            Self::OpenAi { .. } => "openai",
            Self::Google { .. } => "google",
            Self::CodexCli { .. } => "codex-cli",
            Self::ClaudeSdk { .. } => "claude-sdk",
            Self::AntigravityAcp { .. } => "antigravity-acp",
        }
    }

    pub fn model(&self) -> &str {
        match self {
            Self::OpenAi { model, .. }
            | Self::Google { model, .. }
            | Self::CodexCli { model, .. }
            | Self::ClaudeSdk { model, .. }
            | Self::AntigravityAcp { model, .. } => model.as_str(),
        }
    }

    pub fn request_fingerprint(&self) -> Option<&str> {
        match self {
            Self::OpenAi {
                request_fingerprint,
                ..
            }
            | Self::Google {
                request_fingerprint,
                ..
            } => Some(request_fingerprint.as_str()),
            Self::CodexCli {
                request_fingerprint,
                ..
            }
            | Self::ClaudeSdk {
                request_fingerprint,
                ..
            }
            | Self::AntigravityAcp {
                request_fingerprint,
                ..
            } => request_fingerprint.as_deref(),
        }
    }
}

/// Inputs covered by the deterministic SHA-256 continuation fingerprint.
#[derive(Debug, Clone)]
pub struct ContinuationFingerprintInput<'a> {
    pub provider: &'a str,
    pub model_id: &'a str,
    pub system_prompt: &'a str,
    pub tools: &'a [Value],
    pub authorized_tool_names: Option<&'a [String]>,
    pub canonical_prefix: &'a [CanonicalMessage],
    pub stream_options: &'a Map<String, Value>,
}

/// Computes a deterministic 64-char hex SHA-256 digest of the canonical request context,
/// excluding secrets (`apiKey`, `authorization`, `headers`) and transient signals (`signal`).
///
/// Streams canonical JSON directly into `Sha256` without cloning `stream_options`, `tools`, or
/// building intermediate canonical JSON `String` trees.
pub fn compute_continuation_fingerprint(input: &ContinuationFingerprintInput<'_>) -> String {
    let mut w = Sha256Writer(Sha256::new());

    // Top-level object keys in strict lexicographic order:
    // authorizedToolNames < canonicalPrefix < modelId < provider < streamOptions < system < tools
    w.bytes(b"{\"authorizedToolNames\":");
    match input.authorized_tool_names {
        None => w.bytes(b"null"),
        Some(names) => {
            let mut sorted: Vec<&str> = names.iter().map(String::as_str).collect();
            sorted.sort_unstable();
            w.byte(b'[');
            for (idx, name) in sorted.into_iter().enumerate() {
                if idx > 0 {
                    w.byte(b',');
                }
                write_json_str(&mut w, name);
            }
            w.byte(b']');
        }
    }

    w.bytes(b",\"canonicalPrefix\":[");
    for (idx, msg) in input.canonical_prefix.iter().enumerate() {
        if idx > 0 {
            w.byte(b',');
        }
        match serde_json::to_value(msg) {
            Ok(val) => write_canonical_json_value(&mut w, &val),
            Err(_) => w.bytes(b"null"),
        }
    }
    w.byte(b']');

    w.bytes(b",\"modelId\":");
    write_json_str(&mut w, input.model_id);

    w.bytes(b",\"provider\":");
    write_json_str(&mut w, input.provider);

    w.bytes(b",\"streamOptions\":{");
    let mut opt_keys: Vec<&str> = input
        .stream_options
        .keys()
        .map(String::as_str)
        .filter(|k| {
            !matches!(
                *k,
                "apiKey" | "api_key" | "authorization" | "headers" | "signal" | "abortSignal"
            )
        })
        .collect();
    opt_keys.sort_unstable();
    for (idx, key) in opt_keys.into_iter().enumerate() {
        if idx > 0 {
            w.byte(b',');
        }
        write_json_str(&mut w, key);
        w.byte(b':');
        write_canonical_json_value(&mut w, &input.stream_options[key]);
    }
    w.byte(b'}');

    w.bytes(b",\"system\":");
    write_json_str(&mut w, input.system_prompt);

    w.bytes(b",\"tools\":[");
    for (idx, tool) in input.tools.iter().enumerate() {
        if idx > 0 {
            w.byte(b',');
        }
        write_canonical_json_value(&mut w, tool);
    }
    w.bytes(b"]}");

    hex::encode(w.0.finalize())
}

/// Validates whether a stored `ProviderContinuationState` may still be used for `(provider, model)`
/// and `current_fingerprint`. Any mismatch invalidates the server continuation token (`None`).
pub fn validate_continuation_state<'a>(
    state: Option<&'a ProviderContinuationState>,
    current_provider: &str,
    current_model: &str,
    current_fingerprint: &str,
) -> Option<&'a ProviderContinuationState> {
    let state = state?;
    if state.provider_id() != current_provider || state.model() != current_model {
        return None;
    }
    let stored_fp = state.request_fingerprint()?;
    if stored_fp.is_empty() || current_fingerprint.is_empty() || stored_fp != current_fingerprint {
        return None;
    }
    Some(state)
}

struct Sha256Writer(Sha256);

impl Sha256Writer {
    #[inline]
    fn byte(&mut self, b: u8) {
        self.0.update([b]);
    }

    #[inline]
    fn bytes(&mut self, data: &[u8]) {
        self.0.update(data);
    }
}

impl Write for Sha256Writer {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    #[inline]
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[inline]
fn write_json_str(w: &mut Sha256Writer, s: &str) {
    if serde_json::to_writer(&mut *w, s).is_err() {
        w.bytes(b"null");
    }
}

fn write_canonical_json_value(w: &mut Sha256Writer, value: &Value) {
    match value {
        Value::Null => w.bytes(b"null"),
        Value::Bool(true) => w.bytes(b"true"),
        Value::Bool(false) => w.bytes(b"false"),
        Value::Number(_) | Value::String(_) => {
            if serde_json::to_writer(&mut *w, value).is_err() {
                w.bytes(b"null");
            }
        }
        Value::Array(items) => {
            w.byte(b'[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    w.byte(b',');
                }
                write_canonical_json_value(w, item);
            }
            w.byte(b']');
        }
        Value::Object(map) => {
            // Sorting keys explicitly guarantees canonical order regardless of serde_json's
            // `preserve_order` feature flag.
            w.byte(b'{');
            let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
            keys.sort_unstable();
            for (idx, key) in keys.into_iter().enumerate() {
                if idx > 0 {
                    w.byte(b',');
                }
                write_json_str(w, key);
                w.byte(b':');
                write_canonical_json_value(w, &map[key]);
            }
            w.byte(b'}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{ContentBlock, MessageRole, ProviderOpaqueMeta};
    use serde_json::json;

    fn legacy_canonical_json_stringify(value: &Value) -> String {
        match value {
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
            }
            Value::Array(items) => {
                let inner: Vec<String> =
                    items.iter().map(legacy_canonical_json_stringify).collect();
                format!("[{}]", inner.join(","))
            }
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                let pairs: Vec<String> = keys
                    .into_iter()
                    .map(|k| {
                        let key_json = serde_json::to_string(k).unwrap_or_default();
                        let val_json = legacy_canonical_json_stringify(&map[k]);
                        format!("{key_json}:{val_json}")
                    })
                    .collect();
                format!("{{{}}}", pairs.join(","))
            }
        }
    }

    #[test]
    fn streaming_fingerprint_matches_legacy_canonical_json_byte_for_byte() {
        let mut opts = Map::new();
        opts.insert("apiKey".to_owned(), json!("sk-secret"));
        opts.insert("headers".to_owned(), json!({"x-auth": "drop"}));
        opts.insert("reasoningEffort".to_owned(), json!("high"));
        opts.insert(
            "nested".to_owned(),
            json!({"z": 1, "a": [true, null, "x\"y"]}),
        );
        let tools = vec![json!({"name": "bash", "parameters": {"b": 2, "a": 1}})];
        let auth_tools = vec!["write".to_owned(), "bash".to_owned()];
        let msgs = vec![CanonicalMessage {
            id: "m1".to_owned(),
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: "hello \"world\"\nline2".to_owned(),
                phase: None,
                citations: Vec::new(),
                provider_meta: ProviderOpaqueMeta::default(),
            }],
            phase: None,
            provider: Some("openai".to_owned()),
            api: None,
            model: Some("gpt-5.4".to_owned()),
            stop_reason: None,
            provider_meta: ProviderOpaqueMeta::default(),
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        }];

        let input = ContinuationFingerprintInput {
            provider: "openai",
            model_id: "gpt-5.4",
            system_prompt: "You are helpful.",
            tools: &tools,
            authorized_tool_names: Some(&auth_tools),
            canonical_prefix: &msgs,
            stream_options: &opts,
        };

        let mut expected_opts = Map::new();
        expected_opts.insert("reasoningEffort".to_owned(), json!("high"));
        expected_opts.insert(
            "nested".to_owned(),
            json!({"z": 1, "a": [true, null, "x\"y"]}),
        );
        let expected_payload = json!({
            "provider": "openai",
            "modelId": "gpt-5.4",
            "system": "You are helpful.",
            "tools": tools,
            "authorizedToolNames": ["bash", "write"],
            "canonicalPrefix": msgs,
            "streamOptions": expected_opts,
        });
        let expected_hex = hex::encode(Sha256::digest(
            legacy_canonical_json_stringify(&expected_payload).as_bytes(),
        ));
        assert_eq!(compute_continuation_fingerprint(&input), expected_hex);
    }
}
