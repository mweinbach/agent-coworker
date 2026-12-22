//! Events and what else goes on while a workbook with macros stays open.

use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

use serde_json::{Value as Json, json};

use super::super::ModuleKind::{Class, Document, Standard};
use super::super::*;
use super::{TEST_LIMITS, TestHost};
use crate::sheets::convert::edit_file;
use crate::sheets::edit::parse_ops;
use crate::sheets::model::Area;
use crate::sheets::vba::sample::with_macros;
use crate::sheets::write::blank_xlsx;

/// A host that the test can look at while the macros keep it.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<TestHost>>);

impl Host for Shared {
    fn show_message(&mut self, message: Message) -> Option<Button> {
        self.0.lock().unwrap().show_message(message)
    }

    fn ask(&mut self, question: Question) -> Option<String> {
        self.0.lock().unwrap().ask(question)
    }

    fn print(&mut self, line: &str) {
        self.0.lock().unwrap().print(line);
    }

    fn is_stopped(&self) -> bool {
        self.0.lock().unwrap().is_stopped()
    }
}

/// An open workbook, as the app keeps it.
struct Opened {
    session: Session,
    replies: Receiver<Reply>,
    host: Shared,
    bytes: Arc<[u8]>,
    sheet: String,
    selection: Vec<Area>,
}

type Code<'a> = &'a [(&'a str, ModuleKind, &'a str)];

fn open(is_on: bool, code: Code) -> Opened {
    let mut modules = vec![("ThisWorkbook", Document, ""), ("Sheet1", Document, "")];
    modules.push(("Sheet2", Document, ""));
    for part in code {
        match modules.iter_mut().find(|m| m.0 == part.0) {
            Some(known) => known.2 = part.2,
            None => modules.push(*part),
        }
    }
    let blank = blank_xlsx(&["Data".into(), "Other".into()]).unwrap();
    let host = Shared::default();
    let (send, replies) = channel();
    let done = Box::new(move |reply| drop(send.send(reply)));
    let own = Box::new(host.clone());
    Opened {
        session: Session::start(is_on, TEST_LIMITS, own, done).unwrap(),
        replies,
        host,
        bytes: with_macros(&blank, &modules).unwrap().into(),
        sheet: "Data".into(),
        selection: vec![Area::cell(0, 0)],
    }
}

impl Opened {
    fn send(&mut self, what: What) -> Reply {
        let task = Task {
            bytes: self.bytes.clone(),
            file_name: "Test.xlsm".into(),
            sheet: self.sheet.clone(),
            selection: self.selection.clone(),
            what,
        };
        assert!(self.session.send(task));
        let reply = self.replies.recv().unwrap();
        if let Ok(outcome) = &reply.result
            && !outcome.ops.is_empty()
        {
            self.save(&serde_json::to_value(&outcome.ops).unwrap());
        }
        reply
    }

    fn save(&mut self, ops: &Json) {
        let ops = parse_ops(ops).unwrap();
        let saved = edit_file(&self.bytes, "a.xlsm", "a.xlsm", &ops, None).unwrap();
        self.bytes = saved.bytes.into();
    }

    /// Changes cells like a person, and lets the events follow.
    fn edit(&mut self, op: Json) -> Reply {
        let ops = json!([op]);
        self.save(&ops);
        self.event(Event::Edited(ops.as_array().unwrap().clone()))
    }

    fn event(&mut self, event: Event) -> Reply {
        self.send(What::Event(event))
    }

    fn run(&mut self, name: &str) -> Reply {
        self.send(What::Run(name.to_owned()))
    }

    /// What was printed since the last time.
    fn lines(&self) -> String {
        std::mem::take(&mut self.host.0.lock().unwrap().lines).join(" ")
    }

    fn cell(&self, sheet: &str, cell: &str) -> String {
        let book = crate::sheets::read(&self.bytes, "a.xlsm").unwrap();
        let at = Area::parse(cell).unwrap();
        let sheet = &book.sheets[book.sheet_index(sheet).unwrap()];
        let cell = sheet.cell(at.top, at.left);
        cell.map_or(String::new(), |c| book.shown(c).text)
    }
}

const STAMP: &str = "Private Sub Worksheet_Change(ByVal Target As Range)
    If Intersect(Target, Me.Columns(1)) Is Nothing Then Exit Sub
    Application.EnableEvents = False
    Target.Offset(0, 1).Value = \"changed \" & Target.Address(False, False)
    Application.EnableEvents = True
End Sub";

#[test]
fn an_edit_runs_the_change_event_of_its_sheet() {
    let mut book = open(true, &[("Sheet1", Document, STAMP)]);
    let reply = book.edit(json!({"op": "set", "range": "Data!A2", "value": 5}));
    let ops = reply.result.unwrap().ops;
    assert_eq!(ops.len(), 1, "{ops:?}");
    assert_eq!(book.cell("Data", "B2"), "changed A2");
    let reply = book.edit(json!({"op": "set", "range": "Other!A2", "value": 5}));
    assert!(reply.result.unwrap().ops.is_empty());
    let reply = book.edit(json!({"op": "format", "range": "Data!A2", "bold": true}));
    assert!(reply.result.unwrap().ops.is_empty());
}

#[test]
fn nothing_starts_before_macros_are_turned_on() {
    let all = "Private Sub Workbook_Open()\nMsgBox 1\nEnd Sub
Private Sub Workbook_SheetChange(ByVal s As Object, ByVal t As Range)\nMsgBox 2\nEnd Sub
Private Sub Workbook_BeforeClose(Cancel As Boolean)\nMsgBox 3\nCancel = True\nEnd Sub";
    let code = "Sub Main()\nRange(\"A1\") = 1\nSheets(2).Activate\nEnd Sub
Sub Later()\nApplication.OnTime Now, \"Main\"\nEnd Sub
Sub Auto_Open()\nMsgBox 4\nEnd Sub";
    let mut book = open(
        false,
        &[("ThisWorkbook", Document, all), ("Module1", Standard, code)],
    );
    book.event(Event::Open).result.unwrap();
    assert!(!book.event(Event::BeforeClose).is_canceled);
    book.edit(json!({"op": "set", "range": "Data!A2", "value": 5}));
    book.run("Main").result.unwrap();
    let fault = book.run("Later").result.unwrap_err();
    assert!(
        fault.text.contains("before macros are turned on"),
        "{fault}"
    );
    assert_eq!(book.host.0.lock().unwrap().shown, [""; 0]);
}

#[test]
fn events_go_from_the_sheet_to_the_workbook_to_classes() {
    let sheet = "Private Sub Worksheet_Change(ByVal Target As Range)\nDebug.Print \"sheet \" & Target.Address\nEnd Sub";
    let workbook = "Private Sub Workbook_Open()\nDebug.Print \"open\"\nStart\nEnd Sub
Private Sub Workbook_SheetChange(ByVal Sh As Object, ByVal Target As Range)\nDebug.Print \"workbook \" & Sh.Name\nEnd Sub";
    let class = "Public WithEvents App As Application
Public WithEvents Page As Worksheet
Private Sub App_SheetChange(ByVal Sh As Object, ByVal Target As Range)\nDebug.Print \"app\"\nEnd Sub
Private Sub Page_Change(ByVal Target As Range)\nDebug.Print \"class\"\nEnd Sub";
    let code = "Dim watch As New Watcher
Sub Start()\nSet watch.App = Application\nSet watch.Page = Sheets(\"Data\")\nEnd Sub";
    let mut book = open(
        true,
        &[
            ("ThisWorkbook", Document, workbook),
            ("Sheet1", Document, sheet),
            ("Watcher", Class, class),
            ("Module1", Standard, code),
        ],
    );
    book.event(Event::Open).result.unwrap();
    assert_eq!(book.lines(), "open");
    book.edit(json!({"op": "set", "range": "Data!A2:B2", "values": [[1, 2]]}));
    assert_eq!(book.lines(), "sheet $A$2:$B$2 class workbook Data app");
    book.edit(json!({"op": "set", "range": "Other!A2", "value": 1}));
    assert_eq!(book.lines(), "workbook Other app");
}

#[test]
fn macros_cause_events_too() {
    let sheet = "Private Sub Worksheet_Change(ByVal Target As Range)\nDebug.Print \"change \" & Target.Address(0, 0)\nEnd Sub
Private Sub Worksheet_SelectionChange(ByVal Target As Range)\nDebug.Print \"select \" & Target.Address(0, 0)\nEnd Sub
Private Sub Worksheet_Deactivate()\nDebug.Print \"leave\"\nEnd Sub
Private Sub Worksheet_Calculate()\nDebug.Print \"calculate\"\nEnd Sub";
    let workbook = "Private Sub Workbook_SheetActivate(ByVal Sh As Object)\nDebug.Print \"show \" & Sh.Name\nEnd Sub
Private Sub Workbook_NewSheet(ByVal Sh As Object)\nDebug.Print \"new\"\nEnd Sub
Private Sub Workbook_SheetBeforeDelete(ByVal Sh As Object)\nDebug.Print \"delete \" & Sh.Name\nEnd Sub";
    let code = "Sub Main()
        Range(\"A1:B2\").Value = 1
        Range(\"C1\").Formula = \"=A1+1\"
        Range(\"D4\").Select
        Application.EnableEvents = False
        Range(\"A1\").Value = 2
        Range(\"A9\").Select
        Application.EnableEvents = True
        Range(\"A1:A2\").Copy Range(\"F1\")
        Sheets.Add
        Application.DisplayAlerts = False
        Sheets(\"Other\").Delete
    End Sub";
    let mut book = open(
        true,
        &[
            ("ThisWorkbook", Document, workbook),
            ("Sheet1", Document, sheet),
            ("Module1", Standard, code),
        ],
    );
    book.run("Main").result.unwrap();
    assert_eq!(
        book.lines(),
        "change A1:B2 change C1 calculate select D4 change F1:F2 calculate new leave show Sheet1 delete Other"
    );
}

#[test]
fn events_that_start_each_other_are_stopped() {
    let sheet = "Private Sub Worksheet_Change(ByVal Target As Range)\nTarget.Value = Target.Value + 1\nEnd Sub";
    let mut book = open(true, &[("Sheet1", Document, sheet)]);
    let reply = book.edit(json!({"op": "set", "range": "Data!A2", "value": 5}));
    let fault = reply.result.unwrap_err();
    assert_eq!(fault.kind, FaultKind::Limit);
    assert!(fault.text.contains("EnableEvents"), "{fault}");
    // The edit of the person is still there.
    assert_eq!(book.cell("Data", "A2"), "5");
}

#[test]
fn a_failed_event_turns_events_on_again() {
    let sheet = "Private Sub Worksheet_Change(ByVal Target As Range)
        Application.EnableEvents = False
        Target.Offset(0, 1).Value = 1 / Target.Value
        Application.EnableEvents = True
    End Sub";
    let mut book = open(true, &[("Sheet1", Document, sheet)]);
    let reply = book.edit(json!({"op": "set", "range": "Data!A1", "value": 0}));
    assert_eq!(reply.result.unwrap_err().number, 11);
    book.edit(json!({"op": "set", "range": "Data!A1", "value": 4}));
    assert_eq!(book.cell("Data", "B1"), "0.25");
}

#[test]
fn events_can_say_no() {
    let workbook = "Private Sub Workbook_BeforeClose(Cancel As Boolean)\nCancel = (Range(\"A1\") = \"\")\nEnd Sub
Private Sub Workbook_BeforeSave(ByVal SaveAsUI As Boolean, Cancel As Boolean)\nRange(\"B1\") = \"saved\"\nEnd Sub";
    let sheet = "Private Sub Worksheet_BeforeDoubleClick(ByVal Target As Range, Cancel As Boolean)
        If Target.Column = 3 Then Target.Value = \"x\": Cancel = True
    End Sub";
    let mut book = open(
        true,
        &[
            ("ThisWorkbook", Document, workbook),
            ("Sheet1", Document, sheet),
        ],
    );
    assert!(book.event(Event::BeforeClose).is_canceled);
    book.edit(json!({"op": "set", "range": "Data!A1", "value": 5}));
    assert!(!book.event(Event::BeforeClose).is_canceled);
    assert!(!book.event(Event::BeforeSave).is_canceled);
    assert_eq!(book.cell("Data", "B1"), "saved");
    let click = |row, col| Event::BeforeDoubleClick { row, col };
    assert!(!book.event(click(3, 1)).is_canceled);
    assert!(book.event(click(3, 2)).is_canceled);
    assert_eq!(book.cell("Data", "C4"), "x");
}

#[test]
fn variables_stay_while_the_file_changes() {
    let code = "Public count As Long
Dim page As Worksheet, cell As Range, plot As ChartObject
Sub Main()
    count = count + 1
    If page Is Nothing Then
        Set page = Sheets(Sheets.Count)
        Set cell = page.Range(\"B2\")
        Set plot = page.ChartObjects.Add(0, 0, 100, 100)
    End If
    Debug.Print count, page.Name, cell.Address
End Sub
Sub UsePlot()\nplot.Width = 5\nEnd Sub
Sub Finish()\nEnd\nEnd Sub";
    let mut book = open(true, &[("Module1", Standard, code)]);
    book.run("Main").result.unwrap();
    book.save(&json!([
        {"op": "add_sheet", "name": "First", "position": 1},
        {"op": "rename_sheet", "sheet": "Other", "name": "Renamed"},
        {"op": "insert_rows", "sheet": "Renamed", "at": 1}
    ]));
    book.lines();
    book.run("Main").result.unwrap();
    let line = book.lines();
    let words: Vec<_> = line.split_whitespace().collect();
    assert_eq!(words, ["2", "Renamed", "$B$2"]);
    // A chart that the first run made is still the same one.
    book.run("UsePlot").result.unwrap();
    book.run("Finish").result.unwrap();
    book.run("Main").result.unwrap();
    assert!(book.lines().trim_start().starts_with('1'));
}

#[test]
fn code_that_nobody_said_yes_to_never_runs() {
    let old = "Private Sub Workbook_SheetChange(ByVal Sh As Object, ByVal Target As Range)
Debug.Print \"old\"\nEnd Sub";
    let mut book = open(true, &[("ThisWorkbook", Document, old)]);
    book.edit(json!({"op": "set", "range": "Data!A1", "values": [[1]]}));
    assert_eq!(book.lines(), "old");
    // Someone puts other code into the open file.
    let new = open(
        true,
        &[("ThisWorkbook", Document, &old.replace("old", "new"))],
    );
    book.bytes = new.bytes;
    let fault = book.run("Main").result.unwrap_err();
    assert_eq!(fault.kind, FaultKind::Changed);
    assert_eq!(book.lines(), "");
}

#[test]
fn turning_macros_on_says_which_code_cannot_run() {
    let code = [
        ("Module1", Standard, "Sub Broken()\nIf Then\nEnd Sub"),
        ("Module2", Standard, "Sub Fine()\nEnd Sub"),
    ];
    let mut book = open(true, &code);
    let notes = book.event(Event::Open).result.unwrap().notes;
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0].contains("Module1") && !notes[0].contains("Module2"),
        "{notes:?}"
    );
}

#[test]
fn macros_start_with_a_time_or_a_key() {
    let code = "Dim ticks As Long
Sub Plan()
    Application.OnTime Now, \"Module1.Tick\"
    Application.OnTime Now + TimeSerial(1, 0, 0), \"Tick\"
    Application.OnTime Now + TimeSerial(2, 0, 0), \"Tick\"
    Application.OnKey \"^+t\", \"Tick\"
End Sub
Sub Tick()\nticks = ticks + 1\nDebug.Print \"tick\" & ticks\nEnd Sub
Sub Unplan()\nApplication.OnKey \"^+t\"\nApplication.OnTime TimeValue(\"03:04:05\"), \"Tick\", , False\nEnd Sub";
    let mut book = open(true, &[("Module1", Standard, code)]);
    let reply = book.run("Plan");
    assert_eq!(reply.next_timer, Some(std::time::Duration::ZERO));
    assert_eq!(reply.keys, [Key::parse("^+t").unwrap()]);
    let reply = book.send(What::Timer);
    assert_eq!(book.lines(), "tick1");
    let next = reply.next_timer.unwrap().as_secs();
    assert!((3500..=3600).contains(&next), "{next}");
    book.send(What::Key(reply.keys[0].clone())).result.unwrap();
    assert_eq!(book.lines(), "tick2");
    assert_eq!(book.run("Unplan").result.unwrap_err().number, 1004);
    let reply = book.send(What::Key(Key::parse("^+t").unwrap()));
    assert!(reply.keys.is_empty());
    assert_eq!(book.lines(), "");
}
