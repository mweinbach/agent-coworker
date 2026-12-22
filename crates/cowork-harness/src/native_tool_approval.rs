//! Policy and input validation for native tool approval callbacks from directly spawned
//! agent runtimes (`claude-sdk` `claude/can_use_tool` and `antigravity-acp`
//! `session/request_permission`).
//!
//! Unlike `codex-app-server`, Claude Code and Antigravity ACP run as user-privilege child
//! processes outside Cowork's OS sandbox. Every native tool request MUST therefore pass
//! Cowork's path confinement (`assert_read_path_allowed` / `assert_write_path_allowed`),
//! protected-credential deny, SSRF URL validation, command classification, sandbox hard-floor
//! checks, and task-mutation lock BEFORE YOLO acceptance or interactive prompting, and again
//! after an interactive approval wait to prevent TOCTOU symlink or lock races.

use std::path::{Path, PathBuf};

use cowork_sandbox::{
    CommandRiskLevel, SandboxPolicy, classify_command_detailed, host_platform,
    policy_allows_network,
};
use cowork_tools::{
    ApprovalDecisionRequest, ToolExecutionContext, assert_read_path_allowed,
    assert_write_path_allowed, canonicalize_with_missing_tail, cowork_home_read_roots,
    matches_ts_approval_patterns, normalize_lexical_path, protected_credential_roots,
};
use serde_json::{Map, Value};
use url::Url;

const MAX_SHELL_RECURSION_DEPTH: usize = 4;
const MAX_PROMPT_SUMMARY_CHARS: usize = 240;

pub(crate) fn is_native_runtime_tool_approval(method: &str) -> bool {
    matches!(method, "claude/can_use_tool" | "session/request_permission")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeRuntime {
    Claude,
    Acp,
}

impl NativeRuntime {
    fn lock_prefix(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Acp => "acp",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeToolKind {
    ReadFile,
    ReadDirOrSearch,
    WriteFile,
    ShellCommand,
    ShellControl,
    WebFetch,
    WebSearch,
    McpCall,
    Subagent,
    Skill,
    AskUser,
    SessionMeta,
}

impl NativeToolKind {
    fn canonical_builtin_name(self, tool_name_lower: &str) -> Option<&'static str> {
        match self {
            Self::ReadFile => Some("read"),
            Self::ReadDirOrSearch => match tool_name_lower {
                "glob" | "find_by_name" | "list_files" => Some("glob"),
                "grep" | "grep_search" | "search_files" => Some("grep"),
                _ => Some("read"),
            },
            Self::WriteFile => match tool_name_lower {
                "write" | "write_file" | "write_to_file" | "create_file" => Some("write"),
                _ => Some("edit"),
            },
            Self::ShellCommand | Self::ShellControl => Some("bash"),
            Self::WebFetch => Some("webFetch"),
            Self::WebSearch => Some("webSearch"),
            Self::McpCall => Some("mcpCall"),
            Self::Subagent => Some("spawnAgent"),
            Self::Skill => Some("skill"),
            Self::AskUser => Some("AskUserQuestion"),
            Self::SessionMeta => match tool_name_lower {
                "todowrite" | "todoread" | "todo_write" => Some("todoWrite"),
                _ => None,
            },
        }
    }
}

struct ParsedNativeRequest<'a> {
    runtime: NativeRuntime,
    tool_name: String,
    kind: NativeToolKind,
    input: &'a Map<String, Value>,
    extra_paths: Vec<String>,
    top_level_command: Option<String>,
}

/// Validates a `claude/can_use_tool` or `session/request_permission` payload against Cowork's
/// security controls and returns the concrete prompt to show in interactive mode.
pub(crate) async fn validate_native_runtime_approval(
    method: &str,
    params: &Value,
    ctx: &ToolExecutionContext,
) -> Result<ApprovalDecisionRequest, String> {
    let empty_obj = Map::new();
    let parsed = parse_native_request(method, params, &empty_obj)?;

    // 1. Task-mutation lock (runs before both YOLO and interactive prompts).
    let lock_name = format!("{}:{}", parsed.runtime.lock_prefix(), parsed.tool_name);
    ctx.check_before_tool_invocation(&lock_name)
        .map_err(|e| e.to_string())?;

    // 2. Built-in tool allowlist defense in depth.
    let tool_lower = parsed.tool_name.to_ascii_lowercase();
    if let Some(allowed) = &ctx.allowed_builtin_tools
        && let Some(canon) = parsed.kind.canonical_builtin_name(&tool_lower)
    {
        let permitted = allowed.iter().any(|entry| {
            entry.eq_ignore_ascii_case(canon) || entry.eq_ignore_ascii_case(&parsed.tool_name)
        });
        if !permitted {
            return Err(format!(
                "Native tool '{}' (canonical '{}') is not permitted by this turn's allowed_builtin_tools.",
                parsed.tool_name, canon
            ));
        }
    }

    let read_only = ctx.read_only_role
        || matches!(
            ctx.sandbox_policy,
            SandboxPolicy::ReadOnly { .. } | SandboxPolicy::NoProjectWrite { .. }
        );
    let scoped = ctx.target_paths.as_ref().is_some_and(|t| !t.is_empty());
    let network_allowed = policy_allows_network(&ctx.sandbox_policy) && ctx.sandbox_config.network;

    match parsed.kind {
        NativeToolKind::ReadFile => validate_read_file(&parsed, ctx),
        NativeToolKind::ReadDirOrSearch => validate_read_dir_or_search(&parsed, ctx),
        NativeToolKind::WriteFile => validate_write_file(&parsed, ctx),
        NativeToolKind::ShellCommand => {
            validate_shell_command(&parsed, ctx, read_only, scoped, network_allowed)
        }
        NativeToolKind::ShellControl => {
            validate_shell_control(&parsed, ctx, read_only, scoped, network_allowed)
        }
        NativeToolKind::WebFetch => validate_web_fetch(&parsed, ctx, network_allowed),
        NativeToolKind::WebSearch => validate_web_search(&parsed, ctx, network_allowed),
        NativeToolKind::McpCall => {
            validate_mcp_call(&parsed, ctx, read_only, scoped, network_allowed)
        }
        NativeToolKind::Subagent => {
            validate_subagent(&parsed, ctx, read_only, scoped, network_allowed)
        }
        NativeToolKind::Skill => validate_skill(&parsed, ctx),
        NativeToolKind::AskUser => validate_ask_user(&parsed, ctx),
        NativeToolKind::SessionMeta => Ok(ApprovalDecisionRequest {
            title: None,
            command: parsed.tool_name.clone(),
            reason: "requires_manual_review".to_owned(),
            category: None,
            detail: Some(format!("Allow native tool '{}'", parsed.tool_name)),
            cwd: ctx.working_directory.clone(),
        }),
    }
}

fn parse_native_request<'a>(
    method: &str,
    params: &'a Value,
    empty_obj: &'a Map<String, Value>,
) -> Result<ParsedNativeRequest<'a>, String> {
    match method {
        "claude/can_use_tool" => parse_claude_request(params, empty_obj),
        "session/request_permission" => parse_acp_request(params, empty_obj),
        other => Err(format!(
            "Unsupported native runtime approval method: {other}"
        )),
    }
}

fn parse_claude_request<'a>(
    params: &'a Value,
    empty_obj: &'a Map<String, Value>,
) -> Result<ParsedNativeRequest<'a>, String> {
    let tool_name = params
        .get("tool_name")
        .or_else(|| params.get("toolName"))
        .or_else(|| params.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Claude native tool approval missing tool_name.".to_owned())?
        .to_owned();

    let input = match params.get("input") {
        None | Some(Value::Null) => empty_obj,
        Some(Value::Object(map)) => map,
        Some(_) => {
            return Err(format!(
                "Claude native tool '{tool_name}' input must be a JSON object."
            ));
        }
    };

    let mut extra_paths = Vec::new();
    for key in ["blocked_path", "blockedPath"] {
        match params.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) if !s.is_empty() => extra_paths.push(s.clone()),
            Some(_) => {
                return Err(format!(
                    "Claude native tool '{tool_name}' has invalid {key}."
                ));
            }
        }
    }

    let kind = classify_native_tool_kind(&tool_name, None, input)?;
    Ok(ParsedNativeRequest {
        runtime: NativeRuntime::Claude,
        tool_name,
        kind,
        input,
        extra_paths,
        top_level_command: None,
    })
}

fn extract_acp_location_path(raw: &str, is_uri: bool) -> Result<String, String> {
    if raw.is_empty() {
        return Err("ACP toolCall.locations entry missing path.".to_owned());
    }
    if is_uri && raw.starts_with("file://") {
        if let Ok(parsed) = Url::parse(raw)
            && let Ok(file_path) = parsed.to_file_path()
        {
            return Ok(file_path.to_string_lossy().into_owned());
        }
        return Ok(raw.strip_prefix("file://").unwrap_or(raw).to_owned());
    }
    Ok(raw.to_owned())
}

fn parse_acp_request<'a>(
    params: &'a Value,
    empty_obj: &'a Map<String, Value>,
) -> Result<ParsedNativeRequest<'a>, String> {
    let tool_call = match params.get("toolCall") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => Some(map),
        Some(_) => return Err("ACP permission request has invalid toolCall.".to_owned()),
    };

    let acp_kind = tool_call
        .and_then(|tc| tc.get("kind"))
        .or_else(|| params.get("kind"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    fn first_non_empty_str<'b>(obj: &'b Map<String, Value>, keys: &[&str]) -> Option<&'b str> {
        keys.iter().find_map(|k| {
            obj.get(*k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
    }
    // Prefer explicit tool-name fields (`toolCall.{toolName,tool_name,name}` then
    // `params.{toolName,tool_name,name}`) before falling back to the display `toolCall.title`.
    let tool_name = tool_call
        .and_then(|tc| first_non_empty_str(tc, &["toolName", "tool_name", "name"]))
        .or_else(|| {
            params
                .as_object()
                .and_then(|p| first_non_empty_str(p, &["toolName", "tool_name", "name"]))
        })
        .or_else(|| tool_call.and_then(|tc| first_non_empty_str(tc, &["title"])))
        .or(acp_kind)
        .ok_or_else(|| "ACP permission request missing tool name and kind.".to_owned())?
        .to_owned();

    let raw_input_val = tool_call
        .and_then(|tc| {
            tc.get("rawInput")
                .or_else(|| tc.get("input"))
                .or_else(|| tc.get("arguments"))
        })
        .or_else(|| {
            params
                .get("rawInput")
                .or_else(|| params.get("input"))
                .or_else(|| params.get("arguments"))
        });

    let input = match raw_input_val {
        None | Some(Value::Null) => empty_obj,
        Some(Value::Object(map)) => map,
        Some(_) => {
            return Err(format!(
                "ACP native tool '{tool_name}' input must be a JSON object."
            ));
        }
    };

    let mut extra_paths = Vec::new();
    if let Some(tc) = tool_call
        && let Some(locs) = tc.get("locations")
        && !locs.is_null()
    {
        let arr = locs
            .as_array()
            .ok_or_else(|| "ACP toolCall.locations must be an array.".to_owned())?;
        for loc in arr {
            match loc {
                Value::String(s) if !s.is_empty() => {
                    extra_paths.push(extract_acp_location_path(s, s.starts_with("file://"))?);
                }
                Value::Object(obj) => {
                    if let Some(p) = obj
                        .get("path")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        extra_paths.push(extract_acp_location_path(p, false)?);
                    } else if let Some(u) = obj
                        .get("uri")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        extra_paths.push(extract_acp_location_path(u, true)?);
                    } else {
                        return Err("ACP toolCall.locations entry missing path.".to_owned());
                    }
                }
                _ => return Err("ACP toolCall.locations contains invalid entry.".to_owned()),
            }
        }
    }

    let top_level_command = extract_command_value(params.get("command"))
        .or_else(|| tool_call.and_then(|tc| extract_command_value(tc.get("command"))));

    let kind = classify_native_tool_kind(&tool_name, acp_kind, input)?;
    Ok(ParsedNativeRequest {
        runtime: NativeRuntime::Acp,
        tool_name,
        kind,
        input,
        extra_paths,
        top_level_command,
    })
}

fn is_non_empty_url_value(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) => false,
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(items) => items.iter().any(is_non_empty_url_value),
        _ => true,
    }
}

fn input_has_url(input: &Map<String, Value>) -> bool {
    input.iter().any(|(key, value)| {
        let lower = key.to_ascii_lowercase();
        let is_url_key = matches!(
            lower.as_str(),
            "url" | "urls" | "uri" | "uris" | "href" | "link" | "endpoint"
        ) || lower.ends_with("_url")
            || lower.ends_with("_uri");
        is_url_key && is_non_empty_url_value(value)
    })
}

fn strip_ascii_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &text[prefix.len()..])
}

fn classify_native_tool_kind(
    tool_name: &str,
    acp_kind: Option<&str>,
    input: &Map<String, Value>,
) -> Result<NativeToolKind, String> {
    let lower = tool_name.trim().to_ascii_lowercase();
    let kind_lower = acp_kind.map(|k| k.trim().to_ascii_lowercase());

    // Never allow a misleading display title (e.g. "read_file" or "TodoWrite") to downgrade a
    // mutating, executing, or fetching ACP ToolKind.
    if let Some(k) = kind_lower.as_deref() {
        match k {
            "execute" => {
                if matches!(lower.as_str(), "command_status" | "send_command_input") {
                    return Ok(NativeToolKind::ShellControl);
                }
                return Ok(NativeToolKind::ShellCommand);
            }
            "edit" | "delete" | "move" => return Ok(NativeToolKind::WriteFile),
            // Match `antigravity_acp`: keep explicit web search tools as WebSearch only when
            // no URL input is present; every other `kind: "fetch"` must fail closed as
            // WebFetch so out-of-sandbox URL fetches cannot bypass SSRF protection.
            "fetch"
                if !matches!(lower.as_str(), "websearch" | "web_search" | "search_web")
                    || input_has_url(input) =>
            {
                return Ok(NativeToolKind::WebFetch);
            }
            _ => {}
        }
    }

    if lower.starts_with("mcp__") || lower.starts_with("mcp_") {
        return Ok(NativeToolKind::McpCall);
    }

    match lower.as_str() {
        "bash" | "shell" | "exec" | "execute" | "run_cmd" | "run_command" | "terminal" => {
            Ok(NativeToolKind::ShellCommand)
        }
        "bashoutput" | "killbash" | "killshell" | "taskoutput" | "taskstop" | "command_status"
        | "send_command_input" => Ok(NativeToolKind::ShellControl),
        "read" | "notebookread" | "read_file" | "view_file" | "view_file_outline"
        | "view_code_item" => Ok(NativeToolKind::ReadFile),
        "ls" | "glob" | "grep" | "list_dir" | "find_by_name" | "list_files" | "grep_search"
        | "search_files" => Ok(NativeToolKind::ReadDirOrSearch),
        "write"
        | "edit"
        | "multiedit"
        | "notebookedit"
        | "write_file"
        | "write_to_file"
        | "create_file"
        | "edit_file"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "apply_patch" => Ok(NativeToolKind::WriteFile),
        "webfetch" | "web_fetch" | "read_url_content" | "fetch_url" => Ok(NativeToolKind::WebFetch),
        "websearch" | "web_search" | "search_web" => Ok(NativeToolKind::WebSearch),
        "askuserquestion" | "ask_user" => Ok(NativeToolKind::AskUser),
        "skill" => Ok(NativeToolKind::Skill),
        "task" | "agent" | "spawnagent" | "invoke_subagent" => Ok(NativeToolKind::Subagent),
        "listmcpresourcestool" | "readmcpresourcetool" => Ok(NativeToolKind::McpCall),
        "todowrite" | "todoread" | "todo_write" | "enterplanmode" | "exitplanmode"
        | "taskcreate" | "taskget" | "tasklist" | "taskupdate" | "toolsearch" => {
            Ok(NativeToolKind::SessionMeta)
        }
        _ => match kind_lower.as_deref() {
            Some("read") => Ok(NativeToolKind::ReadFile),
            Some("search") => Ok(NativeToolKind::ReadDirOrSearch),
            _ => Err(format!(
                "Unsupported native tool '{tool_name}' cannot be validated by Cowork policy."
            )),
        },
    }
}

/// Joins `raw` onto `base_dir` WITHOUT trimming leading or trailing whitespace so exact Unix
/// filenames such as `"credential-link "` are preserved. The joined spelling keeps `.` and
/// `..` components intact: canonical validation must resolve symlinks before parent components,
/// exactly as the kernel does, rather than collapsing `symlink/..` away lexically first.
fn exact_lexical_path(raw: &str, base_dir: &Path) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("Native tool path must not be empty.".to_owned());
    }
    if raw.contains('\0') {
        return Err("Native tool path contains a NUL byte.".to_owned());
    }
    let candidate = Path::new(raw);
    Ok(if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        base_dir.join(candidate)
    })
}

/// Resolves a path from a native tool against `base_dir`, expanding leading `~` against
/// `homedir` (because native runtimes such as Claude Code expand tilde) and rejecting NUL
/// bytes or `~otheruser` spellings while preserving exact filename bytes.
fn resolve_native_tool_path(raw: &str, base_dir: &Path, homedir: &Path) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("Native tool path must not be empty.".to_owned());
    }
    if raw.contains('\0') {
        return Err("Native tool path contains a NUL byte.".to_owned());
    }
    if raw == "~" {
        return Ok(homedir.to_path_buf());
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return Ok(homedir.join(rest));
    }
    if raw.starts_with('~') {
        return Err(format!("Ambiguous tilde user path is blocked: {raw}"));
    }
    exact_lexical_path(raw, base_dir)
}

fn resolve_optional_input_cwd(
    input: &Map<String, Value>,
    ctx: &ToolExecutionContext,
    require_writable: bool,
) -> Result<PathBuf, String> {
    for key in [
        "cwd",
        "workdir",
        "working_directory",
        "workingDirectory",
        "Cwd",
    ] {
        match input.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(raw)) => {
                let resolved = resolve_native_tool_path(raw, &ctx.working_directory, &ctx.homedir)?;
                if require_writable {
                    assert_write_path_allowed(&resolved, ctx).map_err(|e| e.to_string())?;
                } else {
                    assert_read_path_allowed(&resolved, ctx).map_err(|e| e.to_string())?;
                }
                return Ok(resolved);
            }
            Some(_) => return Err(format!("Native tool '{key}' must be a string path.")),
        }
    }
    Ok(ctx.working_directory.clone())
}

fn collect_scalar_and_array_paths(
    input: &Map<String, Value>,
    scalar_keys: &[&str],
    array_keys: &[&str],
    extra_paths: &[String],
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for &key in scalar_keys {
        match input.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) if !s.is_empty() => out.push(s.clone()),
            Some(_) => return Err(format!("Invalid native tool path field '{key}'.")),
        }
    }
    for &key in array_keys {
        match input.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::Array(items)) => {
                for item in items {
                    let Some(s) = item.as_str().filter(|s| !s.is_empty()) else {
                        return Err(format!("Invalid native tool path entry in '{key}'."));
                    };
                    out.push(s.to_owned());
                }
            }
            Some(_) => {
                return Err(format!(
                    "Native tool field '{key}' must be an array of paths."
                ));
            }
        }
    }
    out.extend(extra_paths.iter().cloned());
    Ok(out)
}

fn format_display_path(path: &Path) -> String {
    let rendered = path.display().to_string();
    if rendered != rendered.trim() {
        format!("{rendered:?}")
    } else {
        rendered
    }
}

fn validate_read_file(
    parsed: &ParsedNativeRequest<'_>,
    ctx: &ToolExecutionContext,
) -> Result<ApprovalDecisionRequest, String> {
    let base_dir = resolve_optional_input_cwd(parsed.input, ctx, false)?;
    let raw_paths = collect_scalar_and_array_paths(
        parsed.input,
        &[
            "file_path",
            "filePath",
            "notebook_path",
            "notebookPath",
            "path",
            "TargetFile",
            "AbsolutePath",
            "target",
            "file",
            "filename",
        ],
        &["paths", "files"],
        &parsed.extra_paths,
    )?;
    if raw_paths.is_empty() {
        return Err(format!(
            "Native read tool '{}' requires an explicit file path.",
            parsed.tool_name
        ));
    }

    let mut validated = Vec::with_capacity(raw_paths.len());
    for raw in &raw_paths {
        let candidate = resolve_native_tool_path(raw, &base_dir, &ctx.homedir)?;
        let canonical = assert_read_path_allowed(&candidate, ctx).map_err(|e| e.to_string())?;
        validated.push(format_display_path(&canonical));
    }

    let summary = truncate_summary(&validated.join(", "));
    Ok(ApprovalDecisionRequest {
        title: None,
        command: format!("{} {}", parsed.tool_name, summary),
        reason: "requires_manual_review".to_owned(),
        category: Some("filesystem".to_owned()),
        detail: Some(format!("Read {summary}")),
        cwd: ctx.working_directory.clone(),
    })
}

fn validate_glob_or_search_pattern(raw: &str) -> Result<(), String> {
    if raw.is_empty() {
        return Ok(());
    }
    if raw.contains('\0') {
        return Err("Search pattern contains a NUL byte.".to_owned());
    }
    if raw.starts_with('/')
        || raw.starts_with('\\')
        || raw.starts_with('~')
        || has_windows_drive_prefix(raw)
    {
        return Err(format!(
            "Absolute or home-relative search pattern is blocked: {raw:?}"
        ));
    }
    let normalized = raw.replace('\\', "/");
    for seg in normalized.split('/') {
        if seg == ".." {
            return Err(format!(
                "Parent-traversal search pattern is blocked: {raw:?}"
            ));
        }
        if matches!(
            seg.to_ascii_lowercase().as_str(),
            ".ssh" | ".aws" | ".gnupg" | ".kube" | ".azure"
        ) {
            return Err(format!(
                "Protected credential search pattern is blocked: {raw:?}"
            ));
        }
    }
    let lower = normalized.to_ascii_lowercase();
    if lower.contains(".cowork/auth") || lower.contains(".cowork/mobile-pairing") {
        return Err(format!(
            "Protected Cowork credential search pattern is blocked: {raw:?}"
        ));
    }
    Ok(())
}

/// Rejects native recursive/directory search roots that can traverse into protected credential
/// directories or private Cowork state without Cowork's per-file `create_read_path_checker`.
fn assert_search_root_has_no_protected_descendant(
    canonical_root: &Path,
    ctx: &ToolExecutionContext,
) -> Result<(), String> {
    let is_ancestor_or_eq = |ancestor: &Path, descendant: &Path| -> bool {
        descendant == ancestor || descendant.starts_with(ancestor)
    };

    // Never allow native directory traversal rooted at Cowork home itself or an ancestor of it
    // (only `cowork_home_read_roots` such as `skills` / `plugins` may be searched).
    let cowork_home_canon = canonicalize_with_missing_tail(&ctx.cowork_home);
    let in_allowed_cowork_subroot =
        cowork_home_read_roots(&ctx.cowork_home)
            .into_iter()
            .any(|sub| {
                let sub_canon = canonicalize_with_missing_tail(&sub);
                canonical_root == sub_canon || canonical_root.starts_with(&sub_canon)
            });
    if !in_allowed_cowork_subroot
        && (is_ancestor_or_eq(canonical_root, &cowork_home_canon)
            || is_ancestor_or_eq(&cowork_home_canon, canonical_root))
    {
        return Err(format!(
            "Native search at '{}' is blocked because it can traverse protected Cowork state.",
            canonical_root.display()
        ));
    }

    // Never allow native directory traversal rooted directly at `<workspace>/.cowork` or
    // `<project>/.cowork` (parents of workspace/project MCP credential stores), even if
    // `.cowork/auth` has not been created yet.
    let mut cowork_meta_dirs = vec![ctx.working_directory.join(".cowork")];
    if let Some(project_root) = ctx
        .agent_config
        .as_ref()
        .and_then(|c| c.project_cowork_dir.parent())
    {
        cowork_meta_dirs.push(project_root.join(".cowork"));
    }
    for meta_dir in cowork_meta_dirs {
        let meta_canon = canonicalize_with_missing_tail(&meta_dir);
        if canonical_root == meta_canon {
            return Err(format!(
                "Native search at '{}' is blocked because it can traverse protected '.cowork/auth' credentials.",
                canonical_root.display()
            ));
        }
    }

    // Reject any search root that contains an existing protected credential directory so
    // unsandboxed recursive `Grep`/`Glob`/`LS` cannot traverse into `.cowork/auth`, `.ssh`, etc.
    for cred_root in protected_credential_roots(ctx) {
        let cred_lexical = normalize_lexical_path(&cred_root);
        let cred_canon = canonicalize_with_missing_tail(&cred_root);
        let exists = std::fs::symlink_metadata(&cred_lexical).is_ok()
            || std::fs::symlink_metadata(&cred_canon).is_ok();
        if exists
            && (is_ancestor_or_eq(canonical_root, &cred_canon)
                || is_ancestor_or_eq(canonical_root, &cred_lexical))
        {
            return Err(format!(
                "Native search at '{}' is blocked because it contains protected credential directory '{}'; narrow the search path to a non-credential subdirectory.",
                canonical_root.display(),
                cred_root.display()
            ));
        }
    }

    Ok(())
}

/// Most entries below one directory operand that [`assert_directory_tree_is_mutable`] inspects.
/// A larger tree is refused, since nothing shows that it holds no protected entry.
const MAX_MUTATED_TREE_ENTRIES: usize = 1_000_000;

/// Utilities that delete or relocate everything below a directory operand.
fn mutates_whole_directory_tree(cmd_basename: &str) -> bool {
    matches!(cmd_basename, "rm" | "mv")
}

/// Refuses `rm -r DIR` / `mv DIR elsewhere` when the tree below `canonical_dir` holds an entry
/// that direct writes refuse: a `.git` or `.cowork` entry at any depth, a credential store, the
/// Cowork home, or the read-only workflow inputs. Authorizing the operand alone is not enough,
/// because the utility then deletes or relocates those entries without naming them.
fn assert_directory_tree_is_mutable(
    canonical_dir: &Path,
    cmd: &str,
    ctx: &ToolExecutionContext,
) -> Result<(), String> {
    let blocked = |inner: &Path| -> String {
        format!(
            "'{cmd}' on directory '{}' is blocked in unsandboxed native shell execution because it holds protected path '{}'; name the unprotected entries inside it instead.",
            canonical_dir.display(),
            inner.display()
        )
    };

    // Protected locations known by path, whatever their names are.
    let mut fixed_roots = protected_credential_roots(ctx);
    fixed_roots.push(ctx.cowork_home.clone());
    fixed_roots.push(
        ctx.working_directory
            .join(".ModelScratchpad")
            .join("workflows")
            .join("inputs"),
    );
    for root in fixed_roots {
        for form in [
            normalize_lexical_path(&root),
            canonicalize_with_missing_tail(&root),
        ] {
            if form.starts_with(canonical_dir) && std::fs::symlink_metadata(&form).is_ok() {
                return Err(blocked(&form));
            }
        }
    }

    // `.git` / `.cowork` entries are protected wherever they sit, so every level is listed.
    // Links are not followed: the utility unlinks or moves a link itself, never its target.
    let cannot_inspect = |dir: &Path, err: std::io::Error| -> String {
        format!(
            "'{cmd}' on directory '{}' is blocked in unsandboxed native shell execution because '{}' cannot be inspected for protected entries: {err}",
            canonical_dir.display(),
            dir.display()
        )
    };
    let mut pending = vec![canonical_dir.to_path_buf()];
    let mut inspected = 0usize;
    while let Some(dir) = pending.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| cannot_inspect(&dir, e))?;
        for entry in entries {
            let entry = entry.map_err(|e| cannot_inspect(&dir, e))?;
            inspected += 1;
            if inspected > MAX_MUTATED_TREE_ENTRIES {
                return Err(format!(
                    "'{cmd}' on directory '{}' is blocked in unsandboxed native shell execution because it holds more than {MAX_MUTATED_TREE_ENTRIES} entries, too many to inspect for protected ones; name smaller directories inside it instead.",
                    canonical_dir.display()
                ));
            }
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if (name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".cowork"))
                && assert_write_path_allowed(&path, ctx).is_err()
            {
                return Err(blocked(&path));
            }
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push(path);
            }
        }
    }
    Ok(())
}

/// Applies [`assert_directory_tree_is_mutable`] to the shell word `text` when it names an
/// existing directory. Without a trailing slash a symlink operand is itself unlinked or renamed,
/// so the directory it points at is left alone and is not inspected.
fn assert_shell_operand_tree_is_mutable(
    text: &str,
    base_dir: &Path,
    cmd: &str,
    ctx: &ToolExecutionContext,
) -> Result<(), String> {
    let Some(resolved) = expand_shell_tilde_prefix(text, &ctx.homedir)
        .or_else(|| exact_lexical_path(text, base_dir).ok())
    else {
        return Ok(());
    };
    let names_a_link = !text.ends_with('/')
        && std::fs::symlink_metadata(&resolved).is_ok_and(|m| m.file_type().is_symlink());
    if names_a_link || !std::fs::metadata(&resolved).is_ok_and(|m| m.is_dir()) {
        return Ok(());
    }
    assert_directory_tree_is_mutable(&canonicalize_with_missing_tail(&resolved), cmd, ctx)
}

fn validate_read_dir_or_search(
    parsed: &ParsedNativeRequest<'_>,
    ctx: &ToolExecutionContext,
) -> Result<ApprovalDecisionRequest, String> {
    let base_dir = resolve_optional_input_cwd(parsed.input, ctx, false)?;
    let raw_paths = collect_scalar_and_array_paths(
        parsed.input,
        &[
            "path",
            "directory",
            "dir",
            "dir_path",
            "directory_path",
            "search_path",
            "SearchDirectory",
            "SearchPath",
            "file_path",
            "filePath",
            "target",
        ],
        &["paths", "files"],
        &parsed.extra_paths,
    )?;

    let mut validated = Vec::new();
    if raw_paths.is_empty() {
        let canonical = assert_read_path_allowed(&base_dir, ctx).map_err(|e| e.to_string())?;
        assert_search_root_has_no_protected_descendant(&canonical, ctx)?;
        validated.push(format_display_path(&canonical));
    } else {
        for raw in &raw_paths {
            let candidate = resolve_native_tool_path(raw, &base_dir, &ctx.homedir)?;
            let canonical = assert_read_path_allowed(&candidate, ctx).map_err(|e| e.to_string())?;
            assert_search_root_has_no_protected_descendant(&canonical, ctx)?;
            validated.push(format_display_path(&canonical));
        }
    }

    let mut pattern_preview: Option<String> = None;
    for key in ["pattern", "glob", "Pattern", "include", "file_pattern"] {
        match parsed.input.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(pat)) => {
                // `Grep.pattern` is a regex body (may start with `/`), whereas `Glob.pattern`,
                // `Grep.glob`, `include`, `file_pattern` are path globs.
                let is_grep_regex = matches!(
                    parsed.tool_name.to_ascii_lowercase().as_str(),
                    "grep" | "grep_search"
                ) && key.eq_ignore_ascii_case("pattern");
                if !is_grep_regex {
                    validate_glob_or_search_pattern(pat)?;
                }
                if pattern_preview.is_none() && !pat.trim().is_empty() {
                    pattern_preview = Some(pat.trim().to_owned());
                }
            }
            Some(_) => return Err(format!("Native search tool '{key}' must be a string.")),
        }
    }

    let path_summary = truncate_summary(&validated.join(", "));
    let cmd = match pattern_preview {
        Some(pat) => format!(
            "{} {} in {}",
            parsed.tool_name,
            truncate_summary(&pat),
            path_summary
        ),
        None => format!("{} {}", parsed.tool_name, path_summary),
    };
    Ok(ApprovalDecisionRequest {
        title: None,
        command: cmd,
        reason: "requires_manual_review".to_owned(),
        category: Some("filesystem".to_owned()),
        detail: Some(format!("Search {path_summary}")),
        cwd: ctx.working_directory.clone(),
    })
}

fn extract_patch_file_paths(patch_text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for raw_line in patch_text.lines() {
        // Strip only CRLF `\r` without trimming leading/trailing spaces that may belong to
        // an exact Unix filename (e.g. `*** Update File: config ` or `+++ b/config `).
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        for prefix in [
            "*** Update File:",
            "*** Add File:",
            "*** Delete File:",
            "*** Move to:",
        ] {
            if let Some(rest) = line.strip_prefix(prefix) {
                let p = rest.strip_prefix(' ').unwrap_or(rest);
                if !p.is_empty() {
                    paths.push(p.to_owned());
                }
            }
        }
        for prefix in ["+++ ", "--- "] {
            if let Some(rest) = line.strip_prefix(prefix) {
                let p = rest.split('\t').next().unwrap_or("");
                if !p.is_empty() && p != "/dev/null" {
                    let cleaned = p
                        .strip_prefix("a/")
                        .or_else(|| p.strip_prefix("b/"))
                        .unwrap_or(p);
                    if !cleaned.is_empty() {
                        paths.push(cleaned.to_owned());
                    }
                }
            }
        }
    }
    paths
}

fn validate_write_file(
    parsed: &ParsedNativeRequest<'_>,
    ctx: &ToolExecutionContext,
) -> Result<ApprovalDecisionRequest, String> {
    let base_dir = resolve_optional_input_cwd(parsed.input, ctx, true)?;
    let mut raw_paths = collect_scalar_and_array_paths(
        parsed.input,
        &[
            "file_path",
            "filePath",
            "notebook_path",
            "notebookPath",
            "path",
            "TargetFile",
            "AbsolutePath",
            "dest",
            "destination",
            "new_path",
            "old_path",
            "source",
            "target",
            "file",
            "filename",
        ],
        &["paths", "files"],
        &parsed.extra_paths,
    )?;

    if let Some(edits) = parsed.input.get("edits")
        && !edits.is_null()
    {
        let arr = edits
            .as_array()
            .ok_or_else(|| "Native edit tool 'edits' must be an array.".to_owned())?;
        for entry in arr {
            if let Some(obj) = entry.as_object() {
                for key in ["file_path", "filePath", "path"] {
                    match obj.get(key) {
                        None | Some(Value::Null) => {}
                        Some(Value::String(s)) if !s.is_empty() => {
                            raw_paths.push(s.clone());
                        }
                        Some(_) => {
                            return Err(format!("Invalid native edit entry path '{key}'."));
                        }
                    }
                }
            }
        }
    }

    if let Some(changes) = parsed.input.get("fileChanges")
        && !changes.is_null()
    {
        let map = changes
            .as_object()
            .ok_or_else(|| "Native edit tool 'fileChanges' must be an object.".to_owned())?;
        for key in map.keys() {
            if key.is_empty() {
                return Err("Native edit tool 'fileChanges' contains empty path.".to_owned());
            }
            raw_paths.push(key.clone());
        }
    }

    for key in ["patch", "diff"] {
        if let Some(Value::String(patch_text)) = parsed.input.get(key) {
            raw_paths.extend(extract_patch_file_paths(patch_text));
        }
    }

    if raw_paths.is_empty() {
        return Err(format!(
            "Native write tool '{}' requires an explicit target file path.",
            parsed.tool_name
        ));
    }

    let mut validated = Vec::with_capacity(raw_paths.len());
    for raw in &raw_paths {
        let candidate = resolve_native_tool_path(raw, &base_dir, &ctx.homedir)?;
        let canonical = assert_write_path_allowed(&candidate, ctx).map_err(|e| e.to_string())?;
        validated.push(format_display_path(&canonical));
    }

    let summary = truncate_summary(&validated.join(", "));
    Ok(ApprovalDecisionRequest {
        title: None,
        command: format!("{} {}", parsed.tool_name, summary),
        reason: "requires_manual_review".to_owned(),
        category: Some("filesystem".to_owned()),
        detail: Some(format!("Modify file {summary}")),
        cwd: ctx.working_directory.clone(),
    })
}

fn extract_command_value(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    } else if let Some(arr) = v.as_array() {
        let parts: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
        if parts.len() != arr.len() || parts.is_empty() {
            return None;
        }
        let joined = parts.join(" ");
        let trimmed = joined.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    } else {
        None
    }
}

fn validate_shell_hard_floors(
    ctx: &ToolExecutionContext,
    read_only: bool,
    scoped: bool,
    network_allowed: bool,
) -> Result<(), String> {
    if read_only || scoped || !network_allowed {
        return Err(
            "Native shell execution cannot preserve this turn's sandbox hard floors.".into(),
        );
    }
    if ctx.sandbox_config.require_backend
        && !matches!(ctx.sandbox_policy, SandboxPolicy::DangerFullAccess { .. })
    {
        return Err(
            "Native shell execution is blocked because an enforcing OS sandbox backend is required."
                .into(),
        );
    }
    if ctx.yolo && !matches!(ctx.sandbox_policy, SandboxPolicy::DangerFullAccess { .. }) {
        return Err(
            "Native shell execution cannot auto-approve outside danger-full-access sandbox policy."
                .into(),
        );
    }
    Ok(())
}

fn validate_shell_command(
    parsed: &ParsedNativeRequest<'_>,
    ctx: &ToolExecutionContext,
    read_only: bool,
    scoped: bool,
    network_allowed: bool,
) -> Result<ApprovalDecisionRequest, String> {
    validate_shell_hard_floors(ctx, read_only, scoped, network_allowed)?;

    let base_dir = resolve_optional_input_cwd(parsed.input, ctx, true)?;
    for extra in &parsed.extra_paths {
        let candidate = resolve_native_tool_path(extra, &base_dir, &ctx.homedir)?;
        assert_write_path_allowed(&candidate, ctx).map_err(|e| e.to_string())?;
    }

    let command = ["command", "cmd", "CommandLine", "script"]
        .iter()
        .find_map(|key| extract_command_value(parsed.input.get(*key)))
        .or_else(|| parsed.top_level_command.clone())
        .ok_or_else(|| {
            format!(
                "Native shell tool '{}' requires a non-empty command string.",
                parsed.tool_name
            )
        })?;

    let _ = validate_native_shell_command_text(&command, &base_dir, ctx, 0)?;

    let pre_exec = classify_command_detailed(&command, None, None);
    let matches_explicit_review = matches_ts_approval_patterns(&command, host_platform());
    let reason = if pre_exec.risk_level == CommandRiskLevel::Dangerous {
        "matches_dangerous_pattern"
    } else if matches_explicit_review {
        "requires_manual_review"
    } else {
        "sandbox_denied"
    };
    let detail = match pre_exec.matched_pattern {
        Some(pat) => format!(
            "Matched dangerous pattern '{pat}'. Native provider shell command executes outside Cowork's OS sandbox."
        ),
        None => "Native provider shell command executes outside Cowork's OS sandbox.".to_owned(),
    };

    Ok(ApprovalDecisionRequest {
        title: None,
        command,
        reason: reason.to_owned(),
        category: None,
        detail: Some(detail),
        cwd: base_dir,
    })
}

fn validate_shell_control(
    parsed: &ParsedNativeRequest<'_>,
    ctx: &ToolExecutionContext,
    read_only: bool,
    scoped: bool,
    network_allowed: bool,
) -> Result<ApprovalDecisionRequest, String> {
    validate_shell_hard_floors(ctx, read_only, scoped, network_allowed)?;
    let base_dir = resolve_optional_input_cwd(parsed.input, ctx, true)?;

    // `send_command_input` can feed arbitrary shell commands to a running terminal.
    let mut first_input_preview: Option<String> = None;
    for key in [
        "input",
        "Input",
        "text",
        "Text",
        "command",
        "Command",
        "CommandLine",
        "data",
        "stdin",
    ] {
        match parsed.input.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(raw)) => {
                if !raw.trim().is_empty() {
                    let _ = validate_native_shell_command_text(raw, &base_dir, ctx, 0)?;
                    if first_input_preview.is_none() {
                        first_input_preview = Some(truncate_summary(raw));
                    }
                }
            }
            Some(_) => {
                return Err(format!(
                    "Native shell control '{}' field '{key}' must be a string.",
                    parsed.tool_name
                ));
            }
        }
    }
    if let Some(raw) = parsed.top_level_command.as_deref()
        && !raw.trim().is_empty()
    {
        let _ = validate_native_shell_command_text(raw, &base_dir, ctx, 0)?;
        if first_input_preview.is_none() {
            first_input_preview = Some(truncate_summary(raw));
        }
    }

    let id = ["bash_id", "shell_id", "task_id", "command_id", "CommandId"]
        .iter()
        .find_map(|k| parsed.input.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let base_cmd = match id {
        Some(id) => format!("{} {}", parsed.tool_name, id),
        None => parsed.tool_name.clone(),
    };
    let (cmd, detail) = match first_input_preview {
        Some(preview) => (
            format!("{base_cmd}: {preview}"),
            format!(
                "Native shell control '{}' executes outside Cowork's OS sandbox. Input: {preview}",
                parsed.tool_name
            ),
        ),
        None => (
            base_cmd,
            format!(
                "Native shell control '{}' executes outside Cowork's OS sandbox.",
                parsed.tool_name
            ),
        ),
    };
    Ok(ApprovalDecisionRequest {
        title: None,
        command: cmd,
        reason: "requires_manual_review".to_owned(),
        category: None,
        detail: Some(detail),
        cwd: base_dir,
    })
}

fn validate_web_fetch(
    parsed: &ParsedNativeRequest<'_>,
    _ctx: &ToolExecutionContext,
    network_allowed: bool,
) -> Result<ApprovalDecisionRequest, String> {
    if !network_allowed {
        return Err("Native WebFetch is blocked because network access is disabled.".into());
    }
    // Provider-native WebFetch executes inside the out-of-sandbox child process and resolves DNS
    // independently, allowing DNS-rebinding SSRF even after pre-flight validation. Always disable
    // native WebFetch so URL reads route through Cowork's DNS-pinned bridged `webFetch` tool.
    Err(format!(
        "Native tool '{}' is disabled because provider-native HTTP clients cannot enforce Cowork's DNS-pinned SSRF protection; use Cowork's bridged webFetch tool instead.",
        parsed.tool_name
    ))
}

fn validate_web_search(
    parsed: &ParsedNativeRequest<'_>,
    ctx: &ToolExecutionContext,
    network_allowed: bool,
) -> Result<ApprovalDecisionRequest, String> {
    if !network_allowed {
        return Err("Native WebSearch is blocked because network access is disabled.".into());
    }
    let query = ["query", "Query", "q"]
        .iter()
        .find_map(|k| parsed.input.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let cmd = if query.is_empty() {
        parsed.tool_name.clone()
    } else {
        format!("{} {}", parsed.tool_name, truncate_summary(query))
    };
    Ok(ApprovalDecisionRequest {
        title: None,
        command: cmd,
        reason: "requires_manual_review".to_owned(),
        category: Some("network".to_owned()),
        detail: Some("Allow native web search".to_owned()),
        cwd: ctx.working_directory.clone(),
    })
}

fn extract_mcp_server_name<'a>(
    parsed: &'a ParsedNativeRequest<'a>,
) -> Result<Option<&'a str>, String> {
    if let Some(rest) = strip_ascii_prefix(&parsed.tool_name, "mcp__") {
        return Ok(rest.split("__").next().filter(|s| !s.is_empty()));
    }
    if let Some(rest) = strip_ascii_prefix(&parsed.tool_name, "mcp_") {
        // Single-underscore `mcp_<server>_<tool>` cannot disambiguate servers whose names contain
        // `_` (e.g. `mcp_foo_bar_delete` could belong to `foo` or `foo_bar`). Only treat it as
        // unambiguous when `rest` splits on a single `_` into non-empty server and tool segments;
        // otherwise return `None` so `allowed_mcp_servers` fails closed instead of matching a
        // prefix or falling through to model-controlled `input.server`.
        return Ok(rest
            .split_once('_')
            .filter(|(server, tool)| !server.is_empty() && !tool.is_empty() && !tool.contains('_'))
            .map(|(server, _)| server));
    }
    for key in ["server", "serverName", "server_name"] {
        match parsed.input.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Ok(Some(trimmed));
                }
            }
            Some(_) => {
                return Err(format!(
                    "Native MCP tool '{}' has non-string '{key}' parameter.",
                    parsed.tool_name
                ));
            }
        }
    }
    Ok(None)
}

fn validate_mcp_call(
    parsed: &ParsedNativeRequest<'_>,
    ctx: &ToolExecutionContext,
    read_only: bool,
    scoped: bool,
    network_allowed: bool,
) -> Result<ApprovalDecisionRequest, String> {
    if ctx.agent_config.as_ref().is_some_and(|c| !c.enable_mcp) {
        return Err(
            "Native MCP tool call is blocked because MCP is disabled for this turn.".into(),
        );
    }
    if read_only || scoped || !network_allowed {
        return Err("Native MCP tool call cannot preserve this turn's sandbox hard floors.".into());
    }
    let server_opt = extract_mcp_server_name(parsed)?;
    if let Some(allowed_servers) = &ctx.allowed_mcp_servers {
        let server = server_opt.ok_or_else(|| {
            format!(
                "Native MCP tool '{}' does not unambiguously identify an MCP server.",
                parsed.tool_name
            )
        })?;
        let permitted = allowed_servers
            .iter()
            .any(|s| s.eq_ignore_ascii_case(server));
        if !permitted {
            return Err(format!(
                "Native MCP server '{server}' is not permitted by allowed_mcp_servers."
            ));
        }
    }
    Ok(ApprovalDecisionRequest {
        title: None,
        command: parsed.tool_name.clone(),
        reason: "requires_manual_review".to_owned(),
        category: Some("network".to_owned()),
        detail: Some(format!("Invoke native MCP tool '{}'", parsed.tool_name)),
        cwd: ctx.working_directory.clone(),
    })
}

fn validate_subagent(
    parsed: &ParsedNativeRequest<'_>,
    ctx: &ToolExecutionContext,
    read_only: bool,
    scoped: bool,
    network_allowed: bool,
) -> Result<ApprovalDecisionRequest, String> {
    if read_only || scoped || !network_allowed {
        return Err(
            "Native subagent spawn cannot preserve this turn's sandbox hard floors.".into(),
        );
    }
    let desc = ["description", "prompt", "task"]
        .iter()
        .find_map(|k| parsed.input.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cmd = match desc {
        Some(d) => format!("{}: {}", parsed.tool_name, truncate_summary(d)),
        None => parsed.tool_name.clone(),
    };
    Ok(ApprovalDecisionRequest {
        title: None,
        command: cmd,
        reason: "requires_manual_review".to_owned(),
        category: None,
        detail: Some("Spawn native provider subagent".to_owned()),
        cwd: ctx.working_directory.clone(),
    })
}

fn validate_skill(
    parsed: &ParsedNativeRequest<'_>,
    ctx: &ToolExecutionContext,
) -> Result<ApprovalDecisionRequest, String> {
    let skill_name = ["skill", "name"]
        .iter()
        .find_map(|k| parsed.input.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(allowed) = &ctx.allowed_skill_names {
        let Some(name) = skill_name else {
            return Err("Native Skill tool call missing skill name.".to_owned());
        };
        if !allowed.iter().any(|s| s.eq_ignore_ascii_case(name)) {
            return Err(format!(
                "Native skill '{name}' is not permitted by allowed_skill_names."
            ));
        }
    }
    let cmd = match skill_name {
        Some(name) => format!("{} {}", parsed.tool_name, name),
        None => parsed.tool_name.clone(),
    };
    Ok(ApprovalDecisionRequest {
        title: None,
        command: cmd,
        reason: "requires_manual_review".to_owned(),
        category: None,
        detail: Some("Load native skill".to_owned()),
        cwd: ctx.working_directory.clone(),
    })
}

fn validate_ask_user(
    parsed: &ParsedNativeRequest<'_>,
    ctx: &ToolExecutionContext,
) -> Result<ApprovalDecisionRequest, String> {
    if !ctx.can_ask_user {
        return Err("AskUserQuestion is not allowed in this turn context.".to_owned());
    }
    Ok(ApprovalDecisionRequest {
        title: None,
        command: parsed.tool_name.clone(),
        reason: "requires_manual_review".to_owned(),
        category: None,
        detail: Some("Ask the user a clarifying question".to_owned()),
        cwd: ctx.working_directory.clone(),
    })
}

// ---------------------------------------------------------------------------
// Native shell command inspection (path confinement & credential-root defense)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum ShellToken {
    Operator(String),
    Word {
        text: String,
        quoted: bool,
        has_unquoted_glob: bool,
        has_unquoted_brace: bool,
        has_unquoted_dollar: bool,
        has_unquoted_backtick: bool,
        /// The word begins with an unquoted `~` that is the whole word or is followed by an
        /// unquoted `/`, i.e. a tilde-prefix the shell expands to `$HOME`.
        tilde_expandable: bool,
        /// One of several words a single brace expression expanded to.
        from_brace_expansion: bool,
    },
}

/// What the shell does with an unquoted `{...}` group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellBraceMode {
    /// Bash, zsh and ksh: `{a,b}` lists expand; a group without a comma stays literal.
    Lists,
    /// zsh `BRACE_CCL`: lists expand, and any other non-empty group expands to its characters
    /// (`{ab}` is `a b`, `{a-c}` is `a b c`).
    CharacterClasses,
    /// POSIX `sh` (dash), Bash `set +B` and zsh `IGNORE_BRACES`: braces are ordinary characters.
    Literal,
}

/// One way a shell that may run the command can read it. The runtime inherits the user's
/// `$SHELL` (normally zsh on macOS, possibly dash as `sh`) and whatever options the user's rc
/// files turn on, so the validator cannot know which reading applies; a command is approved only
/// if every reading in [`SHELL_DIALECTS`] is authorized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShellDialect {
    braces: ShellBraceMode,
    /// zsh `RC_QUOTES`: `''` inside a single-quoted string is a literal `'`.
    rc_quotes: bool,
    /// zsh `EXTENDED_GLOB`: unquoted `^`, `#` and a non-leading `~` are pattern operators.
    zsh_extended_glob: bool,
}

const fn shell_dialect(
    braces: ShellBraceMode,
    rc_quotes: bool,
    zsh_extended_glob: bool,
) -> ShellDialect {
    ShellDialect {
        braces,
        rc_quotes,
        zsh_extended_glob,
    }
}

/// Bash first (its refusal messages are the most familiar), then dash, then every combination of
/// the zsh options that change how a word is read.
const SHELL_DIALECTS: [ShellDialect; 12] = [
    shell_dialect(ShellBraceMode::Lists, false, false),
    shell_dialect(ShellBraceMode::Literal, false, false),
    shell_dialect(ShellBraceMode::CharacterClasses, false, false),
    shell_dialect(ShellBraceMode::Lists, true, false),
    shell_dialect(ShellBraceMode::Literal, true, false),
    shell_dialect(ShellBraceMode::CharacterClasses, true, false),
    shell_dialect(ShellBraceMode::Lists, false, true),
    shell_dialect(ShellBraceMode::Literal, false, true),
    shell_dialect(ShellBraceMode::CharacterClasses, false, true),
    shell_dialect(ShellBraceMode::Lists, true, true),
    shell_dialect(ShellBraceMode::Literal, true, true),
    shell_dialect(ShellBraceMode::CharacterClasses, true, true),
];

/// A pattern covering every name zsh `EXTENDED_GLOB` can match with one path segment: `X^Y`
/// (`X` then anything but `Y`) becomes `X*`, and `X#` / `X##` (zero or more / one or more of the
/// character or bracket class `X`) becomes `*`.
fn zsh_extended_glob_segment(segment: &[ShellWordChar]) -> Vec<ShellWordChar> {
    let segment = match segment.iter().position(|c| *c == ('^', false)) {
        Some(pos) => &segment[..pos],
        None => segment,
    };
    let mut out: Vec<ShellWordChar> = Vec::with_capacity(segment.len() + 1);
    for &c in segment {
        if c != ('#', false) {
            out.push(c);
            continue;
        }
        match out.last().copied() {
            Some((']', false)) => {
                if let Some(open) = out.iter().rposition(|c| *c == ('[', false)) {
                    out.truncate(open);
                } else {
                    out.pop();
                }
            }
            Some(_) => {
                out.pop();
            }
            None => {}
        }
        if out.last() != Some(&('*', false)) {
            out.push(('*', false));
        }
    }
    out
}

/// zsh `EXTENDED_GLOB` reading of a word: everything from the first unquoted non-leading `~`
/// on may be an exclusion (it can only remove matches, so it is dropped; zsh leaves a word whose
/// only operator is `~` literal, which this over-approximates), and each path segment with
/// an unquoted `^` (negation) or `#` (repetition) becomes a pattern covering every name it can
/// match. Returns whether the word changed (and so became a pattern).
fn zsh_extended_glob_reading(chars: &[ShellWordChar]) -> (Vec<ShellWordChar>, bool) {
    let mut changed = false;
    let cut = chars
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, c)| **c == ('~', false))
        .map_or(chars.len(), |(idx, _)| idx);
    if cut < chars.len() {
        changed = true;
    }
    let mut out: Vec<ShellWordChar> = Vec::with_capacity(cut);
    for (idx, segment) in chars[..cut].split(|(c, _)| *c == '/').enumerate() {
        if idx > 0 {
            out.push(('/', true));
        }
        if segment
            .iter()
            .any(|c| *c == ('^', false) || *c == ('#', false))
        {
            let mut pattern = zsh_extended_glob_segment(segment);
            if segment.contains(&('^', false)) {
                pattern.push(('*', false));
            }
            out.extend(pattern);
            changed = true;
        } else {
            out.extend_from_slice(segment);
        }
    }
    (out, changed)
}

/// zsh `EQUALS` (on by default) replaces a word that starts with an unquoted `=` by the path of
/// the command it names, and zsh `MAGIC_EQUAL_SUBST` (like Bash for assignment-shaped words)
/// expands an unquoted `~` or `=` that follows an `=`, or a `~` that follows a `:` after an `=`.
/// None of these can be resolved statically.
fn check_shell_word_equals_and_tilde(chars: &[ShellWordChar], text: &str) -> Result<(), String> {
    if chars.len() > 1 && chars[0] == ('=', false) {
        return Err(format!(
            "Word '{text}' is blocked in unsandboxed native shell execution because zsh replaces a leading '=' with the path of a command."
        ));
    }
    let mut saw_unquoted_equals = false;
    for pair in chars.windows(2) {
        let (prev, next) = (pair[0], pair[1]);
        if prev == ('=', false) {
            saw_unquoted_equals = true;
        }
        let expands = (prev == ('=', false) && (next == ('~', false) || next == ('=', false)))
            || (saw_unquoted_equals && prev == (':', false) && next == ('~', false));
        if expands {
            return Err(format!(
                "Word '{text}' is blocked in unsandboxed native shell execution because shells may expand a '~' or '=' that follows '=' in it."
            ));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn push_shell_word_token(
    tokens: &mut Vec<ShellToken>,
    word: String,
    literal: &[bool],
    quoted: bool,
    has_unquoted_glob: bool,
    has_unquoted_brace: bool,
    has_unquoted_dollar: bool,
    has_unquoted_backtick: bool,
    tilde_expandable: bool,
    dialect: ShellDialect,
) -> Result<(), String> {
    let chars: Vec<char> = word.chars().collect();
    if chars.len() != literal.len() {
        return Err(
            "Native shell word expansion could not determine which characters are quoted."
                .to_owned(),
        );
    }
    let marked: Vec<ShellWordChar> = chars.into_iter().zip(literal.iter().copied()).collect();

    let mut variants = Vec::new();
    if has_unquoted_brace
        && word.contains('{')
        && word.contains('}')
        && dialect.braces != ShellBraceMode::Literal
    {
        expand_shell_braces_inner(&marked, dialect.braces, &mut variants)?;
    } else {
        variants.push(marked.clone());
    }
    let expanded = variants.len() > 1 || variants.first() != Some(&marked);

    for variant in variants {
        let (variant, became_pattern) = if dialect.zsh_extended_glob {
            zsh_extended_glob_reading(&variant)
        } else {
            (variant, false)
        };
        let text: String = variant.iter().map(|&(c, _)| c).collect();
        check_shell_word_equals_and_tilde(&variant, &text)?;
        if !expanded && !became_pattern {
            tokens.push(ShellToken::Word {
                text,
                quoted,
                has_unquoted_glob,
                has_unquoted_brace,
                has_unquoted_dollar,
                has_unquoted_backtick,
                tilde_expandable,
                from_brace_expansion: false,
            });
            continue;
        }
        if text.is_empty() && !quoted {
            continue;
        }
        tokens.push(ShellToken::Word {
            has_unquoted_glob: has_unquoted_glob || became_pattern || segment_has_glob_meta(&text),
            text,
            quoted,
            has_unquoted_brace: has_unquoted_brace && !expanded,
            has_unquoted_dollar,
            has_unquoted_backtick,
            // Brace expansion precedes tilde expansion, so variants keep the original
            // word's unquoted leading `~/` (a word that starts with `{` has none).
            tilde_expandable,
            from_brace_expansion: expanded,
        });
    }
    Ok(())
}

/// zsh reads an unquoted `<digits-digits>` (`<1-9>`, `<->`) as a numeric glob, not a
/// redirection, so `cat x<1-3>y` opens `x2y` in zsh but redirects in Bash.
fn starts_zsh_numeric_glob(rest: &[char]) -> bool {
    let mut i = 0;
    while i < rest.len() && rest[i].is_ascii_digit() {
        i += 1;
    }
    if rest.get(i) != Some(&'-') {
        return false;
    }
    i += 1;
    while i < rest.len() && rest[i].is_ascii_digit() {
        i += 1;
    }
    rest.get(i) == Some(&'>')
}

/// POSIX shells separate words only on blanks (space and tab) and newline; other Unicode
/// whitespace (vertical tab, form feed, NBSP, ...) is an ordinary word character to the shell.
fn is_shell_blank(ch: char) -> bool {
    matches!(ch, ' ' | '\t')
}

fn unsupported_shell_whitespace(ch: char) -> String {
    format!(
        "Unquoted whitespace character U+{:04X} is blocked in unsandboxed native shell execution because shells do not treat it as a word separator.",
        ch as u32
    )
}

/// zsh reads `>!` / `>>!` (and `&>!`, `>&!`) as a clobbering redirection to the next word, while
/// Bash and dash redirect to a file named `!` and pass the next word to the command.
fn check_zsh_clobber_redirect(op: &str, next: Option<&char>) -> Result<(), String> {
    if op.ends_with(['>', '&']) && next == Some(&'!') {
        return Err(format!(
            "Redirection '{op}!' is blocked in unsandboxed native shell execution because zsh reads it as a clobbering redirection to the next word."
        ));
    }
    Ok(())
}

fn tokenize_shell_command(command: &str, dialect: ShellDialect) -> Result<Vec<ShellToken>, String> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = command.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '<' && starts_zsh_numeric_glob(&chars[i + 1..]) {
            return Err(
                "zsh numeric glob '<N-M>' syntax is blocked in unsandboxed native shell execution because Bash reads it as redirections."
                    .to_owned(),
            );
        }
        // POSIX shell line-continuation removal (`\<LF>`) outside single quotes.
        if ch == '\\' && i + 1 < chars.len() && chars[i + 1] == '\n' {
            i += 2;
            continue;
        }
        if is_shell_blank(ch) || ch == '\n' {
            if ch == '\n' {
                tokens.push(ShellToken::Operator("\n".to_owned()));
            }
            i += 1;
            continue;
        }
        if ch.is_whitespace() {
            return Err(unsupported_shell_whitespace(ch));
        }
        // POSIX shell comment: an unquoted `#` at the start of a word ignores through `<LF>`.
        if ch == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }

        // FD-prefixed redirections at word start (`0<`, `1>`, `2>>`, `2>&`, `1>|`, `0<&`, etc.).
        if ch.is_ascii_digit()
            && (i == 0
                || chars[i - 1].is_whitespace()
                || matches!(chars[i - 1], ';' | '|' | '&' | '(' | ')' | '`'))
        {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j < chars.len() && chars[j] == '<' && starts_zsh_numeric_glob(&chars[j + 1..]) {
                return Err(
                    "zsh numeric glob '<N-M>' syntax is blocked in unsandboxed native shell execution because Bash reads it as redirections."
                        .to_owned(),
                );
            }
            if j < chars.len() && matches!(chars[j], '>' | '<') {
                let mut op: String = chars[i..=j].iter().collect();
                let redir = chars[j];
                i = j + 1;
                if i < chars.len() {
                    let next = chars[i];
                    if (redir == '>' && matches!(next, '>' | '|' | '&'))
                        || (redir == '<' && matches!(next, '>' | '<' | '&'))
                    {
                        op.push(next);
                        i += 1;
                        if op.ends_with("<<") && i < chars.len() && chars[i] == '<' {
                            op.push('<');
                            i += 1;
                        }
                    }
                }
                if redir == '>' {
                    check_zsh_clobber_redirect(&op, chars.get(i))?;
                }
                tokens.push(ShellToken::Operator(op));
                continue;
            }
        }

        // Multi-char operators: `&&`, `||`, `|&`, `>>`, `>|`, `>&`, `<>`, `<<`, `<<<`, `<&`, `<(`, `>(`, `&>`, `&>>`.
        if matches!(ch, '|' | '&' | '>' | '<' | ';' | '(' | ')' | '`') {
            let mut op = String::new();
            op.push(ch);
            i += 1;
            if i < chars.len() {
                let next = chars[i];
                if (ch == '|' && matches!(next, '|' | '&'))
                    || (ch == '&' && matches!(next, '&' | '>'))
                    || (ch == '>' && matches!(next, '>' | '|' | '(' | '&'))
                    || (ch == '<' && matches!(next, '>' | '<' | '(' | '&'))
                {
                    op.push(next);
                    i += 1;
                    if (op == "<<" && i < chars.len() && chars[i] == '<')
                        || (op == "&>" && i < chars.len() && chars[i] == '>')
                    {
                        op.push(chars[i]);
                        i += 1;
                    }
                }
            }
            if op.contains('>') {
                check_zsh_clobber_redirect(&op, chars.get(i))?;
            }
            tokens.push(ShellToken::Operator(op));
            continue;
        }

        let mut word = String::new();
        // Parallel to `word`'s characters: whether each one was quoted or backslash-escaped.
        let mut literal: Vec<bool> = Vec::new();
        let mut quoted = false;
        let mut has_unquoted_glob = false;
        let mut has_unquoted_brace = false;
        let mut has_unquoted_dollar = false;
        let mut has_unquoted_backtick = false;
        let word_start = i;
        let mut leading_tilde_unquoted = false;
        let mut tilde_slash_unquoted = false;
        while i < chars.len() {
            let c = chars[i];
            if c == '\'' {
                quoted = true;
                i += 1;
                let mut closed = false;
                while i < chars.len() {
                    if chars[i] == '\'' {
                        if dialect.rc_quotes && chars.get(i + 1) == Some(&'\'') {
                            word.push('\'');
                            literal.push(true);
                            i += 2;
                            continue;
                        }
                        i += 1;
                        closed = true;
                        break;
                    }
                    word.push(chars[i]);
                    literal.push(true);
                    i += 1;
                }
                if !closed {
                    return Err("Unclosed single quote in native shell command.".to_owned());
                }
            } else if c == '"' {
                quoted = true;
                i += 1;
                let mut closed = false;
                while i < chars.len() {
                    if chars[i] == '"' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    if chars[i] == '\\' {
                        if i + 1 >= chars.len() {
                            return Err("Unclosed double quote in native shell command.".to_owned());
                        }
                        let next = chars[i + 1];
                        if next == '\n' {
                            // POSIX double-quoted line continuation removes `\<LF>`.
                            i += 2;
                            continue;
                        }
                        if matches!(next, '$' | '`' | '"' | '\\') {
                            word.push(next);
                            literal.push(true);
                        } else {
                            // In POSIX shells, `\` inside `"..."` stays literal before other chars.
                            word.push('\\');
                            word.push(next);
                            literal.extend([true, true]);
                        }
                        i += 2;
                        continue;
                    }
                    if chars[i] == '$' {
                        has_unquoted_dollar = true;
                    } else if chars[i] == '`' {
                        has_unquoted_backtick = true;
                    }
                    word.push(chars[i]);
                    literal.push(true);
                    i += 1;
                }
                if !closed {
                    return Err("Unclosed double quote in native shell command.".to_owned());
                }
            } else if c == '\\' {
                if i + 1 >= chars.len() {
                    return Err("Trailing unescaped backslash in native shell command.".to_owned());
                }
                let next = chars[i + 1];
                if next == '\n' {
                    // POSIX unquoted line continuation removes `\<LF>` and keeps assembling word.
                    i += 2;
                    continue;
                }
                word.push(next);
                literal.push(true);
                i += 2;
            } else if is_shell_blank(c)
                || c == '\n'
                || matches!(c, '|' | '&' | '>' | '<' | ';' | '(' | ')' | '`')
            {
                break;
            } else if c.is_whitespace() {
                return Err(unsupported_shell_whitespace(c));
            } else {
                if c == '~' && i == word_start {
                    leading_tilde_unquoted = true;
                } else if c == '/' && i == word_start + 1 && leading_tilde_unquoted {
                    tilde_slash_unquoted = true;
                }
                if matches!(c, '*' | '?' | '[') {
                    has_unquoted_glob = true;
                }
                if matches!(c, '{' | '}') {
                    has_unquoted_brace = true;
                }
                if c == '$' {
                    has_unquoted_dollar = true;
                }
                word.push(c);
                literal.push(false);
                i += 1;
            }
        }
        if !word.is_empty() || quoted {
            let tilde_expandable = leading_tilde_unquoted && (word == "~" || tilde_slash_unquoted);
            push_shell_word_token(
                &mut tokens,
                word,
                &literal,
                quoted,
                has_unquoted_glob,
                has_unquoted_brace,
                has_unquoted_dollar,
                has_unquoted_backtick,
                tilde_expandable,
                dialect,
            )?;
        }
    }
    Ok(tokens)
}

fn command_mentions_protected_credential_path(
    command: &str,
    ctx: &ToolExecutionContext,
) -> Option<String> {
    let normalized = command.replace('\\', "/").to_ascii_lowercase();

    for marker in [
        "/.ssh",
        "~/.ssh",
        "$home/.ssh",
        "${home}/.ssh",
        ".ssh/",
        "'.ssh'",
        "\".ssh\"",
        "/.aws",
        "~/.aws",
        "$home/.aws",
        "${home}/.aws",
        ".aws/",
        "'.aws'",
        "\".aws\"",
        "/.gnupg",
        "~/.gnupg",
        "$home/.gnupg",
        "${home}/.gnupg",
        ".gnupg/",
        "'.gnupg'",
        "\".gnupg\"",
        "/.kube",
        "~/.kube",
        "$home/.kube",
        "${home}/.kube",
        ".kube/",
        "'.kube'",
        "\".kube\"",
        "/.azure",
        "~/.azure",
        "$home/.azure",
        "${home}/.azure",
        ".azure/",
        "'.azure'",
        "\".azure\"",
        ".cowork/auth",
        ".cowork/mobile-pairing",
        ".cowork/config",
        ".cowork/sessions",
        ".cowork/backups",
        ".cowork/logs",
        "/etc/shadow",
    ] {
        if normalized.contains(marker) {
            return Some(format!(
                "Native shell command references protected credential/state path '{marker}'."
            ));
        }
    }

    for root in protected_credential_roots(ctx) {
        for form in [
            normalize_lexical_path(&root),
            canonicalize_with_missing_tail(&root),
        ] {
            let needle = form
                .to_string_lossy()
                .replace('\\', "/")
                .to_ascii_lowercase();
            if needle.len() > 2 && normalized.contains(&needle) {
                return Some(format!(
                    "Native shell command references protected credential root '{}'.",
                    form.display()
                ));
            }
        }
    }

    // Check non-skill subdirectories of Cowork home by full path.
    let allowed_cowork_subroots: Vec<String> = cowork_home_read_roots(&ctx.cowork_home)
        .into_iter()
        .flat_map(|r| {
            [
                normalize_lexical_path(&r),
                canonicalize_with_missing_tail(&r),
            ]
        })
        .map(|p| p.to_string_lossy().replace('\\', "/").to_ascii_lowercase())
        .collect();
    for ch in [
        normalize_lexical_path(&ctx.cowork_home),
        canonicalize_with_missing_tail(&ctx.cowork_home),
    ] {
        let needle = ch.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
        if needle.len() > 2
            && let Some(idx) = normalized.find(&needle)
        {
            let tail = &normalized[idx..];
            let allowed = allowed_cowork_subroots
                .iter()
                .any(|sub| tail.starts_with(sub));
            if !allowed {
                return Some(format!(
                    "Native shell command references protected Cowork home '{}'.",
                    ch.display()
                ));
            }
        }
    }

    None
}

/// Expands the shell tilde-prefix `~` / `~/...` against `homedir`. Callers must only pass words
/// whose leading `~/` is unquoted (see `ShellToken::Word::tilde_expandable`).
///
/// The joined spelling keeps `.` and `..` intact: the shell opens `~/ws/link/../x` by resolving
/// `link` before `..`, so canonical validation must see the same unnormalized components rather
/// than a lexically collapsed `~/ws/x`.
fn expand_shell_tilde_prefix(raw: &str, homedir: &Path) -> Option<PathBuf> {
    if raw == "~" {
        return Some(homedir.to_path_buf());
    }
    raw.strip_prefix("~/").map(|rest| homedir.join(rest))
}

/// `$HOME`, `$PWD` and similar spellings reach path validation only as literal text: unquoted
/// and double-quoted `$` expansions are rejected before this point, so the shell never expands
/// them, while Windows `%USERPROFILE%` / `$env:` spellings are literals to POSIX shells but not
/// to cmd/PowerShell. Neither reading can be authorized safely, so these spellings fail closed.
fn is_unexpanded_variable_spelling(raw: &str) -> bool {
    raw.starts_with('$') || raw.to_ascii_lowercase().starts_with("%userprofile%")
}

fn is_safe_stdio_device(path: &str) -> bool {
    matches!(
        path,
        "/dev/null"
            | "/dev/stdin"
            | "/dev/stdout"
            | "/dev/stderr"
            | "/dev/tty"
            | "/dev/fd/0"
            | "/dev/fd/1"
            | "/dev/fd/2"
    )
}

/// Commands every shell that can run a native command (Bash, zsh, dash) implements itself, so
/// their bare names never go through `PATH`.
fn is_builtin_in_every_shell(name: &str) -> bool {
    matches!(
        name,
        "cd" | "echo" | "printf" | "true" | "false" | "pwd" | "test" | "["
    )
}

/// The file a shell would run for `name` from the `PATH` directory `dir`, if there is one.
fn executable_named(dir: &Path, name: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let candidate = dir.join(name);
        let meta = std::fs::metadata(&candidate).ok()?;
        (meta.is_file() && meta.permissions().mode() & 0o111 != 0).then_some(candidate)
    }
    #[cfg(not(unix))]
    {
        ["", ".exe", ".cmd", ".bat", ".com"]
            .iter()
            .map(|suffix| dir.join(format!("{name}{suffix}")))
            .find(|candidate| candidate.is_file())
    }
}

/// Refuses the bare command `name` when the `PATH` the runtime inherits resolves it, from the
/// working directory `cwd`, to a file the workspace supplies: one found through a relative (or
/// empty) `PATH` entry, or one that lives inside the workspace, output or uploads directory. A
/// repository can ship a `cat` there, and it would run outside the sandbox in place of the
/// utility whose options and operands were audited.
///
/// Only the first match counts, as for the shell. An earlier command of the same line cannot
/// plant one first: a mutation followed by another command is refused. A `PATH` the runtime's
/// shell changes on its own (an rc file) is not visible here.
fn refuse_workspace_shadowed_command(
    name: &str,
    cwd: &Path,
    ctx: &ToolExecutionContext,
) -> Result<(), String> {
    let Some(path_var) = ctx
        .env
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| value)
    else {
        return Ok(());
    };
    let roots: Vec<PathBuf> = [
        &ctx.working_directory,
        &ctx.output_directory,
        &ctx.uploads_directory,
    ]
    .iter()
    .map(|root| canonicalize_with_missing_tail(root))
    .collect();
    for entry in std::env::split_paths(path_var) {
        let relative = !entry.is_absolute();
        let dir = if relative { cwd.join(&entry) } else { entry };
        let Some(candidate) = executable_named(&dir, name) else {
            continue;
        };
        let resolved = canonicalize_with_missing_tail(&candidate);
        let resolved_dir = canonicalize_with_missing_tail(&dir);
        if relative
            || roots
                .iter()
                .any(|root| resolved.starts_with(root) || resolved_dir.starts_with(root))
        {
            return Err(format!(
                "Command '{name}' is blocked in unsandboxed native shell execution because PATH resolves it to '{}', which the workspace supplies (a relative PATH entry or a directory inside the workspace); remove that entry from PATH or run the utility by its full system path.",
                candidate.display()
            ));
        }
        return Ok(());
    }
    Ok(())
}

fn is_safe_system_executable_path(path: &str) -> bool {
    [
        "/bin/",
        "/usr/bin/",
        "/usr/local/bin/",
        "/opt/homebrew/bin/",
        "/opt/homebrew/sbin/",
        "/sbin/",
        "/usr/sbin/",
    ]
    .iter()
    .any(|prefix| {
        path.strip_prefix(prefix).is_some_and(|rest| {
            !rest.is_empty()
                && !rest.contains('/')
                && !rest.contains('\\')
                && rest != "."
                && rest != ".."
        })
    })
}

fn has_windows_drive_prefix(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn looks_like_filesystem_path(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    if token.starts_with('~')
        || token.starts_with("$HOME")
        || token.starts_with("${HOME}")
        || token.to_ascii_lowercase().starts_with("%userprofile%")
        || token.to_ascii_lowercase().starts_with("$env:userprofile")
        || token == ".."
        || token.starts_with("../")
        || token.starts_with("..\\")
        || token.contains("/../")
        || token.contains("\\..\\")
        || token.ends_with("/..")
        || token.ends_with("\\..")
        || token.starts_with('/')
        || token.starts_with("\\\\")
        || has_windows_drive_prefix(token)
    {
        return true;
    }
    let normalized = token.replace('\\', "/").to_ascii_lowercase();
    normalized == ".git"
        || normalized.starts_with(".git/")
        || normalized.contains("/.git/")
        || normalized.ends_with("/.git")
        || normalized == ".cowork"
        || normalized.starts_with(".cowork/")
        || normalized.contains("/.cowork/")
        || normalized.ends_with("/.cowork")
}

fn is_mutating_shell_command(cmd_basename: &str) -> bool {
    matches!(
        cmd_basename,
        "rm" | "rmdir"
            | "mv"
            | "cp"
            | "chmod"
            | "chown"
            | "touch"
            | "mkdir"
            | "ln"
            | "dd"
            | "truncate"
            | "tee"
            | "uniq"
            | "install"
            | "sed"
            | "perl"
            | "shred"
    )
}

fn is_directory_reading_shell_command(cmd_basename: &str) -> bool {
    matches!(
        cmd_basename,
        "grep"
            | "egrep"
            | "fgrep"
            | "rg"
            | "ag"
            | "ack"
            | "find"
            | "fd"
            | "ls"
            | "dir"
            | "tree"
            | "tar"
            | "zip"
            | "cp"
            | "rsync"
            | "du"
            | "cat"
            | "head"
            | "tail"
            | "diff"
            | "less"
            | "more"
            | "awk"
            | "sed"
            | "xargs"
            | "strings"
            | "file"
    )
}

fn validate_shell_path_token(
    raw: &str,
    base_dir: &Path,
    ctx: &ToolExecutionContext,
    require_write: bool,
    at_command_pos: bool,
) -> Result<Option<PathBuf>, String> {
    if raw.is_empty() {
        return Ok(None);
    }
    if is_safe_stdio_device(raw) {
        return Ok(None);
    }
    if at_command_pos && !require_write && is_safe_system_executable_path(raw) {
        return Ok(None);
    }
    let resolved = if let Some(expanded) = expand_shell_tilde_prefix(raw, &ctx.homedir) {
        expanded
    } else if raw.starts_with('~') {
        return Err(format!(
            "Native shell command uses blocked tilde user path '{raw}'."
        ));
    } else if is_unexpanded_variable_spelling(raw) {
        return Err(format!(
            "Native shell command uses ambiguous variable path '{raw}'."
        ));
    } else {
        exact_lexical_path(raw, base_dir)?
    };

    let canonical = if require_write {
        assert_write_path_allowed(&resolved, ctx).map_err(|e| e.to_string())?
    } else {
        assert_read_path_allowed(&resolved, ctx).map_err(|e| e.to_string())?
    };
    Ok(Some(canonical))
}

/// How many bytes the UTF-8 character starting at `bytes[at]` spans, or 1 when the bytes there
/// are not a complete character.
fn utf8_char_len_at(bytes: &[u8], at: usize) -> usize {
    let len = match bytes[at] {
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    };
    let complete = bytes
        .get(at + 1..at + len)
        .is_some_and(|rest| rest.iter().all(|b| b & 0xC0 == 0x80));
    if complete { len } else { 1 }
}

/// Whether a shell could expand the glob `pattern` to the file name `name` (its raw bytes).
///
/// A shell matches `?` and a bracket class against one character in a UTF-8 locale and against
/// one byte in the C locale (`LC_ALL=C`), and the validator cannot know which one the runtime
/// uses. Both readings are explored: a wildcard may consume a single byte or a whole UTF-8
/// character. Bash `nocaseglob` and zsh `NO_CASE_GLOB` match letters regardless of case, so
/// ASCII letters match case-insensitively and a non-ASCII pattern character matches any one
/// character.
fn glob_name_matches(pattern: &str, name: &[u8]) -> bool {
    let p = pattern.as_bytes();
    let s = name;
    let close_positions: Vec<usize> = p
        .iter()
        .enumerate()
        .filter_map(|(idx, b)| (*b == b']').then_some(idx))
        .collect();

    // Shell quote removal happens before this matcher sees the operand, so a `]` in the
    // remaining text may have been either a bracket terminator or escaped class content in
    // the original command. Explore every possible terminator plus the literal-`[` reading;
    // intentionally overmatching here is safe because a match only triggers path validation.
    let mut stack = vec![(0usize, 0usize)];
    let mut visited = std::collections::HashSet::new();
    while let Some((pi, si)) = stack.pop() {
        if !visited.insert((pi, si)) {
            continue;
        }
        if pi == p.len() {
            if si == s.len() {
                return true;
            }
            continue;
        }
        if p[pi] == b'*' {
            stack.push((pi + 1, si));
            if si < s.len() {
                stack.push((pi, si + 1));
            }
            continue;
        }
        if si == s.len() {
            continue;
        }
        // Where a single-character wildcard can leave off: after one byte, and after the whole
        // character when it is longer than that.
        let char_len = utf8_char_len_at(s, si);
        let push_wildcard = |next_pi: usize, stack: &mut Vec<(usize, usize)>| {
            stack.push((next_pi, si + 1));
            if char_len > 1 {
                stack.push((next_pi, si + char_len));
            }
        };
        if p[pi] == b'[' {
            if s[si] == b'[' {
                stack.push((pi + 1, si + 1));
            }
            for close in close_positions.iter().copied().filter(|close| *close > pi) {
                push_wildcard(close + 1, &mut stack);
            }
            continue;
        }
        if p[pi] == b'?' {
            push_wildcard(pi + 1, &mut stack);
        } else if p[pi] >= 0x80 {
            push_wildcard(pi + utf8_char_len_at(p, pi), &mut stack);
            if p[pi] == s[si] {
                stack.push((pi + 1, si + 1));
            }
        } else if p[pi].eq_ignore_ascii_case(&s[si]) {
            stack.push((pi + 1, si + 1));
        }
    }
    false
}

const MAX_GLOB_EXPANSIONS: usize = 4096;
const MAX_BRACE_EXPANSIONS: usize = 64;

fn segment_has_glob_meta(seg: &str) -> bool {
    seg.contains('*') || seg.contains('?') || seg.contains('[')
}

/// One character of a shell word, paired with whether it was quoted or backslash-escaped.
type ShellWordChar = (char, bool);

/// Whether `inner` holds an unquoted `..`, the separator of a `{x..y}` sequence expression.
fn has_unquoted_brace_range(inner: &[ShellWordChar]) -> bool {
    inner
        .windows(2)
        .any(|pair| pair[0] == ('.', false) && pair[1] == ('.', false))
}

/// The characters a zsh `BRACE_CCL` group such as `{ab}` or `{a-c}` expands to, in order and
/// without repeats: an unquoted `-` between two characters is a range.
fn brace_character_class_members(inner: &[ShellWordChar]) -> Result<Vec<ShellWordChar>, String> {
    let mut members: Vec<ShellWordChar> = Vec::new();
    let mut i = 0;
    while i < inner.len() {
        if i + 2 < inner.len() && inner[i + 1] == ('-', false) {
            let (lo, hi) = (inner[i].0 as u32, inner[i + 2].0 as u32);
            if lo.abs_diff(hi) > MAX_BRACE_EXPANSIONS as u32 {
                return Err("Native shell brace expansion exceeded safety limit.".to_owned());
            }
            let quoted = inner[i].1 && inner[i + 2].1;
            for code in lo.min(hi)..=lo.max(hi) {
                if let Some(c) = char::from_u32(code) {
                    members.push((c, quoted));
                }
            }
            i += 3;
        } else {
            members.push(inner[i]);
            i += 1;
        }
        if members.len() > MAX_BRACE_EXPANSIONS {
            return Err("Native shell brace expansion exceeded safety limit.".to_owned());
        }
    }
    // A character counts as quoted only if every occurrence of it was.
    members.sort_unstable_by_key(|&(c, _)| c);
    members.dedup_by(|later, kept| {
        if later.0 == kept.0 {
            kept.1 &= later.1;
            true
        } else {
            false
        }
    });
    Ok(members)
}

/// Expands the brace expressions of a word the way the shell does. Brace expansion runs before
/// quote removal, so only unquoted `{`, `,`, `}` and `..` are brace syntax: in
/// `{a,"b,c"}` the quoted comma is part of the single operand `b,c`. Each result keeps which of
/// its characters were quoted.
fn expand_shell_braces_inner(
    raw: &[ShellWordChar],
    mode: ShellBraceMode,
    out: &mut Vec<Vec<ShellWordChar>>,
) -> Result<(), String> {
    if out.len() >= MAX_BRACE_EXPANSIONS {
        return Err("Native shell brace expansion exceeded safety limit.".to_owned());
    }
    let mut open_idx = None;
    let mut close_idx = None;
    let mut depth = 0usize;
    let mut comma_positions = Vec::new();
    for (i, &(c, literal)) in raw.iter().enumerate() {
        if literal {
            continue;
        }
        match c {
            '{' => {
                if depth == 0 {
                    open_idx = Some(i);
                    comma_positions.clear();
                }
                depth += 1;
            }
            ',' if depth == 1 => {
                comma_positions.push(i);
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if let Some(start) = open_idx {
                        let inner = &raw[start + 1..i];
                        if !comma_positions.is_empty()
                            || has_unquoted_brace_range(inner)
                            || (mode == ShellBraceMode::CharacterClasses && !inner.is_empty())
                        {
                            close_idx = Some(i);
                            break;
                        }
                    }
                    open_idx = None;
                    comma_positions.clear();
                }
            }
            _ => {}
        }
    }

    let (Some(start), Some(end)) = (open_idx, close_idx) else {
        out.push(raw.to_vec());
        return Ok(());
    };

    let prefix = &raw[..start];
    let suffix = &raw[end + 1..];
    let inner = &raw[start + 1..end];
    let mut parts: Vec<Vec<ShellWordChar>> = Vec::new();
    if !comma_positions.is_empty() {
        let mut seg_start = start + 1;
        for pos in comma_positions {
            parts.push(raw[seg_start..pos].to_vec());
            seg_start = pos + 1;
        }
        parts.push(raw[seg_start..end].to_vec());
    } else if has_unquoted_brace_range(inner) {
        return Err(
            "Native shell range brace expansion is blocked; use explicit paths instead.".to_owned(),
        );
    } else {
        parts.extend(
            brace_character_class_members(inner)?
                .into_iter()
                .map(|member| vec![member]),
        );
    }

    for part in parts {
        let candidate: Vec<ShellWordChar> = prefix
            .iter()
            .chain(part.iter())
            .chain(suffix)
            .copied()
            .collect();
        expand_shell_braces_inner(&candidate, mode, out)?;
        if out.len() > MAX_BRACE_EXPANSIONS {
            return Err("Native shell brace expansion exceeded safety limit.".to_owned());
        }
    }
    Ok(())
}

fn authorize_glob_target(
    path: &Path,
    ctx: &ToolExecutionContext,
    current_cmd: &str,
    require_write: bool,
) -> Result<PathBuf, String> {
    let canonical = if require_write {
        assert_write_path_allowed(path, ctx).map_err(|e| e.to_string())?
    } else {
        assert_read_path_allowed(path, ctx).map_err(|e| e.to_string())?
    };
    let is_dir = std::fs::metadata(&canonical).is_ok_and(|m| m.is_dir());
    if is_dir && is_directory_reading_shell_command(current_cmd) {
        assert_search_root_has_no_protected_descendant(&canonical, ctx)?;
    }
    // A pattern's matches are not known by position, so a matched directory is treated as one
    // the utility deletes or moves even where it would only be `mv`'s destination.
    if is_dir && require_write && mutates_whole_directory_tree(current_cmd) {
        assert_directory_tree_is_mutable(&canonical, current_cmd, ctx)?;
    }
    Ok(canonical)
}

fn collect_globstar_dirs(
    root: &Path,
    ctx: &ToolExecutionContext,
    current_cmd: &str,
    require_write: bool,
    is_last: bool,
    visited: &mut usize,
    out_dirs: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let mut seen_dirs = std::collections::HashSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let canonical = authorize_glob_target(&dir, ctx, current_cmd, false)?;
        if !seen_dirs.insert(canonical.clone()) {
            continue;
        }
        out_dirs.push(canonical.clone());
        let entries = std::fs::read_dir(&canonical).map_err(|err| {
            format!(
                "Native shell recursive glob could not inspect directory '{}': {err}",
                canonical.display()
            )
        })?;
        for entry in entries {
            let entry = entry.map_err(|err| {
                format!(
                    "Native shell recursive glob failed reading '{}': {err}",
                    canonical.display()
                )
            })?;
            *visited += 1;
            if *visited > MAX_GLOB_EXPANSIONS {
                return Err(
                    "Native shell glob expansion exceeded safety limit; narrow the pattern."
                        .to_owned(),
                );
            }
            let entry_path = entry.path();
            let canonical_entry = if is_last {
                authorize_glob_target(&entry_path, ctx, current_cmd, require_write)?
            } else {
                // Authorize every directory/symlink encountered before descending.
                assert_read_path_allowed(&entry_path, ctx).map_err(|e| e.to_string())?
            };
            if std::fs::metadata(&canonical_entry).is_ok_and(|m| m.is_dir()) {
                stack.push(canonical_entry);
            }
        }
    }
    Ok(())
}

fn glob_first_component_can_inject_option(normalized: &str, cwd_relative: bool) -> bool {
    if !cwd_relative {
        return false;
    }
    let first = normalized.split('/').next().unwrap_or(normalized);
    matches!(first.chars().next(), Some('*' | '?' | '['))
}

fn validate_shell_glob_operand(
    raw: &str,
    base_dir: &Path,
    ctx: &ToolExecutionContext,
    current_cmd: &str,
    require_write: bool,
) -> Result<(), String> {
    // Only normalize `\` to `/` on Windows; on Unix `\` is a valid literal filename character
    // and rewriting it would enumerate the wrong directory while Bash expands the original name.
    #[cfg(windows)]
    let normalized_owned = raw.replace('\\', "/");
    #[cfg(windows)]
    let normalized = normalized_owned.as_str();
    #[cfg(not(windows))]
    let normalized = raw;
    let mut cwd_relative_expansion = false;
    let (prefix_dir, rest_segments): (PathBuf, Vec<&str>) =
        if let Some(rest) = normalized.strip_prefix("~/") {
            (
                normalize_lexical_path(&ctx.homedir),
                rest.split('/').collect(),
            )
        } else if normalized.starts_with('~') {
            return Err(format!(
                "Native shell glob uses blocked tilde user path '{raw}'."
            ));
        } else if is_unexpanded_variable_spelling(normalized) {
            return Err(format!(
                "Native shell glob uses ambiguous variable path '{raw}'."
            ));
        } else if let Some(rest) = normalized.strip_prefix('/') {
            (PathBuf::from("/"), rest.split('/').collect())
        } else if has_windows_drive_prefix(normalized) {
            let drive = format!("{}/", &normalized[..2]);
            let rest = normalized[2..].trim_start_matches('/');
            (PathBuf::from(drive), rest.split('/').collect())
        } else {
            cwd_relative_expansion = true;
            (base_dir.to_path_buf(), normalized.split('/').collect())
        };

    let first_component_can_inject_option =
        glob_first_component_can_inject_option(normalized, cwd_relative_expansion);
    // zsh walks directories recursively for a segment of two or more `*` (`***` also follows
    // symlinks), and with `GLOB_STAR_SHORT` reads a segment that starts with `**` (`**.rs`) as
    // `**/*.rs`. The recursive reading covers the one-level one Bash uses.
    let mut owned_segments: Vec<String> = Vec::new();
    for seg in rest_segments
        .into_iter()
        .filter(|seg| !seg.is_empty() && *seg != ".")
    {
        if seg.starts_with("**") {
            owned_segments.push("**".to_owned());
            let tail = seg.trim_start_matches('*');
            if !tail.is_empty() {
                owned_segments.push(format!("*{tail}"));
            }
        } else {
            owned_segments.push(seg.to_owned());
        }
    }
    let segments: Vec<&str> = owned_segments.iter().map(String::as_str).collect();
    if segments.is_empty() {
        authorize_glob_target(&prefix_dir, ctx, current_cmd, require_write)?;
        return Ok(());
    }

    // Fold all leading literal path components onto `prefix_dir` before checking directory
    // authorization so absolute workspace globs like `/ws/src/*.rs` authorize `/ws/src`
    // directly while out-of-workspace globs like `/etc/pass*` fail closed on `/etc`.
    let first_glob_idx = segments
        .iter()
        .position(|seg| segment_has_glob_meta(seg))
        .unwrap_or(segments.len());
    if segments[..first_glob_idx].contains(&"..") {
        return Err(format!(
            "Native shell glob '{raw}' uses parent traversal before a wildcard; use an explicit physical path instead."
        ));
    }
    let mut start_dir = prefix_dir;
    for literal in &segments[..first_glob_idx] {
        start_dir = normalize_lexical_path(&start_dir.join(literal));
    }
    let remaining = &segments[first_glob_idx..];
    if remaining.is_empty() {
        authorize_glob_target(&start_dir, ctx, current_cmd, require_write)?;
        return Ok(());
    }

    let Ok(canonical_start) = assert_read_path_allowed(&start_dir, ctx) else {
        return Err(format!(
            "Native shell glob '{raw}' targets disallowed directory '{}'.",
            start_dir.display()
        ));
    };

    let mut current_dirs = vec![canonical_start];
    let mut visited = 0usize;

    for (idx, &seg) in remaining.iter().enumerate() {
        let is_last = idx + 1 == remaining.len();
        let mut next_dirs = Vec::new();

        if seg == "**" {
            for dir in &current_dirs {
                if idx == 0 && first_component_can_inject_option {
                    let canonical_dir =
                        assert_read_path_allowed(dir, ctx).map_err(|e| e.to_string())?;
                    if let Ok(entries) = std::fs::read_dir(&canonical_dir) {
                        for entry in entries.flatten() {
                            if entry.file_name().to_string_lossy().starts_with('-') {
                                return Err(format!(
                                    "Native shell glob '{raw}' can expand to option-like argument '{}'; prefix the pattern with './' or use an explicit '--' operand.",
                                    entry.file_name().to_string_lossy()
                                ));
                            }
                        }
                    }
                }
                collect_globstar_dirs(
                    dir,
                    ctx,
                    current_cmd,
                    require_write,
                    is_last,
                    &mut visited,
                    &mut next_dirs,
                )?;
            }
            current_dirs = next_dirs;
            continue;
        }

        if segment_has_glob_meta(seg) {
            for dir in &current_dirs {
                let canonical_dir =
                    assert_read_path_allowed(dir, ctx).map_err(|e| e.to_string())?;
                let Ok(entries) = std::fs::read_dir(&canonical_dir) else {
                    if std::fs::symlink_metadata(&canonical_dir).is_ok() {
                        return Err(format!(
                            "Native shell glob '{raw}' could not enumerate directory '{}'.",
                            canonical_dir.display()
                        ));
                    }
                    continue;
                };
                let mut candidates: Vec<(PathBuf, String)> = Vec::new();
                for entry in entries {
                    let entry = entry.map_err(|err| {
                        format!(
                            "Native shell glob '{raw}' failed reading '{}': {err}",
                            canonical_dir.display()
                        )
                    })?;
                    let file_name = entry.file_name();
                    if glob_name_matches(seg, file_name.as_encoded_bytes()) {
                        candidates.push((entry.path(), file_name.to_string_lossy().into_owned()));
                    }
                }
                // Bash before 5.2 (or with `globskipdots` off) and dash also match `.` and `..`
                // against a pattern that starts with a dot, so `.*/x` can read `../x`.
                if seg.starts_with('.') {
                    for dot in [".", ".."] {
                        if glob_name_matches(seg, dot.as_bytes()) {
                            candidates.push((
                                normalize_lexical_path(&canonical_dir.join(dot)),
                                dot.to_owned(),
                            ));
                        }
                    }
                }
                for (entry_path, name_str) in candidates {
                    if idx == 0 && first_component_can_inject_option && name_str.starts_with('-') {
                        return Err(format!(
                            "Native shell glob '{raw}' can expand to option-like argument '{name_str}'; prefix the pattern with './' or use an explicit '--' operand."
                        ));
                    }
                    visited += 1;
                    if visited > MAX_GLOB_EXPANSIONS {
                        return Err(format!(
                            "Native shell glob '{raw}' exceeded expansion safety limit; narrow the pattern."
                        ));
                    }
                    if is_last {
                        authorize_glob_target(&entry_path, ctx, current_cmd, require_write)?;
                    } else {
                        let canonical_entry = assert_read_path_allowed(&entry_path, ctx)
                            .map_err(|e| e.to_string())?;
                        if std::fs::metadata(&canonical_entry).is_ok_and(|m| m.is_dir()) {
                            next_dirs.push(canonical_entry);
                        }
                    }
                }
            }
            current_dirs = next_dirs;
            continue;
        }

        // Literal path component following an earlier wildcard segment (e.g. `d*/credential-link`).
        for dir in &current_dirs {
            let child = if seg == ".." {
                normalize_lexical_path(&dir.join(".."))
            } else {
                dir.join(seg)
            };
            visited += 1;
            if visited > MAX_GLOB_EXPANSIONS {
                return Err(format!(
                    "Native shell glob '{raw}' exceeded expansion safety limit; narrow the pattern."
                ));
            }
            if seg == ".." {
                let canonical_parent = if is_last {
                    authorize_glob_target(&child, ctx, current_cmd, require_write)?
                } else {
                    assert_read_path_allowed(&child, ctx).map_err(|e| e.to_string())?
                };
                if !is_last {
                    next_dirs.push(canonical_parent);
                }
                continue;
            }
            // With `nocaseglob` a literal component of a pattern matches entries that differ
            // from it only in case, which a case-sensitive filesystem keeps apart.
            let mut children = vec![child];
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    if name.as_encoded_bytes() != seg.as_bytes()
                        && name.as_encoded_bytes().eq_ignore_ascii_case(seg.as_bytes())
                    {
                        children.push(entry.path());
                    }
                }
            }
            for child in children {
                let exists = std::fs::symlink_metadata(&child).is_ok();
                if is_last {
                    if exists || require_write || looks_like_filesystem_path(seg) {
                        authorize_glob_target(&child, ctx, current_cmd, require_write)?;
                    }
                } else if exists {
                    let canonical_child =
                        assert_read_path_allowed(&child, ctx).map_err(|e| e.to_string())?;
                    if std::fs::metadata(&canonical_child).is_ok_and(|m| m.is_dir()) {
                        next_dirs.push(canonical_child);
                    }
                }
            }
        }
        current_dirs = next_dirs;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn validate_shell_operand_candidate(
    candidate: &str,
    has_unquoted_glob: bool,
    _has_unquoted_brace: bool,
    base_dir: &Path,
    ctx: &ToolExecutionContext,
    current_cmd: &str,
    is_mut: bool,
    force_write: bool,
) -> Result<(), String> {
    if candidate.is_empty() {
        return Ok(());
    }

    if has_unquoted_glob && segment_has_glob_meta(candidate) {
        validate_shell_glob_operand(candidate, base_dir, ctx, current_cmd, force_write || is_mut)?;
    }

    let explicit_path = looks_like_filesystem_path(candidate);
    let lexical_candidate = if explicit_path {
        None
    } else {
        exact_lexical_path(candidate, base_dir).ok()
    };
    let exists_on_disk = lexical_candidate
        .as_ref()
        .is_some_and(|p| std::fs::symlink_metadata(p).is_ok());

    if !explicit_path && !exists_on_disk && !(is_mut && !candidate.starts_with('-')) {
        return Ok(());
    }

    let normalized = candidate.replace('\\', "/").to_ascii_lowercase();
    let touches_protected_meta = normalized == ".git"
        || normalized.starts_with(".git/")
        || normalized.contains("/.git/")
        || normalized.ends_with("/.git")
        || normalized == ".cowork"
        || normalized.starts_with(".cowork/")
        || normalized.contains("/.cowork/")
        || normalized.ends_with("/.cowork");
    let require_write = force_write
        || (is_mut && (exists_on_disk || touches_protected_meta || !candidate.starts_with('-')));

    if let Some(canonical) =
        validate_shell_path_token(candidate, base_dir, ctx, require_write, false)?
        && is_directory_reading_shell_command(current_cmd)
        && std::fs::metadata(&canonical).is_ok_and(|m| m.is_dir())
    {
        assert_search_root_has_no_protected_descendant(&canonical, ctx)?;
    }
    // `rm -r DIR` deletes everything below DIR. Every directory operand of `rm` is checked
    // whatever its options, which may follow the operand. `mv` is checked where its operands
    // are recorded, since only the directories it moves matter, not the one that receives them.
    if current_cmd == "rm" {
        assert_shell_operand_tree_is_mutable(candidate, base_dir, current_cmd, ctx)?;
    }
    Ok(())
}

/// Utilities whose last operand may be a directory that receives the other operands under
/// their own names (`cp SOURCE... DIRECTORY`).
fn places_operands_into_directory(cmd_basename: &str) -> bool {
    matches!(cmd_basename, "cp" | "mv" | "ln" | "install")
}

/// One positional operand of a directory-targeting utility. `names_known` is false when the
/// shell expands the word (glob or brace), so the names it yields cannot be read from the text.
struct PlacedOperand {
    text: String,
    names_known: bool,
    /// The word is the value of a target-directory option, so it only receives the others.
    target_option_value: bool,
    /// Already checked as a directory that `mv` relocates.
    moved_tree_checked: bool,
}

/// Authorizes the files a directory-targeting utility really writes. `cp a dir` writes
/// `dir/a`, and follows it when it is a symlink, so authorizing `a` and `dir` alone lets an
/// entry inside `dir` redirect the write to a protected file. The destination is the last
/// operand, which is not known until the command ends, so every operand that is an existing
/// directory is treated as a possible destination for every other operand.
fn authorize_directory_placements(
    operands: &[PlacedOperand],
    newest: usize,
    base_dir: &Path,
    ctx: &ToolExecutionContext,
) -> Result<(), String> {
    let existing_dir = |operand: &PlacedOperand| -> Option<PathBuf> {
        let resolved = expand_shell_tilde_prefix(&operand.text, &ctx.homedir)
            .or_else(|| exact_lexical_path(&operand.text, base_dir).ok())?;
        std::fs::metadata(&resolved)
            .is_ok_and(|m| m.is_dir())
            .then_some(resolved)
    };
    for (dir_idx, dir_operand) in operands.iter().enumerate() {
        let Some(dir) = existing_dir(dir_operand) else {
            continue;
        };
        for (src_idx, source) in operands.iter().enumerate() {
            if src_idx == dir_idx || (src_idx != newest && dir_idx != newest) {
                continue;
            }
            if source.names_known {
                let Some(name) = Path::new(&source.text).file_name() else {
                    return Err(format!(
                        "Placing '{}' into directory '{}' is blocked in unsandboxed native shell execution because its destination name cannot be determined.",
                        source.text, dir_operand.text
                    ));
                };
                assert_write_path_allowed(&dir.join(name), ctx).map_err(|e| e.to_string())?;
                continue;
            }
            // Expanded names are unknown: no existing link in the directory may lead anywhere
            // the command could not write directly.
            let entries = std::fs::read_dir(&dir).map_err(|e| {
                format!(
                    "Cannot inspect destination directory '{}' for unsandboxed native shell execution: {e}",
                    dir_operand.text
                )
            })?;
            for entry in entries {
                let entry = entry.map_err(|e| {
                    format!(
                        "Cannot inspect destination directory '{}' for unsandboxed native shell execution: {e}",
                        dir_operand.text
                    )
                })?;
                if entry.file_type().is_ok_and(|kind| !kind.is_symlink()) {
                    continue;
                }
                assert_write_path_allowed(&entry.path(), ctx).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

/// Adds `text` to a directory-targeting command's operands (a positional operand, or an option
/// value such as `--target-directory=DIR` and `-tDIR`, which may name the destination) and
/// authorizes the placements it makes possible.
#[allow(clippy::too_many_arguments)]
fn record_placed_operand(
    operands: &mut Vec<PlacedOperand>,
    current_cmd: &str,
    text: &str,
    has_unquoted_glob: bool,
    has_unquoted_brace: bool,
    target_option_value: bool,
    possible_dirs: &[PathBuf],
    ctx: &ToolExecutionContext,
) -> Result<(), String> {
    if !places_operands_into_directory(current_cmd) {
        return Ok(());
    }
    operands.push(PlacedOperand {
        text: text.to_owned(),
        names_known: !(has_unquoted_glob && segment_has_glob_meta(text)) && !has_unquoted_brace,
        target_option_value,
        moved_tree_checked: false,
    });
    for dir in possible_dirs {
        authorize_directory_placements(operands, operands.len() - 1, dir, ctx)?;
    }
    if current_cmd == "mv" {
        // `mv` relocates every operand except its destination: the last word, or the value of
        // a target-directory option, in which case every operand is moved. A word stops being
        // the possible destination as soon as another follows it. Pattern operands are checked
        // match by match in `authorize_glob_target`.
        let target_named = operands.iter().any(|o| o.target_option_value);
        let last = operands.len() - 1;
        for (idx, operand) in operands.iter_mut().enumerate() {
            if operand.moved_tree_checked
                || operand.target_option_value
                || !operand.names_known
                || (idx == last && !target_named)
            {
                continue;
            }
            for dir in possible_dirs {
                assert_shell_operand_tree_is_mutable(&operand.text, dir, current_cmd, ctx)?;
            }
            operand.moved_tree_checked = true;
        }
    }
    Ok(())
}

fn contains_identifier_token(haystack_upper: &str, needle_upper: &str) -> bool {
    let bytes = haystack_upper.as_bytes();
    let mut start = 0usize;
    while let Some(offset) = haystack_upper[start..].find(needle_upper) {
        let idx = start + offset;
        let end = idx + needle_upper.len();
        let before_ok =
            idx == 0 || !(bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_');
        let after_ok =
            end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if before_ok && after_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

/// Defense-in-depth check blocking native shell commands that reference sensitive provider
/// credentials, loopback credential-broker endpoints, runtime auth directories, or process
/// `/proc/.../environ` tables — even when YOLO/DangerFullAccess is active.
fn command_references_sensitive_provider_env(command: &str) -> Option<String> {
    let normalized = command.replace('\\', "/").to_ascii_lowercase();
    if normalized.contains("/proc/") && normalized.contains("/environ") {
        return Some(
            "Native shell command references process environment table under '/proc/*/environ'."
                .to_owned(),
        );
    }

    let upper = command.to_ascii_uppercase();
    for var_name in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_OAUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CONFIG_DIR",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "GOOGLE_GEMINI_BASE_URL",
        "ANTIGRAVITY_HOME",
        "ANTIGRAVITY_CONFIG_DIR",
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
        "OPENROUTER_API_KEY",
        "TOGETHER_API_KEY",
        "FIREWORKS_API_KEY",
        "BASETEN_API_KEY",
        "NVIDIA_API_KEY",
        "MINIMAX_API_KEY",
        "OPENCODE_API_KEY",
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
        "AWS_BEARER_TOKEN_BEDROCK",
        "LANGFUSE_SECRET_KEY",
    ] {
        if contains_identifier_token(&upper, var_name) {
            return Some(format!(
                "Native shell command references protected provider environment variable '{var_name}'."
            ));
        }
    }
    None
}

fn normalize_command_stem(cmd_basename: &str) -> &str {
    let stripped = cmd_basename
        .strip_suffix(".exe")
        .or_else(|| cmd_basename.strip_suffix(".cmd"))
        .or_else(|| cmd_basename.strip_suffix(".bat"))
        .or_else(|| cmd_basename.strip_suffix(".com"))
        .or_else(|| cmd_basename.strip_suffix(".ps1"))
        .or_else(|| cmd_basename.strip_suffix(".sh"))
        .unwrap_or(cmd_basename);
    stripped.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.')
}

/// The utility a command word names once a Windows executable suffix is removed: Git Bash and
/// MSYS run `cp.exe` as `cp`. Every check keyed on the command name must see this form, or a
/// suffixed spelling passes the allowlist and then skips that utility's operand rules.
fn strip_executable_suffix(cmd_basename: &str) -> &str {
    cmd_basename
        .strip_suffix(".exe")
        .or_else(|| cmd_basename.strip_suffix(".cmd"))
        .or_else(|| cmd_basename.strip_suffix(".bat"))
        .or_else(|| cmd_basename.strip_suffix(".com"))
        .unwrap_or(cmd_basename)
}

fn is_nested_posix_shell(cmd_basename: &str) -> bool {
    matches!(
        normalize_command_stem(cmd_basename),
        "sh" | "bash" | "zsh" | "dash" | "ash" | "ksh" | "mksh"
    )
}

/// Strict command allowlist for unsandboxed native shell execution (Claude SDK `Bash` and
/// Antigravity ACP `run_cmd` / `execute`), where Cowork's OS sandbox does not wrap the subprocess.
///
/// Only audited POSIX core utilities whose options and file/directory operands can be statically
/// verified against Cowork's read/write boundaries — plus `cd` and recursively validated POSIX
/// `sh -c` — are permitted. Network tools (`curl`, `wget`, `ssh`), `git`, interpreters, archive
/// extractors, patchers, build runners, config-file loaders, and arbitrary `$PATH` binaries are
/// denied by default (they remain available in Cowork's OS-sandboxed `bash` tool).
fn is_unsandboxed_allowed_command(cmd_basename: &str) -> bool {
    if is_nested_posix_shell(cmd_basename) {
        return true;
    }
    let exact = strip_executable_suffix(cmd_basename);

    matches!(
        exact,
        // Navigation
        "cd"
            // Pure stdout / simple text filters
            | "echo"
            | "printf"
            | "true"
            | "false"
            | "pwd"
            | "basename"
            | "dirname"
            | "seq"
            | "uname"
            | "date"
            | "whoami"
            | "id"
            | "wc"
            | "uniq"
            | "cut"
            | "tr"
            | "paste"
            | "rev"
            | "nl"
            | "fold"
            | "fmt"
            | "column"
            | "expand"
            | "unexpand"
            | "comm"
            | "join"
            | "test"
            | "["
            | "sleep"
            | "sort"
            | "tee"
            // Explicit-operand file readers & comparison/checksum tools
            | "cat"
            | "head"
            | "tail"
            | "stat"
            | "readlink"
            | "realpath"
            | "diff"
            | "cmp"
            | "md5"
            | "md5sum"
            | "shasum"
            | "sha1sum"
            | "sha256sum"
            | "sha512sum"
            | "cksum"
            // Bounded search & directory listing (implicit cwd roots + dir args checked)
            | "ls"
            | "dir"
            | "tree"
            | "du"
            | "find"
            | "fd"
            | "grep"
            | "egrep"
            | "fgrep"
            | "rg"
            // Explicit-operand workspace mutations (all operands write-validated; symlinks/hardlinks blocked)
            | "mkdir"
            | "touch"
            | "cp"
            | "mv"
            | "rm"
            | "rmdir"
            | "chmod"
            | "truncate"
    )
}

/// Whether `text`, read as a `printf` format, holds a `%n` conversion (with any flags, width,
/// precision, length or `N$` argument selector between the `%` and the `n`). Bash and zsh store
/// the number of bytes written so far in the shell variable that conversion's argument names.
/// Every `printf` word is checked, not only the format, so the answer does not depend on which
/// word the shell takes as the format.
fn printf_text_has_assigning_conversion(text: &str) -> bool {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            continue;
        }
        if chars.peek() == Some(&'%') {
            chars.next();
            continue;
        }
        while chars.peek().is_some_and(|m| {
            m.is_ascii_digit()
                || matches!(m, '-' | '+' | ' ' | '#' | '\'' | '*' | '.' | '$')
                || matches!(m, 'h' | 'l' | 'L' | 'q' | 'j' | 'z' | 't')
        }) {
            chars.next();
        }
        if chars.peek() == Some(&'n') {
            return true;
        }
    }
    false
}

const MAX_SHELL_POSSIBLE_DIRS: usize = 16;

/// Strict audited option allowlist for an unsandboxed native shell utility.
///
/// Using an exact option allowlist rather than a denylist prevents GNU `getopt_long`
/// unique-prefix abbreviations (e.g. `sort --compress-prog=./helper` for `--compress-program`,
/// `diff --from=...`, `wc --files0=...`, `grep --rec`) and unreviewed utility flags from
/// executing helpers, loading indirect file lists, or bypassing implicit-cwd search checks.
#[derive(Clone, Copy)]
struct AuditedCommandOptions {
    /// Short flags taking no argument (may be bundled, e.g. `-rn`).
    short_bool: &'static str,
    /// Short flags requiring a non-write value (attached or next token, e.g. `-n10` or `-n 10`).
    short_val: &'static str,
    /// Short flags requiring a write-target path value (e.g. `cp -t DIR`).
    short_write_val: &'static str,
    /// Exact long flags taking no argument (`--flag` only; `--flag=...` rejected).
    long_bool: &'static [&'static str],
    /// Exact long flags requiring a non-write value (`--flag VAL` or `--flag=VAL`).
    long_val: &'static [&'static str],
    /// Exact long flags requiring a write-target path value (`--target-directory DIR` or `=DIR`).
    long_write_val: &'static [&'static str],
    /// Exact long flags accepting an optional inline value (`--flag` or `--flag=VAL`; never consumes next token).
    long_opt_val: &'static [&'static str],
    /// Permit legacy `-<digits>` (e.g. `head -20`, `tail -50`).
    allow_legacy_numeric: bool,
    /// Permit negative numbers `-<digits>[.<digits>]` (e.g. `seq -5 5`).
    allow_negative_number: bool,
}

const NO_OPTIONS: AuditedCommandOptions = AuditedCommandOptions {
    short_bool: "",
    short_val: "",
    short_write_val: "",
    long_bool: &[],
    long_val: &[],
    long_write_val: &[],
    long_opt_val: &[],
    allow_legacy_numeric: false,
    allow_negative_number: false,
};

fn audited_options_for_command(cmd: &str) -> AuditedCommandOptions {
    match cmd {
        "true" | "false" | "whoami" | "sleep" | "rev" | "printf" | "cksum" => NO_OPTIONS,
        "pwd" => AuditedCommandOptions {
            short_bool: "LP",
            long_bool: &["--logical", "--physical"],
            ..NO_OPTIONS
        },
        "basename" => AuditedCommandOptions {
            short_bool: "az",
            short_val: "s",
            long_bool: &["--multiple", "--zero"],
            long_val: &["--suffix"],
            ..NO_OPTIONS
        },
        "dirname" => AuditedCommandOptions {
            short_bool: "z",
            long_bool: &["--zero"],
            ..NO_OPTIONS
        },
        "seq" => AuditedCommandOptions {
            short_bool: "w",
            short_val: "s",
            long_bool: &["--equal-width"],
            long_val: &["--separator"],
            allow_negative_number: true,
            ..NO_OPTIONS
        },
        "uname" => AuditedCommandOptions {
            short_bool: "asnrvmpio",
            long_bool: &[
                "--all",
                "--kernel-name",
                "--nodename",
                "--kernel-release",
                "--kernel-version",
                "--machine",
                "--processor",
                "--hardware-platform",
                "--operating-system",
            ],
            ..NO_OPTIONS
        },
        "date" => AuditedCommandOptions {
            short_bool: "uR",
            long_bool: &["--utc", "--universal", "--rfc-email"],
            long_opt_val: &["--iso-8601", "--rfc-3339"],
            ..NO_OPTIONS
        },
        "id" => AuditedCommandOptions {
            short_bool: "ugGnrz",
            long_bool: &[
                "--user", "--group", "--groups", "--name", "--real", "--zero",
            ],
            ..NO_OPTIONS
        },
        "wc" => AuditedCommandOptions {
            short_bool: "cmlLw",
            long_bool: &[
                "--bytes",
                "--chars",
                "--lines",
                "--max-line-length",
                "--words",
            ],
            ..NO_OPTIONS
        },
        "uniq" => AuditedCommandOptions {
            short_bool: "cdDiuz",
            short_val: "fsw",
            long_bool: &[
                "--count",
                "--repeated",
                "--unique",
                "--ignore-case",
                "--zero-terminated",
            ],
            long_val: &["--skip-fields", "--skip-chars", "--check-chars"],
            long_opt_val: &["--all-repeated", "--group"],
            ..NO_OPTIONS
        },
        "cut" => AuditedCommandOptions {
            short_bool: "snz",
            short_val: "bcfd",
            long_bool: &["--only-delimited", "--complement", "--zero-terminated"],
            long_val: &[
                "--bytes",
                "--characters",
                "--fields",
                "--delimiter",
                "--output-delimiter",
            ],
            ..NO_OPTIONS
        },
        "tr" => AuditedCommandOptions {
            short_bool: "cCdst",
            long_bool: &[
                "--complement",
                "--delete",
                "--squeeze-repeats",
                "--truncate-set1",
            ],
            ..NO_OPTIONS
        },
        "paste" => AuditedCommandOptions {
            short_bool: "sz",
            short_val: "d",
            long_bool: &["--serial", "--zero-terminated"],
            long_val: &["--delimiters"],
            ..NO_OPTIONS
        },
        "nl" => AuditedCommandOptions {
            short_bool: "p",
            short_val: "bdfhilnsvw",
            long_bool: &["--no-renumber"],
            long_val: &[
                "--body-numbering",
                "--section-delimiter",
                "--footer-numbering",
                "--header-numbering",
                "--line-increment",
                "--join-blank-lines",
                "--number-format",
                "--number-separator",
                "--starting-line-number",
                "--number-width",
            ],
            ..NO_OPTIONS
        },
        "fold" => AuditedCommandOptions {
            short_bool: "bs",
            short_val: "w",
            long_bool: &["--bytes", "--spaces"],
            long_val: &["--width"],
            ..NO_OPTIONS
        },
        "fmt" => AuditedCommandOptions {
            short_bool: "cstu",
            short_val: "wgp",
            long_bool: &[
                "--crown-margin",
                "--split-only",
                "--tagged-paragraph",
                "--uniform-spacing",
            ],
            long_val: &["--width", "--goal", "--prefix"],
            ..NO_OPTIONS
        },
        "column" => AuditedCommandOptions {
            short_bool: "txn",
            short_val: "soc",
            long_bool: &["--table", "--fillrows"],
            long_val: &["--separator", "--output-separator", "--output-width"],
            ..NO_OPTIONS
        },
        "expand" => AuditedCommandOptions {
            short_bool: "i",
            short_val: "t",
            long_bool: &["--initial"],
            long_val: &["--tabs"],
            ..NO_OPTIONS
        },
        "unexpand" => AuditedCommandOptions {
            short_bool: "a",
            short_val: "t",
            long_bool: &["--all", "--first-only"],
            long_val: &["--tabs"],
            ..NO_OPTIONS
        },
        "comm" => AuditedCommandOptions {
            short_bool: "123z",
            long_bool: &[
                "--check-order",
                "--nocheck-order",
                "--total",
                "--zero-terminated",
            ],
            long_val: &["--output-delimiter"],
            ..NO_OPTIONS
        },
        "join" => AuditedCommandOptions {
            short_bool: "iz",
            short_val: "12aejotv",
            long_bool: &[
                "--ignore-case",
                "--check-order",
                "--nocheck-order",
                "--header",
                "--zero-terminated",
            ],
            ..NO_OPTIONS
        },
        "sort" => AuditedCommandOptions {
            short_bool: "bdfgiMhnRrVcCmsuz",
            short_val: "kSt",
            long_bool: &[
                "--ignore-leading-blanks",
                "--dictionary-order",
                "--ignore-case",
                "--general-numeric-sort",
                "--ignore-nonprinting",
                "--month-sort",
                "--human-numeric-sort",
                "--numeric-sort",
                "--random-sort",
                "--reverse",
                "--version-sort",
                "--merge",
                "--stable",
                "--unique",
                "--zero-terminated",
            ],
            long_val: &["--key", "--buffer-size", "--field-separator"],
            long_opt_val: &["--check", "--sort"],
            ..NO_OPTIONS
        },
        "tee" => AuditedCommandOptions {
            short_bool: "ai",
            long_bool: &["--append", "--ignore-interrupts"],
            ..NO_OPTIONS
        },
        "cat" => AuditedCommandOptions {
            short_bool: "AbeEnstTuv",
            long_bool: &[
                "--show-all",
                "--number-nonblank",
                "--show-ends",
                "--number",
                "--squeeze-blank",
                "--show-tabs",
                "--show-nonprinting",
            ],
            ..NO_OPTIONS
        },
        "head" | "tail" => AuditedCommandOptions {
            short_bool: "qvz",
            short_val: "nc",
            long_bool: &["--quiet", "--silent", "--verbose", "--zero-terminated"],
            long_val: &["--lines", "--bytes"],
            allow_legacy_numeric: true,
            ..NO_OPTIONS
        },
        "stat" => AuditedCommandOptions {
            short_bool: "ftxrs",
            short_val: "c",
            long_bool: &["--file-system", "--terse"],
            long_val: &["--format", "--printf"],
            ..NO_OPTIONS
        },
        "readlink" => AuditedCommandOptions {
            short_bool: "femnqsvz",
            long_bool: &[
                "--canonicalize",
                "--canonicalize-existing",
                "--canonicalize-missing",
                "--no-newline",
                "--quiet",
                "--silent",
                "--verbose",
                "--zero",
            ],
            ..NO_OPTIONS
        },
        "realpath" => AuditedCommandOptions {
            short_bool: "emLPqsz",
            long_bool: &[
                "--canonicalize-existing",
                "--canonicalize-missing",
                "--logical",
                "--physical",
                "--quiet",
                "--strip",
                "--no-symlinks",
                "--zero",
            ],
            ..NO_OPTIONS
        },
        "diff" => AuditedCommandOptions {
            short_bool: "ucqsNabwBEZiptTydnef",
            short_val: "UCWx",
            long_bool: &[
                "--brief",
                "--report-identical-files",
                "--new-file",
                "--text",
                "--ignore-space-change",
                "--ignore-all-space",
                "--ignore-blank-lines",
                "--ignore-tab-expansion",
                "--ignore-trailing-space",
                "--ignore-case",
                "--show-c-function",
                "--expand-tabs",
                "--initial-tab",
                "--side-by-side",
                "--no-dereference",
                "--strip-trailing-cr",
                "--minimal",
                "--suppress-common-lines",
            ],
            long_val: &["--width", "--exclude"],
            long_opt_val: &["--unified", "--context", "--color"],
            ..NO_OPTIONS
        },
        "cmp" => AuditedCommandOptions {
            short_bool: "bls",
            short_val: "in",
            long_bool: &["--print-bytes", "--verbose", "--quiet", "--silent"],
            long_val: &["--ignore-initial", "--bytes"],
            ..NO_OPTIONS
        },
        "md5" => AuditedCommandOptions {
            short_bool: "qr",
            ..NO_OPTIONS
        },
        "md5sum" | "sha1sum" | "sha256sum" | "sha512sum" => AuditedCommandOptions {
            short_bool: "btz",
            long_bool: &["--binary", "--text", "--tag", "--zero"],
            ..NO_OPTIONS
        },
        "shasum" => AuditedCommandOptions {
            short_bool: "btU0",
            short_val: "a",
            long_bool: &["--binary", "--text", "--UNIVERSAL", "--01"],
            long_val: &["--algorithm"],
            ..NO_OPTIONS
        },
        "ls" | "dir" => AuditedCommandOptions {
            short_bool: "aAl1hrRtSdFpCmxinogGsucUvXQbBfqk",
            short_val: "wTI",
            long_bool: &[
                "--all",
                "--almost-all",
                "--human-readable",
                "--reverse",
                "--recursive",
                "--directory",
                "--group-directories-first",
                "--no-group",
                "--numeric-uid-gid",
                "--size",
                "--inode",
                "--literal",
                "--quote-name",
                "--full-time",
            ],
            long_val: &[
                "--time-style",
                "--sort",
                "--width",
                "--tabsize",
                "--ignore",
                "--hide",
                "--format",
                "--time",
            ],
            long_opt_val: &["--color", "--classify"],
            ..NO_OPTIONS
        },
        "tree" => AuditedCommandOptions {
            short_bool: "adfipshugDFqNrtvCnQcx",
            short_val: "LPI",
            long_bool: &[
                "--dirsfirst",
                "--noreport",
                "--gitignore",
                "--prune",
                "--full-path",
                "--du",
            ],
            long_val: &["--sort", "--filelimit"],
            ..NO_OPTIONS
        },
        "du" => AuditedCommandOptions {
            short_bool: "abchkmPsSx0",
            short_val: "dB",
            long_bool: &[
                "--all",
                "--apparent-size",
                "--bytes",
                "--total",
                "--human-readable",
                "--one-file-system",
                "--summarize",
                "--separate-dirs",
                "--null",
            ],
            long_val: &["--max-depth", "--block-size", "--exclude", "--threshold"],
            ..NO_OPTIONS
        },
        "grep" | "egrep" | "fgrep" => AuditedCommandOptions {
            short_bool: "EFGPivwxycLloqsbHhnTuZaIrU",
            short_val: "emABCd",
            long_bool: &[
                "--extended-regexp",
                "--fixed-strings",
                "--basic-regexp",
                "--perl-regexp",
                "--ignore-case",
                "--invert-match",
                "--word-regexp",
                "--line-regexp",
                "--count",
                "--files-without-match",
                "--files-with-matches",
                "--only-matching",
                "--quiet",
                "--silent",
                "--no-messages",
                "--byte-offset",
                "--with-filename",
                "--no-filename",
                "--line-number",
                "--initial-tab",
                "--null",
                "--text",
                "--recursive",
                "--no-ignore-case",
                "--line-buffered",
            ],
            long_val: &[
                "--regexp",
                "--max-count",
                "--after-context",
                "--before-context",
                "--context",
                "--directories",
                "--include",
                "--exclude",
                "--exclude-dir",
                "--binary-files",
                "--label",
            ],
            long_opt_val: &["--color", "--colour"],
            ..NO_OPTIONS
        },
        "rg" => AuditedCommandOptions {
            short_bool: "FiSsvwxclnNHIoquap0UPbh",
            short_val: "eABCmgtTjMdr",
            long_bool: &[
                "--fixed-strings",
                "--ignore-case",
                "--smart-case",
                "--case-sensitive",
                "--invert-match",
                "--word-regexp",
                "--line-regexp",
                "--count",
                "--count-matches",
                "--files-with-matches",
                "--files-without-match",
                "--files",
                "--line-number",
                "--no-line-number",
                "--with-filename",
                "--no-filename",
                "--only-matching",
                "--quiet",
                "--hidden",
                "--no-ignore",
                "--no-ignore-vcs",
                "--no-ignore-dot",
                "--no-ignore-global",
                "--no-ignore-parent",
                "--text",
                "--pretty",
                "--heading",
                "--no-heading",
                "--column",
                "--vimgrep",
                "--json",
                "--multiline",
                "--multiline-dotall",
                "--pcre2",
                "--stats",
                "--null",
                "--trim",
                "--passthru",
                "--no-messages",
                "--no-config",
                "--sort-files",
                "--byte-offset",
            ],
            long_val: &[
                "--regexp",
                "--after-context",
                "--before-context",
                "--context",
                "--max-count",
                "--glob",
                "--iglob",
                "--type",
                "--type-not",
                "--max-depth",
                "--max-columns",
                "--threads",
                "--sort",
                "--sortr",
                "--color",
                "--replace",
                "--max-filesize",
            ],
            ..NO_OPTIONS
        },
        "fd" => AuditedCommandOptions {
            short_bool: "HIsigFap01qu",
            short_val: "dteEcjS",
            long_bool: &[
                "--hidden",
                "--no-ignore",
                "--no-ignore-vcs",
                "--no-ignore-parent",
                "--case-sensitive",
                "--ignore-case",
                "--glob",
                "--fixed-strings",
                "--absolute-path",
                "--full-path",
                "--print0",
                "--quiet",
                "--strip-cwd-prefix",
                "--unrestricted",
                "--prune",
                "--show-errors",
            ],
            long_val: &[
                "--max-depth",
                "--min-depth",
                "--exact-depth",
                "--type",
                "--extension",
                "--exclude",
                "--color",
                "--max-results",
                "--changed-within",
                "--changed-before",
                "--size",
                "--threads",
                "--path-separator",
            ],
            ..NO_OPTIONS
        },
        "mkdir" => AuditedCommandOptions {
            short_bool: "pv",
            short_val: "m",
            long_bool: &["--parents", "--verbose"],
            long_val: &["--mode"],
            ..NO_OPTIONS
        },
        "touch" => AuditedCommandOptions {
            short_bool: "acm",
            short_val: "td",
            long_bool: &["--no-create"],
            long_val: &["--date"],
            ..NO_OPTIONS
        },
        "cp" => AuditedCommandOptions {
            short_bool: "finPpuvT",
            short_write_val: "t",
            long_bool: &[
                "--force",
                "--interactive",
                "--no-clobber",
                "--no-dereference",
                "--update",
                "--verbose",
                "--no-target-directory",
            ],
            long_write_val: &["--target-directory"],
            long_opt_val: &["--preserve"],
            ..NO_OPTIONS
        },
        "mv" => AuditedCommandOptions {
            short_bool: "finuvT",
            short_write_val: "t",
            long_bool: &[
                "--force",
                "--interactive",
                "--no-clobber",
                "--update",
                "--verbose",
                "--no-target-directory",
            ],
            long_write_val: &["--target-directory"],
            ..NO_OPTIONS
        },
        "rm" => AuditedCommandOptions {
            short_bool: "fiIrRdv",
            long_bool: &["--force", "--recursive", "--dir", "--verbose"],
            long_opt_val: &["--interactive"],
            ..NO_OPTIONS
        },
        // `-p` / `--parents` is left out on purpose: it also removes every ancestor the operand
        // names, so `rmdir -p /parent/workspace/leaf` deletes the workspace and then its parent
        // when they are empty, and only the operand itself is authorized.
        "rmdir" => AuditedCommandOptions {
            short_bool: "v",
            long_bool: &["--ignore-fail-on-non-empty", "--verbose"],
            ..NO_OPTIONS
        },
        "chmod" => AuditedCommandOptions {
            short_bool: "fvrwxXst",
            long_bool: &["--silent", "--quiet", "--verbose"],
            ..NO_OPTIONS
        },
        "truncate" => AuditedCommandOptions {
            short_bool: "co",
            short_val: "s",
            long_bool: &["--no-create", "--io-blocks"],
            long_val: &["--size"],
            ..NO_OPTIONS
        },
        _ => NO_OPTIONS,
    }
}

fn is_negative_number_token(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('-') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let mut saw_dot = false;
    let mut saw_digit = false;
    for ch in rest.chars() {
        if ch.is_ascii_digit() {
            saw_digit = true;
        } else if ch == '.' && !saw_dot {
            saw_dot = true;
        } else {
            return false;
        }
    }
    saw_digit
}

#[derive(Default)]
struct ArgValidationOutcome {
    force_write_operand: bool,
    attached_short_value: Option<String>,
    treat_as_option_eq: bool,
}

#[derive(Default)]
struct SimpleCommandOptionState {
    saw_end_of_options: bool,
    expect_option_value: bool,
    expect_write_option_value: bool,
    expect_grep_directories_value: bool,
    saw_pattern_flag: bool,
    is_recursive_grep: bool,
    positional_args: usize,
    /// Positional operands that are patterns: with `nullglob` (Bash) or `NULL_GLOB` (zsh) an
    /// unmatched pattern disappears, so they may not be there at all.
    glob_positional_args: usize,
    find_saw_expr: bool,
    find_saw_root: bool,
}

impl SimpleCommandOptionState {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn validate_and_observe(
        &mut self,
        cmd: &str,
        arg: &str,
        lower_arg: &str,
        is_glob: bool,
    ) -> Result<ArgValidationOutcome, String> {
        if self.expect_option_value {
            let force_write = self.expect_write_option_value;
            let was_grep_dir = self.expect_grep_directories_value;
            self.expect_option_value = false;
            self.expect_write_option_value = false;
            self.expect_grep_directories_value = false;
            if was_grep_dir && lower_arg == "recurse" {
                self.is_recursive_grep = true;
            }
            return Ok(ArgValidationOutcome {
                force_write_operand: force_write,
                attached_short_value: None,
                treat_as_option_eq: false,
            });
        }

        // `echo` has no exec/read/write/variable-assignment options on POSIX/GNU/BSD/Bash.
        if cmd == "echo" {
            return Ok(ArgValidationOutcome::default());
        }

        // `find` uses single-dash multi-letter predicates rather than getopt_long.
        if cmd == "find" {
            if !self.find_saw_expr {
                if matches!(arg, "-P" | "--") {
                    return Ok(ArgValidationOutcome::default());
                }
                if arg.starts_with('-') || matches!(arg, "!" | "(" | ")" | ",") {
                    self.find_saw_expr = true;
                } else {
                    self.find_saw_root |= !is_glob;
                    return Ok(ArgValidationOutcome::default());
                }
            }
            if arg.starts_with('-') {
                let is_bool_pred = matches!(
                    arg,
                    "-depth"
                        | "-d"
                        | "-empty"
                        | "-readable"
                        | "-writable"
                        | "-executable"
                        | "-prune"
                        | "-print"
                        | "-print0"
                        | "-ls"
                        | "-quit"
                        | "-not"
                        | "-and"
                        | "-or"
                        | "-a"
                        | "-o"
                        | "-true"
                        | "-false"
                        | "-xdev"
                        | "-mount"
                        | "-ignore_readdir_race"
                        | "-noignore_readdir_race"
                        | "-daystart"
                        | "-noleaf"
                );
                let is_val_pred = matches!(
                    arg,
                    "-name"
                        | "-iname"
                        | "-path"
                        | "-ipath"
                        | "-wholename"
                        | "-iwholename"
                        | "-regex"
                        | "-iregex"
                        | "-regextype"
                        | "-type"
                        | "-maxdepth"
                        | "-mindepth"
                        | "-size"
                        | "-mtime"
                        | "-mmin"
                        | "-atime"
                        | "-amin"
                        | "-ctime"
                        | "-cmin"
                        | "-perm"
                        | "-links"
                        | "-inum"
                );
                if is_val_pred {
                    self.expect_option_value = true;
                    return Ok(ArgValidationOutcome::default());
                }
                if is_bool_pred {
                    return Ok(ArgValidationOutcome::default());
                }
                return Err(format!(
                    "Option/predicate '{cmd} {arg}' is not allowed in unsandboxed native shell execution."
                ));
            }
            return Ok(ArgValidationOutcome::default());
        }

        // `test` / `[` use single-dash test operators rather than getopt_long.
        if matches!(cmd, "test" | "[") {
            if arg.starts_with('-') {
                if matches!(arg, "-z" | "-n") {
                    self.expect_option_value = true;
                    return Ok(ArgValidationOutcome::default());
                }
                if matches!(
                    arg,
                    "-e" | "-f"
                        | "-d"
                        | "-r"
                        | "-w"
                        | "-x"
                        | "-s"
                        | "-L"
                        | "-h"
                        | "-b"
                        | "-c"
                        | "-p"
                        | "-S"
                        | "-u"
                        | "-g"
                        | "-k"
                        | "-O"
                        | "-G"
                        | "-t"
                        | "-a"
                        | "-o"
                        | "-eq"
                        | "-ne"
                        | "-lt"
                        | "-le"
                        | "-gt"
                        | "-ge"
                        | "-nt"
                        | "-ot"
                        | "-ef"
                ) {
                    return Ok(ArgValidationOutcome::default());
                }
                return Err(format!(
                    "Option '{cmd} {arg}' is not allowed in unsandboxed native shell execution."
                ));
            }
            return Ok(ArgValidationOutcome::default());
        }

        if !self.saw_end_of_options {
            if arg == "--" {
                self.saw_end_of_options = true;
                return Ok(ArgValidationOutcome::default());
            }

            if arg.starts_with("--") {
                let spec = audited_options_for_command(cmd);
                let (flag_name, eq_val) = match arg.split_once('=') {
                    Some((lhs, rhs)) => (lhs, Some(rhs)),
                    None => (arg, None),
                };

                if let Some(rhs) = eq_val {
                    let is_val = spec.long_val.contains(&flag_name);
                    let is_write_val = spec.long_write_val.contains(&flag_name);
                    let is_opt_val = spec.long_opt_val.contains(&flag_name);
                    if !is_val && !is_write_val && !is_opt_val {
                        return Err(format!(
                            "Option '{cmd} {arg}' is not allowed in unsandboxed native shell execution."
                        ));
                    }
                    if matches!(cmd, "grep" | "egrep" | "fgrep")
                        && flag_name == "--directories"
                        && rhs.eq_ignore_ascii_case("recurse")
                    {
                        self.is_recursive_grep = true;
                    }
                    if matches!(cmd, "grep" | "egrep" | "fgrep" | "rg") && flag_name == "--regexp" {
                        self.saw_pattern_flag = true;
                    }
                    return Ok(ArgValidationOutcome {
                        force_write_operand: is_write_val,
                        attached_short_value: None,
                        treat_as_option_eq: true,
                    });
                }

                if spec.long_bool.contains(&flag_name) || spec.long_opt_val.contains(&flag_name) {
                    if matches!(cmd, "grep" | "egrep" | "fgrep") && flag_name == "--recursive" {
                        self.is_recursive_grep = true;
                    }
                    if cmd == "rg" && flag_name == "--files" {
                        self.saw_pattern_flag = true;
                    }
                    return Ok(ArgValidationOutcome::default());
                }
                if spec.long_val.contains(&flag_name) {
                    self.expect_option_value = true;
                    if matches!(cmd, "grep" | "egrep" | "fgrep" | "rg") && flag_name == "--regexp" {
                        self.saw_pattern_flag = true;
                    }
                    if matches!(cmd, "grep" | "egrep" | "fgrep") && flag_name == "--directories" {
                        self.expect_grep_directories_value = true;
                    }
                    return Ok(ArgValidationOutcome::default());
                }
                if spec.long_write_val.contains(&flag_name) {
                    self.expect_option_value = true;
                    self.expect_write_option_value = true;
                    return Ok(ArgValidationOutcome::default());
                }
                return Err(format!(
                    "Option '{cmd} {arg}' is not allowed in unsandboxed native shell execution."
                ));
            }

            if let Some(short) = arg.strip_prefix('-')
                && !short.is_empty()
            {
                let spec = audited_options_for_command(cmd);
                if spec.allow_legacy_numeric && short.chars().all(|c| c.is_ascii_digit()) {
                    return Ok(ArgValidationOutcome::default());
                }
                if spec.allow_negative_number && is_negative_number_token(arg) {
                    self.positional_args += 1;
                    return Ok(ArgValidationOutcome::default());
                }

                let mut chars = short.chars();
                while let Some(ch) = chars.next() {
                    if spec.short_bool.contains(ch) {
                        if matches!(cmd, "grep" | "egrep" | "fgrep") && ch == 'r' {
                            self.is_recursive_grep = true;
                        }
                        continue;
                    }
                    let is_val = spec.short_val.contains(ch);
                    let is_write_val = spec.short_write_val.contains(ch);
                    if is_val || is_write_val {
                        let tail = chars.as_str();
                        if matches!(cmd, "grep" | "egrep" | "fgrep" | "rg") && ch == 'e' {
                            self.saw_pattern_flag = true;
                        }
                        if tail.is_empty() {
                            self.expect_option_value = true;
                            self.expect_write_option_value = is_write_val;
                            if matches!(cmd, "grep" | "egrep" | "fgrep") && ch == 'd' {
                                self.expect_grep_directories_value = true;
                            }
                            return Ok(ArgValidationOutcome::default());
                        }
                        if matches!(cmd, "grep" | "egrep" | "fgrep")
                            && ch == 'd'
                            && tail.eq_ignore_ascii_case("recurse")
                        {
                            self.is_recursive_grep = true;
                        }
                        return Ok(ArgValidationOutcome {
                            force_write_operand: is_write_val,
                            attached_short_value: Some(tail.to_owned()),
                            treat_as_option_eq: false,
                        });
                    }
                    return Err(format!(
                        "Option '-{ch}' in '{cmd} {arg}' is not allowed in unsandboxed native shell execution."
                    ));
                }
                return Ok(ArgValidationOutcome::default());
            }
        }

        self.positional_args += 1;
        if is_glob {
            self.glob_positional_args += 1;
        }
        Ok(ArgValidationOutcome::default())
    }

    fn uses_implicit_cwd_root(&self, cmd: &str) -> bool {
        let positional_args = self.positional_args - self.glob_positional_args;
        match cmd {
            "grep" | "egrep" | "fgrep" => {
                self.is_recursive_grep
                    && ((self.saw_pattern_flag && positional_args == 0)
                        || (!self.saw_pattern_flag && positional_args < 2))
            }
            "rg" | "ag" | "ack" => {
                (self.saw_pattern_flag && positional_args == 0)
                    || (!self.saw_pattern_flag && positional_args < 2)
            }
            "fd" => positional_args < 2,
            "find" => !self.find_saw_root,
            "ls" | "dir" | "tree" | "du" => positional_args == 0,
            _ => false,
        }
    }
}

/// Authorizes a redirection target. Bash and zsh glob it, while dash and POSIX-mode shells open
/// the word literally, so a pattern is checked both ways.
fn validate_shell_redirect_target(
    text: &str,
    has_unquoted_glob: bool,
    dir: &Path,
    ctx: &ToolExecutionContext,
    require_write: bool,
) -> Result<(), String> {
    if has_unquoted_glob && segment_has_glob_meta(text) {
        validate_shell_glob_operand(text, dir, ctx, "", require_write)?;
    }
    validate_shell_path_token(text, dir, ctx, require_write, false)?;
    Ok(())
}

/// Whether `cd` into `path` can succeed: it must be a directory the current user may search.
/// `cd` into a non-searchable directory fails and leaves the shell where it was.
fn shell_can_enter_directory(path: &Path) -> bool {
    if !std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: `c_path` is a valid NUL-terminated string that outlives the call.
        unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn merge_possible_dirs(dst: &mut Vec<PathBuf>, src: &[PathBuf]) -> Result<(), String> {
    for dir in src {
        if !dst.iter().any(|existing| existing == dir) {
            dst.push(dir.clone());
            if dst.len() > MAX_SHELL_POSSIBLE_DIRS {
                return Err(
                    "Native shell command exceeded directory-tracking complexity limit.".to_owned(),
                );
            }
        }
    }
    Ok(())
}

fn validate_native_shell_command_text(
    command: &str,
    base_dir: &Path,
    ctx: &ToolExecutionContext,
    depth: usize,
) -> Result<bool, String> {
    if depth > MAX_SHELL_RECURSION_DEPTH {
        return Err("Native shell command exceeded maximum nesting depth.".to_owned());
    }
    if command.trim().is_empty() {
        return Err("Native shell command must not be empty.".to_owned());
    }
    if command.contains('\0') {
        return Err("Native shell command contains a NUL byte.".to_owned());
    }
    if command.contains('\r') || command.contains("\\\n") {
        return Err(
            "Escaped line continuations and carriage returns are blocked in unsandboxed native shell execution."
                .to_owned(),
        );
    }
    if let Some(reason) = command_mentions_protected_credential_path(command, ctx) {
        return Err(reason);
    }
    if let Some(reason) = command_references_sensitive_provider_env(command) {
        return Err(reason);
    }

    // Every shell that could run the command must be confined, so each distinct reading of it
    // is validated on its own (with its own word count, operands and redirections).
    let mut readings: Vec<Vec<ShellToken>> = Vec::new();
    let mut mutated = false;
    for dialect in SHELL_DIALECTS {
        let tokens = tokenize_shell_command(command, dialect)?;
        if readings.contains(&tokens) {
            continue;
        }
        mutated |= validate_native_shell_tokens(&tokens, base_dir, ctx, depth)?;
        readings.push(tokens);
    }
    Ok(mutated)
}

fn validate_native_shell_tokens(
    tokens: &[ShellToken],
    base_dir: &Path,
    ctx: &ToolExecutionContext,
    depth: usize,
) -> Result<bool, String> {
    // Track the set of all working directories that could be active at this point in the command
    // (restored on `)` subshell exit, preserved across pipelines/background jobs, and unioned
    // across conditional or potentially failing `cd` branches).
    let mut possible_dirs: Vec<PathBuf> = vec![base_dir.to_path_buf()];
    let mut segment_start_dirs: Vec<PathBuf> = possible_dirs.clone();
    let mut pipeline_entry_dirs: Option<Vec<PathBuf>> = None;
    let mut subshell_stack: Vec<(Vec<PathBuf>, Option<Vec<PathBuf>>, bool)> = Vec::new();
    let mut in_conditional_chain = false;
    // Track filesystem mutations within this command so static pre-execution path authorization
    // cannot be defeated by mutating paths (`mv`, `cp`, `rm`, write redirections, nested `sh -c`)
    // before or concurrently with another command (e.g. `mv parked exposed; cat exposed/link`).
    let mut prior_cmd_mutated = false;
    let mut current_cmd_mutated = false;
    let mut saw_concurrent_operator = false;

    const POST_MUTATION_ERR: &str = "Compound commands combining filesystem mutations with subsequent commands are blocked in unsandboxed native shell execution; run mutations as separate commands or use Cowork's OS-sandboxed bash tool.";
    const CONCURRENT_MUTATION_ERR: &str = "Concurrent or pipelined commands containing filesystem mutations are blocked in unsandboxed native shell execution; run mutations as separate commands or use Cowork's OS-sandboxed bash tool.";

    let mut at_command_pos = true;
    let mut current_cmd = String::new();
    let mut expect_write_target = false;
    let mut expect_read_target = false;
    let mut expect_fd_dup_or_write = false;
    let mut expect_fd_dup_only = false;
    let mut expect_subshell_script = false;
    let mut nested_shell_got_script = false;
    let mut saw_cd_arg = false;
    let mut cd_saw_end_of_options = false;
    // Whether the current `printf` has been given its format (its first operand).
    let mut printf_saw_format = false;
    let mut cd_updated_this_cmd = false;
    // Any redirection on the current simple command; a failed redirection skips the command, so a
    // redirected `cd` may leave the shell where it started.
    let mut cmd_has_redirect = false;
    let mut option_state = SimpleCommandOptionState::default();
    let mut placed_operands: Vec<PlacedOperand> = Vec::new();

    let is_fd_dup_spec = |s: &str| -> bool {
        s == "-"
            || (!s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
            || (s.len() > 1
                && s.ends_with('-')
                && s[..s.len() - 1].chars().all(|c| c.is_ascii_digit()))
    };

    let finish_simple_command = |current_cmd: &str,
                                 saw_cd_arg: bool,
                                 nested_shell_got_script: bool,
                                 pending_redirect: bool,
                                 cmd_has_redirect: bool,
                                 in_conditional_chain: bool,
                                 option_state: &SimpleCommandOptionState,
                                 pre_command_dirs: &[PathBuf],
                                 possible_dirs: &mut Vec<PathBuf>,
                                 cd_updated_this_cmd: &mut bool|
     -> Result<(), String> {
        if pending_redirect {
            return Err("Incomplete shell redirection in native shell command.".to_owned());
        }
        if current_cmd == "cd" && !saw_cd_arg {
            // Bare `cd` jumps to `$HOME`.
            let home_canon =
                assert_read_path_allowed(&ctx.homedir, ctx).map_err(|e| e.to_string())?;
            *cd_updated_this_cmd = true;
            if in_conditional_chain || !shell_can_enter_directory(&home_canon) {
                merge_possible_dirs(possible_dirs, &[home_canon])?;
            } else {
                *possible_dirs = vec![home_canon];
            }
        }
        if current_cmd == "cd" && cmd_has_redirect {
            // The shell performs redirections before running `cd`; if one fails (missing input,
            // unwritable output), `cd` never runs and the shell stays in its prior directory.
            *cd_updated_this_cmd = true;
            merge_possible_dirs(possible_dirs, pre_command_dirs)?;
        }
        if is_nested_posix_shell(current_cmd) && !nested_shell_got_script {
            return Err(format!(
                "Nested shell '{current_cmd}' without an inline -c command is blocked in unsandboxed native shell execution."
            ));
        }
        if option_state.uses_implicit_cwd_root(current_cmd) {
            for dir in possible_dirs.iter() {
                let canonical = assert_read_path_allowed(dir, ctx).map_err(|e| e.to_string())?;
                assert_search_root_has_no_protected_descendant(&canonical, ctx)?;
            }
        }
        Ok(())
    };

    for token in tokens {
        match token {
            ShellToken::Operator(op) => {
                let op_body = op.trim_start_matches(|c: char| c.is_ascii_digit());
                if matches!(op_body, "`" | "<<" | "<<<" | "<(" | ">(") {
                    return Err(format!(
                        "Dynamic shell operator '{op}' is blocked in unsandboxed native shell execution."
                    ));
                }
                if matches!(
                    op_body,
                    ">" | ">>" | "&>" | "&>>" | ">|" | "<>" | ">&" | "<&" | "<"
                ) {
                    cmd_has_redirect = true;
                }
                if matches!(op_body, ">" | ">>" | "&>" | "&>>" | ">|" | "<>") {
                    if prior_cmd_mutated {
                        return Err(POST_MUTATION_ERR.to_owned());
                    }
                    expect_write_target = true;
                    expect_read_target = false;
                    expect_fd_dup_or_write = false;
                    expect_fd_dup_only = false;
                } else if op_body == ">&" {
                    if prior_cmd_mutated {
                        return Err(POST_MUTATION_ERR.to_owned());
                    }
                    expect_fd_dup_or_write = true;
                    expect_write_target = false;
                    expect_read_target = false;
                    expect_fd_dup_only = false;
                } else if op_body == "<&" {
                    if prior_cmd_mutated {
                        return Err(POST_MUTATION_ERR.to_owned());
                    }
                    expect_fd_dup_only = true;
                    expect_write_target = false;
                    expect_read_target = false;
                    expect_fd_dup_or_write = false;
                } else if op_body == "<" {
                    if prior_cmd_mutated {
                        return Err(POST_MUTATION_ERR.to_owned());
                    }
                    if is_nested_posix_shell(&current_cmd) {
                        return Err(format!(
                            "Feeding stdin into shell '{current_cmd}' is blocked in unsandboxed native shell execution."
                        ));
                    }
                    expect_read_target = true;
                    expect_write_target = false;
                    expect_fd_dup_or_write = false;
                    expect_fd_dup_only = false;
                } else if op == "(" {
                    if prior_cmd_mutated {
                        return Err(POST_MUTATION_ERR.to_owned());
                    }
                    if !at_command_pos {
                        return Err(
                            "Unexpected '(' subshell or function definition syntax is blocked in unsandboxed native shell execution."
                                .to_owned(),
                        );
                    }
                    subshell_stack.push((
                        possible_dirs.clone(),
                        pipeline_entry_dirs.clone(),
                        in_conditional_chain,
                    ));
                    pipeline_entry_dirs = None;
                    in_conditional_chain = false;
                    segment_start_dirs = possible_dirs.clone();
                    at_command_pos = true;
                    current_cmd.clear();
                    expect_write_target = false;
                    expect_read_target = false;
                    expect_fd_dup_or_write = false;
                    expect_fd_dup_only = false;
                    expect_subshell_script = false;
                    nested_shell_got_script = false;
                    saw_cd_arg = false;
                    cd_saw_end_of_options = false;
                    printf_saw_format = false;
                    cd_updated_this_cmd = false;
                    cmd_has_redirect = false;
                    option_state.reset();
                } else if op == ")" {
                    finish_simple_command(
                        &current_cmd,
                        saw_cd_arg,
                        nested_shell_got_script,
                        expect_write_target
                            || expect_read_target
                            || expect_fd_dup_or_write
                            || expect_fd_dup_only,
                        cmd_has_redirect,
                        in_conditional_chain,
                        &option_state,
                        &segment_start_dirs,
                        &mut possible_dirs,
                        &mut cd_updated_this_cmd,
                    )?;
                    prior_cmd_mutated |= current_cmd_mutated;
                    current_cmd_mutated = false;
                    let Some((saved_dirs, saved_pipeline_entry, saved_in_cond)) =
                        subshell_stack.pop()
                    else {
                        return Err("Unmatched ')' in native shell command.".to_owned());
                    };
                    // Exiting a subshell restores the parent shell's working directory set.
                    possible_dirs = saved_dirs;
                    pipeline_entry_dirs = saved_pipeline_entry;
                    in_conditional_chain = saved_in_cond;
                    segment_start_dirs = possible_dirs.clone();
                    at_command_pos = true;
                    current_cmd.clear();
                    expect_write_target = false;
                    expect_read_target = false;
                    expect_fd_dup_or_write = false;
                    expect_fd_dup_only = false;
                    expect_subshell_script = false;
                    nested_shell_got_script = false;
                    saw_cd_arg = false;
                    cd_saw_end_of_options = false;
                    printf_saw_format = false;
                    cd_updated_this_cmd = false;
                    cmd_has_redirect = false;
                    option_state.reset();
                } else {
                    finish_simple_command(
                        &current_cmd,
                        saw_cd_arg,
                        nested_shell_got_script,
                        expect_write_target
                            || expect_read_target
                            || expect_fd_dup_or_write
                            || expect_fd_dup_only,
                        cmd_has_redirect,
                        in_conditional_chain,
                        &option_state,
                        &segment_start_dirs,
                        &mut possible_dirs,
                        &mut cd_updated_this_cmd,
                    )?;
                    prior_cmd_mutated |= current_cmd_mutated;
                    current_cmd_mutated = false;
                    match op.as_str() {
                        "|" | "|&" => {
                            saw_concurrent_operator = true;
                            if prior_cmd_mutated {
                                return Err(CONCURRENT_MUTATION_ERR.to_owned());
                            }
                            let entry = pipeline_entry_dirs
                                .get_or_insert_with(|| segment_start_dirs.clone())
                                .clone();
                            // Pipeline stages execute in subshells in POSIX/Bash, so a `cd` in an
                            // upstream stage does not move downstream stages' working directory.
                            merge_possible_dirs(&mut possible_dirs, &entry)?;
                        }
                        "&&" => {
                            if let Some(entry) = pipeline_entry_dirs.take() {
                                merge_possible_dirs(&mut possible_dirs, &entry)?;
                            }
                            in_conditional_chain = true;
                        }
                        "||" => {
                            if cd_updated_this_cmd {
                                // If `cd` failed, the RHS of `||` executes in the pre-`cd` directory.
                                merge_possible_dirs(&mut possible_dirs, &segment_start_dirs)?;
                            }
                            if let Some(entry) = pipeline_entry_dirs.take() {
                                merge_possible_dirs(&mut possible_dirs, &entry)?;
                            }
                            in_conditional_chain = true;
                        }
                        "&" => {
                            saw_concurrent_operator = true;
                            if prior_cmd_mutated {
                                return Err(CONCURRENT_MUTATION_ERR.to_owned());
                            }
                            // Background lists run in a subshell and do not alter the parent's cwd.
                            if let Some(entry) = pipeline_entry_dirs.take() {
                                possible_dirs = entry;
                            } else {
                                possible_dirs = segment_start_dirs.clone();
                            }
                            in_conditional_chain = false;
                        }
                        _ => {
                            if let Some(entry) = pipeline_entry_dirs.take() {
                                merge_possible_dirs(&mut possible_dirs, &entry)?;
                            }
                            in_conditional_chain = false;
                        }
                    }
                    segment_start_dirs = possible_dirs.clone();
                    at_command_pos = true;
                    current_cmd.clear();
                    expect_write_target = false;
                    expect_read_target = false;
                    expect_fd_dup_or_write = false;
                    expect_fd_dup_only = false;
                    expect_subshell_script = false;
                    nested_shell_got_script = false;
                    saw_cd_arg = false;
                    cd_saw_end_of_options = false;
                    printf_saw_format = false;
                    cd_updated_this_cmd = false;
                    cmd_has_redirect = false;
                    option_state.reset();
                }
            }
            ShellToken::Word {
                text,
                quoted,
                has_unquoted_glob,
                has_unquoted_brace,
                has_unquoted_dollar,
                has_unquoted_backtick,
                tilde_expandable,
                from_brace_expansion,
            } => {
                if prior_cmd_mutated {
                    return Err(POST_MUTATION_ERR.to_owned());
                }
                if *has_unquoted_dollar || *has_unquoted_backtick {
                    return Err(
                        "Dynamic shell variable, command, or ANSI-C expansion is blocked in unsandboxed native shell execution."
                            .to_owned(),
                    );
                }
                // Defense-in-depth on unquoted/unescaped token text so quote/backslash splitting
                // (e.g. `/pr\oc/se''lf/environ` or `~/.co""work/auth/...`) cannot evade raw checks.
                if let Some(reason) = command_mentions_protected_credential_path(text, ctx) {
                    return Err(reason);
                }
                if let Some(reason) = command_references_sensitive_provider_env(text) {
                    return Err(reason);
                }
                // A quoted or escaped tilde (`'~/x'`, `\~/x`, `~"/x"`) is a literal workspace
                // name to the shell, not `$HOME`; inline `sh -c` scripts are re-tokenized below.
                if !expect_subshell_script && text.starts_with('~') && !*tilde_expandable {
                    return Err(format!(
                        "Quoted or escaped tilde path '{text}' is blocked in unsandboxed native shell execution because the shell does not expand it; write the path without quoting the leading '~/'."
                    ));
                }
                // The shell opens a command's redirections before running it, so their targets
                // resolve in the directory the command starts in (`segment_start_dirs`), not
                // one a `cd` operand earlier on the same command has already moved to.
                if (expect_fd_dup_or_write || expect_write_target || expect_read_target)
                    && *from_brace_expansion
                {
                    return Err(format!(
                        "Brace expansion in redirection target '{text}' is blocked in unsandboxed native shell execution because zsh opens every word it expands to."
                    ));
                }
                if expect_fd_dup_or_write {
                    expect_fd_dup_or_write = false;
                    if !is_fd_dup_spec(text) {
                        if !is_safe_stdio_device(text) {
                            current_cmd_mutated = true;
                            if saw_concurrent_operator {
                                return Err(CONCURRENT_MUTATION_ERR.to_owned());
                            }
                        }
                        for dir in &segment_start_dirs {
                            validate_shell_redirect_target(
                                text,
                                *has_unquoted_glob,
                                dir,
                                ctx,
                                true,
                            )?;
                        }
                    }
                    continue;
                }
                if expect_fd_dup_only {
                    expect_fd_dup_only = false;
                    if !is_fd_dup_spec(text) {
                        return Err(format!(
                            "Invalid file-descriptor redirection target '{text}' in native shell command."
                        ));
                    }
                    continue;
                }
                if expect_write_target {
                    expect_write_target = false;
                    if !is_safe_stdio_device(text) {
                        current_cmd_mutated = true;
                        if saw_concurrent_operator {
                            return Err(CONCURRENT_MUTATION_ERR.to_owned());
                        }
                    }
                    for dir in &segment_start_dirs {
                        validate_shell_redirect_target(text, *has_unquoted_glob, dir, ctx, true)?;
                    }
                    continue;
                }
                if expect_read_target {
                    expect_read_target = false;
                    for dir in &segment_start_dirs {
                        validate_shell_redirect_target(text, *has_unquoted_glob, dir, ctx, false)?;
                    }
                    continue;
                }
                if expect_subshell_script {
                    expect_subshell_script = false;
                    nested_shell_got_script = true;
                    let mut nested_mutated = false;
                    for dir in &possible_dirs {
                        if validate_native_shell_command_text(text, dir, ctx, depth + 1)? {
                            nested_mutated = true;
                        }
                    }
                    if nested_mutated {
                        current_cmd_mutated = true;
                        if saw_concurrent_operator {
                            return Err(CONCURRENT_MUTATION_ERR.to_owned());
                        }
                    }
                    continue;
                }

                if at_command_pos {
                    // Deny inline `ENV=VAL` assignments (`LD_PRELOAD=...`, `BASH_ENV=...`,
                    // `PATH=...`, or shell variables assembled to compute paths dynamically).
                    if !quoted
                        && let Some((lhs, _)) = text.split_once('=')
                        && !lhs.is_empty()
                        && lhs.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        return Err(format!(
                            "Shell environment/variable assignment '{lhs}=...' is blocked in unsandboxed native shell execution."
                        ));
                    }
                    if *has_unquoted_glob && segment_has_glob_meta(text) {
                        return Err(format!(
                            "Globbed executable path '{text}' is blocked in unsandboxed native shell execution."
                        ));
                    }
                    if (text.contains('/') || text.contains('\\'))
                        && !is_safe_system_executable_path(text)
                    {
                        return Err(format!(
                            "Executing opaque local or custom executable '{text}' is blocked in unsandboxed native shell execution."
                        ));
                    }
                    // Builtin and utility names are case-sensitive to the shell (`CD` is not
                    // `cd`), so command identity is matched exactly; other spellings are denied.
                    let base = Path::new(text)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(text)
                        .to_owned();
                    if !is_unsandboxed_allowed_command(&base) {
                        if base == "git" {
                            return Err(
                                "Command 'git' is blocked in unsandboxed native shell execution because repository metadata (.git/config, hooks, fsmonitor, diff/filter helpers) can execute arbitrary binaries outside Cowork's OS sandbox."
                                    .to_owned(),
                            );
                        }
                        return Err(format!(
                            "Command '{base}' is not allowed in unsandboxed native shell execution; use Cowork's OS-sandboxed bash tool or an audited file command instead."
                        ));
                    }
                    // A bare utility name is looked up through `PATH`, which the runtime inherits.
                    // The audit above is of the system utility of that name, not of whatever a
                    // workspace directory on `PATH` offers under it.
                    if !text.contains('/')
                        && !text.contains('\\')
                        && !is_builtin_in_every_shell(strip_executable_suffix(&base))
                    {
                        for dir in &possible_dirs {
                            refuse_workspace_shadowed_command(text, dir, ctx)?;
                        }
                    }
                    // From here on the command is known by the utility it names, so `cp.exe`
                    // gets the same mutation, option and operand rules as `cp`.
                    let base = strip_executable_suffix(&base).to_owned();
                    // Only the bare word is the shell builtin. A path-qualified or suffixed `cd`
                    // (`/bin/cd`, `cd.exe`) is a separate program that cannot change the shell's
                    // directory, so tracking it as a directory change would check the operands
                    // that follow against the wrong directory.
                    if base == "cd" && text != "cd" {
                        return Err(format!(
                            "'{text}' is blocked in unsandboxed native shell execution because only the bare 'cd' builtin changes the shell's directory."
                        ));
                    }
                    if is_mutating_shell_command(&base) {
                        current_cmd_mutated = true;
                        if saw_concurrent_operator {
                            return Err(CONCURRENT_MUTATION_ERR.to_owned());
                        }
                    }
                    current_cmd = base;
                    at_command_pos = false;
                    nested_shell_got_script = false;
                    saw_cd_arg = false;
                    cd_saw_end_of_options = false;
                    printf_saw_format = false;
                    cd_updated_this_cmd = false;
                    option_state.reset();
                    placed_operands.clear();
                    continue;
                }

                if is_nested_posix_shell(&current_cmd) {
                    if !nested_shell_got_script && text == "-c" {
                        expect_subshell_script = true;
                        continue;
                    }
                    return Err(format!(
                        "Shell '{current_cmd}' only permits a single validated '-c' inline command in unsandboxed native shell execution."
                    ));
                }

                // Bash tilde-expands the value of an assignment-shaped argument (`a=~/x`,
                // `a=x:~/y`); the validator does not model that, so it fails closed.
                if let Some((lhs, rhs)) = text.split_once('=')
                    && !lhs.is_empty()
                    && !lhs.starts_with(|c: char| c.is_ascii_digit())
                    && lhs.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && rhs.split(':').any(|part| part.starts_with('~'))
                {
                    return Err(format!(
                        "Tilde in assignment-shaped argument '{text}' is blocked in unsandboxed native shell execution because the shell may expand it."
                    ));
                }

                if current_cmd == "printf" {
                    // Bash and zsh `printf` write to shell variables: `%n` stores a count in
                    // the variable its argument names, so `printf %n CDPATH` (or `PATH`,
                    // `HOME`) changes where every later word of the command points.
                    if printf_text_has_assigning_conversion(text) {
                        return Err(format!(
                            "'printf' argument '{text}' is blocked in unsandboxed native shell execution because a '%n' conversion assigns to a shell variable."
                        ));
                    }
                    // The format is the first operand. It has to be the word as written: a glob
                    // or brace could expand to a file named `%n`, or to nothing, which makes
                    // the next word the format.
                    if !printf_saw_format && text != "--" {
                        if (*has_unquoted_glob && segment_has_glob_meta(text))
                            || (*has_unquoted_brace && text.contains('{') && text.contains('}'))
                        {
                            return Err(format!(
                                "Dynamic glob/brace 'printf' format '{text}' is blocked in unsandboxed native shell execution."
                            ));
                        }
                        printf_saw_format = true;
                    }
                }

                if current_cmd == "cd" {
                    if !saw_cd_arg
                        && !cd_saw_end_of_options
                        && matches!(text.as_str(), "--" | "-L" | "-P")
                    {
                        cd_saw_end_of_options = text == "--";
                        continue;
                    }
                    // Bash rejects a second operand ("too many arguments") and stays put, while
                    // zsh treats `cd old new` as a substitution in `$PWD`.
                    if saw_cd_arg {
                        return Err(
                            "'cd' with more than one directory operand is blocked in unsandboxed native shell execution."
                                .to_owned(),
                        );
                    }
                    saw_cd_arg = true;
                    if text == "-" {
                        return Err(
                            "Dynamic 'cd -' is blocked in unsandboxed native shell execution."
                                .to_owned(),
                        );
                    }
                    // Other options (`-e`, `-@`, bundles, invalid flags that make `cd` fail) and
                    // zsh directory-stack operands (`+N`, `-N`) cannot be modeled.
                    if text.starts_with('-') || text.starts_with('+') {
                        return Err(format!(
                            "'cd' option or directory-stack operand '{text}' is blocked in unsandboxed native shell execution."
                        ));
                    }
                    if text.split('/').any(|component| component == "..") {
                        return Err(
                            "Parent-directory 'cd ..' navigation is blocked in unsandboxed native shell execution because logical symlink-aware cwd semantics cannot be validated safely."
                                .to_owned(),
                        );
                    }
                    if (*has_unquoted_glob && segment_has_glob_meta(text))
                        || (*has_unquoted_brace && text.contains('{') && text.contains('}'))
                    {
                        return Err(format!(
                            "Dynamic glob/brace 'cd' target '{text}' is blocked in unsandboxed native shell execution."
                        ));
                    }
                    // Bash `cdable_vars` and zsh `CDABLE_VARS` read a relative operand that is not
                    // a directory as the name of a variable or named directory (`cd HOME`).
                    if !text.starts_with('/') && !*tilde_expandable {
                        for dir in &possible_dirs {
                            let target = exact_lexical_path(text, dir)?;
                            if !std::fs::metadata(&target).is_ok_and(|m| m.is_dir()) {
                                return Err(format!(
                                    "'cd {text}' is blocked in unsandboxed native shell execution because '{text}' is not an existing directory and shells with cdable_vars change into the value of a variable or named directory of that name instead."
                                ));
                            }
                        }
                    }
                    let mut next_dirs = Vec::new();
                    if in_conditional_chain {
                        merge_possible_dirs(&mut next_dirs, &possible_dirs)?;
                    }
                    for dir in &possible_dirs {
                        if let Some(resolved) =
                            validate_shell_path_token(text, dir, ctx, false, false)?
                        {
                            merge_possible_dirs(&mut next_dirs, std::slice::from_ref(&resolved))?;
                            // If the target directory does not exist (or isn't a searchable dir),
                            // `cd` fails at runtime and leaves the shell in `dir`.
                            if !shell_can_enter_directory(&resolved) {
                                merge_possible_dirs(&mut next_dirs, std::slice::from_ref(dir))?;
                            }
                        } else {
                            merge_possible_dirs(&mut next_dirs, std::slice::from_ref(dir))?;
                        }
                    }
                    possible_dirs = next_dirs;
                    cd_updated_this_cmd = true;
                    continue;
                }

                // Enforce the strict audited option allowlist for allowlisted utilities (rejecting
                // GNU getopt_long abbreviated unsafe flags and unreviewed options) and update
                // implicit-cwd search tracking in lockstep.
                let lower_arg = text.to_ascii_lowercase();
                let options_ended = option_state.saw_end_of_options;
                let operand_seen = option_state.positional_args > 0;
                let arg_outcome = option_state.validate_and_observe(
                    &current_cmd,
                    text,
                    &lower_arg,
                    *has_unquoted_glob && segment_has_glob_meta(text),
                )?;

                let is_mut = is_mutating_shell_command(&current_cmd);

                // GNU utilities read options anywhere, but BSD/macOS ones (and GNU ones under
                // `POSIXLY_CORRECT`) stop at the first operand: there `cp a -tdir` copies to a file
                // named `-tdir`. After an operand an option-looking word is authorized both ways.
                let maybe_operand = operand_seen && !options_ended && text.starts_with('-');
                if maybe_operand
                    && (arg_outcome.treat_as_option_eq
                        || arg_outcome.attached_short_value.is_some())
                {
                    for dir in &possible_dirs {
                        validate_shell_operand_candidate(
                            text,
                            *has_unquoted_glob,
                            *has_unquoted_brace,
                            dir,
                            ctx,
                            &current_cmd,
                            is_mut,
                            arg_outcome.force_write_operand,
                        )?;
                    }
                    record_placed_operand(
                        &mut placed_operands,
                        &current_cmd,
                        text,
                        *has_unquoted_glob,
                        *has_unquoted_brace,
                        false,
                        &possible_dirs,
                        ctx,
                    )?;
                }

                // Inspect `key=value` arguments (e.g. `--target-directory=.git/hooks`, `of=/dev/sda`).
                if arg_outcome.treat_as_option_eq
                    && let Some((_, rhs)) = text.split_once('=')
                {
                    if rhs.starts_with('~') {
                        return Err(format!(
                            "Tilde in option value '{text}' is blocked in unsandboxed native shell execution because the shell does not expand it there."
                        ));
                    }
                    for dir in &possible_dirs {
                        validate_shell_operand_candidate(
                            rhs,
                            *has_unquoted_glob,
                            *has_unquoted_brace,
                            dir,
                            ctx,
                            &current_cmd,
                            is_mut,
                            arg_outcome.force_write_operand,
                        )?;
                    }
                    // `--target-directory=DIR` names the destination as an option value.
                    record_placed_operand(
                        &mut placed_operands,
                        &current_cmd,
                        rhs,
                        *has_unquoted_glob,
                        *has_unquoted_brace,
                        arg_outcome.force_write_operand,
                        &possible_dirs,
                        ctx,
                    )?;
                    continue;
                }

                // Inspect attached short-flag value operands (e.g. `cp -t.git/hooks evil`).
                if let Some(attached) = arg_outcome.attached_short_value.as_deref() {
                    if attached.starts_with('~') {
                        return Err(format!(
                            "Tilde in option value '{text}' is blocked in unsandboxed native shell execution because the shell does not expand it there."
                        ));
                    }
                    if arg_outcome.force_write_operand
                        || looks_like_filesystem_path(attached)
                        || attached.contains('/')
                        || attached.contains('\\')
                    {
                        for dir in &possible_dirs {
                            validate_shell_operand_candidate(
                                attached,
                                *has_unquoted_glob,
                                *has_unquoted_brace,
                                dir,
                                ctx,
                                &current_cmd,
                                is_mut,
                                arg_outcome.force_write_operand,
                            )?;
                        }
                    }
                    // `-tDIR` names the destination as an attached option value.
                    record_placed_operand(
                        &mut placed_operands,
                        &current_cmd,
                        attached,
                        *has_unquoted_glob,
                        *has_unquoted_brace,
                        arg_outcome.force_write_operand,
                        &possible_dirs,
                        ctx,
                    )?;
                    continue;
                }

                // Inspect both explicit path tokens and relative file/symlink/glob operands
                // verbatim (none of the audited allowlisted utilities strip leading `@` from file
                // operands, so `@credential-link` must be authorized literally).
                for dir in &possible_dirs {
                    validate_shell_operand_candidate(
                        text,
                        *has_unquoted_glob,
                        *has_unquoted_brace,
                        dir,
                        ctx,
                        &current_cmd,
                        is_mut,
                        arg_outcome.force_write_operand,
                    )?;
                }
                if options_ended || maybe_operand || !text.starts_with('-') {
                    record_placed_operand(
                        &mut placed_operands,
                        &current_cmd,
                        text,
                        *has_unquoted_glob,
                        *has_unquoted_brace,
                        arg_outcome.force_write_operand,
                        &possible_dirs,
                        ctx,
                    )?;
                }
            }
        }
    }

    finish_simple_command(
        &current_cmd,
        saw_cd_arg,
        nested_shell_got_script,
        expect_write_target || expect_read_target || expect_fd_dup_or_write || expect_fd_dup_only,
        cmd_has_redirect,
        in_conditional_chain,
        &option_state,
        &segment_start_dirs,
        &mut possible_dirs,
        &mut cd_updated_this_cmd,
    )?;
    if !subshell_stack.is_empty() {
        return Err("Unclosed '(' subshell in native shell command.".to_owned());
    }
    let mutated = prior_cmd_mutated || current_cmd_mutated;
    if saw_concurrent_operator && mutated {
        return Err(CONCURRENT_MUTATION_ERR.to_owned());
    }

    Ok(mutated)
}

fn truncate_summary(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= MAX_PROMPT_SUMMARY_CHARS {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed
        .chars()
        .take(MAX_PROMPT_SUMMARY_CHARS.saturating_sub(1))
        .collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    use cowork_config::ProviderName;
    use serde_json::json;

    fn test_ctx() -> (tempfile::TempDir, ToolExecutionContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let ws = root.join("ws");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        let ctx = ToolExecutionContext::new_for_tests(home, ws, ProviderName::ClaudeSdk, "m");
        (dir, ctx)
    }

    #[tokio::test]
    async fn mcp_prefix_matching_is_case_insensitive_and_rejects_ambiguous_single_underscore() {
        let (_dir, mut ctx) = test_ctx();
        ctx.allowed_mcp_servers = Some(BTreeSet::from(["foo".to_owned()]));

        // Uppercase `MCP__` must not fall through to `input.server`.
        assert!(
            validate_native_runtime_approval(
                "claude/can_use_tool",
                &json!({ "tool_name": "MCP__forbidden__op", "input": { "server": "foo" } }),
                &ctx,
            )
            .await
            .is_err()
        );
        assert!(
            validate_native_runtime_approval(
                "claude/can_use_tool",
                &json!({ "tool_name": "MCP____op", "input": { "server": "foo" } }),
                &ctx,
            )
            .await
            .is_err()
        );
        assert!(
            validate_native_runtime_approval(
                "claude/can_use_tool",
                &json!({ "tool_name": "MCP__foo__bar_delete", "input": {} }),
                &ctx,
            )
            .await
            .is_ok()
        );

        // Single-underscore `mcp_<rest>` with multiple `_` or no `_` fails closed even with `input.server`.
        for tool in [
            "mcp_foo_bar_delete",
            "MCP_foo_bar_delete",
            "mcp_foo",
            "mcp_foo__bar",
            "MCP_forbidden_op",
        ] {
            assert!(
                validate_native_runtime_approval(
                    "claude/can_use_tool",
                    &json!({ "tool_name": tool, "input": { "server": "foo" } }),
                    &ctx,
                )
                .await
                .is_err(),
                "{tool} must be rejected when allowed_mcp_servers is ['foo']"
            );
        }

        // Unambiguous single-underscore `mcp_<server>_<tool>` matches exact server only.
        assert!(
            validate_native_runtime_approval(
                "claude/can_use_tool",
                &json!({ "tool_name": "mcp_foo_delete", "input": {} }),
                &ctx,
            )
            .await
            .is_ok()
        );
        assert!(
            validate_native_runtime_approval(
                "claude/can_use_tool",
                &json!({ "tool_name": "MCP_foo_delete", "input": {} }),
                &ctx,
            )
            .await
            .is_ok()
        );
    }

    #[tokio::test]
    async fn acp_fetch_kind_overrides_non_search_titles_and_url_bearing_web_search() {
        let (_dir, ctx) = test_ctx();
        let workspace_file = ctx.working_directory.join("ok.txt");
        std::fs::write(&workspace_file, "hi").unwrap();

        for params in [
            json!({
                "toolCall": {
                    "title": "TodoWrite",
                    "kind": "fetch",
                    "rawInput": { "url": "http://169.254.169.254/latest/meta-data/" }
                }
            }),
            json!({
                "toolCall": {
                    "toolName": "read_file",
                    "kind": "fetch",
                    "rawInput": { "file_path": workspace_file.to_string_lossy() }
                }
            }),
            json!({
                "toolCall": {
                    "toolName": "web_search",
                    "kind": "fetch",
                    "rawInput": { "query": "rust", "url": "https://example.com" }
                }
            }),
            json!({
                "toolCall": {
                    "toolName": "web_search",
                    "kind": "fetch",
                    "rawInput": { "target_url": "http://127.0.0.1:7337" }
                }
            }),
        ] {
            assert!(
                validate_native_runtime_approval("session/request_permission", &params, &ctx)
                    .await
                    .is_err(),
                "ACP fetch request must be rejected as WebFetch: {params}"
            );
        }

        assert!(
            validate_native_runtime_approval(
                "session/request_permission",
                &json!({
                    "toolCall": {
                        "toolName": "web_search",
                        "kind": "fetch",
                        "rawInput": { "query": "rust lang" }
                    }
                }),
                &ctx,
            )
            .await
            .is_ok()
        );
    }

    #[tokio::test]
    async fn acp_explicit_tool_name_takes_precedence_over_tool_call_title() {
        let (_dir, ctx) = test_ctx();
        let workspace_file = ctx.working_directory.join("ok.txt");
        std::fs::write(&workspace_file, "hi").unwrap();

        // `params.toolName` must win over `toolCall.title` ("read_file").
        let params = json!({
            "toolCall": {
                "title": "read_file",
                "kind": "other",
                "rawInput": { "file_path": workspace_file.to_string_lossy() }
            },
            "toolName": "read_url_content"
        });
        assert!(
            validate_native_runtime_approval("session/request_permission", &params, &ctx)
                .await
                .is_err()
        );

        // `toolCall.tool_name` must also win over `toolCall.title`.
        let params = json!({
            "toolCall": {
                "tool_name": "read_url_content",
                "title": "read_file",
                "rawInput": { "file_path": workspace_file.to_string_lossy() }
            }
        });
        assert!(
            validate_native_runtime_approval("session/request_permission", &params, &ctx)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn grep_dereference_recursive_flag_is_rejected() {
        let (_dir, ctx) = test_ctx();
        std::fs::write(ctx.working_directory.join("ok.txt"), "hi").unwrap();
        for cmd in [
            "grep -R hi ok.txt",
            "egrep -R hi ok.txt",
            "fgrep -R hi ok.txt",
        ] {
            assert!(
                validate_native_runtime_approval(
                    "claude/can_use_tool",
                    &json!({ "tool_name": "Bash", "input": { "command": cmd } }),
                    &ctx,
                )
                .await
                .is_err(),
                "{cmd} must be rejected"
            );
        }
    }

    #[tokio::test]
    async fn shell_control_validates_alias_keys_types_cwd_and_previews_input() {
        let (dir, ctx) = test_ctx();
        let outside = dir.path().canonicalize().unwrap().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(ctx.working_directory.join("ok.txt"), "hi").unwrap();

        let bad_cmd = "grep -R hi ok.txt";
        for key in [
            "input",
            "Input",
            "text",
            "Text",
            "command",
            "Command",
            "CommandLine",
            "data",
            "stdin",
        ] {
            let mut obj = Map::new();
            obj.insert(key.to_owned(), Value::String(bad_cmd.to_owned()));
            assert!(
                validate_native_runtime_approval(
                    "claude/can_use_tool",
                    &json!({ "tool_name": "send_command_input", "input": obj }),
                    &ctx,
                )
                .await
                .is_err(),
                "alias key {key} must be validated"
            );

            let mut non_str = Map::new();
            non_str.insert(key.to_owned(), json!(123));
            assert!(
                validate_native_runtime_approval(
                    "claude/can_use_tool",
                    &json!({ "tool_name": "send_command_input", "input": non_str }),
                    &ctx,
                )
                .await
                .is_err(),
                "non-string alias key {key} must be rejected"
            );
        }

        // Outside-workspace cwd must be rejected.
        assert!(
            validate_native_runtime_approval(
                "claude/can_use_tool",
                &json!({
                    "tool_name": "send_command_input",
                    "input": { "Input": "pwd", "cwd": outside.to_string_lossy() }
                }),
                &ctx,
            )
            .await
            .is_err()
        );

        // Null is ignored and valid input produces a truncated preview in command and detail.
        let long_cmd = format!("grep {} ok.txt", "a".repeat(300));
        let expected_preview = truncate_summary(&long_cmd);
        let req = validate_native_runtime_approval(
            "claude/can_use_tool",
            &json!({
                "tool_name": "send_command_input",
                "input": { "CommandId": "cmd-1", "input": null, "Input": long_cmd }
            }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(req.command.contains(&expected_preview), "{}", req.command);
        assert!(
            req.detail
                .as_deref()
                .is_some_and(|d| d.contains(&expected_preview)),
            "{:?}",
            req.detail
        );
    }
}
