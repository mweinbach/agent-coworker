import { spawnSync } from "node:child_process";
import { constants } from "node:os";
import path from "node:path";

import { defaultInspectSocket } from "./rune_cli";
import { buildWorkspaceDevBinaries, FULL_WORKSPACE_UNIFY_PACKAGES } from "./workspaceRustBinary";

/**
 * Builds the `cowork-server` sidecar and the desktop app in one Cargo run, then starts the
 * desktop binary as a child. `cargo run` would exec the app in place of Cargo, so the app's
 * process would start when the compile did and Rune's debug launch report (timed from process
 * start) would blame the compile on "setup in `main` before `run`".
 */
const root = path.resolve(import.meta.dir, "..");
const rawArgs = process.argv.slice(2);
const wantsInspect =
  rawArgs.includes("--inspect") ||
  process.env.COWORK_RUNE_INSPECT === "1" ||
  process.env.COWORK_RUNE_INSPECT === "true";
const forwardedArgs = rawArgs.filter((arg) => arg !== "--inspect");
if (wantsInspect && !forwardedArgs.includes("--inspect-socket")) {
  forwardedArgs.push("--inspect-socket", defaultInspectSocket());
}

let desktop: string;
try {
  desktop = buildWorkspaceDevBinaries(root, ["cowork-server", "cowork-desktop"], process.env, {
    unifyPackages: FULL_WORKSPACE_UNIFY_PACKAGES,
  })["cowork-desktop"];
} catch (error) {
  console.error(error instanceof Error ? error.message : error);
  process.exit(1);
}

const result = spawnSync(desktop, forwardedArgs, { cwd: root, stdio: "inherit" });
if (result.error) {
  console.error(`Failed to start ${desktop}: ${result.error.message}`);
  process.exit(1);
}
if (result.signal) {
  process.exit(128 + (constants.signals[result.signal] ?? 0));
}
process.exit(result.status ?? 1);
