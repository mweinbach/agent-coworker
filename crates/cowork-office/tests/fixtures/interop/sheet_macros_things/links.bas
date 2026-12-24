' What a macro can do with these, and what it hears when it cannot.

Sub T_added()
On Error Resume Next
Range("A2").Select
ActiveSheet.Hyperlinks.Add Anchor:=Selection, Address:="", SubAddress:="Other!B3", ScreenTip:="Go there", TextToDisplay:="Pears!"
ActiveSheet.Hyperlinks.Add Range("A3"), "https://example.com/a", "part"
ActiveSheet.Hyperlinks.Add Range("B2:B3"), "mailto:a@example.com"
Debug.Print 1; ActiveSheet.Hyperlinks.Count, Range("A3").Hyperlinks(1).Address, Range("A3").Hyperlinks(1).SubAddress, Range("A2").Hyperlinks(1).ScreenTip
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
Range("A3").Hyperlinks(1).TextToDisplay = "Page"
Debug.Print 2; ActiveSheet.Hyperlinks("Page").Range.Address, Range("A1:B3").Hyperlinks.Count, Range("B3").Hyperlinks(1).Range.Address
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
Range("A3").Hyperlinks(1).Address = "https://example.org/b"
Range("A3").Hyperlinks(1).SubAddress = ""
Range("A3").Hyperlinks(1).ScreenTip = "Tip"
Debug.Print 3; Range("A3").Hyperlinks(1).Address, Range("A3").Hyperlinks(1).SubAddress, Range("A3").Hyperlinks(1).ScreenTip, Range("A3").Hyperlinks(1).Name, Range("A3").Hyperlinks(1).Type
If Err.Number Then Debug.Print 3; Err.Number; Err.Description: Err.Clear
Range("A2").Hyperlinks(1).Follow
Debug.Print 4; ActiveSheet.Name, Selection.Address
If Err.Number Then Debug.Print 4; Err.Number; Err.Description: Err.Clear
Sheets("Data").Range("A3").Hyperlinks(1).Follow
Debug.Print 5; Err.Number; Err.Description: Err.Clear
Sheets("Data").Range("A3").Hyperlinks(1).AddToFavorites
Debug.Print 6; Err.Number; Err.Description: Err.Clear
Sheets("Data").Range("A3").Hyperlinks(1).CreateNewDocument "a", True, False
Debug.Print 7; Err.Number; Err.Description: Err.Clear
ActiveWorkbook.FollowHyperlink "https://example.com"
Debug.Print 8; Err.Number; Err.Description: Err.Clear
Sheets("Data").Range("A3").Hyperlinks.Delete
Debug.Print 9; Sheets("Data").Hyperlinks.Count
If Err.Number Then Debug.Print 9; Err.Number; Err.Description: Err.Clear
Sheets("Data").Range("A2").Hyperlinks(1).Delete
Debug.Print 10; Sheets("Data").Hyperlinks.Count
If Err.Number Then Debug.Print 10; Err.Number; Err.Description: Err.Clear
Sheets("Data").Range("B2").ClearHyperlinks
Debug.Print 11; Sheets("Data").Hyperlinks.Count
If Err.Number Then Debug.Print 11; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_refusals()
On Error Resume Next
ActiveSheet.Hyperlinks(1).Delete
Debug.Print 1; Err.Number; Err.Description: Err.Clear
ActiveSheet.Hyperlinks("x").Delete
Debug.Print 2; Err.Number; Err.Description: Err.Clear
ActiveSheet.Hyperlinks.Add "A1", "https://example.com"
Debug.Print 3; Err.Number; Err.Description: Err.Clear
ActiveSheet.Hyperlinks.Add ActiveSheet, "https://example.com"
Debug.Print 4; Err.Number; Err.Description: Err.Clear
ActiveSheet.Hyperlinks.Add Range("A1"), "javascript:alert(1)"
Debug.Print 5; Err.Number; Err.Description: Err.Clear
ActiveSheet.Hyperlinks.Add Range("A1"), "file:///etc/passwd"
Debug.Print 6; Err.Number; Err.Description: Err.Clear
ActiveSheet.Hyperlinks.Add Range("A1"), ""
Debug.Print 7; Err.Number; Err.Description: Err.Clear
ActiveSheet.Hyperlinks.Add Range("A1"), "", "Nowhere!A1"
Debug.Print 8; Err.Number; Err.Description: Err.Clear
ActiveSheet.Hyperlinks.Nothing2
Debug.Print 9; Err.Number; Err.Description: Err.Clear
ActiveSheet.Hyperlinks = 1
Debug.Print 10; Err.Number; Err.Description: Err.Clear
ActiveSheet.Hyperlinks.Add Range("A1"), "", "Other!A1"
Range("A1").Hyperlinks(1).Nothing2
Debug.Print 11; Err.Number; Err.Description: Err.Clear
Range("A1").Hyperlinks(1).Nothing2 = 1
Debug.Print 12; Err.Number; Err.Description: Err.Clear
Range("A1").Hyperlinks(2).Delete
Debug.Print 13; Err.Number; Err.Description: Err.Clear
Range("A1").Hyperlinks(-1).Delete
Debug.Print 14; Err.Number; Err.Description: Err.Clear
Dim h As Object
Set h = Range("A1").Hyperlinks(1)
h.Delete
h.Address = "x"
Debug.Print 15; Err.Number; Err.Description: Err.Clear
Debug.Print h.Range.Address
Debug.Print 16; Err.Number; Err.Description: Err.Clear
Debug.Print Range("A1").Hyperlinks(1).Address
Debug.Print 17; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_ofFile()
Dim h As Hyperlink
For Each h In Sheets("Other").Hyperlinks
Debug.Print h.Range.Address, h.Address, h.SubAddress, h.ScreenTip, h.TextToDisplay, TypeName(h), h.Parent.Name
Next
Debug.Print Sheets("Other").Range("G2").Hyperlinks(1) Is Sheets("Other").Range("G3").Hyperlinks(1), TypeName(Sheets("Other").Hyperlinks), Sheets("Other").Hyperlinks.Parent.Name
Sheets("Other").Range("G2").Hyperlinks(1).Follow
Debug.Print ActiveSheet.Name, Selection.Address
Sheets("Other").Range("G2").Hyperlinks(1).ScreenTip = "new"
Sheets("Other").Hyperlinks.Delete
Debug.Print Sheets("Other").Hyperlinks.Count
End Sub
