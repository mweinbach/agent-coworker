//! Strongly-typed JSON-RPC-lite notification and harness alert payloads.
//!
//! All wire field names match the canonical camelCase contract in `ws_jsonrpc_schema.json` so
//! producers serialize typed structs instead of ad-hoc `serde_json::json!({...})` literals.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Severity level for structured harness alerts and budget notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlertSeverity {
    Info,
    Warning,
    Error,
}

impl AlertSeverity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// Canonical machine-readable code for structured harness alerts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlertCode {
    BudgetWarning,
    BudgetExceeded,
    RateLimit,
    ToolFailure,
    ProtocolError,
    Info,
}

impl AlertCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BudgetWarning => "budget_warning",
            Self::BudgetExceeded => "budget_exceeded",
            Self::RateLimit => "rate_limit",
            Self::ToolFailure => "tool_failure",
            Self::ProtocolError => "protocol_error",
            Self::Info => "info",
        }
    }
}

/// Subsystem that originated a structured harness alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlertSource {
    Harness,
    Session,
    Tool,
    Provider,
    Mcp,
    Protocol,
}

impl AlertSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Harness => "harness",
            Self::Session => "session",
            Self::Tool => "tool",
            Self::Provider => "provider",
            Self::Mcp => "mcp",
            Self::Protocol => "protocol",
        }
    }
}

/// Structured alert emitted across the harness/server/client boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HarnessAlert {
    pub severity: AlertSeverity,
    pub code: AlertCode,
    pub source: AlertSource,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<i64>,
}

impl HarnessAlert {
    pub fn new(
        severity: AlertSeverity,
        code: AlertCode,
        source: AlertSource,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity,
            code,
            source,
            message: message.into(),
            session_id: None,
            turn_id: None,
            data: None,
            ts: None,
        }
    }

    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    pub fn with_turn_id(mut self, turn_id: impl Into<String>) -> Self {
        self.turn_id = Some(turn_id.into());
        self
    }

    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    pub fn with_ts(mut self, ts: i64) -> Self {
        self.ts = Some(ts);
        self
    }

    pub fn to_json_value(&self) -> Value {
        serde_json::to_value(self).expect("serialize HarnessAlert")
    }
}

fn default_log_type() -> String {
    "log".to_owned()
}

/// Wire payload for `cowork/log` notifications.
///
/// Preserves the canonical `line` field (required by `ws_jsonrpc_schema.json`) alongside `level`
/// and optional `message` alias for legacy consumer compatibility.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionLogNotification {
    #[serde(rename = "type", default = "default_log_type")]
    pub event_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    pub line: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<i64>,
}

impl SessionLogNotification {
    pub fn new(
        session_id: impl Into<String>,
        level: impl Into<String>,
        line: impl Into<String>,
    ) -> Self {
        Self {
            event_type: default_log_type(),
            session_id: Some(session_id.into()),
            level: Some(level.into()),
            line: line.into(),
            message: None,
            ts: None,
        }
    }

    pub fn info(session_id: impl Into<String>, line: impl Into<String>) -> Self {
        Self::new(session_id, "info", line)
    }

    pub fn warn(session_id: impl Into<String>, line: impl Into<String>) -> Self {
        Self::new(session_id, "warn", line)
    }

    pub fn error(session_id: impl Into<String>, line: impl Into<String>) -> Self {
        Self::new(session_id, "error", line)
    }

    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }

    pub fn with_ts(mut self, ts: i64) -> Self {
        self.ts = Some(ts);
        self
    }

    /// Returns `line` when non-empty, falling back to the optional `message` alias.
    pub fn effective_line(&self) -> &str {
        if !self.line.is_empty() {
            &self.line
        } else {
            self.message.as_deref().unwrap_or("")
        }
    }

    pub fn to_json_value(&self) -> Value {
        serde_json::to_value(self).expect("serialize SessionLogNotification")
    }
}

/// Discriminator for `cowork/session/budgetWarning` vs `cowork/session/budgetExceeded`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionBudgetEventType {
    BudgetWarning,
    BudgetExceeded,
}

/// Wire payload for `cowork/session/budgetWarning` and `cowork/session/budgetExceeded`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionBudgetNotification {
    #[serde(rename = "type")]
    pub event_type: SessionBudgetEventType,
    pub session_id: String,
    pub current_cost_usd: f64,
    pub threshold_usd: f64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<AlertSeverity>,
}

impl SessionBudgetNotification {
    pub fn warning(
        session_id: impl Into<String>,
        current_cost_usd: f64,
        threshold_usd: f64,
        message: impl Into<String>,
    ) -> Self {
        Self {
            event_type: SessionBudgetEventType::BudgetWarning,
            session_id: session_id.into(),
            current_cost_usd,
            threshold_usd,
            message: message.into(),
            severity: Some(AlertSeverity::Warning),
        }
    }

    pub fn exceeded(
        session_id: impl Into<String>,
        current_cost_usd: f64,
        threshold_usd: f64,
        message: impl Into<String>,
    ) -> Self {
        Self {
            event_type: SessionBudgetEventType::BudgetExceeded,
            session_id: session_id.into(),
            current_cost_usd,
            threshold_usd,
            message: message.into(),
            severity: Some(AlertSeverity::Error),
        }
    }

    pub fn with_severity(mut self, severity: AlertSeverity) -> Self {
        self.severity = Some(severity);
        self
    }

    pub const fn method_name(&self) -> &'static str {
        match self.event_type {
            SessionBudgetEventType::BudgetWarning => "cowork/session/budgetWarning",
            SessionBudgetEventType::BudgetExceeded => "cowork/session/budgetExceeded",
        }
    }

    pub fn to_json_value(&self) -> Value {
        serde_json::to_value(self).expect("serialize SessionBudgetNotification")
    }
}

fn default_error_type() -> String {
    "error".to_owned()
}

/// Wire payload for `error` notifications.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionErrorNotification {
    #[serde(rename = "type", default = "default_error_type")]
    pub event_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steer_request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl SessionErrorNotification {
    pub fn new(session_id: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            event_type: default_error_type(),
            session_id: Some(session_id.into()),
            message: message.into(),
            code: None,
            source: None,
            turn_id: None,
            steer_request_id: None,
            client_message_id: None,
            data: None,
        }
    }

    pub fn global(message: impl Into<String>) -> Self {
        Self {
            event_type: default_error_type(),
            session_id: None,
            message: message.into(),
            code: None,
            source: None,
            turn_id: None,
            steer_request_id: None,
            client_message_id: None,
            data: None,
        }
    }

    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self
    }

    pub fn with_turn_id(mut self, turn_id: impl Into<String>) -> Self {
        self.turn_id = Some(turn_id.into());
        self
    }

    pub fn with_steer_request_id(mut self, steer_request_id: impl Into<String>) -> Self {
        self.steer_request_id = Some(steer_request_id.into());
        self
    }

    pub fn with_client_message_id(mut self, client_message_id: impl Into<String>) -> Self {
        self.client_message_id = Some(client_message_id.into());
        self
    }

    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    pub fn to_json_value(&self) -> Value {
        serde_json::to_value(self).expect("serialize SessionErrorNotification")
    }
}

fn default_steer_accepted_type() -> String {
    "steer_accepted".to_owned()
}

/// Wire payload for `cowork/session/steerAccepted` notifications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionSteerAcceptedNotification {
    #[serde(rename = "type", default = "default_steer_accepted_type")]
    pub event_type: String,
    pub session_id: String,
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steer_request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_message_id: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued: Option<bool>,
}

impl SessionSteerAcceptedNotification {
    pub fn new(
        session_id: impl Into<String>,
        turn_id: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            event_type: default_steer_accepted_type(),
            session_id: session_id.into(),
            turn_id: turn_id.into(),
            steer_request_id: None,
            client_message_id: None,
            text: text.into(),
            queued: None,
        }
    }

    pub fn with_steer_request_id(mut self, steer_request_id: impl Into<String>) -> Self {
        self.steer_request_id = Some(steer_request_id.into());
        self
    }

    pub fn with_client_message_id(mut self, client_message_id: impl Into<String>) -> Self {
        self.client_message_id = Some(client_message_id.into());
        self
    }

    pub fn with_queued(mut self, queued: bool) -> Self {
        self.queued = Some(queued);
        self
    }

    pub fn to_json_value(&self) -> Value {
        serde_json::to_value(self).expect("serialize SessionSteerAcceptedNotification")
    }
}

fn default_todos_type() -> String {
    "todos".to_owned()
}

/// Wire payload for `cowork/todos` notifications.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionTodosNotification {
    #[serde(rename = "type", default = "default_todos_type")]
    pub event_type: String,
    pub session_id: String,
    pub todos: Vec<Value>,
}

impl SessionTodosNotification {
    pub fn new(session_id: impl Into<String>, todos: Vec<Value>) -> Self {
        Self {
            event_type: default_todos_type(),
            session_id: session_id.into(),
            todos,
        }
    }

    pub fn to_json_value(&self) -> Value {
        serde_json::to_value(self).expect("serialize SessionTodosNotification")
    }
}

/// Wire payload for `workspace/listChanged` notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceListChangedNotification {
    pub revision: u64,
}

impl WorkspaceListChangedNotification {
    pub const fn new(revision: u64) -> Self {
        Self { revision }
    }

    pub fn to_json_value(&self) -> Value {
        serde_json::to_value(self).expect("serialize WorkspaceListChangedNotification")
    }
}

/// Wire payload for `cowork/workspace/fileChanged` notifications.
///
/// `version` is intentionally always serialized (`null` for `kind == "deleted"`) to satisfy the
/// strict `ws_jsonrpc_schema.json` contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileChangedNotification {
    pub cwd: String,
    pub kind: String,
    pub path: String,
    pub version: Option<Value>,
}

impl WorkspaceFileChangedNotification {
    pub fn new(
        cwd: impl Into<String>,
        kind: impl Into<String>,
        path: impl Into<String>,
        version: Option<Value>,
    ) -> Self {
        Self {
            cwd: cwd.into(),
            kind: kind.into(),
            path: path.into(),
            version,
        }
    }

    pub fn changed(cwd: impl Into<String>, path: impl Into<String>, version: Value) -> Self {
        Self::new(cwd, "changed", path, Some(version))
    }

    pub fn deleted(cwd: impl Into<String>, path: impl Into<String>) -> Self {
        Self::new(cwd, "deleted", path, None)
    }

    pub fn to_json_value(&self) -> Value {
        serde_json::to_value(self).expect("serialize WorkspaceFileChangedNotification")
    }
}
