//! The lines of a module that #If keeps.

use std::collections::HashMap;

use super::super::ast::Expr;
use super::super::convert::{Mixed, calculate, negate, not, to_bool};
use super::super::parser::parse_expression;
use super::super::value::Value;
use super::{Parsed, error, line_tokens};

/// #If blocks inside each other.
const MAX_BLOCKS: usize = 100;

/// Which part of a block the lines belong to.
#[derive(PartialEq)]
enum Part {
    Active,
    /// A part was active before.
    Done,
    /// No part was active yet.
    Waiting,
    /// Inside a part that is left out.
    Outside,
}

/// Names in lower case with their values.
struct Constants(HashMap<String, Value>);

impl Constants {
    /// Those that Excel sets, and those of the settings of the project, as in `a = 1 : b = 2`.
    fn new(of_project: &str) -> Self {
        let mut constants = Self(HashMap::new());
        for name in ["vba6", "vba7", "win32", "win64"] {
            constants.0.insert(name.into(), Value::Bool(true));
        }
        for (name, value) in of_project
            .split(':')
            .filter_map(|part| part.split_once('='))
        {
            if let Ok(value) = constants.value(value, 0) {
                constants.set(name, value);
            }
        }
        constants
    }

    fn set(&mut self, name: &str, value: Value) {
        self.0.insert(name.trim().to_lowercase(), value);
    }

    fn value(&self, text: &str, line: u32) -> Parsed<Value> {
        let mut words = Vec::new();
        line_tokens(text, line, false, &mut words)?;
        let expression = parse_expression(words)?;
        match self.calculated(&expression) {
            Some(value) => Ok(value),
            None => error(line, "This #If condition cannot be read."),
        }
    }

    fn calculated(&self, expression: &Expr) -> Option<Value> {
        match expression {
            Expr::Constant(value) => Some(value.clone()),
            // A name that is not known counts as zero.
            Expr::Name(name, _) => Some(self.0.get(&*name.lower).cloned().unwrap_or(Value::Empty)),
            Expr::Group(inner) => self.calculated(inner),
            Expr::Not(inner) => not(&self.calculated(inner)?).ok(),
            Expr::Negate(inner) => negate(&self.calculated(inner)?).ok(),
            Expr::Binary(operator, a, b) => {
                let (a, b) = (self.calculated(a)?, self.calculated(b)?);
                calculate(*operator, &a, &b, true, Mixed::ByKind).ok()
            }
            _ => None,
        }
    }
}

/// The line without its first word, when that is the given one.
fn after<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let start = text.get(..word.len())?;
    let rest = &text[word.len()..];
    let ends = !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_');
    (ends && start.eq_ignore_ascii_case(word)).then(|| rest.trim())
}

/// The lines that #If keeps, counted from 1.
pub(super) fn active_lines<'a>(source: &'a str, constants: &str) -> Parsed<Vec<(u32, &'a str)>> {
    let mut constants = Constants::new(constants);
    let mut blocks: Vec<Part> = Vec::new();
    let mut out = Vec::new();
    for (i, text) in source.lines().enumerate() {
        let line = i as u32 + 1;
        let is_active = blocks.last().is_none_or(|b| *b == Part::Active);
        let directive = text.trim().strip_prefix('#').map(str::trim_start);
        let Some(directive) = directive else {
            if is_active {
                out.push((line, text));
            }
            continue;
        };
        let is_true = |text: &str| {
            let text = text.split('\'').next().unwrap_or_default().trim();
            let test = text.len().checked_sub(4).and_then(|at| {
                let word = text.get(at..)?;
                word.eq_ignore_ascii_case("then").then(|| &text[..at])
            });
            let value = constants.value(test.unwrap_or(text), line)?;
            // Null and what is not a truth value leave the part out.
            Ok(to_bool(&value).unwrap_or(false))
        };
        if let Some(test) = after(directive, "if") {
            if blocks.len() >= MAX_BLOCKS {
                return error(line, "Too many #If blocks are inside each other.");
            }
            blocks.push(if !is_active {
                Part::Outside
            } else if is_true(test)? {
                Part::Active
            } else {
                Part::Waiting
            });
        } else if let Some(test) = after(directive, "elseif") {
            match blocks.last_mut() {
                Some(b) if *b == Part::Active => *b = Part::Done,
                Some(b) if *b == Part::Waiting && is_true(test)? => *b = Part::Active,
                Some(_) => {}
                None => return error(line, "#ElseIf without #If."),
            }
        } else if after(directive, "else").is_some() {
            match blocks.last_mut() {
                Some(b) if *b == Part::Active => *b = Part::Done,
                Some(b) if *b == Part::Waiting => *b = Part::Active,
                Some(_) => {}
                None => return error(line, "#Else without #If."),
            }
        } else if after(directive, "end").is_some_and(|rest| after(rest, "if").is_some()) {
            if blocks.pop().is_none() {
                return error(line, "#End If without #If.");
            }
        } else if let Some((name, value)) =
            after(directive, "const").and_then(|rest| rest.split_once('='))
        {
            if is_active {
                let value = constants.value(value, line)?;
                constants.set(name, value);
            }
        } else if is_active {
            // Such as a line that goes on with a number for a file.
            out.push((line, text));
        }
    }
    if !blocks.is_empty() {
        return error(source.lines().count() as u32, "#If has no #End If.");
    }
    Ok(out)
}
