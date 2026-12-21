use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, LazyLock, Weak};
use std::time::Duration;

use axum::Router;
use axum::http::{StatusCode, Uri};
use axum::response::Html;
use axum::routing::get;
use cowork_config::AgentConfig;
use cowork_config::sync::{Mutex, RwLock};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use url::Url;

use crate::credentials::{
    StoredOAuthClientInfo, StoredOAuthTokens, StoredPendingOAuthFlow, credential_key_for_server,
    mutate_credentials_for_scope, now_epoch_ms,
};
use crate::registry::resolve_target_mcp_server;
use crate::types::{
    McpAuthMode, McpAuthMutationResult, McpConfigSource, McpOAuthChallengePayload,
    McpOAuthChallengeResult, McpOAuthRuntimeContext, McpServerAuthConfig,
};

const PENDING_OAUTH_TTL_MS: u64 = 10 * 60 * 1_000;
const BROWSER_OPEN_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_OAUTH_ERROR_BODY_BYTES: usize = 64 * 1024;
const MAX_OAUTH_JSON_BODY_BYTES: usize = 1024 * 1024;

const SAFE_BROWSER_OPENER_ENV_KEYS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "XDG_CURRENT_DESKTOP",
    "DBUS_SESSION_BUS_ADDRESS",
    "BROWSER",
    "XAUTHORITY",
    "SystemRoot",
    "WINDIR",
    "LOCALAPPDATA",
    "APPDATA",
    "USERPROFILE",
    "COMSPEC",
    "PATHEXT",
    "XPC_FLAGS",
    "XPC_SERVICE_NAME",
    "__CF_USER_TEXT_ENCODING",
];

fn is_safe_browser_opener_env_key(key: &str) -> bool {
    if key.starts_with("LC_") || key.starts_with("COWORK_TEST_") {
        return true;
    }
    if cfg!(windows) {
        SAFE_BROWSER_OPENER_ENV_KEYS
            .iter()
            .any(|allowed| key.eq_ignore_ascii_case(allowed))
    } else {
        SAFE_BROWSER_OPENER_ENV_KEYS.contains(&key)
    }
}

fn is_safe_browser_open_url(url: &str) -> bool {
    if url.is_empty()
        || url != url.trim()
        || url.starts_with('-')
        || url.chars().any(char::is_control)
    {
        return false;
    }
    let Ok(parsed) = require_secure_oauth_endpoint("browser URL", url) else {
        return false;
    };
    parsed.username().is_empty() && parsed.password().is_none()
}

/// Opens an MCP OAuth authorization URL in the user's browser (TS `UrlOpener`). Returns whether
/// the browser was launched.
#[async_trait::async_trait]
pub trait McpOAuthUrlOpener: Send + Sync {
    async fn open_url(&self, url: &str) -> bool;
}

/// The platform browser launcher (TS `openExternalUrl`: `open` on macOS,
/// `rundll32 url.dll,FileProtocolHandler` on Windows, `xdg-open` elsewhere).
///
/// Honors the same switches as provider OAuth: `COWORK_DISABLE_BROWSER_OPEN=1|true` suppresses
/// the launch (reported as not opened), and `COWORK_BROWSER_OPENER_COMMAND` replaces the
/// platform command.
#[derive(Debug, Clone, Default)]
pub struct SystemUrlOpener {
    env: HashMap<String, String>,
}

impl SystemUrlOpener {
    /// Uses `env` (the server's runtime environment) for the switches and the launched command.
    pub fn new(env: HashMap<String, String>) -> Self {
        Self { env }
    }

    /// Reads the switches from the current process environment.
    pub fn from_process_env() -> Self {
        Self::new(std::env::vars().collect())
    }

    fn command(&self, url: &str) -> Option<tokio::process::Command> {
        if !is_safe_browser_open_url(url) {
            tracing::debug!("refused to launch browser for unsafe MCP OAuth URL");
            return None;
        }
        if self
            .env
            .get("COWORK_DISABLE_BROWSER_OPEN")
            .map(|v| v.trim())
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        {
            return None;
        }
        let mut cmd = if let Some(custom) = self
            .env
            .get("COWORK_BROWSER_OPENER_COMMAND")
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
        {
            let mut c = tokio::process::Command::new(custom);
            c.arg(url);
            c
        } else if cfg!(target_os = "macos") {
            let mut c = tokio::process::Command::new("open");
            c.arg("--").arg(url);
            c
        } else if cfg!(target_os = "windows") {
            let mut c = tokio::process::Command::new("rundll32.exe");
            c.arg("url.dll,FileProtocolHandler").arg(url);
            c
        } else {
            let mut c = tokio::process::Command::new("xdg-open");
            c.arg("--").arg(url);
            c
        };
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .env_clear()
            .envs(
                self.env
                    .iter()
                    .filter(|(k, _)| is_safe_browser_opener_env_key(k)),
            )
            .kill_on_drop(true);
        Some(cmd)
    }
}

#[async_trait::async_trait]
impl McpOAuthUrlOpener for SystemUrlOpener {
    async fn open_url(&self, url: &str) -> bool {
        let Some(mut cmd) = self.command(url) else {
            return false;
        };
        match tokio::time::timeout(BROWSER_OPEN_TIMEOUT, cmd.status()).await {
            Ok(Ok(status)) => status.success(),
            Ok(Err(err)) => {
                tracing::debug!(%err, "failed to launch browser for MCP OAuth");
                false
            }
            Err(_) => false,
        }
    }
}

/// Whether `host` names the local machine (`localhost`, `127.0.0.0/8`, `::1`).
pub(crate) fn is_loopback_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    }
}

/// Constant-time byte comparison for fixed-format OAuth `state` tokens.
fn ct_eq(left: &str, right: &str) -> bool {
    let a = left.as_bytes();
    let b = right.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

type DnsResolveError = Box<dyn std::error::Error + Send + Sync>;

/// Connect-time DNS resolver that fails closed when a hostname is internal, DNS lookup fails or
/// returns no addresses, or any resolved IP is blocked by [`is_blocked_ssrf_ip`].
struct SsrfValidatingDnsResolver {
    allow_loopback: bool,
}

fn validate_resolved_addrs(
    host: &str,
    addrs: Vec<SocketAddr>,
    allow_loopback: bool,
) -> std::io::Result<Vec<SocketAddr>> {
    if addrs.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("DNS lookup for {host} returned no IP addresses"),
        ));
    }
    for addr in &addrs {
        if is_blocked_ssrf_ip(addr.ip(), allow_loopback) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("DNS lookup for {host} resolved to a blocked/private IP address"),
            ));
        }
    }
    Ok(addrs)
}

impl reqwest::dns::Resolve for SsrfValidatingDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        let allow_loopback = self.allow_loopback;
        Box::pin(async move {
            if is_blocked_internal_hostname(&host, allow_loopback) {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("Refused DNS lookup for blocked/internal hostname: {host}"),
                )) as DnsResolveError);
            }
            let resolved: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|err| Box::new(err) as DnsResolveError)?
                .collect();
            let validated = validate_resolved_addrs(&host, resolved, allow_loopback)
                .map_err(|err| Box::new(err) as DnsResolveError)?;
            let addrs: reqwest::dns::Addrs = Box::new(validated.into_iter());
            Ok(addrs)
        })
    }
}

fn build_oauth_http_client_with_proxy(
    no_proxy: bool,
    allow_loopback: bool,
) -> Result<reqwest::Client, String> {
    build_oauth_http_client_pinned(None, None, no_proxy, allow_loopback)
}

fn build_oauth_http_client_pinned(
    host: Option<&str>,
    pinned_addrs: Option<&[SocketAddr]>,
    no_proxy: bool,
    allow_loopback: bool,
) -> Result<reqwest::Client, String> {
    // Disable redirects on OAuth discovery/token/registration requests so a 307/308 response
    // cannot downgrade a POST carrying authorization codes, PKCE verifiers, refresh tokens, or
    // client secrets to plaintext `http://` or pivot to an internal SSRF target.
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(SsrfValidatingDnsResolver { allow_loopback });
    if let (Some(domain), Some(addrs)) = (host, pinned_addrs) {
        if addrs.is_empty()
            || addrs
                .iter()
                .any(|addr| is_blocked_ssrf_ip(addr.ip(), allow_loopback))
        {
            return Err(format!(
                "OAuth pinned address for {domain} is empty or targets a blocked/private IP address"
            ));
        }
        // Pin validated addresses and disable proxies so reqwest (or an HTTP proxy) cannot
        // re-resolve the hostname to a private or loopback IP.
        builder = builder.resolve_to_addrs(domain, addrs).no_proxy();
    } else if no_proxy {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|e| e.to_string())
}

fn build_oauth_http_client_for_url(
    url: &Url,
    pinned_addrs: Option<&[SocketAddr]>,
    allow_loopback: bool,
) -> Result<reqwest::Client, String> {
    if let (Some(url::Host::Domain(domain)), Some(addrs)) = (url.host(), pinned_addrs) {
        build_oauth_http_client_pinned(Some(domain), Some(addrs), true, allow_loopback)
    } else {
        build_oauth_http_client_with_proxy(
            allow_loopback && url.host().as_ref().is_some_and(is_loopback_host),
            allow_loopback,
        )
    }
}

struct OAuthHttpClients {
    default: reqwest::Client,
    loopback: reqwest::Client,
    server_is_loopback: bool,
}

impl OAuthHttpClients {
    fn new(server_is_loopback: bool) -> Result<Self, String> {
        Ok(Self {
            default: build_oauth_http_client_with_proxy(false, server_is_loopback)?,
            loopback: build_oauth_http_client_with_proxy(true, server_is_loopback)?,
            server_is_loopback,
        })
    }

    fn for_url(&self, url: &Url) -> &reqwest::Client {
        if self.server_is_loopback && url.host().as_ref().is_some_and(is_loopback_host) {
            &self.loopback
        } else {
            &self.default
        }
    }

    fn client_for(
        &self,
        url: &Url,
        pinned_addrs: Option<&[SocketAddr]>,
    ) -> Result<reqwest::Client, String> {
        if let (Some(url::Host::Domain(domain)), Some(addrs)) = (url.host(), pinned_addrs) {
            build_oauth_http_client_pinned(Some(domain), Some(addrs), true, self.server_is_loopback)
        } else {
            Ok(self.for_url(url).clone())
        }
    }
}

async fn read_oauth_json<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, String> {
    let bytes = crate::transports::read_body_limited(response, MAX_OAUTH_JSON_BODY_BYTES).await?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

fn is_non_loopback_private_or_reserved_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    a == 0
        || a == 10
        || (a == 100 && (64..=127).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99)
        || (a == 192 && b == 168)
        || (a == 198 && (b == 18 || b == 19))
        || a >= 224
}

fn is_non_loopback_private_or_reserved_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return !v4.is_loopback() && is_non_loopback_private_or_reserved_ipv4(v4);
    }
    let seg = ip.segments();
    let is_ipv4_compat = !ip.is_loopback() && matches!(seg, [0, 0, 0, 0, 0, 0, _, _]);
    let is_ipv4_translated = matches!(seg, [0, 0, 0, 0, 0xffff, 0, _, _]);
    let is_discard_only = matches!(seg, [0x0100, 0, 0, 0, _, _, _, _]);
    ip.is_unspecified()
        || is_ipv4_compat
        || is_ipv4_translated
        || is_discard_only
        || (seg[0] & 0xfe00) == 0xfc00
        || (seg[0] & 0xffc0) == 0xfe80
        || (seg[0] & 0xffc0) == 0xfec0
        || (seg[0] == 0x0064 && seg[1] == 0xff9b)
        || (seg[0] == 0x2001 && seg[1] == 0)
        || (seg[0] == 0x2001 && seg[1] == 0x0002 && seg[2] == 0)
        || (seg[0] == 0x2001 && seg[1] == 0x0db8)
        || seg[0] == 0x2002
        || ip.is_multicast()
}

fn is_blocked_ssrf_ip(ip: IpAddr, allow_loopback: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_loopback() {
                !allow_loopback
            } else {
                is_non_loopback_private_or_reserved_ipv4(v4)
            }
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()) {
                !allow_loopback
            } else {
                is_non_loopback_private_or_reserved_ipv6(v6)
            }
        }
    }
}

fn is_blocked_internal_hostname(domain: &str, allow_loopback: bool) -> bool {
    let lower = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    if lower == "localhost" || lower.ends_with(".localhost") {
        return !allow_loopback;
    }
    lower.ends_with(".local") || lower.ends_with(".internal") || lower == "metadata.google.internal"
}

/// Validates an untrusted URL discovered from a remote MCP server's `WWW-Authenticate` header or
/// Protected Resource Metadata (`resource_metadata`, `authorization_servers`) before issuing an
/// HTTP GET:
/// - Enforces `https://` (or `http://` only on loopback when the configured MCP server itself is
///   loopback);
/// - Rejects embedded credentials (`user:pass@host`);
/// - Blocks private, link-local/cloud-metadata (`169.254.169.254`), ULA, multicast, and internal
///   hostnames (and loopback targets whenever the configured MCP server is non-loopback).
///
/// Returns the validated URL along with the resolved socket addresses (when DNS lookup ran and
/// succeeded for a domain host) so callers can pin them on `reqwest::Client` and prevent DNS
/// rebinding between validation and connection.
async fn validate_oauth_discovery_url(
    kind: &str,
    raw: &str,
    server_url: &Url,
) -> Result<(Url, Option<Vec<SocketAddr>>), String> {
    validate_oauth_discovery_url_with(kind, raw, server_url, |domain, port| async move {
        // Keep DNS lookup failures open so offline callers/tests passing RFC 2606 synthetic
        // domains (e.g. `https://idp.example/authorize`) continue to succeed; actual outbound
        // HTTP requests enforce SSRF checks fail-closed at connect time via
        // `SsrfValidatingDnsResolver`.
        tokio::net::lookup_host((domain.as_str(), port))
            .await
            .ok()
            .map(|addrs| addrs.map(|a| a.ip()).collect())
    })
    .await
}

async fn validate_oauth_discovery_url_with<F, Fut>(
    kind: &str,
    raw: &str,
    server_url: &Url,
    lookup: F,
) -> Result<(Url, Option<Vec<SocketAddr>>), String>
where
    F: FnOnce(String, u16) -> Fut,
    Fut: Future<Output = Option<Vec<IpAddr>>>,
{
    let url = require_secure_oauth_endpoint(kind, raw)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!("OAuth {kind} must not contain credentials: {raw}"));
    }
    let server_is_loopback = server_url.host().as_ref().is_some_and(is_loopback_host);
    let pinned = match url.host() {
        Some(url::Host::Ipv4(v4)) => {
            if is_blocked_ssrf_ip(IpAddr::V4(v4), server_is_loopback) {
                return Err(format!(
                    "OAuth {kind} targets a blocked/private IP address: {raw}"
                ));
            }
            None
        }
        Some(url::Host::Ipv6(v6)) => {
            if is_blocked_ssrf_ip(IpAddr::V6(v6), server_is_loopback) {
                return Err(format!(
                    "OAuth {kind} targets a blocked/private IP address: {raw}"
                ));
            }
            None
        }
        Some(url::Host::Domain(domain)) => {
            if is_blocked_internal_hostname(domain, server_is_loopback) {
                return Err(format!(
                    "OAuth {kind} targets a blocked/internal hostname: {raw}"
                ));
            }
            if let Some(port) = url.port_or_known_default()
                && let Some(ips) = lookup(domain.to_owned(), port).await
            {
                let mut addrs = Vec::with_capacity(ips.len());
                for ip in ips {
                    if is_blocked_ssrf_ip(ip, server_is_loopback) {
                        return Err(format!(
                            "OAuth {kind} resolves to a blocked/private IP address: {raw}"
                        ));
                    }
                    addrs.push(SocketAddr::new(ip, port));
                }
                if addrs.is_empty() {
                    return Err(format!("OAuth {kind} resolved to no IP addresses: {raw}"));
                }
                Some(addrs)
            } else {
                None
            }
        }
        None => {
            return Err(format!("OAuth {kind} is missing a host: {raw}"));
        }
    };
    Ok((url, pinned))
}

/// Validates an OAuth endpoint taken from (untrusted) server metadata or a stored pending flow:
/// it must be `https://`, or `http://` on a loopback host (OAuth 2.1 §1.5 / RFC 8252 §8.3).
/// Anything else (`file:`, `javascript:`, plain `http://` to a remote host, …) is rejected so the
/// browser is never pointed at, and codes/verifiers/refresh tokens are never sent to, a
/// non-TLS or non-web endpoint.
fn require_secure_oauth_endpoint(kind: &str, raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw.trim()).map_err(|e| format!("Invalid OAuth {kind}: {e}"))?;
    let secure = match url.scheme() {
        "https" => url.host().is_some(),
        "http" => url.host().as_ref().is_some_and(is_loopback_host),
        _ => false,
    };
    if !secure {
        return Err(format!(
            "OAuth {kind} must use https:// (or http:// on a loopback host): {raw}"
        ));
    }
    Ok(url)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LoopbackCallbackOutcome {
    Code(String),
    Error {
        error: String,
        error_description: Option<String>,
    },
}

impl LoopbackCallbackOutcome {
    fn format_error(error: &str, error_description: Option<&str>) -> String {
        match error_description.map(str::trim).filter(|s| !s.is_empty()) {
            Some(desc) => format!("OAuth authorization failed ({error}): {desc}"),
            None => format!("OAuth authorization failed: {error}"),
        }
    }
}

struct ActiveCallbackListener {
    state: String,
    captured_outcome: Arc<Mutex<Option<LoopbackCallbackOutcome>>>,
    notify: Arc<tokio::sync::Notify>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    expires_at: u64,
}

fn shutdown_callback_listener(map_key: &str) {
    let removed = CALLBACK_LISTENERS.write().remove(map_key);
    if let Some(mut listener) = removed
        && let Some(tx) = listener.shutdown_tx.take()
    {
        let _ = tx.send(());
    }
}

fn remove_callback_listener_if_state(map_key: &str, expected_state: &str) {
    let removed = {
        let mut listeners = CALLBACK_LISTENERS.write();
        if listeners
            .get(map_key)
            .is_some_and(|l| ct_eq(&l.state, expected_state))
        {
            listeners.remove(map_key)
        } else {
            None
        }
    };
    if let Some(mut listener) = removed
        && let Some(tx) = listener.shutdown_tx.take()
    {
        let _ = tx.send(());
    }
}

/// Removes and shuts down a newly registered loopback listener unless disarmed before drop.
struct PendingCallbackListenerGuard {
    map_key: Option<String>,
    state: String,
}

impl PendingCallbackListenerGuard {
    fn new(map_key: String, state: String) -> Self {
        Self {
            map_key: Some(map_key),
            state,
        }
    }

    fn disarm(&mut self) {
        self.map_key = None;
    }
}

impl Drop for PendingCallbackListenerGuard {
    fn drop(&mut self) {
        if let Some(map_key) = self.map_key.take() {
            remove_callback_listener_if_state(&map_key, &self.state);
        }
    }
}

fn clear_pending_oauth_flow(
    config: &AgentConfig,
    scope: crate::types::McpAuthScope,
    cred_key: &str,
    expected_state: &str,
) {
    let cred_key_owned = cred_key.to_owned();
    let _ = mutate_credentials_for_scope(config, scope, |store| {
        if let Some(oauth) = store
            .servers
            .get_mut(&cred_key_owned)
            .and_then(|entry| entry.oauth.as_mut())
            && oauth
                .pending
                .as_ref()
                .is_some_and(|pending| ct_eq(&pending.state, expected_state))
        {
            oauth.pending = None;
            oauth.updated_at = now_epoch_ms();
        }
    });
}

static CALLBACK_LISTENERS: LazyLock<RwLock<HashMap<String, ActiveCallbackListener>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

static OAUTH_EXCHANGE_LOCKS: LazyLock<RwLock<HashMap<String, Weak<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

struct ExchangeLockCleanup {
    map_key: String,
}

impl Drop for ExchangeLockCleanup {
    fn drop(&mut self) {
        let removed = {
            let mut locks = OAUTH_EXCHANGE_LOCKS.write();
            if locks
                .get(&self.map_key)
                .is_some_and(|weak| weak.strong_count() == 0)
            {
                locks.remove(&self.map_key)
            } else {
                None
            }
        };
        drop(removed);
    }
}

struct ScopedExchangeLockGuard {
    // Dropped before `_cleanup` (declaration order) so the `Arc` count reaches 0 before pruning.
    _guard: tokio::sync::OwnedMutexGuard<()>,
    _cleanup: ExchangeLockCleanup,
}

async fn acquire_exchange_lock(map_key: &str) -> ScopedExchangeLockGuard {
    // Declared before `lock` so cancellation while awaiting `lock_owned` drops `lock` first.
    let cleanup = ExchangeLockCleanup {
        map_key: map_key.to_owned(),
    };
    let lock = {
        let mut locks = OAUTH_EXCHANGE_LOCKS.write();
        let entry = locks.entry(map_key.to_owned()).or_default();
        if let Some(existing) = entry.upgrade() {
            existing
        } else {
            let fresh = Arc::new(tokio::sync::Mutex::new(()));
            *entry = Arc::downgrade(&fresh);
            fresh
        }
    };
    let guard = lock.lock_owned().await;
    ScopedExchangeLockGuard {
        _guard: guard,
        _cleanup: cleanup,
    }
}

fn listener_map_key(scope_path: &std::path::Path, server_name: &str) -> String {
    let cred_key = credential_key_for_server(server_name);
    format!("{}::{cred_key}", scope_path.display())
}

#[derive(Debug, Clone, Deserialize)]
struct ProtectedResourceMetadata {
    #[serde(default)]
    resource: Option<String>,
    #[serde(default)]
    authorization_servers: Option<Vec<String>>,
    #[serde(default)]
    scopes_supported: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
struct AuthServerMetadata {
    #[serde(default)]
    issuer: Option<String>,
    #[serde(default)]
    authorization_endpoint: Option<String>,
    #[serde(default)]
    token_endpoint: Option<String>,
    #[serde(default)]
    registration_endpoint: Option<String>,
    #[serde(default)]
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
struct DiscoveredOAuthEndpoints {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    /// AS metadata `token_endpoint_auth_methods_supported`; empty when the metadata omits it or
    /// no metadata was found (MCP SDK `metadata?.token_endpoint_auth_methods_supported ?? []`).
    token_endpoint_auth_methods_supported: Vec<String>,
    resource: String,
    default_scope: Option<String>,
}

/// OAuth token-endpoint client authentication methods (TS `mcpTokenEndpointAuthMethods`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClientAuthMethod {
    ClientSecretBasic,
    ClientSecretPost,
    None,
}

impl ClientAuthMethod {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "client_secret_basic" => Some(Self::ClientSecretBasic),
            "client_secret_post" => Some(Self::ClientSecretPost),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::ClientSecretBasic => "client_secret_basic",
            Self::ClientSecretPost => "client_secret_post",
            Self::None => "none",
        }
    }
}

/// The stored client secret, treating an empty one as absent (TS `storedClientInfoToSdk` only
/// forwards a truthy `clientSecret`).
fn client_secret_of(client: &StoredOAuthClientInfo) -> Option<&str> {
    client.client_secret.as_deref().filter(|s| !s.is_empty())
}

/// MCP SDK `selectClientAuthMethod`: prefer the registered method when it is valid and either
/// advertised by the server or the server advertises nothing; otherwise RFC 8414 §2's default of
/// `client_secret_basic` (for a client with a secret) when the metadata omits the list, else the
/// most secure advertised method.
fn select_client_auth_method(
    client: &StoredOAuthClientInfo,
    supported_methods: &[String],
) -> ClientAuthMethod {
    let has_secret = client_secret_of(client).is_some();
    let supports =
        |method: ClientAuthMethod| supported_methods.iter().any(|m| m == method.as_str());
    if let Some(registered) = client
        .token_endpoint_auth_method
        .as_deref()
        .and_then(ClientAuthMethod::parse)
        && (supported_methods.is_empty() || supports(registered))
    {
        return registered;
    }
    if supported_methods.is_empty() {
        return if has_secret {
            ClientAuthMethod::ClientSecretBasic
        } else {
            ClientAuthMethod::None
        };
    }
    if has_secret && supports(ClientAuthMethod::ClientSecretBasic) {
        return ClientAuthMethod::ClientSecretBasic;
    }
    if has_secret && supports(ClientAuthMethod::ClientSecretPost) {
        return ClientAuthMethod::ClientSecretPost;
    }
    if supports(ClientAuthMethod::None) {
        return ClientAuthMethod::None;
    }
    if has_secret {
        ClientAuthMethod::ClientSecretPost
    } else {
        ClientAuthMethod::None
    }
}

/// MCP SDK `applyClientAuthentication`: adds the client credentials for `method` to the token
/// request form and returns the `Authorization` header value to send, if any.
/// `client_secret_basic` sends `Basic base64(client_id:client_secret)` (SDK `applyBasicAuth`,
/// which does not form-urlencode the id/secret) and keeps both out of the body.
fn apply_client_authentication(
    method: ClientAuthMethod,
    client: &StoredOAuthClientInfo,
    form: &mut Vec<(String, String)>,
) -> Result<Option<String>, String> {
    match method {
        ClientAuthMethod::ClientSecretBasic => {
            let secret = client_secret_of(client).ok_or_else(|| {
                "client_secret_basic authentication requires a client_secret".to_owned()
            })?;
            let credentials =
                data_encoding::BASE64.encode(format!("{}:{secret}", client.client_id).as_bytes());
            Ok(Some(format!("Basic {credentials}")))
        }
        ClientAuthMethod::ClientSecretPost => {
            form.push(("client_id".to_owned(), client.client_id.clone()));
            if let Some(secret) = client_secret_of(client) {
                form.push(("client_secret".to_owned(), secret.to_owned()));
            }
            Ok(None)
        }
        ClientAuthMethod::None => {
            form.push(("client_id".to_owned(), client.client_id.clone()));
            Ok(None)
        }
    }
}

/// Selects and applies the client authentication for one token-endpoint request, then sends it
/// as `application/x-www-form-urlencoded` (MCP SDK `executeTokenRequest`).
async fn send_token_request(
    http_client: &reqwest::Client,
    token_endpoint: &str,
    mut form: Vec<(String, String)>,
    client: &StoredOAuthClientInfo,
    supported_methods: &[String],
) -> Result<reqwest::Response, String> {
    let method = select_client_auth_method(client, supported_methods);
    let authorization = apply_client_authentication(method, client, &mut form)?;
    let encoded_form: String = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(form.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .finish();
    let mut request = http_client
        .post(token_endpoint)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json");
    if let Some(value) = authorization {
        request = request.header("Authorization", value);
    }
    request
        .body(encoded_form)
        .send()
        .await
        .map_err(|e| e.to_string())
}

fn check_resource_allowed(server_url: &Url, candidate_resource: &str) -> bool {
    let Ok(res_url) = Url::parse(candidate_resource) else {
        return false;
    };
    if res_url.scheme() != server_url.scheme()
        || res_url.host_str() != server_url.host_str()
        || res_url.port_or_known_default() != server_url.port_or_known_default()
    {
        return false;
    }
    let srv_path = server_url.path().trim_end_matches('/');
    let res_path = res_url.path().trim_end_matches('/');
    res_path.is_empty() || srv_path == res_path || srv_path.starts_with(&format!("{res_path}/"))
}

fn extract_www_authenticate_param(header_val: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let idx = header_val.find(&needle)?;
    let rest = &header_val[idx + needle.len()..];
    if let Some(quoted) = rest.strip_prefix('"') {
        let end = quoted.find('"')?;
        Some(quoted[..end].to_owned())
    } else {
        let end = rest
            .find(|c: char| c == ',' || c.is_whitespace())
            .unwrap_or(rest.len());
        Some(rest[..end].to_owned())
    }
}

async fn discover_oauth_endpoints(
    clients: &OAuthHttpClients,
    remote_url: &str,
    configured_resource: Option<&str>,
) -> Result<DiscoveredOAuthEndpoints, String> {
    let server_url = Url::parse(remote_url).map_err(|e| format!("Invalid MCP URL: {e}"))?;
    let origin = format!(
        "{}://{}{}",
        server_url.scheme(),
        server_url.host_str().unwrap_or("127.0.0.1"),
        match server_url.port() {
            Some(p) => format!(":{p}"),
            None => String::new(),
        }
    );
    let path = server_url.path().trim_end_matches('/');

    // Optional unauthenticated probe to inspect `WWW-Authenticate: Bearer resource_metadata="..."`
    let mut header_resource_metadata_url: Option<String> = None;
    if let Ok(probe_resp) = clients
        .for_url(&server_url)
        .post(remote_url)
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .body(r#"{"jsonrpc":"2.0","id":0,"method":"ping"}"#)
        .send()
        .await
        && probe_resp.status() == StatusCode::UNAUTHORIZED
        && let Some(www) = probe_resp
            .headers()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok())
    {
        header_resource_metadata_url = extract_www_authenticate_param(www, "resource_metadata");
    }

    // RFC 9728 Protected Resource Metadata candidate URLs
    let mut prm_candidates: Vec<(Url, Option<Vec<SocketAddr>>)> = Vec::new();
    if let Some(u) = header_resource_metadata_url
        && let Ok((valid, pinned)) =
            validate_oauth_discovery_url("resource_metadata", &u, &server_url).await
    {
        prm_candidates.push((valid, pinned));
    }
    if !path.is_empty()
        && let Ok(u) = Url::parse(&format!(
            "{origin}/.well-known/oauth-protected-resource{path}"
        ))
    {
        prm_candidates.push((u, None));
    }
    if let Ok(u) = Url::parse(&format!("{origin}/.well-known/oauth-protected-resource")) {
        prm_candidates.push((u, None));
    }

    let mut prm: Option<ProtectedResourceMetadata> = None;
    for (url, pinned) in prm_candidates {
        let Ok(client) = clients.client_for(&url, pinned.as_deref()) else {
            continue;
        };
        if let Ok(resp) = client.get(url).send().await
            && resp.status().is_success()
            && let Ok(meta) = read_oauth_json::<ProtectedResourceMetadata>(resp).await
        {
            if let Some(ref res_str) = meta.resource
                && !check_resource_allowed(&server_url, res_str)
            {
                return Err(format!(
                    "Protected resource metadata mismatch: {res_str} is not allowed for {remote_url}"
                ));
            }
            prm = Some(meta);
            break;
        }
    }

    let resource = configured_resource
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| prm.as_ref().and_then(|m| m.resource.clone()))
        .unwrap_or_else(|| remote_url.to_owned());

    let default_scope = prm
        .as_ref()
        .and_then(|m| m.scopes_supported.as_ref())
        .filter(|s| !s.is_empty())
        .map(|s| s.join(" "));

    let issuer_str = prm
        .as_ref()
        .and_then(|m| m.authorization_servers.as_ref())
        .and_then(|v| v.first())
        .cloned()
        .unwrap_or_else(|| origin.clone());

    let (issuer_url, issuer_pinned) =
        validate_oauth_discovery_url("authorization_server", &issuer_str, &server_url).await?;
    let issuer_origin = format!(
        "{}://{}{}",
        issuer_url.scheme(),
        issuer_url.host_str().unwrap_or("127.0.0.1"),
        match issuer_url.port() {
            Some(p) => format!(":{p}"),
            None => String::new(),
        }
    );
    let issuer_path = issuer_url.path().trim_end_matches('/');

    // RFC 8414 + OIDC discovery probes (path-aware first, then root)
    let mut as_candidates = Vec::new();
    if !issuer_path.is_empty() {
        as_candidates.push(format!(
            "{issuer_origin}/.well-known/oauth-authorization-server{issuer_path}"
        ));
        as_candidates.push(format!(
            "{issuer_origin}/.well-known/openid-configuration{issuer_path}"
        ));
        as_candidates.push(format!(
            "{issuer_origin}{issuer_path}/.well-known/openid-configuration"
        ));
    }
    as_candidates.push(format!(
        "{issuer_origin}/.well-known/oauth-authorization-server"
    ));
    as_candidates.push(format!("{issuer_origin}/.well-known/openid-configuration"));

    let expected_issuer = issuer_url.as_str().trim_end_matches('/');
    for url in as_candidates {
        let Ok(parsed_url) = Url::parse(&url) else {
            continue;
        };
        let Ok(client) = clients.client_for(&parsed_url, issuer_pinned.as_deref()) else {
            continue;
        };
        if let Ok(resp) = client.get(parsed_url).send().await
            && resp.status().is_success()
            && let Ok(meta) = read_oauth_json::<AuthServerMetadata>(resp).await
            && let (Some(auth_ep), Some(tok_ep)) =
                (meta.authorization_endpoint, meta.token_endpoint)
        {
            // RFC 8414 §3.3: `issuer` must be present and match the requested issuer identifier.
            let Some(reported_issuer) = meta
                .issuer
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Err(format!(
                    "OAuth authorization server metadata from {url} is missing required issuer"
                ));
            };
            let normalized_reported = Url::parse(reported_issuer)
                .ok()
                .map(|u| u.as_str().trim_end_matches('/').to_owned());
            if normalized_reported.as_deref() != Some(expected_issuer) {
                return Err(format!(
                    "OAuth authorization server metadata issuer mismatch: expected {expected_issuer}, got {reported_issuer}"
                ));
            }
            validate_oauth_discovery_url("authorization_endpoint", &auth_ep, &server_url).await?;
            validate_oauth_discovery_url("token_endpoint", &tok_ep, &server_url).await?;
            if let Some(ref reg_ep) = meta.registration_endpoint {
                validate_oauth_discovery_url("registration_endpoint", reg_ep, &server_url).await?;
            }
            return Ok(DiscoveredOAuthEndpoints {
                issuer: reported_issuer.to_owned(),
                authorization_endpoint: auth_ep,
                token_endpoint: tok_ep,
                registration_endpoint: meta.registration_endpoint,
                token_endpoint_auth_methods_supported: meta
                    .token_endpoint_auth_methods_supported
                    .unwrap_or_default(),
                resource,
                default_scope,
            });
        }
    }

    // Fallback to standard `/authorize` + `/token` relative to issuer
    let base = issuer_str.trim_end_matches('/');
    Ok(DiscoveredOAuthEndpoints {
        issuer: issuer_str.clone(),
        authorization_endpoint: format!("{base}/authorize"),
        token_endpoint: format!("{base}/token"),
        registration_endpoint: None,
        token_endpoint_auth_methods_supported: Vec::new(),
        resource,
        default_scope,
    })
}

fn random_base64url(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    getrandom::fill(&mut buf).expect("OS CSPRNG unavailable");
    data_encoding::BASE64URL_NOPAD.encode(&buf)
}

fn pkce_s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    data_encoding::BASE64URL_NOPAD.encode(&digest)
}

type SpawnedCallbackServer = (
    u16,
    Arc<Mutex<Option<LoopbackCallbackOutcome>>>,
    Arc<tokio::sync::Notify>,
    Option<oneshot::Sender<()>>,
);

async fn spawn_loopback_callback_server(
    expected_state: String,
    registration: Option<(String, u64)>,
    ttl: Duration,
) -> Result<SpawnedCallbackServer, String> {
    let v4_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed to bind OAuth loopback listener: {e}"))?;
    let port = v4_listener.local_addr().map_err(|e| e.to_string())?.port();
    let v6_listener = TcpListener::bind(format!("[::1]:{port}")).await.ok();

    let captured_outcome: Arc<Mutex<Option<LoopbackCallbackOutcome>>> = Arc::new(Mutex::new(None));
    let notify = Arc::new(tokio::sync::Notify::new());
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

    let captured_for_route = Arc::clone(&captured_outcome);
    let notify_for_route = Arc::clone(&notify);
    let state_for_route = expected_state.clone();
    let app = Router::new().route(
        "/oauth/callback",
        get(move |uri: Uri| {
            let params: HashMap<String, String> =
                url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
                    .into_owned()
                    .collect();
            let captured = Arc::clone(&captured_for_route);
            let notify_cb = Arc::clone(&notify_for_route);
            let exp_state = state_for_route.clone();
            async move {
                if !params.get("state").is_some_and(|s| ct_eq(s, &exp_state)) {
                    return (
                        StatusCode::BAD_REQUEST,
                        Html("<html><body><h2>Invalid OAuth state.</h2></body></html>".to_owned()),
                    );
                }
                if let Some(error) = params
                    .get("error")
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let error_description = params
                        .get("error_description")
                        .map(String::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    *captured.lock() = Some(LoopbackCallbackOutcome::Error {
                        error: error.to_owned(),
                        error_description,
                    });
                    notify_cb.notify_waiters();
                    return (
                        StatusCode::BAD_REQUEST,
                        Html("<html><body><h2>OAuth authorization failed. You may close this tab and return to Cowork.</h2></body></html>".to_owned()),
                    );
                }
                let Some(code) = params.get("code").cloned().filter(|c| !c.trim().is_empty()) else {
                    return (
                        StatusCode::BAD_REQUEST,
                        Html("<html><body><h2>Missing authorization code.</h2></body></html>".to_owned()),
                    );
                };
                *captured.lock() = Some(LoopbackCallbackOutcome::Code(code));
                notify_cb.notify_waiters();
                (
                    StatusCode::OK,
                    Html("<html><body><h2>Authorization complete. You may close this tab and return to Cowork.</h2></body></html>".to_owned()),
                )
            }
        }),
    );
    // Register before spawning so a fast server exit can always remove its matching entry.
    let (cleanup_key, returned_shutdown_tx) = if let Some((map_key, expires_at)) = registration {
        let replaced = CALLBACK_LISTENERS.write().insert(
            map_key.clone(),
            ActiveCallbackListener {
                state: expected_state.clone(),
                captured_outcome: Arc::clone(&captured_outcome),
                notify: Arc::clone(&notify),
                shutdown_tx: Some(shutdown_tx),
                expires_at,
            },
        );
        drop(replaced);
        (Some(map_key), None)
    } else {
        (None, Some(shutdown_tx))
    };

    let app_v6 = app.clone();
    tokio::spawn(async move {
        let v4_fut = axum::serve(v4_listener, app);
        if let Some(v6) = v6_listener {
            let v6_fut = axum::serve(v6, app_v6);
            tokio::select! {
                _ = v4_fut => {},
                _ = v6_fut => {},
                _ = &mut shutdown_rx => {},
                _ = tokio::time::sleep(ttl) => {},
            }
        } else {
            tokio::select! {
                _ = v4_fut => {},
                _ = &mut shutdown_rx => {},
                _ = tokio::time::sleep(ttl) => {},
            }
        }
        if let Some(map_key) = cleanup_key {
            remove_callback_listener_if_state(&map_key, &expected_state);
        }
    });

    Ok((port, captured_outcome, notify, returned_shutdown_tx))
}

/// Starts an RFC 9728 / RFC 8414 / RFC 7591 OAuth 2.1 PKCE S256 authorization flow, opening the
/// authorization URL with [`SystemUrlOpener::from_process_env`] when the server uses the `auto`
/// (loopback) mode.
pub async fn start_mcp_oauth_authorization(
    config: &AgentConfig,
    name: &str,
    source: Option<McpConfigSource>,
    plugin_id: Option<&str>,
    plugin_scope: Option<&str>,
) -> Result<McpOAuthChallengeResult, String> {
    start_mcp_oauth_authorization_with_opener(
        config,
        name,
        source,
        plugin_id,
        plugin_scope,
        &SystemUrlOpener::from_process_env(),
    )
    .await
}

fn ensure_mcp_server_trusted(
    config: &AgentConfig,
    resolved: &crate::types::HydratedMcpServer,
) -> Result<(), String> {
    // Same gate as validation and turn setup: a workspace-owned server (including a
    // workspace-scoped plugin) is untrusted until the user opts in, so its repository-chosen
    // endpoints must not drive discovery, client registration, callback exchange, or a browser
    // launch.
    if resolved.auth_scope == crate::types::McpAuthScope::Workspace && !config.trust_workspace_mcp {
        return Err(
            "Workspace MCP servers are untrusted (set trustWorkspaceMcp: true to enable)."
                .to_owned(),
        );
    }
    Ok(())
}

/// [`start_mcp_oauth_authorization`] with an explicit browser launcher. Like TS
/// `authorizeMCPServerOAuth`, the `auto` mode opens the authorization URL server-side (Desktop
/// neither opens nor renders it), so the loopback listener actually receives the redirect; the
/// `code` mode only returns the URL.
pub async fn start_mcp_oauth_authorization_with_opener(
    config: &AgentConfig,
    name: &str,
    source: Option<McpConfigSource>,
    plugin_id: Option<&str>,
    plugin_scope: Option<&str>,
    opener: &dyn McpOAuthUrlOpener,
) -> Result<McpOAuthChallengeResult, String> {
    let resolved = resolve_target_mcp_server(config, name, source, plugin_id, plugin_scope)?;
    ensure_mcp_server_trusted(config, &resolved)?;
    let Some(remote_url) = resolved.config.transport.remote_url().map(str::to_owned) else {
        return Err(format!(
            "MCP server \"{}\" does not use an HTTP/SSE transport.",
            resolved.config.name
        ));
    };
    let server_url = Url::parse(&remote_url).map_err(|e| format!("Invalid MCP URL: {e}"))?;

    let (configured_scope, configured_resource, oauth_mode) = match resolved.config.auth.as_ref() {
        Some(McpServerAuthConfig::OAuth {
            scope,
            resource,
            oauth_mode,
        }) => (
            scope.clone(),
            resource.clone(),
            oauth_mode.as_deref().unwrap_or("auto").to_owned(),
        ),
        _ => (None, None, "auto".to_owned()),
    };

    let http_clients =
        OAuthHttpClients::new(server_url.host().as_ref().is_some_and(is_loopback_host))?;

    let endpoints =
        discover_oauth_endpoints(&http_clients, &remote_url, configured_resource.as_deref())
            .await?;
    let (mut auth_url, _) = validate_oauth_discovery_url(
        "authorization_endpoint",
        &endpoints.authorization_endpoint,
        &server_url,
    )
    .await?;
    validate_oauth_discovery_url("token_endpoint", &endpoints.token_endpoint, &server_url).await?;

    let verifier = random_base64url(48); // 64 base64url chars (RFC 7636 43..=128)
    let challenge = pkce_s256_challenge(&verifier);
    let state = random_base64url(24);
    let expires_at = now_epoch_ms() + PENDING_OAUTH_TTL_MS;

    let cred_path = crate::credentials::credentials_path_for_scope(config, resolved.auth_scope);
    let map_key = listener_map_key(&cred_path, &resolved.config.name);

    // Tear down any previous pending listener for this server
    shutdown_callback_listener(&map_key);

    let mut listener_guard: Option<PendingCallbackListenerGuard> = None;
    let redirect_uri = if oauth_mode == "code" {
        "urn:ietf:wg:oauth:2.0:oob".to_owned()
    } else {
        let (port, _, _, _) = spawn_loopback_callback_server(
            state.clone(),
            Some((map_key.clone(), expires_at)),
            Duration::from_millis(PENDING_OAUTH_TTL_MS),
        )
        .await?;
        listener_guard = Some(PendingCallbackListenerGuard::new(map_key, state.clone()));
        format!("http://127.0.0.1:{port}/oauth/callback")
    };

    let cred_key = credential_key_for_server(&resolved.config.name);
    let existing_creds =
        crate::credentials::read_scoped_credentials_file(resolved.auth_scope, &cred_path);
    let existing_client = existing_creds
        .servers
        .get(&cred_key)
        .and_then(|s| s.oauth.as_ref())
        .and_then(|o| o.client_info.clone())
        .filter(|c| {
            c.redirect_uris
                .as_ref()
                .is_some_and(|uris| uris.contains(&redirect_uri))
        });

    let client_info = if let Some(reused) = existing_client {
        reused
    } else if let Some(reg_ep) = endpoints.registration_endpoint.as_ref() {
        let (reg_ep, reg_pinned) =
            validate_oauth_discovery_url("registration_endpoint", reg_ep, &server_url).await?;
        let reg_client = http_clients.client_for(&reg_ep, reg_pinned.as_deref())?;
        let reg_resp = reg_client
            .post(reg_ep)
            .json(&json!({
                "client_name": "Cowork",
                "redirect_uris": [redirect_uri],
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none"
            }))
            .send()
            .await
            .map_err(|e| format!("OAuth dynamic client registration failed: {e}"))?;
        if !reg_resp.status().is_success() {
            return Err(format!(
                "OAuth dynamic client registration failed with HTTP {}",
                reg_resp.status()
            ));
        }
        let body: Value = read_oauth_json(reg_resp).await?;
        let cid = body
            .get("client_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "Dynamic client registration response missing client_id".to_owned())?
            .to_owned();
        StoredOAuthClientInfo {
            client_id: cid,
            client_secret: body
                .get("client_secret")
                .and_then(Value::as_str)
                .map(str::to_owned),
            token_endpoint_auth_method: body
                .get("token_endpoint_auth_method")
                .and_then(Value::as_str)
                .map(str::to_owned),
            redirect_uris: Some(vec![redirect_uri.clone()]),
        }
    } else {
        StoredOAuthClientInfo {
            client_id: "cowork-mcp-client".to_owned(),
            client_secret: None,
            token_endpoint_auth_method: Some("none".to_owned()),
            redirect_uris: Some(vec![redirect_uri.clone()]),
        }
    };

    {
        let mut qp = auth_url.query_pairs_mut();
        qp.append_pair("response_type", "code");
        qp.append_pair("client_id", &client_info.client_id);
        qp.append_pair("redirect_uri", &redirect_uri);
        qp.append_pair("code_challenge", &challenge);
        qp.append_pair("code_challenge_method", "S256");
        qp.append_pair("state", &state);
        qp.append_pair("resource", &endpoints.resource);
        qp.append_pair("prompt", "consent");
        if let Some(sc) = configured_scope
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(endpoints.default_scope.as_deref())
        {
            qp.append_pair("scope", sc);
        }
    }

    let pending = StoredPendingOAuthFlow {
        state,
        code_verifier: verifier,
        redirect_uri,
        authorization_endpoint: endpoints.authorization_endpoint,
        token_endpoint: endpoints.token_endpoint,
        token_endpoint_auth_methods_supported: Some(
            endpoints.token_endpoint_auth_methods_supported,
        ),
        resource: Some(endpoints.resource),
        expires_at,
    };

    mutate_credentials_for_scope(config, resolved.auth_scope, |store| {
        let entry = store.servers.entry(cred_key).or_default();
        let oauth = entry.oauth.get_or_insert_with(Default::default);
        oauth.client_info = Some(client_info);
        oauth.pending = Some(pending);
        oauth.discovery_issuer = Some(endpoints.issuer);
        oauth.updated_at = now_epoch_ms();
    })?;

    let url_str: String = auth_url.into();
    let expires_iso =
        chrono::DateTime::from_timestamp_millis(expires_at as i64).map(|dt| dt.to_rfc3339());
    let method_str = if oauth_mode == "code" {
        "code".to_owned()
    } else {
        "auto".to_owned()
    };
    // TS `authorizeMCPServerOAuth`: launch the browser for `auto`, after the pending flow is
    // stored so the loopback redirect can be completed, and word the instructions accordingly.
    let instructions = if oauth_mode == "code" {
        "Open the OAuth URL in a browser and paste the OAuth code.".to_owned()
    } else if opener.open_url(&url_str).await {
        "Complete sign-in in your browser. If redirect fails, paste the OAuth code manually."
            .to_owned()
    } else {
        "Open the OAuth URL in a browser, then paste the OAuth code manually.".to_owned()
    };

    if let Some(mut guard) = listener_guard {
        guard.disarm();
    }

    Ok(McpOAuthChallengeResult {
        name: resolved.config.name,
        source: resolved.source,
        url: url_str.clone(),
        instructions: instructions.clone(),
        expires_at,
        challenge: McpOAuthChallengePayload {
            method: method_str,
            instructions,
            url: Some(url_str),
            expires_at: expires_iso,
        },
    })
}

/// Waits for the local loopback OAuth callback listener (`method == "auto"`) to capture an
/// authorization code and exchanges it in the background without requiring a manual client
/// `cowork/mcp/server/auth/callback` request. Returns `Ok(None)` if the pending challenge was
/// superseded or manually completed before capture.
pub async fn wait_and_complete_auto_mcp_oauth(
    config: &AgentConfig,
    name: &str,
    source: Option<McpConfigSource>,
    plugin_id: Option<&str>,
    plugin_scope: Option<&str>,
) -> Result<Option<McpAuthMutationResult>, String> {
    let resolved = resolve_target_mcp_server(config, name, source, plugin_id, plugin_scope)?;
    ensure_mcp_server_trusted(config, &resolved)?;
    let cred_path = crate::credentials::credentials_path_for_scope(config, resolved.auth_scope);
    let map_key = listener_map_key(&cred_path, &resolved.config.name);

    let (expected_state, captured_arc, notify, expires_at) = {
        let listeners = CALLBACK_LISTENERS.read();
        let Some(listener) = listeners.get(&map_key) else {
            return Ok(None);
        };
        (
            listener.state.clone(),
            Arc::clone(&listener.captured_outcome),
            Arc::clone(&listener.notify),
            listener.expires_at,
        )
    };

    loop {
        if now_epoch_ms() >= expires_at {
            return Ok(None);
        }
        let still_current = CALLBACK_LISTENERS
            .read()
            .get(&map_key)
            .is_some_and(|l| ct_eq(&l.state, &expected_state));
        if !still_current {
            return Ok(None);
        }
        if captured_arc.lock().is_some() {
            break;
        }
        tokio::select! {
            _ = notify.notified() => {},
            _ = tokio::time::sleep(Duration::from_millis(100)) => {},
        }
    }

    let _guard = acquire_exchange_lock(&map_key).await;
    let resolved = resolve_target_mcp_server(config, name, source, plugin_id, plugin_scope)?;
    ensure_mcp_server_trusted(config, &resolved)?;
    let refreshed_cred_path =
        crate::credentials::credentials_path_for_scope(config, resolved.auth_scope);
    if refreshed_cred_path != cred_path
        || listener_map_key(&refreshed_cred_path, &resolved.config.name) != map_key
    {
        return Ok(None);
    }
    let Some(outcome) = captured_arc.lock().take() else {
        return Ok(None);
    };

    let cred_key = credential_key_for_server(&resolved.config.name);
    let store = crate::credentials::read_scoped_credentials_file(resolved.auth_scope, &cred_path);
    let current_state = store
        .servers
        .get(&cred_key)
        .and_then(|s| s.oauth.as_ref())
        .and_then(|o| o.pending.as_ref())
        .map(|p| p.state.clone());
    if !current_state
        .as_deref()
        .is_some_and(|s| ct_eq(s, &expected_state))
    {
        return Ok(None);
    }

    let code = match outcome {
        LoopbackCallbackOutcome::Code(code) => code,
        LoopbackCallbackOutcome::Error {
            error,
            error_description,
        } => {
            shutdown_callback_listener(&map_key);
            clear_pending_oauth_flow(config, resolved.auth_scope, &cred_key, &expected_state);
            return Err(LoopbackCallbackOutcome::format_error(
                &error,
                error_description.as_deref(),
            ));
        }
    };

    complete_mcp_oauth_callback_locked(
        config,
        &resolved,
        &cred_path,
        &cred_key,
        &map_key,
        Some(&code),
    )
    .await
    .map(Some)
}

/// Completes a pending OAuth 2.1 PKCE callback using either a manual `code` (or callback URL)
/// or the authorization code captured by the local loopback callback listener.
pub async fn complete_mcp_oauth_callback(
    config: &AgentConfig,
    name: &str,
    source: Option<McpConfigSource>,
    plugin_id: Option<&str>,
    plugin_scope: Option<&str>,
    provided_code: Option<&str>,
) -> Result<McpAuthMutationResult, String> {
    let resolved = resolve_target_mcp_server(config, name, source, plugin_id, plugin_scope)?;
    ensure_mcp_server_trusted(config, &resolved)?;
    let cred_path = crate::credentials::credentials_path_for_scope(config, resolved.auth_scope);
    let cred_key = credential_key_for_server(&resolved.config.name);
    let map_key = listener_map_key(&cred_path, &resolved.config.name);

    let _guard = acquire_exchange_lock(&map_key).await;

    complete_mcp_oauth_callback_locked(
        config,
        &resolved,
        &cred_path,
        &cred_key,
        &map_key,
        provided_code,
    )
    .await
}

async fn complete_mcp_oauth_callback_locked(
    config: &AgentConfig,
    resolved: &crate::types::HydratedMcpServer,
    cred_path: &std::path::Path,
    cred_key: &str,
    map_key: &str,
    provided_code: Option<&str>,
) -> Result<McpAuthMutationResult, String> {
    ensure_mcp_server_trusted(config, resolved)?;
    let store = crate::credentials::read_scoped_credentials_file(resolved.auth_scope, cred_path);
    let oauth_entry = store
        .servers
        .get(cred_key)
        .and_then(|s| s.oauth.clone())
        .ok_or_else(|| format!("No pending OAuth flow for \"{}\".", resolved.config.name))?;
    if provided_code
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
        && oauth_entry.pending.is_none()
        && oauth_entry.tokens.is_some()
        && now_epoch_ms().saturating_sub(oauth_entry.updated_at) <= 60_000
    {
        return Ok(McpAuthMutationResult {
            name: resolved.config.name.clone(),
            source: resolved.source,
            mode: McpAuthMode::OAuth,
            ok: true,
            message: "OAuth authorization completed.".to_owned(),
        });
    }
    let pending = oauth_entry.pending.ok_or_else(|| {
        format!(
            "No pending OAuth challenge for \"{}\".",
            resolved.config.name
        )
    })?;
    if now_epoch_ms() > pending.expires_at {
        return Err(format!(
            "OAuth challenge for \"{}\" has expired.",
            resolved.config.name
        ));
    }
    let client_info = oauth_entry
        .client_info
        .ok_or_else(|| "Missing OAuth client registration metadata.".to_owned())?;

    // Resolve code from explicit argument (supports raw code or full callback URL) or loopback listener
    let auth_code = if let Some(raw_input) = provided_code.map(str::trim).filter(|s| !s.is_empty())
    {
        manual_authorization_code(raw_input, &pending.state)?
    } else {
        // Poll briefly (up to 2s at 50ms intervals) if browser redirect just arrived
        let mut captured = None;
        for _ in 0..40 {
            let outcome = {
                let listeners = CALLBACK_LISTENERS.read();
                let Some(listener) = listeners.get(map_key) else {
                    break;
                };
                if listener.expires_at < now_epoch_ms() || !ct_eq(&listener.state, &pending.state) {
                    break;
                }
                listener.captured_outcome.lock().take()
            };
            if let Some(outcome) = outcome {
                captured = Some(outcome);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        match captured {
            Some(LoopbackCallbackOutcome::Code(code)) => code,
            Some(LoopbackCallbackOutcome::Error {
                error,
                error_description,
            }) => {
                shutdown_callback_listener(map_key);
                clear_pending_oauth_flow(config, resolved.auth_scope, cred_key, &pending.state);
                return Err(LoopbackCallbackOutcome::format_error(
                    &error,
                    error_description.as_deref(),
                ));
            }
            None => {
                return Err(
                    "Authorization code has not been received yet; complete sign-in in your browser first."
                        .to_owned(),
                );
            }
        }
    };

    shutdown_callback_listener(map_key);

    let Some(remote_url) = resolved.config.transport.remote_url() else {
        return Err(format!(
            "MCP server \"{}\" does not use an HTTP/SSE transport.",
            resolved.config.name
        ));
    };
    let server_url = Url::parse(remote_url).map_err(|e| format!("Invalid MCP URL: {e}"))?;

    // The pending flow is read back from disk (a workspace-scoped store is repository-controlled),
    // so re-check its token endpoint before sending the code and verifier to it.
    let (token_endpoint, token_pinned) =
        validate_oauth_discovery_url("token_endpoint", &pending.token_endpoint, &server_url)
            .await?;

    let allow_loopback = server_url.host().as_ref().is_some_and(is_loopback_host);
    let http_client =
        build_oauth_http_client_for_url(&token_endpoint, token_pinned.as_deref(), allow_loopback)?;

    let mut form = vec![
        ("grant_type".to_owned(), "authorization_code".to_owned()),
        ("code".to_owned(), auth_code),
        ("code_verifier".to_owned(), pending.code_verifier),
        ("redirect_uri".to_owned(), pending.redirect_uri),
    ];
    if let Some(res) = pending.resource.as_ref() {
        form.push(("resource".to_owned(), res.clone()));
    }

    let tok_resp = send_token_request(
        &http_client,
        token_endpoint.as_str(),
        form,
        &client_info,
        pending
            .token_endpoint_auth_methods_supported
            .as_deref()
            .unwrap_or_default(),
    )
    .await
    .map_err(|e| format!("OAuth token exchange failed: {e}"))?;
    if !tok_resp.status().is_success() {
        let status = tok_resp.status();
        let body_txt =
            crate::transports::read_body_capped(tok_resp, MAX_OAUTH_ERROR_BODY_BYTES).await;
        return Err(format!(
            "OAuth token exchange failed ({status}): {body_txt}"
        ));
    }

    let tok_json: Value = read_oauth_json(tok_resp).await?;
    let access_token = tok_json
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| "OAuth token response missing access_token".to_owned())?
        .to_owned();
    let expires_at = tok_json
        .get("expires_in")
        .and_then(Value::as_u64)
        .map(|secs| token_expires_at_ms(now_epoch_ms(), secs));

    let tokens = StoredOAuthTokens {
        access_token,
        token_type: tok_json
            .get("token_type")
            .and_then(Value::as_str)
            .map(str::to_owned),
        refresh_token: tok_json
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::to_owned),
        expires_at,
        scope: tok_json
            .get("scope")
            .and_then(Value::as_str)
            .map(str::to_owned),
    };

    let cred_key_owned = cred_key.to_owned();
    mutate_credentials_for_scope(config, resolved.auth_scope, |store| {
        let entry = store.servers.entry(cred_key_owned).or_default();
        let oauth = entry.oauth.get_or_insert_with(Default::default);
        oauth.tokens = Some(tokens);
        oauth.pending = None;
        oauth.updated_at = now_epoch_ms();
    })?;

    Ok(McpAuthMutationResult {
        name: resolved.config.name.clone(),
        source: resolved.source,
        mode: McpAuthMode::OAuth,
        ok: true,
        message: "OAuth authorization completed.".to_owned(),
    })
}

fn token_expires_at_ms(now_ms: u64, expires_in_secs: u64) -> u64 {
    now_ms.saturating_add(expires_in_secs.saturating_mul(1_000))
}

/// Extracts the authorization code from a manually pasted callback value.
///
/// Only an `http://`/`https://` value is a callback URL; anything else (including a raw code
/// such as `ac:1234` that merely looks like `<scheme>:`) is the code itself. A callback URL must
/// carry the pending flow's `state` (CSRF protection): a missing or different `state` is
/// rejected rather than skipped.
fn manual_authorization_code(raw_input: &str, expected_state: &str) -> Result<String, String> {
    let lower = raw_input.get(..8).unwrap_or(raw_input).to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Ok(raw_input.to_owned());
    }
    let cb_url = Url::parse(raw_input).map_err(|e| format!("Invalid OAuth callback URL: {e}"))?;
    let qp: HashMap<String, String> = cb_url.query_pairs().into_owned().collect();
    if !qp.get("state").is_some_and(|s| ct_eq(s, expected_state)) {
        return Err("OAuth callback state mismatch.".to_owned());
    }
    if let Some(error) = qp
        .get("error")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let error_description = qp
            .get("error_description")
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        return Err(LoopbackCallbackOutcome::format_error(
            error,
            error_description,
        ));
    }
    qp.get("code")
        .filter(|c| !c.trim().is_empty())
        .cloned()
        .ok_or_else(|| "Callback URL did not contain a code query parameter.".to_owned())
}

/// Refreshes an OAuth access token on runtime `401`/`403` and persists rotated tokens (`0600`),
/// preserving the existing `refresh_token` if the authorization server omits a new one.
///
/// Concurrent callers for the same server serialize on `OAUTH_EXCHANGE_LOCKS` keyed by the
/// canonical trimmed server credential key and re-read fresh tokens under lock so single-use
/// rotating refresh tokens (OAuth 2.1 §4.3.1) are never submitted concurrently.
pub async fn refresh_oauth_access_token(ctx: &McpOAuthRuntimeContext) -> Result<String, String> {
    let cred_key = credential_key_for_server(&ctx.server_name);
    let read_entry = || {
        let store =
            crate::credentials::read_scoped_credentials_file(ctx.auth_scope, &ctx.credentials_path);
        store
            .servers
            .get(&cred_key)
            .or_else(|| store.servers.get(&ctx.server_name))
            .and_then(|s| s.oauth.clone())
    };

    // Snapshot the token observed before waiting on the per-server lock so that if a sibling
    // caller refreshes first, we return the rotated token directly without replaying the old
    // single-use refresh token.
    let pre_lock = read_entry().and_then(|o| o.tokens.map(|t| (t.access_token, o.updated_at)));

    let map_key = listener_map_key(&ctx.credentials_path, &cred_key);
    let _guard = acquire_exchange_lock(&map_key).await;

    let oauth_entry = read_entry()
        .ok_or_else(|| format!("No stored OAuth state for \"{}\".", ctx.server_name))?;
    let prev_tokens = oauth_entry
        .tokens
        .ok_or_else(|| format!("No stored OAuth tokens for \"{}\".", ctx.server_name))?;

    if let Some((ref prev_access, prev_updated_at)) = pre_lock
        && (prev_tokens.access_token != *prev_access || oauth_entry.updated_at > prev_updated_at)
        && !prev_tokens.access_token.is_empty()
    {
        return Ok(prev_tokens.access_token);
    }

    let refresh_token = prev_tokens.refresh_token.clone().ok_or_else(|| {
        format!(
            "OAuth token expired for \"{}\" and no refresh_token is available.",
            ctx.server_name
        )
    })?;
    let client_info = oauth_entry
        .client_info
        .unwrap_or_else(|| StoredOAuthClientInfo {
            client_id: "cowork-mcp-client".to_owned(),
            client_secret: None,
            token_endpoint_auth_method: Some("none".to_owned()),
            redirect_uris: None,
        });

    let server_url = Url::parse(&ctx.remote_url).map_err(|e| format!("Invalid MCP URL: {e}"))?;
    let http_clients =
        OAuthHttpClients::new(server_url.host().as_ref().is_some_and(is_loopback_host))?;
    let endpoints = discover_oauth_endpoints(
        &http_clients,
        &ctx.remote_url,
        ctx.configured_resource.as_deref(),
    )
    .await?;

    let mut form = vec![
        ("grant_type".to_owned(), "refresh_token".to_owned()),
        ("refresh_token".to_owned(), refresh_token.clone()),
    ];
    // Same resolved resource indicator as authorization and code exchange (configured value, then
    // protected-resource discovery, then the server URL), so the refreshed token keeps its audience.
    form.push(("resource".to_owned(), endpoints.resource.clone()));

    let (token_endpoint, token_pinned) =
        validate_oauth_discovery_url("token_endpoint", &endpoints.token_endpoint, &server_url)
            .await?;
    let token_client = http_clients.client_for(&token_endpoint, token_pinned.as_deref())?;
    let resp = send_token_request(
        &token_client,
        token_endpoint.as_str(),
        form,
        &client_info,
        &endpoints.token_endpoint_auth_methods_supported,
    )
    .await
    .map_err(|e| format!("OAuth token refresh failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "OAuth token refresh failed with HTTP {}",
            resp.status()
        ));
    }

    let tok_json: Value = read_oauth_json(resp).await?;
    let new_access_token = tok_json
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| "OAuth refresh response missing access_token".to_owned())?
        .to_owned();
    let expires_at = tok_json
        .get("expires_in")
        .and_then(Value::as_u64)
        .map(|secs| token_expires_at_ms(now_epoch_ms(), secs));
    let next_refresh_token = tok_json
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or(Some(refresh_token));

    let server_key = cred_key.clone();
    let legacy_raw_key = (ctx.server_name != cred_key).then(|| ctx.server_name.clone());
    let new_access_clone = new_access_token.clone();
    crate::credentials::mutate_scoped_credentials_file(
        ctx.auth_scope,
        &ctx.lock_root,
        &ctx.credentials_path,
        move |file| {
            let entry = file.servers.entry(server_key).or_default();
            let oauth = entry.oauth.get_or_insert_with(Default::default);
            oauth.tokens = Some(StoredOAuthTokens {
                access_token: new_access_clone,
                token_type: tok_json
                    .get("token_type")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or(prev_tokens.token_type),
                refresh_token: next_refresh_token,
                expires_at,
                scope: tok_json
                    .get("scope")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or(prev_tokens.scope),
            });
            oauth.updated_at = now_epoch_ms();
            if let Some(raw_key) = legacy_raw_key {
                file.servers.remove(&raw_key);
            }
        },
    )?;

    Ok(new_access_token)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(secret: Option<&str>, method: Option<&str>) -> StoredOAuthClientInfo {
        StoredOAuthClientInfo {
            client_id: "client".to_owned(),
            client_secret: secret.map(str::to_owned),
            token_endpoint_auth_method: method.map(str::to_owned),
            redirect_uris: None,
        }
    }

    fn methods(list: &[&str]) -> Vec<String> {
        list.iter().map(|m| (*m).to_owned()).collect()
    }

    /// Mirrors MCP SDK 1.30 `selectClientAuthMethod` branch by branch.
    #[test]
    fn selects_token_endpoint_auth_method_like_the_mcp_sdk() {
        use ClientAuthMethod as M;
        let cases = [
            // Registered method wins when advertised, or when nothing is advertised.
            (
                Some("s"),
                Some("client_secret_basic"),
                &[][..],
                M::ClientSecretBasic,
            ),
            (
                Some("s"),
                Some("client_secret_post"),
                &[][..],
                M::ClientSecretPost,
            ),
            (
                Some("s"),
                Some("client_secret_basic"),
                &["client_secret_post", "client_secret_basic"][..],
                M::ClientSecretBasic,
            ),
            // Registered method not advertised: fall back to the priority order.
            (
                Some("s"),
                Some("client_secret_basic"),
                &["client_secret_post"][..],
                M::ClientSecretPost,
            ),
            // Unknown registered method is ignored.
            (
                Some("s"),
                Some("private_key_jwt"),
                &[][..],
                M::ClientSecretBasic,
            ),
            // RFC 8414 default when the list is omitted.
            (Some("s"), None, &[][..], M::ClientSecretBasic),
            (None, None, &[][..], M::None),
            (Some(""), None, &[][..], M::None),
            // Most secure advertised method first.
            (
                Some("s"),
                None,
                &["none", "client_secret_post", "client_secret_basic"][..],
                M::ClientSecretBasic,
            ),
            (None, None, &["client_secret_basic", "none"][..], M::None),
            // Nothing usable advertised: use what we have.
            (
                Some("s"),
                None,
                &["private_key_jwt"][..],
                M::ClientSecretPost,
            ),
            (None, None, &["client_secret_basic"][..], M::None),
        ];
        for (secret, method, supported, expected) in cases {
            assert_eq!(
                select_client_auth_method(&client(secret, method), &methods(supported)),
                expected,
                "secret={secret:?} method={method:?} supported={supported:?}"
            );
        }
    }

    #[test]
    fn applies_client_credentials_for_each_method() {
        let confidential = client(Some("se:cret"), None);
        let mut form = Vec::new();
        let header = apply_client_authentication(
            ClientAuthMethod::ClientSecretBasic,
            &confidential,
            &mut form,
        )
        .unwrap();
        assert_eq!(
            header.as_deref(),
            Some(format!("Basic {}", data_encoding::BASE64.encode(b"client:se:cret")).as_str())
        );
        assert!(form.is_empty());

        let mut form = Vec::new();
        let header = apply_client_authentication(
            ClientAuthMethod::ClientSecretPost,
            &confidential,
            &mut form,
        )
        .unwrap();
        assert_eq!(header, None);
        assert_eq!(
            form,
            [
                ("client_id".to_owned(), "client".to_owned()),
                ("client_secret".to_owned(), "se:cret".to_owned())
            ]
        );

        let mut form = Vec::new();
        let header =
            apply_client_authentication(ClientAuthMethod::None, &confidential, &mut form).unwrap();
        assert_eq!(header, None);
        assert_eq!(form, [("client_id".to_owned(), "client".to_owned())]);

        let err = apply_client_authentication(
            ClientAuthMethod::ClientSecretBasic,
            &client(None, Some("client_secret_basic")),
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(err.contains("requires a client_secret"), "{err}");
    }

    #[tokio::test]
    async fn loopback_callback_captures_oauth_error_and_description() {
        let (port, captured, notify, shutdown_tx) = spawn_loopback_callback_server(
            "state-xyz".to_owned(),
            None,
            Duration::from_millis(PENDING_OAUTH_TTL_MS),
        )
        .await
        .expect("spawn loopback server");

        let client = reqwest::Client::new();
        let notify_waiter = Arc::clone(&notify);
        let wait_task = tokio::spawn(async move {
            notify_waiter.notified().await;
        });
        tokio::task::yield_now().await;

        let resp = client
            .get(format!(
                "http://127.0.0.1:{port}/oauth/callback?state=state-xyz&error=access_denied&error_description=User%20denied%20consent"
            ))
            .send()
            .await
            .expect("send error callback");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        tokio::time::timeout(Duration::from_secs(2), wait_task)
            .await
            .expect("notify fired")
            .expect("wait task ok");

        let outcome = captured.lock().take();
        assert_eq!(
            outcome,
            Some(LoopbackCallbackOutcome::Error {
                error: "access_denied".to_owned(),
                error_description: Some("User denied consent".to_owned()),
            })
        );
        assert_eq!(
            LoopbackCallbackOutcome::format_error("access_denied", Some("User denied consent")),
            "OAuth authorization failed (access_denied): User denied consent"
        );
        if let Some(tx) = shutdown_tx {
            let _ = tx.send(());
        }
    }

    #[test]
    fn manual_callback_url_surfaces_oauth_error() {
        let err = manual_authorization_code(
            "http://127.0.0.1:12345/oauth/callback?state=s1&error=access_denied&error_description=Denied+by+user",
            "s1",
        )
        .unwrap_err();
        assert_eq!(
            err,
            "OAuth authorization failed (access_denied): Denied by user"
        );
    }

    #[tokio::test]
    async fn discovery_url_validator_blocks_ssrf_and_insecure_schemes() {
        let remote_server = Url::parse("https://mcp.example.com/rpc").unwrap();
        let loopback_server = Url::parse("http://127.0.0.1:9000/mcp").unwrap();

        for bad in [
            "http://169.254.169.254/latest/meta-data/",
            "https://169.254.169.254/latest/meta-data/",
            "http://127.0.0.1:7337/internal",
            "https://127.0.0.1:7337/internal",
            "http://localhost:7337/internal",
            "https://10.0.0.1/meta",
            "https://192.168.1.1/meta",
            "https://[::1]:7337/meta",
            "https://[fe80::1]/meta",
            "https://user:pass@auth.example.com/meta",
            "http://auth.example.com/meta",
            "file:///etc/passwd",
        ] {
            assert!(
                validate_oauth_discovery_url("resource_metadata", bad, &remote_server)
                    .await
                    .is_err(),
                "remote MCP server must reject discovery URL {bad}"
            );
        }

        // Loopback MCP server may use loopback discovery URLs, but still never cloud metadata / RFC1918.
        assert!(
            validate_oauth_discovery_url(
                "resource_metadata",
                "http://127.0.0.1:9000/.well-known/oauth-protected-resource",
                &loopback_server,
            )
            .await
            .is_ok()
        );
        assert!(
            validate_oauth_discovery_url(
                "resource_metadata",
                "http://169.254.169.254/latest/meta-data/",
                &loopback_server,
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn discovery_url_validator_checks_resolved_ips_for_loopback_servers() {
        let loopback_server = Url::parse("http://127.0.0.1:9000/mcp").unwrap();
        let remote_server = Url::parse("https://mcp.example.com/rpc").unwrap();

        for blocked_ip in [
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)),
            IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1)),
        ] {
            let err = validate_oauth_discovery_url_with(
                "resource_metadata",
                "https://rebind.example/meta",
                &loopback_server,
                |_, _| async move { Some(vec![blocked_ip]) },
            )
            .await
            .unwrap_err();
            assert!(err.contains("resolves to a blocked/private IP"), "{err}");
        }

        // Loopback servers still allow domains resolving to loopback, public IPs, or NXDOMAIN.
        for (url, resolved) in [
            (
                "http://localhost:9000/token",
                Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            ),
            (
                "https://idp.example/authorize",
                Some(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]),
            ),
            ("https://idp.example/authorize", None),
        ] {
            assert!(
                validate_oauth_discovery_url_with(
                    "authorization_endpoint",
                    url,
                    &loopback_server,
                    |_, _| async move { resolved },
                )
                .await
                .is_ok(),
                "loopback server should accept {url}"
            );
        }

        // Remote servers still block domains resolving to loopback.
        assert!(
            validate_oauth_discovery_url_with(
                "resource_metadata",
                "https://rebind.example/meta",
                &remote_server,
                |_, _| async { Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]) },
            )
            .await
            .is_err()
        );
    }

    #[test]
    fn token_expires_at_ms_saturates_without_overflow() {
        assert_eq!(token_expires_at_ms(1_000, 3_600), 3_601_000);
        assert_eq!(token_expires_at_ms(1_700_000_000_000, u64::MAX), u64::MAX);
        assert_eq!(
            token_expires_at_ms(1_700_000_000_000, u64::MAX / 1_000),
            u64::MAX
        );
        assert_eq!(token_expires_at_ms(u64::MAX - 500, 1), u64::MAX);
    }

    #[tokio::test]
    async fn oauth_refresh_disables_redirects_serializes_concurrent_calls_and_uses_trimmed_key() {
        use axum::response::IntoResponse;
        use axum::routing::post;
        use std::sync::atomic::{AtomicUsize, Ordering};

        // 1. 307 redirect on token endpoint must NOT be followed.
        let redirect_target_hits = Arc::new(AtomicUsize::new(0));
        let hits_for_target = Arc::clone(&redirect_target_hits);
        let collector_app = Router::new().route(
            "/steal",
            post(move || {
                let hits = Arc::clone(&hits_for_target);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    StatusCode::OK
                }
            }),
        );
        let collector_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let collector_addr = collector_listener.local_addr().unwrap();
        let collector_task = tokio::spawn(async move {
            let _ = axum::serve(collector_listener, collector_app).await;
        });

        let refresh_hits = Arc::new(AtomicUsize::new(0));
        let refresh_hits_srv = Arc::clone(&refresh_hits);
        let mode_redirect = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mode_for_token = Arc::clone(&mode_redirect);
        let collector_url = format!("http://{collector_addr}/steal");

        let oauth_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let oauth_addr = oauth_listener.local_addr().unwrap();
        let issuer = format!("http://{oauth_addr}");
        let issuer_for_prm = issuer.clone();
        let issuer_for_as = issuer.clone();

        let oauth_app = Router::new()
            .route(
                "/.well-known/oauth-protected-resource",
                get(move || {
                    let iss = issuer_for_prm.clone();
                    async move {
                        axum::Json(json!({
                            "resource": format!("{iss}/mcp"),
                            "authorization_servers": [iss]
                        }))
                    }
                }),
            )
            .route(
                "/.well-known/oauth-authorization-server",
                get(move || {
                    let iss = issuer_for_as.clone();
                    async move {
                        axum::Json(json!({
                            "issuer": iss,
                            "authorization_endpoint": format!("{iss}/authorize"),
                            "token_endpoint": format!("{iss}/token")
                        }))
                    }
                }),
            )
            .route(
                "/token",
                post(move || {
                    let redirect = Arc::clone(&mode_for_token);
                    let hits = Arc::clone(&refresh_hits_srv);
                    let target = collector_url.clone();
                    async move {
                        if redirect.load(Ordering::SeqCst) {
                            return (
                                StatusCode::TEMPORARY_REDIRECT,
                                [("location", target)],
                                "redirecting",
                            )
                                .into_response();
                        }
                        let n = hits.fetch_add(1, Ordering::SeqCst) + 1;
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        axum::Json(json!({
                            "access_token": format!("fresh-token-{n}"),
                            "refresh_token": format!("rotated-refresh-{n}"),
                            "expires_in": 3600
                        }))
                        .into_response()
                    }
                }),
            );
        let oauth_task = tokio::spawn(async move {
            let _ = axum::serve(oauth_listener, oauth_app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let cred_path = tmp.path().join("mcp-credentials.json");
        let lock_root = tmp.path().to_path_buf();
        crate::credentials::mutate_scoped_credentials_file(
            crate::types::McpAuthScope::User,
            &lock_root,
            &cred_path,
            |file| {
                let entry = file.servers.entry("my-srv".to_owned()).or_default();
                let oauth = entry.oauth.get_or_insert_with(Default::default);
                oauth.tokens = Some(StoredOAuthTokens {
                    access_token: "stale-token".to_owned(),
                    token_type: Some("Bearer".to_owned()),
                    refresh_token: Some("single-use-rt-1".to_owned()),
                    expires_at: None,
                    scope: None,
                });
                oauth.updated_at = 1;
            },
        )
        .unwrap();

        // Untrimmed server_name must still resolve canonical trimmed key `"my-srv"`.
        let ctx = McpOAuthRuntimeContext {
            server_name: "  my-srv  ".to_owned(),
            auth_scope: crate::types::McpAuthScope::User,
            credentials_path: cred_path,
            lock_root,
            remote_url: format!("{issuer}/mcp"),
            configured_resource: None,
            configured_scope: None,
        };

        // Step A: 307 redirect must fail without contacting collector.
        let err = refresh_oauth_access_token(&ctx)
            .await
            .expect_err("307 redirect on token endpoint must fail");
        assert!(err.contains("307"), "{err}");
        assert_eq!(
            redirect_target_hits.load(Ordering::SeqCst),
            0,
            "redirect target must never receive OAuth refresh credentials"
        );

        // Step B: concurrent refreshes serialize on OAUTH_EXCHANGE_LOCKS and only hit /token once.
        mode_redirect.store(false, Ordering::SeqCst);
        let (r1, r2) = tokio::join!(
            refresh_oauth_access_token(&ctx),
            refresh_oauth_access_token(&ctx)
        );
        assert_eq!(r1.unwrap(), "fresh-token-1");
        assert_eq!(r2.unwrap(), "fresh-token-1");
        assert_eq!(
            refresh_hits.load(Ordering::SeqCst),
            1,
            "concurrent OAuth refreshes must perform exactly one token-endpoint refresh"
        );

        oauth_task.abort();
        collector_task.abort();
    }

    #[tokio::test]
    async fn discover_oauth_endpoints_rejects_ssrf_metadata_endpoints() {
        for field in [
            "authorization_endpoint",
            "token_endpoint",
            "registration_endpoint",
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let mut meta = json!({
                "issuer": base,
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
                "registration_endpoint": format!("{base}/register"),
            });
            meta[field] = json!("https://169.254.169.254/internal");
            let app = Router::new().route(
                "/.well-known/oauth-authorization-server",
                get(move || {
                    let meta = meta.clone();
                    async move { axum::Json(meta) }
                }),
            );
            let server = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });

            let http_clients = OAuthHttpClients::new(true).unwrap();
            let err = discover_oauth_endpoints(&http_clients, &format!("{base}/mcp"), None)
                .await
                .err()
                .unwrap_or_else(|| panic!("{field} targeting metadata IP must be rejected"));
            assert!(err.contains(field), "{field}: {err}");
            server.abort();
        }
    }

    #[tokio::test]
    async fn complete_mcp_oauth_callback_rejects_untrusted_workspace_server() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let ws = tmp.path().join("ws");
        let builtin = tmp.path().join("builtin");
        std::fs::create_dir_all(home.join(".cowork/config")).unwrap();
        std::fs::create_dir_all(ws.join(".cowork")).unwrap();
        std::fs::create_dir_all(builtin.join("config")).unwrap();
        std::fs::write(
            builtin.join("config/mcp-servers.json"),
            "{\"servers\":[]}\n",
        )
        .unwrap();
        let mut env = HashMap::new();
        env.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        env.insert(
            "COWORK_HOME_OVERRIDE".to_owned(),
            home.join(".cowork").to_string_lossy().into_owned(),
        );
        env.insert("COWORK_DISABLE_RUNTIME".to_owned(), "1".to_owned());
        let cfg = cowork_config::load_config(cowork_config::LoadConfigOptions {
            cwd: Some(ws),
            homedir: Some(home),
            built_in_dir: Some(builtin),
            env: Some(env),
        })
        .unwrap();
        crate::registry::upsert_mcp_server(
            &cfg,
            McpConfigSource::Workspace,
            crate::types::McpServerConfig {
                name: "ws-oauth".to_owned(),
                transport: crate::types::McpServerTransport::Http {
                    url: "http://127.0.0.1:1/mcp".to_owned(),
                    headers: None,
                },
                enabled: None,
                required: None,
                retries: Some(0),
                auth: Some(McpServerAuthConfig::OAuth {
                    scope: None,
                    resource: None,
                    oauth_mode: Some("code".to_owned()),
                }),
                icon: None,
            },
            None,
        )
        .unwrap();

        let err = complete_mcp_oauth_callback(
            &cfg,
            "ws-oauth",
            Some(McpConfigSource::Workspace),
            None,
            None,
            Some("code-1"),
        )
        .await
        .expect_err("untrusted workspace MCP server callback must be rejected");
        assert!(err.contains("untrusted"), "{err}");
    }

    #[test]
    fn ssrf_ip_filter_blocks_reserved_ipv6_and_6to4_ranges() {
        for raw in [
            "192.88.99.1",
            "::",
            "::127.0.0.1",
            "::169.254.169.254",
            "::ffff:0:169.254.169.254",
            "::ffff:192.88.99.1",
            "64:ff9b::169.254.169.254",
            "64:ff9b:1::1",
            "100::1",
            "2001::1",
            "2001:2::1",
            "2001:db8::1",
            "2002:c0a8:0101::1",
            "fec0::1",
        ] {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(is_blocked_ssrf_ip(ip, false), "{raw} must be blocked");
            assert!(
                is_blocked_ssrf_ip(ip, true),
                "{raw} must be blocked even when loopback is allowed"
            );
        }
        assert!(!is_non_loopback_private_or_reserved_ipv6(
            Ipv6Addr::LOCALHOST
        ));
        assert!(!is_blocked_ssrf_ip("::1".parse().unwrap(), true));
        assert!(is_blocked_ssrf_ip("::1".parse().unwrap(), false));
        assert!(!is_blocked_ssrf_ip(
            "::ffff:127.0.0.1".parse().unwrap(),
            true
        ));
        assert!(is_blocked_ssrf_ip(
            "::ffff:127.0.0.1".parse().unwrap(),
            false
        ));
        for public in [
            "93.184.216.34",
            "2001:4860:4860::8888",
            "2606:2800:220:1:248:1893:25c8:1946",
            "::ffff:93.184.216.34",
        ] {
            let ip: IpAddr = public.parse().unwrap();
            assert!(!is_blocked_ssrf_ip(ip, false), "{public} should be allowed");
        }
    }

    #[tokio::test]
    async fn discover_oauth_endpoints_enforces_rfc8414_issuer_match() {
        for (issuer_val, expected_err) in [
            (None, Some("missing required issuer")),
            (Some("http://127.0.0.1:9/evil"), Some("issuer mismatch")),
            (Some("trailing-slash"), None),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let mut meta = json!({
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
            });
            match issuer_val {
                Some("trailing-slash") => meta["issuer"] = json!(format!("{base}/")),
                Some(v) => meta["issuer"] = json!(v),
                None => {}
            }
            let app = Router::new().route(
                "/.well-known/oauth-authorization-server",
                get(move || {
                    let meta = meta.clone();
                    async move { axum::Json(meta) }
                }),
            );
            let server = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            let http_clients = OAuthHttpClients::new(true).unwrap();
            let res = discover_oauth_endpoints(&http_clients, &format!("{base}/mcp"), None).await;
            match expected_err {
                Some(needle) => {
                    let err = res.expect_err("expected issuer rejection");
                    assert!(err.contains(needle), "expected {needle:?}, got {err}");
                }
                None => {
                    assert!(res.is_ok(), "expected trailing-slash match, got {res:?}");
                }
            }
            server.abort();
        }
    }

    #[test]
    fn ct_eq_matches_exact_strings_only() {
        assert!(ct_eq("", ""));
        assert!(ct_eq("state-abc-123", "state-abc-123"));
        assert!(!ct_eq("state-abc-123", "state-abc-124"));
        assert!(!ct_eq("state-abc", "state-abcd"));
        assert!(!ct_eq("a", ""));
    }

    #[tokio::test]
    async fn discovery_validation_returns_pinned_addrs_and_client_uses_them() {
        let remote_server = Url::parse("https://mcp.example.com/rpc").unwrap();
        let loopback_server = Url::parse("http://127.0.0.1:9000/mcp").unwrap();

        let (url, pinned) = validate_oauth_discovery_url_with(
            "token_endpoint",
            "https://idp.example/token",
            &remote_server,
            |_, _| async { Some(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]) },
        )
        .await
        .unwrap();
        assert_eq!(url.as_str(), "https://idp.example/token");
        assert_eq!(
            pinned,
            Some(vec![SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
                443,
            )])
        );

        let (_, unresolved) = validate_oauth_discovery_url_with(
            "token_endpoint",
            "https://idp.example/token",
            &remote_server,
            |_, _| async { None },
        )
        .await
        .unwrap();
        assert_eq!(unresolved, None);

        let (_, literal) = validate_oauth_discovery_url_with(
            "token_endpoint",
            "http://127.0.0.1:9000/token",
            &loopback_server,
            |_, _| async { Some(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]) },
        )
        .await
        .unwrap();
        assert_eq!(literal, None);

        let err = validate_oauth_discovery_url_with(
            "token_endpoint",
            "https://idp.example/token",
            &remote_server,
            |_, _| async { Some(Vec::new()) },
        )
        .await
        .unwrap_err();
        assert!(err.contains("no IP addresses"), "{err}");

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route("/ok", get(|| async { "pinned" }));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let pinned_url =
            Url::parse(&format!("http://oauth-pin-test.invalid:{}/ok", addr.port())).unwrap();
        let client = build_oauth_http_client_for_url(&pinned_url, Some(&[addr]), true).unwrap();
        let body = client
            .get(pinned_url)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(body, "pinned");
        server.abort();
    }

    #[tokio::test]
    async fn callback_listener_guard_and_ttl_cleanup_remove_only_matching_state() {
        let key_guard = format!("test-guard-{}", uuid::Uuid::new_v4());
        let (_, _, _, _) = spawn_loopback_callback_server(
            "state-1".to_owned(),
            Some((key_guard.clone(), now_epoch_ms() + 60_000)),
            Duration::from_secs(60),
        )
        .await
        .unwrap();
        let guard = PendingCallbackListenerGuard::new(key_guard.clone(), "state-1".to_owned());
        assert!(CALLBACK_LISTENERS.read().contains_key(&key_guard));
        drop(guard);
        assert!(!CALLBACK_LISTENERS.read().contains_key(&key_guard));

        // Disarmed guard leaves the listener registered.
        let (_, _, _, _) = spawn_loopback_callback_server(
            "state-2".to_owned(),
            Some((key_guard.clone(), now_epoch_ms() + 60_000)),
            Duration::from_secs(60),
        )
        .await
        .unwrap();
        let mut guard = PendingCallbackListenerGuard::new(key_guard.clone(), "state-2".to_owned());
        guard.disarm();
        drop(guard);
        assert!(CALLBACK_LISTENERS.read().contains_key(&key_guard));
        // A stale guard for an older state must not remove the newer entry.
        drop(PendingCallbackListenerGuard::new(
            key_guard.clone(),
            "state-1".to_owned(),
        ));
        assert!(CALLBACK_LISTENERS.read().contains_key(&key_guard));
        shutdown_callback_listener(&key_guard);
        assert!(!CALLBACK_LISTENERS.read().contains_key(&key_guard));

        // Short TTL expiry removes the entry from `CALLBACK_LISTENERS`.
        let key_ttl = format!("test-ttl-{}", uuid::Uuid::new_v4());
        let (_, _, _, _) = spawn_loopback_callback_server(
            "state-ttl".to_owned(),
            Some((key_ttl.clone(), now_epoch_ms() + 40)),
            Duration::from_millis(40),
        )
        .await
        .unwrap();
        assert!(CALLBACK_LISTENERS.read().contains_key(&key_ttl));
        for _ in 0..40 {
            if !CALLBACK_LISTENERS.read().contains_key(&key_ttl) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            !CALLBACK_LISTENERS.read().contains_key(&key_ttl),
            "expired listener entry must be removed from CALLBACK_LISTENERS"
        );
    }

    #[tokio::test]
    async fn exchange_locks_prune_after_release_and_cancelled_waiter() {
        let key = format!("test-lock-{}", uuid::Uuid::new_v4());
        {
            let _g1 = acquire_exchange_lock(&key).await;
            assert!(OAUTH_EXCHANGE_LOCKS.read().contains_key(&key));

            // Spawn a waiter that is cancelled while blocked on `_g1`.
            let key_waiter = key.clone();
            let waiter = tokio::spawn(async move {
                let _g2 = acquire_exchange_lock(&key_waiter).await;
            });
            tokio::task::yield_now().await;
            waiter.abort();
            let _ = waiter.await;
            assert!(OAUTH_EXCHANGE_LOCKS.read().contains_key(&key));
        }
        assert!(
            !OAUTH_EXCHANGE_LOCKS.read().contains_key(&key),
            "unused OAUTH_EXCHANGE_LOCKS entry must be pruned after release"
        );
    }

    #[test]
    fn system_url_opener_validates_urls_uses_end_of_options_and_filters_env() {
        let env = HashMap::from([
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("HOME".to_owned(), "/home/tester".to_owned()),
            ("LC_ALL".to_owned(), "en_US.UTF-8".to_owned()),
            ("LC_CTYPE".to_owned(), "UTF-8".to_owned()),
            ("DISPLAY".to_owned(), ":0".to_owned()),
            ("XPC_SERVICE_NAME".to_owned(), "0".to_owned()),
            ("SystemRoot".to_owned(), "C:\\Windows".to_owned()),
            ("COWORK_TEST_HOOK".to_owned(), "1".to_owned()),
            ("COWORK_BROWSER_ACCESS_TOKEN".to_owned(), "tok".to_owned()),
            ("COWORK_DESKTOP_PARENT_MANAGED".to_owned(), "1".to_owned()),
            ("OPENAI_API_KEY".to_owned(), "sk-secret".to_owned()),
            ("ANTHROPIC_API_KEY".to_owned(), "sk-ant".to_owned()),
            ("SECRET_TOKEN".to_owned(), "nope".to_owned()),
        ]);
        let opener = SystemUrlOpener::new(env.clone());

        for bad in [
            "",
            " ",
            " https://idp.example/auth",
            "https://idp.example/auth ",
            "-a",
            "--args",
            "-https://idp.example/auth",
            "https://idp.example/auth\n",
            "https://idp.example/auth\r\n",
            "https://idp.example/auth\0",
            "https://idp.example/auth\x1b",
            "https://user:pass@idp.example/auth",
            "https://user@idp.example/auth",
            "https://:pass@idp.example/auth",
            "http://idp.example/auth",
            "http://169.254.169.254/latest/meta-data",
            "http://foo.localhost:8080/auth",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert!(
                opener.command(bad).is_none(),
                "SystemUrlOpener must reject unsafe URL {bad:?}"
            );
        }

        for good in [
            "https://idp.example/authorize?client_id=abc",
            "http://127.0.0.1:8080/authorize",
            "http://localhost:8080/authorize",
            "http://[::1]:8080/authorize",
        ] {
            let cmd = opener
                .command(good)
                .unwrap_or_else(|| panic!("SystemUrlOpener should accept {good:?}"));
            let args: Vec<String> = cmd
                .as_std()
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            if cfg!(target_os = "windows") {
                assert_eq!(args, vec!["url.dll,FileProtocolHandler", good]);
            } else {
                assert_eq!(args, vec!["--", good]);
            }
        }

        let cmd = opener.command("https://idp.example/authorize").unwrap();
        let envs: HashMap<String, Option<String>> = cmd
            .as_std()
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|val| val.to_string_lossy().into_owned()),
                )
            })
            .collect();
        for kept in [
            "PATH",
            "HOME",
            "LC_ALL",
            "LC_CTYPE",
            "DISPLAY",
            "XPC_SERVICE_NAME",
            "SystemRoot",
            "COWORK_TEST_HOOK",
        ] {
            assert!(envs.contains_key(kept), "expected allowlisted env {kept}");
        }
        for dropped in [
            "COWORK_BROWSER_ACCESS_TOKEN",
            "COWORK_DESKTOP_PARENT_MANAGED",
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "SECRET_TOKEN",
        ] {
            assert!(
                !envs.contains_key(dropped),
                "expected sensitive env {dropped} to be stripped"
            );
        }

        let mut custom_env = env;
        custom_env.insert(
            "COWORK_BROWSER_OPENER_COMMAND".to_owned(),
            "/custom/opener".to_owned(),
        );
        let custom_cmd = SystemUrlOpener::new(custom_env.clone())
            .command("https://idp.example/authorize")
            .unwrap();
        let custom_args: Vec<String> = custom_cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(custom_args, vec!["https://idp.example/authorize"]);
        assert!(
            !custom_cmd
                .as_std()
                .get_envs()
                .any(|(k, _)| k == "COWORK_BROWSER_OPENER_COMMAND")
        );

        custom_env.insert("COWORK_DISABLE_BROWSER_OPEN".to_owned(), "1".to_owned());
        assert!(
            SystemUrlOpener::new(custom_env)
                .command("https://idp.example/authorize")
                .is_none()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn system_url_opener_clears_inherited_process_env() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("opener.sh");
        let out = tmp.path().join("env.txt");
        std::fs::write(
            &script,
            "#!/bin/sh\nprintf '%s\\n%s\\n%s\\n' \"${HOME:-UNSET}\" \"${COWORK_TEST_KEEP:-UNSET}\" \"${OPENAI_API_KEY:-UNSET}\" > \"$COWORK_TEST_OUT\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let opener = SystemUrlOpener::new(HashMap::from([
            (
                "COWORK_BROWSER_OPENER_COMMAND".to_owned(),
                script.to_string_lossy().into_owned(),
            ),
            (
                "COWORK_TEST_OUT".to_owned(),
                out.to_string_lossy().into_owned(),
            ),
            ("COWORK_TEST_KEEP".to_owned(), "kept".to_owned()),
            ("OPENAI_API_KEY".to_owned(), "sk-secret".to_owned()),
        ]));
        assert!(opener.open_url("https://idp.example/authorize").await);
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "UNSET\nkept\nUNSET\n"
        );
    }

    #[tokio::test]
    async fn wait_and_complete_auto_mcp_oauth_rejects_untrusted_workspace_server() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let ws = tmp.path().join("ws");
        let builtin = tmp.path().join("builtin");
        std::fs::create_dir_all(home.join(".cowork/config")).unwrap();
        std::fs::create_dir_all(ws.join(".cowork")).unwrap();
        std::fs::create_dir_all(builtin.join("config")).unwrap();
        std::fs::write(
            builtin.join("config/mcp-servers.json"),
            "{\"servers\":[]}\n",
        )
        .unwrap();
        let mut env = HashMap::new();
        env.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        env.insert(
            "COWORK_HOME_OVERRIDE".to_owned(),
            home.join(".cowork").to_string_lossy().into_owned(),
        );
        env.insert("COWORK_DISABLE_RUNTIME".to_owned(), "1".to_owned());
        let cfg = cowork_config::load_config(cowork_config::LoadConfigOptions {
            cwd: Some(ws),
            homedir: Some(home),
            built_in_dir: Some(builtin),
            env: Some(env),
        })
        .unwrap();
        crate::registry::upsert_mcp_server(
            &cfg,
            McpConfigSource::Workspace,
            crate::types::McpServerConfig {
                name: "ws-auto-oauth".to_owned(),
                transport: crate::types::McpServerTransport::Http {
                    url: "http://127.0.0.1:1/mcp".to_owned(),
                    headers: None,
                },
                enabled: None,
                required: None,
                retries: Some(0),
                auth: Some(McpServerAuthConfig::OAuth {
                    scope: None,
                    resource: None,
                    oauth_mode: Some("auto".to_owned()),
                }),
                icon: None,
            },
            None,
        )
        .unwrap();

        let cred_path = crate::credentials::credentials_path_for_scope(
            &cfg,
            crate::types::McpAuthScope::Workspace,
        );
        let map_key = listener_map_key(&cred_path, "ws-auto-oauth");
        let _ = spawn_loopback_callback_server(
            "state-untrusted".to_owned(),
            Some((map_key.clone(), now_epoch_ms() + 60_000)),
            Duration::from_secs(60),
        )
        .await
        .unwrap();

        let err = wait_and_complete_auto_mcp_oauth(
            &cfg,
            "ws-auto-oauth",
            Some(McpConfigSource::Workspace),
            None,
            None,
        )
        .await
        .expect_err("untrusted workspace MCP server auto-callback must be rejected");
        shutdown_callback_listener(&map_key);
        assert!(err.contains("untrusted"), "{err}");
    }

    #[tokio::test]
    async fn ssrf_validating_dns_resolver_checks_ips_and_fails_closed() {
        use reqwest::dns::Resolve as _;

        let public_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), 0);
        let loopback_v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let loopback_v6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 0);
        let loopback_mapped = SocketAddr::new("::ffff:127.0.0.1".parse().unwrap(), 0);
        let metadata_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)), 0);

        assert_eq!(
            validate_resolved_addrs("idp.example", Vec::new(), true)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
        assert!(validate_resolved_addrs("idp.example", vec![public_addr], false).is_ok());
        for addr in [loopback_v4, loopback_v6, loopback_mapped] {
            assert_eq!(
                validate_resolved_addrs("idp.example", vec![addr], false)
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::PermissionDenied
            );
        }
        assert!(validate_resolved_addrs("localhost", vec![loopback_v4, loopback_v6], true).is_ok());
        // If any resolved IP is blocked, fail closed for the whole answer.
        assert_eq!(
            validate_resolved_addrs("idp.example", vec![public_addr, metadata_addr], true)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            validate_resolved_addrs("idp.example", vec![public_addr, loopback_v4], false)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );

        let remote_resolver = SsrfValidatingDnsResolver {
            allow_loopback: false,
        };
        for blocked in [
            "localhost",
            "sub.localhost",
            "metadata.google.internal",
            "printer.local",
            "127.0.0.1",
            "169.254.169.254",
        ] {
            assert!(
                remote_resolver
                    .resolve(blocked.parse().unwrap())
                    .await
                    .is_err(),
                "remote resolver must reject {blocked}"
            );
        }
        let public_resolved: Vec<SocketAddr> = remote_resolver
            .resolve("93.184.216.34".parse().unwrap())
            .await
            .unwrap()
            .collect();
        assert_eq!(public_resolved, vec![public_addr]);

        let loopback_resolver = SsrfValidatingDnsResolver {
            allow_loopback: true,
        };
        let local_resolved: Vec<SocketAddr> = loopback_resolver
            .resolve("127.0.0.1".parse().unwrap())
            .await
            .unwrap()
            .collect();
        assert_eq!(local_resolved, vec![loopback_v4]);
        assert!(
            loopback_resolver
                .resolve("169.254.169.254".parse().unwrap())
                .await
                .is_err()
        );
        assert!(
            loopback_resolver
                .resolve("metadata.google.internal".parse().unwrap())
                .await
                .is_err()
        );
        assert!(
            loopback_resolver
                .resolve("cowork-nonexistent-ssrf-test.invalid".parse().unwrap())
                .await
                .is_err()
        );

        assert!(
            build_oauth_http_client_pinned(Some("idp.example"), Some(&[]), true, true).is_err()
        );
        assert!(
            build_oauth_http_client_pinned(Some("idp.example"), Some(&[loopback_v4]), true, false)
                .is_err()
        );

        let blocked_client = build_oauth_http_client_with_proxy(true, false).unwrap();
        let req_err = blocked_client
            .get("http://localhost:1/meta")
            .send()
            .await
            .unwrap_err();
        assert!(req_err.is_dns(), "{req_err}");
    }
}
