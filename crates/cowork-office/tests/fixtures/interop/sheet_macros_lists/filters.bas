Sub E()
    If Err.Number <> 0 Then Debug.Print Err.Number; Err.Description
    Err.Clear
End Sub

Sub F(Title, Optional Field, Optional C1, Optional Op, Optional C2)
    Dim r As Long, s As String
    On Error Resume Next
    Range("A1:F10").AutoFilter Field, C1, Op, C2
    If Err.Number <> 0 Then s = Err.Number & Err.Description
    Err.Clear
    For r = 2 To 10
        If Not Rows(r).Hidden Then s = s & " " & r
    Next
    Debug.Print Title & ":" & s
    ActiveSheet.AutoFilterMode = False
    Err.Clear
End Sub

Sub T_criteria()
    F "text", 1, "Pears"
    F "sign", 1, "=pears"
    F "wild", 1, "=*l*"
    F "letter", 1, "?igs"
    F "not", 1, "<>*s"
    F "blank", 1, "="
    F "filled", 1, "<>"
    F "both", 3, ">=4", xlAnd, "<10"
    F "or", 3, "=1", xlOr, "=many"
    F "above text", 1, ">f"
    F "number", 3, 4
    F "price", 4, "2.5"
    F "shown", 4, "2.50"
    F "less", 4, "<2"
    F "second only", 3, , xlAnd, ">5"
    F "no criteria", 3
    F "array", 1, Array("Pears", "Figs")
    F "all but one", 2, "<>Rome", xlAnd, "<>Oslo"
End Sub

Sub T_lists()
    F "values", 1, Array("pears", "Figs"), xlFilterValues
    F "with blanks", 1, Array("Kiwis", "="), xlFilterValues
    F "signs", 1, Array("=Figs", "=Kiwis"), xlFilterValues
    F "one", 1, "Figs", xlFilterValues
    F "shown", 4, Array("2.50", "8.00"), xlFilterValues
    F "none", 1, , xlFilterValues
    F "year", 5, , xlFilterValues, Array(0, "1/1/2024")
    F "month", 5, , xlFilterValues, Array(1, "2/1/2024", 1, "7/1/2025")
    F "day", 5, , xlFilterValues, Array(2, "2/20/2024")
    F "date and blank", 5, Array("="), xlFilterValues, Array(0, "1/1/2023")
    F "odd", 5, , xlFilterValues, Array(0, "1/1/2023", 1)
End Sub

Sub T_tops_and_dates()
    F "top", 3, "2", xlTop10Items
    F "bottom", 3, 3, xlBottom10Items
    F "top part", 3, "40", xlTop10Percent
    F "bottom part", 3, 25, xlBottom10Percent
    F "default", 3, , xlTop10Items
    F "date", 5, ">=2/1/2024", xlAnd, "<=2/29/2024"
    F "one day", 5, "=2/20/2024"
    F "as number", 5, ">" & CLng(DateSerial(2024, 3, 1))
    F "average", 3, xlFilterAboveAverage, xlFilterDynamic
    F "below", 3, xlFilterBelowAverage, xlFilterDynamic
    F "quarter", 5, xlFilterAllDatesInPeriodQuarter1, xlFilterDynamic
    F "february", 5, xlFilterAllDatesInPeriodFebruary, xlFilterDynamic
End Sub

Sub T_colors()
    F "fill", 1, RGB(255, 255, 0), xlFilterCellColor
    F "no fill", 1, , xlFilterNoFill
    F "font", 2, RGB(255, 0, 0), xlFilterFontColor
    F "usual font", 2, , xlFilterAutomaticFontColor
End Sub

Sub T_refusals()
    F "far", 9, "x"
    F "zero", 0, "x"
    F "icon", 1, 1, xlFilterIcon
    F "operator", 1, "x", 77
    F "no period", 5, 999, xlFilterDynamic
    On Error Resume Next
    Debug.Print ActiveSheet.AutoFilter Is Nothing
    ActiveSheet.ShowAllData
    E
    Debug.Print ActiveSheet.AutoFilter.Range.Address
    E
    Range("A1").AutoFilter 1, "Figs"
    Debug.Print ActiveSheet.AutoFilter.Filters(9).On
    E
    Debug.Print ActiveSheet.AutoFilter.Filters(2).Criteria1
    E
    Debug.Print ActiveSheet.AutoFilter.Filters(1).Criteria2
    E
    Debug.Print ActiveSheet.AutoFilter.Nope
    E
    Debug.Print ActiveSheet.AutoFilter.Filters.Nope
    E
    Debug.Print ActiveSheet.AutoFilter.Filters(1).Nope
    E
End Sub

Sub P(n)
    With ActiveSheet.AutoFilter.Filters(n)
        Debug.Print n, .On, .Operator, .Count,
        On Error Resume Next
        If IsArray(.Criteria1) Then Debug.Print Join(.Criteria1, "/"), Else Debug.Print .Criteria1,
        Debug.Print .Criteria2,
        Err.Clear
        Debug.Print "."
    End With
End Sub

Sub T_reading()
    Range("A1").AutoFilter
    Debug.Print ActiveSheet.AutoFilterMode, ActiveSheet.FilterMode, ActiveSheet.AutoFilter.Range.Address, ActiveSheet.AutoFilter.Filters.Count
    Debug.Print TypeName(ActiveSheet.AutoFilter), TypeName(ActiveSheet.AutoFilter.Filters), TypeName(ActiveSheet.AutoFilter.Filters(1))
    Range("A1").AutoFilter 1, Array("Pears", "Figs", "="), xlFilterValues
    P 1
    Range("A1").AutoFilter 2, "<>Oslo"
    P 2
    Range("A1").AutoFilter 3, ">1", xlAnd, "<9"
    P 3
    Range("A1").AutoFilter 4, 20, xlTop10Percent
    P 4
    Range("A1").AutoFilter 5, xlFilterAllDatesInPeriodJanuary, xlFilterDynamic
    P 5
    Range("A1").AutoFilter 6, xlFilterBelowAverage, xlFilterDynamic
    P 6
    Range("A1").AutoFilter 1, RGB(255, 255, 0), xlFilterCellColor
    P 1
    Range("A1").AutoFilter 1
    Debug.Print ActiveSheet.AutoFilter.Filters(1).On, ActiveSheet.AutoFilter.FilterMode
    ActiveSheet.AutoFilter.ShowAllData
    Debug.Print ActiveSheet.FilterMode, Rows(3).Hidden
End Sub

Sub T_applying_again()
    Range("A1").AutoFilter 3, ">5"
    Range("C2").Value = 50
    ActiveSheet.AutoFilter.ApplyFilter
    Debug.Print Rows(2).Hidden, Rows(5).Hidden
    ActiveSheet.AutoFilter.Sort.SortFields.Add Range("C2:C10"), , xlDescending
    ActiveSheet.AutoFilter.Sort.SetRange Range("A1:F10")
    ActiveSheet.AutoFilter.Sort.Header = xlYes
    ActiveSheet.AutoFilter.ShowAllData
    ActiveSheet.AutoFilter.Sort.Apply
    Debug.Print Range("A2").Value, Range("C2").Value
End Sub

Sub T_visible_cells()
    Range("A1:F10").AutoFilter 2, "Rome"
    Debug.Print Range("A2:A10").SpecialCells(xlCellTypeVisible).Address
    Debug.Print WorksheetFunction.Subtotal(9, Range("C2:C10")), WorksheetFunction.Subtotal(103, Range("A2:A10"))
    Range("A1:F10").SpecialCells(xlCellTypeVisible).Copy Sheets("More").Range("A1")
    Range("A2:A10").SpecialCells(xlCellTypeVisible).EntireRow.Delete
    ActiveSheet.AutoFilterMode = False
    Debug.Print Range("A1").CurrentRegion.Address, Sheets("More").UsedRange.Address
End Sub

Sub T_buttons()
    Range("A1:F10").AutoFilter Field:=2, VisibleDropDown:=False
    Range("A1:F10").AutoFilter 3, ">5", , , False
    Debug.Print ActiveSheet.AutoFilterMode
End Sub

Sub T_from_the_names()
    Range("A1:F1").AutoFilter
    Debug.Print ActiveSheet.AutoFilter.Range.Address
    Range("A1:F1").AutoFilter
    Debug.Print ActiveSheet.AutoFilterMode
    Rows(1).AutoFilter
    Debug.Print ActiveSheet.AutoFilter.Range.Address
End Sub

Sub T_of_a_table()
    Dim t As ListObject
    Sheets("Other").Activate
    Set t = ActiveSheet.ListObjects(1)
    t.Range.AutoFilter 2, ">4"
    Debug.Print t.AutoFilter.Range.Address, t.AutoFilter.FilterMode, t.ShowAutoFilter, ActiveSheet.AutoFilterMode, ActiveSheet.FilterMode
    Debug.Print t.AutoFilter.Filters(2).Criteria1, t.DataBodyRange.SpecialCells(xlCellTypeVisible).Address
    ActiveSheet.ShowAllData
    Debug.Print t.AutoFilter.FilterMode, Rows(5).Hidden
    Range("C3").AutoFilter 1, "Nuts"
    Debug.Print Rows(3).Hidden, Rows(4).Hidden
    t.AutoFilter.ShowAllData
    t.ShowAutoFilter = False
    Debug.Print t.ShowAutoFilter, t.AutoFilter Is Nothing
End Sub
