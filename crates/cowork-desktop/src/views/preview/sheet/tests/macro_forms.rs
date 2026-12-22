//! Forms of macros, used the way a person does.

use cowork_office::sheets::vba::designer::{
    Choice, CommandButton, Control, ControlKind, Form, List, ShowDropButton, TextBox,
};
use cowork_office::sheets::vba::{ModuleKind, sample::with_macros_and_forms};

use super::macro_events::rest;
use super::macros::{open_state, press, text};
use super::*;
use crate::views::preview::sheet::macros::form_part;
use crate::views::preview::sheet::{sample_form, sample_with_macros};

const CODE: &str = r#"
Sub Modal()
    SmallForm.Show
    Range("A9").Value = SmallForm.NameBox.Text
End Sub

Sub Modeless()
    SmallForm.Show vbModeless
    Range("A8").Value = "shown"
End Sub
"#;

const FORM: &str = r#"
Private WithEvents Extra As MSForms.CommandButton

Private Sub UserForm_Initialize()
    Set Extra = Controls.Add("Forms.CommandButton.1", "ExtraButton")
    Extra.Caption = "Extra"
    Extra.Top = 100: Extra.Left = 10: Extra.Width = 60: Extra.Height = 20
    TownBox.AddItem "Oslo"
    TownBox.AddItem "Paris"
    TownBox.AddItem "Rome"
End Sub

Private Sub Extra_Click()
    Range("B1").Value = "extra"
End Sub

Private Sub NameBox_KeyPress(ByVal KeyAscii As MSForms.ReturnInteger)
    If KeyAscii = Asc("x") Then KeyAscii = 0
    If KeyAscii = Asc("a") Then KeyAscii = Asc("A")
End Sub

Private Sub NameBox_Exit(ByVal Cancel As MSForms.ReturnBoolean)
    Cancel = NameBox.Text = "stop"
End Sub

Private Sub NameBox_Change()
    Range("C1").Value = NameBox.Text
End Sub

Private Sub TownBox_Change()
    Range("C2").Value = TownBox.Text & "/" & TownBox.ListIndex
End Sub

Private Sub OkButton_Click()
    Range("B2").Value = "ok"
    Hide
End Sub

Private Sub UserForm_QueryClose(Cancel As Integer, CloseMode As Integer)
    Cancel = SureCheck.Value = False
End Sub
"#;

fn small_form() -> Form {
    let part = |name: &str, kind, at| sample_form::control(name, kind, at);
    let mut form = Form::new("SmallForm");
    form.caption = "Small".into();
    (form.width, form.height) = (200.0, 140.0);
    let mut sure = part(
        "SureCheck",
        ControlKind::CheckBox(Choice::default()),
        [10.0, 60.0, 80.0, 16.0],
    );
    (sure.caption, sure.value) = ("Sure".into(), "0".into());
    let town = List {
        show_drop_button: ShowDropButton::Always,
        ..List::default()
    };
    let ok = CommandButton {
        is_default: true,
        ..CommandButton::default()
    };
    form.controls = vec![
        part(
            "NameBox",
            ControlKind::TextBox(TextBox::default()),
            [10.0, 10.0, 100.0, 18.0],
        ),
        part(
            "TownBox",
            ControlKind::ComboBox(town),
            [10.0, 34.0, 100.0, 18.0],
        ),
        sure,
        part(
            "OkButton",
            ControlKind::CommandButton(ok),
            [120.0, 100.0, 60.0, 20.0],
        ),
    ];
    for (at, control) in form.controls.iter_mut().enumerate() {
        control.tab_index = at as i16;
    }
    form
}

fn open() -> Rt {
    let blank = blank_xlsx(&["Data".to_owned()]).unwrap();
    let modules = [
        ("ThisWorkbook", ModuleKind::Document, ""),
        ("Module1", ModuleKind::Standard, CODE),
        ("SmallForm", ModuleKind::Form, FORM),
    ];
    let file = with_macros_and_forms(&blank, &modules, &[small_form()]).unwrap();
    open_state(state("book.xlsm", file))
}

fn start(rt: &mut Rt, name: &str) {
    let list = &sheet(rt).macros.as_ref().unwrap().list;
    let index = list.iter().position(|m| m.name == name).unwrap();
    press(rt, "sheet-macros");
    press(rt, &format!("macro-run-{index}"));
    press(rt, "macro-start");
    rest(rt);
}

/// The key of a control of the form in front, and the control.
fn part(rt: &Rt, name: &str) -> (String, Control) {
    let (key, part) = form_part(sheet(rt), name).unwrap_or_else(|| panic!("{name} is shown"));
    (key, part.control.clone())
}

fn use_part(rt: &mut Rt, name: &str) {
    let key = part(rt, name).0;
    press(rt, &key);
    rest(rt);
}

fn value(rt: &Rt, name: &str) -> String {
    part(rt, name).1.value
}

fn types(rt: &mut Rt, text: &str) {
    for letter in text.chars() {
        key(rt, Key::Text(letter.to_string()), NONE);
        rest(rt);
    }
}

fn hit(rt: &mut Rt, pressed: Key, mods: Mods) {
    key(rt, pressed, mods);
    rest(rt);
}

fn is_open(rt: &Rt) -> bool {
    !sheet(rt).live.forms.is_empty()
}

#[test]
fn a_form_is_filled_in_and_the_macro_goes_on_with_it() {
    let mut rt = open();
    start(&mut rt, "Modal");
    let shown = text(&rt);
    assert!(shown.contains("Small") && shown.contains("Shown by Module1.Modal in book.xlsm"));
    // The first control has the keyboard. Its code changes one letter and refuses another.
    types(&mut rt, "axb");
    assert_eq!(value(&rt, "NameBox"), "Ab");
    // Nothing is in the workbook before the macro is done.
    assert_eq!(input(&rt, "C1"), "");
    hit(&mut rt, Key::Enter, NONE);
    assert!(!is_open(&rt));
    assert_eq!(input(&rt, "A9"), "Ab");
    assert_eq!(
        (input(&rt, "B2"), input(&rt, "C1")),
        ("ok".into(), "Ab".into())
    );
    assert_eq!(sheet(&rt).undo.len(), 1);
    // The cells have the keyboard again.
    hit(&mut rt, Key::Command('z'), CMD);
    assert_eq!(input(&rt, "A9"), "");
}

#[test]
fn typing_at_once_loses_no_letters() {
    let mut rt = open();
    start(&mut rt, "Modal");
    for letter in "hello world".chars() {
        rt.key(KeyEvent {
            key: Key::Text(letter.to_string()),
            mods: NONE,
        });
    }
    rest(&mut rt);
    assert_eq!(value(&rt, "NameBox"), "hello world");
    hit(&mut rt, Key::Left, NONE);
    hit(&mut rt, Key::Backspace, NONE);
    types(&mut rt, "L");
    assert_eq!(value(&rt, "NameBox"), "hello worLd");
}

#[test]
fn tab_goes_from_one_control_to_the_next() {
    let mut rt = open();
    start(&mut rt, "Modal");
    types(&mut rt, "stop");
    hit(&mut rt, Key::Tab, NONE);
    // The code did not let the text box go.
    types(&mut rt, "!");
    assert_eq!(value(&rt, "NameBox"), "stop!");
    hit(&mut rt, Key::Tab, NONE);
    hit(&mut rt, Key::Down, NONE);
    hit(&mut rt, Key::Down, NONE);
    assert_eq!(value(&rt, "TownBox"), "Paris");
    hit(&mut rt, Key::Tab, NONE);
    hit(&mut rt, Key::Text(" ".into()), NONE);
    assert_eq!(value(&rt, "SureCheck"), "1");
    hit(&mut rt, Key::Tab, SHIFT);
    types(&mut rt, "Bern");
    assert_eq!(value(&rt, "TownBox"), "Bern");
}

#[test]
fn a_row_of_a_combo_box_is_chosen_with_the_pointer() {
    let mut rt = open();
    start(&mut rt, "Modal");
    let town = part(&rt, "TownBox").0;
    press(&mut rt, &format!("{town}-open"));
    rest(&mut rt);
    press(&mut rt, &format!("{town}-row-2"));
    rest(&mut rt);
    assert_eq!(value(&rt, "TownBox"), "Rome");
    assert!(rt.find(&format!("{town}-list")).is_none());
    use_part(&mut rt, "OkButton");
    assert_eq!(input(&rt, "C2"), "Rome/2");
}

#[test]
fn a_form_can_refuse_to_close_but_not_to_be_stopped() {
    let mut rt = open();
    start(&mut rt, "Modal");
    let (_, y) = rt.find("macro-form-title").unwrap();
    assert!(y > 0.0);
    let close = format!(
        "macro-form-{}-close",
        sheet(&rt).live.forms.front().unwrap()
    );
    press(&mut rt, &close);
    rest(&mut rt);
    assert!(is_open(&rt));
    press(&mut rt, "macro-form-stop");
    rest(&mut rt);
    assert!(!is_open(&rt) && sheet(&rt).undo.is_empty());
    assert!(text(&rt).contains("You stopped Module1.Modal"));

    let mut rt = open();
    start(&mut rt, "Modal");
    use_part(&mut rt, "SureCheck");
    let close = format!(
        "macro-form-{}-close",
        sheet(&rt).live.forms.front().unwrap()
    );
    press(&mut rt, &close);
    rest(&mut rt);
    assert!(!is_open(&rt));
}

#[test]
fn a_modeless_form_stays_while_the_person_works_in_the_cells() {
    let mut rt = open();
    start(&mut rt, "Modeless");
    assert!(is_open(&rt) && sheet(&rt).live.run.is_none());
    assert_eq!(input(&rt, "A8"), "shown");
    use_part(&mut rt, "ExtraButton");
    assert_eq!(input(&rt, "B1"), "extra");
    let (x, y) = rt.find("macro-form-title").unwrap();
    drag(&mut rt, (x, y), (x + 200.0, y + 150.0));
    let moved = rt.find("macro-form-title").unwrap();
    assert!(
        (moved.0 - x - 200.0).abs() < 2.0 && (moved.1 - y - 150.0).abs() < 2.0,
        "{moved:?}"
    );
    click(&mut rt, "A1");
    types(&mut rt, "typed");
    hit(&mut rt, Key::Enter, NONE);
    assert_eq!(input(&rt, "A1"), "typed");
    assert!(is_open(&rt));
    // Each click is a step of its own, after the one of the macro.
    assert_eq!(sheet(&rt).undo.len(), 3);
    press(&mut rt, "macro-form-stop");
    assert!(!is_open(&rt) && sheet(&rt).live.engine.is_none());
}

#[test]
fn a_form_goes_with_its_workbook() {
    let mut rt = open();
    start(&mut rt, "Modeless");
    rt.update(|s, _| s.preview_ui.sheet = None);
    rt.frame(1.0);
    assert!(rt.find("macro-form-title").is_none());
}

/// The form of the scene, which has a control of each kind.
fn sample() -> Rt {
    let mut state = state("Budget.xlsm", blank_xlsx(&["Data".to_owned()]).unwrap());
    let data = sample_with_macros("macro-form").unwrap();
    state.active_file_preview.as_mut().unwrap().spreadsheet = Some(data);
    state.preview_ui.sheet = None;
    state.sync_preview_ui();
    let mut rt = open_state(state);
    start(&mut rt, "ShowEntry");
    rt
}

#[test]
fn every_kind_of_control_works() {
    let mut rt = sample();
    assert_eq!(
        (value(&rt, "MonthBox"), value(&rt, "AmountBox")),
        ("Jan".into(), "92.00".into())
    );

    use_part(&mut rt, "OnceOption");
    assert_eq!(
        (value(&rt, "OnceOption"), value(&rt, "MonthlyOption")),
        ("1".into(), "0".into())
    );
    use_part(&mut rt, "PaidCheck");
    assert_eq!(value(&rt, "PaidCheck"), "0");

    let spin = part(&rt, "CountSpin").0;
    for _ in 0..2 {
        press(&mut rt, &format!("{spin}-up"));
        rest(&mut rt);
    }
    assert_eq!(value(&rt, "CountBox"), "3");

    let list = part(&rt, "ItemList").0;
    press(&mut rt, &format!("{list}-row-0"));
    rest(&mut rt);
    let row = |rt: &Rt| form_part(sheet(rt), "ItemList").unwrap().1.row;
    assert_eq!(row(&rt), Some(0));
    hit(&mut rt, Key::Down, NONE);
    assert_eq!(row(&rt), Some(1));

    use_part(&mut rt, "MonthBox");
    let month = part(&rt, "MonthBox").0;
    press(&mut rt, &format!("{month}-row-1"));
    rest(&mut rt);
    assert_eq!(value(&rt, "MonthBox"), "Feb");

    // The button is off while the amount is no number.
    use_part(&mut rt, "AmountBox");
    hit(&mut rt, Key::Command('a'), CMD);
    types(&mut rt, "ten");
    assert!(!part(&rt, "AddButton").1.is_enabled);
    hit(&mut rt, Key::Command('a'), CMD);
    types(&mut rt, "10");
    assert!(part(&rt, "AddButton").1.is_enabled);
    use_part(&mut rt, "AddButton");
    assert!(!is_open(&rt));
    assert_eq!(input(&rt, "F3"), "30");
}

#[test]
fn pages_and_scroll_bars_work_and_unknown_controls_are_named() {
    let mut rt = sample();
    let pages = part(&rt, "Pages").0;
    press(&mut rt, &format!("{pages}-tab-1"));
    rest(&mut rt);
    assert!(text(&rt).contains("Calendar1 (not supported)"));
    let share = |rt: &Rt| part(rt, "ShareLabel").1.caption;

    let bar = part(&rt, "ShareBar").0;
    press(&mut rt, &format!("{bar}-up"));
    rest(&mut rt);
    assert_eq!(share(&rt), "Share: 41%");
    let [x, y, w, h] = rt.presented(&format!("{bar}-track")).unwrap().0;
    let middle = y + h / 2.0;
    // Beside the thumb it goes on by a page.
    drag(&mut rt, (x + w - 4.0, middle), (x + w - 4.0, middle));
    rest(&mut rt);
    assert_eq!(share(&rt), "Share: 51%");
    drag(&mut rt, (x + w * 0.51, middle), (x + w + 50.0, middle));
    rest(&mut rt);
    assert_eq!(share(&rt), "Share: 100%");

    use_part(&mut rt, "CompareToggle");
    assert_eq!(value(&rt, "CompareToggle"), "1");
    let kinds = part(&rt, "Kinds").0;
    press(&mut rt, &format!("{kinds}-tab-1"));
    rest(&mut rt);
    let ControlKind::TabStrip(strip) = part(&rt, "Kinds").1.kind else {
        panic!("a tab strip");
    };
    assert_eq!(strip.look.selected, Some(1));
    // Escape presses the button for that.
    hit(&mut rt, Key::Escape, NONE);
    assert!(!is_open(&rt) && sheet(&rt).undo.is_empty());
}
