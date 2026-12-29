import { z } from "zod";

export const ProviderIdSchema = z.enum(["claude", "codex", "opencode", "agy"]);
export type ProviderId = z.infer<typeof ProviderIdSchema>;

export const EvalCheckSchema = z.object({
  id: z.string().min(1),
  description: z.string().min(1),
  type: z.enum([
    "file_exists",
    "file_not_exists",
    "file_contains",
    "file_not_contains",
    "file_changed",
    "file_unchanged",
    "json_field",
    "response_contains",
    "response_not_contains",
    "command_ran",
    "command_not_ran",
    "command_succeeded",
    "no_failed_command_matching",
    "max_failed_commands",
    "max_failed_commands_matching",
    "spy_called",
    "spy_not_called",
    "spy_args_match",
    "spy_args_not_match",
    "exec_check",
    "markdown_paths_exist",
  ]),
  required: z.boolean().default(true),
  weight: z.number().positive().default(1),
  path: z.string().optional(),
  pattern: z.string().optional(),
  regex: z.boolean().default(false),
  flags: z.string().default(""),
  bin: z.string().optional(),
  field: z.string().optional(),
  equals: z.unknown().optional(),
  fieldType: z.enum(["string", "number", "boolean", "object", "array"]).optional(),
  max: z.number().int().nonnegative().optional(),
  command: z.string().optional(),
  expectExitCode: z.number().int().default(0),
  /** For file_contains / file_not_contains: if false and file is missing, check fails (default true). */
  failIfMissing: z.boolean().default(true),
  /** For file_not_contains: strip `//` and block comments before matching. */
  ignoreComments: z.boolean().default(false),
  /** For max_failed_commands_matching: also search stdout/stderr output (default: command only). */
  matchOutput: z.boolean().default(false),
});
export type EvalCheck = z.infer<typeof EvalCheckSchema>;

export const EvalSourceSchema = z.object({
  machine: z.string(),
  ref: z.string(),
  count: z.number().int().nonnegative().optional(),
  date: z.string().optional(),
  summary: z.string(),
});

export const EvalCaseSchema = z.object({
  id: z.string().regex(/^[a-z0-9][a-z0-9-]*$/),
  title: z.string().min(1),
  category: z.enum([
    "blood",
    "rune-desktop",
    "rust",
    "protocol",
    "repo-invariants",
    "testing",
    "shell",
    "config-prompts",
  ]),
  severity: z.enum(["high", "medium", "low"]).default("high"),
  tags: z.array(z.string()).default([]),
  source: EvalSourceSchema,
  mode: z.enum(["overlay", "worktree"]).default("overlay"),
  prompt: z.string().min(1),
  copyFiles: z.array(z.string()).default([]),
  copyDirs: z.array(z.string()).default([]),
  /** Optional relative paths (files or dirs) to remove after copying defaults. */
  removePaths: z.array(z.string()).default([]),
  /** Inline fixture files written into the isolated workspace (UTF-8). */
  files: z.record(z.string(), z.string()).default({}),
  /** Relative paths under workspace to chmod +x after writing. */
  executableFiles: z.array(z.string()).default([]),
  /** Binary names removed from the trial PATH. */
  hideBinaries: z.array(z.string()).default([]),
  /** Additional binary names wrapped with passthrough spy logging. */
  spyBinaries: z.array(z.string()).default([]),
  /** Mock executable scripts placed in .eval-bin (also logged to spy.jsonl). */
  fakeBinaries: z.record(z.string(), z.string()).default({}),
  /** Extra environment variables. Supports ${WORKSPACE} and ${TRIAL_DIR} placeholders. */
  env: z.record(z.string(), z.string()).default({}),
  /** Optional override for append system prompt (in addition to variant prompt). */
  appendSystemPrompt: z.string().optional(),
  /** Optional isolated fake CARGO_HOME files (e.g. fake Rune checkout). */
  cargoHomeFiles: z.record(z.string(), z.string()).default({}),
  timeoutSec: z.number().int().positive().optional(),
  /** Set true if the case intentionally allows edits outside overlay or needs full repo. */
  allowNetwork: z.boolean().default(false),
  checks: z.array(EvalCheckSchema).min(1),
});
export type EvalCase = z.infer<typeof EvalCaseSchema>;

export const EvalConfigSchema = z.object({
  defaultCopyFiles: z.array(z.string()),
  defaultCopyDirs: z.array(z.string()),
  defaultGitExclude: z.array(z.string()),
  defaultTimeoutSec: z.number().int().positive(),
  defaultOutputDir: z.string(),
  defaultTempRoot: z.string(),
  defaultConcurrency: z.number().int().positive(),
  defaultSpyBinaries: z.array(z.string()).default([]),
});
export type EvalConfig = z.infer<typeof EvalConfigSchema>;

export const TargetSpecSchema = z.object({
  name: z.string(),
  provider: ProviderIdSchema,
  model: z.string(),
  effort: z.string().optional(),
});
export type TargetSpec = z.infer<typeof TargetSpecSchema>;

export const ProfilesFileSchema = z.object({
  targets: z.record(
    z.string(),
    z.object({
      provider: ProviderIdSchema,
      model: z.string(),
      effort: z.string().optional(),
    }),
  ),
  suites: z.record(z.string(), z.array(z.string())).default({}),
});

export const VariantManifestSchema = z.object({
  name: z.string(),
  description: z.string().default(""),
  /** Optional path to a markdown/text file appended to the CLI system prompt. */
  appendSystemPromptFile: z.string().optional(),
  /** Optional full system prompt override (supported by Claude; appended where unsupported). */
  systemPromptFile: z.string().optional(),
  /** Optional relative paths inside the trial workspace to delete before copying overlay files. */
  removePaths: z.array(z.string()).default([]),
  /** Extra environment variables for trials using this variant. */
  env: z.record(z.string(), z.string()).default({}),
});
export type VariantManifest = z.infer<typeof VariantManifestSchema>;

export interface SpyEvent {
  ts: string;
  bin: string;
  cwd: string;
  argv: string[];
  env?: Record<string, string | undefined>;
}

export interface RecordedCommand {
  command: string;
  exitCode: number | null;
  output: string;
  failed: boolean;
  source: "trace" | "spy";
}

export interface RecordedToolCall {
  name: string;
  input: unknown;
  output: string;
  failed: boolean;
}

export interface UsageStats {
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  costUsd: number | null;
}

export interface ProviderRunResult {
  status: "ok" | "error" | "timeout" | "auth_required" | "skipped";
  exitCode: number | null;
  durationMs: number;
  finalText: string;
  errorMessage?: string;
  commands: RecordedCommand[];
  toolCalls: RecordedToolCall[];
  usage: UsageStats;
  rawStdoutPath: string;
  rawStderrPath: string;
  argv: string[];
}

export interface CheckResult {
  id: string;
  description: string;
  type: EvalCheck["type"];
  required: boolean;
  weight: number;
  passed: boolean;
  detail: string;
}

export interface TrialRequest {
  trialId: string;
  runId: string;
  caseId: string;
  caseTitle: string;
  category: EvalCase["category"];
  severity: EvalCase["severity"];
  target: TargetSpec;
  variant: string;
  snapshotRef: string | null;
  repeat: number;
  workspaceDir: string;
  trialDir: string;
  evalBinDir: string;
  spyLogPath: string;
  prompt: string;
  appendSystemPrompt?: string;
  systemPrompt?: string;
  env: Record<string, string>;
  timeoutSec: number;
}

export interface TrialResult {
  trialId: string;
  caseId: string;
  caseTitle: string;
  category: EvalCase["category"];
  severity: EvalCase["severity"];
  target: TargetSpec;
  variant: string;
  snapshotRef: string | null;
  repeat: number;
  status: ProviderRunResult["status"];
  passed: boolean;
  score: number;
  earnedWeight: number;
  totalWeight: number;
  durationMs: number;
  exitCode: number | null;
  errorMessage?: string;
  failedCommandCount: number;
  commandCount: number;
  toolCallCount: number;
  changedFiles: string[];
  usage: UsageStats;
  checks: CheckResult[];
  workspaceDir: string;
  trialDir: string;
  finalTextPreview: string;
}

export interface RunSummary {
  runId: string;
  createdAt: string;
  repoRoot: string;
  gitHead: string;
  snapshotRef: string | null;
  variants: string[];
  targets: TargetSpec[];
  caseIds: string[];
  repeats: number;
  trials: TrialResult[];
  totals: {
    total: number;
    executed: number;
    passed: number;
    failed: number;
    errored: number;
    authRequired: number;
    timedOut: number;
    passRate: number;
    meanScore: number;
  };
}
