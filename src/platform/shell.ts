import { hostPlatform } from "./host";

/**
 * The command dialect the bash tool's shell actually parses on a platform:
 * PowerShell on Windows (pwsh/powershell.exe), POSIX sh elsewhere.
 * This is the ONE platform fact the model is told about command execution;
 * everything else (binary selection, quoting transport, PATH prelude) is
 * owned by this module and invisible to the model.
 */
export type ShellDialect = "posix" | "powershell";

export function shellDialect(platform: NodeJS.Platform = hostPlatform()): ShellDialect {
  return platform === "win32" ? "powershell" : "posix";
}

/**
 * PowerShell's lexer treats the Unicode smart-quote family (U+2018–U+201B) as
 * single-quote delimiters, so they must be escaped (by doubling, like ASCII
 * `'`) or they terminate the string and inject.
 */
const POWERSHELL_QUOTE_FAMILY = /['‘’‚‛]/g;

/**
 * Quote a value for safe embedding in a command of the given dialect.
 * posix: single-quote wrap with `'\''` escaping. powershell: single-quote wrap
 * doubling every character PowerShell's lexer accepts as a single quote
 * (ASCII and smart variants).
 */
export function quoteShellValue(value: string, dialect: ShellDialect): string {
  if (dialect === "powershell") {
    return `'${value.replace(POWERSHELL_QUOTE_FAMILY, (q) => q + q)}'`;
  }
  return quotePosixShellValue(value);
}

function quotePosixShellValue(value: string): string {
  return `'${value.replaceAll("'", "'\\''")}'`;
}

function envValue(env: Record<string, string | undefined>, name: string): string | undefined {
  const exact = env[name];
  if (exact !== undefined) return exact;
  const key = Object.keys(env).find((candidate) => candidate.toLowerCase() === name.toLowerCase());
  return key ? env[key] : undefined;
}

/**
 * The canonical Python invocation for a platform+environment: the managed
 * runtime's absolute interpreter when COWORK_RUNTIME_PYTHON is set, otherwise
 * bare `python` (win32; the runtime PATH prelude guarantees it when the
 * managed runtime is active) or `python3` (POSIX). NEVER `py -3` — the py
 * launcher resolves via the Windows registry and bypasses the runtime PATH
 * prelude, which is how Windows sessions ended up on system Python with
 * missing packages while macOS/Linux sessions worked.
 */
function pythonInvocation(
  env: NodeJS.ProcessEnv = process.env,
  platform: NodeJS.Platform = hostPlatform(),
): { command: string; display: string } {
  const runtimePython = envValue(env, "COWORK_RUNTIME_PYTHON");
  if (runtimePython) return { command: runtimePython, display: runtimePython };
  const bare = platform === "win32" ? "python" : "python3";
  return { command: bare, display: bare };
}

/**
 * Canned cross-platform commands for harness prompts and evals — the command
 * strings a model would be expected to produce on the given platform. Absorbs
 * packages/harness/src/platformCommands.ts (which now re-exports this).
 */
export interface PlatformCommands {
  runPythonScript(scriptPath: string): string;
  printWorkingDirectory(): string;
  listDirectory(dirPath?: string): string;
  countLines(filePath: string): string;
}

export function commands(
  platform: NodeJS.Platform = hostPlatform(),
  env: NodeJS.ProcessEnv = process.env,
): PlatformCommands {
  const dialect = shellDialect(platform);
  const python = pythonInvocation(env, platform);
  const q = (value: string) => quoteShellValue(value, dialect);
  if (dialect === "powershell") {
    // Managed interpreter paths are data, never PowerShell syntax. Always
    // quote and call-operate them so metacharacters (& ; ( ) ` etc.) remain
    // literal path bytes. The bare fallback stays concise.
    const invoke = envValue(env, "COWORK_RUNTIME_PYTHON")
      ? `& ${q(python.command)}`
      : python.command;
    return {
      runPythonScript: (scriptPath) => `${invoke} ${q(scriptPath)}`,
      printWorkingDirectory: () => "(Get-Location).Path",
      listDirectory: (dirPath) =>
        dirPath ? `Get-ChildItem -Force ${q(dirPath)}` : "Get-ChildItem -Force",
      countLines: (filePath) => `(Get-Content ${q(filePath)} | Measure-Object -Line).Lines`,
    };
  }
  return {
    runPythonScript: (scriptPath) => `${q(python.command)} ${q(scriptPath)}`,
    printWorkingDirectory: () => "pwd",
    listDirectory: (dirPath) => (dirPath ? `ls -la ${q(dirPath)}` : "ls -la"),
    countLines: (filePath) => `wc -l ${q(filePath)}`,
  };
}
