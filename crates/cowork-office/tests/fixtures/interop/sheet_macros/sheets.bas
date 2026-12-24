Sub E(what As String)
    If Err.Number <> 0 Then Debug.Print what & ": " & Err.Number & " " & Err.Description Else Debug.Print what & " is fine"
    Err.Clear
End Sub

Sub T_list()
    Dim s
    Debug.Print Sheets.Count, Worksheets.Count, Charts.Count, Worksheets(1).Name, Sheets("other").Index, ActiveSheet.Name, Worksheets("Data").CodeName, TypeName(ActiveSheet), TypeName(Sheets)
    For Each s In Worksheets: Debug.Print s.Name, s.Index, s.Type, s.Visible, s.UsedRange.Address: Next
    Debug.Print Worksheets(1).Next.Name, Worksheets(2).Previous.Name, Worksheets(2).Next Is Nothing, Worksheets(1).Previous Is Nothing, Worksheets(1) Is Sheets("Data"), Worksheets(1).Parent.Name
    Debug.Print Sheets(Array("Data", "Other")).Count, Sheet1.Name, Sheet2.Range("B3").Value, Worksheets.Parent.Name, Worksheets(1).Rows(2).Address, Worksheets(2).Columns("C").Address
End Sub

Sub T_add()
    Dim s
    Set s = Worksheets.Add: Debug.Print s.Name, s.Index, ActiveSheet.Name, Sheets.Count: s.Range("A1").Value = 1
    Set s = Worksheets.Add(After:=Worksheets(Worksheets.Count)): s.Name = "Last": Debug.Print s.Index
    Set s = Worksheets.Add(Before:=Worksheets("Data"), Count:=2): Debug.Print s.Name, s.Index, Sheets.Count
    Sheets.Add.Name = "New one": Range("B2").Value = "here": Debug.Print Sheets("New one").Range("B2").Value
    Worksheets("Last").Range("A1").Formula = "='New one'!B2": Sheets("New one").Name = "It's": Debug.Print Worksheets("Last").Range("A1").Formula
End Sub

Sub T_copy()
    Worksheets("Data").Copy After:=Worksheets("Other"): Debug.Print ActiveSheet.Name, ActiveSheet.Index, Range("E3").Value
    Worksheets("Other").Copy Before:=Worksheets(1): Debug.Print ActiveSheet.Name, ActiveSheet.Index: Range("B3").Value = 5
    Worksheets("Data").Copy Before:=Sheets("Data"): Debug.Print ActiveSheet.Name
    Sheets(Array("Data", "Other")).Copy After:=Sheets(Sheets.Count): Debug.Print Sheets.Count, Sheets(Sheets.Count).Name
End Sub

Sub T_move()
    Worksheets("Data").Move After:=Worksheets("Other"): Debug.Print Worksheets(1).Name, Worksheets("Data").Index, ActiveSheet.Name
    Worksheets("Data").Move Before:=Worksheets(1): Debug.Print Worksheets(1).Name
    Worksheets.Add After:=Sheets(2): Worksheets(3).Move Before:=Worksheets(2): Debug.Print Worksheets(2).Name
End Sub

Sub T_delete()
    Application.DisplayAlerts = False: Worksheets("Data").Delete: Debug.Print Sheets.Count, ActiveSheet.Name, Range("B3").Formula
    On Error Resume Next
    Worksheets("Other").Delete: E "last": Debug.Print Worksheets("Data").Name: E "gone"
End Sub

Sub T_delete_asks()
    Dim s: Set s = Worksheets("Other"): s.Delete: Debug.Print Sheets.Count
    On Error Resume Next
    Debug.Print s.Name: E "deleted": s.Range("A1").Value = 1: E "write"
End Sub

Sub T_visible()
    Worksheets("Other").Visible = False: Debug.Print Worksheets("Other").Visible: Worksheets("Other").Visible = xlSheetVeryHidden: Debug.Print Worksheets("Other").Visible
    On Error Resume Next
    Worksheets("Other").Activate: E "hidden": Worksheets("Other").Select: E "select hidden": Worksheets("Data").Visible = xlSheetHidden: E "last visible"
    Worksheets("Other").Visible = xlSheetVisible: Worksheets("Data").Visible = False: Debug.Print ActiveSheet.Name: Worksheets("Data").Visible = 9: E "wrong"
End Sub

Sub T_names()
    On Error Resume Next
    Worksheets("Data").Name = "Other": E "taken": Worksheets("Data").Name = "": E "empty": Worksheets("Data").Name = "a/b": E "letters": Worksheets("Data").Name = String(32, "x"): E "long": Worksheets("Data").Name = "data": E "case": Worksheets(1).Name = "History": E "history"
    Debug.Print Worksheets(1).Name
End Sub

Sub T_select()
    Worksheets("Other").Activate: Debug.Print ActiveSheet.Name, Selection.Address, ActiveCell.Address: Range("C3:D4").Select: Debug.Print Selection.Address, ActiveCell.Address, Selection.Count
    Range("D4").Activate: Debug.Print ActiveCell.Address, Selection.Address: Worksheets("Data").Select: Debug.Print Selection.Address: Worksheets("Other").Select: Debug.Print Selection.Address
    Range("A1,C3").Select: Debug.Print Selection.Address, Selection.Areas.Count
    On Error Resume Next
    Worksheets("Data").Range("A1").Select: E "other sheet": Worksheets("Data").Range("A1").Activate: E "activate elsewhere": Sheets(Array("Data", "Other")).Select: Debug.Print ActiveWindow.SelectedSheets.Count: E "both"
    Worksheets("Data").Select False: Debug.Print ActiveSheet.Name, ActiveWindow.SelectedSheets.Count
End Sub

Sub T_looks()
    With ActiveSheet
        .Tab.Color = RGB(255, 0, 0): Debug.Print .Tab.Color, .Tab.ColorIndex: .Tab.ColorIndex = xlNone: Debug.Print .Tab.Color, .Tab.ColorIndex: .Tab.ColorIndex = 5: .Tab.ThemeColor = xlThemeColorAccent3: .Tab.TintAndShade = 0.5
        Debug.Print .StandardWidth, .StandardHeight, .ScrollArea, .EnableSelection, .AutoFilterMode, .FilterMode, .DisplayPageBreaks, .EnableCalculation
        .ScrollArea = "A1:C5": Debug.Print .ScrollArea: .ScrollArea = "": .EnableSelection = xlUnlockedCells: Debug.Print .EnableSelection: .DisplayPageBreaks = False: .EnableCalculation = True: .AutoFilterMode = False
    End With
End Sub

Sub T_refused()
    On Error Resume Next
    ActiveSheet.OLEObjects.Add: E "ole": ActiveSheet.SaveAs "x": E "save": ActiveSheet.PrintOut: E "print": ActiveSheet.PrintPreview: E "preview": ActiveSheet.ExportAsFixedFormat 0: E "export": Debug.Print ActiveSheet.QueryTables.Count: E "query"
    ActiveSheet.CheckBoxes.Add 1, 1, 1, 1: E "checkbox": ActiveSheet.DropDowns.Add 1, 1, 1, 1: E "dropdown": ActiveSheet.SetBackgroundPicture "x": E "background": ActiveSheet.Nothing1: E "member": ActiveSheet.Nothing1 = 5: E "put": Worksheets("Data").Copy: E "to a new workbook": Worksheets("Data").Move: E "move to a new one"
    Worksheets("Data").Index = 3: E "index": Worksheets.Nothing1: E "member of all": Worksheets.Add Type:="x": E "type": Worksheets.Add Count:=0: E "none": Worksheets.Add Count:=1000: E "many": Worksheets.FillAcrossSheets 5: E "fill": Worksheets(1.5).Name = "x": E "half"
    ActiveSheet.StandardWidth = 12: E "standard width": ActiveSheet.ScrollArea = "x y": E "scroll area": ActiveSheet.CodeName = "x": E "code name": Debug.Print Worksheets(-1).Name: E "negative"
End Sub

Sub T_fill_across()
    Sheets(Array("Data", "Other")).FillAcrossSheets Worksheets("Data").Range("A1:B2"): Debug.Print Worksheets("Other").Range("B2").Value
    Worksheets.FillAcrossSheets Worksheets("Data").Range("A1:A3"), xlFillWithContents: Worksheets.FillAcrossSheets Worksheets("Data").Range("A1"), xlFillWithFormats
    Worksheets("Data").Calculate: Debug.Print Worksheets("Data").Evaluate("SUM(C2:C5)"), Worksheets("Other").Evaluate("B3")
End Sub
