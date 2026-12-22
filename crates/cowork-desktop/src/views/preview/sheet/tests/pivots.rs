//! The panel of a pivot table, used the way a person uses it.

use cowork_office::sheets::pivot::{Function, Pivot, ShowAs};
use rune::{Cx, El, Runtime, el};

use super::*;
use crate::theme;

/// The editor with its menus, as the window shows them.
pub(super) fn window(state: &AppState, cx: &mut Cx<AppState>) -> El {
    let (kit, tokens) = theme::build_kit(false, false, false);
    let mut layer = vec![render_preview_root(state, cx)];
    push_menus(state, &kit, &tokens, &mut layer);
    el().w_full().h_full().children(layer)
}

pub(super) fn open_window(state: AppState, size: (f32, f32)) -> Rt {
    let mut rt = Runtime::new(state, window, size, rune::Env::new(true, 1.0));
    settle(&mut rt);
    settle(&mut rt);
    rt
}

pub(super) fn sales() -> AppState {
    let blank = blank_xlsx(&["Data".to_owned(), "Other".to_owned()]).unwrap();
    let ops = json!([{"op": "set", "range": "Data!A1", "values": [
        ["Region", "Item", "Year", "Sales"],
        ["North", "Tea", 2024, 10],
        ["South", "Tea", 2024, 20],
        ["North", "Coffee", 2025, 30],
        ["South", "Coffee", 2025, 5],
        ["East", "Tea", 2025, 7],
    ]}]);
    let file = edit_file(&blank, "a.xlsx", "a.xlsx", &parse_ops(&ops).unwrap(), None).unwrap();
    super::state("book.xlsx", file.bytes)
}

/// The sales with a pivot table of them from F1 on.
pub(super) fn with_pivot(more: Value) -> AppState {
    let mut op = json!({"op": "create_pivot", "source": "Data!A1:D6", "at": "Data!F1",
        "name": "Sums", "rows": ["Region", "Item"], "values": ["Sales"]});
    op.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    let state = sales();
    let bytes = view(&state).unwrap().file.bytes();
    let ops = parse_ops(&json!([op])).unwrap();
    let file = edit_file(bytes, "a.xlsx", "a.xlsx", &ops, None).unwrap();
    super::state("book.xlsx", file.bytes)
}

pub(super) fn wide(state: AppState) -> Rt {
    open_window(state, (1100.0, 900.0))
}

pub(super) fn pivot(rt: &Rt) -> &Pivot {
    sheet(rt).pivot().expect("a pivot table in use")
}

/// Chooses a row of the open menu.
pub(super) fn pick(rt: &mut Rt, label: &str) {
    // A long menu scrolls to the row first.
    let rows = rt.elements();
    let own = rows
        .iter()
        .find(|e| e.role.starts_with("menuitem") && e.label.as_deref() == Some(label));
    if let (Some(own), Some(([x, y, w, h], _))) = (own, rt.presented("list")) {
        let middle = own.rect[1] + own.rect[3] / 2.0;
        if middle > y + h {
            rt.wheel(x + w / 2.0, y + h / 2.0, y + h / 2.0 - middle);
            settle(rt);
        }
    }
    let rows = rt.elements();
    let row = rows
        .iter()
        .find(|e| e.role.starts_with("menuitem") && e.label.as_deref() == Some(label));
    let labels = || rows.iter().filter(|e| e.role.starts_with("menuitem"));
    let [x, y, w, h] = row
        .unwrap_or_else(|| {
            let known: Vec<_> = labels().filter_map(|e| e.label.clone()).collect();
            panic!("no {label} in {known:?}")
        })
        .rect;
    let at = (x + w / 2.0, y + h / 2.0);
    drag(rt, at, at);
}

pub(super) fn says(rt: &Rt, words: &str) -> bool {
    let has = |text: &Option<String>| text.as_deref().is_some_and(|t| t.contains(words));
    rt.elements().iter().any(|e| has(&e.text))
}

pub(super) fn has(rt: &Rt, key: &str) -> bool {
    rt.presented(key).is_some()
}

#[test]
fn a_new_pivot_table_goes_on_a_sheet_of_its_own_and_takes_fields() {
    let mut rt = wide(sales());
    click(&mut rt, "B3");
    press_on(&mut rt, "sheet-pivot");
    // The filled cells around the chosen one are the data.
    assert!(says(&rt, "Data!A1:D6"));
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(sheet(&rt).sheet().name, "Pivot1");
    assert_eq!(
        (chosen(&rt).as_str(), sheet(&rt).error.as_ref()),
        ("A3", None)
    );
    assert!(pivot(&rt).is_empty());

    press_on(&mut rt, "sheet-pivot-add-rows");
    pick(&mut rt, "Region");
    press_on(&mut rt, "sheet-pivot-add-values");
    pick(&mut rt, "Sales");
    let column = ["A3", "A4", "A5", "A6", "A7"].map(|cell| shown(&rt, cell));
    assert_eq!(
        column,
        ["Row Labels", "East", "North", "South", "Grand Total"]
    );
    let sums = ["B3", "B4", "B5", "B6", "B7"].map(|cell| shown(&rt, cell));
    assert_eq!(sums, ["Sum of Sales", "7", "40", "25", "72"]);

    // Every step can be undone, down to a workbook without the sheet.
    for _ in 0..3 {
        key(&mut rt, Key::Command('z'), CMD);
    }
    assert_eq!(sheet(&rt).book.sheets.len(), 2);
    assert_eq!((chosen(&rt).as_str(), sheet(&rt).undo.len()), ("B3", 0));
}

#[test]
fn a_new_pivot_table_starts_at_the_chosen_cell_of_any_sheet() {
    let mut rt = wide(sales());
    choose(&mut rt, "A1:D4");
    press_on(&mut rt, "sheet-pivot");
    assert!(says(&rt, "Data!A1:D4"));
    let choice = rt.elements();
    let choice = choice
        .iter()
        .find(|e| e.label.as_deref() == Some("Chosen cell"));
    let [x, y, w, h] = choice.unwrap().rect;
    let at = (x + w / 2.0, y + h / 2.0);
    drag(&mut rt, at, at);
    rt.update(|s, _| view_mut(s).unwrap().show_sheet(1));
    settle(&mut rt);
    click(&mut rt, "B2");
    assert!(says(&rt, "It starts at Other!B2"));
    press_on(&mut rt, "sheet-pivot-submit");
    let v = sheet(&rt);
    assert_eq!((v.sheet().name.as_str(), v.error.as_ref()), ("Other", None));
    assert_eq!(chosen(&rt), "B2");
    assert!(pivot(&rt).is_empty());
}

#[test]
fn fields_are_moved_sorted_and_taken_out_from_their_menus() {
    let mut rt = wide(with_pivot(json!({})));
    click(&mut rt, "G4");
    assert_eq!(names_in(&rt), ["Region", "Item"]);

    press_on(&mut rt, "sheet-pivot-rows-1");
    pick(&mut rt, "Move up");
    assert_eq!(names_in(&rt), ["Item", "Region"]);
    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Move to columns");
    assert_eq!(names_in(&rt), ["Region"]);
    assert_eq!(
        (shown(&rt, "G2"), shown(&rt, "H2")),
        ("Coffee".into(), "Tea".into())
    );

    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Sum of Sales, largest first");
    assert_eq!(
        ["F3", "F4", "F5"].map(|c| shown(&rt, c)),
        ["North", "South", "East"]
    );

    press_on(&mut rt, "sheet-pivot-columns-0");
    pick(&mut rt, "Remove");
    assert!(pivot(&rt).columns.is_empty());
    assert_eq!(shown(&rt, "G2"), "40");
}

pub(super) fn names_in(rt: &Rt) -> Vec<String> {
    use cowork_office::sheets::pivot::Axis;
    let own = pivot(rt);
    let name = |axis: &Axis| match axis {
        Axis::Field(field) => own.field_name(*field).to_string(),
        Axis::Values => "Values".into(),
    };
    own.rows.iter().map(name).collect()
}

#[test]
fn a_value_changes_its_function_and_what_it_is_compared_with() {
    let mut rt = wide(with_pivot(json!({"rows": ["Region"],
        "values": [{"field": "Sales", "number_format": "$0.00"}],
        "fields": {"Region": {"sort": "descending", "sort_by": "Sum of Sales"}}})));
    click(&mut rt, "G2");
    press_on(&mut rt, "sheet-pivot-values-0");
    pick(&mut rt, "Summarize by");
    pick(&mut rt, "Average");
    let own = &pivot(&rt).data[0];
    assert_eq!(
        (&*own.name, own.function),
        ("Average of Sales", Function::Average)
    );
    // The format and the order that people chose go on with the new function.
    assert_eq!(
        (shown(&rt, "F2"), shown(&rt, "G2")),
        ("North".into(), "$20.00".into())
    );
    assert_eq!(shown(&rt, "F4"), "East");

    press_on(&mut rt, "sheet-pivot-values-0");
    pick(&mut rt, "Show as");
    pick(&mut rt, "Running total");
    assert_eq!(pivot(&rt).data[0].show_as, ShowAs::RunningTotal);
    assert_eq!(
        ["G2", "G3", "G4"].map(|c| shown(&rt, c)),
        ["$20.00", "$32.50", "$39.50"]
    );

    press_on(&mut rt, "sheet-pivot-add-values");
    pick(&mut rt, "Item");
    assert_eq!(&*pivot(&rt).data[1].name, "Count of Item");
    // The names of two values have a place of their own, which can be moved.
    press_on(&mut rt, "sheet-pivot-columns-0");
    pick(&mut rt, "Move to rows");
    assert_eq!(names_in(&rt), ["Region", "Values"]);
}

#[test]
fn items_are_searched_and_filtered() {
    let mut rt = wide(with_pivot(json!({"rows": ["Region"], "filters": ["Item"]})));
    click(&mut rt, "F4");
    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Choose items…");
    // Typing goes to the search at once.
    write_text(&mut rt, "ort");
    assert!(has(&rt, "sheet-pivot-item-1") && !has(&rt, "sheet-pivot-item-0"));
    press_on(&mut rt, "sheet-pivot-item-1");
    press_on(&mut rt, "sheet-pivot-apply");
    assert_eq!(
        ["F4", "F5", "F6"].map(|c| shown(&rt, c)),
        ["East", "South", "Grand Total"]
    );
    assert!(says(&rt, "Region (filtered)"));

    press_on(&mut rt, "sheet-pivot-filters-0");
    pick(&mut rt, "Choose items…");
    press_on(&mut rt, "sheet-pivot-none");
    // Nothing would be left, so this cannot be applied.
    press_on(&mut rt, "sheet-pivot-apply");
    assert_eq!(shown(&rt, "G1"), "(All)");
    press_on(&mut rt, "sheet-pivot-item-1");
    press_on(&mut rt, "sheet-pivot-apply");
    assert_eq!(
        (shown(&rt, "G1"), shown(&rt, "G5")),
        ("Tea".into(), "20".into())
    );

    // The list knows what is hidden, and Escape changes nothing.
    press_on(&mut rt, "sheet-pivot-filters-0");
    pick(&mut rt, "Choose items…");
    let steps = sheet(&rt).undo.len();
    press_on(&mut rt, "sheet-pivot-all");
    press_on(&mut rt, "sheet-pivot-search");
    key(&mut rt, Key::Escape, NONE);
    assert!(!has(&rt, "sheet-pivot-items") && has(&rt, "sheet-pivot-rows-0"));
    assert_eq!(
        (sheet(&rt).undo.len(), shown(&rt, "G1")),
        (steps, "Tea".into())
    );
}

#[test]
fn typing_into_a_pivot_table_is_refused_with_the_reason() {
    let mut rt = wide(with_pivot(json!({})));
    click(&mut rt, "G2");
    write_text(&mut rt, "5");
    key(&mut rt, Key::Enter, NONE);
    let error = sheet(&rt).error.clone().unwrap_or_default();
    assert!(error.contains("pivot table \"Sums\""), "{error}");
    assert_eq!(sheet(&rt).input.text, "5");
    key(&mut rt, Key::Escape, NONE);
    assert_eq!((shown(&rt, "G2"), sheet(&rt).undo.len()), ("7".into(), 0));
}

#[test]
fn cells_in_the_way_are_replaced_only_when_the_person_says_so() {
    let mut rt = wide(with_pivot(json!({"rows": ["Region"]})));
    edit(
        &mut rt,
        json!({"op": "set", "range": "Data!H2", "value": "keep"}),
    );
    click(&mut rt, "F2");
    press_on(&mut rt, "sheet-pivot-add-columns");
    pick(&mut rt, "Year");
    assert_eq!(shown(&rt, "H2"), "keep");
    assert!(pivot(&rt).columns.is_empty());
    assert!(says(&rt, "or replace them") && !says(&rt, "overwrite"));
    press_on(&mut rt, "sheet-replace");
    assert_eq!(
        (shown(&rt, "H2"), sheet(&rt).error.as_ref()),
        ("2025".into(), None)
    );
    key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(shown(&rt, "H2"), "keep");
}

#[test]
fn new_data_shows_after_a_refresh_and_the_pivot_table_can_be_deleted() {
    let mut rt = wide(with_pivot(json!({"rows": ["Region"]})));
    edit(
        &mut rt,
        json!({"op": "set", "range": "Data!D2", "value": 1000}),
    );
    assert_eq!(shown(&rt, "G3"), "40");
    click(&mut rt, "G3");
    press_on(&mut rt, "sheet-pivot-refresh");
    assert_eq!(shown(&rt, "G3"), "1030");
    // The keyboard still belongs to the cells.
    key(&mut rt, Key::Down, NONE);
    assert_eq!(chosen(&rt), "G4");
    press_on(&mut rt, "sheet-pivot-more");
    pick(&mut rt, "Delete pivot table");
    assert!(sheet(&rt).sheet().pivots.is_empty() && !has(&rt, "sheet-pivot-panel"));
    assert_eq!(shown(&rt, "G3"), "");
    key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(shown(&rt, "G3"), "1030");
    assert!(has(&rt, "sheet-pivot-panel"));
}

#[test]
fn the_panel_stays_when_the_pivot_table_shrinks_away_from_the_chosen_cell() {
    let mut rt = wide(with_pivot(json!({})));
    click(&mut rt, "G9");
    press_on(&mut rt, "sheet-pivot-rows-1");
    pick(&mut rt, "Remove");
    assert_eq!(names_in(&rt), ["Region"]);
    assert_eq!(chosen(&rt), "F1");
}

#[test]
fn the_panel_comes_after_the_click_and_leaves_the_chosen_cell_in_view() {
    let mut rt = open_window(with_pivot(json!({"columns": ["Year"]})), (760.0, 480.0));
    let before = seen(&rt, "spreadsheet-grid");
    let at = place(&rt, "H3");
    assert!(
        at.0 > before[0] + before[2] - 252.0,
        "the panel would cover the cell"
    );
    rt.pointer_move(at.0, at.1);
    rt.pointer_down(at.0, at.1);
    settle(&mut rt);
    // While the button is down nothing moves under the pointer.
    assert_eq!(seen(&rt, "spreadsheet-grid"), before);
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0);
    rt.frame(1.0);
    let grid = seen(&rt, "spreadsheet-grid");
    assert!(grid[2] < before[2] - 200.0);
    let cell = seen(&rt, "sheet-active-cell");
    assert!(cell[0] >= grid[0] && cell[0] + cell[2] <= grid[0] + grid[2] + 1.0);
    assert_eq!(chosen(&rt), "H3");
}

#[test]
fn the_panel_goes_below_the_cells_in_a_narrow_window_and_can_be_hidden() {
    let mut rt = open_window(with_pivot(json!({})), (560.0, 640.0));
    choose(&mut rt, "F2");
    rt.frame(1.0);
    let (grid, panel) = (
        seen(&rt, "spreadsheet-grid"),
        seen(&rt, "sheet-pivot-panel"),
    );
    assert!(
        panel[1] >= grid[1] + grid[3] && panel[2] == grid[2],
        "{grid:?} {panel:?}"
    );
    press_on(&mut rt, "sheet-pivot-close");
    assert!(!has(&rt, "sheet-pivot-panel"));
    choose(&mut rt, "F3");
    assert!(!has(&rt, "sheet-pivot-panel"));
    let at = place(&rt, "F3");
    rt.secondary_down(at.0, at.1);
    rt.secondary_up(at.0, at.1);
    settle(&mut rt);
    pick(&mut rt, "Show pivot table fields");
    assert!(has(&rt, "sheet-pivot-panel"));
}

#[test]
fn a_file_that_can_only_be_read_shows_the_fields_without_buttons() {
    let mut state = with_pivot(json!({}));
    view_mut(&mut state).unwrap().can_edit = false;
    let mut rt = wide(state);
    click(&mut rt, "F2");
    assert!(has(&rt, "sheet-pivot-rows-0"));
    let changes = [
        "sheet-pivot-add-rows",
        "sheet-pivot-refresh",
        "sheet-pivot-more",
    ];
    assert!(!changes.iter().any(|key| has(&rt, key)));
    press_on(&mut rt, "sheet-pivot-rows-0");
    assert_eq!(sheet(&rt).menu, None);
}

#[test]
fn the_source_and_the_groups_can_be_changed() {
    let mut rt = wide(with_pivot(json!({"rows": ["Region"]})));
    click(&mut rt, "G2");
    press_on(&mut rt, "sheet-pivot-more");
    pick(&mut rt, "Change data…");
    write_text(&mut rt, "Data!A1:D3");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(
        (shown(&rt, "F2"), shown(&rt, "F4")),
        ("North".into(), "Grand Total".into())
    );
    assert!(!has(&rt, "sheet-pivot-source"));

    press_on(&mut rt, "sheet-pivot-add-rows");
    pick(&mut rt, "Sales");
    press_on(&mut rt, "sheet-pivot-rows-1");
    pick(&mut rt, "Group");
    pick(&mut rt, "Steps of 5");
    assert_eq!(shown(&rt, "F3"), "10-14");
}
