import { spawnSync } from "node:child_process";
import { constants } from "node:os";
import path from "node:path";

import {
  buildWorkspaceDevBinaries,
  FULL_WORKSPACE_UNIFY_PACKAGES,
  type WorkspaceBinary,
} from "./workspaceRustBinary";

const RUNNABLE_BINARIES = new Set<WorkspaceBinary>(["cowork", "cowork-server", "cowork-desktop"]);

/**
 * Builds a workspace dev binary with full-workspace feature unification (matching
 * `cargo test --workspace`, which `cargo run -p <single>` cannot express) and runs it with
 * forwarded arguments, exit code, and termination signal.
 */
const root = path.resolve(import.meta.dir, "..");
const [requestedBin, ...restArgs] = process.argv.slice(2);
if (!requestedBin || !RUNNABLE_BINARIES.has(requestedBin as WorkspaceBinary)) {
  console.error(
    `Usage: bun scripts/run_workspace_bin.ts <${[...RUNNABLE_BINARIES].join("|")}> [--] [args...]`,
  );
  process.exit(2);
}

const binName = requestedBin as WorkspaceBinary;
const forwardedArgs = restArgs[0] === "--" ? restArgs.slice(1) : restArgs;

let executable: string;
try {
  executable = buildWorkspaceDevBinaries(root, [binName], process.env, {
    unifyPackages: FULL_WORKSPACE_UNIFY_PACKAGES,
    quiet: true,
  })[binName];
} catch (error) {
  console.error(error instanceof Error ? error.message : error);
  process.exit(1);
}

const result = spawnSync(executable, forwardedArgs, { cwd: process.cwd(), stdio: "inherit" });
if (result.error) {
  console.error(`Failed to start ${executable}: ${result.error.message}`);
  process.exit(1);
}
if (result.signal) {
  process.exit(128 + (constants.signals[result.signal] ?? 0));
}
process.exit(result.status ?? 1);
