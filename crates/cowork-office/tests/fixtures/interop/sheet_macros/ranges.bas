Sub E(what As String)
    If Err.Number <> 0 Then Debug.Print what & ": " & Err.Number & " " & Err.Description Else Debug.Print what & " is fine"
    Err.Clear
End Sub

Sub T_address()
    Dim r As Range
    Set r = Range("B2:C4")
    Debug.Print r.Address, r.Address(False), r.Address(True, False), r.Address(0, 0), r.Address(ReferenceStyle:=xlR1C1), r.AddressLocal
    Debug.Print r.Address(External:=True), r.Address(False, False, xlR1C1, True), Range("A1").Address(False, False, xlR1C1, , Range("C3"))
    Debug.Print Rows(3).Address, Columns("B:D").Address, Cells.Address, Range("A1,C3:D4").Address, Rows("2:4").Address(False, False)
    Debug.Print r.Row, r.Column, r.Count, r.CountLarge, r.Rows.Count, r.Columns.Count, r.Cells.Count, Cells.CountLarge
    Debug.Print r.Parent.Name, r.Worksheet.Name, TypeName(r), TypeName(r.Rows), TypeName(r.Areas), r.Application.Name, r.Creator
End Sub

Sub T_places()
    Dim r As Range
    Set r = Range("B2:C4")
    Debug.Print r.Offset(1, 2).Address, r.Offset(, 1).Address, r.Offset(-1).Address, r.Resize(1).Address, r.Resize(, 5).Address, r.Resize(2, 2).Address
    Debug.Print r.Cells(1, 1).Address, r.Cells(3).Address, r.Cells(10, 3).Address, r(2).Address, r(2, 2).Address, r.Cells(1, "C").Address, r.Item(4).Address, r.Item(0, 0).Address
    Debug.Print r.Rows(2).Address, r.Columns(2).Address, r.Rows("2:3").Address, r.Columns("A").Address, r.Range("A1").Address, r.Range("B2:C3").Address
    Debug.Print r.EntireRow.Address, r.EntireColumn.Address, r.Next.Address, r.Previous.Address
    Debug.Print Range("A1").End(xlDown).Address, Range("A1").End(xlToRight).Address, Range("E5").End(xlUp).Address, Range("E5").End(xlToLeft).Address
    Debug.Print Cells(Rows.Count, 1).End(xlUp).Row, Cells(1, Columns.Count).End(xlToLeft).Column, Range("Z1").End(xlDown).Address, Range("A6").End(xlUp).Address
    Debug.Print Range("B3").CurrentRegion.Address, Range("Z20").CurrentRegion.Address, Range("Prices").Address, Range("A1", "C5").Address, Range(Cells(1, 1), Cells(2, 3)).Address
    Debug.Print Range("A1:B2").Range("C1").Address, Range("A1", Range("D4")).Address, Range("Other!B2").Parent.Name, Range("A1:B2 B2:C3").Address
End Sub

Sub T_areas()
    Dim r As Range, a As Range, n As Long
    Set r = Range("A1:B2,D4:E5,G7")
    Debug.Print r.Areas.Count, r.Count, r.Areas(2).Address, r.Areas.Item(3).Address, r.Rows.Count, r.Address, r.Cells(5).Address
    For Each a In r.Areas: n = n + a.Count: Debug.Print a.Address: Next
    r.Value = "x"
    Set r = Union(Range("A10:A12"), Range("A13"), Range("C10")): Debug.Print r.Address
    Set r = Union(Range("A1:B2"), Range("B2:C3")): Debug.Print r.Address, r.Count
    Set r = Intersect(Range("A1:C5"), Range("B2:F9")): Debug.Print r.Address
    Debug.Print Intersect(Range("A1"), Range("B2")) Is Nothing, Intersect(Range("A1:C5,E1:E9"), Rows(2)).Address
    Debug.Print Intersect(Range("A:B"), Range("2:3"), Range("B1:D9")).Address
End Sub

Sub T_area_errors()
    On Error Resume Next
    Dim r
    Set r = Union(Range("A1"), Worksheets("Other").Range("A1")): E "union of sheets"
    Set r = Intersect(Range("A1"), Worksheets("Other").Range("A1")): E "intersect of sheets"
    Set r = Union(Range("A1")): E "one"
    Set r = Union(Range("A1"), 5): E "number"
    Debug.Print Range("A1:B2").Areas(3).Address: E "area"
    Debug.Print Range("A1").End(9).Address: E "direction"
    Debug.Print Range("A1").Previous.Address: E "before the first"
    Debug.Print Range("A1").Offset(2000000).Address: E "far"
    Debug.Print Range("A1:B1", "1x").Address: E "bad corner"
    Debug.Print Range("").Address: E "empty"
    Debug.Print Range("A1").Cells("x", 1).Address: E "text row"
    Debug.Print Range("A1").Resize(1048577).Address: E "large"
    Debug.Print Range("A1:B3").Rows(-5).Address: E "negative row"
End Sub

Sub T_related()
    On Error Resume Next
    Debug.Print Range("E2").Precedents.Address, Range("E2").DirectPrecedents.Address: E "precedents"
    Debug.Print Range("C2").Dependents.Address, Range("C2").DirectDependents.Address: E "dependents"
    Debug.Print Range("A1").Precedents.Address: E "none"
    Debug.Print Range("A1").Dependents.Address: E "none depends"
    Range("F2").Formula = "=E2+1": Debug.Print Range("C2").Dependents.Address, Range("C2").DirectDependents.Address, Range("F2").Precedents.Address
End Sub

Sub T_held()
    Dim r As Range, s As Range, t As Range, whole As Range
    Set r = Range("A5"): Set s = Range("B2:B4"): Set t = Range("C3"): Set whole = Range("A1:C9")
    Rows(3).Insert
    Debug.Print r.Address, s.Address, t.Address, whole.Address
    Rows("2:4").Delete
    Debug.Print r.Address, whole.Address
    On Error Resume Next
    Debug.Print s.Address: E "deleted partly"
    Debug.Print t.Address: E "deleted"
    t.Value = 4: E "write to deleted"
    Columns(1).Insert
    Debug.Print whole.Address, r.Address
    Worksheets("Other").Columns("A").Delete: Debug.Print r.Address
End Sub

Sub T_sizes()
    Debug.Print Range("A1").RowHeight, Range("A1").ColumnWidth, Range("A1:C3").Height, Range("B2").Left, Range("B2").Top, Range("B2").Width, Rows(1).RowHeight
    Range("B2").RowHeight = 30: Range("B2:C2").ColumnWidth = 20: Columns("D").ColumnWidth = 3
    Debug.Print Range("B2").RowHeight, Range("C1").ColumnWidth, IsNull(Range("A1:A2").RowHeight), IsNull(Range("A1:B1").ColumnWidth), Range("D3").Left, Range("A3").Top
    Range("A1:B1").EntireColumn.Hidden = True: Rows(4).Hidden = True
    Debug.Print Columns(1).Hidden, Rows(4).Hidden, IsNull(Rows("4:5").Hidden), Range("A1").ColumnWidth
    Columns(1).Hidden = False: Rows(5).RowHeight = 0
    Rows("7:8").AutoFit: Columns("A:B").AutoFit: Range("C1:D2").Columns.AutoFit
    On Error Resume Next
    Range("A1").RowHeight = 500: E "tall"
    Range("A1").ColumnWidth = 300: E "wide"
    Range("A1").Hidden = True: E "hide a cell"
    Debug.Print Range("A1").Hidden: E "is a cell hidden"
    Range("A1").Height = 5: E "read only"
    Range("A1").UseStandardHeight = True: E "standard height": Range("B1").UseStandardWidth = True: E "standard width"
    Debug.Print Range("B1").UseStandardWidth, Range("A1").UseStandardHeight
End Sub

Sub T_other_members()
    On Error Resume Next
    Debug.Print Range("A1").ID, Range("E2").HasFormula, Range("A1").PrefixCharacter, Range("A1").ListHeaderRows, Range("A1").AllowEdit: E "others"
    Range("A1").ID = "mark": Debug.Print Range("A1").ID: E "id"
    Range("G1").Value = "'5": Debug.Print Range("G1").PrefixCharacter: E "prefix"
    Debug.Print Range("Prices").Name.Name, Range("Prices").Name.RefersTo: E "name"
    Debug.Print Range("A1").Name.Name: E "no name"
    Range("G5:G6").Name = "Mine": Debug.Print Range("Mine").Address: E "set name"
    Debug.Print Range("E2").DisplayFormat.Font.Bold, Range("A1").DisplayFormat.Interior.Color, Range("A1").Errors(1).Value: E "display"
    Debug.Print Range("A1").Characters(1, 2).Text, Range("A1").Characters.Count: E "characters"
    Debug.Print Range("A1").MergeCells, Worksheets("Other").Range("B6").MergeArea.Address, Worksheets("Other").Range("B6").MergeCells, Range("A1").MergeArea.Address
    Debug.Print Range("A1").QueryTable.Name: E "query"
    Range("A1").Show: Range("A1").Dirty: Range("A1").Calculate: E "nothing to do"
    Range("A1").PrintOut: E "print"
    Range("A1").ExportAsFixedFormat 0: E "export"
    Range("A1").Speak: E "speak"
    Range("A1").Justify: E "justify"
    Range("A1").CopyPicture: E "picture"
    Debug.Print Range("E2").ShowPrecedents: E "arrows"
    Range("A1").SetPhonetic: E "phonetic"
    Debug.Print Range("A1").XPath: E "xpath"
End Sub
