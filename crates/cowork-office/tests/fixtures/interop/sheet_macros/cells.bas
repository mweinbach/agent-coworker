Sub E(what As String)
    If Err.Number <> 0 Then Debug.Print what & ": " & Err.Number & " " & Err.Description Else Debug.Print what & " is fine"
    Err.Clear
End Sub

Sub T_values()
    Dim v
    v = Range("A1:C2").Value
    Debug.Print TypeName(v), LBound(v, 1), UBound(v, 1), UBound(v, 2), v(2, 3)
    Debug.Print TypeName(Range("C2").Value), TypeName(Worksheets("Other").Range("B2").Value), TypeName(Worksheets("Other").Range("B2").Value2)
    Debug.Print TypeName(Worksheets("Other").Range("C2").Value), TypeName(Worksheets("Other").Range("D2").Value), TypeName(Range("Z9").Value)
    Debug.Print Range("E3"), Range("E3").Text, Range("E3").Formula, Range("E3").FormulaR1C1, Range("E3").HasFormula
    Debug.Print Range("A1").HasFormula, IsNull(Range("D3:E3").HasFormula), Cells(2, 1), Cells(2, "B"), [C3], Evaluate("C3*2")
    Range("G1").Value = 12: Range("G2") = "text": Range("G3").Value = "=1+1": Range("G4").Value = True: Range("G5").Value = #3/4/2026#
    Range("G6").Value = "'007": Range("G7").Value = "12%": Range("G8").Value = CCur(1.5): Range("G9").Value = Empty: Range("G10").Value = Null
    Range("H1:I2").Value = 7
    Range("H4:I5").Value = Array(1, 2)
    Range("H7:J7").Value = Array("a", "b")
    Range("K1").Formula = "=SUM(C2:C5)": Debug.Print Range("K1").Value
    Range("K2:K4").Formula = "=C2*2": Debug.Print Range("K4").Formula, Range("K4").Value
    Range("K5").FormulaR1C1 = "=R[-1]C+R2C3": Debug.Print Range("K5").Formula, Range("K5").FormulaR1C1
    Range("L1").Value2 = 5: Range("L2").Value = CVErr(xlErrNA): Debug.Print Range("L2").Text
End Sub

Sub T_arrays()
    Dim a(1 To 3, 1 To 2) As Variant, i As Long, b, c
    For i = 1 To 3: a(i, 1) = i: a(i, 2) = "r" & i: Next
    Range("G1:H3").Value = a
    Range("J1:J2").Value = a
    Range("G5:I8").Value = a
    b = Range("G1:H3").Value
    b(2, 2) = "=1+2"
    Range("L1").Resize(3, 2).Value = b
    Range("L5:M7").Formula = b
    c = Range("A1:A1").Value: Debug.Print TypeName(c)
    c = Range("A1:A3,C1:C3").Value: Debug.Print UBound(c, 1), UBound(c, 2)
    c = Range("E2:E3").Formula: Debug.Print c(1, 1), c(2, 1)
    On Error Resume Next
    Range("N1:P1").Value = Array(Array(1), 2, 3): E "nested"
End Sub

Sub T_array_formulas()
    On Error Resume Next
    Range("G1").FormulaArray = "=SUM(C2:C5*D2:D5)"
    Debug.Print Range("G1").Value, Range("G1").FormulaArray, Range("G1").HasArray, Range("G1").CurrentArray.Address
    Range("H1:H4").FormulaArray = "=C2:C5*2"
    Debug.Print Range("H3").Value, Range("H3").HasArray, Range("H3").CurrentArray.Address
    Debug.Print Range("A1").HasArray, IsNull(Range("G1:G2").HasArray)
    Range("A1").CurrentArray.Select: E "no array"
    Range("J1").Formula2 = "=C2:C5+1": E "formula2"
    Debug.Print Range("J1").Formula2, Range("J1").HasSpill, Range("J1").SpillingToRange.Address, Range("J2").SpillParent.Address, Range("J2").Value
    Range("K1").FormulaArray = "=1+": E "wrong"
End Sub

Sub T_errors()
    On Error Resume Next
    Range("nothing").Value = 1: E "name"
    Range("A1").Offset(-1, 0).Value = 1: E "offset"
    Cells(0, 1).Value = 1: E "cells"
    Cells(1, 20000).Value = 1: E "cells right"
    Range("A1").Formula = "=SUM(": E "formula"
    Range("A1").Formula = "=NOFUNCTION(1)": E "function"
    Range("A1").Resize(0, 1).Select: E "resize"
    Range("A1").Nothing1 = 4: E "member"
    Debug.Print Range("A1").Whatever: E "member read"
    Worksheets("None").Range("A1").Value = 1: E "sheet"
    Worksheets(9).Range("A1").Value = 1: E "sheet number"
    Range("A1:B2").Value = Range("A1:B2"): E "range"
    Range("A1").Value = Worksheets: E "object"
    Range("A1").Value = String(32768, "x"): E "long"
    Range("A1:XFD1048576").Value = 1: E "too many"
    Range("A1").NumberFormat = 5: E "format"
    Range("B1:B3").Merge: Range("B2").Value = 5: E "merged"
End Sub

Sub T_text_and_formats()
    Range("G1").Value = 1234.5: Range("G1").NumberFormat = "#,##0.00": Debug.Print Range("G1").Text, Range("G1").NumberFormat
    Range("G2").NumberFormat = "@": Range("G2").Value = "0012": Debug.Print TypeName(Range("G2").Value), Range("G2").Value
    Range("G3").NumberFormat = "yyyy-mm-dd": Range("G3").Value = 46000: Debug.Print Range("G3").Text, TypeName(Range("G3").Value), Range("G3").Value2
    Range("G4").NumberFormat = "$#,##0.00": Range("G4").Value = 3: Debug.Print TypeName(Range("G4").Value)
    Debug.Print IsNull(Range("D1:D2").NumberFormat), Range("D2:E5").NumberFormat, Range("G3").NumberFormatLocal
    Range("G7").Value = "3/4/2026": Debug.Print Range("G7").NumberFormat, Range("G7").Formula
    Range("G8").Value = "$5.25": Debug.Print Range("G8").NumberFormat
    Range("G9").Value = " 5 ": Range("G10").Value = "1e3": Range("G11").Value = "TRUE": Range("G12").Value = "#N/A"
    Debug.Print Range("G9").Value, Range("G10").Value, Range("G11").Value, Range("G12").Text
End Sub

Sub T_loops()
    Dim c As Range, n As Long, s As String
    For Each c In Range("A2:B3,D4"): s = s & c.Address(False, False) & "=" & c.Value & ";": Next
    Debug.Print s
    For Each c In Range("A1:B3").Rows: n = n + c.Cells.Count: Next
    For Each c In Range("A1:B3").Columns: s = c.Address: Next
    Debug.Print n, s
    For n = 1 To 5: Cells(n, 8).Value = n * n: Next
    With Worksheets("Other")
        .Cells(1, 1).Value = Application.Sum(Range("H1:H5"))
        .Range("A2").Value = WorksheetFunction.Max(Range("H1:H5"))
    End With
End Sub
