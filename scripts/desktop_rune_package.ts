import { createHash } from "node:crypto";
import fsSync from "node:fs";
import fs from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { which } from "../src/platform/exec";
import { hostArch, hostPlatform } from "../src/platform/host";
import {
  isAbsolute as isStyleAbsolute,
  join as joinStyle,
  resolve as resolveStyle,
} from "../src/platform/pathString";
import { home } from "../src/platform/paths";
import { scratchRoots } from "../src/platform/scratchRoots";
import {
  isSidecarManifest,
  resolveStagedBinariesDir,
  SIDECAR_MANIFEST_NAME,
} from "../src/platform/sidecar";
import {
  buildUpdaterFragment,
  type CoworkReleaseRunner,
  createCoworkReleaseRunner,
  normalizeSemverVersion,
  type UpdaterPlatformKey,
  updaterFragmentFileName,
  validateEd25519PublicKey,
} from "./desktop_rune_release_manifest";
import { MEDIA_TARGET, stageLinuxMedia } from "./linux_media";
import {
  pathExists,
  resolveBuildTarget,
  resolveRustCompileTarget,
  rmrf,
  runCommand,
} from "./releaseBuildUtils";

const defaultRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const EXPECTED_MAC_EXECUTABLE_NAME = "Cowork";
const EXPECTED_PRODUCT_NAME = "Cowork";

function resolveMacDmgName(arch: string, version: string): string {
  const normVersion = normalizeSemverVersion(version);
  const macArch = normalizeArchName(arch) === "arm64" ? "aarch64" : "x64";
  return `${EXPECTED_PRODUCT_NAME}_${normVersion}_${macArch}.dmg`;
}

function resolveMacUpdaterPayloadName(arch: string, version: string): string {
  const normVersion = normalizeSemverVersion(version);
  const macArch = normalizeArchName(arch) === "arm64" ? "aarch64" : "x64";
  return `${EXPECTED_PRODUCT_NAME}_${normVersion}_${macArch}.app.tar.zst`;
}

function resolveLegacyMacZipName(arch: string, version: string): string {
  const normVersion = normalizeSemverVersion(version);
  const normArch = normalizeArchName(arch);
  return `${EXPECTED_PRODUCT_NAME}_${normVersion}_${normArch}-mac.zip`;
}

function resolveWindowsUpdaterPayloadName(arch: string, version: string): string {
  const normVersion = normalizeSemverVersion(version);
  const winArch = normalizeArchName(arch) === "arm64" ? "arm64" : "x64";
  return `${EXPECTED_PRODUCT_NAME}_${normVersion}_${winArch}.tar.zst`;
}

function resolveLinuxDebName(arch: string, version: string): string {
  const debArch = normalizeArchName(arch) === "arm64" ? "arm64" : "amd64";
  return `${EXPECTED_PRODUCT_NAME}_${normalizeSemverVersion(version)}_${debArch}.deb`;
}

function resolveWindowsInstallerName(arch: string, version: string): string {
  const normVersion = normalizeSemverVersion(version);
  const normArch = normalizeArchName(arch);
  return `${EXPECTED_PRODUCT_NAME}_${normVersion}_${normArch}-setup.exe`;
}

export type PackagerFormat = "app" | "dmg" | "nsis" | "wix" | "deb" | "appimage";

export interface PackageCliOptions {
  platform: NodeJS.Platform;
  arch: string;
  formats: PackagerFormat[];
  version?: string;
  outDir?: string;
  binariesDir?: string;
  skipBuild: boolean;
  skipResources: boolean;
  skipSign: boolean;
  skipNotarize: boolean;
  requireSign: boolean;
  requireWindowsSign: boolean;
  forceCargoTarget: boolean;
  /** Puts a player for common videos and sounds into the AppImage. */
  bundleMedia: boolean;
}

export interface StagedResourceMapping {
  src: string;
  target: string;
}

export interface PackagerJsonConfig {
  name: string;
  productName: string;
  version: string;
  identifier: string;
  publisher?: string;
  description?: string;
  copyright?: string;
  category?: string;
  outDir: string;
  binariesDir: string;
  targetTriple?: string;
  icons: string[];
  binaries: Array<{ path: string; main: boolean }>;
  resources: StagedResourceMapping[];
  macos?: {
    minimumSystemVersion?: string;
    entitlements?: string;
    infoPlistPath?: string;
    signingIdentity?: string;
  };
  dmg?: Record<string, unknown>;
  windows?: {
    digestAlgorithm?: string;
    certificateThumbprint?: string;
    tsp?: boolean;
    timestampUrl?: string;
    allowDowngrades?: boolean;
    signCommand?: string;
  };
  nsis?: Record<string, unknown>;
  linux?: Record<string, unknown>;
  deb?: Record<string, unknown>;
  appimage?: { files: Record<string, string> };
}

export interface ResolvedMacSigningCredentials {
  env: Record<string, string>;
  hasCertificate: boolean;
  hasNotarizeCredentials: boolean;
  signingIdentity?: string;
  tempFilesToCleanup: string[];
}

const VALID_PACKAGER_FORMATS = new Set<PackagerFormat>([
  "app",
  "dmg",
  "nsis",
  "wix",
  "deb",
  "appimage",
]);

const STRIPPED_BUILD_ENV_KEYS = [
  "COWORK_UPDATER_SIGNING_KEY",
  "CARGO_PACKAGER_SIGN_PRIVATE_KEY",
  "CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD",
  "CARGO_PACKAGER_SIGN_PUBLIC_KEY",
] as const;

const TELEMETRY_BUILD_ENV_KEYS = [
  "COWORK_SENTRY_DSN",
  "COWORK_SENTRY_ENVIRONMENT",
  "COWORK_POSTHOG_KEY",
  "COWORK_POSTHOG_HOST",
  "COWORK_POSTHOG_ENVIRONMENT",
] as const;

export function normalizePlatformName(raw: string): NodeJS.Platform {
  switch (raw.trim().toLowerCase()) {
    case "darwin":
    case "macos":
    case "mac":
      return "darwin";
    case "win32":
    case "windows":
    case "win":
      return "win32";
    case "linux":
      return "linux";
    default:
      throw new Error(`Unsupported target platform "${raw}". Expected darwin, win32, or linux.`);
  }
}

export function normalizeArchName(raw: string): "arm64" | "x64" {
  switch (raw.trim().toLowerCase()) {
    case "arm64":
    case "aarch64":
      return "arm64";
    case "x64":
    case "x86_64":
    case "amd64":
      return "x64";
    default:
      throw new Error(`Unsupported target arch "${raw}". Expected arm64 or x64.`);
  }
}

export function resolvePlatformKey(platform: NodeJS.Platform, arch: string): UpdaterPlatformKey {
  const normArch = normalizeArchName(arch) === "arm64" ? "aarch64" : "x86_64";
  switch (platform) {
    case "darwin":
      return `macos-${normArch}` as UpdaterPlatformKey;
    case "win32":
      return `windows-${normArch}` as UpdaterPlatformKey;
    case "linux":
      return `linux-${normArch}` as UpdaterPlatformKey;
    default:
      throw new Error(`Unsupported OS for Rune desktop packaging: ${platform}`);
  }
}

export function resolveDefaultFormats(platform: NodeJS.Platform): PackagerFormat[] {
  switch (platform) {
    case "darwin":
      return ["app", "dmg"];
    case "win32":
      return ["nsis"];
    case "linux":
      return ["deb", "appimage"];
    default:
      throw new Error(`Unsupported OS for Rune desktop packaging: ${platform}`);
  }
}

/**
 * How a packaging job produces one update payload: `pack-app` packs the codesigned macOS bundle,
 * `pack-install-dir` packs the Windows install-directory layout, and `installer` publishes a
 * Linux package cargo-packager already wrote.
 */
export type UpdaterPayloadSource = "pack-app" | "pack-install-dir" | "installer";

export interface UpdaterTargetDescriptor {
  targetKey: string;
  fileName: string;
  source: UpdaterPayloadSource;
}

/** The `rune-update` targets one platform's packaging job publishes for the selected formats. */
export function resolveUpdaterTargets(
  platform: NodeJS.Platform,
  arch: string,
  version: string,
  formats: readonly PackagerFormat[],
): UpdaterTargetDescriptor[] {
  const normVersion = normalizeSemverVersion(version);
  const normArch = normalizeArchName(arch);
  const keyArch = normArch === "arm64" ? "aarch64" : "x86_64";
  if (platform === "darwin") {
    if (!formats.includes("app")) return [];
    return [
      {
        targetKey: `darwin-${keyArch}`,
        fileName: resolveMacUpdaterPayloadName(normArch, normVersion),
        source: "pack-app",
      },
    ];
  }
  if (platform === "win32") {
    if (!formats.includes("nsis")) return [];
    return [
      {
        targetKey: `windows-${keyArch}`,
        fileName: resolveWindowsUpdaterPayloadName(normArch, normVersion),
        source: "pack-install-dir",
      },
    ];
  }
  if (platform === "linux") {
    const targets: UpdaterTargetDescriptor[] = [];
    if (formats.includes("appimage")) {
      targets.push({
        targetKey: `linux-${keyArch}-appimage`,
        fileName: resolveLinuxAppImageName(normArch, normVersion),
        source: "installer",
      });
    }
    if (formats.includes("deb")) {
      targets.push({
        targetKey: `linux-${keyArch}-deb`,
        fileName: resolveLinuxDebName(normArch, normVersion),
        source: "installer",
      });
    }
    return targets;
  }
  return [];
}

function resolveLinuxAppImageName(arch: string, version: string): string {
  const linuxArch = normalizeArchName(arch) === "arm64" ? "aarch64" : "x86_64";
  return `${EXPECTED_PRODUCT_NAME}_${normalizeSemverVersion(version)}_${linuxArch}.AppImage`;
}

export function resolveMacArchiveNames(arch: string, version: string) {
  const normVersion = normalizeSemverVersion(version);
  const normArch = normalizeArchName(arch);
  return {
    dmgName: resolveMacDmgName(normArch, normVersion),
    updaterPayloadName: resolveMacUpdaterPayloadName(normArch, normVersion),
    legacyZipName: resolveLegacyMacZipName(normArch, normVersion),
  };
}

function getFlagValue(argv: readonly string[], flag: string): string | undefined {
  const index = argv.indexOf(flag);
  if (index !== -1 && index + 1 < argv.length) {
    return argv[index + 1];
  }
  const prefix = `${flag}=`;
  const matched = argv.find((arg) => arg.startsWith(prefix));
  return matched ? matched.slice(prefix.length) : undefined;
}

function parseTargetShorthand(rawTarget: string): {
  platform: NodeJS.Platform;
  arch: "arm64" | "x64";
} {
  const trimmed = rawTarget.trim().toLowerCase();
  if (trimmed === "aarch64-apple-darwin") return { platform: "darwin", arch: "arm64" };
  if (trimmed === "x86_64-apple-darwin") return { platform: "darwin", arch: "x64" };
  if (trimmed === "x86_64-pc-windows-msvc") return { platform: "win32", arch: "x64" };
  if (trimmed === "aarch64-pc-windows-msvc") return { platform: "win32", arch: "arm64" };
  if (trimmed === "x86_64-unknown-linux-gnu") return { platform: "linux", arch: "x64" };
  if (trimmed === "aarch64-unknown-linux-gnu") return { platform: "linux", arch: "arm64" };

  const parts = trimmed.split("-");
  if (parts.length === 2 && parts[0] && parts[1]) {
    return {
      platform: normalizePlatformName(parts[0]),
      arch: normalizeArchName(parts[1]),
    };
  }
  throw new Error(
    `Unsupported --target "${rawTarget}". Expected <platform>-<arch> (e.g. macos-aarch64) or Rust triple.`,
  );
}

export function parsePackageCliArgs(
  argv: readonly string[],
  env: NodeJS.ProcessEnv = process.env,
  currentPlatform: NodeJS.Platform = hostPlatform(),
  currentArch: string = hostArch(),
): PackageCliOptions {
  const targetArg = getFlagValue(argv, "--target");
  let platform: NodeJS.Platform;
  let arch: string;

  if (targetArg) {
    const parsed = parseTargetShorthand(targetArg);
    platform = parsed.platform;
    arch = parsed.arch;
  } else {
    const resolved = resolveBuildTarget(argv, env, currentPlatform, currentArch);
    platform = normalizePlatformName(getFlagValue(argv, "--platform") ?? resolved.platform);
    arch = normalizeArchName(getFlagValue(argv, "--arch") ?? resolved.arch);
  }

  const rawFormats = getFlagValue(argv, "--formats");
  const formats = rawFormats
    ? rawFormats
        .split(",")
        .map((item) => item.trim().toLowerCase())
        .filter(Boolean)
        .map((item) => {
          if (!VALID_PACKAGER_FORMATS.has(item as PackagerFormat)) {
            throw new Error(`Unsupported package format "${item}".`);
          }
          return item as PackagerFormat;
        })
    : resolveDefaultFormats(platform);

  if (formats.length === 0) {
    throw new Error("At least one package format must be selected.");
  }

  return {
    platform,
    arch,
    formats,
    version: getFlagValue(argv, "--version"),
    outDir: getFlagValue(argv, "--out-dir"),
    binariesDir: getFlagValue(argv, "--binaries-dir"),
    skipBuild: argv.includes("--skip-build"),
    skipResources: argv.includes("--skip-resources"),
    skipSign: argv.includes("--skip-sign") || argv.includes("--unsigned"),
    skipNotarize: argv.includes("--skip-notarize"),
    requireSign: argv.includes("--require-sign"),
    requireWindowsSign: argv.includes("--require-windows-sign"),
    forceCargoTarget: argv.includes("--force-cargo-target") || env.COWORK_FORCE_RUST_TARGET === "1",
    bundleMedia: argv.includes("--bundle-media"),
  };
}

export async function resolvePackageVersion(
  root: string,
  explicitVersion: string | undefined,
  env: NodeJS.ProcessEnv = process.env,
): Promise<string> {
  if (explicitVersion?.trim()) {
    return normalizeSemverVersion(explicitVersion);
  }
  const envVersion = env.COWORK_APP_VERSION?.trim();
  if (envVersion) {
    return normalizeSemverVersion(envVersion);
  }
  const packagerTomlPath = path.join(
    root,
    "crates",
    "cowork-desktop",
    "packaging",
    "Packager.toml",
  );
  if (await pathExists(packagerTomlPath)) {
    const packagerConfig = Bun.TOML.parse(await fs.readFile(packagerTomlPath, "utf8")) as {
      version?: unknown;
    };
    if (typeof packagerConfig.version === "string" && packagerConfig.version.trim()) {
      return normalizeSemverVersion(packagerConfig.version);
    }
  }
  const rootPkgPath = path.join(root, "package.json");
  if (await pathExists(rootPkgPath)) {
    const rootPkg = JSON.parse(await fs.readFile(rootPkgPath, "utf8")) as {
      version?: unknown;
    };
    if (typeof rootPkg.version === "string" && rootPkg.version.trim()) {
      return normalizeSemverVersion(rootPkg.version);
    }
  }
  throw new Error("Unable to determine Cowork package version.");
}

export function resolveCargoBuildEnv(
  baseEnv: NodeJS.ProcessEnv,
  version: string,
): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [key, value] of Object.entries(baseEnv)) {
    if (typeof value === "string") {
      out[key] = value;
    }
  }
  out.COWORK_APP_VERSION = normalizeSemverVersion(version);
  if (baseEnv.MXC_TELEMETRY_COMPONENT_PATH === undefined) {
    out.MXC_TELEMETRY_COMPONENT_PATH = "";
  }

  // The manifest signing key never belongs in a build, and cargo-packager's own updater
  // signing (Minisign) must not run: rune-update manifests are signed at release assembly.
  for (const key of STRIPPED_BUILD_ENV_KEYS) {
    delete out[key];
  }
  const pubkey = baseEnv.COWORK_UPDATER_PUBKEY?.trim();
  if (pubkey) {
    out.COWORK_UPDATER_PUBKEY = pubkey;
  } else {
    delete out.COWORK_UPDATER_PUBKEY;
  }

  for (const key of TELEMETRY_BUILD_ENV_KEYS) {
    const value = baseEnv[key]?.trim();
    if (value) {
      out[key] = value;
    }
  }

  return out;
}

const APPLE_SIGNING_ENV_KEYS = [
  "APPLE_CERTIFICATE",
  "APPLE_CERTIFICATE_PASSWORD",
  "APPLE_SIGNING_IDENTITY",
  "CSC_LINK",
  "CSC_KEY_PASSWORD",
  "CSC_NAME",
] as const;

const APPLE_NOTARIZE_ENV_KEYS = [
  "APPLE_API_KEY",
  "APPLE_API_KEY_ID",
  "APPLE_API_KEY_PATH",
  "APPLE_API_KEY_CONTENT",
  "APPLE_API_ISSUER",
  "APPLE_API_KEY_ISSUER",
  "APPLE_ID",
  "APPLE_PASSWORD",
  "APPLE_APP_SPECIFIC_PASSWORD",
  "APPLE_TEAM_ID",
  "APPLE_KEYCHAIN_PROFILE",
] as const;

export function buildCargoPackagerEnv(params: {
  buildEnv: Record<string, string>;
  macSigningEnv: Record<string, string>;
  skipNotarize: boolean;
}): Record<string, string> {
  const out: Record<string, string> = {
    ...params.buildEnv,
  };
  // Strip raw Apple signing/notarization vars first so unset CI secrets passed as
  // empty strings ("") cannot trigger cargo-packager's `std::env::var_os` checks
  // ahead of the resolved credentials in `macSigningEnv`.
  for (const key of APPLE_SIGNING_ENV_KEYS) {
    delete out[key];
  }
  for (const key of APPLE_NOTARIZE_ENV_KEYS) {
    delete out[key];
  }
  for (const [key, value] of Object.entries(params.macSigningEnv)) {
    if (value !== "" || key === "APPLE_CERTIFICATE_PASSWORD") {
      out[key] = value;
    }
  }
  if (params.skipNotarize) {
    for (const key of APPLE_NOTARIZE_ENV_KEYS) {
      delete out[key];
    }
  }
  return out;
}

/**
 * Checks the updater public key compiled into the desktop app: a base64 32-byte Ed25519 key
 * (`cowork-release keygen` `publicKey`). `--require-sign` makes it mandatory; the private key is
 * only needed at release assembly, never at package time.
 */
export function validateUpdaterPublicKey(params: {
  requireSign: boolean;
  skipSign: boolean;
  updaterPublicKey?: string;
}): void {
  const key = params.updaterPublicKey?.trim();
  if (!key) {
    if (params.requireSign && !params.skipSign) {
      throw new Error("--require-sign specified, but COWORK_UPDATER_PUBKEY is missing.");
    }
    return;
  }
  validateEd25519PublicKey(key);
}

export function assertWindowsAuthenticodePolicy(params: {
  requireSign: boolean;
  requireWindowsSign: boolean;
  hasWindowsSigningCreds: boolean;
  warn?: (message: string) => void;
}): void {
  if (params.hasWindowsSigningCreds) return;
  if (params.requireWindowsSign) {
    throw new Error(
      "--require-windows-sign specified, but Windows signing credentials (WIN_CSC_LINK/WINDOWS_CERTIFICATE_THUMBPRINT/WINDOWS_SIGN_COMMAND) are missing.",
    );
  }
  if (params.requireSign) {
    (params.warn ?? console.warn)(
      "::warning::Windows Authenticode signing credentials (WIN_CSC_LINK/WINDOWS_CERTIFICATE_THUMBPRINT/WINDOWS_SIGN_COMMAND) are missing; continuing without Authenticode signing while still enforcing rune-update signing (pass --require-windows-sign to fail closed).",
    );
  }
}

const APPLE_API_KEY_ID_PATTERN = /^[A-Za-z0-9_-]+$/;

async function createPrivateTempDir(parentDir: string): Promise<string> {
  const privateDir = await fs.mkdtemp(path.join(parentDir, "cowork-sign-"));
  try {
    if (hostPlatform() !== "win32") {
      await fs.chmod(privateDir, 0o700);
    }
    return privateDir;
  } catch (err) {
    await fs.rm(privateDir, { recursive: true, force: true });
    throw err;
  }
}

export async function prepareMacSigningEnv(
  env: NodeJS.ProcessEnv,
  options: { tempDir?: string; skipNotarize?: boolean; platform?: NodeJS.Platform } = {},
): Promise<ResolvedMacSigningCredentials> {
  const resolved: Record<string, string> = {};
  const tempFilesToCleanup: string[] = [];
  const tempDir = options.tempDir ?? scratchRoots()[0] ?? "/tmp";
  const currentPlatform = options.platform ?? hostPlatform();
  let privateDir: string | undefined;
  const ensurePrivateDir = async (): Promise<string> => {
    if (!privateDir) {
      privateDir = await createPrivateTempDir(tempDir);
      tempFilesToCleanup.push(privateDir);
    }
    return privateDir;
  };

  const appleCert = env.APPLE_CERTIFICATE?.trim();
  const cscCert = env.CSC_LINK?.trim();
  const rawCert = appleCert || cscCert;
  const certPassword = appleCert
    ? env.APPLE_CERTIFICATE_PASSWORD || env.CSC_KEY_PASSWORD || ""
    : env.CSC_KEY_PASSWORD || env.APPLE_CERTIFICATE_PASSWORD || "";

  try {
    let p12PathForIdentityProbe: string | undefined;
    if (rawCert) {
      let base64Cert = rawCert;
      if (fsSync.existsSync(rawCert)) {
        const bytes = await fs.readFile(rawCert);
        base64Cert = bytes.toString("base64");
        p12PathForIdentityProbe = rawCert;
      } else {
        const normalizedBase64 = rawCert.replace(/\s+/g, "");
        base64Cert = normalizedBase64;
        const dir = await ensurePrivateDir();
        const p12Path = path.join(dir, "cowork-cert.p12");
        await fs.writeFile(p12Path, Buffer.from(normalizedBase64, "base64"), {
          flag: "wx",
          mode: 0o600,
        });
        p12PathForIdentityProbe = p12Path;
      }
      resolved.APPLE_CERTIFICATE = base64Cert;
      resolved.APPLE_CERTIFICATE_PASSWORD = certPassword;
    }

    let signingIdentity = env.APPLE_SIGNING_IDENTITY?.trim() || env.CSC_NAME?.trim() || undefined;
    if (!signingIdentity && p12PathForIdentityProbe && currentPlatform === "darwin") {
      signingIdentity = await extractSigningIdentityFromP12(
        p12PathForIdentityProbe,
        certPassword,
        tempDir,
      );
    }
    if (signingIdentity) {
      resolved.APPLE_SIGNING_IDENTITY = signingIdentity;
    }

    let hasNotarizeCredentials = false;
    if (!options.skipNotarize) {
      const apiKeyContent =
        env.APPLE_API_KEY_CONTENT?.trim() ||
        (env.APPLE_API_KEY?.includes("-----BEGIN") ? env.APPLE_API_KEY.trim() : undefined);
      const apiKeyId =
        env.APPLE_API_KEY_ID?.trim() ||
        (!env.APPLE_API_KEY?.includes("-----BEGIN") ? env.APPLE_API_KEY?.trim() : undefined);
      const apiKeyPath = env.APPLE_API_KEY_PATH?.trim();
      const apiIssuer = env.APPLE_API_ISSUER?.trim() || env.APPLE_API_KEY_ISSUER?.trim();

      if (apiKeyId && apiIssuer && (apiKeyPath || apiKeyContent)) {
        let resolvedPath = apiKeyPath;
        if (!resolvedPath && apiKeyContent) {
          if (!APPLE_API_KEY_ID_PATTERN.test(apiKeyId)) {
            throw new Error(
              "Invalid Apple API key ID: expected only letters, digits, underscores, or hyphens.",
            );
          }
          const dir = await ensurePrivateDir();
          const keyFile = path.join(dir, `AuthKey_${apiKeyId}.p8`);
          await fs.writeFile(keyFile, apiKeyContent, { flag: "wx", mode: 0o600 });
          resolvedPath = keyFile;
        }
        if (resolvedPath) {
          resolved.APPLE_API_KEY = apiKeyId;
          resolved.APPLE_API_KEY_PATH = resolvedPath;
          resolved.APPLE_API_ISSUER = apiIssuer;
          hasNotarizeCredentials = true;
        }
      } else if (
        env.APPLE_ID?.trim() &&
        (env.APPLE_PASSWORD?.trim() || env.APPLE_APP_SPECIFIC_PASSWORD?.trim()) &&
        env.APPLE_TEAM_ID?.trim()
      ) {
        resolved.APPLE_ID = env.APPLE_ID.trim();
        resolved.APPLE_PASSWORD = (
          env.APPLE_PASSWORD?.trim() ||
          env.APPLE_APP_SPECIFIC_PASSWORD?.trim() ||
          ""
        ).trim();
        resolved.APPLE_TEAM_ID = env.APPLE_TEAM_ID.trim();
        hasNotarizeCredentials = true;
      } else if (env.APPLE_KEYCHAIN_PROFILE?.trim()) {
        resolved.APPLE_KEYCHAIN_PROFILE = env.APPLE_KEYCHAIN_PROFILE.trim();
        hasNotarizeCredentials = true;
      }
    }

    return {
      env: resolved,
      hasCertificate: Boolean(resolved.APPLE_CERTIFICATE || signingIdentity),
      hasNotarizeCredentials,
      signingIdentity,
      tempFilesToCleanup,
    };
  } catch (err) {
    for (const tempFile of tempFilesToCleanup) {
      await fs.rm(tempFile, { recursive: true, force: true });
    }
    throw err;
  }
}

async function execSpawn(
  command: string[],
  options: {
    cwd?: string;
    env?: NodeJS.ProcessEnv;
    captureOutput?: boolean;
    allowFailure?: boolean;
  } = {},
): Promise<{ code: number; stdout: string }> {
  const proc = Bun.spawn(command, {
    cwd: options.cwd,
    env: options.env ?? process.env,
    stdout: options.captureOutput ? "pipe" : "inherit",
    stderr: options.captureOutput ? "pipe" : "inherit",
  });
  const stdout = options.captureOutput ? await new Response(proc.stdout).text() : "";
  const code = await proc.exited;
  if (code !== 0 && !options.allowFailure) {
    throw new Error(`Command failed (${code}): ${command.join(" ")}`);
  }
  return { code, stdout };
}

async function extractSigningIdentityFromP12(
  p12Path: string,
  password: string,
  tempDir?: string,
): Promise<string | undefined> {
  const passEnvKey = "COWORK_P12_PROBE_PASS";
  let pkcs12 = await execSpawn(
    ["openssl", "pkcs12", "-in", p12Path, "-clcerts", "-nokeys", "-passin", `env:${passEnvKey}`],
    {
      env: { ...process.env, [passEnvKey]: password },
      captureOutput: true,
      allowFailure: true,
    },
  );
  if (pkcs12.code !== 0 || !pkcs12.stdout) {
    pkcs12 = await execSpawn(
      [
        "openssl",
        "pkcs12",
        "-legacy",
        "-in",
        p12Path,
        "-clcerts",
        "-nokeys",
        "-passin",
        `env:${passEnvKey}`,
      ],
      {
        env: { ...process.env, [passEnvKey]: password },
        captureOutput: true,
        allowFailure: true,
      },
    );
  }
  if (pkcs12.code !== 0 || !pkcs12.stdout) {
    return undefined;
  }
  const certMatches = Array.from(
    pkcs12.stdout.matchAll(/-----BEGIN CERTIFICATE-----[\s\S]+?-----END CERTIFICATE-----/g),
  ).map((match) => match[0]);
  if (certMatches.length === 0) {
    return undefined;
  }
  const privateDir = await createPrivateTempDir(tempDir ?? scratchRoots()[0] ?? "/tmp");
  try {
    let fallbackCn: string | undefined;
    for (const [index, pem] of certMatches.entries()) {
      const tmpPem = path.join(privateDir, `cowork-cert-subject-${index}.pem`);
      await fs.writeFile(tmpPem, pem, { flag: "wx", mode: 0o600 });
      const subjectResult = await execSpawn(
        ["openssl", "x509", "-in", tmpPem, "-noout", "-subject"],
        { captureOutput: true, allowFailure: true },
      );
      if (subjectResult.code !== 0) {
        continue;
      }
      const cnMatch = subjectResult.stdout.match(/(?:^|[,/])\s*CN\s*=\s*([^,/\n]+)/);
      const cn = cnMatch?.[1]?.trim();
      if (!cn) continue;
      if (cn.startsWith("Developer ID Application")) {
        return cn;
      }
      fallbackCn ??= cn;
    }
    return fallbackCn;
  } finally {
    await fs.rm(privateDir, { recursive: true, force: true });
  }
}

export async function loadPackagerBaseConfig(root: string): Promise<Record<string, unknown>> {
  const tomlPath = path.join(root, "crates", "cowork-desktop", "packaging", "Packager.toml");
  const rawToml = await fs.readFile(tomlPath, "utf8");
  return Bun.TOML.parse(rawToml) as Record<string, unknown>;
}

/** Staged runtime resources and where each lands beside the main executable. */
export function resolveStagedResourceMappings(stagedDir: string): StagedResourceMapping[] {
  return [
    { src: path.join(stagedDir, "dist", "prompts"), target: "dist/prompts" },
    { src: path.join(stagedDir, "dist", "config"), target: "dist/config" },
    { src: path.join(stagedDir, "dist", "skills"), target: "dist/skills" },
    { src: path.join(stagedDir, "dist", "workflows"), target: "dist/workflows" },
    { src: path.join(stagedDir, "binaries"), target: "binaries" },
    { src: path.join(stagedDir, "tray"), target: "tray" },
  ];
}

export function buildPackagerConfig(params: {
  root: string;
  baseConfig: Record<string, unknown>;
  version: string;
  outDir: string;
  binariesDir: string;
  stagedDir: string;
  targetTriple: string;
  macosSigningIdentity?: string;
  windowsCertificateThumbprint?: string;
  windowsSignCommand?: string;
  linuxMediaDir?: string;
}): PackagerJsonConfig {
  const { root, baseConfig, stagedDir } = params;
  const resolveRepoPath = (relOrAbs: string) =>
    path.isAbsolute(relOrAbs) ? relOrAbs : path.join(root, relOrAbs);

  const rawIcons = Array.isArray(baseConfig.icons) ? (baseConfig.icons as string[]) : [];
  const icons = rawIcons.map(resolveRepoPath);

  const macosBase = {
    ...((baseConfig.macos as Record<string, unknown> | undefined) ?? {}),
  };
  if (typeof macosBase.entitlements === "string") {
    macosBase.entitlements = resolveRepoPath(macosBase.entitlements);
  }
  if (typeof macosBase.infoPlistPath === "string") {
    macosBase.infoPlistPath = resolveRepoPath(macosBase.infoPlistPath);
  }
  if (params.macosSigningIdentity) {
    macosBase.signingIdentity = params.macosSigningIdentity;
  } else {
    delete macosBase.signingIdentity;
  }

  const windowsBase = {
    ...((baseConfig.windows as Record<string, unknown> | undefined) ?? {}),
  };
  if (params.windowsCertificateThumbprint) {
    windowsBase.certificateThumbprint = params.windowsCertificateThumbprint;
  } else {
    delete windowsBase.certificateThumbprint;
  }
  if (params.windowsSignCommand) {
    windowsBase.signCommand = params.windowsSignCommand;
  } else {
    delete windowsBase.signCommand;
  }

  const nsisBase = {
    ...((baseConfig.nsis as Record<string, unknown> | undefined) ?? {}),
  };
  if (typeof nsisBase.installerIcon === "string") {
    nsisBase.installerIcon = resolveRepoPath(nsisBase.installerIcon);
  }
  if (typeof nsisBase.template === "string") {
    nsisBase.template = resolveRepoPath(nsisBase.template);
  }

  const isMacTarget = params.targetTriple.includes("apple-darwin");
  const resources = resolveStagedResourceMappings(stagedDir);
  if (isMacTarget) {
    // The compiled AppIcon.icon that CFBundleIconName in info.mac.plist names.
    const src = "crates/cowork-desktop/packaging/icons/Assets.car";
    resources.push({ src: resolveRepoPath(src), target: "Assets.car" });
  }

  const rawBinaries = Array.isArray(baseConfig.binaries)
    ? (baseConfig.binaries as Array<{ path: string; main: boolean }>)
    : [{ path: "cowork-desktop", main: true }];
  const binaries = isMacTarget
    ? rawBinaries.map((entry) =>
        entry.main ? { ...entry, path: EXPECTED_MAC_EXECUTABLE_NAME } : entry,
      )
    : rawBinaries;

  return {
    name: typeof baseConfig.name === "string" ? baseConfig.name : "cowork-desktop",
    productName: typeof baseConfig.productName === "string" ? baseConfig.productName : "Cowork",
    version: normalizeSemverVersion(params.version),
    identifier:
      typeof baseConfig.identifier === "string" ? baseConfig.identifier : "com.cowork.desktop",
    publisher: typeof baseConfig.publisher === "string" ? baseConfig.publisher : "Cowork",
    description: typeof baseConfig.description === "string" ? baseConfig.description : undefined,
    copyright: typeof baseConfig.copyright === "string" ? baseConfig.copyright : undefined,
    category: typeof baseConfig.category === "string" ? baseConfig.category : undefined,
    outDir: params.outDir,
    binariesDir: params.binariesDir,
    targetTriple: params.targetTriple,
    icons,
    binaries,
    resources,
    macos: macosBase as PackagerJsonConfig["macos"],
    dmg: (baseConfig.dmg as Record<string, unknown> | undefined) ?? undefined,
    windows: windowsBase as PackagerJsonConfig["windows"],
    nsis: nsisBase,
    linux: (baseConfig.linux as Record<string, unknown> | undefined) ?? undefined,
    deb: (baseConfig.deb as Record<string, unknown> | undefined) ?? undefined,
    appimage: params.linuxMediaDir
      ? { files: { [params.linuxMediaDir]: MEDIA_TARGET } }
      : undefined,
  };
}

async function copyFilteredDir(srcDir: string, destDir: string): Promise<void> {
  await fs.mkdir(destDir, { recursive: true });
  const entries = await fs.readdir(srcDir, { withFileTypes: true });
  for (const entry of entries) {
    if (
      entry.name === ".DS_Store" ||
      entry.name.endsWith(".tsbuildinfo") ||
      entry.name.startsWith(".desktop-resources-cache-") ||
      entry.name.endsWith(".map")
    ) {
      continue;
    }
    const srcPath = path.join(srcDir, entry.name);
    const destPath = path.join(destDir, entry.name);
    if (entry.isDirectory()) {
      await copyFilteredDir(srcPath, destPath);
    } else if (entry.isFile()) {
      await fs.copyFile(srcPath, destPath);
      const stat = await fs.stat(srcPath);
      await fs.chmod(destPath, stat.mode & 0o777);
    }
  }
}

export async function stageRuntimeResources(params: {
  root: string;
  platform: NodeJS.Platform;
  rustTarget: string;
  stagedDir: string;
}): Promise<void> {
  const { root, platform, rustTarget, stagedDir } = params;
  await rmrf(stagedDir);
  await fs.mkdir(stagedDir, { recursive: true });

  const distSubdirs = ["prompts", "config", "skills", "workflows"] as const;
  for (const subdir of distSubdirs) {
    const src = path.join(root, "dist", subdir);
    if (!(await pathExists(src))) {
      throw new Error(`Missing built resource directory: ${src}`);
    }
    await copyFilteredDir(src, path.join(stagedDir, "dist", subdir));
  }

  const stagedBinariesSrcDir = resolveStagedBinariesDir(root);
  const stagedBinariesDir = path.join(stagedDir, "binaries");
  await fs.mkdir(stagedBinariesDir, { recursive: true });

  const sidecarName =
    platform === "win32" ? `cowork-server-${rustTarget}.exe` : `cowork-server-${rustTarget}`;
  const sidecarSrc = path.join(stagedBinariesSrcDir, sidecarName);
  const manifestSrc = path.join(stagedBinariesSrcDir, SIDECAR_MANIFEST_NAME);
  if (!(await pathExists(sidecarSrc)) || !(await pathExists(manifestSrc))) {
    throw new Error(
      `Missing staged cowork-server sidecar artifacts in ${stagedBinariesSrcDir} (expected ${sidecarName} and ${SIDECAR_MANIFEST_NAME}).`,
    );
  }
  const parsedManifest: unknown = JSON.parse(await fs.readFile(manifestSrc, "utf8"));
  if (
    !isSidecarManifest(parsedManifest) ||
    parsedManifest.platform !== platform ||
    parsedManifest.targetTriple !== rustTarget ||
    parsedManifest.launch.path !== sidecarName
  ) {
    throw new Error(
      `Staged sidecar manifest in ${manifestSrc} does not match target ${platform}/${rustTarget} (${sidecarName}).`,
    );
  }
  const sidecarDest = path.join(stagedBinariesDir, sidecarName);
  await fs.copyFile(sidecarSrc, sidecarDest);
  await fs.copyFile(manifestSrc, path.join(stagedBinariesDir, SIDECAR_MANIFEST_NAME));
  if (platform !== "win32") {
    await fs.chmod(sidecarDest, 0o755);
  }

  const packagingIconsDir = path.join(root, "crates", "cowork-desktop", "packaging", "icons");
  const stagedTrayDir = path.join(stagedDir, "tray");
  await fs.mkdir(stagedTrayDir, { recursive: true });
  await fs.copyFile(path.join(packagingIconsDir, "icon.png"), path.join(stagedTrayDir, "icon.png"));
  await fs.copyFile(path.join(packagingIconsDir, "icon.ico"), path.join(stagedTrayDir, "icon.ico"));
}

async function findCargoPackagerBin(env: NodeJS.ProcessEnv): Promise<string> {
  const override = env.CARGO_PACKAGER_BIN?.trim();
  if (override) return override;
  const fromPath = which("cargo-packager", { env });
  if (fromPath) return fromPath;
  const cargoBin = path.join(
    home(env),
    ".cargo",
    "bin",
    hostPlatform() === "win32" ? "cargo-packager.exe" : "cargo-packager",
  );
  if (await pathExists(cargoBin)) return cargoBin;
  throw new Error(
    "cargo-packager CLI not found. Install it with: cargo install cargo-packager --version 0.11.8 --locked",
  );
}

// Matches `cargo-packager` 0.11.8 (`crates/packager/src/package/appimage/mod.rs`),
// which writes downloaded `AppRun-<arch>` with mode `0o764` (`0o744` after `cp` under
// umask `0022`). Newer `appimagetool` builds reject `AppRun` unless it is at least `0755`,
// and `cargo-packager` skips downloading when the cached file already exists.
const LINUX_APPRUN_RELEASE_BASE_URL =
  "https://github.com/tauri-apps/binary-releases/releases/download/apprun-old";
const LINUX_APPRUN_SHA256 = {
  x86_64: "f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f",
  aarch64: "072f17c0895a85c490282fe5395c5007e5fc75da727e553b3b8fb680feb11578",
} as const;

export function resolveCargoPackagerAppImageCacheDir(
  env: NodeJS.ProcessEnv = process.env,
  fallbackHomeDir: string = home({}, "linux"),
): string {
  const xdg = env.XDG_CACHE_HOME?.trim();
  // Matches `dirs::cache_dir()` on Linux: uses `$XDG_CACHE_HOME` only when absolute,
  // otherwise `$HOME/.cache` (ignoring `COWORK_HOME_OVERRIDE`, which `cargo-packager` ignores).
  if (xdg && isStyleAbsolute(xdg, "posix")) {
    return joinStyle("posix", xdg, ".cargo-packager", "AppImage");
  }
  const envHome = env.HOME?.trim();
  const homeDir = envHome ? resolveStyle(envHome, "posix") : fallbackHomeDir;
  return joinStyle("posix", homeDir, ".cache", ".cargo-packager", "AppImage");
}

async function downloadAppRunBytes(url: string): Promise<Uint8Array> {
  const response = await fetch(url);
  if (!response.ok) {
    throw new Error(`Failed to download ${url}: HTTP ${response.status} ${response.statusText}`);
  }
  return new Uint8Array(await response.arrayBuffer());
}

export async function ensureLinuxAppRunExecutable(params: {
  arch: string;
  env?: NodeJS.ProcessEnv;
  cacheDir?: string;
  download?: (url: string) => Promise<Uint8Array>;
  expectedSha256?: string;
}): Promise<string> {
  const linuxArch = normalizeArchName(params.arch) === "arm64" ? "aarch64" : "x86_64";
  const cacheDir = params.cacheDir ?? resolveCargoPackagerAppImageCacheDir(params.env);
  const fileName = `AppRun-${linuxArch}`;
  const appRunPath = path.join(cacheDir, fileName);

  if (await pathExists(appRunPath)) {
    await fs.chmod(appRunPath, 0o755);
    return appRunPath;
  }

  const url = `${LINUX_APPRUN_RELEASE_BASE_URL}/${fileName}`;
  const expectedSha256 = params.expectedSha256 ?? LINUX_APPRUN_SHA256[linuxArch];
  const bytes = params.download ? await params.download(url) : await downloadAppRunBytes(url);
  const actualSha256 = createHash("sha256").update(bytes).digest("hex");
  if (actualSha256 !== expectedSha256) {
    throw new Error(
      `SHA-256 mismatch for ${fileName} from ${url}: expected ${expectedSha256}, got ${actualSha256}.`,
    );
  }

  await fs.mkdir(cacheDir, { recursive: true });
  const tmpPath = path.join(cacheDir, `${fileName}.tmp-${process.pid}-${Date.now()}`);
  try {
    await fs.writeFile(tmpPath, bytes);
    await fs.chmod(tmpPath, 0o755);
    await fs.rename(tmpPath, appRunPath);
  } catch (err) {
    await fs.rm(tmpPath, { force: true });
    throw err;
  }
  return appRunPath;
}

export interface ResolvedWindowsSigningInput {
  kind: "command" | "thumbprint" | "pfx" | "none";
  signCommand?: string;
  thumbprint?: string;
  pfx?: string;
  pfxPassword?: string;
}

/**
 * Resolves Windows Authenticode signing inputs strictly from Windows-specific variables.
 * Never falls back to `CSC_LINK` / `CSC_KEY_PASSWORD` (which hold the macOS Apple Developer ID
 * certificate in multi-platform CI workflows).
 */
export function resolveWindowsSigningInput(env: NodeJS.ProcessEnv): ResolvedWindowsSigningInput {
  const explicitCommand =
    env.CARGO_PACKAGER_WINDOWS_SIGN_COMMAND?.trim() || env.WINDOWS_SIGN_COMMAND?.trim();
  if (explicitCommand) {
    return { kind: "command", signCommand: explicitCommand };
  }

  const explicitThumbprint = env.WINDOWS_CERTIFICATE_THUMBPRINT?.trim();
  if (explicitThumbprint) {
    return { kind: "thumbprint", thumbprint: explicitThumbprint };
  }

  const rawPfx = env.WIN_CSC_LINK?.trim();
  if (rawPfx) {
    return {
      kind: "pfx",
      pfx: rawPfx,
      pfxPassword: env.WIN_CSC_KEY_PASSWORD ?? "",
    };
  }

  return { kind: "none" };
}

async function prepareWindowsAuthenticode(
  env: NodeJS.ProcessEnv,
  stagedDir: string,
  tempDir: string,
): Promise<{
  thumbprint?: string;
  signCommand?: string;
  cleanup?: () => Promise<void>;
}> {
  const resolved = resolveWindowsSigningInput(env);
  if (resolved.kind === "command" && resolved.signCommand) {
    await signStagedWindowsExesWithCommand(stagedDir, resolved.signCommand);
    return { signCommand: resolved.signCommand };
  }

  if (resolved.kind === "thumbprint" && resolved.thumbprint) {
    await signStagedWindowsExesWithThumbprint(stagedDir, resolved.thumbprint, env);
    return { thumbprint: resolved.thumbprint };
  }

  if (resolved.kind !== "pfx" || !resolved.pfx) {
    return {};
  }

  const rawPfx = resolved.pfx;
  const pfxPassword = resolved.pfxPassword ?? "";

  const privateDir = await createPrivateTempDir(tempDir);
  const pfxPath = path.join(privateDir, "cowork-win-sign.pfx");
  let thumbprint: string | undefined;
  try {
    const pfxBytes = fsSync.existsSync(rawPfx)
      ? await fs.readFile(rawPfx)
      : Buffer.from(rawPfx.replace(/\s+/g, ""), "base64");
    await fs.writeFile(pfxPath, pfxBytes, { flag: "wx", mode: 0o600 });

    const importScript = [
      "$ErrorActionPreference = 'Stop'",
      "$pw = if ($env:COWORK_PFX_PASS) { ConvertTo-SecureString $env:COWORK_PFX_PASS -AsPlainText -Force } else { $null }",
      "$cert = Import-PfxCertificate -FilePath $env:COWORK_PFX_PATH -CertStoreLocation 'Cert:\\CurrentUser\\My' -Password $pw",
      "Write-Output $cert.Thumbprint",
    ].join("; ");

    const importResult = await execSpawn(["pwsh", "-NoProfile", "-Command", importScript], {
      env: {
        ...env,
        COWORK_PFX_PATH: pfxPath,
        COWORK_PFX_PASS: pfxPassword,
      },
      captureOutput: true,
    });
    const importedThumbprint = importResult.stdout.trim().split(/\r?\n/).pop()?.trim();
    if (!importedThumbprint) {
      throw new Error("Failed to import Windows signing certificate into Cert:\\CurrentUser\\My.");
    }
    thumbprint = importedThumbprint;

    await signStagedWindowsExesWithThumbprint(stagedDir, importedThumbprint, env);

    return {
      thumbprint: importedThumbprint,
      cleanup: async () => removeWindowsCert(importedThumbprint, privateDir),
    };
  } catch (err) {
    if (thumbprint) {
      await removeWindowsCert(thumbprint, privateDir);
    } else {
      await fs.rm(privateDir, { recursive: true, force: true });
    }
    throw err;
  }
}

async function removeWindowsCert(thumbprint: string, privateDir: string): Promise<void> {
  try {
    if (/^[0-9A-Fa-f]+$/.test(thumbprint)) {
      await execSpawn(
        [
          "pwsh",
          "-NoProfile",
          "-Command",
          'Get-ChildItem -Path "Cert:\\CurrentUser\\My\\$env:COWORK_CERT_THUMBPRINT" -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue',
        ],
        {
          env: { ...process.env, COWORK_CERT_THUMBPRINT: thumbprint },
          allowFailure: true,
        },
      );
    } else {
      console.warn("[package] Skipping Windows certificate removal: invalid thumbprint format.");
    }
  } finally {
    await fs.rm(privateDir, { recursive: true, force: true });
  }
}

async function listStagedWindowsExes(stagedDir: string): Promise<string[]> {
  const candidates: string[] = [];
  const dir = path.join(stagedDir, "binaries");
  if (await pathExists(dir)) {
    for (const entry of await fs.readdir(dir, { withFileTypes: true })) {
      if (entry.isFile() && entry.name.toLowerCase().endsWith(".exe")) {
        candidates.push(path.join(dir, entry.name));
      }
    }
  }
  return candidates;
}

async function findWindowsSigntool(env: NodeJS.ProcessEnv): Promise<string> {
  const fromPath =
    which("signtool.exe", { env, platform: "win32" }) ??
    which("signtool", { env, platform: "win32" });
  if (fromPath) return fromPath;
  const kitRoot = "C:\\Program Files (x86)\\Windows Kits\\10\\bin";
  if (await pathExists(kitRoot)) {
    const archDirs = hostArch() === "arm64" ? ["arm64", "x64"] : ["x64"];
    const versions = (await fs.readdir(kitRoot)).sort().reverse();
    for (const ver of versions) {
      for (const archDir of archDirs) {
        const candidate = path.join(kitRoot, ver, archDir, "signtool.exe");
        if (await pathExists(candidate)) return candidate;
      }
    }
  }
  throw new Error("Windows signtool.exe not found on PATH or in Windows Kits 10.");
}

async function signStagedWindowsExesWithThumbprint(
  stagedDir: string,
  thumbprint: string,
  env: NodeJS.ProcessEnv,
): Promise<void> {
  await signWindowsExesWithThumbprint(
    await listStagedWindowsExes(stagedDir),
    thumbprint,
    env,
    stagedDir,
  );
}

async function signWindowsExesWithThumbprint(
  exes: readonly string[],
  thumbprint: string,
  env: NodeJS.ProcessEnv,
  cwd: string,
): Promise<void> {
  if (exes.length === 0) return;
  const signtool = await findWindowsSigntool(env);
  const timestampUrl = env.WINDOWS_TIMESTAMP_URL?.trim() || "http://timestamp.digicert.com";
  for (const exePath of exes) {
    await runCommand(
      [
        signtool,
        "sign",
        "/fd",
        "sha256",
        "/sha1",
        thumbprint,
        "/tr",
        timestampUrl,
        "/td",
        "sha256",
        exePath,
      ],
      { cwd, env },
    );
  }
}

async function signStagedWindowsExesWithCommand(
  stagedDir: string,
  commandTemplate: string,
): Promise<void> {
  await signWindowsExesWithCommand(
    await listStagedWindowsExes(stagedDir),
    commandTemplate,
    stagedDir,
  );
}

async function signWindowsExesWithCommand(
  exes: readonly string[],
  commandTemplate: string,
  cwd: string,
): Promise<void> {
  for (const exePath of exes) {
    const expanded = commandTemplate
      .replaceAll("'%1'", '"$env:COWORK_SIGN_TARGET"')
      .replaceAll('"%1"', '"$env:COWORK_SIGN_TARGET"')
      .replaceAll("%1", '"$env:COWORK_SIGN_TARGET"');
    await runCommand(["pwsh", "-NoProfile", "-Command", expanded], {
      cwd,
      env: { ...process.env, COWORK_SIGN_TARGET: exePath },
    });
  }
}

async function notarizeAndStapleDmg(
  dmgPath: string,
  macSigningEnv: Record<string, string>,
): Promise<void> {
  const args = ["xcrun", "notarytool", "submit", dmgPath, "--wait"];
  if (
    macSigningEnv.APPLE_API_KEY &&
    macSigningEnv.APPLE_API_KEY_PATH &&
    macSigningEnv.APPLE_API_ISSUER
  ) {
    args.push(
      "--key",
      macSigningEnv.APPLE_API_KEY_PATH,
      "--key-id",
      macSigningEnv.APPLE_API_KEY,
      "--issuer",
      macSigningEnv.APPLE_API_ISSUER,
    );
  } else if (
    macSigningEnv.APPLE_ID &&
    macSigningEnv.APPLE_PASSWORD &&
    macSigningEnv.APPLE_TEAM_ID
  ) {
    args.push(
      "--apple-id",
      macSigningEnv.APPLE_ID,
      "--password",
      macSigningEnv.APPLE_PASSWORD,
      "--team-id",
      macSigningEnv.APPLE_TEAM_ID,
    );
  } else if (macSigningEnv.APPLE_KEYCHAIN_PROFILE) {
    args.push("--keychain-profile", macSigningEnv.APPLE_KEYCHAIN_PROFILE);
  } else {
    return;
  }

  console.log(`[package] Notarizing DMG: ${path.basename(dmgPath)}`);
  const dmgDir = path.dirname(dmgPath);
  const maxAttempts = 3;
  let lastError: unknown;
  for (let attempt = 1; attempt <= maxAttempts; attempt += 1) {
    try {
      await runCommand(args, { cwd: dmgDir, env: { ...process.env, ...macSigningEnv } });
      lastError = undefined;
      break;
    } catch (err) {
      lastError = err;
      if (attempt < maxAttempts) {
        const delayMs = attempt * 5000;
        console.warn(
          `[package] notarytool submit attempt ${attempt}/${maxAttempts} failed; retrying in ${delayMs / 1000}s...`,
        );
        await Bun.sleep(delayMs);
      }
    }
  }
  if (lastError !== undefined) {
    throw lastError;
  }
  await runCommand(["xcrun", "stapler", "staple", dmgPath], { cwd: dmgDir });
}

async function normalizeGeneratedInstallerName(
  outDir: string,
  suffix: string,
  targetFileName: string,
): Promise<string | null> {
  const entries = await fs.readdir(outDir);
  const existing = entries.find((name) => name.endsWith(suffix));
  if (!existing) return null;
  if (existing === targetFileName) return path.join(outDir, existing);
  const srcPath = path.join(outDir, existing);
  const destPath = path.join(outDir, targetFileName);
  await fs.rename(srcPath, destPath);
  return destPath;
}

/**
 * Gives the Windows and Linux installers cargo-packager wrote into `outDir` their release
 * names and returns their paths. cargo-packager names Linux packages after the main executable
 * (`cowork-desktop_<version>_<arch>.AppImage` / `.deb`), while the update payloads listed in
 * `latest.json` are `Cowork_<version>_<arch>.AppImage` and `Cowork_<version>_<debArch>.deb`.
 */
export async function collectInstallerArtifacts(params: {
  platform: NodeJS.Platform;
  arch: string;
  version: string;
  outDir: string;
}): Promise<string[]> {
  const { platform, arch, version, outDir } = params;
  const artifacts: string[] = [];
  if (platform === "win32") {
    const normArch = normalizeArchName(arch) === "arm64" ? "arm64" : "x64";
    const renamedExe = await normalizeGeneratedInstallerName(
      outDir,
      "-setup.exe",
      resolveWindowsInstallerName(normArch, version),
    );
    if (renamedExe) artifacts.push(renamedExe);
    const renamedMsi = await normalizeGeneratedInstallerName(
      outDir,
      ".msi",
      `Cowork_${version}_${normArch}.msi`,
    );
    if (renamedMsi) artifacts.push(renamedMsi);
  } else if (platform === "linux") {
    const renamedAppImage = await normalizeGeneratedInstallerName(
      outDir,
      ".AppImage",
      resolveLinuxAppImageName(arch, version),
    );
    if (renamedAppImage) artifacts.push(renamedAppImage);
    const renamedDeb = await normalizeGeneratedInstallerName(
      outDir,
      ".deb",
      resolveLinuxDebName(arch, version),
    );
    if (renamedDeb) artifacts.push(renamedDeb);
  }
  return artifacts;
}

/**
 * Lays out what the NSIS installer puts in the install directory (`cowork-desktop.exe` at the
 * root plus the packager resources at their targets) so the Windows update payload unpacks over
 * an existing install.
 */
export async function stageWindowsInstallDir(params: {
  stagedDir: string;
  mainBinPath: string;
  destDir: string;
}): Promise<string> {
  await rmrf(params.destDir);
  await fs.mkdir(params.destDir, { recursive: true });
  const exePath = path.join(params.destDir, "cowork-desktop.exe");
  await fs.copyFile(params.mainBinPath, exePath);
  for (const mapping of resolveStagedResourceMappings(params.stagedDir)) {
    await copyFilteredDir(mapping.src, path.join(params.destDir, ...mapping.target.split("/")));
  }
  return exePath;
}

export function buildPackPayloadArgs(params: {
  srcDir: string;
  outPath: string;
  rootPrefix?: string;
}): string[] {
  const args = ["pack", "--src", params.srcDir, "--out", params.outPath];
  if (params.rootPrefix) {
    args.push("--root-prefix", params.rootPrefix);
  }
  return args;
}

export function resolveDesktopBinariesDir(params: {
  root: string;
  cargoTargetDir: string;
  rustTarget: string;
  binariesDir?: string;
}): string {
  return params.binariesDir
    ? path.resolve(params.root, params.binariesDir)
    : path.join(params.cargoTargetDir, params.rustTarget, "release");
}

// Omit `cowork-desktop`'s default `devtools` feature in release builds (already inert without
// `tooling`/`hot`); callers passing `--features tooling` still opt into `rune/devtools`.
export function buildDesktopCargoArgs(params: {
  rustTarget: string;
  includeServerSidecar: boolean;
}): string[] {
  if (params.includeServerSidecar) {
    return [
      "cargo",
      "build",
      "-p",
      "cowork-desktop",
      "-p",
      "cowork-server",
      "--bin",
      "cowork-desktop",
      "--bin",
      "cowork-server",
      "--release",
      "--locked",
      "--no-default-features",
      "--target",
      params.rustTarget,
    ];
  }
  return [
    "cargo",
    "build",
    "-p",
    "cowork-desktop",
    "--bin",
    "cowork-desktop",
    "--release",
    "--locked",
    "--no-default-features",
    "--target",
    params.rustTarget,
  ];
}

export function buildDesktopResourcesArgs(params: {
  root: string;
  platform: NodeJS.Platform;
  arch: string;
  prebuiltSidecarPath?: string;
}): string[] {
  const args = [
    "bun",
    "run",
    path.join(params.root, "scripts", "build_desktop_resources.ts"),
    "--platform",
    params.platform,
    "--arch",
    params.arch,
  ];
  if (params.prebuiltSidecarPath) {
    args.push("--sidecar-binary", params.prebuiltSidecarPath);
  }
  return args;
}

async function packageMacPostArtifacts(params: {
  arch: string;
  version: string;
  outDir: string;
  skipSign: boolean;
  skipNotarize: boolean;
  macSigning: ResolvedMacSigningCredentials;
  updaterTargets: readonly UpdaterTargetDescriptor[];
  coworkRelease: CoworkReleaseRunner;
}): Promise<string[]> {
  const {
    arch,
    version,
    outDir,
    skipSign,
    skipNotarize,
    macSigning,
    updaterTargets,
    coworkRelease,
  } = params;
  const normArch = normalizeArchName(arch);
  const appPath = path.join(outDir, "Cowork.app");
  const names = resolveMacArchiveNames(normArch, version);
  const dmgPath = path.join(outDir, names.dmgName);
  const payloadPath = path.join(outDir, names.updaterPayloadName);
  const zipPath = path.join(outDir, names.legacyZipName);

  const hasDmg = await pathExists(dmgPath);
  const hasApp = await pathExists(appPath);
  const packApp = hasApp && updaterTargets.some((t) => t.source === "pack-app");

  const dmgTask =
    hasDmg && !skipSign && !skipNotarize && macSigning.hasNotarizeCredentials
      ? notarizeAndStapleDmg(dmgPath, macSigning.env)
      : Promise.resolve();

  // cargo-packager has already codesigned Cowork.app, so the signed bundle is what ships.
  const packTask = packApp
    ? coworkRelease(
        buildPackPayloadArgs({
          srcDir: appPath,
          outPath: payloadPath,
          rootPrefix: "Cowork.app",
        }),
      )
    : Promise.resolve();

  // Legacy Electron installs read latest-mac.yml and expect a ditto-compressed -mac.zip.
  const zipTask = hasApp
    ? runCommand(["ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", "Cowork.app", zipPath], {
        cwd: outDir,
      })
    : Promise.resolve();

  const settled = await Promise.allSettled([dmgTask, packTask, zipTask]);
  for (const result of settled) {
    if (result.status === "rejected") throw result.reason;
  }

  const artifacts: string[] = [];
  if (hasDmg) artifacts.push(dmgPath);
  if (hasApp) artifacts.push(appPath, zipPath);
  if (packApp) artifacts.push(payloadPath);
  return artifacts;
}

export async function runRunePackage(
  options: {
    root?: string;
    argv?: readonly string[];
    env?: NodeJS.ProcessEnv;
    coworkRelease?: CoworkReleaseRunner;
  } = {},
) {
  const root = options.root ?? defaultRoot;
  const argv = options.argv ?? process.argv.slice(2);
  const env = options.env ?? process.env;
  const currentHostPlatform = hostPlatform();
  const currentHostArch = hostArch();
  const cli = parsePackageCliArgs(argv, env, currentHostPlatform, currentHostArch);

  if (cli.platform !== currentHostPlatform) {
    throw new Error(
      `Cross-OS packaging (${cli.platform} on ${currentHostPlatform} host) is not supported; run on a matching OS host.`,
    );
  }

  const version = await resolvePackageVersion(root, cli.version, env);
  const rustTarget = resolveRustCompileTarget(cli.platform, cli.arch);
  const platformKey = resolvePlatformKey(cli.platform, cli.arch);
  const isCrossArch = cli.arch !== currentHostArch;
  const cargoTargetDir = env.CARGO_TARGET_DIR?.trim()
    ? path.resolve(root, env.CARGO_TARGET_DIR.trim())
    : path.join(root, "target");

  const binariesDir = resolveDesktopBinariesDir({
    root,
    cargoTargetDir,
    rustTarget,
    binariesDir: cli.binariesDir,
  });

  const workDir = cli.outDir
    ? path.resolve(root, cli.outDir)
    : path.join(cargoTargetDir, "rune-package", platformKey);
  const outDir = path.join(workDir, "out");
  const stagedDir = path.join(workDir, "staged");

  const cargoPackagerBin = await findCargoPackagerBin(env);
  const buildEnv = resolveCargoBuildEnv(env, version);

  validateUpdaterPublicKey({
    requireSign: cli.requireSign,
    skipSign: cli.skipSign,
    updaterPublicKey: buildEnv.COWORK_UPDATER_PUBKEY,
  });

  const updaterTargets = resolveUpdaterTargets(cli.platform, cli.arch, version, cli.formats);
  const needsCoworkRelease = updaterTargets.some(
    (target) => target.source === "pack-app" || target.source === "pack-install-dir",
  );
  const managedCoworkRelease = options.coworkRelease
    ? undefined
    : createCoworkReleaseRunner({
        root,
        env: buildEnv,
        rustTarget: isCrossArch ? undefined : rustTarget,
      });
  const coworkRelease = options.coworkRelease ?? managedCoworkRelease!;

  const includeServerSidecar = !cli.skipResources;
  let prebuiltSidecarPath: string | undefined;
  if (!cli.skipBuild) {
    if (isCrossArch) {
      await runCommand(["rustup", "target", "add", rustTarget], { cwd: root, env: buildEnv });
    }
    const cargoArgs = buildDesktopCargoArgs({ rustTarget, includeServerSidecar });
    console.log(
      `[package] Building ${includeServerSidecar ? "cowork-desktop + cowork-server" : "cowork-desktop"} (${rustTarget}, v${version})...`,
    );
    await runCommand(cargoArgs, { cwd: root, env: buildEnv });
    if (includeServerSidecar) {
      const sidecarBinName = cli.platform === "win32" ? "cowork-server.exe" : "cowork-server";
      const builtSidecarPath = path.join(cargoTargetDir, rustTarget, "release", sidecarBinName);
      if (!(await pathExists(builtSidecarPath))) {
        throw new Error(`Missing built cowork-server sidecar binary at ${builtSidecarPath}.`);
      }
      prebuiltSidecarPath = builtSidecarPath;
    }
  }

  const mainBinName = cli.platform === "win32" ? "cowork-desktop.exe" : "cowork-desktop";
  let effectiveBinariesDir = binariesDir;
  let mainBinPath = path.join(effectiveBinariesDir, mainBinName);
  if (cli.skipBuild && !cli.binariesDir && !(await pathExists(mainBinPath))) {
    const legacyNativeDir = path.join(cargoTargetDir, "release");
    const legacyMainBinPath = path.join(legacyNativeDir, mainBinName);
    if (await pathExists(legacyMainBinPath)) {
      effectiveBinariesDir = legacyNativeDir;
      mainBinPath = legacyMainBinPath;
    }
  }
  if (!(await pathExists(mainBinPath))) {
    throw new Error(`Missing built cowork-desktop binary at ${mainBinPath}.`);
  }

  if (!cli.skipResources) {
    console.log(`[package] Staging runtime resources (${cli.platform}/${cli.arch})...`);
    await runCommand(
      buildDesktopResourcesArgs({
        root,
        platform: cli.platform,
        arch: cli.arch,
        prebuiltSidecarPath,
      }),
      { cwd: root, env: buildEnv },
    );
  }

  await fs.mkdir(workDir, { recursive: true });
  await rmrf(outDir);
  await fs.mkdir(outDir, { recursive: true });

  await stageRuntimeResources({
    root,
    platform: cli.platform,
    rustTarget,
    stagedDir,
  });

  let macSigning: ResolvedMacSigningCredentials = {
    env: {},
    hasCertificate: false,
    hasNotarizeCredentials: false,
    tempFilesToCleanup: [],
  };
  let windowsCleanup: (() => Promise<void>) | undefined;
  let windowsCertificateThumbprint: string | undefined;
  let windowsSignCommand: string | undefined;
  let coworkReleaseWarmup: Promise<string> | undefined;

  try {
    if (!cli.skipSign && cli.platform === "darwin") {
      macSigning = await prepareMacSigningEnv(env, {
        tempDir: workDir,
        skipNotarize: cli.skipNotarize,
      });
      if (cli.requireSign && (!macSigning.hasCertificate || !macSigning.signingIdentity)) {
        throw new Error(
          "--require-sign specified, but macOS signing certificate/identity is missing.",
        );
      }
      if (cli.requireSign && !cli.skipNotarize && !macSigning.hasNotarizeCredentials) {
        throw new Error(
          "--require-sign specified, but Apple notarization credentials are missing.",
        );
      }
    } else if (!cli.skipSign && cli.platform === "win32") {
      const winSign = await prepareWindowsAuthenticode(env, stagedDir, workDir);
      windowsCertificateThumbprint = winSign.thumbprint;
      windowsSignCommand = winSign.signCommand;
      windowsCleanup = winSign.cleanup;
      assertWindowsAuthenticodePolicy({
        requireSign: cli.requireSign,
        requireWindowsSign: cli.requireWindowsSign,
        hasWindowsSigningCreds: Boolean(windowsCertificateThumbprint || windowsSignCommand),
      });
    }

    let packagerBinariesDir = effectiveBinariesDir;
    if (cli.platform === "darwin") {
      // Stage the compiled Rust binary under the historical macOS executable name
      // (`Cowork`) so cargo-packager emits `Cowork.app/Contents/MacOS/Cowork`
      // and `CFBundleExecutable = Cowork` before inside-out codesigning/notarization.
      const macosBinariesDir = path.join(workDir, "macos-binaries");
      await rmrf(macosBinariesDir);
      await fs.mkdir(macosBinariesDir, { recursive: true });
      const stagedMacMainBin = path.join(macosBinariesDir, EXPECTED_MAC_EXECUTABLE_NAME);
      await fs.copyFile(mainBinPath, stagedMacMainBin);
      await fs.chmod(stagedMacMainBin, 0o755);
      packagerBinariesDir = macosBinariesDir;
    }

    const linuxMediaDir =
      cli.bundleMedia && cli.platform === "linux" && cli.formats.includes("appimage")
        ? await stageLinuxMedia({ arch: cli.arch, workDir })
        : undefined;
    const baseConfig = await loadPackagerBaseConfig(root);
    const resolvedConfig = buildPackagerConfig({
      root,
      baseConfig,
      version,
      outDir,
      binariesDir: packagerBinariesDir,
      stagedDir,
      targetTriple: rustTarget,
      macosSigningIdentity: macSigning.signingIdentity,
      windowsCertificateThumbprint,
      windowsSignCommand,
      linuxMediaDir,
    });

    const configPath = path.join(workDir, "packager.config.json");
    await fs.writeFile(configPath, `${JSON.stringify(resolvedConfig, null, 2)}\n`, "utf8");

    const packagerEnv = buildCargoPackagerEnv({
      buildEnv,
      macSigningEnv: macSigning.env,
      skipNotarize: cli.skipSign || cli.skipNotarize,
    });
    if (cli.platform === "linux" && cli.formats.includes("appimage")) {
      await ensureLinuxAppRunExecutable({ arch: cli.arch, env: packagerEnv });
    }

    // Start building `cowork-release` once the desktop/server Cargo build has released the target
    // lock so its compile overlaps with `cargo-packager` (NSIS/DMG creation).
    coworkReleaseWarmup =
      needsCoworkRelease && managedCoworkRelease ? managedCoworkRelease.warmup() : undefined;
    void coworkReleaseWarmup?.catch(() => undefined);

    console.log(
      `[package] Running cargo-packager (${platformKey}, formats: ${cli.formats.join(",")})...`,
    );
    await runCommand(
      [cargoPackagerBin, "--config", configPath, "--formats", cli.formats.join(",")],
      { cwd: root, env: packagerEnv },
    );

    const artifacts: string[] = [];
    if (cli.platform === "darwin") {
      artifacts.push(
        ...(await packageMacPostArtifacts({
          arch: cli.arch,
          version,
          outDir,
          skipSign: cli.skipSign,
          skipNotarize: cli.skipNotarize,
          macSigning,
          updaterTargets,
          coworkRelease,
        })),
      );
    } else {
      artifacts.push(
        ...(await collectInstallerArtifacts({
          platform: cli.platform,
          arch: cli.arch,
          version,
          outDir,
        })),
      );
      const installDirTarget = updaterTargets.find((t) => t.source === "pack-install-dir");
      if (installDirTarget) {
        const installDir = path.join(workDir, "install-dir");
        const exePath = await stageWindowsInstallDir({
          stagedDir,
          mainBinPath,
          destDir: installDir,
        });
        if (windowsSignCommand) {
          await signWindowsExesWithCommand([exePath], windowsSignCommand, installDir);
        } else if (windowsCertificateThumbprint) {
          await signWindowsExesWithThumbprint(
            [exePath],
            windowsCertificateThumbprint,
            env,
            installDir,
          );
        }
        const payloadPath = path.join(outDir, installDirTarget.fileName);
        console.log(`[package] Packing Windows update payload: ${installDirTarget.fileName}`);
        await coworkRelease(buildPackPayloadArgs({ srcDir: installDir, outPath: payloadPath }));
        artifacts.push(payloadPath);
      }
    }

    let updaterFragmentPath: string | null = null;
    if (updaterTargets.length > 0) {
      const payloads: Array<{ targetKey: string; filePath: string }> = [];
      for (const target of updaterTargets) {
        const filePath = path.join(outDir, target.fileName);
        if (!(await pathExists(filePath))) {
          throw new Error(
            `Expected updater payload for ${target.targetKey} not found: ${filePath}`,
          );
        }
        payloads.push({ targetKey: target.targetKey, filePath });
      }
      const fragment = await buildUpdaterFragment({ platformKey, version, payloads });
      updaterFragmentPath = path.join(outDir, updaterFragmentFileName(platformKey));
      await fs.writeFile(updaterFragmentPath, `${JSON.stringify(fragment, null, 2)}\n`, "utf8");
      console.log(
        `[package] Wrote ${path.basename(updaterFragmentPath)} (${fragment.targets.map((t) => t.targetKey).join(", ")})`,
      );
    }

    const summary = {
      platformKey,
      rustTarget,
      version,
      outDir,
      stagedDir,
      signedPlatform:
        cli.platform === "darwin"
          ? Boolean(macSigning.signingIdentity)
          : cli.platform === "win32"
            ? Boolean(windowsCertificateThumbprint || windowsSignCommand)
            : false,
      notarized:
        cli.platform === "darwin" && !cli.skipNotarize && macSigning.hasNotarizeCredentials,
      updaterPayload: Boolean(updaterFragmentPath),
      artifacts: artifacts.map((item) => path.basename(item)),
      updaterFragment: updaterFragmentPath ? path.basename(updaterFragmentPath) : null,
    };
    await fs.writeFile(
      path.join(outDir, `package-summary-${platformKey}.json`),
      `${JSON.stringify(summary, null, 2)}\n`,
      "utf8",
    );
    console.log(`[package] Complete (${platformKey}): ${outDir}`);
    for (const item of summary.artifacts) {
      console.log(`  - ${item}`);
    }
    return summary;
  } finally {
    await coworkReleaseWarmup?.catch(() => undefined);
    await windowsCleanup?.();
    for (const tempFile of macSigning.tempFilesToCleanup) {
      await fs.rm(tempFile, { recursive: true, force: true });
    }
  }
}

if (import.meta.main) {
  if (process.argv.includes("--help") || process.argv.includes("-h")) {
    console.log(
      [
        "Usage: bun run desktop:rune:package -- [options]",
        "",
        "Options:",
        "  --target <os-arch|triple>   Target platform (default: host OS/arch)",
        "  --platform <darwin|win32|linux>",
        "  --arch <arm64|x64>",
        "  --formats <a,b>             Comma-separated cargo-packager formats",
        "  --version <semver>          Override package version",
        "  --print-version             Print resolved package version and exit",
        "  --out-dir <path>            Override output root directory",
        "  --binaries-dir <path>       Override compiled binary directory",
        "  --skip-build                Reuse existing release binary",
        "  --skip-resources            Reuse existing dist/ and staged sidecar",
        "  --skip-sign / --unsigned    Skip codesign and notarization",
        "  --skip-notarize             Codesign without Apple notarization",
        "  --require-sign              Fail if platform signing credentials or COWORK_UPDATER_PUBKEY are missing",
        "  --require-windows-sign      Fail if Windows Authenticode credentials are missing",
        "  --bundle-media              Put GStreamer into the AppImage (Linux, needs Ubuntu packages)",
        "",
        "Update payloads are packed with cowork-release (COWORK_RELEASE_BIN, or built with",
        "`cargo build -p cowork-release --release`); updater-fragment-<platform>.json lists them.",
      ].join("\n"),
    );
    process.exit(0);
  }
  if (process.argv.includes("--print-version")) {
    const cli = parsePackageCliArgs(process.argv.slice(2));
    const version = await resolvePackageVersion(defaultRoot, cli.version, process.env);
    console.log(version);
    process.exit(0);
  }
  await runRunePackage().catch((err) => {
    console.error(err instanceof Error ? err.message : String(err));
    process.exit(1);
  });
}
