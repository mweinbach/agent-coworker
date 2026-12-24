//! Fixtures for the operation `change_macros` of `blood/sheet_edit`.
//!
//! They work as those of [`super::sheet_edit`]. `macros.xlsm` has a project with a signature, and
//! `ready.xlsm` can get one. What is in the project afterwards is compared by those of
//! [`super::vba_projects`], so only that it changed is kept.

use serde_json::{Value as Json, json};

use super::expect;
use super::sheet_edit::{cases_in, kept_book, lines, results};
use crate::sheets::edit::allow_macros;
use crate::sheets::vba::ModuleKind;
use crate::sheets::vba::sample::{with_macros, with_password, with_signature};

const AREA: &str = "sheet_edit_macros";
const PROJECT: &str = "xl/vbaProject.bin";

fn book(name: &str) -> Vec<u8> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/interop")
        .join(AREA)
        .join(name);
    if std::env::var_os("COWORK_WRITE_INTEROP_FIXTURE").is_some() {
        let new = if name == "macros.xlsm" {
            let modules = [
                ("ThisWorkbook", ModuleKind::Document, "Dim a"),
                (
                    "Module1",
                    ModuleKind::Standard,
                    "Sub A()\n    Range(\"A1\") = 1\nEnd Sub",
                ),
                ("Person", ModuleKind::Class, "Public Name As String"),
            ];
            let bytes = with_macros(&kept_book("budget"), &modules).unwrap();
            with_signature(&with_password(&bytes, "Secret").unwrap()).unwrap()
        } else {
            allow_macros(&kept_book("features")).unwrap()
        };
        std::fs::write(&path, new).unwrap();
    }
    std::fs::read(&path).unwrap()
}

fn check(name: &str) {
    let bytes = book(&format!("{name}.xlsm"));
    let mut all = Vec::new();
    for (_, calls) in cases_in(AREA, "cases.json").iter().filter(|c| c.0 == name) {
        let mut made = results(bytes.clone(), calls);
        for part in made
            .iter_mut()
            .filter_map(|m| m.get_mut("parts")?.get_mut(PROJECT))
        {
            *part = json!(["a project"]);
        }
        all.push(Json::Array(made));
    }
    assert!(!all.is_empty());
    expect(AREA, &format!("made_{name}.json"), lines(&all));
}

#[test]
fn macros_change() {
    check("macros");
}

#[test]
fn workbooks_get_macros() {
    check("ready");
}
