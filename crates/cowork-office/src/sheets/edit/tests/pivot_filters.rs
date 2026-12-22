//! Filters by label, date, value, and rank, and sorting by the values of one column.

use super::pivots::{TABLE, apply, change, error, pivot, sales, whole, with_pivot};
use super::*;
use crate::sheets::formula::now_serial;

/// The labels of the rows between the headings and the grand total, with their first value.
fn lines(bytes: &[u8]) -> Vec<String> {
    let all = whole(bytes);
    let start = all.iter().position(|r| r.starts_with("Row Labels"));
    all[start.unwrap() + 1..all.len() - 1].to_vec()
}

fn filtered(bytes: &[u8], field: &str, filter: Json) -> Vec<String> {
    let bytes = change(bytes, json!({"fields": {field: {"filter": filter}}}));
    // A file that is read and written again keeps the filter.
    let again = change(&bytes, json!({}));
    assert_eq!(pivot(&bytes).filters, pivot(&again).filters);
    assert_eq!(whole(&bytes), whole(&again));
    lines(&bytes)
}

fn by_day() -> Vec<u8> {
    with_pivot(json!({"rows": ["Day"], "values": ["Sales"]}))
}

#[test]
fn dates_are_filtered_by_their_place_in_the_calendar() {
    let bytes = by_day();
    for (filter, expected) in [
        (
            json!({"by": "date", "is": "before", "value": "2024-02-03"}),
            &["100", "200"][..],
        ),
        (
            json!({"by": "date", "is": "<=", "value": "2024-02-03"}),
            &["100", "200", "30"],
        ),
        (
            json!({"by": "date", "is": "after", "value": "2/3/2024"}),
            &["40", "50"],
        ),
        (
            json!({"by": "date", "is": "between", "value": "2024-04-11", "and": "2024-01-20"}),
            &["200", "30", "40"],
        ),
        (
            json!({"by": "date", "is": "not_between", "value": "2024-01-20", "and": "2024-04-11"}),
            &["100", "50"],
        ),
        (json!({"by": "date", "is": "january"}), &["100", "200"]),
        (json!({"by": "date", "is": "quarter_2"}), &["40", "50"]),
    ] {
        let found = filtered(&bytes, "Day", filter.clone());
        let values: Vec<&str> = found.iter().map(|l| l.split('|').nth(1).unwrap()).collect();
        assert_eq!(values, expected, "{filter}");
    }
}

#[test]
fn dates_are_filtered_by_how_far_they_are_from_today() {
    let today = now_serial(false).floor();
    let bytes = apply(
        &sales(),
        json!({"op": "set", "range": "Data!C2", "values": [
            [today], [today - 1.0], [today + 400.0], [today - 400.0], [today + 1.0]]}),
    );
    let bytes = apply(
        &bytes,
        json!({"op": "create_pivot", "source": "Data!A1:E6", "sheet": "Pivot", "rows": ["Day"], "values": ["Sales"]}),
    );
    for (is, expected) in [("today", "100"), ("yesterday", "200"), ("tomorrow", "50")] {
        let found = filtered(&bytes, "Day", json!({"by": "date", "is": is}));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].ends_with(&format!("|{expected}")), "{found:?}");
    }
    // Next year is between now and 400 days from now, whatever day it is.
    let far = filtered(&bytes, "Day", json!({"by": "date", "is": "this_year"}));
    assert!(
        far.iter()
            .all(|l| !l.ends_with("|30") && !l.ends_with("|40")),
        "{far:?}"
    );
}

#[test]
fn a_filter_by_date_looks_under_groups_of_dates() {
    let bytes = change(
        &by_day(),
        json!({"fields": {"Day": {"group": {"by": "months"}, "filter": {"by": "date", "is": "after", "value": "2024-01-05"}}}}),
    );
    // January keeps only the day that the filter lets through.
    assert_eq!(lines(&bytes), ["Jan|200", "Feb|30", "Apr|90"]);
}

#[test]
fn labels_values_and_ranks_are_filtered() {
    let bytes = with_pivot(json!({"rows": ["Product"], "values": ["Sales", "Units"]}));
    let bytes = apply(
        &bytes,
        json!({"op": "set", "range": "Data!B4", "values": [["Lamp*"], ["Chair"]]}),
    );
    // Desk 350 and 8, Lamp* 30 and 3, Chair 40 and 4.
    let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
    let names = |filter: Json| -> Vec<String> {
        let found = filtered(&bytes, "Product", filter);
        let name = |l: &String| l.split('|').next().unwrap().to_owned();
        found.iter().map(name).collect()
    };
    let sales = "Sum of Sales";
    for (filter, expected) in [
        (
            json!({"by": "label", "is": "begins_with", "value": "d"}),
            &["Desk"][..],
        ),
        (
            json!({"by": "label", "is": "contains", "value": "*"}),
            &["Lamp*"],
        ),
        (
            json!({"by": "label", "is": ">", "value": "Chair"}),
            &["Desk", "Lamp*"],
        ),
        (
            json!({"by": "value", "of": sales, "is": ">=", "value": 40}),
            &["Chair", "Desk"],
        ),
        (
            json!({"by": "value", "of": "Units", "is": "between", "value": 3, "and": 4}),
            &["Chair", "Lamp*"],
        ),
        (json!({"by": "top", "of": sales, "count": 1}), &["Desk"]),
        (
            json!({"by": "bottom", "of": sales, "count": 2}),
            &["Chair", "Lamp*"],
        ),
        (
            json!({"by": "top", "of": sales, "percent": 90}),
            &["Chair", "Desk"],
        ),
        (
            json!({"by": "bottom", "of": sales, "sum": 50}),
            &["Chair", "Lamp*"],
        ),
        (
            json!([{"by": "label", "is": "<>", "value": "Desk"}, {"by": "top", "of": sales, "count": 1}]),
            &["Chair"],
        ),
    ] {
        assert_eq!(names(filter.clone()), expected, "{filter}");
    }
}

#[test]
fn a_filter_replaces_a_choice_by_hand_and_the_other_way_around() {
    let bytes = with_pivot(json!({"rows": ["Region"], "values": ["Sales"]}));
    let bytes = change(&bytes, json!({"fields": {"Region": {"hide": ["North"]}}}));
    let top = json!({"fields": {"Region": {"filter": {"by": "bottom", "count": 1}}}});
    let bytes = change(&bytes, top);
    assert_eq!(lines(&bytes), ["North|180"]);
    let xml = text(&bytes, TABLE);
    assert!(
        xml.contains("measureFilter=\"1\"") && xml.contains("<top10 top=\"0\""),
        "{xml}"
    );
    let bytes = change(&bytes, json!({"fields": {"Region": {"hide": ["North"]}}}));
    assert_eq!(lines(&bytes), ["South|240"]);
    assert!(pivot(&bytes).filters.is_empty());
    let xml = text(&bytes, TABLE);
    assert!(
        !xml.contains("measureFilter") && !xml.contains("<filters"),
        "{xml}"
    );
    // Both at once are kept, and the file says that it has both.
    let both =
        json!({"fields": {"Region": {"show": ["South"], "filter": {"by": "top", "count": 2}}}});
    let bytes = change(&bytes, both);
    assert_eq!(lines(&bytes), ["South|240"]);
    assert!(!text(&bytes, TABLE).contains("multipleFieldFilters"));
    let bytes = change(
        &bytes,
        json!({"fields": {"Region": {"filter": null, "show": []}}}),
    );
    assert_eq!(lines(&bytes).len(), 2);
}

#[test]
fn filters_that_make_no_sense_say_what_to_do() {
    let bytes =
        with_pivot(json!({"rows": ["Day"], "filters": ["Region"], "values": ["Sales", "Units"]}));
    for (field, filter, expected) in [
        (
            "Region",
            json!({"by": "label", "value": "N"}),
            "rows or columns",
        ),
        ("Day", json!({"by": "top", "count": 3}), "Say which value"),
        ("Day", json!({"by": "top", "of": "Sales"}), "\"count\""),
        (
            "Day",
            json!({"by": "date", "is": "someday", "value": 1}),
            "this_week",
        ),
        (
            "Day",
            json!({"by": "date", "is": "<", "value": "soon"}),
            "is not a date",
        ),
        (
            "Day",
            json!({"by": "value", "of": "Units", "is": "begins_with", "value": 1}),
            "not a way to compare",
        ),
        (
            "Day",
            json!([{"by": "date", "is": "today"}, {"by": "label", "value": "x"}]),
            "one filter by label or date",
        ),
    ] {
        let op = json!({"op": "change_pivot", "name": "PivotTable1", "fields": {field: {"filter": filter}}});
        let message = error(&bytes, op);
        assert!(message.contains(expected), "{message}");
    }
    let bytes = with_pivot(json!({"rows": ["Region"], "values": ["Sales"]}));
    let op = json!({"op": "change_pivot", "name": "PivotTable1", "fields": {"Region": {"filter": {"by": "date", "is": "today"}}}});
    assert!(error(&bytes, op).contains("has no dates"));
}

#[test]
fn rows_can_be_sorted_by_the_values_of_one_column() {
    let bytes = with_pivot(json!({
        "rows": ["Region"], "columns": ["Product"], "values": ["Sales"],
        "fields": {"Region": {"sort": "ascending", "sort_by": "Sum of Sales", "sort_in": {"Product": "Lamp"}}}
    }));
    assert_eq!(lines(&bytes), ["North|150|30|180", "South|200|40|240"]);
    let descending = |item: &str| json!({"fields": {"Region": {"sort": "descending", "sort_by": "Sales", "sort_in": {"Product": item}}}});
    // Make the order of the columns differ from the order of the totals.
    let bytes = apply(
        &bytes,
        json!({"op": "set", "range": "Data!D4", "value": 90}),
    );
    let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
    let by_lamp = change(&bytes, descending("Lamp"));
    assert_eq!(lines(&by_lamp), ["North|150|90|240", "South|200|40|240"]);
    let by_desk = change(&bytes, descending("Desk"));
    assert_eq!(lines(&by_desk), ["South|200|40|240", "North|150|90|240"]);
    // The file names the column, and it stays the same one when the columns change their order.
    assert!(
        text(&by_lamp, TABLE)
            .contains(r#"<reference field="1" count="1" selected="0"><x v="1"/></reference>"#)
    );
    let turned = change(
        &by_lamp,
        json!({"fields": {"Product": {"sort": "descending"}}}),
    );
    assert_eq!(lines(&turned), ["North|90|150|240", "South|40|200|240"]);
    assert_eq!(
        pivot(&turned).fields[0].order_in,
        pivot(&by_lamp).fields[0].order_in
    );
    // Without the column the totals decide.
    let bytes = change(&by_lamp, json!({"columns": []}));
    assert!(pivot(&bytes).fields[0].order_in.is_empty());
    let message = error(
        &by_lamp,
        json!({"op": "change_pivot", "name": "PivotTable1",
            "fields": {"Region": {"sort_by": "Sales", "sort_in": {"Units": 1}}}}),
    );
    assert!(message.contains("not in the columns"), "{message}");
}

#[test]
fn columns_can_be_sorted_by_the_values_of_one_row_below_another() {
    let bytes = with_pivot(json!({
        "rows": ["Product", "Region"], "columns": ["Units"], "values": ["Sales"],
        "fields": {"Units": {"sort": "descending", "sort_by": "Sales", "sort_in": {"Product": "Desk", "Region": "North"}}}
    }));
    // Desks in the north sold 50 with 5 units and 100 with 1 unit.
    assert_eq!(whole(&bytes)[1], "Row Labels|1|5|2|3|4|Grand Total");
    let bytes = change(&bytes, json!({}));
    assert_eq!(pivot(&bytes).fields[4].order_in.len(), 2);
    let message = error(
        &bytes,
        json!({"op": "change_pivot", "name": "PivotTable1",
            "fields": {"Units": {"sort_by": "Sales", "sort_in": {"Region": "North"}}}}),
    );
    assert!(message.contains("\"Product\" as well"), "{message}");
}
