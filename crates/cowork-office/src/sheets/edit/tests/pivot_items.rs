//! Calculated items, merged labels, and formulas that name a value in one text.

use super::pivots::{CACHE, TABLE, apply, change, error, pivot, rows, simple, whole, with_pivot};
use super::*;

fn merges(bytes: &[u8]) -> Vec<String> {
    let book = read(bytes);
    let sheet = &book.sheets[book.sheet_index("Pivot").unwrap()];
    let mut all: Vec<Area> = sheet.merges.clone();
    all.sort_by_key(|a| (a.top, a.left));
    all.iter().map(ToString::to_string).collect()
}

#[test]
fn a_calculated_item_counts_like_one_of_the_data() {
    let bytes = change(
        &simple(),
        json!({"fields": {"Region": {"calculated": {"Gap": "=South-North"}}}}),
    );
    assert_eq!(
        whole(&bytes)[2..],
        [
            "Gap|50|10|60",
            "North|150|30|180",
            "South|200|40|240",
            "Grand Total|400|80|480",
        ]
    );
    let cache = text(&bytes, CACHE);
    assert!(
        cache.contains(r#"<s v="Gap" f="1"/>"#)
            && cache.contains(r#"<calculatedItem formula="South-North"><pivotArea cacheIndex="1""#),
        "{cache}"
    );
    assert!(text(&bytes, TABLE).contains(r#"<item f="1" x="2"/>"#));
    // It follows the data, and other items can use it.
    let bytes = apply(&bytes, json!({"op": "set", "range": "Data!D2", "value": 0}));
    let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
    let bytes = change(
        &bytes,
        json!({"fields": {"Region": {"calculated": {"Double gap": "2*Region[Gap]"}, "order": ["North", "South", "Gap"]}}}),
    );
    assert_eq!(
        whole(&bytes)[2..],
        [
            "North|50|30|80",
            "South|200|40|240",
            "Gap|150|10|160",
            "Double gap|300|20|320",
            "Grand Total|700|100|800",
        ]
    );
    // Without the first one the other has nothing to work with.
    let gone = json!({"fields": {"Region": {"calculated": {"Double gap": null}}}});
    let bytes = change(&bytes, gone);
    let bytes = change(
        &bytes,
        json!({"fields": {"Region": {"calculated": {"Gap": null}}}}),
    );
    assert_eq!(
        whole(&bytes)[2..],
        [
            "North|50|30|80",
            "South|200|40|240",
            "Grand Total|250|70|320"
        ]
    );
    assert!(!text(&bytes, CACHE).contains("calculatedItem"));
}

#[test]
fn a_calculated_item_works_below_and_beside_other_fields() {
    let bytes = with_pivot(json!({
        "rows": ["Product", "Region"], "columns": ["Units"], "values": ["Sales"],
        "fields": {
            "Region": {"calculated": {"Both": "'North'+South"}},
            "Product": {"calculated": {"All": "SUM(Desk, Lamp)"}},
            "Units": {"hide": [2, 3, 4, 5]}
        }
    }));
    // Only the desk that was sold in the north with one unit is left.
    assert_eq!(
        whole(&bytes)[2..],
        [
            "All|200|200",
            "Both|100|100",
            "North|100|100",
            "Desk|200|200",
            "Both|100|100",
            "North|100|100",
            "Grand Total|400|400",
        ]
    );
    // Filters by value look at calculated items as well.
    let bytes = change(
        &simple(),
        json!({"fields": {"Region": {"calculated": {"Gap": "South-North"}, "filter": {"by": "value", "is": ">", "value": 100}}}}),
    );
    assert_eq!(
        whole(&bytes)[2..],
        [
            "North|150|30|180",
            "South|200|40|240",
            "Grand Total|350|70|420"
        ]
    );
    let bytes = change(
        &simple(),
        json!({"fields": {"Region": {"calculated": {"Gap": "South-North"}, "filter": {"by": "bottom", "count": 1}}}}),
    );
    assert_eq!(whole(&bytes)[2..], ["Gap|50|10|60", "Grand Total|50|10|60"]);
}

#[test]
fn calculated_items_that_cannot_work_say_why() {
    for (more, expected) in [
        (
            json!({"fields": {"Region": {"calculated": {"Gap": "South-East"}}}}),
            "\"East\" is none of them",
        ),
        (
            json!({"fields": {"Region": {"calculated": {"North": "South"}}}}),
            "already has an item",
        ),
        (
            json!({"fields": {"Region": {"calculated": {"Gap": " = "}}}}),
            "needs a formula",
        ),
        (
            json!({"fields": {"Region": {"calculated": {"Gap": null}}}}),
            "no calculated item",
        ),
        (
            json!({"values": [{"field": "Sales", "function": "average"}], "fields": {"Region": {"calculated": {"Gap": "South"}}}}),
            "Averages",
        ),
        (
            json!({"columns": [], "filters": ["Product"], "fields": {"Product": {"calculated": {"Both": "Desk+Lamp"}}}}),
            "only be in the rows or columns",
        ),
        (
            json!({"rows": ["Day"], "fields": {"Day": {"group": {"by": "months"}, "calculated": {"X": "Jan"}}}}),
            "is grouped",
        ),
    ] {
        let mut op = json!({"op": "change_pivot", "name": "PivotTable1"});
        op.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let message = error(&simple(), op);
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn labels_can_be_merged_and_taken_apart_again() {
    let bytes = with_pivot(json!({
        "rows": ["Region", "Product"], "columns": ["Day", "Units"], "values": ["Sales"],
        "layout": "tabular", "merge_labels": true,
        "fields": {"Day": {"group": {"by": "years"}}, "Units": {"hide": [4]}}
    }));
    assert_eq!(
        whole(&bytes),
        [
            "Sum of Sales||Day|Units",
            "||2024|||2024 Total|2025|2025 Total|Grand Total",
            "Region|Product|1|2|3||5",
            "North|Desk|100|||100|50|50|150",
            "|Lamp|||30|30|||30",
            "North Total||100||30|130|50|50|180",
            "South|Desk||200||200|||200",
            "South Total|||200||200|||200",
            "Grand Total||100|200|30|330|50|50|380",
        ]
    );
    assert_eq!(
        merges(&bytes),
        [
            "C4:E4", "F4:F5", "H4:H5", "I4:I5", "A6:A7", "A8:B8", "A10:B10", "A11:B11"
        ]
    );
    let book = read(&bytes);
    let sheet = &book.sheets[book.sheet_index("Pivot").unwrap()];
    let align = |sheet: &crate::sheets::model::Sheet, book: &Workbook, row| {
        book.style(sheet.cell(row, 0).unwrap().style)
            .align
            .horizontal
    };
    use crate::sheets::model::HAlign;
    assert_eq!(align(sheet, &book, 5), HAlign::Center);
    // Fewer lines leave no merged cells behind.
    let bytes = change(
        &bytes,
        json!({"columns": [], "fields": {"Region": {"hide": ["South"]}}}),
    );
    assert_eq!(merges(&bytes), ["A4:A5", "A6:B6", "A7:B7"]);
    let bytes = change(&bytes, json!({"merge_labels": false}));
    assert_eq!(merges(&bytes), Vec::<String>::new());
    assert!(!pivot(&bytes).merge_labels);
    let book = read(&bytes);
    let sheet = &book.sheets[book.sheet_index("Pivot").unwrap()];
    assert_eq!(align(sheet, &book, 3), HAlign::General);
}

#[test]
fn a_formula_can_name_a_value_in_one_text() {
    let bytes = with_pivot(json!({
        "rows": ["Region", "Product"], "columns": ["Units"], "values": ["Sales"]
    }));
    let bytes = apply(
        &bytes,
        json!({"op": "set", "cells": {"Data!A2": "North East", "Data!B2": "Desk"}}),
    );
    let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
    let cases = [
        ("GETPIVOTDATA(Pivot!$A$3,\"Sum of Sales\")", "420"),
        ("GETPIVOTDATA(Pivot!A3,\"North\")", "80"),
        ("GETPIVOTDATA(Pivot!A3,\"North East\")", "100"),
        ("GETPIVOTDATA(Pivot!A3,\"'north east' desk sales\")", "100"),
        ("GETPIVOTDATA(Pivot!A3,\"Sales South Lamp 4\")", "40"),
        ("GETPIVOTDATA(Pivot!A3,\"Region[South] Units[2]\")", "200"),
        ("GETPIVOTDATA(Pivot!A3,\"\")", "420"),
        ("GETPIVOTDATA(Pivot!A3,\"Nor\")", "#REF!"),
        ("GETPIVOTDATA(Pivot!A3,\"Sales West\")", "#REF!"),
        ("GETPIVOTDATA(Pivot!A3,\"Lamp\")", "#REF!"),
        ("GETPIVOTDATA(Notes!A3,\"Sales\")", "#REF!"),
    ];
    let formulas: Vec<Json> = cases.iter().map(|c| json!([format!("={}", c.0)])).collect();
    let bytes = apply(
        &bytes,
        json!({"op": "set", "range": "Notes!A1", "values": formulas}),
    );
    let found = rows(&bytes, "Notes", "A1:A11");
    for ((formula, expected), found) in cases.iter().zip(&found) {
        assert_eq!(found, expected, "{formula}\n{:?}", whole(&bytes));
    }
}
