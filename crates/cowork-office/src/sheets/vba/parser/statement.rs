//! Reads statements into the flat list of steps.

use std::cell::Cell;
use std::rc::Rc;

use super::super::ast::{After, Binding, Case, Expr, OnError, Resume, Statement, Step};
use super::super::lexer::{Kind, Name};
use super::super::value::Value;
use super::expression::comparison;
use super::{Body, Parsed, Parser};

/// Blocks inside each other.
const MAX_BLOCKS: usize = 200;
/// A target that is filled in later.
const LATER: usize = usize::MAX;

/// A block whose end has not come yet, with the steps that jump to its end.
pub(super) enum Block {
    If {
        line: u32,
        /// The step that jumps when the condition is false.
        test: Option<usize>,
        ends: Vec<usize>,
    },
    Select {
        line: u32,
        slot: u32,
        /// The step that jumps to the next case.
        next: Option<usize>,
        ends: Vec<usize>,
    },
    For {
        line: u32,
        counter: Rc<Expr>,
        slot: u32,
        is_each: bool,
        start: usize,
        ends: Vec<usize>,
    },
    Do {
        line: u32,
        is_while: bool,
        start: usize,
        ends: Vec<usize>,
    },
    With {
        line: u32,
        slot: u32,
    },
}

impl Block {
    pub(super) fn line(&self) -> u32 {
        match self {
            Self::If { line, .. }
            | Self::Select { line, .. }
            | Self::For { line, .. }
            | Self::Do { line, .. }
            | Self::With { line, .. } => *line,
        }
    }

    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::If { .. } => "If",
            Self::Select { .. } => "Select Case",
            Self::For { .. } => "For",
            Self::Do { is_while: true, .. } => "While",
            Self::Do { .. } => "Do",
            Self::With { .. } => "With",
        }
    }
}

/// Statements that work with files. They are known, so that running one can say what it is.
const FILE_STATEMENTS: [(&str, &str); 13] = [
    ("open", "open files"),
    ("close", "close files"),
    ("print", "write to files"),
    ("write", "write to files"),
    ("input", "read files"),
    ("line", "read files"),
    ("get", "read files"),
    ("put", "write to files"),
    ("seek", "use files"),
    ("lock", "lock files"),
    ("unlock", "unlock files"),
    ("name", "rename files"),
    ("width", "write to files"),
];

impl Parser {
    fn body(&mut self) -> Parsed<&mut Body> {
        let line = self.line();
        match &mut self.body {
            Some(body) => Ok(body),
            None => super::error(line, "A statement is outside of a procedure."),
        }
    }

    fn add(&mut self, step: Step) -> Parsed<usize> {
        let line = self.tokens[self.at.saturating_sub(1)].line;
        self.add_at(step, line)
    }

    fn add_at(&mut self, step: Step, line: u32) -> Parsed<usize> {
        let body = self.body()?;
        body.steps.push(Statement { step, line });
        Ok(body.steps.len() - 1)
    }

    fn here(&mut self) -> Parsed<usize> {
        Ok(self.body()?.steps.len())
    }

    /// Lets steps jump to the next step that is added.
    fn land(&mut self, steps: impl IntoIterator<Item = usize>) -> Parsed<()> {
        let body = self.body()?;
        let here = body.steps.len();
        for step in steps {
            body.steps[step].step.set_target(0, here);
        }
        Ok(())
    }

    fn open(&mut self, block: Block) -> Parsed<()> {
        if self.body()?.blocks.len() >= MAX_BLOCKS {
            return self.fail("Too many blocks are inside each other.");
        }
        self.body()?.blocks.push(block);
        Ok(())
    }

    fn slot(&mut self) -> Parsed<u32> {
        let body = self.body()?;
        body.slots += 1;
        Ok(body.slots - 1)
    }

    /// Adds a step that jumps to a label.
    fn jump(&mut self, step: Step, labels: Vec<Name>) -> Parsed<()> {
        let at = self.add(step)?;
        let labels = labels.into_iter().enumerate();
        let jumps = labels.map(|(which, label)| (at, which, label));
        self.body()?.jumps.extend(jumps);
        Ok(())
    }

    /// Reads statements up to `End Sub` or the like.
    pub(super) fn statements(&mut self, end: &str, all_static: bool) -> Parsed<()> {
        let mut starts_line = true;
        loop {
            match self.peek().map(|t| &t.kind) {
                None => return self.fail(format!("The procedure has no \"End {end}\".")),
                Some(Kind::End(is_colon)) => {
                    starts_line = !is_colon;
                    self.at += 1;
                    continue;
                }
                _ => {}
            }
            if self.is_word("end") && self.is_word_at(1, end) {
                self.at += 2;
                self.add(Step::Exit)?;
                return self.expect_end();
            }
            // A label can come after the number of its line.
            let is_number = matches!(self.peek().map(|t| &t.kind), Some(Kind::Constant(_)));
            if starts_line && self.label()? {
                starts_line = is_number;
                continue;
            }
            self.statement(all_static)?;
            if !self.is_end() {
                return self.unexpected("The end of the statement");
            }
        }
    }

    /// Reads a label or a line number.
    fn label(&mut self) -> Parsed<bool> {
        let label = match self.peek().map(|t| &t.kind) {
            Some(Kind::Constant(value)) => match whole_number(value) {
                Some(number) => {
                    if let Some(body) = &mut self.body {
                        let at = body.steps.len();
                        body.numbers.push((at, i32::try_from(number).unwrap_or(0)));
                    }
                    Name::new(&number.to_string())
                }
                None => return Ok(false),
            },
            Some(Kind::Word(name, None))
                if matches!(self.peek_at(1).map(|t| &t.kind), Some(Kind::End(true)))
                    && ![
                        "else", "loop", "wend", "next", "end", "do", "stop", "return", "resume",
                        "beep", "close", "reset",
                    ]
                    .contains(&&*name.lower) =>
            {
                name.clone()
            }
            _ => return Ok(false),
        };
        self.at += 1;
        let here = self.here()?;
        if self
            .body()?
            .labels
            .insert(label.lower.clone(), here)
            .is_some()
        {
            return self.fail(format!("The label \"{}\" is used twice.", label.shown));
        }
        Ok(true)
    }

    fn target(&mut self) -> Parsed<Name> {
        if let Some(Kind::Constant(value)) = self.peek().map(|t| &t.kind)
            && let Some(number) = whole_number(value)
        {
            self.at += 1;
            return Ok(Name::new(&number.to_string()));
        }
        Ok(self.name()?.0)
    }

    /// Reads one statement. Conditions in one line have statements inside them.
    fn statement(&mut self, all_static: bool) -> Parsed<()> {
        self.operators = 0;
        self.enter()?;
        self.any_statement(all_static)?;
        self.depth -= 1;
        Ok(())
    }

    fn any_statement(&mut self, all_static: bool) -> Parsed<()> {
        let word = self.word().unwrap_or_else(|| "".into());
        // Words such as Open and Name can also be names of variables.
        let is_name = matches!(
            self.peek_at(1).map(|t| (&t.kind, t.is_spaced)),
            Some((Kind::Sign("="), _)) | Some((Kind::Sign("(" | "."), false))
        );
        let line = self.line();
        if is_name
            && !matches!(
                &*word,
                "if" | "elseif" | "while" | "case" | "do" | "call" | "select"
            )
        {
            return self.action();
        }
        match &*word {
            "dim" | "static" => {
                self.at += 1;
                for variable in self.variables(false, all_static || &*word == "static")? {
                    self.declare(variable)?;
                }
            }
            "const" => {
                self.at += 1;
                for constant in self.constants(false)? {
                    self.declare(constant)?;
                }
            }
            "if" => return self.condition(all_static),
            "elseif" | "else" => return self.other_condition(&word, all_static),
            "for" => return self.count(),
            "next" => return self.next(),
            "do" => {
                self.at += 1;
                let start = self.here()?;
                let ends = self.loop_test(LATER)?.into_iter().collect();
                self.open(Block::Do {
                    line,
                    is_while: false,
                    start,
                    ends,
                })?;
            }
            "while" => {
                self.at += 1;
                let start = self.here()?;
                let test = self.expression()?;
                let ends = vec![self.add(Step::JumpUnless(test, LATER))?];
                self.open(Block::Do {
                    line,
                    is_while: true,
                    start,
                    ends,
                })?;
            }
            "loop" | "wend" => {
                self.at += 1;
                match self.body()?.blocks.pop() {
                    Some(Block::Do {
                        is_while,
                        start,
                        ends,
                        ..
                    }) if is_while == (&*word == "wend") => {
                        if !is_while && !self.is_end() && !self.is_word("else") {
                            self.repeat_test(start)?;
                        } else {
                            self.add(Step::Jump(start))?;
                        }
                        self.land(ends)?;
                    }
                    _ => return self.fail(format!("\"{word}\" has no start.")),
                }
            }
            "with" => {
                self.at += 1;
                let object = self.expression()?;
                let slot = self.slot()?;
                self.add(Step::With(object, slot))?;
                self.open(Block::With { line, slot })?;
            }
            "select" => {
                self.at += 1;
                self.expect("case")?;
                let value = self.expression()?;
                let slot = self.slot()?;
                self.add(Step::Select(value, slot))?;
                self.open(Block::Select {
                    line,
                    slot,
                    next: None,
                    ends: Vec::new(),
                })?;
            }
            "case" => return self.case(),
            "end" => return self.end(),
            "exit" => return self.exit(),
            "goto" | "gosub" => {
                self.at += 1;
                let label = self.target()?;
                let step = if &*word == "goto" {
                    Step::Jump(LATER)
                } else {
                    Step::GoSub(LATER)
                };
                self.jump(step, vec![label])?;
            }
            "return" => {
                self.at += 1;
                self.add(Step::Return)?;
            }
            "on" => return self.on(),
            "resume" => {
                self.at += 1;
                if self.is_end() || self.is_word("else") {
                    self.add(Step::Resume(Resume::Same))?;
                } else if self.eat("next") {
                    self.add(Step::Resume(Resume::Next))?;
                } else {
                    let label = self.target()?;
                    if &*label == "0" {
                        self.add(Step::Resume(Resume::Same))?;
                    } else {
                        self.jump(Step::Resume(Resume::GoTo(LATER)), vec![label])?;
                    }
                }
            }
            "stop" => {
                self.at += 1;
                self.add(Step::Pause)?;
            }
            "redim" => {
                self.at += 1;
                let keeps = self.eat("preserve");
                loop {
                    self.resize(keeps)?;
                    if !self.eat_sign(",") {
                        break;
                    }
                }
            }
            "erase" => {
                self.at += 1;
                loop {
                    let target = self.expression()?;
                    self.add(Step::Erase(target))?;
                    if !self.eat_sign(",") {
                        break;
                    }
                }
            }
            "lset" | "rset" => {
                self.at += 1;
                let target = self.operand(false)?;
                self.expect_sign("=")?;
                let value = self.expression()?;
                self.add(Step::Align {
                    target,
                    value,
                    right: &*word == "rset",
                })?;
            }
            "error" if !self.is_sign_at(1, "=") => {
                self.at += 1;
                let number = self.expression()?;
                self.add(Step::Raise(number))?;
            }
            "raiseevent" => {
                self.at += 1;
                let name = self.name()?.0;
                let arguments = if self.eat_sign("(") {
                    let arguments = self.arguments(true)?;
                    self.expect_sign(")")?;
                    arguments
                } else {
                    Vec::new()
                };
                self.add(Step::RaiseEvent(name, arguments))?;
            }
            "attribute" => self.skip_statement(),
            _ => {
                let file = FILE_STATEMENTS.iter().find(|f| f.0 == &*word);
                let stands_alone =
                    matches!(self.peek_at(1).map(|t| &t.kind), None | Some(Kind::End(_)));
                match file {
                    Some((_, what)) if !stands_alone || &*word == "close" => {
                        self.skip_statement();
                        self.add(Step::Refused(what))?;
                    }
                    _ => return self.action(),
                }
            }
        }
        Ok(())
    }

    /// A call or an assignment.
    fn action(&mut self) -> Parsed<()> {
        if self.is_word("debug") && self.is_sign_at(1, ".") && self.is_word_at(2, "print") {
            self.at += 3;
            return self.print();
        }
        if self.eat("call") {
            let call = self.operand(false)?;
            self.add(Step::Call(call))?;
            return Ok(());
        }
        let is_set = self.is_word("set") && !self.is_sign_at(1, "=");
        if is_set || (self.is_word("let") && !self.is_sign_at(1, "=")) {
            self.at += 1;
        }
        let target = self.operand(true)?;
        if self.eat_sign("=") {
            let value = self.expression()?;
            if is_set {
                self.add(Step::Set(target, value))?;
                return Ok(());
            }
            if let Expr::Call(callee, arguments) = target {
                if let Expr::Name(name, _) = &*callee
                    && let "mid" | "midb" = &*name.lower
                {
                    return self.set_mid(arguments, value, &*name.lower == "midb");
                }
                self.add(Step::Let(Expr::Call(callee, arguments), value))?;
                return Ok(());
            }
            self.add(Step::Let(target, value))?;
            return Ok(());
        }
        if is_set {
            return self.unexpected("\"=\"");
        }
        let has_arguments = !self.is_end() && !self.is_word("else");
        if has_arguments || !matches!(target, Expr::Call(..)) {
            let arguments = self.arguments(false)?;
            self.add(Step::Call(Expr::Call(Box::new(target), arguments)))?;
        } else {
            self.add(Step::Call(target))?;
        }
        Ok(())
    }

    fn set_mid(
        &mut self,
        arguments: Vec<super::super::ast::Argument>,
        value: Expr,
        in_bytes: bool,
    ) -> Parsed<()> {
        let mut values = arguments.into_iter().map(|a| a.value);
        match (values.next(), values.next(), values.next()) {
            (Some(Some(target)), Some(Some(start)), length) => {
                let length = length.flatten();
                self.add(Step::SetMid {
                    target,
                    start,
                    length,
                    value,
                    in_bytes,
                })?;
                Ok(())
            }
            _ => self.fail("Mid needs a text and a start."),
        }
    }

    fn print(&mut self) -> Parsed<()> {
        let mut items = Vec::new();
        while !self.is_end() && !self.is_word("else") {
            let value = if self.is_sign(";") || self.is_sign(",") {
                None
            } else {
                Some(self.expression()?)
            };
            let after = if self.eat_sign(",") {
                After::Column
            } else if self.eat_sign(";") {
                After::Nothing
            } else if self.is_end() || self.is_word("else") {
                After::Line
            } else {
                After::Nothing
            };
            items.push((value, after));
        }
        if items.is_empty() {
            items.push((None, After::Line));
        }
        self.add(Step::Print(items))?;
        Ok(())
    }

    fn condition(&mut self, all_static: bool) -> Parsed<()> {
        let line = self.line();
        self.at += 1;
        let test = self.expression()?;
        self.expect("then")?;
        let jump = self.add(Step::JumpUnless(test, LATER))?;
        // After a colon, the statements are in the same line.
        let goes_on = matches!(self.peek().map(|t| &t.kind), Some(Kind::End(true)))
            && !matches!(self.peek_at(1).map(|t| &t.kind), None | Some(Kind::End(_)));
        if self.is_end() && !goes_on {
            return self.open(Block::If {
                line,
                test: Some(jump),
                ends: Vec::new(),
            });
        }
        // Everything is in one line.
        let depth = self.body()?.blocks.len();
        let mut test = Some(jump);
        let mut ends = Vec::new();
        loop {
            if matches!(self.peek().map(|t| &t.kind), Some(Kind::End(true))) {
                self.at += 1;
                continue;
            }
            if matches!(self.peek().map(|t| &t.kind), None | Some(Kind::End(false))) {
                break;
            }
            if self.is_word("else") {
                let Some(jump) = test.take() else {
                    // It belongs to a condition around this one.
                    break;
                };
                self.at += 1;
                ends.push(self.add(Step::Jump(LATER))?);
                self.land([jump])?;
                continue;
            }
            if matches!(self.peek().map(|t| &t.kind), Some(Kind::Constant(_))) {
                let label = self.target()?;
                self.jump(Step::Jump(LATER), vec![label])?;
                continue;
            }
            self.statement(all_static)?;
            if !self.is_end() && !self.is_word("else") {
                return self.unexpected("The end of the statement");
            }
        }
        if self.body()?.blocks.len() != depth {
            return self.fail("A block starts in the same line as If, but does not end there.");
        }
        self.land(test.into_iter().chain(ends))
    }

    fn other_condition(&mut self, word: &str, all_static: bool) -> Parsed<()> {
        let Some(Block::If {
            line,
            test: Some(jump),
            mut ends,
        }) = self.body()?.blocks.pop()
        else {
            return self.fail(format!("\"{word}\" has no If before it."));
        };
        self.at += 1;
        ends.push(self.add(Step::Jump(LATER))?);
        self.land([jump])?;
        let mut test = None;
        if word == "elseif" {
            let condition = self.expression()?;
            self.expect("then")?;
            test = Some(self.add(Step::JumpUnless(condition, LATER))?);
        }
        self.open(Block::If { line, test, ends })?;
        // A statement may follow in the same line.
        if self.is_end() {
            Ok(())
        } else {
            self.statement(all_static)
        }
    }

    fn count(&mut self) -> Parsed<()> {
        let line = self.line();
        self.at += 1;
        let is_each = self.eat("each");
        let counter = self.operand(false)?;
        // The same variable is read at the start and at the end of the loop.
        let shared = |expression: &Expr| match expression {
            Expr::Name(name, _) => Some(Expr::Name(name.clone(), Cell::new(Binding::Unknown))),
            _ => None,
        };
        let Some(copy) = shared(&counter) else {
            return self.fail("The counter of a loop must be a variable.");
        };
        let slot = self.slot()?;
        let first = if is_each {
            self.expect("in")?;
            let group = self.expression()?;
            self.add(Step::ForEach {
                item: Rc::new(counter),
                group,
                slot,
                end: LATER,
            })?
        } else {
            self.expect_sign("=")?;
            let from = self.expression()?;
            self.expect("to")?;
            let to = self.expression()?;
            let step = if self.eat("step") {
                Some(self.expression()?)
            } else {
                None
            };
            self.add(Step::For {
                counter,
                from,
                to,
                step,
                slot,
                end: LATER,
            })?
        };
        let start = self.here()?;
        self.open(Block::For {
            line,
            counter: Rc::new(copy),
            slot,
            is_each,
            start,
            ends: vec![first],
        })
    }

    fn next(&mut self) -> Parsed<()> {
        self.at += 1;
        loop {
            let Some(Block::For {
                counter,
                slot,
                is_each,
                start,
                ends,
                ..
            }) = self.body()?.blocks.pop()
            else {
                return self.fail("Next has no For before it.");
            };
            if !self.is_end() && !self.is_word("else") {
                let (name, _) = self.name()?;
                if !matches!(&*counter, Expr::Name(c, _) if c.lower == name.lower) {
                    return self.fail(format!(
                        "\"Next {}\" is not the end of the last For.",
                        name.shown
                    ));
                }
            }
            self.add(if is_each {
                Step::NextEach {
                    item: counter,
                    slot,
                    start,
                }
            } else {
                Step::Next {
                    counter,
                    slot,
                    start,
                }
            })?;
            self.land(ends)?;
            if !self.eat_sign(",") {
                return Ok(());
            }
        }
    }

    /// `While x` or `Until x` after Do. Gives the step that leaves the loop.
    fn loop_test(&mut self, target: usize) -> Parsed<Option<usize>> {
        let leaves_when_true = if self.eat("until") {
            true
        } else if self.eat("while") {
            false
        } else {
            return Ok(None);
        };
        let test = self.expression()?;
        self.add(if leaves_when_true {
            Step::JumpIf(test, target)
        } else {
            Step::JumpUnless(test, target)
        })
        .map(Some)
    }

    /// The same after Loop, where the step goes back to the start.
    fn repeat_test(&mut self, start: usize) -> Parsed<()> {
        let is_while = self.eat("while");
        if !is_while {
            self.expect("until")?;
        }
        let test = self.expression()?;
        self.add(if is_while {
            Step::JumpIf(test, start)
        } else {
            Step::JumpUnless(test, start)
        })?;
        Ok(())
    }

    fn case(&mut self) -> Parsed<()> {
        self.at += 1;
        let Some(Block::Select {
            line,
            slot,
            next,
            mut ends,
        }) = self.body()?.blocks.pop()
        else {
            return self.fail("Case has no Select before it.");
        };
        if next.is_some() || !ends.is_empty() {
            ends.push(self.add(Step::Jump(LATER))?);
        }
        self.land(next)?;
        let mut next = None;
        if !self.eat("else") {
            let mut cases = Vec::new();
            loop {
                cases.push(self.case_test()?);
                if !self.eat_sign(",") {
                    break;
                }
            }
            let hit = self.add(Step::Case(cases, slot, LATER))?;
            next = Some(self.add(Step::Jump(LATER))?);
            self.land([hit])?;
        }
        self.open(Block::Select {
            line,
            slot,
            next,
            ends,
        })
    }

    fn case_test(&mut self) -> Parsed<Case> {
        self.eat("is");
        if let Some(Kind::Sign(sign)) = self.peek().map(|t| &t.kind)
            && let Some(operator) = comparison(sign)
        {
            self.at += 1;
            return Ok(Case::Is(operator, self.expression()?));
        }
        let first = self.expression()?;
        if self.eat("to") {
            return Ok(Case::Range(first, self.expression()?));
        }
        Ok(Case::Is(super::super::convert::Operator::Equal, first))
    }

    fn end(&mut self) -> Parsed<()> {
        self.at += 1;
        let word = self.word().unwrap_or_else(|| "".into());
        if !matches!(&*word, "if" | "select" | "with") {
            self.add(Step::End)?;
            return Ok(());
        }
        self.at += 1;
        match (self.body()?.blocks.pop(), &*word) {
            (Some(Block::If { test, ends, .. }), "if") => self.land(test.into_iter().chain(ends)),
            (Some(Block::Select { next, ends, .. }), "select") => {
                self.land(next.into_iter().chain(ends))
            }
            (Some(Block::With { slot, .. }), "with") => self.add(Step::EndWith(slot)).map(|_| ()),
            (Some(block), _) => {
                let text = format!(
                    "{} in line {} has no end before \"End {word}\".",
                    block.label(),
                    block.line()
                );
                self.fail(text)
            }
            (None, _) => self.fail(format!("\"End {word}\" has no start.")),
        }
    }

    fn exit(&mut self) -> Parsed<()> {
        self.at += 1;
        let word = self.word().unwrap_or_else(|| "".into());
        self.at += 1;
        match &*word {
            "sub" | "function" | "property" => {
                self.add(Step::Exit)?;
                Ok(())
            }
            "for" | "do" => {
                let step = self.add(Step::Jump(LATER))?;
                let is_for = &*word == "for";
                for block in self.body()?.blocks.iter_mut().rev() {
                    match block {
                        Block::For { ends, .. } if is_for => {
                            ends.push(step);
                            return Ok(());
                        }
                        Block::Do {
                            ends,
                            is_while: false,
                            ..
                        } if !is_for => {
                            ends.push(step);
                            return Ok(());
                        }
                        _ => {}
                    }
                }
                self.fail(format!("\"Exit {word}\" is not in such a loop."))
            }
            _ => self.fail("Exit needs Sub, Function, Property, For, or Do."),
        }
    }

    fn on(&mut self) -> Parsed<()> {
        self.at += 1;
        self.eat("local");
        if !self.eat("error") {
            let index = self.expression()?;
            let returns = self.eat("gosub");
            if !returns {
                self.expect("goto")?;
            }
            let mut labels = vec![self.target()?];
            while self.eat_sign(",") {
                labels.push(self.target()?);
            }
            let targets = vec![LATER; labels.len()];
            return self.jump(
                Step::Choose {
                    index,
                    targets,
                    returns,
                },
                labels,
            );
        }
        if self.eat("resume") {
            self.expect("next")?;
            self.add(Step::OnError(OnError::Next))?;
            return Ok(());
        }
        self.expect("goto")?;
        if self.eat_sign("-") {
            self.at += 1;
            self.add(Step::OnError(OnError::Clear))?;
            return Ok(());
        }
        let label = self.target()?;
        if &*label == "0" {
            self.add(Step::OnError(OnError::Stop))?;
            return Ok(());
        }
        self.jump(Step::OnError(OnError::GoTo(LATER)), vec![label])
    }

    fn resize(&mut self, keeps: bool) -> Parsed<()> {
        // The sizes are the last thing in parentheses, and may have `To` in them.
        let mut target = if self.is_sign(".") {
            let Some(slot) = self.with_slot() else {
                return self
                    .fail("A name starts with a dot, but there is no With block around it.");
            };
            Expr::With(slot)
        } else {
            Expr::Name(self.name()?.0, Cell::new(Binding::Unknown))
        };
        while self.eat_sign(".") {
            target = Expr::Member(Box::new(target), self.name()?.0);
        }
        self.expect_sign("(")?;
        let mut bounds = self.bounds()?;
        // `ReDim a(1).b(5)`: what came first was only the place.
        while self.is_sign("(") || self.is_sign(".") {
            let place = bounds
                .into_iter()
                .map(|(_, value)| super::super::ast::Argument {
                    name: None,
                    value: Some(value),
                });
            target = Expr::Call(Box::new(target), place.collect());
            while self.eat_sign(".") {
                target = Expr::Member(Box::new(target), self.name()?.0);
            }
            self.expect_sign("(")?;
            bounds = self.bounds()?;
        }
        if bounds.is_empty() {
            return self.fail("ReDim needs a size.");
        }
        let kind = self.kind()?.map(|k| k.0);
        self.add(Step::ReDim {
            target,
            bounds,
            kind,
            keeps,
        })?;
        Ok(())
    }
}

fn whole_number(value: &Value) -> Option<i64> {
    match value {
        Value::Integer(v) => Some(i64::from(*v)),
        Value::Long(v) => Some(i64::from(*v)),
        _ => None,
    }
}
