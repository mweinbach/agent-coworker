import { createHash } from "node:crypto";
import fsSync from "node:fs";
import fs from "node:fs/promises";
import path from "node:path";

import { hostArch, hostPlatform } from "../src/platform/host";
import {
  buildSidecarManifest,
  resolvePackagedSidecarFilename,
  resolveStagedBinariesDir,
  SIDECAR_MANIFEST_NAME,
} from "../src/platform/sidecar";
import { isNativeWindowsBinary } from "../src/platform/windowsBinary";
import {
  copyDir,
  parseFlagValue,
  pathExists,
  resolveBuildTarget,
  resolveRustCompileTarget,
  rmrf,
} from "./releaseBuildUtils";
import {
  buildWindowsRustCommandRunner,
  buildWorkspaceReleaseBinaries,
} from "./workspaceRustBinary";

const CACHE_VERSION = 18;
// Maintainer-only research notes that live next to the model prompts but are never loaded at runtime.
const PROMPTS_EXCLUDED_PATHS = [path.join("system-models", ".research")];

type DesktopResourcesCache = {
  version: number;
  platform: NodeJS.Platform;
  arch: string;
  sidecarFingerprint: string;
  promptsFingerprint: string;
  configFingerprint: string;
  skillsFingerprint: string;
  workflowsFingerprint: string;
};

async function walkForFingerprint(
  target: string,
  relativeTo: string,
  acc: string[],
): Promise<void> {
  let stat: Awaited<ReturnType<typeof fs.lstat>>;
  try {
    stat = await fs.lstat(target);
  } catch (error) {
    if (error && typeof error === "object" && "code" in error && error.code === "ENOENT") {
      acc.push(`${path.relative(relativeTo, target)}:missing`);
      return;
    }
    throw error;
  }
  if (stat.isSymbolicLink()) {
    acc.push(`${path.relative(relativeTo, target)}:symlink:${stat.size}`);
    return;
  }
  if (stat.isDirectory()) {
    const entries = await fs.readdir(target, { withFileTypes: true });
    const sorted = [...entries].sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of sorted) {
      if (entry.name === ".DS_Store") {
        continue;
      }
      if (entry.isDirectory() && entry.name === "target") {
        continue;
      }
      const childPath = path.join(target, entry.name);
      await walkForFingerprint(childPath, relativeTo, acc);
    }
    return;
  }

  if (!stat.isFile()) {
    return;
  }

  const relative = path.relative(relativeTo, target);
  const contentHash = createHash("sha256")
    .update(await fs.readFile(target))
    .digest("hex");
  acc.push(`${relative}:${contentHash}`);
}

async function fingerprintInputs(
  targets: string[],
  root: string,
  compilerIdentity = "",
): Promise<string> {
  const acc: string[] = compilerIdentity ? [`compiler:${compilerIdentity}`] : [];
  for (const target of targets) {
    if (!(await pathExists(target))) {
      acc.push(`${path.relative(root, target)}:missing`);
      continue;
    }
    await walkForFingerprint(target, root, acc);
  }
  const hash = createHash("sha256");
  hash.update(acc.join("\n"));
  return hash.digest("hex");
}

async function loadCache(cachePath: string): Promise<DesktopResourcesCache | null> {
  try {
    const raw = await fs.readFile(cachePath, "utf8");
    const parsed = JSON.parse(raw) as Partial<DesktopResourcesCache>;
    if (
      parsed.version !== CACHE_VERSION ||
      typeof parsed.platform !== "string" ||
      parsed.platform.length === 0 ||
      typeof parsed.arch !== "string" ||
      parsed.arch.length === 0 ||
      typeof parsed.sidecarFingerprint !== "string" ||
      typeof parsed.promptsFingerprint !== "string" ||
      typeof parsed.configFingerprint !== "string" ||
      typeof parsed.skillsFingerprint !== "string" ||
      typeof parsed.workflowsFingerprint !== "string"
    ) {
      return null;
    }
    return parsed as DesktopResourcesCache;
  } catch {
    return null;
  }
}

async function writeCache(cachePath: string, cache: DesktopResourcesCache): Promise<void> {
  await fs.writeFile(cachePath, `${JSON.stringify(cache, null, 2)}\n`, "utf8");
}

async function syncCopiedDir(opts: {
  label: string;
  src: string;
  dest: string;
  previousFingerprint: string | null;
  nextFingerprint: string;
  excludePaths?: string[];
}): Promise<void> {
  const needsCopy =
    opts.previousFingerprint !== opts.nextFingerprint || !(await pathExists(opts.dest));
  if (!needsCopy) {
    console.log(`[resources] ${opts.label}: cached`);
    return;
  }

  await rmrf(opts.dest);
  await copyDir(opts.src, opts.dest);
  for (const excluded of opts.excludePaths ?? []) {
    await rmrf(path.join(opts.dest, excluded));
  }
  console.log(`[resources] ${opts.label}: updated`);
}

async function clearDesktopSidecarArtifacts(desktopBinariesDir: string): Promise<void> {
  if (!(await pathExists(desktopBinariesDir))) {
    return;
  }

  const entries = await fs.readdir(desktopBinariesDir, { withFileTypes: true });
  for (const entry of entries) {
    const isSidecarArtifact =
      entry.isFile() &&
      (entry.name.startsWith("cowork-server-") || entry.name === SIDECAR_MANIFEST_NAME);
    if (isSidecarArtifact) {
      await rmrf(path.join(desktopBinariesDir, entry.name));
    }
  }
}

function resolveRustCompilerIdentity(): string {
  try {
    const proc = Bun.spawnSync(["rustc", "-vV"], {
      stdout: "pipe",
      stderr: "pipe",
    });
    if (proc.exitCode === 0) {
      const text = new TextDecoder().decode(proc.stdout).trim();
      if (text) {
        return text;
      }
    }
  } catch {
    // Fall back if rustc is not directly on PATH (e.g. custom Windows toolchain setup).
  }
  return "rustc:unknown";
}

const SIDECAR_EXCLUDED_CRATES = new Set([
  "cowork-desktop",
  "cowork-cli",
  "cowork-release",
  "cowork-visualization",
]);

function resolveSidecarCrateDirs(root: string): string[] {
  const cratesDir = path.join(root, "crates");
  try {
    return fsSync
      .readdirSync(cratesDir, { withFileTypes: true })
      .filter((entry) => entry.isDirectory() && !SIDECAR_EXCLUDED_CRATES.has(entry.name))
      .map((entry) => path.join(cratesDir, entry.name))
      .sort((a, b) => a.localeCompare(b));
  } catch {
    return [cratesDir];
  }
}

function resolveSidecarInputs(root: string): string[] {
  return [
    path.join(root, "Cargo.toml"),
    path.join(root, "Cargo.lock"),
    path.join(root, "rust-toolchain.toml"),
    ...resolveSidecarCrateDirs(root),
    path.join(root, "config"),
    path.join(root, "prompts"),
    path.join(root, "src", "platform", "sidecar.ts"),
    path.join(root, "scripts", "build_desktop_resources.ts"),
    path.join(root, "scripts", "releaseBuildUtils.ts"),
    path.join(root, "scripts", "workspaceRustBinary.ts"),
  ];
}

function resolvePrebuiltSidecarBinary(
  argv: readonly string[],
  root: string,
  env: NodeJS.ProcessEnv = process.env,
): string | null {
  const raw =
    parseFlagValue(argv, "--sidecar-binary") ?? env.COWORK_PREBUILT_SIDECAR_BINARY?.trim() ?? null;
  if (!raw) {
    return null;
  }
  return path.isAbsolute(raw) ? raw : path.resolve(root, raw);
}

async function main() {
  const argv = process.argv.slice(2);
  const target = resolveBuildTarget(argv);
  const { platform, arch } = target;
  const rustTarget = resolveRustCompileTarget(platform, arch);
  const root = path.resolve(import.meta.dirname, "..");
  const distDir = path.join(root, "dist");
  const cachePath = path.join(distDir, `.desktop-resources-cache-${platform}-${arch}.json`);

  await fs.mkdir(distDir, { recursive: true });

  const cache = await loadCache(cachePath);

  const prebuiltSidecarPath = resolvePrebuiltSidecarBinary(argv, root);
  const promptsSrc = path.join(root, "prompts");
  const configSrc = path.join(root, "config");
  const skillsSrc = path.join(root, "skills");
  const workflowsSrc = path.join(root, "workflows");
  const [
    promptsFingerprint,
    configFingerprint,
    skillsFingerprint,
    workflowsFingerprint,
    sidecarFingerprint,
  ] = await Promise.all([
    fingerprintInputs([promptsSrc], root),
    fingerprintInputs([configSrc], root),
    fingerprintInputs([skillsSrc], root),
    fingerprintInputs([workflowsSrc], root),
    prebuiltSidecarPath
      ? ""
      : fingerprintInputs(resolveSidecarInputs(root), root, resolveRustCompilerIdentity()),
  ]);

  const desktopBinariesDir = resolveStagedBinariesDir(root);
  const sidecarOutfile = path.join(
    desktopBinariesDir,
    resolvePackagedSidecarFilename(platform, arch),
  );
  const sidecarManifestPath = path.join(desktopBinariesDir, SIDECAR_MANIFEST_NAME);
  const sidecarNeedsBuild =
    Boolean(prebuiltSidecarPath) ||
    cache?.platform !== platform ||
    cache?.arch !== arch ||
    cache?.sidecarFingerprint !== sidecarFingerprint ||
    !(await pathExists(sidecarManifestPath)) ||
    !(await pathExists(sidecarOutfile)) ||
    (platform === "win32" && !isNativeWindowsBinary(sidecarOutfile, arch));

  if (sidecarNeedsBuild) {
    await clearDesktopSidecarArtifacts(desktopBinariesDir);
    await fs.mkdir(desktopBinariesDir, { recursive: true });

    const manifest = buildSidecarManifest(platform, arch);
    const runner = buildWindowsRustCommandRunner(rustTarget);
    let builtSidecarPath: string;
    if (prebuiltSidecarPath) {
      if (!(await pathExists(prebuiltSidecarPath))) {
        throw new Error(`Missing prebuilt cowork-server sidecar at ${prebuiltSidecarPath}`);
      }
      builtSidecarPath = prebuiltSidecarPath;
    } else {
      if (platform !== hostPlatform() || arch !== hostArch()) {
        await runner(["rustup", "target", "add", rustTarget], {
          cwd: root,
          env: process.env,
        });
      }

      [builtSidecarPath] = await buildWorkspaceReleaseBinaries(
        root,
        rustTarget,
        ["cowork-server"],
        runner,
      );
    }

    await fs.rm(sidecarOutfile, { force: true });
    await fs.copyFile(builtSidecarPath, sidecarOutfile);
    if (platform !== "win32") {
      await fs.chmod(sidecarOutfile, 0o755);
    }
    if (platform === "darwin" && hostPlatform() === "darwin") {
      await runner(["codesign", "--force", "--sign", "-", sidecarOutfile], {
        cwd: root,
        env: process.env,
      });
    }
    if (platform === "win32" && !isNativeWindowsBinary(sidecarOutfile, arch)) {
      throw new Error(
        `Compiled desktop sidecar is not a native Windows ${arch} executable: ${sidecarOutfile}`,
      );
    }
    console.log(
      `[resources] sidecar: ${prebuiltSidecarPath ? "staged prebuilt" : "rebuilt"} ${path.relative(root, sidecarOutfile)}`,
    );

    await fs.writeFile(sidecarManifestPath, `${JSON.stringify(manifest, null, 2)}\n`);
  } else {
    console.log("[resources] sidecar: cached");
  }

  const promptsDest = path.join(distDir, "prompts");
  const configDest = path.join(distDir, "config");
  const skillsDest = path.join(distDir, "skills");
  const workflowsDest = path.join(distDir, "workflows");

  await Promise.all([
    syncCopiedDir({
      label: "prompts",
      src: promptsSrc,
      dest: promptsDest,
      previousFingerprint: cache?.promptsFingerprint ?? null,
      nextFingerprint: promptsFingerprint,
      excludePaths: PROMPTS_EXCLUDED_PATHS,
    }),
    syncCopiedDir({
      label: "config",
      src: configSrc,
      dest: configDest,
      previousFingerprint: cache?.configFingerprint ?? null,
      nextFingerprint: configFingerprint,
    }),
    syncCopiedDir({
      label: "skills",
      src: skillsSrc,
      dest: skillsDest,
      previousFingerprint: cache?.skillsFingerprint ?? null,
      nextFingerprint: skillsFingerprint,
    }),
    syncCopiedDir({
      label: "workflows",
      src: workflowsSrc,
      dest: workflowsDest,
      previousFingerprint: cache?.workflowsFingerprint ?? null,
      nextFingerprint: workflowsFingerprint,
    }),
  ]);

  await writeCache(cachePath, {
    version: CACHE_VERSION,
    platform,
    arch,
    sidecarFingerprint,
    promptsFingerprint,
    configFingerprint,
    skillsFingerprint,
    workflowsFingerprint,
  });

  await pruneStaleDesktopBinaryArtifacts(desktopBinariesDir);
}

async function pruneStaleDesktopBinaryArtifacts(desktopBinariesDir: string): Promise<void> {
  if (!(await pathExists(desktopBinariesDir))) {
    return;
  }

  const staleNames = new Set([".DS_Store"]);
  const staleSuffixes = [".map", ".map.json", ".tsbuildinfo"];

  let removed = 0;
  const stack: string[] = [desktopBinariesDir];
  while (stack.length > 0) {
    const current = stack.pop()!;
    const entries = await fs.readdir(current, { withFileTypes: true });
    for (const entry of entries) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) {
        stack.push(full);
        continue;
      }
      if (!entry.isFile()) {
        continue;
      }
      if (
        staleNames.has(entry.name) ||
        staleSuffixes.some((suffix) => entry.name.endsWith(suffix))
      ) {
        await fs.rm(full, { force: true });
        removed += 1;
      }
    }
  }

  if (removed > 0) {
    console.log(
      `[resources] desktop binaries: pruned ${removed} stale artifact${removed === 1 ? "" : "s"} (sourcemaps, tsbuildinfo, .DS_Store)`,
    );
  }
}

if (import.meta.main) {
  await main().catch((err) => {
    console.error(err);
    process.exitCode = 1;
  });
}

export const __internal = {
  resolveSidecarInputs,
  resolvePrebuiltSidecarBinary,
  fingerprintInputs,
  clearDesktopSidecarArtifacts,
  pruneStaleDesktopBinaryArtifacts,
};
