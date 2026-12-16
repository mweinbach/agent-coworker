use std::collections::HashMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
pub use cowork_inference::ToolDefinition;
use cowork_inference::{
    CanonicalMessage, MessageRole, ModelTurnUsage, ProviderContinuationState,
    ProviderTransportError, RequestPolicy, StepBudget, StreamEvent, TurnUsage,
};
use serde_json::{Map, Value};

/// Internal request-scoped `provider_options` flag stamped by the harness when a turn starts with
/// `tools: "none"`, ensuring transports that manage native tools (e.g. Codex app-server) also
/// disable them and compute a distinct continuation fingerprint.
pub const COWORK_TOOLS_DISABLED_OPTION_KEY: &str = "__coworkToolsDisabled";

pub fn request_disables_all_tools(provider_options: &Map<String, Value>) -> bool {
    provider_options
        .get(COWORK_TOOLS_DISABLED_OPTION_KEY)
        .and_then(Value::as_bool)
        == Some(true)
}

/// The directory a native agent runtime (Claude Code, Antigravity) runs a step in.
///
/// The server names the thread's own directory in `providerOptions.cwd` on every turn, and tool
/// approval resolves relative paths against that same directory. A runtime started anywhere else
/// would act on different files from the ones that were approved, so a named directory that is
/// missing is an error, never a reason to run in this process's directory. Only a request that
/// names no directory at all (a direct transport call outside a turn) runs in the process's.
pub fn native_runtime_cwd(
    provider_options: &Map<String, Value>,
) -> Result<PathBuf, ProviderTransportError> {
    match provider_options.get("cwd") {
        None | Some(Value::Null) => {
            Ok(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
        }
        Some(Value::String(cwd)) if Path::new(cwd).is_dir() => Ok(PathBuf::from(cwd)),
        Some(Value::String(cwd)) => Err(ProviderTransportError::protocol(format!(
            "Working directory `{cwd}` does not exist or is not a directory."
        ))),
        Some(other) => Err(ProviderTransportError::protocol(format!(
            "Working directory must be a path, got `{other}`."
        ))),
    }
}

/// Single model-step streaming request passed to a `ProviderTransport`.
#[derive(Debug, Clone)]
pub struct ProviderStepRequest {
    pub model_id: String,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub extra_headers: HashMap<String, String>,
    pub system_prompt: String,
    pub messages: Vec<CanonicalMessage>,
    pub tools: Vec<ToolDefinition>,
    pub authorized_tool_names: Option<Vec<String>>,
    pub provider_options: Map<String, Value>,
    pub continuation: Option<ProviderContinuationState>,
    pub policy: RequestPolicy,
    pub turn_id: String,
}

/// Completed model-step output returned by a `ProviderTransport`.
#[derive(Debug, Clone)]
pub struct ProviderStepResult {
    pub assistant: CanonicalMessage,
    /// Filtered assistant message for transcript persistence (e.g., omitting OpenAI `commentary`
    /// text blocks while keeping `final_answer`, encrypted reasoning, and tool calls).
    pub persisted_assistant: Option<CanonicalMessage>,
    pub usage: TurnUsage,
    /// Per-model split of `usage` when the step ran more than one model (for example native
    /// subagents on a different model). Empty when all of `usage` belongs to the request's
    /// `model_id`; otherwise the entries add up to `usage` and the request model's share is
    /// listed under the request's `model_id`.
    pub model_usages: Vec<ModelTurnUsage>,
    pub continuation: Option<ProviderContinuationState>,
    pub raw_events: Vec<Value>,
}

pub type StreamEventCallback<'a> = dyn FnMut(StreamEvent) + Send + 'a;

/// Common trait implemented by all native Rust provider wire transports.
#[async_trait]
pub trait ProviderTransport: Send + Sync {
    async fn stream_step(
        &self,
        request: ProviderStepRequest,
        budget: &StepBudget,
        on_event: &mut StreamEventCallback<'_>,
    ) -> Result<ProviderStepResult, ProviderTransportError>;

    /// Advertises native tool search and programmatic tool calling capabilities supported by this
    /// wire transport for `(base_url, model_id, strategy)`. Mock/queue transports and non-native
    /// transports inherit `EndpointToolCapabilities::none()`, ensuringCowork's Rust harness is used.
    fn native_tool_capabilities(
        &self,
        _base_url: Option<&str>,
        _model_id: &str,
        _strategy: cowork_config::ToolCallingStrategy,
    ) -> crate::endpoint_capabilities::EndpointToolCapabilities {
        crate::endpoint_capabilities::EndpointToolCapabilities::none()
    }
}

/// Splits `messages` into `(prefix_up_to_last_assistant_and_paired_tools, delta_after)` for
/// server-managed continuation transports (`previous_response_id` / `previous_interaction_id`).
pub fn split_after_last_assistant(
    messages: &[CanonicalMessage],
) -> (&[CanonicalMessage], &[CanonicalMessage]) {
    if let Some(last_assistant_idx) = messages
        .iter()
        .rposition(|m| m.role == MessageRole::Assistant)
    {
        let next_idx = last_assistant_idx + 1;
        if next_idx < messages.len() {
            return (&messages[..=last_assistant_idx], &messages[next_idx..]);
        }
    }
    (&[], messages)
}

/// Splits `messages` for continuation validation, trying first the prefix before trailing
/// non-assistant messages (`split_after_last_assistant`), before trailing user messages if tool
/// results were part of the stored prefix, or `(messages, &[])` when the trailing assistant
/// message requires an immediate server-side continuation step (e.g. `program_output` / `pause_turn`).
pub fn candidate_continuation_splits(
    messages: &[CanonicalMessage],
) -> Vec<(&[CanonicalMessage], &[CanonicalMessage])> {
    let mut candidates = Vec::new();
    let (prefix_a, delta_a) = split_after_last_assistant(messages);
    if !delta_a.is_empty() {
        candidates.push((prefix_a, delta_a));
    }
    // Also check if trailing messages end with User message(s) after a Tool message that was
    // already included in the stored prefix fingerprint.
    if let Some(last_non_user_idx) = messages.iter().rposition(|m| m.role != MessageRole::User) {
        let split_idx = last_non_user_idx + 1;
        if split_idx < messages.len() && split_idx != prefix_a.len() {
            candidates.push((&messages[..split_idx], &messages[split_idx..]));
        }
    }
    // Server-side continuation step (`program_output` without final message, or `pause_turn`):
    // the entire transcript up through the trailing Assistant message matches the stored prefix,
    // and the new delta input is empty (`input: []`).
    if let Some(last) = messages.last()
        && last.role == MessageRole::Assistant
        && last
            .provider_meta
            .extra
            .get("requiresContinuationStep")
            .and_then(Value::as_bool)
            == Some(true)
    {
        candidates.push((messages, &[][..]));
    }
    candidates
}

#[cfg(test)]
mod native_runtime_cwd_tests {
    use serde_json::json;

    use super::*;

    fn options(cwd: Value) -> Map<String, Value> {
        let mut options = Map::new();
        options.insert("cwd".to_owned(), cwd);
        options
    }

    #[test]
    fn a_named_directory_is_used_as_given() {
        let dir = tempfile::tempdir().unwrap();
        let named = options(json!(dir.path().to_string_lossy()));
        assert_eq!(native_runtime_cwd(&named).unwrap(), dir.path());
    }

    #[test]
    fn only_a_request_naming_no_directory_runs_in_the_process_directory() {
        let process_dir = std::env::current_dir().unwrap();
        assert_eq!(native_runtime_cwd(&Map::new()).unwrap(), process_dir);
        assert_eq!(
            native_runtime_cwd(&options(Value::Null)).unwrap(),
            process_dir
        );
    }

    #[test]
    fn a_named_directory_that_cannot_be_used_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-directory");
        std::fs::write(&file, b"").unwrap();
        for unusable in [
            json!(dir.path().join("removed").to_string_lossy()),
            json!(file.to_string_lossy()),
            json!(""),
            json!(7),
        ] {
            let err = native_runtime_cwd(&options(unusable.clone()))
                .expect_err("an unusable directory must not fall back to the process directory");
            assert!(
                err.message.contains("Working directory"),
                "{unusable}: {err:?}"
            );
        }
    }
}
