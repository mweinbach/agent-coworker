use serde_json::{Value as Json, json};

use super::*;
use crate::sheets::model::{CondKind, DrawingKind, HAlign, LineStyle, Sheet};
use crate::sheets::package::Package;
use crate::sheets::write::blank_xlsx;

mod charts;
mod clips;
mod html;
mod macros;
mod moving;
mod objects;
mod pivot_files;
mod pivot_filters;
mod pivot_items;
mod pivot_outside;
mod pivots;
mod slicers;

fn new_book(sheets: &[&str]) -> Vec<u8> {
    let names: Vec<String> = sheets.iter().map(|s| (*s).to_owned()).collect();
    blank_xlsx(&names).unwrap()
}

fn try_edit(bytes: &[u8], ops: Json) -> Result<Edited, String> {
    edit_xlsx(bytes, &parse_ops(&ops)?)
}

fn edit(bytes: &[u8], ops: Json) -> Edited {
    try_edit(bytes, ops).unwrap()
}

fn read(bytes: &[u8]) -> Workbook {
    XlsxFile::open(bytes).unwrap().read().unwrap()
}

/// What a sheet shows, cell by cell.
fn shown(book: &Workbook, sheet: &str, range: &str) -> Vec<String> {
    let sheet = &book.sheets[book.sheet_index(sheet).unwrap()];
    let area = Area::parse(range).unwrap();
    let cells =
        (area.top..=area.bottom).flat_map(|r| (area.left..=area.right).map(move |c| (r, c)));
    cells
        .map(|(r, c)| {
            sheet
                .cell(r, c)
                .map(|c| book.shown(c).text)
                .unwrap_or_default()
        })
        .collect()
}

fn formula(sheet: &Sheet, cell: &str) -> String {
    let at = Area::parse(cell).unwrap();
    sheet
        .cell(at.top, at.left)
        .and_then(|c| c.formula.clone())
        .map(|f| f.to_string())
        .unwrap_or_default()
}

fn text(bytes: &[u8], part: &str) -> String {
    Package::open(bytes).unwrap().text(part).unwrap().unwrap()
}

/// Every part has to be well-formed, and every link has to lead somewhere.
fn check_package(bytes: &[u8]) {
    let mut package = Package::open(bytes).unwrap();
    for part in package.part_names() {
        if part.ends_with(".xml") || part.ends_with(".rels") {
            package.document(&part).unwrap();
        }
        for link in package.relationships(&part).unwrap() {
            assert!(
                link.external || package.contains(&link.target),
                "{part} links to {}",
                link.target
            );
        }
    }
}

fn budget() -> Vec<u8> {
    edit(
        &new_book(&["Budget", "Notes"]),
        json!([
            {"op": "set", "range": "Budget!A1", "values": [
                ["Item", "Qty", "Price", "Total"],
                ["Desk", 2, 100.5, "=B2*C2"],
                ["Chair", 4, 50, "=B3*C3"],
                ["Lamp", 1, 20, "=B4*C4"],
                ["Sum", null, null, "=SUM(D2:D4)"]
            ]},
            {"op": "set", "range": "Notes!A1", "value": "=Budget!D5"}
        ]),
    )
    .bytes
}

#[test]
fn values_and_formulas_are_stored_with_their_results() {
    let bytes = budget();
    check_package(&bytes);
    let book = read(&bytes);
    assert_eq!(shown(&book, "Budget", "D2:D5"), ["201", "200", "20", "421"]);
    assert_eq!(shown(&book, "Notes", "A1:A1"), ["421"]);

    let edited = edit(
        &bytes,
        json!([{"op": "set", "cells": {"Budget!B2": 3, "Budget!A2": "Big desk"}}]),
    );
    let changes: Vec<_> = edited
        .report
        .recalculated
        .iter()
        .map(|c| (c.cell.as_str(), c.before.as_str(), c.after.as_str()))
        .collect();
    assert_eq!(
        changes,
        [
            ("Budget!D2", "201", "301.5"),
            ("Budget!D5", "421", "521.5"),
            ("Notes!A1", "421", "521.5")
        ]
    );
    let book = read(&edited.bytes);
    assert_eq!(shown(&book, "Budget", "A2:B2"), ["Big desk", "3"]);
}

#[test]
fn typed_values_become_what_they_look_like_only_when_asked() {
    let ops = |as_typed| json!([{"op": "set", "range": "A1", "as_typed": as_typed, "values": [["1,250.50", "2024-03-01", "12%", "'007", "true"]]}]);
    let book = read(&edit(&new_book(&["S"]), ops(false)).bytes);
    assert_eq!(
        shown(&book, "S", "A1:E1"),
        ["1,250.50", "2024-03-01", "12%", "007", "true"]
    );
    let sheet = &book.sheets[0];
    assert!(matches!(sheet.cell(0, 0).unwrap().value, Value::Text(_)));
    assert_eq!(sheet.cell(0, 1).unwrap().value, Value::Number(45352.0));
    let book = read(&edit(&new_book(&["S"]), ops(true)).bytes);
    let sheet = &book.sheets[0];
    assert_eq!(sheet.cell(0, 0).unwrap().value, Value::Number(1250.5));
    assert_eq!(sheet.cell(0, 2).unwrap().value, Value::Number(0.12));
    assert_eq!(sheet.cell(0, 4).unwrap().value, Value::Bool(true));
}

#[test]
fn a_failing_operation_says_which_one_and_how_to_fix_it() {
    let bytes = budget();
    for (ops, expected) in [
        (
            json!([{"op": "set", "range": "Budget!A1", "value": 1}, {"op": "set", "range": "Bugdet!A1", "value": 1}]),
            "Operation 2 (set): There is no sheet \"Bugdet\". The sheets are \"Budget\", \"Notes\".",
        ),
        (
            json!([{"op": "set", "range": "A1", "value": 1}]),
            "Say which sheet",
        ),
        (
            json!([{"op": "set", "range": "Budget!A1", "value": "=SUM(1"}]),
            "Budget!A1:",
        ),
        (json!([{"op": "paint"}]), "There is no operation \"paint\""),
        (
            json!([{"op": "format", "range": "Budget!A1", "bald": true}]),
            "bald",
        ),
        (
            json!([{"op": "rename_sheet", "sheet": "Notes", "name": "a/b"}]),
            "character",
        ),
        (json!([{"op": "add_sheet", "name": "budget"}]), "already"),
        (json!([]), "at least one"),
    ] {
        let error = try_edit(&bytes, ops).err().unwrap();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn inserted_and_deleted_rows_take_everything_along() {
    let base = edit(
        &budget(),
        json!([
            {"op": "format", "range": "Budget!A5:D5", "bold": true},
            {"op": "merge", "range": "Budget!A7:C8"},
            {"op": "conditional_format", "range": "Budget!D2:D4", "rule": {"type": "cell", "operator": ">", "value": "=$B$4"}, "format": {"fill": "#FFC7CE"}},
            {"op": "validation", "range": "Budget!B2:B4", "type": "whole", "operator": ">=", "value": 0},
            {"op": "auto_filter", "range": "Budget!A1:D4"},
            {"op": "define_name", "name": "Total", "refers_to": "Budget!D5"},
            {"op": "add_chart", "sheet": "Budget", "type": "bar", "series": [{"name": "Budget!D1", "values": "D2:D4"}], "categories": "A2:A4", "at": "F3"},
            {"op": "link", "range": "Budget!A3", "address": "https://example.com/a?b=1&c=2"}
        ]),
    )
    .bytes;
    let edited = edit(
        &base,
        json!([{"op": "insert_rows", "sheet": "Budget", "at": 3, "count": 2}, {"op": "delete_columns", "sheet": "Budget", "at": "A"}]),
    );
    check_package(&edited.bytes);
    let book = read(&edited.bytes);
    let sheet = &book.sheets[0];
    assert_eq!(formula(sheet, "C2"), "A2*B2");
    assert_eq!(formula(sheet, "C7"), "SUM(C2:C6)");
    assert_eq!(formula(&book.sheets[1], "A1"), "Budget!C7");
    assert_eq!(shown(&book, "Budget", "C7:C7"), ["421"]);
    assert_eq!(sheet.merges[0].to_string(), "A9:B10");
    assert_eq!(sheet.auto_filter.unwrap().to_string(), "A1:C6");
    assert_eq!(sheet.conditional[0].areas[0].to_string(), "C2:C6");
    assert_eq!(
        sheet.conditional[0].kind,
        CondKind::CellIs("greaterThan".into(), vec!["$A$6".into()])
    );
    assert_eq!(sheet.validations[0].areas[0].to_string(), "A2:A6");
    assert_eq!(sheet.links, []);
    let name = book.names.iter().find(|n| n.name == "Total").unwrap();
    assert_eq!(name.formula, "Budget!$C$7");
    let DrawingKind::Chart(chart) = &sheet.drawings[0].kind else {
        panic!()
    };
    let series = &chart.plots[0].series[0];
    assert_eq!(series.values_ref.as_deref(), Some("Budget!$C$2:$C$6"));
    assert_eq!(series.categories_ref.as_deref(), Some("Budget!#REF!"));
    assert_eq!(
        (
            sheet.drawings[0].anchor.from.row,
            sheet.drawings[0].anchor.from.col
        ),
        (4, 4)
    );
    assert!(book.style(sheet.style_at(6, 0)).font.bold);
}

#[test]
fn a_reference_to_deleted_cells_is_reported_as_a_new_error() {
    let edited = edit(
        &budget(),
        json!([{"op": "delete_columns", "sheet": "Budget", "at": "C"}]),
    );
    let errors = &edited.report.new_errors;
    assert!(
        errors.contains(&("Budget!C2".into(), "#REF!".into())),
        "{errors:?}"
    );
    assert!(
        errors.contains(&("Notes!A1".into(), "#REF!".into())),
        "{errors:?}"
    );
}

#[test]
fn sheets_can_be_added_renamed_moved_and_deleted() {
    let edited = edit(
        &budget(),
        json!([
            {"op": "add_sheet", "name": "Plan", "position": 1},
            {"op": "set", "range": "Plan!A1", "value": "=Notes!A1*2"},
            {"op": "rename_sheet", "sheet": "Budget", "name": "Costs 2024"},
            {"op": "move_sheet", "sheet": "Notes", "position": 1},
            {"op": "sheet_view", "sheet": "Plan", "active": true, "gridlines": false, "tab_color": "#00B050"}
        ]),
    );
    check_package(&edited.bytes);
    let book = read(&edited.bytes);
    let names: Vec<_> = book.sheets.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Notes", "Plan", "Costs 2024"]);
    assert_eq!(formula(&book.sheets[0], "A1"), "'Costs 2024'!D5");
    assert_eq!(shown(&book, "Plan", "A1:A1"), ["842"]);
    assert_eq!(
        (
            book.active,
            book.sheets[1].hide_gridlines,
            book.sheets[1].tab_color
        ),
        (1, true, Some([0, 0xB0, 0x50]))
    );

    let edited = edit(
        &edited.bytes,
        json!([{"op": "delete_sheet", "sheet": "Costs 2024"}]),
    );
    check_package(&edited.bytes);
    let book = read(&edited.bytes);
    assert_eq!(shown(&book, "Notes", "A1:A1"), ["#REF!"]);
    let error = try_edit(
        &edited.bytes,
        json!([{"op": "delete_sheet", "sheet": "Notes"}, {"op": "delete_sheet", "sheet": "Plan"}]),
    )
    .err()
    .unwrap();
    assert!(error.contains("at least one visible sheet"), "{error}");
}

#[test]
fn copies_shift_formulas_and_fill_larger_areas() {
    let edited = edit(
        &budget(),
        json!([
            {"op": "format", "range": "Budget!D2", "number_format": "$#,##0.00", "fill": "#DDEBF7"},
            {"op": "copy", "from": "Budget!D2", "to": "Budget!D3:D4"},
            {"op": "copy", "from": "Budget!A1:D2", "to": "Notes!B3"},
            {"op": "copy", "from": "Budget!D5", "to": "Notes!A9", "what": "values"},
            {"op": "clear", "range": "Budget!A5:C5"}
        ]),
    );
    let book = read(&edited.bytes);
    assert_eq!(formula(&book.sheets[0], "D4"), "B4*C4");
    assert_eq!(shown(&book, "Budget", "D3:D4"), ["$200.00", "$20.00"]);
    assert_eq!(formula(&book.sheets[1], "E4"), "C4*D4");
    assert_eq!(
        shown(&book, "Notes", "B3:E4"),
        [
            "Item", "Qty", "Price", "Total", "Desk", "2", "100.5", "$201.00"
        ]
    );
    assert_eq!(
        (
            formula(&book.sheets[1], "A9"),
            shown(&book, "Notes", "A9:A9")
        ),
        (String::new(), vec!["421".into()])
    );
}

#[test]
fn rows_are_sorted_with_their_formulas_and_looks() {
    let edited = edit(
        &budget(),
        json!([
            {"op": "format", "range": "Budget!A4:D4", "italic": true},
            {"op": "sort", "range": "Budget!A1:D4", "by": [{"column": "D", "descending": true}], "header": true},
            {"op": "sort", "range": "Budget!A1:D4", "by": [{"column": "A"}], "header": true}
        ]),
    );
    let book = read(&edited.bytes);
    assert_eq!(
        shown(&book, "Budget", "A1:A5"),
        ["Item", "Chair", "Desk", "Lamp", "Sum"]
    );
    assert_eq!(formula(&book.sheets[0], "D2"), "B2*C2");
    assert_eq!(shown(&book, "Budget", "D2:D5"), ["200", "201", "20", "421"]);
    assert!(book.style(book.sheets[0].style_at(3, 0)).font.italic);
}

#[test]
fn looks_and_sizes_are_applied() {
    let edited = edit(
        &budget(),
        json!([
            {"op": "format", "range": "Budget!A1:D1", "bold": true, "font": "Arial", "size": 12, "color": "#FFFFFF", "fill": "#1F4E78", "align": "center", "wrap": true,
             "borders": {"all": "thin #BFBFBF", "bottom": "medium #000000"}},
            {"op": "format", "range": "Budget!C:C", "number_format": "0.0"},
            {"op": "columns", "columns": "Budget!A:B", "width": 22},
            {"op": "columns", "columns": "D", "sheet": "Budget", "hidden": true},
            {"op": "columns", "columns": "Budget!C", "width": "auto"},
            {"op": "rows", "rows": "Budget!1", "height": 30},
            {"op": "freeze", "sheet": "Budget", "rows": 1, "columns": 1}
        ]),
    );
    check_package(&edited.bytes);
    let book = read(&edited.bytes);
    let sheet = &book.sheets[0];
    let style = book.style(sheet.style_at(0, 1));
    assert_eq!(
        (&*style.font.name, style.font.size, style.font.color),
        ("Arial", 12.0, Some([255; 3]))
    );
    assert_eq!(
        (style.align.horizontal, style.align.wrap),
        (HAlign::Center, true)
    );
    assert_eq!(style.borders.bottom.unwrap().style, LineStyle::Medium);
    assert_eq!(style.borders.left.unwrap().color, [0xBF; 3]);
    assert_eq!(shown(&book, "Budget", "C2:C3"), ["100.5", "50.0"]);
    assert_eq!(&*book.style(sheet.style_at(500, 2)).number_format, "0.0");
    assert_eq!(
        (
            sheet.column(0).unwrap().width,
            sheet.column(1).unwrap().width
        ),
        (Some(22.0), Some(22.0))
    );
    assert!(sheet.column(3).unwrap().hidden);
    let fitted = sheet.column(2).unwrap().width.unwrap();
    assert!((5.0..12.0).contains(&fitted), "{fitted}");
    assert_eq!(
        (sheet.rows.get(0).unwrap().height, sheet.freeze),
        (Some(30.0), (1, 1))
    );
}

#[test]
fn tables_follow_their_headers_and_columns() {
    let bytes = edit(
        &budget(),
        json!([
            {"op": "add_table", "range": "Budget!A1:D4", "name": "Costs"},
            {"op": "set", "range": "Budget!F1", "value": "=SUM(Costs[Total])"},
            {"op": "set", "range": "Budget!F2", "value": "=Costs[@Price]*2"}
        ]),
    )
    .bytes;
    check_package(&bytes);
    assert_eq!(shown(&read(&bytes), "Budget", "F1:F2"), ["421", "201"]);
    let edited = edit(
        &bytes,
        json!([
            {"op": "set", "range": "Budget!D1", "value": "Cost [EUR]"},
            {"op": "insert_columns", "sheet": "Budget", "at": "B"},
            {"op": "insert_rows", "sheet": "Budget", "at": 4},
            {"op": "set", "range": "Budget!A4", "values": [["Rug", "red", 1, 9, "=C4*D4"]]}
        ]),
    );
    check_package(&edited.bytes);
    let book = read(&edited.bytes);
    let table = &book.sheets[0].tables[0];
    assert_eq!(table.area.to_string(), "A1:E5");
    assert_eq!(
        table.columns,
        ["Item", "Column1", "Qty", "Price", "Cost [EUR]"]
    );
    assert_eq!(shown(&book, "Budget", "B1:B1"), ["Column1"]);
    assert_eq!(formula(&book.sheets[0], "G1"), "SUM(Costs[Cost '[EUR']])");
    assert_eq!(shown(&book, "Budget", "G1:G1"), ["430"]);

    let resized = edit(
        &edited.bytes,
        json!([{"op": "resize_table", "name": "Costs", "range": "A1:E4"}]),
    );
    assert_eq!(shown(&read(&resized.bytes), "Budget", "G1:G1"), ["410"]);
    for (ops, expected) in [
        (
            json!([{"op": "set", "range": "Budget!A1", "value": "Qty"}]),
            "repeats the header",
        ),
        (
            json!([{"op": "delete_rows", "sheet": "Budget", "at": 1}]),
            "header of table",
        ),
        (json!([{"op": "merge", "range": "Budget!A2:B2"}]), "table"),
        (
            json!([{"op": "add_table", "range": "Budget!A3:B9"}]),
            "overlaps",
        ),
    ] {
        let error = try_edit(&edited.bytes, ops).err().unwrap();
        assert!(error.contains(expected), "{error}");
    }
    let gone = edit(
        &edited.bytes,
        json!([{"op": "delete_rows", "sheet": "Budget", "at": 1, "count": 5}]),
    );
    check_package(&gone.bytes);
    assert!(read(&gone.bytes).sheets[0].tables.is_empty());
}

#[test]
fn formulas_that_fill_several_cells_are_marked_for_excel() {
    let edited = edit(
        &budget(),
        json!([
            {"op": "set", "range": "Notes!C1", "value": "=SORT(Budget!A2:A4)"},
            {"op": "set", "range": "Notes!E1", "value": "=SUM(Budget!B2:B4*Budget!C2:C4)"},
            {"op": "set", "range": "Notes!F1", "value": "=XLOOKUP(\"Lamp\",Budget!A:A,Budget!C:C)"}
        ]),
    );
    check_package(&edited.bytes);
    let book = read(&edited.bytes);
    assert_eq!(shown(&book, "Notes", "C1:C3"), ["Chair", "Desk", "Lamp"]);
    assert_eq!(shown(&book, "Notes", "E1:F1"), ["421", "20"]);
    let xml = text(&edited.bytes, "xl/worksheets/sheet2.xml");
    assert!(
        xml.contains(r#"<f t="array" ref="C1:C3">_xlfn._xlws.SORT(Budget!A2:A4)</f>"#),
        "{xml}"
    );
    assert!(!xml.contains(r#"<f t="array" ref="F1"#), "{xml}");
    assert!(xml.contains("_xlfn.XLOOKUP("), "{xml}");
    assert!(text(&edited.bytes, "xl/metadata1.xml").contains("XLDAPR"));

    let error = try_edit(
        &edited.bytes,
        json!([{"op": "set", "range": "Notes!C2", "value": 1}]),
    )
    .err()
    .unwrap();
    assert!(error.contains("filled by the formula in C1"), "{error}");
    let cleared = edit(
        &edited.bytes,
        json!([{"op": "set", "range": "Notes!C1", "value": null}]),
    );
    assert_eq!(shown(&read(&cleared.bytes), "Notes", "C1:C3"), ["", "", ""]);
    // A shorter result gives its cells back.
    let shorter = edit(
        &edited.bytes,
        json!([{"op": "delete_rows", "sheet": "Budget", "at": 2}]),
    );
    assert_eq!(
        shown(&read(&shorter.bytes), "Notes", "C1:C3"),
        ["Chair", "Lamp", ""]
    );
}

#[test]
fn unknown_functions_keep_their_value_and_are_reported() {
    let bytes = with_part(&budget(), "xl/worksheets/sheet2.xml", |xml| {
        xml.replace(
            "</row>",
            r#"<c r="B1"><f>CUBEVALUE("x",A1)</f><v>77</v></c></row>"#,
        )
    });
    let edited = edit(
        &bytes,
        json!([{"op": "set", "range": "Budget!B2", "value": 9}]),
    );
    assert_eq!(shown(&read(&edited.bytes), "Notes", "B1:B1"), ["77"]);
    assert_eq!(edited.report.kept[0].0, "Notes!B1");
    assert!(text(&edited.bytes, "xl/workbook.xml").contains("fullCalcOnLoad=\"1\""));
}

fn with_part(bytes: &[u8], part: &str, change: impl FnOnce(String) -> String) -> Vec<u8> {
    let mut package = Package::open(bytes).unwrap();
    let old = package.text(part).unwrap().unwrap_or_default();
    package.set(part, change(old));
    package.save().unwrap()
}

#[test]
fn everything_the_editor_does_not_know_stays() {
    let odd = r#"<extLst><ext uri="{odd}" xmlns:o="urn:odd"><o:thing a="1"/></ext></extLst>"#;
    let mut bytes = with_part(&budget(), "xl/worksheets/sheet1.xml", |xml| {
        xml.replace("</worksheet>", &format!("{odd}</worksheet>"))
            .replace(
                r#"<row r="4">"#,
                r#"<row r="4" xmlns:q="urn:q" q:note="keep">"#,
            )
    });
    bytes = with_part(&bytes, "customXml/item1.xml", |_| "<mine/>".into());
    bytes = with_part(&bytes, "xl/vbaProject.bin", |_| "binary".into());
    let edited = edit(
        &bytes,
        json!([{"op": "set", "range": "Budget!A2", "value": "x"}, {"op": "format", "range": "Budget!A4", "bold": true}, {"op": "insert_rows", "sheet": "Budget", "at": 1}]),
    );
    let xml = text(&edited.bytes, "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains(odd) && xml.contains(r#"q:note="keep""#),
        "{xml}"
    );
    assert_eq!(text(&edited.bytes, "customXml/item1.xml"), "<mine/>");
    assert_eq!(text(&edited.bytes, "xl/vbaProject.bin"), "binary");
}

#[test]
fn shared_formulas_survive_changes_to_their_first_cell() {
    let shared = |bytes: &[u8]| {
        with_part(bytes, "xl/worksheets/sheet1.xml", |xml| {
            xml.replace(
                "<f>B2*C2</f>",
                r#"<f t="shared" ref="D2:D4" si="0">B2*C2</f>"#,
            )
            .replace("<f>B3*C3</f>", r#"<f t="shared" si="0"/>"#)
            .replace("<f>B4*C4</f>", r#"<f t="shared" si="0"/>"#)
        })
    };
    let bytes = shared(&budget());
    let edited = edit(
        &bytes,
        json!([{"op": "set", "range": "Budget!D2", "value": 5}, {"op": "set", "range": "Budget!B4", "value": 2}]),
    );
    let book = read(&edited.bytes);
    assert_eq!(formula(&book.sheets[0], "D4"), "B4*C4");
    assert_eq!(shown(&book, "Budget", "D2:D5"), ["5", "200", "40", "245"]);
    let edited = edit(
        &bytes,
        json!([{"op": "insert_rows", "sheet": "Budget", "at": 3}, {"op": "copy", "from": "Budget!D4", "to": "Budget!D3"}]),
    );
    let book = read(&edited.bytes);
    assert_eq!(
        (
            formula(&book.sheets[0], "D3"),
            formula(&book.sheets[0], "D5")
        ),
        ("B3*C3".into(), "B5*C5".into())
    );
}

#[test]
fn rules_charts_and_page_settings_can_be_read_back() {
    let edited = edit(
        &budget(),
        json!([
            {"op": "conditional_format", "range": "Budget!D2:D4", "rule": {"type": "color_scale", "colors": ["#F8696B", "#FFEB84", "#63BE7B"]}},
            {"op": "conditional_format", "range": "Budget!B2:B4", "rule": {"type": "data_bar"}},
            {"op": "conditional_format", "range": "Budget!C2:C4", "rule": {"type": "icons", "set": "3Arrows"}},
            {"op": "conditional_format", "range": "Budget!A2:A4", "rule": {"type": "text", "text": "a\"b"}, "format": {"bold": true}},
            {"op": "validation", "range": "Budget!A2:A4", "type": "list", "list": ["Desk", "Chair"]},
            {"op": "validation", "range": "Budget!A3", "type": "list", "list": "Notes!A1:A9"},
            {"op": "add_chart", "sheet": "Budget", "type": "pie", "title": "Share", "series": [{"values": "D2:D4"}], "categories": "A2:A4"},
            {"op": "add_chart", "sheet": "Budget", "type": "line", "series": [{"name": "Price", "values": "C2:C4", "color": "#C00000"}, {"values": "D2:D4"}], "y_title": "EUR", "at": "F20"},
            {"op": "page_setup", "sheet": "Budget", "orientation": "landscape", "paper": "a4", "fit_width": 1, "repeat_rows": "1", "print_area": "A1:D5", "footer": "Page &P"}
        ]),
    );
    check_package(&edited.bytes);
    let book = read(&edited.bytes);
    let sheet = &book.sheets[0];
    assert_eq!(sheet.conditional.len(), 4);
    assert!(
        matches!(&sheet.conditional.iter().find(|c| matches!(c.kind, CondKind::Text(..))).unwrap().kind, CondKind::Text(op, t) if op == "contains" && t == "a\"b")
    );
    let lists: Vec<_> = sheet
        .validations
        .iter()
        .map(|v| (v.areas.len(), v.formula1.clone().unwrap()))
        .collect();
    assert_eq!(
        lists,
        [(2, "\"Desk,Chair\"".into()), (1, "Notes!$A$1:$A$9".into())]
    );
    let charts: Vec<_> = sheet
        .drawings
        .iter()
        .filter_map(|d| match &d.kind {
            DrawingKind::Chart(c) => Some(c),
            _ => None,
        })
        .collect();
    assert_eq!(charts[0].title, "Share");
    assert_eq!(
        charts[0].plots[0].series[0].values,
        [Some(201.0), Some(200.0), Some(20.0)]
    );
    assert_eq!(
        charts[0].plots[0].series[0].categories,
        ["Desk", "Chair", "Lamp"]
    );
    assert_eq!(
        (
            charts[1].plots[0].series[0].name.as_str(),
            charts[1].plots[0].series[0].color
        ),
        ("Price", Some([0xC0, 0, 0]))
    );
    assert_eq!(
        (sheet.page.landscape, sheet.page.paper, sheet.page.fit),
        (true, 9, Some((1, 0)))
    );

    let name = sheet.drawings[0].name.clone();
    let less = edit(
        &edited.bytes,
        json!([{"op": "delete_drawing", "sheet": "Budget", "name": name}, {"op": "clear_conditional_formats", "range": "Budget!A1:D3"}]),
    );
    check_package(&less.bytes);
    let sheet = &read(&less.bytes).sheets[0];
    assert_eq!(sheet.drawings.len(), 1);
    assert_eq!(sheet.conditional[0].areas[0].top, 3);
}

#[test]
fn replaced_text_reaches_values_and_formulas() {
    let edited = edit(
        &budget(),
        json!([{"op": "replace", "find": "desk", "replace": "Table $1"}, {"op": "replace", "find": "D2", "replace": "D3", "sheet": "Budget"}]),
    );
    let book = read(&edited.bytes);
    assert_eq!(shown(&book, "Budget", "A2:A2"), ["Table $1"]);
    assert_eq!(
        (
            formula(&book.sheets[0], "D5"),
            shown(&book, "Budget", "D5:D5")
        ),
        ("SUM(D3:D4)".into(), vec!["220".into()])
    );
}

#[test]
fn the_example_of_every_operation_works() {
    let blank = new_book(&["Budget", "Notes"]);
    let examples: Vec<Json> = USAGE
        .iter()
        .map(|u| serde_json::from_str(u.1).unwrap())
        .collect();
    for (usage, example) in USAGE.iter().zip(&examples) {
        assert_eq!(example["op"], usage.0);
    }
    // They build on each other: the table that is resized is added first, and so on.
    let first = json!([
        {"op": "set", "range": "Budget!A1", "values": [["Item", "Cost", "Note", "Left", "State", "Month"]]},
        {"op": "set", "range": "Budget!A2:F41", "value": 2025},
        {"op": "add_sheet", "name": "Data"},
        {"op": "set", "range": "Data!A1", "values": [
            ["Region", "Product", "Quarter", "Sales", "Costs", "Units"],
            ["North", "Desk", "Q1", 10, 5, 1],
            ["South", "Lamp", "Q2", 20, 5, 2]
        ]},
    ]);
    let mut ops = parse_ops(&first).unwrap();
    // Tools read the picture that the example names.
    let mut examples = examples;
    for example in examples.iter_mut().filter(|e| e["path"].is_string()) {
        example["data"] = json!(data_encoding::BASE64.encode(&clips::picture(1)));
    }
    ops.extend(parse_ops(&json!(examples)).unwrap());
    edit_xlsx(&blank, &ops).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn text_typed_into_a_cell_for_text_stays_as_it_is() {
    let bytes = edit(
        &new_book(&["Main"]),
        json!([
            {"op": "format", "range": "Main!A:A", "number_format": "@"},
            {"op": "format", "range": "Main!B1:B9", "number_format": "@"}
        ]),
    )
    .bytes;
    let typed = ["00099", "1234567890123456789", "=1+1", "2026-01-31", "5%"];
    let rows: Vec<Json> = typed.iter().map(|t| json!([t, t])).collect();
    let edited = edit(
        &bytes,
        json!([{"op": "set", "range": "Main!A1", "values": rows, "as_typed": true}]),
    );
    let book = read(&edited.bytes);
    for col in ["A1:A5", "B1:B5"] {
        assert_eq!(shown(&book, "Main", col), typed);
    }
    let sheet = &book.sheets[0];
    assert_eq!(formula(sheet, "A3"), "");
    // What the cell holds can be typed again.
    assert_eq!(book.input(sheet.cell(2, 0).unwrap()), "=1+1");

    // Without as_typed a formula is still a formula, as the format says how text is read.
    let edited = edit(
        &bytes,
        json!([{"op": "set", "range": "Main!A1", "values": [["2026-01-31", "=1+1"]]}]),
    );
    let book = read(&edited.bytes);
    assert_eq!(shown(&book, "Main", "A1:A1"), ["2026-01-31"]);
    assert_eq!(formula(&book.sheets[0], "B1"), "1+1");
}

#[test]
fn numbers_typed_into_a_percent_cell_are_percentages() {
    let edited = edit(
        &new_book(&["Main"]),
        json!([
            {"op": "format", "range": "A1:A5", "number_format": "0.0%"},
            {"op": "set", "range": "A1", "as_typed": true, "values": [["7"], ["0.07"], ["12%"], ["-150"], ["=1+1"]]},
            {"op": "set", "range": "A6", "value": "7", "as_typed": true}
        ]),
    );
    assert_eq!(
        shown(&read(&edited.bytes), "Main", "A1:A6"),
        ["7.0%", "7.0%", "12.0%", "-150.0%", "200.0%", "7"]
    );
}

#[test]
fn dates_follow_the_date_system_of_the_workbook() {
    let bytes = with_part(&new_book(&["Main"]), "xl/workbook.xml", |xml| {
        xml.replace("<workbookPr/>", r#"<workbookPr date1904="1"/>"#)
    });
    let edited = edit(
        &bytes,
        json!([
            {"op": "set", "range": "A1", "values": [["2026-01-31", "=DATE(2026,1,31)", "=DATEVALUE(\"2026-01-31\")", "2026-01-31 12:00"]]},
            {"op": "set", "range": "A2", "value": "1/31/2026", "as_typed": true},
            {"op": "validation", "range": "A3", "type": "date", "operator": ">", "value": "2026-01-31"}
        ]),
    );
    let book = read(&edited.bytes);
    assert!(book.date1904);
    let sheet = &book.sheets[0];
    let value = |row, col| sheet.cell(row, col).unwrap().value.clone();
    for (row, col, serial) in [
        (0, 0, 44591.0),
        (0, 1, 44591.0),
        (0, 2, 44591.0),
        (0, 3, 44591.5),
        (1, 0, 44591.0),
    ] {
        assert_eq!(value(row, col), Value::Number(serial), "{row} {col}");
    }
    assert_eq!(shown(&book, "Main", "A1:A2"), ["2026-01-31", "1/31/2026"]);
    assert_eq!(sheet.validations[0].formula1.as_deref(), Some("44591"));
}

#[test]
fn replace_matches_dates_and_percentages_as_they_are_typed() {
    let bytes = edit(
        &new_book(&["Main"]),
        json!([
            {"op": "set", "range": "A1", "values": [["2025-01-20", 0.25, 45678, "in 2025"]]},
            {"op": "format", "range": "B1", "number_format": "0%"}
        ]),
    )
    .bytes;
    let edited = edit(
        &bytes,
        json!([
            {"op": "replace", "find": "45", "replace": "46"},
            {"op": "replace", "find": "0.2", "replace": "0.3"}
        ]),
    );
    let row = |bytes: &[u8]| shown(&read(bytes), "Main", "A1:D1");
    assert_eq!(
        row(&edited.bytes),
        ["2025-01-20", "25%", "46678", "in 2025"]
    );
    let steps = &edited.report.steps;
    assert!(
        steps[0].starts_with("Replaced \"45\" in 1 cells. Skipped 1 with a date, time, or percentage, such as Main!A1:"),
        "{steps:?}"
    );
    assert!(steps[1].contains("such as Main!B1:"), "{steps:?}");

    let edited = edit(
        &bytes,
        json!([
            {"op": "replace", "find": "2025", "replace": "2026"},
            {"op": "replace", "find": "5%", "replace": "6%"},
            {"op": "replace", "find": "2026-01", "replace": "2026-13"}
        ]),
    );
    assert_eq!(
        row(&edited.bytes),
        ["2026-01-20", "26%", "45678", "in 2026"]
    );
    let last = &edited.report.steps[2];
    assert!(last.contains("would not be a date"), "{last}");
}

/// The budget with a partly bold A2 that has a link, a note, and a comment.
fn annotated() -> Vec<u8> {
    let bytes = with_part(&budget(), "xl/worksheets/sheet1.xml", |xml| {
        let start = xml.find(r#"<c t="s" r="A2""#).unwrap();
        let end = start + xml[start..].find("</c>").unwrap() + 4;
        let rich = r#"<c r="A2" t="inlineStr"><is><r><rPr><b/></rPr><t>De</t></r><r><t>sk</t></r></is></c>"#;
        format!("{}{rich}{}", &xml[..start], &xml[end..])
    });
    let bytes = edit(
        &bytes,
        json!([{"op": "link", "range": "Budget!A2", "address": "https://example.com/desk"}]),
    )
    .bytes;
    let mut package = Package::open(&bytes).unwrap();
    let sheet = "xl/worksheets/sheet1.xml";
    for (kind, part, xml) in [
        (
            "comments",
            "xl/comments1.xml",
            r#"<comments xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><authors><author>A</author></authors><commentList><comment ref="A2" authorId="0"><text><t>About the desk</t></text></comment></commentList></comments>"#,
        ),
        (
            "threadedComment",
            "xl/threadedComments/threadedComment1.xml",
            r#"<ThreadedComments xmlns="http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments"><threadedComment ref="A2" id="{1}"><text>Hi</text></threadedComment></ThreadedComments>"#,
        ),
        (
            "vmlDrawing",
            "xl/drawings/vmlDrawing1.vml",
            r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel"><v:shape id="s1"><x:ClientData ObjectType="Note"><x:Anchor>1, 15, 1, 2, 3, 31, 5, 1</x:Anchor><x:Row>1</x:Row><x:Column>0</x:Column></x:ClientData></v:shape></xml>"#,
        ),
    ] {
        package.add_part(part, "application/xml", xml).unwrap();
        package.add_relationship(sheet, kind, part).unwrap();
    }
    package.save().unwrap()
}

#[test]
fn sorting_moves_rich_text_links_and_notes_with_their_row() {
    let sort =
        json!([{"op": "sort", "range": "Budget!A1:D4", "by": [{"column": "B"}], "header": true}]);
    let edited = edit(&annotated(), sort.clone());
    check_package(&edited.bytes);
    let book = read(&edited.bytes);
    assert_eq!(shown(&book, "Budget", "A2:A4"), ["Lamp", "Desk", "Chair"]);
    assert_eq!(shown(&book, "Budget", "D2:D5"), ["20", "201", "200", "421"]);
    let sheet = &book.sheets[0];
    assert_eq!(formula(sheet, "D3"), "B3*C3");
    assert_eq!(sheet.cell(2, 0).unwrap().rich().len(), 2);
    let xml = text(&edited.bytes, "xl/worksheets/sheet1.xml");
    assert!(xml.contains(r#"<hyperlink ref="A3""#), "{xml}");
    for part in [
        "xl/comments1.xml",
        "xl/threadedComments/threadedComment1.xml",
    ] {
        assert!(text(&edited.bytes, part).contains(r#"ref="A3""#), "{part}");
    }
    let note = text(&edited.bytes, "xl/drawings/vmlDrawing1.vml");
    assert!(
        note.contains("<x:Row>2</x:Row>") && note.contains("1, 15, 2, 2, 3, 31, 6, 1"),
        "{note}"
    );

    let wide = edit(
        &budget(),
        json!([{"op": "link", "range": "Budget!A2:A3", "address": "https://example.com"}]),
    );
    let error = try_edit(&wide.bytes, sort).err().unwrap();
    assert!(
        error.contains("The link on A2:A3") && error.contains("link each cell on its own"),
        "{error}"
    );
}

#[test]
fn removing_a_filter_shows_only_the_rows_it_covered() {
    let edited = edit(
        &budget(),
        json!([
            {"op": "auto_filter", "range": "Budget!A1:D3"},
            {"op": "rows", "rows": "Budget!3", "hidden": true},
            {"op": "rows", "rows": "Budget!20", "hidden": true},
            {"op": "auto_filter", "sheet": "Budget", "remove": true}
        ]),
    );
    let sheet = &read(&edited.bytes).sheets[0];
    let hidden: Vec<u32> = sheet
        .rows
        .iter()
        .filter(|r| r.1.hidden)
        .map(|r| r.0)
        .collect();
    assert_eq!(hidden, [19]);
}

#[test]
fn many_array_formulas_can_be_overwritten_at_once() {
    const COUNT: u32 = 5_000;
    let bytes = with_part(&new_book(&["Main"]), "xl/worksheets/sheet1.xml", |xml| {
        let rows: String = (1..=COUNT)
            .map(|r| format!(r#"<row r="{r}"><c r="A{r}"><f t="array" ref="A{r}">1+1</f><v>2</v></c><c r="B{r}"><f t="shared" si="{r}" ref="B{r}">A{r}</f><v>2</v></c></row>"#))
            .collect();
        xml.replace("<sheetData/>", &format!("<sheetData>{rows}</sheetData>"))
            .replace(
                "<sheetData></sheetData>",
                &format!("<sheetData>{rows}</sheetData>"),
            )
    });
    let start = std::time::Instant::now();
    let edited = edit(
        &bytes,
        json!([{"op": "set", "range": format!("A1:B{COUNT}"), "value": 7}]),
    );
    // Looking at every formula again for each cell took half a minute.
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    assert_eq!(
        shown(&read(&edited.bytes), "Main", "A5000:B5000"),
        ["7", "7"]
    );
}

/// The first sheet's formulas of one element, in the order of the file.
fn rule_texts(bytes: &[u8], part: &str, name: &str) -> Vec<String> {
    let mut package = Package::open(bytes).unwrap();
    let mut found = Vec::new();
    let root = package.document(part).unwrap().unwrap().root;
    root.walk(&mut |e| {
        if e.local() == name {
            found.push(e.text());
        }
    });
    found
}

#[test]
fn rules_count_from_the_next_cell_when_their_first_one_goes() {
    const SHEET: &str = "xl/worksheets/sheet1.xml";
    let newer = r#"<extLst><ext uri="{78C0D931-6437-407d-A8EE-F0AAD7539E65}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main" xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main"><x14:conditionalFormattings><x14:conditionalFormatting><x14:cfRule type="expression" id="{1}"><xm:f>$B2&gt;1</xm:f></x14:cfRule><xm:sqref>A2:A9</xm:sqref></x14:conditionalFormatting></x14:conditionalFormattings></ext></extLst>"#;
    let bytes = edit(
        &new_book(&["Main"]),
        json!([
            {"op": "conditional_format", "range": "A2:C10", "rule": {"type": "formula", "formula": "=$C2=\"Late\""}, "format": {"bold": true}},
            {"op": "conditional_format", "range": "A2:A10", "rule": {"type": "formula", "formula": "=$A2<>$A1"}, "format": {"bold": true}},
            {"op": "validation", "range": "E2:E10", "type": "custom", "value": "=AND(E2>0,$A2<>\"\",E2<$H$1)"}
        ]),
    )
    .bytes;
    let bytes = with_part(&bytes, SHEET, |xml| {
        xml.replace("</worksheet>", &format!("{newer}</worksheet>"))
    });
    let after = |ops: Json| {
        let edited = edit(&bytes, ops).bytes;
        let mut texts = rule_texts(&edited, SHEET, "formula");
        texts.extend(rule_texts(&edited, SHEET, "formula1"));
        texts.extend(rule_texts(&edited, SHEET, "f"));
        texts
    };
    assert_eq!(
        after(json!([{"op": "delete_rows", "sheet": "Main", "at": 2, "count": 2}])),
        [
            "$C2=\"Late\"",
            "$A2<>$A1",
            "AND(E2>0,$A2<>\"\",E2<$H$1)",
            "$B2>1"
        ]
    );
    let columns = edit(
        &edit(
            &new_book(&["Main"]),
            json!([{"op": "conditional_format", "range": "B2:D9", "rule": {"type": "formula", "formula": "=B2>B$1"}, "format": {"bold": true}}]),
        )
        .bytes,
        json!([{"op": "delete_columns", "sheet": "Main", "at": "B"}]),
    );
    assert_eq!(rule_texts(&columns.bytes, SHEET, "formula"), ["B2>B$1"]);
    // Rows cut out of a rule are gone from it in the same way.
    assert_eq!(
        after(json!([{"op": "clear_validation", "range": "E2:E4"}]))[2],
        "AND(E5>0,$A5<>\"\",E5<$H$1)"
    );
}

#[test]
fn the_formula_of_a_table_column_survives_its_first_row() {
    const TABLE: &str = "xl/tables/table1.xml";
    let bytes = edit(
        &budget(),
        json!([{"op": "add_table", "range": "Budget!A1:D4", "name": "Costs"}]),
    )
    .bytes;
    let bytes = with_part(&bytes, TABLE, |xml| {
        let at = xml.find(r#"name="Total""#).unwrap();
        let end = at + xml[at..].find("/>").unwrap();
        format!(
            "{}><calculatedColumnFormula>B2*C2</calculatedColumnFormula></tableColumn>{}",
            &xml[..end],
            &xml[end + 2..]
        )
    });
    let edited = edit(
        &bytes,
        json!([{"op": "delete_rows", "sheet": "Budget", "at": 2}]),
    );
    assert_eq!(
        rule_texts(&edited.bytes, TABLE, "calculatedColumnFormula"),
        ["B2*C2"]
    );
}

#[test]
fn references_across_sheets_follow_a_deleted_sheet() {
    let bytes = edit(
        &new_book(&["Sum", "Jan", "Feb", "Mar"]),
        json!([
            {"op": "set", "cells": {"Jan!A1": 1, "Feb!A1": 2, "Mar!A1": 4}},
            {"op": "define_name", "name": "Year", "refers_to": "=SUM(Jan:Mar!$A$1)"},
            {"op": "set", "range": "Sum!A1", "values": [["=SUM(Jan:Mar!A1)", "=Year"]]}
        ]),
    )
    .bytes;
    for (sheet, value, expected) in [
        ("Jan", "6", "SUM('Feb:Mar'!A1)"),
        ("Mar", "3", "SUM('Jan:Feb'!A1)"),
        ("Feb", "5", "SUM(Jan:Mar!A1)"),
    ] {
        let edited = edit(&bytes, json!([{"op": "delete_sheet", "sheet": sheet}]));
        let book = read(&edited.bytes);
        assert_eq!(formula(&book.sheets[0], "A1"), expected);
        assert_eq!(shown(&book, "Sum", "A1:B1"), [value, value], "{sheet}");
        assert_eq!(edited.report.recalculated_total, 2);
        let name = expected.replace("A1", "$A$1");
        assert_eq!(book.names[0].formula, name);
    }
    let moved = edit(
        &bytes,
        json!([{"op": "move_sheet", "sheet": "Feb", "position": 4}]),
    );
    assert_eq!(shown(&read(&moved.bytes), "Sum", "A1:B1"), ["5", "5"]);
}

#[test]
fn text_boxes_follow_the_cell_they_show() {
    let bytes = edit(
        &budget(),
        json!([{"op": "add_chart", "sheet": "Budget", "type": "pie", "series": [{"values": "D2:D4"}], "at": "F2"}]),
    )
    .bytes;
    let part = "xl/drawings/drawing1.xml";
    let bytes = with_part(&bytes, part, |xml| {
        let shape = r#"<xdr:twoCellAnchor><xdr:from><xdr:col>1</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>9</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:to><xdr:col>2</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>11</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to><xdr:sp macro="" textlink="Budget!$D$5"/><xdr:clientData/></xdr:twoCellAnchor>"#;
        let own = shape.replace("Budget!$D$5", "$D$5");
        xml.replace("</xdr:wsDr>", &format!("{shape}{own}</xdr:wsDr>"))
    });
    let edited = edit(
        &bytes,
        json!([
            {"op": "insert_rows", "sheet": "Budget", "at": 2},
            {"op": "rename_sheet", "sheet": "Budget", "name": "Plan 2"}
        ]),
    );
    let xml = text(&edited.bytes, part);
    for link in [r#"textlink="'Plan 2'!$D$6""#, r#"textlink="$D$6""#] {
        assert!(xml.contains(link), "{xml}");
    }
}

#[test]
fn new_style_formulas_are_stored_as_excel_does_and_shown_as_typed() {
    const SHEET: &str = "xl/worksheets/sheet1.xml";
    let bytes = edit(
        &budget(),
        json!([
            {"op": "add_table", "range": "Budget!A1:D4", "name": "Costs"},
            {"op": "set", "range": "Budget!D2:D4", "value": "=[@Qty]*[@Price]"},
            {"op": "set", "range": "Budget!G1", "value": "=SEQUENCE(3)"},
            {"op": "set", "range": "Budget!H1", "values": [["=SUM(G1#)"], ["=@G1:G3"], ["=Costs[@Qty]"]]},
        ]),
    )
    .bytes;
    let xml = text(&bytes, SHEET);
    for stored in [
        "Costs[[#This Row],[Qty]]*Costs[[#This Row],[Price]]",
        "SUM(_xlfn.ANCHORARRAY(G1))",
        "_xlfn.SINGLE(G1:G3)",
    ] {
        assert!(xml.contains(stored), "{xml}");
    }
    let book = read(&bytes);
    let sheet = &book.sheets[0];
    let cells = ["D3", "H1", "H2", "H3"];
    assert_eq!(
        cells.map(|cell| formula(sheet, cell)),
        ["[@Qty]*[@Price]", "SUM(G1#)", "@G1:G3", "Costs[@Qty]"]
    );
    assert_eq!(shown(&book, "Budget", "D2:D4"), ["201", "200", "20"]);
    assert_eq!(shown(&book, "Budget", "H1:H3"), ["6", "2", "4"]);

    // Copies keep the stored form, and cells nobody touched stay as they were.
    let edited = edit(
        &bytes,
        json!([
            {"op": "copy", "from": "Budget!H1:H2", "to": "Budget!I1"},
            {"op": "copy", "from": "Budget!D3", "to": "Budget!J3"}
        ]),
    );
    let after = text(&edited.bytes, SHEET);
    for stored in [
        "SUM(_xlfn.ANCHORARRAY(H1))",
        "_xlfn.SINGLE(H1:H3)",
        "SUM(_xlfn.ANCHORARRAY(G1))",
        "_xlfn.SINGLE(G1:G3)",
    ] {
        assert!(after.contains(stored), "{after}");
    }
    assert_eq!(
        formula(&read(&edited.bytes).sheets[0], "J3"),
        "Costs[@Qty]*Costs[@Price]"
    );
    let error = try_edit(
        &bytes,
        json!([{"op": "set", "range": "Budget!K9", "value": "=[@Qty]"}]),
    )
    .err()
    .unwrap();
    assert!(error.contains("Budget!K9 is not in a table"), "{error}");
}

#[test]
fn cells_that_an_array_newly_fills_reach_what_uses_them() {
    let edited = edit(
        &new_book(&["S"]),
        json!([{"op": "set", "cells": {
            "A1": "=B2", "A2": "=SUM(B:B)", "A3": "=VLOOKUP(3,B:B,1,FALSE)", "B1": "=SEQUENCE(3)"
        }}]),
    );
    assert_eq!(shown(&read(&edited.bytes), "S", "A1:A3"), ["2", "6", "3"]);

    // The array grows later, over cells that a formula already uses.
    let ops = json!([{"op": "set", "cells": {"D1": 1, "B1": "=SEQUENCE(D1)", "A1": "=B3+10"}}]);
    let small = edit(&new_book(&["S"]), ops);
    assert_eq!(shown(&read(&small.bytes), "S", "A1:A1"), ["10"]);
    let ops = json!([{"op": "set", "cells": {"D1": 4}}]);
    let grown = edit(&small.bytes, ops);
    assert_eq!(shown(&read(&grown.bytes), "S", "A1:A1"), ["13"]);
}

#[test]
fn an_array_that_changes_its_own_size_is_reported() {
    let ops = json!([{"op": "set", "cells": {"A1": "=COUNT(B:B)+1", "B1": "=SEQUENCE(A1)"}}]);
    let edited = edit(&new_book(&["S"]), ops);
    assert!(edited.report.kept_total > 0);
}

#[test]
fn names_with_changing_results_are_calculated_again() {
    let bytes = edit(
        &new_book(&["S"]),
        json!([
            {"op": "set", "cells": {"A1": 5}},
            {"op": "define_name", "name": "Inner", "refers_to": "=INDIRECT(\"S!$A$1\")"},
            {"op": "define_name", "name": "Outer", "refers_to": "=Inner*2"},
            {"op": "set", "cells": {"B1": "=Outer"}},
        ]),
    )
    .bytes;
    assert_eq!(shown(&read(&bytes), "S", "B1:B1"), ["10"]);
    let edited = edit(&bytes, json!([{"op": "set", "cells": {"A1": 7}}]));
    assert_eq!(shown(&read(&edited.bytes), "S", "B1:B1"), ["14"]);
}

#[test]
fn formulas_of_the_same_call_are_sorted_and_copied_by_their_values() {
    let set = json!({"op": "set", "range": "A1", "values": [[2, "=A1"], [1, "=A2"]]});
    let sort = json!({"op": "sort", "range": "A1:B2", "by": [{"column": "B"}]});
    let copy = json!({"op": "copy", "from": "B1:B2", "to": "D1", "what": "values"});
    let edited = edit(&new_book(&["S"]), json!([set, sort, copy]));
    let book = read(&edited.bytes);
    assert_eq!(shown(&book, "S", "A1:B2"), ["1", "1", "2", "2"]);
    assert_eq!(shown(&book, "S", "D1:D2"), ["1", "2"]);
    assert_eq!(formula(&book.sheets[0], "D1"), "");

    // Values that are stored but out of date
    let again = json!([{"op": "set", "cells": {"A1": 9}}, sort, copy]);
    let book = read(&edit(&edited.bytes, again).bytes);
    assert_eq!(shown(&book, "S", "A1:B2"), ["2", "2", "9", "9"]);
    assert_eq!(shown(&book, "S", "D1:D2"), ["2", "9"]);
}

#[test]
fn whole_columns_and_rows_are_copied_in_place() {
    let edited = edit(
        &new_book(&["S"]),
        json!([
            {"op": "set", "cells": {"C5": "x"}},
            {"op": "copy", "from": "C:C", "to": "E:E"},
            {"op": "copy", "from": "5:5", "to": "8:8"},
        ]),
    );
    let book = read(&edited.bytes);
    assert_eq!(shown(&book, "S", "E1:E5"), ["", "", "", "", "x"]);
    assert_eq!(shown(&book, "S", "A8:E8"), ["", "", "x", "", "x"]);
}

#[test]
fn cleared_formats_do_not_return_from_rows_and_columns() {
    for (range, cell) in [("2:2", "A2"), ("B:B", "B3")] {
        let edited = edit(
            &new_book(&["S"]),
            json!([
                {"op": "format", "range": range, "number_format": "0%"},
                {"op": "clear", "range": range, "what": "formats"},
                {"op": "set", "range": cell, "value": "7", "as_typed": true},
            ]),
        );
        assert_eq!(shown(&read(&edited.bytes), "S", cell), ["7"], "{range}");
    }
    // One cell of a row that keeps its format
    let edited = edit(
        &new_book(&["S"]),
        json!([
            {"op": "format", "range": "2:2", "number_format": "0%"},
            {"op": "set", "cells": {"A2": 1}},
            {"op": "clear", "range": "A2", "what": "all"},
            {"op": "set", "range": "A2:B2", "values": [["7", "7"]], "as_typed": true},
        ]),
    );
    assert_eq!(shown(&read(&edited.bytes), "S", "A2:B2"), ["7", "7%"]);
}

#[test]
fn random_numbers_change_with_every_edit() {
    let ops = json!([{"op": "set", "cells": {"A1": "=RAND()", "B1": "=A1*2", "C1": "=SEQUENCE(RANDBETWEEN(1,40))"}}]);
    let mut bytes = edit(&new_book(&["S"]), ops).bytes;
    let mut seen = std::collections::BTreeSet::new();
    for i in 0..8 {
        let edited = edit(&bytes, json!([{"op": "set", "range": "F1", "value": i}]));
        assert_eq!(edited.report.kept_total, 0);
        bytes = edited.bytes;
        let book = read(&bytes);
        let number = |col| {
            book.sheets[0]
                .cell(0, col)
                .unwrap()
                .value
                .as_number()
                .unwrap()
        };
        assert!((number(1) - number(0) * 2.0).abs() < 1e-12);
        seen.insert(number(0).to_bits());
    }
    assert_eq!(seen.len(), 8);
}

#[test]
fn names_can_fill_several_cells() {
    let edited = edit(
        &new_book(&["S"]),
        json!([
            {"op": "define_name", "name": "Nums", "refers_to": "=LAMBDA(n,SEQUENCE(n))"},
            {"op": "define_name", "name": "Three", "refers_to": "=SEQUENCE(3)"},
            {"op": "define_name", "name": "Rate", "refers_to": "=0.5"},
            {"op": "set", "cells": {"A1": "=Nums(3)", "B1": "=Three", "C1": "=Rate*2", "D1": "=SUM(Nums(4))"}},
        ]),
    );
    let book = read(&edited.bytes);
    assert_eq!(shown(&book, "S", "A1:A3"), ["1", "2", "3"]);
    assert_eq!(shown(&book, "S", "B1:B3"), ["1", "2", "3"]);
    assert_eq!(shown(&book, "S", "C1:D1"), ["1", "10"]);
    let array = |col| book.sheets[0].cell(0, col).unwrap().array().is_some();
    assert_eq!(
        [array(0), array(1), array(2), array(3)],
        [true, true, false, false]
    );
}

#[test]
fn a_blocked_array_fills_its_cells_once_they_are_free() {
    let bytes = edit(
        &new_book(&["S"]),
        json!([
            {"op": "set", "cells": {"B2": "taken", "D1": "=SUM(B1:B2)"}},
            {"op": "set", "cells": {"B1": "=SEQUENCE(2)"}}
        ]),
    )
    .bytes;
    assert_eq!(shown(&read(&bytes), "S", "B1:B2"), ["#SPILL!", "taken"]);
    let bytes = edit(&bytes, json!([{"op": "clear", "range": "B2"}])).bytes;
    let book = read(&bytes);
    assert_eq!(shown(&book, "S", "B1:B2"), ["1", "2"]);
    assert_eq!(shown(&book, "S", "D1"), ["3"]);
}

#[test]
fn sheet_numbers_follow_the_order_of_the_sheets() {
    let bytes = edit(
        &new_book(&["A", "B", "C"]),
        json!([{"op": "set", "cells": {"C!A1": "=SHEET()", "C!A2": "=A1*10", "B!A1": "=SHEET(C!A1)"}}]),
    )
    .bytes;
    assert_eq!(shown(&read(&bytes), "C", "A1:A2"), ["3", "30"]);
    for (op, expected) in [
        (
            json!({"op": "move_sheet", "sheet": "C", "position": 1}),
            "1",
        ),
        (
            json!({"op": "add_sheet", "name": "New", "position": 1}),
            "4",
        ),
        (json!({"op": "delete_sheet", "sheet": "A"}), "2"),
    ] {
        let book = read(&edit(&bytes, json!([op])).bytes);
        assert_eq!(
            shown(&book, "C", "A1:A2"),
            [expected, &format!("{expected}0")]
        );
        assert_eq!(shown(&book, "B", "A1"), [expected]);
    }
}

#[test]
fn totals_without_hidden_rows_follow_what_is_hidden() {
    let bytes = edit(
        &new_book(&["S", "T"]),
        json!([
            {"op": "set", "range": "S!A1", "values": [[10], [20], [30]]},
            {"op": "set", "cells": {"S!C5": "=SUBTOTAL(109,A1:A3)", "S!C6": "=AGGREGATE(9,5,A1:A3)", "S!C7": "=SUBTOTAL(9,A1:A3)", "T!A1": "=S!C5*2"}}
        ]),
    )
    .bytes;
    let totals = |bytes: &[u8]| {
        let book = read(bytes);
        let mut all = shown(&book, "S", "C5:C7");
        all.extend(shown(&book, "T", "A1"));
        all
    };
    assert_eq!(totals(&bytes), ["60", "60", "60", "120"]);
    let hide = json!([{"op": "rows", "rows": "S!2", "hidden": true}]);
    let bytes = edit(&bytes, hide).bytes;
    assert_eq!(totals(&bytes), ["40", "40", "60", "80"]);
    // A filter leaves its hidden rows out of every subtotal.
    let filter = json!([{"op": "auto_filter", "range": "S!A1:A3"}]);
    let filtered = edit(&bytes, filter).bytes;
    assert_eq!(totals(&filtered), ["40", "40", "40", "80"]);
    let remove = json!([{"op": "auto_filter", "sheet": "S", "remove": true}]);
    assert_eq!(
        totals(&edit(&filtered, remove).bytes),
        ["60", "60", "60", "120"]
    );
    let show = json!([{"op": "rows", "rows": "S!2", "hidden": false}]);
    assert_eq!(totals(&edit(&bytes, show).bytes), ["60", "60", "60", "120"]);
}
