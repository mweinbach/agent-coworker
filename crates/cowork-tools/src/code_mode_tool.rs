use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use cowork_config::sync::Mutex;
use cowork_inference::{MediaKind, MediaSource, ToolResultPart};
use cowork_js_vm::{
    CodeModeCallEvent, CodeModeCallEventSink, CodeModeCatalog, CodeModeExecutionResult,
    CodeModeLimits, CodeModeOptions, RESERVED_CODE_MODE_TOOL_NAMES, code_mode_string_parameter,
    execute_code_mode,
};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::catalog::DeferredToolCatalog;
use crate::code_mode_prompt::{
    CODE_MODE_CORE_EAGER_TOOLS, render_code_mode_description,
    render_deferred_code_mode_description, tool_signature,
};
use crate::context::{
    BuiltinTool, ToolError, ToolExecutionContext, ToolExecutionPolicy, ToolOutput, ToolResult,
    normalize_and_validate_args,
};
use crate::fs_tools::model_supports_image_input;

/// Short static summary of `codeMode`; the tool's real description also lists its callable tools
/// (see [`code_mode_description`]).
pub const CODE_MODE_DESCRIPTION: &str = "Run a JavaScript/TypeScript async function body that calls tools directly as `await tools.<name>(input)`, runs independent calls concurrently with Promise.all / Promise.allSettled, and returns JSON data. `tools.search(query)` finds tools. No filesystem, network, timers, or imports except through tools.";

/// The full `codeMode` description for a catalog: calling conventions, limits, and every
/// callable tool's signature.
pub fn code_mode_description(catalog: &DeferredToolCatalog, limits: &CodeModeLimits) -> String {
    render_code_mode_description(
        catalog
            .inner_tools()
            .values()
            .map(|tool| (tool.name(), tool.description(), tool.input_schema())),
        limits,
    )
}

/// Compact, prompt-cache-stable `codeMode` description for turns with `deferredToolSearch` active.
pub fn deferred_code_mode_description(
    catalog: &DeferredToolCatalog,
    limits: &CodeModeLimits,
) -> String {
    render_deferred_code_mode_description(
        catalog.inner_tools().values().map(|tool| {
            let schema = if CODE_MODE_CORE_EAGER_TOOLS.contains(&tool.name()) {
                tool.input_schema()
            } else {
                Value::Null
            };
            (tool.name(), tool.description(), schema)
        }),
        limits,
    )
}

pub fn is_reserved_code_mode_tool(name: &str) -> bool {
    RESERVED_CODE_MODE_TOOL_NAMES.contains(&name)
}

/// Read-only `toolSearch` built-in backed by a `DeferredToolCatalog` (used when `codeMode` is
/// active without `deferredToolSearch`, or whenever direct catalog search is exposed).
pub struct CatalogToolSearchTool {
    catalog: DeferredToolCatalog,
    activated: Option<Arc<Mutex<BTreeSet<String>>>>,
}

impl CatalogToolSearchTool {
    pub fn new(
        catalog: DeferredToolCatalog,
        activated: Option<Arc<Mutex<BTreeSet<String>>>>,
    ) -> Self {
        Self { catalog, activated }
    }
}

#[async_trait]
impl BuiltinTool for CatalogToolSearchTool {
    fn name(&self) -> &str {
        "toolSearch"
    }

    fn description(&self) -> &str {
        "Search currently permitted tools by keyword or name to inspect their input schemas."
    }

    fn input_schema(&self) -> Value {
        DeferredToolCatalog::tool_search_schema()
    }

    fn execution_policy(&self) -> ToolExecutionPolicy {
        ToolExecutionPolicy::ParallelRead
    }

    async fn execute(
        &self,
        raw_args: Map<String, Value>,
        _ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let found = self.catalog.execute_tool_search(&raw_args)?;
        if let Some(ref act) = self.activated {
            let mut g = act.lock();
            for n in &found.discovered_names {
                if !is_reserved_code_mode_tool(n) {
                    g.insert(n.clone());
                }
            }
        }
        Ok(ToolOutput::Json(found.value))
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

const MAX_OBSERVED_ERROR_CHARS: usize = 4_000;

type DeniedToolErrors = Arc<Mutex<Vec<(String, String)>>>;

struct HarnessCodeModeCatalogBridge {
    catalog: DeferredToolCatalog,
    ctx: ToolExecutionContext,
    activated: Option<Arc<Mutex<BTreeSet<String>>>>,
    /// Enforces `ToolExecutionPolicy` parity with `execute_tool_batch`: `ParallelRead` tools take
    /// a shared read lock (running concurrently), while `Sequential` tools take an exclusive write
    /// lock across both `check_before_tool_invocation` and `tool.execute` so `Promise.all` inside
    /// `codeMode` cannot overlap mutating calls or race the task-mutation lock.
    execution_lock: Arc<tokio::sync::RwLock<()>>,
    /// Records `(tool_name, clipped_message)` for `ToolError::PathDenied` so the `on_call_event`
    /// observer preserves `"denied"` instead of flattening it into `"failed"`.
    denied_errors: Option<DeniedToolErrors>,
}

impl HarnessCodeModeCatalogBridge {
    fn map_tool_error(&self, tool_name: &str, err: ToolError) -> String {
        let is_denied = matches!(err, ToolError::PathDenied(_));
        let msg = err.to_string();
        if is_denied && let Some(ref denied) = self.denied_errors {
            let clipped: String = msg.chars().take(MAX_OBSERVED_ERROR_CHARS).collect();
            denied.lock().push((tool_name.to_owned(), clipped));
        }
        msg
    }

    fn derived_context_with_cancel(
        &self,
        cancel: &CancellationToken,
    ) -> (ToolExecutionContext, AbortOnDrop) {
        let initially_cancelled = cancel.is_cancelled() || self.ctx.is_cancelled();
        let (tx, rx) = tokio::sync::watch::channel(initially_cancelled);
        let tok = cancel.clone();
        let parent_rx = self.ctx.cancel_rx.clone();

        let watcher = tokio::spawn(async move {
            if initially_cancelled {
                let _ = tx.send(true);
                return;
            }
            match parent_rx {
                Some(mut prx) => {
                    if *prx.borrow() {
                        let _ = tx.send(true);
                        return;
                    }
                    tokio::select! {
                        _ = tok.cancelled() => {
                            let _ = tx.send(true);
                        }
                        _ = async {
                            while prx.changed().await.is_ok() {
                                if *prx.borrow() {
                                    break;
                                }
                            }
                        } => {
                            let _ = tx.send(true);
                        }
                    }
                }
                None => {
                    tok.cancelled().await;
                    let _ = tx.send(true);
                }
            }
        });

        let mut child_ctx = self.ctx.clone();
        child_ctx.cancel_rx = Some(rx);
        child_ctx.on_code_mode_call = None;
        (child_ctx, AbortOnDrop(watcher))
    }
}

#[async_trait]
impl CodeModeCatalog for HarnessCodeModeCatalogBridge {
    async fn search(&self, query: &str, cancel: CancellationToken) -> Result<Value, String> {
        self.search_with_options(&json!({ "query": query }), cancel)
            .await
    }

    async fn search_with_options(
        &self,
        params: &Value,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        if cancel.is_cancelled() || self.ctx.is_cancelled() {
            return Err("code mode cancelled".to_owned());
        }
        self.ctx
            .check_before_tool_invocation("toolSearch")
            .map_err(|e| self.map_tool_error("toolSearch", e))?;
        let args = params.as_object().cloned().unwrap_or_default();
        let found = self
            .catalog
            .execute_tool_search(&args)
            .map_err(|e| e.to_string())?;
        if let Some(ref act) = self.activated {
            let mut g = act.lock();
            for n in &found.discovered_names {
                if !is_reserved_code_mode_tool(n) {
                    g.insert(n.clone());
                }
            }
        }
        let mut value = found.value;
        // Inside a program, each match also carries the exact expression that calls it.
        if let Some(Value::Array(items)) = value.get_mut("tools") {
            for item in items {
                let name = item.get("name").and_then(Value::as_str).map(str::to_owned);
                if let (Some(name), Value::Object(fields)) = (name, item) {
                    let schema = fields
                        .get("inputSchema")
                        .cloned()
                        .or_else(|| {
                            self.catalog
                                .inner_tools()
                                .get(&name)
                                .map(|t| t.input_schema())
                        })
                        .unwrap_or(Value::Null);
                    fields.insert(
                        "call".to_owned(),
                        Value::String(tool_signature(&name, &schema)),
                    );
                }
            }
        }
        Ok(value)
    }

    fn tool_names(&self) -> BTreeSet<String> {
        self.catalog.inner_tools().keys().cloned().collect()
    }

    fn string_parameter(&self, name: &str) -> Option<String> {
        code_mode_string_parameter(&self.catalog.inner_tools().get(name)?.input_schema())
    }

    async fn call(
        &self,
        name: &str,
        arguments: Value,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        if cancel.is_cancelled() || self.ctx.is_cancelled() {
            return Err("code mode cancelled".to_owned());
        }
        if is_reserved_code_mode_tool(name) {
            return Err(format!("tool '{name}' cannot be invoked from codeMode"));
        }
        let tool = self
            .catalog
            .inner_tools()
            .get(name)
            .cloned()
            .ok_or_else(|| {
                format!("Tool '{name}' does not exist or is not permitted in this session.")
            })?;

        let _policy_guard = match tool.execution_policy() {
            ToolExecutionPolicy::ParallelRead => {
                let guard = tokio::select! {
                    g = self.execution_lock.read() => g,
                    _ = cancel.cancelled() => return Err("code mode cancelled".to_owned()),
                };
                CodeModePolicyGuard::Read(guard)
            }
            ToolExecutionPolicy::Sequential => {
                let guard = tokio::select! {
                    g = self.execution_lock.write() => g,
                    _ = cancel.cancelled() => return Err("code mode cancelled".to_owned()),
                };
                CodeModePolicyGuard::Write(guard)
            }
        };

        if cancel.is_cancelled() || self.ctx.is_cancelled() {
            return Err("code mode cancelled".to_owned());
        }

        self.ctx
            .check_before_tool_invocation(name)
            .map_err(|e| self.map_tool_error(name, e))?;

        let args_map = match arguments {
            Value::Null => Map::new(),
            Value::Object(m) => m,
            other => {
                return Err(format!(
                    "Tool '{name}' arguments must be a JSON object, received {}",
                    value_kind_label(&other)
                ));
            }
        };

        if let Some(ref act) = self.activated {
            act.lock().insert(name.to_owned());
        }

        let (child_ctx, _cancel_guard) = self.derived_context_with_cancel(&cancel);
        let cancel_grace = async {
            cancel.cancelled().await;
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        };

        let out = tokio::select! {
            res = tool.execute(args_map, &child_ctx) => {
                res.map_err(|e| self.map_tool_error(name, e))?
            }
            _ = cancel_grace => {
                return Err("code mode cancelled".to_owned());
            }
        };
        Ok(out.to_json_value())
    }
}

#[allow(dead_code)]
enum CodeModePolicyGuard<'a> {
    Read(tokio::sync::RwLockReadGuard<'a, ()>),
    Write(tokio::sync::RwLockWriteGuard<'a, ()>),
}

fn value_kind_label(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Sandboxed `codeMode` built-in tool powered by `cowork-js-vm` (`oxc` + psychoscript).
pub struct CodeModeTool {
    catalog: DeferredToolCatalog,
    pub(super) limits: CodeModeLimits,
    activated: Option<Arc<Mutex<BTreeSet<String>>>>,
    description: String,
}

impl CodeModeTool {
    /// Reflection and calls in a program must not hydrate the provider's tool list.
    pub fn deferred(catalog: DeferredToolCatalog) -> Self {
        let limits = CodeModeLimits::default();
        let description = deferred_code_mode_description(&catalog, &limits);
        Self {
            catalog,
            limits,
            activated: None,
            description,
        }
    }

    pub fn new(
        catalog: DeferredToolCatalog,
        activated: Option<Arc<Mutex<BTreeSet<String>>>>,
    ) -> Self {
        let limits = CodeModeLimits::default();
        let description = code_mode_description(&catalog, &limits);
        Self {
            catalog,
            limits,
            activated,
            description,
        }
    }

    pub fn with_limits(mut self, limits: CodeModeLimits) -> Self {
        self.description = code_mode_description(&self.catalog, &limits);
        self.limits = limits;
        self
    }

    pub fn code_mode_input_schema(max_source_bytes: usize) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "code": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": max_source_bytes,
                    "description": "Async JavaScript or TypeScript function body, sent as plain code. Call tools as `await tools.<name>(input)` (see the tool list in this tool's description), run independent calls with Promise.all, and `return` JSON data."
                }
            },
            "required": ["code"]
        })
    }

    pub async fn execute_with_details(
        &self,
        code: &str,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<CodeModeExecutionResult> {
        // Non-yielding path: the token belongs strictly to this call, so dropping the future
        // cancels the VM immediately without affecting detached cells managed by `code_mode_cells`.
        let cancel_token = CancellationToken::new();
        let _cancel_guard = CancelOnDrop(cancel_token.clone());
        self.run(code, ctx, self.limits.clone(), cancel_token).await
    }

    pub(super) async fn run(
        &self,
        code: &str,
        ctx: &ToolExecutionContext,
        limits: CodeModeLimits,
        cancel_token: CancellationToken,
    ) -> ToolResult<CodeModeExecutionResult> {
        if ctx.is_cancelled() || cancel_token.is_cancelled() {
            return Err(ToolError::Execution("code mode cancelled".to_owned()));
        }
        let _watcher = ctx.cancel_rx.clone().map(|mut rx| {
            let tok = cancel_token.clone();
            AbortOnDrop(tokio::spawn(async move {
                if *rx.borrow() {
                    tok.cancel();
                    return;
                }
                while rx.changed().await.is_ok() {
                    if *rx.borrow() {
                        tok.cancel();
                        break;
                    }
                }
            }))
        });

        let (denied_errors, on_call_event) = match ctx.on_code_mode_call.clone() {
            Some(sink) => {
                let denied = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
                let denied_for_sink = Arc::clone(&denied);
                let wrapped: CodeModeCallEventSink = Arc::new(move |mut event| {
                    if let CodeModeCallEvent::End {
                        ref name,
                        ref mut status,
                        error: Some(ref err),
                        ..
                    } = event
                        && status == "failed"
                    {
                        let mut guard = denied_for_sink.lock();
                        if let Some(pos) = guard.iter().position(|(n, m)| n == name && m == err) {
                            guard.remove(pos);
                            *status = "denied".to_owned();
                        }
                    }
                    sink(event);
                });
                (Some(denied), Some(wrapped))
            }
            None => (None, None),
        };

        let bridge = Arc::new(HarnessCodeModeCatalogBridge {
            catalog: self.catalog.clone(),
            ctx: ctx.clone(),
            activated: self.activated.clone(),
            execution_lock: Arc::new(tokio::sync::RwLock::new(())),
            denied_errors,
        });

        let res = execute_code_mode(
            code,
            bridge,
            CodeModeOptions {
                limits,
                cancel_token: Some(cancel_token),
                on_call_event,
            },
        )
        .await;

        res.map_err(|e| ToolError::Execution(e.to_string()))
    }
}

#[async_trait]
impl BuiltinTool for CodeModeTool {
    fn name(&self) -> &str {
        "codeMode"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> Value {
        Self::code_mode_input_schema(self.limits.max_source_bytes)
    }

    fn execution_policy(&self) -> ToolExecutionPolicy {
        ToolExecutionPolicy::Sequential
    }

    async fn execute(
        &self,
        raw_args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let schema = self.input_schema();
        let args = normalize_and_validate_args(&schema, &raw_args)?;
        let code = args
            .get("code")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidArguments("code is required".to_owned()))?;
        let outcome = self.execute_with_details(code, ctx).await?;
        Ok(code_mode_tool_output(outcome.value, ctx))
    }
}

/// Final `codeMode` output. When the script returns exactly a supported rich-result wrapper
/// (e.g. `return await tools.call("read", { filePath: "image.png" })`, which the nested-call
/// bridge serialized as `{ "parts": [...] }`), its parts are restored as native content so
/// images reach the provider as media rather than base64 JSON text. Anything else stays JSON.
pub(super) fn code_mode_tool_output(value: Value, ctx: &ToolExecutionContext) -> ToolOutput {
    match rich_content_from_code_mode_value(&value) {
        Some(parts) if !has_image_part(&parts) || model_supports_image_input(ctx) => {
            ToolOutput::Content(parts)
        }
        // Image content for a model without image input keeps the pre-existing JSON output,
        // mirroring a direct `read`, which never emits image parts for such models.
        _ => ToolOutput::Json(value),
    }
}

fn has_image_part(parts: &[ToolResultPart]) -> bool {
    parts.iter().any(|p| {
        matches!(
            p,
            ToolResultPart::Media {
                kind: MediaKind::Image,
                ..
            }
        )
    })
}

/// TS `piMessageBridge.richToolResultContentFromOutput` parity: the returned value must itself be
/// the wrapper (not nested inside another object or array). Recognized shapes:
/// - `{ "parts": [...] }` (exactly that key): the nested-call bridge's `ToolOutput::Content`
///   serialization;
/// - `{ "type": "content", "content": [...] }`: the TS content wrapper;
/// - a bare array of parts.
///
/// Every part must be supported and the list non-empty; otherwise the value is not rich.
fn rich_content_from_code_mode_value(value: &Value) -> Option<Vec<ToolResultPart>> {
    let raw_parts = match value {
        Value::Array(items) => items,
        Value::Object(obj) => {
            if obj.len() == 1
                && let Some(Value::Array(items)) = obj.get("parts")
            {
                items
            } else if obj.get("type").and_then(Value::as_str) == Some("content")
                && let Some(Value::Array(items)) = obj.get("content")
            {
                items
            } else {
                return None;
            }
        }
        _ => return None,
    };
    if raw_parts.is_empty() {
        return None;
    }
    raw_parts.iter().map(normalize_code_mode_part).collect()
}

/// Accepts text parts and inline base64 images only. File-reference and URL sources are rejected
/// so a script cannot make a provider adapter read a local path or fetch a URL; audio, video and
/// document media are rejected because no built-in tool returns them inline.
fn normalize_code_mode_part(part: &Value) -> Option<ToolResultPart> {
    let obj = part.as_object()?;
    match obj.get("type").and_then(Value::as_str)? {
        "text" => Some(ToolResultPart::Text {
            text: obj.get("text")?.as_str()?.to_owned(),
        }),
        // Canonical `ToolResultPart::Media` serialization.
        "media" => {
            if obj.get("kind").and_then(Value::as_str)? != "image" {
                return None;
            }
            let source = obj.get("source")?.as_object()?;
            if source.get("type").and_then(Value::as_str)? != "base64" {
                return None;
            }
            let mime = source
                .get("mime_type")
                .or_else(|| source.get("mimeType"))?
                .as_str()?;
            base64_image_part(mime, source.get("data")?.as_str()?)
        }
        // TS pi content part `{ type: "image", data, mimeType }`.
        "image" => base64_image_part(obj.get("mimeType")?.as_str()?, obj.get("data")?.as_str()?),
        _ => None,
    }
}

fn base64_image_part(mime_type: &str, data: &str) -> Option<ToolResultPart> {
    if data.is_empty() || !mime_type.starts_with("image/") {
        return None;
    }
    Some(ToolResultPart::Media {
        kind: MediaKind::Image,
        source: MediaSource::Base64 {
            mime_type: mime_type.to_owned(),
            data: data.to_owned(),
        },
    })
}

#[cfg(test)]
mod blood_interop_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_on_drop_cancels_token_when_dropped() {
        let token = CancellationToken::new();
        let guard = CancelOnDrop(token.clone());
        assert!(!token.is_cancelled());
        drop(guard);
        assert!(token.is_cancelled());
    }
}
