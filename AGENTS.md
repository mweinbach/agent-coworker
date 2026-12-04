# agent-coworker

Local-first AI coworker: Rust harness and JSON-RPC WebSocket server (`crates/`), native Rune desktop app (`crates/cowork-desktop/`), CLI (`crates/cowork-cli/`), and shared TS schemas (`src/shared/`).

Product logic lives in the Rust harness/server (`crates/`), exposed via JSON-RPC (`crates/cowork-protocol/`, documented in `docs/websocket-protocol.md`).

## Commands

- Desktop: `bun run start` (or `cargo build -p cowork-server --bin cowork-server && cargo run -p cowork-desktop --bin cowork-desktop`)
- Rust checks: `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`
- TS/docs checks: `bun run test` (project runner; do not use bare `bun test` on macOS), `bun run typecheck`, `bun run check`, `bun run docs:check`, `bun run knip`
