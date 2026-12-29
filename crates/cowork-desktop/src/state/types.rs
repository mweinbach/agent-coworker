use super::*;

pub const WINDOW_MAIN: &str = "main";

pub const WINDOW_QUICK_CHAT: &str = "quick-chat";

pub const WINDOW_UTILITY: &str = "utility";

pub const WINDOW_THREAD: &str = "thread-window";

/// Hidden synthetic prompt used when retrying failed tool calls via `TurnRetrySpec`.
pub const HIDDEN_RETRY_TURN_PROMPT: &str = "Continue from where the previous turn stopped. Retry the failed step only if it is still necessary, then finish the user's request.";

pub(super) const MAX_CACHED_IMAGE_ENTRIES: usize = 64;

pub(super) const MAX_CACHED_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// Active window surface mode (Electron multi-window equivalent).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WindowMode {
    #[default]
    Main,
    QuickChat,
    Utility,
    Thread,
}

impl WindowMode {
    pub fn from_window_key(key: &str) -> Self {
        match key {
            WINDOW_QUICK_CHAT => Self::QuickChat,
            WINDOW_UTILITY => Self::Utility,
            WINDOW_THREAD => Self::Thread,
            _ => Self::Main,
        }
    }
}

/// Target desktop platform override used by scenes/tests to preview Linux, Windows, or macOS chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DesktopPlatformOverride {
    MacOs,
    Windows,
    Linux,
}

impl DesktopPlatformOverride {
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "macos" | "mac" | "darwin" => Some(Self::MacOs),
            "windows" | "win" | "win32" => Some(Self::Windows),
            "linux" | "x11" | "wayland" => Some(Self::Linux),
            _ => None,
        }
    }

    pub const fn is_macos(self) -> bool {
        matches!(self, Self::MacOs)
    }

    pub const fn is_windows(self) -> bool {
        matches!(self, Self::Windows)
    }

    pub const fn is_linux(self) -> bool {
        matches!(self, Self::Linux)
    }
}

/// Current wall-clock Unix epoch timestamp in seconds (fractional).
pub fn wall_clock_epoch_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// In-window confirmation dialog request (replaces Electron `dialog.showMessageBox`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmDialogRequest {
    pub id: String,
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
    pub destructive: bool,
}

pub const DEFAULT_UI_SCALE: f32 = 1.0;

pub const MIN_UI_SCALE: f32 = 0.5;

pub const MAX_UI_SCALE: f32 = 2.5;

pub const UI_SCALE_STEP: f32 = 0.1;

pub const CANVAS_AUTOSAVE_DEBOUNCE_SECS: f64 = 0.6;

pub const CANVAS_REVISION_POLL_SECS: f64 = 1.5;

pub(super) const CANVAS_LIVE_REVISION_POLL_SECS: f64 = 15.0;

pub(super) const PERSIST_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(350);

/// Pending OS window command executed on the Rune UI thread via `WINDOW_HUB`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowCommand {
    OpenQuickChat,
    ToggleQuickChat,
    OpenUtility,
    ToggleUtility,
    MinimizeMain,
    ToggleMaximizeMain,
    ToggleFullScreenMain,
    CloseMain,
    QuitApp,
    OpenThreadWindow {
        thread_id: String,
    },
    OpenMainSettings(SettingsPageId),
    FocusMain {
        open_new_chat_workspace: Option<String>,
        open_thread_id: Option<String>,
    },
}

/// Server-reported revision metadata for a Canvas document (`FileChangeVersion`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasDocumentRevision {
    pub modified_at_ms: f64,
    pub change_time_ms: f64,
    pub size: u64,
    pub fingerprint: String,
}

/// Lifecycle state of an active Canvas editing session.
#[derive(Clone, Debug, PartialEq)]
pub enum CanvasDocumentStatus {
    Loading,
    Ready,
    Saving,
    LoadError {
        kind: Option<String>,
        message: String,
    },
    SaveError {
        kind: Option<String>,
        message: String,
    },
    Conflict {
        message: String,
        current_revision: Option<CanvasDocumentRevision>,
    },
}

/// Client-side Canvas document session synced over `cowork/workspace/document/*`.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasDocumentSession {
    pub workspace_id: String,
    pub document_id: String,
    pub generation: u64,
    pub path: String,
    pub disk_content: String,
    pub draft_content: String,
    pub edit_revision: u64,
    pub last_saved_edit_revision: u64,
    pub truncated: bool,
    pub revision: Option<CanvasDocumentRevision>,
    pub status: CanvasDocumentStatus,
    pub last_saved_at_secs: Option<f64>,
    pub dirty_since_secs: Option<f64>,
    pub last_poll_secs: f64,
}

impl CanvasDocumentSession {
    pub fn dirty(&self) -> bool {
        self.draft_content != self.disk_content
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingCanvasTransition {
    Close,
    OpenDocument { workspace_id: String, path: String },
}

/// A memory save sent from a Settings editor. The acknowledgement closes the editor only
/// when it is still the same opening (`editor_generation`) showing the unchanged draft
/// that was submitted (`draft_fingerprint`); otherwise the user's newer draft stays open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingMemoryEditorSave {
    pub request_id: u64,
    pub workspace_id: String,
    pub editor_generation: u64,
    pub draft_fingerprint: u64,
}

/// A `thread/section/upsert` sent while creating a section from a chat. The chat's
/// `thread/section/set` waits for this acknowledgement because the server runs requests
/// concurrently and rejects assignment to a section it does not have yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingThreadSectionCreate {
    pub thread_id: String,
    pub section_id: String,
    pub previous_section_id: Option<String>,
}

/// A `thread/project/set` that has not been answered yet. The chat already shows under
/// `project_id`, but the server still lists it under its old project, so a project's chat list
/// must not drop it until the move settles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingThreadProjectMove {
    pub thread_id: String,
    pub project_id: String,
    pub previous_project_id: Option<String>,
    pub previous_section_id: Option<String>,
}

/// A Canvas edit request waiting for the draft to reach disk. The prompt names the file
/// path, so the agent must not start until the edits the user saw are saved.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PendingCanvasPrompt {
    pub document_id: String,
    pub generation: u64,
    /// Draft revision at submit time; the request is sent once this revision is on disk.
    pub required_edit_revision: u64,
    pub thread_id: String,
    /// The user's request as typed, so the field is cleared only if it still holds it.
    pub request: String,
    pub text: String,
    pub busy_policy: ThreadBusyPolicy,
    pub references: Vec<TurnReference>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingCanvasRpc {
    pub document_id: String,
    pub generation: u64,
    pub edit_revision: u64,
    pub target_path: Option<String>,
    pub submitted_content: Option<String>,
    pub preserved_draft: Option<PreservedCanvasDraft>,
}

/// An unsaved Canvas draft carried across a replacement `document/open` (rename reopen or a
/// retry after a failed open). The new server session adopts whatever revision is on disk,
/// so the client must decide whether the content it reads back is safe to save over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PreservedCanvasDraft {
    pub draft: String,
    /// Disk content the draft was edited from.
    pub baseline: String,
    /// Content of our own saves that were still in flight when the session was replaced;
    /// reading one of them back is not an external edit.
    pub in_flight_saves: Vec<String>,
    /// Set when the draft was already in conflict with an external edit.
    pub conflict_message: Option<String>,
}

impl PreservedCanvasDraft {
    /// Whether reopened `content` holds changes the draft was not based on, so saving the
    /// draft would silently discard them.
    pub(super) fn conflicts_with(&self, content: &str) -> bool {
        if self.draft == content {
            return false;
        }
        self.conflict_message.is_some()
            || (content != self.baseline && !self.in_flight_saves.iter().any(|s| s == content))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingPresentationRpc {
    pub workspace_id: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PendingWorkspaceDefaultsApply {
    pub params: SessionDefaultsApplyParams,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingTaskArtifactRpc {
    pub workspace_id: String,
    pub task_id: String,
    pub artifact_id: String,
    pub version_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingTaskQuestionsRpc {
    pub workspace_id: String,
    pub task_id: String,
    pub question_ids: Vec<String>,
}

/// `(workspace_id, provider_id, [(model_id, prev_enabled, requested_enabled)])`.
pub(crate) type PendingModelPrefUpdate = (String, String, Vec<(String, bool, bool)>);

/// Workspace record shown in the sidebar and connected to a local `cowork-server`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRecord {
    pub id: String,
    pub name: String,
    pub path: String,
    pub one_off_chat: bool,
    pub archived: bool,
    pub created_at: i64,
    pub last_opened_at: i64,
    #[serde(default)]
    pub yolo: bool,
    #[serde(default)]
    pub default_provider: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub default_preferred_child_model: Option<String>,
    #[serde(default)]
    pub default_child_model_routing_mode: Option<String>,
    #[serde(default)]
    pub default_preferred_child_model_ref: Option<String>,
    #[serde(default)]
    pub default_allowed_child_model_refs: Vec<String>,
    #[serde(default)]
    pub default_enable_mcp: bool,
    #[serde(default)]
    pub default_backups_enabled: bool,
    #[serde(default)]
    pub provider_options: Option<Value>,
    #[serde(default)]
    pub user_name: Option<String>,
    #[serde(default)]
    pub user_profile: Option<Value>,
    #[serde(default)]
    pub defaults: Value,
}

impl WorkspaceRecord {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        path: impl Into<String>,
        now_ms: i64,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            path: path.into(),
            created_at: now_ms,
            last_opened_at: now_ms,
            default_enable_mcp: true,
            // Backups are opt-in: a new workspace starts with them off, as the server does.
            default_backups_enabled: false,
            defaults: Value::Object(Map::new()),
            ..Self::default()
        }
    }
}

/// Server process startup stage for a workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServerLifecycleState {
    #[default]
    Stopped,
    Starting {
        stage: String,
        message: String,
    },
    Running {
        ws_url: String,
        port: u16,
    },
    Failed {
        message: String,
    },
}

/// Live runtime metadata for an active workspace.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRuntime {
    pub server_state: ServerLifecycleState,
    #[serde(skip)]
    pub browser_access_token: Option<String>,
    pub capabilities: Option<Value>,
    pub config: Option<Value>,
    pub control_session_config: Option<Value>,
    pub provider_statuses: Vec<ProviderStatusSummary>,
    /// A refresh requested during startup is folded into the initialization reads.
    #[serde(skip)]
    pub(crate) refresh_providers_on_connect: bool,
    /// Scope errors to the workspace and operation so background reads cannot mask a failed save.
    #[serde(skip)]
    pub(crate) provider_errors: std::collections::BTreeMap<String, String>,
    pub mcp_servers: Vec<McpServerSummary>,
    pub mcp_servers_loaded: bool,
    pub plugins: Vec<PluginSummary>,
    pub installed_plugin_entries: Vec<Value>,
    pub available_plugins: Vec<Value>,
    pub plugin_catalog_warnings: Vec<String>,
    pub plugins_loaded: bool,
    pub skills: Vec<SkillSummary>,
    pub skill_installations: Vec<Value>,
    pub available_skills: Vec<Value>,
    pub effective_skills: Vec<Value>,
    pub skill_scopes: Vec<Value>,
    pub skills_loaded: bool,
    pub skill_improvement_status: Option<Value>,
    pub agent_profiles_catalog: AgentProfilesCatalogState,
    pub agent_profiles_loaded: bool,
    pub subagents: Vec<SubagentProfile>,
    pub memory_entries: Vec<MemoryEntry>,
    pub scoped_memories: Vec<ScopedMemoryEntry>,
    pub memories_loaded: bool,
    pub advanced_memories: Vec<Value>,
    pub advanced_memories_loaded: bool,
    pub backups: Vec<BackupSummary>,
    pub backups_loaded: bool,
    pub backup_delta: Option<BackupDeltaView>,
    pub last_backup_restore: Option<Value>,
    pub reconnecting: bool,
    pub reconnect_attempt: u32,
    pub last_error: Option<String>,
}

/// Connection status of a thread's backing workspace session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThreadStatus {
    #[default]
    Active,
    Disconnected,
}

/// A user-created chat section in the sidebar.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSection {
    pub id: String,
    pub project_id: String,
    pub name: String,
    #[serde(default)]
    pub position: i64,
}

/// Title precedence, from a placeholder through a user rename. Older clients and
/// thread summaries can omit the source, so an unknown source stays distinct.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThreadTitleSource {
    Default,
    Heuristic,
    Model,
    Manual,
}

impl ThreadTitleSource {
    pub(super) fn from_event(event: &Value) -> Option<Self> {
        serde_json::from_value(event.get("titleSource")?.clone()).ok()
    }
}

/// Sidebar thread metadata matching `apps/desktop/src/app/types.ts`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRecord {
    pub id: String,
    pub workspace_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_source: Option<ThreadTitleSource>,
    #[serde(default)]
    pub status: ThreadStatus,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_transcript_id: Option<String>,
    pub pinned: bool,
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_id: Option<String>,
    #[serde(default)]
    pub unread: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<i64>,
    /// Restored from the archive here, but not yet confirmed by the server, which may still
    /// list the chat as archived. Saved so quitting before the server is reached cannot lose it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restore_unconfirmed: bool,
    #[serde(default)]
    pub draft: bool,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub preview: Option<String>,
    #[serde(default)]
    pub message_count: u64,
    pub updated_at: i64,
    pub created_at: i64,
    pub source_task_id: Option<String>,
    #[serde(default)]
    pub last_event_seq: u64,
}

impl ThreadRecord {
    // A list, snapshot or replay may predate a live title update. A summary without
    // a source needs a newer timestamp to replace a title with a known origin.
    pub(super) fn accepts_title(
        &self,
        title: &str,
        source: Option<ThreadTitleSource>,
        updated_at: i64,
    ) -> bool {
        if title.trim().is_empty() || (updated_at > 0 && updated_at < self.updated_at) {
            return false;
        }
        match (self.title_source, source) {
            (Some(current), Some(next)) => next >= current,
            (Some(_), None) => updated_at > self.updated_at,
            (None, _) => true,
        }
    }

    pub(super) fn apply_title(
        &mut self,
        title: &str,
        source: Option<ThreadTitleSource>,
        updated_at: i64,
    ) -> bool {
        if !self.accepts_title(title, source, updated_at) {
            return false;
        }
        let title = title.trim();
        let source = source.or(self.title_source);
        if self.title == title && self.title_source == source && updated_at <= self.updated_at {
            return false;
        }
        self.title = title.to_owned();
        self.title_source = source;
        self.updated_at = self.updated_at.max(updated_at);
        true
    }

    pub fn effective_project_id(&self) -> &str {
        self.project_id.as_deref().unwrap_or(&self.workspace_id)
    }

    pub fn is_standard_chat(&self) -> bool {
        !self.archived && self.source_task_id.is_none()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThreadBusyPolicy {
    #[default]
    Steer,
    Queue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReasoningEffortValue {
    None,
    Minimal,
    Light,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Dynamic,
}

impl ReasoningEffortValue {
    /// Every variant, in picker order.
    pub const ALL: [ReasoningEffortValue; 9] = [
        ReasoningEffortValue::None,
        ReasoningEffortValue::Minimal,
        ReasoningEffortValue::Light,
        ReasoningEffortValue::Low,
        ReasoningEffortValue::Medium,
        ReasoningEffortValue::High,
        ReasoningEffortValue::Xhigh,
        ReasoningEffortValue::Max,
        ReasoningEffortValue::Dynamic,
    ];

    /// The one parser for persisted, wire and picker-label effort strings: accepts every
    /// `as_str` value (case-insensitive, trimmed) plus the legacy `off` and `extra high` spellings.
    pub fn parse(raw: &str) -> Option<ReasoningEffortValue> {
        let raw = raw.trim().to_ascii_lowercase();
        match raw.as_str() {
            "off" => return Some(ReasoningEffortValue::None),
            "extra high" => return Some(ReasoningEffortValue::Xhigh),
            _ => {}
        }
        Self::ALL.into_iter().find(|effort| effort.as_str() == raw)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ReasoningEffortValue::None => "none",
            ReasoningEffortValue::Minimal => "minimal",
            ReasoningEffortValue::Light => "light",
            ReasoningEffortValue::Low => "low",
            ReasoningEffortValue::Medium => "medium",
            ReasoningEffortValue::High => "high",
            ReasoningEffortValue::Xhigh => "xhigh",
            ReasoningEffortValue::Max => "max",
            ReasoningEffortValue::Dynamic => "dynamic",
        }
    }
}

/// Message author role inside a thread feed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FeedMessageRole {
    User,
    #[default]
    Assistant,
    System,
}

/// Tool call lifecycle state inside `FeedItem::Tool`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolRunStatus {
    #[default]
    Pending,
    Running,
    Completed,
    Failed,
    Declined,
}

impl ToolRunStatus {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            ToolRunStatus::Completed | ToolRunStatus::Failed | ToolRunStatus::Declined
        )
    }
}

/// One Todo item inside `FeedItem::Todos`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoItemView {
    #[serde(default)]
    pub id: String,
    pub content: String,
    pub status: String,
    #[serde(default)]
    pub priority: Option<String>,
}

fn default_reasoning_mode() -> String {
    "reasoning".to_string()
}

/// Resolved citation / external source entry attached to an assistant message.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CitationSource {
    pub label: Option<String>,
    pub title: Option<String>,
    pub url: String,
    pub domain: Option<String>,
    pub snippet: Option<String>,
    #[serde(default)]
    pub reference_id: Option<String>,
}

/// Decoded image preview metadata paired with composer attachments.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentPreviewMeta {
    pub filename: String,
    pub mime_type: String,
    pub data_url: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl AttachmentPreviewMeta {
    /// Whether this preview was made for `part`. Previews exist only for inline images, not for
    /// every attachment, so they are matched by the attachment's own content, never by position.
    pub(crate) fn belongs_to(&self, part: &TurnAttachmentInputPart) -> bool {
        let TurnAttachmentInputPart::InlineFile {
            filename,
            content_base64,
            mime_type,
        } = part
        else {
            return false;
        };
        self.filename == *filename
            && self.mime_type == *mime_type
            && self
                .data_url
                .as_deref()
                .and_then(|url| url.split_once(','))
                .is_some_and(|(_, payload)| payload == content_base64)
    }
}

/// The stored preview of the composer attachment `part`, if it has one.
pub(crate) fn draft_attachment_preview<'a>(
    previews: Option<&'a [AttachmentPreviewMeta]>,
    part: &TurnAttachmentInputPart,
) -> Option<&'a AttachmentPreviewMeta> {
    previews?.iter().find(|meta| meta.belongs_to(part))
}

/// One item in a projected thread feed (matches `SessionFeedItem` in `src/shared/sessionSnapshot.ts`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum FeedItem {
    Message {
        id: String,
        role: FeedMessageRole,
        content: String,
        client_message_id: Option<String>,
        attachments: Vec<TurnAttachmentInputPart>,
        references: Vec<TurnReference>,
        #[serde(default)]
        citations: Vec<CitationSource>,
        streaming: bool,
        timestamp_ms: i64,
    },
    Reasoning {
        id: String,
        content: String,
        #[serde(default = "default_reasoning_mode")]
        mode: String,
        streaming: bool,
        timestamp_ms: i64,
    },
    Tool {
        id: String,
        tool_name: String,
        title: Option<String>,
        call_id: Option<String>,
        status: ToolRunStatus,
        input: Value,
        output: Option<Value>,
        error: Option<String>,
        diff: Option<String>,
        streaming: bool,
        timestamp_ms: i64,
        completed_at_ms: Option<i64>,
        #[serde(default)]
        output_truncated: bool,
    },
    Todos {
        id: String,
        items: Vec<TodoItemView>,
        timestamp_ms: i64,
    },
    Log {
        id: String,
        level: String,
        message: String,
        timestamp_ms: i64,
    },
    Error {
        id: String,
        message: String,
        code: Option<String>,
        timestamp_ms: i64,
    },
    System {
        id: String,
        message: String,
        timestamp_ms: i64,
    },
}

/// Pending interactive server request (`ask_user` / command or file approval) on a thread.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChatInteraction {
    CommandApproval {
        request_id: JsonRpcLiteId,
        item_id: String,
        command: Option<String>,
        cwd: Option<String>,
        reason: Option<String>,
        risk_code: Option<String>,
        /// What is asked and what it means, for something that is no command of a shell.
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        detail: Option<String>,
        #[serde(default)]
        dangerous: bool,
    },
    FileChangeApproval {
        request_id: JsonRpcLiteId,
        item_id: String,
        path: Option<String>,
        reason: Option<String>,
    },
    UserInput {
        request_id: JsonRpcLiteId,
        item_id: String,
        questions: Value,
    },
}

/// Summary of a child subagent attached to a thread.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadAgentSummary {
    pub agent_id: String,
    pub name: String,
    pub nickname: Option<String>,
    pub title: Option<String>,
    pub role: Option<String>,
    #[serde(default)]
    pub depth: u32,
    pub status: String,
    pub model: Option<String>,
    pub usage_label: Option<String>,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub error: Option<String>,
}

/// Submission & streaming recovery state for a thread.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptDeliveryFailure {
    pub message: String,
    pub recoverable: bool,
}

/// Source-task lock banner metadata when a thread was spawned from a scheduled/background task.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceTaskLock {
    pub task_id: String,
    pub task_title: String,
    pub read_only: bool,
}

/// Queued steer preview while a turn is active.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingSteerState {
    pub text: String,
    pub client_message_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftSubmissionRef {
    pub key: String,
    pub revision: u64,
    pub submission_id: String,
}

/// Queued user turn payload waiting for active turn completion or `thread/start`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingThreadMessage {
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<TurnAttachmentInputPart>,
    #[serde(default)]
    pub references: Vec<TurnReference>,
    pub client_message_id: Option<String>,
    pub draft_submission: Option<DraftSubmissionRef>,
}

impl PendingThreadMessage {
    pub(super) fn take_parts(&mut self) -> (Vec<TurnAttachmentInputPart>, Vec<TurnReference>) {
        (
            std::mem::take(&mut self.attachments),
            std::mem::take(&mut self.references),
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComposerSubmissionState {
    pub message: PendingThreadMessage,
    pub status: ComposerSubmissionStatus,
    /// For a retry joined from several failed submissions: the originals, oldest first, each
    /// with its own client message id. A failure can be uncertain (the socket dropped after the
    /// server accepted the message but before its ack), so a later sign that the server has one
    /// of them (a snapshot or projected user item carrying its id) removes just that original
    /// and rejoins the rest instead of retrying it a second time. Empty for a single submission.
    pub merged_from: Vec<ComposerSubmissionState>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ComposerSubmissionStatus {
    /// The request currently advancing a send (thread creation, model selection or the turn).
    Sending(u64),
    AcceptedSteer {
        steer_request_id: Option<String>,
    },
    Failed(String),
}

impl ComposerSubmissionStatus {
    /// Still sending, or a steer the harness accepted and may yet consume or reject.
    pub(super) fn is_unsettled(&self) -> bool {
        matches!(self, Self::Sending(_) | Self::AcceptedSteer { .. })
    }
}

/// Optional read-only notice banner shown inside task-owned or read-only threads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatViewReadOnlyNotice {
    pub id: Option<String>,
    pub title: String,
    pub detail: String,
}

/// Live runtime state per thread.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRuntime {
    #[serde(skip)]
    pub(crate) workspace_id: Option<String>,
    pub hydrated: bool,
    pub hydrating: bool,
    #[serde(default)]
    pub transcript_only: bool,
    /// Set when hydration identified this runtime as a child/agent session (opened through
    /// the agent viewer). Its spend is already charged to the parent, so root-session
    /// aggregates such as the Usage overview skip it.
    #[serde(default)]
    pub child_session: bool,
    pub streaming: bool,
    pub active_turn_id: Option<String>,
    pub pending_turn_count: usize,
    pub pending_steer: Option<PendingSteerState>,
    /// The newest composer submission: in flight, an accepted steer, or a retryable failure.
    #[serde(skip)]
    pub composer_submission: Option<ComposerSubmissionState>,
    /// Earlier submissions a newer send displaced from `composer_submission` before they were
    /// settled (still sending, or a steer the server accepted but has not yet consumed), oldest
    /// first. A sent steer has already left the composer and has no feed item, so each entry
    /// stays here, keyed by its client message id, until its projected user item consumes it or
    /// a correlated rejection fails it. See [`ThreadRuntime::settle_composer_submissions`].
    #[serde(skip)]
    pub displaced_submissions: Vec<ComposerSubmissionState>,
    pub attachment_ingesting: bool,
    pub feed: Vec<FeedItem>,
    #[serde(skip)]
    pub feed_rev: u64,
    #[serde(skip)]
    pub item_revs: Vec<u64>,
    pub pending_interactions: Vec<ChatInteraction>,
    #[serde(default)]
    pub interaction_errors: HashMap<String, String>,
    pub agents: Vec<ThreadAgentSummary>,
    pub todos: Vec<TodoItemView>,
    #[serde(default)]
    pub workflow_runs: Vec<WorkflowRunView>,
    pub unread: bool,
    pub usage: Option<UsageSummary>,
    #[serde(default)]
    pub last_turn_usage: Option<UsageSummary>,
    pub usage_hard_cap: Option<f64>,
    pub usage_hard_cap_reached: bool,
    #[serde(default)]
    pub usage_warning_threshold: Option<f64>,
    #[serde(default)]
    pub usage_warning_reached: bool,
    pub transcript_delivery_failure: Option<TranscriptDeliveryFailure>,
    pub source_task: Option<SourceTaskLock>,
    pub read_only_notice: Option<ChatViewReadOnlyNotice>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub last_event_seq: u64,
    #[serde(skip)]
    pub snapshot_required: bool,
    /// Hashes of serialized tool-call `args` already appended to the local JSONL transcript for
    /// each `item.id`, so terminal `item/completed` entries don't repeat identical arguments.
    #[serde(skip)]
    pub recorded_transcript_tool_inputs: HashMap<String, u64>,
    #[serde(skip)]
    pub stale_snapshot_retries: u8,
}

impl PartialEq for ThreadRuntime {
    fn eq(&self, other: &Self) -> bool {
        self.hydrated == other.hydrated
            && self.hydrating == other.hydrating
            && self.transcript_only == other.transcript_only
            && self.child_session == other.child_session
            && self.streaming == other.streaming
            && self.active_turn_id == other.active_turn_id
            && self.pending_turn_count == other.pending_turn_count
            && self.pending_steer == other.pending_steer
            && self.composer_submission == other.composer_submission
            && self.displaced_submissions == other.displaced_submissions
            && self.attachment_ingesting == other.attachment_ingesting
            && self.feed == other.feed
            && self.pending_interactions == other.pending_interactions
            && self.interaction_errors == other.interaction_errors
            && self.agents == other.agents
            && self.todos == other.todos
            && self.workflow_runs == other.workflow_runs
            && self.unread == other.unread
            && self.usage == other.usage
            && self.last_turn_usage == other.last_turn_usage
            && self.usage_hard_cap == other.usage_hard_cap
            && self.usage_hard_cap_reached == other.usage_hard_cap_reached
            && self.usage_warning_threshold == other.usage_warning_threshold
            && self.usage_warning_reached == other.usage_warning_reached
            && self.transcript_delivery_failure == other.transcript_delivery_failure
            && self.source_task == other.source_task
            && self.read_only_notice == other.read_only_notice
            && self.last_error == other.last_error
            && self.last_event_seq == other.last_event_seq
    }
}

impl ThreadRuntime {
    pub fn sending_composer_message(&self) -> bool {
        matches!(
            self.composer_submission.as_ref().map(|s| &s.status),
            Some(ComposerSubmissionStatus::Sending(_))
        )
    }

    /// Makes `submission` the newest composer submission. A predecessor that has not settled
    /// (still sending, or a steer the harness accepted but has not consumed) is retained in
    /// `displaced_submissions` until it is consumed or rejected. A failed predecessor is
    /// retained only for an automatic send (`keep_failure`), such as the queued follow-up
    /// flushed at turn end; the user's own send supersedes the failure banner they were
    /// shown. A predecessor with the same client message id is the same message, resent.
    pub(super) fn claim_composer_submission(
        &mut self,
        submission: ComposerSubmissionState,
        keep_failure: bool,
    ) {
        if let Some(prev) = self.composer_submission.take()
            && (prev.message.client_message_id.is_none()
                || prev.message.client_message_id != submission.message.client_message_id)
            && (prev.status.is_unsettled() || keep_failure)
        {
            self.displaced_submissions.push(prev);
        }
        self.composer_submission = Some(submission);
    }

    /// Every tracked composer submission, oldest first (the displaced ones, then the newest).
    pub(super) fn tracked_submissions(&self) -> impl Iterator<Item = &ComposerSubmissionState> {
        self.displaced_submissions
            .iter()
            .chain(self.composer_submission.as_ref())
    }

    pub(super) fn tracked_submissions_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut ComposerSubmissionState> {
        self.displaced_submissions
            .iter_mut()
            .chain(self.composer_submission.as_mut())
    }

    /// Removes the oldest tracked submission matching `pred`. An original inside a joined
    /// retry (`merged_from`) counts too: it is taken out and the rest are joined again, down to
    /// the single remaining original with its own client message id.
    pub(super) fn remove_submission_where(
        &mut self,
        pred: impl Fn(&ComposerSubmissionState) -> bool,
    ) -> Option<ComposerSubmissionState> {
        if let Some(index) = self.displaced_submissions.iter().position(&pred) {
            return Some(self.displaced_submissions.remove(index));
        }
        if let Some(sub) = self.composer_submission.take_if(|sub| pred(sub)) {
            return Some(sub);
        }
        let joined = self
            .displaced_submissions
            .iter_mut()
            .chain(self.composer_submission.as_mut())
            .find(|sub| sub.merged_from.iter().any(&pred))?;
        let index = joined.merged_from.iter().position(&pred)?;
        let original = joined.merged_from.remove(index);
        if let Some(rest) = merge_failed_submissions(std::mem::take(&mut joined.merged_from)) {
            *joined = rest;
        }
        Some(original)
    }

    /// Removes the tracked submission carrying `client_message_id` (its user item reached the
    /// transcript), whatever its status.
    pub(super) fn remove_submission_by_client_id(
        &mut self,
        client_message_id: &str,
    ) -> Option<ComposerSubmissionState> {
        self.remove_submission_where(|sub| {
            sub.message.client_message_id.as_deref() == Some(client_message_id)
        })
    }

    /// A steer has no optimistic feed item. Keep its local parts when the server echoes
    /// the text, even if delivery beats the RPC response or only item/completed arrives.
    pub(super) fn confirm_user_submission(
        &mut self,
        cid: &str,
        item: &Value,
    ) -> Option<PendingThreadMessage> {
        let was_pending = self
            .pending_steer
            .take_if(|s| s.client_message_id == cid)
            .is_some();
        let submission = self.remove_submission_by_client_id(cid);
        self.settle_composer_submissions();
        let submission = submission?;
        (was_pending
            || matches!(
                submission.status,
                ComposerSubmissionStatus::AcceptedSteer { .. }
            )
            || item.get("steerRequestId").and_then(Value::as_str).is_some())
        .then_some(submission.message)
    }

    /// Surfaces failed submissions in the composer's retry banner once nothing is in flight.
    ///
    /// While any submission is still sending or an accepted steer is unconsumed, failures wait
    /// where they are (an interrupt rejects every queued steer before `turn/completed`, so they
    /// all settle together). Then every failure moves into `composer_submission`; several are
    /// joined into one message in send order (texts separated by a blank line, all attachments,
    /// references de-duplicated) under a fresh client message id, so "Retry" resends all of
    /// them at once and nothing typed or attached is dropped. The joined retry keeps the
    /// originals and their ids until it is sent, so recovery can still drop one the server
    /// turns out to have accepted (see [`ThreadRuntime::remove_submission_where`]).
    pub(super) fn settle_composer_submissions(&mut self) {
        if self.displaced_submissions.is_empty()
            || self
                .displaced_submissions
                .iter()
                .chain(self.composer_submission.as_ref())
                .any(|sub| sub.status.is_unsettled())
        {
            return;
        }
        let failed: Vec<ComposerSubmissionState> = self
            .displaced_submissions
            .drain(..)
            .chain(self.composer_submission.take())
            .collect();
        self.composer_submission = merge_failed_submissions(failed);
    }

    fn next_feed_rev(&mut self) -> u64 {
        self.feed_rev = self.feed_rev.wrapping_add(1).max(1);
        self.feed_rev
    }

    fn align_item_revs(&mut self) {
        if self.item_revs.len() != self.feed.len() {
            let rev = if self.feed_rev == 0 {
                self.next_feed_rev()
            } else {
                self.feed_rev
            };
            self.item_revs.resize(self.feed.len(), rev);
        }
    }

    pub(crate) fn push_feed_item(&mut self, item: FeedItem) {
        let invalidate_errors = matches!(
            item,
            FeedItem::Error { .. }
                | FeedItem::Message {
                    role: FeedMessageRole::User,
                    ..
                }
        );
        if invalidate_errors {
            self.bump_error_items();
        }
        self.align_item_revs();
        let rev = self.next_feed_rev();
        self.feed.push(item);
        self.item_revs.push(rev);
    }

    /// Invalidates cached `FeedItem::Error` rows when Retry eligibility changes.
    pub(crate) fn bump_error_items(&mut self) {
        let mut rev = None;
        for idx in 0..self.feed.len() {
            if matches!(self.feed[idx], FeedItem::Error { .. }) {
                self.align_item_revs();
                let next = *rev.get_or_insert_with(|| self.next_feed_rev());
                if let Some(slot) = self.item_revs.get_mut(idx) {
                    *slot = next;
                }
            }
        }
    }

    pub(crate) fn remove_feed_item(&mut self, index: usize) -> FeedItem {
        self.align_item_revs();
        let _ = self.next_feed_rev();
        self.item_revs.remove(index);
        self.feed.remove(index)
    }

    pub(crate) fn retain_feed<F: FnMut(&FeedItem) -> bool>(&mut self, mut keep: F) {
        self.align_item_revs();
        let before = self.feed.len();
        let mut idx = 0usize;
        let mut kept_revs = Vec::with_capacity(self.item_revs.len());
        self.feed.retain(|item| {
            let k = keep(item);
            if k {
                kept_revs.push(self.item_revs[idx]);
            }
            idx += 1;
            k
        });
        self.item_revs = kept_revs;
        if self.feed.len() != before {
            let _ = self.next_feed_rev();
        }
    }

    pub(crate) fn clear_feed(&mut self) {
        if !self.feed.is_empty() || !self.item_revs.is_empty() {
            self.feed.clear();
            self.item_revs.clear();
            let _ = self.next_feed_rev();
        }
    }

    #[doc(hidden)]
    pub fn replace_feed(&mut self, next: Vec<FeedItem>) {
        self.feed = next;
        self.sync_item_revs();
    }

    pub(crate) fn bump_feed_item(&mut self, index: usize) {
        self.align_item_revs();
        let rev = self.next_feed_rev();
        if let Some(slot) = self.item_revs.get_mut(index) {
            *slot = rev;
        }
    }

    pub(crate) fn sync_item_revs(&mut self) {
        let rev = self.next_feed_rev();
        let len = self.feed.len();
        self.item_revs.clear();
        self.item_revs.resize(len, rev);
    }
}

/// Draft state for a thread composer or new-chat composer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerDraft {
    pub text: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<ReasoningEffortValue>,
    pub attachments: Vec<TurnAttachmentInputPart>,
    pub references: Vec<TurnReference>,
    pub busy_policy: ThreadBusyPolicy,
    pub submission_error: Option<String>,
}

impl ComposerDraft {
    /// True when nothing in the draft would be saved (no text, files, references or picks).
    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty()
            && self.attachments.is_empty()
            && self.references.is_empty()
            && self.provider.is_none()
            && self.model.is_none()
            && self.reasoning_effort.is_none()
    }
}

/// An unfinished new-chat prompt the previous desktop app saved under
/// `creationDrafts.research`. It is read on load only: `NativeReady` moves it into the landing
/// new-chat composer unless that composer already holds a draft, and the next save drops the
/// legacy entry so it cannot come back.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LegacyResearchDraft {
    /// The prompt with only the attachments that can be sent as saved.
    pub draft: ComposerDraft,
    /// File names of saved attachments that were left out: no readable bytes, a kind the
    /// composer cannot hold, or over the per-message attachment limits.
    pub dropped_attachments: Vec<String>,
}

/// The task-creation draft the native task form owns: workspace, title, objective and
/// idempotency key. When a draft saved by the old task form is loaded, its extra brief sections
/// (context, requirements, constraints, acceptance criteria, decisions, work plan) are folded into
/// `objective` so they stay visible and are submitted with the task.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskCreationDraftState {
    pub workspace_id: String,
    pub title: String,
    pub objective: String,
    pub idempotency_key: String,
}

impl TaskCreationDraftState {
    /// Whether the draft holds nothing the user wrote. A retry key on its own is not a draft:
    /// the previous app saved a fresh key with every empty form, and there is nothing to retry
    /// without a title or an objective.
    pub fn is_empty(&self) -> bool {
        self.title.trim().is_empty() && self.objective.trim().is_empty()
    }
}

/// LM Studio quick-start modal state used from model/chat flows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LmStudioStartModalState {
    pub workspace_id: String,
    pub thread_id: Option<String>,
    pub base_url: Option<String>,
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub can_auto_start: bool,
    pub starting: bool,
    pub error: Option<String>,
}

/// Currently inspected child subagent in `AgentRunViewer`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentViewerState {
    pub thread_id: String,
    pub agent_id: String,
    pub title: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NotificationTone {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

/// In-app toast notification record rendered by `views/shell`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationRecord {
    pub key: String,
    pub title: String,
    pub description: Option<String>,
    pub tone: NotificationTone,
    pub created_at_secs: u64,
    /// URL the toast offers to open or copy (an OAuth sign-in page), kept out of `description`
    /// because an unbreakable URL cannot wrap inside the toast.
    #[serde(default)]
    pub link: Option<String>,
    /// The chat an "Undo" button restores, on the notice shown after archiving it.
    #[serde(default)]
    pub undo_archive_thread_id: Option<String>,
}

/// Long-running operation indicator displayed by `views/shell` and `views/settings`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationState {
    pub key: String,
    pub label: String,
    pub busy: bool,
    pub error: Option<String>,
}

/// File explorer entry displayed in the context sidebar.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: Option<u64>,
    pub git_status: Option<String>,
}

/// Visual preview backed by an authorized file read.
#[derive(Clone, Debug)]
pub enum PreviewImage {
    Raster(rune::Image),
    Pdf(crate::views::preview::pdf::PdfPreview),
    Word(crate::views::preview::office::word::WordPreview),
}

impl PartialEq for PreviewImage {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Raster(a), Self::Raster(b)) => a.id() == b.id(),
            (Self::Pdf(a), Self::Pdf(b)) => a == b,
            (Self::Word(a), Self::Word(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for PreviewImage {}

/// File preview modal payload.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilePreviewState {
    pub workspace_id: String,
    pub path: String,
    pub title: String,
    pub content: Option<String>,
    pub is_binary: bool,
    pub is_markdown: bool,
    pub truncated: bool,
    pub error: Option<String>,
    #[serde(skip)]
    pub spreadsheet: Option<crate::views::preview::SpreadsheetPreviewData>,
    #[serde(skip)]
    pub image: Option<PreviewImage>,
    #[serde(default)]
    pub presentation: Option<Box<crate::views::preview::PresentationPreviewData>>,
}

/// Returns `true` for PowerPoint deck paths backed by `cowork/workspace/presentation/preview`.
pub fn is_presentation_preview_path(path: &str) -> bool {
    let lower = path.trim().to_ascii_lowercase();
    // A .pot file can also be a list of translations, so [`crate::native`] looks into it.
    [
        ".pptx", ".pptm", ".ppsx", ".ppsm", ".potx", ".potm", ".ppt", ".pps",
    ]
    .iter()
    .any(|extension| lower.ends_with(extension))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAuthMethodSpec {
    pub id: String,
    #[serde(rename = "type", default)]
    pub method_type: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub fields: Vec<String>,
    #[serde(default)]
    pub oauth_mode: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelSummary {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub custom: bool,
    pub supports_reasoning: bool,
    /// `true` when the model supports built-in reasoning (e.g. legacy Gemini 2.5 thinking)
    /// without exposing discrete `reasoning_efforts` levels for the composer slider.
    #[serde(default)]
    pub built_in_reasoning: bool,
    #[serde(default)]
    pub reasoning_efforts: Vec<String>,
    #[serde(default)]
    pub default_reasoning_effort: Option<String>,
    #[serde(default)]
    pub compaction: cowork_config::ModelCompactionMode,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSummary {
    pub id: String,
    pub name: String,
    pub configured: bool,
    pub models: Vec<ProviderModelSummary>,
    #[serde(default)]
    pub config: Value,
    #[serde(default)]
    pub capabilities: Value,
}

impl ProviderSummary {
    pub fn catalog_state(&self) -> Option<&str> {
        self.config
            .get("state")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn catalog_message(&self) -> Option<&str> {
        self.config
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatusSummary {
    pub provider: String,
    pub healthy: bool,
    #[serde(default)]
    pub connected: bool,
    pub auth_method: Option<String>,
    pub detail: Option<String>,
    #[serde(default)]
    pub saved_api_key_mask: Option<String>,
    #[serde(default)]
    pub saved_api_key_masks: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub saved_field_masks: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub usage: Option<Value>,
    #[serde(default)]
    pub rate_limits: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerSummary {
    pub name: String,
    pub enabled: bool,
    pub transport: String,
    pub status: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub auth_status: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub plugin_name: Option<String>,
    #[serde(default)]
    pub plugin_display_name: Option<String>,
    #[serde(default)]
    pub plugin_scope: Option<String>,
    #[serde(default)]
    pub auth_mode: Option<String>,
    #[serde(default)]
    pub auth_message: Option<String>,
    #[serde(default)]
    pub auth_state: Option<Value>,
    #[serde(default)]
    pub inherited: bool,
    pub config: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillSummary {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub description: String,
    pub scope: String,
    pub enabled: bool,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub update_available: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub installation_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSummary {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: String,
    pub version: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub update_available: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub skill_count: usize,
    /// How many of its skills Cowork replaces with built-in ones.
    #[serde(default)]
    pub built_in_skill_count: usize,
    #[serde(default)]
    pub mcp_count: usize,
    #[serde(default)]
    pub subagent_count: usize,
}

impl PluginSummary {
    /// Cowork has everything in this plugin built in and does not use it.
    pub fn is_built_in(&self) -> bool {
        self.skill_count > 0
            && self.built_in_skill_count == self.skill_count
            && self.mcp_count == 0
            && self.subagent_count == 0
    }

    pub fn display_label(&self) -> &str {
        self.display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentProfile {
    pub id: String,
    pub name: String,
    pub description: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub system_prompt: String,
    #[serde(default)]
    pub tool_preset: Option<String>,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub denied_tools: Vec<String>,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntry {
    pub key: String,
    pub content: String,
    pub updated_at: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopedMemoryEntry {
    #[serde(alias = "key")]
    pub id: String,
    #[serde(default)]
    pub scope: String,
    pub content: String,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub updated_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProfileDefinitionWire {
    #[serde(default = "default_profile_version")]
    pub version: u32,
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true_bool")]
    pub enabled: bool,
    #[serde(default = "default_base_role_value")]
    pub base_role: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub allowed_built_in_tools: Vec<String>,
    #[serde(default)]
    pub allowed_mcp_servers: Vec<String>,
    #[serde(default)]
    pub skill_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_task_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_context_mode: Option<String>,
}

fn default_profile_version() -> u32 {
    1
}

fn default_true_bool() -> bool {
    true
}

fn default_base_role_value() -> String {
    "default".to_string()
}

impl Default for AgentProfileDefinitionWire {
    fn default() -> Self {
        Self {
            version: 1,
            id: String::new(),
            display_name: String::new(),
            description: String::new(),
            enabled: true,
            base_role: "default".to_string(),
            prompt: String::new(),
            allowed_built_in_tools: Vec::new(),
            allowed_mcp_servers: Vec::new(),
            skill_names: Vec::new(),
            model: None,
            reasoning_effort: None,
            default_task_type: None,
            default_context_mode: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProfileCatalogEntry {
    pub scope: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub built_in: Option<bool>,
    #[serde(default)]
    pub locked: Option<bool>,
    #[serde(default)]
    pub effective: bool,
    #[serde(default)]
    pub shadowed: bool,
    #[serde(default)]
    pub workspace_disabled: Option<bool>,
    pub profile: AgentProfileDefinitionWire,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProfileDiagnostic {
    pub scope: String,
    pub path: String,
    pub severity: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProfilesRoots {
    pub global_dir: String,
    pub workspace_dir: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProfilesCatalogState {
    #[serde(default)]
    pub profiles: Vec<AgentProfileCatalogEntry>,
    #[serde(default)]
    pub effective_profiles: Vec<AgentProfileCatalogEntry>,
    #[serde(default)]
    pub diagnostics: Vec<AgentProfileDiagnostic>,
    #[serde(default)]
    pub roots: Option<AgentProfilesRoots>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProfileUpsertInputWire {
    pub scope: String,
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true_bool")]
    pub enabled: bool,
    #[serde(default = "default_base_role_value")]
    pub base_role: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub allowed_built_in_tools: Vec<String>,
    #[serde(default)]
    pub allowed_mcp_servers: Vec<String>,
    #[serde(default)]
    pub skill_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_task_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_context_mode: Option<String>,
}

impl Default for AgentProfileUpsertInputWire {
    fn default() -> Self {
        Self {
            scope: "workspace".to_string(),
            id: String::new(),
            display_name: String::new(),
            description: String::new(),
            enabled: true,
            base_role: "default".to_string(),
            prompt: String::new(),
            allowed_built_in_tools: Vec::new(),
            allowed_mcp_servers: Vec::new(),
            skill_names: Vec::new(),
            model: None,
            reasoning_effort: None,
            default_task_type: None,
            default_context_mode: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSummaryView {
    pub id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub source_session_id: Option<String>,
    pub title: String,
    pub status: String,
    pub schedule: Option<String>,
    pub last_run_at: Option<i64>,
    #[serde(default)]
    pub revision: i64,
    #[serde(default)]
    pub objective: String,
    #[serde(default)]
    pub pending_question_count: usize,
    #[serde(default)]
    pub blocking_question_count: usize,
    #[serde(default)]
    pub active_blocker_count: usize,
    #[serde(default)]
    pub completed_work_item_count: usize,
    #[serde(default)]
    pub total_work_item_count: usize,
    #[serde(default)]
    pub updated_at: String,
}

impl TaskSummaryView {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            "completed" | "cancelled" | "failed" | "accepted"
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskArtifactView {
    pub id: String,
    pub name: String,
    pub path: String,
    pub mime_type: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub work_item_id: Option<String>,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub latest_version_id: Option<String>,
    #[serde(default)]
    pub accepted_version_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskThreadView {
    pub session_id: String,
    pub title: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRecordView {
    pub summary: TaskSummaryView,
    pub prompt: String,
    pub questions: Value,
    pub artifacts: Vec<TaskArtifactView>,
    pub runs: Vec<WorkflowRunView>,
    #[serde(default)]
    pub active_artifact_detail: Option<Value>,
    #[serde(default)]
    pub artifact_details_by_id: HashMap<String, Value>,
    #[serde(default)]
    pub artifact_previews_by_version_id: HashMap<String, Value>,
    #[serde(default)]
    pub selected_artifact_version_id: Option<String>,
    #[serde(default)]
    pub blockers: Value,
    #[serde(default)]
    pub work_items: Value,
    #[serde(default)]
    pub threads: Vec<TaskThreadView>,
    #[serde(default)]
    pub requirements: Value,
    #[serde(default)]
    pub activity: Vec<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunView {
    pub id: String,
    pub workflow_name: String,
    pub status: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedThreadSummary {
    pub id: String,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub title: String,
    pub archived_at: i64,
}

/// Sentinel stored in `landing_workspace_id` when "Quick chat" is selected on the landing page
/// before a backing `one_off_chat` workspace record exists on disk.
pub const ONE_OFF_LANDING_SENTINEL: &str = "__one_off__";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupCheckpointSummary {
    pub id: String,
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub changed: bool,
    #[serde(default)]
    pub patch_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub target_session_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub lifecycle: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub working_directory: String,
    #[serde(default)]
    pub backup_directory: Option<String>,
    #[serde(default)]
    pub original_snapshot_kind: String,
    #[serde(default)]
    pub original_snapshot_bytes: Option<u64>,
    #[serde(default)]
    pub checkpoint_bytes_total: Option<u64>,
    #[serde(default)]
    pub total_bytes: Option<u64>,
    #[serde(default)]
    pub checkpoints: Vec<BackupCheckpointSummary>,
    #[serde(default)]
    pub created_at_iso: String,
    #[serde(default)]
    pub updated_at_iso: String,
    #[serde(default)]
    pub closed_at_iso: Option<String>,
    #[serde(default)]
    pub failure_reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupDeltaFileView {
    pub path: String,
    pub change: String,
    pub kind: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupDeltaView {
    pub target_session_id: String,
    pub checkpoint_id: String,
    #[serde(default)]
    pub baseline_label: String,
    #[serde(default)]
    pub current_label: String,
    #[serde(default)]
    pub added: usize,
    #[serde(default)]
    pub modified: usize,
    #[serde(default)]
    pub deleted: usize,
    #[serde(default)]
    pub files: Vec<BackupDeltaFileView>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsageBreakdown {
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub turns: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    /// `None` when the server could not price this usage (custom or unpriced model).
    #[serde(default)]
    pub estimated_cost_usd: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    /// `None` when the server reported no estimate (`estimatedTotalCostUsd: null`,
    /// `costTrackingAvailable: false`); never coerced to a zero cost.
    #[serde(default)]
    pub estimated_cost_usd: Option<f64>,
    #[serde(default)]
    pub by_model: HashMap<String, ModelUsageBreakdown>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedPhoneSummary {
    pub id: String,
    pub name: String,
    pub paired_at: i64,
    pub permissions: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAccessState {
    pub available: bool,
    pub running: bool,
    pub pairing_url: Option<String>,
    pub trusted_phones: Vec<TrustedPhoneSummary>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub relay_url: Option<String>,
    /// The workspace whose server carries Remote Access; turning it off restarts that server.
    #[serde(default)]
    pub workspace_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdaterState {
    pub status: String,
    pub version: Option<String>,
    pub notes: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub current_version: String,
    #[serde(default)]
    pub available_version: Option<String>,
    #[serde(default)]
    pub download_progress: Option<f32>,
    #[serde(default)]
    pub downloaded_bytes: Option<u64>,
    #[serde(default)]
    pub total_bytes: Option<u64>,
    #[serde(default)]
    pub bytes_per_second: Option<u64>,
    #[serde(default)]
    pub packaged: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsBundleState {
    pub path: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub upload_configured: bool,
    #[serde(default)]
    pub upload_enabled: bool,
    #[serde(default)]
    pub uploaded: bool,
    #[serde(default)]
    pub diagnostic_id: Option<String>,
    #[serde(default)]
    pub upload_url: Option<String>,
    #[serde(default)]
    pub upload_message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnboardingState {
    pub completed: bool,
    pub dismissed: bool,
    pub completed_steps: HashSet<String>,
}

/// Consent flags, all off by default. A flag missing from a saved document is off; it never
/// invalidates the flags that are present.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PrivacyTelemetrySettings {
    pub crash_reports_enabled: bool,
    pub product_analytics_enabled: bool,
    pub ai_trace_telemetry_enabled: bool,
    pub ai_trace_payloads_enabled: bool,
    pub diagnostics_upload_enabled: bool,
    pub cloud_sync_enabled: bool,
}

/// Persisted desktop preferences owned by `native/` persistence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopSettings {
    pub theme: ThemePreference,
    #[serde(default)]
    pub accent_palette: AccentPalette,
    #[serde(default)]
    pub motion_style: crate::motion::MotionStyle,
    pub reduced_transparency: bool,
    pub high_contrast: bool,
    pub reduce_motion: bool,
    pub inject_context: bool,
    pub developer_mode: bool,
    pub show_hidden_files: bool,
    pub per_workspace_settings: bool,
    pub quick_chat_icon_enabled: bool,
    pub quick_chat_shortcut_enabled: bool,
    pub quick_chat_shortcut: String,
    #[serde(default = "default_true_bool")]
    pub show_menu_bar: bool,
    pub archived_chats_auto_delete_days: u32,
    pub sidebar_section_order: Vec<SidebarSectionKey>,
    pub privacy_telemetry: PrivacyTelemetrySettings,
    /// LM Studio model ids the user hid from the model picker, de-duplicated. Stored
    /// at `providerUiState.lmstudio.hiddenModels`, as the previous desktop app did; global, not
    /// per workspace, and not part of cloud sync.
    #[serde(default)]
    pub lmstudio_hidden_models: Vec<String>,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            theme: ThemePreference::System,
            accent_palette: AccentPalette::default(),
            motion_style: crate::motion::MotionStyle::default(),
            reduced_transparency: false,
            high_contrast: false,
            reduce_motion: false,
            inject_context: true,
            developer_mode: false,
            show_hidden_files: false,
            per_workspace_settings: false,
            quick_chat_icon_enabled: true,
            quick_chat_shortcut_enabled: true,
            quick_chat_shortcut: "CommandOrControl+Shift+Space".to_string(),
            show_menu_bar: true,
            archived_chats_auto_delete_days: 0,
            sidebar_section_order: vec![
                SidebarSectionKey::Pinned,
                SidebarSectionKey::Tasks,
                SidebarSectionKey::Chats,
                SidebarSectionKey::Workspaces,
            ],
            privacy_telemetry: PrivacyTelemetrySettings::default(),
            lmstudio_hidden_models: Vec::new(),
        }
    }
}

#[cfg(debug_assertions)]
pub(crate) const DEV_RESTART_STATE_VERSION: u32 = 1;

/// Ephemeral UI state preserved across dev-launcher restarts via `rune::App::dev_state`.
#[cfg(debug_assertions)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct DevRestartState {
    pub version: u32,
    pub nav: NavigationSnapshot,
    pub active_workspace_id: Option<String>,
    pub sidebar_open: bool,
    pub sidebar_width: f32,
    pub context_sidebar_open: bool,
    pub context_sidebar_width: f32,
    pub command_palette_open: bool,
    pub command_palette_query: String,
    pub search_overlay_open: bool,
    pub composer_key: String,
    pub composer_text: String,
}

/// Bundle read/written by `native/` persistence.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedDesktopState {
    pub settings: DesktopSettings,
    pub workspaces: Vec<WorkspaceRecord>,
    #[serde(default)]
    pub threads: Vec<ThreadRecord>,
    pub workspace_order: Vec<String>,
    pub collapsed_workspace_ids: Vec<String>,
    #[serde(default)]
    pub collapsed_sidebar_sections: Vec<SidebarSectionKey>,
    pub active_workspace_id: Option<String>,
    pub active_thread_id: Option<String>,
    pub onboarding: OnboardingState,
    pub feature_flags: HashMap<String, bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product_analytics: Option<Value>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub composer_drafts: HashMap<String, ComposerDraft>,
    #[serde(default)]
    pub task_creation_draft: TaskCreationDraftState,
    /// Load-only: the previous app's pending new-chat prompt (`creationDrafts.research`).
    #[serde(skip)]
    pub legacy_research_draft: Option<LegacyResearchDraft>,
    /// When true, `merge_core_snapshot_into_document` preserves server-added on-disk workspaces
    /// not yet reconciled into the UI snapshot unless explicitly listed in `removed_workspace_ids`.
    #[serde(skip)]
    pub preserve_unlisted_workspaces: bool,
    /// Workspace IDs explicitly removed by the user in this save delta.
    #[serde(skip)]
    pub removed_workspace_ids: Vec<String>,
}

/// Feature flag metadata matching `src/shared/featureFlags.ts`.
pub const FEATURE_FLAG_DEFINITIONS: &[(&str, bool, Option<&str>, bool)] = &[
    ("menuBar", true, None, false),
    (
        "remoteAccess",
        false,
        Some("COWORK_ENABLE_REMOTE_ACCESS"),
        false,
    ),
    ("workspacePicker", true, None, false),
    ("workspaceLifecycle", true, None, false),
    ("openAiNativeConnectors", false, None, false),
    ("canvas", false, Some("COWORK_ENABLE_CANVAS"), false),
    ("tasks", false, Some("COWORK_ENABLE_TASKS"), false),
    ("workflows", false, Some("COWORK_ENABLE_WORKFLOWS"), false),
];

fn parse_boolean_flag(value: Option<&str>) -> Option<bool> {
    let normalized = value?.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

pub(super) fn is_desktop_preference(id: &str) -> bool {
    matches!(id, "tasks" | "canvas" | "remoteAccess")
}

/// Environment policy takes precedence over the switches in Settings → Desktop.
pub(crate) fn desktop_feature_env_override(id: &str) -> Option<bool> {
    if !is_desktop_preference(id) {
        return None;
    }
    let key = FEATURE_FLAG_DEFINITIONS.iter().find(|def| def.0 == id)?.2?;
    parse_boolean_flag(std::env::var(key).ok().as_deref())
}

/// Packaged builds accept stored choices only for the user-facing switches.
/// Developer flags retain their existing development-only override precedence.
pub fn resolve_feature_flags_with_env<F>(
    is_packaged: bool,
    overrides: &HashMap<String, bool>,
    env_var: F,
) -> HashMap<String, bool>
where
    F: Fn(&str) -> Option<String>,
{
    let mut values = if is_packaged {
        HashMap::new()
    } else {
        overrides.clone()
    };
    for &(id, default_enabled, env_key, packaged_forced_off) in FEATURE_FLAG_DEFINITIONS {
        let env = env_key.and_then(|key| parse_boolean_flag(env_var(key).as_deref()));
        let saved = overrides.get(id).copied();
        let enabled = if is_packaged && packaged_forced_off {
            false
        } else if is_desktop_preference(id) {
            env.or(saved).unwrap_or(default_enabled)
        } else if is_packaged {
            env.unwrap_or(default_enabled)
        } else {
            saved.or(env).unwrap_or(default_enabled)
        };
        values.insert(id.to_string(), enabled);
    }
    values
}

/// Resolves desktop feature flags against the current process environment.
pub fn resolve_feature_flags(
    is_packaged: bool,
    overrides: &HashMap<String, bool>,
) -> HashMap<String, bool> {
    resolve_feature_flags_with_env(is_packaged, overrides, |key| std::env::var(key).ok())
}

/// Non-serialized service handles for background workers and test capture.
pub struct AppServices {
    pub waker: Option<rune::Waker>,
    pub(crate) poll_waker: Option<rune::Waker>,
    pub(crate) wake_pending: Option<Arc<AtomicBool>>,
    pub(crate) async_render_dirty: Option<Arc<AtomicBool>>,
    pub event_tx: mpsc::UnboundedSender<StoreEvent>,
    pub event_rx: mpsc::UnboundedReceiver<StoreEvent>,
    pub ws_tx: Option<mpsc::UnboundedSender<WsCommand>>,
    pub native_tx: Option<mpsc::UnboundedSender<NativeCommand>>,
    pub window_tx: Option<mpsc::UnboundedSender<WindowCommand>>,
    /// Test capture queues used when worker threads are not attached.
    pub emitted_ws_commands: Vec<WsCommand>,
    pub emitted_native_commands: Vec<NativeCommand>,
    pub emitted_window_commands: Vec<WindowCommand>,
    pub(super) next_rpc_id: u64,
    pub(super) next_request_tag: u64,
}

impl Default for AppServices {
    fn default() -> Self {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        Self {
            waker: None,
            poll_waker: None,
            wake_pending: None,
            async_render_dirty: None,
            event_tx,
            event_rx,
            ws_tx: None,
            native_tx: None,
            window_tx: None,
            emitted_ws_commands: Vec::new(),
            emitted_native_commands: Vec::new(),
            emitted_window_commands: Vec::new(),
            next_rpc_id: 1,
            next_request_tag: 1,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PendingThreadModelRollback {
    pub(super) thread_id: String,
    pub(super) previous_thread_provider: Option<String>,
    pub(super) previous_thread_model: Option<String>,
    pub(super) previous_thread_reasoning_effort: Option<String>,
    pub(super) requested_provider: String,
    pub(super) requested_model: String,
    pub(super) optimistic_thread_reasoning_effort: Option<String>,
    pub(super) optimistic_composer_reasoning_effort: Option<ReasoningEffortValue>,
    pub(super) composer: Option<ComposerModelRollbackSnapshot>,
}

/// The composer key a window showed and the shared draft text for it, as of the end of that
/// window's last turn.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ComposerSyncPoint {
    pub(super) key: String,
    pub(super) text: String,
}

/// Root reactive UI & client state rendered by Rune views.
pub struct AppState {
    pub services: AppServices,
    pub window_mode: WindowMode,
    pub thread_window_target: Option<String>,
    pub thread_window_bound_thread_id: Option<String>,
    pub thread_window_bind_pending: bool,
    pub nav: NavigationHistory,
    pub sidebar: PaneState,
    pub context_sidebar: PaneState,
    pub sidebar_search: String,
    pub sidebar_search_edit: TextEdit,
    pub command_palette_open: bool,
    pub command_palette_query: String,
    pub command_palette_edit: TextEdit,
    pub quick_chat_open: bool,
    pub onboarding: OnboardingState,
    pub desktop_settings: DesktopSettings,
    pub feature_flags: HashMap<String, bool>,
    pub feature_flag_overrides: HashMap<String, bool>,
    pub workspaces: Vec<WorkspaceRecord>,
    pub workspace_order: Vec<String>,
    pub collapsed_workspace_ids: HashSet<String>,
    pub collapsed_sidebar_sections: HashSet<SidebarSectionKey>,
    pub active_workspace_id: Option<String>,
    pub landing_workspace_id: Option<String>,
    pub workspace_runtime_by_id: HashMap<String, WorkspaceRuntime>,
    pub workspace_socket_by_id: HashMap<String, WsConnectionState>,
    pub workspace_ws_epoch_by_id: HashMap<String, u64>,
    pub workspace_creation_preflight: Option<CreationPreflightResult>,
    pub threads: Vec<ThreadRecord>,
    pub thread_sections: Vec<ThreadSection>,
    pub thread_runtime_by_id: HashMap<String, ThreadRuntime>,
    pub pending_thread_messages: HashMap<String, VecDeque<PendingThreadMessage>>,
    pub composer_drafts: HashMap<String, ComposerDraft>,
    pub composer_edit: TextEdit,
    /// Window-local: the shared draft this window's composer agreed with when its last turn
    /// ended (`end_window_turn`), so the next turn can tell another window's edit from its own.
    pub(crate) composer_sync_point: Option<ComposerSyncPoint>,
    pub agent_viewer: Option<AgentViewerState>,
    pub lmstudio_start_modal: Option<LmStudioStartModalState>,
    pub pending_external_url: Option<String>,
    pub pending_confirm_dialog: Option<ConfirmDialogRequest>,
    /// `cowork/view/show` requests waiting for the user to come back to that chat.
    pub(crate) later_view_shows: HashMap<String, super::view_show::LaterViewShow>,
    pub active_file_preview: Option<FilePreviewState>,
    pub preview_ui: crate::views::preview::PreviewUiState,
    pub toasts: Vec<NotificationRecord>,
    pub operations_by_key: HashMap<String, OperationState>,
    pub tasks: Vec<TaskSummaryView>,
    pub active_task: Option<TaskRecordView>,
    pub workflow_runs: Vec<WorkflowRunView>,
    pub explorer_entries_by_dir: HashMap<String, Vec<WorkspaceFileEntry>>,
    pub explorer_entries_by_workspace: HashMap<(String, String), Vec<WorkspaceFileEntry>>,
    pub explorer_expanded_dirs: HashSet<String>,
    pub provider_catalog: Vec<ProviderSummary>,
    pub provider_auth_methods: HashMap<String, Vec<String>>,
    pub provider_auth_method_specs: HashMap<String, Vec<ProviderAuthMethodSpec>>,
    pub default_model_by_provider: HashMap<String, String>,
    pub last_auth_challenge: Option<Value>,
    pub last_auth_result: Option<Value>,
    pub codex_app_server_status: Option<Value>,
    pub provider_runtime_status_by_id: HashMap<String, Value>,
    pub lmstudio_local_status: Option<Value>,
    pub mcp_servers: Vec<McpServerSummary>,
    pub mcp_validation_by_server: HashMap<String, Value>,
    pub mcp_auth_challenge: Option<Value>,
    pub mcp_auth_result: Option<Value>,
    pub marketplaces: Vec<Value>,
    pub openai_native_connectors: Vec<Value>,
    pub skills: Vec<SkillSummary>,
    pub skill_installations: Vec<Value>,
    pub available_skills: Vec<Value>,
    pub effective_skills: Vec<Value>,
    pub skill_scopes: Vec<Value>,
    pub plugins: Vec<PluginSummary>,
    pub installed_plugin_entries: Vec<Value>,
    pub available_plugins: Vec<Value>,
    pub plugin_catalog_warnings: Vec<String>,
    pub subagents: Vec<SubagentProfile>,
    pub agent_profiles_catalog: AgentProfilesCatalogState,
    pub memory_entries: Vec<MemoryEntry>,
    pub scoped_memories: Vec<ScopedMemoryEntry>,
    pub advanced_memories: Vec<Value>,
    pub archived_threads: Vec<ArchivedThreadSummary>,
    pub backups: Vec<BackupSummary>,
    pub backup_delta: Option<BackupDeltaView>,
    pub last_backup_restore: Option<Value>,
    pub usage_summary: Option<UsageSummary>,
    pub usage_by_thread: HashMap<String, Value>,
    pub runtime_diagnostics: Option<RuntimeDiagnosticsReadResult>,
    pub diagnostics_bundle: Option<DiagnosticsBundleState>,
    pub telemetry_status: Option<Value>,
    pub quick_chat_shortcut_error: Option<String>,
    pub commands_by_workspace: HashMap<String, Vec<CommandInfo>>,
    pub attachment_previews_by_key: HashMap<String, Vec<AttachmentPreviewMeta>>,
    pub image_bytes_by_request: HashMap<String, (Option<String>, Vec<u8>)>,
    pub(crate) image_bytes_order: VecDeque<String>,
    pub(crate) image_bytes_total: usize,
    pub remote_access: RemoteAccessState,
    pub updater: UpdaterState,
    pub pending_rpc_meta: HashMap<u64, PendingRpcMeta>,
    pub chat_ui: crate::views::chat::ChatUiState,
    pub settings_ui: crate::views::settings::SettingsUiState,
    pub shell_ui: crate::views::shell::ShellUiState,
    pub(crate) pending_draft_threads_by_rpc_id: HashMap<u64, String>,
    pub(crate) pending_draft_config_by_rpc_id: HashMap<u64, String>,
    pub(crate) pending_reasoning_effort_config_by_rpc_id:
        HashMap<u64, (String, Option<String>, String)>,
    pub(crate) pending_model_set_by_rpc_id: HashMap<u64, PendingThreadModelRollback>,
    pub(crate) pending_picker_composer_by_request: HashMap<String, String>,
    pub native_ready: bool,
    pub is_packaged: bool,
    pub system_dark_override: Option<bool>,
    /// Optional platform override used by scenes/tests to preview Linux/Windows/macOS chrome.
    pub menu_platform_override: Option<DesktopPlatformOverride>,
    /// Deferred menu command ID dispatched on the next `poll_app` after popup/modal focus returns.
    pub pending_menu_command: Option<String>,
    /// Set when navigation swaps the main pane (another thread or view); `poll_app` answers with
    /// `Tx::settle` so the new pane lands on one frame instead of animating its rows in.
    pub(crate) settle_after_navigation: bool,
    /// Armed on live Light/Dark, Accent, or contrast changes so the triggering commit crossfades
    /// surfaces smoothly in premultiplied OKLab via `Tx::color_motion`.
    pub(crate) pending_color_motion: Option<rune::Spring>,
    /// True once the initial frame has presented; prevents theme color-blending on startup.
    pub(crate) visual_bootstrapped: bool,
    /// True when started under a static Rune `--scene`; prevents `NativeReady` from overwriting scene state.
    pub scene_mode: bool,
    /// Only set by the offline `activity` comparison scene.
    pub(crate) activity_preview: bool,
    /// Transient UI state restored from `App::dev_state` after a dev restart; applied once
    /// `StoreEvent::NativeReady` finishes hydrating persisted workspaces and threads.
    #[cfg(debug_assertions)]
    pub(crate) pending_dev_state: Option<DevRestartState>,
    /// Wall-clock Unix epoch seconds for timestamps, relative age labels, and timers.
    pub now_secs: f64,
    /// Monotonic Rune frame-loop elapsed seconds passed to `poll_app` (used with `tx.wake_at`).
    pub app_elapsed_secs: f64,
    /// Whole wall-clock second that live elapsed labels (busy activity-group headers) render
    /// with. Unlike `now_secs`, which `poll_app` refreshes on every poll without committing, this
    /// only advances in `tick_live_clock` alongside a commit, so rows built at layout time
    /// (virtual feed rows, scroll paint-keep) never see a newer second than the last commit did.
    pub(crate) live_clock_second: Option<i64>,
    pub ui_scale: f32,
    pub canvas_document: Option<CanvasDocumentSession>,
    pub pending_canvas_transition: Option<PendingCanvasTransition>,
    pub(crate) pending_canvas_prompt: Option<PendingCanvasPrompt>,
    /// Saved task-creation draft for a project other than the restored active one; kept
    /// (and re-saved) until that project is selected.
    pub(crate) deferred_task_creation_draft: Option<TaskCreationDraftState>,
    pub canvas_discard_confirm: Option<PendingCanvasTransition>,
    pub product_analytics: Option<Value>,
    pub(crate) pending_launchable_open_path: Option<String>,
    /// The server restart waiting for the user to confirm that it may interrupt running chats.
    pub(crate) pending_interrupting_action: Option<Action>,
    pub(crate) last_launchable_window: WindowMode,
    pub(crate) pending_launchable_paths_by_window: HashMap<WindowMode, String>,
    pub(crate) pending_confirm_dialogs_by_window: HashMap<WindowMode, ConfirmDialogRequest>,
    pub(crate) canvas_generation_seq: u64,
    pub(crate) pending_canvas_rpcs: HashMap<u64, PendingCanvasRpc>,
    pub(crate) pending_presentation_rpcs: HashMap<u64, PendingPresentationRpc>,
    pub(crate) pending_defaults_apply_by_workspace: HashMap<String, PendingWorkspaceDefaultsApply>,
    pub(crate) in_flight_defaults_apply_by_rpc_id: HashMap<u64, (String, u64)>,
    pub(crate) pending_task_artifact_rpcs: HashMap<u64, PendingTaskArtifactRpc>,
    pub(crate) pending_task_questions_rpcs: HashMap<u64, PendingTaskQuestionsRpc>,
    pub(crate) pending_workspace_list_rpcs: HashMap<u64, (String, u64)>,
    pub(crate) pending_provider_catalog_refresh_rpcs: HashMap<u64, (String, Option<String>)>,
    pub(crate) pending_provider_catalog_read_rpcs: HashMap<u64, (String, Option<String>)>,
    pub(crate) pending_provider_api_key_rpcs: HashMap<u64, (String, String)>,
    pub(crate) queued_provider_catalog_refresh: HashSet<String>,
    pub(crate) pending_model_pref_updates: HashMap<u64, PendingModelPrefUpdate>,
    /// Confirmed `setEnabled` toggles kept while an older `catalog/read` is still in flight
    /// so its stale snapshot cannot revert a toggle that already succeeded.
    pub(crate) recently_confirmed_model_prefs: HashMap<(String, String), (bool, u64)>,
    pub(crate) pending_provider_runtime_status_rpcs: HashMap<u64, (String, String)>,
    pub(crate) workspace_list_refresh_queued: HashSet<String>,
    pub(crate) workspace_mutation_seq: u64,
    pub(crate) pending_removed_workspace_ids: HashSet<String>,
    pub(crate) pending_task_feedback_rpcs: HashMap<u64, (String, String)>,
    pub(crate) pending_task_create_rpc: Option<(u64, String)>,
    pub(crate) pending_agent_profile_upsert_rpc: Option<(u64, String)>,
    pub(crate) pending_mcp_upsert_rpc: Option<(u64, String)>,
    pub(crate) pending_lmstudio_start_rpc: Option<(u64, String)>,
    pub(crate) pending_section_create_by_rpc_id: HashMap<u64, PendingThreadSectionCreate>,
    pub(crate) pending_project_move_by_rpc_id: HashMap<u64, PendingThreadProjectMove>,
    pub(crate) pending_memory_upsert_rpc: Option<PendingMemoryEditorSave>,
    /// At most one manual generation per workspace. A missing request ID means
    /// the workspace has yet to finish connecting.
    pub(crate) pending_memory_generation: HashMap<String, (String, Option<u64>)>,
    pub(crate) pending_advanced_memory_upsert_rpc: Option<PendingMemoryEditorSave>,
    pub(crate) active_file_preview_request_id: Option<String>,
    pub(crate) opening_file: Option<crate::views::preview::opening::Opening>,
    pub(crate) pending_hydrate_threads_by_rpc_id: HashMap<u64, String>,
    pub(crate) pending_resume_threads_by_rpc_id: HashMap<u64, String>,
    pub(crate) pending_delete_threads_by_rpc_id: HashMap<u64, String>,
    pub(crate) pending_local_transcript_request_by_thread: HashMap<String, String>,
    pub(crate) last_applied_provider_catalog_rpc_id: u64,
    pub(crate) last_applied_provider_catalog_by_provider: HashMap<String, u64>,
    pub(crate) last_applied_openai_connectors_rpc_id: u64,
    pub(crate) last_applied_marketplaces_rpc_id: u64,
    pub(crate) pending_workspace_server_starts: HashSet<String>,
    pub(crate) pending_thread_change_by_rpc_id: HashMap<u64, PendingThreadChange>,
    pub(crate) subscribed_threads_by_workspace: HashMap<String, HashSet<String>>,
    pub(crate) pending_upload_stages_by_key: HashMap<String, usize>,
    pub(crate) persisted_active_thread_id: Option<String>,
    pub(crate) rekeyed_thread_ids: HashMap<String, String>,
    pub rekeyed_gen: u64,
    pub last_reconciled_rekeyed_gen: u64,
    pub(crate) latest_creation_preflight_rpc_id: Option<u64>,
    pub(crate) notified_task_input_ids: HashSet<String>,
    pub(crate) shared_dirty: bool,
    pub threads_rev: u64,
    pub workspaces_rev: u64,
    pub explorer_rev: u64,
    pub settings_rev: u64,
    pub skills_rev: u64,
    pub provider_catalog_rev: u64,
    pub workspace_canonical_root_by_id: HashMap<String, (String, String)>,
    pub persist_dirty_since: Option<std::time::Instant>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            services: AppServices::default(),
            window_mode: WindowMode::Main,
            thread_window_target: None,
            thread_window_bound_thread_id: None,
            thread_window_bind_pending: false,
            nav: NavigationHistory::default(),
            sidebar: PaneState::new(theme::layout::SIDEBAR_DEFAULT_WIDTH).range(
                theme::layout::SIDEBAR_MIN_WIDTH,
                theme::layout::SIDEBAR_MAX_WIDTH,
            ),
            context_sidebar: PaneState::new(theme::layout::CONTEXT_SIDEBAR_DEFAULT_WIDTH)
                .range(
                    theme::layout::CONTEXT_SIDEBAR_MIN_WIDTH,
                    theme::layout::CONTEXT_SIDEBAR_MAX_WIDTH,
                )
                .collapsed(),
            sidebar_search: String::new(),
            sidebar_search_edit: TextEdit::new(""),
            command_palette_open: false,
            command_palette_query: String::new(),
            command_palette_edit: TextEdit::new(""),
            quick_chat_open: false,
            onboarding: OnboardingState::default(),
            desktop_settings: DesktopSettings::default(),
            feature_flags: HashMap::new(),
            feature_flag_overrides: HashMap::new(),
            workspaces: Vec::new(),
            workspace_order: Vec::new(),
            collapsed_workspace_ids: HashSet::new(),
            collapsed_sidebar_sections: HashSet::new(),
            active_workspace_id: None,
            landing_workspace_id: None,
            workspace_runtime_by_id: HashMap::new(),
            workspace_socket_by_id: HashMap::new(),
            workspace_ws_epoch_by_id: HashMap::new(),
            workspace_creation_preflight: None,
            threads: Vec::new(),
            thread_sections: Vec::new(),
            thread_runtime_by_id: HashMap::new(),
            pending_thread_messages: HashMap::new(),
            composer_drafts: HashMap::new(),
            composer_edit: TextEdit::new(""),
            composer_sync_point: None,
            agent_viewer: None,
            lmstudio_start_modal: None,
            pending_external_url: None,
            pending_confirm_dialog: None,
            later_view_shows: HashMap::new(),
            active_file_preview: None,
            preview_ui: crate::views::preview::PreviewUiState::default(),
            toasts: Vec::new(),
            operations_by_key: HashMap::new(),
            tasks: Vec::new(),
            active_task: None,
            workflow_runs: Vec::new(),
            explorer_entries_by_dir: HashMap::new(),
            explorer_entries_by_workspace: HashMap::new(),
            explorer_expanded_dirs: HashSet::new(),
            provider_catalog: Vec::new(),
            provider_auth_methods: HashMap::new(),
            provider_auth_method_specs: HashMap::new(),
            default_model_by_provider: HashMap::new(),
            last_auth_challenge: None,
            last_auth_result: None,
            codex_app_server_status: None,
            provider_runtime_status_by_id: HashMap::new(),
            lmstudio_local_status: None,
            mcp_servers: Vec::new(),
            mcp_validation_by_server: HashMap::new(),
            mcp_auth_challenge: None,
            mcp_auth_result: None,
            marketplaces: Vec::new(),
            openai_native_connectors: Vec::new(),
            skills: Vec::new(),
            skill_installations: Vec::new(),
            available_skills: Vec::new(),
            effective_skills: Vec::new(),
            skill_scopes: Vec::new(),
            plugins: Vec::new(),
            installed_plugin_entries: Vec::new(),
            available_plugins: Vec::new(),
            plugin_catalog_warnings: Vec::new(),
            subagents: Vec::new(),
            agent_profiles_catalog: AgentProfilesCatalogState::default(),
            memory_entries: Vec::new(),
            scoped_memories: Vec::new(),
            advanced_memories: Vec::new(),
            archived_threads: Vec::new(),
            backups: Vec::new(),
            backup_delta: None,
            last_backup_restore: None,
            usage_summary: None,
            usage_by_thread: HashMap::new(),
            runtime_diagnostics: None,
            diagnostics_bundle: None,
            telemetry_status: None,
            quick_chat_shortcut_error: None,
            commands_by_workspace: HashMap::new(),
            attachment_previews_by_key: HashMap::new(),
            image_bytes_by_request: HashMap::new(),
            image_bytes_order: VecDeque::new(),
            image_bytes_total: 0,
            remote_access: RemoteAccessState::default(),
            updater: UpdaterState::default(),
            pending_rpc_meta: HashMap::new(),
            chat_ui: crate::views::chat::ChatUiState::default(),
            settings_ui: crate::views::settings::SettingsUiState::default(),
            shell_ui: crate::views::shell::ShellUiState::default(),
            pending_draft_threads_by_rpc_id: HashMap::new(),
            pending_draft_config_by_rpc_id: HashMap::new(),
            pending_reasoning_effort_config_by_rpc_id: HashMap::new(),
            pending_model_set_by_rpc_id: HashMap::new(),
            pending_picker_composer_by_request: HashMap::new(),
            native_ready: false,
            is_packaged: false,
            system_dark_override: None,
            menu_platform_override: None,
            pending_menu_command: None,
            settle_after_navigation: false,
            pending_color_motion: None,
            visual_bootstrapped: false,
            scene_mode: false,
            activity_preview: false,
            #[cfg(debug_assertions)]
            pending_dev_state: None,
            now_secs: 0.0,
            app_elapsed_secs: 0.0,
            live_clock_second: None,
            ui_scale: DEFAULT_UI_SCALE,
            canvas_document: None,
            pending_canvas_transition: None,
            pending_canvas_prompt: None,
            deferred_task_creation_draft: None,
            canvas_discard_confirm: None,
            product_analytics: None,
            pending_launchable_open_path: None,
            pending_interrupting_action: None,
            last_launchable_window: WindowMode::Main,
            pending_launchable_paths_by_window: HashMap::new(),
            pending_confirm_dialogs_by_window: HashMap::new(),
            canvas_generation_seq: 1,
            pending_canvas_rpcs: HashMap::new(),
            pending_presentation_rpcs: HashMap::new(),
            pending_defaults_apply_by_workspace: HashMap::new(),
            in_flight_defaults_apply_by_rpc_id: HashMap::new(),
            pending_task_artifact_rpcs: HashMap::new(),
            pending_task_questions_rpcs: HashMap::new(),
            pending_workspace_list_rpcs: HashMap::new(),
            pending_provider_catalog_refresh_rpcs: HashMap::new(),
            pending_provider_catalog_read_rpcs: HashMap::new(),
            pending_provider_api_key_rpcs: HashMap::new(),
            queued_provider_catalog_refresh: HashSet::new(),
            pending_model_pref_updates: HashMap::new(),
            recently_confirmed_model_prefs: HashMap::new(),
            pending_provider_runtime_status_rpcs: HashMap::new(),
            workspace_list_refresh_queued: HashSet::new(),
            workspace_mutation_seq: 0,
            pending_removed_workspace_ids: HashSet::new(),
            pending_task_feedback_rpcs: HashMap::new(),
            pending_task_create_rpc: None,
            pending_agent_profile_upsert_rpc: None,
            pending_mcp_upsert_rpc: None,
            pending_lmstudio_start_rpc: None,
            pending_section_create_by_rpc_id: HashMap::new(),
            pending_project_move_by_rpc_id: HashMap::new(),
            pending_memory_upsert_rpc: None,
            pending_memory_generation: HashMap::new(),
            pending_advanced_memory_upsert_rpc: None,
            active_file_preview_request_id: None,
            opening_file: None,
            pending_hydrate_threads_by_rpc_id: HashMap::new(),
            pending_resume_threads_by_rpc_id: HashMap::new(),
            pending_delete_threads_by_rpc_id: HashMap::new(),
            pending_local_transcript_request_by_thread: HashMap::new(),
            last_applied_provider_catalog_rpc_id: 0,
            last_applied_provider_catalog_by_provider: HashMap::new(),
            last_applied_openai_connectors_rpc_id: 0,
            last_applied_marketplaces_rpc_id: 0,
            pending_workspace_server_starts: HashSet::new(),
            pending_thread_change_by_rpc_id: HashMap::new(),
            subscribed_threads_by_workspace: HashMap::new(),
            pending_upload_stages_by_key: HashMap::new(),
            persisted_active_thread_id: None,
            rekeyed_thread_ids: HashMap::new(),
            rekeyed_gen: 0,
            last_reconciled_rekeyed_gen: 0,
            latest_creation_preflight_rpc_id: None,
            notified_task_input_ids: HashSet::new(),
            shared_dirty: false,
            threads_rev: 0,
            workspaces_rev: 0,
            explorer_rev: 0,
            settings_rev: 0,
            skills_rev: 0,
            provider_catalog_rev: 0,
            workspace_canonical_root_by_id: HashMap::new(),
            persist_dirty_since: None,
        }
    }
}
