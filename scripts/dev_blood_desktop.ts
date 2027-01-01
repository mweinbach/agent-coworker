import { type ChildProcess, spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { getEnv } from "../src/platform/env";
import { binaryName, which } from "../src/platform/exec";
import { hostPlatform } from "../src/platform/host";
import { home } from "../src/platform/paths";
import {
  cacheRoot,
  createTrackedFileListCache,
  diffSnapshots,
  type FileEntry,
  mergeDiffs,
  type SourceDiff,
  scanWatchedFiles,
  stopChildGracefully,
  type TrackedFileListCache,
} from "./dev_desktop";

const POLL_INTERVAL_MS = 150;
const DEBOUNCE_MS = 200;

const LOCAL_BLOOD_EMBED_SCRIPTS = [
  "blood/config_core/embed.sh",
  "blood/prompts/embed.sh",
  "blood/builtin_files/embed.sh",
  "blood/desktop_kit/embed.sh",
] as const;

const KNOWN_EMBED_SCRIPTS = new Set<string>([
  ...LOCAL_BLOOD_EMBED_SCRIPTS,
  "blood/drawing_fonts/embed.sh",
]);

const GENERATED_BLOOD_FILES = new Set([
  "blood/config_core/src/bundled.blood",
  "blood/config_core/src/.bundled.blood.sha256",
  "blood/prompts/src/bundled.blood",
  "blood/prompts/src/.bundled.blood.sha256",
  "blood/builtin_files/src/bundled.blood",
  "blood/builtin_files/src/.bundled.blood.sha256",
  "blood/desktop_kit/src/inter.blood",
  "blood/desktop_kit/src/.inter.blood.sha256",
  "blood/drawing_fonts/src/noto_sans.blood",
  "blood/drawing_fonts/src/.noto_sans.blood.sha256",
]);

const ASSET_EMBEDS: ReadonlyArray<readonly [prefix: string, script: string, pkg: string]> = [
  ["config/", "blood/config_core/embed.sh", "config_core"],
  ["prompts/", "blood/prompts/embed.sh", "prompts"],
  ["skills/", "blood/builtin_files/embed.sh", "builtin_files"],
  ["workflows/", "blood/builtin_files/embed.sh", "builtin_files"],
];

export type BloodDevCliOptions = {
  watchServer: boolean;
  buildServer: boolean | null;
  release: boolean;
  help: boolean;
  appArgs: string[];
};

export type BloodPackageGraph = {
  pkgByDir: ReadonlyMap<string, string>;
  serverPkgs: ReadonlySet<string>;
  desktopPkgs: ReadonlySet<string>;
};

export type BloodChangePlan = {
  embedScripts: string[];
  rebuildServer: boolean;
  rebuildDesktop: boolean;
  reasons: string[];
};

function log(message: string): void {
  process.stdout.write(`[dev] ${message}\n`);
}

function logErr(message: string): void {
  process.stderr.write(`[dev] ${message}\n`);
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function printHelp(): void {
  process.stdout.write(
    [
      "Usage: bun run dev [options] [-- <cowork-desktop args>]",
      "",
      "Runs the Blood desktop (desktop.main) and Blood server (server.main) with hot reload.",
      "Desktop edits rebuild and relaunch the window with drafts/settings kept; backend-only edits",
      "rebuild the server and restart sidecars in place. --scene runs re-capture on every save.",
      "",
      "Options:",
      "  --no-server-watch       Do not rebuild cowork-server on backend Blood edits",
      "  --no-build-server       Skip the initial server.main build",
      "  --build-server          Force the initial server.main build even with --scene",
      "  --release               Build with --release instead of --dev (default: --dev)",
      "  --rust, --runtime rust  Use the legacy Rust Rune + cowork-server dev loop instead",
      "  -h, --help              Show this help",
      "",
      "Environment:",
      "  BLOOD_HOME              Blood toolchain home (default: ~/.blood; ~/.blood/bin/blood used if not on PATH)",
      "  COWORK_HOME_OVERRIDE    Default --home for the Blood desktop profile",
      "  COWORK_SERVER_BINARY    Explicit external server binary (disables server rebuild/watch)",
      "",
      "Pass Blood desktop flags directly, e.g.:",
      "  bun run dev -- --scene chat-demo --theme dark --snap /tmp/scene.png --tree /tmp/scene.json",
      "  bun run dev -- --dir /path/to/project",
      "",
    ].join("\n"),
  );
}

export function parseBloodDevArgs(argv: readonly string[]): BloodDevCliOptions {
  const opts: BloodDevCliOptions = {
    watchServer: true,
    buildServer: null,
    release: false,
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
    if (arg === "--release") {
      opts.release = true;
      continue;
    }
    if (arg === "--dev") {
      opts.release = false;
      continue;
    }

    // Forward unknown args (such as `--scene chat-demo` or `--dir PATH`) to the Blood desktop.
    opts.appArgs.push(...argv.slice(i));
    break;
  }

  return opts;
}

export function isBloodSceneRun(appArgs: readonly string[]): boolean {
  return appArgs.some(
    (arg) =>
      arg === "--scene" || arg === "--list-scenes" || arg === "--scene-test" || arg === "--bench",
  );
}

export function hasExplicitBloodServer(
  appArgs: readonly string[],
  env: NodeJS.ProcessEnv,
): boolean {
  if (appArgs.includes("--server")) return true;
  return Boolean(getEnv(env, "COWORK_SERVER_BINARY")?.trim());
}

export function resolveBloodDevHome(appArgs: readonly string[], env: NodeJS.ProcessEnv): string {
  for (let i = 0; i < appArgs.length; i += 1) {
    const next = appArgs[i + 1];
    if (appArgs[i] === "--home" && next) {
      return path.resolve(next);
    }
  }
  const override = getEnv(env, "COWORK_HOME_OVERRIDE")?.trim();
  if (override) return path.resolve(override);
  return path.join(home(env), ".cowork-blood-desktop");
}

export function buildBloodDesktopArgs(opts: {
  appArgs: readonly string[];
  sceneRun: boolean;
  home: string;
  serverPath: string | null;
}): string[] {
  // Blood's scene runner requires args[0] to be --scene/--list-scenes/--bench/--scene-test.
  if (opts.sceneRun) return [...opts.appArgs];
  const out = [...opts.appArgs];
  if (!opts.appArgs.includes("--home")) out.push("--home", opts.home);
  if (opts.serverPath && !opts.appArgs.includes("--server")) {
    out.push("--server", opts.serverPath);
  }
  return out;
}

export function instanceActionBody(action: "restart" | "restart-server"): string {
  return JSON.stringify({ open: "main", chat: "", folder: "", action });
}

function skipString(text: string, start: number): number {
  let i = start + 1;
  while (i < text.length) {
    if (text[i] === "\\") {
      i += 2;
      continue;
    }
    if (text[i] === '"') return i + 1;
    i += 1;
  }
  return i;
}

/** Extracts the `[...]` body of the manifest's top-level `deps` field. */
function depsBlockBody(manifestText: string): string | null {
  const re = /(?:^|\n)[ \t]*deps\s*:\s*\[/g;
  const match = re.exec(manifestText);
  if (!match) return null;
  const openIdx = manifestText.indexOf("[", match.index);
  if (openIdx < 0) return null;
  let depth = 0;
  for (let i = openIdx; i < manifestText.length; ) {
    const ch = manifestText[i];
    if (ch === '"') {
      i = skipString(manifestText, i);
      continue;
    }
    if (ch === "/" && manifestText[i + 1] === "/") {
      const nl = manifestText.indexOf("\n", i + 2);
      i = nl < 0 ? manifestText.length : nl + 1;
      continue;
    }
    if (ch === "[") depth += 1;
    else if (ch === "]") {
      depth -= 1;
      if (depth === 0) return manifestText.slice(openIdx + 1, i);
    }
    i += 1;
  }
  return null;
}

export function parseBloodPackageName(manifestText: string): string | null {
  const depsIdx = manifestText.search(/(?:^|\n)[ \t]*deps\s*:/);
  const head = depsIdx > 0 ? manifestText.slice(0, depsIdx) : manifestText;
  const m = /\bname\s*:\s*"([^"]+)"/.exec(head);
  return m ? m[1] : null;
}

function stripLineComments(text: string): string {
  let out = "";
  let i = 0;
  while (i < text.length) {
    const ch = text[i];
    if (ch === '"') {
      const end = skipString(text, i);
      out += text.slice(i, end);
      i = end;
      continue;
    }
    if (ch === "/" && text[i + 1] === "/") {
      const nl = text.indexOf("\n", i + 2);
      i = nl < 0 ? text.length : nl;
      continue;
    }
    out += ch;
    i += 1;
  }
  return out;
}

export function parseBloodDeps(manifestText: string): string[] {
  const body = depsBlockBody(manifestText);
  if (!body) return [];
  const clean = stripLineComments(body);
  const out = new Set<string>();
  const re = /\bname\s*:\s*"([^"]+)"/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(clean)) !== null) {
    out.add(m[1]);
  }
  return [...out];
}

export function computeBloodClosures(depsByPkg: ReadonlyMap<string, ReadonlySet<string>>): {
  serverPkgs: Set<string>;
  desktopPkgs: Set<string>;
} {
  const closureOf = (root: string): Set<string> => {
    const seen = new Set<string>([root]);
    const queue: string[] = [root];
    for (let i = 0; i < queue.length; i += 1) {
      const deps = depsByPkg.get(queue[i]);
      if (!deps) continue;
      for (const dep of deps) {
        if (seen.has(dep)) continue;
        seen.add(dep);
        queue.push(dep);
      }
    }
    return seen;
  };
  return { serverPkgs: closureOf("server"), desktopPkgs: closureOf("desktop") };
}

export function readBloodPackageGraph(root: string): BloodPackageGraph {
  const bloodDir = path.join(root, "blood");
  const depsByPkg = new Map<string, Set<string>>();
  const pkgByDir = new Map<string, string>();

  for (const entry of fs.readdirSync(bloodDir, { withFileTypes: true })) {
    if (
      !entry.isDirectory() ||
      entry.name.startsWith(".") ||
      entry.name === "vendor" ||
      entry.name === "pkg"
    ) {
      continue;
    }
    const manifestPath = path.join(bloodDir, entry.name, "package.blood");
    if (!fs.existsSync(manifestPath)) continue;
    const text = fs.readFileSync(manifestPath, "utf8");
    const name = parseBloodPackageName(text);
    if (!name) continue;
    pkgByDir.set(entry.name, name);
    depsByPkg.set(name, new Set(parseBloodDeps(text)));
  }

  const { serverPkgs, desktopPkgs } = computeBloodClosures(depsByPkg);
  return { pkgByDir, serverPkgs, desktopPkgs };
}

export function classifyBloodChanges(
  diff: SourceDiff,
  graph: BloodPackageGraph,
  opts: { watchServer: boolean },
): BloodChangePlan {
  const all = [...diff.added, ...diff.removed, ...diff.modified];
  const embedScripts = new Set<string>();
  const reasons: string[] = [];
  const seenReasons = new Set<string>();
  let rebuildServer = false;
  let rebuildDesktop = false;

  const mark = (rel: string, server: boolean, desktop: boolean) => {
    const doServer = server && opts.watchServer;
    if (!doServer && !desktop) return;
    if (!seenReasons.has(rel)) {
      seenReasons.add(rel);
      reasons.push(rel);
    }
    rebuildServer = rebuildServer || doServer;
    rebuildDesktop = rebuildDesktop || desktop;
  };

  const applyPkg = (pkg: string, rel: string, forceBoth = false) => {
    const inServer = forceBoth || graph.serverPkgs.has(pkg);
    const inDesktop = forceBoth || graph.desktopPkgs.has(pkg);
    mark(rel, inServer, inDesktop);
  };

  for (const rel of all) {
    if (GENERATED_BLOOD_FILES.has(rel)) continue;

    for (const [prefix, script, pkg] of ASSET_EMBEDS) {
      if (rel.startsWith(prefix)) {
        embedScripts.add(script);
        applyPkg(pkg, rel);
      }
    }

    if (rel.startsWith("blood/")) {
      const inner = rel.slice("blood/".length);
      if (inner.endsWith(".md")) continue;
      // Dedicated test suites aren't entry-point dependencies. Don't relink or
      // restart either live process while iterating on tests in a shared package.
      if (/^[^/]+\/src\/(?:.*\/)?(?:tests|[^/]+_tests?)\.blood$/.test(inner)) continue;
      if (inner === "workspace.blood" || inner === "package.lock") {
        applyPkg("server", rel, true);
        applyPkg("desktop", rel, false);
        continue;
      }
      if (inner === "embed_lib.sh") {
        for (const script of LOCAL_BLOOD_EMBED_SCRIPTS) embedScripts.add(script);
        applyPkg("server", rel, true);
        applyPkg("desktop", rel, false);
        continue;
      }
      if (KNOWN_EMBED_SCRIPTS.has(rel)) embedScripts.add(rel);

      const slash = inner.indexOf("/");
      if (slash < 0) continue;
      const top = inner.slice(0, slash);
      const pkg = graph.pkgByDir.get(top);
      if (!pkg) continue;

      if (rel.startsWith("blood/desktop_kit/fonts/")) {
        embedScripts.add("blood/desktop_kit/embed.sh");
      }
      applyPkg(pkg, rel);
    }
  }

  return {
    embedScripts: [...embedScripts].sort(),
    rebuildServer,
    rebuildDesktop,
    reasons,
  };
}

function resolveBloodCompiler(env: NodeJS.ProcessEnv): {
  command: string;
  env: NodeJS.ProcessEnv;
} {
  const onPath = which("blood", { env });
  if (onPath) return { command: onPath, env: { ...env } };

  const bloodHome = getEnv(env, "BLOOD_HOME")?.trim() || path.join(home(env), ".blood");
  const candidate = path.join(bloodHome, "bin", binaryName("blood"));
  if (fs.existsSync(candidate)) {
    const binDir = path.dirname(candidate);
    const currentPath = getEnv(env, "PATH") ?? "";
    return {
      command: candidate,
      env: {
        ...env,
        PATH: currentPath ? `${binDir}${path.delimiter}${currentPath}` : binDir,
      },
    };
  }

  throw new Error(
    `blood compiler not found on PATH or at ${candidate}. Run blood/update.sh first.`,
  );
}

function binaryDirFor(root: string, env: NodeJS.ProcessEnv): string {
  const hash = crypto.createHash("sha256").update(path.resolve(root)).digest("hex").slice(0, 12);
  return path.join(cacheRoot(env), `blood-bin-${hash}`);
}

function atomicWriteInstanceAction(homeDir: string, action: "restart" | "restart-server"): void {
  fs.mkdirSync(homeDir, { recursive: true });
  const target = path.join(homeDir, "instance.activate");
  const tmp = path.join(homeDir, `.instance.activate.dev-${process.pid}`);
  try {
    fs.writeFileSync(tmp, instanceActionBody(action), "utf8");
    fs.renameSync(tmp, target);
  } finally {
    fs.rmSync(tmp, { force: true });
  }
}

function publishBuiltBinary(staged: string, dest: string): void {
  fs.mkdirSync(path.dirname(dest), { recursive: true });
  fs.renameSync(staged, dest);
}

type RunningDesktop = {
  child: ChildProcess;
  exit: { code: number | null; signal: NodeJS.Signals | null } | null;
};

export async function runBloodDev(
  argv: readonly string[] = process.argv.slice(2),
): Promise<number> {
  const opts = parseBloodDevArgs(argv);
  if (opts.help) {
    printHelp();
    return 0;
  }

  const root = path.resolve(import.meta.dir, "..");
  const bloodDir = path.join(root, "blood");
  const { command: bloodCommand, env: bloodEnv } = resolveBloodCompiler(process.env);

  const sceneRun = isBloodSceneRun(opts.appArgs);
  const explicitSidecar = hasExplicitBloodServer(opts.appArgs, bloodEnv);
  const shouldBuildServer = opts.buildServer ?? (!sceneRun && !explicitSidecar);
  const watchServer = opts.watchServer && !sceneRun && !explicitSidecar;

  const homeDir = resolveBloodDevHome(opts.appArgs, bloodEnv);
  fs.mkdirSync(homeDir, { recursive: true });

  const binDir = binaryDirFor(root, bloodEnv);
  fs.mkdirSync(binDir, { recursive: true });
  const serverPath = path.join(binDir, binaryName("cowork-server"));
  const desktopPath = path.join(binDir, binaryName("cowork-desktop"));

  // If the user supplied their own --server, respect it; otherwise hand them our built server path.
  const desktopServerArg = explicitSidecar ? null : serverPath;

  const appEnv: NodeJS.ProcessEnv = {
    ...bloodEnv,
    COWORK_REPO_ROOT: root,
    COWORK_BUILTIN_DIR: root,
  };
  if (serverPath && !explicitSidecar) {
    appEnv.COWORK_SERVER_BINARY = serverPath;
  }

  let graph: BloodPackageGraph = readBloodPackageGraph(root);

  let shuttingDown = false;
  let building = false;
  let buildSeq = 0;
  const liveChildren = new Set<ChildProcess>();
  let currentDesktop: RunningDesktop | null = null;
  let expectRelaunch = false;

  const cleanup = (): Promise<void> => {
    shuttingDown = true;
    const children = [...liveChildren];
    liveChildren.clear();
    return Promise.allSettled(children.map((c) => stopChildGracefully(c))).then(() => undefined);
  };

  let signalSeen = false;
  const onSignal = (sig: NodeJS.Signals) => {
    if (signalSeen) process.exit(sig === "SIGINT" ? 130 : 143);
    signalSeen = true;
    log(`received ${sig}; stopping...`);
    const hardExit = setTimeout(() => process.exit(sig === "SIGINT" ? 130 : 143), 6_000);
    hardExit.unref();
    void cleanup().finally(() => process.exit(sig === "SIGINT" ? 130 : 143));
  };
  process.on("SIGINT", onSignal);
  process.on("SIGTERM", onSignal);

  const runTracked = (
    command: string,
    args: readonly string[],
    spawnOpts: { cwd: string; env: NodeJS.ProcessEnv; stdin?: "ignore" | "inherit" },
  ): Promise<{ code: number | null; signal: NodeJS.Signals | null }> =>
    new Promise((resolve) => {
      const child = spawn(command, [...args], {
        cwd: spawnOpts.cwd,
        env: spawnOpts.env,
        stdio: [spawnOpts.stdin ?? "ignore", "inherit", "inherit"],
        detached: hostPlatform() !== "win32",
      });
      liveChildren.add(child);
      child.once("error", (err) => {
        logErr(`failed to start ${command}: ${err.message}`);
      });
      child.once("exit", (code, signal) => {
        liveChildren.delete(child);
        resolve({ code, signal });
      });
    });

  const runEmbeds = async (scripts: readonly string[]): Promise<boolean> => {
    for (const script of scripts) {
      const abs = path.join(root, script);
      log(`running ${script}...`);
      const res = await runTracked("bash", [abs], { cwd: root, env: appEnv });
      if (shuttingDown) return false;
      if (res.code !== 0) {
        logErr(`${script} failed (exit ${res.code ?? res.signal}); keeping previous binaries`);
        return false;
      }
    }
    return true;
  };

  const buildBloodTarget = async (
    target: "server" | "desktop",
    reason: string,
  ): Promise<boolean> => {
    const entry = target === "server" ? "server.main" : "desktop.main";
    const label = target === "server" ? "cowork-server" : "cowork-desktop";
    const dest = target === "server" ? serverPath : desktopPath;
    const staged = path.join(binDir, `.stage-${target}-${process.pid}-${++buildSeq}`);
    fs.rmSync(staged, { force: true });

    log(`building ${label} (${entry}, ${opts.release ? "--release" : "--dev"}) — ${reason}...`);
    const started = Date.now();
    const args = [
      "build",
      entry,
      opts.release ? "--release" : "--dev",
      "--all-errors",
      "-o",
      staged,
    ];
    const res = await runTracked(bloodCommand, args, { cwd: bloodDir, env: appEnv });
    if (shuttingDown) {
      fs.rmSync(staged, { force: true });
      return false;
    }
    if (res.code !== 0) {
      fs.rmSync(staged, { force: true });
      logErr(
        `${label} build failed (${res.code ?? res.signal}); keeping previous binary until next edit`,
      );
      return false;
    }

    try {
      publishBuiltBinary(staged, dest);
    } catch (err) {
      fs.rmSync(staged, { force: true });
      logErr(
        `could not install ${label} binary at ${dest}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return false;
    }

    log(`${label} ready in ${((Date.now() - started) / 1000).toFixed(1)}s`);
    return true;
  };

  // Read through a function so TypeScript doesn't narrow away assignments from launchDesktop callbacks.
  const getDesktop = (): RunningDesktop | null => currentDesktop;

  const desktopAlive = (): boolean =>
    currentDesktop !== null &&
    currentDesktop.exit === null &&
    currentDesktop.child.exitCode === null &&
    currentDesktop.child.signalCode === null;

  const launchDesktop = (): void => {
    const args = buildBloodDesktopArgs({
      appArgs: opts.appArgs,
      sceneRun: false,
      home: homeDir,
      serverPath: desktopServerArg,
    });
    const child = spawn(desktopPath, args, {
      cwd: root,
      env: appEnv,
      stdio: ["inherit", "inherit", "inherit"],
      detached: hostPlatform() !== "win32",
    });
    const tracked: RunningDesktop = { child, exit: null };
    liveChildren.add(child);
    child.once("error", (err) => {
      logErr(`failed to start ${desktopPath}: ${err.message}`);
    });
    child.once("exit", (code, signal) => {
      liveChildren.delete(child);
      tracked.exit = { code, signal };
    });
    currentDesktop = tracked;
    log(`launched Blood cowork-desktop (${desktopPath})`);
  };

  const runSceneOnce = async (): Promise<void> => {
    const args = buildBloodDesktopArgs({
      appArgs: opts.appArgs,
      sceneRun: true,
      home: homeDir,
      serverPath: null,
    });
    log(`running ${args.join(" ")}...`);
    const res = await runTracked(desktopPath, args, { cwd: root, env: appEnv });
    if (!shuttingDown && res.code !== 0) {
      logErr(`scene exited with ${res.code ?? res.signal}; watching for next edit...`);
    } else if (!shuttingDown) {
      log("scene captured; watching for edits...");
    }
  };

  const requestDesktopRelaunch = (): void => {
    if (shuttingDown) return;
    if (expectRelaunch) return;
    try {
      atomicWriteInstanceAction(homeDir, "restart");
      expectRelaunch = true;
      log("asked running desktop to save state and close so the rebuilt window can open...");
    } catch (err) {
      logErr(
        `could not request desktop restart: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  };

  const watchRoots: string[] = ["blood", "config", "prompts", "skills", "workflows"];
  const cache = new Map<string, FileEntry>();
  const fileListCache: TrackedFileListCache = createTrackedFileListCache();
  let baseline = scanWatchedFiles(root, watchRoots, cache, fileListCache);
  while (!baseline && !shuttingDown) {
    await sleep(50);
    baseline = scanWatchedFiles(root, watchRoots, cache, fileListCache);
  }
  if (!baseline || shuttingDown) {
    await cleanup();
    process.off("SIGINT", onSignal);
    process.off("SIGTERM", onSignal);
    return 0;
  }

  try {
    // Refresh gitignored embedded sources up front (stamp checks exit immediately when fresh).
    const initialEmbeds: string[] = [...LOCAL_BLOOD_EMBED_SCRIPTS];
    if (!fs.existsSync(path.join(bloodDir, "drawing_fonts/src/noto_sans.blood"))) {
      initialEmbeds.push("blood/drawing_fonts/embed.sh");
    }
    if (!(await runEmbeds(initialEmbeds))) {
      if (!shuttingDown)
        logErr("initial embed step failed; continuing with existing embedded files");
    }

    log(
      `mode: Blood hot reload (server-watch: ${watchServer ? "on" : "off"}, profile: ${opts.release ? "release" : "dev"})`,
    );
    log(`watching blood/, config/, prompts/, skills/, workflows/ (home: ${homeDir})`);

    if (shouldBuildServer) {
      if (!(await buildBloodTarget("server", "initial build"))) {
        if (shuttingDown) return 0;
        logErr("initial server build failed; edit a Blood file to retry");
      }
    }

    if (!(await buildBloodTarget("desktop", "initial build"))) {
      if (!shuttingDown) logErr("initial desktop build failed; edit a Blood file to retry");
    } else if (sceneRun) {
      await runSceneOnce();
    } else {
      launchDesktop();
    }

    let pendingDiff: SourceDiff | null = null;
    let pendingSince = 0;

    while (!shuttingDown) {
      const running = getDesktop();
      if (!sceneRun && running && running.exit !== null) {
        const exited = running;
        currentDesktop = null;
        if (expectRelaunch) {
          expectRelaunch = false;
          log("desktop closed; opening rebuilt desktop...");
          launchDesktop();
        } else if (exited.exit?.code === 0) {
          log("cowork-desktop closed; stopping dev session");
          return 0;
        } else {
          logErr(
            `cowork-desktop exited (${exited.exit?.code ?? exited.exit?.signal}); waiting for file changes...`,
          );
        }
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

      if (!pendingDiff || Date.now() - pendingSince < DEBOUNCE_MS || building) {
        continue;
      }

      const diff = pendingDiff;
      pendingDiff = null;

      // Recompute package dependency graph when manifests change (tolerating mid-save syntax).
      if (
        diff.added.some((p) => p.endsWith("package.blood") || p === "blood/workspace.blood") ||
        diff.modified.some((p) => p.endsWith("package.blood") || p === "blood/workspace.blood") ||
        diff.removed.some((p) => p.endsWith("package.blood") || p === "blood/workspace.blood")
      ) {
        try {
          graph = readBloodPackageGraph(root);
        } catch (err) {
          logErr(
            `keeping previous package graph: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }

      const plan = classifyBloodChanges(diff, graph, { watchServer });
      if (plan.embedScripts.length === 0 && !plan.rebuildServer && !plan.rebuildDesktop) {
        continue;
      }

      building = true;
      try {
        const reason =
          plan.reasons.length <= 2
            ? plan.reasons.join(", ") || "source edit"
            : `${plan.reasons.slice(0, 2).join(", ")} +${plan.reasons.length - 2} more`;
        if (plan.embedScripts.length > 0) {
          const ok = await runEmbeds(plan.embedScripts);
          if (!ok) continue;
        }

        if (plan.rebuildServer) {
          const ok = await buildBloodTarget("server", reason);
          if (ok && !plan.rebuildDesktop && !sceneRun) {
            if (desktopAlive()) {
              try {
                atomicWriteInstanceAction(homeDir, "restart-server");
                log("reloaded workspace sidecars in place (window stays open)");
              } catch (err) {
                logErr(
                  `server rebuilt but could not signal desktop: ${err instanceof Error ? err.message : String(err)}`,
                );
              }
            } else if (fs.existsSync(desktopPath) && !expectRelaunch) {
              // A backend fix can also revive a desktop that previously crashed.
              launchDesktop();
            }
          }
        }

        if (plan.rebuildDesktop) {
          const ok = await buildBloodTarget("desktop", reason);
          if (ok) {
            if (sceneRun) {
              await runSceneOnce();
            } else if (desktopAlive()) {
              requestDesktopRelaunch();
            } else if (!expectRelaunch) {
              launchDesktop();
            }
          }
        }
      } finally {
        building = false;
      }
    }

    return 0;
  } finally {
    process.off("SIGINT", onSignal);
    process.off("SIGTERM", onSignal);
    await cleanup();
  }
}
