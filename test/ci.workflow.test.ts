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

  test("runs Windows path and server smoke coverage", () => {
    const windowsSmokeJob =
      workflow.match(/windows-smoke:[\s\S]*?\n {2}remote-mcp-smoke:/)?.[0] ?? "";

    expect(workflow).toContain("windows-smoke:");
    expect(workflow).toContain("runner: windows-latest");
    expect(workflow).toContain("runner: windows-11-arm");
    expect(workflow).toContain("runs-on: ${{ matrix.runner }}");
    expect(windowsSmokeJob).toMatch(
      /- name: Setup dependencies[\s\S]*?uses: \.\/\.github\/actions\/setup-bun[\s\S]*?with:[\s\S]*?cache-scope: windows-smoke-\$\{\{ matrix\.arch \}\}[\s\S]*?save-cache: "false"/,
    );
    expect(workflow).toContain("- name: Windows MXC sandbox enforcement");
    expect(windowsSmokeJob).toContain('MXC_TELEMETRY_COMPONENT_PATH: ""');
    expect(windowsSmokeJob).toContain(
      "cargo test -p cowork-sandbox -p cowork-env -p cowork-js-vm -p cowork-storage -p cowork-desktop --test windows_mxc_live -- --nocapture",
    );
    expect(windowsSmokeJob).toContain(
      "cargo test --workspace --test bash_approval_parity_tests windows_bash_uses_host_sandbox -- --exact",
    );
    expect(windowsSmokeJob).toContain("cargo build --workspace --bin cowork-server --bin cowork");
    expect(workflow).not.toContain("cowork-win-sandbox");
    expect(workflow).not.toContain("COWORK_WIN_SANDBOX_HELPER");
    expect(workflow).not.toContain("test/platform/sandbox");
    expect(workflow).toContain("test/build-desktop-resources.test.ts");
    expect(workflow).toContain("- name: Windows path and server smoke tests");
    expect(workflow).toContain("test/rust-server.http-and-rpc.integration.test.ts");
    expect(workflow).toContain("test/rust-server.mobile-h3.integration.test.ts");
    expect(workflow).toContain("test/rust-server.jsonrpc-turns-and-tools.integration.test.ts");
    expect(workflow).toContain("test/rust-server.extensions-and-office.integration.test.ts");
    expect(windowsSmokeJob).toContain(
      "cargo test -p cowork-sandbox -p cowork-env -p cowork-js-vm -p cowork-storage -p cowork-desktop -- --test-threads=4 --skip windows_mxc_enforces_sandbox_or_fails_closed_when_psec_absent",
    );
  });

  test("runs native macOS sandbox and runtime coverage on Apple Silicon", () => {
    expect(macWorkflow).toContain("macos-smoke:");
    const macJobs = mac.jobs["macos-smoke"].steps.map((step) => step.run).join("\n");
    expect(macJobs).toContain("test/mobile.native-transport-lifecycle.test.ts");
    expect(macJobs).toContain("test/mobile.native-permissions.test.ts");
    expect(macJobs).toContain("test/rust-server.mobile-h3.integration.test.ts");
    expect(macJobs).toContain(
      "cargo test -p cowork-sandbox -p cowork-env -p cowork-js-vm -p cowork-storage -p cowork-desktop -- --test-threads=4",
    );
    expect(macJobs).toContain("cargo build --workspace --bin cowork-server --bin cowork");
    expect(macWorkflow).toContain("name: macOS ARM64 smoke");
    expect(macWorkflow).toContain("runs-on: xcode-27");
    expect(macWorkflow).toContain("- name: macOS runtime and resource smoke");
    expect(macWorkflow).toContain("test/cli-entrypoint.test.ts");
    expect(macWorkflow).toContain("test/build-desktop-resources.test.ts");
    expect(workflow).not.toContain("electron-quality:");
    expect(workflow).not.toContain("apps/desktop/");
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

  test("keeps remote MCP smoke opt-in via secrets-backed environment", () => {
    expect(workflow).toContain('RUN_REMOTE_MCP_TESTS: "1"');
    expect(workflow).toContain("OPENCODE_API_KEY: ${{ secrets.OPENCODE_API_KEY }}");
    expect(workflow).toContain("run: cargo test --workspace --test remote_grep_smoke");
    expect(
      jobs["remote-mcp-smoke"]?.steps.some((step) => step.uses === "./.github/actions/setup-bun"),
    ).toBe(false);
    // The job must exercise a live remote server, not re-run the offline unit suite.
    const remoteSmoke = readFileSync(
      new URL("../crates/cowork-mcp/tests/remote_grep_smoke.rs", import.meta.url),
      "utf8",
    );
    expect(remoteSmoke).toContain("RUN_REMOTE_MCP_TESTS");
    expect(remoteSmoke).toContain("https://mcp.grep.app");
  });

  test("starts every check workflow only on a four-hour schedule or by hand", () => {
    for (const name of ["ci.yml", "ci-macos.yml", "projections.yml"]) {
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

  test("runs native shell differential tests with unified workspace features", () => {
    expect(workflow).toContain(
      "run: cargo test --workspace --test native_shell_differential -- --nocapture",
    );
  });

  test("runs Rust fmt, clippy, and workspace tests in dedicated jobs", () => {
    const stepRuns = (job: string) => jobs[job]?.steps.map((step) => step.run ?? "") ?? [];
    expect(stepRuns("rust-lint")).toContain("cargo fmt --all -- --check");
    expect(stepRuns("rust-lint")).toContain(
      "cargo clippy --workspace --all-targets -- -D warnings",
    );
    // Clippy already type-checks every target.
    expect(workflow).not.toContain("cargo check --workspace --all-targets");
    expect(stepRuns("rust-test")).toContain("cargo test --workspace --no-fail-fast");
    expect(stepRuns("rust-test")).toContain(
      "cargo build --workspace --bin cowork-server && cargo test --workspace --test e2e_roundtrip -- --ignored",
    );
    // A Rust failure must not hide JavaScript lint or test results (and vice versa).
    for (const job of ["lint", "test"]) {
      expect(stepRuns(job).some((run) => run.startsWith("cargo "))).toBe(false);
    }
    expect(jobs["rust-lint"]?.steps.find((step) => step.run?.startsWith("cargo clippy"))?.if).toBe(
      "${{ !cancelled() }}",
    );
  });

  test("runs Linux Rust and black-box server suites under real bubblewrap enforcement", () => {
    for (const job of ["rust-test", "test", "linux-sandbox"]) {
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

  test("installs Linux desktop linking and software Vulkan deps before cowork-desktop tests", () => {
    expect(
      jobs["rust-test"]?.steps.some(
        (step) => step.uses === "./.github/actions/setup-linux-desktop",
      ),
      "rust-test",
    ).toBe(true);
    // `test` runs only TS tests and black-box server/CLI/manifest binaries, never cowork-desktop.
    expect(
      jobs.test?.steps.some((step) => step.uses === "./.github/actions/setup-linux-desktop"),
      "test",
    ).toBe(false);
    const desktopAction = readFileSync(
      new URL("../.github/actions/setup-linux-desktop/action.yml", import.meta.url),
      "utf8",
    );
    expect(desktopAction).toContain("libxkbcommon-dev");
    expect(desktopAction).toContain("mesa-vulkan-drivers");
    for (const relWorkflow of [
      ".github/workflows/cowork-server-release.yml",
      ".github/workflows/desktop-rune-release.yml",
    ]) {
      const release = Bun.YAML.parse(
        readFileSync(new URL(`../${relWorkflow}`, import.meta.url), "utf8"),
      ) as {
        jobs: Record<string, { steps: Array<{ uses?: string }> }>;
      };
      expect(
        release.jobs.validate?.steps.some(
          (step) => step.uses === "./.github/actions/setup-linux-desktop",
        ),
        relWorkflow,
      ).toBe(true);
    }
  });

  test("enforces Cargo dev debuginfo bounds and release validate parity", () => {
    const cargoToml = Bun.TOML.parse(
      readFileSync(new URL("../Cargo.toml", import.meta.url), "utf8"),
    ) as {
      profile?: {
        dev?: {
          debug?: string | boolean | number;
          "build-override"?: { debug?: string | boolean | number };
          package?: Record<string, { debug?: string | boolean | number }>;
        };
      };
    };
    expect(cargoToml.profile?.dev?.debug).toBe("line-tables-only");
    expect(cargoToml.profile?.dev?.["build-override"]?.debug).toBe(false);
    expect(cargoToml.profile?.dev?.package?.["*"]?.debug).toBe(false);

    // Release workflows only run on tags, so a drift from ci.yml stays hidden
    // until a release fails in `validate`.
    const ciWorkflow = Bun.YAML.parse(workflow) as {
      env: Record<string, string>;
      jobs: Record<
        string,
        {
          env?: Record<string, string>;
          steps: Array<{
            name?: string;
            uses?: string;
            run?: string;
            with?: Record<string, string>;
          }>;
        }
      >;
    };
    const expectedEnv = { ...ciWorkflow.env, ...ciWorkflow.jobs["rust-test"]?.env };
    expect(expectedEnv).toMatchObject({
      CARGO_PROFILE_DEV_DEBUG: "line-tables-only",
      CARGO_INCREMENTAL: "0",
      CARGO_NET_GIT_FETCH_WITH_CLI: "true",
    });
    expect(expectedEnv.CARGO_PROFILE_DEV_PACKAGE____DEBUG).toBeUndefined();
    expect(
      ciWorkflow.jobs["rust-test"]?.steps.some((step) => step.name === "Free runner disk space"),
    ).toBe(false);

    for (const relWorkflow of [
      ".github/workflows/cowork-server-release.yml",
      ".github/workflows/desktop-rune-release.yml",
    ]) {
      const release = Bun.YAML.parse(
        readFileSync(new URL(`../${relWorkflow}`, import.meta.url), "utf8"),
      ) as {
        env?: Record<string, string>;
        jobs: Record<
          string,
          {
            env?: Record<string, string>;
            steps: Array<{
              name?: string;
              uses?: string;
              run?: string;
              with?: Record<string, string>;
            }>;
          }
        >;
      };
      const validate = release.jobs.validate;
      expect(validate, relWorkflow).toBeDefined();
      const validateEnv = { ...release.env, ...validate?.env };
      expect(validateEnv, relWorkflow).toMatchObject(expectedEnv);
      expect(validateEnv.CARGO_PROFILE_DEV_PACKAGE____DEBUG, relWorkflow).toBeUndefined();
      const steps = validate?.steps ?? [];
      const indexOf = (predicate: (step: (typeof steps)[number]) => boolean) =>
        steps.findIndex(predicate);
      expect(
        steps.some((step) => step.name === "Free runner disk space"),
        relWorkflow,
      ).toBe(false);
      const sandbox = indexOf((step) => step.uses === "./.github/actions/setup-linux-sandbox");
      const cargoTest = indexOf((step) => step.run?.includes("cargo test") ?? false);
      const bunSetup = steps.find((step) => step.uses === "./.github/actions/setup-bun");
      const mobileInstall = indexOf(
        (step) => step.run === "bun install --cwd apps/mobile --frozen-lockfile",
      );
      const bunTest = indexOf((step) => step.run === "bun run test");
      expect(sandbox, relWorkflow).toBeGreaterThanOrEqual(0);
      expect(cargoTest, relWorkflow).toBeGreaterThan(sandbox);
      expect(bunSetup?.with?.["cache-scope"], relWorkflow).toBe("mobile");
      expect(mobileInstall, relWorkflow).toBeGreaterThanOrEqual(0);
      expect(bunTest, relWorkflow).toBeGreaterThan(mobileInstall);
      expect(bunTest, relWorkflow).toBeGreaterThan(sandbox);
      const rustCacheStep = steps.find(
        (step) => step.uses === "./.github/actions/setup-rust-cache",
      );
      expect(rustCacheStep?.with?.["cache-scope"], relWorkflow).toBe("linux-dev");
      expect(rustCacheStep?.with?.["save-cache"], relWorkflow).toBe("false");
    }
  });

  test("prevents linux-dev x64 cache poisoning so rust-test is the sole writer", () => {
    const rustCacheWith = (job: string) =>
      jobs[job]?.steps.find((step) => step.uses === "./.github/actions/setup-rust-cache")?.with;

    expect(rustCacheWith("rust-test")?.["cache-scope"]).toBe("linux-dev");
    expect(rustCacheWith("rust-test")?.["save-cache"]).not.toBe("false");

    // `lint` reads protocol manifest metadata straight from `cowork-protocol` sources without Cargo.
    expect(rustCacheWith("lint")).toBeUndefined();

    for (const readerJob of [
      "test",
      "shell-differential",
      "remote-mcp-smoke",
      "linux-media-playback",
    ]) {
      const inputs = rustCacheWith(readerJob);
      expect(inputs?.["cache-scope"], readerJob).toBe("linux-dev");
      expect(inputs?.["save-cache"], readerJob).toBe("false");
    }

    const linuxSandboxInputs = rustCacheWith("linux-sandbox");
    expect(linuxSandboxInputs?.["cache-scope"]).toBe("linux-dev");
    expect(linuxSandboxInputs?.["save-cache"]).toBe("true");
    expect(workflow).toContain("name: Linux native sandbox (arm64)");
    expect(workflow).toContain("runs-on: ubuntu-24.04-arm");
    // The media bundle is built on the Ubuntu of a release, and restores no Rust cache.
    expect(rustCacheWith("linux-media")).toBeUndefined();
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
