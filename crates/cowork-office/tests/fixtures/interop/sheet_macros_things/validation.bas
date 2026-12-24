' What a macro can do with these, and what it hears when it cannot.

Sub T_recorded()
Range("B2:B5").Select
With Selection.Validation
.Delete
.Add Type:=xlValidateList, AlertStyle:=xlValidAlertWarning, Operator:=xlBetween, Formula1:="Rome,Oslo, Bonn ,"
.IgnoreBlank = False
.InCellDropdown = False
.InputTitle = "City"
.ErrorTitle = "Unknown"
.InputMessage = "Choose a city"
.ErrorMessage = "This city is not in the list."
.ShowInput = True
.ShowError = False
.IMEMode = 0
End With
Debug.Print Range("B2").Validation.Type, Range("B2").Validation.Formula1
With Range("B3").Validation
Debug.Print .Type, .AlertStyle, .Formula1, .Formula2, .Operator, .InputTitle, .InputMessage, .ErrorTitle, .ErrorMessage
Debug.Print .IgnoreBlank, .InCellDropdown, .ShowInput, .ShowError, .IMEMode, .Parent.Address
End With
End Sub

Sub T_numbers()
On Error Resume Next
Range("C2:C5").Validation.Add xlValidateWholeNumber, , xlBetween, "1", "100"
Range("C2").Validation.ErrorMessage = "From 1 to 100"
Range("C2:C5").Validation.Modify Operator:=xlGreater, Formula1:="=$D$2"
Debug.Print 1; Range("C2").Validation.Operator, Range("C2").Validation.Formula1, Range("C5").Validation.ErrorMessage
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
Range("D2").Validation.Add xlValidateDecimal, 3, xlLess, 2.5
Debug.Print 2; Range("D2").Validation.AlertStyle, Range("D2").Validation.Formula1
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
Range("D3").Validation.Add xlValidateTextLength, xlValidAlertStop, xlNotBetween, 3, 5
Debug.Print 3; Range("D3").Validation.Type, Range("D3").Validation.Operator, Range("D3").Validation.Formula2
If Err.Number Then Debug.Print 3; Err.Number; Err.Description: Err.Clear
Range("D4").Validation.Add xlValidateCustom, Formula1:="=LEN(D4)>3"
Debug.Print 4; Range("D4").Validation.Type, Range("D4").Validation.Formula1
If Err.Number Then Debug.Print 4; Err.Number; Err.Description: Err.Clear
Range("D5").Validation.Add xlValidateInputOnly
Debug.Print 5; Range("D5").Validation.Type, Range("D5").Validation.Formula1
If Err.Number Then Debug.Print 5; Err.Number; Err.Description: Err.Clear
Range("E2").Validation.Add xlValidateWholeNumber, , xlEqual, "=Other!$B$1"
Debug.Print 6; Range("E2").Validation.Formula1
If Err.Number Then Debug.Print 6; Err.Number; Err.Description: Err.Clear
Range("E3").Validation.Add xlValidateWholeNumber, , xlEqual, "=Data!$B$1"
Debug.Print 7; Range("E3").Validation.Formula1
If Err.Number Then Debug.Print 7; Err.Number; Err.Description: Err.Clear
Range("E4").Validation.Add xlValidateList, , , "=$A$2:$A$5"
Debug.Print 8; Range("E4").Validation.Formula1
If Err.Number Then Debug.Print 8; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_dates()
Range("B2").Validation.Add Type:=xlValidateDate, Operator:=xlBetween, Formula1:="1/2/2024", Formula2:=DateSerial(2024, 12, 31)
Range("B3").Validation.Add xlValidateTime, , xlGreaterEqual, "9:30"
Range("B4").Validation.Add xlValidateDate, , xlGreater, "=TODAY()"
Range("B5").Validation.Add xlValidateDate, , xlGreater, 45000
Debug.Print Range("B2").Validation.Formula1, Range("B2").Validation.Formula2, Range("B3").Validation.Formula1
Debug.Print Range("B4").Validation.Formula1, Range("B5").Validation.Formula1
End Sub

Sub T_refusals()
On Error Resume Next
Debug.Print Range("A1").Validation.Type
Debug.Print 1; Err.Number; Err.Description: Err.Clear
Range("A1").Validation.InputTitle = "x"
Debug.Print 2; Err.Number; Err.Description: Err.Clear
Range("A1").Validation.Modify xlValidateList, , , "a"
Debug.Print 3; Err.Number; Err.Description: Err.Clear
Range("A1").Validation.Add 8
Debug.Print 4; Err.Number; Err.Description: Err.Clear
Range("A1").Validation.Add -1
Debug.Print 5; Err.Number; Err.Description: Err.Clear
Range("A1").Validation.Add xlValidateWholeNumber, 4, , 1, 2
Debug.Print 6; Err.Number; Err.Description: Err.Clear
Range("A1").Validation.Add xlValidateWholeNumber, 0, , 1, 2
Debug.Print 7; Err.Number; Err.Description: Err.Clear
Range("A1").Validation.Add xlValidateWholeNumber, , 9, 1, 2
Debug.Print 8; Err.Number; Err.Description: Err.Clear
Range("A1").Validation.Nothing2
Debug.Print 9; Err.Number; Err.Description: Err.Clear
Range("A1").Validation.Add xlValidateInputOnly
Range("A1").Validation.Nothing2
Debug.Print 10; Err.Number; Err.Description: Err.Clear
Range("A1").Validation.Nothing2 = 1
Debug.Print 11; Err.Number; Err.Description: Err.Clear
Range("A1").Validation.Type = 1
Debug.Print 12; Err.Number; Err.Description: Err.Clear
Range("A1").Validation.Delete
Debug.Print 13; Err.Number; Err.Description: Err.Clear
Range("A1").Validation.Delete
Debug.Print 14; Err.Number; Err.Description: Err.Clear
Debug.Print Range("A1").Validation.Type
Debug.Print 15; Err.Number; Err.Description: Err.Clear
Debug.Print TypeName(Range("A1").Validation), TypeOf Range("A1").Validation Is Validation
Debug.Print 16; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_failing()
Range("A1").Validation.Add xlValidateWholeNumber, , xlBetween
End Sub

Sub T_failingFormula()
Range("A1").Validation.Add xlValidateCustom, , , "=SUM("
End Sub

Sub T_ofFile()
With Sheets("Other").Range("H2").Validation
Debug.Print .Formula1, .InputTitle, .InputMessage, .ShowError
.ErrorTitle = "E"
.InputMessage = ""
End With
Debug.Print Sheets("Other").Range("H1").Validation.ErrorTitle, Sheets("Other").Range("H2").Validation.ErrorTitle, Sheets("Other").Range("H3").Validation.Formula1
With Sheets("Other").Range("I1").Validation
Debug.Print .Type, .Operator, .AlertStyle, .Formula1, .Formula2
.Modify Operator:=xlLess
Debug.Print .Type, .Operator, .AlertStyle, .Formula1
.Modify xlValidateDecimal, xlValidAlertInformation, xlGreater, "7"
Debug.Print .Type, .Operator, .AlertStyle, .Formula1, .Formula2
End With
End Sub

Sub T_several()
With Range("A2:A3,C2:C3").Validation
.Add xlValidateList, Formula1:="a,b"
.InputTitle = "both"
End With
Range("G1").Value = 1
Range("A2:A3,C2:C3").Validation.ErrorTitle = "later"
Debug.Print Range("C3").Validation.InputTitle, Range("C3").Validation.ErrorTitle, Range("A2").Validation.ErrorTitle
Range("C2").Validation.Delete
Debug.Print Range("C3").Validation.InputTitle
End Sub

Sub T_order()
Range("A2").Validation.Add xlValidateInputOnly
Range("A3").Validation.Add xlValidateInputOnly
Range("A2").Validation.InputTitle = "two"
Range("A3").Validation.InputTitle = "three"
Range("A3").Validation.InputMessage = "three"
End Sub
