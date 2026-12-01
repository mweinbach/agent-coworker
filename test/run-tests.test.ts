import { describe, expect, test } from "bun:test";
import fs from "node:fs/promises";
import path from "node:path";

import {
  buildTestInvocation,
  FULL_RUN_TEST_BATCH_SIZE,
  formatFailureSummary,
  parseJUnitFailures,
  partitionTestFiles,
  prepareFullSuiteRustEnv,
  resolveTestWorkerCount,
} from "../scripts/run_tests";
import { scratchRoots } from "../src/platform/scratchRoots";

const repoRoot = path.join(path.parse(import.meta.dir).root, "workspace", "agent-coworker");
const bunPath = path.join(path.parse(import.meta.dir).root, "runtime", "bun");

describe("project test runner", () => {
  test.each(["win32", "linux", "darwin"] as const)(
    "only skips UI setup for isolated backend files on %s",
    (platform) => {
      const invoke = (args: string[], fullRunFile = true) =>
        buildTestInvocation({ platform, repoRoot, bunPath, args, fullRunFile });

      expect(invoke(["test/agent.test.ts"]).env.COWORK_TEST_UI_BOOTSTRAP).toBe("0");
      expect(
        invoke([path.join(repoRoot, "test", "providers", "openai.test.ts")]).env
          .COWORK_TEST_UI_BOOTSTRAP,
      ).toBe("0");
      for (const args of [
        ["test/mobile.session-bootstrap.test.ts"],
        ["test/example.test.tsx"],
        ["test/example.test.js"],
        ["test/mobile/nested.test.ts"],
        ["test/agent.test.ts", "test/types.test.ts"],
        ["test/agent.test.ts", "--timeout", "1000"],
        ["test/agent"],
        ["../other/test/agent.test.ts"],
        [],
      ]) {
        expect(invoke(args).env.COWORK_TEST_UI_BOOTSTRAP).toBe("1");
      }
      expect(invoke(["test/agent.test.ts"], false).env.COWORK_TEST_UI_BOOTSTRAP).toBe("1");
    },
  );

  test.each(["win32", "linux"] as const)("preserves direct Bun test behavior on %s", (platform) => {
    expect(
      buildTestInvocation({
        platform,
        repoRoot,
        bunPath,
        args: ["test/example.test.ts", "--timeout", "1000"],
      }),
    ).toEqual({
      command: [bunPath, "test", "test/example.test.ts", "--timeout", "1000"],
      cwd: repoRoot,
      env: { COWORK_TEST_UI_BOOTSTRAP: "1" },
    });
  });

  test("runs macOS tests with the project bootstrap", () => {
    expect(
      buildTestInvocation({
        platform: "darwin",
        repoRoot,
        bunPath,
        args: ["test/example.test.ts", "--timeout", "1000"],
      }),
    ).toEqual({
      command: [
        bunPath,
        "test",
        "--isolate",
        "--preload",
        path.join(repoRoot, "test", "bun-test-bootstrap.ts"),
        path.join(repoRoot, "test", "example.test.ts"),
        "--timeout",
        "1000",
      ],
      cwd: repoRoot,
      env: { COWORK_TEST_UI_BOOTSTRAP: "1" },
    });
  });

  test("uses explicit project test roots for a complete macOS run", () => {
    const invocation = buildTestInvocation({
      platform: "darwin",
      repoRoot,
      bunPath,
      args: [],
    });

    expect(invocation.command.slice(-1)).toEqual([path.join(repoRoot, "test")]);
  });

  test("runs each full-suite test file in a fresh Bun canary process on every platform", () => {
    const testFiles = Array.from({ length: 3 }, (_, index) => `test/case-${index}.test.ts`);

    expect(
      partitionTestFiles(testFiles, FULL_RUN_TEST_BATCH_SIZE).map((batch) => batch.length),
    ).toEqual([1, 1, 1]);
  });

  test.each(["win32", "linux", "darwin"] as const)(
    "serializes tests within each isolated full-suite file on %s",
    (platform) => {
      const invocation = buildTestInvocation({
        platform,
        repoRoot,
        bunPath,
        args: [path.join(repoRoot, "test", "example.test.ts")],
        fullRunFile: true,
      });

      expect(invocation.command).toContain("--max-concurrency=1");
    },
  );

  test.each(["win32", "linux", "darwin"] as const)(
    "writes a junit report for each full-suite file on %s",
    (platform) => {
      const junitOutfile = path.join(repoRoot, "report.junit.xml");
      const invocation = buildTestInvocation({
        platform,
        repoRoot,
        bunPath,
        args: [path.join(repoRoot, "test", "example.test.ts")],
        fullRunFile: true,
        junitOutfile,
      });

      expect(invocation.command).toContain("--reporter=junit");
      expect(invocation.command).toContain(`--reporter-outfile=${junitOutfile}`);
    },
  );

  test("collects failing tests from a Bun junit report", () => {
    const report = `<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="bun test" tests="4" failures="2" skipped="1">
  <testsuite name="sample.test.ts" file="sample.test.ts">
    <testsuite name="outer" file="sample.test.ts" line="3">
      <testcase name="passes" classname="outer" file="sample.test.ts" line="4" assertions="1" />
      <testcase name="fails one" classname="outer" file="sample.test.ts" line="5" assertions="1">
        <failure type="AssertionError" />
      </testcase>
      <testsuite name="inner" file="sample.test.ts" line="6">
        <testcase name="fails two" classname="inner &amp;gt; outer" file="sample.test.ts" line="7">
          <failure type="AssertionError" />
        </testcase>
        <testcase name="skipped" classname="inner &amp;gt; outer" file="sample.test.ts" line="8">
          <skipped />
        </testcase>
      </testsuite>
    </testsuite>
  </testsuite>
</testsuites>`;

    expect(parseJUnitFailures(report)).toEqual([
      { name: "fails one", classname: "outer" },
      { name: "fails two", classname: "inner > outer" },
    ]);
  });

  test("returns no failures for a passing junit report", () => {
    const report = `<testsuites><testsuite name="ok.test.ts">
      <testcase name="passes" classname="suite" />
    </testsuite></testsuites>`;

    expect(parseJUnitFailures(report)).toEqual([]);
  });

  test("summarizes every failing file and test at the bottom of a full run", () => {
    const summary = formatFailureSummary([
      {
        files: ["test/foo.test.ts"],
        exitCode: 1,
        failures: [
          { name: "fails one", classname: "outer" },
          { name: "fails two", classname: "outer > inner" },
        ],
      },
      { files: ["test/bar.test.ts"], exitCode: 134, failures: [] },
    ]);

    expect(summary).toBe(
      [
        "2 test files failed (2 failing tests):",
        "",
        "✗ test/foo.test.ts",
        "    outer > fails one",
        "    outer > inner > fails two",
        "✗ test/bar.test.ts",
        "    (exited with code 134 before reporting test results)",
      ].join("\n"),
    );
  });

  test("prebuilds all missing Rust test binaries in unified invocations and reuses existing env paths", () => {
    const buildCalls: Array<{ names: string[]; unifyPackages?: readonly string[] }> = [];
    const bridgeCalls: Array<{ unifyPackages?: readonly string[] }> = [];
    const builtEnv = prepareFullSuiteRustEnv(
      repoRoot,
      {},
      {
        existsSyncImpl: () => false,
        cargoAvailableImpl: () => true,
        buildBinariesImpl: (_root, names, _env, options) => {
          buildCalls.push({ names: [...names], unifyPackages: options?.unifyPackages });
          return {
            "cowork-server": "/built/cowork-server",
            cowork: "/built/cowork",
            "cowork-protocol-manifest": "/built/cowork-protocol-manifest",
          };
        },
        buildBridgeContinuityImpl: (_root, _env, options) => {
          bridgeCalls.push({ unifyPackages: options?.unifyPackages });
          return "/built/bridge_profile_continuity";
        },
      },
    );
    expect(buildCalls).toEqual([
      {
        names: ["cowork-server", "cowork", "cowork-protocol-manifest"],
        unifyPackages: ["cowork-server", "cowork-cli", "cowork-protocol", "cowork-desktop"],
      },
    ]);
    expect(bridgeCalls).toEqual([
      { unifyPackages: ["cowork-server", "cowork-cli", "cowork-protocol", "cowork-desktop"] },
    ]);
    expect(builtEnv).toEqual({
      COWORK_TEST_SERVER_BINARY: "/built/cowork-server",
      COWORK_TEST_CLI_BINARY: "/built/cowork",
      COWORK_PROTOCOL_MANIFEST_BINARY: "/built/cowork-protocol-manifest",
      COWORK_TEST_BRIDGE_CONTINUITY_BINARY: "/built/bridge_profile_continuity",
    });

    // When all four env vars already point to existing binaries, skip Cargo completely.
    let cargoChecked = false;
    const prebuiltEnv = prepareFullSuiteRustEnv(
      repoRoot,
      {
        COWORK_TEST_SERVER_BINARY: "/existing/cowork-server",
        COWORK_TEST_CLI_BINARY: "/existing/cowork",
        COWORK_PROTOCOL_MANIFEST_BINARY: "/existing/cowork-protocol-manifest",
        COWORK_TEST_BRIDGE_CONTINUITY_BINARY: "/existing/bridge_profile_continuity",
      },
      {
        existsSyncImpl: () => true,
        cargoAvailableImpl: () => {
          cargoChecked = true;
          return true;
        },
        buildBinariesImpl: () => {
          throw new Error("should not rebuild when all binaries exist");
        },
        buildBridgeContinuityImpl: () => {
          throw new Error("should not rebuild bridge test when binary exists");
        },
      },
    );
    expect(cargoChecked).toBe(false);
    expect(prebuiltEnv).toEqual({
      COWORK_TEST_SERVER_BINARY: "/existing/cowork-server",
      COWORK_TEST_CLI_BINARY: "/existing/cowork",
      COWORK_PROTOCOL_MANIFEST_BINARY: "/existing/cowork-protocol-manifest",
      COWORK_TEST_BRIDGE_CONTINUITY_BINARY: "/existing/bridge_profile_continuity",
    });

    // Rebuilds only missing or stale paths, and skips gracefully when cargo is unavailable.
    const partialBuildCalls: string[][] = [];
    const partialEnv = prepareFullSuiteRustEnv(
      repoRoot,
      {
        COWORK_TEST_SERVER_BINARY: "/existing/cowork-server",
        COWORK_TEST_CLI_BINARY: "/stale/cowork",
        COWORK_TEST_BRIDGE_CONTINUITY_BINARY: "/existing/bridge_profile_continuity",
      },
      {
        existsSyncImpl: (target) =>
          target === "/existing/cowork-server" || target === "/existing/bridge_profile_continuity",
        cargoAvailableImpl: () => true,
        buildBinariesImpl: (_root, names) => {
          partialBuildCalls.push([...names]);
          return {
            cowork: "/built/cowork",
            "cowork-protocol-manifest": "/built/cowork-protocol-manifest",
          };
        },
        buildBridgeContinuityImpl: () => {
          throw new Error("should not rebuild existing bridge binary");
        },
      },
    );
    expect(partialBuildCalls).toEqual([["cowork", "cowork-protocol-manifest"]]);
    expect(partialEnv).toEqual({
      COWORK_TEST_SERVER_BINARY: "/existing/cowork-server",
      COWORK_TEST_CLI_BINARY: "/built/cowork",
      COWORK_PROTOCOL_MANIFEST_BINARY: "/built/cowork-protocol-manifest",
      COWORK_TEST_BRIDGE_CONTINUITY_BINARY: "/existing/bridge_profile_continuity",
    });

    expect(
      prepareFullSuiteRustEnv(
        repoRoot,
        {},
        {
          existsSyncImpl: () => false,
          cargoAvailableImpl: () => false,
        },
      ),
    ).toEqual({});
  });

  test("resolves worker count safely with serial default", () => {
    expect(resolveTestWorkerCount({})).toBe(1);
    expect(resolveTestWorkerCount({ COWORK_TEST_WORKERS: "" })).toBe(1);
    expect(resolveTestWorkerCount({ COWORK_TEST_WORKERS: "0" })).toBe(1);
    expect(resolveTestWorkerCount({ COWORK_TEST_WORKERS: "-3" })).toBe(1);
    expect(resolveTestWorkerCount({ COWORK_TEST_WORKERS: "not-a-number" })).toBe(1);
    expect(resolveTestWorkerCount({ COWORK_TEST_WORKERS: "4" })).toBe(4);
  });

  test("rustServerHarness reuses COWORK_TEST_SERVER_BINARY and COWORK_TEST_CLI_BINARY without invoking cargo", async () => {
    const tempDir = await fs.mkdtemp(path.join(scratchRoots()[0], "cowork-harness-env-"));
    try {
      const fakeServer = path.join(tempDir, "cowork-server");
      const fakeCli = path.join(tempDir, "cowork");
      await fs.writeFile(fakeServer, "fake-server");
      await fs.writeFile(fakeCli, "fake-cli");

      const harnessUrl = new URL("./helpers/rustServerHarness.ts", import.meta.url).href;
      const proc = Bun.spawn(
        [
          process.execPath,
          "-e",
          `const mod = await import(${JSON.stringify(harnessUrl)}); console.log(JSON.stringify({ server: mod.resolveRustBinaryPath("cowork-server"), cli: mod.resolveRustBinaryPath("cowork") }));`,
        ],
        {
          cwd: path.resolve(import.meta.dir, ".."),
          env: {
            ...process.env,
            PATH: "",
            COWORK_TEST_SERVER_BINARY: fakeServer,
            COWORK_TEST_CLI_BINARY: fakeCli,
          },
          stdout: "pipe",
          stderr: "pipe",
        },
      );
      const [exitCode, stdout, stderr] = await Promise.all([
        proc.exited,
        new Response(proc.stdout).text(),
        new Response(proc.stderr).text(),
      ]);
      expect(exitCode, stderr).toBe(0);
      expect(JSON.parse(stdout.trim())).toEqual({
        server: fakeServer,
        cli: fakeCli,
      });
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });
});
