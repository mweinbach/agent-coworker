//! `sheet_edit_macros`.
//!
//! Someone runs this code later, so changing it needs the same approval as running a macro. The
//! question shows the new code, and the file has to be the one it was about when it is saved.

use std::fmt::Write as _;

use async_trait::async_trait;
use cowork_office::sheets::convert::edit_file;
use cowork_office::sheets::edit::{CHANGE_MACROS, has_signed_macros, parse_ops};
use cowork_office::sheets::vba::{self, CodeChange};
use serde_json::{Map, Value, json};

use super::macros::{PASSWORD, approve, check_lock, clean, on_one_line, project_of};
use super::sheets::{file_name, keep_old, report_text, text_arg};
use super::{Target, deny_read_only, file_text, required_str, with_file, write_file};
use crate::context::{BuiltinTool, ToolError, ToolExecutionContext, ToolOutput, ToolResult};

/// Characters of new code in the question to the person.
const MAX_ASKED: usize = 4_000;
const EDIT: &str = "sheet_edit_macros";

/// The new code that the person is asked about, with what each change does.
fn asked_code(changes: &[CodeChange], is_signed: bool) -> String {
    let mut out = String::from(
        "Changes VBA code in the workbook. It does not run now, but anyone who opens the file in Excel may run it.\n",
    );
    if is_signed {
        out.push_str("The macros are signed, and this removes the signature.\n");
    }
    for change in changes {
        let (what, code) = match change {
            CodeChange::Set { module, code } => (format!("New code of {module}:"), &**code),
            CodeChange::Replace {
                module,
                find,
                replace,
            } => (
                format!("In {module}, instead of\n{find}\nthis:"),
                &**replace,
            ),
            CodeChange::Add { name, code, .. } => (format!("New module {name}:"), &**code),
            CodeChange::Rename { module, name } => (format!("Renames {module} to {name}."), ""),
            CodeChange::Remove { module } => (format!("Deletes {module} with its code."), ""),
        };
        let _ = write!(out, "\n{what}\n");
        if !code.is_empty() {
            let _ = writeln!(out, "{code}");
        }
    }
    let hidden = out.chars().count().saturating_sub(MAX_ASKED);
    if hidden > 0 {
        // Said first, because the end of a long question is easy to miss.
        let cut: String = out.chars().take(MAX_ASKED).collect();
        return format!(
            "This is too long to show in full: {hidden} more characters are not shown below.\n{cut}"
        );
    }
    out
}

/// Mistakes in the modules that were changed. The code is saved all the same, as Excel does it.
fn mistakes(bytes: &[u8], changes: &[CodeChange]) -> Result<String, String> {
    let project = project_of(bytes)?;
    let mut out = String::new();
    for module in &project.modules {
        let is_changed = changes.iter().any(|change| match change {
            CodeChange::Set { module: name, .. }
            | CodeChange::Replace { module: name, .. }
            | CodeChange::Add { name, .. } => name.eq_ignore_ascii_case(&module.name),
            CodeChange::Rename { .. } | CodeChange::Remove { .. } => false,
        });
        if is_changed
            && let Some((line, text)) =
                vba::check_code(module.kind, &module.source, &project.constants)
        {
            let _ = write!(
                out,
                "\nMistake in {}, line {line}: {text} Correct it, or the macros of this module do not run here.",
                module.name
            );
        }
    }
    Ok(out)
}

pub(super) struct SheetEditMacrosTool;

#[async_trait]
impl BuiltinTool for SheetEditMacrosTool {
    fn name(&self) -> &str {
        EDIT
    }

    fn description(&self) -> &str {
        "Change the VBA code of an Excel workbook (.xlsm, .xltm, .xls, .xlsb): write, add, rename, or delete modules. The user has to approve each change. Read the code with sheet_macros first. Files of other types stay as they are: pass an 'output' that ends in .xlsm, also for the first macro of an .xlsx."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": "Path to the workbook." },
                "changes": {
                    "type": "array",
                    "minItems": 1,
                    "description": "Changes, applied in order. When one fails, nothing is changed.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "action": { "type": "string", "enum": ["set", "replace", "add", "rename", "remove"], "description": "set: gives 'module' the whole new 'code'. replace: puts 'replace' in place of the text 'find', which has to be in 'module' exactly once. add: makes the module 'name' of 'kind' with 'code'. rename: gives 'module' the 'name'. remove: deletes 'module'. The modules of the workbook, of sheets, and of forms keep their names." },
                            "module": { "type": "string", "description": "Module to change, such as 'Module1' or 'ThisWorkbook'." },
                            "code": { "type": "string", "description": "VBA code without line numbers." },
                            "find": { "type": "string" },
                            "replace": { "type": "string" },
                            "name": { "type": "string", "description": "Name of the new module, or new name." },
                            "kind": { "type": "string", "enum": ["standard", "class"], "description": "'standard' by default." }
                        },
                        "required": ["action"],
                        "additionalProperties": false
                    }
                },
                "password": { "type": "string", "description": PASSWORD },
                "output": { "type": "string", "description": "Path for the result as a new file. It must not exist yet. Pass this or 'in_place'." },
                "in_place": { "type": "boolean", "description": "Change the file itself. Pass this or 'output'." }
            },
            "required": ["file", "changes"],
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
        let target = Target::from_args(&args)?;
        let list = args.get("changes").cloned().unwrap_or_default();
        let changes: Vec<CodeChange> = serde_json::from_value(list.clone())
            .map_err(|e| ToolError::InvalidArguments(format!("'changes' is not right: {e}")))?;
        if changes.is_empty() {
            return Err(ToolError::InvalidArguments("'changes' is empty.".into()));
        }
        let password = text_arg(&args, "password").map(str::to_owned);
        let ops = json!([{ "op": CHANGE_MACROS, "changes": list, "password": password }]);
        let ops = parse_ops(&ops).map_err(ToolError::InvalidArguments)?;
        let output = match &target {
            Target::InPlace => file.clone(),
            Target::New(path) => path.clone(),
        };
        let is_in_place = matches!(target, Target::InPlace);
        // The change is made before the question, so nobody is asked about one that fails.
        let asked = changes.clone();
        let plan = with_file(ctx, &file, move |bytes, path| {
            check_lock(&bytes, password.as_deref())?;
            if is_in_place {
                keep_old(&bytes, path)?;
            }
            let saved = edit_file(&bytes, &file_name(path), &output, &ops, None)?;
            let mistakes = mistakes(&saved.bytes, &asked)?;
            let is_signed = has_signed_macros(&bytes);
            Ok((bytes, path.to_owned(), saved, mistakes, is_signed))
        });
        let (read, path, saved, mistakes, is_signed) = plan.await?;
        let what = format!("Change the Excel macro code in {}", on_one_line(&path));
        let title = format!("Change the macros in {}?", clean(&file_name(&path)));
        let detail = asked_code(&changes, is_signed);
        if !approve(ctx, title, &what, &target, detail).await? {
            return Ok(file_text(
                "The user did not approve the change of the macro code. Nothing was changed."
                    .into(),
            ));
        }
        // The question can have waited for long, so what was checked before it is checked again.
        ctx.check_before_tool_invocation(EDIT)?;
        let (path, answer) = write_file(ctx, &file, target, move |bytes, _| {
            if bytes != read {
                return Err(
                    "The file changed during the question, so the change was not saved. Read the code again."
                        .into(),
                );
            }
            Ok((saved.bytes, report_text(&saved.report, &saved.notes)))
        })
        .await?;
        Ok(file_text(format!(
            "Saved {}{answer}{mistakes}",
            path.display()
        )))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use cowork_office::sheets::vba::ModuleKind;
    use cowork_office::sheets::vba::sample::{with_macros, with_password, with_signature};

    use super::super::macros::tests::{bench, person};
    use super::super::sheets::tests::{Bench, has};
    use super::*;

    fn set(code: &str) -> Value {
        json!({
            "file": "book.xlsm",
            "changes": [{ "action": "set", "module": "Module1", "code": code }],
            "in_place": true,
        })
    }

    fn file(bench: &Bench, name: &str) -> Vec<u8> {
        fs::read(bench.path(name)).unwrap()
    }

    fn code(bytes: &[u8]) -> String {
        let project = vba::read_project(bytes).unwrap().unwrap();
        project.modules.last().unwrap().source.clone()
    }

    #[tokio::test]
    async fn code_changes_only_after_a_yes_that_saw_it() {
        let mut bench = bench().await;
        let before = file(&bench, "book.xlsm");
        // Without anyone to ask, the answer is no.
        has(&bench.call(EDIT, set("' new")).await, &["did not approve"]);
        let asked = person(&mut bench, false, || ());
        has(&bench.call(EDIT, set("' new")).await, &["did not approve"]);
        assert!(file(&bench, "book.xlsm") == before);
        let request = asked.asked.lock().unwrap()[0].clone();
        assert_eq!(
            request.title.as_deref(),
            Some("Change the macros in book.xlsm?")
        );
        has(
            &request.command,
            &[
                "Change the Excel macro code in ",
                "book.xlsm and change this file",
            ],
        );
        has(&request.detail.unwrap(), &["New code of Module1:\n' new"]);

        person(&mut bench, true, || ());
        let answer = bench.call(EDIT, set("Sub A()\n  x = = 1\nEnd Sub")).await;
        has(
            &answer,
            &[
                "Saved ",
                "Changed the code of Module1.",
                "Mistake in Module1, line 2",
            ],
        );
        assert_eq!(
            code(&file(&bench, "book.xlsm")),
            "Sub A()\n  x = = 1\nEnd Sub"
        );
    }

    #[test]
    fn a_question_that_leaves_code_out_says_so_first() {
        let set = |code: String| CodeChange::Set {
            module: "Module1".into(),
            code,
        };
        let short = asked_code(&[set("' short".into())], false);
        assert!(short.starts_with("Changes VBA code"));
        let long = asked_code(&[set("x".repeat(MAX_ASKED * 2))], false);
        assert!(long.starts_with("This is too long to show in full: "));
        assert!(long.contains("characters are not shown below.\nChanges VBA code"));
    }

    #[tokio::test]
    async fn nobody_is_asked_about_a_change_that_fails() {
        let mut bench = bench().await;
        let asked = person(&mut bench, true, || ());
        let before = file(&bench, "book.xlsm");
        for (change, reason) in [
            (
                json!({ "action": "remove", "module": "Gone" }),
                "no module named",
            ),
            (
                json!({ "action": "set", "module": "Module1" }),
                "missing field",
            ),
            (
                json!({ "action": "add", "name": "A", "kind": "form" }),
                "form",
            ),
        ] {
            let args = json!({ "file": "book.xlsm", "changes": [change], "in_place": true });
            has(&bench.call(EDIT, args).await, &["error", reason]);
        }
        // The general tool does not get around the question.
        let op = json!({ "op": "change_macros", "changes": [{ "action": "remove", "module": "Module1" }] });
        let args = json!({ "file": "book.xlsm", "operations": [op], "in_place": true });
        has(&bench.call("sheet_edit", args).await, &["error"]);
        bench.ctx.read_only_role = true;
        has(&bench.call(EDIT, set("' new")).await, &["error"]);
        assert!(asked.asked.lock().unwrap().is_empty());
        assert!(file(&bench, "book.xlsm") == before);
    }

    #[tokio::test]
    async fn a_file_that_changes_during_the_question_is_not_overwritten() {
        let mut bench = bench().await;
        let path = bench.path("book.xlsm");
        let other = with_macros(
            &file(&bench, "plain.xlsx"),
            &[("Other", ModuleKind::Standard, "")],
        );
        let other = other.unwrap();
        let theirs = other.clone();
        person(&mut bench, true, move || fs::write(&path, &theirs).unwrap());
        has(
            &bench.call(EDIT, set("' new")).await,
            &["changed during the question"],
        );
        assert!(file(&bench, "book.xlsm") == other);
    }

    #[tokio::test]
    async fn protected_code_is_closed_without_its_password() {
        let mut bench = bench().await;
        let asked = person(&mut bench, true, || ());
        let locked = with_password(&file(&bench, "book.xlsm"), "Tür-7").unwrap();
        fs::write(bench.path("book.xlsm"), &locked).unwrap();
        let read = |password: Option<&str>| {
            let mut args = json!({ "file": "book.xlsm", "module": "Module1" });
            if let Some(password) = password {
                args["password"] = json!(password);
            }
            args
        };
        let list = bench
            .call("sheet_macros", json!({ "file": "book.xlsm" }))
            .await;
        has(&list, &["Module1.Fill", "protected with a password"]);
        for (password, reason) in [
            (None, "Never guess it"),
            (Some("tür-7"), "not the password"),
        ] {
            let answer = bench.call("sheet_macros", read(password)).await;
            has(&answer, &["error", reason]);
            assert!(!answer.contains("Sub Fill"), "{answer}");
            let mut args = set("' new");
            args["password"] = json!(password.unwrap_or_default());
            has(&bench.call(EDIT, args).await, &["error"]);
        }
        assert!(file(&bench, "book.xlsm") == locked && asked.asked.lock().unwrap().is_empty());
        has(
            &bench.call("sheet_macros", read(Some("Tür-7"))).await,
            &["Sub Fill()"],
        );
        let mut args = set("' new");
        args["password"] = json!("Tür-7");
        has(&bench.call(EDIT, args).await, &["Saved "]);
        // The question does not repeat the password, and the code is still protected.
        let request = asked.asked.lock().unwrap()[0].clone();
        assert!(!format!("{request:?}").contains("Tür-7"));
        has(&bench.call("sheet_macros", read(None)).await, &["error"]);
    }

    #[tokio::test]
    async fn the_question_says_that_a_signature_goes() {
        let mut bench = bench().await;
        let asked = person(&mut bench, true, || ());
        let signed = with_signature(&file(&bench, "book.xlsm")).unwrap();
        fs::write(bench.path("book.xlsm"), signed).unwrap();
        let list = bench
            .call("sheet_macros", json!({ "file": "book.xlsm" }))
            .await;
        has(&list, &["digitally signed"]);
        has(
            &bench.call(EDIT, set("' new")).await,
            &["signature of the macros was removed"],
        );
        let request = asked.asked.lock().unwrap()[0].clone();
        has(&request.detail.unwrap(), &["this removes the signature"]);
    }

    #[tokio::test]
    async fn the_first_macro_goes_into_a_new_file() {
        let mut bench = bench().await;
        person(&mut bench, true, || ());
        let before = file(&bench, "plain.xlsx");
        let add = |to: Value| {
            let mut args = json!({
                "file": "plain.xlsx",
                "changes": [{ "action": "add", "name": "Module1", "code": "Sub A()\nEnd Sub" }],
            });
            args.as_object_mut()
                .unwrap()
                .extend(to.as_object().unwrap().clone());
            args
        };
        has(
            &bench.call(EDIT, add(json!({ "in_place": true }))).await,
            &["error", ".xlsm"],
        );
        has(
            &bench.call(EDIT, add(json!({ "output": "new.xlsm" }))).await,
            &["Saved "],
        );
        assert!(file(&bench, "plain.xlsx") == before);
        assert_eq!(code(&file(&bench, "new.xlsm")), "Sub A()\nEnd Sub");
        has(
            &bench
                .call("sheet_macros", json!({ "file": "new.xlsm" }))
                .await,
            &["Module1.A (line 1)", "ThisWorkbook"],
        );
    }
}
