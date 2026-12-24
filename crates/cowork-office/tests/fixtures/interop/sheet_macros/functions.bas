Sub E(what As String)
    If Err.Number <> 0 Then Debug.Print what & ": " & Err.Number & " " & Err.Description Else Debug.Print what & " is fine"
    Err.Clear
End Sub

Sub T_functions()
    With WorksheetFunction
        Debug.Print .Sum(1, 2, Range("C2:C5")), .Average(Range("C2:C5")), .Min(3, 1), .Max(Array(1, 9, 4)), .Count(Range("A1:C5")), .CountA(Range("A1:C5")), .CountIf(Range("B2:B5"), "Rome"), .SumIf(Range("B2:B5"), "Rome", Range("C2:C5"))
        Debug.Print .VLookup("Apples", Range("A2:E5"), 3, False), .Match("Plums", Range("A1:A5"), 0), .Index(Range("A1:C5"), 3, 2), .HLookup("Units", Range("A1:E5"), 2, False), .Round(2.345, 2), .Text(1234.5, "#,##0.0"), .Proper("a b"), .Trim("  a   b ")
        Debug.Print .Large(Range("C2:C5"), 2), .Small(Range("C2:C5"), 1), .Rank(4, Range("C2:C5")), .Median(1, 2, 9), .StDev(1, 2, 3), .Pi, .Power(2, 10), .RoundUp(1.1, 0), .Ceiling(5, 3), .Floor(5, 3), .Even(3), .Fact(5)
        Debug.Print TypeName(.Transpose(Range("A1:C1"))), UBound(.Transpose(Range("A1:C1")), 1), .SumProduct(Range("C2:C5"), Range("D2:D5")), .Subtotal(9, Range("C2:C5")), .EoMonth(#1/15/2026#, 0), .NetworkDays(#1/1/2026#, #1/31/2026#), .WeekNum(#1/15/2026#)
        Debug.Print .IsNumber(5), .IsText("x"), .IsError(CVErr(xlErrNA)), .And(True, False), .Or(True, False), .IfError(CVErr(xlErrNA), "none"), .Pmt(0.01, 12, 1000), .Dec2Bin(5), .Substitute("abc", "b", "x"), .Rept("ab", 3)
    End With
    Dim v: v = Application.VLookup("None", Range("A2:E5"), 3, False): Debug.Print IsError(v), CStr(v): v = Application.Match("x", Range("A1:A5"), 0): Debug.Print IsError(v)
    v = WorksheetFunction.MMult(Range("C2:D3"), Range("C2:D3")): Debug.Print v(1, 1), v(2, 2)
    Debug.Print Application.WorksheetFunction.CountBlank(Range("A1:G6")), Application.Index(Array(5, 6, 7), 2), [SUM(C2:C5)], [Prices].Address, [A1:A3].Count
End Sub

Sub T_function_errors()
    On Error Resume Next
    Dim x
    x = WorksheetFunction.VLookup("None", Range("A2:E5"), 3, False): E "vlookup": x = WorksheetFunction.Match("x", Range("A1:A5"), 0): E "match": x = WorksheetFunction.Nothing1(1): E "unknown": x = WorksheetFunction.Average("x"): E "average"
    x = Application.Nothing1(1): E "unknown of application": x = WorksheetFunction.Sum(): E "nothing": x = WorksheetFunction.Sum(Worksheets): E "object": x = WorksheetFunction.Vlookup(1): E "too few": x = WorksheetFunction.Now: E "now": x = WorksheetFunction.Len("abc"): E "len": x = WorksheetFunction.If(True, 1, 2): E "if"
    x = Evaluate("SUM("): E "evaluate": Debug.Print CStr(Evaluate("NOPE(1)")), CStr(Evaluate("Nope")), CStr(Evaluate("1/0")): E "names": Debug.Print Evaluate("A1:B2").Address, Evaluate("{1,2;3,4}")(2, 1): E "arrays"
    x = PV(0.01, 12, -100): Debug.Print x: x = Pmt(0, 0, 5): E "pmt": Debug.Print IRR(Array(-100, 60, 60)), NPV(0.1, Array(100, 100)): E "irr": Debug.Print Evaluate(5): E "number": Debug.Print Evaluate("=C2+1"), Evaluate(String(9000, "1")): E "long"
End Sub
