import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";

import { hostPlatform } from "../src/platform/host";
import { home } from "../src/platform/paths";
import { scratchRoots } from "../src/platform/scratchRoots";

const ROOT = path.resolve(import.meta.dir, "..");
const PIN_FILE = path.join(ROOT, ".rune-pin.json");

interface RunePin {
  repo: string;
  rev: string;
}

/** Returns the default per-user inspect socket path shared by `start:inspect` and `rune-inspect` MCP. */
export function defaultInspectSocket(env: NodeJS.ProcessEnv = process.env): string {
  const override = env.COWORK_RUNE_INSPECT_SOCKET?.trim();
  if (override) {
    return override;
  }
  const platform = hostPlatform();
  if (platform === "win32") {
    return "\\\\.\\pipe\\cowork-rune-inspect";
  }
  const uid = typeof process.getuid === "function" ? process.getuid() : undefined;
  const filename =
    uid !== undefined ? `cowork-rune-inspect-${uid}.sock` : "cowork-rune-inspect.sock";
  const runtimeDir = env.XDG_RUNTIME_DIR?.trim();
  const tempDir = env.TMPDIR?.trim();
  const fallbackDir = scratchRoots(platform)[0] ?? "/tmp";
  const candidates = [runtimeDir, tempDir, fallbackDir]
    .filter((dir): dir is string => Boolean(dir))
    .map((dir) => path.join(dir, filename));
  // macOS SUN_PATH_MAX is 103 bytes (excluding NUL); fall back to /tmp if candidates are too deep.
  for (const candidate of candidates) {
    if (Buffer.byteLength(candidate) <= 103) {
      return candidate;
    }
  }
  return path.join(fallbackDir, filename);
}

function cargoBinDir(env: NodeJS.ProcessEnv = process.env): string {
  const cargoHome = env.CARGO_HOME?.trim();
  return path.join(cargoHome || path.join(home(env), ".cargo"), "bin");
}

function resolveExecutable(name: string, env: NodeJS.ProcessEnv = process.env): string {
  const suffix = hostPlatform() === "win32" ? ".exe" : "";
  const inCargo = path.join(cargoBinDir(env), `${name}${suffix}`);
  if (existsSync(inCargo)) {
    return inCargo;
  }
  return `${name}${suffix}`;
}

function readPin(): RunePin {
  const parsed = JSON.parse(readFileSync(PIN_FILE, "utf8")) as Partial<RunePin>;
  if (typeof parsed.repo !== "string" || typeof parsed.rev !== "string") {
    throw new Error(`Invalid Rune pin file: ${PIN_FILE}`);
  }
  return { repo: parsed.repo, rev: parsed.rev };
}

function runAndExit(command: string, args: string[]): never {
  const result = spawnSync(command, args, { cwd: ROOT, stdio: "inherit" });
  if (result.error) {
    const code = (result.error as NodeJS.ErrnoException).code;
    if (code === "ENOENT" && path.basename(command).startsWith("rune")) {
      console.error(
        `Failed to run ${command}: not installed. Install the pinned rune-cli with \`bun run rune:install\` (and check pins with \`bun run rune:check\`).`,
      );
      process.exit(1);
    }
    console.error(`Failed to run ${command}: ${result.error.message}`);
    process.exit(1);
  }
  process.exit(result.status ?? 1);
}

function installPinnedRune(force: boolean): never {
  const pin = readPin();
  const cargo = resolveExecutable("cargo");
  const args = ["install", "--git", pin.repo, "--rev", pin.rev, "rune-cli", "--locked"];
  if (force) args.push("--force");
  runAndExit(cargo, args);
}

if (import.meta.main) {
  const [sub, ...rest] = process.argv.slice(2);
  if (sub === "install") {
    installPinnedRune(rest.includes("--force"));
  }
  if (sub === "socket") {
    console.log(defaultInspectSocket());
    process.exit(0);
  }
  const rune = resolveExecutable("rune");
  if (sub === "mcp") {
    runAndExit(rune, ["inspect", "mcp", "--socket", defaultInspectSocket(), ...rest]);
  }
  runAndExit(rune, sub ? [sub, ...rest] : rest);
}
