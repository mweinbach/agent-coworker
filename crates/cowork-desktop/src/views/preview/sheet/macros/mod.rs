//! The macros of a workbook: lists them, shows their code, and runs one after a person said yes.
//!
//! A macro is code from someone else, so nothing here starts one by itself. It works on a copy in
//! another thread. What it changed becomes one change to the open file, and only when it reached
//! its end.

mod buttons;
mod dialogs;
mod run;

use std::sync::Arc;

use cowork_office::sheets::model::FileKind;
use cowork_office::sheets::vba::{self, Macro};
use rune::{El, Tx};
use rune_kit::Kit;

use super::raw::Lines;
use super::{INPUT, SheetView, commit, icons, view_mut};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::ToolbarButton;

pub(super) use dialogs::push_dialog;
pub(super) use run::poll;

/// What was found when the file was read.
#[derive(Debug)]
pub struct Macros {
    modules: Vec<Code>,
    /// Those that can be started.
    pub(super) list: Vec<Macro>,
    /// Why the code could not be read.
    error: Option<String>,
}

#[derive(Debug)]
struct Code {
    name: String,
    lines: Lines,
}

impl Macros {
    /// Reads the macros of a file. Nothing when it has none.
    pub fn read(bytes: &[u8]) -> Option<Arc<Self>> {
        let (project, error) = match vba::read_project(bytes) {
            Ok(None) => return None,
            Ok(Some(project)) => (project, None),
            Err(message) => (vba::Project::default(), Some(message)),
        };
        let list = vba::macros(&project);
        let modules = project.modules.into_iter().map(|m| Code {
            name: m.name,
            lines: Lines::of_text(m.source.into()),
        });
        Some(Arc::new(Self {
            modules: modules.collect(),
            list,
            error,
        }))
    }

    fn module(&self, name: &str) -> Option<usize> {
        let mut modules = self.modules.iter();
        modules.position(|m| m.name.eq_ignore_ascii_case(name))
    }
}

/// What the dialog about macros shows.
pub(super) enum Shown {
    List,
    /// The code of a module, with a line that stands out.
    Code {
        module: usize,
        line: Option<usize>,
    },
    /// The macro that would be started.
    Confirm(String),
    Run(run::Run),
    Report(run::Report),
}

impl SheetView {
    /// Whether a macro is at work, which decides later what becomes of the file.
    pub(super) fn runs_macro(&self) -> bool {
        matches!(self.shown_macros, Some(Shown::Run(_)))
    }

    /// Why no macro can be started in this file.
    fn cannot_run(&self) -> Option<&'static str> {
        if self.can_edit {
            None
        } else if self.is_loading {
            Some("The file is still loading.")
        } else if self.is_read_only {
            Some("This file is read-only, so its macros can only be read.")
        } else if self.book.kind == FileKind::Xlsx {
            Some("This file can only be read here, and so can its macros.")
        } else {
            Some(
                "Macros in this kind of file can only be read here. To run them, save the file as an Excel macro-enabled workbook (.xlsm) in Excel.",
            )
        }
    }
}

/// Changes what the dialog shows. Its first button gets the keyboard by the given key.
fn show(s: &mut AppState, shown: Shown, focus: &str, tx: &mut Tx) {
    if let Some(v) = view_mut(s) {
        v.menu = None;
        v.shown_macros = Some(shown);
    }
    tx.focus_when_shown(focus, false);
    tx.settle();
}

fn close(s: &mut AppState, tx: &mut Tx) {
    if let Some(v) = view_mut(s) {
        v.shown_macros = None;
    }
    tx.focus(INPUT, false);
    tx.settle();
}

fn show_code(s: &mut AppState, module: usize, line: Option<usize>, tx: &mut Tx) {
    show(s, Shown::Code { module, line }, dialogs::BACK, tx);
    if let Some(line) = line {
        tx.scroll_center(dialogs::line_key(line));
    } else {
        tx.scroll_to_instant(dialogs::CODE, 0.0, 0.0);
    }
}

/// Asks before a macro runs. The name can come from a button on the sheet.
fn confirm(s: &mut AppState, name: &str, tx: &mut Tx) {
    if !commit(s) {
        return;
    }
    let Some(v) = view_mut(s) else { return };
    if v.runs_macro() {
        return;
    }
    if v.cannot_run().is_some() {
        show(s, Shown::List, dialogs::CLOSE, tx);
        return;
    }
    let found = (v.macros.as_ref()).and_then(|m| vba::find_macro(&m.list, name));
    match found.map(Macro::full_name) {
        Some(name) => show(s, Shown::Confirm(name), dialogs::CANCEL, tx),
        None => {
            let report = run::Report::missing(name);
            show(s, Shown::Report(report), dialogs::CLOSE, tx);
        }
    }
}

/// Shows the list of macros.
pub(super) fn open(s: &mut AppState, tx: &mut Tx) {
    if commit(s) {
        show(s, Shown::List, dialogs::CLOSE, tx);
    }
}

/// The button that lists the macros, for files that have some.
pub(super) fn toolbar_button(v: &SheetView, k: &Kit, t: &ThemeTokens) -> Option<El> {
    v.macros.as_ref()?;
    let button = ToolbarButton::new(&icons::MACRO, "Macros")
        .open(v.shown_macros.is_some())
        .on_click_tx(open);
    Some(button.build(k, t).key("sheet-macros"))
}

/// What the "sheet-editor" scene shows about macros.
pub(super) fn pose(s: &mut AppState, pose: &str) {
    let shown = match pose {
        "macro-sheet" => return,
        "macro-list" => Shown::List,
        "macro-code" => Shown::Code {
            module: 1,
            line: Some(4),
        },
        "macro-confirm" => Shown::Confirm("Module1.AddTax".into()),
        _ => {
            let name = match pose {
                "macro-question" => "Module1.AskRate",
                "macro-error" => "Module1.Fail",
                "macro-report" => "Module1.PrintTotals",
                _ => "Module1.AddTax",
            };
            run::start_and_wait(s, name);
            return;
        }
    };
    if let Some(v) = view_mut(s) {
        v.shown_macros = Some(shown);
    }
}
