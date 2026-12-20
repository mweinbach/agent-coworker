//! `cowork-protocol` — Foundation Layer (zero internal crate dependencies).
//!
//! Module boundaries owned by this crate:
//! - **JSON-RPC-lite wire envelope**: Outbound messages omit `"jsonrpc": "2.0"`, enforce strict
//!   top-level envelope key validation, and map canonical error codes (`-32700..-32603`,
//!   `-32001..-32003`).
//! - **Schema namespaces**: Typed request, result, notification, and server-request payloads across
//!   all 17 protocol namespaces (`core`, `threadTurn`, `threadManagement`, `session`, `agents`,
//!   `agentProfiles`, `connectors`, `creation`, `provider`, `runtime`, `mcp`, `plugins`, `skills`,
//!   `marketplaces`, `memory`, `commands`, `workspace`).
//! - **Occurrence-stable `item/*` projectors**: Deterministic turn item lifecycle projection,
//!   `clientMessageId` preservation, and `toolRetryLineage` capability filtering.
//! - **Schema & manifest codegen**: Deterministic `schemars` JSON Schema bundle export for
//!   `cowork-server __export-jsonrpc-schema`.

pub mod chart;
pub mod code_mode;
pub mod envelope;
pub mod file_change;
pub mod genui;
pub mod html_render;
pub mod methods;
pub mod notifications;
pub mod office;
pub mod projector;
pub mod schemas;
pub mod spreadsheet_csv;

pub use envelope::{
    EnvelopeParseError, JsonRpcLiteClientMessage, JsonRpcLiteClientResponse, JsonRpcLiteError,
    JsonRpcLiteId, JsonRpcLiteNotification, JsonRpcLiteOutbound, JsonRpcLiteRequest,
    JsonRpcLiteResponse, decode_client_message_bytes, is_evictable_stream_delta,
    parse_client_message, parse_client_message_value,
};
pub use methods::{
    NOTIFICATION_METHODS, REQUEST_METHODS, RESULT_METHODS, SERVER_REQUEST_METHODS,
    export_websocket_jsonrpc_schema, export_websocket_jsonrpc_schema_json,
};
pub use notifications::{
    AlertCode, AlertSeverity, AlertSource, HarnessAlert, SessionBudgetEventType,
    SessionBudgetNotification, SessionErrorNotification, SessionLogNotification,
    SessionSteerAcceptedNotification, SessionTodosNotification, WorkspaceFileChangedNotification,
    WorkspaceListChangedNotification,
};
pub use projector::{
    PersistedJournalEventView, ProjectedTurn, ThreadTurnProjector, make_item_id,
    occurrence_item_id, project_tool_retry_compatibility,
};
pub use schemas::{
    ClientCapabilities, ClientInfo, CommandExecuteParams, CommandExecutionRequestApprovalParams,
    CommandInfo, CommandListParams, ConnectorsOpenAiNativeListParams,
    ConnectorsOpenAiNativeRefreshParams, ConnectorsOpenAiNativeSetEnabledParams,
    CreationPreflightParams, CreationPreflightResult, CreationReadinessCheck, CreationRepairAction,
    ExtractedTurnInput, FileChangeRequestApprovalParams, HarnessContextInput, InitializeParams,
    InitializeResult, InitializedParams, JsonRpcThread, JsonRpcThreadSection,
    JsonRpcWorkspaceSummary, MapOrObject, MemoryAdvancedDeleteParams,
    MemoryAdvancedFolderDeleteParams, MemoryAdvancedFolderGenerateParams,
    MemoryAdvancedFolderListParams, MemoryAdvancedFolderUpsertParams, MemoryAdvancedGenerateParams,
    MemoryAdvancedListParams, MemoryAdvancedUpsertParams, MemoryDeleteParams, MemoryListParams,
    MemoryUpsertParams, NAMESPACE_NAMES, NegotiatedServerCapabilities, ProviderAuthAuthorizeParams,
    ProviderAuthCallbackParams, ProviderAuthCopyApiKeyParams, ProviderAuthLogoutParams,
    ProviderAuthMethodsReadParams, ProviderAuthSetApiKeyParams, ProviderAuthSetConfigParams,
    ProviderCapabilitiesCheckParams, ProviderCatalogReadParams, ProviderCodexAppServerStatusParams,
    ProviderCodexAppServerUpdateParams, ProviderCustomModelAddParams,
    ProviderCustomModelDeleteParams, ProviderLmStudioLocalStartParams,
    ProviderLmStudioLocalStatusParams, ProviderModelCompactionMode, ProviderModelPreferencePatch,
    ProviderModelResetEnabledParams, ProviderModelSetCompactionParams,
    ProviderModelSetEnabledParams, ProviderRuntimeStatusParams, ProviderRuntimeUpdateParams,
    ProviderStatusRefreshParams, ReplayHealth, RuntimeDiagnosticsDbLocks,
    RuntimeDiagnosticsJournal, RuntimeDiagnosticsPayload, RuntimeDiagnosticsProgress,
    RuntimeDiagnosticsReadParams, RuntimeDiagnosticsReadResult, RuntimeDiagnosticsSendQueue,
    RuntimeDiagnosticsStartup, RuntimeLibreOfficeCheckParams, RuntimeLibreOfficeCheckResult,
    RuntimeLibreOfficeSmokeStatus, RuntimeLibreOfficeStatusView, ServerInfo,
    ServerRequestReceiptResponse, ServerRequestResolvedParams, SessionConfigSetParams,
    SessionDefaultsApplyParams, SessionDeleteParams, SessionFileUploadParams,
    SessionHarnessContextGetParams, SessionHarnessContextSetParams, SessionModelSetParams,
    SessionStateReadParams, SessionTitleSetParams, SessionUsageBudgetSetParams,
    ThreadArchivedSetParams, ThreadEnvironment, ThreadForkParams, ThreadHydrateParams,
    ThreadListParams, ThreadPinnedSetParams, ThreadProjectSetParams, ThreadReadParams,
    ThreadResumeParams, ThreadSectionDeleteParams, ThreadSectionSetParams,
    ThreadSectionUpsertParams, ThreadStartParams, ThreadStatus, ThreadUnreadSetParams,
    ThreadUnsubscribeParams, ToolRequestUserInputParams, TransportDescriptor,
    TurnAttachmentInputPart, TurnInput, TurnInterruptParams, TurnReference, TurnRetrySpec,
    TurnStartParams, TurnSteerParams, TurnToolsMode, WorkspaceBootstrapParams, WorkspaceListParams,
    WorkspaceSwitchParams, WorktreeStartingState, export_protocol_schema_manifest,
    parse_initialize_params, parse_initialized_params,
};

/// Current Cowork WebSocket protocol version (`docs/websocket-protocol.md`).
pub const WEBSOCKET_PROTOCOL_VERSION: &str = "7.51";

/// Current JSON-RPC-lite wire envelope version.
pub const JSONRPC_PROTOCOL_VERSION: &str = "0.1";

/// Required WebSocket subprotocol negotiated on `GET /ws`.
pub const WEBSOCKET_SUBPROTOCOL: &str = "cowork.jsonrpc.v1";

/// Canonical JSON-RPC-lite error codes.
pub mod error_codes {
    pub const PARSE_ERROR: i32 = -32700;
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const INTERNAL_ERROR: i32 = -32603;
    pub const SERVER_OVERLOADED: i32 = -32001;
    pub const NOT_INITIALIZED: i32 = -32002;
    pub const ALREADY_INITIALIZED: i32 = -32003;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_constants_match_wire_contract() {
        assert_eq!(WEBSOCKET_PROTOCOL_VERSION, "7.51");
        assert_eq!(JSONRPC_PROTOCOL_VERSION, "0.1");
        assert_eq!(WEBSOCKET_SUBPROTOCOL, "cowork.jsonrpc.v1");
        assert_eq!(error_codes::PARSE_ERROR, -32700);
        assert_eq!(error_codes::NOT_INITIALIZED, -32002);
        assert_eq!(error_codes::ALREADY_INITIALIZED, -32003);
    }

    #[test]
    fn jsonrpc_lite_id_roundtrips_string_and_number() {
        let str_id = JsonRpcLiteId::String("req-1".to_owned());
        let num_id = JsonRpcLiteId::Number(42);

        assert_eq!(
            serde_json::from_str::<JsonRpcLiteId>(&serde_json::to_string(&str_id).unwrap())
                .unwrap(),
            str_id
        );
        assert_eq!(
            serde_json::from_str::<JsonRpcLiteId>(&serde_json::to_string(&num_id).unwrap())
                .unwrap(),
            num_id
        );
    }
}
