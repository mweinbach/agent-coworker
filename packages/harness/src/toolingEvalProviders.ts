import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import type {
  ProviderId,
  ProviderRunResult,
  RecordedCommand,
  RecordedToolCall,
  TrialRequest,
  UsageStats,
} from "./toolingEvalTypes";

function emptyUsage(): UsageStats {
  return {
    inputTokens: 0,
    outputTokens: 0,
    cacheReadTokens: 0,
    cacheWriteTokens: 0,
    costUsd: null,
  };
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function asString(value: unknown): string {
  if (typeof value === "string") return value;
  if (Array.isArray(value)) return value.map(asString).join("");
  const rec = asRecord(value);
  if (rec && typeof rec.text === "string") return rec.text;
  return "";
}

function asNumber(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

export function resolveHostBinary(provider: ProviderId): string | null {
  const res = spawnSync("which", [provider], { encoding: "utf8" });
  if (res.status === 0) {
    const found = res.stdout.trim().split("\n")[0]?.trim();
    if (found) return found;
  }
  return null;
}

const ISOLATION_GUARD =
  "Work strictly inside the current working directory. Do not inspect parent or sibling temp directories, other repository checkouts on disk, or fetch repository files from the network.";

function buildProviderCommand(
  binary: string,
  request: TrialRequest,
): { argv: string[]; env: NodeJS.ProcessEnv; cwd: string } {
  const { target, workspaceDir, trialDir, prompt, systemPrompt, timeoutSec } = request;
  const appendSystemPrompt = [request.appendSystemPrompt, ISOLATION_GUARD]
    .filter(Boolean)
    .join("\n\n");

  // Build child env from current process env overlaid with isolated trial env, scrubbing
  // parent-checkout path pointers (e.g. INIT_CWD, npm_package_json) so baseline trials cannot
  // discover and read the live host repository.
  const env: NodeJS.ProcessEnv = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (v === undefined) continue;
    if (
      k === "PWD" ||
      k === "OLDPWD" ||
      k === "INIT_CWD" ||
      k === "EVAL_TRIAL_DIR" ||
      k.startsWith("npm_") ||
      k.startsWith("T3_") ||
      v.includes("/agent-coworker/") ||
      v.includes("/t3/worktrees/")
    ) {
      continue;
    }
    env[k] = v;
  }
  Object.assign(env, request.env);
  env.PWD = workspaceDir;
  // Never inherit CI or interactive pager flags that can block or distort CLI output.
  env.GIT_PAGER = "cat";
  env.PAGER = "cat";
  env.GIT_TERMINAL_PROMPT = "0";
  // Ensure CLI tools themselves don't lose node/bun/python if host PATH had them outside evalBinDir.
  // (Hidden binaries are omitted from evalBinDir; evalBinDir is the sole PATH when hideBinaries > 0.)

  switch (target.provider) {
    case "claude": {
      const args = [
        "-p",
        "--no-session-persistence",
        "--output-format",
        "stream-json",
        "--verbose",
        "--dangerously-skip-permissions",
        "--model",
        target.model,
        "--strict-mcp-config",
      ];
      if (target.effort) {
        args.push("--effort", target.effort);
      }
      if (systemPrompt) {
        args.push("--system-prompt", systemPrompt);
      }
      if (appendSystemPrompt) {
        args.push("--append-system-prompt", appendSystemPrompt);
      }
      args.push(prompt);
      return { argv: [binary, ...args], env, cwd: workspaceDir };
    }

    case "codex": {
      const lastMsgPath = path.join(trialDir, "codex-last.txt");
      const args = [
        "exec",
        "--skip-git-repo-check",
        "--ephemeral",
        "--no-read-memories",
        "--no-subagents",
        "--approve-for-me",
        "--json",
        "-C",
        workspaceDir,
        "-m",
        target.model,
        "-o",
        lastMsgPath,
      ];
      if (target.effort) {
        args.push("--effort", target.effort);
      }
      const extraInstructions = [systemPrompt, appendSystemPrompt].filter(Boolean).join("\n\n");
      if (systemPrompt) {
        const devInstrPath = path.join(path.dirname(workspaceDir), "developer-instructions.md");
        fs.writeFileSync(devInstrPath, extraInstructions, "utf8");
        args.push("-c", `model_instructions_file=${JSON.stringify(devInstrPath)}`);
        args.push(prompt);
      } else {
        const effectivePrompt = extraInstructions
          ? `<environment_note>\n${extraInstructions}\n</environment_note>\n\n${prompt}`
          : prompt;
        args.push(effectivePrompt);
      }
      return { argv: [binary, ...args], env, cwd: workspaceDir };
    }

    case "opencode": {
      const args = ["run", "--format", "json", "--auto", "--archived", "-m", target.model];
      const extraInstructions = [systemPrompt, appendSystemPrompt].filter(Boolean).join("\n\n");
      const effectivePrompt = extraInstructions
        ? `<system_instructions>\n${extraInstructions}\n</system_instructions>\n\n${prompt}`
        : prompt;
      args.push(effectivePrompt);
      return { argv: [binary, ...args], env, cwd: workspaceDir };
    }

    case "agy": {
      const extraInstructions = [systemPrompt, appendSystemPrompt].filter(Boolean).join("\n\n");
      const effectivePrompt = extraInstructions
        ? `<system_instructions>\n${extraInstructions}\n</system_instructions>\n\n${prompt}`
        : prompt;
      const args = [
        "--no-server",
        "--output-format",
        "stream-json",
        "--dangerously-skip-permissions",
        "--print-timeout",
        `${timeoutSec}s`,
        "--model",
        target.model,
      ];
      if (target.effort) {
        args.push("--effort", target.effort);
      }
      args.push(`-p=${effectivePrompt}`);
      return { argv: [binary, ...args], env, cwd: workspaceDir };
    }
  }
}

function parseJsonLines(raw: string): unknown[] {
  const out: unknown[] = [];
  for (const line of raw.split("\n")) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    try {
      out.push(JSON.parse(trimmed) as unknown);
    } catch {
      // ignore non-JSON progress lines
    }
  }
  return out;
}

function parseClaudeTrace(stdout: string): {
  finalText: string;
  commands: RecordedCommand[];
  toolCalls: RecordedToolCall[];
  usage: UsageStats;
  errorMessage?: string;
} {
  const events = parseJsonLines(stdout);
  const commands: RecordedCommand[] = [];
  const toolCalls: RecordedToolCall[] = [];
  const pendingUses = new Map<string, { name: string; input: unknown; command?: string }>();
  const usage = emptyUsage();
  let finalText = "";
  let errorMessage: string | undefined;

  for (const ev of events) {
    const rec = asRecord(ev);
    if (!rec) continue;
    const type = rec.type;

    if (type === "assistant") {
      const msg = asRecord(rec.message);
      const content = Array.isArray(msg?.content) ? msg.content : [];
      for (const block of content) {
        const b = asRecord(block);
        if (!b) continue;
        if (b.type === "text" && typeof b.text === "string") {
          finalText = b.text;
        } else if (b.type === "tool_use" && typeof b.id === "string") {
          const name = typeof b.name === "string" ? b.name : "unknown";
          const input = b.input;
          const inpRec = asRecord(input);
          const command =
            name.toLowerCase() === "bash" && typeof inpRec?.command === "string"
              ? inpRec.command
              : undefined;
          pendingUses.set(b.id, { name, input, command });
        }
      }
    } else if (type === "user") {
      const msg = asRecord(rec.message);
      const content = Array.isArray(msg?.content) ? msg.content : [];
      for (const block of content) {
        const b = asRecord(block);
        if (b?.type !== "tool_result") continue;
        const id = typeof b.tool_use_id === "string" ? b.tool_use_id : "";
        const pending = pendingUses.get(id);
        const output =
          typeof b.content === "string"
            ? b.content
            : Array.isArray(b.content)
              ? b.content.map(asString).join("\n")
              : JSON.stringify(b.content ?? "");
        const failed = b.is_error === true;
        if (pending) {
          toolCalls.push({ name: pending.name, input: pending.input, output, failed });
          if (pending.command !== undefined) {
            const exitMatch = /Exit code[:\s]+(\d+)/i.exec(output);
            const exitCode = exitMatch ? Number(exitMatch[1]) : failed ? 1 : 0;
            commands.push({
              command: pending.command,
              exitCode,
              output,
              failed: failed || exitCode !== 0,
              source: "trace",
            });
          }
          pendingUses.delete(id);
        }
      }
    } else if (type === "result") {
      if (typeof rec.result === "string" && rec.result.trim()) {
        finalText = rec.result;
      }
      if (rec.is_error === true && typeof rec.result === "string") {
        errorMessage = rec.result;
      }
      const u = asRecord(rec.usage);
      if (u) {
        usage.inputTokens = asNumber(u.input_tokens);
        usage.outputTokens = asNumber(u.output_tokens);
        usage.cacheReadTokens = asNumber(u.cache_read_input_tokens);
        usage.cacheWriteTokens = asNumber(u.cache_creation_input_tokens);
      }
      if (typeof rec.total_cost_usd === "number") {
        usage.costUsd = rec.total_cost_usd;
      }
    }
  }

  return { finalText, commands, toolCalls, usage, errorMessage };
}

function parseCodexTrace(
  stdout: string,
  trialDir: string,
): {
  finalText: string;
  commands: RecordedCommand[];
  toolCalls: RecordedToolCall[];
  usage: UsageStats;
  errorMessage?: string;
} {
  const events = parseJsonLines(stdout);
  const commands: RecordedCommand[] = [];
  const toolCalls: RecordedToolCall[] = [];
  const usage = emptyUsage();
  let finalText = "";
  let errorMessage: string | undefined;

  for (const ev of events) {
    const rec = asRecord(ev);
    if (!rec) continue;
    if (rec.type === "item.completed") {
      const item = asRecord(rec.item);
      if (!item) continue;
      if (item.type === "command_execution") {
        const command = typeof item.command === "string" ? item.command : "";
        const exitCode = typeof item.exit_code === "number" ? item.exit_code : null;
        const output = typeof item.aggregated_output === "string" ? item.aggregated_output : "";
        const failed = item.status === "failed" || (exitCode !== null && exitCode !== 0);
        commands.push({ command, exitCode, output, failed, source: "trace" });
        toolCalls.push({ name: "command_execution", input: { command }, output, failed });
      } else if (item.type === "agent_message" && typeof item.text === "string") {
        finalText = item.text;
      } else if (item.type === "tool_call" || item.type === "mcp_tool_call") {
        const name = typeof item.tool === "string" ? item.tool : String(item.type);
        toolCalls.push({
          name,
          input: item.arguments ?? item.input ?? {},
          output: asString(item.result ?? item.output ?? ""),
          failed: item.status === "failed",
        });
      } else if (item.type === "error") {
        errorMessage = asString(item.message ?? item.text ?? JSON.stringify(item));
      }
    } else if (rec.type === "turn.completed") {
      const u = asRecord(rec.usage);
      if (u) {
        usage.inputTokens += asNumber(u.input_tokens);
        usage.outputTokens += asNumber(u.output_tokens);
        usage.cacheReadTokens += asNumber(u.cached_input_tokens);
        usage.cacheWriteTokens += asNumber(u.cache_write_input_tokens);
      }
    } else if (rec.type === "turn.failed" || rec.type === "error") {
      errorMessage = asString(rec.message ?? rec.error ?? JSON.stringify(rec));
    }
  }

  const lastMsgPath = path.join(trialDir, "codex-last.txt");
  if (!finalText && fs.existsSync(lastMsgPath)) {
    finalText = fs.readFileSync(lastMsgPath, "utf8");
  }
  return { finalText, commands, toolCalls, usage, errorMessage };
}

function parseOpencodeTrace(stdout: string): {
  finalText: string;
  commands: RecordedCommand[];
  toolCalls: RecordedToolCall[];
  usage: UsageStats;
  errorMessage?: string;
} {
  const events = parseJsonLines(stdout);
  const commands: RecordedCommand[] = [];
  const toolCalls: RecordedToolCall[] = [];
  const usage = emptyUsage();
  let costSum = 0;
  let sawCost = false;
  const textChunks: string[] = [];
  let errorMessage: string | undefined;

  for (const ev of events) {
    const rec = asRecord(ev);
    if (!rec) continue;
    const part = asRecord(rec.part);
    if (rec.type === "text" && part && typeof part.text === "string") {
      textChunks.push(part.text);
    } else if (rec.type === "tool_use" && part) {
      const tool = typeof part.tool === "string" ? part.tool : "tool";
      const state = asRecord(part.state);
      const input = state?.input ?? {};
      const output = asString(state?.output ?? state?.error ?? "");
      const status = typeof state?.status === "string" ? state.status : "";
      const meta = asRecord(state?.metadata);
      const innerMeta = asRecord(meta?.metadata);
      const rawExit = meta?.exit ?? meta?.exitCode ?? innerMeta?.exit ?? innerMeta?.exitCode;
      const exitCode = typeof rawExit === "number" ? rawExit : null;
      const failed = status === "error" || (exitCode !== null && exitCode !== 0);
      toolCalls.push({ name: tool, input, output, failed });
      if (tool === "bash" || tool === "shell" || tool === "execute") {
        const inpRec = asRecord(input);
        const cmd =
          typeof inpRec?.command === "string"
            ? inpRec.command
            : typeof inpRec?.code === "string"
              ? inpRec.code
              : "";
        commands.push({ command: cmd, exitCode, output, failed, source: "trace" });
      }
    } else if (rec.type === "step_finish" && part) {
      const tokens = asRecord(part.tokens);
      const cache = asRecord(tokens?.cache);
      if (tokens) {
        usage.inputTokens += asNumber(tokens.input);
        usage.outputTokens += asNumber(tokens.output);
        usage.cacheReadTokens += asNumber(cache?.read);
        usage.cacheWriteTokens += asNumber(cache?.write);
      }
      if (typeof part.cost === "number") {
        costSum += part.cost;
        sawCost = true;
      }
    } else if (rec.type === "error") {
      errorMessage = asString(rec.error ?? rec.message ?? JSON.stringify(rec));
    }
  }

  usage.costUsd = sawCost ? costSum : null;
  return { finalText: textChunks.join(""), commands, toolCalls, usage, errorMessage };
}

function parseAgyTrace(stdout: string): {
  finalText: string;
  commands: RecordedCommand[];
  toolCalls: RecordedToolCall[];
  usage: UsageStats;
  errorMessage?: string;
} {
  const events = parseJsonLines(stdout);
  const commands: RecordedCommand[] = [];
  const toolCalls: RecordedToolCall[] = [];
  const usage = emptyUsage();
  let finalText = "";
  let errorMessage: string | undefined;

  for (const ev of events) {
    const rec = asRecord(ev);
    if (!rec) continue;
    if (typeof rec.response === "string" && rec.response) {
      finalText = rec.response;
    }
    if (typeof rec.error === "string" && rec.error) {
      errorMessage = rec.error;
    }
    if (rec.type === "assistant" || rec.type === "message") {
      const txt = asString(rec.text ?? rec.content ?? "");
      if (txt) finalText = txt;
    }
    if (rec.type === "tool_result" || rec.type === "command_execution") {
      const name = typeof rec.tool === "string" ? rec.tool : String(rec.type);
      const cmd = typeof rec.command === "string" ? rec.command : "";
      const output = asString(rec.output ?? rec.result ?? "");
      const failed = rec.is_error === true || rec.status === "error" || rec.status === "failed";
      toolCalls.push({ name, input: rec.input ?? { command: cmd }, output, failed });
      if (cmd) {
        const exitCode = typeof rec.exit_code === "number" ? rec.exit_code : failed ? 1 : 0;
        commands.push({ command: cmd, exitCode, output, failed, source: "trace" });
      }
    }
    const u = asRecord(rec.usage);
    if (u) {
      usage.inputTokens = Math.max(usage.inputTokens, asNumber(u.input_tokens));
      usage.outputTokens = Math.max(usage.outputTokens, asNumber(u.output_tokens));
      usage.cacheReadTokens = Math.max(usage.cacheReadTokens, asNumber(u.cache_read_tokens));
    }
  }

  return { finalText, commands, toolCalls, usage, errorMessage };
}

export async function runProviderTrial(request: TrialRequest): Promise<ProviderRunResult> {
  const rawStdoutPath = path.join(request.trialDir, "stdout.jsonl");
  const rawStderrPath = path.join(request.trialDir, "stderr.log");
  const binary = resolveHostBinary(request.target.provider);
  if (!binary) {
    return {
      status: "error",
      exitCode: null,
      durationMs: 0,
      finalText: "",
      errorMessage: `CLI binary "${request.target.provider}" not found on PATH.`,
      commands: [],
      toolCalls: [],
      usage: emptyUsage(),
      rawStdoutPath,
      rawStderrPath,
      argv: [],
    };
  }

  const { argv, env, cwd } = buildProviderCommand(binary, request);
  const started = Date.now();
  const stdoutChunks: Buffer[] = [];
  const stderrChunks: Buffer[] = [];

  const outcome = await new Promise<{ exitCode: number | null; timedOut: boolean; err?: string }>(
    (resolve) => {
      const child = spawn(argv[0] ?? binary, argv.slice(1), {
        cwd,
        env,
        stdio: ["ignore", "pipe", "pipe"],
      });

      let settled = false;
      let timedOut = false;
      const timer = setTimeout(() => {
        if (settled) return;
        timedOut = true;
        child.kill("SIGTERM");
        setTimeout(() => {
          if (!settled) child.kill("SIGKILL");
        }, 5_000).unref();
      }, request.timeoutSec * 1_000);

      child.stdout.on("data", (chunk: Buffer) => stdoutChunks.push(chunk));
      child.stderr.on("data", (chunk: Buffer) => stderrChunks.push(chunk));
      child.on("error", (error) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve({ exitCode: null, timedOut: false, err: error.message });
      });
      child.on("close", (code) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve({ exitCode: code, timedOut });
      });
    },
  );

  const durationMs = Date.now() - started;
  const stdout = Buffer.concat(stdoutChunks).toString("utf8");
  const stderr = Buffer.concat(stderrChunks).toString("utf8");
  fs.writeFileSync(rawStdoutPath, stdout, "utf8");
  fs.writeFileSync(rawStderrPath, stderr, "utf8");

  let parsed: {
    finalText: string;
    commands: RecordedCommand[];
    toolCalls: RecordedToolCall[];
    usage: UsageStats;
    errorMessage?: string;
  };
  switch (request.target.provider) {
    case "claude":
      parsed = parseClaudeTrace(stdout);
      break;
    case "codex":
      parsed = parseCodexTrace(stdout, request.trialDir);
      break;
    case "opencode":
      parsed = parseOpencodeTrace(stdout);
      break;
    case "agy":
      parsed = parseAgyTrace(stdout);
      break;
  }

  const combinedErr = [parsed.errorMessage, outcome.err, stderr.slice(0, 600)]
    .filter(Boolean)
    .join(" | ");
  const authRequired =
    /authentication required|authentication failed|please visit the url to log in|not logged in|run `agy login`/i.test(
      `${stdout}\n${stderr}`,
    );

  let status: ProviderRunResult["status"] = "ok";
  if (authRequired) {
    status = "auth_required";
  } else if (outcome.timedOut) {
    status = "timeout";
  } else if (outcome.err || (outcome.exitCode !== null && outcome.exitCode !== 0)) {
    status = "error";
  }

  fs.writeFileSync(path.join(request.trialDir, "final.txt"), parsed.finalText, "utf8");

  const result: ProviderRunResult = {
    status,
    exitCode: outcome.exitCode,
    durationMs,
    finalText: parsed.finalText,
    ...(status !== "ok" && combinedErr ? { errorMessage: combinedErr.slice(0, 800) } : {}),
    commands: parsed.commands,
    toolCalls: parsed.toolCalls,
    usage: parsed.usage,
    rawStdoutPath,
    rawStderrPath,
    argv,
  };
  fs.writeFileSync(
    path.join(request.trialDir, "trace.json"),
    `${JSON.stringify(result, null, 2)}\n`,
    "utf8",
  );
  return result;
}
