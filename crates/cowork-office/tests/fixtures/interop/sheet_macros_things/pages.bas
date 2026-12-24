' What a macro can do with these, and what it hears when it cannot.

Sub T_recorded()
Application.PrintCommunication = False
With ActiveSheet.PageSetup
.PrintTitleRows = "$1:$2"
.PrintTitleColumns = "$A:$A"
End With
Application.PrintCommunication = True
ActiveSheet.PageSetup.PrintArea = "$A$1:$E$5"
Application.PrintCommunication = False
With ActiveSheet.PageSetup
.LeftHeader = "Left"
.CenterHeader = "&P / &N"
.RightHeader = ""
.LeftFooter = ""
.CenterFooter = "&F"
.RightFooter = ""
.LeftMargin = Application.InchesToPoints(0.5)
.RightMargin = Application.InchesToPoints(0.25)
.TopMargin = Application.InchesToPoints(1)
.BottomMargin = Application.InchesToPoints(1)
.HeaderMargin = Application.InchesToPoints(0.3)
.FooterMargin = Application.InchesToPoints(0.4)
.PrintHeadings = True
.PrintGridlines = False
.PrintComments = xlPrintNoComments
.PrintQuality = 600
.CenterHorizontally = True
.CenterVertically = True
.Orientation = xlLandscape
.Draft = False
.PaperSize = xlPaperB5
.FirstPageNumber = xlAutomatic
.Order = xlOverThenDown
.BlackAndWhite = True
.Zoom = False
.FitToPagesWide = 1
.FitToPagesTall = False
.PrintErrors = xlPrintErrorsDisplayed
.OddAndEvenPagesHeaderFooter = False
.DifferentFirstPageHeaderFooter = False
.ScaleWithDocHeaderFooter = True
.AlignMarginsHeaderFooter = True
.EvenPage.LeftHeader.Text = ""
.FirstPage.RightFooter.Text = ""
End With
Application.PrintCommunication = True
Debug.Print ActiveSheet.PageSetup.LeftMargin, ActiveSheet.PageSetup.PrintTitleRows, ActiveSheet.PageSetup.Zoom
Sheets("Other").PageSetup.FitToPagesWide = 1
Sheets("Other").PageSetup.Zoom = 80
Debug.Print Sheets("Other").PageSetup.Zoom
End Sub

Sub T_members()
With Sheets("Other").PageSetup
Debug.Print .LeftHeader; "|"; .CenterHeader; "|"; .RightHeader; "|"; .LeftFooter; "|"; .CenterFooter; "|"; .RightFooter
Debug.Print .LeftMargin; .RightMargin; .TopMargin; .BottomMargin; .HeaderMargin; .FooterMargin
Debug.Print .Orientation; .PaperSize; .Zoom; .FitToPagesWide; .FitToPagesTall; .Order; .FirstPageNumber
Debug.Print .PrintGridlines; .PrintHeadings; .CenterHorizontally; .CenterVertically; .BlackAndWhite; .Draft
Debug.Print .PrintComments; .PrintErrors; .PrintNotes; .OddAndEvenPagesHeaderFooter; .DifferentFirstPageHeaderFooter; .ScaleWithDocHeaderFooter; .AlignMarginsHeaderFooter
Debug.Print .PrintArea; "|"; .PrintTitleRows; "|"; .PrintTitleColumns; "|"; .Parent.Name; "|"; TypeName(.EvenPage); TypeName(.EvenPage.LeftHeader); .EvenPage.LeftHeader.Text; "|"; TypeName(ActiveSheet.PageSetup)
.CenterHeader = "&A && more"
.RightFooter = "R"
Debug.Print .LeftHeader; "|"; .CenterHeader; "|"; .RightHeader; "|"; .CenterFooter; "|"; .RightFooter
.FirstPageNumber = 5
.Zoom = False
Debug.Print .Zoom; .FitToPagesWide; .FitToPagesTall; .FirstPageNumber
.FitToPagesTall = 3
.FitToPagesWide = False
Debug.Print .Zoom; .FitToPagesWide; .FitToPagesTall
.Zoom = 120
Debug.Print .Zoom; .FitToPagesWide; .FitToPagesTall
.PrintArea = ""
.PrintTitleRows = ""
Debug.Print .PrintArea; "|"; .PrintTitleRows; "|"; .PrintTitleColumns
.PrintTitleColumns = "$B:$C"
.PrintArea = "$A$1:$B$2,$D$1:$E$2"
Debug.Print .PrintArea; "|"; .PrintTitleRows; "|"; .PrintTitleColumns
End With
End Sub

Sub T_refusals()
On Error Resume Next
With ActiveSheet.PageSetup
.PaperSize = 77
Debug.Print 1; Err.Number; Err.Description: Err.Clear
.LeftMargin = -1
Debug.Print 2; Err.Number; Err.Description: Err.Clear
.LeftMargin = 1441
Debug.Print 3; Err.Number; Err.Description: Err.Clear
.LeftMargin = 1440
Debug.Print 4; Err.Number; Err.Description: Err.Clear
.LeftMargin = "x"
Debug.Print 5; Err.Number; Err.Description: Err.Clear
.Nothing2 = 1
Debug.Print 6; Err.Number; Err.Description: Err.Clear
.Nothing2
Debug.Print 7; Err.Number; Err.Description: Err.Clear
.LeftHeaderPicture.Filename = "a.png"
Debug.Print 8; Err.Number; Err.Description: Err.Clear
.CenterFooterPicture.Filename = "a.png"
Debug.Print 9; Err.Number; Err.Description: Err.Clear
.EvenPage.LeftHeader.Text = "x"
Debug.Print 10; Err.Number; Err.Description: Err.Clear
.FirstPage.Nothing2
Debug.Print 11; Err.Number; Err.Description: Err.Clear
.FirstPage.Nothing2 = ""
Debug.Print 12; Err.Number; Err.Description: Err.Clear
.OddAndEvenPagesHeaderFooter = True
Debug.Print 13; Err.Number; Err.Description: Err.Clear
.FitToPagesWide = -3
Debug.Print 14; Err.Number; Err.Description: Err.Clear
Debug.Print 15; .FitToPagesWide
If Err.Number Then Debug.Print 15; Err.Number; Err.Description: Err.Clear
.Orientation = "x"
Debug.Print 16; Err.Number; Err.Description: Err.Clear
.FirstPageNumber = -7
Debug.Print 17; Err.Number; Err.Description: Err.Clear
Debug.Print 18; .FirstPageNumber
If Err.Number Then Debug.Print 18; Err.Number; Err.Description: Err.Clear
End With
End Sub

Sub T_failingArea()
ActiveSheet.PageSetup.PrintArea = "nonsense"
Debug.Print ActiveSheet.PageSetup.PrintArea
End Sub

Sub T_failingZoom()
ActiveSheet.PageSetup.Zoom = 1000
Debug.Print ActiveSheet.PageSetup.Zoom
End Sub

Sub T_twoSheets()
Sheets("Data").PageSetup.Orientation = xlLandscape
Sheets("Other").PageSetup.Orientation = xlPortrait
Sheets("Data").PageSetup.Draft = True
Range("A1").Value = 1
Sheets("Data").PageSetup.LeftMargin = 36
Sheets("Data").PageSetup.RightMargin = 50.4
Debug.Print Sheets("Data").PageSetup.RightMargin
Sheets("Data").PageSetup.LeftHeader = "a"
Sheets("Data").PageSetup.RightHeader = "b&"
Sheets("Data").PageSetup.LeftHeader = "a"
End Sub

Sub T_breaks()
On Error Resume Next
ActiveWindow.SelectedSheets.HPageBreaks.Add Before:=ActiveCell.Offset(9, 0)
ActiveSheet.HPageBreaks.Add Range("A20")
ActiveSheet.VPageBreaks.Add Range("D1")
Rows(30).PageBreak = xlPageBreakManual
Debug.Print 1; ActiveSheet.HPageBreaks.Count, ActiveSheet.HPageBreaks(1).Location.Address, ActiveSheet.HPageBreaks(1).Type, ActiveSheet.HPageBreaks(1).Extent, TypeName(ActiveSheet.HPageBreaks), TypeName(ActiveSheet.VPageBreaks(1))
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
ActiveSheet.HPageBreaks(2).Delete
Set ActiveSheet.VPageBreaks(1).Location = Range("F1")
Debug.Print 2; ActiveSheet.VPageBreaks.Item(1).Location.Address, Rows(30).PageBreak, Rows(31).PageBreak, Columns(6).PageBreak, ActiveSheet.VPageBreaks(1).Parent.Name
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
ActiveSheet.HPageBreaks(5).Delete
Debug.Print 3; Err.Number; Err.Description: Err.Clear
ActiveSheet.HPageBreaks(0).Delete
Debug.Print 4; Err.Number; Err.Description: Err.Clear
ActiveSheet.HPageBreaks.Add
Debug.Print 5; Err.Number; Err.Description: Err.Clear
ActiveSheet.HPageBreaks.Add 5
Debug.Print 6; Err.Number; Err.Description: Err.Clear
ActiveSheet.HPageBreaks.Add Range("A1")
Debug.Print 7; Err.Number; Err.Description: Err.Clear
ActiveSheet.HPageBreaks.Nothing2
Debug.Print 8; Err.Number; Err.Description: Err.Clear
ActiveSheet.HPageBreaks(1).Nothing2
Debug.Print 9; Err.Number; Err.Description: Err.Clear
ActiveSheet.HPageBreaks(1).Nothing2 = 1
Debug.Print 10; Err.Number; Err.Description: Err.Clear
ActiveSheet.HPageBreaks(1).Type = xlPageBreakNone
Debug.Print 11; Err.Number; Err.Description: Err.Clear
Rows(30).PageBreak = xlPageBreakNone
Debug.Print 12; Err.Number; Err.Description: Err.Clear
Rows(30).PageBreak = 12
Debug.Print 13; Err.Number; Err.Description: Err.Clear
Range("C4").PageBreak = xlPageBreakManual
Debug.Print 14; Err.Number; Err.Description: Err.Clear
Debug.Print 15; ActiveSheet.HPageBreaks.Count, ActiveSheet.VPageBreaks.Count
If Err.Number Then Debug.Print 15; Err.Number; Err.Description: Err.Clear
Worksheets("Other").VPageBreaks.Add Worksheets("Other").Range("C1")
Debug.Print 16; Worksheets("Other").VPageBreaks.Count, Worksheets("Other").HPageBreaks.Count
If Err.Number Then Debug.Print 16; Err.Number; Err.Description: Err.Clear
Dim b As Object
For Each b In Worksheets("Other").HPageBreaks
Debug.Print 17; b.Location.Address
If Err.Number Then Debug.Print 17; Err.Number; Err.Description: Err.Clear
Next
Set b = Worksheets("Other").HPageBreaks(1)
Worksheets("Other").ResetAllPageBreaks
Debug.Print 18; Worksheets("Other").VPageBreaks.Count, Worksheets("Other").HPageBreaks.Count
If Err.Number Then Debug.Print 18; Err.Number; Err.Description: Err.Clear
b.Delete
Debug.Print 19; Err.Number; Err.Description: Err.Clear
End Sub
