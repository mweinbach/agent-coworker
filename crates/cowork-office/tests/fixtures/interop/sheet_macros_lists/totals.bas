Sub E()
    If Err.Number <> 0 Then Debug.Print Err.Number; Err.Description
    Err.Clear
End Sub

Sub Make()
    Range("A1:F10").Sort Range("B1"), Header:=xlYes
End Sub

Sub T_subtotals()
    Make
    Range("A1:F10").Subtotal GroupBy:=2, Function:=xlSum, TotalList:=Array(3, 6), Replace:=True, PageBreaks:=False, SummaryBelowData:=True
    Debug.Print Range("B4").Value, Range("C4").Formula, Range("B15").Value, Range("C15").Value
    Range("A1:F15").RemoveSubtotal
    Debug.Print Range("A1").CurrentRegion.Address
End Sub

Sub T_subtotals_above()
    Make
    Range("A1").Subtotal 2, xlAverage, 3, True, True, xlSummaryAbove
End Sub

Sub T_subtotals_with_pages()
    Make
    Range("A1").Subtotal 2, xlCount, Array(1), PageBreaks:=True
End Sub

Sub T_subtotals_replaced()
    Make
    Range("A1").Subtotal 2, xlSum, Array(3)
    Range("A1").Subtotal 2, xlMax, Array(3, 4)
    Range("A1").Subtotal 2, xlMin, Array(4), False
End Sub

Sub T_subtotals_of_many_kinds()
    Dim k
    For Each k In Array(xlProduct, xlCountNums, xlStDev, xlStDevP, xlVar, xlVarP)
        Range("A2:C5").Subtotal 2, k, Array(3)
        Debug.Print Cells(4, 2).Value, Cells(4, 3).Formula
    Next
End Sub

Sub T_refusals()
    On Error Resume Next
    Range("A1").Subtotal 9, xlSum, Array(3)
    E
    Range("A1").Subtotal 1, 5, Array(3)
    E
    Range("A1").Subtotal 1, xlSum, Array(0)
    E
    Range("A1:C1").Subtotal 1, xlSum, Array(2)
    E
    Range("K1").Consolidate
    E
    Range("K1").Consolidate Array("Data!A1:B2"), xlSum, , , True
    E
    Range("K1").Consolidate Array("Nope!A1"), xlSum
    E
    Range("K1").Consolidate Array("Data!A1:B2"), 3
    E
    Range("A" & Rows.Count).Consolidate Array("Data!C2:C4"), xlSum
    E
End Sub

Sub T_consolidate_by_labels()
    Range("H1").Consolidate Array("Data!R1C2:R10C4", "Other!R2C2:R6C4"), xlSum, True, True
End Sub

Sub T_consolidate_by_place()
    Sheets("More").Range("B2").Consolidate Array("Data!C2:D5", "'Other'!R3C3:R6C4"), xlAverage
    Sheets("More").Range("F2").Consolidate "Data!C2:D10", xlCount
End Sub

Sub T_consolidate_columns()
    Sheets("More").Range("B2").Consolidate Array("Data!A1:F10", "Data!C1:D4"), xlMax, True
End Sub

Sub T_consolidate_a_table()
    Sheets("More").Range("A1").Consolidate Array("Stock[#All]"), xlSum, True, True
End Sub
