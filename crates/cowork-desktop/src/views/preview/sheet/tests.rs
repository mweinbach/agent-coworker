mod macro_code;
mod macro_events;
mod macro_forms;
mod macros;
mod pivot_forms;
mod pivot_outside;
mod pivots;

use std::path::Path;
use std::time::Instant;

use cowork_office::sheets::{convert::edit_file, edit::parse_ops, model::Area, write::blank_xlsx};
use data_encoding::BASE64;
use rune::{Key, KeyEvent, Mods, Runtime};
use serde_json::{Value, json};

use super::*;
use crate::actions::{NativeCommand, ShellAction, StoreEvent};
use crate::state::WorkspaceRecord;
use crate::views::preview::tests::render_preview_root;
use crate::views::shell::side_tabs::SideTab;
use crate::ws::WsCommand;

mod chart_looks;
pub(crate) mod clips;
mod find;
mod large;
mod slicers;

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

/// Like `saved`, for the last save before the sheet closes.
fn saved_and_closed(rt: &mut Rt, version: &str) {
    saved(rt, version);
    assert!(view(&rt.state).is_none());
}

fn saved(rt: &mut Rt, version: &str) {
    answer(rt, Ok(json!({"ok": true, "version": version})));
}

/// The changes that were sent to the server.
fn sent(rt: &Rt) -> Vec<Value> {
    let commands = rt.state.services.emitted_ws_commands.iter();
    let patches = commands.filter_map(|c| match c {
        WsCommand::SendRequest { method, params, .. } if method == PATCH => Some(params.clone()),
        _ => None,
    });
    patches.collect()
}

/// How often a file was read for the preview.
fn reads(rt: &Rt) -> usize {
    let commands = rt.state.services.emitted_native_commands.iter();
    commands
        .filter(|c| matches!(c, NativeCommand::ReadFilePreview { .. }))
        .count()
}

/// A workbook whose changes are made in the background.
fn slow_workbook() -> Rt {
    let rows: Vec<Value> = (0..=MAX_IMMEDIATE_CELLS).map(|i| json!([i])).collect();
    let mut rt = workbook(json!(rows));
    rt.state.services.poll_waker = Some(Arc::new(|| {}));
    rt
}

/// Waits for the changes that are made in the background.
fn wait(rt: &mut Rt) {
    let start = Instant::now();
    while sheet(rt).job.is_some() {
        assert!(start.elapsed().as_secs() < 60, "the change takes too long");
        std::thread::sleep(Duration::from_millis(2));
        rt.update(|s, tx| {
            poll(s, tx);
        });
    }
    settle(rt);
}

/// Presses a key without taking the result of a change in the background.
fn press_key(rt: &mut Rt, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(1.0);
}

fn paste_ahead(rt: &mut Rt, text: &str) {
    rt.paste(text.to_owned());
    rt.frame(1.0);
}

fn type_ahead(rt: &mut Rt, text: &str) {
    for c in text.chars() {
        press_key(rt, Key::Text(c.to_string()), NONE);
    }
}

fn choose(rt: &mut Rt, area: &str) {
    rt.update(|_, tx| tx.focus(INPUT, false));
    let area = Area::parse(area).unwrap();
    rt.update(move |s, _| {
        let v = view_mut(s).unwrap();
        v.choose((area.top, area.left), (area.bottom, area.right));
    });
    rt.frame(1.0);
}

fn edit(rt: &mut Rt, op: Value) {
    rt.update(move |s, _| {
        change(s, Change::edit(vec![op]));
    });
    settle(rt);
}

fn notice_change(rt: &mut Rt, version: &str) {
    let params = json!({"path": "/ws/book.xlsx", "version": version});
    rt.update(move |s, _| s.apply_workspace_file_changed("ws", &params));
    settle(rt);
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
fn the_file_as_it_was_opened_makes_room_once_changes_are_saved() {
    let mut rt = workbook(json!([[1, 2]]));
    let book = |rt: &Rt| {
        let preview = rt.state.active_file_preview.as_ref().unwrap();
        preview.spreadsheet.as_ref().unwrap().book.clone()
    };
    let first = Arc::downgrade(&book(&rt));
    click(&mut rt, "A1");
    write_text(&mut rt, "5");
    key(&mut rt, Key::Enter, NONE);
    assert!(first.upgrade().is_some());
    saved(&mut rt, "v1");
    assert!(first.upgrade().is_none());
    assert!(Arc::ptr_eq(&book(&rt), sheet(&rt).file.book()));
    // The next change goes on from there, and so does an undo of both.
    write_text(&mut rt, "7");
    key(&mut rt, Key::Enter, NONE);
    saved(&mut rt, "v2");
    key(&mut rt, Key::Command('z'), CMD);
    key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(
        (input(&rt, "A1"), input(&rt, "A2")),
        ("1".into(), String::new())
    );
}

#[test]
fn undo_and_redo_bring_back_the_whole_file_and_the_chosen_cells() {
    let mut rt = workbook(json!([["a", "b"]]));
    let first = sheet(&rt).file.bytes().clone();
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
    assert_eq!(*sheet(&rt).file.bytes(), first);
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
    // The keyboard still belongs to the cells.
    press_key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(input(&rt, "A6"), "");
}

#[test]
fn the_keyboard_stays_with_the_cells_after_other_drags() {
    let mut rt = workbook(json!([[1, 2], [3, 4]]));
    click(&mut rt, "A1");
    let [x, y, ..] = rt.presented("spreadsheet-grid").unwrap().0;
    let edge = (x + grid::cell_edge(&rt.state, "A1") - 2.0, y + 5.0);
    drag(&mut rt, edge, (edge.0 + 40.0, edge.1));
    let wider = x + grid::cell_edge(&rt.state, "A1");
    assert!(wider > edge.0 + 30.0, "the column did not grow");
    press_key(&mut rt, Key::Right, NONE);
    assert_eq!(chosen(&rt), "B1");
    let bar = rt.find("sheet-scroll-down").unwrap();
    drag(&mut rt, bar, (bar.0, bar.1 + 30.0));
    press_key(&mut rt, Key::Down, NONE);
    assert_eq!(chosen(&rt), "B2");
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
fn copied_cells_keep_their_look_in_other_programs() {
    let mut rt = workbook(json!([["Name", "Cost"], ["Desk", 1200]]));
    edit(
        &mut rt,
        json!({"op": "format", "range": "Data!B1:B2", "bold": true, "number_format": "#,##0"}),
    );
    let board = rune::clipboard::memory();
    rt.use_clipboard(&board);
    choose(&mut rt, "A1:B2");
    key(&mut rt, Key::Command('c'), CMD);
    let content = board.content().unwrap();
    assert_eq!(content.text(), "Name\tCost\nDesk\t1,200");
    let html = content.html().unwrap();
    assert!(html.contains("<table") && html.contains("font-weight:bold;"));
    assert!(html.contains(">1,200</td>"));

    // The app still knows its own cells, and pastes them with all they have.
    click(&mut rt, "D4");
    rt.paste(content.text().to_owned());
    settle(&mut rt);
    assert_eq!(
        (input(&rt, "E5"), shown(&rt, "E5")),
        ("1200".into(), "1,200".into())
    );
}

#[test]
fn cut_cells_take_their_references_along_in_one_step() {
    let mut rt = workbook(json!([[1, "=A1*2", "=SUM(A1:A2)"], [5, null, null]]));
    let cut = |rt: &mut Rt, from: (&str, &str), to: &str| {
        let area = (place(rt, from.0), place(rt, from.1));
        drag(rt, area.0, area.1);
        rt.update(|s, tx| copy(s, true, tx));
        let text = sheet(rt).copied.as_ref().unwrap().text.clone();
        click(rt, to);
        rt.paste(text);
        settle(rt);
    };
    cut(&mut rt, ("A1", "A2"), "E3");
    assert_eq!(chosen(&rt), "E3:E4");
    assert_eq!(
        (input(&rt, "B1").as_str(), input(&rt, "C1").as_str()),
        ("=E3*2", "=SUM(E3:E4)")
    );
    assert_eq!(
        (input(&rt, "A1").as_str(), shown(&rt, "C1").as_str()),
        ("", "6")
    );
    key(&mut rt, Key::Command('z'), CMD);
    settle(&mut rt);
    assert_eq!(
        (input(&rt, "B1").as_str(), input(&rt, "C1").as_str()),
        ("=A1*2", "=SUM(A1:A2)")
    );
    assert_eq!(
        (input(&rt, "A2").as_str(), input(&rt, "E4").as_str()),
        ("5", "")
    );

    // What cannot move stays, with the reason.
    edit(&mut rt, json!({"op": "merge", "range": "Data!E3:F4"}));
    cut(&mut rt, ("A1", "A1"), "F4");
    assert_eq!(input(&rt, "A1"), "1");
    let error = sheet(&rt).error.clone().unwrap_or_default();
    assert!(error.contains("merged cells E3:F4"), "{error}");
}

/// A sheet with two columns of numbers beside their labels.
fn plan() -> Rt {
    workbook(json!([
        ["Month", "Plan", "Actual"],
        ["Jan", 5, 6],
        ["Feb", 7, 4],
        ["Mar", 6, 9]
    ]))
}

fn chart(rt: &Rt) -> cowork_office::sheets::charts::Chart {
    use cowork_office::sheets::model::DrawingKind;
    match &sheet(rt).sheet().drawings[0].kind {
        DrawingKind::Chart(chart) => (**chart).clone(),
        other => panic!("{other:?}"),
    }
}

/// Left, top, width, and height of an element in the window.
fn seen(rt: &Rt, key: &str) -> [f32; 4] {
    rt.presented(key).unwrap_or_else(|| panic!("no {key}")).0
}

fn middle(rt: &Rt, key: &str) -> (f32, f32) {
    let [x, y, w, h] = seen(rt, key);
    (x + w / 2.0, y + h / 2.0)
}

fn press_on(rt: &mut Rt, key: &str) {
    let at = middle(rt, key);
    drag(rt, at, at);
}

fn write_over(rt: &mut Rt, key_name: &str, value: &str) {
    press_on(rt, key_name);
    key(rt, Key::Command('a'), CMD);
    write_text(rt, value);
    key(rt, Key::Enter, NONE);
}

#[test]
fn a_chart_is_made_changed_and_deleted_by_hand() {
    let mut rt = plan();
    click(&mut rt, "B2");
    rt.update(|s, _| drawings::insert(s, "column"));
    settle(&mut rt);
    let own = chart(&rt);
    assert_eq!(own.plots[0].series.len(), 2);
    assert_eq!(own.plots[0].series[1].name, "Actual");
    assert!(sheet(&rt).picked.is_some());
    assert_eq!(
        sent(&rt).last().unwrap()["operations"][0]["operation"]["op"],
        "add_chart"
    );

    rt.update(|s, _| drawings::set_kind(s, "line"));
    settle(&mut rt);
    assert!(matches!(
        chart(&rt).plots[0].kind,
        cowork_office::sheets::charts::PlotKind::Line(_)
    ));
    write_over(&mut rt, "sheet-chart-title", "Plan and actual");
    assert_eq!(chart(&rt).title, "Plan and actual");
    write_over(&mut rt, "sheet-chart-range", "A1:B4");
    assert_eq!(chart(&rt).plots[0].series.len(), 1);

    // A range that cannot be used stays in its field with the reason.
    write_over(&mut rt, "sheet-chart-range", "nowhere");
    assert!(sheet(&rt).error.as_ref().unwrap().contains("not a range"));
    assert!(sheet(&rt).has_typed_chart());
    key(&mut rt, Key::Escape, NONE);
    assert!(!sheet(&rt).has_typed_chart() && sheet(&rt).error.is_none());

    key(&mut rt, Key::Delete, NONE);
    assert!(sheet(&rt).sheet().drawings.is_empty());
    assert_eq!(input(&rt, "B2"), "5");
    for expected in [1, 2, 2, 2, 0] {
        key(&mut rt, Key::Command('z'), CMD);
        let drawings = &sheet(&rt).sheet().drawings;
        let count = if drawings.is_empty() {
            0
        } else {
            chart(&rt).plots[0].series.len()
        };
        assert_eq!(count, expected);
    }
}

#[test]
fn charts_are_dragged_to_another_place_and_size() {
    let mut rt = plan();
    edit(
        &mut rt,
        json!({"op": "add_chart", "sheet": "Data", "type": "bar", "range": "A1:C4", "at": "E3", "width": 200, "height": 120}),
    );
    click(&mut rt, "A1");
    let before = seen(&rt, "sheet-drawing-0-0");
    let from = middle(&rt, "sheet-drawing-0-0");
    // A click only chooses it, and nothing is saved.
    let count = sent(&rt).len();
    drag(&mut rt, from, from);
    assert!(sheet(&rt).picked.is_some());
    assert_eq!(sent(&rt).len(), count);
    assert_eq!(chosen(&rt), "A1");
    assert_eq!(sheet(&rt).input.text, "");

    drag(&mut rt, from, (from.0 - 90.0, from.1 + 35.0));
    let after = seen(&rt, "sheet-drawing-0-0");
    let near = |a: f32, b: f32| (a - b).abs() < 1.0;
    assert!(
        near(after[0], before[0] - 90.0) && near(after[1], before[1] + 35.0),
        "{before:?} {after:?}"
    );
    assert!(near(after[2], before[2]) && near(after[3], before[3]));

    let corner = middle(&rt, "sheet-grip-1-1-0");
    drag(&mut rt, corner, (corner.0 + 40.0, corner.1 - 30.0));
    let sized = seen(&rt, "sheet-drawing-0-0");
    assert!(near(sized[0], after[0]) && near(sized[2], after[2] + 40.0));
    assert!(near(sized[3], after[3] - 30.0), "{sized:?}");

    // Keys do the same, and undo takes back one step at a time.
    key(&mut rt, Key::Right, NONE);
    key(&mut rt, Key::Down, SHIFT);
    let moved = seen(&rt, "sheet-drawing-0-0");
    assert!(moved[0] > sized[0] + 5.0 && moved[3] > sized[3] + 5.0);
    for _ in 0..3 {
        key(&mut rt, Key::Command('z'), CMD);
    }
    let undone = seen(&rt, "sheet-drawing-0-0");
    assert!(
        near(undone[0], after[0]) && near(undone[2], after[2]),
        "{undone:?}"
    );
    assert!(sheet(&rt).picked.is_some());

    // Cells stay as they are until the choice ends.
    write_text(&mut rt, "x");
    key(&mut rt, Key::Command('b'), CMD);
    rt.paste("y".to_owned());
    assert_eq!(input(&rt, "A1"), "Month");
    assert!(!sheet(&rt).style().font.bold && sheet(&rt).picked.is_some());
    key(&mut rt, Key::Escape, NONE);
    assert!(sheet(&rt).picked.is_none());
    write_text(&mut rt, "x");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(input(&rt, "A1"), "x");
}

#[test]
fn charts_have_names_and_buttons_for_everyone() {
    let mut rt = plan();
    edit(
        &mut rt,
        json!({"op": "add_chart", "sheet": "Data", "type": "pie", "range": "A1:B4", "title": "Parts", "at": "E2", "width": 200, "height": 120}),
    );
    press_on(&mut rt, "sheet-drawing-0-0");
    for name in [
        KIND_KEY,
        "sheet-chart-title",
        "sheet-chart-range",
        "sheet-drawing-delete",
    ] {
        assert!(rt.presented(name).is_some(), "{name}");
    }
    press_on(&mut rt, KIND_KEY);
    assert_eq!(sheet(&rt).menu, Some(Menu::ChartKind));
    rt.update(|s, _| view_mut(s).unwrap().menu = None);
    settle(&mut rt);
    press_on(&mut rt, "sheet-drawing-delete");
    assert!(sheet(&rt).sheet().drawings.is_empty());
    assert!(rt.presented("sheet-drawing-card").is_none());
}

const KIND_KEY: &str = chart_card::KIND;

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
    let bytes = sheet(&other).file.bytes().to_vec();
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
    let bytes = sheet(&other).file.bytes().to_vec();
    let again = sheet(&workbook(json!([["a", "later"]])))
        .file
        .bytes()
        .to_vec();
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
    assert!(sheet(&rt).error.is_some());
    // The server compares versions, so saving this value cannot overwrite the other change.
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(sent(&rt).last().unwrap()["expectedFileVersion"], "v1");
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
    assert_eq!(&**sheet(&rt).file.bytes(), b"code,n\n00501,1\n007,\n");
    rt.update(|s, _| {
        let v = view_mut(s).unwrap();
        v.show_raw(true);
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

#[test]
fn a_change_that_ends_late_leaves_the_chosen_cell_and_the_typed_text() {
    let mut rt = slow_workbook();
    click(&mut rt, "C1");
    paste_ahead(&mut rt, "pasted\tx");
    assert!(sheet(&rt).job.is_some());
    choose(&mut rt, "C5");
    type_ahead(&mut rt, "hello");
    wait(&mut rt);
    assert_eq!(input(&rt, "C1"), "pasted");
    assert_eq!(
        (sheet(&rt).input.text.as_str(), chosen(&rt).as_str()),
        ("hello", "C5")
    );
    press_key(&mut rt, Key::Enter, NONE);
    wait(&mut rt);
    assert_eq!(
        (input(&rt, "C5").as_str(), input(&rt, "D1").as_str()),
        ("hello", "x")
    );

    // Someone who waits sees the cells that changed.
    choose(&mut rt, "F1");
    paste_ahead(&mut rt, "1\t2");
    wait(&mut rt);
    assert_eq!(chosen(&rt), "F1:G1");

    // Another sheet stays open as well.
    edit(
        &mut rt,
        json!({"op": "add_sheet", "name": "Two", "position": 2}),
    );
    wait(&mut rt);
    edit(&mut rt, json!({"op": "clear", "range": "Data!C1"}));
    rt.update(|s, _| view_mut(s).unwrap().show_sheet(1));
    type_ahead(&mut rt, "q");
    wait(&mut rt);
    assert_eq!(
        (sheet(&rt).sheet().name.as_str(), &*sheet(&rt).input.text),
        ("Two", "q")
    );
}

#[test]
fn a_formula_that_cannot_be_read_comes_back_to_its_cell() {
    let mut rt = slow_workbook();
    let bad = "=SUM(A1:A9,,(";
    click(&mut rt, "C1");
    type_ahead(&mut rt, bad);
    press_key(&mut rt, Key::Enter, NONE);
    // The next value is finished first.
    type_ahead(&mut rt, "next");
    wait(&mut rt);
    assert_eq!(sheet(&rt).input.text, "next");
    assert!(rt.state.sheet_has_edits());
    press_key(&mut rt, Key::Enter, NONE);
    wait(&mut rt);
    assert_eq!(input(&rt, "C2"), "next");
    assert_eq!(
        (sheet(&rt).input.text.as_str(), chosen(&rt).as_str()),
        (bad, "C1")
    );
    assert!(sheet(&rt).error.is_some());

    // Closing waits for the formula, and is given up with it.
    saved(&mut rt, "v1");
    rt.update(|s, _| s.dispatch(Action::Shell(ShellAction::CloseFilePreview)));
    wait(&mut rt);
    assert_eq!(sheet(&rt).input.text, bad);
    assert!(rt.state.sheet_has_edits());
    key(&mut rt, Key::Escape, NONE);
    write_text(&mut rt, "5");
    press_key(&mut rt, Key::Enter, NONE);
    wait(&mut rt);
    saved(&mut rt, "v2");
    assert!(rt.state.active_file_preview.is_some());
}

#[test]
fn every_change_in_the_queue_is_made_and_counts_as_unsaved() {
    let mut rt = slow_workbook();
    click(&mut rt, "C1");
    type_ahead(&mut rt, "one");
    press_key(&mut rt, Key::Enter, NONE);
    wait(&mut rt);
    saved(&mut rt, "v1");
    for _ in 0..2 {
        press_key(&mut rt, Key::Command('z'), CMD);
    }
    choose(&mut rt, "C5");
    type_ahead(&mut rt, "new");
    press_key(&mut rt, Key::Enter, NONE);
    assert_eq!(sheet(&rt).waiting.len(), 2);
    // What waits counts by itself, without the change that is being made.
    rt.update(|s, _| {
        let job = view_mut(s).unwrap().job.take();
        assert!(s.sheet_has_edits() && !s.can_leave_sheet());
        view_mut(s).unwrap().job = job;
    });
    wait(&mut rt);
    assert_eq!(
        (input(&rt, "C1").as_str(), input(&rt, "C5").as_str()),
        ("", "new")
    );
}

#[test]
fn a_copy_ends_when_the_cells_can_have_changed() {
    for is_cut in [true, false] {
        let mut rt = workbook(json!([["h"], ["keep"], [null]]));
        click(&mut rt, "A2");
        rt.update(move |s, tx| copy(s, is_cut, tx));
        edit(
            &mut rt,
            json!({"op": "insert_rows", "sheet": "Data", "at": 1, "count": 1}),
        );
        assert!(sheet(&rt).copied.is_none());
        click(&mut rt, "C6");
        rt.paste("keep".to_owned());
        settle(&mut rt);
        assert_eq!(
            (input(&rt, "C6").as_str(), input(&rt, "A2").as_str()),
            ("keep", "h")
        );
    }

    // The same copy goes to several places, and an undo ends it.
    let mut rt = workbook(json!([[5, "=A1*2"]]));
    click(&mut rt, "B1");
    rt.update(|s, tx| copy(s, false, tx));
    for cell in ["B2", "B3"] {
        click(&mut rt, cell);
        rt.paste("10".to_owned());
        settle(&mut rt);
    }
    assert_eq!(input(&rt, "B3"), "=A3*2");
    key(&mut rt, Key::Command('z'), CMD);
    assert!(sheet(&rt).copied.is_none());
    assert_eq!(input(&rt, "B3"), "");
}

#[test]
fn a_change_by_someone_else_is_read_once_nothing_is_unsaved() {
    let mut rt = workbook(json!([["a"]]));
    click(&mut rt, "B1");
    write_text(&mut rt, "typed");
    notice_change(&mut rt, "f1");
    assert_eq!(reads(&rt), 0);
    assert!(sheet(&rt).error.is_some());
    key(&mut rt, Key::Escape, NONE);
    assert_eq!((reads(&rt), &sheet(&rt).error), (1, &None));

    // A notice and a read can come before the answer to the save that they are about.
    write_text(&mut rt, "mine");
    key(&mut rt, Key::Enter, NONE);
    let bytes = sheet(&rt).file.bytes().to_vec();
    notice_change(&mut rt, "v1");
    rt.update(move |s, _| external(s, bytes, "v1"));
    settle(&mut rt);
    saved(&mut rt, "v1");
    assert!(sheet(&rt).error.is_none() && !sheet(&rt).is_refused);
    assert_eq!(reads(&rt), 1);
    write_text(&mut rt, "more");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(sent(&rt).last().unwrap()["expectedFileVersion"], "v1");
    // This one is about something else.
    notice_change(&mut rt, "f2");
    saved(&mut rt, "v2");
    assert_eq!(reads(&rt), 2);
}

#[test]
fn nothing_can_change_while_the_file_is_loaded_again() {
    let mut rt = workbook(json!([["a"]]));
    click(&mut rt, "A1");
    write_text(&mut rt, "mine");
    key(&mut rt, Key::Enter, NONE);
    answer(&mut rt, Err("The file changed."));
    rt.update(|s, _| reload(s));
    settle(&mut rt);
    let before = sent(&rt).len();
    click(&mut rt, "A2");
    write_text(&mut rt, "late");
    key(&mut rt, Key::Enter, NONE);
    key(&mut rt, Key::Delete, NONE);
    assert_eq!(sent(&rt).len(), before);
    assert!(!rt.state.sheet_has_edits());
    assert_eq!(bars::status(sheet(&rt)), "Loading…");

    // The load can fail, and then it can be tried again.
    rt.state.active_file_preview_request_id = None;
    rt.update(|s, _| s.sync_preview_ui());
    settle(&mut rt);
    assert!(sheet(&rt).error.is_some());
    let (x, y) = rt.find("sheet-retry").unwrap();
    drag(&mut rt, (x, y), (x, y));
    let other = workbook(json!([["theirs"]]));
    let bytes = sheet(&other).file.bytes().to_vec();
    rt.update(move |s, _| external(s, bytes, "v9"));
    settle(&mut rt);
    click(&mut rt, "A2");
    write_text(&mut rt, "ok");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(sent(&rt).last().unwrap()["expectedFileVersion"], "v9");
}

#[cfg(unix)]
#[test]
fn a_file_that_is_marked_read_only_cannot_be_changed() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.csv");
    std::fs::write(&path, "a,1\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    if cowork_office::spreadsheet::can_write(&path) {
        // A superuser may change every file.
        return;
    }
    let mut data = read_spreadsheet(&path, b"a,1\n".to_vec(), false).unwrap();
    data.file_version = Some(json!("v0"));
    let mut state = state("a.csv", b"a,1\n".to_vec());
    state.active_file_preview.as_mut().unwrap().spreadsheet = Some(data);
    state.preview_ui.sheet = None;
    state.sync_preview_ui();
    let mut rt = runtime(state);
    click(&mut rt, "A1");
    write_text(&mut rt, "x");
    key(&mut rt, Key::Enter, NONE);
    key(&mut rt, Key::Delete, NONE);
    assert_eq!(input(&rt, "A1"), "a");
    assert!(sent(&rt).is_empty());
    assert_eq!(bars::status(sheet(&rt)), "This file is read-only");
}

#[test]
fn merged_cells_take_one_value_and_are_passed_as_one() {
    let merged = || {
        let mut rt = workbook(json!([[1, 2, 3], ["a", null, null], [4, 5, 6]]));
        edit(&mut rt, json!({"op": "merge", "range": "Data!A2:C2"}));
        rt
    };
    let mut rt = merged();
    click(&mut rt, "A2");
    rt.paste("hello".to_owned());
    settle(&mut rt);
    assert_eq!(
        (input(&rt, "A2").as_str(), &sheet(&rt).error),
        ("hello", &None)
    );
    click(&mut rt, "A1");
    rt.paste("7\t8\n9\tunder".to_owned());
    settle(&mut rt);
    assert_eq!(
        (input(&rt, "B1").as_str(), input(&rt, "A2").as_str()),
        ("8", "9")
    );
    assert!(sheet(&rt).error.as_ref().unwrap().contains("merged"));

    for (text, last) in [("all", "all"), ("=A9", "=C11")] {
        let mut rt = merged();
        choose(&mut rt, "A1:C3");
        write_text(&mut rt, text);
        key(&mut rt, Key::Enter, CMD);
        assert_eq!(
            (input(&rt, "A1").as_str(), input(&rt, "C3").as_str()),
            (text, last)
        );
        assert_eq!(
            (input(&rt, "B2"), &sheet(&rt).error),
            (String::new(), &None)
        );
    }

    let mut rt = merged();
    choose(&mut rt, "A1:C3");
    for _ in 0..4 {
        key(&mut rt, Key::Tab, NONE);
    }
    assert_eq!(sheet(&rt).cursor, (2, 0));
    edit(
        &mut rt,
        json!({"op": "rows", "rows": "Data!3:3", "hidden": true}),
    );
    choose(&mut rt, "A1:A4");
    key(&mut rt, Key::Enter, NONE);
    key(&mut rt, Key::Enter, NONE);
    write_text(&mut rt, "seen");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(
        (input(&rt, "A3").as_str(), input(&rt, "A4").as_str()),
        ("4", "seen")
    );
}

#[test]
fn the_cell_in_use_is_named() {
    let mut rt = workbook(json!([["a"], ["b"], ["c"]]));
    choose(&mut rt, "A1:A3");
    key(&mut rt, Key::Enter, NONE);
    let address = |rt: &Rt| {
        let elements = rt.elements();
        let address = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("spreadsheet-address"));
        address.unwrap().text.clone().unwrap()
    };
    assert_eq!(address(&rt), "A2 in A1:A3");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.label.as_deref() == Some("Content of A2"))
    );
    click(&mut rt, "B2");
    assert_eq!(address(&rt), "B2");
}

#[test]
fn sums_go_into_the_first_empty_cell_after_the_numbers() {
    let sum = |values: Value, area: &str| {
        let mut rt = workbook(values);
        choose(&mut rt, area);
        rt.update(bars::add_sum);
        settle(&mut rt);
        rt
    };
    let column = json!([[1], [2], [3], ["Note"]]);
    for area in ["A1:A3", "A1:A5", "A:A"] {
        let rt = sum(column.clone(), area);
        assert_eq!(
            (input(&rt, "A4").as_str(), input(&rt, "A5").as_str()),
            ("Note", "=SUM(A1:A3)"),
            "{area}"
        );
        assert_eq!(sheet(&rt).sheet().used_area().unwrap().bottom, 4);
    }
    let rt = sum(json!([[1, 2, 3, null, "x"], [4]]), "A1:D1");
    assert_eq!(
        (input(&rt, "A1").as_str(), input(&rt, "D1").as_str()),
        ("1", "=SUM(A1:C1)")
    );
    let rt = sum(json!([[1, 2, 3, "x"]]), "A1:C1");
    assert_eq!(input(&rt, "E1"), "=SUM(A1:C1)");
    // Sums of several columns share a row.
    let rt = sum(json!([["n", 1, 2], ["m", 3, 4], [null, null, 5]]), "A1:C3");
    assert_eq!(
        [input(&rt, "A4"), input(&rt, "B4"), input(&rt, "C4")],
        ["", "=SUM(B1:B3)", "=SUM(C1:C3)"]
    );
}

#[test]
fn the_edge_of_a_column_before_a_hidden_one_resizes_it() {
    let mut rt = workbook(json!([["a", "b", "c", "d"]]));
    edit(
        &mut rt,
        json!({"op": "columns", "columns": "Data!C:C", "hidden": true}),
    );
    let width = |rt: &Rt, col| sheet(rt).sheet().column_points(col);
    let before = width(&rt, 1);
    let grid = rt.presented("spreadsheet-grid").unwrap().0;
    let edge = grid::cell_edge(&rt.state, "B1");
    let from = (grid[0] + edge, grid[1] + 5.0);
    drag(&mut rt, from, (from.0 + 40.0, from.1));
    assert!(width(&rt, 1) > before + 10.0);
    assert_eq!(width(&rt, 2), 0.0);
}

#[test]
fn sorting_from_one_cell_takes_the_whole_table_and_reads_it_once() {
    let mut rows: Vec<Value> = (0..30_000)
        .map(|i| json!([30_000 - i, i, null, i]))
        .collect();
    // An L-shaped end, and a cell beyond a gap.
    rows[29_999] = json!([1, null, null, 1]);
    rows.push(json!([0]));
    let rt = workbook(json!(rows));
    let start = Instant::now();
    assert_eq!(menus::region(sheet(&rt)).to_string(), "A1:B30001");
    // This takes some milliseconds, and several seconds when each step reads every row.
    assert!(start.elapsed().as_secs() < 1);
}

/// A sheet with one value sent, one waiting for that, and one being typed.
fn half_saved() -> Rt {
    let mut rt = workbook(json!([[null]]));
    click(&mut rt, "A1");
    for text in ["one", "two"] {
        write_text(&mut rt, text);
        key(&mut rt, Key::Enter, NONE);
    }
    write_text(&mut rt, "three");
    rt
}

#[test]
fn an_edited_sheet_stays_open_whatever_takes_its_place() {
    let mut rt = half_saved();
    crate::views::preview::tests::try_every_way_out(&mut rt.state, |s| {
        let path = s.active_file_preview.as_ref().map(|p| &p.path);
        view(s).is_some_and(|v| Some(&v.path) == path && !v.unsent.is_empty())
    });
}

#[test]
fn another_file_opens_once_the_sheet_is_saved() {
    let readme = FilePreviewState {
        workspace_id: "ws".into(),
        path: "/ws/readme.txt".into(),
        title: "readme.txt".into(),
        ..Default::default()
    };
    for is_tab in [true, false] {
        let mut rt = half_saved();
        let preview = readme.clone();
        rt.update(move |s, _| {
            if is_tab {
                let key = (preview.workspace_id.clone(), preview.path.clone());
                s.shell_ui.open_file_previews.insert(key, preview.clone());
                s.dispatch(Action::Shell(ShellAction::SelectSideTab(SideTab::File {
                    path: preview.path.clone(),
                    title: preview.title.clone(),
                })));
            } else {
                s.active_file_preview_request_id = Some("r1".into());
                s.apply_store_event(StoreEvent::FilePreviewLoaded {
                    request_id: "r1".into(),
                    workspace_id: "ws".into(),
                    path: preview.path.clone(),
                    result: Ok(preview.clone()),
                });
            }
        });
        settle(&mut rt);
        saved(&mut rt, "v1");
        let values = |ops: &Value| {
            let ops = ops["operations"].as_array().unwrap().iter();
            ops.map(|op| op["operation"]["values"][0][0].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(values(sent(&rt).last().unwrap()), ["two", "three"]);
        saved_and_closed(&mut rt, "v2");
        let open = rt.state.active_file_preview.as_ref().unwrap();
        assert_eq!(open.path, readme.path);
    }
}

#[test]
fn a_renamed_sheet_goes_on_with_its_new_version() {
    let mut rt = workbook(json!([["a"]]));
    click(&mut rt, "B1");
    write_text(&mut rt, "typed");
    rt.update(|s, _| {
        s.apply_store_event(StoreEvent::WorkspaceEntryRenamed {
            workspace_id: "ws".into(),
            old_path: "/ws/book.xlsx".into(),
            new_path: "/ws/plan.xlsx".into(),
        });
    });
    assert_eq!(reads(&rt), 1);
    let bytes = sheet(&rt).file.bytes().to_vec();
    rt.update(move |s, _| {
        let mut data = read_spreadsheet(Path::new("plan.xlsx"), bytes, false).unwrap();
        data.file_version = Some(json!("v1"));
        s.active_file_preview.as_mut().unwrap().spreadsheet = Some(data);
        s.sync_preview_ui();
    });
    settle(&mut rt);
    key(&mut rt, Key::Enter, NONE);
    let last = sent(&rt).pop().unwrap();
    assert_eq!(
        (&last["path"], &last["expectedFileVersion"]),
        (&json!("/ws/plan.xlsx"), &json!("v1"))
    );
}

fn copied(html: &str, text: &str) -> ClipboardContent {
    ClipboardContent::new(text).with_html(html)
}

#[test]
fn a_table_from_a_web_page_keeps_its_look() {
    let mut rt = workbook(json!([[null]]));
    click(&mut rt, "B2");
    let page = copied(
        "<p>Costs</p><table border=1><tr><th colspan=2 style='background:#1f3864;color:#fff'>2026</th></tr>\
         <tr><td>Rent</td><td align=right>$1,200.50</td></tr>\
         <tr><td><a href='https://example.com/x'>Travel</a></td><td align=right>12%</td></tr></table>",
        "Costs\n2026\nRent\t$1,200.50\nTravel\t12%",
    );
    rt.update(move |s, _| paste(s, &page, false));
    settle(&mut rt);
    assert_eq!(chosen(&rt), "B2:C5");
    for (cell, value) in [
        ("B2", "Costs"),
        ("B3", "2026"),
        ("B4", "Rent"),
        ("C4", "1200.5"),
    ] {
        assert_eq!(input(&rt, cell), value, "{cell}");
    }
    let v = sheet(&rt);
    let style = |name: &str| {
        let at = Area::parse(name).unwrap();
        v.book.style(v.sheet().style_at(at.top, at.left)).clone()
    };
    assert_eq!(v.sheet().merges, [Area::parse("B3:C3").unwrap()]);
    assert!(style("B3").font.bold && !style("B4").font.bold);
    assert_ne!(style("B3").fill, style("B4").fill);
    assert_ne!(style("C4").number_format, style("B4").number_format);
    // One undo takes all of it back.
    press_key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(input(&rt, "B4"), "");
    assert!(sheet(&rt).sheet().merges.is_empty());
}

#[test]
fn borders_come_along_to_another_workbook() {
    let mut rt = workbook(json!([["a", "b", "c"], [1, 2, 3], [4, 5, 6]]));
    let area = Area::parse("A1:C3").unwrap();
    for (range, borders) in [
        (
            "A1:C1",
            json!({"top": "medium #112233", "bottom": "double #000000"}),
        ),
        ("A2:B3", json!({"all": "thin #808080"})),
        (
            "C3",
            json!({"left": "dotted #FF0000", "right": "mediumDashed #00FF00"}),
        ),
    ] {
        let op = json!({"op": "format", "range": range, "borders": borders});
        rt.update(move |s, _| assert!(change(s, Change::edit(vec![op]))));
        settle(&mut rt);
    }
    let table = |rt: &Rt, area| {
        let v = sheet(rt);
        html::table(&v.canvas.looks(), v.canvas.metrics(), area).unwrap()
    };
    let first = table(&rt, area);
    let page = copied(&first, "");
    let mut other = workbook(json!([[null]]));
    click(&mut other, "B2");
    other.update(move |s, _| paste(s, &page, false));
    settle(&mut other);
    let lines = |html: &str| -> Vec<String> {
        let cells = html.split("<td").skip(1);
        let styles = cells.map(|c| c.split(';').filter(|p| p.contains("border-")).collect());
        styles.collect()
    };
    let (first, second) = (
        lines(&first),
        lines(&table(&other, Area::parse("B2:D4").unwrap())),
    );
    assert!(first[0].contains("2px solid #112233"), "{first:?}");
    assert_eq!(first, second);
}

#[test]
fn pasted_values_leave_formulas_and_looks_behind() {
    let mut rt = workbook(json!([[2, "=A1*3"]]));
    click(&mut rt, "B1");
    rt.update(|s, _| format(s, json!({"bold": true})));
    settle(&mut rt);
    let mut text = String::new();
    rt.update(|s, tx| copy(s, true, tx));
    text.push_str(&sheet(&rt).copied.as_ref().unwrap().text);
    click(&mut rt, "D4");
    rt.update(move |s, _| paste(s, &ClipboardContent::new(text), true));
    settle(&mut rt);
    assert_eq!(
        (input(&rt, "D4").as_str(), input(&rt, "B1").as_str()),
        ("6", "=A1*3")
    );
    let v = sheet(&rt);
    assert!(!v.book.style(v.sheet().style_at(3, 3)).font.bold);
}
