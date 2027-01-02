import { describe, expect, test } from "bun:test";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";

const workflowPath = new URL("../.github/workflows/ci.yml", import.meta.url);
const rootPackagePath = new URL("../package.json", import.meta.url);
const bunVersionPath = new URL("../.bun-version", import.meta.url);
const setupBunActionPath = new URL("../.github/actions/setup-bun/action.yml", import.meta.url);
const workflow = readFileSync(workflowPath, "utf8");
const macWorkflow = readFileSync(
  new URL("../.github/workflows/ci-macos.yml", import.meta.url),
  "utf8",
);
const rootPackage = JSON.parse(readFileSync(rootPackagePath, "utf8")) as {
  packageManager: string;
  scripts?: Record<string, string>;
};
const setupBunAction = readFileSync(setupBunActionPath, "utf8");
const bunVersion = readFileSync(bunVersionPath, "utf8").trim();
type Workflow = {
  on: Record<string, unknown>;
  concurrency: { group: string; "cancel-in-progress": string };
  jobs: Record<
    string,
    {
      needs?: string | string[];
      if?: string;
      permissions?: Record<string, string>;
      strategy?: {
        matrix?: {
          include?: Array<{ group?: string; programs?: string }>;
        };
      };
      steps: Array<{
        uses?: string;
        run?: string;
        if?: string;
        "continue-on-error"?: boolean;
        with?: Record<string, string>;
      }>;
    }
  >;
};
const { jobs, concurrency } = Bun.YAML.parse(workflow) as Workflow;
const mac = Bun.YAML.parse(macWorkflow) as Workflow;

describe("main CI workflow", () => {
  test("pins setup-bun to the stable version declared in package.json", () => {
    expect(workflow).toContain("uses: ./.github/actions/setup-bun");
    expect(setupBunAction).toContain("- name: Setup Bun");
    // The third-party setup action must stay pinned to an immutable commit SHA
    // (not a mutable tag) to prevent supply-chain compromise via retagging.
    expect(setupBunAction).toMatch(/uses: oven-sh\/setup-bun@[0-9a-f]{40}\b/);
    expect(setupBunAction).not.toMatch(/uses: oven-sh\/setup-bun@v\d/);
    expect(setupBunAction).toContain('bun-version-file: ".bun-version"');
    expect(bunVersion).toMatch(/^\d+\.\d+\.\d+$/);
    expect(rootPackage.packageManager).toBe(`bun@${bunVersion}`);
  });

  test("caches dependencies", () => {
    expect(workflow).toContain("cache-scope: mobile");
    expect(setupBunAction).toContain("save-cache:");
    expect(setupBunAction).toContain("uses: actions/cache@v4");
    expect(setupBunAction).toContain("uses: actions/cache/restore@v4");
    expect(setupBunAction).toContain(
      "if: ${{ inputs.install-command != '' && inputs.save-cache == 'true' }}",
    );
    expect(setupBunAction).toContain(
      "if: ${{ inputs.install-command != '' && inputs.save-cache != 'true' }}",
    );
    expect(setupBunAction).toContain("~/.bun/install/cache");
    expect(setupBunAction).not.toContain("~/.cache/electron");
    expect(setupBunAction).not.toContain("apps/desktop/package.json");
    expect(setupBunAction).toContain("bun install --frozen-lockfile");
    expect(setupBunAction).not.toContain("node_modules");
    expect(workflow).toContain("run: bun install --cwd apps/mobile --frozen-lockfile");
  });

  test("installs locked mobile SDK dependencies before the full test suite", () => {
    const steps = jobs.test.steps;
    const setupIndex = steps.findIndex((step) => step.uses === "./.github/actions/setup-bun");
    const installIndex = steps.findIndex(
      (step) => step.run === "bun install --cwd apps/mobile --frozen-lockfile",
    );
    const testIndex = steps.findIndex((step) => step.run === "bun run test");

    expect(setupIndex).toBeGreaterThanOrEqual(0);
    expect(installIndex).toBeGreaterThan(setupIndex);
    expect(testIndex).toBeGreaterThan(installIndex);
    expect(steps[installIndex].if).toBeUndefined();
    expect(steps[installIndex]["continue-on-error"]).toBeUndefined();
  });

  test("shares the mobile dependency cache and lock inputs with the Mobile job", () => {
    const testSetup = jobs.test.steps.find((step) => step.uses === "./.github/actions/setup-bun");
    const mobileSetup = jobs.mobile.steps.find(
      (step) => step.uses === "./.github/actions/setup-bun",
    );
    const inputs = testSetup?.with;
    const cachePaths = inputs?.["cache-dependency-path"]?.trim().split(/\s+/) ?? [];

    expect(inputs?.["cache-scope"]).toBe("mobile");
    expect(inputs).toEqual(mobileSetup?.with);
    expect(cachePaths).toContain("bun.lock");
    expect(cachePaths).toContain("apps/mobile/bun.lock");
    expect(cachePaths).toContain("apps/mobile/package.json");
  });

  test("keeps the core reliability guardrails", () => {
    expect(rootPackage.scripts?.test).toBe("bun scripts/run_tests.ts");
    expect(rootPackage.scripts?.["test:stable"]).toBeUndefined();
    expect(workflow).toContain("- name: Docs consistency check");
    expect(workflow).toContain("run: bun run docs:check");
    expect(workflow).toContain("- name: Typecheck");
    expect(workflow).toContain("run: bun run typecheck");
    expect(workflow).toContain("- name: Unit tests");
    // Keep the workflow on the project runner. Windows/Linux retain the direct
    // single-process serial run; the runner adds per-file isolation on Darwin
    // because Bun otherwise leaks mock.module registrations between
    // unrelated desktop files. Do not add parallelism or sharding without
    // re-validating the complete suite.
    expect(workflow).toMatch(/- name: Unit tests\s*\n\s*run: bun run test\n/);
    expect(workflow).not.toContain("--max-concurrency");
    expect(workflow).not.toContain("run: bun run test:stable");
  });

  test("shares the root compiler without coupling raw-loop or mobile commands", () => {
    const harnessPackage = JSON.parse(
      readFileSync(new URL("../packages/harness/package.json", import.meta.url), "utf8"),
    );
    expect(rootPackage.scripts?.typecheck).toBe("bunx tsc --noEmit");
    expect(rootPackage.scripts?.start).toBe("bun scripts/start_desktop.ts");
    expect(rootPackage.scripts?.["app:mobile:typecheck"]).toBe(
      "cd apps/mobile && bun run typecheck",
    );
    expect(rootPackage.scripts?.["harness:run"]).toBe(
      "bun packages/harness/src/run_raw_agent_loops.ts",
    );
    expect(harnessPackage.scripts).toBeUndefined();
    expect(harnessPackage.devDependencies.typescript).toBeUndefined();
  });

  test("lets runs on main finish, with macOS in a workflow of its own", () => {
    for (const settings of [concurrency, mac.concurrency]) {
      expect(settings["cancel-in-progress"]).toBe("${{ github.ref != 'refs/heads/main' }}");
      expect(settings.group).toContain("${{ github.workflow }}-${{ github.ref }}");
    }
    expect(workflow).not.toContain("xcode-27");
  });

  test("runs the mobile install, typecheck, autolinking, and dual-platform export lane", () => {
    expect(workflow).toContain("mobile:");
    expect(workflow).toContain("name: Mobile");
    expect(workflow).toContain("timeout-minutes: 10");
    expect(workflow).toContain("- name: Install mobile dependencies");
    expect(workflow).toContain("run: bun install --cwd apps/mobile");
    expect(workflow).toContain("- name: Mobile typecheck");
    expect(workflow).toContain("run: bun run app:mobile:typecheck");
    expect(workflow).toContain("- name: Verify Expo autolinking");
    expect(workflow).toContain("expo-modules-autolinking resolve --platform apple --json");
    expect(workflow).toContain("expo-modules-autolinking resolve --platform android --json");
    expect(workflow).toContain('"packageName":"cowork-pinned-https"');
    expect(workflow).toContain("- name: Export iOS and Android mobile bundles");
    expect(workflow).toContain(
      'bunx expo export --platform ios --platform android --output-dir "$RUNNER_TEMP/cowork-mobile" --clear',
    );
    expect(workflow).not.toContain("- name: Android native build smoke");
    expect(workflow).not.toContain("./gradlew :app:assembleDebug");
    expect(workflow).not.toContain("actions/setup-java@v4");
  });

  test("starts every check workflow only on a four-hour schedule or by hand", () => {
    for (const name of ["ci.yml", "ci-macos.yml"]) {
      const parsed = Bun.YAML.parse(
        readFileSync(new URL(`../.github/workflows/${name}`, import.meta.url), "utf8"),
      ) as Workflow;
      expect(Object.keys(parsed.on).sort(), name).toEqual(["schedule", "workflow_dispatch"]);
      expect(parsed.on.schedule, name).toEqual([{ cron: "17 */4 * * *" }]);
      expect(parsed.concurrency["cancel-in-progress"], name).toBe(
        "${{ github.ref != 'refs/heads/main' }}",
      );

      const { gate, ...checks } = parsed.jobs;
      expect(gate?.permissions?.actions, name).toBe("read");
      expect(
        gate?.steps.some((step) => step.uses === "./.github/actions/ci-schedule-gate"),
        name,
      ).toBe(true);
      expect(Object.keys(checks).length, name).toBeGreaterThan(0);
      for (const [id, job] of Object.entries(checks)) {
        expect([job.needs].flat(), `${name}: ${id}`).toContain("gate");
        expect(job.if, `${name}: ${id}`).toStartWith("needs.gate.outputs.run == 'true'");
      }
    }
  });

  test("leaves no workflow that starts on pull requests or pushes to main", () => {
    const dir = new URL("../.github/workflows/", import.meta.url);
    expect(existsSync(new URL("auto-update-pr-branches.yml", dir))).toBe(false);
    for (const name of readdirSync(dir)) {
      const { on } = Bun.YAML.parse(readFileSync(new URL(name, dir), "utf8")) as {
        on: Record<string, Record<string, string[]> | null>;
      };
      expect(on, name).not.toHaveProperty("pull_request");
      expect(on, name).not.toHaveProperty("pull_request_target");
      expect(on, name).not.toHaveProperty("merge_group");
      if (!("push" in on)) continue;
      const push = on.push ?? {};
      // Releases start from tags, and the icon builder only from other branches.
      const tagsOnly = push.tags !== undefined && push.branches === undefined;
      expect(tagsOnly || (push["branches-ignore"] ?? []).includes("main"), name).toBe(true);
    }
  });

  test("keeps Blood unpinned in CI", () => {
    expect(workflow).not.toContain("BLOOD_VERSION");
    expect(macWorkflow).not.toContain("BLOOD_VERSION");
  });

  test("checks the Blood port and the schema it generates", () => {
    const steps = jobs.blood?.steps.map((step) => step.run ?? "") ?? [];
    expect(steps.join("\n")).toContain("./update.sh");
    expect(steps).toContain("./check.sh check");
    expect(steps).toContain("./check.sh lint");
    // Every part of the tests runs on every host.
    const tests = jobs["blood-test"];
    expect(tests?.steps.map((step) => step.run ?? "")).toContain(
      "./check.sh test --shard ${{ matrix.part }} --slowest 5 --skip-tag manual",
    );
    const macRuns = [...mac.jobs.blood.steps, ...mac.jobs["blood-test"].steps].map((s) => s.run);
    expect(macRuns).toContain("./check.sh check");
    expect(macRuns).toContain(
      "./check.sh test --shard ${{ matrix.part }} --slowest 5 --skip-tag manual",
    );
    expect(workflow).toContain("part: [1/8, 2/8, 3/8, 4/8, 5/8, 6/8, 7/8, 8/8]");
    expect(macWorkflow).toContain("part: [1/5, 2/5, 3/5, 4/5, 5/5]");
    expect(steps.join("\n")).toContain(
      "--check ../crates/cowork-protocol/src/ws_jsonrpc_schema.json",
    );
    const winIr = jobs["blood-windows-ir"];
    const winIrSteps = winIr?.steps.map((step) => step.run ?? "").join("\n") ?? "";
    expect(winIrSteps).toContain("./update.sh");
    expect(winIrSteps).toMatch(
      /for program in \$\{\{ matrix\.programs \}\}; do\n\s+blood build "\$program\.main" --emit ir/,
    );
    const winIrPrograms = (winIr?.strategy?.matrix?.include ?? [])
      .flatMap((entry) => (entry.programs ?? "").split(/\s+/).filter(Boolean))
      .sort();
    expect(winIrPrograms).toEqual([
      "cli",
      "delivery",
      "desktop",
      "mobile_relay_fixture",
      "protocol_schema",
      "server",
      "windows_check",
    ]);
    expect(workflow).not.toContain("pull_request.number != 413");
  });

  test("keeps Rust and Cargo out of ci.yml and ci-macos.yml", () => {
    for (const [name, content] of [
      ["ci.yml", workflow],
      ["ci-macos.yml", macWorkflow],
    ] as const) {
      expect(content, name).not.toContain("setup-rust-cache");
      expect(content, name).not.toMatch(/\bcargo\b|CARGO_|\brustup\b|\brustc\b/i);
    }
  });

  test("runs Linux Blood tests under real bubblewrap enforcement", () => {
    for (const job of ["blood-test"]) {
      expect(
        jobs[job]?.steps.some((step) => step.uses === "./.github/actions/setup-linux-sandbox"),
        job,
      ).toBe(true);
    }
    const sandboxAction = readFileSync(
      new URL("../.github/actions/setup-linux-sandbox/action.yml", import.meta.url),
      "utf8",
    );
    expect(sandboxAction).toContain("bubblewrap");
    expect(sandboxAction).toContain("kernel.apparmor_restrict_unprivileged_userns=0");
  });

  test("installs mobile dependencies before the dead-export check", () => {
    const steps = jobs.lint.steps;
    const installIndex = steps.findIndex(
      (step) => step.run === "bun install --cwd apps/mobile --frozen-lockfile",
    );
    const knipIndex = steps.findIndex((step) => step.run === "bun run knip");
    expect(installIndex).toBeGreaterThanOrEqual(0);
    expect(knipIndex).toBeGreaterThan(installIndex);
  });

  test("pins the Rust toolchain and uses a portable, pruning Cargo cache", () => {
    const setupRustAction = readFileSync(
      new URL("../.github/actions/setup-rust-cache/action.yml", import.meta.url),
      "utf8",
    );
    const toolchain = readFileSync(new URL("../rust-toolchain.toml", import.meta.url), "utf8");
    expect(toolchain).toMatch(/channel = "\d+\.\d+\.\d+"/);
    expect(toolchain).toContain('"clippy"');
    expect(toolchain).toContain('"rustfmt"');
    // Third-party actions stay pinned to immutable commit SHAs.
    expect(setupRustAction).toMatch(/uses: Swatinem\/rust-cache@[0-9a-f]{40}\b/);
    const expectedSaveExpr =
      "inputs.save-cache == 'true' && (github.event_name == 'schedule' || github.event_name == 'workflow_dispatch') && github.ref == 'refs/heads/main'";
    expect(setupRustAction).toContain(`save-if: \${{ ${expectedSaveExpr} }}`);
    expect(setupRustAction).toContain(`cache-on-failure: \${{ ${expectedSaveExpr} }}`);
    expect(setupRustAction).toContain("rustup toolchain install");
    expect(setupRustAction).not.toContain("crates/cowork-win-sandbox");
    // macOS runners ship bash 3.2, which has no globstar.
    expect(setupRustAction).not.toContain("globstar");
  });

  test("references only existing test files across CI and release workflows", () => {
    const repoRoot = path.resolve(import.meta.dir, "..");
    const workflowFiles = [
      ".github/workflows/ci.yml",
      ".github/workflows/ci-macos.yml",
      ".github/workflows/cowork-server-release.yml",
      ".github/workflows/desktop-rune-release.yml",
    ];
    for (const relWorkflow of workflowFiles) {
      const content = readFileSync(path.join(repoRoot, relWorkflow), "utf8");
      const matches = content.matchAll(
        /\b((?:test|apps\/desktop\/test)\/[A-Za-z0-9._/-]+\.test\.tsx?)\b/g,
      );
      for (const match of matches) {
        const testRel = match[1]!;
        expect(
          existsSync(path.join(repoRoot, testRel)),
          `${relWorkflow} references missing test file ${testRel}`,
        ).toBe(true);
      }
    }
  });
});
