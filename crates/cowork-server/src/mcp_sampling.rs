//! MCP sampling (`sampling/createMessage`) on the session's own model: one tools-disabled
//! provider step per request, after the user approved it (see `cowork_tools::mcp_host`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use cowork_config::ProviderName;
use cowork_inference::{
    CanonicalMessage, ContentBlock, MessageRole, ProviderOpaqueMeta, RequestPolicy, StepBudget,
    StopReason,
};
use cowork_providers::bedrock::BedrockAuthConfig;
use cowork_providers::{COWORK_TOOLS_DISABLED_OPTION_KEY, ProviderStepRequest};
use cowork_tools::{McpSampler, McpSamplingRequest, McpSamplingResponse};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::jsonrpc_turn::select_provider_transport_for_turn;

/// How long one sampling request may take end to end.
const SAMPLING_TIMEOUT_MS: u64 = 120_000;

/// The session's provider connection, lent to MCP servers for approved sampling requests.
pub(crate) struct SessionMcpSampler {
    pub provider: ProviderName,
    pub bedrock_auth: Option<BedrockAuthConfig>,
    pub homedir: PathBuf,
    pub env: HashMap<String, String>,
    pub built_in_dir: PathBuf,
    pub model_id: String,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub provider_options: Map<String, Value>,
}

fn message(role: MessageRole, text: String) -> CanonicalMessage {
    CanonicalMessage {
        id: Uuid::new_v4().to_string(),
        role,
        content: vec![ContentBlock::Text {
            text,
            phase: None,
            citations: Vec::new(),
            provider_meta: ProviderOpaqueMeta::default(),
        }],
        phase: None,
        provider: None,
        api: None,
        model: None,
        stop_reason: None,
        provider_meta: ProviderOpaqueMeta::default(),
        created_at: chrono::Utc::now().to_rfc3339(),
    }
}

/// Every spelling of an output-token limit a provider adapter reads.
const OUTPUT_LIMIT_KEYS: [&str; 4] = [
    "maxTokens",
    "maxOutputTokens",
    "max_tokens",
    "max_output_tokens",
];

/// Session options that make the Anthropic and Bedrock adapters reserve a thinking budget.
const THINKING_BUDGET_KEYS: [&str; 6] = [
    "thinking",
    "thinkingBudgets",
    "reasoningEffort",
    "reasoning_effort",
    "effort",
    "reasoning",
];

/// Whether `provider`'s adapter raises the output limit to make room for a thinking budget.
fn raises_output_limit_for_thinking(provider: ProviderName) -> bool {
    matches!(provider, ProviderName::Anthropic | ProviderName::Bedrock)
}

/// The session's provider options with the request's output cap, sampling temperature and stop
/// sequences, as top-level keys the provider adapters read, and every tool disabled: the request
/// carries no tools, and the flag also keeps out the provider-native ones the session's options
/// configure (Gemini File Search, Maps, native MCP servers, native web search).
///
/// Adapters prefer a value in the provider's own section (`anthropic.maxTokens`) and try several
/// spellings before `maxTokens`, so the session's own limit and temperature are removed from the
/// top level and from every section first. Otherwise a session limit would replace the cap the
/// user approved.
///
/// The Anthropic and Bedrock adapters also raise the limit when a thinking budget does not fit
/// under it, so for those providers the session's thinking and effort settings are removed too:
/// a sampling request runs without budgeted thinking rather than past its cap.
fn sampling_options(
    provider: ProviderName,
    base: &Map<String, Value>,
    request: &McpSamplingRequest,
) -> Map<String, Value> {
    let mut options = base.clone();
    let drop_thinking = raises_output_limit_for_thinking(provider);
    let drop_session_values = |section: &mut Map<String, Value>| {
        for key in OUTPUT_LIMIT_KEYS {
            section.remove(key);
        }
        if drop_thinking {
            for key in THINKING_BUDGET_KEYS {
                section.remove(key);
            }
        }
        if request.temperature.is_some() {
            section.remove("temperature");
        }
    };
    drop_session_values(&mut options);
    for section in options.values_mut().filter_map(Value::as_object_mut) {
        drop_session_values(section);
    }
    options.insert(COWORK_TOOLS_DISABLED_OPTION_KEY.to_owned(), json!(true));
    options.insert("maxTokens".to_owned(), json!(request.max_tokens));
    if let Some(t) = request.temperature {
        options.insert("temperature".to_owned(), json!(t));
    }
    options
}

/// `text` up to the first place any of `stop_sequences` appears, or `None` when none does.
///
/// Stop sequences are enforced here, on the finished text, because the provider adapters have
/// no common way to send them (the Responses API has none at all). The requesting server gets
/// exactly what a provider-side stop would return: the text before the sequence, without it.
fn cut_at_stop_sequence<'a>(text: &'a str, stop_sequences: &[String]) -> Option<&'a str> {
    stop_sequences
        .iter()
        .filter(|sequence| !sequence.is_empty())
        .filter_map(|sequence| text.find(sequence.as_str()))
        .min()
        .map(|at| &text[..at])
}

/// Whether `provider`'s transport sends a sampling request's output cap to the model.
///
/// The HTTP adapters put `maxTokens` on the wire. The native runtimes (the Codex app server,
/// Claude Code and Antigravity ACP) run the model themselves and take no output-token limit
/// from Cowork, so a request on them could generate past the cap the user approved.
fn enforces_sampling_output_cap(provider: ProviderName) -> bool {
    !matches!(
        provider,
        ProviderName::CodexCli | ProviderName::ClaudeSdk | ProviderName::AntigravityAcp
    )
}

impl SessionMcpSampler {
    /// The sampler to lend the session's MCP servers, or none when the session's model cannot be
    /// held to the output limit a sampling approval shows. Without one, sampling is not offered
    /// to MCP servers and their requests are refused without asking the user.
    pub(crate) fn lend(self) -> Option<Arc<dyn McpSampler>> {
        enforces_sampling_output_cap(self.provider).then(|| Arc::new(self) as Arc<dyn McpSampler>)
    }
}

#[async_trait]
impl McpSampler for SessionMcpSampler {
    async fn create_message(
        &self,
        request: McpSamplingRequest,
    ) -> Result<McpSamplingResponse, String> {
        if !enforces_sampling_output_cap(self.provider) {
            return Err(format!(
                "Sampling is not available on {}: it cannot keep a request under its approved \
                 output limit",
                self.provider.as_str()
            ));
        }
        let transport = select_provider_transport_for_turn(
            self.provider,
            self.bedrock_auth.clone(),
            &self.homedir,
            &self.env,
            None,
            Some(&self.built_in_dir),
            true,
        )?;
        let messages = request
            .messages
            .iter()
            .map(|m| {
                let role = if m.assistant {
                    MessageRole::Assistant
                } else {
                    MessageRole::User
                };
                message(role, m.text.clone())
            })
            .collect();
        let step = ProviderStepRequest {
            model_id: self.model_id.clone(),
            base_url: self.base_url.clone(),
            api_key: self.api_key.clone(),
            extra_headers: HashMap::new(),
            system_prompt: request.system_prompt.clone().unwrap_or_default(),
            messages,
            tools: Vec::new(),
            authorized_tool_names: None,
            provider_options: sampling_options(self.provider, &self.provider_options, &request),
            continuation: None,
            policy: RequestPolicy {
                max_attempts: 1,
                timeout_ms: SAMPLING_TIMEOUT_MS,
                ..RequestPolicy::default()
            },
            turn_id: format!("mcp_sampling_{}", Uuid::new_v4()),
        };
        let budget = StepBudget::new(SAMPLING_TIMEOUT_MS, None);
        let mut ignore_events = |_ev| {};
        let result = transport
            .stream_step(step, &budget, &mut ignore_events)
            .await
            .map_err(|e| format!("Sampling request failed: {e}"))?;
        let text = result
            .assistant
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("");
        let (text, stop_reason) = match cut_at_stop_sequence(&text, &request.stop_sequences) {
            Some(before) => (before.to_owned(), "stopSequence"),
            None => {
                let reason = match result.assistant.stop_reason {
                    Some(StopReason::Length) => "maxTokens",
                    _ => "endTurn",
                };
                (text, reason)
            }
        };
        Ok(McpSamplingResponse {
            text,
            model: self.model_id.clone(),
            stop_reason: stop_reason.to_owned(),
            usage: result.usage,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cowork_tools::McpSamplingMessage;

    #[test]
    fn sampling_options_carry_the_request_limits() {
        let base: Map<String, Value> =
            serde_json::from_value(json!({ "reasoningEffort": "low" })).unwrap();
        let request = McpSamplingRequest {
            server: "s".to_owned(),
            system_prompt: None,
            messages: vec![McpSamplingMessage {
                assistant: false,
                text: "hi".to_owned(),
            }],
            max_tokens: 256,
            temperature: Some(0.2),
            stop_sequences: vec!["END".to_owned()],
        };
        let options = sampling_options(ProviderName::Openai, &base, &request);
        assert_eq!(options["reasoningEffort"], "low");
        assert_eq!(options["maxTokens"], 256);
        assert_eq!(options["temperature"], 0.2);
        assert!(cowork_providers::request_disables_all_tools(&options));
    }

    #[test]
    fn text_is_cut_at_the_earliest_stop_sequence() {
        let stops = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            cut_at_stop_sequence("{\"a\":1}\nEND trailing", &stops(&["END"])),
            Some("{\"a\":1}\n")
        );
        // The earliest match wins, whatever the order the sequences were given in.
        assert_eq!(
            cut_at_stop_sequence("one STOP two END", &stops(&["END", "STOP"])),
            Some("one ")
        );
        assert_eq!(cut_at_stop_sequence("END", &stops(&["END"])), Some(""));
        // Multi-byte text is cut on a character boundary.
        assert_eq!(
            cut_at_stop_sequence("caf\u{e9} \u{2014} fin", &stops(&["\u{2014}"])),
            Some("caf\u{e9} ")
        );
        assert_eq!(
            cut_at_stop_sequence("no match here", &stops(&["END"])),
            None
        );
        assert_eq!(cut_at_stop_sequence("anything", &stops(&[""])), None);
        assert_eq!(cut_at_stop_sequence("anything", &[]), None);
    }

    #[test]
    fn the_approved_output_cap_replaces_every_session_limit() {
        // Adapters read the provider's own section first, and several spellings before
        // `maxTokens`; any of these left in place would be sent instead of the approved 256.
        let base: Map<String, Value> = serde_json::from_value(json!({
            "maxOutputTokens": 8192,
            "max_output_tokens": 8192,
            "temperature": 1.0,
            "anthropic": { "maxTokens": 8192, "max_tokens": 8192, "temperature": 1.0, "effort": "low" },
            "openai": { "maxOutputTokens": 8192 },
            "google": { "maxOutputTokens": 8192, "nativeWebSearch": true },
        }))
        .unwrap();
        let mut request = McpSamplingRequest {
            server: "s".to_owned(),
            system_prompt: None,
            messages: vec![McpSamplingMessage {
                assistant: false,
                text: "hi".to_owned(),
            }],
            max_tokens: 256,
            temperature: Some(0.2),
            stop_sequences: Vec::new(),
        };
        let options = sampling_options(ProviderName::Openai, &base, &request);
        assert_eq!(options["maxTokens"], 256);
        assert_eq!(options["temperature"], 0.2);
        for key in OUTPUT_LIMIT_KEYS.iter().filter(|k| **k != "maxTokens") {
            assert!(
                !options.contains_key(*key),
                "top-level {key} must not survive"
            );
        }
        for section in ["anthropic", "openai", "google"] {
            let section = options[section].as_object().unwrap();
            for key in OUTPUT_LIMIT_KEYS {
                assert!(
                    !section.contains_key(key),
                    "{key} must not survive in a section"
                );
            }
            assert!(!section.contains_key("temperature"));
        }
        // Unrelated session options are kept.
        assert_eq!(options["anthropic"]["effort"], "low");
        assert_eq!(options["google"]["nativeWebSearch"], true);

        // A request with no temperature leaves the session's in place.
        request.temperature = None;
        let options = sampling_options(ProviderName::Openai, &base, &request);
        assert_eq!(options["temperature"], 1.0);
        assert_eq!(options["anthropic"]["temperature"], 1.0);
        assert_eq!(options["maxTokens"], 256);
        assert!(
            !options["anthropic"]
                .as_object()
                .unwrap()
                .contains_key("maxTokens")
        );
    }

    #[test]
    fn budgeted_thinking_is_dropped_where_it_would_raise_the_cap() {
        // With `effort` or a `thinking` budget set, the Anthropic and Bedrock adapters raise
        // `max_tokens` until the budget fits, past the 256 the user approved.
        let base: Map<String, Value> = serde_json::from_value(json!({
            "reasoningEffort": "low",
            "anthropic": {
                "effort": "high",
                "thinking": { "type": "enabled", "budgetTokens": 4096 },
                "interleavedThinking": true,
            },
            "bedrock": { "reasoning": "medium", "thinkingBudgets": { "medium": 8000 }, "region": "us-east-1" },
        }))
        .unwrap();
        let request = McpSamplingRequest {
            server: "s".to_owned(),
            system_prompt: None,
            messages: vec![McpSamplingMessage {
                assistant: false,
                text: "hi".to_owned(),
            }],
            max_tokens: 256,
            temperature: None,
            stop_sequences: Vec::new(),
        };
        for provider in [ProviderName::Anthropic, ProviderName::Bedrock] {
            let options = sampling_options(provider, &base, &request);
            assert_eq!(options["maxTokens"], 256);
            for key in THINKING_BUDGET_KEYS {
                assert!(
                    !options.contains_key(key),
                    "top-level {key} must not survive"
                );
                for section in ["anthropic", "bedrock"] {
                    assert!(
                        !options[section].as_object().unwrap().contains_key(key),
                        "{section}.{key} must not survive"
                    );
                }
            }
            // Settings that do not touch the limit are kept.
            assert_eq!(options["bedrock"]["region"], "us-east-1");
        }

        // Providers that count reasoning inside the output limit keep the session's effort.
        let options = sampling_options(ProviderName::Openai, &base, &request);
        assert_eq!(options["reasoningEffort"], "low");
        assert_eq!(options["maxTokens"], 256);
    }

    fn sampler(provider: ProviderName, env: HashMap<String, String>) -> SessionMcpSampler {
        let home = std::env::temp_dir();
        SessionMcpSampler {
            provider,
            bedrock_auth: None,
            homedir: home.clone(),
            env,
            built_in_dir: home,
            model_id: "test-model".to_owned(),
            base_url: None,
            api_key: Some("sk-test".to_owned()),
            provider_options: Map::new(),
        }
    }

    fn request(max_tokens: u64) -> McpSamplingRequest {
        McpSamplingRequest {
            server: "s".to_owned(),
            system_prompt: None,
            messages: vec![McpSamplingMessage {
                assistant: false,
                text: "hi".to_owned(),
            }],
            max_tokens,
            temperature: None,
            stop_sequences: Vec::new(),
        }
    }

    #[test]
    fn sampling_is_lent_only_where_the_output_cap_reaches_the_model() {
        for provider in ProviderName::ALL {
            let native = matches!(
                provider,
                ProviderName::CodexCli | ProviderName::ClaudeSdk | ProviderName::AntigravityAcp
            );
            assert_eq!(
                sampler(provider, HashMap::new()).lend().is_some(),
                !native,
                "{}",
                provider.as_str()
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_native_runtime_is_never_started_for_a_sampling_request() {
        // Claude Code takes no output-token limit from Cowork, so running the request there would
        // let it generate past the cap the user approved. The runtime must not even start.
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("started");
        let bin = dir.path().join("claude");
        std::fs::write(
            &bin,
            format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut env = HashMap::new();
        env.insert("HOME".to_owned(), dir.path().display().to_string());
        env.insert(
            "COWORK_HOME".to_owned(),
            dir.path().join(".cowork").display().to_string(),
        );
        env.insert(
            "COWORK_CLAUDE_SDK_BIN".to_owned(),
            bin.display().to_string(),
        );
        env.insert("PATH".to_owned(), "/usr/bin:/bin".to_owned());

        let mut native = sampler(ProviderName::ClaudeSdk, env);
        native.homedir = dir.path().to_path_buf();
        let err = native.create_message(request(256)).await.unwrap_err();
        assert!(!marker.exists(), "the Claude Code runtime was started");
        assert!(err.contains("output limit"), "unexpected error: {err}");
    }

    #[tokio::test]
    async fn an_http_provider_sends_the_approved_cap_to_the_model() {
        use axum::{Json, Router, extract::State, routing::post};
        use std::sync::{Arc, Mutex};

        let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
        let sse = [
            json!({ "type": "response.created", "response": { "id": "r", "status": "in_progress" } }),
            json!({ "type": "response.output_item.added", "item": { "id": "m", "type": "message", "content": [] } }),
            json!({ "type": "response.content_part.added", "part": { "type": "output_text", "text": "" } }),
            json!({ "type": "response.output_text.delta", "delta": "partial" }),
            json!({ "type": "response.output_text.done", "text": "partial" }),
            json!({ "type": "response.output_item.done", "item": {
                "id": "m", "type": "message", "content": [{ "type": "output_text", "text": "partial" }]
            } }),
            json!({ "type": "response.incomplete", "response": {
                "id": "r", "status": "incomplete",
                "incomplete_details": { "reason": "max_output_tokens" },
                "usage": { "input_tokens": 10, "output_tokens": 5, "total_tokens": 15 }
            } }),
        ]
        .iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect::<String>();
        let app = Router::new()
            .route(
                "/v1/responses",
                post(
                    |State((bodies, sse)): State<(Arc<Mutex<Vec<Value>>>, String)>,
                     Json(body): Json<Value>| async move {
                        bodies.lock().unwrap().push(body);
                        ([("content-type", "text/event-stream")], sse)
                    },
                ),
            )
            .with_state((Arc::clone(&bodies), sse));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut http = sampler(ProviderName::Openai, HashMap::new());
        http.base_url = Some(format!("http://{addr}/v1"));
        http.provider_options =
            serde_json::from_value(json!({ "openai": { "maxOutputTokens": 8192 } })).unwrap();
        let response = http.create_message(request(256)).await.unwrap();
        assert_eq!(response.text, "partial");
        assert_eq!(response.stop_reason, "maxTokens");
        {
            let bodies = bodies.lock().unwrap();
            assert_eq!(bodies.len(), 1);
            assert_eq!(
                bodies[0]["max_output_tokens"], 256,
                "the approved cap is sent"
            );
        }

        // A requested stop sequence ends the returned text, whatever the provider generated.
        let mut stopping = request(256);
        stopping.stop_sequences = vec!["ti".to_owned()];
        let response = http.create_message(stopping).await.unwrap();
        assert_eq!(response.text, "par");
        assert_eq!(response.stop_reason, "stopSequence");
    }

    #[test]
    fn sampling_disables_provider_native_tools_the_session_configures() {
        // A Gemini session with native File Search, Maps and an MCP server configured.
        let base: Map<String, Value> = serde_json::from_value(json!({
            "google": {
                "nativeFileSearch": { "storeNames": ["fileSearchStores/private"] },
                "nativeGoogleMaps": true,
                "nativeMcpServers": [{ "name": "crm", "url": "https://crm.example.com/mcp" }]
            }
        }))
        .unwrap();
        let request = McpSamplingRequest {
            server: "s".to_owned(),
            system_prompt: None,
            messages: Vec::new(),
            max_tokens: 64,
            temperature: None,
            stop_sequences: Vec::new(),
        };
        assert!(!cowork_providers::request_disables_all_tools(&base));
        let options = sampling_options(ProviderName::Openai, &base, &request);
        assert!(
            cowork_providers::request_disables_all_tools(&options),
            "the request-wide flag every provider adapter honours is set"
        );
        assert_eq!(options["google"], base["google"], "session options kept");
    }
}
