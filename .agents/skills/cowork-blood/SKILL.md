---
name: cowork-blood
description: "Use when writing, editing, testing, linting, or debugging Blood code in blood/, adding Blood packages, changing the WebSocket protocol (blood/protocol/ & wire.Json), running Blood desktop/server/CLI or interop tests, editing embedded config/prompts/skills/workflows/fonts, or adding/changing built-in Rust tools in crates/cowork-tools/ (Blood parity)."
---

# Cowork Blood Port Workflow

`blood/` is the in-progress Blood port of Cowork (135+ packages). Rust in `crates/` still ships, so keep shipping product fixes in Rust and mirror/maintain Blood parity where tests expect it. See `blood/AGENTS.md`, `docs/blood-port.md`, `blood/README.md`, and `blood/desktop/README.md`.

## 1. Setup & Toolchain

- Local/CI setup (unpinned; fetches latest Blood + `vendor/psychoscript` + `pkg/*` + `package.lock` + runs all 5 `embed.sh` in parallel): `blood/update.sh` (pass `--no-toolchain` to keep `~/.blood/default`, `--force` to refresh everything, or `BLOOD_VERSION=X.Y.Z` to bisect; remote cloud setup pins `BLOOD_VERSION=0.0.29` in `.agents/environment.json` and `scripts/remote_env_setup.sh`). In a fresh git worktree, run `blood/bootstrap-worktree.sh` instead so sibling checkouts keep their compiler version.
- Ensure `blood` is on `PATH` — only add `${BLOOD_HOME:-$HOME/.blood}/bin` when `command -v blood` is missing (e.g. `command -v blood >/dev/null || export PATH="${BLOOD_HOME:-$HOME/.blood}/bin:$PATH"`); do not blindly prepend over an existing wrapper or override.
- Run `blood pkg lock` after a change of compiler or `pdf` package.
- **Run one `blood` command at a time** (Blood 0.0.29 stores its shared cache under `BLOOD_CACHE_DIR` or `${XDG_CACHE_HOME:-~/.cache}/blood` rather than legacy `.blood/`; concurrent runs contend on the cache). Under an isolated `HOME`, forward `BLOOD_CACHE_DIR` and `XDG_CACHE_HOME` to avoid cold compiles.
- **Linux:** `clang` and `lld` must share the same major version (`Invalid attribute group entry` at link time means mismatch — set `BLOOD_CC=clang-20` if `/usr/bin/clang` is older).
- **Windows:** set `BLOOD_CC` to standalone LLVM `clang.exe` (e.g. `C:\Program Files\LLVM\bin\clang.exe`) without placing LLVM ahead of Swift on `PATH`. If `winget install` hangs waiting on `consent.exe` (UAC), stop cleanly and report the exact command instead of looping.
- Never save this repo's custom Blood skill under `.agents/skills/blood/` — that path is gitignored for the upstream compiler skill. For deeper stdlib signatures and examples, check `${BLOOD_HOME:-$HOME/.blood}/default/share/skill/SKILL.md` (plus `references/` and `std.sig`), `~/.agents/skills/blood/SKILL.md` (when installed), `blood guide [overview|std|list]` (topic names only — not symbol paths like `std.sys.Env`), or `blood map --sig std/FILE.blood` (e.g. `std/sys.blood`, `std/os.blood`).

## 2. Check, Lint, and Test

Run commands from `blood/`:

```sh
# Inner loop (fast, targeted — skip `blood check` between edits):
./check.sh test --pkg <pkg>                       # or --changed [base] [--direct]
blood test <pkg>/src/<file>_tests.blood --timeout 120

# Finish gate (once at end):
./check.sh check      # blood check --all-errors
./check.sh lint       # check_paths + blood lint (excludes vendor/ and pkg/)
./check.sh test --shard 1/5 --slowest 5
```

- **Never run bare `blood test`** over the whole workspace — it requires >40 GB RAM and OOMs.
- **Never put `test "..."` inside `src/lib.blood` or non-test files outside `blood/desktop/`** — `test/repo-invariants.test.ts` requires dedicated `*_tests.blood` / `*_test.blood` / `tests.blood` files to avoid caller widening (e.g. `host_path/src/lib.blood`: 209s / 10 GB vs 1.7s for `lib_tests.blood`).
- **Avoid directory targets (`blood test <pkg>/`) and `--all-reaching`** — a folder target runs every reverse-dependent's tests. Use `./check.sh test --pkg <pkg>` or explicit test files instead.
- **`blood lint` must say `0 lint findings`:** advice fails CI too (for `bool` parameter advice, use a struct or enum).
- **Avoid wall-clock flakes:** in `desktop/` and timeout-sensitive tests, use `provide { std.sys.Clock.Test } { ... }` instead of `std.sys.Clock.Live` (100 ms budget flakes on busy CI machines).
- **Cross-platform paths:** never call `std.path.(is_abs|join|parent|file_name|extension|normalize|relative)` in non-test Blood code outside `config/` and `host_path/`. Those are POSIX-only (`/`). Use `host_path` (e.g. `host_path.is_abs`, `host_path.join`, `host_path.relative`) or `config`; `./check.sh lint` enforces this via `check_paths`.

## 3. Embed Scripts (All 5 — Required After Editing Assets)

Blood cannot embed files at compile time; gitignored generated files must be regenerated whenever their sources change (Blood tests fail if stale):

- `config/*` or `bun run models:sync` -> `blood/config_core/embed.sh` (`config_core/src/bundled.blood`)
- `prompts/*` -> `blood/prompts/embed.sh` (`prompts/src/bundled.blood`)
- `skills/*` or `workflows/*` -> `blood/builtin_files/embed.sh` (`builtin_files/src/bundled.blood`)
- Noto Sans font / fresh checkout -> `blood/drawing_fonts/embed.sh` (`drawing_fonts/src/noto_sans.blood`)
- `blood/desktop_kit/fonts/*` (Inter) / fresh checkout -> `blood/desktop_kit/embed.sh` (`desktop_kit/src/inter.blood`)

## 4. Packages, Protocol (`wire.Json`), & Rust-Blood Parity

- **Adding a new Blood package:** create `blood/<name>/package.blood` with least `caps` (`caps: []` for pure code), add `"<name>"` to `blood/workspace.blood`, add a dep + reachable call in `blood/windows_check/package.blood` and `blood/windows_check/src/main.blood`, and add a row in `blood/README.md`. **Never** add a binary `entry: "<pkg>.main"` package providing `std.sys.Host` to `windows_check` `deps` — CI cross-checks each program separately with `blood build <prog>.main --emit ir --target x86_64-pc-windows-msvc -o <tmp>`.
- **Protocol source of truth (`blood/protocol/src/`):** generates `crates/cowork-protocol/src/ws_jsonrpc_schema.json`. **Do not hand-edit `ws_jsonrpc_schema.json`.**
  - Use `@derive(wire.Json)` (not `@derive(std.Json)`): `snake_case` Blood fields serialize to `camelCase`; unknown keys are refused unless `open`; bare `Option<T>` means `null` (NOT omitted) — use `@wire.Json(optional)` for omitted keys (`null` is still refused unless `lenient`); `@wire.Json(non_empty)` rejects whitespace-only strings.
  - Keep the **exact full wire method name** (including the `cowork/` prefix, e.g. `cowork/workspace/ping`) in `blood/protocol/src/methods.blood`.
  - Leave deprecated `task/*` methods out of `blood/protocol/src/` (`protocol_schema` copies them unchanged from the existing JSON schema).
  - Regenerate from `blood/`:

```sh
blood build protocol_schema.main -o /tmp/protocol-schema --dev
/tmp/protocol-schema ../crates/cowork-protocol/src/ws_jsonrpc_schema.json
```

  Pass `--check` before the path to verify without writing.
  - Bump `WEBSOCKET_PROTOCOL_VERSION` identically in **both** `blood/protocol/src/versions.blood` and `crates/cowork-protocol/src/lib.rs`, and keep matching TS schemas in `src/shared/jsonrpcControlSchemas.ts` `.strict()`.
- **Built-in tool parity:** when adding or renaming a built-in Rust tool in `crates/cowork-tools/src/catalog.rs` or `crates/cowork-tools/tests/fixtures/interop/`, update the matching Blood package and parity tests (e.g. `blood/interactive_tools/src/lib.blood` and `blood/interactive_tools/src/interaction_tests.blood`).

## 5. Interop Fixtures, Sandbox, & Dev Binaries

- **Rust-Blood interop fixtures:** regenerate with `COWORK_WRITE_INTEROP_FIXTURE=1` (e.g. from `blood/`: `COWORK_WRITE_INTEROP_FIXTURE=1 cargo test -p cowork-storage --test integration write_rust_fixture` and `COWORK_WRITE_INTEROP_FIXTURE=1 blood test storage/src/interop_tests.blood`). Same env var applies to `config`, `inference`, `providers`, `sandbox`, `runtimes`, and `mcp`.
- **Sandbox live tests:** set `COWORK_TEST_NEEDS_SANDBOX=1` when running `sandbox/src/live_tests.blood` so missing `bwrap` fails instead of silently passing.
- **Dev server, desktop, and CLI:** build into a scratch dir outside the workspace:
  `blood build server.main --dev --all-errors -o "$scratch/cowork-server"` (and `desktop.main`, `cli.main`; `--dev` reuses `blood test`'s object cache since `blood build` defaults to `--release`).
  Run TS server integration tests with `COWORK_TEST_SERVER_BINARY="$scratch/cowork-server"` and a fresh `COWORK_HOME_OVERRIDE="$scratch/home"` outside the workspace using `bun run test`.
  Closing standard input (EOF) shuts down the Blood server. The Blood desktop's default home is `~/.cowork-blood-desktop` (distinct from Rust's `~/.cowork`).

## 6. High-Frequency Blood Syntax & Ownership Quick Reference

*(Especially important in agents like Codex that do not auto-load `~/.agents/skills/blood/SKILL.md`.)*

| Write | Not | Why |
| --- | --- | --- |
| `let x: u64 = 0; x += 1` | `let mut x = 0` | **Locals are mutable by default** (`let mut` was removed and fails to parse). |
| `assert a == b` | `assert_eq(a, b)` / `std.test.assert_eq(a, b)` | `assert_eq` is unbound; `std.test.assert_eq` takes **3** args (`label: str, actual, expected`). Always prefer plain `assert a == b`. |
| `expr catch { E.A => 1, E.B(_) => 2 }` | `catch expr { ... }` / `catch { E => 1 }` / `catch { _ => () }` | **`catch` is postfix** (`expr catch { ... }`). Name enum variants/struct patterns (`MyErr { .. }`); never bare enum type or `_`. |
| `"$$HOME"`, `"${a}:${b}"`, `s.push(t)` | `"$HOME"`, `a + b` | `$ident` and `${expr}` interpolate — escape literal `$` as `$$` (or `r#"..."#`) in **both** `lib.blood` and `*_tests.blood`. No `+` on `str`. |
| `//` and `///` | `/* ... */` | Blood has **no** `/* */` block comments. |
| `&&`, `\|\|` | `and`, `or` | Boolean operators are C-style. Reserved keywords include `self`, `region`, `linear`. |
| `fn f(s: str)` | `fn f(s: &str)` | No `&` sigil; params borrow by default unless `mut` or `move`. |
| `f(mut x)`, `f(move x)` | `f(x)` for `mut`/`move` | Call-site `mut`/`move` is required (dot-call `mut` is automatic). Pass a named `let` place, not a bare `[]` literal or call result. |
| `fn f(mut xs: Vec<str>)` (void) | `fn f(mut xs: Vec<str>) -> Vec<str> { xs }` | Never return a `mut` param by value (`view_escapes`) or leave it moved-out (`mut_place_empty`). Mutate in place with no return type, or take `move xs`. |
| `let xs: Vec<str> = ["a"]` | `let xs = ["a"]` for `mut Vec<str>` | Unannotated `[...]` literals do not always infer as `Vec<T>` when passed to `mut Vec<T>`; annotate `: Vec<T>`. |
| `let Ticket { id } = move t` | `t.id` on `linear struct` | Reading a field does not consume a `linear` value (`linear_not_consumed`); destructure via `move` or pass to a `move` consumer. |
| `@derive(Eq, Show)` (omit `Clone`) | `@derive(Clone)` or `@derive(Copy)` with `str`/`Vec` | Non-linear types auto-clone (`@derive(Clone)` is a compile error). `Copy` fails on `str`/`Vec`/`Map`. Derive `Eq` on **every** enum/struct compared with `==` (incl. `Result`/`Option` payloads). |
| `let b: u8 = 'A'` or `let c: u32 = 'A'` | `let c = 'A'` | Character literals have no default type (`untyped_literal`). |
| `x.to_u64()`, `std.u64.MAX` | `x as u64`, `u64::MAX` | Use conversion methods and `std.<int>.MAX`. |
| `let x: Option<str> = .None` / `Option.None` | `let x = .None` | Leading-dot variants require an expected type; qualify otherwise (`Enum.Variant`). |
| `(a ?? b) == c`, `(try f()) == .Ok(v)` | `a ?? b == c`, `f() == .Ok(v)` | `==` binds tighter than `??`; parenthesize `??` and `try`. Always handle `fails` via `?`, `try`, `catch`, or `??` (including inside `test` blocks). |
| `fn f() -> U needs { S } fails { E }` | `fn f() needs { S } -> U` | `needs`/`fails` follow `-> U`. `NotFound` is in prelude (`std.NotFound`, not `std.os.NotFound`). |
| `let cur = xs[i].clone(); xs[i] = ...` | reading `xs[i]` while assigning `xs[i]` | Avoid `live_view` / `LenderKilled` by `.clone()`ing first. Elements of `for` are also borrowed — `.clone()` to keep. |
| `match x { Option.Some(v) => Option.Some(v + 1), ... }` | mutating `v` in `match` | Pattern bindings hold a view/copy; mutating them fails (`cannot_mutate_immutable_borrow`). No range patterns in `match`. |
| `xs.filter { x => x > 0 }` | `let f = \|x\| x > 0` | Closures are second-class (`{ x => ... }`, not `\|x\|`); cannot store in variables/structs or return them. |
| `provide { std.sys.Env.Test } { body }` | `provide { std.sys.Env.Test } stmt` | Always wrap the body in `{ ... }` braces and declare matching `caps: [.Env]` in `package.blood`. |
| `pub struct Wrap { pub v: i64 }` | `pub type Wrap = i64` | `type` aliases require a `where` refinement; use `struct` for wrappers. |
| `test "unique sentence" { ... }` | `#[test]` / `@test` | Top-level `test` block. Private names share one namespace per package (tests included) — never reuse a fn/type name as the test name. |
