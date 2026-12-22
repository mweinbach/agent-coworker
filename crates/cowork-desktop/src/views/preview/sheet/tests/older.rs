//! Older workbooks change like any other, and saving puts them into a new file.

use std::path::PathBuf;

use cowork_office::sheets::vba::{ModuleKind, read_project, sample::with_macros};

use super::macro_code::last_request;
use super::macros::{open_state, press, text, work};
use super::*;
use crate::views::preview::sheet::macros as sheet_macros;
use crate::views::preview::sheet::older::save;
use crate::views::shell::side_tabs::open_file_tab;

const OLD: &[u8] = include_bytes!("../../../../../tests/fixtures/spreadsheets/workbook.xls");

fn open(name: &str, bytes: Vec<u8>) -> Rt {
    open_state(state(name, bytes))
}

fn old_with_macros() -> Vec<u8> {
    let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
    let code = "Sub Fill()\n    Range(\"B2\").Value = 7\nEnd Sub";
    with_macros(&blank, &[("Module1", ModuleKind::Standard, code)]).unwrap()
}

/// The new file in the last request.
fn new_file(rt: &Rt) -> (String, Vec<u8>) {
    let request = sent(rt).pop().unwrap();
    assert_eq!(request.get("expectedFileVersion"), None);
    let operations = request["operations"].as_array().unwrap();
    assert_eq!(operations.len(), 1);
    let bytes = match operations[0]["path"].as_str() {
        Some(path) => std::fs::read(path).unwrap(),
        None => {
            let content = operations[0]["content"].as_str().unwrap();
            BASE64.decode(content.as_bytes()).unwrap()
        }
    };
    (request["saveAs"].as_str().unwrap().to_owned(), bytes)
}

fn reply(rt: &mut Rt, result: Value) {
    let id = last_request(rt);
    rt.update(move |s, _| {
        assert!(s.handle_spreadsheet_response("ws", id, PATCH, Ok(&result)));
    });
    settle(rt);
}

fn accept(rt: &mut Rt) {
    reply(rt, json!({"ok": true, "version": "n1"}));
}

fn taken(rt: &mut Rt) {
    let error = json!({"kind": "already_exists", "message": "There is a file of that name."});
    reply(rt, json!({"ok": false, "error": error}));
}

fn first(book: &Workbook) -> String {
    let cell = book.sheets[0].cell(0, 0).unwrap();
    book.shown(cell).text
}

fn change_a1(rt: &mut Rt, text: &str) {
    click(rt, "A1");
    write_text(rt, text);
    key(rt, Key::Enter, NONE);
}

#[test]
fn changes_to_an_old_workbook_go_into_a_new_file() {
    let mut state = state("old.xls", OLD.to_vec());
    let preview = state.active_file_preview.clone().unwrap();
    let previews = &mut state.shell_ui.open_file_previews;
    previews.insert(("ws".into(), preview.path.clone()), preview);
    open_file_tab(&mut state, "/ws/old.xls".into(), "old.xls".into());
    let mut rt = open_state(state);
    assert!(text(&rt).contains("old.xlsx. The old file stays as it is."));
    press(&mut rt, "sheet-old-close");
    assert!(rt.presented("sheet-old").is_none());
    change_a1(&mut rt, "changed");
    assert_eq!(input(&rt, "A1"), "changed");
    // Nothing is sent before the person saves.
    assert!(sent(&rt).is_empty());
    assert!(rt.state.sheet_has_edits());
    assert!(text(&rt).contains("Not saved yet"));
    key(&mut rt, Key::Command('s'), CMD);
    taken(&mut rt);
    let (name, bytes) = new_file(&rt);
    assert_eq!(name, "old 2.xlsx");
    let book = sheets::read(&bytes, &name).unwrap();
    assert_eq!(first(&book), "changed");
    accept(&mut rt);

    // The editor goes on in the new file, which saves each change by itself.
    let v = sheet(&rt);
    assert_eq!(
        (v.path.as_str(), v.name.as_str()),
        ("/ws/old 2.xlsx", "old 2.xlsx")
    );
    assert!(v.old.is_none() && !rt.state.sheet_has_edits());
    let open = rt.state.active_file_preview.as_ref().unwrap();
    assert_eq!(
        (open.path.as_str(), open.title.as_str()),
        ("/ws/old 2.xlsx", "old 2.xlsx")
    );
    let tab = SideTab::File {
        path: "/ws/old 2.xlsx".into(),
        title: "old 2.xlsx".into(),
    };
    assert_eq!(rt.state.shell_ui.active_side_tab, Some(tab));
    let toast = rt.state.toasts.last().unwrap();
    assert_eq!(toast.title, "Saved as old 2.xlsx");
    change_a1(&mut rt, "again");
    let request = sent(&rt).pop().unwrap();
    assert_eq!(request["path"], "/ws/old 2.xlsx");
    assert_eq!(request["expectedFileVersion"], "n1");
    assert_eq!(request.get("saveAs"), None);
    saved(&mut rt, "n2");
    // Undo reaches back over the save.
    key(&mut rt, Key::Command('z'), CMD);
    saved(&mut rt, "n3");
    key(&mut rt, Key::Command('z'), CMD);
    assert_ne!(input(&rt, "A1"), "changed");
}

#[test]
fn every_older_format_can_be_changed() {
    let ods = include_bytes!("../../../../../tests/fixtures/spreadsheets/workbook.ods");
    for (name, bytes, new) in [
        ("a.xls", OLD.to_vec(), "a.xlsx"),
        ("a.ods", ods.to_vec(), "a.xlsx"),
        ("a.xlt", OLD.to_vec(), "a.xltx"),
        // An old workbook with a new name does not lose it either.
        ("a.xlsx", OLD.to_vec(), "a converted.xlsx"),
    ] {
        let mut rt = open(name, bytes);
        change_a1(&mut rt, "x");
        assert_eq!(input(&rt, "A1"), "x", "{name}");
        press(&mut rt, "sheet-save");
        assert_eq!(new_file(&rt).0, new);
    }
}

#[test]
fn macros_run_and_the_person_says_whether_the_new_file_has_them() {
    for keeps in [true, false] {
        let mut rt = open("old.xls", old_with_macros());
        rt.update(sheet_macros::open);
        settle(&mut rt);
        press(&mut rt, "macro-run-0");
        press(&mut rt, "macro-start");
        work(&mut rt);
        assert_eq!(input(&rt, "B2"), "7");
        assert!(sent(&rt).is_empty());
        press(&mut rt, "sheet-save");
        assert!(sent(&rt).is_empty());
        let answer = if keeps {
            "sheet-macros-keep"
        } else {
            "sheet-macros-drop"
        };
        press(&mut rt, answer);
        let (name, bytes) = new_file(&rt);
        assert_eq!(name, if keeps { "old.xlsm" } else { "old.xlsx" });
        assert_eq!(read_project(&bytes).unwrap().is_some(), keeps);
        accept(&mut rt);
        assert_eq!(sheet(&rt).macros.is_some(), keeps);
        // An earlier state has the macros, but the file that lost them cannot take them back.
        press(&mut rt, "sheet-undo");
        assert_eq!(input(&rt, "B2"), "");
        let request = sent(&rt).pop().unwrap();
        let content = request["operations"][0]["content"].as_str().unwrap();
        let bytes = BASE64.decode(content.as_bytes()).unwrap();
        assert_eq!(read_project(&bytes).unwrap().is_some(), keeps);
        assert_eq!(sheet(&rt).macros.is_some(), keeps);
    }
}

#[test]
fn an_old_workbook_without_macros_can_get_some() {
    let mut rt = open("old.xls", OLD.to_vec());
    rt.update(sheet_macros::open);
    settle(&mut rt);
    press(&mut rt, "macro-add-first");
    assert!(sheet(&rt).macros.is_some(), "{:?}", sheet(&rt).error);
    rt.update(|s, _| save(s));
    settle(&mut rt);
    rt.update(|s, _| view_mut(s).unwrap().shown_macros = None);
    settle(&mut rt);
    press(&mut rt, "sheet-macros-keep");
    let (name, bytes) = new_file(&rt);
    assert_eq!(name, "old.xlsm");
    assert!(read_project(&bytes).unwrap().is_some());
}

#[test]
fn leaving_asks_about_changes_that_are_in_no_file() {
    let close = || Action::Shell(ShellAction::CloseFilePreview);
    let start = || {
        let mut rt = open("old.xls", OLD.to_vec());
        change_a1(&mut rt, "x");
        rt.update(move |s, _| s.dispatch(close()));
        settle(&mut rt);
        assert!(view(&rt.state).is_some());
        rt
    };
    let mut rt = start();
    press(&mut rt, "sheet-stay");
    assert!(rt.presented("sheet-leave").is_none());
    assert_eq!(input(&rt, "A1"), "x");

    let mut rt = start();
    press(&mut rt, "sheet-discard");
    assert!(view(&rt.state).is_none() && sent(&rt).is_empty());

    let mut rt = start();
    press(&mut rt, "sheet-save-leave");
    assert_eq!(new_file(&rt).0, "old.xlsx");
    assert!(view(&rt.state).is_some());
    accept(&mut rt);
    assert!(view(&rt.state).is_none());

    // Without changes nothing is asked.
    let mut rt = open("old.xls", OLD.to_vec());
    rt.update(move |s, _| s.dispatch(close()));
    assert!(view(&rt.state).is_none());
}

#[test]
fn a_change_during_a_save_goes_into_the_new_file_afterwards() {
    let mut rt = open("old.xls", OLD.to_vec());
    change_a1(&mut rt, "first");
    press(&mut rt, "sheet-save");
    change_a1(&mut rt, "second");
    assert_eq!(sent(&rt).len(), 1);
    accept(&mut rt);
    assert_eq!(input(&rt, "A1"), "second");
    let request = sent(&rt).pop().unwrap();
    assert_eq!(request["path"], "/ws/old.xlsx");
    assert!(request["operations"].to_string().contains("second"));
}

#[test]
fn a_save_that_fails_keeps_the_changes() {
    let mut rt = open("old.xls", OLD.to_vec());
    change_a1(&mut rt, "x");
    rt.update(|s, _| s.dispatch(Action::Shell(ShellAction::CloseFilePreview)));
    settle(&mut rt);
    press(&mut rt, "sheet-save-leave");
    let error = json!({"kind": "write_failed", "message": "The disk is full."});
    reply(&mut rt, json!({"ok": false, "error": error}));
    assert!(text(&rt).contains("The disk is full."));
    assert_eq!(input(&rt, "A1"), "x");
    assert!(rt.state.sheet_has_edits());
    press(&mut rt, "sheet-stay");
    press(&mut rt, "sheet-save");
    assert_eq!(new_file(&rt).0, "old.xlsx");
}

#[test]
fn a_new_version_of_the_old_file_does_not_take_changes_away() {
    let mut rt = open("old.xls", OLD.to_vec());
    change_a1(&mut rt, "x");
    let params = json!({"path": "/ws/old.xls", "version": "v9"});
    rt.update(move |s, _| s.apply_workspace_file_changed("ws", &params));
    settle(&mut rt);
    assert_eq!(input(&rt, "A1"), "x");
    assert!(
        sheet(&rt)
            .error
            .as_ref()
            .unwrap()
            .contains("Someone else changed")
    );
    press(&mut rt, "sheet-close-notice");
    assert_eq!(sheet(&rt).error, None);
    press(&mut rt, "sheet-save");
    assert_eq!(new_file(&rt).0, "old.xlsx");
}

/// A large file is made in the background and handed over in a folder.
#[test]
fn a_large_workbook_is_saved_through_a_folder() {
    let noise = |i: u32| {
        format!(
            "{:x}",
            u128::from(i).wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060)
        )
    };
    let rows: Vec<Value> = (1..60_000)
        .map(|i| json!([noise(i), noise(i * 7)]))
        .collect();
    let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
    let ops = json!([{"op": "set", "range": "Data!A1", "values": rows}]);
    let file = edit_file(&blank, "a.xlsx", "a.xlsx", &parse_ops(&ops).unwrap(), None).unwrap();
    assert!(file.bytes.len() > 1024 * 1024);
    let mut rt = open("large.xls", file.bytes);
    rt.state.services.poll_waker = Some(Arc::new(|| {}));
    change_a1(&mut rt, "x");
    // Saving waits for the change that is still being made.
    press(&mut rt, "sheet-save");
    let start = Instant::now();
    while sent(&rt).is_empty() {
        assert!(start.elapsed().as_secs() < 120);
        std::thread::sleep(Duration::from_millis(5));
        settle(&mut rt);
    }
    let request = sent(&rt).pop().unwrap();
    let path = PathBuf::from(request["operations"][0]["path"].as_str().unwrap());
    let book = sheets::read(&new_file(&rt).1, "large.xlsx").unwrap();
    assert_eq!(first(&book), "x");
    // A failed save leaves nothing behind.
    let error = json!({"kind": "write_failed", "message": "No."});
    reply(&mut rt, json!({"ok": false, "error": error}));
    assert!(!path.exists());
}
