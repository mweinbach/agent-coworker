Sub E()
    If Err.Number <> 0 Then Debug.Print Err.Number; Err.Description
    Err.Clear
End Sub

Sub T_goals()
    Range("H1").Value = 1
    Range("H2").Formula = "=H1*3-12"
    Debug.Print Range("H2").GoalSeek(0, Range("H1")), Range("H1").Value
    Range("H3").Formula = "=H1^3"
    Debug.Print Range("H3").GoalSeek(Goal:=27, ChangingCell:=Range("H1")), Round(Range("H1").Value, 3)
    Range("H4").Formula = "=H1^2+1"
    Debug.Print Range("H4").GoalSeek(0, Range("H1"))
    Range("H5").Formula = "=LN(H6)"
    Range("H6").Value = 5
    Debug.Print Range("H5").GoalSeek(1, Range("H6")), Round(Range("H6").Value, 2)
    Range("I2").Formula = "=I1*2"
    Debug.Print Range("I2").GoalSeek(9, Range("I1")), Range("I1").Value
    Range("J2").Formula = "=""a""&J1"
    Debug.Print Range("J2").GoalSeek(9, Range("J1")), Range("J1").Value = ""
End Sub

Sub T_goal_refusals()
    On Error Resume Next
    Range("H1").GoalSeek 1, Range("H2")
    E
    Range("F2").GoalSeek 1, Range("F3")
    E
    Range("F2:F3").GoalSeek 1, Range("C2")
    E
    Range("F2").GoalSeek 1, Range("A2")
    E
    Range("F2").GoalSeek 1, "C2"
    E
End Sub

Sub T_series()
    Range("H1").Value = 2
    Range("H1:H5").DataSeries
    Range("I1").Value = 2
    Range("I1:I5").DataSeries xlColumns, xlGrowth, , 3
    Range("J1").Value = 10
    Range("J1:J9").DataSeries xlColumns, xlLinear, , -3, 2
    Range("H11").Value = 1
    Range("H11:L11").DataSeries xlRows, xlLinear, , 0.5
    Range("H12").Value = 1
    Range("H12").DataSeries xlRows, xlGrowth, Step:=2, Stop:=20
    Range("K1").Value = "x"
    Range("K1:K4").DataSeries
    Range("L1:M1").Value = Array(1, 5)
    Range("L1:M4").DataSeries xlColumns
End Sub

Sub T_days()
    Dim u, c As Long
    c = 8
    For Each u In Array(xlDay, xlWeekday, xlMonth, xlYear)
        Cells(1, c).Value = DateSerial(2024, 1, 31)
        Range(Cells(1, c), Cells(4, c)).DataSeries xlColumns, xlChronological, u, 1
        Debug.Print Cells(2, c).Text, Cells(3, c).Text, Cells(4, c).Text
        c = c + 1
    Next
    Range("N1").Value = DateSerial(2024, 1, 1)
    Range("N1").DataSeries xlColumns, xlChronological, xlMonth, 3, "12/31/2024"
    Range("O1").Value = DateSerial(2024, 1, 1)
    Range("O1").DataSeries xlColumns, xlChronological, xlDay, 7, DateSerial(2024, 2, 1)
    Debug.Print Range("N1").End(xlDown).Address, Range("O1").End(xlDown).Address
End Sub

Sub T_filled()
    Range("H1").Value = "Jan"
    Range("I1").Value = DateSerial(2024, 1, 1)
    Range("H1:I4").DataSeries xlColumns, xlAutoFill
    On Error Resume Next
    Range("H1:H5").DataSeries Trend:=True
    E
    Cells.DataSeries
    E
End Sub

Sub T_split_at_signs()
    Range("H1").Value = "a,b;c"
    Range("H2").Value = "1,""x,y"",3"
    Range("H3").Value = "2024-01-02,,TRUE"
    Range("H5").Value = 12.5
    Range("H1:H5").TextToColumns Destination:=Range("J1"), DataType:=xlDelimited, Comma:=True
    Range("H1:H5").TextToColumns Range("N1"), xlDelimited, , , , True, True
    Range("H6").Value = "a  b   c"
    Range("H6").TextToColumns Range("J6"), xlDelimited, , True, , , , True
    Range("H7").Value = "a|b|c"
    Range("H7").TextToColumns DataType:=xlDelimited, Other:=True, OtherChar:="|"
    Range("H8").Value = "'x,y',z"
    Range("H8").TextToColumns Range("J8"), , xlTextQualifierSingleQuote, Comma:=True
End Sub

Sub T_split_with_kinds()
    Range("H1").Value = "007,31.12.2024,skip,5-"
    Range("H1").TextToColumns Range("J1"), xlDelimited, Comma:=True, FieldInfo:=Array(Array(1, xlTextFormat), Array(2, xlDMYFormat), Array(3, xlSkipColumn), Array(4, xlGeneralFormat))
    Range("H2").Value = "1.234,5;12"
    Range("H2").TextToColumns Range("J2"), xlDelimited, Semicolon:=True, DecimalSeparator:=",", ThousandsSeparator:="."
    Range("H3").Value = "12/31/24 20241231 241231"
    Range("H3").TextToColumns Range("J3"), xlDelimited, Space:=True, FieldInfo:=Array(xlMDYFormat, xlYMDFormat, xlYMDFormat)
    Range("H4").Value = "9-,x-"
    Range("H4").TextToColumns Range("J4"), xlDelimited, Comma:=True, TrailingMinusNumbers:=False
End Sub

Sub T_split_at_places()
    Range("H1").Value = "AB 123 xyz"
    Range("H2").Value = "C"
    Range("H1:H2").TextToColumns Range("J1"), xlFixedWidth, FieldInfo:=Array(Array(0, 1), Array(3, 2), Array(7, 1))
End Sub

Sub T_split_refusals()
    On Error Resume Next
    Range("A1:B2").TextToColumns Range("J1"), xlDelimited, Comma:=True
    E
    Range("A1").TextToColumns Range("J1"), xlFixedWidth
    E
    Range("A1").TextToColumns Range("J1"), xlFixedWidth, FieldInfo:=Array(Array(5, 1), Array(0, 1))
    E
    Range("A1").TextToColumns Range("J1"), xlDelimited, FieldInfo:=Array(Array(1, 2, 3))
    E
    Range("A1").TextToColumns Range("J1"), xlDelimited, FieldInfo:=Array(Array(-1, 1))
    E
End Sub
