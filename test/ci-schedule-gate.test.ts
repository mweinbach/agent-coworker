import { afterEach, describe, expect, test } from "bun:test";
import fs from "node:fs";
import path from "node:path";
import { which } from "../src/platform/exec";
import { hostPlatform } from "../src/platform/host";
import { scratchRoots } from "../src/platform/scratchRoots";

const scriptPath = path.resolve(import.meta.dir, "../.github/actions/ci-schedule-gate/decide.sh");
const roots: string[] = [];

afterEach(() => {
  for (const root of roots.splice(0)) fs.rmSync(root, { recursive: true, force: true });
});

type Run = {
  id: number;
  head_sha: string;
  head_branch: string;
  event: string;
  status: string;
  conclusion: string | null;
  html_url: string;
  head_repository: { full_name: string };
};

function run(id: number, overrides: Partial<Run> = {}): Run {
  return {
    id,
    head_sha: "current",
    head_branch: "main",
    event: "schedule",
    status: "completed",
    conclusion: "success",
    html_url: `https://example.test/runs/${id}`,
    head_repository: { full_name: "owner/repo" },
    ...overrides,
  };
}

const current = run(100, { status: "in_progress", conclusion: null });

function decide(runs: Run[] | string, env: Record<string, string> = {}) {
  const root = fs.mkdtempSync(path.join(scratchRoots()[0], "cowork-ci-gate-"));
  roots.push(root);
  const response = path.join(root, "response.json");
  const log = path.join(root, "gh.log");
  const output = path.join(root, "output");
  if (runs !== "error") {
    fs.writeFileSync(
      response,
      typeof runs === "string" ? runs : JSON.stringify({ workflow_runs: [current, ...runs] }),
    );
  }
  fs.writeFileSync(
    path.join(root, "gh"),
    `#!/usr/bin/env bash\necho "$*" >> "${log}"\ncat "${response}"\n`,
    { mode: 0o755 },
  );
  const result = Bun.spawnSync(["bash", scriptPath], {
    env: {
      PATH: `${root}${path.delimiter}${process.env.PATH ?? ""}`,
      GITHUB_REPOSITORY: "owner/repo",
      GITHUB_WORKFLOW_REF: "owner/repo/.github/workflows/ci.yml@refs/heads/main",
      GITHUB_EVENT_NAME: "schedule",
      GITHUB_REF_NAME: "main",
      GITHUB_SHA: "current",
      GITHUB_RUN_ID: "100",
      GITHUB_RUN_ATTEMPT: "1",
      GITHUB_OUTPUT: output,
      GITHUB_STEP_SUMMARY: path.join(root, "summary"),
      ...env,
    },
  });
  const stdout = result.stdout.toString();
  expect(result.exitCode, `${stdout}\n${result.stderr.toString()}`).toBe(0);
  const outputs = Object.fromEntries(
    fs
      .readFileSync(output, "utf8")
      .trim()
      .split("\n")
      .map((line) => line.split("=")),
  );
  return {
    ...outputs,
    stdout,
    calls: fs.existsSync(log) ? fs.readFileSync(log, "utf8").trim().split("\n") : [],
  } as { run: string; base: string; stdout: string; calls: string[] };
}

describe.skipIf(hostPlatform() === "win32" || !which("jq"))("CI schedule gate", () => {
  test("skips when the last run passed on the same commit", () => {
    const result = decide([run(90, { conclusion: "failure" }), run(99)]);
    expect(result.run).toBe("false");
    expect(result.stdout).toContain("https://example.test/runs/99");
    expect(result.calls[0]).toContain("repos/owner/repo/actions/workflows/ci.yml/runs");
    expect(result.calls[0]).toContain("branch=main");
  });

  test("counts earlier manual and push runs", () => {
    for (const event of ["workflow_dispatch", "push"]) {
      expect(decide([run(99, { event })]).run).toBe("false");
    }
  });

  test("runs when there are new commits", () => {
    expect(decide([run(99, { head_sha: "older" })]).run).toBe("true");
  });

  test("runs again when the last run on this commit did not pass", () => {
    for (const conclusion of ["failure", "cancelled", "timed_out", "startup_failure", null]) {
      expect(decide([run(99, { conclusion }), run(90)]).run, String(conclusion)).toBe("true");
    }
    expect(decide([run(99, { status: "in_progress", conclusion: null }), run(90)]).run).toBe(
      "true",
    );
  });

  test("ignores later runs, pull requests, and forks", () => {
    const unrelated = [
      run(101),
      run(98, { event: "pull_request" }),
      run(97, { head_repository: { full_name: "fork/repo" } }),
    ];
    expect(decide(unrelated).run).toBe("true");
    expect(decide([...unrelated, run(90, { conclusion: "failure" })]).run).toBe("true");
  });

  test("runs when the history is empty or unreadable", () => {
    expect(decide([]).run).toBe("true");
    for (const response of ["error", "not json", "{}", ""]) {
      expect(decide(response).run, response).toBe("true");
    }
  });

  test("always runs when started or restarted by hand", () => {
    const manual = decide([run(99)], { GITHUB_EVENT_NAME: "workflow_dispatch" });
    expect(manual.run).toBe("true");
    expect(manual.calls).toEqual([]);
    expect(decide([run(99)], { GITHUB_RUN_ATTEMPT: "2" }).run).toBe("true");
  });

  test("finds the newest other commit of main that passed", () => {
    const env = { FIND_BASE: "true" };
    expect(
      decide([run(99, { conclusion: "failure" }), run(98), run(97, { head_sha: "green" })], env)
        .base,
    ).toBe("green");
    const branch = decide([run(97, { head_sha: "green" })], {
      ...env,
      GITHUB_EVENT_NAME: "workflow_dispatch",
      GITHUB_REF_NAME: "feature",
    });
    expect(branch.base).toBe("green");
    expect(branch.calls[0]).toContain("branch=main");
    expect(decide("error", env)).toMatchObject({ run: "true", base: "" });
  });
});
