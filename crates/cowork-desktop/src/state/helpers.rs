use super::*;

pub(super) fn merge_session_defaults_apply_params(
    dst: &mut SessionDefaultsApplyParams,
    next: SessionDefaultsApplyParams,
) {
    if next.cwd.is_some() {
        dst.cwd = next.cwd;
    }
    if next.thread_id.is_some() {
        dst.thread_id = next.thread_id;
    }
    if next.provider.is_some() && next.model.is_some() {
        dst.provider = next.provider;
        dst.model = next.model;
    }
    if next.enable_mcp.is_some() {
        dst.enable_mcp = next.enable_mcp;
    }
    if let Some(next_cfg) = next.config {
        let dst_cfg = dst.config.get_or_insert_with(Map::new);
        for (k, v) in next_cfg {
            match k.as_str() {
                "clearToolOutputOverflowChars" => {
                    dst_cfg.remove("toolOutputOverflowChars");
                }
                "toolOutputOverflowChars" => {
                    dst_cfg.remove("clearToolOutputOverflowChars");
                }
                "clearToolCalling" => {
                    dst_cfg.remove("toolCalling");
                }
                "toolCalling" => {
                    dst_cfg.remove("clearToolCalling");
                }
                "clearMemoryGenerationModel" => {
                    dst_cfg.remove("memoryGenerationModel");
                }
                "memoryGenerationModel" => {
                    dst_cfg.remove("clearMemoryGenerationModel");
                }
                "clearSkillImprovementModel" => {
                    dst_cfg.remove("skillImprovementModel");
                }
                "skillImprovementModel" => {
                    dst_cfg.remove("clearSkillImprovementModel");
                }
                "clearUserProfile" => {
                    dst_cfg.remove("userProfile");
                }
                "userProfile" => {
                    dst_cfg.remove("clearUserProfile");
                }
                "clearProviderOptions" => {
                    dst_cfg.remove("providerOptions");
                }
                "providerOptions" => {
                    dst_cfg.remove("clearProviderOptions");
                }
                _ => {}
            }
            dst_cfg.insert(k, v);
        }
    }
}

pub(crate) fn is_hidden_lmstudio_model_id(provider_id: &str, model_id: &str) -> bool {
    if !provider_id.eq_ignore_ascii_case("lmstudio") {
        return false;
    }
    let lower = model_id.to_ascii_lowercase();
    lower.contains("embed") || lower.contains("rerank") || lower.contains("whisper")
}

/// Whether the model picker and default-model fallback leave out `model_id`: the built-in
/// LM Studio heuristic, or an LM Studio model the user hid in Settings (`user_hidden`, the
/// saved `providerUiState.lmstudio.hiddenModels`, matched by exact id).
pub(crate) fn is_model_hidden_from_picker(
    provider_id: &str,
    model_id: &str,
    user_hidden: &[String],
) -> bool {
    is_hidden_lmstudio_model_id(provider_id, model_id)
        || (provider_id.eq_ignore_ascii_case("lmstudio")
            && user_hidden.iter().any(|hidden| hidden == model_id))
}

/// Removes `provider` and its `provider:model` refs from one workspace record: the default
/// pair, child-model routing refs, its `providerOptions` section and the `defaults` mirror the
/// settings views read. Returns whether anything changed.
pub(super) fn purge_workspace_provider_refs(
    ws: &mut WorkspaceRecord,
    provider: &str,
    ref_prefix: &str,
) -> bool {
    let mut changed = false;
    let names_provider = |value: &str| {
        let value = value.trim();
        value == provider || value.starts_with(ref_prefix)
    };
    let option_names_provider =
        |value: &Option<String>| value.as_deref().is_some_and(names_provider);

    if option_names_provider(&ws.default_provider) {
        ws.default_provider = None;
        ws.default_model = None;
        changed = true;
    }
    if option_names_provider(&ws.default_preferred_child_model_ref) {
        ws.default_preferred_child_model_ref = None;
        ws.default_preferred_child_model = None;
        changed = true;
    }
    let allowed_before = ws.default_allowed_child_model_refs.len();
    ws.default_allowed_child_model_refs
        .retain(|entry| !names_provider(entry));
    changed |= ws.default_allowed_child_model_refs.len() != allowed_before;

    if let Some(sections) = ws.provider_options.as_mut().and_then(Value::as_object_mut)
        && sections.remove(provider).is_some()
    {
        changed = true;
    }

    if let Some(defaults) = ws.defaults.as_object_mut() {
        for key in ["provider", "defaultProvider"] {
            if defaults
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(names_provider)
            {
                for drop_key in ["provider", "defaultProvider", "model", "defaultModel"] {
                    defaults.remove(drop_key);
                }
                changed = true;
                break;
            }
        }
        for key in ["preferredChildModelRef", "defaultPreferredChildModelRef"] {
            if defaults
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(names_provider)
            {
                for drop_key in [
                    "preferredChildModelRef",
                    "defaultPreferredChildModelRef",
                    "preferredChildModel",
                    "defaultPreferredChildModel",
                ] {
                    defaults.remove(drop_key);
                }
                changed = true;
                break;
            }
        }
        for key in ["allowedChildModelRefs", "defaultAllowedChildModelRefs"] {
            let Some(Value::Array(refs)) = defaults.get(key).cloned() else {
                continue;
            };
            let total = refs.len();
            let kept: Vec<Value> = refs
                .into_iter()
                .filter(|entry| !entry.as_str().is_some_and(names_provider))
                .collect();
            if kept.len() == total {
                continue;
            }
            if kept.is_empty() {
                defaults.remove(key);
            } else {
                defaults.insert(key.to_string(), Value::Array(kept));
            }
            changed = true;
        }
        for key in [
            "memoryGenerationModel",
            "defaultMemoryGenerationModel",
            "skillImprovementModel",
            "defaultSkillImprovementModel",
        ] {
            if defaults
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(names_provider)
            {
                defaults.remove(key);
                changed = true;
            }
        }
        if let Some(sections) = defaults
            .get_mut("providerOptions")
            .and_then(Value::as_object_mut)
            && sections.remove(provider).is_some()
        {
            changed = true;
        }
    }
    changed
}

pub(super) fn inject_cwd(params: &mut Value, cwd: Option<String>) {
    if let (Some(c), Some(obj)) = (cwd, params.as_object_mut()) {
        obj.entry("cwd".to_string()).or_insert(Value::String(c));
    }
}

/// Per-turn state for rebuilding streamed output from legacy TypeScript harness
/// `model_stream_chunk` transcript entries (mirrors retired `store.legacyTranscript.ts`).
#[derive(Default)]
pub(super) struct LegacyTranscriptStreamReplay {
    pub(super) turn_id: Option<String>,
    /// Ordered `(stream_id, item_id, accumulated_text)` for streamed assistant replies.
    assistant_streams: Vec<(String, String, String)>,
    /// Ordered `(stream_id, item_id, accumulated_text)` for streamed reasoning blocks.
    reasoning_streams: Vec<(String, String, String)>,
    tool_item_id_by_key: HashMap<String, String>,
    tool_input_by_key: HashMap<String, String>,
}

impl LegacyTranscriptStreamReplay {
    pub(super) fn reset(&mut self) {
        self.turn_id = None;
        self.assistant_streams.clear();
        self.reasoning_streams.clear();
        self.tool_item_id_by_key.clear();
        self.tool_input_by_key.clear();
    }

    fn normalize_whitespace(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    pub(super) fn assistant_message_already_streamed(&self, text: &str) -> bool {
        let normalized = Self::normalize_whitespace(text);
        if normalized.is_empty() {
            return true;
        }
        if self
            .assistant_streams
            .iter()
            .any(|(_, _, s)| Self::normalize_whitespace(s) == normalized)
        {
            return true;
        }
        let aggregate = Self::normalize_whitespace(
            &self
                .assistant_streams
                .iter()
                .map(|(_, _, s)| s.as_str())
                .collect::<String>(),
        );
        !aggregate.is_empty() && (aggregate == normalized || aggregate.starts_with(&normalized))
    }

    pub(super) fn reasoning_already_streamed(&self, text: &str) -> bool {
        let normalized = Self::normalize_whitespace(text);
        if normalized.is_empty() {
            return true;
        }
        if self
            .reasoning_streams
            .iter()
            .any(|(_, _, s)| Self::normalize_whitespace(s) == normalized)
        {
            return true;
        }
        let aggregate = Self::normalize_whitespace(
            &self
                .reasoning_streams
                .iter()
                .map(|(_, _, s)| s.as_str())
                .collect::<Vec<_>>()
                .join("\n\n"),
        );
        !aggregate.is_empty() && aggregate == normalized
    }

    pub(super) fn reasoning_insert_index(&self, feed: &[FeedItem]) -> usize {
        if let Some((_, item_id, _)) = self.assistant_streams.first()
            && let Some(pos) = feed.iter().position(|item| feed_item_id(item) == item_id)
        {
            return pos;
        }
        feed.len()
    }

    fn value_id(v: Option<&Value>) -> Option<String> {
        match v? {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    }

    fn loose_text(v: Option<&Value>) -> Option<String> {
        match v? {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        }
    }

    fn normalize_tool_input(input_text: &str, existing: Option<&Value>) -> Value {
        let mut base = existing
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        base.remove("input");
        if let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(input_text.trim()) {
            for (k, v) in parsed {
                base.insert(k, v);
            }
            return Value::Object(base);
        }
        base.insert("input".to_string(), Value::String(input_text.to_string()));
        Value::Object(base)
    }

    fn append_assistant_text(
        &mut self,
        feed: &mut Vec<FeedItem>,
        stream_id: String,
        delta: &str,
        ts_ms: i64,
        idx: usize,
    ) {
        if let Some((_, item_id, acc)) = self
            .assistant_streams
            .iter_mut()
            .find(|(sid, _, _)| *sid == stream_id)
        {
            acc.push_str(delta);
            if let Some(FeedItem::Message { content, .. }) =
                feed.iter_mut().find(|item| feed_item_id(item) == *item_id)
            {
                *content = acc.clone();
            }
            return;
        }
        let item_id = format!("legacy-chunk-msg-{idx}");
        self.assistant_streams
            .push((stream_id, item_id.clone(), delta.to_string()));
        feed.push(FeedItem::Message {
            id: item_id,
            role: FeedMessageRole::Assistant,
            content: delta.to_string(),
            client_message_id: None,
            attachments: Vec::new(),
            references: Vec::new(),
            citations: Vec::new(),
            streaming: false,
            timestamp_ms: ts_ms,
        });
    }

    fn append_reasoning_text(
        &mut self,
        feed: &mut Vec<FeedItem>,
        stream_id: String,
        mode: &str,
        delta: &str,
        ts_ms: i64,
        idx: usize,
    ) {
        if let Some((_, item_id, acc)) = self
            .reasoning_streams
            .iter_mut()
            .find(|(sid, _, _)| *sid == stream_id)
        {
            acc.push_str(delta);
            if let Some(FeedItem::Reasoning { content, .. }) =
                feed.iter_mut().find(|item| feed_item_id(item) == *item_id)
            {
                *content = acc.clone();
            }
            return;
        }
        let item_id = format!("legacy-chunk-reasoning-{idx}");
        self.reasoning_streams
            .push((stream_id, item_id.clone(), delta.to_string()));
        feed.push(FeedItem::Reasoning {
            id: item_id,
            content: delta.to_string(),
            mode: mode.to_string(),
            streaming: false,
            timestamp_ms: ts_ms,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn upsert_tool(
        &mut self,
        feed: &mut Vec<FeedItem>,
        key: &str,
        explicit_name: Option<&str>,
        status: ToolRunStatus,
        input: Option<Value>,
        output: Option<Value>,
        error: Option<String>,
        completed_at_ms: Option<i64>,
        ts_ms: i64,
        idx: usize,
    ) {
        if let Some(item_id) = self.tool_item_id_by_key.get(key)
            && let Some(FeedItem::Tool {
                tool_name,
                status: cur_status,
                input: cur_input,
                output: cur_output,
                error: cur_error,
                completed_at_ms: cur_completed,
                streaming,
                ..
            }) = feed.iter_mut().find(|item| feed_item_id(item) == item_id)
        {
            if let Some(name) = explicit_name.filter(|n| !n.is_empty()) {
                *tool_name = name.to_string();
            }
            if !cur_status.is_terminal() || status.is_terminal() {
                *cur_status = status;
            }
            if let Some(next_input) = input {
                *cur_input = next_input;
            }
            if output.is_some() {
                *cur_output = output;
            }
            if error.is_some() {
                *cur_error = error;
            }
            if completed_at_ms.is_some() {
                *cur_completed = completed_at_ms;
            }
            *streaming = false;
            return;
        }
        let item_id = format!("legacy-chunk-tool-{idx}");
        self.tool_item_id_by_key
            .insert(key.to_string(), item_id.clone());
        feed.push(FeedItem::Tool {
            id: item_id,
            tool_name: explicit_name
                .filter(|n| !n.is_empty())
                .unwrap_or("tool")
                .to_string(),
            title: None,
            call_id: Some(key.to_string()),
            status,
            input: input.unwrap_or_else(|| json!({})),
            output,
            error,
            diff: None,
            streaming: false,
            timestamp_ms: ts_ms,
            completed_at_ms,
            output_truncated: false,
        });
    }

    pub(super) fn apply_chunk(
        &mut self,
        feed: &mut Vec<FeedItem>,
        payload: &Value,
        ts_ms: i64,
        idx: usize,
    ) {
        let turn_id = payload
            .get("turnId")
            .and_then(Value::as_str)
            .map(str::to_string);
        if turn_id != self.turn_id {
            self.reset();
            self.turn_id = turn_id.clone();
        }
        let Some(part_type) = payload.get("partType").and_then(Value::as_str) else {
            return;
        };
        let empty_map = serde_json::Map::new();
        let part = payload
            .get("part")
            .and_then(Value::as_object)
            .unwrap_or(&empty_map);
        let index = payload.get("index").and_then(Value::as_u64).unwrap_or(0);
        let tool_key = Self::value_id(part.get("toolCallId"))
            .or_else(|| Self::value_id(part.get("id")))
            .unwrap_or_else(|| format!("tool:{}:{index}", turn_id.as_deref().unwrap_or("none")));
        let explicit_name = part
            .get("toolName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());

        match part_type {
            "text_delta" => {
                let Some(text) = part.get("text").and_then(Value::as_str) else {
                    return;
                };
                if text.is_empty() {
                    return;
                }
                let stream_id =
                    Self::value_id(part.get("id")).unwrap_or_else(|| format!("text:{index}"));
                if part.get("phase").and_then(Value::as_str) == Some("commentary") {
                    self.append_reasoning_text(
                        feed,
                        format!("commentary:{stream_id}"),
                        "summary",
                        text,
                        ts_ms,
                        idx,
                    );
                } else {
                    self.append_assistant_text(feed, stream_id, text, ts_ms, idx);
                }
            }
            "text_end" => {
                if part.get("phase").and_then(Value::as_str) == Some("commentary") {
                    return;
                }
                let Some(annotations) = part.get("annotations").and_then(Value::as_array) else {
                    return;
                };
                let parsed: Vec<CitationSource> = annotations
                    .iter()
                    .filter_map(|a| parse_citation_entry(a, false))
                    .collect();
                if parsed.is_empty() {
                    return;
                }
                let target_item_id = if let Some(sid) = Self::value_id(part.get("id")) {
                    self.assistant_streams
                        .iter()
                        .find(|(s, _, _)| *s == sid)
                        .map(|(_, id, _)| id.clone())
                } else {
                    let fallback_sid = format!("text:{index}");
                    self.assistant_streams
                        .iter()
                        .find(|(s, _, _)| *s == fallback_sid)
                        .or_else(|| self.assistant_streams.last())
                        .map(|(_, id, _)| id.clone())
                };
                if let Some(item_id) = target_item_id
                    && let Some(FeedItem::Message { citations, .. }) =
                        feed.iter_mut().find(|item| feed_item_id(item) == item_id)
                {
                    for c in parsed {
                        push_dedup_citation(citations, c);
                    }
                }
            }
            "reasoning_delta" => {
                let Some(text) = part.get("text").and_then(Value::as_str) else {
                    return;
                };
                if text.is_empty() {
                    return;
                }
                let mode = if part.get("mode").and_then(Value::as_str) == Some("summary") {
                    "summary"
                } else {
                    "reasoning"
                };
                let stream_id =
                    Self::value_id(part.get("id")).unwrap_or_else(|| format!("reasoning:{index}"));
                self.append_reasoning_text(feed, stream_id, mode, text, ts_ms, idx);
            }
            "tool_input_start" => {
                self.tool_input_by_key.remove(&tool_key);
                let args = part.get("input").or_else(|| part.get("args")).cloned();
                self.upsert_tool(
                    feed,
                    &tool_key,
                    explicit_name,
                    ToolRunStatus::Running,
                    args,
                    None,
                    None,
                    None,
                    ts_ms,
                    idx,
                );
            }
            "tool_input_delta" => {
                let Some(delta) = Self::loose_text(part.get("delta")) else {
                    return;
                };
                let next_input = {
                    let buf = self.tool_input_by_key.entry(tool_key.clone()).or_default();
                    buf.push_str(&delta);
                    buf.clone()
                };
                let existing_input = self
                    .tool_item_id_by_key
                    .get(&tool_key)
                    .and_then(|id| feed.iter().find(|item| feed_item_id(item) == id))
                    .and_then(|item| match item {
                        FeedItem::Tool { input, .. } => Some(input.clone()),
                        _ => None,
                    });
                let merged = Self::normalize_tool_input(&next_input, existing_input.as_ref());
                self.upsert_tool(
                    feed,
                    &tool_key,
                    explicit_name,
                    ToolRunStatus::Running,
                    Some(merged),
                    None,
                    None,
                    None,
                    ts_ms,
                    idx,
                );
            }
            "tool_input_end" => {
                let next_input = self
                    .tool_input_by_key
                    .get(&tool_key)
                    .cloned()
                    .unwrap_or_default();
                let exists = self.tool_item_id_by_key.contains_key(&tool_key);
                if !exists && next_input.is_empty() {
                    return;
                }
                let existing_input = self
                    .tool_item_id_by_key
                    .get(&tool_key)
                    .and_then(|id| feed.iter().find(|item| feed_item_id(item) == id))
                    .and_then(|item| match item {
                        FeedItem::Tool { input, .. } => Some(input.clone()),
                        _ => None,
                    });
                let merged = (!next_input.is_empty())
                    .then(|| Self::normalize_tool_input(&next_input, existing_input.as_ref()));
                self.upsert_tool(
                    feed,
                    &tool_key,
                    explicit_name,
                    ToolRunStatus::Running,
                    merged,
                    None,
                    None,
                    None,
                    ts_ms,
                    idx,
                );
            }
            "tool_call" => {
                let args = part.get("input").or_else(|| part.get("args")).cloned();
                self.upsert_tool(
                    feed,
                    &tool_key,
                    explicit_name,
                    ToolRunStatus::Running,
                    args,
                    None,
                    None,
                    None,
                    ts_ms,
                    idx,
                );
            }
            "tool_result" => {
                let output = part.get("output").cloned();
                self.upsert_tool(
                    feed,
                    &tool_key,
                    explicit_name,
                    ToolRunStatus::Completed,
                    None,
                    output,
                    None,
                    Some(ts_ms),
                    ts_ms,
                    idx,
                );
            }
            "tool_error" => {
                let err_val = part.get("error").cloned().unwrap_or(Value::Null);
                let err_text = err_val
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| err_val.to_string());
                self.upsert_tool(
                    feed,
                    &tool_key,
                    explicit_name,
                    ToolRunStatus::Failed,
                    None,
                    Some(json!({ "error": err_val })),
                    Some(err_text),
                    Some(ts_ms),
                    ts_ms,
                    idx,
                );
            }
            "tool_output_denied" => {
                let reason = part.get("reason").cloned();
                let output = reason.as_ref().map(|r| json!({ "reason": r }));
                let err_text = reason.and_then(|r| r.as_str().map(str::to_string));
                self.upsert_tool(
                    feed,
                    &tool_key,
                    explicit_name,
                    ToolRunStatus::Declined,
                    None,
                    output,
                    err_text,
                    Some(ts_ms),
                    ts_ms,
                    idx,
                );
            }
            _ => {}
        }
    }
}

pub(super) fn parse_recognized_slash_command(
    text: &str,
    commands: Option<&[CommandInfo]>,
) -> Option<(String, String)> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix('/')?;
    let (raw_name, raw_args) = match rest.find(char::is_whitespace) {
        Some(idx) => (&rest[..idx], rest[idx..].trim()),
        None => (rest, ""),
    };
    if raw_name.is_empty() || raw_name.contains('/') || raw_name.contains('\\') {
        return None;
    }
    if let Some(catalog) = commands {
        if let Some(exact) = catalog.iter().find(|cmd| cmd.name == raw_name) {
            return Some((exact.name.clone(), raw_args.to_string()));
        }
        if let Some(ci) = catalog
            .iter()
            .find(|cmd| cmd.name.eq_ignore_ascii_case(raw_name))
        {
            return Some((ci.name.clone(), raw_args.to_string()));
        }
    }
    for builtin in ["task", "init", "review"] {
        if raw_name.eq_ignore_ascii_case(builtin) {
            return Some((builtin.to_string(), raw_args.to_string()));
        }
    }
    None
}

pub(super) fn build_turn_input(text: &str, attachments: &[TurnAttachmentInputPart]) -> TurnInput {
    if attachments.is_empty() {
        return TurnInput::Text(text.to_string());
    }
    let mut parts = Vec::new();
    if !text.trim().is_empty() {
        parts.push(json!({ "type": "text", "text": text }));
    }
    for att in attachments {
        if let Ok(v) = serde_json::to_value(att) {
            parts.push(v);
        }
    }
    TurnInput::Parts(parts)
}

pub(super) fn derive_thread_title(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "New Chat".to_string();
    }
    let first_line = trimmed.lines().next().unwrap_or(trimmed).trim();
    let mut out: String = first_line.chars().take(60).collect();
    if first_line.chars().count() > 60 {
        out.push_str("...");
    }
    out
}

pub(crate) fn feed_item_id(item: &FeedItem) -> &str {
    match item {
        FeedItem::Message { id, .. }
        | FeedItem::Reasoning { id, .. }
        | FeedItem::Tool { id, .. }
        | FeedItem::Todos { id, .. }
        | FeedItem::Log { id, .. }
        | FeedItem::Error { id, .. }
        | FeedItem::System { id, .. } => id.as_str(),
    }
}

pub(super) fn extract_item_text(item: &Value) -> String {
    if let Some(s) = item.get("text").and_then(Value::as_str) {
        return s.to_string();
    }
    if let Some(arr) = item.get("content").and_then(Value::as_array) {
        let mut out = String::new();
        for part in arr {
            if let Some(t) = part
                .get("text")
                .and_then(Value::as_str)
                .or_else(|| part.as_str())
            {
                out.push_str(t);
            }
        }
        return out;
    }
    if let Some(arr) = item.get("summary").and_then(Value::as_array) {
        let mut out = String::new();
        for part in arr {
            if let Some(t) = part
                .get("text")
                .and_then(Value::as_str)
                .or_else(|| part.as_str())
            {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(t);
            }
        }
        return out;
    }
    String::new()
}

fn parse_tool_status(raw: Option<&str>) -> Option<ToolRunStatus> {
    match raw? {
        "pending" | "approval-requested" => Some(ToolRunStatus::Pending),
        "running" | "inProgress" | "in_progress" | "input-streaming" | "input-available" => {
            Some(ToolRunStatus::Running)
        }
        "completed" | "output-available" => Some(ToolRunStatus::Completed),
        "failed" | "error" | "output-error" => Some(ToolRunStatus::Failed),
        "declined" | "output-denied" => Some(ToolRunStatus::Declined),
        _ => None,
    }
}

pub(super) fn parse_tool_status_from_item(item: &Value) -> Option<ToolRunStatus> {
    parse_tool_status(
        item.get("state")
            .or_else(|| item.get("status"))
            .and_then(Value::as_str),
    )
}

pub(super) fn extract_tool_input(item: &Value) -> Option<Value> {
    item.get("args")
        .or_else(|| item.get("arguments"))
        .or_else(|| item.get("input"))
        .filter(|v| !v.is_null())
        .cloned()
}

pub(super) fn merge_tool_input(current: &mut Value, next: Option<Value>) {
    let Some(next_input) = next else {
        return;
    };
    let preserve_populated = current
        .as_object()
        .is_some_and(|existing| !existing.is_empty())
        && next_input
            .as_object()
            .is_some_and(|incoming| incoming.is_empty());
    if !preserve_populated {
        *current = next_input;
    }
}

pub(super) fn parse_usage_summary(val: &Value) -> UsageSummary {
    let mut by_model = HashMap::new();
    if let Some(arr) = val.get("byModel").and_then(Value::as_array) {
        for item in arr {
            let provider = item
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let model = item
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if model.is_empty() && provider.is_empty() {
                continue;
            }
            let key = if provider.is_empty() {
                model.clone()
            } else {
                format!("{provider}:{model}")
            };
            let mut breakdown = ModelUsageBreakdown {
                provider,
                model,
                turns: item.get("turns").and_then(Value::as_u64).unwrap_or(0) as usize,
                input_tokens: item
                    .get("totalPromptTokens")
                    .or_else(|| item.get("promptTokens"))
                    .or_else(|| item.get("inputTokens"))
                    .or_else(|| item.get("input_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                output_tokens: item
                    .get("totalCompletionTokens")
                    .or_else(|| item.get("completionTokens"))
                    .or_else(|| item.get("outputTokens"))
                    .or_else(|| item.get("output_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                cached_tokens: item
                    .get("totalCachedPromptTokens")
                    .or_else(|| item.get("cachedPromptTokens"))
                    .or_else(|| item.get("cachedTokens"))
                    .or_else(|| item.get("cached_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                estimated_cost_usd: None,
            };
            breakdown.estimated_cost_usd = parse_estimated_cost_usd(
                item,
                breakdown.input_tokens > 0 || breakdown.output_tokens > 0,
            );
            by_model.insert(key, breakdown);
        }
    } else if let Some(obj) = val.get("byModel").and_then(Value::as_object) {
        for (k, item) in obj {
            if let Ok(parsed) = serde_json::from_value::<ModelUsageBreakdown>(item.clone()) {
                by_model.insert(k.clone(), parsed);
            }
        }
    }

    let mut summary = UsageSummary {
        input_tokens: val
            .get("totalPromptTokens")
            .or_else(|| val.get("promptTokens"))
            .or_else(|| val.get("inputTokens"))
            .or_else(|| val.get("input_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output_tokens: val
            .get("totalCompletionTokens")
            .or_else(|| val.get("completionTokens"))
            .or_else(|| val.get("outputTokens"))
            .or_else(|| val.get("output_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cached_tokens: val
            .get("totalCachedPromptTokens")
            .or_else(|| val.get("cachedPromptTokens"))
            .or_else(|| val.get("cachedTokens"))
            .or_else(|| val.get("cached_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        estimated_cost_usd: None,
        by_model,
    };
    summary.estimated_cost_usd =
        parse_estimated_cost_usd(val, summary.input_tokens > 0 || summary.output_tokens > 0);
    summary
}

/// Reads a usage payload's USD estimate. The server sends `null` (with
/// `costTrackingAvailable: false`) or omits the field when it cannot price the usage; that
/// stays `None` so the UI shows the cost as unavailable instead of `$0.00`. Usage with no
/// tokens at all has nothing to price and reads as zero.
fn parse_estimated_cost_usd(val: &Value, has_tokens: bool) -> Option<f64> {
    let estimate = val
        .get("estimatedTotalCostUsd")
        .or_else(|| val.get("estimatedCostUsd"))
        .or_else(|| val.get("costUsd"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());
    let tracking_unavailable =
        val.get("costTrackingAvailable").and_then(Value::as_bool) == Some(false);
    match estimate {
        Some(v) if !tracking_unavailable => Some(v),
        _ if !has_tokens => Some(0.0),
        _ => None,
    }
}

pub(super) fn parse_task_summary(
    val: &Value,
    fallback_workspace_id: &str,
) -> Option<TaskSummaryView> {
    if let Ok(mut parsed) = serde_json::from_value::<TaskSummaryView>(val.clone()) {
        if parsed.workspace_id.is_empty() {
            parsed.workspace_id = fallback_workspace_id.to_string();
        }
        parsed.source_session_id = parsed
            .source_session_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        return Some(parsed);
    }
    let id = val
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let workspace_id = val
        .get("workspaceId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_workspace_id)
        .to_string();
    Some(TaskSummaryView {
        id,
        workspace_id,
        source_session_id: val
            .get("sourceSessionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        title: val
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        status: val
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        schedule: val
            .get("schedule")
            .and_then(Value::as_str)
            .map(str::to_string),
        last_run_at: val.get("lastRunAt").and_then(Value::as_i64),
        revision: val.get("revision").and_then(Value::as_i64).unwrap_or(0),
        objective: val
            .get("objective")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        pending_question_count: val
            .get("pendingQuestionCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        blocking_question_count: val
            .get("blockingQuestionCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        active_blocker_count: val
            .get("activeBlockerCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        completed_work_item_count: val
            .get("completedWorkItemCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        total_work_item_count: val
            .get("totalWorkItemCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        updated_at: val
            .get("updatedAt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

pub(super) fn reconcile_artifact_detail_into_list(
    artifacts: &mut [TaskArtifactView],
    artifact_id: &str,
    detail: &Value,
) {
    let Some(art) = artifacts.iter_mut().find(|art| art.id == artifact_id) else {
        return;
    };
    if let Some(latest_val) = detail.get("latestVersionId") {
        art.latest_version_id = latest_val
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    if let Some(accepted_val) = detail.get("acceptedVersionId") {
        art.accepted_version_id = accepted_val
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
}

fn parse_task_artifact(val: &Value) -> Option<TaskArtifactView> {
    if let Ok(mut parsed) = serde_json::from_value::<TaskArtifactView>(val.clone()) {
        if parsed.title.is_empty() {
            parsed.title = parsed.name.clone();
        }
        return Some(parsed);
    }
    let id = val
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let title = val
        .get("title")
        .or_else(|| val.get("name"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let path = val
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let name = val
        .get("name")
        .or_else(|| val.get("title"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(&path).to_string());
    Some(TaskArtifactView {
        id,
        name,
        path,
        mime_type: val
            .get("mimeType")
            .or_else(|| val.get("mediaType"))
            .and_then(Value::as_str)
            .map(str::to_string),
        title,
        kind: val
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        work_item_id: val
            .get("workItemId")
            .and_then(Value::as_str)
            .map(str::to_string),
        thread_id: val
            .get("threadId")
            .and_then(Value::as_str)
            .map(str::to_string),
        latest_version_id: val
            .get("latestVersionId")
            .and_then(Value::as_str)
            .map(str::to_string),
        accepted_version_id: val
            .get("acceptedVersionId")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

pub(super) fn parse_task_record(
    val: &Value,
    fallback_workspace_id: &str,
) -> Option<TaskRecordView> {
    if val.get("summary").is_some_and(Value::is_object)
        && let Ok(parsed) = serde_json::from_value::<TaskRecordView>(val.clone())
    {
        return Some(parsed);
    }
    let summary = parse_task_summary(val, fallback_workspace_id)?;
    let prompt = val
        .get("prompt")
        .or_else(|| val.get("objective"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let artifacts = val
        .get("artifacts")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_task_artifact).collect())
        .unwrap_or_default();
    let runs = val
        .get("runs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| serde_json::from_value::<WorkflowRunView>(v.clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    let activity = val
        .get("activity")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Some(TaskRecordView {
        summary,
        prompt,
        questions: val.get("questions").cloned().unwrap_or(Value::Null),
        artifacts,
        runs,
        active_artifact_detail: val.get("activeArtifactDetail").cloned(),
        artifact_details_by_id: HashMap::new(),
        artifact_previews_by_version_id: HashMap::new(),
        selected_artifact_version_id: None,
        blockers: val.get("blockers").cloned().unwrap_or(Value::Null),
        work_items: val.get("workItems").cloned().unwrap_or(Value::Null),
        threads: val
            .get("threads")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|thread| serde_json::from_value(thread.clone()).ok())
            .collect(),
        requirements: val.get("requirements").cloned().unwrap_or(Value::Null),
        activity,
    })
}

pub(super) fn upsert_workflow_run_progress(
    runs: &mut Vec<WorkflowRunView>,
    evt: &Value,
    now_ms: i64,
    workspace_id: Option<&str>,
    session_id: Option<&str>,
) {
    let progress = evt.get("progress").filter(|v| v.is_object()).unwrap_or(evt);
    let Some(run_id) = progress
        .get("runId")
        .or_else(|| progress.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let wf_name = progress
        .get("name")
        .or_else(|| progress.get("workflowName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let outcome = progress
        .get("outcome")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let status = outcome
        .or_else(|| {
            progress
                .get("status")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("running")
        .to_string();
    let is_terminal = outcome.is_some()
        || matches!(
            status.as_str(),
            "completed" | "failed" | "cancelled" | "aborted" | "error" | "stopped"
        );
    let summary = progress
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            progress
                .get("error")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .or_else(|| {
            let phase = progress
                .get("currentPhase")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let agents_summary = progress
                .get("agents")
                .and_then(Value::as_array)
                .filter(|arr| !arr.is_empty())
                .map(|arr| {
                    let done = arr
                        .iter()
                        .filter(|a| {
                            a.get("state").and_then(Value::as_str).is_some_and(|st| {
                                matches!(st, "completed" | "cached" | "failed" | "error")
                            })
                        })
                        .count();
                    format!("{done}/{} agents", arr.len())
                });
            match (phase, agents_summary) {
                (Some(p), Some(a)) => Some(format!("Phase: {p} · {a}")),
                (Some(p), None) => Some(format!("Phase: {p}")),
                (None, Some(a)) => Some(a),
                (None, None) => progress
                    .get("logs")
                    .and_then(Value::as_array)
                    .and_then(|logs| logs.iter().rev().find_map(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
            }
        });

    let effective_sid = session_id.or_else(|| {
        evt.get("sessionId")
            .or_else(|| evt.get("threadId"))
            .or_else(|| progress.get("sessionId"))
            .or_else(|| progress.get("threadId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    });

    if let Some(existing) = runs.iter_mut().find(|w| {
        w.id == run_id
            && (effective_sid.is_none()
                || w.session_id.is_none()
                || w.session_id.as_deref() == effective_sid)
    }) {
        if let Some(name) = wf_name
            && (existing.workflow_name.is_empty() || existing.workflow_name == "workflow")
        {
            existing.workflow_name = name.to_string();
        }
        existing.status = status;
        if is_terminal && existing.finished_at.is_none() {
            existing.finished_at = Some(now_ms);
        }
        if summary.is_some() {
            existing.summary = summary;
        }
        if existing.workspace_id.is_none() {
            existing.workspace_id = workspace_id.map(str::to_string);
        }
        if existing.session_id.is_none() {
            existing.session_id = effective_sid.map(str::to_string);
        }
    } else {
        runs.push(WorkflowRunView {
            id: run_id.to_string(),
            workflow_name: wf_name.unwrap_or("workflow").to_string(),
            status,
            started_at: now_ms,
            finished_at: is_terminal.then_some(now_ms),
            summary,
            workspace_id: workspace_id.map(str::to_string),
            session_id: effective_sid.map(str::to_string),
        });
    }
}

pub(super) fn build_agent_profile_upsert_payload(input: &AgentProfileUpsertInputWire) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("version".to_string(), json!(1));
    map.insert(
        "scope".to_string(),
        Value::String(if input.scope == "global" {
            "global".to_string()
        } else {
            "workspace".to_string()
        }),
    );
    map.insert("id".to_string(), Value::String(input.id.clone()));
    map.insert(
        "displayName".to_string(),
        Value::String(input.display_name.clone()),
    );
    map.insert(
        "description".to_string(),
        Value::String(input.description.clone()),
    );
    map.insert("enabled".to_string(), Value::Bool(input.enabled));
    map.insert(
        "baseRole".to_string(),
        Value::String(
            if matches!(
                input.base_role.as_str(),
                "default" | "explorer" | "research" | "worker" | "reviewer"
            ) {
                input.base_role.clone()
            } else {
                "default".to_string()
            },
        ),
    );
    map.insert("prompt".to_string(), Value::String(input.prompt.clone()));
    map.insert(
        "allowedBuiltInTools".to_string(),
        json!(input.allowed_built_in_tools),
    );
    map.insert(
        "allowedMcpServers".to_string(),
        json!(input.allowed_mcp_servers),
    );
    map.insert("skillNames".to_string(), json!(input.skill_names));
    if let Some(model) = input.model.as_deref().filter(|s| !s.trim().is_empty()) {
        map.insert("model".to_string(), Value::String(model.to_string()));
    }
    if let Some(effort) = input
        .reasoning_effort
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        map.insert(
            "reasoningEffort".to_string(),
            Value::String(effort.to_string()),
        );
    }
    if let Some(task_type) = input
        .default_task_type
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        map.insert(
            "defaultTaskType".to_string(),
            Value::String(task_type.to_string()),
        );
    }
    if let Some(ctx_mode) = input
        .default_context_mode
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        map.insert(
            "defaultContextMode".to_string(),
            Value::String(ctx_mode.to_string()),
        );
    }
    Value::Object(map)
}

pub(super) fn parse_scoped_memory_entry(v: &Value) -> Option<ScopedMemoryEntry> {
    let id = v
        .get("id")
        .or_else(|| v.get("key"))
        .and_then(Value::as_str)?
        .to_string();
    let scope = v
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("workspace")
        .to_string();
    let content = v
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let created_at = v
        .get("createdAt")
        .and_then(Value::as_str)
        .map(str::to_string);
    let updated_at = v
        .get("updatedAt")
        .and_then(Value::as_str)
        .map(str::to_string);
    let updated_at_ms = v.get("updatedAt").and_then(|val| {
        val.as_i64().or_else(|| {
            val.as_str().and_then(|s| {
                chrono::DateTime::parse_from_rfc3339(s)
                    .ok()
                    .map(|dt| dt.timestamp_millis())
            })
        })
    });
    Some(ScopedMemoryEntry {
        id,
        scope,
        content,
        created_at,
        updated_at,
        updated_at_ms,
    })
}
