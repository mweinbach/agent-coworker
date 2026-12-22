//! Spreadsheets as LibreOffice writes them.

use super::*;
use crate::sheets::model::{ErrorKind, HAlign, Value, Workbook};
use crate::sheets::older::tests::{count, find, noise, part_of};

const STYLES: &str = r##"<office:document-styles><office:font-face-decls><style:font-face style:name="F1" svg:font-family="&apos;Liberation Serif&apos;"/></office:font-face-decls>
<office:styles><style:default-style style:family="table-cell"><style:table-cell-properties/><style:text-properties style:font-name="Liberation Sans" fo:font-size="10pt"/></style:default-style>
<style:style style:name="Default" style:family="table-cell"/><style:style style:name="Good" style:family="table-cell" style:parent-style-name="Default"><style:table-cell-properties fo:background-color="#ccffcc"/><style:text-properties fo:color="#006600"/></style:style>
<style:style style:name="My_20_style" style:display-name="My style" style:family="table-cell" style:parent-style-name="Default"><style:text-properties style:font-name="F1" fo:font-size="12pt" fo:font-weight="bold"/></style:style>
<draw:gradient draw:name="G1" draw:style="linear" draw:start-color="#ff0000" draw:end-color="#ffffff" draw:angle="0deg"/></office:styles>
<office:automatic-styles><style:page-layout style:name="pm1"><style:page-layout-properties fo:page-width="29.7cm" fo:page-height="21cm" style:print-orientation="landscape" fo:margin-top="1in" fo:margin-bottom="0.5in" fo:margin-left="0.25in" fo:margin-right="0.25in" style:scale-to-X="1" style:scale-to-Y="0" style:table-centering="horizontal" style:print="objects grid headers"/><style:header-style><style:header-footer-properties fo:min-height="0.3in" fo:margin-bottom="0.2in"/></style:header-style></style:page-layout></office:automatic-styles>
<office:master-styles><style:master-page style:name="Page1" style:page-layout-name="pm1"><style:header><style:region-left><text:p>A&amp;B <text:sheet-name>x</text:sheet-name></text:p></style:region-left><style:region-right><text:p><text:page-number>1</text:page-number>/<text:page-count>9</text:page-count></text:p></style:region-right></style:header><style:header-left style:display="false"/><style:footer style:display="false"/></style:master-page></office:master-styles></office:document-styles>"##;

const AUTOMATIC: &str = r##"<office:automatic-styles>
<number:currency-style style:name="N1P0"><number:currency-symbol>$</number:currency-symbol><number:number number:decimal-places="2" number:min-integer-digits="1" number:grouping="true"/></number:currency-style>
<number:currency-style style:name="N1"><style:text-properties fo:color="#ff0000"/><number:text>-</number:text><number:currency-symbol>$</number:currency-symbol><number:number number:decimal-places="2" number:min-integer-digits="1" number:grouping="true"/><style:map style:condition="value()&gt;=0" style:apply-style-name="N1P0"/></number:currency-style>
<style:style style:name="money" style:family="table-cell" style:parent-style-name="My_20_style" style:data-style-name="N1"><style:table-cell-properties fo:background-color="#ffff00" fo:border="0.74pt solid #000000" style:diagonal-tl-br="1.76pt solid #ff0000" fo:wrap-option="wrap" style:rotation-angle="315" style:vertical-align="top" style:cell-protect="none"/><style:paragraph-properties fo:text-align="center"/></style:style>
<style:style style:name="lined" style:family="table-cell" style:parent-style-name="Default"><style:table-cell-properties fo:border-right="2.49pt double #0000ff"/></style:style>
<style:style style:name="ruled" style:family="table-cell" style:parent-style-name="Default"><style:map style:condition="cell-content()&gt;[.B1]" style:apply-style-name="Good" style:base-cell-address="A.A1"/><style:map style:condition="cell-content-is-between(1,2)" style:apply-style-name="Good" style:base-cell-address="A.A1"/></style:style>
<style:style style:name="wide" style:family="table-column"><style:table-column-properties style:column-width="1in"/></style:style>
<style:style style:name="paged" style:family="table-column"><style:table-column-properties style:column-width="1in" fo:break-before="page"/></style:style>
<style:style style:name="tall" style:family="table-row"><style:table-row-properties style:row-height="30pt" style:use-optimal-row-height="false"/></style:style>
<style:style style:name="usual" style:family="table-row"><style:table-row-properties style:row-height="12.8pt" style:use-optimal-row-height="true"/></style:style>
<style:style style:name="ta1" style:family="table" style:master-page-name="Page1"><style:table-properties table:display="true" tableooo:tab-color="#00ff00"/></style:style>
<style:style style:name="gone" style:family="table"><style:table-properties table:display="false"/></style:style>
<style:style style:name="T1" style:family="text"><style:text-properties fo:font-style="italic" fo:color="#ff0000"/></style:style>
<style:style style:name="P1" style:family="paragraph"><style:paragraph-properties fo:text-align="center"/></style:style>
<style:style style:name="gr1" style:family="graphic"><style:graphic-properties draw:fill="gradient" draw:fill-gradient-name="G1" draw:stroke="dash" svg:stroke-color="#0000ff" svg:stroke-width="2pt" draw:textarea-vertical-align="middle"/></style:style>
</office:automatic-styles>"##;

/// A gray picture.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    let mut writer = encoder.write_header().unwrap();
    let dots = vec![128; (width * height) as usize];
    writer.write_image_data(&dots).unwrap();
    writer.finish().unwrap();
    out
}

/// A file with these tables and other parts.
fn file(tables: &str, parts: &[(&str, &str)]) -> Vec<u8> {
    let mut package = Package::empty();
    let content = format!(
        "<office:document-content>{AUTOMATIC}<office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"
    );
    package.set("content.xml", content);
    package.set("styles.xml", STYLES);
    for (name, content) in parts {
        package.set(name, *content);
    }
    package.save().unwrap()
}

fn converted(tables: &str) -> Converted {
    convert(&file(tables, &[])).unwrap()
}

fn book(tables: &str) -> Workbook {
    crate::sheets::read(&file(tables, &[]), "a.ods").unwrap()
}

/// A sheet with one row.
fn row(cells: &str) -> String {
    format!(
        r#"<table:table table:name="A"><table:table-row>{cells}</table:table-row></table:table>"#
    )
}

fn number(value: &str) -> String {
    format!(r#"<table:table-cell office:value-type="float" office:value="{value}"/>"#)
}

fn sheet(new: &Converted) -> Element {
    part_of(&new.bytes, "xl/worksheets/sheet1.xml")
}

#[test]
fn looks_values_and_formulas_are_read() {
    let book = book(
        r#"<table:table table:name="A"><table:table-column table:style-name="wide" table:number-columns-repeated="2"/>
<table:table-row><table:table-cell table:style-name="money" office:value-type="currency" office:value="-1234.5"><text:p>-$1,234.50</text:p></table:table-cell><table:table-cell office:value-type="date" office:date-value="2024-03-01"><text:p>1 March</text:p></table:table-cell>
<table:table-cell table:formula="of:=SUM([.A1:.B1];[$'My Sheet'.C$3])+{1;2|3;4}" office:value-type="float" office:value="7"/><table:table-cell calcext:value-type="error" table:formula="of:=1/0" office:value-type="string" office:string-value=""><text:p>#DIV/0!</text:p></table:table-cell><table:table-cell table:formula="of:=DDE(1)" office:value-type="string"><text:p>kept</text:p></table:table-cell></table:table-row>
<table:table-row><table:table-cell table:number-columns-spanned="2" table:number-rows-spanned="1" office:value-type="string"><text:p>a<text:s text:c="2"/>b</text:p><text:p>c</text:p></table:table-cell><table:covered-table-cell/></table:table-row></table:table>"#,
    );
    let sheet = &book.sheets[0];
    let cell = |r, c| sheet.cell(r, c).unwrap();
    let style = book.style(cell(0, 0).style);
    assert_eq!(&*style.number_format, "$#,##0.00;[Red]-$#,##0.00");
    assert_eq!(&*style.font.name, "Liberation Serif");
    assert!(
        style.font.bold
            && style.font.size == 12.0
            && style.borders.left.is_some()
            && style.align.wrap
            && style.align.rotation == -45
            && style.align.horizontal == HAlign::Center
    );
    assert_eq!(book.shown(cell(0, 0)).text, "-$1,234.50");
    assert_eq!(cell(0, 1).value, Value::Number(45_352.0));
    assert_eq!(
        cell(0, 2).formula.as_deref(),
        Some("SUM(A1:B1,'My Sheet'!C$3)+{1,2;3,4}")
    );
    assert_eq!(cell(0, 3).value, Value::Error(ErrorKind::Div0));
    assert_eq!(
        (cell(0, 4).value.clone(), cell(0, 4).formula.is_none()),
        (Value::text("kept"), true)
    );
    assert!(book.notes[0].starts_with("1 formula could not be read"));
    assert_eq!(cell(1, 0).value, Value::text("a  b\nc"));
    assert_eq!(sheet.merges[0].to_string(), "A2:B2");
    assert!((sheet.column_points(1) - 72.0).abs() < 1.0);
}

#[test]
fn styles_become_cell_styles() {
    let cells = format!(
        r#"<table:table-cell table:style-name="money"/><table:table-cell table:style-name="Good"/>{}"#,
        number("1")
    );
    let new = converted(&row(&cells));
    let styles = part_of(&new.bytes, "xl/styles.xml");
    let list = styles.child("cellStyles").unwrap();
    let names: Vec<_> = list
        .elements()
        .map(|s| (s.attr("name").unwrap(), s.attr("builtinId")))
        .collect();
    let named = |name: &str, id: Option<&str>| (name.to_owned(), id.map(str::to_owned));
    assert_eq!(
        names,
        [
            named("Normal", Some("0")),
            named("Good", Some("26")),
            named("My style", None)
        ]
    );
    let looks: Vec<_> = styles.child("cellXfs").unwrap().elements().collect();
    let money = looks[1];
    assert_eq!(money.attr("xfId").as_deref(), Some("2"));
    // The font is the one of its style, and the fill is its own.
    assert_eq!(
        (money.attr("applyFont"), money.attr("applyFill").as_deref()),
        (None, Some("1"))
    );
    assert_eq!(
        money.child("protection").unwrap().attr("locked").as_deref(),
        Some("0")
    );
    let border = &styles
        .child("borders")
        .unwrap()
        .elements()
        .nth(1)
        .unwrap()
        .clone();
    assert_eq!(border.attr("diagonalDown").as_deref(), Some("1"));
    assert_eq!(
        border.child("diagonal").unwrap().attr("style").as_deref(),
        Some("medium")
    );
}

#[test]
fn matrix_formulas_stay_array_formulas() {
    let cells = format!(
        r#"{0}{0}<table:table-cell table:formula="of:=SUM([.A1:.B1]*[.A1:.B1])" table:number-matrix-columns-spanned="1" table:number-matrix-rows-spanned="1" office:value-type="float" office:value="18"/>
<table:table-cell table:formula="of:=[.A1:.B1]*2" table:number-matrix-columns-spanned="2" table:number-matrix-rows-spanned="1" office:value-type="float" office:value="6"/>{1}"#,
        number("3"),
        number("6")
    );
    let ops = serde_json::json!([{"op": "set", "range": "A!A1", "value": 1}]);
    let ops = crate::sheets::edit::parse_ops(&ops).unwrap();
    let saved =
        crate::sheets::convert::edit_file(&file(&row(&cells), &[]), "a.ods", "b.xlsx", &ops, None);
    let book = crate::sheets::read(&saved.unwrap().bytes, "b.xlsx").unwrap();
    let cell = |col| book.sheets[0].cell(0, col).unwrap();
    assert_eq!(cell(2).array().unwrap().to_string(), "C1");
    assert_eq!(cell(3).array().unwrap().to_string(), "D1:E1");
    let values: Vec<_> = (2..5).map(|col| cell(col).value.clone()).collect();
    assert_eq!(values, [10.0, 2.0, 6.0].map(Value::Number));
}

#[test]
fn a_file_from_libreoffice_is_read() {
    let bytes = include_bytes!("../../../../tests/fixtures/workbook.ods");
    let book = crate::sheets::read(bytes, "workbook.ods").unwrap();
    assert_eq!(book.notes, [] as [String; 0]);
    let sheet = &book.sheets[0];
    let total = sheet.cell(5, 2).unwrap();
    assert_eq!(total.formula.as_deref(), Some("SUM(C2:C5)"));
    let shown = |row, col| book.shown(sheet.cell(row, col).unwrap()).text;
    let row: Vec<_> = (0..4).map(|c| shown(1, c)).collect();
    assert_eq!(row, ["North", "2026-01-15", "$1,234.50", "25.0%"]);
    assert_eq!(shown(5, 2), "$99,579.93");
    assert_eq!(shown(5, 3), "TRUE");
}

#[test]
fn repeats_are_bounded_and_hidden_content_is_left_out() {
    let book = book(
        r#"<table:table table:name="A"><table:table-row table:number-rows-repeated="3"><table:table-cell table:number-columns-repeated="2" office:value-type="float" office:value="5"/><table:table-cell table:number-columns-repeated="16382" table:style-name="money"/></table:table-row>
<table:table-row table:number-rows-repeated="1048570"><table:table-cell table:number-columns-repeated="16384" table:style-name="money"/></table:table-row>
<table:table-row><table:table-cell><office:annotation><text:p>note</text:p></office:annotation><text:p>x<draw:frame><text:p>y</text:p></draw:frame></text:p></table:table-cell></table:table-row></table:table>
<table:dde-links><table:table table:name="no"><table:table-row/></table:table></table:dde-links>"#,
    );
    assert_eq!(book.sheets.len(), 1);
    let sheet = &book.sheets[0];
    assert_eq!(sheet.used_area().unwrap().to_string(), "A1:B1048574");
    assert_eq!(sheet.rows.values().map(|r| r.cells.len()).sum::<usize>(), 7);
    assert_eq!(sheet.cell(1_048_573, 0).unwrap().value, Value::text("x"));
    assert_eq!(book.notes, ["Some looks of many empty rows are left out."]);
}

#[test]
fn rows_and_columns_keep_their_sizes_groups_and_breaks() {
    let new = converted(
        r#"<table:table table:name="A" table:print-ranges="A.A1:A.B9"><table:table-header-columns><table:table-column table:style-name="wide"/></table:table-header-columns><table:table-column-group table:display="false"><table:table-column table:style-name="wide" table:visibility="collapse" table:number-columns-repeated="2"/></table:table-column-group><table:table-column table:style-name="paged"/><table:table-column table:style-name="wide" table:number-columns-repeated="16380"/>
<table:table-header-rows><table:table-row table:style-name="tall"><table:table-cell table:number-columns-repeated="16384"/></table:table-row></table:table-header-rows><table:table-row-group><table:table-row table:style-name="usual" table:number-rows-repeated="2"><table:table-cell/></table:table-row></table:table-row-group><table:table-row table:style-name="usual" table:number-rows-repeated="1048573"><table:table-cell/></table:table-row></table:table>"#,
    );
    let sheet = sheet(&new);
    let columns: Vec<_> = sheet.child("cols").unwrap().elements().collect();
    let get = |i: usize, name: &str| columns[i].attr(name).unwrap_or_default();
    assert_eq!(columns.len(), 3);
    assert_eq!(
        (
            get(1, "min"),
            get(1, "max"),
            get(1, "hidden"),
            get(1, "outlineLevel")
        ),
        ("2".into(), "3".into(), "1".into(), "1".into())
    );
    assert_eq!(get(2, "collapsed"), "1");
    let rows: Vec<_> = sheet.child("sheetData").unwrap().elements().collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        (
            rows[0].attr("ht").unwrap(),
            rows[0].attr("customHeight").unwrap()
        ),
        ("30".into(), "1".into())
    );
    assert_eq!(rows[2].attr("outlineLevel").unwrap(), "1");
    assert_eq!(
        find(&sheet, "colBreaks")
            .elements()
            .next()
            .unwrap()
            .attr("id")
            .unwrap(),
        "3"
    );
    assert!(
        sheet
            .child("sheetFormatPr")
            .unwrap()
            .attr("defaultColWidth")
            .unwrap()
            .starts_with("13.7")
    );
    let workbook = part_of(&new.bytes, "xl/workbook.xml");
    let names: Vec<_> = find(&workbook, "definedNames")
        .elements()
        .map(Element::text)
        .collect();
    assert_eq!(names, ["A!$A$1:$B$9", "A!$A:$A,A!$1:$1"]);
}

#[test]
fn pages_views_and_protection_are_kept() {
    let settings = r#"<office:document-settings><office:settings><config:config-item-set config:name="ooo:view-settings"><config:config-item-map-indexed config:name="Views"><config:config-item-map-entry><config:config-item config:name="ActiveTable">B</config:config-item><config:config-item-map-named config:name="Tables"><config:config-item-map-entry config:name="A"><config:config-item config:name="CursorPositionX">2</config:config-item><config:config-item config:name="CursorPositionY">4</config:config-item><config:config-item config:name="HorizontalSplitMode">2</config:config-item><config:config-item config:name="VerticalSplitMode">2</config:config-item><config:config-item config:name="HorizontalSplitPosition">1</config:config-item><config:config-item config:name="VerticalSplitPosition">2</config:config-item><config:config-item config:name="PositionRight">1</config:config-item><config:config-item config:name="PositionBottom">9</config:config-item><config:config-item config:name="ZoomValue">120</config:config-item><config:config-item config:name="ShowGrid">false</config:config-item></config:config-item-map-entry></config:config-item-map-named></config:config-item-map-entry></config:config-item-map-indexed></config:config-item-set></office:settings></office:document-settings>"#;
    let tables = r#"<table:calculation-settings table:precision-as-shown="true"><table:null-date table:date-value="1904-01-01"/><table:iteration table:status="enable" table:steps="50" table:maximum-difference="0.01"/></table:calculation-settings><table:table table:name="A" table:style-name="ta1" table:protected="true" table:protection-key="abc"><loext:table-protection loext:select-protected-cells="true" loext:select-unprotected-cells="true" loext:insert-rows="true"/><table:table-row><table:table-cell office:value-type="date" office:date-value="2024-03-01"/></table:table-row></table:table><table:table table:name="B" table:style-name="gone"><table:table-row/></table:table>"#;
    let new = convert(&file(tables, &[("settings.xml", settings)])).unwrap();
    let sheet = sheet(&new);
    let view = find(&sheet, "sheetView");
    assert_eq!(
        (
            view.attr("showGridLines").unwrap(),
            view.attr("zoomScale").unwrap()
        ),
        ("0".into(), "120".into())
    );
    let pane = view.child("pane").unwrap();
    assert_eq!(
        (
            pane.attr("xSplit").unwrap(),
            pane.attr("ySplit").unwrap(),
            pane.attr("topLeftCell").unwrap(),
            pane.attr("state").unwrap()
        ),
        ("1".into(), "2".into(), "B10".into(), "frozen".into())
    );
    assert_eq!(
        view.child("selection").unwrap().attr("activeCell").unwrap(),
        "C5"
    );
    let guard = sheet.child("sheetProtection").unwrap();
    assert_eq!(
        (
            guard.attr("sheet").unwrap(),
            guard.attr("insertRows").unwrap()
        ),
        ("1".into(), "0".into())
    );
    assert_eq!(
        new.notes,
        ["The sheet \"A\" stays protected, but without its password."]
    );
    let setup = sheet.child("pageSetup").unwrap();
    assert_eq!(
        (
            setup.attr("paperSize").unwrap(),
            setup.attr("orientation").unwrap(),
            setup.attr("fitToHeight").unwrap()
        ),
        ("9".into(), "landscape".into(), "0".into())
    );
    let margins = sheet.child("pageMargins").unwrap();
    assert_eq!(
        (
            margins.attr("top").unwrap(),
            margins.attr("header").unwrap()
        ),
        ("1.5".into(), "1".into())
    );
    assert_eq!(find(&sheet, "oddHeader").text(), "&LA&&B &A&R&P/&N");
    assert_eq!(find(&sheet, "tabColor").attr("rgb").unwrap(), "FF00FF00");
    assert_eq!(find(&sheet, "v").text(), "43890");
    let workbook = part_of(&new.bytes, "xl/workbook.xml");
    assert_eq!(
        find(&workbook, "workbookView").attr("activeTab").unwrap(),
        "1"
    );
    let calculation = find(&workbook, "calcPr");
    assert_eq!(
        (
            calculation.attr("iterateCount").unwrap(),
            calculation.attr("fullPrecision").unwrap()
        ),
        ("50".into(), "0".into())
    );
    assert_eq!(
        find(&workbook, "sheets")
            .elements()
            .nth(1)
            .unwrap()
            .attr("state")
            .unwrap(),
        "hidden"
    );
}

#[test]
fn rules_and_what_people_may_enter_are_kept() {
    let new = converted(
        r##"<table:content-validations><table:content-validation table:name="v1" table:condition="of:cell-content-is-whole-number() and cell-content-is-between(1,[.B1])" table:allow-empty-cell="false" table:base-cell-address="A.A1"><table:help-message table:title="T" table:display="true"><text:p>one</text:p><text:p>two</text:p></table:help-message><table:error-message table:message-type="warning" table:display="true"/></table:content-validation><table:content-validation table:name="v2" table:condition="of:cell-content-is-in-list(&quot;a&quot;;&quot;b&quot;)" table:base-cell-address="A.A1"/></table:content-validations>
<table:table table:name="A"><table:table-row table:number-rows-repeated="2"><table:table-cell/><table:table-cell table:number-columns-repeated="2" table:content-validation-name="v1"/><table:table-cell table:content-validation-name="v2"/></table:table-row><table:table-row><table:table-cell/><table:table-cell table:number-columns-repeated="2" table:content-validation-name="v1"/></table:table-row>
<calcext:conditional-formats><calcext:conditional-format calcext:target-range-address="A.B2:A.B9 A.D2:A.D9"><calcext:condition calcext:apply-style-name="Good" calcext:value="&gt;[.C2]" calcext:base-cell-address="A.B2"/><calcext:condition calcext:apply-style-name="Good" calcext:value="contains-text(&quot;x&quot;)" calcext:base-cell-address="A.B2"/><calcext:date-is calcext:style="Good" calcext:date="today"/></calcext:conditional-format>
<calcext:conditional-format calcext:target-range-address="A.A1:A.A9"><calcext:color-scale><calcext:color-scale-entry calcext:value="0" calcext:type="minimum" calcext:color="#ff0000"/><calcext:color-scale-entry calcext:value="0" calcext:type="maximum" calcext:color="#00ff00"/></calcext:color-scale><calcext:data-bar calcext:positive-color="#0000ff" calcext:negative-color="#ff0000" calcext:axis-color="#000000"><calcext:formatting-entry calcext:value="0" calcext:type="auto-minimum"/><calcext:formatting-entry calcext:value="0" calcext:type="auto-maximum"/></calcext:data-bar><calcext:icon-set calcext:icon-set-type="3Arrows"><calcext:formatting-entry calcext:value="0" calcext:type="percent"/><calcext:formatting-entry calcext:value="33" calcext:type="percent"/><calcext:formatting-entry calcext:value="67" calcext:type="percent"/></calcext:icon-set></calcext:conditional-format></calcext:conditional-formats>
<calcext:sparkline-groups><calcext:sparkline-group calcext:type="column" calcext:color-series="#ff0000"><calcext:sparklines><calcext:sparkline calcext:cell-address="A.F1" calcext:data-range="A.A1:A.E1"/></calcext:sparklines></calcext:sparkline-group></calcext:sparkline-groups></table:table>"##,
    );
    let sheet = sheet(&new);
    let list: Vec<_> = sheet.child("dataValidations").unwrap().elements().collect();
    let first = list[0];
    assert_eq!(
        (
            first.attr("sqref").unwrap(),
            first.attr("type").unwrap(),
            first.attr("errorStyle").unwrap()
        ),
        ("B1:C3".into(), "whole".into(), "warning".into())
    );
    // The second cell to the right of B1, as the rule counts from A1.
    assert_eq!(
        (
            first.child("formula1").unwrap().text(),
            first.child("formula2").unwrap().text()
        ),
        ("1".into(), "C1".into())
    );
    assert_eq!(
        (first.attr("prompt").unwrap(), first.attr("allowBlank")),
        ("one\ntwo".into(), None)
    );
    assert_eq!(
        (
            list[1].attr("sqref").unwrap(),
            list[1].child("formula1").unwrap().text()
        ),
        ("D1:D2".into(), "\"a,b\"".into())
    );
    let formats: Vec<_> = sheet.all("conditionalFormatting").collect();
    assert_eq!(formats[0].attr("sqref").unwrap(), "B2:B9 D2:D9");
    let kinds: Vec<_> = formats
        .iter()
        .flat_map(|f| f.elements())
        .map(|r| r.attr("type").unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "cellIs",
            "containsText",
            "timePeriod",
            "colorScale",
            "dataBar",
            "iconSet"
        ]
    );
    let rule = formats[0].elements().next().unwrap();
    assert_eq!(
        (
            rule.attr("operator").unwrap(),
            rule.text(),
            rule.attr("stopIfTrue").unwrap()
        ),
        ("greaterThan".into(), "C2".into(), "1".into())
    );
    let more = sheet.child("extLst").unwrap();
    assert_eq!(
        (count(more, "x14:dataBar"), count(more, "x14:sparkline")),
        (1, 1)
    );
    assert_eq!(
        find(&find(more, "x14:sparklines"), "xm:f").text(),
        "A!A1:E1"
    );
    assert_eq!(count(&part_of(&new.bytes, "xl/styles.xml"), "dxf"), 1);
    assert_eq!(new.notes, [] as [String; 0]);

    // Files without the newer rules have them in the styles of cells.
    let new = converted(&row(&format!(
        r#"{}<table:table-cell table:style-name="ruled" table:number-columns-repeated="3"/>"#,
        number("1")
    )));
    let rules = find(&self::sheet(&new), "conditionalFormatting");
    assert_eq!(
        (rules.attr("sqref").unwrap(), count(&rules, "cfRule")),
        ("B1:D1".into(), 2)
    );
    assert_eq!(find(&rules, "formula").text(), "C1");
}

#[test]
fn filters_tables_and_names_are_kept() {
    let head = |name: &str| {
        format!(
            r#"<table:table-cell office:value-type="string"><text:p>{name}</text:p></table:table-cell>"#
        )
    };
    let tables = format!(
        r#"<table:table table:name="A"><table:table-row>{}{}<table:table-cell/>{}{}</table:table-row><table:table-row>{n}{n}<table:table-cell/>{n}{n}</table:table-row><table:named-expressions><table:named-range table:name="Local" table:base-cell-address="$A.$A$1" table:cell-range-address="$A.$A$1"/></table:named-expressions></table:table>
<table:named-expressions><table:named-range table:name="Data" table:base-cell-address="$A.$B$2" table:cell-range-address="$A.$A$1:.$B$2"/><table:named-expression table:name="Next" table:base-cell-address="$A.$B$2" table:expression="of:=[.C2]*2"/><table:named-range table:name="A1" table:cell-range-address="$A.$A$1"/></table:named-expressions>
<table:database-ranges><table:database-range table:name="__Anonymous_Sheet_DB__0" table:target-range-address="A.A1:A.B2" table:display-filter-buttons="true"><table:filter><table:filter-and><table:filter-condition table:field-number="0" table:value="5" table:operator="&gt;" table:data-type="number"/><table:filter-condition table:field-number="1" table:value="x" table:operator="contains"/></table:filter-and></table:filter></table:database-range>
<table:database-range table:name="Costs" table:target-range-address="A.D1:A.E2" table:display-filter-buttons="true"><table:sort><table:sort-by table:field-number="1" table:order="descending"/></table:sort></table:database-range><table:database-range table:name="Plain" table:target-range-address="A.A1:A.A2"/></table:database-ranges>"#,
        head("a"),
        head("b"),
        head("c"),
        head("d"),
        n = number("1")
    );
    let new = converted(&tables);
    let filter = sheet(&new).child("autoFilter").unwrap().clone();
    assert_eq!(
        (filter.attr("ref").unwrap(), count(&filter, "filterColumn")),
        ("A1:B2".into(), 2)
    );
    assert_eq!(find(&filter, "customFilter").attr("val").unwrap(), "5");
    let table = part_of(&new.bytes, "xl/tables/table1.xml");
    assert_eq!(
        (table.attr("name").unwrap(), table.attr("ref").unwrap()),
        ("Costs".into(), "D1:E2".into())
    );
    assert_eq!(find(&table, "sortCondition").attr("ref").unwrap(), "E2");
    let workbook = part_of(&new.bytes, "xl/workbook.xml");
    let names: Vec<_> = find(&workbook, "definedNames")
        .elements()
        .map(|n| (n.attr("name").unwrap(), n.attr("localSheetId"), n.text()))
        .collect();
    let name = |name: &str, sheet: Option<&str>, text: &str| {
        (name.to_owned(), sheet.map(str::to_owned), text.to_owned())
    };
    // LibreOffice counts from the cell where a name was made, and Excel from the first one.
    assert_eq!(
        names,
        [
            name("Local", Some("0"), "A!$A$1"),
            name("_xlnm._FilterDatabase", Some("0"), "A!$A$1:$B$2"),
            name("Plain", None, "A!$A$1:$A$2"),
            name("Data", None, "A!$A$1:$B$2"),
            name("Next", None, "A!B1*2"),
        ]
    );
    assert_eq!(
        new.notes,
        ["The name \"A1\" is left out, because Excel does not allow it."]
    );
}

const CHART: &str = r##"<office:document-content><office:automatic-styles><style:style style:name="ch1" style:family="chart"><style:chart-properties chart:vertical="true" chart:stacked="true"/></style:style><style:style style:name="ch2" style:family="chart"><style:graphic-properties draw:fill="solid" draw:fill-color="#ff0000"/><style:chart-properties chart:data-label-number="value"/></style:style></office:automatic-styles><office:body><office:chart><chart:chart chart:class="chart:bar"><chart:title><text:p>Sales &amp; more</text:p></chart:title><chart:legend chart:legend-position="bottom"/><chart:plot-area chart:style-name="ch1"><chart:axis chart:dimension="x" chart:name="primary-x"><chart:title><text:p>Region</text:p></chart:title><chart:categories table:cell-range-address="A.A2:A.A3"/></chart:axis><chart:axis chart:dimension="y" chart:name="primary-y"><chart:grid chart:class="major"/></chart:axis><chart:series chart:style-name="ch2" chart:values-cell-range-address="A.B2:A.B3" chart:label-cell-address="A.B1" chart:class="chart:bar"><chart:data-point chart:repeated="2"/></chart:series><chart:series chart:values-cell-range-address="local-table.$B$2:.$B$3" chart:label-cell-address="local-table.$B$1"/></chart:plot-area><table:table table:name="local-table"><table:table-header-rows><table:table-row><table:table-cell/><table:table-cell office:value-type="string"><text:p>Own</text:p></table:table-cell></table:table-row></table:table-header-rows><table:table-rows><table:table-row><table:table-cell/><table:table-cell office:value-type="float" office:value="4"/></table:table-row><table:table-row><table:table-cell/><table:table-cell office:value-type="float" office:value="5.5"/></table:table-row></table:table-rows></table:table></chart:chart></office:chart></office:body></office:document-content>"##;

#[test]
fn charts_pictures_shapes_and_notes_are_kept() {
    let picture = png(4, 4);
    let tables = r##"<table:table table:name="A"><table:shapes><draw:custom-shape draw:style-name="gr1" draw:name="Arrow" svg:x="72pt" svg:y="36pt" svg:width="72pt" svg:height="36pt"><text:p text:style-name="P1">Go <text:span text:style-name="T1">on</text:span></text:p><draw:enhanced-geometry draw:type="right-arrow"/></draw:custom-shape><draw:g><draw:line svg:x1="0pt" svg:y1="20pt" svg:x2="10pt" svg:y2="0pt"/><draw:rect svg:x="10pt" svg:y="10pt" svg:width="20pt" svg:height="20pt"/></draw:g><draw:control/></table:shapes>
<table:table-column table:style-name="wide" table:number-columns-repeated="4"/><table:table-row table:style-name="tall"><table:table-cell><office:annotation office:display="true" svg:width="100pt" svg:height="40pt"><dc:creator>Someone</dc:creator><text:p>Check <text:span text:style-name="T1">this</text:span></text:p></office:annotation></table:table-cell><table:table-cell table:end-cell-address="A.D9"><draw:frame svg:x="10pt" svg:y="5pt" svg:width="100pt" svg:height="80pt"><draw:object xlink:href="./Object 1"/><draw:image xlink:href="./ObjectReplacements/Object 1"/></draw:frame></table:table-cell><table:table-cell><draw:frame svg:x="0pt" svg:y="0pt" svg:width="50pt" svg:height="50pt"><draw:image xlink:href="Pictures/a.png"/></draw:frame><draw:frame svg:width="5pt" svg:height="5pt"><draw:image xlink:href="https://example.com/a.png"/></draw:frame></table:table-cell></table:table-row></table:table>"##;
    let made = file(tables, &[("Object 1/content.xml", CHART)]);
    let mut package = Package::open(&made).unwrap();
    package.set("Pictures/a.png", picture);
    let new = convert(&package.save().unwrap()).unwrap();
    let drawing = part_of(&new.bytes, "xl/drawings/drawing1.xml");
    let anchors: Vec<_> = drawing.elements().collect();
    assert_eq!(anchors.len(), 4);
    assert_eq!(count(&drawing, "xdr:pic"), 1);
    let from = anchors[0].child("from").unwrap();
    assert_eq!(
        (
            from.child("col").unwrap().text(),
            from.child("row").unwrap().text()
        ),
        ("1".into(), "1".into())
    );
    let shape = find(anchors[0], "xdr:sp");
    assert_eq!(
        find(&shape, "a:prstGeom").attr("prst").unwrap(),
        "rightArrow"
    );
    assert_eq!(count(&shape, "a:gs"), 2);
    assert_eq!(count(&shape, "a:prstDash"), 1);
    assert_eq!(
        (
            count(&shape, "a:r"),
            find(&shape, "a:pPr").attr("algn").unwrap()
        ),
        (2, "ctr".into())
    );
    assert_eq!(count(anchors[1], "xdr:sp"), 2);
    let chart = part_of(&new.bytes, "xl/charts/chart1.xml");
    assert_eq!(find(&chart, "c:barDir").attr("val").unwrap(), "bar");
    assert_eq!(find(&chart, "c:grouping").attr("val").unwrap(), "stacked");
    assert_eq!(find(&chart, "c:cat").text(), "A!A2:A3");
    let series: Vec<_> = find(&chart, "c:barChart").all("ser").cloned().collect();
    assert_eq!(
        (
            series[0].child("tx").unwrap().text(),
            series[0].child("val").unwrap().text()
        ),
        ("A!B1".into(), "A!B2:B3".into())
    );
    assert_eq!(
        (
            series[1].child("tx").unwrap().text(),
            count(&series[1], "c:pt")
        ),
        ("Own".into(), 2)
    );
    assert_eq!(count(&chart, "c:title"), 2);
    // A chart of points has no lines, even when the file says how they would look.
    let dots = CHART
        .replace(
            r#"chart:class="chart:bar"><chart:title>"#,
            r#"chart:class="chart:scatter"><chart:title>"#,
        )
        .replace(
            r#"chart:data-label-number="value""#,
            r#"chart:lines="false""#,
        )
        .replace(r#"draw:fill="solid" "#, r#"draw:stroke="solid" "#);
    let dots = convert(&file(tables, &[("Object 1/content.xml", &dots)])).unwrap();
    let dots = find(&part_of(&dots.bytes, "xl/charts/chart1.xml"), "c:ser");
    assert_eq!(
        count(find(&dots, "c:spPr").child("ln").unwrap(), "a:noFill"),
        1
    );
    let notes = part_of(&new.bytes, "xl/comments1.xml");
    assert_eq!(
        (
            find(&notes, "author").text(),
            find(&notes, "comment").text()
        ),
        ("Someone".into(), "Check this".into())
    );
    assert_eq!(
        new.notes,
        [
            "Form controls, such as buttons and lists, are left out.",
            "Some pictures are left out because they are not in the file or cannot be read."
        ]
    );
    // The app shows the chart from the same cells.
    let book = crate::sheets::read(&package.save().unwrap(), "a.ods").unwrap();
    assert!(!book.sheets[0].drawings.is_empty());
}

#[test]
fn links_texts_and_other_files_are_kept() {
    let long = "A very long name for a sheet of LibreOffice";
    let tables = format!(
        r##"<table:table table:name="A"><table:table-row><table:table-cell office:value-type="string"><text:p>see <text:a xlink:href="https://example.com/?a=1&amp;b=2">here</text:a></text:p></table:table-cell><table:table-cell office:value-type="string"><text:p><text:a xlink:href="#'{long}'.B2">there</text:a></text:p></table:table-cell><table:table-cell table:formula="of:=['file:///tmp/other.ods'#$S1.A2]+[$'{long}'.A1]" office:value-type="float" office:value="3"/></table:table-row></table:table><table:table table:name="{long}"><table:table-row/></table:table>
<table:table table:name="'file:///tmp/other.ods'#S1"><table:table-source xlink:href="../other.ods"/><table:table-row/><table:table-row>{}</table:table-row></table:table>"##,
        number("2")
    );
    let new = converted(&tables);
    let sheet = sheet(&new);
    let links: Vec<_> = sheet.child("hyperlinks").unwrap().elements().collect();
    assert_eq!(
        links[1].attr("location").unwrap(),
        "'A very long name for a sheet of'!B2"
    );
    assert_eq!(
        find(&sheet, "f").text(),
        "'[1]S1'!A2+'A very long name for a sheet of'!A1"
    );
    let strings = part_of(&new.bytes, "xl/sharedStrings.xml");
    let first = strings.elements().next().unwrap();
    assert_eq!((first.text(), count(first, "u")), ("see here".into(), 1));
    let outside = part_of(&new.bytes, "xl/externalLinks/externalLink1.xml");
    let cell = find(&outside, "cell");
    assert_eq!(
        (cell.attr("r").unwrap(), cell.text()),
        ("A2".into(), "2".into())
    );
    assert_eq!(new.notes.len(), 1);
    assert!(new.notes[0].contains("Excel does not allow its name"));
}

#[test]
fn a_password_is_asked_for_nothing() {
    let manifest = "<manifest:manifest><manifest:file-entry><manifest:encryption-data/></manifest:file-entry></manifest:manifest>";
    let locked = file("", &[("META-INF/manifest.xml", manifest)]);
    assert_eq!(convert(&locked).err().as_deref(), Some(PASSWORD_PROTECTED));
    assert!(convert(&file("", &[])).is_err());
}

/// Damaged files are refused or read, and what comes out can always be opened.
#[test]
fn damaged_files_do_no_harm() {
    let real = include_bytes!("../../../../tests/fixtures/workbook.ods");
    let mut package = Package::open(real).unwrap();
    let text = |package: &mut Package<'_>, name: &str| package.text(name).unwrap().unwrap();
    let whole = file(
        r##"<table:calculation-settings><table:iteration table:status="enable" table:steps="5"/></table:calculation-settings><table:content-validations><table:content-validation table:name="v" table:condition="of:cell-content()&gt;5"/></table:content-validations><table:table table:name="A" table:style-name="ta1" table:print-ranges="A.A1:A.C9"><table:shapes><draw:path svg:d="M0 0L5 5" svg:viewBox="0 0 5 5" svg:width="1in" svg:height="1in" draw:transform="rotate (0.5) translate (1in 1in)"/></table:shapes><table:table-column table:style-name="wide" table:number-columns-repeated="3"/><table:table-row table:number-rows-repeated="2"><table:table-cell table:style-name="money" table:content-validation-name="v" table:number-columns-spanned="2" office:value-type="float" office:value="1"/><table:covered-table-cell/><table:table-cell table:formula="of:=SUM([.A1:.B1])" office:value-type="float" office:value="1"><draw:frame svg:width="1in" svg:height="1in"><draw:object xlink:href="Object 1"/></draw:frame></table:table-cell></table:table-row><calcext:conditional-formats><calcext:conditional-format calcext:target-range-address="A.B2:A.B9"><calcext:condition calcext:apply-style-name="Good" calcext:value="between(1,2)"/></calcext:conditional-format></calcext:conditional-formats></table:table><table:database-ranges><table:database-range table:name="D" table:target-range-address="A.A1:A.C2" table:display-filter-buttons="true"/></table:database-ranges>"##,
        &[("Object 1/content.xml", CHART)],
    );
    let mut made = Package::open(&whole).unwrap();
    let made_text = text(&mut made, "content.xml");
    let real_text = text(&mut package, "content.xml");
    // Enough of the real file to have all of its styles and some rows.
    let real_text = real_text.replacen("Long", "Other", 1);
    let mut next = noise(7);
    let mut readable = 0;
    const PIECES: [&str; 14] = [
        "\"",
        "<",
        "0",
        "-1",
        "99999999999",
        "1e308",
        "NaN",
        "'",
        "[",
        "#REF!",
        ";",
        "(",
        ")",
        "é",
    ];
    for round in 0..700 {
        let (source, name, is_real) = match round % 10 {
            0 => (&real_text, "content.xml", true),
            1..=7 => (&made_text, "content.xml", false),
            _ => (&CHART.to_owned(), "Object 1/content.xml", false),
        };
        let mut text = source.clone();
        for _ in 0..=next(3) {
            let mut at = next(text.len());
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            let mut end = (at + next(12)).min(text.len());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            if next(3) == 0 {
                // Repeats a number of the file at another place.
                let piece = text[at..end].to_owned();
                let to = (at + next(40)).min(text.len());
                if text.is_char_boundary(to) {
                    text.insert_str(to, &piece);
                }
            } else {
                text.replace_range(at..end.max(at), PIECES[next(PIECES.len())]);
            }
        }
        let package = if is_real { &mut package } else { &mut made };
        package.set(name, text);
        let bytes = package.save().unwrap();
        if let Ok(new) = convert(&bytes) {
            readable += 1;
            let opened = crate::sheets::read(&new.bytes, "a.xlsx");
            assert!(opened.is_ok(), "round {round}: {:?}", opened.err());
        }
        let old = if name == "content.xml" {
            source
        } else {
            &CHART.to_owned()
        };
        package.set(name, old.clone());
    }
    assert!(readable > 150, "only {readable} files could be read");
}
