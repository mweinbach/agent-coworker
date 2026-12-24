' What a macro can do with these, and what it hears when it cannot.

Sub T_groups()
On Error Resume Next
Rows("2:3").Group
Rows("2").Group
Columns("B:C").Group
Debug.Print 1; Rows(2).OutlineLevel, Rows(3).OutlineLevel, Rows(4).OutlineLevel, Columns(2).OutlineLevel, Columns(4).OutlineLevel
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
Debug.Print 2; IsNull(Rows("2:4").OutlineLevel), Range("A2").OutlineLevel
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
Rows(4).ShowDetail = False
Debug.Print 3; Rows(4).ShowDetail, Rows(2).Hidden, Rows(3).Hidden, Rows(4).Hidden, Rows(3).ShowDetail
If Err.Number Then Debug.Print 3; Err.Number; Err.Description: Err.Clear
Rows(4).ShowDetail = True
Debug.Print 4; Rows(2).Hidden, Rows(4).ShowDetail
If Err.Number Then Debug.Print 4; Err.Number; Err.Description: Err.Clear
Columns(4).ShowDetail = False
Debug.Print 5; Columns(2).Hidden, Columns("D").ShowDetail
If Err.Number Then Debug.Print 5; Err.Number; Err.Description: Err.Clear
Rows("2:3").Ungroup
Debug.Print 6; Rows(2).OutlineLevel, Rows(3).OutlineLevel
If Err.Number Then Debug.Print 6; Err.Number; Err.Description: Err.Clear
Rows(3).Ungroup
Debug.Print 7; Err.Number; Err.Description: Err.Clear
Rows(9).ShowDetail = False
Debug.Print 8; Err.Number; Err.Description: Err.Clear
Debug.Print 9; Rows(9).ShowDetail
If Err.Number Then Debug.Print 9; Err.Number; Err.Description: Err.Clear
Range("B2:C3").Group
Debug.Print 10; Rows(2).OutlineLevel
If Err.Number Then Debug.Print 10; Err.Number; Err.Description: Err.Clear
Range("B2").EntireColumn.Ungroup
Debug.Print 11; Columns(2).OutlineLevel, Columns(3).OutlineLevel
If Err.Number Then Debug.Print 11; Err.Number; Err.Description: Err.Clear
Cells.ClearOutline
Debug.Print 12; Rows(2).OutlineLevel, Columns(3).OutlineLevel
If Err.Number Then Debug.Print 12; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_levels()
On Error Resume Next
Dim i As Long
For i = 2 To 9
Rows(i).OutlineLevel = i - 1
Next
Debug.Print 1; Rows(9).OutlineLevel
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
Rows(9).Group
Debug.Print 2; Err.Number; Err.Description: Err.Clear
Rows(9).OutlineLevel = 9
Debug.Print 3; Err.Number; Err.Description: Err.Clear
Rows(9).OutlineLevel = 0
Debug.Print 4; Err.Number; Err.Description: Err.Clear
Rows(9).OutlineLevel = "x"
Debug.Print 5; Err.Number; Err.Description: Err.Clear
Range("A2:A9").Ungroup
Debug.Print 6; Rows(9).OutlineLevel, Rows(2).OutlineLevel
If Err.Number Then Debug.Print 6; Err.Number; Err.Description: Err.Clear
Rows("2:9").OutlineLevel = 1
Debug.Print 7; Rows(9).OutlineLevel
If Err.Number Then Debug.Print 7; Err.Number; Err.Description: Err.Clear
For i = 20 To 40
Rows(i).OutlineLevel = 2
Next
Columns("C:D").OutlineLevel = 3
Rows("50:60").Group
Rows("60:70").Group
Rows("50:55").ClearOutline
Range("A20:B25").ClearOutline
Rows("1:1048576").Group
Debug.Print 8; Err.Number; Err.Description: Err.Clear
Rows("5:1000005").Group
Debug.Print 9; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_show()
On Error Resume Next
Rows("2:3").Group
Rows("3").Group
Columns("B").Group
ActiveSheet.Outline.ShowLevels RowLevels:=1
Debug.Print 1; Rows(2).Hidden, Rows(3).Hidden, Columns(2).Hidden
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
ActiveSheet.Outline.ShowLevels 2, 1
Debug.Print 2; Rows(2).Hidden, Rows(3).Hidden, Columns(2).Hidden
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
ActiveSheet.Outline.ShowLevels 0, 0
ActiveSheet.Outline.ShowLevels 99
Debug.Print 3; Rows(3).Hidden
If Err.Number Then Debug.Print 3; Err.Number; Err.Description: Err.Clear
Debug.Print 4; ActiveSheet.Outline.SummaryRow, ActiveSheet.Outline.SummaryColumn, ActiveSheet.Outline.AutomaticStyles, TypeName(ActiveSheet.Outline)
If Err.Number Then Debug.Print 4; Err.Number; Err.Description: Err.Clear
ActiveSheet.Outline.SummaryRow = xlSummaryAbove
ActiveSheet.Outline.SummaryRow = xlSummaryAbove
ActiveSheet.Outline.SummaryColumn = xlSummaryOnLeft
ActiveSheet.Outline.AutomaticStyles = True
Debug.Print 5; ActiveSheet.Outline.SummaryRow, ActiveSheet.Outline.SummaryColumn
If Err.Number Then Debug.Print 5; Err.Number; Err.Description: Err.Clear
Rows(1).ShowDetail = False
Debug.Print 6; Rows(2).Hidden, Rows(1).ShowDetail
If Err.Number Then Debug.Print 6; Err.Number; Err.Description: Err.Clear
Rows("2:3").OutlineLevel = 1
Debug.Print 7; Rows(2).Hidden
If Err.Number Then Debug.Print 7; Err.Number; Err.Description: Err.Clear
ActiveSheet.Outline.Nothing2
Debug.Print 8; Err.Number; Err.Description: Err.Clear
ActiveSheet.Outline.Nothing2 = 2
Debug.Print 9; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_auto()
On Error Resume Next
Sheets("Data").Range("A1:C5").AutoOutline
Debug.Print 1; Err.Number; Err.Description: Err.Clear
Sheets("Data").Cells.AutoOutline
Debug.Print 2; Err.Number; Err.Description: Err.Clear
Sheets("Other").Range("A1").AutoOutline
Debug.Print 3; Err.Number; Err.Description: Err.Clear
Debug.Print 4; Sheets("Other").Rows(2).OutlineLevel, Sheets("Other").Rows(4).OutlineLevel, Sheets("Other").Columns(2).OutlineLevel, Sheets("Other").Columns(5).OutlineLevel
If Err.Number Then Debug.Print 4; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_autoAbove()
Range("A10").Formula = "=SUM(A11:A13)"
Range("A14").Formula = "=SUM(A15:A17)"
Range("B9").Formula = "=SUM(C9:D9)+SUM(Other!C9:D9)"
Range("A9:D20").AutoOutline
Debug.Print ActiveSheet.Outline.SummaryRow, ActiveSheet.Outline.SummaryColumn, Rows(11).OutlineLevel, Columns(3).OutlineLevel
End Sub

Sub T_hidden()
Rows("2:4").Group
Rows(5).ShowDetail = False
Rows("2:4").Ungroup
Debug.Print Rows(3).Hidden, Rows(3).OutlineLevel
End Sub
