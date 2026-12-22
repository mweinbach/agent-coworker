//! `cowork-harness` — Tools, MCP & Harness Orchestration Layer.
//!
//! Module boundaries owned by this crate:
//! - **Turn loop orchestration**: `TurnStepRunner`, mid-turn `SteerCoordinator`, cascading
//!   `turn/interrupt`, `TurnIdempotencyLedger`, multimodal attachment staging, layered system
//!   prompt assembly, session title generation, `MemoryGenerator`, and receipt-tracked
//!   `InteractionManager` (`requestApproval`, `requestUserInput`).
//! - **Collaborative subagents (`AgentControl`)**: Enforces `MAX_SUBAGENT_DEPTH = 1` and
//!   `MAX_ACTIVE_SUBAGENTS = 16`, role floors, `targetPaths`, and cross-provider child routing.
//! - **Durable Task mode (`TaskCoordinator`)**: Optimistic concurrency (`expectedRevision`), DAG
//!   work-item claims, blocking questions auto-resume, `ArtifactVersionStore`, and minimum 3-round
//!   independent reviewer verification.

pub mod agents;
pub mod attachments;
pub mod backups;
pub mod canvas;
mod compaction;
pub mod extensions;
pub mod idempotency;
pub mod importers;
pub mod interactions;
pub mod memory_generator;
mod native_tool_approval;
pub use cowork_office as ooxml;
pub mod presentation;
mod prompt_template;
pub mod skill_improvement;
pub mod steer;
pub mod system_prompt;
pub mod tasks;
pub mod title;
pub mod turn_runner;

pub use agents::{
    AgentControl, AgentControlConfig, AgentEventSink, AgentInspectionPayload, AgentProfileScope,
    AgentProfileSnapshot, AgentProfilesCatalog, AgentProfilesStore, AgentSpawnRequest,
    AgentWaitInspection, AgentWaitOutcome, BUILTIN_AGENT_ROLES, ChildAgentReport, ChildTurnError,
    ChildTurnExecutor, ChildTurnInput, ChildTurnResult, MAX_ACTIVE_CHILDREN_PER_PARENT,
    MAX_SPAWN_DEPTH, PersistentAgentSummary,
};
pub use attachments::{MaterializedTurnInput, materialize_turn_attachments};
pub use extensions::{ExtensionManager, SkillMutationBus, SkillMutationSignal};
pub use idempotency::{AcceptedTurnRecord, IdempotencyCheckOutcome, TurnIdempotencyLedger};
pub use interactions::{HarnessEventSink, InteractionManager, ModelCallOutcome, ModelCallRecord};
pub use memory_generator::{
    GeneratedNoteTarget, MemoryGenerator, RemoteMemoryModel, generated_note_target,
};
pub use steer::{SteerCoordinator, SteerEntry};
pub use system_prompt::{
    MAX_TURN_REFERENCES, McpPromptCatalog, McpPromptMode, McpPromptServer, McpPromptTool,
    PromptTemplateContext, ReferencedPluginContext, ResolvedTurnMentions, SystemPromptBuildOptions,
    TurnReference, TurnReferenceKind, build_layered_system_prompt, collect_project_instructions,
    insert_mcp_prompt_section, installed_plugin_catalog, parse_turn_references,
    render_mcp_prompt_section, resolve_turn_references,
    resolve_turn_references_with_plugin_catalog,
};
pub use title::{
    RemoteTitleOptions, generate_heuristic_session_title, generate_remote_session_title,
    plain_title, preferred_title_model_for_provider,
};
pub use turn_runner::{
    CodexBridgeCatalog, MAX_TOOL_RETRY_TARGETS, SharedTurnCostTracker,
    TOOL_RETRY_TURN_ANNOTATION_TYPE, ToolRetryTarget, TurnCancellationHandle, TurnRunConfig,
    TurnRunOutcome, TurnStepRunner, assistant_content_text, digest_tool_input,
    is_failed_tool_outcome, tool_retry_turn_annotation,
};

/// Maximum allowed subagent nesting depth (children cannot spawn grandchildren).
pub const MAX_SUBAGENT_DEPTH: u8 = 1;

/// Maximum concurrent active child subagents per parent session.
pub const MAX_ACTIVE_SUBAGENTS: usize = 16;

/// Minimum independent reviewer verification rounds enforced by `reviewTask`.
pub const MIN_TASK_REVIEW_ROUNDS: u32 = 3;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harness_orchestration_limits_match_architecture() {
        assert_eq!(MAX_SUBAGENT_DEPTH, 1);
        assert_eq!(MAX_ACTIVE_SUBAGENTS, 16);
        assert_eq!(MIN_TASK_REVIEW_ROUNDS, 3);
        assert_eq!(cowork_providers::registered_provider_ids().count(), 16);
    }
}
