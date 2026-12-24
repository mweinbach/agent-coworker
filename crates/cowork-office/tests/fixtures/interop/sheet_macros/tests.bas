Sub E(what As String)
    If Err.Number <> 0 Then Debug.Print what & ": " & Err.Number & " " & Err.Description Else Debug.Print what & " is fine"
    Err.Clear
End Sub

Sub T_cells_are_read_and_written()
        Dim ws As Worksheet, last As Long, i As Long, data
        Set ws = ThisWorkbook.Worksheets("Data")
        last = ws.Cells(ws.Rows.Count, 1).End(xlUp).Row
        Debug.Print last, ws.Range("A1").CurrentRegion.Address, ws.UsedRange.Rows.Count
        For i = 2 To last
            ws.Cells(i, 6).Value = ws.Cells(i, "C") * 2
        Next i
        ws.Range("F1") = "Twice"
        ws.Range("G2:G5").Formula = "=F2+1"
        ws.Range("H2").FormulaR1C1 = "=RC[-1]*R1C3"
        ws.[H1] = "Text"
        ws.Range("H2").ClearContents
        Debug.Print ws.Range("E3").Value, ws.Range("G5").Value, ws.Range("G5").Formula, ws.Range("G5").FormulaR1C1
        data = ws.Range("A2:C3").Value
        Debug.Print UBound(data, 1), UBound(data, 2), data(2, 1)
        data(1, 1) = "Kiwis"
        ws.Range("A2:C3").Value = data
        Sheets("Other").Range("A1:B1").Value = Array("one", "two")
        Sheets(2).Range("A1").Offset(1, 0).Resize(2, 2) = 5
        Debug.Print Application.WorksheetFunction.Sum(ws.Range("C2:C5")), WorksheetFunction.VLookup("Figs", ws.Range("A1:E5"), 4, False)
        Debug.Print ActiveSheet.Name, Application.Intersect(ws.Range("A1:C3"), ws.Range("B2:D9")).Address(False, False)
        Debug.Print Union(ws.Range("A1"), ws.Range("C1:C2")).Address
        Debug.Print Evaluate("SUM(C2:C5)*2"), [C2]
End Sub

Sub T_looks_are_changed()
        With Range("A1:E1")
            .Font.Bold = True
            .Font.Color = RGB(255, 0, 0)
            .Font.Size = 14
            .Interior.Color = vbYellow
            .HorizontalAlignment = xlCenter
            .WrapText = True
            .Borders(xlEdgeBottom).LineStyle = xlContinuous
            .Borders(xlEdgeBottom).Weight = xlThick
        End With
        Range("E2:E5").NumberFormat = "#,##0.00"
        Columns("A").ColumnWidth = 20
        Rows(1).RowHeight = 30
        Columns("B").Hidden = True
        Range("A3").Style = "Good"
        Debug.Print Range("A1").Font.Bold, Range("A1").Font.Color, Range("E2").Text, Range("A1:A2").Font.Bold
        Debug.Print Columns(1).ColumnWidth, Rows(1).RowHeight, Range("A1").Interior.Color = 65535
End Sub

Sub T_rows_and_cells_move()
        Rows(3).Delete
        Rows("2:3").Insert
        Range("A2").Value = "new"
        Columns("B").Delete Shift:=xlToLeft
        Range("A4:B4").Copy Destination:=Sheets("Other").Range("C3")
        Range("A5").Cut Sheets("Other").Range("A9")
        Range("D4").Copy
        Range("F4:F5").PasteSpecial Paste:=xlPasteValues
        Application.CutCopyMode = False
        Range("H1").Value = 1: Range("H2").Value = 3
        Range("H1:H2").AutoFill Range("H1:H5")
        Range("I1") = "Mon": Range("I1").AutoFill Destination:=Range("I1:I3"), Type:=xlFillDefault
        Range("A6").Insert Shift:=xlDown
End Sub

Sub T_live_values_match_the_saved_file()
        Dim i As Long, r As Long, c As Long
        For i = 1 To 200
            Cells(i, 10).Value = i
            Cells(i, 11).Formula = "=J" & i & "^2+SUM(C2:C5)"
        Next
        Range("C2").Value = 100
        Rows(5).Insert
        Range("J3:K8").Copy Range("M1")
        Range("K100").Copy Range("L100")
        For i = 199 To 1 Step -2: If Cells(i, 10).Value Mod 3 = 0 Then Rows(i).Delete
        Next
        For r = 1 To 130: For c = 10 To 15: Debug.Print Cells(r, c).Text & "|";: Next: Debug.Print: Next
End Sub

Sub T_many_small_changes_become_few_operations()
        Dim i As Long
        For i = 1 To 3000
            Cells(i, 10).Value = i
            Cells(i, 11).Formula = "=J" & i & "*2"
            Cells(i, 12).Interior.Color = vbRed
        Next
        For i = 3000 To 2951 Step -1
            If Cells(i, 11).Value Mod 4 = 0 Then Rows(i).Delete
        Next
        Debug.Print Cells(Rows.Count, 10).End(xlUp).Row
End Sub

Sub T_one_formula_fills_a_range()
        Range("A1:B3").Value = 2
        Range("C1:C3").Select
        Selection.FormulaArray = "=RC[-2]:R[2]C[-2]*RC[-1]:R[2]C[-1]"
        Debug.Print Range("C2").HasArray, Range("C2").HasSpill, Range("C2").CurrentArray.Address, Range("C3").Value
        Range("D1").FormulaArray = "=SUM(A1:A3*B1:B3)"
        Range("F1").Formula2 = "=SEQUENCE(3)"
        Debug.Print Range("F1").HasSpill, Range("F1").HasArray, Range("F1").SpillingToRange.Address, Range("F3").SpillParent.Address
        Debug.Print Range("C1").FormulaArray, Range("D1").FormulaR1C1, Range("A1:C1").HasFormula
        On Error Resume Next
        Debug.Print Range("A1").CurrentArray.Address
        Debug.Print Err.Description
End Sub

Sub T_cells_before_and_after_a_formula_are_found()
        Range("A1").Value = 1: Range("A2").Value = 2
        Range("B1").Formula = "=SUM(A1:A2)"
        Range("C1").Formula = "=B1*$D$4"
        Debug.Print Range("C1").DirectPrecedents.Address, Range("C1").Precedents.Address
        Debug.Print Range("A2").DirectDependents.Address, Range("A2").Dependents.Address
        On Error Resume Next
        Debug.Print Range("A1").Precedents.Address
        Debug.Print Err.Description
End Sub

Sub T_recorded_letters_get_their_own_look()
        Range("A1").Select
        ActiveCell.FormulaR1C1 = "Total in EUR"
        With ActiveCell.Characters(Start:=1, Length:=5).Font
            .Name = "Arial"
            .FontStyle = "Bold"
            .Size = 14
            .Strikethrough = False
            .Superscript = False
            .Subscript = False
            .OutlineFont = False
            .Shadow = False
            .Underline = xlUnderlineStyleNone
            .Color = RGB(255, 0, 0)
            .TintAndShade = 0
            .ThemeFont = xlThemeFontNone
        End With
        Range("A1").Characters(10, 3).Font.Superscript = True
        Debug.Print Range("A1").Characters(1, 5).Font.Bold, Range("A1").Characters(6).Font.Bold, Range("A1").Characters.Font.Bold
        Debug.Print Range("A1").Characters(1, 5).Text, Range("A1").Characters.Count
        Range("A1").Characters(7, 2).Text = "of"
        Range("A2").Value = "x2"
        Range("A2").Font.Superscript = True
        Debug.Print Range("A1").Value, Range("A2").Font.Superscript, Range("A1").Characters(1, 1).Font.Size
End Sub

Sub T_new_rows_look_like_the_side_they_are_told()
        Rows(1).Interior.Color = vbRed
        Range("A1").Interior.Color = vbRed
        Range("A2").Interior.Color = vbGreen
        Rows("2:2").Select
        Selection.Insert Shift:=xlDown, CopyOrigin:=xlFormatFromRightOrBelow
        Debug.Print Range("A2").Interior.Color = vbGreen
        Rows("2:2").Insert Shift:=xlDown, CopyOrigin:=xlFormatFromLeftOrAbove
        Debug.Print Range("A2").Interior.Color = vbRed
        Range("B2").Interior.Color = vbBlue
        Range("A2").Insert Shift:=xlToRight, CopyOrigin:=xlFormatFromRightOrBelow
        Debug.Print Range("A2").Interior.Color = vbRed, Range("B2").Interior.Color = vbRed, Range("C2").Interior.Color = vbBlue
End Sub

Sub T_names_belong_to_the_workbook_or_a_sheet()
        ActiveWorkbook.Names.Add Name:="Rate", RefersToR1C1:="=Data!R2C4"
        ActiveWorkbook.Names("Rate").Comment = "The rate"
        Worksheets("Other").Names.Add Name:="Rate", RefersTo:="=Data!$D$3"
        ActiveWorkbook.Names.Add "Hidden", "=5", False
        Range("A2:A5").Name = "People"
        Range("B2:B5").Name = "Data!Cities"
        Debug.Print Names("Rate").RefersToRange.Address, Worksheets("Other").Names(1).Name
        Debug.Print Worksheets("Other").Range("Rate").Address, Range("A2:A5").Name.Name
        Debug.Print Names("Hidden").Visible, Names("Rate").RefersToR1C1
        Dim n As Name
        For Each n In ActiveWorkbook.Names
            If n.Name Like "Peo*" Then n.Delete
        Next
        Debug.Print ActiveWorkbook.Names.Count
End Sub

Sub T_windows_show_what_they_were_told()
        ActiveWindow.ScrollRow = 2
        ActiveWindow.ScrollRow = 3
        ActiveWindow.ScrollColumn = 2
        ActiveWindow.SmallScroll Down:=6
        ActiveWindow.Zoom = 85
        ActiveWindow.DisplayGridlines = False
        ActiveWindow.DisplayHeadings = False
        ActiveWindow.DisplayZeros = False
        ActiveWindow.View = xlPageBreakPreview
        Application.StatusBar = "Working"
        Application.Cursor = xlWait
        Application.Calculation = xlCalculationManual
        Debug.Print ActiveWindow.ScrollRow, ActiveWindow.Zoom, ActiveWindow.View, ActiveWindow.DisplayZeros
        Application.Goto Reference:="Other!R5C3", Scroll:=True
        Debug.Print ActiveSheet.Name, ActiveCell.Address, ActiveWindow.ScrollColumn
        Range("C5:D6").Name = "Spot"
        Sheets("Data").Select
        Application.Goto "Spot"
        Debug.Print Selection.Address, Application.International(xlDecimalSeparator), IsError(Application.Caller)
End Sub

Sub T_colors_of_the_theme_and_special_fills_are_kept()
        Range("A1:E1").Select
        With Selection.Interior
            .Pattern = xlSolid
            .PatternColorIndex = xlAutomatic
            .ThemeColor = xlThemeColorAccent1
            .TintAndShade = 0.5
            .PatternTintAndShade = 0
        End With
        With Selection.Font
            .ThemeColor = xlThemeColorDark1
            .TintAndShade = 0
        End With
        Range("A2").Select
        With Selection.Interior
            .Pattern = xlGray16
            .PatternColorIndex = xlAutomatic
            .Color = 65535
            .TintAndShade = 0
        End With
        Range("A3").Select
        With Selection.Interior
            .Pattern = xlPatternLinearGradient
            .Gradient.Degree = 90
            .Gradient.ColorStops.Clear
        End With
        With Selection.Interior.Gradient.ColorStops.Add(0)
            .ThemeColor = xlThemeColorDark1
            .TintAndShade = 0
        End With
        With Selection.Interior.Gradient.ColorStops.Add(1)
            .Color = 255
            .TintAndShade = 0
        End With
        Debug.Print Range("A2").Interior.PatternColorIndex = xlAutomatic, Range("A1").Font.ThemeColor
        Debug.Print Range("A3").Interior.Pattern = xlPatternLinearGradient, Range("A3").Interior.Gradient.ColorStops.Count
        ActiveSheet.Tab.Color = 255
        ActiveSheet.Tab.TintAndShade = 0
End Sub

Sub T_cell_styles_are_made_and_given()
        ActiveWorkbook.Styles.Add Name:="Key"
        With ActiveWorkbook.Styles("Key")
            .NumberFormat = "0.0"
            .Font.Bold = True
            .Interior.Color = vbYellow
            .Borders.Item(xlBottom).LineStyle = xlContinuous
            .HorizontalAlignment = xlCenter
        End With
        Range("C2:C3").Style = "Key"
        Range("D2").Style = "Good"
        Debug.Print Range("C3").Style, Range("D2").Style.Name, Range("A1").Style
End Sub

Sub T_properties_can_be_read_and_set()
        ActiveWorkbook.BuiltinDocumentProperties("Title") = "Sales"
        ActiveWorkbook.BuiltinDocumentProperties("Subject").Value = "Fruit"
        ActiveWorkbook.CustomDocumentProperties.Add Name:="Version", LinkToContent:=False, _
            Type:=msoPropertyTypeNumber, Value:=3
        ActiveWorkbook.CustomDocumentProperties("version").Value = 4
        Dim p As Object
        For Each p In ActiveWorkbook.CustomDocumentProperties
            Debug.Print p.Name, p.Value
        Next
        Debug.Print ActiveWorkbook.BuiltinDocumentProperties("Title").Value, ActiveWorkbook.Title
        Debug.Print ActiveWorkbook.Theme.ThemeColorScheme.Colors(msoThemeAccent1).RGB, ActiveWorkbook.Colors(3)
        On Error Resume Next
        Debug.Print ActiveWorkbook.BuiltinDocumentProperties("Author").Value
        Debug.Print Err.Description
End Sub

Sub T_recorded()
    Range("A1:E1").Select
    Selection.Font.Bold = True
    With Selection.Interior
        .Pattern = xlSolid
        .PatternColorIndex = xlAutomatic
        .ThemeColor = xlThemeColorAccent1
        .TintAndShade = 0.799981688894314
        .PatternTintAndShade = 0
    End With
    With Selection.Font
        .Name = "Arial"
        .Superscript = False
        .Underline = xlUnderlineStyleNone
        .Color = -16383844
        .ThemeFont = xlThemeFontNone
    End With
    Selection.Borders(xlDiagonalDown).LineStyle = xlNone
    With Selection.Borders(xlEdgeLeft)
        .LineStyle = xlContinuous
        .ColorIndex = 0
        .Weight = xlThin
    End With
    Columns("A:A").EntireColumn.AutoFit
    Range("C2").Select
    ActiveCell.FormulaR1C1 = "5"
    ActiveCell.Offset(1, 0).Range("A1").Select
    ActiveWindow.SmallScroll Down:=-3
    Selection.End(xlDown).Select
    Debug.Print ActiveCell.Address
End Sub

Sub T_refusals()
    On Error Resume Next
    ActiveWorkbook.CustomViews.Add "a": E "views": Sheets.Add Type:=xlChart: E "chart sheet": ActiveSheet.SetBackgroundPicture "a.png": E "picture": Application.Goto "Nowhere": E "nowhere": Range("A1").Style = "Missing": E "style": Range("A1").Justify: E "justify"
    Debug.Print Range("A1:A2").Value.Nothing1: E "array": Range("A1").Nothing1: E "range": Worksheets("Data").Nothing1: E "sheet": ActiveWorkbook.Nothing1: E "book": Range("A1").Font.Nothing1 = 1: E "font": Range("A1").Interior.Nothing1 = 1: E "interior": Range("A1").Borders.Nothing1 = 1: E "borders"
    Range("A1:B2,D4").Insert: E "areas": Range("XFD1").Insert xlToRight: E "edge": Range("XFD1") = 1: Range("A1").Insert xlToRight: E "full row": Range("A1048576") = 1: Rows(1).Insert: E "full column": ActiveSheet.Cells(0, 1).Value = 1: E "zero": ActiveSheet.Cells(1048577, 1).Value = 1: E "too far": Range("A0").Value = 1: E "row 0"
End Sub
