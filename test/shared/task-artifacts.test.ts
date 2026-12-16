import { describe, expect, test } from "bun:test";

import { taskArtifactDetailSchema } from "../../src/shared/tasks";

const createdAt = "2026-09-01T00:00:00.000Z";
const artifact = {
  id: "artifact-1",
  taskId: "task-1",
  workItemId: null,
  threadId: null,
  path: "plan.md",
  kind: "document",
  title: "Plan",
  createdBy: "agent",
  createdAt,
  provenance: {},
};
const version = {
  id: "version-1",
  artifactId: artifact.id,
  version: 1,
  parentVersionId: null,
  sha256: "b".repeat(64),
  sizeBytes: 128,
  mediaType: "text/markdown",
  createdBy: "agent",
  createdAt,
  changeSummary: "Initial plan",
  provenance: {},
  reviewStatus: "accepted",
};

describe("task artifact version contract", () => {
  const detail = {
    artifact,
    versions: [version],
    latestVersionId: version.id,
    acceptedVersionId: version.id,
    activeRevision: null,
  };

  test("keeps the accepted version when a new draft arrives", () => {
    const draft = {
      ...version,
      id: "version-2",
      parentVersionId: version.id,
      version: 2,
      reviewStatus: "draft",
    };
    const parsed = taskArtifactDetailSchema.parse({
      ...detail,
      versions: [version, draft],
      latestVersionId: draft.id,
    });
    expect(parsed.acceptedVersionId).toBe(version.id);
    expect(parsed.latestVersionId).toBe(draft.id);
    expect(parsed.versions[1]?.parentVersionId).toBe(version.id);
  });

  test.each([{ version: 0 }, { sizeBytes: -1 }, { reviewStatus: "unknown" }, { sha256: "bad" }])(
    "rejects invalid version metadata %j",
    (patch) => {
      expect(
        taskArtifactDetailSchema.safeParse({ ...detail, versions: [{ ...version, ...patch }] })
          .success,
      ).toBe(false);
    },
  );
});
