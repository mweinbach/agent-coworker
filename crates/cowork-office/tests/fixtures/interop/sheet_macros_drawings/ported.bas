' The macros of `src/sheets/vba/tests`, and others about whole sheets with shapes and charts.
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

Sub T_things_recorded()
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

Sub T_things_of_the_file()
    Dim n
    Worksheets.Add
    With ActiveSheet.Shapes.AddTextbox(1, 384, 15, 100, 50)
    .Name = "Box": .TextFrame.Characters.Text = "Hello"
    End With
    ActiveSheet.Shapes.AddShape(msoShapeOval, 384, 105, 40, 40).Name = "Dot"
    ActiveSheet.Shapes.AddShape(msoShape5pointStar, 384, 165, 72, 72).Name = "Old"

    Dim s As Shape
    For Each s In ActiveSheet.Shapes
    If s.Type = msoTextBox Then s.TextFrame.Characters.Text = "Now " & s.TextFrame.Characters.Text
    Next
    With ActiveSheet.Shapes.Range(Array("Box", "Dot"))
    .Fill.ForeColor.RGB = RGB(0, 128, 0)
    .Top = 30
    End With
    ActiveSheet.Shapes("Dot").ZOrder msoSendToBack
    ActiveSheet.Shapes("Dot").Rotation = 45
    ActiveSheet.Shapes("Old").Delete
    With ActiveSheet.Shapes("Dot").Duplicate
    .Name = "Second"
    .Visible = msoFalse
    End With
    ActiveSheet.Shapes("Box").LockAspectRatio = msoTrue
    ActiveSheet.Shapes("Box").Width = 200
    Debug.Print ActiveSheet.Shapes("Box").Height, ActiveSheet.Shapes.Count
    Debug.Print ActiveSheet.TextBoxes.Count, ActiveSheet.TextBoxes("Box").Text
End Sub

Sub T_things_old_way()
    ActiveSheet.Buttons.Add(300, 20, 90, 25).Select
    Selection.OnAction = "'Test.xlsm'!Main"
    Selection.Characters.Text = "Run it"
    With ActiveSheet.Shapes.AddTextbox(msoTextOrientationHorizontal, 300, 80, 90, 25)
    .TextFrame.Characters.Text = "Note"
    .Line.Visible = msoFalse
    End With
    ActiveSheet.Shapes.AddFormControl xlButtonControl, 300, 120, 90, 25
    Debug.Print ActiveSheet.Buttons.Count
End Sub

Sub T_things_pictures()
    On Error Resume Next
    ActiveSheet.Shapes.AddPicture "C:\a.png", True, True, 1, 1, 9, 9: Said
    ActiveSheet.Shapes.AddPicture2 "a.png", 0, 0, 1, 1, 9, 9, 0: Said
    ActiveSheet.Shapes.AddShape(1, 1, 1, 9, 9).Select: Selection.ShapeRange.Group: Said
    Sheets.Add Type:=xlChart: Said
    Debug.Print Sheets.Count
End Sub

Sub T_sheet_copied()
    Dim s As Shape, t As Shape, c As ChartObject
    Set s = Sheets("Other").Shapes("Box")
    Set c = Sheets("Other").ChartObjects("Small")
    Sheets("Other").Copy After:=Sheets(Sheets.Count)
    Debug.Print ActiveSheet.Name, ActiveSheet.Shapes.Count, ActiveSheet.ChartObjects.Count
    Set t = ActiveSheet.Shapes("Box")
    t.Left = 200
    Debug.Print t Is s, s.Left, t.Left, t.Parent.Name, s.Parent.Name
    s.Delete
    Debug.Print ActiveSheet.Shapes.Count, Sheets("Other").Shapes.Count, t.TextFrame.Characters.Text
    ActiveSheet.ChartObjects(1).Chart.HasTitle = True
    ActiveSheet.ChartObjects(1).Chart.ChartTitle.Text = "Copy"
    Debug.Print c.Chart.HasTitle, ActiveSheet.ChartObjects("Small").Chart.ChartTitle.Text
    Sheets("Other").Name = "Renamed"
    Debug.Print c.Parent.Name, c.Name, c.Chart.SeriesCollection(1).Formula
    Sheets("Data").Name = "New data"
    Debug.Print c.Chart.SeriesCollection(1).Formula
    c.Chart.ChartType = xlLine
    Debug.Print c.Chart.ChartType = xlLine
End Sub

Sub T_sheet_deleted()
    Dim s As Shape, c As ChartObject, d As Shape
    Set s = Sheets("Other").Shapes("Box")
    Set c = Sheets("Other").ChartObjects("Small")
    Set d = Sheets("Data").Shapes.AddShape(1, 1, 1, 9, 9)
    Application.DisplayAlerts = False
    Sheets("Other").Delete
    On Error Resume Next
    Debug.Print s.Left: Said
    s.Left = 3: Said
    Debug.Print c.Chart.HasTitle: Said
    c.Chart.HasTitle = True: Said
    s.Delete: Said
    Debug.Print d.Name, d.Left: Said
    d.Left = 5: Said
    Debug.Print d.Left, Sheets("Plain").Shapes.Count
End Sub

Sub T_sheet_moved()
    Dim s As Shape, c As ChartObject
    Set s = Sheets("Other").Shapes("Dot")
    Set c = Sheets("Other").ChartObjects("Small")
    Sheets("Other").Move Before:=Sheets(1)
    Worksheets.Add Before:=Sheets(1)
    Debug.Print s.Name, s.Parent.Index, c.Parent.Index, c.Name
    s.Top = 12
    c.Top = 14
    Debug.Print s.Top, c.Top
End Sub

Sub T_cells_moved()
    Dim s As Shape, c As ChartObject, f As Shape
    Set s = Sheets("Other").Shapes("Dot")
    Set c = Sheets("Other").ChartObjects("Small")
    Set f = Sheets("Other").Shapes("Twin")
    f.Placement = xlFreeFloating
    s.Placement = xlMoveAndSize
    Where s: Where c: Where f
    Sheets("Other").Rows("2:4").Insert
    Where s: Where c: Where f
    Sheets("Other").Columns(1).Delete
    Where s: Where c: Where f
    Sheets("Other").Rows(11).RowHeight = 40
    Where s: Where c: Where f
    Sheets("Other").Columns("A:D").ColumnWidth = 20
    Where s: Where c: Where f
    s.Width = 11
    Sheets("Other").Rows(1).Insert
    s.Height = 12
    Where s: Where c: Where f
    Sheets("Data").Rows(2).Insert
    Debug.Print c.Chart.SeriesCollection(1).Formula
    Sheets("Data").Columns(1).Insert
    Debug.Print c.Chart.SeriesCollection(1).Formula
    Sheets("Data").Rows("1:9").Delete
    Debug.Print c.Chart.SeriesCollection(1).Formula
End Sub

Sub T_new_and_moved()
    Dim s As Shape, i As Long
    For i = 1 To 5
    Set s = ActiveSheet.Shapes.AddShape(i, i * 10, i * 20, 15, 16)
    s.Name = "N" & i
    Rows(1).RowHeight = 20 + i
    Next
    For i = 1 To 5
    Where ActiveSheet.Shapes("N" & i)
    Next
    ActiveSheet.Shapes("N3").Name = "n1b"
    ActiveSheet.Shapes("N2").Name = "N4"
    For Each s In ActiveSheet.Shapes
    Debug.Print s.Name; s.AutoShapeType; " ";
    Next
    Debug.Print
    Where ActiveSheet.Shapes("N4")
    ActiveSheet.Shapes("N4").Delete
    Where ActiveSheet.Shapes("N4")
    Range("B2").Value = "x"
    On Error Resume Next
    s.Fill.ForeColor.RGB = vbRed: Said
End Sub

Sub T_things_and_charts()
    Dim c As ChartObject
    Set c = ActiveSheet.ChartObjects.Add(Left:=300, Top:=10, Width:=320, Height:=200)
    c.Chart.ChartType = xlColumnClustered
    c.Chart.SetSourceData Range("A1:A5,C1:C5")
    c.Chart.HasTitle = True
    c.Chart.ChartTitle.Text = "Units sold"
    Debug.Print c.Name, c.Index, c.Chart.SeriesCollection(1).Formula
End Sub

Sub T_charts_recorded()
    Worksheets.Add.Name = "Sheet1"
    Range("A1:C1").Value = Array("City", "Plan", "Actual")
    Range("A2:C2").Value = Array("Bonn", 4, 9)
    Range("A3:C3").Value = Array("Oslo", 7, 3)
    Range("A4:C4").Value = Array("Roma", 2, 5)

    Range("A1:C4").Select
    ActiveSheet.Shapes.AddChart2(201, xlColumnClustered).Select
    ActiveChart.SetSourceData Source:=Range("Sheet1!$A$1:$C$4")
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

Sub T_charts_series()
    Worksheets.Add.Name = "Sheet1"
    Range("A1:C1").Value = Array("City", "Plan", "Actual")
    Range("A2:C2").Value = Array("Bonn", 4, 9)
    Range("A3:C3").Value = Array("Oslo", 7, 3)
    Range("A4:C4").Value = Array("Roma", 2, 5)

    Dim c As Chart, s As Series, i As Long
    Range("H20").Select
    Set c = ActiveSheet.ChartObjects.Add(Left:=100, Top:=75.5, Width:=375, Height:=225).Chart
    c.ChartType = xlLineMarkers
    Debug.Print c.SeriesCollection.Count, c.HasLegend
    For i = 2 To 3
    Set s = c.SeriesCollection.NewSeries
    s.Name = "=Sheet1!" & Cells(1, i).Address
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
    Debug.Print c.HasLegend, c.SeriesCollection.Count, c.SeriesCollection("Actual").PlotOrder
    Debug.Print c.SeriesCollection(3).Formula
    Debug.Print Join(c.SeriesCollection(1).XValues, ","), c.SeriesCollection(2).Values(1), c.SeriesCollection(3).Values(2)
    Debug.Print c.SeriesCollection(1).MarkerStyle = xlMarkerStyleDiamond, c.SeriesCollection(1).MarkerSize, c.SeriesCollection(1).Trendlines(1).Order, c.SeriesCollection(1).Trendlines(1).Name
    c.SeriesCollection(3).Formula = "=SERIES(""Aim"",Sheet1!$A$2:$A$4,{5,5,8},3)"
    c.SeriesCollection("Actual").Delete
    For Each s In c.SeriesCollection
    Debug.Print s.Name;
    Next s
    Debug.Print
    Debug.Print c.Parent.Left, c.Parent.Top, c.Parent.Width, c.Parent.Name, c.Parent.TopLeftCell.Address
End Sub

Sub T_charts_types()
    Worksheets.Add.Name = "Sheet1"
    Range("A1:C1").Value = Array("City", "Plan", "Actual")
    Range("A2:C2").Value = Array("Bonn", 4, 9)
    Range("A3:C3").Value = Array("Oslo", 7, 3)
    Range("A4:C4").Value = Array("Roma", 2, 5)

    Dim kind, c As Chart, out As String
    Range("A1:C4").Select
    Set c = ActiveSheet.Shapes.AddChart.Chart
    For Each kind In Array(xlBarClustered, xlBarStacked100, xlColumnStacked, xlLine, xlLineMarkers, xlLineStacked100, xlAreaStacked, xlArea, xlXYScatter, xlXYScatterSmooth, xlXYScatterSmoothNoMarkers, xlXYScatterLines, xlXYScatterLinesNoMarkers, xlDoughnut, xlPie, xlColumnClustered)
    c.ChartType = kind
    If c.ChartType <> kind Then out = out & " " & kind & "=" & c.ChartType
    Next kind
    Debug.Print "wrong:" & out, c.SeriesCollection.Count
    c.ChartType = xl3DColumn
    Debug.Print c.ChartType = xlColumnClustered
    On Error Resume Next
    c.ChartType = xlRadar
    Debug.Print Err.Number
End Sub

Sub T_charts_old()
    Worksheets.Add.Name = "Sheet1"
    Range("A1:C1").Value = Array("City", "Plan", "Actual")
    Range("A2:C2").Value = Array("Bonn", 4, 9)
    Range("A3:C3").Value = Array("Oslo", 7, 3)
    Range("A4:C4").Value = Array("Roma", 2, 5)

    Range("A1:C4").Select
    Charts.Add
    ActiveChart.ChartType = xlColumnStacked
    ActiveChart.SetSourceData Source:=Sheets("Sheet1").Range("A1:C4"), PlotBy:=xlRows
    ActiveChart.Location Where:=xlLocationAsObject, Name:="Sheet1"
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

Sub T_charts_cannot()
    Worksheets.Add.Name = "Sheet1"
    Range("A1:C1").Value = Array("City", "Plan", "Actual")
    Range("A2:C2").Value = Array("Bonn", 4, 9)
    Range("A3:C3").Value = Array("Oslo", 7, 3)
    Range("A4:C4").Value = Array("Roma", 2, 5)

    Dim c As Chart
    Range("A1:B4").Select
    Set c = ActiveSheet.Shapes.AddChart2(-1, xlPie).Chart
    c.SetElement msoElementDataLabelBestFit
    c.SeriesCollection(1).DataLabels.ShowPercentage = True
    c.SeriesCollection(1).DataLabels.ShowValue = False
    c.SeriesCollection(1).Points(1).Interior.Color = vbGreen
    c.ChartStyle = 26
    On Error Resume Next
    Debug.Print c.Axes(xlValue).MinimumScale
    Debug.Print Err.Description: Err.Clear
    c.SeriesCollection(5).Name = "x"
    Debug.Print Err.Description: Err.Clear
    c.SeriesCollection(1).HasErrorBars = True
    Debug.Print Err.Description: Err.Clear
    c.Parent.Delete
    c.HasTitle = True
    Debug.Print Err.Number
End Sub

Sub T_charts_limits()
    Worksheets.Add.Name = "Sheet1"
    Range("A1:C1").Value = Array("City", "Plan", "Actual")
    Range("A2:C2").Value = Array("Bonn", 4, 9)
    Range("A3:C3").Value = Array("Oslo", 7, 3)
    Range("A4:C4").Value = Array("Roma", 2, 5)

    Dim a As Axis
    Range("A1:C4").Select
    ActiveSheet.Shapes.AddChart2 201, xlColumnClustered
    Set a = ActiveChart.Axes(xlValue)
    Debug.Print a.MinimumScale, a.MaximumScale >= 9, a.MajorUnit > 0, a.MaximumScaleIsAuto
    a.MaximumScale = a.MaximumScale * 2
    Debug.Print a.MaximumScaleIsAuto, a.MaximumScale >= 18
End Sub

Sub T_charts_values()
    Worksheets.Add.Name = "Sheet1"
    Range("A1:C1").Value = Array("City", "Plan", "Actual")
    Range("A2:C2").Value = Array("Bonn", 4, 9)
    Range("A3:C3").Value = Array("Oslo", 7, 3)
    Range("A4:C4").Value = Array("Roma", 2, 5)

    Dim c As Chart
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
    Debug.Print TypeName(Selection), ActiveChart Is Nothing
    Range("A1").Select
    Debug.Print TypeName(Selection), ActiveChart Is Nothing
End Sub

Sub T_charts_of_the_file()
    Worksheets.Add.Name = "Sheet1"
    Range("A1:C1").Value = Array("City", "Plan", "Actual")
    Range("A2:C2").Value = Array("Bonn", 4, 9)
    Range("A3:C3").Value = Array("Oslo", 7, 3)
    Range("A4:C4").Value = Array("Roma", 2, 5)

    Range("A1:C4").Select
    ActiveSheet.Shapes.AddChart2(201, xlColumnClustered, 200, 10, 300, 200).Name = "Costs"

    Sheets("Sheet1").Activate
    ActiveSheet.ChartObjects("Costs").Activate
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
    ActiveSheet.Shapes("Costs").IncrementLeft 30
    ActiveSheet.Shapes("Costs").ScaleWidth 1.5, msoFalse, msoScaleFromTopLeft
    ActiveChart.Parent.Name = "Both"
    Debug.Print ActiveChart.Name, ActiveSheet.ChartObjects("Both").Left, ActiveSheet.ChartObjects(1).Width
    Debug.Print ActiveChart.SeriesCollection(2).AxisGroup, ActiveChart.SeriesCollection(2).ChartType = xlLine, ActiveChart.ChartGroups.Count
    Debug.Print ActiveChart.DisplayBlanksAs = xlInterpolated, ActiveChart.PlotVisibleOnly, ActiveChart.Axes(xlValue, 2).ScaleType = xlLogarithmic
    Debug.Print ActiveChart.ChartArea.Interior.Color = RGB(250, 250, 200), ActiveChart.PlotArea.Format.Fill.Visible
End Sub
