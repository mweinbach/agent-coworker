//! Macros that make and change pivot tables, as Excel records them.

use super::excel::{Ran, cells, run, run_on, sales};
use super::*;
use crate::sheets::pivot::{Order, Pivot, ShowAs};

/// What the macro recorder writes for a new pivot table with a field in the rows and a value.
const RECORDED: &str = r##"
    Range("A1:E5").Select
    Application.CutCopyMode = False
    Sheets.Add
    ActiveWorkbook.PivotCaches.Create(SourceType:=xlDatabase, SourceData:= _
        "Data!R1C1:R5C5", Version:=6).CreatePivotTable TableDestination:="Sheet1!R3C1", _
        TableName:="PivotTable1", DefaultVersion:=6
    Sheets("Sheet1").Select
    Cells(3, 1).Select
    With ActiveSheet.PivotTables("PivotTable1")
        .ColumnGrand = True
        .HasAutoFormat = True
        .DisplayErrorString = False
        .DisplayNullString = True
        .EnableDrilldown = True
        .ErrorString = ""
        .MergeLabels = False
        .NullString = ""
        .PageFieldOrder = 2
        .PageFieldWrapCount = 0
        .PreserveFormatting = True
        .RowGrand = True
        .SaveData = True
        .PrintTitles = False
        .RepeatItemsOnEachPrintedPage = True
        .TotalsAnnotation = False
        .CompactRowIndent = 1
        .InGridDropZones = False
        .DisplayFieldCaptions = True
        .DisplayMemberPropertyTooltips = False
        .DisplayContextTooltips = True
        .ShowDrillIndicators = True
        .PrintDrillIndicators = False
        .AllowMultipleFilters = False
        .SortUsingCustomLists = True
        .FieldListSortAscending = False
        .ShowValuesRow = False
        .CalculatedMembersInFilters = False
        .RowAxisLayout xlCompactRow
    End With
    With ActiveSheet.PivotTables("PivotTable1").PivotCache
        .RefreshOnFileOpen = False
        .MissingItemsLimit = xlMissingItemsDefault
    End With
    ActiveSheet.PivotTables("PivotTable1").RepeatAllLabels xlRepeatLabels
    With ActiveSheet.PivotTables("PivotTable1").PivotFields("City")
        .Orientation = xlRowField
        .Position = 1
    End With
    ActiveSheet.PivotTables("PivotTable1").AddDataField ActiveSheet.PivotTables( _
        "PivotTable1").PivotFields("Units"), "Sum of Units", xlSum
"##;

fn recorded(more: &str) -> Ran {
    run(&format!("{RECORDED}{more}"))
}

fn pivot(ran: &Ran) -> &Pivot {
    &ran.book.sheets[ran.book.sheet_index("Sheet1").unwrap()].pivots[0]
}

/// The kinds of operations that a macro left.
fn kinds(ran: &Ran) -> Vec<&str> {
    ran.outcome
        .ops
        .iter()
        .filter_map(|op| op["op"].as_str())
        .collect()
}

fn fault(more: &str) -> Fault {
    let code = format!("Sub Main()\n{RECORDED}{more}\nEnd Sub");
    match run_on(&sales(&code), TestHost::default()) {
        Ok(_) => panic!("the macro did not fail"),
        Err(fault) => fault,
    }
}

#[test]
fn a_recorded_pivot_table_is_made_in_two_steps() {
    let ran = recorded("");
    assert_eq!(
        cells(&ran.book, "Sheet1", "A3:B7"),
        "Row Labels|Sum of Units/Bonn|1/Oslo|10/Rome|11/Grand Total|22"
    );
    assert_eq!(pivot(&ran).name, "PivotTable1");
    // All settings together are one change, so the pivot table is not worked out for each.
    assert_eq!(kinds(&ran), ["add_sheet", "create_pivot", "change_pivot"]);
    assert_eq!(ran.outcome.notes, Vec::<String>::new());
}

#[test]
fn values_get_functions_names_and_formats() {
    let ran = recorded(
        r##"
        With ActiveSheet.PivotTables("PivotTable1").PivotFields("Sum of Units")
            .Caption = "Average of Units"
            .Function = xlAverage
            .NumberFormat = "0.0"
        End With
        ActiveSheet.PivotTables("PivotTable1").AddDataField ActiveSheet.PivotTables( _
            "PivotTable1").PivotFields("Units"), "Share", xlSum
        With ActiveSheet.PivotTables("PivotTable1").PivotFields("Share")
            .Calculation = xlPercentOfTotal
            .NumberFormat = "0%"
        End With
        With ActiveSheet.PivotTables("PivotTable1").DataPivotField
            Debug.Print .Orientation = xlColumnField, .Position
        End With
        Debug.Print ActiveSheet.PivotTables(1).DataFields.Count, ActiveSheet.PivotTables(1).DataFields(2).Name
        Debug.Print ActiveSheet.PivotTables(1).PivotFields("Share").Calculation = xlPercentOfTotal
    "##,
    );
    assert_eq!(
        cells(&ran.book, "Sheet1", "A3:C7"),
        "Row Labels|Average of Units|Share/Bonn|1.0|5%/Oslo|10.0|45%/Rome|5.5|50%/Grand Total|5.5|100%"
    );
    assert_eq!(
        ran.lines,
        ["True           1 ", " 2            Share", "True"]
    );
    assert_eq!(pivot(&ran).data[1].show_as, ShowAs::PercentOfTotal);
}

#[test]
fn a_function_changes_the_name_that_excel_made_up() {
    let ran = recorded(
        r##"
        Dim pf As PivotField
        Set pf = ActiveSheet.PivotTables("PivotTable1").DataFields("Sum of Units")
        pf.Function = xlMax
        pf.NumberFormat = "0.00"
        Debug.Print pf.Name, pf.SourceName, pf.Function = xlMax
    "##,
    );
    assert_eq!(ran.lines, ["Max of Units  Units         True"]);
    assert_eq!(
        cells(&ran.book, "Sheet1", "B3:B5"),
        "Max of Units/1.00/10.00"
    );
}

#[test]
fn values_are_compared_with_a_field_and_an_item() {
    let ran = recorded(
        r##"
        With ActiveSheet.PivotTables("PivotTable1").PivotFields("Sum of Units")
            .Calculation = xlDifferenceFrom
            .BaseField = "City"
            .BaseItem = "Oslo"
        End With
    "##,
    );
    assert_eq!(cells(&ran.book, "Sheet1", "A4:B6"), "Bonn|-9/Oslo|/Rome|1");
    let ran = recorded(
        r##"
        With ActiveSheet.PivotTables("PivotTable1").PivotFields("Sum of Units")
            .Calculation = xlRunningTotal
            .BaseField = "City"
        End With
    "##,
    );
    assert_eq!(
        cells(&ran.book, "Sheet1", "A4:B6"),
        "Bonn|1/Oslo|11/Rome|22"
    );
}

#[test]
fn fields_move_between_rows_columns_and_filters() {
    let ran = recorded(
        r##"
        With ActiveSheet.PivotTables("PivotTable1").PivotFields("Name")
            .Orientation = xlRowField
            .Position = 1
        End With
        With ActiveSheet.PivotTables("PivotTable1").PivotFields("City")
            Debug.Print .Orientation = xlRowField, .Position
            .Orientation = xlPageField
            .Position = 1
        End With
        ActiveSheet.PivotTables("PivotTable1").PivotFields("City").ClearAllFilters
        ActiveSheet.PivotTables("PivotTable1").PivotFields("City").CurrentPage = "Rome"
        Debug.Print ActiveSheet.PivotTables(1).PivotFields("City").CurrentPage.Name
        Debug.Print ActiveSheet.PivotTables(1).TableRange1.Address, ActiveSheet.PivotTables(1).TableRange2.Address
    "##,
    );
    assert_eq!(
        cells(&ran.book, "Sheet1", "A1:B6"),
        "City|Rome/|/Row Labels|Sum of Units/Pears|4/Plums|7/Grand Total|11"
    );
    assert_eq!(
        ran.lines,
        ["True           2 ", "Rome", "$A$3:$B$6     $A$1:$B$6"]
    );
}

#[test]
fn items_are_hidden_moved_and_closed() {
    let ran = recorded(
        r##"
        Dim pi As PivotItem, pf As PivotField
        Set pf = ActiveSheet.PivotTables("PivotTable1").PivotFields("City")
        With pf
            .PivotItems("Bonn").Visible = False
        End With
        For Each pi In pf.PivotItems
            Debug.Print pi.Name; pi.Visible;
        Next pi
        Debug.Print pf.PivotItems.Count
        pf.PivotItems("Rome").Position = 1
        On Error Resume Next
        pf.PivotItems("Rome").Visible = False
        pf.PivotItems("Oslo").Visible = False
        Debug.Print Err.Number, pf.PivotItems("Oslo").Visible
    "##,
    );
    assert_eq!(
        ran.lines,
        ["BonnFalseOsloTrueRomeTrue 3 ", " 1004         True"]
    );
    assert_eq!(
        cells(&ran.book, "Sheet1", "A3:B5"),
        "Row Labels|Sum of Units/Oslo|10/Grand Total|10"
    );
    let ran = recorded(
        r##"
        With ActiveSheet.PivotTables("PivotTable1").PivotFields("Name")
            .Orientation = xlRowField
            .Position = 2
        End With
        ActiveSheet.PivotTables("PivotTable1").PivotFields("City").PivotItems("Rome").ShowDetail = False
        Range("A4").Select
        ActiveCell.PivotField.PivotItems("Bonn").Position = 3
        Debug.Print ActiveCell.PivotTable.Name, Range("A5").PivotItem.Name, Range("A5").PivotField.Name
    "##,
    );
    assert_eq!(ran.lines, ["PivotTable1   Apples        Name"]);
    assert_eq!(
        cells(&ran.book, "Sheet1", "A3:B9"),
        "Row Labels|Sum of Units/Oslo|10/Apples|10/Rome|11/Bonn|1/Figs|1/Grand Total|22"
    );
}

#[test]
fn layouts_subtotals_totals_and_styles_are_set() {
    let ran = recorded(
        r##"
        With ActiveSheet.PivotTables("PivotTable1").PivotFields("Name")
            .Orientation = xlRowField
            .Position = 2
        End With
        ActiveSheet.PivotTables("PivotTable1").RowAxisLayout xlTabularRow
        ActiveSheet.PivotTables("PivotTable1").PivotFields("City").Subtotals = Array( _
            False, False, False, False, False, False, False, False, False, False, False, False)
        ActiveSheet.PivotTables("PivotTable1").PivotFields("City").RepeatLabels = True
        With ActiveSheet.PivotTables("PivotTable1")
            .ColumnGrand = False
            .TableStyle2 = "PivotStyleMedium9"
            .ShowTableStyleRowStripes = True
        End With
        ActiveSheet.PivotTables("PivotTable1").PivotFields("City").AutoSort xlDescending, "Sum of Units"
        Debug.Print ActiveSheet.PivotTables(1).RowRange.Address, ActiveSheet.PivotTables(1).DataBodyRange.Address
    "##,
    );
    assert_eq!(
        cells(&ran.book, "Sheet1", "A3:C7"),
        "City|Name|Sum of Units/Rome|Pears|4/Rome|Plums|7/Oslo|Apples|10/Bonn|Figs|1"
    );
    assert_eq!(ran.lines, ["$A$3:$B$7     $C$4:$C$7"]);
    let pivot = pivot(&ran);
    assert_eq!(pivot.style.name.as_deref(), Some("PivotStyleMedium9"));
    assert!(pivot.style.row_stripes && !pivot.total_row && pivot.total_column);
    assert_eq!(pivot.fields[1].order, Order::Descending);
}

#[test]
fn a_pivot_table_is_refreshed_and_gets_other_data() {
    let ran = recorded(
        r##"
        Sheets("Data").Range("C2").Value = 40
        ActiveSheet.PivotTables("PivotTable1").PivotCache.Refresh
        Debug.Print ActiveSheet.Range("B7").Value
        Sheets("Data").Range("C2").Value = 4
        ActiveWorkbook.RefreshAll
        Debug.Print ActiveSheet.Range("B7").Value
        ActiveSheet.PivotTables("PivotTable1").ChangePivotCache ActiveWorkbook. _
            PivotCaches.Create(SourceType:=xlDatabase, SourceData:=Sheets("Data").Range("A1:C3"), Version:=6)
        Debug.Print ActiveSheet.PivotTables(1).SourceData
        Debug.Print ActiveSheet.PivotTables(1).GetPivotData("Units", "City", "Oslo").Value
    "##,
    );
    assert_eq!(ran.lines, [" 58 ", " 22 ", "Data!R1C1:R3C3", " 10 "]);
    assert_eq!(
        cells(&ran.book, "Sheet1", "A3:B6"),
        "Row Labels|Sum of Units/Oslo|10/Rome|4/Grand Total|14"
    );
}

#[test]
fn a_pivot_table_is_emptied_and_deleted() {
    let ran = recorded(
        r##"
        ActiveSheet.PivotTables("PivotTable1").ClearTable
        Debug.Print ActiveSheet.PivotTables(1).RowFields.Count
        ActiveSheet.PivotTables(1).PivotFields("Name").Orientation = xlRowField
    "##,
    );
    assert_eq!(ran.lines, [" 0 "]);
    assert_eq!(pivot(&ran).data, []);
    for deletion in [
        "ActiveSheet.PivotTables(\"PivotTable1\").TableRange2.Clear",
        "ActiveSheet.PivotTables(\"PivotTable1\").PivotSelect \"\", xlDataAndLabel, True\nSelection.ClearContents",
    ] {
        let ran = recorded(&format!(
            "{deletion}\nDebug.Print ActiveSheet.PivotTables.Count"
        ));
        assert_eq!(ran.lines, [" 0 "], "{deletion}");
        assert_eq!(cells(&ran.book, "Sheet1", "A3:B4"), "|/|");
    }
}

#[test]
fn numbers_are_grouped_and_fields_calculated() {
    let ran = recorded(
        r##"
        ActiveSheet.PivotTables(1).PivotFields("City").Orientation = xlHidden
        ActiveSheet.PivotTables(1).PivotFields("Price").Orientation = xlRowField
        Range("A4").Select
        Selection.Group Start:=0, End:=10, By:=5
        ActiveSheet.PivotTables("PivotTable1").CalculatedFields.Add "Worth", "=Units *Price", True
        ActiveSheet.PivotTables("PivotTable1").PivotFields("Worth").Orientation = xlDataField
    "##,
    );
    assert_eq!(
        cells(&ran.book, "Sheet1", "A3:C6"),
        "Row Labels|Sum of Units|Sum of Worth/0-5|21|141.75/5-10|1|8/Grand Total|22|324.5"
    );
}

#[test]
fn a_table_and_a_whole_column_range_are_sources() {
    let ran = run(r##"
        Dim pc As PivotCache, pt As PivotTable
        Sheets("Data").ListObjects.Add(xlSrcRange, Range("A1:E5"), , xlYes).Name = "Sales"
        Set pc = ThisWorkbook.PivotCaches.Create(xlDatabase, "Sales")
        Set pt = pc.CreatePivotTable(Sheets("Other").Range("B2"), "Cities")
        pt.PivotFields("City").Orientation = xlRowField
        With pt.PivotFields("Units")
            .Orientation = xlDataField
            .Function = xlCount
            .Name = "How many"
        End With
        Debug.Print pt.SourceData, pt.Parent.Name, TypeName(pt), pt.DataFields(1).Caption
        pt.Name = "Towns"
        Debug.Print pt.Name, Sheets("Other").PivotTables("Towns").TableRange1.Address
        Set pt = Sheets("Data").PivotTableWizard(xlDatabase, "Data!C1:C3", Range("Data!H1"), "Two")
        Debug.Print pt.PivotFields.Count, pt.PivotFields(3).Name
    "##);
    assert_eq!(
        ran.lines,
        [
            "Sales         Other         PivotTable    How many",
            "Towns         $B$2:$C$6",
            " 3            Units"
        ]
    );
    assert_eq!(
        cells(&ran.book, "Other", "B2:C6"),
        "Row Labels|How many/Bonn|1/Oslo|1/Rome|2/Grand Total|4"
    );
}

#[test]
fn mistakes_have_plain_errors() {
    let text = |more: &str| fault(more).text;
    assert_eq!(
        text("ActiveSheet.PivotTables(1).PivotFields(\"Town\").Orientation = xlRowField"),
        "The pivot table has no field \"Town\". It has \"Name\", \"City\", \"Units\", \"Price\", \"Total\"."
    );
    assert_eq!(
        text("ActiveSheet.PivotTables(\"Nope\").RefreshTable"),
        "There is no such pivot table on the sheet \"Sheet1\"."
    );
    assert!(
        text("ActiveWorkbook.PivotCaches.Create(xlDatabase, \"Data!R1C1:R5C5\").CreatePivotTable Sheets(\"Data\").Range(\"A3\")")
            .contains("Clear them first")
    );
    assert!(text("ActiveWorkbook.PivotCaches.Create xlExternal").contains("outside"));
    let hidden = "With ActiveSheet.PivotTables(1).PivotFields(\"City\")\n.PivotItems(1).Visible = False\n.PivotItems(2).Visible = False\n.PivotItems(3).Visible = False\nEnd With";
    assert_eq!(
        text(hidden),
        "At least one item of \"City\" has to be shown."
    );
}

#[test]
fn filters_by_name_value_and_rank_choose_the_rows() {
    let ran = recorded(
        r##"
        Dim city As PivotField
        Set city = ActiveSheet.PivotTables("PivotTable1").PivotFields("City")
        city.PivotFilters.Add2 Type:=xlCaptionBeginsWith, Value1:="R"
        Debug.Print city.PivotFilters.Count, city.PivotFilters(1).FilterType = xlCaptionBeginsWith, _
            city.PivotFilters(1).Value1, Range("A4").Value, Range("A5").Value
        city.PivotFilters.Add Type:=xlValueIsGreaterThan, _
            DataField:=ActiveSheet.PivotTables("PivotTable1").PivotFields("Sum of Units"), Value1:=1000
        Debug.Print city.PivotFilters.Count, Range("A4").Value
        city.PivotFilters(1).Delete
        Debug.Print city.PivotFilters.Count
        city.AutoShow xlAutomatic, xlTop, 1, "Sum of Units"
        Debug.Print city.PivotFilters(1).FilterType = xlTopCount, city.PivotFilters(1).Value1, _
            city.PivotFilters(1).DataField.Name, Range("A5").Value
        city.ClearAllFilters
        Debug.Print city.PivotFilters.Count
        ActiveSheet.PivotTables(1).AllowMultipleFilters = True
        city.PivotFilters.Add2 xlCaptionContains, , "o"
        city.PivotFilters.Add2 xlBottomCount, ActiveSheet.PivotTables(1).DataFields(1), 1
        Debug.Print city.PivotFilters.Count
    "##,
    );
    assert_eq!(
        ran.lines,
        [
            " 1            True          R             Rome          Grand Total",
            " 1            Grand Total",
            " 0 ",
            "True           1            Sum of Units  Grand Total",
            " 0 ",
            " 2 ",
        ]
    );
    assert_eq!(pivot(&ran).filters.len(), 2);
}

#[test]
fn a_filter_that_does_not_fit_says_why_and_changes_nothing() {
    for (code, words) in [
        (
            "PivotFields(\"Name\").PivotFilters.Add2 xlCaptionEquals, , \"a\"",
            "in the rows or columns",
        ),
        (
            "PivotFields(\"City\").PivotFilters.Add2 xlDateToday",
            "no dates",
        ),
        (
            "PivotFields(\"City\").PivotFilters.Add2 99, , 1",
            "no such filter",
        ),
        (
            "PivotFields(\"City\").PivotFilters.Add2 xlTopCount, \"Nothing\", 1",
            "Nothing",
        ),
    ] {
        let fault = fault(&format!("ActiveSheet.PivotTables(1).{code}"));
        assert!(fault.text.contains(words), "{code}: {}", fault.text);
    }
}
