# Agent Tooling Eval Suite

Reproducible, deterministic eval harness built from real recurring agent failure cases mined across the fleet (`mac1`, `mac2`, `mac3`, `VP-6020-S4-G5`) and `agent-coworker` CI/PR history.

It runs **directly** against your locally authenticated subscription CLIs — **Claude Code** (`claude`), **Codex** (`codex`), **OpenCode** (`opencode`), and **Antigravity** (`agy`) — inside isolated git-initialized trial workspaces with controlled `PATH` binaries (`hideBinaries`, `spyBinaries`, `fakeBinaries`), isolated `CARGO_HOME`, and editable tooling overlays.

## Layout

- `packages/harness/evals/config.json` — default tooling files copied into every overlay trial (`AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `blood/AGENTS.md`, `blood/CLAUDE.md`, `.agents/skills/`, `opencode.jsonc`, etc.).
- `packages/harness/evals/profiles.json` — named CLI targets and suites (`fast`, `balanced`, `all-cli`, `frontier`).
- `packages/harness/evals/cases/*.json` — 35 declarative JSON cases (`19` tagged `blood`, including `6` real-compiler `blood test` cases; `11` tagged `blood-core` covering deep Blood port traps). Each stores prompt, source citation, fixture files, binary hides/mocks, and deterministic checks.
- `packages/harness/evals/variants/<name>/` — optional A/B overlays:
  - `manifest.json` (`appendSystemPromptFile`, `systemPromptFile`, `removePaths`, `env`)
  - `files/` (copied on top of the trial workspace, e.g. `files/AGENTS.md`, `files/CLAUDE.md`, `files/.agents/skills/...`)
  - `bin/` (optional helper scripts prepended to `PATH`)
- `packages/harness/evals/fleet-findings.md` — mined fleet failure inventory and frequencies.
- `packages/harness/src/run_tooling_eval.ts` — CLI runner (with `toolingEvalTypes.ts`, `toolingEvalWorkspace.ts`, `toolingEvalProviders.ts`, `toolingEvalGrader.ts`).

## Quick Start

```bash
# List cases and configured CLI targets
bun run eval:tooling -- --list-cases
bun run eval:tooling -- --list-targets

# Run the Blood-focused suite (19 cases, 6 running the real `blood` compiler)
bun run eval:tooling -- --suite balanced --tag blood --concurrency 10 --keep-all --snapshot-ref origin/main --label blood-before
bun run eval:tooling -- --suite balanced --tag blood --concurrency 10 --keep-all --label blood-after
bun run eval:tooling:compare -- tmp/tooling-eval/blood-before_*/summary.json tmp/tooling-eval/blood-after_*/summary.json

# Run a single case across Claude Code, Codex, and OpenCode
bun run eval:tooling -- --suite fast --case blood-derive-clone-copy-eq-real

# Run the full core suite in parallel (concurrency 8)
bun run eval:tooling -- --suite fast --tag core --concurrency 8 --label baseline

# Compare origin/main (before tooling edits) vs live working tree (after edits)
bun run eval:tooling -- --suite balanced --snapshot-ref origin/main --label before
bun run eval:tooling -- --suite balanced --label after
bun run eval:tooling:compare -- tmp/tooling-eval/before_*/summary.json tmp/tooling-eval/after_*/summary.json

# A/B test a candidate overlay without editing the repo yet
bun run eval:tooling -- --suite fast --variant live --variant example --case blood-test-no-oom-or-lib

# Two-phase mode for external runners (e.g. T3 Code Antigravity delegates when `agy login` is not active)
bun run eval:tooling -- --target agy-cobalt --prepare-only --out tmp/tooling-eval/agy-batch
# ...execute each trial using request.json (workspaceDir, env, prompt) writing final.txt & trace.json...
bun run eval:tooling -- --grade-run tmp/tooling-eval/agy-batch
```

## Notes on Isolation & CLI Authentication

- **Isolation:** Each trial runs inside an opaque `/tmp/cowork-tooling-eval/t-<hex>/ws` directory. The runner scrubs parent-checkout env vars (`PWD`, `OLDPWD`, `INIT_CWD`, `npm_*`, `T3_*`, and values pointing at `/agent-coworker/` or `/t3/worktrees/`), injects an in-workspace boundary guard (without replacing Codex's default system prompt), sets a trial-local `ZDOTDIR` on POSIX so macOS `path_helper` / `~/.zprofile` cannot shadow `fakeBinaries`/`hideBinaries` inside login `zsh`, and writes spy/mock logs under git-excluded `.eval-meta/`. Pass `--keep-all` if you plan to re-grade a run later with `--grade-run`.
- **Concurrency:** Cap `--concurrency` around `8–10` when targeting OpenCode Go models (`opencode-go/*`) to avoid the upstream workspace concurrency limit (429).
- **Claude Code (`claude`)**, **Codex (`codex`)**, and **OpenCode (`opencode`)** use your existing local CLI sign-ins (with `opencode-go/*` models configured at `$0` marginal cost on OpenCode Go).
- **Antigravity (`agy`)** requires `agy login` for standalone CLI runs; if not logged in, the runner marks those trials `auth_required` instead of crashing or retrying. You can also use `--prepare-only` + `--grade-run` to execute Antigravity trials via T3 Code orchestration.
