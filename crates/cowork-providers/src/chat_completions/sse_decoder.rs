//! SSE chunk decoding for OpenAI-compatible Chat Completions streams.
//!
//! Intentionally omits `#[serde(deny_unknown_fields)]` on all wire structs so provider-specific
//! telemetry fields (such as LM Studio's `"stats"` and `"model_info"`) never cause parse failures.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;
use cowork_config::ProviderName;
use cowork_inference::{
    CanonicalMessage, ContentBlock, MessageRole, ProviderOpaqueMeta, ProviderTransportError,
    ReasoningStreamMode, StopReason, StreamEvent, TurnUsage, filter_persisted_assistant_history,
    parse_partial_json_object,
};
use serde::Deserialize;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::chat_completions::quirks::normalize_null_tool_arguments;
use crate::chat_completions::think_tags::{
    ThinkTagSplitState, flush_think_tag_split_state, split_think_tagged_text_chunk,
};
use crate::transport::{ProviderStepResult, ToolDefinition};

#[derive(Debug, Clone, Deserialize)]
pub struct ChatCompletionsChunk {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub choices: Vec<ChatChoiceDelta>,
    #[serde(default)]
    pub usage: Option<ChatUsageChunk>,
    #[serde(default)]
    pub error: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChatChoiceDelta {
    #[serde(default)]
    pub index: Option<usize>,
    #[serde(default)]
    pub delta: Option<ChatMessageDelta>,
    #[serde(default)]
    pub finish_reason: Option<String>,
    /// Some providers (e.g. Moonshot) report usage on the choice instead of the chunk.
    #[serde(default)]
    pub usage: Option<ChatUsageChunk>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChatMessageDelta {
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub reasoning_content: Option<String>,
    #[serde(default)]
    pub reasoning: Option<String>,
    #[serde(default)]
    pub reasoning_text: Option<String>,
    #[serde(default)]
    pub reasoning_details: Option<Vec<Value>>,
    #[serde(default)]
    pub tool_calls: Option<Vec<ChatToolCallDelta>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChatToolCallDelta {
    #[serde(default)]
    pub index: Option<usize>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub function: Option<ChatFunctionDelta>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChatFunctionDelta {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arguments: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChatUsageChunk {
    #[serde(default)]
    pub prompt_tokens: Option<u64>,
    #[serde(default)]
    pub completion_tokens: Option<u64>,
    #[serde(default)]
    pub total_tokens: Option<u64>,
    /// DeepSeek cache-hit count.
    #[serde(default)]
    pub prompt_cache_hit_tokens: Option<u64>,
    /// Kimi top-level cache-hit count.
    #[serde(default)]
    pub cached_tokens: Option<u64>,
    #[serde(default)]
    pub prompt_tokens_details: Option<PromptTokensDetails>,
    #[serde(default)]
    pub completion_tokens_details: Option<CompletionTokensDetails>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PromptTokensDetails {
    #[serde(default)]
    pub cached_tokens: Option<u64>,
    #[serde(default)]
    pub cache_write_tokens: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CompletionTokensDetails {
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
}

/// `ContentBlock::Thinking` provider-meta key recording which Chat Completions delta field
/// (`reasoning_content`, `reasoning` or `reasoning_text`) streamed the reasoning, so replay can
/// write it back under the same field (pi `thinkingSignature` parity).
pub const CHAT_COMPLETIONS_REASONING_FIELD_META_KEY: &str = "openaiCompletionsReasoningField";

/// Assistant `provider_meta.extra` key storing accumulated `reasoning_details[]` items
/// (OpenRouter / MiniMax interleaved / xAI encrypted thinking) for verbatim same-model replay.
pub const CHAT_COMPLETIONS_REASONING_DETAILS_META_KEY: &str = "openaiCompletionsReasoningDetails";

/// Delta fields that carry reasoning text, in pi's lookup order (first non-empty wins, so
/// providers that duplicate reasoning across fields, e.g. chutes.ai, are not double counted).
pub const CHAT_COMPLETIONS_REASONING_FIELDS: [&str; 3] =
    ["reasoning_content", "reasoning", "reasoning_text"];

/// Maps a terminal `finish_reason` to a stop reason, or the provider error message for reasons
/// pi `mapStopReason` treats as failures (`content_filter`, `network_error`, unknown values).
/// Together documents `eos` (end-of-sequence token) as a normal stop.
pub fn map_chat_completions_finish_reason(reason: &str) -> Result<StopReason, String> {
    match reason {
        "stop" | "end" | "eos" => Ok(StopReason::Stop),
        "length" => Ok(StopReason::Length),
        "function_call" | "tool_calls" => Ok(StopReason::ToolUse),
        other => Err(format!("Provider finish_reason: {other}")),
    }
}

#[derive(Debug, Default)]
struct ToolCallAcc {
    id: String,
    /// True once `id` holds a provider-sent id (not a synthesized fallback).
    has_provider_id: bool,
    name: String,
    raw_args: String,
    started: bool,
    stream_index: Option<usize>,
}

/// A text segment or tool call in stream order, so the final assistant content mirrors what the
/// provider actually emitted instead of collapsing all text ahead of every tool call.
#[derive(Debug, Clone, Copy)]
enum ChatBlockRef {
    Text(usize),
    Tool(usize),
}

pub struct ChatCompletionsStreamAccumulator {
    provider: ProviderName,
    model_id: String,
    turn_id: String,
    think_stream_id: String,
    thinking_segment_index: usize,
    split_inline_think: bool,
    think_state: ThinkTagSplitState,
    thinking_started: bool,
    thinking_closed: bool,
    thinking_text: String,
    current_thinking_text: String,
    thinking_field: Option<&'static str>,
    reasoning_details: Vec<Value>,
    /// Text segments, split whenever a tool call interrupts the text stream.
    text_segments: Vec<String>,
    /// Index of the currently open segment in `text_segments`.
    current_text: Option<usize>,
    /// Text/tool interleaving order for final content assembly.
    block_order: Vec<ChatBlockRef>,
    tool_calls: Vec<ToolCallAcc>,
    tool_calls_by_index: HashMap<usize, usize>,
    tool_calls_by_id: HashMap<String, usize>,
    finish_reason: Option<String>,
    usage: TurnUsage,
    response_id: Option<String>,
    tool_schemas: Arc<HashMap<String, Value>>,
    raw_events: Vec<Value>,
}

impl ChatCompletionsStreamAccumulator {
    pub fn new(
        provider: ProviderName,
        model_id: String,
        turn_id: String,
        split_inline_think: bool,
        tools: &[ToolDefinition],
    ) -> Self {
        let mut tool_schemas = HashMap::with_capacity(tools.len());
        for tool in tools {
            tool_schemas.insert(tool.name.clone(), tool.parameters.clone());
        }
        Self::with_tool_schemas(
            provider,
            model_id,
            turn_id,
            split_inline_think,
            Arc::new(tool_schemas),
        )
    }

    pub fn with_tool_schemas(
        provider: ProviderName,
        model_id: String,
        turn_id: String,
        split_inline_think: bool,
        tool_schemas: Arc<HashMap<String, Value>>,
    ) -> Self {
        let think_stream_id = format!("{turn_id}:think");
        Self {
            provider,
            model_id,
            turn_id,
            think_stream_id,
            thinking_segment_index: 0,
            split_inline_think,
            think_state: ThinkTagSplitState::default(),
            thinking_started: false,
            thinking_closed: false,
            thinking_text: String::new(),
            current_thinking_text: String::new(),
            thinking_field: None,
            reasoning_details: Vec::new(),
            text_segments: Vec::new(),
            current_text: None,
            block_order: Vec::new(),
            tool_calls: Vec::new(),
            tool_calls_by_index: HashMap::new(),
            tool_calls_by_id: HashMap::new(),
            finish_reason: None,
            usage: TurnUsage::default(),
            response_id: None,
            tool_schemas,
            raw_events: Vec::new(),
        }
    }

    fn emit_thinking_delta(&mut self, delta: &str, emit: &mut dyn FnMut(StreamEvent)) {
        if delta.is_empty() {
            return;
        }
        if !self.thinking_started || self.thinking_closed {
            self.close_text_if_open(emit);
            if self.thinking_closed {
                self.thinking_segment_index += 1;
                self.think_stream_id =
                    format!("{}:think:{}", self.turn_id, self.thinking_segment_index);
                self.current_thinking_text.clear();
            }
            self.thinking_started = true;
            self.thinking_closed = false;
            emit(StreamEvent::ThinkingStart {
                turn_id: self.turn_id.clone(),
                stream_id: self.think_stream_id.clone(),
                mode: ReasoningStreamMode::Reasoning,
            });
        }
        self.thinking_text.push_str(delta);
        self.current_thinking_text.push_str(delta);
        emit(StreamEvent::ThinkingDelta {
            turn_id: self.turn_id.clone(),
            stream_id: self.think_stream_id.clone(),
            mode: ReasoningStreamMode::Reasoning,
            delta: delta.to_string(),
        });
    }

    fn close_thinking_if_open(&mut self, emit: &mut dyn FnMut(StreamEvent)) {
        if self.thinking_started && !self.thinking_closed {
            self.thinking_closed = true;
            emit(StreamEvent::ThinkingEnd {
                turn_id: self.turn_id.clone(),
                stream_id: self.think_stream_id.clone(),
                mode: ReasoningStreamMode::Reasoning,
                text: std::mem::take(&mut self.current_thinking_text),
                signature: None,
                redacted: false,
            });
        }
    }

    fn emit_text_delta(&mut self, delta: &str, emit: &mut dyn FnMut(StreamEvent)) {
        if delta.is_empty() {
            return;
        }
        self.close_thinking_if_open(emit);
        let index = match self.current_text {
            Some(index) => index,
            None => {
                self.text_segments.push(String::new());
                let index = self.text_segments.len() - 1;
                self.current_text = Some(index);
                self.block_order.push(ChatBlockRef::Text(index));
                emit(StreamEvent::TextStart {
                    turn_id: self.turn_id.clone(),
                    block_index: index,
                    phase: None,
                });
                index
            }
        };
        self.text_segments[index].push_str(delta);
        emit(StreamEvent::TextDelta {
            turn_id: self.turn_id.clone(),
            block_index: index,
            delta: delta.to_string(),
            phase: None,
        });
    }

    fn close_text_if_open(&mut self, emit: &mut dyn FnMut(StreamEvent)) {
        if let Some(index) = self.current_text.take() {
            emit(StreamEvent::TextEnd {
                turn_id: self.turn_id.clone(),
                block_index: index,
                text: self.text_segments[index].clone(),
                phase: None,
                citations: Vec::new(),
                annotations: Vec::new(),
            });
        }
    }

    /// pi `parseChunkUsage` parity for the cache fields: cache reads come from
    /// `prompt_tokens_details.cached_tokens` (OpenAI/OpenRouter), then `prompt_cache_hit_tokens`
    /// (DeepSeek), then top-level `cached_tokens` (Kimi); cache writes come from
    /// `prompt_tokens_details.cache_write_tokens`. `prompt_tokens` stays the inclusive total.
    fn apply_usage(&mut self, u: ChatUsageChunk) {
        let prompt = u
            .prompt_tokens
            .filter(|&n| n > 0)
            .unwrap_or(self.usage.prompt_tokens);
        let completion = u
            .completion_tokens
            .filter(|&n| n > 0)
            .unwrap_or(self.usage.completion_tokens);
        let total = u.total_tokens.filter(|&n| n > 0).unwrap_or_else(|| {
            self.usage
                .total_tokens
                .max(prompt.saturating_add(completion))
        });
        self.usage.prompt_tokens = prompt;
        self.usage.completion_tokens = completion;
        self.usage.total_tokens = total;

        let merge_opt_u64 = |slot: &mut Option<u64>, incoming: Option<u64>| {
            if let Some(val) = incoming
                && (val > 0 || slot.is_none_or(|prev| prev == 0))
            {
                *slot = Some(val);
            }
        };
        let details = u.prompt_tokens_details.as_ref();
        let cached = details
            .and_then(|d| d.cached_tokens)
            .or(u.prompt_cache_hit_tokens)
            .or(u.cached_tokens);
        merge_opt_u64(&mut self.usage.cached_prompt_tokens, cached);
        merge_opt_u64(
            &mut self.usage.cache_write_prompt_tokens,
            details.and_then(|d| d.cache_write_tokens),
        );
        merge_opt_u64(
            &mut self.usage.reasoning_output_tokens,
            u.completion_tokens_details.and_then(|d| d.reasoning_tokens),
        );
    }

    /// Merges streamed `reasoning_details[]` entries (OpenRouter / MiniMax / xAI) so incremental
    /// `reasoning.text` and `reasoning.summary` chunks concatenate cleanly while opaque/encrypted
    /// entries are preserved verbatim.
    fn merge_reasoning_details(&mut self, details: Vec<Value>) {
        for detail in details {
            let Some(incoming) = detail.as_object() else {
                self.reasoning_details.push(detail);
                continue;
            };
            let kind = incoming.get("type").and_then(Value::as_str);
            let text_field = match kind {
                Some("reasoning.text") => Some("text"),
                Some("reasoning.summary") => Some("summary"),
                _ => None,
            };
            let incoming_index = incoming.get("index");
            let incoming_id = incoming.get("id");

            if let Some(field) = text_field {
                let target = if incoming_index.is_some() || incoming_id.is_some() {
                    self.reasoning_details.iter_mut().rev().find(|existing| {
                        existing.as_object().is_some_and(|obj| {
                            obj.get("type").and_then(Value::as_str) == kind
                                && obj.get("index") == incoming_index
                                && obj.get("id") == incoming_id
                        })
                    })
                } else {
                    self.reasoning_details.last_mut().filter(|existing| {
                        existing.as_object().is_some_and(|obj| {
                            obj.get("type").and_then(Value::as_str) == kind
                                && obj.get("index").is_none()
                                && obj.get("id").is_none()
                        })
                    })
                };

                if let Some(Value::Object(target_obj)) = target {
                    if let Some(delta_text) = incoming.get(field).and_then(Value::as_str) {
                        match target_obj.get_mut(field) {
                            Some(Value::String(existing_text)) => {
                                existing_text.push_str(delta_text)
                            }
                            _ => {
                                target_obj.insert(
                                    field.to_string(),
                                    Value::String(delta_text.to_string()),
                                );
                            }
                        }
                    }
                    for (k, v) in incoming {
                        if k != field && !v.is_null() {
                            target_obj.insert(k.clone(), v.clone());
                        }
                    }
                    continue;
                }
            } else if incoming_id.is_some_and(|v| !v.is_null()) {
                let duplicate = self.reasoning_details.iter().any(|existing| {
                    existing.as_object().is_some_and(|obj| {
                        obj.get("type").and_then(Value::as_str) == kind
                            && obj.get("index") == incoming_index
                            && obj.get("id") == incoming_id
                            && obj.get("data") == incoming.get("data")
                    })
                });
                if duplicate {
                    continue;
                }
            }

            self.reasoning_details.push(detail);
        }
    }

    /// pi `ensureToolCallBlock` parity: look the call up by stream `index` when present, else by
    /// `id`. When neither `index` nor `id` is sent, an argument continuation delta (no function
    /// name) appends to the last open tool-call slot instead of spawning an `unknown_tool` slot;
    /// a new tool call carrying a function name still allocates a distinct slot.
    fn ensure_tool_call_slot(
        &mut self,
        index: Option<usize>,
        id: Option<&str>,
        has_func_name: bool,
    ) -> usize {
        let mut slot = index.and_then(|i| self.tool_calls_by_index.get(&i).copied());
        if slot.is_none()
            && let Some(id) = id
        {
            slot = self.tool_calls_by_id.get(id).copied();
        }
        if slot.is_none()
            && index.is_none()
            && id.is_none()
            && !has_func_name
            && !self.tool_calls.is_empty()
        {
            slot = Some(self.tool_calls.len() - 1);
        }
        let slot = match slot {
            Some(slot) => slot,
            None => {
                self.tool_calls.push(ToolCallAcc {
                    stream_index: index,
                    ..ToolCallAcc::default()
                });
                let slot = self.tool_calls.len() - 1;
                if let Some(i) = index {
                    self.tool_calls_by_index.insert(i, slot);
                }
                slot
            }
        };
        if let Some(i) = index
            && self.tool_calls[slot].stream_index.is_none()
        {
            self.tool_calls[slot].stream_index = Some(i);
            self.tool_calls_by_index.insert(i, slot);
        }
        if let Some(id) = id {
            self.tool_calls_by_id.insert(id.to_string(), slot);
        }
        slot
    }

    pub fn push_data_frame(
        &mut self,
        data: &str,
        emit: &mut dyn FnMut(StreamEvent),
    ) -> Result<bool, ProviderTransportError> {
        let trimmed = data.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        if trimmed == "[DONE]" {
            return Ok(true);
        }

        let chunk: ChatCompletionsChunk = serde_json::from_str(trimmed).map_err(|err| {
            ProviderTransportError::protocol(format!(
                "Failed to decode Chat Completions SSE chunk: {err}"
            ))
        })?;

        if let Some(err_val) = chunk.error {
            let msg = err_val
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| err_val.as_str())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| err_val.to_string());
            // OpenAI-style `{"error":{"code":..,"type":..}}`: the code (else type) drives retry.
            let code = ["code", "type"].into_iter().find_map(|key| {
                err_val
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            });
            return Err(ProviderTransportError::stream_error(
                code,
                format!("Provider stream error: {msg}"),
            ));
        }

        if let Some(id) = chunk.id.filter(|s| !s.is_empty()) {
            self.response_id = Some(id);
        }

        // Some providers (e.g. Moonshot) report usage in `choices[0].usage` instead of the
        // standard chunk-level `usage`; pi consults it only when `chunk.usage` is absent.
        let usage = chunk
            .usage
            .or_else(|| chunk.choices.first().and_then(|c| c.usage.clone()));
        if let Some(u) = usage {
            self.apply_usage(u);
        }

        for choice in chunk.choices {
            if let Some(reason) = choice.finish_reason.filter(|r| !r.is_empty()) {
                self.finish_reason = Some(reason);
            }
            let Some(delta) = choice.delta else {
                continue;
            };

            let reasoning = [
                (
                    CHAT_COMPLETIONS_REASONING_FIELDS[0],
                    delta.reasoning_content,
                ),
                (CHAT_COMPLETIONS_REASONING_FIELDS[1], delta.reasoning),
                (CHAT_COMPLETIONS_REASONING_FIELDS[2], delta.reasoning_text),
            ]
            .into_iter()
            .find_map(|(field, value)| value.filter(|s| !s.is_empty()).map(|v| (field, v)));
            let has_scalar_reasoning = reasoning.is_some();
            if let Some((field, rc)) = reasoning {
                // pi `ensureThinkingBlock`: the first reasoning field seen labels the block.
                // opencode-go streams `reasoning` but requires `reasoning_content` on replay.
                if self.thinking_field.is_none() {
                    self.thinking_field = Some(
                        if self.provider == ProviderName::OpencodeGo && field == "reasoning" {
                            "reasoning_content"
                        } else {
                            field
                        },
                    );
                }
                self.emit_thinking_delta(&rc, emit);
            }

            if let Some(details) = delta.reasoning_details.filter(|d| !d.is_empty()) {
                if !has_scalar_reasoning {
                    for detail in &details {
                        let text = match detail.get("type").and_then(Value::as_str) {
                            Some("reasoning.text") => detail.get("text").and_then(Value::as_str),
                            Some("reasoning.summary") => {
                                detail.get("summary").and_then(Value::as_str)
                            }
                            _ => None,
                        };
                        if let Some(t) = text.filter(|s| !s.is_empty()) {
                            self.emit_thinking_delta(t, emit);
                        }
                    }
                }
                self.merge_reasoning_details(details);
            }

            if let Some(content) = delta.content.filter(|s| !s.is_empty()) {
                if self.split_inline_think {
                    let split = split_think_tagged_text_chunk(&mut self.think_state, &content);
                    if !split.thinking_text.is_empty() {
                        self.emit_thinking_delta(&split.thinking_text, emit);
                    }
                    if !split.visible_text.is_empty() {
                        self.emit_text_delta(&split.visible_text, emit);
                    }
                } else {
                    self.emit_text_delta(&content, emit);
                }
            }

            if let Some(tcs) = delta.tool_calls {
                for tc in tcs {
                    self.close_thinking_if_open(emit);
                    self.close_text_if_open(emit);

                    let provider_id = tc.id.filter(|s| !s.is_empty());
                    let has_func_name = tc
                        .function
                        .as_ref()
                        .and_then(|f| f.name.as_deref())
                        .is_some_and(|n| !n.is_empty());
                    let slot =
                        self.ensure_tool_call_slot(tc.index, provider_id.as_deref(), has_func_name);
                    if !self
                        .block_order
                        .iter()
                        .any(|b| matches!(b, ChatBlockRef::Tool(s) if *s == slot))
                    {
                        self.block_order.push(ChatBlockRef::Tool(slot));
                    }
                    let turn_id = &self.turn_id;
                    let entry = &mut self.tool_calls[slot];
                    if let Some(id) = provider_id
                        && !entry.has_provider_id
                        && !entry.started
                    {
                        entry.id = id;
                        entry.has_provider_id = true;
                    }
                    if entry.id.is_empty() {
                        entry.id = format!("call_{turn_id}_{slot}");
                    }
                    if let Some(func) = tc.function {
                        if let Some(name) = func.name.filter(|s| !s.is_empty())
                            && entry.name.is_empty()
                        {
                            entry.name = name;
                        }
                        if !entry.started && !entry.name.is_empty() {
                            entry.started = true;
                            emit(StreamEvent::ToolCallStart {
                                turn_id: self.turn_id.clone(),
                                key: entry.id.clone(),
                                name: entry.name.clone(),
                                initial_args: None,
                            });
                        }
                        if let Some(arg_delta) = func.arguments.filter(|s| !s.is_empty()) {
                            entry.raw_args.push_str(&arg_delta);
                            if entry.started {
                                emit(StreamEvent::ToolCallDelta {
                                    turn_id: self.turn_id.clone(),
                                    key: entry.id.clone(),
                                    name: entry.name.clone(),
                                    delta: arg_delta,
                                });
                            }
                        }
                    }
                }
            }
        }

        Ok(false)
    }

    /// Finalizes a stream that ended (via `data: [DONE]` or connection close).
    ///
    /// A choice-level `finish_reason` is the terminal completion signal (some OpenAI-compatible
    /// providers omit `[DONE]`, but all send `finish_reason`). A stream that closes without one
    /// was truncated, so it fails with the same retryable network error kind as the Anthropic and
    /// Google Interactions transports instead of surfacing partial text or partial tool calls as
    /// a normal completion. Tool calls whose accumulated arguments are not a complete JSON object
    /// are likewise rejected rather than repaired, so a truncated command is never executed.
    pub fn finalize(
        mut self,
        emit: &mut dyn FnMut(StreamEvent),
    ) -> Result<ProviderStepResult, ProviderTransportError> {
        let Some(finish_reason) = self.finish_reason.as_deref() else {
            return Err(ProviderTransportError::network(
                "Chat Completions stream ended without a finish_reason.",
            ));
        };
        // pi `mapStopReason` turns `content_filter`, `network_error` and unknown reasons into an
        // error stop, which TS `runTurn` raises as `Provider finish_reason: <reason>`. A protocol
        // error keeps TS retry classification: it is retried only when the message matches the
        // shared transient-failure pattern (TS `isTransientProviderError`), which none of the
        // documented reasons do (`network_error` has an underscore, the pattern needs a space).
        let mapped_stop_reason = map_chat_completions_finish_reason(finish_reason)
            .map_err(ProviderTransportError::protocol)?;
        // `finish_reason: "length"` means the output was cut off at the token limit, so any tool
        // call arguments that do not parse are truncated and must not be repaired into an
        // executable call. For a normal finish (`tool_calls` / `stop`) keep the TS-parity lenient
        // repair, since some OpenAI-compatible models emit slightly malformed but complete JSON.
        let truncated_by_length = self.finish_reason.as_deref() == Some("length");
        let mut parsed_tool_args: Vec<Map<String, Value>> = Vec::new();
        for tc in &self.tool_calls {
            let parsed = if tc.raw_args.trim().is_empty() {
                Map::new()
            } else {
                match serde_json::from_str::<Map<String, Value>>(&tc.raw_args) {
                    Ok(parsed) => parsed,
                    Err(_) if truncated_by_length => {
                        return Err(ProviderTransportError::network(
                            "Chat Completions stream ended with incomplete tool call arguments.",
                        ));
                    }
                    Err(_) => parse_partial_json_object(&tc.raw_args),
                }
            };
            parsed_tool_args.push(parsed);
        }

        if self.split_inline_think {
            let tail = flush_think_tag_split_state(&mut self.think_state);
            if !tail.thinking_text.is_empty() {
                self.emit_thinking_delta(&tail.thinking_text, emit);
            }
            if !tail.visible_text.is_empty() {
                self.emit_text_delta(&tail.visible_text, emit);
            }
        }

        self.close_thinking_if_open(emit);
        self.close_text_if_open(emit);

        let thinking_block = if self.thinking_text.is_empty() {
            None
        } else {
            let mut provider_meta = ProviderOpaqueMeta::default();
            if let Some(field) = self.thinking_field {
                provider_meta.extra.insert(
                    CHAT_COMPLETIONS_REASONING_FIELD_META_KEY.to_string(),
                    Value::String(field.to_string()),
                );
            }
            Some(ContentBlock::Thinking {
                text: self.thinking_text.clone(),
                summary: None,
                redacted: false,
                signature: None,
                provider_meta,
            })
        };
        let mut text_blocks: Vec<Option<ContentBlock>> = std::mem::take(&mut self.text_segments)
            .into_iter()
            .map(|text| {
                Some(ContentBlock::Text {
                    text,
                    phase: None,
                    citations: Vec::new(),
                    provider_meta: ProviderOpaqueMeta::default(),
                })
            })
            .collect();
        let mut tool_blocks: Vec<Option<ContentBlock>> = Vec::new();

        let has_tools = !self.tool_calls.is_empty();
        for (idx, (mut tc, parsed_args)) in self
            .tool_calls
            .into_iter()
            .zip(parsed_tool_args)
            .enumerate()
        {
            if tc.id.is_empty() {
                tc.id = format!("call_{}_{idx}", self.turn_id);
            }
            if tc.name.is_empty() {
                tc.name = "unknown_tool".to_string();
            }
            if !tc.started {
                emit(StreamEvent::ToolCallStart {
                    turn_id: self.turn_id.clone(),
                    key: tc.id.clone(),
                    name: tc.name.clone(),
                    initial_args: None,
                });
            }
            let cleaned_args = match self.tool_schemas.get(&tc.name) {
                Some(schema) => normalize_null_tool_arguments(&parsed_args, schema),
                None => parsed_args,
            };

            emit(StreamEvent::ToolCallEnd {
                turn_id: self.turn_id.clone(),
                key: tc.id.clone(),
                name: tc.name.clone(),
                arguments: Some(cleaned_args.clone()),
                retry_of: None,
                input_digest: None,
            });

            tool_blocks.push(Some(ContentBlock::ToolCall {
                id: tc.id,
                name: tc.name,
                arguments: cleaned_args,
                partial_json: if tc.raw_args.is_empty() {
                    None
                } else {
                    Some(tc.raw_args)
                },
                provider_meta: ProviderOpaqueMeta::default(),
            }));
        }

        // Rebuild content in the order the provider streamed it: text, tool, text, ...
        let mut content = Vec::new();
        if let Some(thinking) = thinking_block {
            content.push(thinking);
        }
        for block in std::mem::take(&mut self.block_order) {
            match block {
                ChatBlockRef::Text(index) => {
                    if let Some(block) = text_blocks.get_mut(index).and_then(Option::take) {
                        content.push(block);
                    }
                }
                ChatBlockRef::Tool(index) => {
                    if let Some(block) = tool_blocks.get_mut(index).and_then(Option::take) {
                        content.push(block);
                    }
                }
            }
        }
        // Safety net: anything assembled without an order entry keeps its relative position.
        content.extend(text_blocks.into_iter().flatten());
        content.extend(tool_blocks.into_iter().flatten());

        let stop_reason = if has_tools && mapped_stop_reason != StopReason::Length {
            StopReason::ToolUse
        } else {
            mapped_stop_reason
        };

        let mut provider_meta = ProviderOpaqueMeta {
            openai_response_id: self.response_id,
            ..Default::default()
        };
        if !self.reasoning_details.is_empty() {
            provider_meta.extra.insert(
                CHAT_COMPLETIONS_REASONING_DETAILS_META_KEY.to_string(),
                Value::Array(self.reasoning_details),
            );
        }

        let assistant = CanonicalMessage {
            id: format!("msg-{}", Uuid::new_v4()),
            role: MessageRole::Assistant,
            content,
            phase: None,
            provider: Some(self.provider.as_str().to_string()),
            api: Some("openai-completions".to_string()),
            model: Some(self.model_id),
            stop_reason: Some(stop_reason),
            provider_meta,
            created_at: Utc::now().to_rfc3339(),
        };
        let persisted_assistant = filter_persisted_assistant_history(&assistant);

        Ok(ProviderStepResult {
            assistant,
            persisted_assistant,
            usage: self.usage,
            continuation: None,
            raw_events: self.raw_events,
            model_usages: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finalize_preserves_length_stop_reason_when_tool_calls_present() {
        for (finish_reason, expected) in [
            ("length", StopReason::Length),
            ("tool_calls", StopReason::ToolUse),
            ("stop", StopReason::ToolUse),
        ] {
            let mut acc = ChatCompletionsStreamAccumulator::new(
                ProviderName::Openai,
                "gpt-5".to_owned(),
                "turn-1".to_owned(),
                false,
                &[],
            );
            let frame = format!(
                r#"{{"choices":[{{"index":0,"delta":{{"tool_calls":[{{"index":0,"id":"call_1","type":"function","function":{{"name":"read","arguments":"{{}}"}}}}]}},"finish_reason":"{finish_reason}"}}]}}"#
            );
            acc.push_data_frame(&frame, &mut |_| {}).unwrap();
            let result = acc.finalize(&mut |_| {}).unwrap();
            assert_eq!(result.assistant.stop_reason, Some(expected));
        }
    }
}
