//! The Blood port (`blood/model_catalog`) must read Codex's models as this file does.
//!
//! `tests/fixtures/interop/codex_models.json` holds entries of `model/list` and what Rust makes of them, and
//! `blood/model_catalog/src/interop_tests.blood` goes through it. `shared.rs` says how to write it again.
//! Rust also knows older names of the fields. Blood doesn't, so they aren't in here.

use super::*;
use crate::blood_interop_shared::{Dice, check_fixture};

#[test]
fn blood_codex_models_are_up_to_date() {
    let effort = |word: &str| json!({"reasoningEffort": word, "description": "x"});
    let choices = [
        ("id", vec![json!("gpt-5.4"), json!(" gpt-6 "), json!(" ")]),
        (
            "model",
            vec![json!("gpt-5.4"), json!("gpt-6-codex"), json!("")],
        ),
        ("displayName", vec![json!("GPT-5.4"), json!(" ")]),
        ("description", vec![json!("Fast."), json!("")]),
        ("isDefault", vec![json!(true), json!(false)]),
        (
            "inputModalities",
            vec![
                json!(["text", "image"]),
                json!(["text"]),
                json!(["Image"]),
                json!([]),
            ],
        ),
        (
            "supportedReasoningEfforts",
            vec![
                json!([effort("low"), effort("high"), effort("xhigh")]),
                json!([effort("medium"), effort("brand-new")]),
                json!([]),
            ],
        ),
        (
            "defaultReasoningEffort",
            vec![json!("medium"), json!("high"), json!("brand-new")],
        ),
    ];
    let mut dice = Dice(1);
    let cases: Value = (0..150)
        .map(|_| {
            let mut entry = json!({});
            for (key, values) in &choices {
                if dice.roll(4) > 0 {
                    entry[*key] = dice.pick(values).clone();
                }
            }
            json!({"entry": entry, "model": normalize_codex_model(&entry)})
        })
        .collect();
    check_fixture("codex_models", &[("models", cases)]);
}
