use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use chrono::Utc;
use cowork_config::sync::{Mutex, RwLock};
use cowork_config::{ensure_private_dir_sync, write_text_file_atomic};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use url::Url;

use crate::mobile_h3::cert::{
    CERT_RENEWAL_BUFFER_MS, EphemeralQuicCertificate, certificate_from_pem, generate_p256_csr_pem,
    resolve_h3_pairing_store_dir,
};
use crate::mobile_h3::pairing_store::read_regular_file_bounded;
use crate::observability::is_strict_loopback_url;

pub const DEFAULT_OPENTUNNEL_API_URL: &str = "https://opentunnel.xyz";
const OPENTUNNEL_IDENTITY_FILE_NAME: &str = "opentunnel-identity.json";
const MAX_OPENTUNNEL_IDENTITY_BYTES: u64 = 1024 * 1024;
const MAX_OPENTUNNEL_RESPONSE_BYTES: usize = 1024 * 1024;
const OPENTUNNEL_HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const OPENTUNNEL_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_CERT_POLL_INTERVAL: Duration = Duration::from_secs(1);
pub const DEFAULT_CERT_POLL_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_ATTACH_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_HEARTBEAT_MS: u64 = 15_000;
/// Concurrent multiplexed connections advertised in `attach` (`client.max_conns`) and enforced
/// on inbound `open` frames.
pub(crate) const OPEN_TUNNEL_MAX_CONNS: usize = 256;
/// `reset` code sent for an `open` beyond [`OPEN_TUNNEL_MAX_CONNS`].
const OPEN_TUNNEL_CONN_LIMIT_CODE: &str = "conn_limit";
/// `reset` code sent when a multiplexed connection's inbound write queue overflows.
const OPEN_TUNNEL_BACKPRESSURE_CODE: &str = "backpressure";
/// Per-connection bounded queue capacity for inbound mux write commands.
const OPEN_TUNNEL_CMD_QUEUE_CAPACITY: usize = 256;
/// Bounded outbound WebSocket frame queue capacity shared by the bridge session.
const OPEN_TUNNEL_WS_OUT_CAPACITY: usize = 512;
/// Maximum time the WebSocket reader loop waits to enqueue a control frame when `ws_out_tx` is
/// full before closing the bridge session.
const OPEN_TUNNEL_WS_SEND_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn ensure_default_crypto_provider() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

#[derive(Debug, Clone, Default)]
pub struct OpenTunnelServerConfig {
    pub enabled: Option<bool>,
    pub required: bool,
    pub api_url: Option<String>,
    pub tunnel_name: Option<String>,
    pub public_port: Option<u16>,
    pub poll_interval: Option<Duration>,
    pub poll_timeout: Option<Duration>,
    pub attach_timeout: Option<Duration>,
}

#[derive(Debug, Clone)]
pub struct OpenTunnelProvisionOptions {
    pub store_root_path: PathBuf,
    pub api_url: String,
    pub tunnel_name: Option<String>,
    pub force_rotate: bool,
    pub poll_interval: Duration,
    pub poll_timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenTunnelCertificateBundle {
    pub cert: EphemeralQuicCertificate,
    pub tunnel_id: String,
    pub hostname: String,
    pub token: String,
    pub api_url: String,
}

#[derive(Debug, Clone)]
pub struct OpenTunnelBridgeOptions {
    pub api_url: String,
    pub tunnel_id: String,
    pub token: String,
    pub local_host: String,
    pub local_port: u16,
    pub attach_timeout: Duration,
    pub reconnect_base_delay: Duration,
    pub reconnect_max_delay: Duration,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedOpenTunnelIdentity {
    version: u8,
    api_url: String,
    id: String,
    hostname: String,
    token: String,
    private_key_pem: String,
    certificate_pem: String,
    chain_pem: String,
    expiry: i64,
}

pub fn normalize_api_url(raw: Option<&str>) -> String {
    let trimmed = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_OPENTUNNEL_API_URL);
    trimmed.trim_end_matches('/').to_owned()
}

fn validate_open_tunnel_api_url(raw: &str) -> anyhow::Result<Url> {
    let reject = || {
        anyhow::anyhow!(
            "Invalid OpenTunnel API URL (must use https:// or loopback http:// without userinfo, query, or fragment)."
        )
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(reject());
    }
    let parsed = Url::parse(trimmed).map_err(|_| reject())?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(reject());
    }
    let allowed = match parsed.scheme() {
        "https" => parsed.has_host(),
        "http" => is_strict_loopback_url(&parsed),
        _ => false,
    };
    if !allowed {
        return Err(reject());
    }
    Ok(parsed)
}

fn build_open_tunnel_http_client(no_proxy: bool) -> Result<reqwest::Client, reqwest::Error> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(OPENTUNNEL_HTTP_CONNECT_TIMEOUT)
        .timeout(OPENTUNNEL_HTTP_TIMEOUT);
    if no_proxy {
        builder = builder.no_proxy();
    }
    builder.build()
}

async fn read_open_tunnel_json_bounded(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> anyhow::Result<Value> {
    if resp
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        anyhow::bail!("OpenTunnel response exceeded {max_bytes}-byte limit.");
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if chunk.len() > max_bytes.saturating_sub(buf.len()) {
            anyhow::bail!("OpenTunnel response exceeded {max_bytes}-byte limit.");
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&buf)?)
}

fn to_websocket_base_url(api_url: &str) -> String {
    if let Some(rest) = api_url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = api_url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        api_url.to_owned()
    }
}

fn resolve_identity_path(store_root: &Path) -> PathBuf {
    resolve_h3_pairing_store_dir(store_root).join(OPENTUNNEL_IDENTITY_FILE_NAME)
}

fn encode_path_segment(seg: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(seg.len());
    for &b in seg.as_bytes() {
        if b.is_ascii_alphanumeric() {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn bundle_from_identity(
    identity: &PersistedOpenTunnelIdentity,
) -> anyhow::Result<OpenTunnelCertificateBundle> {
    let full_chain_pem = if identity.chain_pem.trim().is_empty() {
        format!("{}\n", identity.certificate_pem.trim())
    } else {
        format!(
            "{}\n{}\n",
            identity.certificate_pem.trim(),
            identity.chain_pem.trim()
        )
    };
    let cert = certificate_from_pem(&full_chain_pem, &identity.private_key_pem)?;
    Ok(OpenTunnelCertificateBundle {
        cert,
        tunnel_id: identity.id.clone(),
        hostname: identity.hostname.clone(),
        token: identity.token.clone(),
        api_url: identity.api_url.clone(),
    })
}

fn read_persisted_identity(
    store_root: &Path,
    expected_api_url: &str,
) -> Option<OpenTunnelCertificateBundle> {
    let raw = read_regular_file_bounded(
        &resolve_identity_path(store_root),
        MAX_OPENTUNNEL_IDENTITY_BYTES,
    )
    .ok()?;
    let identity: PersistedOpenTunnelIdentity = serde_json::from_str(&raw).ok()?;
    if identity.version != 1
        || identity.api_url != expected_api_url
        || identity.id.trim().is_empty()
        || identity.hostname.trim().is_empty()
        || identity.token.trim().is_empty()
        || identity.private_key_pem.trim().is_empty()
        || identity.certificate_pem.trim().is_empty()
    {
        return None;
    }
    let now_ms = Utc::now().timestamp_millis();
    if identity.expiry.saturating_sub(now_ms) <= CERT_RENEWAL_BUFFER_MS {
        return None;
    }
    bundle_from_identity(&identity).ok()
}

fn write_persisted_identity(
    store_root: &Path,
    identity: &PersistedOpenTunnelIdentity,
) -> anyhow::Result<()> {
    let dir = resolve_h3_pairing_store_dir(store_root);
    ensure_private_dir_sync(&dir)?;
    let path = resolve_identity_path(store_root);
    let serialized = serde_json::to_string_pretty(identity)?;
    write_text_file_atomic(&path, &serialized, Some(0o600))?;
    Ok(())
}

async fn clear_persisted_identity(
    store_root: &Path,
    override_api_url: Option<&str>,
    http: &reqwest::Client,
) {
    let path = resolve_identity_path(store_root);
    if let Ok(raw) = read_regular_file_bounded(&path, MAX_OPENTUNNEL_IDENTITY_BYTES)
        && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
    {
        let id = parsed
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let token = parsed
            .get("token")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let stored_api = parsed.get("apiUrl").and_then(Value::as_str);
        if !id.is_empty() && !token.is_empty() {
            let api = normalize_api_url(override_api_url.or(stored_api));
            if let Ok(parsed_api) = validate_open_tunnel_api_url(&api) {
                let validated_api = parsed_api.as_str().trim_end_matches('/');
                let url = format!("{validated_api}/api/tunnel/{}", encode_path_segment(id));
                let _ = http.delete(url).bearer_auth(token).send().await;
            }
        }
    }
    let _ = std::fs::remove_file(&path);
}

pub fn create_open_tunnel_csr(hostname: &str) -> anyhow::Result<(String, String)> {
    let trimmed = hostname.trim();
    if trimmed.is_empty() {
        anyhow::bail!("OpenTunnel CSR hostname cannot be empty.");
    }
    let sans = if trimmed.parse::<std::net::IpAddr>().is_ok() {
        vec![trimmed.to_owned()]
    } else {
        vec![trimmed.to_owned(), format!("*.{trimmed}")]
    };
    generate_p256_csr_pem(trimmed, &sans)
}

pub fn encode_open_tunnel_binary_frame(conn: u32, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&conn.to_be_bytes());
    frame.extend_from_slice(payload);
    frame
}

pub fn decode_open_tunnel_binary_frame(raw: &[u8]) -> Option<(u32, &[u8])> {
    if raw.len() < 4 {
        return None;
    }
    let conn = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
    Some((conn, &raw[4..]))
}

pub async fn load_or_provision_open_tunnel_identity(
    options: OpenTunnelProvisionOptions,
) -> anyhow::Result<OpenTunnelCertificateBundle> {
    ensure_default_crypto_provider();
    let normalized = normalize_api_url(Some(&options.api_url));
    let parsed_api_url = validate_open_tunnel_api_url(&normalized)?;
    let api_url = parsed_api_url.as_str().trim_end_matches('/').to_owned();
    let http = build_open_tunnel_http_client(is_strict_loopback_url(&parsed_api_url))?;

    if options.force_rotate {
        clear_persisted_identity(&options.store_root_path, Some(&api_url), &http).await;
    } else if let Some(existing) = read_persisted_identity(&options.store_root_path, &api_url) {
        return Ok(existing);
    }

    let create_res = http
        .post(format!("{api_url}/api/tunnel"))
        .json(&json!({
            "name": options.tunnel_name.as_deref().unwrap_or("cowork"),
        }))
        .send()
        .await?;
    if !create_res.status().is_success() {
        anyhow::bail!(
            "OpenTunnel creation failed with HTTP {}.",
            create_res.status().as_u16()
        );
    }
    let created = read_open_tunnel_json_bounded(create_res, MAX_OPENTUNNEL_RESPONSE_BYTES).await?;
    let tunnel_id = created
        .pointer("/tunnel/id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let hostname = created
        .pointer("/tunnel/hostname")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let token = created
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    if tunnel_id.is_empty() || hostname.is_empty() || token.is_empty() {
        anyhow::bail!("OpenTunnel creation response was missing tunnel id, hostname, or token.");
    }

    let (csr_pem, private_key_pem) = create_open_tunnel_csr(&hostname)?;
    let cert_url = format!(
        "{api_url}/api/tunnel/{}/certificate",
        encode_path_segment(&tunnel_id)
    );
    let bind_res = http
        .post(&cert_url)
        .bearer_auth(&token)
        .json(&json!({ "csr": csr_pem }))
        .send()
        .await?;
    if !bind_res.status().is_success() {
        anyhow::bail!(
            "OpenTunnel certificate binding failed with HTTP {}.",
            bind_res.status().as_u16()
        );
    }

    let mut cert_status =
        match read_open_tunnel_json_bounded(bind_res, MAX_OPENTUNNEL_RESPONSE_BYTES).await {
            Ok(value) => value,
            Err(err) if err.is::<serde_json::Error>() => json!({}),
            Err(err) => return Err(err),
        };
    let poll_interval = options.poll_interval.max(Duration::from_millis(10));
    let poll_timeout = options.poll_timeout.max(poll_interval);
    let started = Instant::now();

    while cert_status.pointer("/state/type").and_then(Value::as_str) != Some("ready") {
        if cert_status.pointer("/state/type").and_then(Value::as_str) == Some("failed") {
            let err_msg = cert_status
                .pointer("/state/error")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            anyhow::bail!("OpenTunnel certificate issuance failed: {err_msg}.");
        }
        if started.elapsed() >= poll_timeout {
            anyhow::bail!("Timed out waiting for OpenTunnel certificate issuance.");
        }
        tokio::time::sleep(poll_interval).await;
        let poll_res = http.get(&cert_url).bearer_auth(&token).send().await?;
        if !poll_res.status().is_success() {
            anyhow::bail!(
                "OpenTunnel certificate poll failed with HTTP {}.",
                poll_res.status().as_u16()
            );
        }
        cert_status =
            read_open_tunnel_json_bounded(poll_res, MAX_OPENTUNNEL_RESPONSE_BYTES).await?;
    }

    let certificate_pem = cert_status
        .pointer("/state/certificate")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let chain_pem = cert_status
        .pointer("/state/chain")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let expiry = cert_status
        .pointer("/state/expiry")
        .and_then(Value::as_i64)
        .unwrap_or(0);

    let identity = PersistedOpenTunnelIdentity {
        version: 1,
        api_url,
        id: tunnel_id,
        hostname,
        token,
        private_key_pem,
        certificate_pem,
        chain_pem,
        expiry,
    };
    write_persisted_identity(&options.store_root_path, &identity)?;
    bundle_from_identity(&identity)
}

enum MuxWriteCmd {
    Data(Vec<u8>),
    End,
    Reset,
}

struct ActiveMuxConn {
    token: u64,
    cmd_tx: mpsc::Sender<MuxWriteCmd>,
    task: JoinHandle<()>,
}

/// Aborts a spawned task when dropped so auxiliary tasks never outlive their owner on abort.
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Drains, resets, and aborts all active multiplexed connections when dropped so cancelling
/// `run_single_bridge_session` (for example via `supervisor_task.abort()`) never leaks mux tasks.
struct ActiveConnsAbortGuard(Arc<Mutex<HashMap<u32, ActiveMuxConn>>>);

impl Drop for ActiveConnsAbortGuard {
    fn drop(&mut self) {
        let drained: Vec<ActiveMuxConn> = self.0.lock().drain().map(|(_, v)| v).collect();
        for entry in drained {
            let _ = entry.cmd_tx.try_send(MuxWriteCmd::Reset);
            entry.task.abort();
        }
    }
}

fn encode_reset_frame(conn_id: u32, code: &str) -> WsMessage {
    WsMessage::Text(
        serde_json::to_string(&json!({
            "type": "reset",
            "conn": conn_id,
            "code": code
        }))
        .unwrap_or_default()
        .into(),
    )
}

pub struct OpenTunnelBridgeHandle {
    session: Arc<RwLock<String>>,
    routes: Arc<RwLock<Vec<String>>>,
    stopped: Arc<AtomicBool>,
    stop_notify: Arc<Notify>,
    supervisor_task: JoinHandle<()>,
}

impl OpenTunnelBridgeHandle {
    pub fn session(&self) -> String {
        self.session.read().clone()
    }

    pub fn routes(&self) -> Vec<String> {
        self.routes.read().clone()
    }

    pub async fn stop(self) {
        self.stop_with_timeout(Duration::from_secs(3)).await;
    }

    async fn stop_with_timeout(self, timeout: Duration) {
        self.stopped.store(true, Ordering::SeqCst);
        self.stop_notify.notify_waiters();
        let mut supervisor_task = self.supervisor_task;
        if tokio::time::timeout(timeout, &mut supervisor_task)
            .await
            .is_err()
        {
            supervisor_task.abort();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_local_tcp_mux_conn(
    conn_id: u32,
    conn_token: u64,
    local_host: String,
    local_port: u16,
    ws_out_tx: mpsc::Sender<WsMessage>,
    active_conns: Arc<Mutex<HashMap<u32, ActiveMuxConn>>>,
    mut cmd_rx: mpsc::Receiver<MuxWriteCmd>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let tcp = match TcpStream::connect((local_host.as_str(), local_port)).await {
            Ok(s) => s,
            Err(_) => {
                let removed = {
                    let mut map = active_conns.lock();
                    if map.get(&conn_id).is_some_and(|e| e.token == conn_token) {
                        map.remove(&conn_id).is_some()
                    } else {
                        false
                    }
                };
                if removed {
                    let _ = ws_out_tx
                        .send(encode_reset_frame(conn_id, "upstream_error"))
                        .await;
                }
                return;
            }
        };

        let (mut rd, mut wr) = tcp.into_split();
        let write_task = AbortOnDrop(tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    MuxWriteCmd::Data(bytes) => {
                        if wr.write_all(&bytes).await.is_err() {
                            break;
                        }
                    }
                    MuxWriteCmd::End => {
                        let _ = wr.shutdown().await;
                        break;
                    }
                    MuxWriteCmd::Reset => {
                        break;
                    }
                }
            }
        }));

        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match rd.read(&mut buf).await {
                Ok(0) => {
                    let still_active = active_conns
                        .lock()
                        .get(&conn_id)
                        .is_some_and(|e| e.token == conn_token);
                    if still_active {
                        let _ = ws_out_tx
                            .send(WsMessage::Text(
                                serde_json::to_string(&json!({
                                    "type": "end",
                                    "conn": conn_id
                                }))
                                .unwrap_or_default()
                                .into(),
                            ))
                            .await;
                    }
                    break;
                }
                Ok(n) => {
                    let still_active = active_conns
                        .lock()
                        .get(&conn_id)
                        .is_some_and(|e| e.token == conn_token);
                    if !still_active {
                        break;
                    }
                    let frame = encode_open_tunnel_binary_frame(conn_id, &buf[..n]);
                    if ws_out_tx
                        .send(WsMessage::Binary(frame.into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(_) => {
                    let removed = {
                        let mut map = active_conns.lock();
                        if map.get(&conn_id).is_some_and(|e| e.token == conn_token) {
                            map.remove(&conn_id).is_some()
                        } else {
                            false
                        }
                    };
                    if removed {
                        let _ = ws_out_tx
                            .send(encode_reset_frame(conn_id, "upstream_error"))
                            .await;
                    }
                    break;
                }
            }
        }

        drop(write_task);
        let mut map = active_conns.lock();
        if map.get(&conn_id).is_some_and(|e| e.token == conn_token) {
            map.remove(&conn_id);
        }
    })
}

/// Whether an inbound `open` for `conn_id` would exceed [`OPEN_TUNNEL_MAX_CONNS`].
fn open_exceeds_conn_cap<V>(active_conns: &HashMap<u32, V>, conn_id: u32) -> bool {
    !active_conns.contains_key(&conn_id) && active_conns.len() >= OPEN_TUNNEL_MAX_CONNS
}

/// Attempts to queue `cmd` on `conn_id` without blocking the WebSocket reader loop. Returns
/// `true` when the queue was full, removing the connection and aborting its task so the caller
/// can send a `reset`.
fn try_send_mux_cmd(
    active_conns: &Mutex<HashMap<u32, ActiveMuxConn>>,
    conn_id: u32,
    cmd: MuxWriteCmd,
) -> bool {
    let mut map = active_conns.lock();
    let full = map.get(&conn_id).is_some_and(|entry| {
        matches!(
            entry.cmd_tx.try_send(cmd),
            Err(mpsc::error::TrySendError::Full(_))
        )
    });
    if full && let Some(prev) = map.remove(&conn_id) {
        prev.task.abort();
        return true;
    }
    false
}

/// Enqueues an outbound control frame from the WebSocket reader loop without ignoring shutdown or
/// stalling indefinitely on a full outbound queue. Returns `false` when the bridge session should
/// exit (stopped, writer closed, or queue remained full for `timeout`).
async fn enqueue_ws_control_frame(
    ws_out_tx: &mpsc::Sender<WsMessage>,
    msg: WsMessage,
    stop_notify: &Notify,
    stopped: &AtomicBool,
    timeout: Duration,
) -> bool {
    match ws_out_tx.try_send(msg) {
        Ok(()) => true,
        Err(mpsc::error::TrySendError::Closed(_)) => false,
        Err(mpsc::error::TrySendError::Full(msg)) => {
            let stop_fut = stop_notify.notified();
            tokio::pin!(stop_fut);
            if stop_fut.as_mut().enable() || stopped.load(Ordering::SeqCst) {
                return false;
            }
            tokio::select! {
                _ = &mut stop_fut => false,
                res = tokio::time::timeout(timeout, ws_out_tx.send(msg)) => {
                    matches!(res, Ok(Ok(())))
                }
            }
        }
    }
}

async fn run_single_bridge_session(
    ws_url: &str,
    options: &OpenTunnelBridgeOptions,
    session_out: &Arc<RwLock<String>>,
    routes_out: &Arc<RwLock<Vec<String>>>,
    stop_notify: &Arc<Notify>,
    stopped: &Arc<AtomicBool>,
    mut initial_attach_tx: Option<oneshot::Sender<anyhow::Result<()>>>,
) -> anyhow::Result<()> {
    let mut req = ws_url.into_client_request()?;
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_static("opentunnel"),
    );

    let connect_res = tokio::time::timeout(
        options.attach_timeout,
        tokio_tungstenite::connect_async(req),
    )
    .await;

    let (ws_stream, _) = match connect_res {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => {
            let err = anyhow::anyhow!("OpenTunnel WebSocket connection error: {e}");
            if let Some(tx) = initial_attach_tx.take() {
                let _ = tx.send(Err(anyhow::anyhow!("{err}")));
            }
            return Err(err);
        }
        Err(_) => {
            let err = anyhow::anyhow!("Timed out attaching to OpenTunnel bridge.");
            if let Some(tx) = initial_attach_tx.take() {
                let _ = tx.send(Err(anyhow::anyhow!("{err}")));
            }
            return Err(err);
        }
    };

    let (mut ws_sink, mut ws_rx) = ws_stream.split();
    let (ws_out_tx, mut ws_out_rx) = mpsc::channel::<WsMessage>(OPEN_TUNNEL_WS_OUT_CAPACITY);

    let mut writer_task = AbortOnDrop(tokio::spawn(async move {
        while let Some(msg) = ws_out_rx.recv().await {
            if ws_sink.send(msg).await.is_err() {
                break;
            }
        }
        let _ = ws_sink.close().await;
    }));

    let _ = ws_out_tx
        .send(WsMessage::Text(
            serde_json::to_string(&json!({
                "type": "attach",
                "token": options.token,
                "transport": "ws",
                "routes": ["@", "cowork"],
                "client": {
                    "version": "0.1.0",
                    "max_conns": OPEN_TUNNEL_MAX_CONNS
                }
            }))?
            .into(),
        ))
        .await;

    let active_conns: Arc<Mutex<HashMap<u32, ActiveMuxConn>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let active_conns_guard = ActiveConnsAbortGuard(Arc::clone(&active_conns));
    let mut next_conn_token: u64 = 1;
    let mut attached = false;
    let mut heartbeat_task: Option<AbortOnDrop> = None;
    let attach_deadline = tokio::time::Instant::now() + options.attach_timeout;

    loop {
        let stop_fut = stop_notify.notified();
        tokio::pin!(stop_fut);
        if stop_fut.as_mut().enable() || stopped.load(Ordering::SeqCst) {
            break;
        }

        let next_msg = if !attached {
            tokio::select! {
                _ = &mut stop_fut => break,
                _ = tokio::time::sleep_until(attach_deadline) => {
                    let err = anyhow::anyhow!("Timed out attaching to OpenTunnel bridge.");
                    if let Some(tx) = initial_attach_tx.take() {
                        let _ = tx.send(Err(anyhow::anyhow!("{err}")));
                    }
                    return Err(err);
                }
                m = ws_rx.next() => m,
            }
        } else {
            tokio::select! {
                _ = &mut stop_fut => break,
                m = ws_rx.next() => m,
            }
        };

        let Some(Ok(msg)) = next_msg else {
            if !attached && let Some(tx) = initial_attach_tx.take() {
                let _ = tx.send(Err(anyhow::anyhow!(
                    "OpenTunnel WebSocket closed before attach completed."
                )));
            }
            break;
        };

        match msg {
            WsMessage::Binary(bin) => {
                if let Some((conn_id, payload)) = decode_open_tunnel_binary_frame(&bin)
                    && try_send_mux_cmd(&active_conns, conn_id, MuxWriteCmd::Data(payload.to_vec()))
                    && !enqueue_ws_control_frame(
                        &ws_out_tx,
                        encode_reset_frame(conn_id, OPEN_TUNNEL_BACKPRESSURE_CODE),
                        stop_notify,
                        stopped,
                        OPEN_TUNNEL_WS_SEND_TIMEOUT,
                    )
                    .await
                {
                    break;
                }
            }
            WsMessage::Text(txt) => {
                let Ok(ctrl) = serde_json::from_str::<Value>(txt.as_str()) else {
                    continue;
                };
                match ctrl.get("type").and_then(Value::as_str) {
                    Some("attached") => {
                        let sess = ctrl
                            .get("session")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let routes: Vec<String> = ctrl
                            .get("routes")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        let hb_ms = ctrl
                            .get("heartbeat_ms")
                            .and_then(Value::as_u64)
                            .unwrap_or(DEFAULT_HEARTBEAT_MS)
                            .max(1_000);

                        *session_out.write() = sess;
                        *routes_out.write() = routes;
                        attached = true;

                        if let Some(old_hb) = heartbeat_task.take() {
                            old_hb.0.abort();
                        }
                        let hb_tx = ws_out_tx.clone();
                        heartbeat_task = Some(AbortOnDrop(tokio::spawn(async move {
                            let mut ticker = tokio::time::interval(Duration::from_millis(hb_ms));
                            ticker.tick().await;
                            loop {
                                ticker.tick().await;
                                let ping = serde_json::to_string(&json!({
                                    "type": "ping",
                                    "time_sent": Utc::now().timestamp_millis(),
                                }))
                                .unwrap_or_default();
                                if hb_tx.send(WsMessage::Text(ping.into())).await.is_err() {
                                    break;
                                }
                            }
                        })));

                        if let Some(tx) = initial_attach_tx.take() {
                            let _ = tx.send(Ok(()));
                        }
                    }
                    Some("attach_error") => {
                        let detail = ctrl
                            .get("code")
                            .and_then(Value::as_str)
                            .or_else(|| ctrl.get("message").and_then(Value::as_str))
                            .unwrap_or("rejected");
                        let err = anyhow::anyhow!("OpenTunnel attach failed: {detail}.");
                        if let Some(tx) = initial_attach_tx.take() {
                            let _ = tx.send(Err(anyhow::anyhow!("{err}")));
                        }
                        break;
                    }
                    Some("open") => {
                        let Some(conn_u64) = ctrl.get("conn").and_then(Value::as_u64) else {
                            continue;
                        };
                        let Ok(conn_id) = u32::try_from(conn_u64) else {
                            continue;
                        };
                        // The relay must not open more than the advertised `max_conns`; refuse
                        // the excess instead of spawning another local TCP connection. A
                        // re-`open` of a live id replaces that connection, so it never counts.
                        // Insert the spawned task while still holding `active_conns` so an
                        // immediate `TcpStream::connect` failure cannot race ahead of the insert
                        // and leave a dead slot behind.
                        let open_result = {
                            let mut map = active_conns.lock();
                            if open_exceeds_conn_cap(&map, conn_id) {
                                None
                            } else {
                                let token = next_conn_token;
                                next_conn_token += 1;
                                let (cmd_tx, cmd_rx) =
                                    mpsc::channel(OPEN_TUNNEL_CMD_QUEUE_CAPACITY);
                                let prev = map.remove(&conn_id);
                                let task = spawn_local_tcp_mux_conn(
                                    conn_id,
                                    token,
                                    options.local_host.clone(),
                                    options.local_port,
                                    ws_out_tx.clone(),
                                    Arc::clone(&active_conns),
                                    cmd_rx,
                                );
                                map.insert(
                                    conn_id,
                                    ActiveMuxConn {
                                        token,
                                        cmd_tx,
                                        task,
                                    },
                                );
                                Some(prev)
                            }
                        };
                        let Some(prev) = open_result else {
                            if !enqueue_ws_control_frame(
                                &ws_out_tx,
                                encode_reset_frame(conn_id, OPEN_TUNNEL_CONN_LIMIT_CODE),
                                stop_notify,
                                stopped,
                                OPEN_TUNNEL_WS_SEND_TIMEOUT,
                            )
                            .await
                            {
                                break;
                            }
                            continue;
                        };
                        if let Some(prev) = prev {
                            let _ = prev.cmd_tx.try_send(MuxWriteCmd::Reset);
                            prev.task.abort();
                        }
                    }
                    Some("end") => {
                        if let Some(conn_u64) = ctrl.get("conn").and_then(Value::as_u64)
                            && let Ok(conn_id) = u32::try_from(conn_u64)
                            && try_send_mux_cmd(&active_conns, conn_id, MuxWriteCmd::End)
                            && !enqueue_ws_control_frame(
                                &ws_out_tx,
                                encode_reset_frame(conn_id, OPEN_TUNNEL_BACKPRESSURE_CODE),
                                stop_notify,
                                stopped,
                                OPEN_TUNNEL_WS_SEND_TIMEOUT,
                            )
                            .await
                        {
                            break;
                        }
                    }
                    Some("reset") => {
                        if let Some(conn_u64) = ctrl.get("conn").and_then(Value::as_u64)
                            && let Ok(conn_id) = u32::try_from(conn_u64)
                            && let Some(prev) = active_conns.lock().remove(&conn_id)
                        {
                            let _ = prev.cmd_tx.try_send(MuxWriteCmd::Reset);
                            prev.task.abort();
                        }
                    }
                    Some("ping") => {
                        let ts = ctrl.get("time_sent").and_then(Value::as_i64).unwrap_or(0);
                        let pong = WsMessage::Text(
                            serde_json::to_string(&json!({
                                "type": "pong",
                                "time_sent": ts,
                            }))
                            .unwrap_or_default()
                            .into(),
                        );
                        if !enqueue_ws_control_frame(
                            &ws_out_tx,
                            pong,
                            stop_notify,
                            stopped,
                            OPEN_TUNNEL_WS_SEND_TIMEOUT,
                        )
                        .await
                        {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            WsMessage::Close(_) => {
                if !attached && let Some(tx) = initial_attach_tx.take() {
                    let _ = tx.send(Err(anyhow::anyhow!(
                        "OpenTunnel WebSocket closed before attach completed."
                    )));
                }
                break;
            }
            _ => {}
        }
    }

    drop(heartbeat_task);
    drop(active_conns_guard);
    drop(ws_out_tx);
    let _ = tokio::time::timeout(Duration::from_millis(500), &mut writer_task.0).await;
    Ok(())
}

pub async fn connect_open_tunnel_bridge(
    options: OpenTunnelBridgeOptions,
) -> anyhow::Result<OpenTunnelBridgeHandle> {
    ensure_default_crypto_provider();
    let normalized = normalize_api_url(Some(&options.api_url));
    let parsed_api_url = validate_open_tunnel_api_url(&normalized)?;
    let api_url = parsed_api_url.as_str().trim_end_matches('/');
    let ws_url = format!(
        "{}/api/tunnel/{}/connect",
        to_websocket_base_url(api_url),
        encode_path_segment(&options.tunnel_id)
    );

    let session = Arc::new(RwLock::new(String::new()));
    let routes = Arc::new(RwLock::new(Vec::<String>::new()));
    let stopped = Arc::new(AtomicBool::new(false));
    let stop_notify = Arc::new(Notify::new());
    let (attach_tx, attach_rx) = oneshot::channel::<anyhow::Result<()>>();

    let sess_clone = Arc::clone(&session);
    let routes_clone = Arc::clone(&routes);
    let stopped_clone = Arc::clone(&stopped);
    let stop_notify_clone = Arc::clone(&stop_notify);
    let opts_clone = options.clone();

    let supervisor_task = tokio::spawn(async move {
        let mut first_attach = Some(attach_tx);
        let mut attempt: u32 = 0;

        loop {
            let res = run_single_bridge_session(
                &ws_url,
                &opts_clone,
                &sess_clone,
                &routes_clone,
                &stop_notify_clone,
                &stopped_clone,
                first_attach.take(),
            )
            .await;

            if stopped_clone.load(Ordering::SeqCst) {
                break;
            }
            // If the very first attach failed, exit the supervisor loop immediately.
            if attempt == 0 && res.is_err() && sess_clone.read().is_empty() {
                break;
            }
            attempt = attempt.saturating_add(1);
            let mult = 1u64 << attempt.saturating_sub(1).min(10);
            let delay = opts_clone
                .reconnect_base_delay
                .saturating_mul(mult as u32)
                .min(opts_clone.reconnect_max_delay);

            let stop_fut = stop_notify_clone.notified();
            tokio::pin!(stop_fut);
            if stop_fut.as_mut().enable() || stopped_clone.load(Ordering::SeqCst) {
                break;
            }
            tokio::select! {
                _ = &mut stop_fut => break,
                _ = tokio::time::sleep(delay) => {}
            }
        }
    });

    match attach_rx.await {
        Ok(Ok(())) => Ok(OpenTunnelBridgeHandle {
            session,
            routes,
            stopped,
            stop_notify,
            supervisor_task,
        }),
        Ok(Err(err)) => {
            stopped.store(true, Ordering::SeqCst);
            stop_notify.notify_waiters();
            supervisor_task.abort();
            Err(err)
        }
        Err(_) => {
            stopped.store(true, Ordering::SeqCst);
            stop_notify.notify_waiters();
            supervisor_task.abort();
            anyhow::bail!("OpenTunnel bridge attach task exited unexpectedly.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_frames_beyond_the_advertised_max_conns_are_refused() {
        let mut conns: HashMap<u32, ()> = HashMap::new();
        for id in 0..(OPEN_TUNNEL_MAX_CONNS as u32 - 1) {
            conns.insert(id, ());
        }
        assert!(!open_exceeds_conn_cap(&conns, 9_999));
        conns.insert(9_999, ());
        assert_eq!(conns.len(), OPEN_TUNNEL_MAX_CONNS);
        assert!(open_exceeds_conn_cap(&conns, 10_000));
        // Re-opening a live id replaces it, so it stays within the cap.
        assert!(!open_exceeds_conn_cap(&conns, 9_999));
    }

    #[tokio::test]
    async fn full_mux_cmd_queue_removes_and_aborts_connection() {
        let active_conns = Mutex::new(HashMap::new());
        let (cmd_tx, _cmd_rx) = mpsc::channel(1);
        let (done_tx, done_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _guard = done_tx;
            std::future::pending::<()>().await;
        });
        active_conns.lock().insert(
            42,
            ActiveMuxConn {
                token: 1,
                cmd_tx,
                task,
            },
        );

        assert!(!try_send_mux_cmd(
            &active_conns,
            42,
            MuxWriteCmd::Data(vec![1])
        ));
        assert!(active_conns.lock().contains_key(&42));

        // Second frame overflows the 1-slot queue: remove, abort, and signal a reset.
        assert!(try_send_mux_cmd(&active_conns, 42, MuxWriteCmd::End));
        assert!(!active_conns.lock().contains_key(&42));
        tokio::time::timeout(Duration::from_secs(1), done_rx)
            .await
            .expect("overflowed mux task should abort promptly")
            .unwrap_err();
    }

    #[tokio::test]
    async fn aborting_mux_conn_task_aborts_write_task() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (ws_out_tx, _ws_out_rx) = mpsc::channel(8);
        let (cmd_tx, cmd_rx) = mpsc::channel(OPEN_TUNNEL_CMD_QUEUE_CAPACITY);
        let active_conns = Arc::new(Mutex::new(HashMap::new()));

        let task = spawn_local_tcp_mux_conn(
            7,
            1,
            "127.0.0.1".to_owned(),
            port,
            ws_out_tx,
            active_conns,
            cmd_rx,
        );
        let (mut peer, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
            .await
            .unwrap()
            .unwrap();
        cmd_tx
            .send(MuxWriteCmd::Data(b"ok".to_vec()))
            .await
            .unwrap();
        let mut buf = [0u8; 2];
        tokio::time::timeout(Duration::from_secs(2), peer.read_exact(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf, b"ok");

        task.abort();
        let _ = task.await;
        // `cmd_tx` stays alive here; `closed()` only resolves once `write_task` is aborted and
        // drops `cmd_rx`.
        tokio::time::timeout(Duration::from_secs(2), cmd_tx.closed())
            .await
            .expect("aborting mux conn task must abort write_task and drop cmd_rx");
        let read_res = tokio::time::timeout(Duration::from_secs(2), peer.read(&mut buf))
            .await
            .expect("peer should observe closed write half");
        assert!(matches!(read_res, Ok(0) | Err(_)));
    }

    #[tokio::test]
    async fn enqueue_ws_control_frame_bounds_full_queue_and_respects_stop() {
        let (tx, mut rx) = mpsc::channel(1);
        let stop_notify = Arc::new(Notify::new());
        let stopped = Arc::new(AtomicBool::new(false));
        tx.send(WsMessage::Text("fill".to_owned().into()))
            .await
            .unwrap();

        // Full queue returns `false` once the timeout elapses.
        assert!(
            !enqueue_ws_control_frame(
                &tx,
                WsMessage::Text("timeout".to_owned().into()),
                &stop_notify,
                &stopped,
                Duration::from_millis(30),
            )
            .await
        );

        // Full queue succeeds when a slot drains before the timeout.
        let drain_fut = async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            rx.recv().await
        };
        let (sent, drained) = tokio::join!(
            enqueue_ws_control_frame(
                &tx,
                WsMessage::Text("queued".to_owned().into()),
                &stop_notify,
                &stopped,
                Duration::from_secs(2),
            ),
            drain_fut,
        );
        assert!(sent);
        assert!(drained.is_some());

        // Full queue returns `false` once shutdown is signaled.
        let notify_clone = Arc::clone(&stop_notify);
        let stopped_clone = Arc::clone(&stopped);
        let wake = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            stopped_clone.store(true, Ordering::SeqCst);
            notify_clone.notify_waiters();
        });
        assert!(
            !enqueue_ws_control_frame(
                &tx,
                WsMessage::Text("stopped".to_owned().into()),
                &stop_notify,
                &stopped,
                Duration::from_secs(5),
            )
            .await
        );
        wake.await.unwrap();

        // Closed receiver returns `false` immediately even when `stopped` is false.
        stopped.store(false, Ordering::SeqCst);
        drop(rx);
        assert!(
            !enqueue_ws_control_frame(
                &tx,
                WsMessage::Text("closed".to_owned().into()),
                &stop_notify,
                &stopped,
                Duration::from_secs(5),
            )
            .await
        );
    }

    #[tokio::test]
    async fn stop_aborts_unresponsive_supervisor_task_on_timeout() {
        let stopped = Arc::new(AtomicBool::new(false));
        let stop_notify = Arc::new(Notify::new());
        let (done_tx, done_rx) = oneshot::channel::<()>();
        let supervisor_task = tokio::spawn(async move {
            let _guard = done_tx;
            std::future::pending::<()>().await;
        });
        let handle = OpenTunnelBridgeHandle {
            session: Arc::new(RwLock::new(String::new())),
            routes: Arc::new(RwLock::new(Vec::new())),
            stopped: Arc::clone(&stopped),
            stop_notify,
            supervisor_task,
        };

        handle.stop_with_timeout(Duration::from_millis(30)).await;
        assert!(stopped.load(Ordering::SeqCst));
        tokio::time::timeout(Duration::from_secs(1), done_rx)
            .await
            .expect("timed-out supervisor task must be aborted promptly")
            .unwrap_err();
    }

    #[tokio::test]
    async fn enabled_stop_notified_captures_concurrent_notify_before_select() {
        let stopped = Arc::new(AtomicBool::new(false));
        let stop_notify = Arc::new(Notify::new());
        let stop_fut = stop_notify.notified();
        tokio::pin!(stop_fut);
        assert!(!stop_fut.as_mut().enable());
        assert!(!stopped.load(Ordering::SeqCst));

        // Simulate `stop()` firing after `stopped.load()` returned false and before `select!`.
        stopped.store(true, Ordering::SeqCst);
        stop_notify.notify_waiters();

        tokio::time::timeout(Duration::from_millis(200), &mut stop_fut)
            .await
            .expect("enabled Notified future must not miss a concurrent notify_waiters");
    }

    #[tokio::test]
    async fn active_conns_abort_guard_drains_and_aborts_tasks_on_drop() {
        let active_conns = Arc::new(Mutex::new(HashMap::new()));
        let (cmd_tx, mut cmd_rx) = mpsc::channel(1);
        let (done_tx, done_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _guard = done_tx;
            std::future::pending::<()>().await;
        });
        active_conns.lock().insert(
            9,
            ActiveMuxConn {
                token: 1,
                cmd_tx,
                task,
            },
        );

        let guard = ActiveConnsAbortGuard(Arc::clone(&active_conns));
        drop(guard);

        assert!(active_conns.lock().is_empty());
        assert!(matches!(cmd_rx.try_recv(), Ok(MuxWriteCmd::Reset)));
        tokio::time::timeout(Duration::from_secs(1), done_rx)
            .await
            .expect("mux task should abort when bridge guard drops")
            .unwrap_err();
    }

    #[test]
    fn validate_open_tunnel_api_url_enforces_scheme_loopback_and_parts() {
        for (raw, expected) in [
            ("https://opentunnel.xyz", "https://opentunnel.xyz"),
            ("https://opentunnel.xyz/", "https://opentunnel.xyz"),
            ("HTTPS://OPENTUNNEL.XYZ/sub/", "https://opentunnel.xyz/sub"),
            ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("http://localhost:8080", "http://localhost:8080"),
            ("http://LOCALHOST/", "http://localhost"),
            ("http://[::1]:8080/", "http://[::1]:8080"),
        ] {
            let parsed = validate_open_tunnel_api_url(raw).expect(raw);
            assert_eq!(parsed.as_str().trim_end_matches('/'), expected, "{raw}");
        }

        for bad in [
            "",
            "http://opentunnel.xyz",
            "http://127.0.0.2:8080",
            "http://[::ffff:127.0.0.1]:8080",
            "http://localhost.evil.example",
            "http://0.0.0.0:8080",
            "ws://127.0.0.1:8080",
            "wss://opentunnel.xyz",
            "ftp://127.0.0.1:8080",
            "file:///etc/passwd",
            "https://user:supersecret@opentunnel.xyz",
            "https://user@opentunnel.xyz",
            "https://:pass@opentunnel.xyz",
            "https://opentunnel.xyz?a=1",
            "https://opentunnel.xyz?",
            "https://opentunnel.xyz#frag",
            "https://opentunnel.xyz#",
            "https://opentunnel.xyz\n/a",
            "not-a-url",
        ] {
            let err = validate_open_tunnel_api_url(bad).expect_err(bad);
            assert!(
                !err.to_string().contains("supersecret"),
                "error must not echo credentials: {err}"
            );
        }
    }

    #[tokio::test]
    async fn open_tunnel_client_disables_redirects_bounds_json_and_validates_urls() {
        use std::convert::Infallible;
        use std::sync::atomic::AtomicUsize;

        use axum::Router;
        use axum::body::Body;
        use axum::http::StatusCode;
        use axum::response::Response;
        use axum::routing::{delete, get};
        use tokio::net::TcpListener;

        let target_hits = Arc::new(AtomicUsize::new(0));
        let delete_hits = Arc::new(AtomicUsize::new(0));
        let hits = Arc::clone(&target_hits);
        let del_hits = Arc::clone(&delete_hits);
        let app = Router::new()
            .route("/ok", get(|| async { r#"{"ok":1}"# }))
            .route("/over", get(|| async { r#"{"ok":12}"# }))
            .route(
                "/chunked",
                get(|| async {
                    let stream = futures_util::stream::iter([
                        Ok::<_, Infallible>(axum::body::Bytes::from_static(br#"{"ok":"#)),
                        Ok(axum::body::Bytes::from_static(br#"123456}"#)),
                    ]);
                    Response::builder()
                        .status(StatusCode::OK)
                        .body(Body::from_stream(stream))
                        .unwrap()
                }),
            )
            .route(
                "/redir",
                get(|| async { (StatusCode::FOUND, [("location", "/target")], "") }),
            )
            .route(
                "/target",
                get(move || {
                    let hits = Arc::clone(&hits);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        "ok"
                    }
                }),
            )
            .route(
                "/api/tunnel/{id}",
                delete(move || {
                    let del_hits = Arc::clone(&del_hits);
                    async move {
                        del_hits.fetch_add(1, Ordering::SeqCst);
                        StatusCode::OK
                    }
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        assert!(build_open_tunnel_http_client(false).is_ok());
        let client = build_open_tunnel_http_client(true).unwrap();

        let resp = client.get(format!("{base}/ok")).send().await.unwrap();
        assert_eq!(
            read_open_tunnel_json_bounded(resp, 8).await.unwrap(),
            json!({ "ok": 1 })
        );

        let resp = client.get(format!("{base}/over")).send().await.unwrap();
        let err = read_open_tunnel_json_bounded(resp, 8).await.unwrap_err();
        assert!(err.to_string().contains("exceeded 8-byte limit"), "{err}");

        let resp = client.get(format!("{base}/chunked")).send().await.unwrap();
        let err = read_open_tunnel_json_bounded(resp, 8).await.unwrap_err();
        assert!(err.to_string().contains("exceeded 8-byte limit"), "{err}");

        let redir = client.get(format!("{base}/redir")).send().await.unwrap();
        assert_eq!(redir.status(), reqwest::StatusCode::FOUND);
        assert_eq!(target_hits.load(Ordering::SeqCst), 0);

        let tmp = tempfile::tempdir().unwrap();
        let id_path = resolve_identity_path(tmp.path());
        std::fs::create_dir_all(id_path.parent().unwrap()).unwrap();
        std::fs::write(
            &id_path,
            json!({
                "id": "tun_1",
                "token": "secret-tok",
                "apiUrl": format!("{base}?leak=1"),
            })
            .to_string(),
        )
        .unwrap();
        clear_persisted_identity(tmp.path(), None, &client).await;
        assert!(!id_path.exists());
        assert_eq!(delete_hits.load(Ordering::SeqCst), 0);

        let prov_err = load_or_provision_open_tunnel_identity(OpenTunnelProvisionOptions {
            store_root_path: tmp.path().to_path_buf(),
            api_url: "http://opentunnel.xyz".to_owned(),
            tunnel_name: None,
            force_rotate: false,
            poll_interval: Duration::from_millis(10),
            poll_timeout: Duration::from_millis(50),
        })
        .await
        .unwrap_err();
        assert!(prov_err.to_string().contains("Invalid OpenTunnel API URL"));

        let bridge_err = connect_open_tunnel_bridge(OpenTunnelBridgeOptions {
            api_url: "ws://127.0.0.1:9".to_owned(),
            tunnel_id: "tun_1".to_owned(),
            token: "tok".to_owned(),
            local_host: "127.0.0.1".to_owned(),
            local_port: 9,
            attach_timeout: Duration::from_millis(50),
            reconnect_base_delay: Duration::from_millis(10),
            reconnect_max_delay: Duration::from_millis(10),
        })
        .await
        .err()
        .expect("expected invalid OpenTunnel API URL error");
        assert!(
            bridge_err
                .to_string()
                .contains("Invalid OpenTunnel API URL")
        );

        server.abort();
    }
}
