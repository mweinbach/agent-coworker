' The fields, values and items of a pivot table.
Function Regions() As PivotTable
    Set Regions = Sheets("Other").PivotTables("Regions")
End Function

Sub Say(what)
    Debug.Print what; "|"; Err.Number; "|"; Err.Description
    Err.Clear
End Sub

Sub T_Lists()
    Dim pt As PivotTable, pf As PivotField
    Set pt = Regions
    pt.AddDataField pt.PivotFields("Count"), "How many"
    For Each pf In pt.PivotFields: Debug.Print pf.Name; " ";: Next
    Debug.Print
    For Each pf In pt.RowFields: Debug.Print pf.Name; " ";: Next
    Debug.Print
    For Each pf In pt.ColumnFields: Debug.Print pf.Name; " ";: Next
    Debug.Print
    For Each pf In pt.PageFields: Debug.Print pf.Name; " ";: Next
    Debug.Print
    For Each pf In pt.DataFields: Debug.Print pf.Name; " ";: Next
    Debug.Print
    For Each pf In pt.VisibleFields: Debug.Print pf.Name; " ";: Next
    Debug.Print
    For Each pf In pt.HiddenFields: Debug.Print pf.Name; " ";: Next
    Debug.Print
    Debug.Print pt.PivotFields("region").Name, pt.PivotFields("Data").Name, pt.PivotFields("values").Name, pt.PivotFields("How many").Name
    Debug.Print pt.PivotFields(pt.RowFields(1)).Name, pt.RowFields("Region").Name, pt.VisibleFields("How many").Name
End Sub

Sub T_Reads()
    Dim pf As PivotField
    For Each pf In Regions.PivotFields
        Debug.Print pf, pf.Name, pf.Caption, pf.Value, pf.SourceName, pf.Orientation, pf.DataType, pf.IsCalculated, pf.Parent.Name
        Debug.Print pf.ShowAllItems, pf.AutoSortOrder, pf.AutoSortField, pf.LayoutForm, pf.LayoutCompactRow, pf.LayoutBlankLine, pf.LayoutSubtotalLocation, pf.RepeatLabels, pf.EnableMultiplePageItems
        Debug.Print pf.PivotItems.Count, pf.ChildItems.Count, pf.PivotFilters.Count, pf.Subtotals(1), pf.Subtotals(12), UBound(pf.Subtotals), LBound(pf.Subtotals)
    Next
End Sub

Sub T_Orientation()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlPageField
    pt.PivotFields("Product").Position = 1
    Debug.Print pt.PivotFields("Product").Position, pt.PivotFields("Day").Position
    pt.PivotFields("Day").Orientation = xlColumnField
    pt.PivotFields("Day").Orientation = xlHidden
    pt.PivotFields("Count").Orientation = xlDataField
    pt.PivotFields("Region").Orientation = xlDataField
    Debug.Print pt.DataFields.Count, pt.PivotFields("Region").Orientation, pt.PivotFields("Count").Orientation
    pt.PivotFields("Sales").Orientation = xlHidden
    Debug.Print pt.DataFields.Count, pt.DataFields(1).Name, pt.DataFields(2).Name
End Sub

Sub T_BackAgain()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Region").PivotItems("North").Visible = False
    pt.PivotFields("Region").AutoSort xlDescending, "Region"
    pt.PivotFields("Region").Orientation = xlHidden
    pt.PivotFields("Region").Orientation = xlRowField
    Debug.Print pt.PivotFields("Region").PivotItems("North").Visible, pt.PivotFields("Region").AutoSortOrder
End Sub

Sub T_Captions()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Region").Caption = "Area"
    Debug.Print pt.PivotFields("Area").SourceName, pt.PivotFields("Region").Name
    pt.PivotFields("Product").Name = "Goods"
    pt.DataFields(1).Caption = "Money"
    Debug.Print pt.DataFields(1).Name, pt.PivotFields("Money").SourceName
End Sub

Sub T_RenamedValues()
    Dim pt As PivotTable, pf As PivotField
    Set pt = Regions
    Set pf = pt.DataFields(1)
    pf.Name = "One"
    pf.Name = "Two"
    pf.Function = xlCount
    Debug.Print pf.Name, pf.Function
    pt.AddDataField pt.PivotFields("Count"), "One"
    Debug.Print pf.Name, pt.DataFields("One").SourceName
    pf.Delete
    Debug.Print pt.DataFields.Count
    On Error Resume Next
    Debug.Print pf.Name
    Say "deleted"
End Sub

Sub T_Functions()
    Dim pt As PivotTable, f
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlHidden
    For Each f In Array(xlSum, xlCount, xlAverage, xlMax, xlMin, xlProduct, xlCountNums, xlStDev, xlStDevP, xlVar, xlVarP)
        pt.AddDataField pt.PivotFields("Sales"), "F" & f, f
        Debug.Print pt.DataFields("F" & f).Function = f, pt.DataFields("F" & f).Position
    Next
End Sub

Sub T_Calculations()
    Dim pt As PivotTable, c
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlHidden
    For Each c In Array(xlNoAdditionalCalculation, xlPercentOfRow, xlPercentOfColumn, xlPercentOfTotal, xlIndex, xlPercentOfParentRow, xlPercentOfParentColumn, xlRunningTotal, 12, 13, xlRankAscending, xlRankDecending)
        pt.AddDataField pt.PivotFields("Sales"), "C" & c
        pt.DataFields("C" & c).Calculation = c
        Debug.Print pt.DataFields("C" & c).Calculation, pt.DataFields("C" & c).BaseField, pt.DataFields("C" & c).BaseItem
    Next
End Sub

Sub T_Compared()
    Dim pt As PivotTable, v As PivotField
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlHidden
    pt.AddDataField pt.PivotFields("Sales"), "Before"
    Set v = pt.DataFields("Before")
    v.Calculation = xlPercentDifferenceFrom
    v.BaseField = "Region"
    v.BaseItem = "(previous)"
    Debug.Print v.BaseField, v.BaseItem
    v.NumberFormat = "0.0%"
    pt.AddDataField pt.PivotFields("Sales"), "After"
    With pt.DataFields("After")
        .Calculation = xlPercentOf
        .BaseField = "Region"
        .BaseItem = "(Next)"
        Debug.Print .BaseItem, .NumberFormat
        .BaseItem = "south"
        Debug.Print .BaseItem
        .Caption = "Of south"
    End With
    Debug.Print pt.DataFields("Of south").Calculation, pt.DataFields("Of south").BaseItem
End Sub

Sub T_ValueMembers()
    Dim pt As PivotTable, v As PivotField
    Set pt = Regions
    pt.AddDataField pt.PivotFields("Count")
    Set v = pt.DataFields(1)
    Debug.Print v, v.Name, v.Caption, v.SourceName, v.Orientation, v.Position, v.Function, v.Calculation, v.NumberFormat, v.BaseField, v.BaseItem, v.Parent.Name
    v.Position = 2
    Debug.Print v.Position, pt.DataFields(1).Name
    v.NumberFormat = "#,##0.00"
    v.NumberFormat = "general"
    v.NumberFormat = "0.000"
    Debug.Print v.DataRange.Address
    v.Orientation = xlDataField
    v.Orientation = xlHidden
    Debug.Print pt.DataFields.Count
End Sub

Sub T_OldMacros()
    With Regions.PivotFields("Count")
        .Orientation = xlDataField
        .Function = xlAverage
        .Caption = "Mean"
        .NumberFormat = "0.0"
        .Position = 1
        Debug.Print .Function = xlAverage, .NumberFormat, .Calculation, .Name, .Orientation
    End With
End Sub

Sub T_ValueNames()
    Dim pt As PivotTable
    Set pt = Regions
    Debug.Print pt.DataPivotField.Orientation, pt.DataPivotField.Name
    pt.DataPivotField.Orientation = xlRowField
    pt.AddDataField pt.PivotFields("Count")
    Debug.Print pt.DataPivotField.Orientation, pt.DataPivotField.Position, pt.DataPivotField, pt.DataPivotField.Parent.Name
    pt.DataPivotField.Position = 1
    Debug.Print pt.ColumnFields(1).Name, pt.ColumnFields.Count
    pt.DataPivotField.Orientation = xlRowField
    pt.DataPivotField.Caption = "Numbers"
    Debug.Print pt.RowFields(2).Name, pt.PivotFields("Data").Position
End Sub

Sub T_Sorting()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Region").AutoSort xlDescending, "Sum of Sales"
    Debug.Print pt.PivotFields("Region").AutoSortOrder, pt.PivotFields("Region").AutoSortField, Sheets("Other").Range("A7").Value
    pt.PivotFields("Region").AutoSort xlAscending, "Region"
    pt.PivotFields("Product").AutoSort xlDescending, "Product"
    Debug.Print pt.PivotFields("Region").AutoSortField, Sheets("Other").Range("B6").Value
    pt.PivotFields("Product").AutoSort xlManual, "Product"
    pt.PivotFields("Product").AutoSort Order:=xlAscending, Field:="Sales", PivotLine:=1
End Sub

Sub T_Subtotals()
    Dim pt As PivotTable, s, i
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlRowField
    With pt.PivotFields("Region")
        .Subtotals(2) = True
        .Subtotals(4) = True
        s = .Subtotals
        For i = 1 To 12: Debug.Print s(i); " ";: Next
        Debug.Print
        Debug.Print .Subtotals(1), .Subtotals(2), .Subtotals(4)
        .Subtotals(1) = True
        Debug.Print .Subtotals(1), .Subtotals(2)
        .Subtotals = Array(False, True, False, True)
        Debug.Print .Subtotals(1), .Subtotals(2), .Subtotals(4)
    End With
End Sub

Sub T_SubtotalsAfterLayout()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlRowField
    pt.SubtotalLocation xlAtBottom
    pt.PivotFields("Region").Subtotals = False
    pt.PivotFields("Region").Subtotals = True
End Sub

Sub T_Form()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlRowField
    pt.PivotFields("Day").Orientation = xlHidden
    With pt.PivotFields("Region")
        .LayoutForm = xlTabular
        Debug.Print .LayoutForm, .LayoutCompactRow
        .LayoutForm = xlOutline
        .LayoutSubtotalLocation = xlAtBottom
        .LayoutBlankLine = True
        .RepeatLabels = True
        .LayoutCompactRow = False
        Debug.Print .LayoutForm, .LayoutCompactRow, .LayoutSubtotalLocation, .LayoutBlankLine, .RepeatLabels
    End With
End Sub

Sub T_FormAfterLayout()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlRowField
    pt.RowAxisLayout xlTabularRow
    pt.PivotFields("Region").LayoutForm = xlOutline
    pt.RepeatAllLabels xlRepeatLabels
End Sub

Sub T_ShowAll()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlRowField
    pt.PivotFields("Product").ShowAllItems = True
    Debug.Print pt.PivotFields("Product").ShowAllItems
End Sub

Sub T_Page()
    Dim pt As PivotTable, day As PivotField
    Set pt = Regions
    Set day = pt.PivotFields("Day")
    Debug.Print day.CurrentPage, day.EnableMultiplePageItems, day.DataType
    pt.PivotFields("Product").Orientation = xlPageField
    pt.PivotFields("Product").CurrentPage = "lamp"
    Debug.Print pt.PivotFields("Product").CurrentPage.Name, pt.PivotFields("Product").CurrentPage
    Debug.Print pt.PivotFields("Product").PivotItems("Desk").Visible, pt.PivotFields("Product").PivotItems("Lamp").Visible
    pt.PivotFields("Product").EnableMultiplePageItems = True
    pt.PivotFields("Product").PivotItems("Chair").Visible = True
    Debug.Print pt.PivotFields("Product").CurrentPage, pt.PivotFields("Product").PivotItems("Desk").Visible, pt.PivotFields("Product").PivotItems("Chair").Visible
End Sub

Sub T_PageAll()
    Dim pf As PivotField
    Regions.PivotFields("Region").Orientation = xlPageField
    Set pf = Regions.PivotFields("Region")
    pf.CurrentPage = "South"
    pf.CurrentPage = "(All)"
    Debug.Print pf.CurrentPage
    pf.EnableMultiplePageItems = True
    pf.PivotItems("South").Visible = False
    Debug.Print pf.CurrentPage, pf.EnableMultiplePageItems
    pf.EnableMultiplePageItems = False
    Debug.Print pf.PivotItems("South").Visible
    pf.CurrentPage = pf.PivotItems("East")
End Sub

Sub T_Items()
    Dim pf As PivotField, pi As PivotItem
    Set pf = Regions.PivotFields("Product")
    For Each pi In pf.PivotItems
        Debug.Print pi, pi.Name, pi.Caption, pi.Value, pi.SourceName, pi.Position, pi.Visible, pi.ShowDetail, pi.DrilledDown, pi.IsCalculated, pi.Parent.Name
    Next
    For Each pi In Regions.PivotFields("Day").PivotItems
        Debug.Print pi.Name, pi.SourceName
    Next
    For Each pi In Regions.PivotFields("Count").PivotItems
        Debug.Print pi.Name, pi.Visible, pi.ShowDetail
    Next
    Debug.Print pf.PivotItems.Item(2).Name, pf.PivotItems("desk").Name, pf.PivotItems("(blank)").Position
End Sub

Sub T_ItemsMove()
    Dim pf As PivotField
    Set pf = Regions.PivotFields("Region")
    pf.AutoSort xlAscending, "Region"
    pf.PivotItems("South").Position = 1
    pf.PivotItems("East").Position = 3
    pf.PivotItems("East").Position = 99
    Debug.Print pf.PivotItems(1).Name, pf.PivotItems(2).Name, pf.PivotItems(3).Name, pf.AutoSortOrder
    pf.PivotItems("South").Visible = False
End Sub

Sub T_ItemsHideMany()
    Dim pf As PivotField, i As Long
    Set pf = Regions.PivotFields("Day")
    pf.Orientation = xlRowField
    For i = 1 To pf.PivotItems.Count - 1
        pf.PivotItems(i).Visible = False
    Next
    Debug.Print pf.PivotItems(pf.PivotItems.Count).Visible
End Sub

Sub T_ItemsClose()
    Dim pt As PivotTable, pi As PivotItem
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlRowField
    For Each pi In pt.PivotFields("Region").PivotItems
        pi.ShowDetail = (pi.Name = "South")
        pi.DrilledDown = pi.ShowDetail
    Next
End Sub

Sub T_FilterEndsHiding()
    Dim pf As PivotField
    Set pf = Regions.PivotFields("Region")
    pf.PivotFilters.Add2 xlCaptionEquals, , "North"
    pf.PivotItems("East").Visible = False
    Debug.Print pf.PivotFilters.Count
    pf.ClearManualFilter
    pf.PivotFilters.Add2 xlCaptionEquals, , "North"
    pf.ClearLabelFilters
    pf.ClearValueFilters
End Sub

Sub T_Calculated()
    Dim pt As PivotTable, pf As PivotField
    Set pt = Regions
    Set pf = pt.CalculatedFields.Add("Each", "=Sales/Count")
    Debug.Print pf.Name, pf.IsCalculated, pf.Formula, pt.CalculatedFields.Count, pt.CalculatedFields(1).Name, pt.CalculatedFields("Each").Name
    pf.Orientation = xlDataField
    Debug.Print pt.DataFields.Count, pt.DataFields(2).Name
End Sub

Sub T_GroupDates()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlHidden
    pt.PivotFields("Region").Orientation = xlHidden
    pt.PivotFields("Day").Orientation = xlRowField
    Sheets("Other").Range("A8").Group
    Debug.Print pt.RowFields.Count, pt.RowFields(1).Name, pt.RowFields(1).PivotItems.Count
End Sub

Sub T_GroupMonths()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlHidden
    pt.PivotFields("Region").Orientation = xlHidden
    pt.PivotFields("Day").Orientation = xlRowField
    Debug.Print Sheets("Other").Range("A8").Group(Start:=True, End:=True, Periods:=Array(False, False, False, False, True, False, True))
    Debug.Print pt.RowFields.Count, pt.PivotFields.Count
    Sheets("Other").Range("A7").Ungroup
    Debug.Print pt.RowFields.Count, pt.PivotFields.Count
End Sub

Sub T_GroupDays()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlHidden
    pt.PivotFields("Region").Orientation = xlHidden
    pt.PivotFields("Day").Orientation = xlRowField
    Sheets("Other").Range("A9").Group True, True, 30, Array(False, False, False, True, False, False, False)
End Sub

Sub T_GroupLabels()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlHidden
    Sheets("Other").Activate
    Range("A8:A9").Select
    Selection.Group
    Debug.Print pt.RowFields.Count, pt.RowFields(1).Name
    Range("A8").Ungroup
    Debug.Print pt.RowFields.Count
End Sub

Sub T_GroupNumbers()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlHidden
    pt.PivotFields("Count").Orientation = xlRowField
    pt.PivotFields("Region").Orientation = xlHidden
    Sheets("Other").Range("A7").Group By:=2
    Debug.Print pt.PivotFields("Count").PivotItems(2).Name, pt.PivotFields("Count").PivotItems.Count
End Sub

Sub T_GroupNumbersFrom()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlHidden
    pt.PivotFields("Count").Orientation = xlRowField
    pt.PivotFields("Region").Orientation = xlHidden
    Sheets("Other").Range("A9").Group 1, 6, 3
End Sub

Sub T_GroupRefusals()
    On Error Resume Next
    Sheets("Other").Range("B10").Group: Say "a value"
    Sheets("Other").Range("B8").Group: Say "a column"
    Regions.PivotFields("Count").Orientation = xlRowField
    Regions.PivotFields("Region").Orientation = xlHidden
    Sheets("Other").Range("A9").Group "x": Say "text"
    Sheets("Other").Range("A9").Group 5, 1, 1: Say "backwards"
    Sheets("Other").Range("A9").Group 1, 5, 0: Say "no size"
End Sub

Sub T_Settings()
    With Regions.PivotFields("Region")
        .DragToColumn = False
        .DragToData = False
        .DragToHide = False
        .DragToPage = False
        .DragToRow = False
        .LayoutPageBreak = True
        .IncludeNewItemsInFilter = True
        .EnableItemSelection = False
        .DatabaseSort = False
        .HiddenLevel = 1
        .ShowDetail = False
        .DrilledDown = False
    End With
End Sub

Sub T_Refusals()
    Dim pt As PivotTable, pf As PivotField, x
    Set pt = Regions
    Set pf = pt.PivotFields("Region")
    On Error Resume Next
    x = pt.PivotFields("Town").Name: Say "PivotFields(Town)"
    x = pt.PivotFields(0).Name: Say "PivotFields(0)"
    x = pt.PivotFields(9).Name: Say "PivotFields(9)"
    x = pt.RowFields(2).Name: Say "RowFields(2)"
    x = pt.RowFields("Product").Name: Say "RowFields(Product)"
    x = pt.RowFields("Town").Name: Say "RowFields(Town)"
    x = pt.PivotFields.Nonsense: Say "PivotFields.Nonsense"
    pt.RowFields.Add "a", "b": Say "RowFields.Add"
    pt.CalculatedFields.Add "Region", "=Sales": Say "Add Region"
    pt.CalculatedFields.Add "Bad", "=Nothing*2": Say "Add Bad"
    x = pt.CalculatedFields("Region").Name: Say "CalculatedFields(Region)"
    x = pf.Nonsense: Say "Nonsense"
    pf.Nonsense = 1: Say "Nonsense ="
    x = pf.Function: Say "Function"
    pf.Function = xlSum: Say "Function ="
    x = pf.Formula: Say "Formula"
    x = pf.CurrentPage: Say "CurrentPage"
    pf.CurrentPage = "East": Say "CurrentPage ="
    pt.PivotFields("Day").CurrentPage = "Nope": Say "CurrentPage Nope"
    x = pt.PivotFields("Count").Position: Say "Position"
    pt.PivotFields("Count").Position = 1: Say "Position ="
    pf.Position = 0: Say "Position = 0"
    pf.Position = "x": Say "Position = x"
    pf.Orientation = 9: Say "Orientation"
    pf.AutoSort 7, "Region": Say "AutoSort 7"
    pf.AutoSort 1, "Nope": Say "AutoSort Nope"
    pf.Caption = "Product": Say "Caption"
    pf.Caption = "": Say "Caption empty"
    x = pf.Subtotals(0): Say "Subtotals(0)"
    x = pf.Subtotals(13): Say "Subtotals(13)"
    pf.Subtotals(13) = True: Say "Subtotals(13) ="
    pf.Delete: Say "Delete"
    x = pf.PivotItems("Nope").Name: Say "PivotItems(Nope)"
    x = pf.PivotItems(0).Name: Say "PivotItems(0)"
    x = pf.PivotItems(9).Name: Say "PivotItems(9)"
    x = pf.PivotItems.Nonsense: Say "PivotItems.Nonsense"
    pf.PivotItems.Add "a": Say "PivotItems.Add"
    x = pf.PivotItems(1).Nonsense: Say "PivotItem.Nonsense"
    pf.PivotItems(1).Nonsense = 1: Say "PivotItem.Nonsense ="
    pf.PivotItems(1).Name = "a": Say "PivotItem.Name"
    pf.PivotItems(1).Position = 0: Say "PivotItem.Position"
    pf.PivotItems(1).Delete: Say "PivotItem.Delete"
    x = pt.PivotFields("Count").PivotItems(1).Position: Say "not listed"
    pt.PivotFields("Count").PivotItems(1).Visible = False: Say "not listed ="
    Debug.Print pt.DataFields.Count, pt.RowFields.Count
End Sub

Sub T_ValueRefusals()
    Dim pt As PivotTable, v As PivotField, x
    Set pt = Regions
    Set v = pt.DataFields(1)
    On Error Resume Next
    x = v.Nonsense: Say "Nonsense"
    v.Nonsense = 1: Say "Nonsense ="
    x = v.PivotItems.Count: Say "PivotItems"
    v.Function = 1: Say "Function"
    v.Calculation = 99: Say "Calculation"
    v.BaseField = "Nope": Say "BaseField"
    v.BaseField = "Day": Say "BaseField Day"
    v.BaseItem = "Nope": Say "BaseItem"
    v.Orientation = xlRowField: Say "Orientation"
    v.Position = 0: Say "Position"
    x = pt.DataFields(2).Name: Say "DataFields(2)"
    x = pt.DataPivotField.Position: Say "DataPivotField.Position"
    x = pt.DataPivotField.Nonsense: Say "DataPivotField.Nonsense"
    pt.DataPivotField.Nonsense = 1: Say "DataPivotField.Nonsense ="
    pt.DataPivotField.Position = 1: Say "DataPivotField.Position ="
    pt.AddDataField pt.PivotFields("Count"): Say "AddDataField"
    pt.DataPivotField.Orientation = xlPageField: Say "DataPivotField.Orientation"
    pt.DataPivotField.Position = 0: Say "DataPivotField.Position = 0"
End Sub

Sub T_ValueWithoutName()
    Regions.DataFields(1).Name = ""
End Sub

Sub T_ValueNamedAsField()
    Regions.DataFields(1).Name = "Region"
End Sub
