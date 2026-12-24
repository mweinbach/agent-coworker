Sub E(what As String)
    If Err.Number <> 0 Then Debug.Print what & ": " & Err.Number & " " & Err.Description Else Debug.Print what & " is fine"
    Err.Clear
End Sub

Sub T_copy()
    Range("A1:B2").Copy Range("G1")
    Range("E2").Copy Destination:=Range("H5:H7")
    Range("C2:C3").Copy Range("J1:K4")
    Range("A1,C1").Copy Range("G10"): Range("A1:B1,A3:B3").Copy Range("G12")
    Rows(2).Copy Rows(20): Columns("B").Copy Columns("M")
    Worksheets("Data").Range("A1:A3").Copy Worksheets("Other").Range("H1")
    Range("A1").Copy Range("P1,P3")
    Debug.Print Range("H7").Formula, Range("K4").Value, Range("G13").Value
End Sub

Sub T_clipboard()
    On Error Resume Next
    ActiveSheet.Paste: E "nothing copied"
    Debug.Print Application.CutCopyMode
    Range("A2:B3").Copy: Debug.Print Application.CutCopyMode
    Range("G1").Select: ActiveSheet.Paste: Debug.Print Range("H2").Value, Application.CutCopyMode
    ActiveSheet.Paste Destination:=Range("G5")
    Application.CutCopyMode = False: ActiveSheet.Paste: E "forgotten"
    Range("C2:C3").Cut: Debug.Print Application.CutCopyMode
    ActiveSheet.Paste Range("K1"): Debug.Print Range("E2").Formula, Range("C2").Value, Application.CutCopyMode
    Range("K1").Cut Range("L1"): Debug.Print Range("E2").Formula
    Range("A1,C3").Cut Range("P1"): E "two areas"
    Range("A1").Copy "x": E "text"
    Range("A1:B2,C5").Copy Range("P1"): E "uneven areas"
    Range("A1:A5").Copy Range("P1048575"): E "no room"
End Sub

Sub T_paste_special()
    Range("E2:E3").Copy
    Range("G1").PasteSpecial xlPasteValues
    Range("H1").PasteSpecial xlPasteFormulas
    Range("I1").PasteSpecial xlPasteFormats
    Range("J1").PasteSpecial xlPasteAll
    Range("K1").PasteSpecial Paste:=xlPasteValuesAndNumberFormats
    Range("L1").PasteSpecial xlPasteFormulasAndNumberFormats
    Range("M1").PasteSpecial xlPasteAllExceptBorders
    Range("G5:G6").Value = 10
    Range("G5").PasteSpecial xlPasteValues, xlPasteSpecialOperationAdd
    Range("H5:H6").Value = 100: Range("H5").PasteSpecial xlPasteValues, xlPasteSpecialOperationDivide
    Range("I5:I6").Formula = "=2+1": Range("I5").PasteSpecial xlPasteValues, xlPasteSpecialOperationMultiply
    Range("J5:J6").Value = "text": Range("J5").PasteSpecial xlPasteValues, xlPasteSpecialOperationSubtract
    Range("A1:C2").Copy
    Range("G10").PasteSpecial Transpose:=True
    Range("K10").PasteSpecial xlPasteValues, , , True
    Range("A1:C6").Copy: Range("P1:R6").Value = "old": Range("P1").PasteSpecial xlPasteValues, SkipBlanks:=True
    Range("E2:E3").Copy: Range("G20").PasteSpecial xlPasteFormulas, , , True: Debug.Print Range("G20").Formula, Range("H20").Formula
    Debug.Print Selection.Address
End Sub

Sub T_paste_special_errors()
    On Error Resume Next
    Range("A1").PasteSpecial: E "nothing"
    Columns("B").ColumnWidth = 25: Range("B1:C1").Copy
    Range("G1").PasteSpecial xlPasteColumnWidths: E "widths": Debug.Print Range("G1").ColumnWidth
    Range("G1").PasteSpecial 99: E "wrong kind"
    Range("G1").PasteSpecial xlPasteComments: E "notes"
    Range("G1").PasteSpecial xlPasteValidation: E "checks"
    Worksheets("Other").Range("C3").Copy: Range("G2").PasteSpecial xlPasteValues, xlPasteSpecialOperationAdd: E "add to nothing"
    Range("A1").Copy: Range("G3").Value = 4: Range("G3").PasteSpecial xlPasteValues, xlPasteSpecialOperationAdd: E "add text": Debug.Print Range("G3").Value
    Range("Z1").Copy: Range("G4").Value = 4: Range("G4").PasteSpecial xlPasteValues, xlPasteSpecialOperationDivide: Debug.Print Range("G4").Text
End Sub

Sub T_clear()
    Range("A1:B2").Clear
    Range("C2:C3").ClearContents
    Range("D2:D3").ClearFormats: Debug.Print Range("D2").NumberFormat
    Rows(5).ClearContents
    Columns("E").Clear
End Sub

Sub T_insert()
    Range("A2").EntireRow.Insert: Debug.Print Range("E3").Formula
    Columns("B").Insert: Debug.Print Range("F3").Formula
    Range("A3:B3").Insert xlShiftDown: Debug.Print Range("A4").Value
    Range("C1:C3").Insert Shift:=xlToRight
    Range("C5").Insert: Range("D5:D8").Insert
    Rows("1:2").Insert CopyOrigin:=xlFormatFromRightOrBelow
    Rows(3).Copy: Rows(10).Insert: Application.CutCopyMode = False
    Rows(4).Cut: Rows(12).Insert
    Range("A1,C1").EntireColumn.Insert
End Sub

Sub T_delete()
    Rows(2).Delete: Debug.Print Range("E2").Formula
    Columns("B").Delete: Debug.Print Range("D2").Formula
    Range("A2").Delete xlShiftUp: Range("B2:B3").Delete Shift:=xlToLeft
    Range("A3").Delete: Range("A1:A3").Delete
    Range("A10,A12:A13,A11").EntireRow.Delete
    Worksheets("Other").Range("B2:C3").Delete
    On Error Resume Next
    Range("A1").Delete 7: E "wrong shift"
    Range("A1").Insert 7: E "wrong insert"
End Sub

Sub T_fill()
    Range("G1").Formula = "=C1": Range("G1:G4").FillDown
    Range("H4").Value = 5: Range("H1:H4").FillUp
    Range("I1").Value = "a": Range("I1:K1").FillRight
    Range("M2").Value = "b": Range("L2:M2").FillLeft
    Range("G10").Value = 1: Range("G11").Value = 3: Range("G10:G11").AutoFill Range("G10:G15")
    Range("H10").Value = 1: Range("H10").AutoFill Range("H10:H12"): Range("I10").Value = 1: Range("I10").AutoFill Range("I10:I13"), xlFillSeries
    Range("J10").Value = "Jan": Range("J10").AutoFill Range("J10:J13"): Range("K10").Value = "Item 9": Range("K10").AutoFill Range("K10:K12")
    Range("L10").Value = #1/31/2026#: Range("L10").AutoFill Range("L10:L13"), xlFillMonths
    Range("M10").Value = #1/30/2026#: Range("M10").AutoFill Range("M10:M14"), xlFillWeekdays
    Range("N10").Value = 2: Range("N11").Value = 6: Range("N10:N11").AutoFill Range("N10:N14"), xlGrowthTrend
    Range("O10").Value = "Friday": Range("O10").AutoFill Range("O8:O10"): Range("O10").AutoFill Range("O10:R10")
    Range("P10").Value = 1: Range("P11").Value = 2: Range("P12").Value = 4: Range("P10:P12").AutoFill Range("P10:P16")
    Range("E2").AutoFill Range("E2:E9"): Range("A2:A3").AutoFill Range("A2:A8"), xlFillCopy
    Range("Q20").Value = 0.1: Range("Q21").Value = 0.2: Range("Q20:Q21").AutoFill Range("Q20:Q26")
    On Error Resume Next
    Range("G10:G11").AutoFill Range("H10:H15"): E "elsewhere"
    Range("G10").AutoFill Range("G10:H15"): E "two ways"
End Sub

Sub T_merge()
    Range("G1").Value = "": Range("H1").Value = 5: Range("H2").Value = 6
    Range("G1:H2").Merge: Debug.Print Range("G1").Value, Range("H1").MergeArea.Address, Range("G1:H2").MergeCells
    Range("G4:H5").Value = 1: Range("G4:H5").Merge True: Debug.Print Range("G5").MergeArea.Address, IsNull(Range("G4:G7").MergeCells)
    Range("H1").UnMerge: Debug.Print Range("G1").MergeCells
    Range("G4:H5").MergeCells = False: Range("J1:K1").MergeCells = True
    Range("A1:B1").BorderAround xlContinuous, xlMedium, 3
    Range("A3").BorderAround Weight:=xlThick, Color:=RGB(255, 0, 0)
End Sub
