//! Pivot tables that are created, changed, refreshed, moved, and deleted.

use super::*;
use crate::sheets::pivot::Pivot;
use crate::sheets::xml::Element;

pub const TABLE: &str = "xl/pivotTables/pivotTable1.xml";
pub const CACHE: &str = "xl/pivotCache/pivotCacheDefinition1.xml";
pub const RECORDS: &str = "xl/pivotCache/pivotCacheRecords1.xml";

/// Sales by region, product, and day.
pub fn sales() -> Vec<u8> {
    edit(
        &new_book(&["Data", "Notes"]),
        json!([
            {"op": "set", "range": "Data!A1", "as_typed": true, "values": [
                ["Region", "Product", "Day", "Sales", "Units"],
                ["North", "Desk", "2024-01-05", 100, 1],
                ["South", "Desk", "2024-01-20", 200, 2],
                ["North", "Lamp", "2024-02-03", 30, 3],
                ["South", "Lamp", "2024-04-11", 40, 4],
                ["North", "Desk", "2025-04-12", 50, 5]
            ]}
        ]),
    )
    .bytes
}

pub fn with_pivot(more: Json) -> Vec<u8> {
    let mut op = json!({"op": "create_pivot", "source": "Data!A1:E6", "sheet": "Pivot"});
    op.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    let bytes = edit(&sales(), json!([op])).bytes;
    check_package(&bytes);
    check_pivots(&bytes);
    bytes
}

pub fn simple() -> Vec<u8> {
    with_pivot(json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]}))
}

pub fn apply(bytes: &[u8], op: Json) -> Vec<u8> {
    let bytes = edit(bytes, json!([op])).bytes;
    check_package(&bytes);
    check_pivots(&bytes);
    bytes
}

pub fn change(bytes: &[u8], more: Json) -> Vec<u8> {
    let mut op = json!({"op": "change_pivot", "name": "PivotTable1"});
    op.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    apply(bytes, op)
}

pub fn error(bytes: &[u8], op: Json) -> String {
    try_edit(bytes, json!([op])).err().unwrap()
}

pub fn pivot(bytes: &[u8]) -> std::sync::Arc<Pivot> {
    let book = read(bytes);
    let mut all = book.sheets.iter().flat_map(|s| s.pivots.clone());
    all.next().unwrap()
}

/// Checks what Excel wants to be true before it opens a pivot table without a repair: every number
/// that names an item, field, or value has to name one that is there, and every count has to fit.
pub fn check_pivots(bytes: &[u8]) {
    let mut package = Package::open(bytes).unwrap();
    let number = |e: &Element, name: &str| e.attr(name).and_then(|v| v.parse::<i64>().ok());
    for part in package.part_names() {
        if !part.starts_with("xl/pivotTables/pivotTable") {
            continue;
        }
        let link = package.relationships(&part).unwrap().remove(0);
        let cache = package.document(&link.target).unwrap().unwrap().root;
        let records = package.relationships(&link.target).unwrap();
        let fields: Vec<Element> = cache
            .child("cacheFields")
            .unwrap()
            .elements()
            .cloned()
            .collect();
        // How many items each field can name.
        let sizes: Vec<i64> = fields
            .iter()
            .map(|f| {
                let groups = f.path(&["fieldGroup", "groupItems"]);
                let list = groups.or_else(|| f.child("sharedItems"));
                list.map_or(0, |l| l.elements().count() as i64)
            })
            .collect();
        if let Some(records) = records.first() {
            let root = package.document(&records.target).unwrap().unwrap().root;
            let stored: Vec<&Element> = fields
                .iter()
                .filter(|f| f.attr("databaseField").as_deref() != Some("0"))
                .collect();
            assert_eq!(
                number(&cache, "recordCount"),
                Some(root.elements().count() as i64)
            );
            for record in root.elements() {
                assert_eq!(record.elements().count(), stored.len());
                for (value, field) in record.elements().zip(&stored) {
                    let shared = field.child("sharedItems").unwrap().elements().count() as i64;
                    assert_eq!(value.local() == "x", shared > 0);
                    assert!(value.local() != "x" || number(value, "v").unwrap() < shared);
                }
            }
        }
        let root = package.document(&part).unwrap().unwrap().root;
        root.walk(&mut |e| {
            if let Some(count) = number(e, "count").filter(|_| e.local() != "reference") {
                assert_eq!(count, e.elements().count() as i64, "{}", e.to_xml());
            }
        });
        let own: Vec<&Element> = root.child("pivotFields").unwrap().elements().collect();
        assert_eq!(own.len(), fields.len());
        let mut listed = Vec::new();
        for (field, size) in own.iter().zip(&sizes) {
            let items = field.child("items").into_iter().flat_map(Element::elements);
            let items: Vec<i64> = items.filter_map(|i| number(i, "x")).collect();
            assert!(items.iter().all(|i| i < size), "{}", field.to_xml());
            let different: std::collections::HashSet<_> = items.iter().collect();
            assert_eq!(different.len(), items.len());
            assert!(
                items.is_empty() || items.len() as i64 == *size,
                "{}",
                field.to_xml()
            );
            listed.push(items.len() as i64);
        }
        let values = root
            .child("dataFields")
            .map_or(0, |d| d.elements().count() as i64);
        let place = root.child("location").unwrap();
        let area = Area::parse(&place.attr("ref").unwrap()).unwrap();
        for (axis, lines, name, cells) in [
            ("rowFields", "rowItems", "axisRow", area.rows()),
            ("colFields", "colItems", "axisCol", area.cols()),
        ] {
            let axis: Vec<i64> = root
                .child(axis)
                .into_iter()
                .flat_map(Element::elements)
                .map(|f| number(f, "x").unwrap())
                .collect();
            for field in axis.iter().filter(|f| **f >= 0) {
                assert_eq!(own[*field as usize].attr("axis").as_deref(), Some(name));
            }
            let Some(lines) = root.child(lines) else {
                continue;
            };
            let head = if name == "axisRow" {
                "firstDataRow"
            } else {
                "firstDataCol"
            };
            let is_empty = values == 0 && root.child("rowFields").is_none();
            if !is_empty {
                let count = lines.elements().count() as i64;
                assert_eq!(
                    count + number(place, head).unwrap(),
                    i64::from(cells),
                    "{}",
                    root.to_xml()
                );
            }
            for line in lines.elements() {
                let level = number(line, "r").unwrap_or(0) as usize;
                assert!(number(line, "i").unwrap_or(0) < values.max(1));
                if line.attr("t").is_some_and(|t| t == "grand") {
                    continue;
                }
                for (at, x) in line.elements().enumerate() {
                    let limit = match axis.get(level + at) {
                        Some(-2) => values,
                        Some(field) => listed[*field as usize],
                        None => 1,
                    };
                    assert!(number(x, "v").unwrap_or(0) < limit, "{}", lines.to_xml());
                }
            }
        }
    }
}

/// The rows of a sheet, with the cells of each separated by |.
pub fn rows(bytes: &[u8], sheet: &str, range: &str) -> Vec<String> {
    let area = Area::parse(range).unwrap();
    let cells = shown(&read(bytes), sheet, range);
    cells
        .chunks(area.cols() as usize)
        .map(|r| r.join("|").trim_end_matches('|').to_owned())
        .collect()
}

pub fn whole(bytes: &[u8]) -> Vec<String> {
    rows(bytes, "Pivot", &pivot(bytes).frame().whole().to_string())
}

#[test]
fn a_new_pivot_table_adds_up_its_data() {
    let bytes = simple();
    assert_eq!(
        whole(&bytes),
        [
            "Sum of Sales|Column Labels",
            "Row Labels|Desk|Lamp|Grand Total",
            "North|150|30|180",
            "South|200|40|240",
            "Grand Total|350|70|420",
        ]
    );
    let pivot = pivot(&bytes);
    assert_eq!(pivot.area.to_string(), "A3:D7");
    assert_eq!(pivot.obstacle, None);
    let records = text(&bytes, RECORDS);
    assert_eq!(records.matches("<r>").count(), 5);
    let table = text(&bytes, TABLE);
    assert!(table.contains(r#"ref="A3:D7""#), "{table}");
}

#[test]
fn a_file_keeps_what_was_asked_for_when_it_is_read_again() {
    let bytes = with_pivot(json!({
        "rows": ["Region", "Product"], "filters": ["Day"], "layout": "tabular",
        "values": ["Sales", {"field": "Units", "function": "average", "name": "Mean", "number_format": "0.00"}],
        "fields": {"Region": {"sort": "descending"}}
    }));
    let first = pivot(&bytes);
    // Writing it once more changes nothing.
    let again = pivot(&change(&bytes, json!({})));
    assert_eq!(*first, *again);
    assert_eq!(first.data.len(), 2);
    assert_eq!(
        whole(&bytes),
        [
            "Day|(All)",
            "",
            "Region|Product|Sum of Sales|Mean",
            "South|Desk|200|2.00",
            "|Lamp|40|4.00",
            "South Total||240|3.00",
            "North|Desk|150|3.00",
            "|Lamp|30|3.00",
            "North Total||180|3.00",
            "Grand Total||420|3.00",
        ]
    );
}

#[test]
fn fields_can_be_moved_filtered_and_grouped() {
    let bytes = change(
        &simple(),
        json!({"rows": ["Day"], "columns": [], "fields": {"Day": {"group": {"by": ["months", "years"]}}}}),
    );
    let text = whole(&bytes);
    assert!(text.last().unwrap().contains("420"), "{text:?}");
    assert!(text.iter().any(|t| t.contains("Jan|300")), "{text:?}");
    let bytes = change(
        &simple(),
        json!({"columns": [], "filters": ["Product"], "fields": {"Product": {"show": ["Lamp"]}}}),
    );
    assert_eq!(
        whole(&bytes),
        [
            "Product|Lamp",
            "",
            "Row Labels|Sum of Sales",
            "North|30",
            "South|40",
            "Grand Total|70"
        ]
    );
    // The cells it no longer needs are empty again.
    assert_eq!(rows(&bytes, "Pivot", "A3:D8")[5], "");
}

#[test]
fn values_can_be_shown_in_relation_to_others() {
    let bytes = change(
        &simple(),
        json!({"columns": [], "values": [
            {"field": "Sales", "name": "Share", "show_as": "percent_of_total"},
            {"field": "Sales", "name": "Running", "show_as": "running_total", "base_field": "Region"}
        ]}),
    );
    assert_eq!(
        whole(&bytes),
        [
            "Row Labels|Share|Running",
            "North|42.86%|180",
            "South|57.14%|420",
            "Grand Total|100.00%",
        ]
    );
}

#[test]
fn a_refresh_reads_the_data_again_and_updates_what_depends_on_it() {
    let bytes = apply(
        &simple(),
        json!({"op": "set", "range": "Notes!A1", "value": "=Pivot!D7*2"}),
    );
    let bytes = apply(
        &bytes,
        json!({"op": "set", "cells": {"Data!A4": "West", "Data!D5": 1000}}),
    );
    // Nothing happens before the refresh.
    assert_eq!(whole(&bytes)[4], "Grand Total|350|70|420");
    let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
    assert_eq!(
        whole(&bytes),
        [
            "Sum of Sales|Column Labels",
            "Row Labels|Desk|Lamp|Grand Total",
            "North|150||150",
            "South|200|1000|1200",
            "West||30|30",
            "Grand Total|350|1030|1380",
        ]
    );
    let bytes = apply(
        &bytes,
        json!({"op": "set", "range": "Notes!A1", "value": "=Pivot!D8*2"}),
    );
    let bytes = apply(&bytes, json!({"op": "set", "range": "Data!D2", "value": 0}));
    let bytes = apply(
        &bytes,
        json!({"op": "refresh_pivot", "name": "PivotTable1"}),
    );
    assert_eq!(rows(&bytes, "Notes", "A1"), ["2560"]);
}

#[test]
fn a_pivot_table_does_not_cover_other_cells_unless_allowed() {
    let bytes = apply(
        &simple(),
        json!({"op": "set", "range": "Pivot!A8", "value": "Mine"}),
    );
    let bytes = apply(
        &bytes,
        json!({"op": "set", "range": "Data!A4", "value": "West"}),
    );
    let refresh = json!({"op": "refresh_pivot", "name": "PivotTable1"});
    let message = error(&bytes, refresh.clone());
    assert!(message.contains("such as A8"), "{message}");
    assert!(crate::sheets::edit::is_in_the_way(&message));
    let mut allowed = refresh;
    allowed["overwrite"] = true.into();
    let bytes = apply(&bytes, allowed);
    assert_eq!(whole(&bytes).last().unwrap(), "Grand Total|350|70|420");
}

#[test]
fn its_cells_cannot_be_edited() {
    let bytes = simple();
    for op in [
        json!({"op": "set", "range": "Pivot!B5", "value": 1}),
        json!({"op": "clear", "range": "Pivot!B5:C6"}),
        json!({"op": "merge", "range": "Pivot!A5:B5"}),
        json!({"op": "sort", "range": "Pivot!A5:D6", "by": [{"column": "A"}]}),
        json!({"op": "copy", "from": "Data!A1", "to": "Pivot!A5"}),
        json!({"op": "add_table", "range": "Pivot!A4:D7"}),
    ] {
        let message = error(&bytes, op.clone());
        assert!(message.contains("PivotTable1"), "{op}: {message}");
    }
    let message = error(
        &bytes,
        json!({"op": "insert_rows", "sheet": "Pivot", "at": 5}),
    );
    assert!(message.contains("cannot be split"), "{message}");
    // Looks are the person's own, and stay with their line when it moves.
    let bytes = apply(
        &bytes,
        json!({"op": "format", "range": "Pivot!A6:D6", "bold": true}),
    );
    let bytes = change(
        &bytes,
        json!({"fields": {"Region": {"sort": "descending"}}}),
    );
    let book = read(&bytes);
    let sheet = &book.sheets[book.sheet_index("Pivot").unwrap()];
    let is_bold = |row| book.style(sheet.cell(row, 3).unwrap().style).font.bold;
    assert_eq!(whole(&bytes)[2], "South|200|40|240");
    assert_eq!((is_bold(4), is_bold(5)), (true, false));
}

#[test]
fn a_pivot_table_goes_with_its_cells() {
    let bytes = simple();
    let moved = apply(
        &bytes,
        json!({"op": "insert_rows", "sheet": "Pivot", "at": 1, "count": 2}),
    );
    assert_eq!(pivot(&moved).area.to_string(), "A5:D9");
    let moved = apply(
        &moved,
        json!({"op": "insert_rows", "sheet": "Data", "at": 1}),
    );
    let moved = apply(
        &moved,
        json!({"op": "rename_sheet", "sheet": "Data", "name": "Raw data"}),
    );
    let cache = text(&moved, CACHE);
    assert!(
        cache.contains(r#"ref="A2:E7""#) && cache.contains(r#"sheet="Raw data""#),
        "{cache}"
    );
    let moved = apply(&moved, json!({"op": "refresh_pivot"}));
    assert_eq!(whole(&moved)[4], "Grand Total|350|70|420");

    let other = apply(
        &bytes,
        json!({"op": "move", "from": "Pivot!A3:D7", "to": "Notes!C4"}),
    );
    assert_eq!(rows(&other, "Notes", "C4:F8")[4], "Grand Total|350|70|420");
    assert_eq!(rows(&other, "Pivot", "A3:D7").concat(), "");
    let other = apply(&other, json!({"op": "refresh_pivot", "sheet": "Notes"}));
    assert_eq!(pivot(&other).area.to_string(), "C4:F8");
    let message = error(
        &bytes,
        json!({"op": "move", "from": "Pivot!A3:B7", "to": "Notes!C4"}),
    );
    assert!(
        message.contains("only a part of the pivot table"),
        "{message}"
    );
}

#[test]
fn deleting_a_pivot_table_leaves_nothing_behind() {
    let bytes = simple();
    let is_clean = |bytes: &[u8]| {
        let names = Package::open(bytes).unwrap().part_names();
        assert!(!names.iter().any(|n| n.contains("pivot")), "{names:?}");
        assert!(!text(bytes, "xl/workbook.xml").contains("pivotCache"));
        assert!(!text(bytes, "[Content_Types].xml").contains("pivot"));
    };
    for op in [
        json!({"op": "delete_pivot", "name": "PivotTable1"}),
        json!({"op": "clear", "range": "Pivot!A1:F20"}),
        json!({"op": "delete_rows", "sheet": "Pivot", "at": 3, "count": 5}),
    ] {
        let bytes = apply(&bytes, op);
        is_clean(&bytes);
        assert_eq!(rows(&bytes, "Pivot", "A1:F20").concat(), "");
    }
    is_clean(&apply(
        &bytes,
        json!({"op": "delete_sheet", "sheet": "Pivot"}),
    ));
}

#[test]
fn deleted_source_cells_leave_the_last_values() {
    let bytes = apply(
        &simple(),
        json!({"op": "delete_rows", "sheet": "Data", "at": 1, "count": 6}),
    );
    assert_eq!(whole(&bytes)[4], "Grand Total|350|70|420");
    let message = error(
        &bytes,
        json!({"op": "refresh_pivot", "name": "PivotTable1"}),
    );
    assert!(
        message.contains("cells with its data were deleted"),
        "{message}"
    );
}

#[test]
fn a_table_is_named_as_the_source_and_grows() {
    let bytes = apply(
        &sales(),
        json!({"op": "add_table", "range": "Data!A1:E6", "name": "Sales"}),
    );
    let bytes = apply(
        &bytes,
        json!({"op": "create_pivot", "source": "Data!A1:E6", "at": "Notes!B2", "rows": ["Product"], "values": ["Units"]}),
    );
    assert!(text(&bytes, CACHE).contains(r#"name="Sales""#));
    let bytes = apply(
        &bytes,
        json!({"op": "resize_table", "name": "Sales", "range": "Data!A1:E7"}),
    );
    let bytes = apply(
        &bytes,
        json!({"op": "set", "range": "Data!A7", "values": [["North", "Rug", 45000, 1, 7]]}),
    );
    let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
    assert_eq!(
        rows(&bytes, "Notes", "B2:C6"),
        [
            "Row Labels|Sum of Units",
            "Desk|8",
            "Lamp|7",
            "Rug|7",
            "Grand Total|22"
        ]
    );
}

#[test]
fn pivot_tables_that_share_data_follow_a_new_group_together() {
    let bytes = simple();
    // A second one that uses the same cache, as Excel writes a copy.
    let mut package = Package::open(&bytes).unwrap();
    let table = package.text(TABLE).unwrap().unwrap();
    let second = table
        .replace("PivotTable1", "Second")
        .replace("A3:D7", "A20:D24");
    let part = "xl/pivotTables/pivotTable2.xml";
    package
        .add_part(
            part,
            "application/vnd.openxmlformats-officedocument.spreadsheetml.pivotTable+xml",
            second,
        )
        .unwrap();
    package
        .add_relationship(part, "pivotCacheDefinition", CACHE)
        .unwrap();
    package
        .add_relationship("xl/worksheets/sheet3.xml", "pivotTable", part)
        .unwrap();
    let bytes = package.save().unwrap();
    let bytes = change(
        &bytes,
        json!({"fields": {"Region": {"group": {"groups": {"All": ["North", "South"]}}}}}),
    );
    let book = read(&bytes);
    let pivots = &book.sheets[2].pivots;
    assert_eq!(pivots.len(), 2);
    assert_eq!(pivots[0].fields.len(), pivots[1].fields.len());
    let bytes = apply(&bytes, json!({"op": "delete_pivot", "name": "Second"}));
    assert!(text(&bytes, CACHE).contains("cacheField"));
    assert_eq!(rows(&bytes, "Pivot", "A20:D24").concat(), "");
}

#[test]
fn calculated_fields_can_be_changed_and_removed() {
    let bytes = with_pivot(json!({
        "rows": ["Region"], "calculated": {"Each": "=Sales/Units", "Twice": "Each*2"},
        "values": ["Each", "Units"], "fields": {"Day": {"group": {"by": ["years", "months"]}}}
    }));
    let bytes = change(&bytes, json!({"calculated": {"each": "Sales-Units"}}));
    assert_eq!(whole(&bytes)[1..2], ["North|171|9"]);
    for (formula, expected) in [
        (json!(null), "\"Twice\" uses \"Each\""),
        (json!("Each+1"), "calculat"),
        (json!("Nothing"), "Nothing"),
    ] {
        let op =
            json!({"op": "change_pivot", "name": "PivotTable1", "calculated": {"Each": formula}});
        let message = error(&bytes, op);
        assert!(message.contains(expected), "{message}");
    }
    let gone = json!({"calculated": {"Each": null, "Twice": null}});
    let bytes = change(&bytes, gone);
    assert_eq!(whole(&bytes)[..2], ["Row Labels|Sum of Units", "North|9"]);
    assert!(!text(&bytes, CACHE).contains("formula="));
    // The groups still know the field that they were made for.
    let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
    let bytes = change(&bytes, json!({"rows": ["Years (Day)"]}));
    assert_eq!(whole(&bytes)[1..], ["2024|10", "2025|5", "Grand Total|15"]);
}

#[test]
fn dates_are_grouped_between_two_days() {
    let bytes = with_pivot(json!({"rows": ["Day"], "columns": [], "values": ["Units"],
        "fields": {"Day": {"group": {"by": "years", "start": "2024-01-01", "end": "2025-01-01"}}}}));
    assert_eq!(
        whole(&bytes)[1..],
        ["2024|10", ">1/1/2025|5", "Grand Total|15"]
    );
}

#[test]
fn a_calculated_field_works_with_the_sums() {
    let bytes = change(
        &simple(),
        json!({"columns": [], "calculated": {"Each": "=Sales/Units"}, "values": ["Sales", "Each"]}),
    );
    assert_eq!(
        whole(&bytes),
        [
            "Row Labels|Sum of Sales|Sum of Each",
            "North|180|20",
            "South|240|40",
            "Grand Total|420|28",
        ]
    );
    assert!(text(&bytes, CACHE).contains(r#"formula="Sales/Units""#));
    // It is still there after a refresh.
    let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
    assert_eq!(whole(&bytes)[3], "Grand Total|420|28");
}

/// A small generator of numbers that are the same in every run.
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, limit: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((self.0 >> 33) as usize) % limit
    }
}

#[test]
fn random_layouts_stay_whole_and_agree_with_the_data() {
    let mut random = Random(7);
    let mut table = vec![json!(["Region", "Product", "Size", "Day", "Sales"])];
    let mut total = 0;
    for _ in 0..60 {
        let sales = random.below(500);
        total += sales;
        let region = ["North", "South", "East", ""][random.below(4)];
        let region = if region.is_empty() {
            Json::Null
        } else {
            region.into()
        };
        table.push(json!([
            region,
            (["Desk", "Lamp", "Rug", "12"][random.below(4)]),
            random.below(5) * 10,
            45292 + random.below(700),
            sales
        ]));
    }
    let bytes = edit(
        &new_book(&["Data"]),
        json!([
            {"op": "set", "range": "A1", "values": table},
            {"op": "format", "range": "D2:D61", "number_format": "yyyy-mm-dd"},
            {"op": "create_pivot", "source": "A1:E61", "sheet": "Pivot", "values": ["Sales"]}
        ]),
    )
    .bytes;
    let names = ["Region", "Product", "Size", "Day"];
    let mut now = bytes;
    for step in 0..120 {
        let mut places: [Vec<&str>; 4] = Default::default();
        for name in names {
            places[random.below(4)].push(name);
        }
        let [rows, columns, filters, _] = &places;
        let mut fields = serde_json::Map::new();
        for name in names {
            let group = match (name, random.below(6)) {
                ("Size", 0) => json!({"by": 15}),
                ("Day", 0) => json!({"by": ["months", "years"]}),
                ("Product", 0) => json!({"groups": {"Home": ["Lamp", "Rug"]}}),
                (_, 1) => Json::Null,
                _ => continue,
            };
            fields.insert(name.into(), json!({"group": group}));
        }
        let mut op = json!({
            "rows": rows, "columns": columns, "filters": filters, "fields": fields,
            "layout": (["compact", "outline", "tabular"][random.below(3)]),
            "subtotals": (["top", "bottom", "none"][random.below(3)]),
            "blank_lines": (random.below(2) == 0),
            "values": (if random.below(2) == 0 { json!(["Sales"]) } else {
                json!(["Sales", {"field": "Sales", "function": "max"}])
            })
        });
        if random.below(4) == 0 && !places[3].contains(&"Region") {
            op["fields"]["Region"] = json!({"sort": "descending", "sort_by": "Sum of Sales"});
        }
        now = change(&now, op.clone());
        if step % 7 == 0 {
            now = apply(&now, json!({"op": "refresh_pivot"}));
        }
        let own = pivot(&now);
        let book = read(&now);
        let sheet = &book.sheets[1];
        let is_several = own.data.len() == 2;
        // The last line of the sums has the total of everything.
        let col = own.area.right
            - u32::from(
                is_several
                    && !own.columns.is_empty()
                    && !own.rows.contains(&crate::sheets::pivot::Axis::Values),
            );
        let row = own.area.bottom;
        let found = sheet.cell(row, col).map(|c| c.value.clone());
        let is_values_only = own.rows.is_empty() && is_several && own.columns.len() == 1;
        if !is_values_only {
            assert_eq!(
                found,
                Some(Value::Number(total as f64)),
                "step {step}: {op}\n{:?}",
                whole(&now)
            );
        }
    }
}

#[test]
fn formulas_can_read_a_value_of_a_pivot_table() {
    let bytes = with_pivot(json!({
        "rows": ["Region", "Product"], "columns": ["Day"], "filters": ["Units"], "values": ["Sales"],
        "fields": {"Day": {"group": {"by": ["years"]}}}
    }));
    let cases = [
        (r#"GETPIVOTDATA("Sales",Pivot!$A$3)"#, "420"),
        (
            r#"GETPIVOTDATA("Sum of Sales",Pivot!A5,"Region","North")"#,
            "180",
        ),
        (
            r#"GETPIVOTDATA("sales",Pivot!A5,"product","desk","region","North")"#,
            "150",
        ),
        (
            r#"GETPIVOTDATA("Sales",Pivot!A5,"Region","North","Product","Desk","Day",2025)"#,
            "50",
        ),
        (
            r#"GETPIVOTDATA("Sales",Pivot!A5,"Region","South","Day","2025")"#,
            "0",
        ),
        // Not shown there: a product on its own, an unknown item, a field without a place.
        (
            r#"GETPIVOTDATA("Sales",Pivot!A5,"Product","Desk")"#,
            "#REF!",
        ),
        (r#"GETPIVOTDATA("Sales",Pivot!A5,"Region","West")"#, "#REF!"),
        (r#"GETPIVOTDATA("Costs",Pivot!A5)"#, "#REF!"),
        (r#"GETPIVOTDATA("Sales",Pivot!A5,"Units",3)"#, "#REF!"),
        (r#"GETPIVOTDATA("Sales",Notes!Z1)"#, "#REF!"),
    ];
    let formulas: Vec<Json> = cases.iter().map(|c| json!([format!("={}", c.0)])).collect();
    let bytes = apply(
        &bytes,
        json!({"op": "set", "range": "Notes!A1", "values": formulas}),
    );
    let found = rows(&bytes, "Notes", "A1:A10");
    for ((formula, expected), found) in cases.iter().zip(&found) {
        assert_eq!(found, expected, "{formula}\n{:?}", whole(&bytes));
    }
    // They follow a refresh, also when the lines move.
    let bytes = apply(
        &bytes,
        json!({"op": "set", "range": "Data!A2", "values": [["Alaska", "Desk", 45300, 1000, 1]]}),
    );
    let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
    assert_eq!(rows(&bytes, "Notes", "A1:A3"), ["1320", "80", "50"]);
}

#[test]
fn a_model_learns_what_a_pivot_table_shows() {
    let bytes = with_pivot(json!({
        "rows": ["Region"], "columns": ["Product"], "filters": ["Units"],
        "values": [{"field": "Sales", "show_as": "percent_of_total", "name": "Share"}],
        "fields": {"Region": {"hide": ["North"]}}
    }));
    let text = crate::sheets::describe::overview(&read(&bytes));
    let line = text.lines().find(|l| l.contains("Pivot table:")).unwrap();
    assert_eq!(
        line.trim(),
        "Pivot table: \"PivotTable1\" A1:D6; source Data!A1:E6; rows \"Region\"; columns \"Product\"; \
         filters \"Units\"; values \"Share\" (sum of \"Sales\", percent_of_total); \"Region\" hides \"North\"; \
         unused fields \"Day\""
    );
}
