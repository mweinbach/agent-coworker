Sub E()
    If Err.Number <> 0 Then Debug.Print Err.Number; Err.Description
    Err.Clear
End Sub

Sub P(Title)
    Dim r As Long, s As String
    For r = 1 To 10
        s = s & " " & Cells(r, 1).Text & "/" & Cells(r, 3).Text
    Next
    Debug.Print Title & ":" & s
End Sub

Sub T_one_key()
    Range("A1:F10").Sort Range("A1"), xlAscending, Header:=xlYes
    P "names"
    Debug.Print Range("F3").Formula, Range("F9").Formula
End Sub

Sub T_descending()
    Range("A1:F10").Sort Key1:=Range("C1"), Order1:=xlDescending, Header:=xlYes
    P "units"
End Sub

Sub T_three_keys()
    Range("A1:F10").Sort Range("B1"), xlAscending, Range("C1"), , xlDescending, Range("A1"), xlAscending, xlYes
    P "three"
End Sub

Sub T_without_names()
    Range("A2:F10").Sort Range("E2"), Header:=xlNo
    P "days"
End Sub

Sub T_guessed()
    Range("A1:F10").Sort Range("C1"), Header:=xlGuess
    P "guess"
    Range("C2:C8").Sort Range("C2"), Header:=xlGuess
    P "numbers"
End Sub

Sub T_by_name()
    Range("A1:F10").Sort "Units", xlDescending, Header:=xlYes
    P "name"
End Sub

Sub T_one_cell()
    Range("B4").Sort Range("D1"), Header:=xlYes
    P "region"
End Sub

Sub T_case()
    Range("A2:A10").Sort Range("A2"), MatchCase:=True, Header:=xlNo
    P "case"
    Range("A2:A10").Sort Range("A2"), xlDescending, MatchCase:=False, Header:=xlNo
    P "no case"
End Sub

Sub T_columns()
    Range("A1:F3").Sort Range("A1"), Orientation:=xlLeftToRight, Header:=xlNo
    Debug.Print Range("A1").Value, Range("B1").Value, Range("F1").Value, Range("A2").Value, Range("D3").Formula, Range("E3").Formula
End Sub

Sub T_hidden_rows()
    Rows(3).Hidden = True
    Rows(5).RowHeight = 40
    Range("A1:F10").Sort Range("C1"), Header:=xlYes
    P "hidden"
    Debug.Print Rows(3).Hidden, Rows(5).RowHeight
End Sub

Sub T_values_of_a_mix()
    Range("H1:H9").Value = Application.Transpose(Array("b", 3, True, "a", "", 1.5, False, "3", "B"))
    Range("H4").Formula = "=NA()"
    Range("H1:H9").Sort Range("H1"), Header:=xlNo
    Dim i As Long
    For i = 1 To 9: Debug.Print Range("H" & i).Text; "|";: Next
    Debug.Print
    Range("H1:H9").Sort Range("H1"), xlDescending, Header:=xlNo
    For i = 1 To 9: Debug.Print Range("H" & i).Text; "|";: Next
    Debug.Print
End Sub

Sub T_custom_lists()
    Debug.Print Application.CustomListCount, Join(Application.GetCustomListContents(1), ","), Join(Application.GetCustomListContents(4), ",")
    Application.AddCustomList Array("Rome", "Oslo", "Bonn")
    Debug.Print Application.CustomListCount, Application.GetCustomListNum(Array("Rome", "Oslo", "Bonn")), Application.GetCustomListNum(Array("x"))
    Range("A1:F10").Sort Range("B1"), Header:=xlYes, OrderCustom:=Application.CustomListCount + 1
    P "own list"
    Application.DeleteCustomList 5
    Debug.Print Application.CustomListCount
    Range("J1:J3").Value = Application.Transpose(Array("Low", "Mid", "High"))
    Application.AddCustomList Range("J1:J3")
    Debug.Print Join(Application.GetCustomListContents(5), ",")
    On Error Resume Next
    Application.DeleteCustomList 1
    E
    Debug.Print Join(Application.GetCustomListContents(9), ",")
    E
    Range("A1:F10").Sort Range("B1"), Header:=xlYes, OrderCustom:=99
    E
End Sub

Sub T_refusals()
    On Error Resume Next
    Range("A1:F10").Sort Range("H1"), Header:=xlYes
    E
    Range("A1:F10").Sort "Nope", Header:=xlYes
    E
    Range("A1:F10").Sort
    E
    ActiveSheet.Sort.Apply
    E
    ActiveSheet.Sort.SortFields(1).Order = 1
    E
    ActiveSheet.Sort.Nope
    E
    ActiveSheet.Sort.SortFields.Nope
    E
    ActiveSheet.Sort.SortFields.Add "Nope"
    E
End Sub

Sub T_sheet_sort()
    With ActiveSheet.Sort
        .SortFields.Clear
        .SortFields.Add2 Key:=Range("B2:B10"), SortOn:=xlSortOnValues, Order:=xlAscending, CustomOrder:="Oslo,Rome", DataOption:=xlSortNormal
        .SortFields.Add Key:=Range("C2"), Order:=xlDescending
        Debug.Print .SortFields.Count, .SortFields(1).Order, .SortFields(1).CustomOrder, .SortFields(1).Key.Address, .SortFields(2).SortOn, .SortFields(1).Priority
        Debug.Print TypeName(.SortFields), TypeName(.SortFields(1)), TypeName(ActiveSheet.Sort)
        .SetRange Range("A1:F10")
        .Header = xlYes
        .MatchCase = False
        .Orientation = xlTopToBottom
        .SortMethod = xlPinYin
        Debug.Print .Rng.Address, .Header, .MatchCase, .Orientation, .SortMethod
        .Apply
    End With
    P "sheet"
    With ActiveSheet.Sort.SortFields
        .Item(1).Order = xlDescending
        .Item(1).CustomOrder = ""
        .Item(2).Delete
        Debug.Print .Count
    End With
    ActiveSheet.Sort.Apply
    P "again"
    ActiveSheet.Sort.SortFields.Clear
    Debug.Print ActiveSheet.Sort.SortFields.Count
End Sub

Sub T_colors()
    With ActiveSheet.Sort
        .SortFields.Add(Range("A2:A10"), xlSortOnCellColor, xlAscending).SortOnValue.Color = RGB(0, 255, 0)
        .SortFields.Add(Range("A2:A10"), xlSortOnCellColor, xlAscending).SortOnValue.Color = RGB(255, 255, 0)
        Debug.Print .SortFields(1).SortOnValue.Color, .SortFields(1).SortOn
        .SetRange Range("A1:F10")
        .Header = xlYes
        .Apply
        P "fill"
        .SortFields.Clear
        .SortFields.Add(Range("B2:B10"), xlSortOnFontColor, xlDescending).SortOnValue.Color = vbRed
        .Apply
        P "font"
    End With
End Sub

Sub T_table_sort()
    Dim t As ListObject
    Set t = Sheets("Other").ListObjects(1)
    With t.Sort
        .SortFields.Clear
        .SortFields.Add2 Sheets("Other").Range("Stock[Count]"), xlSortOnValues, xlDescending
        .SortFields.Add2 Sheets("Other").Range("Stock[Item]")
        .Header = xlYes
        .Apply
    End With
    Debug.Print t.DataBodyRange(1, 1).Value, t.DataBodyRange(2, 1).Value, t.DataBodyRange(4, 1).Value, t.DataBodyRange(1, 4).Formula
    t.ShowTotals = True
    t.Range.Sort t.ListColumns(1).Range, xlAscending, Header:=xlYes
    Debug.Print t.DataBodyRange(1, 1).Value, t.DataBodyRange(4, 1).Value, t.TotalsRowRange(1, 1).Value
End Sub

Sub T_merged()
    Range("A4:B4").Merge
    On Error Resume Next
    Range("A1:F10").Sort Range("C1"), Header:=xlYes
    E
End Sub

Sub T_formulas()
    Range("H2:H10").Formula = "=C2+$C$3"
    Range("I2:I10").Formula = "=SUM($C$2:C2)"
    Range("A1:I10").Sort Range("C1"), Header:=xlYes
    Debug.Print Range("H2").Formula, Range("H9").Formula, Range("I2").Formula, Range("I9").Formula
End Sub

Sub T_duplicates()
    Range("A1:F10").RemoveDuplicates Columns:=1, Header:=xlYes
    P "one"
End Sub

Sub T_duplicates_by_two()
    Range("A1:F10").RemoveDuplicates Columns:=Array(1, 2), Header:=xlYes
    P "two"
    Debug.Print Range("F9").Formula, Range("A10").Value = ""
End Sub

Sub T_duplicates_without_names()
    Range("C1:C10").RemoveDuplicates 1, xlNo
    P "units"
    Range("H1:H5").Value = 1
    Range("H1:H5").RemoveDuplicates 1
    Debug.Print Range("H1").Value, Range("H2").Value = ""
    On Error Resume Next
    Range("A1:B5").RemoveDuplicates 7, xlYes
    E
End Sub
