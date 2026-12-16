import { spawnSync } from "node:child_process";
import { constants } from "node:os";
import path from "node:path";

import { buildWorkspaceDevBinaries } from "./workspaceRustBinary";

/**
 * Builds the `cowork-server` sidecar and the desktop app in one Cargo run, then starts the
 * desktop binary as a child. `cargo run` would exec the app in place of Cargo, so the app's
 * process would start when the compile did and Rune's debug launch report (timed from process
 * start) would blame the compile on "setup in `main` before `run`".
 */
const root = path.resolve(import.meta.dir, "..");

let desktop: string;
try {
  desktop = buildWorkspaceDevBinaries(root, ["cowork-server", "cowork-desktop"])["cowork-desktop"];
} catch (error) {
  console.error(error instanceof Error ? error.message : error);
  process.exit(1);
}

const result = spawnSync(desktop, process.argv.slice(2), { cwd: root, stdio: "inherit" });
if (result.error) {
  console.error(`Failed to start ${desktop}: ${result.error.message}`);
  process.exit(1);
}
if (result.signal) {
  process.exit(128 + (constants.signals[result.signal] ?? 0));
}
process.exit(result.status ?? 1);
