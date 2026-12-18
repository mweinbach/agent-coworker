use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Supported MCP transport protocols on disk and over JSON-RPC (`"stdio" | "sse" | "http"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpTransportKind {
    Stdio,
    Sse,
    Http,
}

impl McpTransportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Sse => "sse",
            Self::Http => "http",
        }
    }
}

/// 4-layer MCP configuration source.
///
/// Effective precedence when merging duplicate server names:
/// `Workspace > User > System > Plugin (workspace-plugin > user-plugin)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpConfigSource {
    Plugin,
    System,
    User,
    Workspace,
}

impl McpConfigSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::User => "user",
            Self::System => "system",
            Self::Plugin => "plugin",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpAuthScope {
    Workspace,
    User,
}

impl McpAuthScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::User => "user",
        }
    }
}

/// Matches `mcpServerAuthModeSchema` in `src/shared/jsonrpcControlSchemas.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpAuthMode {
    None,
    Missing,
    ApiKey,
    Oauth,
    OauthPending,
    Error,
}

impl McpAuthMode {
    #[allow(non_upper_case_globals)]
    pub const OAuth: Self = Self::Oauth;
    #[allow(non_upper_case_globals)]
    pub const OAuthPending: Self = Self::OauthPending;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpAuthStatus {
    NotConfigured,
    Configured,
    NeedsAuthorization,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum McpServerTransport {
    Stdio {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env: Option<HashMap<String, String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    Http {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        headers: Option<HashMap<String, String>>,
    },
    Sse {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        headers: Option<HashMap<String, String>>,
    },
}

/// Layers resolved auth headers over a transport's static headers. Auth wins on a
/// case-insensitive name match, as TS did with `{ ...existingHeaders, ...auth.headers }`.
fn merge_auth_headers(
    existing: Option<&HashMap<String, String>>,
    injected: HashMap<String, String>,
) -> HashMap<String, String> {
    let mut merged = existing.cloned().unwrap_or_default();
    for (k, v) in injected {
        merged.retain(|ek, _| !ek.eq_ignore_ascii_case(&k));
        merged.insert(k, v);
    }
    merged
}

impl McpServerTransport {
    pub fn kind(&self) -> McpTransportKind {
        match self {
            Self::Stdio { .. } => McpTransportKind::Stdio,
            Self::Http { .. } => McpTransportKind::Http,
            Self::Sse { .. } => McpTransportKind::Sse,
        }
    }

    pub fn remote_url(&self) -> Option<&str> {
        match self {
            Self::Stdio { .. } => None,
            Self::Http { url, .. } | Self::Sse { url, .. } => Some(url.as_str()),
        }
    }

    pub fn with_merged_headers(&self, injected: HashMap<String, String>) -> Self {
        if injected.is_empty() {
            return self.clone();
        }
        match self {
            Self::Stdio { .. } => self.clone(),
            Self::Http { url, headers } => {
                let merged = merge_auth_headers(headers.as_ref(), injected);
                Self::Http {
                    url: url.clone(),
                    headers: Some(merged),
                }
            }
            Self::Sse { url, headers } => {
                let merged = merge_auth_headers(headers.as_ref(), injected);
                Self::Sse {
                    url: url.clone(),
                    headers: Some(merged),
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpServerAuthConfig {
    None,
    ApiKey {
        #[serde(
            default,
            rename = "headerName",
            skip_serializing_if = "Option::is_none"
        )]
        header_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefix: Option<String>,
        #[serde(default, rename = "keyId", skip_serializing_if = "Option::is_none")]
        key_id: Option<String>,
    },
    #[serde(rename = "oauth")]
    OAuth {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resource: Option<String>,
        #[serde(default, rename = "oauthMode", skip_serializing_if = "Option::is_none")]
        oauth_mode: Option<String>,
    },
}

/// The header an `api_key` server's key travels in: the configured name, or `Authorization`.
pub(crate) fn api_key_header_name(header_name: Option<&str>) -> &str {
    header_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Authorization")
}

impl McpServerAuthConfig {
    /// The request header this auth mode fills from stored credentials (an API key or an OAuth
    /// access token), if any. Its value is a secret that changes when the credential is
    /// refreshed or replaced, without the server becoming another server.
    pub(crate) fn credential_header_name(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::ApiKey { header_name, .. } => Some(api_key_header_name(header_name.as_deref())),
            Self::OAuth { .. } => Some("Authorization"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    pub name: String,
    pub transport: McpServerTransport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retries: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<McpServerAuthConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerAuthState {
    pub mode: McpAuthMode,
    pub status: McpAuthStatus,
    pub message: String,
    pub has_stored_secret: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub masked_secret: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth_client_id: Option<String>,
}

/// Strictly matches `mcpServersEventSchema.shape.files.element` (`.strict()`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpConfigFileSummary {
    pub source: McpConfigSource,
    pub path: String,
    pub exists: bool,
    pub editable: bool,
    pub legacy: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parse_error: Option<String>,
    pub server_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_scope: Option<String>,
}

/// Matches `mcpServersEventSchema.shape.servers.element` (`.passthrough()`).
/// Largest `data:` icon kept, in bytes of the URI.
pub const MAX_MCP_ICON_DATA_URI_BYTES: usize = 256 * 1024;
/// Most icons kept per server.
pub const MAX_MCP_ICONS: usize = 8;

/// An icon a server reports in its `Implementation` (`serverInfo.icons`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpIcon {
    /// An `https:` URL or a `data:image/...;base64,` URI.
    pub src: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sizes: Option<Vec<String>>,
    /// `light` or `dark`: the background the icon is drawn for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
}

/// The image types an icon may have.
const ICON_MIME_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/svg+xml",
];

impl McpIcon {
    /// Whether `mime` is an icon image type clients render.
    pub fn is_icon_mime(mime: &str) -> bool {
        ICON_MIME_TYPES.contains(&mime.trim().to_ascii_lowercase().as_str())
    }

    /// The icons a `serverInfo` reports that are safe to pass on: `https:` URLs and bounded
    /// base64 `data:` URIs of an icon image type. Anything else (`http:`, `file:`, `javascript:`,
    /// oversized data) is dropped.
    pub fn list_from_server_info(server_info: &Value) -> Vec<McpIcon> {
        server_info
            .get("icons")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|raw| serde_json::from_value::<McpIcon>(raw.clone()).ok())
            .filter(|icon| {
                let src = icon.src.trim();
                if let Some(rest) = src.strip_prefix("data:") {
                    let Some((mime, _)) = rest.split_once(";base64,") else {
                        return false;
                    };
                    src.len() <= MAX_MCP_ICON_DATA_URI_BYTES && Self::is_icon_mime(mime)
                } else {
                    url::Url::parse(src).is_ok_and(|u| {
                        u.scheme() == "https" && u.username().is_empty() && u.password().is_none()
                    })
                }
            })
            .take(MAX_MCP_ICONS)
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerCatalogEntry {
    #[serde(flatten)]
    pub config: McpServerConfig,
    pub source: McpConfigSource,
    pub inherited: bool,
    pub auth_mode: McpAuthMode,
    pub auth_scope: McpAuthScope,
    pub auth_message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_scope: Option<String>,
    pub auth_state: McpServerAuthState,
    /// Icons the server itself reported (as `data:` URIs), when Cowork has connected to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_icons: Option<Vec<McpIcon>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServersSnapshot {
    pub servers: Vec<McpServerCatalogEntry>,
    pub files: Vec<McpConfigFileSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct McpOAuthRuntimeContext {
    pub server_name: String,
    pub remote_url: String,
    pub auth_scope: McpAuthScope,
    pub credentials_path: PathBuf,
    pub lock_root: PathBuf,
    pub configured_scope: Option<String>,
    pub configured_resource: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HydratedMcpServer {
    pub config: McpServerConfig,
    pub source: McpConfigSource,
    pub auth_scope: McpAuthScope,
    pub oauth_context: Option<McpOAuthRuntimeContext>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpValidatedToolSummary {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpValidationResult {
    pub name: String,
    pub ok: bool,
    pub mode: McpAuthMode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<McpValidatedToolSummary>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    /// The icons the server reported (`serverInfo.icons`), filtered to safe sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_icons: Option<Vec<McpIcon>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpOAuthChallengePayload {
    pub method: String,
    pub instructions: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpOAuthChallengeResult {
    pub name: String,
    pub source: McpConfigSource,
    pub url: String,
    pub instructions: String,
    pub expires_at: u64,
    pub challenge: McpOAuthChallengePayload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAuthMutationResult {
    pub name: String,
    pub source: McpConfigSource,
    pub mode: McpAuthMode,
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolErrorEntry {
    pub server: String,
    pub error: String,
}

/// A filesystem or URI root the client exposes to servers (`roots/list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpRoot {
    pub uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// What the session making an MCP call can do for the server while the call runs: answer
/// `roots/list`, show elicitations to its user, run sampling, and observe progress. Servers
/// only see the capabilities the host can actually service.
#[async_trait::async_trait]
pub trait McpClientHost: Send + Sync {
    /// The conversation this host acts for. A connection is shared by every session of a
    /// workspace, so this scopes what one session's consent covers (skill approvals, resumable
    /// tasks) and which calls may share a connection whose server requests carry no call
    /// correlation. `None`: nothing carries over between calls.
    fn session_id(&self) -> Option<String> {
        None
    }
    fn roots(&self) -> Vec<McpRoot> {
        Vec::new()
    }
    /// Whether form-mode elicitation can reach a user.
    fn can_elicit_form(&self) -> bool {
        false
    }
    /// Whether URL-mode elicitation (consent to open a URL) can reach a user.
    fn can_elicit_url(&self) -> bool {
        false
    }
    /// Answers `elicitation/create`: an `ElicitResult` (`{ action, content? }`).
    async fn elicit(&self, _server: &str, _params: &Value) -> Value {
        serde_json::json!({ "action": "decline" })
    }
    fn can_sample(&self) -> bool {
        false
    }
    /// Answers `sampling/createMessage` with a `CreateMessageResult`, or an error message
    /// (user rejection included).
    async fn create_message(&self, _server: &str, _params: &Value) -> Result<Value, String> {
        Err("Sampling is not supported by this client".to_owned())
    }
    /// Asks the user to approve loading a skill the server offers (Skills over MCP). The
    /// approval covers this exact manifest; `false` when the session has no user to ask.
    async fn approve_skill(&self, _server: &str, _skill: &McpSkillApproval) -> bool {
        false
    }
    /// Whether this caller may use skills at all (it has a user who could approve one). Checked
    /// even when its session already approved the skill.
    fn can_approve_skills(&self) -> bool {
        false
    }
    /// Whether this caller's own policy (an agent profile's skill allowlist) lets it use the
    /// skill named `name` at all. Checked before any approval prompt, before reusing an earlier
    /// approval, and before reading the skill's files.
    fn may_use_skill(&self, _name: &str) -> bool {
        true
    }
    /// A `notifications/progress` for the call: `progress`, optional `total` and `message`.
    fn on_progress(
        &self,
        _server: &str,
        _progress: f64,
        _total: Option<f64>,
        _message: Option<&str>,
    ) {
    }
}

/// A skill a server offers, as the user is asked to approve loading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSkillApproval {
    pub name: String,
    pub description: String,
    pub uri: String,
    /// The supporting files the skill brings, relative to its root.
    pub files: Vec<String>,
}

/// Per-call options for [`McpToolInvoker::call_tool_with`] and [`McpToolInvoker::request`].
#[derive(Clone, Default)]
pub struct McpCallContext {
    /// The calling session's host; without one only `roots/list` (the workspace root) and
    /// `ping` are answered.
    pub host: Option<std::sync::Arc<dyn McpClientHost>>,
}

impl std::fmt::Debug for McpCallContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpCallContext")
            .field("host", &self.host.is_some())
            .finish()
    }
}

#[async_trait::async_trait]
pub trait McpToolInvoker: Send + Sync {
    async fn call_tool(&self, raw_tool_name: &str, arguments: Value) -> Result<Value, String>;
    /// [`Self::call_tool`] on behalf of a session that can answer the server's requests.
    async fn call_tool_with(
        &self,
        raw_tool_name: &str,
        arguments: Value,
        _ctx: &McpCallContext,
    ) -> Result<Value, String> {
        self.call_tool(raw_tool_name, arguments).await
    }
    /// Any other client request (`resources/list`, `resources/read`, `prompts/get`,
    /// `completion/complete`, …), framed for the server's protocol era. On a server that declares
    /// skills, a `resources/read` of a skill's file is refused: skills load only through the
    /// skill tools, behind the user's approval.
    async fn request(
        &self,
        method: &str,
        _params: Value,
        _ctx: &McpCallContext,
    ) -> Result<Value, String> {
        Err(format!(
            "MCP method \"{method}\" is not supported by this connection"
        ))
    }
    /// The server's declared capabilities (`ServerCapabilities`), `null` when unknown.
    fn server_capabilities(&self) -> Value {
        Value::Null
    }
    /// The server's `Implementation` (`serverInfo`: name, version, title, icons, …), `null` when
    /// unknown.
    fn server_info(&self) -> Value {
        Value::Null
    }
    /// Optional server-supplied usage instructions reported during `initialize` or
    /// `server/discover`, `None` when absent or blank.
    fn server_instructions(&self) -> Option<String> {
        None
    }
    async fn close(&self);
    /// Whether the underlying connection is still usable. A transport whose stdio reader or
    /// SSE event stream has ended reports `false`, so the workspace tool cache reconnects it
    /// instead of reusing a dead connection until every call times out.
    fn is_healthy(&self) -> bool {
        true
    }
    /// Whether the server announced that its tool list changed since it was loaded
    /// (`notifications/tools/list_changed`); the cache then reconnects and lists again.
    fn tools_changed(&self) -> bool {
        false
    }
}

/// Optional MCP tool annotations (`ToolAnnotations` in the MCP specification).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolAnnotations {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

/// Metadata reported by a connected MCP server during handshake/discovery.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpServerMetadata {
    pub server_name: String,
    pub server_info: Value,
    pub instructions: Option<String>,
}

#[derive(Clone)]
pub struct LoadedMcpTool {
    pub qualified_name: String,
    pub server_name: String,
    pub raw_tool_name: String,
    pub title: Option<String>,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    pub annotations: Option<McpToolAnnotations>,
    pub invoker: Arc<dyn McpToolInvoker>,
}

impl std::fmt::Debug for LoadedMcpTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedMcpTool")
            .field("qualified_name", &self.qualified_name)
            .field("server_name", &self.server_name)
            .field("raw_tool_name", &self.raw_tool_name)
            .finish()
    }
}

impl LoadedMcpTool {
    pub async fn call(&self, arguments: Value) -> Result<Value, String> {
        self.invoker.call_tool(&self.raw_tool_name, arguments).await
    }

    /// [`Self::call`] on behalf of a session that can answer the server's requests.
    pub async fn call_with(&self, arguments: Value, ctx: &McpCallContext) -> Result<Value, String> {
        self.invoker
            .call_tool_with(&self.raw_tool_name, arguments, ctx)
            .await
    }
}

#[cfg(test)]
mod merged_header_precedence_tests {
    use super::*;

    #[test]
    fn injected_auth_header_overrides_static_header_case_insensitively() {
        let transport = McpServerTransport::Http {
            url: "https://example.test/mcp".to_owned(),
            headers: Some(HashMap::from([
                ("authorization".to_owned(), "Bearer static".to_owned()),
                ("X-Other".to_owned(), "keep".to_owned()),
            ])),
        };
        let merged = transport.with_merged_headers(HashMap::from([(
            "Authorization".to_owned(),
            "Bearer api-key".to_owned(),
        )]));
        let McpServerTransport::Http { headers, .. } = merged else {
            panic!("transport kind changed");
        };
        let headers = headers.expect("headers");
        assert_eq!(headers.len(), 2);
        assert_eq!(
            headers.get("Authorization").map(String::as_str),
            Some("Bearer api-key")
        );
        assert!(!headers.contains_key("authorization"));
        assert_eq!(headers.get("X-Other").map(String::as_str), Some("keep"));
    }

    #[test]
    fn mcp_tool_annotations_round_trips_partial_camel_case_json() {
        let parsed: McpToolAnnotations = serde_json::from_value(serde_json::json!({
            "title": "Read File",
            "readOnlyHint": true,
            "openWorldHint": false
        }))
        .expect("deserialize annotations");
        assert_eq!(
            parsed,
            McpToolAnnotations {
                title: Some("Read File".to_owned()),
                read_only_hint: Some(true),
                destructive_hint: None,
                idempotent_hint: None,
                open_world_hint: Some(false),
            }
        );
        let serialized = serde_json::to_value(&parsed).expect("serialize annotations");
        assert_eq!(
            serialized,
            serde_json::json!({
                "title": "Read File",
                "readOnlyHint": true,
                "openWorldHint": false
            })
        );
    }
}
