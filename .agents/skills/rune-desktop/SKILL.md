---
name: rune-desktop
description: "Use when editing, debugging, styling, profiling, or bumping Rune in crates/cowork-desktop or touching native desktop host code. Covers Rune API lookup in the pinned checkout, pin alignment, cfg gating, headless scenes, rune inspect, and ui_perf checks."
---

# Cowork Rune Desktop

`crates/cowork-desktop` is Cowork's native Rust desktop client built on pinned `anomalyco/rune` (`dev` rev) and communicates with `cowork-server` exclusively over JSON-RPC WebSockets (`crates/cowork-protocol`).

## 1. Look up Rune APIs instead of guessing

Models do not know the pinned Rune `dev` revision. Find the pinned rev in root `Cargo.toml` (`[workspace.dependencies]`), then search the Cargo git checkout directly:

```bash
RUNE_REV=$(grep -m1 'rune = {' Cargo.toml | sed -E 's/.*rev = "([^"]+)".*/\1/')
RUNE_DIR=$(find "${CARGO_HOME:-$HOME/.cargo}/git/checkouts" -maxdepth 2 -type d -path "*/rune-*/${RUNE_REV:0:7}*" 2>/dev/null | head -n1)
if [ -z "$RUNE_DIR" ]; then
  echo "Pinned Rune rev $RUNE_REV not cached; run: cargo fetch" >&2
elif command -v rg >/dev/null 2>&1; then
  rg <symbol> "$RUNE_DIR/docs/api-index.md"
else
  grep -nE <symbol> "$RUNE_DIR/docs/api-index.md"
fi
```

Useful files inside `$RUNE_DIR`:
- `docs/api-index.md` — flat index of public `El`, `Cx`, `Tx`, `App`, and `AppSpec` methods (including macro builders).
- `REACT.md` — Rune equivalents for React patterns.
- `docs/memory.md` — cache, text/font, and GPU residency invariants.
- `docs/rust-best-practices.md` — allocation, layout, concurrency, and provenance conventions.

## 2. Keep architecture, pins, and platform `cfg` gates clean

- **Executable invariants:** `crates/cowork-desktop/tests/integration/ui_architecture_invariants.rs` already enforces the thin-client crate boundary (no `cowork-env`, `cowork-harness`, `cowork-server`, `cowork-tools`, `cowork-providers`, `cowork-inference`, `cowork-mcp`, `cowork-sandbox`, `cowork-storage`, or `cowork-js-vm`), forbids `ButtonVariant::Outline` (inspect `src/views/base/buttons.rs` and reuse existing role helpers such as `secondary_button` / `ghost_button` rather than inventing names), and forbids literal `Color::rgb`/`rgba`/`hex`/`srgb` colors outside `views/preview/presentation.rs` (use `ThemeTokens` in `src/theme.rs`).
- **Rune pins:** Keep every `rune*` dependency and all `[patch.crates-io]` entries in root `Cargo.toml` on the same URL and 40-char rev. Bare `rune` may not be installed on all hosts — prefer the repo wrappers `bun run rune -- pins sync` (with `--rev <sha>` or `--rune-manifest <path>`) and verify with `bun run rune:check` (install first with `bun run rune:install` if needed).
- **Platform gating:** Gate OS-specific code cleanly so Linux/Windows/macOS all compile with `-D warnings`:
  - macOS `WKWebView`: `#[cfg(cowork_has_wkwebview)]` (set by `crates/cowork-desktop/build.rs`); `tray-icon` is also macOS-only.
  - Windows `WebView2` and Win32 APIs: `#[cfg(target_os = "windows")]`.
  - Linux / unsupported hosts: compile the open-in-browser fallback without referencing macOS or Windows types.
  - Shared inline-webview guard: `#[cfg(cowork_has_webview)]`.

## 3. Rune performance and correctness habits

- Read layout sizes with `Cx::layout_size` or `Cx::layout_with` instead of full rects so scrolling does not rebuild every frame.
- Call `Tx::live_only()` in handlers that only move a live value (scroll, zoom, transform).
- Return `true` from `poll` only when visible state changed; an idle window must do zero commits.
- Build only mounted feed rows via `virtual_rows` and reuse stable subtrees with `memo`.
- Never perform file I/O (`std::fs`) on the UI thread during frames, input, or animation.
- Model multi-phase interactions or overlapping animations as explicit state machines (`enum State` + `step`) instead of scattered booleans and timestamps.
- Start slow work after the first frame (and land initial state without spurious transition animations).

## 4. Build, run, and iterate

Build server and desktop in **one** unified Cargo invocation so shared crates compile once (matching `cargo test --workspace` feature unification, including `cowork-release`) and Rune's launch-time report is not skewed by `cargo run` compile time:

```bash
cargo build --workspace --bin cowork-server --bin cowork-desktop
./target/debug/cowork-desktop
```

Or use the Bun wrappers:
- `bun run start` — builds both binaries and launches `cowork-desktop`.
- `bun run dev` — guarded hot-patching on macOS/Linux (with `dx` `0.7.10`) plus sidecar auto-reload; pass `bun run dev -- --mode restart` on Windows (stock `dx` `0.7.10` has known Windows patching bugs).
- Set `COWORK_DESKTOP_USER_DATA_DIR=<dir>` for an isolated parallel dev instance (each profile directory allows one running desktop process).
- Set `COWORK_DISABLE_RUNTIME=1` and `COWORK_RUNTIME_ALLOW_NETWORK=0` for offline/mock-provider runs.

## 5. Verify visually, structurally, and for performance

**Headless scenes** (no window required; full list in `crates/cowork-desktop/README.md`):

```bash
cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --list-scenes
cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene chat-demo --theme dark --chrome --snap /tmp/cowork-chat.png
cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene settings --size 1280x820 --tree /tmp/cowork-settings.json
```

Useful scene env vars: `COWORK_SCENE_TRACE=collapsed|expanded|step|image|edit|live|agent`, `COWORK_SCENE_POPUP=model|effort`, `COWORK_SCENE_SHELL_OVERLAY=palette|search|confirm|thread-menu`, `COWORK_SCENE_SEED=1`, `COWORK_SCENE_SETTINGS_PAGE=<segment>`.

**Live inspection (`rune-cli`):** Launch a debug build with `--inspect-socket <path>` (Unix socket on macOS/Linux, `\\.\pipe\<name>` on Windows), then run `bun run rune -- inspect --socket <path> <windows|tree|tree-diff|snap|action|input|wait|mcp>`.

**Tests and benchmarks:**

```bash
cargo test -p cowork-desktop
cargo build --workspace --bin cowork-server && cargo test --workspace --test e2e_roundtrip -- --ignored
cargo bench -p cowork-desktop --bench ui_perf -- typing scroll idle idle_with_bg_activity
```

Confirm `idle` and `idle_with_bg_activity` report zero commits. Set `RUNE_COMMIT_BUDGET_MS=1` to inspect per-commit view/layout/text/apply breakdowns, and compare builds with paired alternating runs on a quiet machine.
