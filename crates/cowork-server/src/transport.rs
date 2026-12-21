use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, FromRequestParts, State};
use axum::http::{HeaderValue, Method, Request, Response, StatusCode, header};
use axum::routing::any;
use cowork_config::get_one_off_chats_root;
use cowork_config::sync::RwLock;
use cowork_protocol::{
    JsonRpcLiteClientMessage, JsonRpcLiteOutbound, WEBSOCKET_SUBPROTOCOL,
    decode_client_message_bytes, parse_client_message, parse_client_message_value,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::http_desktop::{
    WorkspaceAction, handle_desktop_route, handle_http_workspaces, handle_mobile_h3_admin_route,
    handle_workspace_lifecycle,
};
use crate::http_fs::{
    handle_fs_create_directory, handle_fs_list, handle_fs_open, handle_fs_preview, handle_fs_read,
    handle_fs_rename_with_listener, handle_fs_trash_with_listener,
};
use crate::jsonrpc::{ConnectionRpcState, dispatch_client_message};
use crate::registry::ServerRuntimeState;
use crate::security::{
    ALLOWED_CORS_HEADERS, ALLOWED_CORS_METHODS, SecurityGateDecision, apply_cors_headers,
    evaluate_security_gate, is_loopback_host,
};
use crate::startup::ShutdownCoordinator;
use crate::workspace_file_monitor::broadcast_workspace_file_changed;

// Sized to carry the 25MB inline-attachment budget (base64) and the 100MB upload payload
// inside one frame after encoding.
const MAX_HTTP_BODY_BYTES: usize = 140 * 1024 * 1024;
const MAX_WS_FRAME_BYTES: usize = 40 * 1024 * 1024;

#[derive(Clone)]
pub struct AppState {
    pub runtime: Arc<ServerRuntimeState>,
    pub http_clients: Arc<RwLock<HashMap<String, Arc<ConnectionRpcState>>>>,
    pub shutdown: ShutdownCoordinator,
    /// The working directory as the caller passed it (absolute, lexically normalized, not
    /// realpath'd): TS `config.workingDirectory`. Reported by `/cowork/health` and as the `cwd`
    /// of `cowork/workspace/fileChanged`; `runtime.working_directory` stays canonical for
    /// internal path checks.
    pub reported_working_directory: Arc<Path>,
}

pub fn build_router(state: AppState) -> Router {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let reaper_state = state.clone();
        handle.spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = reaper_state.shutdown.cancelled() => break,
                    _ = interval.tick() => {
                        evict_idle_http_clients(&reaper_state, "");
                    }
                }
            }
        });
    }
    Router::new()
        .route("/{*path}", any(handle_any_request))
        .route("/", any(handle_any_request))
        .with_state(state)
}

fn plain_text(status: StatusCode, body: impl Into<String>) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from(body.into()))
        .unwrap()
}

fn json_resp(status: StatusCode, payload: &Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(payload).unwrap_or_default()))
        .unwrap()
}

async fn handle_any_request(
    State(state): State<AppState>,
    ConnectInfo(remote_addr): ConnectInfo<SocketAddr>,
    req: Request<Body>,
) -> Response<Body> {
    let req_headers = req.headers().clone();
    let method = req.method().clone();
    let pathname = req.uri().path().to_owned();
    let query = req.uri().query().map(str::to_owned);

    let gate = evaluate_security_gate(
        &method,
        &pathname,
        query.as_deref(),
        &req_headers,
        state.runtime.network_exposed_listener,
        state.runtime.browser_access_token.as_deref(),
    );

    let mut resp = match gate {
        SecurityGateDecision::Reject { status, body } => plain_text(status, body),
        SecurityGateDecision::OptionsPreflight => Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static(ALLOWED_CORS_METHODS),
            )
            .header(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static(ALLOWED_CORS_HEADERS),
            )
            .header(
                header::ACCESS_CONTROL_MAX_AGE,
                HeaderValue::from_static("86400"),
            )
            .body(Body::empty())
            .unwrap(),
        SecurityGateDecision::Allow => {
            dispatch_http_or_ws(
                &state,
                remote_addr,
                &method,
                &pathname,
                query.as_deref(),
                req,
            )
            .await
        }
    };

    if !pathname.starts_with(cowork_protocol::html_render::HTML_RENDER_ROUTE_PREFIX) {
        apply_cors_headers(resp.headers_mut(), &req_headers);
    }
    resp
}

fn handle_html_render_get(
    state: &AppState,
    attachment_id: &str,
    query: Option<&str>,
) -> Response<Body> {
    if !cowork_protocol::html_render::is_valid_attachment_id(attachment_id) {
        return plain_text(StatusCode::BAD_REQUEST, "Invalid HTML render ID");
    }
    let cowork_home =
        cowork_config::get_ai_coworker_paths(Some(&state.runtime.homedir), &state.runtime.env)
            .root_dir;
    let Ok(Some(mut bytes)) = cowork_tools::read_html_render_file(&cowork_home, attachment_id)
    else {
        return plain_text(StatusCode::NOT_FOUND, "HTML render not found");
    };
    let is_fullscreen = query.is_some_and(|q| {
        url::form_urlencoded::parse(q.as_bytes())
            .any(|(k, _)| k == cowork_protocol::html_render::HTML_RENDER_FULLSCREEN_PARAM)
    });
    if is_fullscreen {
        bytes.extend_from_slice(cowork_protocol::html_render::escape_script_tag().as_bytes());
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox allow-scripts allow-forms allow-popups allow-downloads; frame-ancestors 'self'",
        )
        .header("Cross-Origin-Resource-Policy", "same-origin")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::CACHE_CONTROL, "private, max-age=3600")
        .body(Body::from(bytes))
        .unwrap()
}

/// Desktop JSON control body limit (4 MiB) for state/workspace routes; avoids buffering 140 MiB.
const MAX_DESKTOP_JSON_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Small JSON mutation body limit (64 KiB) for `/cowork/fs/{create-directory,rename,trash}`.
const MAX_FS_MUTATION_BODY_BYTES: usize = 64 * 1024;

fn max_desktop_route_body_bytes(pathname: &str) -> (usize, &'static str) {
    if pathname == "/cowork/desktop/transcript/batch" {
        (
            crate::desktop_transcript_inbox::TRANSCRIPT_REQUEST_BODY_MAX_BYTES,
            "Transcript request body exceeds the byte limit",
        )
    } else {
        (MAX_DESKTOP_JSON_BODY_BYTES, "Payload too large")
    }
}

fn exceeds_declared_content_length(headers: &axum::http::HeaderMap, max_bytes: usize) -> bool {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .is_some_and(|n| n > max_bytes as u64)
}

fn resolve_allowed_fs_roots(runtime: &ServerRuntimeState) -> Vec<PathBuf> {
    match &runtime.desktop_service {
        Some(svc) => svc.allowed_fs_roots(&runtime.working_directory),
        None => vec![
            runtime.working_directory.clone(),
            get_one_off_chats_root(&runtime.homedir),
        ],
    }
}

enum FsSyncOp {
    List,
    Read,
    Preview,
    CreateDirectory(Bytes),
    Rename(Bytes),
    Trash(Bytes),
}

async fn dispatch_http_or_ws(
    state: &AppState,
    remote_addr: SocketAddr,
    method: &Method,
    pathname: &str,
    query: Option<&str>,
    req: Request<Body>,
) -> Response<Body> {
    if method == Method::GET && pathname == "/cowork/health" {
        return handle_health(state);
    }

    if pathname == "/ws" {
        return handle_ws_upgrade(state.clone(), query, req).await;
    }

    if pathname == "/rpc" {
        return handle_loopback_rpc(state, remote_addr, method, req).await;
    }

    if method == Method::GET && pathname == "/cowork/workspaces" {
        return handle_http_workspaces(
            &state.runtime.working_directory,
            &state.runtime.homedir,
            state.runtime.desktop_service.as_deref(),
        );
    }

    if pathname.starts_with("/mobile-h3/trusted") {
        return handle_mobile_h3_admin_route(method, pathname, req, state.runtime.mobile_h3())
            .await;
    }

    if pathname.starts_with("/cowork/desktop/") {
        let headers = req.headers().clone();
        let (max_bytes, too_large_msg) = max_desktop_route_body_bytes(pathname);
        if exceeds_declared_content_length(&headers, max_bytes) {
            return plain_text(StatusCode::PAYLOAD_TOO_LARGE, too_large_msg);
        }
        let Ok(body) = to_bytes(req.into_body(), max_bytes).await else {
            return plain_text(StatusCode::PAYLOAD_TOO_LARGE, too_large_msg);
        };
        if method == Method::POST {
            let action = match pathname {
                "/cowork/desktop/workspace/start" => Some(WorkspaceAction::Start),
                "/cowork/desktop/workspace/status" => Some(WorkspaceAction::Status),
                "/cowork/desktop/workspace/stop" => Some(WorkspaceAction::Stop),
                _ => None,
            };
            if let Some(action) = action {
                return handle_workspace_lifecycle(action, &body, &state.runtime).await;
            }
        }
        let method = method.clone();
        let pathname = pathname.to_owned();
        let query = query.map(str::to_owned);
        let runtime = Arc::clone(&state.runtime);
        return tokio::task::spawn_blocking(move || {
            handle_desktop_route(
                &method,
                &pathname,
                query.as_deref(),
                &headers,
                &body,
                &runtime.working_directory,
                runtime.desktop_service.as_deref(),
            )
        })
        .await
        .unwrap_or_else(|err| {
            plain_text(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Desktop route task failed: {err}"),
            )
        });
    }

    if method == Method::GET
        && let Some(attachment_id) =
            pathname.strip_prefix(cowork_protocol::html_render::HTML_RENDER_ROUTE_PREFIX)
    {
        return handle_html_render_get(state, attachment_id, query);
    }

    if pathname.starts_with("/cowork/fs/") {
        if method == Method::GET && matches!(pathname, "/cowork/fs/open" | "/cowork/fs/reveal") {
            let reveal = pathname == "/cowork/fs/reveal";
            let runtime = Arc::clone(&state.runtime);
            let allowed_roots =
                match tokio::task::spawn_blocking(move || resolve_allowed_fs_roots(&runtime)).await
                {
                    Ok(roots) => roots,
                    Err(err) => {
                        return plain_text(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("Filesystem route task failed: {err}"),
                        );
                    }
                };
            return match handle_fs_open(
                &allowed_roots,
                &state.runtime.working_directory,
                query,
                reveal,
            )
            .await
            {
                Ok(resp) => resp,
                Err(err) => err.into_response(),
            };
        }

        let op = match (method.as_str(), pathname) {
            ("GET", "/cowork/fs/list") => FsSyncOp::List,
            ("GET", "/cowork/fs/read") => FsSyncOp::Read,
            ("GET", "/cowork/fs/preview") => FsSyncOp::Preview,
            ("POST", "/cowork/fs/create-directory" | "/cowork/fs/rename" | "/cowork/fs/trash") => {
                if exceeds_declared_content_length(req.headers(), MAX_FS_MUTATION_BODY_BYTES) {
                    return plain_text(StatusCode::PAYLOAD_TOO_LARGE, "Payload too large");
                }
                let Ok(body) = to_bytes(req.into_body(), MAX_FS_MUTATION_BODY_BYTES).await else {
                    return plain_text(StatusCode::PAYLOAD_TOO_LARGE, "Payload too large");
                };
                match pathname {
                    "/cowork/fs/create-directory" => FsSyncOp::CreateDirectory(body),
                    "/cowork/fs/rename" => FsSyncOp::Rename(body),
                    _ => FsSyncOp::Trash(body),
                }
            }
            _ => return plain_text(StatusCode::NOT_FOUND, "Not found"),
        };

        let runtime = Arc::clone(&state.runtime);
        let reported_cwd = Arc::clone(&state.reported_working_directory);
        let query = query.map(str::to_owned);
        return tokio::task::spawn_blocking(move || {
            let allowed_roots = resolve_allowed_fs_roots(&runtime);
            let cwd = &runtime.working_directory;
            let res = match op {
                FsSyncOp::List => handle_fs_list(&allowed_roots, cwd, query.as_deref()),
                FsSyncOp::Read => handle_fs_read(&allowed_roots, cwd, query.as_deref()),
                FsSyncOp::Preview => handle_fs_preview(&allowed_roots, cwd, query.as_deref()),
                FsSyncOp::CreateDirectory(body) => {
                    handle_fs_create_directory(&allowed_roots, cwd, &body)
                }
                FsSyncOp::Rename(body) => {
                    handle_fs_rename_with_listener(&allowed_roots, cwd, &body, &|event| {
                        broadcast_workspace_file_changed(&runtime, &reported_cwd, &event);
                    })
                }
                FsSyncOp::Trash(body) => {
                    handle_fs_trash_with_listener(&allowed_roots, cwd, &body, &|event| {
                        broadcast_workspace_file_changed(&runtime, &reported_cwd, &event);
                    })
                }
            };
            match res {
                Ok(resp) => resp,
                Err(err) => err.into_response(),
            }
        })
        .await
        .unwrap_or_else(|err| {
            plain_text(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Filesystem route task failed: {err}"),
            )
        });
    }

    if pathname.starts_with("/cowork") {
        return plain_text(StatusCode::NOT_FOUND, "Not found");
    }

    plain_text(StatusCode::OK, "OK")
}

fn handle_health(state: &AppState) -> Response<Body> {
    let runtime = &state.runtime;
    let lock_diag = runtime.session_db.write_lock_diagnostics();
    let journal_health = runtime.journal.get_aggregate_health();
    let q_stats = runtime.send_queue.stats();
    let version = runtime
        .env
        .get("COWORK_VERSION")
        .cloned()
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

    let mut db_obj = json!({
        "ok": runtime.session_db.journal_mode().is_ok(),
    });
    if lock_diag.max_wait_ms > 0 {
        db_obj["lockWaitMs"] = json!(lock_diag.max_wait_ms);
    }

    let body = json!({
        "ok": true,
        "version": version,
        "uptimeMs": runtime.started_at.elapsed().as_millis() as u64,
        "cwd": state.reported_working_directory.to_string_lossy(),
        "activeSessions": runtime.active_session_count(),
        "db": db_obj,
        "journal": {
            "healthy": journal_health.healthy,
            "backlog": journal_health.backlog,
        },
        "sendQueue": {
            "dropped": q_stats.dropped_deltas + q_stats.dropped_important,
            "queued": q_stats.queued_sends,
        },
        "startup": runtime.startup_snapshot(),
    });
    json_resp(StatusCode::OK, &body)
}

async fn handle_ws_upgrade(
    state: AppState,
    query: Option<&str>,
    req: Request<Body>,
) -> Response<Body> {
    if let Some(q) = query {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            if k == "protocol" && !v.trim().is_empty() {
                return plain_text(
                    StatusCode::BAD_REQUEST,
                    "The ?protocol= WebSocket query parameter is no longer supported. Use the cowork.jsonrpc.v1 subprotocol or omit protocol negotiation.",
                );
            }
        }
    }

    let offered: Vec<String> = req
        .headers()
        .get_all(header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|hv| hv.to_str().ok())
        .flat_map(|s| s.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();

    let selected_subprotocol = if offered.iter().any(|p| p == WEBSOCKET_SUBPROTOCOL) {
        Some(WEBSOCKET_SUBPROTOCOL.to_owned())
    } else if let Some(first_unknown) = offered.first() {
        return plain_text(
            StatusCode::BAD_REQUEST,
            format!(
                "Unsupported WebSocket subprotocol: {first_unknown}. Only {WEBSOCKET_SUBPROTOCOL} is supported."
            ),
        );
    } else {
        None
    };

    let (mut parts, _body) = req.into_parts();
    let Ok(ws) = WebSocketUpgrade::from_request_parts(&mut parts, &state).await else {
        return plain_text(StatusCode::BAD_REQUEST, "WebSocket upgrade failed");
    };

    let ws = ws
        .max_frame_size(MAX_WS_FRAME_BYTES)
        .max_message_size(MAX_WS_FRAME_BYTES);
    let ws = if selected_subprotocol.is_some() {
        ws.protocols([WEBSOCKET_SUBPROTOCOL])
    } else {
        ws
    };

    let runtime = state.runtime.clone();
    let shutdown = state.shutdown.clone();
    ws.on_upgrade(move |socket| {
        run_websocket_session(runtime, shutdown, socket, selected_subprotocol)
    })
}

async fn run_websocket_session(
    runtime: Arc<ServerRuntimeState>,
    shutdown: ShutdownCoordinator,
    socket: WebSocket,
    selected_subprotocol: Option<String>,
) {
    let connection_id = Uuid::new_v4().to_string();
    let conn_state = Arc::new(ConnectionRpcState::new(
        connection_id.clone(),
        "websocket",
        selected_subprotocol,
    ));

    let (mut ws_sink, mut ws_stream) = socket.split();
    let (tx, mut rx) = mpsc::channel::<String>(64);
    let overflow_cancel = runtime.register_ws_sink(&connection_id, tx);

    let writer_runtime = runtime.clone();
    let writer_conn_id = connection_id.clone();
    let writer_overflow = overflow_cancel.clone();
    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = writer_overflow.cancelled() => {
                    let close = axum::extract::ws::CloseFrame {
                        code: 1008,
                        reason: "Slow consumer queue overflow; resync required".into(),
                    };
                    let _ = ws_sink.send(AxumWsMessage::Close(Some(close))).await;
                    break;
                }
                maybe_frame = rx.recv() => {
                    let Some(frame) = maybe_frame else {
                        break;
                    };
                    if ws_sink
                        .send(AxumWsMessage::Text(frame.into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                    writer_runtime.flush_connection_queue(&writer_conn_id);
                }
            }
        }
    });

    let mut request_tasks: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();

    loop {
        while request_tasks.try_join_next().is_some() {}
        let next_msg = tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = overflow_cancel.cancelled() => break,
            next = ws_stream.next() => next,
        };
        let Some(Ok(msg)) = next_msg else {
            break;
        };
        let decoded = match msg {
            AxumWsMessage::Text(txt) => parse_client_message(txt.as_str()),
            AxumWsMessage::Binary(bin) => decode_client_message_bytes(&bin),
            AxumWsMessage::Ping(_) | AxumWsMessage::Pong(_) => continue,
            AxumWsMessage::Close(_) => break,
        };

        let client_msg = match decoded {
            Ok(m) => m,
            Err(err) => {
                runtime.send_to_connection(
                    &connection_id,
                    &JsonRpcLiteOutbound::Response(err.into_response()),
                );
                continue;
            }
        };

        // Run handshake & notifications inline so `initialize` -> `initialized` is strictly ordered;
        // spawn post-handshake requests so concurrent in-flight requests & overload (-32001) work accurately.
        let is_handshake_or_non_req = match &client_msg {
            JsonRpcLiteClientMessage::Request(r) => {
                r.method == "initialize" || r.method == "initialized" || !conn_state.is_ready()
            }
            _ => true,
        };

        if is_handshake_or_non_req {
            if let Some(resp) = dispatch_client_message(&runtime, &conn_state, client_msg).await {
                runtime.send_to_connection(&connection_id, &JsonRpcLiteOutbound::Response(resp));
            }
            for notif in conn_state.drain_deferred_broadcasts() {
                runtime.broadcast_to_all(&JsonRpcLiteOutbound::Notification(notif));
            }
        } else {
            let rt = runtime.clone();
            let cs = conn_state.clone();
            let cid = connection_id.clone();
            request_tasks.spawn(async move {
                if let Some(resp) = dispatch_client_message(&rt, &cs, client_msg).await {
                    rt.send_to_connection(&cid, &JsonRpcLiteOutbound::Response(resp));
                }
                for notif in cs.drain_deferred_broadcasts() {
                    rt.broadcast_to_all(&JsonRpcLiteOutbound::Notification(notif));
                }
            });
        }
    }

    // Cancel all in-flight spawned request tasks and tombstone the connection so no zombie
    // subscriber can be inserted after disconnect (`SRV-16`).
    request_tasks.abort_all();
    runtime.remove_connection(&connection_id);
    if overflow_cancel.is_cancelled() {
        let _ = tokio::time::timeout(std::time::Duration::from_millis(250), writer_task).await;
    } else {
        writer_task.abort();
    }
}

/// How long a `/rpc` client may sit idle before its connection state is reclaimed. HTTP has no
/// disconnect signal, so without this every client id (and any thread it subscribed to) would
/// leak for the lifetime of the process.
const HTTP_CLIENT_IDLE_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 60);
/// Hard cap on tracked `/rpc` clients (`SRV-16`) so unbounded distinct `X-Cowork-Client-Id`
/// headers cannot exhaust memory.
const MAX_HTTP_CLIENTS: usize = 256;

fn evict_idle_http_clients(state: &AppState, keep_client_id: &str) {
    let stale: Vec<(String, String)> = state
        .http_clients
        .read()
        .iter()
        .filter(|(k, v)| k.as_str() != keep_client_id && v.idle_for() > HTTP_CLIENT_IDLE_TTL)
        .map(|(k, v)| (k.clone(), v.connection_id.clone()))
        .collect();
    for (client_id, connection_id) in stale {
        let removed = state.http_clients.write().remove(&client_id);
        drop(removed);
        state.runtime.remove_connection(&connection_id);
    }
    if state.http_clients.read().len() > MAX_HTTP_CLIENTS {
        let mut candidates: Vec<(std::time::Duration, String, String)> = state
            .http_clients
            .read()
            .iter()
            .filter(|(k, _)| k.as_str() != keep_client_id)
            .map(|(k, v)| (v.idle_for(), k.clone(), v.connection_id.clone()))
            .collect();
        // Evict most-idle (oldest touched) first.
        candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
        let to_drop = state
            .http_clients
            .read()
            .len()
            .saturating_sub(MAX_HTTP_CLIENTS);
        for (_, client_id, connection_id) in candidates.into_iter().take(to_drop) {
            let removed = state.http_clients.write().remove(&client_id);
            drop(removed);
            state.runtime.remove_connection(&connection_id);
        }
    }
}

async fn handle_loopback_rpc(
    state: &AppState,
    remote_addr: SocketAddr,
    method: &Method,
    req: Request<Body>,
) -> Response<Body> {
    if !is_loopback_host(&remote_addr.ip().to_string()) {
        return json_resp(
            StatusCode::FORBIDDEN,
            &json!({ "error": "Loopback HTTP RPC is restricted to local clients." }),
        );
    }

    if method != Method::POST {
        return json_resp(
            StatusCode::METHOD_NOT_ALLOWED,
            &json!({ "error": "Method not allowed." }),
        );
    }

    let Some(client_id) = req
        .headers()
        .get("x-cowork-client-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
    else {
        return json_resp(
            StatusCode::BAD_REQUEST,
            &json!({ "error": "Missing x-cowork-client-id header." }),
        );
    };

    let Ok(body_bytes) = to_bytes(req.into_body(), MAX_HTTP_BODY_BYTES).await else {
        return json_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            &json!({ "error": "Payload too large." }),
        );
    };

    let Ok(raw_json) = serde_json::from_slice::<Value>(&body_bytes) else {
        return json_resp(
            StatusCode::BAD_REQUEST,
            &json!({ "error": "Invalid JSON body." }),
        );
    };

    let client_msg = match parse_http_jsonrpc_payload(&raw_json) {
        Ok(m) => m,
        Err(err) => return json_resp(StatusCode::BAD_REQUEST, &json!({ "error": err })),
    };

    let conn_state = Arc::clone(
        state
            .http_clients
            .write()
            .entry(client_id.clone())
            .or_insert_with(|| {
                Arc::new(ConnectionRpcState::new(
                    format!("http:{client_id}:{}", Uuid::new_v4()),
                    "http",
                    Some(WEBSOCKET_SUBPROTOCOL.to_owned()),
                ))
            }),
    );

    conn_state.touch();
    evict_idle_http_clients(state, &client_id);

    let is_request = matches!(client_msg, JsonRpcLiteClientMessage::Request(_));
    let maybe_resp = dispatch_client_message(&state.runtime, &conn_state, client_msg).await;
    for notif in conn_state.drain_deferred_broadcasts() {
        state
            .runtime
            .broadcast_to_all(&JsonRpcLiteOutbound::Notification(notif));
    }

    match (is_request, maybe_resp) {
        (true, Some(resp)) => {
            let val = serde_json::to_value(resp).unwrap_or_else(|_| json!({}));
            json_resp(StatusCode::OK, &val)
        }
        (false, _) => Response::builder()
            .status(StatusCode::ACCEPTED)
            .body(Body::empty())
            .unwrap(),
        (true, None) => json_resp(StatusCode::OK, &json!({})),
    }
}

pub fn parse_http_jsonrpc_payload(raw: &Value) -> Result<JsonRpcLiteClientMessage, String> {
    // HTTP `/rpc` tolerates callers that include `"jsonrpc": "2.0"`, while enforcing the exact
    // same strict envelope, numeric ID, and ClientResponse invariants as WebSocket (`SRV-21`).
    if let Some(obj) = raw.as_object()
        && obj.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
    {
        let mut stripped = obj.clone();
        stripped.remove("jsonrpc");
        return parse_client_message_value(&Value::Object(stripped))
            .map_err(|err| err.error.message);
    }
    parse_client_message_value(raw).map_err(|err| err.error.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_desktop_route_body_bytes_uses_transcript_limit_for_batch_route() {
        let (limit, msg) = max_desktop_route_body_bytes("/cowork/desktop/transcript/batch");
        assert_eq!(limit, 272 * 1024);
        assert_eq!(
            limit,
            crate::desktop_transcript_inbox::TRANSCRIPT_REQUEST_BODY_MAX_BYTES
        );
        assert_eq!(msg, "Transcript request body exceeds the byte limit");

        let (other_limit, other_msg) = max_desktop_route_body_bytes("/cowork/desktop/state");
        assert_eq!(other_limit, MAX_DESKTOP_JSON_BODY_BYTES);
        assert_eq!(other_msg, "Payload too large");

        let (typo_limit, _) = max_desktop_route_body_bytes("/cowork/desktop/transcripts/batch");
        assert_eq!(typo_limit, MAX_DESKTOP_JSON_BODY_BYTES);
    }
}
