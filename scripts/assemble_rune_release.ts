import { createHash } from "node:crypto";
import fs from "node:fs/promises";
import path from "node:path";

import {
  buildLatestJsonManifest,
  buildReleaseDownloadUrl,
  DEFAULT_GITHUB_OWNER,
  DEFAULT_GITHUB_REPO,
  type LatestJsonManifest,
  normalizeSemverVersion,
  readFragmentsFromDirectory,
  type UpdaterFragment,
  type UpdaterPlatformKey,
  VALID_UPDATER_PLATFORM_KEYS,
  validateLatestJsonManifest,
} from "./desktop_rune_release_manifest";
export const REQUIRED_RELEASE_PLATFORM_KEYS: readonly UpdaterPlatformKey[] = [
  ...VALID_UPDATER_PLATFORM_KEYS,
];
export interface PackageSummaryRecord {
  platformKey: UpdaterPlatformKey;
  rustTarget?: string;
  version: string;
  signedPlatform: boolean;
  notarized: boolean;
  signedUpdater: boolean;
  artifacts: string[];
  updaterFragment?: string | null;
}

export interface AssembledReleaseResult {
  version: string;
  tag: string;
  pubDate: string;
  outDir: string;
  latestJsonPath: string | null;
  assets: string[];
  manifest: LatestJsonManifest | null;
}

export interface VerifyAssembledReleaseResult {
  version: string;
  tag: string;
  dir: string;
  latestJsonPlatforms: UpdaterPlatformKey[];
}

export function parseVersionFromReleaseTag(tag: string): string {
  const trimmed = tag.trim();
  if (!trimmed) {
    throw new Error("Release tag must not be empty.");
  }
  let rawVersion: string;
  if (trimmed.startsWith("desktop-rune-v")) {
    rawVersion = trimmed.slice("desktop-rune-v".length);
  } else if (trimmed.startsWith("v")) {
    rawVersion = trimmed.slice(1);
  } else {
    throw new Error(
      `Unsupported desktop release tag "${tag}". Expected "v<semver>" or "desktop-rune-v<semver>".`,
    );
  }
  return normalizeSemverVersion(rawVersion);
}

export function assertReleaseTagMatchesVersion(tag: string, version: string): void {
  const expectedVersion = normalizeSemverVersion(version);
  const tagVersion = parseVersionFromReleaseTag(tag);
  if (tagVersion !== expectedVersion) {
    throw new Error(
      `Release tag "${tag}" encodes version ${tagVersion}, which does not match release version ${expectedVersion}.`,
    );
  }
}

async function listFilesRecursive(dir: string): Promise<string[]> {
  const results: string[] = [];
  const entries = await fs.readdir(dir, { withFileTypes: true });
  for (const entry of entries) {
    const fullPath = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...(await listFilesRecursive(fullPath)));
    } else if (entry.isFile()) {
      results.push(fullPath);
    }
  }
  return results.sort();
}

async function computeFileSha512AndSize(
  filePath: string,
): Promise<{ sha512: string; size: number }> {
  const bytes = await fs.readFile(filePath);
  return {
    sha512: createHash("sha512").update(bytes).digest("base64"),
    size: bytes.length,
  };
}

function isInternalMetadataFile(baseName: string): boolean {
  return (
    (baseName.startsWith("updater-fragment-") && baseName.endsWith(".json")) ||
    (baseName.startsWith("package-summary-") && baseName.endsWith(".json"))
  );
}

export async function readPackageSummariesFromDirectory(
  dir: string,
): Promise<PackageSummaryRecord[]> {
  const allFiles = await listFilesRecursive(dir);
  const summaries: PackageSummaryRecord[] = [];
  const seen = new Set<string>();

  for (const file of allFiles) {
    const base = path.basename(file);
    if (!base.startsWith("package-summary-") || !base.endsWith(".json")) {
      continue;
    }
    const raw = JSON.parse(await fs.readFile(file, "utf8")) as Partial<PackageSummaryRecord>;
    if (
      typeof raw.platformKey !== "string" ||
      typeof raw.version !== "string" ||
      typeof raw.signedPlatform !== "boolean" ||
      typeof raw.notarized !== "boolean" ||
      typeof raw.signedUpdater !== "boolean" ||
      !Array.isArray(raw.artifacts)
    ) {
      throw new Error(`Malformed package summary file: ${file}`);
    }
    if (seen.has(raw.platformKey)) {
      throw new Error(`Duplicate package summary for platform ${raw.platformKey}: ${file}`);
    }
    seen.add(raw.platformKey);
    summaries.push(raw as PackageSummaryRecord);
  }
  return summaries;
}

export function validatePackageSummaries(params: {
  summaries: readonly PackageSummaryRecord[];
  version: string;
  requireComplete: boolean;
  requireSigned: boolean;
}): void {
  const expectedVersion = normalizeSemverVersion(params.version);
  const byPlatform = new Map<UpdaterPlatformKey, PackageSummaryRecord>();

  for (const summary of params.summaries) {
    const summaryVersion = normalizeSemverVersion(summary.version);
    if (summaryVersion !== expectedVersion) {
      throw new Error(
        `Package summary for ${summary.platformKey} reports version ${summaryVersion}, expected ${expectedVersion}.`,
      );
    }
    byPlatform.set(summary.platformKey, summary);
  }

  if (params.requireComplete) {
    for (const key of REQUIRED_RELEASE_PLATFORM_KEYS) {
      if (!byPlatform.has(key)) {
        throw new Error(
          `Missing package-summary-${key}.json for required release platform "${key}".`,
        );
      }
    }
  }

  if (params.requireSigned) {
    if (byPlatform.size === 0) {
      throw new Error("requireSigned=true requires package-summary-*.json signing attestations.");
    }
    for (const [key, summary] of byPlatform.entries()) {
      if (!summary.signedUpdater) {
        throw new Error(
          `Release platform "${key}" did not produce a Minisign-signed updater payload (signedUpdater=false).`,
        );
      }
      if (key.startsWith("macos-")) {
        if (!summary.signedPlatform) {
          throw new Error(
            `macOS release platform "${key}" is not Developer ID codesigned (signedPlatform=false).`,
          );
        }
        if (!summary.notarized) {
          throw new Error(
            `macOS release platform "${key}" is not Apple notarized (notarized=false).`,
          );
        }
      } else if (key.startsWith("windows-")) {
        if (!summary.signedPlatform) {
          throw new Error(
            `Windows release platform "${key}" is not Authenticode signed (signedPlatform=false).`,
          );
        }
      }
    }
  }
}

export async function assembleRuneRelease(params: {
  artifactsDir: string;
  outDir: string;
  version: string;
  tag: string;
  owner?: string;
  repo?: string;
  pubDate?: string;
  notes?: string;
  requireComplete?: boolean;
  requireSigned?: boolean;
}): Promise<AssembledReleaseResult> {
  const version = normalizeSemverVersion(params.version);
  const tag = params.tag.trim();
  const owner = (params.owner ?? DEFAULT_GITHUB_OWNER).trim();
  const repo = (params.repo ?? DEFAULT_GITHUB_REPO).trim();
  const pubDate = (params.pubDate ?? new Date().toISOString()).trim();
  const requireComplete = params.requireComplete ?? false;
  const requireSigned = params.requireSigned ?? false;

  assertReleaseTagMatchesVersion(tag, version);

  const artifactsDir = path.resolve(params.artifactsDir);
  const outDir = path.resolve(params.outDir);

  await fs.rm(outDir, { recursive: true, force: true });
  await fs.mkdir(outDir, { recursive: true });

  const allInputFiles = await listFilesRecursive(artifactsDir);
  const copiedByBasename = new Map<string, { source: string; sha512: string }>();

  for (const srcPath of allInputFiles) {
    const baseName = path.basename(srcPath);
    if (isInternalMetadataFile(baseName) || baseName === "latest.json") {
      continue;
    }
    const destPath = path.join(outDir, baseName);
    const { sha512 } = await computeFileSha512AndSize(srcPath);
    const existing = copiedByBasename.get(baseName);
    if (existing) {
      if (existing.sha512 !== sha512) {
        throw new Error(
          `Conflicting duplicate release asset "${baseName}" from ${existing.source} and ${srcPath}.`,
        );
      }
      continue;
    }
    await fs.copyFile(srcPath, destPath);
    copiedByBasename.set(baseName, { source: srcPath, sha512 });
  }

  const summaries = await readPackageSummariesFromDirectory(artifactsDir);
  if (summaries.length > 0 || requireComplete || requireSigned) {
    validatePackageSummaries({
      summaries,
      version,
      requireComplete,
      requireSigned,
    });
  }

  const fragments: UpdaterFragment[] = await readFragmentsFromDirectory(artifactsDir);
  let manifest: LatestJsonManifest | null = null;
  let latestJsonPath: string | null = null;
  if (fragments.length > 0) {
    if (requireComplete) {
      const presentKeys = new Set(fragments.map((f) => f.platformKey));
      for (const requiredKey of REQUIRED_RELEASE_PLATFORM_KEYS) {
        if (!presentKeys.has(requiredKey)) {
          throw new Error(
            `Missing updater fragment for required platform "${requiredKey}" while assembling ${tag}.`,
          );
        }
      }
    }
    manifest = buildLatestJsonManifest({
      version,
      tag,
      owner,
      repo,
      notes: params.notes,
      pubDate,
      fragments,
    });
    latestJsonPath = path.join(outDir, "latest.json");
    await fs.writeFile(latestJsonPath, `${JSON.stringify(manifest, null, 2)}\n`, "utf8");
  } else if (requireComplete || requireSigned) {
    throw new Error(
      `No updater-fragment-*.json files found in ${artifactsDir} while requireComplete/requireSigned is enabled.`,
    );
  }

  if (requireComplete || latestJsonPath) {
    await verifyAssembledReleaseDir({
      dir: outDir,
      version,
      tag,
      owner,
      repo,
      requireComplete,
    });
  }

  const finalAssets = (await fs.readdir(outDir)).sort();
  return {
    version,
    tag,
    pubDate,
    outDir,
    latestJsonPath,
    assets: finalAssets,
    manifest,
  };
}

export async function verifyAssembledReleaseDir(params: {
  dir: string;
  version: string;
  tag: string;
  owner?: string;
  repo?: string;
  requireComplete?: boolean;
}): Promise<VerifyAssembledReleaseResult> {
  const dir = path.resolve(params.dir);
  const version = normalizeSemverVersion(params.version);
  const tag = params.tag.trim();
  const owner = (params.owner ?? DEFAULT_GITHUB_OWNER).trim();
  const repo = (params.repo ?? DEFAULT_GITHUB_REPO).trim();
  const requireComplete = params.requireComplete ?? true;

  assertReleaseTagMatchesVersion(tag, version);

  // 1. Verify native Rune feed (`latest.json`) and its referenced payloads + `.sig` files.
  const latestJsonPath = path.join(dir, "latest.json");
  const latestJsonRaw = await fs.readFile(latestJsonPath, "utf8").catch(() => null);
  if (!latestJsonRaw) {
    throw new Error(`Assembled release directory is missing native feed: ${latestJsonPath}`);
  }
  const latestJson = JSON.parse(latestJsonRaw) as LatestJsonManifest;
  validateLatestJsonManifest(latestJson);
  if (normalizeSemverVersion(latestJson.version) !== version) {
    throw new Error(
      `latest.json version "${latestJson.version}" does not match expected version ${version}.`,
    );
  }

  const expectedPlatforms = requireComplete
    ? REQUIRED_RELEASE_PLATFORM_KEYS
    : (Object.keys(latestJson.platforms) as UpdaterPlatformKey[]);
  const verifiedPlatforms: UpdaterPlatformKey[] = [];

  for (const platformKey of expectedPlatforms) {
    const entry = latestJson.platforms[platformKey];
    if (!entry) {
      throw new Error(`latest.json is missing required platform "${platformKey}".`);
    }
    const parsedUrl = new URL(entry.url);
    const fileName = decodeURIComponent(parsedUrl.pathname.split("/").pop() ?? "");
    const expectedUrl = buildReleaseDownloadUrl({ owner, repo, tag, fileName });
    if (entry.url !== expectedUrl) {
      throw new Error(
        `latest.json URL for "${platformKey}" (${entry.url}) does not resolve to release tag "${tag}" (expected ${expectedUrl}).`,
      );
    }

    const payloadPath = path.join(dir, fileName);
    const payloadStat = await fs.stat(payloadPath).catch(() => null);
    if (!payloadStat?.isFile() || payloadStat.size === 0) {
      throw new Error(
        `latest.json references payload "${fileName}" for "${platformKey}", which is missing or empty in ${dir}.`,
      );
    }

    const sigPath = `${payloadPath}.sig`;
    const sigRaw = await fs.readFile(sigPath, "utf8").catch(() => null);
    if (!sigRaw?.trim()) {
      throw new Error(
        `Missing Minisign signature file "${fileName}.sig" alongside payload for "${platformKey}".`,
      );
    }
    if (sigRaw.trim() !== entry.signature.trim()) {
      throw new Error(
        `Minisign signature mismatch between latest.json and "${fileName}.sig" for "${platformKey}".`,
      );
    }
    verifiedPlatforms.push(platformKey);
  }

  return {
    version,
    tag,
    dir,
    latestJsonPlatforms: verifiedPlatforms,
  };
}

function getFlagValue(argv: readonly string[], flag: string): string | undefined {
  const idx = argv.indexOf(flag);
  if (idx !== -1 && idx + 1 < argv.length) {
    return argv[idx + 1];
  }
  const prefix = `${flag}=`;
  const eq = argv.find((arg) => arg.startsWith(prefix));
  return eq ? eq.slice(prefix.length) : undefined;
}

async function main() {
  const args = process.argv.slice(2);
  const subcommand = args[0];

  if (!subcommand || subcommand === "--help" || subcommand === "-h") {
    console.log(
      [
        "Usage:",
        "  bun scripts/assemble_rune_release.ts assemble --artifacts-dir <dir> --out-dir <dir> --version <semver> --tag <tag> [--owner <owner>] [--repo <repo>] [--pub-date <iso8601>] [--require-complete] [--require-signed]",
        "  bun scripts/assemble_rune_release.ts verify --dir <dir> --version <semver> --tag <tag> [--owner <owner>] [--repo <repo>] [--allow-partial]",
        "  bun scripts/assemble_rune_release.ts check-version --version <semver> [--tag <tag>]",
      ].join("\n"),
    );
    return;
  }

  if (subcommand === "check-version") {
    const version = getFlagValue(args, "--version");
    const tag = getFlagValue(args, "--tag");
    if (!version) throw new Error("Missing required --version <semver>.");
    if (tag) {
      assertReleaseTagMatchesVersion(tag, version);
    }
    console.log(`[assemble-release] Version ${normalizeSemverVersion(version)} is valid.`);
    return;
  }

  if (subcommand === "assemble") {
    const artifactsDir = getFlagValue(args, "--artifacts-dir");
    const outDir = getFlagValue(args, "--out-dir");
    const version = getFlagValue(args, "--version");
    const tag = getFlagValue(args, "--tag");
    const owner = getFlagValue(args, "--owner");
    const repo = getFlagValue(args, "--repo");
    const pubDate = getFlagValue(args, "--pub-date");
    const notes = getFlagValue(args, "--notes");
    const requireComplete = args.includes("--require-complete");
    const requireSigned = args.includes("--require-signed");

    if (!artifactsDir) throw new Error("Missing required --artifacts-dir <dir>.");
    if (!outDir) throw new Error("Missing required --out-dir <dir>.");
    if (!version) throw new Error("Missing required --version <semver>.");
    if (!tag) throw new Error("Missing required --tag <tag>.");

    const result = await assembleRuneRelease({
      artifactsDir,
      outDir,
      version,
      tag,
      owner,
      repo,
      pubDate,
      notes,
      requireComplete,
      requireSigned,
    });
    console.log(
      `[assemble-release] Assembled ${result.tag} (v${result.version}) into ${result.outDir}: ${result.assets.length} asset(s)`,
    );
    return;
  }

  if (subcommand === "verify") {
    const dir = getFlagValue(args, "--dir");
    const version = getFlagValue(args, "--version");
    const tag = getFlagValue(args, "--tag");
    const owner = getFlagValue(args, "--owner");
    const repo = getFlagValue(args, "--repo");
    const requireComplete = !args.includes("--allow-partial");

    if (!dir) throw new Error("Missing required --dir <dir>.");
    if (!version) throw new Error("Missing required --version <semver>.");
    if (!tag) throw new Error("Missing required --tag <tag>.");

    const result = await verifyAssembledReleaseDir({
      dir,
      version,
      tag,
      owner,
      repo,
      requireComplete,
    });
    console.log(
      `[assemble-release] Verified ${result.tag} (v${result.version}): platforms=[${result.latestJsonPlatforms.join(", ")}]`,
    );
    return;
  }

  throw new Error(
    `Unknown subcommand "${subcommand}". Expected "assemble", "verify", or "check-version".`,
  );
}

if (import.meta.main) {
  await main().catch((err) => {
    console.error(err instanceof Error ? err.message : String(err));
    process.exit(1);
  });
}
