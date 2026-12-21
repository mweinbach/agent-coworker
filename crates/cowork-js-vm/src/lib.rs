//! `cowork-js-vm` — Inference & Scripting Engines Layer.
//!
//! Module boundaries owned by this crate:
//! - **TypeScript transpile pipeline (`oxc`)**: Parses `.ts`/`.mts`/`.js` via `oxc_parser`,
//!   populates scoping tables via `oxc_semantic::SemanticBuilder`, strips TypeScript syntax via
//!   `oxc_transformer::Transformer`, and emits ES2022 code via `oxc_codegen`.
//! - **`codeMode` on psychoscript**: A confined pure-Rust bytecode VM (no ambient I/O, no
//!   `eval`) whose only reach outside is the `tools` / `console` host functions
//!   (`code_mode.rs`), with heap, time and value-depth limits.
//! - **Isolated psychoscript runtime (workflows)**: Cross-platform per-isolate heap limits
//!   (`Limits::max_heap_bytes`), stack bounds, wall-clock and per-slice timeouts, frozen
//!   intrinsics, and deterministic RNG/clock providers with zero ambient filesystem or network
//!   globals.
//! - **Execution surfaces**: Host bridges for `codeMode` (`tools.<name>(input)`, plus
//!   `tools.search` / `tools.call`) and
//!   journal-replayed `workflows/*.ts` (`WorkflowJournal` with `resumeFromRunId`).

pub mod code_mode;
pub mod journal;
pub mod realm;
pub(crate) mod sync;
#[cfg(test)]
mod test_child;
pub mod transpile;
pub mod workflow_vm;

/// Default per-isolate heap ceiling in bytes (`64 MiB`).
pub const DEFAULT_ISOLATE_HEAP_LIMIT_BYTES: usize = 64 * 1024 * 1024;

/// Default per-isolate max stack size hint in bytes (`1 MiB`).
pub const DEFAULT_ISOLATE_MAX_STACK_BYTES: usize = 1024 * 1024;

pub use code_mode::{
    CodeModeCallEvent, CodeModeCallEventSink, CodeModeCatalog, CodeModeExecutionResult,
    CodeModeLimits, CodeModeOptions, CodeModeToolInfo, RESERVED_CODE_MODE_TOOL_NAMES,
    code_mode_string_parameter, code_mode_tool_expression, execute_code_mode,
};
pub use journal::{
    SchemaValidation, WorkflowJournal, WorkflowJournalEntry, WorkflowJournalOpenOptions,
    assert_safe_workflow_run_id, build_repair_instruction, build_schema_instruction,
    build_schema_system_instruction, canonicalize_json, digest_agent_call, extract_result_envelope,
    hash_workflow_args, validate_against_json_schema, workflow_run_dir,
};
pub use realm::{
    DEFAULT_MAX_CONSOLE_LINE_CHARS, DEFAULT_MAX_CONSOLE_LOGS, DEFAULT_WALL_CLOCK_TIMEOUT_MS,
    DeterminismMode, IsolateLimits, VmError, VmEvalOptions, VmEvalResult, eval_isolated_module,
};
pub use transpile::{
    CODE_MODE_ENTRY_FUNCTION, CompileIssue, WorkflowCompileResult, compile_code_mode_function,
    compile_workflow_source, strip_typescript,
};
pub use workflow_vm::{
    DEFAULT_INSPECTION_TIMEOUT_MS, InspectedWorkflow, WORKFLOW_MAX_AGENTS_PER_RUN,
    WorkflowAgentBridgeReply, WorkflowMeta, WorkflowVmBridge, WorkflowVmRunOptions,
    execute_workflow_module, inspect_workflow_source, validate_workflow_meta_value,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vm_resource_limits_are_positive_and_bounded() {
        assert_eq!(DEFAULT_ISOLATE_HEAP_LIMIT_BYTES, 64 * 1024 * 1024);
        assert_eq!(DEFAULT_ISOLATE_MAX_STACK_BYTES, 1024 * 1024);
        assert_eq!(DEFAULT_WALL_CLOCK_TIMEOUT_MS, 30_000);
    }
}
