//! Fixtures for this area of the Blood port, see [`super`]: what macros do with shapes and charts.
//!
//! The files are as in `sheet_macros`, next to this one, with a workbook of their own.

use std::time::{Duration, Instant};

use super::expect;
use super::sheet_macros::{
    Heard, LIMITS, cells, check_sessions, edited, folder, list, modules_with, result, tests_in,
    text, workbook,
};
use crate::sheets::vba::sample::with_macros;
use crate::sheets::vba::{Limits, ModuleKind, run_macro};
use crate::sheets::write::blank_xlsx;

const AREA: &str = "sheet_macros_drawings";

/// All files are compared, so that a new one needs no change here.
#[test]
fn macros() {
    let blank = workbook(AREA);
    let before = cells(&blank);
    let mut names: Vec<String> = std::fs::read_dir(folder(AREA))
        .unwrap()
        .filter_map(|f| {
            let name = f.unwrap().file_name().into_string().unwrap();
            name.strip_suffix(".bas").map(str::to_owned)
        })
        .collect();
    names.sort();
    assert!(!names.is_empty());
    for name in names {
        let code = text(AREA, &format!("{name}.bas"));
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
}

/// Charts and shapes of workbooks that stay open, with the events of charts.
#[test]
fn sessions() {
    check_sessions(AREA, &workbook(AREA));
}

/// How long the macros of `drawing_benches.blood` take here.
#[test]
#[ignore = "measures time"]
fn measure() {
    let looks = "Set c = ws.ChartObjects.Add(100, 20, 400, 250).Chart
c.SetSourceData ws.Range(\"A1:C5\")
c.HasTitle = True
For i = 1 To 5
c.ChartTitle.Text = \"Sales \" & i
c.ChartTitle.Font.Size = 10 + i
c.ChartArea.Format.Fill.ForeColor.RGB = i * 1000
c.PlotArea.Interior.Color = i * 2000
c.Axes(2).MaximumScale = 100 + i
c.Axes(2).MajorGridlines.Format.Line.Weight = i
c.Axes(1).TickLabels.Font.Bold = True
c.SeriesCollection(1).Format.Fill.ForeColor.RGB = i * 3000
c.SeriesCollection(2).Format.Line.Weight = i
c.ChartGroups(1).GapWidth = 50 + i
Next";
    let shapes = "Dim s As Shape
For i = 1 To 200
Set s = ws.Shapes.AddShape(1, i, i, 20, 20)
s.Name = \"S\" & i
s.Fill.ForeColor.RGB = i
s.TextFrame.Characters.Text = \"Text \" & i
Next
For i = 1 To 200
ws.Shapes(\"S\" & i).Left = 400 - i
ws.Shapes(\"S\" & i).IncrementTop 5
Next";
    let blank = edited(
        &blank_xlsx(&["Data".into()]).unwrap(),
        &serde_json::json!([{"op": "set", "range": "Data!A1", "values": [
            ["City", "Plan", "Actual"], ["Bonn", 4, 9], ["Oslo", 7, 3], ["Rome", 2, 5], ["Kyiv", 6, 6]
        ]}]),
    );
    for (name, code) in [("looks of a chart", looks), ("shapes", shapes)] {
        let code = format!(
            "Sub Main()\nDim i As Long, c As Chart, ws As Worksheet\nSet ws = Worksheets(\"Data\")\n{code}\nEnd Sub"
        );
        let bytes = with_macros(&blank, &[("Module1", ModuleKind::Standard, &code)]).unwrap();
        let mut best = Duration::MAX;
        let mut count = 0;
        for _ in 0..5 {
            let start = Instant::now();
            let mut heard = Heard::default();
            let done = run_macro(&bytes, "Test.xlsm", "Main", &mut heard, Limits::PERSON).unwrap();
            best = best.min(start.elapsed());
            count = done.ops.len();
        }
        println!("{name}: {best:?}, {count} operations");
    }
}
