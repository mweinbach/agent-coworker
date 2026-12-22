//! Slicers and timelines on the grid, used the way a person uses them.

use cowork_office::sheets::slicers::{Face, Level, Slicer, Targets};

use rune::{PhysicalInput, WheelEvent};

use super::pivots::{has, pick, sales, says, wide, with_pivot};
use super::*;

fn edited(state: &AppState, ops: Value) -> AppState {
    let bytes = view(state).unwrap().file.bytes();
    let file = edit_file(bytes, "a.xlsx", "a.xlsx", &parse_ops(&ops).unwrap(), None).unwrap();
    super::state("book.xlsx", file.bytes)
}

/// The sales by item from F1 on, with a slicer for the region from J1 on.
fn with_slicer() -> AppState {
    let state = with_pivot(json!({"rows": ["Item"]}));
    let add = json!([{"op": "add_slicer", "pivot": "Sums", "field": "Region", "at": "J1"}]);
    edited(&state, add)
}

fn slicer(rt: &Rt) -> &Slicer {
    sheet(rt).slicer(0).expect("a slicer")
}

fn chosen_items(rt: &Rt) -> Vec<String> {
    let Face::Buttons(own) = &slicer(rt).face else {
        panic!("it has buttons");
    };
    let chosen = own.items.iter().filter(|i| i.chosen);
    chosen.map(|i| i.text.clone()).collect()
}

fn sums(rt: &Rt) -> Vec<String> {
    let cells = ["F2", "G2", "F3", "G3", "F4", "G4"];
    cells.iter().map(|c| shown(rt, c)).collect()
}

fn item(at: usize) -> String {
    format!("sheet-slicer-0-item-{at}-0")
}

fn part(name: &str) -> String {
    format!("sheet-slicer-0-{name}-0")
}

fn middle(rt: &Rt, key: &str) -> (f32, f32) {
    let ([x, y, w, h], _) = rt.presented(key).unwrap_or_else(|| panic!("no {key}"));
    (x + w / 2.0, y + h / 2.0)
}

fn press_with(rt: &mut Rt, key: &str, mods: Mods) {
    let at = middle(rt, key);
    rt.pointer_move(at.0, at.1);
    rt.physical_input(PhysicalInput::Modifiers(mods));
    rt.pointer_down(at.0, at.1);
    rt.pointer_up(at.0, at.1);
    rt.physical_input(PhysicalInput::Modifiers(NONE));
    settle(rt);
}

/// Turns the wheel over a place.
fn roll(rt: &mut Rt, at: (f32, f32), dy: f32) {
    let mut turn = WheelEvent::new(0.0, dy);
    (turn.x, turn.y) = at;
    rt.wheel_event(turn);
    settle(rt);
}

#[test]
fn a_click_on_a_slicer_filters_the_pivot_table() {
    let mut rt = wide(with_slicer());
    assert_eq!(
        sums(&rt),
        ["Coffee", "35", "Tea", "37", "Grand Total", "72"]
    );
    // East, North, South.
    press_on(&mut rt, &item(1));
    assert_eq!(chosen_items(&rt), ["North"]);
    assert_eq!(
        sums(&rt),
        ["Coffee", "30", "Tea", "10", "Grand Total", "40"]
    );
    // The box is not chosen, and one step takes it back.
    assert!(sheet(&rt).picked.is_none());
    press_with(&mut rt, &item(2), CMD);
    assert_eq!(chosen_items(&rt), ["North", "South"]);
    press_on(&mut rt, &item(0));
    press_with(&mut rt, &item(1), SHIFT);
    assert_eq!(chosen_items(&rt), ["East", "North"]);
    press_on(&mut rt, &part("clear"));
    assert_eq!(chosen_items(&rt).len(), 3);
    assert!(!has(&rt, &part("clear")));
    key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(chosen_items(&rt), ["East", "North"]);
}

#[test]
fn undo_goes_on_after_the_slicer_with_the_keys_is_gone() {
    let mut rt = wide(with_pivot(json!({"rows": ["Item"]})));
    click(&mut rt, "A2");
    let before = shown(&rt, "A2");
    write_text(&mut rt, "West");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(shown(&rt, "A2"), "West");
    click(&mut rt, "F2");
    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Add slicer");
    press_on(&mut rt, &item(0));
    assert_eq!(chosen_items(&rt), ["Coffee"]);
    for _ in 0..2 {
        key(&mut rt, Key::Command('z'), CMD);
    }
    assert!(sheet(&rt).slicer(0).is_none());
    key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(shown(&rt, "A2"), before);
    for _ in 0..3 {
        key(&mut rt, Key::Command('z'), CMD | SHIFT);
    }
    assert_eq!(chosen_items(&rt), ["Coffee"]);
}

#[test]
fn several_items_can_be_chosen_without_the_keyboard() {
    let mut rt = wide(with_slicer());
    press_on(&mut rt, &part("several"));
    press_on(&mut rt, &item(0));
    assert_eq!(chosen_items(&rt), ["North", "South"]);
    press_on(&mut rt, &item(2));
    assert_eq!(chosen_items(&rt), ["North"]);
    press_on(&mut rt, &part("several"));
    press_on(&mut rt, &item(2));
    assert_eq!(chosen_items(&rt), ["South"]);
}

#[test]
fn a_box_is_moved_by_its_caption_and_named_in_its_card() {
    let mut rt = wide(with_slicer());
    let ([x, y, ..], _) = rt.presented("sheet-drawing-0-0").unwrap();
    drag(&mut rt, (x + 20.0, y + 8.0), (x + 60.0, y + 98.0));
    assert!(sheet(&rt).picked.is_some());
    let ([new_x, new_y, ..], _) = rt.presented("sheet-drawing-0-0").unwrap();
    assert!((new_x - x - 40.0).abs() < 1.5 && (new_y - y - 90.0).abs() < 1.5);

    press_on(&mut rt, "sheet-chart-title");
    key(&mut rt, Key::Command('a'), CMD);
    write_text(&mut rt, "Where");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(slicer(&rt).caption, "Where");
    press_on(&mut rt, "sheet-slicer-columns");
    pick(&mut rt, "2");
    let Face::Buttons(own) = &slicer(&rt).face else {
        panic!("it has buttons");
    };
    assert_eq!(own.columns, 2);
    // Two buttons stand next to each other now.
    assert!((middle(&rt, &item(0)).1 - middle(&rt, &item(1)).1).abs() < 0.5);
    press_on(&mut rt, "sheet-slicer-style");
    press_on(&mut rt, "SlicerStyleDark4");
    assert_eq!(slicer(&rt).style.as_deref(), Some("SlicerStyleDark4"));
    press_on(&mut rt, "sheet-drawing-delete");
    assert!(sheet(&rt).slicer(0).is_none());
}

#[test]
fn slicers_and_timelines_are_added_from_the_menus() {
    let mut rt = wide(with_pivot(json!({"rows": ["Item"]})));
    click(&mut rt, "F2");
    press_on(&mut rt, "sheet-pivot-rows-0");
    pick(&mut rt, "Add slicer");
    assert_eq!(slicer(&rt).name, "Item");
    assert!(sheet(&rt).picked.is_some());
    // A second pivot table of the same data can be connected.
    let more = json!([{"op": "create_pivot", "source": "Data!A1:D6", "at": "Data!F12", "name": "More",
        "rows": ["Region"], "values": ["Sales"]}]);
    let mut rt = wide(edited(&rt.state, more));
    let ([x, y, ..], _) = rt.presented("sheet-drawing-0-0").unwrap();
    drag(&mut rt, (x + 20.0, y + 8.0), (x + 20.0, y + 8.0));
    press_on(&mut rt, "sheet-slicer-pivots");
    pick(&mut rt, "More on Data");
    let Targets::Pivots(own) = &slicer(&rt).targets else {
        panic!("it filters pivot tables");
    };
    assert_eq!(own.len(), 2);
    press_on(&mut rt, &item(0));
    assert_eq!(
        ["F13", "G13", "F14", "G14"].map(|c| shown(&rt, c)),
        ["North", "30", "South", "5"]
    );
}

#[test]
fn a_long_slicer_scrolls_before_the_sheet_does() {
    let rows: Vec<Value> = (0..3000)
        .map(|n| json!([format!("Item {n:04}"), n]))
        .collect();
    let mut table = vec![json!(["Name", "Count"])];
    table.extend(rows);
    let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
    let ops = json!([
        {"op": "set", "range": "Data!A1", "values": table},
        {"op": "add_table", "range": "Data!A1:B3001", "name": "Stock"},
        {"op": "add_slicer", "table": "Stock", "field": "Name", "at": "D2"}
    ]);
    let file = edit_file(&blank, "a.xlsx", "a.xlsx", &parse_ops(&ops).unwrap(), None).unwrap();
    let mut rt = wide(state("book.xlsx", file.bytes));
    let drawn = |rt: &Rt| {
        let all = rt.elements();
        all.iter()
            .filter(|e| e.label.as_deref().is_some_and(|l| l.starts_with("Item 0")))
            .count()
    };
    // Only the buttons in view are made.
    assert!((5..12).contains(&drawn(&rt)), "{}", drawn(&rt));
    let at = middle(&rt, &item(2));
    roll(&mut rt, at, -400.0);
    assert!(!has(&rt, &item(0)));
    assert_eq!(sheet(&rt).scroll, [0.0, 0.0]);
    roll(&mut rt, at, 400.0);
    assert!(has(&rt, &item(0)));
    // The bar beside it goes to the end at once.
    let (bar, body) = (
        middle(&rt, &part("bar")),
        rt.presented(&part("body")).unwrap().0,
    );
    drag(&mut rt, bar, (bar.0, body[1] + body[3] + 50.0));
    assert!(has(&rt, &item(2999)));
    // The sheet scrolls on where the list ends.
    roll(&mut rt, at, -100.0);
    assert!(sheet(&rt).scroll[1] > 50.0);
}

fn with_timeline() -> AppState {
    let state = with_pivot(json!({"rows": ["Item"]}));
    let days = [
        "2024-01-05",
        "2024-02-10",
        "2024-02-20",
        "2024-06-01",
        "2024-07-09",
    ];
    let days: Vec<Value> = days.iter().map(|day| json!([day])).collect();
    edited(
        &state,
        json!([
            {"op": "set", "range": "Data!C1", "value": "Day"},
            {"op": "set", "range": "Data!C2", "values": days, "as_typed": true},
            {"op": "refresh_pivot"},
            {"op": "add_slicer", "pivot": "Sums", "field": "Day", "timeline": true, "at": "F8"}
        ]),
    )
}

#[test]
fn a_timeline_takes_a_drag_over_months() {
    let mut rt = wide(with_timeline());
    let (from, to) = (middle(&rt, &item(1)), middle(&rt, &item(5)));
    drag(&mut rt, from, to);
    assert!(says(&rt, "Feb"), "the chosen days are named");
    assert_eq!(
        sums(&rt),
        ["Coffee", "35", "Tea", "20", "Grand Total", "55"]
    );
    press_on(&mut rt, &item(0));
    assert_eq!(sums(&rt)[..4], ["Tea", "10", "Grand Total", "10"]);
    press_with(&mut rt, &item(1), SHIFT);
    assert_eq!(sums(&rt)[5], "60");
    press_on(&mut rt, &part("level"));
    pick(&mut rt, "Quarters");
    let Face::Timeline(own) = &slicer(&rt).face else {
        panic!("it is a timeline");
    };
    assert_eq!((own.level, own.periods().len()), (Level::Quarters, 4));
    press_on(&mut rt, &part("clear"));
    assert_eq!(sums(&rt)[5], "72");
}

#[test]
fn a_column_of_a_table_gets_a_slicer_that_works_with_the_keyboard() {
    let state = edited(
        &sales(),
        json!([{"op": "add_table", "range": "Data!A1:D6", "name": "Sold"}]),
    );
    let mut rt = wide(state);
    click(&mut rt, "B3");
    let at = place(&rt, "B3");
    rt.secondary_down(at.0, at.1);
    rt.secondary_up(at.0, at.1);
    settle(&mut rt);
    pick(&mut rt, "Add slicer for Item");
    assert_eq!(slicer(&rt).targets, Targets::Table("Sold".into()));
    press_on(&mut rt, &item(0));
    assert_eq!(chosen_items(&rt), ["Coffee"]);
    let is_hidden = |row: u32| sheet(&rt).sheet().rows.get(row).is_some_and(|r| r.hidden);
    assert!(is_hidden(1) && !is_hidden(3));
    key(&mut rt, Key::Down, NONE);
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(chosen_items(&rt), ["Tea"]);
    // Undo works from there too.
    key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(chosen_items(&rt), ["Coffee"]);
}

#[test]
fn a_file_that_can_only_be_read_shows_its_slicers() {
    let mut state = with_slicer();
    let preview = state.active_file_preview.as_mut().unwrap();
    preview.spreadsheet.as_mut().unwrap().is_read_only = true;
    state.preview_ui.sheet = None;
    state.sync_preview_ui();
    let mut rt = wide(state);
    assert!(has(&rt, &item(0)) && !has(&rt, &part("several")));
    press_on(&mut rt, &item(0));
    assert_eq!(chosen_items(&rt).len(), 3);
}
