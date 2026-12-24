Sub E()
    If Err.Number <> 0 Then Debug.Print Err.Number; Err.Description
    Err.Clear
End Sub

Sub Shown(Title)
    Dim r As Long, s As String
    For r = 2 To 10
        If Not Rows(r).Hidden Then s = s & " " & r
    Next
    Debug.Print Title & ":" & s
End Sub

Sub T_in_place()
    Range("H1:I1").Value = Array("Name", "Units")
    Range("H2").Value = "p"
    Range("A1:F10").AdvancedFilter xlFilterInPlace, Range("H1:I2")
    Shown "begins"
    Debug.Print ActiveSheet.FilterMode, ActiveSheet.AutoFilterMode
    Range("I2").Value = ">4"
    Range("H3").Value = "figs"
    Range("A1:F10").AdvancedFilter xlFilterInPlace, Range("H1:I3")
    Shown "and, or"
    Range("H2:I3").ClearContents
    Range("H2").Value = "'=pears"
    Range("A1").AdvancedFilter xlFilterInPlace, Range("H1:H2")
    Shown "just"
    Range("H2").Value = "<>*s"
    Range("A1").AdvancedFilter xlFilterInPlace, Range("H1:H2")
    Shown "not"
    ActiveSheet.ShowAllData
    Shown "all"
    Debug.Print ActiveSheet.FilterMode
End Sub

Sub T_unique_in_place()
    Range("B1:B10").AdvancedFilter xlFilterInPlace, , , True
    Shown "unique"
End Sub

Sub T_copy()
    Range("H1").Value = "City"
    Range("H2").Value = "Rome"
    Range("A1:F10").AdvancedFilter xlFilterCopy, Range("H1:H2"), Range("J1"), False
    Range("J20:K20").Value = Array("day", "Name")
    Range("J25").Value = "old"
    Range("A1:F10").AdvancedFilter xlFilterCopy, Range("H1:H2"), Range("J20:K20"), True
    Range("A1:F10").AdvancedFilter xlFilterCopy, , Sheets("More").Range("A1")
    Debug.Print Sheets("More").UsedRange.Address, Sheets("More").Range("E2").NumberFormat, Sheets("More").Range("F2").Formula
End Sub

Sub T_formula()
    Range("H2").Formula = "=C2>AVERAGE($C$2:$C$10)"
    Range("A1:F10").AdvancedFilter xlFilterInPlace, Range("H1:H2")
    Shown "formula"
    Range("H1").Value = "Any"
    Range("H2").Formula = "=LEFT(B2,1)=""O"""
    Range("A1:F10").AdvancedFilter xlFilterInPlace, Range("H1:H2")
    Shown "text"
End Sub

Sub T_empty_criteria()
    Range("H1").Value = "City"
    Range("A1:F10").AdvancedFilter xlFilterInPlace, Range("H1:H2")
    Shown "empty"
    Range("H1").Value = "Day"
    Range("H2").Value = ">=2/1/2024"
    Range("A1:F10").AdvancedFilter xlFilterInPlace, Range("H1:H2")
    Shown "days"
End Sub

Sub T_refusals()
    On Error Resume Next
    Range("H1").Value = "Nope"
    Range("H2").Value = "x"
    Range("A1:F10").AdvancedFilter xlFilterInPlace, Range("H1:H2")
    E
    Range("A1:F10").AdvancedFilter xlFilterInPlace, Range("H1")
    E
    Range("A1:F10").AdvancedFilter xlFilterCopy
    E
    Range("A1:F10").AdvancedFilter xlFilterCopy, , Range("H1")
    E
    Range("A1:F10").AdvancedFilter xlFilterCopy, , Cells(1, Columns.Count)
    E
End Sub
