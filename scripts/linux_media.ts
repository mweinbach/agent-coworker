/**
 * Gives the AppImage its own GStreamer, so that common videos and sounds play on a computer
 * without one. The deb asks for the packages of the system instead.
 *
 * Nothing under the GPL goes into the AppImage, since the license of Cowork does not fit it. The
 * FFmpeg of Ubuntu is built under the GPL, so its source is built again with only the decoders that
 * are needed, which are under the LGPL. A library that is not listed below stops the build.
 */
import fs from "node:fs/promises";
import path from "node:path";

import { hostArch, hostPlatform } from "../src/platform/host";
import { pathExists, rmrf, runCommand } from "./releaseBuildUtils";

/**
 * Where it is inside the AppImage. AppRun puts `usr/lib` into LD_LIBRARY_PATH, which also reaches
 * the programs that people run from Cowork, so these libraries must not be there.
 */
export const MEDIA_TARGET = "usr/libexec/cowork-media";

export const PLUGINS = [
  // Pipeline
  "coreelements",
  "app",
  "playback",
  "typefindfunctions",
  "audioconvert",
  "audioresample",
  "volume",
  "videoconvertscale",
  "autodetect",
  // Files: MP4 and M4A, WebM, AVI, WAV, MP3, Ogg
  "isomp4",
  "matroska",
  "avi",
  "wavparse",
  "id3demux",
  "ogg",
  // Formats
  "audioparsers",
  "videoparsersbad",
  "libav",
  "mpg123",
  "opus",
  "vorbis",
  "vpx",
  // Loudspeakers
  "pulseaudio",
  "alsa",
] as const;

/** Libraries of the system. Every desktop has them, or the plugin that needs one is not used. */
const SYSTEM = new Set([
  "ld-linux-x86-64.so.2",
  "ld-linux-aarch64.so.1",
  "libc.so.6",
  "libm.so.6",
  "libdl.so.2",
  "libpthread.so.0",
  "librt.so.1",
  "libgcc_s.so.1",
  "libstdc++.so.6",
  "libz.so.1",
  "libdrm.so.2",
  "libasound.so.2",
  "libpulse.so.0",
  // An older one here would keep the system's own GTK from loading.
  "libglib-2.0.so.0",
  "libgobject-2.0.so.0",
  "libgmodule-2.0.so.0",
  "libgio-2.0.so.0",
]);

const GSTREAMER = "LGPL-2.1-or-later";

/** Libraries that may go into the AppImage, with their licenses. */
export const LIBRARIES: Readonly<Record<string, string>> = {
  "libgstreamer-1.0.so.0": GSTREAMER,
  "libgstallocators-1.0.so.0": GSTREAMER,
  "libgstapp-1.0.so.0": GSTREAMER,
  "libgstaudio-1.0.so.0": GSTREAMER,
  "libgstbase-1.0.so.0": GSTREAMER,
  "libgstcodecparsers-1.0.so.0": GSTREAMER,
  "libgstcodecs-1.0.so.0": GSTREAMER,
  "libgstpbutils-1.0.so.0": GSTREAMER,
  "libgstriff-1.0.so.0": GSTREAMER,
  "libgstrtp-1.0.so.0": GSTREAMER,
  "libgsttag-1.0.so.0": GSTREAMER,
  "libgstvideo-1.0.so.0": GSTREAMER,
  "liborc-0.4.so.0": "BSD-3-Clause",
  "libcap.so.2": "BSD-3-Clause",
  "libunwind.so.8": "MIT",
  "libdw.so.1": "LGPL-3.0-or-later",
  "libelf.so.1": "LGPL-3.0-or-later",
  "liblzma.so.5": "0BSD",
  "libzstd.so.1": "BSD-3-Clause",
  "libbz2.so.1.0": "bzip2-1.0.6",
  "libmpg123.so.0": "LGPL-2.1-only",
  "libogg.so.0": "BSD-3-Clause",
  "libopus.so.0": "BSD-3-Clause",
  "libvorbis.so.0": "BSD-3-Clause",
  "libvorbisenc.so.2": "BSD-3-Clause",
  "libvpx.so.9": "BSD-3-Clause",
};

/** FFmpeg, which only ever comes from the build below. */
const FFMPEG = /^lib(avcodec|avfilter|avformat|avutil|swresample|swscale)\.so\.\d+$/;

export const FFMPEG_FLAGS = [
  "--enable-shared",
  "--disable-static",
  "--disable-programs",
  "--disable-doc",
  "--disable-network",
  "--disable-autodetect",
  "--disable-avdevice",
  "--disable-everything",
  "--enable-decoder=h264,hevc,mpeg4,mjpeg,aac,aac_latm,alac,mp3float",
  "--enable-parser=h264,hevc,mpeg4video,mjpeg,aac,aac_latm,mpegaudio",
] as const;

/** Packages that have to be installed to put the media files together. */
const PACKAGES =
  "gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad " +
  "gstreamer1.0-libav gstreamer1.0-alsa gstreamer1.0-pulseaudio gstreamer1.0-tools " +
  "patchelf dpkg-dev nasm";

async function output(command: string[], env?: Record<string, string>): Promise<string> {
  const child = Bun.spawn(command, {
    stdout: "pipe",
    stderr: "pipe",
    env: { ...process.env, ...env },
  });
  const [text, problem, code] = await Promise.all([
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
    child.exited,
  ]);
  if (code !== 0) {
    throw new Error(`${command.join(" ")} failed (${code}): ${problem.trim() || text.trim()}`);
  }
  return text;
}

async function neededBy(file: string): Promise<string[]> {
  const names = await output(["patchelf", "--print-needed", file]);
  return names.split("\n").filter(Boolean);
}

/**
 * Finds every library that `files` need and that the system may lack, by name. Fails for one that
 * has no known license, so that an update of the build machine cannot bring one in.
 */
export async function collectLibraries(params: {
  files: readonly string[];
  /** The build of FFmpeg, then where the system keeps its libraries. */
  ffmpegDir: string;
  libraryDir: string;
  needed?: (file: string) => Promise<string[]>;
}): Promise<Map<string, string>> {
  const needed = params.needed ?? neededBy;
  const found = new Map<string, string>();
  const waiting = [...params.files];
  for (let file = waiting.pop(); file !== undefined; file = waiting.pop()) {
    for (const name of await needed(file)) {
      if (SYSTEM.has(name) || found.has(name)) continue;
      const isFfmpeg = FFMPEG.test(name);
      if (!isFfmpeg && !Object.hasOwn(LIBRARIES, name)) {
        throw new Error(
          `${path.basename(file)} needs ${name}, which is not in the list of scripts/linux_media.ts. Add it with its license, or leave the plugin out. Libraries under the GPL cannot be used.`,
        );
      }
      const source = path.join(isFfmpeg ? params.ffmpegDir : params.libraryDir, name);
      if (!(await pathExists(source))) {
        throw new Error(`${path.basename(file)} needs ${name}, which is not at ${source}.`);
      }
      found.set(name, source);
      waiting.push(source);
    }
  }
  return found;
}

/** Fails unless the settings of a build of FFmpeg say that it is under the LGPL. */
export function checkFfmpegLicense(config: string): void {
  for (const name of ["CONFIG_GPL", "CONFIG_VERSION3", "CONFIG_NONFREE"]) {
    if (!new RegExp(`^#define ${name} 0$`, "m").test(config)) {
      throw new Error(`This build of FFmpeg is not under LGPL 2.1 (${name} is not 0).`);
    }
  }
}

/** Builds the FFmpeg that this release of Ubuntu has, so that it fits the plugin that uses it. */
async function buildFfmpeg(
  workDir: string,
): Promise<{ libraryDir: string; sourceDir: string; version: string }> {
  const prefix = path.join(workDir, "ffmpeg");
  // apt checks the signature of the source.
  await runCommand(["apt-get", "source", "ffmpeg"], { cwd: workDir });
  const sources = await fs.readdir(workDir, { withFileTypes: true });
  const source = sources.find((entry) => entry.isDirectory() && /^ffmpeg-\d/.test(entry.name));
  if (!source) throw new Error("apt-get did not bring the source of FFmpeg.");
  const sourceDir = path.join(workDir, source.name);
  const libraryDir = path.join(prefix, "lib");
  await runCommand(
    ["./configure", `--prefix=${prefix}`, `--libdir=${libraryDir}`, ...FFMPEG_FLAGS],
    { cwd: sourceDir },
  );
  checkFfmpegLicense(await fs.readFile(path.join(sourceDir, "config.h"), "utf8"));
  await runCommand(["make", `-j${navigator.hardwareConcurrency}`], { cwd: sourceDir });
  await runCommand(["make", "install"], { cwd: sourceDir });
  const changes = path.join(sourceDir, "debian", "changelog");
  const version = await output(["dpkg-parsechangelog", "-l", changes, "-S", "Version"]);
  return { libraryDir, sourceDir, version: version.trim() };
}

/** Copies the license that the package of a file came with. Returns the name of the package. */
async function copyLicense(file: string, licenseDir: string): Promise<string> {
  const real = path.basename(await fs.realpath(file));
  const owners = await output(["dpkg", "-S", `*/${real}`]);
  const name = owners.split(":", 1)[0]?.trim();
  if (!name) throw new Error(`No package owns ${file}.`);
  await fs.copyFile(
    path.join("/usr/share/doc", name, "copyright"),
    path.join(licenseDir, `${name}.txt`),
  );
  return name;
}

/** Puts the media files for an AppImage together. Returns their folder. */
export async function stageLinuxMedia(params: { arch: string; workDir: string }): Promise<string> {
  if (hostPlatform() !== "linux" || hostArch() !== params.arch) {
    throw new Error("--bundle-media works only on Linux, for the kind of processor it runs on.");
  }
  const triple = params.arch === "arm64" ? "aarch64-linux-gnu" : "x86_64-linux-gnu";
  const libraryDir = path.join("/usr/lib", triple);
  const plugins = PLUGINS.map((name) => path.join(libraryDir, "gstreamer-1.0", `libgst${name}.so`));
  const scanner = path.join(libraryDir, "gstreamer1.0", "gstreamer-1.0", "gst-plugin-scanner");
  for (const file of [scanner, ...plugins]) {
    if (!(await pathExists(file))) {
      throw new Error(
        `${file} is missing. Install what the AppImage needs: apt install ${PACKAGES}`,
      );
    }
  }
  const workDir = path.join(params.workDir, "media");
  const outDir = path.join(workDir, "cowork-media");
  await rmrf(workDir);
  for (const folder of ["lib", "plugins", "licenses"]) {
    await fs.mkdir(path.join(outDir, folder), { recursive: true });
  }
  const ffmpeg = await buildFfmpeg(workDir);
  const libraries = await collectLibraries({
    // Cowork loads these two by itself.
    files: [
      scanner,
      ...plugins,
      path.join(libraryDir, "libgstapp-1.0.so.0"),
      path.join(libraryDir, "libgstallocators-1.0.so.0"),
    ],
    ffmpegDir: ffmpeg.libraryDir,
    libraryDir,
  });
  for (const name of ["libgstapp-1.0.so.0", "libgstallocators-1.0.so.0"]) {
    libraries.set(name, path.join(libraryDir, name));
  }

  const licenseDir = path.join(outDir, "licenses");
  const lines: string[] = [];
  const place = async (source: string, target: string, rpath: string) => {
    const copy = path.join(outDir, target);
    await fs.copyFile(source, copy);
    await fs.chmod(copy, 0o755);
    await runCommand(["patchelf", "--set-rpath", rpath, copy], { cwd: outDir });
  };
  for (const [name, source] of [...libraries].sort(([a], [b]) => a.localeCompare(b))) {
    await place(source, path.join("lib", name), "$ORIGIN");
    if (FFMPEG.test(name)) {
      lines.push(`${name}: LGPL-2.1-or-later, FFmpeg ${ffmpeg.version}, built for Cowork`);
    } else {
      const owner = await copyLicense(source, licenseDir);
      lines.push(`${name}: ${LIBRARIES[name]}, see licenses/${owner}.txt`);
    }
  }
  for (const source of plugins) {
    await place(source, path.join("plugins", path.basename(source)), "$ORIGIN/../lib");
    const owner = await copyLicense(source, licenseDir);
    lines.push(`${path.basename(source)}: ${GSTREAMER}, see licenses/${owner}.txt`);
  }
  await place(scanner, "gst-plugin-scanner", "$ORIGIN/lib");
  await fs.copyFile(
    path.join(ffmpeg.sourceDir, "COPYING.LGPLv2.1"),
    path.join(licenseDir, "ffmpeg.txt"),
  );
  await fs.writeFile(path.join(outDir, "NOTICE.txt"), noticeText(lines, ffmpeg.version));
  return outDir;
}

export function noticeText(lines: readonly string[], ffmpegVersion: string): string {
  return [
    "Cowork plays video and sound with these libraries. They are separate files under their own",
    "licenses, and each can be replaced with another build of the same version.",
    "",
    ...lines,
    "",
    "Their source is that of the Ubuntu packages with the same names, from",
    "https://launchpad.net/ubuntu/+source/. FFmpeg is the source package",
    `ffmpeg ${ffmpegVersion}, configured with:`,
    ...FFMPEG_FLAGS,
    "",
  ].join("\n");
}

const CHECKED_ELEMENTS =
  "playbin3 appsink qtdemux matroskademux wavparse h264parse avdec_h264 avdec_aac vp8dec vp9dec " +
  "opusdec vorbisdec mpg123audiodec autoaudiosink alsasink";

/**
 * Plays small files of every common kind with nothing but the files in `mediaDir`. Leaves these
 * small files in `samplesDir`, if there is one.
 */
async function verifyLinuxMedia(mediaDir: string, samplesDir?: string): Promise<void> {
  const root = path.resolve(mediaDir);
  const scratch = await fs.mkdtemp(path.join(process.env.RUNNER_TEMP ?? "/tmp", "cowork-media-"));
  const own = {
    LD_LIBRARY_PATH: path.join(root, "lib"),
    GST_PLUGIN_SYSTEM_PATH_1_0: path.join(root, "plugins"),
    GST_PLUGIN_PATH_1_0: "",
    GST_PLUGIN_SCANNER_1_0: path.join(root, "gst-plugin-scanner"),
    GST_REGISTRY_1_0: path.join(scratch, "registry.bin"),
  };
  try {
    for (const folder of ["lib", "plugins"]) {
      for (const name of await fs.readdir(path.join(root, folder))) {
        const needs = await output(["ldd", path.join(root, folder, name)]);
        if (needs.includes("not found")) throw new Error(`${name} lacks a library:\n${needs}`);
      }
    }
    for (const element of CHECKED_ELEMENTS.split(" ")) {
      await output(["gst-inspect-1.0", element], own);
    }
    const picture = "videotestsrc num-buffers=30 ! video/x-raw,width=320,height=180 ! videoconvert";
    const tone = "audiotestsrc num-buffers=50 ! audioconvert";
    const samples = {
      "a.mp4": `${picture} ! openh264enc ! h264parse ! mux. ${tone} ! avenc_aac ! mux. mp4mux name=mux`,
      "b.webm": `${picture} ! vp9enc deadline=1 ! mux. ${tone} ! opusenc ! mux. webmmux name=mux`,
      "c.mp3": `${tone} ! lamemp3enc`,
      "d.wav": `${tone} ! wavenc`,
    };
    for (const [name, pipeline] of Object.entries(samples)) {
      const file = path.join(scratch, name);
      // The system's own GStreamer makes the file.
      await output([
        "gst-launch-1.0",
        "-q",
        ...`${pipeline} ! filesink`.split(" "),
        `location=${file}`,
      ]);
      // The flags are those of Rune's player, which does not ask for the deinterlacer.
      const play = `gst-launch-1.0 playbin3 uri=file://${file} flags=video+audio+soft-volume video-sink=fakesink audio-sink=fakesink`;
      // A missing decoder for only the sound or the picture is a warning.
      const played = await output(["sh", "-c", `${play} 2>&1`], own);
      if (/missing|no decoder/i.test(played)) throw new Error(`${name} did not play:\n${played}`);
      console.log(`[media] ${name} plays.`);
      if (samplesDir) {
        await fs.mkdir(samplesDir, { recursive: true });
        await fs.copyFile(file, path.join(samplesDir, name));
      }
    }
  } finally {
    await rmrf(scratch);
  }
}

if (import.meta.main) {
  const [command, folder, samples] = process.argv.slice(2);
  if (command === "stage" && folder) {
    console.log(await stageLinuxMedia({ arch: hostArch(), workDir: path.resolve(folder) }));
  } else if (command === "verify" && folder) {
    await verifyLinuxMedia(folder, samples);
  } else {
    console.error("Usage: bun scripts/linux_media.ts stage <work folder>");
    console.error("       bun scripts/linux_media.ts verify <media folder> [folder for samples]");
    process.exit(1);
  }
}
