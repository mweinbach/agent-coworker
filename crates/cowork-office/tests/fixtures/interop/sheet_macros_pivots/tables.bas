' Pivot tables and what they are made of.
Function Regions() As PivotTable
    Set Regions = Sheets("Other").PivotTables("Regions")
End Function

Sub Say(what)
    Debug.Print what; "|"; Err.Number; "|"; Err.Description
    Err.Clear
End Sub

Sub T_Reads()
    Dim pt As PivotTable
    Set pt = Regions
    Debug.Print pt, pt.Name, pt.Value, TypeName(pt), pt.Parent.Name, pt.SourceData, pt.Version, pt.PivotTableVersion
    Debug.Print pt.RowGrand, pt.ColumnGrand, pt.TableStyle2, pt.TableStyle, pt.MergeLabels, pt.ShowTableStyleRowStripes, pt.ShowTableStyleColumnStripes
    Debug.Print pt.TableRange1.Address, pt.TableRange2.Address, pt.DataBodyRange.Address, pt.ColumnRange.Address, pt.RowRange.Address, pt.PageRange.Address, pt.DataLabelRange.Address
    Debug.Print pt.PivotFields.Count, pt.RowFields.Count, pt.ColumnFields.Count, pt.PageFields.Count, pt.DataFields.Count, pt.VisibleFields.Count, pt.HiddenFields.Count, pt.CalculatedFields.Count
    Debug.Print pt.PivotCache.SourceData, pt.PivotCache.SourceType, pt.PivotCache.Index
    Debug.Print TypeName(pt.PivotCache), TypeName(pt.PivotFields), TypeName(pt.PivotFields(1)), TypeName(pt.PivotFields(1).PivotItems), TypeName(pt.PivotFields(1).PivotItems(1)), TypeName(pt.DataPivotField), TypeName(pt.DataFields(1))
    Debug.Print TypeName(pt.PivotFields(1).PivotFilters), TypeName(Sheets("Other").PivotTables), TypeName(ThisWorkbook.PivotCaches), TypeName(ThisWorkbook.PivotCaches.Create(1, "Orders"))
    Debug.Print TypeOf pt Is PivotTable, TypeOf pt.PivotFields(1) Is PivotField, TypeOf pt.DataFields(1) Is PivotField, TypeOf pt Is Range
    Debug.Print pt Is Regions, pt.PivotFields("Region") Is pt.RowFields(1), pt.PivotFields("Region") Is pt.PivotFields("Product")
End Sub

Sub T_Settings()
    Dim pt As PivotTable
    Set pt = Regions
    Debug.Print pt.AllowMultipleFilters, pt.AltText, pt.AutoFormat, pt.CacheIndex, pt.CalculatedMembersInFilters, pt.CompactRowIndent
    Debug.Print pt.DisplayContextTooltips, pt.DisplayEmptyColumn, pt.DisplayEmptyRow, pt.DisplayImmediateItems, pt.DisplayMemberPropertyTooltips
    Debug.Print pt.EnableDataValueEditing, pt.EnableDrilldown, pt.EnableFieldDialog, pt.EnableFieldList, pt.EnableWizard, pt.EnableWriteback
    Debug.Print pt.FieldListSortAscending, pt.HasAutoFormat, pt.InGridDropZones, pt.ManualUpdate, pt.PageFieldOrder, pt.PageFieldWrapCount
    Debug.Print pt.PreserveFormatting, pt.PrintDrillIndicators, pt.PrintTitles, pt.RepeatItemsOnEachPrintedPage, pt.SaveData, pt.ShowDrillIndicators
    Debug.Print pt.SmallGrid, pt.SortUsingCustomLists, pt.SubtotalHiddenPageItems, pt.Summary, pt.TotalsAnnotation
    Debug.Print pt.CompactLayoutColumnHeader, pt.CompactLayoutRowHeader, pt.DisplayErrorString, pt.DisplayFieldCaptions, pt.DisplayNullString
    Debug.Print pt.ErrorString, pt.GrandTotalName, pt.NullString, pt.ShowTableStyleColumnHeaders, pt.ShowTableStyleRowHeaders, pt.ShowValuesRow
    pt.SmallGrid = True
    pt.PageFieldWrapCount = 3
    pt.ManualUpdate = True
    pt.NullString = "-"
    pt.GrandTotalName = "All"
    Debug.Print pt.SmallGrid, pt.PageFieldWrapCount, pt.ManualUpdate, pt.NullString, pt.GrandTotalName
End Sub

Sub T_Changes()
    With Regions
        .RowGrand = False
        .ColumnGrand = False
        Debug.Print .RowGrand, .ColumnGrand
        .MergeLabels = True
        .ShowTableStyleRowStripes = True
        .ShowTableStyleColumnStripes = True
        .TableStyle2 = "PivotStyleDark3"
        Debug.Print .MergeLabels, .ShowTableStyleRowStripes, .ShowTableStyleColumnStripes, .TableStyle
        .Name = "Areas"
        Debug.Print .Name
    End With
End Sub

Sub T_StyleRemoved()
    Regions.TableStyle2 = ""
    Debug.Print "[" & Regions.TableStyle2 & "]"
End Sub

Sub T_LayoutTabular()
    With Regions
        .PivotFields("Product").Orientation = xlRowField
        .RowAxisLayout xlTabularRow
        .RepeatAllLabels xlRepeatLabels
        .SubtotalLocation xlAtBottom
    End With
End Sub

Sub T_LayoutOutline()
    With Regions
        .PivotFields("Product").Orientation = xlRowField
        .RowAxisLayout xlOutlineRow
        .SubtotalLocation xlAtTop
        .RepeatAllLabels xlDoNotRepeatLabels
    End With
End Sub

Sub T_AddFields()
    Dim pt As PivotTable
    Set pt = Regions
    Debug.Print pt.AddFields("Product", "Region")
    Debug.Print pt.AddFields(RowFields:="Count", AddToTable:=True)
    Debug.Print pt.RowFields.Count, pt.RowFields(2).Name, pt.PageFields.Count, pt.ColumnFields(1).Name
    pt.AddFields Array("Region", "Product"), Array(), Array("Count")
    Debug.Print pt.RowFields.Count, pt.PageFields(1).Name, pt.ColumnFields.Count
End Sub

Sub T_AddFieldsWithValues()
    Dim pt As PivotTable
    Set pt = Regions
    pt.AddDataField pt.PivotFields("Count")
    pt.AddFields "Region", "Data"
    pt.AddFields Array("Region", "Values"), Array()
End Sub

Sub T_ClearFilters()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Region").PivotItems("North").Visible = False
    pt.PivotFields("Product").PivotFilters.Add xlCaptionContains, , "e"
    pt.ClearAllFilters
    Debug.Print pt.PivotFields("Region").PivotItems("North").Visible, pt.PivotFields("Product").PivotFilters.Count
End Sub

Sub T_Data()
    Dim pt As PivotTable
    Set pt = Regions
    Debug.Print pt.GetPivotData().Value, pt.GetPivotData("Sales").Value, pt.GetPivotData("Sum of Sales").Address
    Debug.Print pt.GetPivotData("Sales", "Region", "North").Value, pt.GetPivotData("Sales", "Region", "North", "Product", "Desk").Value
    On Error Resume Next
    Debug.Print pt.GetPivotData("Sales", "Region", "West").Value
    Say "no item"
    Debug.Print pt.GetPivotData("Sales", "Region").Value
    Say "half"
    Debug.Print pt.GetPivotData("Nothing").Value
    Say "no value"
    Debug.Print pt.GetPivotData("Sales", "Area", "North").Value
    Say "no field"
End Sub

Sub T_Select()
    Sheets("Other").Activate
    Regions.PivotSelect "Region[All]", xlLabelOnly
    Debug.Print Selection.Address
    Regions.PivotSelect "", xlDataAndLabel, True
    Debug.Print Selection.Address
End Sub

Sub T_Caches()
    Dim pc As PivotCache, pt As PivotTable
    Debug.Print ThisWorkbook.PivotCaches.Count, ThisWorkbook.PivotCaches(1).SourceData, ThisWorkbook.PivotCaches.Item(1).SourceType
    Set pc = Regions.PivotCache
    pc.RefreshOnFileOpen = True
    pc.MissingItemsLimit = 0
    pc.EnableRefresh = True
    pc.OptimizeCache = False
    pc.BackgroundQuery = False
    pc.MaintainConnection = True
    pc.RefreshPeriod = 0
    pc.UpgradeOnRefresh = False
    Set pt = pc.CreatePivotTable(Sheets("Other").Range("J20"), "Second")
    pt.PivotFields("Product").Orientation = xlRowField
    pt.AddDataField pt.PivotFields("Count"), , xlMax
    Debug.Print ThisWorkbook.PivotCaches.Count, Sheets("Other").PivotTables.Count
    Set pc = ThisWorkbook.PivotCaches.Add(xlDatabase, "=Orders")
    Debug.Print pc.SourceData
    Set pt = pc.CreatePivotTable("Other!R30C10", "Third")
    Debug.Print pt.SourceData, pt.Name
    For Each pc In ThisWorkbook.PivotCaches
        Debug.Print pc.Index, pc.SourceData
    Next
    For Each pt In Sheets("Other").PivotTables
        Debug.Print pt.Name
    Next
    Debug.Print Sheets("Other").PivotTables(3).Name, Sheets("Data").PivotTables.Count
End Sub

Sub T_NewSheet()
    Dim pt As PivotTable
    Set pt = ThisWorkbook.PivotCaches.Create(xlDatabase, Range("A1:E5")).CreatePivotTable("")
    Debug.Print pt.Parent.Name, pt.Name, ActiveSheet.Name, Sheets.Count
    pt.AddFields "City"
End Sub

Sub T_CreateByAddress()
    Dim pt As PivotTable
    Set pt = ThisWorkbook.PivotCaches.Create(xlDatabase, "A1:C5").CreatePivotTable("Other!R20C1")
    Debug.Print pt.Name, pt.TableRange1.Address, pt.SourceData
    Set pt = ThisWorkbook.PivotCaches.Create(xlDatabase, "Data!$A$1:$E$5").CreatePivotTable(Sheets("Other").Range("H20:J25"))
    Debug.Print pt.Name, pt.TableRange1.Address, pt.SourceData
    Set pt = ThisWorkbook.PivotCaches.Create(xlDatabase, "'Data'!R1C8:R9C12").CreatePivotTable("Other!H40", "Orders 2")
    Debug.Print pt.Name, pt.TableRange1.Address, pt.SourceData
End Sub

Sub T_ChangeSource()
    With Regions
        .SourceData = "Data!R1C8:R5C12"
        Debug.Print .SourceData, .PivotFields("Region").PivotItems.Count
        .ChangePivotCache ThisWorkbook.PivotCaches.Create(xlDatabase, "Orders")
        Debug.Print .SourceData
        .PivotCache.SourceData = "Data!R1C8:R4C12"
        Debug.Print .SourceData, .PivotFields("Region").PivotItems.Count
    End With
End Sub

Sub T_Refresh()
    Sheets("Data").Range("L2").Value = 1000
    Sheets("Data").Range("H3").Value = "West"
    Debug.Print Regions.RefreshTable
    Debug.Print Regions.GetPivotData("Sales", "Region", "West").Value
    Sheets("Data").Range("L2").Value = 1
    Regions.Update
    Debug.Print Regions.GetPivotData("Sales").Value
    Sheets("Data").Range("L2").Value = 2
    ThisWorkbook.RefreshAll
    Debug.Print Regions.GetPivotData("Sales").Value
End Sub

Sub T_CollectedChanges()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Region").PivotItems("East").Visible = False
    pt.RowGrand = False
    pt.PivotFields("Region").Caption = "Area"
    Debug.Print [Other!A6].Value, Evaluate("Other!A7").Value
    pt.PivotFields("Area").Orientation = xlColumnField
    Debug.Print Application.WorksheetFunction.CountA(Sheets("Other").Range("A5:F12"))
    pt.PivotFields("Product").Orientation = xlHidden
End Sub

Sub T_TwoTables()
    Dim a As PivotTable, b As PivotTable
    Set a = Regions
    Set b = a.PivotCache.CreatePivotTable(Sheets("Other").Range("J5"), "Second")
    b.PivotFields("Region").Orientation = xlRowField
    a.ColumnGrand = False
    b.AddDataField b.PivotFields("Count")
    a.RowGrand = False
    Sheets("Data").Range("K2").Value = 100
    b.PivotCache.Refresh
    Debug.Print b.DataBodyRange.Cells(2, 1).Value, a.TableRange1.Address
End Sub

Sub T_NothingChanges()
    Dim pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Region").Orientation = xlRowField
    pt.PivotFields("Region").PivotItems("North").Visible = True
    pt.PivotFields("Region").EnableMultiplePageItems = False
    pt.ClearAllFilters
End Sub

Sub T_Overwrites()
    Sheets("Other").Range("A14").Value = "in the way"
    Regions.PivotFields("Product").Orientation = xlRowField
    On Error Resume Next
    Debug.Print Range("A1").Value
    Say "asks"
    Application.DisplayAlerts = False
    Regions.PivotFields("Product").Orientation = xlRowField
    Debug.Print Sheets("Other").Range("A14").Value
    Say "replaces"
End Sub

Sub T_Refusals()
    Dim pt As PivotTable, x
    Set pt = Regions
    On Error Resume Next
    x = pt.Nonsense: Say "Nonsense"
    pt.Nonsense = 1: Say "Nonsense ="
    pt.ShowPages "Day": Say "ShowPages"
    pt.DrillDown 1: Say "DrillDown"
    pt.DrillUp 1: Say "DrillUp"
    pt.DrillTo 1, 2: Say "DrillTo"
    x = pt.PivotChart: Say "PivotChart"
    x = pt.PivotFormulas: Say "PivotFormulas"
    pt.ListFormulas: Say "ListFormulas"
    pt.CreateCubeFile "a": Say "CreateCubeFile"
    pt.ChangeConnection 1: Say "ChangeConnection"
    pt.RowAxisLayout 7: Say "RowAxisLayout"
    pt.SubtotalLocation 5: Say "SubtotalLocation"
    pt.RowAxisLayout 1, 2: Say "too many"
    pt.RowAxisLayout Layout:=1: Say "unknown name"
    pt.AddFields "Nothing": Say "AddFields"
    pt.AddFields 5: Say "AddFields 5"
    pt.ChangePivotCache 5: Say "ChangePivotCache"
    pt.ChangePivotCache Range("A1"): Say "ChangePivotCache range"
    pt.TableStyle2 = "Nope": Say "TableStyle2"
    pt.RowGrand = "x": Say "RowGrand"
    pt.Name = "": Say "Name"
    pt.SourceData = "Nowhere": Say "SourceData"
    pt.AddDataField pt.DataFields(1): Say "AddDataField value"
    pt.AddDataField "Nothing": Say "AddDataField"
    pt.AddDataField pt.PivotFields("Count"), , 77: Say "AddDataField function"
    pt.AddDataField pt.PivotFields("Count"), "Region": Say "AddDataField name"
    x = Sheets("Other").PivotTables(5).Name: Say "PivotTables(5)"
    x = Sheets("Other").PivotTables(0).Name: Say "PivotTables(0)"
    x = Sheets("Other").PivotTables("Nope").Name: Say "PivotTables(Nope)"
    x = Sheets("Other").PivotTables.Nonsense: Say "PivotTables.Nonsense"
    x = ThisWorkbook.PivotCaches(3).Index: Say "PivotCaches(3)"
    x = ThisWorkbook.PivotCaches.Nonsense: Say "PivotCaches.Nonsense"
    x = pt.PivotCache.Nonsense: Say "PivotCache.Nonsense"
    pt.PivotCache.Nonsense = 1: Say "PivotCache.Nonsense ="
    x = pt.PivotCache.Connection: Say "Connection"
    x = pt.PivotCache.CommandText: Say "CommandText"
    pt.PivotCache.MakeConnection: Say "MakeConnection"
    pt.PivotCache.CreatePivotChart 1: Say "CreatePivotChart"
End Sub

Sub T_RefusedCaches()
    Dim x
    On Error Resume Next
    Set x = ThisWorkbook.PivotCaches.Create(2): Say "external"
    Set x = ThisWorkbook.PivotCaches.Create(3, "a"): Say "consolidation"
    Set x = ThisWorkbook.PivotCaches.Create(4, "a"): Say "scenario"
    Set x = ThisWorkbook.PivotCaches.Create(-4148, "a"): Say "pivot table"
    Set x = ThisWorkbook.PivotCaches.Create(1): Say "nothing"
    Set x = ThisWorkbook.PivotCaches.Create(1, "Nope!R1C1:R2C2"): Say "no sheet"
    x.CreatePivotTable "Other!A30": Say "no sheet, made"
    Set x = ThisWorkbook.PivotCaches.Create(1, "Nope"): Say "no name"
    x.CreatePivotTable "Other!A30": Say "no name, made"
    Set x = ThisWorkbook.PivotCaches.Create(1, "A1"): Say "one cell"
    x.CreatePivotTable "Other!A30": Say "one cell, made"
    Set x = ThisWorkbook.PivotCaches.Create(1, "Orders"): Say "good"
    x.CreatePivotTable "Nope!A30": Say "no such place"
    x.CreatePivotTable "hello": Say "not a place"
    x.CreatePivotTable "Other!A6": Say "on another"
    x.CreatePivotTable Sheets("Other").Range("A30"), "Regions": Say "name twice"
    x.Nonsense: Say "Nonsense"
    x.Nonsense = 1: Say "Nonsense ="
    x.RefreshOnFileOpen = False: Say "setting"
    Debug.Print x.SourceData, x.RecordCount: Say "count"
    x.Refresh: Say "refresh"
    Sheets("Other").PivotTableWizard 1, "Orders", "Other!A6": Say "wizard"
End Sub

Sub T_Deleted()
    Dim pt As PivotTable, pf As PivotField
    Set pt = Regions
    Set pf = pt.PivotFields("Region")
    pt.TableRange2.Clear
    On Error Resume Next
    Debug.Print pt.Name: Say "table"
    Debug.Print pf.Name: Say "field"
    pt.RefreshTable: Say "refresh"
    pt.PivotCache.Refresh: Say "cache"
    Debug.Print Sheets("Other").PivotTables.Count
End Sub

Sub T_Ranges()
    Dim c As Range
    On Error Resume Next
    For Each c In Sheets("Other").Range("A3:F10")
        Debug.Print c.Address(False, False); " ";
        Debug.Print c.PivotTable.Name; " ";
        Debug.Print c.PivotField.Name; " ";
        Debug.Print c.PivotItem.Name; " ";
        Debug.Print Err.Description
        Err.Clear
    Next
End Sub

Sub T_RangesTabular()
    Dim c As Range, pt As PivotTable
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlRowField
    pt.PivotFields("Day").Orientation = xlHidden
    pt.AddDataField pt.PivotFields("Count")
    pt.RowAxisLayout xlTabularRow
    On Error Resume Next
    For Each c In Sheets("Other").Range("A5:D9")
        Debug.Print c.Address(False, False); " ";
        Debug.Print c.PivotField.Name; " ";
        Debug.Print c.PivotItem.Name; " ";
        Debug.Print Err.Description
        Err.Clear
    Next
End Sub
