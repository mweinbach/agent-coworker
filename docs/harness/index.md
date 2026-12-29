# Harness Docs Index

This directory is the system-of-record for harness engineering in `agent-coworker`.

The harness has two complementary layers:

- the **fast inner loop** (`packages/harness/src/run_raw_agent_loops.ts`)
- the **real-boundary session layer** (the WebSocket server/session/runtime path)
- the **multi-CLI repo tooling eval** (`packages/harness/src/run_tooling_eval.ts`, documented in `packages/harness/evals/README.md`)

Harness context now lives in both worlds: it is persisted session state and also injected into runtime turns as structured task contract data.
Raw-loop strict mode now validates final contracts and artifacts instead of treating tool choreography alone as success.

Research is ordinary harness execution. Users can ask research questions in chat, promote well-scoped work into Task mode, spawn helper agents, or run the bundled provider-agnostic `workflows/deep-research.ts` workflow. There is no separate `ResearchService`, analyst tab, research database, or research-specific protocol path in the active architecture.

> **Deprecated:** Durable Task mode (`tasks` feature flag, `task/*` routes, `cowork_harness::tasks`, `cowork_tools::task_tools`, and `crates/cowork-desktop/src/views/shell/tasks.rs`) is deprecated and off by default. Do not build new features on top of it.

Project Task mode (deprecated) is also distinct from the legacy per-session harness context. It is an explicit user-selected mode beside chat, coordinated by `TaskCoordinator`, persisted as normalized task/work state, and projected into each task-owned session at turn time. Standard chat remains unchanged and task-owned sessions are filtered from normal chat listings. Material questions are durable task records: non-blocking questions carry provisional defaults while work continues, and blocking questions pause at a tool boundary then automatically resume or steer the primary task thread after the final answer. Task artifacts are stable logical outputs with immutable versions in `~/.cowork/artifacts`; the coordinator owns capture, acceptance, restore, focused revision threads, live-file conflict checks, and review-state transitions. The harness builds task artifact previews and comparisons. The desktop also provides a document viewer for workspace files.

- `config.md`: harness config precedence, environment variables, and config-file keys.
- `observability.md`: Langfuse-only telemetry wiring and runtime behavior.
- `reliability.md`: product reliability guarantees, failure boundaries, recovery invariants, and regression coverage.
- `ux-reliability-map.md`: bidirectional user-journey ownership, client-visible truth, and regression responsibilities.
- `context.md`: harness context schema and WebSocket interaction flow.
- `runbook.md`: operator guide for running harness scenarios and viewing artifacts.
- `tool-calling.md`: native Rust provider transports, Codex hybrid ownership, cross-platform `cowork-js-vm` (psychoscript + `oxc`) `codeMode`, and `deferredToolSearch`.

- [Office and PDF files](office-files.md) covers the desktop viewer and editors, the agent tools and skills, and how pages are drawn.

See also:

- `docs/sandbox.md` for the OS-level command sandbox (macOS/Linux/Windows) and escalate-on-failure.
- `docs/websocket-protocol.md` for the wire-level protocol contract.
- `docs/session-storage-architecture.md` for shared SQLite session and task persistence.
- [`crates/cowork-desktop/README.md`](../../crates/cowork-desktop/README.md) for running the native Rune desktop app, headless scenes, and module ownership.
- `packages/harness/src/run_raw_agent_loops.ts` for the harness runner implementation.
