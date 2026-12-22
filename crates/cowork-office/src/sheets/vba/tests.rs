mod cells;
mod charts;
mod code;
mod events;
mod excel;
mod form_runs;
mod forms;
mod language;
mod lists;
mod macros;
mod pivots;
mod things;
mod words;

use std::time::Duration;

use super::sample::{project_bytes, with_macros};
use super::*;
use crate::sheets::write::blank_xlsx;

#[test]
fn modules_are_read_from_their_packed_streams() {
    let long: String = (0..2000)
        .map(|i| format!("' Zeile {i} für später\n"))
        .collect();
    let xlsm = with_macros(
        &blank_xlsx(&["Data".into()]).unwrap(),
        &[
            ("Module1", ModuleKind::Standard, &long),
            ("ThisWorkbook", ModuleKind::Document, "Sub A()\nEnd Sub"),
            ("Person", ModuleKind::Class, "Public Name As String"),
        ],
    )
    .unwrap();
    assert!(has_project(&xlsm));
    let project = read_project(&xlsm).unwrap().unwrap();
    let kinds: Vec<_> = project
        .modules
        .iter()
        .map(|m| (m.name.as_str(), m.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("Module1", ModuleKind::Standard),
            ("ThisWorkbook", ModuleKind::Document),
            ("Person", ModuleKind::Class)
        ]
    );
    // The attribute lines are hidden, as in the VBA editor.
    assert_eq!(project.modules[0].source, long.trim_end());
    assert_eq!(
        read_project(&blank_xlsx(&["A".into()]).unwrap()).unwrap(),
        None
    );
}

#[test]
fn damaged_projects_give_an_error_and_never_panic() {
    let good = project_bytes(&[("Module1", ModuleKind::Standard, "Sub A()\nEnd Sub")]).unwrap();
    let mut seed = 7u64;
    let mut next = || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize
    };
    for round in 0..3000 {
        let mut bad = good.clone();
        for _ in 0..=round % 8 {
            let at = next() % bad.len();
            bad[at] = next() as u8;
        }
        bad.truncate(if round % 5 == 0 {
            next() % good.len()
        } else {
            good.len()
        });
        let _ = parse_project(&bad);
    }
}

/// Answers messages from a list, and keeps what is printed and shown.
#[derive(Default)]
struct TestHost {
    lines: Vec<String>,
    shown: Vec<String>,
    titles: Vec<String>,
    buttons: Vec<Button>,
    answers: Vec<Option<String>>,
    /// Stops the macro after so many lines.
    lines_until_stop: Option<usize>,
}

impl Host for TestHost {
    fn show_message(&mut self, message: Message) -> Option<Button> {
        self.shown.push(message.text);
        self.titles.push(message.title);
        Some(
            self.buttons
                .pop()
                .unwrap_or(message.buttons[message.default]),
        )
    }

    fn ask(&mut self, question: Question) -> Option<String> {
        self.shown.push(question.text);
        self.titles.push(question.title);
        self.answers.pop().unwrap_or(Some(question.default))
    }

    fn print(&mut self, line: &str) {
        self.lines.push(line.to_owned());
    }

    fn is_stopped(&self) -> bool {
        let limit = self.lines_until_stop;
        limit.is_some_and(|limit| self.lines.len() >= limit)
    }
}

const TEST_LIMITS: Limits = Limits::new(20_000_000, Duration::from_secs(60));

type Modules<'a> = [(&'a str, ModuleKind, &'a str)];

fn run_modules(modules: &Modules, name: &str) -> Result<(Outcome, Vec<String>), Fault> {
    let xlsm = with_macros(&blank_xlsx(&["Sheet1".into()]).unwrap(), modules).unwrap();
    let mut host = TestHost::default();
    let outcome = run_macro(&xlsm, "Test.xlsm", name, &mut host, TEST_LIMITS)?;
    Ok((outcome, host.lines))
}

fn run_code(code: &str) -> Result<(Outcome, Vec<String>), Fault> {
    run_modules(&[("Module1", ModuleKind::Standard, code)], "Main")
}

/// What statements print, without a Sub around them.
fn prints(code: &str) -> Vec<String> {
    match run_code(&format!("Sub Main()\n{code}\nEnd Sub")) {
        Ok((_, lines)) => lines,
        Err(fault) => panic!("{fault}"),
    }
}

/// The number of the error that a statement gives, and its line.
fn fails(code: &str) -> (i32, u32) {
    let fault = run_code(&format!("Sub Main()\n{code}\nEnd Sub")).unwrap_err();
    (fault.number, fault.place.map_or(0, |p| p.line))
}
