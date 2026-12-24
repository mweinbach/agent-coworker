//! Fixtures for the pivot tables of `blood/sheet_macros`, as [`super::sheet_macros`] makes the
//! others: each Sub of a `.bas` file whose name starts with `T_` runs on its own copy of the
//! workbook that `setup.json` describes, which has a pivot table.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

use super::expect;
use super::sheet_macros::{Heard, LIMITS, cells, edited, list, modules_with, result, tests_in};
use crate::sheets::vba::ModuleKind::Standard;
use crate::sheets::vba::sample::with_macros;
use crate::sheets::vba::{Limits, run_macro};
use crate::sheets::write::blank_xlsx;

const AREA: &str = "sheet_macros_pivots";

fn text(name: &str) -> String {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/interop");
    std::fs::read_to_string(folder.join(AREA).join(name)).unwrap()
}

fn workbook() -> Vec<u8> {
    let setup: Json = serde_json::from_str(&text("setup.json")).unwrap();
    let names: Vec<String> = serde_json::from_value(setup["sheets"].clone()).unwrap();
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
        let macro_name = format!("T_{test}");
        let done = run_macro(&bytes, "Test.xlsm", &macro_name, &mut heard, LIMITS);
        made.push(result(test, &heard, done, &blank, &before));
    }
    expect(AREA, &format!("{name}.json"), list(&made));
}

#[test]
fn recorded() {
    check("recorded");
}

#[test]
fn tables() {
    check("tables");
}

#[test]
fn fields() {
    check("fields");
}

#[test]
fn filters() {
    check("filters");
}

/// Macros of random statements about the pivot table end and leave the workbook the same. `#` is a
/// number from 1 to 6, `@` a field, `~` an item, and `%` one of 0, 1, 2, 3 and 4.
#[test]
fn random() {
    const FIELDS: [&str; 6] = ["Region", "Product", "Day", "Count", "Sales", "Region"];
    const ITEMS: [&str; 8] = [
        "North", "East", "South", "Desk", "Lamp", "Chair", "(blank)", "West",
    ];
    const STATEMENTS: &[&str] = &[
        "pt.PivotFields(\"@\").Orientation = %",
        "pt.PivotFields(\"@\").Orientation = 1",
        "pt.PivotFields(\"@\").Orientation = 2",
        "pt.PivotFields(\"@\").Position = #",
        "pt.PivotFields(\"@\").Orientation = 1: pt.PivotFields(\"@\").Position = 1",
        "pt.PivotFields(\"@\").PivotItems(\"~\").Visible = False",
        "pt.PivotFields(\"Region\").PivotItems(#).Visible = False",
        "pt.PivotFields(\"Product\").PivotItems(#).Visible = False",
        "pt.PivotFields(\"Region\").PivotItems(\"~\").Position = #",
        "pt.PivotFields(\"Product\").PivotItems(\"~\").Caption = \"n#\"",
        "pt.PivotFields(\"Region\").PivotItems(#).ShowDetail = False",
        "pt.PivotFields(\"@\").Subtotals(#) = True",
        "pt.PivotFields(\"@\").Subtotals = Array(False, True, False, True)",
        "pt.PivotFields(\"@\").LayoutForm = %",
        "pt.PivotFields(\"@\").LayoutBlankLine = True",
        "pt.PivotFields(\"@\").LayoutCompactRow = False",
        "pt.PivotFields(\"@\").RepeatLabels = True",
        "pt.PivotFields(\"@\").ShowAllItems = True",
        "pt.PivotFields(\"@\").Caption = \"Own #\"",
        "pt.PivotFields(\"@\").AutoSort %, \"Sum of Sales\"",
        "pt.PivotFields(\"@\").AutoSort %, \"@\"",
        "pt.PivotFields(\"@\").AutoShow 2, 1, #, \"Sum of Sales\"",
        "pt.PivotFields(\"@\").PivotFilters.Add2 1#, , \"~\"",
        "pt.PivotFields(\"@\").PivotFilters.Add2 #, pt.DataFields(1), #",
        "pt.PivotFields(\"@\").PivotFilters.Add2 7, pt.DataFields(1), #00",
        "pt.PivotFields(\"@\").ClearAllFilters",
        "pt.PivotFields(\"@\").ClearManualFilter",
        "pt.PivotFields(\"@\").CurrentPage = \"~\"",
        "pt.PivotFields(\"@\").EnableMultiplePageItems = True",
        "pt.AddDataField pt.PivotFields(\"@\")",
        "pt.AddDataField pt.PivotFields(\"@\"), \"Value #\", xlMax",
        "pt.AddDataField pt.PivotFields(\"Count\"), , xlSum",
        "pt.DataFields(#).Function = xlAverage",
        "pt.DataFields(1).Function = xlCount",
        "pt.DataFields(1).Calculation = #",
        "pt.DataFields(1).Calculation = xlPercentOfTotal",
        "pt.DataFields(1).NumberFormat = \"0.0#\"",
        "pt.DataFields(1).Caption = \"Own #\"",
        "pt.DataFields(1).Orientation = 0",
        "pt.DataPivotField.Orientation = %",
        "pt.RowGrand = False",
        "pt.ColumnGrand = False",
        "pt.RowAxisLayout %",
        "pt.SubtotalLocation %",
        "pt.RepeatAllLabels %",
        "pt.TableStyle2 = \"PivotStyleMedium#\"",
        "pt.MergeLabels = True",
        "pt.Name = \"Own #\"",
        "pt.ClearAllFilters",
        "pt.ClearTable",
        "pt.ManualUpdate = True",
        "pt.ManualUpdate = False",
        "pt.RefreshTable",
        "pt.CalculatedFields.Add \"Extra #\", \"=Sales*#\"",
        "Sheets(\"Data\").Cells(#, 8 + %).Value = \"~\"",
        "Sheets(\"Data\").Range(\"L#\").Value = #5",
        "Sheets(\"Data\").Range(\"L#\").Value = #5: pt.PivotCache.Refresh",
        "pt.SourceData = \"Data!R1C8:R#C12\"",
        "Sheets(\"Other\").Rows(#).Insert",
        "Sheets(\"Other\").Cells(#, #).Value = #",
        "Debug.Print pt.PivotFields(\"@\").Orientation, pt.PivotFields(\"@\").PivotItems.Count",
        "Debug.Print pt.TableRange2.Address, pt.TableRange1.Address, pt.DataBodyRange.Address",
        "Debug.Print pt.PivotFields(\"@\").DataRange.Address",
        "Debug.Print pt.RowFields.Count, pt.ColumnFields.Count, pt.PageFields.Count, pt.DataFields.Count",
        "Debug.Print pt.PivotFields(\"@\").Position, pt.PivotFields(\"@\").Name",
        "Debug.Print pt.GetPivotData(\"Sales\", \"@\", \"~\").Value",
        "Debug.Print Sheets(\"Other\").Cells(# + 5, #).Value",
        "Debug.Print Sheets(\"Other\").Cells(# + 6, #).PivotField.Name",
        "For Each v In pt.PivotFields(\"@\").PivotItems: Debug.Print v.Name, v.Visible, v.Position: Next",
        "For Each v In pt.VisibleFields: Debug.Print v.Name, v.SourceName: Next",
    ];
    let count = std::env::var("PIVOT_MACROS").map_or(60, |n| n.parse().unwrap());
    let mut seed = 7u64;
    let mut dice = |limit: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % limit
    };
    let blank = workbook();
    let before = cells(&blank);
    let mut made = Vec::new();
    for at in 0..count {
        let mut lines = Vec::new();
        for _ in 0..1 + dice(7) {
            let mut line = String::new();
            for c in STATEMENTS[dice(STATEMENTS.len())].chars() {
                match c {
                    '#' => line += &(1 + dice(6)).to_string(),
                    '%' => line += &dice(5).to_string(),
                    '@' => line += FIELDS[dice(FIELDS.len())],
                    '~' => line += ITEMS[dice(ITEMS.len())],
                    _ => line.push(c),
                }
            }
            lines.push(line);
        }
        let code = lines.join("\n");
        let whole = format!(
            "Sub T_Random()\nDim pt As PivotTable, v\nSet pt = Sheets(\"Other\").PivotTables(1)\n{code}\nEnd Sub"
        );
        let bytes = with_macros(&blank, &modules_with(&whole)).unwrap();
        let mut heard = Heard::default();
        let done = run_macro(&bytes, "Test.xlsm", "T_Random", &mut heard, LIMITS);
        let mut out = result(&at.to_string(), &heard, done, &blank, &before);
        out["code"] = code.into();
        made.push(out);
    }
    expect(AREA, "random.json", list(&made));
}

const MAKE_PIVOT: &str = r##"
Sheets.Add
ActiveWorkbook.PivotCaches.Create(SourceType:=xlDatabase, SourceData:="Data!R1C1:R100001C5").CreatePivotTable TableDestination:=ActiveSheet.Range("A3"), TableName:="Sales"
"##;

const CHANGE_FIELDS: &str = r##"
With ActiveSheet.PivotTables("Sales").PivotFields("Region")
.Orientation = xlRowField
.Position = 1
End With
With ActiveSheet.PivotTables("Sales").PivotFields("Product")
.Orientation = xlRowField
.Position = 2
End With
ActiveSheet.PivotTables("Sales").PivotFields("Month").Orientation = xlColumnField
ActiveSheet.PivotTables("Sales").AddDataField ActiveSheet.PivotTables("Sales").PivotFields("Sales"), "All sales", xlSum
ActiveSheet.PivotTables("Sales").PivotFields("All sales").NumberFormat = "#,##0.00"
ActiveSheet.PivotTables("Sales").PivotFields("Region").PivotItems("Region 3").Visible = False
ActiveSheet.PivotTables("Sales").PivotFields("Product").AutoSort xlDescending, "All sales"
ActiveSheet.PivotTables("Sales").RowAxisLayout xlTabularRow
"##;

/// Hides nine of ten items of a field with 20,000, one after the other.
const HIDE_ITEMS: &str = r#"
Dim v, i As Long, a(1 To 20001, 1 To 2)
a(1, 1) = "Key": a(1, 2) = "Count"
For i = 2 To 20001: a(i, 1) = "Key " & i: a(i, 2) = i: Next
Worksheets("Data").Range("H1:I20001").Value = a
Sheets.Add
ActiveWorkbook.PivotCaches.Create(1, "Data!R1C8:R20001C9").CreatePivotTable ActiveSheet.Range("A3"), "Sales"
ActiveSheet.PivotTables("Sales").PivotFields("Key").Orientation = 1
For Each v In ActiveSheet.PivotTables("Sales").PivotFields("Key").PivotItems
If Right(v.Name, 1) <> "7" Then v.Visible = False
Next
"#;

/// How long the macros take that `blood/sheet_macros/src/pivot_benches.blood` measures too:
/// `cargo test --release -p cowork-office sheet_macros_pivots::measure -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn measure() {
    let mut rows = vec![json!(["Region", "Product", "Month", "Count", "Sales"])];
    rows.extend((0..100_000).map(|i| {
        json!([
            format!("Region {}", i % 8),
            format!("Product {}", i * 7 % 200),
            format!("Month {}", i / 11 % 12),
            i % 50,
            f64::from(i * 37 % 1000) + 0.5
        ])
    }));
    let book = edited(
        &blank_xlsx(&["Data".into()]).unwrap(),
        &json!([{"op": "set", "range": "Data!A1", "values": rows}]),
    );
    let both = format!("{MAKE_PIVOT}{CHANGE_FIELDS}");
    for (name, code) in [
        ("large book", "Sheets.Add"),
        ("make pivot", MAKE_PIVOT),
        ("pivot fields", &both),
        ("hidden items", HIDE_ITEMS),
    ] {
        let code = format!("Sub Main()\n{code}\nEnd Sub");
        let bytes = with_macros(&book, &[("Module1", Standard, &code)]).unwrap();
        let mut best = Duration::MAX;
        let mut count = 0;
        for _ in 0..3 {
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
