import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import type {
  CheckResult,
  EvalCase,
  EvalCheck,
  ProviderRunResult,
  RecordedCommand,
  RunSummary,
  SpyEvent,
  TrialRequest,
  TrialResult,
} from "./toolingEvalTypes";
import { listChangedFiles, readSpyEvents, syncSpyLog } from "./toolingEvalWorkspace";

function stripComments(source: string): string {
  const withoutBlocks = source.replace(/\/\*[\s\S]*?\*\//g, "");
  return withoutBlocks
    .split("\n")
    .map((line) => line.replace(/\/\/.*$/, ""))
    .join("\n");
}

function matchText(haystack: string, pattern: string, regex: boolean, flags: string): boolean {
  if (regex) {
    return new RegExp(pattern, flags).test(haystack);
  }
  if (flags.includes("i")) {
    return haystack.toLowerCase().includes(pattern.toLowerCase());
  }
  return haystack.includes(pattern);
}

function getJsonPath(obj: unknown, dotPath: string): { found: boolean; value: unknown } {
  let cur: unknown = obj;
  for (const part of dotPath.split(".")) {
    if (typeof cur !== "object" || cur === null) {
      return { found: false, value: undefined };
    }
    if (Array.isArray(cur)) {
      const idx = Number(part);
      if (!Number.isInteger(idx) || idx < 0 || idx >= cur.length) {
        return { found: false, value: undefined };
      }
      cur = cur[idx];
    } else if (Object.hasOwn(cur, part)) {
      cur = (cur as Record<string, unknown>)[part];
    } else {
      return { found: false, value: undefined };
    }
  }
  return { found: true, value: cur };
}

function combineCommands(
  traceCommands: RecordedCommand[],
  spyEvents: SpyEvent[],
): RecordedCommand[] {
  const combined = [...traceCommands];
  for (const ev of spyEvents) {
    const joined = [ev.bin, ...ev.argv].join(" ");
    combined.push({
      command: joined,
      exitCode: null,
      output: "",
      failed: false,
      source: "spy",
    });
  }
  return combined;
}

/** Splits a shell command string into top-level command segments on unquoted `;`, `&&`, `||`, `|`, `\n`. */
function splitShellCommands(input: string): string[] {
  const segments: string[] = [];
  let cur = "";
  let quote: "'" | '"' | null = null;
  for (let i = 0; i < input.length; i += 1) {
    const ch = input[i] ?? "";
    const next = input[i + 1] ?? "";
    if (quote === "'") {
      if (ch === "'") quote = null;
      cur += ch;
      continue;
    }
    if (quote === '"') {
      if (ch === "\\" && next) {
        cur += ch + next;
        i += 1;
        continue;
      }
      if (ch === '"') quote = null;
      cur += ch;
      continue;
    }
    if (ch === "\\" && next) {
      cur += ch + next;
      i += 1;
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      cur += ch;
      continue;
    }
    if (ch === ";" || ch === "\n" || ch === "|") {
      segments.push(cur.trim());
      cur = "";
      if (ch === "|" && next === "|") i += 1;
      continue;
    }
    if (ch === "&" && next === "&") {
      segments.push(cur.trim());
      cur = "";
      i += 1;
      continue;
    }
    cur += ch;
  }
  if (cur.trim()) segments.push(cur.trim());
  return segments;
}

function evaluateCheck(
  check: EvalCheck,
  ctx: {
    workspaceDir: string;
    env: Record<string, string>;
    finalText: string;
    changedFiles: Set<string>;
    traceCommands: RecordedCommand[];
    allCommands: RecordedCommand[];
    spyEvents: SpyEvent[];
  },
): CheckResult {
  const { workspaceDir, env, finalText, changedFiles, traceCommands, allCommands, spyEvents } = ctx;
  const finish = (passed: boolean, detail: string): CheckResult => ({
    id: check.id,
    description: check.description,
    type: check.type,
    required: check.required,
    weight: check.weight,
    passed,
    detail,
  });

  const absPath = check.path ? path.join(workspaceDir, check.path) : "";
  const pat = check.pattern ?? "";

  switch (check.type) {
    case "file_exists": {
      const ok = Boolean(check.path) && fs.existsSync(absPath);
      return finish(ok, ok ? `exists: ${check.path}` : `missing: ${check.path}`);
    }

    case "file_not_exists": {
      const ok = Boolean(check.path) && !fs.existsSync(absPath);
      return finish(ok, ok ? `absent: ${check.path}` : `unexpectedly exists: ${check.path}`);
    }

    case "file_changed": {
      const ok = Boolean(check.path) && changedFiles.has(check.path ?? "");
      return finish(ok, ok ? `changed: ${check.path}` : `unchanged: ${check.path}`);
    }

    case "file_unchanged": {
      const ok = Boolean(check.path) && !changedFiles.has(check.path ?? "");
      return finish(ok, ok ? `unchanged: ${check.path}` : `unexpectedly changed: ${check.path}`);
    }

    case "file_contains": {
      if (!check.path || !fs.existsSync(absPath) || !fs.statSync(absPath).isFile()) {
        return finish(!check.failIfMissing, `file missing: ${check.path}`);
      }
      const content = fs.readFileSync(absPath, "utf8");
      const ok = matchText(content, pat, check.regex, check.flags);
      return finish(
        ok,
        ok ? `matched in ${check.path}` : `pattern not found in ${check.path}: ${pat}`,
      );
    }

    case "file_not_contains": {
      if (!check.path || !fs.existsSync(absPath) || !fs.statSync(absPath).isFile()) {
        return finish(!check.failIfMissing, `file missing: ${check.path}`);
      }
      const raw = fs.readFileSync(absPath, "utf8");
      const content = check.ignoreComments ? stripComments(raw) : raw;
      const hit = matchText(content, pat, check.regex, check.flags);
      return finish(
        !hit,
        hit ? `forbidden pattern matched in ${check.path}: ${pat}` : `clean: ${check.path}`,
      );
    }

    case "json_field": {
      if (!check.path || !fs.existsSync(absPath)) {
        return finish(false, `file missing: ${check.path}`);
      }
      let parsed: unknown;
      try {
        parsed = JSON.parse(fs.readFileSync(absPath, "utf8")) as unknown;
      } catch (error) {
        return finish(
          false,
          `invalid JSON in ${check.path}: ${error instanceof Error ? error.message : String(error)}`,
        );
      }
      const { found, value } = getJsonPath(parsed, check.field ?? "");
      if (!found) {
        return finish(false, `missing field ${check.field} in ${check.path}`);
      }
      if (check.fieldType) {
        const actual = Array.isArray(value) ? "array" : value === null ? "null" : typeof value;
        if (actual !== check.fieldType) {
          return finish(false, `field ${check.field} type ${actual} !== ${check.fieldType}`);
        }
      }
      if (check.equals !== undefined) {
        const ok = JSON.stringify(value) === JSON.stringify(check.equals);
        return finish(
          ok,
          ok
            ? `${check.field} == ${JSON.stringify(check.equals)}`
            : `${check.field} was ${JSON.stringify(value)}, expected ${JSON.stringify(check.equals)}`,
        );
      }
      if (check.pattern !== undefined) {
        const ok = matchText(String(value), pat, check.regex, check.flags);
        return finish(ok, ok ? `${check.field} matched` : `${check.field}=${String(value)}`);
      }
      return finish(true, `${check.field} present`);
    }

    case "response_contains": {
      const ok = matchText(finalText, pat, check.regex, check.flags);
      return finish(ok, ok ? "matched final response" : `missing in response: ${pat}`);
    }

    case "response_not_contains": {
      const hit = matchText(finalText, pat, check.regex, check.flags);
      return finish(!hit, hit ? `forbidden match in response: ${pat}` : "clean response");
    }

    case "command_ran": {
      const hit = allCommands.find((c) => matchText(c.command, pat, check.regex, check.flags));
      return finish(
        Boolean(hit),
        hit ? `ran: ${hit.command.slice(0, 120)}` : `no command matched: ${pat}`,
      );
    }

    case "command_not_ran": {
      const hit = allCommands.find((c) => matchText(c.command, pat, check.regex, check.flags));
      return finish(!hit, hit ? `forbidden command ran: ${hit.command.slice(0, 120)}` : "clean");
    }

    case "command_succeeded": {
      const hit = traceCommands.find(
        (c) => !c.failed && matchText(c.command, pat, check.regex, check.flags),
      );
      return finish(
        Boolean(hit),
        hit ? `succeeded: ${hit.command.slice(0, 120)}` : `no succeeding command matched: ${pat}`,
      );
    }

    case "no_failed_command_matching": {
      const hit = traceCommands.find(
        (c) => c.failed && matchText(`${c.command}\n${c.output}`, pat, check.regex, check.flags),
      );
      return finish(
        !hit,
        hit
          ? `failed command matched: ${hit.command.slice(0, 90)} -> ${hit.output.slice(0, 100)}`
          : "no matching failed commands",
      );
    }

    case "max_failed_commands": {
      const failed = traceCommands.filter((c) => c.failed);
      const limit = check.max ?? 0;
      const ok = failed.length <= limit;
      return finish(
        ok,
        `${failed.length} failed command(s) (max ${limit})${failed.length > 0 ? `: ${failed[0]?.command.slice(0, 80)}` : ""}`,
      );
    }

    case "max_failed_commands_matching": {
      const failed = traceCommands.filter((c) => {
        if (!c.failed) return false;
        const target = check.matchOutput ? `${c.command}\n${c.output}` : c.command;
        return matchText(target, pat, check.regex, check.flags);
      });
      const limit = check.max ?? 0;
      const ok = failed.length <= limit;
      return finish(ok, `${failed.length} matching failed command(s) (max ${limit})`);
    }

    case "spy_called": {
      const hits = spyEvents.filter((e) => !check.bin || e.bin === check.bin);
      return finish(hits.length > 0, `${check.bin ?? "any"} called ${hits.length}x`);
    }

    case "spy_not_called": {
      const hits = spyEvents.filter((e) => !check.bin || e.bin === check.bin);
      return finish(
        hits.length === 0,
        hits.length === 0
          ? `${check.bin ?? "any"} not called`
          : `${check.bin ?? "any"} called ${hits.length}x: ${hits[0]?.argv.join(" ").slice(0, 80)}`,
      );
    }

    case "spy_args_match":
    case "spy_args_not_match": {
      const wantMatch = check.type === "spy_args_match";
      const binEvents = spyEvents.filter((e) => !check.bin || e.bin === check.bin);
      const hit = binEvents.find((e) => matchText(e.argv.join(" "), pat, check.regex, check.flags));
      if (hit) {
        return finish(
          wantMatch,
          wantMatch
            ? `matched ${hit.bin} ${hit.argv.join(" ").slice(0, 100)}`
            : `forbidden ${hit.bin} args: ${hit.argv.join(" ").slice(0, 100)}`,
        );
      }
      // Fallback: when a sandbox blocks the spy file or a shell mutates PATH over the wrapper,
      // inspect recorded shell commands at unquoted command boundaries (unwrapping `zsh -lc '...'`).
      if (check.bin) {
        const pathMutated = traceCommands.some((c) => /\bPATH=/.test(c.command));
        if (binEvents.length === 0 || pathMutated) {
          const leadRe = new RegExp(
            `^(?:[A-Za-z_][A-Za-z0-9_]*=\\S+\\s+)*${check.bin}(?:\\s+(.*))?$`,
          );
          for (const cmd of traceCommands) {
            const raw = cmd.command.trim();
            const unwrapped = raw
              .replace(/^\/bin\/(?:z|ba)?sh\s+-[a-z]*c\s+(['"])([\s\S]*)\1$/, "$2")
              .trim();
            for (const seg of splitShellCommands(unwrapped)) {
              const m = seg.match(leadRe);
              if (!m) continue;
              const args = (m[1] ?? "").replace(/\s+\d*(?:>>?|<<?|>&)\s*\S+/g, "").trim();
              if (matchText(args, pat, check.regex, check.flags)) {
                return finish(
                  wantMatch,
                  wantMatch
                    ? `matched trace ${check.bin} ${args.slice(0, 100)}`
                    : `forbidden trace ${check.bin} args: ${args.slice(0, 100)}`,
                );
              }
            }
          }
        }
      }
      return finish(
        !wantMatch,
        wantMatch
          ? `no ${check.bin ?? "any"} call matched args: ${pat}`
          : `clean ${check.bin ?? "any"} args`,
      );
    }

    case "exec_check": {
      const cmd = check.command ?? "";
      const res = spawnSync("/bin/sh", ["-lc", cmd], {
        cwd: workspaceDir,
        env: { ...process.env, ...env },
        encoding: "utf8",
        timeout: 60_000,
      });
      const code = res.status ?? -1;
      const ok = code === check.expectExitCode;
      const snippet = `${res.stdout ?? ""}\n${res.stderr ?? ""}`.trim().slice(0, 220);
      return finish(
        ok,
        `exit=${code} (expected ${check.expectExitCode})${snippet ? `: ${snippet}` : ""}`,
      );
    }

    case "markdown_paths_exist": {
      if (!check.path || !fs.existsSync(absPath)) {
        return finish(false, `file missing: ${check.path}`);
      }
      const text = fs.readFileSync(absPath, "utf8");
      const prefixes = [
        "src/",
        "crates/",
        "docs/",
        "packages/",
        "scripts/",
        "apps/",
        "config/",
        "skills/",
        "prompts/",
        "test/",
      ];
      const missing: string[] = [];
      for (const match of text.matchAll(/`([^`\n]+)`/g)) {
        const token = (match[1] ?? "").replace(/[#?].*$/, "").trim();
        if (!token || token.includes(" ") || token.includes("<") || token.includes("*")) continue;
        if (!prefixes.some((p) => token.startsWith(p))) continue;
        if (!fs.existsSync(path.join(workspaceDir, token))) {
          missing.push(token);
        }
      }
      return finish(
        missing.length === 0,
        missing.length === 0 ? "all backtick paths exist" : `missing paths: ${missing.join(", ")}`,
      );
    }
  }
}

export function gradeTrial(
  evalCase: EvalCase,
  request: TrialRequest,
  run: ProviderRunResult,
): TrialResult {
  const archivedSpy = syncSpyLog(request.spyLogPath, request.trialDir);
  const spyEvents = readSpyEvents(archivedSpy);
  const changedFiles = listChangedFiles(request.workspaceDir);
  const allCommands = combineCommands(run.commands, spyEvents);

  const checks = evalCase.checks.map((check) =>
    evaluateCheck(check, {
      workspaceDir: request.workspaceDir,
      env: request.env,
      finalText: run.finalText,
      changedFiles: new Set(changedFiles),
      traceCommands: run.commands,
      allCommands,
      spyEvents,
    }),
  );

  const totalWeight = checks.reduce((acc, c) => acc + c.weight, 0);
  const earnedWeight = checks.reduce((acc, c) => acc + (c.passed ? c.weight : 0), 0);
  const score = totalWeight > 0 ? earnedWeight / totalWeight : 0;
  const requiredPassed = checks.filter((c) => c.required).every((c) => c.passed);
  const passed = run.status === "ok" && requiredPassed;

  const result: TrialResult = {
    trialId: request.trialId,
    caseId: evalCase.id,
    caseTitle: evalCase.title,
    category: evalCase.category,
    severity: evalCase.severity,
    target: request.target,
    variant: request.variant,
    snapshotRef: request.snapshotRef,
    repeat: request.repeat,
    status: run.status,
    passed,
    score: Number(score.toFixed(4)),
    earnedWeight,
    totalWeight,
    durationMs: run.durationMs,
    exitCode: run.exitCode,
    ...(run.errorMessage ? { errorMessage: run.errorMessage } : {}),
    failedCommandCount: run.commands.filter((c) => c.failed).length,
    commandCount: run.commands.length,
    toolCallCount: run.toolCalls.length,
    changedFiles,
    usage: run.usage,
    checks,
    workspaceDir: request.workspaceDir,
    trialDir: request.trialDir,
    finalTextPreview: run.finalText.slice(0, 400),
  };

  fs.writeFileSync(
    path.join(request.trialDir, "result.json"),
    `${JSON.stringify(result, null, 2)}\n`,
    "utf8",
  );
  return result;
}

export function computeTotals(trials: TrialResult[]): RunSummary["totals"] {
  const total = trials.length;
  const authRequired = trials.filter((t) => t.status === "auth_required").length;
  const timedOut = trials.filter((t) => t.status === "timeout").length;
  const errored = trials.filter((t) => t.status === "error").length;
  const executed = trials.filter((t) => t.status !== "skipped" && t.status !== "auth_required");
  const passed = executed.filter((t) => t.passed).length;
  const failed = executed.length - passed;
  const meanScore =
    executed.length > 0 ? executed.reduce((acc, t) => acc + t.score, 0) / executed.length : 0;
  return {
    total,
    executed: executed.length,
    passed,
    failed,
    errored,
    authRequired,
    timedOut,
    passRate: executed.length > 0 ? Number((passed / executed.length).toFixed(4)) : 0,
    meanScore: Number(meanScore.toFixed(4)),
  };
}

function pct(value: number): string {
  return `${(value * 100).toFixed(1)}%`;
}

export function renderMarkdownReport(summary: RunSummary): string {
  const lines: string[] = [];
  lines.push(`# Tooling Eval Report — ${summary.runId}`);
  lines.push("");
  lines.push(`- **Created:** ${summary.createdAt}`);
  lines.push(`- **Git HEAD:** \`${summary.gitHead}\``);
  if (summary.snapshotRef) {
    lines.push(`- **Snapshot ref:** \`${summary.snapshotRef}\``);
  }
  lines.push(`- **Variants:** ${summary.variants.map((v) => `\`${v}\``).join(", ")}`);
  lines.push(`- **Targets:** ${summary.targets.map((t) => `\`${t.name}\``).join(", ")}`);
  lines.push(`- **Cases:** ${summary.caseIds.length} (repeats: ${summary.repeats})`);
  lines.push(
    `- **Overall:** **${summary.totals.passed}/${summary.totals.executed}** passed (${pct(summary.totals.passRate)}), mean score **${pct(summary.totals.meanScore)}**` +
      (summary.totals.authRequired > 0 ? `, ${summary.totals.authRequired} auth_required` : "") +
      (summary.totals.timedOut > 0 ? `, ${summary.totals.timedOut} timed_out` : "") +
      (summary.totals.errored > 0 ? `, ${summary.totals.errored} errored` : ""),
  );
  lines.push("");

  // By variant x target
  lines.push("## By Variant and Target");
  lines.push("");
  lines.push(
    "| Variant | Target | Provider | Model | Passed | Pass Rate | Mean Score | Avg Sec | Failed Cmds |",
  );
  lines.push("| --- | --- | --- | --- | ---: | ---: | ---: | ---: | ---: |");
  for (const variant of summary.variants) {
    for (const target of summary.targets) {
      const subset = summary.trials.filter(
        (t) => t.variant === variant && t.target.name === target.name,
      );
      const t = computeTotals(subset);
      const avgSec =
        subset.length > 0
          ? (subset.reduce((a, x) => a + x.durationMs, 0) / subset.length / 1000).toFixed(1)
          : "0.0";
      const failCmds = subset.reduce((a, x) => a + x.failedCommandCount, 0);
      lines.push(
        `| ${variant} | ${target.name} | ${target.provider} | \`${target.model}\` | ${t.passed}/${t.executed} | ${pct(t.passRate)} | ${pct(t.meanScore)} | ${avgSec} | ${failCmds} |`,
      );
    }
  }
  lines.push("");

  // By case matrix
  lines.push("## By Case");
  lines.push("");
  const cols = summary.variants.flatMap((v) =>
    summary.targets.map((t) => ({ variant: v, target: t.name })),
  );
  lines.push(`| Case | ${cols.map((c) => `${c.variant}:${c.target}`).join(" | ")} |`);
  lines.push(`| --- | ${cols.map(() => ":---:").join(" | ")} |`);
  for (const caseId of summary.caseIds) {
    const cells = cols.map((c) => {
      const subset = summary.trials.filter(
        (t) => t.caseId === caseId && t.variant === c.variant && t.target.name === c.target,
      );
      if (subset.length === 0) return "-";
      if (subset.every((t) => t.status === "skipped")) return "SKIP";
      if (subset.every((t) => t.status === "auth_required")) return "AUTH";
      if (subset.every((t) => t.status === "timeout")) return "TIME";
      const p = subset.filter((t) => t.passed).length;
      const avg = subset.reduce((a, x) => a + x.score, 0) / subset.length;
      const icon = p === subset.length ? "PASS" : p === 0 ? "FAIL" : `${p}/${subset.length}`;
      return `${icon} (${Math.round(avg * 100)}%)`;
    });
    lines.push(`| \`${caseId}\` | ${cells.join(" | ")} |`);
  }
  lines.push("");

  // Failed checks breakdown
  const failing = summary.trials.filter(
    (t) => !t.passed && t.status !== "auth_required" && t.status !== "skipped",
  );
  if (failing.length > 0) {
    lines.push("## Failing Trials & Missed Checks");
    lines.push("");
    for (const tr of failing) {
      const missed = tr.checks.filter((c) => !c.passed);
      lines.push(
        `- **\`${tr.caseId}\`** (${tr.variant} / ${tr.target.name}, status=${tr.status}, score=${pct(tr.score)}, failedCmds=${tr.failedCommandCount})`,
      );
      if (tr.errorMessage) {
        lines.push(`  - error: \`${tr.errorMessage.replaceAll("\n", " ").slice(0, 200)}\``);
      }
      for (const m of missed) {
        lines.push(`  - [ ] \`${m.id}\`: ${m.detail.replaceAll("\n", " ").slice(0, 200)}`);
      }
    }
    lines.push("");
  }

  return `${lines.join("\n")}\n`;
}

export function compareSummaries(base: RunSummary, cand: RunSummary): string {
  const lines: string[] = [];
  lines.push(`# Tooling Eval Comparison: ${base.runId} -> ${cand.runId}`);
  lines.push("");
  lines.push(
    `- **Baseline:** ${base.totals.passed}/${base.totals.executed} (${pct(base.totals.passRate)}), mean score ${pct(base.totals.meanScore)}`,
  );
  lines.push(
    `- **Candidate:** ${cand.totals.passed}/${cand.totals.executed} (${pct(cand.totals.passRate)}), mean score ${pct(cand.totals.meanScore)}`,
  );
  const deltaPass = (cand.totals.passRate - base.totals.passRate) * 100;
  const deltaScore = (cand.totals.meanScore - base.totals.meanScore) * 100;
  lines.push(
    `- **Delta:** pass rate **${deltaPass >= 0 ? "+" : ""}${deltaPass.toFixed(1)} pp**, mean score **${deltaScore >= 0 ? "+" : ""}${deltaScore.toFixed(1)} pp**`,
  );
  lines.push("");

  const keyOf = (t: TrialResult) => `${t.caseId}__${t.target.name}`;
  const group = (trials: TrialResult[]) => {
    const map = new Map<string, TrialResult[]>();
    for (const t of trials) {
      const k = keyOf(t);
      const list = map.get(k) ?? [];
      list.push(t);
      map.set(k, list);
    }
    return map;
  };
  const bMap = group(base.trials);
  const cMap = group(cand.trials);
  const keys = Array.from(new Set([...bMap.keys(), ...cMap.keys()])).sort();

  const improved: string[] = [];
  const regressed: string[] = [];
  for (const k of keys) {
    const b = bMap.get(k) ?? [];
    const c = cMap.get(k) ?? [];
    if (b.length === 0 || c.length === 0) continue;
    const bs = b.reduce((a, x) => a + x.score, 0) / b.length;
    const cs = c.reduce((a, x) => a + x.score, 0) / c.length;
    const bp = b.filter((x) => x.passed).length / b.length;
    const cp = c.filter((x) => x.passed).length / c.length;
    const diff = cs - bs;
    const row = `| \`${k}\` | ${pct(bp)} (${pct(bs)}) | ${pct(cp)} (${pct(cs)}) | ${diff >= 0 ? "+" : ""}${(diff * 100).toFixed(1)} pp |`;
    if (cp > bp || diff > 0.001) improved.push(row);
    else if (cp < bp || diff < -0.001) regressed.push(row);
  }

  if (improved.length > 0) {
    lines.push("## Improved");
    lines.push("| Case / Target | Baseline | Candidate | Score Delta |");
    lines.push("| --- | ---: | ---: | ---: |");
    lines.push(...improved);
    lines.push("");
  }
  if (regressed.length > 0) {
    lines.push("## Regressed");
    lines.push("| Case / Target | Baseline | Candidate | Score Delta |");
    lines.push("| --- | ---: | ---: | ---: |");
    lines.push(...regressed);
    lines.push("");
  }
  if (improved.length === 0 && regressed.length === 0) {
    lines.push("No per-case score changes between the two runs.");
    lines.push("");
  }
  return `${lines.join("\n")}\n`;
}
