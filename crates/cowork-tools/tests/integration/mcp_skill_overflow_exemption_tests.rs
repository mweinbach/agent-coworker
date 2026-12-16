//! An MCP server's `mcp_skill_load` and `mcp_skill_read_file` results are a skill's instructions
//! and files. Neither tool takes an offset, and a read-only session cannot spill to disk, so a
//! cut-off result would leave the rest of an approved skill out of reach. Both stay inline
//! however the model reaches them: called directly, through `mcpCall`, or through `toolCall`.
//! Every other MCP tool is still bounded.

use std::fs;
use std::path::PathBuf;

use cowork_config::ProviderName;
use cowork_sandbox::SandboxPolicy;
use cowork_tools::overflow::{maybe_spill_tool_output_with_inner, wrapped_tool_name};
use cowork_tools::{
    DEFAULT_TOOL_OUTPUT_OVERFLOW_CHARS, TOOL_OUTPUT_PREVIEW_CHARS, ToolExecutionContext,
    ToolOutput, is_overflow_exempt_tool,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

const SKILL_LOAD: &str = "mcp__docs_server__mcp_skill_load";
const SKILL_READ_FILE: &str = "mcp__docs_server__mcp_skill_read_file";

/// A session that cannot spill: an oversized result is cut to the preview.
fn read_only_ctx() -> (PathBuf, ToolExecutionContext) {
    let base = if cfg!(target_os = "macos") {
        PathBuf::from("/private/tmp")
    } else {
        std::env::temp_dir()
    }
    .join(format!("cowork-mcp-skill-overflow-{}", Uuid::new_v4()));
    let home = base.join("home");
    let ws = base.join("workspace");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();
    let mut ctx = ToolExecutionContext::new_for_tests(
        fs::canonicalize(home).unwrap(),
        fs::canonicalize(ws).unwrap(),
        ProviderName::Openai,
        "gpt-5.4",
    );
    ctx.sandbox_policy = SandboxPolicy::ReadOnly { network: false };
    (base, ctx)
}

fn skill_text() -> String {
    let text = "Step: follow the checklist exactly.\n".repeat(1_000);
    assert!(text.chars().count() > DEFAULT_TOOL_OUTPUT_OVERFLOW_CHARS);
    text
}

fn finalize(tool: &str, inner: Option<&str>, text: &str, ctx: &ToolExecutionContext) -> ToolOutput {
    maybe_spill_tool_output_with_inner(
        tool,
        inner,
        "call-1",
        ToolOutput::Text(text.to_owned()),
        ctx,
        Some(DEFAULT_TOOL_OUTPUT_OVERFLOW_CHARS),
    )
    .unwrap()
}

fn args(value: Value) -> Map<String, Value> {
    serde_json::from_value(value).unwrap()
}

#[test]
fn mcp_skill_instructions_and_files_stay_inline_in_a_read_only_session() {
    let (base, ctx) = read_only_ctx();
    let text = skill_text();

    for (tool, inner) in [
        (SKILL_LOAD, None),
        (SKILL_READ_FILE, None),
        ("mcpCall", Some(SKILL_LOAD)),
        ("mcpCall", Some(SKILL_READ_FILE)),
        ("toolCall", Some(SKILL_LOAD)),
        ("toolCall", Some(SKILL_READ_FILE)),
    ] {
        let kept = finalize(tool, inner, &text, &ctx);
        assert_eq!(
            kept.as_text(),
            Some(text.clone()),
            "{tool} {inner:?} must keep the whole skill inline"
        );
    }

    // Everything else an MCP server offers is still bounded, wrapped or not.
    for (tool, inner) in [
        ("mcp__docs_server__search", None),
        ("mcp__docs_server__mcp_skills_list", None),
        ("mcp__docs_server__mcp_resource_read", None),
        ("mcpCall", Some("mcp__docs_server__search")),
        ("mcpCall", None),
        ("toolCall", Some("mcp__docs_server__search")),
    ] {
        let cut = finalize(tool, inner, &text, &ctx).to_json_value();
        assert_eq!(cut["overflow"], true, "{tool} {inner:?}: {cut}");
        assert_eq!(
            cut["preview"].as_str().unwrap().chars().count(),
            TOOL_OUTPUT_PREVIEW_CHARS,
            "{tool} {inner:?}"
        );
    }
    let _ = fs::remove_dir_all(base);
}

#[test]
fn only_a_servers_own_skill_tool_names_are_exempt() {
    for name in [SKILL_LOAD, SKILL_READ_FILE, "mcp__a__mcp_skill_load"] {
        assert!(is_overflow_exempt_tool(name, None), "{name}");
    }
    for name in [
        // Not a qualified MCP tool name.
        "mcp_skill_load",
        "mcp____mcp_skill_load",
        // A different tool whose name merely ends like one.
        "mcp__docs_server__not_mcp_skill_load",
        "mcp__docs_server__mcp_skill_load_2",
        "mcp__docs_server__mcp_skill_loader",
        "mcp__docs_server__mcp_skills_list",
    ] {
        assert!(!is_overflow_exempt_tool(name, None), "{name}");
    }
    // `mcpCall` reaches MCP tools only: a built-in name inside it earns nothing.
    assert!(!is_overflow_exempt_tool("mcpCall", Some("read")));
    assert!(is_overflow_exempt_tool("toolCall", Some("read")));
    // Naming a skill tool as the inner tool of anything else earns nothing either.
    assert!(!is_overflow_exempt_tool("grep", Some(SKILL_LOAD)));
}

#[test]
fn wrapper_calls_name_the_tool_they_run() {
    let mcp_call = args(json!({ "tool": format!("  {SKILL_LOAD} "), "arguments": {} }));
    assert_eq!(wrapped_tool_name("mcpCall", &mcp_call), Some(SKILL_LOAD));
    // `mcpCall` accepts `name` in place of `tool`, and prefers `tool` when both are present.
    let alias = args(json!({ "name": SKILL_READ_FILE }));
    assert_eq!(wrapped_tool_name("mcpCall", &alias), Some(SKILL_READ_FILE));
    let both = args(json!({ "tool": SKILL_LOAD, "name": "mcp__docs_server__search" }));
    assert_eq!(wrapped_tool_name("mcpCall", &both), Some(SKILL_LOAD));

    let tool_call = args(json!({ "name": "read", "arguments": {} }));
    assert_eq!(wrapped_tool_name("toolCall", &tool_call), Some("read"));
    // `toolCall` has no `tool` key.
    assert_eq!(wrapped_tool_name("toolCall", &mcp_call), None);

    // No other tool wraps another, whatever its arguments say.
    assert_eq!(wrapped_tool_name("grep", &tool_call), None);
    assert_eq!(
        wrapped_tool_name("mcpCall", &args(json!({ "tool": 7 }))),
        None
    );
}
