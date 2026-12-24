' Filters of pivot fields.
Function Regions() As PivotTable
    Set Regions = Sheets("Other").PivotTables("Regions")
End Function

Sub Say(what)
    Debug.Print what; "|"; Err.Number; "|"; Err.Description
    Err.Clear
End Sub

Sub T_Labels()
    Dim pf As PivotField, t
    Set pf = Regions.PivotFields("Region")
    On Error Resume Next
    For t = 15 To 28
        pf.PivotFilters.Add2 t, , "East", "North"
        Debug.Print pf.PivotFilters(1).FilterType, pf.PivotFilters(1).Value1, pf.PivotFilters(1).Value2, Regions.TableRange1.Rows.Count, Sheets("Other").Range("A7").Value
        Say t
    Next
End Sub

Sub T_Values()
    Dim pf As PivotField, t
    Set pf = Regions.PivotFields("Region")
    On Error Resume Next
    For t = 1 To 14
        pf.PivotFilters.Add2 Type:=t, DataField:="Sum of Sales", Value1:=IIf(t < 5, 2, 344), Value2:=700
        Debug.Print pf.PivotFilters(1).FilterType, pf.PivotFilters(1).Value1, pf.PivotFilters(1).Value2, pf.PivotFilters(1).DataField.Name, Regions.TableRange1.Rows.Count
        Say t
    Next
End Sub

Sub T_Dates()
    Dim pt As PivotTable, pf As PivotField, t
    Set pt = Regions
    pt.PivotFields("Product").Orientation = xlHidden
    Set pf = pt.PivotFields("Day")
    pf.Orientation = xlRowField
    pt.PivotFields("Region").Orientation = xlHidden
    On Error Resume Next
    For t = 29 To 36
        pf.PivotFilters.Add2 t, , "2026-01-20", #5/22/2026#
        Debug.Print pf.PivotFilters(1).FilterType, pf.PivotFilters(1).Value1, pf.PivotFilters(1).Value2, pt.TableRange1.Rows.Count
        Say t
    Next
    For t = 53 To 68
        pf.PivotFilters.Add2 t
        Debug.Print pf.PivotFilters(1).FilterType, pt.TableRange1.Rows.Count
        Say t
    Next
End Sub

Sub T_DateNumber()
    With Regions
        .PivotFields("Day").Orientation = xlRowField
        .PivotFields("Day").PivotFilters.Add xlAfter, , 46100
        Debug.Print .PivotFields("Day").PivotFilters(1).Value1, .PivotFields("Day").PivotFilters(1).FilterType = xlAfter
    End With
End Sub

Sub T_Members()
    Dim f
    Regions.PivotFields("Region").PivotFilters.Add xlTopCount, Regions.DataFields(1), 2
    Set f = Regions.PivotFields("Region").PivotFilters(1)
    Debug.Print f.PivotField.PivotFilters.Item(1).Order
    Debug.Print f.Active, f.Order, f.FilterType, f.Value1, f.Value2, f.DataField, f.PivotField.Name, f.Parent.Name, TypeName(f)
    Debug.Print Regions.PivotFields("Region").PivotFilters.Parent.Name, TypeName(Regions.PivotFields("Region").PivotFilters)
    For Each f In Regions.PivotFields("Region").PivotFilters
        Debug.Print f.FilterType
    Next
    f.Delete
    On Error Resume Next
    Debug.Print f.Order: Say "deleted"
End Sub

Sub T_NoDataField()
    Dim f
    Set f = Regions.PivotFields("Region").PivotFilters.Add2(xlCaptionBeginsWith, , "N")
    Debug.Print f.DataField Is Nothing, f.Value1, IsEmpty(f.Value2)
End Sub

Sub T_Several()
    Dim pf As PivotField
    Set pf = Regions.PivotFields("Region")
    Regions.AllowMultipleFilters = True
    pf.PivotFilters.Add2 xlCaptionContains, , "t"
    pf.PivotFilters.Add2 xlValueIsLessThan, "Sum of Sales", 500
    pf.PivotFilters.Add2 xlCaptionContains, , "s"
    Debug.Print pf.PivotFilters.Count, pf.PivotFilters(1).FilterType, pf.PivotFilters(2).FilterType
    pf.PivotFilters(1).Delete
    Debug.Print pf.PivotFilters.Count, pf.PivotFilters(1).Value1
    Regions.AllowMultipleFilters = False
    pf.PivotFilters.Add2 xlValueIsLessThan, "Sum of Sales", 500
    Debug.Print pf.PivotFilters.Count
End Sub

Sub T_AutoShow()
    Dim pf As PivotField
    Set pf = Regions.PivotFields("Region")
    pf.AutoShow xlAutomatic, xlBottom, 2, "Sum of Sales"
    Debug.Print pf.PivotFilters(1).FilterType, pf.PivotFilters(1).Value1
    pf.AutoShow xlManual, xlTop, 1, "Sum of Sales"
    Debug.Print pf.PivotFilters.Count
    On Error Resume Next
    pf.AutoShow 5: Say "type"
    pf.AutoShow xlAutomatic, 5: Say "range"
    pf.AutoShow xlAutomatic, xlTop, 0, "Sum of Sales": Say "count"
    pf.AutoShow: Say "nothing given"
    Regions.PivotFields("Day").AutoShow xlAutomatic, xlTop, 1, "Sum of Sales": Say "a filter"
End Sub

Sub T_Refusals()
    Dim pf As PivotField, x
    Set pf = Regions.PivotFields("Region")
    On Error Resume Next
    pf.PivotFilters.Add2: Say "nothing given"
    pf.PivotFilters.Add2 69: Say "69"
    pf.PivotFilters.Add2 -5: Say "-5"
    pf.PivotFilters.Add2 "x": Say "x"
    pf.PivotFilters.Add2 1: Say "no count"
    pf.PivotFilters.Add2 1, "Sum of Sales", "x": Say "count x"
    pf.PivotFilters.Add2 1, "Sum of Sales", -2: Say "count -2"
    pf.PivotFilters.Add2 3, "Sum of Sales", 200: Say "200 percent"
    pf.PivotFilters.Add2 7, "Sum of Sales": Say "no value"
    pf.PivotFilters.Add2 7, , 5: Say "no field"
    pf.PivotFilters.Add2 13, "Sum of Sales", 5: Say "one end"
    pf.PivotFilters.Add2 15: Say "no label"
    pf.PivotFilters.Add2 29, , "hello": Say "no date"
    pf.PivotFilters.Add2 29, , "2026-01-01": Say "field without dates"
    x = pf.PivotFilters(1).Order: Say "Item(1)"
    x = pf.PivotFilters(0).Order: Say "Item(0)"
    x = pf.PivotFilters.Nonsense: Say "Nonsense"
    pf.PivotFilters.Add2 15, , "East": Say "good"
    x = pf.PivotFilters(1).Nonsense: Say "PivotFilter.Nonsense"
    pf.PivotFilters(1).Value1 = "a": Say "Value1 ="
    Regions.PivotFields("Day").PivotFilters.Add2 15, , "a": Say "in the filters"
    Regions.PivotFields("Count").PivotFilters.Add2 15, , "a": Say "nowhere"
End Sub
