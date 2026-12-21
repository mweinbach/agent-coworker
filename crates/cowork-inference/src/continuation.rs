use std::collections::BTreeMap;
use std::io::Write;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::ast::{CanonicalMessage, ToolDefinition};

fn is_false(value: &bool) -> bool {
    !*value
}

/// Baseline and currently active prompt/tool snapshot for a Gemini Interactions continuation chain
/// that supports `system_input` mid-conversation updates.
///
/// Gemini requires every chained request (`previous_interaction_id`) to keep sending the chain's
/// original top-level `system_instruction` and `tools` (including removed function tools and
/// excluding tools later added via `added_tools`) so the prompt cache prefix stays intact and
/// server-side history validation succeeds. `active_*` fields are omitted when identical to the
/// baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleSystemInputState {
    /// SHA-256 fingerprint covering the endpoint, model, canonical prefix, requested native
    /// (non-function) tools, and `stream_options` — everything except `system_prompt`, function
    /// `tools`, and `authorized_tool_names` (whose wire effect is captured in the requested native
    /// tools). Never stores raw native MCP headers or credentials.
    pub context_fingerprint: String,
    /// Original top-level `system_instruction` sent at the root of this interaction chain.
    pub base_system_instruction: String,
    /// Currently active `system_prompt` at this `interaction_id`, when different from
    /// `base_system_instruction`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_system_prompt: Option<String>,
    /// Original top-level custom `function` tools sent at the root of this interaction chain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_function_tools: Vec<ToolDefinition>,
    /// Currently active custom `function` tools at this `interaction_id`, when different from
    /// `base_function_tools`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_function_tools: Option<Vec<ToolDefinition>>,
    /// True when the chain stripped native tools after an upstream native-tool rejection so
    /// subsequent chained requests keep omitting them instead of changing top-level `tools`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub native_tools_stripped: bool,
}

impl GoogleSystemInputState {
    pub fn effective_system_prompt(&self) -> &str {
        self.active_system_prompt
            .as_deref()
            .unwrap_or(self.base_system_instruction.as_str())
    }

    pub fn effective_function_tools(&self) -> &[ToolDefinition] {
        self.active_function_tools
            .as_deref()
            .unwrap_or(self.base_function_tools.as_slice())
    }

    pub fn has_diverged_from_base(&self) -> bool {
        self.active_system_prompt.is_some() || self.active_function_tools.is_some()
    }
}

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
        /// Baseline and active prompt/tool snapshot for Gemini Interactions `system_input`
        /// mid-conversation updates. Absent on models without `system_input` support or in rows
        /// persisted before this state was tracked.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "systemInputState"
        )]
        system_input_state: Option<GoogleSystemInputState>,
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

    data_encoding::HEXLOWER.encode(&w.0.finalize())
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
        let expected_hex = data_encoding::HEXLOWER.encode(&Sha256::digest(
            legacy_canonical_json_stringify(&expected_payload).as_bytes(),
        ));
        assert_eq!(compute_continuation_fingerprint(&input), expected_hex);
    }

    #[test]
    fn google_continuation_state_deserializes_without_system_input_state_and_omits_defaults() {
        let legacy: ProviderContinuationState = serde_json::from_value(json!({
            "provider": "google",
            "model": "gemini-4-neon",
            "interactionId": "inter_legacy",
            "updatedAt": "2026-12-01T00:00:00Z",
            "requestFingerprint": "abc123"
        }))
        .expect("legacy Google continuation must deserialize");
        let ProviderContinuationState::Google {
            system_input_state, ..
        } = &legacy
        else {
            panic!("expected Google continuation");
        };
        assert!(system_input_state.is_none());
        let serialized_legacy = serde_json::to_value(&legacy).unwrap();
        assert!(serialized_legacy.get("systemInputState").is_none());

        let tracked = ProviderContinuationState::Google {
            model: "gemini-4-neon".to_string(),
            interaction_id: "inter_2".to_string(),
            updated_at: "2026-12-16T00:00:00Z".to_string(),
            request_fingerprint: "def456".to_string(),
            system_input_state: Some(GoogleSystemInputState {
                context_fingerprint: "ctx789".to_string(),
                base_system_instruction: "base".to_string(),
                active_system_prompt: None,
                base_function_tools: Vec::new(),
                active_function_tools: None,
                native_tools_stripped: false,
            }),
        };
        let encoded = serde_json::to_value(&tracked).unwrap();
        let inner = encoded["systemInputState"].as_object().unwrap();
        assert!(inner.get("activeSystemPrompt").is_none());
        assert!(inner.get("baseFunctionTools").is_none());
        assert!(inner.get("activeFunctionTools").is_none());
        assert!(inner.get("nativeToolsStripped").is_none());
        let decoded: ProviderContinuationState = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, tracked);
    }
}
