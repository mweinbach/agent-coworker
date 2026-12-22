//! The code of the macros is changed, saved, and taken back like anything else in a workbook.

use cowork_office::sheets::vba::sample::{with_macros, with_password, with_signature};
use cowork_office::sheets::vba::{self, ModuleKind};

use super::macros::{open_state, press, text};
use super::*;
use crate::views::preview::sheet::macros::Shown;

const CODE: &str = "Sub Fill()\n    Range(\"A1\").Value = 7\nEnd Sub\n\nSub Other()\nEnd Sub";

fn book() -> Vec<u8> {
    let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
    let modules = [
        ("ThisWorkbook", ModuleKind::Document, ""),
        ("Module1", ModuleKind::Standard, CODE),
        ("Person", ModuleKind::Class, "Public Name As String"),
    ];
    with_macros(&blank, &modules).unwrap()
}

fn open(bytes: Vec<u8>) -> Rt {
    open_state(state("book.xlsm", bytes))
}

/// Shows the code of the first macro.
fn open_code(bytes: Vec<u8>) -> Rt {
    let mut rt = open(bytes);
    press(&mut rt, "sheet-macros");
    press(&mut rt, "macro-view-0");
    rt
}

/// The code of a module in the open copy of the file.
fn source(rt: &Rt, module: &str) -> Option<String> {
    let project = vba::read_project(sheet(rt).file.bytes()).unwrap()?;
    let found = project.modules.into_iter().find(|m| m.name == module);
    found.map(|m| m.source)
}

fn typed_code(rt: &Rt) -> &str {
    match &sheet(rt).shown_macros {
        Some(Shown::Code(code)) => &code.text().unwrap().text,
        _ => panic!("the code is shown"),
    }
}

#[test]
fn typed_code_is_saved_as_one_step_and_undone_in_the_workbook() {
    let mut rt = open_code(book());
    let before = sheet(&rt).file.bytes().clone();
    // The keyboard is in the code, at the macro, and Return keeps the indent.
    key(&mut rt, Key::End, NONE);
    key(&mut rt, Key::Enter, NONE);
    write_text(&mut rt, "    Beep");
    key(&mut rt, Key::Enter, NONE);
    write_text(&mut rt, "Beep");
    assert!(
        typed_code(&rt).starts_with("Sub Fill()\n    Beep\n    Beep\n    Range"),
        "{}",
        typed_code(&rt)
    );
    assert!(rt.state.sheet_has_edits() && sent(&rt).is_empty());
    key(&mut rt, Key::Command('s'), CMD);
    assert_eq!(source(&rt, "Module1").unwrap(), typed_code(&rt));
    assert_eq!((sheet(&rt).undo.len(), sent(&rt).len()), (1, 1));
    let request = &sent(&rt)[0];
    assert_eq!(request["expectedFileVersion"], json!("v0"));
    assert_eq!(request["operations"][0]["operation"]["op"], "change_macros");
    saved(&mut rt, "v1");
    assert!(!rt.state.sheet_has_edits());
    // Saving again changes nothing.
    key(&mut rt, Key::Command('s'), CMD);
    assert_eq!(sent(&rt).len(), 1);
    press(&mut rt, "macro-close");
    assert!(sheet(&rt).shown_macros.is_none());
    key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(*sheet(&rt).file.bytes(), before);
    press(&mut rt, "sheet-macros");
    press(&mut rt, "macro-view-0");
    assert_eq!(typed_code(&rt), CODE);
}

#[test]
fn undo_in_the_editor_takes_back_typing_and_not_the_workbook() {
    let mut rt = open_code(book());
    write_text(&mut rt, "' ");
    assert!(typed_code(&rt).starts_with("' Sub"));
    while typed_code(&rt) != CODE {
        assert!(typed_code(&rt).starts_with('\''), "{}", typed_code(&rt));
        key(&mut rt, Key::Command('z'), CMD);
    }
    assert!(sheet(&rt).undo.is_empty() && !rt.state.sheet_has_edits());
}

#[test]
fn a_mistake_is_shown_at_its_line_before_saving() {
    let mut rt = open_code(book());
    write_text(&mut rt, "If x\n");
    key(&mut rt, Key::Enter, NONE);
    assert!(text(&rt).contains("Line 1: "), "{}", text(&rt));
    // A macro next to it does not run, and Go to line leads to the mistake.
    let runs = sheet(&rt).shown_macros.is_some();
    key(&mut rt, Key::Function(5), NONE);
    assert!(runs && matches!(sheet(&rt).shown_macros, Some(Shown::Code(_))));
    assert!(sent(&rt).is_empty());
    press(&mut rt, "macro-go-to-line");
    let Some(Shown::Code(code)) = &sheet(&rt).shown_macros else {
        panic!("the code is shown");
    };
    assert_eq!(code.text().unwrap().focus, 0);
    // It can be saved all the same.
    press(&mut rt, "macro-save");
    assert!(source(&rt, "Module1").unwrap().starts_with("If x"));
}

#[test]
fn code_that_is_not_saved_is_not_lost_without_a_question() {
    let mut rt = open_code(book());
    write_text(&mut rt, "' new ");
    key(&mut rt, Key::Escape, NONE);
    assert!(text(&rt).contains("Save the changes to the code?"));
    press(&mut rt, "macro-keep-editing");
    // Other modules keep what was typed in this one.
    press(&mut rt, "macro-module-Person");
    assert_eq!(typed_code(&rt), "Public Name As String");
    write_text(&mut rt, "' too ");
    press(&mut rt, "macro-module-Module1");
    assert!(typed_code(&rt).starts_with("' new Sub"));
    press(&mut rt, "macro-close");
    press(&mut rt, "macro-save-first");
    assert!(sheet(&rt).shown_macros.is_none());
    assert_eq!(
        source(&rt, "Person").unwrap(),
        "' too Public Name As String"
    );
    assert!(source(&rt, "Module1").unwrap().starts_with("' new Sub"));
    assert_eq!(sheet(&rt).undo.len(), 1);

    press(&mut rt, "sheet-macros");
    press(&mut rt, "macro-view-0");
    write_text(&mut rt, "gone ");
    press(&mut rt, "macro-back");
    press(&mut rt, "macro-give-up");
    assert!(matches!(sheet(&rt).shown_macros, Some(Shown::List)));
    assert!(!rt.state.sheet_has_edits() || sheet(&rt).saves());
    assert_eq!(sheet(&rt).undo.len(), 1);
}

#[test]
fn leaving_the_file_saves_the_code_first() {
    let mut rt = open_code(book());
    write_text(&mut rt, "' new ");
    rt.update(|s, _| s.dispatch(Action::Shell(ShellAction::CloseFilePreview)));
    settle(&mut rt);
    assert!(view(&rt.state).is_none());
    let change = &sent(&rt)[0]["operations"][0]["operation"]["changes"][0];
    assert!(change["code"].as_str().unwrap().starts_with("' new Sub"));
}

#[test]
fn modules_are_added_renamed_and_deleted() {
    let mut rt = open_code(book());
    write_text(&mut rt, "' kept ");
    press(&mut rt, "macro-new-module");
    // A name that is taken stays in its field with the reason.
    write_text(&mut rt, "Person");
    key(&mut rt, Key::Enter, NONE);
    assert!(sheet(&rt).error.is_some() && rt.find("macro-give-name").is_some());
    key(&mut rt, Key::Command('a'), CMD);
    write_text(&mut rt, "Tools");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(source(&rt, "Tools").as_deref(), Some(""));
    assert_eq!(typed_code(&rt), "");
    // The keyboard goes to the new module.
    write_text(&mut rt, "' tools");
    press(&mut rt, "macro-rename");
    write_text(&mut rt, "Helpers");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(source(&rt, "Tools"), None);
    assert_eq!(source(&rt, "Helpers").as_deref(), Some("' tools"));
    assert_eq!(typed_code(&rt), "' tools");
    press(&mut rt, "macro-delete");
    assert!(text(&rt).contains("Delete Helpers with all its code?"));
    press(&mut rt, "macro-delete-now");
    assert_eq!(source(&rt, "Helpers"), None);
    assert_eq!(sheet(&rt).undo.len(), 3);
    assert!(source(&rt, "Module1").unwrap().starts_with("' kept Sub"));
    // The module of the workbook belongs to it.
    press(&mut rt, "macro-module-ThisWorkbook");
    assert!(rt.find("macro-delete").is_none() && rt.find("macro-rename").is_none());
}

#[test]
fn run_saves_and_asks_about_the_macro_at_the_caret() {
    let mut rt = open_code(book());
    assert!(text(&rt).contains("Run Fill"));
    for _ in 0..4 {
        key(&mut rt, Key::Down, NONE);
    }
    assert!(text(&rt).contains("Run Other"));
    for _ in 0..3 {
        key(&mut rt, Key::Up, NONE);
    }
    key(&mut rt, Key::End, NONE);
    write_text(&mut rt, "5");
    key(&mut rt, Key::Function(5), NONE);
    assert!(text(&rt).contains("Run Module1.Fill in book.xlsm?"));
    assert_eq!(input(&rt, "A1"), "");
    // Cancel leads back to the same place in the code.
    press(&mut rt, "macro-cancel");
    assert!(typed_code(&rt).contains("Value = 75"));
    press(&mut rt, "macro-run-here");
    press(&mut rt, "macro-start");
    super::macros::work(&mut rt);
    assert_eq!(input(&rt, "A1"), "75");
    assert_eq!(sheet(&rt).undo.len(), 2);
}

#[test]
fn find_goes_through_the_matches_of_the_module() {
    let mut rt = open_code(book());
    key(&mut rt, Key::Command('f'), CMD);
    write_text(&mut rt, "sub");
    let place = |rt: &Rt| match &sheet(rt).shown_macros {
        Some(Shown::Code(code)) => code.text().unwrap().range(),
        _ => panic!("the code is shown"),
    };
    assert!(text(&rt).contains("1 of 4"), "{}", text(&rt));
    assert_eq!(place(&rt), (0, 3));
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(&CODE[place(&rt).0 - 4..place(&rt).1], "End Sub");
    key(&mut rt, Key::Enter, SHIFT);
    key(&mut rt, Key::Enter, SHIFT);
    assert!(text(&rt).contains("4 of 4"));
    key(&mut rt, Key::Escape, NONE);
    // The search is closed, the code is not.
    assert!(rt.find("macro-find-bar").is_none());
    assert_eq!(typed_code(&rt), CODE);
}

#[test]
fn a_find_far_away_scrolls_the_code() {
    let lines: String = (0..300).map(|n| format!("' line {n}\n")).collect();
    let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
    let code = format!("Sub Fill()\nEnd Sub\n{lines}' needle");
    let modules = [("Module1", ModuleKind::Standard, &*code)];
    let mut rt = open_code(with_macros(&blank, &modules).unwrap());
    key(&mut rt, Key::Command('f'), CMD);
    write_text(&mut rt, "needle");
    rt.frame(1.0);
    let (caret, _) = rt.presented("macro-code-scroll").unwrap();
    let shown = rt.find("macro-match").map(|(_, y)| y);
    assert!(
        shown.is_some_and(|y| y > caret[1] && y < caret[1] + caret[3]),
        "{shown:?} {caret:?}"
    );
}

#[test]
fn protected_code_opens_with_its_password_only() {
    let mut rt = open_code(with_password(&book(), "Tür-7").unwrap());
    assert!(text(&rt).contains("The code in book.xlsm is protected"));
    assert!(!text(&rt).contains("Sub Fill"));
    write_text(&mut rt, "tür-7");
    key(&mut rt, Key::Enter, NONE);
    assert!(text(&rt).contains("That is not the password."));
    assert!(!text(&rt).contains("tür-7"));
    write_text(&mut rt, "Tür-7");
    key(&mut rt, Key::Enter, NONE);
    assert_eq!(typed_code(&rt), CODE);
    write_text(&mut rt, "' new ");
    key(&mut rt, Key::Command('s'), CMD);
    assert!(source(&rt, "Module1").unwrap().starts_with("' new Sub"));
    // It stays protected, but is not asked for again while the file is open.
    assert!(
        vba::read_lock(sheet(&rt).file.bytes())
            .unwrap()
            .refusal(None)
            .is_some()
    );
    press(&mut rt, "macro-back");
    press(&mut rt, "macro-view-0");
    assert!(typed_code(&rt).starts_with("' new Sub"));
    // Macros run without the password, as in Excel.
    let mut rt = open(with_password(&book(), "Tür-7").unwrap());
    press(&mut rt, "sheet-macros");
    press(&mut rt, "macro-run-0");
    press(&mut rt, "macro-start");
    super::macros::work(&mut rt);
    assert_eq!(input(&rt, "A1"), "7");
}

#[test]
fn signed_code_can_be_typed_into_only_after_a_yes() {
    let mut rt = open_code(with_signature(&book()).unwrap());
    assert!(text(&rt).contains("digital signature"));
    write_text(&mut rt, "' new ");
    assert_eq!(typed_code(&rt), CODE);
    assert!(rt.find("macro-save").is_none() && rt.find("macro-delete").is_none());
    press(&mut rt, "macro-unsign");
    write_text(&mut rt, "' new ");
    key(&mut rt, Key::Command('s'), CMD);
    assert!(source(&rt, "Module1").unwrap().starts_with("' new Sub"));
    assert!(!has_signature(&rt));
    press(&mut rt, "macro-close");
    key(&mut rt, Key::Command('z'), CMD);
    assert!(has_signature(&rt));
}

fn has_signature(rt: &Rt) -> bool {
    cowork_office::sheets::edit::has_signed_macros(sheet(rt).file.bytes())
}

#[test]
fn a_workbook_without_macros_gets_its_first_one_in_place() {
    let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
    let mut rt = open(cowork_office::sheets::edit::allow_macros(&blank).unwrap());
    assert!(sheet(&rt).macros.is_none());
    press(&mut rt, "sheet-macros");
    assert!(text(&rt).contains("This file has no macros yet."));
    press(&mut rt, "macro-add-first");
    assert!(typed_code(&rt).starts_with("Sub Macro1()"));
    write_text(&mut rt, "Beep");
    assert!(typed_code(&rt).contains("\n    Beep\n"));
}

#[test]
fn the_first_macro_of_an_xlsx_goes_into_a_copy() {
    let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
    let mut rt = open_state(state("book.xlsx", blank));
    click(&mut rt, "B1");
    write_text(&mut rt, "typed");
    rt.update(crate::views::preview::sheet::macros::ask_first);
    settle(&mut rt);
    assert!(text(&rt).contains("book.xlsx stays as it is"));
    press(&mut rt, "macro-save-copy");
    // The typed value is saved into the .xlsx first, and the copy is made of that.
    assert_eq!(sent(&rt).len(), 1);
    assert_eq!(sent(&rt)[0].get("saveAs"), None);
    saved(&mut rt, "v1");
    for (at, name, result) in [
        (
            1,
            "book.xlsm",
            json!({"ok": false, "error": {"kind": "already_exists", "message": "taken"}}),
        ),
        (2, "book 2.xlsm", json!({"ok": true, "version": "n1"})),
    ] {
        let request = sent(&rt)[at].clone();
        assert_eq!(
            (&request["saveAs"], &request["path"]),
            (&json!(name), &json!("/ws/book.xlsx"))
        );
        assert_eq!(request["expectedFileVersion"], json!("v1"));
        let id = last_request(&rt);
        rt.update(move |s, _| {
            assert!(s.handle_spreadsheet_response("ws", id, PATCH, Ok(&result)));
        });
        settle(&mut rt);
    }
    let opened = rt.state.services.emitted_native_commands.iter().any(
        |c| matches!(c, NativeCommand::ReadFilePreview { path, .. } if path == "/ws/book 2.xlsm"),
    );
    assert!(opened);
    // The copy opens with its code.
    let plain = blank_xlsx(&["Data".to_owned()]).unwrap();
    let ops = json!([{"op": "change_macros", "changes": [
        {"action": "add", "name": "Module1", "code": "Sub Macro1()\n    \nEnd Sub\n"}]}]);
    let copy = edit_file(&plain, "a.xlsx", "a.xlsm", &parse_ops(&ops).unwrap(), None).unwrap();
    let mut data = read_spreadsheet(Path::new("book 2.xlsm"), copy.bytes, false).unwrap();
    data.file_version = Some(json!("n1"));
    rt.update(move |s, _| {
        s.active_file_preview = Some(FilePreviewState {
            workspace_id: "ws".into(),
            path: "/ws/book 2.xlsm".into(),
            spreadsheet: Some(data),
            ..Default::default()
        });
        s.sync_preview_ui();
    });
    settle(&mut rt);
    settle(&mut rt);
    assert!(typed_code(&rt).starts_with("Sub Macro1()"));
    write_text(&mut rt, "Beep");
    assert!(
        typed_code(&rt).contains("\n    Beep"),
        "{}",
        typed_code(&rt)
    );
}

pub(super) fn last_request(rt: &Rt) -> u64 {
    let commands = rt.state.services.emitted_ws_commands.iter().rev();
    let mut ids = commands.filter_map(|c| match c {
        WsCommand::SendRequest {
            request_id, method, ..
        } if method == PATCH => Some(*request_id),
        _ => None,
    });
    ids.next().unwrap()
}

#[test]
fn a_large_workbook_saves_code_in_the_background_and_then_runs() {
    let rows: Vec<Value> = (0..=MAX_IMMEDIATE_CELLS).map(|i| json!([i, i])).collect();
    let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
    let ops = json!([{"op": "set", "range": "Data!A1", "values": rows}]);
    let file = edit_file(&blank, "a.xlsx", "a.xlsx", &parse_ops(&ops).unwrap(), None).unwrap();
    let modules = [("Module1", ModuleKind::Standard, CODE)];
    let mut state = state("book.xlsm", with_macros(&file.bytes, &modules).unwrap());
    state.services.poll_waker = Some(Arc::new(|| {}));
    let mut rt = open_state(state);
    press(&mut rt, "sheet-macros");
    press(&mut rt, "macro-view-0");
    write_text(&mut rt, "' new\n");
    press_key(&mut rt, Key::Enter, NONE);
    press_key(&mut rt, Key::Function(5), NONE);
    assert!(sheet(&rt).job.is_some());
    // Typing goes on while the change is made, and then the macro does not run on old code.
    type_ahead(&mut rt, "' more");
    press_key(&mut rt, Key::Enter, NONE);
    wait(&mut rt);
    assert!(typed_code(&rt).contains("' more") && rt.state.sheet_has_edits());
    press_key(&mut rt, Key::Down, NONE);
    press_key(&mut rt, Key::Function(5), NONE);
    wait(&mut rt);
    assert!(text(&rt).contains("Run Module1.Fill in book.xlsm?"));
    assert!(source(&rt, "Module1").unwrap().contains("' more"));
}

#[test]
fn a_refused_save_keeps_the_code_and_says_why() {
    let mut rt = open_code(book());
    write_text(&mut rt, "' mine ");
    // Somebody else changes the file while the code is typed.
    let other = with_password(&book(), "x").unwrap();
    rt.update(move |s, _| {
        let mut data = read_spreadsheet(Path::new("book.xlsm"), other, false).unwrap();
        data.file_version = Some(json!("v1"));
        s.active_file_preview.as_mut().unwrap().spreadsheet = Some(data);
        s.sync_preview_ui();
    });
    settle(&mut rt);
    assert!(typed_code(&rt).starts_with("' mine Sub"));
    assert!(rt.find("macro-trouble").is_some());
    key(&mut rt, Key::Command('s'), CMD);
    assert_eq!(sent(&rt)[0]["expectedFileVersion"], json!("v0"));
    let refusal = json!({"ok": false, "error": {"message": "The file changed."}});
    answer(&mut rt, Ok(refusal));
    assert!(text(&rt).contains("The file changed."));
    assert!(typed_code(&rt).starts_with("' mine Sub"));
    assert!(rt.state.sheet_has_edits() && !rt.state.can_leave_sheet());
    // The sheet has the ways out.
    press(&mut rt, "macro-close");
    assert!(rt.find("sheet-retry").is_some() && rt.find("sheet-reload").is_some());
}

#[test]
fn code_of_a_file_that_can_only_be_read_is_shown_but_not_changed() {
    let mut state = state("book.xlsm", book());
    state.preview_ui.sheet = None;
    let preview = state.active_file_preview.as_mut().unwrap();
    preview.spreadsheet.as_mut().unwrap().is_read_only = true;
    state.sync_preview_ui();
    let mut rt = open_state(state);
    press(&mut rt, "sheet-macros");
    press(&mut rt, "macro-view-0");
    write_text(&mut rt, "' new ");
    key(&mut rt, Key::Command('s'), CMD);
    key(&mut rt, Key::Function(5), NONE);
    assert_eq!(typed_code(&rt), CODE);
    for name in ["save", "run-here", "rename", "delete", "new-module"] {
        assert!(rt.find(&format!("macro-{name}")).is_none(), "{name}");
    }
    assert!(sent(&rt).is_empty() && !rt.state.sheet_has_edits());
}

#[test]
fn the_buttons_stay_in_view_in_a_low_window() {
    let lines: String = (0..300).map(|n| format!("' line {n}\n")).collect();
    let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
    let code = format!("{lines}Sub Fill()\nEnd Sub ' needle");
    let modules = [("Module1", ModuleKind::Standard, &*code)];
    let state = state("book.xlsm", with_macros(&blank, &modules).unwrap());
    let mut rt = super::macros::open_window(state, (900.0, 420.0));
    press(&mut rt, "sheet-macros");
    press(&mut rt, "macro-view-0");
    // Only frames from here on, as in a window that nobody touches.
    for _ in 0..4 {
        rt.frame(1.0);
    }
    let (save, _) = rt.presented("macro-save").unwrap();
    assert!(save[1] + save[3] <= 420.0, "{save:?}");
    let (pane, _) = rt.presented("macro-code-scroll").unwrap();
    assert!(pane[3] > 100.0 && pane[1] + pane[3] < save[1], "{pane:?}");
    // The macro is far down, so the code is scrolled to it.
    assert!(text(&rt).contains("Run Fill"));
    let (code, _) = rt.presented("macro-code").unwrap();
    assert!(code[1] < -5000.0, "{code:?}");
    // The last line can be reached.
    key(&mut rt, Key::Command('f'), CMD);
    write_text(&mut rt, "needle");
    for _ in 0..4 {
        rt.frame(1.0);
    }
    let (pane, _) = rt.presented("macro-code-scroll").unwrap();
    let (_, y) = rt.find("macro-match").unwrap();
    assert!(y > pane[1] && y < pane[1] + pane[3], "{y} {pane:?}");
}
