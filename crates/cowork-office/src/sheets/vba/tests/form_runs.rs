//! Forms, with a person who does one thing after the other in them.

use std::collections::VecDeque;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};

use super::super::ModuleKind::{Class, Document, Form as FormCode, Standard};
use super::super::designer::{
    Choice, CommandButton, List, MatchEntry, MultiPage, MultiSelect, Page, REF_EDIT, Range,
    Surface, Tab, TabStrip, TextBox,
};
use super::super::*;
use super::TEST_LIMITS;
use crate::sheets::convert::edit_file;
use crate::sheets::edit::parse_ops;
use crate::sheets::vba::sample::with_macros_and_forms;
use crate::sheets::write::blank_xlsx;

/// What a person does: the name of a control, or nothing for the form, and what with it.
type Deed = (&'static str, Act);

#[derive(Default)]
struct Person {
    lines: Vec<String>,
    messages: Vec<String>,
    deeds: VecDeque<Deed>,
    forms: Vec<FormView>,
    number: u64,
    /// How often the forms were shown anew.
    count: usize,
}

#[derive(Clone, Default)]
struct Desk(Arc<Mutex<Person>>);

impl Person {
    fn act(&mut self, (name, act): Deed) -> Option<Action> {
        let form = self.forms.last()?;
        let control = form.named(name).map(|part| part.id);
        assert!(name.is_empty() || control.is_some(), "no control {name}");
        self.number += 1;
        Some(Action {
            number: self.number,
            form: form.id,
            control,
            act,
        })
    }
}

impl Host for Desk {
    fn show_message(&mut self, message: Message) -> Option<Button> {
        self.0.lock().unwrap().messages.push(message.text);
        Some(message.buttons[message.default])
    }

    fn ask(&mut self, question: Question) -> Option<String> {
        Some(question.default)
    }

    fn print(&mut self, line: &str) {
        self.0.lock().unwrap().lines.push(line.to_owned());
    }

    fn is_stopped(&self) -> bool {
        false
    }

    fn has_forms(&self) -> bool {
        true
    }

    fn show_forms(&mut self, forms: &[FormView], seen: u64) {
        let mut person = self.0.lock().unwrap();
        assert!(seen <= person.number);
        person.forms = forms.to_vec();
        person.count += 1;
    }

    fn next_action(&mut self, _waits: bool) -> Option<Action> {
        let mut person = self.0.lock().unwrap();
        let deed = person.deeds.pop_front()?;
        person.act(deed)
    }
}

fn control(name: &str, kind: ControlKind, tab_index: i16) -> Control {
    let mut control = Control::new(name, kind);
    (control.width, control.height) = (72.0, 18.0);
    control.tab_index = tab_index;
    control
}

fn text_box(name: &str, tab_index: i16) -> Control {
    control(name, ControlKind::TextBox(TextBox::default()), tab_index)
}

fn button(name: &str, tab_index: i16) -> Control {
    let mut button = control(
        name,
        ControlKind::CommandButton(CommandButton::default()),
        tab_index,
    );
    button.caption = name.to_owned();
    button
}

fn combo(name: &str, tab_index: i16) -> Control {
    control(name, ControlKind::ComboBox(List::default()), tab_index)
}

fn list_box(name: &str, tab_index: i16) -> Control {
    control(name, ControlKind::ListBox(List::default()), tab_index)
}

fn check(name: &str, tab_index: i16) -> Control {
    let mut check = control(name, ControlKind::CheckBox(Choice::default()), tab_index);
    check.value = "0".into();
    check
}

fn option(name: &str, tab_index: i16) -> Control {
    let mut option = control(
        name,
        ControlKind::OptionButton(Choice::default()),
        tab_index,
    );
    option.value = "0".into();
    option
}

fn form(controls: Vec<Control>) -> Form {
    let mut form = Form::new("Entry");
    form.caption = "New order".into();
    (form.width, form.height) = (200.0, 150.0);
    form.controls = controls;
    form
}

fn typed(text: &str) -> Act {
    let count = text.chars().count();
    Act::Text {
        text: text.into(),
        start: count,
        length: 0,
    }
}

fn key(code: i32, letter: Option<char>) -> Act {
    Act::Key(Press {
        code,
        shift: 0,
        letter,
    })
}

struct Shown {
    outcome: Result<Outcome, Fault>,
    lines: String,
    messages: Vec<String>,
    /// The forms that are still open.
    forms: Vec<FormView>,
    bytes: Vec<u8>,
}

impl Shown {
    fn cell(&self, cell: &str) -> String {
        let ops = serde_json::to_value(&self.outcome.as_ref().unwrap().ops).unwrap();
        let ops = parse_ops(&ops).unwrap();
        let saved = edit_file(&self.bytes, "a.xlsm", "a.xlsm", &ops, None).unwrap();
        let book = crate::sheets::read(&saved.bytes, "a.xlsm").unwrap();
        let at = crate::sheets::model::Area::parse(cell).unwrap();
        let cell = book.sheets[0].cell(at.top, at.left);
        cell.map_or(String::new(), |c| book.shown(c).text)
    }
}

fn workbook(form: &Form, form_code: &str, code: &str) -> Vec<u8> {
    let blank = blank_xlsx(&["Data".into()]).unwrap();
    let watcher = "Public WithEvents Button As MSForms.CommandButton
Private Sub Button_Click()\nDebug.Print \"class \" & Button.Caption\nEnd Sub";
    let modules = [
        ("ThisWorkbook", Document, ""),
        ("Sheet1", Document, ""),
        ("Entry", FormCode, form_code),
        ("Watcher", Class, watcher),
        ("Module1", Standard, code),
    ];
    let bytes = with_macros_and_forms(&blank, &modules, std::slice::from_ref(form)).unwrap();
    let ops = serde_json::json!([
        {"op": "set", "range": "Data!H1:I4", "values": [["Name", "Price"], ["Pears", 2], ["Apples", 3], ["Figs", 5]]}
    ]);
    let ops = parse_ops(&ops).unwrap();
    edit_file(&bytes, "a.xlsm", "a.xlsm", &ops, None)
        .unwrap()
        .bytes
}

fn run_with(form: &Form, form_code: &str, code: &str, deeds: Vec<Deed>) -> Shown {
    let bytes = workbook(form, form_code, code);
    let mut desk = Desk::default();
    desk.0.lock().unwrap().deeds = deeds.into();
    let outcome = run_macro(&bytes, "Test.xlsm", "Main", &mut desk, TEST_LIMITS);
    let person = std::mem::take(&mut *desk.0.lock().unwrap());
    Shown {
        outcome,
        lines: person.lines.join(" "),
        messages: person.messages,
        forms: person.forms,
        bytes,
    }
}

/// Shows the form with `Entry.Show`.
fn show(form: &Form, form_code: &str, deeds: Vec<Deed>) -> Shown {
    run_with(form, form_code, "Sub Main()\nEntry.Show\nEnd Sub", deeds)
}

const ORDER: &str = "Private Sub UserForm_Initialize()
    City.AddItem \"Rome\"
    City.AddItem \"Oslo\"
    Me.Caption = \"Order \" & Format(7, \"000\")
    Amount = 1
End Sub
Private Sub OK_Click()
    If Trim(Customer.Value) = \"\" Then
        MsgBox \"Type a name.\"
        Customer.SetFocus
        Exit Sub
    End If
    With Worksheets(\"Data\")
        Dim row As Long
        row = .Cells(.Rows.Count, 1).End(xlUp).Row + 1
        .Cells(row, 1) = Customer.Text
        .Cells(row, 2) = City
        .Cells(row, 3) = CLng(Amount.Text) * 2
        .Cells(row, 4) = Rush.Value
    End With
    Unload Me
End Sub";

fn order() -> Form {
    form(vec![
        text_box("Customer", 0),
        combo("City", 1),
        text_box("Amount", 2),
        check("Rush", 3),
        button("OK", 4),
    ])
}

#[test]
fn a_form_takes_an_order() {
    let shown = show(
        &order(),
        ORDER,
        vec![
            ("OK", Act::Click),
            ("Customer", typed("Ada")),
            ("City", Act::Choose(Some(1))),
            ("Amount", typed("21")),
            ("Rush", Act::Click),
            ("OK", Act::Click),
        ],
    );
    assert_eq!(shown.messages, ["Type a name."]);
    let cells = ["A2", "B2", "C2", "D2"].map(|c| shown.cell(c));
    assert_eq!(cells, ["Ada", "Oslo", "42", "TRUE"]);
    assert!(shown.forms.is_empty());
}

#[test]
fn the_app_gets_what_a_form_shows() {
    let shown = show(&order(), ORDER, vec![("Customer", typed("Ada"))]);
    // Nobody goes on, so the macro cannot either.
    let fault = shown.outcome.unwrap_err();
    assert_eq!(fault.kind, FaultKind::Limit);
    assert!(fault.text.contains("\"Entry\" waits"), "{fault}");
    let form = &shown.forms[0];
    assert_eq!(form.form.caption, "Order 007");
    assert!(form.is_modal);
    assert_eq!(form.named("customer").unwrap().control.value, "Ada");
    assert_eq!(form.named("Amount").unwrap().control.value, "1");
    assert_eq!(*form.named("City").unwrap().rows, [["Rome"], ["Oslo"]]);
    assert_eq!(form.focus, form.named("Customer").map(|p| p.id));
}

#[test]
fn events_follow_the_focus() {
    let code = "Private Sub UserForm_Initialize()\nDebug.Print \"init\"\nEnd Sub
Private Sub UserForm_Activate()\nDebug.Print \"active\"\nEnd Sub
Private Sub A_Enter()\nDebug.Print \"enterA\"\nEnd Sub
Private Sub A_Change()\nDebug.Print \"changeA\"\nEnd Sub
Private Sub A_BeforeUpdate(ByVal Cancel As MSForms.ReturnBoolean)
    Debug.Print \"beforeA\"
    If A.Text = \"bad\" Then Cancel = True
End Sub
Private Sub A_AfterUpdate()\nDebug.Print \"afterA\"\nEnd Sub
Private Sub A_Exit(ByVal Cancel As MSForms.ReturnBoolean)\nDebug.Print \"exitA\"\nEnd Sub
Private Sub B_Enter()\nDebug.Print \"enterB\"\nEnd Sub
Private Sub UserForm_QueryClose(Cancel As Integer, CloseMode As Integer)
    Debug.Print \"close\" & CloseMode
    If B.Text = \"\" Then Cancel = True
End Sub
Private Sub UserForm_Terminate()\nDebug.Print \"end\"\nEnd Sub";
    let form = form(vec![text_box("A", 0), text_box("B", 1)]);
    let deeds = vec![
        ("A", typed("bad")),
        ("B", Act::Focus),
        ("A", typed("good")),
        ("B", Act::Focus),
        ("", Act::Close),
        ("B", typed("x")),
        ("", Act::Close),
    ];
    let shown = show(&form, code, deeds);
    shown.outcome.unwrap();
    assert_eq!(
        shown.lines,
        "init active enterA changeA beforeA changeA beforeA afterA exitA enterB close0 close0 end"
    );
}

#[test]
fn a_hidden_form_keeps_its_answers() {
    let code = "Sub Main()
        Dim f As Entry
        Set f = New Entry
        f.Tag = \"mine\"
        f.Show
        Debug.Print f.Customer.Value, f.Tag, UserForms.Count, f.Visible
        Unload f
        Set f = Nothing
        Debug.Print UserForms.Count, Entry.Customer.Value = \"\"
    End Sub";
    let own = "Private Sub OK_Click()\nMe.Hide\nEnd Sub
Private Sub UserForm_Terminate()\nDebug.Print \"gone\"\nEnd Sub";
    let deeds = vec![("Customer", typed("Ada")), ("OK", Act::Click)];
    let shown = run_with(&order(), own, code, deeds);
    shown.outcome.unwrap();
    let words: Vec<_> = shown.lines.split_whitespace().collect();
    let expected = ["Ada", "mine", "1", "False", "gone", "0", "True"];
    assert_eq!(words[..7], expected);
}

#[test]
fn only_one_option_of_a_group_is_on() {
    let mut frame = control("Box", ControlKind::Frame(Surface::default()), 2);
    frame.children = vec![option("C", 0), option("D", 1)];
    let form = form(vec![
        option("A", 0),
        option("B", 1),
        frame,
        check("Both", 3),
    ]);
    let code =
        "Private Sub UserForm_Initialize()\nA = True\nC = True\nBoth.TripleState = True\nEnd Sub
Private Sub A_Change()\nDebug.Print \"A\" & A.Value\nEnd Sub
Private Sub B_Click()\nDebug.Print \"B\" & B\nEnd Sub
Private Sub Both_Click()\nDebug.Print \"Both\" & IsNull(Both)\nEnd Sub";
    let deeds = vec![
        ("B", Act::Click),
        ("B", Act::Click),
        ("Both", Act::Click),
        ("Both", Act::Click),
    ];
    let shown = show(&form, code, deeds);
    assert_eq!(shown.lines, "ATrue AFalse BTrue BothFalse BothTrue");
    let on = |name: &str| shown.forms[0].named(name).unwrap().control.value.clone();
    assert_eq!(["A", "B", "C", "D"].map(on), ["0", "1", "1", "0"]);
}

#[test]
fn lists_are_filled_and_read() {
    let mut many = list_box("Many", 1);
    if let ControlKind::ListBox(list) = &mut many.kind {
        list.multi_select = MultiSelect::Multi;
    }
    let mut linked = combo("Linked", 2);
    linked.row_source = "Data!H2:I4".into();
    linked.control_source = "Data!F1".into();
    if let ControlKind::ComboBox(list) = &mut linked.kind {
        (list.column_count, list.bound_column) = (2, 2);
        list.column_heads = true;
    }
    let form = form(vec![list_box("One", 0), many, linked, button("OK", 3)]);
    let code = "Private Sub UserForm_Initialize()
    One.List = Array(\"a\", \"b\", \"c\")
    One.AddItem \"first\", 0
    One.RemoveItem 2
    One.List(1, 1) = \"second column\"
    Many.List = Range(\"H2:I4\").Value
    Many.Selected(2) = True
    Debug.Print One.ListCount, One.List(1), One.Column(1, 1), One.ListIndex, IsNull(One)
End Sub
Private Sub One_Click()\nDebug.Print \"click \" & One.Value & One.ListIndex\nEnd Sub
Private Sub OK_Click()
    Dim i As Long, found As String
    For i = 0 To Many.ListCount - 1
        If Many.Selected(i) Then found = found & Many.List(i, 0) & Many.List(i, 1)
    Next
    Debug.Print found, Linked.Value, Linked.Text, Linked.ListIndex
    One.ListIndex = 0
    On Error Resume Next
    Linked.AddItem \"x\"
    Debug.Print Err.Number
    One.ListIndex = 9
    Debug.Print Err.Number
End Sub";
    let deeds = vec![
        ("One", Act::Choose(Some(1))),
        (
            "Many",
            Act::ChooseMany {
                rows: vec![0, 2],
                row: 0,
            },
        ),
        ("Linked", Act::Choose(Some(1))),
        ("OK", Act::Click),
        ("", Act::Close),
    ];
    let shown = show(&form, code, deeds);
    let words: Vec<_> = shown.lines.split_whitespace().collect();
    assert_eq!(
        words.join(" "),
        "3 a second column -1 True click a1 Pears2Figs5 3 Apples 1 click first0 70 380"
    );
    // The chosen price went to its cell when the focus left the box.
    assert_eq!(shown.cell("F1"), "3");
}

#[test]
fn typing_finds_rows_and_going_to_a_box_selects_its_text() {
    let mut city = combo("City", 0);
    if let ControlKind::ComboBox(list) = &mut city.kind {
        list.match_entry = MatchEntry::Complete;
    }
    let mut names = list_box("Names", 1);
    if let ControlKind::ListBox(list) = &mut names.kind {
        list.match_entry = MatchEntry::FirstLetter;
    }
    let mut note = text_box("Note", 2);
    note.value = "old".into();
    let area = control("Area", ControlKind::Unknown(REF_EDIT.into()), 3);
    let form = form(vec![city, names, note, area, button("OK", 4)]);
    let code = "Private Sub UserForm_Initialize()
    City.List = Array(\"Oslo\", \"Paris\", \"Porto\")
    Names.List = Array(\"Ada\", \"Bob\", \"Bea\")
End Sub
Private Sub City_Change()\nDebug.Print City.Text & City.SelStart & City.SelLength\nEnd Sub
Private Sub Names_Change()\nDebug.Print Names.Text\nEnd Sub
Private Sub OK_Click()\nDebug.Print Note.Text, Area.Text\nEnd Sub";
    let deeds = vec![
        ("City", key(80, Some('p'))),
        ("City", key(79, Some('o'))),
        // This takes the letters away that were not typed, and they do not come back.
        ("City", key(8, None)),
        ("City", key(9, None)),
        ("Names", key(66, Some('b'))),
        ("Names", key(66, Some('b'))),
        ("Names", key(66, Some('b'))),
        ("Names", key(9, None)),
        ("Note", key(78, Some('n'))),
        ("Area", typed("$A$1:$B$2")),
        ("OK", Act::Click),
        ("", Act::Close),
    ];
    let shown = show(&form, code, deeds);
    let words: Vec<_> = shown.lines.split_whitespace().collect();
    assert_eq!(
        words.join(" "),
        "Paris14 Porto23 Po20 Bob Bea Bob n $A$1:$B$2"
    );
}

#[test]
fn keys_go_through_code_first() {
    let mut cancel = button("No", 3);
    let mut ok = button("OK", 2);
    if let ControlKind::CommandButton(own) = &mut cancel.kind {
        own.is_cancel = true;
    }
    if let ControlKind::CommandButton(own) = &mut ok.kind {
        own.is_default = true;
    }
    let form = form(vec![
        text_box("Digits", 0),
        text_box("Upper", 1),
        ok,
        cancel,
    ]);
    let code = "Private Sub Digits_KeyPress(ByVal KeyAscii As MSForms.ReturnInteger)
    If KeyAscii < 48 Or KeyAscii > 57 Then KeyAscii = 0
End Sub
Private Sub Upper_KeyPress(ByVal KeyAscii As MSForms.ReturnInteger)
    KeyAscii = Asc(UCase(Chr(KeyAscii)))
End Sub
Private Sub Upper_KeyDown(ByVal KeyCode As MSForms.ReturnInteger, ByVal Shift As Integer)
    If KeyCode = vbKeyF2 Then Upper = \"help\"
End Sub
Private Sub OK_Click()\nDebug.Print \"ok \" & Digits & Upper\nEnd Sub
Private Sub No_Click()\nUnload Me\nEnd Sub";
    let deeds = vec![
        ("Digits", key(65, Some('a'))),
        ("Digits", key(55, Some('7'))),
        ("Digits", key(56, Some('8'))),
        ("Digits", key(9, None)),
        ("Upper", key(66, Some('b'))),
        ("Upper", key(67, Some('c'))),
        ("Upper", key(8, None)),
        ("Upper", key(13, None)),
        ("Upper", key(113, None)),
        ("Upper", key(13, None)),
        ("Upper", key(27, None)),
    ];
    let shown = show(&form, code, deeds);
    shown.outcome.unwrap();
    assert_eq!(shown.lines, "ok 78B ok 78help");
}

#[test]
fn controls_are_added_while_a_macro_runs() {
    let code = "Dim watchers As New Collection
Private Sub UserForm_Initialize()
    Dim i As Long, w As Watcher, c As MSForms.Control, b As MSForms.CommandButton
    For i = 1 To 3
        Set b = Me.Controls.Add(\"Forms.CommandButton.1\", \"Dyn\" & i, True)
        b.Caption = \"Button \" & i
        b.Top = 20 * i
        Set w = New Watcher
        Set w.Button = b
        watchers.Add w
    Next
    For Each c In Me.Controls
        If TypeName(c) = \"CommandButton\" Then c.Width = 50
        If TypeOf c Is MSForms.TextBox Then c.Text = c.Name
    Next
    Me.Controls.Remove \"Dyn3\"
    Debug.Print Controls.Count, Me(\"Dyn2\").Top, Controls(0).Name
End Sub";
    let deeds = vec![("Dyn2", Act::Click), ("Dyn1", Act::Click)];
    let shown = show(&form(vec![text_box("A", 0)]), code, deeds);
    let words: Vec<_> = shown.lines.split_whitespace().collect();
    assert_eq!(words.join(" "), "3 40 A class Button 2 class Button 1");
    let form = &shown.forms[0];
    assert!(form.named("Dyn3").is_none());
    assert_eq!(form.named("Dyn1").unwrap().control.width, 50.0);
    assert_eq!(form.named("A").unwrap().control.value, "A");
}

#[test]
fn pages_tabs_bars_and_spins_have_values() {
    let mut pages = control("Pages", ControlKind::MultiPage(MultiPage::default()), 0);
    if let ControlKind::MultiPage(own) = &mut pages.kind {
        own.tabs.selected = Some(0);
    }
    pages.children = ["First", "Second"]
        .into_iter()
        .map(|name| {
            let mut page = Control::new(name, ControlKind::Page(Page::default()));
            page.caption = name.into();
            page.children = vec![text_box(&format!("On{name}"), 0)];
            page
        })
        .collect();
    let strip = TabStrip {
        tabs: vec![Tab::new("Tab1"), Tab::new("Tab2")],
        ..TabStrip::default()
    };
    let spin = Range {
        max: 5,
        value: 4,
        ..Range::spin_button()
    };
    let form = form(vec![
        pages,
        control("Strip", ControlKind::TabStrip(strip), 1),
        control("Bar", ControlKind::ScrollBar(Range::scroll_bar()), 2),
        control("Spin", ControlKind::SpinButton(spin), 3),
        control("Shown", ControlKind::Label, 4),
    ]);
    let code = "Private Sub Pages_Change()\nDebug.Print \"page\" & Pages.Value & Pages.SelectedItem.Caption\nEnd Sub
Private Sub Strip_Click(ByVal Index As Long)\nDebug.Print \"tab\" & Index & Strip.SelectedItem.Caption\nEnd Sub
Private Sub Bar_Scroll()\nShown.Caption = \"at \" & Bar.Value\nEnd Sub
Private Sub Bar_Change()\nDebug.Print \"bar\" & Bar\nEnd Sub
Private Sub Spin_Change()\nDebug.Print \"spin\" & Spin\nEnd Sub
Private Sub Spin_SpinUp()\nDebug.Print \"up\"\nEnd Sub";
    let slide = |value, is_moving| Act::Slide { value, is_moving };
    let deeds = vec![
        ("OnSecond", typed("not open yet")),
        ("Pages", Act::Tab(1)),
        ("OnSecond", typed("yes")),
        ("Strip", Act::Tab(1)),
        ("Bar", slide(40, true)),
        ("Bar", slide(50, true)),
        ("Bar", slide(50, false)),
        ("Spin", Act::Step { is_up: true }),
        ("Spin", Act::Step { is_up: true }),
    ];
    let shown = show(&form, code, deeds);
    assert_eq!(shown.lines, "page1Second tab1Tab2 bar50 spin5 up up");
    let part = |name: &str| shown.forms[0].named(name).unwrap().control.clone();
    assert_eq!(part("Shown").caption, "at 50");
    assert_eq!(part("OnSecond").value, "yes");
}

#[test]
fn an_error_in_a_form_is_not_lost() {
    let code = "Private Sub OK_Click()\nDebug.Print 1 / 0\nEnd Sub";
    let main = "Sub Main()\nOn Error Resume Next\nEntry.Show\nRange(\"A1\") = 1\nEnd Sub";
    let shown = run_with(&order(), code, main, vec![("OK", Act::Click)]);
    let fault = shown.outcome.unwrap_err();
    assert_eq!((fault.number, fault.kind), (11, FaultKind::Error));
    assert_eq!(fault.place.unwrap().module, "Entry");
}

#[test]
fn unknown_controls_and_missing_designs_say_so() {
    let class = ControlKind::Unknown("{8E27C92E-1264-101C-8A2F-040224009C02}".into());
    let form = form(vec![control("Calendar1", class, 0)]);
    let code =
        "Private Sub UserForm_Initialize()\nCalendar1.Left = 5\nCalendar1.Month = 3\nEnd Sub";
    let shown = show(&form, code, vec![]);
    let fault = shown.outcome.unwrap_err();
    assert!(fault.text.contains("controls of other makers"), "{fault}");

    let mut other = form.clone();
    other.name = "Another".into();
    let shown = show(&other, "", vec![]);
    let fault = shown.outcome.unwrap_err();
    assert!(fault.text.contains("no design"), "{fault}");
}

/// A form that leaves the workbook usable shows its progress, and works on after the macro.
#[test]
fn a_modeless_form_stays_open() {
    let form = form(vec![
        control("Bar", ControlKind::Label, 0),
        button("Add", 1),
    ]);
    let own = "Private Sub Add_Click()\nRange(\"A1\") = Range(\"A1\") + 1\nBar.Caption = Range(\"A1\").Text\nEnd Sub";
    let code = "Sub Main()
        Dim i As Long
        Entry.Show vbModeless
        For i = 1 To 3
            Entry.Bar.Width = i * 10
            Entry.Repaint
        Next
        Entry.Bar.Caption = \"done\"
    End Sub";
    let bytes: Arc<[u8]> = workbook(&form, own, code).into();
    let desk = Desk::default();
    let (send, replies) = channel();
    let session = Session::start(
        false,
        TEST_LIMITS,
        Box::new(desk.clone()),
        Box::new(move |reply| drop(send.send(reply))),
    )
    .unwrap();
    let task = |what| Task {
        bytes: bytes.clone(),
        file_name: "Test.xlsm".into(),
        sheet: "Data".into(),
        selection: Vec::new(),
        what,
    };
    session.send(task(What::Run("Main".into())));
    replies.recv().unwrap().result.unwrap();
    let person = || desk.0.lock().unwrap();
    assert_eq!(person().count, 5);
    let caption = || {
        let person = person();
        let form = &person.forms[0];
        form.named("Bar").unwrap().control.caption.clone()
    };
    assert_eq!(caption(), "done");
    let click = person().act(("Add", Act::Click)).unwrap();
    session.send(task(What::Form(click)));
    let outcome = replies.recv().unwrap().result.unwrap();
    assert_eq!(outcome.ops.len(), 1, "{:?}", outcome.ops);
    assert_eq!(caption(), "1");
    let close = person().act(("", Act::Close)).unwrap();
    session.send(task(What::Form(close)));
    replies.recv().unwrap().result.unwrap();
    assert!(person().forms.is_empty());
}
