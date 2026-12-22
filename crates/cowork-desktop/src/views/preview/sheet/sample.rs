//! The workbook of the "sheet-editor" scene.

use std::path::Path;
use std::sync::Arc;

use cowork_office::sheets::model::{Anchor, AnchorPoint, MacroButton};
use cowork_office::sheets::vba::ModuleKind;
use cowork_office::sheets::vba::sample::{with_macros_and_forms, with_password, with_signature};
use cowork_office::sheets::write::blank_xlsx;
use cowork_office::sheets::{convert::edit_file, edit::parse_ops};
use serde_json::{Value, json};

use super::find::Find;
use super::pivots::{Choice, Place};
use super::{
    Change, Menu, Mode, SpreadsheetPreviewData, change, macros, older, read_spreadsheet,
    sample_form, slicers, view_mut,
};
use crate::state::AppState;
use crate::views::preview::opening;

pub(crate) fn sample_book() -> Result<SpreadsheetPreviewData, String> {
    let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun"];
    let mut rows = vec![json!([
        "Month",
        "Income",
        "Rent",
        "Food",
        "Travel",
        "Total cost",
        "Left"
    ])];
    let costs = [
        (5200, 1650, 612.4, 90),
        (5200, 1650, 580.15, 420),
        (5450, 1650, 641.9, 0),
        (5450, 1650, 598.3, 3310),
        (5450, 1700, 655.75, 120),
        (5900, 1700, 602.2, 1480),
    ];
    for (i, (month, (income, rent, food, travel))) in months.iter().zip(costs).enumerate() {
        let row = i + 2;
        rows.push(json!([
            month,
            income,
            rent,
            food,
            travel,
            format!("=SUM(C{row}:E{row})"),
            format!("=B{row}-F{row}"),
        ]));
    }
    rows.push(json!([
        "Total",
        "=SUM(B2:B7)",
        "=SUM(C2:C7)",
        "=SUM(D2:D7)",
        "=SUM(E2:E7)",
        "=SUM(F2:F7)",
        "=SUM(G2:G7)",
    ]));
    let ops: Value = json!([
        {"op": "set", "range": "Budget!A1", "values": rows},
        {"op": "format", "range": "Budget!A1:G1", "bold": true, "fill": "#1F3864", "color": "#FFFFFF"},
        {"op": "format", "range": "Budget!B1:G1", "align": "right"},
        {"op": "format", "range": "Budget!B2:G8", "number_format": "$#,##0.00;[Red]-$#,##0.00"},
        {"op": "format", "range": "Budget!A8:G8", "bold": true, "borders": {"top": "thin", "bottom": "double"}},
        {"op": "columns", "columns": "Budget!A:A", "width": 10},
        {"op": "columns", "columns": "Budget!B:G", "width": 13},
        {"op": "conditional_format", "range": "Budget!E2:E7",
            "rule": {"type": "data_bar", "color": "#5B9BD5"}},
        {"op": "conditional_format", "range": "Budget!G2:G7",
            "rule": {"type": "cell", "operator": "<", "value": 0}, "format": {"fill": "#FFC7CE"}},
        {"op": "freeze", "sheet": "Budget", "rows": 1, "columns": 1},
        {"op": "add_chart", "sheet": "Budget", "type": "column", "title": "Income and cost",
            "categories": "Budget!A2:A7",
            "series": [
                {"name": "Budget!B1", "values": "Budget!B2:B7"},
                {"name": "Budget!F1", "values": "Budget!F2:F7"},
            ],
            "at": "B11", "width": 460, "height": 230},
        {"op": "set", "range": "Notes!A1", "values": [["Rent goes up in May."]]},
        {"op": "set", "range": "Orders!A1", "values": orders()},
        {"op": "create_pivot", "source": "Orders!A1:D49", "at": "Orders!F1", "name": "Sales",
            "rows": ["Region", "Item"], "columns": ["Quarter"], "values": ["Sales"]},
    ]);
    let blank = blank_xlsx(&["Budget", "Notes", "Orders"].map(str::to_owned))?;
    let name = "Budget.xlsx";
    let file = edit_file(&blank, name, name, &parse_ops(&ops)?, None)?;
    let mut data = read_spreadsheet(Path::new(name), file.bytes, false)?;
    data.file_version = Some(json!("sample"));
    Ok(data)
}

/// The data of a pivot table.
fn orders() -> Value {
    let mut rows = vec![json!(["Region", "Item", "Quarter", "Sales"])];
    for (r, region) in ["North", "South", "East", "West"].iter().enumerate() {
        for (i, item) in ["Tea", "Coffee", "Cocoa"].iter().enumerate() {
            for q in 1..=4 {
                let sales = 120 + (r * 37 + i * 53 + q * 29) % 90;
                rows.push(json!([region, item, format!("Q{q}"), sales]));
            }
        }
    }
    json!(rows)
}

/// A sheet with visits by day, a pivot table of them, and what filters it.
fn visits() -> Vec<Value> {
    let mut rows = vec![json!(["Day", "City", "Kind", "Guests"])];
    for n in 0..60_usize {
        let day = format!("{}-{:02}-{:02}", 2025 + n / 40, n * 7 % 12 + 1, n % 28 + 1);
        let city = ["Lisbon", "Oslo", "Rome", "Vienna", "Zurich"][n % 5];
        let kind = ["Tour", "Talk", "Workshop"][n * 5 % 3];
        rows.push(json!([day, city, kind, 5 + n * 13 % 40]));
    }
    let add = |field: &str, at: &str, more: Value| {
        let mut op = json!({"op": "add_slicer", "pivot": "Guests", "field": field, "at": at});
        if let (Some(op), Value::Object(more)) = (op.as_object_mut(), more) {
            op.extend(more);
        }
        op
    };
    vec![
        json!({"op": "add_sheet", "name": "Visits"}),
        json!({"op": "set", "range": "Visits!A1", "values": rows, "as_typed": true}),
        json!({"op": "columns", "columns": "Visits!A", "width": 11}),
        json!({"op": "create_pivot", "source": "Visits!A1:D61", "at": "Visits!F1",
            "name": "Guests", "rows": ["City"], "values": ["Guests"]}),
        add("City", "F10", json!({"width": 130, "height": 130})),
        add(
            "Kind",
            "I10",
            json!({"style": "SlicerStyleDark2", "columns": 2, "height": 90}),
        ),
        add(
            "Day",
            "F19",
            json!({"timeline": true, "width": 330, "style": "TimeSlicerStyleLight6"}),
        ),
        json!({"op": "slice", "slicer": "City", "select": ["Oslo", "Rome", "Vienna"]}),
        json!({"op": "slice", "slicer": "Kind", "select": ["Tour"]}),
        json!({"op": "slice", "slicer": "Day", "from": "2025-02-01", "to": "2025-05-31"}),
    ]
}

const MACROS: &str = r##"Option Explicit

' Adds sales tax to every cost, after asking.
Public Sub AddTax()
    Dim last As Long, at As Long
    last = Cells(Rows.Count, 1).End(xlUp).Row
    If MsgBox("Add 8% tax to " & (last - 2) & " months?", vbYesNo + vbQuestion, "Sales tax") = vbNo Then Exit Sub
    For at = 2 To last - 1
        Cells(at, 6).Value = Cells(at, 6).Value * 1.08
    Next at
End Sub

Public Sub AskRate()
    Dim rate As String
    rate = InputBox("Which tax rate, in percent?", "Sales tax", "8")
    If rate <> "" Then Range("I1").Value = Val(rate) / 100
End Sub

Public Sub PrintTotals()
    Dim cell As Range
    For Each cell In Range("A2:A7")
        Debug.Print cell.Value, Format(cell.Offset(0, 5).Value, "#,##0.00")
    Next cell
End Sub

Public Sub ShowEntry()
    EntryForm.Show
End Sub

Public Sub Fail()
    Dim book As Object
    Range("A1").Value = "Changed"
    Set book = Workbooks.Open("C:\Prices.xlsx")
End Sub
"##;

/// The same workbook with macros, and a button that runs one.
pub(crate) fn sample_with_macros(pose: &str) -> Result<SpreadsheetPreviewData, String> {
    let plain = sample_book()?;
    let modules = [
        ("ThisWorkbook", ModuleKind::Document, ""),
        ("Module1", ModuleKind::Standard, MACROS),
        ("EntryForm", ModuleKind::Form, sample_form::CODE),
        ("TaxRate", ModuleKind::Class, "Public Percent As Double\n"),
    ];
    let mut file = with_macros_and_forms(&plain.bytes, &modules, &[sample_form::form()])?;
    match pose {
        "macro-signed" => file = with_signature(&file)?,
        "macro-locked" => file = with_password(&file, "example")?,
        _ => {}
    }
    let mut data = read_spreadsheet(Path::new("Budget.xlsm"), file, false)?;
    data.file_version = plain.file_version;
    if let Some(sheet) = Arc::make_mut(&mut data.book).sheets.first_mut() {
        sheet.buttons.push(MacroButton {
            macro_name: "Module1.AddTax".into(),
            text: "Add tax".into(),
            anchor: Anchor {
                from: AnchorPoint {
                    row: 11,
                    ..Default::default()
                },
                to: None,
                size: Some((60.0, 24.0)),
            },
            is_drawing: false,
        });
    }
    Ok(data)
}

/// The same workbook as it opens from an older file.
pub(crate) fn sample_old(pose: &str) -> Result<SpreadsheetPreviewData, String> {
    let mut data = match pose {
        "old-macros" => sample_with_macros(pose)?,
        _ => sample_book()?,
    };
    data.file_name = "Budget.xls".into();
    data.old = Some(vec![
        "Pictures in the header or footer are left out.".into(),
        "2 formulas could not be read, so the new file keeps only their values.".into(),
    ]);
    Ok(data)
}

/// Shows a moment of using the editor.
pub(crate) fn pose_sample(s: &mut AppState, pose: &str) {
    if pose.starts_with("macro-") {
        return macros::pose(s, pose);
    }
    let Some(v) = view_mut(s) else { return };
    older::pose(v, pose);
    v.input.focused = true;
    v.choose((1, 1), if pose.is_empty() { (1, 1) } else { (4, 3) });
    match pose {
        "type" => {
            v.choose((9, 1), (9, 1));
            v.mode = Mode::Enter;
            v.input = rune::TextEdit::new("=AVERAGE(");
            v.input.focused = true;
            v.point((1, 1), (6, 1));
        }
        "menu" => v.menu = Some(Menu::Cells { x: 420.0, y: 220.0 }),
        "chart" => v.pick(0),
        "chart-kinds" => {
            v.pick(0);
            v.menu = Some(Menu::ChartKind);
        }
        "chart-look" => {
            v.pick(0);
            if let Some(picked) = &mut v.picked {
                picked.shows_look = true;
            }
        }
        "chart-color" => {
            pose_sample(s, "chart-look");
            if let Some(v) = view_mut(s) {
                v.menu = Some(Menu::ChartColor(0));
            }
        }
        "chart-insert" => v.menu = Some(Menu::Chart),
        "numbers" => v.menu = Some(Menu::Numbers),
        "fill" => v.menu = Some(Menu::FillColor),
        "pivot" | "pivot-field" | "pivot-value" | "pivot-filter" => {
            v.show_sheet(2);
            v.choose((4, 6), (4, 6));
            if pose == "pivot-filter" {
                v.pose_filter();
            }
            v.menu = match pose {
                "pivot-field" => Some(Menu::Pivot(Choice::Field(Place::Rows, 0))),
                "pivot-value" => Some(Menu::Pivot(Choice::ShowAs(0))),
                _ => None,
            };
        }
        "slicers" | "slicer" | "slicer-style" | "slicer-pivots" | "slicer-level" => {
            change(s, Change::edit(visits()).showing("Visits"));
            if let Some(v) = view_mut(s) {
                v.choose((9, 0), (9, 0));
                if pose != "slicers" {
                    v.pick(1);
                }
                v.menu = match pose {
                    "slicer-style" => Some(Menu::Slicer(1, slicers::Choice::Style)),
                    "slicer-pivots" => Some(Menu::Slicer(1, slicers::Choice::Pivots)),
                    "slicer-level" => Some(Menu::Slicer(2, slicers::Choice::Level)),
                    _ => None,
                };
            }
        }
        "find" => {
            v.choose((1, 0), (1, 0));
            v.find = Some(Find::new("re"));
            v.look_for_matches();
        }
        "opening" => opening::pose(s, "/Budgets/All regions 2026.xlsx"),
        _ => {}
    }
}
