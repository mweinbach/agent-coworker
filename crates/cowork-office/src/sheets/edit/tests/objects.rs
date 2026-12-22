//! Shapes, notes, tables, names, pages, protection, and sheets as a whole.

use super::*;
use crate::sheets::model::{CellFill, Shape, Visibility};

fn shapes(book: &Workbook, sheet: usize) -> Vec<(String, Shape)> {
    let drawings = book.sheets[sheet].drawings.iter();
    drawings
        .filter_map(|d| match &d.kind {
            DrawingKind::Shape(shape) => Some((d.name.to_string(), (**shape).clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn shapes_are_added_changed_and_read_back() {
    let bytes = edit(
        &budget(),
        json!([
            {"op": "add_shape", "sheet": "Budget", "type": "rounded_rectangle", "at": "F2",
             "width": 120, "height": 40, "name": "Start", "text": "Run me", "fill": "#1F3864",
             "color": "#FFFFFF", "bold": true, "align": "center", "macro": "Refresh"},
            {"op": "add_shape", "sheet": "Budget", "type": "arrow", "at": "F8", "width": 90,
             "height": 30, "line": "#FF0000", "line_width": 2},
        ]),
    )
    .bytes;
    check_package(&bytes);
    let found = shapes(&read(&bytes), 0);
    let names: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names[0], "Start");
    assert_eq!(names.len(), 2);

    let bytes = edit(
        &bytes,
        json!([
            {"op": "change_shape", "sheet": "Budget", "name": "Start", "new_name": "Go",
             "text": "Two\nlines", "fill": "none", "rotation": 30, "hidden": true},
        ]),
    )
    .bytes;
    check_package(&bytes);
    let book = read(&bytes);
    let xml = text(&bytes, "xl/drawings/drawing1.xml");
    assert!(xml.contains("Two") && xml.contains("lines") && xml.contains("rot=\"1800000\""));
    assert!(xml.contains("macro=\"") && xml.contains("Refresh"));
    // A hidden shape is kept apart from those that are drawn.
    assert_eq!(shapes(&book, 0).len(), 1);
    assert_eq!(&*book.sheets[0].hidden_drawings[0].name, "Go");

    let bytes = edit(
        &bytes,
        json!([{"op": "delete_drawing", "sheet": "Budget", "name": "Go"}]),
    )
    .bytes;
    check_package(&bytes);
    assert!(read(&bytes).sheets[0].hidden_drawings.is_empty());
    let wrong = try_edit(
        &bytes,
        json!([{"op": "change_shape", "sheet": "Budget", "name": "Gone", "text": "x"}]),
    );
    assert!(wrong.err().unwrap().contains("Gone"));
}

#[test]
fn what_is_not_known_in_a_shape_stays() {
    let bytes = edit(
        &budget(),
        json!([{"op": "add_shape", "sheet": "Budget", "type": "oval", "at": "F2", "name": "A", "text": "x"}]),
    )
    .bytes;
    let bytes = with_part(&bytes, "xl/drawings/drawing1.xml", |xml| {
        xml.replacen(
            "</xdr:spPr>",
            "<a:effectLst><a:glow rad=\"9\"/></a:effectLst></xdr:spPr>",
            1,
        )
    });
    let ops = json!([{"op": "change_shape", "sheet": "Budget", "name": "A", "fill": "#00FF00", "line": "#0000FF"}]);
    let xml = text(&edit(&bytes, ops).bytes, "xl/drawings/drawing1.xml");
    assert!(xml.contains("<a:glow rad=\"9\"/>"), "{xml}");
    let place = |what: &str| xml.find(what).unwrap_or_else(|| panic!("{what}: {xml}"));
    assert!(place("00FF00") < place("<a:ln") && place("<a:ln") < place("<a:effectLst"));
}

fn note(sheet: &Sheet, row: u32, col: u32) -> &crate::sheets::model::Comment {
    let mut notes = sheet.comments.iter();
    notes.find(|n| (n.row, n.col) == (row, col)).unwrap()
}

#[test]
fn notes_are_added_changed_and_removed() {
    let bytes = edit(
        &budget(),
        json!([
            {"op": "note", "range": "Budget!B2", "text": "Two desks", "author": "Ann"},
            {"op": "note", "range": "Budget!B3", "text": "Four\nchairs", "visible": true, "width": 150, "height": 60},
        ]),
    )
    .bytes;
    check_package(&bytes);
    let sheet = &read(&bytes).sheets[0];
    assert_eq!(sheet.comments.len(), 2);
    let second = note(sheet, 2, 1);
    assert!(second.is_shown);
    assert_eq!(second.text, "Four\nchairs");
    let size = second.size.unwrap();
    assert!(
        (size.0 - 150.0).abs() < 1.5 && (size.1 - 60.0).abs() < 1.5,
        "{size:?}"
    );
    assert_eq!(note(sheet, 1, 1).author, "Ann");

    let bytes = edit(
        &bytes,
        json!([
            {"op": "note", "range": "Budget!B2", "text": "Three desks"},
            {"op": "note", "range": "Budget!B3", "text": null},
        ]),
    )
    .bytes;
    check_package(&bytes);
    let sheet = &read(&bytes).sheets[0];
    assert_eq!(sheet.comments.len(), 1);
    assert_eq!(note(sheet, 1, 1).text, "Three desks");
    assert_eq!(note(sheet, 1, 1).author, "Ann");
    let part = Package::open(&bytes).unwrap().part_names();
    let boxes = part.iter().find(|p| p.contains("vmlDrawing")).unwrap();
    assert_eq!(
        text(&bytes, boxes).matches("ObjectType=\"Note\"").count(),
        1
    );
}

fn costs() -> Vec<u8> {
    edit(
        &budget(),
        json!([
            {"op": "add_table", "range": "Budget!A1:D4", "name": "Costs"},
            {"op": "set", "range": "Budget!F2", "value": "=SUM(Costs[Total])"},
            {"op": "set", "range": "Budget!F1", "value": "right"},
            {"op": "clear", "range": "Budget!A5:D5"},
        ]),
    )
    .bytes
}

#[test]
fn tables_change_their_name_look_and_totals() {
    let bytes = edit(
        &costs(),
        json!([
            {"op": "change_table", "name": "Costs", "new_name": "Spending", "style": "TableStyleLight9",
             "row_stripes": false, "first_column": true, "totals": true,
             "column_totals": {"Item": "All", "Total": "sum", "Qty": "average"}},
        ]),
    )
    .bytes;
    check_package(&bytes);
    let book = read(&bytes);
    assert_eq!(formula(&book.sheets[0], "F2"), "SUM(Spending[Total])");
    assert_eq!(
        shown(&book, "Budget", "A5:D5"),
        ["All", "2.333333333", "", "421"]
    );
    assert!(formula(&book.sheets[0], "D5").starts_with("SUBTOTAL(109,"));
    let table = &book.sheets[0].tables[0];
    assert_eq!(
        (&*table.name, table.area.to_string().as_str()),
        ("Spending", "A1:D5")
    );

    let bytes = edit(
        &bytes,
        json!([{"op": "change_table", "name": "Spending", "totals": false}]),
    )
    .bytes;
    let book = read(&bytes);
    assert_eq!(shown(&book, "Budget", "A5:D5"), ["", "", "", ""]);
    assert_eq!(book.sheets[0].tables[0].area.to_string(), "A1:D4");
}

#[test]
fn table_columns_come_and_go() {
    let bytes = edit(
        &costs(),
        json!([{"op": "add_table_column", "name": "Costs", "at": 2, "header": "Room"}]),
    )
    .bytes;
    check_package(&bytes);
    let book = read(&bytes);
    assert_eq!(
        shown(&book, "Budget", "A1:E1"),
        ["Item", "Room", "Qty", "Price", "Total"]
    );
    assert_eq!(formula(&book.sheets[0], "E2"), "C2*D2");
    assert_eq!(shown(&book, "Budget", "G1:G2"), ["right", "421"]);

    let bytes = edit(
        &bytes,
        json!([{"op": "delete_table_column", "name": "Costs", "column": "Room"}]),
    )
    .bytes;
    check_package(&bytes);
    let book = read(&bytes);
    assert_eq!(
        shown(&book, "Budget", "A1:D1"),
        ["Item", "Qty", "Price", "Total"]
    );
    assert_eq!(shown(&book, "Budget", "F1:F2"), ["right", "421"]);

    let bytes = edit(&bytes, json!([{"op": "delete_table", "name": "Costs"}])).bytes;
    check_package(&bytes);
    let book = read(&bytes);
    assert!(book.sheets[0].tables.is_empty());
    assert_eq!(shown(&book, "Budget", "F2:F2"), ["421"]);
    assert!(
        formula(&book.sheets[0], "F2").contains("D$4"),
        "{}",
        formula(&book.sheets[0], "F2")
    );
}

#[test]
fn names_belong_to_a_sheet_or_to_all() {
    let bytes = edit(
        &budget(),
        json!([
            {"op": "define_name", "name": "Rate", "refers_to": "=Budget!$B$2", "comment": "All"},
            {"op": "define_name", "name": "Rate", "refers_to": "=Budget!$B$3", "sheet": "Notes", "hidden": true},
            {"op": "set", "range": "Budget!G1", "value": "=Rate"},
            {"op": "set", "range": "Notes!G1", "value": "=Rate"},
        ]),
    )
    .bytes;
    let book = read(&bytes);
    assert_eq!(shown(&book, "Budget", "G1:G1"), ["2"]);
    assert_eq!(shown(&book, "Notes", "G1:G1"), ["4"]);
    let bytes = edit(
        &bytes,
        json!([
            {"op": "define_name", "name": "Rate", "sheet": "Notes", "hidden": false},
            {"op": "delete_name", "name": "Rate"},
        ]),
    )
    .bytes;
    let book = read(&bytes);
    assert_eq!(book.names.len(), 1);
    assert_eq!(book.names[0].sheet, Some(1));
}

#[test]
fn pages_are_set_up_in_full() {
    let bytes = edit(
        &budget(),
        json!([
            {"op": "page_setup", "sheet": "Budget", "orientation": "landscape", "paper": "a3",
             "margins": {"left": 0.5, "right": 0.5, "header": 0.25}, "center_vertically": true,
             "headings": true, "black_and_white": true, "draft": true, "across_first": true,
             "first_page": 3, "row_breaks": [3], "column_breaks": ["C"], "repeat_rows": "1:1"},
        ]),
    )
    .bytes;
    check_package(&bytes);
    let page = read(&bytes).sheets[0].page.clone();
    assert!(page.center_vertically && page.headings && page.black_and_white && page.draft);
    assert_eq!(page.first_page, Some(3));
    assert_eq!(
        (page.row_breaks.clone(), page.col_breaks.clone()),
        (vec![2], vec![2])
    );
    let xml = text(&bytes, "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains("<rowBreaks") && xml.contains("<colBreaks"),
        "{xml}"
    );
    let bytes = edit(
        &bytes,
        json!([{"op": "page_setup", "sheet": "Budget", "row_breaks": [], "column_breaks": [],
                "repeat_rows": "none", "first_page": null}]),
    )
    .bytes;
    check_package(&bytes);
    let page = read(&bytes).sheets[0].page.clone();
    assert!(page.row_breaks.is_empty() && page.first_page.is_none());
    assert!(!text(&bytes, "xl/workbook.xml").contains("Print_Titles"));
}

#[test]
fn protection_needs_its_password_to_end() {
    let bytes = edit(
        &budget(),
        json!([
            {"op": "format", "range": "Budget!B2:B4", "locked": false},
            {"op": "protect_sheet", "sheet": "Budget", "password": "seal", "allow": ["sort"]},
            {"op": "protect_workbook", "password": "seal"},
            {"op": "allow_edits", "sheet": "Budget", "name": "Input", "range": "C2:C4"},
        ]),
    )
    .bytes;
    check_package(&bytes);
    let book = read(&bytes);
    let sheet = &book.sheets[0];
    assert!(sheet.protection.is_some() && sheet.edit_ranges.len() == 1);
    assert!(book.lock.structure);
    let xml = text(&bytes, "xl/worksheets/sheet1.xml");
    assert!(xml.contains("hashValue") && xml.contains("spinCount") && !xml.contains("seal"));
    let end = |password: &str| {
        json!([
            {"op": "unprotect_sheet", "sheet": "Budget", "password": password},
            {"op": "unprotect_workbook", "password": password},
        ])
    };
    assert!(
        try_edit(&bytes, end("wrong"))
            .err()
            .unwrap()
            .contains("password")
    );
    let book = read(&edit(&bytes, end("seal")).bytes);
    assert!(book.sheets[0].protection.is_none() && !book.lock.structure);
}

#[test]
fn a_copied_sheet_has_everything_of_its_own() {
    let bytes = edit(
        &costs(),
        json!([
            {"op": "note", "range": "Budget!B2", "text": "Two desks"},
            {"op": "add_chart", "sheet": "Budget", "type": "column", "range": "Budget!A1:B4", "at": "H2"},
            {"op": "add_shape", "sheet": "Budget", "type": "oval", "at": "H20", "name": "Mark"},
            {"op": "set", "range": "Budget!E2", "value": "=SUM(Costs[Qty])+Budget!B2"},
            {"op": "page_setup", "sheet": "Budget", "print_area": "A1:D4"},
            {"op": "copy_sheet", "sheet": "Budget", "name": "Plan", "position": 1},
            {"op": "set", "range": "Plan!B2", "value": 10},
        ]),
    )
    .bytes;
    check_package(&bytes);
    let book = read(&bytes);
    let names: Vec<&str> = book.sheets.iter().map(|s| &*s.name).collect();
    assert_eq!(names, ["Plan", "Budget", "Notes"]);
    let (plan, budget) = (&book.sheets[0], &book.sheets[1]);
    assert_eq!(&*budget.tables[0].name, "Costs");
    assert_ne!(plan.tables[0].name, budget.tables[0].name);
    assert_eq!(plan.drawings.len(), 2);
    assert_eq!(plan.comments.len(), 1);
    let area = book.names.iter().find(|n| n.sheet == Some(0)).unwrap();
    assert_eq!(area.formula, "Plan!$A$1:$D$4");
    // The formulas of the copy use its own table and cells.
    assert_eq!(shown(&book, "Plan", "D2:F2"), ["1005", "17", "1225"]);
    assert_eq!(shown(&book, "Budget", "E2:F2"), ["9", "421"]);
    let parts = Package::open(&bytes).unwrap().part_names();
    for (kind, count) in [
        ("/charts/chart", 2),
        ("/tables/table", 2),
        ("/drawings/drawing", 2),
    ] {
        let found = parts
            .iter()
            .filter(|p| p.contains(kind) && p.ends_with(".xml"));
        assert_eq!(found.count(), count, "{kind}");
    }
    assert!(text(&bytes, "xl/charts/chart2.xml").contains("Plan!"));
    // Without a name it gets the usual one.
    let bytes = edit(&bytes, json!([{"op": "copy_sheet", "sheet": "Notes"}])).bytes;
    assert_eq!(&*read(&bytes).sheets[3].name, "Notes (2)");
}

#[test]
fn properties_views_rules_and_fills_are_read_back() {
    let bytes = edit(
        &budget(),
        json!([
            {"op": "document_properties", "title": "Plan & more", "subject": "Costs",
             "custom": {"Version": 3, "Done": true, "Owner": "Team"}},
            {"op": "sheet_view", "sheet": "Budget", "zoom": 85, "headings": false, "zeros": false,
             "mode": "page_breaks", "corner": "A3"},
            {"op": "sheet_view", "sheet": "Notes", "hidden": true, "very_hidden": true},
            {"op": "validation", "range": "Budget!B2:B4", "type": "whole", "operator": "between",
             "value": 1, "value2": 9, "message": "One to nine", "title": "Number",
             "error": "Too much", "error_title": "Stop", "style": "warning", "ignore_blank": false},
            {"op": "format", "range": "Budget!A1", "gradient": {"angle": 90, "colors": ["#FFFFFF", "#1F3864"]}},
            {"op": "format", "range": "Budget!B1", "fill": "#FFFF00", "pattern": "gray125", "pattern_color": "#FF0000"},
            {"op": "format", "range": "Budget!C1", "hide_formula": true},
        ]),
    )
    .bytes;
    check_package(&bytes);
    let book = read(&bytes);
    assert_eq!(book.properties.texts[0], "Plan & more");
    assert_eq!(book.properties.custom.len(), 3);
    let view = &book.sheets[0].view;
    assert_eq!(view.zoom, Some(85));
    assert!(view.hide_headings && view.hide_zeros);
    assert_eq!(book.sheets[1].visibility, Visibility::VeryHidden);
    let rule = &book.sheets[0].validations[0];
    assert_eq!(
        (rule.error.as_str(), rule.error_title.as_str()),
        ("Too much", "Stop")
    );
    let fill = |col: u32| {
        let cell = book.sheets[0].cell(0, col).unwrap();
        book.styles[cell.style as usize].clone()
    };
    assert!(
        matches!(&fill(0).fill, Some(CellFill::Gradient(angle, stops)) if *angle == 90.0 && stops.len() == 2)
    );
    assert_eq!(fill(1).fill, Some(CellFill::Solid([255, 223, 0])));
    assert!(fill(2).hides_formula);

    let bytes = edit(
        &bytes,
        json!([
            {"op": "document_properties", "title": "", "custom": {"Version": null, "Done": false}},
            {"op": "sheet_view", "sheet": "Notes", "hidden": false},
        ]),
    )
    .bytes;
    let book = read(&bytes);
    assert_eq!(book.properties.texts[0], "");
    assert_eq!(book.properties.custom.len(), 2);
    assert_eq!(book.sheets[1].visibility, Visibility::Visible);
}
