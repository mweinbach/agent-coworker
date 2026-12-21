use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, Response, StatusCode, header};
use axum::routing::any;
use cowork_config::sync::{Mutex, RwLock};
use cowork_protocol::{JsonRpcLiteError, JsonRpcLiteResponse, error_codes};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder as AutoConnBuilder;
use hyper_util::service::TowerToHyperService;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

use crate::jsonrpc::ConnectionRpcState;
use crate::mobile_h3::cert::{
    load_or_create_persisted_quic_certificate, persist_h3_listener_port, resolve_persisted_h3_port,
};
use crate::mobile_h3::connection::{
    DEFAULT_SSE_KEEPALIVE_INTERVAL, H3DeviceConnections, SseDeviceEventStream,
};
use crate::mobile_h3::opentunnel::{
    DEFAULT_ATTACH_TIMEOUT, DEFAULT_CERT_POLL_INTERVAL, DEFAULT_CERT_POLL_TIMEOUT,
    OpenTunnelBridgeHandle, OpenTunnelBridgeOptions, OpenTunnelProvisionOptions,
    OpenTunnelServerConfig, connect_open_tunnel_bridge, ensure_default_crypto_provider,
    load_or_provision_open_tunnel_identity, normalize_api_url,
};
use crate::mobile_h3::pairing_store::{
    ExpectedDeviceId, H3TrustedDeviceRecord, find_h3_trusted_device_by_session_token,
    forget_h3_trusted_device, forget_h3_trusted_devices, list_h3_trusted_devices,
    load_h3_pairing_store_state, remember_h3_trusted_device, update_h3_trusted_device_permissions,
    verify_h3_session_token,
};
use crate::mobile_h3::permissions::{
    MobilePermissionKey, apply_trusted_device_permissions, get_h3_local_source_denial,
    get_h3_request_denial, get_required_h3_permissions, parse_http_jsonrpc_payload,
    workspace_targets_allowed,
};
use crate::mobile_h3::ticket::{
    CoworkPairingTicket, CoworkTicketScheme, H3PairingSession, create_h3_pairing_session,
    decode_cowork_pairing_ticket, encode_cowork_pairing_ticket, verify_h3_pairing_nonce,
};
use crate::registry::ServerRuntimeState;
use crate::startup::{
    MobileDevicePermissions, MobileH3ListeningInfo, MobileTrustedDevice, ShutdownCoordinator,
};

const MOBILE_DEVICE_ID_HEADER: &str = "x-cowork-mobile-device-id";
const MAX_MOBILE_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;
const PAIRING_SESSION_LIFETIME_MS: i64 = 10 * 60 * 1000;
const MAX_CONCURRENT_MOBILE_CONNECTIONS: usize = 256;
const HTTP1_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);
const HTTP2_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(30);
const HTTP2_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(15);
const HTTP2_CLIENT_PREFACE: &[u8; 24] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

#[derive(Clone)]
pub struct StartMobileH3ServerOptions {
    pub runtime: Arc<ServerRuntimeState>,
    pub hostname: String,
    pub port: Option<u16>,
    pub host_hints: Vec<String>,
    pub store_root_path: PathBuf,
    pub enable_h3: bool,
    pub rotate_tls: bool,
    pub sse_keepalive_interval: Option<Duration>,
    pub open_tunnel: Option<OpenTunnelServerConfig>,
}

#[derive(Clone)]
struct MobileH3RouteState {
    runtime: Arc<ServerRuntimeState>,
    store_root_path: PathBuf,
    admin_token: String,
    pairing_session: H3PairingSession,
    pairing_consumed: Arc<AtomicBool>,
    expected_ticket: Arc<RwLock<CoworkPairingTicket>>,
    open_tunnel_active: Arc<AtomicBool>,
    info: Arc<RwLock<MobileH3ListeningInfo>>,
    device_connections: Arc<H3DeviceConnections>,
}

pub struct MobileH3Server {
    pub info: Arc<RwLock<MobileH3ListeningInfo>>,
    local_port: u16,
    store_root_path: PathBuf,
    device_connections: Arc<H3DeviceConnections>,
    open_tunnel_bridge: Mutex<Option<OpenTunnelBridgeHandle>>,
    shutdown: ShutdownCoordinator,
    accept_task: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for MobileH3Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobileH3Server")
            .field("local_port", &self.local_port)
            .field("info", &*self.info.read())
            .finish()
    }
}

impl MobileH3Server {
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    pub async fn list_trusted_devices(&self) -> Vec<MobileTrustedDevice> {
        let summaries: Vec<MobileTrustedDevice> = list_h3_trusted_devices(&self.store_root_path)
            .await
            .into_iter()
            .map(|d| d.to_summary())
            .collect();
        {
            let mut info = self.info.write();
            info.trusted_devices = summaries.clone();
            if let Some(ref cur) = info.trusted_device {
                info.trusted_device = summaries
                    .iter()
                    .find(|d| d.device_id == cur.device_id)
                    .cloned()
                    .or_else(|| summaries.first().cloned());
            } else {
                info.trusted_device = summaries.first().cloned();
            }
        }
        summaries
    }

    pub async fn update_trusted_device_permissions(
        &self,
        device_id: &str,
        patch: &Map<String, Value>,
    ) -> anyhow::Result<Option<MobileTrustedDevice>> {
        let updated =
            update_h3_trusted_device_permissions(&self.store_root_path, device_id, patch).await?;
        let Some(record) = updated else {
            return Ok(None);
        };
        let revokes_stream = patch.get("conversations").and_then(Value::as_bool) == Some(false)
            || patch.get("workspaceSettings").and_then(Value::as_bool) == Some(false);
        if revokes_stream {
            self.device_connections.close(&record.device_id);
        }

        let summary = record.to_summary();
        let all_summaries: Vec<MobileTrustedDevice> =
            list_h3_trusted_devices(&self.store_root_path)
                .await
                .into_iter()
                .map(|d| d.to_summary())
                .collect();
        {
            let mut info = self.info.write();
            if info
                .trusted_device
                .as_ref()
                .is_some_and(|d| d.device_id == summary.device_id)
            {
                info.trusted_device = Some(summary.clone());
            }
            info.trusted_devices = all_summaries;
        }
        Ok(Some(summary))
    }

    pub async fn revoke_trusted_device(&self, device_id: &str) -> anyhow::Result<bool> {
        let trimmed = device_id.trim();
        self.device_connections.close(trimmed);
        let removed = forget_h3_trusted_device(&self.store_root_path, trimmed).await?;
        // A request that authenticated against the store before `forget` landed may have
        // recreated the connection meanwhile; close it again now that the record is gone (such
        // requests also re-check the store after registering, see `confirm_still_trusted`).
        self.device_connections.close(trimmed);
        let all_summaries: Vec<MobileTrustedDevice> =
            list_h3_trusted_devices(&self.store_root_path)
                .await
                .into_iter()
                .map(|d| d.to_summary())
                .collect();
        {
            let mut info = self.info.write();
            if info
                .trusted_device
                .as_ref()
                .is_some_and(|d| d.device_id == trimmed)
            {
                info.trusted_device = all_summaries.first().cloned();
            }
            info.trusted_devices = all_summaries;
        }
        Ok(removed)
    }

    pub async fn revoke_trusted_devices(&self) -> anyhow::Result<()> {
        self.device_connections.close_all();
        forget_h3_trusted_devices(&self.store_root_path).await?;
        self.device_connections.close_all();
        let mut info = self.info.write();
        info.trusted_device = None;
        info.trusted_devices.clear();
        Ok(())
    }

    pub async fn stop(&self) {
        self.stop_with_timeout(Duration::from_secs(3)).await;
    }

    async fn stop_with_timeout(&self, timeout: Duration) {
        self.shutdown.trigger();
        self.device_connections.close_all();
        let bridge = self.open_tunnel_bridge.lock().take();
        if let Some(b) = bridge {
            b.stop().await;
        }
        let task = self.accept_task.lock().take();
        if let Some(mut accept_task) = task
            && tokio::time::timeout(timeout, &mut accept_task)
                .await
                .is_err()
        {
            accept_task.abort();
        }
    }
}

fn format_url_host(host: &str) -> String {
    let trimmed = host.trim();
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        return trimmed.to_owned();
    }
    if trimmed.contains(':') {
        format!("[{trimmed}]")
    } else {
        trimmed.to_owned()
    }
}

/// The address the OpenTunnel bridge dials to reach this listener: the bound address, with an
/// unspecified bind (`0.0.0.0` / `::`) mapped to the loopback address of the same family. The
/// result is a bare IP literal, as `TcpStream::connect((host, port))` expects (no brackets).
fn bridge_local_host(bound: std::net::IpAddr) -> String {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    match bound {
        IpAddr::V4(v4) if v4.is_unspecified() => Ipv4Addr::LOCALHOST.to_string(),
        IpAddr::V6(v6) if v6.is_unspecified() => Ipv6Addr::LOCALHOST.to_string(),
        other => other.to_string(),
    }
}

/// Re-reads the pairing store after a request registered a device connection or event stream. A
/// revoke that completed while the request was authenticating closes the device's connections
/// before the request recreated them, so a device that is no longer trusted (under this session
/// token) has its connection closed again and `None` is returned. Returning the fresh record also
/// lets callers apply up-to-date permissions and detect concurrent downgrades.
async fn confirm_still_trusted(
    st: &MobileH3RouteState,
    session_token: Option<&str>,
    device_id_header: Option<&str>,
    device_id: &str,
) -> Option<H3TrustedDeviceRecord> {
    let record = find_h3_trusted_device_by_session_token(
        &st.store_root_path,
        session_token,
        ExpectedDeviceId::Header(device_id_header),
    )
    .await
    .filter(|record| record.device_id == device_id);
    if record.is_none() {
        st.device_connections.close(device_id);
    }
    record
}

/// Returns the first stream-authorizing permission revoked between the initial snapshot and the
/// post-registration re-read (matching the grants that trigger connection closure in
/// [`MobileH3Server::update_trusted_device_permissions`]).
fn revoked_stream_permission(
    before: &MobileDevicePermissions,
    after: &MobileDevicePermissions,
) -> Option<MobilePermissionKey> {
    if before.conversations && !after.conversations {
        Some(MobilePermissionKey::Conversations)
    } else if before.workspace_settings && !after.workspace_settings {
        Some(MobilePermissionKey::WorkspaceSettings)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SseStreamRejection {
    Unauthorized,
    PermissionRevoked(MobilePermissionKey),
}

async fn refresh_rpc_device_permissions(
    st: &MobileH3RouteState,
    session_token: Option<&str>,
    device_id_header: Option<&str>,
    device_id: &str,
    conn_state: &ConnectionRpcState,
) -> Option<H3TrustedDeviceRecord> {
    let fresh_record =
        confirm_still_trusted(st, session_token, device_id_header, device_id).await?;
    apply_trusted_device_permissions(&st.runtime, conn_state, &fresh_record);
    Some(fresh_record)
}

async fn finalize_sse_stream(
    st: &MobileH3RouteState,
    trusted_device: &H3TrustedDeviceRecord,
    session_token: Option<&str>,
    device_id_header: Option<&str>,
    sse_stream: SseDeviceEventStream,
) -> Result<SseDeviceEventStream, SseStreamRejection> {
    let Some(fresh_record) = confirm_still_trusted(
        st,
        session_token,
        device_id_header,
        &trusted_device.device_id,
    )
    .await
    else {
        drop(sse_stream);
        return Err(SseStreamRejection::Unauthorized);
    };
    apply_trusted_device_permissions(&st.runtime, sse_stream.conn_state(), &fresh_record);
    if let Some(revoked) =
        revoked_stream_permission(&trusted_device.permissions, &fresh_record.permissions)
    {
        drop(sse_stream);
        return Err(SseStreamRejection::PermissionRevoked(revoked));
    }
    Ok(sse_stream)
}

fn permission_required_response(perm: MobilePermissionKey) -> Response<Body> {
    let key_str = perm.as_str();
    json_response(
        StatusCode::FORBIDDEN,
        &json!({
            "error": format!("Mobile device permission required: {key_str}."),
            "permission": key_str,
        }),
    )
}

fn format_bind_addr(host: &str, port: u16) -> String {
    format!("{}:{port}", format_url_host(host))
}

fn parse_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    if raw.len() < 7 || !raw[..7].eq_ignore_ascii_case("bearer ") {
        return None;
    }
    let tok = raw[7..].trim();
    (!tok.is_empty()).then_some(tok)
}

fn plain_text(status: StatusCode, body: &str) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from(body.to_owned()))
        .unwrap()
}

fn json_response(status: StatusCode, val: &Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(val).unwrap_or_default()))
        .unwrap()
}

fn build_tls_acceptor(cert_pem: &str, key_pem: &str) -> anyhow::Result<TlsAcceptor> {
    ensure_default_crypto_provider();
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| anyhow::anyhow!("Invalid TLS certificate chain PEM: {e}"))?;
    if certs.is_empty() {
        anyhow::bail!("TLS certificate PEM contained no certificates.");
    }
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|e| anyhow::anyhow!("Invalid TLS private key PEM: {e}"))?;

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(cfg)))
}

fn should_enable_open_tunnel(opts: &StartMobileH3ServerOptions, hostname: &str) -> bool {
    if let Some(ref ot) = opts.open_tunnel
        && let Some(explicit) = ot.enabled
    {
        return explicit;
    }
    let env = &opts.runtime.env;
    if env.get("COWORK_OPENTUNNEL_DISABLE").map(String::as_str) == Some("1") {
        return false;
    }
    if env.get("COWORK_OPENTUNNEL_ENABLE").map(String::as_str) == Some("1")
        || opts
            .open_tunnel
            .as_ref()
            .and_then(|o| o.api_url.as_deref())
            .is_some_and(|s| !s.trim().is_empty())
        || env
            .get("COWORK_OPENTUNNEL_URL")
            .is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }
    if env.get("COWORK_RUNTIME_ALLOW_NETWORK").map(String::as_str) == Some("0") {
        return false;
    }
    if !opts.enable_h3 {
        return false;
    }
    let normalized = hostname.trim().to_ascii_lowercase();
    !matches!(normalized.as_str(), "127.0.0.1" | "localhost" | "::1")
}

async fn handle_mobile_request(
    State(st): State<MobileH3RouteState>,
    req: Request<Body>,
) -> Response<Body> {
    let method = req.method().clone();
    let pathname = req.uri().path().to_owned();
    let headers = req.headers().clone();

    if method == Method::GET && pathname == "/health" {
        return json_response(
            StatusCode::OK,
            &json!({
                "ok": true,
                "h3": false,
                "openTunnel": st.open_tunnel_active.load(Ordering::Acquire),
            }),
        );
    }

    if method == Method::GET && pathname == "/ticket" {
        if !crate::security::constant_time_token_eq(parse_bearer_token(&headers), &st.admin_token) {
            return json_response(
                StatusCode::UNAUTHORIZED,
                &json!({ "error": "Unauthorized." }),
            );
        }
        let ticket = st.expected_ticket.read().clone();
        return json_response(StatusCode::OK, &json!({ "ticket": ticket }));
    }

    if method == Method::POST && pathname == "/pair" {
        let Ok(body_bytes) = to_bytes(req.into_body(), MAX_MOBILE_HTTP_BODY_BYTES).await else {
            return json_response(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "Invalid pairing request." }),
            );
        };
        let Ok(raw_body) = serde_json::from_slice::<Value>(&body_bytes) else {
            return json_response(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "Invalid pairing request." }),
            );
        };
        let Some(obj) = raw_body.as_object() else {
            return json_response(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "Invalid pairing request." }),
            );
        };
        let raw_ticket = obj.get("ticket").and_then(Value::as_str).unwrap_or("");
        let nonce = obj.get("nonce").and_then(Value::as_str).unwrap_or("");
        let device_id = obj
            .get("deviceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let identity_pub = obj
            .get("identityPub")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let display_name = obj
            .get("displayName")
            .and_then(Value::as_str)
            .map(str::trim);

        if raw_ticket.is_empty()
            || nonce.is_empty()
            || device_id.is_empty()
            || identity_pub.is_empty()
        {
            return json_response(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "Invalid pairing request." }),
            );
        }

        let Ok(decoded) = decode_cowork_pairing_ticket(raw_ticket) else {
            return json_response(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "Invalid pairing request." }),
            );
        };

        if st.pairing_consumed.load(Ordering::Acquire)
            || decoded.nonce != nonce
            || !verify_h3_pairing_nonce(&st.pairing_session, nonce)
        {
            return json_response(
                StatusCode::UNAUTHORIZED,
                &json!({ "error": "Pairing session expired." }),
            );
        }

        let expected = st.expected_ticket.read().clone();
        if decoded != expected {
            return json_response(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "Invalid pairing request." }),
            );
        }

        if st.pairing_consumed.swap(true, Ordering::AcqRel) {
            return json_response(
                StatusCode::UNAUTHORIZED,
                &json!({ "error": "Pairing session expired." }),
            );
        }

        let session_token = format!("{}{}", Uuid::new_v4(), Uuid::new_v4().simple());
        let Ok(trusted_record) = remember_h3_trusted_device(
            &st.store_root_path,
            device_id,
            identity_pub,
            display_name,
            &session_token,
        )
        .await
        else {
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": "Failed to persist trusted device." }),
            );
        };

        st.device_connections.close(device_id);
        let summary = trusted_record.to_summary();
        let all_summaries: Vec<MobileTrustedDevice> = list_h3_trusted_devices(&st.store_root_path)
            .await
            .into_iter()
            .map(|d| d.to_summary())
            .collect();
        {
            let mut info = st.info.write();
            info.trusted_device = Some(summary.clone());
            info.trusted_devices = all_summaries;
        }

        return json_response(
            StatusCode::OK,
            &json!({
                "sessionToken": session_token,
                "trustedDevice": {
                    "deviceId": trusted_record.device_id,
                    "fingerprint": trusted_record.fingerprint,
                    "displayName": trusted_record.display_name,
                    "lastPairedAt": trusted_record.last_paired_at,
                    "lastConnectedAt": trusted_record.last_connected_at,
                    "permissions": trusted_record.permissions,
                }
            }),
        );
    }

    if pathname == "/rpc" || pathname == "/events" {
        let session_token = parse_bearer_token(&headers);
        let device_id_header = headers
            .get(MOBILE_DEVICE_ID_HEADER)
            .and_then(|v| v.to_str().ok());
        let is_events = method == Method::GET && pathname == "/events";

        let trusted_device = if is_events {
            verify_h3_session_token(
                &st.store_root_path,
                session_token,
                ExpectedDeviceId::Header(device_id_header),
            )
            .await
            .ok()
            .flatten()
        } else {
            find_h3_trusted_device_by_session_token(
                &st.store_root_path,
                session_token,
                ExpectedDeviceId::Header(device_id_header),
            )
            .await
        };

        let Some(trusted_device) = trusted_device else {
            return json_response(
                StatusCode::UNAUTHORIZED,
                &json!({ "error": "Unauthorized." }),
            );
        };

        if method == Method::POST && pathname == "/rpc" {
            let Ok(body_bytes) = to_bytes(req.into_body(), MAX_MOBILE_HTTP_BODY_BYTES).await else {
                return json_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    &json!({ "error": "Payload too large." }),
                );
            };
            let raw_val = serde_json::from_slice::<Value>(&body_bytes).unwrap_or(Value::Null);
            let message = match parse_http_jsonrpc_payload(&raw_val) {
                Ok(m) => m,
                Err(err_msg) => {
                    return json_response(StatusCode::BAD_REQUEST, &json!({ "error": err_msg }));
                }
            };

            let conn = st
                .device_connections
                .get_or_create(&trusted_device.device_id);
            let Some(trusted_device) = refresh_rpc_device_permissions(
                &st,
                session_token,
                device_id_header,
                &trusted_device.device_id,
                &conn.conn_state,
            )
            .await
            else {
                return json_response(
                    StatusCode::UNAUTHORIZED,
                    &json!({ "error": "Unauthorized." }),
                );
            };

            let required = get_required_h3_permissions(&message);
            if let Some(missing) = required
                .into_iter()
                .find(|perm| !perm.is_granted_on(&trusted_device.permissions))
            {
                return permission_required_response(missing);
            }

            // Param-level refusals no grant can lift. A request gets an ordinary JSON-RPC error so
            // the client surfaces it inline (a 403 reads as a missing device permission, which
            // granting would not fix); a notification has no id to answer, so it gets the 403.
            if let Some(denial) = get_h3_request_denial(&message, |cwd, paths| {
                workspace_targets_allowed(&st.runtime, cwd, paths)
            })
            .or_else(|| get_h3_local_source_denial(&st.runtime, &message))
            {
                let error = JsonRpcLiteError::with_data(
                    error_codes::INVALID_REQUEST,
                    denial.message(),
                    json!({ "reason": denial.reason() }),
                );
                if let cowork_protocol::JsonRpcLiteClientMessage::Request(req) = &message {
                    return json_response(
                        StatusCode::OK,
                        &json!(JsonRpcLiteResponse::error(Some(req.id.clone()), error)),
                    );
                }
                return json_response(
                    StatusCode::FORBIDDEN,
                    &json!({ "error": denial.message(), "reason": denial.reason() }),
                );
            }

            let is_request = matches!(
                message,
                cowork_protocol::JsonRpcLiteClientMessage::Request(_)
            );
            match conn.dispatch(message).await {
                Ok(maybe_val) => {
                    if !is_request {
                        return Response::builder()
                            .status(StatusCode::ACCEPTED)
                            .body(Body::empty())
                            .unwrap();
                    }
                    return json_response(StatusCode::OK, &maybe_val.unwrap_or_else(|| json!({})));
                }
                Err(err_msg) => {
                    return json_response(
                        StatusCode::SERVICE_UNAVAILABLE,
                        &json!({ "error": err_msg }),
                    );
                }
            }
        }

        if is_events {
            let sse_stream = st
                .device_connections
                .open_sse_stream(&trusted_device.device_id);
            let sse_stream = match finalize_sse_stream(
                &st,
                &trusted_device,
                session_token,
                device_id_header,
                sse_stream,
            )
            .await
            {
                Ok(stream) => stream,
                Err(SseStreamRejection::Unauthorized) => {
                    return json_response(
                        StatusCode::UNAUTHORIZED,
                        &json!({ "error": "Unauthorized." }),
                    );
                }
                Err(SseStreamRejection::PermissionRevoked(revoked)) => {
                    return permission_required_response(revoked);
                }
            };
            return Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .header(header::CACHE_CONTROL, "no-cache")
                .header(header::CONNECTION, "keep-alive")
                .body(Body::from_stream(sse_stream))
                .unwrap();
        }
    }

    plain_text(StatusCode::NOT_FOUND, "Not found")
}

/// Ticket hosts while an OpenTunnel bridge is attached: the tunnel hostname (reached on the
/// public port) first, then each non-loopback LAN hint pinned to the local listener port as a
/// direct-connection fallback.
fn open_tunnel_host_hints(
    tunnel_hostname: &str,
    base_host_hints: &[String],
    local_port: u16,
) -> Vec<String> {
    let tunnel_norm = tunnel_hostname.to_ascii_lowercase();
    let mut hints = Vec::with_capacity(1 + base_host_hints.len());
    hints.push(tunnel_hostname.to_owned());
    hints.extend(
        base_host_hints
            .iter()
            .filter(|h| {
                let norm = h.trim().to_ascii_lowercase();
                !matches!(norm.as_str(), "127.0.0.1" | "localhost" | "::1") && norm != tunnel_norm
            })
            .map(|h| format!("{}:{local_port}", format_url_host(h))),
    );
    hints
}

/// Builds the HTTP/1+HTTP/2 connection builder with a Tokio timer, HTTP/1 header-read timeout,
/// and HTTP/2 keep-alive pings (`hyper` panics if `header_read_timeout` is configured without a
/// timer).
fn build_mobile_conn_builder(header_read_timeout: Duration) -> AutoConnBuilder<TokioExecutor> {
    let mut builder = AutoConnBuilder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(header_read_timeout);
    builder
        .http2()
        .timer(TokioTimer::new())
        .keep_alive_interval(Some(HTTP2_KEEP_ALIVE_INTERVAL))
        .keep_alive_timeout(HTTP2_KEEP_ALIVE_TIMEOUT);
    builder
}

/// Stream that replays an already-read prefix before delegating reads to `inner`.
struct PrefixedStream<S> {
    prefix: [u8; HTTP2_CLIENT_PREFACE.len()],
    pos: usize,
    len: usize,
    inner: S,
}

impl<S: AsyncRead + Unpin> AsyncRead for PrefixedStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        if this.pos < this.len {
            let available = &this.prefix[this.pos..this.len];
            let to_copy = available.len().min(buf.remaining());
            buf.put_slice(&available[..to_copy]);
            this.pos += to_copy;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PrefixedStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write_vectored(cx, bufs)
    }
}

/// Bounds `AutoConnBuilder`'s initial protocol-sniffing read (`ReadVersion`), which has no timer
/// of its own and would otherwise stall indefinitely on a peer sending 0 bytes or a partial HTTP/2
/// preface. Returns as soon as the bytes diverge from [`HTTP2_CLIENT_PREFACE`] or the full
/// 24-byte preface arrives.
async fn read_http_version_prefix<S>(
    mut stream: S,
    timeout: Duration,
) -> std::io::Result<PrefixedStream<S>>
where
    S: AsyncRead + Unpin,
{
    tokio::time::timeout(timeout, async {
        let mut prefix = [0u8; HTTP2_CLIENT_PREFACE.len()];
        let mut len = 0;
        while len < HTTP2_CLIENT_PREFACE.len() {
            let n = stream.read(&mut prefix[len..]).await?;
            if n == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
            }
            len += n;
            if prefix[..len] != HTTP2_CLIENT_PREFACE[..len] {
                break;
            }
        }
        Ok(PrefixedStream {
            prefix,
            pos: 0,
            len,
            inner: stream,
        })
    })
    .await
    .map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "timed out waiting for HTTP version prefix",
        )
    })?
}

pub async fn start_mobile_h3_server(
    options: StartMobileH3ServerOptions,
) -> anyhow::Result<Arc<MobileH3Server>> {
    let hostname = if options.hostname.trim().is_empty() {
        "0.0.0.0".to_owned()
    } else {
        options.hostname.trim().to_owned()
    };
    let open_tunnel_cfg = options.open_tunnel.clone().unwrap_or_default();
    let open_tunnel_enabled = should_enable_open_tunnel(&options, &hostname);

    let mut open_tunnel_identity = None;
    if open_tunnel_enabled {
        let api_url = open_tunnel_cfg
            .api_url
            .clone()
            .or_else(|| options.runtime.env.get("COWORK_OPENTUNNEL_URL").cloned())
            .or_else(|| options.runtime.env.get("OPENTUNNEL_API_URL").cloned());
        let normalized_api = normalize_api_url(api_url.as_deref());
        match load_or_provision_open_tunnel_identity(OpenTunnelProvisionOptions {
            store_root_path: options.store_root_path.clone(),
            api_url: normalized_api,
            tunnel_name: open_tunnel_cfg.tunnel_name.clone(),
            force_rotate: options.rotate_tls,
            poll_interval: open_tunnel_cfg
                .poll_interval
                .unwrap_or(DEFAULT_CERT_POLL_INTERVAL),
            poll_timeout: open_tunnel_cfg
                .poll_timeout
                .unwrap_or(DEFAULT_CERT_POLL_TIMEOUT),
        })
        .await
        {
            Ok(bundle) => open_tunnel_identity = Some(bundle),
            Err(err) => {
                if open_tunnel_cfg.required {
                    return Err(err);
                }
            }
        }
    }

    let certificate = match &open_tunnel_identity {
        Some(bundle) => bundle.cert.clone(),
        None => {
            load_or_create_persisted_quic_certificate(&options.store_root_path, options.rotate_tls)?
        }
    };

    let tls_acceptor = build_tls_acceptor(&certificate.cert_pem, &certificate.key_pem)?;
    let preferred_port = resolve_persisted_h3_port(&options.store_root_path, options.port);

    let listener = match TcpListener::bind(format_bind_addr(&hostname, preferred_port)).await {
        Ok(l) => l,
        Err(err) if preferred_port > 0 && err.kind() == std::io::ErrorKind::AddrInUse => {
            TcpListener::bind(format_bind_addr(&hostname, 0)).await?
        }
        Err(err) => return Err(err.into()),
    };

    let local_addr = listener.local_addr()?;
    let local_port = local_addr.port();
    persist_h3_listener_port(&options.store_root_path, local_port)?;

    let pairing_session = create_h3_pairing_session(PAIRING_SESSION_LIFETIME_MS);
    let base_host_hints = if options.host_hints.is_empty() {
        vec!["127.0.0.1".to_owned()]
    } else {
        options.host_hints.clone()
    };

    let mut advertised_host_hints = base_host_hints.clone();
    let mut advertised_port = local_port;
    let mut open_tunnel_bridge = None;

    if let Some(ref bundle) = open_tunnel_identity {
        match connect_open_tunnel_bridge(OpenTunnelBridgeOptions {
            api_url: bundle.api_url.clone(),
            tunnel_id: bundle.tunnel_id.clone(),
            token: bundle.token.clone(),
            local_host: bridge_local_host(local_addr.ip()),
            local_port,
            attach_timeout: open_tunnel_cfg
                .attach_timeout
                .unwrap_or(DEFAULT_ATTACH_TIMEOUT),
            reconnect_base_delay: Duration::from_secs(1),
            reconnect_max_delay: Duration::from_secs(30),
        })
        .await
        {
            Ok(bridge) => {
                advertised_host_hints =
                    open_tunnel_host_hints(&bundle.hostname, &base_host_hints, local_port);
                advertised_port = open_tunnel_cfg.public_port.unwrap_or(443);
                open_tunnel_bridge = Some(bridge);
            }
            Err(err) => {
                if open_tunnel_cfg.required {
                    return Err(err);
                }
            }
        }
    }

    let admin_token = format!("{}{}", Uuid::new_v4(), Uuid::new_v4().simple());
    let ticket = CoworkPairingTicket {
        v: 1,
        scheme: CoworkTicketScheme::H3,
        hosts: advertised_host_hints.clone(),
        port: advertised_port,
        cert_sha256: certificate.cert_sha256.clone(),
        spki_sha256: certificate.spki_sha256.clone(),
        identity_pub: certificate.identity_pub.clone(),
        nonce: pairing_session.nonce.clone(),
        expires_at: pairing_session.expires_at,
    };
    let ticket_url = encode_cowork_pairing_ticket(&ticket)?;

    let initial_store = load_h3_pairing_store_state(&options.store_root_path).await;
    let trusted_summaries: Vec<MobileTrustedDevice> = initial_store
        .trusted_devices
        .iter()
        .map(|d| d.to_summary())
        .collect();
    let latest_summary = trusted_summaries.first().cloned();

    let primary_host = advertised_host_hints
        .first()
        .map(String::as_str)
        .unwrap_or("127.0.0.1");
    let url = format!(
        "https://{}:{advertised_port}",
        format_url_host(primary_host)
    );

    let info = Arc::new(RwLock::new(MobileH3ListeningInfo {
        url,
        port: advertised_port,
        host_hints: advertised_host_hints,
        ticket: ticket_url,
        admin_token: admin_token.clone(),
        cert_sha256: certificate.cert_sha256,
        spki_sha256: certificate.spki_sha256,
        identity_pub: certificate.identity_pub,
        nonce: pairing_session.nonce.clone(),
        expires_at: pairing_session.expires_at,
        trusted_device: latest_summary,
        trusted_devices: trusted_summaries,
    }));

    let keepalive = options
        .sse_keepalive_interval
        .unwrap_or(DEFAULT_SSE_KEEPALIVE_INTERVAL);
    let device_connections = H3DeviceConnections::new(Arc::clone(&options.runtime), keepalive);
    let open_tunnel_active = Arc::new(AtomicBool::new(open_tunnel_bridge.is_some()));

    let route_state = MobileH3RouteState {
        runtime: Arc::clone(&options.runtime),
        store_root_path: options.store_root_path.clone(),
        admin_token,
        pairing_session,
        pairing_consumed: Arc::new(AtomicBool::new(false)),
        expected_ticket: Arc::new(RwLock::new(ticket)),
        open_tunnel_active,
        info: Arc::clone(&info),
        device_connections: Arc::clone(&device_connections),
    };

    let router = Router::new()
        .route("/{*path}", any(handle_mobile_request))
        .route("/", any(handle_mobile_request))
        .with_state(route_state);

    let shutdown = ShutdownCoordinator::new();
    let accept_shutdown = shutdown.clone();
    let conn_permits = Arc::new(Semaphore::new(MAX_CONCURRENT_MOBILE_CONNECTIONS));
    let accept_task = tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                _ = accept_shutdown.cancelled() => break,
                res = listener.accept() => res,
            };
            let Ok((tcp_stream, _)) = accepted else {
                continue;
            };
            let Ok(permit) = Arc::clone(&conn_permits).try_acquire_owned() else {
                drop(tcp_stream);
                continue;
            };
            let acceptor = tls_acceptor.clone();
            let app = router.clone();
            let conn_shutdown = accept_shutdown.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let Ok(Ok(tls_stream)) =
                    tokio::time::timeout(Duration::from_secs(10), acceptor.accept(tcp_stream))
                        .await
                else {
                    return;
                };
                let prefixed = tokio::select! {
                    _ = conn_shutdown.cancelled() => return,
                    res = read_http_version_prefix(tls_stream, HTTP1_HEADER_READ_TIMEOUT) => res,
                };
                let Ok(stream) = prefixed else {
                    return;
                };
                let io = TokioIo::new(stream);
                let svc = TowerToHyperService::new(app);
                let builder = build_mobile_conn_builder(HTTP1_HEADER_READ_TIMEOUT);
                let conn = builder.serve_connection(io, svc);
                tokio::pin!(conn);
                tokio::select! {
                    _ = conn_shutdown.cancelled() => {
                        conn.as_mut().graceful_shutdown();
                        let _ = tokio::time::timeout(Duration::from_secs(1), &mut conn).await;
                    }
                    _ = &mut conn => {}
                }
            });
        }
    });

    Ok(Arc::new(MobileH3Server {
        info,
        local_port,
        store_root_path: options.store_root_path,
        device_connections,
        open_tunnel_bridge: Mutex::new(open_tunnel_bridge),
        shutdown,
        accept_task: Mutex::new(Some(accept_task)),
    }))
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use super::*;

    #[test]
    fn bridge_dials_the_bound_address_or_loopback_of_the_same_family() {
        assert_eq!(
            bridge_local_host(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
            "127.0.0.1"
        );
        assert_eq!(bridge_local_host(IpAddr::V6(Ipv6Addr::UNSPECIFIED)), "::1");
        assert_eq!(
            bridge_local_host(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))),
            "192.168.1.20"
        );
        let lan_v6: Ipv6Addr = "fd00::20".parse().unwrap();
        assert_eq!(bridge_local_host(IpAddr::V6(lan_v6)), "fd00::20");
        // The host is a bare literal that `TcpStream::connect((host, port))` resolves directly.
        use std::net::ToSocketAddrs;
        for host in ["127.0.0.1", "::1", "fd00::20"] {
            assert!(
                (host, 443).to_socket_addrs().unwrap().next().is_some(),
                "{host}"
            );
        }
    }

    /// LAN hints resolved from a Windows adapter list survive into the OpenTunnel ticket as
    /// direct-connection fallbacks; only loopback hints are dropped.
    #[test]
    fn open_tunnel_ticket_hosts_keep_lan_fallbacks() {
        let base = crate::startup::resolve_listening_hints_from_interfaces(
            "0.0.0.0",
            &[
                crate::startup::InterfaceAddrInfo {
                    address: "127.0.0.1".into(),
                    is_ipv6: false,
                    internal: true,
                },
                crate::startup::InterfaceAddrInfo {
                    address: "192.168.1.23".into(),
                    is_ipv6: false,
                    internal: false,
                },
                crate::startup::InterfaceAddrInfo {
                    address: "2001:db8::23".into(),
                    is_ipv6: true,
                    internal: false,
                },
            ],
        );
        assert_eq!(base, vec!["192.168.1.23", "2001:db8::23", "127.0.0.1"]);
        assert_eq!(
            open_tunnel_host_hints("tun_1.opentunnel.xyz", &base, 50_123),
            vec![
                "tun_1.opentunnel.xyz",
                "192.168.1.23:50123",
                "[2001:db8::23]:50123",
            ]
        );
        assert_eq!(
            open_tunnel_host_hints("tun_1.opentunnel.xyz", &["127.0.0.1".to_owned()], 50_123),
            vec!["tun_1.opentunnel.xyz"]
        );
    }

    #[test]
    fn connection_semaphore_caps_at_max_concurrent_connections() {
        let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_MOBILE_CONNECTIONS));
        let mut held = Vec::with_capacity(MAX_CONCURRENT_MOBILE_CONNECTIONS);
        for _ in 0..MAX_CONCURRENT_MOBILE_CONNECTIONS {
            held.push(Arc::clone(&sem).try_acquire_owned().unwrap());
        }
        assert!(Arc::clone(&sem).try_acquire_owned().is_err());
        held.pop();
        assert!(Arc::clone(&sem).try_acquire_owned().is_ok());
    }

    #[tokio::test]
    async fn mobile_conn_builder_closes_stalled_http1_headers() {
        use tokio::io::AsyncWriteExt;

        let (mut client, server) = tokio::io::duplex(64);
        client.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
        let app: Router = Router::new().route("/", any(|| async { "ok" }));
        let builder = build_mobile_conn_builder(Duration::from_millis(50));
        let res = tokio::time::timeout(
            Duration::from_secs(2),
            builder.serve_connection(TokioIo::new(server), TowerToHyperService::new(app)),
        )
        .await
        .expect("header read timeout should close stalled HTTP/1 connection");
        assert!(res.is_err());
        drop(client);
    }

    #[tokio::test]
    async fn read_http_version_prefix_times_out_on_stalled_zero_byte_and_partial_h2_streams() {
        use tokio::io::AsyncWriteExt;

        for (label, initial) in [
            ("zero-byte", &b""[..]),
            ("single-h2-byte", &b"P"[..]),
            ("partial-h2-preface", &b"PRI * HTTP/2.0"[..]),
        ] {
            let (mut client, server) = tokio::io::duplex(64);
            if !initial.is_empty() {
                client.write_all(initial).await.unwrap();
            }
            let res = tokio::time::timeout(
                Duration::from_secs(2),
                read_http_version_prefix(server, Duration::from_millis(50)),
            )
            .await
            .unwrap_or_else(|_| panic!("{label}: prefix read should time out promptly"));
            let Err(err) = res else {
                panic!("{label}: expected timeout error, got prefixed stream");
            };
            assert_eq!(err.kind(), std::io::ErrorKind::TimedOut, "{label}");
            let mut buf = [0u8; 8];
            let eof = tokio::time::timeout(Duration::from_secs(1), client.read(&mut buf))
                .await
                .unwrap_or_else(|_| panic!("{label}: server stream should drop on timeout"))
                .unwrap();
            assert_eq!(eof, 0, "{label}: expected EOF after dropped server stream");
        }
    }

    #[tokio::test]
    async fn read_http_version_prefix_replays_h2_preface_and_serves_http1() {
        use tokio::io::AsyncWriteExt;

        // Immediate EOF fails closed without waiting for the timeout.
        let (client, server) = tokio::io::duplex(64);
        drop(client);
        let eof_res = tokio::time::timeout(
            Duration::from_secs(1),
            read_http_version_prefix(server, Duration::from_secs(5)),
        )
        .await
        .expect("EOF should return immediately");
        let Err(err) = eof_res else {
            panic!("expected UnexpectedEof");
        };
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);

        // Full HTTP/2 preface stops at 24 bytes and replays cleanly in small reads before inner.
        let (mut client, server) = tokio::io::duplex(64);
        let mut payload = HTTP2_CLIENT_PREFACE.to_vec();
        payload.extend_from_slice(b"extra");
        client.write_all(&payload).await.unwrap();
        drop(client);
        let h2_res = read_http_version_prefix(server, Duration::from_secs(1)).await;
        let Ok(mut prefixed) = h2_res else {
            panic!("expected full HTTP/2 preface to succeed");
        };
        assert_eq!(prefixed.len, HTTP2_CLIENT_PREFACE.len());
        let mut out = Vec::new();
        let mut chunk = [0u8; 5];
        loop {
            let n = prefixed.read(&mut chunk).await.unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..n]);
        }
        assert_eq!(out, payload);

        // HTTP/1 request diverges on the first byte and serves cleanly through AutoConnBuilder.
        let (mut client, server) = tokio::io::duplex(1024);
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let h1_res = read_http_version_prefix(server, Duration::from_secs(1)).await;
        let Ok(prefixed) = h1_res else {
            panic!("expected HTTP/1 prefix to succeed");
        };
        let app: Router = Router::new().route("/", any(|| async { "ok" }));
        let builder = build_mobile_conn_builder(Duration::from_secs(1));
        let (serve_res, resp) = tokio::join!(
            tokio::time::timeout(
                Duration::from_secs(2),
                builder.serve_connection(TokioIo::new(prefixed), TowerToHyperService::new(app)),
            ),
            async {
                let mut buf = Vec::new();
                tokio::time::timeout(Duration::from_secs(2), client.read_to_end(&mut buf))
                    .await
                    .expect("HTTP/1 response should complete")
                    .unwrap();
                buf
            }
        );
        serve_res.expect("serve_connection should finish").unwrap();
        let resp_text = String::from_utf8(resp).unwrap();
        assert!(resp_text.starts_with("HTTP/1.1 200 OK\r\n"), "{resp_text}");
        assert!(resp_text.ends_with("\r\n\r\nok"), "{resp_text}");
    }

    async fn test_route_state(root: &std::path::Path) -> (MobileH3RouteState, ShutdownCoordinator) {
        use std::collections::HashMap;

        use cowork_storage::{SessionDb, SessionDbOptions, ThreadJournal};

        let session_db = Arc::new(
            SessionDb::open(SessionDbOptions {
                root_dir: root.to_path_buf(),
                db_path: Some(root.join("sessions.db")),
                sessions_dir: root.join("sessions"),
                busy_timeout_ms: None,
            })
            .await
            .expect("open session db"),
        );
        let journal = Arc::new(ThreadJournal::new(Arc::clone(&session_db)));
        let runtime = Arc::new(ServerRuntimeState::new(
            root.join("workspace"),
            root.join("home"),
            root.join("builtin"),
            HashMap::new(),
            false,
            session_db,
            journal,
            None,
            None,
            None,
            false,
            16,
        ));
        let pairing_session = create_h3_pairing_session(PAIRING_SESSION_LIFETIME_MS);
        let ticket = CoworkPairingTicket {
            v: 1,
            scheme: CoworkTicketScheme::H3,
            hosts: vec!["127.0.0.1".to_owned()],
            port: 443,
            cert_sha256: "a".repeat(64),
            spki_sha256: "b".repeat(43),
            identity_pub: "c".repeat(43),
            nonce: pairing_session.nonce.clone(),
            expires_at: pairing_session.expires_at,
        };
        let info = Arc::new(RwLock::new(MobileH3ListeningInfo {
            url: String::new(),
            port: 0,
            host_hints: Vec::new(),
            ticket: String::new(),
            admin_token: "admin".to_owned(),
            cert_sha256: "a".repeat(64),
            spki_sha256: "b".repeat(43),
            identity_pub: "c".repeat(43),
            nonce: pairing_session.nonce.clone(),
            expires_at: pairing_session.expires_at,
            trusted_device: None,
            trusted_devices: Vec::new(),
        }));
        let device_connections =
            H3DeviceConnections::new(Arc::clone(&runtime), Duration::from_secs(3600));
        let state = MobileH3RouteState {
            runtime,
            store_root_path: root.join("store"),
            admin_token: "admin".to_owned(),
            pairing_session,
            pairing_consumed: Arc::new(AtomicBool::new(false)),
            expected_ticket: Arc::new(RwLock::new(ticket)),
            open_tunnel_active: Arc::new(AtomicBool::new(false)),
            info,
            device_connections,
        };
        (state, ShutdownCoordinator::new())
    }

    #[tokio::test]
    async fn stop_aborts_unresponsive_accept_task_on_timeout() {
        let tmp = tempfile::tempdir().unwrap();
        let (st, shutdown) = test_route_state(tmp.path()).await;
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        let accept_task = tokio::spawn(async move {
            let _guard = done_tx;
            std::future::pending::<()>().await;
        });
        let server = MobileH3Server {
            info: st.info,
            local_port: 0,
            store_root_path: st.store_root_path,
            device_connections: st.device_connections,
            open_tunnel_bridge: Mutex::new(None),
            shutdown,
            accept_task: Mutex::new(Some(accept_task)),
        };

        server.stop_with_timeout(Duration::from_millis(30)).await;
        assert!(server.shutdown.is_triggered());
        tokio::time::timeout(Duration::from_secs(1), done_rx)
            .await
            .expect("timed-out accept task must be aborted promptly")
            .unwrap_err();
    }

    #[test]
    fn revoked_stream_permission_flags_only_downgraded_stream_grants() {
        let none = MobileDevicePermissions::default();
        let all_stream = MobileDevicePermissions {
            conversations: true,
            workspace_settings: true,
            turns: true,
            ..Default::default()
        };
        assert_eq!(revoked_stream_permission(&none, &none), None);
        assert_eq!(revoked_stream_permission(&none, &all_stream), None);
        assert_eq!(
            revoked_stream_permission(
                &all_stream,
                &MobileDevicePermissions {
                    turns: false,
                    ..all_stream.clone()
                }
            ),
            None
        );
        assert_eq!(
            revoked_stream_permission(
                &all_stream,
                &MobileDevicePermissions {
                    conversations: false,
                    ..all_stream.clone()
                }
            ),
            Some(MobilePermissionKey::Conversations)
        );
        assert_eq!(
            revoked_stream_permission(
                &all_stream,
                &MobileDevicePermissions {
                    workspace_settings: false,
                    ..all_stream
                }
            ),
            Some(MobilePermissionKey::WorkspaceSettings)
        );
    }

    #[tokio::test]
    async fn rpc_permission_refresh_prevents_stale_reelevation_on_existing_connection() {
        let tmp = tempfile::tempdir().unwrap();
        let (st, _) = test_route_state(tmp.path()).await;
        remember_h3_trusted_device(&st.store_root_path, "phone-1", "pub-1", None, "tok-1")
            .await
            .unwrap();
        let grant_patch = json!({
            "conversations": true,
            "turns": true,
            "workspaceSettings": true
        })
        .as_object()
        .unwrap()
        .clone();
        let granted =
            update_h3_trusted_device_permissions(&st.store_root_path, "phone-1", &grant_patch)
                .await
                .unwrap()
                .unwrap();

        let (conn, created) = st.device_connections.get_or_create_tracked("phone-1");
        assert!(created);
        apply_trusted_device_permissions(&st.runtime, &conn.conn_state, &granted);
        assert!(conn.conn_state.task_mutation_allowed());

        // Concurrent downgrade of `turns` on an already-existing connection (`created == false`).
        let revoke_turns = json!({ "turns": false }).as_object().unwrap().clone();
        update_h3_trusted_device_permissions(&st.store_root_path, "phone-1", &revoke_turns)
            .await
            .unwrap()
            .unwrap();
        let (reused, created_again) = st.device_connections.get_or_create_tracked("phone-1");
        assert!(!created_again);
        assert!(Arc::ptr_eq(&conn, &reused));

        let fresh = refresh_rpc_device_permissions(
            &st,
            Some("tok-1"),
            Some("phone-1"),
            "phone-1",
            &reused.conn_state,
        )
        .await
        .expect("device should remain trusted");
        assert!(!fresh.permissions.turns);
        assert!(reused.conn_state.task_read_allowed());
        assert!(!reused.conn_state.task_mutation_allowed());

        // Concurrent device revocation closes the existing connection and returns `None`.
        forget_h3_trusted_device(&st.store_root_path, "phone-1")
            .await
            .unwrap();
        assert!(
            refresh_rpc_device_permissions(
                &st,
                Some("tok-1"),
                Some("phone-1"),
                "phone-1",
                &reused.conn_state,
            )
            .await
            .is_none()
        );
        assert!(!st.device_connections.is_current("phone-1", &reused));
        st.device_connections.close_all();
    }

    #[tokio::test]
    async fn finalize_sse_stream_rejects_concurrent_downgrade_and_revocation() {
        let tmp = tempfile::tempdir().unwrap();
        let (st, _) = test_route_state(tmp.path()).await;
        remember_h3_trusted_device(&st.store_root_path, "phone-1", "pub-1", None, "tok-1")
            .await
            .unwrap();
        let grant_patch = json!({
            "conversations": true,
            "workspaceSettings": true,
            "turns": true
        })
        .as_object()
        .unwrap()
        .clone();
        let granted =
            update_h3_trusted_device_permissions(&st.store_root_path, "phone-1", &grant_patch)
                .await
                .unwrap()
                .unwrap();

        // Downgrading `turns` alone keeps the stream open but applies the fresh flags.
        let revoke_turns = json!({ "turns": false }).as_object().unwrap().clone();
        let after_turns =
            update_h3_trusted_device_permissions(&st.store_root_path, "phone-1", &revoke_turns)
                .await
                .unwrap()
                .unwrap();
        let stream = st.device_connections.open_sse_stream("phone-1");
        let Ok(stream) =
            finalize_sse_stream(&st, &granted, Some("tok-1"), Some("phone-1"), stream).await
        else {
            panic!("revoking turns alone must not reject SSE stream");
        };
        assert!(stream.conn_state().task_read_allowed());
        assert!(!stream.conn_state().task_mutation_allowed());
        assert!(
            st.runtime
                .is_workspace_control_events_allowed(&stream.conn_state().connection_id)
        );
        drop(stream);

        // Concurrent `workspaceSettings` revocation drops the stream and reports 403 reason.
        let revoke_ws = json!({ "workspaceSettings": false })
            .as_object()
            .unwrap()
            .clone();
        let after_ws =
            update_h3_trusted_device_permissions(&st.store_root_path, "phone-1", &revoke_ws)
                .await
                .unwrap()
                .unwrap();
        let stream = st.device_connections.open_sse_stream("phone-1");
        let conn = st.device_connections.get_or_create("phone-1");
        let Err(reason) =
            finalize_sse_stream(&st, &after_turns, Some("tok-1"), Some("phone-1"), stream).await
        else {
            panic!("expected workspaceSettings revocation to reject SSE stream");
        };
        assert_eq!(
            reason,
            SseStreamRejection::PermissionRevoked(MobilePermissionKey::WorkspaceSettings)
        );
        assert!(!st.device_connections.is_current("phone-1", &conn));

        // Concurrent `conversations` revocation drops the stream and reports 403 reason.
        let revoke_conv = json!({ "conversations": false })
            .as_object()
            .unwrap()
            .clone();
        let after_conv =
            update_h3_trusted_device_permissions(&st.store_root_path, "phone-1", &revoke_conv)
                .await
                .unwrap()
                .unwrap();
        let stream = st.device_connections.open_sse_stream("phone-1");
        let conn = st.device_connections.get_or_create("phone-1");
        let Err(reason) =
            finalize_sse_stream(&st, &after_ws, Some("tok-1"), Some("phone-1"), stream).await
        else {
            panic!("expected conversations revocation to reject SSE stream");
        };
        assert_eq!(
            reason,
            SseStreamRejection::PermissionRevoked(MobilePermissionKey::Conversations)
        );
        assert!(!st.device_connections.is_current("phone-1", &conn));

        // Concurrent device revocation drops the stream and reports 401.
        forget_h3_trusted_device(&st.store_root_path, "phone-1")
            .await
            .unwrap();
        let stream = st.device_connections.open_sse_stream("phone-1");
        let conn = st.device_connections.get_or_create("phone-1");
        let Err(reason) =
            finalize_sse_stream(&st, &after_conv, Some("tok-1"), Some("phone-1"), stream).await
        else {
            panic!("expected device revocation to reject SSE stream");
        };
        assert_eq!(reason, SseStreamRejection::Unauthorized);
        assert!(!st.device_connections.is_current("phone-1", &conn));
        st.device_connections.close_all();
    }
}
