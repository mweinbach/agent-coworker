# Cowork Native Desktop (`crates/cowork-desktop`)

Native Rust desktop client for Cowork built on [Rune](https://github.com/anomalyco/rune). It is Cowork's sole desktop UI, implemented as a thin client that spawns and communicates with a per-workspace `cowork-server` sidecar over typed JSON-RPC WebSockets (`crates/cowork-protocol`).

## Running

Run directly with Cargo (no Bun or Node install required):

```bash
cargo build -p cowork-server --bin cowork-server
cargo run -p cowork-desktop --bin cowork-desktop
```

Or from the repository root via Bun (`bun run start` and `bun run desktop:rune` both build `cowork-server` and launch `cowork-desktop`, forwarding any extra arguments after `--`):

```bash
bun run start
bun run start -- --scene chat-demo --theme dark
```

Relevant environment overrides:

- `COWORK_DESKTOP_SIDECAR_PATH` — explicit path to a prebuilt `cowork-server` binary (by default, dev builds resolve `target/debug/cowork-server` or `target/release/cowork-server`)
- `COWORK_DESKTOP_USER_DATA_DIR` — isolated user-data directory for dev/test runs (`state.json`, `logs/`, `diagnostics/`)
- `COWORK_DISABLE_RUNTIME=1` / `COWORK_RUNTIME_ALLOW_NETWORK=0` — disable managed runtime downloads in offline or mock-provider runs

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
- `chat-demo` — populated thread with markdown, an activity trace (reasoning, reads incl. an image, a command with output, a failed step, edits and new files with diffstats, a subagent) split by interim assistant notes, citations, and pending approval. `COWORK_SCENE_TRACE=collapsed|expanded|step|image|edit|live|agent` sets the trace's state (every group shut; the first group open; its command open; the image read open; the edit group and its diff open; a running group of two subagents; that plus the subagent detail view) and drops the tall generative-UI reply so the trace fits one tall snapshot (`--size 1100x2000`). `COWORK_SCENE_POPUP=model|effort` opens a composer popover; `COWORK_SCENE_SHELL_OVERLAY=palette|search|confirm|thread-menu` forces a shell overlay open (command palette, sidebar search, external-link confirmation, the first chat's context menu)
- `thread-window` — a focused chat in its popout shell.
- `quick-chat` — compact Quick Chat shell (`WindowMode::QuickChat`)
- `utility` — compact Menu Bar Utility shell (`WindowMode::Utility`)
- `tasks` — Tasks view landing (with the `tasks` feature flag on)
- `primitives` — gallery of every `views/base` primitive in its states (nav rows, menus with search line and disclosure row, the activity trace, the settings sheet with setting rows (badge, meta line, leading tile) and list rows, tone banners, buttons, fields (filled, search, configured input, text area, select triggers, kit select, disclosure button), switches, badges (status, glyph status, monogram tile), pane header + empty state, stacked / inline callouts, tile cards and card internals); reachable only via `--scene primitives`

Common headless checks:

```bash
cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene chat-demo --theme dark --chrome --snap /tmp/cowork-chat.png
cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene settings --size 1280x820 --tree /tmp/cowork-settings.json
cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene primitives --theme light --size 1680x1240 --snap /tmp/cowork-primitives.png
COWORK_SCENE_TRACE=step cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene chat-demo --theme light --chrome --size 1100x2000 --snap /tmp/cowork-trace-step.png
COWORK_SCENE_POPUP=model cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene chat-demo --chrome --size 1280x820 --snap /tmp/cowork-model-picker.png
COWORK_SCENE_SHELL_OVERLAY=palette cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene chat-demo --chrome --size 1280x820 --snap /tmp/cowork-palette.png
COWORK_SCENE_SEED=1 COWORK_SCENE_SETTINGS_PAGE=models cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene settings --chrome --size 1280x820 --snap /tmp/cowork-settings-models.png
```

Run crate tests and the live `cowork-server` end-to-end roundtrip test:

```bash
cargo test -p cowork-desktop
cargo build -p cowork-server --bin cowork-server && cargo test -p cowork-desktop --test e2e_roundtrip -- --ignored
```

### UI performance harness

`benches/ui_perf.rs` drives the Main window's real `view`, `poll`, and `on_key` in a headless Rune runtime over a realistic multi-workspace fixture (6 workspaces, 60 threads, two with 400 mixed markdown/code/table/KaTeX/diff items, 12 providers / 84 models, 40 skills, 100-entry explorer, Canvas, Spreadsheet, and Presentation previews). It reports per-step CPU frame time (and optional offscreen GPU render time with `--gpu`), p95/p99/max, frames exceeding 8.33 ms (120 Hz) and 16.67 ms (60 Hz), commits/step, layout nodes, and paint instances across 17 scenarios (`open_thread`, `switch_thread`, `streaming`, `typing`, `scroll`, `settings`, `resize`, `idle`, `streaming_burst`, `sidebar_toggle`, `inspector_toggle`, `resize_breakpoints`, `typing_while_streaming`, `scroll_full_history`, `overlays`, `canvas_and_previews`, `idle_with_bg_activity`).

```bash
cargo bench -p cowork-desktop --bench ui_perf                         # optimized, all scenarios
cargo bench -p cowork-desktop --bench ui_perf -- --gpu --check        # include GPU pass + 60/120Hz gates
cargo bench -p cowork-desktop --bench ui_perf -- typing scroll        # a subset
cargo bench -p cowork-desktop --bench ui_perf -- --items 600 --json /tmp/ui-perf.json
cargo bench --profile dev -p cowork-desktop --bench ui_perf           # the `cargo run` profile
```

`idle` and `idle_with_bg_activity` should report zero commits. If either reports more, something in `poll` claims a change that no view reads. `settle` and `frames` are the median CPU time and frame count from the end of a navigation step until the runtime rests; a pane swap should rest within a frame or two. For a per-commit view/layout/text/apply breakdown, set `RUNE_COMMIT_BUDGET_MS=1`. Compare builds with paired, alternating runs on a quiet machine, using the median.

The dev profile (`cargo run`, `bun run desktop:rune`) builds dependencies at `opt-level = 3` and `cowork-desktop` itself at `opt-level = 1` (root `Cargo.toml`) because generic `rune::Runtime<AppState>` frame/diff/layout code monomorphizes into `cowork-desktop`; all other workspace crates and `[profile.test]` remain at `opt-level = 0` for fast incremental rebuilds and testing.

## Module Ownership Layout

All product/session/tool logic lives in `crates/cowork-server` and `crates/cowork-harness`. Within `crates/cowork-desktop/`:

| Area | Owner | Modules |
| --- | --- | --- |
| Shared core & integration | `architect` | `crates/cowork-desktop/Cargo.toml`, `crates/cowork-desktop/src/main.rs`, `crates/cowork-desktop/src/lib.rs`, `crates/cowork-desktop/src/actions.rs`, `crates/cowork-desktop/src/router.rs`, `crates/cowork-desktop/src/shortcuts.rs`, `crates/cowork-desktop/src/state.rs`, `crates/cowork-desktop/src/theme.rs`, `crates/cowork-desktop/src/ws.rs`, `crates/cowork-desktop/tests/e2e_roundtrip.rs` |
| Base UI primitives | `architect` | `crates/cowork-desktop/src/views/base/` — Claude-style surfaces (popover / menu card, dialog sheet, content card, soft well), menu rows + menu hosts (`anchored_menu`, `context_menu_at`) + search line, nav / list / setting rows, card heading and inset hairlines, buttons (incl. disclosure), filled fields (`FilledField`, `FilledInput`, `filled_text_area`, `SelectTrigger`, `filled_select`), toggles, badges and monogram tiles, notices (`Banner`, `Callout`), empty state, pane header, tile card, the activity-trace primitives (`TraceSummary`, `trace_card`, `TraceStep`, `TraceNote`, command block, diffstat, working dots), and the `primitives` gallery scene; views assemble from these instead of hand-rolling chrome |
| Chat views | `chat` | `crates/cowork-desktop/src/views/chat/` — landing, virtualized feed, markdown, activity/tool cards, approvals/questions, composer, attachments, agent run viewer |
| App shell & overlays | `shell` | `crates/cowork-desktop/src/views/shell/` — main/quick-chat/utility shells, top bar, sidebar, command palette, search, onboarding, toasts, task views, context inspector, inline preview |
| Settings | `settings` | `crates/cowork-desktop/src/views/settings/` — settings shell and pages (`models`, `subagents`, `toolAccess`, `defaults`, `profileMemory`, `remoteAccess`, `backup`, `chats`, `usage`, `privacyTelemetry`, `desktop`, `updates`, `experiments`, `diagnostics`) |
| Native host integration | `native` | `crates/cowork-desktop/src/native/` — sidecar lifecycle, state persistence (including legacy desktop state migration), path/root security, redacting local logs, file explorer/watcher/preview, OS dialogs, menus, tray/global shortcut, notifications, diagnostics, remote access, Minisign auto-updater |

## Packaging & releases

Native desktop installers, signed archives, and updater feeds are built with `cargo-packager` (`0.11.8`), without putting packaging metadata in `crates/cowork-desktop/Cargo.toml`.

- **Local unsigned macOS build** (creates `.app`, `.dmg`, `-mac.zip`, and `.app.tar.gz` under `target/rune-package/<platformKey>/out/`):
  ```bash
  bun run desktop:rune:package -- --unsigned
  ```
- **Packaging inputs**: [`crates/cowork-desktop/packaging/Packager.toml`](packaging/Packager.toml) (authoritative version source, shared identity `com.cowork.desktop`, product `Cowork`, min macOS `12.0`), `entitlements.mac.plist`, migration-aware Windows NSIS template [`packaging/nsis/installer.nsi`](packaging/nsis/installer.nsi), and icons under `packaging/icons/`. Runtime staging pulls `dist/{prompts,config,skills,workflows}`, the target `cowork-server` sidecar + `cowork-server-manifest.json`, and `tray/icon.{png,ico}`. Windows sandboxing runs in-process via Microsoft Execution Containers (`mxc-sdk`), so no separate helper binaries or hash manifests are bundled.
- **Release pipeline**: [`.github/workflows/desktop-rune-release.yml`](../../.github/workflows/desktop-rune-release.yml) builds all 6 targets (`macos-{aarch64,x86_64}`, `windows-{x86_64,aarch64}`, `linux-{x86_64,aarch64}`) on `v*` or `desktop-rune-v*` tags (and `workflow_dispatch`), Minisign-signs updater payloads, assembles both the native `latest.json` feed and legacy updater compatibility metadata via [`scripts/assemble_rune_release.ts`](../../scripts/assemble_rune_release.ts), and gates promotion on non-publishing native `verify-upgrade` runs across `macos-15`, `windows-latest`, and `windows-11-arm`.
- **Legacy Electron -> Rune updater bridge**:
  - **macOS (`arm64`, `x64`)**: publishes `latest-mac.yml` alongside signed, notarized `Cowork_<ver>_arm64-mac.zip` and `Cowork_<ver>_x64-mac.zip` (`CFBundleIdentifier=com.cowork.desktop`, `CFBundleExecutable=Cowork`) via [`scripts/legacy_mac_updater.ts`](../../scripts/legacy_mac_updater.ts). Existing packaged clients discover the update on `releases/latest` and switch in place when the user clicks **Restart and Install**.
  - **Windows (`x64`, `arm64`)**: publishes `latest.yml` and `latest-arm64.yml` pointing to Authenticode-signed migration-aware NSIS installers (`scripts/legacy_windows_updater.ts`, `crates/cowork-desktop/packaging/nsis/installer.nsi`) that adopt the existing install location/scope, preserve user data and shortcuts, maintain a single uninstall registration, and relaunch Rune once non-elevated.
  - **Late users & follow-up updates**: every non-prerelease `Latest` release during the bridge window publishes both the legacy channel metadata/assets and Rune's Minisign-signed `latest.json` feed. After the first handoff, Rune updates itself natively via `latest.json`. Non-desktop release workflows (`cowork-server-release.yml`) explicitly set `make_latest: "false"` so they cannot displace the desktop `Latest` release.
  - **Linux**: native `x86_64` and `aarch64` Rune packaging (`.AppImage` / `.deb`) remains supported directly, with no legacy Electron auto-upgrade bridge claimed.

### CI Secrets & Variables

- **Updater feed (Minisign)**:
  - `vars.COWORK_UPDATER_PUBKEY`: Minisign public key compiled into `cowork-desktop` (`COWORK_UPDATER_PUBKEY` / `CARGO_PACKAGER_SIGN_PUBLIC_KEY`).
  - `secrets.CARGO_PACKAGER_SIGN_PRIVATE_KEY`: Minisign private key used to sign `.app.tar.gz`, `*-setup.exe`, and `*.AppImage` updater payloads.
  - `secrets.CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD`: Password for encrypted Minisign private keys (optional).
- **macOS signing & Apple notarization**:
  - `secrets.APPLE_CERTIFICATE` (or `CSC_LINK`) + `secrets.APPLE_CERTIFICATE_PASSWORD` (or `CSC_KEY_PASSWORD`), and optional `secrets.APPLE_SIGNING_IDENTITY`.
  - App Store Connect API key: `secrets.APPLE_API_KEY` (Key ID, or PEM key content when paired with `secrets.APPLE_API_KEY_ID`) + `secrets.APPLE_API_ISSUER` (or `APPLE_API_KEY_ISSUER`) + `APPLE_API_KEY_PATH` when passed via path; or Apple ID fallback (`secrets.APPLE_ID`, `secrets.APPLE_PASSWORD` / `APPLE_APP_SPECIFIC_PASSWORD`, `secrets.APPLE_TEAM_ID`).
- **Windows Authenticode**:
  - `secrets.WIN_CSC_LINK` + `secrets.WIN_CSC_KEY_PASSWORD` (PFX base64/path + password), or `secrets.WINDOWS_CERTIFICATE_THUMBPRINT`, or `secrets.WINDOWS_SIGN_COMMAND` (`CARGO_PACKAGER_WINDOWS_SIGN_COMMAND`).
- **Optional build-time telemetry (`vars`)**:
  - `COWORK_SENTRY_DSN`, `COWORK_SENTRY_ENVIRONMENT`, `COWORK_POSTHOG_KEY`, `COWORK_POSTHOG_HOST`, `COWORK_POSTHOG_ENVIRONMENT`.
