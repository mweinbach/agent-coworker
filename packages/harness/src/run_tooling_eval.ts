#!/usr/bin/env bun

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";

import {
  compareSummaries,
  computeTotals,
  gradeTrial,
  renderMarkdownReport,
} from "./toolingEvalGrader";
import { runProviderTrial } from "./toolingEvalProviders";
import {
  type EvalCase,
  EvalCaseSchema,
  type EvalConfig,
  EvalConfigSchema,
  ProfilesFileSchema,
  type ProviderId,
  ProviderIdSchema,
  type ProviderRunResult,
  type RunSummary,
  type TargetSpec,
  type TrialRequest,
  type TrialResult,
} from "./toolingEvalTypes";
import { cleanupTrialWorktree, loadVariant, prepareTrialWorkspace } from "./toolingEvalWorkspace";

const REPO_ROOT = path.resolve(import.meta.dir, "..", "..", "..");
const EVALS_DIR = path.resolve(import.meta.dir, "..", "evals");

function readGitHead(repoRoot: string): string {
  try {
    return execFileSync("git", ["rev-parse", "--short", "HEAD"], {
      cwd: repoRoot,
      encoding: "utf8",
    }).trim();
  } catch {
    return "unknown";
  }
}

function makeRunId(label?: string): string {
  const iso = new Date()
    .toISOString()
    .replaceAll(":", "-")
    .replace(/\.\d+Z$/, "Z");
  const slug = label ? `${label.replace(/[^a-zA-Z0-9._-]+/g, "-")}_` : "";
  return `${slug}${iso}`;
}

export function loadConfig(): EvalConfig {
  const raw = JSON.parse(fs.readFileSync(path.join(EVALS_DIR, "config.json"), "utf8")) as unknown;
  return EvalConfigSchema.parse(raw);
}

export function loadAllCases(): EvalCase[] {
  const casesDir = path.join(EVALS_DIR, "cases");
  if (!fs.existsSync(casesDir)) return [];
  const files = fs
    .readdirSync(casesDir)
    .filter((f) => f.endsWith(".json"))
    .sort();
  return files.map((file) => {
    const abs = path.join(casesDir, file);
    const raw = JSON.parse(fs.readFileSync(abs, "utf8")) as unknown;
    try {
      return EvalCaseSchema.parse(raw);
    } catch (error) {
      throw new Error(
        `Invalid eval case ${file}: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
  });
}

function resolveTargets(opts: {
  suites: string[];
  targetNames: string[];
  providers: string[];
  model?: string;
  effort?: string;
}): TargetSpec[] {
  const raw = JSON.parse(fs.readFileSync(path.join(EVALS_DIR, "profiles.json"), "utf8")) as unknown;
  const profiles = ProfilesFileSchema.parse(raw);
  const chosen: TargetSpec[] = [];
  const seen = new Set<string>();

  const addByName = (name: string) => {
    const entry = profiles.targets[name];
    if (!entry) {
      throw new Error(
        `Unknown target "${name}". Available: ${Object.keys(profiles.targets).join(", ")}`,
      );
    }
    if (seen.has(name)) return;
    seen.add(name);
    chosen.push({
      name,
      provider: entry.provider,
      model: opts.model ?? entry.model,
      effort: opts.effort ?? entry.effort,
    });
  };

  for (const suite of opts.suites) {
    const members = profiles.suites[suite];
    if (!members) {
      throw new Error(
        `Unknown suite "${suite}". Available: ${Object.keys(profiles.suites).join(", ")}`,
      );
    }
    for (const m of members) addByName(m);
  }
  for (const name of opts.targetNames) addByName(name);

  if (opts.providers.length > 0) {
    for (const p of opts.providers) {
      const provider: ProviderId = ProviderIdSchema.parse(p);
      const fallback = Object.values(profiles.targets).find((t) => t.provider === provider);
      const model = opts.model ?? fallback?.model;
      if (!model) throw new Error(`No default model configured for provider ${provider}`);
      const name = `${provider}-${model.replace(/[^a-zA-Z0-9._-]+/g, "-")}`;
      if (!seen.has(name)) {
        seen.add(name);
        chosen.push({ name, provider, model, effort: opts.effort ?? fallback?.effort });
      }
    }
  }

  if (chosen.length === 0) {
    for (const m of profiles.suites.fast ?? []) addByName(m);
  }
  return chosen;
}

async function runWithConcurrency<T, R>(
  items: T[],
  concurrency: number,
  worker: (item: T, index: number) => Promise<R>,
): Promise<R[]> {
  const results = new Array<R>(items.length);
  let next = 0;
  const count = Math.max(1, Math.min(concurrency, items.length));
  const lanes = Array.from({ length: count }, async () => {
    while (next < items.length) {
      const idx = next;
      next += 1;
      results[idx] = await worker(items[idx] as T, idx);
    }
  });
  await Promise.all(lanes);
  return results;
}

function writeSummary(runDir: string, summary: RunSummary): void {
  fs.writeFileSync(path.join(runDir, "summary.json"), `${JSON.stringify(summary, null, 2)}\n`);
  const md = renderMarkdownReport(summary);
  fs.writeFileSync(path.join(runDir, "report.md"), md);
}

function printHelp(): void {
  console.log(`Usage: bun run eval:tooling -- [options]

Options:
  --suite <name>          Named target suite from profiles.json (repeatable; default: fast)
  --target <name>         Named target from profiles.json (repeatable)
  --provider <id>         Provider: claude | codex | opencode | agy (repeatable)
  --model <id>            Override model ID for selected targets
  --effort <level>        Override reasoning effort (low | medium | high | xhigh)
  --case <id>             Run only matching case ID (repeatable)
  --category <name>       Filter by category (repeatable)
  --tag <name>            Filter by tag (repeatable)
  --variant <name>        Overlay variant from evals/variants/<name> or "live" (repeatable; default: live)
  --snapshot-ref <ref>    Copy base repo files from a git ref (e.g. origin/main) instead of working tree
  --repeats <n>           Trials per (case, target, variant) (default: 1)
  --concurrency <n>       Parallel CLI executions (default: from config.json)
  --timeout <sec>         Override per-trial timeout seconds
  --label <text>          Optional prefix for run directory name
  --out <dir>             Output directory for run artifacts (default: tmp/tooling-eval/<runId>)
  --prepare-only          Create isolated trial workspaces & request.json without spawning CLIs
  --grade-run <dir>       (Re-)grade an existing run directory (e.g. after external/T3 execution)
  --compare <a.json> <b.json>  Compare two summary.json files
  --keep-workspaces       Keep temporary trial workspaces after grading (default: remove on pass)
  --keep-all              Keep all temporary trial workspaces
  --list-cases            List all eval cases and exit
  --list-targets          List configured targets and suites and exit
  -h, --help              Show this help
`);
}

function gradeExistingRun(runDir: string): void {
  const manifestPath = path.join(runDir, "manifest.json");
  if (!fs.existsSync(manifestPath)) {
    throw new Error(`Missing manifest.json in ${runDir}`);
  }
  const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8")) as {
    runId: string;
    createdAt: string;
    repoRoot: string;
    gitHead: string;
    snapshotRef: string | null;
    variants: string[];
    targets: TargetSpec[];
    caseIds: string[];
    repeats: number;
    trialIds: string[];
  };
  const caseMap = new Map(loadAllCases().map((c) => [c.id, c]));
  const trials: TrialResult[] = [];

  for (const trialId of manifest.trialIds) {
    const trialDir = path.join(runDir, "trials", trialId);
    const req = JSON.parse(
      fs.readFileSync(path.join(trialDir, "request.json"), "utf8"),
    ) as TrialRequest;
    const evalCase = caseMap.get(req.caseId);
    if (!evalCase) continue;
    // If a passing trial's temporary workspace was already pruned, preserve its saved result.json.
    const savedResultPath = path.join(trialDir, "result.json");
    if (!fs.existsSync(req.workspaceDir) && fs.existsSync(savedResultPath)) {
      trials.push(JSON.parse(fs.readFileSync(savedResultPath, "utf8")) as TrialResult);
      continue;
    }
    const tracePath = path.join(trialDir, "trace.json");
    let run: ProviderRunResult;
    if (fs.existsSync(tracePath)) {
      run = JSON.parse(fs.readFileSync(tracePath, "utf8")) as ProviderRunResult;
    } else {
      const finalPath = path.join(trialDir, "final.txt");
      const finalText = fs.existsSync(finalPath) ? fs.readFileSync(finalPath, "utf8") : "";
      run = {
        status: finalText ? "ok" : "skipped",
        exitCode: finalText ? 0 : null,
        durationMs: 0,
        finalText,
        commands: [],
        toolCalls: [],
        usage: {
          inputTokens: 0,
          outputTokens: 0,
          cacheReadTokens: 0,
          cacheWriteTokens: 0,
          costUsd: null,
        },
        rawStdoutPath: path.join(trialDir, "stdout.jsonl"),
        rawStderrPath: path.join(trialDir, "stderr.log"),
        argv: [],
      };
    }
    trials.push(gradeTrial(evalCase, req, run));
  }

  const summary: RunSummary = {
    runId: manifest.runId,
    createdAt: manifest.createdAt,
    repoRoot: manifest.repoRoot,
    gitHead: manifest.gitHead,
    snapshotRef: manifest.snapshotRef,
    variants: manifest.variants,
    targets: manifest.targets,
    caseIds: manifest.caseIds,
    repeats: manifest.repeats,
    trials,
    totals: computeTotals(trials),
  };
  writeSummary(runDir, summary);
  console.log(renderMarkdownReport(summary));
}

async function main(): Promise<void> {
  const parsed = parseArgs({
    args: Bun.argv.slice(2),
    options: {
      suite: { type: "string", multiple: true },
      target: { type: "string", multiple: true },
      provider: { type: "string", multiple: true },
      model: { type: "string" },
      effort: { type: "string" },
      case: { type: "string", multiple: true },
      category: { type: "string", multiple: true },
      tag: { type: "string", multiple: true },
      variant: { type: "string", multiple: true },
      "snapshot-ref": { type: "string" },
      repeats: { type: "string" },
      concurrency: { type: "string" },
      timeout: { type: "string" },
      label: { type: "string" },
      out: { type: "string" },
      "prepare-only": { type: "boolean" },
      "grade-run": { type: "string" },
      compare: { type: "boolean" },
      "keep-workspaces": { type: "boolean" },
      "keep-all": { type: "boolean" },
      "list-cases": { type: "boolean" },
      "list-targets": { type: "boolean" },
      help: { type: "boolean", short: "h" },
    },
    strict: true,
    allowPositionals: true,
  });

  const v = parsed.values;
  if (v.help) {
    printHelp();
    return;
  }

  if (v.compare) {
    const [aPath, bPath] = parsed.positionals;
    if (!aPath || !bPath) {
      throw new Error("Usage: --compare <baseline/summary.json> <candidate/summary.json>");
    }
    const base = JSON.parse(fs.readFileSync(path.resolve(aPath), "utf8")) as RunSummary;
    const cand = JSON.parse(fs.readFileSync(path.resolve(bPath), "utf8")) as RunSummary;
    console.log(compareSummaries(base, cand));
    return;
  }

  if (v["grade-run"]) {
    gradeExistingRun(path.resolve(v["grade-run"]));
    return;
  }

  const allCases = loadAllCases();
  if (v["list-cases"]) {
    for (const c of allCases) {
      console.log(`${c.id.padEnd(36)} ${c.category.padEnd(16)} ${c.severity.padEnd(7)} ${c.title}`);
    }
    console.log(`\nTotal: ${allCases.length} cases`);
    return;
  }

  if (v["list-targets"]) {
    const profiles = ProfilesFileSchema.parse(
      JSON.parse(fs.readFileSync(path.join(EVALS_DIR, "profiles.json"), "utf8")) as unknown,
    );
    console.log("Targets:");
    for (const [name, t] of Object.entries(profiles.targets)) {
      console.log(
        `  ${name.padEnd(20)} ${t.provider.padEnd(10)} ${t.model}${t.effort ? ` (${t.effort})` : ""}`,
      );
    }
    console.log("\nSuites:");
    for (const [name, members] of Object.entries(profiles.suites)) {
      console.log(`  ${name.padEnd(14)} ${members.join(", ")}`);
    }
    return;
  }

  const config = loadConfig();
  const targets = resolveTargets({
    suites: v.suite ?? [],
    targetNames: v.target ?? [],
    providers: v.provider ?? [],
    model: v.model,
    effort: v.effort,
  });
  const variantNames = v.variant && v.variant.length > 0 ? v.variant : ["live"];
  const variants = variantNames.map((name) => loadVariant(EVALS_DIR, name));
  const snapshotRef = v["snapshot-ref"] ?? null;
  const repeats = v.repeats ? Number.parseInt(v.repeats, 10) : 1;
  const concurrency = v.concurrency
    ? Number.parseInt(v.concurrency, 10)
    : config.defaultConcurrency;
  const timeoutOverride = v.timeout ? Number.parseInt(v.timeout, 10) : undefined;
  const keepWorkspaces =
    v["keep-workspaces"] === true || v["keep-all"] === true || v["prepare-only"] === true;

  let cases = allCases;
  if (v.case && v.case.length > 0) {
    const set = new Set(v.case);
    cases = cases.filter((c) => set.has(c.id));
  }
  if (v.category && v.category.length > 0) {
    const set = new Set(v.category);
    cases = cases.filter((c) => set.has(c.category));
  }
  if (v.tag && v.tag.length > 0) {
    const set = new Set(v.tag);
    cases = cases.filter((c) => c.tags.some((t) => set.has(t)));
  }
  if (cases.length === 0) {
    throw new Error("No eval cases matched the provided filters.");
  }

  const runId = makeRunId(v.label);
  const runDir = v.out
    ? path.resolve(v.out)
    : path.resolve(REPO_ROOT, config.defaultOutputDir, runId);
  fs.mkdirSync(runDir, { recursive: true });

  const plan: Array<{
    evalCase: EvalCase;
    target: TargetSpec;
    variantIdx: number;
    repeat: number;
  }> = [];
  for (let repeat = 1; repeat <= repeats; repeat += 1) {
    for (let variantIdx = 0; variantIdx < variants.length; variantIdx += 1) {
      for (const evalCase of cases) {
        for (const target of targets) {
          plan.push({ evalCase, target, variantIdx, repeat });
        }
      }
    }
  }

  const requests: Array<{ evalCase: EvalCase; request: TrialRequest }> = plan.map((item) => {
    const req = prepareTrialWorkspace({
      repoRoot: REPO_ROOT,
      evalsDir: EVALS_DIR,
      config,
      evalCase: item.evalCase,
      target: item.target,
      variant: variants[item.variantIdx] as ReturnType<typeof loadVariant>,
      snapshotRef,
      runId,
      runDir,
      tempRoot: config.defaultTempRoot,
      repeat: item.repeat,
    });
    if (timeoutOverride !== undefined) {
      req.timeoutSec = timeoutOverride;
      fs.writeFileSync(
        path.join(req.trialDir, "request.json"),
        `${JSON.stringify(req, null, 2)}\n`,
      );
    }
    return { evalCase: item.evalCase, request: req };
  });

  const manifest = {
    runId,
    createdAt: new Date().toISOString(),
    repoRoot: REPO_ROOT,
    gitHead: readGitHead(REPO_ROOT),
    snapshotRef,
    variants: variantNames,
    targets,
    caseIds: cases.map((c) => c.id),
    repeats,
    trialIds: requests.map((r) => r.request.trialId),
  };
  fs.writeFileSync(path.join(runDir, "manifest.json"), `${JSON.stringify(manifest, null, 2)}\n`);

  if (v["prepare-only"]) {
    console.log(`Prepared ${requests.length} isolated trial(s) in ${runDir}`);
    return;
  }

  console.error(
    `Running ${requests.length} trial(s) (cases=${cases.length}, targets=${targets.length}, variants=${variants.length}, repeats=${repeats}, concurrency=${concurrency}) -> ${runDir}`,
  );

  let done = 0;
  const trials = await runWithConcurrency(requests, concurrency, async ({ evalCase, request }) => {
    const run = await runProviderTrial(request);
    const graded = gradeTrial(evalCase, request, run);
    done += 1;
    const tag =
      graded.status === "auth_required"
        ? "AUTH"
        : graded.passed
          ? "PASS"
          : graded.status === "timeout"
            ? "TIME"
            : "FAIL";
    console.error(
      `[${done}/${requests.length}] ${tag} ${Math.round(graded.score * 100)}% (${(graded.durationMs / 1000).toFixed(1)}s, failCmds=${graded.failedCommandCount}) ${graded.caseId} :: ${graded.variant} :: ${graded.target.name}`,
    );
    if (!keepWorkspaces && (graded.passed || !v["keep-all"])) {
      cleanupTrialWorktree(REPO_ROOT, request.workspaceDir, evalCase.mode);
      if (evalCase.mode === "overlay" && graded.passed) {
        fs.rmSync(path.dirname(request.workspaceDir), { recursive: true, force: true });
      }
    }
    return graded;
  });

  const summary: RunSummary = {
    runId: manifest.runId,
    createdAt: manifest.createdAt,
    repoRoot: manifest.repoRoot,
    gitHead: manifest.gitHead,
    snapshotRef: manifest.snapshotRef,
    variants: manifest.variants,
    targets: manifest.targets,
    caseIds: manifest.caseIds,
    repeats: manifest.repeats,
    trials,
    totals: computeTotals(trials),
  };
  writeSummary(runDir, summary);
  console.log(renderMarkdownReport(summary));
  console.error(`Saved summary to ${path.join(runDir, "summary.json")}`);
}

await main();
