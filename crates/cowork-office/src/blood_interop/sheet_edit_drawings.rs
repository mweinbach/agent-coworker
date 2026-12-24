//! Fixtures for the drawings of `blood/sheet_edit`: charts, shapes and pictures among other changes.
//!
//! They work as those of [`super::sheet_edit`], with its workbooks. `cases.json` is written by hand,
//! and `random.json` by the random tests of the Blood package. Set `COWORK_DRAWING_DETAIL` to a
//! folder to get what the random lists made as texts.

use serde_json::{Value as Json, json};

use super::expect;
use super::sheet_edit::{cases_in, hash, kept_book, lines, result_texts, results};

const AREA: &str = "sheet_edit_drawings";

fn check(name: &str) {
    let all: Vec<Json> = cases_in(AREA, "cases.json")
        .iter()
        .filter(|c| c.0 == name)
        .map(|(_, calls)| json!(results(kept_book(name), calls)))
        .collect();
    assert!(!all.is_empty());
    expect(AREA, &format!("made_{name}.json"), lines(&all));
}

#[test]
fn drawings_of_a_budget_change() {
    check("budget");
}

#[test]
fn drawings_of_a_workbook_with_a_bit_of_everything_change() {
    check("full");
}

#[test]
fn random_lists_change_drawings() {
    let all = cases_in(AREA, "random.json");
    let folder = std::env::var_os("COWORK_DRAWING_DETAIL").map(std::path::PathBuf::from);
    let mut made = Vec::new();
    for (i, (name, calls)) in all.iter().enumerate() {
        let texts = result_texts(kept_book(name), calls);
        if let Some(folder) = &folder {
            for (c, text) in texts.iter().enumerate() {
                std::fs::write(folder.join(format!("{i}-{c}.txt")), text).unwrap();
            }
        }
        let hashes: Vec<String> = texts.iter().map(|t| hash(t.as_bytes())).collect();
        made.push(json!(hashes));
    }
    expect(AREA, "made_random.json", lines(&made));
}
