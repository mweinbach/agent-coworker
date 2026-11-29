/**
 * models.dev layer for the shared client catalog (mirrors `crates/cowork-config/src/models_dev.rs`
 * and `resolve_model_overlay` in `crates/cowork-config/src/models.rs`).
 *
 * `config/models/<provider>/*.json` files are thin overlays: only `id` and `provider` are
 * required, and omitted fields come from the bundled models.dev snapshot (`config/models-dev.json`,
 * refreshed with `bun run models:sync`). Overlay fields always win.
 */

import modelsDevSnapshot from "../../config/models-dev.json";
import providersFile from "../../config/providers.json";

type ReasoningOption = { type: string; values?: string[] };

type ModelsDevModel = {
  id: string;
  name: string;
  family?: string;
  reasoning?: boolean;
  reasoning_options?: ReasoningOption[];
  knowledge?: string;
  modalities?: { input?: string[]; output?: string[] };
};

type ProviderEntry = {
  id: string;
  transport: string;
  modelsDev?: { provider: string; listModels: boolean };
};

const SNAPSHOT = modelsDevSnapshot as unknown as {
  providers: Record<string, { models: Record<string, ModelsDevModel> }>;
};
const PROVIDERS = new Map(
  (providersFile as unknown as { providers: ProviderEntry[] }).providers.map((p) => [p.id, p]),
);

const MONTHS = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];
const BEDROCK_REGION_PREFIXES = ["us.", "eu.", "apac.", "au.", "jp.", "global."];

/** `2026-01` -> `January 2026`; `2025-12-01` -> `December 01, 2025`. */
export function formatKnowledgeCutoff(iso: string | undefined): string | null {
  const match = iso?.match(/^(\d{4})-(\d{2})(?:-(\d{2}))?$/);
  if (!match) return null;
  const month = MONTHS[Number(match[2]) - 1];
  if (!month) return null;
  return match[3] ? `${month} ${match[3]}, ${match[1]}` : `${month} ${match[1]}`;
}

export function lookupModelsDevModel(provider: string, modelId: string): ModelsDevModel | null {
  const mapping = PROVIDERS.get(provider)?.modelsDev;
  if (!mapping) return null;
  const models = SNAPSHOT.providers[mapping.provider]?.models ?? {};
  const find = (id: string) =>
    models[id] ?? Object.values(models).find((m) => m.id.toLowerCase() === id.toLowerCase());
  const trimmed = modelId.trim();
  const direct = find(trimmed);
  if (direct || provider !== "bedrock") return direct ?? null;
  for (const prefix of BEDROCK_REGION_PREFIXES) {
    if (trimmed.startsWith(prefix)) {
      const found = find(trimmed.slice(prefix.length));
      if (found) return found;
    }
  }
  return null;
}

/** The effort ladder in the provider transport's vocabulary (`transport_reasoning_efforts`). */
export function transportReasoningEfforts(
  provider: string,
  model: ModelsDevModel,
): string[] | null {
  if (model.reasoning !== true) return null;
  const options = model.reasoning_options ?? [];
  const values = options.find((o) => o.type === "effort")?.values ?? [];
  const toggle = options.some((o) => o.type === "toggle");
  const transport = PROVIDERS.get(provider)?.transport;
  if (
    transport === "openai-responses" ||
    transport === "codex-app-server" ||
    transport === "antigravity-acp"
  ) {
    return values.length > 0 ? values : null;
  }
  const anthropicThinking =
    transport === "anthropic-messages" ||
    transport === "claude-sdk" ||
    (transport === "bedrock-converse" && model.id.toLowerCase().includes("claude"));
  if (!anthropicThinking) return null;
  const ladder = toggle ? ["none"] : [];
  if (values.length === 0) ladder.push("low", "medium", "high");
  else ladder.push(...values.filter((v) => v !== "none"));
  return ladder;
}

export type ModelOverlay = {
  id: string;
  provider: string;
  displayName?: string;
  knowledgeCutoff?: string;
  supportsImageInput?: boolean;
  promptTemplate?: string;
  providerOptionsDefaults?: Record<string, unknown>;
  supportedReasoningEfforts?: readonly string[];
  isDefault?: boolean;
  modelsDevId?: string;
};

/** Fills an overlay's omitted fields from models.dev (overlay fields win). */
export function resolveModelOverlay(overlay: ModelOverlay) {
  const md = lookupModelsDevModel(overlay.provider, overlay.modelsDevId ?? overlay.id);
  const efforts =
    overlay.supportedReasoningEfforts ??
    (md ? transportReasoningEfforts(overlay.provider, md) : null);
  return {
    id: overlay.id,
    provider: overlay.provider,
    displayName: overlay.displayName ?? md?.name ?? overlay.id,
    knowledgeCutoff: overlay.knowledgeCutoff ?? formatKnowledgeCutoff(md?.knowledge) ?? "Unknown",
    supportsImageInput:
      overlay.supportsImageInput ?? md?.modalities?.input?.includes("image") ?? false,
    promptTemplate:
      overlay.promptTemplate ?? (overlay.provider === "bedrock" ? "system.md" : "default"),
    providerOptionsDefaults: overlay.providerOptionsDefaults ?? {},
    ...(efforts ? { supportedReasoningEfforts: [...efforts] } : {}),
    isDefault: overlay.isDefault ?? false,
  };
}
