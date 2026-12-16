import { describe, expect, test } from "bun:test";
import fs from "node:fs/promises";
import path from "node:path";

import { buildServerBinary } from "../scripts/build_cowork_server_binary";
import { buildWorkspaceDevBinaryArgs } from "../scripts/workspaceRustBinary";
import { hostArch, hostPlatform } from "../src/platform/host";
import { scratchRoots } from "../src/platform/scratchRoots";

describe("standalone server bundles", () => {
  test("rejects repository-root output before compiling or deleting source resources", async () => {
    const root = await fs.mkdtemp(path.join(scratchRoots()[0], "cowork-server-build-"));
    const source = path.join(root, "prompts", "system.md");
    let compiled = false;
    try {
      await fs.mkdir(path.dirname(source), { recursive: true });
      await fs.writeFile(source, "protected source");

      const failure = await buildServerBinary({
        root,
        argv: ["--outfile", "cowork-server", "--platform", "linux", "--arch", "x64"],
        commandRunner: async () => {
          compiled = true;
        },
      }).then(
        () => null,
        (error: unknown) => error,
      );

      expect(await fs.readFile(source, "utf8").catch(() => null)).toBe("protected source");
      expect(compiled).toBe(false);
      expect(failure).toBeInstanceOf(Error);
    } finally {
      await fs.rm(root, { recursive: true, force: true });
    }
  });

  test.each(["prompts/generated", "src/generated", "crates/generated", "build-link"])(
    "rejects unsafe output through %s before creating build directories",
    async (directory) => {
      const root = await fs.mkdtemp(path.join(scratchRoots()[0], "cowork-server-build-"));
      let compiled = false;
      try {
        await fs.mkdir(path.join(root, "prompts"));
        await fs.mkdir(path.join(root, "crates"), { recursive: true });
        await fs.writeFile(path.join(root, "prompts", "system.md"), "protected source");
        if (directory === "build-link") {
          await fs.symlink(root, path.join(root, directory), "junction");
        }
        const outfile = path.join(root, directory, "cowork-server");
        await expect(
          buildServerBinary({
            root,
            argv: ["--outfile", outfile, "--platform", "linux", "--arch", "x64"],
            commandRunner: async () => {
              compiled = true;
            },
          }),
        ).rejects.toThrow("Unsafe server bundle output");
        expect(compiled).toBe(false);
        expect(await fs.readFile(path.join(root, "prompts", "system.md"), "utf8")).toBe(
          "protected source",
        );
        await expect(fs.stat(outfile)).rejects.toThrow();
        if (directory !== "build-link") {
          await expect(fs.stat(path.dirname(outfile))).rejects.toThrow();
        }
      } finally {
        await fs.rm(root, { recursive: true, force: true });
      }
    },
  );

  test.each([
    { arch: "x64", rustTarget: "x86_64-pc-windows-msvc" },
    { arch: "arm64", rustTarget: "aarch64-pc-windows-msvc" },
  ])(
    "stages a complete Rust server and CLI bundle for Windows $arch without external sandbox helpers",
    async ({ arch, rustTarget }) => {
      const root = await fs.mkdtemp(path.join(scratchRoots()[0], "cowork-server-windows-"));
      const outfile = path.join(root, "dist", "bundle", "cowork-server.exe");
      const commands: string[][] = [];
      let observedMxcTelemetryPath: string | undefined;
      try {
        await fs.mkdir(path.join(root, "prompts"));
        await fs.writeFile(path.join(root, "prompts", "system.md"), "bundled prompt");
        await fs.mkdir(path.join(root, "prompts", "system-models", ".research"), {
          recursive: true,
        });
        await fs.writeFile(
          path.join(root, "prompts", "system-models", ".research", "notes.md"),
          "maintainer notes",
        );
        await fs.mkdir(path.join(root, "docs"));
        await fs.writeFile(path.join(root, "docs", "architecture.md"), "repo docs");
        const protectedFile = path.join(root, "Cargo.lock");
        await fs.writeFile(protectedFile, "protected lockfile");
        await fs.mkdir(path.dirname(outfile), { recursive: true });
        await fs.link(
          protectedFile,
          path.join(path.dirname(outfile), "cowork-server-manifest.json"),
        );

        await buildServerBinary({
          root,
          argv: ["--outfile", outfile, "--platform", "win32", "--arch", arch],
          commandRunner: async (command, { env, onStdout }) => {
            commands.push(command);
            if (command[0] === "cargo" && command.includes("cowork-server")) {
              observedMxcTelemetryPath = env?.MXC_TELEMETRY_COMPONENT_PATH;
              const workspaceReleaseDir = path.join(root, "custom-target", rustTarget, "release");
              await fs.mkdir(workspaceReleaseDir, { recursive: true });
              const previousReleaseDir = path.join(root, "target", rustTarget, "release");
              await fs.mkdir(previousReleaseDir, { recursive: true });
              const events = [];
              for (const [name, content] of [
                ["cowork-server", "rust server"],
                ["cowork", "rust cli"],
              ]) {
                const executable = path.join(workspaceReleaseDir, `${name}.exe`);
                await fs.writeFile(executable, content);
                await fs.writeFile(path.join(previousReleaseDir, `${name}.exe`), "stale binary");
                events.push(
                  JSON.stringify({ reason: "compiler-artifact", target: { name }, executable }),
                );
              }
              onStdout?.(events.join("\n"));
            }
          },
        });

        const outputDir = path.dirname(outfile);
        expect(await fs.readFile(protectedFile, "utf8")).toBe("protected lockfile");
        expect(observedMxcTelemetryPath).toBe("");
        expect(await fs.readFile(outfile, "utf8")).toBe("rust server");
        expect(await fs.readFile(path.join(outputDir, "cowork.exe"), "utf8")).toBe("rust cli");
        const sidecarManifest = JSON.parse(
          await fs.readFile(path.join(outputDir, "cowork-server-manifest.json"), "utf8"),
        );
        expect(sidecarManifest).toEqual({
          targetTriple: rustTarget,
          platform: "win32",
          arch,
          launch: {
            kind: "executable",
            path: "cowork-server.exe",
          },
        });
        expect(await fs.readFile(path.join(outputDir, "prompts", "system.md"), "utf8")).toBe(
          "bundled prompt",
        );
        expect(await Bun.file(path.join(outputDir, "docs", "architecture.md")).exists()).toBe(
          false,
        );
        expect(
          await Bun.file(
            path.join(outputDir, "prompts", "system-models", ".research", "notes.md"),
          ).exists(),
        ).toBe(false);
        expect(commands).toContainEqual([
          "cargo",
          "build",
          "--release",
          "--locked",
          "-p",
          "cowork-server",
          "-p",
          "cowork-cli",
          "--target",
          rustTarget,
          "--message-format=json-render-diagnostics",
        ]);
        const crossCompile = hostPlatform() !== "win32" || hostArch() !== arch;
        expect(commands.filter(([bin]) => bin === "rustup")).toEqual(
          crossCompile ? [["rustup", "target", "add", rustTarget]] : [],
        );
      } finally {
        await fs.rm(root, { recursive: true, force: true });
      }
    },
  );

  test("builds unified dev Cargo args for server, CLI, and protocol manifest binaries", () => {
    expect(
      buildWorkspaceDevBinaryArgs(["cowork-server", "cowork", "cowork-protocol-manifest"]),
    ).toEqual([
      "build",
      "-p",
      "cowork-server",
      "-p",
      "cowork-cli",
      "-p",
      "cowork-protocol",
      "--bin",
      "cowork-server",
      "--bin",
      "cowork",
      "--bin",
      "cowork-protocol-manifest",
      "--message-format=json-render-diagnostics",
    ]);
  });
});
