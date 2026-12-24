Sub E(what As String)
    If Err.Number <> 0 Then Debug.Print what & ": " & Err.Number & " " & Err.Description Else Debug.Print what & " is fine"
    Err.Clear
End Sub

Sub T_find()
    Dim c As Range, first As String
    Set c = Range("B1:B5").Find("Rome"): Debug.Print c.Address
    first = c.Address
    Do
        Set c = Range("B1:B5").FindNext(c): Debug.Print c.Address
    Loop While c.Address <> first
    Debug.Print Range("B1:B5").FindPrevious(c).Address
    Debug.Print Cells.Find("pears", LookIn:=xlValues, LookAt:=xlWhole).Address, Cells.Find("PEARS", MatchCase:=True) Is Nothing, Cells.Find("nothing") Is Nothing
    Debug.Print Cells.Find("C2", LookIn:=xlFormulas, LookAt:=xlPart).Address, Cells.Find("p*s", LookAt:=xlWhole).Address, Cells.Find("?om?", LookAt:=xlWhole).Address, Cells.Find("O?lo", LookAt:=xlPart).Address
    Debug.Print Cells.Find("e", After:=Range("A3"), SearchOrder:=xlByColumns).Address, Cells.Find("e", SearchDirection:=xlPrevious, SearchOrder:=xlByRows).Address
    Debug.Print Cells.Find(10, LookIn:=xlValues, LookAt:=xlWhole).Address, Cells.Find("*", SearchDirection:=xlPrevious).Address
    Range("G1").Value = "a*b?~": Debug.Print Cells.Find("a~*b~?~~", LookAt:=xlPart, LookIn:=xlFormulas).Address, Cells.Find("~*").Address
    Debug.Print Worksheets("Other").Cells.Find(#3/4/2026#).Address
End Sub

Sub T_find_errors()
    On Error Resume Next
    Debug.Print Cells.FindNext.Address: E "nothing before"
    Debug.Print Cells.Find(String(256, "x")) Is Nothing: E "long"
    Debug.Print Cells.Find("x", 5) Is Nothing: E "after"
    Debug.Print Cells.Find().Address: E "no text"
End Sub

Sub T_replace()
    Range("A1:B5").Replace "e", "E"
    Range("A1:B5").Replace What:="rom?", Replacement:="Paris", LookAt:=xlWhole
    Range("E2:E5").Replace "*", "+", LookAt:=xlPart: Debug.Print Range("E3").Formula
    Range("C2:C5").Replace 1, 9, xlPart
    Range("A2:A5").Replace "p", "q", MatchCase:=True
    Range("D2:D5").Replace "2.5", "", xlWhole
    Range("G1").Value = "aaa*aaa": Range("G1").Replace "a", "ba": Range("G1").Replace "~*", "-": Debug.Print Range("G1").Value
    Range("G2").Value = "one two three": Range("G2").Replace "t*e", "X": Range("G3").Value = "one two three": Range("G3").Replace "o* ", "Y"
End Sub

Sub T_special()
    On Error Resume Next
    Range("G3").Value = 5: Range("C3").ClearContents: Rows(4).Hidden = True: Columns(2).Hidden = True
    Debug.Print Range("A1:E5").SpecialCells(xlCellTypeConstants).Address: E "constants"
    Debug.Print Range("A1:E5").SpecialCells(xlCellTypeConstants, xlNumbers).Address: E "numbers"
    Debug.Print Range("A1:E5").SpecialCells(xlCellTypeConstants, xlTextValues + xlLogical).Address: E "text"
    Debug.Print Range("A1:E5").SpecialCells(xlCellTypeFormulas).Address, Cells.SpecialCells(xlCellTypeLastCell).Address: E "formulas"
    Debug.Print Range("A1:G5").SpecialCells(xlCellTypeBlanks).Address: E "blanks"
    Debug.Print Range("A1:E6").SpecialCells(xlCellTypeVisible).Address: E "visible"
    Debug.Print Range("A1").SpecialCells(xlCellTypeFormulas).Address: E "one cell"
    Debug.Print Range("A1:E5").SpecialCells(xlCellTypeFormulas, xlErrors).Address: E "errors"
    Debug.Print Range("A1:E5").SpecialCells(xlCellTypeComments).Address: E "comments"
    Debug.Print Range("A1:E5").SpecialCells(xlCellTypeAllValidation).Address: E "validation"
    Debug.Print Range("A1:E5").SpecialCells(xlCellTypeAllFormatConditions).Address: E "conditions"
    Debug.Print Range("A1:E5").SpecialCells(99).Address: E "kind"
    Range("A1:E5").SpecialCells(xlCellTypeVisible).Copy Range("G10")
End Sub
