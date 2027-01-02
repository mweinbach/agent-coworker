import { describe, expect, test } from "bun:test";
import fs from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  checkJsonRpcMethodDrift,
  discoverCuratedDocsWithPathChecks,
  extractDocumentedJsonRpcMethods,
  extractInlineRepoPaths,
  extractMarkdownLinks,
  registeredJsonRpcMethods as loadRegisteredJsonRpcMethods,
  protocolVersionNeedle,
  resolveDocReferencePath,
  validateReferencedPaths,
} from "../packages/harness/src/check_docs";
import { loadProtocolSchemaManifest } from "../packages/harness/src/protocolManifest";
import { WEBSOCKET_PROTOCOL_VERSION } from "../src/shared/protocol";

// Warm the protocol manifest cache at suite load from ws_jsonrpc_schema.json
// and blood/protocol/src/versions.blood.
loadProtocolSchemaManifest();

function repoRoot(): string {
  const here = path.dirname(fileURLToPath(import.meta.url));
  return path.resolve(here, "..");
}

function registeredJsonRpcMethods(): string[] {
  return [...loadRegisteredJsonRpcMethods()].sort();
}

function protocolDocForMethods(methods: string[]): string {
  return methods.map((method) => `- \`${method}\``).join("\n");
}

describe("docs checker parity", () => {
  test("protocol needle matches websocket protocol constant", () => {
    expect(protocolVersionNeedle()).toBe(
      `Current protocol version: \`${WEBSOCKET_PROTOCOL_VERSION}\``,
    );
  });

  test("websocket protocol docs describe nested session usage shapes", async () => {
    const wsProtocol = await fs.readFile(
      path.join(repoRoot(), "docs", "websocket-protocol.md"),
      "utf-8",
    );
    expect(wsProtocol).toContain("### ModelUsageSummary");
    expect(wsProtocol).toContain("### TurnCostEntry");
    expect(wsProtocol).toContain("### TurnUsage");
    expect(wsProtocol).toContain("### ModelPricing");
    expect(wsProtocol).toMatch(/\|\s*`usage`\s*\|\s*`SessionUsageSnapshot \\\| null`\s*\|/);
  });

  test("extractMarkdownLinks returns local doc links", () => {
    expect(extractMarkdownLinks("[Protocol](docs/websocket-protocol.md)")).toEqual([
      "docs/websocket-protocol.md",
    ]);
  });

  test("extractInlineRepoPaths returns inline repo paths", () => {
    expect(
      extractInlineRepoPaths(
        "See `src/server/session/AgentSession.ts` and `docs/harness/index.md`.",
      ),
    ).toEqual(["src/server/session/AgentSession.ts", "docs/harness/index.md"]);
  });

  test("extractInlineRepoPaths ignores non-path inline code", () => {
    expect(
      extractInlineRepoPaths("Use `bun test`, `camelCase`, and `SessionEvent` in prose."),
    ).toEqual([]);
  });

  test("extractDocumentedJsonRpcMethods returns only backtick-quoted protocol methods", () => {
    expect(
      extractDocumentedJsonRpcMethods(
        [
          "Use `thread/start`, `turn/start`, and `cowork/workspace/bootstrap`.",
          "Ignore `initialize` because it is not namespaced.",
          "Ignore plain text thread/stop because it is not backtick quoted.",
          "Ignore `src/server/jsonrpc/schema.ts` because it is a path.",
        ].join("\n"),
      ),
    ).toEqual(new Set(["thread/start", "turn/start", "cowork/workspace/bootstrap"]));
  });

  test("checkJsonRpcMethodDrift accepts docs that mention every registered method", () => {
    const checks = checkJsonRpcMethodDrift(protocolDocForMethods(registeredJsonRpcMethods()));

    expect(checks).toEqual([]);
  });

  test("checkJsonRpcMethodDrift reports registered methods missing from docs", () => {
    const registered = registeredJsonRpcMethods();
    const [missingMethod, ...documentedMethods] = registered;
    if (!missingMethod) {
      throw new Error("Expected at least one registered JSON-RPC method");
    }

    const checks = checkJsonRpcMethodDrift(protocolDocForMethods(documentedMethods));

    expect(checks).toEqual([
      {
        ok: false,
        message: `JSON-RPC method registered in schema but missing from docs/websocket-protocol.md: ${missingMethod}`,
      },
    ]);
  });

  test("checkJsonRpcMethodDrift reports documented methods missing from the schema registry", () => {
    const checks = checkJsonRpcMethodDrift(
      [
        protocolDocForMethods(registeredJsonRpcMethods()),
        "- `thread/notInSchema`",
        "- `item/fileChange/requestApproval`",
      ].join("\n"),
    );

    expect(checks).toEqual([
      {
        ok: false,
        message:
          "docs/websocket-protocol.md mentions JSON-RPC method not in the schema registry: thread/notInSchema",
      },
    ]);
  });

  test("extractMarkdownLinks keeps top-level repo docs", () => {
    expect(
      extractMarkdownLinks(
        "See [Protocol](docs/websocket-protocol.md), `src/server/startServer/dispatchClientMessage.ts`, and [README](README.md).",
      ),
    ).toEqual(["docs/websocket-protocol.md", "README.md"]);
  });

  test("extractInlineRepoPaths keeps repo source paths from mixed prose", () => {
    expect(
      extractInlineRepoPaths(
        "See [Protocol](docs/websocket-protocol.md), `src/server/startServer/dispatchClientMessage.ts`, and [README](README.md).",
      ),
    ).toEqual(["src/server/startServer/dispatchClientMessage.ts"]);
  });

  test("extractMarkdownLinks keeps plain relative markdown doc links", () => {
    expect(extractMarkdownLinks("See [Protocol](websocket-protocol.md) from this doc.")).toEqual([
      "websocket-protocol.md",
    ]);
  });

  test("extractMarkdownLinks keeps dot-relative markdown doc links", () => {
    expect(extractMarkdownLinks("See [Observability](./observability.md) from this doc.")).toEqual([
      "./observability.md",
    ]);
  });

  test("resolveDocReferencePath treats bare markdown doc links as doc-relative", () => {
    const cwd = repoRoot();

    expect(resolveDocReferencePath(cwd, "docs/harness/index.md", "README.md", "markdown")).toBe(
      path.join(cwd, "docs", "harness", "README.md"),
    );
  });

  test("resolveDocReferencePath keeps bare inline top-level docs repo-rooted", () => {
    const cwd = repoRoot();

    expect(resolveDocReferencePath(cwd, "docs/harness/index.md", "README.md", "inline")).toBe(
      path.join(cwd, "README.md"),
    );
  });

  test("resolveDocReferencePath resolves dot-dot markdown links from the current doc directory", () => {
    const cwd = repoRoot();

    expect(
      resolveDocReferencePath(cwd, "docs/harness/index.md", "../../README.md", "markdown"),
    ).toBe(path.join(cwd, "README.md"));
  });

  test("telemetry docs mention every supported network telemetry env var", async () => {
    const telemetryDocCandidates = [
      "privacy-telemetry.md",
      "diagnostics.md",
      "cloud-sync.md",
      "packaged-telemetry.md",
      "release-telemetry-checklist.md",
    ];
    const docs: string[] = [];
    for (const file of telemetryDocCandidates) {
      try {
        docs.push(await fs.readFile(path.join(repoRoot(), "docs", file), "utf-8"));
      } catch (err) {
        if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
      }
    }
    expect(docs.length).toBeGreaterThan(0);
    const combined = docs.join("\n");

    for (const envVar of [
      "COWORK_SENTRY_DSN",
      "COWORK_POSTHOG_KEY",
      "COWORK_POSTHOG_HOST",
      "LANGFUSE_BASE_URL",
      "LANGFUSE_PUBLIC_KEY",
      "LANGFUSE_SECRET_KEY",
      "COWORK_DIAGNOSTICS_UPLOAD_URL",
      "COWORK_CLOUD_SYNC_ENDPOINT",
      "COWORK_DISABLE_NETWORK_TELEMETRY",
    ]) {
      expect(combined).toContain(envVar);
    }
  });

  test("protocol schema manifest matches versions, method counts, and ws_jsonrpc_schema.json", async () => {
    const manifest = loadProtocolSchemaManifest();

    expect(manifest.protocolVersion).toBe("0.1");
    expect(manifest.subprotocol).toBe("cowork.jsonrpc.v1");
    expect(manifest.websocketProtocolVersion).toBe(WEBSOCKET_PROTOCOL_VERSION);
    expect(manifest.methods.requests.length).toBeGreaterThanOrEqual(174);
    expect(manifest.methods.requests).toContain("cowork/workspace/office/open");
    expect(manifest.methods.requests).toContain("cowork/workspace/office/save");
    expect(manifest.methods.results.length).toBeGreaterThanOrEqual(173);
    expect(manifest.methods.notifications.length).toBeGreaterThanOrEqual(35);
    expect(manifest.methods.serverRequests).toEqual([
      "item/tool/requestUserInput",
      "item/commandExecution/requestApproval",
      "cowork/view/show",
    ]);

    const schemaJson = JSON.parse(
      await fs.readFile(
        path.join(repoRoot(), "crates", "cowork-protocol", "src", "ws_jsonrpc_schema.json"),
        "utf-8",
      ),
    ) as {
      properties: Record<
        "requests" | "results" | "notifications" | "serverRequests",
        { properties: Record<string, unknown> }
      >;
    };
    expect([...manifest.methods.requests].sort()).toEqual(
      Object.keys(schemaJson.properties.requests.properties).sort(),
    );
    expect([...manifest.methods.results].sort()).toEqual(
      Object.keys(schemaJson.properties.results.properties).sort(),
    );
    expect([...manifest.methods.notifications].sort()).toEqual(
      Object.keys(schemaJson.properties.notifications.properties).sort(),
    );
    expect([...manifest.methods.serverRequests].sort()).toEqual(
      Object.keys(schemaJson.properties.serverRequests.properties).sort(),
    );
  });

  test("extracts and resolves agent_docs/ repo paths in markdown and inline spans", () => {
    const cwd = repoRoot();

    expect(
      extractInlineRepoPaths(
        "Read `agent_docs/adding-models.md` and `../../agent_docs/desktop-ui.md` before editing.",
      ),
    ).toEqual(["agent_docs/adding-models.md", "../../agent_docs/desktop-ui.md"]);

    expect(
      extractMarkdownLinks(
        "See [Adding Models](agent_docs/adding-models.md) and [Desktop UI](../../agent_docs/desktop-ui.md).",
      ),
    ).toEqual(["agent_docs/adding-models.md", "../../agent_docs/desktop-ui.md"]);

    expect(resolveDocReferencePath(cwd, "AGENTS.md", "agent_docs/adding-models.md", "inline")).toBe(
      path.join(cwd, "agent_docs", "adding-models.md"),
    );
    expect(
      resolveDocReferencePath(
        cwd,
        "crates/cowork-desktop/README.md",
        "../../agent_docs/desktop-ui.md",
        "inline",
      ),
    ).toBe(path.join(cwd, "agent_docs", "desktop-ui.md"));
  });

  test("discovered path checks cover all active root docs, agent_docs, docs guides, and opencode prompts", async () => {
    const cwd = repoRoot();
    const discovered = await discoverCuratedDocsWithPathChecks(cwd);
    const discoveredSet = new Set<string>(discovered);

    expect(discoveredSet.has("README.md")).toBe(true);
    expect(discoveredSet.has("AGENTS.md")).toBe(true);
    expect(discoveredSet.has("docs/websocket-protocol.md")).toBe(true);
    expect(discoveredSet.has("docs/ui-foundation-plan.md")).toBe(false);
  });

  test("validateReferencedPaths passes on every discovered doc and catches missing paths", async () => {
    const cwd = repoRoot();
    const docs = await discoverCuratedDocsWithPathChecks(cwd);

    for (const docPath of docs) {
      const text = await fs.readFile(path.join(cwd, docPath), "utf-8");
      const failures = await validateReferencedPaths(cwd, docPath, text);
      expect(failures).toEqual([]);
    }

    const brokenChecks = await validateReferencedPaths(
      cwd,
      "docs/workspace-context.md",
      [
        "- [`src/workspace/context.ts`](../src/workspace/context.ts)",
        "- See `agent_docs/nonexistent-guide.md` and `test/h3.*.test.ts`.",
        "```bash",
        "bun run test -- test/h3.mobile-server-pairing.test.ts",
        "```",
      ].join("\n"),
    );
    expect(brokenChecks).toEqual([
      {
        ok: false,
        message: "docs/workspace-context.md references missing path: ../src/workspace/context.ts",
      },
      {
        ok: false,
        message: "docs/workspace-context.md references missing path: src/workspace/context.ts",
      },
      {
        ok: false,
        message:
          "docs/workspace-context.md references missing path: agent_docs/nonexistent-guide.md",
      },
      {
        ok: false,
        message: "docs/workspace-context.md references missing path: test/h3.*.test.ts",
      },
      {
        ok: false,
        message:
          "docs/workspace-context.md references missing path: test/h3.mobile-server-pairing.test.ts",
      },
    ]);
  });
});
