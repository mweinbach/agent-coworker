//! MCP server draft form serialization and validation (`mcpServerDraft.ts`, `mcpServerEditorState.ts`).

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::state::McpServerSummary;

/// Editable fields backing the MCP server editor dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpDraftInput {
    pub name: String,
    pub transport: String,
    pub enabled: bool,
    pub command: String,
    pub args: String,
    pub url: String,
    pub env_lines: String,
    pub header_lines: String,
}

impl Default for McpDraftInput {
    fn default() -> Self {
        Self {
            name: String::new(),
            transport: "stdio".to_string(),
            enabled: true,
            command: String::new(),
            args: String::new(),
            url: String::new(),
            env_lines: String::new(),
            header_lines: String::new(),
        }
    }
}

/// Optional authentication and runtime behavior fields on an MCP server draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerDraftExtras {
    pub cwd: String,
    pub icon: String,
    pub required: bool,
    pub retries: String,
    pub auth_type: String,
    pub header_name: String,
    pub prefix: String,
    pub key_id: String,
    pub oauth_scope: String,
    pub oauth_resource: String,
    pub oauth_mode: String,
}

impl Default for McpServerDraftExtras {
    fn default() -> Self {
        Self {
            cwd: String::new(),
            icon: String::new(),
            required: false,
            retries: String::new(),
            auth_type: "none".to_string(),
            header_name: String::new(),
            prefix: String::new(),
            key_id: String::new(),
            oauth_scope: String::new(),
            oauth_resource: String::new(),
            oauth_mode: "auto".to_string(),
        }
    }
}

/// Validation failure mapped to a specific field in the MCP editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpDraftValidationError {
    pub field: &'static str,
    pub message: String,
}

impl std::fmt::Display for McpDraftValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

/// Splits a command arguments string with single/double quotes and backslash escapes.
/// Inside double quotes, backslashes only escape `"`, `\`, `$`, `` ` ``, or whitespace so
/// Windows paths such as `"C:\Users\Alice\server.js"` retain their literal path separators.
pub fn parse_args_line(raw: &str) -> Result<Vec<String>, McpDraftValidationError> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut has_token = false;

    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            has_token = true;
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            } else if ch == '\\' {
                match chars.peek().copied() {
                    Some(next)
                        if matches!(next, '"' | '\\' | '$' | '`') || next.is_whitespace() =>
                    {
                        current.push(next);
                        chars.next();
                    }
                    _ => {
                        current.push('\\');
                    }
                }
            } else {
                current.push(ch);
            }
            has_token = true;
            continue;
        }
        match ch {
            '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                    has_token = true;
                } else {
                    return Err(McpDraftValidationError {
                        field: "args",
                        message: "Unclosed quote or trailing escape in arguments.".to_string(),
                    });
                }
            }
            '\'' => {
                in_single = true;
                has_token = true;
            }
            '"' => {
                in_double = true;
                has_token = true;
            }
            c if c.is_whitespace() => {
                if has_token {
                    args.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            other => {
                current.push(other);
                has_token = true;
            }
        }
    }

    if in_single || in_double {
        return Err(McpDraftValidationError {
            field: "args",
            message: "Unclosed quote or trailing escape in arguments.".to_string(),
        });
    }
    if has_token {
        args.push(current);
    }
    Ok(args)
}

/// Parses `KEY=VALUE` lines into a sorted map. Ignores blank lines and `#` comments.
pub fn parse_env_lines(raw: &str) -> Result<BTreeMap<String, String>, McpDraftValidationError> {
    let mut env = BTreeMap::new();
    for (idx, raw_line) in raw.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            return Err(McpDraftValidationError {
                field: "env",
                message: format!("Line {} in Environment must use KEY=VALUE format.", idx + 1),
            });
        };
        let key_trimmed = key.trim();
        if key_trimmed.is_empty() {
            return Err(McpDraftValidationError {
                field: "env",
                message: format!("Line {} has an empty variable name.", idx + 1),
            });
        }
        env.insert(key_trimmed.to_string(), val.trim().to_string());
    }
    Ok(env)
}

/// Parses `Header-Name: value` lines into a sorted map. Ignores blank lines.
pub fn parse_header_lines(raw: &str) -> Result<BTreeMap<String, String>, McpDraftValidationError> {
    let mut headers = BTreeMap::new();
    for (idx, raw_line) in raw.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, val)) = line.split_once(':') else {
            return Err(McpDraftValidationError {
                field: "headers",
                message: format!("Line {} in Headers must use Name: value format.", idx + 1),
            });
        };
        let name_trimmed = name.trim();
        if name_trimmed.is_empty() || name_trimmed.contains(char::is_whitespace) {
            return Err(McpDraftValidationError {
                field: "headers",
                message: format!("Line {} has an invalid header name.", idx + 1),
            });
        }
        headers.insert(name_trimmed.to_string(), val.trim().to_string());
    }
    Ok(headers)
}

/// Formats a JSON key-value object back into sorted `KEY=VALUE` or `Name: value` text lines.
pub fn format_kv_object(val: Option<&Value>, sep: &str) -> String {
    let Some(obj) = val.and_then(Value::as_object) else {
        return String::new();
    };
    let mut pairs: Vec<(&str, &str)> = obj
        .iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.as_str(), s)))
        .collect();
    pairs.sort_by_key(|(k, _)| *k);
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}{sep}{v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Formats an argument vector cleanly back into an editor string.
pub fn format_args_line(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            if arg.is_empty()
                || arg
                    .chars()
                    .any(|c| c.is_whitespace() || c == '"' || c == '\'' || c == '\\')
            {
                let escaped = arg.replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{escaped}\"")
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Validates and builds a protocol-compliant `McpServerConfig` JSON value.
pub fn build_mcp_server_config(
    draft: &McpDraftInput,
) -> Result<(String, Value), McpDraftValidationError> {
    build_mcp_server_config_with_extras(draft, &McpServerDraftExtras::default(), None)
}

/// Validates and builds a protocol-compliant `McpServerConfig` JSON value including
/// authentication, working directory, icon, retry, and required flags while preserving
/// existing config fields when editing.
pub fn build_mcp_server_config_with_extras(
    draft: &McpDraftInput,
    extras: &McpServerDraftExtras,
    base_config: Option<&Value>,
) -> Result<(String, Value), McpDraftValidationError> {
    let name = draft.name.trim().to_string();
    if name.is_empty() {
        return Err(McpDraftValidationError {
            field: "name",
            message: "Server name is required.".to_string(),
        });
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(McpDraftValidationError {
            field: "name",
            message: "Server name may contain only letters, digits, '.', '_', or '-'.".to_string(),
        });
    }

    let retries_trimmed = extras.retries.trim();
    let retries: Option<u32> = if retries_trimmed.is_empty() {
        None
    } else {
        let parsed = retries_trimmed
            .parse::<u32>()
            .map_err(|_| McpDraftValidationError {
                field: "retries",
                message: "Retries must be a non-negative integer.".to_string(),
            })?;
        Some(parsed)
    };

    let kind = match draft.transport.trim().to_ascii_lowercase().as_str() {
        "http" | "streamable-http" | "streamable_http" => "http",
        "sse" => "sse",
        _ => "stdio",
    };

    let base_transport_obj = base_config
        .and_then(|b| b.get("transport"))
        .and_then(Value::as_object);
    let base_transport_kind = base_transport_obj
        .and_then(|t| t.get("type"))
        .and_then(Value::as_str)
        .map(|s| match s.trim().to_ascii_lowercase().as_str() {
            "http" | "streamable-http" | "streamable_http" => "http",
            "sse" => "sse",
            _ => "stdio",
        });

    let transport = if kind == "stdio" {
        let command = draft.command.trim().to_string();
        if command.is_empty() {
            return Err(McpDraftValidationError {
                field: "command",
                message: "Command is required for stdio MCP servers.".to_string(),
            });
        }
        let args = parse_args_line(&draft.args)?;
        let env = parse_env_lines(&draft.env_lines)?;
        let mut obj = if base_transport_kind == Some("stdio") {
            base_transport_obj.cloned().unwrap_or_default()
        } else {
            Map::new()
        };
        obj.remove("auth");
        obj.remove("url");
        obj.remove("headers");
        obj.insert("type".to_string(), json!("stdio"));
        obj.insert("command".to_string(), json!(command));
        if !args.is_empty() {
            obj.insert("args".to_string(), json!(args));
        } else {
            obj.remove("args");
        }
        let cwd = extras.cwd.trim();
        if !cwd.is_empty() {
            obj.insert("cwd".to_string(), json!(cwd));
        } else {
            obj.remove("cwd");
        }
        if !env.is_empty() {
            obj.insert("env".to_string(), json!(env));
        } else {
            obj.remove("env");
        }
        Value::Object(obj)
    } else {
        let url_raw = draft.url.trim();
        let Ok(parsed) = url::Url::parse(url_raw) else {
            return Err(McpDraftValidationError {
                field: "url",
                message: "Enter a valid http:// or https:// URL.".to_string(),
            });
        };
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(McpDraftValidationError {
                field: "url",
                message: "Remote MCP URLs must use http:// or https:// with a host.".to_string(),
            });
        }
        let headers = parse_header_lines(&draft.header_lines)?;
        let mut obj = if base_transport_kind == Some(kind) {
            base_transport_obj.cloned().unwrap_or_default()
        } else {
            Map::new()
        };
        obj.remove("auth");
        obj.remove("command");
        obj.remove("args");
        obj.remove("cwd");
        obj.remove("env");
        obj.insert("type".to_string(), json!(kind));
        obj.insert("url".to_string(), json!(url_raw));
        if !headers.is_empty() {
            obj.insert("headers".to_string(), json!(headers));
        } else {
            obj.remove("headers");
        }
        Value::Object(obj)
    };

    let mut cfg = base_config
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    cfg.insert("name".to_string(), json!(name));
    cfg.insert("transport".to_string(), transport);
    cfg.insert("enabled".to_string(), json!(draft.enabled));
    if extras.required {
        cfg.insert("required".to_string(), json!(true));
    } else {
        cfg.remove("required");
    }
    if let Some(r) = retries {
        cfg.insert("retries".to_string(), json!(r));
    } else {
        cfg.remove("retries");
    }
    let icon = extras.icon.trim();
    if !icon.is_empty() {
        cfg.insert("icon".to_string(), json!(icon));
    } else {
        cfg.remove("icon");
    }

    let auth_kind = extras.auth_type.trim().to_ascii_lowercase();
    let existing_auth = base_config
        .and_then(|b| b.get("auth").or_else(|| b.pointer("/transport/auth")))
        .filter(|v| !v.is_null());

    let auth_value: Option<Value> = if kind == "stdio" {
        if base_transport_kind == Some("stdio") {
            let existing_type = existing_auth
                .and_then(|a| a.get("type"))
                .and_then(Value::as_str);
            let matches_existing = match auth_kind.as_str() {
                "api_key" => existing_type == Some("api_key"),
                "oauth" => matches!(existing_type, Some("oauth" | "oauth_pending")),
                _ => true,
            };
            existing_auth.filter(|_| matches_existing).cloned()
        } else {
            None
        }
    } else {
        match auth_kind.as_str() {
            "api_key" => {
                let mut auth = existing_auth
                    .and_then(Value::as_object)
                    .filter(|obj| obj.get("type").and_then(Value::as_str) == Some("api_key"))
                    .cloned()
                    .unwrap_or_default();
                auth.insert("type".to_string(), json!("api_key"));
                if !extras.header_name.trim().is_empty() {
                    auth.insert("headerName".to_string(), json!(extras.header_name.trim()));
                } else {
                    auth.remove("headerName");
                }
                if !extras.prefix.trim().is_empty() {
                    auth.insert("prefix".to_string(), json!(extras.prefix.trim()));
                } else {
                    auth.remove("prefix");
                }
                if !extras.key_id.trim().is_empty() {
                    auth.insert("keyId".to_string(), json!(extras.key_id.trim()));
                } else {
                    auth.remove("keyId");
                }
                Some(Value::Object(auth))
            }
            "oauth" => {
                let mut auth = existing_auth
                    .and_then(Value::as_object)
                    .filter(|obj| {
                        matches!(
                            obj.get("type").and_then(Value::as_str),
                            Some("oauth" | "oauth_pending")
                        )
                    })
                    .cloned()
                    .unwrap_or_default();
                auth.insert("type".to_string(), json!("oauth"));
                if !extras.oauth_scope.trim().is_empty() {
                    auth.insert("scope".to_string(), json!(extras.oauth_scope.trim()));
                } else {
                    auth.remove("scope");
                }
                if !extras.oauth_resource.trim().is_empty() {
                    auth.insert("resource".to_string(), json!(extras.oauth_resource.trim()));
                } else {
                    auth.remove("resource");
                }
                let mode = if extras.oauth_mode.trim().eq_ignore_ascii_case("code") {
                    "code"
                } else {
                    "auto"
                };
                auth.insert("oauthMode".to_string(), json!(mode));
                Some(Value::Object(auth))
            }
            _ => {
                if existing_auth.is_some() {
                    Some(json!({ "type": "none" }))
                } else {
                    None
                }
            }
        }
    };
    if let Some(auth) = auth_value {
        cfg.insert("auth".to_string(), auth);
    } else {
        cfg.remove("auth");
    }

    Ok((name, Value::Object(cfg)))
}

/// Hydrates optional authentication and runtime extras from an `McpServerSummary`.
pub fn draft_extras_from_summary(summary: &McpServerSummary) -> McpServerDraftExtras {
    let transport_obj = summary.config.get("transport").unwrap_or(&summary.config);
    let cwd = transport_obj
        .get("cwd")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let icon = summary
        .config
        .get("icon")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let required = summary
        .config
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let retries = summary
        .config
        .get("retries")
        .and_then(Value::as_u64)
        .map(|v| v.to_string())
        .unwrap_or_default();

    let auth_obj = summary
        .config
        .get("auth")
        .or_else(|| transport_obj.get("auth"));
    let inferred_mode = summary
        .auth_status
        .as_deref()
        .or_else(|| summary.config.get("authMode").and_then(Value::as_str));
    let auth_type = match auth_obj
        .and_then(|a| a.get("type"))
        .and_then(Value::as_str)
        .or(inferred_mode)
    {
        Some("api_key") => "api_key".to_string(),
        Some("oauth" | "oauth_pending") => "oauth".to_string(),
        _ => "none".to_string(),
    };

    let header_name = auth_obj
        .and_then(|a| a.get("headerName"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let prefix = auth_obj
        .and_then(|a| a.get("prefix"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let key_id = auth_obj
        .and_then(|a| a.get("keyId"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let oauth_scope = auth_obj
        .and_then(|a| a.get("scope"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let oauth_resource = auth_obj
        .and_then(|a| a.get("resource"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let oauth_mode = if auth_obj
        .and_then(|a| a.get("oauthMode"))
        .and_then(Value::as_str)
        == Some("code")
    {
        "code".to_string()
    } else {
        "auto".to_string()
    };

    McpServerDraftExtras {
        cwd,
        icon,
        required,
        retries,
        auth_type,
        header_name,
        prefix,
        key_id,
        oauth_scope,
        oauth_resource,
        oauth_mode,
    }
}

/// Hydrates editable draft fields from an existing `McpServerSummary`.
pub fn draft_from_summary(summary: &McpServerSummary) -> McpDraftInput {
    let transport_obj = summary.config.get("transport").unwrap_or(&summary.config);
    let kind = transport_obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or(summary.transport.as_str())
        .to_ascii_lowercase();
    let transport = match kind.as_str() {
        "http" | "streamable-http" => "http".to_string(),
        "sse" => "sse".to_string(),
        _ => "stdio".to_string(),
    };

    let command = transport_obj
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let args_vec: Vec<String> = transport_obj
        .get("args")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let url = transport_obj
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    McpDraftInput {
        name: summary.name.clone(),
        transport,
        enabled: summary.enabled,
        command,
        args: format_args_line(&args_vec),
        url,
        env_lines: format_kv_object(transport_obj.get("env"), "="),
        header_lines: format_kv_object(transport_obj.get("headers"), ": "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdio_draft() -> McpDraftInput {
        McpDraftInput {
            name: "local-tool".into(),
            transport: "stdio".into(),
            command: "npx".into(),
            ..Default::default()
        }
    }

    #[test]
    fn stdio_drops_remote_auth_unless_preserved_from_stdio_base() {
        let draft = stdio_draft();

        // New stdio server ignores stale remote auth selections.
        for auth_type in ["api_key", "oauth"] {
            let extras = McpServerDraftExtras {
                auth_type: auth_type.into(),
                ..Default::default()
            };
            let (_, cfg) = build_mcp_server_config_with_extras(&draft, &extras, None).unwrap();
            assert!(cfg.get("auth").is_none(), "auth_type={auth_type}");
        }

        // Switching from a remote HTTP server to stdio drops existing auth.
        let http_base = json!({
            "transport": { "type": "http", "url": "https://example.com/mcp" },
            "auth": { "type": "oauth", "scope": "read" }
        });
        for auth_type in ["oauth", "none"] {
            let extras = McpServerDraftExtras {
                auth_type: auth_type.into(),
                ..Default::default()
            };
            let (_, cfg) =
                build_mcp_server_config_with_extras(&draft, &extras, Some(&http_base)).unwrap();
            assert!(cfg.get("auth").is_none(), "switched auth_type={auth_type}");
        }

        // Editing an existing stdio server preserves matching auth, and drops mismatched auth.
        let stdio_base = json!({
            "transport": { "type": "stdio", "command": "npx" },
            "auth": { "type": "api_key", "keyId": "k1" }
        });
        let (_, kept_none) = build_mcp_server_config_with_extras(
            &draft,
            &McpServerDraftExtras::default(),
            Some(&stdio_base),
        )
        .unwrap();
        assert_eq!(kept_none["auth"], stdio_base["auth"]);

        let (_, kept_same) = build_mcp_server_config_with_extras(
            &draft,
            &McpServerDraftExtras {
                auth_type: "api_key".into(),
                ..Default::default()
            },
            Some(&stdio_base),
        )
        .unwrap();
        assert_eq!(kept_same["auth"], stdio_base["auth"]);

        let (_, dropped_switched) = build_mcp_server_config_with_extras(
            &draft,
            &McpServerDraftExtras {
                auth_type: "oauth".into(),
                ..Default::default()
            },
            Some(&stdio_base),
        )
        .unwrap();
        assert!(dropped_switched.get("auth").is_none());

        // Existing stdio server without auth does not gain remote auth.
        let stdio_no_auth = json!({ "transport": { "type": "stdio", "command": "npx" } });
        let (_, still_none) = build_mcp_server_config_with_extras(
            &draft,
            &McpServerDraftExtras {
                auth_type: "oauth".into(),
                ..Default::default()
            },
            Some(&stdio_no_auth),
        )
        .unwrap();
        assert!(still_none.get("auth").is_none());
    }
}
