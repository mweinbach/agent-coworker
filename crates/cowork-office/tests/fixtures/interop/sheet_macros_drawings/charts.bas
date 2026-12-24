Private Sub Said()
    If Err.Number = 0 Then
        Debug.Print "fine"
    Else
        Debug.Print Err.Number & " " & Err.Description
        Err.Clear
    End If
End Sub

' A chart with three series, of which one is a line on the second axis.
Private Function Dressed() As Chart
    Dim c As Chart
    Range("A1:D5").Select
    Set c = ActiveSheet.Shapes.AddChart2(201, xlColumnClustered, 300, 20, 320, 200).Chart
    c.HasTitle = True
    c.ChartTitle.Text = "Rain"
    c.SeriesCollection(3).ChartType = xlLineMarkers
    c.SeriesCollection(3).AxisGroup = 2
    c.SeriesCollection(1).HasDataLabels = True
    c.SeriesCollection(1).Trendlines.Add
    c.Axes(xlValue).HasTitle = True
    c.Axes(xlValue).HasMinorGridlines = True
    c.Axes(xlValue).HasMajorGridlines = True
    Set Dressed = c
End Function

Sub T_recorded()
    Sheets("Plain").Select
    Range("A1:C4").Select
    ActiveSheet.Shapes.AddChart2(201, xlColumnClustered).Select
    ActiveChart.SetSourceData Source:=Range("Plain!$A$1:$C$4")
    ActiveChart.SetElement (msoElementChartTitleAboveChart)
    ActiveChart.ChartTitle.Text = "Sales"
    ActiveChart.ChartTitle.Format.TextFrame2.TextRange.Characters.Text = "Sales by city"
    With ActiveChart.ChartTitle.Format.TextFrame2.TextRange.Characters(1, 5).Font
        .BaselineOffset = 0
        .Bold = msoTrue
        .Fill.Visible = msoTrue
        .Fill.ForeColor.RGB = RGB(255, 0, 0)
        .Fill.Transparency = 0
        .Fill.Solid
        .Size = 18
    End With
    ActiveChart.SetElement (msoElementPrimaryValueAxisTitleRotated)
    ActiveChart.Axes(xlValue, xlPrimary).AxisTitle.Text = "Pieces"
    ActiveChart.SetElement (msoElementPrimaryCategoryAxisTitleAdjacentToAxis)
    ActiveChart.SetElement (msoElementLegendRight)
    ActiveChart.SetElement (msoElementDataLabelOutSideEnd)
    ActiveChart.Axes(xlValue).Select
    ActiveChart.Axes(xlValue).MinimumScale = 0
    ActiveChart.Axes(xlValue).MaximumScale = 12
    ActiveChart.Axes(xlValue).MajorUnit = 4
    ActiveChart.Axes(xlValue).MajorGridlines.Select
    With Selection.Format.Line
        .Visible = msoTrue
        .ForeColor.RGB = RGB(0, 176, 80)
        .Weight = 1.5
        .DashStyle = msoLineDash
    End With
    ActiveChart.Axes(xlValue).TickLabels.NumberFormat = "0.0"
    ActiveChart.FullSeriesCollection(2).Select
    With Selection.Format.Fill
        .Visible = msoTrue
        .ForeColor.ObjectThemeColor = msoThemeColorAccent6
        .ForeColor.TintAndShade = 0
        .ForeColor.Brightness = 0
        .Transparency = 0
        .Solid
    End With
    ActiveChart.ChartGroups(1).GapWidth = 80
    ActiveChart.ChartGroups(1).Overlap = -10
    Debug.Print TypeName(Selection), Selection.Name, Selection.Formula
    With ActiveChart
        Debug.Print .HasTitle, .ChartTitle.Text, .ChartTitle.Font.Size, .ChartTitle.Font.Bold, .ChartTitle.Font.Color
        Debug.Print .Legend.Position = xlLegendPositionRight, .Axes(xlValue).MaximumScale, .Axes(xlValue).MajorUnitIsAuto
        Debug.Print .Axes(xlValue).MajorGridlines.Format.Line.ForeColor.RGB = RGB(0, 176, 80), .Axes(xlValue).MajorGridlines.Format.Line.Weight
        Debug.Print .SeriesCollection(2).DataLabels.Position = xlLabelPositionOutsideEnd, .ChartGroups(1).GapWidth, .ChartGroups(1).Overlap
    End With
End Sub

Sub T_one_by_one()
    Dim c As Chart, s As Series, i As Long
    Sheets("Plain").Select
    Range("H20").Select
    Set c = ActiveSheet.ChartObjects.Add(Left:=100, Top:=75.5, Width:=375, Height:=225).Chart
    c.ChartType = xlLineMarkers
    Debug.Print c.SeriesCollection.Count, c.HasLegend, c.ChartGroups.Count, c.ChartGroups(1).GapWidth
    For i = 2 To 3
        Set s = c.SeriesCollection.NewSeries
        s.Name = "=Plain!" & Cells(1, i).Address
        s.Values = Range(Cells(2, i), Cells(4, i))
        s.XValues = Range("A2:A4")
    Next i
    With c.SeriesCollection.NewSeries
        .Name = "Goal"
        .Values = Array(6, 6, 6)
        .ChartType = xlLine
        .Format.Line.ForeColor.RGB = vbRed
        .Format.Line.Weight = 3
        .Smooth = True
    End With
    With c.SeriesCollection(1)
        .MarkerStyle = xlMarkerStyleDiamond
        .MarkerSize = 9
        .Points(2).Format.Fill.ForeColor.RGB = vbBlue
        .Points(3).HasDataLabel = True
        .Trendlines.Add Type:=xlPolynomial, Order:=3, DisplayRSquared:=True, Name:="Trend"
    End With
    Debug.Print c.HasLegend, c.SeriesCollection.Count, c.SeriesCollection("SOUTH").PlotOrder
    Debug.Print c.SeriesCollection(3).Formula
    Debug.Print Join(c.SeriesCollection(1).XValues, ","), c.SeriesCollection(2).Values(1), c.SeriesCollection(3).Values(2), Join(c.SeriesCollection(3).XValues, ",")
    Debug.Print c.SeriesCollection(1).MarkerStyle = xlMarkerStyleDiamond, c.SeriesCollection(1).MarkerSize, c.SeriesCollection(1).Trendlines(1).Order, c.SeriesCollection(1).Trendlines(1).Name
    c.SeriesCollection(3).Formula = "=SERIES(""Aim"",Plain!$A$2:$A$4,{5,5,8},3)"
    c.SeriesCollection("South").Delete
    For Each s In c.SeriesCollection
        Debug.Print s.Name;
    Next s
    Debug.Print
    Debug.Print c.Parent.Left, c.Parent.Top, c.Parent.Width, c.Parent.Name, c.Parent.TopLeftCell.Address
End Sub

Sub T_of_the_file()
    Dim o As ChartObject
    Sheets("Other").Activate
    Set o = ActiveSheet.ChartObjects("small")
    Debug.Print o.Index, o.Name, o.Chart.Name, o.Chart.ChartType, o.Chart.SeriesCollection(1).Formula, TypeName(o), TypeName(o.Chart), TypeName(o.Parent)
    o.Activate
    ActiveChart.SeriesCollection.Add Source:=Sheets("Data").Range("D1:D5")
    ActiveChart.FullSeriesCollection(2).ChartType = xlLine
    ActiveChart.FullSeriesCollection(2).AxisGroup = 2
    ActiveChart.HasAxis(xlCategory, xlPrimary) = True
    With ActiveChart.Axes(xlValue, xlSecondary)
        .HasTitle = True
        .AxisTitle.Characters.Text = "Actual"
        .MinimumScale = 1
        .MaximumScaleIsAuto = True
        .ScaleType = xlScaleLogarithmic
        .TickLabels.Font.Bold = True
    End With
    ActiveChart.Axes(xlValue).HasMajorGridlines = False
    ActiveChart.Axes(xlCategory).ReversePlotOrder = True
    ActiveChart.Axes(xlCategory).TickLabelPosition = xlNone
    ActiveChart.HasLegend = False
    ActiveChart.PlotArea.Interior.ColorIndex = xlNone
    ActiveChart.ChartArea.Format.Fill.ForeColor.RGB = RGB(250, 250, 200)
    ActiveChart.ChartArea.Border.LineStyle = xlNone
    ActiveChart.DisplayBlanksAs = xlInterpolated
    ActiveChart.PlotVisibleOnly = False
    ActiveSheet.Shapes("Small").IncrementLeft 30
    ActiveSheet.Shapes("Small").ScaleWidth 1.5, msoFalse, msoScaleFromTopLeft
    ActiveChart.Parent.Name = "Both"
    Debug.Print ActiveChart.Name, ActiveSheet.ChartObjects("Both").Left, ActiveSheet.ChartObjects(1).Width
    Debug.Print ActiveChart.SeriesCollection(2).AxisGroup, ActiveChart.SeriesCollection(2).ChartType = xlLine, ActiveChart.ChartGroups.Count
    Debug.Print ActiveChart.DisplayBlanksAs = xlInterpolated, ActiveChart.PlotVisibleOnly, ActiveChart.Axes(xlValue, 2).ScaleType = xlLogarithmic
    Debug.Print ActiveChart.ChartArea.Interior.Color = RGB(250, 250, 200), ActiveChart.PlotArea.Format.Fill.Visible, ActiveChart.ChartArea.Border.LineStyle
End Sub

Sub T_types()
    Dim kind, c As Chart, n As Long
    Sheets("Plain").Select
    Range("A1:C4").Select
    Set c = ActiveSheet.Shapes.AddChart.Chart
    For Each kind In Array(xlBarClustered, xlBarStacked100, xlColumnStacked, xlLine, xlLineMarkers, xlLineStacked100, xlAreaStacked, xlArea, xlXYScatter, xlXYScatterSmooth, xlXYScatterSmoothNoMarkers, xlXYScatterLines, xlXYScatterLinesNoMarkers, xlDoughnut, xlPie, xlColumnClustered, 54, 60, 70, -4101, 5, 15, 69, -4169, -4151, 81, 82, 87, 88, 83, 0, 1000)
        On Error Resume Next
        c.ChartType = kind
        Debug.Print kind & "=" & c.ChartType & " " & c.SeriesCollection.Count & " " & c.HasLegend;
        If Err.Number <> 0 Then Debug.Print " " & Err.Number & " " & Err.Description;
        Err.Clear
        Debug.Print
    Next kind
End Sub

Sub T_new_types()
    Dim kind, c As Object
    Sheets("Plain").Select
    For Each kind In Array(xlBarStacked100, xlLine, xlLineMarkersStacked, xlAreaStacked100, xlXYScatter, xlXYScatterSmoothNoMarkers, xlDoughnut, -1)
        Range("A1:C4").Select
        Set c = ActiveSheet.Shapes.AddChart2(Style:=-1, XlChartType:=kind, NewLayout:=False)
        Debug.Print TypeName(c), c.Name, c.Chart.ChartType, c.Chart.SeriesCollection.Count, c.HasChart, c.Type
    Next kind
    Debug.Print ActiveSheet.ChartObjects.Count, ActiveSheet.Shapes.Count
    ActiveSheet.ChartObjects.Delete
    Debug.Print ActiveSheet.ChartObjects.Count, ActiveChart Is Nothing
End Sub

Sub T_old_macros()
    Sheets("Plain").Select
    Range("A1:C4").Select
    Charts.Add
    Debug.Print ActiveSheet.Name, ActiveChart.Name, ActiveChart.SeriesCollection.Count, Charts.Count
    ActiveChart.ChartType = xlColumnStacked
    ActiveChart.SetSourceData Source:=Sheets("Plain").Range("A1:C4"), PlotBy:=xlRows
    ActiveChart.Location Where:=xlLocationAsObject, Name:="Plain"
    With ActiveChart
        .HasTitle = True
        .ChartTitle.Characters.Text = "Old"
        .Axes(xlCategory, xlPrimary).HasTitle = False
        .Axes(xlValue, xlPrimary).HasTitle = True
        .Axes(xlValue, xlPrimary).AxisTitle.Characters.Text = "Value"
    End With
    Debug.Print ActiveSheet.Name, Sheets.Count, ActiveChart.SeriesCollection.Count, ActiveChart.PlotBy = xlRows
    ActiveChart.PlotBy = xlColumns
    Debug.Print ActiveChart.SeriesCollection.Count, ActiveChart.ChartType = xlColumnStacked
    ActiveSheet.ChartObjects(1).Copy
    Range("A20").Select
    ActiveSheet.Paste
    Debug.Print ActiveSheet.ChartObjects.Count, ActiveSheet.ChartObjects(2).TopLeftCell.Address, ActiveChart Is Nothing
    ActiveSheet.ChartObjects(1).Delete
    Debug.Print ActiveSheet.ChartObjects.Count, ActiveSheet.ChartObjects(1).Chart.ChartTitle.Text
End Sub

Sub T_places()
    Dim c As Chart
    Sheets("Plain").Select
    Range("A1:C4").Select
    Set c = Charts.Add(Before:=Sheets("Other"))
    Debug.Print ActiveSheet.Name, ActiveSheet.Index
    Set c = c.Location(xlLocationAsNewSheet, "Big")
    Debug.Print ActiveSheet.Name, Sheets.Count, c.Name, c.Parent.Name
    Set c = c.Location(xlLocationAsObject, "Big")
    Debug.Print ActiveSheet.Name, Sheets.Count
    On Error Resume Next
    c.Location xlLocationAsObject, "Nowhere": Said
    c.Location xlLocationAsObject: Said
End Sub

Sub T_wizard()
    Dim c As Chart
    Sheets("Plain").Select
    Range("J1").Select
    Set c = ActiveSheet.ChartObjects.Add(10, 100, 300, 200).Chart
    c.ChartWizard Source:=Range("A1:D5"), Gallery:=xlLine, Format:=4, PlotBy:=xlColumns, CategoryLabels:=1, SeriesLabels:=1, HasLegend:=True, Title:="Wizard", CategoryTitle:="Month", ValueTitle:="mm"
    Debug.Print c.ChartType, c.SeriesCollection.Count, c.HasLegend, c.ChartTitle.Text, c.Axes(1).AxisTitle.Text, c.Axes(2).AxisTitle.Text
    c.ChartWizard Gallery:=3, HasLegend:=False, Title:="Again"
    Debug.Print c.ChartType, c.HasLegend, c.ChartTitle.Text
    c.ChartWizard Gallery:=2
    Debug.Print c.ChartType
    On Error Resume Next
    c.ChartWizard Source:="A1": Said
    c.ChartWizard Gallery:=12345: Said
End Sub

Sub T_elements()
    Dim c As Chart, n As Long, i As Long, list
    Sheets("Plain").Select
    Set c = Dressed()
    On Error Resume Next
    list = Array(0, 1, 2, 100, 101, 102, 103, 104, 105, 106, 200, 201, 202, 203, 204, 205, 206, 207, 208, 209, 210, 211, 500, 501, 600, 601, 602, 603, 604, 700, 800, 900, 1000, 1001, 1002, 1100, 1200, 5000)
    For i = 0 To UBound(list)
        c.SetElement list(i)
        If Err.Number <> 0 Then Debug.Print list(i) & " " & Err.Number & " " & Err.Description: Err.Clear
    Next
    For i = 300 To 367
        c.SetElement i
        If Err.Number <> 0 Then Debug.Print i & " " & Err.Number & " " & Err.Description: Err.Clear
    Next
    Debug.Print c.HasTitle, c.HasLegend, c.SeriesCollection(1).Trendlines.Count, c.SeriesCollection(2).HasDataLabels
End Sub

Sub T_scales()
    Dim a As Axis, n
    Sheets("Plain").Select
    Range("A1:C4").Select
    ActiveSheet.Shapes.AddChart2 201, xlColumnClustered
    Set a = ActiveChart.Axes(xlValue)
    Debug.Print a.MinimumScale, a.MaximumScale, a.MajorUnit, a.MinorUnit, a.MaximumScaleIsAuto
    a.MaximumScale = a.MaximumScale * 2
    Debug.Print a.MaximumScaleIsAuto, a.MaximumScale, a.MajorUnit
    a.MajorUnitIsAuto = False
    a.MinimumScaleIsAuto = False
    a.MinorUnitIsAuto = False
    Debug.Print a.MajorUnitIsAuto, a.MinimumScaleIsAuto, a.MinorUnitIsAuto, a.MinorUnit
    On Error Resume Next
    n = ActiveChart.Axes(xlCategory).MaximumScale: Said
    ActiveChart.Axes(xlCategory).MajorUnitIsAuto = False: Said
    ActiveChart.ChartType = xlXYScatter
    Debug.Print ActiveChart.Axes(xlCategory).MaximumScale, ActiveChart.Axes(xlValue).MaximumScale
    ActiveChart.ChartType = xlPie
    n = ActiveChart.Axes(xlValue).MaximumScale: Said
    n = a.MaximumScale: Said
End Sub

Sub T_literals()
    Dim c As Chart
    Sheets("Plain").Select
    Range("H9").Select
    Set c = ActiveSheet.Shapes.AddChart2(240, xlXYScatterLines).Chart
    With c.SeriesCollection.NewSeries
        .Name = "Curve"
        .XValues = Array(1, 2, 4)
        .Values = Array(1, 10, 1000)
    End With
    c.Axes(xlValue).ScaleType = xlLogarithmic
    c.Axes(xlValue).TickLabels.Font.Size = 8
    c.Axes(xlCategory).TickLabels.Orientation = 45
    Debug.Print c.ChartType = xlXYScatterLines, c.Axes(xlValue).MaximumScale, c.Axes(xlCategory).TickLabels.Orientation
    c.ChartType = xlLine
    Debug.Print c.SeriesCollection(1).Formula, c.SeriesCollection(1).Name
    c.ChartArea.Select
    Debug.Print TypeName(Selection), ActiveChart Is Nothing, Selection.Parent.Name
    Range("A1").Select
    Debug.Print TypeName(Selection), ActiveChart Is Nothing
End Sub

Sub T_cannot()
    Dim c As Chart, n
    Sheets("Plain").Select
    Range("A1:B4").Select
    Set c = ActiveSheet.Shapes.AddChart2(-1, xlPie).Chart
    c.SetElement msoElementDataLabelBestFit
    c.SeriesCollection(1).DataLabels.ShowPercentage = True
    c.SeriesCollection(1).DataLabels.ShowValue = False
    c.SeriesCollection(1).Points(1).Interior.Color = vbGreen
    c.ChartStyle = 26
    Debug.Print c.ChartStyle
    On Error Resume Next
    n = c.Axes(xlValue).MinimumScale: Said
    c.SeriesCollection(5).Name = "x": Said
    c.SeriesCollection(0).Name = "x": Said
    c.SeriesCollection("Nobody").Name = "x": Said
    c.SeriesCollection(1).HasErrorBars = True: Said
    c.SeriesCollection(1).ErrorBar 1, 1, 1: Said
    c.SeriesCollection(1).Copy: Said
    c.SeriesCollection(1).PlotOrder = 2: Said
    c.SeriesCollection(1).PlotOrder = 1: Said
    c.SeriesCollection.Extend Range("A1"): Said
    c.SeriesCollection(1).Points(9).Interior.Color = 0: Said
    c.SeriesCollection(1).Points(1).Delete: Said
    c.SeriesCollection(1).Points(1).Name = "x": Said
    c.SeriesCollection(1).Trendlines(1).Delete: Said
    c.SeriesCollection(1).MarkerStyle = 4: Said
    c.SeriesCollection(1).Formula = "=SUM(A1)": Said
    c.SeriesCollection(1).Formula = "=SERIES(1,2)": Said
    c.SeriesCollection(1).Values = Range("A1:A2,C1:C2"): Said
    c.SeriesCollection(1).Values = "nothing": Said
    c.SeriesCollection(1).ChartType = 1234: Said
    c.SeriesCollection(1).DataLabels.Text = "x": Said
    c.SeriesCollection(1).DataLabels.Position = 77: Said
    n = c.SeriesCollection(1).DataLabels.Text: Said
    c.Axes(3).HasTitle = True: Said
    c.Axes(xlValue).HasTitle = True: Said
    c.HasAxis(xlValue, 2) = True: Said
    c.HasAxis(xlValue, 2) = False: Said
    c.ChartGroups(2).GapWidth = 1: Said
    n = c.Legend.Position: Said
    c.HasLegend = False
    n = c.Legend.Position: Said
    n = c.ChartTitle.Text: Said
    c.SetSourceData "x": Said
    c.SetSourceData Range("Z1:Z9"): Said
    c.Copy: Said
    c.Paste: Said
    c.Floor.Interior.Color = 1: Said
    c.ApplyLayout 3: Said
    c.Nonsense = 1: Said
    c.Nonsense: Said
    c.Parent.Nonsense: Said
    c.Parent.Nonsense = 1: Said
    n = ActiveSheet.ChartObjects("Nobody").Name: Said
    n = ActiveSheet.ChartObjects(7).Name: Said
    n = ActiveSheet.ChartObjects.Nonsense: Said
    c.Parent.Delete
    c.HasTitle = True: Said
    c.SeriesCollection(1).Name = "x": Said
    n = c.Parent.Name: Said
End Sub

Sub T_export()
    ActiveSheet.ChartObjects.Add(1, 1, 90, 90).Chart.Export "a.png"
End Sub

Sub T_print()
    ActiveSheet.ChartObjects.Add(1, 1, 90, 90).Chart.PrintOut
End Sub

Sub T_picture()
    ActiveSheet.ChartObjects.Add(1, 1, 90, 90).Chart.CopyPicture
End Sub

Sub T_fill_picture()
    ActiveSheet.ChartObjects.Add(1, 1, 90, 90).Chart.ChartArea.Format.Fill.UserPicture "a.png"
End Sub

Sub T_protected()
    Dim c As Chart, n
    Sheets("Locked").Activate
    Set c = ActiveSheet.ChartObjects(1).Chart
    Debug.Print c.SeriesCollection(1).Name, c.ChartType
    On Error Resume Next
    c.ChartArea.Format.Fill.ForeColor.RGB = 0: Said
    c.ChartType = xlLine: Said
    c.SeriesCollection(1).Delete: Said
    c.Parent.Delete: Said
    c.Parent.Left = 3: Said
    c.Location 2, "Plain": Said
    ActiveSheet.ChartObjects.Add 1, 1, 90, 90: Said
    Debug.Print ActiveSheet.ChartObjects.Count, Sheets("Plain").ChartObjects.Count
End Sub

Sub T_selection()
    Dim c As Chart, n
    Sheets("Plain").Select
    Set c = Dressed()
    For Each n In Array(c.ChartTitle, c.Legend, c.PlotArea, c.ChartArea, c.Axes(1), c.Axes(2).AxisTitle, c.SeriesCollection(2), c.SeriesCollection(1).Points(2), c.SeriesCollection(1).DataLabels, c.SeriesCollection(1).Trendlines(1))
        n.Select
        Debug.Print TypeName(n), TypeName(Selection), Selection Is n, ActiveChart.Name, TypeName(n.Parent)
    Next
    c.Deselect
    c.Parent.Select
    Debug.Print TypeName(Selection), ActiveChart Is Nothing
    c.Parent.Activate
    Debug.Print TypeName(Selection)
    c.Activate
    Debug.Print TypeName(Selection), ActiveWindow.ActiveChart.Name
    Sheets("Data").Select
    Debug.Print TypeName(Selection), ActiveChart Is Nothing
End Sub

Sub T_same()
    Dim c As Chart, s As Series
    Sheets("Plain").Select
    Set c = Dressed()
    Set s = c.SeriesCollection(1)
    Debug.Print s Is c.SeriesCollection("North"), s Is c.SeriesCollection(2), s.Points(1).Parent Is s, s.Points(1).DataLabel.Parent Is s.Points(1)
    Debug.Print c.Axes(1).Parent Is c, c.Axes(2).TickLabels.Parent Is c.Axes(2), c.ChartGroups(1).SeriesCollection Is c.SeriesCollection, c.ChartArea.Format.Fill.Parent Is c.ChartArea
    Debug.Print c.SeriesCollection(1).Trendlines(1).Parent Is s, TypeOf s Is Series, TypeOf c Is Chart, TypeOf c.Parent Is ChartObject, TypeOf c.Axes(1) Is Axis
End Sub

Sub T_loops()
    Dim c As Chart, x
    Sheets("Plain").Select
    Set c = Dressed()
    For Each x In c.Axes
        Debug.Print TypeName(x) & x.Type & x.AxisGroup;
    Next
    For Each x In c.SeriesCollection(2).Points
        x.Interior.ColorIndex = 3
        Debug.Print x.Name;
    Next
    For Each x In c.ChartGroups
        Debug.Print TypeName(x) & x.AxisGroup & x.SeriesCollection.Count;
    Next
    For Each x In c.SeriesCollection(1).Trendlines
        Debug.Print x.Name & x.Index;
    Next
    For Each x In ActiveSheet.ChartObjects
        Debug.Print x.Name & x.Index & x.ZOrder & x.Placement;
    Next
    Debug.Print
End Sub

Sub T_boxes()
    Dim o As ChartObject, n
    Sheets("Plain").Select
    Range("A1:D5").Select
    Set o = ActiveSheet.ChartObjects.Add(10.5, 20.25, 300, 200)
    For Each n In Array("name", "index", "left", "top", "width", "height", "visible", "placement", "locked", "printobject", "roundedcorners", "shadow", "enabled", "protectchartobject", "zorder", "border", "interior", "shaperange", "chart", "parent", "topleftcell", "bottomrightcell", "nonsense", "id", "type")
        On Error Resume Next
        Debug.Print n & "=";
        Debug.Print CallByName(o, n, VbGet) & "|";
        If Err.Number <> 0 Then Debug.Print Err.Number & " " & Err.Description & "|";
        Err.Clear
    Next
    Debug.Print
    For Each n In Array("left", "top", "width", "height", "visible", "placement", "locked", "printobject", "roundedcorners", "shadow", "enabled", "protectchartobject", "name", "nonsense", "index")
        CallByName o, n, VbLet, 70
        If Err.Number <> 0 Then Debug.Print n & " " & Err.Number & " " & Err.Description
        Err.Clear
    Next
    Debug.Print o.Left, o.Top, o.Width, o.Height, o.Name
    o.ShapeRange.Height = 90: Said
    o.BringToFront: Said
    o.SendToBack: Said
    o.Duplicate.Name = "Two": Said
    ActiveSheet.ChartObjects("Two").Cut: Said
    Range("A30").Select
    ActiveSheet.Paste: Said
    o.Border.Color = vbRed: Said
    o.Interior.ColorIndex = 6: Said
    o.CopyPicture: Said
End Sub

Sub T_formulas()
    Dim c As Chart, s As Series
    Sheets("Plain").Select
    Range("Z1").Select
    Set c = ActiveSheet.ChartObjects.Add(10, 10, 200, 100).Chart
    Set s = c.SeriesCollection.NewSeries
    Debug.Print s.Name, s.Formula, TypeName(s.Values), c.SeriesCollection.Count
    s.Formula = "=SERIES(Plain!B1,Plain!A2:A5,Plain!B2:B5,1)": Debug.Print s.Formula, s.Name
    s.FormulaLocal = "= series( ""It's, """"so"""""" , {""a,b"",""c""} , {1, 2.5} , 1 )": Debug.Print s.Formula
    s.Formula = "=SERIES(,,{1,2},1)": Debug.Print s.Formula, s.Name, Join(s.XValues, "-")
    s.Name = Range("C1"): Debug.Print s.Formula
    s.Name = "=Plain!$D$1": Debug.Print s.Formula, s.Name
    s.Values = "={3,4,5}": Debug.Print s.Formula
    s.Values = "=Plain!$C$2:$C$5": Debug.Print s.Formula
    s.XValues = "Plain!A2:A5": Debug.Print s.Formula
    s.XValues = Array("x", 2.5, Empty, Null, "b"): Debug.Print s.Formula
    s.Values = 7: Debug.Print s.Formula
    s.Values = Range("B2:B5").Value: Debug.Print s.Formula
    s.XValues = Empty: Debug.Print s.Formula
    On Error Resume Next
    Dim many(1 To 1001) As Double
    s.Values = many: Said
    s.Formula = "=SERIES(Nowhere!A1,,{1},1)": Said
    s.Formula = "=SERIES(,,{1,x},1)": Said
    s.Formula = "": Said
    Debug.Print s.Formula
End Sub

Sub T_labels()
    Dim c As Chart, d As Object, s As Series
    Sheets("Plain").Select
    Set c = Dressed()
    Set s = c.SeriesCollection(2)
    Debug.Print s.HasDataLabels, s.Points(1).HasDataLabel
    s.ApplyDataLabels Type:=xlDataLabelsShowLabel, LegendKey:=True, ShowSeriesName:=True, Separator:="; "
    Set d = s.DataLabels
    Debug.Print TypeName(d), d.Count, d.ShowValue, d.ShowCategoryName, d.ShowSeriesName, d.ShowLegendKey, d.ShowPercentage, d.ShowBubbleSize, d.Separator
    s.ApplyDataLabels 2: Debug.Print d.ShowValue, d.ShowCategoryName, d.Separator
    s.ApplyDataLabels 3: Debug.Print d.ShowPercentage
    s.ApplyDataLabels 5: Debug.Print d.ShowPercentage, d.ShowCategoryName
    s.ApplyDataLabels ShowValue:=True, ShowPercentage:=False: Debug.Print d.ShowPercentage, d.ShowCategoryName, d.ShowValue
    d.Position = xlLabelPositionInsideEnd: Debug.Print d.Position
    d.NumberFormat = "0.00": Debug.Print d.NumberFormat
    d.NumberFormatLinked = True: Debug.Print d.NumberFormat
    d.Separator = 1: Debug.Print d.Separator & "|"
    d.Orientation = 45
    d.Orientation = -4171
    d.Font.Color = vbBlue: Debug.Print d.Font.Color
    d.AutoText = True
    s.Points(2).DataLabel.Position = xlLabelPositionCenter
    Debug.Print s.DataLabels(2).Text, s.Points(2).DataLabel.Position, s.DataLabels(3).Text, s.Points(2).HasDataLabel
    s.Points(3).HasDataLabel = False: Debug.Print s.Points(3).HasDataLabel, s.Points(2).HasDataLabel
    s.ApplyDataLabels -4142: Debug.Print s.HasDataLabels
    c.ApplyDataLabels 2, True: Debug.Print s.HasDataLabels, c.SeriesCollection(3).DataLabels.ShowLegendKey
    d.Delete: Debug.Print s.HasDataLabels
    On Error Resume Next
    Debug.Print d.Count: Said
End Sub

Sub T_trends()
    Dim s As Series, t As Object, k
    Sheets("Plain").Select
    Set s = Dressed().SeriesCollection(2)
    For Each k In Array(-4132, 5, -4133, 3, 4, 6, 9)
        Set t = s.Trendlines.Add(k)
        Debug.Print t.Type, t.Order, t.Period, t.Forward, t.Backward, t.Intercept, t.InterceptIsAuto, t.DisplayEquation, t.DisplayRSquared, t.Name, t.NameIsAuto, t.Index
    Next
    Set t = s.Trendlines.Add(xlPolynomial, 4, , 1, 2, 3, True, True, "All")
    Debug.Print t.Type, t.Order, t.Forward2, t.Backward2, t.Intercept, t.InterceptIsAuto, t.DisplayEquation, t.DisplayRSquared, t.Name, s.Trendlines.Count
    t.Type = xlMovingAvg: t.Period = 3: Debug.Print t.Type, t.Period
    t.Type = xlPolynomial: t.Order = 2: t.Forward = 2: t.Backward = 0.5: t.Intercept = 1
    t.InterceptIsAuto = True: t.NameIsAuto = True: t.DisplayEquation = False: t.DisplayRSquared = False
    Debug.Print t.Order, t.Forward, t.Backward, t.InterceptIsAuto, t.NameIsAuto, t.DisplayEquation
    t.Border.Color = vbRed: t.Format.Line.Weight = 2: t.Name = "T"
    Debug.Print t.Border.Color, t.Format.Line.Weight, t.Name
    On Error Resume Next
    t.Nonsense = 1: Said
    s.Trendlines(1).Delete: Debug.Print s.Trendlines.Count
    s.Trendlines.Add 77: Said
    s.Trendlines(20).Delete: Said
    t.Order = 99: Said
    t.DataLabel.Text = "x": Said
    s.Trendlines.Nonsense: Said
    s.Delete
    Debug.Print t.Order: Said
End Sub
