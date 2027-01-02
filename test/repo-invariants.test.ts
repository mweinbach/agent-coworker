import { describe, expect, test } from "bun:test";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import {
  jsonRpcControlRequestSchemas,
  jsonRpcControlResultSchemas,
} from "../src/shared/jsonrpcControlSchemas";

/**
 * Executable architecture, config, and dependency invariants that replace prose rules
 * previously documented in `agent_docs/` and `AGENTS.md`.
 */

const REPO_ROOT = path.resolve(import.meta.dir, "..");

function trackedFilesUnder(prefixes: string[]): string[] {
  const out = execFileSync("git", ["ls-files", "--", ...prefixes], {
    cwd: REPO_ROOT,
    encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024,
  });
  return out
    .split("\n")
    .filter((rel) => rel.length > 0 && fs.existsSync(path.join(REPO_ROOT, rel)));
}

describe("repository architecture and config invariants", () => {
  test("legacy .agent paths stay isolated from runtime code", () => {
    const files = trackedFilesUnder(["src", "packages"]).filter(
      (f) => f.endsWith(".ts") && !f.includes("/tests/") && !f.endsWith(".test.ts"),
    );

    const violations: string[] = [];
    for (const rel of files) {
      const content = fs.readFileSync(path.join(REPO_ROOT, rel), "utf8");
      for (const [idx, raw] of content.split("\n").entries()) {
        const text = raw.trim();
        if (text.startsWith("//") || text.startsWith("*")) continue;
        if (/(?:["'`/~\\])\.agent(?:\/|["'`])/.test(text)) {
          violations.push(`${rel}:${idx + 1}: ${text}`);
        }
      }
    }

    expect(violations).toEqual([]);
  });

  test("runtime code never reads foreign ~/.codex auth or config stores", () => {
    const files = trackedFilesUnder(["src", "packages"]).filter(
      (f) => f.endsWith(".ts") && !f.includes("/tests/") && !f.endsWith(".test.ts"),
    );

    const violations: string[] = [];
    for (const rel of files) {
      const content = fs.readFileSync(path.join(REPO_ROOT, rel), "utf8");
      for (const [idx, raw] of content.split("\n").entries()) {
        const text = raw.trim();
        if (text.startsWith("//") || text.startsWith("*")) continue;
        // `.codex-plugin` is a workspace/remote plugin manifest dir, not `~/.codex`.
        if (/(?:["'`/~\\])\.codex(?:\/|["'`])/.test(text)) {
          violations.push(`${rel}:${idx + 1}: ${text}`);
        }
      }
    }

    expect(violations).toEqual([]);
  });

  test("runtime src/ modules do not rely on fragile __dirname lookups", () => {
    const files = trackedFilesUnder(["src"]).filter((f) => f.endsWith(".ts"));
    const violations: string[] = [];
    for (const rel of files) {
      const content = fs.readFileSync(path.join(REPO_ROOT, rel), "utf8");
      for (const [idx, line] of content.split("\n").entries()) {
        if (/\b__dirname\b/.test(line)) {
          violations.push(`${rel}:${idx + 1}: ${line.trim()}`);
        }
      }
    }
    expect(violations).toEqual([]);
  });

  test("model overlays absent from models.dev declare required fallback fields and valid promptTemplates", () => {
    const providersDoc = JSON.parse(
      fs.readFileSync(path.join(REPO_ROOT, "config/providers.json"), "utf8"),
    ) as { providers: Array<{ id: string; modelsDev?: { provider?: string } }> };
    const modelsDevDoc = JSON.parse(
      fs.readFileSync(path.join(REPO_ROOT, "config/models-dev.json"), "utf8"),
    ) as { providers: Record<string, { models?: Record<string, unknown> }> };

    const modelsDevByProvider = new Map(
      providersDoc.providers.map((p) => [p.id, p.modelsDev?.provider]),
    );

    const modelsRoot = path.join(REPO_ROOT, "config/models");
    const violations: string[] = [];
    for (const entry of fs.readdirSync(modelsRoot, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      const mdProvider = modelsDevByProvider.get(entry.name);
      const mdModels = mdProvider ? (modelsDevDoc.providers[mdProvider]?.models ?? {}) : {};
      const dir = path.join(modelsRoot, entry.name);
      for (const file of fs.readdirSync(dir)) {
        if (!file.endsWith(".json")) continue;
        const rel = `config/models/${entry.name}/${file}`;
        const model = JSON.parse(fs.readFileSync(path.join(dir, file), "utf8")) as {
          id?: string;
          modelsDevId?: string;
          displayName?: unknown;
          knowledgeCutoff?: unknown;
          supportsImageInput?: unknown;
          promptTemplate?: unknown;
        };
        const mdKey = model.modelsDevId ?? model.id ?? "";
        if (!(mdKey in mdModels)) {
          for (const field of ["displayName", "knowledgeCutoff", "supportsImageInput"] as const) {
            if (model[field] === undefined) {
              violations.push(
                `${rel}: not in models.dev (${mdKey}); must explicitly define ${field}`,
              );
            }
          }
        }
        if (typeof model.promptTemplate === "string") {
          const templatePath = path.join(REPO_ROOT, "prompts", model.promptTemplate);
          if (!fs.existsSync(templatePath)) {
            violations.push(`${rel}: missing promptTemplate prompts/${model.promptTemplate}`);
          }
        }
      }
    }

    expect(violations).toEqual([]);
  });

  test("biome.json carries no dead React or Tailwind rules when react is not a dependency", () => {
    const pkg = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8")) as {
      dependencies?: Record<string, string>;
      devDependencies?: Record<string, string>;
    };
    const hasReact = Boolean(pkg.dependencies?.react) || Boolean(pkg.devDependencies?.react);
    if (hasReact) return;

    const biomeRaw = fs.readFileSync(path.join(REPO_ROOT, "biome.json"), "utf8");
    for (const deadRule of [
      "useExhaustiveDependencies",
      "noRenderReturnValue",
      "noVoidElementsWithChildren",
      "noArrayIndexKey",
      "tailwindDirectives",
    ]) {
      expect(biomeRaw).not.toContain(deadRule);
    }
  });

  test("TS control request and result schemas match canonical additionalProperties: false strictness", () => {
    const reqKeys = Object.keys(jsonRpcControlRequestSchemas).sort();
    const resKeys = Object.keys(jsonRpcControlResultSchemas).sort();
    expect(reqKeys).toEqual(resKeys);

    const canonical = JSON.parse(
      fs.readFileSync(
        path.join(REPO_ROOT, "crates/cowork-protocol/src/ws_jsonrpc_schema.json"),
        "utf8",
      ),
    ) as {
      properties: {
        requests: { properties: Record<string, { additionalProperties?: unknown }> };
      };
    };

    const nonStrict: string[] = [];
    for (const [method, schema] of Object.entries(jsonRpcControlRequestSchemas)) {
      const canonicalReq = canonical.properties.requests.properties[method];
      if (canonicalReq?.additionalProperties === false) {
        const parsed = schema.safeParse({ __repoInvariantUnknownField: true });
        if (parsed.success) {
          nonStrict.push(method);
        }
      }
    }
    expect(nonStrict).toEqual([]);
  });

  test("pruned unstructured agent prose and dead skill trees stay removed", () => {
    for (const removedPath of [
      "agent_docs",
      ".agents/skills/ai-elements",
      ".agents/skills/ai-sdk",
      ".agents/skills/animation-vocabulary",
      ".agents/skills/apple-design",
      ".agents/skills/bun",
      ".agents/skills/emil-design-eng",
      ".agents/skills/improve-animations",
      ".agents/skills/review-animations",
      ".agents/skills/shadcn",
      ".agents/skills/shadcn-ui",
      ".claude/skills",
      "skills-lock.json",
      ".opencode",
      "docs/ui-foundation-plan.md",
      "docs/desktop-design-system.md",
      "docs/harness/slo.md",
      "prompts/system-models/.research",
    ]) {
      expect(fs.existsSync(path.join(REPO_ROOT, removedPath))).toBe(false);
    }
  });

  test("Blood shared UI primitives live in desktop_kit, not per-screen copies", () => {
    const shared = new Set([
      "action",
      "action_off",
      "action_icon",
      "press",
      "glyph",
      "glyph_off",
      "glyph_sized",
      "glyph_sized_with",
      "small_glyph",
      "small_glyph_with",
      "quiet_button",
      "small_button",
      "badge",
      "dot",
      "tile",
      "switch",
      "limited_switch",
      "segments",
      "tick",
      "tick_row",
      "monogram",
      "name_flow",
      "item_row",
      "setting",
      "section_header",
      "notice",
      "empty_state",
      "empty_within",
      "stat_tile",
      "page_text",
      "middle_text",
      "search_text",
      "text_entry",
      "choice_trigger",
      "choice_trigger_with",
      "floating",
      "backdrop",
      "surface",
      "outlined_surface",
      "hairline",
      "divider",
      "page_note",
      "nav",
      "nav_icon",
      "wrapped_lines",
      "working_logo",
      "logo_mark",
      "working_row",
      "orb",
    ]);
    const roots = ["blood/desktop/src", "blood/cowork-ui-gallery/src"];
    const offenders: string[] = [];
    const walk = (rel: string) => {
      const abs = path.join(REPO_ROOT, rel);
      if (!fs.existsSync(abs)) return;
      for (const entry of fs.readdirSync(abs, { withFileTypes: true })) {
        const child = `${rel}/${entry.name}`;
        if (entry.isDirectory()) {
          walk(child);
          continue;
        }
        if (!entry.name.endsWith(".blood") || entry.name.endsWith("_tests.blood")) continue;
        for (const [idx, line] of fs
          .readFileSync(path.join(REPO_ROOT, child), "utf8")
          .split("\n")
          .entries()) {
          const match = line.match(
            /^(?:pub\s+)?(?:priv\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>]+>)?\s*\(/,
          );
          if (match && shared.has(match[1]))
            offenders.push(`${child}:${idx + 1} defines ${match[1]}`);
        }
      }
    };
    for (const root of roots) walk(root);
    expect(offenders).toEqual([]);
    for (const rel of [
      "blood/desktop_kit/package.blood",
      "blood/desktop_kit/src/theme.blood",
      "blood/desktop_kit/src/controls.blood",
      "blood/cowork-ui-gallery/package.blood",
    ]) {
      expect(fs.existsSync(path.join(REPO_ROOT, rel))).toBe(true);
    }
  });

  test("Blood tests outside desktop live in dedicated test files to avoid caller widening", () => {
    // Passing a non-test `.blood` file to `blood test` runs 1-hop callers across downstream
    // packages (`scope=local`), pulling heavy packages like `desktop`, `delivery`, or
    // `presentations` into small packages like `client`, `config`, and `drawing`.
    const offenders = trackedFilesUnder(["blood"]).filter((rel) => {
      if (!rel.endsWith(".blood") || !rel.includes("/src/")) return false;
      if (rel.startsWith("blood/desktop/")) return false;
      const base = path.basename(rel);
      if (base.endsWith("_tests.blood") || base.endsWith("_test.blood") || base === "tests.blood") {
        return false;
      }
      const text = fs.readFileSync(path.join(REPO_ROOT, rel), "utf8");
      return /^test "/m.test(text);
    });
    expect(offenders).toEqual([]);
  });

  test("Blood desktop tests live in dedicated test files to avoid transitive widening", () => {
    const offenders = trackedFilesUnder(["blood/desktop/src"]).filter((rel) => {
      if (!rel.endsWith(".blood")) return false;
      const base = path.basename(rel);
      if (base.endsWith("_tests.blood") || base.endsWith("_test.blood") || base === "tests.blood") {
        return false;
      }
      const text = fs.readFileSync(path.join(REPO_ROOT, rel), "utf8");
      return /^test "/m.test(text);
    });
    expect(offenders).toEqual([]);
  });

  test("the compiled Mac icon belongs to the icon in the repository", () => {
    // Only a Mac can compile AppIcon.icon. The "Mac app icon" workflow does it on every branch that
    // changes the icon: commit the Assets.car and Assets.car.sources of its artifact.
    const icons = path.join(REPO_ROOT, "crates/cowork-desktop/packaging/icons");
    const now = trackedFilesUnder(["crates/cowork-desktop/packaging/icons/AppIcon.icon"])
      .sort()
      .map((rel) => {
        const bytes = fs.readFileSync(path.join(REPO_ROOT, rel));
        const name = rel.slice("crates/cowork-desktop/packaging/icons/".length);
        return `${createHash("sha256").update(bytes).digest("hex")}  ${name}`;
      });
    expect(now.length).toBeGreaterThan(0);
    expect(fs.readFileSync(path.join(icons, "Assets.car.sources"), "utf8").trim()).toBe(
      now.join("\n"),
    );
    expect(fs.existsSync(path.join(icons, "Assets.car"))).toBe(true);
  });
});
