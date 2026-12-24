Sub E()
    If Err.Number <> 0 Then Debug.Print Err.Number; Err.Description
    Err.Clear
End Sub

Sub T_add()
    Dim t As ListObject
    Set t = ActiveSheet.ListObjects.Add(xlSrcRange, Range("$A$1:$F$10"), , xlYes)
    Debug.Print TypeName(t), t.Name, t.DisplayName, t.Range.Address, t.TableStyle, t.ShowTotals, t.ShowHeaders
    Debug.Print t.HeaderRowRange.Address, t.DataBodyRange.Address, t.TotalsRowRange Is Nothing, t.SourceType, t.Active
    Debug.Print t.Parent.Name, TypeName(t.TableStyle), t.Comment, t.ShowAutoFilter, t.ShowAutoFilterDropDown
    Debug.Print t.ShowTableStyleRowStripes, t.ShowTableStyleColumnStripes, t.ShowTableStyleFirstColumn, t.ShowTableStyleLastColumn
    Debug.Print ActiveSheet.ListObjects.Count, ActiveSheet.ListObjects(1).Name, ActiveSheet.ListObjects("table2").Name
    Debug.Print Range("B3").ListObject.Name, Range("H3").ListObject Is Nothing, ActiveSheet.ListObjects(1) Is t
    Debug.Print TypeName(ActiveSheet.ListObjects), TypeName(t.ListColumns), TypeName(t.ListColumns(1)), TypeName(t.ListRows), TypeName(t.ListRows(1))
End Sub

Sub T_add_from_a_cell()
    Range("B3").Select
    ActiveSheet.ListObjects.Add , , , xlYes
    Debug.Print ActiveSheet.ListObjects(1).Range.Address
End Sub

Sub T_add_without_names()
    With ActiveSheet.ListObjects.Add(xlSrcRange, Range("A2:F10"), , xlNo)
        Debug.Print .Name, .Range.Address, .ListColumns(3).Name, Range("A2").Value, Range("A3").Value
    End With
End Sub

Sub T_add_guesses()
    ActiveSheet.ListObjects.Add(xlSrcRange, Range("A1:F10"), , xlGuess).Name = "Guess"
    Debug.Print Range("Guess[#All]").Address, ActiveSheet.ListObjects(1).ShowHeaders
End Sub

Sub T_add_with_a_style()
    With ActiveSheet.ListObjects.Add(xlSrcRange, Range("A1:C5"), , xlYes, , "TableStyleDark3")
        Debug.Print .TableStyle
        .TableStyle = "TableStyleLight1"
        Debug.Print .TableStyle
        .TableStyle = ActiveWorkbook.TableStyles("TableStyleMedium4")
        Debug.Print .TableStyle, ActiveWorkbook.TableStyles("TableStyleMedium4").Name, ActiveWorkbook.TableStyles("Mine").BuiltIn
        .TableStyle = ""
        Debug.Print .TableStyle = ""
    End With
End Sub

Sub T_add_refusals()
    On Error Resume Next
    ActiveSheet.ListObjects.Add xlSrcExternal, Range("A1:B2")
    E
    ActiveSheet.ListObjects.Add xlSrcRange, "A1:B2"
    E
    Sheets("Other").ListObjects.Add xlSrcRange, Sheets("Other").Range("C4:G9"), , xlYes
    E
    Debug.Print ActiveSheet.ListObjects(1).Name
    E
    Debug.Print ActiveSheet.ListObjects("Nope").Name
    E
    Debug.Print ActiveSheet.ListObjects(0).Name
    E
    Debug.Print ActiveSheet.ListObjects.Nope
    E
End Sub

Sub T_members()
    Dim t As ListObject, c As ListColumn, r As ListRow
    Set t = Sheets("Other").ListObjects("Stock")
    For Each c In t.ListColumns
        Debug.Print c.Index, c.Name, c.Range.Address, c.DataBodyRange.Address, c.TotalsCalculation, c.Total Is Nothing
    Next
    For Each r In t.ListRows
        Debug.Print r.Index, r.Range.Address, r.Range(1, 2).Value, r.Parent.Name
    Next
    For Each t In Sheets("Other").ListObjects
        Debug.Print t.Name, t.ListRows.Count, t.ListColumns.Count
    Next
    Debug.Print t Is Nothing
    Debug.Print Range("Stock[Count]").Address, Range("Stock[#All]").Address, Range("Stock[[#Headers],[Cost]]").Value
    Debug.Print Sheets("Other").ListObjects("Stock").ListColumns("cost").Index, Sheets("Other").ListObjects("Stock").ListColumns(4).DataBodyRange(1).Formula
End Sub

Sub T_refusals()
    Dim t As ListObject
    Set t = Sheets("Other").ListObjects("Stock")
    On Error Resume Next
    Debug.Print t.ListColumns("Nope").Name
    E
    Debug.Print t.ListColumns(9).Name
    E
    Debug.Print t.ListRows(0).Index
    E
    Debug.Print t.ListRows(99).Index
    E
    Debug.Print t.Nope
    E
    t.Nope = 1
    E
    t.Name = "a b"
    E
    t.Name = "A1"
    E
    t.Name = ""
    E
    t.Name = "Units"
    E
    Debug.Print t.Name
    t.Resize Sheets("Other").Range("B3:E6")
    E
    t.Resize Sheets("Other").Range("G2:H6")
    E
    t.ListColumns(1).Nope = 1
    E
    t.ListRows(1).Nope
    E
    t.ListColumns(1).TotalsCalculation = 77
    E
    t.QueryTable.Refresh
    E
    t.Refresh
    E
    t.Publish
    E
End Sub

Sub T_rename()
    With Sheets("Other").ListObjects("Stock")
        .Name = "Ware"
        Debug.Print .Name, Sheets("Other").Range("H2").Formula, Sheets("Other").Range("H2").Value
        .DisplayName = "Goods"
        Debug.Print .DisplayName, Sheets("Other").ListObjects(1).Name
        .Comment = "All goods"
        .AlternativeText = "Alt"
        .Summary = "Sum"
        Debug.Print .Comment, .AlternativeText, .Summary
    End With
End Sub

Sub T_add_rows()
    Dim r As ListRow
    With Sheets("Other").ListObjects("Stock")
        Set r = .ListRows.Add
        r.Range(1, 1).Value = "Screws"
        r.Range(1, 2).Value = 3
        Debug.Print r.Index, .Range.Address, r.Range(1, 4).Formula, Sheets("Other").Range("H2").Value
        Set r = .ListRows.Add(2)
        r.Range.Value = Array("Pins", 7, 2)
        Debug.Print r.Index, .Range.Address, Sheets("Other").Range("B10").Value, Sheets("Other").Range("B12").Value
        .ListRows.Add 1, False
        .ListRows.Add AlwaysInsert:=False
        Debug.Print .Range.Address, .ListRows.Count, Sheets("Other").Range("H2").Value
    End With
End Sub

Sub T_add_rows_that_push()
    Dim i As Long
    With Sheets("Other").ListObjects("Stock")
        For i = 1 To 6
            .ListRows.Add.Range(1, 1).Value = "Row" & i
        Next
        Debug.Print .Range.Address
        Debug.Print Sheets("Other").Range("B10").Value, Sheets("Other").Cells(Rows.Count, 2).End(xlUp).Address
    End With
End Sub

Sub T_add_row_refusals()
    On Error Resume Next
    With Sheets("Other").ListObjects("Stock").ListRows
        .Add 0
        E
        .Add 9
        E
        .Add -1
        E
        Debug.Print .Count
        .Nope
        E
    End With
End Sub

Sub T_delete_rows()
    With Sheets("Other").ListObjects("Stock")
        .ListRows(2).Delete
        Debug.Print .Range.Address, .ListRows(2).Range(1, 1).Value, Sheets("Other").Range("H2").Value
        .ListRows(.ListRows.Count).Delete
        Debug.Print .Range.Address, Sheets("Other").Range("B8").Value, Sheets("Other").Range("H2").Value
        Sheets("Other").Range("B3:E3").Delete xlShiftUp
        Debug.Print .Range.Address
    End With
End Sub

Sub T_delete_all_rows()
    Dim i As Long
    With Sheets("Other").ListObjects("Stock")
        For i = .ListRows.Count To 1 Step -1
            If .ListRows(i).Range(1, 2).Value = 9 Then .ListRows(i).Delete
        Next
        Debug.Print .Range.Address, Sheets("Other").Range("H2").Value
        .DataBodyRange.Delete
        Debug.Print .Range.Address
    End With
End Sub

Sub T_columns()
    With Sheets("Other").ListObjects("Stock")
        .ListColumns.Add
        Debug.Print .Range.Address, .ListColumns(5).Name
        .ListColumns.Add(2).Name = "Shelf"
        .ListColumns("Shelf").DataBodyRange.Value = "x"
        Debug.Print .Range.Address, .ListColumns(2).Name, .ListColumns("Count").Index
        .ListColumns("Cost").Name = "Price"
        Debug.Print Sheets("Other").Range("F3").Formula, Sheets("Other").Range("H2").Formula, Sheets("Other").Range("J2").Formula
        Debug.Print .Range.Address, .ListColumns.Count
    End With
End Sub

Sub T_delete_columns()
    With Sheets("Other").ListObjects("Stock")
        .ListColumns("Sum").Delete
        .ListColumns("Item").Delete
        Debug.Print .Range.Address, .ListColumns(1).Name, Sheets("Other").Range("F2").Formula, Sheets("Other").Range("G2").Formula, Sheets("Other").Range("H2").Formula
    End With
End Sub

Sub T_totals()
    Dim i As Long
    With Sheets("Other").ListObjects("Stock")
        .ShowTotals = True
        Debug.Print .ShowTotals, .TotalsRowRange.Address, .Range.Address, .DataBodyRange.Address
        For i = 0 To 8
            .ListColumns("Cost").TotalsCalculation = i
            Debug.Print .ListColumns("Cost").TotalsCalculation; .ListColumns("Cost").Total.Formula; .ListColumns("Cost").Total.Value
        Next
        .ListColumns(1).TotalsCalculation = xlTotalsCalculationCount
        .ShowTotals = False
        Debug.Print .TotalsRowRange Is Nothing, .Range.Address
        .ShowTotals = True
        Debug.Print .TotalsRowRange.Address
    End With
End Sub

Sub T_look()
    With Sheets("Other").ListObjects("Stock")
        .ShowTableStyleFirstColumn = True
        .ShowTableStyleLastColumn = True
        .ShowTableStyleRowStripes = False
        .ShowTableStyleColumnStripes = True
        .ShowAutoFilterDropDown = False
        Debug.Print .ShowTableStyleFirstColumn, .ShowTableStyleLastColumn, .ShowTableStyleRowStripes, .ShowTableStyleColumnStripes, .ShowAutoFilterDropDown
        .ShowAutoFilter = True
        Debug.Print .ShowAutoFilter
        On Error Resume Next
        .ShowHeaders = False
        E
        .ShowHeaders = True
        E
    End With
End Sub

Sub T_resize()
    With Sheets("Other").ListObjects("Stock")
        .Resize Sheets("Other").Range("B2:F9")
        Debug.Print .Range.Address, .ListColumns(5).Name, .ListRows.Count
        .Resize Sheets("Other").Range("B2:C4")
        Debug.Print .Range.Address, Sheets("Other").Range("H2").Value
    End With
End Sub

Sub T_unlist()
    Sheets("Other").ListObjects("Stock").Unlist
    Debug.Print Sheets("Other").ListObjects.Count, Sheets("Other").Range("H2").Formula, Sheets("Other").Range("B2").Value
End Sub

Sub T_delete()
    Dim t As ListObject
    Set t = Sheets("Other").ListObjects("Stock")
    t.Delete
    Debug.Print Sheets("Other").ListObjects.Count, Sheets("Other").Range("B2").Value = "", Sheets("Other").Range("B10").Value
    On Error Resume Next
    Debug.Print t.Range.Address
    E
End Sub

Sub T_select()
    Sheets("Other").Activate
    Sheets("Other").ListObjects("Stock").ListColumns("Cost").DataBodyRange.Select
    Debug.Print Selection.Address, ActiveCell.ListObject.Name
    Sheets("Other").ListObjects("Stock").Range.Select
    Range("Stock[Cost]").Select
    Selection.NumberFormat = "0.0"
    Sheets("Other").ListObjects("Stock").DataBodyRange.ClearContents
    Debug.Print Range("H2").Value
End Sub

Sub T_two_tables()
    With Sheets("Other")
        .Range("K2:L4").Value = 1
        .ListObjects.Add(xlSrcRange, .Range("K2:L4"), , xlNo).Name = "Second"
        Debug.Print .ListObjects.Count, .ListObjects(2).Name, .ListObjects("Second").Range.Address
        .ListObjects("Second").ListRows.Add
        .ListObjects("Stock").ListRows.Add 1
        Debug.Print .ListObjects("Second").Range.Address, .ListObjects("Stock").Range.Address, .Range("H2").Formula
        .ListObjects("Stock").Unlist
        Debug.Print .ListObjects(1).Name
    End With
End Sub

Sub T_whole_rows()
    With Sheets("Other")
        .Rows(4).Delete
        Debug.Print .ListObjects(1).Range.Address
        .Rows("3:4").Insert
        Debug.Print .ListObjects(1).Range.Address, .ListObjects(1).ListRows.Count
        .Columns("A").Delete
        Debug.Print .ListObjects(1).Range.Address, .Range("G2").Formula
    End With
End Sub
