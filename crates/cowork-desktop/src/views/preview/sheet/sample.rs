//! The workbook of the "sheet-editor" scene.

use std::path::Path;

use cowork_office::sheets::write::blank_xlsx;
use cowork_office::sheets::{convert::edit_file, edit::parse_ops};
use serde_json::{Value, json};

use super::pivots::{Choice, Place};
use super::{Menu, Mode, SpreadsheetPreviewData, read_spreadsheet, view_mut};
use crate::state::AppState;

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

/// Shows a moment of using the editor.
pub(crate) fn pose_sample(s: &mut AppState, pose: &str) {
    let Some(v) = view_mut(s) else { return };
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
        "chart-insert" => v.menu = Some(Menu::Chart),
        "numbers" => v.menu = Some(Menu::Numbers),
        "fill" => v.menu = Some(Menu::FillColor),
        "pivot" | "pivot-field" | "pivot-value" => {
            v.show_sheet(2);
            v.choose((4, 6), (4, 6));
            v.menu = match pose {
                "pivot-field" => Some(Menu::Pivot(Choice::Field(Place::Rows, 0))),
                "pivot-value" => Some(Menu::Pivot(Choice::ShowAs(0))),
                _ => None,
            };
        }
        _ => {}
    }
}
