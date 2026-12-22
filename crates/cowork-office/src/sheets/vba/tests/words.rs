//! The words of the language one by one: types, conversions, functions, and rarer statements.

use super::super::ModuleKind::{Class, Standard};
use super::super::parser::parse;
use super::*;
use super::{TestHost, fails, prints, run_code, run_modules};

/// Prints each expression on its own line and compares it, without spaces around it.
fn says(cases: &[(&str, &str)]) {
    let code: Vec<String> = cases
        .iter()
        .map(|(e, _)| format!("Debug.Print {e}"))
        .collect();
    let lines = prints(&code.join("\n"));
    assert_eq!(lines.len(), cases.len());
    for ((expression, expected), line) in cases.iter().zip(lines) {
        assert_eq!(line.trim(), *expected, "{expression}");
    }
}

#[test]
fn a_decimal_keeps_28_digits() {
    says(&[
        (
            "CDec(\"12345678901234567890.12345678\")",
            "12345678901234567890.12345678",
        ),
        ("CDec(\"0.1\") + CDec(\"0.2\") = CDec(\"0.3\")", "True"),
        ("CDec(1) / 3", "0.3333333333333333333333333333"),
        (
            "CDec(\"79228162514264337593543950335\") - 1",
            "79228162514264337593543950334",
        ),
        (
            "CDec(\"99999999999999\") * CDec(\"99999999999999\")",
            "9999999999999800000000000001",
        ),
        ("TypeName(CDec(5)) & VarType(CDec(5))", "Decimal14"),
        ("TypeName(CDec(5) + 1.5)", "Decimal"),
        ("TypeName(CDec(5) * CCur(2))", "Decimal"),
        ("TypeName(CDec(5) ^ 2)", "Double"),
        ("TypeName(CDec(5) \\ 2)", "Long"),
        ("TypeName(#1/1/2024# + CDec(1))", "Date"),
        ("-CDec(\"1.50\")", "-1.5"),
        (
            "Int(CDec(\"-1.5\")) & Fix(CDec(\"-1.5\")) & Abs(CDec(-2)) & Sgn(CDec(-2))",
            "-2-12-1",
        ),
        ("Round(CDec(\"2.345\"), 2)", "2.34"),
        (
            "CLng(CDec(\"2.5\")) & CStr(CDec(\"3.5\")) & CInt(CDec(\"3.5\"))",
            "23.54",
        ),
        ("CDec(\"10\") > 9.5", "True"),
        ("CDec(1) < 1E+300", "True"),
        (
            "Format(CDec(\"12345678901234567890.555\"), \"#,##0.00\")",
            "12,345,678,901,234,567,890.56",
        ),
        ("CDec(0.1 + 0.2)", "0.3"),
        ("CDec(\"$1,234.50\")", "1234.5"),
        ("CDec(\"&HFF\")", "255"),
        ("IsNumeric(CDec(1))", "True"),
        ("CCur(CDec(\"1.23455\"))", "1.2346"),
        ("CLngLng(\"9223372036854775807\")", "9223372036854775807"),
    ]);
    assert_eq!(
        fails("x = CDec(\"79228162514264337593543950335\") + 1").0,
        6
    );
    assert_eq!(fails("x = CDec(1) / 0").0, 11);
    let ran = super::excel::run(
        "Range(\"A1\") = CDec(\"1.5\"): Range(\"B1\") = ChrB(65) & ChrB(0) & ChrB(66)",
    );
    assert_eq!(super::excel::cells(&ran.book, "Data", "A1:A1"), "1.5");
    assert_eq!(fails("x = CDec(\"abc\")").0, 13);
}

#[test]
fn letters_can_stand_for_types() {
    let code = r#"
DefInt I-K
DefStr S, T
DefDbl D
DefLngLng X-Z
DefBool B
DefCur C
DefObj O
DefDec P
Const sample = 5
Dim ialpha
Sub Main()
    Dim idx, s, dx As Long, o, mixed
    Debug.Print TypeName(ialpha); TypeName(idx); TypeName(s); TypeName(dx); TypeName(o); TypeName(mixed); TypeName(b1)
    j = 2.6
    t = 5
    xx = 3
    cc = 1.23456
    p = 1
    Debug.Print j; t; TypeName(xx); cc; TypeName(sample); TypeName(p)
    Debug.Print TypeName(ifunction(1.5, 2)); ifunction(1.5, 2)
End Sub
Function ifunction(d, k)
    ifunction = d + k
End Function
"#;
    let expected = [
        "IntegerIntegerStringLongNothingEmptyBoolean",
        " 3 5LongLong 1.2346 IntegerDecimal",
        "Integer 4 ",
    ];
    assert_eq!(run_code(code).unwrap().1, expected);
    let all = "DefLng A-Z\nSub Main()\nDebug.Print TypeName(été) & TypeName(q)\nEnd Sub";
    assert_eq!(run_code(all).unwrap().1, ["LongLong"]);
    assert_eq!(
        run_code("DefInt 5\nSub Main()\nEnd Sub")
            .unwrap_err()
            .place
            .unwrap()
            .line,
        1
    );
}

#[test]
fn conditions_choose_lines_before_the_macro_runs() {
    let code = r##"
#Const Level = 2
#Const Named = "x"
#If Mac Then
    This is not VBA at all
#ElseIf (VBA7 And Win64) Or Level > 5 Then
    #If Level * 2 = 4 And Not Unknown Then
        Const Found = "inner"
    #Else
        Const Found = "wrong"
    #End If
#Else
    Neither is this
#End If
Sub Main()
    #If Named = "x" Then ' a comment
        Debug.Print Found
    #End If
    #	If Win32 = 0 Then
        Debug.Print "never"
    #End If
End Sub
"##;
    assert_eq!(run_code(code).unwrap().1, ["inner"]);
    for (code, line) in [
        ("#If 1 Then\nSub Main()\nEnd Sub", 3),
        ("#Else\nSub Main()\nEnd Sub", 1),
        ("#If ( Then\n#End If\nSub Main()\nEnd Sub", 1),
    ] {
        let place = run_code(code).unwrap_err().place.unwrap();
        assert_eq!(place.line, line, "{code}");
    }
}

#[test]
fn numbers_keep_the_types_of_vba() {
    says(&[
        ("TypeName(1! / 3!)", "Single"),
        ("TypeName(1! + 1&)", "Double"),
        ("TypeName(1! * 2)", "Single"),
        ("TypeName(1 / 2)", "Double"),
        ("TypeName(CCur(2) * 1.5)", "Double"),
        ("TypeName(CCur(2) + 1.5)", "Currency"),
        ("TypeName(CCur(2) * 3&)", "Currency"),
        (
            "CCur(\"922337203685477.58\") = CCur(\"922337203685477.57\")",
            "False",
        ),
        ("TypeName(&HFF^) & &H10^", "LongLong16"),
        ("TypeName(5^)", "LongLong"),
        ("&HFFFF & &HFFFF&", "-165535"),
        ("1.5E2 & 1D2 & .5", "1501000.5"),
        ("Str(0.5) & Str(-0.5) & Str(0) & Str(12)", ".5-.5 0 12"),
        ("Str(1.1!)", "1.1"),
        ("TypeName(Abs(CByte(3)))", "Byte"),
        ("7 Mod -3 & -7 Mod 3 & -7 \\ 2", "1-1-3"),
        ("5.5 Mod 2.5", "0"),
        ("2 ^ -1 & -2 ^ 2 & 2 ^ 3 ^ 2", "0.5-464"),
        ("Not 5 & 3", "-54"),
        ("1 Imp 0 & 3 Eqv 5", "-1"),
    ]);
}

#[test]
fn loops_count_in_the_type_of_their_counter() {
    let code = r#"
        Dim i As Integer, l As Long, s As Single, n As Long, d As Date
        For i = 1 To 2.6: n = n + 1: Next
        Debug.Print n; i
        For l = 10 To 1 Step -4: Debug.Print l;: Next
        Debug.Print l
        n = 0
        For s = 0 To 1 Step 0.25: n = n + 1: Next
        Debug.Print n
        For d = #1/30/2024# To #2/1/2024#: Debug.Print d;: Next
        Debug.Print
        For l = 5 To 1: Debug.Print "never": Next
    "#;
    assert_eq!(
        prints(code),
        [
            " 3  4 ",
            " 10  6  2 -2 ",
            " 5 ",
            "1/30/20241/31/20242/1/2024"
        ]
    );
    assert_eq!(fails("Dim b As Byte\nFor b = 0 To 255\nNext").0, 6);
}

#[test]
fn text_can_be_taken_apart_in_bytes() {
    says(&[
        ("LenB(\"abc\")", "6"),
        (
            "LeftB(\"abc\", 2) & RightB(\"abc\", 2) & MidB(\"abc\", 3, 2)",
            "acb",
        ),
        ("AscB(MidB(\"AB\", 3, 1)) & AscB(MidB(\"AB\", 4, 1))", "660"),
        ("ChrB(65) & ChrB(0)", "A"),
        ("InStrB(\"abc\", \"b\") & InStrB(5, \"abc\", \"b\")", "30"),
        ("ChrW(&HD83D) & ChrW(&HDE00)", "😀"),
        (
            "AscW(ChrW(&HD83D) & ChrW(&HDE00)) & AscW(ChrW(&HDE00))",
            "-10179-8704",
        ),
        ("AscW(\"€\") & \" \" & Asc(\"€\") & Chr(128)", "8364 128€"),
        ("LenB(StrConv(\"abcä\", vbFromUnicode))", "4"),
        ("StrConv(StrConv(\"abc\", vbFromUnicode), vbUnicode)", "abc"),
        (
            "Join(Split(StrConv(\"abc\", vbUnicode), Chr(0)), \"-\")",
            "a-b-c-",
        ),
        (
            "StrConv(\"ab 1\", vbWide) & StrConv(ChrW(&HFF41) & \"b\", vbNarrow)",
            "ａｂ\u{3000}１ab",
        ),
        (
            "StrConv(\"o'neil MCDONALD\", vbProperCase)",
            "O'neil Mcdonald",
        ),
        ("TypeName(ChrB(65)) & VarType(ChrB(65))", "String8"),
        ("ChrB(65) = ChrB(65)", "True"),
    ]);
    let code = r#"
        Dim b() As Byte, s As String, i As Long, sum As Long
        b = "Hi"
        Debug.Print UBound(b); b(0); b(1); b(2)
        b(0) = Asc("P")
        s = b
        Debug.Print s
        b = StrConv("Hello", vbFromUnicode)
        For i = LBound(b) To UBound(b): sum = sum + b(i): Next
        Debug.Print UBound(b); sum; StrConv(b, vbUnicode)
        s = "abcd": MidB(s, 3, 2) = "XY": Debug.Print s
        s = "abcd": MidB$(s, 1) = "Q": Debug.Print s
    "#;
    assert_eq!(
        prints(code),
        [" 3  72  0  105 ", "Pi", " 4  500 Hello", "aXcd", "Qbcd"]
    );
}

#[test]
fn text_functions_know_their_edges() {
    says(&[
        (
            "InStr(\"\", \"\") & InStr(\"abc\", \"\") & InStr(2, \"abc\", \"\") & InStr(4, \"abc\", \"\")",
            "0120",
        ),
        (
            "InStrRev(\"abcabc\", \"b\") & InStrRev(\"abcabc\", \"b\", 4) & InStrRev(\"abc\", \"\")",
            "523",
        ),
        (
            "Replace(\"aAaA\", \"a\", \"x\", 1, 1, vbTextCompare)",
            "xAaA",
        ),
        ("Replace(\"abcabc\", \"b\", \"\", 3)", "cac"),
        (
            "Join(Filter(Array(\"one\", \"two\", \"three\"), \"o\", False), \",\")",
            "three",
        ),
        (
            "UBound(Split(\"\", \",\")) & UBound(Split(\"a,b,c\", \",\", 2))",
            "-11",
        ),
        (
            "StrComp(\"a\", \"B\", vbTextCompare) & StrComp(\"a\", \"B\")",
            "-11",
        ),
        ("Mid$(\"hello\", 2, 100) & Mid(\"hello\", 9)", "ello"),
        (
            "Hex(-1) & Oct(-1&) & Hex(CLng(-1)) & Hex(300)",
            "FFFF37777777777FFFFFFFF12C",
        ),
        (
            "Val(\" 12 34abc\") & Val(\"&H1F\") & Val(\"-1.5e2x\") & Val(\"x\")",
            "123431-1500",
        ),
        (
            "String(3, 65) & String$(2, \"xy\") & Space$(1) & \"|\"",
            "AAAxx |",
        ),
        (
            "Partition(7, 0, 20, 5) & Partition(25, 0, 20, 5)",
            "5: 921:",
        ),
        ("\"a]b\" Like \"a[]]b\"", "True"),
        ("\"[x\" Like \"[[]x\" & \"\"", "True"),
        ("\"a*b\" Like \"a[*]b\"", "True"),
        ("\"\" Like \"[]\"", "True"),
        ("\"x9\" Like \"[!0-9]#\"", "True"),
    ]);
}

#[test]
fn format_writes_numbers_dates_and_text() {
    says(&[
        (
            "Format(1234.567, \"Standard\") & \" \" & Format(-5, \"Currency\")",
            "1,234.57 ($5.00)",
        ),
        (
            "Format(0.5, \"Percent\") & Format(5, \"Fixed\") & Format(12345, \"Scientific\")",
            "50.00%5.001.23E+04",
        ),
        (
            "Format(1, \"Yes/No\") & Format(0, \"True/False\") & Format(2, \"On/Off\")",
            "YesFalseOn",
        ),
        (
            "Format(-3, \"0.0;(0.0);zero\") & Format(0, \"0.0;(0.0);zero\")",
            "(3.0)zero",
        ),
        (
            "Format(0, \"0.00;;\\n\\i\\l\") & Format(-2, \"0;;x\")",
            "nil-2",
        ),
        ("Format(Null, \"0;0;0;\"\"none\"\"\")", "none"),
        (
            "Format(1234567.891, \"#,##0.0#\") & Format(0.5, \"#.##\")",
            "1,234,567.89.5",
        ),
        (
            "Format(\"abc\", \">\") & Format(\"ABC\", \"<\") & Format(\"ab\", \"@@@@\") & Format(\"ab\", \"!@@@\") & \"|\"",
            "ABCabc  abab |",
        ),
        ("Format(\"5551234\", \"@@@-@@@@\")", "555-1234"),
        (
            "Format(#2/3/2024 4:05:06 PM#, \"General Date\")",
            "2/3/2024 4:05:06 PM",
        ),
        (
            "Format(#2/3/2024#, \"Long Date\") & \"|\" & Format(#2/3/2024#, \"Medium Date\")",
            "Saturday, February 3, 2024|03-Feb-24",
        ),
        (
            "Format(#4:05:06 PM#, \"Medium Time\") & Format(#4:05:06 PM#, \"Short Time\")",
            "04:05 PM16:05",
        ),
        (
            "Format(#2/3/2024 4:05:06 PM#, \"d/m/yy h:mm:ss am/pm\")",
            "3/2/24 4:05:06 pm",
        ),
        (
            "Format(#2/4/2024#, \"w ww q y\") & Format(#2/4/2024#, \" w ww\", vbMonday, vbFirstFourDays)",
            "1 6 1 35 7 5",
        ),
        ("Format(#2/3/2024#, \"ddd d mmm yyyy\")", "Sat 3 Feb 2024"),
        ("Format(\"2024-02-03\", \"dd.mm.yyyy\")", "03.02.2024"),
        ("Format(CCur(1234.5), \"$#,##0.00\")", "$1,234.50"),
        ("Format(5, \"000-00\")", "000-05"),
        (
            "FormatNumber(1234.5) & FormatNumber(-0.5, 1, vbFalse, vbTrue) & FormatNumber(1234, 0, , , vbFalse)",
            "1,234.50(.5)1234",
        ),
        (
            "FormatCurrency(-1.5) & FormatPercent(0.256, 1)",
            "($1.50)25.6%",
        ),
        (
            "FormatDateTime(#2/3/2024#, vbShortDate) & FormatDateTime(#4:05:00 PM#, vbShortTime)",
            "2/3/202416:05",
        ),
    ]);
}

#[test]
fn dates_are_calculated() {
    says(&[
        ("CDate(\"4 PM\") & CDate(\"4:30\")", "4:00:00 PM4:30:00 AM"),
        (
            "DateSerial(2024, 1, 0) & DateSerial(24, 14, 1) & DateSerial(2024, 3, -1)",
            "12/31/20232/1/20252/28/2024",
        ),
        (
            "TimeSerial(25, 0, 0) - 1 & TimeSerial(0, 0, 90)",
            "1:00:00 AM12:01:30 AM",
        ),
        (
            "DateAdd(\"yyyy\", 1, #2/29/2024#) & DateAdd(\"q\", -1, #5/31/2024#)",
            "2/28/20252/29/2024",
        ),
        (
            "DateAdd(\"ww\", 2, #1/1/2024#) & DateAdd(\"n\", 90, #1/1/2024#)",
            "1/15/20241/1/2024 1:30:00 AM",
        ),
        (
            "DateDiff(\"m\", #1/31/2024#, #2/1/2024#) & DateDiff(\"yyyy\", #12/31/2023#, #1/1/2024#)",
            "11",
        ),
        (
            "DateDiff(\"ww\", #1/6/2024#, #1/7/2024#) & DateDiff(\"w\", #1/1/2024#, #1/14/2024#)",
            "11",
        ),
        (
            "DateDiff(\"h\", #1/1/2024 10:59:00 AM#, #1/1/2024 11:01:00 AM#)",
            "1",
        ),
        (
            "DatePart(\"ww\", #12/30/2024#, vbMonday, vbFirstFourDays) & DatePart(\"q\", #5/1/2024#)",
            "12",
        ),
        (
            "Weekday(#2/3/2024#) & Weekday(#2/3/2024#, vbMonday) & WeekdayName(1, True, vbMonday)",
            "76Mon",
        ),
        (
            "MonthName(12, True) & Day(#2/3/2024#) & Hour(#5:06:07 PM#)",
            "Dec317",
        ),
        (
            "#2/3/2024# - #1/3/2024# & TypeName(#2/3/2024# - 1)",
            "31Date",
        ),
        (
            "DateValue(\"March 5, 2024 10:00\") & TimeValue(\"3/5/2024 10:00\")",
            "3/5/202410:00:00 AM",
        ),
        (
            "CDbl(#1/1/1900#) & CLng(#1/1/2024#) & IsDate(\"2/30/2024\")",
            "245292False",
        ),
    ]);
}

#[test]
fn money_functions_agree_with_each_other() {
    says(&[
        ("Round(Pmt(0.05 / 12, 60, -10000), 2)", "188.71"),
        (
            "Round(IPmt(0.1, 1, 3, -1000), 2) & Round(PPmt(0.1, 1, 3, -1000), 2)",
            "100302.11",
        ),
        (
            "Round(FV(0.1, 2, -100, -1000), 2) & Round(PV(0.1, 2, -100), 2)",
            "1420173.55",
        ),
        (
            "Round(NPer(0.01, -100, 1000), 3) & Round(Rate(60, -188.71, 10000) * 12, 3)",
            "10.5890.05",
        ),
        (
            "SLN(1000, 100, 5) & SYD(1000, 100, 5, 1) & DDB(1000, 100, 5, 1)",
            "180300400",
        ),
    ]);
    let code = r#"
        Dim flow(3) As Double
        flow(0) = -1000: flow(1) = 500: flow(2) = 500: flow(3) = 500
        Debug.Print Round(IRR(flow()), 4); Round(NPV(0.1, flow()), 2); Round(MIRR(flow(), 0.1, 0.12), 4)
    "#;
    assert_eq!(prints(code), [" 0.2338  221.3  0.1905 "]);
}

#[test]
fn random_numbers_are_those_of_vba() {
    let code = r#"
        Dim a, b, i
        Debug.Print Rnd; Rnd; Rnd
        a = Rnd(-1): Randomize 5: a = Rnd
        b = Rnd(-1): Randomize 5: b = Rnd
        Debug.Print a = b; Rnd(0) = b
        For i = 1 To 1000: If Rnd >= 1 Or Rnd < 0 Then Debug.Print "out"
        Next
    "#;
    assert_eq!(
        prints(code),
        [" 0.7055475  0.533424  0.5795186 ", "TrueTrue"]
    );
}

#[test]
fn arrays_inside_other_things_can_be_changed() {
    let code = r#"
        Dim d, jagged(2), v, i, m() As Long, item
        Set d = CreateObject("Scripting.Dictionary")
        d("a") = Array(1, 2, 3)
        d("a")(0) = 99
        Debug.Print d("a")(0)
        v = d("a"): v(0) = 99: d("a") = v
        Debug.Print d("a")(0)
        jagged(0) = Array("x", "y"): jagged(1) = Array(1, Array(2, 3))
        jagged(1)(1)(0) = "deep"
        Debug.Print jagged(0)(1); jagged(1)(1)(0)
        ReDim m(1 To 2, 1 To 2)
        m(2, 2) = 4
        ReDim Preserve m(1 To 2, 1 To 5)
        Debug.Print m(2, 2); UBound(m, 2); UBound(m)
        For Each item In m: i = i + item: Next
        Debug.Print i
        Erase m, jagged
        Debug.Print IsEmpty(jagged(0)); IsArray(m)
    "#;
    assert_eq!(
        prints(code),
        [" 1 ", " 99 ", "ydeep", " 4  5  2 ", " 4 ", "TrueTrue"]
    );
    assert_eq!(fails("Dim m()\nReDim m(1, 1)\nReDim Preserve m(2, 1)").0, 9);
    assert_eq!(fails("Dim m(3)\nReDim m(4)").0, 10);
}

#[test]
fn records_are_copied_padded_and_overlaid() {
    let code = r#"
Private Const WIDTH_OF_NAME As Long = 6
Type Inner
    Code As String * 3
    Values(1 To 2) As Integer
End Type
Type Outer
    Name As String * WIDTH_OF_NAME
    Part As Inner
    Parts() As Inner
End Type
Type FourBytes
    B(0 To 3) As Byte
End Type
Type OneLong
    L As Long
End Type
Type OneSingle
    S As Single
End Type
Sub Main()
    Const Size = 4
    Dim a As Outer, b As Outer, fixed As String * Size, s As String
    a.Name = "Ann": a.Part.Code = "abcdef": a.Part.Values(2) = 7
    ReDim a.Parts(1 To 2)
    a.Parts(2).Code = "z"
    LSet b = a
    b.Part.Values(2) = 8
    Debug.Print "[" & b.Name & "][" & b.Part.Code & "]"; a.Part.Values(2); b.Part.Values(2); "[" & b.Parts(2).Code & "]"
    fixed = "ab": Debug.Print "[" & fixed & "]"; Len(fixed)
    s = "12345": LSet s = "ab": Debug.Print "[" & s & "]"
    RSet s = "cd": Debug.Print "[" & s & "]"
    Dim bytes As FourBytes, whole As OneLong, real As OneSingle
    whole.L = &H1020304
    LSet bytes = whole
    Debug.Print bytes.B(0); bytes.B(3)
    real.S = 1
    LSet whole = real
    Debug.Print Hex(whole.L)
    With a.Part
        .Code = "q"
        With a.Parts(1)
            .Code = "w"
        End With
    End With
    Debug.Print Trim(a.Part.Code) & Trim(a.Parts(1).Code)
End Sub
"#;
    let expected = [
        "[Ann   ][abc] 7  8 [z  ]",
        "[ab  ] 4 ",
        "[ab   ]",
        "[   cd]",
        " 4  1 ",
        "3F800000",
        "qw",
    ];
    assert_eq!(run_code(code).unwrap().1, expected);
}

#[test]
fn lines_have_numbers_and_errors_know_them() {
    let code = r#"
Sub Main()
10  On Error GoTo Failed
20  Dim x: x = 1
    x = 1 / 0
30  Debug.Print "after"
    Deep
35 Again: Debug.Print "again"
    On 2 GoTo First, Second
First:
    Debug.Print "first"
Second:
    Debug.Print "second"
    On Error Resume Next
40: x = CInt("a")
    Debug.Print Erl; Err
    Err.Clear
    Debug.Print Erl; Err.Number
    Exit Sub
Failed:
    Debug.Print Erl; Err.Number
    If Err.Number = 5 Then Resume Again
    Resume Next
End Sub
Sub Deep()
    Error 5
End Sub
"#;
    let expected = [
        " 20  11 ", "after", " 30  5 ", "again", "second", " 40  13 ", " 0  0 ",
    ];
    assert_eq!(run_code(code).unwrap().1, expected);
}

#[test]
fn statements_have_many_forms() {
    let code = r#"
        Dim a%, b&, c#, d$, e@, f!, g^, x, y: Rem a comment: x = 1
        a = 1: b = 2: c = 1.5: d = "t": e = 1.2345: f = 0.5: g = 3
        Debug.Print TypeName(a) & TypeName(b) & TypeName(c) & TypeName(d) & TypeName(e) & TypeName(f) & TypeName(g)
        If x = 0 Then: Debug.Print "colon": Debug.Print "both"
        If x = 1 Then Debug.Print "no" Else If a = 1 Then Debug.Print "nested" Else Debug.Print "no"
        If a = 1 Then If b = 1 Then Debug.Print "no" Else Debug.Print "inner else"
        x = 5 _
            + 6 _
            - 1
        Let y = x: Debug.Print y
        Do
            x = x - 1
            If x < 7 Then Exit Do
        Loop While True
        Do Until x = 0: x = x - 1: Loop
        Debug.Print x
        Select Case y
            Case Is < 5, 7 To 8: Debug.Print "no"
            Case Is >= 10: Debug.Print "ten"
        End Select
        Select Case True
            Case y > 100
            Case y > 5: Debug.Print "true"
        End Select
        GoSub Small
        On 1 GoSub Small, Large
        On 3 GoSub Small, Large
        Debug.Print Choose(2, "a", "b") & Switch(False, 1, True, 2) & IIf(True, "y", 1 + 1)
        Debug.Print "a"; Tab(5); "b"; Spc(2); "c", "d"
        For x = 1 To 2: For y = 1 To 2: Debug.Print x * y;: Next y, x
        Debug.Print
        While x < 5
            x = x + 1
            If x = 4 Then GoTo Done
        Wend
Done:
        Debug.Print x
        Beep: Debug.Print "beep"
        End
        Debug.Print "never"
Small:
        Debug.Print "small": Return
Large:
        Debug.Print "large": Return
    "#;
    let expected = [
        "IntegerLongDoubleStringCurrencySingleLongLong",
        "colon",
        "both",
        "nested",
        "inner else",
        " 10 ",
        " 0 ",
        "ten",
        "true",
        "small",
        "small",
        "b2y",
        "a   b  c      d",
        " 1  2  2  4 ",
        " 4 ",
        "beep",
    ];
    assert_eq!(prints(code), expected);
}

#[test]
fn stop_and_assert_wait_and_go_on() {
    let code =
        "Sub Main()\nDebug.Assert 1 = 1\nDebug.Assert 1 = 2\nStop\nDebug.Print \"on\"\nEnd Sub";
    let xlsm = super::excel::sales(code);
    let mut host = TestHost::default();
    super::run_macro(&xlsm, "a.xlsm", "Main", &mut host, super::TEST_LIMITS).unwrap();
    assert_eq!((host.lines.len(), host.shown.len()), (1, 2));
    assert!(host.shown[1].contains("Stop"), "{:?}", host.shown);
}

#[test]
fn classes_stand_in_for_others() {
    let shape = "Public Property Get Name() As String\nEnd Property\nPublic Function Area(Optional ByVal factor As Double = 1) As Double\nEnd Function\nPublic Sub Grow(ByRef by As Double)\nEnd Sub";
    let circle = r#"
Implements Shape
Public Radius As Double
Public Function Area() As String
    Area = "own"
End Function
Private Property Get Shape_Name() As String
    Shape_Name = "circle"
End Property
Private Function Shape_Area(Optional ByVal factor As Double = 1) As Double
    Shape_Area = 3 * Radius * Radius * factor
End Function
Private Sub Shape_Grow(ByRef by As Double)
    Radius = Radius + by: by = 0
End Sub
"#;
    let square = "Implements Shape\nPublic Side As Double\nPrivate Property Get Shape_Name() As String\nShape_Name = \"square\"\nEnd Property\nPrivate Function Shape_Area(Optional ByVal factor As Double = 1) As Double\nShape_Area = Side * Side * factor\nEnd Function\nPrivate Sub Shape_Grow(ByRef by As Double)\nSide = Side + by\nEnd Sub";
    let main = r#"
Sub Main()
    Dim c As New Circle, q As New Square, s As Shape, all(1) As Shape, item, by As Double, kept As New Collection
    c.Radius = 2: q.Side = 3
    Set s = c
    Debug.Print s.Name; s.Area; s.Area(2); c.Area
    by = 1: s.Grow by
    Debug.Print c.Radius; by
    Set all(0) = c: Set all(1) = q
    Debug.Print all(0).Area; all(1).Name
    kept.Add q
    For Each item In kept: Debug.Print item.Name; item.Area(10): Next
    Debug.Print TypeOf s Is Shape; TypeOf s Is Circle; TypeOf s Is Square; TypeName(s)
    With s
        Debug.Print .Name
    End With
    Debug.Print CallByName(q, "Side", VbGet)
    CallByName q, "Side", VbLet, 9
    Debug.Print q.Side
End Sub
"#;
    let modules = [
        ("Module1", Standard, main),
        ("Shape", Class, shape),
        ("Circle", Class, circle),
        ("Square", Class, square),
    ];
    let expected = [
        "circle 12  24 own",
        " 3  0 ",
        " 27 square",
        "square 90 ",
        "TrueTrueFalseCircle",
        "circle",
        " 3 ",
        " 9 ",
    ];
    assert_eq!(run_modules(&modules, "Main").unwrap().1, expected);
}

#[test]
fn collections_and_dictionaries_are_complete() {
    let code = r#"
        Dim c As New Collection, d As New Scripting.Dictionary, k, d2 As Object
        c.Add "one", "A": c.Add "three": c.Add "two", After:="A": c.Add "zero", Before:=1
        Debug.Print c(1) & c("a") & c(3) & c.Item(4) & c.Count
        c.Remove "a": Debug.Print c.Count
        d.CompareMode = vbTextCompare
        d.Add "x", 1: d("X") = 2: d.Item("y") = 3
        Debug.Print d.Count & d("x") & d.Exists("Y") & d.CompareMode
        d.Key("y") = "z"
        Debug.Print Join(d.Keys, ",") & d.Items()(1) & d.Keys()(0)
        d.Remove "z": Debug.Print d.Count
        Set d2 = CreateObject("Scripting.Dictionary")
        Set d("sub") = d2
        d("sub")("n") = 5: d!sub!m = 6
        Debug.Print d2.Count; d("sub")("n"); d2!m
        d2(1) = "number": d2("1") = "text": d2(1#) = "same"
        Debug.Print d2.Count; d2(1); d2("1")
        For Each k In d2: Debug.Print k; TypeName(k);: Next
        d.RemoveAll: Debug.Print d.Count
    "#;
    let expected = [
        "zeroonetwothree4",
        " 3 ",
        "22True1",
        "x,z3x",
        " 1 ",
        " 2  5  6 ",
        " 4 sametext",
        "nStringmString 1 Integer1String 0 ",
    ];
    assert_eq!(prints(code), expected);
    assert_eq!(
        fails("Dim c As New Collection\nc.Add 1, \"a\": c.Add 2, \"A\"").0,
        457
    );
    assert_eq!(fails("Dim c As New Collection\nDebug.Print c(\"no\")").0, 5);
    assert_eq!(
        fails("Set d = CreateObject(\"Scripting.Dictionary\")\nd.Remove \"x\"").0,
        32811
    );
}

#[test]
fn patterns_find_and_replace() {
    let code = r#"
        Dim re As Object, m, found, r2 As New RegExp
        Set re = CreateObject("VBScript.RegExp")
        re.Pattern = "(\w+)@(\w+)\.com"
        re.IgnoreCase = True: re.Global = True
        Set found = re.Execute("é Ann@Home.COM, bob@work.com")
        Debug.Print found.Count; found(0).Value; found(0).FirstIndex; found(1).Length; found(1).SubMatches(1)
        For Each m In found: Debug.Print m.SubMatches(0); "-";: Next
        Debug.Print IsEmpty(m)
        Debug.Print re.Replace("ann@home.com x", "$2 at $1$$"); re.Test("none")
        r2.Pattern = "\s+": Debug.Print r2.Replace("a  b  c", " ")
        r2.Global = True: Debug.Print r2.Replace("a  b  c", " ")
        r2.Pattern = "^\d+$": r2.MultiLine = True
        Debug.Print r2.Execute("1" & vbLf & "x" & vbLf & "23").Count; TypeName(r2)
        r2.Pattern = "(a)|(b)": Debug.Print IsEmpty(r2.Execute("b")(0).SubMatches(0))
    "#;
    let expected = [
        " 2 Ann@Home.COM 2  12 work",
        "Ann-bob-True",
        "home at ann$ xFalse",
        "a b  c",
        "a b c",
        " 2 RegExp",
        "True",
    ];
    assert_eq!(prints(code), expected);
    for pattern in ["(a)\\1", "a(?=b)", "(", "[z-a]", "(a{1000}){1000}"] {
        let code = format!(
            "Set r = CreateObject(\"VBScript.RegExp\"): r.Pattern = \"{pattern}\": x = r.Test(\"a\")"
        );
        assert_eq!(fails(&code).0, 5017, "{pattern}");
    }
}

#[test]
fn lists_of_dotnet_grow_and_sort() {
    let code = r#"
        Dim l As Object, i, copy
        Set l = CreateObject("System.Collections.ArrayList")
        Debug.Print l.Add("pear"); l.Add("Fig"); l.Add("apple"); l.Count
        l.Sort: Debug.Print Join(l.ToArray, ",")
        l.Reverse: Debug.Print l(0); l.Item(2); l.Contains("fig"); l.Contains("Fig"); l.IndexOf("apple", 0)
        l.Insert 1, "kiwi": l.Remove "Fig": l.RemoveAt 0: l(0) = "lime"
        For Each i In l: Debug.Print i;: Next
        Debug.Print
        Set copy = l.Clone: l.Clear
        Debug.Print l.Count; copy.Count; TypeName(l)
        l.AddRange Array(3, 1, 2): l.AddRange copy: l.RemoveRange 3, 2: l.Sort
        Debug.Print l(0); l(2); l.GetRange(1, 2).Count
    "#;
    let expected = [
        " 0  1  2  3 ",
        "apple,Fig,pear",
        "pearappleFalseTrue 2 ",
        "limeapple",
        " 0  2 ArrayList",
        " 1  3  2 ",
    ];
    assert_eq!(prints(code), expected);
    let list = "Set l = CreateObject(\"System.Collections.ArrayList\")\n";
    assert_eq!(fails(&format!("{list}Debug.Print l(0)")).0, 9);
    assert_eq!(fails(&format!("{list}l.Add 1: l.Add \"a\": l.Sort")).0, 5);
}

#[test]
fn errors_are_raised_told_and_passed_on() {
    let code = r#"
Sub Main()
    Dim v
    v = CVErr(2042)
    Debug.Print IsError(v); CStr(v); TypeName(v); VarType(v)
    On Error Resume Next
    Err.Raise 9999, "Here", "Mine"
    Debug.Print Err.Number; Err.Source; Err.Description; Err.HelpContext
    Err = 7
    Debug.Print Err; Error(11); Error$
    On Error GoTo 0
    On Error GoTo Outer
    Middle
    Exit Sub
Outer:
    Debug.Print Err.Description
    On Error GoTo -1
    On Error GoTo Second
    Err.Raise vbObjectError + 1, , "second"
Second:
    Debug.Print Err.Description
End Sub
Sub Middle()
    On Error GoTo Failed
    Err.Raise 1000, , "first"
Failed:
    Err.Raise Err.Number, , Err.Description & " again"
End Sub
"#;
    let expected = [
        "TrueError 2042Error 10 ",
        " 9999 HereMine 0 ",
        " 7 Division by zero.Mine",
        "first again",
        "second",
    ];
    assert_eq!(run_code(code).unwrap().1, expected);
}

#[test]
fn addresses_and_files_are_refused_in_plain_words() {
    for (code, what) in [
        ("x = VarPtr(y)", "VarPtr"),
        ("x = StrPtr(\"a\")", "StrPtr"),
        (
            "Call Later(AddressOf Main)\nEnd Sub\nSub Later(p)",
            "AddressOf",
        ),
        ("MkDir \"a\"", "MkDir"),
        ("Name \"a\" As \"b\"", "rename files"),
        ("FileCopy \"a\", \"b\"", "FileCopy"),
        ("Close #1", "close files"),
        ("Print #1, \"a\"", "write to files"),
        ("Line Input #1, s", "read files"),
        ("s = Input(5, #1)", "Input"),
        ("Width #1, 80", "write to files"),
        (
            "Set x = CreateObject(\"System.Collections.SortedList\")",
            "SortedList",
        ),
    ] {
        let fault = run_code(&format!("Sub Main()\n{code}\nEnd Sub")).unwrap_err();
        assert_eq!(fault.number, 70, "{code}: {fault}");
        assert!(fault.text.contains(what), "{code}: {fault}");
    }
}

#[test]
fn procedures_take_arguments_in_every_way() {
    let code = r#"
Option Base 1
Option Compare Text
Private Const A = 2, B As String = "x" & "y", C = A * 3 + &H10
Private Enum Sizes
    Small = -1
    Medium
    Large = Medium + 5
    Huge
End Enum
Sub Main()
    Dim n As Long, v, list(3) As Long, x As Long, y As Long
    Debug.Print C; B; Small; Medium; Large; Sizes.Huge
    n = 1: Change n: Debug.Print n;
    Change (n): Debug.Print n;
    Call Change((n)): Debug.Print n;
    Keep n: Debug.Print n
    Debug.Print Parts(1, , "z"); Parts(first:=3, last:="l"); Parts(4, 5)
    Debug.Print Total(); Total(1, 2, 3); LBound(Array(5, 6)); LBound(list)
    x = 1: y = 2: AddOne x, y: Debug.Print x; y
    FillList list: Debug.Print list(1); list(3)
    Debug.Print "ABC" = "abc"; "b" > "A"; "xAx" Like "?a?"; InStr("ABC", "b")
    Counter: Counter: Debug.Print Counter()
    Index(2) = "two": Debug.Print Index(2)
    v = Array(1, "a", Null): Debug.Print UBound(v); IsNull(v(3))
    Debug.Print IsNull(Choose(5, 1, 2)); IsNull(Switch(False, 1))
    Static kept As Integer
    kept = kept + 1: Debug.Print kept
End Sub
Private Sub Change(value As Long): value = value * 10: End Sub
Private Sub Keep(ByVal value As Long)
    value = 0
End Sub
Function Parts$(first, Optional middle As Variant, Optional last As String = "end")
    If IsMissing(middle) Then middle = "-"
    Parts = first & middle & last & " "
End Function
Function Total(ParamArray values()) As Double
    Dim v
    For Each v In values: Total = Total + v: Next
End Function
Sub AddOne(ParamArray values() As Variant)
    Dim i
    For i = LBound(values) To UBound(values): values(i) = values(i) + 1: Next
End Sub
Sub FillList(ByRef list() As Long)
    Dim i As Long
    For i = LBound(list) To UBound(list): list(i) = i * i: Next i
End Sub
Static Function Counter() As Long
    Dim calls As Long
    calls = calls + 1
    Counter = calls
End Function
Private Property Let Index(at As Long, text As String)
    mText = at & text
End Property
Private Property Get Index(at As Long) As String
    Index = mText & at
End Property
"#;
    let code = code.replace("Private Enum", "Private mText As String\nPrivate Enum");
    let expected = [
        " 22 xy-1  0  5  6 ",
        " 10  10  10  10 ",
        "1-z 3-l 45end ",
        " 0  6  1  1 ",
        " 2  3 ",
        " 1  9 ",
        "TrueTrueTrue 2 ",
        " 2 ",
        "2two2",
        " 3 True",
        "TrueTrue",
        " 1 ",
    ];
    assert_eq!(run_code(&code).unwrap().1, expected);
}

#[test]
fn small_types_overflow_and_values_compare_as_in_vba() {
    for code in [
        "Dim b As Byte: b = 256",
        "Dim i As Integer: i = 40000",
        "x = CLng(3000000000#)",
        "x = 1E+308 * 10",
        "x = CCur(1E+15)",
    ] {
        let fault = run_code(&format!("Sub Main()\n{code}\nEnd Sub")).err();
        assert_eq!(fault.map(|f| f.number), Some(6), "{code}");
    }
    says(&[
        ("TypeName(32767 + 1&) & 200& * 200", "Long40000"),
        ("\"10\" + 5", "15"),
        ("\"10\" + \"5\"", "105"),
        ("\"10\" & 5 * 2", "1010"),
        (
            "(5 = \"5\") & (Empty = 0) & (Empty = \"\") & (True = -1)",
            "TrueTrueTrueTrue",
        ),
        (
            "IsNull(Null + 1) & IsNull(Null = Null) & (Null & \"x\")",
            "TrueTruex",
        ),
        ("(\"9\" > \"10\") & (9 > \"10\")", "TrueFalse"),
        (
            "CInt(0.5) & CInt(1.5) & CInt(-2.5) & CLng(\"1e3\")",
            "02-21000",
        ),
        (
            "CBool(\"True\") & CBool(\"0\") & CBool(2) & CByte(True + 2)",
            "TrueFalseTrue1",
        ),
        ("Null Or True", "True"),
        ("(True + True) & (True Xor False)", "-2True"),
        (
            "1E+15 & \" \" & 1E+16 & \" \" & 0.00001 & \" \" & 1 / 3",
            "1E+15 1E+16 1E-05 0.333333333333333",
        ),
        (
            "1.5! & \" \" & 0.1! & \" \" & CDbl(0.1!)",
            "1.5 0.1 0.100000001490116",
        ),
        (
            "CStr(#1/2/2024#) & CStr(#1/2/2024 13:00#) & CStr(True)",
            "1/2/20241/2/2024 1:00:00 PMTrue",
        ),
    ]);
}

/// Text made of pieces of the language in any order must give an error or a program, and nothing
/// else.
#[test]
fn text_without_any_sense_is_read_without_panics() {
    const PIECES: [&str; 96] = [
        "Sub",
        "End",
        "Function",
        "Property",
        "Get",
        "Let",
        "Set",
        "If",
        "Then",
        "Else",
        "ElseIf",
        "For",
        "Each",
        "In",
        "To",
        "Step",
        "Next",
        "Do",
        "Loop",
        "While",
        "Wend",
        "Until",
        "With",
        "Select",
        "Case",
        "Is",
        "Exit",
        "On",
        "Error",
        "GoTo",
        "GoSub",
        "Resume",
        "Return",
        "Dim",
        "ReDim",
        "Preserve",
        "Static",
        "Const",
        "Enum",
        "Type",
        "As",
        "New",
        "String",
        "*",
        "(",
        ")",
        ",",
        ".",
        "!",
        ":",
        "=",
        ":=",
        "\"a\"",
        "\"",
        "'",
        "Rem",
        "#",
        "#If",
        "#Else",
        "#End If",
        "#Const",
        "[",
        "]",
        "_\n",
        " _",
        "&",
        "&H",
        "&HFF",
        "1",
        "2.5E",
        "1.5e9",
        "%",
        "^",
        "-",
        "Not",
        "Mod",
        "Like",
        "x",
        "y",
        "é",
        "\u{1F600}",
        "Mid",
        "LSet",
        "Erase",
        "Print",
        "Debug.Print",
        "Open",
        "DefInt",
        "A-Z",
        "Declare",
        "Implements",
        "AddressOf",
        "TypeOf",
        "RaiseEvent",
        "Attribute",
        "Option",
    ];
    let mut seed = 11u64;
    let mut next = |count: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % count
    };
    for round in 0..40_000 {
        let mut source = String::from(if round % 2 == 0 { "Sub Main()\n" } else { "" });
        for _ in 0..next(40) {
            source.push_str(PIECES[next(PIECES.len())]);
            source.push_str(["", " ", " ", " ", "\n", "\r\n"][next(6)]);
        }
        if round % 3 == 0 {
            source.push_str("\nEnd Sub");
        }
        let module = Module {
            source,
            ..Module::default()
        };
        let _ = parse(&module, "a = 1 : b");
    }
}

#[test]
fn good_text_with_mistakes_put_in_runs_or_fails_cleanly() {
    let words: Vec<&str> = super::macros::SAMPLES
        .split_inclusive([' ', '\n', '(', ')', ','])
        .collect();
    let mut seed = 5u64;
    let mut next = |count: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % count
    };
    for _ in 0..60 {
        let start = next(words.len().saturating_sub(200).max(1));
        let mut changed: Vec<&str> = words[start..].iter().take(200).copied().collect();
        for _ in 0..3 {
            let (a, b) = (next(changed.len()), next(changed.len()));
            changed.swap(a, b);
        }
        let code = format!("{}\nSub Main()\nEnd Sub", changed.concat());
        let _ = run_code(&code);
    }
}

#[test]
fn a_message_without_a_title_has_the_name_of_the_workbook() {
    let code = r#"Sub Main()
        MsgBox "a"
        MsgBox "b", , "Own"
        x = InputBox("c")
        Stop
    End Sub"#;
    let blank = blank_xlsx(&["Sheet1".into()]).unwrap();
    let xlsm = with_macros(&blank, &[("Module1", ModuleKind::Standard, code)]).unwrap();
    for (file, title) in [("Orders.xlsm", "Orders.xlsm"), ("", "Message")] {
        let mut host = TestHost::default();
        run_macro(&xlsm, file, "Main", &mut host, TEST_LIMITS).unwrap();
        assert_eq!(host.titles, [title, "Own", title, title]);
    }
}
