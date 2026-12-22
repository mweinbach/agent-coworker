//! Charts, as the macro recorder of Excel writes them, for new charts and for those of the file.

use super::TestHost;
use super::excel::{Ran, run, run_on, sales};
use crate::sheets::charts::{Chart, LegendPlace, PlotKind, Stacking};
use crate::sheets::layout::resolve_chart;
use crate::sheets::model::{DrawingKind, Sheet, Workbook};

/// Runs a macro on a sheet with planned and actual sales.
fn with_sales(code: &str) -> Ran {
    run(&format!(
        "Worksheets.Add.Name = \"Sheet1\"
        Range(\"A1:C1\").Value = Array(\"City\", \"Plan\", \"Actual\")
        Range(\"A2:C2\").Value = Array(\"Bonn\", 4, 9)
        Range(\"A3:C3\").Value = Array(\"Oslo\", 7, 3)
        Range(\"A4:C4\").Value = Array(\"Roma\", 2, 5)
        {code}"
    ))
}

fn sheet<'a>(book: &'a Workbook, name: &str) -> &'a Sheet {
    book.sheets.iter().find(|s| s.name == name).unwrap()
}

fn charts(book: &Workbook, name: &str) -> Vec<Chart> {
    let drawings = sheet(book, name).drawings.iter();
    let charts = drawings.filter_map(|d| match &d.kind {
        DrawingKind::Chart(chart) => Some(resolve_chart(chart, book)),
        _ => None,
    });
    charts.collect()
}

fn chart(book: &Workbook) -> Chart {
    charts(book, "Sheet1").remove(0)
}

#[test]
fn a_recorded_chart_is_made_and_dressed() {
    let ran = with_sales(
        r##"
        Range("A1:C4").Select
        ActiveSheet.Shapes.AddChart2(201, xlColumnClustered).Select
        ActiveChart.SetSourceData Source:=Range("Sheet1!$A$1:$C$4")
        ActiveChart.SetElement (msoElementChartTitleAboveChart)
        ActiveChart.ChartTitle.Text = "Sales"
        ActiveChart.ChartTitle.Format.TextFrame2.TextRange.Characters.Text = "Sales by city"
        With ActiveChart.ChartTitle.Format.TextFrame2.TextRange.Characters(1, 5).Font
            .BaselineOffset = 0
            .Bold = msoTrue
            .Fill.Visible = msoTrue
            .Fill.ForeColor.RGB = RGB(255, 0, 0)
            .Fill.Transparency = 0
            .Fill.Solid
            .Size = 18
        End With
        ActiveChart.SetElement (msoElementPrimaryValueAxisTitleRotated)
        ActiveChart.Axes(xlValue, xlPrimary).AxisTitle.Text = "Pieces"
        ActiveChart.SetElement (msoElementPrimaryCategoryAxisTitleAdjacentToAxis)
        ActiveChart.SetElement (msoElementLegendRight)
        ActiveChart.SetElement (msoElementDataLabelOutSideEnd)
        ActiveChart.Axes(xlValue).Select
        ActiveChart.Axes(xlValue).MinimumScale = 0
        ActiveChart.Axes(xlValue).MaximumScale = 12
        ActiveChart.Axes(xlValue).MajorUnit = 4
        ActiveChart.Axes(xlValue).MajorGridlines.Select
        With Selection.Format.Line
            .Visible = msoTrue
            .ForeColor.RGB = RGB(0, 176, 80)
            .Weight = 1.5
            .DashStyle = msoLineDash
        End With
        ActiveChart.Axes(xlValue).TickLabels.NumberFormat = "0.0"
        ActiveChart.FullSeriesCollection(2).Select
        With Selection.Format.Fill
            .Visible = msoTrue
            .ForeColor.ObjectThemeColor = msoThemeColorAccent6
            .ForeColor.TintAndShade = 0
            .ForeColor.Brightness = 0
            .Transparency = 0
            .Solid
        End With
        ActiveChart.ChartGroups(1).GapWidth = 80
        ActiveChart.ChartGroups(1).Overlap = -10
        Debug.Print TypeName(Selection), Selection.Name, Selection.Formula
        With ActiveChart
            Debug.Print .HasTitle, .ChartTitle.Text, .ChartTitle.Font.Size, .ChartTitle.Font.Bold, .ChartTitle.Font.Color
            Debug.Print .Legend.Position = xlLegendPositionRight, .Axes(xlValue).MaximumScale, .Axes(xlValue).MajorUnitIsAuto
            Debug.Print .Axes(xlValue).MajorGridlines.Format.Line.ForeColor.RGB = RGB(0, 176, 80), .Axes(xlValue).MajorGridlines.Format.Line.Weight
            Debug.Print .SeriesCollection(2).DataLabels.Position = xlLabelPositionOutsideEnd, .ChartGroups(1).GapWidth, .ChartGroups(1).Overlap
        End With
        "##,
    );
    assert_eq!(
        ran.lines,
        [
            "Series        Actual        =SERIES(Sheet1!$C$1,Sheet1!$A$2:$A$4,Sheet1!$C$2:$C$4,2)",
            "True          Sales by city  18           True           255 ",
            "True           12           False",
            "True           1.5 ",
            "True           80           -10 ",
        ]
    );
    let chart = chart(&ran.book);
    assert_eq!(chart.title, "Sales by city");
    assert_eq!(chart.legend, Some(LegendPlace::Right));
    let axis = &chart.value_axis;
    assert_eq!(
        (axis.title.as_str(), axis.format.as_str()),
        ("Pieces", "0.0")
    );
    assert_eq!(
        (axis.min, axis.max, axis.step),
        (Some(0.0), Some(12.0), Some(4.0))
    );
    assert_eq!(chart.category_axis.title, "Axis Title");
    let [plot] = &*chart.plots else {
        panic!("{chart:?}")
    };
    assert_eq!(
        (plot.kind, plot.gap),
        (PlotKind::Column(Stacking::None), 80.0)
    );
    assert!(plot.series.iter().all(|s| s.labels));
    assert_eq!(plot.series[1].color, Some(ran.book.theme.colors[9]));
}

#[test]
fn series_are_added_one_by_one() {
    let ran = with_sales(
        r##"
        Dim c As Chart, s As Series, i As Long
        Range("H20").Select
        Set c = ActiveSheet.ChartObjects.Add(Left:=100, Top:=75.5, Width:=375, Height:=225).Chart
        c.ChartType = xlLineMarkers
        Debug.Print c.SeriesCollection.Count, c.HasLegend
        For i = 2 To 3
            Set s = c.SeriesCollection.NewSeries
            s.Name = "=Sheet1!" & Cells(1, i).Address
            s.Values = Range(Cells(2, i), Cells(4, i))
            s.XValues = Range("A2:A4")
        Next i
        With c.SeriesCollection.NewSeries
            .Name = "Goal"
            .Values = Array(6, 6, 6)
            .ChartType = xlLine
            .Format.Line.ForeColor.RGB = vbRed
            .Format.Line.Weight = 3
            .Smooth = True
        End With
        With c.SeriesCollection(1)
            .MarkerStyle = xlMarkerStyleDiamond
            .MarkerSize = 9
            .Points(2).Format.Fill.ForeColor.RGB = vbBlue
            .Points(3).HasDataLabel = True
            .Trendlines.Add Type:=xlPolynomial, Order:=3, DisplayRSquared:=True, Name:="Trend"
        End With
        Debug.Print c.HasLegend, c.SeriesCollection.Count, c.SeriesCollection("Actual").PlotOrder
        Debug.Print c.SeriesCollection(3).Formula
        Debug.Print Join(c.SeriesCollection(1).XValues, ","), c.SeriesCollection(2).Values(1), c.SeriesCollection(3).Values(2)
        Debug.Print c.SeriesCollection(1).MarkerStyle = xlMarkerStyleDiamond, c.SeriesCollection(1).MarkerSize, c.SeriesCollection(1).Trendlines(1).Order, c.SeriesCollection(1).Trendlines(1).Name
        c.SeriesCollection(3).Formula = "=SERIES(""Aim"",Sheet1!$A$2:$A$4,{5,5,8},3)"
        c.SeriesCollection("Actual").Delete
        For Each s In c.SeriesCollection
            Debug.Print s.Name;
        Next s
        Debug.Print
        Debug.Print c.Parent.Left, c.Parent.Top, c.Parent.Width, c.Parent.Name, c.Parent.TopLeftCell.Address
        "##,
    );
    assert_eq!(
        ran.lines,
        [
            " 0            False",
            "True           3             2 ",
            "=SERIES(\"Goal\",Sheet1!$A$2:$A$4,{6,6,6},3)",
            "Bonn,Oslo,Roma               9             6 ",
            "True           9             3            Trend",
            "PlanAim",
            " 100           75.5          375          Chart 1       $C$6",
        ]
    );
    let chart = chart(&ran.book);
    assert_eq!(chart.legend, Some(LegendPlace::Bottom));
    let series: Vec<_> = chart.plots.iter().flat_map(|p| &p.series).collect();
    assert_eq!(series.len(), 2);
    assert_eq!(series[1].values, [Some(5.0), Some(5.0), Some(8.0)]);
    assert_eq!((series[1].smooth, series[1].width), (true, Some(3.0)));
    assert_eq!(series[1].color, Some([255, 0, 0]));
    assert_eq!(series[1].categories, ["Bonn", "Oslo", "Roma"]);
    assert!(chart.missing.contains(&"trendlines".to_owned()));
}

#[test]
fn a_chart_of_the_file_changes_like_a_new_one() {
    let first = with_sales(
        r##"
        Range("A1:C4").Select
        ActiveSheet.Shapes.AddChart2(201, xlColumnClustered, 200, 10, 300, 200).Name = "Costs"
        "##,
    );
    let code = r##"
        Sheets("Sheet1").Activate
        ActiveSheet.ChartObjects("Costs").Activate
        ActiveChart.FullSeriesCollection(2).ChartType = xlLine
        ActiveChart.FullSeriesCollection(2).AxisGroup = 2
        ActiveChart.HasAxis(xlCategory, xlPrimary) = True
        With ActiveChart.Axes(xlValue, xlSecondary)
            .HasTitle = True
            .AxisTitle.Characters.Text = "Actual"
            .MinimumScale = 1
            .MaximumScaleIsAuto = True
            .ScaleType = xlScaleLogarithmic
            .TickLabels.Font.Bold = True
        End With
        ActiveChart.Axes(xlValue).HasMajorGridlines = False
        ActiveChart.Axes(xlCategory).ReversePlotOrder = True
        ActiveChart.Axes(xlCategory).TickLabelPosition = xlNone
        ActiveChart.HasLegend = False
        ActiveChart.PlotArea.Interior.ColorIndex = xlNone
        ActiveChart.ChartArea.Format.Fill.ForeColor.RGB = RGB(250, 250, 200)
        ActiveChart.ChartArea.Border.LineStyle = xlNone
        ActiveChart.DisplayBlanksAs = xlInterpolated
        ActiveChart.PlotVisibleOnly = False
        ActiveSheet.Shapes("Costs").IncrementLeft 30
        ActiveSheet.Shapes("Costs").ScaleWidth 1.5, msoFalse, msoScaleFromTopLeft
        ActiveChart.Parent.Name = "Both"
        Debug.Print ActiveChart.Name, ActiveSheet.ChartObjects("Both").Left, ActiveSheet.ChartObjects(1).Width
        Debug.Print ActiveChart.SeriesCollection(2).AxisGroup, ActiveChart.SeriesCollection(2).ChartType = xlLine, ActiveChart.ChartGroups.Count
        Debug.Print ActiveChart.DisplayBlanksAs = xlInterpolated, ActiveChart.PlotVisibleOnly, ActiveChart.Axes(xlValue, 2).ScaleType = xlLogarithmic
        Debug.Print ActiveChart.ChartArea.Interior.Color = RGB(250, 250, 200), ActiveChart.PlotArea.Format.Fill.Visible
        "##;
    let ran = then(&first, code);
    assert_eq!(
        ran.lines,
        [
            "Both           230           450 ",
            " 2            True           2 ",
            "True          False         True",
            "True           0 ",
        ]
    );
    let chart = chart(&ran.book);
    let kinds: Vec<_> = chart.plots.iter().map(|p| (p.kind, p.secondary)).collect();
    let none = Stacking::None;
    assert_eq!(
        kinds,
        [
            (PlotKind::Column(none), false),
            (PlotKind::Line(none), true)
        ]
    );
    assert_eq!(chart.second_axis.title, "Actual");
    assert_eq!(
        (chart.second_axis.min, chart.second_axis.log),
        (Some(1.0), Some(10.0))
    );
    assert!(
        !chart.value_axis.gridlines && chart.category_axis.reversed && chart.category_axis.bare
    );
    assert_eq!(chart.legend, None);
}

/// Runs another macro on what the first one left.
fn then(first: &Ran, code: &str) -> Ran {
    let code = format!("Sub Main()\n{code}\nEnd Sub");
    let bytes = crate::sheets::vba::sample::with_macros(
        &first.bytes,
        &[(
            "Module1",
            crate::sheets::vba::ModuleKind::Standard,
            code.as_str(),
        )],
    )
    .unwrap();
    run_on(&bytes, TestHost::default()).unwrap_or_else(|f| panic!("{f}"))
}

#[test]
fn every_type_of_chart_is_told_again() {
    let ran = with_sales(
        r##"
        Dim kind, c As Chart, out As String
        Range("A1:C4").Select
        Set c = ActiveSheet.Shapes.AddChart.Chart
        For Each kind In Array(xlBarClustered, xlBarStacked100, xlColumnStacked, xlLine, xlLineMarkers, xlLineStacked100, xlAreaStacked, xlArea, xlXYScatter, xlXYScatterSmooth, xlXYScatterSmoothNoMarkers, xlXYScatterLines, xlXYScatterLinesNoMarkers, xlDoughnut, xlPie, xlColumnClustered)
            c.ChartType = kind
            If c.ChartType <> kind Then out = out & " " & kind & "=" & c.ChartType
        Next kind
        Debug.Print "wrong:" & out, c.SeriesCollection.Count
        c.ChartType = xl3DColumn
        Debug.Print c.ChartType = xlColumnClustered
        On Error Resume Next
        c.ChartType = xlRadar
        Debug.Print Err.Number
        "##,
    );
    assert_eq!(ran.lines, ["wrong:         2 ", "True", " 1004 "]);
    assert!(ran.outcome.notes.iter().any(|n| n.contains("made flat")));
}

#[test]
fn charts_of_old_macros_move_to_a_sheet() {
    let ran = with_sales(
        r##"
        Range("A1:C4").Select
        Charts.Add
        ActiveChart.ChartType = xlColumnStacked
        ActiveChart.SetSourceData Source:=Sheets("Sheet1").Range("A1:C4"), PlotBy:=xlRows
        ActiveChart.Location Where:=xlLocationAsObject, Name:="Sheet1"
        With ActiveChart
            .HasTitle = True
            .ChartTitle.Characters.Text = "Old"
            .Axes(xlCategory, xlPrimary).HasTitle = False
            .Axes(xlValue, xlPrimary).HasTitle = True
            .Axes(xlValue, xlPrimary).AxisTitle.Characters.Text = "Value"
        End With
        Debug.Print ActiveSheet.Name, Sheets.Count, ActiveChart.SeriesCollection.Count, ActiveChart.PlotBy = xlRows
        ActiveChart.PlotBy = xlColumns
        Debug.Print ActiveChart.SeriesCollection.Count, ActiveChart.ChartType = xlColumnStacked
        ActiveSheet.ChartObjects(1).Copy
        Range("A20").Select
        ActiveSheet.Paste
        Debug.Print ActiveSheet.ChartObjects.Count, ActiveSheet.ChartObjects(2).TopLeftCell.Address, ActiveChart Is Nothing
        ActiveSheet.ChartObjects(1).Delete
        Debug.Print ActiveSheet.ChartObjects.Count, ActiveSheet.ChartObjects(1).Chart.ChartTitle.Text
        "##,
    );
    assert_eq!(
        ran.lines,
        [
            "Sheet1         3             3            True",
            " 2            True",
            " 2            $A$20         True",
            " 1            Old",
        ]
    );
    assert_eq!(charts(&ran.book, "Sheet1").len(), 1);
    assert_eq!(chart(&ran.book).value_axis.title, "Value");
}

#[test]
fn what_charts_cannot_do_is_said() {
    let ran = with_sales(
        r##"
        Dim c As Chart
        Range("A1:B4").Select
        Set c = ActiveSheet.Shapes.AddChart2(-1, xlPie).Chart
        c.SetElement msoElementDataLabelBestFit
        c.SeriesCollection(1).DataLabels.ShowPercentage = True
        c.SeriesCollection(1).DataLabels.ShowValue = False
        c.SeriesCollection(1).Points(1).Interior.Color = vbGreen
        c.ChartStyle = 26
        On Error Resume Next
        Debug.Print c.Axes(xlValue).MinimumScale
        Debug.Print Err.Description: Err.Clear
        c.SeriesCollection(5).Name = "x"
        Debug.Print Err.Description: Err.Clear
        c.SeriesCollection(1).HasErrorBars = True
        Debug.Print Err.Description: Err.Clear
        c.Parent.Delete
        c.HasTitle = True
        Debug.Print Err.Number
        "##,
    );
    assert_eq!(
        ran.lines,
        [
            "The chart does not have this axis.",
            "The chart has no such series.",
            "Macros cannot add error bars here.",
            " 424 ",
        ]
    );
    assert!(charts(&ran.book, "Sheet1").is_empty());
}

#[test]
fn charts_are_not_written_to_other_files() {
    let code =
        "Sub Main()\nActiveSheet.ChartObjects.Add(1, 1, 90, 90).Chart.Export \"a.png\"\nEnd Sub";
    let ran = run_on(&sales(code), TestHost::default());
    let text = match ran {
        Ok(ran) => ran.outcome.refused.join(" "),
        Err(fault) => fault.text,
    };
    assert!(text.contains("write other files"), "{text}");
}

#[test]
fn limits_that_nobody_set_can_be_read() {
    let ran = with_sales(
        r##"
        Dim a As Axis
        Range("A1:C4").Select
        ActiveSheet.Shapes.AddChart2 201, xlColumnClustered
        Set a = ActiveChart.Axes(xlValue)
        Debug.Print a.MinimumScale, a.MaximumScale >= 9, a.MajorUnit > 0, a.MaximumScaleIsAuto
        a.MaximumScale = a.MaximumScale * 2
        Debug.Print a.MaximumScaleIsAuto, a.MaximumScale >= 18
        "##,
    );
    assert_eq!(
        ran.lines,
        [
            " 0            True          True          True",
            "False         True"
        ]
    );
}

#[test]
fn values_in_the_chart_itself_stay_with_another_type() {
    let ran = with_sales(
        r##"
        Dim c As Chart
        Range("H9").Select
        Set c = ActiveSheet.Shapes.AddChart2(240, xlXYScatterLines).Chart
        With c.SeriesCollection.NewSeries
            .Name = "Curve"
            .XValues = Array(1, 2, 4)
            .Values = Array(1, 10, 1000)
        End With
        c.Axes(xlValue).ScaleType = xlLogarithmic
        c.Axes(xlValue).TickLabels.Font.Size = 8
        c.Axes(xlCategory).TickLabels.Orientation = 45
        Debug.Print c.ChartType = xlXYScatterLines, c.Axes(xlValue).MaximumScale, c.Axes(xlCategory).TickLabels.Orientation
        c.ChartType = xlLine
        Debug.Print c.SeriesCollection(1).Formula, c.SeriesCollection(1).Name
        c.ChartArea.Select
        Debug.Print TypeName(Selection), ActiveChart Is Nothing
        Range("A1").Select
        Debug.Print TypeName(Selection), ActiveChart Is Nothing
        "##,
    );
    assert_eq!(
        ran.lines,
        [
            "True           1000          45 ",
            "=SERIES(\"Curve\",{1,2,4},{1,10,1000},1)    Curve",
            "ChartArea     False",
            "Range         True",
        ]
    );
    let chart = chart(&ran.book);
    assert_eq!(
        chart.plots[0].series[0].values,
        [1.0, 10.0, 1000.0].map(Some)
    );
}

#[test]
fn a_protected_sheet_keeps_its_charts() {
    let ran = with_sales(
        r##"
        Range("A1:C4").Select
        ActiveSheet.Shapes.AddChart2 201, xlColumnClustered
        ActiveSheet.Protect
        On Error Resume Next
        ActiveSheet.ChartObjects(1).Chart.ChartArea.Format.Fill.ForeColor.RGB = 0
        Debug.Print Err.Number
        "##,
    );
    assert_eq!(ran.lines, [" 1004 "]);
}

/// Draws charts with many looks to `COWORK_RENDER_SAMPLE`.
#[test]
#[ignore = "writes a picture for manual review"]
fn sample_charts() {
    let Ok(to) = std::env::var("COWORK_RENDER_SAMPLE") else {
        return;
    };
    let ran = with_sales(
        r##"
        Dim kind, at As Long
        Range("A1:C4").Select
        For Each kind In Array(xlColumnClustered, xlLineMarkers, xlXYScatterSmooth, xlBarStacked, xlPie, xlAreaStacked)
            Range("A1:C4").Select
            With ActiveSheet.Shapes.AddChart2(-1, kind, 10 + (at Mod 3) * 260, 80 + (at \ 3) * 190, 250, 180).Chart
                .HasTitle = True
                .ChartTitle.Text = "Chart " & at
                .SeriesCollection(1).Format.Fill.ForeColor.RGB = RGB(0, 120, 90)
            End With
            at = at + 1
        Next kind
        With ActiveSheet.ChartObjects(1).Chart
            .SeriesCollection(2).ChartType = xlLine
            .SeriesCollection(2).AxisGroup = xlSecondary
            .SeriesCollection(2).Smooth = True
            .SeriesCollection(1).HasDataLabels = True
            .Axes(xlValue).MajorUnit = 2.5
            .Axes(xlValue, xlSecondary).HasTitle = True
        End With
        With ActiveSheet.ChartObjects(2).Chart
            .Axes(xlValue).ScaleType = xlScaleLogarithmic
            .Axes(xlCategory).TickLabelPosition = xlNone
            .SeriesCollection(1).Format.Line.Weight = 5
        End With
        "##,
    );
    let area = crate::sheets::model::Area::parse("A1:M28");
    let pages = crate::render::PageSelection::ALL;
    let drawn = crate::sheets::layout::range(&ran.bytes, "a.xlsm", Some("Sheet1"), area, pages);
    let options = crate::render::RasterOptions::default();
    let page = crate::render::rasterize(&drawn.unwrap().pages[0].page, options).unwrap();
    std::fs::write(to, crate::render::encode_png(&page).unwrap()).unwrap();
}
