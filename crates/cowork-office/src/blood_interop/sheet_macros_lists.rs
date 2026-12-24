//! Fixtures for the lists of `blood/sheet_macros`: tables, filters, sorting, and totals.
//!
//! They are made as those of [`super::sheet_macros`], with a workbook and modules of their own.

use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

use super::expect;
use super::sheet_macros::{Heard, LIMITS, cells, edited, list, modules_with, result, tests_in};
use crate::sheets::vba::ModuleKind::Standard;
use crate::sheets::vba::sample::with_macros;
use crate::sheets::vba::{Limits, run_macro};
use crate::sheets::write::blank_xlsx;

const AREA: &str = "sheet_macros_lists";

fn text(name: &str) -> String {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/interop");
    std::fs::read_to_string(format!("{folder}/{AREA}/{name}")).unwrap()
}

/// The workbook that `setup.json` describes: names of sheets, and operations.
fn workbook() -> Vec<u8> {
    let setup: Json = serde_json::from_str(&text("setup.json")).unwrap();
    let names = setup["sheets"].as_array().unwrap();
    let names: Vec<String> = names.iter().map(|n| n.as_str().unwrap().into()).collect();
    edited(&blank_xlsx(&names).unwrap(), &setup["ops"])
}

fn check(name: &str) {
    let code = text(&format!("{name}.bas"));
    let blank = workbook();
    let before = cells(&blank);
    let bytes = with_macros(&blank, &modules_with(&code)).unwrap();
    let mut made = Vec::new();
    for test in tests_in(&code) {
        let mut heard = Heard::default();
        let done = run_macro(
            &bytes,
            "Test.xlsm",
            &format!("T_{test}"),
            &mut heard,
            LIMITS,
        );
        made.push(result(test, &heard, done, &blank, &before));
    }
    expect(AREA, &format!("{name}.json"), list(&made));
}

#[test]
fn tables() {
    check("tables");
}

#[test]
fn filters() {
    check("filters");
}

#[test]
fn sorting() {
    check("sorting");
}

#[test]
fn totals() {
    check("totals");
}

#[test]
fn criteria() {
    check("criteria");
}

#[test]
fn series() {
    check("series");
}

/// The macros of `sheets/vba/tests`.
#[test]
fn tests() {
    check("tests");
}

/// How long the macros take that `blood/sheet_macros/src/list_benches.blood` measures too:
/// `cargo test --release -p cowork-office sheet_macros_lists::measure -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn measure() {
    let head = "Dim i As Long, ws As Worksheet, t As ListObject\nSet ws = Worksheets(\"Data\")\n";
    let cases = [
        ("open", "i = ws.Range(\"A2\").Value"),
        (
            "sort",
            "ws.Range(\"A1:J100001\").Sort Key1:=ws.Range(\"C1\"), Key2:=ws.Range(\"A1\"), Order2:=xlDescending, Header:=xlYes",
        ),
        ("filter", "ws.Range(\"A1:J100001\").AutoFilter 3, \">50\""),
        (
            "duplicates",
            "ws.Range(\"A1:J100001\").RemoveDuplicates Array(2, 3), xlYes",
        ),
        (
            "rows",
            "Set t = ws.ListObjects.Add(xlSrcRange, ws.Range(\"A1:J100001\"), , xlYes)\nFor i = 1 To 1000\nt.ListRows.Add.Range.Cells(1, 1).Value = i\nNext",
        ),
    ];
    let only = std::env::var("ONLY").unwrap_or_default();
    let mut rows = vec![json!([
        "Id", "Name", "Group", "City", "Day", "Price", "Units", "Code", "Note", "Total"
    ])];
    rows.extend((0..100_000_u64).map(|i| {
        json!([
            i * 7919 % 100_003,
            format!("Name {}", i * i % 30_011),
            i % 97,
            format!("City {}", i % 13),
            45_000 + i % 700,
            (i % 1000) as f64 + 0.25,
            i % 7,
            format!("C{}", i % 5000),
            "n",
            format!("=F{0}*G{0}", i + 2)
        ])
    }));
    let small = blank_xlsx(&["Data".into()]).unwrap();
    let long = edited(
        &small,
        &json!([{"op": "set", "range": "Data!A1", "values": rows}]),
    );
    for (name, code) in cases {
        if !only.is_empty() && only != name {
            continue;
        }
        let code = format!("Sub Main()\n{head}{code}\nEnd Sub");
        let bytes = with_macros(&long, &[("Module1", Standard, &code)]).unwrap();
        let mut best = Duration::MAX;
        let mut end = String::new();
        for _ in 0..3 {
            let start = Instant::now();
            let mut heard = Heard::default();
            let done = run_macro(&bytes, "Test.xlsm", "Main", &mut heard, Limits::PERSON);
            best = best.min(start.elapsed());
            end = match done {
                Ok(outcome) => format!("{} operations", outcome.ops.len()),
                Err(fault) => fault.text,
            };
        }
        println!("{name}: {best:?}, {end}");
    }
}
