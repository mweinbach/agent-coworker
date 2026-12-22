//! Consolidated `cowork-desktop` integration test binary.
//!
//! `e2e_roundtrip.rs` stays standalone in `tests/` because CI invokes it directly via
//! `--test e2e_roundtrip` and it mutates process-wide environment variables.

mod bridge_profile_continuity;
mod chat_parity_tests;
mod preview_tests;
mod ui_architecture_invariants;
