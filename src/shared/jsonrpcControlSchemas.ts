import { z } from "zod";
import { CHILD_MODEL_ROUTING_MODES, PROVIDER_NAMES, TOOL_CALLING_STRATEGIES } from "../types";
import {
  agentProfileCopyInputSchema,
  agentProfileScopeSchema,
  agentProfilesCatalogSchema,
  agentProfileUpsertInputSchema,
} from "./agentProfiles";
import { GOOGLE_THINKING_LEVEL_VALUES } from "./googleThinking";
import {
  CATALOG_REASONING_EFFORT_VALUES,
  CODEX_WEB_SEARCH_BACKEND_VALUES,
  CODEX_WEB_SEARCH_CONTEXT_SIZE_VALUES,
  CODEX_WEB_SEARCH_MODE_VALUES,
  LOCAL_WEB_SEARCH_PROVIDER_VALUES,
  OPENAI_REASONING_EFFORT_VALUES,
  OPENAI_REASONING_SUMMARY_VALUES,
  OPENAI_TEXT_VERBOSITY_VALUES,
} from "./openaiCompatibleOptions";
import { openAiNativeConnectorsEventSchema } from "./openaiNativeConnectors";
import { COWORK_RUNTIME_BOOTSTRAP_PHASES } from "./runtimeProgress";

const providerNameSchema = z.enum(PROVIDER_NAMES);
const childModelRoutingModeSchema = z.enum(CHILD_MODEL_ROUTING_MODES);
const toolCallingStrategySchema = z.enum(TOOL_CALLING_STRATEGIES);
const toolCallingConfigSchema = z
  .object({
    codeMode: z.boolean(),
    deferredToolSearch: z.boolean(),
    strategy: toolCallingStrategySchema,
  })
  .strict();
const toolCallingPatchSchema = z
  .object({
    codeMode: z.boolean().optional(),
    deferredToolSearch: z.boolean().optional(),
    strategy: toolCallingStrategySchema.optional(),
  })
  .strict();
const skillImprovementScopeSchema = z.enum(["user", "all"]);
const nonEmptyTrimmedStringSchema = z.string().trim().min(1);
const optionalNonEmptyTrimmedStringSchema = nonEmptyTrimmedStringSchema.optional();
const sourceHashSchema = z.string().regex(/^sha256:[a-f0-9]{64}$/);
const targetScopeSchema = z.enum(["project", "global"]);
const workspaceMemoryScopeSchema = z.enum(["workspace", "user"]);
const cwdRequestSchema = z
  .object({
    cwd: z.string().optional(),
  })
  .passthrough();

// --- Agent profiles events ---

const agentProfilesCatalogEventSchema = z
  .object({
    type: z.literal("agent_profiles_catalog"),
    sessionId: nonEmptyTrimmedStringSchema,
    catalog: agentProfilesCatalogSchema,
  })
  .strict();

const sessionEventEnvelope = <T extends z.ZodTypeAny>(eventSchema: T) =>
  z
    .object({
      event: eventSchema,
    })
    .strict();

const sessionEventsEnvelope = <T extends z.ZodTypeAny>(eventSchema: T) =>
  z
    .object({
      events: z.array(eventSchema),
    })
    .strict();

const userProfileSchema = z
  .object({
    instructions: z.string().optional(),
    work: z.string().optional(),
    details: z.string().optional(),
  })
  .passthrough();

const workspaceFeatureFlagOverridesSchema = z.object({}).passthrough();

const providerOptionsLocationSchema = z
  .object({
    country: z.string().optional(),
    region: z.string().optional(),
    city: z.string().optional(),
    timezone: z.string().optional(),
  })
  .strict();

const providerOptionsOpenAiSchema = z
  .object({
    reasoningEffort: z.enum(OPENAI_REASONING_EFFORT_VALUES).optional(),
    reasoningSummary: z.enum(OPENAI_REASONING_SUMMARY_VALUES).optional(),
    textVerbosity: z.enum(OPENAI_TEXT_VERBOSITY_VALUES).optional(),
  })
  .strict();

const providerOptionsCodexSchema = providerOptionsOpenAiSchema
  .extend({
    webSearchBackend: z.enum(CODEX_WEB_SEARCH_BACKEND_VALUES).optional(),
    webSearchFallbackBackend: z.enum(LOCAL_WEB_SEARCH_PROVIDER_VALUES).optional(),
    webSearchMode: z.enum(CODEX_WEB_SEARCH_MODE_VALUES).optional(),
    webSearch: z
      .object({
        contextSize: z.enum(CODEX_WEB_SEARCH_CONTEXT_SIZE_VALUES).optional(),
        allowedDomains: z.array(z.string()).optional(),
        location: providerOptionsLocationSchema.optional(),
      })
      .strict()
      .optional(),
  })
  .strict();

const googleNativeFileSearchSchema = z.union([
  z.array(z.string().trim().min(1)).min(1),
  z
    .object({
      enabled: z.boolean().optional(),
      storeNames: z.array(z.string().trim().min(1)).optional(),
      fileSearchStoreNames: z.array(z.string().trim().min(1)).optional(),
      topK: z.number().int().positive().optional(),
      metadataFilter: z.string().trim().min(1).optional(),
    })
    .strict(),
]);

const googleNativeMapsSchema = z.union([
  z.boolean(),
  z
    .object({
      enabled: z.boolean().optional(),
      enableWidget: z.boolean().optional(),
      latitude: z.number().finite().optional(),
      longitude: z.number().finite().optional(),
    })
    .strict(),
]);

// `nativeMcpServer`/`nativeMcpServers` are deliberately absent (and so rejected by `.strict()`):
// a remote Gemini MCP server carries an endpoint, headers and a credential, so it is honored
// only from the user config or built-in defaults, never set or reported over the session API.
const providerOptionsGoogleSchema = z
  .object({
    nativeWebSearch: z.boolean().optional(),
    nativeImageSearch: z.boolean().optional(),
    nativeWebSearchTypes: z
      .array(z.enum(["web_search", "image_search"]))
      .min(1)
      .optional(),
    nativeUrlContext: z.boolean().optional(),
    nativeFileSearch: googleNativeFileSearchSchema.optional(),
    nativeGoogleMaps: googleNativeMapsSchema.optional(),
    thinkingConfig: z
      .object({
        thinkingLevel: z.enum([...GOOGLE_THINKING_LEVEL_VALUES, "dynamic"]).optional(),
      })
      .strict()
      .optional(),
    responseFormat: z.unknown().optional(),
    responseMimeType: z.string().trim().min(1).optional(),
  })
  .strict();

const providerOptionsAnthropicSchema = z
  .object({
    effort: z.enum(OPENAI_REASONING_EFFORT_VALUES).optional(),
    reasoningEffort: z.enum(OPENAI_REASONING_EFFORT_VALUES).optional(),
    thinking: z
      .object({
        type: z.enum(["adaptive", "enabled", "disabled"]).optional(),
        budgetTokens: z.number().int().positive().optional(),
      })
      .strict()
      .optional(),
  })
  .strict();

const providerOptionsReasoningEffortSchema = z
  .object({
    reasoningEffort: z.enum(OPENAI_REASONING_EFFORT_VALUES).optional(),
    effort: z.enum(OPENAI_REASONING_EFFORT_VALUES).optional(),
  })
  .strict();

const providerOptionsLmStudioSchema = z
  .object({
    baseUrl: z.string().optional(),
    contextLength: z.number().int().positive().optional(),
    autoLoad: z.boolean().optional(),
    reloadOnContextMismatch: z.boolean().optional(),
    reasoningEffort: z.enum(OPENAI_REASONING_EFFORT_VALUES).optional(),
  })
  .strict();

const editableProviderOptionsSchema = z
  .object({
    openai: providerOptionsOpenAiSchema.optional(),
    "codex-cli": providerOptionsCodexSchema.optional(),
    google: providerOptionsGoogleSchema.optional(),
    anthropic: providerOptionsAnthropicSchema.optional(),
    bedrock: providerOptionsReasoningEffortSchema.optional(),
    lmstudio: providerOptionsLmStudioSchema.optional(),
    together: providerOptionsReasoningEffortSchema.optional(),
    fireworks: providerOptionsReasoningEffortSchema.optional(),
    firepass: providerOptionsReasoningEffortSchema.optional(),
    "opencode-go": providerOptionsReasoningEffortSchema.optional(),
    "opencode-zen": providerOptionsReasoningEffortSchema.optional(),
    "claude-sdk": providerOptionsReasoningEffortSchema.optional(),
    "antigravity-acp": providerOptionsReasoningEffortSchema.optional(),
  })
  .strict();

const configUpdatedEventSchema = z
  .object({
    type: z.literal("config_updated"),
    sessionId: nonEmptyTrimmedStringSchema,
    config: z
      .object({
        provider: z.string(),
        model: z.string(),
        workingDirectory: z.string(),
        outputDirectory: z.string().optional(),
      })
      .passthrough(),
  })
  .passthrough();

const sessionSettingsEventSchema = z
  .object({
    type: z.literal("session_settings"),
    sessionId: nonEmptyTrimmedStringSchema,
    enableMcp: z.boolean(),
    enableMemory: z.boolean(),
    memoryRequireApproval: z.boolean(),
  })
  .passthrough();

export const sessionConfigEventSchema = z
  .object({
    type: z.literal("session_config"),
    sessionId: nonEmptyTrimmedStringSchema,
    config: z
      .object({
        yolo: z.boolean().optional(),
        observabilityEnabled: z.boolean().optional(),
        backupsEnabled: z.boolean().optional(),
        defaultBackupsEnabled: z.boolean().optional(),
        enableMemory: z.boolean().optional(),
        memoryRequireApproval: z.boolean().optional(),
        advancedMemory: z.boolean().optional(),
        memoryGenerationModel: z.string().optional(),
        skillImprovementEnabled: z.boolean().optional(),
        skillImprovementModel: z.string().optional(),
        skillImprovementScope: skillImprovementScopeSchema.optional(),
        skillImprovementExcludedSkills: z.array(z.string()).optional(),
        preferredChildModel: z.string().optional(),
        childModelRoutingMode: childModelRoutingModeSchema.optional(),
        preferredChildModelRef: z.string().optional(),
        allowedChildModelRefs: z.array(z.string()).optional(),
        maxSteps: z.number().int().nonnegative().optional(),
        workflowMaxConcurrentAgents: z.number().int().min(1).max(16).optional(),
        toolOutputOverflowChars: z.number().int().nullable().optional(),
        defaultToolOutputOverflowChars: z.number().int().nullable().optional(),
        toolCalling: toolCallingConfigSchema.optional(),
        providerOptions: editableProviderOptionsSchema.optional(),
        userName: z.string().optional(),
        userProfile: userProfileSchema.optional(),
        featureFlags: z
          .object({
            workspace: workspaceFeatureFlagOverridesSchema.optional(),
          })
          .passthrough()
          .optional(),
      })
      .passthrough(),
  })
  .passthrough();

const providerCatalogModelEntrySchema = z
  .object({
    id: nonEmptyTrimmedStringSchema,
    model: z.string().optional(),
    displayName: z.string(),
    description: z.string().optional(),
    knowledgeCutoff: z.string(),
    supportsImageInput: z.boolean(),
    reasoning: z
      .object({
        defaultEffort: z.enum(CATALOG_REASONING_EFFORT_VALUES),
        availableEfforts: z.array(z.enum(CATALOG_REASONING_EFFORT_VALUES)).min(1),
      })
      .strict()
      .optional(),
    runtimeOptions: z.record(z.string(), z.unknown()).optional(),
    runtimeOverrides: z.record(z.string(), z.unknown()).optional(),
    enabled: z.boolean().optional(),
  })
  // Additive Rust fields must not throw away the whole catalog notification on older clients.
  .passthrough();

const providerCatalogEntrySchema = z
  .object({
    id: providerNameSchema,
    name: z.string(),
    models: z.array(providerCatalogModelEntrySchema),
    defaultModel: z.string(),
    state: z.enum(["ready", "empty", "unreachable"]).optional(),
    message: z.string().optional(),
  })
  .passthrough();

const providerCatalogEventSchema = z
  .object({
    type: z.literal("provider_catalog"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    all: z.array(providerCatalogEntrySchema),
    default: z.record(z.string(), z.string()),
    connected: z.array(z.string()),
  })
  .passthrough();

const providerAuthMethodSchema = z
  .object({
    id: nonEmptyTrimmedStringSchema,
    type: z.enum(["api", "oauth"]),
    label: z.string(),
    oauthMode: z.enum(["auto", "code"]).optional(),
    fields: z
      .array(
        z
          .object({
            id: nonEmptyTrimmedStringSchema,
            label: z.string(),
            kind: z.enum(["text", "password"]),
            required: z.boolean().optional(),
            secret: z.boolean().optional(),
            placeholder: z.string().optional(),
          })
          .strict(),
      )
      .optional(),
  })
  .passthrough();

const providerAuthMethodsEventSchema = z
  .object({
    type: z.literal("provider_auth_methods"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    methods: z.record(z.string(), z.array(providerAuthMethodSchema)),
  })
  .passthrough();

const providerAccountSchema = z
  .object({
    email: z.string().optional(),
    name: z.string().optional(),
  })
  .passthrough();

const providerRateLimitWindowSchema = z
  .object({
    usedPercent: z.number().finite(),
    windowSeconds: z.number().finite(),
    resetAfterSeconds: z.number().finite().optional(),
    resetAt: z.string().optional(),
  })
  .passthrough();

const providerCreditsSchema = z
  .object({
    hasCredits: z.boolean(),
    unlimited: z.boolean(),
    balance: z.string().optional(),
  })
  .passthrough();

const providerRateLimitSnapshotSchema = z
  .object({
    limitId: z.string().optional(),
    limitName: z.string().optional(),
    allowed: z.boolean().optional(),
    limitReached: z.boolean().optional(),
    primaryWindow: providerRateLimitWindowSchema.nullable().optional(),
    secondaryWindow: providerRateLimitWindowSchema.nullable().optional(),
    credits: providerCreditsSchema.nullable().optional(),
  })
  .passthrough();

const providerUsageStatusSchema = z
  .object({
    accountId: z.string().optional(),
    email: z.string().optional(),
    planType: z.string().optional(),
    rateLimits: z.array(providerRateLimitSnapshotSchema),
  })
  .passthrough();

const providerStatusEntrySchema = z
  .object({
    provider: providerNameSchema,
    authorized: z.boolean(),
    verified: z.boolean(),
    mode: z.enum(["missing", "error", "api_key", "oauth", "oauth_pending", "local", "credentials"]),
    account: providerAccountSchema.nullable(),
    message: z.string(),
    checkedAt: z.string(),
    methodId: z.string().optional(),
    savedApiKeyMasks: z.record(z.string(), z.string()).optional(),
    savedFieldMasks: z.record(z.string(), z.string()).optional(),
    usage: providerUsageStatusSchema.optional(),
    tokenRecoverable: z.boolean().optional(),
  })
  .passthrough();

const providerStatusEventSchema = z
  .object({
    type: z.literal("provider_status"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    providers: z.array(providerStatusEntrySchema),
  })
  .passthrough();

const codexAppServerSourceSchema = z.enum(["override", "system", "managed", "missing"]);

const codexAppServerInstallStatusSchema = z
  .object({
    available: z.boolean(),
    source: codexAppServerSourceSchema,
    command: z.string().optional(),
    args: z.array(z.string()).optional(),
    version: z.string().optional(),
    pinnedVersion: z.string().optional(),
    pinMatchesCurrent: z.boolean().optional(),
    managedPath: z.string().optional(),
    message: z.string(),
  })
  .passthrough();

const codexAppServerInstallStatusEnvelopeSchema = z
  .object({
    status: codexAppServerInstallStatusSchema,
  })
  .strict();

const providerRuntimeInstallStatusEnvelopeSchema = z
  .object({
    provider: providerNameSchema,
    status: codexAppServerInstallStatusSchema,
  })
  .strict();

const lmStudioLocalStatusSchema = z
  .object({
    installed: z.boolean(),
    running: z.boolean(),
    baseUrl: nonEmptyTrimmedStringSchema,
    canAutoStart: z.boolean(),
    cliPath: z.string().optional(),
    message: z.string().optional(),
    checkedAt: z.string(),
  })
  .passthrough();

const lmStudioLocalStatusEnvelopeSchema = z
  .object({
    status: lmStudioLocalStatusSchema,
  })
  .strict();

const lmStudioLocalStartResultSchema = z
  .object({
    ok: z.boolean(),
    installed: z.boolean(),
    running: z.boolean(),
    baseUrl: nonEmptyTrimmedStringSchema,
    message: z.string().optional(),
  })
  .passthrough();

const lmStudioLocalStartEnvelopeSchema = z
  .object({
    status: lmStudioLocalStartResultSchema,
  })
  .strict();

const libreOfficeRuntimeCheckRequestSchema = cwdRequestSchema
  .extend({
    smoke: z.boolean().optional(),
  })
  .passthrough();

const libreOfficeRuntimeDiagnosticSchema = z
  .object({
    status: z.enum(["available", "unavailable"]),
    checkedAt: z.string(),
    message: z.string(),
    version: z.string().optional(),
    resolvedPath: z.string().optional(),
    smoke: z
      .object({
        ok: z.boolean(),
        durationMs: z.number().nonnegative(),
        sizeBytes: z.number().nonnegative().optional(),
        error: z.string().optional(),
      })
      .strict()
      .optional(),
  })
  .strict();

const libreOfficeRuntimeDiagnosticEnvelopeSchema = z
  .object({
    status: libreOfficeRuntimeDiagnosticSchema,
  })
  .strict();

const runtimeDiagnosticsReadRequestSchema = z.object({}).strict();

const runtimeDiagnosticsProgressSchema = z
  .object({
    phase: z.enum(COWORK_RUNTIME_BOOTSTRAP_PHASES),
    version: z.string(),
    transferredBytes: z.number().finite().nonnegative().nullable(),
    totalBytes: z.number().finite().nonnegative().nullable(),
    percent: z.number().finite().min(0).max(100).nullable(),
  })
  .strict();

const runtimeDiagnosticsStartupSchema = z
  .object({
    ready: z.boolean(),
    error: z.string().nullable().optional(),
    progress: runtimeDiagnosticsProgressSchema.nullable().optional(),
  })
  .strict();

const runtimeDiagnosticsSendQueueSchema = z
  .object({
    queuedSends: z.number().int().nonnegative(),
    droppedDeltas: z.number().int().nonnegative(),
    droppedImportant: z.number().int().nonnegative(),
    serializationFailures: z.number().int().nonnegative(),
    sendFailures: z.number().int().nonnegative(),
    externalSinkFailures: z.number().int().nonnegative(),
    maxQueueDepth: z.number().int().nonnegative(),
    queueDepthByConnection: z.record(z.string(), z.number().int().nonnegative()),
  })
  .strict();

const runtimeDiagnosticsJournalSchema = z
  .object({
    untrustedThreadCount: z.number().int().nonnegative(),
    failedWriteCount: z.number().int().nonnegative(),
    droppedEventCount: z.number().int().nonnegative(),
    pendingThreadCount: z.number().int().nonnegative(),
  })
  .strict();

const runtimeDiagnosticsDbLocksSchema = z
  .object({
    waitCount: z.number().int().nonnegative(),
    timeoutCount: z.number().int().nonnegative(),
    sqliteLockErrorCount: z.number().int().nonnegative(),
    staleRecoveryCount: z.number().int().nonnegative(),
    lastWaitMs: z.number().int().nonnegative(),
    maxWaitMs: z.number().int().nonnegative(),
  })
  .strict();

const runtimeDiagnosticsResultSchema = z
  .object({
    diagnostics: z
      .object({
        startup: runtimeDiagnosticsStartupSchema,
        sendQueue: runtimeDiagnosticsSendQueueSchema,
        journal: runtimeDiagnosticsJournalSchema,
        dbLocks: runtimeDiagnosticsDbLocksSchema,
      })
      .strict(),
  })
  .strict();

const providerAuthChallengeSchema = z
  .object({
    method: z.enum(["auto", "code"]),
    instructions: z.string(),
    url: z.string().optional(),
    command: z.string().optional(),
  })
  .passthrough();

const providerAuthChallengeEventSchema = z
  .object({
    type: z.literal("provider_auth_challenge"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    provider: providerNameSchema,
    methodId: nonEmptyTrimmedStringSchema,
    challenge: providerAuthChallengeSchema,
  })
  .passthrough();

const providerAuthResultEventSchema = z
  .object({
    type: z.literal("provider_auth_result"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    provider: providerNameSchema,
    methodId: nonEmptyTrimmedStringSchema,
    ok: z.boolean(),
    mode: z.enum(["api_key", "oauth", "oauth_pending", "credentials"]).optional(),
    message: z.string(),
  })
  .passthrough();

const mcpServerTransportSchema = z.union([
  z
    .object({
      type: z.literal("stdio"),
      command: nonEmptyTrimmedStringSchema,
      args: z.array(z.string()).optional(),
      env: z.record(z.string(), z.string()).optional(),
      cwd: z.string().optional(),
    })
    .strict(),
  z
    .object({
      type: z.union([z.literal("http"), z.literal("sse")]),
      url: nonEmptyTrimmedStringSchema,
      headers: z.record(z.string(), z.string()).optional(),
    })
    .strict(),
]);

const mcpServerAuthConfigSchema = z.union([
  z
    .object({
      type: z.literal("none"),
    })
    .strict(),
  z
    .object({
      type: z.literal("api_key"),
      headerName: z.string().optional(),
      prefix: z.string().optional(),
      keyId: z.string().optional(),
    })
    .strict(),
  z
    .object({
      type: z.literal("oauth"),
      scope: z.string().optional(),
      resource: z.string().optional(),
      oauthMode: z.enum(["auto", "code"]).optional(),
    })
    .strict(),
]);

const mcpServerConfigSchema = z
  .object({
    name: nonEmptyTrimmedStringSchema,
    transport: mcpServerTransportSchema,
    enabled: z.boolean().optional(),
    required: z.boolean().optional(),
    retries: z.number().int().nonnegative().optional(),
    auth: mcpServerAuthConfigSchema.optional(),
    icon: z.string().optional(),
  })
  .passthrough();

const mcpSessionEventSourceSchema = z.enum(["workspace", "user", "system", "plugin"]);

const mcpServerAuthModeSchema = z.enum([
  "none",
  "missing",
  "api_key",
  "oauth",
  "oauth_pending",
  "error",
]);

// --- MCP server events ---

const mcpServersEventSchema = z
  .object({
    type: z.literal("mcp_servers"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    servers: z.array(
      mcpServerConfigSchema
        .extend({
          source: mcpSessionEventSourceSchema,
          inherited: z.boolean(),
          authMode: mcpServerAuthModeSchema,
          authScope: z.enum(["workspace", "user"]),
          authMessage: z.string(),
          pluginId: z.string().optional(),
          pluginName: z.string().optional(),
          pluginDisplayName: z.string().optional(),
          pluginScope: z.enum(["workspace", "user"]).optional(),
        })
        .passthrough(),
    ),
    files: z.array(
      z
        .object({
          source: mcpSessionEventSourceSchema,
          path: z.string(),
          exists: z.boolean(),
          editable: z.boolean(),
          legacy: z.boolean(),
          parseError: z.string().optional(),
          serverCount: z.number().int().nonnegative(),
          pluginId: z.string().optional(),
          pluginName: z.string().optional(),
          pluginDisplayName: z.string().optional(),
          pluginScope: z.enum(["workspace", "user"]).optional(),
        })
        .strict(),
    ),
    warnings: z.array(z.string()).optional(),
  })
  .passthrough();

const mcpValidationEventSchema = z
  .object({
    type: z.literal("mcp_server_validation"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    name: nonEmptyTrimmedStringSchema,
    ok: z.boolean(),
    mode: mcpServerAuthModeSchema,
    message: z.string(),
    toolCount: z.number().int().nonnegative().optional(),
    tools: z
      .array(
        z
          .object({
            name: nonEmptyTrimmedStringSchema,
            description: z.string().optional(),
          })
          .strict(),
      )
      .optional(),
    latencyMs: z.number().nonnegative().optional(),
  })
  .passthrough();

const mcpAuthChallengeEventSchema = z
  .object({
    type: z.literal("mcp_server_auth_challenge"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    name: nonEmptyTrimmedStringSchema,
    challenge: z
      .object({
        method: z.enum(["auto", "code"]),
        instructions: z.string(),
        url: z.string().optional(),
        expiresAt: z.string().optional(),
      })
      .passthrough(),
  })
  .passthrough();

const mcpAuthResultEventSchema = z
  .object({
    type: z.literal("mcp_server_auth_result"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    name: nonEmptyTrimmedStringSchema,
    ok: z.boolean(),
    mode: mcpServerAuthModeSchema.optional(),
    message: z.string(),
  })
  .passthrough();

const memoryEntrySchema = z
  .object({
    id: nonEmptyTrimmedStringSchema,
    scope: workspaceMemoryScopeSchema,
    content: z.string(),
    createdAt: z.string(),
    updatedAt: z.string(),
  })
  .passthrough();

const memoryListEventSchema = z
  .object({
    type: z.literal("memory_list"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    memories: z.array(memoryEntrySchema),
  })
  .passthrough();

const advancedMemoryEntrySchema = z
  .object({
    slug: z.string(),
    name: z.string(),
    description: z.string(),
    type: z.string(),
    originSessionId: z.string().optional(),
    body: z.string(),
    updatedAt: z.string(),
  })
  .passthrough();

const advancedMemoryListEventSchema = z
  .object({
    type: z.literal("advanced_memory_list"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    folder: z.string(),
    folders: z.array(z.string()),
    memories: z.array(advancedMemoryEntrySchema),
  })
  .passthrough();

const skillImprovementRunHistoryEntrySchema = z
  .object({
    id: z.string(),
    skillName: z.string(),
    status: z.enum(["completed", "failed", "skipped"]),
    startedAt: z.string(),
    finishedAt: z.string(),
    message: z.string(),
    usageCount: z.number().int().nonnegative(),
    error: z.string().optional(),
  })
  .passthrough();

const skillImprovementBackupRecordSchema = z
  .object({
    key: z.string(),
    skillName: z.string(),
    sourceRootDir: z.string(),
    backupRootDir: z.string(),
    createdAt: z.string(),
    restoreMode: z.enum(["copy-back", "delete-shadow"]),
    shadowRootDir: z.string().optional(),
  })
  .passthrough();

const skillImprovementEligibilitySchema = z
  .object({
    skillName: z.string(),
    installationId: z.string(),
    scope: z.enum(["project", "user", "global", "built-in"]),
    enabled: z.boolean(),
    effective: z.boolean(),
    eligible: z.boolean(),
    included: z.boolean(),
    excluded: z.boolean(),
    writable: z.boolean(),
    sourceKind: z.enum(["user", "marketplace", "plugin", "built-in", "invalid"]),
    reason: z.string().optional(),
    rootDir: z.string(),
    skillPath: z.string(),
    hasBackup: z.boolean(),
    pluginName: z.string().optional(),
  })
  .passthrough();

const skillImprovementPendingJobSchema = z
  .object({
    key: z.string(),
    skillName: z.string(),
    runAt: z.string(),
    lastUsageAt: z.string(),
    usageCount: z.number().int().nonnegative(),
    status: z.enum(["pending", "running"]).optional(),
    sources: z.array(z.enum(["skill-tool", "at-mention"])),
    kinds: z.array(z.enum(["tool", "reference"])),
  })
  .passthrough();

// --- Skill improvement events ---

const skillImprovementStatusEventSchema = z
  .object({
    type: z.literal("skill_improvement_status"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    enabled: z.boolean(),
    model: z.string().optional(),
    scope: skillImprovementScopeSchema,
    excludedSkills: z.array(z.string()),
    busy: z.boolean(),
    blockReason: z.string().nullable(),
    pendingJobs: z.array(skillImprovementPendingJobSchema),
    runHistory: z.array(skillImprovementRunHistoryEntrySchema),
    backups: z.array(skillImprovementBackupRecordSchema),
    skills: z.array(skillImprovementEligibilitySchema),
  })
  .passthrough();

const skillSourceSchema = z.enum(["project", "user", "global", "built-in"]);
const skillInstallStateSchema = z.enum(["effective", "shadowed", "disabled", "invalid"]);
const skillInstallOriginKindSchema = z.enum([
  "github",
  "skills.sh",
  "local",
  "manual",
  "bootstrap",
  "unknown",
]);
const skillDescriptionSourceSchema = z.enum(["frontmatter", "directory", "unknown"]);
const skillDiagnosticSeveritySchema = z.enum(["info", "warning", "error"]);
const pluginScopeSchema = z.enum(["workspace", "user"]);
const pluginDiscoveryKindSchema = z.enum(["marketplace", "direct"]);

const skillInterfaceSchema = z
  .object({
    displayName: z.string().optional(),
    shortDescription: z.string().optional(),
    iconSmall: z.string().optional(),
    iconLarge: z.string().optional(),
    defaultPrompt: z.string().optional(),
    agents: z.array(z.string()).optional(),
  })
  .passthrough();

const pluginInterfaceSchema = z
  .object({
    displayName: z.string().optional(),
    shortDescription: z.string().optional(),
    longDescription: z.string().optional(),
    developerName: z.string().optional(),
    category: z.string().optional(),
    capabilities: z.array(z.string()).optional(),
    websiteURL: z.string().optional(),
    privacyPolicyURL: z.string().optional(),
    termsOfServiceURL: z.string().optional(),
    defaultPrompt: z.array(z.string()).optional(),
    brandColor: z.string().optional(),
    composerIcon: z.string().optional(),
    logo: z.string().optional(),
    screenshots: z.array(z.string()).optional(),
  })
  .passthrough();

const skillPluginOwnerSchema = z
  .object({
    pluginId: nonEmptyTrimmedStringSchema,
    name: nonEmptyTrimmedStringSchema,
    displayName: nonEmptyTrimmedStringSchema,
    scope: pluginScopeSchema,
    discoveryKind: pluginDiscoveryKindSchema,
    rootDir: z.string(),
  })
  .strict();

const skillEntrySchema = z
  .object({
    name: nonEmptyTrimmedStringSchema,
    path: z.string(),
    source: skillSourceSchema,
    enabled: z.boolean(),
    triggers: z.array(z.string()),
    description: z.string(),
    interface: skillInterfaceSchema.optional(),
    plugin: skillPluginOwnerSchema.optional(),
  })
  .passthrough();

const skillInstallOriginSchema = z
  .object({
    kind: skillInstallOriginKindSchema,
    url: z.string().optional(),
    repo: z.string().optional(),
    ref: z.string().optional(),
    subdir: z.string().optional(),
    sourcePath: z.string().optional(),
    sourceHash: z.string().optional(),
  })
  .passthrough();

const skillInstallManifestSchema = z
  .object({
    version: z.literal(1),
    installationId: nonEmptyTrimmedStringSchema,
    installedAt: z.string(),
    updatedAt: z.string(),
    origin: skillInstallOriginSchema.optional(),
  })
  .passthrough();

const skillInstallationDiagnosticSchema = z
  .object({
    code: z.string(),
    severity: skillDiagnosticSeveritySchema,
    message: z.string(),
  })
  .strict();

const skillScopeDescriptorSchema = z
  .object({
    scope: skillSourceSchema,
    skillsDir: z.string(),
    disabledSkillsDir: z.string().optional(),
    writable: z.boolean(),
    readable: z.boolean(),
  })
  .strict();

const skillInstallationEntrySchema = z
  .object({
    installationId: nonEmptyTrimmedStringSchema,
    name: nonEmptyTrimmedStringSchema,
    description: z.string(),
    scope: skillSourceSchema,
    enabled: z.boolean(),
    writable: z.boolean(),
    managed: z.boolean(),
    effective: z.boolean(),
    state: skillInstallStateSchema,
    rootDir: z.string(),
    skillPath: z.string().nullable(),
    manifestPath: z.string().optional(),
    path: z.string(),
    triggers: z.array(z.string()),
    descriptionSource: skillDescriptionSourceSchema,
    interface: skillInterfaceSchema.optional(),
    diagnostics: z.array(skillInstallationDiagnosticSchema),
    origin: skillInstallOriginSchema.optional(),
    manifest: skillInstallManifestSchema.optional(),
    shadowedByInstallationId: z.string().optional(),
    shadowedByScope: skillSourceSchema.optional(),
    installedAt: z.string().optional(),
    updatedAt: z.string().optional(),
    fileModifiedAt: z.string().optional(),
    plugin: skillPluginOwnerSchema.optional(),
    installedSourceHash: sourceHashSchema.optional(),
    latestSourceHash: sourceHashSchema.optional(),
    updateAvailable: z.boolean().optional(),
    updateCheckReason: z.string().optional(),
  })
  .passthrough();

const skillMarketplaceMetadataSchema = z
  .object({
    name: nonEmptyTrimmedStringSchema,
    displayName: z.string().optional(),
    category: z.string().optional(),
    installationPolicy: z.string().optional(),
    authenticationPolicy: z.string().optional(),
    sourceHash: sourceHashSchema.optional(),
  })
  .passthrough();

const marketplaceSkillCatalogEntrySchema = z
  .object({
    id: nonEmptyTrimmedStringSchema,
    name: nonEmptyTrimmedStringSchema,
    displayName: nonEmptyTrimmedStringSchema,
    description: z.string(),
    category: z.string(),
    scope: z.literal("user"),
    discoveryKind: z.literal("marketplace"),
    installed: z.literal(false),
    enabled: z.literal(false),
    interface: skillInterfaceSchema.optional(),
    marketplace: skillMarketplaceMetadataSchema,
    installSource: z.string(),
    warnings: z.array(z.string()),
  })
  .passthrough();

const skillCatalogSnapshotSchema = z
  .object({
    scopes: z.array(skillScopeDescriptorSchema),
    effectiveSkills: z.array(skillInstallationEntrySchema),
    installations: z.array(skillInstallationEntrySchema),
    availableSkills: z.array(marketplaceSkillCatalogEntrySchema).default([]),
  })
  .strict();

const pluginSkillSummarySchema = z
  .object({
    name: nonEmptyTrimmedStringSchema,
    rawName: nonEmptyTrimmedStringSchema,
    description: z.string(),
    enabled: z.boolean(),
    rootDir: z.string(),
    skillPath: z.string(),
    triggers: z.array(z.string()),
    interface: skillInterfaceSchema.optional(),
  })
  .passthrough();

const pluginAppSummarySchema = z
  .object({
    id: nonEmptyTrimmedStringSchema,
    displayName: nonEmptyTrimmedStringSchema,
    description: z.string().optional(),
    authType: z.string().optional(),
  })
  .passthrough();

const pluginMarketplaceMetadataSchema = z
  .object({
    name: nonEmptyTrimmedStringSchema,
    displayName: z.string().optional(),
    category: z.string().optional(),
    installationPolicy: z.string().optional(),
    authenticationPolicy: z.string().optional(),
    sourceHash: sourceHashSchema.optional(),
  })
  .passthrough();

const installedPluginCatalogEntrySchema = z
  .object({
    id: nonEmptyTrimmedStringSchema,
    name: nonEmptyTrimmedStringSchema,
    displayName: nonEmptyTrimmedStringSchema,
    description: z.string(),
    scope: pluginScopeSchema,
    discoveryKind: pluginDiscoveryKindSchema,
    installed: z.literal(true),
    enabled: z.boolean(),
    rootDir: z.string(),
    manifestPath: z.string(),
    skillsPath: z.string(),
    mcpPath: z.string().optional(),
    appPath: z.string().optional(),
    version: z.string().optional(),
    authorName: z.string().optional(),
    homepage: z.string().optional(),
    repository: z.string().optional(),
    license: z.string().optional(),
    keywords: z.array(z.string()).optional(),
    interface: pluginInterfaceSchema.optional(),
    marketplace: pluginMarketplaceMetadataSchema.optional(),
    installSource: z.string().optional(),
    installedSourceHash: sourceHashSchema.optional(),
    latestSourceHash: sourceHashSchema.optional(),
    updateAvailable: z.boolean().optional(),
    updateCheckReason: z.string().optional(),
    skills: z.array(pluginSkillSummarySchema),
    mcpServers: z.array(z.string()),
    apps: z.array(pluginAppSummarySchema),
    warnings: z.array(z.string()),
  })
  .passthrough();

const marketplacePluginCatalogEntrySchema = z
  .object({
    id: nonEmptyTrimmedStringSchema,
    name: nonEmptyTrimmedStringSchema,
    displayName: nonEmptyTrimmedStringSchema,
    description: z.string(),
    scope: z.literal("user"),
    discoveryKind: z.literal("marketplace"),
    installed: z.literal(false),
    enabled: z.literal(false),
    interface: pluginInterfaceSchema.optional(),
    marketplace: pluginMarketplaceMetadataSchema,
    installSource: z.string(),
    warnings: z.array(z.string()),
  })
  .passthrough();

const pluginCatalogEntrySchema = z.discriminatedUnion("installed", [
  installedPluginCatalogEntrySchema,
  marketplacePluginCatalogEntrySchema,
]);

const pluginCatalogSnapshotSchema = z
  .object({
    plugins: z.array(installedPluginCatalogEntrySchema),
    availablePlugins: z.array(marketplacePluginCatalogEntrySchema).default([]),
    warnings: z.array(z.string()),
  })
  .strict();

const pluginSourceDescriptorSchema = z
  .object({
    kind: z.enum([
      "github_repo",
      "github_tree",
      "github_blob",
      "github_raw",
      "github_shorthand",
      "local_path",
    ]),
    raw: z.string(),
    displaySource: z.string(),
    url: z.string().optional(),
    repo: z.string().optional(),
    ref: z.string().optional(),
    subdir: z.string().optional(),
    refPath: z.string().optional(),
    localPath: z.string().optional(),
  })
  .passthrough();

const pluginInstallPreviewCandidateSchema = z
  .object({
    pluginId: nonEmptyTrimmedStringSchema,
    displayName: z.string(),
    description: z.string(),
    relativeRootPath: z.string(),
    conflictsWithPluginId: z.string().optional(),
    conflictsWithScope: pluginScopeSchema.optional(),
    wouldBePrimary: z.boolean(),
    diagnostics: z.array(skillInstallationDiagnosticSchema),
  })
  .passthrough();

const pluginInstallPreviewSchema = z
  .object({
    source: pluginSourceDescriptorSchema,
    targetScope: pluginScopeSchema,
    candidates: z.array(pluginInstallPreviewCandidateSchema),
    warnings: z.array(z.string()),
  })
  .passthrough();

const skillSourceDescriptorSchema = z
  .object({
    kind: z.enum([
      "skills.sh",
      "github_repo",
      "github_tree",
      "github_blob",
      "github_raw",
      "github_shorthand",
      "local_path",
    ]),
    raw: z.string(),
    displaySource: z.string(),
    url: z.string().optional(),
    repo: z.string().optional(),
    ref: z.string().optional(),
    subdir: z.string().optional(),
    refPath: z.string().optional(),
    localPath: z.string().optional(),
    requestedSkillName: z.string().optional(),
  })
  .passthrough();

const skillInstallPreviewCandidateSchema = z
  .object({
    name: nonEmptyTrimmedStringSchema,
    description: z.string(),
    relativeRootPath: z.string(),
    conflictsWithInstallationId: z.string().optional(),
    conflictsWithScope: skillSourceSchema.optional(),
    wouldBeEffective: z.boolean(),
    shadowedInstallationIds: z.array(z.string()),
    diagnostics: z.array(skillInstallationDiagnosticSchema),
  })
  .strict();

const skillInstallPreviewSchema = z
  .object({
    source: skillSourceDescriptorSchema,
    targetScope: targetScopeSchema,
    candidates: z.array(skillInstallPreviewCandidateSchema),
    warnings: z.array(z.string()),
  })
  .strict();

const skillUpdateCheckResultSchema = z
  .object({
    installationId: nonEmptyTrimmedStringSchema,
    canUpdate: z.boolean(),
    reason: z.string().optional(),
    preview: skillInstallPreviewSchema.optional(),
    installedSourceHash: sourceHashSchema.optional(),
    latestSourceHash: sourceHashSchema.optional(),
  })
  .strict();

// --- Skills catalog events ---

const skillsListEventSchema = z
  .object({
    type: z.literal("skills_list"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    skills: z.array(skillEntrySchema),
  })
  .passthrough();

const skillsCatalogEventSchema = z
  .object({
    type: z.literal("skills_catalog"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    catalog: skillCatalogSnapshotSchema,
    availableSkillsPartial: z.boolean().optional(),
    mutationBlocked: z.boolean(),
    clearedMutationPendingKeys: z.array(z.string()).optional(),
    mutationBlockedReason: z.string().optional(),
  })
  .passthrough();

const skillContentEventSchema = z
  .object({
    type: z.literal("skill_content"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    skill: skillEntrySchema,
    content: z.string(),
  })
  .passthrough();

const skillInstallationEventSchema = z
  .object({
    type: z.literal("skill_installation"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    installation: skillInstallationEntrySchema.nullable(),
    content: z.string().nullable().optional(),
  })
  .passthrough();

const skillInstallPreviewEventSchema = z
  .object({
    type: z.literal("skill_install_preview"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    preview: skillInstallPreviewSchema,
    fromUserPreviewRequest: z.boolean().optional(),
  })
  .passthrough();

const skillInstallUpdateCheckEventSchema = z
  .object({
    type: z.literal("skill_installation_update_check"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    result: skillUpdateCheckResultSchema,
  })
  .passthrough();

// --- Plugins catalog events ---

const pluginsCatalogEventSchema = z
  .object({
    type: z.literal("plugins_catalog"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    catalog: pluginCatalogSnapshotSchema,
    availablePluginsPartial: z.boolean().optional(),
    clearedMutationPendingKeys: z.array(z.string()).optional(),
  })
  .passthrough();

const pluginInstallPreviewEventSchema = z
  .object({
    type: z.literal("plugin_install_preview"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    preview: pluginInstallPreviewSchema,
    fromUserPreviewRequest: z.boolean().optional(),
  })
  .passthrough();

const pluginUpdateCheckResultSchema = z
  .object({
    pluginId: nonEmptyTrimmedStringSchema,
    scope: pluginScopeSchema.optional(),
    canUpdate: z.boolean(),
    reason: z.string().optional(),
    preview: pluginInstallPreviewSchema.optional(),
    installedSourceHash: sourceHashSchema.optional(),
    latestSourceHash: sourceHashSchema.optional(),
  })
  .strict();

const pluginUpdateCheckEventSchema = z
  .object({
    type: z.literal("plugin_update_check"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    result: pluginUpdateCheckResultSchema,
  })
  .passthrough();

const pluginDetailEventSchema = z
  .object({
    type: z.literal("plugin_detail"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    plugin: pluginCatalogEntrySchema.nullable(),
  })
  .passthrough();

const marketplaceListEntrySchema = z
  .object({
    id: nonEmptyTrimmedStringSchema,
    repo: nonEmptyTrimmedStringSchema,
    ref: nonEmptyTrimmedStringSchema,
    url: nonEmptyTrimmedStringSchema,
    marketplacePath: nonEmptyTrimmedStringSchema,
    builtIn: z.boolean(),
    displayName: z.string().optional(),
    pluginCount: z.number().optional(),
    skillCount: z.number().optional(),
    fetchError: z.string().optional(),
    addedAt: z.string().optional(),
  })
  .passthrough();

const marketplacesListEventSchema = z
  .object({
    type: z.literal("marketplaces_list"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    marketplaces: z.array(marketplaceListEntrySchema),
  })
  .passthrough();

const marketplaceDetailPluginEntrySchema = z
  .object({
    name: nonEmptyTrimmedStringSchema,
    displayName: nonEmptyTrimmedStringSchema,
    category: z.string().optional(),
    icon: z.string().optional(),
    installed: z.boolean(),
    enabled: z.boolean().optional(),
    installSource: z.string().optional(),
    skills: z.array(z.string()),
    mcpServers: z.array(z.string()),
  })
  .passthrough();

const marketplaceDetailSkillEntrySchema = z
  .object({
    name: nonEmptyTrimmedStringSchema,
    displayName: nonEmptyTrimmedStringSchema,
    category: z.string().optional(),
    icon: z.string().optional(),
    installed: z.boolean(),
    enabled: z.boolean().optional(),
    installSource: z.string().optional(),
  })
  .passthrough();

const marketplaceDetailConnectorEntrySchema = z
  .object({
    name: nonEmptyTrimmedStringSchema,
    pluginName: nonEmptyTrimmedStringSchema,
    pluginDisplayName: nonEmptyTrimmedStringSchema,
    installed: z.boolean(),
  })
  .passthrough();

const marketplaceDetailEventSchema = z
  .object({
    type: z.literal("marketplace_detail"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    detail: z
      .object({
        source: marketplaceListEntrySchema,
        plugins: z.array(marketplaceDetailPluginEntrySchema),
        skills: z.array(marketplaceDetailSkillEntrySchema),
        connectors: z.array(marketplaceDetailConnectorEntrySchema),
      })
      .passthrough(),
  })
  .passthrough();

const pluginMutationResultEventSchema = z.union([
  skillsListEventSchema,
  skillsCatalogEventSchema,
  pluginsCatalogEventSchema,
  mcpServersEventSchema,
]);

const pluginInstallResultEventSchema = z.union([
  pluginInstallPreviewEventSchema,
  pluginMutationResultEventSchema,
  pluginDetailEventSchema,
]);

const importableItemSchema = z
  .object({
    kind: z.enum(["plugin", "skill"]),
    source: z.enum(["claude", "codex"]),
    id: z.string(),
    displayName: z.string(),
    description: z.string(),
    version: z.string().optional(),
    sourcePath: z.string(),
    alreadyInstalledGlobal: z.boolean(),
    alreadyInstalledWorkspace: z.boolean(),
    diagnostics: z.array(z.object({ code: z.string(), message: z.string() }).passthrough()),
    conversionRequired: z.boolean().optional(),
  })
  .passthrough();

const importListEventSchema = z
  .object({
    type: z.literal("import_list"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    source: z.enum(["claude", "codex"]),
    kind: z.enum(["plugin", "skill"]),
    homeExists: z.boolean(),
    items: z.array(importableItemSchema),
  })
  .passthrough();

const sessionBackupPublicCheckpointSchema = z
  .object({
    id: nonEmptyTrimmedStringSchema,
    index: z.number().int().positive(),
    createdAt: z.string(),
    trigger: z.enum(["initial", "auto", "manual"]),
    changed: z.boolean(),
    patchBytes: z.number().int().nonnegative(),
  })
  .strict();

const workspaceBackupEntrySchema = z
  .object({
    targetSessionId: nonEmptyTrimmedStringSchema,
    title: z.string().nullable().optional(),
    provider: z.string().nullable().optional(),
    model: z.string().nullable().optional(),
    lifecycle: z.enum(["active", "closed", "deleted"]),
    status: z.enum(["initializing", "ready", "disabled", "failed"]),
    workingDirectory: z.string(),
    backupDirectory: z.string().nullable(),
    originalSnapshotKind: z.enum(["pending", "directory", "tar_gz"]),
    originalSnapshotBytes: z.number().int().nonnegative().nullable(),
    checkpointBytesTotal: z.number().int().nonnegative().nullable(),
    totalBytes: z.number().int().nonnegative().nullable(),
    checkpoints: z.array(sessionBackupPublicCheckpointSchema),
    createdAt: z.string(),
    updatedAt: z.string(),
    closedAt: z.string().optional(),
    failureReason: z.string().optional(),
  })
  .passthrough();

const workspaceBackupsEventSchema = z
  .object({
    type: z.literal("workspace_backups"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    workspacePath: z.string(),
    backups: z.array(workspaceBackupEntrySchema),
  })
  .passthrough();

const workspaceBackupDeltaFileSchema = z
  .object({
    path: z.string(),
    change: z.enum(["added", "modified", "deleted"]),
    kind: z.enum(["file", "directory", "symlink"]),
  })
  .strict();

const workspaceBackupDeltaEventSchema = z
  .object({
    type: z.literal("workspace_backup_delta"),
    sessionId: nonEmptyTrimmedStringSchema.optional(),
    targetSessionId: nonEmptyTrimmedStringSchema,
    checkpointId: nonEmptyTrimmedStringSchema,
    baselineLabel: z.string(),
    currentLabel: z.string(),
    counts: z
      .object({
        added: z.number().int().nonnegative(),
        modified: z.number().int().nonnegative(),
        deleted: z.number().int().nonnegative(),
      })
      .strict(),
    files: z.array(workspaceBackupDeltaFileSchema),
    truncated: z.boolean(),
  })
  .passthrough();

const providerCatalogReadRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    refresh: z.boolean().optional(),
    provider: providerNameSchema.optional(),
  })
  .strict();

const providerAuthMethodsReadRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
  })
  .strict();

const providerStatusRefreshRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    refreshBedrockDiscovery: z.boolean().optional(),
  })
  .strict();

const nativeToolSearchKindSchema = z.enum([
  "openAiResponses",
  "openRouterResponses",
  "anthropicBm25",
  "anthropicRegex",
]);

const nativeProgrammaticToolCallingKindSchema = z.enum([
  "openAiResponses",
  "anthropicCodeExecution20260120",
  "codexCodeMode",
]);

const endpointCapabilitySourceSchema = z.enum([
  "staticClassifier",
  "endpointCheck",
  "runtimeFallback",
]);

const endpointToolCapabilitiesSchema = z
  .object({
    provider: z.string(),
    modelId: z.string(),
    endpointHost: z.string().optional(),
    nativeToolSearch: nativeToolSearchKindSchema.optional(),
    nativeProgrammaticToolCalling: nativeProgrammaticToolCallingKindSchema.optional(),
    source: endpointCapabilitySourceSchema,
    checkedAtMs: z.number().int().nonnegative().optional(),
    detail: z.string().optional(),
  })
  .passthrough();

const providerCapabilitiesCheckRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    threadId: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema.optional(),
    model: optionalNonEmptyTrimmedStringSchema,
    baseUrl: optionalNonEmptyTrimmedStringSchema,
    strategy: toolCallingStrategySchema.optional(),
    refresh: z.boolean().optional(),
  })
  .strict();

const providerCapabilitiesCheckResultSchema = z
  .object({
    provider: providerNameSchema,
    model: z.string(),
    strategy: toolCallingStrategySchema,
    capabilities: endpointToolCapabilitiesSchema,
  })
  .passthrough();

const providerCustomModelMutationRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema,
    modelId: nonEmptyTrimmedStringSchema,
  })
  .strict();

const providerModelSetEnabledRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema,
    models: z
      .array(
        z
          .object({
            id: nonEmptyTrimmedStringSchema,
            enabled: z.boolean(),
          })
          .strict(),
      )
      .min(1),
  })
  .strict();

const providerModelResetEnabledRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema,
  })
  .strict();

const providerModelSetCompactionRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema,
    model: nonEmptyTrimmedStringSchema,
    compaction: z.enum(["disabled", "auto"]),
  })
  .strict();

const providerCodexAppServerStatusRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    checkLatest: z.boolean().optional(),
  })
  .strict();

const providerCodexAppServerUpdateRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    force: z.boolean().optional(),
  })
  .strict();

const providerRuntimeStatusRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema,
    checkLatest: z.boolean().optional(),
  })
  .strict();

const providerRuntimeUpdateRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema,
    force: z.boolean().optional(),
  })
  .strict();

const providerLmStudioLocalStatusRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    baseUrl: optionalNonEmptyTrimmedStringSchema,
  })
  .strict();

const providerLmStudioLocalStartRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    baseUrl: optionalNonEmptyTrimmedStringSchema,
    timeoutMs: z.number().int().positive().max(60_000).optional(),
  })
  .strict();

const providerAuthAuthorizeRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema,
    methodId: nonEmptyTrimmedStringSchema,
  })
  .strict();

const providerAuthLogoutRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema,
  })
  .strict();

const providerAuthCallbackRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema,
    methodId: nonEmptyTrimmedStringSchema,
    code: z.string().optional(),
  })
  .strict();

const providerAuthSetApiKeyRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema,
    methodId: nonEmptyTrimmedStringSchema,
    apiKey: z.string(),
  })
  .strict();

const providerAuthSetConfigRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema,
    methodId: nonEmptyTrimmedStringSchema,
    values: z.record(z.string(), z.string()),
  })
  .strict();

const providerAuthCopyApiKeyRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema,
    sourceProvider: providerNameSchema,
  })
  .strict();

const mcpServersReadRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
  })
  .strict();

const editableMcpServerSourceSchema = z.enum(["workspace", "user"]);

const mcpServerUpsertRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    source: editableMcpServerSourceSchema.optional(),
    server: mcpServerConfigSchema,
    previousName: z.string().optional(),
  })
  .strict();

const mcpServerDeleteRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    source: editableMcpServerSourceSchema.optional(),
    name: nonEmptyTrimmedStringSchema,
  })
  .strict();

const mcpServerSetEnabledRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    name: nonEmptyTrimmedStringSchema,
    source: mcpSessionEventSourceSchema,
    enabled: z.boolean(),
    pluginId: z.string().trim().min(1).optional(),
    pluginScope: z.enum(["workspace", "user"]).optional(),
  })
  .strict();

const mcpServerValidateRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    name: nonEmptyTrimmedStringSchema,
    source: mcpSessionEventSourceSchema.optional(),
    pluginId: z.string().trim().min(1).optional(),
    pluginScope: pluginScopeSchema.optional(),
  })
  .strict();

const mcpServerAuthAuthorizeRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    name: nonEmptyTrimmedStringSchema,
    source: mcpSessionEventSourceSchema.optional(),
    pluginId: z.string().trim().min(1).optional(),
    pluginScope: pluginScopeSchema.optional(),
  })
  .strict();

const mcpServerAuthCallbackRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    name: nonEmptyTrimmedStringSchema,
    source: mcpSessionEventSourceSchema.optional(),
    pluginId: z.string().trim().min(1).optional(),
    pluginScope: pluginScopeSchema.optional(),
    code: z.string().optional(),
  })
  .strict();

const mcpServerAuthSetApiKeyRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    name: nonEmptyTrimmedStringSchema,
    source: mcpSessionEventSourceSchema.optional(),
    pluginId: z.string().trim().min(1).optional(),
    pluginScope: pluginScopeSchema.optional(),
    apiKey: z.string(),
  })
  .strict();

const agentProfilesCatalogReadRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
  })
  .strict();

const agentProfilesUpsertRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    profile: agentProfileUpsertInputSchema,
  })
  .strict();

const agentProfilesDeleteRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    scope: agentProfileScopeSchema,
    id: nonEmptyTrimmedStringSchema,
  })
  .strict();

const agentProfilesCopyRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    copy: agentProfileCopyInputSchema,
  })
  .strict();

const agentProfilesWorkspaceAvailabilitySetRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    id: nonEmptyTrimmedStringSchema,
    disabled: z.boolean(),
  })
  .strict();

const skillsCatalogReadRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
  })
  .strict();

const skillsListRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
  })
  .strict();

const skillsReadRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    skillName: nonEmptyTrimmedStringSchema,
  })
  .strict();

const skillsMutationRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    skillName: nonEmptyTrimmedStringSchema,
  })
  .strict();

const skillInstallationReadRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    installationId: nonEmptyTrimmedStringSchema,
  })
  .strict();

const skillsInstallPreviewRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    sourceInput: z.string(),
    targetScope: targetScopeSchema,
  })
  .strict();

const skillsInstallRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    sourceInput: z.string(),
    targetScope: targetScopeSchema,
  })
  .strict();

const skillInstallationMutationRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    installationId: nonEmptyTrimmedStringSchema,
  })
  .strict();

const pluginCatalogReadRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
  })
  .strict();

const pluginReadRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    pluginId: nonEmptyTrimmedStringSchema,
    scope: pluginScopeSchema.optional(),
  })
  .strict();

const pluginMutationRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    pluginId: nonEmptyTrimmedStringSchema,
    scope: pluginScopeSchema.optional(),
  })
  .strict();

const pluginsInstallPreviewRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    sourceInput: z.string(),
    targetScope: z.enum(["workspace", "user"]),
  })
  .strict();

const pluginsInstallRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    sourceInput: z.string(),
    targetScope: z.enum(["workspace", "user"]),
  })
  .strict();

const marketplacesReadRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
  })
  .strict();

const marketplacesDetailRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    id: nonEmptyTrimmedStringSchema,
  })
  .strict();

const marketplacesAddRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    sourceInput: nonEmptyTrimmedStringSchema,
  })
  .strict();

const marketplacesRemoveRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    id: nonEmptyTrimmedStringSchema,
  })
  .strict();

const importListRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    source: z.enum(["claude", "codex"]),
    kind: z.enum(["plugin", "skill"]),
  })
  .strict();

const importPluginRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    source: z.enum(["claude", "codex"]),
    sourcePath: nonEmptyTrimmedStringSchema,
    conversionRequired: z.boolean(),
    targetScope: z.enum(["workspace", "user"]),
  })
  .strict();

const importSkillRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    source: z.enum(["claude", "codex"]),
    sourcePath: nonEmptyTrimmedStringSchema,
    targetScope: z.enum(["workspace", "user"]),
  })
  .strict();

const skillInstallationCopyRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    installationId: nonEmptyTrimmedStringSchema,
    targetScope: targetScopeSchema,
  })
  .strict();

const memoryListRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    scope: workspaceMemoryScopeSchema.optional(),
  })
  .strict();

const memoryUpsertRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    scope: workspaceMemoryScopeSchema,
    id: z.string().optional(),
    content: z.string(),
    mode: z.enum(["create", "upsert"]).optional(),
  })
  .strict();

const memoryDeleteRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    scope: workspaceMemoryScopeSchema,
    id: nonEmptyTrimmedStringSchema,
  })
  .strict();

const advancedMemoryCurrentListRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
  })
  .strict();

const advancedMemoryCurrentUpsertRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    slug: z.string().optional(),
    name: z.string(),
    description: z.string(),
    type: z.string().optional(),
    body: z.string(),
  })
  .strict();

const advancedMemoryCurrentDeleteRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    slug: nonEmptyTrimmedStringSchema,
  })
  .strict();

const advancedMemoryCurrentGenerateRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    threadId: nonEmptyTrimmedStringSchema,
  })
  .strict();

const advancedMemoryFolderListRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    folder: nonEmptyTrimmedStringSchema,
  })
  .strict();

const advancedMemoryFolderUpsertRequestSchema = advancedMemoryCurrentUpsertRequestSchema
  .extend({
    folder: nonEmptyTrimmedStringSchema,
  })
  .strict();

const advancedMemoryFolderDeleteRequestSchema = advancedMemoryCurrentDeleteRequestSchema
  .extend({
    folder: nonEmptyTrimmedStringSchema,
  })
  .strict();

const advancedMemoryFolderGenerateRequestSchema = advancedMemoryCurrentGenerateRequestSchema
  .extend({
    folder: nonEmptyTrimmedStringSchema,
  })
  .strict();

const workspaceBackupsReadRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
  })
  .strict();

const workspaceBackupsDeltaReadRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    targetSessionId: nonEmptyTrimmedStringSchema,
    checkpointId: nonEmptyTrimmedStringSchema,
  })
  .strict();

const workspaceBackupsCheckpointRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    targetSessionId: nonEmptyTrimmedStringSchema,
  })
  .strict();

const workspaceBackupsRestoreRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    targetSessionId: nonEmptyTrimmedStringSchema,
    checkpointId: z.string().optional(),
  })
  .strict();

const workspaceBackupsDeleteCheckpointRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    targetSessionId: nonEmptyTrimmedStringSchema,
    checkpointId: nonEmptyTrimmedStringSchema,
  })
  .strict();

const workspaceBackupsDeleteEntryRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    targetSessionId: nonEmptyTrimmedStringSchema,
  })
  .strict();

const skillImprovementStatusRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
  })
  .strict();

const skillImprovementRunRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    skillName: optionalNonEmptyTrimmedStringSchema,
  })
  .strict();

const skillImprovementRestoreRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    skillName: nonEmptyTrimmedStringSchema,
  })
  .strict();

const sessionStateReadRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
  })
  .strict();

const sessionDefaultsApplyRequestSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    threadId: optionalNonEmptyTrimmedStringSchema,
    provider: providerNameSchema.optional(),
    model: optionalNonEmptyTrimmedStringSchema,
    enableMcp: z.boolean().optional(),
    config: z
      .object({
        backupsEnabled: z.boolean().optional(),
        advancedMemory: z.boolean().optional(),
        memoryGenerationModel: z.string().optional(),
        clearMemoryGenerationModel: z.boolean().optional(),
        skillImprovementEnabled: z.boolean().optional(),
        skillImprovementModel: z.string().optional(),
        clearSkillImprovementModel: z.boolean().optional(),
        skillImprovementScope: skillImprovementScopeSchema.optional(),
        skillImprovementExcludedSkills: z.array(z.string()).optional(),
        toolOutputOverflowChars: z.number().int().nullable().optional(),
        clearToolOutputOverflowChars: z.boolean().optional(),
        toolCalling: toolCallingPatchSchema.optional(),
        clearToolCalling: z.boolean().optional(),
        preferredChildModel: z.string().optional(),
        childModelRoutingMode: childModelRoutingModeSchema.optional(),
        preferredChildModelRef: z.string().optional(),
        allowedChildModelRefs: z.array(z.string()).optional(),
        workflowMaxConcurrentAgents: z.number().int().min(1).max(16).optional(),
        providerOptions: editableProviderOptionsSchema.optional(),
        clearProviderOptions: z.boolean().optional(),
        userName: z.string().optional(),
        userProfile: userProfileSchema.optional(),
        featureFlags: z
          .object({
            workspace: workspaceFeatureFlagOverridesSchema.optional(),
          })
          .passthrough()
          .optional(),
      })
      .passthrough()
      .optional(),
  })
  .strict()
  .refine((request) => (request.provider === undefined) === (request.model === undefined), {
    message: "provider and model must be supplied together",
  });

const officeVersionSchema = z
  .object({
    modifiedAtMs: z.number(),
    changeTimeMs: z.number(),
    size: z.number().int().nonnegative(),
    fingerprint: nonEmptyTrimmedStringSchema,
  })
  .strict();

const officeFormatting = {
  bold: z.boolean().optional(),
  italic: z.boolean().optional(),
  underline: z.boolean().optional(),
};
const officeRangesSchema = z.array(
  z
    .object({
      start: z.number().int().nonnegative(),
      end: z.number().int().nonnegative(),
      ...officeFormatting,
    })
    .strict(),
);
const officeFileSchema = z
  .object({
    cwd: optionalNonEmptyTrimmedStringSchema,
    path: nonEmptyTrimmedStringSchema,
  })
  .strict();
const officeOpenSchema = officeFileSchema.extend({ includeFile: z.boolean().optional() });
const officeSaveSchema = officeFileSchema.extend({
  expectedFileVersion: officeVersionSchema,
  changes: z
    .array(
      z
        .object({
          id: nonEmptyTrimmedStringSchema,
          text: z.string().optional(),
          style: z.enum(["Normal", "Title", "Heading1", "Heading2"]).optional(),
          ...officeFormatting,
          ranges: officeRangesSchema.optional(),
        })
        .strict(),
    )
    .max(50_000),
  slideOrder: z
    .array(z.number().int().nonnegative())
    .max(10_000)
    .refine((order) => new Set(order).size === order.length)
    .optional(),
  file: nonEmptyTrimmedStringSchema.optional(),
  saveAs: optionalNonEmptyTrimmedStringSchema,
});

const officeResultSchema = z.discriminatedUnion("ok", [
  z
    .object({
      ok: z.literal(true),
      path: nonEmptyTrimmedStringSchema,
      version: officeVersionSchema,
      kind: z.enum(["word", "slides"]),
      pageCount: z.number().int().nonnegative(),
      blocks: z.array(
        z
          .object({
            id: nonEmptyTrimmedStringSchema,
            page: z.number().int().nonnegative(),
            label: z.string(),
            text: z.string(),
            style: z.string().optional(),
            bold: z.boolean(),
            italic: z.boolean(),
            underline: z.boolean(),
            ranges: officeRangesSchema.optional(),
            rect: z
              .object({
                x: z.number(),
                y: z.number(),
                width: z.number(),
                height: z.number(),
              })
              .strict()
              .optional(),
          })
          .strict(),
      ),
      file: nonEmptyTrimmedStringSchema.optional(),
    })
    .strict(),
  z
    .object({
      ok: z.literal(false),
      error: z
        .object({
          kind: z.enum([
            "unsupported_format",
            "not_found",
            "outside_workspace",
            "parse_error",
            "conflict",
            "write_error",
            "too_large",
          ]),
          message: z.string(),
        })
        .strict(),
    })
    .strict(),
]);

// --- Control request/result registries ---

export const jsonRpcControlRequestSchemas = {
  "cowork/workspace/office/open": officeOpenSchema,
  "cowork/workspace/office/save": officeSaveSchema,
  "cowork/provider/catalog/read": providerCatalogReadRequestSchema,
  "cowork/provider/authMethods/read": providerAuthMethodsReadRequestSchema,
  "cowork/provider/status/refresh": providerStatusRefreshRequestSchema,
  "cowork/provider/capabilities/check": providerCapabilitiesCheckRequestSchema,
  "cowork/provider/codexAppServer/status": providerCodexAppServerStatusRequestSchema,
  "cowork/provider/codexAppServer/update": providerCodexAppServerUpdateRequestSchema,
  "cowork/provider/runtime/status": providerRuntimeStatusRequestSchema,
  "cowork/provider/runtime/update": providerRuntimeUpdateRequestSchema,
  "cowork/provider/lmstudio/local/status": providerLmStudioLocalStatusRequestSchema,
  "cowork/provider/lmstudio/local/start": providerLmStudioLocalStartRequestSchema,
  "cowork/runtime/libreoffice/check": libreOfficeRuntimeCheckRequestSchema,
  "cowork/runtime/diagnostics/read": runtimeDiagnosticsReadRequestSchema,
  "cowork/provider/auth/authorize": providerAuthAuthorizeRequestSchema,
  "cowork/provider/auth/logout": providerAuthLogoutRequestSchema,
  "cowork/provider/auth/callback": providerAuthCallbackRequestSchema,
  "cowork/provider/auth/setApiKey": providerAuthSetApiKeyRequestSchema,
  "cowork/provider/auth/setConfig": providerAuthSetConfigRequestSchema,
  "cowork/provider/auth/copyApiKey": providerAuthCopyApiKeyRequestSchema,
  "cowork/provider/customModel/add": providerCustomModelMutationRequestSchema,
  "cowork/provider/customModel/delete": providerCustomModelMutationRequestSchema,
  "cowork/provider/model/setEnabled": providerModelSetEnabledRequestSchema,
  "cowork/provider/model/resetEnabled": providerModelResetEnabledRequestSchema,
  "cowork/provider/model/setCompaction": providerModelSetCompactionRequestSchema,
  "cowork/mcp/servers/read": mcpServersReadRequestSchema,
  "cowork/mcp/server/upsert": mcpServerUpsertRequestSchema,
  "cowork/mcp/server/delete": mcpServerDeleteRequestSchema,
  "cowork/mcp/server/setEnabled": mcpServerSetEnabledRequestSchema,
  "cowork/mcp/server/validate": mcpServerValidateRequestSchema,
  "cowork/mcp/server/auth/authorize": mcpServerAuthAuthorizeRequestSchema,
  "cowork/mcp/server/auth/callback": mcpServerAuthCallbackRequestSchema,
  "cowork/mcp/server/auth/setApiKey": mcpServerAuthSetApiKeyRequestSchema,
  "cowork/agentProfiles/catalog/read": agentProfilesCatalogReadRequestSchema,
  "cowork/agentProfiles/upsert": agentProfilesUpsertRequestSchema,
  "cowork/agentProfiles/delete": agentProfilesDeleteRequestSchema,
  "cowork/agentProfiles/copy": agentProfilesCopyRequestSchema,
  "cowork/agentProfiles/workspaceAvailability/set":
    agentProfilesWorkspaceAvailabilitySetRequestSchema,
  "cowork/connectors/openai-native/list": cwdRequestSchema,
  "cowork/connectors/openai-native/refresh": cwdRequestSchema,
  "cowork/connectors/openai-native/setEnabled": cwdRequestSchema
    .extend({
      connectorId: nonEmptyTrimmedStringSchema,
      enabled: z.boolean(),
    })
    .passthrough(),
  "cowork/skills/catalog/read": skillsCatalogReadRequestSchema,
  "cowork/skills/list": skillsListRequestSchema,
  "cowork/skills/read": skillsReadRequestSchema,
  "cowork/skills/disable": skillsMutationRequestSchema,
  "cowork/skills/enable": skillsMutationRequestSchema,
  "cowork/skills/delete": skillsMutationRequestSchema,
  "cowork/skills/installation/read": skillInstallationReadRequestSchema,
  "cowork/skills/install/preview": skillsInstallPreviewRequestSchema,
  "cowork/skills/install": skillsInstallRequestSchema,
  "cowork/skills/installation/enable": skillInstallationMutationRequestSchema,
  "cowork/skills/installation/disable": skillInstallationMutationRequestSchema,
  "cowork/skills/installation/delete": skillInstallationMutationRequestSchema,
  "cowork/skills/installation/update": skillInstallationMutationRequestSchema,
  "cowork/skills/installation/copy": skillInstallationCopyRequestSchema,
  "cowork/skills/installation/checkUpdate": skillInstallationMutationRequestSchema,
  "cowork/plugins/catalog/read": pluginCatalogReadRequestSchema,
  "cowork/plugins/read": pluginReadRequestSchema,
  "cowork/plugins/enable": pluginMutationRequestSchema,
  "cowork/plugins/disable": pluginMutationRequestSchema,
  "cowork/plugins/delete": pluginMutationRequestSchema,
  "cowork/plugins/checkUpdate": pluginMutationRequestSchema,
  "cowork/plugins/update": pluginMutationRequestSchema,
  "cowork/plugins/install/preview": pluginsInstallPreviewRequestSchema,
  "cowork/plugins/install": pluginsInstallRequestSchema,
  "cowork/marketplaces/read": marketplacesReadRequestSchema,
  "cowork/marketplaces/detail": marketplacesDetailRequestSchema,
  "cowork/marketplaces/add": marketplacesAddRequestSchema,
  "cowork/marketplaces/remove": marketplacesRemoveRequestSchema,
  "cowork/import/list": importListRequestSchema,
  "cowork/import/plugin": importPluginRequestSchema,
  "cowork/import/skill": importSkillRequestSchema,
  "cowork/memory/list": memoryListRequestSchema,
  "cowork/memory/upsert": memoryUpsertRequestSchema,
  "cowork/memory/delete": memoryDeleteRequestSchema,
  "cowork/memory/advanced/list": advancedMemoryCurrentListRequestSchema,
  "cowork/memory/advanced/upsert": advancedMemoryCurrentUpsertRequestSchema,
  "cowork/memory/advanced/delete": advancedMemoryCurrentDeleteRequestSchema,
  "cowork/memory/advanced/generate": advancedMemoryCurrentGenerateRequestSchema,
  "cowork/memory/advanced/folder/list": advancedMemoryFolderListRequestSchema,
  "cowork/memory/advanced/folder/upsert": advancedMemoryFolderUpsertRequestSchema,
  "cowork/memory/advanced/folder/delete": advancedMemoryFolderDeleteRequestSchema,
  "cowork/memory/advanced/folder/generate": advancedMemoryFolderGenerateRequestSchema,
  "cowork/backups/workspace/read": workspaceBackupsReadRequestSchema,
  "cowork/backups/workspace/delta/read": workspaceBackupsDeltaReadRequestSchema,
  "cowork/backups/workspace/checkpoint": workspaceBackupsCheckpointRequestSchema,
  "cowork/backups/workspace/restore": workspaceBackupsRestoreRequestSchema,
  "cowork/backups/workspace/deleteCheckpoint": workspaceBackupsDeleteCheckpointRequestSchema,
  "cowork/backups/workspace/deleteEntry": workspaceBackupsDeleteEntryRequestSchema,
  "cowork/skills/improvement/status": skillImprovementStatusRequestSchema,
  "cowork/skills/improvement/run": skillImprovementRunRequestSchema,
  "cowork/skills/improvement/restore": skillImprovementRestoreRequestSchema,
  "cowork/session/delete": z
    .object({
      cwd: optionalNonEmptyTrimmedStringSchema,
      targetSessionId: nonEmptyTrimmedStringSchema,
      ifArchivedAt: z.string().min(1).optional(),
    })
    .strict(),
  "cowork/session/state/read": sessionStateReadRequestSchema,
  "cowork/session/defaults/apply": sessionDefaultsApplyRequestSchema,
} as const;

export const jsonRpcControlResultSchemas = {
  "cowork/workspace/office/open": officeResultSchema,
  "cowork/workspace/office/save": officeResultSchema,
  "cowork/provider/catalog/read": sessionEventEnvelope(providerCatalogEventSchema),
  "cowork/provider/authMethods/read": sessionEventEnvelope(providerAuthMethodsEventSchema),
  "cowork/provider/status/refresh": sessionEventEnvelope(providerStatusEventSchema),
  "cowork/provider/capabilities/check": providerCapabilitiesCheckResultSchema,
  "cowork/provider/codexAppServer/status": codexAppServerInstallStatusEnvelopeSchema,
  "cowork/provider/codexAppServer/update": codexAppServerInstallStatusEnvelopeSchema,
  "cowork/provider/runtime/status": providerRuntimeInstallStatusEnvelopeSchema,
  "cowork/provider/runtime/update": providerRuntimeInstallStatusEnvelopeSchema,
  "cowork/provider/lmstudio/local/status": lmStudioLocalStatusEnvelopeSchema,
  "cowork/provider/lmstudio/local/start": lmStudioLocalStartEnvelopeSchema,
  "cowork/runtime/libreoffice/check": libreOfficeRuntimeDiagnosticEnvelopeSchema,
  "cowork/runtime/diagnostics/read": runtimeDiagnosticsResultSchema,
  "cowork/provider/auth/authorize": sessionEventEnvelope(
    z.union([providerAuthChallengeEventSchema, providerAuthResultEventSchema]),
  ),
  "cowork/provider/auth/logout": sessionEventEnvelope(providerAuthResultEventSchema),
  "cowork/provider/auth/callback": sessionEventEnvelope(providerAuthResultEventSchema),
  "cowork/provider/auth/setApiKey": sessionEventEnvelope(providerAuthResultEventSchema),
  "cowork/provider/auth/setConfig": sessionEventEnvelope(providerAuthResultEventSchema),
  "cowork/provider/auth/copyApiKey": sessionEventEnvelope(providerAuthResultEventSchema),
  "cowork/provider/customModel/add": sessionEventEnvelope(providerCatalogEventSchema),
  "cowork/provider/customModel/delete": sessionEventEnvelope(providerCatalogEventSchema),
  "cowork/provider/model/setEnabled": sessionEventEnvelope(providerCatalogEventSchema),
  "cowork/provider/model/resetEnabled": sessionEventEnvelope(providerCatalogEventSchema),
  "cowork/provider/model/setCompaction": sessionEventEnvelope(providerCatalogEventSchema),
  "cowork/mcp/servers/read": sessionEventEnvelope(mcpServersEventSchema),
  "cowork/mcp/server/upsert": sessionEventEnvelope(mcpServersEventSchema),
  "cowork/mcp/server/delete": sessionEventEnvelope(mcpServersEventSchema),
  "cowork/mcp/server/setEnabled": sessionEventEnvelope(mcpServersEventSchema),
  "cowork/mcp/server/validate": sessionEventEnvelope(mcpValidationEventSchema),
  "cowork/mcp/server/auth/authorize": sessionEventEnvelope(
    z.union([mcpAuthChallengeEventSchema, mcpAuthResultEventSchema]),
  ),
  "cowork/mcp/server/auth/callback": sessionEventEnvelope(mcpAuthResultEventSchema),
  "cowork/mcp/server/auth/setApiKey": sessionEventEnvelope(mcpAuthResultEventSchema),
  "cowork/agentProfiles/catalog/read": sessionEventEnvelope(agentProfilesCatalogEventSchema),
  "cowork/agentProfiles/upsert": sessionEventEnvelope(agentProfilesCatalogEventSchema),
  "cowork/agentProfiles/delete": sessionEventEnvelope(agentProfilesCatalogEventSchema),
  "cowork/agentProfiles/copy": sessionEventEnvelope(agentProfilesCatalogEventSchema),
  "cowork/agentProfiles/workspaceAvailability/set": sessionEventEnvelope(
    agentProfilesCatalogEventSchema,
  ),
  "cowork/connectors/openai-native/list": sessionEventEnvelope(openAiNativeConnectorsEventSchema),
  "cowork/connectors/openai-native/refresh": sessionEventEnvelope(
    openAiNativeConnectorsEventSchema,
  ),
  "cowork/connectors/openai-native/setEnabled": sessionEventEnvelope(
    openAiNativeConnectorsEventSchema,
  ),
  "cowork/skills/catalog/read": sessionEventEnvelope(skillsCatalogEventSchema),
  "cowork/skills/list": sessionEventEnvelope(skillsListEventSchema),
  "cowork/skills/read": sessionEventEnvelope(skillContentEventSchema),
  "cowork/skills/disable": sessionEventEnvelope(skillsListEventSchema),
  "cowork/skills/enable": sessionEventEnvelope(skillsListEventSchema),
  "cowork/skills/delete": sessionEventEnvelope(skillsListEventSchema),
  "cowork/skills/installation/read": sessionEventEnvelope(skillInstallationEventSchema),
  "cowork/skills/install/preview": sessionEventEnvelope(skillInstallPreviewEventSchema),
  "cowork/skills/install": sessionEventEnvelope(skillsCatalogEventSchema),
  "cowork/skills/installation/enable": sessionEventEnvelope(skillsCatalogEventSchema),
  "cowork/skills/installation/disable": sessionEventEnvelope(skillsCatalogEventSchema),
  "cowork/skills/installation/delete": sessionEventEnvelope(skillsCatalogEventSchema),
  "cowork/skills/installation/update": sessionEventEnvelope(skillsCatalogEventSchema),
  "cowork/skills/installation/copy": sessionEventEnvelope(skillsCatalogEventSchema),
  "cowork/skills/installation/checkUpdate": sessionEventEnvelope(
    skillInstallUpdateCheckEventSchema,
  ),
  "cowork/plugins/catalog/read": sessionEventEnvelope(pluginsCatalogEventSchema),
  "cowork/plugins/read": sessionEventEnvelope(pluginDetailEventSchema),
  "cowork/plugins/enable": sessionEventsEnvelope(pluginMutationResultEventSchema),
  "cowork/plugins/disable": sessionEventsEnvelope(pluginMutationResultEventSchema),
  "cowork/plugins/delete": sessionEventsEnvelope(pluginMutationResultEventSchema),
  "cowork/plugins/checkUpdate": sessionEventEnvelope(pluginUpdateCheckEventSchema),
  "cowork/plugins/update": sessionEventsEnvelope(pluginInstallResultEventSchema),
  "cowork/plugins/install/preview": sessionEventEnvelope(pluginInstallPreviewEventSchema),
  "cowork/plugins/install": sessionEventsEnvelope(pluginInstallResultEventSchema),
  "cowork/marketplaces/read": sessionEventEnvelope(marketplacesListEventSchema),
  "cowork/marketplaces/detail": sessionEventEnvelope(marketplaceDetailEventSchema),
  "cowork/marketplaces/add": sessionEventEnvelope(marketplacesListEventSchema),
  "cowork/marketplaces/remove": sessionEventEnvelope(marketplacesListEventSchema),
  "cowork/import/list": sessionEventEnvelope(importListEventSchema),
  "cowork/import/plugin": sessionEventsEnvelope(pluginInstallResultEventSchema),
  "cowork/import/skill": sessionEventEnvelope(skillsCatalogEventSchema),
  "cowork/memory/list": sessionEventEnvelope(memoryListEventSchema),
  "cowork/memory/upsert": sessionEventEnvelope(memoryListEventSchema),
  "cowork/memory/delete": sessionEventEnvelope(memoryListEventSchema),
  "cowork/memory/advanced/list": sessionEventEnvelope(advancedMemoryListEventSchema),
  "cowork/memory/advanced/upsert": sessionEventEnvelope(advancedMemoryListEventSchema),
  "cowork/memory/advanced/delete": sessionEventEnvelope(advancedMemoryListEventSchema),
  "cowork/memory/advanced/generate": sessionEventEnvelope(advancedMemoryListEventSchema),
  "cowork/memory/advanced/folder/list": sessionEventEnvelope(advancedMemoryListEventSchema),
  "cowork/memory/advanced/folder/upsert": sessionEventEnvelope(advancedMemoryListEventSchema),
  "cowork/memory/advanced/folder/delete": sessionEventEnvelope(advancedMemoryListEventSchema),
  "cowork/memory/advanced/folder/generate": sessionEventEnvelope(advancedMemoryListEventSchema),
  "cowork/backups/workspace/read": sessionEventEnvelope(workspaceBackupsEventSchema),
  "cowork/backups/workspace/delta/read": sessionEventEnvelope(workspaceBackupDeltaEventSchema),
  "cowork/backups/workspace/checkpoint": sessionEventEnvelope(workspaceBackupsEventSchema),
  "cowork/backups/workspace/restore": sessionEventEnvelope(workspaceBackupsEventSchema),
  "cowork/backups/workspace/deleteCheckpoint": sessionEventEnvelope(workspaceBackupsEventSchema),
  "cowork/backups/workspace/deleteEntry": sessionEventEnvelope(workspaceBackupsEventSchema),
  "cowork/skills/improvement/status": sessionEventEnvelope(skillImprovementStatusEventSchema),
  "cowork/skills/improvement/run": sessionEventEnvelope(skillImprovementStatusEventSchema),
  "cowork/skills/improvement/restore": sessionEventEnvelope(skillImprovementStatusEventSchema),
  "cowork/session/delete": sessionEventEnvelope(
    z.object({
      type: z.literal("session_deleted"),
      sessionId: nonEmptyTrimmedStringSchema,
      targetSessionId: nonEmptyTrimmedStringSchema,
    }),
  ),
  "cowork/session/state/read": sessionEventsEnvelope(
    z.union([configUpdatedEventSchema, sessionSettingsEventSchema, sessionConfigEventSchema]),
  ),
  "cowork/session/defaults/apply": sessionEventEnvelope(sessionConfigEventSchema),
} as const;

type JsonRpcControlMethod = keyof typeof jsonRpcControlRequestSchemas &
  keyof typeof jsonRpcControlResultSchemas;

type PickedControlRequestSchemas<Methods extends readonly JsonRpcControlMethod[]> = {
  readonly [Method in Methods[number]]: (typeof jsonRpcControlRequestSchemas)[Method];
};

type PickedControlResultSchemas<Methods extends readonly JsonRpcControlMethod[]> = {
  readonly [Method in Methods[number]]: (typeof jsonRpcControlResultSchemas)[Method];
};

const pickJsonRpcControlSchemas = <const Methods extends readonly JsonRpcControlMethod[]>(
  methods: Methods,
): {
  readonly requests: PickedControlRequestSchemas<Methods>;
  readonly results: PickedControlResultSchemas<Methods>;
} => {
  const requests: Partial<Record<JsonRpcControlMethod, z.ZodTypeAny>> = {};
  const results: Partial<Record<JsonRpcControlMethod, z.ZodTypeAny>> = {};

  for (const method of methods) {
    requests[method] = jsonRpcControlRequestSchemas[method];
    results[method] = jsonRpcControlResultSchemas[method];
  }

  return {
    requests: requests as PickedControlRequestSchemas<Methods>,
    results: results as PickedControlResultSchemas<Methods>,
  };
};

const runtimeControlSchemas = pickJsonRpcControlSchemas([
  "cowork/runtime/libreoffice/check",
  "cowork/runtime/diagnostics/read",
]);

export const jsonRpcRuntimeResultSchemas = runtimeControlSchemas.results;

export type ProviderCapabilitiesCheckResult = z.infer<typeof providerCapabilitiesCheckResultSchema>;
