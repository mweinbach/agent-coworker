//! Fixtures for `blood/vba`: what macros print and which errors they give.
//!
//! The files hold the macros as well, so that new ones are added there by hand, without a result.

use std::time::Duration;

use serde_json::{Value, json};

use super::{expect, expect_like};
use crate::sheets::vba::sample::with_macros;
use crate::sheets::vba::{Button, Host, Limits, Message, ModuleKind, Question, run_macro};
use crate::sheets::write::blank_xlsx;

const LIMITS: Limits = Limits::new(20_000_000, Duration::from_secs(60));

/// Gives the usual answer to everything, and keeps what was printed and shown.
#[derive(Default)]
struct Heard {
    lines: Vec<String>,
    shown: Vec<String>,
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

fn read(name: &str) -> String {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/interop/vba/");
    std::fs::read_to_string(format!("{folder}{name}")).expect("the macros")
}

fn run(modules: &[(&str, ModuleKind, &str)], name: &str) -> (Heard, Option<String>) {
    let blank = blank_xlsx(&["Sheet1".into()]).expect("a workbook");
    let bytes = with_macros(&blank, modules).expect("a workbook with macros");
    let mut heard = Heard::default();
    let result = run_macro(&bytes, "Test.xlsm", name, &mut heard, LIMITS);
    (heard, result.err().map(|fault| fault.to_string()))
}

/// Each line has an expression, a tab, and the type and text of its value, or the error.
#[test]
fn expressions() {
    let mut made = String::new();
    for line in read("expressions.txt").lines() {
        let expression = line.split('\t').next().unwrap_or_default();
        let code = format!(
            "Sub Main()\nDim v\nv = {expression}\nIf IsError(v) Then v = CStr(v)\nDebug.Print TypeName(v) & \" \" & v\nEnd Sub"
        );
        let (heard, fault) = run(&[("Module1", ModuleKind::Standard, &code)], "Main");
        let result = fault.unwrap_or_else(|| heard.lines.join("|"));
        // Each result has to stay on its line.
        let result = [("\\", "\\\\"), ("\n", "\\n"), ("\r", "\\r"), ("\t", "\\t")]
            .iter()
            .fold(result, |text, (sign, new)| text.replace(sign, new));
        made.push_str(&format!("{expression}\t{result}\n"));
    }
    expect_like("vba", "expressions.txt", made.as_bytes(), lines_differ);
}

/// The first line that differs. The last digits of a sine or a power depend on the system.
fn lines_differ(kept: &[u8], made: &[u8]) -> Option<String> {
    let (kept, made) = (std::str::from_utf8(kept), std::str::from_utf8(made));
    let (Ok(kept), Ok(made)) = (kept, made) else {
        return Some("It is no text".to_owned());
    };
    if kept.lines().count() != made.lines().count() {
        return Some("It has more or fewer lines".to_owned());
    }
    let is_near = |kept: &str, made: &str| {
        let number = |line: &str| {
            let (start, value) = line.rsplit_once("\tDouble ")?;
            Some((start.to_owned(), value.parse::<f64>().ok()?))
        };
        match (number(kept), number(made)) {
            (Some((a, x)), Some((b, y))) => a == b && (x - y).abs() <= x.abs() * 1e-13,
            _ => false,
        }
    };
    let mut lines = kept.lines().zip(made.lines());
    let (kept, made) = lines.find(|(a, b)| a != b && !is_near(a, b))?;
    Some(format!("  kept {kept}\n  made {made}"))
}

/// Programs with their modules, what they print and show, and the error that ends them.
#[test]
fn programs() {
    let programs: Vec<Value> = serde_json::from_str(&read("programs.json")).expect("programs");
    let mut made = String::from("[\n");
    for (at, program) in programs.iter().enumerate() {
        let list = program["modules"].as_array().expect("modules");
        let modules: Vec<_> = list
            .iter()
            .map(|m| {
                let text = |at: usize| m[at].as_str().expect("a text");
                let kind = match text(1) {
                    "Class" => ModuleKind::Class,
                    "Document" => ModuleKind::Document,
                    _ => ModuleKind::Standard,
                };
                (text(0), kind, text(2))
            })
            .collect();
        let (heard, fault) = run(&modules, "Main");
        let result = json!({
            "name": program["name"], "modules": program["modules"],
            "lines": heard.lines, "shown": heard.shown, "fault": fault,
        });
        let comma = if at + 1 < programs.len() { "," } else { "" };
        made.push_str(&format!("{result}{comma}\n"));
    }
    made.push_str("]\n");
    expect("vba", "programs.json", made);
}
