# agent-coworker

Local-first AI coworker: Rust harness and JSON-RPC WebSocket server (`crates/`), native Rune desktop app (`crates/cowork-desktop/`), CLI (`crates/cowork-cli/`), and shared TS schemas (`src/shared/`).

Product logic lives in the Rust harness/server (`crates/`), exposed via JSON-RPC (`crates/cowork-protocol/`, documented in `docs/websocket-protocol.md`).

- **Blood port:** `blood/` is an in-progress port of the Rust code. Rust in `crates/` is what ships, so make product changes there. Order of work: [docs/blood-port.md](docs/blood-port.md). Nothing is pinned: run `blood/update.sh` before you start, to get the latest compiler and psychoscript. Checks, from `blood/`: `./check.sh` (runs `blood check --all-errors`, plus `blood lint` and `blood test` scoped to first-party packages via `./packages.sh` so `vendor/` and `pkg/` stay out). For fast local iteration, pass `--pkg <name>` (repeatable) or `--changed [base]` (with `--direct` to skip transitive reverse-deps) — avoid bare `blood test <dir>/`, `<pkg>/src/lib.blood`, or `--all-reaching`, which compile every reverse-dep, and run one `blood test` command at a time.
- **Deprecated:** Durable Task mode (`tasks` feature flag, `task/*` routes, `cowork_harness::tasks`, `cowork_tools::task_tools`, and Tasks UI in `crates/cowork-desktop/src/views/shell/tasks.rs`) is deprecated and off by default. Do not build new features on top of it.

## Commands

- Desktop: `bun run start` (or `bun run dev` for hot reload; pass `-- --mode restart` on Windows), or build once with `cargo build --workspace --bin cowork-server --bin cowork-desktop && ./target/debug/cowork-desktop` (`--workspace` matches `cargo test --workspace` feature unification, including `cowork-release`)
- Desktop verification: headless scenes (`cargo run --quiet -p cowork-desktop --bin cowork-desktop -- --list-scenes`, `--scene <name> --snap <png> --tree <json>`), UI perf (`cargo bench -p cowork-desktop --bench ui_perf`), live Rune CLI/MCP (`bun run rune:install`, `bun run rune:check`, `bun run start:inspect` paired with the `rune-inspect` MCP server in `opencode.jsonc`), and details in [crates/cowork-desktop/README.md](crates/cowork-desktop/README.md) (see `.agents/skills/rune-desktop/SKILL.md`)
- Rust checks: `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`
- TS/docs checks: `bun run test` (project runner; do not use bare `bun test` on macOS), `bun run typecheck`, `bun run check`, `bun run docs:check`, `bun run knip`
