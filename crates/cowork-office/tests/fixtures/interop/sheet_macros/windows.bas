Sub E(what As String)
    If Err.Number <> 0 Then Debug.Print what & ": " & Err.Number & " " & Err.Description Else Debug.Print what & " is fine"
    Err.Clear
End Sub

Sub T_window()
    On Error Resume Next
    With ActiveWindow
        Debug.Print .Zoom, .DisplayGridlines, .DisplayHeadings, .DisplayZeros, .DisplayFormulas, .FreezePanes, .SplitRow, .SplitColumn, .ScrollRow, .ScrollColumn, .View, .Caption, .Visible, .WindowState: E "read"
        .Zoom = 150: .DisplayGridlines = False: .DisplayHeadings = False: .DisplayZeros = False: .DisplayFormulas = True: Debug.Print .Zoom, .DisplayGridlines, .DisplayHeadings, .DisplayZeros, .DisplayFormulas: E "set"
        .Zoom = 5: E "small zoom": .Zoom = 500: E "large zoom": .Zoom = True: E "fit": .View = xlPageBreakPreview: Debug.Print .View: .View = 9: E "view": .View = xlNormalView: E "normal"
        .ScrollRow = 10: .ScrollColumn = 3: Debug.Print .ScrollRow, .ScrollColumn: .ScrollRow = 0: E "row 0": .SmallScroll Down:=2, ToRight:=1: Debug.Print .ScrollRow, .ScrollColumn: .LargeScroll 1: E "large scroll": .ScrollIntoView 1, 1, 1, 1: E "into view"
        Debug.Print .ActiveCell.Address, .Selection.Address, .RangeSelection.Address, .ActiveSheet.Name, .SelectedSheets(1).Name, .Index, .WindowNumber, .Parent.Name: E "parts": Debug.Print .Width > 0, .Height > 0, .Left, .Top, .UsableWidth > 0: E "size"
        Debug.Print .VisibleRange.Address: E "visible": .Activate: E "activate": .Close: E "close": .NewWindow: E "new": .PrintOut: E "print": .Nothing1 = 1: E "put": Debug.Print .Nothing1: E "get": .DisplayWorkbookTabs = False: E "tabs": Debug.Print .DisplayWorkbookTabs, .TabRatio: E "ratio": .WindowState = xlMinimized: E "state"
        Debug.Print Windows.Count, Windows(1).Caption, Windows("Test.xlsm").Caption: E "windows": Debug.Print Windows("x").Caption: E "unknown": .DisplayRightToLeft = True: E "right to left": .GridlineColor = 5: E "color": .GridlineColorIndex = 3: E "color index"
    End With
End Sub

Sub T_freeze()
    Range("B3").Select: ActiveWindow.FreezePanes = True: Debug.Print ActiveWindow.FreezePanes, ActiveWindow.SplitRow, ActiveWindow.SplitColumn, ActiveWindow.Panes.Count: ActiveWindow.FreezePanes = False: Debug.Print ActiveWindow.SplitRow, ActiveWindow.Panes.Count
    With ActiveWindow: .SplitRow = 1: .SplitColumn = 0: .FreezePanes = True: End With: Debug.Print ActiveWindow.SplitRow, ActiveWindow.Panes(1).ScrollRow, ActiveWindow.ActivePane.Index
    Worksheets("Other").Activate: Debug.Print ActiveWindow.FreezePanes: ActiveWindow.SplitColumn = 2: Debug.Print ActiveWindow.SplitColumn, ActiveWindow.Split: ActiveWindow.Split = False: Debug.Print ActiveWindow.Split
    On Error Resume Next
    ActiveWindow.SplitRow = -1: E "negative": ActiveWindow.SplitRow = "x": E "text": Debug.Print ActiveWindow.Panes(9).Index: E "pane"
End Sub
