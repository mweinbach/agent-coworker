import { existsSync, readFileSync, rmSync } from "node:fs";
import path from "node:path";

import { hostPlatform } from "../src/platform/host";
import { scratchRoots } from "../src/platform/scratchRoots";
import {
  buildWorkspaceDevBinaries,
  buildWorkspaceTestBinary,
  cargoAvailable,
} from "./workspaceRustBinary";

export type TestInvocation = {
  command: string[];
  cwd: string;
  env: { COWORK_TEST_UI_BOOTSTRAP: "0" | "1" };
};

export type TestFailure = {
  name: string;
  classname?: string;
};

export type FailedTestFile = {
  files: string[];
  exitCode: number;
  failures: TestFailure[];
};

export type FullSuiteRustBinary = "cowork-server" | "cowork" | "cowork-protocol-manifest";

export const FULL_RUN_TEST_BATCH_SIZE = 1;

const FULL_SUITE_RUST_BINARY_ENV: ReadonlyArray<readonly [FullSuiteRustBinary, string]> = [
  ["cowork-server", "COWORK_TEST_SERVER_BINARY"],
  ["cowork", "COWORK_TEST_CLI_BINARY"],
  ["cowork-protocol-manifest", "COWORK_PROTOCOL_MANIFEST_BINARY"],
];

const BRIDGE_CONTINUITY_ENV = "COWORK_TEST_BRIDGE_CONTINUITY_BINARY";
// Passing all root packages keeps Cargo's feature unification identical to
// `cargo test --workspace`, so CI jobs reading `rust-test`'s `linux-dev` cache
// avoid recompiling Rune, Tokio, Reqwest, Rustls, and workspace crates.
const FULL_WORKSPACE_UNIFY_PACKAGES = [
  "cowork-server",
  "cowork-cli",
  "cowork-protocol",
  "cowork-desktop",
] as const;

// Files that assert strict wall-clock frame budgets; when opt-in worker
// parallelism is enabled, run these serially to avoid contention.
const SERIAL_ONLY_TEST_REL_PATHS = new Set(["test/mobile.runtime-performance.test.ts"]);

export function partitionTestFiles(testFiles: string[], batchSize: number): string[][] {
  const batches: string[][] = [];
  for (let index = 0; index < testFiles.length; index += batchSize) {
    batches.push(testFiles.slice(index, index + batchSize));
  }
  return batches;
}

export function resolveTestWorkerCount(env: NodeJS.ProcessEnv = process.env): number {
  const raw = env.COWORK_TEST_WORKERS?.trim();
  if (!raw) {
    return 1;
  }
  const parsed = Number.parseInt(raw, 10);
  if (!Number.isFinite(parsed) || parsed < 1) {
    return 1;
  }
  return parsed;
}

export function prepareFullSuiteRustEnv(
  repoRoot: string,
  env: NodeJS.ProcessEnv = process.env,
  deps: {
    existsSyncImpl?: (target: string) => boolean;
    cargoAvailableImpl?: (root: string, env: NodeJS.ProcessEnv) => boolean;
    buildBinariesImpl?: (
      root: string,
      names: readonly FullSuiteRustBinary[],
      env: NodeJS.ProcessEnv,
      options?: { unifyPackages?: readonly string[] },
    ) => Partial<Record<FullSuiteRustBinary, string>>;
    buildBridgeContinuityImpl?: (
      root: string,
      env: NodeJS.ProcessEnv,
      options?: { unifyPackages?: readonly string[] },
    ) => string;
  } = {},
): Record<string, string> {
  const exists = deps.existsSyncImpl ?? existsSync;
  const resolved: Record<string, string> = {};
  const missing: FullSuiteRustBinary[] = [];

  const resolveExisting = (value: string | undefined): string | undefined => {
    const trimmed = value?.trim();
    if (!trimmed) return undefined;
    const candidate = path.isAbsolute(trimmed) ? trimmed : path.resolve(repoRoot, trimmed);
    return exists(candidate) ? candidate : undefined;
  };

  for (const [binName, envVar] of FULL_SUITE_RUST_BINARY_ENV) {
    const existing = resolveExisting(env[envVar]);
    if (existing) {
      resolved[envVar] = existing;
    } else {
      missing.push(binName);
    }
  }

  const existingBridge = resolveExisting(env[BRIDGE_CONTINUITY_ENV]);
  const needsBridge = !existingBridge;
  if (existingBridge) {
    resolved[BRIDGE_CONTINUITY_ENV] = existingBridge;
  }

  if (missing.length === 0 && !needsBridge) {
    return resolved;
  }

  const hasCargo = (deps.cargoAvailableImpl ?? cargoAvailable)(repoRoot, env);
  if (!hasCargo) {
    return resolved;
  }

  const unifyOptions = { unifyPackages: FULL_WORKSPACE_UNIFY_PACKAGES };
  if (missing.length > 0) {
    const built = (deps.buildBinariesImpl ?? buildWorkspaceDevBinaries)(
      repoRoot,
      missing,
      env,
      unifyOptions,
    );
    for (const [binName, envVar] of FULL_SUITE_RUST_BINARY_ENV) {
      const builtPath = built[binName];
      if (builtPath) {
        resolved[envVar] = builtPath;
      }
    }
  }

  if (needsBridge) {
    const buildBridge =
      deps.buildBridgeContinuityImpl ??
      ((root, buildEnv, options) =>
        buildWorkspaceTestBinary(
          root,
          "cowork-desktop",
          "bridge_profile_continuity",
          buildEnv,
          options,
        ));
    const builtBridge = buildBridge(repoRoot, env, unifyOptions);
    if (builtBridge) {
      resolved[BRIDGE_CONTINUITY_ENV] = builtBridge;
    }
  }

  return resolved;
}

export function buildTestInvocation(options: {
  platform: NodeJS.Platform;
  repoRoot: string;
  bunPath: string;
  args: string[];
  fullRunFile?: boolean;
  junitOutfile?: string;
}): TestInvocation {
  const { platform, repoRoot, bunPath, args, fullRunFile = false, junitOutfile } = options;
  // Only the full runner knows it is launching one discovered test file. Keep
  // ad hoc paths, filters, and grouped invocations on the complete bootstrap.
  // Root UI tests use mobile/desktop in their name (or a .tsx extension).
  const rootTestFile =
    fullRunFile && args.length === 1
      ? path.relative(repoRoot, path.resolve(repoRoot, args[0]!)).replaceAll("\\", "/")
      : "";
  const backendOnly =
    rootTestFile.startsWith("test/") &&
    rootTestFile.endsWith(".test.ts") &&
    !/mobile|desktop/i.test(rootTestFile);
  const env: TestInvocation["env"] = {
    COWORK_TEST_UI_BOOTSTRAP: backendOnly ? "0" : "1",
  };
  const concurrencyArgs = fullRunFile ? ["--max-concurrency=1"] : [];
  const reporterArgs = junitOutfile
    ? ["--reporter=junit", `--reporter-outfile=${junitOutfile}`]
    : [];
  if (platform !== "darwin") {
    return {
      command: [bunPath, "test", ...concurrencyArgs, ...reporterArgs, ...args],
      cwd: repoRoot,
      env,
    };
  }

  const testArgs =
    args.length > 0
      ? args.map((arg) =>
          arg.startsWith("test/") || arg.startsWith("apps/") ? path.join(repoRoot, arg) : arg,
        )
      : [path.join(repoRoot, "test")];

  return {
    command: [
      bunPath,
      "test",
      ...concurrencyArgs,
      ...reporterArgs,
      "--isolate",
      "--preload",
      path.join(repoRoot, "test", "bun-test-bootstrap.ts"),
      ...testArgs,
    ],
    cwd: repoRoot,
    env,
  };
}

function decodeXmlEntities(value: string): string {
  // Unescape &amp; first: Bun's junit reporter double-escapes nested describe
  // names (classname="inner &amp;gt; outer"), so this order yields the
  // intended text for both single- and double-escaped attributes.
  return value
    .replace(/&amp;/g, "&")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&(?:apos|#39);/g, "'");
}

export function parseJUnitFailures(report: string): TestFailure[] {
  const failures: TestFailure[] = [];
  const testcasePattern = /<testcase\b([^>]*?)(?:\/>|>([\s\S]*?)<\/testcase>)/g;
  for (const match of report.matchAll(testcasePattern)) {
    const body = match[2];
    if (!body || !/<(?:failure|error)\b/.test(body)) continue;
    const attrs = match[1] ?? "";
    const name = decodeXmlEntities(/\bname="([^"]*)"/.exec(attrs)?.[1] ?? "(unknown test)");
    const classname = decodeXmlEntities(/\bclassname="([^"]*)"/.exec(attrs)?.[1] ?? "");
    failures.push(classname ? { name, classname } : { name });
  }
  return failures;
}

export function formatFailureSummary(failedFiles: FailedTestFile[]): string {
  const failingTests = failedFiles.reduce((total, failed) => total + failed.failures.length, 0);
  const fileCount = failedFiles.length === 1 ? "1 test file" : `${failedFiles.length} test files`;
  const testCount = failingTests === 1 ? "1 failing test" : `${failingTests} failing tests`;
  const lines = [`${fileCount} failed${failingTests > 0 ? ` (${testCount})` : ""}:`, ""];
  for (const failed of failedFiles) {
    lines.push(`✗ ${failed.files.join(", ")}`);
    for (const failure of failed.failures) {
      lines.push(`    ${failure.classname ? `${failure.classname} > ` : ""}${failure.name}`);
    }
    if (failed.failures.length === 0) {
      lines.push(`    (exited with code ${failed.exitCode} before reporting test results)`);
    }
  }
  return lines.join("\n");
}

async function discoverProjectTestFiles(repoRoot: string): Promise<string[]> {
  const testRoots = [path.join(repoRoot, "test")];
  const files: string[] = [];
  for (const testRoot of testRoots) {
    const glob = new Bun.Glob("**/*.test.{ts,tsx,js,jsx}");
    for await (const file of glob.scan({ cwd: testRoot, absolute: true })) {
      files.push(file);
    }
  }
  return files.sort();
}

async function runTestInvocation(
  invocation: TestInvocation,
  extraEnv?: Record<string, string>,
  captureOutput = false,
): Promise<{ exitCode: number; stdout: string; stderr: string }> {
  const child = Bun.spawn(invocation.command, {
    cwd: invocation.cwd,
    env: { ...process.env, ...extraEnv, ...invocation.env },
    stdin: captureOutput ? "ignore" : "inherit",
    stdout: captureOutput ? "pipe" : "inherit",
    stderr: captureOutput ? "pipe" : "inherit",
  });
  if (!captureOutput) {
    return { exitCode: await child.exited, stdout: "", stderr: "" };
  }
  const [exitCode, stdout, stderr] = await Promise.all([
    child.exited,
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
  ]);
  return { exitCode, stdout, stderr };
}

function readJUnitReport(junitOutfile: string): string {
  try {
    return readFileSync(junitOutfile, "utf8");
  } catch {
    // The child can die before writing a report; the summary then falls
    // back to the exit code.
    return "";
  }
}

async function runBatch(params: {
  batch: string[];
  platform: NodeJS.Platform;
  repoRoot: string;
  junitOutfile: string;
  extraEnv: Record<string, string>;
  captureOutput: boolean;
}): Promise<FailedTestFile | null> {
  const { batch, platform, repoRoot, junitOutfile, extraEnv, captureOutput } = params;
  rmSync(junitOutfile, { force: true });
  const result = await runTestInvocation(
    buildTestInvocation({
      platform,
      repoRoot,
      bunPath: process.execPath,
      args: batch,
      fullRunFile: true,
      junitOutfile,
    }),
    extraEnv,
    captureOutput,
  );
  if (captureOutput) {
    if (result.stdout) process.stdout.write(result.stdout);
    if (result.stderr) process.stderr.write(result.stderr);
  }
  if (result.exitCode === 0) {
    return null;
  }
  return {
    files: batch.map((file) => path.relative(repoRoot, file)),
    exitCode: result.exitCode,
    failures: parseJUnitFailures(readJUnitReport(junitOutfile)),
  };
}

if (import.meta.main) {
  const repoRoot = path.resolve(import.meta.dir, "..");
  const platform = hostPlatform();
  const args = process.argv.slice(2);

  if (args.length > 0) {
    const { exitCode } = await runTestInvocation(
      buildTestInvocation({ platform, repoRoot, bunPath: process.execPath, args }),
    );
    process.exit(exitCode);
  }

  const rustEnv = prepareFullSuiteRustEnv(repoRoot, process.env);
  const batches = partitionTestFiles(
    await discoverProjectTestFiles(repoRoot),
    FULL_RUN_TEST_BATCH_SIZE,
  );
  const workers = Math.min(resolveTestWorkerCount(process.env), Math.max(1, batches.length));
  const scratchDir = scratchRoots()[0];
  const indexedFailures: Array<{ index: number; failed: FailedTestFile }> = [];

  if (workers === 1) {
    const junitOutfile = path.join(scratchDir, `agent-coworker-tests-${process.pid}.junit.xml`);
    try {
      for (let index = 0; index < batches.length; index += 1) {
        const failed = await runBatch({
          batch: batches[index]!,
          platform,
          repoRoot,
          junitOutfile,
          extraEnv: rustEnv,
          captureOutput: false,
        });
        if (failed) {
          indexedFailures.push({ index, failed });
        }
      }
    } finally {
      rmSync(junitOutfile, { force: true });
    }
  } else {
    const parallelQueue: Array<{ index: number; batch: string[] }> = [];
    const serialQueue: Array<{ index: number; batch: string[] }> = [];
    for (let index = 0; index < batches.length; index += 1) {
      const batch = batches[index]!;
      const isSerialOnly = batch.some((file) =>
        SERIAL_ONLY_TEST_REL_PATHS.has(path.relative(repoRoot, file).replaceAll("\\", "/")),
      );
      if (isSerialOnly) {
        serialQueue.push({ index, batch });
      } else {
        parallelQueue.push({ index, batch });
      }
    }

    let nextQueueIndex = 0;
    const workerCount = Math.min(workers, Math.max(1, parallelQueue.length));
    await Promise.all(
      Array.from({ length: workerCount }, async (_, workerIndex) => {
        const junitOutfile = path.join(
          scratchDir,
          `agent-coworker-tests-${process.pid}-w${workerIndex}.junit.xml`,
        );
        try {
          while (nextQueueIndex < parallelQueue.length) {
            const item = parallelQueue[nextQueueIndex]!;
            nextQueueIndex += 1;
            const failed = await runBatch({
              batch: item.batch,
              platform,
              repoRoot,
              junitOutfile,
              extraEnv: rustEnv,
              captureOutput: true,
            });
            if (failed) {
              indexedFailures.push({ index: item.index, failed });
            }
          }
        } finally {
          rmSync(junitOutfile, { force: true });
        }
      }),
    );

    const serialJunitOutfile = path.join(
      scratchDir,
      `agent-coworker-tests-${process.pid}-serial.junit.xml`,
    );
    try {
      for (const item of serialQueue) {
        const failed = await runBatch({
          batch: item.batch,
          platform,
          repoRoot,
          junitOutfile: serialJunitOutfile,
          extraEnv: rustEnv,
          captureOutput: false,
        });
        if (failed) {
          indexedFailures.push({ index: item.index, failed });
        }
      }
    } finally {
      rmSync(serialJunitOutfile, { force: true });
    }
  }

  indexedFailures.sort((a, b) => a.index - b.index);
  const failedFiles = indexedFailures.map((entry) => entry.failed);

  if (failedFiles.length > 0) {
    console.error(`\n${formatFailureSummary(failedFiles)}`);
    process.exit(1);
  }
  console.error(`\nAll ${batches.length} test files passed.`);
}
