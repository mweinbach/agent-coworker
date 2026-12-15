import { describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import fs from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  assembleRuneRelease,
  LEGACY_MAC_FEED_NAME,
  LEGACY_WINDOWS_ARM64_FEED_NAME,
  LEGACY_WINDOWS_X64_FEED_NAME,
  type PackageSummaryRecord,
  parseLegacyElectronYaml,
  validatePackageSummaries,
  verifyAssembledReleaseDir,
} from "../scripts/assemble_rune_release";
import {
  assertWindowsAuthenticodePolicy,
  buildCargoPackagerEnv,
  buildDesktopCargoArgs,
  buildDesktopResourcesArgs,
  buildPackagerConfig,
  collectInstallerArtifacts,
  loadPackagerBaseConfig,
  parsePackageCliArgs,
  prepareMacSigningEnv,
  resolveCargoBuildEnv,
  resolveDesktopBinariesDir,
  resolveMacArchiveNames,
  resolvePackageVersion,
  resolvePlatformKey,
  resolveUpdaterPayloadDescriptor,
  resolveWindowsSigningInput,
  stageRuntimeResources,
  validateUpdaterSignKeys,
} from "../scripts/desktop_rune_package";
import {
  buildLatestJsonManifest,
  normalizeSemverVersion,
  readFragmentsFromDirectory,
  type UpdaterFragment,
  type UpdaterPlatformKey,
  validateLatestJsonManifest,
  validateMinisignPrivateKey,
  validateMinisignPublicKey,
} from "../scripts/desktop_rune_release_manifest";
import { parseFlagValue, resolveBuildTarget } from "../scripts/releaseBuildUtils";
import { scratchRoots } from "../src/platform/scratchRoots";
import { buildSidecarManifest, resolveStagedBinariesDir } from "../src/platform/sidecar";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const RAW_32_BYTE_ED25519_KEY = "/7bnXQ/dNs6ivvuDFPu0N2tyKgiIiuN2LUxE4UXKjB0=";

function makeSampleMinisignPublicKeyLine(): string {
  const bytes = Buffer.alloc(42, 0x2a);
  bytes[0] = 0x45; // 'E'
  bytes[1] = 0x64; // 'd'
  return bytes.toString("base64");
}

function makeSampleMinisignSecretBoxBase64(): string {
  const bytes = Buffer.alloc(158, 0x3b);
  bytes[0] = 0x45; // 'E'
  bytes[1] = 0x64; // 'd'
  bytes[2] = 0x53; // 'S'
  bytes[3] = 0x63; // 'c'
  bytes[4] = 0x42; // 'B'
  bytes[5] = 0x32; // '2'
  const box = `untrusted comment: minisign encrypted secret key\n${bytes.toString("base64")}\n`;
  return Buffer.from(box, "utf8").toString("base64");
}

async function makeTempDir(prefix: string): Promise<string> {
  return fs.mkdtemp(path.join(scratchRoots()[0] ?? "/tmp", prefix));
}

describe("cowork-desktop Packager.toml & entitlements", () => {
  test("Packager.toml declares expected identity and valid asset paths", async () => {
    const config = await loadPackagerBaseConfig(repoRoot);
    expect(config.name).toBe("cowork-desktop");
    expect(config.productName).toBe("Cowork");
    expect(config.identifier).toBe("com.cowork.desktop");

    const icons = config.icons as string[];
    expect(Array.isArray(icons)).toBe(true);
    expect(icons.length).toBeGreaterThanOrEqual(3);
    for (const relIcon of icons) {
      const stat = await fs.stat(path.join(repoRoot, relIcon));
      expect(stat.isFile()).toBe(true);
    }

    const macos = config.macos as { minimumSystemVersion?: string; entitlements?: string };
    expect(macos.minimumSystemVersion).toBe("12.0");
    expect(typeof macos.entitlements).toBe("string");
    const entitlementsPath = path.join(repoRoot, macos.entitlements ?? "");
    const entitlementsXml = await fs.readFile(entitlementsPath, "utf8");
    expect(entitlementsXml).toContain("com.apple.security.cs.allow-jit");
    expect(entitlementsXml).toContain("com.apple.security.cs.allow-unsigned-executable-memory");
    expect(entitlementsXml).toContain("com.apple.security.cs.disable-library-validation");
  });
});

describe("desktop_rune_package CLI and build config helpers", () => {
  test("parsePackageCliArgs parses target shorthands, formats, and unsigned mode", () => {
    const mac = parsePackageCliArgs(
      ["--target=macos-aarch64", "--unsigned", "--version", "1.4.0"],
      {},
      "darwin",
      "arm64",
    );
    expect(mac.platform).toBe("darwin");
    expect(mac.arch).toBe("arm64");
    expect(mac.formats).toEqual(["app", "dmg"]);
    expect(mac.skipSign).toBe(true);
    expect(mac.version).toBe("1.4.0");

    const win = parsePackageCliArgs(["--target", "x86_64-pc-windows-msvc"], {}, "win32", "x64");
    expect(win.platform).toBe("win32");
    expect(win.arch).toBe("x64");
    expect(win.formats).toEqual(["nsis"]);

    const linux = parsePackageCliArgs(
      ["--target", "linux-x64", "--formats=deb"],
      {},
      "linux",
      "x64",
    );
    expect(linux.platform).toBe("linux");
    expect(linux.arch).toBe("x64");
    expect(linux.formats).toEqual(["deb"]);

    expect(() =>
      parsePackageCliArgs(["--formats", "invalid-format"], {}, "darwin", "arm64"),
    ).toThrow(/Unsupported package format/);
  });

  test("supports --flag=value and --flag value forms and unifies desktop+sidecar release Cargo args", () => {
    expect(parseFlagValue(["--platform=darwin", "--arch=x64"], "--platform")).toBe("darwin");
    expect(parseFlagValue(["--platform", "darwin", "--arch", "x64"], "--arch")).toBe("x64");
    expect(() => parseFlagValue(["--platform="], "--platform")).toThrow(/Missing value/);
    expect(resolveBuildTarget(["--platform=darwin", "--arch=x64"], {})).toEqual({
      platform: "darwin",
      arch: "x64",
    });
    expect(resolveBuildTarget([], {}, "win32", "arm64")).toEqual({
      platform: "win32",
      arch: "arm64",
    });

    expect(
      resolveDesktopBinariesDir({
        root: repoRoot,
        cargoTargetDir: path.join(repoRoot, "target"),
        rustTarget: "aarch64-apple-darwin",
      }),
    ).toBe(path.join(repoRoot, "target", "aarch64-apple-darwin", "release"));
    expect(
      resolveDesktopBinariesDir({
        root: repoRoot,
        cargoTargetDir: path.join(repoRoot, "target"),
        rustTarget: "aarch64-apple-darwin",
        binariesDir: "custom/bin",
      }),
    ).toBe(path.resolve(repoRoot, "custom/bin"));

    expect(
      buildDesktopCargoArgs({
        rustTarget: "x86_64-unknown-linux-gnu",
        includeServerSidecar: true,
      }),
    ).toEqual([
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
      "--target",
      "x86_64-unknown-linux-gnu",
    ]);

    expect(
      buildDesktopCargoArgs({
        rustTarget: "x86_64-unknown-linux-gnu",
        includeServerSidecar: false,
      }),
    ).toEqual([
      "cargo",
      "build",
      "-p",
      "cowork-desktop",
      "--bin",
      "cowork-desktop",
      "--release",
      "--locked",
      "--target",
      "x86_64-unknown-linux-gnu",
    ]);

    expect(
      buildDesktopResourcesArgs({
        root: repoRoot,
        platform: "darwin",
        arch: "x64",
        prebuiltSidecarPath: "/tmp/cowork-server",
      }),
    ).toEqual([
      "bun",
      "run",
      path.join(repoRoot, "scripts", "build_desktop_resources.ts"),
      "--platform",
      "darwin",
      "--arch",
      "x64",
      "--sidecar-binary",
      "/tmp/cowork-server",
    ]);
  });

  test("gives Linux packages the names the updater payload is signed under", async () => {
    for (const [arch, packagerArch] of [
      ["x64", "x86_64"],
      ["arm64", "aarch64"],
    ] as const) {
      const outDir = await makeTempDir("cowork-rune-linux-artifacts-");
      try {
        // What cargo-packager writes: both packages are named after the main executable.
        const debName = `cowork-desktop_1.3.1_${arch === "arm64" ? "arm64" : "amd64"}.deb`;
        await fs.writeFile(path.join(outDir, `cowork-desktop_1.3.1_${packagerArch}.AppImage`), "");
        await fs.writeFile(path.join(outDir, debName), "");

        const artifacts = await collectInstallerArtifacts({
          platform: "linux",
          arch,
          version: "1.3.1",
          outDir,
        });

        const payload = resolveUpdaterPayloadDescriptor("linux", arch, "1.3.1", [
          "deb",
          "appimage",
        ]);
        if (!payload) throw new Error("expected a Linux updater payload");
        expect(artifacts.map((item) => path.basename(item))).toEqual([payload.fileName, debName]);
        expect((await fs.readdir(outDir)).sort()).toEqual([payload.fileName, debName].sort());
      } finally {
        await fs.rm(outDir, { recursive: true, force: true });
      }
    }
  });

  test("gives the Windows installer its release name and leaves Linux packages alone", async () => {
    const outDir = await makeTempDir("cowork-rune-windows-artifacts-");
    try {
      await fs.writeFile(path.join(outDir, "cowork-desktop_1.3.1_x64-setup.exe"), "");

      const artifacts = await collectInstallerArtifacts({
        platform: "win32",
        arch: "x64",
        version: "1.3.1",
        outDir,
      });

      const payload = resolveUpdaterPayloadDescriptor("win32", "x64", "1.3.1", ["nsis"]);
      if (!payload) throw new Error("expected a Windows updater payload");
      expect(artifacts.map((item) => path.basename(item))).toEqual([payload.fileName]);
    } finally {
      await fs.rm(outDir, { recursive: true, force: true });
    }
  });

  test("resolves platform keys, updater payload descriptors, and mac archive names", () => {
    expect(resolvePlatformKey("darwin", "arm64")).toBe("macos-aarch64");
    expect(resolvePlatformKey("darwin", "x64")).toBe("macos-x86_64");
    expect(resolvePlatformKey("win32", "x64")).toBe("windows-x86_64");
    expect(resolvePlatformKey("win32", "arm64")).toBe("windows-aarch64");
    expect(resolvePlatformKey("linux", "x64")).toBe("linux-x86_64");
    expect(resolvePlatformKey("linux", "arm64")).toBe("linux-aarch64");

    expect(resolveUpdaterPayloadDescriptor("darwin", "arm64", "v1.3.1", ["app", "dmg"])).toEqual({
      format: "app",
      fileName: "Cowork_1.3.1_aarch64.app.tar.gz",
    });
    expect(resolveUpdaterPayloadDescriptor("win32", "x64", "1.3.1", ["nsis"])).toEqual({
      format: "nsis",
      fileName: "Cowork_1.3.1_x64-setup.exe",
    });
    expect(resolveUpdaterPayloadDescriptor("linux", "x64", "1.3.1", ["deb", "appimage"])).toEqual({
      format: "appimage",
      fileName: "Cowork_1.3.1_x86_64.AppImage",
    });
    expect(resolveMacArchiveNames("arm64", "v1.3.1")).toEqual({
      dmgName: "Cowork_1.3.1_aarch64.dmg",
      updaterTarGzName: "Cowork_1.3.1_aarch64.app.tar.gz",
      legacyZipName: "Cowork_1.3.1_arm64-mac.zip",
    });
    expect(resolveMacArchiveNames("x64", "v1.3.1")).toEqual({
      dmgName: "Cowork_1.3.1_x64.dmg",
      updaterTarGzName: "Cowork_1.3.1_x64.app.tar.gz",
      legacyZipName: "Cowork_1.3.1_x64-mac.zip",
    });
  });

  test("resolveCargoBuildEnv forwards version, updater pubkey, and telemetry vars", () => {
    const buildEnv = resolveCargoBuildEnv(
      {
        COWORK_UPDATER_PUBKEY: "RWTestPublicKey123",
        COWORK_SENTRY_DSN: "https://example@sentry.invalid/1",
        COWORK_POSTHOG_KEY: "phc_test",
      },
      "v1.3.2",
    );
    expect(buildEnv.COWORK_APP_VERSION).toBe("1.3.2");
    expect(buildEnv.COWORK_UPDATER_PUBKEY).toBe("RWTestPublicKey123");
    expect(buildEnv.CARGO_PACKAGER_SIGN_PUBLIC_KEY).toBe("RWTestPublicKey123");
    expect(buildEnv.COWORK_SENTRY_DSN).toBe("https://example@sentry.invalid/1");
    expect(buildEnv.COWORK_POSTHOG_KEY).toBe("phc_test");
  });

  test("prepareMacSigningEnv writes temporary p8 key for PEM API key content and supports skipNotarize", async () => {
    const tempDir = await makeTempDir("cowork-mac-sign-");
    try {
      const creds = await prepareMacSigningEnv(
        {
          APPLE_SIGNING_IDENTITY: "Developer ID Application: Example (TEAM123)",
          APPLE_API_KEY_ID: "KEY1234567",
          APPLE_API_KEY: "-----BEGIN PRIVATE KEY-----\nTEST\n-----END PRIVATE KEY-----\n",
          APPLE_API_KEY_ISSUER: "issuer-uuid-123",
        },
        { tempDir },
      );
      expect(creds.hasCertificate).toBe(true);
      expect(creds.hasNotarizeCredentials).toBe(true);
      expect(creds.signingIdentity).toBe("Developer ID Application: Example (TEAM123)");
      expect(creds.env.APPLE_API_KEY).toBe("KEY1234567");
      expect(creds.env.APPLE_API_ISSUER).toBe("issuer-uuid-123");
      expect(creds.tempFilesToCleanup.length).toBe(1);
      const writtenP8 = await fs.readFile(creds.env.APPLE_API_KEY_PATH, "utf8");
      expect(writtenP8).toContain("-----BEGIN PRIVATE KEY-----");

      const noNotarize = await prepareMacSigningEnv(
        {
          APPLE_ID: "dev@example.com",
          APPLE_APP_SPECIFIC_PASSWORD: "abcd-efgh",
          APPLE_TEAM_ID: "TEAM123",
        },
        { tempDir, skipNotarize: true, platform: "darwin" },
      );
      expect(noNotarize.hasNotarizeCredentials).toBe(false);

      const strippedEnv = buildCargoPackagerEnv({
        buildEnv: {
          COWORK_APP_VERSION: "1.3.1",
          APPLE_API_KEY: "KEY123",
          APPLE_API_KEY_PATH: "/tmp/AuthKey.p8",
          APPLE_API_ISSUER: "issuer-1",
          APPLE_ID: "dev@example.com",
          APPLE_PASSWORD: "pw",
          APPLE_APP_SPECIFIC_PASSWORD: "app-pw",
          APPLE_TEAM_ID: "TEAM123",
          APPLE_KEYCHAIN_PROFILE: "notary-profile",
        },
        macSigningEnv: {
          APPLE_SIGNING_IDENTITY: "Developer ID Application: Example",
        },
        skipNotarize: true,
      });
      expect(strippedEnv.APPLE_SIGNING_IDENTITY).toBe("Developer ID Application: Example");
      expect(strippedEnv.APPLE_API_KEY).toBeUndefined();
      expect(strippedEnv.APPLE_API_KEY_PATH).toBeUndefined();
      expect(strippedEnv.APPLE_API_ISSUER).toBeUndefined();
      expect(strippedEnv.APPLE_ID).toBeUndefined();
      expect(strippedEnv.APPLE_PASSWORD).toBeUndefined();
      expect(strippedEnv.APPLE_APP_SPECIFIC_PASSWORD).toBeUndefined();
      expect(strippedEnv.APPLE_TEAM_ID).toBeUndefined();
      expect(strippedEnv.APPLE_KEYCHAIN_PROFILE).toBeUndefined();

      // GitHub Actions passes unset optional secrets as empty strings ("").
      // Ensure CSC_KEY_PASSWORD and APPLE_APP_SPECIFIC_PASSWORD fallbacks work
      // and empty Apple ID vars cannot shadow API key auth in cargo-packager.
      const ciFallbackCreds = await prepareMacSigningEnv(
        {
          APPLE_CERTIFICATE: "",
          APPLE_CERTIFICATE_PASSWORD: "",
          APPLE_SIGNING_IDENTITY: "Developer ID Application: Example (TEAM123)",
          CSC_LINK: Buffer.from("dummy-p12-bytes").toString("base64"),
          CSC_KEY_PASSWORD: "csc-secret-password",
          APPLE_ID: "",
          APPLE_PASSWORD: "",
          APPLE_APP_SPECIFIC_PASSWORD: "",
          APPLE_TEAM_ID: "",
          APPLE_API_KEY_ID: "KEY999",
          APPLE_API_KEY: "-----BEGIN PRIVATE KEY-----\nTEST\n-----END PRIVATE KEY-----\n",
          APPLE_API_ISSUER: "issuer-uuid-999",
        },
        { tempDir, platform: "linux" },
      );
      expect(ciFallbackCreds.env.APPLE_CERTIFICATE_PASSWORD).toBe("csc-secret-password");
      expect(ciFallbackCreds.hasNotarizeCredentials).toBe(true);
      expect(ciFallbackCreds.env.APPLE_API_KEY).toBe("KEY999");

      const packagerEnv = buildCargoPackagerEnv({
        buildEnv: {
          COWORK_APP_VERSION: "1.3.1",
          APPLE_ID: "",
          APPLE_PASSWORD: "",
          APPLE_TEAM_ID: "",
          APPLE_KEYCHAIN_PROFILE: "",
          APPLE_CERTIFICATE: "",
          APPLE_CERTIFICATE_PASSWORD: "",
        },
        macSigningEnv: ciFallbackCreds.env,
        skipNotarize: false,
      });
      expect(packagerEnv.APPLE_API_KEY).toBe("KEY999");
      expect(packagerEnv.APPLE_API_ISSUER).toBe("issuer-uuid-999");
      expect(packagerEnv.APPLE_API_KEY_PATH).toBe(ciFallbackCreds.env.APPLE_API_KEY_PATH);
      expect(packagerEnv.APPLE_CERTIFICATE_PASSWORD).toBe("csc-secret-password");
      expect(packagerEnv.APPLE_ID).toBeUndefined();
      expect(packagerEnv.APPLE_PASSWORD).toBeUndefined();
      expect(packagerEnv.APPLE_TEAM_ID).toBeUndefined();
      expect(packagerEnv.APPLE_KEYCHAIN_PROFILE).toBeUndefined();

      const appleIdFallback = await prepareMacSigningEnv(
        {
          APPLE_ID: "dev@example.com",
          APPLE_PASSWORD: "",
          APPLE_APP_SPECIFIC_PASSWORD: "app-specific-pw",
          APPLE_TEAM_ID: "TEAM123",
        },
        { tempDir, platform: "linux" },
      );
      expect(appleIdFallback.hasNotarizeCredentials).toBe(true);
      expect(appleIdFallback.env.APPLE_PASSWORD).toBe("app-specific-pw");
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });

  test("validateUpdaterSignKeys enforces presence and Minisign format for private and public keys", () => {
    const validPub = makeSampleMinisignPublicKeyLine();
    const validPriv = makeSampleMinisignSecretBoxBase64();

    expect(() =>
      validateUpdaterSignKeys({
        requireSign: true,
        skipSign: false,
        minisignPrivateKey: validPriv,
        updaterPublicKey: undefined,
      }),
    ).toThrow(/COWORK_UPDATER_PUBKEY/);

    expect(() =>
      validateUpdaterSignKeys({
        requireSign: true,
        skipSign: false,
        minisignPrivateKey: undefined,
        updaterPublicKey: validPub,
      }),
    ).toThrow(/CARGO_PACKAGER_SIGN_PRIVATE_KEY/);

    expect(() =>
      validateUpdaterSignKeys({
        requireSign: true,
        skipSign: true,
      }),
    ).not.toThrow();

    expect(() =>
      validateUpdaterSignKeys({
        requireSign: true,
        skipSign: false,
        minisignPrivateKey: validPriv,
        updaterPublicKey: validPub,
      }),
    ).not.toThrow();

    expect(() =>
      validateUpdaterSignKeys({
        requireSign: true,
        skipSign: false,
        minisignPrivateKey: validPriv,
        updaterPublicKey: RAW_32_BYTE_ED25519_KEY,
      }),
    ).toThrow(/cargo packager signer generate/);

    expect(() =>
      validateUpdaterSignKeys({
        requireSign: false,
        skipSign: false,
        minisignPrivateKey: RAW_32_BYTE_ED25519_KEY,
        updaterPublicKey: validPub,
      }),
    ).toThrow(/cargo packager signer generate/);
  });

  test("buildPackagerConfig toggles signing fields cleanly without external windows-sandbox bundle", async () => {
    const baseConfig = await loadPackagerBaseConfig(repoRoot);
    const unsigned = buildPackagerConfig({
      root: repoRoot,
      baseConfig,
      version: "1.3.1",
      outDir: "/tmp/out",
      binariesDir: "/tmp/bin",
      stagedDir: "/tmp/staged",
      targetTriple: "aarch64-apple-darwin",
    });
    expect(unsigned.macos?.signingIdentity).toBeUndefined();
    expect(unsigned.windows?.certificateThumbprint).toBeUndefined();
    expect(unsigned.binaries).toEqual([{ path: "Cowork", main: true }]);
    expect(unsigned.identifier).toBe("com.cowork.desktop");
    expect(unsigned.productName).toBe("Cowork");
    expect(unsigned.resources.map((item) => item.target)).toEqual([
      "dist/prompts",
      "dist/config",
      "dist/skills",
      "dist/workflows",
      "binaries",
      "tray",
    ]);

    const winSigned = buildPackagerConfig({
      root: repoRoot,
      baseConfig,
      version: "1.3.1",
      outDir: "/tmp/out",
      binariesDir: "/tmp/bin",
      stagedDir: "/tmp/staged",
      targetTriple: "x86_64-pc-windows-msvc",
      windowsCertificateThumbprint: "ABCDEF123456",
    });
    expect(winSigned.windows?.certificateThumbprint).toBe("ABCDEF123456");
    expect(winSigned.binaries).toEqual([{ path: "cowork-desktop", main: true }]);
    expect(winSigned.resources.map((item) => item.target)).not.toContain("windows-sandbox");
  });

  test("resolvePackageVersion reads Packager.toml without apps/desktop and honors overrides", async () => {
    const tempRoot = await makeTempDir("cowork-version-");
    try {
      const packagerDir = path.join(tempRoot, "crates", "cowork-desktop", "packaging");
      await fs.mkdir(packagerDir, { recursive: true });
      await fs.writeFile(
        path.join(packagerDir, "Packager.toml"),
        'name = "cowork-desktop"\nversion = "2.4.0"\n',
        "utf8",
      );
      await fs.writeFile(
        path.join(tempRoot, "package.json"),
        JSON.stringify({ name: "agent-coworker", version: "1.0.0" }),
        "utf8",
      );

      expect(await resolvePackageVersion(tempRoot, undefined, {})).toBe("2.4.0");
      expect(
        await resolvePackageVersion(tempRoot, undefined, { COWORK_APP_VERSION: "v2.5.0" }),
      ).toBe("2.5.0");
      expect(await resolvePackageVersion(tempRoot, "2.6.0", { COWORK_APP_VERSION: "2.5.0" })).toBe(
        "2.6.0",
      );

      // Even if a conflicting apps/desktop/package.json exists, Packager.toml stays authoritative.
      await fs.mkdir(path.join(tempRoot, "apps", "desktop"), { recursive: true });
      await fs.writeFile(
        path.join(tempRoot, "apps", "desktop", "package.json"),
        JSON.stringify({ name: "desktop", version: "9.9.9" }),
        "utf8",
      );
      expect(await resolvePackageVersion(tempRoot, undefined, {})).toBe("2.4.0");
    } finally {
      await fs.rm(tempRoot, { recursive: true, force: true });
    }
  });

  test("native packaging, staging, and release workflows have no apps/desktop inputs", async () => {
    const baseConfig = await loadPackagerBaseConfig(repoRoot);
    expect(await resolvePackageVersion(repoRoot, undefined, {})).toBe(
      normalizeSemverVersion(String(baseConfig.version)),
    );

    const independentFiles = [
      "scripts/desktop_rune_package.ts",
      "scripts/desktop_rune_release_manifest.ts",
      "scripts/assemble_rune_release.ts",
      "scripts/build_desktop_resources.ts",
      "scripts/build_cowork_server_binary.ts",
      "scripts/workspaceRustBinary.ts",
      ".github/workflows/desktop-rune-release.yml",
      ".github/workflows/cowork-server-release.yml",
    ];
    for (const relPath of independentFiles) {
      const content = await fs.readFile(path.join(repoRoot, relPath), "utf8");
      expect(content, `${relPath} must not depend on apps/desktop`).not.toContain("apps/desktop");
      expect(content, `${relPath} must not join apps/desktop paths`).not.toMatch(
        /path\.join\([^)]*"apps"[^)]*"desktop"/,
      );
    }

    const runeWorkflow = await fs.readFile(
      path.join(repoRoot, ".github", "workflows", "desktop-rune-release.yml"),
      "utf8",
    );
    expect(runeWorkflow).toContain("desktop_rune_package.ts --print-version");
  });

  test("stageRuntimeResources stages dist/sidecar/tray without apps/desktop or external sandbox helpers", async () => {
    const tempRoot = await makeTempDir("cowork-stage-");
    try {
      for (const subdir of ["prompts", "config", "skills", "workflows"]) {
        const dir = path.join(tempRoot, "dist", subdir);
        await fs.mkdir(dir, { recursive: true });
        await fs.writeFile(path.join(dir, "sample.txt"), `hello-${subdir}\n`, "utf8");
        await fs.writeFile(path.join(dir, "ignored.js.map"), "sourcemap", "utf8");
      }

      const binSrcDir = resolveStagedBinariesDir(tempRoot);
      await fs.mkdir(binSrcDir, { recursive: true });
      await fs.writeFile(
        path.join(binSrcDir, "cowork-server-x86_64-pc-windows-msvc.exe"),
        "server-bin",
      );
      await fs.writeFile(
        path.join(binSrcDir, "cowork-server-manifest.json"),
        JSON.stringify(buildSidecarManifest("win32", "x64")),
      );

      const iconsDir = path.join(tempRoot, "crates", "cowork-desktop", "packaging", "icons");
      await fs.mkdir(iconsDir, { recursive: true });
      await fs.writeFile(path.join(iconsDir, "icon.png"), "png");
      await fs.writeFile(path.join(iconsDir, "icon.ico"), "ico");

      const stagedDir = path.join(tempRoot, "staged");
      await stageRuntimeResources({
        root: tempRoot,
        platform: "win32",
        rustTarget: "x86_64-pc-windows-msvc",
        stagedDir,
      });

      const ignoredMapExists = await fs
        .stat(path.join(stagedDir, "dist", "prompts", "ignored.js.map"))
        .then(() => true)
        .catch(() => false);
      expect(ignoredMapExists).toBe(false);

      expect(
        await fs.readFile(
          path.join(stagedDir, "binaries", "cowork-server-x86_64-pc-windows-msvc.exe"),
          "utf8",
        ),
      ).toBe("server-bin");

      // Reject a mismatched sidecar manifest instead of packaging stale wrong-target artifacts.
      await fs.writeFile(
        path.join(binSrcDir, "cowork-server-manifest.json"),
        JSON.stringify(buildSidecarManifest("darwin", "arm64")),
      );
      await expect(
        stageRuntimeResources({
          root: tempRoot,
          platform: "win32",
          rustTarget: "x86_64-pc-windows-msvc",
          stagedDir,
        }),
      ).rejects.toThrow(/does not match target/);
    } finally {
      await fs.rm(tempRoot, { recursive: true, force: true });
    }
  });

  test("resolveWindowsSigningInput strictly isolates Windows credentials from macOS CSC_LINK", () => {
    // Must NEVER consume macOS CSC_LINK / CSC_KEY_PASSWORD.
    expect(
      resolveWindowsSigningInput({
        CSC_LINK: "base64-macos-developer-id-p12",
        CSC_KEY_PASSWORD: "mac-password",
      }),
    ).toEqual({ kind: "none" });

    expect(
      resolveWindowsSigningInput({
        WIN_CSC_LINK: "base64-win-authenticode-pfx",
        WIN_CSC_KEY_PASSWORD: "win-password",
        CSC_LINK: "base64-macos-p12",
      }),
    ).toEqual({
      kind: "pfx",
      pfx: "base64-win-authenticode-pfx",
      pfxPassword: "win-password",
    });

    expect(
      resolveWindowsSigningInput({
        WINDOWS_CERTIFICATE_THUMBPRINT: "ABCDEF123456",
        WIN_CSC_LINK: "ignored-when-thumbprint-set",
      }),
    ).toEqual({
      kind: "thumbprint",
      thumbprint: "ABCDEF123456",
    });

    expect(
      resolveWindowsSigningInput({
        WINDOWS_SIGN_COMMAND: "signtool sign %1",
        WINDOWS_CERTIFICATE_THUMBPRINT: "ABCDEF123456",
      }),
    ).toEqual({
      kind: "command",
      signCommand: "signtool sign %1",
    });
  });
});

describe("desktop_rune_release_manifest latest.json aggregation", () => {
  test("aggregates fragments from subdirectories and validates all 6 platforms", async () => {
    const tempDir = await makeTempDir("cowork-manifest-");
    try {
      const sampleFragments: UpdaterFragment[] = [
        {
          platformKey: "macos-aarch64",
          version: "1.3.1",
          format: "app",
          fileName: "Cowork_1.3.1_aarch64.app.tar.gz",
          signature: "sig-mac-arm",
        },
        {
          platformKey: "macos-x86_64",
          version: "1.3.1",
          format: "app",
          fileName: "Cowork_1.3.1_x64.app.tar.gz",
          signature: "sig-mac-x64",
        },
        {
          platformKey: "windows-x86_64",
          version: "1.3.1",
          format: "nsis",
          fileName: "Cowork_1.3.1_x64-setup.exe",
          signature: "sig-win-x64",
        },
        {
          platformKey: "windows-aarch64",
          version: "1.3.1",
          format: "nsis",
          fileName: "Cowork_1.3.1_arm64-setup.exe",
          signature: "sig-win-arm64",
        },
        {
          platformKey: "linux-x86_64",
          version: "1.3.1",
          format: "appimage",
          fileName: "Cowork_1.3.1_x86_64.AppImage",
          signature: "sig-linux-x64",
        },
        {
          platformKey: "linux-aarch64",
          version: "1.3.1",
          format: "appimage",
          fileName: "Cowork_1.3.1_aarch64.AppImage",
          signature: "sig-linux-arm64",
        },
      ];

      for (const fragment of sampleFragments) {
        const subDir = path.join(tempDir, `desktop-rune-${fragment.platformKey}`);
        await fs.mkdir(subDir, { recursive: true });
        await fs.writeFile(
          path.join(subDir, `updater-fragment-${fragment.platformKey}.json`),
          JSON.stringify(fragment),
        );
      }

      const loaded = await readFragmentsFromDirectory(tempDir);
      expect(loaded.length).toBe(6);

      const manifest = buildLatestJsonManifest({
        version: "v1.3.1",
        tag: "desktop-rune-v1.3.1",
        pubDate: "2026-11-15T12:00:00Z",
        notes: "Cowork Rune 1.3.1",
        fragments: loaded,
      });

      expect(manifest.version).toBe("1.3.1");
      expect(manifest.notes).toBe("Cowork Rune 1.3.1");
      expect(manifest.platforms["macos-aarch64"]).toEqual({
        url: "https://github.com/mweinbach/agent-coworker/releases/download/desktop-rune-v1.3.1/Cowork_1.3.1_aarch64.app.tar.gz",
        signature: "sig-mac-arm",
        format: "app",
      });
      expect(Object.keys(manifest.platforms)).toHaveLength(6);
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });

  test("rejects version mismatches, duplicate platforms, empty signatures, and invalid URLs", () => {
    expect(normalizeSemverVersion("v1.3.1")).toBe("1.3.1");
    expect(() =>
      buildLatestJsonManifest({
        version: "1.3.1",
        tag: "desktop-rune-v1.3.1",
        pubDate: "2026-11-15T12:00:00Z",
        fragments: [
          {
            platformKey: "macos-aarch64",
            version: "1.3.2",
            format: "app",
            fileName: "Cowork_1.3.2_aarch64.app.tar.gz",
            signature: "sig",
          },
        ],
      }),
    ).toThrow(/expected 1\.3\.1/);

    expect(() =>
      buildLatestJsonManifest({
        version: "1.3.1",
        tag: "desktop-rune-v1.3.1",
        pubDate: "2026-11-15T12:00:00Z",
        fragments: [
          {
            platformKey: "macos-aarch64",
            version: "1.3.1",
            format: "app",
            fileName: "a.tar.gz",
            signature: "   ",
          },
        ],
      }),
    ).toThrow(/Empty signature/);

    expect(() =>
      validateLatestJsonManifest({
        version: "1.3.1",
        pub_date: "2026-11-15T12:00:00Z",
        platforms: {
          "macos-aarch64": {
            url: "http://insecure.example/Cowork.app.tar.gz",
            signature: "sig",
            format: "app",
          },
        },
      }),
    ).toThrow(/https:\/\//);
  });
});

describe("Minisign updater key validation", () => {
  test("validateMinisignPublicKey accepts RW..., untrusted comment block, and base64 box; rejects raw 32-byte Ed25519 keys", () => {
    const rwKey = makeSampleMinisignPublicKeyLine();
    expect(rwKey.startsWith("RW")).toBe(true);
    const rawBlock = `untrusted comment: minisign public key 1122334455667788\n${rwKey}\n`;
    const base64Block = Buffer.from(rawBlock, "utf8").toString("base64");
    const base64Line = Buffer.from(rwKey, "utf8").toString("base64");

    expect(() => validateMinisignPublicKey(rwKey)).not.toThrow();
    expect(() => validateMinisignPublicKey(rawBlock)).not.toThrow();
    expect(() => validateMinisignPublicKey(base64Block)).not.toThrow();
    expect(() => validateMinisignPublicKey(base64Line)).not.toThrow();

    expect(() => validateMinisignPublicKey(RAW_32_BYTE_ED25519_KEY)).toThrow(
      /raw 32-byte Ed25519 key[\s\S]*cargo packager signer generate/,
    );
    expect(() => validateMinisignPublicKey("")).toThrow(/cargo packager signer generate/);
    expect(() => validateMinisignPublicKey("untrusted comment: bad\nnot-a-key")).toThrow(
      /cargo packager signer generate/,
    );

    const wrongAlg = Buffer.alloc(42, 0x2a);
    wrongAlg[0] = 0x55; // 'U'
    wrongAlg[1] = 0x30; // '0'
    expect(() => validateMinisignPublicKey(wrongAlg.toString("base64"))).toThrow(
      /cargo packager signer generate/,
    );
  });

  test("validateMinisignPrivateKey accepts existing key files and base64 secret boxes; rejects raw keys", async () => {
    const validBox = makeSampleMinisignSecretBoxBase64();
    expect(() => validateMinisignPrivateKey(validBox)).not.toThrow();

    const tempDir = await makeTempDir("cowork-minisign-priv-");
    try {
      const keyFile = path.join(tempDir, "updater.key");
      await fs.writeFile(keyFile, `${validBox}\n`, "utf8");
      expect(() => validateMinisignPrivateKey(keyFile)).not.toThrow();

      const badKeyFile = path.join(tempDir, "raw.key");
      await fs.writeFile(badKeyFile, RAW_32_BYTE_ED25519_KEY, "utf8");
      expect(() => validateMinisignPrivateKey(badKeyFile)).toThrow(
        /cargo packager signer generate/,
      );
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }

    expect(() => validateMinisignPrivateKey(RAW_32_BYTE_ED25519_KEY)).toThrow(
      /cargo packager signer generate/,
    );
    const rawTextBox = Buffer.from(validBox, "base64").toString("utf8");
    expect(() => validateMinisignPrivateKey(rawTextBox)).toThrow(/base64-encoded UTF-8/);

    const pubKeyBoxBase64 = Buffer.from(
      `untrusted comment: minisign public key\n${makeSampleMinisignPublicKeyLine()}\n`,
      "utf8",
    ).toString("base64");
    expect(() => validateMinisignPrivateKey(pubKeyBoxBase64)).toThrow(
      /cargo packager signer generate/,
    );
  });

  test("assemble_rune_release CLI validates --pubkey on check-version and check-pubkey", () => {
    const validPub = makeSampleMinisignPublicKeyLine();
    const ok = Bun.spawnSync(
      [
        process.execPath,
        path.join(repoRoot, "scripts", "assemble_rune_release.ts"),
        "check-version",
        "--version",
        "1.4.0",
        "--tag",
        "v1.4.0",
        "--pubkey",
        validPub,
      ],
      { cwd: repoRoot, stdout: "pipe", stderr: "pipe" },
    );
    expect(ok.exitCode).toBe(0);

    const bad = Bun.spawnSync(
      [
        process.execPath,
        path.join(repoRoot, "scripts", "assemble_rune_release.ts"),
        "check-pubkey",
        "--pubkey",
        RAW_32_BYTE_ED25519_KEY,
      ],
      { cwd: repoRoot, stdout: "pipe", stderr: "pipe" },
    );
    expect(bad.exitCode).not.toBe(0);
    expect(bad.stderr.toString()).toContain("cargo packager signer generate");
  });
});

interface SeededPlatformFixture {
  platformKey: UpdaterPlatformKey;
  format: UpdaterFragment["format"];
  payloadFile: string;
  payloadBytes: string;
  extraFiles?: Array<{ name: string; content: string }>;
  signedPlatform: boolean;
  notarized: boolean;
  signedUpdater: boolean;
}

function buildCompletePlatformFixtures(
  version: string,
  windowsSignedPlatform: boolean,
): SeededPlatformFixture[] {
  return [
    {
      platformKey: "macos-aarch64",
      format: "app",
      payloadFile: `Cowork_${version}_aarch64.app.tar.gz`,
      payloadBytes: "mac-arm64-tarball-bytes",
      extraFiles: [
        { name: `Cowork_${version}_aarch64.dmg`, content: "mac-arm64-dmg-bytes" },
        { name: `Cowork_${version}_arm64-mac.zip`, content: "mac-arm64-zip-payload-v1" },
      ],
      signedPlatform: true,
      notarized: true,
      signedUpdater: true,
    },
    {
      platformKey: "macos-x86_64",
      format: "app",
      payloadFile: `Cowork_${version}_x64.app.tar.gz`,
      payloadBytes: "mac-x64-tarball-bytes",
      extraFiles: [
        { name: `Cowork_${version}_x64.dmg`, content: "mac-x64-dmg-bytes" },
        { name: `Cowork_${version}_x64-mac.zip`, content: "mac-x64-zip-payload-v1" },
      ],
      signedPlatform: true,
      notarized: true,
      signedUpdater: true,
    },
    {
      platformKey: "windows-x86_64",
      format: "nsis",
      payloadFile: `Cowork_${version}_x64-setup.exe`,
      payloadBytes: "win-x64-nsis-installer-payload",
      signedPlatform: windowsSignedPlatform,
      notarized: false,
      signedUpdater: true,
    },
    {
      platformKey: "windows-aarch64",
      format: "nsis",
      payloadFile: `Cowork_${version}_arm64-setup.exe`,
      payloadBytes: "win-arm64-nsis-installer-payload",
      signedPlatform: windowsSignedPlatform,
      notarized: false,
      signedUpdater: true,
    },
    {
      platformKey: "linux-x86_64",
      format: "appimage",
      payloadFile: `Cowork_${version}_x86_64.AppImage`,
      payloadBytes: "linux-x64-appimage-bytes",
      extraFiles: [{ name: `cowork-desktop_${version}_amd64.deb`, content: "linux-x64-deb" }],
      signedPlatform: false,
      notarized: false,
      signedUpdater: true,
    },
    {
      platformKey: "linux-aarch64",
      format: "appimage",
      payloadFile: `Cowork_${version}_aarch64.AppImage`,
      payloadBytes: "linux-arm64-appimage-bytes",
      extraFiles: [{ name: `cowork-desktop_${version}_arm64.deb`, content: "linux-arm64-deb" }],
      signedPlatform: false,
      notarized: false,
      signedUpdater: true,
    },
  ];
}

async function seedArtifactsDirectory(
  artifactsDir: string,
  version: string,
  fixtures: readonly SeededPlatformFixture[],
): Promise<void> {
  for (const item of fixtures) {
    const dir = path.join(artifactsDir, `desktop-rune-${item.platformKey}`);
    await fs.mkdir(dir, { recursive: true });
    await fs.writeFile(path.join(dir, item.payloadFile), item.payloadBytes, "utf8");
    const sigText = `sig-${item.platformKey}`;
    await fs.writeFile(path.join(dir, `${item.payloadFile}.sig`), `${sigText}\n`, "utf8");
    const artifacts = [item.payloadFile, `${item.payloadFile}.sig`];
    for (const extra of item.extraFiles ?? []) {
      await fs.writeFile(path.join(dir, extra.name), extra.content, "utf8");
      artifacts.push(extra.name);
    }
    const fragment: UpdaterFragment = {
      platformKey: item.platformKey,
      version,
      format: item.format,
      fileName: item.payloadFile,
      signature: sigText,
    };
    await fs.writeFile(
      path.join(dir, `updater-fragment-${item.platformKey}.json`),
      JSON.stringify(fragment),
      "utf8",
    );
    const summary: PackageSummaryRecord = {
      platformKey: item.platformKey,
      version,
      signedPlatform: item.signedPlatform,
      notarized: item.notarized,
      signedUpdater: item.signedUpdater,
      artifacts,
      updaterFragment: `updater-fragment-${item.platformKey}.json`,
    };
    await fs.writeFile(
      path.join(dir, `package-summary-${item.platformKey}.json`),
      JSON.stringify(summary),
      "utf8",
    );
  }
}

describe("Windows Authenticode signing policy and legacy Electron handoff feeds", () => {
  test("parses --require-windows-sign and enforces default warn vs strict fail-closed policy", () => {
    expect(
      parsePackageCliArgs(["--target=windows-x64", "--require-sign"], {}, "win32", "x64")
        .requireWindowsSign,
    ).toBe(false);
    expect(
      parsePackageCliArgs(
        ["--target=windows-x64", "--require-sign", "--require-windows-sign"],
        {},
        "win32",
        "x64",
      ).requireWindowsSign,
    ).toBe(true);

    const warnings: string[] = [];
    expect(() =>
      assertWindowsAuthenticodePolicy({
        requireSign: true,
        requireWindowsSign: false,
        hasWindowsSigningCreds: false,
        warn: (msg) => warnings.push(msg),
      }),
    ).not.toThrow();
    expect(warnings.some((msg) => msg.startsWith("::warning::"))).toBe(true);

    expect(() =>
      assertWindowsAuthenticodePolicy({
        requireSign: true,
        requireWindowsSign: true,
        hasWindowsSigningCreds: false,
      }),
    ).toThrow(/--require-windows-sign/);

    expect(() =>
      assertWindowsAuthenticodePolicy({
        requireSign: true,
        requireWindowsSign: true,
        hasWindowsSigningCreds: true,
      }),
    ).not.toThrow();
  });

  test("validatePackageSummaries requires Minisign on all platforms and macOS notarization while gating Windows Authenticode behind requireWindowsSign", () => {
    const version = "1.4.0";
    const summaries: PackageSummaryRecord[] = buildCompletePlatformFixtures(version, false).map(
      (item) => ({
        platformKey: item.platformKey,
        version,
        signedPlatform: item.signedPlatform,
        notarized: item.notarized,
        signedUpdater: item.signedUpdater,
        artifacts: [item.payloadFile],
      }),
    );

    const warnings: string[] = [];
    expect(() =>
      validatePackageSummaries({
        summaries,
        version,
        requireComplete: true,
        requireSigned: true,
        requireWindowsSign: false,
        warn: (msg) => warnings.push(msg),
      }),
    ).not.toThrow();
    expect(warnings).toHaveLength(2);

    expect(() =>
      validatePackageSummaries({
        summaries,
        version,
        requireComplete: true,
        requireSigned: true,
        requireWindowsSign: true,
      }),
    ).toThrow(/not Authenticode signed/);

    const missingWinMinisign = summaries.map((s) =>
      s.platformKey === "windows-x86_64" ? { ...s, signedUpdater: false } : s,
    );
    expect(() =>
      validatePackageSummaries({
        summaries: missingWinMinisign,
        version,
        requireComplete: true,
        requireSigned: true,
      }),
    ).toThrow(/Minisign-signed/);

    const missingMacNotarize = summaries.map((s) =>
      s.platformKey === "macos-aarch64" ? { ...s, notarized: false } : s,
    );
    expect(() =>
      validatePackageSummaries({
        summaries: missingMacNotarize,
        version,
        requireComplete: true,
        requireSigned: true,
      }),
    ).toThrow(/Apple notarized/);
  });

  test("assembleRuneRelease generates and verifies latest.json + legacy Electron YAML feeds and detects SHA-512 tampering", async () => {
    const tempDir = await makeTempDir("cowork-assemble-handoff-");
    try {
      const artifactsDir = path.join(tempDir, "artifacts");
      const outDir = path.join(tempDir, "out");
      const version = "1.4.0";
      const tag = `v${version}`;
      const pubDate = "2026-12-15T20:00:00Z";
      await seedArtifactsDirectory(
        artifactsDir,
        version,
        buildCompletePlatformFixtures(version, false),
      );

      const warnings: string[] = [];
      const assembled = await assembleRuneRelease({
        artifactsDir,
        outDir,
        version,
        tag,
        pubDate,
        requireComplete: true,
        requireSigned: true,
        warn: (msg) => warnings.push(msg),
      });

      expect(assembled.legacyFeeds).toEqual([
        LEGACY_WINDOWS_ARM64_FEED_NAME,
        LEGACY_MAC_FEED_NAME,
        LEGACY_WINDOWS_X64_FEED_NAME,
      ]);
      expect(warnings).toHaveLength(2);

      const macYaml = await fs.readFile(path.join(outDir, LEGACY_MAC_FEED_NAME), "utf8");
      const parsedMac = parseLegacyElectronYaml(macYaml, LEGACY_MAC_FEED_NAME);
      expect(parsedMac.version).toBe(version);
      expect(parsedMac.releaseDate).toBe(pubDate);
      expect(parsedMac.files.map((f) => f.url)).toEqual([
        `Cowork_${version}_arm64-mac.zip`,
        `Cowork_${version}_x64-mac.zip`,
      ]);
      expect(parsedMac.path).toBe(`Cowork_${version}_arm64-mac.zip`);
      expect(parsedMac.sha512).toBe(
        createHash("sha512").update("mac-arm64-zip-payload-v1").digest("base64"),
      );

      const winX64Yaml = await fs.readFile(path.join(outDir, LEGACY_WINDOWS_X64_FEED_NAME), "utf8");
      const parsedWinX64 = parseLegacyElectronYaml(winX64Yaml, LEGACY_WINDOWS_X64_FEED_NAME);
      expect(parsedWinX64.path).toBe(`Cowork_${version}_x64-setup.exe`);
      expect(parsedWinX64.files[0]?.size).toBe(Buffer.byteLength("win-x64-nsis-installer-payload"));

      const winArmYaml = await fs.readFile(
        path.join(outDir, LEGACY_WINDOWS_ARM64_FEED_NAME),
        "utf8",
      );
      const parsedWinArm = parseLegacyElectronYaml(winArmYaml, LEGACY_WINDOWS_ARM64_FEED_NAME);
      expect(parsedWinArm.path).toBe(`Cowork_${version}_arm64-setup.exe`);

      // Strict Windows signing rejects unsigned Windows summaries during assembly.
      await expect(
        assembleRuneRelease({
          artifactsDir,
          outDir: path.join(tempDir, "out-strict"),
          version,
          tag,
          pubDate,
          requireComplete: true,
          requireSigned: true,
          requireWindowsSign: true,
        }),
      ).rejects.toThrow(/not Authenticode signed/);

      // Tampering payload bytes while preserving length must fail SHA-512 verification.
      const macZipPath = path.join(outDir, `Cowork_${version}_arm64-mac.zip`);
      await fs.writeFile(macZipPath, "mac-arm64-zip-payload-v2", "utf8");
      await expect(
        verifyAssembledReleaseDir({ dir: outDir, version, tag, requireComplete: true }),
      ).rejects.toThrow(/SHA-512 mismatch/);

      // Restore mac zip and tamper Windows installer size to verify size check.
      await fs.writeFile(macZipPath, "mac-arm64-zip-payload-v1", "utf8");
      const winExePath = path.join(outDir, `Cowork_${version}_x64-setup.exe`);
      await fs.writeFile(winExePath, "tampered-short", "utf8");
      await expect(
        verifyAssembledReleaseDir({ dir: outDir, version, tag, requireComplete: true }),
      ).rejects.toThrow(/size mismatch/);
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });

  test("desktop-rune-release.yml enforces trusted dispatch refs, key validation, Windows signing policy, handoff ZIPs, and Linux deb checks", async () => {
    const workflow = await fs.readFile(
      path.join(repoRoot, ".github", "workflows", "desktop-rune-release.yml"),
      "utf8",
    );
    expect(workflow).toContain("require_windows_sign:");
    expect(workflow).toContain("refs/heads/main");
    expect(workflow).toContain("refs/tags/*");
    expect(workflow).toContain('--pubkey "$COWORK_UPDATER_PUBKEY"');
    expect(workflow).toContain(
      "secrets.CARGO_PACKAGER_SIGN_PRIVATE_KEY || secrets.COWORK_UPDATER_SIGNING_KEY",
    );
    expect(workflow).toContain('args+=("--require-windows-sign")');
    expect(workflow).toContain('assemble_args+=("--require-windows-sign")');
    expect(workflow).toContain("bun install --cwd apps/mobile --frozen-lockfile");
    expect(workflow).toContain(
      "cargo build -p cowork-server --bin cowork-server && cargo test -p cowork-desktop --test e2e_roundtrip -- --ignored",
    );
    expect(workflow).toContain(
      'zip_path="$out_dir/Cowork_${EXPECTED_VERSION}_${LEGACY_MAC_ARCH}-mac.zip"',
    );
    expect(workflow).toContain('"$out_dir"/*-mac.zip');
    expect(workflow).toContain("Verify Linux packaged artifacts");
    expect(workflow).toContain('dpkg-deb -c "$deb_path"');
    expect(workflow).toContain("usr/lib/cowork-desktop/binaries/cowork-server-");
    expect(workflow).toContain("usr/lib/cowork-desktop/dist/config/defaults.json");
    expect(workflow).toContain(
      "environment: ${{ needs.validate.outputs.sign_release == 'true' && 'release' || '' }}",
    );
    expect(workflow).toContain("environment: release");
  });
});
