//! The macros of a workbook: lists them, changes their code, and runs one after a person said yes.
//!
//! A macro is code from someone else, so nothing here starts one by itself. It works on a copy in
//! another thread. What it changed becomes one change to the open file, and only when it reached
//! its end. Code that runs when something happens needs another yes, for the open workbook as a
//! whole, which ends when it is closed.

mod buttons;
mod code;
mod code_view;
mod dialogs;
mod engine;
mod first;
mod form_controls;
mod form_lists;
mod form_view;
mod forms;
mod live;
mod run;
mod unlock;

use std::collections::HashSet;
use std::sync::Arc;

use cowork_office::sheets::edit::has_signed_macros;
use cowork_office::sheets::model::FileKind;
use cowork_office::sheets::vba::{self, Lock, Macro, Module};
use rune::{El, Tx};
use rune_kit::{ControlSize, Kit};

use super::{INPUT, SheetView, commit, icons, view_mut};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{ToolbarButton, secondary_button};

pub(super) use code::save as save_code;
use code::show_code;
pub(super) use first::{answer as answer_first, ask as ask_first, is_needed as needs_copy};
#[cfg(test)]
pub(super) use forms::form_part;
pub(super) use live::{Live, take_key};
pub(super) use run::go_on;

/// What was found when the file was read.
#[derive(Debug, Default)]
pub struct Macros {
    modules: Vec<Module>,
    /// Those that can be started.
    pub(super) list: Vec<Macro>,
    /// The events that the code listens to.
    heard: HashSet<String>,
    /// The constants for #If that the project sets.
    constants: String,
    /// Whether the code is protected.
    lock: Lock,
    is_signed: bool,
    /// Why the code could not be read.
    error: Option<String>,
}

impl Macros {
    /// Reads the macros of a file. Nothing when it has none.
    pub fn read(bytes: &[u8]) -> Option<Arc<Self>> {
        let project = match vba::read_project(bytes) {
            Ok(None) => return None,
            Ok(Some(project)) => vba::read_lock(bytes).map(|lock| (project, lock)),
            Err(message) => Err(message),
        };
        Some(Arc::new(match project {
            Ok((project, lock)) => Self {
                list: vba::macros(&project),
                heard: vba::heard_events(&project),
                constants: project.constants,
                modules: project.modules,
                lock,
                is_signed: has_signed_macros(bytes),
                error: None,
            },
            Err(message) => Self {
                error: Some(message),
                ..Self::default()
            },
        }))
    }

    /// Whether another version of the file has the same code.
    pub(super) fn is_same(&self, other: &Self) -> bool {
        self.modules == other.modules && self.constants == other.constants
    }

    fn module(&self, name: &str) -> Option<&Module> {
        let mut modules = self.modules.iter();
        modules.find(|m| m.name.eq_ignore_ascii_case(name))
    }

    /// The module to show first. Those of the workbook and its sheets come before the others, and
    /// most of them have no code.
    fn first(&self) -> Option<&Module> {
        let mut modules = self.modules.iter();
        let with_code = modules.find(|m| !m.source.trim().is_empty());
        with_code.or(self.modules.first())
    }

    /// A name for a new module that no other one has.
    fn free_name(&self, stem: &str) -> String {
        let mut names = (1..).map(|n: u32| format!("{stem}{n}"));
        let free = names.find(|name| self.module(name).is_none());
        free.unwrap_or_default()
    }
}

/// What the dialog about macros shows.
pub(super) enum Shown {
    List,
    Code(Box<code::Coder>),
    /// The question for the password of the code.
    Locked(Box<unlock::Locked>),
    /// The question about a copy that can hold macros.
    First(first::First),
    /// The macro that would be started, and the code that was open before.
    Confirm {
        name: String,
        back: Option<Box<code::Coder>>,
    },
    /// Asks whether macros may run when something happens.
    TurnOn,
    Report(run::Report),
}

impl SheetView {
    /// What the file has of macros, also when that is nothing.
    fn macros(&self) -> Arc<Macros> {
        self.macros.clone().unwrap_or_default()
    }

    /// Whether macros can be saved in this type of file.
    fn can_hold_macros(&self) -> bool {
        let extension = self.name.rsplit('.').next().unwrap_or_default();
        self.book.kind == FileKind::Xlsx
            && ["xlsm", "xltm"].contains(&&*extension.to_ascii_lowercase())
    }

    /// Whether a macro is at work or about to be, which decides later what becomes of the file.
    pub(super) fn runs_macro(&self) -> bool {
        self.live.run.is_some() || !self.live.next.is_empty()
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
        // The person said yes to all code of the workbook already.
        Some(name) if v.live.is_on => run::start(s, name, tx),
        Some(name) => {
            let back = match v.shown_macros.take() {
                Some(Shown::Code(coder)) => Some(coder),
                _ => None,
            };
            show(s, Shown::Confirm { name, back }, dialogs::CANCEL, tx);
        }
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

/// Adds what macros show to the window's top layer: their forms, and the dialog about them.
pub(super) fn push_windows(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    form_view::push_forms(s, k, t, layer);
    dialogs::push_dialog(s, k, t, layer);
}

/// Says that macros are on, with a way to turn them off.
pub(super) fn sign(v: &SheetView, k: &Kit, t: &ThemeTokens) -> Option<El> {
    if !v.live.is_on {
        return None;
    }
    let label = rune::text("Macros are on")
        .font(t.caption)
        .color(t.text_base)
        .nowrap();
    let off = secondary_button("Turn off")
        .control_size(ControlSize::Small)
        .on_press(live::turn_off)
        .build(k)
        .key("macros-off")
        .help("Stops the code of this workbook from running by itself.");
    let sign = rune::row()
        .key("macros-on")
        .role("status")
        .gap(layout::SPACE_XS)
        .center_y();
    Some(sign.child(label).child(off))
}

/// Goes on with what a macro or its code waited for.
pub(super) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    run::poll(s, tx) | code::poll(s, tx) | first::send(s)
}

/// Shows the code of the first macro in a copy that was made for it.
pub(super) fn show_first_code(v: &mut SheetView) {
    let macros = v.macros();
    if let Some(module) = macros.modules.last() {
        let mut coder = code::Coder::at(&macros, &module.name, Some(2));
        coder.needs_focus = true;
        v.shown_macros = Some(Shown::Code(Box::new(coder)));
    }
}

/// The button that lists the macros, for files that can have some.
pub(super) fn toolbar_button(v: &SheetView, k: &Kit, t: &ThemeTokens) -> Option<El> {
    if v.macros.is_none() && !v.can_hold_macros() {
        return None;
    }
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
        "macro-code" | "macro-problem" | "macro-find" | "macro-signed" | "macro-leave"
        | "macro-name" => return pose_code(s, pose),
        "macro-locked" => Shown::Locked(Box::new(unlock::Locked::new("Module1", None))),
        "macro-first" => Shown::First(first::First::default()),
        "macro-confirm" => Shown::Confirm {
            name: "Module1.AddTax".into(),
            back: None,
        },
        "macro-turn-on" => Shown::TurnOn,
        _ => {
            let name = match pose {
                "macro-question" => "Module1.AskRate",
                "macro-error" => "Module1.Fail",
                "macro-report" => "Module1.PrintTotals",
                "macro-form" | "macro-form-more" => "Module1.ShowEntry",
                _ => "Module1.AddTax",
            };
            run::start_and_wait(s, name);
            if pose == "macro-form-more" {
                forms::open_tab(s, "Pages", 1);
                run::wait(s);
            }
            return;
        }
    };
    if let Some(v) = view_mut(s) {
        v.shown_macros = Some(shown);
    }
}

/// The code editor, with a moment of using it.
fn pose_code(s: &mut AppState, pose: &str) {
    let Some(v) = view_mut(s) else { return };
    let mut coder = code::Coder::at(&v.macros(), "Module1", Some(4));
    coder.pose(pose);
    v.shown_macros = Some(Shown::Code(Box::new(coder)));
    v.check_code();
}
