//! Wire-level pieces of the MCP protocol shared by every transport, for both protocol eras:
//!
//! - **Legacy** (`2024-11-05` … `2025-11-25`): an `initialize` handshake, sessions, and
//!   server-initiated JSON-RPC requests.
//! - **Modern** (`2026-07-28`): no handshake; every request carries
//!   `_meta["io.modelcontextprotocol/…"]` (protocol version, client capabilities, client info),
//!   results carry `resultType`, and the server asks for client input through
//!   `input_required` results ("MRTR") instead of requests.
//!
//! Everything here is pure (no I/O) so each rule is unit-tested against the published schema
//! (`schema/2025-11-25/schema.ts`, `schema/2026-07-28/schema.ts`, and the tasks extension's
//! `schema/v1` / `schema/v2`).

use data_encoding::BASE64;
use serde_json::{Map, Value, json};

/// Modern (per-request metadata) protocol versions, newest first.
pub const MODERN_PROTOCOL_VERSIONS: &[&str] = &["2026-07-28"];
/// Legacy (`initialize`-handshake) protocol versions, newest first.
pub const LEGACY_PROTOCOL_VERSIONS: &[&str] = &[
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
    "2024-10-07",
];
/// The newest protocol version this client speaks.
pub const LATEST_PROTOCOL_VERSION: &str = MODERN_PROTOCOL_VERSIONS[0];

/// `_meta` keys reserved by the modern protocol.
pub const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
pub const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
pub const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
pub const META_SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";
pub const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
/// The tasks extension's identifier, as a client capability extension and a server one.
pub const TASKS_EXTENSION: &str = "io.modelcontextprotocol/tasks";

/// JSON-RPC error codes the modern protocol adds; any of them identifies a modern server.
pub const HEADER_MISMATCH: i64 = -32020;
pub const MISSING_REQUIRED_CLIENT_CAPABILITY: i64 = -32021;
pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
/// `2025-11-25` only: the server needs a URL-mode elicitation before it can continue.
pub const URL_ELICITATION_REQUIRED: i64 = -32042;

/// Which generation of the protocol a connected server speaks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolEra {
    Legacy,
    Modern,
}

/// What this client can do for a server, from the host the calling session installed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClientFeatures {
    pub roots: bool,
    pub sampling: bool,
    pub sampling_tools: bool,
    pub elicitation_form: bool,
    pub elicitation_url: bool,
    pub tasks: bool,
}

impl ClientFeatures {
    /// `ClientCapabilities` as the legacy `initialize` request declares them.
    pub fn legacy_capabilities(&self) -> Value {
        let mut caps = Map::new();
        if self.roots {
            caps.insert("roots".to_owned(), json!({ "listChanged": false }));
        }
        if self.sampling {
            let mut sampling = Map::new();
            if self.sampling_tools {
                sampling.insert("tools".to_owned(), json!({}));
            }
            caps.insert("sampling".to_owned(), Value::Object(sampling));
        }
        if let Some(elicitation) = self.elicitation() {
            caps.insert("elicitation".to_owned(), elicitation);
        }
        Value::Object(caps)
    }

    /// `ClientCapabilities` as a modern request's `_meta` declares them.
    pub fn modern_capabilities(&self) -> Value {
        let mut caps = Map::new();
        if self.roots {
            caps.insert("roots".to_owned(), json!({}));
        }
        if self.sampling {
            let mut sampling = Map::new();
            if self.sampling_tools {
                sampling.insert("tools".to_owned(), json!({}));
            }
            caps.insert("sampling".to_owned(), Value::Object(sampling));
        }
        if let Some(elicitation) = self.elicitation() {
            caps.insert("elicitation".to_owned(), elicitation);
        }
        if self.tasks {
            caps.insert("extensions".to_owned(), json!({ TASKS_EXTENSION: {} }));
        }
        Value::Object(caps)
    }

    fn elicitation(&self) -> Option<Value> {
        if !self.elicitation_form && !self.elicitation_url {
            return None;
        }
        let mut modes = Map::new();
        if self.elicitation_form {
            modes.insert("form".to_owned(), json!({}));
        }
        if self.elicitation_url {
            modes.insert("url".to_owned(), json!({}));
        }
        Some(Value::Object(modes))
    }
}

static CLIENT_INFO: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
    json!({
        "name": "cowork",
        "title": "Cowork",
        "version": env!("CARGO_PKG_VERSION"),
    })
});

/// Cached reference to the `Implementation` this client reports.
pub fn client_info_value() -> &'static Value {
    &CLIENT_INFO
}

/// The `Implementation` this client reports.
pub fn client_info() -> Value {
    CLIENT_INFO.clone()
}

/// Merges the modern per-request `_meta` (version, capabilities, client info) into `params`.
pub fn with_modern_meta(params: Option<Value>, version: &str, capabilities: &Value) -> Value {
    let mut params = match params {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let meta = params
        .entry("_meta")
        .or_insert_with(|| Value::Object(Map::new()));
    if !meta.is_object() {
        *meta = Value::Object(Map::new());
    }
    if let Value::Object(meta) = meta {
        meta.insert(META_PROTOCOL_VERSION.to_owned(), json!(version));
        meta.insert(META_CLIENT_CAPABILITIES.to_owned(), capabilities.clone());
        meta.insert(META_CLIENT_INFO.to_owned(), client_info_value().clone());
    }
    Value::Object(params)
}

/// Sets `params._meta.progressToken`.
pub fn with_progress_token(params: Value, token: &str) -> Value {
    let mut params = match params {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    let meta = params
        .entry("_meta")
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(meta) = meta {
        meta.insert("progressToken".to_owned(), json!(token));
    }
    Value::Object(params)
}

/// The value a request's `Mcp-Name` header carries: `params.name`, or `params.uri` for
/// `resources/read`.
pub fn mcp_name_for(method: &str, params: Option<&Value>) -> Option<String> {
    let key = match method {
        "tools/call" | "prompts/get" => "name",
        "resources/read" => "uri",
        _ => return None,
    };
    params?.get(key)?.as_str().map(str::to_owned)
}

/// How a result is to be read, from its `resultType` (absent means `complete`).
#[derive(Debug, Clone, PartialEq)]
pub enum ResultKind {
    Complete,
    /// The server needs these inputs before the request is retried with `inputResponses`.
    InputRequired {
        input_requests: Map<String, Value>,
        request_state: Option<String>,
    },
    /// The server turned the request into a task (tasks extension, modern era).
    Task,
    Unknown(String),
}

pub fn classify_result(result: &Value) -> ResultKind {
    match result.get("resultType").and_then(Value::as_str) {
        None | Some("complete") => ResultKind::Complete,
        Some("input_required") => ResultKind::InputRequired {
            input_requests: result
                .get("inputRequests")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            request_state: result
                .get("requestState")
                .and_then(Value::as_str)
                .map(str::to_owned),
        },
        Some("task") => ResultKind::Task,
        Some(other) => ResultKind::Unknown(other.to_owned()),
    }
}

/// A JSON-RPC error object as it arrived.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    pub fn from_value(error: &Value) -> Self {
        Self {
            code: error
                .get("code")
                .and_then(Value::as_i64)
                .unwrap_or(INTERNAL_ERROR),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("MCP request failed")
                .to_owned(),
            data: error.get("data").cloned(),
        }
    }

    /// Whether this error can only come from a modern server (era detection).
    pub fn is_modern(&self) -> bool {
        matches!(
            self.code,
            HEADER_MISMATCH | MISSING_REQUIRED_CLIENT_CAPABILITY | UNSUPPORTED_PROTOCOL_VERSION
        )
    }

    /// For `UnsupportedProtocolVersionError`: the versions the server says it supports.
    pub fn supported_versions(&self) -> Vec<String> {
        self.data
            .as_ref()
            .and_then(|d| d.get("supported"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

/// The first version both sides speak, ours in order of preference.
pub fn pick_version<'a>(ours: &[&'a str], theirs: &[String]) -> Option<&'a str> {
    ours.iter().copied().find(|v| theirs.iter().any(|t| t == v))
}

/// A task's lifecycle state (both task generations share the names).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Working,
    InputRequired,
    Completed,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn parse(status: &str) -> Option<Self> {
        Some(match status {
            "working" => Self::Working,
            "input_required" => Self::InputRequired,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// A task as either generation reports it: the 2025-11-25 `Task` (`ttl`, `pollInterval`, nested
/// under `task` in `CreateTaskResult`) or the tasks extension v2 (`ttlMs`, `pollIntervalMs`,
/// flattened into the result).
#[derive(Debug, Clone, PartialEq)]
pub struct TaskState {
    pub task_id: String,
    pub status: TaskStatus,
    pub status_message: Option<String>,
    pub poll_interval_ms: Option<u64>,
    /// How long the server keeps the task (`ttlMs`, or 2025-11-25 `ttl`); `None` is unlimited.
    pub ttl_ms: Option<u64>,
    /// v2 `input_required`: the inputs to send with `tasks/update`.
    pub input_requests: Option<Map<String, Value>>,
    /// v2 `completed`: the original request's result.
    pub result: Option<Value>,
    /// v2 `failed`: the JSON-RPC error.
    pub error: Option<RpcError>,
}

impl TaskState {
    /// Reads a task from a `CreateTaskResult`, a `GetTaskResult`, or a task status notification.
    pub fn parse(value: &Value) -> Option<Self> {
        let task = match value.get("task") {
            Some(inner @ Value::Object(_)) => inner,
            _ => value,
        };
        let task_id = task.get("taskId")?.as_str()?.to_owned();
        let status = TaskStatus::parse(task.get("status")?.as_str()?)?;
        let poll_interval_ms = task
            .get("pollIntervalMs")
            .or_else(|| task.get("pollInterval"))
            .and_then(Value::as_u64);
        Some(Self {
            task_id,
            status,
            status_message: task
                .get("statusMessage")
                .and_then(Value::as_str)
                .map(str::to_owned),
            poll_interval_ms,
            ttl_ms: task
                .get("ttlMs")
                .or_else(|| task.get("ttl"))
                .and_then(Value::as_u64),
            input_requests: task
                .get("inputRequests")
                .and_then(Value::as_object)
                .cloned(),
            result: task.get("result").cloned(),
            error: task.get("error").map(RpcError::from_value),
        })
    }
}

/// How a 2025-11-25 tool says it may run as a task (`execution.taskSupport`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TaskSupport {
    #[default]
    Forbidden,
    Optional,
    Required,
}

impl TaskSupport {
    pub fn of_tool(tool: &Value) -> Self {
        match tool
            .get("execution")
            .and_then(|e| e.get("taskSupport"))
            .and_then(Value::as_str)
        {
            Some("required") => Self::Required,
            Some("optional") => Self::Optional,
            _ => Self::Forbidden,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Streamable HTTP headers (2026-07-28): `Mcp-Method`, `Mcp-Name`, and `x-mcp-header` mirroring.
// ---------------------------------------------------------------------------------------------

const BASE64_PREFIX: &str = "=?base64?";
const BASE64_SUFFIX: &str = "?=";

/// A header value: as-is when it is plain visible ASCII (space and tab allowed inside), else the
/// `=?base64?…?=` sentinel form. A plain value that looks like the sentinel is encoded too.
pub fn encode_header_value(value: &str) -> String {
    let plain = !value.is_empty()
        && value
            .bytes()
            .all(|b| (0x21..=0x7e).contains(&b) || b == b' ' || b == b'\t')
        && !value.starts_with([' ', '\t'])
        && !value.ends_with([' ', '\t'])
        && !(value.starts_with(BASE64_PREFIX) && value.ends_with(BASE64_SUFFIX));
    if plain {
        value.to_owned()
    } else {
        format!(
            "{BASE64_PREFIX}{}{BASE64_SUFFIX}",
            BASE64.encode(value.as_bytes())
        )
    }
}

/// An `x-mcp-header` annotation: the header name part and the property path it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamHeader {
    pub name: String,
    pub path: Vec<String>,
}

fn is_tchar(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)
}

/// Validates every `x-mcp-header` annotation in a tool's `inputSchema` and returns them. An
/// annotation that is empty, not an HTTP token, a case-insensitive duplicate, on a non-primitive
/// (or `number`) property, or not reachable through `properties` keys alone makes the whole tool
/// invalid; the client must then leave the tool out.
pub fn param_headers(input_schema: &Value) -> Result<Vec<ParamHeader>, String> {
    let mut valid = Vec::new();
    collect_reachable(input_schema, &mut Vec::new(), &mut valid)?;
    // Any annotation the reachable walk did not accept sits somewhere it may not.
    let total = count_annotations(input_schema);
    if total != valid.len() {
        return Err(
            "x-mcp-header must annotate a property reachable through `properties` keys only"
                .to_owned(),
        );
    }
    let mut seen = std::collections::BTreeSet::new();
    for header in &valid {
        if !seen.insert(header.name.to_ascii_lowercase()) {
            return Err(format!("duplicate x-mcp-header \"{}\"", header.name));
        }
    }
    Ok(valid)
}

fn collect_reachable(
    schema: &Value,
    path: &mut Vec<String>,
    out: &mut Vec<ParamHeader>,
) -> Result<(), String> {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return Ok(());
    };
    for (key, property) in properties {
        path.push(key.clone());
        if let Some(raw) = property.get("x-mcp-header") {
            let name = raw
                .as_str()
                .ok_or_else(|| format!("x-mcp-header on \"{key}\" must be a string"))?;
            if name.is_empty() || !name.chars().all(is_tchar) {
                return Err(format!(
                    "x-mcp-header \"{name}\" is not a valid HTTP header token"
                ));
            }
            match property.get("type").and_then(Value::as_str) {
                Some("string" | "integer" | "boolean") => {}
                other => {
                    return Err(format!(
                        "x-mcp-header \"{name}\" annotates a {} property; only string, integer and boolean are allowed",
                        other.unwrap_or("untyped")
                    ));
                }
            }
            out.push(ParamHeader {
                name: name.to_owned(),
                path: path.clone(),
            });
        }
        collect_reachable(property, path, out)?;
        path.pop();
    }
    Ok(())
}

fn count_annotations(value: &Value) -> usize {
    match value {
        Value::Object(map) => {
            usize::from(map.contains_key("x-mcp-header"))
                + map.values().map(count_annotations).sum::<usize>()
        }
        Value::Array(items) => items.iter().map(count_annotations).sum(),
        _ => 0,
    }
}

/// The `Mcp-Param-{Name}` headers for one call's arguments. A missing value omits its header.
pub fn param_header_values(headers: &[ParamHeader], arguments: &Value) -> Vec<(String, String)> {
    headers
        .iter()
        .filter_map(|header| {
            let mut value = arguments;
            for key in &header.path {
                value = value.get(key)?;
            }
            let text = match value {
                Value::String(s) => s.clone(),
                Value::Bool(b) => b.to_string(),
                Value::Number(n) => {
                    let i = n.as_i64()?;
                    const MAX_SAFE: i64 = (1 << 53) - 1;
                    if !(-MAX_SAFE..=MAX_SAFE).contains(&i) {
                        return None;
                    }
                    i.to_string()
                }
                _ => return None,
            };
            Some((
                format!("Mcp-Param-{}", header.name),
                encode_header_value(&text),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_follow_the_installed_features_per_era() {
        let none = ClientFeatures::default();
        assert_eq!(none.legacy_capabilities(), json!({}));
        assert_eq!(none.modern_capabilities(), json!({}));

        let all = ClientFeatures {
            roots: true,
            sampling: true,
            sampling_tools: true,
            elicitation_form: true,
            elicitation_url: true,
            tasks: true,
        };
        assert_eq!(
            all.legacy_capabilities(),
            json!({
                "roots": { "listChanged": false },
                "sampling": { "tools": {} },
                "elicitation": { "form": {}, "url": {} }
            })
        );
        assert_eq!(
            all.modern_capabilities(),
            json!({
                "roots": {},
                "sampling": { "tools": {} },
                "elicitation": { "form": {}, "url": {} },
                "extensions": { "io.modelcontextprotocol/tasks": {} }
            })
        );
    }

    #[test]
    fn modern_meta_is_merged_into_existing_params() {
        let params = with_modern_meta(
            Some(json!({ "name": "t", "_meta": { "progressToken": "p1" } })),
            "2026-07-28",
            &json!({ "roots": {} }),
        );
        assert_eq!(params["name"], "t");
        assert_eq!(params["_meta"]["progressToken"], "p1");
        assert_eq!(params["_meta"][META_PROTOCOL_VERSION], "2026-07-28");
        assert_eq!(
            params["_meta"][META_CLIENT_CAPABILITIES],
            json!({ "roots": {} })
        );
        assert_eq!(params["_meta"][META_CLIENT_INFO]["name"], "cowork");
        let bare = with_modern_meta(None, "2026-07-28", &json!({}));
        assert_eq!(bare["_meta"][META_CLIENT_CAPABILITIES], json!({}));
    }

    #[test]
    fn classifies_result_types_and_modern_errors() {
        assert_eq!(
            classify_result(&json!({ "content": [] })),
            ResultKind::Complete
        );
        assert_eq!(
            classify_result(&json!({ "resultType": "task" })),
            ResultKind::Task
        );
        assert_eq!(
            classify_result(&json!({
                "resultType": "input_required",
                "inputRequests": { "a": { "method": "roots/list" } },
                "requestState": "opaque"
            })),
            ResultKind::InputRequired {
                input_requests: json!({ "a": { "method": "roots/list" } })
                    .as_object()
                    .cloned()
                    .unwrap(),
                request_state: Some("opaque".to_owned()),
            }
        );
        let err = RpcError::from_value(&json!({
            "code": -32022, "message": "no", "data": { "supported": ["2026-07-28"], "requested": "x" }
        }));
        assert!(err.is_modern());
        assert_eq!(err.supported_versions(), vec!["2026-07-28"]);
        assert!(!RpcError::from_value(&json!({ "code": -32601, "message": "x" })).is_modern());
        assert_eq!(
            pick_version(
                MODERN_PROTOCOL_VERSIONS,
                &["1999-01-01".into(), "2026-07-28".into()]
            ),
            Some("2026-07-28")
        );
    }

    #[test]
    fn parses_tasks_from_both_generations() {
        let v1 = TaskState::parse(&json!({
            "task": { "taskId": "t1", "status": "working", "ttl": 60000, "pollInterval": 500,
                      "createdAt": "x", "lastUpdatedAt": "y" }
        }))
        .unwrap();
        assert_eq!(v1.task_id, "t1");
        assert_eq!(v1.status, TaskStatus::Working);
        assert_eq!(v1.poll_interval_ms, Some(500));

        let v2 = TaskState::parse(&json!({
            "resultType": "complete", "taskId": "t2", "status": "failed", "ttlMs": null,
            "error": { "code": -32603, "message": "boom" }
        }))
        .unwrap();
        assert_eq!(v2.status, TaskStatus::Failed);
        assert!(v2.status.is_terminal());
        assert_eq!(v2.error.unwrap().message, "boom");

        assert_eq!(
            TaskSupport::of_tool(&json!({ "execution": { "taskSupport": "required" } })),
            TaskSupport::Required
        );
        assert_eq!(TaskSupport::of_tool(&json!({})), TaskSupport::Forbidden);
    }

    #[test]
    fn encodes_header_values_per_the_sentinel_rules() {
        assert_eq!(encode_header_value("us-west1"), "us-west1");
        assert_eq!(
            encode_header_value("Hello, 世界"),
            "=?base64?SGVsbG8sIOS4lueVjA==?="
        );
        assert_eq!(encode_header_value(" padded "), "=?base64?IHBhZGRlZCA=?=");
        assert_eq!(
            encode_header_value("line1\nline2"),
            "=?base64?bGluZTEKbGluZTI=?="
        );
        assert_eq!(
            encode_header_value("=?base64?literal?="),
            "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="
        );
    }

    #[test]
    fn validates_and_mirrors_x_mcp_header_parameters() {
        let schema = json!({
            "type": "object",
            "properties": {
                "region": { "type": "string", "x-mcp-header": "Region" },
                "opts": { "type": "object", "properties": {
                    "dry": { "type": "boolean", "x-mcp-header": "Dry-Run" },
                    "n": { "type": "integer", "x-mcp-header": "N" }
                } },
                "query": { "type": "string" }
            }
        });
        let headers = param_headers(&schema).unwrap();
        assert_eq!(headers.len(), 3);
        let values = param_header_values(
            &headers,
            &json!({ "region": "us-west1", "opts": { "dry": true, "n": -7 }, "query": "x" }),
        );
        assert!(values.contains(&("Mcp-Param-Region".to_owned(), "us-west1".to_owned())));
        assert!(values.contains(&("Mcp-Param-Dry-Run".to_owned(), "true".to_owned())));
        assert!(values.contains(&("Mcp-Param-N".to_owned(), "-7".to_owned())));
        assert!(param_header_values(&headers, &json!({})).is_empty());

        for bad in [
            json!({ "properties": { "a": { "type": "number", "x-mcp-header": "A" } } }),
            json!({ "properties": { "a": { "type": "string", "x-mcp-header": "" } } }),
            json!({ "properties": { "a": { "type": "string", "x-mcp-header": "Bad Name" } } }),
            json!({ "properties": {
                "a": { "type": "string", "x-mcp-header": "Dup" },
                "b": { "type": "string", "x-mcp-header": "dup" }
            } }),
            json!({ "properties": { "list": { "type": "array",
                "items": { "type": "string", "x-mcp-header": "Item" } } } }),
            json!({ "anyOf": [{ "properties": { "a": { "type": "string", "x-mcp-header": "A" } } }] }),
        ] {
            assert!(param_headers(&bad).is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn names_requests_for_the_mcp_name_header() {
        assert_eq!(
            mcp_name_for("tools/call", Some(&json!({ "name": "get_weather" }))),
            Some("get_weather".to_owned())
        );
        assert_eq!(
            mcp_name_for("resources/read", Some(&json!({ "uri": "file:///a" }))),
            Some("file:///a".to_owned())
        );
        assert_eq!(mcp_name_for("tools/list", None), None);
    }

    #[test]
    fn client_info_value_returns_cached_static_implementation() {
        let first = client_info_value();
        let second = client_info_value();
        assert!(std::ptr::eq(first, second));
        assert_eq!(first["name"], json!("cowork"));
        assert_eq!(first["title"], json!("Cowork"));
        assert_eq!(first["version"], json!(env!("CARGO_PKG_VERSION")));
        assert_eq!(client_info(), *first);
    }
}
