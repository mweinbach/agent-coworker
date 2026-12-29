use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use cowork_config::{AgentConfig, ConfigError, ProviderName};
use cowork_inference::{ToolDefinition, ToolResultPart};
use cowork_mcp::WorkspaceMcpToolCache;
use cowork_sandbox::{
    ResolveSandboxPolicyInput, SandboxConfig, SandboxPolicy, resolve_sandbox_policy, scratch_roots,
    tmp_scratch_roots,
};
use cowork_storage::{
    MemoryStore, SessionDb, SessionKind, TaskContextSnapshot, TaskCreationResult, TaskDirective,
    TaskDirectiveResult, TaskReviewMaterialReference, ValidatedTaskCreationInput,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::watch;

use cowork_config::lexical_gate::root_spellings;
pub use cowork_config::lexical_gate::{
    LexicalGateDenial, LexicalPath, PathFlavor, SpecialPathKind, canonicalize_with_missing_tail,
    check_lexical_containment, normalize_lexical_path, passes_pre_canonical_gate,
    passes_pre_canonical_gate_with, resolve_lexically,
};

use crate::memory::AdvancedMemoryStore;

pub const ASK_SKIP_TOKEN: &str = "[skipped]";

#[derive(Debug, Error)]
pub enum ToolError {
    #[error("{0}")]
    InvalidArguments(String),
    #[error("{0}")]
    PathDenied(String),
    #[error("{0}")]
    Execution(String),
}

impl From<ConfigError> for ToolError {
    fn from(err: ConfigError) -> Self {
        Self::Execution(err.to_string())
    }
}

pub type ToolResult<T> = Result<T, ToolError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolExecutionPolicy {
    #[default]
    Sequential,
    ParallelRead,
}

#[derive(Debug, Clone)]
pub enum ToolOutput {
    Text(String),
    Json(Value),
    Content(Vec<ToolResultPart>),
}

impl ToolOutput {
    pub fn as_text(&self) -> Option<String> {
        match self {
            Self::Text(s) => Some(s.clone()),
            Self::Json(v) => serde_json::to_string_pretty(v).ok(),
            Self::Content(parts) => {
                let mut texts = Vec::new();
                for p in parts {
                    if let ToolResultPart::Text { text } = p {
                        texts.push(text.as_str());
                    }
                }
                if texts.is_empty() {
                    None
                } else {
                    Some(texts.join("\n"))
                }
            }
        }
    }

    pub fn to_json_value(&self) -> Value {
        match self {
            Self::Text(s) => Value::String(s.clone()),
            Self::Json(v) => v.clone(),
            Self::Content(parts) => json!({
                "parts": parts,
            }),
        }
    }

    pub fn to_tool_result_parts(&self) -> Vec<ToolResultPart> {
        match self {
            Self::Text(s) => vec![ToolResultPart::Text { text: s.clone() }],
            Self::Json(v) => vec![ToolResultPart::Text {
                text: serde_json::to_string(v).unwrap_or_else(|_| v.to_string()),
            }],
            Self::Content(parts) => parts.clone(),
        }
    }

    pub fn contains_media(&self) -> bool {
        matches!(self, Self::Content(parts) if parts.iter().any(|p| matches!(p, ToolResultPart::Media { .. })))
    }
}

/// Returned by [`ApprovalHandler::show_file`] when no `cowork-desktop` window follows the chat.
pub const NO_DESKTOP_WINDOW: &str = "No window of the desktop app has this chat open.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalDecisionRequest {
    /// What is asked, for something that is no command of a shell. Only Cowork itself writes
    /// this, so the heading of the question can be trusted.
    #[serde(default)]
    pub title: Option<String>,
    pub command: String,
    pub reason: String,
    pub category: Option<String>,
    pub detail: Option<String>,
    pub cwd: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuredUserQuestion {
    pub id: String,
    pub header: Option<String>,
    pub question: String,
    pub options: Option<Vec<StructuredQuestionOption>>,
    pub is_other: bool,
    pub is_secret: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuredQuestionOption {
    pub label: String,
    pub description: Option<String>,
}

#[async_trait]
pub trait ApprovalHandler: Send + Sync {
    async fn approve_command(&self, req: ApprovalDecisionRequest) -> Result<bool, String>;

    async fn approve_file_change(&self, path: &Path, reason: Option<&str>) -> Result<bool, String> {
        let _ = (path, reason);
        Ok(true)
    }

    async fn ask_user(
        &self,
        question: &str,
        options: Option<Vec<String>>,
    ) -> Result<String, String>;

    async fn ask_user_structured(
        &self,
        questions: Vec<StructuredUserQuestion>,
    ) -> Result<BTreeMap<String, String>, String> {
        let mut answers = BTreeMap::new();
        for q in questions {
            let opt_labels = q
                .options
                .as_ref()
                .map(|opts| opts.iter().map(|o| o.label.clone()).collect());
            let ans = self.ask_user(&q.question, opt_labels).await?;
            answers.insert(q.id, ans);
        }
        Ok(answers)
    }

    /// Open a project file beside the chat. Not a question: nothing waits for the user.
    /// The default is that no desktop window has this chat open.
    async fn show_file(&self, _view: Value) -> Result<Value, String> {
        Err(NO_DESKTOP_WINDOW.to_owned())
    }
}

#[async_trait]
pub trait ThreadControlBridge: Send + Sync {
    async fn list_projects(&self) -> Result<Value, String>;
    async fn list_threads(&self, args: Value) -> Result<Value, String>;
    async fn read_thread(&self, args: Value) -> Result<Value, String>;
    async fn create_thread(&self, args: Value) -> Result<Value, String>;
    async fn send_message_to_thread(&self, args: Value) -> Result<Value, String>;
    async fn fork_thread(&self, args: Value) -> Result<Value, String>;
    async fn set_thread_title(&self, args: Value) -> Result<Value, String>;
    async fn set_thread_pinned(&self, args: Value) -> Result<Value, String>;
    async fn set_thread_archived(&self, args: Value) -> Result<Value, String>;
}

#[async_trait]
pub trait AgentControlBridge: Send + Sync {
    async fn spawn_agent(&self, parent_session_id: &str, args: Value) -> Result<Value, String>;
    async fn list_agents(&self, parent_session_id: &str, args: Value) -> Result<Value, String>;
    async fn send_agent_input(&self, parent_session_id: &str, args: Value)
    -> Result<Value, String>;
    async fn wait_for_agent(&self, parent_session_id: &str, args: Value) -> Result<Value, String>;
    async fn inspect_agent(&self, parent_session_id: &str, args: Value) -> Result<Value, String>;
    async fn resume_agent(&self, parent_session_id: &str, args: Value) -> Result<Value, String>;
    async fn close_agent(&self, parent_session_id: &str, args: Value) -> Result<Value, String>;
}

#[async_trait]
pub trait TaskToolBridge: Send + Sync {
    fn get_task_context(&self, session_id: &str) -> Option<TaskContextSnapshot>;
    async fn get_task_review_material(
        &self,
        session_id: &str,
    ) -> Result<TaskReviewMaterialReference, String>;
    async fn apply_task_directive(
        &self,
        session_id: &str,
        directive: TaskDirective,
    ) -> Result<TaskDirectiveResult, String>;
    async fn create_task(
        &self,
        session_id: &str,
        input: ValidatedTaskCreationInput,
    ) -> Result<TaskCreationResult, String>;
}

pub type DnsOverrideFn =
    Arc<dyn Fn(&str, u16) -> Result<(Vec<IpAddr>, Option<SocketAddr>), String> + Send + Sync>;

pub use cowork_js_vm::{CodeModeCallEvent, CodeModeCallEventSink};

pub type TodosUpdatedCallback = Arc<dyn Fn(Vec<Value>) + Send + Sync>;

pub type WorkflowProgressCallback = Arc<dyn Fn(Value) + Send + Sync>;

pub type BeforeToolInvocationHook = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

pub trait CostTrackerBridge: Send + Sync {
    fn get_budget_status(&self) -> cowork_inference::BudgetStatus;
    fn record_unattributed_cost(&self, usd_cost: f64) -> Result<(), String>;
    /// Records a model call made for the session outside the turn's own steps (an approved MCP
    /// sampling request): its tokens and cost count toward the session's usage and budget.
    fn record_model_usage(
        &self,
        provider: ProviderName,
        model: &str,
        usage: cowork_inference::TurnUsage,
    ) -> Result<(), String>;
}

#[derive(Clone)]
pub struct ToolExecutionContext {
    pub session_id: String,
    pub session_kind: SessionKind,
    pub homedir: PathBuf,
    pub cowork_home: PathBuf,
    pub working_directory: PathBuf,
    pub output_directory: PathBuf,
    pub uploads_directory: PathBuf,
    pub lock_root: PathBuf,
    pub env: HashMap<String, String>,
    pub provider: ProviderName,
    pub model: String,
    pub provider_options: Map<String, Value>,
    pub sandbox_config: SandboxConfig,
    pub sandbox_policy: SandboxPolicy,
    pub read_roots: Vec<PathBuf>,
    pub yolo: bool,
    pub read_only_role: bool,
    pub target_paths: Option<Vec<PathBuf>>,
    pub advanced_memory: bool,
    pub bundled_skills_dir: Option<PathBuf>,
    pub built_in_dir: Option<PathBuf>,
    pub approval_handler: Option<Arc<dyn ApprovalHandler>>,
    pub thread_control: Option<Arc<dyn ThreadControlBridge>>,
    pub agent_control: Option<Arc<dyn AgentControlBridge>>,
    pub task_bridge: Option<Arc<dyn TaskToolBridge>>,
    pub in_task_context: bool,
    pub stop_after_step: Arc<AtomicBool>,
    pub before_tool_invocation: Option<BeforeToolInvocationHook>,
    pub agent_config: Option<Arc<AgentConfig>>,
    pub mcp_tool_cache: Option<Arc<WorkspaceMcpToolCache>>,
    pub can_ask_user: bool,
    pub allowed_builtin_tools: Option<BTreeSet<String>>,
    pub allowed_mcp_servers: Option<BTreeSet<String>>,
    pub allowed_skill_names: Option<BTreeSet<String>>,
    pub session_db: Option<Arc<SessionDb>>,
    pub memory_store: Option<Arc<MemoryStore>>,
    pub advanced_memory_store: Option<Arc<AdvancedMemoryStore>>,
    pub on_todos_updated: Option<TodosUpdatedCallback>,
    pub on_workflow_progress: Option<WorkflowProgressCallback>,
    /// Optional lifecycle observer for nested tool calls executed inside harness `codeMode`.
    pub on_code_mode_call: Option<CodeModeCallEventSink>,
    pub cost_tracker_bridge: Option<Arc<dyn CostTrackerBridge>>,
    pub cancel_rx: Option<watch::Receiver<bool>>,
    pub dns_override_for_tests: Option<DnsOverrideFn>,
    /// Runs MCP `sampling/createMessage` requests on the session's model (after the user approves
    /// each one); `None` where the session has no model connection to lend.
    pub mcp_sampler: Option<Arc<dyn McpSampler>>,
    /// Renders inline HTML offscreen for `html_preview` screenshots and responsive height
    /// measurements on `html_render`.
    pub html_preview_bridge: Option<Arc<dyn HtmlPreviewBridge>>,
}

/// Request passed to [`HtmlPreviewBridge::preview`].
#[derive(Debug, Clone)]
pub struct HtmlPreviewRequest {
    pub html: String,
    pub width: u32,
    pub appearance: Option<String>,
    pub click_selector: Option<String>,
    pub measure_widths: Vec<u32>,
}

/// Console log or uncaught error captured during an HTML preview render.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HtmlPreviewConsoleMessage {
    pub level: String,
    pub text: String,
}

/// Result returned by [`HtmlPreviewBridge::preview`].
#[derive(Debug, Clone)]
pub struct HtmlPreviewResponse {
    pub width: u32,
    pub content_height: u32,
    pub captured_height: u32,
    pub console_messages: Vec<HtmlPreviewConsoleMessage>,
    pub missing_images: Vec<String>,
    pub screenshot_png: Vec<u8>,
    pub screenshot_width: u32,
    pub screenshot_height: u32,
    pub heights: Vec<[u32; 2]>,
    pub clicked: Option<bool>,
}

/// Host-supplied offscreen HTML previewer (e.g. macOS `WKWebView` helper subprocess).
#[async_trait]
pub trait HtmlPreviewBridge: Send + Sync {
    async fn preview(&self, req: HtmlPreviewRequest) -> Result<HtmlPreviewResponse, String>;

    /// Best-effort responsive height measurement across `widths` when publishing `html_render`.
    async fn measure_heights(&self, html: String, widths: Vec<u32>) -> Vec<[u32; 2]> {
        let _ = (html, widths);
        Vec::new()
    }

    /// Exports a prepared HTML page to PDF bytes using the offscreen browser helper (macOS only).
    async fn render_pdf(&self, req: HtmlPreviewRequest) -> Result<Vec<u8>, String> {
        let _ = req;
        Err("unsupported_platform".to_owned())
    }
}

/// One MCP sampling request (`sampling/createMessage`) in provider-neutral form.
#[derive(Debug, Clone, PartialEq)]
pub struct McpSamplingRequest {
    pub server: String,
    pub system_prompt: Option<String>,
    pub messages: Vec<McpSamplingMessage>,
    pub max_tokens: u64,
    pub temperature: Option<f64>,
    pub stop_sequences: Vec<String>,
}

/// One message of a sampling conversation: `user` or `assistant`, as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSamplingMessage {
    pub assistant: bool,
    pub text: String,
}

/// The completion a sampling request produced.
#[derive(Debug, Clone, PartialEq)]
pub struct McpSamplingResponse {
    pub text: String,
    pub model: String,
    /// `endTurn`, `maxTokens`, or `stopSequence`.
    pub stop_reason: String,
    /// What the provider reported the request used, for the session's usage and budget.
    pub usage: cowork_inference::TurnUsage,
}

/// Runs an approved MCP sampling request on the session's model.
#[async_trait]
pub trait McpSampler: Send + Sync {
    async fn create_message(
        &self,
        request: McpSamplingRequest,
    ) -> Result<McpSamplingResponse, String>;
}

impl ToolExecutionContext {
    pub fn new_for_tests(
        homedir: PathBuf,
        working_directory: PathBuf,
        provider: ProviderName,
        model: impl Into<String>,
    ) -> Self {
        let cowork_home = homedir.join(".cowork");
        let output_directory = working_directory.join("output");
        let uploads_directory = working_directory.join("uploads");
        let lock_root = cowork_home.join("locks").join("files");
        let sandbox_config = SandboxConfig::default();
        let sandbox_policy = resolve_sandbox_policy(&ResolveSandboxPolicyInput {
            config: Some(sandbox_config.clone()),
            working_directory: working_directory.clone(),
            project_root: Some(working_directory.clone()),
            output_directory: Some(output_directory.clone()),
            uploads_directory: Some(uploads_directory.clone()),
            tool_runtime_writable_roots: Vec::new(),
            target_paths: None,
            read_only_role: false,
            yolo: false,
            platform: None,
        });
        let mut env = HashMap::new();
        env.insert("HOME".to_owned(), homedir.to_string_lossy().into_owned());
        env.insert(
            "PATH".to_owned(),
            "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin".to_owned(),
        );

        Self {
            session_id: "test-session".to_owned(),
            session_kind: SessionKind::Root,
            homedir,
            cowork_home,
            working_directory,
            output_directory,
            uploads_directory,
            lock_root,
            env,
            provider,
            model: model.into(),
            provider_options: Map::new(),
            sandbox_config,
            sandbox_policy,
            read_roots: Vec::new(),
            yolo: false,
            read_only_role: false,
            target_paths: None,
            advanced_memory: false,
            bundled_skills_dir: None,
            built_in_dir: None,
            approval_handler: None,
            thread_control: None,
            agent_control: None,
            task_bridge: None,
            in_task_context: false,
            stop_after_step: Arc::new(AtomicBool::new(false)),
            before_tool_invocation: None,
            agent_config: None,
            mcp_tool_cache: None,
            can_ask_user: true,
            allowed_builtin_tools: None,
            allowed_mcp_servers: None,
            allowed_skill_names: None,
            session_db: None,
            memory_store: None,
            advanced_memory_store: None,
            on_todos_updated: None,
            on_workflow_progress: None,
            on_code_mode_call: None,
            cost_tracker_bridge: None,
            cancel_rx: None,
            dns_override_for_tests: None,
            mcp_sampler: None,
            html_preview_bridge: None,
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel_rx.as_ref().is_some_and(|rx| *rx.borrow())
    }

    pub fn request_stop_after_step(&self) {
        self.stop_after_step.store(true, Ordering::SeqCst);
    }

    pub fn should_stop_after_tool_step(&self) -> bool {
        self.stop_after_step.load(Ordering::SeqCst)
    }

    pub fn clear_stop_after_step(&self) {
        self.stop_after_step.store(false, Ordering::SeqCst);
    }

    pub fn check_before_tool_invocation(&self, tool_name: &str) -> ToolResult<()> {
        if let Some(ref hook) = self.before_tool_invocation {
            hook(tool_name).map_err(ToolError::Execution)?;
        }
        Ok(())
    }
}

#[async_trait]
pub trait BuiltinTool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn input_schema(&self) -> Value;
    fn execution_policy(&self) -> ToolExecutionPolicy {
        ToolExecutionPolicy::Sequential
    }

    /// Call-specific execution policy hook for wrapper tools (such as `mcpCall`) whose
    /// concurrency depends on the wrapped target. Defaults to [`Self::execution_policy`].
    fn execution_policy_for_call(
        &self,
        _raw_args: &Map<String, Value>,
        _ctx: &ToolExecutionContext,
    ) -> ToolExecutionPolicy {
        self.execution_policy()
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.name().to_owned(),
            description: self.description().to_owned(),
            parameters: self.input_schema(),
        }
    }

    async fn execute(
        &self,
        raw_args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput>;
}

/// Strip `null` values on optional object properties so models emitting `null`
/// for optional parameters fall back to defaults instead of failing schema validation.
pub fn normalize_and_validate_args(
    schema: &Value,
    raw_args: &Map<String, Value>,
) -> ToolResult<Map<String, Value>> {
    normalize_args_with_validator(
        schema,
        &*cached_jsonschema_validator(schema)?,
        raw_args.clone(),
    )
}

/// Process-lifetime JSON Schema plus its compiled validator for hot builtin tools.
pub struct InternedToolSchema {
    schema: Value,
    validator: jsonschema::Validator,
}

impl InternedToolSchema {
    pub fn new(schema: Value) -> Self {
        let validator = jsonschema::validator_for(&schema)
            .expect("builtin tool schema must be valid JSON Schema");
        Self { schema, validator }
    }

    pub fn schema(&self) -> &Value {
        &self.schema
    }

    /// Takes owned arguments so the Map is not cloned before validation.
    pub fn normalize_args(&self, raw_args: Map<String, Value>) -> ToolResult<Map<String, Value>> {
        normalize_args_with_validator(&self.schema, &self.validator, raw_args)
    }
}

fn normalize_args_with_validator(
    schema: &Value,
    validator: &jsonschema::Validator,
    raw_args: Map<String, Value>,
) -> ToolResult<Map<String, Value>> {
    let mut value = Value::Object(raw_args);
    strip_null_optional_properties(schema, &mut value);
    if let Err(err) = validator.validate(&value) {
        return Err(ToolError::InvalidArguments(format!(
            "Invalid tool arguments: {err}"
        )));
    }
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(ToolError::InvalidArguments(
            "Tool arguments must be a JSON object".to_owned(),
        )),
    }
}

/// SHA-256 of compact JSON, streamed into the hasher so the cache never stores or
/// SipHashes a full schema string on every tool call.
fn schema_cache_key(schema: &Value) -> ToolResult<[u8; 32]> {
    struct Sha256Writer(Sha256);

    impl Write for Sha256Writer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.update(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut w = Sha256Writer(Sha256::new());
    serde_json::to_writer(&mut w, schema)
        .map_err(|e| ToolError::InvalidArguments(format!("invalid tool schema: {e}")))?;
    Ok(w.0.finalize().into())
}

pub(crate) fn cached_jsonschema_validator(
    schema: &Value,
) -> ToolResult<Arc<jsonschema::Validator>> {
    use std::sync::{LazyLock, RwLock};
    const MAX_CACHED_VALIDATORS: usize = 512;
    static CACHE: LazyLock<RwLock<HashMap<[u8; 32], Arc<jsonschema::Validator>>>> =
        LazyLock::new(|| RwLock::new(HashMap::new()));
    let key = schema_cache_key(schema)?;
    if let Ok(guard) = CACHE.read()
        && let Some(existing) = guard.get(&key)
    {
        return Ok(Arc::clone(existing));
    }
    let compiled = Arc::new(
        jsonschema::validator_for(schema)
            .map_err(|e| ToolError::InvalidArguments(format!("invalid tool schema: {e}")))?,
    );
    if let Ok(mut guard) = CACHE.write() {
        if let Some(existing) = guard.get(&key) {
            return Ok(Arc::clone(existing));
        }
        if guard.len() >= MAX_CACHED_VALIDATORS {
            guard.clear();
        }
        guard.insert(key, Arc::clone(&compiled));
    }
    Ok(compiled)
}

fn property_allows_null(prop_schema: &Value) -> bool {
    prop_schema
        .get("type")
        .is_some_and(|t| t == "null" || t.as_array().is_some_and(|a| a.iter().any(|x| x == "null")))
}

fn is_required_property(schema: &Value, key: &str) -> bool {
    schema
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(key)))
}

fn strip_null_optional_properties(schema: &Value, value: &mut Value) {
    let (Some(props), Some(obj)) = (
        schema.get("properties").and_then(Value::as_object),
        value.as_object_mut(),
    ) else {
        return;
    };

    obj.retain(|key, val| {
        let Some(prop_schema) = props.get(key) else {
            return true;
        };
        if !val.is_null() {
            return true;
        }
        is_required_property(schema, key) || property_allows_null(prop_schema)
    });

    for (key, child) in obj.iter_mut() {
        if let Some(prop_schema) = props.get(key) {
            strip_null_optional_properties(prop_schema, child);
        }
    }
}

/// Joins a model-supplied path onto `working_directory` without resolving symlinks. The
/// spelling keeps `.` and `..` components intact so `assert_read_path_allowed` /
/// `assert_write_path_allowed` can resolve symlinked directories before parent components in
/// the same order as the filesystem; their lexical gate still performs the purely lexical
/// first-pass normalization before any filesystem access.
pub fn lexical_tool_path(raw: &str, working_directory: &Path) -> ToolResult<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ToolError::InvalidArguments(
            "filePath must not be empty".to_owned(),
        ));
    }
    let candidate = Path::new(trimmed);
    Ok(if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        working_directory.join(candidate)
    })
}

/// Resolves a model-supplied path against `working_directory` without touching the filesystem:
/// canonicalizing an unvetted path can itself leak (on Windows, `\\host\share\x` makes the OS
/// open SMB/WebDAV to `host` and send the user's NTLM response; on macOS `/net/<host>` triggers
/// an automount). `assert_write_path_allowed` / `assert_read_path_allowed` gate the path
/// lexically against the allowed roots first and only then resolve symlinks and re-check the
/// canonical target.
pub fn resolve_tool_path(raw: &str, working_directory: &Path) -> ToolResult<PathBuf> {
    lexical_tool_path(raw, working_directory)
}

fn special_form_label(kind: SpecialPathKind) -> &'static str {
    match kind {
        SpecialPathKind::Unc => "UNC network path",
        SpecialPathKind::Device => "device namespace path",
        SpecialPathKind::Verbatim => "verbatim path",
        SpecialPathKind::Automount => "network automount path",
    }
}

fn is_within(path: &Path, root: &Path) -> bool {
    let canon_root = canonicalize_with_missing_tail(root);
    path == canon_root || path.starts_with(&canon_root)
}

/// Returns whether `path` lies at or under `root`, comparing components as given (no
/// filesystem access). Components are compared ASCII-case-insensitively (like
/// `has_git_or_cowork_segment`) so `.COWORK/Auth` on a case-insensitive filesystem cannot
/// slip past the deny.
fn starts_with_ignore_ascii_case(path: &Path, root: &Path) -> bool {
    let mut path_comps = path.components();
    root.components().all(|root_comp| {
        path_comps
            .next()
            .is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(root_comp.as_os_str()))
    })
}

/// Deny-side counterpart to [`is_within`]: canonicalizes `root` (with missing tail) and compares
/// components ASCII-case-insensitively (also folding Windows verbatim drive spellings via
/// [`LexicalPath`], matching [`in_credential_root`]).
fn is_within_ignore_ascii_case(path: &Path, root: &Path) -> bool {
    let canon_root = canonicalize_with_missing_tail(root);
    if starts_with_ignore_ascii_case(path, &canon_root) {
        return true;
    }
    let flavor = PathFlavor::host();
    LexicalPath::parse(&path.to_string_lossy(), flavor)
        .is_inside_ignore_ascii_case(&LexicalPath::parse(&canon_root.to_string_lossy(), flavor))
}

/// Credential directories that model-driven tools may never read or write: provider/MCP
/// credentials (`~/.cowork/auth`, `<workspace>/.cowork/auth`, `<project>/.cowork/auth`), the
/// mobile pairing TLS key / OpenTunnel identity (`~/.cowork/mobile-pairing`), and well-known
/// cloud/SSH credential stores under `$HOME`.
///
/// This single list backs both the file-tool deny (`assert_read_path_allowed` /
/// `assert_write_path_allowed`) and the OS-sandbox read-deny passed to `bash`
/// (`SandboxExecutionRequest::read_denied_roots`), so the two cannot drift.
pub fn protected_credential_roots(ctx: &ToolExecutionContext) -> Vec<PathBuf> {
    let mut roots = vec![
        ctx.cowork_home.join("auth"),
        ctx.cowork_home.join("config"),
        ctx.cowork_home.join("mobile-pairing"),
        // Workspace-scoped MCP credentials (see `cowork_mcp::credentials_path_for_scope`), which
        // are otherwise inside the readable workspace.
        ctx.working_directory.join(".cowork").join("auth"),
    ];
    if let Some(project_root) = ctx
        .agent_config
        .as_ref()
        .and_then(|c| c.project_cowork_dir.parent())
    {
        roots.push(project_root.join(".cowork").join("auth"));
    }
    for dir_name in [".ssh", ".aws", ".gnupg", ".kube", ".azure"] {
        roots.push(ctx.homedir.join(dir_name));
    }
    roots
}

/// The only Cowork-home subdirectories model-driven file tools may read: user skills
/// (`~/.cowork/skills`) and user plugins (`~/.cowork/plugins`, which hold plugin skills and their
/// reference files). Everything else under Cowork home stays unreadable to `read`/`glob`/`grep`:
/// user MCP/provider config (`config/`, whose transport env/headers may hold plaintext secrets),
/// logs, sessions, memories, auth, backups and other server state. TS parity: `readRoots`
/// (`src/utils/permissions.ts`) adds skills and plugin directories, never the whole Cowork home.
pub fn cowork_home_read_roots(cowork_home: &Path) -> Vec<PathBuf> {
    vec![cowork_home.join("skills"), cowork_home.join("plugins")]
}

/// Whether `resolved` (canonical) is inside one of the external `read_roots`, with Cowork home
/// limited to `cowork_home_read_roots`: a read root that covers more of Cowork home (or all of
/// it) never makes its config/logs/sessions readable.
fn in_external_read_root(resolved: &Path, ctx: &ToolExecutionContext) -> bool {
    if is_within_ignore_ascii_case(resolved, &ctx.cowork_home)
        && !cowork_home_read_roots(&ctx.cowork_home)
            .iter()
            .any(|r| is_within(resolved, r))
    {
        return false;
    }
    ctx.read_roots.iter().any(|r| is_within(resolved, r))
}

/// Lexical and canonical forms of every protected credential directory, re-resolved on every
/// call (the deny roots are trusted configuration, so resolving them is safe).
fn credential_root_forms(ctx: &ToolExecutionContext) -> Vec<PathBuf> {
    let mut forms = Vec::new();
    for root in protected_credential_roots(ctx) {
        forms.push(normalize_lexical_path(&root));
        forms.push(canonicalize_with_missing_tail(&root));
    }
    forms
}

/// Whether `target` is inside one of `root_forms` (see [`credential_root_forms`]). Mirrors the
/// TS `createReadPathChecker`: callers test the lexical target before any filesystem access and
/// the canonical target afterwards, each against both the lexical and the canonical form of
/// every deny directory. So a symlinked `.cowork` / `.cowork/auth` (canonical dir elsewhere in
/// the workspace), a symlinked credential file (`.cowork/auth/x -> /elsewhere`), and a link
/// that points into an auth dir are all denied. Comparison is ASCII-case-insensitive and, on
/// Windows, also folds verbatim (`\\?\C:\`) spellings onto plain ones.
fn in_credential_root(target: &Path, root_forms: &[PathBuf]) -> bool {
    let flavor = PathFlavor::host();
    let target_key = LexicalPath::parse(&target.to_string_lossy(), flavor);
    root_forms.iter().any(|root| {
        starts_with_ignore_ascii_case(target, root)
            || target_key
                .is_inside_ignore_ascii_case(&LexicalPath::parse(&root.to_string_lossy(), flavor))
    })
}

fn has_git_or_cowork_segment(path: &Path, working_directory: &Path) -> Option<&'static str> {
    let ws = canonicalize_with_missing_tail(working_directory);
    let rel = path.strip_prefix(&ws).unwrap_or(path);
    for comp in rel.components() {
        if let Component::Normal(os) = comp {
            let s = os.to_string_lossy();
            if s.eq_ignore_ascii_case(".git") {
                return Some(".git");
            }
            if s.eq_ignore_ascii_case(".cowork") {
                return Some(".cowork");
            }
        }
    }
    None
}

/// Rejects `lexical` before any filesystem access unless it is lexically inside one of `roots`
/// (see [`check_lexical_containment`]). `outside` builds the error for an ordinary
/// out-of-root path.
fn lexical_gate(
    lexical: &Path,
    roots: &[PathBuf],
    outside: impl FnOnce() -> ToolError,
) -> ToolResult<()> {
    match check_lexical_containment(
        &lexical.to_string_lossy(),
        &root_spellings(roots),
        PathFlavor::host(),
    ) {
        Ok(()) => Ok(()),
        Err(LexicalGateDenial::SpecialForm(kind)) => Err(ToolError::PathDenied(format!(
            "Access to {} outside the allowed roots is blocked: {}",
            special_form_label(kind),
            lexical.display()
        ))),
        Err(LexicalGateDenial::OutsideRoots) => Err(outside()),
    }
}

fn scratchpad_dir(ctx: &ToolExecutionContext) -> PathBuf {
    ctx.working_directory
        .join(".cowork")
        .join(".cowork-scratchpad")
}

/// Every root a model-driven read may reach: the workspace, output, uploads and scratchpad,
/// the external `read_roots`, and the non-secret Cowork-home allowlist. TS `readRoots` parity:
/// enforced regardless of yolo / sandbox mode.
fn read_roots_for_gate(ctx: &ToolExecutionContext) -> Vec<PathBuf> {
    let mut roots = vec![
        ctx.working_directory.clone(),
        ctx.output_directory.clone(),
        ctx.uploads_directory.clone(),
        scratchpad_dir(ctx),
    ];
    roots.extend(ctx.read_roots.iter().cloned());
    roots.extend(cowork_home_read_roots(&ctx.cowork_home));
    roots
}

/// Writable roots under `danger-full-access`: TS `writeRoots` (working directory, project root,
/// output, uploads). TS `assertWritePathAllowed` confines built-in writes to these regardless of
/// sandbox mode or yolo; danger-full-access only lifts the OS sandbox for `bash`.
fn danger_full_access_write_roots(ctx: &ToolExecutionContext) -> Vec<PathBuf> {
    let mut roots = vec![
        ctx.working_directory.clone(),
        ctx.output_directory.clone(),
        ctx.uploads_directory.clone(),
    ];
    if let Some(project_root) = ctx
        .agent_config
        .as_ref()
        .and_then(|c| c.project_cowork_dir.parent())
        .filter(|p| !p.as_os_str().is_empty())
    {
        roots.push(project_root.to_path_buf());
    }
    roots
}

fn workspace_write_roots(ctx: &ToolExecutionContext, writable_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = writable_roots.to_vec();
    roots.push(ctx.working_directory.clone());
    roots.push(ctx.output_directory.clone());
    roots.push(ctx.uploads_directory.clone());
    roots
}

fn no_project_write_roots(project_roots: &[PathBuf]) -> Vec<PathBuf> {
    tmp_scratch_roots(project_roots, &scratch_roots(None))
}

pub fn assert_read_path_allowed(path: &Path, ctx: &ToolExecutionContext) -> ToolResult<PathBuf> {
    assert_read_path_allowed_with(path, ctx, &canonicalize_with_missing_tail)
}

/// `assert_read_path_allowed` with the target's canonicalization injected, so tests can prove
/// an out-of-root (or UNC/device) target never reaches the filesystem.
fn assert_read_path_allowed_with(
    path: &Path,
    ctx: &ToolExecutionContext,
    canonicalize: &dyn Fn(&Path) -> PathBuf,
) -> ToolResult<PathBuf> {
    // 1. Purely lexical checks: nothing below touches the filesystem for the target until it
    //    is known to be lexically inside an allowed read root.
    let lexical = normalize_lexical_path(path);
    let credential_forms = credential_root_forms(ctx);
    if in_credential_root(&lexical, &credential_forms) {
        return Err(ToolError::PathDenied(format!(
            "Access to protected credential path is blocked: {}",
            lexical.display()
        )));
    }
    let gate_roots = read_roots_for_gate(ctx);
    lexical_gate(&lexical, &gate_roots, || {
        ToolError::PathDenied(format!(
            "Read access outside configured readRoots is blocked: {}",
            lexical.display()
        ))
    })?;

    // 2. Canonical re-checks (symlink escapes, symlinked credential dirs).
    let resolved = canonicalize(path);
    if in_credential_root(&resolved, &credential_forms) {
        return Err(ToolError::PathDenied(format!(
            "Access to protected credential path is blocked: {}",
            resolved.display()
        )));
    }

    let scratchpad = canonicalize_with_missing_tail(&scratchpad_dir(ctx));
    if let Some(targets) = &ctx.target_paths
        && !targets.is_empty()
    {
        let in_project_roots = is_within(&resolved, &ctx.working_directory)
            || is_within(&resolved, &ctx.output_directory)
            || is_within(&resolved, &ctx.uploads_directory);
        let in_external_read_root = in_external_read_root(&resolved, ctx);
        // `projectPathsOnly: true`: `targetPaths` confines reads within workspace/project roots,
        // while external `read_roots` (such as bundled/user skills) remain readable. Cowork home
        // is limited to `cowork_home_read_roots`, so a scoped child never reads MCP config,
        // logs or sessions.
        if (in_project_roots || !in_external_read_root)
            && !is_within(&resolved, &scratchpad)
            && !targets.iter().any(|t| is_within(&resolved, t))
        {
            return Err(ToolError::PathDenied(format!(
                "Path '{}' is outside assigned targetPaths scope.",
                resolved.display()
            )));
        }
    }

    // Read roots are enforced in every sandbox mode, yolo included (TS `createReadPathChecker`
    // has no bypass).
    let in_default = is_within(&resolved, &ctx.working_directory)
        || is_within(&resolved, &ctx.output_directory)
        || is_within(&resolved, &ctx.uploads_directory)
        || is_within(&resolved, &scratchpad);
    let in_extra = in_external_read_root(&resolved, ctx)
        || cowork_home_read_roots(&ctx.cowork_home)
            .iter()
            .any(|r| is_within(&resolved, r));
    if !in_default && !in_extra {
        return Err(ToolError::PathDenied(format!(
            "Read access outside configured readRoots is blocked: {}",
            resolved.display()
        )));
    }

    Ok(resolved)
}

pub fn assert_write_path_allowed(path: &Path, ctx: &ToolExecutionContext) -> ToolResult<PathBuf> {
    assert_write_path_allowed_with(path, ctx, &canonicalize_with_missing_tail)
}

fn current_managed_cowork_workspace(ctx: &ToolExecutionContext) -> Option<PathBuf> {
    let ws = canonicalize_with_missing_tail(&ctx.working_directory);
    let parent = ws.parent()?;
    for subdir in ["chats", "worktrees"] {
        let root = canonicalize_with_missing_tail(&ctx.cowork_home.join(subdir));
        if parent == root && ws != root {
            return Some(ws);
        }
    }
    None
}

/// TS `assertCanSpill` (`src/runtime/pi/tools.ts`): authorizes a harness tool-output overflow
/// spill to `path`. Read-only / no-project-write turns are refused outright; otherwise the
/// concrete path must pass the same write gate as the `write`/`edit` tools (writable roots and
/// `targetPaths` scope) and the read gate, so a scoped child never spills outside its targets.
/// The only difference from [`assert_write_path_allowed`] is that the harness-owned
/// `<workspace>/.cowork/.cowork-scratchpad` is exempt from the protected-`.cowork` rule (managed
/// one-off chats and worktrees under `<cowork_home>/{chats,worktrees}/<id>` are already exempt
/// from the protected-`cowork_home` rule for their own workspace, while credentials, config, DBs,
/// and sibling workspaces stay blocked).
pub fn assert_spill_path_allowed(path: &Path, ctx: &ToolExecutionContext) -> ToolResult<PathBuf> {
    if ctx.read_only_role
        || matches!(
            ctx.sandbox_policy,
            SandboxPolicy::ReadOnly { .. } | SandboxPolicy::NoProjectWrite { .. }
        )
    {
        let kind = if ctx.read_only_role {
            "no-project-write"
        } else {
            ctx.sandbox_policy.kind_str()
        };
        return Err(ToolError::PathDenied(format!(
            "Tool output spill blocked: sandbox mode is {kind}."
        )));
    }
    let resolved =
        assert_write_path_allowed_impl(path, ctx, &canonicalize_with_missing_tail, true)?;
    assert_read_path_allowed(path, ctx)?;
    Ok(resolved)
}

/// `assert_write_path_allowed` with the target's canonicalization injected (see
/// [`assert_read_path_allowed_with`]).
fn assert_write_path_allowed_with(
    path: &Path,
    ctx: &ToolExecutionContext,
    canonicalize: &dyn Fn(&Path) -> PathBuf,
) -> ToolResult<PathBuf> {
    assert_write_path_allowed_impl(path, ctx, canonicalize, false)
}

fn assert_write_path_allowed_impl(
    path: &Path,
    ctx: &ToolExecutionContext,
    canonicalize: &dyn Fn(&Path) -> PathBuf,
    allow_harness_scratchpad: bool,
) -> ToolResult<PathBuf> {
    // 1. Purely lexical checks (no filesystem access for the target).
    let lexical = normalize_lexical_path(path);
    let credential_forms = credential_root_forms(ctx);
    if in_credential_root(&lexical, &credential_forms) {
        return Err(ToolError::PathDenied(format!(
            "Write access to protected credential path is blocked: {}",
            lexical.display()
        )));
    }
    if ctx.read_only_role || matches!(ctx.sandbox_policy, SandboxPolicy::ReadOnly { .. }) {
        return Err(ToolError::PathDenied(
            "File writes are blocked because this session is running in read-only mode.".to_owned(),
        ));
    }
    match &ctx.sandbox_policy {
        SandboxPolicy::ReadOnly { .. } => {
            return Err(ToolError::PathDenied(
                "File writes are blocked in read-only sandbox policy.".to_owned(),
            ));
        }
        SandboxPolicy::NoProjectWrite { project_roots, .. } => {
            lexical_gate(&lexical, &no_project_write_roots(project_roots), || {
                ToolError::PathDenied(format!(
                    "Write to '{}' is blocked by no-project-write policy.",
                    lexical.display()
                ))
            })?;
        }
        SandboxPolicy::WorkspaceWrite { writable_roots, .. } => {
            lexical_gate(
                &lexical,
                &workspace_write_roots(ctx, writable_roots),
                || {
                    ToolError::PathDenied(format!(
                        "Write to '{}' is blocked: outside writable workspace roots.",
                        lexical.display()
                    ))
                },
            )?;
        }
        SandboxPolicy::DangerFullAccess { .. } => {
            lexical_gate(&lexical, &danger_full_access_write_roots(ctx), || {
                ToolError::PathDenied(format!(
                    "Write to '{}' is blocked: outside writable workspace roots.",
                    lexical.display()
                ))
            })?;
        }
    }

    // 2. Canonical re-checks (symlink escapes, protected metadata, credential dirs).
    let resolved = canonicalize(path);
    if in_credential_root(&resolved, &credential_forms) {
        return Err(ToolError::PathDenied(format!(
            "Write access to protected credential path is blocked: {}",
            resolved.display()
        )));
    }
    let in_harness_scratchpad = allow_harness_scratchpad
        && is_within(
            &resolved,
            &canonicalize_with_missing_tail(&scratchpad_dir(ctx)),
        );
    if !in_harness_scratchpad
        && let Some(protected) = has_git_or_cowork_segment(&resolved, &ctx.working_directory)
    {
        return Err(ToolError::PathDenied(format!(
            "Write access to protected '{protected}' directory is blocked: {}",
            resolved.display()
        )));
    }
    // Managed one-off chat and Git worktree workspaces live directly under
    // `<cowork_home>/{chats,worktrees}/<id>`; writes inside the session's own workspace (including
    // `output/` and, when `allow_harness_scratchpad` is true, its scratchpad) are allowed.
    // Credentials, `.git`/`.cowork` metadata (checked above), other state, and siblings stay blocked.
    let in_managed_workspace =
        current_managed_cowork_workspace(ctx).is_some_and(|ws| is_within(&resolved, &ws));
    if is_within_ignore_ascii_case(&resolved, &ctx.cowork_home) && !in_managed_workspace {
        return Err(ToolError::PathDenied(format!(
            "Write access to protected Cowork state directory is blocked: {}",
            resolved.display()
        )));
    }
    let wf_inputs = canonicalize_with_missing_tail(
        &ctx.working_directory
            .join(".ModelScratchpad")
            .join("workflows")
            .join("inputs"),
    );
    if is_within_ignore_ascii_case(&resolved, &wf_inputs) {
        return Err(ToolError::PathDenied(format!(
            "Write access to read-only workflow input directory is blocked: {}",
            resolved.display()
        )));
    }

    if let Some(targets) = &ctx.target_paths
        && !targets.is_empty()
    {
        let allowed = targets.iter().any(|t| is_within(&resolved, t));
        if !allowed {
            return Err(ToolError::PathDenied(format!(
                "Write to '{}' is blocked: outside assigned targetPaths scope.",
                resolved.display()
            )));
        }
    }

    match &ctx.sandbox_policy {
        SandboxPolicy::DangerFullAccess { .. } => {
            // TS `assertWritePathAllowed`: the canonical target must stay inside the write
            // roots even when the OS sandbox is off.
            if danger_full_access_write_roots(ctx)
                .iter()
                .any(|r| is_within(&resolved, r))
            {
                Ok(resolved)
            } else {
                Err(ToolError::PathDenied(format!(
                    "Write to '{}' is blocked: canonical target resolves outside writable workspace roots.",
                    resolved.display()
                )))
            }
        }
        SandboxPolicy::ReadOnly { .. } => Err(ToolError::PathDenied(
            "File writes are blocked in read-only sandbox policy.".to_owned(),
        )),
        SandboxPolicy::NoProjectWrite { project_roots, .. } => {
            let blocked_in_proj = project_roots
                .iter()
                .any(|r| is_within_ignore_ascii_case(&resolved, r));
            let in_tmp = no_project_write_roots(project_roots)
                .iter()
                .any(|r| is_within(&resolved, r));
            if !blocked_in_proj && in_tmp {
                Ok(resolved)
            } else {
                Err(ToolError::PathDenied(format!(
                    "Write to '{}' is blocked by no-project-write policy.",
                    resolved.display()
                )))
            }
        }
        SandboxPolicy::WorkspaceWrite { writable_roots, .. } => {
            if workspace_write_roots(ctx, writable_roots)
                .iter()
                .any(|r| is_within(&resolved, r))
            {
                Ok(resolved)
            } else {
                Err(ToolError::PathDenied(format!(
                    "Write to '{}' is blocked: outside writable workspace roots.",
                    resolved.display()
                )))
            }
        }
    }
}

pub fn create_read_path_checker(
    ctx: &ToolExecutionContext,
) -> impl Fn(&Path) -> bool + Send + Sync + use<> {
    let ctx_clone = ctx.clone();
    move |path: &Path| assert_read_path_allowed(path, &ctx_clone).is_ok()
}

#[cfg(test)]
mod lexical_gate_tests {
    use std::fs;
    use std::sync::Mutex;

    use cowork_config::ProviderName;

    use super::*;

    /// A canonicalizer that records every target it is asked to resolve, so a test can prove an
    /// out-of-root or UNC/device target never reached the filesystem.
    fn recording() -> (
        Arc<Mutex<Vec<PathBuf>>>,
        impl Fn(&Path) -> PathBuf + 'static,
    ) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&calls);
        let canon = move |p: &Path| {
            sink.lock().unwrap().push(p.to_path_buf());
            canonicalize_with_missing_tail(p)
        };
        (calls, canon)
    }

    fn ctx_in(base: &Path) -> ToolExecutionContext {
        let home = base.join("home");
        let ws = base.join("workspace");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&ws).unwrap();
        ToolExecutionContext::new_for_tests(
            fs::canonicalize(home).unwrap(),
            fs::canonicalize(ws).unwrap(),
            ProviderName::Openai,
            "gpt-5.4",
        )
    }

    fn danger(mut ctx: ToolExecutionContext) -> ToolExecutionContext {
        ctx.yolo = true;
        ctx.sandbox_policy = SandboxPolicy::DangerFullAccess {
            network: Some(true),
        };
        ctx
    }

    #[test]
    fn out_of_root_targets_never_reach_canonicalize() {
        let tmp = tempfile::tempdir().unwrap();
        for ctx in [ctx_in(tmp.path()), danger(ctx_in(tmp.path()))] {
            let outside = [
                ctx.homedir.join(".zshrc"),
                tmp.path().join("elsewhere").join("x"),
                ctx.working_directory.join("..").join("..").join("escape"),
                PathBuf::from("/net/attacker.example/share/x"),
                PathBuf::from("/Network/Servers/attacker.example/x"),
            ];
            for target in &outside {
                let (calls, canon) = recording();
                assert!(
                    assert_read_path_allowed_with(target, &ctx, &canon).is_err(),
                    "read {target:?} (yolo={})",
                    ctx.yolo
                );
                assert!(
                    assert_write_path_allowed_with(target, &ctx, &canon).is_err(),
                    "write {target:?} (yolo={})",
                    ctx.yolo
                );
                assert!(
                    calls.lock().unwrap().is_empty(),
                    "{target:?} reached canonicalize: {:?}",
                    calls.lock().unwrap()
                );
            }
        }
    }

    #[test]
    fn in_root_targets_are_canonicalized_and_rechecked() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ctx_in(tmp.path());
        let target = ctx.working_directory.join("src").join("a.rs");
        let (calls, canon) = recording();
        assert_eq!(
            assert_read_path_allowed_with(&target, &ctx, &canon).unwrap(),
            target
        );
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            std::slice::from_ref(&target)
        );
    }

    #[cfg(unix)]
    #[test]
    fn automount_paths_are_denied_as_special_forms() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = danger(ctx_in(tmp.path()));
        let (calls, canon) = recording();
        let err = assert_read_path_allowed_with(Path::new("/net/attacker/s/x"), &ctx, &canon)
            .unwrap_err()
            .to_string();
        assert!(err.contains("network automount path"), "{err}");
        assert!(calls.lock().unwrap().is_empty());
    }

    #[test]
    fn deny_checks_fold_ascii_case() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = ctx_in(tmp.path());

        let wf_case = ctx
            .working_directory
            .join(".modelscratchpad")
            .join("WORKFLOWS")
            .join("INPUTS")
            .join("in.txt");
        let err = assert_write_path_allowed(&wf_case, &ctx).unwrap_err();
        assert!(err.to_string().contains("workflow input"), "{err}");

        ctx.read_roots.push(ctx.homedir.clone());
        let cowork_read = ctx.homedir.join(".COWORK").join("sessions").join("s.json");
        assert!(assert_read_path_allowed(&cowork_read, &ctx).is_err());

        ctx.cowork_home = ctx.homedir.join("cowork-state");
        ctx.sandbox_policy = SandboxPolicy::WorkspaceWrite {
            writable_roots: vec![ctx.homedir.clone()],
            writable_root_kinds: Default::default(),
            network: false,
        };
        let cowork_write = ctx
            .homedir
            .join("COWORK-STATE")
            .join("sessions")
            .join("s.json");
        let err = assert_write_path_allowed(&cowork_write, &ctx).unwrap_err();
        assert!(err.to_string().contains("Cowork state directory"), "{err}");

        let proj = ctx.homedir.join("MyProject");
        assert!(is_within_ignore_ascii_case(
            &ctx.homedir.join("myproject"),
            &proj
        ));
        assert!(is_within_ignore_ascii_case(
            &ctx.homedir.join("MYPROJECT").join("src").join("lib.rs"),
            &proj
        ));
        assert!(!is_within_ignore_ascii_case(
            &ctx.homedir.join("myproject2").join("src"),
            &proj
        ));
    }

    #[cfg(windows)]
    #[test]
    fn unc_device_and_verbatim_targets_never_reach_canonicalize() {
        let tmp = tempfile::tempdir().unwrap();
        for ctx in [ctx_in(tmp.path()), danger(ctx_in(tmp.path()))] {
            for raw in [
                r"\\attacker.example\s\x",
                "//attacker.example/s/x",
                r"\\?\UNC\attacker.example\s\x",
                r"\\.\pipe\attacker",
                r"\\?\GLOBALROOT\Device\Mup\attacker.example\s\x",
            ] {
                let target = lexical_tool_path(raw, &ctx.working_directory).unwrap();
                let (calls, canon) = recording();
                let read_err = assert_read_path_allowed_with(&target, &ctx, &canon).unwrap_err();
                let write_err = assert_write_path_allowed_with(&target, &ctx, &canon).unwrap_err();
                assert!(
                    read_err.to_string().contains("outside the allowed roots"),
                    "{raw}: {read_err}"
                );
                assert!(
                    write_err.to_string().contains("outside the allowed roots"),
                    "{raw}: {write_err}"
                );
                assert!(
                    calls.lock().unwrap().is_empty(),
                    "{raw} reached canonicalize"
                );
            }
        }
    }
}

#[cfg(test)]
mod validator_cache_tests {
    use std::sync::Arc;
    use std::time::Instant;

    use serde_json::json;

    use super::{
        InternedToolSchema, cached_jsonschema_validator, normalize_and_validate_args,
        schema_cache_key, strip_null_optional_properties,
    };

    fn representative_schema() -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "filePath": { "type": "string" },
                "offset": { "type": "integer", "minimum": 1 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 20000 },
                "nested": {
                    "type": "object",
                    "properties": {
                        "mode": { "type": "string" },
                        "nullable": { "type": ["string", "null"] }
                    }
                }
            },
            "required": ["filePath"]
        })
    }

    #[test]
    fn cache_reuses_compiled_validator_for_equal_schemas() {
        let schema = representative_schema();
        let first = cached_jsonschema_validator(&schema).unwrap();
        let clone = schema.clone();
        let second = cached_jsonschema_validator(&clone).unwrap();
        assert!(
            Arc::ptr_eq(&first, &second),
            "equal schemas must share one compiled validator"
        );
        assert_eq!(
            schema_cache_key(&schema).unwrap(),
            schema_cache_key(&clone).unwrap()
        );
    }

    #[test]
    fn cache_hits_are_cheaper_than_recompiling() {
        let schema = representative_schema();
        let cached = cached_jsonschema_validator(&schema).unwrap();
        let start = Instant::now();
        for _ in 0..2_000 {
            let hit = cached_jsonschema_validator(&schema).unwrap();
            assert!(Arc::ptr_eq(&cached, &hit));
        }
        let cached_elapsed = start.elapsed();

        let start = Instant::now();
        for i in 0..2_000 {
            let mut unique = schema.clone();
            unique["properties"]["filePath"]["description"] = json!(format!("marker {i}"));
            jsonschema::validator_for(&unique).unwrap();
        }
        let compiled_elapsed = start.elapsed();

        eprintln!(
            "jsonschema cache: 2000 hits {:?}; 2000 fresh compiles {:?}",
            cached_elapsed, compiled_elapsed
        );
        assert!(
            cached_elapsed < compiled_elapsed,
            "cached lookups ({cached_elapsed:?}) should beat recompilation ({compiled_elapsed:?})"
        );
    }

    #[test]
    fn strips_null_optional_properties_without_dropping_required_or_nullable() {
        let schema = representative_schema();
        let mut value = json!({
            "filePath": null,
            "offset": null,
            "nested": { "mode": null, "nullable": null },
            "unknown": null
        });
        strip_null_optional_properties(&schema, &mut value);
        assert_eq!(value["filePath"], json!(null));
        assert!(value.get("offset").is_none());
        assert!(value["nested"].get("mode").is_none());
        assert_eq!(value["nested"]["nullable"], json!(null));
        assert_eq!(value["unknown"], json!(null));

        let err =
            normalize_and_validate_args(&schema, value.as_object().expect("object")).unwrap_err();
        assert!(err.to_string().contains("Invalid tool arguments"), "{err}");

        let ok = normalize_and_validate_args(
            &schema,
            json!({ "filePath": "a.rs", "offset": null })
                .as_object()
                .expect("object"),
        )
        .unwrap();
        assert_eq!(
            ok.get("filePath").and_then(serde_json::Value::as_str),
            Some("a.rs")
        );
        assert!(!ok.contains_key("offset"));
    }

    #[test]
    fn interned_schema_skips_hashing_and_matches_cached_validation() {
        let interned = InternedToolSchema::new(representative_schema());
        let ok = interned
            .normalize_args(
                json!({ "filePath": "a.rs", "offset": null })
                    .as_object()
                    .expect("object")
                    .clone(),
            )
            .unwrap();
        assert_eq!(
            ok.get("filePath").and_then(serde_json::Value::as_str),
            Some("a.rs")
        );
        assert!(!ok.contains_key("offset"));

        let start = Instant::now();
        for _ in 0..2_000 {
            interned
                .normalize_args(json!({ "filePath": "a.rs" }).as_object().unwrap().clone())
                .unwrap();
        }
        let interned_elapsed = start.elapsed();

        let start = Instant::now();
        for _ in 0..2_000 {
            normalize_and_validate_args(
                interned.schema(),
                json!({ "filePath": "a.rs" }).as_object().unwrap(),
            )
            .unwrap();
        }
        let hashed_elapsed = start.elapsed();

        eprintln!(
            "interned args: 2000 interned {:?}; 2000 hashed {:?}",
            interned_elapsed, hashed_elapsed
        );
        assert!(
            interned_elapsed < hashed_elapsed,
            "interned validation ({interned_elapsed:?}) should beat hashed schema keys ({hashed_elapsed:?})"
        );
    }
}
