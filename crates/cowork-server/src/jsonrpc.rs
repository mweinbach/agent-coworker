use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use cowork_config::same_workspace_path;
use cowork_config::sync::Mutex;
use cowork_protocol::{
    ClientInfo, CommandExecuteParams, CommandListParams, ConnectorsOpenAiNativeListParams,
    ConnectorsOpenAiNativeRefreshParams, ConnectorsOpenAiNativeSetEnabledParams,
    CreationPreflightParams, InitializeResult, JSONRPC_PROTOCOL_VERSION, JsonRpcLiteClientMessage,
    JsonRpcLiteError, JsonRpcLiteId, JsonRpcLiteNotification, JsonRpcLiteOutbound,
    JsonRpcLiteRequest, JsonRpcLiteResponse, JsonRpcThreadSection, MemoryAdvancedDeleteParams,
    MemoryAdvancedFolderDeleteParams, MemoryAdvancedFolderGenerateParams,
    MemoryAdvancedFolderListParams, MemoryAdvancedFolderUpsertParams, MemoryAdvancedGenerateParams,
    MemoryAdvancedListParams, MemoryAdvancedUpsertParams, MemoryDeleteParams, MemoryListParams,
    MemoryUpsertParams, NegotiatedServerCapabilities, ProviderAuthAuthorizeParams,
    ProviderAuthCallbackParams, ProviderAuthCopyApiKeyParams, ProviderAuthLogoutParams,
    ProviderAuthMethodsReadParams, ProviderAuthSetApiKeyParams, ProviderAuthSetConfigParams,
    ProviderCapabilitiesCheckParams, ProviderCatalogReadParams, ProviderCodexAppServerStatusParams,
    ProviderCodexAppServerUpdateParams, ProviderCustomModelAddParams,
    ProviderCustomModelDeleteParams, ProviderLmStudioLocalStartParams,
    ProviderLmStudioLocalStatusParams, ProviderModelResetEnabledParams,
    ProviderModelSetCompactionParams, ProviderModelSetEnabledParams, ProviderRuntimeStatusParams,
    ProviderRuntimeUpdateParams, ProviderStatusRefreshParams, RuntimeDiagnosticsReadParams,
    RuntimeLibreOfficeCheckParams, ServerInfo, SessionConfigSetParams, SessionDefaultsApplyParams,
    SessionDeleteParams, SessionFileUploadParams, SessionHarnessContextGetParams,
    SessionHarnessContextSetParams, SessionModelSetParams, SessionStateReadParams,
    SessionTitleSetParams, SessionUsageBudgetSetParams, ThreadArchivedSetParams, ThreadForkParams,
    ThreadHydrateParams, ThreadListParams, ThreadPinnedSetParams, ThreadProjectSetParams,
    ThreadReadParams, ThreadResumeParams, ThreadSectionDeleteParams, ThreadSectionSetParams,
    ThreadSectionUpsertParams, ThreadStartParams, ThreadUnreadSetParams, ThreadUnsubscribeParams,
    TransportDescriptor, TurnInterruptParams, TurnStartParams, TurnSteerParams,
    WorkspaceBootstrapParams, WorkspaceListParams, WorkspaceSwitchParams, error_codes,
    parse_initialize_params, parse_initialized_params,
};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::http_desktop::build_workspace_summaries;
use crate::registry::ServerRuntimeState;

fn epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug)]
struct HandshakeFlags {
    initialize_received: bool,
    initialized_received: bool,
    client_info: Option<ClientInfo>,
    tool_retry_lineage: bool,
    task_read_allowed: bool,
    task_mutation_allowed: bool,
}

/// Per-connection JSON-RPC-lite state (`initialize` -> `initialized` guard + overload counter).
#[derive(Debug)]
pub struct ConnectionRpcState {
    pub connection_id: String,
    pub transport_type: String,
    pub protocol_mode: String,
    pub selected_subprotocol: Option<String>,
    flags: Mutex<HandshakeFlags>,
    pending_requests: Arc<AtomicUsize>,
    deferred_broadcasts: Mutex<Vec<JsonRpcLiteNotification>>,
    /// Last activity in epoch seconds, used to reclaim idle `/rpc` client state.
    last_active: AtomicU64,
    /// A reply to a replayed request waits until resume installs the live subscription.
    pub(crate) replay_gate: tokio::sync::Mutex<()>,
}

impl ConnectionRpcState {
    pub fn new(
        connection_id: impl Into<String>,
        transport_type: impl Into<String>,
        selected_subprotocol: Option<String>,
    ) -> Self {
        Self::new_with_protocol_mode(
            connection_id,
            transport_type,
            "jsonrpc",
            selected_subprotocol,
        )
    }

    pub fn new_with_protocol_mode(
        connection_id: impl Into<String>,
        transport_type: impl Into<String>,
        protocol_mode: impl Into<String>,
        selected_subprotocol: Option<String>,
    ) -> Self {
        Self {
            connection_id: connection_id.into(),
            transport_type: transport_type.into(),
            protocol_mode: protocol_mode.into(),
            selected_subprotocol,
            flags: Mutex::new(HandshakeFlags {
                initialize_received: false,
                initialized_received: false,
                client_info: None,
                tool_retry_lineage: false,
                task_read_allowed: true,
                task_mutation_allowed: true,
            }),
            pending_requests: Arc::new(AtomicUsize::new(0)),
            deferred_broadcasts: Mutex::new(Vec::new()),
            last_active: AtomicU64::new(epoch_secs()),
            replay_gate: tokio::sync::Mutex::new(()),
        }
    }

    /// Records activity so the idle reaper does not reclaim a live `/rpc` client.
    pub fn touch(&self) {
        self.last_active.store(epoch_secs(), Ordering::Relaxed);
    }

    /// How long since this connection last handled a message.
    pub fn idle_for(&self) -> std::time::Duration {
        let last = self.last_active.load(Ordering::Relaxed);
        std::time::Duration::from_secs(epoch_secs().saturating_sub(last))
    }

    pub fn defer_post_response_broadcast(&self, notif: JsonRpcLiteNotification) {
        self.deferred_broadcasts.lock().push(notif);
    }

    pub fn drain_deferred_broadcasts(&self) -> Vec<JsonRpcLiteNotification> {
        std::mem::take(&mut *self.deferred_broadcasts.lock())
    }

    pub fn is_ready(&self) -> bool {
        let g = self.flags.lock();
        g.initialize_received && g.initialized_received
    }

    pub fn client_info(&self) -> Option<ClientInfo> {
        self.flags.lock().client_info.clone()
    }

    pub fn tool_retry_lineage(&self) -> bool {
        self.flags.lock().tool_retry_lineage
    }

    pub fn task_read_allowed(&self) -> bool {
        self.flags.lock().task_read_allowed
    }

    pub fn task_mutation_allowed(&self) -> bool {
        self.flags.lock().task_mutation_allowed
    }

    pub fn set_task_permissions(&self, read_allowed: bool, mutation_allowed: bool) {
        let mut g = self.flags.lock();
        g.task_read_allowed = read_allowed;
        g.task_mutation_allowed = mutation_allowed;
    }
}

struct PendingRequestGuard {
    counter: Arc<AtomicUsize>,
}

impl PendingRequestGuard {
    fn try_acquire(counter: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        loop {
            let current = counter.load(Ordering::Acquire);
            if current >= max {
                return None;
            }
            if counter
                .compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(Self {
                    counter: counter.clone(),
                });
            }
        }
    }
}

impl Drop for PendingRequestGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

fn parse_params_required<T: DeserializeOwned>(
    method: &str,
    raw: Option<&Value>,
) -> Result<T, JsonRpcLiteError> {
    let Some(val) = raw else {
        return Err(JsonRpcLiteError::new(
            error_codes::INVALID_PARAMS,
            format!("{method}: invalid params"),
        ));
    };
    serde_json::from_value::<T>(val.clone()).map_err(|err| {
        JsonRpcLiteError::new(error_codes::INVALID_PARAMS, format!("{method}: {err}"))
    })
}

fn parse_params_optional<T: DeserializeOwned + Default>(
    method: &str,
    raw: Option<&Value>,
) -> Result<T, JsonRpcLiteError> {
    match raw {
        None | Some(Value::Null) => Ok(T::default()),
        Some(val) => serde_json::from_value::<T>(val.clone()).map_err(|err| {
            JsonRpcLiteError::new(error_codes::INVALID_PARAMS, format!("{method}: {err}"))
        }),
    }
}

/// Dispatches a validated JSON-RPC-lite client message against `ConnectionRpcState` and `ServerRuntimeState`.
/// Returns `Some(response)` when an outbound JSON-RPC response frame must be returned.
pub async fn dispatch_client_message(
    runtime: &Arc<ServerRuntimeState>,
    conn: &ConnectionRpcState,
    message: JsonRpcLiteClientMessage,
) -> Option<JsonRpcLiteResponse> {
    match message {
        JsonRpcLiteClientMessage::ClientResponse(client_resp) => {
            // Client replies to server-initiated requests bypass pre-init guards.
            let _replay = conn.replay_gate.lock().await;
            runtime.resolve_client_interaction_response(&conn.connection_id, &client_resp)
        }
        JsonRpcLiteClientMessage::Notification(notif) => {
            dispatch_notification(runtime, conn, notif)
        }
        JsonRpcLiteClientMessage::Request(req) => Some(dispatch_request(runtime, conn, req).await),
    }
}

fn dispatch_notification(
    runtime: &Arc<ServerRuntimeState>,
    conn: &ConnectionRpcState,
    notif: JsonRpcLiteNotification,
) -> Option<JsonRpcLiteResponse> {
    if notif.method == "initialize" {
        return Some(JsonRpcLiteResponse::error(
            None,
            JsonRpcLiteError::new(
                error_codes::INVALID_REQUEST,
                "initialize must be sent as a request",
            ),
        ));
    }

    if notif.method == "initialized" {
        if let Err(err) = parse_initialized_params(notif.params.as_ref()) {
            return Some(JsonRpcLiteResponse::error(None, err));
        }
        let mut flags = conn.flags.lock();
        if !flags.initialize_received {
            return Some(JsonRpcLiteResponse::error(
                None,
                JsonRpcLiteError::new(error_codes::NOT_INITIALIZED, "Not initialized"),
            ));
        }
        flags.initialized_received = true;
        drop(flags);
        runtime.mark_connection_ready(&conn.connection_id);
        return None;
    }

    if !conn.is_ready() {
        return Some(JsonRpcLiteResponse::error(
            None,
            JsonRpcLiteError::new(error_codes::NOT_INITIALIZED, "Not initialized"),
        ));
    }

    // Known or unknown post-handshake notifications are benignly ignored.
    None
}

async fn dispatch_request(
    runtime: &Arc<ServerRuntimeState>,
    conn: &ConnectionRpcState,
    req: JsonRpcLiteRequest,
) -> JsonRpcLiteResponse {
    if req.method == "initialize" {
        {
            let flags = conn.flags.lock();
            if flags.initialize_received {
                return JsonRpcLiteResponse::error(
                    Some(req.id),
                    JsonRpcLiteError::new(error_codes::ALREADY_INITIALIZED, "Already initialized"),
                );
            }
        }
        let parsed = match parse_initialize_params(req.params.as_ref()) {
            Ok(p) => p,
            Err(err) => return JsonRpcLiteResponse::error(Some(req.id), err),
        };
        let tool_retry_lineage = parsed
            .capabilities
            .as_ref()
            .and_then(|c| c.tool_retry_lineage)
            == Some(true);
        let opt_out: HashSet<String> = parsed
            .capabilities
            .as_ref()
            .and_then(|c| c.opt_out_notification_methods.clone())
            .unwrap_or_default()
            .into_iter()
            .collect();

        {
            let mut flags = conn.flags.lock();
            if flags.initialize_received {
                return JsonRpcLiteResponse::error(
                    Some(req.id),
                    JsonRpcLiteError::new(error_codes::ALREADY_INITIALIZED, "Already initialized"),
                );
            }
            flags.initialize_received = true;
            flags.client_info = Some(parsed.client_info);
            flags.tool_retry_lineage = tool_retry_lineage;
        }
        runtime.send_queue.set_connection_capabilities(
            &conn.connection_id,
            opt_out,
            tool_retry_lineage,
        );

        let result = InitializeResult {
            protocol_version: JSONRPC_PROTOCOL_VERSION.to_owned(),
            server_info: ServerInfo {
                name: "cowork".to_owned(),
                subprotocol: conn.selected_subprotocol.clone(),
            },
            capabilities: NegotiatedServerCapabilities {
                experimental_api: true,
                tool_retry_lineage: tool_retry_lineage.then_some(true),
            },
            transport: TransportDescriptor {
                transport_type: conn.transport_type.clone(),
                protocol_mode: conn.protocol_mode.clone(),
            },
        };
        return JsonRpcLiteResponse::success(req.id, serde_json::to_value(result).unwrap());
    }

    if req.method == "initialized" {
        if let Err(err) = parse_initialized_params(req.params.as_ref()) {
            return JsonRpcLiteResponse::error(Some(req.id), err);
        }
        let mut flags = conn.flags.lock();
        if !flags.initialize_received {
            return JsonRpcLiteResponse::error(
                Some(req.id),
                JsonRpcLiteError::new(error_codes::NOT_INITIALIZED, "Not initialized"),
            );
        }
        flags.initialized_received = true;
        drop(flags);
        runtime.mark_connection_ready(&conn.connection_id);
        return JsonRpcLiteResponse::success(req.id, json!({}));
    }

    if !conn.is_ready() {
        return JsonRpcLiteResponse::error(
            Some(req.id),
            JsonRpcLiteError::new(error_codes::NOT_INITIALIZED, "Not initialized"),
        );
    }

    let Some(_guard) =
        PendingRequestGuard::try_acquire(&conn.pending_requests, runtime.max_pending_requests)
    else {
        return JsonRpcLiteResponse::error(
            Some(req.id),
            JsonRpcLiteError::new(
                error_codes::SERVER_OVERLOADED,
                "Too many in-flight JSON-RPC requests",
            ),
        );
    };

    let req_id: JsonRpcLiteId = req.id.clone();
    match route_ready_request(runtime, conn, &req).await {
        Ok(result) => JsonRpcLiteResponse::success(req_id, result),
        Err(err) => JsonRpcLiteResponse::error(Some(req_id), err),
    }
}

async fn route_ready_request(
    runtime: &Arc<ServerRuntimeState>,
    conn: &ConnectionRpcState,
    req: &JsonRpcLiteRequest,
) -> Result<Value, JsonRpcLiteError> {
    let method = req.method.as_str();
    match method {
        "ping" => {
            if let Some(val) = &req.params
                && !val.is_object()
                && !val.is_null()
            {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    "ping: invalid params",
                ));
            }
            Ok(json!({}))
        }

        "thread/start" => {
            let p: ThreadStartParams = parse_params_optional(method, req.params.as_ref())?;
            let cwd = runtime
                .resolve_workspace_path(p.cwd.as_deref(), method)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            runtime.subscribe_workspace_control_bg(&conn.connection_id, &cwd);
            let (thread, _) = runtime
                .start_or_get_thread(
                    &cwd,
                    p.client_thread_id.as_deref(),
                    p.provider.as_deref(),
                    p.model.as_deref(),
                    &conn.connection_id,
                )
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            let out = json!({ "thread": thread });
            runtime.send_to_connection(
                &conn.connection_id,
                &JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
                    method: "thread/started".to_owned(),
                    params: Some(out.clone()),
                }),
            );
            Ok(out)
        }

        "thread/resume" => {
            let p: ThreadResumeParams = parse_params_required(method, req.params.as_ref())?;
            let (thread, replay_health) = runtime
                .resume_thread(conn, &p.thread_id, p.after_seq.unwrap_or(0))
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            let mut out = Map::new();
            out.insert(
                "thread".to_owned(),
                serde_json::to_value(&thread).unwrap_or(Value::Null),
            );
            if let Some(rh) = replay_health {
                out.insert(
                    "replayHealth".to_owned(),
                    serde_json::to_value(rh).unwrap_or(Value::Null),
                );
            }
            runtime.send_to_connection(
                &conn.connection_id,
                &JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
                    method: "thread/started".to_owned(),
                    params: Some(json!({ "thread": thread })),
                }),
            );
            Ok(Value::Object(out))
        }

        "thread/list" => {
            let p: ThreadListParams = parse_params_optional(method, req.params.as_ref())?;
            if p.limit == Some(0) {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    "thread/list limit must be greater than 0",
                ));
            }
            let mut cwd = runtime
                .resolve_workspace_path(p.cwd.as_deref(), method)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            if let Some(project_id) = p.project_id.as_deref() {
                let (workspaces, _) = build_workspace_summaries(
                    &runtime.working_directory,
                    &runtime.homedir,
                    runtime.desktop_service.as_deref(),
                );
                let project = workspaces
                    .iter()
                    .find(|workspace| workspace.id == project_id)
                    .ok_or_else(|| {
                        JsonRpcLiteError::new(
                            error_codes::INVALID_PARAMS,
                            format!("Unknown project: {project_id}"),
                        )
                    })?;
                cwd = std::path::PathBuf::from(&project.path);
            }
            let (threads, total) = runtime.list_workspace_threads(&cwd, p.offset, p.limit);
            let response_project_id = if let Some(project_id) = p.project_id.clone() {
                Some(project_id)
            } else {
                let (workspaces, _) = build_workspace_summaries(
                    &runtime.working_directory,
                    &runtime.homedir,
                    runtime.desktop_service.as_deref(),
                );
                workspaces
                    .iter()
                    .find(|workspace| same_workspace_path(&workspace.path, &cwd.to_string_lossy()))
                    .map(|workspace| workspace.id.clone())
            };
            let sections: Vec<JsonRpcThreadSection> = runtime
                .session_db
                .list_thread_sections(&cwd.to_string_lossy())
                .unwrap_or_default()
                .into_iter()
                .map(|section| JsonRpcThreadSection {
                    id: section.section_id,
                    project_id: response_project_id.clone().unwrap_or_default(),
                    name: section.name,
                    position: section.position.max(0) as u64,
                })
                .collect();
            Ok(json!({
                "threads": threads,
                "total": total,
                "projectId": response_project_id,
                "sections": sections,
            }))
        }

        "thread/read" => {
            let p: ThreadReadParams = parse_params_required(method, req.params.as_ref())?;
            runtime
                .read_or_hydrate_thread(&p.thread_id, 0, p.include_turns.unwrap_or(false))
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))
        }

        "thread/hydrate" => {
            let p: ThreadHydrateParams = parse_params_required(method, req.params.as_ref())?;
            runtime
                .read_or_hydrate_thread(
                    &p.thread_id,
                    p.after_seq.unwrap_or(0),
                    p.include_turns.unwrap_or(false),
                )
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))
        }

        "thread/unsubscribe" => {
            let p: ThreadUnsubscribeParams = parse_params_required(method, req.params.as_ref())?;
            let status = runtime.unsubscribe(&conn.connection_id, &p.thread_id);
            if status == "unsubscribed" {
                runtime.send_to_connection(
                    &conn.connection_id,
                    &JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
                        method: "thread/closed".to_owned(),
                        params: Some(json!({ "threadId": p.thread_id })),
                    }),
                );
            }
            Ok(json!({ "status": status }))
        }

        "thread/fork" => {
            let p: ThreadForkParams = parse_params_required(method, req.params.as_ref())?;
            runtime
                .ensure_thread_execution_workspace(&p.thread_id)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            runtime
                .handle_thread_fork(Some(&conn.connection_id), &p)
                .await
        }

        "thread/pinned/set" => {
            let p: ThreadPinnedSetParams = parse_params_required(method, req.params.as_ref())?;
            let thread = runtime
                .set_thread_pinned(&p.thread_id, p.pinned)
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            Ok(json!({ "thread": thread }))
        }

        "thread/archived/set" => {
            let p: ThreadArchivedSetParams = parse_params_required(method, req.params.as_ref())?;
            let thread = runtime
                .set_thread_archived(&p.thread_id, p.archived)
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            Ok(json!({ "thread": thread }))
        }

        "thread/project/set" => {
            let p: ThreadProjectSetParams = parse_params_required(method, req.params.as_ref())?;
            let thread = runtime
                .manageable_thread_snapshot(&p.thread_id)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            let (workspaces, _) = build_workspace_summaries(
                &runtime.working_directory,
                &runtime.homedir,
                runtime.desktop_service.as_deref(),
            );
            let project = workspaces
                .iter()
                .find(|workspace| workspace.id == p.project_id)
                .ok_or_else(|| {
                    JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("Unknown project: {}", p.project_id),
                    )
                })?;
            if project.workspace_kind != "project" {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    "Chats can only be moved into a project",
                ));
            }
            let clear_override = same_workspace_path(&thread.cwd, &project.path);
            let updated = runtime
                .set_thread_project(
                    &p.thread_id,
                    (!clear_override).then(|| p.project_id.clone()),
                    (!clear_override).then(|| project.path.clone()),
                )
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            runtime.broadcast_workspace_list_changed();
            Ok(json!({
                "thread": updated,
                "previousProjectId": thread.project_id,
            }))
        }

        "thread/unread/set" => {
            let p: ThreadUnreadSetParams = parse_params_required(method, req.params.as_ref())?;
            let thread = runtime
                .set_thread_unread(&p.thread_id, p.unread)
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            runtime.broadcast_workspace_list_changed();
            Ok(json!({ "thread": thread }))
        }

        "thread/section/set" => {
            let p: ThreadSectionSetParams = parse_params_required(method, req.params.as_ref())?;
            let Some(section_id) = p.section_id else {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    "sectionId is required (use null to clear)",
                ));
            };
            let thread = runtime
                .set_thread_section(&p.thread_id, section_id)
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            runtime.broadcast_workspace_list_changed();
            Ok(json!({ "thread": thread }))
        }

        "thread/section/upsert" => {
            let p: ThreadSectionUpsertParams = parse_params_required(method, req.params.as_ref())?;
            let (workspaces, _) = build_workspace_summaries(
                &runtime.working_directory,
                &runtime.homedir,
                runtime.desktop_service.as_deref(),
            );
            let project = workspaces
                .iter()
                .find(|workspace| workspace.id == p.project_id)
                .ok_or_else(|| {
                    JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("Unknown project: {}", p.project_id),
                    )
                })?;
            let position = match p.position {
                Some(pos) => {
                    if pos > cowork_protocol::schemas::MAX_SAFE_INTEGER_U64 {
                        return Err(JsonRpcLiteError::new(
                            error_codes::INVALID_PARAMS,
                            format!(
                                "position must be <= {}",
                                cowork_protocol::schemas::MAX_SAFE_INTEGER_U64
                            ),
                        ));
                    }
                    Some(i64::try_from(pos).map_err(|_| {
                        JsonRpcLiteError::new(
                            error_codes::INVALID_PARAMS,
                            "position exceeds i64::MAX",
                        )
                    })?)
                }
                None => None,
            };
            let section = runtime
                .upsert_thread_section(p.section_id, project.path.clone(), p.name, position)
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            runtime.broadcast_workspace_list_changed();
            Ok(json!({
                "section": JsonRpcThreadSection {
                    id: section.section_id,
                    project_id: p.project_id,
                    name: section.name,
                    position: section.position.max(0) as u64,
                }
            }))
        }

        "thread/section/delete" => {
            let p: ThreadSectionDeleteParams = parse_params_required(method, req.params.as_ref())?;
            let (workspaces, _) = build_workspace_summaries(
                &runtime.working_directory,
                &runtime.homedir,
                runtime.desktop_service.as_deref(),
            );
            let project = workspaces
                .iter()
                .find(|workspace| workspace.id == p.project_id)
                .ok_or_else(|| {
                    JsonRpcLiteError::new(
                        error_codes::INVALID_PARAMS,
                        format!("Unknown project: {}", p.project_id),
                    )
                })?;
            let deleted = runtime
                .delete_thread_section(&project.path, &p.section_id)
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            runtime.broadcast_workspace_list_changed();
            Ok(json!({
                "sectionId": p.section_id,
                "deleted": deleted,
            }))
        }

        "cowork/session/title/set" => {
            let p: SessionTitleSetParams = parse_params_required(method, req.params.as_ref())?;
            let event = runtime
                .set_session_title(&p.thread_id, &p.title)
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            Ok(json!({ "event": event }))
        }

        "cowork/session/state/read" => {
            let p: SessionStateReadParams = parse_params_optional(method, req.params.as_ref())?;
            let cwd = runtime
                .resolve_workspace_path(p.cwd.as_deref(), method)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            runtime.subscribe_workspace_control_bg(&conn.connection_id, &cwd);
            let events = runtime
                .read_workspace_state(&conn.connection_id, &cwd)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            Ok(json!({ "events": events }))
        }

        "cowork/session/model/set" => {
            let p: SessionModelSetParams = parse_params_required(method, req.params.as_ref())?;
            runtime
                .ensure_thread_execution_workspace(&p.thread_id)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            let event = runtime
                .set_session_model(&p.thread_id, p.provider.as_deref(), &p.model)
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            if event.pointer("/config/provider").and_then(Value::as_str) == Some("google")
                && let Some(cwd_str) = event
                    .pointer("/config/workingDirectory")
                    .and_then(Value::as_str)
            {
                runtime.spawn_google_reasoning_probes(
                    std::path::Path::new(cwd_str),
                    vec![p.model.clone()],
                    false,
                );
            }
            Ok(json!({ "event": event }))
        }

        "cowork/session/usageBudget/set" => {
            let p: SessionUsageBudgetSetParams =
                parse_params_required(method, req.params.as_ref())?;
            let event = runtime
                .set_session_usage_budget(&p.thread_id, p.warn_at_usd, p.stop_at_usd)
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            Ok(json!({ "event": event }))
        }

        "cowork/session/config/set" => {
            let p: SessionConfigSetParams = parse_params_required(method, req.params.as_ref())?;
            runtime
                .ensure_thread_execution_workspace(&p.thread_id)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            let event = runtime
                .set_session_config(&p.thread_id, p.config)
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            Ok(json!({ "event": event }))
        }

        "cowork/session/harnessContext/get" => {
            let p: SessionHarnessContextGetParams =
                parse_params_required(method, req.params.as_ref())?;
            let event = runtime
                .get_harness_context(&p.thread_id)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            Ok(json!({ "event": event }))
        }

        "cowork/session/harnessContext/set" => {
            let p: SessionHarnessContextSetParams =
                parse_params_required(method, req.params.as_ref())?;
            let event = runtime
                .set_harness_context(&p.thread_id, p.context)
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            Ok(json!({ "event": event }))
        }

        "cowork/session/defaults/apply" => {
            let p: SessionDefaultsApplyParams = parse_params_optional(method, req.params.as_ref())?;
            let cwd = runtime
                .resolve_workspace_path(p.cwd.as_deref(), method)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            let event = runtime
                .apply_session_defaults(
                    &cwd,
                    p.thread_id.as_deref(),
                    p.provider.as_deref(),
                    p.model.as_deref(),
                    p.enable_mcp,
                    p.config,
                )
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            Ok(json!({ "event": event }))
        }

        "cowork/session/file/upload" => {
            let p: SessionFileUploadParams = parse_params_required(method, req.params.as_ref())?;
            let cwd = runtime
                .resolve_workspace_path(p.cwd.as_deref(), method)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            let event = runtime
                .upload_workspace_file(&cwd, &p.filename, &p.content_base64)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            Ok(json!({ "event": event }))
        }

        "cowork/session/delete" => {
            let p: SessionDeleteParams = parse_params_required(method, req.params.as_ref())?;
            let cwd = runtime
                .resolve_workspace_path(p.cwd.as_deref(), method)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            let event = runtime
                .delete_session_with_condition(
                    &cwd,
                    &p.target_session_id,
                    p.if_archived_at.as_deref(),
                )
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_REQUEST, m))?;
            Ok(json!({ "event": event }))
        }

        "workspace/list" => {
            let _: WorkspaceListParams = parse_params_optional(method, req.params.as_ref())?;
            let (workspaces, active_id) = build_workspace_summaries(
                &runtime.working_directory,
                &runtime.homedir,
                runtime.desktop_service.as_deref(),
            );
            Ok(json!({
                "workspaces": workspaces,
                "activeWorkspaceId": active_id,
            }))
        }

        "workspace/switch" => {
            let p: WorkspaceSwitchParams = parse_params_required(method, req.params.as_ref())?;
            let (workspaces, _) = build_workspace_summaries(
                &runtime.working_directory,
                &runtime.homedir,
                runtime.desktop_service.as_deref(),
            );
            let Some(found) = workspaces.into_iter().find(|w| w.id == p.workspace_id) else {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!("Unknown workspace: {}", p.workspace_id),
                ));
            };
            Ok(json!({
                "workspaceId": found.id,
                "name": found.name,
                "path": found.path,
            }))
        }

        "cowork/workspace/bootstrap" => {
            let p: WorkspaceBootstrapParams = parse_params_optional(method, req.params.as_ref())?;
            let mut cwd = runtime
                .resolve_workspace_path(p.cwd.as_deref(), method)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            if let Some(project_id) = p.project_id.as_deref() {
                let (workspaces, _) = build_workspace_summaries(
                    &runtime.working_directory,
                    &runtime.homedir,
                    runtime.desktop_service.as_deref(),
                );
                let project = workspaces
                    .iter()
                    .find(|workspace| workspace.id == project_id)
                    .ok_or_else(|| {
                        JsonRpcLiteError::new(
                            error_codes::INVALID_PARAMS,
                            format!("Unknown project: {project_id}"),
                        )
                    })?;
                cwd = std::path::PathBuf::from(&project.path);
            }
            runtime.subscribe_workspace_control_bg(&conn.connection_id, &cwd);
            let (threads, _) = runtime.list_workspace_threads(&cwd, None, None);
            let response_project_id = if let Some(project_id) = p.project_id.clone() {
                Some(project_id)
            } else {
                let (workspaces, _) = build_workspace_summaries(
                    &runtime.working_directory,
                    &runtime.homedir,
                    runtime.desktop_service.as_deref(),
                );
                workspaces
                    .iter()
                    .find(|workspace| same_workspace_path(&workspace.path, &cwd.to_string_lossy()))
                    .map(|workspace| workspace.id.clone())
            };
            let sections: Vec<JsonRpcThreadSection> = runtime
                .session_db
                .list_thread_sections(&cwd.to_string_lossy())
                .unwrap_or_default()
                .into_iter()
                .map(|section| JsonRpcThreadSection {
                    id: section.section_id,
                    project_id: response_project_id.clone().unwrap_or_default(),
                    name: section.name,
                    position: section.position.max(0) as u64,
                })
                .collect();
            let state = runtime
                .read_workspace_state(&conn.connection_id, &cwd)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            Ok(json!({
                "threads": threads,
                "state": state,
                "projectId": response_project_id,
                "sections": sections,
            }))
        }

        "command/list" => {
            let p: CommandListParams = parse_params_required(method, req.params.as_ref())?;
            runtime
                .ensure_thread_execution_workspace(&p.thread_id)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            let Some(live_arc) = runtime.load_thread(&p.thread_id) else {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!("Unknown thread: {}", p.thread_id),
                ));
            };
            let cwd = std::path::PathBuf::from(live_arc.lock().cwd.clone());
            let commands = runtime.list_commands(&cwd);
            Ok(json!({ "commands": commands }))
        }

        "command/execute" => {
            let p: CommandExecuteParams = parse_params_required(method, req.params.as_ref())?;
            runtime
                .ensure_thread_execution_workspace(&p.thread_id)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            runtime
                .execute_command_turn(
                    &conn.connection_id,
                    &p.thread_id,
                    &p.name,
                    p.arguments.as_deref(),
                    p.client_message_id.as_deref(),
                )
                .await
        }

        "cowork/creation/preflight" => {
            let p: CreationPreflightParams = parse_params_required(method, req.params.as_ref())?;
            let res = runtime
                .run_creation_preflight(&p)
                .await
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            serde_json::to_value(res).map_err(|e| {
                JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("Serialize error: {e}"))
            })
        }

        "turn/start" => {
            let p: TurnStartParams = parse_params_required(method, req.params.as_ref())?;
            runtime
                .ensure_thread_execution_workspace(&p.thread_id)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            runtime
                .handle_turn_start(&conn.connection_id, conn.tool_retry_lineage(), &p)
                .await
        }

        "turn/steer" => {
            let p: TurnSteerParams = parse_params_required(method, req.params.as_ref())?;
            runtime
                .ensure_thread_execution_workspace(&p.thread_id)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            runtime.ensure_thread_subscription(&conn.connection_id, &p.thread_id)?;
            runtime.handle_turn_steer(&p)
        }

        "turn/interrupt" => {
            let p: TurnInterruptParams = parse_params_required(method, req.params.as_ref())?;
            runtime
                .ensure_thread_execution_workspace(&p.thread_id)
                .map_err(|m| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m))?;
            runtime.ensure_thread_subscription(&conn.connection_id, &p.thread_id)?;
            runtime.handle_turn_interrupt(&p)
        }

        "cowork/provider/catalog/read" => {
            let p: ProviderCatalogReadParams = parse_params_optional(method, req.params.as_ref())?;
            runtime.handle_provider_catalog_read(&p).await
        }

        "cowork/provider/authMethods/read" => {
            let p: ProviderAuthMethodsReadParams =
                parse_params_optional(method, req.params.as_ref())?;
            runtime.handle_provider_auth_methods_read(p.cwd.as_deref())
        }

        "cowork/provider/status/refresh" => {
            let p: ProviderStatusRefreshParams =
                parse_params_optional(method, req.params.as_ref())?;
            runtime.handle_provider_status_refresh(&p).await
        }

        "cowork/provider/capabilities/check" => {
            let p: ProviderCapabilitiesCheckParams =
                parse_params_optional(method, req.params.as_ref())?;
            runtime.handle_provider_capabilities_check(&p).await
        }

        "cowork/provider/codexAppServer/status" => {
            let p: ProviderCodexAppServerStatusParams =
                parse_params_optional(method, req.params.as_ref())?;
            runtime.handle_codex_app_server_status(&p).await
        }

        "cowork/provider/codexAppServer/update" => {
            let p: ProviderCodexAppServerUpdateParams =
                parse_params_optional(method, req.params.as_ref())?;
            runtime.handle_codex_app_server_update(&p).await
        }

        "cowork/provider/runtime/status" => {
            let p: ProviderRuntimeStatusParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_provider_runtime_status(&p).await
        }

        "cowork/provider/runtime/update" => {
            let p: ProviderRuntimeUpdateParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_provider_runtime_update(&p).await
        }

        "cowork/provider/lmstudio/local/status" => {
            let p: ProviderLmStudioLocalStatusParams =
                parse_params_optional(method, req.params.as_ref())?;
            runtime.handle_lmstudio_local_status(&p).await
        }

        "cowork/provider/lmstudio/local/start" => {
            let p: ProviderLmStudioLocalStartParams =
                parse_params_optional(method, req.params.as_ref())?;
            runtime.handle_lmstudio_local_start(&p).await
        }

        "cowork/provider/auth/authorize" => {
            let p: ProviderAuthAuthorizeParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_provider_auth_authorize(&p).await
        }

        "cowork/provider/auth/callback" => {
            let p: ProviderAuthCallbackParams = parse_params_required(method, req.params.as_ref())?;
            runtime.handle_provider_auth_callback(&p).await
        }

        "cowork/provider/auth/logout" => {
            let p: ProviderAuthLogoutParams = parse_params_required(method, req.params.as_ref())?;
            runtime.handle_provider_auth_logout(&p).await
        }

        "cowork/provider/auth/setApiKey" => {
            let p: ProviderAuthSetApiKeyParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_provider_auth_set_api_key(&p).await
        }

        "cowork/provider/auth/setConfig" => {
            let p: ProviderAuthSetConfigParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_provider_auth_set_config(&p).await
        }

        "cowork/provider/auth/copyApiKey" => {
            let p: ProviderAuthCopyApiKeyParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_provider_auth_copy_api_key(&p).await
        }

        "cowork/provider/customModel/add" => {
            let p: ProviderCustomModelAddParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_provider_custom_model_add(&p).await
        }

        "cowork/provider/customModel/delete" => {
            let p: ProviderCustomModelDeleteParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_provider_custom_model_delete(&p).await
        }

        "cowork/provider/model/setEnabled" => {
            let p: ProviderModelSetEnabledParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_provider_model_set_enabled(&p).await
        }

        "cowork/provider/model/resetEnabled" => {
            let p: ProviderModelResetEnabledParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_provider_model_reset_enabled(&p).await
        }

        "cowork/provider/model/setCompaction" => {
            let p: ProviderModelSetCompactionParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_provider_model_set_compaction(&p).await
        }

        "cowork/connectors/openai-native/list" => {
            let p: ConnectorsOpenAiNativeListParams =
                parse_params_optional(method, req.params.as_ref())?;
            runtime
                .handle_connectors_openai_native_list(p.cwd.as_deref(), false)
                .await
        }

        "cowork/connectors/openai-native/refresh" => {
            let p: ConnectorsOpenAiNativeRefreshParams =
                parse_params_optional(method, req.params.as_ref())?;
            runtime
                .handle_connectors_openai_native_list(p.cwd.as_deref(), true)
                .await
        }

        "cowork/connectors/openai-native/setEnabled" => {
            let p: ConnectorsOpenAiNativeSetEnabledParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime
                .handle_connectors_openai_native_set_enabled(&p)
                .await
        }

        "cowork/skills/catalog/read"
        | "cowork/skills/list"
        | "cowork/skills/read"
        | "cowork/skills/enable"
        | "cowork/skills/disable"
        | "cowork/skills/delete"
        | "cowork/skills/installation/read"
        | "cowork/skills/install/preview"
        | "cowork/skills/install"
        | "cowork/skills/installation/enable"
        | "cowork/skills/installation/disable"
        | "cowork/skills/installation/delete"
        | "cowork/skills/installation/update"
        | "cowork/skills/installation/copy"
        | "cowork/skills/installation/checkUpdate" => {
            runtime
                .handle_skills_rpc(&conn.connection_id, method, req.params.as_ref())
                .await
        }

        "cowork/plugins/catalog/read"
        | "cowork/plugins/read"
        | "cowork/plugins/install/preview"
        | "cowork/plugins/install"
        | "cowork/plugins/checkUpdate"
        | "cowork/plugins/update"
        | "cowork/plugins/enable"
        | "cowork/plugins/disable"
        | "cowork/plugins/delete" => {
            runtime
                .handle_plugins_rpc(&conn.connection_id, method, req.params.as_ref())
                .await
        }

        "cowork/marketplaces/read"
        | "cowork/marketplaces/detail"
        | "cowork/marketplaces/add"
        | "cowork/marketplaces/remove" => {
            runtime
                .handle_marketplaces_rpc(&conn.connection_id, method, req.params.as_ref())
                .await
        }

        "cowork/mcp/list"
        | "cowork/mcp/servers/read"
        | "cowork/mcp/server/upsert"
        | "cowork/mcp/server/delete"
        | "cowork/mcp/server/setEnabled"
        | "cowork/mcp/server/validate"
        | "cowork/mcp/server/auth/authorize"
        | "cowork/mcp/server/auth/callback"
        | "cowork/mcp/server/auth/setApiKey" => {
            runtime
                .handle_mcp_rpc(&conn.connection_id, method, req.params.as_ref())
                .await
        }

        "cowork/session/agent/spawn"
        | "cowork/session/agent/list"
        | "cowork/session/agent/input/send"
        | "cowork/session/agent/wait"
        | "cowork/session/agent/inspect"
        | "cowork/session/agent/resume"
        | "cowork/session/agent/close" => {
            runtime
                .handle_session_agent_rpc(&conn.connection_id, method, req.params.as_ref())
                .await
        }

        "cowork/agentProfiles/catalog/read"
        | "cowork/agentProfiles/upsert"
        | "cowork/agentProfiles/delete"
        | "cowork/agentProfiles/copy"
        | "cowork/agentProfiles/workspaceAvailability/set" => {
            runtime.handle_agent_profiles_rpc(&conn.connection_id, method, req.params.as_ref())
        }

        "cowork/runtime/libreoffice/check" => {
            let p: RuntimeLibreOfficeCheckParams =
                parse_params_optional(method, req.params.as_ref())?;
            if let Some(cwd) = &p.cwd
                && cwd.trim().is_empty()
            {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!("{method}: cwd must be non-empty when provided"),
                ));
            }
            let res = runtime
                .handle_runtime_libreoffice_check(p.smoke.unwrap_or(false))
                .await;
            serde_json::to_value(res).map_err(|e| {
                JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
            })
        }

        "cowork/memory/list" => {
            let p: MemoryListParams = parse_params_optional(method, req.params.as_ref())?;
            runtime.handle_memory_list(&p)
        }

        "cowork/memory/upsert" => {
            let p: MemoryUpsertParams = parse_params_required(method, req.params.as_ref())?;
            runtime.handle_memory_upsert(&p)
        }

        "cowork/memory/delete" => {
            let p: MemoryDeleteParams = parse_params_required(method, req.params.as_ref())?;
            runtime.handle_memory_delete(&p)
        }

        "cowork/memory/advanced/list" => {
            if req
                .params
                .as_ref()
                .and_then(Value::as_object)
                .is_some_and(|m| m.contains_key("folder"))
            {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!(
                        "{method}: folder is not accepted; use cowork/memory/advanced/folder/* for explicit folder access"
                    ),
                ));
            }
            let p: MemoryAdvancedListParams = parse_params_optional(method, req.params.as_ref())?;
            runtime.handle_memory_advanced_list(&p)
        }

        "cowork/memory/advanced/upsert" => {
            if req
                .params
                .as_ref()
                .and_then(Value::as_object)
                .is_some_and(|m| m.contains_key("folder"))
            {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!(
                        "{method}: folder is not accepted; use cowork/memory/advanced/folder/* for explicit folder access"
                    ),
                ));
            }
            let p: MemoryAdvancedUpsertParams = parse_params_required(method, req.params.as_ref())?;
            runtime.handle_memory_advanced_upsert(&p)
        }

        "cowork/memory/advanced/delete" => {
            if req
                .params
                .as_ref()
                .and_then(Value::as_object)
                .is_some_and(|m| m.contains_key("folder"))
            {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!(
                        "{method}: folder is not accepted; use cowork/memory/advanced/folder/* for explicit folder access"
                    ),
                ));
            }
            let p: MemoryAdvancedDeleteParams = parse_params_required(method, req.params.as_ref())?;
            runtime.handle_memory_advanced_delete(&p)
        }

        "cowork/memory/advanced/generate" => {
            if req
                .params
                .as_ref()
                .and_then(Value::as_object)
                .is_some_and(|m| m.contains_key("folder"))
            {
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!(
                        "{method}: folder is not accepted; use cowork/memory/advanced/folder/* for explicit folder access"
                    ),
                ));
            }
            let p: MemoryAdvancedGenerateParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_memory_advanced_generate(&p).await
        }

        "cowork/memory/advanced/folder/list" => {
            let p: MemoryAdvancedFolderListParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_memory_advanced_folder_list(&p)
        }

        "cowork/memory/advanced/folder/upsert" => {
            let p: MemoryAdvancedFolderUpsertParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_memory_advanced_folder_upsert(&p)
        }

        "cowork/memory/advanced/folder/delete" => {
            let p: MemoryAdvancedFolderDeleteParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_memory_advanced_folder_delete(&p)
        }

        "cowork/memory/advanced/folder/generate" => {
            let p: MemoryAdvancedFolderGenerateParams =
                parse_params_required(method, req.params.as_ref())?;
            runtime.handle_memory_advanced_folder_generate(&p).await
        }

        "cowork/runtime/diagnostics/read" => {
            let _p: RuntimeDiagnosticsReadParams =
                parse_params_optional(method, req.params.as_ref())?;
            let res = runtime.handle_runtime_diagnostics_read();
            serde_json::to_value(res).map_err(|e| {
                JsonRpcLiteError::new(error_codes::INTERNAL_ERROR, format!("{method}: {e}"))
            })
        }

        "cowork/workspace/document/open"
        | "cowork/workspace/document/revision"
        | "cowork/workspace/document/save"
        | "cowork/workspace/document/saveAs"
        | "cowork/workspace/document/close"
        | "cowork/workspace/spreadsheet/workbook"
        | "cowork/workspace/spreadsheet/version"
        | "cowork/workspace/spreadsheet/patch"
        | "cowork/workspace/office/open"
        | "cowork/workspace/office/save"
        | "cowork/workspace/presentation/preview" => {
            runtime
                .handle_office_workspace_rpc(conn, method, req.params.as_ref())
                .await
        }

        "cowork/backups/workspace/read"
        | "cowork/backups/workspace/delta/read"
        | "cowork/backups/workspace/checkpoint"
        | "cowork/backups/workspace/restore"
        | "cowork/backups/workspace/deleteCheckpoint"
        | "cowork/backups/workspace/deleteEntry" => {
            runtime
                .handle_workspace_backups_rpc(&conn.connection_id, method, req.params.as_ref())
                .await
        }

        "cowork/import/list" | "cowork/import/plugin" | "cowork/import/skill" => {
            runtime
                .handle_external_extension_import_rpc(
                    &conn.connection_id,
                    method,
                    req.params.as_ref(),
                )
                .await
        }

        "cowork/conversationImport/sources/list"
        | "cowork/conversationImport/preview"
        | "cowork/conversationImport/workspaceMappings/validate"
        | "cowork/conversationImport/import" => {
            runtime
                .handle_conversation_import_rpc(method, req.params.as_ref())
                .await
        }

        "cowork/skills/improvement/status"
        | "cowork/skills/improvement/run"
        | "cowork/skills/improvement/restore" => {
            runtime
                .handle_skill_improvement_rpc(&conn.connection_id, method, req.params.as_ref())
                .await
        }

        m if m.starts_with("task/") => {
            runtime
                .handle_task_rpc(conn, method, req.params.as_ref())
                .await
        }

        _ => Err(JsonRpcLiteError::new(
            error_codes::METHOD_NOT_FOUND,
            format!("Unknown method: {method}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_request_guard_enforces_max_in_flight_and_releases_on_drop() {
        let counter = Arc::new(AtomicUsize::new(0));
        let g1 = PendingRequestGuard::try_acquire(&counter, 2).expect("slot 1");
        let g2 = PendingRequestGuard::try_acquire(&counter, 2).expect("slot 2");
        assert!(PendingRequestGuard::try_acquire(&counter, 2).is_none());
        drop(g1);
        let g3 = PendingRequestGuard::try_acquire(&counter, 2).expect("slot after release");
        drop(g2);
        drop(g3);
        assert_eq!(counter.load(Ordering::Acquire), 0);
    }
}
