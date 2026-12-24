//! Fixtures for `blood/sheet_macros`: what macros do with a workbook.
//!
//! The macros are written by hand: each `.bas` file in the folder of the fixtures is a module, and
//! each Sub in it whose name starts with `T_` runs on its own copy of the workbook that
//! `setup.json` describes. Beside each file is one with the results: what was printed and shown,
//! the error, the operations, and the cells that are different afterwards.
//!
//! `samples.bas` calls the macros in the folder `samples`. `random.json` has macros of random pieces.
//! `sessions.txt` tells what happens to workbooks that stay open: `==` starts a workbook, and `--` a
//! module or a step.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

use super::expect;
use crate::sheets::edit::{edit_xlsx, parse_ops};
use crate::sheets::model::{Area, cell_name};
use crate::sheets::vba::ModuleKind::{Class, Document, Standard};
use crate::sheets::vba::sample::with_macros;
use crate::sheets::vba::{
    Button, ChartEvent, Event, Fault, FaultKind, Host, Key, Limits, Message, ModuleKind, Outcome,
    Question, Session, Task, What, run_macro,
};
use crate::sheets::write::blank_xlsx;

const AREA: &str = "sheet_macros";
pub(super) const LIMITS: Limits = Limits::new(20_000_000, Duration::from_secs(60));

/// Gives the usual answer to everything, and keeps what was printed and shown.
#[derive(Default)]
pub(super) struct Heard {
    pub(super) lines: Vec<String>,
    pub(super) shown: Vec<String>,
}

impl Host for Heard {
    fn show_message(&mut self, message: Message) -> Option<Button> {
        self.shown.push(message.text);
        Some(message.buttons[message.default])
    }

    fn ask(&mut self, question: Question) -> Option<String> {
        self.shown.push(question.text);
        Some(question.default)
    }

    fn print(&mut self, line: &str) {
        self.lines.push(line.to_owned());
    }

    fn is_stopped(&self) -> bool {
        false
    }
}

pub(super) fn folder(area: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/interop")
        .join(area)
}

pub(super) fn text(area: &str, name: &str) -> String {
    std::fs::read_to_string(folder(area).join(name)).unwrap()
}

/// The workbook that `setup.json` describes: names of sheets, and operations.
pub(super) fn workbook(area: &str) -> Vec<u8> {
    let setup: Json = serde_json::from_str(&text(area, "setup.json")).unwrap();
    let names = setup["sheets"].as_array().unwrap();
    let names: Vec<String> = names
        .iter()
        .map(|n| n.as_str().unwrap().to_owned())
        .collect();
    edited(&blank_xlsx(&names).unwrap(), &setup["ops"])
}

pub(super) fn edited(bytes: &[u8], ops: &Json) -> Vec<u8> {
    let ops = parse_ops(ops).unwrap_or_else(|e| panic!("{e}: {ops}"));
    edit_xlsx(bytes, &ops)
        .unwrap_or_else(|e| panic!("{e}: {ops:?}"))
        .bytes
}

/// Every cell with its formula and value.
pub(super) fn cells(bytes: &[u8]) -> BTreeMap<String, String> {
    let book = crate::sheets::read(bytes, "a.xlsx").unwrap();
    let mut out = BTreeMap::new();
    for sheet in &book.sheets {
        for (row, data) in sheet.rows.iter() {
            for (col, cell) in &data.cells {
                let formula = cell.formula.as_deref();
                let formula = formula.map_or(String::new(), |f| format!("={f} "));
                let shown = book.shown(cell).text;
                let name = format!("{}!{}", sheet.name, cell_name(row, *col));
                if !formula.is_empty() || !shown.is_empty() {
                    out.insert(name, format!("{formula}{shown}"));
                }
            }
        }
    }
    out
}

/// The names of the Subs that are tests.
pub(super) fn tests_in(code: &str) -> Vec<&str> {
    code.lines()
        .filter_map(|l| l.strip_prefix("Sub T_"))
        .map(|l| l.split('(').next().unwrap())
        .collect()
}

/// The modules that every workbook here has, with the code of a standard module.
pub(super) fn modules_with(code: &str) -> Vec<(&str, ModuleKind, &str)> {
    vec![
        ("ThisWorkbook", Document, ""),
        ("Sheet1", Document, ""),
        ("Sheet2", Document, ""),
        ("Module1", Standard, code),
    ]
}

/// What a macro did to a workbook.
pub(super) fn result(
    name: &str,
    heard: &Heard,
    result: Result<Outcome, Fault>,
    blank: &[u8],
    before: &BTreeMap<String, String>,
) -> Json {
    let mut out = json!({"name": name, "lines": heard.lines, "shown": heard.shown});
    match result {
        Ok(outcome) => {
            let ops = Json::from(outcome.ops);
            let after = if ops == json!([]) {
                before.clone()
            } else {
                cells(&edited(blank, &ops))
            };
            let mut changed: BTreeMap<&str, &str> = after
                .iter()
                .filter(|(k, v)| before.get(*k) != Some(*v))
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            for key in before.keys().filter(|k| !after.contains_key(*k)) {
                changed.insert(key, "");
            }
            out["ops"] = ops;
            out["cells"] = json!(changed);
            out["sheet"] = outcome.sheet.into();
            out["selection"] = outcome.selection.map(|a| a.to_string()).into();
            out["notes"] = json!(outcome.notes);
            out["refused"] = json!(outcome.refused);
        }
        Err(fault) => out["fault"] = fault.to_string().into(),
    }
    out
}

/// A list in JSON with a line for each part.
pub(super) fn list(parts: &[Json]) -> String {
    let lines: Vec<String> = parts.iter().map(Json::to_string).collect();
    format!("[\n{}\n]\n", lines.join(",\n"))
}

/// Runs the macros of a file on their own copies of a workbook.
fn check(area: &str, name: &str, blank: &[u8]) {
    let code = text(area, &format!("{name}.bas"));
    let before = cells(blank);
    let mut modules = modules_with(&code);
    let mut samples = Vec::new();
    if name == "samples" {
        let files = ["samples.bas", "Order.cls", "OrderBook.cls"];
        samples.extend(files.map(|f| text(area, &format!("samples/{f}"))));
        modules.push(("Samples", Standard, &samples[0]));
        modules.push(("Order", Class, &samples[1]));
        modules.push(("OrderBook", Class, &samples[2]));
    }
    let bytes = with_macros(blank, &modules).unwrap();
    let mut made = Vec::new();
    for test in tests_in(&code) {
        let mut heard = Heard::default();
        let macro_name = format!("T_{test}");
        let done = run_macro(&bytes, "Test.xlsm", &macro_name, &mut heard, LIMITS);
        made.push(result(test, &heard, done, blank, &before));
    }
    expect(area, &format!("{name}.json"), list(&made));
}

/// All files of an area are compared, so that a new one needs no change here.
pub(super) fn check_all(area: &str, blank: &[u8]) {
    let mut names: Vec<String> = std::fs::read_dir(folder(area))
        .unwrap()
        .filter_map(|f| {
            let name = f.unwrap().file_name().into_string().unwrap();
            name.strip_suffix(".bas").map(str::to_owned)
        })
        .collect();
    names.sort();
    assert!(!names.is_empty());
    names.iter().for_each(|name| check(area, name, blank));
}

#[test]
fn macros() {
    check_all(AREA, &workbook(AREA));
}

/// Macros of random pieces do and say the same.
#[test]
fn random() {
    const PIECES: &[&str] = &[
        "Range",
        "Cells",
        "Rows",
        "Columns",
        "ActiveSheet",
        "Selection",
        "Offset",
        "Resize",
        "Value",
        "Formula",
        "Delete",
        "Insert",
        "Copy",
        "Cut",
        "Font",
        "Bold",
        "Find",
        "Array",
        "Text",
        "Clear",
        "\"a\"",
        "\"A1:B2\"",
        "\"C3\"",
        "\"B2:C3,E5\"",
        "\"=A1*2\"",
        "\"=SUM(C2:C5)\"",
        "1",
        "2.5",
        "-1",
        "0",
        "=",
        "(",
        ")",
        ",",
        ".",
        ":",
        "&",
        "+",
        "*",
        "Empty",
        "Nothing",
        "True",
        "Null",
        "xlUp",
        "xlDown",
        "xlToLeft",
        "[A1]",
        "Worksheets",
        "Union",
        "End",
        "Is",
        "Not",
        "Merge",
        "UnMerge",
        "AutoFill",
        "Name",
        "Replace",
        "Count",
        "Address",
        "Row",
        "Column",
        "Select",
        "Activate",
        "\n",
        "\n",
        "Sheets(2)",
        "NumberFormat",
        "\"0.00\"",
        "Interior",
        "Color",
        "vbRed",
        "EntireRow",
        "EntireColumn",
        "CurrentRegion",
        "UsedRange",
        "Hidden",
        "FormulaR1C1",
        "\"=RC[-1]\"",
    ];
    const GOOD: &[&str] = &[
        "For i = 1 To 5: Cells(i, 1).Value = Range(\"C2\").Offset(i, 0).Value * 2: Next",
        "With Range(\"A2\").Resize(2, 2): .Copy Range(\"H9\"): .Font.Bold = True: .Offset(1).Delete xlUp: End With",
        "Range(\"B2:B3\").Insert xlDown: Columns(2).Delete: Rows(\"2:3\").Insert: Range(\"A1:B1\").Merge",
        "Set r = Cells.Find(\"Rome\"): r.EntireRow.Delete: Range(\"A1\").CurrentRegion.Copy Range(\"H2\")",
        "Range(\"A2:A3\").Cut Range(\"C4\"): Range(\"G1:G3\").Formula = \"=C1*2\": Range(\"G1:G3\").Copy: Range(\"H5\").PasteSpecial xlPasteValues",
        "Range(\"E2:E5\").Value = Range(\"C2:C5\").Value: Range(\"E2\").AutoFill Range(\"E2:E9\"): Debug.Print Range(\"E9\").Value",
        "Sheets(2).Range(\"B2:C3\").FormulaR1C1 = \"=R[-1]C+1\": Rows(3).Hidden = True: Debug.Print Cells(9, 1).End(xlUp).Address",
        "Set r = Union(Range(\"A1:A2\"), Range(\"C3\")): r.Interior.Color = vbRed: r.Value = 5: Rows(2).Delete: Debug.Print r.Address",
    ];
    let mut seed = 11u64;
    let mut next = |limit: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % limit
    };
    let blank = workbook(AREA);
    let before = cells(&blank);
    let limits = Limits::new(200_000, Duration::from_secs(20));
    let mut made = Vec::new();
    for round in 0..240 {
        let mut words: Vec<&str> = GOOD[round % GOOD.len()]
            .split_inclusive([' ', '(', ')', ',', '.', ':'])
            .collect();
        for _ in 0..next(3) {
            let at = next(words.len() + 1);
            words.insert(at, PIECES[next(PIECES.len())]);
            words.remove(next(words.len()));
        }
        let code = format!(
            "Sub Main()\nOn Error Resume Next\n{}\nDebug.Print Err.Description\nEnd Sub",
            words.concat()
        );
        let bytes = with_macros(&blank, &modules_with(&code)).unwrap();
        let mut heard = Heard::default();
        let done = run_macro(&bytes, "Test.xlsm", "Main", &mut heard, limits);
        // The two count steps in ways of their own.
        if matches!(&done, Err(fault) if fault.kind == FaultKind::Limit) {
            continue;
        }
        let mut out = result(&round.to_string(), &heard, done, &blank, &before);
        out["code"] = code.into();
        made.push(out);
    }
    expect(AREA, "random.json", list(&made));
}

/// A host that the test can look at while the macros keep it.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Heard>>);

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
        false
    }
}

/// The parts of a text, each with the line that starts it and what follows.
fn parts<'a>(text: &'a str, start: &str) -> Vec<(&'a str, &'a str)> {
    let mut out = Vec::new();
    for part in format!("\n{text}").split(&format!("\n{start} ")).skip(1) {
        let head = part.split('\n').next().unwrap();
        let at = text.find(part).unwrap();
        out.push((
            &text[at..at + head.len()],
            text[at + head.len()..at + part.len()].trim_matches('\n'),
        ));
    }
    out
}

fn event(words: &str) -> Event {
    let (name, rest) = words.split_once(' ').unwrap_or((words, ""));
    let cell = || Area::parse(rest).map(|a| (a.top, a.left)).unwrap();
    match name {
        "open" => Event::Open,
        "close" => Event::BeforeClose,
        "save" => Event::BeforeSave,
        "saved" => Event::AfterSave,
        "selected" => Event::Selected,
        "activated" => Event::Activated { from: rest.into() },
        "delete" => Event::BeforeDelete { sheet: rest.into() },
        "click" => Event::BeforeDoubleClick {
            row: cell().0,
            col: cell().1,
        },
        "menu" => Event::BeforeRightClick,
        "link" => Event::FollowHyperlink {
            row: cell().0,
            col: cell().1,
        },
        // Such as `chart 0 resize Chart 1`. The macros here count charts of one name from 1, though
        // the app counts them from 0, as Blood does.
        "chart" => {
            let parts: Vec<&str> = rest.splitn(3, ' ').collect();
            Event::Chart {
                name: parts[2].into(),
                nth: parts[0].parse::<usize>().unwrap() + 1,
                what: match parts[1] {
                    "activate" => ChartEvent::Activate,
                    "deactivate" => ChartEvent::Deactivate,
                    "resize" => ChartEvent::Resize,
                    "menu" => ChartEvent::BeforeRightClick,
                    _ => ChartEvent::BeforeDoubleClick,
                },
            }
        }
        _ => panic!("{words}"),
    }
}

/// Workbooks with macros that stay open, as `sessions.txt` of an area tells.
pub(super) fn check_sessions(area: &str, blank: &[u8]) {
    let all = text(area, "sessions.txt");
    let mut made = Vec::new();
    for (head, body) in parts(&all, "==") {
        let (name, is_on) = head
            .strip_suffix(" off")
            .map_or((head, true), |n| (n, false));
        let mut modules = modules_with("");
        let mut steps = Vec::new();
        for (head, text) in parts(body, "--") {
            let Some(module) = head.strip_prefix("module ") else {
                steps.push((head, text));
                continue;
            };
            let (module, kind) = module.split_once(' ').unwrap_or((module, ""));
            match modules.iter_mut().find(|m| m.0 == module) {
                Some(known) => known.2 = text,
                None => {
                    modules.push((module, if kind == "class" { Class } else { Standard }, text))
                }
            }
        }
        let mut bytes: Arc<[u8]> = with_macros(blank, &modules).unwrap().into();
        let host = Shared::default();
        let (send, replies) = channel();
        let done = Box::new(move |reply| drop(send.send(reply)));
        let session = Session::start(is_on, LIMITS, Box::new(host.clone()), done).unwrap();
        let (mut sheet, mut selection) = ("Data".to_owned(), vec![Area::cell(0, 0)]);
        let mut file_name = "Test.xlsm".to_owned();
        for (at, (step, text)) in steps.iter().enumerate() {
            let (word, rest) = step.split_once(' ').unwrap_or((step, ""));
            let what = match word {
                "run" => What::Run(rest.into()),
                "event" => What::Event(event(rest)),
                "timer" => What::Timer,
                "key" => What::Key(Key::parse(rest).unwrap()),
                "edit" | "file" => {
                    let ops: Json = serde_json::from_str(text).unwrap();
                    bytes = edited(&bytes, &ops).into();
                    if word == "file" {
                        continue;
                    }
                    What::Event(Event::Edited(ops.as_array().unwrap().clone()))
                }
                "look" => {
                    let (to, cells) = rest.split_once(' ').unwrap();
                    sheet = to.into();
                    selection = cells.split(',').map(|c| Area::parse(c).unwrap()).collect();
                    continue;
                }
                "name" => {
                    file_name = rest.into();
                    continue;
                }
                "code" => {
                    modules[3].2 = text;
                    bytes = with_macros(blank, &modules).unwrap().into();
                    continue;
                }
                _ => panic!("{step}"),
            };
            let task = Task {
                bytes: bytes.clone(),
                file_name: file_name.clone(),
                sheet: sheet.clone(),
                selection: selection.clone(),
                what,
            };
            assert!(session.send(task), "{name}: {step}");
            let reply = replies.recv().unwrap();
            let heard = std::mem::take(&mut *host.0.lock().unwrap());
            let before = cells(&bytes);
            let ops = reply
                .result
                .as_ref()
                .map_or(Json::Null, |o| Json::from(o.ops.clone()));
            let mut out = result(
                &format!("{name} {at}"),
                &heard,
                reply.result,
                &bytes,
                &before,
            );
            out["canceled"] = reply.is_canceled.into();
            let keys = reply.keys.iter();
            out["keys"] = keys
                .map(|k| json!([k.control, k.shift, k.alt, k.name]))
                .collect();
            out["timer"] = reply.next_timer.is_some().into();
            made.push(out);
            if ops != Json::Null && ops != json!([]) {
                bytes = edited(&bytes, &ops).into();
            }
        }
    }
    expect(area, "sessions.json", list(&made));
}

#[test]
fn sessions() {
    check_sessions(AREA, &workbook(AREA));
}

/// How long the macros take that `blood/sheet_macros/src/benches.blood` measures too:
/// `cargo test --release -p cowork-office sheet_macros::measure -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn measure() {
    let head = "Dim i As Long, x As Double, ws As Worksheet\nSet ws = Worksheets(\"Data\")\n";
    let cases = [
        (
            "write",
            "For i = 1 To 100000\nws.Cells(i, 1).Value = i\nNext",
        ),
        (
            "read",
            "For i = 1 To 100000\nx = x + ws.Cells(i, 1).Value\nNext",
        ),
        (
            "array",
            "Dim a(1 To 10000, 1 To 10)\nDim j As Long\nFor i = 1 To 10000\nFor j = 1 To 10\na(i, j) = i + j\nNext\nNext\nws.Range(\"A1:J10000\").Value = a",
        ),
        ("steps", "For i = 1 To 1000000\nx = x + i * 2\nNext"),
        ("insert", "For i = 1 To 1000\nws.Rows(5).Insert\nNext"),
        (
            "insert and write",
            "For i = 1 To 1000\nws.Rows(5).Insert\nws.Cells(5, 1).Value = i\nNext",
        ),
    ];
    let rows: Vec<Json> = (0..5000)
        .map(|i| json!([i, format!("text {i}"), format!("=A{}*2", i + 1)]))
        .collect();
    let small = blank_xlsx(&["Data".into()]).unwrap();
    let large = edited(
        &small,
        &json!([{"op": "set", "range": "Data!A1", "values": rows}]),
    );
    for (name, code) in cases {
        let bytes = if name.starts_with("insert") {
            &large
        } else {
            &small
        };
        let code = format!("Sub Main()\n{head}{code}\nEnd Sub");
        let bytes = with_macros(bytes, &[("Module1", Standard, &code)]).unwrap();
        let mut best = Duration::MAX;
        let mut count = 0;
        for _ in 0..3 {
            let start = Instant::now();
            let mut heard = Heard::default();
            let outcome =
                run_macro(&bytes, "Test.xlsm", "Main", &mut heard, Limits::PERSON).unwrap();
            best = best.min(start.elapsed());
            count = outcome.ops.len();
        }
        println!("{name}: {best:?}, {count} operations");
    }
}
