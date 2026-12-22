Option Explicit

Private Const FIRST_ROW As Long = 2
Private Const VAT As Currency = 0.19

Private Enum Light
    Red = 1
    Green
    Yellow
End Enum

Private Type Student
    Name As String
    Points(1 To 3) As Double
    Average As Double
End Type

Private mTokens As Collection
Private mPosition As Long
Private mMoves As Long

' ---------------------------------------------------------------- lists

Public Sub CleanUpData()
    Dim ws As Worksheet, lastRow As Long, r As Long, c As Long
    Set ws = ThisWorkbook.Worksheets("Other")
    ws.Range("A1:C1").Value = Array("customer", "mail", "amount")
    ws.Range("A2:C2").Value = Array("  anna   SMITH ", "Anna@Example.COM", "'1,200.50")
    ws.Range("A4:C4").Value = Array("bob" & Chr(160) & "jones", " bob@example.com", "-")
    ws.Range("A5:C5").Value = Array("anna smith", "anna@example.com", "'1200.5")
    ws.Range("A6:C6").Value = Array("Cy" & vbTab & "Young", "cy@example.com", "'(35)")

    lastRow = ws.Cells(ws.Rows.Count, "A").End(xlUp).Row
    For r = lastRow To FIRST_ROW Step -1
        If Application.WorksheetFunction.CountA(ws.Rows(r)) = 0 Then
            ws.Rows(r).Delete
        End If
    Next r

    lastRow = ws.Cells(ws.Rows.Count, 1).End(xlUp).Row
    For r = FIRST_ROW To lastRow
        For c = 1 To 2
            ws.Cells(r, c).Value = CleanText(CStr(ws.Cells(r, c).Value), c = 1)
        Next c
        With ws.Cells(r, 3)
            If IsNumeric(.Value) And Len(.Value) > 0 Then
                .Value = CDbl(.Value)
                .NumberFormat = "#,##0.00"
            Else
                .ClearContents
            End If
        End With
    Next r
    RemoveRepeats ws, 2
    For c = 1 To 3
        ws.Cells(1, c).Value = StrConv(ws.Cells(1, c).Value, vbProperCase)
    Next c
End Sub

Private Function CleanText(ByVal text As String, Optional isName As Boolean = False) As String
    text = Replace(Replace(text, Chr(160), " "), vbTab, " ")
    Do While InStr(text, "  ") > 0
        text = Replace(text, "  ", " ")
    Loop
    text = Trim$(text)
    If isName Then text = StrConv(text, vbProperCase) Else text = LCase$(text)
    CleanText = text
End Function

Private Sub RemoveRepeats(ws As Worksheet, ByVal keyColumn As Long)
    Dim seen As Object, r As Long, key As String
    Set seen = CreateObject("Scripting.Dictionary")
    r = FIRST_ROW
    Do Until IsEmpty(ws.Cells(r, 1).Value)
        key = ws.Cells(r, keyColumn).Value
        If seen.Exists(key) Then
            ws.Rows(r).Delete Shift:=xlUp
        Else
            seen.Add key, r
            r = r + 1
        End If
    Loop
End Sub

Public Sub SplitByCity()
    Dim source As Worksheet, target As Worksheet, cell As Range, city As String
    Dim nextRow As Long
    Application.ScreenUpdating = False
    Set source = Sheets("Data")
    For Each cell In source.Range("B2", source.Cells(source.Rows.Count, "B").End(xlUp))
        city = cell.Value
        If Not SheetExists(city) Then
            Set target = Worksheets.Add(After:=Worksheets(Worksheets.Count))
            target.Name = city
            source.Rows(1).Copy Destination:=target.Rows(1)
        End If
        Set target = Worksheets(city)
        nextRow = target.Cells(target.Rows.Count, 1).End(xlUp).Row + 1
        target.Cells(nextRow, 1).Resize(1, 4).Value = cell.Offset(0, -1).Resize(1, 4).Value
    Next cell
    source.Activate
    Application.ScreenUpdating = True
End Sub

Private Function SheetExists(ByVal sheetName As String) As Boolean
    Dim ws As Worksheet
    On Error Resume Next
    Set ws = ThisWorkbook.Worksheets(sheetName)
    SheetExists = Not ws Is Nothing
    On Error GoTo 0
End Function

Public Sub ConsolidateSheets()
    Dim quarter As Integer, ws As Worksheet, summary As Worksheet, block As Variant, nextRow&
    For quarter = 1 To 3
        Set ws = Worksheets.Add(After:=Sheets(Sheets.Count))
        ws.Name = "Q" & quarter
        ws.Range("A1:B1").Value = Array("Item", "Sum")
        ws.Range("A2").Value = "x" & quarter: ws.Range("B2").Value = quarter * 10
        ws.Range("A3").Value = "y" & quarter: ws.Range("B3").Value = quarter * 100
    Next
    Set summary = Worksheets("Other")
    summary.Cells.Clear
    summary.Range("A1:C1").Value = Array("Sheet", "Item", "Sum")
    nextRow = 2
    For Each ws In ThisWorkbook.Worksheets
        If ws.Name Like "Q#" Then
            block = ws.Range("A1").CurrentRegion.Offset(1).Resize(ws.Range("A1").CurrentRegion.Rows.Count - 1).Value
            summary.Cells(nextRow, 1).Resize(UBound(block, 1)).Value = ws.Name
            summary.Cells(nextRow, 2).Resize(UBound(block, 1), UBound(block, 2)).Value = block
            nextRow = nextRow + UBound(block, 1)
        End If
    Next ws
    summary.Cells(nextRow, 1).Value = "Total"
    summary.Cells(nextRow, 3).Formula = "=SUM(C2:C" & nextRow - 1 & ")"
End Sub

Public Sub TotalsByCity()
    Dim totals As New Scripting.Dictionary, data, i As Long, key, out() As Variant
    data = Worksheets("Data").Range("A1").CurrentRegion.Value
    For i = 2 To UBound(data)
        totals(data(i, 2)) = totals(data(i, 2)) + data(i, 3) * data(i, 4)
    Next i
    ReDim out(0 To totals.Count, 0 To 1)
    out(0, 0) = "City": out(0, 1) = "Total"
    i = 0
    For Each key In totals.Keys
        i = i + 1
        out(i, 0) = key
        out(i, 1) = totals(key)
    Next key
    With Worksheets("Other").Range("A1").Resize(UBound(out, 1) + 1, 2)
        .Value = out
        .Columns(2).NumberFormat = "0.00"
        .Rows(1).Font.Bold = True
    End With
End Sub

Public Sub UniqueNames()
    Dim found As New Collection, words, word As Variant, i As Long, text As String
    words = Array("Rome", "Oslo", "rome", "Bonn", "OSLO", "Rome")
    On Error Resume Next
    For Each word In words
        found.Add Item:=word, Key:=CStr(word)
        If Err.Number = 457 Then i = i + 1: Err.Clear
    Next word
    On Error GoTo 0
    For Each word In found
        text = text & IIf(Len(text), ", ", vbNullString) & word
    Next
    Debug.Print text; " without"; i
End Sub

Public Sub CompareLists()
    Dim a, b, inA As Object, inB As Object, x, both$, onlyA$, onlyB$
    a = Split("ant bee cow dog"): b = Split("cow dog eel")
    Set inA = ToSet(a): Set inB = ToSet(b)
    For Each x In inA.Keys()
        Select Case inB.Exists(x)
            Case True: both = both & x & " "
            Case Else: onlyA = onlyA & x & " "
        End Select
    Next
    For Each x In inB
        If Not inA.Exists(x) Then onlyB = onlyB & x & " "
    Next
    Debug.Print RTrim(both); "|"; RTrim(onlyA); "|"; RTrim(onlyB)
End Sub

Private Function ToSet(items) As Object
    Dim i As Long
    Set ToSet = CreateObject("Scripting.Dictionary")
    ToSet.CompareMode = 1
    For i = LBound(items) To UBound(items)
        If Not ToSet.Exists(items(i)) Then ToSet.Add items(i), Empty
    Next i
End Function

Public Sub UnpivotMonths()
    Dim ws As Worksheet, wide, tall(), r&, c&, n&
    Set ws = Worksheets("Other")
    ws.[A1:D1] = Array("Item", "Jan", "Feb", "Mar")
    ws.[A2:D2] = Array("Pens", 5, Empty, 7)
    ws.[A3:D3] = Array("Ink", 1, 2, 3)
    wide = ws.UsedRange.Value2
    ReDim tall(1 To 3, 1 To 1)
    For r = 2 To UBound(wide, 1)
        For c = 2 To UBound(wide, 2)
            If Not IsEmpty(wide(r, c)) Then
                n = n + 1
                If n > UBound(tall, 2) Then ReDim Preserve tall(1 To 3, 1 To n * 2)
                tall(1, n) = wide(r, 1): tall(2, n) = wide(1, c): tall(3, n) = wide(r, c)
            End If
    Next c, r
    ReDim Preserve tall(1 To 3, 1 To n)
    ws.Cells.ClearContents
    ws.Range("A1").Resize(n, 3).Value = Application.WorksheetFunction.Transpose(tall)
End Sub

Public Sub MarkRome()
    Dim hit As Range, first As String, count As Integer
    With Worksheets("Data").Columns("B")
        Set hit = .Find(What:="Rome", LookIn:=xlValues, LookAt:=xlWhole)
        If Not hit Is Nothing Then
            first = hit.Address
            Do
                hit.Interior.Color = RGB(255, 255, 0)
                count = count + 1
                Set hit = .FindNext(hit)
            Loop While hit.Address <> first
        End If
    End With
    Debug.Print count; first
End Sub

' ---------------------------------------------------------------- numbers and papers

Public Sub NumberInvoices()
    Dim ws As Worksheet, last As String, n As Long, r As Long
    Set ws = Worksheets("Other")
    ws.Range("A1").Value = "INV-2024-0098"
    For r = 1 To 3
        last = ws.Cells(ws.Rows.Count, "A").End(xlUp).Value
        n = CLng(Right$(last, 4)) + 1
        ws.Range("A" & r + 1).Value = Left$(last, InStrRev(last, "-")) & Format$(n, "0000")
        ws.Range("B" & r + 1).Value = DateSerial(2024, 1, 31 + r)
        ws.Range("B" & r + 1).NumberFormat = "yyyy-mm-dd"
    Next r
End Sub

Public Sub PriceWithTax()
    Dim net As Currency, tax As Currency, gross As Currency, i As Integer
    For i = 1 To 3
        net = Choose(i, 19.99, 0.05, 1234.565)
        tax = Round(net * VAT, 2)
        gross = net + tax
        Debug.Print Format(net, "0.00##"); " + "; Format(tax, "0.00"); " = "; FormatCurrency(gross)
    Next
End Sub

Public Sub LoanSchedule()
    Dim ws As Worksheet: Set ws = Worksheets("Other")
    Dim balance As Double, rate As Double, months As Integer, m As Integer
    Dim interest As Double, principal As Double
    balance = 1200: rate = 0.12 / 12: months = 4
    ws.Range("A1:D1") = Array("Month", "Interest", "Principal", "Balance")
    For m = 1 To months
        interest = -IPmt(rate, m, months, 1200)
        principal = -PPmt(rate, m, months, 1200)
        balance = balance - principal
        ws.Cells(m + 1, 1).Resize(, 4) = Array(m, Round(interest, 2), Round(principal, 2), Abs(Round(balance, 2)))
    Next m
    Debug.Print Format(-Pmt(rate, months, 1200), "Fixed")
End Sub

Public Sub WriteAmounts()
    Dim amount As Variant
    For Each amount In Array(0, 13, 85, 100, 342, 1015, 1000000, 987654321.07)
        Debug.Print AmountInWords(CDbl(amount))
    Next
End Sub

Private Function AmountInWords(ByVal amount As Double) As String
    Dim whole As Double, cents As Long, groups, place As Integer, part As Long, text As String
    groups = Array("", " Thousand", " Million")
    whole = Fix(amount): cents = CLng((amount - whole) * 100)
    If whole = 0 Then text = "Zero"
    Do While whole > 0
        part = whole - Int(whole / 1000) * 1000
        If part > 0 Then text = BelowThousand(part) & groups(place) & IIf(text = "", "", " ") & text
        whole = Int(whole / 1000)
        place = place + 1
    Loop
    AmountInWords = text & " Dollars" & IIf(cents > 0, " and " & Format(cents, "00") & "/100", "")
End Function

Private Function BelowThousand(ByVal n As Long) As String
    Static small As Variant, tens As Variant
    If IsEmpty(small) Then
        small = Split("Zero One Two Three Four Five Six Seven Eight Nine Ten Eleven Twelve " & _
                      "Thirteen Fourteen Fifteen Sixteen Seventeen Eighteen Nineteen")
        tens = Split(",,Twenty,Thirty,Forty,Fifty,Sixty,Seventy,Eighty,Ninety", ",")
    End If
    Select Case n
        Case Is >= 100
            BelowThousand = small(n \ 100) & " Hundred"
            If n Mod 100 <> 0 Then BelowThousand = BelowThousand & " " & BelowThousand(n Mod 100)
        Case 20 To 99
            BelowThousand = tens(n \ 10)
            If n Mod 10 Then BelowThousand = BelowThousand & "-" & small(n Mod 10)
        Case Else
            BelowThousand = small(n)
    End Select
End Function

Public Sub RomanYears()
    Dim year
    For Each year In Array(4, 1999, 2024)
        Debug.Print ToRoman(year); FromRoman(ToRoman(year));
    Next
    Debug.Print
End Sub

Private Function ToRoman(ByVal n As Long) As String
    Dim values, signs, i As Integer
    values = Array(1000, 900, 500, 400, 100, 90, 50, 40, 10, 9, 5, 4, 1)
    signs = Array("M", "CM", "D", "CD", "C", "XC", "L", "XL", "X", "IX", "V", "IV", "I")
    For i = LBound(values) To UBound(values)
        While n >= values(i)
            ToRoman = ToRoman & signs(i)
            n = n - values(i)
        Wend
    Next i
End Function

Private Function FromRoman(text As String) As Long
    Dim i As Long, value As Long, before As Long
    For i = Len(text) To 1 Step -1
        value = Switch(Mid$(text, i, 1) = "M", 1000, Mid$(text, i, 1) = "D", 500, _
                       Mid$(text, i, 1) = "C", 100, Mid$(text, i, 1) = "L", 50, _
                       Mid$(text, i, 1) = "X", 10, Mid$(text, i, 1) = "V", 5, True, 1)
        If value < before Then FromRoman = FromRoman - value Else FromRoman = FromRoman + value
        before = value
    Next
End Function

' ---------------------------------------------------------------- calendars

Public Sub MonthCalendar()
    Dim ws As Worksheet, day1 As Date, d As Date, row As Long, col As Long
    Set ws = Worksheets("Other")
    day1 = DateSerial(2024, 2, 1)
    ws.Range("A1").Value = Format(day1, "mmmm yyyy")
    For col = 1 To 7
        ws.Cells(2, col).Value = WeekdayName(col, True, vbMonday)
    Next col
    row = 3
    For d = day1 To DateAdd("m", 1, day1) - 1
        col = Weekday(d, vbMonday)
        ws.Cells(row, col).Value = Day(d)
        If col = 7 Then row = row + 1
    Next d
    ws.Range("A2:G2").Font.Bold = True
    ws.Range("F:G").Font.Color = vbRed
End Sub

Public Sub WorkingDays()
    Dim holidays As Variant, start As Date, finish As Date, n As Long, d As Date
    holidays = Array(#5/1/2024#, #5/9/2024#, #5/20/2024#)
    start = #5/1/2024#: finish = #5/31/2024#
    For d = start To finish
        Select Case Weekday(d)
            Case vbSaturday, vbSunday
            Case Else
                If IsError(Application.Match(CLng(d), ToNumbers(holidays), 0)) Then n = n + 1
        End Select
    Next d
    Debug.Print n; AgeAt(#2/29/2000#, #2/28/2024#); AgeAt(#2/29/2000#, #2/29/2024#)
End Sub

Private Function ToNumbers(ByVal dates As Variant) As Variant
    Dim i As Long
    For i = LBound(dates) To UBound(dates)
        dates(i) = CLng(dates(i))
    Next i
    ToNumbers = dates
End Function

Private Function AgeAt(born As Date, onDay As Date) As Integer
    AgeAt = DateDiff("yyyy", born, onDay)
    If DateSerial(Year(onDay), Month(born), Day(born)) > onDay Then AgeAt = AgeAt - 1
End Function

' ---------------------------------------------------------------- sorting and searching

Public Sub SortUnits()
    Dim data As Variant, i As Long, j As Long, k As Long, swap As Variant, swapped As Boolean
    data = Worksheets("Data").Range("A2:C5").Value
    For i = UBound(data, 1) - 1 To LBound(data, 1) Step -1
        swapped = False
        For j = LBound(data, 1) To i
            If data(j, 3) < data(j + 1, 3) Then
                For k = 1 To 3
                    swap = data(j, k): data(j, k) = data(j + 1, k): data(j + 1, k) = swap
                Next k
                swapped = True
            End If
        Next j
        If Not swapped Then Exit For
    Next i
    Worksheets("Other").Range("A1:C4").Value = data
End Sub

Public Sub SortManyNumbers()
    Dim numbers() As Long, i As Long, seed As Long
    ReDim numbers(1 To 2000)
    seed = 17
    For i = 1 To 2000
        seed = (seed * 1103& + 12345) Mod 65521
        numbers(i) = seed
    Next i
    QuickSort numbers, LBound(numbers), UBound(numbers)
    For i = 2 To UBound(numbers)
        If numbers(i - 1) > numbers(i) Then Debug.Print "wrong at"; i: Exit Sub
    Next
    Debug.Print "sorted"; BinarySearch(numbers, numbers(1500)) = 1500; BinarySearch(numbers, -5)
End Sub

Private Sub QuickSort(ByRef list() As Long, ByVal low As Long, ByVal high As Long)
    Dim pivot As Long, i As Long, j As Long, temp As Long
    i = low: j = high
    pivot = list((low + high) \ 2)
    Do While i <= j
        Do While list(i) < pivot: i = i + 1: Loop
        Do While list(j) > pivot: j = j - 1: Loop
        If i <= j Then
            temp = list(i): list(i) = list(j): list(j) = temp
            i = i + 1: j = j - 1
        End If
    Loop
    If low < j Then Call QuickSort(list, low, j)
    If i < high Then Call QuickSort(list, i, high)
End Sub

Private Function BinarySearch(list() As Long, ByVal wanted As Long) As Long
    Dim low As Long, high As Long, middle As Long
    low = LBound(list): high = UBound(list)
    Do While low < high
        middle = (low + high) \ 2
        If list(middle) < wanted Then low = middle + 1 Else high = middle
    Loop
    BinarySearch = IIf(list(low) = wanted, low, -1)
    Do While BinarySearch > 0
        If list(low) <> wanted Then Exit Do
        BinarySearch = low
        If low = UBound(list) Then Exit Do
        low = low + 1
        If list(low) <> wanted Then Exit Do
    Loop
End Function

Public Sub Recursion()
    Hanoi 5, "A", "B", "C"
    Debug.Print mMoves; Factorial(20); Fibonacci(60); Gcd(1071, 462); Permutations("abc")
End Sub

Private Sub Hanoi(n As Integer, source$, target$, spare$)
    If n = 0 Then Exit Sub
    Hanoi n - 1, source, spare, target
    mMoves = mMoves + 1
    Hanoi n - 1, spare, target, source
End Sub

Private Function Factorial(ByVal n As Variant) As Variant
    If n <= 1 Then Factorial = CDec(1) Else Factorial = n * Factorial(n - 1)
End Function

Private Function Fibonacci(n As Long) As Currency
    Static known As Object
    If known Is Nothing Then Set known = CreateObject("Scripting.Dictionary")
    If n < 2 Then
        Fibonacci = n
    ElseIf known.Exists(n) Then
        Fibonacci = known(n)
    Else
        Fibonacci = Fibonacci(n - 1) + Fibonacci(n - 2)
        known(n) = Fibonacci
    End If
End Function

Private Function Gcd(ByVal a As Long, ByVal b As Long) As Long
    If b = 0 Then Gcd = a Else Gcd = Gcd(b, a Mod b)
End Function

Private Function Permutations(rest As String, Optional done As String) As String
    Dim i As Integer
    If Len(rest) = 0 Then Permutations = done & " ": Exit Function
    For i = 1 To Len(rest)
        Permutations = Permutations & Permutations(Left(rest, i - 1) & Mid(rest, i + 1), done & Mid(rest, i, 1))
    Next i
End Function

Public Sub Primes()
    Const Limit = 100
    Dim isOut(2 To Limit) As Boolean, i%, j%, text$
    For i = 2 To Sqr(Limit)
        If Not isOut(i) Then
            For j = i * i To Limit Step i
                isOut(j) = True
            Next j
        End If
    Next i
    For i = 2 To Limit
        If Not isOut(i) Then text = text & " " & i
    Next
    Debug.Print Mid$(text, 2)
End Sub

Public Sub MultiplyMatrices()
    Dim a(1 To 2, 1 To 3) As Double, b(1 To 3, 1 To 2) As Double, c() As Double
    Dim i As Long, j As Long
    For i = 1 To 2: For j = 1 To 3: a(i, j) = i * j: b(j, i) = i + j: Next j: Next i
    c = Product(a, b)
    Worksheets("Other").Range("B2").Resize(UBound(c, 1), UBound(c, 2)) = c
End Sub

Private Function Product(x() As Double, y() As Double) As Double()
    Dim out() As Double, i&, j&, k&
    If UBound(x, 2) <> UBound(y, 1) Then Err.Raise 5, "Product", "Sizes do not fit"
    ReDim out(LBound(x, 1) To UBound(x, 1), LBound(y, 2) To UBound(y, 2))
    For i = LBound(x, 1) To UBound(x, 1)
        For j = LBound(y, 2) To UBound(y, 2)
            For k = LBound(x, 2) To UBound(x, 2)
                out(i, j) = out(i, j) + x(i, k) * y(k, j)
    Next k, j, i
    Product = out
End Function

' ---------------------------------------------------------------- text

Public Sub ParseSettings()
    Dim text As String, part As Variant, at As Long, settings As Object, key
    text = "name = Box ; size=10x20x30;; color = 'dark; blue' ;flag"
    Set settings = CreateObject("Scripting.Dictionary")
    For Each part In SplitOutside(text, ";", "'")
        at = InStr(part, "=")
        If at > 0 Then
            settings(Trim(Left(part, at - 1))) = Replace(Trim(Mid(part, at + 1)), "'", "")
        ElseIf Trim(part) <> "" Then
            settings(Trim(part)) = True
        End If
    Next part
    For Each key In settings
        Debug.Print key & ":" & settings(key) & ",";
    Next
    Debug.Print Val(Split(settings("size"), "x")(1)) * 2
End Sub

Private Function SplitOutside(text As String, mark As String, quote As String) As Collection
    Dim i As Long, letter As String * 1, isInside As Boolean, current As String
    Set SplitOutside = New Collection
    For i = 1 To Len(text)
        letter = Mid$(text, i, 1)
        If letter = quote Then isInside = Not isInside
        If letter = mark And Not isInside Then
            SplitOutside.Add current
            current = ""
        Else
            current = current & letter
        End If
    Next i
    SplitOutside.Add current
End Function

Public Sub FindContacts()
    Dim re As Object, hit As Object, text As String
    text = "Ann (ann@shop.example, 555-0100), Bob: bob.b@mail.example / 555-0199."
    Set re = CreateObject("VBScript.RegExp")
    With re
        .Global = True
        .IgnoreCase = True
        .Pattern = "([a-z.]+)@([a-z]+\.[a-z]+)"
    End With
    For Each hit In re.Execute(text)
        Debug.Print hit.SubMatches(0) & " at " & hit.SubMatches(1) & " (" & hit.FirstIndex & ")"
    Next hit
    re.Pattern = "(\d{3})-(\d{4})"
    Debug.Print re.Replace(text, "$1 $2")
End Sub

Public Sub SecretText()
    Dim secret As String
    secret = Shift("Hello, World!", 3)
    Debug.Print secret; " "; Shift(secret, -3); " "; IsCardNumber("4539 1488 0343 6467"); IsCardNumber("8273 1232 7352 0569")
    Debug.Print StrReverse("abc"); Distance("kitten", "sitting"); ToBinary(37); WorksheetFunction.Bin2Dec(ToBinary(37))
End Sub

Private Function Shift(text As String, by As Integer) As String
    Dim i As Long, code As Integer, base As Integer
    For i = 1 To Len(text)
        code = Asc(Mid(text, i, 1))
        Select Case Chr(code)
            Case "A" To "Z": base = Asc("A")
            Case "a" To "z": base = Asc("a")
            Case Else: base = 0
        End Select
        If base > 0 Then code = (code - base + by + 26) Mod 26 + base
        Shift = Shift & Chr(code)
    Next i
End Function

Private Function IsCardNumber(ByVal digits As String) As Boolean
    Dim i As Long, n As Long, sum As Long, isSecond As Boolean
    digits = Replace(digits, " ", "")
    If Not digits Like String(Len(digits), "#") Then Exit Function
    For i = Len(digits) To 1 Step -1
        n = CLng(Mid(digits, i, 1))
        If isSecond Then n = n * 2: If n > 9 Then n = n - 9
        sum = sum + n
        isSecond = Not isSecond
    Next
    IsCardNumber = sum Mod 10 = 0
End Function

Private Function Distance(a As String, b As String) As Long
    Dim d() As Long, i As Long, j As Long, cost As Long
    ReDim d(Len(a), Len(b))
    For i = 0 To Len(a): d(i, 0) = i: Next
    For j = 0 To Len(b): d(0, j) = j: Next
    For i = 1 To Len(a)
        For j = 1 To Len(b)
            cost = IIf(Mid$(a, i, 1) = Mid$(b, j, 1), 0, 1)
            d(i, j) = WorksheetFunction.Min(d(i - 1, j) + 1, d(i, j - 1) + 1, d(i - 1, j - 1) + cost)
        Next
    Next
    Distance = d(Len(a), Len(b))
End Function

Private Function ToBinary(ByVal n As Long) As String
    Do
        ToBinary = (n And 1) & ToBinary
        n = n \ 2
    Loop Until n = 0
End Function

' ---------------------------------------------------------------- machines with states

Public Sub TrafficLight()
    Dim state As Light, tick As Integer, text As String
    state = Red
    For tick = 1 To 7
        text = text & Left$(LightName(state), 1)
        Select Case state
            Case Light.Red: If tick Mod 2 = 0 Then state = Green
            Case Light.Green: state = Yellow
            Case Else: state = Light.Red
        End Select
    Next tick
    Debug.Print text; state
End Sub

Private Property Get LightName(ByVal which As Light) As String
    LightName = Array("Red", "Green", "Yellow")(which - 1)
End Property

Public Sub ReadCsv()
    Dim lines, line, field, row As Long, col As Long
    lines = Split("id,name,note" & vbCrLf & "1,""Smith, Ann"",""said """"hi""""""" & vbCrLf & "2,Bob,", vbCrLf)
    For Each line In lines
        row = row + 1: col = 0
        For Each field In CsvFields(line)
            col = col + 1
            Worksheets("Other").Cells(row, col).Value = field
        Next field
    Next line
End Sub

Private Function CsvFields(ByVal line As String) As Collection
    Const Plain = 0, Quoted = 1, Closing = 2
    Dim state As Integer, i As Long, c As String, field As String, fields As New Collection
    For i = 1 To Len(line)
        c = Mid$(line, i, 1)
        If state = Quoted Then
            If c = """" Then state = Closing Else field = field & c
        ElseIf c = """" Then
            If state = Closing Then field = field & c
            state = Quoted
        ElseIf c = "," Then
            fields.Add field: field = "": state = Plain
        Else
            field = field & c
        End If
    Next i
    fields.Add field
    Set CsvFields = fields
End Function

Public Sub Calculator()
    Dim formula
    For Each formula In Array("1+2*3", "(1+2)*3", "-4 ^ 2 / 8", "2*(3-(4-10))/3", "7 / 0", "2 + )")
        Debug.Print formula & " = " & Evaluated(CStr(formula))
    Next formula
End Sub

Private Function Evaluated(formula As String) As String
    On Error GoTo Failed
    Set mTokens = Tokens(formula)
    mPosition = 1
    Evaluated = CStr(ReadSum())
    If mPosition <= mTokens.Count Then Err.Raise vbObjectError + 513, , "Unexpected " & mTokens(mPosition)
    Exit Function
Failed:
    Evaluated = "error: " & Err.Description
End Function

Private Function Tokens(formula As String) As Collection
    Dim i As Long, c As String, number As String
    Set Tokens = New Collection
    For i = 1 To Len(formula) + 1
        c = Mid$(formula & " ", i, 1)
        If c Like "[0-9.]" Then
            number = number & c
        Else
            If number <> "" Then Tokens.Add Val(number): number = ""
            If c <> " " Then Tokens.Add c
        End If
    Next i
End Function

Private Function Peek() As Variant
    If mPosition <= mTokens.Count Then Peek = mTokens(mPosition) Else Peek = ""
End Function

Private Function Take() As Variant
    Take = Peek()
    mPosition = mPosition + 1
End Function

Private Function ReadSum() As Double
    ReadSum = ReadProduct()
    Do While Peek() = "+" Or Peek() = "-"
        If Take() = "+" Then ReadSum = ReadSum + ReadProduct() Else ReadSum = ReadSum - ReadProduct()
    Loop
End Function

Private Function ReadProduct() As Double
    ReadProduct = ReadPower()
    Do While Peek() = "*" Or Peek() = "/"
        If Take() = "*" Then
            ReadProduct = ReadProduct * ReadPower()
        Else
            ReadProduct = ReadProduct / ReadPower()
        End If
    Loop
End Function

Private Function ReadPower() As Double
    If Peek() = "-" Then Take: ReadPower = -ReadPower(): Exit Function
    ReadPower = ReadValue()
    If Peek() = "^" Then Take: ReadPower = ReadPower ^ ReadPower()
End Function

Private Function ReadValue() As Double
    Dim token: token = Take()
    If VarType(token) = vbDouble Then
        ReadValue = token
    ElseIf token = "(" Then
        ReadValue = ReadSum()
        If Take() <> ")" Then Err.Raise vbObjectError + 514, , "A ) is missing"
    Else
        Err.Raise vbObjectError + 515, , "Unexpected " & token
    End If
End Function

Public Sub ReadJson()
    Dim text As String, at As Long, root As Object, item
    text = "{""name"": ""Box"", ""sizes"": [1, 2.5, -3e2], ""open"": true, ""parts"": [{""id"": 7}, {""id"": 8}], ""none"": null}"
    at = 1
    Set root = JsonValue(text, at)
    Debug.Print root("name"); root("sizes").Count; root("sizes")(3); root("open"); IsNull(root("none"))
    For Each item In root("parts")
        Debug.Print item("id");
    Next
    Debug.Print TypeName(root("parts"))
End Sub

Private Function JsonValue(text As String, at As Long) As Variant
    Dim list As Collection, map As Object, key As String, start As Long
    SkipSpaces text, at
    Select Case Mid$(text, at, 1)
        Case "{"
            Set map = CreateObject("Scripting.Dictionary")
            at = at + 1: SkipSpaces text, at
            Do Until Mid$(text, at, 1) = "}"
                key = JsonValue(text, at)
                SkipSpaces text, at: at = at + 1
                map.Add key, JsonValue(text, at)
                SkipSpaces text, at
                If Mid$(text, at, 1) = "," Then at = at + 1
            Loop
            at = at + 1
            Set JsonValue = map
        Case "["
            Set list = New Collection
            at = at + 1: SkipSpaces text, at
            Do Until Mid$(text, at, 1) = "]"
                list.Add JsonValue(text, at)
                SkipSpaces text, at
                If Mid$(text, at, 1) = "," Then at = at + 1
            Loop
            at = at + 1
            Set JsonValue = list
        Case """"
            start = at + 1
            at = InStr(start, text, """") + 1
            JsonValue = Mid$(text, start, at - start - 1)
        Case "t": at = at + 4: JsonValue = True
        Case "f": at = at + 5: JsonValue = False
        Case "n": at = at + 4: JsonValue = Null
        Case Else
            start = at
            Do While Mid$(text, at, 1) Like "[-+0-9.eE]": at = at + 1: Loop
            If at = start Then Err.Raise 5, "JsonValue", "Bad JSON at " & at
            JsonValue = Val(Mid$(text, start, at - start))
    End Select
End Function

Private Sub SkipSpaces(text As String, at As Long)
    Do While Mid$(text, at, 1) = " ": at = at + 1: Loop
End Sub

' ---------------------------------------------------------------- records, classes, reports

Public Sub GradeBook()
    Dim class() As Student, names, i As Long, j As Long, best As Student
    names = Array("Ann", "Bob", "Cy")
    ReDim class(1 To UBound(names) + 1)
    For i = 1 To UBound(class)
        With class(i)
            .Name = names(i - 1)
            For j = 1 To 3
                .Points(j) = 100 - i * 7 - j * i * 3
                .Average = .Average + .Points(j) / 3
            Next j
        End With
        If class(i).Average > best.Average Then best = class(i)
    Next i
    For i = 1 To UBound(class)
        Debug.Print class(i).Name; " "; Format(class(i).Average, "0.0"); " "; Grade(class(i).Average)
    Next i
    best.Name = UCase(best.Name)
    Debug.Print best.Name; class(1).Name
End Sub

Private Function Grade(ByVal points As Double) As String
    Select Case points
        Case Is >= 85: Grade = "A"
        Case 70 To 85: Grade = "B"
        Case 50 To 70: Grade = "C"
        Case Else: Grade = "F"
    End Select
End Function

Public Sub TakeOrders()
    Dim book As OrderBook, order As Order, ws As Worksheet, r As Long
    Set book = New OrderBook
    Set ws = Worksheets("Data")
    For r = 2 To 5
        Set order = book.Add(ws.Cells(r, 1).Value)
        order.Units = ws.Cells(r, 3).Value
        order.Price = ws.Cells(r, 4).Value
    Next r
    Debug.Print book.Count; book("Plums").Total; book(2).Name; book.Total
    book.Item("Figs").Units = 3
    Debug.Print book.Total; book.Largest.Name
    On Error Resume Next
    order.Units = -1
    Debug.Print Err.Source; ": "; Err.Description
    Err.Clear
    Debug.Print book("Nuts").Name
    Debug.Print Err.Number <> 0
    Set order = Nothing
    Set book = Nothing
End Sub

Public Sub SafeWork()
    Dim i As Integer, tries As Integer
    For i = 1 To 4
        Debug.Print Attempt(i);
    Next i
    Debug.Print
    On Error GoTo Retry
Again:
    tries = tries + 1
    If tries < 3 Then Err.Raise 1004, "SafeWork", "Not yet"
    Debug.Print "worked after"; tries; Application.Calculation = xlCalculationAutomatic
    Exit Sub
Retry:
    Debug.Print Err.Description; tries;
    Resume Again
End Sub

Private Function Attempt(ByVal way As Integer) As String
    Dim list(1 To 2) As Integer, nothingHere As Worksheet
    On Error GoTo Failed
    Application.Calculation = xlCalculationManual
    Select Case way
        Case 1: list(way + 2) = 1
        Case 2: Debug.Print nothingHere.Name
        Case 3: list(1) = "abc"
        Case Else: Attempt = "fine "
    End Select
CleanUp:
    Application.Calculation = xlCalculationAutomatic
    Exit Function
Failed:
    Attempt = "[" & Err.Number & "]"
    Resume CleanUp
End Function

Public Sub FirstInFirstOut()
    Dim lots As New Collection, sale As Variant, left As Double, cost As Double, lot
    lots.Add Array(10, 2#): lots.Add Array(5, 3#): lots.Add Array(20, 4#)
    For Each sale In Array(4, 9, 6)
        left = sale: cost = 0
        Do While left > 0
            lot = lots(1): lots.Remove 1
            If lot(0) > left Then
                cost = cost + left * lot(1)
                lot(0) = lot(0) - left: left = 0
                If lots.Count = 0 Then lots.Add lot Else lots.Add lot, , 1
            Else
                cost = cost + lot(0) * lot(1): left = left - lot(0)
            End If
        Loop
        Debug.Print sale; cost;
    Next sale
    Debug.Print lots.Count; lots(1)(0)
End Sub

Public Sub BuildReport()
    Dim source As Range, report As Worksheet, r As Range, row As Long, total As Range
    Set source = Worksheets("Data").Range("A1").CurrentRegion
    Set report = Worksheets.Add(Before:=Worksheets(1))
    report.Name = "Report"
    With report.Range("A1")
        .Value = "Sales report"
        .Font.Size = 16: .Font.Bold = True
    End With
    report.Range("A1:C1").Merge
    row = 3
    report.Cells(row, 1).Resize(, 3).Value = Array("Name", "Units", "Amount")
    For Each r In source.Offset(1).Resize(source.Rows.Count - 1).Rows
        If r.Cells(3).Value >= 4 Then
            row = row + 1
            report.Cells(row, 1) = r.Cells(1).Value
            report.Cells(row, 2) = r.Cells(3).Value
            report.Cells(row, 3).Formula = "=B" & row & "*" & Replace(r.Cells(4).Text, ",", ".")
        End If
    Next r
    Set total = report.Cells(row + 1, 2).Resize(, 2)
    total.FormulaR1C1 = "=SUM(R4C:R[-1]C)"
    total.Offset(, -1).Resize(, 1).Value = "Total"
    With report.Range("A3").CurrentRegion
        .Borders.LineStyle = xlContinuous
        .Rows(1).Interior.Color = RGB(200, 220, 240)
        .Columns(3).NumberFormat = "$#,##0.00"
        .Columns.AutoFit
    End With
End Sub
