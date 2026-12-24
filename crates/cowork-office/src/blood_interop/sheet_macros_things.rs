//! Fixtures for what sheets have besides cells in `blood/sheet_macros`: conditions, rules for
//! typing, notes, links, groups, pages, and protection. See [`super::sheet_macros`].
//!
//! `book.txt` has the parts of the workbook, `setup.json` what is done to it, and `book.xlsx` the
//! file that comes of it, which Blood reads too.

use std::time::{Duration, Instant};

use serde_json::Value as Json;

use super::expect;
use super::sheet_edit::pack;
use super::sheet_macros::{Heard, check_all, check_sessions, edited, text};
use crate::sheets::vba::ModuleKind::Standard;
use crate::sheets::vba::sample::with_macros;
use crate::sheets::vba::{Limits, run_macro};
use crate::sheets::write::blank_xlsx;

const AREA: &str = "sheet_macros_things";

fn workbook() -> Vec<u8> {
    let setup: Json = serde_json::from_str(&text(AREA, "setup.json")).unwrap();
    edited(&pack(&text(AREA, "book.txt")), &setup)
}

#[test]
fn book() {
    expect(AREA, "book.xlsx", workbook());
}

#[test]
fn macros() {
    check_all(AREA, &workbook());
}

#[test]
fn sessions() {
    check_sessions(AREA, &workbook());
}

/// How long the macros take that `blood/sheet_macros/src/things_benches.blood` measures too:
/// `cargo test --release -p cowork-office sheet_macros_things::measure -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn measure() {
    let page = text(AREA, "pages.bas");
    let page = page.split("Sub T_").nth(1).unwrap();
    let page = page.split_once('\n').unwrap().1;
    let page = page.split_once("\nEnd Sub").unwrap().0;
    let page = page.replace("Sheets(\"Other\")", "ActiveSheet");
    let cases = [
        ("page setup", page.as_str()),
        (
            "notes",
            "Dim i As Long\nFor i = 1 To 1000\nCells(i, 1).AddComment \"Note \" & i\nNext",
        ),
        (
            "conditions",
            "Dim i As Long\nFor i = 1 To 1000\nCells(i, 1).FormatConditions.Add(xlCellValue, xlGreater, i).Font.Bold = True\nNext",
        ),
    ];
    let blank = blank_xlsx(&["Data".into()]).unwrap();
    for (name, code) in cases {
        let code = format!("Sub Main()\n{code}\nEnd Sub");
        let bytes = with_macros(&blank, &[("Module1", Standard, &code)]).unwrap();
        let mut best = Duration::MAX;
        let mut count = 0;
        for _ in 0..5 {
            let start = Instant::now();
            let mut heard = Heard::default();
            let outcome =
                run_macro(&bytes, "Test.xlsm", "Main", &mut heard, Limits::PERSON).unwrap();
            best = best.min(start.elapsed());
            count = outcome.ops.len();
        }
        println!("{name}: {best:?}, {count} operations");
    }
}
