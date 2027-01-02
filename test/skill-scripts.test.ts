import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { which } from "../src/platform/exec";

// Each of these skills has a guide to scripts, and example scripts with their data. The Blood tests of the Office and PDF tools
// run the calls of the guides with what the scripts write, which test/fixtures/skill-scripts keeps.
const root = path.join(import.meta.dir, "..");
const skills = ["documents", "pdfs", "presentations", "spreadsheets"];
const python = which("python3") ?? which("python");

describe("skill scripts", () => {
  test("each guide runs every script of its folder, and every data file is used", () => {
    for (const skill of skills) {
      const folder = path.join(root, "skills", skill);
      const guide = readFileSync(path.join(folder, "references", "scripting.md"), "utf8");
      const files = readdirSync(path.join(folder, "examples"));
      expect(files.length).toBeGreaterThan(8);
      for (const file of files) {
        if (file.endsWith(".py")) expect(guide).toContain(`](../examples/${file})`);
        expect(guide).toContain(`SKILL/examples/${file}`);
      }
    }
  });

  for (const skill of skills) {
    test.skipIf(!python)(`the scripts of ${skill} write what the tests of its tools read`, () => {
      const script = path.join(root, "scripts", "run_skill_scripts.py");
      const run = Bun.spawnSync([python ?? "python3", "-B", script, "--check", skill], {
        env: { ...process.env, PYTHONUTF8: "1" },
      });
      expect(run.stderr.toString()).toBe("");
      expect(run.exitCode).toBe(0);
    });
  }
});
