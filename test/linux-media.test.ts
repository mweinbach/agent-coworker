import { describe, expect, test } from "bun:test";
import fs from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { buildPackagerConfig, loadPackagerBaseConfig } from "../scripts/desktop_rune_package";
import {
  checkFfmpegLicense,
  collectLibraries,
  FFMPEG_FLAGS,
  LIBRARIES,
  MEDIA_TARGET,
  noticeText,
} from "../scripts/linux_media";
import { scratchRoots } from "../src/platform/scratchRoots";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

async function withLibraries(
  names: { system: string[]; ffmpeg: string[] },
  needs: Record<string, string[]>,
  files: string[],
): Promise<Map<string, string>> {
  const root = await fs.mkdtemp(path.join(scratchRoots()[0] ?? "/tmp", "cowork-linux-media-"));
  try {
    const libraryDir = path.join(root, "system");
    const ffmpegDir = path.join(root, "ffmpeg");
    await fs.mkdir(libraryDir);
    await fs.mkdir(ffmpegDir);
    for (const name of names.system) await fs.writeFile(path.join(libraryDir, name), "");
    for (const name of names.ffmpeg) await fs.writeFile(path.join(ffmpegDir, name), "");
    const found = await collectLibraries({
      files,
      libraryDir,
      ffmpegDir,
      needed: async (file) => needs[path.basename(file)] ?? [],
    });
    return new Map([...found].map(([name, file]) => [name, path.relative(root, file)]));
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
}

describe("media files of the AppImage", () => {
  test("brings what plugins need, once, and leaves the system's libraries out", async () => {
    const found = await withLibraries(
      {
        system: ["libgstvideo-1.0.so.0", "libgstbase-1.0.so.0", "libavcodec.so.60"],
        ffmpeg: ["libavcodec.so.60", "libavutil.so.58"],
      },
      {
        "libgstlibav.so": ["libavcodec.so.60", "libgstvideo-1.0.so.0", "libglib-2.0.so.0"],
        "libavcodec.so.60": ["libavutil.so.58", "libc.so.6"],
        "libgstvideo-1.0.so.0": ["libgstbase-1.0.so.0"],
        "libgstbase-1.0.so.0": ["libgstvideo-1.0.so.0"],
      },
      ["libgstlibav.so"],
    );
    expect(Object.fromEntries(found)).toEqual({
      // Ubuntu's own FFmpeg is under the GPL and is never taken.
      "libavcodec.so.60": path.join("ffmpeg", "libavcodec.so.60"),
      "libavutil.so.58": path.join("ffmpeg", "libavutil.so.58"),
      "libgstvideo-1.0.so.0": path.join("system", "libgstvideo-1.0.so.0"),
      "libgstbase-1.0.so.0": path.join("system", "libgstbase-1.0.so.0"),
    });
  });

  test("stops at a library without a known license, and at one that is missing", async () => {
    const x264 = { "libavcodec.so.60": ["libx264.so.164"] };
    await expect(
      withLibraries({ system: ["libx264.so.164"], ffmpeg: [] }, x264, ["libavcodec.so.60"]),
    ).rejects.toThrow(/libx264\.so\.164.*license/);
    await expect(
      withLibraries(
        { system: ["libavcodec.so.60"], ffmpeg: [] },
        { "libgstlibav.so": ["libavcodec.so.60"] },
        ["libgstlibav.so"],
      ),
    ).rejects.toThrow(/libavcodec\.so\.60, which is not at/);
    for (const license of Object.values(LIBRARIES)) expect(license).not.toMatch(/^A?GPL/);
  });

  test("takes only an FFmpeg under the LGPL", () => {
    const config = (gpl: number) =>
      `#define CONFIG_GPL ${gpl}\n#define CONFIG_NONFREE 0\n#define CONFIG_VERSION3 0\n`;
    expect(() => checkFfmpegLicense(config(0))).not.toThrow();
    expect(() => checkFfmpegLicense(config(1))).toThrow(/CONFIG_GPL/);
    expect(() => checkFfmpegLicense("")).toThrow(/CONFIG_GPL/);
    expect(FFMPEG_FLAGS.join(" ")).not.toMatch(/enable-(gpl|nonfree|version3)/);
    const notice = noticeText(["libavcodec.so.60: LGPL-2.1-or-later"], "7:6.1.1-3ubuntu5");
    expect(notice).toContain("libavcodec.so.60: LGPL-2.1-or-later");
    expect(notice).toContain("7:6.1.1-3ubuntu5");
    expect(notice).toContain("--disable-everything");
  });

  test("the packages bring a player for common files", async () => {
    const baseConfig = await loadPackagerBaseConfig(repoRoot);
    const config = (linuxMediaDir?: string) =>
      buildPackagerConfig({
        root: repoRoot,
        baseConfig,
        version: "1.3.1",
        outDir: "/tmp/out",
        binariesDir: "/tmp/bin",
        stagedDir: "/tmp/staged",
        targetTriple: "x86_64-unknown-linux-gnu",
        linuxMediaDir,
      });
    expect(config().appimage).toBeUndefined();
    expect(config("/tmp/media").appimage).toEqual({ files: { "/tmp/media": MEDIA_TARGET } });
    const depends = config().deb?.depends;
    for (const name of ["plugins-base", "plugins-good", "plugins-bad", "libav", "alsa"]) {
      expect(depends).toContain(`gstreamer1.0-${name}`);
    }
    // Everything that AppRun puts into LD_LIBRARY_PATH also reaches other programs.
    expect(MEDIA_TARGET).not.toMatch(/^usr\/lib(32|64)?\//);
    const source = await fs.readFile(
      path.join(repoRoot, "crates/cowork-desktop/src/native/bundled_media.rs"),
      "utf8",
    );
    expect(source).toContain(`"${MEDIA_TARGET}"`);
    const workflow = await fs.readFile(
      path.join(repoRoot, ".github/workflows/desktop-rune-release.yml"),
      "utf8",
    );
    // Every release brings it. Nothing has to be turned on first.
    expect(workflow).toMatch(/platform }}" == "linux" \]\]; then\n\s*args\+=\("--bundle-media"\)/);
    expect(workflow).toContain(`linux_media.ts verify "$unpacked/squashfs-root/${MEDIA_TARGET}"`);
    expect(workflow).toContain("uses: ./.github/actions/setup-linux-media");
  });
});
