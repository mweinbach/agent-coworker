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

export type FullSuiteRustBinary = "cowork-server" | "cowork" | "cowork-protocol-manifest";

const FULL_SUITE_RUST_BINARY_ENV: ReadonlyArray<readonly [FullSuiteRustBinary, string]> = [
  ["cowork-server", "COWORK_TEST_SERVER_BINARY"],
  ["cowork", "COWORK_TEST_CLI_BINARY"],
  ["cowork-protocol-manifest", "COWORK_PROTOCOL_MANIFEST_BINARY"],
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
const MANIFEST_TEST_FILES = new Set(["docs.check.test.ts"]);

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
      needed.add("cowork-protocol-manifest");
      continue;
    }
    if (normalized === "test/shared" || normalized.endsWith("/test/shared")) {
      needed.add("cowork-server");
      continue;
    }
    if (SERVER_TEST_FILES.has(base)) needed.add("cowork-server");
    if (CLI_TEST_FILES.has(base)) needed.add("cowork");
    if (MANIFEST_TEST_FILES.has(base)) needed.add("cowork-protocol-manifest");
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
  return prepareRustBinariesEnv(
    repoRoot,
    ["cowork-server", "cowork", "cowork-protocol-manifest"],
    env,
    deps,
  );
}

export function buildTestInvocation(options: {
  platform: NodeJS.Platform;
  repoRoot: string;
  bunPath: string;
  args: string[];
  junitOutfile?: string;
}): TestInvocation {
  const { platform, repoRoot, bunPath, args, junitOutfile } = options;
  // Full-suite workers own one file per process. Leave ad hoc Bun arguments untouched.
  const command = [bunPath, "test"];
  // The mobile fixtures are separate test entry points. Share one React instance
  // and load the native mocks before either a test or a fixture imports Expo.
  if (args.some((arg) => /^mobile/i.test(path.basename(arg)))) {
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
  captureOutput = false,
): Promise<number> {
  const child = Bun.spawn(invocation.command, {
    cwd: invocation.cwd,
    env: { ...process.env, ...extraEnv },
    stdin: captureOutput ? "ignore" : "inherit",
    stdout: captureOutput ? "pipe" : "inherit",
    stderr: captureOutput ? "pipe" : "inherit",
  });
  if (!captureOutput) {
    return child.exited;
  }
  const [exitCode, stdout, stderr] = await Promise.all([
    child.exited,
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
  ]);
  if (stdout) process.stdout.write(stdout);
  if (stderr) process.stderr.write(stderr);
  return exitCode;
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

  const rustEnv = prepareFullSuiteRustEnv(repoRoot);
  const files = await discoverProjectTestFiles(repoRoot);
  const workers = Math.min(resolveTestWorkerCount(), files.length);
  const scratchDir = scratchRoots()[0];
  // Workers claim the next file synchronously. Keep failures in discovery order.
  const parallel = [];
  const serial = [];
  for (const item of files.entries()) {
    // Avoid measuring a React frame budget under load from other test workers.
    if (path.basename(item[1]) === "mobile.runtime-performance.test.ts") serial.push(item);
    else parallel.push(item);
  }
  const failures: (FailedTestFile | undefined)[] = [];
  async function runQueue(queue: [number, string][], concurrency: number) {
    const remaining = queue.values();
    await Promise.all(
      Array.from({ length: Math.min(concurrency, queue.length) }, async (_, workerIndex) => {
        const junitOutfile = path.join(
          scratchDir,
          `agent-coworker-tests-${process.pid}-w${workerIndex}.junit.xml`,
        );
        try {
          for (const [index, file] of remaining) {
            rmSync(junitOutfile, { force: true });
            const invocation = buildTestInvocation({ ...runner, args: [file], junitOutfile });
            const exitCode = await runTestInvocation(invocation, rustEnv, workers > 1);
            if (exitCode !== 0) {
              failures[index] = {
                file: path.relative(repoRoot, file),
                exitCode,
                failures: parseJUnitFailures(readJUnitReport(junitOutfile)),
              };
            }
          }
        } finally {
          rmSync(junitOutfile, { force: true });
        }
      }),
    );
  }
  await runQueue(parallel, workers);
  await runQueue(serial, 1);

  const failedFiles = failures.filter((failure) => failure !== undefined);
  if (failedFiles.length > 0) {
    console.error(`\n${formatFailureSummary(failedFiles)}`);
    process.exit(1);
  }
  console.error(`\nAll ${files.length} test files passed.`);
}
