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
  validateMinisignPublicKey,
} from "./desktop_rune_release_manifest";

export const REQUIRED_RELEASE_PLATFORM_KEYS: readonly UpdaterPlatformKey[] = [
  ...VALID_UPDATER_PLATFORM_KEYS,
];
export const LEGACY_MAC_FEED_NAME = "latest-mac.yml";
export const LEGACY_WINDOWS_X64_FEED_NAME = "latest.yml";
export const LEGACY_WINDOWS_ARM64_FEED_NAME = "latest-arm64.yml";

const GENERATED_FEED_NAMES = new Set<string>([
  "latest.json",
  LEGACY_MAC_FEED_NAME,
  LEGACY_WINDOWS_X64_FEED_NAME,
  LEGACY_WINDOWS_ARM64_FEED_NAME,
]);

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

export interface LegacyElectronFileEntry {
  url: string;
  sha512: string;
  size: number;
}

export interface LegacyElectronChannelFeed {
  version: string;
  files: LegacyElectronFileEntry[];
  path: string;
  sha512: string;
  releaseDate: string;
}

export interface AssembledReleaseResult {
  version: string;
  tag: string;
  pubDate: string;
  outDir: string;
  latestJsonPath: string | null;
  legacyFeeds: string[];
  assets: string[];
  manifest: LatestJsonManifest | null;
}

export interface VerifyAssembledReleaseResult {
  version: string;
  tag: string;
  dir: string;
  latestJsonPlatforms: UpdaterPlatformKey[];
  legacyFeeds: string[];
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

async function fileExistsAsRegularFile(filePath: string): Promise<boolean> {
  const stat = await fs.stat(filePath).catch(() => null);
  return Boolean(stat?.isFile());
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

function resolveLegacyPayloadNames(version: string) {
  const norm = normalizeSemverVersion(version);
  return {
    macArm64: `Cowork_${norm}_arm64-mac.zip`,
    macX64: `Cowork_${norm}_x64-mac.zip`,
    winX64: `Cowork_${norm}_x64-setup.exe`,
    winArm64: `Cowork_${norm}_arm64-setup.exe`,
  };
}

function stripYamlQuotes(raw: string): string {
  const trimmed = raw.trim();
  const isSingleQuoted = trimmed.startsWith("'") && trimmed.endsWith("'");
  const isDoubleQuoted = trimmed.startsWith('"') && trimmed.endsWith('"');
  return isSingleQuoted || isDoubleQuoted ? trimmed.slice(1, -1) : trimmed;
}

export function serializeLegacyElectronYaml(feed: LegacyElectronChannelFeed): string {
  const lines = [`version: ${feed.version}`, "files:"];
  for (const file of feed.files) {
    lines.push(`  - url: ${file.url}`);
    lines.push(`    sha512: ${file.sha512}`);
    lines.push(`    size: ${file.size}`);
  }
  lines.push(`path: ${feed.path}`);
  lines.push(`sha512: ${feed.sha512}`);
  lines.push(`releaseDate: '${feed.releaseDate}'`);
  return `${lines.join("\n")}\n`;
}

function applyLegacyFileLine(
  line: string,
  current: Partial<LegacyElectronFileEntry> | null,
  flush: () => void,
  feedName: string,
): Partial<LegacyElectronFileEntry> | null {
  const urlMatch = /^\s+-\s+url:\s*(.+)$/.exec(line);
  if (urlMatch?.[1]) {
    flush();
    return { url: stripYamlQuotes(urlMatch[1]) };
  }
  if (!current) return null;
  const shaMatch = /^\s+sha512:\s*(.+)$/.exec(line);
  if (shaMatch?.[1]) {
    current.sha512 = stripYamlQuotes(shaMatch[1]);
    return current;
  }
  const sizeMatch = /^\s+size:\s*(.+)$/.exec(line);
  if (sizeMatch?.[1]) {
    const size = Number(stripYamlQuotes(sizeMatch[1]));
    if (!Number.isInteger(size) || size <= 0) {
      throw new Error(`Invalid file size in ${feedName}: "${sizeMatch[1]}".`);
    }
    current.size = size;
  }
  return current;
}

function parseLegacyFileEntries(
  lines: readonly string[],
  feedName: string,
): LegacyElectronFileEntry[] {
  const entries: LegacyElectronFileEntry[] = [];
  let current: Partial<LegacyElectronFileEntry> | null = null;
  let inFiles = false;

  const flush = () => {
    if (!current) return;
    if (!current.url || !current.sha512 || typeof current.size !== "number") {
      throw new Error(`Malformed file entry in ${feedName}.`);
    }
    entries.push({ url: current.url, sha512: current.sha512, size: current.size });
    current = null;
  };

  for (const line of lines) {
    if (!line.trim() || line.trim().startsWith("#")) continue;
    if (!inFiles) {
      if (/^files:\s*$/.test(line)) inFiles = true;
      continue;
    }
    if (!/^\s/.test(line)) {
      flush();
      inFiles = false;
      continue;
    }
    current = applyLegacyFileLine(line, current, flush, feedName);
  }
  flush();
  return entries;
}

export function parseLegacyElectronYaml(
  rawYaml: string,
  feedName: string,
): LegacyElectronChannelFeed {
  const lines = rawYaml.split(/\r?\n/);
  const scalars: Record<string, string> = {};
  for (const line of lines) {
    const match = /^(version|path|sha512|releaseDate):\s*(.+)$/.exec(line);
    if (match?.[1] && match[2]) {
      scalars[match[1]] = stripYamlQuotes(match[2]);
    }
  }
  const files = parseLegacyFileEntries(lines, feedName);
  if (!scalars.version || !scalars.path || !scalars.sha512 || !scalars.releaseDate) {
    throw new Error(`Missing required top-level fields in ${feedName}.`);
  }
  if (files.length === 0) {
    throw new Error(`${feedName} must declare at least one file entry.`);
  }
  return {
    version: scalars.version,
    files,
    path: scalars.path,
    sha512: scalars.sha512,
    releaseDate: scalars.releaseDate,
  };
}

async function buildLegacyElectronFeed(params: {
  dir: string;
  version: string;
  pubDate: string;
  fileNames: readonly string[];
}): Promise<LegacyElectronChannelFeed> {
  const files: LegacyElectronFileEntry[] = [];
  for (const fileName of params.fileNames) {
    const fullPath = path.join(params.dir, fileName);
    const { sha512, size } = await computeFileSha512AndSize(fullPath);
    if (size === 0) {
      throw new Error(`Legacy Electron handoff payload "${fileName}" is empty.`);
    }
    files.push({ url: fileName, sha512, size });
  }
  const primary = files[0];
  if (!primary) {
    throw new Error("Cannot build legacy Electron feed without at least one file.");
  }
  return {
    version: params.version,
    files,
    path: primary.url,
    sha512: primary.sha512,
    releaseDate: params.pubDate,
  };
}

function selectPresentFiles(entries: ReadonlyArray<readonly [boolean, string]>): string[] {
  return entries.filter(([present]) => present).map(([, name]) => name);
}

function resolveExpectedMacFiles(
  requireComplete: boolean,
  hasMacArm64: boolean,
  hasMacX64: boolean,
  names: { macArm64: string; macX64: string },
): string[] {
  if (requireComplete) {
    return [names.macArm64, names.macX64];
  }
  const present = selectPresentFiles([
    [hasMacArm64, names.macArm64],
    [hasMacX64, names.macX64],
  ]);
  return present.length > 0 ? present : [names.macArm64];
}

async function writeLegacyElectronFeeds(params: {
  outDir: string;
  version: string;
  pubDate: string;
  requireComplete: boolean;
}): Promise<string[]> {
  const { outDir, version, pubDate, requireComplete } = params;
  const names = resolveLegacyPayloadNames(version);
  const [hasMacArm64, hasMacX64, hasWinX64, hasWinArm64] = await Promise.all([
    fileExistsAsRegularFile(path.join(outDir, names.macArm64)),
    fileExistsAsRegularFile(path.join(outDir, names.macX64)),
    fileExistsAsRegularFile(path.join(outDir, names.winX64)),
    fileExistsAsRegularFile(path.join(outDir, names.winArm64)),
  ]);

  if (requireComplete) {
    const missing = selectPresentFiles([
      [!hasMacArm64, names.macArm64],
      [!hasMacX64, names.macX64],
      [!hasWinX64, names.winX64],
      [!hasWinArm64, names.winArm64],
    ]);
    if (missing.length > 0) {
      throw new Error(
        `Missing required legacy Electron handoff payload(s) for complete release: ${missing.join(", ")}.`,
      );
    }
  }

  const written: string[] = [];
  const macFiles = selectPresentFiles([
    [hasMacArm64, names.macArm64],
    [hasMacX64, names.macX64],
  ]);
  const feedSpecs: Array<{ feedName: string; fileNames: string[] }> = [];
  if (macFiles.length > 0) {
    feedSpecs.push({ feedName: LEGACY_MAC_FEED_NAME, fileNames: macFiles });
  }
  if (hasWinX64) {
    feedSpecs.push({ feedName: LEGACY_WINDOWS_X64_FEED_NAME, fileNames: [names.winX64] });
  }
  if (hasWinArm64) {
    feedSpecs.push({ feedName: LEGACY_WINDOWS_ARM64_FEED_NAME, fileNames: [names.winArm64] });
  }

  for (const spec of feedSpecs) {
    const feed = await buildLegacyElectronFeed({
      dir: outDir,
      version,
      pubDate,
      fileNames: spec.fileNames,
    });
    await fs.writeFile(path.join(outDir, spec.feedName), serializeLegacyElectronYaml(feed), "utf8");
    written.push(spec.feedName);
  }
  return written.sort();
}

async function verifyLegacyFeedFileEntry(
  dir: string,
  feedName: string,
  entry: LegacyElectronFileEntry,
): Promise<void> {
  const payloadPath = path.join(dir, entry.url);
  const stat = await fs.stat(payloadPath).catch(() => null);
  if (!stat?.isFile() || stat.size === 0) {
    throw new Error(`${feedName} references missing or empty payload "${entry.url}" in ${dir}.`);
  }
  const actual = await computeFileSha512AndSize(payloadPath);
  if (actual.size !== entry.size) {
    throw new Error(
      `${feedName} size mismatch for "${entry.url}": feed lists ${entry.size} bytes, actual is ${actual.size} bytes.`,
    );
  }
  if (actual.sha512 !== entry.sha512) {
    throw new Error(
      `${feedName} SHA-512 mismatch for "${entry.url}": feed digest does not match file bytes.`,
    );
  }
}

async function verifySingleLegacyElectronFeed(params: {
  dir: string;
  feedName: string;
  version: string;
  expectedFiles: readonly string[];
}): Promise<void> {
  const { dir, feedName, version, expectedFiles } = params;
  const feedPath = path.join(dir, feedName);
  const rawYaml = await fs.readFile(feedPath, "utf8").catch(() => null);
  if (!rawYaml) {
    throw new Error(`Assembled release directory is missing legacy Electron feed: ${feedPath}`);
  }
  const feed = parseLegacyElectronYaml(rawYaml, feedName);
  if (normalizeSemverVersion(feed.version) !== version || feed.version !== version) {
    throw new Error(`${feedName} version "${feed.version}" does not match expected ${version}.`);
  }
  const listedUrls = feed.files.map((item) => item.url);
  if (
    listedUrls.length !== expectedFiles.length ||
    expectedFiles.some((expected, idx) => listedUrls[idx] !== expected)
  ) {
    throw new Error(
      `${feedName} files [${listedUrls.join(", ")}] do not match expected [${expectedFiles.join(", ")}].`,
    );
  }
  const primary = feed.files[0];
  if (!primary || feed.path !== primary.url || feed.sha512 !== primary.sha512) {
    throw new Error(`${feedName} top-level path/sha512 must match files[0].`);
  }
  for (const entry of feed.files) {
    await verifyLegacyFeedFileEntry(dir, feedName, entry);
  }
}

async function verifyLegacyElectronFeeds(params: {
  dir: string;
  version: string;
  requireComplete: boolean;
}): Promise<string[]> {
  const { dir, version, requireComplete } = params;
  const names = resolveLegacyPayloadNames(version);
  const [hasMacArm64, hasMacX64, hasWinX64, hasWinArm64, hasMacFeed, hasWinX64Feed, hasWinArmFeed] =
    await Promise.all([
      fileExistsAsRegularFile(path.join(dir, names.macArm64)),
      fileExistsAsRegularFile(path.join(dir, names.macX64)),
      fileExistsAsRegularFile(path.join(dir, names.winX64)),
      fileExistsAsRegularFile(path.join(dir, names.winArm64)),
      fileExistsAsRegularFile(path.join(dir, LEGACY_MAC_FEED_NAME)),
      fileExistsAsRegularFile(path.join(dir, LEGACY_WINDOWS_X64_FEED_NAME)),
      fileExistsAsRegularFile(path.join(dir, LEGACY_WINDOWS_ARM64_FEED_NAME)),
    ]);

  const verified: string[] = [];
  if (requireComplete || hasMacArm64 || hasMacX64 || hasMacFeed) {
    await verifySingleLegacyElectronFeed({
      dir,
      feedName: LEGACY_MAC_FEED_NAME,
      version,
      expectedFiles: resolveExpectedMacFiles(requireComplete, hasMacArm64, hasMacX64, names),
    });
    verified.push(LEGACY_MAC_FEED_NAME);
  }

  if (requireComplete || hasWinX64 || hasWinX64Feed) {
    await verifySingleLegacyElectronFeed({
      dir,
      feedName: LEGACY_WINDOWS_X64_FEED_NAME,
      version,
      expectedFiles: [names.winX64],
    });
    verified.push(LEGACY_WINDOWS_X64_FEED_NAME);
  }

  if (requireComplete || hasWinArm64 || hasWinArmFeed) {
    await verifySingleLegacyElectronFeed({
      dir,
      feedName: LEGACY_WINDOWS_ARM64_FEED_NAME,
      version,
      expectedFiles: [names.winArm64],
    });
    verified.push(LEGACY_WINDOWS_ARM64_FEED_NAME);
  }

  return verified.sort();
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

function validateSignedSummary(
  key: UpdaterPlatformKey,
  summary: PackageSummaryRecord,
  requireWindowsSign: boolean,
  warn: (message: string) => void,
): void {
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
      throw new Error(`macOS release platform "${key}" is not Apple notarized (notarized=false).`);
    }
    return;
  }
  if (key.startsWith("windows-") && !summary.signedPlatform) {
    if (requireWindowsSign) {
      throw new Error(
        `Windows release platform "${key}" is not Authenticode signed (signedPlatform=false).`,
      );
    }
    warn(
      `::warning::Windows release platform "${key}" is not Authenticode signed (signedPlatform=false); continuing because --require-windows-sign is not set (Minisign updater signing is verified).`,
    );
  }
}

export function validatePackageSummaries(params: {
  summaries: readonly PackageSummaryRecord[];
  version: string;
  requireComplete: boolean;
  requireSigned: boolean;
  requireWindowsSign?: boolean;
  warn?: (message: string) => void;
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
    const requireWindowsSign = params.requireWindowsSign ?? false;
    const warn = params.warn ?? console.warn;
    for (const [key, summary] of byPlatform.entries()) {
      validateSignedSummary(key, summary, requireWindowsSign, warn);
    }
  }
}

async function copyReleaseAssets(artifactsDir: string, outDir: string): Promise<void> {
  const allInputFiles = await listFilesRecursive(artifactsDir);
  const copiedByBasename = new Map<string, { source: string; sha512: string }>();

  for (const srcPath of allInputFiles) {
    const baseName = path.basename(srcPath);
    if (isInternalMetadataFile(baseName) || GENERATED_FEED_NAMES.has(baseName)) {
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
}

async function writeNativeLatestJson(params: {
  artifactsDir: string;
  outDir: string;
  version: string;
  tag: string;
  owner: string;
  repo: string;
  pubDate: string;
  notes?: string;
  requireComplete: boolean;
  requireSigned: boolean;
}): Promise<{ manifest: LatestJsonManifest | null; latestJsonPath: string | null }> {
  const fragments: UpdaterFragment[] = await readFragmentsFromDirectory(params.artifactsDir);
  if (fragments.length === 0) {
    if (params.requireComplete || params.requireSigned) {
      throw new Error(
        `No updater-fragment-*.json files found in ${params.artifactsDir} while requireComplete/requireSigned is enabled.`,
      );
    }
    return { manifest: null, latestJsonPath: null };
  }

  if (params.requireComplete) {
    const presentKeys = new Set(fragments.map((f) => f.platformKey));
    for (const requiredKey of REQUIRED_RELEASE_PLATFORM_KEYS) {
      if (!presentKeys.has(requiredKey)) {
        throw new Error(
          `Missing updater fragment for required platform "${requiredKey}" while assembling ${params.tag}.`,
        );
      }
    }
  }

  const manifest = buildLatestJsonManifest({
    version: params.version,
    tag: params.tag,
    owner: params.owner,
    repo: params.repo,
    notes: params.notes,
    pubDate: params.pubDate,
    fragments,
  });
  const latestJsonPath = path.join(params.outDir, "latest.json");
  await fs.writeFile(latestJsonPath, `${JSON.stringify(manifest, null, 2)}\n`, "utf8");
  return { manifest, latestJsonPath };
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
  requireWindowsSign?: boolean;
  warn?: (message: string) => void;
}): Promise<AssembledReleaseResult> {
  const version = normalizeSemverVersion(params.version);
  const tag = params.tag.trim();
  const owner = (params.owner ?? DEFAULT_GITHUB_OWNER).trim();
  const repo = (params.repo ?? DEFAULT_GITHUB_REPO).trim();
  const pubDate = (params.pubDate ?? new Date().toISOString()).trim();
  const requireComplete = params.requireComplete ?? false;
  const requireSigned = params.requireSigned ?? false;
  const requireWindowsSign = params.requireWindowsSign ?? false;

  assertReleaseTagMatchesVersion(tag, version);

  const artifactsDir = path.resolve(params.artifactsDir);
  const outDir = path.resolve(params.outDir);

  await fs.rm(outDir, { recursive: true, force: true });
  await fs.mkdir(outDir, { recursive: true });

  await copyReleaseAssets(artifactsDir, outDir);

  const summaries = await readPackageSummariesFromDirectory(artifactsDir);
  if (summaries.length > 0 || requireComplete || requireSigned) {
    validatePackageSummaries({
      summaries,
      version,
      requireComplete,
      requireSigned,
      requireWindowsSign,
      warn: params.warn,
    });
  }

  const { manifest, latestJsonPath } = await writeNativeLatestJson({
    artifactsDir,
    outDir,
    version,
    tag,
    owner,
    repo,
    pubDate,
    notes: params.notes,
    requireComplete,
    requireSigned,
  });

  const legacyFeeds = await writeLegacyElectronFeeds({
    outDir,
    version,
    pubDate,
    requireComplete,
  });

  if (requireComplete || latestJsonPath) {
    await verifyAssembledReleaseDir({
      dir: outDir,
      version,
      tag,
      owner,
      repo,
      requireComplete,
    });
  } else if (legacyFeeds.length > 0) {
    await verifyLegacyElectronFeeds({
      dir: outDir,
      version,
      requireComplete: false,
    });
  }

  const finalAssets = (await fs.readdir(outDir)).sort();
  return {
    version,
    tag,
    pubDate,
    outDir,
    latestJsonPath,
    legacyFeeds,
    assets: finalAssets,
    manifest,
  };
}

async function verifyNativePlatformEntry(params: {
  dir: string;
  platformKey: UpdaterPlatformKey;
  entry: { url: string; signature: string };
  owner: string;
  repo: string;
  tag: string;
}): Promise<void> {
  const { dir, platformKey, entry, owner, repo, tag } = params;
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
}

async function verifyNativeLatestJsonFeed(params: {
  dir: string;
  version: string;
  tag: string;
  owner: string;
  repo: string;
  requireComplete: boolean;
}): Promise<UpdaterPlatformKey[]> {
  const { dir, version, tag, owner, repo, requireComplete } = params;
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
    await verifyNativePlatformEntry({ dir, platformKey, entry, owner, repo, tag });
    verifiedPlatforms.push(platformKey);
  }
  return verifiedPlatforms;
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

  const latestJsonPlatforms = await verifyNativeLatestJsonFeed({
    dir,
    version,
    tag,
    owner,
    repo,
    requireComplete,
  });
  const legacyFeeds = await verifyLegacyElectronFeeds({ dir, version, requireComplete });

  return {
    version,
    tag,
    dir,
    latestJsonPlatforms,
    legacyFeeds,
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

function runCheckVersion(args: readonly string[]): void {
  const version = getFlagValue(args, "--version");
  const tag = getFlagValue(args, "--tag");
  const pubkey = getFlagValue(args, "--pubkey") ?? process.env.COWORK_UPDATER_PUBKEY?.trim();
  if (!version) throw new Error("Missing required --version <semver>.");
  if (tag) {
    assertReleaseTagMatchesVersion(tag, version);
  }
  if (pubkey) {
    validateMinisignPublicKey(pubkey);
  }
  console.log(`[assemble-release] Version ${normalizeSemverVersion(version)} is valid.`);
}

function runCheckPubkey(args: readonly string[]): void {
  const pubkey = getFlagValue(args, "--pubkey") ?? process.env.COWORK_UPDATER_PUBKEY?.trim();
  if (!pubkey) {
    throw new Error("Missing required --pubkey <minisign-pubkey> (or COWORK_UPDATER_PUBKEY env).");
  }
  validateMinisignPublicKey(pubkey);
  console.log("[assemble-release] Minisign updater public key is valid.");
}

async function runAssemble(args: readonly string[]): Promise<void> {
  const artifactsDir = getFlagValue(args, "--artifacts-dir");
  const outDir = getFlagValue(args, "--out-dir");
  const version = getFlagValue(args, "--version");
  const tag = getFlagValue(args, "--tag");
  if (!artifactsDir) throw new Error("Missing required --artifacts-dir <dir>.");
  if (!outDir) throw new Error("Missing required --out-dir <dir>.");
  if (!version) throw new Error("Missing required --version <semver>.");
  if (!tag) throw new Error("Missing required --tag <tag>.");

  const result = await assembleRuneRelease({
    artifactsDir,
    outDir,
    version,
    tag,
    owner: getFlagValue(args, "--owner"),
    repo: getFlagValue(args, "--repo"),
    pubDate: getFlagValue(args, "--pub-date"),
    notes: getFlagValue(args, "--notes"),
    requireComplete: args.includes("--require-complete"),
    requireSigned: args.includes("--require-signed"),
    requireWindowsSign: args.includes("--require-windows-sign"),
  });
  console.log(
    `[assemble-release] Assembled ${result.tag} (v${result.version}) into ${result.outDir}: ${result.assets.length} asset(s), legacyFeeds=[${result.legacyFeeds.join(", ")}]`,
  );
}

async function runVerify(args: readonly string[]): Promise<void> {
  const dir = getFlagValue(args, "--dir");
  const version = getFlagValue(args, "--version");
  const tag = getFlagValue(args, "--tag");
  if (!dir) throw new Error("Missing required --dir <dir>.");
  if (!version) throw new Error("Missing required --version <semver>.");
  if (!tag) throw new Error("Missing required --tag <tag>.");

  const result = await verifyAssembledReleaseDir({
    dir,
    version,
    tag,
    owner: getFlagValue(args, "--owner"),
    repo: getFlagValue(args, "--repo"),
    requireComplete: !args.includes("--allow-partial"),
  });
  console.log(
    `[assemble-release] Verified ${result.tag} (v${result.version}): platforms=[${result.latestJsonPlatforms.join(", ")}], legacyFeeds=[${result.legacyFeeds.join(", ")}]`,
  );
}

async function main() {
  const args = process.argv.slice(2);
  const subcommand = args[0];

  if (!subcommand || subcommand === "--help" || subcommand === "-h") {
    console.log(
      [
        "Usage:",
        "  bun scripts/assemble_rune_release.ts assemble --artifacts-dir <dir> --out-dir <dir> --version <semver> --tag <tag> [--owner <owner>] [--repo <repo>] [--pub-date <iso8601>] [--require-complete] [--require-signed] [--require-windows-sign]",
        "  bun scripts/assemble_rune_release.ts verify --dir <dir> --version <semver> --tag <tag> [--owner <owner>] [--repo <repo>] [--allow-partial]",
        "  bun scripts/assemble_rune_release.ts check-version --version <semver> [--tag <tag>] [--pubkey <minisign-pubkey>]",
        "  bun scripts/assemble_rune_release.ts check-pubkey [--pubkey <minisign-pubkey>]",
      ].join("\n"),
    );
    return;
  }

  if (subcommand === "check-version") {
    runCheckVersion(args);
    return;
  }
  if (subcommand === "check-pubkey") {
    runCheckPubkey(args);
    return;
  }
  if (subcommand === "assemble") {
    await runAssemble(args);
    return;
  }
  if (subcommand === "verify") {
    await runVerify(args);
    return;
  }

  throw new Error(
    `Unknown subcommand "${subcommand}". Expected "assemble", "verify", "check-version", or "check-pubkey".`,
  );
}

if (import.meta.main) {
  await main().catch((err) => {
    console.error(err instanceof Error ? err.message : String(err));
    process.exit(1);
  });
}
