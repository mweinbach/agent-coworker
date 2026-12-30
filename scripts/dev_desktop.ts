import { type ChildProcess, execFileSync, spawn, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";

import { getEnv } from "../src/platform/env";
import { binaryName, which } from "../src/platform/exec";
import { hostArch, hostPlatform } from "../src/platform/host";
import { home, toPosixRelative } from "../src/platform/paths";
import { killTree } from "../src/platform/processTree";
import { scratchRoots } from "../src/platform/scratchRoots";
import { buildWorkspaceDevBinaryArgs, FULL_WORKSPACE_UNIFY_PACKAGES } from "./workspaceRustBinary";

export const REQUIRED_DX_VERSION = "0.7.10";
export const DEFAULT_HOT_PORT = 18745;

const POLL_INTERVAL_MS = 150;
const DEBOUNCE_MS = 120;
const DEV_STATE_SAVE_TIMEOUT_MS = 2000;
const GRACEFUL_STOP_TIMEOUT_MS = 4000;

export const DESKTOP_WORKSPACE_CRATES = [
  "crates/cowork-protocol",
  "crates/cowork-config",
  "crates/cowork-visualization",
  "crates/cowork-desktop",
] as const;

export const SHARED_BACKEND_AND_DESKTOP_CRATES = [
  "crates/cowork-protocol",
  "crates/cowork-config",
] as const;

export const BACKEND_ONLY_CRATES = [
  "crates/cowork-storage",
  "crates/cowork-sandbox",
  "crates/cowork-env",
  "crates/cowork-inference",
  "crates/cowork-providers",
  "crates/cowork-js-vm",
  "crates/cowork-mcp",
  "crates/cowork-tools",
  "crates/cowork-harness",
  "crates/cowork-server",
] as const;

const MIRROR_TOP_SYMLINKS = [
  "config",
  "prompts",
  "skills",
  "workflows",
  "LICENSE",
  "rust-toolchain.toml",
  "rust-toolchain",
  ".cargo",
] as const;

const DESKTOP_SYMLINK_DIRS = ["examples", "packaging"] as const;

const SKIP_DIRS = new Set(["target", ".git", ".blood", "node_modules", "__pycache__", ".DS_Store"]);

const WATCH_TOP_FILES = [
  "Cargo.toml",
  "Cargo.lock",
  "rust-toolchain.toml",
  "rust-toolchain",
  ".cargo/config.toml",
  ".cargo/config",
] as const;

export const DEFAULT_PATCH_GLOBS = [
  "src/views/**/*.rs",
  "src/theme.rs",
  "src/motion.rs",
  "src/shortcuts.rs",
  "src/router.rs",
  "src/actions.rs",
  "src/state/**/*.rs",
] as const;

export type RequestedMode = "auto" | "hot" | "restart";

export type DevCliOptions = {
  mode: RequestedMode;
  port: number;
  watchServer: boolean;
  buildServer: boolean | null;
  interactive: boolean;
  installDx: boolean;
  help: boolean;
  appArgs: string[];
};

export type DxStatus =
  | { kind: "ready"; path: string; version: string }
  | { kind: "wrong-version"; path: string; version: string }
  | { kind: "missing" };

export type SelectedMode =
  | { kind: "hot"; dxPath: string }
  | { kind: "restart"; reason: string | null };

export type FileStamp = {
  size: number;
  mtimeMs: number;
  ctimeMs: number;
  ino: number;
};

export type FileEntry = {
  stamp: FileStamp;
  bytes: Buffer;
};

export type SourceDiff = {
  added: string[];
  removed: string[];
  modified: string[];
};

export type ChangePlan = {
  desktopAction: "none" | "patch" | "restart";
  desktopPatchFiles: string[];
  desktopRestartReason: string | null;
  rebuildServer: boolean;
  rebuildServerReason: string | null;
};

function log(message: string): void {
  process.stdout.write(`[dev] ${message}\n`);
}

function logErr(message: string): void {
  process.stderr.write(`[dev] ${message}\n`);
}

function printHelp(): void {
  process.stdout.write(
    [
      "Usage: bun run dev [options] [-- <cowork-desktop args>]",
      "",
      "Options:",
      "  --mode <auto|hot|restart>  Select live fn-body hot patching via dx/subsecond or",
      "                             watch-and-restart (default: auto)",
      `  --port <n>                 Dioxus devserver port for hot mode (default: ${DEFAULT_HOT_PORT})`,
      "  --no-server-watch          Do not watch or rebuild cowork-server on backend edits",
      "  --no-build-server          Skip the initial cowork-server build (auto-skipped with --scene)",
      "  --build-server             Force the initial cowork-server build even with --scene",
      "  --interactive              Enable dx's interactive TUI in hot mode (default: off)",
      "  --no-interactive           Disable dx's interactive TUI in hot mode",
      `  --install-dx               Download verified dioxus-cli ${REQUIRED_DX_VERSION} into ~/.cache/cowork-dev/bin`,
      "  -h, --help                 Show this help",
      "",
      "Environment:",
      "  RUNE_DX                    Explicit path to a dioxus-cli `dx` binary (skips exact pin)",
      "  RUNE_DX_UNPINNED=1         Allow any dioxus-cli version found on PATH",
      "  RUNE_DEV_TARGET_DIR        Override CARGO_TARGET_DIR (default: <repo>/target)",
      "  COWORK_DESKTOP_SIDECAR_PATH  Explicit prebuilt cowork-server binary",
      "",
    ].join("\n"),
  );
}

export function parseDevArgs(argv: readonly string[]): DevCliOptions {
  const opts: DevCliOptions = {
    mode: "auto",
    port: DEFAULT_HOT_PORT,
    watchServer: true,
    buildServer: null,
    interactive: false,
    installDx: false,
    help: false,
    appArgs: [],
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--") {
      opts.appArgs.push(...argv.slice(i + 1));
      break;
    }
    if (arg === "-h" || arg === "--help") {
      opts.help = true;
      continue;
    }
    if (arg === "--mode") {
      const value = argv[++i];
      if (value !== "auto" && value !== "hot" && value !== "restart") {
        throw new Error(
          `Invalid --mode value: ${value ?? "(missing)"}. Expected auto, hot, or restart.`,
        );
      }
      opts.mode = value;
      continue;
    }
    if (arg.startsWith("--mode=")) {
      const value = arg.slice("--mode=".length);
      if (value !== "auto" && value !== "hot" && value !== "restart") {
        throw new Error(`Invalid --mode value: ${value}. Expected auto, hot, or restart.`);
      }
      opts.mode = value;
      continue;
    }
    if (arg === "--port" || arg.startsWith("--port=")) {
      const raw = arg === "--port" ? argv[++i] : arg.slice("--port=".length);
      const parsed = Number.parseInt(raw ?? "", 10);
      if (!Number.isInteger(parsed) || parsed < 1 || parsed > 65535) {
        throw new Error(`Invalid --port value: ${raw ?? "(missing)"}.`);
      }
      opts.port = parsed;
      continue;
    }
    if (arg === "--no-server-watch") {
      opts.watchServer = false;
      continue;
    }
    if (arg === "--no-build-server") {
      opts.buildServer = false;
      continue;
    }
    if (arg === "--build-server") {
      opts.buildServer = true;
      continue;
    }
    if (arg === "--interactive") {
      opts.interactive = true;
      continue;
    }
    if (arg === "--no-interactive") {
      opts.interactive = false;
      continue;
    }
    if (arg === "--install-dx") {
      opts.installDx = true;
      continue;
    }
    // Forward unknown args (such as `--scene chat-demo`) directly to the desktop binary.
    opts.appArgs.push(...argv.slice(i));
    break;
  }

  return opts;
}

export function hasSceneArg(appArgs: readonly string[]): boolean {
  return appArgs.some((arg) => arg === "--scene" || arg.startsWith("--scene="));
}

export function hasWhitespaceArg(appArgs: readonly string[]): string | null {
  return appArgs.find((arg) => arg.length === 0 || /\s/.test(arg)) ?? null;
}

export function globToRegExp(pattern: string): RegExp {
  const normalized = pattern.replace(/\\/g, "/");
  let out = "^";
  let i = 0;
  while (i < normalized.length) {
    if (normalized.startsWith("**/", i)) {
      out += "(?:[^/]+/)*";
      i += 3;
      continue;
    }
    if (normalized.startsWith("**", i)) {
      out += ".*";
      i += 2;
      continue;
    }
    const ch = normalized[i];
    if (ch === "*") {
      out += "[^/]*";
    } else if (ch === "?") {
      out += "[^/]";
    } else {
      out += ch.replace(/[.+^${}()|[\]\\]/g, "\\$&");
    }
    i += 1;
  }
  out += "$";
  return new RegExp(out);
}

const COMPILED_PATCH_GLOBS = DEFAULT_PATCH_GLOBS.map(globToRegExp);

export function isPatchableDesktopRelPath(relFromDesktopCrate: string): boolean {
  if (!relFromDesktopCrate.endsWith(".rs")) {
    return false;
  }
  return COMPILED_PATCH_GLOBS.some((re) => re.test(relFromDesktopCrate));
}

function isUnderPrefix(rel: string, prefix: string): boolean {
  return rel === prefix || rel.startsWith(`${prefix}/`);
}

export function classifyChanges(diff: SourceDiff, watchServer: boolean): ChangePlan {
  const all = [...diff.added, ...diff.removed, ...diff.modified];
  if (all.length === 0) {
    return {
      desktopAction: "none",
      desktopPatchFiles: [],
      desktopRestartReason: null,
      rebuildServer: false,
      rebuildServerReason: null,
    };
  }

  let desktopRestartReason: string | null = null;
  let rebuildServerReason: string | null = null;
  const desktopPatchFiles: string[] = [];

  const markDesktopRestart = (reason: string) => {
    if (!desktopRestartReason) desktopRestartReason = reason;
  };
  const markServerRebuild = (reason: string) => {
    if (watchServer && !rebuildServerReason) rebuildServerReason = reason;
  };

  for (const rel of all) {
    const isAddedOrRemoved = diff.added.includes(rel) || diff.removed.includes(rel);

    if (
      (WATCH_TOP_FILES as readonly string[]).includes(rel) ||
      isUnderPrefix(rel, "config") ||
      SHARED_BACKEND_AND_DESKTOP_CRATES.some((crate) => isUnderPrefix(rel, crate))
    ) {
      markDesktopRestart(rel);
      markServerRebuild(rel);
      continue;
    }

    if (
      isUnderPrefix(rel, "prompts") ||
      BACKEND_ONLY_CRATES.some((crate) => isUnderPrefix(rel, crate))
    ) {
      markServerRebuild(rel);
      continue;
    }

    if (isUnderPrefix(rel, "crates/cowork-visualization")) {
      markDesktopRestart(rel);
      continue;
    }

    if (isUnderPrefix(rel, "crates/cowork-desktop")) {
      const inner = rel.slice("crates/cowork-desktop/".length);
      if (isAddedOrRemoved || !isPatchableDesktopRelPath(inner)) {
        markDesktopRestart(rel);
      } else {
        desktopPatchFiles.push(rel);
      }
    }
  }

  const desktopAction: ChangePlan["desktopAction"] = desktopRestartReason
    ? "restart"
    : desktopPatchFiles.length > 0
      ? "patch"
      : "none";

  return {
    desktopAction,
    desktopPatchFiles,
    desktopRestartReason,
    rebuildServer: rebuildServerReason !== null,
    rebuildServerReason,
  };
}

export function pruneWorkspaceCargoToml(source: string): string {
  const headerRe = /^\[workspace\][ \t]*(?:#[^\r\n]*)?$/m;
  const header = headerRe.exec(source);
  if (!header) {
    return source;
  }
  const restStart = header.index + header[0].length;
  const nextSectionRe = /^\[/m;
  const nextSection = nextSectionRe.exec(source.slice(restStart));
  const sectionEnd = nextSection ? restStart + nextSection.index : source.length;
  const section = source.slice(restStart, sectionEnd);

  const membersRe = /^([ \t]*members[ \t]*=[ \t]*)\[[\s\S]*?\]/m;
  const replaced = section.replace(membersRe, `$1${JSON.stringify([...DESKTOP_WORKSPACE_CRATES])}`);
  return source.slice(0, restStart) + replaced + source.slice(sectionEnd);
}

/**
 * Rewrites `crates/cowork-desktop/Cargo.toml` in the hot-patch mirror to be binary-only,
 * avoiding `DioxusLabs/dioxus#5778` where `dx 0.7.10` drops the tip package's `[lib]` target
 * during hot-patch replay and emits an empty patch while reporting success.
 */
export function rewriteDesktopCargoTomlBinOnly(source: string): string {
  let out = source.replace(
    /^\[package\][ \t]*(?:#[^\r\n]*)?\r?\n/m,
    (match) =>
      `${match}autolib = false\nautobenches = false\nautotests = false\nautoexamples = false\n`,
  );
  out = out.replace(/(\[\[bin\]\][\s\S]*?\bpath[ \t]*=[ \t]*)"src\/main\.rs"/, '$1"src/lib.rs"');
  out = out.replace(/\r?\n\[lib\][ \t]*(?:#[^\r\n]*)?[\s\S]*?(?=\r?\n\[|\s*$)/g, "\n");
  out = out.replace(/\r?\n\[\[bench\]\][\s\S]*?(?=\r?\n\[|\s*$)/g, "\n");
  return out;
}

const MIRROR_MAIN_SUFFIX = [
  "",
  "fn main() {",
  "    if handle_update_entrypoints() {",
  "        return;",
  "    }",
  "    run();",
  "}",
  "",
].join("\n");

/**
 * Turns mirrored `crates/cowork-desktop/src/lib.rs` into a binary root while preserving original
 * line numbers: replaces the first blank line after leading `//!` inner docs with an inner
 * `allow(dead_code, unused_imports)` attribute and appends `fn main()` at EOF.
 */
export function rewriteDesktopLibAsBinEntry(source: string): string {
  const lines = source.split("\n");
  let idx = 0;
  while (idx < lines.length && lines[idx].trimStart().startsWith("//!")) {
    idx += 1;
  }
  if (idx < lines.length && lines[idx].trim() === "") {
    lines[idx] = "#![allow(dead_code, unused_imports)]";
  }
  return `${lines.join("\n").replace(/\n*$/, "\n")}${MIRROR_MAIN_SUFFIX}`;
}

export function cacheRoot(env: NodeJS.ProcessEnv = process.env): string {
  const xdg = getEnv(env, "XDG_CACHE_HOME");
  if (xdg) {
    return path.join(xdg, "cowork-dev");
  }
  return path.join(home(env), ".cache", "cowork-dev");
}

export function managedDxPath(env: NodeJS.ProcessEnv = process.env): string {
  return path.join(cacheRoot(env), "bin", binaryName("dx"));
}

function readDxVersion(dxPath: string): string {
  const res = spawnSync(dxPath, ["--version"], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    timeout: 5000,
  });
  if (res.error) return "";
  return `${res.stdout ?? ""} ${res.stderr ?? ""}`.trim();
}

export function isDioxusVersionOutput(output: string): boolean {
  return output.toLowerCase().includes("dioxus");
}

export function matchesRequiredDxVersion(output: string): boolean {
  if (!isDioxusVersionOutput(output)) return false;
  return output
    .split(/[^a-zA-Z0-9.]+/)
    .some((tok) => tok === REQUIRED_DX_VERSION || tok.toLowerCase() === `v${REQUIRED_DX_VERSION}`);
}

export function detectDx(env: NodeJS.ProcessEnv = process.env): DxStatus {
  const unpinned = getEnv(env, "RUNE_DX_UNPINNED") === "1";
  const explicit = getEnv(env, "RUNE_DX");
  if (explicit) {
    if (!fs.existsSync(explicit)) return { kind: "missing" };
    const version = readDxVersion(explicit);
    if (unpinned || isDioxusVersionOutput(version)) {
      return { kind: "ready", path: explicit, version };
    }
    return { kind: "wrong-version", path: explicit, version };
  }

  const cargoHome = getEnv(env, "CARGO_HOME") ?? path.join(home(env), ".cargo");
  const candidates = [managedDxPath(env), path.join(cargoHome, "bin", binaryName("dx"))];
  const onPath = which("dx", { env });
  if (onPath && !candidates.includes(onPath)) {
    candidates.push(onPath);
  }

  let wrong: { path: string; version: string } | null = null;
  for (const candidate of candidates) {
    if (!fs.existsSync(candidate)) continue;
    const version = readDxVersion(candidate);
    if (!isDioxusVersionOutput(version)) {
      if (!wrong) wrong = { path: candidate, version };
      continue;
    }
    if (unpinned || matchesRequiredDxVersion(version)) {
      return { kind: "ready", path: candidate, version };
    }
    if (!wrong) wrong = { path: candidate, version };
  }

  return wrong ? { kind: "wrong-version", ...wrong } : { kind: "missing" };
}

export function selectMode(
  requested: RequestedMode,
  platform: NodeJS.Platform,
  dx: DxStatus,
  appArgs: readonly string[],
): SelectedMode {
  if (requested === "restart") {
    return { kind: "restart", reason: null };
  }
  const badArg = hasWhitespaceArg(appArgs);
  if (badArg !== null) {
    if (requested === "hot") {
      throw new Error(
        `dx ${REQUIRED_DX_VERSION} splits --args on whitespace, so ${JSON.stringify(badArg)} cannot be passed in hot mode. Use --mode restart.`,
      );
    }
    return {
      kind: "restart",
      reason: `app arg ${JSON.stringify(badArg)} contains whitespace (unsupported by dx --args)`,
    };
  }
  if (platform === "win32" && requested === "auto") {
    return {
      kind: "restart",
      reason:
        "Windows uses watch-and-restart by default (upstream dx 0.7.10 has Windows patching bugs)",
    };
  }
  if (dx.kind === "ready") {
    return { kind: "hot", dxPath: dx.path };
  }
  const hint = `run \`bun run dev -- --install-dx\` or \`cargo install dioxus-cli --version ${REQUIRED_DX_VERSION} --locked\``;
  const detail =
    dx.kind === "wrong-version"
      ? `found \`${dx.version || "unknown"}\` at ${dx.path} instead of dioxus-cli ${REQUIRED_DX_VERSION}`
      : `dioxus-cli ${REQUIRED_DX_VERSION} not found`;
  if (requested === "hot") {
    throw new Error(`--mode hot requires dioxus-cli ${REQUIRED_DX_VERSION} (${detail}; ${hint}).`);
  }
  return { kind: "restart", reason: `${detail}; falling back to watch-and-restart (${hint})` };
}

function resolveDxAssetTriple(
  platform: NodeJS.Platform,
  arch: string,
): { asset: string; isZip: boolean } {
  if (platform === "darwin" && arch === "arm64") {
    return { asset: "dx-aarch64-apple-darwin.tar.gz", isZip: false };
  }
  if (platform === "darwin" && arch === "x64") {
    return { asset: "dx-x86_64-apple-darwin.tar.gz", isZip: false };
  }
  if (platform === "linux" && arch === "x64") {
    return { asset: "dx-x86_64-unknown-linux-gnu.tar.gz", isZip: false };
  }
  if (platform === "linux" && arch === "arm64") {
    return { asset: "dx-aarch64-unknown-linux-gnu.tar.gz", isZip: false };
  }
  if (platform === "win32" && arch === "x64") {
    return { asset: "dx-x86_64-pc-windows-msvc.zip", isZip: true };
  }
  if (platform === "win32" && arch === "arm64") {
    return { asset: "dx-aarch64-pc-windows-msvc.zip", isZip: true };
  }
  throw new Error(`No prebuilt dioxus-cli ${REQUIRED_DX_VERSION} archive for ${platform}/${arch}.`);
}

async function installManagedDx(env: NodeJS.ProcessEnv): Promise<string> {
  const platform = hostPlatform();
  const arch = hostArch();
  const { asset, isZip } = resolveDxAssetTriple(platform, arch);
  const shaAsset = asset.replace(/\.(tar\.gz|zip)$/, ".sha256");
  const baseUrl = `https://github.com/DioxusLabs/dioxus/releases/download/v${REQUIRED_DX_VERSION}`;
  const dest = managedDxPath(env);
  const destDir = path.dirname(dest);
  fs.mkdirSync(destDir, { recursive: true });

  const tmpDir = fs.mkdtempSync(path.join(destDir, ".dx-install-"));
  try {
    log(`downloading ${asset} (v${REQUIRED_DX_VERSION})...`);
    const [archiveResp, shaResp] = await Promise.all([
      fetch(`${baseUrl}/${asset}`),
      fetch(`${baseUrl}/${shaAsset}`),
    ]);
    if (!archiveResp.ok) {
      throw new Error(`Failed to download ${asset}: HTTP ${archiveResp.status}`);
    }
    if (!shaResp.ok) {
      throw new Error(`Failed to download ${shaAsset}: HTTP ${shaResp.status}`);
    }
    const archiveBytes = Buffer.from(await archiveResp.arrayBuffer());
    const shaText = await shaResp.text();
    const expectedLine = shaText
      .split(/\r?\n/)
      .map((line) => line.trim())
      .find((line) => line.endsWith(asset) || line.includes(` ${asset}`));
    const expectedHash = expectedLine?.split(/\s+/)[0]?.toLowerCase();
    const actualHash = crypto.createHash("sha256").update(archiveBytes).digest("hex").toLowerCase();
    if (!expectedHash || expectedHash !== actualHash) {
      throw new Error(
        `SHA-256 mismatch for ${asset}: expected ${expectedHash ?? "(missing)"}, got ${actualHash}`,
      );
    }
    const archivePath = path.join(tmpDir, asset);
    fs.writeFileSync(archivePath, archiveBytes);
    const extractArgs = isZip
      ? ["-xf", archivePath, "-C", tmpDir]
      : ["-xzf", archivePath, "-C", tmpDir];
    const extract = spawnSync("tar", extractArgs, { stdio: "inherit" });
    if (extract.error || extract.status !== 0) {
      throw new Error(
        `Failed to extract ${asset}: ${extract.error?.message ?? `exit ${extract.status}`}`,
      );
    }
    const extracted = path.join(tmpDir, binaryName("dx"));
    if (!fs.existsSync(extracted)) {
      throw new Error(`Extracted ${asset} did not contain ${binaryName("dx")}.`);
    }
    const tmpDest = `${dest}.tmp-${process.pid}`;
    fs.copyFileSync(extracted, tmpDest);
    if (platform !== "win32") {
      fs.chmodSync(tmpDest, 0o755);
    }
    fs.renameSync(tmpDest, dest);
    log(`installed dioxus-cli ${REQUIRED_DX_VERSION} at ${dest}`);
    return dest;
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

const UNTRACKED_RESCAN_INTERVAL_MS = 2000;

export type TrackedFileListCache = {
  root: string;
  rootsKey: string;
  gitIndexPath: string | null;
  gitIndexStamp: FileStamp | null;
  cachedFiles: string[];
  otherFiles: string[];
  lastOthersScanMs: number;
  merged: string[];
  fallbackMode: boolean;
  initialized: boolean;
};

type GitLsRunner = (root: string, args: readonly string[]) => string;

export function createTrackedFileListCache(): TrackedFileListCache {
  return {
    root: "",
    rootsKey: "",
    gitIndexPath: null,
    gitIndexStamp: null,
    cachedFiles: [],
    otherFiles: [],
    lastOthersScanMs: 0,
    merged: [],
    fallbackMode: false,
    initialized: false,
  };
}

function statFileStamp(filePath: string): FileStamp | null {
  try {
    const st = fs.lstatSync(filePath);
    if (!st.isFile()) return null;
    return { size: st.size, mtimeMs: st.mtimeMs, ctimeMs: st.ctimeMs, ino: st.ino };
  } catch {
    return null;
  }
}

function resolveGitIndexPath(root: string): string | null {
  const dotGit = path.join(root, ".git");
  try {
    const st = fs.lstatSync(dotGit);
    if (st.isDirectory()) return path.join(dotGit, "index");
    if (st.isFile()) {
      const content = fs.readFileSync(dotGit, "utf8");
      const match = /^gitdir:\s*(.+)$/m.exec(content);
      if (match) {
        return path.resolve(root, match[1].trim(), "index");
      }
    }
  } catch {
    return null;
  }
  return null;
}

function runGitLsFiles(root: string, args: readonly string[]): string {
  return execFileSync("git", args, {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 32 * 1024 * 1024,
    stdio: ["ignore", "pipe", "ignore"],
  });
}

function parseGitCachedFiles(output: string): string[] {
  const files: string[] = [];
  for (const entry of output.split("\0")) {
    if (!entry) continue;
    const tab = entry.indexOf("\t");
    if (tab < 0) continue;
    const mode = entry.slice(0, entry.indexOf(" "));
    const rel = entry.slice(tab + 1);
    if (mode === "160000" || mode === "040000" || rel.endsWith("/")) continue;
    files.push(rel);
  }
  return files;
}

function parseGitOtherFiles(output: string): string[] {
  const files: string[] = [];
  for (const rel of output.split("\0")) {
    if (!rel || rel.endsWith("/")) continue;
    files.push(rel);
  }
  return files;
}

function walkExistingFiles(root: string, existing: readonly string[]): string[] {
  const out: string[] = [];
  const walk = (dir: string) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (SKIP_DIRS.has(entry.name)) continue;
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.isFile()) {
        out.push(toPosixRelative(root, full));
      }
    }
  };
  for (const r of existing) {
    const full = path.join(root, r);
    if (fs.statSync(full).isDirectory()) walk(full);
    else out.push(r);
  }
  return out.sort();
}

export function listTrackedFiles(
  root: string,
  roots: readonly string[],
  listCache?: TrackedFileListCache,
  options?: { nowMs?: number; untrackedIntervalMs?: number; runGit?: GitLsRunner },
): string[] {
  const existing = roots.filter((r) => fs.existsSync(path.join(root, r)));
  if (existing.length === 0) return [];

  const nowMs = options?.nowMs ?? Date.now();
  const untrackedIntervalMs = options?.untrackedIntervalMs ?? UNTRACKED_RESCAN_INTERVAL_MS;
  const runGit = options?.runGit ?? runGitLsFiles;
  const rootsKey = existing.join("\0");

  const scopeChanged =
    !listCache?.initialized || listCache.root !== root || listCache.rootsKey !== rootsKey;

  if (listCache && !scopeChanged && listCache.fallbackMode) {
    if (nowMs - listCache.lastOthersScanMs < untrackedIntervalMs) {
      return listCache.merged;
    }
    listCache.merged = walkExistingFiles(root, existing);
    listCache.lastOthersScanMs = nowMs;
    return listCache.merged;
  }

  const gitIndexPath =
    !listCache || scopeChanged
      ? resolveGitIndexPath(root)
      : (listCache.gitIndexPath ?? resolveGitIndexPath(root));
  const gitIndexStamp = gitIndexPath ? statFileStamp(gitIndexPath) : null;
  const indexChanged =
    !listCache ||
    scopeChanged ||
    !gitIndexStamp ||
    !listCache.gitIndexStamp ||
    !sameStamp(listCache.gitIndexStamp, gitIndexStamp);
  const othersStale =
    !listCache || indexChanged || nowMs - listCache.lastOthersScanMs >= untrackedIntervalMs;

  if (!indexChanged && !othersStale) {
    return listCache.merged;
  }

  try {
    const cachedFiles = indexChanged
      ? parseGitCachedFiles(
          runGit(root, ["ls-files", "--cached", "--stage", "-z", "--", ...existing]),
        )
      : listCache.cachedFiles;
    const otherFiles = othersStale
      ? parseGitOtherFiles(
          runGit(root, ["ls-files", "--others", "--exclude-standard", "-z", "--", ...existing]),
        )
      : listCache.otherFiles;
    const merged = [...new Set([...cachedFiles, ...otherFiles])].sort();
    if (listCache) {
      listCache.root = root;
      listCache.rootsKey = rootsKey;
      listCache.gitIndexPath = gitIndexPath;
      listCache.gitIndexStamp = gitIndexStamp;
      listCache.cachedFiles = cachedFiles;
      listCache.otherFiles = otherFiles;
      if (othersStale) listCache.lastOthersScanMs = nowMs;
      listCache.merged = merged;
      listCache.fallbackMode = false;
      listCache.initialized = true;
    }
    return merged;
  } catch {
    const merged = walkExistingFiles(root, existing);
    if (listCache) {
      listCache.root = root;
      listCache.rootsKey = rootsKey;
      listCache.gitIndexPath = null;
      listCache.gitIndexStamp = null;
      listCache.cachedFiles = [];
      listCache.otherFiles = [];
      listCache.lastOthersScanMs = nowMs;
      listCache.merged = merged;
      listCache.fallbackMode = true;
      listCache.initialized = true;
    }
    return merged;
  }
}

function sameStamp(a: FileStamp, b: FileStamp): boolean {
  return a.size === b.size && a.mtimeMs === b.mtimeMs && a.ctimeMs === b.ctimeMs && a.ino === b.ino;
}

export function scanWatchedFiles(
  root: string,
  roots: readonly string[],
  cache: Map<string, FileEntry>,
  listCache?: TrackedFileListCache,
): Map<string, Buffer> | null {
  const rels = listTrackedFiles(root, roots, listCache);
  const next = new Map<string, FileEntry>();
  for (const rel of rels) {
    if (path.basename(rel).startsWith(".env") || rel.endsWith(".pem") || rel.endsWith(".key")) {
      continue;
    }
    const full = path.join(root, rel);
    let st: fs.Stats;
    try {
      st = fs.lstatSync(full);
    } catch {
      continue;
    }
    if (!st.isFile()) continue;
    const stamp: FileStamp = {
      size: st.size,
      mtimeMs: st.mtimeMs,
      ctimeMs: st.ctimeMs,
      ino: st.ino,
    };
    const prev = cache.get(rel);
    if (prev && sameStamp(prev.stamp, stamp)) {
      next.set(rel, prev);
      continue;
    }
    let bytes: Buffer;
    let after: fs.Stats;
    try {
      bytes = fs.readFileSync(full);
      after = fs.lstatSync(full);
    } catch {
      return null;
    }
    if (
      !sameStamp(stamp, {
        size: after.size,
        mtimeMs: after.mtimeMs,
        ctimeMs: after.ctimeMs,
        ino: after.ino,
      })
    ) {
      // File changed mid-read; retry on the next tick.
      return null;
    }
    next.set(rel, { stamp, bytes });
  }
  cache.clear();
  for (const [k, v] of next) cache.set(k, v);
  const snapshot = new Map<string, Buffer>();
  for (const [k, v] of next) snapshot.set(k, v.bytes);
  return snapshot;
}

export function diffSnapshots(before: Map<string, Buffer>, after: Map<string, Buffer>): SourceDiff {
  const added: string[] = [];
  const removed: string[] = [];
  const modified: string[] = [];
  for (const [k, v] of after) {
    const old = before.get(k);
    if (!old) added.push(k);
    else if (!old.equals(v)) modified.push(k);
  }
  for (const k of before.keys()) {
    if (!after.has(k)) removed.push(k);
  }
  return { added: added.sort(), removed: removed.sort(), modified: modified.sort() };
}

function atomicWrite(dest: string, bytes: Buffer, stagingDir?: string): void {
  fs.mkdirSync(path.dirname(dest), { recursive: true });
  const tmpParent = stagingDir ?? path.dirname(dest);
  fs.mkdirSync(tmpParent, { recursive: true });
  const tmp = path.join(tmpParent, `.${path.basename(dest)}.cowork-dev-tmp-${process.pid}`);
  fs.writeFileSync(tmp, bytes);
  fs.renameSync(tmp, dest);
}

function ensureSymlink(linkPath: string, targetPath: string): void {
  if (!fs.existsSync(targetPath)) return;
  try {
    const existing = fs.readlinkSync(linkPath);
    if (existing === targetPath) return;
    fs.unlinkSync(linkPath);
  } catch {
    if (fs.existsSync(linkPath)) {
      fs.rmSync(linkPath, { recursive: true, force: true });
    }
  }
  fs.mkdirSync(path.dirname(linkPath), { recursive: true });
  const kind = fs.statSync(targetPath).isDirectory() ? "dir" : "file";
  fs.symlinkSync(targetPath, linkPath, kind);
}

function writeIfChanged(dest: string, bytes: Buffer): boolean {
  try {
    const existing = fs.readFileSync(dest);
    if (existing.equals(bytes)) return false;
  } catch {
    // Missing or unreadable; write below.
  }
  atomicWrite(dest, bytes);
  return true;
}

function touchFile(filePath: string): void {
  if (!fs.existsSync(filePath)) return;
  const before = fs.statSync(filePath).mtimeMs;
  const raw = fs.readFileSync(filePath);
  atomicWrite(filePath, raw);
  const after = fs.statSync(filePath).mtimeMs;
  if (after <= before) {
    const bumped = new Date(Math.ceil(before) + 1000);
    fs.utimesSync(filePath, bumped, bumped);
  }
}

function isMirroredKey(rel: string): boolean {
  if (rel === "Cargo.toml" || rel === "Cargo.lock") return true;
  if (!DESKTOP_WORKSPACE_CRATES.some((crate) => isUnderPrefix(rel, crate))) return false;
  if (rel.startsWith("crates/cowork-desktop/")) {
    const inner = rel.slice("crates/cowork-desktop/".length);
    if (DESKTOP_SYMLINK_DIRS.some((dir) => isUnderPrefix(inner, dir))) return false;
    if (
      inner === "src/main.rs" ||
      isUnderPrefix(inner, "benches") ||
      isUnderPrefix(inner, "tests")
    ) {
      return false;
    }
  }
  return true;
}

function mirrorBytesFor(rel: string, raw: Buffer): Buffer {
  if (rel === "Cargo.toml") {
    return Buffer.from(pruneWorkspaceCargoToml(raw.toString("utf8")), "utf8");
  }
  if (rel === "crates/cowork-desktop/Cargo.toml") {
    return Buffer.from(rewriteDesktopCargoTomlBinOnly(raw.toString("utf8")), "utf8");
  }
  if (rel === "crates/cowork-desktop/src/lib.rs") {
    return Buffer.from(rewriteDesktopLibAsBinEntry(raw.toString("utf8")), "utf8");
  }
  return raw;
}

function mirrorDirFor(root: string, env: NodeJS.ProcessEnv): string {
  const hash = crypto.createHash("sha256").update(path.resolve(root)).digest("hex").slice(0, 12);
  return path.join(cacheRoot(env), `mirror-${hash}`);
}

function syncHotMirror(root: string, mirrorDir: string, snapshot: Map<string, Buffer>): void {
  fs.mkdirSync(mirrorDir, { recursive: true });
  for (const name of MIRROR_TOP_SYMLINKS) {
    ensureSymlink(path.join(mirrorDir, name), path.join(root, name));
  }
  for (const dir of DESKTOP_SYMLINK_DIRS) {
    ensureSymlink(
      path.join(mirrorDir, "crates", "cowork-desktop", dir),
      path.join(root, "crates", "cowork-desktop", dir),
    );
  }

  const nextKeys = new Set<string>();
  for (const [rel, raw] of snapshot) {
    if (!isMirroredKey(rel)) continue;
    nextKeys.add(rel);
    const dest = path.join(mirrorDir, rel);
    writeIfChanged(dest, mirrorBytesFor(rel, raw));
  }

  const manifestPath = path.join(mirrorDir, ".inputs.json");
  try {
    const prevKeys = JSON.parse(fs.readFileSync(manifestPath, "utf8")) as string[];
    for (const oldKey of prevKeys) {
      if (!nextKeys.has(oldKey)) {
        fs.rmSync(path.join(mirrorDir, oldKey), { force: true });
      }
    }
  } catch {
    // First mirror sync or unreadable manifest.
  }
  atomicWrite(manifestPath, Buffer.from(JSON.stringify([...nextKeys].sort()), "utf8"));
  // Always bump the bin entry mtime before spawning dx so Cargo relinks and dx captures rustc args.
  touchFile(path.join(mirrorDir, "crates", "cowork-desktop", "src", "lib.rs"));
}

function resolveRuneRoot(root: string): string {
  const res = execFileSync("cargo", ["metadata", "--format-version", "1", "--locked"], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    stdio: ["ignore", "pipe", "pipe"],
  });
  const meta = JSON.parse(res) as { packages: Array<{ name: string; manifest_path: string }> };
  const runePkg = meta.packages.find((pkg) => pkg.name === "rune");
  if (!runePkg) {
    throw new Error("Could not locate `rune` package in `cargo metadata`.");
  }
  return path.resolve(path.dirname(runePkg.manifest_path), "..", "..");
}

type AsyncGuardBuild = {
  promise: Promise<string>;
  cancel: () => Promise<void>;
};

function startEnsureRuneDevGuard(root: string, targetDir: string): AsyncGuardBuild {
  const runeRoot = resolveRuneRoot(root);
  const guardManifest = path.join(runeRoot, "tools", "rune-dev-guard", "Cargo.toml");
  if (!fs.existsSync(guardManifest)) {
    throw new Error(`Expected rune-dev-guard manifest at ${guardManifest}.`);
  }
  const runeTag = crypto.createHash("sha256").update(runeRoot).digest("hex").slice(0, 12);
  const guardTarget = path.join(targetDir, `cowork-dev-guard-${runeTag}`);
  const guardBin = path.join(guardTarget, "release", binaryName("rune-dev-guard"));
  if (fs.existsSync(guardBin)) {
    return { promise: Promise.resolve(guardBin), cancel: () => Promise.resolve() };
  }
  log("building rune-dev-guard (one-time)...");
  const child = spawn(
    "cargo",
    ["build", "--release", "--locked", "--manifest-path", guardManifest],
    {
      cwd: root,
      env: { ...process.env, CARGO_TARGET_DIR: guardTarget, RUSTC_WRAPPER: "" },
      detached: hostPlatform() !== "win32",
      stdio: "inherit",
    },
  );
  const promise = new Promise<string>((resolve, reject) => {
    child.once("error", (err) => {
      reject(new Error(`Failed to build rune-dev-guard: ${err.message}`));
    });
    child.once("exit", (code, signal) => {
      if (code !== 0 || !fs.existsSync(guardBin)) {
        reject(new Error(`Failed to build rune-dev-guard: exit ${code ?? signal ?? "unknown"}`));
        return;
      }
      resolve(guardBin);
    });
  });
  return {
    promise,
    cancel: () => stopChildGracefully(child),
  };
}

type GuardResult =
  | { kind: "ok" }
  | { kind: "syntax-error"; output: string }
  | { kind: "restart"; output: string };

function runRuneDevGuard(
  guardBin: string,
  beforePath: string,
  afterBytes: Buffer,
  mirrorDesktopDir: string,
  tmpDir: string,
): GuardResult {
  const candidate = path.join(tmpDir, "candidate.rs");
  fs.writeFileSync(candidate, afterBytes);
  const res = spawnSync(
    guardBin,
    [beforePath, candidate, "--crate-dir", mirrorDesktopDir, "--edited", beforePath],
    { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] },
  );
  const output = `${res.stdout ?? ""}${res.stderr ?? ""}`.trim();
  if (res.status === 0) return { kind: "ok" };
  if (res.status === 2) return { kind: "syntax-error", output };
  return { kind: "restart", output };
}

class DevStateHandoff {
  readonly stateFile: string;
  private readonly server: net.Server;
  private readonly clients = new Set<net.Socket>();
  private port = 0;

  constructor(sessionDir: string) {
    this.stateFile = path.join(sessionDir, "dev-state.bin");
    this.server = net.createServer((socket) => {
      this.clients.add(socket);
      socket.on("close", () => this.clients.delete(socket));
      socket.on("error", () => this.clients.delete(socket));
    });
  }

  async start(): Promise<void> {
    await new Promise<void>((resolve, reject) => {
      this.server.once("error", reject);
      this.server.listen(0, "127.0.0.1", () => {
        const addr = this.server.address();
        if (addr && typeof addr === "object") {
          this.port = addr.port;
        }
        resolve();
      });
    });
  }

  env(): Record<string, string> {
    return {
      RUNE_DEV_STATE_FILE: this.stateFile,
      RUNE_DEV_STATE_CONTROL: `127.0.0.1:${this.port}`,
    };
  }

  async requestSave(timeoutMs: number = DEV_STATE_SAVE_TIMEOUT_MS): Promise<boolean> {
    const sockets = [...this.clients];
    this.clients.clear();
    if (sockets.length === 0) return false;
    const results = await Promise.all(
      sockets.map(
        (socket) =>
          new Promise<boolean>((resolve) => {
            let done = false;
            let buf = "";
            const finish = (ok: boolean) => {
              if (done) return;
              done = true;
              clearTimeout(timer);
              try {
                socket.destroy();
              } catch {
                // ignore
              }
              resolve(ok);
            };
            const timer = setTimeout(() => finish(false), timeoutMs);
            socket.on("data", (chunk) => {
              buf += chunk.toString("utf8");
              if (buf.includes("\n")) {
                finish(buf.startsWith("OK"));
              }
            });
            socket.on("close", () => finish(false));
            socket.on("error", () => finish(false));
            try {
              socket.write("SAVE\n");
            } catch {
              finish(false);
            }
          }),
      ),
    );
    return results.some(Boolean);
  }

  close(): void {
    for (const socket of this.clients) {
      try {
        socket.destroy();
      } catch {
        // ignore
      }
    }
    this.clients.clear();
    try {
      this.server.close();
    } catch {
      // ignore
    }
  }
}

export async function stopChildGracefully(child: ChildProcess | null): Promise<void> {
  if (!child || child.exitCode !== null || child.signalCode !== null) return;
  const pid = child.pid;
  const exitPromise = new Promise<void>((resolve) => {
    child.once("exit", () => resolve());
  });
  if (pid !== undefined) {
    await killTree(pid, { signal: "SIGTERM" });
  }
  const exited = await Promise.race([
    exitPromise.then(() => true),
    sleep(GRACEFUL_STOP_TIMEOUT_MS).then(() => false),
  ]);
  if (!exited && pid !== undefined && child.exitCode === null && child.signalCode === null) {
    await killTree(pid, { signal: "SIGKILL" });
    await Promise.race([exitPromise, sleep(1000)]);
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function reportedExecutableFromJson(stdout: string, name: string): string | null {
  for (const rawLine of stdout.split("\n")) {
    const line = rawLine.trim();
    if (!line.startsWith("{")) continue;
    try {
      const event = JSON.parse(line) as {
        reason?: string;
        target?: { name?: string };
        executable?: string;
      };
      if (
        event.reason === "compiler-artifact" &&
        event.target?.name === name &&
        typeof event.executable === "string" &&
        fs.existsSync(event.executable)
      ) {
        return event.executable;
      }
    } catch {
      // ignore non-JSON lines
    }
  }
  return null;
}

type AsyncBuildHandle = {
  promise: Promise<{
    ok: boolean;
    executables: Partial<Record<"cowork-server" | "cowork-desktop", string>>;
  }>;
  cancel: () => Promise<void>;
};

function startCargoBuild(
  root: string,
  names: readonly ("cowork-server" | "cowork-desktop")[],
  env: NodeJS.ProcessEnv,
): AsyncBuildHandle {
  // Unify features across the full workspace (matching `cargo test --workspace`) so building one
  // dev binary never forces a recompile of shared dependencies or `cowork-desktop`.
  const args = buildWorkspaceDevBinaryArgs(names, {
    unifyPackages: FULL_WORKSPACE_UNIFY_PACKAGES,
  });
  const detached = hostPlatform() !== "win32";
  const child = spawn("cargo", args, {
    cwd: root,
    env,
    detached,
    stdio: ["ignore", "pipe", "inherit"],
  });
  let stdout = "";
  child.stdout?.setEncoding("utf8");
  child.stdout?.on("data", (chunk: string) => {
    stdout += chunk;
  });

  const promise = new Promise<{
    ok: boolean;
    executables: Partial<Record<"cowork-server" | "cowork-desktop", string>>;
  }>((resolve) => {
    child.once("error", (err) => {
      logErr(`cargo build failed to start: ${err.message}`);
      resolve({ ok: false, executables: {} });
    });
    child.once("exit", (code) => {
      if (code !== 0) {
        resolve({ ok: false, executables: {} });
        return;
      }
      const executables: Partial<Record<"cowork-server" | "cowork-desktop", string>> = {};
      for (const name of names) {
        const exe = reportedExecutableFromJson(stdout, name);
        if (exe) executables[name] = exe;
      }
      resolve({ ok: true, executables });
    });
  });

  return {
    promise,
    cancel: () => stopChildGracefully(child),
  };
}

function buildDxArgs(port: number, interactive: boolean, appArgs: readonly string[]): string[] {
  const args = [
    "serve",
    "--hot-patch",
    "--platform",
    "server",
    "--open",
    "false",
    "--interactive",
    interactive ? "true" : "false",
    "--addr",
    "127.0.0.1",
    "--port",
    String(port),
    "--package",
    "cowork-desktop",
    "--bin",
    "cowork-desktop",
    "--features",
    "hot",
    "--profile",
    "rune-hot",
  ];
  if (appArgs.length > 0) {
    args.push(`--args=${appArgs.join(" ")}`);
  }
  return args;
}

async function runRustDev(argv: readonly string[] = process.argv.slice(2)): Promise<number> {
  const opts = parseDevArgs(argv);
  if (opts.help) {
    printHelp();
    return 0;
  }

  const root = path.resolve(import.meta.dir, "..");
  const baseEnv: NodeJS.ProcessEnv = { ...process.env };
  const targetDir = path.resolve(
    root,
    getEnv(baseEnv, "RUNE_DEV_TARGET_DIR") || getEnv(baseEnv, "CARGO_TARGET_DIR") || "target",
  );
  baseEnv.CARGO_TARGET_DIR = targetDir;

  if (opts.installDx) {
    await installManagedDx(baseEnv);
  }

  const dxStatus = opts.mode === "restart" ? ({ kind: "missing" } as const) : detectDx(baseEnv);
  const selected = selectMode(opts.mode, hostPlatform(), dxStatus, opts.appArgs);
  const sceneRun = hasSceneArg(opts.appArgs);
  const explicitSidecar = getEnv(baseEnv, "COWORK_DESKTOP_SIDECAR_PATH");
  const shouldBuildServer = opts.buildServer ?? (!sceneRun && !explicitSidecar);
  const watchServer = opts.watchServer && !sceneRun && !explicitSidecar;

  const scratchBase = scratchRoots()[0];
  fs.mkdirSync(scratchBase, { recursive: true });
  const sessionDir = fs.mkdtempSync(path.join(scratchBase, "cowork-dev-"));
  const serverReloadFile = path.join(sessionDir, "server-reload.stamp");
  let serverReloadSeq = 0;
  const handoff = new DevStateHandoff(sessionDir);
  await handoff.start();

  let shuttingDown = false;
  let cleanupPromise: Promise<void> | null = null;
  let activeDesktopChild: ChildProcess | null = null;
  let activeDesktopBuild: AsyncBuildHandle | null = null;
  let activeServerBuild: AsyncBuildHandle | null = null;
  let activeGuardBuild: AsyncGuardBuild | null = null;
  let serverRebuildQueued = false;
  let sidecarPath: string | null = explicitSidecar ?? null;

  const cleanup = (): Promise<void> => {
    cleanupPromise ??= (async () => {
      shuttingDown = true;
      await Promise.allSettled([
        activeDesktopBuild?.cancel(),
        activeServerBuild?.cancel(),
        activeGuardBuild?.cancel(),
        stopChildGracefully(activeDesktopChild),
      ]);
      handoff.close();
      fs.rmSync(sessionDir, { recursive: true, force: true });
    })();
    return cleanupPromise;
  };

  const onSignal = (sig: NodeJS.Signals) => {
    log(`received ${sig}; stopping...`);
    void cleanup().finally(() => process.exit(sig === "SIGINT" ? 130 : 143));
  };
  process.on("SIGINT", onSignal);
  process.on("SIGTERM", onSignal);

  const watchRoots: string[] = [
    ...WATCH_TOP_FILES,
    ...DESKTOP_WORKSPACE_CRATES,
    "config",
    ...(watchServer ? [...BACKEND_ONLY_CRATES, "prompts"] : []),
  ];

  const cache = new Map<string, FileEntry>();
  const fileListCache = createTrackedFileListCache();
  let baseline = scanWatchedFiles(root, watchRoots, cache, fileListCache);
  while (!baseline && !shuttingDown) {
    await sleep(50);
    baseline = scanWatchedFiles(root, watchRoots, cache, fileListCache);
  }
  if (!baseline || shuttingDown) return 1;

  const appEnv = (): NodeJS.ProcessEnv => ({
    ...baseEnv,
    COWORK_REPO_ROOT: root,
    COWORK_BUILTIN_DIR: root,
    COWORK_DEV_SERVER_RELOAD_FILE: serverReloadFile,
    ...(sidecarPath ? { COWORK_DESKTOP_SIDECAR_PATH: sidecarPath } : {}),
    ...handoff.env(),
  });

  const triggerServerRebuild = (reason: string) => {
    if (shuttingDown || !watchServer) return;
    if (activeServerBuild) {
      serverRebuildQueued = true;
      return;
    }
    log(`rebuilding cowork-server (${reason})...`);
    const started = Date.now();
    const handle = startCargoBuild(root, ["cowork-server"], baseEnv);
    activeServerBuild = handle;
    void handle.promise.then((res) => {
      if (activeServerBuild === handle) {
        activeServerBuild = null;
      }
      if (shuttingDown) return;
      if (res.ok && res.executables["cowork-server"]) {
        sidecarPath = res.executables["cowork-server"];
        serverReloadSeq += 1;
        atomicWrite(serverReloadFile, Buffer.from(`${serverReloadSeq}\n`, "utf8"));
        log(
          `cowork-server rebuilt in ${((Date.now() - started) / 1000).toFixed(1)}s; reloading active workspace servers`,
        );
      } else {
        logErr("cowork-server build failed; keeping previous sidecar until next edit");
      }
      if (serverRebuildQueued) {
        serverRebuildQueued = false;
        triggerServerRebuild("queued edit");
      }
    });
  };

  try {
    if (selected.kind === "hot") {
      // `rune-dev-guard` compiles into its own CARGO_TARGET_DIR, so overlap it with `serverBuild`.
      const guardBuild = startEnsureRuneDevGuard(root, targetDir);
      activeGuardBuild = guardBuild;
      void guardBuild.promise.catch(() => undefined);

      if (shouldBuildServer) {
        log("building cowork-server sidecar...");
        const started = Date.now();
        const serverBuild = startCargoBuild(root, ["cowork-server"], baseEnv);
        activeServerBuild = serverBuild;
        const res = await serverBuild.promise;
        activeServerBuild = null;
        if (shuttingDown) return 130;
        if (!res.ok || !res.executables["cowork-server"]) {
          await guardBuild.cancel();
          if (activeGuardBuild === guardBuild) {
            activeGuardBuild = null;
          }
          logErr("initial cowork-server build failed");
          return 1;
        }
        sidecarPath = res.executables["cowork-server"];
        log(`cowork-server ready in ${((Date.now() - started) / 1000).toFixed(1)}s`);
      }

      let guardBin: string;
      try {
        guardBin = await guardBuild.promise;
      } catch (err) {
        if (shuttingDown) return 130;
        throw err;
      } finally {
        if (activeGuardBuild === guardBuild) {
          activeGuardBuild = null;
        }
      }
      if (shuttingDown) return 130;
      const mirrorDir = mirrorDirFor(root, baseEnv);
      const mirrorStagingDir = path.join(cacheRoot(baseEnv), "tmp");
      const mirrorDesktopDir = path.join(mirrorDir, "crates", "cowork-desktop");
      const guardTmp = path.join(sessionDir, "guard");
      fs.mkdirSync(guardTmp, { recursive: true });
      fs.mkdirSync(mirrorStagingDir, { recursive: true });

      log(
        `mode: guarded hot-patch (dx ${REQUIRED_DX_VERSION}, port ${opts.port}, server-watch: ${watchServer ? "on" : "off"})`,
      );
      log(`live-patch globs: ${DEFAULT_PATCH_GLOBS.join(", ")} (other edits rebuild & restart)`);

      let lastSyntaxNotice: string | null = null;
      // Track the snapshot last published to the mirror separately from the latest observed disk
      // snapshot so a temporary syntax error in one file does not drop sibling edited files.
      let published = baseline;

      while (!shuttingDown) {
        syncHotMirror(root, mirrorDir, baseline);
        published = baseline;
        const dxArgs = buildDxArgs(opts.port, opts.interactive, opts.appArgs);
        const dxEnv: NodeJS.ProcessEnv = {
          ...appEnv(),
          RUSTC_WRAPPER: "",
          CARGO_INCREMENTAL: "1",
          RUNE_DEV_GUARDED: "1",
          RUNE_HOT: "1",
        };
        const child = spawn(selected.dxPath, dxArgs, {
          cwd: mirrorDesktopDir,
          env: dxEnv,
          detached: hostPlatform() !== "win32",
          stdio: "inherit",
        });
        activeDesktopChild = child;

        const childExit: { value: { code: number | null; signal: NodeJS.Signals | null } | null } =
          {
            value: null,
          };
        child.once("exit", (code, signal) => {
          childExit.value = { code, signal };
        });

        let waitingForEditAfterFailure = false;
        let pendingServerDiff: SourceDiff | null = null;
        let dirtyDesktop = false;
        let pendingSince = 0;

        while (!shuttingDown) {
          if (childExit.value && !waitingForEditAfterFailure) {
            if (childExit.value.code === 0) {
              return 0;
            }
            logErr(
              `dx exited (${childExit.value.code ?? childExit.value.signal}); waiting for file changes before restarting...`,
            );
            waitingForEditAfterFailure = true;
          }

          await sleep(POLL_INTERVAL_MS);
          if (shuttingDown) break;

          const current = scanWatchedFiles(root, watchRoots, cache, fileListCache);
          if (current) {
            const stepDiff = diffSnapshots(baseline, current);
            if (
              stepDiff.added.length > 0 ||
              stepDiff.removed.length > 0 ||
              stepDiff.modified.length > 0
            ) {
              baseline = current;
              pendingServerDiff = pendingServerDiff
                ? mergeDiffs(pendingServerDiff, stepDiff)
                : stepDiff;
              dirtyDesktop = true;
              pendingSince = Date.now();
            }
          }

          if ((!dirtyDesktop && !pendingServerDiff) || Date.now() - pendingSince < DEBOUNCE_MS) {
            continue;
          }

          if (pendingServerDiff) {
            const serverPlan = classifyChanges(pendingServerDiff, watchServer);
            pendingServerDiff = null;
            if (serverPlan.rebuildServer && serverPlan.rebuildServerReason) {
              triggerServerRebuild(serverPlan.rebuildServerReason);
            }
          }

          if (!dirtyDesktop) {
            continue;
          }
          dirtyDesktop = false;

          const plan = classifyChanges(diffSnapshots(published, baseline), false);
          if (plan.desktopAction === "none") {
            published = baseline;
            continue;
          }

          if (waitingForEditAfterFailure || plan.desktopAction === "restart") {
            const reason =
              plan.desktopRestartReason ??
              plan.desktopPatchFiles[0] ??
              "retrying after previous failure";
            log(`restart needed (${reason}); saving dev state and restarting...`);
            await handoff.requestSave();
            await stopChildGracefully(child);
            activeDesktopChild = null;
            break;
          }

          // Validate every modified patchable file with rune-dev-guard before publishing any to the mirror.
          let outcome: "patch" | "wait-syntax" | "restart" = "patch";
          let restartReason = "";
          for (const rel of plan.desktopPatchFiles) {
            const beforePath = path.join(mirrorDir, rel);
            const afterBytes = baseline.get(rel);
            if (!afterBytes || !fs.existsSync(beforePath)) {
              outcome = "restart";
              restartReason = rel;
              break;
            }
            const guard = runRuneDevGuard(
              guardBin,
              beforePath,
              afterBytes,
              mirrorDesktopDir,
              guardTmp,
            );
            if (guard.kind === "syntax-error") {
              const notice = `${rel}: ${guard.output}`;
              if (lastSyntaxNotice !== notice) {
                logErr(`edit not ready in ${rel}; waiting for next save`);
                if (guard.output) process.stderr.write(`${guard.output}\n`);
                lastSyntaxNotice = notice;
              }
              outcome = "wait-syntax";
              break;
            }
            if (guard.kind === "restart") {
              outcome = "restart";
              restartReason = guard.output ? `${rel}: ${guard.output.split("\n")[0]}` : rel;
              break;
            }
          }

          if (outcome === "wait-syntax") {
            continue;
          }

          if (outcome === "restart") {
            lastSyntaxNotice = null;
            log(`restart needed (guard: ${restartReason}); saving dev state and restarting...`);
            await handoff.requestSave();
            await stopChildGracefully(child);
            activeDesktopChild = null;
            break;
          }

          lastSyntaxNotice = null;
          const written: string[] = [];
          for (const rel of plan.desktopPatchFiles) {
            const afterBytes = baseline.get(rel);
            if (!afterBytes) continue;
            const dest = path.join(mirrorDir, rel);
            try {
              if (fs.readFileSync(dest).equals(afterBytes)) continue;
            } catch {
              // Missing; write below.
            }
            atomicWrite(dest, afterBytes, mirrorStagingDir);
            written.push(rel);
          }
          published = baseline;
          if (written.length > 0) {
            log(`patching ${written.join(", ")}`);
          }
        }
      }
      return 0;
    }

    // --- Watch-and-restart mode (builds before stopping the running window) ---
    if (selected.reason) {
      log(`mode: watch-and-restart (${selected.reason})`);
    } else {
      log("mode: watch-and-restart");
    }

    const initialTargets: ("cowork-server" | "cowork-desktop")[] = shouldBuildServer
      ? ["cowork-server", "cowork-desktop"]
      : ["cowork-desktop"];

    let desktopPath: string | null = null;
    while (!desktopPath && !shuttingDown) {
      log(`building ${initialTargets.join(" + ")}...`);
      const started = Date.now();
      const build = startCargoBuild(root, initialTargets, baseEnv);
      activeDesktopBuild = build;
      const res = await build.promise;
      activeDesktopBuild = null;
      if (shuttingDown) return 130;
      if (res.ok && res.executables["cowork-desktop"]) {
        desktopPath = res.executables["cowork-desktop"];
        if (res.executables["cowork-server"]) {
          sidecarPath = res.executables["cowork-server"];
        }
        log(`built in ${((Date.now() - started) / 1000).toFixed(1)}s`);
        break;
      }
      logErr("build failed; waiting for file changes...");
      await waitForNextChange(
        root,
        watchRoots,
        cache,
        baseline,
        (next) => {
          baseline = next;
        },
        () => shuttingDown,
        fileListCache,
      );
    }
    if (!desktopPath || shuttingDown) return 0;

    const launchDesktop = (exe: string): ChildProcess => {
      const child = spawn(exe, opts.appArgs, {
        cwd: root,
        env: appEnv(),
        detached: hostPlatform() !== "win32",
        stdio: "inherit",
      });
      activeDesktopChild = child;
      return child;
    };

    let running = launchDesktop(desktopPath);
    const runningExit: { value: { code: number | null; signal: NodeJS.Signals | null } | null } = {
      value: null,
    };
    let expectStop = false;
    const attachExit = (child: ChildProcess) => {
      runningExit.value = null;
      child.once("exit", (code, signal) => {
        runningExit.value = { code, signal };
      });
    };
    attachExit(running);

    let pendingDiff: SourceDiff | null = null;
    let pendingSince = 0;
    let desktopRebuildQueued = false;
    let queuedDesktopReason = "";
    let queuedIncludeServer = false;

    const triggerDesktopRebuild = (reason: string, includeServer: boolean) => {
      if (shuttingDown) return;
      if (activeDesktopBuild) {
        desktopRebuildQueued = true;
        queuedDesktopReason = reason;
        queuedIncludeServer = queuedIncludeServer || includeServer;
        return;
      }
      const targets: ("cowork-server" | "cowork-desktop")[] =
        includeServer && watchServer ? ["cowork-server", "cowork-desktop"] : ["cowork-desktop"];
      log(`rebuilding ${targets.join(" + ")} (${reason})...`);
      const started = Date.now();
      const handle = startCargoBuild(root, targets, baseEnv);
      activeDesktopBuild = handle;
      void handle.promise.then(async (res) => {
        if (activeDesktopBuild === handle) {
          activeDesktopBuild = null;
        }
        if (shuttingDown) return;
        if (desktopRebuildQueued) {
          const nextReason = queuedDesktopReason || "queued edit";
          const nextServer = queuedIncludeServer;
          desktopRebuildQueued = false;
          queuedDesktopReason = "";
          queuedIncludeServer = false;
          triggerDesktopRebuild(nextReason, nextServer);
          return;
        }
        if (!res.ok || !res.executables["cowork-desktop"]) {
          logErr("rebuild failed; keeping current window open until next edit");
          return;
        }
        desktopPath = res.executables["cowork-desktop"];
        if (res.executables["cowork-server"]) {
          sidecarPath = res.executables["cowork-server"];
        }
        log(`rebuilt in ${((Date.now() - started) / 1000).toFixed(1)}s; restarting window...`);
        await handoff.requestSave();
        expectStop = true;
        await stopChildGracefully(running);
        expectStop = false;
        if (shuttingDown) return;
        running = launchDesktop(desktopPath);
        attachExit(running);
      });
    };

    let waitingAfterCrash = false;
    while (!shuttingDown) {
      if (runningExit.value && !expectStop && !waitingAfterCrash) {
        if (runningExit.value.code === 0 && !activeDesktopBuild) {
          return 0;
        }
        logErr(
          `cowork-desktop exited (${runningExit.value.code ?? runningExit.value.signal}); waiting for file changes...`,
        );
        waitingAfterCrash = true;
      }

      await sleep(POLL_INTERVAL_MS);
      if (shuttingDown) break;

      const current = scanWatchedFiles(root, watchRoots, cache, fileListCache);
      if (current) {
        const stepDiff = diffSnapshots(baseline, current);
        if (
          stepDiff.added.length > 0 ||
          stepDiff.removed.length > 0 ||
          stepDiff.modified.length > 0
        ) {
          baseline = current;
          pendingDiff = pendingDiff ? mergeDiffs(pendingDiff, stepDiff) : stepDiff;
          pendingSince = Date.now();
        }
      }

      if (!pendingDiff || Date.now() - pendingSince < DEBOUNCE_MS) {
        continue;
      }

      const diff = pendingDiff;
      pendingDiff = null;
      const plan = classifyChanges(diff, watchServer);
      if (plan.desktopAction !== "none") {
        waitingAfterCrash = false;
        const reason = plan.desktopRestartReason ?? plan.desktopPatchFiles[0] ?? "source edit";
        triggerDesktopRebuild(reason, plan.rebuildServer);
      } else if (plan.rebuildServer && plan.rebuildServerReason) {
        triggerServerRebuild(plan.rebuildServerReason);
      }
    }
    return 0;
  } finally {
    process.off("SIGINT", onSignal);
    process.off("SIGTERM", onSignal);
    await cleanup();
  }
}

export function mergeDiffs(a: SourceDiff, b: SourceDiff): SourceDiff {
  return {
    added: [...new Set([...a.added, ...b.added])].sort(),
    removed: [...new Set([...a.removed, ...b.removed])].sort(),
    modified: [...new Set([...a.modified, ...b.modified])].sort(),
  };
}

async function waitForNextChange(
  root: string,
  roots: readonly string[],
  cache: Map<string, FileEntry>,
  baseline: Map<string, Buffer>,
  update: (next: Map<string, Buffer>) => void,
  isStopping: () => boolean,
  listCache?: TrackedFileListCache,
): Promise<void> {
  while (!isStopping()) {
    await sleep(POLL_INTERVAL_MS);
    const current = scanWatchedFiles(root, roots, cache, listCache);
    if (!current) continue;
    const diff = diffSnapshots(baseline, current);
    if (diff.added.length > 0 || diff.removed.length > 0 || diff.modified.length > 0) {
      update(current);
      return;
    }
  }
}

export function parseDevRuntimeSelector(argv: readonly string[]): {
  rust: boolean;
  rest: string[];
} {
  const rest: string[] = [];
  let rust = false;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--rust") {
      rust = true;
      continue;
    }
    if (arg === "--runtime" && (argv[i + 1] === "rust" || argv[i + 1] === "blood")) {
      rust = argv[i + 1] === "rust";
      i += 1;
      continue;
    }
    if (arg === "--runtime=rust" || arg === "--runtime=blood") {
      rust = arg === "--runtime=rust";
      continue;
    }
    rest.push(arg);
  }
  return { rust, rest };
}

if (import.meta.main) {
  const { rust, rest } = parseDevRuntimeSelector(process.argv.slice(2));
  const task = rust
    ? runRustDev(rest)
    : import("./dev_blood_desktop").then((mod) => mod.runBloodDev(rest));
  task
    .then((code) => process.exit(code))
    .catch((err) => {
      logErr(err instanceof Error ? err.message : String(err));
      process.exit(1);
    });
}
