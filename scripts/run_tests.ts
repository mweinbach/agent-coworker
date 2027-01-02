import { existsSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";

import { hostPlatform } from "../src/platform/host";
import { scratchRoots } from "../src/platform/scratchRoots";
import {
  buildWorkspaceDevBinaries,
  cargoAvailable,
  FULL_WORKSPACE_UNIFY_PACKAGES,
} from "./workspaceRustBinary";

type TestInvocation = {
  command: string[];
  cwd: string;
};

export type TestFailure = {
  name: string;
  classname?: string;
};

export type FailedTestFile = {
  file: string;
  exitCode: number;
  failures: TestFailure[];
};

export type FullSuiteRustBinary = "cowork-server" | "cowork";

const FULL_SUITE_RUST_BINARY_ENV: ReadonlyArray<readonly [FullSuiteRustBinary, string]> = [
  ["cowork-server", "COWORK_TEST_SERVER_BINARY"],
  ["cowork", "COWORK_TEST_CLI_BINARY"],
];

const SERVER_TEST_FILES = new Set([
  "cli-entrypoint.test.ts",
  "run_raw_agent_loops.test.ts",
  "rust-server.extensions-and-office.integration.test.ts",
  "rust-server.http-and-rpc.integration.test.ts",
  "rust-server.jsonrpc-turns-and-tools.integration.test.ts",
  "rust-server.mobile-h3.integration.test.ts",
  "setup-cowork-runtime.test.ts",
  "agent-spawn-context.test.ts",
]);
const CLI_TEST_FILES = new Set(["cli-entrypoint.test.ts"]);

/** Excludes server/CLI integration test files from default runs unless `includeRust` is true. */
export function filterDefaultProjectTestFiles(
  files: readonly string[],
  includeRust: boolean,
): string[] {
  if (includeRust) return [...files];
  return files.filter((file) => !SERVER_TEST_FILES.has(path.basename(file)));
}

/** Returns the Rust dev binaries needed by explicit `bun run test -- <args>` targets. */
export function requiredRustBinariesForArgs(args: readonly string[]): FullSuiteRustBinary[] {
  const needed = new Set<FullSuiteRustBinary>();
  for (const arg of args) {
    if (!arg || arg.startsWith("-")) continue;
    const normalized = arg.replace(/\\/g, "/").replace(/^\.\//, "").replace(/\/+$/, "");
    const base = normalized.slice(normalized.lastIndexOf("/") + 1);
    if (normalized === "test" || normalized.endsWith("/test")) {
      needed.add("cowork-server");
      needed.add("cowork");
      continue;
    }
    if (normalized === "test/shared" || normalized.endsWith("/test/shared")) {
      needed.add("cowork-server");
      continue;
    }
    if (SERVER_TEST_FILES.has(base)) needed.add("cowork-server");
    if (CLI_TEST_FILES.has(base)) needed.add("cowork");
  }
  return FULL_SUITE_RUST_BINARY_ENV.map(([bin]) => bin).filter((bin) => needed.has(bin));
}

export function resolveTestWorkerCount(
  env: NodeJS.ProcessEnv = process.env,
  parallelism: number = os.availableParallelism(),
): number {
  const raw = env.COWORK_TEST_WORKERS?.trim();
  if (!raw) {
    return Math.min(Math.max(2, parallelism), 8);
  }
  const parsed = Number.parseInt(raw, 10);
  if (!Number.isFinite(parsed) || parsed < 1) {
    return 1;
  }
  return parsed;
}

type PrepareRustEnvDeps = {
  existsSyncImpl?: (target: string) => boolean;
  cargoAvailableImpl?: (root: string, env: NodeJS.ProcessEnv) => boolean;
  buildBinariesImpl?: (
    root: string,
    names: readonly FullSuiteRustBinary[],
    env: NodeJS.ProcessEnv,
    options?: { unifyPackages?: readonly string[] },
  ) => Partial<Record<FullSuiteRustBinary, string>>;
};

export function prepareRustBinariesEnv(
  repoRoot: string,
  binaries: readonly FullSuiteRustBinary[],
  env: NodeJS.ProcessEnv = process.env,
  deps: PrepareRustEnvDeps = {},
): Record<string, string> {
  const requested = new Set(binaries);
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
    if (!requested.has(binName)) continue;
    const existing = resolveExisting(env[envVar]);
    if (existing) {
      resolved[envVar] = existing;
    } else {
      missing.push(binName);
    }
  }

  if (missing.length === 0 || !(deps.cargoAvailableImpl ?? cargoAvailable)(repoRoot, env)) {
    return resolved;
  }

  const built = (deps.buildBinariesImpl ?? buildWorkspaceDevBinaries)(repoRoot, missing, env, {
    unifyPackages: FULL_WORKSPACE_UNIFY_PACKAGES,
  });
  for (const [binName, envVar] of FULL_SUITE_RUST_BINARY_ENV) {
    const builtPath = built[binName];
    if (builtPath) {
      resolved[envVar] = builtPath;
    }
  }
  return resolved;
}

export function prepareFullSuiteRustEnv(
  repoRoot: string,
  env: NodeJS.ProcessEnv = process.env,
  deps: PrepareRustEnvDeps = {},
): Record<string, string> {
  return prepareRustBinariesEnv(repoRoot, ["cowork-server", "cowork"], env, deps);
}

export type TestBatch = {
  label: string;
  files: string[];
  preloadUi: boolean;
};

const SERIAL_TEST_FILES = new Set(["mobile.runtime-performance.test.ts"]);

// Dispatch the longest files first so Bun's --parallel worker pool does not
// leave a single multi-second file stranded at the tail of an alphabetical run.
const SLOW_TEST_PRIORITY = new Map<string, number>(
  [
    "mobile.native-transport-lifecycle.test.ts",
    "run_raw_agent_loops.test.ts",
    "mobile.workspace-editors.test.tsx",
    "mobile.thread-home.test.tsx",
    "setup-cowork-runtime.test.ts",
    "mobile.toolbar-native.test.tsx",
    "mobile.thread-detail.test.tsx",
    "mobile.workspace-switcher.test.tsx",
    "rust-server.http-and-rpc.integration.test.ts",
    "rust-server.jsonrpc-turns-and-tools.integration.test.ts",
    "rust-server.extensions-and-office.integration.test.ts",
    "rust-server.mobile-h3.integration.test.ts",
    "mobile.native-tabs-navigation.test.ts",
  ].map((name, index) => [name, index]),
);

function isMobileTestFile(file: string): boolean {
  return /^mobile/i.test(path.basename(file));
}

function orderSlowestFirst(files: readonly string[]): string[] {
  return [...files].sort((a, b) => {
    const rankA = SLOW_TEST_PRIORITY.get(path.basename(a)) ?? Number.MAX_SAFE_INTEGER;
    const rankB = SLOW_TEST_PRIORITY.get(path.basename(b)) ?? Number.MAX_SAFE_INTEGER;
    if (rankA !== rankB) return rankA - rankB;
    return a.localeCompare(b);
  });
}

/** Splits discovered test files into preload-compatible parallel batches and serial files. */
export function partitionProjectTestFiles(files: readonly string[]): {
  batches: TestBatch[];
  serial: string[];
} {
  const standard: string[] = [];
  const mobile: string[] = [];
  const serial: string[] = [];
  for (const file of files) {
    // Avoid measuring a React frame budget under load from other test workers.
    if (SERIAL_TEST_FILES.has(path.basename(file))) {
      serial.push(file);
    } else if (isMobileTestFile(file)) {
      mobile.push(file);
    } else {
      standard.push(file);
    }
  }
  const batches: TestBatch[] = [];
  if (standard.length > 0) {
    batches.push({ label: "standard", files: orderSlowestFirst(standard), preloadUi: false });
  }
  if (mobile.length > 0) {
    batches.push({ label: "mobile", files: orderSlowestFirst(mobile), preloadUi: true });
  }
  return { batches, serial };
}

export function buildTestInvocation(options: {
  platform: NodeJS.Platform;
  repoRoot: string;
  bunPath: string;
  args: string[];
  junitOutfile?: string;
}): TestInvocation {
  const { platform, repoRoot, bunPath, args, junitOutfile } = options;
  // Single-file full-suite runs and targeted ad hoc Bun invocations stay direct.
  const command = [bunPath, "test"];
  // The mobile fixtures are separate test entry points. Share one React instance
  // and load the native mocks before either a test or a fixture imports Expo.
  if (args.some(isMobileTestFile)) {
    command.push("--preload", path.join(repoRoot, "test", "bun-test-ui-setup.ts"));
  }
  if (junitOutfile) {
    command.push("--max-concurrency=1", "--reporter=junit", `--reporter-outfile=${junitOutfile}`);
  }
  if (platform !== "darwin") {
    return { command: [...command, ...args], cwd: repoRoot };
  }

  const testArgs =
    args.length > 0
      ? args.map((arg) =>
          arg.startsWith("test/") || arg.startsWith("apps/") ? path.join(repoRoot, arg) : arg,
        )
      : [path.join(repoRoot, "test")];

  return {
    command: [
      ...command,
      "--isolate",
      "--preload",
      path.join(repoRoot, "test", "bun-test-bootstrap.ts"),
      ...testArgs,
    ],
    cwd: repoRoot,
  };
}

/**
 * Builds a single Bun 1.5 `--parallel=<N>` invocation for a preload-compatible batch.
 * `--parallel` implies full `--isolate` (fresh global object and module registry per
 * file) while reusing `N` worker processes instead of spawning one process per file.
 * Preload paths are kept absolute because Bun `--parallel` workers reject bare relative
 * `--preload` paths; non-darwin test paths are kept relative to stay well below Windows'
 * 32 KB `CreateProcess` command-line limit.
 */
export function buildBatchTestInvocation(options: {
  platform: NodeJS.Platform;
  repoRoot: string;
  bunPath: string;
  files: readonly string[];
  preloadUi: boolean;
  workers: number;
  junitOutfile: string;
}): TestInvocation {
  const { platform, repoRoot, bunPath, files, preloadUi, workers, junitOutfile } = options;
  const workerCount = Math.max(2, Math.min(workers, files.length));
  const command = [
    bunPath,
    "test",
    `--parallel=${workerCount}`,
    "--max-concurrency=1",
    "--reporter=junit",
    `--reporter-outfile=${junitOutfile}`,
  ];
  if (platform === "darwin") {
    command.push("--preload", path.join(repoRoot, "test", "bun-test-bootstrap.ts"));
  }
  if (preloadUi) {
    command.push("--preload", path.join(repoRoot, "test", "bun-test-ui-setup.ts"));
  }
  const fileArgs = files.map((file) => {
    if (platform === "darwin") {
      return path.isAbsolute(file) ? file : path.join(repoRoot, file);
    }
    return path.isAbsolute(file) ? path.relative(repoRoot, file) : file;
  });
  return { command: [...command, ...fileArgs], cwd: repoRoot };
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

type ParsedJUnitFailure = TestFailure & { file?: string };

function extractJUnitFailures(report: string): ParsedJUnitFailure[] {
  const failures: ParsedJUnitFailure[] = [];
  const testcasePattern = /<testcase\b([^>]*?)(?:\/>|>([\s\S]*?)<\/testcase>)/g;
  for (const match of report.matchAll(testcasePattern)) {
    const body = match[2];
    if (!body || !/<(?:failure|error)\b/.test(body)) continue;
    const attrs = match[1] ?? "";
    const name = decodeXmlEntities(/\bname="([^"]*)"/.exec(attrs)?.[1] ?? "(unknown test)");
    const classname = decodeXmlEntities(/\bclassname="([^"]*)"/.exec(attrs)?.[1] ?? "");
    const file = decodeXmlEntities(/\bfile="([^"]*)"/.exec(attrs)?.[1] ?? "");
    const failure: ParsedJUnitFailure = classname ? { name, classname } : { name };
    if (file) failure.file = file;
    failures.push(failure);
  }
  return failures;
}

export function parseJUnitFailures(report: string): TestFailure[] {
  return extractJUnitFailures(report).map(({ name, classname }) =>
    classname ? { name, classname } : { name },
  );
}

/** Groups failing JUnit testcases by repo-relative file path for multi-file batch runs. */
export function parseJUnitFailuresByFile(
  report: string,
  repoRoot: string,
  fallbackFile: string,
): Map<string, TestFailure[]> {
  const grouped = new Map<string, TestFailure[]>();
  for (const { name, classname, file } of extractJUnitFailures(report)) {
    const key = file
      ? path.isAbsolute(file)
        ? path.relative(repoRoot, file)
        : file
      : fallbackFile;
    const list = grouped.get(key) ?? [];
    list.push(classname ? { name, classname } : { name });
    grouped.set(key, list);
  }
  return grouped;
}

export function formatFailureSummary(failedFiles: FailedTestFile[]): string {
  const failingTests = failedFiles.reduce((total, failed) => total + failed.failures.length, 0);
  const fileCount = failedFiles.length === 1 ? "1 test file" : `${failedFiles.length} test files`;
  const testCount = failingTests === 1 ? "1 failing test" : `${failingTests} failing tests`;
  const lines = [`${fileCount} failed${failingTests > 0 ? ` (${testCount})` : ""}:`, ""];
  for (const failed of failedFiles) {
    lines.push(`✗ ${failed.file}`);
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
  const glob = new Bun.Glob("**/*.test.{ts,tsx,js,jsx}");
  const files: string[] = [];
  for await (const file of glob.scan({ cwd: path.join(repoRoot, "test"), absolute: true })) {
    files.push(file);
  }
  return files.sort();
}

async function runTestInvocation(
  invocation: TestInvocation,
  extraEnv?: Record<string, string>,
): Promise<number> {
  const child = Bun.spawn(invocation.command, {
    cwd: invocation.cwd,
    env: { ...process.env, ...extraEnv },
    stdin: "inherit",
    stdout: "inherit",
    stderr: "inherit",
  });
  return child.exited;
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

if (import.meta.main) {
  const repoRoot = path.resolve(import.meta.dir, "..");
  const runner = { repoRoot, platform: hostPlatform(), bunPath: process.execPath };
  const args = process.argv.slice(2);

  if (args.length > 0) {
    const required = requiredRustBinariesForArgs(args);
    const rustEnv = required.length > 0 ? prepareRustBinariesEnv(repoRoot, required) : undefined;
    process.exit(await runTestInvocation(buildTestInvocation({ ...runner, args }), rustEnv));
  }

  const includeRust = process.env.COWORK_TEST_INCLUDE_RUST === "1";
  const rustEnv = includeRust ? prepareFullSuiteRustEnv(repoRoot) : undefined;
  const discoveredFiles = await discoverProjectTestFiles(repoRoot);
  const files = includeRust
    ? discoveredFiles
    : filterDefaultProjectTestFiles(discoveredFiles, false);
  const skippedRustCount = discoveredFiles.length - files.length;
  const skippedSuffix =
    skippedRustCount > 0
      ? ` (${skippedRustCount} server/CLI test ${skippedRustCount === 1 ? "file" : "files"} skipped; set COWORK_TEST_INCLUDE_RUST=1 or pass an explicit path to opt in)`
      : "";
  const workers = Math.min(resolveTestWorkerCount(), files.length);
  const scratchDir = scratchRoots()[0];
  const normalizeOrderKey = (file: string) => file.replace(/\\/g, "/");
  const fileOrder = new Map(
    files.map((file, index) => [normalizeOrderKey(path.relative(repoRoot, file)), index]),
  );
  const failedFiles: FailedTestFile[] = [];
  const junitOutfile = path.join(scratchDir, `agent-coworker-tests-${process.pid}.junit.xml`);

  async function runSingleFile(file: string) {
    rmSync(junitOutfile, { force: true });
    const invocation = buildTestInvocation({ ...runner, args: [file], junitOutfile });
    const exitCode = await runTestInvocation(invocation, rustEnv);
    if (exitCode !== 0) {
      failedFiles.push({
        file: path.relative(repoRoot, file),
        exitCode,
        failures: parseJUnitFailures(readJUnitReport(junitOutfile)),
      });
    }
  }

  async function runBatch(batch: TestBatch) {
    // Bun's --parallel=1 executes in-process, so keep single-worker and single-file
    // runs in dedicated child processes to isolate hard exits and crashes.
    if (workers <= 1 || batch.files.length === 1) {
      for (const file of batch.files) {
        await runSingleFile(file);
      }
      return;
    }
    rmSync(junitOutfile, { force: true });
    const invocation = buildBatchTestInvocation({
      ...runner,
      files: batch.files,
      preloadUi: batch.preloadUi,
      workers,
      junitOutfile,
    });
    const exitCode = await runTestInvocation(invocation, rustEnv);
    if (exitCode !== 0) {
      const fallbackLabel = `test batch (${batch.label}, ${batch.files.length} files)`;
      const grouped = parseJUnitFailuresByFile(
        readJUnitReport(junitOutfile),
        repoRoot,
        fallbackLabel,
      );
      if (grouped.size === 0) {
        failedFiles.push({ file: fallbackLabel, exitCode, failures: [] });
      } else {
        for (const [file, failures] of grouped) {
          failedFiles.push({ file, exitCode, failures });
        }
      }
    }
  }

  const { batches, serial } = partitionProjectTestFiles(files);
  try {
    for (const batch of batches) {
      await runBatch(batch);
    }
    for (const file of serial) {
      await runSingleFile(file);
    }
  } finally {
    rmSync(junitOutfile, { force: true });
  }

  if (failedFiles.length > 0) {
    failedFiles.sort(
      (a, b) =>
        (fileOrder.get(normalizeOrderKey(a.file)) ?? Number.MAX_SAFE_INTEGER) -
          (fileOrder.get(normalizeOrderKey(b.file)) ?? Number.MAX_SAFE_INTEGER) ||
        a.file.localeCompare(b.file),
    );
    console.error(`\n${formatFailureSummary(failedFiles)}`);
    if (skippedSuffix) console.error(skippedSuffix.trim());
    process.exit(1);
  }
  console.error(`\nAll ${files.length} test files passed${skippedSuffix}.`);
}
