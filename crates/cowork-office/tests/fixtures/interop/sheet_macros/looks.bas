Sub E(what As String)
    If Err.Number <> 0 Then Debug.Print what & ": " & Err.Number & " " & Err.Description Else Debug.Print what & " is fine"
    Err.Clear
End Sub

Sub T_font()
    With Range("G1:H2").Font
        .Bold = True: .Italic = True: .Size = 14: .Name = "Arial": .Color = RGB(255, 0, 0): .Underline = xlUnderlineStyleSingle: .Strikethrough = True
        Debug.Print .Bold, .Italic, .Size, .Name, .Color, .Underline, .Strikethrough, .ColorIndex, .FontStyle
    End With
    Range("H2").Font.Size = 9: Debug.Print IsNull(Range("G1:H2").Font.Size), IsNull(Range("A1:A2").Font.Bold)
    Range("G3").Font.ColorIndex = 5: Debug.Print Range("G3").Font.Color, Range("G3").Font.ColorIndex
    Range("G4").Font.ThemeColor = xlThemeColorAccent1: Range("G4").Font.TintAndShade = 0.4: Debug.Print Range("G4").Font.Color
    Range("G5").Font.FontStyle = "Bold Italic": Debug.Print Range("G5").Font.Bold, Range("G5").Font.Italic, Range("G5").Font.FontStyle
    Range("G6").Font.Underline = xlUnderlineStyleDouble: Range("G7").Font.Underline = False
    Range("G1").Font.Color = xlAutomatic: Range("H1").Font.ColorIndex = xlAutomatic
    Range("G8").Font.Color = vbBlue: Range("G8").Font.Superscript = True: Range("G9").Font.Subscript = True
    Debug.Print Range("G8").Font.Superscript
    Range("A2,C3").Font.Bold = True: Rows(4).Font.Italic = True: Cells.Font.Name = "Calibri"
End Sub

Sub T_font_errors()
    On Error Resume Next
    Range("A1").Font.Size = 0: E "small": Range("A1").Font.Size = 500: E "large": Range("A1").Font.Size = "x": E "text"
    Range("A1").Font.ColorIndex = 99: E "index": Range("A1").Font.Color = -1: E "color": Range("A1").Font.Wrong = 1: E "member"
    Range("A1").Font.Bold = "x": E "bold text": Range("A1").Font.ThemeColor = 40: E "theme"
    Range("A1").Font.OutlineFont = True: E "outline": Range("A1").Font.Shadow = True: E "shadow": Range("A1").Font.ThemeFont = 1: E "theme font"
    Debug.Print Range("A1").Font.Background: E "background": Range("A1").Font = 5: E "itself"
    Range("A1").Font.Name = "": E "no name"
End Sub

Sub T_interior()
    With Range("G1")
        .Interior.Color = RGB(1, 2, 3): Debug.Print .Interior.Color, .Interior.Pattern, .Interior.ColorIndex
        .Interior.ColorIndex = 6: Debug.Print .Interior.Color, .Interior.ColorIndex
        .Interior.ColorIndex = xlNone: Debug.Print .Interior.Color, .Interior.Pattern, .Interior.ColorIndex
        .Interior.Pattern = xlSolid: Debug.Print .Interior.Pattern
        .Interior.ThemeColor = xlThemeColorAccent2: .Interior.TintAndShade = -0.25: Debug.Print .Interior.Color, .Interior.ThemeColor, .Interior.TintAndShade
        .Interior.Pattern = xlNone
    End With
    Debug.Print Range("A1").Interior.Color, IsNull(Range("A1:A2").Interior.Color)
    Range("G2").Interior.PatternColorIndex = xlAutomatic: Range("G2").Interior.PatternColor = 5
    On Error Resume Next
    Range("G2").Interior.Pattern = xlGray50: E "pattern": Range("G2").Interior.Pattern = 77: E "wrong pattern": Range("G2").Interior.Color = "blue": E "text"
    Range("G2").Interior.InvertIfNegative = True: E "invert": Debug.Print Range("G2").Interior.Nothing1: E "member"
End Sub

Sub T_gradient()
    On Error Resume Next
    With Range("G1").Interior
        Debug.Print .Gradient.Degree: E "no gradient"
        .Pattern = xlPatternLinearGradient: E "pattern"
        .Gradient.Degree = 90: E "degree"
        .Gradient.ColorStops.Clear: E "clear"
        .Gradient.ColorStops.Add(0).Color = RGB(255, 0, 0): E "first"
        .Gradient.ColorStops.Add(1).Color = RGB(0, 0, 255): E "second"
        Debug.Print .Gradient.Degree, .Gradient.ColorStops.Count, .Gradient.ColorStops(1).Position, .Gradient.ColorStops(2).Color, .Pattern
        .Gradient.ColorStops(2).ThemeColor = xlThemeColorAccent1: E "theme": .Gradient.ColorStops(2).TintAndShade = 0.5: E "tint"
        .Gradient.ColorStops(3).Color = 5: E "third": .Gradient.ColorStops.Add(4): E "position": .Gradient.ColorStops(1).Delete: E "delete"
    End With
    Range("G2").Interior.Pattern = xlPatternRectangularGradient: E "rectangular"
    Debug.Print Range("G2").Interior.Gradient.RectangleLeft: E "rectangle"
End Sub

Sub T_borders()
    Range("G1:H3").Borders.LineStyle = xlContinuous: Debug.Print Range("G1").Borders.LineStyle, Range("G1").Borders(xlEdgeTop).Weight, Range("G1").Borders.Count
    With Range("G5:I7").Borders(xlEdgeBottom)
        .LineStyle = xlDouble: .Color = RGB(0, 128, 0): Debug.Print .LineStyle, .Color, .Weight, .ColorIndex
    End With
    Range("G5:I7").Borders(xlInsideVertical).LineStyle = xlDash: Range("G5:I7").Borders(xlInsideHorizontal).Weight = xlThin
    Range("G9").Borders(xlEdgeLeft).Weight = xlThick: Range("G9").Borders(xlEdgeRight).Weight = xlHairline: Range("G9").Borders(xlEdgeTop).Weight = xlMedium
    Debug.Print Range("G9").Borders(xlEdgeLeft).LineStyle, Range("G9").Borders(xlEdgeLeft).Weight, IsNull(Range("G9").Borders.LineStyle)
    Range("G11").Borders(xlDiagonalUp).LineStyle = xlNone
    Range("G1:H1").Borders(xlEdgeTop).LineStyle = xlNone: Range("G1:H3").Borders(xlEdgeLeft).ColorIndex = 3
    Range("G12").Borders.Color = 255: Range("G13").Borders.Weight = xlMedium: Range("G14").Borders(xlEdgeTop).ThemeColor = 5: Range("G14").Borders(xlEdgeTop).TintAndShade = 0.2
    On Error Resume Next
    Range("G15").Borders(xlTop).LineStyle = xlDot: E "dot": Range("G16").Borders(xlLeft).LineStyle = xlDashDot: E "left": Range("G17").Borders(xlEdgeTop).LineStyle = xlSlantDashDot: E "slant": Range("G18").Borders(xlEdgeTop).LineStyle = xlDashDotDot: E "dash dot dot"
    On Error Resume Next
    Range("G11").Borders(xlDiagonalDown).LineStyle = xlContinuous: E "diagonal": Debug.Print Range("A1").Font.Parent Is Nothing: E "parent"
    Range("G1").Borders(99).LineStyle = 1: E "side": Range("G1").Borders.LineStyle = 77: E "style": Range("G1").Borders.Weight = 9: E "weight": Range("G1").Borders.Other = 1: E "member"
End Sub

Sub T_alignment()
    With Range("G1:H2")
        .HorizontalAlignment = xlCenter: .VerticalAlignment = xlTop: .WrapText = True: .Orientation = 45: .IndentLevel = 0: .ShrinkToFit = False
        Debug.Print .HorizontalAlignment, .VerticalAlignment, .WrapText, .Orientation, .IndentLevel, .ShrinkToFit
    End With
    Range("G3").HorizontalAlignment = xlLeft: Range("G3").IndentLevel = 2: Range("G4").HorizontalAlignment = xlRight: Range("G5").HorizontalAlignment = xlCenterAcrossSelection
    Range("G6").HorizontalAlignment = xlJustify: Range("G7").HorizontalAlignment = xlFill: Range("G8").HorizontalAlignment = xlDistributed: Range("G9").HorizontalAlignment = xlGeneral
    Range("G3").VerticalAlignment = xlCenter: Range("G4").VerticalAlignment = xlBottom: Range("G5").VerticalAlignment = xlJustify: Range("G6").VerticalAlignment = xlDistributed
    Range("G7").Orientation = xlVertical: Range("G8").Orientation = xlUpward: Range("G9").Orientation = xlDownward: Range("G10").Orientation = -30: Range("G11").Orientation = xlHorizontal
    Debug.Print Range("G7").Orientation, Range("G8").Orientation, Range("G9").Orientation, Range("G10").Orientation, IsNull(Range("G1:G3").HorizontalAlignment)
    Range("G12").ShrinkToFit = True: Range("G13").Locked = False: Range("G13").FormulaHidden = True: Debug.Print Range("G13").Locked, Range("G13").FormulaHidden, IsNull(Range("G12:G13").Locked)
    On Error Resume Next
    Range("G1").HorizontalAlignment = 5: E "horizontal": Range("G1").VerticalAlignment = 5: E "vertical": Range("G1").Orientation = 200: E "turned": Range("G1").IndentLevel = 300: E "indent": Range("G1").IndentLevel = -1: E "less"
    Range("G1").InsertIndent 2: E "insert indent": Range("G1").ReadingOrder = xlRTL: E "right to left": Range("G1").AddIndent = True: E "add indent": Debug.Print Range("G1").ReadingOrder: E "order"
End Sub

Sub T_styles()
    Dim s
    Debug.Print Range("A1").Style, Range("A1").Style.Name, ActiveWorkbook.Styles.Count > 0, ActiveWorkbook.Styles("Normal").Font.Name
    Range("G1").Style = "Good": Range("G2").Style = "Heading 1": Range("G3").Style = "20% - Accent1": Range("G4").Style = "Percent": Range("G5").Style = "Comma": Range("G6").Style = "Currency"
    Debug.Print Range("G1").Style.Name, Range("G1").Interior.Color, Range("G2").Font.Size, Range("G4").NumberFormat, Range("G1").Style.BuiltIn
    Set s = ActiveWorkbook.Styles.Add("Mine"): s.Font.Bold = True: s.Interior.Color = RGB(9, 8, 7): s.NumberFormat = "0.0": s.HorizontalAlignment = xlCenter: s.Borders.Item(xlTop).LineStyle = xlContinuous
    Range("G7").Style = "Mine": Range("G7").Value = 5: Debug.Print Range("G7").Text, Range("G7").Font.Bold, s.Name, s.BuiltIn, s.IncludeFont, s.IncludeBorder
    s.Font.Italic = True: Debug.Print Range("G7").Font.Italic
    ActiveWorkbook.Styles("Good").Font.Size = 20: Debug.Print Range("G1").Font.Size
    On Error Resume Next
    Range("G8").Style = "Nothing": E "unknown": ActiveWorkbook.Styles.Add "Mine": E "twice": Debug.Print ActiveWorkbook.Styles("Unknown").Name: E "read unknown"
    ActiveWorkbook.Styles("Normal").Delete: E "delete normal": s.IncludeNumber = False: E "leave out": s.Delete: E "delete": Debug.Print Range("G7").Style.Name
    ActiveWorkbook.Styles.Merge ActiveWorkbook: E "merge": For Each s In ActiveWorkbook.Styles: Exit For: Next: Debug.Print TypeName(s)
End Sub

Sub T_characters()
    Range("G1").Value = "Hello World": With Range("G1").Characters(1, 5): .Font.Bold = True: .Font.Color = RGB(255, 0, 0): Debug.Print .Text, .Count, .Font.Bold: End With
    Range("G1").Characters(7).Font.Italic = True: Debug.Print Range("G1").Characters(7, 100).Text, IsNull(Range("G1").Font.Bold)
    Range("G2").Value = "abc": Range("G2").Characters(2, 1).Text = "XY": Debug.Print Range("G2").Value
    Range("G2").Characters(1, 1).Delete: Debug.Print Range("G2").Value: Range("G2").Characters(2, 0).Insert "--": Debug.Print Range("G2").Value
    Range("G1").Characters(1, 3).Font.Size = 20: Range("G1").Characters(1, 3).Font.Name = "Arial": Range("G1").Characters(1, 3).Font.Underline = xlUnderlineStyleSingle: Range("G1").Characters(3, 3).Font.Superscript = True
    On Error Resume Next
    Range("C2").Characters(1, 1).Font.Bold = True: E "number": Range("E2").Characters(1, 1).Font.Bold = True: E "formula": Range("G1").Characters(1, 1).Nothing1 = 1: E "member"
    Range("G1").Characters(40, 2).Font.Bold = True: E "behind": Range("G3").Characters.Text = "all": E "all": Debug.Print Range("G3").Value, Range("G1:G2").Characters.Text: E "two cells"
End Sub

Sub T_display()
    On Error Resume Next
    Debug.Print Range("A1").DisplayFormat.Font.Bold, Range("A1").DisplayFormat.Font.Color, Range("A1").DisplayFormat.NumberFormat, Range("A1").DisplayFormat.HorizontalAlignment, Range("A1").DisplayFormat.Borders(xlEdgeTop).LineStyle: E "display"
    Range("A1").DisplayFormat.Font.Bold = False: E "read only"
    Debug.Print Range("A1").Errors.Item(1).Value, Range("A1").Errors(xlNumberAsText).Ignore, Range("A1").Errors.Count: E "errors": Range("A1").Errors(1).Ignore = True: E "ignore"
End Sub
