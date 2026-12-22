//! Macros: reads the VBA project of a workbook, and runs its macros.
//!
//! Macros are code from someone else. They run in an interpreter that knows the workbook and
//! nothing else: no files, programs, network, or settings of the computer. They work on a copy of
//! the workbook, and what they change comes out as a list of the operations in [`super::edit`].

mod ast;
mod book;
mod buttons;
mod byte_text;
mod changes;
mod code;
mod constants;
mod convert;
mod dates;
mod decimal;
pub mod designer;
mod eval;
mod excel;
mod fault;
mod format;
mod forms;
mod functions;
mod guard;
mod host;
mod interfaces;
mod lexer;
mod library;
mod machine;
mod objects;
mod parser;
mod project;
mod r1c1;
mod record_bytes;
mod run;
pub mod sample;
mod session;
mod steps;
mod value;

#[cfg(test)]
mod tests;

pub use crate::vba::lock::Lock;
pub use buttons::read_buttons;
pub use changes::changed_cells;
pub use code::{CodeChange, Owner, change_code, check_code, new_project};
pub use designer::{Control, ControlKind, Form, read_forms};
pub use excel::events::{ChartEvent, Event, is_heard};
pub use excel::schedule::Key;
pub use fault::{Fault, FaultKind, Place};
pub use forms::{Act, Action, FormView, Mouse, PartView, Press};
pub use host::{Button, Host, Message, MessageIcon, Question};
pub use project::{
    Module, ModuleKind, Project, extract_project, has_project, is_editable, parse_project,
    project_part, read_lock, read_project,
};
pub use run::{Limits, Macro, Outcome, find_macro, heard_events, macros, run_macro};
pub use session::{Reply, Session, Task, What};
