//! Range members: arrays, relations between cells, letters, splitting, pasting, and inserting, as
//! the macro recorder of Excel writes them.

use super::excel::{Ran, cells, formula, run};
use crate::sheets::model::Area;

/// Runs a macro on an empty sheet with the name "Sheet1".
fn fresh(code: &str) -> Ran {
    run(&format!("Worksheets.Add.Name = \"Sheet1\"\n{code}"))
}

#[test]
fn one_formula_fills_a_range() {
    let ran = fresh(
        r#"
        Range("A1:B3").Value = 2
        Range("C1:C3").Select
        Selection.FormulaArray = "=RC[-2]:R[2]C[-2]*RC[-1]:R[2]C[-1]"
        Debug.Print Range("C2").HasArray, Range("C2").HasSpill, Range("C2").CurrentArray.Address, Range("C3").Value
        Range("D1").FormulaArray = "=SUM(A1:A3*B1:B3)"
        Range("F1").Formula2 = "=SEQUENCE(3)"
        Debug.Print Range("F1").HasSpill, Range("F1").HasArray, Range("F1").SpillingToRange.Address, Range("F3").SpillParent.Address
        Debug.Print Range("C1").FormulaArray, Range("D1").FormulaR1C1, Range("A1:C1").HasFormula
        On Error Resume Next
        Debug.Print Range("A1").CurrentArray.Address
        Debug.Print Err.Description
    "#,
    );
    assert_eq!(
        ran.lines,
        [
            "True          False         $C$1:$C$3      4 ",
            "True          False         $F$1:$F$3     $F$1",
            "=A1:A3*B1:B3  =SUM(RC[-3]:R[2]C[-3]*RC[-2]:R[2]C[-2])   Null",
            "No cells were found.",
        ]
    );
    assert_eq!(cells(&ran.book, "Sheet1", "C1:D3"), "4|12/4|/4|");
    let sheet = &ran.book.sheets[0];
    let array = |row, col| {
        let extra = sheet.cell(row, col).and_then(|c| c.extra.as_ref());
        extra.map(|e| (e.array, e.spills))
    };
    assert_eq!(array(0, 2), Some((Some(Area::new((0, 2), (2, 2))), false)));
    assert_eq!(array(0, 5), Some((Some(Area::new((0, 5), (2, 5))), true)));
}

#[test]
fn cells_before_and_after_a_formula_are_found() {
    let ran = fresh(
        r#"
        Range("A1").Value = 1: Range("A2").Value = 2
        Range("B1").Formula = "=SUM(A1:A2)"
        Range("C1").Formula = "=B1*$D$4"
        Debug.Print Range("C1").DirectPrecedents.Address, Range("C1").Precedents.Address
        Debug.Print Range("A2").DirectDependents.Address, Range("A2").Dependents.Address
        On Error Resume Next
        Debug.Print Range("A1").Precedents.Address
        Debug.Print Err.Description
    "#,
    );
    assert_eq!(
        ran.lines,
        [
            "$B$1,$D$4     $A$1:$A$2,$B$1,$D$4",
            "$B$1          $B$1:$C$1",
            "No cells were found.",
        ]
    );
}

#[test]
fn recorded_letters_get_their_own_look() {
    let ran = fresh(
        r##"
        Range("A1").Select
        ActiveCell.FormulaR1C1 = "Total in EUR"
        With ActiveCell.Characters(Start:=1, Length:=5).Font
            .Name = "Arial"
            .FontStyle = "Bold"
            .Size = 14
            .Strikethrough = False
            .Superscript = False
            .Subscript = False
            .OutlineFont = False
            .Shadow = False
            .Underline = xlUnderlineStyleNone
            .Color = RGB(255, 0, 0)
            .TintAndShade = 0
            .ThemeFont = xlThemeFontNone
        End With
        Range("A1").Characters(10, 3).Font.Superscript = True
        Debug.Print Range("A1").Characters(1, 5).Font.Bold, Range("A1").Characters(6).Font.Bold, Range("A1").Characters.Font.Bold
        Debug.Print Range("A1").Characters(1, 5).Text, Range("A1").Characters.Count
        Range("A1").Characters(7, 2).Text = "of"
        Range("A2").Value = "x2"
        Range("A2").Font.Superscript = True
        Debug.Print Range("A1").Value, Range("A2").Font.Superscript, Range("A1").Characters(1, 1).Font.Size
    "##,
    );
    assert_eq!(
        ran.lines,
        [
            "True          False         Null",
            "Total          12 ",
            "Total of EUR  True           14 ",
        ]
    );
    let sheet = &ran.book.sheets[0];
    let runs = sheet.cell(0, 0).unwrap().rich();
    let texts: Vec<&str> = runs.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(texts, ["Total", " of ", "EUR"]);
    let font = runs[0].font.as_ref().unwrap();
    assert_eq!((&*font.name, font.bold), ("Arial", true));
    assert_eq!(font.color, Some([255, 0, 0]));
    assert_eq!(runs[2].font.as_ref().unwrap().script, 1);
    let style = ran.book.style(sheet.style_at(1, 0));
    assert_eq!(style.font.script, 1);
}

#[test]
fn recorded_texts_are_split() {
    let ran = fresh(
        r##"
        Range("A1").Value = "Oslo;31.12.2024;1.234,5-"
        Range("A2").Value = """a;b"";01.02.2024;7"
        Range("A1:A2").Select
        Selection.TextToColumns Destination:=Range("B1"), DataType:=xlDelimited, _
            TextQualifier:=xlDoubleQuote, ConsecutiveDelimiter:=False, Tab:=True, _
            Semicolon:=True, Comma:=False, Space:=False, Other:=False, _
            FieldInfo:=Array(Array(1, 1), Array(2, 4), Array(3, 1)), _
            DecimalSeparator:=",", ThousandsSeparator:=".", TrailingMinusNumbers:=True
        Range("A4").Value = "AB 007 x"
        Range("A4").TextToColumns Destination:=Range("A4"), DataType:=xlFixedWidth, _
            FieldInfo:=Array(Array(0, 1), Array(3, 2), Array(7, 9)), TrailingMinusNumbers:=True
        Debug.Print Range("C1").Value = DateSerial(2024, 12, 31), Range("D1").Value
    "##,
    );
    assert_eq!(ran.lines, ["True          -1234.5 "]);
    assert_eq!(cells(&ran.book, "Sheet1", "B2:B2"), "a;b");
    assert_eq!(cells(&ran.book, "Sheet1", "A4:C4"), "AB|007|");
}

#[test]
fn special_pastes_take_what_they_should() {
    let ran = fresh(
        r##"
        Range("A1").Value = 1: Range("A2").Value = 2: Range("B1").Value = 5
        Range("C1").Formula = "=A1+$B$1"
        Range("C2").Formula = "=A2+$B$1"
        Range("C1:C2").Copy
        Range("E5").PasteSpecial Paste:=xlPasteFormulas, Operation:=xlNone, SkipBlanks:=False, Transpose:=True
        Range("A1").AddComment "Checked"
        With Range("A2").Validation
            .Delete
            .Add Type:=xlValidateWholeNumber, AlertStyle:=xlValidAlertStop, Operator:=xlLess, Formula1:="=B2"
        End With
        Range("A1:A2").Copy
        Range("H3").PasteSpecial xlPasteValidation
        Range("H3").PasteSpecial xlPasteComments
        Range("J1").Borders(xlEdgeBottom).LineStyle = xlDouble
        Range("A1").Interior.Color = vbYellow
        Range("A1").Borders(xlEdgeTop).LineStyle = xlContinuous
        Range("A1").Copy
        Range("J1").PasteSpecial xlPasteAllExceptBorders
        Debug.Print Range("H3").Comment.Text, Range("J1").Interior.Color = vbYellow
        Debug.Print Range("J1").Borders(xlEdgeTop).LineStyle = xlNone, Range("J1").Borders(xlEdgeBottom).LineStyle = xlDouble
        Debug.Print Cells.SpecialCells(xlCellTypeAllValidation).Address, Range("A2").SpecialCells(xlCellTypeSameValidation).Address
        Application.CutCopyMode = False
    "##,
    );
    assert_eq!(
        ran.lines,
        [
            "Checked       True",
            "True          True",
            "$A$2,$H$4     $A$2"
        ]
    );
    assert_eq!(formula(&ran.book, "Sheet1", "E5"), "E3+$B$1");
    assert_eq!(formula(&ran.book, "Sheet1", "F5"), "F3+$B$1");
    let checks = &ran.book.sheets[0].validations;
    let copy = checks.iter().find(|v| v.areas[0] == Area::cell(3, 7));
    assert_eq!(copy.unwrap().formula1.as_deref(), Some("I4"));
}

#[test]
fn new_rows_look_like_the_side_they_are_told() {
    let ran = fresh(
        r##"
        Rows(1).Interior.Color = vbRed
        Range("A1").Interior.Color = vbRed
        Range("A2").Interior.Color = vbGreen
        Rows("2:2").Select
        Selection.Insert Shift:=xlDown, CopyOrigin:=xlFormatFromRightOrBelow
        Debug.Print Range("A2").Interior.Color = vbGreen
        Rows("2:2").Insert Shift:=xlDown, CopyOrigin:=xlFormatFromLeftOrAbove
        Debug.Print Range("A2").Interior.Color = vbRed
        Range("B2").Interior.Color = vbBlue
        Range("A2").Insert Shift:=xlToRight, CopyOrigin:=xlFormatFromRightOrBelow
        Debug.Print Range("A2").Interior.Color = vbRed, Range("B2").Interior.Color = vbRed, Range("C2").Interior.Color = vbBlue
    "##,
    );
    assert_eq!(
        ran.lines,
        ["True", "True", "True          True          True"]
    );
}

#[test]
fn the_look_on_the_screen_has_the_conditions() {
    let ran = fresh(
        r##"
        Range("A1").Value = 5: Range("A2").Value = 1
        Range("A1:A2").FormatConditions.Add(Type:=xlCellValue, Operator:=xlGreater, Formula1:="=3").Interior.Color = RGB(255, 199, 206)
        Debug.Print Range("A1").DisplayFormat.Interior.Color = RGB(255, 199, 206), Range("A2").DisplayFormat.Interior.ColorIndex = xlNone
        Debug.Print Range("A1").Interior.ColorIndex = xlNone, Range("A1").DisplayFormat.Font.Bold
        Range("A1").Errors(xlNumberAsText).Ignore = True
        Range("A1").ID = "first"
        Debug.Print Range("A1").ID, Range("A1").Text, Range("A1").Value2
        On Error Resume Next
        Range("A1").Justify
        Debug.Print Err.Description
    "##,
    );
    assert_eq!(
        ran.lines,
        [
            "True          True",
            "True          False",
            "first         5              5 ",
            "Text cannot be spread over several cells here. Wrap it with Range.WrapText.",
        ]
    );
}
