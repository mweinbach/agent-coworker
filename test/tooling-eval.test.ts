import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import path from "node:path";

import {
  EvalCaseSchema,
  EvalConfigSchema,
  ProfilesFileSchema,
  VariantManifestSchema,
} from "../packages/harness/src/toolingEvalTypes";

const REPO_ROOT = path.resolve(import.meta.dir, "..");
const EVALS_DIR = path.join(REPO_ROOT, "packages/harness/evals");

describe("tooling eval definitions", () => {
  test("config.json and profiles.json validate cleanly", () => {
    const config = EvalConfigSchema.parse(
      JSON.parse(fs.readFileSync(path.join(EVALS_DIR, "config.json"), "utf8")),
    );
    expect(config.defaultCopyFiles).toContain("AGENTS.md");
    expect(config.defaultCopyFiles).toContain("CLAUDE.md");

    const profiles = ProfilesFileSchema.parse(
      JSON.parse(fs.readFileSync(path.join(EVALS_DIR, "profiles.json"), "utf8")),
    );
    for (const [suite, members] of Object.entries(profiles.suites)) {
      for (const member of members) {
        expect(
          profiles.targets[member],
          `suite ${suite} references unknown target ${member}`,
        ).toBeDefined();
      }
    }
  });

  test("all eval cases validate against schema, have unique IDs, and compile valid regexes", () => {
    const casesDir = path.join(EVALS_DIR, "cases");
    const files = fs
      .readdirSync(casesDir)
      .filter((f) => f.endsWith(".json"))
      .sort();
    expect(files.length).toBeGreaterThanOrEqual(20);

    const seen = new Set<string>();
    for (const file of files) {
      const parsed = EvalCaseSchema.parse(
        JSON.parse(fs.readFileSync(path.join(casesDir, file), "utf8")),
      );
      expect(seen.has(parsed.id), `duplicate case id ${parsed.id}`).toBe(false);
      seen.add(parsed.id);

      const checkIds = new Set<string>();
      for (const check of parsed.checks) {
        expect(checkIds.has(check.id), `duplicate check id ${parsed.id}:${check.id}`).toBe(false);
        checkIds.add(check.id);
        if (check.regex && check.pattern !== undefined) {
          expect(() => new RegExp(check.pattern!, check.flags)).not.toThrow();
        }
      }

      for (const rel of parsed.copyFiles) {
        expect(
          fs.existsSync(path.join(REPO_ROOT, rel)),
          `${file} copyFiles missing repo path: ${rel}`,
        ).toBe(true);
      }
    }
  });

  test("all variant manifests validate cleanly", () => {
    const variantsDir = path.join(EVALS_DIR, "variants");
    if (!fs.existsSync(variantsDir)) return;
    for (const entry of fs.readdirSync(variantsDir, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      const dir = path.join(variantsDir, entry.name);
      const manifestPath = path.join(dir, "manifest.json");
      if (!fs.existsSync(manifestPath)) continue;
      const manifest = VariantManifestSchema.parse(
        JSON.parse(fs.readFileSync(manifestPath, "utf8")),
      );
      if (manifest.appendSystemPromptFile) {
        expect(fs.existsSync(path.join(dir, manifest.appendSystemPromptFile))).toBe(true);
      }
      if (manifest.systemPromptFile) {
        expect(fs.existsSync(path.join(dir, manifest.systemPromptFile))).toBe(true);
      }
    }
  });
});
