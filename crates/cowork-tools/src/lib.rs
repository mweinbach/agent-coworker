//! Built-in agent tools (`bash`, `read`/`write`/`edit`, in-process `glob`/`grep`,
//! SSRF-safe `webFetch`/`webSearch`, `AskUserQuestion`, `showFile`, `todoWrite`, `skill`,
//! SQLite + Markdown memory, `threadManagement`, git `WorktreeService`,
//! `.cowork-scratchpad` overflow spilling, and `deferredToolSearch`).

pub mod agent_tools;
pub mod bash;
#[cfg(test)]
#[allow(dead_code)] // `cowork-providers` uses all of it.
#[path = "../../cowork-providers/tests/integration/blood_interop/shared.rs"]
mod blood_interop_shared;
pub mod catalog;
mod code_mode_cells;
pub mod code_mode_prompt;
pub mod code_mode_tool;
pub mod context;
mod document_text;
pub mod fs_tools;
pub mod html_render;
pub mod interactive;
pub mod mcp_host;
pub mod mcp_tools;
pub mod memory;
pub mod mutation;
pub mod office_tools;
pub mod overflow;
pub mod pdf_tools;
pub mod replaced_skills;
pub mod search_tools;
pub mod task_tools;
pub mod text_codec;
pub mod thread_tools;
pub mod web;
pub mod workflow;
pub mod worktree;

pub use agent_tools::{
    CloseAgentTool, InspectAgentTool, ListAgentsTool, ResumeAgentTool, SendAgentInputTool,
    SpawnAgentTool, VALID_AGENT_ROLES, VALID_CONTEXT_MODES, WaitForAgentTool, all_subagent_tools,
    resolve_context_mode_and_briefing, validate_and_resolve_target_paths,
};
pub use bash::{BashTool, matches_ts_approval_patterns};
pub use catalog::{
    DeferredToolCatalog, MAX_PARALLEL_READ_BATCH, ParallelTestHook, ToolBatchCall, ToolBatchResult,
    ToolMap, ToolSearchResult, create_builtin_tools, execute_tool_batch,
};
pub use code_mode_cells::CodeModeCells;
pub use code_mode_tool::{
    CODE_MODE_DESCRIPTION, CatalogToolSearchTool, CodeModeTool, code_mode_description,
    deferred_code_mode_description, is_reserved_code_mode_tool,
};
pub use context::{
    ASK_SKIP_TOKEN, AgentControlBridge, ApprovalDecisionRequest, ApprovalHandler,
    BeforeToolInvocationHook, BuiltinTool, CodeModeCallEvent, CodeModeCallEventSink,
    CostTrackerBridge, DnsOverrideFn, HtmlPreviewBridge, HtmlPreviewConsoleMessage,
    HtmlPreviewRequest, HtmlPreviewResponse, McpSampler, McpSamplingMessage, McpSamplingRequest,
    McpSamplingResponse, NO_DESKTOP_WINDOW, StructuredQuestionOption, StructuredUserQuestion,
    TaskToolBridge, ThreadControlBridge, TodosUpdatedCallback, ToolError, ToolExecutionContext,
    ToolExecutionPolicy, ToolOutput, ToolResult, WorkflowProgressCallback,
    assert_read_path_allowed, assert_write_path_allowed, canonicalize_with_missing_tail,
    cowork_home_read_roots, create_read_path_checker, lexical_tool_path,
    normalize_and_validate_args, normalize_lexical_path, protected_credential_roots,
    resolve_tool_path,
};
pub use fs_tools::{EditTool, ReadTool, WriteTool};
pub use html_render::{delete_session_html_renders, html_renders_dir, read_html_render_file};
pub use interactive::{
    AskUserQuestionTool, DiscoveredSkill, ParsedSkillFrontmatter, ShowFileTool,
    SkillInterfaceMetadata, SkillScope, SkillTool, TodoWriteTool, confine_skill_dir,
    discover_skills, discover_skills_for_config, encode_confined_icon_data_url,
    frame_untrusted_skill_body, is_builtin_skill_feature_gated, is_valid_skill_slug,
    parse_and_validate_skill_md, parse_skill_frontmatter, read_confined_file_bytes,
    read_confined_text_file, read_skill_agent_interface_metadata, read_skill_md_confined,
    render_skill_body_for_model, resolve_scoped_skill_dir, skill_dir_must_stay_in_root,
    split_yaml_frontmatter,
};
pub use mcp_tools::{
    DEFAULT_TOOL_SEARCH_LIMIT, LoadedMcpBuiltinToolAdapter, MAX_TOOL_SEARCH_LIMIT, McpCallTool,
    McpToolSearchTool, SearchableToolEntry, mcp_access_enabled, mcp_server_allowed,
    native_mcp_server_allowed, score_and_paginate_tools, score_and_paginate_tools_with_options,
    tokenize_search_text,
};
pub use memory::{
    AdvancedMemoryEntry, AdvancedMemoryStore, ManageMemoryTool, MemoryTool,
    ReadPastConversationTool, RecallMemoryTool, slugify,
};
pub use mutation::{
    ExistingFileSnapshot, FileVersion, same_file_version, stat_file_version, with_file_mutation,
};
pub use overflow::{
    DEFAULT_TOOL_OUTPUT_OVERFLOW_CHARS, TOOL_OUTPUT_PREVIEW_CHARS, is_overflow_exempt_tool,
    maybe_spill_tool_output, maybe_spill_tool_output_with_inner,
};
pub use search_tools::{GlobTool, GrepTool};
pub use task_tools::{
    CreateTaskTool, ReviewTaskTool, TaskUpdateTool, omit_provider_null_optionals,
    parse_reviewer_verdict, parse_task_update_directive,
};
pub use text_codec::{
    DecodedTextBuffer, LineEnding, TextEncoding, apply_eol, decode_text_buffer, detect_bom,
    detect_dominant_eol, encode_text_buffer, normalize_to_lf, replace_respecting_eol,
};
pub use thread_tools::ThreadManagementTool;
pub use web::{
    WebFetchTool, WebSearchTool, html_to_clean_markdown, is_blocked_hostname, is_blocked_ip,
    resolve_and_validate_url_target, wrap_untrusted_web_content,
};
pub use workflow::{
    WORKFLOW_TOOL_DESCRIPTION, WorkflowTool,
    input_spill::{
        MODEL_SCRATCHPAD_DIRNAME, WORKFLOW_INLINE_PROMPT_CHARS, WORKFLOW_MAX_PROMPT_CHARS,
        WorkflowInputSpill, spill_workflow_prompt_to_file,
    },
    registry::{
        WORKFLOW_DEFINITION_MAX_BYTES, WorkflowCatalogDiagnostic, WorkflowCatalogEntry,
        WorkflowCatalogSnapshot, WorkflowDefinitionScope, WorkflowRegistryPaths,
        assert_workflow_definition_name, list_workflow_definitions,
        resolve_workflow_definition_for_execution, save_workflow_definition,
    },
    runner::{
        DEFAULT_WORKFLOW_CONCURRENCY, DEFAULT_WORKFLOW_RUN_TIMEOUT_MS,
        MAX_RETAINED_TERMINAL_WORKFLOW_RUNS, MAX_WORKFLOW_CONCURRENCY, MAX_WORKFLOW_LOGS,
        WorkflowProgressAgent, WorkflowProgressPayload, WorkflowRunOptions, WorkflowRunOutcome,
        WorkflowRunSummary, resolve_workflow_concurrency, run_workflow,
        upsert_retained_workflow_run,
    },
};
pub use worktree::{CreatedWorktree, WorktreeCreateOptions, WorktreeService};

/// Canonical built-in tool identifiers registered by the harness.
pub const CANONICAL_BUILTIN_TOOL_IDS: [&str; 61] = [
    "bash",
    "read",
    "write",
    "edit",
    "html_render",
    "html_preview",
    "html_to_pdf",
    "pdf_text",
    "pdf_render",
    "pdf_find",
    "pdf_pages",
    "pdf_annotations",
    "pdf_forms",
    "pdf_content",
    "pdf_redact",
    "pdf_document",
    "pdf_export",
    "sheet_read",
    "sheet_edit",
    "sheet_create",
    "sheet_render",
    "sheet_macros",
    "sheet_edit_macros",
    "sheet_run_macro",
    "doc_read",
    "doc_edit",
    "doc_create",
    "doc_render",
    "slides_read",
    "slides_edit",
    "slides_create",
    "slides_render",
    "office_to_pdf",
    "glob",
    "grep",
    "webFetch",
    "webSearch",
    "AskUserQuestion",
    "showFile",
    "todoWrite",
    "skill",
    "memory",
    "recallMemory",
    "manageMemory",
    "readPastConversation",
    "threadManagement",
    "toolSearch",
    "mcpCall",
    "codeMode",
    "codeModeWait",
    "workflow",
    "createTask",
    "taskUpdate",
    "reviewTask",
    "spawnAgent",
    "listAgents",
    "sendAgentInput",
    "waitForAgent",
    "inspectAgent",
    "resumeAgent",
    "closeAgent",
];
