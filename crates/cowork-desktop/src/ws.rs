//! Reconnecting JSON-RPC 2.0-lite WebSocket client manager per workspace.
//!
//! Ported from `src/client/jsonRpcSocket.ts` and
//! `apps/desktop/src/app/store.helpers/jsonRpcSocket.ts`, reusing `cowork-protocol`.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cowork_protocol::{
    ClientCapabilities, ClientInfo, InitializeParams, InitializeResult, JsonRpcLiteClientResponse,
    JsonRpcLiteId, JsonRpcLiteNotification, JsonRpcLiteOutbound, JsonRpcLiteRequest,
    JsonRpcLiteResponse, WEBSOCKET_SUBPROTOCOL, error_codes,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, sleep_until, timeout};
use tokio_tungstenite::connect_async_with_config;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::actions::{CoalescedDeltaChunk, StoreEvent};

pub const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
pub const MAX_RECONNECT_ATTEMPTS: u32 = 10;
pub const BASE_RECONNECT_DELAY_MS: u64 = 500;
pub const MAX_RECONNECT_DELAY_MS: u64 = 30_000;
pub const MAX_QUEUED_REQUESTS: usize = 128;
/// Largest frame and message accepted from a workspace server. A presentation preview or a
/// 16 MiB artifact arrives base64-encoded in one message (about 21.4 MiB plus its JSON), which
/// is over tungstenite's default 16 MiB frame limit, so that reply used to drop the connection.
/// 40 MiB matches the limit `cowork-server` sets on its own side (`MAX_WS_FRAME_BYTES`) and
/// still bounds what one message can make the app allocate.
pub const MAX_INBOUND_MESSAGE_BYTES: usize = 40 * 1024 * 1024;
const STREAM_DELTA_COALESCE_WINDOW: Duration = Duration::from_millis(8);

/// Required WebSocket subprotocol string for `cowork-server`.
pub const SUBPROTOCOL: &str = WEBSOCKET_SUBPROTOCOL;

/// Connection lifecycle state for a workspace's JSON-RPC WebSocket.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WsConnectionState {
    #[default]
    Disconnected,
    Connecting,
    Handshaking,
    Connected,
    Reconnecting {
        attempt: u32,
        max_attempts: u32,
        delay_ms: u64,
        reason: String,
    },
    Exhausted {
        reason: String,
    },
    Failed {
        reason: String,
    },
}

impl WsConnectionState {
    pub fn is_connected(&self) -> bool {
        matches!(self, WsConnectionState::Connected)
    }

    pub fn is_connecting_or_reconnecting(&self) -> bool {
        matches!(
            self,
            WsConnectionState::Connecting
                | WsConnectionState::Handshaking
                | WsConnectionState::Reconnecting { .. }
        )
    }
}

/// JSON-RPC error returned by a workspace server or transport failure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WsRpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl WsRpcError {
    /// Desktop transport failure. The server reserves -32001 for overload.
    pub(crate) const DISCONNECTED: i64 = -32099;
}

impl std::fmt::Display for WsRpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JSON-RPC error {}: {}", self.code, self.message)
    }
}

impl std::error::Error for WsRpcError {}

/// Commands sent from the store/UI thread to the background WebSocket manager.
#[derive(Clone, Debug, PartialEq)]
pub enum WsCommand {
    ConnectWorkspace {
        workspace_id: String,
        ws_url: String,
        browser_access_token: Option<String>,
    },
    /// A server start was requested: hold retryable requests for this workspace until
    /// `ConnectWorkspace` (it is listening) or `DisconnectWorkspace` (it did not start).
    AwaitWorkspace {
        workspace_id: String,
    },
    DisconnectWorkspace {
        workspace_id: String,
    },
    SendRequest {
        workspace_id: String,
        request_id: u64,
        method: String,
        params: Value,
        timeout_ms: Option<u64>,
        retry_on_disconnect: bool,
    },
    SendNotification {
        workspace_id: String,
        method: String,
        params: Value,
    },
    SendServerResponse {
        workspace_id: String,
        id: JsonRpcLiteId,
        result: Value,
    },
    Shutdown,
}

/// Metadata kept by `AppState` for correlating in-flight JSON-RPC responses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRpcMeta {
    pub workspace_id: String,
    pub method: String,
}

/// Builds the standard `initialize` payload for a Cowork desktop client.
pub fn desktop_initialize_params(opt_out_notification_methods: Vec<String>) -> InitializeParams {
    build_initialize_params(opt_out_notification_methods, true)
}

fn build_initialize_params(
    opt_out_notification_methods: Vec<String>,
    include_tool_retry_lineage: bool,
) -> InitializeParams {
    InitializeParams {
        client_info: ClientInfo {
            name: "cowork-desktop".to_string(),
            title: Some("Cowork Desktop".to_string()),
            version: Some(crate::native::resolve_desktop_app_version().to_string()),
        },
        capabilities: Some(ClientCapabilities {
            experimental_api: Some(true),
            tool_retry_lineage: include_tool_retry_lineage.then_some(true),
            opt_out_notification_methods: Some(opt_out_notification_methods),
        }),
    }
}

/// Computes bounded exponential backoff with deterministic per-attempt jitter.
pub fn reconnect_delay_ms(attempt: u32) -> u64 {
    let shift = attempt.saturating_sub(1).min(16);
    let base = BASE_RECONNECT_DELAY_MS
        .saturating_mul(1u64 << shift)
        .min(MAX_RECONNECT_DELAY_MS);
    let jitter = u64::from((attempt.saturating_mul(73)) % 150);
    base.saturating_add(jitter).min(MAX_RECONNECT_DELAY_MS)
}

/// Spawns the background Tokio WebSocket manager thread and returns its command sender.
pub fn spawn_ws_manager(
    event_tx: mpsc::UnboundedSender<StoreEvent>,
    waker: Option<rune::Waker>,
) -> mpsc::UnboundedSender<WsCommand> {
    spawn_ws_manager_with_wake_gate(event_tx, waker, None)
}

/// Spawns the background Tokio WebSocket manager thread with an optional shared wake-coalescing
/// gate (`wake_pending` is cleared on the UI thread before draining `event_rx`).
pub(crate) fn spawn_ws_manager_with_wake_gate(
    event_tx: mpsc::UnboundedSender<StoreEvent>,
    waker: Option<rune::Waker>,
    wake_pending: Option<Arc<AtomicBool>>,
) -> mpsc::UnboundedSender<WsCommand> {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let wake = EventWake {
        waker,
        pending: wake_pending,
    };
    std::thread::Builder::new()
        .name("cowork-ws-manager".to_string())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .worker_threads(2)
                .build()
            {
                Ok(rt) => rt,
                Err(_) => return,
            };
            rt.block_on(ws_manager_loop(cmd_rx, event_tx, wake));
        })
        .ok();
    cmd_tx
}

#[derive(Clone, Default)]
struct EventWake {
    waker: Option<rune::Waker>,
    pending: Option<Arc<AtomicBool>>,
}

impl EventWake {
    fn notify(&self) {
        if let Some(ref w) = self.waker
            && self
                .pending
                .as_ref()
                .is_none_or(|flag| !flag.swap(true, Ordering::AcqRel))
        {
            w();
        }
    }
}

#[derive(Clone, Debug)]
struct QueuedRequest {
    request_id: u64,
    method: String,
    params: Value,
    timeout_ms: Option<u64>,
    retry_on_disconnect: bool,
}

#[derive(Clone, Debug)]
struct InFlightRequest {
    request_id: u64,
    method: String,
    params: Value,
    timeout_ms: Option<u64>,
    retry_on_disconnect: bool,
    deadline: Instant,
}

#[derive(Serialize)]
struct JsonRpcLiteRequestRef<'a> {
    id: &'a JsonRpcLiteId,
    method: &'a str,
    params: &'a Value,
}

struct PendingStreamDelta {
    method: String,
    thread_id: String,
    item_id: String,
    params: Value,
    /// Populated lazily once a second delta coalesces into this pending entry,
    /// starting with the first frame's `(seq, delta)` followed by every subsequent frame.
    chunks: Vec<CoalescedDeltaChunk>,
    flush_at: Instant,
}

enum WorkspaceActorMsg {
    SendRequest(QueuedRequest),
    SendNotification {
        method: String,
        params: Value,
    },
    SendServerResponse {
        id: JsonRpcLiteId,
        result: Value,
    },
    /// Another connection replaces this one (the server restarted). Retryable requests that
    /// are still unanswered move there instead of failing.
    HandOff(mpsc::UnboundedSender<WorkspaceActorMsg>),
    Disconnect,
}

/// Moves this connection's unanswered retryable requests to its replacement.
fn hand_off_requests(
    next: &mpsc::UnboundedSender<WorkspaceActorMsg>,
    pending: &mut HashMap<String, InFlightRequest>,
    queued: &mut VecDeque<QueuedRequest>,
) {
    let mut moved: Vec<QueuedRequest> = queued.drain(..).collect();
    pending.retain(|_, req| {
        if !req.retry_on_disconnect {
            return true;
        }
        moved.push(QueuedRequest {
            request_id: req.request_id,
            method: std::mem::take(&mut req.method),
            params: std::mem::take(&mut req.params),
            timeout_ms: req.timeout_ms,
            retry_on_disconnect: true,
        });
        false
    });
    moved.sort_by_key(|req| req.request_id);
    for req in moved {
        let _ = next.send(WorkspaceActorMsg::SendRequest(req));
    }
}

/// Queues a request in the order it was made: requests handed off from a replaced connection
/// can arrive after newer ones.
fn queue_in_order(queued: &mut VecDeque<QueuedRequest>, req: QueuedRequest) {
    let at = queued.partition_point(|other| other.request_id < req.request_id);
    queued.insert(at, req);
}

fn emit_event(event_tx: &mpsc::UnboundedSender<StoreEvent>, wake: &EventWake, event: StoreEvent) {
    let _ = event_tx.send(event);
    wake.notify();
}

fn flush_pending_delta(
    pending_delta: &mut Option<PendingStreamDelta>,
    event_tx: &mpsc::UnboundedSender<StoreEvent>,
    wake: &EventWake,
    workspace_id: &str,
) {
    if let Some(delta) = pending_delta.take() {
        let event = if delta.chunks.is_empty() {
            StoreEvent::WsNotification {
                workspace_id: workspace_id.to_string(),
                method: delta.method,
                params: delta.params,
            }
        } else {
            StoreEvent::WsDeltaBatch {
                workspace_id: workspace_id.to_string(),
                method: delta.method,
                params: delta.params,
                chunks: delta.chunks,
            }
        };
        emit_event(event_tx, wake, event);
    }
}

async fn ws_manager_loop(
    mut cmd_rx: mpsc::UnboundedReceiver<WsCommand>,
    event_tx: mpsc::UnboundedSender<StoreEvent>,
    wake: EventWake,
) {
    let mut actors: HashMap<String, mpsc::UnboundedSender<WorkspaceActorMsg>> = HashMap::new();
    // Retryable requests made while a workspace's server is starting, before it has a
    // connection to queue them on. An entry exists only between a start request and its outcome.
    let mut awaiting: HashMap<String, VecDeque<QueuedRequest>> = HashMap::new();
    let mut next_epoch: u64 = 1;

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            WsCommand::ConnectWorkspace {
                workspace_id,
                ws_url,
                browser_access_token,
            } => {
                let epoch = next_epoch;
                next_epoch = next_epoch.saturating_add(1);
                let (actor_tx, actor_rx) = mpsc::unbounded_channel();
                for req in awaiting.remove(&workspace_id).unwrap_or_default() {
                    let _ = actor_tx.send(WorkspaceActorMsg::SendRequest(req));
                }
                if let Some(prev) = actors.remove(&workspace_id) {
                    let _ = prev.send(WorkspaceActorMsg::HandOff(actor_tx.clone()));
                }
                actors.insert(workspace_id.clone(), actor_tx);
                let tx = event_tx.clone();
                let wk = wake.clone();
                tokio::spawn(workspace_connection_actor(
                    workspace_id,
                    epoch,
                    ws_url,
                    browser_access_token,
                    actor_rx,
                    tx,
                    wk,
                ));
            }
            WsCommand::AwaitWorkspace { workspace_id } => {
                let live = actors
                    .get(&workspace_id)
                    .is_some_and(|actor| !actor.is_closed());
                if !live {
                    awaiting.entry(workspace_id).or_default();
                }
            }
            WsCommand::DisconnectWorkspace { workspace_id } => {
                if let Some(mut held) = awaiting.remove(&workspace_id) {
                    drain_queued_errors(
                        &mut held,
                        &event_tx,
                        &wake,
                        &workspace_id,
                        "The workspace server did not start",
                    );
                }
                if let Some(prev) = actors.remove(&workspace_id) {
                    let _ = prev.send(WorkspaceActorMsg::Disconnect);
                } else {
                    let epoch = next_epoch;
                    next_epoch = next_epoch.saturating_add(1);
                    emit_event(
                        &event_tx,
                        &wake,
                        StoreEvent::WsStateChanged {
                            workspace_id,
                            epoch,
                            state: WsConnectionState::Disconnected,
                        },
                    );
                }
            }
            WsCommand::SendRequest {
                workspace_id,
                request_id,
                method,
                params,
                timeout_ms,
                retry_on_disconnect,
            } => {
                let req = QueuedRequest {
                    request_id,
                    method: method.clone(),
                    params,
                    timeout_ms,
                    retry_on_disconnect,
                };
                let unsent = match actors.get(&workspace_id) {
                    Some(tx) => tx
                        .send(WorkspaceActorMsg::SendRequest(req))
                        .err()
                        .map(|unsent| unsent.0),
                    None => Some(WorkspaceActorMsg::SendRequest(req)),
                };
                let Some(WorkspaceActorMsg::SendRequest(req)) = unsent else {
                    continue;
                };
                match awaiting.get_mut(&workspace_id) {
                    Some(held) if retry_on_disconnect && held.len() < MAX_QUEUED_REQUESTS => {
                        held.push_back(req);
                    }
                    _ => {
                        fail_disconnected_request(
                            &event_tx,
                            &wake,
                            &workspace_id,
                            request_id,
                            method,
                        );
                    }
                }
            }
            WsCommand::SendNotification {
                workspace_id,
                method,
                params,
            } => {
                if let Some(tx) = actors.get(&workspace_id) {
                    let _ = tx.send(WorkspaceActorMsg::SendNotification { method, params });
                }
            }
            WsCommand::SendServerResponse {
                workspace_id,
                id,
                result,
            } => {
                let send_err = match actors.get(&workspace_id) {
                    Some(tx) => tx
                        .send(WorkspaceActorMsg::SendServerResponse {
                            id: id.clone(),
                            result,
                        })
                        .is_err(),
                    None => true,
                };
                if send_err {
                    emit_event(
                        &event_tx,
                        &wake,
                        StoreEvent::WsServerResponseResult {
                            workspace_id,
                            request_id: id,
                            ok: false,
                            error: Some(
                                "The response could not be sent. Reconnect and retry.".to_string(),
                            ),
                        },
                    );
                }
            }
            WsCommand::Shutdown => {
                for (_, tx) in actors.drain() {
                    let _ = tx.send(WorkspaceActorMsg::Disconnect);
                }
                break;
            }
        }
    }
}

fn fail_disconnected_request(
    event_tx: &mpsc::UnboundedSender<StoreEvent>,
    wake: &EventWake,
    workspace_id: &str,
    request_id: u64,
    method: String,
) {
    emit_event(
        event_tx,
        wake,
        StoreEvent::WsResponse {
            workspace_id: workspace_id.to_string(),
            request_id,
            method,
            result: Err(WsRpcError {
                code: WsRpcError::DISCONNECTED,
                message: "WebSocket not connected".to_string(),
                data: None,
            }),
        },
    );
}

fn build_ws_request(
    ws_url: &str,
    browser_access_token: Option<&str>,
) -> Result<tokio_tungstenite::tungstenite::http::Request<()>, String> {
    let trimmed = ws_url.trim();
    let mut req = trimmed
        .into_client_request()
        .map_err(|err| format!("Invalid WebSocket URL: {err}"))?;
    let proto_hdr = HeaderValue::from_static(SUBPROTOCOL);
    req.headers_mut()
        .insert("Sec-WebSocket-Protocol", proto_hdr);
    if let Some(token) = browser_access_token
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        if let Ok(hdr) = HeaderValue::from_str(token) {
            req.headers_mut().insert("X-Cowork-Browser-Token", hdr);
        }
        if let Ok(bearer) = HeaderValue::from_str(&format!("Bearer {token}")) {
            req.headers_mut().insert("Authorization", bearer);
        }
    }
    Ok(req)
}

fn id_key(id: &JsonRpcLiteId) -> String {
    match id {
        JsonRpcLiteId::Number(n) => format!("n:{n}"),
        JsonRpcLiteId::String(s) => format!("s:{s}"),
    }
}

async fn workspace_connection_actor(
    workspace_id: String,
    epoch: u64,
    ws_url: String,
    browser_access_token: Option<String>,
    mut msg_rx: mpsc::UnboundedReceiver<WorkspaceActorMsg>,
    event_tx: mpsc::UnboundedSender<StoreEvent>,
    waker: EventWake,
) {
    let mut reconnect_attempt: u32 = 0;
    let mut queued: VecDeque<QueuedRequest> = VecDeque::new();
    let mut stopped_intentionally = false;

    loop {
        if stopped_intentionally {
            break;
        }

        let request = match build_ws_request(&ws_url, browser_access_token.as_deref()) {
            Ok(req) => req,
            Err(reason) => {
                emit_event(
                    &event_tx,
                    &waker,
                    StoreEvent::WsStateChanged {
                        workspace_id: workspace_id.clone(),
                        epoch,
                        state: WsConnectionState::Failed { reason },
                    },
                );
                drain_queued_errors(&mut queued, &event_tx, &waker, &workspace_id, "Invalid URL");
                break;
            }
        };

        emit_event(
            &event_tx,
            &waker,
            StoreEvent::WsStateChanged {
                workspace_id: workspace_id.clone(),
                epoch,
                state: WsConnectionState::Connecting,
            },
        );

        let ws_config = WebSocketConfig::default()
            .max_frame_size(Some(MAX_INBOUND_MESSAGE_BYTES))
            .max_message_size(Some(MAX_INBOUND_MESSAGE_BYTES));
        let connect_fut = timeout(
            OPEN_TIMEOUT,
            connect_async_with_config(request, Some(ws_config), false),
        );
        tokio::pin!(connect_fut);
        let connect_res = loop {
            tokio::select! {
                biased;
                msg = msg_rx.recv() => {
                    match msg {
                        Some(WorkspaceActorMsg::Disconnect) | None => {
                            stopped_intentionally = true;
                            break None;
                        }
                        Some(WorkspaceActorMsg::HandOff(next)) => {
                            hand_off_requests(&next, &mut HashMap::new(), &mut queued);
                            stopped_intentionally = true;
                            break None;
                        }
                        Some(other) => {
                            handle_offline_msg(other, &mut queued, &event_tx, &waker, &workspace_id);
                        }
                    }
                }
                res = &mut connect_fut => break Some(res),
            }
        };
        let Some(connect_res) = connect_res else {
            break;
        };

        let mut ws_stream = match connect_res {
            Ok(Ok((stream, _resp))) => stream,
            Ok(Err(err)) => {
                let reason = format!("WebSocket connection failed: {err}");
                match wait_for_reconnect(
                    &mut reconnect_attempt,
                    reason,
                    &mut queued,
                    &mut msg_rx,
                    &event_tx,
                    &waker,
                    &workspace_id,
                    epoch,
                )
                .await
                {
                    ReconnectWaitOutcome::Retry => continue,
                    ReconnectWaitOutcome::Exhausted => break,
                    ReconnectWaitOutcome::DisconnectedByClient => {
                        stopped_intentionally = true;
                        break;
                    }
                }
            }
            Err(_) => {
                let reason = "WebSocket open timed out".to_string();
                match wait_for_reconnect(
                    &mut reconnect_attempt,
                    reason,
                    &mut queued,
                    &mut msg_rx,
                    &event_tx,
                    &waker,
                    &workspace_id,
                    epoch,
                )
                .await
                {
                    ReconnectWaitOutcome::Retry => continue,
                    ReconnectWaitOutcome::Exhausted => break,
                    ReconnectWaitOutcome::DisconnectedByClient => {
                        stopped_intentionally = true;
                        break;
                    }
                }
            }
        };

        emit_event(
            &event_tx,
            &waker,
            StoreEvent::WsStateChanged {
                workspace_id: workspace_id.clone(),
                epoch,
                state: WsConnectionState::Handshaking,
            },
        );

        let init_outcome = perform_handshake(
            &mut ws_stream,
            &mut msg_rx,
            &mut queued,
            &event_tx,
            &waker,
            &workspace_id,
        )
        .await;

        let init_result = match init_outcome {
            HandshakeOutcome::Ready(res) => res,
            HandshakeOutcome::DisconnectedByClient => {
                let _ = timeout(CLOSE_TIMEOUT, ws_stream.close(None)).await;
                stopped_intentionally = true;
                break;
            }
            HandshakeOutcome::Failed(reason) => {
                let _ = timeout(CLOSE_TIMEOUT, ws_stream.close(None)).await;
                match wait_for_reconnect(
                    &mut reconnect_attempt,
                    reason,
                    &mut queued,
                    &mut msg_rx,
                    &event_tx,
                    &waker,
                    &workspace_id,
                    epoch,
                )
                .await
                {
                    ReconnectWaitOutcome::Retry => continue,
                    ReconnectWaitOutcome::Exhausted => break,
                    ReconnectWaitOutcome::DisconnectedByClient => {
                        stopped_intentionally = true;
                        break;
                    }
                }
            }
        };

        reconnect_attempt = 0;
        emit_event(
            &event_tx,
            &waker,
            StoreEvent::WsStateChanged {
                workspace_id: workspace_id.clone(),
                epoch,
                state: WsConnectionState::Connected,
            },
        );
        emit_event(
            &event_tx,
            &waker,
            StoreEvent::WsInitialized {
                workspace_id: workspace_id.clone(),
                epoch,
                result: Box::new(init_result),
            },
        );

        let disconnect_reason = run_connected_session(
            ws_stream,
            &mut msg_rx,
            &mut queued,
            &event_tx,
            &waker,
            &workspace_id,
        )
        .await;

        match disconnect_reason {
            SessionEnd::DisconnectedByClient => {
                stopped_intentionally = true;
                break;
            }
            SessionEnd::TransportLost(reason) => {
                match wait_for_reconnect(
                    &mut reconnect_attempt,
                    reason,
                    &mut queued,
                    &mut msg_rx,
                    &event_tx,
                    &waker,
                    &workspace_id,
                    epoch,
                )
                .await
                {
                    ReconnectWaitOutcome::Retry => continue,
                    ReconnectWaitOutcome::Exhausted => break,
                    ReconnectWaitOutcome::DisconnectedByClient => {
                        stopped_intentionally = true;
                        break;
                    }
                }
            }
        }
    }

    drain_queued_errors(
        &mut queued,
        &event_tx,
        &waker,
        &workspace_id,
        "WebSocket disconnected",
    );
    if stopped_intentionally {
        emit_event(
            &event_tx,
            &waker,
            StoreEvent::WsStateChanged {
                workspace_id,
                epoch,
                state: WsConnectionState::Disconnected,
            },
        );
    }
}

enum HandshakeOutcome {
    Ready(InitializeResult),
    DisconnectedByClient,
    Failed(String),
}

async fn perform_handshake<S>(
    ws_stream: &mut S,
    msg_rx: &mut mpsc::UnboundedReceiver<WorkspaceActorMsg>,
    queued: &mut VecDeque<QueuedRequest>,
    event_tx: &mpsc::UnboundedSender<StoreEvent>,
    waker: &EventWake,
    workspace_id: &str,
) -> HandshakeOutcome
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    for (attempt_idx, include_lineage) in [true, false].into_iter().enumerate() {
        let init_id = JsonRpcLiteId::String(format!("__init_{}", attempt_idx + 1));
        let params = build_initialize_params(Vec::new(), include_lineage);
        let req = JsonRpcLiteRequest {
            id: init_id.clone(),
            method: "initialize".to_string(),
            params: serde_json::to_value(params).ok(),
        };
        let payload = match serde_json::to_string(&req) {
            Ok(s) => s,
            Err(err) => {
                return HandshakeOutcome::Failed(format!("Serialize initialize error: {err}"));
            }
        };
        if let Err(err) = ws_stream.send(Message::text(payload)).await {
            return HandshakeOutcome::Failed(format!("Send initialize failed: {err}"));
        }

        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        let retry_without_lineage = loop {
            tokio::select! {
                biased;
                msg = msg_rx.recv() => {
                    match msg {
                        Some(WorkspaceActorMsg::Disconnect) | None => {
                            return HandshakeOutcome::DisconnectedByClient;
                        }
                        Some(WorkspaceActorMsg::HandOff(next)) => {
                            hand_off_requests(&next, &mut HashMap::new(), queued);
                            return HandshakeOutcome::DisconnectedByClient;
                        }
                        Some(other) => {
                            handle_offline_msg(other, queued, event_tx, waker, workspace_id);
                        }
                    }
                }
                _ = sleep_until(deadline) => {
                    return HandshakeOutcome::Failed("WebSocket handshake timed out".to_string());
                }
                frame = ws_stream.next() => {
                    match frame {
                        Some(Ok(Message::Text(text))) => {
                            match serde_json::from_str::<JsonRpcLiteOutbound>(&text) {
                                Ok(JsonRpcLiteOutbound::Response(JsonRpcLiteResponse::Success { id, result }))
                                    if id == init_id =>
                                {
                                    let parsed: InitializeResult = match serde_json::from_value(result) {
                                        Ok(v) => v,
                                        Err(err) => {
                                            return HandshakeOutcome::Failed(format!(
                                                "Invalid initialize result: {err}"
                                            ));
                                        }
                                    };
                                    let initialized = JsonRpcLiteNotification {
                                        method: "initialized".to_string(),
                                        params: Some(json!({})),
                                    };
                                    if let Ok(txt) = serde_json::to_string(&initialized) {
                                        let _ = ws_stream.send(Message::text(txt)).await;
                                    }
                                    return HandshakeOutcome::Ready(parsed);
                                }
                                Ok(JsonRpcLiteOutbound::Response(JsonRpcLiteResponse::Error { id, error }))
                                    if id.as_ref() == Some(&init_id) =>
                                {
                                    if include_lineage && error.code == error_codes::INVALID_PARAMS {
                                        break true;
                                    }
                                    return HandshakeOutcome::Failed(format!(
                                        "Handshake rejected ({}): {}",
                                        error.code, error.message
                                    ));
                                }
                                Ok(JsonRpcLiteOutbound::Notification(notif)) => {
                                    emit_event(
                                        event_tx,
                                        waker,
                                        StoreEvent::WsNotification {
                                            workspace_id: workspace_id.to_string(),
                                            method: notif.method,
                                            params: notif.params.unwrap_or(Value::Null),
                                        },
                                    );
                                }
                                Ok(JsonRpcLiteOutbound::ServerRequest(srv_req)) => {
                                    emit_event(
                                        event_tx,
                                        waker,
                                        StoreEvent::WsServerRequest {
                                            workspace_id: workspace_id.to_string(),
                                            id: srv_req.id,
                                            method: srv_req.method,
                                            params: srv_req.params.unwrap_or(Value::Null),
                                        },
                                    );
                                }
                                Ok(JsonRpcLiteOutbound::Response(_)) => {}
                                Err(err) => {
                                    emit_event(
                                        event_tx,
                                        waker,
                                        StoreEvent::WsInvalidMessage {
                                            workspace_id: workspace_id.to_string(),
                                            message: format!("Invalid handshake JSON-RPC frame: {err}"),
                                        },
                                    );
                                }
                            }
                        }
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                        Some(Ok(Message::Close(_))) | None => {
                            return HandshakeOutcome::Failed("WebSocket closed during handshake".to_string());
                        }
                        Some(Err(err)) => {
                            return HandshakeOutcome::Failed(format!("WebSocket error during handshake: {err}"));
                        }
                        Some(Ok(_)) => {}
                    }
                }
            }
        };

        if !retry_without_lineage {
            break;
        }
    }

    HandshakeOutcome::Failed("WebSocket handshake failed".to_string())
}

enum SessionEnd {
    DisconnectedByClient,
    TransportLost(String),
}

async fn run_connected_session<S>(
    mut ws_stream: S,
    msg_rx: &mut mpsc::UnboundedReceiver<WorkspaceActorMsg>,
    queued: &mut VecDeque<QueuedRequest>,
    event_tx: &mpsc::UnboundedSender<StoreEvent>,
    waker: &EventWake,
    workspace_id: &str,
) -> SessionEnd
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    let mut pending: HashMap<String, InFlightRequest> = HashMap::new();
    let mut pending_delta: Option<PendingStreamDelta> = None;

    while let Some(req) = queued.pop_front() {
        if let Err((req, err)) = send_request_wire(&mut ws_stream, &mut pending, req).await {
            if req.retry_on_disconnect {
                queued.push_front(req);
            } else {
                fail_disconnected_request(
                    event_tx,
                    waker,
                    workspace_id,
                    req.request_id,
                    req.method,
                );
            }
            requeue_or_fail_pending(
                &mut pending,
                queued,
                event_tx,
                waker,
                workspace_id,
                "WebSocket write failed",
            );
            return SessionEnd::TransportLost(err);
        }
    }

    let reason = loop {
        let next_deadline = pending.values().map(|r| r.deadline).min();
        let delta_flush_deadline = pending_delta.as_ref().map(|d| d.flush_at);

        tokio::select! {
            biased;
            msg = msg_rx.recv() => {
                match msg {
                    msg @ (Some(WorkspaceActorMsg::Disconnect | WorkspaceActorMsg::HandOff(_)) | None) => {
                        flush_pending_delta(&mut pending_delta, event_tx, waker, workspace_id);
                        if let Some(WorkspaceActorMsg::HandOff(next)) = msg {
                            hand_off_requests(&next, &mut pending, queued);
                        }
                        let _ = timeout(CLOSE_TIMEOUT, ws_stream.close()).await;
                        requeue_or_fail_pending(
                            &mut pending,
                            queued,
                            event_tx,
                            waker,
                            workspace_id,
                            "WebSocket disconnected",
                        );
                        return SessionEnd::DisconnectedByClient;
                    }
                    Some(WorkspaceActorMsg::SendRequest(req)) => {
                        if let Err((req, err)) = send_request_wire(&mut ws_stream, &mut pending, req).await {
                            if req.retry_on_disconnect {
                                queued.push_back(req);
                            } else {
                                fail_disconnected_request(event_tx, waker, workspace_id, req.request_id, req.method);
                            }
                            break err;
                        }
                    }
                    Some(WorkspaceActorMsg::SendNotification { method, params }) => {
                        let notif = JsonRpcLiteNotification {
                            method,
                            params: Some(params),
                        };
                        if let Ok(txt) = serde_json::to_string(&notif)
                            && let Err(err) = ws_stream.send(Message::text(txt)).await
                        {
                            break format!("WebSocket write failed: {err}");
                        }
                    }
                    Some(WorkspaceActorMsg::SendServerResponse { id, result }) => {
                        let resp = JsonRpcLiteClientResponse {
                            id: id.clone(),
                            result: Some(result),
                            error: None,
                        };
                        match serde_json::to_string(&resp) {
                            Ok(txt) => {
                                if let Err(err) = ws_stream.send(Message::text(txt)).await {
                                    emit_event(
                                        event_tx,
                                        waker,
                                        StoreEvent::WsServerResponseResult {
                                            workspace_id: workspace_id.to_string(),
                                            request_id: id,
                                            ok: false,
                                            error: Some(format!(
                                                "The response could not be sent: {err}"
                                            )),
                                        },
                                    );
                                    break format!("WebSocket write failed: {err}");
                                }
                                emit_event(
                                    event_tx,
                                    waker,
                                    StoreEvent::WsServerResponseResult {
                                        workspace_id: workspace_id.to_string(),
                                        request_id: id,
                                        ok: true,
                                        error: None,
                                    },
                                );
                            }
                            Err(err) => {
                                emit_event(
                                    event_tx,
                                    waker,
                                    StoreEvent::WsServerResponseResult {
                                        workspace_id: workspace_id.to_string(),
                                        request_id: id,
                                        ok: false,
                                        error: Some(format!(
                                            "Failed to serialize response: {err}"
                                        )),
                                    },
                                );
                            }
                        }
                    }
                }
            }
            _ = async {
                match delta_flush_deadline {
                    Some(d) => sleep_until(d).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                flush_pending_delta(&mut pending_delta, event_tx, waker, workspace_id);
            }
            _ = async {
                match next_deadline {
                    Some(d) => sleep_until(d).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                let now = Instant::now();
                let expired: Vec<String> = pending
                    .iter()
                    .filter(|(_, req)| req.deadline <= now)
                    .map(|(k, _)| k.clone())
                    .collect();
                for k in expired {
                    if let Some(req) = pending.remove(&k) {
                        emit_event(
                            event_tx,
                            waker,
                            StoreEvent::WsResponse {
                                workspace_id: workspace_id.to_string(),
                                request_id: req.request_id,
                                method: req.method,
                                result: Err(WsRpcError {
                                    code: -32000,
                                    message: "Request timed out".to_string(),
                                    data: None,
                                }),
                            },
                        );
                    }
                }
            }
            frame = ws_stream.next() => {
                match frame {
                    Some(Ok(Message::Text(text))) => {
                        dispatch_inbound_frame(
                            &text,
                            &mut pending,
                            &mut pending_delta,
                            event_tx,
                            waker,
                            workspace_id,
                        );
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_))) | None => {
                        break "WebSocket connection closed".to_string();
                    }
                    Some(Err(err)) => {
                        break format!("WebSocket read error: {err}");
                    }
                    Some(Ok(_)) => {}
                }
            }
        }
    };

    flush_pending_delta(&mut pending_delta, event_tx, waker, workspace_id);
    requeue_or_fail_pending(&mut pending, queued, event_tx, waker, workspace_id, &reason);
    SessionEnd::TransportLost(reason)
}

#[allow(
    clippy::result_large_err,
    reason = "the Err hands the unsent request back to the caller's retry queue"
)]
async fn send_request_wire<S>(
    ws_stream: &mut S,
    pending: &mut HashMap<String, InFlightRequest>,
    req: QueuedRequest,
) -> Result<(), (QueuedRequest, String)>
where
    S: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let rpc_id = JsonRpcLiteId::Number(req.request_id as i64);
    let key = id_key(&rpc_id);
    let wire = JsonRpcLiteRequestRef {
        id: &rpc_id,
        method: &req.method,
        params: &req.params,
    };
    let txt = match serde_json::to_string(&wire) {
        Ok(txt) => txt,
        Err(e) => return Err((req, format!("Serialize error: {e}"))),
    };
    let timeout_dur = req
        .timeout_ms
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_REQUEST_TIMEOUT);
    pending.insert(
        key.clone(),
        InFlightRequest {
            request_id: req.request_id,
            method: req.method,
            params: req.params,
            timeout_ms: req.timeout_ms,
            retry_on_disconnect: req.retry_on_disconnect,
            deadline: Instant::now() + timeout_dur,
        },
    );
    if let Err(err) = ws_stream.send(Message::text(txt)).await {
        let failed = pending
            .remove(&key)
            .expect("in-flight request was just inserted");
        return Err((
            QueuedRequest {
                request_id: failed.request_id,
                method: failed.method,
                params: failed.params,
                timeout_ms: failed.timeout_ms,
                retry_on_disconnect: failed.retry_on_disconnect,
            },
            format!("WebSocket send error: {err}"),
        ));
    }
    Ok(())
}

fn dispatch_inbound_frame(
    text: &str,
    pending: &mut HashMap<String, InFlightRequest>,
    pending_delta: &mut Option<PendingStreamDelta>,
    event_tx: &mpsc::UnboundedSender<StoreEvent>,
    waker: &EventWake,
    workspace_id: &str,
) {
    match serde_json::from_str::<JsonRpcLiteOutbound>(text) {
        Ok(JsonRpcLiteOutbound::Response(JsonRpcLiteResponse::Success { id, result })) => {
            flush_pending_delta(pending_delta, event_tx, waker, workspace_id);
            if let Some(in_flight) = pending.remove(&id_key(&id)) {
                emit_event(
                    event_tx,
                    waker,
                    StoreEvent::WsResponse {
                        workspace_id: workspace_id.to_string(),
                        request_id: in_flight.request_id,
                        method: in_flight.method,
                        result: Ok(result),
                    },
                );
            }
        }
        Ok(JsonRpcLiteOutbound::Response(JsonRpcLiteResponse::Error { id, error })) => {
            flush_pending_delta(pending_delta, event_tx, waker, workspace_id);
            if let Some(rpc_id) = id
                && let Some(in_flight) = pending.remove(&id_key(&rpc_id))
            {
                emit_event(
                    event_tx,
                    waker,
                    StoreEvent::WsResponse {
                        workspace_id: workspace_id.to_string(),
                        request_id: in_flight.request_id,
                        method: in_flight.method,
                        result: Err(WsRpcError {
                            code: i64::from(error.code),
                            message: error.message,
                            data: error.data,
                        }),
                    },
                );
            }
        }
        Ok(JsonRpcLiteOutbound::Notification(notif)) => {
            let params = notif.params.unwrap_or(Value::Null);
            if matches!(
                notif.method.as_str(),
                "item/agentMessage/delta" | "item/reasoning/delta"
            ) && let (Some(tid), Some(item_id), Some(chunk)) = (
                params.get("threadId").and_then(Value::as_str),
                params.get("itemId").and_then(Value::as_str),
                params.get("delta").and_then(Value::as_str),
            ) {
                let seq = params.get("seq").and_then(Value::as_u64);
                if let Some(existing) = pending_delta.as_mut()
                    && existing.method == notif.method
                    && existing.thread_id == tid
                    && existing.item_id == item_id
                    && existing.params.get("turnId") == params.get("turnId")
                {
                    if existing.chunks.is_empty() {
                        let first_seq = existing.params.get("seq").and_then(Value::as_u64);
                        let first_delta = existing
                            .params
                            .get("delta")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        existing.chunks.push(CoalescedDeltaChunk {
                            seq: first_seq,
                            delta: first_delta,
                        });
                    }
                    existing.chunks.push(CoalescedDeltaChunk {
                        seq,
                        delta: chunk.to_string(),
                    });
                    return;
                }
                let thread_id = tid.to_string();
                let item_id = item_id.to_string();
                flush_pending_delta(pending_delta, event_tx, waker, workspace_id);
                *pending_delta = Some(PendingStreamDelta {
                    method: notif.method,
                    thread_id,
                    item_id,
                    params,
                    chunks: Vec::new(),
                    flush_at: Instant::now() + STREAM_DELTA_COALESCE_WINDOW,
                });
                return;
            }
            flush_pending_delta(pending_delta, event_tx, waker, workspace_id);
            emit_event(
                event_tx,
                waker,
                StoreEvent::WsNotification {
                    workspace_id: workspace_id.to_string(),
                    method: notif.method,
                    params,
                },
            );
        }
        Ok(JsonRpcLiteOutbound::ServerRequest(srv_req)) => {
            flush_pending_delta(pending_delta, event_tx, waker, workspace_id);
            emit_event(
                event_tx,
                waker,
                StoreEvent::WsServerRequest {
                    workspace_id: workspace_id.to_string(),
                    id: srv_req.id,
                    method: srv_req.method,
                    params: srv_req.params.unwrap_or(Value::Null),
                },
            );
        }
        Err(err) => {
            flush_pending_delta(pending_delta, event_tx, waker, workspace_id);
            emit_event(
                event_tx,
                waker,
                StoreEvent::WsInvalidMessage {
                    workspace_id: workspace_id.to_string(),
                    message: format!("Invalid JSON-RPC frame: {err}"),
                },
            );
        }
    }
}

fn requeue_or_fail_pending(
    pending: &mut HashMap<String, InFlightRequest>,
    queued: &mut VecDeque<QueuedRequest>,
    event_tx: &mpsc::UnboundedSender<StoreEvent>,
    waker: &EventWake,
    workspace_id: &str,
    reason: &str,
) {
    let mut items: Vec<InFlightRequest> = pending.drain().map(|(_, v)| v).collect();
    items.sort_by_key(|r| r.request_id);

    let mut retryable = Vec::with_capacity(items.len());
    let mut to_fail = Vec::new();
    for item in items {
        if item.retry_on_disconnect {
            retryable.push(QueuedRequest {
                request_id: item.request_id,
                method: item.method,
                params: item.params,
                timeout_ms: item.timeout_ms,
                retry_on_disconnect: true,
            });
        } else {
            to_fail.push((item.request_id, item.method));
        }
    }

    let existing = std::mem::take(queued);
    for req in retryable.into_iter().chain(existing) {
        if queued.len() < MAX_QUEUED_REQUESTS {
            queued.push_back(req);
        } else {
            to_fail.push((req.request_id, req.method));
        }
    }

    for (request_id, method) in to_fail {
        emit_event(
            event_tx,
            waker,
            StoreEvent::WsResponse {
                workspace_id: workspace_id.to_string(),
                request_id,
                method,
                result: Err(WsRpcError {
                    code: WsRpcError::DISCONNECTED,
                    message: reason.to_string(),
                    data: None,
                }),
            },
        );
    }
}

fn handle_offline_msg(
    msg: WorkspaceActorMsg,
    queued: &mut VecDeque<QueuedRequest>,
    event_tx: &mpsc::UnboundedSender<StoreEvent>,
    waker: &EventWake,
    workspace_id: &str,
) {
    match msg {
        WorkspaceActorMsg::SendRequest(req) => {
            if req.retry_on_disconnect && queued.len() < MAX_QUEUED_REQUESTS {
                queue_in_order(queued, req);
            } else {
                fail_disconnected_request(
                    event_tx,
                    waker,
                    workspace_id,
                    req.request_id,
                    req.method,
                );
            }
        }
        WorkspaceActorMsg::SendServerResponse { id, .. } => {
            emit_event(
                event_tx,
                waker,
                StoreEvent::WsServerResponseResult {
                    workspace_id: workspace_id.to_string(),
                    request_id: id,
                    ok: false,
                    error: Some("The response could not be sent. Reconnect and retry.".to_string()),
                },
            );
        }
        WorkspaceActorMsg::SendNotification { .. }
        | WorkspaceActorMsg::HandOff(_)
        | WorkspaceActorMsg::Disconnect => {}
    }
}

fn drain_queued_errors(
    queued: &mut VecDeque<QueuedRequest>,
    event_tx: &mpsc::UnboundedSender<StoreEvent>,
    waker: &EventWake,
    workspace_id: &str,
    reason: &str,
) {
    while let Some(req) = queued.pop_front() {
        emit_event(
            event_tx,
            waker,
            StoreEvent::WsResponse {
                workspace_id: workspace_id.to_string(),
                request_id: req.request_id,
                method: req.method,
                result: Err(WsRpcError {
                    code: WsRpcError::DISCONNECTED,
                    message: reason.to_string(),
                    data: None,
                }),
            },
        );
    }
}

enum ReconnectWaitOutcome {
    Retry,
    Exhausted,
    DisconnectedByClient,
}

#[allow(clippy::too_many_arguments)]
async fn wait_for_reconnect(
    reconnect_attempt: &mut u32,
    reason: String,
    queued: &mut VecDeque<QueuedRequest>,
    msg_rx: &mut mpsc::UnboundedReceiver<WorkspaceActorMsg>,
    event_tx: &mpsc::UnboundedSender<StoreEvent>,
    waker: &EventWake,
    workspace_id: &str,
    epoch: u64,
) -> ReconnectWaitOutcome {
    *reconnect_attempt = reconnect_attempt.saturating_add(1);
    if *reconnect_attempt > MAX_RECONNECT_ATTEMPTS {
        emit_event(
            event_tx,
            waker,
            StoreEvent::WsStateChanged {
                workspace_id: workspace_id.to_string(),
                epoch,
                state: WsConnectionState::Exhausted { reason },
            },
        );
        drain_queued_errors(
            queued,
            event_tx,
            waker,
            workspace_id,
            "WebSocket reconnect limit reached",
        );
        return ReconnectWaitOutcome::Exhausted;
    }

    let delay_ms = reconnect_delay_ms(*reconnect_attempt);
    emit_event(
        event_tx,
        waker,
        StoreEvent::WsStateChanged {
            workspace_id: workspace_id.to_string(),
            epoch,
            state: WsConnectionState::Reconnecting {
                attempt: *reconnect_attempt,
                max_attempts: MAX_RECONNECT_ATTEMPTS,
                delay_ms,
                reason,
            },
        },
    );

    let sleep_fut = sleep(Duration::from_millis(delay_ms));
    tokio::pin!(sleep_fut);
    loop {
        tokio::select! {
            biased;
            msg = msg_rx.recv() => {
                match msg {
                    Some(WorkspaceActorMsg::Disconnect) | None => {
                        return ReconnectWaitOutcome::DisconnectedByClient;
                    }
                    Some(WorkspaceActorMsg::HandOff(next)) => {
                        hand_off_requests(&next, &mut HashMap::new(), queued);
                        return ReconnectWaitOutcome::DisconnectedByClient;
                    }
                    Some(other) => handle_offline_msg(other, queued, event_tx, waker, workspace_id),
                }
            }
            _ = &mut sleep_fut => return ReconnectWaitOutcome::Retry,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cowork_protocol::{NegotiatedServerCapabilities, ServerInfo, TransportDescriptor};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    #[allow(clippy::result_large_err)]
    async fn spawn_mock_ws_server(
        require_lineage_fallback: bool,
    ) -> (
        String,
        tokio::task::JoinHandle<(Option<String>, Vec<String>)>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_url = format!("ws://{addr}/ws");

        let handle = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut captured_token: Option<String> = None;
            let mut seen_methods: Vec<String> = Vec::new();
            let ws = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
                if let Some(proto) = req.headers().get("sec-websocket-protocol")
                    && proto == SUBPROTOCOL
                {
                    resp.headers_mut().insert(
                        "Sec-WebSocket-Protocol",
                        HeaderValue::from_static(SUBPROTOCOL),
                    );
                }
                captured_token = req
                    .headers()
                    .get("x-cowork-browser-token")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                Ok(resp)
            })
            .await
            .unwrap();

            let (mut sink, mut stream) = ws.split();
            while let Some(Ok(Message::Text(txt))) = stream.next().await {
                let Ok(val) = serde_json::from_str::<Value>(&txt) else {
                    continue;
                };
                let method = val
                    .get("method")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let id = val.get("id").cloned();
                seen_methods.push(method.clone());

                match method.as_str() {
                    "initialize" => {
                        let has_lineage = val
                            .get("params")
                            .and_then(|p| p.get("capabilities"))
                            .and_then(|c| c.get("toolRetryLineage"))
                            .is_some();
                        if require_lineage_fallback && has_lineage {
                            let err = serde_json::json!({
                                "id": id,
                                "error": {
                                    "code": error_codes::INVALID_PARAMS,
                                    "message": "toolRetryLineage unsupported"
                                }
                            });
                            sink.send(Message::text(err.to_string())).await.unwrap();
                        } else {
                            let res = InitializeResult {
                                server_info: ServerInfo {
                                    name: "cowork-server-mock".to_string(),
                                    subprotocol: Some(SUBPROTOCOL.to_string()),
                                },
                                protocol_version: "1.0".to_string(),
                                transport: TransportDescriptor {
                                    transport_type: "websocket".to_string(),
                                    protocol_mode: "jsonrpc".to_string(),
                                },
                                capabilities: NegotiatedServerCapabilities {
                                    experimental_api: true,
                                    tool_retry_lineage: Some(!require_lineage_fallback),
                                },
                            };
                            let ok = serde_json::json!({
                                "id": id,
                                "result": res,
                            });
                            sink.send(Message::text(ok.to_string())).await.unwrap();
                        }
                    }
                    "initialized" => {
                        let notif = serde_json::json!({
                            "method": "turn/started",
                            "params": { "threadId": "th-1", "turnId": "turn-1" }
                        });
                        sink.send(Message::text(notif.to_string())).await.unwrap();
                    }
                    "thread/list" => {
                        let ok = serde_json::json!({
                            "id": id,
                            "result": { "threads": [] }
                        });
                        sink.send(Message::text(ok.to_string())).await.unwrap();
                    }
                    _ => {}
                }
            }
            (captured_token, seen_methods)
        });

        (ws_url, handle)
    }

    #[test]
    fn handshake_with_lineage_fallback_token_and_request_roundtrip() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .unwrap();
        rt.block_on(async {
            let (ws_url, server_handle) = spawn_mock_ws_server(true).await;
            let (event_tx, mut event_rx) = mpsc::unbounded_channel();
            let cmd_tx = spawn_ws_manager(event_tx, None);

            cmd_tx
                .send(WsCommand::ConnectWorkspace {
                    workspace_id: "ws-1".to_string(),
                    ws_url,
                    browser_access_token: Some("secret-browser-token".to_string()),
                })
                .unwrap();

            // Queue a retryable request immediately while Connecting; it must flush post-handshake.
            cmd_tx
                .send(WsCommand::SendRequest {
                    workspace_id: "ws-1".to_string(),
                    request_id: 42,
                    method: "thread/list".to_string(),
                    params: json!({}),
                    timeout_ms: Some(5000),
                    retry_on_disconnect: true,
                })
                .unwrap();

            let mut saw_connected = false;
            let mut saw_notif = false;
            let mut saw_response = false;
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && !(saw_connected && saw_notif && saw_response) {
                if let Ok(Some(ev)) = timeout(Duration::from_secs(2), event_rx.recv()).await {
                    match ev {
                        StoreEvent::WsInitialized { result, .. } => {
                            assert_ne!(result.capabilities.tool_retry_lineage, Some(true));
                            saw_connected = true;
                        }
                        StoreEvent::WsNotification { method, .. } if method == "turn/started" => {
                            saw_notif = true;
                        }
                        StoreEvent::WsResponse {
                            request_id: 42,
                            method,
                            result: Ok(_),
                            ..
                        } if method == "thread/list" => {
                            saw_response = true;
                        }
                        _ => {}
                    }
                }
            }
            assert!(saw_connected && saw_notif && saw_response);

            cmd_tx.send(WsCommand::Shutdown).unwrap();
            let (captured_token, seen_methods) = server_handle.await.unwrap();
            assert_eq!(captured_token.as_deref(), Some("secret-browser-token"));
            assert!(
                seen_methods
                    .iter()
                    .filter(|m| m.as_str() == "initialize")
                    .count()
                    == 2
            );
            assert!(seen_methods.contains(&"initialized".to_string()));
            assert!(seen_methods.contains(&"thread/list".to_string()));
        });
    }

    fn send_request(id: u64, method: &str, retry: bool) -> WsCommand {
        WsCommand::SendRequest {
            workspace_id: "ws-1".to_string(),
            request_id: id,
            method: method.to_string(),
            params: json!({ "id": id }),
            timeout_ms: Some(5000),
            retry_on_disconnect: retry,
        }
    }

    fn connect(ws_url: &str) -> WsCommand {
        WsCommand::ConnectWorkspace {
            workspace_id: "ws-1".to_string(),
            ws_url: ws_url.to_string(),
            browser_access_token: None,
        }
    }

    fn await_workspace() -> WsCommand {
        WsCommand::AwaitWorkspace {
            workspace_id: "ws-1".to_string(),
        }
    }

    /// The answers to these requests, in arrival order: `(request_id, error message)`.
    async fn responses(
        event_rx: &mut mpsc::UnboundedReceiver<StoreEvent>,
        count: usize,
    ) -> Vec<(u64, Result<Value, String>)> {
        let mut seen = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while seen.len() < count {
            match tokio::time::timeout_at(deadline, event_rx.recv()).await {
                Ok(Some(StoreEvent::WsResponse {
                    request_id, result, ..
                })) => seen.push((request_id, result.map_err(|err| err.message))),
                Ok(Some(_)) => {}
                _ => break,
            }
        }
        seen
    }

    fn test_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .unwrap()
    }

    /// A server that completes the handshake and answers every other request with `answer`, or
    /// leaves it unanswered on `None`. Reports the ids it received.
    #[allow(clippy::result_large_err)]
    async fn spawn_answering_server(
        answer: Option<Value>,
    ) -> (String, mpsc::UnboundedReceiver<u64>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let (seen_tx, seen_rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let ws = accept_hdr_async(stream, |_: &Request, mut resp: Response| {
                    resp.headers_mut().insert(
                        "Sec-WebSocket-Protocol",
                        HeaderValue::from_static(SUBPROTOCOL),
                    );
                    Ok(resp)
                })
                .await
                .unwrap();
                let (mut sink, mut stream) = ws.split();
                while let Some(Ok(Message::Text(txt))) = stream.next().await {
                    let val: Value = serde_json::from_str(&txt).unwrap();
                    let result = match val["method"].as_str() {
                        Some("initialize") => Some(json!({
                            "serverInfo": { "name": "mock", "subprotocol": SUBPROTOCOL },
                            "protocolVersion": "1.0",
                            "transport": { "type": "websocket", "protocolMode": "jsonrpc" },
                            "capabilities": { "experimentalApi": true, "toolRetryLineage": true },
                        })),
                        Some("initialized") | None => continue,
                        Some(_) => {
                            let _ = seen_tx.send(val["params"]["id"].as_u64().unwrap());
                            answer.clone()
                        }
                    };
                    if let Some(result) = result {
                        let reply = json!({ "id": val["id"], "result": result });
                        if sink.send(Message::text(reply.to_string())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        (ws_url, seen_rx)
    }

    #[test]
    fn requests_made_while_the_server_starts_are_sent_in_order_once_it_connects() {
        test_runtime().block_on(async {
            let (ws_url, mut seen) = spawn_answering_server(Some(json!({}))).await;
            let (event_tx, mut event_rx) = mpsc::unbounded_channel();
            let cmd_tx = spawn_ws_manager(event_tx, None);
            cmd_tx.send(send_request(1, "thread/list", true)).unwrap();
            cmd_tx.send(await_workspace()).unwrap();
            cmd_tx.send(send_request(2, "thread/start", true)).unwrap();
            cmd_tx.send(send_request(3, "thread/read", false)).unwrap();
            cmd_tx.send(send_request(4, "turn/start", true)).unwrap();
            // Without a pending start, and for a request that may not be repeated, the
            // failure is immediate.
            let failed = responses(&mut event_rx, 2).await;
            assert_eq!(failed[0].0, 1);
            assert_eq!(failed[1].0, 3);
            assert!(failed.iter().all(|(_, result)| result.is_err()));

            cmd_tx.send(connect(&ws_url)).unwrap();
            let mut answered = responses(&mut event_rx, 2).await;
            answered.sort_by_key(|(id, _)| *id);
            assert_eq!(answered, [(2, Ok(json!({}))), (4, Ok(json!({})))]);
            assert_eq!((seen.recv().await, seen.recv().await), (Some(2), Some(4)));
            cmd_tx.send(WsCommand::Shutdown).unwrap();
        });
    }

    #[test]
    fn requests_held_for_a_server_that_fails_to_start_report_the_failure() {
        test_runtime().block_on(async {
            let (event_tx, mut event_rx) = mpsc::unbounded_channel();
            let cmd_tx = spawn_ws_manager(event_tx, None);
            cmd_tx.send(await_workspace()).unwrap();
            cmd_tx.send(send_request(1, "turn/start", true)).unwrap();
            cmd_tx
                .send(WsCommand::DisconnectWorkspace {
                    workspace_id: "ws-1".to_string(),
                })
                .unwrap();
            cmd_tx.send(send_request(2, "turn/start", true)).unwrap();
            let failed = responses(&mut event_rx, 2).await;
            assert_eq!(failed.len(), 2);
            assert_eq!(
                failed[0],
                (1, Err("The workspace server did not start".to_string()))
            );
            assert_eq!(failed[1].0, 2);
            cmd_tx.send(WsCommand::Shutdown).unwrap();
        });
    }

    #[test]
    fn a_replaced_connection_hands_its_unanswered_requests_to_the_new_one() {
        test_runtime().block_on(async {
            let (silent_url, mut silent_seen) = spawn_answering_server(None).await;
            let (ws_url, mut seen) = spawn_answering_server(Some(json!({}))).await;
            let (event_tx, mut event_rx) = mpsc::unbounded_channel();
            let cmd_tx = spawn_ws_manager(event_tx, None);
            cmd_tx.send(connect(&silent_url)).unwrap();
            cmd_tx.send(send_request(1, "thread/start", true)).unwrap();
            cmd_tx.send(send_request(2, "turn/start", true)).unwrap();
            assert_eq!(silent_seen.recv().await, Some(1));
            assert_eq!(silent_seen.recv().await, Some(2));

            cmd_tx.send(connect(&ws_url)).unwrap();
            let mut answered = responses(&mut event_rx, 2).await;
            answered.sort_by_key(|(id, _)| *id);
            assert_eq!(answered, [(1, Ok(json!({}))), (2, Ok(json!({})))]);
            assert_eq!((seen.recv().await, seen.recv().await), (Some(1), Some(2)));
            cmd_tx.send(WsCommand::Shutdown).unwrap();
        });
    }

    #[test]
    fn accepts_a_message_larger_than_the_websocket_library_default() {
        // Rendered slides arrive as base64 in one message.
        let slides = "a".repeat(21 * 1024 * 1024);
        assert!(slides.len() < MAX_INBOUND_MESSAGE_BYTES);
        test_runtime().block_on(async {
            let (ws_url, _seen) =
                spawn_answering_server(Some(json!({ "slides": slides.clone() }))).await;
            let (event_tx, mut event_rx) = mpsc::unbounded_channel();
            let cmd_tx = spawn_ws_manager(event_tx, None);
            cmd_tx.send(connect(&ws_url)).unwrap();
            cmd_tx.send(send_request(1, "slides/read", true)).unwrap();
            let answered = responses(&mut event_rx, 1).await;
            let result = answered
                .first()
                .and_then(|(_, result)| result.as_ref().ok())
                .expect("large message accepted");
            assert_eq!(result["slides"].as_str().map(str::len), Some(slides.len()));
            cmd_tx.send(WsCommand::Shutdown).unwrap();
        });
    }

    #[test]
    fn backoff_is_bounded_at_30s() {
        assert!(reconnect_delay_ms(1) >= 500 && reconnect_delay_ms(1) < 700);
        assert!(reconnect_delay_ms(20) <= MAX_RECONNECT_DELAY_MS);
    }

    #[test]
    #[allow(clippy::result_large_err)]
    fn outbound_messages_during_connecting_do_not_restart_handshake() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let ws_url = format!("ws://127.0.0.1:{}/ws", addr.port());
            let accepts = Arc::new(AtomicUsize::new(0));
            let accepts_server = Arc::clone(&accepts);

            let server = tokio::spawn(async move {
                if let Ok((stream, _)) = listener.accept().await {
                    accepts_server.fetch_add(1, Ordering::SeqCst);
                    // Hold TCP open briefly before WebSocket upgrade so outbound requests arrive
                    // strictly while the client actor is in `WsConnectionState::Connecting`.
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    let mut ws = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
                        if let Some(proto) = req.headers().get("sec-websocket-protocol")
                            && proto == SUBPROTOCOL
                        {
                            resp.headers_mut().insert(
                                "Sec-WebSocket-Protocol",
                                HeaderValue::from_static(SUBPROTOCOL),
                            );
                        }
                        Ok(resp)
                    })
                    .await
                    .unwrap();
                    while let Some(Ok(Message::Text(text))) = ws.next().await {
                        let v: Value = serde_json::from_str(&text).unwrap();
                        let method = v.get("method").and_then(Value::as_str).unwrap_or_default();
                        let id = v.get("id").cloned();
                        if method == "initialize"
                            && let Some(id) = id
                        {
                            let init_res = InitializeResult {
                                protocol_version: "1.0".to_string(),
                                server_info: ServerInfo {
                                    name: "cowork-server".to_string(),
                                    subprotocol: Some(SUBPROTOCOL.to_string()),
                                },
                                capabilities: NegotiatedServerCapabilities {
                                    experimental_api: true,
                                    tool_retry_lineage: Some(true),
                                },
                                transport: TransportDescriptor {
                                    transport_type: "websocket".to_string(),
                                    protocol_mode: "jsonrpc".to_string(),
                                },
                            };
                            let resp = json!({ "id": id, "result": init_res });
                            let _ = ws.send(Message::Text(resp.to_string().into())).await;
                        } else if method == "thread/list"
                            && let Some(id) = id
                        {
                            let resp = json!({ "id": id, "result": { "data": [] } });
                            // Keep reading until client shutdown. Dropping a Windows socket
                            // with two unread requests can discard the first reply as well.
                            ws.send(Message::Text(resp.to_string().into()))
                                .await
                                .unwrap();
                        }
                    }
                }
            });

            let (event_tx, mut event_rx) = mpsc::unbounded_channel();
            let cmd_tx = spawn_ws_manager(event_tx, None);

            cmd_tx
                .send(WsCommand::ConnectWorkspace {
                    workspace_id: "ws-connect".to_string(),
                    ws_url,
                    browser_access_token: None,
                })
                .unwrap();

            // Wait until the actor enters `Connecting`.
            let first = timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                first,
                StoreEvent::WsStateChanged {
                    state: WsConnectionState::Connecting,
                    ..
                }
            ));

            // Send multiple outbound messages while `connect_async` is still pending.
            let request_ids = [101_u64, 102, 103];
            for req_id in request_ids {
                cmd_tx
                    .send(WsCommand::SendRequest {
                        workspace_id: "ws-connect".to_string(),
                        request_id: req_id,
                        method: "thread/list".to_string(),
                        params: json!({}),
                        timeout_ms: Some(5000),
                        retry_on_disconnect: true,
                    })
                    .unwrap();
            }

            let mut extra_connecting = 0usize;
            let mut remaining = std::collections::BTreeSet::from(request_ids);
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && !remaining.is_empty() {
                if let Ok(Some(ev)) = timeout(Duration::from_secs(2), event_rx.recv()).await {
                    match ev {
                        StoreEvent::WsStateChanged {
                            state: WsConnectionState::Connecting,
                            ..
                        } => extra_connecting += 1,
                        StoreEvent::WsResponse {
                            request_id, result, ..
                        } => {
                            assert!(result.is_ok(), "request {request_id}: {result:?}");
                            assert!(
                                remaining.remove(&request_id),
                                "unexpected reply {request_id}"
                            );
                        }
                        _ => {}
                    }
                }
            }
            assert!(
                remaining.is_empty(),
                "queued requests still pending: {remaining:?}"
            );
            assert_eq!(
                extra_connecting, 0,
                "outbound requests during Connecting must not restart connect_async"
            );
            assert_eq!(accepts.load(Ordering::SeqCst), 1);

            cmd_tx.send(WsCommand::Shutdown).unwrap();
            timeout(Duration::from_secs(2), server)
                .await
                .expect("server shutdown")
                .unwrap();
        });
    }

    #[test]
    fn disconnect_during_reconnect_backoff_transitions_to_disconnected() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .unwrap();
        rt.block_on(async {
            // Bind and immediately drop a TCP listener so connecting fails fast into Reconnecting.
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            drop(listener);

            let (event_tx, mut event_rx) = mpsc::unbounded_channel();
            let cmd_tx = spawn_ws_manager(event_tx, None);

            cmd_tx
                .send(WsCommand::ConnectWorkspace {
                    workspace_id: "ws-backoff".to_string(),
                    ws_url: format!("ws://127.0.0.1:{port}/ws"),
                    browser_access_token: None,
                })
                .unwrap();

            let mut saw_reconnecting = false;
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && !saw_reconnecting {
                if let Ok(Some(StoreEvent::WsStateChanged {
                    state: WsConnectionState::Reconnecting { .. },
                    ..
                })) = timeout(Duration::from_secs(2), event_rx.recv()).await
                {
                    saw_reconnecting = true;
                }
            }
            assert!(saw_reconnecting, "expected actor to enter Reconnecting");

            cmd_tx
                .send(WsCommand::DisconnectWorkspace {
                    workspace_id: "ws-backoff".to_string(),
                })
                .unwrap();

            let mut saw_disconnected = false;
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline && !saw_disconnected {
                if let Ok(Some(StoreEvent::WsStateChanged {
                    state: WsConnectionState::Disconnected,
                    ..
                })) = timeout(Duration::from_millis(500), event_rx.recv()).await
                {
                    saw_disconnected = true;
                }
            }
            assert!(
                saw_disconnected,
                "DisconnectWorkspace during reconnect backoff must emit Disconnected"
            );

            cmd_tx.send(WsCommand::Shutdown).unwrap();
        });
    }

    #[test]
    fn coalesced_replayed_deltas_preserve_individual_seq_boundaries_against_hydrated_snapshot() {
        use crate::actions::{Action, NavAction};
        use crate::state::{AppState, FeedItem, WorkspaceRecord};

        let mut state = AppState {
            scene_mode: true,
            ..Default::default()
        };
        state
            .workspaces
            .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
        state
            .pending_hydrate_threads_by_rpc_id
            .insert(1, "th-1".into());
        state.apply_store_event(StoreEvent::WsResponse {
            workspace_id: "ws-1".into(),
            request_id: 1,
            method: "thread/hydrate".into(),
            result: Ok(json!({
                "thread": { "id": "th-1", "lastEventSeq": 55, "status": { "type": "running" } },
                "coworkSnapshot": {
                    "sessionId": "th-1",
                    "lastEventSeq": 55,
                    "feed": [
                        { "id": "msg-1", "kind": "assistant", "content": "hello", "streaming": true }
                    ]
                }
            })),
        });
        state.dispatch(Action::Navigate(NavAction::OpenThread("th-1".into())));

        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let waker = EventWake::default();
        let mut pending = HashMap::new();
        let mut pending_delta = None;

        let frame_55 = json!({
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": "th-1",
                "itemId": "msg-1",
                "delta": "hello",
                "seq": 55
            }
        })
        .to_string();
        let frame_56 = json!({
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": "th-1",
                "itemId": "msg-1",
                "delta": " world",
                "seq": 56
            }
        })
        .to_string();

        dispatch_inbound_frame(
            &frame_55,
            &mut pending,
            &mut pending_delta,
            &event_tx,
            &waker,
            "ws-1",
        );
        dispatch_inbound_frame(
            &frame_56,
            &mut pending,
            &mut pending_delta,
            &event_tx,
            &waker,
            "ws-1",
        );
        assert!(
            event_rx.try_recv().is_err(),
            "deltas inside STREAM_DELTA_COALESCE_WINDOW must stay buffered until flush"
        );

        flush_pending_delta(&mut pending_delta, &event_tx, &waker, "ws-1");
        let coalesced_ev = event_rx
            .try_recv()
            .expect("flush must emit a single coalesced StoreEvent");
        assert!(
            event_rx.try_recv().is_err(),
            "coalesced deltas must emit exactly one StoreEvent"
        );
        assert!(matches!(
            &coalesced_ev,
            StoreEvent::WsDeltaBatch { chunks, .. } if chunks.len() == 2
        ));

        assert!(state.apply_store_event_tracked(coalesced_ev));
        {
            let rt = state.thread_runtime_by_id.get("th-1").unwrap();
            assert_eq!(rt.last_event_seq, 56);
            assert!(
                matches!(
                    rt.feed.first(),
                    Some(FeedItem::Message { content, .. }) if content == "hello world"
                ),
                "stale seq 55 chunk must be discarded while seq 56 appends cleanly: {:?}",
                rt.feed.first()
            );
        }

        // Normal streaming without overlap must still coalesce into a single StoreEvent.
        let frame_57 = json!({
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": "th-1",
                "itemId": "msg-1",
                "delta": "!",
                "seq": 57
            }
        })
        .to_string();
        let frame_58 = json!({
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": "th-1",
                "itemId": "msg-1",
                "delta": " Next",
                "seq": 58
            }
        })
        .to_string();
        dispatch_inbound_frame(
            &frame_57,
            &mut pending,
            &mut pending_delta,
            &event_tx,
            &waker,
            "ws-1",
        );
        dispatch_inbound_frame(
            &frame_58,
            &mut pending,
            &mut pending_delta,
            &event_tx,
            &waker,
            "ws-1",
        );
        flush_pending_delta(&mut pending_delta, &event_tx, &waker, "ws-1");
        let live_ev = event_rx
            .try_recv()
            .expect("expected single coalesced event");
        assert!(event_rx.try_recv().is_err());
        assert!(state.apply_store_event_tracked(live_ev));
        {
            let rt = state.thread_runtime_by_id.get("th-1").unwrap();
            assert_eq!(rt.last_event_seq, 58);
            assert!(matches!(
                rt.feed.first(),
                Some(FeedItem::Message { content, .. }) if content == "hello world! Next"
            ));
        }

        // Replaying an all-stale coalesced batch must be a no-op.
        dispatch_inbound_frame(
            &frame_57,
            &mut pending,
            &mut pending_delta,
            &event_tx,
            &waker,
            "ws-1",
        );
        dispatch_inbound_frame(
            &frame_58,
            &mut pending,
            &mut pending_delta,
            &event_tx,
            &waker,
            "ws-1",
        );
        flush_pending_delta(&mut pending_delta, &event_tx, &waker, "ws-1");
        let stale_ev = event_rx.try_recv().unwrap();
        assert!(!state.apply_store_event_tracked(stale_ev));
        {
            let rt = state.thread_runtime_by_id.get("th-1").unwrap();
            assert_eq!(rt.last_event_seq, 58);
            assert!(matches!(
                rt.feed.first(),
                Some(FeedItem::Message { content, .. }) if content == "hello world! Next"
            ));
        }

        // Single-chunk flush stays backward-compatible as StoreEvent::WsNotification.
        let frame_59 = json!({
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": "th-1",
                "itemId": "msg-1",
                "delta": "?",
                "seq": 59
            }
        })
        .to_string();
        dispatch_inbound_frame(
            &frame_59,
            &mut pending,
            &mut pending_delta,
            &event_tx,
            &waker,
            "ws-1",
        );
        flush_pending_delta(&mut pending_delta, &event_tx, &waker, "ws-1");
        let single_ev = event_rx.try_recv().unwrap();
        assert!(matches!(single_ev, StoreEvent::WsNotification { .. }));
        assert!(state.apply_store_event_tracked(single_ev));
        let rt = state.thread_runtime_by_id.get("th-1").unwrap();
        assert_eq!(rt.last_event_seq, 59);
        assert!(matches!(
            rt.feed.first(),
            Some(FeedItem::Message { content, .. }) if content == "hello world! Next?"
        ));
    }

    #[test]
    fn coalesced_replayed_reasoning_deltas_discard_stale_chunks_individually() {
        use crate::actions::{Action, NavAction};
        use crate::state::{AppState, FeedItem, WorkspaceRecord};

        let mut state = AppState {
            scene_mode: true,
            ..Default::default()
        };
        state
            .workspaces
            .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
        state
            .pending_hydrate_threads_by_rpc_id
            .insert(1, "th-rsn".into());
        state.apply_store_event(StoreEvent::WsResponse {
            workspace_id: "ws-1".into(),
            request_id: 1,
            method: "thread/hydrate".into(),
            result: Ok(json!({
                "thread": { "id": "th-rsn", "lastEventSeq": 55, "status": { "type": "running" } },
                "coworkSnapshot": {
                    "sessionId": "th-rsn",
                    "lastEventSeq": 55,
                    "feed": [
                        { "id": "rsn-1", "kind": "reasoning", "content": "step 1", "streaming": true }
                    ]
                }
            })),
        });
        state.dispatch(Action::Navigate(NavAction::OpenThread("th-rsn".into())));

        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let waker = EventWake::default();
        let mut pending = HashMap::new();
        let mut pending_delta = None;

        for (seq, delta) in [(55_u64, "step 1"), (56_u64, "\nstep 2")] {
            let frame = json!({
                "method": "item/reasoning/delta",
                "params": {
                    "threadId": "th-rsn",
                    "itemId": "rsn-1",
                    "delta": delta,
                    "seq": seq
                }
            })
            .to_string();
            dispatch_inbound_frame(
                &frame,
                &mut pending,
                &mut pending_delta,
                &event_tx,
                &waker,
                "ws-1",
            );
        }

        flush_pending_delta(&mut pending_delta, &event_tx, &waker, "ws-1");
        let ev = event_rx.try_recv().unwrap();
        assert!(event_rx.try_recv().is_err());
        assert!(state.apply_store_event_tracked(ev));

        let rt = state.thread_runtime_by_id.get("th-rsn").unwrap();
        assert_eq!(rt.last_event_seq, 56);
        assert!(
            matches!(
                rt.feed.first(),
                Some(FeedItem::Reasoning { content, .. }) if content == "step 1\nstep 2"
            ),
            "stale reasoning chunk seq 55 must not be duplicated: {:?}",
            rt.feed.first()
        );
    }

    #[test]
    fn requeue_or_fail_pending_preserves_order_and_bounds_queue() {
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let waker = EventWake::default();
        let deadline = Instant::now() + Duration::from_secs(30);
        let make_in_flight = |request_id: u64, retry_on_disconnect: bool| InFlightRequest {
            request_id,
            method: format!("m/{request_id}"),
            params: json!({}),
            timeout_ms: None,
            retry_on_disconnect,
            deadline,
        };
        let make_queued = |request_id: u64| QueuedRequest {
            request_id,
            method: format!("m/{request_id}"),
            params: json!({}),
            timeout_ms: None,
            retry_on_disconnect: true,
        };

        let mut pending = HashMap::from([
            ("3".to_string(), make_in_flight(3, true)),
            ("1".to_string(), make_in_flight(1, true)),
            ("2".to_string(), make_in_flight(2, false)),
        ]);
        let mut queued = VecDeque::from([make_queued(4), make_queued(5)]);

        requeue_or_fail_pending(&mut pending, &mut queued, &event_tx, &waker, "ws-1", "lost");

        assert!(pending.is_empty());
        let ids: Vec<u64> = queued.iter().map(|r| r.request_id).collect();
        assert_eq!(ids, vec![1, 3, 4, 5]);
        assert!(matches!(
            event_rx.try_recv().unwrap(),
            StoreEvent::WsResponse {
                request_id: 2,
                result: Err(err),
                ..
            } if err.code == WsRpcError::DISCONNECTED
        ));
        assert!(event_rx.try_recv().is_err());

        // When pending + queued exceeds MAX_QUEUED_REQUESTS, keep oldest and fail newest overflow.
        let mut pending = HashMap::new();
        for id in 1..=MAX_QUEUED_REQUESTS as u64 {
            pending.insert(id.to_string(), make_in_flight(id, true));
        }
        let overflow_id = MAX_QUEUED_REQUESTS as u64 + 1;
        let mut queued = VecDeque::from([make_queued(overflow_id)]);
        requeue_or_fail_pending(&mut pending, &mut queued, &event_tx, &waker, "ws-1", "lost");
        assert_eq!(queued.len(), MAX_QUEUED_REQUESTS);
        assert_eq!(queued.front().unwrap().request_id, 1);
        assert_eq!(
            queued.back().unwrap().request_id,
            MAX_QUEUED_REQUESTS as u64
        );
        assert!(matches!(
            event_rx.try_recv().unwrap(),
            StoreEvent::WsResponse {
                request_id,
                result: Err(err),
                ..
            } if request_id == overflow_id && err.code == WsRpcError::DISCONNECTED
        ));
        assert!(event_rx.try_recv().is_err());
    }
}
