//! The Blood port (`blood/agent_releases`) must do the same as this file with the same input.
//!
//! `tests/fixtures/interop/codex_releases.json` holds inputs and what Rust makes of them, and
//! `blood/agent_releases/src/interop_tests.blood` goes through it. `shared.rs` says how to write it again.

use serde_json::{Value, json};

use super::*;
use crate::blood_interop_shared::{Dice, check_fixture};

#[test]
fn blood_codex_release_cases_are_up_to_date() {
    check_fixture("codex_releases", &[("versions", versions())]);
}

fn versions() -> Value {
    let mut inputs: Vec<String> = [
        "codex-cli 0.178.0\n",
        "codex-cli 0.178.0-alpha.5",
        "codex v0.160.2+abc",
        "codex rust-v0.160.2",
        "codex 1.2.3-beta_1",
        "codex 1.2.3-+x",
        "Codex\u{a0}1.2.3.",
        "codex (1.2.3)",
        "codex 1.2 1.2.3.4 5.6.7,",
        "codex",
        "some-other-tool 1.2.3",
        "2026.12.1 macos-arm64",
    ]
    .map(str::to_owned)
    .to_vec();
    let parts = [
        "codex",
        "codex ",
        "Codex-CLI ",
        " ",
        "\n",
        "1.2.3",
        "10.0.20",
        "0.1",
        "1",
        ".",
        ".",
        "-",
        "+",
        "alpha.5",
        "beta",
        "_",
        "v",
        "rust-v",
        ")",
        "(",
        ",",
        "é",
        "99999999999999999999.1.1",
    ];
    let mut dice = Dice(5);
    for _ in 0..300 {
        let count = dice.roll(9);
        inputs.push((0..count).map(|_| *dice.pick(&parts)).collect());
    }
    inputs
        .iter()
        .map(|s| json!({"printed": s, "version": parse_codex_version(s)}))
        .collect()
}
