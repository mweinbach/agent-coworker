//! Lists the macros of a workbook and runs one.

use std::time::Duration;

use serde_json::Value as Json;

use super::ast;
use super::book::Book;
use super::excel::Excel;
use super::fault::{Fault, FaultKind, Place};
use super::host::Host;
use super::machine::{self, Machine, STACK};
use super::objects;
use super::parser::parse;
use super::project::{Module, ModuleKind, Project, is_editable, read_project};
use crate::sheets::model::{Area, Workbook};

/// How much a macro may do before it is stopped.
#[derive(Debug, Clone, Copy)]
pub struct Limits(machine::Limits);

impl Limits {
    /// For a macro that a person watches and can stop.
    pub const PERSON: Self = Self(machine::Limits {
        steps: 5_000_000_000,
        time: Duration::from_secs(600),
    });
    /// For a macro that the assistant runs.
    pub const ASSISTANT: Self = Self(machine::Limits {
        steps: 1_000_000_000,
        time: Duration::from_secs(60),
    });

    pub const fn new(steps: u64, time: Duration) -> Self {
        Self(machine::Limits { steps, time })
    }
}

/// A Sub that a person can run: a public one without arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Macro {
    pub module: String,
    pub name: String,
    /// The line of its first statement, counted from 1.
    pub line: u32,
}

impl Macro {
    pub fn full_name(&self) -> String {
        format!("{}.{}", self.module, self.name)
    }
}

/// What a macro did.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    /// The changes, as the operations of `edit_file`.
    pub ops: Vec<Json>,
    /// The sheet to show, and what is selected on it.
    pub sheet: String,
    pub selection: Option<Area>,
    /// What was left out or is different here.
    pub notes: Vec<String>,
    /// What the macro asked for and did not get, and went on without.
    pub refused: Vec<String>,
}

fn is_word(text: &str, word: &str) -> bool {
    text.eq_ignore_ascii_case(word)
}

/// The macros that a person can run, in the order of the modules.
pub fn macros(project: &Project) -> Vec<Macro> {
    let modules = project.modules.iter();
    let modules = modules.filter(|m| matches!(m.kind, ModuleKind::Standard | ModuleKind::Document));
    modules.flat_map(macros_of).collect()
}

/// Looks only at the lines that start a Sub, so that a mistake elsewhere in the module does not
/// hide its macros.
fn macros_of(module: &Module) -> Vec<Macro> {
    let mut found = Vec::new();
    let mut lines = module.source.lines().enumerate();
    while let Some((at, line)) = lines.next() {
        let mut line = line.trim().to_owned();
        while line.ends_with(" _") {
            line.pop();
            match lines.next() {
                Some((_, next)) => line.push_str(next.trim()),
                None => break,
            }
        }
        let mut words = line.split_whitespace().peekable();
        if is_word(&line, "Option Private Module") {
            return Vec::new();
        }
        words.next_if(|w| is_word(w, "Public"));
        words.next_if(|w| is_word(w, "Static"));
        if !words.next().is_some_and(|w| is_word(w, "Sub")) {
            continue;
        }
        let rest: String = words.collect::<Vec<_>>().join(" ");
        let end = rest
            .find(|c: char| !c.is_alphanumeric() && c != '_')
            .unwrap_or(rest.len());
        let (name, rest) = rest.split_at(end);
        let arguments = rest
            .trim_start()
            .strip_prefix('(')
            .map_or("", |r| r.split(')').next().unwrap_or(r));
        if name.is_empty() || !arguments.trim().is_empty() {
            continue;
        }
        found.push(Macro {
            module: module.name.clone(),
            name: name.to_owned(),
            line: at as u32 + 1,
        });
    }
    found
}

/// Finds a macro by a name such as `Update` or `Module1.Update`.
pub fn find_macro<'a>(macros: &'a [Macro], name: &str) -> Option<&'a Macro> {
    let (module, name) = match name.rsplit_once('.') {
        Some((module, name)) => (Some(module), name),
        None => (None, name),
    };
    let fits = |m: &&Macro| {
        is_word(&m.name, name) && module.is_none_or(|module| is_word(&m.module, module))
    };
    macros.iter().find(fits)
}

fn problem(text: impl Into<String>) -> Fault {
    let mut fault = *Fault::with(0, text);
    fault.kind = FaultKind::Invalid;
    fault
}

/// Runs a macro on a copy of the workbook in memory. Nothing is stored: the changes come back as
/// operations, and only when the macro reached its end.
///
/// This takes as long as the macro does, so it must not be called on the UI thread.
pub fn run_macro(
    bytes: &[u8],
    file_name: &str,
    name: &str,
    host: &mut (dyn Host + Send),
    limits: Limits,
) -> Result<Outcome, Fault> {
    // Macros can call themselves deeply, which needs a stack of its own size.
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .name("macro".into())
            .stack_size(STACK)
            .spawn_scoped(scope, || {
                let result = run(bytes, file_name, name, host, limits);
                objects::clear();
                result
            })
            .map_err(|_| problem("There is not enough memory to run the macro."))?;
        thread.join().unwrap_or_else(|_| {
            Err(problem(
                "The macro could not be run because of a mistake in this app.",
            ))
        })
    })
}

fn run(
    bytes: &[u8],
    file_name: &str,
    name: &str,
    host: &mut (dyn Host + Send),
    limits: Limits,
) -> Result<Outcome, Fault> {
    let project = read_project(bytes).map_err(problem)?;
    let project = project.ok_or_else(|| problem("This file has no macros."))?;
    if !is_editable(bytes) {
        return Err(problem(
            "Macros can only be read in this kind of file. Save it as an Excel macro-enabled workbook (.xlsm) in Excel to run them here.",
        ));
    }
    let list = macros(&project);
    let wanted =
        find_macro(&list, name).ok_or_else(|| problem(format!("There is no macro \"{name}\".")))?;
    let mut modules: Vec<ast::Module> = Vec::new();
    let mut broken = Vec::new();
    for module in &project.modules {
        match parse(module) {
            Ok(module) => modules.push(module),
            Err(error) if module.name == wanted.module => {
                let mut fault = problem(error.text);
                fault.place = Some(Place {
                    module: module.name.clone(),
                    procedure: wanted.name.clone(),
                    line: error.line,
                });
                return Err(fault);
            }
            Err(error) => broken.push(format!(
                "{}, line {}: {}",
                module.name, error.line, error.text
            )),
        }
    }
    let book = Book::open(bytes).map_err(problem)?;
    let documents = document_modules(&book.model, &project);
    let excel = Excel::new(book, file_name, documents);
    let mut machine = Machine::new(modules, broken, excel, host, limits.0);
    machine.prepare().map_err(|f| *f)?;
    match machine.start(&wanted.module.to_lowercase(), &wanted.name.to_lowercase()) {
        Err(fault) if fault.kind != FaultKind::End => return Err(*fault),
        _ => {}
    }
    machine.finish_charts();
    let Machine { excel, refused, .. } = machine;
    let (sheet, selection) = excel.view();
    let notes = excel.notes;
    let ops = excel.book.finish().map_err(|f| *f)?;
    Ok(Outcome {
        ops,
        sheet,
        selection,
        notes,
        refused,
    })
}

/// The names of the module of the workbook and of those of its sheets, in lower case.
fn document_modules(book: &Workbook, project: &Project) -> (String, Vec<String>) {
    let documents = project
        .modules
        .iter()
        .filter(|m| m.kind == ModuleKind::Document);
    let mut documents: Vec<String> = documents.map(|m| m.name.to_lowercase()).collect();
    let mut take = |name: &str| {
        documents
            .iter()
            .position(|d| *d == name)
            .map(|at| documents.remove(at))
    };
    let own = book
        .code_name
        .as_deref()
        .unwrap_or("ThisWorkbook")
        .to_lowercase();
    // Its name can be translated, but it is the first one.
    let workbook = take(&own).unwrap_or(own);
    let known: Vec<Option<String>> = book
        .sheets
        .iter()
        .map(|s| take(&s.code_name.as_ref()?.to_lowercase()))
        .collect();
    // Files that other programs wrote can lack the names, and have the modules in order.
    let mut rest = documents.into_iter();
    let sheets = known.into_iter().zip(&book.sheets).map(|(known, sheet)| {
        known.or_else(|| rest.next()).unwrap_or_else(|| {
            sheet
                .code_name
                .as_ref()
                .unwrap_or(&sheet.name)
                .to_lowercase()
        })
    });
    (workbook, sheets.collect())
}
