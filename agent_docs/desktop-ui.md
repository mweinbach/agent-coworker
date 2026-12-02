# Desktop UI (Native Rune)

Load this file when working in `crates/cowork-desktop/`.

## Key files

| Concern | Location |
|---|---|
| Entrypoint & scene registry | `crates/cowork-desktop/src/lib.rs`, `crates/cowork-desktop/src/main.rs` |
| Theme tokens & platform chrome | `crates/cowork-desktop/src/theme.rs`, `crates/cowork-desktop/src/native/window_chrome.rs` |
| Shared base primitives (`surfaces`, `menu` + menu hosts, `nav`, `buttons`, `fields`, `toggles`, `badges`, `notices`, `trailing`, `rows`, `panes`, `trace`; gallery scene `primitives`) | `crates/cowork-desktop/src/views/base/` (re-exported from `views/base/mod.rs`) |
| App state & action dispatch | `crates/cowork-desktop/src/state.rs`, `crates/cowork-desktop/src/actions.rs` |
| Navigation & settings router | `crates/cowork-desktop/src/router.rs` |
| Reconnecting WS JSON-RPC client | `crates/cowork-desktop/src/ws.rs` |
| Sidecar & server lifecycle | `crates/cowork-desktop/src/native/sidecar.rs`, `crates/cowork-desktop/src/native/server_manager.rs` |
| Workspace/thread persistence & legacy import | `crates/cowork-desktop/src/native/persistence.rs` |
| Native host security & path confinement | `crates/cowork-desktop/src/native/security.rs`, `crates/cowork-desktop/src/native/path_boundary.rs` |
| Chat views & composer | `crates/cowork-desktop/src/views/chat/` |
| Shell, sidebar, top bar, overlays | `crates/cowork-desktop/src/views/shell/` |
| Settings pages & primitives | `crates/cowork-desktop/src/views/settings/` |
| Packaging & release bridge | `crates/cowork-desktop/packaging/Packager.toml`, `scripts/desktop_rune_package.ts` |

## Architecture & thin-client rule

- Keep `crates/cowork-desktop` thin. Product logic, session state, tools, approvals, and persistence of canonical session data belong in `crates/cowork-server` and `crates/cowork-harness`, exposed over typed JSON-RPC (`crates/cowork-protocol`).
- Desktop-only host concerns (window chrome, menus, tray/quick-chat surfaces, OS dialogs, local state persistence, file explorer/watcher/preview, Minisign updater) live in `crates/cowork-desktop/src/native/`.
- Preserve existing desktop data migration (`crates/cowork-desktop/src/native/persistence.rs`) so upgrades from legacy packaged installs keep workspaces, threads, onboarding completion, and local transcripts intact.

## Running & verifying Rune UI changes

- Launch directly with Cargo (no Bun/JS install required):
  ```bash
  cargo build -p cowork-server --bin cowork-server
  cargo run -p cowork-desktop --bin cowork-desktop
  ```
- Or via root Bun shortcut: `bun run start` (alias: `bun run desktop:rune`).
- Inspect headless scenes (`default`, `light`, `dark`, `settings`, `chat`, `chat-demo`, `quick-chat`, `thread-window`, `utility`, `tasks`, `primitives`) using `--snap` and `--tree`. Always pair `--scene` with `--snap` or `--tree`; on its own it opens a real window. `COWORK_SCENE_SETTINGS_PAGE=<route segment>` shows another Settings page and `COWORK_SCENE_SEED=1` seeds the `chat-demo` workspace first (so workspace-gated pages such as Models, Subagents and Tool Access show populated lists), `COWORK_SCENE_POPUP=model|effort` opens the composer popovers in `chat-demo`, `COWORK_SCENE_COMPOSER_TEXT=<text>` types a draft into the composer of `chat`, `chat-demo` or `quick-chat` (a literal `\\n` makes a new line, so a multi-line draft shows the bar growing) and `COWORK_SCENE_COMPOSER_ATTACHMENT=1` adds a file attachment to that draft, `COWORK_SCENE_SHELL_OVERLAY=palette|search|confirm|thread-menu` forces a shell overlay open (command palette, sidebar search, external-link confirmation, a chat's context menu); `COWORK_SCENE_THREAD_MENU_PANEL=projects|sections` opens either chat-menu submenu, `COWORK_SCENE_TRACE=collapsed|expanded|step|image|edit|live|agent` puts the `chat-demo` activity trace in that state (groups shut / first group open / its command open / image read open / edit diff open / running subagents / subagent detail; use a tall `--size 1100x2000`), and `primitives` renders every `views/base` primitive in its states (render it in light and dark, e.g. `--size 1680x1240`, and compare against the Claude references):
  ```bash
  cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene chat-demo --theme dark --chrome --snap /tmp/cowork-chat.png
  cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene settings --size 1280x820 --tree /tmp/cowork-settings.json
  COWORK_SCENE_SETTINGS_PAGE=desktop cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene settings --snap /tmp/cowork-settings-desktop.png
  COWORK_SCENE_SEED=1 COWORK_SCENE_SETTINGS_PAGE=subagents cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene settings --chrome --size 1280x820 --snap /tmp/cowork-settings-subagents.png
  COWORK_SCENE_SHELL_OVERLAY=thread-menu cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene chat-demo --chrome --snap /tmp/cowork-thread-menu.png
  COWORK_SCENE_TRACE=live cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --scene chat-demo --chrome --size 1100x2000 --snap /tmp/cowork-trace-live.png
  ```
- Run crate unit tests, bridge profile continuity checks, and live sidecar roundtrip:
  ```bash
  cargo test -p cowork-desktop
  cargo build -p cowork-server --bin cowork-server && cargo test -p cowork-desktop --test e2e_roundtrip -- --ignored
  ```
- Run UI frame-time microbenchmarks (`crates/cowork-desktop/benches/ui_perf.rs`) on a quiet machine when changing view/layout hot paths.

## Desktop UI patterns

- The visual language follows the Claude desktop apps: warm neutrals (white canvas, warm-gray sidebar; warm charcoal in dark), one 14 pt UI text size (hierarchy from base / muted / faint ink and medium-weight headings, plus a serif display greeting), neutral gray washes for hover / selected / open (accent only for the one primary action, switches and checkboxes that are on, and focus rings), borderless *filled* secondary buttons, fields and select triggers (`ThemeTokens::fill_soft`), hairlines between groups, borderless soft badges, and opaque floating cards with soft wide shadows. Tokens and `rune_kit` metrics/elevations live in `theme.rs` (with named metrics in `theme::layout`), so kit controls pick most of it up automatically.
- **Views assemble from `views/base`; they do not hand-roll chrome.** Rows, menus, nav items, buttons, fields, toggles, badges, setting rows, list rows, empty states, pane headers, tile cards and floating surfaces come from `crate::views::base` (`NavRow`, `NavHeader`, `MenuRow`, `menu_card`, `anchored_menu` / `context_menu_at`, `menu_search` / `menu_search_input`, `secondary_button`, `disclosure_button`, `ToolbarButton`, `FilledField`, `FilledInput`, `filled_text_area`, `SelectTrigger`, `filled_select`, `SettingRow` (with `.meta` / `.leading`), `setting_group`, `hairline_separated`, `card_heading`, `soft_well`, `ListRow`, `status_badge` / `status_badge_with_icon` + `Tone`, `monogram_tile`, `Banner`, `Callout`, `EmptyState`, `PaneHeader`, `TileCard`, and the activity-trace pieces `TraceSummary` / `trace_card` / `TraceStep` / `TraceNote` / `command_block`, …). A kit control the base does not wrap goes through a base host rather than local chrome: a configured `TextInput` (secure, `on_key`, `on_change`) through `FilledInput` or `menu_search_input`, a `TextArea` through `filled_text_area`, a kit `Select` through `filled_select` (which also applies the popover motion), a popup menu through `anchored_menu` / `context_menu_at` (modal, window-fitted, Escape / outside-press dismissal, arrow-key focus; then `polish_pushed_popover`). Notices are keyed by `Tone`: an inline status line is a `Banner` (tone wash), a titled notice with actions is a `Callout` (outlined card; `.inline()` for a one-band bar, `.soft()` for the wash). Status words map through `chat::components::status_presentation` and render with `status_badge_for`. No literal colors, radii or row paddings in views; if a primitive is missing, add it to `views/base/` (with a `theme::layout` constant for any new metric) and show it in the `primitives` scene rather than building it locally. Pick buttons by role (`secondary_button`, `primary_button`, `ghost_button`, `danger_button`, `LinkButton`), never `ButtonVariant::Outline` (the kit draws it clear with a hairline ring, which tokens cannot change).

- Treat Settings as a full-window shell: its navigation replaces the chat sidebar and its page chrome replaces the thread top bar.
- When both a menu-bar/tray utility window and a quick chat window exist (`WindowMode::Utility` vs `WindowMode::QuickChat`), treat them as separate surfaces.
- For macOS menu bar and Windows tray features, verify the packaged app bundles and resolves the tray assets (`tray/icon.{png,ico}`) under unsigned host packaging (`bun run desktop:rune:package -- --unsigned`); dev-only checks are not enough.
- When both an installed app and a repo-local app bundle exist, verify the exact on-disk bundle path for the running process instead of trusting the shared app name or bundle ID.
- Chats use Claude's management menu on the row's `...` button and right-click: open in a new window, mark unread, pin, rename, add to project, move to section, archive, and delete, with `U/P/R/A/D` shortcuts while the menu is open. Project moves are sidebar membership only and must never change the chat's execution workspace or tool authority. A selected row shows the archive X at rest; the overflow button replaces it under the pointer.

- `WindowMode::Thread` renders one focused chat window bound to the sidebar's target thread. It shares the Main window's state and service channels; Main remains the only event drain and server owner. Closing the window hides it, and reopening the same chat reuses the retained window.

- For sidebar project new-chat affordances, open the new-chat landing with the clicked project preselected; do not immediately create a project draft unless the user explicitly asks for instant draft creation.
- Make sure all platform-specific desktop behavior is handled and tested explicitly across macOS, Windows, and Linux.
