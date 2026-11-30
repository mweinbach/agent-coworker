//! MCP sampling (`sampling/createMessage`) on the session's own model: one tools-disabled
//! provider step per request, after the user approved it (see `cowork_tools::mcp_host`).

use std::collections::HashMap;
use std::path::PathBuf;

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

/// The session's provider options with the request's output cap, sampling temperature and stop
/// sequences, as top-level keys the provider adapters read, and every tool disabled: the request
/// carries no tools, and the flag also keeps out the provider-native ones the session's options
/// configure (Gemini File Search, Maps, native MCP servers, native web search).
fn sampling_options(base: &Map<String, Value>, request: &McpSamplingRequest) -> Map<String, Value> {
    let mut options = base.clone();
    options.insert(COWORK_TOOLS_DISABLED_OPTION_KEY.to_owned(), json!(true));
    options.insert("maxTokens".to_owned(), json!(request.max_tokens));
    if let Some(t) = request.temperature {
        options.insert("temperature".to_owned(), json!(t));
    }
    if !request.stop_sequences.is_empty() {
        options.insert("stopSequences".to_owned(), json!(request.stop_sequences));
    }
    options
}

#[async_trait]
impl McpSampler for SessionMcpSampler {
    async fn create_message(
        &self,
        request: McpSamplingRequest,
    ) -> Result<McpSamplingResponse, String> {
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
            provider_options: sampling_options(&self.provider_options, &request),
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
        let stop_reason = match result.assistant.stop_reason {
            Some(StopReason::Length) => "maxTokens",
            _ => "endTurn",
        };
        Ok(McpSamplingResponse {
            text,
            model: self.model_id.clone(),
            stop_reason: stop_reason.to_owned(),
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
        let options = sampling_options(&base, &request);
        assert_eq!(options["reasoningEffort"], "low");
        assert_eq!(options["maxTokens"], 256);
        assert_eq!(options["temperature"], 0.2);
        assert_eq!(options["stopSequences"], json!(["END"]));
        assert!(cowork_providers::request_disables_all_tools(&options));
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
        let options = sampling_options(&base, &request);
        assert!(
            cowork_providers::request_disables_all_tools(&options),
            "the request-wide flag every provider adapter honours is set"
        );
        assert_eq!(options["google"], base["google"], "session options kept");
    }
}
