' What a macro can do with these, and what it hears when it cannot.

Sub T_recorded()
Range("C2:C5").Select
Selection.FormatConditions.Add Type:=xlCellValue, Operator:=xlGreater, Formula1:="=5"
Selection.FormatConditions(Selection.FormatConditions.Count).SetFirstPriority
With Selection.FormatConditions(1).Font
.Color = -16383844
.TintAndShade = 0
.Bold = True
End With
With Selection.FormatConditions(1).Interior
.PatternColorIndex = xlAutomatic
.Color = 13551615
.TintAndShade = 0
End With
Selection.FormatConditions(1).StopIfTrue = False
End Sub

Sub T_scale()
Range("D2:D5").FormatConditions.AddColorScale ColorScaleType:=3
Range("D2:D5").FormatConditions(1).ColorScaleCriteria(1).Type = xlConditionValueLowestValue
With Range("D2:D5").FormatConditions(1).ColorScaleCriteria(2).FormatColor
.Color = 255
.TintAndShade = 0
End With
Range("D2:D5").FormatConditions(1).ColorScaleCriteria(3).Value = 5
Range("C2:C5").FormatConditions.AddColorScale 2
Dim b As Object
Set b = Range("E2:E5").FormatConditions.AddDatabar
b.BarColor.Color = RGB(1, 2, 3)
b.ShowValue = True
b.BarColor.TintAndShade = 0
Debug.Print TypeName(b), TypeName(b.BarColor), TypeName(b.BarColor.FormatColor), TypeOf b Is Databar, TypeOf b Is ColorScale
End Sub

Sub T_kinds()
On Error Resume Next
Dim c As FormatCondition, t As Object
Set t = Range("C2:C5").FormatConditions.AddTop10
t.TopBottom = xlTop10Bottom
t.Rank = 3
t.Percent = True
t.Font.Italic = True
Set t = Range("C2:C5").FormatConditions.AddTop10
t.Rank = 0
Set t = Range("C2:C5").FormatConditions.AddTop10
t.Rank = 5000
Set t = Range("C2:C5").FormatConditions.AddAboveAverage
t.AboveBelow = xlBelowAverage
t.Interior.ColorIndex = 6
Set t = Range("C2:C5").FormatConditions.AddUniqueValues
t.DupeUnique = xlDuplicate
Set t = Range("C2:C5").FormatConditions.AddIconSetCondition
t.IconSet = ActiveWorkbook.IconSets(xl5Arrows)
t.IconSet = 14
Debug.Print 1; Err.Number; Err.Description: Err.Clear
t.ReverseOrder = True
t.ShowIconOnly = False
t.IconSet = 18
Debug.Print 2; Err.Number; Err.Description: Err.Clear
t.IconSet = 0
Debug.Print 3; Err.Number; Err.Description: Err.Clear
Set c = Range("C2:C5").FormatConditions.Add(xlExpression, , "=$C2>5")
c.NumberFormat = "0.0"
c.Priority = 1
Set c = Range("C2:C5").FormatConditions.Add(xlTextString, String:="ea", TextOperator:=xlDoesNotContain)
Set c = Range("C2:C5").FormatConditions.Add(xlTextString, String:="P", TextOperator:=xlBeginsWith)
Set c = Range("C2:C5").FormatConditions.Add(xlTextString, String:="s", TextOperator:=xlEndsWith)
Set c = Range("C2:C5").FormatConditions.Add(xlBlanksCondition)
Set c = Range("C2:C5").FormatConditions.Add(xlNoBlanksCondition)
Set c = Range("C2:C5").FormatConditions.Add(xlErrorsCondition)
Set c = Range("C2:C5").FormatConditions.Add(xlUniqueValues)
Set c = Range("C2:C5").FormatConditions.Add(xlAboveAverageCondition)
Set c = Range("C2:C5").FormatConditions.Add(xlCellValue, xlBetween, "1", 5)
Set c = Range("C2:C5").FormatConditions.Add(xlCellValue, xlNotBetween, "=$A$1", "text")
Set c = Range("C2:C5").FormatConditions.Add(xlCellValue, xlLessEqual, "2.50")
Set c = Range("C2:C5").FormatConditions.Add(xlCellValue, , Range("D2"))
c.Font.Color = vbRed
c.Font.Underline = xlUnderlineStyleSingle
c.Font.Strikethrough = True
c.Font.ColorIndex = xlAutomatic
c.Interior.Pattern = xlNone
c.Interior.ThemeColor = xlThemeColorAccent1
c.Interior.TintAndShade = 0.4
Debug.Print Range("C2:C5").FormatConditions.Count
End Sub

Sub T_refusals()
On Error Resume Next
Dim c As Object
Range("C2:C5").FormatConditions.Add xlExpression, , "=SUM("
Debug.Print 1; Err.Number; Err.Description: Err.Clear
Range("C2:C5").FormatConditions.Add xlCellValue, 9, "1"
Debug.Print 2; Err.Number; Err.Description: Err.Clear
Range("C2:C5").FormatConditions.Add xlCellValue, 0, "1"
Debug.Print 3; Err.Number; Err.Description: Err.Clear
Range("C2:C5").FormatConditions.Add xlTextString, String:="a", TextOperator:=4
Debug.Print 4; Err.Number; Err.Description: Err.Clear
Range("C2:C5").FormatConditions.Add 11
Debug.Print 5; Err.Number; Err.Description: Err.Clear
Range("C2:C5").FormatConditions.Add xlCellValue, xlEqual
Debug.Print 6; Err.Number; Err.Description: Err.Clear
Range("C2:C5,E2").FormatConditions.Add xlBlanksCondition
Debug.Print 7; Err.Number; Err.Description: Err.Clear
Range("C2:C5").FormatConditions(1).Delete
Debug.Print 8; Err.Number; Err.Description: Err.Clear
Set c = Range("C2:C5").FormatConditions.Add(xlBlanksCondition)
c.Borders.LineStyle = 1
Debug.Print 9; Err.Number; Err.Description: Err.Clear
c.Nothing2
Debug.Print 10; Err.Number; Err.Description: Err.Clear
c.Nothing2 = 3
Debug.Print 11; Err.Number; Err.Description: Err.Clear
c.Font.Nothing2 = 3
Debug.Print 12; Err.Number; Err.Description: Err.Clear
c.Interior.Nothing2 = 3
Debug.Print 13; Err.Number; Err.Description: Err.Clear
Debug.Print c.Font.Bold
Debug.Print 14; Err.Number; Err.Description: Err.Clear
Debug.Print c.Interior.Color
Debug.Print 15; Err.Number; Err.Description: Err.Clear
c.ColorScaleCriteria(1).FormatColor.Color = 1
Debug.Print 16; Err.Number; Err.Description: Err.Clear
c.Rank = "x"
Debug.Print 17; Err.Number; Err.Description: Err.Clear
c.AboveBelow = 4
Debug.Print 18; Err.Number; Err.Description: Err.Clear
c.AboveBelow = -1
Debug.Print 19; Err.Number; Err.Description: Err.Clear
c.SetLastPriority
Debug.Print 20; Err.Number; Err.Description: Err.Clear
Range("C2:C5").FormatConditions(2).Delete
Debug.Print 21; Err.Number; Err.Description: Err.Clear
Range("C2:C5").FormatConditions.Item(0).Delete
Debug.Print 22; Err.Number; Err.Description: Err.Clear
Range("C2:C5").FormatConditions.Nothing2
Debug.Print 23; Err.Number; Err.Description: Err.Clear
Range("C2:C5").FormatConditions = 3
Debug.Print 24; Err.Number; Err.Description: Err.Clear
Set c = Range("D2:D5").FormatConditions.AddColorScale(2)
c.ColorScaleCriteria(3).FormatColor.Color = 1
Debug.Print 25; Err.Number; Err.Description: Err.Clear
c.ColorScaleCriteria(0).FormatColor.Color = 1
Debug.Print 26; Err.Number; Err.Description: Err.Clear
c.ColorScaleCriteria(2).FormatColor.Nothing2 = 1
Debug.Print 27; Err.Number; Err.Description: Err.Clear
c.ColorScaleCriteria(2).Nothing2
Debug.Print 28; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_ofFile()
On Error Resume Next
With Sheets("Other").Range("B2:B3").FormatConditions
Debug.Print 1; .Count
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
.Item(1).Font.Bold = False
Debug.Print 2; Err.Number; Err.Description: Err.Clear
.Add xlErrorsCondition
Debug.Print 3; .Count
If Err.Number Then Debug.Print 3; Err.Number; Err.Description: Err.Clear
.Item(2).Font.Bold = False
.Item(1).Font.Bold = False
Debug.Print 4; Err.Number; Err.Description: Err.Clear
.Delete
Debug.Print 5; .Count
If Err.Number Then Debug.Print 5; Err.Number; Err.Description: Err.Clear
End With
Debug.Print 6; Sheets("Other").Range("C2").FormatConditions.Count
If Err.Number Then Debug.Print 6; Err.Number; Err.Description: Err.Clear
Debug.Print 7; Sheets("Other").Range("G9").FormatConditions.Count
If Err.Number Then Debug.Print 7; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_deleted()
Dim c As FormatCondition
Set c = Range("C2").FormatConditions.Add(xlBlanksCondition)
c.Font.Bold = True
c.Delete
Range("D2").FormatConditions.Add xlNoBlanksCondition
Range("D2").FormatConditions(1).Font.Bold = True
Range("E2").FormatConditions.Add(xlErrorsCondition).Font.Bold = True
Debug.Print Range("C2").FormatConditions.Count, Range("D2").FormatConditions.Count, Range("C2:E2").FormatConditions.Count
Range("A1").Value = "after"
Range("D2").FormatConditions(1).Interior.Color = vbYellow
End Sub

Sub T_names()
Dim c As Object
Set c = Range("C2").FormatConditions
Debug.Print TypeName(c), TypeOf c Is FormatConditions
Set c = c.Add(xlBlanksCondition)
Debug.Print TypeName(c), TypeOf c Is FormatCondition, TypeOf c Is Top10, TypeName(c.Font), TypeName(c.Interior)
End Sub
