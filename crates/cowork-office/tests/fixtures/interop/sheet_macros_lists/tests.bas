' The macros of the tests in Rust, on a list of their own.
Sub List()
    Sheets("More").Activate
    Range("A1:D1").Value = Array("City", "Kind", "Units", "Day")
    Range("A2:D2").Value = Array("Oslo", "Low", 10, DateSerial(2024, 1, 15))
    Range("A3:D3").Value = Array("Bonn", "High", 1, DateSerial(2024, 2, 20))
    Range("A4:D4").Value = Array("Rome", "Medium", 7, DateSerial(2024, 2, 28))
    Range("A5:D5").Value = Array("Oslo", "High", 4, DateSerial(2023, 2, 1))
    Range("A6:D6").Value = Array("", "Low", 5, DateSerial(2024, 3, 5))
    Range("A4").Interior.Color = RGB(255, 255, 0)
    Range("B3").Font.Color = RGB(255, 0, 0)
End Sub

Sub Hidden(Title)
    Dim r As Long, s As String
    For r = 2 To 6
        If Rows(r).Hidden Then s = s & " " & r
    Next
    Debug.Print Title & ":" & s
End Sub

Sub T_recorded_sort_1()
    List
    Range("A1:D6").Select
    ActiveWorkbook.Worksheets("More").Sort.SortFields.Clear
    ActiveWorkbook.Worksheets("More").Sort.SortFields.Add2 Key:=Range("B2:B6"), _
    SortOn:=xlSortOnValues, Order:=xlAscending, CustomOrder:="Low,Medium,High", _
    DataOption:=xlSortNormal
    ActiveWorkbook.Worksheets("More").Sort.SortFields.Add2 Key:=Range("C2:C6"), _
    SortOn:=xlSortOnValues, Order:=xlDescending, DataOption:=xlSortNormal
    With ActiveWorkbook.Worksheets("More").Sort
    .SetRange Range("A1:D6")
    .Header = xlYes
    .MatchCase = False
    .Orientation = xlTopToBottom
    .SortMethod = xlPinYin
    .Apply
    End With
End Sub

Sub T_recorded_sort_2()
    List
    Range("A1:D6").Select
    ActiveWorkbook.Worksheets("More").Sort.SortFields.Clear
    ActiveWorkbook.Worksheets("More").Sort.SortFields.Add(Range("A2:A6"), _
    xlSortOnCellColor, xlAscending, , xlSortNormal).SortOnValue.Color = RGB(255, 255, 0)
    With ActiveWorkbook.Worksheets("More").Sort
    .SetRange Range("A1:D6")
    .Header = xlYes
    .MatchCase = False
    .Orientation = xlTopToBottom
    .SortMethod = xlPinYin
    .Apply
    End With
End Sub

Sub T_recorded_sort_3()
    List
    Range("A1:D6").Select
    ActiveWorkbook.Worksheets("More").Sort.SortFields.Clear
    ActiveWorkbook.Worksheets("More").Sort.SortFields.Add(Range("B2:B6"), _
    xlSortOnFontColor, xlDescending, , xlSortNormal).SortOnValue.Color = RGB(255, 0, 0)
    With ActiveWorkbook.Worksheets("More").Sort
    .SetRange Range("A1:D6")
    .Header = xlYes
    .MatchCase = False
    .Orientation = xlTopToBottom
    .SortMethod = xlPinYin
    .Apply
    End With
End Sub

Sub T_sort_by_several_keys()
    List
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
End Sub

Sub T_recorded_filters()
    List
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=1, Criteria1:="Oslo"
    Hidden 1
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=1, Criteria1:="=*o*", Operator:=xlAnd
    Hidden 2
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=1, Criteria1:="<>*o*"
    Hidden 3
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=1, Criteria1:="="
    Hidden 4
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=1, Criteria1:="<>"
    Hidden 5
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=3, Criteria1:=">=5", Operator:=xlAnd, Criteria2:="<10"
    Hidden 6
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=3, Criteria1:="=1", Operator:=xlOr, Criteria2:="=4"
    Hidden 7
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=1, Criteria1:=Array("Bonn", "Rome", "="), Operator:=xlFilterValues
    Hidden 8
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=3, Criteria1:="2", Operator:=xlTop10Items
    Hidden 9
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=3, Criteria1:="40", Operator:=xlBottom10Percent
    Hidden 10
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=1, Criteria1:=RGB(255, 255, 0), Operator:=xlFilterCellColor
    Hidden 11
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=1, Operator:=xlFilterNoFill
    Hidden 12
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=2, Criteria1:=RGB(255, 0, 0), Operator:=xlFilterFontColor
    Hidden 13
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=4, Operator:=xlFilterValues, Criteria2:=Array(1, "2/29/2024")
    Hidden 14
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=4, Operator:=xlFilterValues, Criteria2:=Array(0, "1/1/2023", 2, "3/5/2024")
    Hidden 15
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=4, Criteria1:=xlFilterAllDatesInPeriodFebruary, Operator:=xlFilterDynamic
    Hidden 16
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=4, Criteria1:=">=2/1/2024", Operator:=xlAnd, Criteria2:="<=2/29/2024"
    Hidden 17
    ActiveSheet.AutoFilterMode = False
    Rows("1:1").Select
    Selection.AutoFilter
    ActiveSheet.Range("$A$1:$D$6").AutoFilter Field:=3, Criteria1:=xlFilterAboveAverage, Operator:=xlFilterDynamic
    Hidden 18
    ActiveSheet.AutoFilterMode = False
End Sub

Sub T_filters_are_read_changed_and_cleared()
    List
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
End Sub

Sub T_tables_have_filters_of_their_own()
    List
    ActiveSheet.ListObjects.Add(xlSrcRange, Range("$A$1:$D$6"), , xlYes).Name = "Trips"
    ActiveSheet.ListObjects("Trips").Range.AutoFilter Field:=2, Criteria1:="High"
    Debug.Print ActiveSheet.ListObjects("Trips").AutoFilter.Filters(2).Criteria1, ActiveSheet.AutoFilterMode
    Debug.Print ActiveSheet.ListObjects("Trips").DataBodyRange.SpecialCells(xlCellTypeVisible).Address
End Sub

Sub T_recorded_advanced_filters_run()
    List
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
End Sub

Sub T_criteria_can_be_formulas()
    List
    Range("F2").Formula = "=AND(C2>AVERAGE($C$2:$C$6),D2>DATE(2024,1,31))"
    Range("A1:D6").AdvancedFilter xlFilterCopy, Range("F1:F2"), Range("H1:H1")
End Sub

Sub T_recorded_subtotals_run()
    List
    Range("A6").Value = "Rome"
    Range("A1:D6").Sort Range("A1"), Header:=xlYes
    Range("A1:D6").Select
    Selection.Subtotal GroupBy:=1, Function:=xlSum, TotalList:=Array(3), _
    Replace:=True, PageBreaks:=True, SummaryBelowData:=True
    Debug.Print Range("A3").Value; Range("C3").Formula; Range("C10").Value; Range("A3").Font.Bold
End Sub

Sub T_recorded_subtotals_run_2()
    List
    Range("A6").Value = "Rome"
    Range("A1:D6").Sort Range("A1"), Header:=xlYes
    Range("A1").Subtotal 1, xlCount, Array(2), SummaryBelowData:=xlSummaryAbove
    Debug.Print Range("A2").Value; Range("B2").Value; Range("A3").Value
    Range("A1").Subtotal 1, xlAverage, Array(3, 2)
    Debug.Print Range("A3").Value; ActiveSheet.UsedRange.Rows.Count
    Range("A1:D10").RemoveSubtotal
End Sub

Sub T_recorded_consolidations_run()
    List
    Range("F1:H1").Value = Array("Kind", "Units", "More")
    Range("F2:H2").Value = Array("High", 100, 1)
    Range("F3:H3").Value = Array("New", 5, 2)
    Range("J1").Select
    Selection.Consolidate Sources:=Array("More!R1C2:R6C3", "More!R1C6:R3C8"), _
    Function:=xlSum, TopRow:=True, LeftColumn:=True, CreateLinks:=False
    Range("J10").Consolidate Array("'More'!R2C3:R3C3", "R4C3:R5C3"), xlMax
End Sub

Sub T_goals_and_series()
    Sheets("More").Activate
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
End Sub

Sub T_tables_change_in_every_way()
    Sheets("More").Activate
    Range("A1:E1").Value = Array("Name", "City", "Units", "Price", "Total")
    Range("A2:D2").Value = Array("Pears", "Rome", 4, 2.5)
    Range("A3:D3").Value = Array("Apples", "Oslo", 10, 1.25)
    Range("A4:D4").Value = Array("Plums", "Rome", 7, 3)
    Range("A5:D5").Value = Array("Figs", "Bonn", 1, 8)
    Range("E2:E4").Formula = "=C2*D2"
    Range("E5").Value = 8

    ActiveSheet.ListObjects.Add(xlSrcRange, Range("$A$1:$E$5"), , xlYes).Name = "Table1"
    Range("G1").Formula = "=SUM(Table1[Units])"
    With ActiveSheet.ListObjects("Table1")
    .Name = "Orders"
    .TableStyle = "TableStyleLight9"
    .ShowTableStyleFirstColumn = True
    .ShowTableStyleRowStripes = False
    .ShowTotals = True
    .ListColumns("Units").TotalsCalculation = xlTotalsCalculationSum
    .ListColumns("Price").TotalsCalculation = xlTotalsCalculationAverage
    .ShowAutoFilterDropDown = False
    .ListColumns.Add(3).Name = "Note"
    .ListColumns("City").Delete
    Debug.Print .ListColumns("Units").TotalsCalculation, .TotalsRowRange.Address, .ShowAutoFilter
    End With
    Range("Orders[Units]").Select
    Debug.Print Selection.Address, Range("G1").Formula, Range("G1").Value
End Sub

Sub T_tables_can_be_taken_apart()
    Sheets("More").Activate
    Range("A1:E1").Value = Array("Name", "City", "Units", "Price", "Total")
    Range("A2:D2").Value = Array("Pears", "Rome", 4, 2.5)
    Range("A3:D3").Value = Array("Apples", "Oslo", 10, 1.25)
    Range("A4:D4").Value = Array("Plums", "Rome", 7, 3)
    Range("A5:D5").Value = Array("Figs", "Bonn", 1, 8)
    Range("E2:E5").Formula = "=C2*D2"

    ActiveSheet.ListObjects.Add(xlSrcRange, Range("A2:E5"), , xlNo).Name = "Plain"
    Range("G1").Formula = "=SUM(Plain[Column3])"
    ActiveSheet.ListObjects("Plain").Unlist
    Debug.Print ActiveSheet.ListObjects.Count, Range("G1").Formula
    Range("K1").Select
    Range("K1").Value = 3
    Range("L1").Value = 4
    ActiveSheet.ListObjects.Add(xlSrcRange, Range("K1:L2"), , xlYes).Delete
End Sub

Sub T_tables_of_the_file()
    Sheets("More").Activate
    Range("A1:E1").Value = Array("Name", "City", "Units", "Price", "Total")
    Range("A2:D2").Value = Array("Pears", "Rome", 4, 2.5)
    Range("A3:D3").Value = Array("Apples", "Oslo", 10, 1.25)
    Range("A4:D4").Value = Array("Plums", "Rome", 7, 3)
    Range("A5:D5").Value = Array("Figs", "Bonn", 1, 8)
    Range("E2:E5").Formula = "=C2*D2"
    ActiveSheet.ListObjects.Add(xlSrcRange, Range("A1:E5"), , xlYes).Name = "Food"
    Range("G2").Formula = "=SUM(Food[Units])"

    Dim t As ListObject
    Set t = ActiveSheet.ListObjects("Food")
    t.Name = "Fruit"
    Range("G1").Formula = "=SUM(Fruit[Units])"
    t.ListRows(1).Delete
    t.ListRows.Add
    t.Range.AutoFilter Field:=2, Criteria1:="Oslo"
    Debug.Print t.ShowAutoFilter, t.Range.Address, Range("G2").Formula
    t.AutoFilter.ShowAllData
    t.Resize Range("A1:D8")
    t.TableStyle = ""
    t.HeaderRowRange(1, 1).Value = "Fruit"
    Debug.Print t.ListColumns(1).Name, t.ListColumns.Count, t.DataBodyRange.Rows.Count
    t.DataBodyRange.Delete
    Debug.Print t.Range.Address, t.TableStyle = ""
End Sub
