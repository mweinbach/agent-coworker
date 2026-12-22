//! Code that runs by itself once a person turned macros on, and never before.

use std::time::Duration;

use cowork_office::sheets::vba::{ModuleKind, sample::with_macros};

use super::macros::{open_state, press, text};
use super::*;
use crate::views::preview::sheet::macros::Shown;

const BOOK: &str = r#"
Private Sub Workbook_Open()
    Debug.Print "opened"
End Sub

Private Sub Workbook_BeforeClose(Cancel As Boolean)
    Cancel = Worksheets(1).Range("H1").Value = "stay"
End Sub

Private Sub Workbook_BeforeSave(ByVal SaveAsUI As Boolean, Cancel As Boolean)
    Debug.Print "saves"
End Sub

Private Sub Workbook_SheetBeforeDelete(ByVal Sh As Object)
    Debug.Print "deletes " & Sh.Name
End Sub
"#;

const DATA: &str = r#"
Private Sub Worksheet_Change(ByVal Target As Range)
    If Target.Column <> 1 Then Exit Sub
    If Target.Value = "loop" Then
        Do
            DoEvents
        Loop
    End If
    If Target.Value = "ask" Then MsgBox "Really?"
    If Target.Value = "bad" Then Err.Raise 5
    Target.Offset(0, 1).Value = "seen " & Target.Value
End Sub

Private Sub Worksheet_SelectionChange(ByVal Target As Range)
    Range("G1").Value = Target.Address
End Sub

Private Sub Worksheet_BeforeDoubleClick(ByVal Target As Range, Cancel As Boolean)
    If Target.Column = 4 Then
        Target.Value = "x"
        Cancel = True
    End If
End Sub

Private Sub Worksheet_BeforeRightClick(ByVal Target As Range, Cancel As Boolean)
    Cancel = Target.Column = 4
End Sub

Private Sub Worksheet_Deactivate()
    Debug.Print "left"
End Sub
"#;

const CODE: &str = r#"
Sub Keys()
    Application.OnKey "^k", "Pressed"
    Application.OnKey "{F9}", "Pressed"
End Sub

Sub Pressed()
    Range("A5").Value = "pressed"
End Sub

Sub Later()
    Application.OnTime Now, "Pressed"
End Sub

Sub Quiet()
    Application.EnableEvents = False
    Range("A6").Value = "quiet"
    Application.EnableEvents = True
End Sub
"#;

fn book() -> Vec<u8> {
    let blank = blank_xlsx(&["Data".to_owned(), "Other".to_owned()]).unwrap();
    let ops = json!([
        {"op": "set", "range": "Data!A1", "values": [["a"], ["b"]]},
        {"op": "link", "range": "Data!C1", "address": "#Other!B2"},
        {"op": "link", "range": "Data!C2", "address": "https://example.com/"},
    ]);
    let ops = parse_ops(&ops).unwrap();
    let file = edit_file(&blank, "a.xlsx", "a.xlsx", &ops, None).unwrap();
    let modules = [
        ("ThisWorkbook", ModuleKind::Document, BOOK),
        ("Sheet1", ModuleKind::Document, DATA),
        ("Sheet2", ModuleKind::Document, ""),
        ("Module1", ModuleKind::Standard, CODE),
    ];
    with_macros(&file.bytes, &modules).unwrap()
}

fn open() -> Rt {
    open_state(state("book.xlsm", book()))
}

/// Lets code run until nothing is left to do, or a person has to answer.
pub(super) fn rest(rt: &mut Rt) {
    let start = Instant::now();
    loop {
        settle(rt);
        let is_done = match &sheet(rt).live.run {
            Some(run) => run.asked.is_some() || run.waits,
            None => !sheet(rt).runs_macro(),
        };
        if is_done {
            return;
        }
        assert!(start.elapsed().as_secs() < 60, "the code takes too long");
        std::thread::sleep(Duration::from_millis(1));
    }
}

pub(super) fn turn_on(rt: &mut Rt) {
    press(rt, "sheet-macros");
    press(rt, "macro-events");
    assert!(!sheet(rt).live.is_on);
    press(rt, "macro-turn-on");
    rest(rt);
    assert!(sheet(rt).live.is_on);
}

/// A workbook whose macros are on.
fn on() -> Rt {
    let mut rt = open();
    turn_on(&mut rt);
    rt
}

fn enter(rt: &mut Rt, cell: &str, text: &str) {
    click(rt, cell);
    rest(rt);
    write_text(rt, text);
    key(rt, Key::Enter, NONE);
    rest(rt);
}

pub(super) fn output(rt: &Rt) -> String {
    sheet(rt).live.output.join(" ")
}

#[test]
fn nothing_runs_before_a_person_turns_macros_on() {
    let mut rt = open();
    enter(&mut rt, "A1", "new");
    assert_eq!(input(&rt, "B1"), "");
    assert!(sheet(&rt).live.engine.is_none());
    // A yes to one macro is no yes to the others.
    press(&mut rt, "sheet-macros");
    press(&mut rt, "macro-run-3");
    press(&mut rt, "macro-start");
    rest(&mut rt);
    assert_eq!(input(&rt, "A6"), "quiet");
    enter(&mut rt, "A2", "new");
    assert_eq!(input(&rt, "B2"), "");
    assert!(!sheet(&rt).live.is_on && sheet(&rt).live.engine.is_none());
    assert!(!text(&rt).contains("Macros are on"));
}

#[test]
fn the_question_says_when_code_runs_and_return_says_no() {
    let mut rt = open();
    press(&mut rt, "sheet-macros");
    press(&mut rt, "macro-events");
    let shown = text(&rt);
    assert!(shown.contains("Turn on macros in book.xlsm?"));
    assert!(shown.contains("when cells change") && shown.contains("when you close the workbook"));
    key(&mut rt, Key::Enter, NONE);
    assert!(!sheet(&rt).live.is_on && sheet(&rt).shown_macros.is_none());
}

#[test]
fn what_code_does_with_an_edit_is_one_step_with_it() {
    let mut rt = on();
    assert!(text(&rt).contains("Macros are on"));
    assert_eq!(output(&rt), "opened");
    enter(&mut rt, "A1", "new");
    assert_eq!(input(&rt, "B1"), "seen new");
    // The code wrote down which cells were chosen, which joins the edit too.
    assert_eq!(input(&rt, "G1"), "$A$2");
    assert_eq!(sheet(&rt).undo.len(), 1);
    key(&mut rt, Key::Command('z'), CMD);
    rest(&mut rt);
    assert_eq!(
        (input(&rt, "A1"), input(&rt, "B1")),
        ("a".into(), "".into())
    );
    // Taking a step back is no edit for the code, or it would undo the undoing.
    assert!(sheet(&rt).undo.is_empty() && !sheet(&rt).redo.is_empty());
}

#[test]
fn turning_macros_off_ends_them_at_once() {
    let mut rt = on();
    press(&mut rt, "macros-off");
    assert!(!sheet(&rt).live.is_on && sheet(&rt).live.engine.is_none());
    enter(&mut rt, "A1", "new");
    assert_eq!(input(&rt, "B1"), "");
    assert!(!text(&rt).contains("Macros are on"));
}

#[test]
fn a_change_by_someone_else_runs_nothing_and_other_code_ends_the_yes() {
    let mut rt = on();
    let change = |rt: &mut Rt, bytes: Vec<u8>, version: &str| {
        let mut data = read_spreadsheet(Path::new("book.xlsm"), bytes, false).unwrap();
        data.file_version = Some(json!(version));
        rt.update(|s, _| {
            s.active_file_preview.as_mut().unwrap().spreadsheet = Some(data);
            s.sync_preview_ui();
        });
        rest(rt);
    };
    let ops = json!([{"op": "set", "range": "Data!A1", "values": [["agent"]]}]);
    let ops = parse_ops(&ops).unwrap();
    let edited = edit_file(&book(), "a.xlsm", "a.xlsm", &ops, None).unwrap();
    change(&mut rt, edited.bytes, "v5");
    assert_eq!(
        (input(&rt, "A1"), input(&rt, "B1")),
        ("agent".into(), "".into())
    );
    assert!(sheet(&rt).live.is_on);
    enter(&mut rt, "A2", "new");
    assert_eq!(input(&rt, "B2"), "seen new");
    for version in 6.. {
        if sheet(&rt).pending.is_none() {
            break;
        }
        saved(&mut rt, &format!("v{version}"));
    }

    let plain = blank_xlsx(&["Data".to_owned()]).unwrap();
    let other = [("Module1", ModuleKind::Standard, "Sub Other()\nEnd Sub")];
    change(&mut rt, with_macros(&plain, &other).unwrap(), "v99");
    assert!(!sheet(&rt).live.is_on);
    assert!(text(&rt).contains("The macros in this file changed, so they were turned off."));
}

#[test]
fn a_mistake_keeps_the_edit_and_offers_to_turn_macros_off() {
    let mut rt = on();
    enter(&mut rt, "A1", "bad");
    let shown = text(&rt);
    assert!(shown.contains("The code for changed cells did not finish"));
    assert!(shown.contains("Your own change stays in the workbook."));
    assert_eq!(
        (input(&rt, "A1"), input(&rt, "B1")),
        ("bad".into(), "".into())
    );
    press(&mut rt, "macro-turn-off");
    assert!(!sheet(&rt).live.is_on);
}

#[test]
fn stop_ends_code_that_never_ends() {
    let mut rt = on();
    click(&mut rt, "A1");
    rest(&mut rt);
    write_text(&mut rt, "loop");
    key(&mut rt, Key::Enter, NONE);
    std::thread::sleep(Duration::from_millis(500));
    settle(&mut rt);
    assert!(text(&rt).contains("Running the code for changed cells"));
    press(&mut rt, "macro-stop");
    rest(&mut rt);
    assert!(text(&rt).contains("You stopped the code for changed cells"));
    assert_eq!(
        (input(&rt, "A1"), input(&rt, "B1")),
        ("loop".into(), "".into())
    );
}

#[test]
fn edits_wait_while_code_asks_something() {
    let mut rt = on();
    enter(&mut rt, "A1", "ask");
    assert!(text(&rt).contains("Shown by the code for changed cells in book.xlsm"));
    key(&mut rt, Key::Enter, NONE);
    rest(&mut rt);
    assert_eq!(input(&rt, "B1"), "seen ask");
}

fn double_click(rt: &mut Rt, cell: &str) {
    let (x, y) = place(rt, cell);
    rt.pointer_move(x, y);
    for _ in 0..2 {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
    }
    rest(rt);
}

#[test]
fn code_can_take_a_double_click_and_a_right_click() {
    let mut rt = on();
    double_click(&mut rt, "D2");
    assert_eq!(input(&rt, "D2"), "x");
    assert!(sheet(&rt).mode == Mode::Ready);
    double_click(&mut rt, "E2");
    assert!(sheet(&rt).mode != Mode::Ready);
    key(&mut rt, Key::Escape, NONE);

    for (cell, opens) in [("D3", false), ("E3", true)] {
        let (x, y) = place(&rt, cell);
        rt.pointer_move(x, y);
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rest(&mut rt);
        assert_eq!(sheet(&rt).menu.is_some(), opens, "{cell}");
    }
}

#[test]
fn code_hears_about_another_sheet_and_a_deleted_one() {
    let mut rt = on();
    press(&mut rt, "sheet-tab-1");
    rest(&mut rt);
    assert_eq!(output(&rt), "opened left");
    rt.update(|s, _| menus::delete_sheet(s, "Other"));
    rest(&mut rt);
    assert_eq!(output(&rt), "opened left deletes Other");
    assert_eq!(sheet(&rt).book.sheets.len(), 1);
}

#[test]
fn code_can_keep_the_workbook_open_until_macros_are_off() {
    let mut rt = on();
    enter(&mut rt, "H1", "stay");
    saved(&mut rt, "v1");
    assert!(!rt.state.can_leave_sheet());
    rest(&mut rt);
    assert!(text(&rt).contains("A macro in this workbook wants it to stay open."));
    assert!(!rt.state.can_leave_sheet());
    rest(&mut rt);
    press(&mut rt, "macros-off");
    assert!(rt.state.can_leave_sheet());

    let mut rt = on();
    assert!(!rt.state.can_leave_sheet());
    rest(&mut rt);
    assert!(rt.state.can_leave_sheet());
}

#[test]
fn saving_with_the_keyboard_tells_the_code() {
    let mut rt = on();
    key(&mut rt, Key::Command('s'), CMD);
    rest(&mut rt);
    assert_eq!(output(&rt), "opened saves");
}

fn run(rt: &mut Rt, index: usize) {
    press(rt, "sheet-macros");
    press(rt, &format!("macro-run-{index}"));
    rest(rt);
}

#[test]
fn a_macro_can_take_keys_and_wait_for_a_time() {
    let mut rt = on();
    run(&mut rt, 0);
    key(&mut rt, Key::Command('k'), CMD);
    rest(&mut rt);
    assert_eq!(input(&rt, "A5"), "pressed");
    key(&mut rt, Key::Command('z'), CMD);
    rest(&mut rt);
    assert_eq!(input(&rt, "A5"), "");
    key(&mut rt, Key::Function(9), NONE);
    rest(&mut rt);
    assert_eq!(input(&rt, "A5"), "pressed");
    key(&mut rt, Key::Command('z'), CMD);
    rest(&mut rt);

    run(&mut rt, 2);
    let start = Instant::now();
    while input(&rt, "A5").is_empty() {
        assert!(start.elapsed().as_secs() < 60, "the time never comes");
        rest(&mut rt);
    }
    // The keys of a macro go with it.
    press(&mut rt, "macros-off");
    assert!(sheet(&rt).live.engine.is_none());
    key(&mut rt, Key::Command('z'), CMD);
    key(&mut rt, Key::Function(9), NONE);
    assert_eq!(input(&rt, "A5"), "");
}

#[test]
fn enable_events_keeps_code_from_calling_itself() {
    let mut rt = on();
    run(&mut rt, 3);
    assert_eq!(
        (input(&rt, "A6"), input(&rt, "B6")),
        ("quiet".into(), "".into())
    );
    run(&mut rt, 1);
    assert_eq!(input(&rt, "B5"), "seen pressed");
    // Everything a macro does, with what its events do, is one step.
    assert_eq!(sheet(&rt).undo.len(), 2);
}

#[test]
fn a_link_goes_to_its_place_or_opens_outside() {
    let mut rt = open();
    click(&mut rt, "C1");
    rt.update(links::follow);
    settle(&mut rt);
    assert_eq!((sheet(&rt).index(), chosen(&rt)), (1, "B2".into()));
    rt.update(|s, _| view_mut(s).unwrap().show_sheet(0));
    click(&mut rt, "C2");
    rt.update(links::follow);
    let opened = rt.state.services.emitted_native_commands.iter();
    let opened = opened.filter(|c| matches!(c, NativeCommand::OpenExternalUrl(_)));
    assert_eq!(opened.count(), 1);
}

#[test]
fn a_report_about_events_is_no_question() {
    let mut rt = on();
    enter(&mut rt, "A1", "bad");
    assert!(matches!(sheet(&rt).shown_macros, Some(Shown::Report(_))));
    key(&mut rt, Key::Escape, NONE);
    assert!(sheet(&rt).shown_macros.is_none() && sheet(&rt).live.is_on);
}

/// Types in front of the code of a sheet and saves that.
fn change_code(rt: &mut Rt, typed: &str) {
    press(rt, "sheet-macros");
    press(rt, "macro-all-code");
    press(rt, "macro-module-Sheet1");
    write_text(rt, typed);
    key(rt, Key::Command('s'), CMD);
    rest(rt);
    press(rt, "macro-close");
}

#[test]
fn a_yes_ends_when_the_code_is_changed_here() {
    let mut rt = on();
    change_code(&mut rt, "' new\n");
    assert!(!sheet(&rt).live.is_on);
    assert!(text(&rt).contains("The macros in this file changed, so they were turned off."));
    enter(&mut rt, "A1", "first");
    assert_eq!(input(&rt, "B1"), "");
    // The new code runs after another yes.
    turn_on(&mut rt);
    enter(&mut rt, "A2", "second");
    assert_eq!(input(&rt, "B2"), "seen second");
}
