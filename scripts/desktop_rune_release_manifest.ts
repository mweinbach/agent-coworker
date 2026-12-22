/**
 * Desktop self-updater release metadata shared by the packaging and assembly scripts.
 *
 * Each platform packaging job writes an `updater-fragment-<platformKey>.json` listing the update
 * payloads it produced (target key, file name, size, SHA-256). The release assembly step hands
 * every fragment to `cowork-release manifest` (`crates/cowork-release`), which writes the signed
 * `schema: 1` `latest.json` that `rune-update` reads; `cowork-release verify` checks it.
 */
import { createHash } from "node:crypto";
import fsSync from "node:fs";
import fs from "node:fs/promises";
import path from "node:path";

import { hostPlatform } from "../src/platform/host";
import { runCommand } from "./releaseBuildUtils";

export const DEFAULT_GITHUB_OWNER = "mweinbach";
export const DEFAULT_GITHUB_REPO = "agent-coworker";

export const VALID_UPDATER_PLATFORM_KEYS = [
  "macos-aarch64",
  "macos-x86_64",
  "windows-x86_64",
  "windows-aarch64",
  "linux-x86_64",
  "linux-aarch64",
] as const;

export type UpdaterPlatformKey = (typeof VALID_UPDATER_PLATFORM_KEYS)[number];

/**
 * The `rune-update` target keys each packaging job publishes. The desktop app's OS backends look
 * these exact strings up in `latest.json`, so they must not change without a matching app change.
 */
export const UPDATER_TARGET_KEYS_BY_PLATFORM: Readonly<
  Record<UpdaterPlatformKey, readonly string[]>
> = {
  "macos-aarch64": ["darwin-aarch64"],
  "macos-x86_64": ["darwin-x86_64"],
  "windows-x86_64": ["windows-x86_64"],
  "windows-aarch64": ["windows-aarch64"],
  "linux-x86_64": ["linux-x86_64-appimage", "linux-x86_64-deb"],
  "linux-aarch64": ["linux-aarch64-appimage", "linux-aarch64-deb"],
};

/** Every target key a complete release must carry. */
export const REQUIRED_UPDATER_TARGET_KEYS: readonly string[] = VALID_UPDATER_PLATFORM_KEYS.flatMap(
  (key) => UPDATER_TARGET_KEYS_BY_PLATFORM[key],
);

export interface UpdaterFragmentTarget {
  targetKey: string;
  fileName: string;
  size: number;
  sha256: string;
}

export interface UpdaterFragment {
  platformKey: UpdaterPlatformKey;
  version: string;
  targets: UpdaterFragmentTarget[];
}

export interface BuildReleaseUrlParams {
  owner?: string;
  repo?: string;
  tag: string;
  fileName: string;
}

const VALID_PLATFORM_KEY_SET = new Set<string>(VALID_UPDATER_PLATFORM_KEYS);
const SEMVER_RE = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;
const SHA256_HEX_RE = /^[0-9a-f]{64}$/;
const BASE64_RE = /^[A-Za-z0-9+/]+={0,2}$/;
const ED25519_PUBLIC_KEY_BYTES = 32;
const MINISIGN_PUBLIC_KEY_BYTES = 42;
const MINISIGN_ED_ALG_0 = 0x45; // 'E'
const MINISIGN_ED_ALG_1 = 0x64; // 'd'

function decodeStrictBase64(value: string): Buffer | null {
  const compact = value.trim();
  if (!compact || compact.length % 4 !== 0 || !BASE64_RE.test(compact)) {
    return null;
  }
  const buf = Buffer.from(compact, "base64");
  return buf.toString("base64") === compact ? buf : null;
}

/**
 * Validates a `rune-update` Ed25519 public key, mirroring
 * `crates/cowork-desktop/src/native/updater.rs::decode_public_key` (standard base64, 32 bytes).
 */
export function validateEd25519PublicKey(raw: string): void {
  const trimmed = raw.trim();
  if (!trimmed) {
    throw new Error(
      "COWORK_UPDATER_PUBKEY is empty. Generate an Ed25519 keypair with `cargo run -p cowork-release -- keygen`.",
    );
  }
  const decoded = decodeStrictBase64(trimmed);
  if (decoded?.length === ED25519_PUBLIC_KEY_BYTES) {
    return;
  }
  const looksLikeMinisign =
    trimmed.startsWith("untrusted comment:") ||
    Boolean(
      decoded &&
        decoded.length === MINISIGN_PUBLIC_KEY_BYTES &&
        decoded[0] === MINISIGN_ED_ALG_0 &&
        decoded[1] === MINISIGN_ED_ALG_1,
    );
  if (looksLikeMinisign) {
    throw new Error(
      "Invalid COWORK_UPDATER_PUBKEY: received a legacy Minisign public key instead of a base64 32-byte Ed25519 public key. Generate one with `cargo run -p cowork-release -- keygen`.",
    );
  }
  throw new Error(
    "COWORK_UPDATER_PUBKEY must be a base64 Ed25519 public key (32 bytes), as printed by `cowork-release keygen`.",
  );
}

export function normalizeSemverVersion(raw: string): string {
  const trimmed = raw.trim().replace(/^v/i, "");
  if (!SEMVER_RE.test(trimmed)) {
    throw new Error(`Invalid semantic version "${raw}". Expected MAJOR.MINOR.PATCH[-pre][+build].`);
  }
  return trimmed;
}

export function buildReleaseDownloadUrl(params: BuildReleaseUrlParams): string {
  const owner = (params.owner ?? DEFAULT_GITHUB_OWNER).trim();
  const repo = (params.repo ?? DEFAULT_GITHUB_REPO).trim();
  const tag = params.tag.trim();
  const fileName = params.fileName.trim();
  if (!owner || !repo || !tag || !fileName) {
    throw new Error("GitHub release URL requires non-empty owner, repo, tag, and fileName.");
  }
  return `https://github.com/${encodeURIComponent(owner)}/${encodeURIComponent(repo)}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(fileName)}`;
}

/** Same rule `cowork-release` applies: one plain path segment. */
function isSafeFileName(name: string): boolean {
  return (
    name.length > 0 &&
    name !== "." &&
    name !== ".." &&
    !/[/\\]/.test(name) &&
    ![...name].some((ch) => {
      const code = ch.codePointAt(0) ?? 0;
      return code < 0x20 || (code >= 0x7f && code <= 0x9f);
    })
  );
}

/** Streams a payload file and returns its byte size and lowercase hex SHA-256. */
export async function hashUpdaterPayload(
  filePath: string,
): Promise<{ size: number; sha256: string }> {
  const hash = createHash("sha256");
  let size = 0;
  for await (const chunk of fsSync.createReadStream(filePath)) {
    const buf = chunk as Buffer;
    size += buf.length;
    hash.update(buf);
  }
  return { size, sha256: hash.digest("hex") };
}

/** Throws unless the fragment is well formed and only names its platform's target keys. */
export function validateUpdaterFragment(fragment: UpdaterFragment, source = "fragment"): void {
  if (!VALID_PLATFORM_KEY_SET.has(fragment.platformKey)) {
    throw new Error(`Unsupported updater platform key "${fragment.platformKey}" in ${source}.`);
  }
  normalizeSemverVersion(fragment.version);
  if (!Array.isArray(fragment.targets) || fragment.targets.length === 0) {
    throw new Error(`Updater fragment for ${fragment.platformKey} lists no targets (${source}).`);
  }
  const allowed = new Set(UPDATER_TARGET_KEYS_BY_PLATFORM[fragment.platformKey]);
  const seen = new Set<string>();
  for (const target of fragment.targets) {
    if (!allowed.has(target.targetKey)) {
      throw new Error(
        `Updater target "${target.targetKey}" is not valid for ${fragment.platformKey} (expected one of ${[...allowed].join(", ")}).`,
      );
    }
    if (seen.has(target.targetKey)) {
      throw new Error(`Duplicate updater target "${target.targetKey}" in ${source}.`);
    }
    seen.add(target.targetKey);
    if (!isSafeFileName(target.fileName)) {
      throw new Error(`Updater target "${target.targetKey}" has an unsafe file name.`);
    }
    if (!Number.isSafeInteger(target.size) || target.size <= 0) {
      throw new Error(`Updater target "${target.targetKey}" has an invalid size ${target.size}.`);
    }
    if (!SHA256_HEX_RE.test(target.sha256)) {
      throw new Error(
        `Updater target "${target.targetKey}" sha256 must be 64 lowercase hex characters.`,
      );
    }
  }
}

/** Hashes each payload file and returns the fragment for one platform's packaging job. */
export async function buildUpdaterFragment(params: {
  platformKey: UpdaterPlatformKey;
  version: string;
  payloads: ReadonlyArray<{ targetKey: string; filePath: string }>;
}): Promise<UpdaterFragment> {
  const targets: UpdaterFragmentTarget[] = [];
  for (const payload of params.payloads) {
    const { size, sha256 } = await hashUpdaterPayload(payload.filePath);
    targets.push({
      targetKey: payload.targetKey,
      fileName: path.basename(payload.filePath),
      size,
      sha256,
    });
  }
  const fragment: UpdaterFragment = {
    platformKey: params.platformKey,
    version: normalizeSemverVersion(params.version),
    targets,
  };
  validateUpdaterFragment(fragment);
  return fragment;
}

export function updaterFragmentFileName(platformKey: UpdaterPlatformKey): string {
  return `updater-fragment-${platformKey}.json`;
}

async function collectFragmentFilesRecursive(dir: string): Promise<string[]> {
  const results: string[] = [];
  const entries = await fs.readdir(dir, { withFileTypes: true });
  for (const entry of entries) {
    const fullPath = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...(await collectFragmentFilesRecursive(fullPath)));
    } else if (
      entry.isFile() &&
      entry.name.startsWith("updater-fragment-") &&
      entry.name.endsWith(".json")
    ) {
      results.push(fullPath);
    }
  }
  return results.sort();
}

/** Reads and validates every `updater-fragment-*.json` under `dir` (recursively). */
export async function readFragmentsFromDirectory(dir: string): Promise<UpdaterFragment[]> {
  const files = await collectFragmentFilesRecursive(dir);
  const fragments: UpdaterFragment[] = [];
  const platforms = new Set<string>();
  for (const file of files) {
    const raw = JSON.parse(await fs.readFile(file, "utf8")) as Partial<UpdaterFragment>;
    if (
      typeof raw.platformKey !== "string" ||
      typeof raw.version !== "string" ||
      !Array.isArray(raw.targets) ||
      !raw.targets.every(
        (t) =>
          t &&
          typeof t.targetKey === "string" &&
          typeof t.fileName === "string" &&
          typeof t.size === "number" &&
          typeof t.sha256 === "string",
      )
    ) {
      throw new Error(`Malformed updater fragment file: ${file}`);
    }
    const fragment: UpdaterFragment = {
      platformKey: raw.platformKey as UpdaterPlatformKey,
      version: raw.version,
      targets: raw.targets.map((t) => ({
        targetKey: t.targetKey,
        fileName: t.fileName,
        size: t.size,
        sha256: t.sha256,
      })),
    };
    validateUpdaterFragment(fragment, file);
    if (platforms.has(fragment.platformKey)) {
      throw new Error(`Duplicate updater fragment for ${fragment.platformKey}: ${file}`);
    }
    platforms.add(fragment.platformKey);
    fragments.push(fragment);
  }
  return fragments;
}

/** Runs one `cowork-release` subcommand (`args` excludes the binary). */
export type CoworkReleaseRunner = (
  args: readonly string[],
  options?: { env?: NodeJS.ProcessEnv },
) => Promise<void>;

/** Env vars a `cargo build` of the release tool must never see. */
const RELEASE_SECRET_ENV_KEYS = ["COWORK_UPDATER_SIGNING_KEY"] as const;

function withoutReleaseSecrets(env: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  const out = { ...env };
  for (const key of RELEASE_SECRET_ENV_KEYS) {
    delete out[key];
  }
  return out;
}

/**
 * Returns the `cowork-release` binary: `COWORK_RELEASE_BIN` when set, otherwise a host
 * `cargo build -p cowork-release --release` in `root`. When `rustTarget` is given (for native
 * builds, matching the desktop/server `--target` dir), Cargo shares `target/<rustTarget>/release`.
 */
export async function resolveCoworkReleaseBin(params: {
  root: string;
  env?: NodeJS.ProcessEnv;
  rustTarget?: string;
}): Promise<string> {
  const env = params.env ?? process.env;
  const override = env.COWORK_RELEASE_BIN?.trim();
  if (override) {
    const resolved = path.resolve(params.root, override);
    if (!fsSync.existsSync(resolved)) {
      throw new Error(`COWORK_RELEASE_BIN points at a missing file: ${resolved}`);
    }
    return resolved;
  }
  const targetDir = env.CARGO_TARGET_DIR?.trim()
    ? path.resolve(params.root, env.CARGO_TARGET_DIR.trim())
    : path.join(params.root, "target");
  const args = [
    "cargo",
    "build",
    "-p",
    "cowork-release",
    "--release",
    "--locked",
    ...(params.rustTarget ? ["--target", params.rustTarget] : []),
  ];
  console.log("[release] Building cowork-release (host, release)...");
  await runCommand(args, {
    cwd: params.root,
    env: withoutReleaseSecrets(env),
  });
  const exeName = hostPlatform() === "win32" ? "cowork-release.exe" : "cowork-release";
  const bin = params.rustTarget
    ? path.join(targetDir, params.rustTarget, "release", exeName)
    : path.join(targetDir, "release", exeName);
  if (!fsSync.existsSync(bin)) {
    throw new Error(`cargo build did not produce ${bin}`);
  }
  return bin;
}

/** A runner that resolves (and if needed builds) `cowork-release` on first use or warmup. */
export function createCoworkReleaseRunner(params: {
  root: string;
  env?: NodeJS.ProcessEnv;
  rustTarget?: string;
}): CoworkReleaseRunner & { warmup: () => Promise<string> } {
  let bin: Promise<string> | undefined;
  const warmup = (): Promise<string> => {
    bin ??= resolveCoworkReleaseBin(params);
    return bin;
  };
  const runner: CoworkReleaseRunner = async (args, options = {}) => {
    await runCommand([await warmup(), ...args], {
      cwd: params.root,
      env: options.env ?? withoutReleaseSecrets(params.env ?? process.env),
    });
  };
  return Object.assign(runner, { warmup });
}
