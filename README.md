# Cowork

[![Ask DeepWiki](https://deepwiki.com/badge.svg)](https://deepwiki.com/mweinbach/agent-coworker)

Cowork is a local-first AI work app for people who want an agent that can sit next to a real project, understand the files on disk, run the right tools, remember the thread, and hand work back in a form you can inspect.

> **Active codebase:** Active development is on [Blood](https://github.com/anomalyco/blood) (`blood/`, run locally with `bun run dev`, published as `blood-dev-*` prereleases). The Rust workspace in `crates/` is legacy and no longer actively maintained.

It is built for everyday computer work, not just chat. Open a workspace, pick your model, connect the tools you trust, and ask Cowork to help you make progress: change code, inspect files, research a question, create a plan, spin up helper agents, or resume a previous thread when you come back later.

## What You Can Do

- **Work inside real folders.** Add a project or start a one-off chat, then let Cowork read, search, edit, and run commands in that workspace.
- **Keep conversations connected to work.** Threads are saved locally and can be resumed after restarts, so a project can keep its history instead of becoming a pile of throwaway chats.
- **Use the model you already prefer.** Cowork supports Google, OpenAI, Anthropic, Bedrock, Together, Fireworks, Fire Pass, MiniMax, NVIDIA, LM Studio, Baseten, OpenCode, Codex CLI, Claude SDK, and Antigravity ACP.
- **Bring in tools and apps.** Skills, plugins, MCP servers, web search, file tools, shell tools, and subagents are part of the product surface.
- **Delegate bigger jobs.** Ask Cowork to spawn focused helper agents for independent research, review, or implementation tasks.
- **Stay in control.** Risky tool actions go through approval flows and shell commands run in an OS sandbox — unless you explicitly opt into YOLO mode (`--yolo` or the workspace toggle), which skips every prompt and runs commands unsandboxed.
- **Use it from your desk or phone.** The desktop app is the main client, and the optional mobile app can pair directly to your desktop for remote access while the desktop app is running.
- **Build on the same core.** Desktop and CLI clients use WebSocket JSON-RPC. A paired phone accesses the same workspace server over pinned HTTPS.

## Product Tour

### Desktop App

The native Rust desktop app ([Rune](https://github.com/anomalyco/rune), `crates/cowork-desktop/`) is the easiest way to use Cowork day to day.

It includes:

- workspace picker and per-workspace settings
- guided onboarding for first setup
- provider connection flows and model selection
- chat threads with streaming markdown and resumable history
- quick chat and utility panels from the menu bar or system tray
- skills and plugin management
- MCP server setup, validation, auth, and enable/disable controls
- remote access settings for phone pairing
- settings for privacy, telemetry, updates, defaults, and developer options

Build the desktop app and its server together with Cargo so they share dependencies (no Bun or Node install required):

```bash
cargo build --workspace --bin cowork-server --bin cowork-desktop
./target/debug/cowork-desktop
```

If you use a custom Cargo target directory, adjust the executable path or use the Bun shortcut:

```bash
bun run start
```

In **Settings → Desktop → Optional features**, turn on the tools you want. Each starts off by default.

- **Tasks** adds a sidebar where you can start work from a brief, answer questions, and review versions of the files Cowork produces. Restart Cowork after changing this switch for open workspaces.
- **Canvas** opens supported text, Markdown, and source files directly in the editor beside chat. You can also choose **Edit** from a file preview when this setting is off. Save your changes or resolve a conflicting edit before switching documents.
- **Remote access** makes the pairing page available. To connect a phone, open **Settings → Remote access**, choose **Enable remote access**, and scan the QR code in Cowork Mobile. Grant **Conversations** to read chats and **Turns** to send messages. You can change or revoke access for each phone. See the [pairing guide](./docs/mobile-remote-access.md).

In the file explorer, open a Word document (.docx) or PowerPoint deck (.pptx) and choose **Edit**. You can also edit cells in .xlsx and .csv files, or preview images and PDFs. The [preview guide](./docs/harness/office-files.md) explains what you can edit in each format and how closely the preview matches the original.

See the [native desktop guide](./crates/cowork-desktop/README.md) for environment overrides, headless test scenes, and packaging.

### CLI

The CLI is a lighter interface for terminal-first work. It connects to the same server runtime and supports provider setup, model switching, session management, and workspace control.

```bash
cargo run -p cowork-cli --bin cowork
cargo run -p cowork-cli --bin cowork -- --dir /path/to/project
```

Or via Bun:

```bash
bun run cli
bun run cli -- --dir /path/to/project
```

Useful commands inside the REPL:

- `/connect <provider>` to sign in or save a key
- `/provider <name>` to switch providers
- `/model <id>` to switch models
- `/new` to start a new session
- `/resume <sessionId>` to continue previous work
- `/sessions` to list saved sessions
- `/tools` to see available tools
- `/cwd <path>` to change workspace

## Why Local-First Matters

Cowork keeps the product boundary on your machine:

- your workspace remains local
- sessions are stored in `~/.cowork/sessions.db`
- provider keys and MCP credentials live in local Cowork auth stores
- tool execution happens server-side in the selected workspace
- UIs render state and send typed requests instead of owning business logic

External services are contacted only through the providers, tools, MCP servers, and connectors you configure.

## Quickstart

### 1. Install

Prerequisites:

- [Rust](https://rustup.rs) (`rustc` / `cargo`, edition 2024) — sufficient to build and launch the native desktop app, CLI REPL, and `cowork-server` with no JavaScript install
- [Bun](https://bun.sh) — optional for native startup; required for packaging scripts, protocol/docs checks, and TypeScript client/black-box tests

```bash
git clone https://github.com/mweinbach/agent-coworker
cd agent-coworker

# Optional (packaging scripts, TS tests, docs checks):
bun install
```

### 2. Connect a Provider

You need at least one AI provider for live turns. Tests, docs checks, and basic app startup do not require provider credentials.

You can save provider auth from the desktop UI, use the CLI `/connect` flow, or set environment variables.

```bash
export OPENAI_API_KEY=...
cargo run -p cowork-cli --bin cowork
```

Then, inside the REPL:

```text
/connect codex-cli
```

Supported provider auth:

| Provider | Auth |
| --- | --- |
| Google | `GOOGLE_GENERATIVE_AI_API_KEY`, `GEMINI_API_KEY`, or `GOOGLE_API_KEY` |
| OpenAI | `OPENAI_API_KEY` |
| Anthropic | `ANTHROPIC_API_KEY` or `ANTHROPIC_OAUTH_TOKEN` |
| Bedrock | AWS default credentials, profile, explicit access keys, or Bedrock API key |
| Together | `TOGETHER_API_KEY` |
| Fireworks | `FIREWORKS_API_KEY` |
| Fire Pass | `FIREPASS_API_KEY` |
| MiniMax | `MINIMAX_API_KEY` |
| NVIDIA | `NVIDIA_API_KEY` |
| Baseten | `BASETEN_API_KEY` |
| LM Studio | local server, optional `LM_STUDIO_API_KEY`, optional `LM_STUDIO_BASE_URL` |
| OpenCode Go | `OPENCODE_GO_API_KEY` or `OPENCODE_API_KEY` |
| OpenCode Zen | `OPENCODE_ZEN_API_KEY` or `OPENCODE_API_KEY` |
| Codex CLI | Existing Codex sign-in or ChatGPT browser sign-in |
| Claude SDK | Existing Claude Code sign-in, `CLAUDE_CODE_OAUTH_TOKEN`, or `ANTHROPIC_API_KEY` |
| Antigravity ACP | Existing Antigravity CLI sign-in, `GEMINI_API_KEY`, `GOOGLE_API_KEY`, or Google Cloud application default credentials |

Cowork checks for existing sign-ins through installed clients during onboarding and provider refresh. The clients manage their own accounts. Cowork never imports their OAuth tokens. If you sign in or out while Cowork is open, select **Check again** on the provider card. A Cowork browser login, an explicit key or token, or configured Google Cloud ADC takes precedence over automatic detection.

Open **Settings → Models** to manage connections and check a model’s support for tool search and programmatic tool calls. When you have a saved OpenCode Go or Zen key, the other OpenCode provider offers to reuse it. Cowork stores saved provider credentials under `~/.cowork/auth/connections.json`.

### 3. Start Working

Native desktop (Cargo only — no JS required):

```bash
cargo build --workspace --bin cowork-server --bin cowork-desktop
./target/debug/cowork-desktop
```

Or via Bun:

```bash
bun run start
```

CLI:

```bash
cargo run -p cowork-cli --bin cowork -- --dir /path/to/project
# or: bun run cli -- --dir /path/to/project
```

Server only:

```bash
cargo run -p cowork-server --bin cowork-server -- --dir /path/to/project
# or: bun run serve -- --dir /path/to/project
# or: bun run serve -- --json
```

`bun run setup:runtime` builds `cowork-server` with Cargo when available (falling back to a staged or prebuilt server binary in `CARGO_TARGET_DIR`, or `COWORK_SETUP_RUNTIME_SERVER_BIN`).

Loopback JSON-RPC for native clients (`POST /rpc`):

```bash
bun run dev:rpc
bun run dev:rpc -- --dir /path/to/project
```

Then point a client at the printed RPC address (default `http://127.0.0.1:7337/rpc`) and send the printed token as the `X-Cowork-Browser-Token` header.

## Everyday Features

### Workspace-Aware Chat

Cowork works with project folders, not isolated prompts. The server can expose file reads, edits, search, shell commands, web research, and contextual skills to each turn.

Research is part of the normal harness: ask in chat, spawn helper agents, or run the bundled provider-agnostic `workflows/deep-research.ts` workflow. There is no separate Google Deep Research service, analyst UI, research database, or research-only protocol stack.

Built-in tool IDs include:

- `bash`
- `read`, `write`, `edit`
- `glob`, `grep`
- `webSearch`, `webFetch`
- `html_preview`, `html_render` — inspect (macOS offscreen `WKWebView` screenshot and height measurement) and embed self-contained HTML visuals, charts, and diagrams inline in chat (`WKWebView` on macOS, `WebView2` on Windows, open-in-browser fallback on Linux).
- `todoWrite`
- `spawnAgent`
- `skill`, `memory`

When persistent agent control is enabled, sessions can also expose tools for listing, messaging, waiting on, inspecting, resuming, and closing helper agents.

### Skills, Plugins, and MCP

Skills are instruction bundles rooted in `SKILL.md`. Cowork discovers them from:

1. `.cowork/skills` in the current workspace
2. `~/.cowork/skills`
3. built-in `skills/`

In **Settings → Tool Access**, browse marketplaces, inspect a skill’s instructions, check for updates, or import skills and plugins from Claude Code or Codex. Review what will be installed and choose the workspace or your library.

In **Settings → Profile & Memory**, enable **Skill improvement (Beta)** to queue maintenance after skill use. Choose a model and scope, exclude individual skills, inspect recent runs, and restore a skill from its backup. Advanced memory is a separate setting. When you enable it, the conversation menu’s **Generate memory from conversation** action uses the original workspace, even if you moved the chat to a different sidebar project.

MCP servers are configured in layers:

1. `.cowork/mcp-servers.json`
2. `~/.cowork/config/mcp-servers.json`
3. `config/mcp-servers.json`

MCP credentials are stored separately from config. See [docs/mcp-guide.md](./docs/mcp-guide.md) for setup details.

### Persistence and Recovery

Cowork stores session state locally so threads can survive restarts. Desktop transcript JSONL files are renderer cache; the canonical session store is `~/.cowork/sessions.db`.

Use **Settings → Chats** to preview local Codex, Claude Code, or Cowork history, select conversations, and map missing workspace folders before importing. Cowork skips duplicates.

Workspace backups are opt-in. **Settings → Backups** shows checkpoint history, changes between checkpoints, and actions to create, restore, or remove a checkpoint. Keep using Git for version history in Git workspaces.

See [docs/session-storage-architecture.md](./docs/session-storage-architecture.md) for the storage model.

## For Builders

Cowork is also an agent runtime you can build on.

The main design rule is simple: the server owns behavior; clients are thin.

```text
Desktop / CLI / Custom Client        Paired phone
                |                            |
        JSON-RPC over WebSocket       Pinned HTTPS
                |                            |
                v                            v
          Cowork workspace server runtime
 sessions | auth | MCP | persistence
 tools    | streaming | approvals
                |
                v
       model runtimes and tool execution
```

The JSON-RPC WebSocket protocol is documented in [docs/websocket-protocol.md](./docs/websocket-protocol.md). It covers provider auth, MCP management, session and thread control, file uploads, backup flows, subagents, streaming events, and observability.

Build a standalone native Rust server binary:

```bash
bun run build:server-binary
./dist/cowork-server --host 0.0.0.0 --port 7337
```

The server creates an access token each time it starts and requires it from every client. Use `--json` to read `browserAccessToken`, or set `COWORK_BROWSER_ACCESS_TOKEN`. The desktop app and the CLI do this by themselves.

## Development

Common commands:

```bash
bun run dev                 # hot-reload Blood desktop UI + auto-reload Blood cowork-server
bun run test                # run TS/client tests through the project runner (skips 8 server/CLI tests by default)
bun run typecheck           # typecheck root and packages/harness
bun run check               # Biome lint and format check
bun run docs:check          # verify docs/protocol consistency against the Blood-generated schema and versions.blood
bun run start               # (legacy) build sidecar and run native Rust Rune desktop app
bun run dev:rust            # (legacy) hot-reload Rust Rune desktop UI + Rust cowork-server
bun run desktop:rune        # (legacy) alias for bun run start
bun run cli                 # (legacy) run the Rust CLI REPL via cargo
bun run harness:run         # run harness scenarios against cowork-server in report-only mode
```

Mobile commands:

```bash
bun run app:mobile:dev
bun run app:mobile:ios
bun run app:mobile:android
bun run app:mobile:typecheck
```

Repository map:

| Path | Purpose |
| --- | --- |
| `crates/cowork-server/` | WebSocket server, JSON-RPC routes, session orchestration, mobile TLS |
| `crates/cowork-cli/` | CLI REPL and command parsing |
| `crates/cowork-desktop/` | Native Rust desktop app built on Rune (see `crates/cowork-desktop/README.md`) |
| `crates/cowork-providers/` | Provider catalog, auth, and model wire adapters |
| `crates/cowork-tools/` | Built-in server-side tools |
| `crates/cowork-harness/` | Agent turn loop, subagents, workflows, and session runtime |
| `crates/cowork-mcp/` | MCP config, auth, and client lifecycle |
| `crates/cowork-harness/src/extensions/` | Skill, plugin, and marketplace discovery |
| `blood/` | Active [Blood](https://github.com/anomalyco/blood) codebase (server, harness, desktop, CLI; see [blood/README.md](./blood/README.md) and [docs/blood-port.md](./docs/blood-port.md)) |
| `src/` | TypeScript client, shared contracts, model catalog, cost formatting, and platform helpers |
| `apps/mobile/` | Optional Expo mobile companion |
| `packages/harness/` | Developer harness scripts and validation |
| `config/` | Built-in defaults and provider model configs |
| `skills/` | Bundled skills |
| `prompts/` | System and subagent prompts |
| `docs/` | Protocol, architecture, storage, mobile, MCP, and harness docs |

More docs:

- [docs/architecture.md](./docs/architecture.md)
- [docs/websocket-protocol.md](./docs/websocket-protocol.md)
- [docs/custom-tools.md](./docs/custom-tools.md)
- [docs/bundling-guide.md](./docs/bundling-guide.md)
- [docs/workspace-context.md](./docs/workspace-context.md)
- [docs/harness/index.md](./docs/harness/index.md)
- [docs/harness/config.md](./docs/harness/config.md)
- [crates/cowork-desktop/README.md](./crates/cowork-desktop/README.md)

## Status

Cowork is actively developed. The core local-first runtime and WebSocket architecture are stable enough to build on, while desktop polish, mobile remote access, provider behavior, and plugin workflows continue to move quickly.

README claims should match the code. If a feature changes, update this document with the implementation.

## License

This project uses a custom source-available license in [LICENSE](./LICENSE).

Forks and modifications are allowed, but you must clearly credit the original project and identify your changes. Selling the project, a fork, or a derivative product/service requires prior permission from Max Weinbach.
