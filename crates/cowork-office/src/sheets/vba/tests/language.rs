//! The language itself: values, statements, procedures, classes, and errors.

use super::{fails, prints, run_code};

#[test]
fn values_follow_the_rules_of_vba() {
    let code = r##"
        Dim i As Integer, s As String, v
        i = 2.5: Debug.Print i
        i = 3.5: Debug.Print i
        Debug.Print 7 \ 2, 7 Mod 3, 2 ^ 10, -2 ^ 2
        Debug.Print 1 / 4; "x"; 3
        Debug.Print "a" & 1 & True & Null
        Debug.Print "5" + 3, "5" & 3, "2" * "4"
        Debug.Print TypeName(1), TypeName(1&), TypeName(1.5), TypeName("a"), TypeName(v), TypeName(Null)
        Debug.Print 10 > 9, "10" > "9", 1 = 1.0, "a" = "A"
        Debug.Print True And False, 5 And 3, 5 Or 2, 5 Xor 1, Not 0
        Debug.Print &HFF, &O17, 1E3, #1/31/2024#
        Debug.Print IsNull(Null + 1), IsEmpty(v), IsNumeric("12.5"), IsDate("2024-01-31")
        Debug.Print TypeName(32767 + 1&), Int(-1.5), Fix(-1.5), CInt("7"), CLng(2.5), CDbl("1.25")
    "##;
    assert_eq!(
        prints(code),
        [
            " 2 ",
            " 4 ",
            " 3             1             1024         -4 ",
            " 0.25 x 3 ",
            "a1True",
            " 8            53             8 ",
            "Integer       Long          Double        String        Empty         Null",
            "True          False         True          False",
            "False          1             7             4            -1 ",
            " 255           15            1000         1/31/2024",
            "True          True          True          True",
            "Long          -2            -1             7             2             1.25 ",
        ]
    );
}

#[test]
fn blocks_loops_and_jumps() {
    let code = r##"
        Dim i, j, s, a(1 To 3) As Long, item
        For i = 1 To 10 Step 3: s = s & i & " ": Next
        For i = 3 To 1 Step -1
            If i = 2 Then GoTo Skip
            s = s & i
Skip:
        Next i
        Do While j < 5
            j = j + 1
            If j = 4 Then Exit Do
        Loop
        Do: j = j + 1: Loop Until j >= 8
        While j < 10: j = j + 1: Wend
        Debug.Print s, j
        For i = 1 To 3: a(i) = i * i: Next
        For Each item In a: j = j + item: Next
        Debug.Print j, LBound(a), UBound(a)
        Select Case j
            Case 1 To 10: Debug.Print "low"
            Case Is > 100, 24: Debug.Print "found"
            Case Else: Debug.Print "other"
        End Select
        Select Case "b"
            Case "a", "b": Debug.Print "text"
        End Select
        If j = 1 Then
            Debug.Print 1
        ElseIf j = 24 Then
            Debug.Print 2
        Else
            Debug.Print 3
        End If
        If j > 5 Then Debug.Print "yes": Debug.Print "both" Else Debug.Print "no"
        GoSub Part
        Debug.Print "back"
        Exit Sub
Part:
        Debug.Print "part"
        Return
    "##;
    let expected = [
        "1 4 7 10 31    10 ",
        " 24            1             3 ",
        "found",
        "text",
        " 2 ",
        "yes",
        "both",
        "part",
        "back",
    ];
    assert_eq!(prints(code), expected);
}

#[test]
fn procedures_pass_by_reference_and_by_value() {
    let code = r##"
Option Explicit
Private total As Long
Const Rate As Double = 1.5
Enum Level
    Low = 2
    High
End Enum
Type Point
    X As Long
    Name As String
    Parts(1) As Integer
End Type

Sub Main()
    Dim a As Long, b As Long, p As Point, q As Point
    a = 1: b = 1
    Change a, b
    Debug.Print a, b
    Change (a), b
    Debug.Print a
    Debug.Print Sum(1, 2, 3), Sum()
    Debug.Print Greet("Ann"), Greet(last:="B", first:="A")
    p.X = 4: p.Name = "one": p.Parts(1) = 9
    q = p
    q.X = 5
    Debug.Print p.X, q.X, q.Name, q.Parts(1)
    Debug.Print High * Rate
    Call Count
    Call Count: Debug.Print Count
    Debug.Print Factorial(10)
    total = 7
    Double_It total
    Debug.Print total
    Price = 12
    Debug.Print Price
End Sub

Sub Change(x As Long, ByVal y As Long)
    x = x + 1
    y = y + 1
End Sub

Function Sum(ParamArray items()) As Double
    Dim item
    For Each item In items: Sum = Sum + item: Next
End Function

Function Greet(first As String, Optional last As String = "?", Optional extra) As String
    Greet = first & "-" & last & "-" & IsMissing(extra)
End Function

Function Count() As Long
    Static n As Long
    n = n + 1
    Count = n
End Function

Function Factorial(n As Long) As Double
    If n <= 1 Then Factorial = 1 Else Factorial = n * Factorial(n - 1)
End Function

Sub Double_It(ByRef value As Long)
    value = value * 2
End Sub

Property Let Price(v As Double)
    total = v
End Property

Property Get Price() As Double
    Price = total * 2
End Property
"##;
    let expected = [
        " 2             1 ",
        " 2 ",
        " 6             0 ",
        "Ann-?-True    A-B-True",
        " 4             5            one            9 ",
        " 4.5 ",
        " 3 ",
        " 3628800 ",
        " 14 ",
        " 24 ",
    ];
    assert_eq!(run_code(code).unwrap().1, expected);
}

#[test]
fn arrays_grow_and_hold_other_arrays() {
    let code = r##"
        Dim a() As String, b(1 To 2, 3 To 5) As Long, c, i
        ReDim a(2)
        a(0) = "x": a(2) = "z"
        ReDim Preserve a(4)
        Debug.Print UBound(a), Join(a, ",")
        b(2, 5) = 7
        Debug.Print b(2, 5), UBound(b, 2), LBound(b, 2)
        c = Array(1, Array(2, 3), "four")
        c(1)(0) = 9
        Debug.Print c(1)(0), c(1)(1), UBound(c)
        c = Split("a-b-c", "-")
        For i = LBound(c) To UBound(c): Debug.Print c(i);: Next
        Debug.Print
        Erase b
        Debug.Print b(2, 5)
    "##;
    let expected = [
        " 4            x,,z,,",
        " 7             5             3 ",
        " 9             3             2 ",
        "abc",
        " 0 ",
    ];
    assert_eq!(prints(code), expected);
    assert_eq!(fails("Dim a(3): a(4) = 1"), (9, 2));
    assert_eq!(fails("Dim a() As Long: Debug.Print UBound(a)"), (9, 2));
}

#[test]
fn errors_are_handled_where_the_macro_says() {
    let code = r##"
Sub Main()
    On Error Resume Next
    Debug.Print 1 / 0
    Debug.Print Err.Number, Err.Description
    Err.Clear
    Debug.Print Err.Number
    On Error GoTo 0
    Outer
    On Error GoTo Failed
    Err.Raise vbObjectError + 5, "Me", "My problem"
    Debug.Print "after"
    Exit Sub
Failed:
    Debug.Print Err.Number - vbObjectError; Err.Source; " "; Err.Description
    Resume Next
End Sub

Sub Outer()
    On Error GoTo Failed
    Inner
    Debug.Print "not here"
    Exit Sub
Failed:
    Debug.Print "caught"; Err.Number
End Sub

Sub Inner()
    Dim x As Integer
    x = 100000
End Sub
"##;
    let expected = [
        " 11           Division by zero.",
        " 0 ",
        "caught 6 ",
        " 5 Me My problem",
        "after",
    ];
    assert_eq!(run_code(code).unwrap().1, expected);
    let fault = run_code("Sub Main()\n  Inner\nEnd Sub\nSub Inner()\n  Dim x\n  x.Go\nEnd Sub")
        .unwrap_err();
    let place = fault.place.clone().unwrap();
    assert_eq!(
        (fault.number, &*place.module, &*place.procedure, place.line),
        (424, "Module1", "Inner", 6)
    );
    assert_eq!(
        fault.to_string(),
        "Module1, line 6: Object required. (error 424)"
    );
}

#[test]
fn classes_collections_and_dictionaries() {
    let class = r##"
Private mName As String
Public Items As New Collection
Event Changed(ByVal what As String)
Private Sub Class_Initialize(): mName = "new": Debug.Print "start": End Sub
Private Sub Class_Terminate(): Debug.Print "end " & mName: End Sub
Property Get Name() As String: Name = mName: End Property
Property Let Name(ByVal value As String)
    mName = value
    RaiseEvent Changed(value)
End Property
Function Twice() As String: Twice = Name & Name: End Function
"##;
    let watcher = r##"
Public WithEvents Thing As Person
Private Sub Thing_Changed(ByVal what As String): Debug.Print "changed to " & what: End Sub
"##;
    let main = r##"
Sub Main()
    Dim p As Person, w As New Watcher, c As New Collection, d As Object, k
    Set p = New Person
    Set w.Thing = p
    p.Name = "Ann"
    Debug.Print p.Twice(), p.Items.Count
    p.Items.Add 5, "five"
    With p.Items
        .Add 6
        Debug.Print .Item("five") + .Item(2), .Count
    End With
    c.Add "a": c.Add "b", Before:=1: c.Remove 2
    For Each k In c: Debug.Print k: Next
    Set d = CreateObject("Scripting.Dictionary")
    d("x") = 1: d("y") = 2: d("x") = d("x") + 10
    Debug.Print d.Count, d("x"), d.Exists("z"), Join(d.Keys, "+")
    For Each k In d: Debug.Print k; d(k);: Next
    Debug.Print
    Set w.Thing = Nothing
    Set p = Nothing
    Debug.Print TypeName(p), p Is Nothing
End Sub
"##;
    let expected = [
        "start",
        "changed to Ann",
        "AnnAnn         0 ",
        " 11            2 ",
        "b",
        " 2             11           False         x+y",
        "x 11 y 2 ",
        "end Ann",
        "Nothing       True",
    ];
    use super::super::ModuleKind::{Class, Standard};
    let modules = [
        ("Module1", Standard, main),
        ("Person", Class, class),
        ("Watcher", Class, watcher),
    ];
    assert_eq!(super::run_modules(&modules, "Main").unwrap().1, expected);
}

#[test]
fn text_and_number_functions() {
    let code = r##"
        Debug.Print Left("abcdef", 2) & Mid("abcdef", 3, 2) & Right("abcdef", 1) & Len("héé")
        Debug.Print InStr("banana", "an"); InStr(3, "banana", "an"); InStrRev("banana", "an"); InStr(1, "ABC", "b", vbTextCompare)
        Debug.Print UCase("a") & LCase("B") & Trim("  c ") & StrReverse("xyz") & String(3, "-") & Space(2) & "|"
        Debug.Print Replace("a.b.c", ".", ""), Asc("A"), Chr(66), Val("12.5kg"), Str(5) & Hex(255) & Oct(8)
        Debug.Print Format(1234.5, "#,##0.00"), Format(0.256, "0%"), Format(#2/3/2024 14:05:00#, "yyyy-mm-dd hh:nn"), Format(5, "000")
        Debug.Print Round(2.5), Round(2.345, 2), Abs(-3), Sgn(-2), Sqr(16), Int(7.9)
        Debug.Print StrConv("john smith", vbProperCase), "abc" Like "a?c", "a1" Like "[a-c]#", IIf(1 > 2, "y", "n"), Choose(2, "p", "q")
        Debug.Print DateAdd("m", 1, #1/31/2024#), DateDiff("d", #1/1/2024#, #3/1/2024#), Year(#5/6/2024#), Weekday(#5/6/2024#), MonthName(3)
        Debug.Print DateSerial(2024, 13, 1), TimeSerial(1, 90, 0), CDate("March 5, 2024"), Format(#5/6/2024#, "dddd, mmmm d")
        Dim s As String
        s = "hello": Mid(s, 1, 1) = "J": Debug.Print s
    "##;
    let expected = [
        "abcdf3",
        " 2  4  4  2 ",
        "Abczyx---  |",
        "abc            65           B              12.5          5FF10",
        "1,234.50      26%           2024-02-03 14:05            005",
        " 2             2.34          3            -1             4             7 ",
        "John Smith    True          True          n             q",
        "2/29/2024      60            2024          2            March",
        "1/1/2025      2:30:00 AM    3/5/2024      Monday, May 6",
        "Jello",
    ];
    let expected: Vec<&str> = expected.iter().map(|s| s.trim_end()).collect();
    let found: Vec<String> = prints(code)
        .iter()
        .map(|s| s.trim_end().to_owned())
        .collect();
    assert_eq!(found, expected);
}

#[test]
fn what_macros_may_not_do_is_refused_by_name() {
    for (code, what) in [
        ("Shell \"rm -rf /\"", "Shell"),
        ("Kill \"C:\\a.txt\"", "Kill"),
        ("Open \"a.txt\" For Output As #1", "open files"),
        ("Debug.Print Environ(\"PATH\")", "Environ"),
        ("Debug.Print Dir(\"C:\\\")", "Dir"),
        ("Set x = CreateObject(\"WScript.Shell\")", "WScript.Shell"),
        (
            "Set x = CreateObject(\"Scripting.FileSystemObject\")",
            "Scripting.FileSystemObject",
        ),
        ("Set x = CreateObject(\"MSXML2.XMLHTTP\")", "MSXML2.XMLHTTP"),
        ("Set x = GetObject(\"winmgmts:\")", "GetObject"),
        ("Workbooks.Open \"b.xlsx\"", "Workbooks.Open"),
        ("ThisWorkbook.SaveAs \"b.xlsx\"", "saveas"),
        ("Application.OnTime Now, \"Main\"", "OnTime"),
        ("SaveSetting \"a\", \"b\", \"c\", \"d\"", "SaveSetting"),
        ("SendKeys \"a\"", "SendKeys"),
        ("Debug.Print Application.UserName", "UserName"),
        (
            "ActiveWorkbook.FollowHyperlink \"http://a.b\"",
            "followhyperlink",
        ),
        ("Debug.Print ThisWorkbook.VBProject.Name", "VBProject"),
    ] {
        let fault = run_code(&format!("Sub Main()\n{code}\nEnd Sub")).unwrap_err();
        assert_eq!(fault.number, 70, "{code}: {fault}");
        assert!(fault.text.contains(what), "{code}: {fault}");
    }
    let foreign = "Private Declare PtrSafe Function Beep Lib \"kernel32\" (ByVal f As Long, ByVal d As Long) As Long\nSub Main()\nBeep 1, 2\nEnd Sub";
    let fault = run_code(foreign).unwrap_err();
    assert!(fault.number == 70 && fault.text.contains("Beep"), "{fault}");
}

#[test]
fn limits_stop_macros_that_never_end() {
    use super::super::FaultKind;
    for code in [
        "Do: Loop",
        "Dim s: s = \"x\": Do: s = s & s: Loop",
        "Dim c As New Collection: Do: c.Add \"abc\": Loop",
        "Dim a() As Double: ReDim a(2000000000)",
        "Do: Debug.Print String(1000, \"x\"): Loop",
        "Do: MsgBox 1: Loop",
        "x = Application.InputBox(\"A number\", Type:=1)",
    ] {
        let fault = run_code(&format!("Sub Main()\n{code}\nEnd Sub")).unwrap_err();
        assert!(fault.kind == FaultKind::Limit, "{code}: {fault:?}");
    }
    let fault = run_code("Sub Main()\nMain\nEnd Sub").unwrap_err();
    assert_eq!((fault.number, fault.place.unwrap().line), (28, 2));
    // An endless loop that ignores all errors is stopped as well.
    let fault =
        run_code("Sub Main()\nOn Error Resume Next\nDo\nx = 1 / 0\nLoop\nEnd Sub").unwrap_err();
    assert_eq!(fault.kind, FaultKind::Limit);
}

#[test]
fn mistakes_in_the_text_are_told_with_their_line() {
    for (code, line) in [
        ("Sub Main()\nIf 1 Then\nEnd Sub", 2),
        ("Sub Main()\nx = (1 + \nEnd Sub", 2),
        ("Option Explicit\nSub Main()\nx = 1\nEnd Sub", 3),
        ("Sub Main()\nNoSuchThing 5\nEnd Sub", 2),
        ("Sub Main()\nNext\nEnd Sub", 2),
        ("Sub Main()\nGoTo Nowhere\nEnd Sub", 2),
    ] {
        let fault = run_code(code).unwrap_err();
        assert_eq!(
            fault.place.as_ref().map(|p| p.line),
            Some(line),
            "{code}: {fault}"
        );
        assert_eq!(
            fault.kind,
            super::super::FaultKind::Invalid,
            "{code}: {fault}"
        );
    }
}
