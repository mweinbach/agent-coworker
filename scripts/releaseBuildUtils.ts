import fs from "node:fs/promises";
import path from "node:path";

import { hostArch, hostPlatform } from "../src/platform/host";

export type BuildTarget = {
  platform: NodeJS.Platform;
  arch: string;
};

const RM_MAX_RETRIES = 10;
const RM_RETRY_DELAY_MS = 100;

export interface RmrfDeps {
  rmImpl?: (target: string, options: Parameters<typeof fs.rm>[1]) => Promise<void>;
}

export function parseFlagValue(argv: readonly string[], ...flagNames: string[]): string | null {
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === undefined) {
      continue;
    }
    for (const flag of flagNames) {
      if (arg === flag) {
        const value = argv[index + 1];
        if (!value || value.startsWith("--")) {
          throw new Error(`Missing value for ${arg}`);
        }
        return value;
      }
      const prefix = `${flag}=`;
      if (arg.startsWith(prefix)) {
        const value = arg.slice(prefix.length);
        if (!value) {
          throw new Error(`Missing value for ${flag}`);
        }
        return value;
      }
    }
  }
  return null;
}

function normalizeBuildPlatform(platform: string): NodeJS.Platform {
  const normalized = platform.trim().toLowerCase();
  if (normalized === "windows" || normalized === "win") {
    return "win32";
  }
  if (normalized === "mac" || normalized === "macos" || normalized === "osx") {
    return "darwin";
  }
  if (normalized === "linux") {
    return "linux";
  }
  if (normalized === "win32" || normalized === "darwin") {
    return normalized;
  }
  throw new Error(`Unsupported build platform: ${platform}`);
}

function normalizeBuildArch(arch: string): string {
  const normalized = arch.trim().toLowerCase();
  if (normalized === "amd64") {
    return "x64";
  }
  if (normalized === "aarch64") {
    return "arm64";
  }
  if (normalized === "x64" || normalized === "arm64") {
    return normalized;
  }
  throw new Error(`Unsupported build architecture: ${arch}`);
}

export function resolveBuildTarget(
  argv: readonly string[],
  env: NodeJS.ProcessEnv = process.env,
  defaultPlatform: NodeJS.Platform = hostPlatform(),
  defaultArch: string = hostArch(),
): BuildTarget {
  const envPlatform = env.COWORK_BUILD_PLATFORM?.trim() ? env.COWORK_BUILD_PLATFORM : undefined;
  const envArch = env.COWORK_BUILD_ARCH?.trim() ? env.COWORK_BUILD_ARCH : undefined;
  const explicitPlatform =
    parseFlagValue(argv, "--target-platform", "--platform") ??
    (argv.includes("--windows") ? "win32" : null) ??
    (argv.includes("--mac") ? "darwin" : null) ??
    (argv.includes("--linux") ? "linux" : null);
  const explicitArch =
    parseFlagValue(argv, "--target-arch", "--arch") ??
    (argv.includes("--arm64") ? "arm64" : null) ??
    (argv.includes("--x64") ? "x64" : null);

  return {
    platform: normalizeBuildPlatform(explicitPlatform ?? envPlatform ?? defaultPlatform),
    arch: normalizeBuildArch(explicitArch ?? envArch ?? defaultArch),
  };
}

export function resolveRustCompileTarget(platform: NodeJS.Platform, arch: string): string {
  if (platform !== "darwin" && platform !== "win32" && platform !== "linux") {
    throw new Error(
      `Unsupported Rust executable target platform: ${platform}; supported platforms are darwin, win32, and linux`,
    );
  }

  if (arch !== "x64" && arch !== "arm64") {
    throw new Error(
      `Unsupported Rust executable target architecture: ${arch}; supported architectures are x64 and arm64`,
    );
  }

  const rustArch = arch === "arm64" ? "aarch64" : "x86_64";
  switch (platform) {
    case "darwin":
      if (arch !== "arm64") {
        throw new Error(
          `Unsupported macOS target architecture: ${arch}; macOS builds support only arm64 (Apple silicon)`,
        );
      }
      return "aarch64-apple-darwin";
    case "win32":
      return `${rustArch}-pc-windows-msvc`;
    case "linux":
      return `${rustArch}-unknown-linux-gnu`;
  }
}

export async function rmrf(target: string, deps: RmrfDeps = {}): Promise<void> {
  await (deps.rmImpl ?? fs.rm)(target, {
    recursive: true,
    force: true,
    maxRetries: RM_MAX_RETRIES,
    retryDelay: RM_RETRY_DELAY_MS,
  });
}

export async function pathExists(target: string): Promise<boolean> {
  try {
    await fs.stat(target);
    return true;
  } catch {
    return false;
  }
}

export async function copyDir(src: string, dest: string): Promise<void> {
  await fs.mkdir(dest, { recursive: true });
  const entries = await fs.readdir(src, { withFileTypes: true });
  for (const entry of entries) {
    const from = path.join(src, entry.name);
    const to = path.join(dest, entry.name);
    if (entry.isDirectory()) {
      await copyDir(from, to);
      continue;
    }
    if (entry.isSymbolicLink()) {
      continue;
    }
    if (entry.isFile()) {
      await fs.copyFile(from, to);
    }
  }
}

export async function runCommand(
  command: string[],
  options: {
    cwd: string;
    env?: NodeJS.ProcessEnv;
    onStdout?: (output: string) => void;
  },
): Promise<void> {
  const proc = Bun.spawn(command, {
    cwd: options.cwd,
    stdout: options.onStdout ? "pipe" : "inherit",
    stderr: "inherit",
    env: options.env ?? process.env,
  });
  if (options.onStdout) {
    options.onStdout(await new Response(proc.stdout).text());
  }
  const exitCode = await proc.exited;
  if (exitCode !== 0) {
    throw new Error(`Command failed (${exitCode}): ${command.join(" ")}`);
  }
}
