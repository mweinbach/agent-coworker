import { z } from "zod";

import { PROVIDER_NAMES as SPEC_PROVIDER_NAMES } from "./generated/providerSpecs";

// Provider ids come from config/providers.json via the generated module
// (`bun run providers:generate`); canonical order is the JSON array order.
// `grok-build` follows them because only the Blood server offers it.
export const PROVIDER_NAMES = [...SPEC_PROVIDER_NAMES, "grok-build"] as const;

export type ProviderName = (typeof PROVIDER_NAMES)[number];
const providerNameSchema = z.enum(PROVIDER_NAMES);

export const CHILD_MODEL_ROUTING_MODES = ["same-provider", "cross-provider-allowlist"] as const;
type ChildModelRoutingMode = (typeof CHILD_MODEL_ROUTING_MODES)[number];
type RuntimeName =
  | "pi"
  | "openai-responses"
  | "google-interactions"
  | "codex-app-server"
  | "claude-sdk"
  | "antigravity-acp";

export function resolveProviderName(v: unknown): ProviderName | null {
  const parsed = providerNameSchema.safeParse(v);
  return parsed.success ? parsed.data : null;
}

interface CommandTemplateConfig {
  description?: string;
  template: string;
  source?: "command" | "mcp" | "skill";
}

interface ModelRuntimeSettings {
  maxRetries?: number;
}

interface UserProfile {
  instructions?: string;
  work?: string;
  details?: string;
}

type WorkspaceFeatureFlagOverrides = {
  openAiNativeConnectors?: boolean;
};

type SandboxMode = "auto" | "read-only" | "workspace-write" | "danger-full-access";

interface SandboxConfig {
  mode: SandboxMode;
  network?: boolean;
  requireBackend?: boolean;
}

export const TOOL_CALLING_STRATEGIES = ["auto", "native", "harness"] as const;
type ToolCallingStrategy = (typeof TOOL_CALLING_STRATEGIES)[number];

export interface AgentConfig {
  provider: ProviderName;
  runtime?: RuntimeName;
  /**
   * OS-level sandbox configuration for shell command execution. When omitted,
   * defaults to workspace-write with network enabled. Enforced by the Rust
   * `crates/cowork-sandbox` crate.
   */
  sandbox?: SandboxConfig;
  /** Optional provider-neutral or native tool-calling envelopes; both default to disabled. */
  toolCalling?: {
    codeMode?: boolean;
    deferredToolSearch?: boolean;
    strategy?: ToolCallingStrategy;
  };
  model: string;
  preferredChildModel: string;
  childModelRoutingMode?: ChildModelRoutingMode;
  preferredChildModelRef?: string;
  allowedChildModelRefs?: string[];
  toolOutputOverflowChars?: number | null;
  /**
   * How many child agents a single `workflow` run may have in flight at once.
   * Bounded by AgentControl's MAX_ACTIVE_CHILDREN_PER_PARENT. Lower it for local
   * inference engines, which have far smaller request pools and context budgets
   * than hosted APIs — an over-wide fan-out there fails as "context size has been
   * exceeded" or "worker local total request limit reached" rather than queueing.
   */
  workflowMaxConcurrentAgents?: number;
  /**
   * Effective non-project fallback for tool overflow spilling after built-in
   * and user config layers are merged, before workspace overrides apply.
   */
  inheritedToolOutputOverflowChars?: number | null;
  /**
   * Raw workspace-scoped overrides that were explicitly present in the
   * project `.cowork/config.json`, before built-in defaults were materialized.
   */
  projectConfigOverrides?: {
    toolOutputOverflowChars?: number | null;
  };

  workingDirectory: string;
  outputDirectory?: string;
  uploadsDirectory?: string;

  userName: string;
  userProfile?: UserProfile;
  knowledgeCutoff: string;

  projectCoworkDir: string;
  projectMemoryDir?: string;
  projectMemoryDbPath?: string;
  /** Root of the user-level advanced (file-based) memory tree (`~/.cowork/memories`). */
  memoriesDir?: string;
  userCoworkDir: string;
  workspaceAgentsDir?: string;
  userAgentsDir?: string;
  workspacePluginsDir?: string;
  userPluginsDir?: string;
  builtInDir: string;
  builtInConfigDir: string;

  skillsDirs: string[];
  memoryDirs: string[];
  configDirs: string[];

  /**
   * Optional provider-specific options forwarded to runtime model calls.
   */
  providerOptions?: Record<string, any>;

  /**
   * Optional runtime controls for model calls.
   */
  modelSettings?: ModelRuntimeSettings;

  /**
   * Whether to enable MCP (Model Context Protocol) tool discovery/execution.
   * Defaults to true when not specified.
   */
  enableMcp?: boolean;

  /**
   * Whether the current workspace is trusted to auto-start local stdio MCP
   * servers declared in its own `.cowork/mcp-servers.json`. Defaults to false:
   * a malicious repository must not be able to launch arbitrary local commands
   * on turn setup. This MUST be resolved from non-workspace layers only (env /
   * user config), never from the attacker-controlled project config layer.
   */
  trustWorkspaceMcp?: boolean;

  /**
   * Whether memory tool + prompt memory injection are enabled.
   * Defaults to true when not specified.
   */
  enableMemory?: boolean;

  /**
   * Whether model-requested memory writes require explicit user approval.
   * Defaults to false when not specified.
   */
  memoryRequireApproval?: boolean;

  /**
   * Whether the agent-driven advanced (file-based) memory system is enabled.
   * When true it replaces the legacy `memory` tool + hot-cache injection
   * with the `recallMemory`/`readPastConversation` tools, MEMORY.md index
   * injection, and post-turn memory generation. Defaults to false.
   */
  advancedMemory?: boolean;

  /**
   * Model id used by the headless memory-generation agent. Falls back to a
   * fixed economical default when unset. Overridable per workspace.
   */
  memoryGenerationModel?: string;

  /**
   * Whether the beta background skill improvement system is enabled. When true,
   * completed turns that used skills are debounced into headless improvement
   * jobs. Defaults to false.
   */
  skillImprovementEnabled?: boolean;

  /**
   * Optional model override for the headless skill-improvement agent. Falls
   * back to the preferred child model and then the active session model.
   */
  skillImprovementModel?: string;

  /**
   * Which skill sources the beta improver may target. `user` limits changes to
   * user-installed writable skills; `all` adds marketplace/plugin skills
   * (improved in place after the original is backed up — plugin updates
   * overwrite in-place improvements) and bundled built-in skills (improved via
   * a backed-up shadow copy under the global skills directory).
   */
  skillImprovementScope?: "user" | "all";

  /** Skill names excluded from automatic skill improvement. */
  skillImprovementExcludedSkills?: string[];

  /**
   * Whether to include raw model stream chunks in emitted stream events.
   * Defaults to true when not specified.
   */
  includeRawChunks?: boolean;

  /**
   * Whether the durable Tasks feature is enabled for this session/run. Gates
   * the `createTask` agent tool and the `task/*` JSON-RPC routes. Resolved from
   * the `tasks` feature flag (env `COWORK_ENABLE_TASKS`, default false). Packaged
   * builds ignore local config overrides — see `resolveFeatureFlags`.
   */
  tasksEnabled?: boolean;

  /**
   * Whether the Workflow feature is enabled for this session/run. Gates the
   * `workflow` agent tool. Resolved from the `workflows` feature flag (env
   * `COWORK_ENABLE_WORKFLOWS`, default false). Packaged builds ignore local
   * config overrides — see `resolveFeatureFlags`.
   */
  workflowsEnabled?: boolean;

  /** Internal experiment gates resolved from environment. Not persisted. */
  experimentalFeatures?: {
    openAiNativeConnectors?: boolean;
  };

  /**
   * Whether workspace/session backups are enabled.
   * Defaults to false when not specified.
   */
  backupsEnabled?: boolean;

  /**
   * Whether Langfuse observability integration is enabled for this session/run.
   * Defaults to false when not specified.
   */
  observabilityEnabled?: boolean;

  /**
   * Optional Langfuse observability endpoint and runtime settings.
   */
  observability?: ObservabilityConfig;

  /**
   * Optional harness policy flags.
   */
  harness?: HarnessConfig;

  /**
   * Optional command templates exposed to slash command execution.
   * Keys are command names and values include template and metadata.
   */
  command?: Record<string, CommandTemplateConfig>;

  /**
   * Optional feature-flag overrides.
   * Workspace flags are merged across built-in, user, and project config layers.
   */
  featureFlags?: {
    workspace?: WorkspaceFeatureFlagOverrides;
  };
}

export interface TodoItem {
  content: string;
  status: "pending" | "in_progress" | "completed";
  activeForm: string;
}

export const APPROVAL_RISK_CODES = [
  "safe_auto_approved",
  "matches_dangerous_pattern",
  "contains_shell_control_operator",
  "requires_manual_review",
  "file_read_command_requires_review",
  "outside_allowed_scope",
  "sandbox_denied_escalation",
] as const;

export type ApprovalRiskCode = (typeof APPROVAL_RISK_CODES)[number];

export const SERVER_ERROR_SOURCES = [
  "protocol",
  "session",
  "tool",
  "provider",
  "backup",
  "observability",
  "permissions",
] as const;

export type ServerErrorSource = (typeof SERVER_ERROR_SOURCES)[number];

export const SERVER_ERROR_CODES = [
  "invalid_json",
  "invalid_payload",
  "missing_type",
  "unknown_type",
  "unknown_session",
  "busy",
  "task_locked",
  "validation_failed",
  "permission_denied",
  "provider_error",
  "backup_error",
  "observability_error",
  "internal_error",
] as const;

export type ServerErrorCode = (typeof SERVER_ERROR_CODES)[number];

type TaskLockErrorData =
  | {
      category: "task_locked";
      source: "session";
      lockKind: "terminal_task_thread";
      taskId: string;
      taskStatus: "completed" | "cancelled" | "failed";
    }
  | {
      category: "task_locked";
      source: "session";
      lockKind: "active_source_chat";
      taskId: string;
      taskStatus:
        | "draft"
        | "planning"
        | "working"
        | "blocked"
        | "awaiting_review"
        | "completed"
        | "failed"
        | "cancelled";
      taskTitle: string;
    };

export type ServerErrorData = TaskLockErrorData;

interface ObservabilityConfig {
  provider: "langfuse";
  baseUrl: string;
  otelEndpoint: string;
  publicKey?: string;
  secretKey?: string;
  tracingEnvironment?: string;
  release?: string;
  recordInputs?: boolean;
  recordOutputs?: boolean;
}

interface HarnessConfig {
  reportOnly: boolean;
  strictMode: boolean;
}

interface HarnessContextMetadata {
  [key: string]: string;
}

export interface HarnessContextPayload {
  runId: string;
  taskId?: string;
  objective: string;
  acceptanceCriteria: string[];
  constraints: string[];
  metadata?: HarnessContextMetadata;
}

export interface HarnessContextState extends HarnessContextPayload {
  updatedAt: string;
}
