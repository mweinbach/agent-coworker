//! JSON-RPC route handlers for Milestone 3 extended surfaces:
//! - Canvas documents (`cowork/workspace/document/{open,revision,save,saveAs,close}`)
//! - Spreadsheets (`cowork/workspace/spreadsheet/{workbook,version,patch}`)
//! - Word and PowerPoint editing (`cowork/workspace/office/{open,save}`)
//! - Presentation previews (`cowork/workspace/presentation/preview`)
//! - Opt-in workspace backups (`cowork/backups/workspace/{read,delta/read,checkpoint,restore,deleteCheckpoint,deleteEntry}`)
//! - External skill & plugin importers (`cowork/import/{list,plugin,skill}`)
//! - External conversation importers (`cowork/conversationImport/{sources/list,preview,workspaceMappings/validate,import}`)
//! - Skill improvement (`cowork/skills/improvement/{status,run,restore}`)

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use cowork_config::{
    ProviderName, canonicalize_sync, get_ai_coworker_paths, get_one_off_chats_root, is_inside,
};
use cowork_harness::ExtensionManager;
use cowork_harness::backups::{BackupLifecycle, BackupTrigger, SessionLookupMetadata};
use cowork_harness::canvas::office;
use cowork_harness::canvas::{
    CANVAS_DOCUMENT_MAX_BYTES, CanvasDocumentOpenRequest, CanvasDocumentSaveAsRequest,
    CanvasDocumentSaveRequest, CanvasDocumentSaveResult, CanvasDocumentSessionRef,
};
use cowork_harness::importers::{
    ConversationImportRunInput, ConversationImportService, ConversationSourceRequest,
    ConversationSourceSelectionOptions, ConversationWorkspaceMappingInput, ExternalHome,
    ExternalImportSource, ImportableKind, KnownWorkspaceEntry, SelectedConversationInput,
    import_external_plugin, import_external_skill, list_importable, resolve_external_home,
};
use cowork_harness::ooxml::spreadsheet::beside;
use cowork_harness::ooxml::{
    FileChangeVersion, MAX_BATCH_PATCH_OPERATIONS, SpreadsheetBatchPatchOperation,
    SpreadsheetBatchPatchRequest, SpreadsheetEditResult, SpreadsheetWorkbookRequest,
    patch_spreadsheet_batch, read_file_change_version, read_spreadsheet_file_version,
    read_spreadsheet_workbook_snapshot, resolve_workspace_file_path,
};
use cowork_harness::presentation::{PresentationPreviewRequest, preview_presentation_file};
use cowork_harness::skill_improvement::{
    ModelBackedSkillImprover, SkillImprovementService, SkillImprovementServiceDeps,
};
use cowork_mcp::read_mcp_servers_snapshot;
use cowork_protocol::office::{OfficeOpenParams, OfficeSaveParams};
use cowork_protocol::{JsonRpcLiteError, error_codes};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::extension_mcp_agent_routes::build_mcp_servers_event;
use crate::http_desktop::build_workspace_summaries;
use crate::jsonrpc::ConnectionRpcState;
use crate::registry::{ServerRuntimeState, SessionBusyClaimGuard};
use crate::workspace_file_monitor::WorkspaceFileChangeEvent;

const BACKUPS_DISABLED_MESSAGE: &str = "Workspace backup APIs are disabled. Enable backups for this workspace or session to use advanced backup snapshots.";

// =============================================================================
// Strict Request Param Structs (exact parity with `schema.*.ts`)
// =============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SpreadsheetWorkbookParams {
    #[serde(default)]
    cwd: Option<String>,
    path: String,
    #[serde(default)]
    sheet_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SpreadsheetVersionParams {
    #[serde(default)]
    cwd: Option<String>,
    path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SpreadsheetPatchParams {
    #[serde(default)]
    cwd: Option<String>,
    path: String,
    operations: Vec<SpreadsheetBatchPatchOperation>,
    #[serde(default)]
    expected_file_version: Option<FileChangeVersion>,
    #[serde(default)]
    save_as: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PresentationPreviewParams {
    #[serde(default)]
    cwd: Option<String>,
    path: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkspaceBackupsReadParams {
    #[serde(default)]
    cwd: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkspaceBackupsDeltaReadParams {
    #[serde(default)]
    cwd: Option<String>,
    target_session_id: String,
    checkpoint_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkspaceBackupsCheckpointParams {
    #[serde(default)]
    cwd: Option<String>,
    target_session_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkspaceBackupsRestoreParams {
    #[serde(default)]
    cwd: Option<String>,
    target_session_id: String,
    #[serde(default)]
    checkpoint_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkspaceBackupsDeleteCheckpointParams {
    #[serde(default)]
    cwd: Option<String>,
    target_session_id: String,
    checkpoint_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkspaceBackupsDeleteEntryParams {
    #[serde(default)]
    cwd: Option<String>,
    target_session_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImportListParams {
    #[serde(default)]
    cwd: Option<String>,
    source: ExternalImportSource,
    kind: ImportableKind,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImportPluginParams {
    #[serde(default)]
    cwd: Option<String>,
    source: ExternalImportSource,
    source_path: String,
    conversion_required: bool,
    target_scope: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImportSkillParams {
    #[serde(default)]
    cwd: Option<String>,
    source: ExternalImportSource,
    source_path: String,
    target_scope: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConversationImportSourcesListParams {
    #[serde(default)]
    sources: Option<Vec<ConversationSourceRequest>>,
    #[serde(default)]
    include_codex: Option<bool>,
    #[serde(default)]
    include_claude_code: Option<bool>,
    #[serde(default)]
    include_cowork: Option<bool>,
    #[serde(default)]
    explicit_paths: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConversationImportPreviewParams {
    #[serde(default)]
    sources: Option<Vec<ConversationSourceRequest>>,
    #[serde(default)]
    include_codex: Option<bool>,
    #[serde(default)]
    include_claude_code: Option<bool>,
    #[serde(default)]
    include_cowork: Option<bool>,
    #[serde(default)]
    explicit_paths: Option<Vec<String>>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    include_archived: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConversationImportValidateMappingsParams {
    mappings: BTreeMap<String, ConversationWorkspaceMappingInput>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConversationImportRunParams {
    #[serde(default)]
    sources: Option<Vec<ConversationSourceRequest>>,
    #[serde(default)]
    include_codex: Option<bool>,
    #[serde(default)]
    include_claude_code: Option<bool>,
    #[serde(default)]
    include_cowork: Option<bool>,
    #[serde(default)]
    explicit_paths: Option<Vec<String>>,
    selected: Vec<SelectedConversationInput>,
    #[serde(default)]
    mappings: Option<BTreeMap<String, ConversationWorkspaceMappingInput>>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    default_provider: Option<String>,
    #[serde(default)]
    default_model: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    include_archived: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SkillImprovementStatusParams {
    #[serde(default)]
    cwd: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SkillImprovementRunParams {
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    skill_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SkillImprovementRestoreParams {
    #[serde(default)]
    cwd: Option<String>,
    skill_name: String,
}

// =============================================================================
// Param Validation Helpers
// =============================================================================

fn parse_strict_required<T: DeserializeOwned>(
    method: &str,
    raw: Option<&Value>,
) -> Result<T, JsonRpcLiteError> {
    let Some(val) = raw else {
        return Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: invalid params"),
        ));
    };
    if !val.is_object() {
        return Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: invalid params"),
        ));
    }
    serde_json::from_value::<T>(val.clone())
        .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, format!("{method}: {e}")))
}

fn parse_strict_optional<T: DeserializeOwned + Default>(
    method: &str,
    raw: Option<&Value>,
) -> Result<T, JsonRpcLiteError> {
    match raw {
        None | Some(Value::Null) => Ok(T::default()),
        Some(val) if val.is_object() => serde_json::from_value::<T>(val.clone()).map_err(|e| {
            JsonRpcLiteError::new(error_codes::INVALID_PARAMS, format!("{method}: {e}"))
        }),
        Some(_) => Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: invalid params"),
        )),
    }
}

fn require_non_empty_trimmed(
    method: &str,
    field: &str,
    raw: &str,
) -> Result<String, JsonRpcLiteError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: {field} must be a non-empty string"),
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_optional_non_empty_trimmed(
    method: &str,
    field: &str,
    raw: &Option<String>,
) -> Result<Option<String>, JsonRpcLiteError> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: {field} must be a non-empty string"),
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

fn validate_selection_non_empty(
    method: &str,
    sel: &ConversationSourceSelectionOptions,
) -> Result<(), JsonRpcLiteError> {
    if let Some(sources) = &sel.sources {
        for item in sources {
            if let Some(p) = &item.path
                && p.trim().is_empty()
            {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!("{method}: source path must be non-empty"),
                ));
            }
        }
    }
    if let Some(paths) = &sel.explicit_paths {
        for p in paths {
            if p.trim().is_empty() {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!("{method}: explicitPaths entries must be non-empty"),
                ));
            }
        }
    }
    Ok(())
}

fn defer_workspace_file_changed(
    conn: &ConnectionRpcState,
    cwd: &Path,
    file_path: &Path,
    fallback_version: FileChangeVersion,
) {
    let version = read_file_change_version(file_path).unwrap_or(fallback_version);
    conn.defer_post_response_broadcast(
        WorkspaceFileChangeEvent::changed(file_path.to_owned(), version).to_notification(cwd),
    );
}

// =============================================================================
// ServerRuntimeState Route Implementations
// =============================================================================

impl ServerRuntimeState {
    pub(crate) fn ensure_skill_improvement_service(
        self: &Arc<Self>,
    ) -> Arc<SkillImprovementService> {
        {
            let guard = self.skill_improvement.lock();
            if let Some((ref svc, _)) = *guard {
                return Arc::clone(svc);
            }
        }

        let ai_paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        let weak_cfg = Arc::downgrade(self);
        let load_cfg: cowork_harness::skill_improvement::LoadConfigFn =
            Arc::new(move |cwd: Option<&Path>| {
                let rt = weak_cfg
                    .upgrade()
                    .ok_or_else(|| "Server runtime closed".to_owned())?;
                let target = cwd
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| rt.working_directory.clone());
                rt.load_workspace_config(&target).map_err(|e| e.to_string())
            });

        let weak_busy = Arc::downgrade(self);
        let has_busy: cowork_harness::skill_improvement::HasBusySessionsFn = Arc::new(move || {
            let Some(rt) = weak_busy.upgrade() else {
                return false;
            };
            if !rt.active_turns.read().is_empty() {
                return true;
            }
            let live_sessions: Vec<_> = rt.sessions.read().values().cloned().collect();
            if live_sessions.into_iter().any(|live| live.lock().busy) {
                return true;
            }
            let controls: Vec<_> = rt.agent_controls.read().values().cloned().collect();
            controls
                .into_iter()
                .any(|ctrl| ctrl.list(false).iter().any(|a| a.busy))
        });

        let weak_mut = Arc::downgrade(self);
        let signal_mut: cowork_harness::skill_improvement::SignalSkillMutationFn =
            Arc::new(move || {
                if let Some(rt) = weak_mut.upgrade() {
                    if let Some(bus) = rt.ensure_skill_mutation_bus() {
                        let _ = bus.publish_mutation();
                    }
                    let cwds: Vec<PathBuf> = rt
                        .workspace_subscribers
                        .read()
                        .keys()
                        .map(PathBuf::from)
                        .collect();
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        for cwd in cwds {
                            let rt_clone = Arc::clone(&rt);
                            handle.spawn(async move {
                                rt_clone.broadcast_workspace_control_refresh(&cwd).await;
                            });
                        }
                    }
                }
            });

        let weak_bcast = Arc::downgrade(self);
        let bcast_status: cowork_harness::skill_improvement::BroadcastSkillStatusFn =
            Arc::new(move |evt| {
                let Some(rt) = weak_bcast.upgrade() else {
                    return;
                };
                let Ok(val) = serde_json::to_value(&evt) else {
                    return;
                };
                let cwds: Vec<PathBuf> = rt
                    .workspace_subscribers
                    .read()
                    .keys()
                    .map(PathBuf::from)
                    .collect();
                for cwd in cwds {
                    rt.broadcast_control_event(&cwd, &val);
                }
            });

        let weak_env = Arc::downgrade(self);
        let fallback_env = self.env.clone();
        let improver = Arc::new(ModelBackedSkillImprover::with_env_provider(move || {
            weak_env
                .upgrade()
                .map(|rt| rt.effective_tool_env())
                .unwrap_or_else(|| fallback_env.clone())
        }));

        let svc = Arc::new(SkillImprovementService::new(SkillImprovementServiceDeps {
            cowork_home: ai_paths.root_dir,
            env: self.env.clone(),
            load_config: load_cfg,
            has_busy_sessions: has_busy,
            signal_skill_mutation: signal_mut,
            broadcast_status: Some(bcast_status),
            improver: Some(improver),
        }));

        let ticker = if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let svc_bg = Arc::clone(&svc);
            Some(handle.spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(30));
                interval.tick().await;
                loop {
                    interval.tick().await;
                    let _ = svc_bg.run_due_job().await;
                }
            }))
        } else {
            None
        };

        let mut guard = self.skill_improvement.lock();
        if let Some((ref existing, _)) = *guard {
            if let Some(h) = ticker {
                h.abort();
            }
            return Arc::clone(existing);
        }
        *guard = Some((Arc::clone(&svc), ticker));
        svc
    }

    fn canvas_workspace_root(&self, method: &str) -> Result<PathBuf, JsonRpcLiteError> {
        let wd_str = self.working_directory.to_string_lossy();
        if wd_str.trim().is_empty() {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                format!("{method} requires a server-owned workspace root"),
            ));
        }
        Ok(canonicalize_sync(&self.working_directory))
    }

    // -------------------------------------------------------------------------
    // 1. Canvas, Spreadsheet & Presentation (`VAL-EXT-005`)
    // -------------------------------------------------------------------------

    pub async fn handle_office_workspace_rpc(
        self: &Arc<Self>,
        conn: &ConnectionRpcState,
        method: &str,
        raw_params: Option<&Value>,
    ) -> Result<Value, JsonRpcLiteError> {
        match method {
            "cowork/workspace/document/open" => {
                let mut p: CanvasDocumentOpenRequest = parse_strict_required(method, raw_params)?;
                p.path = require_non_empty_trimmed(method, "path", &p.path)?;
                p.document_id = require_non_empty_trimmed(method, "documentId", &p.document_id)?;
                if let Some(mb) = p.max_bytes
                    && (mb == 0 || mb > CANVAS_DOCUMENT_MAX_BYTES)
                {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!(
                            "{method}: maxBytes must be between 1 and {CANVAS_DOCUMENT_MAX_BYTES}"
                        ),
                    ));
                }
                let cwd = self.canvas_workspace_root(method)?;
                let res = self.canvas_documents.open(&cwd, p).await;
                serde_json::to_value(res).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })
            }

            "cowork/workspace/document/revision" => {
                let mut p: CanvasDocumentSessionRef = parse_strict_required(method, raw_params)?;
                p.document_id = require_non_empty_trimmed(method, "documentId", &p.document_id)?;
                let cwd = self.canvas_workspace_root(method)?;
                let res = self.canvas_documents.revision(&cwd, p).await;
                serde_json::to_value(res).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })
            }

            "cowork/workspace/document/save" => {
                let mut p: CanvasDocumentSaveRequest = parse_strict_required(method, raw_params)?;
                p.document_id = require_non_empty_trimmed(method, "documentId", &p.document_id)?;
                if p.content.len() > CANVAS_DOCUMENT_MAX_BYTES {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!(
                            "{method}: content exceeds maximum {CANVAS_DOCUMENT_MAX_BYTES} bytes"
                        ),
                    ));
                }
                let cwd = self.canvas_workspace_root(method)?;
                let res = self.canvas_documents.save(&cwd, p).await;
                if let CanvasDocumentSaveResult::Ok {
                    ok: true,
                    ref path,
                    ref revision,
                    ref status,
                    ..
                } = res
                    && status == "saved"
                {
                    defer_workspace_file_changed(conn, &cwd, Path::new(path), revision.clone());
                }
                serde_json::to_value(res).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })
            }

            "cowork/workspace/document/saveAs" => {
                let mut p: CanvasDocumentSaveAsRequest = parse_strict_required(method, raw_params)?;
                p.document_id = require_non_empty_trimmed(method, "documentId", &p.document_id)?;
                p.path = require_non_empty_trimmed(method, "path", &p.path)?;
                if p.content.len() > CANVAS_DOCUMENT_MAX_BYTES {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!(
                            "{method}: content exceeds maximum {CANVAS_DOCUMENT_MAX_BYTES} bytes"
                        ),
                    ));
                }
                let cwd = self.canvas_workspace_root(method)?;
                let res = self.canvas_documents.save_as(&cwd, p).await;
                if let CanvasDocumentSaveResult::Ok {
                    ok: true,
                    ref path,
                    ref revision,
                    ref status,
                    ..
                } = res
                    && status == "saved"
                {
                    defer_workspace_file_changed(conn, &cwd, Path::new(path), revision.clone());
                }
                serde_json::to_value(res).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })
            }

            "cowork/workspace/document/close" => {
                let mut p: CanvasDocumentSessionRef = parse_strict_required(method, raw_params)?;
                p.document_id = require_non_empty_trimmed(method, "documentId", &p.document_id)?;
                let cwd = self.canvas_workspace_root(method)?;
                let res = self
                    .canvas_documents
                    .close(&cwd, p)
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                serde_json::to_value(res).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })
            }

            "cowork/workspace/spreadsheet/workbook" => {
                let p: SpreadsheetWorkbookParams = parse_strict_required(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let file_path = require_non_empty_trimmed(method, "path", &p.path)?;
                let sheet_name =
                    validate_optional_non_empty_trimmed(method, "sheetName", &p.sheet_name)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                let res = tokio::task::spawn_blocking(move || {
                    read_spreadsheet_workbook_snapshot(&SpreadsheetWorkbookRequest {
                        cwd,
                        file_path,
                        sheet_name,
                    })
                })
                .await
                .map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })?;
                serde_json::to_value(res).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })
            }

            "cowork/workspace/spreadsheet/version" => {
                let p: SpreadsheetVersionParams = parse_strict_required(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let file_path = require_non_empty_trimmed(method, "path", &p.path)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                let res = tokio::task::spawn_blocking(move || {
                    read_spreadsheet_file_version(&cwd, &file_path)
                })
                .await
                .map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })?;
                serde_json::to_value(res).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })
            }

            "cowork/workspace/spreadsheet/patch" => {
                let p: SpreadsheetPatchParams = parse_strict_required(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let file_path = require_non_empty_trimmed(method, "path", &p.path)?;
                if p.operations.len() > MAX_BATCH_PATCH_OPERATIONS {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!(
                            "{method}: operations cannot exceed {MAX_BATCH_PATCH_OPERATIONS} items"
                        ),
                    ));
                }
                validate_spreadsheet_patch_ops(method, &p.operations)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                let cowork_home = get_ai_coworker_paths(Some(&self.homedir), &self.env).root_dir;
                let cwd_for_patch = cwd.clone();
                let path_for_patch = file_path.clone();
                let ops = p.operations;
                let expected = p.expected_file_version;
                let save_as = p.save_as;
                let copy = save_as.clone();
                let res = tokio::task::spawn_blocking(move || {
                    patch_spreadsheet_batch(&SpreadsheetBatchPatchRequest {
                        cwd: cwd_for_patch,
                        cowork_home,
                        file_path: path_for_patch,
                        operations: ops,
                        expected_file_version: expected,
                        save_as,
                    })
                })
                .await
                .map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })?;

                if let SpreadsheetEditResult::Ok {
                    version: Some(version),
                    ..
                } = &res
                    && let Ok(resolved_file) = resolve_workspace_file_path(&cwd, &file_path)
                {
                    let written = copy.and_then(|name| beside(&resolved_file, &name));
                    let written = written.unwrap_or(resolved_file);
                    defer_workspace_file_changed(conn, &cwd, &written, version.clone());
                }

                serde_json::to_value(res).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })
            }

            "cowork/workspace/office/open" | "cowork/workspace/office/save" => {
                let (requested_cwd, path, include_file, save) =
                    if method == "cowork/workspace/office/save" {
                        let mut req: OfficeSaveParams = parse_strict_required(method, raw_params)?;
                        req.path = require_non_empty_trimmed(method, "path", &req.path)?;
                        req.save_as =
                            validate_optional_non_empty_trimmed(method, "saveAs", &req.save_as)?;
                        require_non_empty_trimmed(
                            method,
                            "expectedFileVersion.fingerprint",
                            &req.expected_file_version.fingerprint,
                        )?;
                        if req.changes.len() > MAX_BATCH_PATCH_OPERATIONS
                            || req
                                .slide_order
                                .as_ref()
                                .is_some_and(|s| s.len() > cowork_harness::ooxml::MAX_PPTX_SLIDES)
                            || req.changes.iter().any(|c| c.id.trim().is_empty())
                        {
                            return Err(JsonRpcLiteError::new(
                                error_codes::INVALID_PARAMS,
                                format!("{method}: invalid change IDs or excessive batch size"),
                            ));
                        }
                        (req.cwd.take(), req.path.clone(), false, Some(req))
                    } else {
                        let req: OfficeOpenParams = parse_strict_required(method, raw_params)?;
                        (
                            req.cwd,
                            require_non_empty_trimmed(method, "path", &req.path)?,
                            req.include_file,
                            None,
                        )
                    };
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &requested_cwd)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|e| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, e))?;
                let root = cwd.clone();
                let service = self.canvas_documents.clone();
                let (result, changed) = tokio::task::spawn_blocking(move || {
                    let outcome = match &save {
                        Some(req) => office::save(&service, &root, req),
                        None => office::open(&root, &path, include_file),
                    };
                    match outcome {
                        Ok(snapshot) => {
                            let changed = save
                                .as_ref()
                                .filter(|req| {
                                    !req.changes.is_empty()
                                        || req.slide_order.is_some()
                                        || req.file.is_some()
                                        || req.save_as.is_some()
                                })
                                .map(|_| (PathBuf::from(&snapshot.path), snapshot.version.clone()));
                            (serde_json::to_value(snapshot), changed)
                        }
                        Err(error) => (Ok(json!({"ok": false, "error": error})), None),
                    }
                })
                .await
                .map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })?;
                if let Some((path, version)) = changed {
                    defer_workspace_file_changed(conn, &cwd, &path, version);
                }
                result.map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })
            }

            "cowork/workspace/presentation/preview" => {
                let p: PresentationPreviewParams = parse_strict_required(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let file_path = require_non_empty_trimmed(method, "path", &p.path)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                let res = preview_presentation_file(PresentationPreviewRequest {
                    cwd: &cwd,
                    file_path: &file_path,
                    timeout_ms: None,
                })
                .await;
                serde_json::to_value(res).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })
            }

            _ => Err(JsonRpcLiteError::new(
                error_codes::METHOD_NOT_FOUND,
                format!("Unknown method: {method}"),
            )),
        }
    }

    // -------------------------------------------------------------------------
    // 2. Opt-in Workspace Backups (`cowork/backups/workspace/*`, `VAL-EXT-006`)
    // -------------------------------------------------------------------------

    fn collect_backup_session_lookup(&self, cwd: &Path) -> HashMap<String, SessionLookupMetadata> {
        let cwd_str = cwd.to_string_lossy().into_owned();
        let mut map = HashMap::new();
        if let Ok(records) = self.session_db.list_sessions(Some(&cwd_str)) {
            for rec in records {
                map.insert(
                    rec.session_id,
                    SessionLookupMetadata {
                        lifecycle: BackupLifecycle::Closed,
                        title: Some(rec.title),
                        provider: Some(rec.provider.as_str().to_owned()),
                        model: Some(rec.model),
                        busy: false,
                    },
                );
            }
        }
        let live_sessions: Vec<_> = self.sessions.read().values().cloned().collect();
        for live_arc in live_sessions {
            let live = live_arc.lock();
            if live.cwd == cwd_str {
                let busy = live.busy || self.active_turns.read().contains_key(&live.id);
                map.insert(
                    live.id.clone(),
                    SessionLookupMetadata {
                        lifecycle: BackupLifecycle::Active,
                        title: Some(live.title.clone()),
                        provider: Some(live.provider.as_str().to_owned()),
                        model: Some(live.model.clone()),
                        busy,
                    },
                );
            }
        }
        map
    }

    fn claim_target_session_busy(
        &self,
        target_session_id: &str,
    ) -> Result<Option<SessionBusyClaimGuard>, JsonRpcLiteError> {
        self.try_claim_session_busy(target_session_id)
            .map_err(|err| {
                let message = if err == "Agent is busy" {
                    "Session is busy".to_owned()
                } else {
                    err
                };
                JsonRpcLiteError::new(error_codes::INVALID_REQUEST, message)
            })
    }

    pub async fn handle_workspace_backups_rpc(
        self: &Arc<Self>,
        connection_id: &str,
        method: &str,
        raw_params: Option<&Value>,
    ) -> Result<Value, JsonRpcLiteError> {
        match method {
            "cowork/backups/workspace/read" => {
                let p: WorkspaceBackupsReadParams = parse_strict_optional(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                self.subscribe_workspace_control_bg(connection_id, &cwd);
                let cfg = self.load_workspace_config(&cwd).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?;
                if !cfg.backups_enabled {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_REQUEST,
                        BACKUPS_DISABLED_MESSAGE,
                    ));
                }
                let session_id = self.get_or_create_workspace_state_id(&cwd);
                let lookup = self.collect_backup_session_lookup(&cwd);
                let bm = Arc::clone(&self.backup_manager);
                let evt = tokio::task::spawn_blocking(move || {
                    bm.read_workspace_backups(&cwd, Some(session_id), |sid| {
                        lookup.get(sid).cloned().unwrap_or(SessionLookupMetadata {
                            lifecycle: BackupLifecycle::Deleted,
                            title: None,
                            provider: None,
                            model: None,
                            busy: false,
                        })
                    })
                })
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?
                .map_err(|m| {
                    JsonRpcLiteError::new(
                        error_codes::INVALID_REQUEST,
                        format!("Failed to list workspace backups: {m}"),
                    )
                })?;
                Ok(json!({ "event": evt }))
            }

            "cowork/backups/workspace/delta/read" => {
                let p: WorkspaceBackupsDeltaReadParams = parse_strict_required(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let target_sid =
                    require_non_empty_trimmed(method, "targetSessionId", &p.target_session_id)?;
                let cp_id = require_non_empty_trimmed(method, "checkpointId", &p.checkpoint_id)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                self.subscribe_workspace_control_bg(connection_id, &cwd);
                let cfg = self.load_workspace_config(&cwd).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?;
                if !cfg.backups_enabled {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_REQUEST,
                        BACKUPS_DISABLED_MESSAGE,
                    ));
                }
                let session_id = self.get_or_create_workspace_state_id(&cwd);
                let bm = Arc::clone(&self.backup_manager);
                let evt = tokio::task::spawn_blocking(move || {
                    bm.read_workspace_backup_delta(&cwd, &target_sid, &cp_id, Some(session_id))
                })
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?
                .map_err(|m| {
                    JsonRpcLiteError::new(
                        error_codes::INVALID_REQUEST,
                        format!("Failed to inspect workspace backup delta: {m}"),
                    )
                })?;
                Ok(json!({ "event": evt }))
            }

            "cowork/backups/workspace/checkpoint" => {
                let p: WorkspaceBackupsCheckpointParams =
                    parse_strict_required(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let target_sid =
                    require_non_empty_trimmed(method, "targetSessionId", &p.target_session_id)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                self.subscribe_workspace_control_bg(connection_id, &cwd);
                let cfg = self.load_workspace_config(&cwd).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?;
                if !cfg.backups_enabled {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_REQUEST,
                        BACKUPS_DISABLED_MESSAGE,
                    ));
                }
                let lookup = self.collect_backup_session_lookup(&cwd);
                let busy_guard = if lookup.contains_key(&target_sid) {
                    self.claim_target_session_busy(&target_sid)?
                } else {
                    None
                };
                let meta_hint = lookup.get(&target_sid).cloned();
                // A thread of this workspace (live or persisted) may get its first backup here.
                let owned_by_workspace = meta_hint.is_some();
                let session_id = self.get_or_create_workspace_state_id(&cwd);
                let bm = Arc::clone(&self.backup_manager);
                let cwd_for_op = cwd.clone();
                let target_for_op = target_sid.clone();
                let (evt, maybe_state) =
                    tokio::task::spawn_blocking(move || -> Result<_, String> {
                        let lookup_fn = |sid: &str| {
                            lookup.get(sid).cloned().unwrap_or(SessionLookupMetadata {
                                lifecycle: BackupLifecycle::Deleted,
                                title: None,
                                provider: None,
                                model: None,
                                busy: false,
                            })
                        };
                        // Only a backup recorded for this workspace, or a thread that belongs to
                        // this workspace, may be checkpointed. `create_checkpoint` would
                        // otherwise initialize a fresh backup for any session id, claiming
                        // another workspace's session for `cwd`. (TS
                        // `WorkspaceBackupService.createCheckpoint` required existing metadata;
                        // Rust creates a thread's backup lazily, so its own threads are allowed.)
                        let existing = bm.read_workspace_backups(&cwd_for_op, None, lookup_fn)?;
                        if !owned_by_workspace
                            && !existing
                                .backups
                                .iter()
                                .any(|entry| entry.target_session_id == target_for_op)
                        {
                            return Err(format!("Unknown workspace backup: {target_for_op}"));
                        }
                        let state_opt = bm.create_checkpoint(
                            &target_for_op,
                            &cwd_for_op,
                            BackupTrigger::Manual,
                            meta_hint.as_ref().and_then(|m| m.title.clone()),
                            meta_hint.as_ref().and_then(|m| m.provider.clone()),
                            meta_hint.as_ref().and_then(|m| m.model.clone()),
                        )?;
                        let evt =
                            bm.read_workspace_backups(&cwd_for_op, Some(session_id), lookup_fn)?;
                        Ok((evt, state_opt))
                    })
                    .await
                    .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?
                    .map_err(|m| {
                        JsonRpcLiteError::new(
                            error_codes::INVALID_REQUEST,
                            format!("Failed to create workspace checkpoint: {m}"),
                        )
                    })?;

                drop(busy_guard);
                if let Some(ref state) = maybe_state
                    && self.get_live_thread(&target_sid).is_some()
                {
                    self.emit_session_backup_state(&target_sid, None, "manual_checkpoint", state);
                }
                Ok(json!({ "event": evt }))
            }

            "cowork/backups/workspace/restore" => {
                let p: WorkspaceBackupsRestoreParams = parse_strict_required(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let target_sid =
                    require_non_empty_trimmed(method, "targetSessionId", &p.target_session_id)?;
                let cp_id = p
                    .checkpoint_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                self.subscribe_workspace_control_bg(connection_id, &cwd);
                let cfg = self.load_workspace_config(&cwd).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?;
                if !cfg.backups_enabled {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_REQUEST,
                        BACKUPS_DISABLED_MESSAGE,
                    ));
                }
                let lookup = self.collect_backup_session_lookup(&cwd);
                let busy_guard = if lookup.contains_key(&target_sid) {
                    self.claim_target_session_busy(&target_sid)?
                } else {
                    None
                };
                let session_id = self.get_or_create_workspace_state_id(&cwd);
                let bm = Arc::clone(&self.backup_manager);
                let cwd_for_op = cwd.clone();
                let target_for_op = target_sid.clone();
                let (evt, state) = tokio::task::spawn_blocking(move || {
                    bm.restore_workspace_backup(
                        &cwd_for_op,
                        &target_for_op,
                        cp_id.as_deref(),
                        Some(session_id),
                        |sid| {
                            lookup.get(sid).cloned().unwrap_or(SessionLookupMetadata {
                                lifecycle: BackupLifecycle::Deleted,
                                title: None,
                                provider: None,
                                model: None,
                                busy: false,
                            })
                        },
                    )
                })
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?
                .map_err(|m| {
                    JsonRpcLiteError::new(
                        error_codes::INVALID_REQUEST,
                        format!("Failed to restore workspace backup: {m}"),
                    )
                })?;

                drop(busy_guard);
                if self.get_live_thread(&target_sid).is_some() {
                    self.emit_session_backup_state(&target_sid, None, "restore", &state);
                }
                Ok(json!({ "event": evt }))
            }

            "cowork/backups/workspace/deleteCheckpoint" => {
                let p: WorkspaceBackupsDeleteCheckpointParams =
                    parse_strict_required(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let target_sid =
                    require_non_empty_trimmed(method, "targetSessionId", &p.target_session_id)?;
                let cp_id = require_non_empty_trimmed(method, "checkpointId", &p.checkpoint_id)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                self.subscribe_workspace_control_bg(connection_id, &cwd);
                let cfg = self.load_workspace_config(&cwd).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?;
                if !cfg.backups_enabled {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_REQUEST,
                        BACKUPS_DISABLED_MESSAGE,
                    ));
                }
                let lookup = self.collect_backup_session_lookup(&cwd);
                let busy_guard = if lookup.contains_key(&target_sid) {
                    self.claim_target_session_busy(&target_sid)?
                } else {
                    None
                };
                let session_id = self.get_or_create_workspace_state_id(&cwd);
                let bm = Arc::clone(&self.backup_manager);
                let cwd_for_op = cwd.clone();
                let target_for_op = target_sid.clone();
                let (evt, state) = tokio::task::spawn_blocking(move || {
                    bm.delete_checkpoint(
                        &cwd_for_op,
                        &target_for_op,
                        &cp_id,
                        Some(session_id),
                        |sid| {
                            lookup.get(sid).cloned().unwrap_or(SessionLookupMetadata {
                                lifecycle: BackupLifecycle::Deleted,
                                title: None,
                                provider: None,
                                model: None,
                                busy: false,
                            })
                        },
                    )
                })
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?
                .map_err(|m| {
                    JsonRpcLiteError::new(
                        error_codes::INVALID_REQUEST,
                        format!("Failed to delete workspace checkpoint: {m}"),
                    )
                })?;

                drop(busy_guard);
                if self.get_live_thread(&target_sid).is_some() {
                    self.emit_session_backup_state(&target_sid, None, "delete", &state);
                }
                Ok(json!({ "event": evt }))
            }

            "cowork/backups/workspace/deleteEntry" => {
                let p: WorkspaceBackupsDeleteEntryParams =
                    parse_strict_required(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let target_sid =
                    require_non_empty_trimmed(method, "targetSessionId", &p.target_session_id)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                self.subscribe_workspace_control_bg(connection_id, &cwd);
                let cfg = self.load_workspace_config(&cwd).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?;
                if !cfg.backups_enabled {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_REQUEST,
                        BACKUPS_DISABLED_MESSAGE,
                    ));
                }
                let lookup = self.collect_backup_session_lookup(&cwd);
                let busy_guard = if lookup.contains_key(&target_sid) {
                    self.claim_target_session_busy(&target_sid)?
                } else {
                    None
                };
                let session_id = self.get_or_create_workspace_state_id(&cwd);
                let bm = Arc::clone(&self.backup_manager);
                let cwd_for_op = cwd.clone();
                let target_for_op = target_sid.clone();
                let evt = tokio::task::spawn_blocking(move || {
                    bm.delete_entry(&cwd_for_op, &target_for_op, Some(session_id), |sid| {
                        lookup.get(sid).cloned().unwrap_or(SessionLookupMetadata {
                            lifecycle: BackupLifecycle::Deleted,
                            title: None,
                            provider: None,
                            model: None,
                            busy: false,
                        })
                    })
                })
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?
                .map_err(|m| {
                    JsonRpcLiteError::new(
                        error_codes::INVALID_REQUEST,
                        format!("Failed to delete workspace backup: {m}"),
                    )
                })?;

                let emit_disabled = if let Some(live_arc) = self.get_live_thread(&target_sid) {
                    {
                        let mut live = live_arc.lock();
                        live.config_overrides
                            .insert("backupsEnabled".to_owned(), Value::Bool(false));
                    }
                    let _ = self
                        .persist_live_session(&live_arc, "backup_entry_deleted")
                        .await;
                    true
                } else {
                    false
                };
                drop(busy_guard);
                if emit_disabled {
                    let disabled_state =
                        self.backup_manager
                            .read_session_backup_state(&target_sid, &cwd, false);
                    self.emit_session_backup_state(&target_sid, None, "delete", &disabled_state);
                }
                Ok(json!({ "event": evt }))
            }

            _ => Err(JsonRpcLiteError::new(
                error_codes::METHOD_NOT_FOUND,
                format!("Unknown method: {method}"),
            )),
        }
    }

    // -------------------------------------------------------------------------
    // 3. External Skill & Plugin Importers (`cowork/import/*`, `VAL-EXT-006`)
    // -------------------------------------------------------------------------

    pub async fn handle_external_extension_import_rpc(
        self: &Arc<Self>,
        connection_id: &str,
        method: &str,
        raw_params: Option<&Value>,
    ) -> Result<Value, JsonRpcLiteError> {
        match method {
            "cowork/import/list" => {
                let p: ImportListParams = parse_strict_required(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                self.subscribe_workspace_control(connection_id, &cwd);
                let cfg = self.load_workspace_config(&cwd).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?;
                let session_id = self.get_or_create_workspace_state_id(&cwd);
                let ext = ExtensionManager::new(self.env.clone());
                let source = p.source;
                let kind = p.kind;
                let evt = tokio::task::spawn_blocking(move || {
                    list_importable(&ext, &cfg, source, kind, Some(session_id), None)
                })
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?;
                Ok(json!({ "event": evt }))
            }

            "cowork/import/plugin" => {
                let p: ImportPluginParams = parse_strict_required(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let source_path = require_non_empty_trimmed(method, "sourcePath", &p.source_path)?;
                if p.target_scope != "workspace" && p.target_scope != "user" {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: targetScope must be 'workspace' or 'user'"),
                    ));
                }
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                self.subscribe_workspace_control(connection_id, &cwd);
                if let Some(reason) = self.workspace_mutation_block_reason(&cwd) {
                    return Err(JsonRpcLiteError::new(error_codes::INVALID_REQUEST, reason));
                }
                let cfg = self.load_workspace_config(&cwd).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?;
                let session_id = self.get_or_create_workspace_state_id(&cwd);
                let ext = ExtensionManager::new(self.env.clone());
                let external_home = resolve_external_home(&cfg, p.source, None);
                let cowork_home_dir = self.homedir.join(".cowork");
                let canonical_source = validate_external_import_source_path(
                    method,
                    Path::new(&source_path),
                    &external_home,
                    ImportableKind::Plugin,
                    &[cfg.user_cowork_dir.as_path(), cowork_home_dir.as_path()],
                )?;

                import_external_plugin(
                    &ext,
                    &cfg,
                    &canonical_source,
                    p.conversion_required,
                    &p.target_scope,
                )
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;

                let cfg_after = self.load_workspace_config(&cwd).unwrap_or(cfg);
                if p.target_scope == "user" {
                    self.mcp_tool_cache.invalidate_all().await;
                } else {
                    self.mcp_tool_cache
                        .invalidate_workspace(&cfg_after.working_directory)
                        .await;
                }
                if let Some(bus) = self.ensure_skill_mutation_bus() {
                    let _ = bus.publish_mutation();
                }

                let (pcat, p_partial) = ext
                    .read_plugins_catalog_with_meta(&cfg_after)
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, m))?;
                let mut plugins_evt = json!({
                    "type": "plugins_catalog",
                    "sessionId": session_id,
                    "catalog": pcat,
                });
                if p_partial {
                    plugins_evt["availablePluginsPartial"] = Value::Bool(true);
                }

                let skills_cat_evt = self
                    .build_skills_catalog_event(&ext, &cfg_after, &cwd, &session_id)
                    .await?;
                let skills_list_evt = json!({
                    "type": "skills_list",
                    "sessionId": session_id,
                    "skills": ext.list_effective_skills(&cfg_after),
                });
                let mcp_snap = read_mcp_servers_snapshot(&cfg_after)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, m))?;
                let mcp_evt =
                    build_mcp_servers_event(&session_id, mcp_snap, cfg_after.trust_workspace_mcp);

                let events = vec![plugins_evt, skills_cat_evt, skills_list_evt, mcp_evt];
                for evt in &events {
                    self.broadcast_control_event(&cwd, evt);
                }

                let mut props = BTreeMap::new();
                props.insert("status".to_owned(), Value::String("installed".to_owned()));
                props.insert("pluginCount".to_owned(), Value::from(1_u64));
                self.observability
                    .capture_product_event("plugin_installed", &props);

                Ok(json!({ "events": events }))
            }

            "cowork/import/skill" => {
                let p: ImportSkillParams = parse_strict_required(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let source_path = require_non_empty_trimmed(method, "sourcePath", &p.source_path)?;
                if p.target_scope != "workspace" && p.target_scope != "user" {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: targetScope must be 'workspace' or 'user'"),
                    ));
                }
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                self.subscribe_workspace_control(connection_id, &cwd);
                if let Some(reason) = self.workspace_mutation_block_reason(&cwd) {
                    return Err(JsonRpcLiteError::new(error_codes::INVALID_REQUEST, reason));
                }
                let cfg = self.load_workspace_config(&cwd).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                })?;
                let session_id = self.get_or_create_workspace_state_id(&cwd);
                let ext = ExtensionManager::new(self.env.clone());
                let external_home = resolve_external_home(&cfg, p.source, None);
                let cowork_home_dir = self.homedir.join(".cowork");
                let canonical_source = validate_external_import_source_path(
                    method,
                    Path::new(&source_path),
                    &external_home,
                    ImportableKind::Skill,
                    &[cfg.user_cowork_dir.as_path(), cowork_home_dir.as_path()],
                )?;

                import_external_skill(&ext, &cfg, &canonical_source, &p.target_scope)
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;

                let cfg_after = self.load_workspace_config(&cwd).unwrap_or(cfg);
                if let Some(bus) = self.ensure_skill_mutation_bus() {
                    let _ = bus.publish_mutation();
                }

                let evt = self
                    .build_skills_catalog_event(&ext, &cfg_after, &cwd, &session_id)
                    .await?;
                self.broadcast_control_event(&cwd, &evt);

                let mut props = BTreeMap::new();
                props.insert("status".to_owned(), Value::String("installed".to_owned()));
                props.insert("skillCount".to_owned(), Value::from(1_u64));
                self.observability
                    .capture_product_event("skill_installed", &props);

                Ok(json!({ "event": evt }))
            }

            _ => Err(JsonRpcLiteError::new(
                error_codes::METHOD_NOT_FOUND,
                format!("Unknown method: {method}"),
            )),
        }
    }

    // -------------------------------------------------------------------------
    // 4. External Conversation Importers (`cowork/conversationImport/*`)
    // -------------------------------------------------------------------------

    fn build_conversation_import_service(&self) -> ConversationImportService {
        ConversationImportService::new(
            Arc::clone(&self.session_db),
            self.homedir.clone(),
            Some(cowork_config::ModelRegistry::clone(&self.model_registry())),
        )
    }

    fn known_workspaces_for_import(&self) -> Vec<KnownWorkspaceEntry> {
        let (summaries, _) = build_workspace_summaries(
            &self.working_directory,
            &self.homedir,
            self.desktop_service.as_deref(),
        );
        summaries
            .into_iter()
            .map(|w| KnownWorkspaceEntry {
                id: w.id,
                name: w.name,
                path: w.path,
            })
            .collect()
    }

    pub async fn handle_conversation_import_rpc(
        self: &Arc<Self>,
        method: &str,
        raw_params: Option<&Value>,
    ) -> Result<Value, JsonRpcLiteError> {
        match method {
            "cowork/conversationImport/sources/list" => {
                let p: ConversationImportSourcesListParams =
                    parse_strict_optional(method, raw_params)?;
                let selection = ConversationSourceSelectionOptions {
                    sources: p.sources,
                    include_codex: p.include_codex,
                    include_claude_code: p.include_claude_code,
                    include_cowork: p.include_cowork,
                    explicit_paths: p.explicit_paths,
                };
                validate_selection_non_empty(method, &selection)?;
                let svc = self.build_conversation_import_service();
                let sources = tokio::task::spawn_blocking(move || svc.discover_sources(&selection))
                    .await
                    .map_err(|e| {
                        JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                    })?;
                Ok(json!({ "sources": sources }))
            }

            "cowork/conversationImport/preview" => {
                let p: ConversationImportPreviewParams = parse_strict_optional(method, raw_params)?;
                if let Some(lim) = p.limit
                    && (lim == 0 || lim > 1000)
                {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: limit must be between 1 and 1000"),
                    ));
                }
                let selection = ConversationSourceSelectionOptions {
                    sources: p.sources,
                    include_codex: p.include_codex,
                    include_claude_code: p.include_claude_code,
                    include_cowork: p.include_cowork,
                    explicit_paths: p.explicit_paths,
                };
                validate_selection_non_empty(method, &selection)?;
                let include_archived = p.include_archived.unwrap_or(false);
                let limit = p.limit;
                let workspaces = self.known_workspaces_for_import();
                let svc = self.build_conversation_import_service();
                let res = tokio::task::spawn_blocking(move || {
                    svc.preview(&selection, limit, include_archived, &workspaces)
                })
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?;
                serde_json::to_value(res).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })
            }

            "cowork/conversationImport/workspaceMappings/validate" => {
                let p: ConversationImportValidateMappingsParams =
                    parse_strict_required(method, raw_params)?;
                for m in p.mappings.values() {
                    validate_workspace_mapping_input_fields(method, m)?;
                }
                let workspaces = self.known_workspaces_for_import();
                let svc = self.build_conversation_import_service();
                let mappings = p.mappings;
                let res = tokio::task::spawn_blocking(move || {
                    svc.validate_workspace_mappings(&mappings, &workspaces)
                })
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?;
                serde_json::to_value(res).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })
            }

            "cowork/conversationImport/import" => {
                let p: ConversationImportRunParams = parse_strict_required(method, raw_params)?;
                if p.selected.is_empty() {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: selected must include at least 1 conversation"),
                    ));
                }
                for sel in &p.selected {
                    if sel.fingerprint.trim().is_empty() {
                        return Err(JsonRpcLiteError::new(
                            error_codes::INVALID_PARAMS,
                            format!("{method}: selected fingerprint must be non-empty"),
                        ));
                    }
                }
                if let Some(ref mode) = p.mode
                    && mode != "skip-existing"
                {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: invalid mode '{mode}'"),
                    ));
                }
                if let Some(ref mappings) = p.mappings {
                    for m in mappings.values() {
                        validate_workspace_mapping_input_fields(method, m)?;
                    }
                }
                let provider = parse_optional_provider(method, "provider", &p.provider)?;
                let default_provider =
                    parse_optional_provider(method, "defaultProvider", &p.default_provider)?;
                let model = validate_optional_non_empty_trimmed(method, "model", &p.model)?;
                let default_model =
                    validate_optional_non_empty_trimmed(method, "defaultModel", &p.default_model)?;

                let selection = ConversationSourceSelectionOptions {
                    sources: p.sources,
                    include_codex: p.include_codex,
                    include_claude_code: p.include_claude_code,
                    include_cowork: p.include_cowork,
                    explicit_paths: p.explicit_paths,
                };
                validate_selection_non_empty(method, &selection)?;

                let cfg = self
                    .load_workspace_config(&self.working_directory)
                    .map_err(|e| {
                        JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string())
                    })?;
                let workspaces = self.known_workspaces_for_import();
                let svc = self.build_conversation_import_service();
                let desktop = self.desktop_service.clone();
                let fallback_wd = self.working_directory.clone();
                let cowork_root = canonicalize_sync(
                    &get_ai_coworker_paths(Some(&self.homedir), &self.env).root_dir,
                );
                let managed_roots = [
                    canonicalize_sync(&get_one_off_chats_root(&self.homedir)),
                    canonicalize_sync(&self.worktree_service.worktrees_root()),
                ];

                let res = svc
                    .import_selected(
                        &cfg,
                        ConversationImportRunInput {
                            selection,
                            selected: p.selected,
                            mappings: p.mappings,
                            provider,
                            model,
                            default_provider,
                            default_model,
                            include_archived: p.include_archived,
                        },
                        &workspaces,
                        |target_path, preferred_name| {
                            let target = Path::new(target_path);
                            if let Some(refusal) =
                                import_workspace_refusal(target, &cowork_root, &managed_roots)
                            {
                                return Err(refusal.to_owned());
                            }
                            if let Some(ref ds) = desktop {
                                ds.ensure_workspace_for_import(target, preferred_name, &fallback_wd)
                            } else {
                                let canon = canonicalize_sync(target);
                                let canon_str = canon.to_string_lossy().into_owned();
                                let name = preferred_name
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned)
                                    .or_else(|| {
                                        canon
                                            .file_name()
                                            .map(|s| s.to_string_lossy().into_owned())
                                            .filter(|s| !s.is_empty())
                                    })
                                    .unwrap_or_else(|| canon_str.clone());
                                Ok(cowork_harness::importers::EnsuredWorkspaceOutcome {
                                    workspace_id: None,
                                    workspace_path: canon_str,
                                    name,
                                    created: false,
                                })
                            }
                        },
                    )
                    .await;

                if !res.imported.is_empty() || !res.created_workspaces.is_empty() {
                    self.broadcast_workspace_list_changed();
                }

                serde_json::to_value(res).map_err(|e| {
                    JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
                })
            }

            _ => Err(JsonRpcLiteError::new(
                error_codes::METHOD_NOT_FOUND,
                format!("Unknown method: {method}"),
            )),
        }
    }

    // -------------------------------------------------------------------------
    // 5. Skill Improvement (`cowork/skills/improvement/*`, `VAL-EXT-006`)
    // -------------------------------------------------------------------------

    pub async fn handle_skill_improvement_rpc(
        self: &Arc<Self>,
        connection_id: &str,
        method: &str,
        raw_params: Option<&Value>,
    ) -> Result<Value, JsonRpcLiteError> {
        let svc = self.ensure_skill_improvement_service();
        match method {
            "cowork/skills/improvement/status" => {
                let p: SkillImprovementStatusParams = parse_strict_optional(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                self.subscribe_workspace_control_bg(connection_id, &cwd);
                let session_id = self.get_or_create_workspace_state_id(&cwd);
                let evt = tokio::task::spawn_blocking(move || {
                    svc.get_status(Some(session_id), Some(&cwd))
                })
                .await
                .map_err(|e| JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, e.to_string()))?
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                Ok(json!({ "event": evt }))
            }

            "cowork/skills/improvement/run" => {
                let p: SkillImprovementRunParams = parse_strict_optional(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let skill_name =
                    validate_optional_non_empty_trimmed(method, "skillName", &p.skill_name)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                self.subscribe_workspace_control_bg(connection_id, &cwd);
                svc.run_now(skill_name.as_deref(), Some(&cwd))
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                let session_id = self.get_or_create_workspace_state_id(&cwd);
                let evt = svc
                    .get_status(Some(session_id), Some(&cwd))
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                Ok(json!({ "event": evt }))
            }

            "cowork/skills/improvement/restore" => {
                let p: SkillImprovementRestoreParams = parse_strict_required(method, raw_params)?;
                let cwd_raw = validate_optional_non_empty_trimmed(method, "cwd", &p.cwd)?;
                let skill_name = require_non_empty_trimmed(method, "skillName", &p.skill_name)?;
                let cwd = self
                    .resolve_workspace_path(cwd_raw.as_deref(), method)
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
                self.subscribe_workspace_control_bg(connection_id, &cwd);
                svc.restore(&skill_name, Some(&cwd))
                    .await
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                let session_id = self.get_or_create_workspace_state_id(&cwd);
                let evt = svc
                    .get_status(Some(session_id), Some(&cwd))
                    .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
                Ok(json!({ "event": evt }))
            }

            _ => Err(JsonRpcLiteError::new(
                error_codes::METHOD_NOT_FOUND,
                format!("Unknown method: {method}"),
            )),
        }
    }
}

/// Checks a directory an import would add as a workspace (`ensureDesktopWorkspaceForPath`). Like
/// TS it must already exist (nothing is created). Unlike TS, a directory inside the Cowork data
/// root (credentials, config, plugins, skills, agent profiles, backups) is refused, except inside
/// the managed one-off chat and worktree roots, where the server itself creates threads.
fn import_workspace_refusal(
    target: &Path,
    cowork_root: &Path,
    managed_roots: &[PathBuf],
) -> Option<&'static str> {
    let canonical = canonicalize_sync(target);
    if !canonical.is_dir() {
        return Some("Workspace path must be an existing directory.");
    }
    let in_managed_root = managed_roots
        .iter()
        .any(|root| canonical != *root && is_inside(root, &canonical));
    if is_inside(cowork_root, &canonical) && !in_managed_root {
        return Some("A Cowork data directory cannot be imported as a workspace.");
    }
    None
}

fn validate_external_import_source_path(
    method: &str,
    source_path: &Path,
    external_home: &ExternalHome,
    kind: ImportableKind,
    cowork_roots: &[&Path],
) -> Result<PathBuf, JsonRpcLiteError> {
    let raw_canonical = std::fs::canonicalize(source_path).map_err(|_| {
        JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!(
                "{method}: sourcePath must be an existing directory inside the resolved {} {} directory",
                external_home.source.as_str(),
                kind.as_str()
            ),
        )
    })?;
    let canonical = canonicalize_sync(&raw_canonical);
    if !canonical.is_dir() {
        return Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: sourcePath must be an existing directory"),
        ));
    }
    if cowork_roots.iter().any(|root| is_inside(root, &canonical)) {
        return Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: sourcePath cannot be inside a Cowork data directory"),
        ));
    }
    let allowed_roots: &[PathBuf] = match kind {
        ImportableKind::Plugin => &external_home.plugin_scan_roots,
        ImportableKind::Skill => std::slice::from_ref(&external_home.skills_dir),
    };
    let in_allowed_root = allowed_roots.iter().any(|root| {
        let Ok(raw_root) = std::fs::canonicalize(root) else {
            return false;
        };
        let canon_root = canonicalize_sync(&raw_root);
        canonical != canon_root && is_inside(&canon_root, &canonical)
    });
    if !in_allowed_root {
        return Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!(
                "{method}: sourcePath must be inside the resolved {} {} directory",
                external_home.source.as_str(),
                kind.as_str()
            ),
        ));
    }
    Ok(canonical)
}

fn validate_spreadsheet_patch_ops(
    method: &str,
    ops: &[SpreadsheetBatchPatchOperation],
) -> Result<(), JsonRpcLiteError> {
    for op in ops {
        match op {
            // The sheet engine checks these and explains what is wrong with them.
            SpreadsheetBatchPatchOperation::Edit { .. }
            | SpreadsheetBatchPatchOperation::Restore { .. }
            | SpreadsheetBatchPatchOperation::Replace { .. } => {}
            SpreadsheetBatchPatchOperation::Cell {
                sheet_name,
                address,
                ..
            } => {
                if address.trim().is_empty() {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: cell address must be non-empty"),
                    ));
                }
                if let Some(sn) = sheet_name
                    && sn.trim().is_empty()
                {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: sheetName must be non-empty"),
                    ));
                }
            }
            SpreadsheetBatchPatchOperation::Format {
                sheet_name,
                range,
                style,
            } => {
                if range.trim().is_empty() {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: format range must be non-empty"),
                    ));
                }
                if let Some(sn) = sheet_name
                    && sn.trim().is_empty()
                {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: sheetName must be non-empty"),
                    ));
                }
                style.validate().map_err(|m| {
                    JsonRpcLiteError::new(error_codes::INVALID_PARAMS, format!("{method}: {m}"))
                })?;
            }
            SpreadsheetBatchPatchOperation::Merge {
                sheet_name, range, ..
            } => {
                if range.trim().is_empty() {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: merge range must be non-empty"),
                    ));
                }
                if let Some(sn) = sheet_name
                    && sn.trim().is_empty()
                {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: sheetName must be non-empty"),
                    ));
                }
            }
            SpreadsheetBatchPatchOperation::ColumnWidth {
                sheet_name,
                width_px,
                ..
            } => {
                if let Some(sn) = sheet_name
                    && sn.trim().is_empty()
                {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: sheetName must be non-empty"),
                    ));
                }
                if let Some(w) = width_px
                    && (!w.is_finite() || *w <= 0.0)
                {
                    return Err(JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("{method}: widthPx must be positive"),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn validate_workspace_mapping_input_fields(
    method: &str,
    mapping: &ConversationWorkspaceMappingInput,
) -> Result<(), JsonRpcLiteError> {
    match mapping {
        ConversationWorkspaceMappingInput::Existing { workspace_id }
        | ConversationWorkspaceMappingInput::Fallback { workspace_id } => {
            if workspace_id.trim().is_empty() {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!("{method}: workspaceId must be non-empty"),
                ));
            }
        }
        ConversationWorkspaceMappingInput::Create { path, name } => {
            if path.trim().is_empty() {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!("{method}: path must be non-empty"),
                ));
            }
            if let Some(n) = name
                && n.trim().is_empty()
            {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!("{method}: name must be non-empty when provided"),
                ));
            }
        }
    }
    Ok(())
}

fn parse_optional_provider(
    method: &str,
    field: &str,
    raw: &Option<String>,
) -> Result<Option<ProviderName>, JsonRpcLiteError> {
    let Some(s) = raw else {
        return Ok(None);
    };
    ProviderName::parse(s.trim())
        .ok_or_else(|| {
            JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                format!("{method}: invalid {field} '{s}'"),
            )
        })
        .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_workspace_refusal_requires_existing_dir_outside_cowork_data() {
        let tmp = tempfile::tempdir().unwrap();
        let base = canonicalize_sync(tmp.path());
        let home = base.join("home");
        let cowork_root = home.join(".cowork");
        let chats = cowork_root.join("chats");
        let worktrees = cowork_root.join("worktrees");
        let project = base.join("project");
        for dir in [
            &project,
            &cowork_root.join("auth"),
            &chats.join("chat-1"),
            &worktrees.join("wt-1"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let managed = [chats.clone(), worktrees.clone()];
        let refusal = |path: &Path| import_workspace_refusal(path, &cowork_root, &managed);

        assert_eq!(refusal(&project), None);
        assert_eq!(refusal(&home), None);
        assert_eq!(refusal(&chats.join("chat-1")), None);
        assert_eq!(refusal(&worktrees.join("wt-1")), None);

        let missing = base.join("missing");
        assert_eq!(
            refusal(&missing),
            Some("Workspace path must be an existing directory.")
        );
        assert!(!missing.exists(), "an import must not create directories");

        for data_dir in [
            cowork_root.clone(),
            cowork_root.join("auth"),
            chats,
            worktrees,
        ] {
            assert_eq!(
                refusal(&data_dir),
                Some("A Cowork data directory cannot be imported as a workspace."),
                "{}",
                data_dir.display()
            );
        }
    }

    #[test]
    fn validate_external_import_source_path_enforces_roots_and_blocks_cowork_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let base = canonicalize_sync(tmp.path());
        let home = base.join("home");
        let cowork_root = home.join(".cowork");
        let cowork_auth = cowork_root.join("auth");
        let claude_home = home.join(".claude");
        let claude_cache = claude_home.join("plugins/cache");
        let claude_market = claude_home.join("plugins/marketplaces");
        let claude_plugin = claude_cache.join("acme/1.0.0");
        let claude_market_plugin = claude_market.join("official/kit");
        let claude_other = claude_home.join("projects/p1");
        let codex_home = home.join(".codex");
        let codex_skills = codex_home.join("skills");
        let codex_skill = codex_skills.join("helper");
        let outside_dir = base.join("outside");
        let skill_file = codex_skills.join("not-a-dir.txt");

        for dir in [
            &cowork_auth,
            &claude_plugin,
            &claude_market_plugin,
            &claude_other,
            &codex_skill,
            &outside_dir,
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(&skill_file, "hi").unwrap();

        let claude = ExternalHome {
            source: ExternalImportSource::Claude,
            home_dir: claude_home.clone(),
            exists: true,
            plugin_scan_roots: vec![claude_cache.clone(), claude_market.clone()],
            skills_dir: claude_home.join("skills"),
        };
        let codex = ExternalHome {
            source: ExternalImportSource::Codex,
            home_dir: codex_home.clone(),
            exists: true,
            plugin_scan_roots: vec![codex_home.join("plugins/cache")],
            skills_dir: codex_skills.clone(),
        };
        let cowork_roots = [cowork_root.as_path()];

        assert_eq!(
            validate_external_import_source_path(
                "cowork/import/plugin",
                &claude_plugin,
                &claude,
                ImportableKind::Plugin,
                &cowork_roots,
            )
            .unwrap(),
            claude_plugin
        );
        assert_eq!(
            validate_external_import_source_path(
                "cowork/import/plugin",
                &claude_market_plugin,
                &claude,
                ImportableKind::Plugin,
                &cowork_roots,
            )
            .unwrap(),
            claude_market_plugin
        );
        assert_eq!(
            validate_external_import_source_path(
                "cowork/import/skill",
                &codex_skill,
                &codex,
                ImportableKind::Skill,
                &cowork_roots,
            )
            .unwrap(),
            codex_skill
        );

        let missing = codex_skills.join("missing");
        let traversal = claude_cache.join("../../outside");
        for (home_cfg, kind, bad_path) in [
            (&claude, ImportableKind::Plugin, &claude_cache),
            (&claude, ImportableKind::Plugin, &claude_other),
            (&claude, ImportableKind::Plugin, &outside_dir),
            (&claude, ImportableKind::Plugin, &traversal),
            (&claude, ImportableKind::Plugin, &cowork_root),
            (&claude, ImportableKind::Plugin, &cowork_auth),
            (&codex, ImportableKind::Plugin, &claude_plugin),
            (&codex, ImportableKind::Skill, &codex_skills),
            (&codex, ImportableKind::Skill, &skill_file),
            (&codex, ImportableKind::Skill, &missing),
            (&codex, ImportableKind::Skill, &cowork_auth),
        ] {
            let err = validate_external_import_source_path(
                "cowork/import/test",
                bad_path,
                home_cfg,
                kind,
                &cowork_roots,
            )
            .unwrap_err();
            assert_eq!(
                err.code,
                error_codes::INVALID_PARAMS,
                "{}",
                bad_path.display()
            );
        }

        #[cfg(unix)]
        {
            let escaped_link = codex_skills.join("escaped");
            std::os::unix::fs::symlink(&outside_dir, &escaped_link).unwrap();
            assert!(
                validate_external_import_source_path(
                    "cowork/import/skill",
                    &escaped_link,
                    &codex,
                    ImportableKind::Skill,
                    &cowork_roots,
                )
                .is_err()
            );

            let cowork_link = claude_cache.join("cowork-link");
            std::os::unix::fs::symlink(&cowork_auth, &cowork_link).unwrap();
            assert!(
                validate_external_import_source_path(
                    "cowork/import/plugin",
                    &cowork_link,
                    &claude,
                    ImportableKind::Plugin,
                    &cowork_roots,
                )
                .is_err()
            );
        }
    }
}
