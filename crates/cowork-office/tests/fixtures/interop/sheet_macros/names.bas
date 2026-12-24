Sub E(what As String)
    If Err.Number <> 0 Then Debug.Print what & ": " & Err.Number & " " & Err.Description Else Debug.Print what & " is fine"
    Err.Clear
End Sub

Sub T_names()
    Dim n
    Debug.Print ActiveWorkbook.Names.Count, Names("Prices").RefersTo, Names("Prices").Name, Names(1).Value, Names("Prices").RefersToRange.Address, Names("Prices").Visible, Names("Prices").RefersToR1C1, Names("Prices").Index
    Set n = ActiveWorkbook.Names.Add("Units", "=Data!$C$2:$C$5"): Debug.Print n.Name, n.RefersTo, WorksheetFunction.Sum(Range("Units"))
    Names.Add Name:="Rate", RefersTo:=0.5: Names.Add "Text", "word": Names.Add "Rel", RefersToR1C1:="=Data!R1C2": Debug.Print Names("Rate").RefersTo, Names("Text").RefersTo, Names("Rel").RefersTo, [Rate]
    Names.Add Name:="Here", RefersTo:=Range("A1:B2"): Debug.Print Names("Here").RefersTo: Worksheets("Data").Names.Add "Mine", "=Data!$A$1": Debug.Print Worksheets("Data").Names.Count, Worksheets("Data").Names(1).Name, Names.Count
    For Each n In ActiveWorkbook.Names: Debug.Print n.Name, n.RefersTo, TypeName(n.Parent): Next
    Names("Units").RefersTo = "=Data!$C$2": Debug.Print Range("Units").Address: Names("Units").Visible = False: Debug.Print Names("Units").Visible
    Names("Rate").Delete: Debug.Print Names.Count: Rows(1).Insert: Debug.Print Names("Prices").RefersTo
End Sub

Sub T_name_errors()
    On Error Resume Next
    Names("Prices").Name = "Count1": E "new name": Names("Prices").Comment = "about": E "comment": Debug.Print Names("Prices").Comment: E "read comment"
    Debug.Print Names("None").Name: E "unknown": Names.Add "a b", "=1": E "space": Names.Add "A1", "=1": E "cell": Names.Add "1x", "=1": E "digit": Names.Add "x", "=1+": E "formula": Debug.Print Names(99).Name: E "number": Names.Add: E "nothing": Names("Prices").Name = "c 1": E "rename"
    Debug.Print Names("Prices").Nothing1: E "member": Names("Prices").Nothing1 = 1: E "put": Names.Add "Num", 5: Debug.Print Names("Num").RefersToRange.Address: E "no range": Names.Item("Prices").Delete: E "delete": Debug.Print Range("Prices").Address: E "gone": Range("A1").Name = "x y": E "of a range"
    Debug.Print Worksheets("Other").Names("Prices").Name: E "other sheet": Names("Num").Category = 1: E "category": Names("Num").MacroType = 1: E "macro type"
End Sub
