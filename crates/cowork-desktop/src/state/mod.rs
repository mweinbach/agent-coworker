//! Client-side desktop state store and synchronous action/event reducers.
//!
//! Ported from `apps/desktop/src/app/store.ts`, `apps/desktop/src/app/types.ts`, and
//! `apps/desktop/src/app/store.helpers/`.
//! Views read `&AppState` and dispatch `Action` values via `AppState::dispatch`; background
//! `ws/` and `native/` tasks push `StoreEvent` values and wake Rune's event loop so
//! `AppState::drain_events` reduces them on the UI thread.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cowork_protocol::{
    CommandExecuteParams, CommandInfo, CommandListParams, ConnectorsOpenAiNativeListParams,
    ConnectorsOpenAiNativeRefreshParams, ConnectorsOpenAiNativeSetEnabledParams,
    CreationPreflightParams, CreationPreflightResult, CreationRepairAction, InitializeResult,
    JsonRpcLiteId, MemoryAdvancedDeleteParams, MemoryAdvancedGenerateParams,
    MemoryAdvancedListParams, MemoryDeleteParams, MemoryListParams, MemoryUpsertParams,
    ProviderAuthAuthorizeParams, ProviderAuthCallbackParams, ProviderAuthLogoutParams,
    ProviderAuthMethodsReadParams, ProviderAuthSetApiKeyParams, ProviderAuthSetConfigParams,
    ProviderCatalogReadParams, ProviderCodexAppServerStatusParams,
    ProviderCodexAppServerUpdateParams, ProviderCustomModelAddParams,
    ProviderCustomModelDeleteParams, ProviderLmStudioLocalStartParams,
    ProviderLmStudioLocalStatusParams, ProviderModelCompactionMode, ProviderModelPreferencePatch,
    ProviderModelResetEnabledParams, ProviderModelSetCompactionParams,
    ProviderModelSetEnabledParams, ProviderRuntimeStatusParams, ProviderRuntimeUpdateParams,
    ProviderStatusRefreshParams, RuntimeDiagnosticsReadParams, RuntimeDiagnosticsReadResult,
    RuntimeLibreOfficeCheckParams, RuntimeLibreOfficeCheckResult, SessionConfigSetParams,
    SessionDefaultsApplyParams, SessionDeleteParams, SessionModelSetParams, ThreadHydrateParams,
    ThreadListParams, ThreadResumeParams, ThreadStartParams, TurnAttachmentInputPart, TurnInput,
    TurnInterruptParams, TurnReference, TurnRetrySpec, TurnStartParams, TurnSteerParams,
};
use rune::TextEdit;
use rune_kit::PaneState;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use crate::actions::{
    Action, ChatAction, CoalescedDeltaChunk, ComposerInlineReadOutcome,
    ComposerModelRollbackSnapshot, NativeAction, NativeCommand, NavAction, SettingsAction,
    ShellAction, SidebarSectionKey, StoreEvent, TaskAction, TranscriptLogEntry,
};
use crate::router::{
    NavigationHistory, NavigationPatch, NavigationSnapshot, SettingsPageId, ViewId,
};
use crate::theme::{self, AccentPalette, ThemePreference};
use crate::views::settings::conversation_import;
use crate::ws::{PendingRpcMeta, WsCommand, WsConnectionState, WsRpcError};

mod accessors;
mod canvas;
mod catalog;
mod helpers;
mod parsers;
mod persistence;
mod reduce_chat;
mod reduce_core;
mod reduce_native;
mod reduce_settings;
mod server_interruption;
mod thread_changes;
mod toasts;
mod transport;
mod types;
mod ws_events;
mod ws_responses;

use helpers::{
    LegacyTranscriptStreamReplay, build_agent_profile_upsert_payload, build_turn_input,
    derive_thread_title, extract_item_text, extract_tool_input, inject_cwd,
    merge_session_defaults_apply_params, merge_tool_input, parse_recognized_slash_command,
    parse_scoped_memory_entry, parse_task_record, parse_task_summary, parse_tool_status_from_item,
    parse_usage_summary, purge_workspace_provider_refs, reconcile_artifact_detail_into_list,
    upsert_workflow_run_progress,
};
pub(crate) use helpers::{feed_item_id, is_hidden_lmstudio_model_id, is_model_hidden_from_picker};
pub use parsers::dismiss_toast;
#[cfg(test)]
use parsers::parse_provider_model_summary;
pub(crate) use parsers::probe_image_dimensions;
use parsers::{
    apply_defaults_obj_to_workspace, build_inherited_defaults_apply_params,
    build_reasoning_effort_config_patch, build_session_defaults_config_map,
    catalog_entry_to_subagent_profile, catalog_rejects_reasoning_effort,
    extract_reasoning_effort_from_config, extract_thread_running_status, interaction_item_id,
    interaction_request_id, merge_failed_submissions, mime_type_for_path,
    model_supports_reasoning_effort, parse_backup_delta, parse_backup_summary,
    parse_citation_entry, parse_citations_from_item, parse_mcp_server_summary,
    parse_plugin_summary, parse_provider_auth_method_spec, parse_provider_status_summary,
    parse_provider_summary, parse_skill_summary, parse_snapshot_feed_item,
    parse_thread_agent_summary, parse_timestamp_ms, parse_todo_items, push_dedup_citation,
    reconcile_steer_error, reconcile_thread_running_status, reconcile_usage_budget_status,
    request_id_key, upsert_pending_interaction, upsert_thread_agent,
};
use reduce_core::dispatch_unguarded;
use thread_changes::{PendingThreadChange, ThreadChange};
#[cfg(debug_assertions)]
pub(crate) use types::DEV_RESTART_STATE_VERSION;
#[cfg(debug_assertions)]
pub(crate) use types::DevRestartState;
pub use types::{
    AgentProfileCatalogEntry, AgentProfileDefinitionWire, AgentProfileDiagnostic,
    AgentProfileUpsertInputWire, AgentProfilesCatalogState, AgentProfilesRoots, AgentViewerState,
    AppServices, AppState, ArchivedThreadSummary, AttachmentPreviewMeta, BackupCheckpointSummary,
    BackupDeltaFileView, BackupDeltaView, BackupSummary, CANVAS_AUTOSAVE_DEBOUNCE_SECS,
    CANVAS_REVISION_POLL_SECS, CanvasDocumentRevision, CanvasDocumentSession, CanvasDocumentStatus,
    ChatInteraction, ChatViewReadOnlyNotice, CitationSource, ComposerDraft,
    ComposerSubmissionState, ComposerSubmissionStatus, ConfirmDialogRequest, DEFAULT_UI_SCALE,
    DesktopPlatformOverride, DesktopSettings, DiagnosticsBundleState, DraftSubmissionRef,
    FEATURE_FLAG_DEFINITIONS, FeedItem, FeedMessageRole, FilePreviewState,
    HIDDEN_RETRY_TURN_PROMPT, LegacyResearchDraft, LmStudioStartModalState, MAX_UI_SCALE,
    MIN_UI_SCALE, McpServerSummary, MemoryEntry, ModelUsageBreakdown, NotificationRecord,
    NotificationTone, ONE_OFF_LANDING_SENTINEL, OnboardingState, OperationState,
    PendingCanvasTransition, PendingSteerState, PendingThreadMessage, PersistedDesktopState,
    PluginSummary, PreviewImage, PrivacyTelemetrySettings, ProviderAuthMethodSpec,
    ProviderModelSummary, ProviderStatusSummary, ProviderSummary, ReasoningEffortValue,
    RemoteAccessState, ScopedMemoryEntry, ServerLifecycleState, SkillSummary, SourceTaskLock,
    SubagentProfile, TaskArtifactView, TaskCreationDraftState, TaskRecordView, TaskSummaryView,
    TaskThreadView, ThreadAgentSummary, ThreadBusyPolicy, ThreadRecord, ThreadRuntime,
    ThreadSection, ThreadStatus, ThreadTitleSource, TodoItemView, ToolRunStatus,
    TranscriptDeliveryFailure, TrustedPhoneSummary, UI_SCALE_STEP, UpdaterState, UsageSummary,
    WINDOW_MAIN, WINDOW_QUICK_CHAT, WINDOW_THREAD, WINDOW_UTILITY, WindowCommand, WindowMode,
    WorkflowRunView, WorkspaceFileEntry, WorkspaceRecord, WorkspaceRuntime,
    is_presentation_preview_path, resolve_feature_flags, resolve_feature_flags_with_env,
    wall_clock_epoch_secs,
};
use types::{
    CANVAS_LIVE_REVISION_POLL_SECS, MAX_CACHED_IMAGE_BYTES, MAX_CACHED_IMAGE_ENTRIES,
    PERSIST_DEBOUNCE, is_desktop_preference,
};
pub(crate) use types::{
    ComposerSyncPoint, PendingCanvasPrompt, PendingCanvasRpc, PendingMemoryEditorSave,
    PendingPresentationRpc, PendingTaskArtifactRpc, PendingTaskQuestionsRpc,
    PendingThreadModelRollback, PendingThreadProjectMove, PendingThreadSectionCreate,
    PendingWorkspaceDefaultsApply, PreservedCanvasDraft, desktop_feature_env_override,
    draft_attachment_preview,
};

#[cfg(test)]
mod tests;
