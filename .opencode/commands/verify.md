---
description: Run the canonical pre-commit verification lane from AGENTS.md
---
Run the canonical pre-commit verification lane from AGENTS.md for the current change.

Scope hint (optional): $ARGUMENTS

Run all seven checks and record each result instead of stopping at the first failure:

1. `cargo test --workspace`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo fmt --all -- --check`
4. `bun run test`
5. `bun run typecheck`
6. `bun run check`
7. `bun run docs:check`

Use the project commands exactly as written (no bare `bun test`). The Rust and Bun suites can exceed the default two-minute shell timeout, so run them in the background or with a longer timeout and wait for them to finish.

Fix only failures caused by the change under review, then re-run only the affected checks; results from an unchanged slice do not need repeating. Finish with a table of every check and its status, plus any unresolved failures.
