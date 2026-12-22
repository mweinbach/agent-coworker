//! The objects of Excel, and the changes that macros leave in the file.

use super::super::ModuleKind::{Document, Standard};
use super::super::*;
use super::{TEST_LIMITS, TestHost};
use crate::sheets::convert::edit_file;
use crate::sheets::edit::parse_ops;
use crate::sheets::model::{Area, Workbook};
use crate::sheets::vba::sample::with_macros;
use crate::sheets::write::blank_xlsx;

/// A workbook with macros, two sheets, and a small table of data.
pub(super) fn sales(code: &str) -> Vec<u8> {
    sales_with(&[("Module1", Standard, code)])
}

pub(super) fn sales_with(modules: &super::Modules) -> Vec<u8> {
    let documents = ["ThisWorkbook", "Sheet1", "Sheet2"].map(|name| (name, Document, ""));
    let xlsm = with_macros(
        &blank_xlsx(&["Data".into(), "Other".into()]).unwrap(),
        &[&documents, modules].concat(),
    )
    .unwrap();
    let rows = serde_json::json!([
        ["Name", "City", "Units", "Price", "Total"],
        ["Pears", "Rome", 4, 2.5, "=C2*D2"],
        ["Apples", "Oslo", 10, 1.25, "=C3*D3"],
        ["Plums", "Rome", 7, 3, "=C4*D4"],
        ["Figs", "Bonn", 1, 8, "=C5*D5"]
    ]);
    let ops = serde_json::json!([{"op": "set", "range": "Data!A1:E5", "values": rows}]);
    save(&xlsm, &ops)
}

pub(super) fn save(bytes: &[u8], ops: &serde_json::Value) -> Vec<u8> {
    let ops = parse_ops(ops).unwrap_or_else(|e| panic!("{e}: {ops}"));
    edit_file(bytes, "a.xlsm", "a.xlsm", &ops, None)
        .unwrap_or_else(|e| panic!("{e}: {ops:?}"))
        .bytes
}

pub(super) struct Ran {
    pub book: Workbook,
    pub bytes: Vec<u8>,
    pub outcome: Outcome,
    pub lines: Vec<String>,
    pub shown: Vec<String>,
}

pub(super) fn run_on(bytes: &[u8], host: TestHost) -> Result<Ran, Fault> {
    let mut host = host;
    let outcome = run_macro(bytes, "Sales.xlsm", "Main", &mut host, TEST_LIMITS)?;
    let bytes = if outcome.ops.is_empty() {
        bytes.to_vec()
    } else {
        save(bytes, &serde_json::to_value(&outcome.ops).unwrap())
    };
    let book = crate::sheets::read(&bytes, "a.xlsm").unwrap();
    Ok(Ran {
        book,
        bytes,
        outcome,
        lines: host.lines,
        shown: host.shown,
    })
}

pub(super) fn run(code: &str) -> Ran {
    let code = format!("Sub Main()\n{code}\nEnd Sub");
    run_on(&sales(&code), TestHost::default()).unwrap_or_else(|f| panic!("{f}"))
}

/// What the cells of an area show, with "|" between cells and "/" between rows.
pub(super) fn cells(book: &Workbook, sheet: &str, area: &str) -> String {
    let sheet = &book.sheets[book.sheet_index(sheet).unwrap()];
    let area = Area::parse(area).unwrap();
    let row = |r: u32| {
        let cell = |c: u32| {
            sheet
                .cell(r, c)
                .map_or(String::new(), |c| book.shown(c).text)
        };
        (area.left..=area.right)
            .map(cell)
            .collect::<Vec<_>>()
            .join("|")
    };
    (area.top..=area.bottom)
        .map(row)
        .collect::<Vec<_>>()
        .join("/")
}

pub(super) fn formula(book: &Workbook, sheet: &str, cell: &str) -> String {
    let at = Area::parse(cell).unwrap();
    let sheet = &book.sheets[book.sheet_index(sheet).unwrap()];
    let cell = sheet.cell(at.top, at.left);
    cell.and_then(|c| c.formula.as_deref())
        .unwrap_or("")
        .to_owned()
}

#[test]
fn cells_are_read_and_written() {
    let ran = run(r##"
        Dim ws As Worksheet, last As Long, i As Long, data
        Set ws = ThisWorkbook.Worksheets("Data")
        last = ws.Cells(ws.Rows.Count, 1).End(xlUp).Row
        Debug.Print last, ws.Range("A1").CurrentRegion.Address, ws.UsedRange.Rows.Count
        For i = 2 To last
            ws.Cells(i, 6).Value = ws.Cells(i, "C") * 2
        Next i
        ws.Range("F1") = "Twice"
        ws.Range("G2:G5").Formula = "=F2+1"
        ws.Range("H2").FormulaR1C1 = "=RC[-1]*R1C3"
        ws.[H1] = "Text"
        ws.Range("H2").ClearContents
        Debug.Print ws.Range("E3").Value, ws.Range("G5").Value, ws.Range("G5").Formula, ws.Range("G5").FormulaR1C1
        data = ws.Range("A2:C3").Value
        Debug.Print UBound(data, 1), UBound(data, 2), data(2, 1)
        data(1, 1) = "Kiwis"
        ws.Range("A2:C3").Value = data
        Sheets("Other").Range("A1:B1").Value = Array("one", "two")
        Sheets(2).Range("A1").Offset(1, 0).Resize(2, 2) = 5
        Debug.Print Application.WorksheetFunction.Sum(ws.Range("C2:C5")), WorksheetFunction.VLookup("Figs", ws.Range("A1:E5"), 4, False)
        Debug.Print ActiveSheet.Name, Application.Intersect(ws.Range("A1:C3"), ws.Range("B2:D9")).Address(False, False)
        Debug.Print Union(ws.Range("A1"), ws.Range("C1:C2")).Address
        Debug.Print Evaluate("SUM(C2:C5)*2"), [C2]
    "##);
    assert_eq!(
        ran.lines,
        [
            " 5            $A$1:$E$5      5 ",
            " 12.5          3            =F5+1         =RC[-1]+1",
            " 2             3            Apples",
            " 22            8 ",
            "Data          B2:C3",
            "$A$1,$C$1:$C$2",
            " 44            4 ",
        ]
    );
    assert_eq!(cells(&ran.book, "Data", "F1:H3"), "Twice||Text/8|9|/20|21|");
    assert_eq!(cells(&ran.book, "Data", "A2:C2"), "Kiwis|Rome|4");
    assert_eq!(cells(&ran.book, "Other", "A1:B3"), "one|two/5|5/5|5");
}

#[test]
fn looks_are_changed() {
    let ran = run(r##"
        With Range("A1:E1")
            .Font.Bold = True
            .Font.Color = RGB(255, 0, 0)
            .Font.Size = 14
            .Interior.Color = vbYellow
            .HorizontalAlignment = xlCenter
            .WrapText = True
            .Borders(xlEdgeBottom).LineStyle = xlContinuous
            .Borders(xlEdgeBottom).Weight = xlThick
        End With
        Range("E2:E5").NumberFormat = "#,##0.00"
        Columns("A").ColumnWidth = 20
        Rows(1).RowHeight = 30
        Columns("B").Hidden = True
        Range("A3").Style = "Good"
        Debug.Print Range("A1").Font.Bold, Range("A1").Font.Color, Range("E2").Text, Range("A1:A2").Font.Bold
        Debug.Print Columns(1).ColumnWidth, Rows(1).RowHeight, Range("A1").Interior.Color = 65535
    "##);
    assert_eq!(
        ran.lines,
        [
            "True           255          10.00         Null",
            " 20            30           True"
        ]
    );
    let sheet = &ran.book.sheets[0];
    let head = ran.book.style(sheet.cell(0, 0).unwrap().style);
    assert!(head.font.bold && head.align.wrap, "{head:?}");
    assert_eq!(cells(&ran.book, "Data", "E2:E3"), "10.00/12.50");
    assert!(sheet.column(1).unwrap().hidden);
}

#[test]
fn rows_and_cells_move() {
    let ran = run(r##"
        Rows(3).Delete
        Rows("2:3").Insert
        Range("A2").Value = "new"
        Columns("B").Delete Shift:=xlToLeft
        Range("A4:B4").Copy Destination:=Sheets("Other").Range("C3")
        Range("A5").Cut Sheets("Other").Range("A9")
        Range("D4").Copy
        Range("F4:F5").PasteSpecial Paste:=xlPasteValues
        Application.CutCopyMode = False
        Range("H1").Value = 1: Range("H2").Value = 3
        Range("H1:H2").AutoFill Range("H1:H5")
        Range("I1") = "Mon": Range("I1").AutoFill Destination:=Range("I1:I3"), Type:=xlFillDefault
        Range("A6").Insert Shift:=xlDown
    "##);
    let book = &ran.book;
    assert_eq!(
        cells(book, "Data", "A1:D5"),
        "Name|Units|Price|Total/new|||/|||/Pears|4|2.5|10/|7|3|21"
    );
    assert_eq!(cells(book, "Data", "A6:B7"), "|1/Figs|");
    assert_eq!(formula(book, "Data", "D5"), "B5*C5");
    assert_eq!(cells(book, "Data", "F4:F5"), "10/10");
    assert_eq!(formula(book, "Data", "F4"), "");
    assert_eq!(cells(book, "Data", "H1:I5"), "1|Mon/3|Tue/5|Wed/7|/9|");
    assert_eq!(cells(book, "Other", "C3:D3"), "Pears|4");
    assert_eq!(cells(book, "Other", "A9"), "Plums");
}

#[test]
fn data_is_sorted_filtered_found_and_replaced() {
    let ran = run(r##"
        Dim hit As Range, first As String, n
        Range("A1:E5").Sort Key1:=Range("C1"), Order1:=xlDescending, Header:=xlYes
        Debug.Print Range("A2"), Range("A5")
        Set hit = Columns("B").Find("Rome", LookAt:=xlWhole)
        first = hit.Address
        Do
            n = n + 1
            Set hit = Columns("B").FindNext(hit)
        Loop While Not hit Is Nothing And hit.Address <> first
        Debug.Print n, first, Cells.Find("nothing here") Is Nothing
        Range("B:B").Replace "Rome", "Roma", xlWhole
        Range("A1").AutoFilter Field:=2, Criteria1:="Roma"
        Debug.Print Range("A1:A5").SpecialCells(xlCellTypeVisible).Count
        Debug.Print WorksheetFunction.Subtotal(103, Range("A2:A5"))
        ActiveSheet.AutoFilterMode = False
        With ActiveSheet.Sort
            .SortFields.Clear
            .SortFields.Add Key:=Range("B2:B5"), Order:=xlAscending
            .SortFields.Add Key:=Range("A2:A5"), Order:=xlAscending
            .SetRange Range("A1:E5")
            .Header = xlYes
            .Apply
        End With
        Range("G1:G4").Value = WorksheetFunction.Transpose(Array("a", "b", "a", "c"))
        Range("G1:G4").RemoveDuplicates Columns:=1, Header:=xlNo
    "##);
    assert_eq!(
        ran.lines,
        [
            "Apples        Figs",
            " 2            $B$3          True",
            " 3 ",
            " 2 "
        ]
    );
    assert_eq!(
        cells(&ran.book, "Data", "A1:B5"),
        "Name|City/Figs|Bonn/Apples|Oslo/Pears|Roma/Plums|Roma"
    );
    assert_eq!(cells(&ran.book, "Data", "E2:E5"), "8/12.5/10/21");
    assert_eq!(cells(&ran.book, "Data", "G1:G4"), "a/b/c/");
}

#[test]
fn sheets_names_tables_and_charts() {
    let ran = run(r##"
        Dim ws As Worksheet, t As ListObject, c As ChartObject
        Set ws = Worksheets.Add(After:=Worksheets(Worksheets.Count))
        ws.Name = "Report"
        ws.Range("A1").Value = "Total"
        ws.Range("B1").Formula = "=SUM(Data!E2:E5)"
        ws.Tab.Color = RGB(0, 128, 0)
        Sheets("Data").Copy After:=Sheets("Data")
        ActiveSheet.Name = "Backup"
        Names.Add Name:="Units", RefersTo:="=Data!$C$2:$C$5"
        Debug.Print WorksheetFunction.Sum(Range("Units")), Names("Units").RefersTo
        Sheets("Data").Activate
        Set t = ActiveSheet.ListObjects.Add(xlSrcRange, Range("A1:E5"), , xlYes)
        t.Name = "Sales"
        Debug.Print t.Range.Address, t.ListRows.Count, t.ListColumns("Units").DataBodyRange.Address
        t.ListRows.Add.Range.Cells(1, 1).Value = "Dates"
        Debug.Print t.DataBodyRange.Rows.Count
        Set c = ActiveSheet.ChartObjects.Add(Left:=300, Top:=10, Width:=320, Height:=200)
        c.Chart.ChartType = xlColumnClustered
        c.Chart.SetSourceData Range("A1:A5,C1:C5")
        c.Chart.HasTitle = True
        c.Chart.ChartTitle.Text = "Units sold"
        Application.DisplayAlerts = False
        Sheets("Other").Delete
        For Each ws In Worksheets: Debug.Print ws.Name;: Next
        Debug.Print
        Range("A1:B1").Offset(9).Merge
        ActiveWindow.FreezePanes = False
        Range("A2").Select
        ActiveWindow.FreezePanes = True
    "##);
    assert_eq!(
        ran.lines,
        [
            " 22           =Data!$C$2:$C$5",
            "$A$1:$E$5      4            $C$2:$C$5",
            " 5 ",
            "DataBackupReport",
        ]
    );
    let book = &ran.book;
    let names: Vec<_> = book.sheets.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Data", "Backup", "Report"]);
    assert_eq!(cells(book, "Report", "A1:B1"), "Total|51.5");
    assert_eq!(book.sheets[0].tables.len(), 1);
    assert_eq!(
        (
            book.sheets[0].tables[0].name.as_str(),
            book.sheets[0].tables[0].area
        ),
        ("Sales", Area::parse("A1:E6").unwrap())
    );
    assert_eq!(book.sheets[0].merges, [Area::parse("A10:B10").unwrap()]);
    assert_eq!(ran.outcome.sheet, "Data");
}

#[test]
fn messages_and_questions_reach_the_person() {
    let code = r##"
Sub Main()
    Dim answer, name As String
    answer = MsgBox("Go on?", vbYesNo + vbQuestion, "Check")
    If answer = vbNo Then Debug.Print "no"
    name = InputBox("Your name?", "Name", "Sam")
    Debug.Print name
    answer = Application.InputBox("How many?", Type:=1)
    Debug.Print TypeName(answer), answer
    MsgBox "Done, " & name
End Sub
"##;
    let host = TestHost {
        buttons: vec![Button::Ok, Button::No],
        answers: vec![Some("12".into()), None],
        ..TestHost::default()
    };
    let ran = run_on(&sales(code), host).unwrap();
    assert_eq!(ran.shown, ["Go on?", "Your name?", "How many?", "Done, "]);
    assert_eq!(ran.lines, ["no", "", "Double         12 "]);
}

#[test]
fn the_project_stays_the_same_and_errors_change_nothing() {
    let bytes = sales("Sub Main()\nRange(\"A1\") = 5\nSheets.Add\nEnd Sub");
    let project = |bytes: &[u8]| {
        let mut package = crate::sheets::package::Package::open(bytes).unwrap();
        package.bytes("xl/vbaProject.bin").unwrap().unwrap()
    };
    let ran = run_on(&bytes, TestHost::default()).unwrap();
    assert_eq!(cells(&ran.book, "Data", "A1"), "5");
    assert!(project(&bytes) == project(&ran.bytes));

    let code = "Sub Main()\n  Range(\"A1\") = 5\n  Sheets(\"Nowhere\").Range(\"A1\") = 1\nEnd Sub";
    let fault = run_on(&sales(code), TestHost::default()).err().unwrap();
    assert_eq!((fault.number, fault.place.unwrap().line), (9, 3));
}

#[test]
fn a_person_can_stop_a_macro_that_ignores_errors() {
    let code =
        "Sub Main()\nOn Error Resume Next\nDo\nRange(\"A1\") = 1\nDebug.Print 1\nLoop\nEnd Sub";
    let host = TestHost {
        lines_until_stop: Some(3),
        ..TestHost::default()
    };
    let fault = run_on(&sales(code), host).err().unwrap();
    assert_eq!(fault.kind, FaultKind::Stopped);
}

#[test]
fn events_are_never_run() {
    let events = "Private Sub Workbook_Open()\nMsgBox 1\nEnd Sub\nPrivate Sub Workbook_SheetChange(ByVal s As Object, ByVal t As Range)\nMsgBox 2\nEnd Sub";
    let main = "Sub Auto_Open()\nMsgBox 3\nEnd Sub\nSub Main()\nRange(\"A1\").Value = 1\nSheets(1).Activate\nEnd Sub";
    let xlsm = with_macros(
        &blank_xlsx(&["Data".into()]).unwrap(),
        &[
            ("ThisWorkbook", Document, events),
            ("Module1", Standard, main),
        ],
    )
    .unwrap();
    let ran = run_on(&xlsm, TestHost::default()).unwrap();
    assert_eq!(ran.shown, [""; 0]);
}

#[test]
fn macros_are_listed_for_a_person() {
    let code = "Public Sub Two()\nEnd Sub\nPrivate Sub Hidden()\nEnd Sub\nSub Needs(x)\nEnd Sub\nFunction F()\nEnd Function\nSub Three\nEnd Sub";
    let project = read_project(&sales(code)).unwrap().unwrap();
    let names: Vec<_> = macros(&project)
        .iter()
        .map(|m| (m.full_name(), m.line))
        .collect();
    assert_eq!(
        names,
        [
            ("Module1.Two".to_owned(), 1),
            ("Module1.Three".to_owned(), 9)
        ]
    );
}

/// A macro sees the same values while it runs as the file has at the end.
#[test]
fn live_values_match_the_saved_file() {
    let ran = run(r##"
        Dim i As Long, r As Long, c As Long
        For i = 1 To 200
            Cells(i, 10).Value = i
            Cells(i, 11).Formula = "=J" & i & "^2+SUM(C2:C5)"
        Next
        Range("C2").Value = 100
        Rows(5).Insert
        Range("J3:K8").Copy Range("M1")
        Range("K100").Copy Range("L100")
        For i = 199 To 1 Step -2: If Cells(i, 10).Value Mod 3 = 0 Then Rows(i).Delete
        Next
        For r = 1 To 130: For c = 10 To 15: Debug.Print Cells(r, c).Text & "|";: Next: Debug.Print: Next
    "##);
    let saved = cells(&ran.book, "Data", "J1:O130");
    let live: Vec<_> = ran
        .lines
        .iter()
        .map(|l| l.strip_suffix('|').unwrap())
        .collect();
    assert_eq!(live.join("/"), saved);
}

/// Loops over many cells stay in memory, and become few operations where that is possible.
#[test]
fn many_small_changes_become_few_operations() {
    let ran = run(r##"
        Dim i As Long
        For i = 1 To 3000
            Cells(i, 10).Value = i
            Cells(i, 11).Formula = "=J" & i & "*2"
            Cells(i, 12).Interior.Color = vbRed
        Next
        For i = 3000 To 2951 Step -1
            If Cells(i, 11).Value Mod 4 = 0 Then Rows(i).Delete
        Next
        Debug.Print Cells(Rows.Count, 10).End(xlUp).Row
    "##);
    assert_eq!(ran.lines, [" 2975 "]);
    assert_eq!(ran.outcome.ops.len(), 28);
}

#[test]
fn rows_move_with_tables_names_and_merged_cells() {
    let ran = run(r##"
        Dim r As Range
        ActiveSheet.ListObjects.Add(xlSrcRange, Range("A1:E5"), , xlYes).Name = "Sales"
        Names.Add "Units", "=Data!$C$2:$C$5"
        Range("G8:H8").Merge
        Set r = Range("A5")
        Range("G1").Formula = "=SUM(Sales[Units])+SUM(Units)"
        Debug.Print Range("G1").Value
        Rows(3).Delete
        Debug.Print Range("G1").Value, r.Address, ActiveSheet.ListObjects(1).Range.Address
        Rows(1).Insert
        Debug.Print Range("G2").Value, Names("Units").RefersTo, Range("H8").MergeArea.Address
        Range("G8").Value = "x"
        Range("H8").Value = "lost"
    "##);
    let expected = [
        " 44 ",
        " 24           $A$4          $A$1:$E$4",
        " 24           =Data!$C$3:$C$5             $G$8:$H$8",
    ];
    assert_eq!(ran.lines, expected);
    assert_eq!(cells(&ran.book, "Data", "G2:H2"), "24|");
    assert_eq!(cells(&ran.book, "Data", "G8:H8"), "x|");
    let sheet = &ran.book.sheets[0];
    assert_eq!(sheet.tables[0].area, Area::parse("A2:E5").unwrap());
}

/// Macros as people record and write them.
#[test]
fn typical_macros_run() {
    let run_all = |code: &str| {
        let ran = run_on(&sales(code), TestHost::default());
        ran.unwrap_or_else(|f| panic!("{f}"))
    };
    let recorded = r##"Sub Main()
    Range("A1:E1").Select
    Selection.Font.Bold = True
    With Selection.Interior
        .Pattern = xlSolid
        .PatternColorIndex = xlAutomatic
        .ThemeColor = xlThemeColorAccent1
        .TintAndShade = 0.799981688894314
        .PatternTintAndShade = 0
    End With
    With Selection.Font
        .Name = "Arial"
        .Superscript = False
        .Underline = xlUnderlineStyleNone
        .Color = -16383844
        .ThemeFont = xlThemeFontNone
    End With
    Selection.Borders(xlDiagonalDown).LineStyle = xlNone
    With Selection.Borders(xlEdgeLeft)
        .LineStyle = xlContinuous
        .ColorIndex = 0
        .Weight = xlThin
    End With
    Columns("A:A").EntireColumn.AutoFit
    Range("C2").Select
    ActiveCell.FormulaR1C1 = "5"
    ActiveCell.Offset(1, 0).Range("A1").Select
    ActiveWindow.SmallScroll Down:=-3
    Selection.End(xlDown).Select
    Debug.Print ActiveCell.Address
End Sub"##;
    let ran = run_all(recorded);
    assert_eq!(ran.lines, ["$C$5"]);
    let style = ran.book.style(ran.book.sheets[0].cell(0, 0).unwrap().style);
    assert_eq!(style.font.color, Some([0x9C, 0, 0x06]));
    assert_eq!(ran.outcome.selection, Area::parse("C5"));

    let report = r##"Sub Main()
    Dim src As Worksheet, dst As Worksheet, dict As Object, r As Long
    Set src = ThisWorkbook.Sheets("Data")
    Application.ScreenUpdating = False: Application.Calculation = xlCalculationManual
    On Error Resume Next
    Application.DisplayAlerts = False
    ThisWorkbook.Sheets("Summary").Delete
    On Error GoTo 0
    Set dst = ThisWorkbook.Sheets.Add(After:=Sheets(Sheets.Count)): dst.Name = "Summary"
    Set dict = CreateObject("Scripting.Dictionary")
    For r = 2 To src.Range("A" & src.Rows.Count).End(xlUp).Row
        If Not dict.Exists(src.Cells(r, 2).Value) Then dict.Add src.Cells(r, 2).Value, 0
        dict(src.Cells(r, 2).Value) = dict(src.Cells(r, 2).Value) + src.Cells(r, 3).Value
    Next r
    dst.Range("A1:B1").Value = Array("City", "Units")
    dst.Range("A2").Resize(dict.Count, 1).Value = Application.Transpose(dict.Keys)
    dst.Range("B2").Resize(dict.Count, 1).Value = Application.Transpose(dict.Items)
    dst.ListObjects.Add(xlSrcRange, dst.Range("A1").CurrentRegion, , xlYes).Name = "Cities"
    Debug.Print Join(Application.Transpose(dst.Range("A2:A4").Value), "+")
End Sub"##;
    let ran = run_all(report);
    assert_eq!(ran.lines, ["Rome+Oslo+Bonn"]);
    assert_eq!(
        cells(&ran.book, "Summary", "A1:B4"),
        "City|Units/Rome|11/Oslo|10/Bonn|1"
    );

    let table = r##"Sub Main()
    Dim lo As ListObject, r As ListRow
    Set lo = ActiveSheet.ListObjects.Add(1, Range("A1:E5"), , 1): lo.Name = "T"
    Set r = lo.ListRows.Add
    r.Range(1, 1).Value = "New": r.Range.Cells(1, 3) = 3
    Debug.Print WorksheetFunction.Sum(lo.ListColumns("Units").DataBodyRange), Range("T[Units]").Count
    Range("A2:E2").Delete
    lo.ListColumns.Add.Name = "Extra"
    lo.Sort.SortFields.Add lo.ListColumns(1).Range: lo.Sort.Header = xlYes: lo.Sort.Apply
    For Each r In lo.ListRows: Debug.Print r.Range(1).Value & " ";: Next
End Sub"##;
    let ran = run_all(table);
    assert_eq!(ran.lines, [" 25            5 ", "Apples Figs New Plums "]);
    assert_eq!(
        ran.book.sheets[0].tables[0].area,
        Area::parse("A1:F5").unwrap()
    );
}

/// Macros made of random pieces fail or work, but never bring the app down.
#[test]
fn random_macros_never_panic() {
    const PIECES: &[&str] = &[
        "Sub",
        "End Sub",
        "If",
        "Then",
        "Else",
        "End If",
        "For",
        "Next",
        "Do",
        "Loop",
        "While",
        "With",
        "End With",
        "Dim",
        "ReDim",
        "As",
        "Long",
        "String",
        "Set",
        "=",
        "(",
        ")",
        ",",
        ".",
        ":",
        "&",
        "+",
        "-",
        "*",
        "/",
        "\\",
        "^",
        "Mod",
        "<",
        ">",
        "!",
        "1",
        "2.5",
        "-1",
        "1E308",
        "&HFF",
        "\"a\"",
        "\"A1:B2\"",
        "x",
        "y",
        "i",
        "Range",
        "Cells",
        "Rows",
        "Columns",
        "ActiveSheet",
        "Selection",
        "Offset",
        "Resize",
        "Value",
        "Formula",
        "Delete",
        "Insert",
        "Copy",
        "Font",
        "Bold",
        "Sort",
        "Find",
        "Array",
        "Split",
        "Mid",
        "Format",
        "Date",
        "On Error Resume Next",
        "GoTo",
        "Exit",
        "Select Case",
        "Case",
        "End Select",
        "Debug.Print",
        "\n",
        "\n",
        "\n",
        "\n",
        "_\n",
        "'",
        "#1/1/2024#",
        "Nothing",
        "Null",
        "Empty",
        "New",
        "Collection",
        "Add",
        "Count",
        "Item",
        "[A1]",
        "Worksheets",
        "Union",
        "End",
        "xlUp",
        "1 To 3",
        "5000000",
        "Is",
        "Not",
        "Merge",
        "AutoFill",
        "Name",
        "Replace",
        "String(9,\"x\")",
        "DateAdd",
        "WorksheetFunction",
        "Sum",
    ];
    let mut seed = 11u64;
    let mut next = |limit: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % limit
    };
    let good = [
        "For i = 1 To 5: Cells(i, 1).Value = Range(\"C2\").Offset(i, 0).Value * 2: Next",
        "Range(\"A1:E5\").Sort Key1:=Range(\"B1\"), Order1:=xlAscending, Header:=xlYes",
        "x = Split(\"a b c\", \" \"): Debug.Print Format(x(1), \"0.00\"), Mid(\"abc\", 2, 1)",
        "With Range(\"A2\").Resize(2, 2): .Copy Range(\"H9\"): .Font.Bold = True: .Offset(1).Delete xlUp: End With",
        "Range(\"B2:B3\").Insert xlDown: Columns(2).Delete: Rows(\"2:3\").Insert: Range(\"A1:B1\").Merge",
        "Set r = Cells.Find(\"Rome\"): r.EntireRow.Delete: Range(\"A1\").CurrentRegion.AutoFilter 1, \"P*\"",
    ];
    let limits = Limits::new(20_000, std::time::Duration::from_secs(5));
    let mut finished = 0;
    for round in 0..1500 {
        let mut words: Vec<&str> = if round % 3 == 0 {
            (0..next(40)).map(|_| PIECES[next(PIECES.len())]).collect()
        } else {
            good[next(good.len())]
                .split_inclusive([' ', '(', ')', ',', '.', ':'])
                .collect()
        };
        for _ in 0..next(4) {
            let at = next(words.len() + 1);
            words.insert(at, PIECES[next(PIECES.len())]);
            words.remove(next(words.len()));
        }
        // At the end, the macro tells what it sees, which has to be what the file has.
        let look = "Debug.Print\nFor r_ = 1 To 12: For c_ = 1 To 12: Debug.Print Sheets(\"Data\").Cells(r_, c_).Text;\nDebug.Print \"|\";: Next: Debug.Print: Next";
        let code = words.join(if round % 3 == 0 { " " } else { "" });
        let code = format!("Sub Main()\n{code}\n{look}\nEnd Sub");
        let bytes = sales(&code);
        let mut host = TestHost::default();
        match run_macro(&bytes, "a.xlsm", "Main", &mut host, limits) {
            Ok(outcome) => {
                finished += 1;
                let ops = serde_json::to_value(&outcome.ops).unwrap();
                let bytes = if outcome.ops.is_empty() {
                    bytes
                } else {
                    save(&bytes, &ops)
                };
                let book = crate::sheets::read(&bytes, "a.xlsm").unwrap();
                // Some macros end early, or remove the sheet.
                if host.lines.len() < 13 || book.sheet_index("Data").is_none() {
                    continue;
                }
                let live: Vec<_> = host.lines.iter().rev().take(12).rev().collect();
                let live: Vec<_> = live.iter().map(|l| l.trim_end_matches('|')).collect();
                let saved = cells(&book, "Data", "A1:L12");
                let saved: Vec<_> = saved.split('/').map(|l| l.trim_end_matches('|')).collect();
                assert_eq!(live, saved, "{code}\n{ops:#}");
            }
            Err(fault) => assert!(!fault.text.contains("mistake in this app"), "{code}"),
        }
    }
    assert!(finished > 100, "{finished}");
}

#[test]
fn pivot_tables_move_with_their_rows_and_are_not_written_over() {
    let with_pivot = |code: &str| {
        let ops = serde_json::json!([{"op": "create_pivot", "source": "Data!A1:C5",
            "at": "Other!A3", "rows": ["City"], "values": ["Units"]}]);
        save(&sales(&format!("Sub Main()\n{code}\nEnd Sub")), &ops)
    };
    let file = with_pivot(
        "Sheets(\"Other\").Rows(\"1:2\").Insert\nSheets(\"Other\").Range(\"A1\") = \"Top\"",
    );
    let before = crate::sheets::read(&file, "a.xlsm").unwrap();
    let ran = run_on(&file, TestHost::default()).unwrap_or_else(|f| panic!("{f}"));
    let place = |book: &Workbook| book.sheets[1].pivots[0].area;
    let (old, new) = (place(&before), place(&ran.book));
    assert_eq!((new.top, new.bottom), (old.top + 2, old.bottom + 2));
    let sums = |book: &Workbook, area: Area| cells(book, "Other", &area.to_string());
    assert_eq!(sums(&ran.book, new), sums(&before, old));
    assert_eq!(cells(&ran.book, "Other", "A1"), "Top");

    for code in [
        "Sheets(\"Other\").Range(\"B4\") = 1",
        "Sheets(\"Other\").Rows(5).Insert",
        "Sheets(\"Other\").Rows(5).Delete",
    ] {
        let fault = run_on(&with_pivot(code), TestHost::default());
        let fault = fault.err().unwrap_or_else(|| panic!("{code} was allowed"));
        assert!(fault.to_string().contains("ivot"), "{code}: {fault}");
    }
}
