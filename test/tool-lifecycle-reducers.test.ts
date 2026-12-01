import { describe, expect, test } from "bun:test";

import { applyProjectedItemCompleted, type ProjectedItem } from "../src/shared/projectedItems";

const provisionalSuccess = {
  id: "tool-call",
  type: "toolCall",
  toolName: "bash",
  state: "output-available",
  args: { command: "bun test" },
  result: { exitCode: 0 },
} as const satisfies ProjectedItem;

const finalError = {
  id: "tool-call",
  type: "toolCall",
  toolName: "bash",
  state: "output-error",
  args: { command: "bun test" },
  result: { error: "provider rejected final output" },
} as const satisfies ProjectedItem;

describe("tool lifecycle reducers", () => {
  test("shared reducer applies the authoritative final state for one stable call id", () => {
    let feed = applyProjectedItemCompleted([], provisionalSuccess, "2024-01-01T00:00:01.000Z");
    feed = applyProjectedItemCompleted(feed, finalError, "2024-01-01T00:00:02.000Z");

    expect(feed).toEqual([
      expect.objectContaining({
        state: "output-error",
        args: { command: "bun test" },
        result: { error: "provider rejected final output" },
      }),
    ]);
  });
});
