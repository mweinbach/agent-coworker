//! Macros that sort, filter, and group lists, mostly as Excel records them.

use super::excel::{Ran, cells, run_on, save};
use super::*;
use crate::sheets::model::{Area, Sheet};

const LIST: &str = r##"[
    {"op": "set", "range": "Sheet1!A1", "values": [
        ["City", "Kind", "Units", "Day"],
        ["Oslo", "Low", 10, "2024-01-15"],
        ["Bonn", "High", 1, "2024-02-20"],
        ["Rome", "Medium", 7, "2024-02-28"],
        ["Oslo", "High", 4, "2023-02-01"],
        ["", "Low", 5, "2024-03-05"]
    ]},
    {"op": "format", "range": "Sheet1!A4", "fill": "#FFFF00"},
    {"op": "format", "range": "Sheet1!B3", "color": "#FF0000"}
]"##;

/// Runs a macro in a workbook with one sheet that has some cells.
fn run_with(ops: &str, code: &str) -> Ran {
    let code = format!("Sub Main()\n{code}\nEnd Sub");
    let modules = [("Module1", ModuleKind::Standard, code.as_str())];
    let bytes = with_macros(&blank_xlsx(&["Sheet1".into()]).unwrap(), &modules).unwrap();
    let bytes = if ops.is_empty() {
        bytes
    } else {
        save(&bytes, &serde_json::from_str(ops).unwrap())
    };
    run_on(&bytes, TestHost::default()).unwrap_or_else(|f| panic!("{f}"))
}

fn run_list(code: &str) -> Ran {
    run_with(LIST, code)
}

fn run(code: &str) -> Ran {
    run_with("", code)
}

fn hidden(sheet: &Sheet) -> Vec<u32> {
    let rows = sheet.rows.iter().filter(|(_, r)| r.hidden);
    rows.map(|(row, _)| row + 1).collect()
}

/// The rows that a filter hides after a macro.
fn filtered(code: &str) -> Vec<u32> {
    let ran = run_list(code);
    hidden(&ran.book.sheets[0])
}

#[test]
fn recorded_sorts_run() {
    let start = "
        Range(\"A1:D6\").Select
        ActiveWorkbook.Worksheets(\"Sheet1\").Sort.SortFields.Clear";
    let end = "
        With ActiveWorkbook.Worksheets(\"Sheet1\").Sort
            .SetRange Range(\"A1:D6\")
            .Header = xlYes
            .MatchCase = False
            .Orientation = xlTopToBottom
            .SortMethod = xlPinYin
            .Apply
        End With";
    for (fields, expected) in [
        (
            "ActiveWorkbook.Worksheets(\"Sheet1\").Sort.SortFields.Add2 Key:=Range(\"B2:B6\"), _
                SortOn:=xlSortOnValues, Order:=xlAscending, CustomOrder:=\"Low,Medium,High\", _
                DataOption:=xlSortNormal
            ActiveWorkbook.Worksheets(\"Sheet1\").Sort.SortFields.Add2 Key:=Range(\"C2:C6\"), _
                SortOn:=xlSortOnValues, Order:=xlDescending, DataOption:=xlSortNormal",
            "Low|10/Low|5/Medium|7/High|4/High|1",
        ),
        (
            "ActiveWorkbook.Worksheets(\"Sheet1\").Sort.SortFields.Add(Range(\"A2:A6\"), _
                xlSortOnCellColor, xlAscending, , xlSortNormal).SortOnValue.Color = RGB(255, 255, 0)",
            "Medium|7/Low|10/High|1/High|4/Low|5",
        ),
        (
            "ActiveWorkbook.Worksheets(\"Sheet1\").Sort.SortFields.Add(Range(\"B2:B6\"), _
                xlSortOnFontColor, xlDescending, , xlSortNormal).SortOnValue.Color = RGB(255, 0, 0)",
            "Low|10/Medium|7/High|4/Low|5/High|1",
        ),
    ] {
        let ran = run_list(&format!("{start}\n{fields}\n{end}"));
        assert_eq!(cells(&ran.book, "Sheet1", "B2:C6"), expected, "{fields}");
    }
}

#[test]
fn ranges_sort_by_several_keys_names_and_columns() {
    let ran = run_list(
        r##"
        Range("A1:D6").Sort Key1:=Range("A1"), Order1:=xlAscending, Key2:=Range("C1"), _
            Order2:=xlDescending, Header:=xlYes, OrderCustom:=1, MatchCase:=False, _
            Orientation:=xlTopToBottom, DataOption1:=xlSortNormal
        Debug.Print Range("A2"); Range("C3"); Range("C4"); Range("A5"); Range("A6") = ""
        Range("A1:D6").Sort "Units", xlAscending, Header:=xlGuess
        Debug.Print Range("C2"); Range("C6")
        Range("F1:H1").Value = Array("c", "a", "b")
        Range("F2:H2").Value = Array(3, 1, 2)
        Range("F3").Formula = "=F2*10"
        Range("F1:H3").Sort Key1:=Range("F1"), Order1:=xlAscending, Header:=xlNo, Orientation:=xlLeftToRight
        Debug.Print Range("F1"); Range("G2"); Range("H1"); Range("H3").Formula
        Application.AddCustomList Array("Rome", "Oslo", "Bonn")
        Range("A2:D6").Sort Range("A2"), OrderCustom:=Application.CustomListCount + 1
        Debug.Print Range("A2"); Range("A3"); Range("A5")
        Range("J1:J4").Value = Application.Transpose(Array("b", "A", "a", "B"))
        Range("J1:J4").Sort Range("J1"), MatchCase:=True
        Debug.Print Range("J1"); Range("J2"); Range("J3"); Range("J4")
    "##,
    );
    assert_eq!(
        ran.lines,
        [
            "Bonn 10  4 RomeTrue",
            " 1  10 ",
            "a 2 c=H2*10",
            "RomeOsloBonn",
            "aAbB"
        ]
    );
}

#[test]
fn recorded_filters_run() {
    for (criteria, rows) in [
        ("1, Criteria1:=\"Oslo\"", vec![3, 4, 6]),
        ("1, Criteria1:=\"=*o*\", Operator:=xlAnd", vec![6]),
        ("1, Criteria1:=\"<>*o*\"", vec![2, 3, 4, 5]),
        ("1, Criteria1:=\"=\"", vec![2, 3, 4, 5]),
        ("1, Criteria1:=\"<>\"", vec![6]),
        (
            "3, Criteria1:=\">=5\", Operator:=xlAnd, Criteria2:=\"<10\"",
            vec![2, 3, 5],
        ),
        (
            "3, Criteria1:=\"=1\", Operator:=xlOr, Criteria2:=\"=4\"",
            vec![2, 4, 6],
        ),
        (
            "1, Criteria1:=Array(\"Bonn\", \"Rome\", \"=\"), Operator:=xlFilterValues",
            vec![2, 5],
        ),
        ("3, Criteria1:=\"2\", Operator:=xlTop10Items", vec![3, 5, 6]),
        (
            "3, Criteria1:=\"40\", Operator:=xlBottom10Percent",
            vec![2, 4, 6],
        ),
        (
            "1, Criteria1:=RGB(255, 255, 0), Operator:=xlFilterCellColor",
            vec![2, 3, 5, 6],
        ),
        ("1, Operator:=xlFilterNoFill", vec![4]),
        (
            "2, Criteria1:=RGB(255, 0, 0), Operator:=xlFilterFontColor",
            vec![2, 4, 5, 6],
        ),
        (
            "4, Operator:=xlFilterValues, Criteria2:=Array(1, \"2/29/2024\")",
            vec![2, 5, 6],
        ),
        (
            "4, Operator:=xlFilterValues, Criteria2:=Array(0, \"1/1/2023\", 2, \"3/5/2024\")",
            vec![2, 3, 4],
        ),
        (
            "4, Criteria1:=xlFilterAllDatesInPeriodFebruary, Operator:=xlFilterDynamic",
            vec![2, 6],
        ),
        (
            "4, Criteria1:=\">=2/1/2024\", Operator:=xlAnd, Criteria2:=\"<=2/29/2024\"",
            vec![2, 5, 6],
        ),
        (
            "3, Criteria1:=xlFilterAboveAverage, Operator:=xlFilterDynamic",
            vec![3, 5, 6],
        ),
    ] {
        let code = format!(
            "Rows(\"1:1\").Select\nSelection.AutoFilter\nActiveSheet.Range(\"$A$1:$D$6\").AutoFilter Field:={criteria}"
        );
        assert_eq!(filtered(&code), rows, "{criteria}");
    }
}

#[test]
fn filters_are_read_changed_and_cleared() {
    let ran = run_list(
        r##"
        Range("A1").AutoFilter 1, "Oslo"
        Range("A1").AutoFilter 3, ">5", xlOr, "=1", False
        With ActiveSheet.AutoFilter
            Debug.Print .Range.Address, .Filters.Count, .FilterMode
            Debug.Print .Filters(1).On, .Filters(1).Criteria1, .Filters(1).Operator
            Debug.Print .Filters(2).On, .Filters(3).Criteria2, .Filters(3).Operator
        End With
        Debug.Print ActiveSheet.FilterMode, Application.WorksheetFunction.Subtotal(109, Range("C2:C6"))
        Range("C2").Value = 2
        ActiveSheet.AutoFilter.ApplyFilter
        On Error Resume Next
        Debug.Print Range("A2:A6").SpecialCells(xlCellTypeVisible).Address
        Debug.Print Err.Description
        ActiveSheet.ShowAllData
        Debug.Print ActiveSheet.FilterMode, ActiveSheet.AutoFilterMode
        Range("A1").AutoFilter
        Debug.Print ActiveSheet.AutoFilterMode
    "##,
    );
    assert_eq!(
        ran.lines,
        [
            "$A$1:$D$6      4            True",
            "True          =Oslo          0 ",
            "False         =1             2 ",
            "True           10 ",
            "No cells were found.",
            "False         True",
            "False",
        ]
    );
    assert!(hidden(&ran.book.sheets[0]).is_empty());
}

#[test]
fn tables_have_filters_of_their_own() {
    let ran = run_list(
        r##"
        ActiveSheet.ListObjects.Add(xlSrcRange, Range("$A$1:$D$6"), , xlYes).Name = "Trips"
        ActiveSheet.ListObjects("Trips").Range.AutoFilter Field:=2, Criteria1:="High"
        Debug.Print ActiveSheet.ListObjects("Trips").AutoFilter.Filters(2).Criteria1, ActiveSheet.AutoFilterMode
        Debug.Print ActiveSheet.ListObjects("Trips").DataBodyRange.SpecialCells(xlCellTypeVisible).Address
    "##,
    );
    assert_eq!(ran.lines, ["=High         False", "$A$3:$D$3,$A$5:$D$5"]);
    let sheet = &ran.book.sheets[0];
    assert_eq!(hidden(sheet), [2, 4, 6]);
    assert_eq!(sheet.tables[0].filter_rules.len(), 1);
}

#[test]
fn rows_and_columns_are_grouped() {
    let ran = run(r##"
        Range("A6").Formula = "=SUM(A2:A5)"
        Rows("2:5").Select
        Selection.Rows.Group
        Rows("3:4").Group
        Columns("B:C").Select
        Selection.Columns.Group
        Debug.Print Rows(3).OutlineLevel, Rows(2).OutlineLevel, Rows(6).OutlineLevel, Columns("C").OutlineLevel
        ActiveSheet.Outline.ShowLevels RowLevels:=1
        Debug.Print Rows(2).Hidden, Rows(6).ShowDetail
        ActiveSheet.Outline.ShowLevels RowLevels:=2
        Debug.Print Rows(2).Hidden, Rows(3).Hidden, Rows(6).ShowDetail, Rows(5).ShowDetail
        Columns("D").ShowDetail = False
        Rows("3:4").Ungroup
        Debug.Print Rows(3).OutlineLevel, Rows(3).Hidden, Columns("B").Hidden
        ActiveSheet.Outline.SummaryRow = xlAbove
        Debug.Print ActiveSheet.Outline.SummaryRow, ActiveSheet.Outline.SummaryColumn = xlRight
        For i = 10 To 12: Rows(i).OutlineLevel = 2: Next i
    "##);
    assert_eq!(
        ran.lines,
        [
            " 3             2             1             2 ",
            "True          False",
            "False         True          True          False",
            " 2            True          True",
            " 0            True",
        ]
    );
    let sheet = &ran.book.sheets[0];
    let level = |row: u32| sheet.rows.get(row).map_or(0, |r| r.level);
    assert_eq!(
        [level(1), level(4), level(5), level(9), level(11)],
        [1, 1, 0, 1, 1]
    );
    let column = |col: u32| sheet.column(col).map(|c| (c.level, c.hidden, c.collapsed));
    assert_eq!(column(1), Some((1, true, false)));
    assert_eq!(column(3), Some((0, false, true)));
    assert!(sheet.summary_above && !sheet.summary_left);

    let ran = run("
        Rows(\"2:5\").Group
        Rows(6).ShowDetail = False
        Columns(\"B:C\").Group
        Cells.ClearOutline
    ");
    let sheet = &ran.book.sheets[0];
    assert!(sheet.rows.iter().all(|(_, r)| r.level == 0 && !r.hidden));
    assert!(sheet.columns.iter().all(|c| c.level == 0 && !c.hidden));
}

#[test]
fn outlines_follow_the_formulas() {
    let ran = run(r##"
        Range("A1:C2").Value = 1
        Range("A3:C3").Formula = "=SUM(A1:A2)"
        Range("A4:C5").Value = 1
        Range("A6:C6").Formula = "=SUM(A4:A5)"
        Range("D1:D6").Formula = "=SUM(A1:C1)"
        Range("A1:D6").AutoOutline
        Debug.Print Rows(1).OutlineLevel; Rows(3).OutlineLevel; Rows(5).OutlineLevel; Columns(3).OutlineLevel
    "##);
    assert_eq!(ran.lines, [" 2  1  2  2 "]);
    assert_eq!(ran.book.sheets[0].used_area(), Area::parse("A1:D6"));
}

#[test]
fn recorded_advanced_filters_run() {
    let ran = run_list(
        r##"
        Range("F1:G1").Value = Array("City", "Units")
        Range("F2").Value = "O": Range("G2").Value = ">5"
        Range("F3").Value = "bonn"
        Range("A1:D6").AdvancedFilter Action:=xlFilterInPlace, CriteriaRange:=Range("F1:G3"), Unique:=False
        Debug.Print Range("A2:A6").SpecialCells(xlCellTypeVisible).Address, ActiveSheet.FilterMode
        ActiveSheet.ShowAllData
        Debug.Print Rows(4).Hidden, ActiveSheet.FilterMode
        Range("A1:D6").AdvancedFilter Action:=xlFilterCopy, CriteriaRange:=Range("F1:G2"), CopyToRange:=Range("I1"), Unique:=False
        Range("I10:J10").Value = Array("Units", "City")
        Range("F2").Value = "'=Oslo": Range("G2").ClearContents
        Range("A1:D6").AdvancedFilter xlFilterCopy, Range("F1:F2"), Range("I10:J10")
        Range("A1:A6").AdvancedFilter Action:=xlFilterCopy, CopyToRange:=Range("P1"), Unique:=True
    "##,
    );
    assert_eq!(ran.lines, ["$A$2:$A$3     True", "False         False"]);
    let book = &ran.book;
    assert_eq!(
        cells(book, "Sheet1", "I1:L2"),
        "City|Kind|Units|Day/Oslo|Low|10|2024-01-15"
    );
    assert_eq!(
        cells(book, "Sheet1", "I10:J13"),
        "Units|City/10|Oslo/4|Oslo/|"
    );
    assert_eq!(cells(book, "Sheet1", "P1:P6"), "City/Oslo/Bonn/Rome//");
}

#[test]
fn criteria_can_be_formulas() {
    let ran = run_list(
        r##"
        Range("F2").Formula = "=AND(C2>AVERAGE($C$2:$C$6),D2>DATE(2024,1,31))"
        Range("A1:D6").AdvancedFilter xlFilterCopy, Range("F1:F2"), Range("H1:H1")
    "##,
    );
    assert_eq!(
        cells(&ran.book, "Sheet1", "H1:K3"),
        "City|Kind|Units|Day/Rome|Medium|7|2024-02-28/|||"
    );
}

#[test]
fn recorded_subtotals_run() {
    let ran = run_list(
        r##"
        Range("A6").Value = "Rome"
        Range("A1:D6").Sort Range("A1"), Header:=xlYes
        Range("A1:D6").Select
        Selection.Subtotal GroupBy:=1, Function:=xlSum, TotalList:=Array(3), _
            Replace:=True, PageBreaks:=True, SummaryBelowData:=True
        Debug.Print Range("A3").Value; Range("C3").Formula; Range("C10").Value; Range("A3").Font.Bold
        Debug.Print Rows(2).OutlineLevel; Rows(3).OutlineLevel; Rows(10).OutlineLevel
    "##,
    );
    assert_eq!(
        ran.lines,
        ["Bonn Total=SUBTOTAL(9,C2:C2) 27 True", " 3  2  1 "]
    );
    let book = &ran.book;
    assert_eq!(
        cells(book, "Sheet1", "A2:C10"),
        "Bonn|High|1/Bonn Total||1/Oslo|Low|10/Oslo|High|4/Oslo Total||14/Rome|Medium|7/Rome|Low|5/Rome Total||12/Grand Total||27"
    );
    assert_eq!(book.sheets[0].page.row_breaks, [3, 6]);
    let ran = run_list(
        r##"
        Range("A6").Value = "Rome"
        Range("A1:D6").Sort Range("A1"), Header:=xlYes
        Range("A1").Subtotal 1, xlCount, Array(2), SummaryBelowData:=xlSummaryAbove
        Debug.Print Range("A2").Value; Range("B2").Value; Range("A3").Value; Rows(4).OutlineLevel
        Range("A1").Subtotal 1, xlAverage, Array(3, 2)
        Debug.Print Range("A3").Value; ActiveSheet.UsedRange.Rows.Count
        Range("A1:D10").RemoveSubtotal
        Debug.Print Rows(3).OutlineLevel
    "##,
    );
    assert_eq!(
        ran.lines,
        ["Grand Count 5 Bonn Count 3 ", "Bonn Average 10 ", " 1 "]
    );
    assert_eq!(
        cells(&ran.book, "Sheet1", "A2:C7"),
        "Bonn|High|1/Oslo|Low|10/Oslo|High|4/Rome|Medium|7/Rome|Low|5/||"
    );
}

#[test]
fn recorded_consolidations_run() {
    let ran = run_list(
        r##"
        Range("F1:H1").Value = Array("Kind", "Units", "More")
        Range("F2:H2").Value = Array("High", 100, 1)
        Range("F3:H3").Value = Array("New", 5, 2)
        Range("J1").Select
        Selection.Consolidate Sources:=Array("Sheet1!R1C2:R6C3", "Sheet1!R1C6:R3C8"), _
            Function:=xlSum, TopRow:=True, LeftColumn:=True, CreateLinks:=False
        Range("J10").Consolidate Array("'Sheet1'!R2C3:R3C3", "R4C3:R5C3"), xlMax
    "##,
    );
    assert_eq!(
        cells(&ran.book, "Sheet1", "J1:L5"),
        "|Units|More/Low|15|/High|105|1/Medium|7|/New|5|2"
    );
    assert_eq!(cells(&ran.book, "Sheet1", "J10:J11"), "10/4");
}

#[test]
fn goals_are_sought_and_series_filled() {
    let ran = run(r##"
        Range("A1").Value = 100
        Range("A2").Formula = "=A1*1.2+5"
        Debug.Print Range("A2").GoalSeek(Goal:=245, ChangingCell:=Range("A1")), Range("A1").Value
        Range("A3").Formula = "=A1^2+1"
        Debug.Print Range("A3").GoalSeek(0, Range("A1")), Range("A1").Value
        Range("B1").Value = 3
        Range("B1:B4").DataSeries Rowcol:=xlColumns, Type:=xlLinear, Date:=xlDay, Step:=2, Trend:=False
        Range("C1").Value = 1
        Range("C1").DataSeries Rowcol:=xlColumns, Type:=xlGrowth, Step:=3, Stop:=30
        Range("D1").Value = DateSerial(2024, 1, 31)
        Range("D1:F1").DataSeries Type:=xlChronological, Date:=xlMonth
        Debug.Print Range("B4").Value; Range("C4").Value; Range("C5").Value = ""; Range("E1").Value
    "##);
    assert_eq!(
        ran.lines,
        [
            "True           200 ",
            "False          200 ",
            " 9  27 True2/29/2024",
        ]
    );
}
