//! Notes, shapes, tables, names, pages, protection, and windows, mostly with texts as the macro
//! recorder writes them.

use super::super::ModuleKind::Standard;
use super::TestHost;
use super::excel::{Ran, cells, formula, run, run_on, sales, save};
use crate::sheets::model::{Area, CellFill, DrawingKind, Placement, Shape, Sheet, Visibility};

/// Runs a macro and gives the text of the error that stops it.
fn stopped(code: &str) -> String {
    let code = format!("Sub Main()\n{code}\nEnd Sub");
    match run_on(&sales(&code), TestHost::default()) {
        Ok(_) => panic!("The macro was not stopped: {code}"),
        Err(fault) => fault.text,
    }
}

fn sheet<'a>(ran: &'a Ran, name: &str) -> &'a Sheet {
    &ran.book.sheets[ran.book.sheet_index(name).unwrap()]
}

fn shape(ran: &Ran, at: usize) -> &Shape {
    match &sheet(ran, "Data").drawings[at].kind {
        DrawingKind::Shape(shape) => shape,
        other => panic!("{other:?}"),
    }
}

fn first_style<'a>(ran: &'a Ran, cell: &str) -> &'a crate::sheets::model::Style {
    let area = Area::parse(cell).unwrap();
    ran.book
        .style(sheet(ran, "Data").style_at(area.top, area.left))
}

#[test]
fn notes_are_written_read_and_removed() {
    let ran = run(r#"
        Range("B2").AddComment
        Range("B2").Comment.Visible = False
        Range("B2").Comment.Text Text:="Max:" & Chr(10) & "Check this"
        With Range("C3").AddComment("Old")
            .Text "New ", 1, False
            .Shape.TextFrame.AutoSize = True
            .Shape.Width = 120
            .Visible = True
        End With
        Range("D4").NoteText "By NoteText"
        Range("E5").AddComment "Gone"
        Dim c As Comment
        For Each c In ActiveSheet.Comments
            Debug.Print c.Parent.Address, c.Text
        Next
        ActiveSheet.Comments(4).Delete
        Debug.Print ActiveSheet.Comments.Count, Range("E5").Comment Is Nothing
        Debug.Print Range("D4").NoteText(Start:=4, Length:=4)
    "#);
    assert_eq!(ran.lines[1], "$C$3          New Old");
    assert_eq!(ran.lines[4..], [" 3            True", "Note"]);
    let notes = &sheet(&ran, "Data").comments;
    let texts: Vec<&str> = notes.iter().map(|c| &*c.text).collect();
    assert_eq!(texts, ["Max:\nCheck this", "New Old", "By NoteText"]);
    assert!(notes[1].is_shown && !notes[0].is_shown);
    assert_eq!(notes[1].size.unwrap().0, 120.0);
    let error = stopped("Range(\"A1\").AddCommentThreaded \"Hi\"");
    assert!(error.contains("Range.AddComment"), "{error}");
}

#[test]
fn recorded_shapes_are_drawn() {
    let ran = run(r#"
        ActiveSheet.Shapes.AddShape(msoShapeRoundedRectangle, 200, 50, 120, 40).Select
        With Selection.ShapeRange.Fill
            .Visible = msoTrue
            .ForeColor.ObjectThemeColor = msoThemeColorAccent2
            .ForeColor.TintAndShade = 0
            .ForeColor.Brightness = 0
            .Transparency = 0.25
            .Solid
        End With
        With Selection.ShapeRange.Line
            .Visible = msoTrue
            .ForeColor.RGB = RGB(255, 0, 0)
            .Weight = 2.25
            .DashStyle = msoLineDash
        End With
        Selection.ShapeRange.TextFrame2.TextRange.Characters.Text = "Start"
        With Selection.ShapeRange.TextFrame2.TextRange.Characters(1, 5).ParagraphFormat
            .FirstLineIndent = 0
            .Alignment = msoAlignCenter
        End With
        With Selection.ShapeRange.TextFrame2.TextRange.Characters(1, 5).Font
            .NameComplexScript = "+mn-cs"
            .Bold = msoTrue
            .Fill.Visible = msoTrue
            .Fill.ForeColor.RGB = vbWhite
            .Size = 14
        End With
        Selection.ShapeRange.TextFrame2.VerticalAnchor = msoAnchorMiddle
        Selection.OnAction = "Main"
        Selection.Name = "Go"
        ActiveSheet.Shapes("Go").IncrementLeft 10
        ActiveSheet.Shapes.AddShape(msoShapeOval, 10, 200, 20, 20).ShapeStyle = msoShapeStylePreset10
        ActiveSheet.Shapes("Go").AlternativeText = "Starts the report"
        ActiveSheet.Shapes("Go").Placement = xlFreeFloating
        ActiveSheet.Shapes.AddConnector(msoConnectorStraight, 10, 20, 110, 70).Select
        Selection.ShapeRange.Line.EndArrowheadStyle = msoArrowheadTriangle
        Range("A1").Select
        Debug.Print ActiveSheet.Shapes.Count, ActiveSheet.Shapes("Go").Left, ActiveSheet.Shapes("Go").Type
        Debug.Print TypeName(Selection), ActiveSheet.Shapes("Go").TopLeftCell.Address
    "#);
    assert_eq!(ran.lines[0], " 3             210           1 ");
    assert_eq!(ran.lines[1], "Range         $E$4");
    let go = shape(&ran, 0);
    assert_eq!((&*go.outline, &*go.text), ("roundRect", "Start"));
    assert_eq!(go.fill, Some(ran.book.theme.colors[5]));
    assert_eq!((go.line, go.weight), (Some([255, 0, 0]), 2.25));
    assert_eq!((go.color, go.size), (Some([255; 3]), Some(14.0)));
    assert!(go.bold && go.is_centered && (go.transparency - 0.25).abs() < 0.001);
    assert_eq!(go.dash.as_deref(), Some("dash"));
    let own = &sheet(&ran, "Data").drawings[0];
    assert_eq!((&*own.name, own.setup.placement), ("Go", Placement::Free));
    assert_eq!(own.setup.alt_text, "Starts the report");
    assert_eq!(own.setup.macro_name.as_deref(), Some("[0]!Main"));
    assert_eq!(shape(&ran, 1).fill, Some(ran.book.theme.colors[5]));
    assert_eq!(shape(&ran, 1).color, Some([255; 3]));
    let line = shape(&ran, 2);
    assert!(line.is_line && line.arrows[1] && !line.arrows[0]);
    // All of it is one operation for each shape.
    let made = ran.outcome.ops.iter().filter(|op| op["op"] == "add_shape");
    assert_eq!(made.count(), 3);
}

#[test]
fn shapes_of_the_file_change_and_keep_the_rest() {
    let code = r#"Sub Main()
        Dim s As Shape
        For Each s In ActiveSheet.Shapes
            If s.Type = msoTextBox Then s.TextFrame.Characters.Text = "Now " & s.TextFrame.Characters.Text
        Next
        With ActiveSheet.Shapes.Range(Array("Box", "Dot"))
            .Fill.ForeColor.RGB = RGB(0, 128, 0)
            .Top = 30
        End With
        ActiveSheet.Shapes("Dot").ZOrder msoSendToBack
        ActiveSheet.Shapes("Dot").Rotation = 45
        ActiveSheet.Shapes("Old").Delete
        With ActiveSheet.Shapes("Dot").Duplicate
            .Name = "Second"
            .Visible = msoFalse
        End With
        ActiveSheet.Shapes("Box").LockAspectRatio = msoTrue
        ActiveSheet.Shapes("Box").Width = 200
        Debug.Print ActiveSheet.Shapes("Box").Height, ActiveSheet.Shapes.Count
        Debug.Print ActiveSheet.TextBoxes.Count, ActiveSheet.TextBoxes("Box").Text
    End Sub"#;
    let bytes = save(
        &sales(code),
        &serde_json::json!([
            {"op": "add_shape", "type": "text_box", "at": "Data!G2", "width": 100, "height": 50, "name": "Box", "text": "Hello"},
            {"op": "add_shape", "type": "ellipse", "at": "Data!G8", "width": 40, "height": 40, "name": "Dot"},
            {"op": "add_shape", "type": "star5", "at": "Data!G12", "name": "Old"},
        ]),
    );
    let ran = run_on(&bytes, TestHost::default()).unwrap_or_else(|f| panic!("{f}"));
    assert_eq!(ran.lines, [" 100           3 ", " 1            Now Hello"]);
    let own = sheet(&ran, "Data");
    let names: Vec<&str> = own.drawings.iter().map(|d| &*d.name).collect();
    assert_eq!(names, ["Dot", "Box"]);
    assert_eq!(own.hidden_drawings[0].name, "Second");
    assert_eq!(own.drawings[0].setup.rotation, 45.0);
    assert_eq!(shape(&ran, 1).text, "Now Hello");
    assert_eq!(shape(&ran, 1).fill, Some([0, 128, 0]));
}

#[test]
fn buttons_and_text_boxes_can_be_added_the_old_way() {
    let ran = run(r#"
        ActiveSheet.Buttons.Add(300, 20, 90, 25).Select
        Selection.OnAction = "'Sales.xlsm'!Main"
        Selection.Characters.Text = "Run it"
        With ActiveSheet.Shapes.AddTextbox(msoTextOrientationHorizontal, 300, 80, 90, 25)
            .TextFrame.Characters.Text = "Note"
            .Line.Visible = msoFalse
        End With
        ActiveSheet.Shapes.AddFormControl xlButtonControl, 300, 120, 90, 25
        Debug.Print ActiveSheet.Buttons.Count
    "#);
    assert_eq!(ran.lines, [" 2 "]);
    assert_eq!(shape(&ran, 0).text, "Run it");
    assert_eq!(sheet(&ran, "Data").buttons[0].macro_name, "Main");
    assert_eq!((shape(&ran, 1).line, &*shape(&ran, 1).text), (None, "Note"));
    let error = stopped("ActiveSheet.Shapes.AddPicture \"C:\\a.png\", True, True, 1, 1, 9, 9");
    assert!(error.contains("files"), "{error}");
}

#[test]
fn tables_change_in_every_way() {
    let ran = run(r#"
        ActiveSheet.ListObjects.Add(xlSrcRange, Range("$A$1:$E$5"), , xlYes).Name = "Table1"
        Range("G1").Formula = "=SUM(Table1[Units])"
        With ActiveSheet.ListObjects("Table1")
            .Name = "Orders"
            .TableStyle = "TableStyleLight9"
            .ShowTableStyleFirstColumn = True
            .ShowTableStyleRowStripes = False
            .ShowTotals = True
            .ListColumns("Units").TotalsCalculation = xlTotalsCalculationSum
            .ListColumns("Price").TotalsCalculation = xlTotalsCalculationAverage
            .ShowAutoFilterDropDown = False
            .ListColumns.Add(3).Name = "Note"
            .ListColumns("City").Delete
            Debug.Print .ListColumns("Units").TotalsCalculation, .TotalsRowRange.Address, .ShowAutoFilter
        End With
        Range("Orders[Units]").Select
        Debug.Print Selection.Address, Range("G1").Formula, Range("G1").Value
    "#);
    assert_eq!(
        ran.lines,
        [
            " 1            $A$6:$E$6     False",
            "$C$2:$C$5     =SUM(Orders[Units])          22 "
        ]
    );
    let table = &sheet(&ran, "Data").tables[0];
    assert_eq!(table.columns, ["Name", "Note", "Units", "Price", "Total"]);
    assert_eq!(table.style.as_deref(), Some("TableStyleLight9"));
    assert!(table.first_column && !table.row_stripes && !table.shows_filter);
    assert_eq!(cells(&ran.book, "Data", "C6:D6"), "22|3.6875");
}

#[test]
fn tables_can_be_taken_apart() {
    let ran = run(r#"
        ActiveSheet.ListObjects.Add(xlSrcRange, Range("A2:E5"), , xlNo).Name = "Plain"
        Range("G1").Formula = "=SUM(Plain[Column3])"
        ActiveSheet.ListObjects("Plain").Unlist
        Debug.Print ActiveSheet.ListObjects.Count, Range("G1").Formula
        Sheets("Other").Select
        Range("A1").Value = 3
        Range("B1").Value = 4
        ActiveSheet.ListObjects.Add(xlSrcRange, Range("A1:B2"), , xlYes).Delete
    "#);
    assert_eq!(ran.lines, [" 0            =SUM($C$3:$C$6)"]);
    assert_eq!(
        cells(&ran.book, "Data", "A2:B3"),
        "Column1|Column2/Pears|Rome"
    );
    assert_eq!(cells(&ran.book, "Other", "A1:B2"), "|/|");
}

#[test]
fn names_belong_to_the_workbook_or_a_sheet() {
    let ran = run(r#"
        ActiveWorkbook.Names.Add Name:="Rate", RefersToR1C1:="=Data!R2C4"
        ActiveWorkbook.Names("Rate").Comment = "The rate"
        Worksheets("Other").Names.Add Name:="Rate", RefersTo:="=Data!$D$3"
        ActiveWorkbook.Names.Add "Hidden", "=5", False
        Range("A2:A5").Name = "People"
        Range("B2:B5").Name = "Data!Cities"
        Debug.Print Names("Rate").RefersToRange.Address, Worksheets("Other").Names(1).Name
        Debug.Print Worksheets("Other").Range("Rate").Address, Range("A2:A5").Name.Name
        Debug.Print Names("Hidden").Visible, Names("Rate").RefersToR1C1
        Dim n As Name
        For Each n In ActiveWorkbook.Names
            If n.Name Like "Peo*" Then n.Delete
        Next
        Debug.Print ActiveWorkbook.Names.Count
    "#);
    assert_eq!(
        ran.lines,
        [
            "$D$2          Other!Rate",
            "$D$3          People",
            "False         =Data!R2C4",
            " 4 "
        ]
    );
    let names = &ran.book.names;
    let hidden = names.iter().find(|n| n.name == "Hidden").unwrap();
    assert!(hidden.hidden && hidden.sheet.is_none());
    let rate = names.iter().find(|n| n.name == "Rate" && n.sheet.is_none());
    assert_eq!(rate.unwrap().comment, "The rate");
    assert!(
        names
            .iter()
            .any(|n| n.name == "Cities" && n.sheet == Some(0))
    );
}

#[test]
fn a_recorded_page_setup_is_kept_in_full() {
    let ran = run(r#"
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
    "#);
    assert_eq!(ran.lines, [" 36           $1:$2         False", " 80 "]);
    let page = &sheet(&ran, "Data").page;
    assert_eq!((page.fit, page.paper), (Some((1, 0)), 13));
    assert_eq!(page.margins, [0.5, 0.25, 1.0, 1.0]);
    assert_eq!(page.edges, [0.3, 0.4]);
    assert_eq!((&*page.header, &*page.footer), ("&LLeft&C&P / &N", "&C&F"));
    assert!(page.landscape && page.headings && page.center_vertically && page.black_and_white);
    assert!(page.over_then_down && page.first_page.is_none());
    let other = &sheet(&ran, "Other").page;
    assert_eq!((other.fit, other.scale), (None, 80));
}

#[test]
fn page_breaks_are_added_and_reset() {
    let ran = run(r#"
        ActiveWindow.SelectedSheets.HPageBreaks.Add Before:=ActiveCell.Offset(9, 0)
        ActiveSheet.HPageBreaks.Add Range("A20")
        ActiveSheet.VPageBreaks.Add Range("D1")
        Rows(30).PageBreak = xlPageBreakManual
        Debug.Print ActiveSheet.HPageBreaks.Count, ActiveSheet.HPageBreaks(1).Location.Address
        ActiveSheet.HPageBreaks(2).Delete
        Set ActiveSheet.VPageBreaks(1).Location = Range("F1")
        Worksheets("Other").VPageBreaks.Add Worksheets("Other").Range("C1")
        Worksheets("Other").ResetAllPageBreaks
    "#);
    assert_eq!(ran.lines, [" 3            $A$10"]);
    let page = &sheet(&ran, "Data").page;
    assert_eq!(
        (&page.row_breaks[..], &page.col_breaks[..]),
        (&[9, 29][..], &[5][..])
    );
    assert!(sheet(&ran, "Other").page.col_breaks.is_empty());
}

#[test]
fn protected_sheets_stop_a_macro() {
    let ran = run(r#"
        Cells.Locked = True
        Range("C2:C5").Locked = False
        Range("E2").FormulaHidden = True
        ActiveSheet.Protect Password:="Secret", DrawingObjects:=True, Contents:=True, Scenarios:=True, AllowFormattingCells:=True
        Range("C2").Value = 40
        Range("A1").Font.Bold = True
        Debug.Print ActiveSheet.ProtectContents, ActiveSheet.Protection.AllowFormattingCells, ActiveSheet.Protection.AllowSorting
        On Error Resume Next
        Range("A2").Value = "No"
        Debug.Print Err.Number, Range("A2").Value
        Err.Clear
        ActiveSheet.Unprotect "secret"
        Debug.Print Err.Number, ActiveSheet.ProtectContents
        Err.Clear
        Rows(2).Delete
        Debug.Print Err.Number
        Err.Clear
        ActiveSheet.Shapes.AddShape 1, 1, 1, 9, 9
        Debug.Print Err.Number
        Err.Clear
        ActiveSheet.Unprotect "Secret"
        Range("A2").Value = "Yes"
        Debug.Print Err.Number, Range("A2").Value, Range("C2").Locked
        ActiveSheet.Protect UserInterfaceOnly:=True
        Range("A3").Value = "Mine"
        Debug.Print Err.Number
    "#);
    assert_eq!(
        ran.lines,
        [
            "True          True          False",
            " 1004         Pears",
            " 1004         True",
            " 1004 ",
            " 1004 ",
            " 0            Yes           False",
            " 0 "
        ]
    );
    let own = sheet(&ran, "Data");
    assert!(own.protection.as_ref().unwrap().password.is_none());
    assert!(own.drawings.is_empty());
    assert_eq!(cells(&ran.book, "Data", "A2:A3"), "Yes/Mine");
    let locked = |cell: &str| !first_style(&ran, cell).unlocked;
    assert_eq!(["A2", "C2"].map(locked), [true, false]);
    assert!(first_style(&ran, "E2").hides_formula);
}

#[test]
fn protected_workbooks_keep_their_sheets() {
    let ran = run(r#"
        ActiveSheet.Protection.AllowEditRanges.Add Title:="Open", Range:=Range("A2:A5")
        ActiveWorkbook.Protect Password:="abc", Structure:=True, Windows:=False
        On Error Resume Next
        Sheets.Add
        Debug.Print Err.Number, ActiveWorkbook.ProtectStructure, Sheets.Count
        Err.Clear
        Sheets("Other").Name = "New"
        Debug.Print Err.Number
        Err.Clear
        ActiveWorkbook.Unprotect "abc"
        Sheets("Other").Name = "New"
        Debug.Print Err.Number
        ActiveSheet.Protect
        Range("A2").Value = "Open"
        Debug.Print Err.Number, ActiveSheet.Protection.AllowEditRanges(1).Title
    "#);
    assert_eq!(
        ran.lines,
        [
            " 1004         True           2 ",
            " 1004 ",
            " 0 ",
            " 0            Open"
        ]
    );
    assert_eq!(ran.book.sheets[1].name, "New");
}

#[test]
fn a_recorded_validation_keeps_its_texts() {
    let ran = run(r#"
        Range("B2:B5").Select
        With Selection.Validation
            .Delete
            .Add Type:=xlValidateList, AlertStyle:=xlValidAlertWarning, Operator:= _
            xlBetween, Formula1:="Rome,Oslo,Bonn"
            .IgnoreBlank = False
            .InCellDropdown = False
            .InputTitle = "City"
            .ErrorTitle = "Unknown"
            .InputMessage = "Choose a city"
            .ErrorMessage = "This city is not in the list."
            .ShowInput = True
            .ShowError = True
        End With
        Range("C2:C5").Validation.Add xlValidateWholeNumber, , xlBetween, "1", "100"
        Range("C2").Validation.ErrorMessage = "From 1 to 100"
        With Range("B3").Validation
            Debug.Print .Type, .AlertStyle, .Formula1, .InputTitle, .IgnoreBlank
        End With
        Range("C2:C5").Validation.Modify Operator:=xlGreater, Formula1:="=$D$2"
        Debug.Print Range("C2").Validation.Operator, Range("C2").Validation.Formula1
    "#);
    assert_eq!(
        ran.lines[0],
        " 3             2            Rome,Oslo,Bonn              City          False"
    );
    assert_eq!(ran.lines[1], " 5            =$D$2");
    let own = sheet(&ran, "Data");
    let rule = own.validations.iter().find(|v| v.kind == "list").unwrap();
    assert_eq!((&*rule.alert, &*rule.error_title), ("warning", "Unknown"));
    assert_eq!(&*rule.error, "This city is not in the list.");
    assert!(rule.hide_dropdown && rule.show_message && rule.show_error);
}

#[test]
fn links_lead_to_places_and_pages() {
    let ran = run(r##"
        Range("A2").Select
        ActiveSheet.Hyperlinks.Add Anchor:=Selection, Address:="", SubAddress:= _
            "Other!B3", ScreenTip:="Go there", TextToDisplay:="Pears!"
        ActiveSheet.Hyperlinks.Add Range("A3"), "https://example.com/a", "part"
        Dim s As Shape
        Set s = ActiveSheet.Shapes.AddShape(msoShapeOval, 300, 10, 30, 30)
        ActiveSheet.Hyperlinks.Add s, "", "Other!A1", "Top"
        Debug.Print ActiveSheet.Hyperlinks.Count, Range("A3").Hyperlinks(1).Address, Range("A3").Hyperlinks(1).SubAddress
        Debug.Print s.Hyperlink.SubAddress, s.Hyperlink.ScreenTip
        Range("A3").Hyperlinks(1).TextToDisplay = "Page"
        Range("A2").Hyperlinks(1).Follow
        Debug.Print ActiveSheet.Name, Selection.Address
        On Error Resume Next
        Sheets("Data").Range("A3").Hyperlinks(1).Follow
        Debug.Print Err.Description
        Sheets("Data").Range("A3").Hyperlinks.Delete
    "##);
    assert_eq!(
        ran.lines[..3],
        [
            " 2            https://example.com/a       part",
            "Other!A1      Top",
            "Other         $B$3"
        ]
    );
    assert!(
        ran.lines[3].contains("Hyperlink.Follow"),
        "{}",
        ran.lines[3]
    );
    let own = sheet(&ran, "Data");
    assert_eq!(own.links.len(), 1);
    assert_eq!(own.link_tips[0].1, "Go there");
    assert_eq!(cells(&ran.book, "Data", "A2:A3"), "Pears!/Page");
}

#[test]
fn windows_show_what_they_were_told() {
    let ran = run(r#"
        ActiveWindow.ScrollRow = 2
        ActiveWindow.ScrollRow = 3
        ActiveWindow.ScrollColumn = 2
        ActiveWindow.SmallScroll Down:=6
        ActiveWindow.Zoom = 85
        ActiveWindow.DisplayGridlines = False
        ActiveWindow.DisplayHeadings = False
        ActiveWindow.DisplayZeros = False
        ActiveWindow.View = xlPageBreakPreview
        Application.StatusBar = "Working"
        Application.Cursor = xlWait
        Application.Calculation = xlCalculationManual
        Debug.Print ActiveWindow.ScrollRow, ActiveWindow.Zoom, ActiveWindow.View, ActiveWindow.DisplayZeros
        Application.Goto Reference:="Other!R5C3", Scroll:=True
        Debug.Print ActiveSheet.Name, ActiveCell.Address, ActiveWindow.ScrollColumn
        Range("C5:D6").Name = "Spot"
        Sheets("Data").Select
        Application.Goto "Spot"
        Debug.Print Selection.Address, Application.International(xlDecimalSeparator), IsError(Application.Caller)
    "#);
    assert_eq!(
        ran.lines,
        [
            " 9             85            2            False",
            "Other         $C$5           3 ",
            "$C$5:$D$6     .             True"
        ]
    );
    let view = &sheet(&ran, "Data").view;
    assert_eq!((view.zoom, view.corner), (Some(85), (8, 1)));
    assert!(view.hide_headings && view.hide_zeros && sheet(&ran, "Data").hide_gridlines);
}

#[test]
fn colors_of_the_theme_and_special_fills_are_kept() {
    let ran = run(r#"
        Range("A1:E1").Select
        With Selection.Interior
            .Pattern = xlSolid
            .PatternColorIndex = xlAutomatic
            .ThemeColor = xlThemeColorAccent1
            .TintAndShade = 0.5
            .PatternTintAndShade = 0
        End With
        With Selection.Font
            .ThemeColor = xlThemeColorDark1
            .TintAndShade = 0
        End With
        Range("A2").Select
        With Selection.Interior
            .Pattern = xlGray16
            .PatternColorIndex = xlAutomatic
            .Color = 65535
            .TintAndShade = 0
        End With
        Range("A3").Select
        With Selection.Interior
            .Pattern = xlPatternLinearGradient
            .Gradient.Degree = 90
            .Gradient.ColorStops.Clear
        End With
        With Selection.Interior.Gradient.ColorStops.Add(0)
            .ThemeColor = xlThemeColorDark1
            .TintAndShade = 0
        End With
        With Selection.Interior.Gradient.ColorStops.Add(1)
            .Color = 255
            .TintAndShade = 0
        End With
        Debug.Print Range("A2").Interior.PatternColorIndex = xlAutomatic, Range("A1").Font.ThemeColor
        Debug.Print Range("A3").Interior.Pattern = xlPatternLinearGradient, Range("A3").Interior.Gradient.ColorStops.Count
        ActiveSheet.Tab.Color = 255
        ActiveSheet.Tab.TintAndShade = 0
    "#);
    assert_eq!(ran.lines, ["True           1 ", "True           2 "]);
    let fill = |cell: &str| first_style(&ran, cell).fill.clone().unwrap();
    let accent = ran.book.theme.colors[4];
    let half = crate::sheets::styles::tint(accent, 0.5);
    assert_eq!(fill("A1"), CellFill::Solid(half));
    assert_eq!(first_style(&ran, "A1").font.color, Some([255; 3]));
    assert!(matches!(fill("A2"), CellFill::Solid([r, g, 0..=250]) if r > 200 && g > 200));
    let CellFill::Gradient(angle, stops) = fill("A3") else {
        panic!("{:?}", fill("A3"));
    };
    assert_eq!((angle, stops.last().unwrap().1), (90.0, [255, 0, 0]));
    assert_eq!(sheet(&ran, "Data").tab_color, Some([255, 0, 0]));
}

#[test]
fn cell_styles_are_made_and_given() {
    let ran = run(r#"
        ActiveWorkbook.Styles.Add Name:="Key"
        With ActiveWorkbook.Styles("Key")
            .NumberFormat = "0.0"
            .Font.Bold = True
            .Interior.Color = vbYellow
            .Borders(xlBottom).LineStyle = xlContinuous
            .HorizontalAlignment = xlCenter
        End With
        Range("C2:C3").Style = "Key"
        Range("D2").Style = "Good"
        Debug.Print Range("C3").Style, Range("D2").Style.Name, Range("A1").Style
    "#);
    assert_eq!(ran.lines, ["Key           Good          Normal"]);
    let style = first_style(&ran, "C2");
    assert!(style.font.bold && style.borders.bottom.is_some());
    assert_eq!(&*style.number_format, "0.0");
    assert_eq!(style.fill, Some(CellFill::Solid([255, 255, 0])));
}

#[test]
fn sheets_are_copied_hidden_and_filled() {
    let ran = run(r#"
        Range("C2").AddComment "Hi"
        ActiveSheet.Shapes.AddShape(msoShapeRectangle, 300, 10, 50, 50).Name = "Box"
        ActiveSheet.ListObjects.Add(xlSrcRange, Range("A1:E5"), , xlYes).Name = "Sales"
        Sheets("Data").Copy After:=Sheets(Sheets.Count)
        Debug.Print ActiveSheet.Name, ActiveSheet.Shapes.Count, ActiveSheet.ListObjects.Count
        ActiveSheet.Shapes("Box").Delete
        ActiveSheet.Name = "Copy"
        Sheets.Add(After:=ActiveSheet, Count:=2, Type:=xlWorksheet).Name = "Last"
        Sheets(Array("Other", "Copy")).Select
        Debug.Print ActiveSheet.Name, ActiveWindow.SelectedSheets.Count
        Sheets(Array("Data", "Other", "Last")).FillAcrossSheets Sheets("Data").Range("A1:B2"), xlFillWithContents
        Sheets("Other").Visible = xlVeryHidden
        Debug.Print Sheets("Other").Visible, ActiveSheet.Name, ActiveSheet.CodeName
    "#);
    assert_eq!(
        ran.lines,
        [
            "Data (2)       1             1 ",
            "Other          2 ",
            " 2            Data          Sheet1"
        ]
    );
    let names: Vec<&str> = ran.book.sheets.iter().map(|s| &*s.name).collect();
    assert_eq!(names, ["Data", "Other", "Copy", "Sheet1", "Last"]);
    assert_eq!(sheet(&ran, "Other").visibility, Visibility::VeryHidden);
    assert_eq!(cells(&ran.book, "Last", "A1:B2"), "Name|City/Pears|Rome");
    let copy = sheet(&ran, "Copy");
    assert_eq!((copy.comments.len(), copy.drawings.len()), (1, 0));
    assert_eq!(sheet(&ran, "Data").drawings.len(), 1);
    assert_eq!(formula(&ran.book, "Copy", "E2"), "C2*D2");
}

#[test]
fn properties_can_be_read_and_set() {
    let ran = run(r#"
        ActiveWorkbook.BuiltinDocumentProperties("Title") = "Sales"
        ActiveWorkbook.BuiltinDocumentProperties("Subject").Value = "Fruit"
        ActiveWorkbook.CustomDocumentProperties.Add Name:="Version", LinkToContent:=False, _
            Type:=msoPropertyTypeNumber, Value:=3
        ActiveWorkbook.CustomDocumentProperties("version").Value = 4
        Dim p As Object
        For Each p In ActiveWorkbook.CustomDocumentProperties
            Debug.Print p.Name, p.Value
        Next
        Debug.Print ActiveWorkbook.BuiltinDocumentProperties("Title").Value, ActiveWorkbook.Title
        Debug.Print ActiveWorkbook.Theme.ThemeColorScheme.Colors(msoThemeAccent1).RGB, ActiveWorkbook.Colors(3)
        On Error Resume Next
        Debug.Print ActiveWorkbook.BuiltinDocumentProperties("Author").Value
        Debug.Print Err.Description
    "#);
    assert_eq!(ran.lines[..2], ["Version        4 ", "Sales         Sales"]);
    assert!(ran.lines.last().unwrap().contains("who wrote"));
    let [r, g, b] = ran.book.theme.colors[4].map(u32::from);
    let accent = r + (g << 8) + (b << 16);
    assert_eq!(ran.lines[2], format!(" {accent}      255 "));
    let own = &ran.book.properties;
    assert_eq!((&*own.texts[0], &*own.texts[1]), ("Sales", "Fruit"));
    assert_eq!(own.custom.len(), 1);
}

#[test]
fn only_what_a_macro_changed_is_written() {
    let modules = [(
        "Module1",
        Standard,
        "Sub Main()\nDebug.Print ActiveSheet.Shapes.Count, ActiveSheet.Comments.Count, ActiveSheet.PageSetup.Zoom, ActiveWindow.Zoom, Range(\"A1\").Locked\nEnd Sub",
    )];
    let ran = run_on(&super::excel::sales_with(&modules), TestHost::default());
    let ran = ran.unwrap_or_else(|f| panic!("{f}"));
    assert_eq!(
        ran.lines,
        [" 0             0             100           100          True"]
    );
    assert!(ran.outcome.ops.is_empty());
}

#[test]
fn tables_that_were_in_the_file_change_too() {
    let code = r#"Sub Main()
        Dim t As ListObject
        Set t = ActiveSheet.ListObjects("Stock")
        t.Name = "Fruit"
        Range("G1").Formula = "=SUM(Fruit[Units])"
        t.ListRows(1).Delete
        t.ListRows.Add
        t.Range.AutoFilter Field:=2, Criteria1:="Oslo"
        Debug.Print t.ShowAutoFilter, t.Range.Address, Range("G2").Formula
        t.AutoFilter.ShowAllData
        t.Resize Range("A1:D8")
        t.TableStyle = ""
        t.HeaderRowRange(1, 1).Value = "Fruit"
        Debug.Print t.ListColumns(1).Name, t.ListColumns.Count, t.DataBodyRange.Rows.Count
        t.DataBodyRange.Delete
        Debug.Print t.Range.Address, t.TableStyle = ""
    End Sub"#;
    let bytes = save(
        &sales(code),
        &serde_json::json!([
            {"op": "add_table", "range": "Data!A1:E5", "name": "Stock"},
            {"op": "set", "range": "Data!G2", "value": "=SUM(Stock[Units])"},
        ]),
    );
    let ran = run_on(&bytes, TestHost::default()).unwrap_or_else(|f| panic!("{f}"));
    assert_eq!(
        ran.lines[0],
        "True          $A$1:$E$5     =SUM(Fruit[Units])"
    );
    assert_eq!(ran.lines[1], "Fruit          4             7 ");
    assert_eq!(sheet(&ran, "Data").tables[0].name, "Fruit");
}

#[test]
fn a_wrong_password_or_a_locked_part_stops_a_macro() {
    let locked = "ActiveSheet.Protect \"a\"\nRange(\"A1\").Copy\n";
    for code in [
        "Range(\"A2\").ClearContents",
        "Range(\"A2:B3\").Font.Bold = True",
        "Columns(2).ColumnWidth = 20",
        "Rows(2).Hidden = True",
        "Range(\"A2:A5\").Sort Range(\"A2\")",
        "Range(\"B9\").FormulaR1C1 = \"=RC[-1]\"",
        "Range(\"A2\").Copy Range(\"A9\")",
        "Range(\"A2\").AddComment \"No\"",
        "Range(\"A2\").ClearFormats",
        "Range(\"A2\").Characters(1, 2).Font.Bold = True",
        "Rows(2).Group",
        "Range(\"A2:A3\").Merge",
        "Range(\"A9\").PasteSpecial xlPasteFormats",
        "Range(\"A1\").Style = \"Good\"",
        "Range(\"A2:A5\").Replace \"Pears\", \"x\"",
        "ActiveSheet.Hyperlinks.Add Range(\"A2\"), \"https://example.com\"",
        "Range(\"A2\").Validation.Add xlValidateList, , , \"a,b\"",
        "Range(\"A1:E5\").AutoFilter 1, \"Pears\"",
        "ActiveSheet.Unprotect \"b\"",
        "ActiveSheet.Protect UserInterfaceOnly:=True",
    ] {
        let error = stopped(&format!("{locked}{code}"));
        assert!(
            error.to_lowercase().contains("protected") || error.contains("password"),
            "{code}: {error}"
        );
    }
}

#[test]
fn what_cannot_be_done_says_so() {
    for (code, says) in [
        (
            "ActiveSheet.Shapes.AddPicture2 \"a.png\", 0, 0, 1, 1, 9, 9, 0",
            "files",
        ),
        (
            "ActiveSheet.Shapes.AddShape(1, 1, 1, 9, 9).Select: Selection.ShapeRange.Group",
            "group",
        ),
        ("ActiveWorkbook.CustomViews.Add \"a\"", "views"),
        ("Sheets.Add Type:=xlChart", "AddChart2"),
        ("ActiveSheet.SetBackgroundPicture \"a.png\"", "files"),
        ("Debug.Print Application.UserName", "UserName"),
        ("Application.Goto \"Nowhere\"", "Nowhere"),
        (
            "ActiveWorkbook.FollowHyperlink \"https://example.com\"",
            "FollowHyperlink",
        ),
        ("Range(\"A1\").Style = \"Missing\"", "Missing"),
    ] {
        let error = stopped(code);
        assert!(
            error.to_lowercase().contains(&says.to_lowercase()),
            "{code}: {error}"
        );
    }
}

/// Draws one of each kind of shape to `COWORK_RENDER_SAMPLE`.
#[test]
#[ignore = "writes a picture for manual review"]
fn sample_shapes() {
    let Ok(to) = std::env::var("COWORK_RENDER_SAMPLE") else {
        return;
    };
    let ran = run(r#"
        Dim i As Integer, s As Shape
        For i = 1 To 60
            Set s = ActiveSheet.Shapes.AddShape(i, 10 + ((i - 1) Mod 10) * 60, 90 + ((i - 1) \ 10) * 50, 50, 40)
            s.Fill.ForeColor.ObjectThemeColor = 5 + i Mod 6
            s.TextFrame.Characters.Text = i
        Next
        With ActiveSheet.Shapes.AddTextbox(1, 260, 5, 150, 60)
            .TextFrame2.TextRange.Text = "Text box" & vbLf & "in two lines"
            .TextFrame2.TextRange.Font.Bold = msoTrue
            .TextFrame.HorizontalAlignment = xlHAlignRight
            .Line.DashStyle = msoLineDash
            .Rotation = 10
        End With
        With ActiveSheet.Shapes.AddConnector(1, 430, 70, 600, 10).Line
            .EndArrowheadStyle = msoArrowheadTriangle
            .ForeColor.RGB = vbRed
            .Weight = 3
        End With
        ActiveSheet.Buttons.Add(430, 10, 70, 24).Text = "Run"
        ActiveSheet.Shapes(3).Fill.Transparency = 0.6
        ActiveSheet.Shapes(4).Shadow.Visible = msoFalse
    "#);
    let area = Area::parse("A1:M28");
    let pages = crate::render::PageSelection::ALL;
    let drawn =
        crate::sheets::layout::range(&ran.bytes, "Sales.xlsm", Some("Data"), area, pages).unwrap();
    let options = crate::render::RasterOptions::default();
    let page = crate::render::rasterize(&drawn.pages[0].page, options).unwrap();
    std::fs::write(to, crate::render::encode_png(&page).unwrap()).unwrap();
}

#[test]
fn clearing_cells_takes_their_notes_and_styles() {
    let ran = run(r#"
        Range("A2").AddComment "Old"
        Range("A2:A3").Style = "Good"
        Range("B2").Style = "40% - Accent1"
        Range("A2").Clear
        Range("A3").ClearContents
        Debug.Print ActiveSheet.Comments.Count, Range("A2").Style, Range("A3").Style, Range("B2").Style
        ActiveSheet.PageSetup.PrintArea = "$A$1:$B$2,$D$1:$E$2"
        Debug.Print ActiveSheet.PageSetup.PrintArea
        Sheets("Other").Select False
        Debug.Print ActiveWindow.SelectedSheets.Count, ActiveSheet.Name
    "#);
    assert_eq!(
        ran.lines,
        [
            " 0            Normal        Good          40% - Accent1",
            "$A$1:$B$2,$D$1:$E$2",
            " 2            Data"
        ]
    );
    let accent = crate::sheets::styles::tint(ran.book.theme.colors[4], 0.6);
    assert_eq!(first_style(&ran, "B2").fill, Some(CellFill::Solid(accent)));
}

#[test]
fn rules_for_dates_and_cells_are_read_as_they_were_written() {
    let ran = run(r#"
        Range("B2").Validation.Add Type:=xlValidateDate, Operator:=xlBetween, Formula1:="1/2/2024", Formula2:=DateSerial(2024, 12, 31)
        Range("B3").Validation.Add Type:=xlValidateList, Formula1:="=$A$2:$A$5"
        Debug.Print Range("B2").Validation.Formula1, Range("B2").Validation.Formula2, Range("B3").Validation.Formula1
        Sheets(Array("Data", "Other")).Select
        Sheets("Other").Activate
        Debug.Print ActiveWindow.SelectedSheets.Count, ActiveSheet.Name
    "#);
    assert_eq!(
        ran.lines,
        [
            "1/2/2024      12/31/2024    =$A$2:$A$5",
            " 2            Other"
        ]
    );
    let rule = &sheet(&ran, "Data").validations;
    let days = rule.iter().find(|v| v.kind == "date").unwrap();
    assert_eq!(days.formula1.as_deref(), Some("45293"));
    assert_eq!(days.formula2.as_deref(), Some("45657"));
}
