import { z } from "zod";
import {
  agentContextModeSchema,
  agentReasoningEffortSchema,
  agentRoleSchema,
  agentTaskTypeSchema,
} from "./agents";

const AGENT_PROFILE_SCOPE_VALUES = ["global", "workspace"] as const;
export type AgentProfileScope = (typeof AGENT_PROFILE_SCOPE_VALUES)[number];

export const agentProfileScopeSchema = z.enum(AGENT_PROFILE_SCOPE_VALUES);

const agentProfileIdSchema = z
  .string()
  .trim()
  .min(1)
  .max(80)
  .regex(/^[a-z0-9][a-z0-9._-]*$/, {
    message: "Use lowercase letters, numbers, dots, dashes, or underscores.",
  });

const agentProfileStringListSchema = z.array(z.string().trim().min(1).max(160)).default([]);

const agentProfileDefinitionSchema = z
  .object({
    version: z.literal(1).default(1),
    id: agentProfileIdSchema,
    displayName: z.string().trim().min(1).max(120),
    description: z.string().trim().max(2_000).optional().default(""),
    enabled: z.boolean().default(true),
    baseRole: agentRoleSchema.default("default"),
    prompt: z.string().trim().max(40_000).optional().default(""),
    allowedBuiltInTools: agentProfileStringListSchema,
    allowedMcpServers: agentProfileStringListSchema,
    skillNames: agentProfileStringListSchema,
    model: z.string().trim().min(1).optional(),
    reasoningEffort: agentReasoningEffortSchema.optional(),
    defaultTaskType: agentTaskTypeSchema.optional(),
    defaultContextMode: agentContextModeSchema.optional(),
  })
  .strict();

export const agentProfileSnapshotSchema = z
  .object({
    id: agentProfileIdSchema,
    ref: z.string().trim().min(1),
    scope: agentProfileScopeSchema,
    displayName: z.string().trim().min(1),
    description: z.string(),
    baseRole: agentRoleSchema,
    prompt: z.string(),
    allowedBuiltInTools: z.array(z.string().trim().min(1)),
    allowedMcpServers: z.array(z.string().trim().min(1)),
    skillNames: z.array(z.string().trim().min(1)),
    model: z.string().trim().min(1).optional(),
    reasoningEffort: agentReasoningEffortSchema.optional(),
    defaultTaskType: agentTaskTypeSchema.optional(),
    defaultContextMode: agentContextModeSchema.optional(),
    resolvedAt: z.string().datetime({ offset: true }),
  })
  .strict();

export type AgentProfileSnapshot = z.infer<typeof agentProfileSnapshotSchema>;

const agentProfileCatalogEntrySchema = z
  .object({
    scope: agentProfileScopeSchema,
    path: z.string().optional(),
    builtIn: z.boolean().optional(),
    locked: z.boolean().optional(),
    effective: z.boolean(),
    shadowed: z.boolean(),
    /** True when this global profile is disabled for the current workspace via a workspace override. */
    workspaceDisabled: z.boolean().optional(),
    profile: agentProfileDefinitionSchema,
  })
  .strict();

const agentProfileDiagnosticSchema = z
  .object({
    scope: agentProfileScopeSchema,
    path: z.string(),
    severity: z.enum(["error", "warning"]),
    message: z.string().trim().min(1),
  })
  .strict();

export const agentProfilesCatalogSchema = z
  .object({
    profiles: z.array(agentProfileCatalogEntrySchema),
    effectiveProfiles: z.array(agentProfileCatalogEntrySchema),
    diagnostics: z.array(agentProfileDiagnosticSchema),
    roots: z.object({
      globalDir: z.string(),
      workspaceDir: z.string(),
    }),
  })
  .strict();

export const agentProfileUpsertInputSchema = agentProfileDefinitionSchema.extend({
  scope: agentProfileScopeSchema,
});

export const agentProfileCopyInputSchema = z
  .object({
    sourceRef: z.string().trim().min(1),
    targetScope: agentProfileScopeSchema,
    targetId: agentProfileIdSchema.optional(),
    targetDisplayName: z.string().trim().min(1).max(120).optional(),
  })
  .strict();

export function buildAgentProfileRef(scope: AgentProfileScope, id: string): string {
  return `${scope}:${id}`;
}
