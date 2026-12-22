//! The forms of the pivot table panel: filters, sorting by one column, groups, and calculations.

use cowork_office::sheets::pivot::ShowAs;

use super::pivots::{has, names_in, pick, pivot, sales, says, wide, with_pivot};
use super::*;

fn column(rt: &Rt, cells: &[&str]) -> Vec<String> {
    cells.iter().map(|cell| shown(rt, cell)).collect()
}

/// Answers a question of the open form that has fixed answers.
fn answer(rt: &mut Rt, question: &str, label: &str) {
    press_on(rt, &format!("sheet-pivot-ask-{question}"));
    pick(rt, label);
}

fn type_into(rt: &mut Rt, question: &str, text: &str) {
    press_on(rt, &format!("sheet-pivot-ask-{question}"));
    key(rt, Key::Command('a'), CMD);
    write_text(rt, text);
}

fn error(rt: &Rt) -> String {
    sheet(rt).error.clone().unwrap_or_default()
}

/// The sales with a day for each, in a pivot table by day from F1 on.
fn by_day() -> AppState {
    let state = sales();
    let days = [
        "2024-01-05",
        "2024-02-10",
        "2024-02-20",
        "2025-02-01",
        "2025-07-09",
    ];
    let days: Vec<Value> = days.iter().map(|day| json!([day])).collect();
    let ops = json!([
        {"op": "set", "range": "Data!C1", "value": "Day"},
        {"op": "set", "range": "Data!C2", "values": days, "as_typed": true},
        {"op": "create_pivot", "source": "Data!A1:D6", "at": "Data!F1", "name": "Sums",
            "rows": ["Day"], "values": ["Sales"]}
    ]);
    let bytes = view(&state).unwrap().file.bytes();
    let file = edit_file(bytes, "a.xlsx", "a.xlsx", &parse_ops(&ops).unwrap(), None).unwrap();
    super::state("book.xlsx", file.bytes)
}

#[test]
fn a_field_is_filtered_by_value_and_by_name() {
    let mut rt = wide(with_pivot(json!({"rows": ["Region"]})));
    click(&mut rt, "F2");
    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Filter…");
    // There are no dates, so they are not offered.
    press_on(&mut rt, "sheet-pivot-ask-kind");
    assert!(!says(&rt, "Date"));
    pick(&mut rt, "Value");
    answer(&mut rt, "is", "is at least");
    type_into(&mut rt, "value", "many");
    press_on(&mut rt, "sheet-pivot-submit");
    assert!(
        error(&rt).contains("\"many\" is not a number"),
        "{}",
        error(&rt)
    );
    type_into(&mut rt, "value", "25");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(error(&rt), "");
    assert_eq!(
        column(&rt, &["F2", "F3", "F4"]),
        ["North", "South", "Grand Total"]
    );
    assert!(says(&rt, "Region (filtered)") && !has(&rt, "sheet-pivot-ask-kind"));

    // A filter by name goes with it, and the form shows what is there.
    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Filter…");
    assert!(says(&rt, "is at least 25"));
    answer(&mut rt, "kind", "Name");
    answer(&mut rt, "is", "begins with");
    type_into(&mut rt, "value", "s");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(column(&rt, &["F2", "F3"]), ["South", "Grand Total"]);
    assert_eq!(pivot(&rt).filters.len(), 2);

    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Filter…");
    press_on(&mut rt, "sheet-pivot-remove");
    assert_eq!(column(&rt, &["F2", "F5"]), ["East", "Grand Total"]);
    key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(column(&rt, &["F2", "F3"]), ["South", "Grand Total"]);
}

#[test]
fn the_largest_items_are_chosen() {
    let mut rt = wide(with_pivot(json!({"rows": ["Region"]})));
    click(&mut rt, "F2");
    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Filter…");
    answer(&mut rt, "kind", "Largest");
    type_into(&mut rt, "count", "1");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(column(&rt, &["F2", "F3"]), ["North", "Grand Total"]);
    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Filter…");
    answer(&mut rt, "kind", "Smallest");
    answer(&mut rt, "unit", "Items that add up to");
    type_into(&mut rt, "count", "30");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(
        column(&rt, &["F2", "F3", "F4"]),
        ["East", "South", "Grand Total"]
    );
}

#[test]
fn days_are_filtered_and_put_into_groups() {
    let mut rt = wide(by_day());
    click(&mut rt, "F2");
    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Filter…");
    answer(&mut rt, "is", "is between");
    type_into(&mut rt, "value", "2024-02-01");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(error(&rt), "Type a date to compare with.");
    type_into(&mut rt, "and", "2024-12-31");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(column(&rt, &["G2", "G3", "G4"]), ["20", "30", "50"]);

    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Filter…");
    assert!(says(&rt, "is between 2/1/2024 and 12/31/2024"));
    answer(&mut rt, "is", "is in February");
    // A month needs no date.
    assert!(!has(&rt, "sheet-pivot-ask-value"));
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(
        column(&rt, &["G2", "G3", "G4", "G5"]),
        ["20", "30", "5", "55"]
    );

    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Filter…");
    press_on(&mut rt, "sheet-pivot-remove");
    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Group");
    pick(&mut rt, "Other groups…");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(error(&rt), "Choose at least one unit of time.");
    press_on(&mut rt, "sheet-pivot-ask-years");
    press_on(&mut rt, "sheet-pivot-ask-months");
    type_into(&mut rt, "end", "2025-01-01");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(names_in(&rt), ["Years (Day)", "Day"]);
    assert_eq!(
        column(&rt, &["F2", "F3", "F4", "F5"]),
        ["2024", "Jan", "Feb", ">1/1/2025"]
    );
    // The form knows the groups that are there.
    press_on(&mut rt, "sheet-pivot-rows-1");
    pick(&mut rt, "Group");
    pick(&mut rt, "Other groups…");
    press_on(&mut rt, "sheet-pivot-ask-years");
    press_on(&mut rt, "sheet-pivot-ask-months");
    press_on(&mut rt, "sheet-pivot-ask-days");
    type_into(&mut rt, "by", "7");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(shown(&rt, "F2"), "1/5/2024 - 1/11/2024");
}

#[test]
fn a_field_is_sorted_by_one_column() {
    let mut rt = wide(with_pivot(json!({"rows": ["Region"], "columns": ["Item"]})));
    click(&mut rt, "F3");
    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Sort by one column…");
    answer(&mut rt, "in-1", "Tea");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(column(&rt, &["F3", "F4", "F5"]), ["South", "North", "East"]);
    assert_eq!(column(&rt, &["H3", "H4", "H5"]), ["20", "10", "7"]);
}

#[test]
fn values_are_compared_with_one_item() {
    let mut rt = wide(with_pivot(json!({"rows": ["Region"]})));
    click(&mut rt, "G2");
    press_on(&mut rt, "sheet-pivot-values-0");
    pick(&mut rt, "Show as");
    pick(&mut rt, "Choose what to compare with…");
    answer(&mut rt, "show_as", "% of another item");
    answer(&mut rt, "base_item", "South");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(pivot(&rt).data[0].show_as, ShowAs::PercentOf);
    assert_eq!(
        column(&rt, &["G2", "G3", "G4"]),
        ["28.00%", "160.00%", "100.00%"]
    );
}

#[test]
fn calculations_are_added_changed_and_removed() {
    let mut rt = wide(with_pivot(json!({"rows": ["Region"]})));
    click(&mut rt, "F2");
    press_on(&mut rt, "sheet-pivot-more");
    pick(&mut rt, "Calculated field…");
    // Typing goes to the name at once.
    write_text(&mut rt, "Bonus");
    type_into(&mut rt, "formula", "=Sales*10%");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(error(&rt), "");
    assert_eq!(column(&rt, &["H1", "H3"]), ["Sum of Bonus", "4"]);
    press_on(&mut rt, "sheet-pivot-more");
    pick(&mut rt, "Calculated field…");
    answer(&mut rt, "which", "Bonus");
    assert!(says(&rt, "=Sales*10%") && !has(&rt, "sheet-pivot-ask-name"));
    type_into(&mut rt, "formula", "=Sales*20%");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(shown(&rt, "H3"), "8");
    press_on(&mut rt, "sheet-pivot-more");
    pick(&mut rt, "Calculated field…");
    answer(&mut rt, "which", "Bonus");
    press_on(&mut rt, "sheet-pivot-remove");
    assert_eq!(shown(&rt, "H3"), "");

    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Calculated item…");
    write_text(&mut rt, "Coast");
    type_into(&mut rt, "formula", "=North+East");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(error(&rt), "");
    assert_eq!(column(&rt, &["F2", "G2", "G6"]), ["Coast", "47", "119"]);
}
