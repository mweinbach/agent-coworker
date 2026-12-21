import { describe, expect, test } from "bun:test";
import fs from "node:fs/promises";
import path from "node:path";

import {
  buildBatchTestInvocation,
  buildTestInvocation,
  formatFailureSummary,
  parseJUnitFailures,
  parseJUnitFailuresByFile,
  partitionProjectTestFiles,
  prepareFullSuiteRustEnv,
  prepareRustBinariesEnv,
  requiredRustBinariesForArgs,
  resolveTestWorkerCount,
} from "../scripts/run_tests";
import { scratchRoots } from "../src/platform/scratchRoots";

const repoRoot = path.join(path.parse(import.meta.dir).root, "workspace", "agent-coworker");
const bunPath = path.join(path.parse(import.meta.dir).root, "runtime", "bun");

describe("project test runner", () => {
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
    });
  });

  test.each(["win32", "linux", "darwin"] as const)(
    "preloads the mobile harness on %s",
    (platform) => {
      for (const file of [
        "test/mobile.app-button.test.tsx",
        "test/fixtures/mobile-platform-contract.tsx",
      ]) {
        const invocation = buildTestInvocation({ platform, repoRoot, bunPath, args: [file] });
        expect(invocation.command.slice(2, 4)).toEqual([
          "--preload",
          path.join(repoRoot, "test", "bun-test-ui-setup.ts"),
        ]);
      }
    },
  );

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

  test.each(["win32", "linux", "darwin"] as const)(
    "serializes each full-suite file and writes its junit report on %s",
    (platform) => {
      const junitOutfile = path.join(repoRoot, "report.junit.xml");
      const invocation = buildTestInvocation({
        platform,
        repoRoot,
        bunPath,
        args: [path.join(repoRoot, "test", "example.test.ts")],
        junitOutfile,
      });

      expect(invocation.command).toContain("--max-concurrency=1");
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
        file: "test/foo.test.ts",
        exitCode: 1,
        failures: [
          { name: "fails one", classname: "outer" },
          { name: "fails two", classname: "outer > inner" },
        ],
      },
      { file: "test/bar.test.ts", exitCode: 134, failures: [] },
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
      },
    );
    expect(buildCalls).toEqual([
      {
        names: ["cowork-server", "cowork", "cowork-protocol-manifest"],
        unifyPackages: [
          "cowork-server",
          "cowork-cli",
          "cowork-protocol",
          "cowork-desktop",
          "cowork-release",
        ],
      },
    ]);
    expect(builtEnv).toEqual({
      COWORK_TEST_SERVER_BINARY: "/built/cowork-server",
      COWORK_TEST_CLI_BINARY: "/built/cowork",
      COWORK_PROTOCOL_MANIFEST_BINARY: "/built/cowork-protocol-manifest",
    });

    // When all three env vars already point to existing binaries, skip Cargo completely.
    let cargoChecked = false;
    const prebuiltEnv = prepareFullSuiteRustEnv(
      repoRoot,
      {
        COWORK_TEST_SERVER_BINARY: "/existing/cowork-server",
        COWORK_TEST_CLI_BINARY: "/existing/cowork",
        COWORK_PROTOCOL_MANIFEST_BINARY: "/existing/cowork-protocol-manifest",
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
      },
    );
    expect(cargoChecked).toBe(false);
    expect(prebuiltEnv).toEqual({
      COWORK_TEST_SERVER_BINARY: "/existing/cowork-server",
      COWORK_TEST_CLI_BINARY: "/existing/cowork",
      COWORK_PROTOCOL_MANIFEST_BINARY: "/existing/cowork-protocol-manifest",
    });

    // Rebuilds only missing or stale paths, and skips gracefully when cargo is unavailable.
    const partialBuildCalls: string[][] = [];
    const partialEnv = prepareFullSuiteRustEnv(
      repoRoot,
      {
        COWORK_TEST_SERVER_BINARY: "/existing/cowork-server",
        COWORK_TEST_CLI_BINARY: "/stale/cowork",
      },
      {
        existsSyncImpl: (target) => target === "/existing/cowork-server",
        cargoAvailableImpl: () => true,
        buildBinariesImpl: (_root, names) => {
          partialBuildCalls.push([...names]);
          return {
            cowork: "/built/cowork",
            "cowork-protocol-manifest": "/built/cowork-protocol-manifest",
          };
        },
      },
    );
    expect(partialBuildCalls).toEqual([["cowork", "cowork-protocol-manifest"]]);
    expect(partialEnv).toEqual({
      COWORK_TEST_SERVER_BINARY: "/existing/cowork-server",
      COWORK_TEST_CLI_BINARY: "/built/cowork",
      COWORK_PROTOCOL_MANIFEST_BINARY: "/built/cowork-protocol-manifest",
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

  test("detects and prebuilds only needed Rust binaries for targeted test invocations", () => {
    expect(requiredRustBinariesForArgs(["test/paths.test.ts", "--timeout", "1000"])).toEqual([]);
    expect(
      requiredRustBinariesForArgs(["test/rust-server.http-and-rpc.integration.test.ts"]),
    ).toEqual(["cowork-server"]);
    expect(requiredRustBinariesForArgs(["test/cli-entrypoint.test.ts"])).toEqual([
      "cowork-server",
      "cowork",
    ]);
    expect(requiredRustBinariesForArgs(["test/docs.check.test.ts"])).toEqual([
      "cowork-protocol-manifest",
    ]);
    expect(requiredRustBinariesForArgs(["test/shared/agent-spawn-context.test.ts"])).toEqual([
      "cowork-server",
    ]);
    expect(requiredRustBinariesForArgs(["test\\shared"])).toEqual(["cowork-server"]);

    const calls: string[][] = [];
    const env = prepareRustBinariesEnv(
      repoRoot,
      ["cowork-protocol-manifest"],
      {},
      {
        existsSyncImpl: () => false,
        cargoAvailableImpl: () => true,
        buildBinariesImpl: (_root, names) => {
          calls.push([...names]);
          return { "cowork-protocol-manifest": "/built/cowork-protocol-manifest" };
        },
      },
    );
    expect(calls).toEqual([["cowork-protocol-manifest"]]);
    expect(env).toEqual({ COWORK_PROTOCOL_MANIFEST_BINARY: "/built/cowork-protocol-manifest" });
  });

  test("resolves worker count safely with bounded parallel default", () => {
    expect(resolveTestWorkerCount({}, 1)).toBe(2);
    expect(resolveTestWorkerCount({}, 4)).toBe(4);
    expect(resolveTestWorkerCount({}, 16)).toBe(8);
    expect(resolveTestWorkerCount({ COWORK_TEST_WORKERS: "" }, 6)).toBe(6);
    expect(resolveTestWorkerCount({ COWORK_TEST_WORKERS: "0" }, 6)).toBe(1);
    expect(resolveTestWorkerCount({ COWORK_TEST_WORKERS: "-3" }, 6)).toBe(1);
    expect(resolveTestWorkerCount({ COWORK_TEST_WORKERS: "not-a-number" }, 6)).toBe(1);
    expect(resolveTestWorkerCount({ COWORK_TEST_WORKERS: "1" }, 6)).toBe(1);
    expect(resolveTestWorkerCount({ COWORK_TEST_WORKERS: "4" }, 6)).toBe(4);
  });

  test("partitions standard, mobile, and serial test files with slow files dispatched first", () => {
    const files = [
      path.join(repoRoot, "test", "a.test.ts"),
      path.join(repoRoot, "test", "mobile.a.test.ts"),
      path.join(repoRoot, "test", "mobile.native-transport-lifecycle.test.ts"),
      path.join(repoRoot, "test", "mobile.runtime-performance.test.ts"),
      path.join(repoRoot, "test", "run_raw_agent_loops.test.ts"),
    ];
    expect(partitionProjectTestFiles(files)).toEqual({
      batches: [
        {
          label: "standard",
          preloadUi: false,
          files: [
            path.join(repoRoot, "test", "run_raw_agent_loops.test.ts"),
            path.join(repoRoot, "test", "a.test.ts"),
          ],
        },
        {
          label: "mobile",
          preloadUi: true,
          files: [
            path.join(repoRoot, "test", "mobile.native-transport-lifecycle.test.ts"),
            path.join(repoRoot, "test", "mobile.a.test.ts"),
          ],
        },
      ],
      serial: [path.join(repoRoot, "test", "mobile.runtime-performance.test.ts")],
    });
  });

  test("builds --parallel batch invocations with absolute preloads and platform-appropriate file paths", () => {
    const junitOutfile = path.join(repoRoot, "batch.junit.xml");
    const files = [
      path.join(repoRoot, "test", "mobile.a.test.ts"),
      path.join(repoRoot, "test", "mobile.b.test.ts"),
    ];
    expect(
      buildBatchTestInvocation({
        platform: "linux",
        repoRoot,
        bunPath,
        files,
        preloadUi: true,
        workers: 8,
        junitOutfile,
      }),
    ).toEqual({
      command: [
        bunPath,
        "test",
        "--parallel=2",
        "--max-concurrency=1",
        "--reporter=junit",
        `--reporter-outfile=${junitOutfile}`,
        "--preload",
        path.join(repoRoot, "test", "bun-test-ui-setup.ts"),
        path.join("test", "mobile.a.test.ts"),
        path.join("test", "mobile.b.test.ts"),
      ],
      cwd: repoRoot,
    });

    expect(
      buildBatchTestInvocation({
        platform: "darwin",
        repoRoot,
        bunPath,
        files,
        preloadUi: true,
        workers: 4,
        junitOutfile,
      }),
    ).toEqual({
      command: [
        bunPath,
        "test",
        "--parallel=2",
        "--max-concurrency=1",
        "--reporter=junit",
        `--reporter-outfile=${junitOutfile}`,
        "--preload",
        path.join(repoRoot, "test", "bun-test-bootstrap.ts"),
        "--preload",
        path.join(repoRoot, "test", "bun-test-ui-setup.ts"),
        files[0],
        files[1],
      ],
      cwd: repoRoot,
    });
  });

  test("groups failing JUnit testcases by repo-relative file path with fallback", () => {
    const absFile = path.join(repoRoot, "test", "crash.test.ts");
    const report = `<testsuites>
      <testcase name="first" classname="suite" file="test/a.test.ts"><failure /></testcase>
      <testcase name="second" classname="" file="test/a.test.ts"><error /></testcase>
      <testcase name="passes" classname="suite" file="test/a.test.ts" />
      <testcase name="(worker crashed)" classname="" file="${absFile}"><failure /></testcase>
      <testcase name="orphan" classname="x"><failure /></testcase>
    </testsuites>`;
    expect(parseJUnitFailuresByFile(report, repoRoot, "batch-fallback")).toEqual(
      new Map([
        ["test/a.test.ts", [{ name: "first", classname: "suite" }, { name: "second" }]],
        [path.join("test", "crash.test.ts"), [{ name: "(worker crashed)" }]],
        ["batch-fallback", [{ name: "orphan", classname: "x" }]],
      ]),
    );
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
