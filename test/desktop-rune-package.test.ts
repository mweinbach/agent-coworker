import { describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import fs from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  assembleRuneRelease,
  buildManifestArgs,
  buildVerifyArgs,
  LEGACY_MAC_FEED_NAME,
  LEGACY_WINDOWS_ARM64_FEED_NAME,
  LEGACY_WINDOWS_X64_FEED_NAME,
  type PackageSummaryRecord,
  parseLegacyElectronYaml,
  resolveReleaseSequence,
  validatePackageSummaries,
  verifyAssembledRelease,
} from "../scripts/assemble_rune_release";
import {
  assertWindowsAuthenticodePolicy,
  buildCargoPackagerEnv,
  buildDesktopCargoArgs,
  buildDesktopResourcesArgs,
  buildPackagerConfig,
  buildPackPayloadArgs,
  collectInstallerArtifacts,
  ensureLinuxAppRunExecutable,
  loadPackagerBaseConfig,
  parsePackageCliArgs,
  prepareMacSigningEnv,
  resolveCargoBuildEnv,
  resolveCargoPackagerAppImageCacheDir,
  resolveDesktopBinariesDir,
  resolveMacArchiveNames,
  resolvePackageVersion,
  resolvePlatformKey,
  resolveUpdaterTargets,
  resolveWindowsSigningInput,
  stageRuntimeResources,
  stageWindowsInstallDir,
  validateUpdaterPublicKey,
} from "../scripts/desktop_rune_package";
import {
  buildUpdaterFragment,
  type CoworkReleaseRunner,
  normalizeSemverVersion,
  REQUIRED_UPDATER_TARGET_KEYS,
  readFragmentsFromDirectory,
  UPDATER_TARGET_KEYS_BY_PLATFORM,
  type UpdaterFragment,
  type UpdaterPlatformKey,
  VALID_UPDATER_PLATFORM_KEYS,
  validateEd25519PublicKey,
  validateUpdaterFragment,
} from "../scripts/desktop_rune_release_manifest";
import { parseFlagValue, resolveBuildTarget } from "../scripts/releaseBuildUtils";
import { hostPlatform } from "../src/platform/host";
import { scratchRoots } from "../src/platform/scratchRoots";
import { buildSidecarManifest, resolveStagedBinariesDir } from "../src/platform/sidecar";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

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
    expect(parseFlagValue(["--platform=darwin", "--arch=arm64"], "--platform")).toBe("darwin");
    expect(parseFlagValue(["--platform", "darwin", "--arch", "arm64"], "--arch")).toBe("arm64");
    expect(() => parseFlagValue(["--platform="], "--platform")).toThrow(/Missing value/);
    expect(resolveBuildTarget(["--platform=darwin", "--arch=arm64"], {})).toEqual({
      platform: "darwin",
      arch: "arm64",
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
      "--no-default-features",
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
      "--no-default-features",
      "--target",
      "x86_64-unknown-linux-gnu",
    ]);

    expect(
      buildDesktopResourcesArgs({
        root: repoRoot,
        platform: "darwin",
        arch: "arm64",
        prebuiltSidecarPath: "/tmp/cowork-server",
      }),
    ).toEqual([
      "bun",
      "run",
      path.join(repoRoot, "scripts", "build_desktop_resources.ts"),
      "--platform",
      "darwin",
      "--arch",
      "arm64",
      "--sidecar-binary",
      "/tmp/cowork-server",
    ]);
  });

  test("gives Linux packages the file names their update targets publish", async () => {
    for (const [arch, packagerArch, debArch] of [
      ["x64", "x86_64", "amd64"],
      ["arm64", "aarch64", "arm64"],
    ] as const) {
      const outDir = await makeTempDir("cowork-rune-linux-artifacts-");
      try {
        // What cargo-packager writes: both packages are named after the main executable.
        await fs.writeFile(path.join(outDir, `cowork-desktop_1.3.1_${packagerArch}.AppImage`), "");
        await fs.writeFile(path.join(outDir, `cowork-desktop_1.3.1_${debArch}.deb`), "");

        const artifacts = await collectInstallerArtifacts({
          platform: "linux",
          arch,
          version: "1.3.1",
          outDir,
        });

        const targets = resolveUpdaterTargets("linux", arch, "1.3.1", ["deb", "appimage"]);
        const names = targets.map((t) => t.fileName);
        expect(names).toEqual([
          `Cowork_1.3.1_${packagerArch}.AppImage`,
          `Cowork_1.3.1_${debArch}.deb`,
        ]);
        expect(artifacts.map((item) => path.basename(item))).toEqual(names);
        expect((await fs.readdir(outDir)).sort()).toEqual([...names].sort());
      } finally {
        await fs.rm(outDir, { recursive: true, force: true });
      }
    }
  });

  test("resolves cargo-packager AppImage cache dir and ensures AppRun is 0755", async () => {
    expect(
      resolveCargoPackagerAppImageCacheDir(
        { XDG_CACHE_HOME: "/custom/cache", HOME: "/home/runner" },
        "/fallback",
      ),
    ).toBe("/custom/cache/.cargo-packager/AppImage");
    expect(
      resolveCargoPackagerAppImageCacheDir(
        {
          XDG_CACHE_HOME: "relative/cache",
          HOME: "/home/runner",
          COWORK_HOME_OVERRIDE: "/ignored/home",
        },
        "/fallback",
      ),
    ).toBe("/home/runner/.cache/.cargo-packager/AppImage");
    expect(resolveCargoPackagerAppImageCacheDir({}, "/fallback")).toBe(
      "/fallback/.cache/.cargo-packager/AppImage",
    );

    const tempDir = await makeTempDir("cowork-apprun-");
    try {
      const cacheDir = path.join(tempDir, "AppImage");
      const fakeBytes = new TextEncoder().encode("fake-apprun-binary");
      const fakeSha256 = createHash("sha256").update(fakeBytes).digest("hex");
      const downloadedUrls: string[] = [];

      const downloadedPath = await ensureLinuxAppRunExecutable({
        arch: "x64",
        cacheDir,
        expectedSha256: fakeSha256,
        download: async (url) => {
          downloadedUrls.push(url);
          return fakeBytes;
        },
      });
      expect(downloadedPath).toBe(path.join(cacheDir, "AppRun-x86_64"));
      expect(downloadedUrls).toEqual([
        "https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-x86_64",
      ]);
      expect(await fs.readdir(cacheDir)).toEqual(["AppRun-x86_64"]);
      if (hostPlatform() !== "win32") {
        expect((await fs.stat(downloadedPath)).mode & 0o777).toBe(0o755);
      }

      // Existing cached AppRun with cargo-packager's 0764 mode is chmodded without re-downloading.
      if (hostPlatform() !== "win32") {
        await fs.chmod(downloadedPath, 0o764);
      }
      await ensureLinuxAppRunExecutable({
        arch: "x64",
        cacheDir,
        download: async () => {
          throw new Error("should not re-download existing AppRun");
        },
      });
      if (hostPlatform() !== "win32") {
        expect((await fs.stat(downloadedPath)).mode & 0o777).toBe(0o755);
      }

      // Default pinned SHA-256 rejects tampered downloads without writing the target file.
      const mismatchUrls: string[] = [];
      await expect(
        ensureLinuxAppRunExecutable({
          arch: "arm64",
          cacheDir,
          download: async (url) => {
            mismatchUrls.push(url);
            return new TextEncoder().encode("corrupt");
          },
        }),
      ).rejects.toThrow(/SHA-256 mismatch/);
      expect(mismatchUrls).toEqual([
        "https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-aarch64",
      ]);
      expect(await fs.readdir(cacheDir)).toEqual(["AppRun-x86_64"]);
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });

  test("gives the Windows installer its release name", async () => {
    const outDir = await makeTempDir("cowork-rune-windows-artifacts-");
    try {
      await fs.writeFile(path.join(outDir, "cowork-desktop_1.3.1_x64-setup.exe"), "");

      const artifacts = await collectInstallerArtifacts({
        platform: "win32",
        arch: "x64",
        version: "1.3.1",
        outDir,
      });

      expect(artifacts.map((item) => path.basename(item))).toEqual(["Cowork_1.3.1_x64-setup.exe"]);
    } finally {
      await fs.rm(outDir, { recursive: true, force: true });
    }
  });

  test("resolves the rune-update target keys and payload names each platform publishes", () => {
    const describeTargets = (platform: NodeJS.Platform, arch: string) =>
      resolveUpdaterTargets(platform, arch, "v1.4.0", ["app", "dmg", "nsis", "deb", "appimage"]);

    expect(describeTargets("darwin", "arm64")).toEqual([
      {
        targetKey: "darwin-aarch64",
        fileName: "Cowork_1.4.0_aarch64.app.tar.zst",
        source: "pack-app",
      },
    ]);
    expect(() => describeTargets("darwin", "x64")).toThrow(
      /Unsupported macOS target architecture: x64/,
    );
    expect(describeTargets("win32", "x64")).toEqual([
      {
        targetKey: "windows-x86_64",
        fileName: "Cowork_1.4.0_x64.tar.zst",
        source: "pack-install-dir",
      },
    ]);
    expect(describeTargets("win32", "arm64")).toEqual([
      {
        targetKey: "windows-aarch64",
        fileName: "Cowork_1.4.0_arm64.tar.zst",
        source: "pack-install-dir",
      },
    ]);
    expect(describeTargets("linux", "x64")).toEqual([
      {
        targetKey: "linux-x86_64-appimage",
        fileName: "Cowork_1.4.0_x86_64.AppImage",
        source: "installer",
      },
      { targetKey: "linux-x86_64-deb", fileName: "Cowork_1.4.0_amd64.deb", source: "installer" },
    ]);
    expect(describeTargets("linux", "arm64").map((t) => t.targetKey)).toEqual([
      "linux-aarch64-appimage",
      "linux-aarch64-deb",
    ]);

    // Every platform publishes exactly the keys the manifest module expects of it.
    for (const platformKey of VALID_UPDATER_PLATFORM_KEYS) {
      const [os, keyArch] = platformKey.split("-") as [string, string];
      const platform = os === "macos" ? "darwin" : os === "windows" ? "win32" : "linux";
      expect(
        describeTargets(platform, keyArch).map((t) => t.targetKey),
        platformKey,
      ).toEqual([...UPDATER_TARGET_KEYS_BY_PLATFORM[platformKey]]);
    }
    expect(REQUIRED_UPDATER_TARGET_KEYS).toHaveLength(7);

    // No payload without the format that produces it.
    expect(resolveUpdaterTargets("darwin", "arm64", "1.4.0", ["dmg"])).toEqual([]);
    expect(resolveUpdaterTargets("win32", "x64", "1.4.0", ["wix"])).toEqual([]);
    expect(resolveUpdaterTargets("linux", "x64", "1.4.0", ["deb"]).map((t) => t.targetKey)).toEqual(
      ["linux-x86_64-deb"],
    );
  });

  test("packs the signed app under Cowork.app and the Windows install dir at its root", () => {
    expect(
      buildPackPayloadArgs({
        srcDir: "/out/Cowork.app",
        outPath: "/out/Cowork_1.4.0_aarch64.app.tar.zst",
        rootPrefix: "Cowork.app",
      }),
    ).toEqual([
      "pack",
      "--src",
      "/out/Cowork.app",
      "--out",
      "/out/Cowork_1.4.0_aarch64.app.tar.zst",
      "--root-prefix",
      "Cowork.app",
    ]);
    expect(buildPackPayloadArgs({ srcDir: "/w/install-dir", outPath: "/out/x.tar.zst" })).toEqual([
      "pack",
      "--src",
      "/w/install-dir",
      "--out",
      "/out/x.tar.zst",
    ]);
  });

  test("stages the Windows install-directory layout the update payload unpacks over", async () => {
    const tempRoot = await makeTempDir("cowork-win-install-dir-");
    try {
      const stagedDir = path.join(tempRoot, "staged");
      for (const subdir of ["prompts", "config", "skills", "workflows"]) {
        await fs.mkdir(path.join(stagedDir, "dist", subdir), { recursive: true });
        await fs.writeFile(path.join(stagedDir, "dist", subdir, "a.txt"), subdir);
      }
      await fs.mkdir(path.join(stagedDir, "binaries"), { recursive: true });
      await fs.writeFile(
        path.join(stagedDir, "binaries", "cowork-server-x86_64-pc-windows-msvc.exe"),
        "srv",
      );
      await fs.writeFile(path.join(stagedDir, "binaries", "cowork-server-manifest.json"), "{}");
      await fs.mkdir(path.join(stagedDir, "tray"), { recursive: true });
      await fs.writeFile(path.join(stagedDir, "tray", "icon.ico"), "ico");
      const mainBin = path.join(tempRoot, "cowork-desktop.exe");
      await fs.writeFile(mainBin, "main");

      const destDir = path.join(tempRoot, "install-dir");
      await fs.mkdir(destDir, { recursive: true });
      await fs.writeFile(path.join(destDir, "stale.txt"), "old");
      const exePath = await stageWindowsInstallDir({ stagedDir, mainBinPath: mainBin, destDir });

      expect(exePath).toBe(path.join(destDir, "cowork-desktop.exe"));
      const listing: string[] = [];
      const walk = async (dir: string, rel: string) => {
        for (const entry of await fs.readdir(dir, { withFileTypes: true })) {
          const childRel = rel ? `${rel}/${entry.name}` : entry.name;
          if (entry.isDirectory()) await walk(path.join(dir, entry.name), childRel);
          else listing.push(childRel);
        }
      };
      await walk(destDir, "");
      expect(listing.sort()).toEqual(
        [
          "cowork-desktop.exe",
          "dist/prompts/a.txt",
          "dist/config/a.txt",
          "dist/skills/a.txt",
          "dist/workflows/a.txt",
          "binaries/cowork-server-x86_64-pc-windows-msvc.exe",
          "binaries/cowork-server-manifest.json",
          "tray/icon.ico",
        ].sort(),
      );
    } finally {
      await fs.rm(tempRoot, { recursive: true, force: true });
    }
  });

  test("resolves platform keys and mac archive names", () => {
    expect(resolvePlatformKey("darwin", "arm64")).toBe("macos-aarch64");
    expect(() => resolvePlatformKey("darwin", "x64")).toThrow(
      /Unsupported macOS target architecture: x64/,
    );
    expect(resolvePlatformKey("win32", "x64")).toBe("windows-x86_64");
    expect(resolvePlatformKey("win32", "arm64")).toBe("windows-aarch64");
    expect(resolvePlatformKey("linux", "x64")).toBe("linux-x86_64");
    expect(resolvePlatformKey("linux", "arm64")).toBe("linux-aarch64");

    expect(resolveMacArchiveNames("arm64", "v1.3.1")).toEqual({
      dmgName: "Cowork_1.3.1_aarch64.dmg",
      updaterPayloadName: "Cowork_1.3.1_aarch64.app.tar.zst",
      legacyZipName: "Cowork_1.3.1_arm64-mac.zip",
    });
    expect(() => resolveMacArchiveNames("x64", "v1.3.1")).toThrow(
      /Unsupported macOS target architecture: x64/,
    );
  });

  test("resolveCargoBuildEnv forwards version, updater pubkey, and telemetry vars only", () => {
    const pubkey = Buffer.alloc(32, 7).toString("base64");
    const buildEnv = resolveCargoBuildEnv(
      {
        COWORK_UPDATER_PUBKEY: ` ${pubkey} `,
        COWORK_UPDATER_SIGNING_KEY: "never-in-a-build",
        CARGO_PACKAGER_SIGN_PRIVATE_KEY: "old-minisign-key",
        CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD: "pw",
        CARGO_PACKAGER_SIGN_PUBLIC_KEY: "RWOldMinisignPub",
        COWORK_SENTRY_DSN: "https://example@sentry.invalid/1",
        COWORK_POSTHOG_KEY: "phc_test",
      },
      "v1.3.2",
    );
    expect(buildEnv.COWORK_APP_VERSION).toBe("1.3.2");
    expect(buildEnv.COWORK_UPDATER_PUBKEY).toBe(pubkey);
    expect(buildEnv.COWORK_UPDATER_SIGNING_KEY).toBeUndefined();
    expect(buildEnv.CARGO_PACKAGER_SIGN_PRIVATE_KEY).toBeUndefined();
    expect(buildEnv.CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD).toBeUndefined();
    expect(buildEnv.CARGO_PACKAGER_SIGN_PUBLIC_KEY).toBeUndefined();
    expect(buildEnv.COWORK_SENTRY_DSN).toBe("https://example@sentry.invalid/1");
    expect(buildEnv.COWORK_POSTHOG_KEY).toBe("phc_test");

    // The old Minisign public-key alias no longer feeds the app's updater key.
    expect(
      resolveCargoBuildEnv({ CARGO_PACKAGER_SIGN_PUBLIC_KEY: "RWOld" }, "1.0.0")
        .COWORK_UPDATER_PUBKEY,
    ).toBeUndefined();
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

  test("validateUpdaterPublicKey requires a base64 Ed25519 key, and only the public key", () => {
    const ed25519 = Buffer.alloc(32, 1).toString("base64");
    expect(() => validateUpdaterPublicKey({ requireSign: true, skipSign: false })).toThrow(
      /COWORK_UPDATER_PUBKEY is missing/,
    );
    expect(() => validateUpdaterPublicKey({ requireSign: true, skipSign: true })).not.toThrow();
    expect(() => validateUpdaterPublicKey({ requireSign: false, skipSign: false })).not.toThrow();
    expect(() =>
      validateUpdaterPublicKey({ requireSign: true, skipSign: false, updaterPublicKey: ed25519 }),
    ).not.toThrow();
    const leadingSlashEd25519 = Buffer.alloc(32, 0xff).toString("base64");
    expect(leadingSlashEd25519.startsWith("/")).toBe(true);
    expect(() =>
      validateUpdaterPublicKey({
        requireSign: true,
        skipSign: false,
        updaterPublicKey: leadingSlashEd25519,
      }),
    ).not.toThrow();
    // A legacy Minisign public key (42 bytes starting with "Ed" / RW...) or garbage is rejected.
    const minisignBytes = Buffer.alloc(42, 0x2a);
    minisignBytes[0] = 0x45;
    minisignBytes[1] = 0x64;
    const minisignPub = minisignBytes.toString("base64");
    expect(() =>
      validateUpdaterPublicKey({
        requireSign: false,
        skipSign: false,
        updaterPublicKey: minisignPub,
      }),
    ).toThrow(/legacy Minisign public key[\s\S]*cowork-release -- keygen/);
    expect(() => validateEd25519PublicKey("untrusted comment: minisign\nRW123")).toThrow(
      /legacy Minisign public key/,
    );
    expect(() => validateEd25519PublicKey("")).toThrow(/empty/);
    for (const bad of ["not base64!", Buffer.alloc(31).toString("base64")]) {
      expect(() =>
        validateUpdaterPublicKey({ requireSign: false, skipSign: false, updaterPublicKey: bad }),
      ).toThrow(/32 bytes/);
    }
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
      "Assets.car",
    ]);
    expect((await fs.stat(unsigned.resources.at(-1)?.src ?? "")).isFile()).toBe(true);
    expect(await fs.readFile(unsigned.macos?.infoPlistPath ?? "", "utf8")).toContain(
      "<key>CFBundleIconName</key>\n  <string>AppIcon</string>",
    );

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
    expect(winSigned.resources.map((item) => item.target)).not.toContain("Assets.car");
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

const sha256Hex = (bytes: string | Buffer) => createHash("sha256").update(bytes).digest("hex");

/** Writes one payload file per target key, legacy Electron handoff files, and fragments. */
async function writeFakeRelease(
  artifactsDir: string,
  version: string,
  platforms: readonly UpdaterPlatformKey[] = VALID_UPDATER_PLATFORM_KEYS,
  options: { windowsSignedPlatform?: boolean } = {},
): Promise<UpdaterFragment[]> {
  const windowsSignedPlatform = options.windowsSignedPlatform ?? true;
  const fragments: UpdaterFragment[] = [];
  for (const platformKey of platforms) {
    const jobDir = path.join(artifactsDir, `desktop-rune-${platformKey}`);
    await fs.mkdir(jobDir, { recursive: true });
    const payloads = [];
    for (const targetKey of UPDATER_TARGET_KEYS_BY_PLATFORM[platformKey]) {
      const filePath = path.join(jobDir, `Cowork_${version}_${targetKey}.bin`);
      await fs.writeFile(filePath, `payload:${targetKey}`);
      payloads.push({ targetKey, filePath });
    }
    const extraFiles: Array<{ name: string; content: string }> = [];
    if (platformKey === "macos-aarch64") {
      extraFiles.push({
        name: `Cowork_${version}_arm64-mac.zip`,
        content: "mac-arm64-zip-payload-v1",
      });
    } else if (platformKey === "windows-x86_64") {
      extraFiles.push({
        name: `Cowork_${version}_x64-setup.exe`,
        content: "win-x64-nsis-installer-payload",
      });
    } else if (platformKey === "windows-aarch64") {
      extraFiles.push({
        name: `Cowork_${version}_arm64-setup.exe`,
        content: "win-arm64-nsis-installer-payload",
      });
    }
    for (const extra of extraFiles) {
      await fs.writeFile(path.join(jobDir, extra.name), extra.content);
    }
    const fragment = await buildUpdaterFragment({ platformKey, version, payloads });
    await fs.writeFile(
      path.join(jobDir, `updater-fragment-${platformKey}.json`),
      JSON.stringify(fragment),
    );
    const summary: PackageSummaryRecord = {
      platformKey,
      version,
      signedPlatform: platformKey.startsWith("windows-")
        ? windowsSignedPlatform
        : platformKey.startsWith("macos-"),
      notarized: platformKey.startsWith("macos-"),
      updaterPayload: true,
      artifacts: [
        ...payloads.map((p) => path.basename(p.filePath)),
        ...extraFiles.map((e) => e.name),
      ],
      updaterFragment: `updater-fragment-${platformKey}.json`,
    };
    await fs.writeFile(
      path.join(jobDir, `package-summary-${platformKey}.json`),
      JSON.stringify(summary),
    );
    fragments.push(fragment);
  }
  return fragments;
}

/** A stand-in for `cowork-release` that records calls and writes `--out` for `manifest`. */
function fakeCoworkRelease(): {
  runner: CoworkReleaseRunner;
  calls: Array<{ args: string[]; env?: NodeJS.ProcessEnv }>;
} {
  const calls: Array<{ args: string[]; env?: NodeJS.ProcessEnv }> = [];
  const runner: CoworkReleaseRunner = async (args, options) => {
    calls.push({ args: [...args], env: options?.env });
    if (args[0] === "manifest") {
      const out = args[args.indexOf("--out") + 1];
      if (!out) throw new Error("manifest without --out");
      await fs.writeFile(out, JSON.stringify({ schema: 1 }));
    }
  };
  return { runner, calls };
}

const TEST_PUBKEY = Buffer.alloc(32, 9).toString("base64");

describe("updater fragments", () => {
  test("builds fragments with size and sha256 and reads them back from job subdirectories", async () => {
    const tempDir = await makeTempDir("cowork-fragments-");
    try {
      const written = await writeFakeRelease(tempDir, "1.4.0");
      const mac = written.find((f) => f.platformKey === "macos-aarch64");
      expect(mac?.targets).toEqual([
        {
          targetKey: "darwin-aarch64",
          fileName: "Cowork_1.4.0_darwin-aarch64.bin",
          size: "payload:darwin-aarch64".length,
          sha256: sha256Hex("payload:darwin-aarch64"),
        },
      ]);

      const loaded = await readFragmentsFromDirectory(tempDir);
      expect(loaded.map((f) => f.platformKey).sort()).toEqual(
        [...VALID_UPDATER_PLATFORM_KEYS].sort(),
      );
      expect(loaded.flatMap((f) => f.targets.map((t) => t.targetKey)).sort()).toEqual(
        [...REQUIRED_UPDATER_TARGET_KEYS].sort(),
      );

      // A second fragment for the same platform is a packaging mistake.
      await fs.writeFile(
        path.join(tempDir, "updater-fragment-macos-aarch64.json"),
        JSON.stringify(mac),
      );
      await expect(readFragmentsFromDirectory(tempDir)).rejects.toThrow(
        /Duplicate updater fragment/,
      );
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });

  test("rejects foreign target keys, unsafe names, bad hashes, and the old Minisign format", async () => {
    const good: UpdaterFragment = {
      platformKey: "linux-x86_64",
      version: "1.4.0",
      targets: [
        {
          targetKey: "linux-x86_64-appimage",
          fileName: "Cowork_1.4.0_x86_64.AppImage",
          size: 10,
          sha256: "a".repeat(64),
        },
      ],
    };
    expect(() => validateUpdaterFragment(good)).not.toThrow();
    expect(() =>
      validateUpdaterFragment({
        ...good,
        platformKey: "macos-x86_64" as UpdaterPlatformKey,
      }),
    ).toThrow(/Unsupported updater platform key "macos-x86_64"/);
    const withTarget = (patch: Partial<UpdaterFragment["targets"][number]>): UpdaterFragment => ({
      ...good,
      targets: [{ ...good.targets[0]!, ...patch }],
    });
    expect(() => validateUpdaterFragment(withTarget({ targetKey: "darwin-aarch64" }))).toThrow(
      /not valid for linux-x86_64/,
    );
    expect(() => validateUpdaterFragment(withTarget({ fileName: "../x.AppImage" }))).toThrow(
      /unsafe file name/,
    );
    expect(() => validateUpdaterFragment(withTarget({ sha256: "A".repeat(64) }))).toThrow(/sha256/);
    expect(() => validateUpdaterFragment(withTarget({ size: 0 }))).toThrow(/invalid size/);
    expect(() => validateUpdaterFragment({ ...good, targets: [] })).toThrow(/no targets/);
    expect(() =>
      validateUpdaterFragment({ ...good, targets: [good.targets[0]!, good.targets[0]!] }),
    ).toThrow(/Duplicate updater target/);

    const tempDir = await makeTempDir("cowork-old-fragment-");
    try {
      await fs.writeFile(
        path.join(tempDir, "updater-fragment-macos-aarch64.json"),
        JSON.stringify({
          platformKey: "macos-aarch64",
          version: "1.3.1",
          format: "app",
          fileName: "Cowork_1.3.1_aarch64.app.tar.gz",
          signature: "minisign",
        }),
      );
      await expect(readFragmentsFromDirectory(tempDir)).rejects.toThrow(
        /Malformed updater fragment/,
      );
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });
});

describe("assemble_rune_release", () => {
  test("builds cowork-release manifest and verify arguments", () => {
    expect(resolveReleaseSequence("2026-12-13T00:00:00Z")).toBe(1_797_120_000);
    expect(() => resolveReleaseSequence("yesterday")).toThrow(/Invalid --pub-date/);
    expect(
      buildManifestArgs({
        fragmentsDir: "/a",
        version: "1.4.0",
        tag: "v1.4.0",
        owner: "o",
        repo: "r",
        sequence: 7,
        notes: "  ",
        outPath: "/out/latest.json",
        signed: false,
      }),
    ).toEqual([
      "manifest",
      "--fragments-dir",
      "/a",
      "--version",
      "1.4.0",
      "--tag",
      "v1.4.0",
      "--owner",
      "o",
      "--repo",
      "r",
      "--sequence",
      "7",
      "--out",
      "/out/latest.json",
      "--unsigned",
    ]);
    expect(
      buildVerifyArgs({
        manifestPath: "/d/latest.json",
        publicKey: "PK",
        dir: "/d",
        version: "1.4.0",
        tag: "v1.4.0",
        owner: "o",
        repo: "r",
        requireTargets: ["darwin-aarch64", "windows-x86_64"],
      }).slice(-2),
    ).toEqual(["--require-targets", "darwin-aarch64,windows-x86_64"]);
  });

  test("assembles a complete signed release: copies assets, signs, and verifies all 7 targets", async () => {
    const tempDir = await makeTempDir("cowork-assemble-");
    try {
      const artifactsDir = path.join(tempDir, "artifacts");
      const outDir = path.join(tempDir, "upload");
      await writeFakeRelease(artifactsDir, "1.4.0");
      const { runner, calls } = fakeCoworkRelease();

      const result = await assembleRuneRelease({
        artifactsDir,
        outDir,
        version: "1.4.0",
        tag: "v1.4.0",
        pubDate: "2026-12-13T00:00:00Z",
        notes: "Fixes",
        requireComplete: true,
        requireSigned: true,
        env: { COWORK_UPDATER_SIGNING_KEY: "seed", COWORK_UPDATER_PUBKEY: TEST_PUBKEY },
        coworkRelease: runner,
      });

      expect(result.signed).toBe(true);
      expect(result.verified).toBe(true);
      expect(result.sequence).toBe(1_797_120_000);
      expect(result.targetKeys).toEqual([...REQUIRED_UPDATER_TARGET_KEYS].sort());
      expect(result.legacyFeeds).toEqual([
        LEGACY_WINDOWS_ARM64_FEED_NAME,
        LEGACY_MAC_FEED_NAME,
        LEGACY_WINDOWS_X64_FEED_NAME,
      ]);
      // Fragments and summaries stay internal; payloads, latest.json, and legacy handoff feeds are published.
      expect(result.assets.some((a) => a.startsWith("updater-fragment-"))).toBe(false);
      expect(result.assets.some((a) => a.startsWith("package-summary-"))).toBe(false);
      expect(result.assets).toContain("latest.json");
      expect(result.assets).toContain(LEGACY_MAC_FEED_NAME);
      expect(result.assets).toContain(LEGACY_WINDOWS_X64_FEED_NAME);
      expect(result.assets).toContain(LEGACY_WINDOWS_ARM64_FEED_NAME);
      expect(result.assets).toContain("Cowork_1.4.0_linux-aarch64-deb.bin");

      expect(calls.map((c) => c.args[0])).toEqual(["manifest", "verify"]);
      const manifestArgs = calls[0]!.args;
      expect(manifestArgs).not.toContain("--unsigned");
      expect(manifestArgs).toContain("--notes");
      expect(manifestArgs[manifestArgs.indexOf("--sequence") + 1]).toBe("1797120000");
      expect(manifestArgs[manifestArgs.indexOf("--fragments-dir") + 1]).toBe(artifactsDir);
      // The signing key reaches cowork-release only through its environment, never argv.
      expect(calls[0]!.env?.COWORK_UPDATER_SIGNING_KEY).toBe("seed");
      expect(manifestArgs.join(" ")).not.toContain("seed");

      const verifyArgs = calls[1]!.args;
      expect(verifyArgs[verifyArgs.indexOf("--public-key") + 1]).toBe(TEST_PUBKEY);
      expect(verifyArgs[verifyArgs.indexOf("--tag") + 1]).toBe("v1.4.0");
      expect(verifyArgs[verifyArgs.indexOf("--require-targets") + 1]?.split(",").sort()).toEqual(
        [...REQUIRED_UPDATER_TARGET_KEYS].sort(),
      );
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });

  test("writes an unsigned feed without keys and skips verification", async () => {
    const tempDir = await makeTempDir("cowork-assemble-unsigned-");
    try {
      const artifactsDir = path.join(tempDir, "artifacts");
      await writeFakeRelease(artifactsDir, "1.4.0", ["linux-x86_64"]);
      const { runner, calls } = fakeCoworkRelease();
      const result = await assembleRuneRelease({
        artifactsDir,
        outDir: path.join(tempDir, "upload"),
        version: "1.4.0",
        tag: "desktop-rune-v1.4.0",
        env: {},
        coworkRelease: runner,
      });
      expect(result.signed).toBe(false);
      expect(result.verified).toBe(false);
      expect(calls.map((c) => c.args[0])).toEqual(["manifest"]);
      expect(calls[0]!.args).toContain("--unsigned");
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });

  test("refuses incomplete, unsigned, or tampered releases when required", async () => {
    const tempDir = await makeTempDir("cowork-assemble-reject-");
    try {
      const artifactsDir = path.join(tempDir, "artifacts");
      const outDir = path.join(tempDir, "upload");
      const signedEnv = { COWORK_UPDATER_SIGNING_KEY: "seed", COWORK_UPDATER_PUBKEY: TEST_PUBKEY };
      const base = {
        artifactsDir,
        outDir,
        version: "1.4.0",
        tag: "v1.4.0",
        requireComplete: true,
        requireSigned: true,
      };

      await writeFakeRelease(artifactsDir, "1.4.0", ["macos-aarch64"]);
      await expect(
        assembleRuneRelease({ ...base, env: signedEnv, coworkRelease: fakeCoworkRelease().runner }),
      ).rejects.toThrow(/Missing package-summary-windows-x86_64/);

      await fs.rm(artifactsDir, { recursive: true, force: true });
      await writeFakeRelease(artifactsDir, "1.4.0");
      await expect(
        assembleRuneRelease({
          ...base,
          env: { COWORK_UPDATER_PUBKEY: TEST_PUBKEY },
          coworkRelease: fakeCoworkRelease().runner,
        }),
      ).rejects.toThrow(/COWORK_UPDATER_SIGNING_KEY is missing/);
      await expect(
        assembleRuneRelease({
          ...base,
          env: { COWORK_UPDATER_SIGNING_KEY: "seed" },
          coworkRelease: fakeCoworkRelease().runner,
        }),
      ).rejects.toThrow(/COWORK_UPDATER_PUBKEY is missing/);

      // A Linux job that only shipped its AppImage leaves the release incomplete.
      const linuxFragmentPath = path.join(
        artifactsDir,
        "desktop-rune-linux-x86_64",
        "updater-fragment-linux-x86_64.json",
      );
      const linuxFragment = JSON.parse(
        await fs.readFile(linuxFragmentPath, "utf8"),
      ) as UpdaterFragment;
      await fs.writeFile(
        linuxFragmentPath,
        JSON.stringify({ ...linuxFragment, targets: linuxFragment.targets.slice(0, 1) }),
      );
      await expect(
        assembleRuneRelease({ ...base, env: signedEnv, coworkRelease: fakeCoworkRelease().runner }),
      ).rejects.toThrow(/Missing updater target "linux-x86_64-deb"/);
      await fs.writeFile(linuxFragmentPath, JSON.stringify(linuxFragment));

      // A payload that changed after its job hashed it.
      await fs.writeFile(
        path.join(artifactsDir, "desktop-rune-windows-x86_64", "Cowork_1.4.0_windows-x86_64.bin"),
        "tampered",
      );
      const { runner, calls } = fakeCoworkRelease();
      await expect(
        assembleRuneRelease({ ...base, env: signedEnv, coworkRelease: runner }),
      ).rejects.toThrow(/Cowork_1.4.0_windows-x86_64.bin/);
      expect(calls).toHaveLength(0);
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });

  test("validates package summaries for updater payloads and platform signing", () => {
    const summary = (
      platformKey: UpdaterPlatformKey,
      patch: Partial<PackageSummaryRecord> = {},
    ): PackageSummaryRecord => ({
      platformKey,
      version: "1.4.0",
      signedPlatform: true,
      notarized: true,
      updaterPayload: true,
      artifacts: [],
      ...patch,
    });
    const all = VALID_UPDATER_PLATFORM_KEYS.map((key) => summary(key));
    const check = (
      summaries: PackageSummaryRecord[],
      opts: { requireWindowsSign?: boolean; warn?: (msg: string) => void } = {},
    ) =>
      validatePackageSummaries({
        summaries,
        version: "1.4.0",
        requireComplete: true,
        requireSigned: true,
        ...opts,
      });
    expect(() => check(all)).not.toThrow();
    expect(() =>
      check(
        all.map((s) => (s.platformKey === "linux-aarch64" ? { ...s, updaterPayload: false } : s)),
      ),
    ).toThrow(/did not produce an updater payload/);
    expect(() =>
      check(all.map((s) => (s.platformKey === "macos-aarch64" ? { ...s, notarized: false } : s))),
    ).toThrow(/not Apple notarized/);
    const warnings: string[] = [];
    expect(() =>
      check(
        all.map((s) => (s.platformKey === "windows-aarch64" ? { ...s, signedPlatform: false } : s)),
        { requireWindowsSign: false, warn: (msg) => warnings.push(msg) },
      ),
    ).not.toThrow();
    expect(warnings).toHaveLength(1);
    expect(warnings[0]).toContain("::warning::");
    expect(() =>
      check(
        all.map((s) => (s.platformKey === "windows-aarch64" ? { ...s, signedPlatform: false } : s)),
        { requireWindowsSign: true },
      ),
    ).toThrow(/not Authenticode signed/);
  });

  test("verify needs a public key and a latest.json, then defers to cowork-release", async () => {
    const tempDir = await makeTempDir("cowork-verify-");
    try {
      const { runner, calls } = fakeCoworkRelease();
      const base = { dir: tempDir, version: "1.4.0", tag: "v1.4.0", coworkRelease: runner };
      await expect(verifyAssembledRelease({ ...base, env: {} })).rejects.toThrow(/public-key/);
      await expect(
        verifyAssembledRelease({ ...base, env: { COWORK_UPDATER_PUBKEY: TEST_PUBKEY } }),
      ).rejects.toThrow(/missing the updater feed/);

      await fs.writeFile(path.join(tempDir, "latest.json"), "{}");
      const partial = await verifyAssembledRelease({
        ...base,
        publicKey: TEST_PUBKEY,
        requireComplete: false,
        env: {},
      });
      expect(partial.requiredTargets).toEqual([]);
      expect(calls[0]?.args).not.toContain("--require-targets");
      await expect(verifyAssembledRelease({ ...base, tag: "v9.9.9", env: {} })).rejects.toThrow(
        /does not match/,
      );
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });
});

// Exercises the real `cowork-release` binary when one is supplied (for example
// `COWORK_RELEASE_BIN=target/release/cowork-release` after `cargo build -p cowork-release --release`).
const realCoworkReleaseBin = process.env.COWORK_RELEASE_BIN?.trim();
describe.skipIf(!realCoworkReleaseBin)("assemble_rune_release with the real cowork-release", () => {
  test("signs, verifies, and rejects a mismatched key", async () => {
    const tempDir = await makeTempDir("cowork-release-e2e-");
    try {
      const keygen = Bun.spawnSync([realCoworkReleaseBin as string, "keygen"]);
      expect(keygen.exitCode).toBe(0);
      const keys = JSON.parse(keygen.stdout.toString()) as { publicKey: string; secretKey: string };
      const artifactsDir = path.join(tempDir, "artifacts");
      const outDir = path.join(tempDir, "upload");
      await writeFakeRelease(artifactsDir, "1.4.0");
      const env = {
        ...process.env,
        COWORK_RELEASE_BIN: realCoworkReleaseBin,
        COWORK_UPDATER_SIGNING_KEY: keys.secretKey,
        COWORK_UPDATER_PUBKEY: keys.publicKey,
      };
      const result = await assembleRuneRelease({
        artifactsDir,
        outDir,
        version: "1.4.0",
        tag: "v1.4.0",
        requireComplete: true,
        requireSigned: true,
        env,
        root: repoRoot,
      });
      expect(result.verified).toBe(true);
      const manifest = JSON.parse(await fs.readFile(path.join(outDir, "latest.json"), "utf8")) as {
        schema: number;
        release: { targets: Record<string, { url: string; signature?: string }> };
      };
      expect(manifest.schema).toBe(1);
      expect(Object.keys(manifest.release.targets).sort()).toEqual(
        [...REQUIRED_UPDATER_TARGET_KEYS].sort(),
      );
      expect(manifest.release.targets["darwin-aarch64"]?.url).toBe(
        "https://github.com/mweinbach/agent-coworker/releases/download/v1.4.0/Cowork_1.4.0_darwin-aarch64.bin",
      );

      await expect(
        verifyAssembledRelease({
          dir: outDir,
          version: "1.4.0",
          tag: "v1.4.0",
          publicKey: Buffer.alloc(32, 3).toString("base64"),
          env,
          root: repoRoot,
        }),
      ).rejects.toThrow(/Command failed/);
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });
});

describe("Windows Authenticode signing policy, Ed25519 key CLI checks, and legacy Electron handoff feeds", () => {
  test("assemble_rune_release CLI validates --pubkey on check-version and check-pubkey", () => {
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
        TEST_PUBKEY,
      ],
      { cwd: repoRoot, stdout: "pipe", stderr: "pipe" },
    );
    expect(ok.exitCode).toBe(0);

    const minisignBytes = Buffer.alloc(42, 0x2a);
    minisignBytes[0] = 0x45; // 'E'
    minisignBytes[1] = 0x64; // 'd'
    const bad = Bun.spawnSync(
      [
        process.execPath,
        path.join(repoRoot, "scripts", "assemble_rune_release.ts"),
        "check-pubkey",
        "--pubkey",
        minisignBytes.toString("base64"),
      ],
      { cwd: repoRoot, stdout: "pipe", stderr: "pipe" },
    );
    expect(bad.exitCode).not.toBe(0);
    expect(bad.stderr.toString()).toContain("cowork-release -- keygen");
  });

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

  test("generates and verifies legacy Electron YAML feeds alongside latest.json and rejects tampering or strict unsigned Windows", async () => {
    const tempDir = await makeTempDir("cowork-legacy-handoff-");
    const version = "1.4.0";
    const tag = `v${version}`;
    const pubDate = "2026-12-15T22:00:00Z";
    const signedEnv = { COWORK_UPDATER_SIGNING_KEY: "seed", COWORK_UPDATER_PUBKEY: TEST_PUBKEY };
    try {
      const artifactsDir = path.join(tempDir, "artifacts");
      const outDir = path.join(tempDir, "out");
      await writeFakeRelease(artifactsDir, version, VALID_UPDATER_PLATFORM_KEYS, {
        windowsSignedPlatform: false,
      });

      const warnings: string[] = [];
      const result = await assembleRuneRelease({
        artifactsDir,
        outDir,
        version,
        tag,
        pubDate,
        requireComplete: true,
        requireSigned: true,
        requireWindowsSign: false,
        warn: (msg) => warnings.push(msg),
        env: signedEnv,
        coworkRelease: fakeCoworkRelease().runner,
      });
      expect(warnings).toHaveLength(2);
      expect(result.legacyFeeds).toEqual([
        LEGACY_WINDOWS_ARM64_FEED_NAME,
        LEGACY_MAC_FEED_NAME,
        LEGACY_WINDOWS_X64_FEED_NAME,
      ]);

      const macYaml = await fs.readFile(path.join(outDir, LEGACY_MAC_FEED_NAME), "utf8");
      const parsedMac = parseLegacyElectronYaml(macYaml, LEGACY_MAC_FEED_NAME);
      expect(parsedMac.version).toBe(version);
      expect(parsedMac.files.map((item) => item.url)).toEqual([`Cowork_${version}_arm64-mac.zip`]);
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
          env: signedEnv,
          coworkRelease: fakeCoworkRelease().runner,
        }),
      ).rejects.toThrow(/not Authenticode signed/);

      // Tampering payload bytes while preserving length must fail SHA-512 verification.
      const macZipPath = path.join(outDir, `Cowork_${version}_arm64-mac.zip`);
      await fs.writeFile(macZipPath, "mac-arm64-zip-payload-v2", "utf8");
      await expect(
        verifyAssembledRelease({
          dir: outDir,
          version,
          tag,
          publicKey: TEST_PUBKEY,
          requireComplete: true,
          coworkRelease: fakeCoworkRelease().runner,
        }),
      ).rejects.toThrow(/SHA-512 mismatch/);

      // Restore mac zip and tamper Windows installer size to verify size check.
      await fs.writeFile(macZipPath, "mac-arm64-zip-payload-v1", "utf8");
      const winExePath = path.join(outDir, `Cowork_${version}_x64-setup.exe`);
      await fs.writeFile(winExePath, "tampered-short", "utf8");
      await expect(
        verifyAssembledRelease({
          dir: outDir,
          version,
          tag,
          publicKey: TEST_PUBKEY,
          requireComplete: true,
          coworkRelease: fakeCoworkRelease().runner,
        }),
      ).rejects.toThrow(/size mismatch/);
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });

  test("desktop-rune-release.yml enforces trusted dispatch refs, Ed25519 key validation, Windows signing policy, handoff ZIPs, Linux deb checks, and protected release env", async () => {
    const workflow = await fs.readFile(
      path.join(repoRoot, ".github", "workflows", "desktop-rune-release.yml"),
      "utf8",
    );
    expect(workflow).toContain("require_windows_sign:");
    expect(workflow).toContain("refs/heads/main");
    expect(workflow).toContain("refs/tags/*");
    expect(workflow).toContain('--pubkey "$COWORK_UPDATER_PUBKEY"');
    expect(workflow).toContain("MSYS2_ENV_CONV_EXCL:");
    expect(workflow).toContain("COWORK_UPDATER_PUBKEY=");
    expect(workflow).toContain("WIN_CSC_LINK=");
    expect(workflow).toContain("WIN_CSC_KEY_PASSWORD=");
    expect(workflow).toContain("WINDOWS_SIGN_COMMAND=");
    expect(workflow).toContain("secrets.COWORK_UPDATER_SIGNING_KEY");
    expect(workflow).not.toContain("CARGO_PACKAGER_SIGN_PRIVATE_KEY");
    expect(workflow).toContain('args+=("--require-windows-sign")');
    expect(workflow).toContain('assemble_args+=("--require-windows-sign")');
    expect(workflow).toContain("bun install --cwd apps/mobile --frozen-lockfile");
    expect(workflow).toContain(
      "cargo build --workspace --bin cowork-server && cargo test --workspace --test e2e_roundtrip -- --ignored",
    );
    expect(workflow).toContain('zip_path="$out_dir/Cowork_${EXPECTED_VERSION}_arm64-mac.zip"');
    expect(workflow).toContain('"$out_dir"/*-mac.zip');
    // The packaging jobs and the platforms a complete release requires must agree.
    const packaged = [...workflow.matchAll(/- platform_key: (\S+)/g)].map((match) => match[1]);
    expect(packaged.sort()).toEqual([...VALID_UPDATER_PLATFORM_KEYS].sort());
    expect(workflow).toContain('"$out_dir"/*.tar.zst');
    expect(workflow).toContain("Verify Linux packaged artifacts");
    expect(workflow).toContain('dpkg-deb -c "$deb_path"');
    expect(workflow).toContain("usr/lib/cowork-desktop/binaries/cowork-server-");
    expect(workflow).toContain("usr/lib/cowork-desktop/dist/config/defaults.json");
    const signedEnvLines = workflow
      .split("\n")
      .filter(
        (line) =>
          line.trim() ===
          "environment: ${{ needs.validate.outputs.sign_release == 'true' && 'release' || '' }}",
      );
    // Both `package` and `assemble-candidate` gate signing secrets behind the protected `release` env.
    expect(signedEnvLines).toHaveLength(2);
    expect(workflow).toContain("environment: release");
  });

  test("NSIS CallStrStr macro quotes NEEDLE so trailing backslashes cannot swallow !else/!endif", async () => {
    const nsi = await fs.readFile(
      path.join(repoRoot, "crates", "cowork-desktop", "packaging", "nsis", "installer.nsi"),
      "utf8",
    );
    expect(nsi).toContain("${UnStrStr} ${OUT} ${HAYSTACK} `${NEEDLE}`");
    expect(nsi).toContain("${StrStr} ${OUT} ${HAYSTACK} `${NEEDLE}`");
  });
});

test("normalizeSemverVersion strips a leading v and rejects junk", () => {
  expect(normalizeSemverVersion("v1.3.1")).toBe("1.3.1");
  expect(() => normalizeSemverVersion("1.3")).toThrow(/Invalid semantic version/);
});
