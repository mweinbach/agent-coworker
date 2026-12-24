' Random changes of shapes and charts.
Private Sub Said()
    If Err.Number = 0 Then
        Debug.Print "fine"
    Else
        Debug.Print Err.Number & " " & Err.Description
        Err.Clear
    End If
End Sub

Sub T_r0()
    Dim a As Object, b As Object, c As Chart
    On Error Resume Next
    Set a = Sheets("Other").Shapes("Box")
    Set b = Sheets("Data").Shapes.AddShape(1, 20, 30, 40, 50)
    Set c = Sheets("Plain").ChartObjects.Add(10, 10, 200, 150).Chart: c.SetSourceData Sheets("Plain").Range("A1:D5"): Said
    Set a = Sheets("Other").Shapes("Twin").Duplicate: Said
    Debug.Print Sheets("Plain").Shapes(1).Fill.ForeColor.RGB; Sheets("Plain").Shapes(1).Fill.Visible; Sheets("Plain").Shapes(1).Line.Weight; Sheets("Plain").Shapes(1).Line.DashStyle; Sheets("Plain").Shapes(1).TextFrame.Characters.Text: Said
    Set a = Sheets("Plain").Shapes.AddShape(5, 12.5, 250, 30, 1): Said
    Sheets("Other").Shapes("Twin").Delete: Said
    Set a = a: Said
    Sheets("Other").Shapes("Box").Rotation = 250: Said
    Sheets("Data").Shapes(5).TextFrame.Characters.Text = "50%": Said
    Sheets("Other").Copy After:=Sheets(Sheets.Count): Said
    Debug.Print Sheets("Other").Shapes("Dot").Fill.ForeColor.RGB; Sheets("Other").Shapes("Dot").Fill.Visible; Sheets("Other").Shapes("Dot").Line.Weight; Sheets("Other").Shapes("Dot").Line.DashStyle; Sheets("Other").Shapes("Dot").TextFrame.Characters.Text: Said
    Set a = Sheets("Data").Shapes.AddTextbox(1, 100, 250, 250, 44): Said
    b.Visible = msoFalse: Said
    Sheets("Data").Copy After:=Sheets(Sheets.Count): Said
    Set a = Sheets("Data").Shapes.AddLine(44, 1, 44, 30): Said
    b.TextFrame2.TextRange.Font.Size = 8: Said
    Sheets("Other").Shapes("Dot").LockAspectRatio = msoFalse: Said
    Sheets("Plain").Copy After:=Sheets(Sheets.Count): Said
End Sub

Sub T_r1()
    Dim a As Object, b As Object, c As Chart
    On Error Resume Next
    Set a = Sheets("Other").Shapes("Box")
    Set b = Sheets("Data").Shapes.AddShape(1, 20, 30, 40, 50)
    Set c = Sheets("Plain").ChartObjects.Add(10, 10, 200, 150).Chart: c.SetSourceData Sheets("Plain").Range("A1:D5"): Said
    c.Axes(2, 2).MajorGridlines.Delete: Said
    c.ChartArea.Interior.Color = vbRed: Said
    Debug.Print c.SeriesCollection("North").Format.Fill.Visible; c.SeriesCollection("North").Format.Fill.ForeColor.RGB; c.SeriesCollection("North").Format.Line.Weight: Said
    c.Copy: Sheets("Data").Paste: Said
    Sheets("Other").ChartObjects("Small").Chart.SeriesCollection("North").ChartType = xlLineMarkers: Said
    c.HasAxis(2, 1) = False: Said
    Debug.Print c.SeriesCollection(3).Format.Fill.Visible; c.SeriesCollection(3).Format.Fill.ForeColor.RGB; c.SeriesCollection(3).Format.Line.Weight: Said
    Sheets("Other").ChartObjects(1).Chart.SeriesCollection.Add Sheets("Data").Range("B2:B4"): Said
    c.HasTitle = True: Said
    ActiveChart.Parent.Name = "Box 3": Debug.Print Sheets("Other").Shapes.Count; Sheets("Data").Shapes.Count; Sheets("Plain").Shapes.Count; ActiveSheet.Shapes.Count: Said
    c.SeriesCollection(3).Values = "=Plain!$B$2:$B$5": Said
    Sheets("Other").ChartObjects("Small").Chart.SeriesCollection(2).Trendlines.Add xlMovingAvg, , 2: Said
    c.ChartTitle.Interior.Color = RGB(200, 100, 50): Said
    Sheets("Plain").Range("B4").Value = 67: Said
    Sheets("Other").ChartObjects(1).Chart.SeriesCollection(3).HasDataLabels = False: Said
    Sheets("Other").ChartObjects(1).Chart.HasAxis(2, 2) = False: Said
End Sub

Sub T_r2()
    Dim a As Object, b As Object, c As Chart
    On Error Resume Next
    Set a = Sheets("Other").Shapes("Box")
    Set b = Sheets("Data").Shapes.AddShape(1, 20, 30, 40, 50)
    Set c = Sheets("Plain").ChartObjects.Add(10, 10, 200, 150).Chart: c.SetSourceData Sheets("Plain").Range("A1:D5"): Said
    Sheets("Other").ChartObjects("Small").Chart.Axes(2, 2).ScaleType = xlLinear: Said
    Sheets("Other").ChartObjects("Small").Chart.SeriesCollection(3).Border.Weight = xlThick: Said
    Sheets("Other").ChartObjects(1).Chart.SeriesCollection.Add Sheets("Plain").Range("A1:D5"): Said
    a.ZOrder 0: Said
    Sheets("Other").Shapes("Twin").TextFrame2.TextRange.Font.Bold = msoFalse: Said
    Sheets("Plain").Copy After:=Sheets(Sheets.Count): Said
    Sheets("Plain").Range("B3").Value = 89: Said
    Sheets("Other").Shapes("Dot").ScaleWidth 2, msoTrue: Said
    c.Parent.Name = "Ä": Debug.Print Sheets("Other").Shapes.Count; Sheets("Data").Shapes.Count; Sheets("Plain").Shapes.Count; ActiveSheet.Shapes.Count: Said
    Sheets("Other").Shapes("Box").Line.Weight = 2: Said
    Sheets("Other").ChartObjects(1).Chart.SeriesCollection(1).Trendlines.Add xlMovingAvg, , 2: Said
    a.LockAspectRatio = msoTrue: Said
    ActiveSheet.Columns(4).Delete: Said
    ActiveChart.SeriesCollection(2).XValues = Sheets("Data").Range("B2:B4"): Said
    b.Delete: Said
    c.SeriesCollection(2).Points(5).ClearFormats: Said
End Sub

Sub T_r3()
    Dim a As Object, b As Object, c As Chart
    On Error Resume Next
    Set a = Sheets("Other").Shapes("Box")
    Set b = Sheets("Data").Shapes.AddShape(1, 20, 30, 40, 50)
    Set c = Sheets("Plain").ChartObjects.Add(10, 10, 200, 150).Chart: c.SetSourceData Sheets("Plain").Range("A1:D5"): Said
    ActiveSheet.Shapes(4).ZOrder 2: Said
    Debug.Print Sheets("Other").Shapes("Twin").TopLeftCell.Address; Sheets("Other").Shapes("Twin").BottomRightCell.Address; Sheets("Other").Shapes("Twin").Type; Sheets("Other").Shapes("Twin").Visible; Sheets("Other").Shapes("Twin").AlternativeText: Said
    Sheets("Other").Shapes("Dot").Line.ForeColor.RGB = 0: Said
    ActiveSheet.Shapes(5).Name = "Box 3": Said
    Set b = Sheets("Other").Shapes.AddLine(5, 100, 12.5, 7): Said
    Debug.Print a.Name; a.Left; a.Top; a.Width; a.Height; a.Rotation; a.ZOrderPosition: Said
    a.Fill.Solid: Said
    a.Fill.Transparency = 0.5: Said
    Debug.Print a.Fill.ForeColor.RGB; a.Fill.Visible; a.Line.Weight; a.Line.DashStyle; a.TextFrame.Characters.Text: Said
    Sheets("Other").Shapes("Box").Copy: ActiveSheet.Paste: Said
    ActiveSheet.Activate: Said
    b.Name = "S1": Said
    Sheets("Other").Shapes("Dot").AlternativeText = "Ä ö": Said
    Sheets("Other").Shapes("Dot").Flip 0: Said
    Set a = Sheets("Other").Shapes("Dot"): Said
    a.ZOrder 1: Said
End Sub

Sub T_r4()
    Dim a As Object, b As Object, c As Chart
    On Error Resume Next
    Set a = Sheets("Other").Shapes("Box")
    Set b = Sheets("Data").Shapes.AddShape(1, 20, 30, 40, 50)
    Set c = Sheets("Plain").ChartObjects.Add(10, 10, 200, 150).Chart: c.SetSourceData Sheets("Plain").Range("A1:D5"): Said
    c.HasLegend = True: Said
    Sheets("Other").ChartObjects("Small").Chart.SeriesCollection(1).Delete: Said
    ActiveChart.HasAxis(2, 1) = False: Said
    Sheets("Other").ChartObjects("Small").Chart.Axes(1).Font.Color = vbRed: Said
    Sheets("Other").ChartObjects("Small").Chart.SeriesCollection(3).PlotOrder = 2: Said
    ActiveChart.ChartType = xlBarStacked100: Said
    c.SeriesCollection.NewSeries.Values = Sheets("Plain").Range("A2:D2"): Said
    c.SeriesCollection(1).Delete: Said
    Debug.Print c.Axes(2, 2).MinimumScale; c.Axes(2, 2).MaximumScale; c.Axes(2, 2).MajorUnit: Said
    Set c = ActiveSheet.ChartObjects.Add(250, 12.5, 200, 150).Chart: Said
    c.HasAxis(2, 2) = True: Said
    Sheets("Other").ChartObjects("Small").Chart.SeriesCollection(1).Values = Array(1, 2, 3): Said
    c.SeriesCollection(1).MarkerStyle = xlMarkerStyleSquare: Said
    Debug.Print c.Legend.Font.Size; c.Legend.Font.Bold; c.Legend.Font.Color: Said
    Sheets("Other").ChartObjects("Small").Chart.ChartType = xlArea: Said
    Sheets("Other").ChartObjects(1).Chart.Parent.Activate: Said
End Sub
