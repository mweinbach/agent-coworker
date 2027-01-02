import { describe, expect, test } from "bun:test";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { which } from "../src/platform/exec";
import { scratchRoots } from "../src/platform/scratchRoots";

// The skills ship finished files, the scripts that make them, and the arguments that a script writes for the tool.
// `scripts/build_skill_templates.sh` makes all of them anew.
const skills = path.join(import.meta.dir, "..", "skills");
const python = which("python3") ?? which("python");
const extensions: Record<string, string> = {
  documents: "docx",
  pdfs: "pdf",
  presentations: "pptx",
  spreadsheets: "xlsx",
};

const templates = Object.keys(extensions).flatMap((skill) =>
  readdirSync(path.join(skills, skill, "templates"))
    .filter((file) => file.endsWith(".content.json"))
    .map((file) => ({ skill, name: file.slice(0, -".content.json".length) })),
);

function runTemplate(skill: string, name: string, args: string[]) {
  const script = path.join(skills, skill, "templates", `${name}.py`);
  return Bun.spawnSync([python ?? "python3", "-B", script, ...args], {
    env: { ...process.env, PYTHONUTF8: "1" },
  });
}

describe("skill templates", () => {
  test("each has its script, its content, the arguments of the tool, and the finished file", () => {
    expect(templates.length).toBe(11);
    for (const { skill, name } of templates) {
      for (const end of ["py", "content.json", "tool.json", extensions[skill]]) {
        expect(existsSync(path.join(skills, skill, "templates", `${name}.${end}`))).toBe(true);
      }
    }
  });

  test.skipIf(!python)(
    "each script writes what is checked in, and names a field that is missing",
    () => {
      const folder = mkdtempSync(path.join(scratchRoots()[0], "skill-templates-"));
      try {
        for (const { skill, name } of templates) {
          const output = path.join(folder, `${name}.tool.json`);
          const run = runTemplate(skill, name, ["--output", output]);
          expect(run.stderr.toString()).toBe("");
          expect(run.exitCode).toBe(0);
          const folderOfSkill = path.join(skills, skill, "templates");
          for (const file of [`${name}.tool.json`, `${name}.fields.json`]) {
            const kept = path.join(folderOfSkill, file);
            if (!existsSync(kept)) continue;
            expect(JSON.parse(readFileSync(path.join(folder, file), "utf8"))).toEqual(
              JSON.parse(readFileSync(kept, "utf8")),
            );
          }

          const empty = path.join(folder, "empty.json");
          writeFileSync(empty, "{}");
          const wrong = runTemplate(skill, name, ["--content", empty, "--output", output]);
          expect(wrong.exitCode).toBe(1);
          expect(wrong.stderr.toString()).toContain("empty.json has no '");
        }
      } finally {
        rmSync(folder, { recursive: true, force: true });
      }
    },
  );

  test.skipIf(!python)("the script in each guide runs with the parts of its skill", () => {
    const folder = mkdtempSync(path.join(scratchRoots()[0], "skill-guides-"));
    const contents: Record<string, object> = {
      presentations: {
        title: "Pilot",
        subtitle: "May 2027",
        footer: "Pilot",
        result: "The pilot saved a day",
        numbers: [{ value: "1 day", label: "Saved" }],
        points: ["Go on"],
      },
      documents: {
        title: "Pilot",
        lead: "It **worked**.",
        figures: [{ value: "1 day", label: "saved" }],
        findings: ["We go on.", { list: ["One", "Two"] }],
      },
      spreadsheets: {
        title: "Costs",
        chart: "Travel costs most",
        items: [{ name: "Travel", plan: 10, actual: 12 }],
      },
    };
    try {
      for (const [skill, content] of Object.entries(contents)) {
        const guide = readFileSync(path.join(skills, skill, "references", "templates.md"), "utf8");
        const code = guide.match(/```python\n([\s\S]*?)```/)?.[1];
        expect(code).toBeDefined();
        const script = path.join(folder, `${skill}.py`);
        const input = path.join(folder, `${skill}.content.json`);
        const output = path.join(folder, `${skill}.json`);
        writeFileSync(script, code ?? "");
        writeFileSync(input, JSON.stringify(content));
        const run = Bun.spawnSync([python ?? "python3", "-B", script, "--output", output], {
          env: {
            ...process.env,
            PYTHONPATH: path.join(skills, skill, "templates"),
            PYTHONUTF8: "1",
          },
        });
        expect(run.stderr.toString()).toBe("");
        expect(existsSync(output)).toBe(true);
      }
    } finally {
      rmSync(folder, { recursive: true, force: true });
    }
  });
});
