//! Pivot tables whose data is in another workbook, in a database, or in several ranges.

use data_encoding::BASE64;

use super::pivot_files::{damage, from_excel, patched, patched_loosely};
use super::pivots::{CACHE, RECORDS, Random, apply, change, check_pivots, error, pivot, rows};
use super::*;
use crate::sheets::pivot::{Source, words};

const CONNECTIONS: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.connections+xml";

/// Puts another element in the place of where the data is.
fn with_source(bytes: &[u8], source: &str) -> Vec<u8> {
    patched(bytes, CACHE, |old| {
        let (start, rest) = old.split_once("<cacheSource").unwrap();
        let rest = rest.split_once("</cacheSource>").unwrap().1;
        format!("{start}{source}{rest}")
    })
}

/// The sales as rows of a database.
fn from_database() -> Vec<u8> {
    let bytes = with_source(
        &from_excel(),
        r#"<cacheSource type="external" connectionId="4"/>"#,
    );
    let mut package = Package::open(&bytes).unwrap();
    let list = r#"<connections xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><connection id="4" name="Orders" type="1"><dbPr connection="DSN=x;PWD=hidden" command="SELECT *"/></connection></connections>"#;
    package
        .add_part("xl/connections.xml", CONNECTIONS, list)
        .unwrap();
    package
        .add_relationship("xl/workbook.xml", "connections", "xl/connections.xml")
        .unwrap();
    package.save().unwrap()
}

/// The sales as cells of another workbook.
fn from_workbook() -> Vec<u8> {
    let bytes = with_source(
        &from_excel(),
        r#"<cacheSource type="worksheet"><worksheetSource ref="A1:C4" sheet="Data" r:id="rId9"/></cacheSource>"#,
    );
    let mut package = Package::open(&bytes).unwrap();
    let id = package
        .add_external_link(
            CACHE,
            "externalLinkPath",
            "file:///C:\\Reports\\My%20sales.xlsx",
        )
        .unwrap();
    let bytes = package.save().unwrap();
    patched(&bytes, CACHE, |old| old.replace("rId9", &id))
}

fn without_records(bytes: &[u8]) -> Vec<u8> {
    let mut package = Package::open(bytes).unwrap();
    let links = package.relationships(CACHE).unwrap();
    let link = links
        .iter()
        .find(|l| l.kind == "pivotCacheRecords")
        .unwrap();
    package.remove_relationship(CACHE, &link.id).unwrap();
    package.remove(RECORDS);
    package.save().unwrap()
}

const CSV: &str = "Sales,Region,Year,Note\n7,South,2024,a\n8,East,2024,b\n9,East,2023,c\n";

fn refresh(file: &str, bytes: &[u8]) -> Json {
    json!({"op": "refresh_pivot", "name": "PivotTable1", "from_file": file, "data": BASE64.encode(bytes)})
}

#[test]
fn the_copy_in_the_file_is_enough_to_change_the_layout() {
    let bytes = from_database();
    let own = pivot(&bytes);
    assert_eq!(own.why_fixed(), None);
    let words = words::describe(&own);
    assert!(words.contains("has a copy of it"), "{words}");
    // Another layout, a filter, and an order by the values.
    let bytes = change(
        &bytes,
        json!({"rows": ["Region"], "columns": ["Year"], "filters": [], "overwrite": true, "fields": {
            "Region": {"show": [], "sort": "descending", "sort_by": "Sum of Sales"},
            "Year": {"filter": {"by": "label", "is": ">", "value": 2023}}
        }}),
    );
    assert_eq!(
        rows(&bytes, "Pivot", "A5:C8"),
        [
            "North|40|40",
            "East|30|30",
            "West|25.5|25.5",
            "Grand Total|95.5|95.5"
        ]
    );
    // Where Excel reads the data is still there, and nothing of it is told.
    assert!(text(&bytes, CACHE).contains(r#"<cacheSource type="external" connectionId="4"/>"#));
    assert!(text(&bytes, "xl/connections.xml").contains("PWD=hidden"));
    let message = error(
        &bytes,
        json!({"op": "refresh_pivot", "name": "PivotTable1"}),
    );
    assert!(
        message.contains("\"Orders\"") && message.contains("from_file") && !message.contains("PWD"),
        "{message}"
    );
}

#[test]
fn a_slicer_filters_data_that_is_somewhere_else() {
    let bytes = apply(
        &from_database(),
        json!({"op": "add_slicer", "pivot": "PivotTable1", "field": "Region", "at": "F1"}),
    );
    let bytes = apply(
        &bytes,
        json!({"op": "slice", "slicer": "Region", "select": ["North"]}),
    );
    assert_eq!(
        rows(&bytes, "Pivot", "A4:B5"),
        ["North|40", "Grand Total|40"]
    );
}

#[test]
fn a_chosen_file_brings_new_rows() {
    let bytes = apply(&from_database(), refresh("may.csv", CSV.as_bytes()));
    // The filter for 2024 stays, and a new region is not in the choice of regions yet, as in Excel.
    assert_eq!(
        rows(&bytes, "Pivot", "A1:B5"),
        [
            "Year|2024",
            "",
            "Row Labels|Sum of Sales",
            "East|8",
            "Grand Total|8"
        ]
    );
    assert!(text(&bytes, CACHE).contains(r#"connectionId="4""#));
    // The new column can be used, and the file keeps its own copy of the rows.
    let bytes = change(&bytes, json!({"rows": ["Note"], "filters": []}));
    assert_eq!(
        rows(&bytes, "Pivot", "A4:B7"),
        ["a|7", "b|8", "c|9", "Grand Total|24"]
    );
}

#[test]
fn only_the_right_file_is_taken() {
    let bytes = from_database();
    for (op, reason) in [
        (
            refresh("may.csv", b"Region,Year\nEast,2024\n"),
            "no column \"Sales\"",
        ),
        (refresh("may.csv", b""), "is empty"),
        (
            refresh("may.xlsx", b"PK\x03\x04 nothing"),
            "may.xlsx cannot be used",
        ),
        (
            json!({"op": "refresh_pivot", "from_file": "/etc/hosts"}),
            "was not read",
        ),
        (
            json!({"op": "refresh_pivot", "from_file": "a.csv", "data": "%%"}),
            "base64",
        ),
    ] {
        let message = error(&bytes, op);
        assert!(message.contains(reason), "{message}");
    }
    let message = error(&from_excel(), refresh("may.csv", CSV.as_bytes()));
    assert!(message.contains("is in this workbook"), "{message}");
}

/// Another workbook with sales on one of two sheets.
fn other_workbook(sheet: &str) -> Vec<u8> {
    edit(
        &new_book(&["Notes", sheet]),
        json!([
            {"op": "set", "range": "Notes!A1", "value": "Read me"},
            {"op": "set", "sheet": sheet, "range": "A1", "values": [
                ["Region", "Year", "Sales"], ["East", 2024, 1], ["West", 2024, 2], ["North", 2024, 3], ["East", 2024, 100]
            ]}
        ]),
    )
    .bytes
}

#[test]
fn another_workbook_is_read_where_the_pivot_table_says() {
    let bytes = from_workbook();
    let own = pivot(&bytes);
    assert_eq!(words::data(&own), "Data!A1:C4 in My sales.xlsx");
    assert!(own.cache.source.is_outside());
    let new = apply(&bytes, refresh("My sales.xlsx", &other_workbook("Data")));
    // The cells are the ones that the file names, without the last row.
    assert_eq!(
        rows(&new, "Pivot", "A4:B7"),
        ["East|1", "West|2", "Grand Total|3", ""]
    );
    assert_eq!(pivot(&new).cache.source, own.cache.source);

    // When that sheet is not there, somebody has to say which one it is.
    let file = other_workbook("May");
    let message = error(&bytes, refresh("May.xlsx", &file));
    assert!(message.contains("Notes, May"), "{message}");
    for place in ["May", "May!A1:C5"] {
        let mut op = refresh("May.xlsx", &file);
        op["source"] = json!(place);
        let new = apply(&bytes, op);
        assert_eq!(rows(&new, "Pivot", "A4:B4"), ["East|101"]);
    }
    let mut op = refresh("May.xlsx", &file);
    op["source"] = json!("June!A1:C5");
    assert!(error(&bytes, op).contains("nothing at \"June!A1:C5\""));
    // Renaming a sheet here has nothing to do with the sheet there.
    let renamed = apply(
        &bytes,
        json!({"op": "rename_sheet", "sheet": "Data", "name": "Mine"}),
    );
    assert_eq!(words::data(&pivot(&renamed)), "Data!A1:C4 in My sales.xlsx");
}

#[test]
fn days_of_a_workbook_that_counts_from_1904_stay_the_same_days() {
    let days = |first: f64| {
        edit(
            &new_book(&["Data"]),
            json!([
                {"op": "set", "range": "A1", "values": [["Region", "Year", "Sales"], ["East", first, 5], ["West", first + 1.0, 6]]},
                {"op": "format", "range": "B2:B3", "number_format": "yyyy-mm-dd"}
            ]),
        )
        .bytes
    };
    let old = with_part(&days(40_000.0), "xl/workbook.xml", |text| {
        text.replace("<workbookPr/>", r#"<workbookPr date1904="1"/>"#)
    });
    let bytes = change(
        &from_database(),
        json!({"rows": ["Year"], "filters": [], "fields": {"Year": {"show": []}}}),
    );
    let new = apply(&bytes, refresh("old.xlsx", &old));
    assert_eq!(rows(&new, "Pivot", "A4:B4"), ["2013-07-07|5"]);
    let new = apply(&bytes, refresh("new.xlsx", &days(41_462.0)));
    assert_eq!(rows(&new, "Pivot", "A4:B4"), ["2013-07-07|5"]);
}

#[test]
fn a_file_without_a_copy_says_so_until_it_is_refreshed() {
    let bytes = without_records(&from_database());
    let book = read(&bytes);
    assert!(
        book.notes.iter().any(|n| n.contains("no copy of its data")),
        "{:?}",
        book.notes
    );
    let message = error(
        &bytes,
        json!({"op": "change_pivot", "name": "PivotTable1", "rows": ["Year"]}),
    );
    assert!(message.contains("no copy of it"), "{message}");
    let bytes = apply(&bytes, refresh("may.csv", CSV.as_bytes()));
    assert_eq!(pivot(&bytes).why_fixed(), None);
    let bytes = change(
        &bytes,
        json!({"rows": ["Year"], "filters": [], "fields": {"Year": {"show": []}}}),
    );
    assert_eq!(
        rows(&bytes, "Pivot", "A4:B6"),
        ["2023|9", "2024|15", "Grand Total|24"]
    );
}

/// A pivot table of two ranges with a page for each, as Excel's old assistant makes it.
fn from_ranges() -> Vec<u8> {
    let bytes = edit(
        &new_book(&["North", "South", "Pivot"]),
        json!([
            {"op": "set", "range": "North!A1", "values": [["", "Jan", "Feb"], ["Tea", 1, 2], ["Rice", 3, 4]]},
            {"op": "set", "range": "South!B2", "values": [["", "Jan", "Mar"], ["Tea", 10, 20]]},
            {"op": "set", "range": "Pivot!J1", "values": [["Row", "Column", "Value", "Page1"],
                ["Tea", "Jan", 1, "N"], ["Tea", "Feb", 2, "N"], ["Rice", "Jan", 3, "N"], ["Rice", "Feb", 4, "N"],
                ["Tea", "Jan", 10, "S"], ["Tea", "Mar", 20, "S"]]},
            {"op": "create_pivot", "source": "Pivot!J1:M7", "at": "Pivot!A1", "name": "PivotTable1",
                "rows": ["Row"], "columns": ["Column"], "values": ["Value"], "filters": ["Page1"]}
        ]),
    )
    .bytes;
    with_source(
        &bytes,
        r#"<cacheSource type="consolidation"><consolidation autoPage="0"><pages count="1"><page count="2"><pageItem name="N"/><pageItem name="S"/></page></pages><rangeSets count="2"><rangeSet i1="0" ref="A1:C3" sheet="North"/><rangeSet i1="1" ref="B2:D3" sheet="South"/></rangeSets></consolidation></cacheSource>"#,
    )
}

#[test]
fn several_ranges_are_put_together() {
    let bytes = from_ranges();
    let own = pivot(&bytes);
    assert_eq!(words::data(&own), "North!A1:C3, South!B2:D3");
    assert!(matches!(own.cache.source, Source::Ranges(_)));
    let bytes = apply(
        &bytes,
        json!({"op": "set", "range": "South!C3", "value": 100}),
    );
    let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
    let expected = [
        "Rice|3|4||7",
        "Tea|101|2|20|123",
        "Grand Total|104|6|20|130",
    ];
    assert_eq!(rows(&bytes, "Pivot", "A5:E7"), expected);
    // The ranges follow their cells and the names of their sheets.
    let bytes = apply(
        &bytes,
        json!({"op": "insert_rows", "sheet": "North", "at": 1, "count": 2}),
    );
    let bytes = apply(
        &bytes,
        json!({"op": "rename_sheet", "sheet": "South", "name": "Deep south"}),
    );
    assert_eq!(
        words::data(&pivot(&bytes)),
        "North!A3:C5, 'Deep south'!B2:D3"
    );
    let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
    assert_eq!(rows(&bytes, "Pivot", "A5:E7"), expected);
    let bytes = change(&bytes, json!({"fields": {"Page1": {"show": ["S"]}}}));
    assert_eq!(rows(&bytes, "Pivot", "A5:D5"), ["Tea|100|20|120"]);
}

#[test]
fn damaged_sources_never_stop_the_program() {
    let mut random = Random(23);
    let mut worked = 0;
    let files = [from_ranges(), from_database(), from_workbook()];
    for step in 0..450 {
        let part = match step % 6 {
            4 => "xl/connections.xml",
            _ => CACHE,
        };
        let broken = patched_loosely(&files[step % 3], part, |text| damage(text, &mut random));
        let Ok(mut file) = XlsxFile::open(&broken) else {
            continue;
        };
        if file.read().is_err() {
            continue;
        }
        for op in [
            json!({"op": "refresh_pivot", "overwrite": true}),
            json!({"op": "refresh_pivot", "from_file": "may.csv", "data": BASE64.encode(CSV.as_bytes()), "overwrite": true}),
        ] {
            if let Ok(edited) = try_edit(&broken, json!([op])) {
                read(&edited.bytes);
                if op["from_file"].is_string() {
                    check_pivots(&edited.bytes);
                    worked += 1;
                }
            }
        }
    }
    assert!(worked > 80, "only {worked} files could be used");
}
