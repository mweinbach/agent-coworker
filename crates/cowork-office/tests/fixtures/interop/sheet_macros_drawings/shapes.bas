Private Sub Said()
    If Err.Number = 0 Then
        Debug.Print "fine"
    Else
        Debug.Print Err.Number & " " & Err.Description
        Err.Clear
    End If
End Sub

Private Sub Where(s As Object)
    Debug.Print s.Name & ": " & Round(s.Left, 4) & " " & Round(s.Top, 4) & " " & Round(s.Width, 4) & " " & Round(s.Height, 4)
End Sub

Sub T_list()
    Dim s As Shape, i As Long
    Debug.Print ActiveSheet.Shapes.Count, Sheets("Other").Shapes.Count, TypeName(Sheets("Other").Shapes)
    For Each s In Sheets("Other").Shapes
        i = i + 1
        Debug.Print s.Name, s.Type, TypeName(s), s.AutoShapeType, s.Visible, s.ID, s.ZOrderPosition
        Where s
    Next
    With Sheets("Other")
        Debug.Print .Shapes(1).Name, .Shapes("DOT").Name, .Shapes.Item(3).AlternativeText, .Shapes.Item("Twin").AlternativeText
        Debug.Print .Shapes(4).AlternativeText, .Shapes(CDbl(2)).Name, .Shapes(Array("Box", "Dot")(1)).Name
    End With
End Sub

Sub T_facts()
    Dim s As Object, n
    For Each n In Array("Box", "Dot", "Twin", "Way", "Button 1", "Ghost", "Logo")
        Set s = Sheets("Other").Shapes(n)
        Debug.Print n; s.Rotation; s.HorizontalFlip; s.VerticalFlip; "[" & s.AlternativeText & "]"; "[" & s.Title & "]"; s.LockAspectRatio; s.Placement
        Debug.Print "[" & s.OnAction & "]"; s.Connector; s.HasTextFrame; s.HasChart; s.HasTable; s.HasSmartArt; s.Child; s.Locked; s.PrintObject; s.Enabled
        Debug.Print s.TopLeftCell.Address, s.BottomRightCell.Address, s.Parent.Name, s.Name
        Debug.Print s.TextFrame2.HasText, s.Fill.Visible, s.Line.Visible, s.Line.Weight, s.Line.DashStyle, s.Line.BeginArrowheadStyle, s.Line.EndArrowheadStyle
    Next
    Debug.Print Sheets("Other").Shapes("Small").Type, TypeName(Sheets("Other").Shapes("Small")), Sheets("Other").Shapes(9).Name
End Sub

Sub T_missing()
    On Error Resume Next
    Dim s As Object
    Set s = Sheets("Other").Shapes("Nobody"): Said
    Set s = Sheets("Other").Shapes(0): Said
    Set s = Sheets("Other").Shapes(99): Said
    Set s = Sheets("Other").Shapes(-1): Said
    Set s = Sheets("Other").Shapes(): Said
    Set s = Sheets("Other").Shapes(1, 2): Said
    Set s = Sheets("Other").Shapes(Null): Said
    Set s = Sheets("Other").Buttons("Box"): Said
    Set s = Sheets("Other").Buttons(2): Said
    Set s = Sheets("Other").TextBoxes(0): Said
    Set s = Sheets("Other").Shapes(1): Said
    Debug.Print s.Nothing: Said
    s.Nothing = 1: Said
    Debug.Print s.TextFrame.Nothing: Said
    s.TextFrame.Nothing = 1: Said
    s.Rotation = "a": Said
    s.Left = -1: Said
    s.Width = 1E+30: Said
    s.Placement = 9: Said
    s.AutoShapeType = 0: Said
    s.AutoShapeType = 140: Said
    s.ZOrder 9: Said
    s.Name = "  ": Said
    s.Name = String(300, "a"): Said
    s.ShapeStyle = 0: Said
    s.ShapeStyle = 43: Said
    s.Line.DashStyle = 0: Said
    s.Line.DashStyle = 13: Said
    s.Fill.ForeColor.ObjectThemeColor = 17: Said
    s.Fill.ForeColor.ObjectThemeColor = 0: Said
    s.Fill.ForeColor.SchemeColor = 99: Said
    s.Fill.ForeColor.Nothing = 1: Said
    Debug.Print s.Fill.ForeColor.Nothing: Said
    s.TextFrame.Characters.Font.ColorIndex = 57: Said
    s.OnAction = "'Book2.xlsx'!Main": Said
    s.Select: Said
    s.ScaleWidth -1, 0: Said
    Sheets("Other").Shapes.AddShape 0, 1, 1, 1, 1: Said
    Sheets("Other").Shapes.AddShape 1, -1, 1, 1, 1: Said
    Sheets("Other").Shapes.AddShape 1, 1, 1, 1, 1, 1: Said
    Sheets("Other").Shapes.AddFormControl 3, 1, 1, 9, 9: Said
    Sheets("Other").Shapes.AddTextEffect 1, "a", "Arial", 0, 0, 0, 1, 1: Said
    Sheets("Other").Shapes.Nothing: Said
    Sheets("Other").DrawingObjects.Add 1, 1, 9, 9: Said
End Sub

Sub T_refused1()
    ActiveSheet.Shapes.AddPicture "C:\a.png", True, True, 1, 1, 9, 9
End Sub

Sub T_refused2()
    ActiveSheet.Shapes.AddPicture2 "C:\a.png", True, True, 1, 1, 9, 9, 0
End Sub

Sub T_refused3()
    ActiveSheet.Pictures.Insert "C:\a.png"
End Sub

Sub T_refused4()
    ActiveSheet.Pictures.Add 1, 1, 1, 1
End Sub

Sub T_refused5()
    ActiveSheet.Shapes.AddOLEObject "Word.Document"
End Sub

Sub T_refused6()
    Sheets("Other").Shapes("Box").Fill.UserPicture "C:\a.png"
End Sub

Sub T_refused7()
    Sheets("Other").Shapes("Box").OnAction = "Book9.xlsm!Main"
End Sub

Sub T_refused8()
    ActiveSheet.Shapes.AddShape(1, 1, 1, 9, 9).Hyperlink.Address = "https://example.org"
End Sub

Sub T_cannot()
    On Error Resume Next
    Dim s As Object, n
    Set s = Sheets("Other").Shapes("Box")
    ActiveSheet.Shapes.BuildFreeform 1, 1, 1: Said
    ActiveSheet.Shapes.AddCurve 1: Said
    ActiveSheet.Shapes.AddPolyline 1: Said
    ActiveSheet.Shapes.AddCallout 1, 1, 1, 1, 1: Said
    ActiveSheet.Shapes.AddSmartArt 1: Said
    ActiveSheet.Shapes.AddDiagram 1: Said
    ActiveSheet.Shapes.AddCanvas 1, 1, 1, 1: Said
    s.Cut: Said
    s.Ungroup: Said
    s.Regroup: Said
    s.Group: Said
    Debug.Print s.GroupItems.Count: Said
    Debug.Print s.ControlFormat.Value: Said
    Debug.Print s.LinkFormat.Locked: Said
    Sheets("Other").Shapes.Range(Array("Box", "Dot")).Group: Said
    Sheets("Other").Shapes.Range(Array("Box", "Dot")).Distribute 1, 0: Said
    s.Shadow.Visible = True: Said
    s.ThreeD.BevelTopType = 3: Said
    s.Glow.Radius = 3: Said
    s.SoftEdge.Type = 3: Said
    s.Reflection.Type = 3: Said
    s.PictureFormat.Brightness = 0.3: Said
    s.TextEffect.Text = "a": Said
    s.Adjustments(1) = 0.3: Said
    s.PickUp: Said
    s.Apply: Said
    s.SetShapesDefaultProperties: Said
End Sub

Sub T_add()
    Dim s As Shape
    With Sheets("Plain").Shapes
        Set s = .AddShape(msoShapeRectangle, 10, 20, 30, 40): Where s
        Set s = .AddShape(msoShapeRoundedRectangle, 200.5, 50.25, 120, 40): Where s
        Set s = .AddShape(msoShapeOval, 0, 0, 0, 0): Where s
        Set s = .AddShape(msoShapeRightArrow, 700, 900, 1, 1): Where s
        Set s = .AddShape(msoShapeFlowchartDecision, 64, 15, 10, 10): Where s
        Set s = .AddShape(msoShape5pointStar, 1, 1, 1, 1): Where s
        Set s = .AddShape(109, 1, 1, 1, 1): Where s
        Set s = .AddShape(139, 1, 1, 1, 1): Where s
        Set s = .AddShape(179, 1, 1, 1, 1): Where s
        Set s = .AddTextbox(msoTextOrientationHorizontal, 300, 80, 90, 25): Where s
        Set s = .AddLabel(1, 300, 80, 90, 25): Where s
        Set s = .AddLine(100, 200, 50, 20): Where s
        Set s = .AddLine(1, 2, 3, 4): Where s
        Set s = .AddConnector(msoConnectorElbow, 100, 2, 3, 4): Where s
        Set s = .AddConnector(msoConnectorCurve, 1, 20, 3, 4): Where s
        Set s = .AddConnector(msoConnectorStraight, 1, 2, 3, 4): Where s
        Set s = .AddTextEffect(1, "Two" & vbLf & "lines here", "Arial", 24, msoTrue, msoFalse, 10, 10): Where s
        Set s = .AddFormControl(xlButtonControl, 1, 2, 70, 20): Where s
        Set s = .AddFormControl(xlLabel, 1, 2, 70, 20): Where s
        Debug.Print .Count
    End With
End Sub

Sub T_add_old()
    Dim s As Object
    With Sheets("Plain")
        Set s = .Buttons.Add(300, 20, 90, 25): Where s
        s.Caption = "Run it"
        s.OnAction = "'Test.xlsm'!T_list"
        Set s = .TextBoxes.Add(1, 2, 3, 4): Where s
        s.Text = "Words"
        Set s = .Rectangles.Add(1, 2, 3, 4): Where s
        s.Interior.Color = vbYellow
        s.Border.Color = vbRed
        Set s = .Ovals.Add(1, 2, 3, 4): Where s
        s.Interior.ColorIndex = xlNone
        s.Border.ColorIndex = 5
        Set s = .Lines.Add(10, 20, 3, 4): Where s
        Debug.Print .Buttons.Count, .TextBoxes.Count, .Rectangles.Count, .Ovals.Count, .Lines.Count, .Pictures.Count, .DrawingObjects.Count
        Debug.Print TypeName(.Buttons), TypeName(.TextBoxes), TypeName(.Rectangles), TypeName(.Ovals), TypeName(.Lines), TypeName(.Pictures), TypeName(.DrawingObjects)
        Debug.Print .Buttons(1).Caption, .TextBoxes("TextBox 2").Text, .DrawingObjects(3).Name, .Buttons.Parent.Name
        .Buttons.Caption = "All"
        .Rectangles.Fill.ForeColor.RGB = vbBlue
        .DrawingObjects.Placement = 3
        .Ovals.Delete
        Debug.Print .Shapes.Count
    End With
    Debug.Print Sheets("Other").Pictures(1).Name, Sheets("Other").Lines.Count, Sheets("Other").DrawingObjects.Count, Sheets("Other").Buttons(1).Text
    Sheets("Other").DrawingObjects.Select
End Sub

Sub T_recorded()
    ActiveSheet.Shapes.AddShape(msoShapeRoundedRectangle, 200, 50, 120, 40).Select
    With Selection.ShapeRange.Fill
        .Visible = msoTrue
        .ForeColor.ObjectThemeColor = msoThemeColorAccent2
        .ForeColor.TintAndShade = 0
        .ForeColor.Brightness = 0
        .Transparency = 0.25
        .Solid
    End With
    With Selection.ShapeRange.Line
        .Visible = msoTrue
        .ForeColor.RGB = RGB(255, 0, 0)
        .Weight = 2.25
        .DashStyle = msoLineDash
        .Transparency = 0
    End With
    Selection.ShapeRange.TextFrame2.TextRange.Characters.Text = "Start"
    With Selection.ShapeRange.TextFrame2.TextRange.Characters(1, 5).ParagraphFormat
        .FirstLineIndent = 0
        .Alignment = msoAlignCenter
    End With
    With Selection.ShapeRange.TextFrame2.TextRange.Characters(1, 5).Font
        .NameComplexScript = "+mn-cs"
        .Bold = msoTrue
        .Fill.Visible = msoTrue
        .Fill.ForeColor.RGB = vbWhite
        .Fill.Transparency = 0
        .Size = 14
    End With
    Selection.ShapeRange.TextFrame2.VerticalAnchor = msoAnchorMiddle
    Selection.OnAction = "Main"
    Selection.Name = "Go"
    ActiveSheet.Shapes("Go").IncrementLeft 10
    ActiveSheet.Shapes.AddShape(msoShapeOval, 10, 200, 20, 20).ShapeStyle = msoShapeStylePreset10
    ActiveSheet.Shapes("Go").AlternativeText = "Starts the report"
    ActiveSheet.Shapes("Go").Placement = xlFreeFloating
    ActiveSheet.Shapes.AddConnector(msoConnectorStraight, 10, 20, 110, 70).Select
    Selection.ShapeRange.Line.EndArrowheadStyle = msoArrowheadTriangle
    Range("A1").Select
    Debug.Print ActiveSheet.Shapes.Count, ActiveSheet.Shapes("Go").Left, ActiveSheet.Shapes("Go").Type
    Debug.Print TypeName(Selection), ActiveSheet.Shapes("Go").TopLeftCell.Address
End Sub

Sub T_change()
    Dim s As Shape
    For Each s In Sheets("Other").Shapes
        If s.Type = msoTextBox Then s.TextFrame.Characters.Text = "Now " & s.TextFrame.Characters.Text
    Next
    With Sheets("Other").Shapes.Range(Array("Box", "Dot"))
        .Fill.ForeColor.RGB = RGB(0, 128, 0)
        .Top = 30
        Debug.Print .Count, .Item(2).Name, .Item("BOX").Name, .Name, TypeName(.Item(1))
    End With
    Sheets("Other").Shapes("Dot").ZOrder msoSendToBack
    Sheets("Other").Shapes("Dot").Rotation = 45
    Sheets("Other").Shapes("Ghost").Delete
    With Sheets("Other").Shapes("Dot").Duplicate
        .Name = "Second"
        .Visible = msoFalse
    End With
    Sheets("Other").Shapes("Box").LockAspectRatio = msoTrue
    Sheets("Other").Shapes("Box").Width = 200
    Debug.Print Sheets("Other").Shapes("Box").Height, Sheets("Other").Shapes.Count
    Debug.Print Sheets("Other").TextBoxes.Count, Sheets("Other").TextBoxes("Box").Text
End Sub

Sub T_twins()
    Dim a As Shape, b As Shape, c As Shape
    Set a = Sheets("Other").Shapes(3)
    Set b = Sheets("Other").Shapes(4)
    Debug.Print a Is b, a Is Sheets("Other").Shapes("Twin"), a.AlternativeText, b.AlternativeText
    b.ZOrder msoSendToBack
    Debug.Print a.AlternativeText, b.AlternativeText, a.ZOrderPosition, b.ZOrderPosition
    b.Name = "Box"
    Debug.Print a.AlternativeText, b.AlternativeText, Sheets("Other").Shapes("Box").AlternativeText
    b.Fill.ForeColor.RGB = vbGreen
    Set c = Sheets("Other").Shapes(2)
    Debug.Print c.Name, c Is b, c Is a
    b.Delete
    a.Name = "Box"
    a.Visible = False
    Debug.Print a.AlternativeText, a.Name
    On Error Resume Next
    Debug.Print b.Name
    Said
    b.Left = 3
    Said
End Sub

Sub T_moves()
    Dim s As Shape
    Set s = Sheets("Other").Shapes("Box")
    s.Left = 100: Where s
    s.Top = 77.5: Where s
    s.Width = 33.25: s.Height = 44.5: Where s
    s.IncrementLeft -30: s.IncrementTop 12.5: Where s
    s.IncrementLeft -3000: Where s
    s.IncrementRotation 400: s.IncrementRotation -50: Debug.Print s.Rotation
    s.ScaleWidth 2, msoFalse: Where s
    s.ScaleHeight 0.5, msoTrue, msoScaleFromBottomRight: Where s
    s.ScaleWidth 1.25, msoFalse, msoScaleFromMiddle: Where s
    s.Flip msoFlipHorizontal: Debug.Print s.HorizontalFlip, s.VerticalFlip
    s.Flip msoFlipVertical: Debug.Print s.HorizontalFlip, s.VerticalFlip
    s.Flip msoFlipHorizontal: Debug.Print s.HorizontalFlip, s.VerticalFlip
    Set s = Sheets("Other").Shapes("Twin")
    s.LockAspectRatio = True
    s.Height = s.Height * 2: Where s
    s.LockAspectRatio = False
    s.Height = 10: Where s
    s.Left = 100000: Where s
    s.Top = 99999: Where s
    Sheets("Other").Rows("1:3").Insert
    Where Sheets("Other").Shapes("Dot")
    Sheets("Other").Columns(2).ColumnWidth = 5
    Where Sheets("Other").Shapes("Dot")
    Sheets("Other").Rows(4).RowHeight = 100
    Where Sheets("Other").Shapes("Dot")
    Sheets("Other").Rows("1:3").Delete
    Where Sheets("Other").Shapes("Dot")
End Sub

Sub T_order()
    Dim s As Shape
    With Sheets("Other")
        .Shapes("Box").ZOrder msoBringToFront
        .Shapes("Box").ZOrder msoSendBackward
        .Shapes("Dot").ZOrder msoBringForward
        .Shapes("Way").ZOrder msoSendToBack
        .Shapes("Logo").ZOrder 4
        .Shapes("Logo").ZOrder 5
        .Buttons(1).BringToFront
        .Buttons(1).SendToBack
        For Each s In .Shapes
            Debug.Print s.Name; s.ZOrderPosition;
        Next
        Debug.Print
    End With
End Sub

Sub T_text()
    Dim s As Object, t As Object
    Set s = Sheets("Other").Shapes("Box")
    Debug.Print s.TextFrame.Characters.Text, s.TextFrame.Characters.Count, s.TextFrame2.TextRange.Length, s.TextFrame.Characters(2, 3).Text, s.TextFrame.Characters(7).Text
    Debug.Print s.TextFrame.Characters(90).Text & "|", s.TextFrame.Characters(3, -1).Text & "|", s.TextFrame.Characters(, 2).Text, s.TextFrame.Characters(-4, 2).Text
    Debug.Print TypeName(s.TextFrame), TypeName(s.TextFrame2), TypeName(s.TextFrame.Characters), TypeName(s.TextFrame2.TextRange), TypeName(s.TextFrame2.TextRange.Font), TypeName(s.TextFrame2.TextRange.ParagraphFormat)
    Debug.Print TypeName(s.Fill), TypeName(s.Line), TypeName(s.Fill.ForeColor), TypeName(s.TextFrame2.TextRange.Font.Fill), TypeName(s.TextFrame.Parent), TypeName(s.Fill.Parent)
    s.TextFrame.Characters(7, 3).Text = "World"
    Debug.Print s.TextFrame2.TextRange.Text
    s.TextFrame2.TextRange.InsertAfter "!"
    s.TextFrame2.TextRange.InsertBefore(">").Font.Bold = True
    Debug.Print s.TextFrame2.TextRange.Characters
    s.TextFrame.Characters(1, 1).Delete
    Debug.Print s.TextFrame2.TextRange.Text
    s.TextFrame.Characters(3, 0).Text = ChrW(228) & ChrW(8364)
    Debug.Print s.TextFrame2.TextRange.Text, s.TextFrame.Characters(3, 2).Text
    s.TextFrame.Characters(2, 2).Font.Bold = False
    s.TextFrame.Characters(1, 50).Font.Italic = True
    Debug.Print s.TextFrame.Characters(4, 1).Font.Bold, s.TextFrame.Characters.Font.Italic
    s.TextFrame2.TextRange.Delete
    Debug.Print s.TextFrame2.HasText, "[" & s.TextFrame2.TextRange.Text & "]"
    s.TextFrame.Characters.Caption = "Cap"
    s.TextFrame2.TextRange = "Default"
    Debug.Print s.TextFrame.Characters.Caption, s.TextFrame2.WordWrap, s.TextFrame.AutoSize
    Set t = Sheets("Other").Buttons(1)
    Debug.Print t.Caption, t.Text, t.Characters.Text, t.HorizontalAlignment, t.VerticalAlignment, t.Font.Size
    t.Characters.Text = "Press"
    t.HorizontalAlignment = xlRight
    t.VerticalAlignment = xlBottom
    t.Font.Name = "Courier New"
    Debug.Print t.HorizontalAlignment, t.VerticalAlignment, t.Font.Name, t.Characters.Font.Name
End Sub

Sub T_fonts()
    Dim f As Object, s As Object
    Set s = Sheets("Other").Shapes("Dot")
    Set f = s.TextFrame.Characters.Font
    Debug.Print f.Name, f.Size, f.Bold, f.Italic, f.Underline, f.Color
    f.Name = "Arial": f.Size = 12.5: f.Bold = True: f.Italic = 1: f.Underline = xlUnderlineStyleSingle: f.Color = RGB(1, 2, 3)
    Debug.Print f.Name, f.Size, f.Bold, f.Italic, f.Underline, f.Color
    f.Underline = xlUnderlineStyleNone: f.ColorIndex = 3
    Debug.Print f.Underline, f.Color
    f.Underline = True: f.ColorIndex = xlAutomatic
    Debug.Print f.Underline, f.Color
    f.Underline = 0
    Set f = s.TextFrame2.TextRange.Font
    f.UnderlineStyle = 2
    f.Fill.ForeColor.RGB = vbBlue
    Debug.Print f.Underline, f.Fill.ForeColor.RGB, f.Fill.ForeColor.Type, f.Fill.ForeColor.TintAndShade, f.Fill.ForeColor.Brightness, f.Fill.ForeColor
    f.Fill.ForeColor.ObjectThemeColor = msoThemeColorAccent1
    f.Fill.ForeColor.Brightness = 0.4
    Debug.Print f.Fill.ForeColor.RGB
    f.Fill.Solid
    f.Strike = 1: f.Caps = 1: f.Kerning = 12: f.Spacing = 1: f.Allcaps = True
    f.Shadow.Visible = True: f.Glow.Radius = 1: f.Line.Visible = True: f.Reflection.Type = 1
    s.TextFrame.Characters.Font.Strikethrough = True
    s.TextFrame.Characters.Font.FontStyle = "Bold"
    With s.TextFrame2.TextRange.ParagraphFormat
        .Alignment = 3: Debug.Print .Alignment, s.TextFrame.HorizontalAlignment
        .Alignment = 4: Debug.Print .Alignment, s.TextFrame.HorizontalAlignment
        .Alignment = 1: Debug.Print .Alignment, s.TextFrame.HorizontalAlignment
        .SpaceAfter = 3: .IndentLevel = 2
        .Bullet.Visible = True
    End With
    With s.TextFrame
        .HorizontalAlignment = xlCenter: Debug.Print .HorizontalAlignment
        .HorizontalAlignment = xlJustify: Debug.Print .HorizontalAlignment
        .HorizontalAlignment = xlDistributed: Debug.Print .HorizontalAlignment
        .VerticalAlignment = xlCenter: Debug.Print .VerticalAlignment, s.TextFrame2.VerticalAnchor
        .VerticalAlignment = xlTop: Debug.Print .VerticalAlignment, s.TextFrame2.VerticalAnchor
        .MarginLeft = 3: .AutoSize = True: .Orientation = 1: .AutoMargins = False
    End With
    s.TextFrame2.VerticalAnchor = 4: Debug.Print s.TextFrame.VerticalAlignment, s.TextFrame2.VerticalAnchor
    s.TextFrame2.WordWrap = False
    s.TextFrame2.Column.Number = 2
    On Error Resume Next
    f.Bold = "x": Said
    f.Size = "x": Said
    f.Color = "x": Said
    Debug.Print f.Nothing: Said
    f.Nothing = 1: Said
    Debug.Print f.Fill.Nothing: Said
    f.Fill.Nothing = 1: Said
    Debug.Print s.TextFrame2.TextRange.ParagraphFormat.Nothing: Said
    s.TextFrame2.TextRange.ParagraphFormat.Nothing = 1: Said
End Sub

Sub T_fills()
    Dim s As Object
    Set s = Sheets("Other").Shapes("Dot")
    Debug.Print s.Fill.ForeColor.RGB, s.Fill.Visible, s.Fill.Transparency, s.Fill.ForeColor, s.Fill.ForeColor.Type, s.Fill.ForeColor.Brightness
    s.Fill.ForeColor.TintAndShade = -0.5: Debug.Print s.Fill.ForeColor.RGB
    s.Fill.ForeColor.TintAndShade = 0.25: Debug.Print s.Fill.ForeColor.RGB
    s.Fill.ForeColor = 255: Debug.Print s.Fill.ForeColor.RGB
    s.Fill.ForeColor.SchemeColor = 10: Debug.Print s.Fill.ForeColor.RGB
    s.Fill.ForeColor.SchemeColor = 3: Debug.Print s.Fill.ForeColor.RGB
    s.Fill.Transparency = 0.5: Debug.Print s.Fill.Transparency
    s.Fill.Transparency = 7: Debug.Print s.Fill.Transparency
    s.Fill.Transparency = -7: Debug.Print s.Fill.Transparency
    s.Fill.Visible = False: Debug.Print s.Fill.Visible, s.Fill.ForeColor.RGB
    s.Fill.Visible = True: Debug.Print s.Fill.Visible, s.Fill.ForeColor.RGB
    s.Fill.Visible = True
    s.Fill.OneColorGradient 1, 1, 0.5
    s.Fill.TwoColorGradient 1, 1
    s.Fill.BackColor.RGB = 5
    s.Fill.Patterned 3
    s.Fill.RotateWithObject = True
    s.Interior.Color = 12345: Debug.Print s.Interior.Color
    s.Interior.ColorIndex = 6: Debug.Print s.Fill.ForeColor.RGB
    Set s = Sheets("Other").Shapes("Way").Line
    Debug.Print s.ForeColor.RGB, s.Weight, s.DashStyle, s.Visible, s.Color, s.EndArrowheadStyle
    s.Weight = 4.5: s.DashStyle = msoLineSysDash: s.ForeColor.RGB = vbRed: s.BeginArrowheadStyle = 3: s.EndArrowheadStyle = 1
    Debug.Print s.ForeColor.RGB, s.Weight, s.DashStyle, s.BeginArrowheadStyle, s.EndArrowheadStyle
    s.Visible = False: Debug.Print s.Visible, s.ForeColor.RGB
    s.Visible = True: Debug.Print s.Visible, s.ForeColor.RGB
    s.Style = 2: s.BackColor.RGB = 1: s.EndArrowheadLength = 2
    s.ColorIndex = 4: Debug.Print s.ForeColor.RGB
    Sheets("Other").Shapes("Logo").Fill.ForeColor.RGB = 5
End Sub

Sub T_styles()
    Dim i As Long
    For i = 1 To 42 Step 5
        Sheets("Other").Shapes("Dot").ShapeStyle = i
        Debug.Print i; Sheets("Other").Shapes("Dot").Fill.ForeColor.RGB; Sheets("Other").Shapes("Dot").Line.ForeColor.RGB; Sheets("Other").Shapes("Dot").TextFrame.Characters.Font.Color
    Next
    With Sheets("Other").Shapes("Dot")
        .Locked = False: .PrintObject = False: .Title = "a": .AutoSize = True: .BlackWhiteMode = 1: .Shadow = True
        .AutoShapeType = msoShapeCube
        Debug.Print .AutoShapeType
        .AutoShapeType = 95
        Debug.Print .AutoShapeType, .Name
    End With
End Sub

Sub T_links()
    Dim h As Object, s As Object
    Set s = Sheets("Other").Shapes("Way")
    Set h = s.Hyperlink
    Debug.Print TypeName(h), "[" & h.Address & "]", h.SubAddress, h.ScreenTip, h.Type, h.Shape.Name, h.Parent.Name
    h.ScreenTip = "New tip"
    h.SubAddress = "Plain!B2"
    Debug.Print "[" & h.Address & "]", h.SubAddress, h.ScreenTip
    h.Follow
    Debug.Print ActiveSheet.Name, Selection.Address
    h.Address = "https://example.org/a"
    Debug.Print h.Address, h.SubAddress
    h.SubAddress = ""
    Debug.Print h.Address, h.SubAddress
    h.Delete
    On Error Resume Next
    Debug.Print h.Address: Said
    h.Address = "x": Said
    h.Nothing = 1: Said
    Debug.Print Sheets("Other").Shapes("Box").Hyperlink.Address: Said
End Sub

Sub T_follow()
    Dim h As Object
    Set h = Sheets("Other").Shapes("Way").Hyperlink
    h.Address = "https://example.org/a"
    h.Follow
End Sub

Sub T_copies()
    Dim s As Object, r As Object
    Set s = Sheets("Other").Shapes("Dot")
    Set r = s.Duplicate
    Debug.Print TypeName(r), r.Count, r.Name: Where r
    s.Copy
    Sheets("Plain").Select
    Range("C3").Select
    ActiveSheet.Paste
    Debug.Print TypeName(Selection), Selection.Name: Where Selection
    ActiveSheet.Paste
    Where Selection
    On Error Resume Next
    Sheets("Plain").Paste Destination:=Range("E9"): Said
    On Error GoTo 0
    Debug.Print ActiveSheet.Shapes.Count
    Sheets("Other").Shapes("Twin").CopyPicture
    ActiveSheet.Paste
    Debug.Print Selection.Name, Selection.AlternativeText
    Range("A1:B2").Copy
    ActiveSheet.Paste Range("H1")
    Debug.Print ActiveSheet.Shapes.Count, Range("H1").Value, TypeName(Selection)
    Sheets("Other").Shapes("Logo").Duplicate.Left = 5
    Sheets("Other").Shapes("Small").Duplicate
    Debug.Print Sheets("Other").Shapes.Count, Sheets("Other").Shapes(Sheets("Other").Shapes.Count).Name
    Application.CutCopyMode = False
    Range("A1").Select
    On Error Resume Next
    ActiveSheet.Paste: Said
End Sub

Sub T_selection()
    Dim o As Object
    Sheets("Other").Activate
    ActiveSheet.Shapes("Box").Select
    Debug.Print TypeName(Selection), Selection.Name
    ActiveSheet.Shapes("Dot").Select False
    Debug.Print TypeName(Selection), Selection.Count
    Selection.Left = 50
    Selection.ShapeRange.Fill.ForeColor.RGB = 77
    Debug.Print Selection.ShapeRange.Count, Selection.Fill.ForeColor.RGB, Selection(2).Name
    ActiveSheet.Shapes.SelectAll
    Debug.Print Selection.Count
    ActiveSheet.Shapes.Range(Array(1, 2, "Way")).Select
    Debug.Print Selection.Count, Selection.Item(3).Name
    Selection.Align msoAlignRights, msoFalse
    For Each o In Selection: Where o: Next
    Selection.Align msoAlignMiddles, msoFalse
    For Each o In Selection: Where o: Next
    Selection.Align msoAlignTops, msoFalse
    For Each o In Selection: Where o: Next
    Selection.IncrementTop 5
    Selection.ScaleWidth 0.5, msoFalse
    For Each o In Selection: Where o: Next
    ActiveSheet.Shapes.Range(1).Select
    Debug.Print TypeName(Selection)
    ActiveCell.Select
    Debug.Print TypeName(Selection), Selection.Address
    ActiveSheet.Shapes("Box").Activate
    Debug.Print TypeName(Selection)
    Sheets("Data").Select
    Debug.Print TypeName(Selection)
    On Error Resume Next
    Sheets("Other").Shapes("Box").Select: Said
    Debug.Print Sheets("Other").Shapes.Range(Array()).Count: Said
    Debug.Print Sheets("Other").Shapes.Range(Array()).Name: Said
    Debug.Print Sheets("Other").Shapes.Range(Array("Box", "Gone")).Name: Said
    Debug.Print Sheets("Other").Shapes.Range(Array("Box", "Dot"))(3).Name: Said
    Debug.Print Sheets("Other").Shapes.Range(Array("Box", "Dot"))("Way").Name: Said
    Sheets("Other").Shapes.Range(Array("Box", "Dot")).Nothing = 1: Said
End Sub

Sub T_classes()
    Dim s As Shape, b As Button, t As TextBox, r As ShapeRange, all As Shapes, f As TextFrame, f2 As TextFrame2
    Set all = Sheets("Other").Shapes
    Set s = all(1)
    Set t = Sheets("Other").TextBoxes(1)
    Set b = Sheets("Other").Buttons(1)
    Set r = all.Range(Array(1, 2))
    Set f = s.TextFrame
    Set f2 = s.TextFrame2
    Debug.Print TypeOf s Is Shape, TypeOf s Is ChartObject, TypeOf all Is Shapes, t.Name, b.Name, r.Count
    Set s = all("Small")
    Debug.Print TypeOf s Is Shape, TypeOf s Is ChartObject
    On Error Resume Next
    Set s = all: Said
    Set r = s: Said
End Sub

Sub T_protected()
    Dim s As Object
    Set s = Sheets("Locked").Shapes("Box")
    Debug.Print s.Name, s.Left
    On Error Resume Next
    s.Left = 5: Said
    s.Name = "a": Said
    s.Delete: Said
    s.Duplicate: Said
    s.ZOrder 0: Said
    s.TextFrame.Characters.Text = "a": Said
    Sheets("Locked").Shapes.AddShape 1, 1, 1, 1, 1: Said
    Set s = Sheets("Loose").Shapes("Box")
    s.Left = 6: Said
    Debug.Print s.Left
End Sub

Sub T_mixed()
    Dim s As Shape, i As Long
    For i = 1 To 4
        Set s = ActiveSheet.Shapes.AddShape(i, i * 50, 10, 20, 20)
        s.TextFrame.Characters.Text = Cells(i + 1, 1).Value
        Cells(i, 8).Value = s.Name
        s.Name = "S" & i
        s.Left = Cells(i, 8).Left
    Next
    Range("H1:H4").Font.Bold = True
    ActiveSheet.Shapes("S2").Delete
    ActiveSheet.Shapes("S3").Fill.ForeColor.RGB = Range("A1").Interior.Color
    For Each s In ActiveSheet.Shapes
        Debug.Print s.Name, s.TextFrame2.TextRange.Text, s.TopLeftCell.Address
    Next
    Sheets("Data").Copy After:=Sheets(1)
    Debug.Print ActiveSheet.Name, ActiveSheet.Shapes.Count
    ActiveSheet.Shapes(1).Delete
    Sheets("Data").Shapes(1).Delete
    Debug.Print ActiveSheet.Shapes.Count, Sheets("Data").Shapes.Count
End Sub

Sub T_gone()
    Dim s As Shape, n As Shape
    Set s = ActiveSheet.Shapes.AddShape(1, 1, 1, 9, 9)
    Set n = ActiveSheet.Shapes.AddShape(1, 1, 1, 9, 9)
    s.Delete
    n.Fill.ForeColor.RGB = 5
    Debug.Print n.Name, ActiveSheet.Shapes.Count
    On Error Resume Next
    Debug.Print s.Name: Said
    s.Select: Said
    s.Copy: Said
    Debug.Print s.Fill.ForeColor.RGB: Said
    Application.DisplayAlerts = False
    Set s = Sheets("Other").Shapes(1)
    Sheets("Other").Delete
    Debug.Print s.Name: Said
    Debug.Print s.Left: Said
End Sub

Sub T_links_added()
    Dim s As Shape, h As Hyperlink
    On Error Resume Next
    Set s = ActiveSheet.Shapes.AddShape(1, 1, 1, 9, 9)
    Set h = ActiveSheet.Hyperlinks.Add(s, "https://example.org", "top", "Go")
    Debug.Print TypeName(h); h.Address; h.SubAddress; h.ScreenTip; h.Shape.Name; h.Type: Said
    ActiveSheet.Hyperlinks.Add Sheets("Other").Shapes("Box"), "", "Other!B2"
    Set h = Sheets("Other").Shapes("Box").Hyperlink
    Debug.Print h.SubAddress: h.Follow: Said
    Debug.Print ActiveSheet.Name; Selection.Address
    ActiveSheet.Hyperlinks.Add Sheets("Other").ChartObjects(1), "", "Data!A1": Said
    ActiveSheet.Hyperlinks.Add ActiveSheet, "": Said
    ActiveSheet.Hyperlinks.Add 5, "": Said
End Sub
