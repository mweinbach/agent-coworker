//! `cowork-providers` — Inference & Scripting Engines Layer.
//!
//! Module boundaries owned by this crate:
//! - **8 native wire transports** covering 16 providers:
//!   1. OpenAI Responses SSE (`openai`)
//!   2. Anthropic Messages SSE (`anthropic`)
//!   3. Google Gemini Interactions SSE (`google`)
//!   4. OpenAI Chat Completions SSE + declarative `ProviderQuirks` (`together`, `fireworks`,
//!      `firepass`, `nvidia`, `minimax`, `lmstudio`, `opencode-go`, `opencode-zen`, `baseten`)
//!   5. AWS Bedrock ConverseStream (`bedrock` via inlined EventStream framing + `aws-sigv4`/Bearer)
//!   6. Codex App-Server stdio JSON-RPC (`codex-cli` under isolated `~/.cowork/auth/codex-cli`)
//!   7. Claude Code SDK stream-json stdio (`claude-sdk` under isolated
//!      `~/.cowork/auth/claude-sdk`)
//!   8. Antigravity ACP stdio JSON-RPC (`antigravity-acp` under isolated
//!      `~/.cowork/auth/antigravity-acp`)
//! - **Dual-stack OAuth 2.1 PKCE**: Loopback `127.0.0.1` + `[::1]` ephemeral callback listeners,
//!   S256 PKCE verification, and token refresh.

pub mod anthropic_messages;
pub mod antigravity_acp;
pub mod bedrock;
#[cfg(test)]
#[path = "../tests/integration/blood_interop/shared.rs"]
mod blood_interop_shared;
pub mod catalog;
pub mod chat_completions;
pub mod claude_sdk;
pub mod codex_app_server;
pub mod connection;
pub(crate) mod credential_proxy;
pub mod endpoint_capabilities;
pub mod google_interactions;
pub mod google_reasoning;
pub(crate) mod harness_mcp_bridge;
pub mod managed_runtime;
pub mod models_dev_refresh;
mod native_login;
pub(crate) mod native_permission_coordinator;
pub mod oauth;
pub mod openai_responses;
pub mod sse;
pub mod transport;

use cowork_config::{ProviderName, ProviderWireProtocol};
use serde::{Deserialize, Serialize};

pub use anthropic_messages::AnthropicMessagesTransport;
pub use antigravity_acp::AntigravityAcpTransport;
pub use bedrock::BedrockConverseTransport;
pub use catalog::{
    CatalogBuildOptions, ProviderAuthMethod, ProviderAuthMethodField, ProviderCatalogEntry,
    ProviderCatalogModelEntry, ProviderCatalogPayload, ProviderCatalogReasoning,
    ProviderCatalogSnapshot, ProviderStatusEntry, build_provider_catalog, build_provider_statuses,
    default_provider_auth_methods, default_provider_auth_methods_for, mask_api_key,
    provider_display_label, read_provider_catalog_snapshot, resolve_provider_api_key,
    resolve_provider_auth_method, validate_structured_provider_config,
};
pub use chat_completions::{ChatCompletionsTransport, ProviderQuirks};
pub use claude_sdk::ClaudeSdkTransport;
pub use codex_app_server::CodexAppServerTransport;
pub use connection::{
    ResolvedProviderConnection, provider_base_url_env_key, provider_base_url_override,
    resolve_provider_base_url, resolve_provider_bedrock_auth, resolve_provider_connection,
    select_provider_transport,
};
pub use endpoint_capabilities::{
    COWORK_NATIVE_TOOL_CALLING_OPTION_KEY, EndpointCapabilitySource, EndpointToolCapabilities,
    NATIVE_EAGER_CORE_TOOLS, NativeProgrammaticToolCallingKind, NativeToolCallingPlan,
    NativeToolSearchKind, anthropic_model_supports_native_ptc,
    anthropic_model_supports_native_tool_features, anthropic_model_supports_native_tool_search,
    check_endpoint_capabilities, classify_static_endpoint_capabilities,
    clear_endpoint_capability_cache_for_tests, has_cached_endpoint_check,
    is_native_eager_core_tool, is_openrouter_host, is_programmatic_eligible_tool,
    openai_model_supports_native_tool_features, parse_endpoint_host, read_native_tool_calling_plan,
    record_rejected_native_capability, resolve_endpoint_tool_capabilities,
    strip_native_tool_calling_plan, write_native_tool_calling_plan,
};
pub use google_interactions::{
    GoogleInteractionsTransport, GoogleSignatureRepairOutcome, repair_google_tool_call_signatures,
    retain_google_native_mcp_servers, sanitize_google_replay_messages,
};
pub use google_reasoning::{
    GOOGLE_API_THINKING_LEVELS_OPTION_KEY, GOOGLE_API_THINKING_SUPPORTED_OPTION_KEY,
    GOOGLE_REASONING_CACHE_REL_PATH, GOOGLE_REASONING_SOURCE_OPTION_KEY, GOOGLE_THINKING_LEVELS,
    GoogleApiThinkingHint, GoogleReasoningProbeOutcome, GoogleReasoningSource,
    GoogleThinkingErrorKind, ResolvedGoogleReasoning, apply_google_reasoning_metadata,
    classify_google_thinking_error, clear_google_reasoning_cache_for_tests,
    default_google_thinking_level, effective_google_base_url_key,
    extract_google_api_model_thinking, google_api_hint_from_runtime_options,
    google_reasoning_for_model, google_thinking_levels_for_model,
    probe_google_model_reasoning_efforts, record_rejected_google_thinking_level,
    resolve_google_model_reasoning,
};
pub use managed_runtime::{ManagedRuntimeInstallStatus, ManagedRuntimeTarget};
pub use models_dev_refresh::{ModelsDevRefreshOutcome, refresh_models_dev_catalog};
pub use oauth::PkceOAuthManager;
pub use openai_responses::OpenAiResponsesTransport;
pub use sse::{BoxedSseStream, SseFrame, build_http_client, post_json_sse};
pub use transport::{
    COWORK_TOOLS_DISABLED_OPTION_KEY, ProviderStepRequest, ProviderStepResult, ProviderTransport,
    StreamEventCallback, ToolDefinition, candidate_continuation_splits, request_disables_all_tools,
    split_after_last_assistant,
};

/// Every registered provider identifier, in canonical order (`config/providers.json`, matching
/// `config/models/<provider>/`).
pub fn registered_provider_ids() -> impl Iterator<Item = &'static str> {
    cowork_config::provider_specs()
        .iter()
        .map(|spec| spec.id.as_str())
}

/// Default inference endpoint of `provider` (`inferenceBaseUrl` in `config/providers.json`), or
/// `""` for providers without an HTTP endpoint (Bedrock resolves per region, Codex is stdio).
pub fn default_inference_base_url(provider: ProviderName) -> &'static str {
    provider
        .spec()
        .inference_base_url
        .as_deref()
        .unwrap_or_default()
}

/// Native wire transport families implemented by `cowork-providers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderTransportKind {
    OpenAiResponsesSse,
    AnthropicMessagesSse,
    GeminiInteractionsSse,
    ChatCompletionsSse,
    BedrockConverseStream,
    CodexAppServerStdio,
    ClaudeSdkStdio,
    AntigravityAcpStdio,
}

impl From<ProviderWireProtocol> for ProviderTransportKind {
    fn from(protocol: ProviderWireProtocol) -> Self {
        match protocol {
            ProviderWireProtocol::OpenaiResponses => Self::OpenAiResponsesSse,
            ProviderWireProtocol::AnthropicMessages => Self::AnthropicMessagesSse,
            ProviderWireProtocol::GeminiInteractions => Self::GeminiInteractionsSse,
            ProviderWireProtocol::ChatCompletions => Self::ChatCompletionsSse,
            ProviderWireProtocol::BedrockConverse => Self::BedrockConverseStream,
            ProviderWireProtocol::CodexAppServer => Self::CodexAppServerStdio,
            ProviderWireProtocol::ClaudeSdk => Self::ClaudeSdkStdio,
            ProviderWireProtocol::AntigravityAcp => Self::AntigravityAcpStdio,
        }
    }
}

/// Maps a registered provider ID to its native wire transport family (`transport` in
/// `config/providers.json`).
pub fn transport_for_provider(provider_id: &str) -> Option<ProviderTransportKind> {
    ProviderName::parse(provider_id).map(|provider| provider.spec().transport.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_registered_provider_maps_to_a_native_transport() {
        assert_eq!(registered_provider_ids().count(), ProviderName::ALL.len());
        for provider_id in registered_provider_ids() {
            assert!(
                transport_for_provider(provider_id).is_some(),
                "missing transport mapping for {provider_id}"
            );
        }
        assert_eq!(transport_for_provider("unknown"), None);
        assert_eq!(
            transport_for_provider("fireworks"),
            Some(ProviderTransportKind::ChatCompletionsSse)
        );
        assert_eq!(
            transport_for_provider("codex-cli"),
            Some(ProviderTransportKind::CodexAppServerStdio)
        );
    }
}
