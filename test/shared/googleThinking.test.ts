import { describe, expect, test } from "bun:test";
import {
  defaultGoogleThinkingLevelForModel,
  listGoogleReasoningEffortValuesForModel,
  normalizeGoogleThinkingLevelForModel,
} from "../../src/shared/googleThinking";

describe("googleThinking helpers", () => {
  test("never advertise dynamic and expose per-model discrete thinking levels", () => {
    const minimalToHigh = ["minimal", "low", "medium", "high"];
    expect(listGoogleReasoningEffortValuesForModel("gemini-3-flash-preview")).toEqual(
      minimalToHigh,
    );
    expect(listGoogleReasoningEffortValuesForModel("gemini-3.6-flash")).toEqual(minimalToHigh);
    expect(listGoogleReasoningEffortValuesForModel("gemini-3.5-flash")).toEqual(minimalToHigh);
    expect(listGoogleReasoningEffortValuesForModel("gemini-3.5-flash-lite")).toEqual(minimalToHigh);
    expect(listGoogleReasoningEffortValuesForModel("gemini-3.1-flash-lite")).toEqual(minimalToHigh);
    expect(listGoogleReasoningEffortValuesForModel("gemini-3.1-flash-lite-preview")).toEqual(
      minimalToHigh,
    );
    expect(listGoogleReasoningEffortValuesForModel("gemini-3.8-flash")).toEqual([
      "low",
      "medium",
      "high",
    ]);
    expect(listGoogleReasoningEffortValuesForModel("gemini-3.7-flash")).toEqual([
      "low",
      "medium",
      "high",
    ]);
    expect(listGoogleReasoningEffortValuesForModel("gemini-4-neon")).toEqual([
      "low",
      "medium",
      "high",
      "xhigh",
    ]);
    expect(listGoogleReasoningEffortValuesForModel("gemini-4-hydrogen")).toEqual([
      "low",
      "medium",
      "high",
      "xhigh",
    ]);
    expect(listGoogleReasoningEffortValuesForModel("gemini-4-carbon")).toEqual([
      "low",
      "medium",
      "high",
    ]);
    expect(listGoogleReasoningEffortValuesForModel("gemini-4-argon")).toEqual([
      "low",
      "medium",
      "high",
    ]);
    expect(listGoogleReasoningEffortValuesForModel("gemini-3.1-pro-preview")).toEqual([
      "low",
      "medium",
      "high",
    ]);
    expect(listGoogleReasoningEffortValuesForModel("gemini-3-pro-preview")).toEqual([
      "low",
      "high",
    ]);
    expect(listGoogleReasoningEffortValuesForModel("nano-banana-3")).toEqual([
      "minimal",
      "medium",
      "high",
    ]);
    expect(listGoogleReasoningEffortValuesForModel("nano-banana-2.1")).toEqual([
      "minimal",
      "medium",
      "high",
    ]);
    expect(listGoogleReasoningEffortValuesForModel("gemini-3.1-flash-image")).toEqual([
      "minimal",
      "high",
    ]);
    expect(listGoogleReasoningEffortValuesForModel("gemini-3.1-flash-lite-image")).toEqual([
      "minimal",
      "high",
    ]);
    expect(listGoogleReasoningEffortValuesForModel("gemini-3-pro-image")).toEqual(["high"]);
  });

  test("returns real per-model default thinking levels", () => {
    expect(defaultGoogleThinkingLevelForModel("gemini-4-neon")).toBe("high");
    expect(defaultGoogleThinkingLevelForModel("gemini-4-hydrogen")).toBe("high");
    expect(defaultGoogleThinkingLevelForModel("gemini-4-carbon")).toBe("medium");
    expect(defaultGoogleThinkingLevelForModel("gemini-4-argon")).toBe("medium");
    expect(defaultGoogleThinkingLevelForModel("gemini-4-carbon-cyber")).toBe("high");
    expect(defaultGoogleThinkingLevelForModel("gemini-3.8-flash")).toBe("medium");
    expect(defaultGoogleThinkingLevelForModel("gemini-3.7-flash")).toBe("medium");
    expect(defaultGoogleThinkingLevelForModel("gemini-3.6-flash")).toBe("medium");
    expect(defaultGoogleThinkingLevelForModel("gemini-3.5-flash")).toBe("medium");
    expect(defaultGoogleThinkingLevelForModel("gemini-3.5-flash-lite")).toBe("minimal");
    expect(defaultGoogleThinkingLevelForModel("gemini-3.1-flash-lite")).toBe("minimal");
    expect(defaultGoogleThinkingLevelForModel("gemini-3-flash-preview")).toBe("high");
    expect(defaultGoogleThinkingLevelForModel("gemini-3.1-pro-preview")).toBe("high");
    expect(defaultGoogleThinkingLevelForModel("gemini-3-pro-preview")).toBe("high");
    expect(defaultGoogleThinkingLevelForModel("nano-banana-3")).toBe("medium");
    expect(defaultGoogleThinkingLevelForModel("nano-banana-2.1")).toBe("medium");
    expect(defaultGoogleThinkingLevelForModel("gemini-3.1-flash-image")).toBe("minimal");
    expect(defaultGoogleThinkingLevelForModel("gemini-3.1-flash-lite-image")).toBe("minimal");
    expect(defaultGoogleThinkingLevelForModel("gemini-3-pro-image")).toBe("high");
  });

  test("legacy gemini 1.x and 2.x models report no thinking levels", () => {
    expect(listGoogleReasoningEffortValuesForModel("gemini-2.5-pro")).toEqual([]);
    expect(listGoogleReasoningEffortValuesForModel("gemini-2.5-flash")).toEqual([]);
    expect(listGoogleReasoningEffortValuesForModel("gemini-1.5-pro")).toEqual([]);
    expect(defaultGoogleThinkingLevelForModel("gemini-2.5-pro")).toBeUndefined();
    expect(defaultGoogleThinkingLevelForModel("gemini-1.5-pro")).toBeUndefined();
  });

  test("normalizes unsupported thinking levels away for the selected model", () => {
    expect(
      normalizeGoogleThinkingLevelForModel("gemini-3.1-pro-preview", "minimal"),
    ).toBeUndefined();
    expect(normalizeGoogleThinkingLevelForModel("gemini-3.1-pro-preview", "low")).toBe("low");
    expect(normalizeGoogleThinkingLevelForModel("gemini-3-flash-preview", "minimal")).toBe(
      "minimal",
    );
    expect(normalizeGoogleThinkingLevelForModel("gemini-2.5-pro", "high")).toBeUndefined();
    expect(normalizeGoogleThinkingLevelForModel("gemini-4-neon", "xhigh")).toBe("xhigh");
  });
});
