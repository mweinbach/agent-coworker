' The macros of the tests in Rust, after what the macro recorder writes for a new pivot table.
Sub Recorded()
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
End Sub

Sub T_TwoSteps()
    Recorded
End Sub

Sub T_Values()
    Recorded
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
End Sub

Sub T_NameFollowsFunction()
    Recorded
    Dim pf As PivotField
    Set pf = ActiveSheet.PivotTables("PivotTable1").DataFields("Sum of Units")
    pf.Function = xlMax
    pf.NumberFormat = "0.00"
    Debug.Print pf.Name, pf.SourceName, pf.Function = xlMax
End Sub

Sub T_DifferenceFrom()
    Recorded
    With ActiveSheet.PivotTables("PivotTable1").PivotFields("Sum of Units")
        .Calculation = xlDifferenceFrom
        .BaseField = "City"
        .BaseItem = "Oslo"
    End With
End Sub

Sub T_RunningTotal()
    Recorded
    With ActiveSheet.PivotTables("PivotTable1").PivotFields("Sum of Units")
        .Calculation = xlRunningTotal
        .BaseField = "City"
    End With
End Sub

Sub T_FieldsMove()
    Recorded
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
End Sub

Sub T_ItemsHidden()
    Recorded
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
End Sub

Sub T_ItemsClosed()
    Recorded
    With ActiveSheet.PivotTables("PivotTable1").PivotFields("Name")
        .Orientation = xlRowField
        .Position = 2
    End With
    ActiveSheet.PivotTables("PivotTable1").PivotFields("City").PivotItems("Rome").ShowDetail = False
    Range("A4").Select
    ActiveCell.PivotField.PivotItems("Bonn").Position = 3
    Debug.Print ActiveCell.PivotTable.Name, Range("A5").PivotItem.Name, Range("A5").PivotField.Name
End Sub

Sub T_Layouts()
    Recorded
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
End Sub

Sub T_Refreshed()
    Recorded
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
End Sub

Sub T_Emptied()
    Recorded
    ActiveSheet.PivotTables("PivotTable1").ClearTable
    Debug.Print ActiveSheet.PivotTables(1).RowFields.Count
    ActiveSheet.PivotTables(1).PivotFields("Name").Orientation = xlRowField
End Sub

Sub T_DeletedByClear()
    Recorded
    ActiveSheet.PivotTables("PivotTable1").TableRange2.Clear
    Debug.Print ActiveSheet.PivotTables.Count
End Sub

Sub T_DeletedBySelection()
    Recorded
    ActiveSheet.PivotTables("PivotTable1").PivotSelect "", xlDataAndLabel, True
    Selection.ClearContents
    Debug.Print ActiveSheet.PivotTables.Count
End Sub

Sub T_GroupedAndCalculated()
    Recorded
    ActiveSheet.PivotTables(1).PivotFields("City").Orientation = xlHidden
    ActiveSheet.PivotTables(1).PivotFields("Price").Orientation = xlRowField
    Range("A4").Select
    Selection.Group Start:=0, End:=10, By:=5
    ActiveSheet.PivotTables("PivotTable1").CalculatedFields.Add "Worth", "=Units *Price", True
    ActiveSheet.PivotTables("PivotTable1").PivotFields("Worth").Orientation = xlDataField
End Sub

Sub T_Sources()
    Dim pc As PivotCache, pt As PivotTable
    Set pc = ThisWorkbook.PivotCaches.Create(xlDatabase, "Sizes")
    Set pt = pc.CreatePivotTable(Sheets("Other").Range("H2"), "Cities")
    Debug.Print pt.SourceData, pt.Parent.Name, TypeName(pt)
    pt.AddFields "Size"
    Set pc = ThisWorkbook.PivotCaches.Create(xlDatabase, "Sizes[#All]")
    Debug.Print pc.SourceData
End Sub

Sub T_Wizard()
    Dim pt As PivotTable
    Set pt = ThisWorkbook.PivotCaches.Create(xlDatabase, "Data!A1:E5").CreatePivotTable(Sheets("Other").Range("H2"), "Cities")
    pt.PivotFields("City").Orientation = xlRowField
    With pt.PivotFields("Units")
        .Orientation = xlDataField
        .Function = xlCount
        .Name = "How many"
    End With
    Debug.Print pt.SourceData, pt.Parent.Name, TypeName(pt), pt.DataFields(1).Caption
    pt.Name = "Towns"
    Debug.Print pt.Name, Sheets("Other").PivotTables("Towns").TableRange1.Address
    Set pt = Sheets("Data").PivotTableWizard(xlDatabase, "Data!C1:C3", Range("Data!N1"), "Two", True, False)
    Debug.Print pt.PivotFields.Count, pt.PivotFields(3).Name, pt.RowGrand, pt.ColumnGrand
End Sub

Sub T_NoField()
    Recorded
    ActiveSheet.PivotTables(1).PivotFields("Town").Orientation = xlRowField
End Sub

Sub T_NoTable()
    Recorded
    ActiveSheet.PivotTables("Nope").RefreshTable
End Sub

Sub T_InTheWay()
    Recorded
    ActiveWorkbook.PivotCaches.Create(xlDatabase, "Data!R1C1:R5C5").CreatePivotTable Sheets("Data").Range("A3")
End Sub

Sub T_FromOutside()
    ActiveWorkbook.PivotCaches.Create xlExternal
End Sub

Sub T_LastItem()
    Recorded
    With ActiveSheet.PivotTables(1).PivotFields("City")
        .PivotItems(1).Visible = False
        .PivotItems(2).Visible = False
        .PivotItems(3).Visible = False
    End With
End Sub

Sub T_Filters()
    Recorded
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
End Sub

Sub T_FiltersThatDoNotFit()
    Recorded
    On Error Resume Next
    With ActiveSheet.PivotTables(1)
        .PivotFields("Name").PivotFilters.Add2 xlCaptionEquals, , "a"
        Debug.Print Err.Number, Err.Description: Err.Clear
        .PivotFields("City").PivotFilters.Add2 xlDateToday
        Debug.Print Err.Number, Err.Description: Err.Clear
        .PivotFields("City").PivotFilters.Add2 99, , 1
        Debug.Print Err.Number, Err.Description: Err.Clear
        .PivotFields("City").PivotFilters.Add2 xlTopCount, "Nothing", 1
        Debug.Print Err.Number, Err.Description: Err.Clear
        .PivotFields("City").PivotFilters.Add2 0
        Debug.Print Err.Number, Err.Description: Err.Clear
    End With
End Sub

Sub T_MovesWithItsRows()
    Sheets("Other").Rows("1:2").Insert
    Sheets("Other").Range("A1") = "Top"
    Debug.Print Sheets("Other").PivotTables(1).TableRange1.Address
End Sub

Sub T_WrittenOver()
    On Error Resume Next
    Sheets("Other").Range("B6") = 1
    Debug.Print Err.Number, Err.Description: Err.Clear
    Sheets("Other").Range("B10") = 1
    Debug.Print Err.Number, Err.Description: Err.Clear
    Sheets("Other").Rows(7).Insert
    Debug.Print Err.Number, Err.Description: Err.Clear
    Sheets("Other").Rows(7).Delete
    Debug.Print Err.Number, Err.Description: Err.Clear
End Sub
