use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use cowork_inference::ToolResultPart;
use cowork_sandbox::SandboxPolicy;
use serde_json::{Map, Value, json};

use crate::context::{
    ToolError, ToolExecutionContext, ToolOutput, ToolResult, assert_spill_path_allowed,
};
use crate::fs_tools::is_symlink_open_error;

pub const DEFAULT_TOOL_OUTPUT_OVERFLOW_CHARS: usize = 25_000;
pub const TOOL_OUTPUT_PREVIEW_CHARS: usize = 5_000;
/// Tool name the spill reports to the task-mutation lock check (TS
/// `assertCanMutate("toolOutputOverflow")`).
const SPILL_MUTATION_TOOL_NAME: &str = "toolOutputOverflow";

pub fn is_overflow_exempt_tool(tool_name: &str, inner_called_tool: Option<&str>) -> bool {
    const EXEMPT: &[&str] = &[
        "read",
        "html_render",
        "html_preview",
        "skill",
        "toolSearch",
        "spawnAgent",
        "listAgents",
        "sendAgentInput",
        "waitForAgent",
        "inspectAgent",
        "resumeAgent",
        "closeAgent",
    ];
    // An MCP server's skill tools return a skill's instructions and files, like `skill` and
    // `read` do, and have no way to return the rest of a cut-off result.
    let exempt = |name: &str| EXEMPT.contains(&name) || cowork_mcp::is_mcp_skill_content_tool(name);
    if exempt(tool_name) {
        return true;
    }
    match (tool_name, inner_called_tool) {
        ("toolCall", Some(inner)) => exempt(inner),
        ("mcpCall", Some(inner)) => cowork_mcp::is_mcp_skill_content_tool(inner),
        _ => false,
    }
}

/// The tool a wrapper call runs, read from the wrapper's own arguments: `toolCall`'s `name`, or
/// `mcpCall`'s `tool` (`name` is accepted as an alias, as the tool itself does). `None` for any
/// other tool. Pass it to [`maybe_spill_tool_output_with_inner`] so a wrapped exempt tool stays
/// exempt.
pub fn wrapped_tool_name<'a>(
    tool_name: &str,
    arguments: &'a Map<String, Value>,
) -> Option<&'a str> {
    let key = |k: &str| arguments.get(k).and_then(Value::as_str).map(str::trim);
    match tool_name {
        "toolCall" => key("name"),
        "mcpCall" => key("tool").or_else(|| key("name")),
        _ => None,
    }
}

fn sanitize_filename_segment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "item".to_owned()
    } else {
        cleaned
    }
}

fn slice_char_boundary(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => &s[..byte_idx],
        None => s,
    }
}

/// Ensures `dir` is a real (non-symlink) directory, creating it when missing. Returns whether
/// this call created it, so a later failure can remove it again.
fn ensure_non_symlink_private_dir(dir: &Path) -> Result<bool, String> {
    let mut created = false;
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Refusing to use symlinked scratchpad directory: {}",
                    dir.display()
                ));
            }
            if !meta.is_dir() {
                return Err(format!(
                    "Scratchpad path exists and is not a directory: {}",
                    dir.display()
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(dir).map_err(|e| e.to_string())?;
            created = true;
        }
        Err(err) => return Err(err.to_string()),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(created)
}

/// Why a spill was not written to disk.
enum SpillFailure {
    /// The turn may not write and read the spill file (TS `assertCanSpill` threw).
    PolicyDenied,
    /// Refused because a scratchpad path component is a symlink.
    Symlink(String),
    /// The task-mutation lock is held (TS `assertCanMutate("toolOutputOverflow")` threw), e.g.
    /// a `createTask` in the same batch locked the source chat before this result finalized.
    TaskLocked(String),
    /// Any other I/O failure.
    Io,
}

/// TS `maybeSpillToolOutputToWorkspace` write sequence: authorize the concrete spill file and
/// check the task-mutation lock before creating any directory, re-check both once the
/// directories exist and before writing, and remove directories this call created if a later
/// step fails.
fn write_spill_file(
    ctx: &ToolExecutionContext,
    target: &Path,
    contents: &str,
) -> Result<PathBuf, SpillFailure> {
    let scratchpad_dir = target.parent().ok_or(SpillFailure::Io)?;
    let cowork_dir = scratchpad_dir.parent().ok_or(SpillFailure::Io)?;
    let authorize = || {
        assert_spill_path_allowed(target, ctx)
            .map(|_| ())
            .map_err(|_| SpillFailure::PolicyDenied)
    };
    // Ordinary tool batches execute every call before finalizing results, so a `createTask`
    // later in the batch can lock the workspace before this spill runs; the dispatch-time
    // check is stale by now.
    let assert_can_mutate = || {
        ctx.check_before_tool_invocation(SPILL_MUTATION_TOOL_NAME)
            .map_err(|err| SpillFailure::TaskLocked(err.to_string()))
    };
    let classify = |err: String| {
        if err.contains("symlink") {
            SpillFailure::Symlink(err)
        } else {
            SpillFailure::Io
        }
    };

    authorize()?;
    assert_can_mutate()?;
    let mut created: Vec<&Path> = Vec::new();
    let result = (|| -> Result<(), SpillFailure> {
        for dir in [cowork_dir, scratchpad_dir] {
            if ensure_non_symlink_private_dir(dir).map_err(classify)? {
                created.push(dir);
            }
        }
        assert_can_mutate()?;
        authorize()?;
        if let Ok(meta) = fs::symlink_metadata(target)
            && meta.file_type().is_symlink()
        {
            return Err(SpillFailure::Symlink(
                "Refusing to overwrite symlink in scratchpad".to_owned(),
            ));
        }
        let mut opts = OpenOptions::new();
        opts.write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut f = opts.open(target).map_err(|err| {
            if is_symlink_open_error(&err) {
                SpillFailure::Symlink("Refusing to overwrite symlink in scratchpad".to_owned())
            } else {
                SpillFailure::Io
            }
        })?;
        let meta = f.metadata().map_err(|_| SpillFailure::Io)?;
        if !meta.is_file() {
            return Err(SpillFailure::Io);
        }
        f.set_len(0).map_err(|_| SpillFailure::Io)?;
        f.write_all(contents.as_bytes())
            .map_err(|_| SpillFailure::Io)
    })();
    if let Err(err) = result {
        for dir in created.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
        return Err(err);
    }
    Ok(target.to_path_buf())
}

/// Spills an oversized tool result to `<workspace>/.cowork/.cowork-scratchpad/` when the turn
/// described by `ctx` may write and read that concrete file (see
/// [`assert_spill_path_allowed`]); otherwise returns an inline truncated preview.
pub fn maybe_spill_tool_output(
    tool_name: &str,
    call_id: &str,
    output: ToolOutput,
    ctx: &ToolExecutionContext,
    threshold_chars: Option<usize>,
) -> ToolResult<ToolOutput> {
    maybe_spill_tool_output_with_inner(tool_name, None, call_id, output, ctx, threshold_chars)
}

pub fn maybe_spill_tool_output_with_inner(
    tool_name: &str,
    inner_tool_name: Option<&str>,
    call_id: &str,
    output: ToolOutput,
    ctx: &ToolExecutionContext,
    threshold_chars: Option<usize>,
) -> ToolResult<ToolOutput> {
    let Some(threshold) = threshold_chars else {
        return Ok(output);
    };
    // Keep native Code Mode images paired with their captions. Ordinary JSON/text
    // results, unlike data exchanged inside the VM, follow the model-facing spill policy.
    if threshold == 0
        || is_overflow_exempt_tool(tool_name, inner_tool_name)
        || (matches!(tool_name, "codeMode" | "codeModeWait") && output.contains_media())
    {
        return Ok(output);
    }
    // Media is never spilled. The text beside it (an MCP tool's text blocks and
    // `structuredContent`) is bounded like any other result, and the media is kept after the
    // overflow notice.
    let media: Option<Vec<ToolResultPart>> = match &output {
        ToolOutput::Content(parts) if output.contains_media() => Some(
            parts
                .iter()
                .filter(|p| matches!(p, ToolResultPart::Media { .. }))
                .cloned()
                .collect(),
        ),
        _ => None,
    };
    let overflowed = move |notice: Value| match media {
        Some(media) => ToolOutput::Content(
            std::iter::once(ToolResultPart::Text {
                text: notice.to_string(),
            })
            .chain(media)
            .collect(),
        ),
        None => ToolOutput::Json(notice),
    };

    let (serialized, ext) = match &output {
        ToolOutput::Text(s) => (s.clone(), "txt"),
        ToolOutput::Json(v) => (
            serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string()),
            "json",
        ),
        ToolOutput::Content(parts) => {
            let Some(txt) = output.as_text() else {
                return Ok(ToolOutput::Content(parts.clone()));
            };
            (txt, "txt")
        }
    };

    let char_count = serialized.chars().count();
    if char_count <= threshold {
        return Ok(output);
    }

    let preview = slice_char_boundary(&serialized, TOOL_OUTPUT_PREVIEW_CHARS);
    let can_write_workspace = !ctx.read_only_role
        && matches!(
            ctx.sandbox_policy,
            SandboxPolicy::WorkspaceWrite { .. } | SandboxPolicy::DangerFullAccess { .. }
        );

    let mut hint = format!(
        "Output exceeded {threshold} chars and workspace scratchpad is read-only; narrow your query or filter output."
    );
    if can_write_workspace {
        let file_name = format!(
            "{}-{}.{ext}",
            sanitize_filename_segment(inner_tool_name.unwrap_or(tool_name)),
            sanitize_filename_segment(call_id)
        );
        let target = ctx
            .working_directory
            .join(".cowork")
            .join(".cowork-scratchpad")
            .join(file_name);

        match write_spill_file(ctx, &target, &serialized) {
            Ok(spilled_path) => {
                let total_lines = serialized.lines().count();
                return Ok(overflowed(json!({
                    "overflow": true,
                    "tool": inner_tool_name.unwrap_or(tool_name),
                    "totalChars": char_count,
                    "totalLines": total_lines,
                    "filePath": spilled_path.to_string_lossy(),
                    "preview": preview,
                    "hint": format!(
                        "Output exceeded {threshold} chars and was saved to {}. Use `read` (with offset/limit) or `grep` on that filePath to inspect specific sections.",
                        spilled_path.display()
                    )
                })));
            }
            Err(SpillFailure::Symlink(err)) => {
                return Err(ToolError::PathDenied(err));
            }
            Err(SpillFailure::PolicyDenied) => {
                // TS `assertCanSpill` denial: truncate inline instead of writing outside the
                // turn's authorized write scope (e.g. a child scoped by `targetPaths`).
                hint = format!(
                    "Tool output truncated ({char_count} chars). Full output was not saved because this turn cannot write and read the spill file; narrow your query or filter output."
                );
            }
            Err(SpillFailure::TaskLocked(reason)) => {
                // Never write into a workspace whose task-mutation lock is held: truncate
                // inline instead of spilling.
                hint = format!(
                    "Tool output truncated ({char_count} chars). Full output was not saved because the workspace is locked for task mutation ({reason}); narrow your query or filter output."
                );
            }
            Err(SpillFailure::Io) => {
                // Fall through to the inline truncation fallback.
            }
        }
    }

    Ok(overflowed(json!({
        "overflow": true,
        "spilledToDisk": false,
        "tool": inner_tool_name.unwrap_or(tool_name),
        "totalChars": char_count,
        "preview": preview,
        "hint": hint
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cowork_config::ProviderName;

    fn test_ctx() -> (tempfile::TempDir, ToolExecutionContext) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let ws = tmp.path().join("ws");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&ws).unwrap();
        let ws_canon = fs::canonicalize(&ws).unwrap();
        let mut ctx = ToolExecutionContext::new_for_tests(
            fs::canonicalize(&home).unwrap(),
            ws_canon.clone(),
            ProviderName::Openai,
            "gpt-5.4",
        );
        ctx.sandbox_policy = SandboxPolicy::WorkspaceWrite {
            writable_roots: vec![ws_canon],
            writable_root_kinds: Default::default(),
            network: false,
        };
        (tmp, ctx)
    }

    #[test]
    fn write_spill_file_truncates_existing_regular_file_without_leaving_tail() {
        let (_tmp, ctx) = test_ctx();
        let target = ctx
            .working_directory
            .join(".cowork")
            .join(".cowork-scratchpad")
            .join("spill.txt");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, "much longer previous contents").unwrap();

        assert!(write_spill_file(&ctx, &target, "short").is_ok());
        assert_eq!(fs::read_to_string(&target).unwrap(), "short");
    }

    #[cfg(unix)]
    #[test]
    fn write_spill_file_refuses_symlinks_and_fifos_without_blocking() {
        use std::ffi::CString;
        use std::io::Read;
        use std::os::unix::fs::OpenOptionsExt;

        let (_tmp, ctx) = test_ctx();
        let scratch = ctx
            .working_directory
            .join(".cowork")
            .join(".cowork-scratchpad");
        fs::create_dir_all(&scratch).unwrap();

        let outside = ctx.working_directory.join("target.txt");
        fs::write(&outside, "keep").unwrap();
        let link = scratch.join("link.txt");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(matches!(
            write_spill_file(&ctx, &link, "overwrite"),
            Err(SpillFailure::Symlink(_))
        ));
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep");

        let fifo = scratch.join("pipe.txt");
        let c_fifo = CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `c_fifo` is a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
        // Without a reader, O_NONBLOCK returns ENXIO immediately.
        assert!(matches!(
            write_spill_file(&ctx, &fifo, "payload"),
            Err(SpillFailure::Io)
        ));
        // With a non-blocking reader, open succeeds and `f.metadata()?.is_file()` rejects it
        // without writing any bytes.
        let mut reader = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
            .unwrap();
        assert!(matches!(
            write_spill_file(&ctx, &fifo, "payload"),
            Err(SpillFailure::Io)
        ));
        let mut buf = [0u8; 16];
        let bytes_read = match reader.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => 0,
            Err(e) => panic!("unexpected FIFO read error: {e}"),
        };
        assert_eq!(bytes_read, 0);
    }
}
