//! Slicers and timelines: adding, choosing, connecting, and what happens to them when the tables
//! they filter change.

use super::pivot_files::{damage, patched_loosely};
use super::pivots::{
    Random, TABLE, apply, change, error, pivot, rows, sales, simple, whole, with_pivot,
};
use super::*;
use crate::sheets::model::DrawingKind;
use crate::sheets::slicers::{Face, Level, Slicer, Targets};

const CACHE: &str = "xl/slicerCaches/slicerCache1.xml";
const VIEWS: &str = "xl/slicers/slicer1.xml";
const TIME_CACHE: &str = "xl/timelineCaches/timelineCache1.xml";
const TIME_VIEWS: &str = "xl/timelines/timeline1.xml";
const DRAWING: &str = "xl/drawings/drawing1.xml";

fn slicers(bytes: &[u8]) -> Vec<Slicer> {
    let book = read(bytes);
    let all = book.sheets.iter().flat_map(|s| &s.drawings);
    all.filter_map(|d| match &d.kind {
        DrawingKind::Slicer(slicer) => Some((**slicer).clone()),
        _ => None,
    })
    .collect()
}

/// The buttons of a slicer: + for a chosen one, - for others, and a dot for one without data.
fn buttons(slicer: &Slicer) -> Vec<String> {
    let Face::Buttons(own) = &slicer.face else {
        panic!("a timeline has no buttons");
    };
    let sign = |on: bool, sign: &str| if on { sign.to_owned() } else { String::new() };
    own.items
        .iter()
        .map(|i| {
            let start = if i.chosen { "+" } else { "-" };
            format!("{start}{}{}", i.text, sign(i.empty, "."))
        })
        .collect()
}

fn shown_buttons(bytes: &[u8]) -> Vec<String> {
    buttons(&slicers(bytes)[0])
}

fn with_slicer(field: &str) -> Vec<u8> {
    apply(
        &simple(),
        json!({"op": "add_slicer", "pivot": "PivotTable1", "field": field}),
    )
}

fn parts(bytes: &[u8]) -> Vec<String> {
    let names = Package::open(bytes).unwrap().part_names();
    let is_own = |n: &String| {
        let n = n.to_lowercase();
        n.contains("slicer") || n.contains("timeline")
    };
    names.into_iter().filter(is_own).collect()
}

/// Nothing in the file still speaks of a slicer.
fn check_gone(bytes: &[u8]) {
    assert_eq!(slicers(bytes), []);
    assert_eq!(parts(bytes), Vec::<String>::new());
    let mut package = Package::open(bytes).unwrap();
    for name in package.part_names() {
        if name.ends_with(".xml") || name.ends_with(".rels") {
            let text = package.text(&name).unwrap().unwrap_or_default();
            let lower = text.to_lowercase();
            assert!(
                !lower.contains("slicer") && !lower.contains("timeline"),
                "{name}: {text}"
            );
        }
    }
}

#[test]
fn a_new_slicer_lists_the_items_and_filters_the_pivot_table() {
    let bytes = with_slicer("Region");
    let all = slicers(&bytes);
    assert_eq!(all.len(), 1);
    assert_eq!((&*all[0].name, &*all[0].caption), ("Region", "Region"));
    assert_eq!(all[0].obstacle, None);
    assert_eq!(buttons(&all[0]), ["+North", "+South"]);
    assert!(!all[0].is_filtering());
    assert!(text(&bytes, "xl/workbook.xml").contains(">#N/A</definedName>"));

    let one = apply(
        &bytes,
        json!({"op": "slice", "slicer": "Region", "select": ["South"]}),
    );
    assert_eq!(shown_buttons(&one), ["-North", "+South"]);
    assert_eq!(
        whole(&one),
        [
            "Sum of Sales|Column Labels",
            "Row Labels|Desk|Lamp|Grand Total",
            "South|200|40|240",
            "Grand Total|200|40|240"
        ]
    );
    let two = apply(
        &one,
        json!({"op": "slice", "slicer": "Region", "select": ["South", "North"]}),
    );
    assert_eq!(whole(&two), whole(&bytes));
    let clear = apply(
        &one,
        json!({"op": "slice", "slicer": "Region", "clear": true}),
    );
    assert_eq!(whole(&clear), whole(&bytes));
    assert_eq!(shown_buttons(&clear), ["+North", "+South"]);

    let message = error(
        &bytes,
        json!({"op": "slice", "slicer": "Region", "select": ["East"]}),
    );
    assert!(
        message.contains("East") && message.contains("North"),
        "{message}"
    );
    let message = error(&bytes, json!({"op": "slice", "slicer": "Region"}));
    assert!(message.contains("select"), "{message}");
}

#[test]
fn a_filter_set_in_the_pivot_table_shows_in_its_slicer() {
    let bytes = change(
        &with_slicer("Region"),
        json!({"fields": {"Region": {"hide": ["North"]}}}),
    );
    assert_eq!(shown_buttons(&bytes), ["-North", "+South"]);
    // An item that other filters leave without data is still there.
    let bytes = apply(
        &with_slicer("Region"),
        json!({"op": "set", "range": "Data!B2", "values": [["Rug"], ["Desk"], ["Lamp"], ["Lamp"], ["Rug"]]}),
    );
    let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
    let bytes = change(&bytes, json!({"fields": {"Product": {"show": ["Rug"]}}}));
    assert_eq!(shown_buttons(&bytes), ["+North", "+South."]);
}

#[test]
fn a_slicer_can_filter_by_a_field_that_is_not_in_the_table() {
    let bytes = apply(
        &with_pivot(json!({"rows": ["Region"], "values": ["Sales"]})),
        json!({"op": "add_slicer", "pivot": "PivotTable1", "field": "Product", "caption": "What", "columns": 2, "style": "SlicerStyleDark3", "at": "F2"}),
    );
    let own = &slicers(&bytes)[0];
    assert_eq!(own.caption, "What");
    assert_eq!(own.style.as_deref(), Some("SlicerStyleDark3"));
    assert_eq!(buttons(own), ["+Desk", "+Lamp"]);
    let bytes = apply(
        &bytes,
        json!({"op": "slice", "slicer": "What", "select": ["Lamp"]}),
    );
    assert_eq!(
        whole(&bytes)[1..],
        ["North|30", "South|40", "Grand Total|70"]
    );
    // It stays when the table changes, and lets everything through again once the slicer is gone.
    let changed = change(&bytes, json!({"values": ["Units"]}));
    assert_eq!(
        whole(&changed)[1..],
        ["North|3", "South|4", "Grand Total|7"]
    );
    let gone = apply(
        &bytes,
        json!({"op": "delete_drawing", "sheet": "Pivot", "name": "Product"}),
    );
    check_gone(&gone);
    assert_eq!(
        whole(&gone)[1..],
        ["North|180", "South|240", "Grand Total|420"]
    );
}

/// Two pivot tables of the same data with one slicer for both.
fn connected() -> Vec<u8> {
    let bytes = apply(
        &with_slicer("Region"),
        json!({"op": "create_pivot", "source": "Data!A1:E6", "at": "Pivot!H1", "name": "Second", "rows": ["Product"], "values": ["Units"]}),
    );
    apply(
        &bytes,
        json!({"op": "change_slicer", "slicer": "Region", "pivots": ["PivotTable1", "Second"]}),
    )
}

#[test]
fn one_slicer_filters_several_pivot_tables() {
    let bytes = connected();
    let Targets::Pivots(own) = &slicers(&bytes)[0].targets else {
        panic!("it filters pivot tables");
    };
    assert_eq!(own.len(), 2);
    let second = |bytes: &[u8]| rows(bytes, "Pivot", "H1:I4");
    let one = apply(
        &bytes,
        json!({"op": "slice", "slicer": "Region", "select": ["North"]}),
    );
    assert_eq!(whole(&one)[2], "North|150|30|180");
    assert_eq!(second(&one)[1..], ["Desk|6", "Lamp|3", "Grand Total|9"]);
    // A choice in one of the tables reaches the other one as well.
    let other = apply(
        &one,
        json!({"op": "change_pivot", "name": "PivotTable1", "fields": {"Region": {"show": ["South"]}}}),
    );
    assert_eq!(second(&other)[1..], ["Desk|2", "Lamp|4", "Grand Total|6"]);
    assert_eq!(shown_buttons(&other), ["-North", "+South"]);
    // The one that is let go shows everything again, as nobody could change its filter.
    let apart = apply(
        &other,
        json!({"op": "change_slicer", "slicer": "Region", "pivots": ["PivotTable1"]}),
    );
    assert_eq!(second(&apart)[1..], ["Desk|8", "Lamp|7", "Grand Total|15"]);
    assert_eq!(whole(&apart), whole(&other));
    // The other way round, the second one keeps the choice.
    let apart = apply(
        &other,
        json!({"op": "change_slicer", "slicer": "Region", "pivots": ["Second"]}),
    );
    assert_eq!(second(&apart)[1..], ["Desk|2", "Lamp|4", "Grand Total|6"]);
}

#[test]
fn slicers_follow_their_pivot_table() {
    let bytes = apply(
        &connected(),
        json!({"op": "slice", "slicer": "Region", "select": ["North"]}),
    );
    let bytes = apply(
        &bytes,
        json!({"op": "change_pivot", "name": "PivotTable1", "new_name": "Sales & more"}),
    );
    let bytes = apply(
        &bytes,
        json!({"op": "move", "from": "Pivot!A3:D6", "to": "Notes!B3"}),
    );
    let bytes = apply(
        &bytes,
        json!({"op": "rename_sheet", "sheet": "Notes", "name": "New"}),
    );
    let Targets::Pivots(own) = slicers(&bytes)[0].targets.clone() else {
        panic!("it filters pivot tables");
    };
    let own: Vec<String> = own
        .iter()
        .map(|p| format!("{}!{}", p.sheet, p.name))
        .collect();
    assert_eq!(own, ["New!Sales & more", "Pivot!Second"]);
    let bytes = apply(
        &bytes,
        json!({"op": "slice", "slicer": "Region", "select": ["South"]}),
    );
    assert_eq!(rows(&bytes, "New", "B5:E5"), ["South|200|40|240"]);
    // It stays as long as it filters one of them.
    let bytes = apply(
        &bytes,
        json!({"op": "delete_pivot", "name": "Sales & more"}),
    );
    assert_eq!(shown_buttons(&bytes), ["-North", "+South"]);
    check_gone(&apply(
        &bytes,
        json!({"op": "delete_pivot", "name": "Second"}),
    ));
    check_gone(&apply(
        &bytes,
        json!({"op": "delete_sheet", "sheet": "Pivot"}),
    ));
}

#[test]
fn a_timeline_chooses_days() {
    let bytes = apply(
        &simple(),
        json!({"op": "add_slicer", "pivot": "PivotTable1", "field": "Day", "timeline": true}),
    );
    let line = |bytes: &[u8]| match &slicers(bytes)[0].face {
        Face::Timeline(line) => line.clone(),
        Face::Buttons(_) => panic!("it is a timeline"),
    };
    let own = line(&bytes);
    assert_eq!((own.level, own.chosen), (Level::Months, None));
    // Two whole years.
    assert_eq!(own.end - own.first, 731.0);
    assert_eq!(own.periods().len(), 24);
    let one = apply(
        &bytes,
        json!({"op": "slice", "slicer": "Day", "from": "2024-02-01", "to": "2024-04-30"}),
    );
    assert_eq!(whole(&one).last().unwrap(), "Grand Total|70|70");
    let own = line(&one);
    let chosen: Vec<String> = own
        .periods()
        .iter()
        .filter(|p| own.is_chosen(p))
        .map(|p| p.text.clone())
        .collect();
    assert_eq!(chosen, ["FEB", "MAR", "APR"]);
    let years = apply(
        &one,
        json!({"op": "change_slicer", "slicer": "Day", "level": "years"}),
    );
    assert_eq!(line(&years).periods().len(), 2);
    let clear = apply(&one, json!({"op": "slice", "slicer": "Day", "clear": true}));
    assert_eq!(whole(&clear), whole(&bytes));
    assert_eq!(line(&clear).chosen, None);

    let message = error(
        &simple(),
        json!({"op": "add_slicer", "pivot": "PivotTable1", "field": "Region", "timeline": true}),
    );
    assert!(message.contains("no dates"), "{message}");
    check_gone(&apply(
        &one,
        json!({"op": "delete_drawing", "sheet": "Pivot", "name": "Day"}),
    ));
}

fn with_table() -> Vec<u8> {
    let bytes = apply(
        &sales(),
        json!({"op": "add_table", "range": "Data!A1:E6", "name": "Sales"}),
    );
    let bytes = apply(&bytes, json!({"op": "clear", "range": "Data!B4"}));
    apply(
        &bytes,
        json!({"op": "set", "range": "Data!G1", "values": [["=SUBTOTAL(9,Sales[Sales])"]]}),
    )
}

fn hidden(bytes: &[u8]) -> Vec<u32> {
    let book = read(bytes);
    let rows = &book.sheets[0].rows;
    (0..8)
        .filter(|r| rows.get(*r).is_some_and(|r| r.hidden))
        .map(|r| r + 1)
        .collect()
}

#[test]
fn a_slicer_on_a_table_hides_its_rows() {
    let bytes = with_table();
    let bytes = apply(
        &bytes,
        json!({"op": "add_slicer", "table": "Sales", "field": "Product"}),
    );
    assert_eq!(shown_buttons(&bytes), ["+Desk", "+Lamp", "+(blank)"]);
    let one = apply(
        &bytes,
        json!({"op": "slice", "slicer": "Product", "select": ["Desk"]}),
    );
    assert_eq!(hidden(&one), [4, 5]);
    assert_eq!(shown_buttons(&one), ["+Desk", "-Lamp", "-(blank)"]);
    assert_eq!(rows(&one, "Data", "G1:G1"), ["350"]);
    let blank = apply(
        &bytes,
        json!({"op": "slice", "slicer": "Product", "select": ["(blank)"]}),
    );
    assert_eq!(hidden(&blank), [2, 3, 5, 6]);

    // A second one shows what the first leaves, and both count.
    let both = apply(
        &one,
        json!({"op": "add_slicer", "table": "Sales", "field": "Day"}),
    );
    let own = &slicers(&both)[1];
    assert_eq!(
        buttons(own),
        [
            "+2024-01-05",
            "+2024-01-20",
            "+2025-04-12",
            "+2024-02-03.",
            "+2024-04-11."
        ]
    );
    let both = apply(
        &both,
        json!({"op": "slice", "slicer": "Day", "select": ["2024-01-20"]}),
    );
    assert_eq!(hidden(&both), [2, 4, 5, 6]);
    assert!(text(&both, "xl/tables/table1.xml").contains("dateTimeGrouping=\"day\""));
    let clear = apply(
        &both,
        json!({"op": "slice", "slicer": "Product", "clear": true}),
    );
    assert_eq!(hidden(&clear), [2, 4, 5, 6]);
    let clear = apply(
        &clear,
        json!({"op": "slice", "slicer": "Day", "clear": true}),
    );
    assert_eq!(hidden(&clear), Vec::<u32>::new());
}

#[test]
fn slicers_follow_the_column_of_their_table() {
    let bytes = apply(
        &with_table(),
        json!({"op": "add_slicer", "table": "Sales", "field": "Product"}),
    );
    let bytes = apply(
        &bytes,
        json!({"op": "set", "range": "Data!B1", "values": [["Goods"]]}),
    );
    let bytes = apply(
        &bytes,
        json!({"op": "insert_columns", "sheet": "Data", "at": "A", "count": 1}),
    );
    let own = &slicers(&bytes)[0];
    assert_eq!((&*own.field, own.obstacle.as_deref()), ("Goods", None));
    let one = apply(
        &bytes,
        json!({"op": "slice", "slicer": "Product", "select": ["Lamp"]}),
    );
    assert_eq!(hidden(&one), [2, 3, 4, 6]);
    check_gone(&apply(
        &bytes,
        json!({"op": "delete_columns", "sheet": "Data", "at": "C", "count": 1}),
    ));
}

#[test]
fn a_box_can_be_moved_and_its_look_changed() {
    let bytes = with_slicer("Region");
    let bytes = apply(
        &bytes,
        json!({"op": "place_drawing", "sheet": "Pivot", "name": "Region", "at": "J4", "width": 200, "height": 90}),
    );
    let bytes = apply(
        &bytes,
        json!({"op": "change_slicer", "slicer": "Region", "caption": "Where <&>", "columns": 3, "row_height": 24, "show_caption": false}),
    );
    let own = &slicers(&bytes)[0];
    assert_eq!((&*own.caption, own.shows_caption), ("Where <&>", false));
    let Face::Buttons(face) = &own.face else {
        panic!("it has buttons");
    };
    assert_eq!((face.columns, face.row_height), (3, 24.0));
    let book = read(&bytes);
    assert_eq!(book.sheets.iter().map(|s| s.drawings.len()).max(), Some(1));
    for wrong in [
        json!({"columns": 0}),
        json!({"level": "days"}),
        json!({"style": "Fancy"}),
        json!({"pivots": ["Nothing"]}),
        json!({"row_height": 1e9}),
    ] {
        let mut op = json!({"op": "change_slicer", "slicer": "Region"});
        op.as_object_mut()
            .unwrap()
            .extend(wrong.as_object().unwrap().clone());
        assert!(!error(&bytes, op).is_empty());
    }
}

#[test]
fn damaged_slicer_parts_never_stop_the_program() {
    let line =
        json!({"op": "add_slicer", "pivot": "PivotTable1", "field": "Day", "timeline": true});
    let bytes = apply(&connected(), line);
    let bytes = apply(
        &bytes,
        json!({"op": "slice", "slicer": "Day", "from": "2024-02-01", "to": "2024-04-30"}),
    );
    let mut random = Random(5);
    let all = [
        CACHE,
        VIEWS,
        TIME_CACHE,
        TIME_VIEWS,
        TABLE,
        DRAWING,
        "xl/workbook.xml",
    ];
    let mut changed = 0;
    for step in 0..500 {
        let broken = patched_loosely(&bytes, all[step % all.len()], |text| {
            damage(text, &mut random)
        });
        let Some(book) = XlsxFile::open(&broken).ok().and_then(|mut f| f.read().ok()) else {
            continue;
        };
        // No program lists one sheet twice, and a change to one of them would undo the other's.
        let parts: std::collections::HashSet<&str> =
            book.sheets.iter().map(|s| s.part.as_str()).collect();
        if parts.len() < book.sheets.len() {
            continue;
        }
        for own in slicers(&broken) {
            let _ = own.describe();
            if let Face::Timeline(line) = &own.face {
                assert!(line.periods().len() < 100_000);
            }
        }
        for op in [
            json!({"op": "slice", "slicer": "Region", "select": ["South"], "overwrite": true}),
            json!({"op": "slice", "slicer": "Day", "from": "2024-04-01", "to": "2025-04-30", "overwrite": true}),
            json!({"op": "delete_pivot", "name": "PivotTable1"}),
            json!({"op": "delete_drawing", "sheet": "Pivot", "name": "Region"}),
            json!({"op": "delete_sheet", "sheet": "Pivot"}),
        ] {
            if let Ok(edited) = try_edit(&broken, json!([op])) {
                read(&edited.bytes);
                changed += 1;
            }
        }
    }
    assert!(changed > 500, "only {changed} edits worked");
    assert_eq!(pivot(&bytes).name, "PivotTable1");
}
