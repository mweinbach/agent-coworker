export const GOOGLE_DYNAMIC_REASONING_EFFORT = "dynamic" as const;

export const GOOGLE_THINKING_LEVEL_VALUES = ["minimal", "low", "medium", "high", "xhigh"] as const;
export type GoogleThinkingLevel = (typeof GOOGLE_THINKING_LEVEL_VALUES)[number];

const GOOGLE_REASONING_EFFORT_VALUES = [
  GOOGLE_DYNAMIC_REASONING_EFFORT,
  ...GOOGLE_THINKING_LEVEL_VALUES,
] as const;
export type GoogleReasoningEffort = (typeof GOOGLE_REASONING_EFFORT_VALUES)[number];

const GOOGLE_FLASH_THINKING_LEVELS = ["minimal", "low", "medium", "high"] as const;
const GOOGLE_PRO_THINKING_LEVELS = ["low", "medium", "high"] as const;
const GOOGLE_HIGH_END_THINKING_LEVELS = ["low", "medium", "high", "xhigh"] as const;
const GOOGLE_GEMINI_3_PRO_THINKING_LEVELS = ["low", "high"] as const;
const GOOGLE_FLASH_LITE_IMAGE_THINKING_LEVELS = ["minimal", "high"] as const;

const GOOGLE_FLASH_MODEL_IDS = new Set([
  "gemini-3-flash-preview",
  "gemini-3.1-flash-lite",
  "gemini-3.1-flash-lite-preview",
  "gemini-3.5-flash",
]);

const GOOGLE_PRO_MODEL_IDS = new Set([
  "gemini-3.1-pro-preview",
  "gemini-3.1-pro-preview-customtools",
]);

export function isGoogleThinkingLevel(value: unknown): value is GoogleThinkingLevel {
  return (
    typeof value === "string" && (GOOGLE_THINKING_LEVEL_VALUES as readonly string[]).includes(value)
  );
}

function listGoogleThinkingLevelsForModel(modelId: string): readonly GoogleThinkingLevel[] {
  const lower = modelId.trim().toLowerCase();
  if (lower === "gemini-4-neon" || lower === "gemini-4-hydrogen") {
    return GOOGLE_HIGH_END_THINKING_LEVELS;
  }
  if (lower === "gemini-4-carbon" || lower === "gemini-4-argon" || lower === "gemini-3.8-flash") {
    return GOOGLE_PRO_THINKING_LEVELS;
  }
  if (lower.includes("flash-lite-image")) {
    return GOOGLE_FLASH_LITE_IMAGE_THINKING_LEVELS;
  }
  if (lower === "gemini-3-pro-preview") {
    return GOOGLE_GEMINI_3_PRO_THINKING_LEVELS;
  }
  if (GOOGLE_FLASH_MODEL_IDS.has(lower) || lower.includes("flash")) {
    return GOOGLE_FLASH_THINKING_LEVELS;
  }
  if (GOOGLE_PRO_MODEL_IDS.has(lower)) {
    return GOOGLE_PRO_THINKING_LEVELS;
  }
  return GOOGLE_PRO_THINKING_LEVELS;
}

export function listGoogleReasoningEffortValuesForModel(
  modelId: string,
): readonly GoogleReasoningEffort[] {
  return [GOOGLE_DYNAMIC_REASONING_EFFORT, ...listGoogleThinkingLevelsForModel(modelId)] as const;
}

export function normalizeGoogleThinkingLevelForModel(
  modelId: string,
  value: unknown,
): GoogleThinkingLevel | undefined {
  if (!isGoogleThinkingLevel(value)) return undefined;
  return listGoogleThinkingLevelsForModel(modelId).includes(value) ? value : undefined;
}
