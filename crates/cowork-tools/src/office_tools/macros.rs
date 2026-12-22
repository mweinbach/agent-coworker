//! `sheet_macros` and `sheet_run_macro`.
//!
//! A macro is code from a file, so running one needs the same approval as a risky command. It runs
//! on the bytes that were read before the question, and its result is saved only when the file
//! still has these bytes. So nobody can swap the code or the data in between.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use cowork_office::sheets::convert::{Saved, edit_file};
use cowork_office::sheets::edit::{has_signed_macros, parse_ops};
use cowork_office::sheets::model::Area;
use cowork_office::sheets::vba::{
    self, Action, Button, Fault, FaultKind, FormView, Host, Limits, Lock, Macro, Message,
    ModuleKind, Outcome, Project, Question,
};
use serde_json::{Map, Value, json};

use super::macro_code::SheetEditMacrosTool;
use super::macro_forms::{self, Filler};
use super::sheets::{file_name, keep_old, report_text, text_arg};
use super::{Target, deny_read_only, file_text, required_str, with_file, write_file};
use crate::context::{
    ApprovalDecisionRequest, BuiltinTool, ToolError, ToolExecutionContext, ToolExecutionPolicy,
    ToolOutput, ToolResult, resolve_tool_path,
};

/// Characters of code in one answer.
const MAX_CODE: usize = 40_000;
/// Characters of what a macro printed and showed in one answer.
const MAX_OUTPUT: usize = 10_000;
const MAX_LISTED: usize = 500;
const RUN: &str = "sheet_run_macro";
pub(super) const PASSWORD: &str =
    "Password of protected macro code. Only one that the user gave you for this file.";

pub(super) fn tools() -> Vec<Arc<dyn BuiltinTool>> {
    vec![
        Arc::new(SheetMacrosTool),
        Arc::new(SheetEditMacrosTool),
        Arc::new(SheetRunMacroTool),
    ]
}

pub(super) fn project_of(bytes: &[u8]) -> Result<Project, String> {
    vba::read_project(bytes)?.ok_or_else(|| "This file has no macros.".into())
}

/// Refuses code that is protected, unless the password is right.
pub(super) fn check_lock(bytes: &[u8], password: Option<&str>) -> Result<(), String> {
    let lock = vba::read_lock(bytes)?;
    let Some(reason) = lock.refusal(password) else {
        return Ok(());
    };
    Err(match (lock, password) {
        (Lock::Password(_), None) => format!(
            "{reason} Its macros can be listed and run. Pass 'password' only when the user gave it to you for this file. Never guess it, and do not look for it or for another way to the code."
        ),
        _ => reason,
    })
}

fn kind_name(kind: ModuleKind) -> &'static str {
    match kind {
        ModuleKind::Standard => "standard module",
        ModuleKind::Class => "class module",
        ModuleKind::Document => "code of the workbook or a sheet",
        ModuleKind::Form => "code of a form",
    }
}

fn overview(bytes: &[u8], name: &str) -> Result<String, String> {
    let project = project_of(bytes)?;
    let macros = vba::macros(&project);
    let mut out = String::new();
    if macros.is_empty() {
        out.push_str("There is code, but no macro that can be started.\n");
    } else {
        out.push_str("Macros that can be started:\n");
        for entry in macros.iter().take(MAX_LISTED) {
            let _ = writeln!(out, "- {} (line {})", entry.full_name(), entry.line);
        }
    }
    out.push_str("Modules, whose code can be read with 'module':\n");
    for module in project.modules.iter().take(MAX_LISTED) {
        let lines = module.source.lines().count();
        let kind = kind_name(module.kind);
        let _ = writeln!(out, "- {} ({kind}, {lines} lines)", module.name);
    }
    if macros.len().max(project.modules.len()) > MAX_LISTED {
        let _ = writeln!(out, "Only the first {MAX_LISTED} of each are listed.");
    }
    if let Some(project) = vba::extract_project(bytes)? {
        out.push_str(&macro_forms::listing(&vba::read_forms(&project)?));
    }
    let book = cowork_office::sheets::read(bytes, name)?;
    let buttons = book
        .sheets
        .iter()
        .flat_map(|sheet| sheet.buttons.iter().map(move |button| (sheet, button)));
    for (sheet, button) in buttons.take(MAX_LISTED) {
        let from = button.anchor.from;
        let _ = writeln!(
            out,
            "Button {:?} at {} on sheet {:?} runs {}.",
            button.text,
            Area::cell(from.row, from.col),
            sheet.name,
            button.macro_name
        );
    }
    if keep_old(bytes, Path::new(name)).is_err() {
        out.push_str("Running or changing a macro makes a new file here: pass an 'output' that ends in .xlsm.\n");
    }
    match vba::read_lock(bytes)? {
        Lock::Open => {}
        Lock::Password(_) => out.push_str("The code is protected with a password.\n"),
        Lock::Sealed => out.push_str("The code is closed for everyone and cannot be read.\n"),
    }
    if has_signed_macros(bytes) {
        out.push_str(
            "The macros are digitally signed. Changing their code removes the signature.\n",
        );
    }
    Ok(out)
}

fn code(bytes: &[u8], name: &str, from: usize, password: Option<&str>) -> Result<String, String> {
    check_lock(bytes, password)?;
    let project = project_of(bytes)?;
    let mut modules = project.modules.iter();
    let Some(module) = modules.find(|m| m.name.eq_ignore_ascii_case(name)) else {
        let names: Vec<&str> = project.modules.iter().map(|m| m.name.as_str()).collect();
        return Err(format!(
            "There is no module {name:?}. The modules are {}.",
            names.join(", ")
        ));
    };
    let count = module.source.lines().count();
    let mut out = format!(
        "{} ({}, {count} lines), with line numbers:\n",
        module.name,
        kind_name(module.kind)
    );
    for (index, line) in module.source.lines().enumerate().skip(from - 1) {
        if out.len() + line.len() > MAX_CODE && index >= from {
            let _ = writeln!(
                out,
                "This answer is full. Read on with \"from_line\": {}.",
                index + 1
            );
            break;
        }
        let _ = writeln!(out, "{}\t{line}", index + 1);
    }
    Ok(out)
}

struct SheetMacrosTool;

#[async_trait]
impl BuiltinTool for SheetMacrosTool {
    fn name(&self) -> &str {
        "sheet_macros"
    }

    fn description(&self) -> &str {
        "List the VBA macros of an Excel workbook (.xlsm, .xltm, .xlam, .xls, .xlsb) with its modules and the buttons that run them, or read the code of a module. Reading never runs anything."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": "Path to the workbook." },
                "module": { "type": "string", "description": "Module whose code to read, such as 'Module1'. Without it the macros and modules are listed." },
                "from_line": { "type": "integer", "minimum": 1, "description": "First line of the code to read, for a long module." },
                "password": { "type": "string", "description": PASSWORD }
            },
            "required": ["file"],
            "additionalProperties": false
        })
    }

    fn execution_policy(&self) -> ToolExecutionPolicy {
        ToolExecutionPolicy::ParallelRead
    }

    async fn execute(
        &self,
        args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let file = required_str(&args, "file")?.to_owned();
        let from = args.get("from_line").and_then(Value::as_u64).unwrap_or(1);
        let from = usize::try_from(from).unwrap_or(usize::MAX).max(1);
        let answer = with_file(ctx, &file, move |bytes, path| {
            match text_arg(&args, "module") {
                Some(module) => code(&bytes, module, from, text_arg(&args, "password")),
                None => overview(&bytes, &file_name(path)),
            }
        });
        Ok(file_text(answer.await?))
    }
}

/// Lines that a macro wrote, up to `MAX_OUTPUT`.
#[derive(Default)]
struct Lines {
    text: String,
    is_full: bool,
}

impl Lines {
    fn add(&mut self, line: &str) {
        if self.is_full {
            return;
        }
        let room = MAX_OUTPUT.saturating_sub(self.text.len());
        self.text.push('\n');
        self.text.extend(line.chars().take(room));
        if line.len() > room {
            self.is_full = true;
            self.text.push_str("\n[The rest is left out.]");
        }
    }
}

/// Stands in for the person at the screen: gives the answers of the call, and keeps what a person
/// would have seen.
struct Unattended {
    ctx: ToolExecutionContext,
    answers: VecDeque<Option<String>>,
    shown: Lines,
    printed: Lines,
    forms: Filler,
    /// Why the macro cannot go on without a person, which ends it.
    open: Option<String>,
}

/// What to say about a question without an answer.
fn unanswered(question: &str) -> String {
    format!(
        "it asked something that 'answers' has no fitting answer for: {question}. Pass the answers to all its questions, in order. Ask the user when you do not know one"
    )
}

impl Host for Unattended {
    fn show_message(&mut self, message: Message) -> Option<Button> {
        self.shown.add(&format!("- {}", message.text));
        if let [only] = message.buttons[..] {
            return Some(only);
        }
        let answer = self.answers.pop_front().flatten();
        let pressed = answer.as_deref().and_then(|answer| {
            let mut buttons = message.buttons.iter().copied();
            buttons.find(|b| b.label().eq_ignore_ascii_case(answer.trim()))
        });
        if pressed.is_none() {
            let labels: Vec<&str> = message.buttons.iter().map(|b| b.label()).collect();
            let question = format!("{} (one of {})", message.text, labels.join(", "));
            self.open = Some(unanswered(&question));
        }
        pressed
    }

    fn ask(&mut self, question: Question) -> Option<String> {
        self.shown.add(&format!("- {}", question.text));
        let answer = self.answers.pop_front();
        if answer.is_none() {
            self.open = Some(unanswered(&format!(
                "{} (a text, or null for Cancel; it suggests {:?})",
                question.text, question.default
            )));
        }
        answer.flatten()
    }

    fn print(&mut self, line: &str) {
        self.printed.add(line);
    }

    fn is_stopped(&self) -> bool {
        self.open.is_some() || self.ctx.is_cancelled()
    }

    fn has_forms(&self) -> bool {
        true
    }

    fn show_forms(&mut self, forms: &[FormView], _: u64) {
        self.forms.show(forms);
    }

    fn next_action(&mut self, waits: bool) -> Option<Action> {
        if !waits && !self.forms.has_more() {
            return None;
        }
        self.forms.next().unwrap_or_else(|why| {
            self.open = Some(why);
            None
        })
    }
}

/// What a run needs, from before the approval.
struct Plan {
    bytes: Arc<[u8]>,
    path: PathBuf,
    name: String,
}

fn plan(bytes: Vec<u8>, path: &Path, name: &str, is_in_place: bool) -> Result<Plan, String> {
    let macros = vba::macros(&project_of(&bytes)?);
    if is_in_place {
        keep_old(&bytes, path)?;
    }
    let Some(found) = vba::find_macro(&macros, name) else {
        let names: Vec<String> = macros.iter().take(50).map(Macro::full_name).collect();
        return Err(format!(
            "There is no macro {name:?} that can be started. The macros are: {}.",
            names.join(", ")
        ));
    };
    Ok(Plan {
        name: found.full_name(),
        bytes: bytes.into(),
        path: path.to_owned(),
    })
}

/// One line for the question to the person. A name must not be able to add lines to it, or to
/// turn around how the rest of it reads.
pub(super) fn clean(text: &str) -> String {
    let is_sly = |c: char| {
        c.is_control()
            || matches!(c, '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    text.chars()
        .map(|c| if is_sly(c) { ' ' } else { c })
        .collect()
}

pub(super) fn on_one_line(path: &Path) -> String {
    clean(&path.display().to_string())
}

/// Asks the person. `title` is the question in short, `what` says exactly what would happen, and
/// `detail` what that means.
pub(super) async fn approve(
    ctx: &ToolExecutionContext,
    title: String,
    what: &str,
    target: &Target,
    detail: String,
) -> ToolResult<bool> {
    if ctx.yolo {
        return Ok(true);
    }
    let Some(handler) = &ctx.approval_handler else {
        return Ok(false);
    };
    let result = match target {
        Target::InPlace => "change this file".to_owned(),
        Target::New(output) => {
            let output = resolve_tool_path(output, &ctx.working_directory)?;
            format!("save the result as {}", on_one_line(&output))
        }
    };
    handler
        .approve_command(ApprovalDecisionRequest {
            title: Some(title),
            command: format!("{what} and {result}"),
            reason: "requires_manual_review".to_owned(),
            category: None,
            detail: Some(detail),
            cwd: ctx.working_directory.clone(),
        })
        .await
        .map_err(ToolError::Execution)
}

/// What the macro said, for the end of the answer.
fn sayings(host: &Unattended) -> String {
    let mut out = String::new();
    if !host.shown.text.is_empty() {
        let _ = write!(out, "\nMessages of the macro:{}", host.shown.text);
    }
    if !host.printed.text.is_empty() {
        let _ = write!(out, "\nDebug.Print:{}", host.printed.text);
    }
    out
}

fn failure(plan: &Plan, fault: &Fault, host: &Unattended) -> String {
    let why = match &host.open {
        Some(why) => why.clone(),
        None if fault.kind == FaultKind::Stopped => "it was stopped".into(),
        None => fault.to_string(),
    };
    format!(
        "Nothing was saved. The macro {} did not finish: {why}{}",
        plan.name,
        sayings(host)
    )
}

struct SheetRunMacroTool;

#[async_trait]
impl BuiltinTool for SheetRunMacroTool {
    fn name(&self) -> &str {
        RUN
    }

    fn description(&self) -> &str {
        "Run a VBA macro of an Excel workbook (.xlsm, .xltm, .xls, .xlsb) and save the changed workbook. An .xls or .xlsb file stays as it is: pass an 'output' that ends in .xlsm. The user has to approve each run. Read the code with sheet_macros first. The macro can change only this workbook: files, programs, the network, and other workbooks are refused. It gets the answers and forms that you pass. The code for events of the workbook, such as Workbook_Open, does not run. If it fails, nothing is saved."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": "Path to the workbook." },
                "macro": { "type": "string", "description": "Macro to run, such as 'Module1.Update'." },
                "answers": { "type": "array", "items": { "type": ["string", "null"] }, "description": "Answers to the questions of the macro in the order it asks: the text for an InputBox (null for Cancel), or the button for a MsgBox with more than one, such as 'Yes'." },
                "forms": macro_forms::schema(),
                "output": { "type": "string", "description": "Path for the result as a new file. It must not exist yet. Pass this or 'in_place'." },
                "in_place": { "type": "boolean", "description": "Change the file itself. Pass this or 'output'." }
            },
            "required": ["file", "macro"],
            "additionalProperties": false
        })
    }

    async fn execute(
        &self,
        args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        deny_read_only(ctx)?;
        let file = required_str(&args, "file")?.to_owned();
        let name = required_str(&args, "macro")?.to_owned();
        let target = Target::from_args(&args)?;
        let is_in_place = matches!(target, Target::InPlace);
        let answers = args.get("answers").and_then(Value::as_array);
        let answers = answers.into_iter().flatten();
        let answers = answers.map(|a| a.as_str().map(str::to_owned)).collect();
        let forms = Filler::new(args.get("forms"));
        let forms =
            forms.ok_or_else(|| ToolError::InvalidArguments("'forms' is not right.".into()))?;
        let plan = with_file(ctx, &file, move |bytes, path| {
            plan(bytes, path, &name, is_in_place)
        })
        .await?;
        let what = format!(
            "Run the Excel macro {} in {}",
            plan.name,
            on_one_line(&plan.path)
        );
        let title = format!(
            "Run the macro {} in {}?",
            clean(&plan.name),
            clean(&file_name(&plan.path))
        );
        let detail = "Runs VBA code that is stored in the workbook. It can change the whole workbook, but it cannot use other files, programs, or the network.";
        if !approve(ctx, title, &what, &target, detail.to_owned()).await? {
            return Ok(file_text(format!(
                "The user did not approve running {}. Nothing was run or changed.",
                plan.name
            )));
        }
        // The question can have waited for long, so what was checked before it is checked again.
        ctx.check_before_tool_invocation(RUN)?;

        let mut host = Unattended {
            ctx: ctx.clone(),
            answers,
            shown: Lines::default(),
            printed: Lines::default(),
            forms,
            open: None,
        };
        let (plan, host, result) = tokio::task::spawn_blocking(move || {
            let name = file_name(&plan.path);
            let limits = Limits::ASSISTANT;
            let result = vba::run_macro(&plan.bytes, &name, &plan.name, &mut host, limits);
            (plan, host, result)
        })
        .await
        .map_err(|e| ToolError::Execution(format!("The macro could not be run: {e}")))?;
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(fault) => return Ok(file_text(failure(&plan, &fault, &host))),
        };
        let Outcome {
            ops,
            notes,
            refused,
            ..
        } = outcome;
        let mut end = String::new();
        for note in notes.iter().chain(&refused) {
            let _ = write!(end, "\nNote: {note}");
        }
        end.push_str(&sayings(&host));
        if ops.is_empty() {
            return Ok(file_text(format!(
                "The macro {} ran and changed nothing, so no file was written.{end}",
                plan.name
            )));
        }
        let ops = parse_ops(&Value::Array(ops)).map_err(ToolError::Execution)?;
        let output = match &target {
            Target::InPlace => file.clone(),
            Target::New(path) => path.clone(),
        };
        let read = Arc::clone(&plan.bytes);
        let (path, answer) = write_file(ctx, &file, target, move |bytes, source| {
            if bytes != *read {
                return Err(
                    "The file changed while the macro ran, so its result was not saved. Run it again."
                        .into(),
                );
            }
            let Saved {
                bytes,
                report,
                notes,
            } = edit_file(&bytes, &file_name(source), &output, &ops, None)?;
            Ok((bytes, report_text(&report, &notes)))
        })
        .await?;
        Ok(file_text(format!(
            "Ran {} and saved {}{answer}{end}",
            plan.name,
            path.display()
        )))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::fs;
    use std::sync::Mutex;

    use cowork_office::sheets::vba::sample::with_macros;

    use super::*;
    use crate::context::ApprovalHandler;
    use crate::office_tools::sheets::tests::{Bench, has};

    const CODE: &str = "Sub Fill()
    Range(\"A1\").Value = \"done\"
    Range(\"A2\").Value = 6 * 7
    Debug.Print \"filled \" & Range(\"A2\").Value
End Sub

Sub Ask()
    Dim who As String
    who = InputBox(\"Who is it for?\", , \"Ada\")
    If MsgBox(\"Write \" & who & \"?\", vbYesNo) = vbYes Then Range(\"B1\").Value = who
End Sub

Sub Broken()
    Range(\"A1\").Value = \"half\"
    Kill \"notes.txt\"
End Sub

Sub Look()
    MsgBox \"All is well\"
End Sub

Sub Forever()
    Do
    Loop
End Sub
";

    /// Gives one answer to every question, and can do something while it is asked.
    pub(in super::super) struct Person {
        answer: bool,
        pub(in super::super) asked: Mutex<Vec<ApprovalDecisionRequest>>,
        meanwhile: Box<dyn Fn() + Send + Sync>,
    }

    #[async_trait]
    impl ApprovalHandler for Person {
        async fn approve_command(&self, req: ApprovalDecisionRequest) -> Result<bool, String> {
            self.asked.lock().unwrap().push(req);
            (self.meanwhile)();
            Ok(self.answer)
        }

        async fn ask_user(&self, _: &str, _: Option<Vec<String>>) -> Result<String, String> {
            Err("not expected".into())
        }
    }

    pub(in super::super) fn person(
        bench: &mut Bench,
        answer: bool,
        meanwhile: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Person> {
        let person = Arc::new(Person {
            answer,
            asked: Mutex::default(),
            meanwhile: Box::new(meanwhile),
        });
        bench.ctx.approval_handler = Some(person.clone());
        person
    }

    pub(in super::super) async fn bench() -> Bench {
        let bench = Bench::new();
        let sheets = json!([{ "name": "Data", "values": [["empty"]] }]);
        bench
            .call(
                "sheet_create",
                json!({ "output": "plain.xlsx", "sheets": sheets }),
            )
            .await;
        let plain = fs::read(bench.path("plain.xlsx")).unwrap();
        let bytes = with_macros(&plain, &[("Module1", ModuleKind::Standard, CODE)]).unwrap();
        fs::write(bench.path("book.xlsm"), bytes).unwrap();
        bench
    }

    fn run(name: &str) -> Value {
        json!({ "file": "book.xlsm", "macro": name, "in_place": true })
    }

    #[tokio::test]
    async fn macros_of_an_old_workbook_run_into_a_new_file() {
        let mut bench = bench().await;
        let asked = person(&mut bench, true, || ());
        let old = include_bytes!("../../../cowork-office/tests/fixtures/macros.xls").as_slice();
        // An old workbook can have the name of a new one.
        for (file, new) in [("old.xls", "a.xlsm"), ("old.xlsm", "b.xlsm")] {
            fs::write(bench.path(file), old).unwrap();
            let listed = bench.call("sheet_macros", json!({ "file": file })).await;
            has(&listed, &["Module1.Fill", "'output' that ends in .xlsm"]);
            let changes = json!([{ "action": "add", "name": "More", "code": "Sub B()\nEnd Sub" }]);
            for (tool, args) in [
                (RUN, json!({ "file": file, "macro": "Fill" })),
                (
                    "sheet_edit_macros",
                    json!({ "file": file, "changes": changes }),
                ),
                ("sheet_edit", json!({ "file": file, "operations": [] })),
            ] {
                let mut args = args;
                args["in_place"] = true.into();
                has(&bench.call(tool, args).await, &["error", "stays as it is"]);
            }
            assert!(asked.asked.lock().unwrap().is_empty());
            let args = json!({ "file": file, "macro": "Fill", "output": new });
            has(&bench.call(RUN, args).await, &["Ran Module1.Fill"]);
            asked.asked.lock().unwrap().clear();
            let read = json!({ "file": new, "range": "Sales!A1" });
            has(&bench.call("sheet_read", read).await, &["42"]);
            let args = json!({ "file": file, "changes": changes, "output": format!("more-{new}") });
            has(&bench.call("sheet_edit_macros", args).await, &["Saved "]);
            asked.asked.lock().unwrap().clear();
            let read = json!({ "file": format!("more-{new}") });
            has(
                &bench.call("sheet_macros", read).await,
                &["More.B", "Module1.Fill"],
            );
            assert!(fs::read(bench.path(file)).unwrap() == old);
        }
        // Without its macros it becomes an .xlsx, and the answer says so.
        let args = json!({ "file": "old.xls", "output": "c.xlsx", "operations": [{ "op": "set", "range": "Sales!A1", "value": "x" }] });
        has(
            &bench.call("sheet_edit", args).await,
            &["Saved ", "macros are left out"],
        );
    }

    #[tokio::test]
    async fn macros_are_listed_and_read_without_a_question() {
        let mut bench = bench().await;
        let person = person(&mut bench, false, || ());
        let list = bench
            .call("sheet_macros", json!({ "file": "book.xlsm" }))
            .await;
        has(
            &list,
            &[
                "Untrusted",
                "- Module1.Fill (line 1)",
                "- Module1 (standard module, 25 lines)",
            ],
        );
        let code = bench
            .call(
                "sheet_macros",
                json!({ "file": "book.xlsm", "module": "module1", "from_line": 3 }),
            )
            .await;
        has(&code, &["3\t    Range(\"A2\").Value = 6 * 7"]);
        assert!(!code.contains("\"done\""), "{code}");
        let overview = bench
            .call("sheet_read", json!({ "file": "book.xlsm" }))
            .await;
        has(&overview, &["Sheet \"Data\"", "sheet_macros shows them"]);
        let none = bench
            .call(
                "sheet_macros",
                json!({ "file": "book.xlsm", "module": "Other" }),
            )
            .await;
        has(
            &none,
            &["There is no module \"Other\". The modules are ", "Module1"],
        );
        let plain = bench
            .call("sheet_macros", json!({ "file": "plain.xlsx" }))
            .await;
        has(&plain, &["This file has no macros."]);
        assert!(person.asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_macro_runs_only_after_a_yes_that_names_it_and_the_file() {
        let mut bench = bench().await;
        let before = fs::read(bench.path("book.xlsm")).unwrap();
        // Nobody can be asked.
        has(
            &bench.call(RUN, run("Fill")).await,
            &["did not approve", "Nothing was run"],
        );
        let no = person(&mut bench, false, || ());
        has(&bench.call(RUN, run("Fill")).await, &["did not approve"]);
        assert_eq!(fs::read(bench.path("book.xlsm")).unwrap(), before);
        {
            let asked = no.asked.lock().unwrap();
            let [asked] = &asked[..] else {
                panic!("asked {} times", asked.len())
            };
            has(
                &asked.command,
                &["Module1.Fill", "book.xlsm", "change this file"],
            );
            assert_eq!(
                asked.title.as_deref(),
                Some("Run the macro Module1.Fill in book.xlsm?")
            );
        }

        let yes = person(&mut bench, true, || ());
        let answer = bench.call(RUN, run("fill")).await;
        has(
            &answer,
            &[
                "Ran Module1.Fill and saved ",
                "book.xlsm",
                "Debug.Print:\nfilled 42",
            ],
        );
        assert_eq!(yes.asked.lock().unwrap().len(), 1);
        let after = fs::read(bench.path("book.xlsm")).unwrap();
        assert_eq!(
            vba::read_project(&after).unwrap().unwrap().modules.len(),
            vba::read_project(&before).unwrap().unwrap().modules.len()
        );
        let cells = bench
            .call(
                "sheet_read",
                json!({ "file": "book.xlsm", "range": "Data!A1:A2" }),
            )
            .await;
        has(&cells, &["done", "42"]);
    }

    #[test]
    fn a_name_cannot_change_how_the_question_reads() {
        assert_eq!(clean("a\nb\u{202e}c.xlsm"), "a b c.xlsm");
    }

    #[tokio::test]
    async fn the_result_can_go_to_a_new_file() {
        let mut bench = bench().await;
        let person = person(&mut bench, true, || ());
        let before = fs::read(bench.path("book.xlsm")).unwrap();
        let args = json!({ "file": "book.xlsm", "macro": "Module1.Fill", "output": "new.xlsm" });
        has(&bench.call(RUN, args).await, &["saved ", "new.xlsm"]);
        assert_eq!(fs::read(bench.path("book.xlsm")).unwrap(), before);
        assert!(bench.path("new.xlsm").is_file());
        has(
            &person.asked.lock().unwrap()[0].command,
            &["save the result as ", "new.xlsm"],
        );
    }

    #[tokio::test]
    async fn a_file_that_changes_during_the_question_is_not_overwritten() {
        let mut bench = bench().await;
        let path = bench.path("book.xlsm");
        let plain = fs::read(bench.path("plain.xlsx")).unwrap();
        let swapped = with_macros(
            &plain,
            &[(
                "Module1",
                ModuleKind::Standard,
                "Sub Fill()\nRange(\"A1\").Value = \"swapped\"\nEnd Sub\n",
            )],
        )
        .unwrap();
        let (to, other) = (path.clone(), swapped.clone());
        person(&mut bench, true, move || fs::write(&to, &other).unwrap());
        has(
            &bench.call(RUN, run("Fill")).await,
            &["The file changed while the macro ran"],
        );
        assert!(fs::read(&path).unwrap() == swapped);
    }

    #[tokio::test]
    async fn a_lock_that_was_taken_during_the_question_is_respected() {
        let mut bench = bench().await;
        let locked = Arc::new(Mutex::new(false));
        let lock = Arc::clone(&locked);
        person(&mut bench, true, move || *lock.lock().unwrap() = true);
        bench.ctx.before_tool_invocation =
            Some(Arc::new(move |tool: &str| match *locked.lock().unwrap() {
                true => Err(format!("{tool} is locked")),
                false => Ok(()),
            }));
        let before = fs::read(bench.path("book.xlsm")).unwrap();
        has(
            &bench.call(RUN, run("Fill")).await,
            &["sheet_run_macro is locked"],
        );
        assert!(fs::read(bench.path("book.xlsm")).unwrap() == before);
    }

    #[tokio::test]
    async fn questions_of_a_macro_take_the_given_answers() {
        let mut bench = bench().await;
        person(&mut bench, true, || ());
        let before = fs::read(bench.path("book.xlsm")).unwrap();
        has(
            &bench.call(RUN, run("Ask")).await,
            &["Nothing was saved", "Who is it for?", "it suggests \"Ada\""],
        );
        let mut args = run("Ask");
        args["answers"] = json!(["Bo"]);
        has(
            &bench.call(RUN, args.clone()).await,
            &["Nothing was saved", "Write Bo? (one of Yes, No)"],
        );
        assert!(fs::read(bench.path("book.xlsm")).unwrap() == before);
        args["answers"] = json!(["Bo", "yes"]);
        has(
            &bench.call(RUN, args).await,
            &["Ran Module1.Ask", "- Who is it for?\n- Write Bo?"],
        );
        let cells = bench
            .call(
                "sheet_read",
                json!({ "file": "book.xlsm", "range": "Data!B1" }),
            )
            .await;
        has(&cells, &["Bo"]);
    }

    #[tokio::test]
    async fn a_macro_that_fails_or_is_stopped_changes_nothing() {
        let mut bench = bench().await;
        person(&mut bench, true, || ());
        let before = fs::read(bench.path("book.xlsm")).unwrap();
        has(
            &bench.call(RUN, run("Broken")).await,
            &["Nothing was saved", "Module1, line 15"],
        );
        has(
            &bench.call(RUN, run("Missing")).await,
            &["There is no macro \"Missing\"", "Module1.Fill"],
        );
        has(
            &bench.call(RUN, run("Look")).await,
            &["changed nothing", "- All is well"],
        );

        let (stop, stopped) = tokio::sync::watch::channel(false);
        bench.ctx.cancel_rx = Some(stopped);
        let answer = tokio::join!(bench.call(RUN, run("Forever")), async {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            stop.send(true).unwrap();
        });
        has(&answer.0, &["Nothing was saved", "it was stopped"]);
        assert!(fs::read(bench.path("book.xlsm")).unwrap() == before);
    }

    #[tokio::test]
    async fn a_read_only_role_cannot_run_a_macro() {
        let mut bench = bench().await;
        let person = person(&mut bench, true, || ());
        bench.ctx.read_only_role = true;
        has(&bench.call(RUN, run("Fill")).await, &["error"]);
        assert!(person.asked.lock().unwrap().is_empty());
    }
}
