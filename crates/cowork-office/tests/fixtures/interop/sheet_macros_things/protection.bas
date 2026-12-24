' What a macro can do with these, and what it hears when it cannot.

Sub T_sheets()
On Error Resume Next
Cells.Locked = True
Range("C2:C5").Locked = False
Range("E2").FormulaHidden = True
ActiveSheet.Protect Password:="Secret", DrawingObjects:=True, Contents:=True, Scenarios:=True, AllowFormattingCells:=True
Range("C2").Value = 40
Debug.Print 1; Err.Number; Err.Description: Err.Clear
Range("A1").Font.Bold = True
Debug.Print 2; Err.Number; Err.Description: Err.Clear
Debug.Print 3; ActiveSheet.ProtectContents, ActiveSheet.Protection.AllowFormattingCells, ActiveSheet.Protection.AllowSorting, ActiveSheet.ProtectDrawingObjects, ActiveSheet.ProtectScenarios, ActiveSheet.ProtectionMode
If Err.Number Then Debug.Print 3; Err.Number; Err.Description: Err.Clear
Range("A2").Value = "No"
Debug.Print 4; Err.Number; Err.Description: Err.Clear
ActiveSheet.Unprotect "secret"
Debug.Print 5; Err.Number; Err.Description: Err.Clear
ActiveSheet.Unprotect
Debug.Print 6; Err.Number; Err.Description: Err.Clear
ActiveSheet.Unprotect ""
Debug.Print 7; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protect
Debug.Print 8; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protect "other"
Debug.Print 9; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protect UserInterfaceOnly:=True
Debug.Print 10; Err.Number; Err.Description: Err.Clear
Range("A2").Value = "No"
Debug.Print 11; Err.Number; Err.Description: Err.Clear
Rows(2).Delete
Debug.Print 12; Err.Number; Err.Description: Err.Clear
ActiveSheet.Unprotect "Secret"
Debug.Print 13; Err.Number; Err.Description: Err.Clear
Range("A2").Value = "Yes"
Debug.Print 14; Err.Number; Err.Description: Err.Clear
Debug.Print 15; ActiveSheet.ProtectContents, ActiveSheet.ProtectDrawingObjects, ActiveSheet.Protection.AllowSorting
If Err.Number Then Debug.Print 15; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protect UserInterfaceOnly:=True
Range("A3").Value = "Mine"
Debug.Print 16; Err.Number; Err.Description: Err.Clear
Debug.Print 17; ActiveSheet.ProtectionMode, ActiveSheet.ProtectContents
If Err.Number Then Debug.Print 17; Err.Number; Err.Description: Err.Clear
ActiveSheet.Unprotect
Debug.Print 18; Err.Number; Err.Description: Err.Clear
ActiveSheet.Unprotect "anything"
Debug.Print 19; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_allowed()
On Error Resume Next
Dim p As Object
ActiveSheet.Protect "a", AllowFormattingCells:=True, AllowFormattingColumns:=True, AllowFormattingRows:=True, AllowInsertingColumns:=True, AllowInsertingRows:=True, AllowInsertingHyperlinks:=True, AllowDeletingColumns:=True, AllowDeletingRows:=True, AllowSorting:=True, AllowFiltering:=True, AllowUsingPivotTables:=True
Set p = ActiveSheet.Protection
Debug.Print 1; p.AllowFormattingCells, p.AllowFormattingColumns, p.AllowFormattingRows, p.AllowInsertingColumns, p.AllowInsertingRows, p.AllowInsertingHyperlinks
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
Debug.Print 2; p.AllowDeletingColumns, p.AllowDeletingRows, p.AllowSorting, p.AllowFiltering, p.AllowUsingPivotTables, TypeName(p), p.AllowEditRanges.Count
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
p.AllowSorting = False
Debug.Print 3; Err.Number; Err.Description: Err.Clear
p.Nothing2
Debug.Print 4; Err.Number; Err.Description: Err.Clear
Columns(2).ColumnWidth = 20
Debug.Print 5; Err.Number; Err.Description: Err.Clear
Rows(2).RowHeight = 20
Debug.Print 6; Err.Number; Err.Description: Err.Clear
Rows(2).Insert
Debug.Print 7; Err.Number; Err.Description: Err.Clear
Columns(2).Insert
Debug.Print 8; Err.Number; Err.Description: Err.Clear
ActiveSheet.Hyperlinks.Add Range("A9"), "https://example.com"
Debug.Print 9; Err.Number; Err.Description: Err.Clear
Range("A9").FormatConditions.Add xlBlanksCondition
Debug.Print 10; Err.Number; Err.Description: Err.Clear
Range("A9").Validation.Add xlValidateList, , , "a,b"
Debug.Print 11; Err.Number; Err.Description: Err.Clear
Range("A9").AddComment "x"
Debug.Print 12; Err.Number; Err.Description: Err.Clear
Rows(2).Group
Debug.Print 13; Err.Number; Err.Description: Err.Clear
ActiveSheet.PageSetup.Orientation = xlLandscape
Debug.Print 14; Err.Number; Err.Description: Err.Clear
ActiveSheet.HPageBreaks.Add Range("A9")
Debug.Print 15; Err.Number; Err.Description: Err.Clear
p.AllowEditRanges.Add "T", Range("A1")
Debug.Print 16; Err.Number; Err.Description: Err.Clear
ActiveSheet.Outline.ShowLevels 1
Debug.Print 17; Err.Number; Err.Description: Err.Clear
ActiveSheet.Outline.SummaryRow = xlSummaryAbove
Debug.Print 18; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_parts()
On Error Resume Next
ActiveSheet.Protect "a", False, True, False
Debug.Print 1; ActiveSheet.ProtectContents, ActiveSheet.ProtectDrawingObjects, ActiveSheet.ProtectScenarios
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
Range("A9").AddComment "x"
Debug.Print 2; Err.Number; Err.Description: Err.Clear
Range("A9").Comment.Text "y"
Debug.Print 3; Err.Number; Err.Description: Err.Clear
Range("A9").Comment.Shape.Width = 50
Debug.Print 4; Err.Number; Err.Description: Err.Clear
Range("A9").Comment.Delete
Debug.Print 5; Err.Number; Err.Description: Err.Clear
Range("A2").Value = 1
Debug.Print 6; Err.Number; Err.Description: Err.Clear
ActiveSheet.Unprotect "a"
ActiveSheet.Protect "a", True, False, True
Debug.Print 7; ActiveSheet.ProtectContents, ActiveSheet.ProtectDrawingObjects, ActiveSheet.ProtectScenarios
If Err.Number Then Debug.Print 7; Err.Number; Err.Description: Err.Clear
Range("A2").Value = 1
Debug.Print 8; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_passwords()
On Error Resume Next
ActiveSheet.Protect String(256, "x")
Debug.Print 1; Err.Number; Err.Description: Err.Clear
Debug.Print 2; ActiveSheet.ProtectContents
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protect 12.5
Debug.Print 3; Err.Number; Err.Description: Err.Clear
ActiveSheet.Unprotect "12.5"
Debug.Print 4; Err.Number; Err.Description: Err.Clear
ActiveSheet.Unprotect 12.5
Debug.Print 5; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protect ""
Debug.Print 6; Err.Number; Err.Description: Err.Clear
ActiveSheet.Unprotect "x"
Debug.Print 7; Err.Number; Err.Description: Err.Clear
ActiveWorkbook.Protect String(256, "x")
Debug.Print 8; Err.Number; Err.Description: Err.Clear
Debug.Print 9; ActiveWorkbook.ProtectStructure
If Err.Number Then Debug.Print 9; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_workbook()
On Error Resume Next
ActiveSheet.Protection.AllowEditRanges.Add Title:="Open", Range:=Range("A2:A5")
ActiveWorkbook.Protect Password:="abc", Structure:=True, Windows:=False
Sheets.Add
Debug.Print 1; Err.Number; Err.Description: Err.Clear
Debug.Print 2; ActiveWorkbook.ProtectStructure, ActiveWorkbook.ProtectWindows, Sheets.Count
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
Sheets("Other").Name = "New"
Debug.Print 3; Err.Number; Err.Description: Err.Clear
Sheets("Other").Delete
Debug.Print 4; Err.Number; Err.Description: Err.Clear
Sheets("Other").Move Sheets(1)
Debug.Print 5; Err.Number; Err.Description: Err.Clear
Sheets("Other").Copy Sheets(1)
Debug.Print 6; Err.Number; Err.Description: Err.Clear
Sheets("Other").Visible = False
Debug.Print 7; Err.Number; Err.Description: Err.Clear
ActiveWorkbook.Unprotect "ABC"
Debug.Print 8; Err.Number; Err.Description: Err.Clear
ActiveWorkbook.Unprotect
Debug.Print 9; Err.Number; Err.Description: Err.Clear
ActiveWorkbook.Protect "other"
Debug.Print 10; Err.Number; Err.Description: Err.Clear
ActiveWorkbook.Unprotect "abc"
Debug.Print 11; Err.Number; Err.Description: Err.Clear
Sheets("Other").Name = "New"
Debug.Print 12; Err.Number; Err.Description: Err.Clear
ActiveWorkbook.Protect
Sheets.Add
Debug.Print 13; Err.Number; Err.Description: Err.Clear
ActiveWorkbook.Unprotect "x"
Debug.Print 14; Err.Number; Err.Description: Err.Clear
Sheets.Add
Debug.Print 15; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protect
Range("A2").Value = "Open"
Debug.Print 16; Err.Number; Err.Description: Err.Clear
ActiveWorkbook.Protect Structure:=False
Debug.Print 17; ActiveWorkbook.ProtectStructure
If Err.Number Then Debug.Print 17; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_editRanges()
On Error Resume Next
Dim r As Object
Set r = ActiveSheet.Protection.AllowEditRanges.Add("First", Range("A2:A5"), "pw")
Debug.Print 1; r.Title, r.Range.Address, TypeName(r), TypeName(ActiveSheet.Protection.AllowEditRanges)
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
Set r = ActiveSheet.Protection.AllowEditRanges.Add("Second", Range("B2:B3,B5"))
ActiveSheet.Protection.AllowEditRanges.Add "second", Range("C2")
Debug.Print 2; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protection.AllowEditRanges.Add "", Range("C2")
Debug.Print 3; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protection.AllowEditRanges.Add "Third"
Debug.Print 4; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protection.AllowEditRanges.Add "Third", "C2"
Debug.Print 5; Err.Number; Err.Description: Err.Clear
Debug.Print 6; ActiveSheet.Protection.AllowEditRanges.Count, ActiveSheet.Protection.AllowEditRanges(2).Title, ActiveSheet.Protection.AllowEditRanges("first").Range.Address
If Err.Number Then Debug.Print 6; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protection.AllowEditRanges(9).Delete
Debug.Print 7; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protection.AllowEditRanges("x").Delete
Debug.Print 8; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protection.AllowEditRanges.Nothing2
Debug.Print 9; Err.Number; Err.Description: Err.Clear
r.Nothing2
Debug.Print 10; Err.Number; Err.Description: Err.Clear
r.Nothing2 = 1
Debug.Print 11; Err.Number; Err.Description: Err.Clear
r.ChangePassword "x"
Debug.Print 12; Err.Number; Err.Description: Err.Clear
r.Unprotect "x"
Debug.Print 13; Err.Number; Err.Description: Err.Clear
r.Users.Count
Debug.Print 14; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protect "Secret"
Range("A2").Value = 1
Debug.Print 15; Err.Number; Err.Description: Err.Clear
Range("B2").Value = 1
Debug.Print 16; Err.Number; Err.Description: Err.Clear
Range("B4").Value = 1
Debug.Print 17; Err.Number; Err.Description: Err.Clear
Range("B2:B3").Value = 1
Debug.Print 18; Err.Number; Err.Description: Err.Clear
r.Title = "Mine"
Debug.Print 19; Err.Number; Err.Description: Err.Clear
r.Range = Range("A1:Z9")
Debug.Print 20; Err.Number; Err.Description: Err.Clear
r.Delete
Debug.Print 21; Err.Number; Err.Description: Err.Clear
ActiveSheet.Unprotect "Secret"
r.Title = "Mine"
Debug.Print 22; ActiveSheet.Protection.AllowEditRanges(2).Title, r.Title
If Err.Number Then Debug.Print 22; Err.Number; Err.Description: Err.Clear
Set r.Range = Range("C2:C3")
Debug.Print 23; r.Range.Address
If Err.Number Then Debug.Print 23; Err.Number; Err.Description: Err.Clear
r.Delete
Debug.Print 24; ActiveSheet.Protection.AllowEditRanges.Count
If Err.Number Then Debug.Print 24; Err.Number; Err.Description: Err.Clear
r.Delete
Debug.Print 25; Err.Number; Err.Description: Err.Clear
Debug.Print r.Title
Debug.Print 26; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_ofFile()
On Error Resume Next
With Sheets("Locked")
Debug.Print 1; .ProtectContents, .ProtectDrawingObjects, .ProtectScenarios, .Protection.AllowFormattingColumns, .Protection.AllowSorting, .Protection.AllowFormattingCells
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
Debug.Print 2; .Protection.AllowEditRanges.Count, .Protection.AllowEditRanges(1).Title, .Protection.AllowEditRanges("Own").Range.Address
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
.Range("A1").Value = 1
Debug.Print 3; Err.Number; Err.Description: Err.Clear
.Range("A2").Value = 1
Debug.Print 4; Err.Number; Err.Description: Err.Clear
.Range("B2").Value = 1
Debug.Print 5; Err.Number; Err.Description: Err.Clear
.Range("C2").Value = 1
Debug.Print 6; Err.Number; Err.Description: Err.Clear
.Range("B2:C2").Value = 1
Debug.Print 7; Err.Number; Err.Description: Err.Clear
.Columns(1).ColumnWidth = 5
Debug.Print 8; Err.Number; Err.Description: Err.Clear
.Range("A1").Font.Bold = True
Debug.Print 9; Err.Number; Err.Description: Err.Clear
.Unprotect "wrong"
Debug.Print 10; Err.Number; Err.Description: Err.Clear
.Unprotect "own"
Debug.Print 11; Err.Number; Err.Description: Err.Clear
.Protection.AllowEditRanges("Own").Unprotect "own"
Debug.Print 12; Err.Number; Err.Description: Err.Clear
.Range("C2").Value = 1
Debug.Print 13; Err.Number; Err.Description: Err.Clear
.Copy After:=Sheets(1)
Debug.Print 14; Err.Number; Err.Description: Err.Clear
Debug.Print 15; ActiveSheet.Name, ActiveSheet.ProtectContents
If Err.Number Then Debug.Print 15; Err.Number; Err.Description: Err.Clear
ActiveSheet.Range("A2").Value = 1
Debug.Print 16; Err.Number; Err.Description: Err.Clear
ActiveSheet.Unprotect "wrong"
Debug.Print 17; Err.Number; Err.Description: Err.Clear
.Name = "Renamed"
Debug.Print 18; Err.Number; Err.Description: Err.Clear
Sheets("Renamed").Range("A2").Value = 1
Debug.Print 19; Err.Number; Err.Description: Err.Clear
Sheets("Renamed").Unprotect "Secret"
Debug.Print 20; Err.Number; Err.Description: Err.Clear
Sheets("Renamed").Range("A2").Value = 1
Debug.Print 21; Err.Number; Err.Description: Err.Clear
End With
End Sub

Sub T_oldPassword()
On Error Resume Next
With Sheets("Old")
.Range("A2").Value = 1
Debug.Print 1; Err.Number; Err.Description: Err.Clear
.Range("A2").Font.Bold = True
Debug.Print 2; Err.Number; Err.Description: Err.Clear
.Range("A2").AddComment "objects are free here"
Debug.Print 3; Err.Number; Err.Description: Err.Clear
.Unprotect "secret"
Debug.Print 4; Err.Number; Err.Description: Err.Clear
.Unprotect "Secret"
Debug.Print 5; Err.Number; Err.Description: Err.Clear
.Range("A2").Value = 1
Debug.Print 6; Err.Number; Err.Description: Err.Clear
End With
End Sub

Sub T_stopped()
Sheets("Locked").Unprotect "guess"
End Sub

Sub T_stoppedByOwn()
Sheets("Locked").Range("A2").ClearContents
End Sub

Sub T_refused()
On Error Resume Next
ActiveSheet.Protect "a"
Range("A1").Copy
Range("A2").ClearContents
Debug.Print 1; Err.Number; Err.Description: Err.Clear
Range("A2:B3").Font.Bold = True
Debug.Print 2; Err.Number; Err.Description: Err.Clear
Columns(2).ColumnWidth = 20
Debug.Print 3; Err.Number; Err.Description: Err.Clear
Rows(2).Hidden = True
Debug.Print 4; Err.Number; Err.Description: Err.Clear
Range("B9").FormulaR1C1 = "=RC[-1]"
Debug.Print 5; Err.Number; Err.Description: Err.Clear
Range("A2").Copy Range("A9")
Debug.Print 6; Err.Number; Err.Description: Err.Clear
Range("A2").AddComment "No"
Debug.Print 7; Err.Number; Err.Description: Err.Clear
Range("A2").ClearFormats
Debug.Print 8; Err.Number; Err.Description: Err.Clear
Rows(2).Group
Debug.Print 9; Err.Number; Err.Description: Err.Clear
Rows(2).OutlineLevel = 2
Debug.Print 10; Err.Number; Err.Description: Err.Clear
Range("A2:A3").Merge
Debug.Print 11; Err.Number; Err.Description: Err.Clear
Range("A9").PasteSpecial xlPasteFormats
Debug.Print 12; Err.Number; Err.Description: Err.Clear
Range("A1").Style = "Good"
Debug.Print 13; Err.Number; Err.Description: Err.Clear
Range("A2:A5").Replace "Pears", "x"
Debug.Print 14; Err.Number; Err.Description: Err.Clear
ActiveSheet.Hyperlinks.Add Range("A2"), "https://example.com"
Debug.Print 15; Err.Number; Err.Description: Err.Clear
Range("A2").Validation.Add xlValidateList, , , "a,b"
Debug.Print 16; Err.Number; Err.Description: Err.Clear
Range("A2").Validation.Delete
Debug.Print 17; Err.Number; Err.Description: Err.Clear
Range("A2").FormatConditions.Delete
Debug.Print 18; Err.Number; Err.Description: Err.Clear
Range("A2").FormatConditions.AddDatabar
Debug.Print 19; Err.Number; Err.Description: Err.Clear
Range("A2").NoteText "x"
Debug.Print 20; Err.Number; Err.Description: Err.Clear
Range("A2").Locked = False
Debug.Print 21; Err.Number; Err.Description: Err.Clear
Range("A2").FormulaHidden = True
Debug.Print 22; Err.Number; Err.Description: Err.Clear
Cells.Locked = False
Debug.Print 23; Err.Number; Err.Description: Err.Clear
ActiveSheet.Protection.AllowEditRanges.Add "All", Cells
Debug.Print 24; Err.Number; Err.Description: Err.Clear
Range("A2").Hyperlinks.Delete
Debug.Print 25; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_trusted()
On Error Resume Next
Sheets("Locked").Protect "Secret", UserInterfaceOnly:=True
Debug.Print 1; Sheets("Locked").ProtectionMode
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
Sheets("Locked").Range("A2").Value = 7
Debug.Print 2; Err.Number; Err.Description: Err.Clear
Sheets("Locked").Rows(3).Delete
Debug.Print 3; Err.Number; Err.Description: Err.Clear
Sheets("Locked").Range("A2").AddComment "x"
Debug.Print 4; Err.Number; Err.Description: Err.Clear
Sheets("Locked").Copy Sheets(1)
Debug.Print 5; Err.Number; Err.Description: Err.Clear
Debug.Print 6; ActiveSheet.ProtectionMode, ActiveSheet.ProtectContents
If Err.Number Then Debug.Print 6; Err.Number; Err.Description: Err.Clear
ActiveSheet.Range("A2").Value = 7
Debug.Print 7; Err.Number; Err.Description: Err.Clear
Sheets("Old").Range("A2").Value = 7
Debug.Print 8; Err.Number; Err.Description: Err.Clear
Sheets("Locked").Name = "Other name"
Sheets("Other name").Range("A3").Value = 7
Debug.Print 9; Err.Number; Err.Description: Err.Clear
Sheets("Other name").Protect "Secret"
Debug.Print 10; Sheets("Other name").ProtectionMode
If Err.Number Then Debug.Print 10; Err.Number; Err.Description: Err.Clear
Sheets("Other name").Range("A3").Value = 7
Debug.Print 11; Err.Number; Err.Description: Err.Clear
End Sub
