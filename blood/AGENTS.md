# Cowork Blood (`blood/`)

Active, primary Blood codebase for Cowork (135+ packages; see [README.md](README.md), [desktop/README.md](desktop/README.md), [../docs/blood-port.md](../docs/blood-port.md), and [../.agents/skills/cowork-blood/SKILL.md](../.agents/skills/cowork-blood/SKILL.md)). Rust in `../crates/` is legacy and unmaintained; do not mirror fixes in Rust or maintain Rust parity.

## Toolchain & Setup

- Refresh Blood, `vendor/psychoscript`, `pkg/*`, `package.lock`, and all five embeds from the repo root with `blood/update.sh` (unpinned; pass `--no-toolchain` to keep `~/.blood/default`, `--force` to refresh everything, or `BLOOD_VERSION=X.Y.Z` to bisect; remote cloud pins `BLOOD_VERSION=0.0.30`). In a fresh git worktree, run `blood/bootstrap-worktree.sh` instead so sibling checkouts keep their compiler version.
- Only add `${BLOOD_HOME:-$HOME/.blood}/bin` to `PATH` when `command -v blood` is missing (`command -v blood >/dev/null || export PATH="${BLOOD_HOME:-$HOME/.blood}/bin:$PATH"`); do not blindly prepend over an existing wrapper or override.
- Run `blood pkg lock` after a compiler or `pdf` package update.
- **Run one `blood` command at a time** (Blood 0.0.30 stores its shared cache under `BLOOD_CACHE_DIR` or `${XDG_CACHE_HOME:-~/.cache}/blood` instead of legacy `.blood/`; concurrent runs contend on the cache and are slower than sequential). Under an isolated `HOME` (e.g. `env -i`), forward `BLOOD_CACHE_DIR` and `XDG_CACHE_HOME` to avoid cold compiles.
- **Linux:** `clang` and `lld` must share the same major version (`Invalid attribute group entry` means mismatch — set `BLOOD_CC=clang-20` if `/usr/bin/clang` is older).
- **Windows:** point `BLOOD_CC` at standalone LLVM `clang.exe` (e.g. `C:\Program Files\LLVM\bin\clang.exe`) without placing LLVM ahead of Swift on `PATH`. If `winget install` hangs on `consent.exe` (UAC), stop cleanly and report the exact command instead of retrying.

## Check, Lint, and Test (run from `blood/`)

- **Inner loop:** edit, then run `./check.sh test --pkg <name>` (repeatable), `./check.sh test --changed [base]` (add `--direct` to skip transitive reverse-deps), or explicit test files (`blood test <pkg>/src/*_tests.blood --timeout 120`, or the single edited test file; pass `--failed` or `-x` when iterating). Skip workspace-wide `blood check` between edits.
- **Never** run bare `blood test` (>40 GB RAM OOM). **Never** add inline `test "..."` blocks outside `*_tests.blood` / `*_test.blood` / `tests.blood` in non-`desktop/` packages (enforced by `../test/repo-invariants.test.ts` to prevent caller widening). Avoid `blood test <pkg>/`, `src/lib.blood`, or `--all-reaching`, which compile every reverse-dep.
- **Finish gate (once at end):** `./check.sh check` (`blood check --all-errors`) and `./check.sh lint` (`check_paths` + `blood lint`). `blood lint` **must report `0 lint findings`** — advice fails CI too (for `bool` parameter advice, use a struct or enum). CI runs tests with `./check.sh test --shard I/N --slowest 5`.
- **No wall-clock flakes:** in `desktop/` and other timeout-sensitive tests, use `provide { std.sys.Clock.Test } { ... }` instead of `std.sys.Clock.Live` (100 ms budget flakes on busy machines).
- **Cross-platform paths:** never call `std.path.(is_abs|join|parent|file_name|extension|normalize|relative)` in non-test code outside `config/` and `host_path/`; use `host_path` (including `host_path.relative`) or `config`.

## Packages, Protocol, and Embeds

- **New package:** create `package.blood` with least `caps` (`caps: []` for pure code), add it to `workspace.blood`, add a dep and reachable call in `windows_check/{package.blood,src/main.blood}`, and document it in `blood/README.md`. **Never** list a binary `entry: "*.main"` package providing `std.sys.Host` in `windows_check` `deps` — CI cross-checks programs separately via `blood build <prog>.main --emit ir --target x86_64-pc-windows-msvc -o <tmp>`.
- **Protocol (`protocol/src/`):** source of truth for `../crates/cowork-protocol/src/ws_jsonrpc_schema.json` (never hand-edit that JSON). Use `@derive(wire.Json)` (not `@derive(std.Json)`): `snake_case` fields serialize to `camelCase`; unknown keys are refused unless `open`; bare `Option<T>` means `null` (not omitted) — use `@wire.Json(optional)` for omitted keys (`null` is still refused unless `lenient`); `@wire.Json(non_empty)` rejects whitespace-only strings. Keep the **exact full wire method name** (including `cowork/` prefix) in `protocol/src/methods.blood`. Leave deprecated `task/*` methods out (`protocol_schema` copies them unchanged). Regenerate from `blood/` with:
  `blood build protocol_schema.main -o /tmp/protocol-schema --dev && /tmp/protocol-schema ../crates/cowork-protocol/src/ws_jsonrpc_schema.json` (pass `--check` to verify), bump `WEBSOCKET_PROTOCOL_VERSION` identically in `protocol/src/versions.blood`, `../src/shared/protocol.ts`, and `../docs/websocket-protocol.md`, and keep `../src/shared/jsonrpcControlSchemas.ts` `.strict()`.
- **Embed scripts (all 5):** `config/*` -> `config_core/embed.sh`; `prompts/*` -> `prompts/embed.sh`; `skills/*` or `workflows/*` -> `builtin_files/embed.sh`; Noto Sans -> `drawing_fonts/embed.sh`; `desktop_kit/fonts/*` -> `desktop_kit/embed.sh` (`desktop_kit/src/inter.blood`).

## Interop, Sandbox, and Dev Binaries

- **Legacy Rust-Blood interop fixtures:** retained under `../crates/*/tests/fixtures/interop/` (legacy); if needed, regenerate Blood fixtures with `COWORK_WRITE_INTEROP_FIXTURE=1` (e.g. `COWORK_WRITE_INTEROP_FIXTURE=1 blood test storage/src/interop_tests.blood`).
- **Sandbox live tests:** set `COWORK_TEST_NEEDS_SANDBOX=1` when running `sandbox/src/live_tests.blood` so missing `bwrap` fails instead of silently passing.
- **Dev server, desktop, CLI:** build into a scratch dir outside the workspace with `blood build server.main --dev --all-errors -o "$scratch/cowork-server"` (and `desktop.main`, `cli.main`; pass `--dev` locally to reuse `blood test`'s object cache since `blood build` defaults to `--release`). Run TS server integration tests from the repo root with `COWORK_TEST_SERVER_BINARY="$scratch/cowork-server"` and a fresh `COWORK_HOME_OVERRIDE="$scratch/home"` outside the workspace, passing explicit test file path(s) after `bun run test --` (e.g. `bun run test -- ./test/rust-server.http-and-rpc.integration.test.ts ./test/rust-server.jsonrpc-turns-and-tools.integration.test.ts ./test/rust-server.extensions-and-office.integration.test.ts`; unscoped `bun run test` skips server/CLI tests — see [README.md](README.md#try-the-local-server)). Closing stdin (EOF) shuts down the Blood server. The Blood desktop's default home is `~/.cowork-blood-desktop` (separate from Rust's `~/.cowork`).

## Syntax & Stdlib Lookup

Read `../.agents/skills/cowork-blood/SKILL.md` (Section 6) before writing Blood code. Most common traps: no `let mut` (locals are mutable by default), use `assert a == b` (never `assert_eq` / `std.test.assert_eq`), `expr catch { E.V => ... }` is postfix, escape `$` as `$$` in strings/tests, no `+` on `str`, no `@derive(Clone)`, no `/* */`. For deeper stdlib signatures, use `${BLOOD_HOME:-$HOME/.blood}/default/share/skill/SKILL.md` (plus `references/` and `std.sig`), `blood guide [overview|std|list]` (topic names only, not symbol paths), or `blood map --sig std/FILE.blood` (e.g. `std/sys.blood`, `std/os.blood`).
