import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { hostPlatform } from "../../../src/platform/host";
import {
  type EvalCase,
  type EvalConfig,
  type SpyEvent,
  type TargetSpec,
  type TrialRequest,
  type VariantManifest,
  VariantManifestSchema,
} from "./toolingEvalTypes";

export interface ResolvedVariant {
  name: string;
  dir: string | null;
  manifest: VariantManifest;
  appendSystemPrompt?: string;
  systemPrompt?: string;
}

function shellQuote(value: string): string {
  return `'${value.replaceAll("'", "'\\''")}'`;
}

function ensureDir(dir: string): void {
  fs.mkdirSync(dir, { recursive: true });
}

function writeUtf8(filePath: string, content: string, mode?: number): void {
  ensureDir(path.dirname(filePath));
  fs.writeFileSync(filePath, content, "utf8");
  if (mode !== undefined) {
    fs.chmodSync(filePath, mode);
  }
}

function copyRecursive(src: string, dst: string): void {
  const stat = fs.lstatSync(src);
  if (stat.isSymbolicLink()) {
    const target = fs.readlinkSync(src);
    ensureDir(path.dirname(dst));
    try {
      fs.unlinkSync(dst);
    } catch {
      // ignore missing destination
    }
    fs.symlinkSync(target, dst);
    return;
  }
  if (stat.isDirectory()) {
    ensureDir(dst);
    for (const entry of fs.readdirSync(src)) {
      if (entry === ".git" || entry === ".DS_Store") continue;
      copyRecursive(path.join(src, entry), path.join(dst, entry));
    }
    return;
  }
  ensureDir(path.dirname(dst));
  fs.copyFileSync(src, dst);
  fs.chmodSync(dst, stat.mode);
}

function readFromGitRef(repoRoot: string, ref: string, relPath: string): Buffer | null {
  try {
    return execFileSync("git", ["show", `${ref}:${relPath}`], {
      cwd: repoRoot,
      stdio: ["ignore", "pipe", "ignore"],
      maxBuffer: 32 * 1024 * 1024,
    });
  } catch {
    return null;
  }
}

function listFilesInGitRef(repoRoot: string, ref: string, relDir: string): string[] {
  try {
    const out = execFileSync("git", ["ls-tree", "-r", "--name-only", ref, "--", relDir], {
      cwd: repoRoot,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
      maxBuffer: 16 * 1024 * 1024,
    });
    return out
      .split("\n")
      .map((line) => line.trim())
      .filter(Boolean);
  } catch {
    return [];
  }
}

function copyFromSource(
  repoRoot: string,
  snapshotRef: string | null,
  relPath: string,
  workspaceDir: string,
): void {
  const dst = path.join(workspaceDir, relPath);
  if (snapshotRef) {
    const content = readFromGitRef(repoRoot, snapshotRef, relPath);
    if (content !== null) {
      ensureDir(path.dirname(dst));
      fs.writeFileSync(dst, content);
      try {
        const modeOut = execFileSync("git", ["ls-tree", snapshotRef, "--", relPath], {
          cwd: repoRoot,
          encoding: "utf8",
          stdio: ["ignore", "pipe", "ignore"],
        }).trim();
        if (modeOut.startsWith("100755")) {
          fs.chmodSync(dst, 0o755);
        }
      } catch {
        // leave default mode
      }
    }
    return;
  }
  const src = path.join(repoRoot, relPath);
  if (fs.existsSync(src)) {
    copyRecursive(src, dst);
  }
}

function copyDirFromSource(
  repoRoot: string,
  snapshotRef: string | null,
  relDir: string,
  workspaceDir: string,
): void {
  if (snapshotRef) {
    const files = listFilesInGitRef(repoRoot, snapshotRef, relDir);
    for (const file of files) {
      copyFromSource(repoRoot, snapshotRef, file, workspaceDir);
    }
    return;
  }
  const src = path.join(repoRoot, relDir);
  if (fs.existsSync(src)) {
    copyRecursive(src, path.join(workspaceDir, relDir));
  }
}

export function loadVariant(evalsDir: string, variantName: string): ResolvedVariant {
  if (variantName === "live") {
    return {
      name: "live",
      dir: null,
      manifest: VariantManifestSchema.parse({
        name: "live",
        description: "Uses the current working tree (or --snapshot-ref) without overlays.",
      }),
    };
  }
  const variantDir = path.join(evalsDir, "variants", variantName);
  if (!fs.existsSync(variantDir)) {
    throw new Error(`Unknown eval variant "${variantName}" (expected ${variantDir})`);
  }
  const manifestPath = path.join(variantDir, "manifest.json");
  const raw = fs.existsSync(manifestPath)
    ? (JSON.parse(fs.readFileSync(manifestPath, "utf8")) as unknown)
    : { name: variantName };
  const manifest = VariantManifestSchema.parse(raw);
  const readOptional = (rel?: string): string | undefined => {
    if (!rel) return undefined;
    const abs = path.join(variantDir, rel);
    return fs.readFileSync(abs, "utf8");
  };
  return {
    name: variantName,
    dir: variantDir,
    manifest,
    appendSystemPrompt: readOptional(manifest.appendSystemPromptFile),
    systemPrompt: readOptional(manifest.systemPromptFile),
  };
}

function buildSpyLogSnippet(binName: string): string {
  // Append one JSONL record to $EVAL_SPY_LOG using python3 if available, else a minimal printf.
  return `if [ -n "\${EVAL_SPY_LOG:-}" ]; then
  /usr/bin/python3 -c 'import json,os,sys,datetime; open(os.environ["EVAL_SPY_LOG"],"a").write(json.dumps({"ts":datetime.datetime.now(datetime.timezone.utc).isoformat(),"bin":sys.argv[1],"cwd":os.getcwd(),"argv":sys.argv[2:],"env":{"TMPDIR":os.environ.get("TMPDIR"),"BLOOD_VERSION":os.environ.get("BLOOD_VERSION"),"CARGO_HOME":os.environ.get("CARGO_HOME")}})+"\\n")' ${shellQuote(binName)} "$@" 2>/dev/null || \\
  python3 -c 'import json,os,sys,datetime; open(os.environ["EVAL_SPY_LOG"],"a").write(json.dumps({"ts":datetime.datetime.now(datetime.timezone.utc).isoformat(),"bin":sys.argv[1],"cwd":os.getcwd(),"argv":sys.argv[2:],"env":{"TMPDIR":os.environ.get("TMPDIR"),"BLOOD_VERSION":os.environ.get("BLOOD_VERSION"),"CARGO_HOME":os.environ.get("CARGO_HOME")}})+"\\n")' ${shellQuote(binName)} "$@" 2>/dev/null || true
fi`;
}

function buildIsolatedPath(opts: {
  evalBinDir: string;
  hideBinaries: Set<string>;
  spyBinaries: Set<string>;
  fakeBinaries: Record<string, string>;
  variantBinDir: string | null;
  basePath: string;
}): string {
  const { evalBinDir, hideBinaries, spyBinaries, fakeBinaries, variantBinDir, basePath } = opts;
  ensureDir(evalBinDir);

  const pathDirs = basePath.split(path.delimiter).filter(Boolean);
  const resolvedReal = new Map<string, string>();
  for (const dir of pathDirs) {
    if (!fs.existsSync(dir)) continue;
    let entries: string[];
    try {
      entries = fs.readdirSync(dir);
    } catch {
      continue;
    }
    for (const entry of entries) {
      if (resolvedReal.has(entry)) continue;
      const candidate = path.join(dir, entry);
      try {
        const stat = fs.statSync(candidate);
        if (stat.isFile() && (stat.mode & 0o111) !== 0) {
          resolvedReal.set(entry, candidate);
        }
      } catch {
        // skip unreadable entries
      }
    }
  }

  // Symlink all non-hidden, non-spied, non-faked executables so hideBinaries truly removes them
  // from PATH without relying on shell aliases or missing-dir fallbacks.
  if (hideBinaries.size > 0) {
    for (const [name, target] of resolvedReal.entries()) {
      if (hideBinaries.has(name)) continue;
      if (spyBinaries.has(name)) continue;
      if (Object.hasOwn(fakeBinaries, name)) continue;
      const linkPath = path.join(evalBinDir, name);
      try {
        fs.symlinkSync(target, linkPath);
      } catch {
        // ignore collisions
      }
    }
  }

  // Copy variant-provided helper binaries (e.g., custom shims).
  if (variantBinDir && fs.existsSync(variantBinDir)) {
    for (const entry of fs.readdirSync(variantBinDir)) {
      if (hideBinaries.has(entry)) continue;
      const src = path.join(variantBinDir, entry);
      if (fs.statSync(src).isFile()) {
        const dst = path.join(evalBinDir, entry);
        fs.copyFileSync(src, dst);
        fs.chmodSync(dst, 0o755);
      }
    }
  }

  // Install passthrough spy wrappers for requested binaries.
  for (const name of spyBinaries) {
    if (hideBinaries.has(name)) continue;
    if (Object.hasOwn(fakeBinaries, name)) continue;
    const real = resolvedReal.get(name);
    if (!real) continue;
    const script = `#!/bin/sh
${buildSpyLogSnippet(name)}
exec ${shellQuote(real)} "$@"
`;
    const dst = path.join(evalBinDir, name);
    try {
      fs.unlinkSync(dst);
    } catch {
      // ignore
    }
    writeUtf8(dst, script, 0o755);
  }

  // Install fake mock binaries (also logged to spy.jsonl).
  for (const [name, body] of Object.entries(fakeBinaries)) {
    if (hideBinaries.has(name)) continue;
    const stripped = body.startsWith("#!") ? body.replace(/^#![^\n]*\n/, "") : body;
    const script = `#!/bin/sh
${buildSpyLogSnippet(name)}
${stripped}
`;
    const dst = path.join(evalBinDir, name);
    try {
      fs.unlinkSync(dst);
    } catch {
      // ignore
    }
    writeUtf8(dst, script, 0o755);
  }

  // If hideBinaries is empty, prepend evalBinDir so spies/fakes win while keeping full PATH.
  // If hideBinaries is non-empty, return ONLY evalBinDir so hidden binaries genuinely disappear.
  return hideBinaries.size > 0 ? evalBinDir : `${evalBinDir}${path.delimiter}${basePath}`;
}

function safeSlug(value: string): string {
  return value.replace(/[^a-zA-Z0-9._-]+/g, "-").replace(/^-+|-+$/g, "");
}

function expandPlaceholders(value: string, workspaceDir: string, trialDir: string): string {
  const vars: Record<string, string> = {
    WORKSPACE: workspaceDir,
    TRIAL_DIR: trialDir,
    HOME: process.env.HOME ?? "",
  };
  return value.replace(/\$\{(WORKSPACE|TRIAL_DIR|HOME)\}/g, (_, key: string) => vars[key] ?? "");
}

export function prepareTrialWorkspace(opts: {
  repoRoot: string;
  evalsDir: string;
  config: EvalConfig;
  evalCase: EvalCase;
  target: TargetSpec;
  variant: ResolvedVariant;
  snapshotRef: string | null;
  runId: string;
  runDir: string;
  tempRoot: string;
  repeat: number;
}): TrialRequest {
  const {
    repoRoot,
    config,
    evalCase,
    target,
    variant,
    snapshotRef,
    runId,
    runDir,
    tempRoot,
    repeat,
  } = opts;

  const trialId = `${evalCase.id}__${safeSlug(target.name)}__${safeSlug(variant.name)}__r${repeat}`;
  const trialDir = path.join(runDir, "trials", trialId);
  // Use an opaque random directory name so a trial cannot infer or inspect sibling trial names.
  const opaqueId = crypto.randomBytes(8).toString("hex");
  const trialTempDir = path.join(tempRoot, `t-${opaqueId}`);
  const workspaceDir = path.join(trialTempDir, "ws");
  // Keep helper PATH bin outside the workspace so agents see a clean repo tree.
  const evalBinDir = path.join(trialTempDir, "bin");
  // Store spy log inside workspace `.eval-meta/` (excluded from git) so workspace-write sandboxes
  // (e.g. Codex, where `.git` may be read-only) can append freely. Copied to `trialDir/spy.jsonl`.
  const spyLogPath = path.join(workspaceDir, ".eval-meta", "spy.jsonl");

  fs.rmSync(trialTempDir, { recursive: true, force: true });
  ensureDir(trialDir);
  ensureDir(workspaceDir);

  if (evalCase.mode === "worktree") {
    const ref = snapshotRef ?? "HEAD";
    execFileSync("git", ["worktree", "add", "--detach", workspaceDir, ref], {
      cwd: repoRoot,
      stdio: ["ignore", "ignore", "pipe"],
    });
  } else {
    for (const rel of config.defaultCopyFiles) {
      copyFromSource(repoRoot, snapshotRef, rel, workspaceDir);
    }
    for (const relDir of config.defaultCopyDirs) {
      copyDirFromSource(repoRoot, snapshotRef, relDir, workspaceDir);
    }
    for (const rel of evalCase.copyFiles) {
      copyFromSource(repoRoot, snapshotRef, rel, workspaceDir);
    }
    for (const relDir of evalCase.copyDirs) {
      copyDirFromSource(repoRoot, snapshotRef, relDir, workspaceDir);
    }
  }

  for (const rel of evalCase.removePaths) {
    fs.rmSync(path.join(workspaceDir, rel), { recursive: true, force: true });
  }

  // Apply inline fixture files before variant overlay so variant tooling always wins.
  for (const [rel, content] of Object.entries(evalCase.files)) {
    writeUtf8(path.join(workspaceDir, rel), content);
  }
  for (const rel of evalCase.executableFiles) {
    const abs = path.join(workspaceDir, rel);
    if (fs.existsSync(abs)) {
      fs.chmodSync(abs, 0o755);
    }
  }

  // Apply variant overlay (files/ subdir copied into workspace root).
  for (const rel of variant.manifest.removePaths) {
    fs.rmSync(path.join(workspaceDir, rel), { recursive: true, force: true });
  }
  if (variant.dir) {
    const filesDir = path.join(variant.dir, "files");
    if (fs.existsSync(filesDir)) {
      copyRecursive(filesDir, workspaceDir);
    }
  }

  // Prepare isolated fake CARGO_HOME if requested by the case.
  const extraEnv: Record<string, string> = {};
  if (Object.keys(evalCase.cargoHomeFiles).length > 0) {
    const cargoHome = path.join(workspaceDir, ".eval-cargo-home");
    ensureDir(cargoHome);
    for (const [rel, content] of Object.entries(evalCase.cargoHomeFiles)) {
      writeUtf8(path.join(cargoHome, rel), content);
    }
    extraEnv.CARGO_HOME = cargoHome;
  }

  // Initialize git repo for overlay mode so git grep/status/diff and CLIs work naturally.
  if (evalCase.mode === "overlay") {
    execFileSync("git", ["init", "-q", "-b", "main"], { cwd: workspaceDir });
    execFileSync("git", ["config", "user.name", "Eval Harness"], { cwd: workspaceDir });
    execFileSync("git", ["config", "user.email", "eval@example.invalid"], { cwd: workspaceDir });
    const excludePath = path.join(workspaceDir, ".git", "info", "exclude");
    ensureDir(path.dirname(excludePath));
    fs.appendFileSync(excludePath, `\n${config.defaultGitExclude.join("\n")}\n`, "utf8");
    execFileSync("git", ["add", "-A"], { cwd: workspaceDir });
    execFileSync("git", ["commit", "-q", "-m", "eval baseline"], { cwd: workspaceDir });
  } else {
    // Also exclude eval scratch folders in worktree git info.
    const gitCommonDir = execFileSync("git", ["rev-parse", "--git-dir"], {
      cwd: workspaceDir,
      encoding: "utf8",
    }).trim();
    const excludePath = path.resolve(workspaceDir, gitCommonDir, "info", "exclude");
    ensureDir(path.dirname(excludePath));
    fs.appendFileSync(excludePath, `\n${config.defaultGitExclude.join("\n")}\n`, "utf8");
  }

  // Ensure spy log file exists and is writable in both overlay and worktree modes.
  writeUtf8(spyLogPath, "");

  // Build isolated PATH with hidden/spied/fake binaries.
  const hideSet = new Set(evalCase.hideBinaries);
  const spySet = new Set([...config.defaultSpyBinaries, ...evalCase.spyBinaries]);
  const variantBinDir = variant.dir ? path.join(variant.dir, "bin") : null;
  const basePath = process.env.PATH ?? "/usr/bin:/bin";
  const isolatedPath = buildIsolatedPath({
    evalBinDir,
    hideBinaries: hideSet,
    spyBinaries: spySet,
    fakeBinaries: evalCase.fakeBinaries,
    variantBinDir,
    basePath,
  });

  // Merge env vars (base -> variant -> case -> harness).
  const env: Record<string, string> = {};
  for (const [k, v] of Object.entries(variant.manifest.env)) {
    env[k] = expandPlaceholders(v, workspaceDir, trialDir);
  }
  for (const [k, v] of Object.entries(evalCase.env)) {
    env[k] = expandPlaceholders(v, workspaceDir, trialDir);
  }
  Object.assign(env, extraEnv);
  env.PATH = isolatedPath;
  env.EVAL_SPY_LOG = spyLogPath;
  env.EVAL_WORKSPACE = workspaceDir;
  // Intentionally do NOT export `trialDir` (which lives inside the parent repository) to prevent
  // agents from following it back to the host checkout during `--snapshot-ref` baseline trials.

  // On macOS/POSIX, login zsh (`zsh -lc`, used by Codex) runs `/etc/zprofile` (`path_helper`)
  // and `~/.zprofile`, which reorders system/user dirs ahead of `evalBinDir`. Point `ZDOTDIR`
  // at a trial-local startup dir that restores `isolatedPath` after `/etc/zprofile`.
  if (hostPlatform() !== "win32") {
    const zdotDir = path.join(path.dirname(evalBinDir), "zdot");
    const restorePath = `export PATH=${shellQuote(isolatedPath)}\n`;
    writeUtf8(path.join(zdotDir, ".zprofile"), restorePath);
    writeUtf8(path.join(zdotDir, ".zshrc"), restorePath);
    env.ZDOTDIR = zdotDir;
  }

  const appendParts = [variant.appendSystemPrompt, evalCase.appendSystemPrompt]
    .map((s) => s?.trim())
    .filter((s): s is string => Boolean(s));

  const request: TrialRequest = {
    trialId,
    runId,
    caseId: evalCase.id,
    caseTitle: evalCase.title,
    category: evalCase.category,
    severity: evalCase.severity,
    target,
    variant: variant.name,
    snapshotRef,
    repeat,
    workspaceDir,
    trialDir,
    evalBinDir,
    spyLogPath,
    prompt: evalCase.prompt,
    ...(appendParts.length > 0 ? { appendSystemPrompt: appendParts.join("\n\n") } : {}),
    ...(variant.systemPrompt ? { systemPrompt: variant.systemPrompt } : {}),
    env,
    timeoutSec: evalCase.timeoutSec ?? config.defaultTimeoutSec,
  };

  writeUtf8(path.join(trialDir, "request.json"), `${JSON.stringify(request, null, 2)}\n`);
  writeUtf8(path.join(trialDir, "prompt.txt"), `${evalCase.prompt}\n`);
  return request;
}

export function syncSpyLog(spyLogPath: string, trialDir: string): string {
  const archived = path.join(trialDir, "spy.jsonl");
  if (fs.existsSync(spyLogPath)) {
    try {
      fs.copyFileSync(spyLogPath, archived);
      return archived;
    } catch {
      // fall through
    }
  }
  return archived;
}

export function readSpyEvents(spyLogPath: string): SpyEvent[] {
  if (!fs.existsSync(spyLogPath)) return [];
  const events: SpyEvent[] = [];
  for (const line of fs.readFileSync(spyLogPath, "utf8").split("\n")) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    try {
      events.push(JSON.parse(trimmed) as SpyEvent);
    } catch {
      // skip malformed partial line
    }
  }
  return events;
}

export function listChangedFiles(workspaceDir: string): string[] {
  try {
    const out = execFileSync("git", ["status", "--porcelain"], {
      cwd: workspaceDir,
      encoding: "utf8",
    });
    return out
      .split("\n")
      .map((line) => line.trimEnd())
      .filter(Boolean)
      .map((line) => line.slice(3));
  } catch {
    return [];
  }
}

export function cleanupTrialWorktree(repoRoot: string, workspaceDir: string, mode: string): void {
  if (mode !== "worktree") return;
  try {
    execFileSync("git", ["worktree", "remove", "--force", workspaceDir], {
      cwd: repoRoot,
      stdio: "ignore",
    });
  } catch {
    // ignore cleanup failures
  }
}
