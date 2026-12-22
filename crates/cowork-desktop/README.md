# Cowork Native Desktop (`crates/cowork-desktop`)

Native Rust desktop client for Cowork built on [Rune](https://github.com/anomalyco/rune). It is Cowork's sole desktop UI, implemented as a thin client that spawns and communicates with a per-workspace `cowork-server` sidecar over typed JSON-RPC WebSockets (`crates/cowork-protocol`).

## Running

Build the server and app in one Cargo invocation to avoid recompiling shared dependencies with different features. With Cargo's default target directory, run:

```bash
cargo build --workspace --bin cowork-server --bin cowork-desktop
./target/debug/cowork-desktop
```

Or from the repository root via Bun (`bun run start` and `bun run desktop:rune` both build `cowork-server` and launch `cowork-desktop`, forwarding any extra arguments after `--`):

```bash
bun run start
bun run start -- --scene chat-demo --theme dark
```

For live hot reload while iterating on the desktop UI or backend sidecar, run `bun run dev` (or install the pinned Dioxus CLI `0.7.10` once with `--install-dx` for in-process function-body patching via Rune's `hot` feature):

```bash
bun run dev -- --install-dx                      # first time: fetches verified dx 0.7.10
bun run dev                                      # live-patch UI + auto-reload cowork-server
bun run dev -- --scene chat-demo --theme dark    # skips initial cowork-server build
bun run dev -- --mode restart                    # always use build-then-restart
```

- **UI function-body edits** (`crates/cowork-desktop/src/views/`, `theme.rs`, `motion.rs`, `shortcuts.rs`, `router.rs`, `actions.rs`, `state/`) are checked with Rune's AST guard (`rune-dev-guard`) and hot-patched into the running process using `[profile.rune-hot]` and a binary-only mirror (working around `DioxusLabs/dioxus#5778` on `lib` + `bin` packages). Thread-local theme caches are bypassed while hot patching is active so color edits show on the next frame.
- **Structural edits** (types, enums, constants, signatures, added/removed files, or native host changes) cleanly save transient UI state via `rune::App::dev_state` (route, settings page, pane open/width, command palette, unsaved composer text), rebuild, and relaunch.
- **Backend edits** (`crates/cowork-server`, `cowork-harness`, `cowork-tools`, `cowork-providers`, `prompts/`, etc.) rebuild `cowork-server` in the background and signal the debug app to restart active workspace sidecars in place without closing the window.

Relevant environment overrides:

- `COWORK_DESKTOP_SIDECAR_PATH` — explicit path to a prebuilt `cowork-server` binary (by default, dev builds resolve `target/debug/cowork-server` or `target/release/cowork-server`)
- `COWORK_DESKTOP_USER_DATA_DIR` — isolated user-data directory for dev/test runs (`state.json`, `logs/`, `diagnostics/`). Each user-data directory is open in one desktop process at a time: a second launch asks the running app to show its window and exits, so give a parallel dev run its own directory
- `COWORK_DISABLE_RUNTIME=1` / `COWORK_RUNTIME_ALLOW_NETWORK=0` — disable managed runtime downloads in offline or mock-provider runs

## Optional features

Use **Settings → Desktop → Optional features** in development and packaged builds. Each switch starts off, and Cowork saves your choice in the desktop profile. An explicit process environment value (`1` or `0`) takes precedence and locks that switch while set.

| Switch        | Environment variable          | How to use it                                                                                                                                                          |
| ------------- | ----------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Tasks         | `COWORK_ENABLE_TASKS`         | Restart Cowork for existing workspace servers, then choose **Tasks → New task**. Task conversations stay separate from regular chats.                                  |
| Canvas        | `COWORK_ENABLE_CANVAS`        | Open supported text, Markdown, and source files directly in Canvas beside chat. **Edit** is also available from a preview when Canvas is off.                          |
| Remote access | `COWORK_ENABLE_REMOTE_ACCESS` | Open **Settings → Remote access** to start pairing. See [phone permissions and pairing](../../docs/mobile-remote-access.md). Stop the session before hiding this page. |

Open a .docx or .pptx and choose **Edit** in the preview header. Use **Save** or Cmd/Ctrl+S to write changes, **Save As** to create a separate file, and **Done** to return to the preview. To edit a .csv or .xlsx, select a cell and type. Each change is saved right away. Changes to an .xls, .xlsb, or .ods file go into a new file when you choose **Save as new file**.

Use **Settings → Chats** to preview and import local conversation history. **Settings → Backups** manages workspace checkpoints. **Tool Access** handles plugin and skill installation, updates, and imports. **Profile & Memory** holds advanced memory and skill improvement controls, including backups of changed skills. The [document preview guide](../../docs/harness/office-files.md) covers file formats and rendering limits.

## Headless Scenes & Tooling

`crates/cowork-desktop` embeds named Rune scenes for offscreen rendering, element-tree inspection, and chrome checks without opening a window.

List registered scenes:

```bash
cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --list-scenes
```

Registered scenes (`crates/cowork-desktop/src/lib.rs`):

- `default` — default desktop landing state
- `light` — forced light theme
- `dark` — forced dark theme
- `settings` — full-window settings route (`models`). `COWORK_SCENE_SETTINGS_PAGE=<route segment>` opens another page (`desktop`, `behavior`, `subagents`, `toolAccess`, …); `COWORK_SCENE_SEED=1` seeds the `chat-demo` workspace, threads and providers first, so workspace-gated pages (Models, Subagents, Tool Access) render populated lists instead of the "open a workspace first" state
- `chat` — chat route
- `activity` — compare all nine thinking orbs at 64, 32 and 20 pt alongside the original “Working” dots. `cargo run -p cowork-desktop -- --scene activity` opens the live gallery; append `--theme light --size 1200x840 --frames 60 --snap /tmp/activity.png` for a snapshot. This scene does not change chat or save a preference.
- `insights` — a [sample release report](examples/release-check/Report.md) with native cards, metrics, and an inline interactive `ui` chart. The `chat-demo` scene also shows three gallery variants.
- `genui` — an [interactive rollout planner](examples/genui-demo/Reply.md) built with an inline reactive `ui` JSX block (stats, slider, stepper, theme-adaptive `<svg>`, checklist, disclosure, tabs, diff, and native `<Chart>`).
- `chat-demo` — populated thread with markdown, an activity trace (reasoning, reads incl. an image, a command with output, a failed step, edits and new files with diffstats, a subagent) split by interim assistant notes, citations, and pending approval. `COWORK_SCENE_TRACE=collapsed|expanded|step|image|edit|live|agent` sets the trace's state (every group shut; the first group open; its command open; the image read open; the edit group and its diff open; a running group of two subagents; that plus the subagent detail view) and drops the tall generative-UI reply so the trace fits one tall snapshot (`--size 1100x2000`). `COWORK_SCENE_POPUP=model|effort` opens a composer popover; `COWORK_SCENE_SHELL_OVERLAY=palette|search|confirm|thread-menu` forces a shell overlay open (command palette, sidebar search, external-link confirmation, the first chat's context menu)
- `file-starters` and `handoff` — two moments in the same vendor review: picking a starter for a pair of quotes and inspecting the final comparison card. From the repo root, use `--scene handoff --snap /tmp/handoff.png` to see the card without a provider. To try the live flow, open [`examples/vendor-review`](examples/vendor-review) as a workspace, select `Alder.txt` and `Finch.txt` on the new-chat landing, and choose **Compare these**. Review the draft before sending. The included `Comparison.csv` is the sample scene’s deliverable.
- `comparison` — the opened report. Enlarge the figure or select **Differences only** to hide matching rows. Use **Back to chat** or Escape to return to the conversation. In a live workspace you can also preview the original files.
  The offline `comparison-csv` scene opens the same report with [Comparison.csv](examples/vendor-review/Comparison.csv) loaded by the native preview reader. Widen the window to see both panes together. The `word` and `word-editor` scenes show [Report.md](examples/vendor-review/Report.md) as a Word document, to read and to edit. Set `COWORK_SCENE_POPUP` to `style`, `color`, `table`, `insert`, `context`, or `find` to open that part of the editor, or to `paste` to paste part of a web page. Add `--settle` to a snapshot so that the pages are drawn.
  For bespoke HTML visuals beyond inline `ui` JSX blocks and `<svg>` (Canvas, WebGL, Web Audio, or full custom HTML/CSS mini-apps), build a self-contained HTML document such as [`Timeline.html`](examples/vendor-review/Timeline.html), inspect it with `html_preview` when available (currently macOS offscreen `WKWebView`), and publish it with `html_render`. Inline renders mount in `WKWebView` on macOS and `WebView2` on Windows, with an open-in-browser fallback on Linux.
- `sheet-editor` — the spreadsheet editor with a small sample workbook. `COWORK_SCENE_SHEET=select|type|menu|numbers|fill|chart|chart-kinds|chart-insert|pivot|pivot-field|pivot-value` selects a range, types a formula, chooses the chart or the pivot table, or opens a menu. `macro-sheet|macro-list|macro-code|macro-confirm|macro-message|macro-question|macro-report|macro-error` open a workbook with macros. Add `--settle` to a snapshot so that the cells are drawn at their final size.
- `slides-editor` — the presentation editor with a small sample deck. `COWORK_SCENE_SLIDES=select|type|insert|layout|fill|motion|show|transitions` selects a shape, types in it, opens a menu or the animations panel, starts the slide show, or shows moments of the transitions named in `COWORK_SCENE_TRANSITIONS`. `COWORK_SCENE_SLIDES_FILE` opens another deck, on its second slide. Add `--settle` to a snapshot so that the slide is drawn at its final size.
- `thread-window` — a focused chat in its popout shell.
- `quick-chat` — compact Quick Chat shell (`WindowMode::QuickChat`)
- `utility` — compact Menu Bar Utility shell (`WindowMode::Utility`)

Common headless checks:

```bash
cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene chat-demo --theme dark --chrome --snap /tmp/cowork-chat.png
cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene settings --size 1280x820 --tree /tmp/cowork-settings.json
cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene insights --theme light --size 1280x920 --snap /tmp/cowork-insights.png
COWORK_SCENE_TRACE=step cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene chat-demo --theme light --chrome --size 1100x2000 --snap /tmp/cowork-trace-step.png
COWORK_SCENE_POPUP=model cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene chat-demo --chrome --size 1280x820 --snap /tmp/cowork-model-picker.png
COWORK_SCENE_SHELL_OVERLAY=palette cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene chat-demo --chrome --size 1280x820 --snap /tmp/cowork-palette.png
COWORK_SCENE_SEED=1 COWORK_SCENE_SETTINGS_PAGE=models cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene settings --chrome --size 1280x820 --snap /tmp/cowork-settings-models.png
```

Run crate tests and the live `cowork-server` end-to-end roundtrip test:

```bash
cargo test -p cowork-desktop
cargo build --workspace --bin cowork-server && cargo test --workspace --test e2e_roundtrip -- --ignored
```

### UI performance harness

`benches/ui_perf.rs` drives the Main window's real `view`, `poll`, and `on_key` in a headless Rune runtime over a realistic multi-workspace fixture (6 workspaces, 60 threads, two with 400 mixed markdown/code/table/KaTeX/diff items, 12 providers / 84 models, 40 skills, 100-entry explorer, Canvas, Spreadsheet, and Presentation previews). It reports per-step CPU frame time (and optional offscreen GPU render time with `--gpu`), p95/p99/max, frames exceeding 8.33 ms (120 Hz) and 16.67 ms (60 Hz), commits/step, layout nodes, and paint instances across 18 scenarios (`open_thread`, `switch_thread`, `streaming`, `typing`, `scroll`, `settings`, `resize`, `idle`, `streaming_burst`, `sidebar_toggle`, `inspector_toggle`, `resize_breakpoints`, `typing_while_streaming`, `scroll_full_history`, `overlays`, `canvas_and_previews`, `idle_with_bg_activity`, `streaming_ui`).

`streaming_ui` sends the release report followed by a long Markdown reply in 150 chunks. It also checks that the cards and decoded chart stay in the message.

```bash
cargo bench -p cowork-desktop --bench ui_perf                         # optimized, all scenarios
cargo bench -p cowork-desktop --bench ui_perf -- --gpu --check        # include GPU pass + 60/120Hz gates
cargo bench -p cowork-desktop --bench ui_perf -- typing scroll        # a subset
cargo bench -p cowork-desktop --bench ui_perf -- --items 600 --json /tmp/ui-perf.json
cargo bench --profile dev -p cowork-desktop --bench ui_perf           # the `cargo run` profile
```

`idle` and `idle_with_bg_activity` should report zero commits. If either reports more, something in `poll` claims a change that no view reads. `settle` and `frames` are the median CPU time and frame count from the end of a navigation step until the runtime rests; a pane swap should rest within a frame or two. For a per-commit view/layout/text/apply breakdown, set `RUNE_COMMIT_BUDGET_MS=1`. Compare builds with paired, alternating runs on a quiet machine, using the median.

The dev and test profiles share build artifacts. Most crates stay unoptimized. The root `Cargo.toml` uses level 2 for selected rendering, JSON, and timestamp dependencies, and level 1 for `cowork-desktop` because it compiles Rune's generic `Runtime<AppState>` code.

For repeated optimized builds on your machine, use the `release-fast` profile. It is `release` with incremental compilation, so rebuilds after a small edit are faster, but its build folder is about twice as large. Packaging and published builds keep using `release`. Measure performance with `release` too, because the generated code can differ.

```bash
cargo build --profile release-fast -p cowork-desktop -p cowork-server --bin cowork-desktop --bin cowork-server
```

## Module Ownership Layout

All product/session/tool logic lives in `crates/cowork-server` and `crates/cowork-harness`. Within `crates/cowork-desktop/`:

| Area                      | Owner       | Modules                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| ------------------------- | ----------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Shared core & integration | `architect` | `crates/cowork-desktop/Cargo.toml`, `crates/cowork-desktop/src/main.rs`, `crates/cowork-desktop/src/lib.rs`, `crates/cowork-desktop/src/actions.rs`, `crates/cowork-desktop/src/router.rs`, `crates/cowork-desktop/src/shortcuts.rs`, `crates/cowork-desktop/src/state/`, `crates/cowork-desktop/src/theme.rs`, `crates/cowork-desktop/src/ws.rs`, `crates/cowork-desktop/tests/e2e_roundtrip.rs`                                                                                                                                                                                                                                                                                                                                       |
| Base UI primitives        | `architect` | `crates/cowork-desktop/src/views/base/` — Claude-style surfaces (popover / menu card, dialog sheet, content card, soft well), menu rows + menu hosts (`anchored_menu`, `context_menu_at`) + search line, nav / list / setting rows, card heading and inset hairlines, buttons (incl. disclosure), filled fields (`FilledField`, `FilledInput`, `filled_text_area`, `SelectTrigger`, `filled_select`), toggles, badges and monogram tiles, notices (`Banner`, `Callout`), empty state, pane header, tile card, the activity-trace primitives (`TraceSummary`, `trace_card`, `TraceStep`, `TraceNote`, command block, diffstat, working dots), and the `primitives` gallery scene; views assemble from these instead of hand-rolling chrome |
| Chat views                | `chat`      | `crates/cowork-desktop/src/views/chat/` — landing, virtualized feed, markdown, activity/tool cards, approvals/questions, composer, attachments, agent run viewer                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| App shell & overlays      | `shell`     | `crates/cowork-desktop/src/views/shell/` — main/quick-chat/utility shells, top bar, sidebar, command palette, search, onboarding, toasts, task views, context inspector, inline preview                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| Settings                  | `settings`  | `crates/cowork-desktop/src/views/settings/` — settings shell and pages (`models`, `subagents`, `toolAccess`, `defaults`, `profileMemory`, `remoteAccess`, `backup`, `chats`, `usage`, `privacyTelemetry`, `desktop`, `updates`, `experiments`, `diagnostics`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| Native host integration   | `native`    | `crates/cowork-desktop/src/native/` — sidecar lifecycle, state persistence (including legacy desktop state migration), path/root security, redacting local logs, file explorer/watcher/preview, OS dialogs, menus, tray/global shortcut, notifications, diagnostics, remote access, `rune-update` auto-updater                                                                                                                                                                                                                                                                                                                                                                                                                            |

## Packaging & releases

Native desktop installers are built with `cargo-packager` (`0.11.8`), without putting packaging metadata in `crates/cowork-desktop/Cargo.toml`. Self-update payloads and the signed update feed are produced by [`crates/cowork-release`](../cowork-release) for Anomaly's `rune-update`.

- **Local unsigned macOS build** (creates `.app`, `.dmg`, the `.app.tar.zst` update payload, legacy `-mac.zip`, and `updater-fragment-<platformKey>.json` under `target/rune-package/<platformKey>/out/`):

  ```bash
  bun run desktop:rune:package -- --unsigned
  ```
- **Packaging inputs**: [`crates/cowork-desktop/packaging/Packager.toml`](packaging/Packager.toml) (authoritative version source, shared identity `com.cowork.desktop`, product `Cowork`, min macOS `12.0`), `entitlements.mac.plist`, Windows NSIS template [`packaging/nsis/installer.nsi`](packaging/nsis/installer.nsi), and icons under `packaging/icons/`. Runtime staging pulls `dist/{prompts,config,skills,workflows}`, the target `cowork-server` sidecar + `cowork-server-manifest.json`, and `tray/icon.{png,ico}`. Windows sandboxing runs in-process via Microsoft Execution Containers (`mxc-sdk`), so no separate helper binaries or hash manifests are bundled.
- **Release pipeline**: [`.github/workflows/desktop-rune-release.yml`](../../.github/workflows/desktop-rune-release.yml) builds all 6 targets (`macos-{aarch64,x86_64}`, `windows-{x86_64,aarch64}`, `linux-{x86_64,aarch64}`) on `v*` or `desktop-rune-v*` tags (and `workflow_dispatch`). Each packaging job writes its update payloads and an `updater-fragment-<platformKey>.json`; the `assemble-candidate` job turns the fragments into one signed `latest.json` via [`scripts/assemble_rune_release.ts`](../../scripts/assemble_rune_release.ts) and `cowork-release manifest`, alongside lightweight legacy Electron → Rune auto-upgrade handoff feeds (`latest-mac.yml`, `latest.yml`, `latest-arm64.yml`, and macOS `Cowork_<ver>_<arm64|x64>-mac.zip`), then verifies both with `cowork-release verify` and SHA-512 checks. Non-desktop release workflows (`cowork-server-release.yml`) explicitly set `make_latest: "false"` so they cannot displace the desktop `Latest` release.
- **Trusted refs & GitHub Environment protection**: The `validate` job rejects signed or release-publishing `workflow_dispatch` runs unless dispatched from `refs/heads/main` or `refs/tags/*`. In addition, signed `package` and `assemble-candidate` runs and the `release` publishing job target the protected `release` GitHub Actions Environment (restricted to `main`, `v*`, and `desktop-rune-v*` tags), so signing secrets stored in `release` are inaccessible to untrusted branches even if a workflow file is modified.

### Self-updater (`rune-update`)

The app checks `https://github.com/mweinbach/agent-coworker/releases/latest/download/latest.json` (override at build time with `COWORK_UPDATER_FEED_URL`). That feed is a `rune-update` `schema: 1` manifest for app `cowork`, artifact `desktop`, channel `stable`; every target entry carries the payload's size, SHA-256, and an Ed25519 signature the app checks against the public key compiled in from `COWORK_UPDATER_PUBKEY`. The `sequence` is the release's publish time in Unix seconds.

| Target key                          | Payload                                                                                                                                                                                                             |
| ----------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `darwin-aarch64`, `darwin-x86_64`   | `Cowork_<version>_<aarch64\|x64>.app.tar.zst`: the codesigned `Cowork.app`, packed under a `Cowork.app/` root after codesigning                                                                                     |
| `windows-x86_64`, `windows-aarch64` | `Cowork_<version>_<x64\|arm64>.tar.zst`: the NSIS install-directory layout (`cowork-desktop.exe` plus `dist/`, `binaries/`, `tray/`) at the archive root; the `-setup.exe` installer still ships for first installs |
| `linux-<x86_64\|aarch64>-appimage`  | `Cowork_<version>_<x86_64\|aarch64>.AppImage`                                                                                                                                                                       |
| `linux-<x86_64\|aarch64>-deb`       | `Cowork_<version>_<amd64\|arm64>.deb` (offered as a download)                                                                                                                                                       |

One-time key setup:

```bash
cargo run -p cowork-release -- keygen
```

Store `secretKey` as the repository secret `COWORK_UPDATER_SIGNING_KEY` and `publicKey` as the repository variable `COWORK_UPDATER_PUBKEY`. Only the release assembly step reads the secret; packaging needs just the public key. Rotating the key means shipping a build that trusts the new public key before signing a feed with it.

Local checks: `bun scripts/assemble_rune_release.ts assemble --artifacts-dir <dir> --out-dir <dir> --version <v> --tag v<v>` writes an unsigned `latest.json` when `COWORK_UPDATER_SIGNING_KEY` is unset (clients reject it), and `bun scripts/assemble_rune_release.ts verify --dir <dir> --version <v> --tag v<v> --public-key <base64>` verifies a signed one. Both use `COWORK_RELEASE_BIN` when set and otherwise build `cowork-release` with Cargo.

### CI Secrets & Variables

- **Updater feed (`rune-update`, Ed25519)** — generate keypairs with `cargo run -p cowork-release -- keygen` (legacy Minisign keys are rejected up front during `validate` and packaging):
  - `vars.COWORK_UPDATER_PUBKEY`: base64 32-byte Ed25519 public key compiled into `cowork-desktop`.
  - `secrets.COWORK_UPDATER_SIGNING_KEY`: base64 Ed25519 signing key; used only by the `assemble-candidate` job to sign `latest.json`, which also checks that it matches `vars.COWORK_UPDATER_PUBKEY`.
- **macOS signing & Apple notarization** (required when `require_sign=true` or promoting `Latest`):
  - `secrets.APPLE_CERTIFICATE` (or `CSC_LINK`) + `secrets.APPLE_CERTIFICATE_PASSWORD` (or `CSC_KEY_PASSWORD`), and optional `secrets.APPLE_SIGNING_IDENTITY`.
  - App Store Connect API key: `secrets.APPLE_API_KEY` (Key ID, or PEM key content when paired with `secrets.APPLE_API_KEY_ID`) + `secrets.APPLE_API_ISSUER` (or `APPLE_API_KEY_ISSUER`) + `APPLE_API_KEY_PATH` when passed via path; or Apple ID fallback (`secrets.APPLE_ID`, `secrets.APPLE_PASSWORD` / `APPLE_APP_SPECIFIC_PASSWORD`, `secrets.APPLE_TEAM_ID`).
- **Windows Authenticode** (applied automatically on signed runs whenever credentials are configured; otherwise warns and continues while still enforcing `rune-update` signing unless `require_windows_sign=true` / `--require-windows-sign` is passed):
  - `secrets.WIN_CSC_LINK` + `secrets.WIN_CSC_KEY_PASSWORD` (PFX base64/path + password), or `secrets.WINDOWS_CERTIFICATE_THUMBPRINT`, or `secrets.WINDOWS_SIGN_COMMAND` (`CARGO_PACKAGER_WINDOWS_SIGN_COMMAND`).
- **Optional build-time telemetry (`vars`)**:
  - `COWORK_SENTRY_DSN`, `COWORK_SENTRY_ENVIRONMENT`, `COWORK_POSTHOG_KEY`, `COWORK_POSTHOG_HOST`, `COWORK_POSTHOG_ENVIRONMENT`. (`LANGFUSE_BASE_URL`, `LANGFUSE_PUBLIC_KEY`, and `LANGFUSE_SECRET_KEY` are server/runtime-only environment variables and are not injected by the desktop release workflow.)
