export const GOOGLE_DYNAMIC_REASONING_EFFORT = "dynamic" as const;

export const GOOGLE_THINKING_LEVEL_VALUES = ["minimal", "low", "medium", "high", "xhigh"] as const;
export type GoogleThinkingLevel = (typeof GOOGLE_THINKING_LEVEL_VALUES)[number];

interface GoogleThinkingProfile {
  readonly levels: readonly GoogleThinkingLevel[];
  readonly defaultLevel: GoogleThinkingLevel | undefined;
}

const NO_THINKING_PROFILE: GoogleThinkingProfile = {
  levels: [],
  defaultLevel: undefined,
};
const FLASH_LITE_IMAGE_PROFILE: GoogleThinkingProfile = {
  levels: ["minimal", "high"],
  defaultLevel: "minimal",
};
const PRO_IMAGE_PROFILE: GoogleThinkingProfile = {
  levels: ["high"],
  defaultLevel: "high",
};
const NANO_BANANA_PROFILE: GoogleThinkingProfile = {
  levels: ["minimal", "medium", "high"],
  defaultLevel: "medium",
};
const GEMINI_4_HIGH_END_PROFILE: GoogleThinkingProfile = {
  levels: ["low", "medium", "high", "xhigh"],
  defaultLevel: "high",
};
const GEMINI_4_STANDARD_PROFILE: GoogleThinkingProfile = {
  levels: ["low", "medium", "high"],
  defaultLevel: "medium",
};
const GEMINI_4_CYBER_PROFILE: GoogleThinkingProfile = {
  levels: ["low", "medium", "high"],
  defaultLevel: "high",
};
const FLASH_LITE_PROFILE: GoogleThinkingProfile = {
  levels: ["minimal", "low", "medium", "high"],
  defaultLevel: "minimal",
};
const FLASH_38_37_PROFILE: GoogleThinkingProfile = {
  levels: ["low", "medium", "high"],
  defaultLevel: "medium",
};
const FLASH_36_35_PROFILE: GoogleThinkingProfile = {
  levels: ["minimal", "low", "medium", "high"],
  defaultLevel: "medium",
};
const GEMINI_3_FLASH_PREVIEW_PROFILE: GoogleThinkingProfile = {
  levels: ["minimal", "low", "medium", "high"],
  defaultLevel: "high",
};
const PRO_31_PROFILE: GoogleThinkingProfile = {
  levels: ["low", "medium", "high"],
  defaultLevel: "high",
};
const GEMINI_3_PRO_PROFILE: GoogleThinkingProfile = {
  levels: ["low", "high"],
  defaultLevel: "high",
};

const GOOGLE_PRO_MODEL_IDS = new Set([
  "gemini-3.1-pro-preview",
  "gemini-3.1-pro-preview-customtools",
]);

function matchesModelFamily(lower: string, base: string): boolean {
  return lower === base || lower.startsWith(`${base}-`);
}

function getGoogleThinkingProfile(modelId: string): GoogleThinkingProfile {
  const lower = modelId.trim().toLowerCase();
  if (lower.startsWith("gemini-1.") || lower.startsWith("gemini-2.")) {
    return NO_THINKING_PROFILE;
  }
  if (lower.includes("flash-lite-image") || lower.includes("3.1-flash-image")) {
    return FLASH_LITE_IMAGE_PROFILE;
  }
  if (lower.includes("3-pro-image")) {
    return PRO_IMAGE_PROFILE;
  }
  if (lower.includes("nano-banana-3") || lower.includes("nano-banana-2.1")) {
    return NANO_BANANA_PROFILE;
  }
  if (
    matchesModelFamily(lower, "gemini-4-neon") ||
    matchesModelFamily(lower, "gemini-4-hydrogen")
  ) {
    return GEMINI_4_HIGH_END_PROFILE;
  }
  if (matchesModelFamily(lower, "gemini-4-carbon") || matchesModelFamily(lower, "gemini-4-argon")) {
    return lower.includes("cyber") ? GEMINI_4_CYBER_PROFILE : GEMINI_4_STANDARD_PROFILE;
  }
  if (
    matchesModelFamily(lower, "gemini-3.5-flash-lite") ||
    matchesModelFamily(lower, "gemini-3.1-flash-lite")
  ) {
    return FLASH_LITE_PROFILE;
  }
  if (
    matchesModelFamily(lower, "gemini-3.8-flash") ||
    matchesModelFamily(lower, "gemini-3.7-flash")
  ) {
    return FLASH_38_37_PROFILE;
  }
  if (
    matchesModelFamily(lower, "gemini-3.6-flash") ||
    matchesModelFamily(lower, "gemini-3.5-flash")
  ) {
    return FLASH_36_35_PROFILE;
  }
  if (matchesModelFamily(lower, "gemini-3-flash")) {
    return GEMINI_3_FLASH_PREVIEW_PROFILE;
  }
  if (GOOGLE_PRO_MODEL_IDS.has(lower) || matchesModelFamily(lower, "gemini-3.1-pro")) {
    return PRO_31_PROFILE;
  }
  if (matchesModelFamily(lower, "gemini-3-pro")) {
    return GEMINI_3_PRO_PROFILE;
  }
  if (lower.includes("flash-lite")) {
    return FLASH_LITE_PROFILE;
  }
  if (lower.includes("flash")) {
    return FLASH_36_35_PROFILE;
  }
  return PRO_31_PROFILE;
}

export function isGoogleThinkingLevel(value: unknown): value is GoogleThinkingLevel {
  return (
    typeof value === "string" && (GOOGLE_THINKING_LEVEL_VALUES as readonly string[]).includes(value)
  );
}

function listGoogleThinkingLevelsForModel(modelId: string): readonly GoogleThinkingLevel[] {
  return getGoogleThinkingProfile(modelId).levels;
}

export function defaultGoogleThinkingLevelForModel(
  modelId: string,
): GoogleThinkingLevel | undefined {
  return getGoogleThinkingProfile(modelId).defaultLevel;
}

export function listGoogleReasoningEffortValuesForModel(
  modelId: string,
): readonly GoogleThinkingLevel[] {
  return listGoogleThinkingLevelsForModel(modelId);
}

export function normalizeGoogleThinkingLevelForModel(
  modelId: string,
  value: unknown,
): GoogleThinkingLevel | undefined {
  if (!isGoogleThinkingLevel(value)) return undefined;
  return listGoogleThinkingLevelsForModel(modelId).includes(value) ? value : undefined;
}
