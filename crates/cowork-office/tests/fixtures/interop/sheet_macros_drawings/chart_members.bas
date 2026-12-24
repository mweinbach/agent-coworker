Private Function Dressed() As Chart
    Dim c As Chart
    Sheets("Plain").Select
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

Private Function PartOf(c As Chart, n) As Object
    Select Case n
        Case 1: Set PartOf = c.ChartArea
        Case 2: Set PartOf = c.PlotArea
        Case 3: Set PartOf = c.ChartTitle
        Case 4: Set PartOf = c.Legend
        Case 5: Set PartOf = c.Axes(1)
        Case 6: Set PartOf = c.Axes(2)
        Case 7: Set PartOf = c.Axes(2).AxisTitle
        Case 8: Set PartOf = c.Axes(2).MajorGridlines
        Case 9: Set PartOf = c.Axes(2).MinorGridlines
        Case 10: Set PartOf = c.Axes(2).TickLabels
        Case 11: Set PartOf = c.SeriesCollection(2)
        Case 12: Set PartOf = c.SeriesCollection(3)
        Case 13: Set PartOf = c.SeriesCollection(3).Points(2)
        Case 14: Set PartOf = c.SeriesCollection(1).DataLabels
        Case 15: Set PartOf = c.SeriesCollection(1).Points(2).DataLabel
        Case 16: Set PartOf = c.SeriesCollection(1).Trendlines(1)
        Case 17: Set PartOf = c.ChartGroups(1)
        Case 18: Set PartOf = c.SeriesCollection
        Case 19: Set PartOf = c.SeriesCollection(1).Points
        Case 20: Set PartOf = c.SeriesCollection(1).Trendlines
        Case 21: Set PartOf = c.ChartGroups
        Case 22: Set PartOf = c.Axes
        Case 23: Set PartOf = c
        Case 24: Set PartOf = c.Axes(2, 2)
    End Select
End Function

' Reads members, and says what comes out.
Private Sub Look(o As Object, ByVal names As String)
    Dim n, v, line As String
    line = TypeName(o) & ":"
    On Error Resume Next
    For Each n In Split(names, " ")
        Set v = Nothing
        v = Empty
        v = CallByName(o, n, VbGet)
        If Err.Number <> 0 Then
            If Err.Number <> 438 Then v = Err.Number & " " & Err.Description Else v = "-"
            Err.Clear
            Dim x As Object
            Set x = Nothing
            If v = "-" Or Left(v, 3) = "91 " Or Left(v, 3) = "13 " Or Left(v, 3) = "450" Then
                Set x = CallByName(o, n, VbGet)
                If Not x Is Nothing Then v = "<" & TypeName(x) & ">"
                Err.Clear
            End If
        End If
        line = line & " " & n & "=" & v
        Err.Clear
    Next
    Debug.Print line
End Sub

' Sets members, and says what goes wrong.
Private Sub Give(o As Object, ByVal names As String, ParamArray values())
    Dim n, v, line As String
    line = TypeName(o) & ":"
    On Error Resume Next
    For Each n In Split(names, " ")
        For Each v In values
            CallByName o, n, VbLet, v
            If Err.Number <> 0 Then
                If Err.Number = 438 And InStr(Err.Description, "property") > 0 Then line = line & " " & n & "-" Else line = line & " " & n & "(" & v & ") " & Err.Number & " " & Err.Description & ";"
            End If
            Err.Clear
        Next
    Next
    Debug.Print line
End Sub

Sub T_reads()
    Dim c As Chart, i As Long
    Set c = Dressed()
    For i = 1 To 24
        Look PartOf(c, i), "name text caption count type position overlay includeinlayout left top width height parent format fill line border interior font characters hastitle orientation"
    Next
End Sub

Sub T_looks()
    Dim c As Chart, i, o As Object
    Set c = Dressed()
    For Each i In Array(1, 2, 3, 4, 6, 8, 10, 11, 12, 13, 14, 16)
        Set o = PartOf(c, i)
        Look o.Format, "parent fill line textframe2 glow shadow nonsense"
        Look o.Format.Fill, "visible transparency forecolor backcolor gradientstops solid nonsense weight rgb"
        Look o.Format.Fill.ForeColor, "rgb type objectthemecolor colorindex color nonsense"
        Look o.Format.Line, "visible weight transparency forecolor backcolor dashstyle solid"
        Look o.Format.Line.ForeColor, "rgb colorindex"
        Look o.Interior, "color colorindex pattern linestyle weight"
        Look o.Border, "color colorindex linestyle weight pattern"
        Look o.Format.TextFrame2, "textrange column ruler text hastext"
        Look o.Format.TextFrame2.TextRange, "text count length font characters paragraphformat nonsense"
        Look o.Format.TextFrame2.TextRange.Font, "name size bold italic underline color strikethrough superscript shadow fill colorindex"
        Look o.Format.TextFrame2.TextRange.Font.Fill, "visible solid transparency forecolor backcolor"
        Look o.Format.TextFrame2.TextRange.Font.Fill.ForeColor, "rgb color"
    Next
End Sub

Sub T_facts()
    Dim c As Chart, i
    Set c = Dressed()
    For Each i In Array(5, 6, 24)
        Look PartOf(c, i), "axistitle ticklabels majorgridlines minorgridlines hasmajorgridlines hasminorgridlines axisgroup minimumscale maximumscale majorunit minorunit minimumscaleisauto maximumscaleisauto majorunitisauto minorunitisauto scaletype logbase reverseplotorder ticklabelposition majortickmark minortickmark crosses crossesat ticklabelspacing tickmarkspacing ticklabelspacingisauto categorytype axisbetweencategories hasdisplayunitlabel displayunit baseunit"
    Next
    Look c.Axes(2).TickLabels, "numberformat numberformatlocal numberformatlinked orientation offset"
    Debug.Print Join(c.Axes(1).CategoryNames, ",")
    Look c.Legend, "legendentries"
    For Each i In Array(11, 12, 13)
        Look PartOf(c, i), "formula formulalocal formular1c1 charttype axisgroup plotorder index smooth hasdatalabels hasdatalabel datalabels datalabel points trendlines markerstyle markersize markerbackgroundcolor markerforegroundcolor haserrorbars hasleaderlines shadow isfiltered invertifnegative explosion gapwidth overlap errorbar"
    Next
    Look c.SeriesCollection(1).DataLabels, "showvalue showcategoryname showseriesname showpercentage showlegendkey showbubblesize numberformat separator autotext"
    Look c.ChartGroups(1), "gapwidth overlap doughnutholesize firstsliceangle varybycategories axisgroup hasserieslines hasdroplines hashilolines hasupdownbars hasradaraxislabels has3dshading seriescollection"
    Look c, "charttype haslegend hasdatatable chartstyle plotby displayblanksas plotvisibleonly protectcontents protectdata protectselection haspivotfields showallfieldbuttons visible codename walls floor charttitle legend chartarea plotarea seriescollection chartgroups columngroups index tab pagesetup"
End Sub

Sub T_sets()
    Dim c As Chart, i As Long
    Set c = Dressed()
    For i = 1 To 24
        Give PartOf(c, i), "left top width height position shadow autoscalefont insideleft roundedcorners horizontalalignment verticalalignment readingorder alignment offset multilevel nonsense", 5
    Next
    Give c.ChartTitle, "text caption", "New", ""
    c.HasTitle = True
    Give c.ChartTitle, "text formula", "=Plain!$B$1", "=Plain!R1C1", "=1"
    Give c.ChartTitle, "includeinlayout overlay", True, False, "x"
    Give c.ChartTitle, "orientation", -4171, -4170, -4128, -4166, 30, 200
    Give c.Axes(2).AxisTitle, "text orientation overlay", 33
    Give c.Legend, "position", -4107, -4131, -4160, 2, -4152, 99
    Give c.Legend, "overlay includeinlayout text", True
    Give c.Axes(2).TickLabels, "numberformat numberformatlocal numberformatlinked", "0.00", True, False
    Give c.Axes(2).TickLabels, "orientation", -4105, 45, -45, "x"
    Look c.Axes(2).TickLabels, "numberformat numberformatlinked orientation"
    c.Axes(2).TickLabels.Delete
    c.Axes(2).MinorGridlines.Delete
    c.Axes(2).MajorGridlines.Delete
    c.Axes(2).AxisTitle.Delete
    c.ChartTitle.Delete
    c.Legend.Delete
    c.PlotArea.ClearFormats
    c.PlotArea.Delete
    c.Axes(2).Delete
    Look c, "hastitle haslegend"
    Look c.Axes(2), "hastitle hasmajorgridlines hasminorgridlines"
    Give c, "hasaxis", True
End Sub

Sub T_axes()
    Dim c As Chart, i
    Set c = Dressed()
    For Each i In Array(5, 6, 24)
        Give PartOf(c, i), "hastitle hasmajorgridlines hasminorgridlines reverseplotorder minimumscaleisauto maximumscaleisauto majorunitisauto minorunitisauto ticklabelspacingisauto", True, False
        Give PartOf(c, i), "minimumscale maximumscale majorunit minorunit logbase ticklabelspacing tickmarkspacing crossesat", 2, 20, "x"
        Give PartOf(c, i), "scaletype", -4133, -4132
        Give PartOf(c, i), "ticklabelposition majortickmark minortickmark", 4, 2, 3, -4134, -4127, -4142, 77
        Give PartOf(c, i), "crosses", 2, 4, -4105, -4114
        Give PartOf(c, i), "displayunit", -2, -3, -6, -9, -4142
        Give PartOf(c, i), "categorytype baseunit baseunitisauto majorunitscale minorunitscale hasdisplayunitlabel displayunitcustom axisbetweencategories nonsense", 1
        Look PartOf(c, i), "minimumscale maximumscale majorunit minorunit logbase scaletype crosses crossesat ticklabelposition majortickmark minortickmark ticklabelspacing reverseplotorder"
    Next
    c.Axes(1).CategoryNames = Array("a", "b", "c", "d")
    Debug.Print c.SeriesCollection(1).Formula
    c.Axes(1).CategoryNames = Range("A2:A5")
    Debug.Print c.SeriesCollection(1).Formula
End Sub

Sub T_series()
    Dim c As Chart, i
    Set c = Dressed()
    For Each i In Array(11, 12, 13)
        Give PartOf(c, i), "markerstyle", -4105, 8, -4115, 2, -4118, -4142, 9, 1, 5, 3, -4168, 4
        Give PartOf(c, i), "markersize", 1, 7, 100, "x"
        Give PartOf(c, i), "markerbackgroundcolor markerforegroundcolor", 255, "x"
        Give PartOf(c, i), "markerbackgroundcolorindex markerforegroundcolorindex", 3, -4142, 99
        Give PartOf(c, i), "hasdatalabel hasdatalabels smooth invertifnegative explosion shadow haserrorbars hasleaderlines has3deffect", True, False
        Look PartOf(c, i), "markerstyle markersize markerbackgroundcolor smooth"
        Give PartOf(c, i), "gapwidth overlap", 40, 900, -900
        Give PartOf(c, i), "plotorder nonsense", 9
        Give PartOf(c, i), "charttype", 4, 65, -4169, 72, 73, 52, 51, -4120, 77
        Give PartOf(c, i), "axisgroup", 2, 1
        Look PartOf(c, i), "charttype axisgroup"
    Next
    Give c.ChartGroups(1), "gapwidth overlap doughnutholesize firstsliceangle", 30, -400, 1000
    Give c.ChartGroups(1), "varybycategories hasserieslines hasdroplines hashilolines hasupdownbars hasradaraxislabels has3dshading secondplotsize splittype splitvalue bubblescale shownegativebubbles sizerepresents nonsense", True, False
    c.ChartType = xlDoughnut
    Give c.ChartGroups(1), "doughnutholesize firstsliceangle", 30, -400, 1000
    Look c.ChartGroups(1), "doughnutholesize firstsliceangle varybycategories"
End Sub

Sub T_paints()
    Dim c As Chart, i, o As Object
    Set c = Dressed()
    For Each i In Array(1, 3, 6, 8, 11, 12, 13, 16)
        Set o = PartOf(c, i)
        Give o.Format.Fill, "visible", False, True, True
        Give o.Format.Line, "visible", 0, -1
        Give o.Format.Fill, "transparency", 0, 0.5, 1
        Give o.Format.Fill, "rotatewithobject gradientangle texturetile nonsense", 1
        Give o.Format.Fill.ForeColor, "rgb", 255, -1
        Give o.Format.Fill.ForeColor, "objectthemecolor schemecolor", 1, 9, 99
        Give o.Format.Fill.ForeColor, "tintandshade brightness", 0, 0.4, -0.25
        Give o.Format.Line.ForeColor, "rgb brightness colorindex", 5
        Look o, "nonsense"
        Look o.Format.Fill.ForeColor, "rgb"
        Look o.Format.Line, "weight visible"
        Give o.Format.Line, "weight", 2.25, "x"
        Give o.Format.Line, "dashstyle", 1, 2, 4, 7, 12, 0, 13
        Give o.Format.Line, "style transparency insetpen pattern beginarrowheadstyle endarrowheadwidth nonsense", 1
        Give o.Interior, "color colorindex", 5, -4105, -4142
        Give o.Interior, "pattern", -4142, 1, 5
        Give o.Interior, "patterncolor tintandshade themecolor invertifnegative nonsense", 1
        Give o.Border, "color colorindex", 6, -4142
        Give o.Border, "linestyle", 1, -4115, -4118, 4, 5, -4119, -4105, -4142
        Give o.Border, "weight", 1, 2, -4138, 4
        Look o.Border, "weight color linestyle"
        Give o.Border, "tintandshade themecolor nonsense", 1
    Next
End Sub

Sub T_letters()
    Dim c As Chart, i, o As Object
    Set c = Dressed()
    For Each i In Array(1, 3, 4, 7, 10, 14, 15)
        Set o = PartOf(c, i).Font
        Give o, "size", 14, "x"
        Give o, "bold italic underline", True, False, 2, -4142
        Give o, "name", "Arial"
        Give o, "fontstyle", "Bold Italic", "Regular", "oblique"
        Give o, "color colorindex", 255, -4105, -4142, 3
        Give o, "strikethrough superscript shadow themefont kerning nonsense", 1
        Look o, "name size bold italic underline color"
        Set o = PartOf(c, i).Format.TextFrame2
        Give o, "marginleft wordwrap autosize orientation verticalanchor nonsense", 1
        Give o.TextRange, "text", "New"
        Give o.TextRange.Font, "size", 9
        Give o.TextRange.Font.Fill, "visible transparency nonsense", 0
        Give o.TextRange.Font.Fill.ForeColor, "rgb objectthemecolor brightness schemecolor colorindex", 5
        Look o.TextRange.Font, "size color"
    Next
End Sub

Sub T_charts()
    Dim c As Chart
    Set c = Dressed()
    Give c, "hastitle haslegend", True, False, "x"
    Give c, "chartstyle", 0, 3, 48, 201
    Give c, "displayblanksas", 1, 2, 3
    Give c, "plotvisibleonly", False, True
    Give c, "hasdatatable chartcolor barshape rotation elevation perspective showallfieldbuttons showdatalabelsovermaximum", 1
    Give c, "visible name", "Rain chart"
    Give c, "plotby", 1, 2
    Look c, "name chartstyle displayblanksas plotvisibleonly plotby"
End Sub

Sub T_empty()
    Dim c As Chart, s As Object
    Sheets("Plain").Select
    Range("Z9").Select
    Set c = ActiveSheet.ChartObjects.Add(1, 1, 200, 100).Chart
    Look c, "charttype plotby hastitle haslegend displayblanksas"
    Look c.SeriesCollection, "count item"
    Look c.ChartGroups(1), "gapwidth overlap axisgroup varybycategories"
    Give c.ChartGroups(1), "gapwidth", 10
    Look c.Axes(2), "minimumscale maximumscale majorunit"
    Look c.Axes, "count"
    Set s = c.SeriesCollection.NewSeries
    Look s, "name formula values"
    Look s.Points, "count item"
    Look s.DataLabels, "count position"
    c.SetSourceData Sheets("Data").Range("A1:A5,C1:C5")
    Look c, "charttype plotby haslegend"
    Look s, "name formula"
End Sub
