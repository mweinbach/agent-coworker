//! Fixtures for this area of the Blood port, see [`super`]. Each case has the parts of a small file, and what the
//! previews and edits of this crate give for it.

use std::io::{Cursor, Write};

use serde_json::{Value, json};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use super::expect_json;
use crate::office_edit::{self, OfficeChange, OfficeRange};
use crate::xlsx::{self, CellCoords, ParsedXlsxWorkbook};
use crate::zip_guard::{open_bounded_zip, read_zip_text};

const AREA: &str = "previews";
const SHEET_NS: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
const RELATION: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

type Parts = Vec<(String, String)>;

fn part(name: &str, text: impl Into<String>) -> (String, String) {
    (name.to_owned(), text.into())
}

fn package(parts: &Parts) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in parts {
        writer
            .start_file(name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(text.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// The list of relations of a part: `(id, last word of the type, target)`.
fn relations(owner: &str, all: &[(&str, &str, &str)]) -> (String, String) {
    let mut text = String::from(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for (id, kind, target) in all {
        text.push_str(&format!(
            r#"<Relationship Id="{id}" Type="{RELATION}/{kind}" Target="{target}"/>"#
        ));
    }
    text.push_str("</Relationships>");
    let (folder, file) = owner.rsplit_once('/').unwrap();
    part(&format!("{folder}/_rels/{file}.rels"), text)
}

/// A result as the bytes of its JSON, so that the order of the fields and the form of numbers count too.
fn told<T: serde::Serialize>(result: Result<T, String>) -> Value {
    match result {
        Ok(value) => json!({ "json": serde_json::to_string(&value).unwrap() }),
        Err(message) => json!({ "error": message }),
    }
}

fn case(name: &str, parts: &Parts, fields: Value) -> Value {
    let mut out = json!({ "name": name, "parts": parts });
    for (key, value) in fields.as_object().unwrap() {
        out[key] = value.clone();
    }
    out
}

/// A workbook with one sheet, whose parts are `styles` and `strings` if they are not empty.
fn one_sheet(sheet: &str, styles: &str, strings: &str) -> Parts {
    let mut parts = vec![
        part(
            "xl/workbook.xml",
            format!(
                r#"<workbook {SHEET_NS}><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#
            ),
        ),
        relations(
            "xl/workbook.xml",
            &[("rId1", "worksheet", "worksheets/sheet1.xml")],
        ),
        part(
            "xl/worksheets/sheet1.xml",
            format!("<worksheet {SHEET_NS}>{sheet}</worksheet>"),
        ),
    ];
    if !styles.is_empty() {
        parts.push(part(
            "xl/styles.xml",
            format!("<styleSheet {SHEET_NS}>{styles}</styleSheet>"),
        ));
    }
    if !strings.is_empty() {
        parts.push(part(
            "xl/sharedStrings.xml",
            format!("<sst {SHEET_NS}>{strings}</sst>"),
        ));
    }
    parts
}

/// What the grid of the app reads and a preview does not show.
fn parsed(book: Result<ParsedXlsxWorkbook, String>) -> Value {
    let book = match book {
        Ok(book) => book,
        Err(message) => return json!({ "error": message }),
    };
    let sheets: Vec<Value> = book
        .sheets
        .iter()
        .map(|sheet| {
            let cells: Vec<Value> = sheet
                .cells
                .values()
                .map(|c| {
                    json!([
                        c.address,
                        c.cell_type,
                        serde_json::to_string(&c.raw_value).unwrap(),
                        c.display_value,
                        c.is_date
                    ])
                })
                .collect();
            json!({
                "part": sheet.part_path,
                "size": sheet.dimension.map(xlsx::encode_cell_range),
                "cells": cells,
                "merges": sheet.merges.iter().map(|m| xlsx::encode_cell_range(*m)).collect::<Vec<_>>(),
                "widths": sheet.raw_col_widths.iter().map(|(c, w)| json!([c, w.to_string()])).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({ "date1904": book.date1904, "sheets": sheets })
}

const STYLES: &str = r##"<numFmts count="6"><numFmt numFmtId="164" formatCode="yyyy\-mm\-dd"/><numFmt numFmtId="165" formatCode="&quot;day &quot;0"/><numFmt numFmtId="166" formatCode="[$-409]mmmm\ d;@"/><numFmt numFmtId="167" formatCode="&quot;s&quot;General"/><numFmt numFmtId="168" formatCode="[h]:mm"/><numFmt numFmtId="169" formatCode=""/><numFmt numFmtId="170" formatCode="d &quot;of&quot; mmm"/></numFmts>
<fonts count="7"><font><sz val="11"/></font><font><b/><i val="1"/><sz val="12.5"/><color rgb="FF112233"/></font><font/><font><b val="0"/><i val="false"/><sz val="0"/><color theme="4" tint="-0.25"/></font><font><color indexed="10"/></font><font><color theme="1" tint="0.5"/></font><font><sz val="11"></sz><color auto="1"></color></font></fonts>
<fills count="6"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/><bgColor indexed="64"/></patternFill></fill><fill><patternFill><bgColor rgb="ff00aa"/></patternFill></fill><fill/><fill><gradientFill><stop position="0"><color rgb="FF000000"/></stop></gradientFill></fill></fills>
<cellStyleXfs count="1"><xf numFmtId="9" fontId="1"/></cellStyleXfs>
<cellXfs count="16"><xf fontId="0" fillId="0" numFmtId="0"/><xf fontId="1" fillId="2" numFmtId="14" applyFont="1"><alignment horizontal="center" wrapText="1"/></xf><xf fontId="2" fillId="3" numFmtId="164"/><xf fontId="3" fillId="4" numFmtId="165"/><xf fontId="4" fillId="5" numFmtId="166"/><xf fontId="5" fillId="1" numFmtId="167"/><xf fontId="6" fillId="99" numFmtId="168"><alignment/></xf><xf fontId="99" numFmtId="169"/><xf numFmtId="46"/><xf numFmtId="27"/><xf numFmtId="4"/><xf/><xf numFmtId="99999999999999999999" fontId="-1"/><xf numFmtId="49"/><xf numFmtId="170"/><xf fontId="2"><alignment horizontal=""/></xf></cellXfs>
<dxfs><dxf><font><b/></font><fill><patternFill><bgColor rgb="FF00FF00"/></patternFill></fill></dxf></dxfs>"##;

/// Cells of all types and in all the ways that a file can write them.
fn odd_cells() -> String {
    let mut text = String::from("<sheetData><row r=\"1\">");
    for value in [
        "1",
        "1.5",
        "-0",
        "1e3",
        "1e300",
        "1.5e-7",
        "0.1",
        " 42 ",
        "+7",
        ".5",
        "5.",
        "1e999",
        "NaN",
        "inf",
        "0x10",
        "1_000",
        "12abc",
        "9007199254740993",
        "9223372036854775807",
        "1e19",
        "1e15",
        "1e16",
        "123456789012345678",
        "0.30000000000000004",
        "1E5",
        "-1.25e-10",
        "",
        " ",
        "1 2",
        "4.35",
        "100000.5",
    ] {
        text.push_str(&format!("<c><v>{value}</v></c>"));
    }
    text.push_str("</row><row>");
    for value in [
        "<c t=\"s\"><v>0</v></c>",
        "<c t=\"s\"><v> 1 </v></c>",
        "<c t=\"s\"><v>99</v></c>",
        "<c t=\"s\"><v>-1</v></c>",
        "<c t=\"s\"><v></v></c>",
        "<c t=\"s\"></c>",
        "<c t=\"s\"><v/></c>",
        "<c t=\"str\"><v>a &amp; b</v></c>",
        "<c t=\"str\"><v></v></c>",
        "<c t=\"str\"><f>&quot;x&quot;&amp;A1</f></c>",
        "<c t=\"e\"><v>#REF!</v></c>",
        "<c t=\"b\"><v>1</v></c>",
        "<c t=\"b\"><v>TRUE</v></c>",
        "<c t=\"b\"><v>0</v></c>",
        "<c t=\"b\"><v>yes</v></c>",
        "<c t=\"b\"></c>",
        "<c t=\"inlineStr\"><is><t>one</t></is></c>",
        "<c t=\"inlineStr\"><is><r><t>a</t></r><r><t xml:space=\"preserve\"> b</t></r><rPh sb=\"0\" eb=\"1\"><t>no</t></rPh></is></c>",
        "<c t=\"inlineStr\"><v>only v</v></c>",
        "<c t=\"inlineStr\"><is/></c>",
        "<c t=\"n\"><is><t>text of a number</t></is></c>",
        "<c><v><![CDATA[12]]></v></c>",
        "<c t=\"str\"><v>&#65;&#x42;&lt;&#8364;<!-- no --> c</v></c>",
        "<c t=\"wrong\"><v>3</v></c>",
        "<c t=\"str\"><v>line\r\nline\rline</v></c>",
        "<c t=\"str\"><v>tab\t\"quote\" \\ / \u{7f} \u{2028} é 😀</v></c>",
    ] {
        text.push_str(value);
    }
    text.push_str("</row></sheetData>");
    text
}

fn dated_cells(values: &[&str]) -> String {
    let mut text = String::from("<sheetData><row>");
    for value in values {
        text.push_str(&format!("<c t=\"d\"><v>{value}</v></c>"));
    }
    text.push_str("</row></sheetData>");
    text
}

fn styled_cells() -> String {
    let mut text = String::from("<sheetData>");
    for style in 0..18 {
        text.push_str(&format!(
            "<row><c s=\"{style}\"><v>45000.75</v></c><c s=\"{style}\"/><c s=\"{style}\"></c><c s=\"{style}\" t=\"str\"><v>text</v></c></row>"
        ));
    }
    text.push_str("</sheetData>");
    text
}

const SHARED: &str = r#"<sheetData><row r="1"><c r="A1"><v>1</v></c><c r="B1"><v>10</v></c><c r="C1"><f t="shared" ref="C1:C4" si="0">A1*$B$1</f><v>10</v></c><c r="D1"><f t="shared" ref="D1:E3" si="1">SUM(A$1:A1)+Sheet1!B1+'My Sheet'!$A1+LOG10(A1)&amp;"A1"</f><v>0</v></c><c r="E1"><f t="shared" si="1"/><v>0</v></c></row>
<row r="2"><c r="A2"><v>2</v></c><c r="C2"><f t="shared" si="0"/><v>20</v></c><c r="D2"><f t="shared" si="1"></f><v>0</v></c><c r="E2"><f t="shared" si="1"/><v>0</v></c></row>
<row r="3"><c r="A3"><v>3</v></c><c r="C3"><f t="shared" si="0"/><v>30</v></c><c r="D3"><f t="shared" si="1"/><v>0</v></c><c r="E3"><f t="shared" si="1"/><v>0</v></c></row>
<row r="4"><c r="A4"><v>4</v></c><c r="C4"><f t="shared" si="0"/></c></row></sheetData>"#;

const SHARED_BEFORE: &str = r#"<sheetData><row r="2"><c r="B2"><f t="shared" si="3"/></c><c r="C2"><f t="shared" si="none"/></c><c r="D2"><f t="shared" si="none"/><v>4</v></c></row>
<row r="1"><c r="A1"><f t="shared" ref="A1:B2" si="3">IF(A1="say ""B2""",'Fünf Ü''s'!A1,SUM(Sheet1:Sheet3!A1)+[1]Data!A1+#REF!+_xlfn.XLOOKUP(A1,C:C,D:D))</f></c><c r="C1"><f t="array" ref="C1:C2">A1:A2*2</f><v>2</v></c></row></sheetData>"#;

fn full_workbook(chart: &str) -> Parts {
    vec![
        part(
            "xl/workbook.xml",
            format!(
                r#"<?xml version="1.0"?><workbook {SHEET_NS}><workbookPr date1904="true"/><sheets><sheet name="Revenue &amp; more" sheetId="1" r:id="rId1"/><sheet name="Hidden" sheetId="2" state="hidden" r:id="rId2"/><sheet name="Gone" sheetId="3" state="veryHidden" r:id="rId3"/><sheet name="Same" sheetId="4" r:id="rId1"/><sheet name="By place" sheetId="5"/><sheet sheetId="6" r:id="rId2"/></sheets></workbook>"#
            ),
        ),
        relations(
            "xl/workbook.xml",
            &[
                ("rId1", "worksheet", "worksheets/sheet1.xml"),
                (
                    "rId2",
                    "worksheet",
                    "/xl/worksheets/../worksheets/other.xml",
                ),
                ("rId3", "worksheet", "worksheets/gone.xml"),
            ],
        ),
        part(
            "xl/worksheets/sheet1.xml",
            format!(
                r#"<worksheet {SHEET_NS}><dimension ref="B2:A1"/><cols><col min="1" max="2" width="14"/><col min="2" max="4" width="8.7109375"/><col min="6" max="6" width="0"/><col min="0" max="3" width="1"/><col min="9" max="8" width="1"/><col min="7" max="7" width="-3"/><col min="8" max="8"/><col min="10" max="10" width="300"/><col min="99999" max="99999999999" width="3"/><col min="16384" max="99999" width="2.5"></col></cols><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData><mergeCells><mergeCell ref="B3:A2"/><mergeCell ref="A10:B12"/><mergeCell ref="A1"/><mergeCell ref="A2:Z99999999"/><mergeCell ref="$A$1:B2"/><mergeCell ref="A2:C2"></mergeCell></mergeCells><drawing r:id="d1"/><drawing r:id="d2"/><drawing r:id="none"/><tableParts><tablePart r:id="t2"/><tablePart r:id="t1"/><tablePart r:id="t3"/><tablePart r:id="t4"/><tablePart r:id="t5"/></tableParts></worksheet>"#
            ),
        ),
        relations(
            "xl/worksheets/sheet1.xml",
            &[
                ("t1", "table", "../tables/table1.xml"),
                ("t2", "table", "../tables/table2.xml"),
                ("t3", "table", "../tables/bad.xml"),
                ("t4", "table", "../tables/gone.xml"),
                ("t5", "table", "../tables/./table2.xml"),
                ("d1", "drawing", "../drawings/drawing1.xml"),
                ("d2", "drawing", "../drawings/drawing1.xml"),
            ],
        ),
        part(
            "xl/tables/table1.xml",
            r#"<table name="Zed" displayName="Abc" ref="A1:B2"/>"#,
        ),
        part(
            "xl/tables/table2.xml",
            r#"<table displayName="" ref="D5:C1"><autoFilter/></table>"#,
        ),
        part("xl/tables/bad.xml", r#"<table name="Bad" ref="A1:B2:C3"/>"#),
        part(
            "xl/drawings/drawing1.xml",
            format!(
                r#"<xdr:wsDr xmlns:xdr="x" xmlns:c="c" {SHEET_NS}><xdr:twoCellAnchor><xdr:from><xdr:col>0</xdr:col><xdr:colOff>9</xdr:colOff><xdr:row> 4 </xdr:row></xdr:from><xdr:to><xdr:col>5</xdr:col><xdr:row>x</xdr:row></xdr:to><xdr:graphicFrame><c:chart r:id="c2"/></xdr:graphicFrame></xdr:twoCellAnchor><xdr:absoluteAnchor><c:chart r:id="c1"/></xdr:absoluteAnchor><xdr:oneCellAnchor><xdr:from><xdr:col>18446744073709551616</xdr:col><xdr:row>18446744073709551615</xdr:row></xdr:from><xdr:pic/></xdr:oneCellAnchor><xdr:oneCellAnchor><c:chart r:id="c3"/></xdr:oneCellAnchor><xdr:oneCellAnchor><c:chart r:id="c1"/></xdr:oneCellAnchor></xdr:wsDr>"#
            ),
        ),
        relations(
            "xl/drawings/drawing1.xml",
            &[
                ("c1", "chart", "../charts/chart1.xml"),
                ("c2", "chart", "../charts/chart2.xml"),
                ("c3", "chart", "../charts/gone.bin"),
            ],
        ),
        part("xl/charts/chart1.xml", chart),
        part(
            "xl/charts/chart2.xml",
            r#"<chartSpace><chart><plotArea><layout/><barChartChart/></plotArea><legend/></chart></chartSpace>"#,
        ),
        part(
            "xl/worksheets/other.xml",
            format!(r#"<worksheet {SHEET_NS}><dimension ref="A1"/><sheetData/></worksheet>"#),
        ),
        part(
            "xl/worksheets/sheet5.xml",
            format!(
                r#"<x:worksheet xmlns:x="x" {SHEET_NS}><x:sheetData><x:row><x:c t="d"><x:v>2024-01-15</x:v></x:c></x:row></x:sheetData></x:worksheet>"#
            ),
        ),
    ]
}

#[test]
fn workbooks() {
    let strings = r#"<si><t>alpha &lt;1&gt;</t></si><si/><si><r><t>be</t></r><r><t xml:space="preserve"> ta</t></r><rPh sb="0" eb="1"><t>no</t></rPh><phoneticPr fontId="1"/></si>"#;
    let chart = r#"<c:chartSpace xmlns:c="c" xmlns:a="a"><c:date1904/><c:chart><c:title><c:tx><c:rich><a:p><a:r><a:t>ARR
  Growth</a:t></a:r><a:r><a:t> &amp; more</a:t></a:r><a:r><a:t/></a:r></a:p></c:rich></c:tx></c:title><c:plotArea><c:layout/><c:line3DChart><c:ser><c:title><a:t>no</a:t></c:title></c:ser></c:line3DChart><c:barChart/></c:plotArea></c:chart></c:chartSpace>"#;
    let mut missing_list = one_sheet("", "", "");
    missing_list.remove(0);
    let mut no_relations = one_sheet("<sheetData><row><c><v>1</v></c></row></sheetData>", "", "");
    no_relations.remove(1);
    let mut no_sheet = one_sheet("", "", "");
    no_sheet.remove(2);
    let empty_list = vec![part(
        "xl/workbook.xml",
        format!("<workbook {SHEET_NS}><sheets/></workbook>"),
    )];
    let dates = [
        "2024-01-15",
        "2024-1-5",
        "2024-01-15T10:30:00Z",
        "2024-01-15T10:30:00.1239Z",
        "2024-01-15T10:30:00.5+01:00",
        "2024-01-15T00:15:00-02:30",
        "2024-01-15t10:30:00z",
        "2024-01-15 10:30:00Z",
        "2024-02-30",
        "2024-02-29",
        "2023-02-29",
        "2024-13-01",
        "2024-01-15T10:30:00",
        "2024-01-15T24:00:00Z",
        "1899-12-30",
        "1600-02-29T01:02:03.004Z",
        "0001-01-01",
        "0000-01-01T00:00:00Z",
        "9999-12-31T23:59:59.999Z",
        " 2024-01-15 ",
        "soon",
        "",
        "2024-01-15T10:30Z",
        "24-1-5",
        "2024-01-15T10:30:00.Z",
        "2024-01-15T10:30:00+0100",
    ];
    let far_dates = r#"<sheetData><row><c s="1"><v>0</v></c><c s="1"><v>-1</v></c><c s="1"><v>60</v></c><c s="1"><v>1.9999999999</v></c><c s="1"><v>2958466</v></c><c s="1"><v>-693960</v></c><c s="1"><v>1e8</v></c><c s="1"><v>-1e8</v></c><c s="1"><v>1e20</v></c><c s="1"><v>-1e300</v></c><c s="1"><v>95051839.5</v></c><c s="1"><v>95052000.5</v></c><c s="1"><v>45000.123456789</v></c><c s="8"><v>0.5</v></c></row></sheetData>"#;
    let rows = r#"<sheetData><row r="1"><c r="A1"><v>1</v></c></row><row r="18446744073709551615"><c><v>2</v></c><c s="0"/></row><row><c><v>3</v></c></row><row r="1048576"><c><v>4</v></c></row><row><c><v>5</v></c></row><row r="2"><c><v>6</v></c><c r="$D$2"><v>7</v></c><c><v>8</v></c><c r="XFD2"><v>9</v></c><c><v>10</v></c><c r="nowhere"><v>11</v></c><c r="B07"><v>12</v></c></row><row r="0"><c><v>13</v></c></row><row r="x"><c r="C9"><v>14</v></c></row></sheetData>"#;
    let twice = r#"<sheetData><row r="3"><c r="B3"><v>1</v></c><c r="A3"><v>2</v></c></row><row r="1"><c r="B1"><v>3</v></c><c r="B1"><v>4</v></c><c r="B1"/></row><row r="3"><c r="B3" t="str"><v>5</v></c></row></sheetData>"#;

    let cases: Vec<(&str, Parts)> = vec![
        ("cells of all types", one_sheet(&odd_cells(), "", strings)),
        ("styles", one_sheet(&styled_cells(), STYLES, "")),
        ("shared formulas", one_sheet(SHARED, "", "")),
        (
            "shared formulas before their first cell",
            one_sheet(SHARED_BEFORE, "", ""),
        ),
        ("dates in words", one_sheet(&dated_cells(&dates), "", "")),
        ("far dates", one_sheet(far_dates, STYLES, "")),
        ("rows and cells without a place", one_sheet(rows, "", "")),
        ("cells out of order and twice", one_sheet(twice, "", "")),
        ("everything", full_workbook(chart)),
        (
            "a chart without an end",
            full_workbook(&chart[..chart.find("<c:line3DChart><c:ser>").unwrap() + 16]),
        ),
        ("no list of sheets", missing_list),
        ("no relations", no_relations),
        ("no sheet", no_sheet),
        ("an empty list of sheets", empty_list),
        ("a damaged sheet", one_sheet("<a></b>", "", "")),
        ("damaged styles", one_sheet("", "<a></b>", "")),
        ("damaged strings", one_sheet("", "", "<a></b>")),
    ];
    let made: Vec<Value> = cases
        .iter()
        .map(|(name, parts)| {
            let bytes = package(parts);
            case(
                name,
                parts,
                json!({
                    "preview": told(xlsx::extract_xlsx_snapshot(&bytes)),
                    "parsed": parsed(xlsx::parse_xlsx_workbook(&bytes, Some(xlsx::MAX_XLSX_CELLS))),
                }),
            )
        })
        .collect();
    expect_json(AREA, "workbooks.json", &made);
}

#[test]
fn addresses_and_numbers() {
    let addresses = [
        "A1",
        " b2 ",
        "$C$3",
        "$$D$$4",
        "XFD1048576",
        "XFE1",
        "A1048577",
        "A0",
        "A01",
        "AAAA1",
        "1",
        "A",
        "",
        "A1B",
        "A-1",
        "é1",
        "A1é",
        "ZZ99999999",
        "A:1",
        "aB12",
        "A$1$",
    ];
    let ranges = [
        "A1",
        "A1:B2",
        "B2:A1",
        "B1:A2",
        " A1 : B2 ",
        "A1:",
        ":A1",
        "::A1",
        "A1::B2",
        "A1:B2:C3",
        "$A$1:B2",
        "",
        ":",
        "A1:XFE1",
        "A1:A1",
        "C:C",
    ];
    let columns = [
        0usize, 1, 25, 26, 27, 51, 52, 701, 702, 703, 16383, 16384, 1_000_000,
    ];
    let widths = [
        0.0, 0.5, 1.0, 1.7109375, 5.0, 8.43, 8.7109375, 9.140625, 10.0, 14.0, 22.0, 255.0, 300.0,
        1e9, -3.0,
    ];
    let pixels = [0.0, 1.0, 6.4, 6.5, 7.0, 64.0, 100.0, 101.49, 1785.0, 1e6];
    let colors: Vec<Value> = [
        (Some("FF1a2B3c"), None, None, None),
        (Some("00ff00"), None, None, None),
        (Some("0é12345"), None, None, None),
        (Some("ééé12"), None, None, None),
        (Some("FFGG0000"), None, None, None),
        (Some("FF00"), None, None, None),
        (Some(""), Some(5), None, None),
        (None, Some(5), Some(1), None),
        (None, Some(64), Some(1), None),
        (None, None, Some(4), Some(0.4)),
        (None, None, Some(4), Some(-0.25)),
        (None, None, Some(3), Some(0.7999816888943144)),
        (None, None, Some(9), Some(5.0)),
        (None, None, Some(9), Some(-5.0)),
        (None, None, Some(9), Some(0.0)),
        (None, None, Some(10), Some(0.4)),
        (None, None, None, Some(0.4)),
    ]
    .into_iter()
    .map(|(rgb, indexed, theme, tint)| {
        json!([
            rgb,
            indexed,
            theme,
            tint,
            xlsx::read_ooxml_color(rgb, indexed, theme, tint)
        ])
    })
    .collect();
    let palette: Vec<_> = (0..70).map(xlsx::excel_indexed_color).collect();
    let days = [
        0.0,
        1.0,
        59.0,
        60.0,
        61.0,
        -1.0,
        25569.0,
        45000.5,
        45000.99999999,
        2958465.999,
        2958466.0,
        1e7,
        -1e7,
        1e9,
        1e300,
        -0.25,
        0.1,
    ];
    let times = [
        0i64,
        -1,
        1_705_276_800_000,
        -2_209_161_600_000,
        253_402_300_799_999,
    ]
    .map(|t| {
        json!([
            t,
            xlsx::timestamp_ms_to_excel_serial(t, false),
            xlsx::timestamp_ms_to_excel_serial(t, true)
        ])
    });
    let place = |c: CellCoords| json!([c.row, c.col]);
    let made = json!({
        "addresses": addresses.map(|a| json!([a, xlsx::parse_cell_address(a).map(place), xlsx::parse_strict_a1_address(a).map(place)])),
        "ranges": ranges.map(|r| json!([r, xlsx::parse_cell_range(r).map(xlsx::encode_cell_range)])),
        "columns": columns.map(|c| json!([c, xlsx::encode_col_name(c), xlsx::encode_cell_address(CellCoords { row: c, col: c })])),
        "widths": widths.map(|w| { let (px, chars) = xlsx::decode_column_width(w); json!([w, px, chars]) }),
        "pixels": pixels.map(|p| json!([p, xlsx::encode_column_width(p)])),
        "colors": colors,
        "palette": palette,
        "days": days.map(|d| json!([d, xlsx::excel_serial_to_iso_string(d, false), xlsx::excel_serial_to_iso_string(d, true)])),
        "times": times,
    });
    expect_json(AREA, "numbers.json", &made);
}

#[test]
fn shifted_formulas() {
    let formulas = [
        "A1",
        "$A1",
        "A$1",
        "$A$1",
        "A1:B2",
        "A:C",
        "$A:C",
        "1:3",
        "$1:3",
        "XFD1",
        "A1048576",
        "A1:XFD1",
        "SUM(B:B)+SUM(2:2)",
        "LOG10(A1)",
        "A1!B2",
        "'A1'!B2",
        "'It''s A1'!B2",
        "\"A1\"&B1",
        "\"a\"\"B1\"&B1",
        "Table1[A1]+A1",
        "Table1[[#This Row],[A1]]",
        "T['[A1]+A1",
        "Sheet1:Sheet3!A1",
        "[1]Data!A1",
        "#REF!+A1",
        "_xlfn.XLOOKUP(A1,C:C,D:D)",
        "A1:B",
        "A:1",
        "A1:B2:C3",
        "A1.B2",
        "A_1",
        "AAAA1",
        "A0",
        "A01",
        "a1",
        "zz9",
        "1",
        "1.5",
        "1E5",
        "A1 B2",
        "A1:",
        ":A1",
        "A1,B2;C3",
        "{1,2;A1}",
        "é1+A1+Ünter!A1",
        "'A1",
        "\"A1",
        "[A1",
        "$$A1",
        "A$$1",
        "$",
        "A1$",
        "R1C1",
        "A1:B2(",
        "A1:B2!C3",
        "TRUE",
        "A1%",
        "-A1^2",
        "",
        "IF(A1=\"say \"\"B2\"\"\",'Fünf Ü''s'!A1,0)",
        "A1#",
        "@A1",
        "SUM(A1:A3)*$B$1",
        "X'A1'",
        "A1]B1",
        "日本!A1",
    ];
    let shifts = [
        (0i64, 0i64),
        (1, 0),
        (0, 1),
        (2, 3),
        (-1, 0),
        (0, -1),
        (1_048_575, 16_383),
        (i64::MAX, 1),
        (i64::MIN, 0),
    ];
    let made: Vec<Value> = formulas
        .iter()
        .map(|f| {
            // The largest numbers overflow here, and never come from a file.
            let moved: Vec<_> = shifts[..7]
                .iter()
                .map(|(r, c)| xlsx::shift_formula_references(f, *r, *c))
                .collect();
            json!([f, moved])
        })
        .collect();
    expect_json(
        AREA,
        "formulas.json",
        &json!({ "shifts": shifts[..7], "formulas": made }),
    );
}

const WORD_NS: &str =
    r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:mc="mc""#;

fn document(body: &str) -> (String, String) {
    part(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document {WORD_NS}><w:body>{body}</w:body></w:document>"#
        ),
    )
}

/// A header, footer or list of notes.
fn word_part(name: &str, body: &str) -> (String, String) {
    part(name, format!("<w:hdr {WORD_NS}>{body}</w:hdr>"))
}

fn memo(quarter: &str, change: &str, value: &str, version: &str) -> Parts {
    vec![
        document(&format!(
            r#"
    <w:p><w:pPr><w:pStyle w:val="Title"/></w:pPr><w:r><w:t>Board Memo</w:t></w:r></w:p>
    <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>{quarter} Plan</w:t></w:r></w:p>
    <w:p><w:r><w:t>Visible intro</w:t></w:r>{change}</w:p>
    <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Metric</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>{value}</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
  "#
        )),
        word_part(
            "word/header1.xml",
            &format!("<w:p><w:r><w:t>Confidential {version}</w:t></w:r></w:p>"),
        ),
        word_part(
            "word/footer1.xml",
            &format!("<w:p><w:r><w:t>Page {version}</w:t></w:r></w:p>"),
        ),
        part("word/media/image1.png", format!("picture {version}")),
    ]
}

/// Paragraphs and tables in all the places where a file can have them.
fn odd_document() -> String {
    let mut text = String::new();
    for style in [
        "heading 1",
        "Heading 01",
        "HEADING99999999999",
        "Heading4294967295",
        "Heading0",
        "Heading1a",
        "Heading",
        "heading\u{a0}2",
        "Subtitle",
        "title ",
        "Überschrift 1",
        "Headin&#x67;3",
        "",
    ] {
        text.push_str(&format!(
            r#"<w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr><w:r><w:t>{style}</w:t></w:r></w:p>"#
        ));
    }
    text.push_str(r#"<w:p/><w:p w:x="1"></w:p><w:p><w:pPr><w:pStyle w:val="A"></w:pStyle></w:pPr></w:p>
<w:p><w:pPr><w:pStyle w:val="A"/><w:pStyle w:val="B"/><w:pStyle/></w:pPr><w:r><w:t>last  style </w:t><w:tab/><w:t/><w:t></w:t><w:t xml:space="preserve"> a&amp;b&#160;c </w:t><w:br/><w:t>x<!-- no -->y</w:t></w:r></w:p>
<w:p><w:r><w:instrText>PAGE</w:instrText></w:r><w:del><w:r><w:t>gone</w:t><w:delText>gone</w:delText></w:r></w:del><w:hyperlink><w:r><w:t>link</w:t></w:r></w:hyperlink></w:p>
<w:sdt><w:sdtContent><w:p><w:r><w:t>in a control</w:t></w:r></w:p><w:p/><w:tbl><w:tr><w:tc><w:p><w:r><w:t>table in a control</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:sdtContent></w:sdt>
<w:p><w:pPr><w:pStyle w:val="Outer"/></w:pPr><w:r><w:t>before</w:t><mc:AlternateContent><mc:Choice><w:txbxContent><w:p><w:pPr><w:pStyle w:val="Inner"/></w:pPr><w:r><w:t>box</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>table in a box</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:txbxContent></mc:Choice><mc:Fallback><w:p><w:r><w:t>box again</w:t></w:r></w:p></mc:Fallback></mc:AlternateContent><w:t>after</w:t></w:r></w:p>
<w:p><w:r><w:t>before</w:t><x><w:p><w:pPr><w:pStyle w:val="Deep"></w:pStyle></w:pPr></w:p></x></w:r></w:p>
<w:tbl><w:tblPr/><w:tr/><w:tr></w:tr><w:tr><w:tc/><w:tc></w:tc><w:tc><w:p/></w:tc><w:tc><w:p><w:r><w:t>one</w:t></w:r></w:p><w:p><w:r><w:t> </w:t></w:r></w:p><w:p><w:r><w:t>two</w:t></w:r></w:p></w:tc></w:tr>
<w:tr><w:tc><w:p><w:r><w:t>outer</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>nested</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p><w:r><w:t>end</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>lost</w:t><x><w:p><w:r><w:t>box in a cell</w:t></w:r></w:p></x><w:t>lost too</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>keeps</w:t><x><w:tbl><w:tr><w:tc><w:p><w:r><w:t>table in a cell text</w:t></w:r></w:p></w:tc></w:tr></w:tbl></x><w:t>all</w:t></w:r></w:p></w:tc></w:tr>
<w:sdt><w:sdtContent><w:tr><w:sdt><w:tc><w:p><w:del><w:r><w:t>gone</w:t></w:r></w:del><w:ins><w:r><w:t>new</w:t></w:r></w:ins></w:p></w:tc></w:sdt></w:tr></w:sdtContent></w:sdt></w:tbl>
<w:del><w:tbl><w:tr><w:tc><w:p><w:r><w:t>gone</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:del><p><r><t>no prefix</t></r></p><w:sectPr/>"#);
    text
}

#[test]
fn documents() {
    let changed = r#"<w:p><w:pPr><w:rPr><w:ins w:id="0" w:author="Mark"/><w:del/></w:rPr></w:pPr><w:t>no</w:t><w:ins w:id="1" w:author="A &amp; B" w:date="2026-04-01T00:00:00Z"><w:r><w:t>one</w:t><w:instrText> two </w:instrText></w:r><w:ins w:id="2"><w:r><w:t>inner</w:t></w:r><w:del w:id="3" author="plain"><w:r><w:delText>both</w:delText></w:r></w:del></w:ins><w:r><w:t/><w:t></w:t><w:t>three</w:t></w:r></w:ins><w:del><w:r><w:delText xml:space="preserve"> old  text</w:delText><w:delInstrText>no</w:delInstrText></w:r></w:del></w:p>"#;
    let deep = |count: usize| {
        document(&format!(
            "{}<w:t>x</w:t>{}",
            "<w:ins>".repeat(count),
            "</w:ins>".repeat(count)
        ))
    };
    let cut = |name: &str| part(name, format!("<w:hdr {WORD_NS}><w:p></w:q></w:hdr>"));
    let cases: Vec<(&str, Parts)> = vec![
        (
            "memo before",
            memo(
                "Q1",
                r#"<w:del w:author="Alice"><w:r><w:delText>removed words</w:delText></w:r></w:del>"#,
                "100",
                "v1",
            ),
        ),
        (
            "memo after",
            memo(
                "Q2",
                r#"<w:ins w:author="Bob" w:date="2026-04-01T00:00:00Z"><w:r><w:t>approved</w:t></w:r></w:ins>"#,
                "250",
                "v2",
            ),
        ),
        ("places of paragraphs", vec![document(&odd_document())]),
        (
            "headers and changes",
            vec![
                word_part(
                    "word/header2.xml",
                    "<w:p/><w:p><w:r><w:t>first</w:t></w:r><w:p><w:r><w:t>inner</w:t></w:r></w:p></w:p><w:t>no</w:t><w:p><w:del><w:r><w:t>gone</w:t></w:r></w:del></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>second</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
                ),
                word_part("word/header10.xml", changed),
                word_part("word/HEADER1.XML", "<w:p><w:r><w:t>big</w:t></w:r></w:p>"),
                word_part("word/header/part.xml", "<w:p><w:t>no</w:t></w:p>"),
                word_part("word/headers.xml", ""),
                word_part("word/footer.xml", "<w:p><w:t>foot</w:t></w:p>"),
                word_part("word/footnotes.xml", changed),
                word_part("word/endnotes.xml", changed),
                word_part("word/comments.xml", changed),
                word_part("word/header1.xml.bak", changed),
                document(changed),
                part("word/media/a.jpeg", "a"),
                part("word/media/b.unknown", "b"),
                part("word/media/", ""),
                part("other/media/c.png", "c"),
            ],
        ),
        ("deepest change", vec![deep(64)]),
        ("change too deep", vec![deep(65)]),
        ("no document", vec![word_part("word/header1.xml", "")]),
        (
            "no body",
            vec![part(
                "word/document.xml",
                format!("<w:document {WORD_NS}><w:p/></w:document>"),
            )],
        ),
        ("empty body", vec![document("")]),
        (
            "body without content",
            vec![part(
                "word/document.xml",
                format!("<w:document {WORD_NS}><w:body/></w:document>"),
            )],
        ),
        ("damaged document", vec![cut("word/document.xml")]),
        (
            "damaged header",
            vec![document(""), cut("word/header1.xml")],
        ),
        (
            "damaged notes",
            vec![document(""), cut("word/footnotes.xml")],
        ),
    ];
    let cases: Vec<Value> = cases
        .iter()
        .map(|(name, parts)| {
            let preview = told(crate::docx::extract_docx_snapshot(&package(parts)));
            case(name, parts, json!({ "preview": preview }))
        })
        .collect();
    expect_json(AREA, "documents.json", &json!(cases));
}

const SLIDE_NS: &str = r#"xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

fn slide(name: &str, shapes: &str) -> (String, String) {
    part(
        name,
        format!("<p:sld {SLIDE_NS}><p:cSld><p:spTree>{shapes}</p:spTree></p:cSld></p:sld>"),
    )
}

fn notes(text: &str) -> (String, String) {
    part(
        "ppt/notesSlides/notesSlide1.xml",
        format!(
            "<p:notes {SLIDE_NS}><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:notes>"
        ),
    )
}

fn words(text: &str) -> String {
    format!("<p:sp><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>")
}

/// A presentation whose list has `slides` as `(id, relation)`.
fn slide_list(slides: &[(&str, &str)]) -> (String, String) {
    let ids: String = slides
        .iter()
        .map(|(id, link)| format!(r#"<p:sldId id="{id}" r:id="{link}"/>"#))
        .collect();
    part(
        "ppt/presentation.xml",
        format!("<p:presentation {SLIDE_NS}><p:sldIdLst>{ids}</p:sldIdLst></p:presentation>"),
    )
}

fn deck(x: u32, title: &str, version: &str) -> Parts {
    vec![
        slide_list(&[("256", "rId2")]),
        relations(
            "ppt/presentation.xml",
            &[("rId2", "slide", "slides/slide2.xml")],
        ),
        slide(
            "ppt/slides/slide2.xml",
            &format!(
                r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title 1"/></p:nvSpPr><p:spPr><a:xfrm><a:off x="{x}" y="200"/><a:ext cx="3000" cy="800"/></a:xfrm></p:spPr><p:txBody><a:p><a:r><a:t>{title}</a:t></a:r></a:p></p:txBody></p:sp>"#
            ),
        ),
        relations(
            "ppt/slides/slide2.xml",
            &[
                ("rId1", "notesSlide", "../notesSlides/notesSlide1.xml"),
                ("rId2", "image", "../media/logo.png"),
            ],
        ),
        notes(&format!("Speaker note {version}")),
        part("ppt/media/logo.png", format!("logo {version}")),
    ]
}

fn odd_shapes() -> String {
    let mut text = String::from(
        r#"<p:nvGrpSpPr><p:cNvPr id="0" name="no"/></p:nvGrpSpPr><a:t>no</a:t><a:off x="1" y="1"/>
<p:grpSp><p:nvGrpSpPr><p:cNvPr id="1" name="Group &amp; co"></p:cNvPr><p:cNvPr id="9" name="second"/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="-5" y="1.5"/><a:ext cx="1e3" cy="2"/><a:chOff x="7" y="7"/><a:chExt cx="7" cy="7"/></a:xfrm></p:grpSpPr><p:pic><p:nvPicPr><p:cNvPr name="only a name"/></p:nvPicPr><p:spPr><a:xfrm/><a:off x="3" y="3"/></p:spPr></p:pic><p:sp><p:nvSpPr><p:cNvPr id="7" name="Box"/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>hi</a:t></a:r><a:r><a:t xml:space="preserve"> there </a:t></a:r><a:fld><a:t>3</a:t></a:fld></a:p><a:p><a:r><a:t/></a:r><a:r><a:t>&lt;b&gt;</a:t></a:r></a:p></p:txBody></p:sp></p:grpSp>
<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="" name=""/></p:nvGraphicFramePr><p:xfrm><a:off x="" y=" 4 "/><a:ext cx="NaN" cy="inf"/></p:xfrm><a:graphic><a:graphicData><a:tbl><a:tr><a:tc><a:txBody><a:p><a:r><a:t>cell</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>
<p:cxnSp><p:nvCxnSpPr><p:cNvPr id="12" name="Line"/></p:nvCxnSpPr><p:spPr><a:xfrm flipH="1"><a:off x="0.1" y="1e400"></a:off><a:ext cx="123456789012345680" cy="-0"/></a:xfrm></p:spPr></p:cxnSp>
<p:sp/><p:pic/><p:sp><x><p:nvSpPr><p:cNvPr id="5" name="too deep"/></p:nvSpPr><y><a:xfrm><a:off x="1" y="1"/></a:xfrm></y></x></p:sp>
<p:sp><p:nvSpPr><p:cNvPr id="6"/></p:nvSpPr><p:spPr><a:xfrm><a:off x="1" y="2"/><a:off x="bad"/></a:xfrm></p:spPr></p:sp>"#,
    );
    text.push_str(&words("last  \n one"));
    text
}

/// The preview with the fingerprints that the app gives. They hash an object of `json!`, whose fields stand in their
/// order in the app and in that of the alphabet in a test of this crate alone, as another crate turns on
/// `preserve_order`.
fn slides_preview(
    parts: &Parts,
    options: &crate::pptx::PptxExtractOptions,
) -> Result<crate::pptx::PptxSnapshot, String> {
    let mut deck = crate::pptx::extract_pptx_snapshot_with_options(&package(parts), options)?;
    for slide in &mut deck.slides {
        let text = |value: &str| serde_json::to_string(value).unwrap();
        let media: Vec<String> = slide
            .media
            .iter()
            .map(|m| {
                format!(
                    r#"{{"path":{},"sha256":{}}}"#,
                    text(&m.path),
                    text(&m.sha256)
                )
            })
            .collect();
        let whole = format!(
            r#"{{"text":{},"notes":{},"shapes":{},"media":[{}]}}"#,
            text(&slide.text),
            text(&slide.notes),
            serde_json::to_string(&slide.shapes).unwrap(),
            media.join(",")
        );
        slide.fingerprint = crate::sha256_hex(whole.as_bytes());
    }
    Ok(deck)
}

#[test]
fn slides() {
    let groups = |count: usize| {
        let shapes = format!(
            "{}{}",
            "<p:grpSp>".repeat(count),
            "</p:grpSp>".repeat(count)
        );
        vec![slide("ppt/slides/slide1.xml", &shapes)]
    };
    let mut more_media = deck(1, "Media", "v1");
    more_media[3] = relations(
        "ppt/slides/slide2.xml",
        &[
            ("rId9", "image", "../media/z.gif"),
            ("rId1", "video", "../media/movie.mp4"),
            ("rId3", "audio", "/ppt/media/z.gif"),
            ("rId4", "image", "../media/gone.png"),
            ("rId5", "image", "../other/logo.png"),
            ("rId6", "hdphoto/media", "../media/logo.png"),
            ("rId7", "notesSlide", "../notesSlides/gone.xml"),
            ("rId8", "slideLayout", "../slideLayouts/slideLayout1.xml"),
        ],
    );
    more_media.push(part("ppt/media/z.gif", "GIF89a"));
    more_media.push(part("ppt/media/movie.mp4", "movie"));
    more_media.push(part("ppt/media/unused.svg", "<svg/>"));
    let one = || slide("ppt/slides/slide1.xml", &words("One"));
    let two = || slide("ppt/slides/slide2.xml", &words("Two"));
    let list = |targets: &[(&str, &str, &str)]| relations("ppt/presentation.xml", targets);
    let mut all: Vec<(&str, Parts, Option<usize>, bool)> = vec![
        ("deck before", deck(100, "Opening Slide", "v1"), None, true),
        (
            "deck after",
            deck(500, "Updated Opening Slide", "v2"),
            None,
            true,
        ),
        (
            "without media",
            deck(100, "Opening Slide", "v1"),
            Some(5),
            false,
        ),
        ("media of slides", more_media, None, true),
        (
            "slides and notes twice",
            vec![
                slide_list(&[
                    ("256", "rId1"),
                    ("257", "rId1"),
                    ("258", "rId2"),
                    ("259", "rId3"),
                ]),
                list(&[
                    ("rId1", "slide", "slides/slide1.xml"),
                    ("rId2", "slide", "./slides/slide1.xml"),
                    ("rId3", "slide", "slides/slide2.xml"),
                ]),
                one(),
                two(),
                relations(
                    "ppt/slides/slide1.xml",
                    &[("rId1", "notesSlide", "../notesSlides/notesSlide1.xml")],
                ),
                relations(
                    "ppt/slides/slide2.xml",
                    &[("rId1", "notesSlide", "../notesSlides/notesSlide1.xml")],
                ),
                notes("Shared note"),
            ],
            None,
            true,
        ),
        (
            "shapes of all kinds",
            vec![slide("ppt/slides/slide1.xml", &odd_shapes())],
            None,
            true,
        ),
        ("deepest groups", groups(64), None, true),
        ("groups too deep", groups(65), None, true),
        (
            "slides without a list",
            vec![
                slide("ppt/slides/slide10.xml", &words("Ten")),
                slide("ppt/slides/slide2.xml", &words("Two")),
                slide("ppt/slides/slide99999999999999999999999.xml", ""),
                slide("ppt/slides/Slide3.XML", &words("Three")),
                slide("ppt/slides/slide02.xml", &words("Two again")),
                slide("ppt/slides/slide.xml", ""),
                slide("ppt/slides/slidex.xml", ""),
                slide("ppt/slides/slide1.xml.xml", ""),
                slide("ppt/slides/more/slide1.xml", ""),
            ],
            None,
            true,
        ),
        (
            "list that leads nowhere",
            vec![
                part(
                    "ppt/presentation.xml",
                    format!(
                        r#"<p:presentation {SLIDE_NS}><p:sldId id="1"/><p:sldId id="2" r:id="none"/><p:sldId id="3" r:id="rId1"/></p:presentation>"#
                    ),
                ),
                list(&[("rId1", "theme", "slides/slide1.xml")]),
                one(),
            ],
            None,
            true,
        ),
        (
            "slide without a number of its own",
            vec![
                part(
                    "ppt/presentation.xml",
                    format!(
                        r#"<p:presentation {SLIDE_NS}><p:sldId r:id="rId1"></p:sldId></p:presentation>"#
                    ),
                ),
                list(&[("rId1", "slideMaster", "slides/slide1.xml")]),
                one(),
            ],
            None,
            true,
        ),
        (
            "missing slide",
            vec![
                slide_list(&[("256", "rId1")]),
                list(&[("rId1", "slide", "slides/slide7.xml")]),
                one(),
            ],
            None,
            true,
        ),
        ("no slides", vec![slide_list(&[])], None, true),
        (
            "not a slide",
            vec![part("ppt/slides/slide1.xml", "<p:other xmlns:p=\"p\"/>")],
            None,
            true,
        ),
        (
            "damaged slide",
            vec![part("ppt/slides/slide1.xml", "<sld><a></b></sld>")],
            None,
            true,
        ),
        (
            "damaged list",
            vec![part("ppt/presentation.xml", "<sld><a></b></sld>"), one()],
            None,
            true,
        ),
        (
            "damaged notes",
            vec![
                one(),
                relations(
                    "ppt/slides/slide1.xml",
                    &[("rId1", "notesSlide", "../notes.xml")],
                ),
                part("ppt/notes.xml", "<n><a></b></n>"),
            ],
            None,
            true,
        ),
    ];
    for (name, max) in [
        ("limit of none", 0),
        ("limit of one", 1),
        ("limit of two", 2),
    ] {
        all.push((name, vec![one(), two()], Some(max), true));
    }
    let cases: Vec<Value> = all
        .iter()
        .map(|(name, parts, max_slides, include_media)| {
            let options = crate::pptx::PptxExtractOptions {
                max_slides: *max_slides,
                include_media: *include_media,
            };
            let preview = told(slides_preview(parts, &options));
            case(
                name,
                parts,
                json!({ "maxSlides": max_slides, "hasMedia": include_media, "preview": preview }),
            )
        })
        .collect();
    expect_json(AREA, "slides.json", &json!(cases));
}

/// What a file has after an edit: only the parts that are not the same as before.
fn edited(parts: &Parts, kind: &str, changes: &[OfficeChange], order: Option<&[usize]>) -> Value {
    let before = package(parts);
    let after = match office_edit::edit_office(&before, kind, changes, order) {
        Ok(after) => after,
        Err(message) => return json!({ "error": message }),
    };
    let mut archive = open_bounded_zip(&after).unwrap();
    let changed: Vec<Value> = parts
        .iter()
        .filter_map(|(name, text)| {
            let new = read_zip_text(&mut archive, name).unwrap();
            (new != *text).then(|| json!([name, new]))
        })
        .collect();
    let content = office_edit::read_office(&after, kind);
    json!({ "parts": changed, "isSame": before == after, "content": told(content) })
}

fn change(id: &str, text: &str) -> OfficeChange {
    OfficeChange {
        id: id.to_owned(),
        text: Some(text.to_owned()),
        ..Default::default()
    }
}

fn range(start: usize, end: usize, marks: [Option<bool>; 3]) -> OfficeRange {
    OfficeRange {
        start,
        end,
        bold: marks[0],
        italic: marks[1],
        underline: marks[2],
    }
}

type EditCase = (Vec<OfficeChange>, Option<Vec<usize>>);

fn edit_case(name: &str, kind: &str, parts: &Parts, edits: Vec<EditCase>) -> Value {
    let results: Vec<Value> = edits
        .iter()
        .map(|(changes, order)| {
            json!({ "changes": changes, "order": order, "result": edited(parts, kind, changes, order.as_deref()) })
        })
        .collect();
    let content = told(office_edit::read_office(&package(parts), kind));
    case(
        name,
        parts,
        json!({ "kind": kind, "content": content, "edits": results }),
    )
}

/// The same edits for each block of a file: other text, marks for all, marks for a piece, new lines and a style.
fn usual_edits(parts: &Parts, kind: &str) -> Vec<EditCase> {
    let blocks = office_edit::read_office(&package(parts), kind)
        .unwrap()
        .blocks;
    let each = |make: &dyn Fn(&str, &str) -> OfficeChange| -> EditCase {
        let changes = blocks.iter().map(|b| make(&b.id, &b.text)).collect();
        (changes, None)
    };
    let mut out = vec![
        each(&|id, text| change(id, text)),
        each(&|id, text| change(id, &format!("New {text} & <end>"))),
        each(&|id, _| change(id, "")),
        each(&|id, text| change(id, &format!("{text}\nsecond\r\n\tthird\rlast\n"))),
        each(&|id, _| OfficeChange {
            bold: Some(true),
            italic: Some(false),
            underline: Some(true),
            ..OfficeChange {
                id: id.to_owned(),
                ..Default::default()
            }
        }),
        each(&|id, text| OfficeChange {
            underline: Some(false),
            ranges: vec![
                range(0, 1, [Some(true), None, None]),
                range(2, 5, [None, Some(true), Some(true)]),
                range(5, 6, [Some(false), None, None]),
            ],
            ..change(id, &format!("'ab\"c\n{text}"))
        }),
    ];
    if kind == "word" {
        for style in ["Heading1", "Normal"] {
            out.push(each(&|id, text| OfficeChange {
                style: Some(style.to_owned()),
                ..change(id, &text.replace(' ', "\n"))
            }));
        }
    }
    out
}

fn editor_document() -> String {
    String::from(
        r#"<w:p><w:pPr><w:pStyle w:val="Title"/><w:jc w:val="center"/></w:pPr><w:r><w:t>See </w:t></w:r><w:bookmarkStart w:id="0"/><w:hyperlink r:id="rId7"><w:r w:rsidR="1"><w:rPr><w:b/><w:color w:val="E24547"/></w:rPr><w:t>link</w:t></w:r></w:hyperlink><w:bookmarkEnd w:id="0"/><w:r><w:t xml:space="preserve"> now &amp; later.</w:t></w:r><!-- note --></w:p>
<w:p><w:r><w:drawing><image r:id="rId5"/></w:drawing></w:r></w:p>
<w:tbl><w:tr><w:tc><w:p><w:r><w:t>X</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl></w:tc><w:tc><w:p><w:r><w:t>Y</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc/><w:tc><w:p><w:r><w:t>Z</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
<w:p><w:pPr><w:rPr><w:i/><w:u w:val="single"/></w:rPr></w:pPr><w:r><w:rPr><w:rStyle w:val="S"/><w:rFonts w:ascii="Arial"/> <!-- keep --><w:b w:val="0"/><w:bCs/><w:i w:val="off"/><w:iCs/><w:sz w:val="22"/><w:u w:val="none"/><w:lang w:val="en"/></w:rPr><w:t>one</w:t><w:tab/><w:t>two</w:t><w:br/><w:cr/><w:br w:type="textWrapping"/><w:t/></w:r><w:r><w:rPr/><w:t>three</w:t></w:r><w:r><w:rPr></w:rPr><w:t></w:t></w:r></w:p>
<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><w:p><w:ins><w:r><w:t>new</w:t></w:r></w:ins></w:p><w:p><w:r><w:t>page</w:t><w:br w:type="page"/></w:r></w:p><w:p><w:r><w:t>a</w:t><w:drawing/></w:r></w:p>
<w:sdt><w:sdtContent><w:p><w:r><w:t>control</w:t></w:r></w:p></w:sdtContent></w:sdt><w:del><w:p/></w:del><w:p><w:smartTag><w:r><w:t>tag</w:t></w:r></w:smartTag></w:p><w:p><x:r xmlns:x="other"><x:t>other</x:t></x:r></w:p>
<w:p ></w:p><w:p	w:rsidR='a>b'/><w:p><w:pPr><w:numPr/><w:sectPr/></w:pPr><w:r><w:t>end of section</w:t></w:r></w:p>
<w:p><w:r><w:t>First</w:t><w:br/><w:t>later</w:t></w:r><w:r><w:t>é🚲</w:t></w:r></w:p><w:p><w:pPr/><w:r><w:rPr><w:b/><w:i/><w:u/></w:rPr><w:t>all marks</w:t></w:r></w:p><w:sectPr><w:pgSz w:w='6000'/></w:sectPr>"#,
    )
}

fn editor_deck() -> Parts {
    vec![
        part(
            "ppt/presentation.xml",
            r#"<p:presentation xmlns:p="ppt" xmlns:r="rel"><p:sldIdLst><p:sldId id="345" r:id="rId4"/> <p:sldId id="299" r:id="rId3"><p:extLst/></p:sldId><!-- x --></p:sldIdLst><p:sldSz cx="1000" cy="500"/></p:presentation>"#,
        ),
        relations(
            "ppt/presentation.xml",
            &[
                ("rId4", "slide", "slides/slide2.xml"),
                ("rId3", "slide", "slides/slide1.xml"),
            ],
        ),
        part(
            "ppt/slides/slide2.xml",
            r#"<p:sld xmlns:p="ppt" xmlns:a="drawing"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr name="Heading 1"/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="100" y="100"/><a:ext cx="300" cy="250"/></a:xfrm></p:spPr><p:txBody><a:p><a:pPr><a:defRPr b="1"/></a:pPr><a:r><a:rPr lang="en" i="1"  u = "sng" x:b="9" xmlns:x="x"><a:latin typeface="Calibri"/></a:rPr><a:t>First slide</a:t></a:r><a:br><a:rPr u="none"/></a:br><a:r><a:t>more</a:t></a:r><a:endParaRPr/></a:p><a:p><a:fld><a:t>3</a:t></a:fld></a:p></p:txBody></p:sp>
<p:grpSp><p:sp><p:nvSpPr><p:cNvPr name="  "/><p:nvPr><p:ph type="subTitle"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="10" cy="10"/></a:xfrm></p:spPr><p:txBody><a:p><a:r><a:t>grouped</a:t></a:r></a:p></p:txBody></p:sp></p:grpSp>
<p:sp><p:nvSpPr><p:cNvPr name=" "/></p:nvSpPr><p:spPr><a:xfrm><a:off x="-100" y="400"/><a:ext cx="2000" cy="1000"/></a:xfrm></p:spPr><p:txBody><a:p><a:r><a:rPr b='1'></a:rPr><a:t>no name</a:t></a:r></a:p></p:txBody></p:sp>
<p:graphicFrame><a:tbl><a:tr><a:tc><a:txBody><a:p><a:r><a:t>cell</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></p:graphicFrame></p:spTree></p:cSld></p:sld>"#,
        ),
        part(
            "ppt/slides/slide1.xml",
            r#"<p:sld xmlns:p="ppt" xmlns:a="drawing"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr name="My textbox"/></p:nvSpPr><p:txBody><a:p><a:r><a:t>Second slide</a:t></a:r></a:p><a:p><a:endParaRPr lang="en"/></a:p><a:p/></p:txBody></p:sp><p:sp><p:nvSpPr><p:cNvPr name="xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx🚲yyy"/></p:nvSpPr><p:spPr><a:xfrm><a:off x="1000" y="0"/><a:ext cx="5" cy="5"/></a:xfrm></p:spPr><p:txBody><a:p><a:hlinkClick><a:r><a:t>odd</a:t></a:r></a:hlinkClick></a:p><a:p/></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#,
        ),
        relations(
            "ppt/slides/slide2.xml",
            &[("rId1", "notesSlide", "../notesSlides/notesSlide1.xml")],
        ),
        part(
            "ppt/notesSlides/notesSlide1.xml",
            r#"<p:notes xmlns:p="ppt" xmlns:a="drawing"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Presenter notes</a:t></a:r></a:p></p:txBody></p:sp><p:sp><p:nvSpPr><p:nvPr><p:ph type="sldNum"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>1</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:notes>"#,
        ),
        part("ppt/media/image1.png", "image data"),
    ]
}

/// Slides without text: with an own number for the new box, with an empty title, and with empty text.
fn empty_slides() -> Parts {
    vec![
        part(
            "ppt/slides/slide1.xml",
            r#"<p:sld xmlns:p="ppt"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="7"/></p:nvGrpSpPr><p:grpSpPr/><p:extLst/></p:spTree></p:cSld></p:sld>"#,
        ),
        part(
            "ppt/slides/slide2.xml",
            r#"<p:sld xmlns:p="ppt"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="ctrTitle"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp></p:spTree></p:cSld></p:sld>"#,
        ),
        part(
            "ppt/slides/slide3.xml",
            r#"<p:sld xmlns:p="ppt" xmlns:a="drawing"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:endParaRPr lang="en"/></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#,
        ),
        part(
            "ppt/slides/slide4.xml",
            r#"<p:sld xmlns:p="http://purl.oclc.org/ooxml/presentationml/main"><p:cSld><p:spTree/></p:cSld></p:sld>"#,
        ),
        part("ppt/slides/slide5.xml", r#"<p:sld xmlns:p="ppt"/>"#),
    ]
}

#[test]
fn edits() {
    let words = |body: &str| {
        vec![
            part(
                "word/document.xml",
                format!(
                    r#"<w:document {WORD_NS} xmlns:r="{RELATION}"><w:body>{body}</w:body></w:document>"#
                ),
            ),
            part("word/media/sample.png", "binary-image"),
        ]
    };
    let full = words(&editor_document());
    let mut full_edits = usual_edits(&full, "word");
    let bad = |make: &dyn Fn(OfficeChange) -> OfficeChange| -> EditCase {
        (vec![make(change("w0-0", "é🚲 wow"))], None)
    };
    let marks = [Some(true), None, None];
    full_edits.extend([
        (vec![], None),
        (vec![], Some(vec![])),
        (vec![change("w0-99", "no")], None),
        (vec![change("w0-0", "a"), change("w0-0", "b")], None),
        (vec![change("w0-0", "bad\0xml")], None),
        (vec![change("w0-0", "bad\u{ffff}xml")], None),
        bad(&|c| OfficeChange {
            ranges: vec![range(1, 6, marks)],
            ..c
        }),
        bad(&|c| OfficeChange {
            ranges: vec![range(2, 2, marks)],
            ..c
        }),
        bad(&|c| OfficeChange {
            ranges: vec![range(2, 99, marks)],
            ..c
        }),
        bad(&|c| OfficeChange {
            ranges: vec![range(2, 6, [None; 3])],
            ..c
        }),
        bad(&|c| OfficeChange {
            ranges: vec![range(2, 7, marks), range(6, 8, marks)],
            ..c
        }),
        bad(&|c| OfficeChange {
            ranges: vec![range(0, 2, marks), range(2, 6, marks), range(7, 10, marks)],
            ..c
        }),
    ]);
    let plain = |xml: &str| vec![part("word/document.xml", xml)];
    let blank = |parts: &Parts| -> Vec<EditCase> {
        let id = &office_edit::read_office(&package(parts), "word")
            .unwrap()
            .blocks[0]
            .id;
        let bold = OfficeChange {
            bold: Some(true),
            style: Some("Heading2".to_owned()),
            ..change(id, "First\n\nLast")
        };
        vec![
            (vec![bold], None),
            (vec![change(id, "Tab\there")], None),
            (vec![], None),
        ]
    };
    let mut cases = vec![edit_case("document", "word", &full, full_edits)];
    for (name, parts) in [
        ("empty document", words("")),
        (
            "only a section",
            words("<w:sectPr><w:pgSz w:w='6000'/></w:sectPr>"),
        ),
        ("empty paragraph", words("<w:p/>")),
        (
            "other prefix",
            plain(r#"<b:document xmlns:b="ns"><b:body/></b:document>"#),
        ),
        (
            "no prefix",
            plain(
                r#"<document xmlns="n&amp;s"><body><p><r><rPr><b val="0"/></rPr><t>x</t></r></p></body></document>"#,
            ),
        ),
        (
            "no namespace",
            plain(r#"<document><body><p><r><t>x</t></r></p></body></document>"#),
        ),
        (
            "nested prefixes",
            plain(
                r#"<w:document xmlns:w="one"><w:body><w:p xmlns:w="two"/><w:p><w:x xmlns:w="two"/><w:r><w:t>x</w:t></w:r></w:p></w:body></w:document>"#,
            ),
        ),
    ] {
        let edits = blank(&parts);
        cases.push(edit_case(name, "word", &parts, edits));
    }
    let deck = editor_deck();
    let mut deck_edits = usual_edits(&deck, "slides");
    let title = || change("s0-0", "New title\nQ&A");
    for order in [
        vec![1, 0],
        vec![0, 1],
        vec![0, 0],
        vec![1],
        vec![1, 2],
        vec![0, 1, 2],
        vec![],
    ] {
        deck_edits.push((vec![title()], Some(order)));
    }
    deck_edits.push((vec![], Some(vec![0, 1])));
    deck_edits.push((
        vec![OfficeChange {
            style: Some("Title".to_owned()),
            ..title()
        }],
        None,
    ));
    cases.push(edit_case("deck", "slides", &deck, deck_edits));
    let mut empty = empty_slides();
    let empty_edits = usual_edits(&empty, "slides");
    cases.push(edit_case(
        "slides without text",
        "slides",
        &empty,
        empty_edits,
    ));
    empty.push(slide_list(&[("256", "rId1")]));
    cases.push(edit_case(
        "slides without relations",
        "slides",
        &empty,
        vec![(vec![], Some(vec![0, 1, 2, 3, 4]))],
    ));
    let mut signed = full.clone();
    signed.push(part("_xmlsignatures/sig1.xml", "<signature/>"));
    cases.push(edit_case(
        "signed",
        "word",
        &signed,
        vec![(vec![], None), (vec![change("w0-0", "x")], None)],
    ));
    for (name, kind, parts) in [
        ("no document", "word", deck.clone()),
        ("no slides", "slides", full.clone()),
        ("no body", "word", plain(r#"<w:document xmlns:w="w"/>"#)),
        ("other root", "word", plain("<a><p/></a>")),
    ] {
        cases.push(edit_case(
            name,
            kind,
            &parts,
            vec![(vec![], None), (vec![change("w0-0", "x")], None)],
        ));
    }
    expect_json(AREA, "edits.json", &json!(cases));
}

/// Numbers that look random and are the same each time.
struct Dice(u64);

impl Dice {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % limit
    }

    fn text(&mut self, most: usize, letters: &[char]) -> String {
        (0..self.below(most + 1))
            .map(|_| letters[self.below(letters.len())])
            .collect()
    }
}

/// Many paragraphs with short runs, and new texts that share more or less with the old ones. The new parts show where each
/// run went.
#[test]
fn texts_that_change() {
    let mut dice = Dice(7);
    let mut body = String::new();
    let mut changes = vec![];
    for index in 0..TEXTS {
        let letters: &[char] = match index % 4 {
            0 => &['a', 'b'],
            1 => &['a', 'b', 'c', 'd', ' '],
            2 => &['x', 'é', '🚲'],
            _ => &['e', 't', 'a', 'o', 'i', 'n', ' ', 's', 'h', 'r'],
        };
        let mut old: Vec<String> = vec![];
        for _ in 0..2 + dice.below(8) {
            old.push(dice.text(9, letters));
        }
        body.push_str("<a:p>");
        for run in &old {
            body.push_str(&format!("<a:r><a:t>{run}</a:t></a:r>"));
        }
        body.push_str("</a:p>");
        let mut new: Vec<char> = old.concat().chars().collect();
        if index % 7 == 0 {
            new = dice.text(60, letters).chars().collect();
        }
        for _ in 0..dice.below(5) {
            let from = dice.below(new.len() + 1);
            let to = (from + dice.below(6)).min(new.len());
            let piece = dice.text(6, letters);
            new.splice(from..to, piece.chars());
        }
        let new: String = new.into_iter().collect();
        changes.push(change(&format!("s0-{index}"), &new));
    }
    let parts = vec![slide(
        "ppt/slides/slide1.xml",
        &format!("<p:sp><p:txBody>{body}</p:txBody></p:sp>"),
    )];
    let result = edited(&parts, "slides", &changes, None);
    let texts_of = |xml: &str| -> Vec<usize> {
        let pieces = xml.split("<a:t>").skip(1);
        pieces.map(|p| p.find("</a:t>").unwrap()).collect()
    };
    let runs = [("a", 30_000), ("bc", 10_000), ("d", 20_000)]
        .map(|(piece, times)| format!("<a:r><a:t>{}</a:t></a:r>", piece.repeat(times)));
    let long = vec![slide(
        "ppt/slides/slide1.xml",
        &format!(
            "<p:sp><p:txBody><a:p>{}</a:p></p:txBody></p:sp>",
            runs.concat()
        ),
    )];
    let text = ["a".repeat(29_000), "x".repeat(7001), "d".repeat(15_000)].concat();
    let long = edited(&long, "slides", &[change("s0-0", &text)], None);
    let long = texts_of(long["parts"][0][1].as_str().unwrap());
    let texts: Vec<_> = changes.iter().map(|c| c.text.clone().unwrap()).collect();
    expect_json(
        AREA,
        "texts.json",
        &json!({ "name": "texts", "parts": parts, "texts": texts, "new": result["parts"][0][1], "long": long }),
    );
}

const TEXTS: usize = 200;
