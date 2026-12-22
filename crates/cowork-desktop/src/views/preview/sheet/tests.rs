use std::path::Path;

use cowork_office::sheets::{model::Area, write::blank_xlsx};
use rune::{Key, KeyEvent, Mods, Runtime};
use serde_json::{Value, json};

use super::*;
use crate::state::WorkspaceRecord;
use crate::views::preview::tests::render_preview_root;

type Rt = Runtime<AppState>;

const NONE: Mods = Mods {
    shift: false,
    cmd: false,
    alt: false,
    ctrl: false,
    logo: false,
};
const SHIFT: Mods = Mods {
    shift: true,
    ..NONE
};
const CMD: Mods = Mods { cmd: true, ..NONE };

fn state(name: &str, bytes: Vec<u8>) -> AppState {
    let mut data = read_spreadsheet(Path::new(name), bytes, false).unwrap();
    data.file_version = Some(json!("v0"));
    let mut state = AppState {
        scene_mode: true,
        active_workspace_id: Some("ws".into()),
        workspaces: vec![WorkspaceRecord {
            id: "ws".into(),
            path: "/ws".into(),
            ..Default::default()
        }],
        active_file_preview: Some(FilePreviewState {
            workspace_id: "ws".into(),
            path: format!("/ws/{name}"),
            spreadsheet: Some(data),
            ..Default::default()
        }),
        ..Default::default()
    };
    state.sync_preview_ui();
    state
}

fn runtime(state: AppState) -> Rt {
    let mut rt = Runtime::new(
        state,
        render_preview_root,
        (760.0, 480.0),
        rune::Env::new(true, 1.0),
    );
    settle(&mut rt);
    settle(&mut rt);
    rt
}

/// A workbook with one sheet called Data that has these values from A1 on.
fn workbook(values: Value) -> Rt {
    let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
    let ops = json!([{"op": "set", "range": "Data!A1", "values": values}]);
    let file = edit_file(&blank, "a.xlsx", "a.xlsx", &parse_ops(&ops).unwrap(), None).unwrap();
    runtime(state("book.xlsx", file.bytes))
}

fn settle(rt: &mut Rt) {
    rt.update(|s, tx| {
        poll(s, tx);
    });
    // Long enough for the panes to come to rest.
    rt.frame(1.0);
}

fn key(rt: &mut Rt, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    settle(rt);
}

fn write_text(rt: &mut Rt, text: &str) {
    for c in text.chars() {
        key(rt, Key::Text(c.to_string()), NONE);
    }
}

fn place(rt: &Rt, cell: &str) -> (f32, f32) {
    let [x, y, ..] = rt.presented("spreadsheet-grid").unwrap().0;
    let (cx, cy) = grid::cell_center(&rt.state, cell);
    (x + cx, y + cy)
}

fn drag(rt: &mut Rt, from: (f32, f32), to: (f32, f32)) {
    rt.pointer_move(from.0, from.1);
    rt.pointer_down(from.0, from.1);
    settle(rt);
    if from != to {
        rt.pointer_move(to.0, to.1);
        settle(rt);
    }
    rt.pointer_up(to.0, to.1);
    settle(rt);
}

fn click(rt: &mut Rt, cell: &str) {
    let at = place(rt, cell);
    drag(rt, at, at);
}

fn sheet(rt: &Rt) -> &SheetView {
    view(&rt.state).unwrap()
}

fn chosen(rt: &Rt) -> String {
    sheet(rt).area().to_string()
}

fn input(rt: &Rt, cell: &str) -> String {
    let area = Area::parse(cell).unwrap();
    sheet(rt).content((area.top, area.left))
}

fn shown(rt: &Rt, cell: &str) -> String {
    let (area, v) = (Area::parse(cell).unwrap(), sheet(rt));
    let cell = v.sheet().cell(area.top, area.left);
    cell.map_or(String::new(), |c| v.book.shown(c).text)
}

fn answer(rt: &mut Rt, result: Result<Value, &str>) {
    let id = sheet(rt).pending.expect("a request on its way");
    let result = result.map_err(str::to_owned);
    rt.update(move |s, _| {
        let result = result.as_ref().map_err(String::as_str);
        assert!(s.handle_spreadsheet_response("ws", id, PATCH, result));
    });
    settle(rt);
}

fn saved(rt: &mut Rt, version: &str) {
    answer(rt, Ok(json!({"ok": true, "version": version})));
}

#[test]
fn typing_changes_cells_and_each_save_builds_on_the_last_one() {
    let mut rt = workbook(json!([
        ["Item", "Cost"],
        ["Rent", 1200],
        ["Total", "=SUM(B2:B2)"]
    ]));
    click(&mut rt, "B2");
    assert_eq!(sheet(&rt).input.selected(), "1200");
    write_text(&mut rt, "$1,500");
    assert_eq!(sheet(&rt).mode, Mode::Enter);
    assert!(rt.find("sheet-typed").is_some());
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(
        (input(&rt, "B2").as_str(), shown(&rt, "B3").as_str()),
        ("1500", "1500")
    );
    assert_eq!(chosen(&rt), "B3");
    assert_eq!(sheet(&rt).in_flight.len(), 1);
    assert_eq!(sheet(&rt).in_flight[0]["operation"]["range"], "Data!B2");

    // More changes wait for the first request, whose answer names the version they build on.
    key(&mut rt, Key::Up, NONE);
    key(&mut rt, Key::Delete, NONE);
    assert_eq!(sheet(&rt).unsent.len(), 1);
    assert!(!rt.state.can_leave_sheet());
    saved(&mut rt, "v1");
    assert_eq!(sheet(&rt).in_flight[0]["operation"]["op"], "clear");
    assert_eq!(sheet(&rt).version, Some(json!("v1")));
    assert!(rt.state.is_own_sheet_version(Some(&json!("v1"))));
    saved(&mut rt, "v2");
    assert!(!rt.state.sheet_has_edits() && rt.state.can_leave_sheet());
    assert_eq!(shown(&rt, "B3"), "0");
}

#[test]
fn undo_and_redo_bring_back_the_whole_file_and_the_chosen_cells() {
    let mut rt = workbook(json!([["a", "b"]]));
    let first = sheet(&rt).bytes.clone();
    click(&mut rt, "A1");
    write_text(&mut rt, "x");
    key(&mut rt, Key::Tab, NONE);
    saved(&mut rt, "v1");
    key(&mut rt, Key::Command('b'), CMD);
    assert!(sheet(&rt).style().font.bold);
    saved(&mut rt, "v2");
    key(&mut rt, Key::Command('z'), CMD);
    key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(
        (input(&rt, "A1").as_str(), chosen(&rt).as_str()),
        ("a", "A1")
    );
    assert_eq!(sheet(&rt).bytes, first);
    // The second step replaces everything that waits, because it has the whole file.
    saved(&mut rt, "v3");
    let sent = &sheet(&rt).in_flight;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["content"], json!(BASE64.encode(&first)));
    saved(&mut rt, "v4");
    key(&mut rt, Key::Command('y'), CMD);
    assert_eq!(input(&rt, "A1"), "x");
    assert_eq!((sheet(&rt).undo.len(), sheet(&rt).redo.len()), (1, 1));
}

#[test]
fn the_pointer_chooses_ranges_rows_and_columns_and_fills() {
    let mut rt = workbook(json!([[1, 10], [2, 20], [null, null]]));
    let (from, to) = (place(&rt, "B2"), place(&rt, "D5"));
    drag(&mut rt, from, to);
    assert_eq!(chosen(&rt), "B2:D5");
    assert_eq!(sheet(&rt).summary, "Sum: 20 · Average: 20 · Count: 1");
    let grid = rt.presented("spreadsheet-grid").unwrap().0;
    let column = (place(&rt, "B1").0, grid[1] + 5.0);
    drag(&mut rt, column, column);
    assert_eq!(chosen(&rt), "B:B");
    assert_eq!(sheet(&rt).summary, "Sum: 30 · Average: 15 · Count: 2");
    let row = (grid[0] + 5.0, place(&rt, "A2").1);
    drag(&mut rt, row, row);
    assert_eq!(chosen(&rt), "2:2");

    let (from, to) = (place(&rt, "A1"), place(&rt, "A2"));
    drag(&mut rt, from, to);
    let handle = rt.find("sheet-fill-handle").unwrap();
    let to = place(&rt, "A6");
    drag(&mut rt, handle, to);
    assert_eq!(chosen(&rt), "A1:A6");
    assert_eq!(input(&rt, "A6"), "6");
}

#[test]
fn keys_move_extend_and_stay_inside_the_chosen_cells() {
    let mut rt = workbook(json!([["a", "b", "c"], ["d", "e", "f"], ["g", "h", "i"]]));
    click(&mut rt, "A1");
    key(&mut rt, Key::Right, CMD);
    assert_eq!(chosen(&rt), "C1");
    key(&mut rt, Key::Down, Mods { shift: true, ..CMD });
    key(&mut rt, Key::Left, SHIFT);
    assert_eq!(chosen(&rt), "B1:C3");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!((chosen(&rt).as_str(), sheet(&rt).cursor), ("B1:C3", (1, 2)));
    // Typing goes to the cell in use, not to the first one.
    write_text(&mut rt, "new");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(
        (input(&rt, "C2").as_str(), input(&rt, "C1").as_str()),
        ("new", "c")
    );
    write_text(&mut rt, "all");
    key(&mut rt, Key::Enter, CMD);
    assert_eq!(
        (input(&rt, "B1").as_str(), input(&rt, "C3").as_str()),
        ("all", "all")
    );

    // A row entered with Tab goes on below its first cell.
    click(&mut rt, "A5");
    for text in ["1", "2"] {
        write_text(&mut rt, text);
        key(&mut rt, Key::Tab, NONE);
    }
    write_text(&mut rt, "3");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(
        (input(&rt, "C5").as_str(), chosen(&rt).as_str()),
        ("3", "A6")
    );

    // Arrow keys move the caret while a value is corrected, and Escape gives the change up.
    click(&mut rt, "A1");
    key(&mut rt, Key::Function(2), NONE);
    key(&mut rt, Key::Left, NONE);
    write_text(&mut rt, "z");
    assert_eq!(
        (sheet(&rt).input.text.as_str(), chosen(&rt).as_str()),
        ("za", "A1")
    );
    key(&mut rt, Key::Escape, NONE);
    assert_eq!(
        (input(&rt, "A1").as_str(), sheet(&rt).input.selected()),
        ("a", "a")
    );
}

#[test]
fn cells_paste_from_other_programs_and_copies_adjust_formulas() {
    let mut rt = workbook(json!([[1, "=A1*2"], [5, null]]));
    click(&mut rt, "D1");
    rt.paste("Name\tDate\r\n\"two\nlines\"\t2026-01-31\r\n".to_owned());
    settle(&mut rt);
    assert_eq!(chosen(&rt), "D1:E2");
    assert_eq!(
        (input(&rt, "D2").as_str(), input(&rt, "E2").as_str()),
        ("two\nlines", "2026-01-31")
    );

    let take = |rt: &mut Rt, cell: &str, is_cut: bool| {
        click(rt, cell);
        rt.update(move |s, tx| copy(s, is_cut, tx));
        settle(rt);
        view(&rt.state)
            .unwrap()
            .copied
            .as_ref()
            .unwrap()
            .text
            .clone()
    };
    let text = take(&mut rt, "B1", false);
    assert_eq!(text, "2");
    click(&mut rt, "B2");
    rt.paste(text);
    settle(&mut rt);
    assert_eq!(
        (input(&rt, "B2").as_str(), shown(&rt, "B2").as_str()),
        ("=A2*2", "10")
    );

    // A moved formula still names the same cells.
    let text = take(&mut rt, "B1", true);
    click(&mut rt, "C4");
    rt.paste(text);
    settle(&mut rt);
    assert_eq!(
        (input(&rt, "C4").as_str(), input(&rt, "B1").as_str()),
        ("=A1*2", "")
    );
}

#[test]
fn clicking_cells_puts_them_into_the_formula() {
    let mut rt = workbook(json!([[1, 2], [3, 4]]));
    click(&mut rt, "D1");
    write_text(&mut rt, "=SUM(");
    let (from, to) = (place(&rt, "A1"), place(&rt, "B2"));
    drag(&mut rt, from, to);
    assert_eq!(sheet(&rt).input.text, "=SUM(A1:B2");
    write_text(&mut rt, ")+");
    key(&mut rt, Key::Left, NONE);
    assert_eq!(sheet(&rt).input.text, "=SUM(A1:B2)+C1");
    click(&mut rt, "A2");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(
        (input(&rt, "D1").as_str(), shown(&rt, "D1").as_str()),
        ("=SUM(A1:B2)+A2", "13")
    );

    // A formula that cannot be read stays in the field with the reason.
    click(&mut rt, "D2");
    write_text(&mut rt, "=SUM((");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(
        (sheet(&rt).input.text.as_str(), chosen(&rt).as_str()),
        ("=SUM((", "D2")
    );
    assert!(sheet(&rt).error.is_some() && !rt.state.can_leave_sheet());
}

#[test]
fn a_refused_change_stays_here_until_it_is_saved_or_given_up() {
    let mut rt = workbook(json!([["a"]]));
    click(&mut rt, "A1");
    write_text(&mut rt, "mine");
    key(&mut rt, Key::Enter, NONE);
    answer(
        &mut rt,
        Ok(json!({"ok": false, "error": {"message": "The file changed."}})),
    );
    assert_eq!(sheet(&rt).error.as_deref(), Some("The file changed."));
    assert_eq!(input(&rt, "A1"), "mine");
    assert!(rt.state.sheet_has_edits() && !rt.state.can_leave_sheet());
    settle(&mut rt);
    let (x, y) = rt.find("sheet-retry").unwrap();
    drag(&mut rt, (x, y), (x, y));
    assert_eq!(sheet(&rt).in_flight.len(), 1);
    answer(&mut rt, Err("No connection"));

    // Loading the file again takes what is there now.
    let (x, y) = rt.find("sheet-reload").unwrap();
    drag(&mut rt, (x, y), (x, y));
    let other = workbook(json!([["theirs"]]));
    let bytes = sheet(&other).bytes.to_vec();
    rt.update(move |s, _| external(s, bytes, "v9"));
    settle(&mut rt);
    assert_eq!(
        (input(&rt, "A1").as_str(), &sheet(&rt).error),
        ("theirs", &None)
    );
    assert_eq!(sheet(&rt).version, Some(json!("v9")));
}

/// The file as it was read again after someone changed it.
fn external(s: &mut AppState, bytes: Vec<u8>, version: &str) {
    let mut data = read_spreadsheet(Path::new("book.xlsx"), bytes, false).unwrap();
    data.file_version = Some(json!(version));
    s.active_file_preview.as_mut().unwrap().spreadsheet = Some(data);
    s.sync_preview_ui();
}

#[test]
fn a_change_by_someone_else_is_shown_unless_something_is_being_typed() {
    let mut rt = workbook(json!([["a", "b"]]));
    click(&mut rt, "B1");
    let other = workbook(json!([["a", "agent"]]));
    let bytes = sheet(&other).bytes.to_vec();
    let again = bytes.clone();
    rt.update(move |s, _| external(s, bytes, "v1"));
    settle(&mut rt);
    assert_eq!(
        (input(&rt, "B1").as_str(), chosen(&rt).as_str()),
        ("agent", "B1")
    );

    write_text(&mut rt, "typed");
    rt.update(move |s, _| external(s, again, "v2"));
    settle(&mut rt);
    assert_eq!(sheet(&rt).input.text, "typed");
    assert!(sheet(&rt).error.is_some() && !rt.state.can_leave_sheet());
}

#[test]
fn a_long_sheet_scrolls_to_its_end_and_draws_only_what_is_in_view() {
    let rows: Vec<Value> = (1..=5000).map(|i| json!([i, format!("Row {i}")])).collect();
    let mut rt = workbook(json!(rows));
    click(&mut rt, "A1");
    key(&mut rt, Key::Down, CMD);
    assert_eq!(chosen(&rt), "A5000");
    let (_, y) = place(&rt, "A5000");
    assert!(y > 100.0 && y < 440.0);
    assert!((1..=4).contains(&sheet(&rt).tiles.count()));
    key(&mut rt, Key::PageUp, NONE);
    let row = sheet(&rt).cursor.0;
    assert!((4950..4995).contains(&row));
    let before = sheet(&rt).geometry();
    let (x, y) = place(&rt, &format!("B{}", row + 1));
    rt.pointer_move(x, y);
    let mut wheel = rune::WheelEvent::new(0.0, 400.0);
    (wheel.x, wheel.y) = (x, y);
    rt.wheel_event(wheel);
    settle(&mut rt);
    settle(&mut rt);
    let after = sheet(&rt).geometry();
    assert_ne!(after, before);
}

#[test]
fn sheets_can_be_added_renamed_and_deleted() {
    let mut rt = workbook(json!([[1]]));
    click(&mut rt, "A1");
    let press = |rt: &mut Rt, key: &str| {
        let at = rt.find(key).unwrap();
        drag(rt, at, at);
    };
    press(&mut rt, "sheet-add");
    assert_eq!(sheet(&rt).sheet().name, "Sheet2");
    write_text(&mut rt, "=Data!A1+1");
    key(&mut rt, Key::Enter, NONE);
    rt.update(|s, tx| bars::rename(s, 0, tx));
    settle(&mut rt);
    write_text(&mut rt, "Source");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(sheet(&rt).sheet().name, "Source");
    press(&mut rt, "sheet-tab-1");
    assert_eq!(chosen(&rt), "A2");
    assert_eq!(
        (input(&rt, "A1").as_str(), shown(&rt, "A1").as_str()),
        ("=Source!A1+1", "2")
    );
    rt.update(|s, _| {
        change(
            s,
            Change::edit(vec![json!({"op": "delete_sheet", "sheet": "Sheet2"})]),
        );
    });
    settle(&mut rt);
    assert_eq!(
        (
            sheet(&rt).book.sheets.len(),
            sheet(&rt).sheet().name.as_str()
        ),
        (1, "Source")
    );
    key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(sheet(&rt).sheet().name, "Sheet2");
}

#[test]
fn a_text_file_keeps_what_was_typed_and_shows_its_lines() {
    let mut rt = runtime(state("zip.csv", b"code,n\n00501,1\n".to_vec()));
    assert!(rt.find("sheet-bold").is_none());
    click(&mut rt, "A3");
    write_text(&mut rt, "007");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(&*sheet(&rt).bytes, b"code,n\n00501,1\n007,\n");
    rt.update(|s, _| {
        let v = view_mut(s).unwrap();
        v.raw = Some(raw::Lines::of(&v.bytes));
    });
    settle(&mut rt);
    settle(&mut rt);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("007,"))
    );
}

#[test]
fn an_old_workbook_can_be_read_and_copied_but_not_changed() {
    let bytes = include_bytes!("../../../../tests/fixtures/spreadsheets/workbook.xls");
    let mut rt = runtime(state("old.xls", bytes.to_vec()));
    let (from, to) = (place(&rt, "A1"), place(&rt, "B2"));
    drag(&mut rt, from, to);
    rt.update(|s, tx| copy(s, false, tx));
    assert!(sheet(&rt).copied.as_ref().unwrap().text.contains('\t'));
    let before = input(&rt, "A1");
    write_text(&mut rt, "x");
    key(&mut rt, Key::Enter, NONE);
    key(&mut rt, Key::Delete, NONE);
    assert_eq!(input(&rt, "A1"), before);
    assert!(!rt.state.sheet_has_edits());
}

#[test]
fn chosen_cells_go_into_the_message() {
    let mut rt = workbook(json!([["name", "total"], ["Ada", 12]]));
    rt.state.composer_edit = TextEdit::new("My question");
    let (from, to) = (place(&rt, "A1"), place(&rt, "B2"));
    drag(&mut rt, from, to);
    rt.update(ask);
    let draft = &rt.state.composer_edit.text;
    assert!(draft.starts_with("My question\n\n"));
    assert!(draft.contains("Data!A1:B2") && draft.ends_with("name\ttotal\nAda\t12"));
}
