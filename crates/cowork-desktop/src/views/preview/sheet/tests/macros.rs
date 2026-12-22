//! Macros are listed, read, and run only after a yes, and what they change is one step.

use cowork_office::sheets::vba::{self, ModuleKind, sample::with_macros};
use rune::Cx;

use super::*;
use crate::theme;
use crate::views::preview::sheet::macros::Shown;

const CODE: &str = r#"
Public Sub Fill()
    Range("A1:B2").Value = 7
    Range("B2").Select
End Sub

Sub Ask()
    Dim name As String
    name = InputBox("Your name?", "Hello", "nobody")
    If MsgBox("Write " & name & "?", vbYesNo + vbDefaultButton2, "Sure?") = vbYes Then Range("A1").Value = name
    Debug.Print "asked " & name
End Sub

Sub Forever()
    Range("A1").Value = "never"
    Do
        DoEvents
    Loop
End Sub

Sub Broken()
    Range("A1").Value = "half"
    Debug.Print "before"
    Err.Raise 5
End Sub

Sub Quietly()
    On Error Resume Next
    Shell "calc.exe"
End Sub

Private Sub Hidden()
End Sub
"#;

const EVENTS: &str = r#"
Private Sub Workbook_Open()
    Worksheets(1).Range("A1").Value = "opened"
End Sub

Sub Auto_Open()
    Worksheets(1).Range("A1").Value = "opened"
End Sub
"#;

fn root(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let (k, t) = theme::build_kit(s.effective_dark(cx.system_dark()), false, false);
    cx.foreground(t.text_base);
    cx.web_focus();
    let mut layer = Vec::new();
    push_menus(s, &k, &t, &mut layer);
    rune_kit::root(render_spreadsheet_preview(s, &k, &t), layer)
}

fn file(values: Value) -> Vec<u8> {
    let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
    let ops = json!([{"op": "set", "range": "Data!A1", "values": values}]);
    let file = edit_file(&blank, "a.xlsx", "a.xlsx", &parse_ops(&ops).unwrap(), None).unwrap();
    let modules = [
        ("ThisWorkbook", ModuleKind::Document, EVENTS),
        ("Module1", ModuleKind::Standard, CODE),
    ];
    with_macros(&file.bytes, &modules).unwrap()
}

pub(super) fn open_state(state: AppState) -> Rt {
    open_window(state, (900.0, 700.0))
}

pub(super) fn open_window(state: AppState, size: (f32, f32)) -> Rt {
    let mut rt = Runtime::new(state, root, size, rune::Env::new(true, 1.0));
    settle(&mut rt);
    settle(&mut rt);
    rt
}

fn open_book(values: Value) -> Rt {
    open_state(state("book.xlsm", file(values)))
}

pub(super) fn press(rt: &mut Rt, key: &str) {
    let at = rt.find(key).unwrap_or_else(|| panic!("{key} is shown"));
    drag(rt, at, at);
}

pub(super) fn text(rt: &Rt) -> String {
    rt.accessibility_json().to_string()
}

/// Lets the macro work until it asks something or ends.
pub(super) fn work(rt: &mut Rt) {
    let start = Instant::now();
    while let Some(Shown::Run(run)) = &sheet(rt).shown_macros
        && run.asked.is_none()
    {
        assert!(start.elapsed().as_secs() < 60, "the macro takes too long");
        std::thread::sleep(Duration::from_millis(1));
        rt.update(|s, tx| {
            poll(s, tx);
        });
    }
    settle(rt);
}

/// Starts a macro the way a person does.
fn start(rt: &mut Rt, name: &str) {
    let list = &sheet(rt).macros.as_ref().unwrap().list;
    let index = list.iter().position(|m| m.name == name).unwrap();
    press(rt, "sheet-macros");
    press(rt, &format!("macro-run-{index}"));
    assert!(sheet(rt).undo.is_empty() && !sheet(rt).runs_macro());
    press(rt, "macro-start");
    work(rt);
}

#[test]
fn nothing_runs_until_a_person_starts_it_and_says_yes() {
    let plain = workbook(json!([["a"]]));
    assert!(plain.find("sheet-macros").is_none());

    let mut rt = open_book(json!([["a", "b"]]));
    let before = sheet(&rt).file.bytes().clone();
    // Neither opening the file nor changing it runs its events.
    assert_eq!(input(&rt, "A1"), "a");
    press(&mut rt, "sheet-macros");
    assert!(text(&rt).contains("Macros in book.xlsm"));
    let list = &sheet(&rt).macros.as_ref().unwrap().list;
    let names: Vec<&str> = list.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(
        names,
        ["Auto_Open", "Fill", "Ask", "Forever", "Broken", "Quietly"]
    );
    press(&mut rt, "macro-run-1");
    assert!(text(&rt).contains("Run Module1.Fill in book.xlsm?"));
    // Return presses the safe button, which has the keyboard.
    key(&mut rt, Key::Enter, NONE);
    assert!(sheet(&rt).shown_macros.is_none());
    assert_eq!(*sheet(&rt).file.bytes(), before);
    assert!(sent(&rt).is_empty());
}

#[test]
fn what_a_macro_changes_is_one_step_and_one_save() {
    let mut rt = open_book(json!([["a", "b"]]));
    start(&mut rt, "Fill");
    assert!(sheet(&rt).shown_macros.is_none());
    assert_eq!(
        (input(&rt, "A1"), input(&rt, "B2")),
        ("7".into(), "7".into())
    );
    assert_eq!(chosen(&rt), "B2");
    assert_eq!(rt.state.toasts.len(), 1);
    assert_eq!((sheet(&rt).undo.len(), sent(&rt).len()), (1, 1));
    assert_eq!(sent(&rt)[0]["expectedFileVersion"], json!("v0"));
    saved(&mut rt, "v1");
    // The keyboard belongs to the cells again.
    key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(
        (input(&rt, "A1"), input(&rt, "B1")),
        ("a".into(), "b".into())
    );
    let code = |bytes: &[u8]| vba::read_project(bytes).unwrap().unwrap();
    assert_eq!(code(sheet(&rt).file.bytes()), code(&file(json!([["a"]]))));
}

#[test]
fn a_macro_works_on_a_workbook_that_is_changed_in_the_background() {
    let rows: Vec<Value> = (0..=MAX_IMMEDIATE_CELLS).map(|i| json!([i, i])).collect();
    let mut rt = open_book(json!(rows));
    rt.state.services.poll_waker = Some(Arc::new(|| {}));
    let before = sheet(&rt).file.bytes().clone();
    // The macro waits for a change that is still being made.
    click(&mut rt, "C1");
    type_ahead(&mut rt, "typed");
    press_key(&mut rt, Key::Enter, NONE);
    assert!(sheet(&rt).job.is_some());
    start_after_edit(&mut rt, 1);
    wait(&mut rt);
    assert_eq!(
        (input(&rt, "A1"), input(&rt, "C1"), input(&rt, "B3")),
        ("7".into(), "typed".into(), "2".into())
    );
    assert_eq!(sheet(&rt).undo.len(), 2);
    for _ in 0..2 {
        press_key(&mut rt, Key::Command('z'), CMD);
        wait(&mut rt);
    }
    assert_eq!(*sheet(&rt).file.bytes(), before);
}

#[test]
fn a_typed_value_is_finished_before_a_macro_runs() {
    let mut rt = open_book(json!([["a", "b"]]));
    click(&mut rt, "C1");
    write_text(&mut rt, "typed");
    start_after_edit(&mut rt, 1);
    assert_eq!(
        (input(&rt, "A1"), input(&rt, "C1")),
        ("7".into(), "typed".into())
    );
    assert_eq!(sheet(&rt).undo.len(), 2);
}

fn start_after_edit(rt: &mut Rt, index: usize) {
    press(rt, "sheet-macros");
    press(rt, &format!("macro-run-{index}"));
    press(rt, "macro-start");
    work(rt);
}

#[test]
fn questions_and_messages_are_dialogs_that_name_the_macro() {
    let mut rt = open_book(json!([["a"]]));
    start(&mut rt, "Ask");
    let shown = text(&rt);
    assert!(shown.contains("Your name?") && shown.contains("Hello"));
    assert!(shown.contains("Shown by the macro Module1.Ask in book.xlsm"));
    // The whole suggestion is selected, so typing replaces it.
    write_text(&mut rt, "Ada");
    key(&mut rt, Key::Enter, NONE);
    work(&mut rt);
    assert!(text(&rt).contains("Write Ada?"));
    press(&mut rt, "macro-button-0");
    work(&mut rt);
    assert_eq!(input(&rt, "A1"), "Ada");
    assert!(matches!(sheet(&rt).shown_macros, Some(Shown::Report(_))));
    assert!(text(&rt).contains("asked Ada"));
    key(&mut rt, Key::Escape, NONE);
    assert!(sheet(&rt).shown_macros.is_none());
}

#[test]
fn return_presses_the_default_button_and_escape_cancels_a_question() {
    let mut rt = open_book(json!([["a"]]));
    start(&mut rt, "Ask");
    key(&mut rt, Key::Escape, NONE);
    work(&mut rt);
    assert!(text(&rt).contains("Write ?"));
    // Yes and No have no Cancel, so Escape is no answer.
    key(&mut rt, Key::Escape, NONE);
    assert!(sheet(&rt).runs_macro());
    key(&mut rt, Key::Enter, NONE);
    work(&mut rt);
    assert!(text(&rt).contains("Module1.Ask is done"));
    assert_eq!(input(&rt, "A1"), "a");
    assert!(sheet(&rt).undo.is_empty());
}

#[test]
fn stop_ends_a_macro_and_leaves_the_workbook_alone() {
    let mut rt = open_book(json!([["a"]]));
    press(&mut rt, "sheet-macros");
    press(&mut rt, "macro-run-3");
    press(&mut rt, "macro-start");
    assert!(sheet(&rt).runs_macro());
    assert!(rt.state.sheet_has_edits() && !rt.state.can_leave_sheet());
    // Only Stop ends it.
    key(&mut rt, Key::Escape, NONE);
    let outside = (4.0, 4.0);
    drag(&mut rt, outside, outside);
    assert!(sheet(&rt).runs_macro());
    press(&mut rt, "macro-stop");
    work(&mut rt);
    assert!(text(&rt).contains("You stopped Module1.Forever"));
    assert!(text(&rt).contains("Nothing in the workbook was changed."));
    assert_eq!(input(&rt, "A1"), "a");
    assert!(sheet(&rt).undo.is_empty() && sent(&rt).is_empty());
}

#[test]
fn stop_works_while_the_macro_waits_for_an_answer() {
    let mut rt = open_book(json!([["a"]]));
    start(&mut rt, "Ask");
    press(&mut rt, "macro-stop");
    work(&mut rt);
    assert!(text(&rt).contains("You stopped Module1.Ask"));
    assert!(sheet(&rt).undo.is_empty());
}

#[test]
fn an_error_says_where_it_happened_and_changes_nothing() {
    let mut rt = open_book(json!([["a"]]));
    start(&mut rt, "Broken");
    let shown = text(&rt);
    assert!(shown.contains("Module1, line 24: Invalid procedure call or argument. (error 5)"));
    assert!(shown.contains("before"));
    assert_eq!(input(&rt, "A1"), "a");
    assert!(sheet(&rt).undo.is_empty() && sent(&rt).is_empty());
    press(&mut rt, "macro-view");
    let Some(Shown::Code(code)) = &sheet(&rt).shown_macros else {
        panic!("the code is shown");
    };
    let caret = code.text().map(|t| t.line_of_byte(t.focus));
    assert_eq!((&*code.module, caret), ("Module1", Some(23)));
}

#[test]
fn what_a_macro_was_refused_is_reported() {
    let mut rt = open_book(json!([["a"]]));
    start(&mut rt, "Quietly");
    assert!(text(&rt).contains("Shell"), "{}", text(&rt));
}

#[test]
fn a_file_that_changed_meanwhile_is_not_overwritten() {
    let mut rt = open_book(json!([["a"]]));
    start(&mut rt, "Ask");
    let mut data =
        read_spreadsheet(Path::new("book.xlsm"), file(json!([["theirs"]])), false).unwrap();
    data.file_version = Some(json!("v9"));
    rt.update(move |s, _| {
        s.active_file_preview.as_mut().unwrap().spreadsheet = Some(data);
        s.sync_preview_ui();
    });
    settle(&mut rt);
    assert!(sheet(&rt).runs_macro());
    key(&mut rt, Key::Enter, NONE);
    work(&mut rt);
    press(&mut rt, "macro-button-0");
    work(&mut rt);
    assert!(text(&rt).contains("This file changed somewhere else"));
    assert!(sheet(&rt).undo.is_empty() && sent(&rt).is_empty());
    // The new version is read, and the report stays.
    assert_eq!(reads(&rt), 1);
}

#[test]
fn a_file_that_can_only_be_read_shows_its_macros_without_running_them() {
    let mut state = state("book.xlsm", file(json!([["a"]])));
    state.preview_ui.sheet = None;
    let preview = state.active_file_preview.as_mut().unwrap();
    preview.spreadsheet.as_mut().unwrap().is_read_only = true;
    state.sync_preview_ui();
    let mut rt = open_state(state);
    press(&mut rt, "sheet-macros");
    assert!(text(&rt).contains("This file is read-only"));
    press(&mut rt, "macro-run-1");
    assert!(matches!(sheet(&rt).shown_macros, Some(Shown::List)));
    press(&mut rt, "macro-all-code");
    assert!(text(&rt).contains("Workbook_Open"));
    press(&mut rt, "macro-module-Module1");
    assert!(text(&rt).contains("Public Sub Fill()"));
}

#[test]
fn a_button_on_the_sheet_asks_before_it_runs_its_macro() {
    use cowork_office::sheets::model::{Anchor, AnchorPoint, MacroButton};
    let mut state = state("book.xlsm", file(json!([["a"]])));
    let preview = state.active_file_preview.as_mut().unwrap();
    let book = &mut preview.spreadsheet.as_mut().unwrap().book;
    let button = |row: u32, name: &str| MacroButton {
        macro_name: name.into(),
        text: "Go".into(),
        anchor: Anchor {
            from: AnchorPoint {
                row,
                col: 3,
                ..Default::default()
            },
            to: None,
            size: Some((60.0, 24.0)),
        },
        is_drawing: false,
    };
    Arc::make_mut(book).sheets[0].buttons = vec![button(2, "Fill"), button(6, "Gone")];
    state.preview_ui.sheet = None;
    state.sync_preview_ui();
    let mut rt = open_state(state);
    press(&mut rt, "sheet-button-1-0");
    assert!(text(&rt).contains("There is no macro"));
    key(&mut rt, Key::Enter, NONE);
    press(&mut rt, "sheet-button-0-0");
    assert!(text(&rt).contains("Run Module1.Fill in book.xlsm?"));
    assert_eq!(input(&rt, "A1"), "a");
    press(&mut rt, "macro-start");
    work(&mut rt);
    assert_eq!(input(&rt, "A1"), "7");
}

#[test]
fn a_shape_with_a_macro_runs_it_with_one_button_and_is_chosen_with_the_other() {
    use cowork_office::sheets::model::{Anchor, AnchorPoint, Drawing, DrawingKind, MacroButton};
    let mut state = state("book.xlsm", file(json!([["a"]])));
    let preview = state.active_file_preview.as_mut().unwrap();
    let book = &mut preview.spreadsheet.as_mut().unwrap().book;
    let anchor = Anchor {
        from: AnchorPoint {
            row: 3,
            col: 2,
            ..Default::default()
        },
        to: None,
        size: Some((90.0, 40.0)),
    };
    let sheet_model = &mut Arc::make_mut(book).sheets[0];
    sheet_model.drawings.push(Drawing {
        name: "Arrow".into(),
        anchor,
        kind: DrawingKind::Shape {
            text: "Go".into(),
            fill: None,
            line: None,
            ellipse: false,
            color: None,
        },
    });
    sheet_model.buttons.push(MacroButton {
        macro_name: "Module1.Fill".into(),
        text: "Go".into(),
        anchor,
        is_drawing: true,
    });
    state.preview_ui.sheet = None;
    state.sync_preview_ui();
    let mut rt = open_state(state);
    let at = rt.find("sheet-button-0-0").unwrap();
    drag(&mut rt, at, at);
    assert!(text(&rt).contains("Run Module1.Fill in book.xlsm?"));
    assert!(sheet(&rt).picked.is_none());
    key(&mut rt, Key::Escape, NONE);
    rt.pointer_move(at.0, at.1);
    rt.secondary_down(at.0, at.1);
    rt.secondary_up(at.0, at.1);
    settle(&mut rt);
    assert!(sheet(&rt).picked.is_some());
    assert!(matches!(sheet(&rt).menu, Some(Menu::Drawing { .. })));
    // It can be moved now, so it does not run its macro.
    assert!(rt.find("sheet-button-0-0").is_none());
}

#[test]
fn every_button_can_be_reached_in_a_small_window() {
    let mut rt = Runtime::new(
        state("book.xlsm", file(json!([["a"]]))),
        root,
        (420.0, 320.0),
        rune::Env::new(true, 1.0),
    );
    settle(&mut rt);
    settle(&mut rt);
    rt.update(|s, tx| {
        crate::views::preview::sheet::macros::open(s, tx);
        tx.focus_when_shown("macro-close", false);
    });
    rt.frame(1.0);
    rt.update(|_, tx| tx.scroll_into_view("macro-close"));
    rt.frame(1.0);
    rt.frame(1.0);
    let (_, y) = rt.find("macro-close").unwrap();
    assert!(y < 320.0, "{y}");
}

#[test]
fn closing_the_editor_stops_the_macro() {
    let mut rt = open_book(json!([["a"]]));
    press(&mut rt, "sheet-macros");
    press(&mut rt, "macro-run-3");
    press(&mut rt, "macro-start");
    let stop = match &sheet(&rt).shown_macros {
        Some(Shown::Run(run)) => run.stop_flag(),
        _ => panic!("the macro runs"),
    };
    rt.update(|s, _| s.preview_ui.sheet = None);
    assert!(stop.load(std::sync::atomic::Ordering::Relaxed));
}
