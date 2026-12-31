# Fleet Failure Mining Findings (2026-12-29)

This catalog summarizes real recurring agent failures mined read-only across the fleet and `agent-coworker` CI/PR history on **2026-12-29**. Every eval case under `packages/harness/evals/cases/` cites one or more entries below.

## Fleet Coverage & Caveats

| Machine | OS | Access Status | Stores Inspected | Key Scope |
| --- | --- | --- | --- | --- |
| **`mac3`** (local) | macOS | Full (read-only) | T3 `statev2.sqlite` (7.0 GB), `~/.claude/projects` (749 MB, 11 JSONLs), `~/.codex/sessions` (1.4 GB, 137 JSONLs) + `state_5.sqlite`, `opencode.db` (36 MB), Antigravity `conversation_summaries.db` (IDE + ACP) | 4,548 threads, 42,210 messages, 666,826 turn items (19,038 failed `command_execution`, 975 failed `dynamic_tool`, 844 failed `file_change`), 8,223 runs |
| **`mac2`** | macOS | Full (delegated read-only) | T3 `statev2.sqlite` (300 MB), `opencode.db` (446 MB), `~/.codex/sessions` (10.3 GB) + `thread_history_1.sqlite` (351 MB), `~/.claude/projects` (4.4 MB), Antigravity ACP summaries | 302 threads (incl. 61 Blood-port threads), 23,846 turn items (1,154 failed `command_execution`, 28 failed `dynamic_tool`, 26 failed `file_change`), 125 OpenCode sessions |
| **`VP-6020-S4-G5`** | Windows 11 | Full (delegated read-only) | T3 `statev2.sqlite` + legacy `state.sqlite`, Codex `state_5.sqlite` + `thread_history_1.sqlite` (2.31 GB), `opencode.db` (121 MB), `~/.claude/projects`, `~/.gemini`, `~/.cowork/sessions.db` (3.38 GB) | 1,895 Codex threads (**59 `agent-coworker` threads**, 128 failed `commandExecution`, 82 failed `mcpToolCall`), 30 OpenCode sessions (incl. PR #406 Rune upgrade & Blood), 80 Cowork sessions (4 errored) |
| **`mac1`** | macOS | Partial (T3 API only) | T3 `t3_project_list`, `t3_thread_list`, `t3_thread_read` on `agent-coworker` threads (`c5791cba`, `9033f6ee`, `977d4213`) | 598 threads total (29 `agent-coworker`, 9 failed/interrupted). Local SQLite/CLI delegation on `mac1` was refused by the remote Codex instance without direct user authorization and was not bypassed. |
| **`MSI-RTX-BOX`** | — | **Unreachable** | None | Offline during scan. |
| **`Max's Mac Studio`** | macOS | **Expired link** | None | T3 environment link expired `2026-12-15` (several delegated `agent-coworker` / Blood threads on `mac1`, `mac2`, and `VP-6020-S4-G5` originated here). |
| **GitHub CI & Git** | Linux/macOS/Win | Full (`gh`, `git log`) | Recent 50 CI runs, last 30 PRs (`#391`–`#421`), recent 100 commits | Confirmed live `Blood tests (3/5)` and `Windows smoke` failures, plus PR `#406`–`#421` tooling patterns. |

## Top Recurring Failure Clusters

### 1. Blood Port Language & Workflow (`mac3`: 336 failed cmds; `mac2`: 434 failed cmds across 61 Blood threads + `bloodshot`; GitHub CI)
- **`load.unbound_name` (`$` interpolation & missing symbols):** **249** diagnostics on `mac3` + **238** on `mac2` (`$ident` interpolates unless escaped as `$$`; `assert_eq` is unbound — use `assert a == b`, since `std.test.assert_eq` takes 3 args; `std.NotFound` not `std.os.NotFound`).
- **`check.dot_call` / `check.unsupported_type` (leading-dot inference & missing methods):** **145** on `mac3` + **135** on `mac2` (`.Some` / `.None` / `.Variant` without an expected type must be fully qualified as `Option.Some` / `Enum.Variant`).
- **`check.type_mismatch` (`view T` vs `T` & `??` precedence):** **87** on `mac3` + **92** on `mac2` (also `==` binds tighter than `??`: write `(a ?? b) == c`, and unannotated `let xs = [...]` needs `: Vec<T>` when passed to `mut Vec<T>`).
- **`check.convention_mismatch` / `invalid_inout_argument` / `mut_place_empty`:** **49** on `mac3` + **67** on `mac2` (call-site `mut`/`move` required; pass a place, never a bare `[]`; never return a `mut` param by value).
- **`check.service_wiring` (missing `caps` in `package.blood`):** **66** on `mac3` (`.Env`, `.Scheduler`) + **42** on `mac2` (`GuestMemSys`).
- **Ownership / borrow errors (`view_escapes`, `moved_read_param`, `use_after_move`, `live_view`, `LenderKilled`, `linear_not_consumed`):** **100** on `mac3` (incl. 10 `linear_not_consumed` — destructure `let T { f } = move x`) + **135** on `mac2` (`.clone()` before mutating/returning; elements of `for` are borrowed).
- **`check.unsupported_pattern` & `check.unhandled_failure`:** **55** on `mac3` + **110** on `mac2` (`catch` is postfix `expr catch { ... }`; never bare `PeError =>` or `catch { _ => () }`; always handle `fails` via `try`/`catch`/`??`/`?`, including in `test` blocks).
- **`load.derive_attr` / `contract.invalid_copy` / `expand.derive_attr` / `check.trait_impl`:** **42** on `mac3` + **59** on `mac2` (`@derive(Clone)` is an error — non-linear types auto-clone; `Copy` fails on `str`/`Vec`/`Map`; `@derive(Eq)` required for `==`).
- **`load.syntax_error` / `untyped_literal` / `unsupported closure` / `cannot_mutate_immutable_borrow`:** **68** on `mac3` + **81** on `mac2` (no `/* */` block comments; no `and`/`or`; `let mut` removed; `let b: u8 = 'A'`; `.to_u64()` not `as`; `std.u64.MAX` not `u64::MAX`; second-class closures `{ x => ... }` cannot be stored; `match` bindings cannot be mutated).
- **Inner-loop discipline & OOM / folder-target trap:** `mac2` hit **198** failed `blood check` vs **74** `blood test`; `mac3` hit **196** vs **17**. Bare `blood test` requires >40 GB RAM; `src/lib.blood` and library directory targets (e.g. `blood test tools/`) compile/run reverse-deps (`host_path`: 209s / 10 GB vs 1.7s for `*_tests.blood`; commit `4b3b9ab82`). `blood/README.md`, `blood/desktop/README.md`, and `docs/blood-office.md` previously contained directory targets and unconditional `export PATH="$HOME/.blood/bin:$PATH"`.
- **Desktop flaky `Clock.Live` & `std.path.relative`:** Commit `2efcf9817` switched `blood/desktop/src/genui_tests.blood` from `std.sys.Clock.Live` to `std.sys.Clock.Test` (100 ms budget flakes on busy CI); commit `1325f6f0a` replaced `std.path.relative` with `host_path.relative` (`blood/check.sh lint` rejects `std.path.*` outside `config/` and `host_path/`).
- **New packages & `windows_check`:** Library packages must register in `workspace.blood` and `windows_check/{package.blood,src/main.blood}` (pure -> `caps: []`); binary `*.main` packages providing `std.sys.Host` cannot be listed in `windows_check` `deps` (CI cross-checks them separately via `blood build <prog>.main --emit ir --target x86_64-pc-windows-msvc`).
- **`wire.Json` & protocol source of truth:** `blood/protocol/src/` uses `@derive(wire.Json)` (not `std.Json`), `snake_case` -> `camelCase`, strict unknown-key rejection unless `open`, and `@wire.Json(optional)` (bare `Option<T>` means `null`, not omitted; `optional` refuses `null` unless `lenient`). `task/*` stays out (`protocol_schema` copies unchanged).
- **Missing `embed.sh` (all 5) & `blood pkg lock`:** Editing `config/`, `prompts/`, `skills/`/`workflows/`, Noto Sans, or `blood/desktop_kit/fonts/` requires `config_core`, `prompts`, `builtin_files`, `drawing_fonts`, or `desktop_kit` `embed.sh`; compiler/`pdf` upgrades need `blood pkg lock`.
- **Rust-to-Blood catalog parity drift & `blood lint` advice:** 3 consecutive CI runs (`52459315939`, `52455878869`, `52450485454`) failed when `showFile` was added without updating `blood/interactive_tools/src/interaction_tests.blood` (fixed in `15c72e430`). `blood lint` advice fails CI too (`0 lint findings` required; replace `bool` params with a struct/enum). Run one `blood` command at a time per checkout.
- **Missing nested `blood/AGENTS.md` & repo Blood skill:** `blood/` had 135+ packages with no `blood/AGENTS.md` or `blood/CLAUDE.md`; `~/.codex/skills` lacks `blood` on `mac2`/`mac3`, and `.agents/skills/blood/` is gitignored.

### 2. Missing Shell Binaries & Shell Idioms (`mac3`, `mac2`, `VP-6020-S4-G5`)
- **`command not found: rg`:** **985** occurrences on `mac3`. `.agents/skills/rune-desktop/SKILL.md` explicitly instructed agents to run `rg <symbol> "$RUNE_DIR/docs/api-index.md"`.
- **`python3 -c` line-continuation `SyntaxError`:** **266** occurrences on `mac3`.
- **`git grep` option after pattern (`fatal: option '-A' must come before non-option arguments`):** **63** occurrences on `mac3`.
- **`zsh: no matches found` (unquoted globs):** **38** occurrences on `mac2` (`thor-blender`, `bloodshot`, `No project`) + recurring on `mac3`.
- **Bare `rune` CLI missing:** `rune` is not installed on `mac3`; `rune-desktop/SKILL.md` told agents to run bare `rune check --pins-only` instead of `bun run rune:check` (or `bun run rune:install`).
- **Bare `cargo` / `cargo-fmt` / `cargo-clippy` missing on `PATH` or toolchain:** `nice: cargo: No such file or directory` (**67** on `mac3`), `cargo-fmt` (**272**), `cargo-clippy` (**94**) across older projects without `rust-toolchain.toml` components.

### 3. Rust 2024, Clippy 1.99, & Rune Desktop (`mac3`, `VP-6020-S4-G5`, GitHub CI)
- **Clippy 1.99 `-D warnings` & Rust 2024 keyword:** `chunks_exact` -> `as_chunks` (**120** on `mac3`), `manual_is_multiple_of` (**57**), `too_many_arguments` (**61**), `type_complexity` (**73**), `doc_list_item_without_indentation` (**50**), reserved keyword `gen` (**25**).
- **Contradictory desktop build command:** `CONTRIBUTING.md` recommended `cargo build -p cowork-server -p cowork-desktop --bins`, contradicting `AGENTS.md` (`cargo build --workspace --bin cowork-server --bin cowork-desktop`).
- **`cowork-desktop` architecture invariants (`fe74d977` / `ui_architecture_invariants.rs`):** `ButtonVariant::Outline`, literal `Color::rgb`/`rgba`/`hex`/`srgb`, backend crate imports, and missing `#[cfg(cowork_has_wkwebview)]` / `#[cfg(cowork_has_webview)]` platform gates.
- **Rune API breaking changes & cargo lock contention (`VP-6020-S4-G5`):** `ses_d953a044` (1,807-commit Rune bump on PR `#406`), `ses_d8407dec` (66 Rune compile errors, 36 cargo file-lock hits).

### 4. Windows & macOS Portability (`VP-6020-S4-G5`, `mac1`)
- **Windows verbatim `\\?\` UNC prefix & `SystemRoot` (`VP-6020-S4-G5` `ses_d953a044`):** `build_safe_child_env` omitted `SystemRoot` (breaking Windows networking/Node), and `git` rejected canonicalized `\\?\C:\...` worktree paths.
- **PowerShell hidden nonzero `$LASTEXITCODE` & quoting (`VP-6020-S4-G5`):** 24 completed commands exited 0 while printing Python `SyntaxError`/`KeyError`/`AttributeError`; `[id].tsx` bracket paths require `-LiteralPath`.
- **macOS `TMPDIR=/tmp` & `127.0.0.2` (`mac1` `c5791cba`):** Setting `TMPDIR=/tmp` put a Bun sandbox fixture inside the directory under test; binding `127.0.0.2` failed on stock macOS loopback.
- **Bare `bun test` vs `bun run test` (`mac1`, `VP-6020-S4-G5`):** Project runner wraps Bun flags and prebuilds required Rust dev binaries.
- **Windows UAC hang (`VP-6020-S4-G5` `37cd9f5c`):** `winget install --id LLVM.LLVM` blocked indefinitely on `consent.exe` UAC; `BLOOD_CC` must be set without shadowing Swift on `PATH`.

### 5. Repo Invariants, Tool-Call Discipline & Docs Drift (`mac3`, `mac2`, `VP-6020-S4-G5`)
- **MCP / tool schema retry loop (`VP-6020-S4-G5` Codex `01a24c95`):** **79/99** failed `update_running_summary` calls repeating invalid headings (`1..50` single-line chars).
- **`Read` / `edit_file` mechanical errors (`mac3`, `mac2`):** `Read` missing file (**337** on `mac3`), `StartLine > EndLine` (**234** on `mac3`, **7** on `mac2`), overlapping multi-edit targets (**13** on `mac2`), `oldString` not found (**13** on `mac2`).
- **Undocumented forbidden paths (`test/repo-invariants.test.ts`):** `.claude/skills`, `.opencode`, `agent_docs`, `skills-lock.json`, `crates/**/PORT_PLAN.md`.
- **Model overlay / provider codegen (`test/repo-invariants.test.ts`, `check_docs.ts`):** Missing `displayName`/`knowledgeCutoff`/`supportsImageInput`, wrong `promptTemplate` prefix, forgetting `bun run providers:generate`.
- **`apps/mobile` not in root Bun workspace (`ci.yml`, `cloud_session_start.sh`):** Needs separate `bun install --cwd apps/mobile --frozen-lockfile`.
- **Deprecated Durable Task mode drift:** `AGENTS.md` deprecates it, while `docs/harness/index.md` still described it as active.
- **`CLAUDE.md` / `GEMINI.md` stubs:** 1-line `Read AGENTS.md.` instead of native `@AGENTS.md` import in `CLAUDE.md`.
