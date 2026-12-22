//! Macros: reads the VBA project of a workbook, and runs its macros.
//!
//! Macros are code from someone else. They run in an interpreter that knows the workbook and
//! nothing else: no files, programs, network, or settings of the computer. They work on a copy of
//! the workbook, and what they change comes out as a list of the operations in [`super::edit`].

mod ast;
mod book;
mod buttons;
mod constants;
mod convert;
mod dates;
pub mod designer;
mod eval;
mod excel;
mod fault;
mod format;
mod functions;
mod host;
mod lexer;
mod machine;
mod objects;
mod parser;
mod project;
mod r1c1;
mod run;
pub mod sample;
mod steps;
mod value;

#[cfg(test)]
mod tests;

pub use buttons::read_buttons;
pub use designer::{Control, ControlKind, Form, read_forms};
pub use fault::{Fault, FaultKind, Place};
pub use host::{Button, Host, Message, MessageIcon, Question};
pub use project::{
    Module, ModuleKind, Project, extract_project, has_project, is_editable, parse_project,
    read_project,
};
pub use run::{Limits, Macro, Outcome, find_macro, macros, run_macro};
