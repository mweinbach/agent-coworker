import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import path from "node:path";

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
  if (process.platform === "win32") {
    return "\\\\.\\pipe\\cowork-rune-inspect";
  }
  const candidate = path.join(tmpdir(), "cowork-rune-inspect.sock");
  // macOS SUN_PATH_MAX is 103 bytes (excluding NUL); fall back to /tmp if TMPDIR is unusually deep.
  return Buffer.byteLength(candidate) <= 103 ? candidate : "/tmp/cowork-rune-inspect.sock";
}

function cargoBinDir(env: NodeJS.ProcessEnv = process.env): string {
  const cargoHome = env.CARGO_HOME?.trim();
  return path.join(cargoHome || path.join(homedir(), ".cargo"), "bin");
}

function resolveExecutable(name: string, env: NodeJS.ProcessEnv = process.env): string {
  const suffix = process.platform === "win32" ? ".exe" : "";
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
    console.error(`Failed to run ${command}: ${result.error.message}`);
    process.exit(1);
  }
  process.exit(result.status ?? 1);
}

function installPinnedRune(): never {
  const pin = readPin();
  const cargo = resolveExecutable("cargo");
  runAndExit(cargo, [
    "install",
    "--git",
    pin.repo,
    "--rev",
    pin.rev,
    "rune-cli",
    "--locked",
    "--force",
  ]);
}

if (import.meta.main) {
  const [sub, ...rest] = process.argv.slice(2);
  if (sub === "install") {
    installPinnedRune();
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
