//! Reads a module: its declarations and the statements of its procedures.

mod expression;
mod statement;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::ast::{
    Bounds, Constant, Declaration, Expr, Module, Parameter, Procedure, ProcedureKind, Statement,
    Step, TypeDeclaration,
};
use super::code::is_keyword;
use super::lexer::{Kind, Name, SyntaxError, Token, error, tokens};
use super::project;
use super::value::{Type, Value};
use statement::Block;

type Parsed<T> = Result<T, SyntaxError>;

const MAX_LOCALS: usize = 5_000;

/// The procedure that is being read.
struct Body {
    locals: Vec<Rc<Declaration>>,
    names: HashMap<Rc<str>, u32>,
    steps: Vec<Statement>,
    labels: HashMap<Rc<str>, usize>,
    numbers: Vec<(usize, i32)>,
    /// Steps whose target is a label that may come later, with its place among several.
    jumps: Vec<(usize, usize, Name)>,
    blocks: Vec<Block>,
    slots: u32,
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    module: Module,
    body: Option<Body>,
    depth: u32,
    /// Operators and calls in the statement that is being read.
    operators: u32,
}

/// Reads a module. `constants` are those that the project sets for #If.
pub fn parse(source: &project::Module, constants: &str) -> Parsed<Module> {
    let mut parser = Parser::new(source, tokens(&source.source, constants)?);
    parser.module()?;
    Ok(parser.module)
}

/// Reads an expression on its own.
pub fn parse_expression(words: Vec<Token>) -> Parsed<Expr> {
    let mut parser = Parser::new(&project::Module::default(), words);
    let expression = parser.expression()?;
    parser.expect_end()?;
    Ok(expression)
}

impl Parser {
    fn new(source: &project::Module, tokens: Vec<Token>) -> Self {
        let name = |text: &Option<String>| text.as_deref().map(Name::new);
        let module = Module {
            name: Name::new(&source.name),
            kind: source.kind,
            is_predeclared: source.is_predeclared,
            has_explicit: false,
            ignores_case: false,
            first_index: 0,
            is_private: false,
            variables: Vec::new(),
            constants: Vec::new(),
            types: Vec::new(),
            enumerations: Vec::new(),
            implements: Vec::new(),
            procedures: Vec::new(),
            default_member: name(&source.default_member),
            enumerator: name(&source.enumerator),
            letters: Default::default(),
        };
        Self {
            tokens,
            at: 0,
            module,
            body: None,
            depth: 0,
            operators: 0,
        }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn peek_at(&self, ahead: usize) -> Option<&Token> {
        self.tokens.get(self.at + ahead)
    }

    /// The keyword that comes next.
    fn word(&self) -> Option<Rc<str>> {
        self.word_at(0)
    }

    fn word_at(&self, ahead: usize) -> Option<Rc<str>> {
        match self.peek_at(ahead).map(|t| &t.kind) {
            Some(Kind::Word(name, None)) => Some(name.lower.clone()),
            _ => None,
        }
    }

    fn is_word(&self, word: &str) -> bool {
        self.is_word_at(0, word)
    }

    fn is_word_at(&self, ahead: usize, word: &str) -> bool {
        matches!(self.peek_at(ahead).map(|t| &t.kind), Some(Kind::Word(name, None)) if &*name.lower == word)
    }

    fn is_sign(&self, sign: &str) -> bool {
        self.is_sign_at(0, sign)
    }

    fn is_sign_at(&self, ahead: usize, sign: &str) -> bool {
        matches!(self.peek_at(ahead).map(|t| &t.kind), Some(Kind::Sign(s)) if *s == sign)
    }

    fn eat(&mut self, word: &str) -> bool {
        let is_there = self.is_word(word);
        self.at += usize::from(is_there);
        is_there
    }

    fn eat_sign(&mut self, sign: &str) -> bool {
        let is_there = self.is_sign(sign);
        self.at += usize::from(is_there);
        is_there
    }

    fn line(&self) -> u32 {
        let token = self.peek().or_else(|| self.tokens.last());
        token.map_or(1, |t| t.line)
    }

    fn fail<T>(&self, text: impl Into<String>) -> Parsed<T> {
        error(self.line(), text)
    }

    /// Says what stands where something else should be.
    fn unexpected<T>(&self, wanted: &str) -> Parsed<T> {
        let found = match self.peek().map(|t| &t.kind) {
            None | Some(Kind::End(_)) => "the end of the line".to_owned(),
            Some(Kind::Word(name, _)) => format!("\"{}\"", name.shown),
            Some(Kind::Bracketed(name)) => format!("[{name}]"),
            Some(Kind::Constant(Value::Text(_))) => "a text".to_owned(),
            Some(Kind::Constant(_)) => "a number".to_owned(),
            Some(Kind::Sign(sign)) => format!("\"{sign}\""),
        };
        self.fail(format!("{wanted} is missing before {found}."))
    }

    fn expect(&mut self, word: &str) -> Parsed<()> {
        if self.eat(word) {
            return Ok(());
        }
        self.unexpected(&format!("\"{word}\""))
    }

    fn expect_sign(&mut self, sign: &str) -> Parsed<()> {
        if self.eat_sign(sign) {
            return Ok(());
        }
        self.unexpected(&format!("\"{sign}\""))
    }

    fn is_end(&self) -> bool {
        matches!(self.peek().map(|t| &t.kind), None | Some(Kind::End(_)))
    }

    fn expect_end(&mut self) -> Parsed<()> {
        if !self.is_end() {
            return self.unexpected("The end of the statement");
        }
        self.at += 1;
        Ok(())
    }

    fn skip_statement(&mut self) {
        while !self.is_end() {
            self.at += 1;
        }
    }

    /// A name, and the type that the sign after it gives.
    fn name(&mut self) -> Parsed<(Name, Option<Type>)> {
        let found = match self.peek().map(|t| &t.kind) {
            Some(Kind::Word(name, suffix)) => (name.clone(), suffix.map(suffix_type)),
            Some(Kind::Bracketed(name)) => (Name::new(name), None),
            _ => return self.unexpected("A name"),
        };
        self.at += 1;
        Ok(found)
    }

    /// The name of something that is declared here, which is no word of the language.
    fn new_name(&mut self) -> Parsed<(Name, Option<Type>)> {
        if let Some(Kind::Word(name, _)) = self.peek().map(|t| &t.kind)
            && is_keyword(&name.lower)
        {
            return self.fail(format!(
                "\"{}\" is a word of VBA and cannot be a name here. Choose another name.",
                name.shown
            ));
        }
        self.name()
    }

    fn module(&mut self) -> Parsed<()> {
        while self.peek().is_some() {
            if self.is_end() {
                self.at += 1;
                continue;
            }
            self.declaration()?;
        }
        Ok(())
    }

    fn declaration(&mut self) -> Parsed<()> {
        if self.eat("option") {
            match self.word().as_deref() {
                Some("explicit") => self.module.has_explicit = true,
                Some("private") => self.module.is_private = true,
                Some("base") => {
                    let one = self.peek_at(1).map(|t| &t.kind);
                    self.module.first_index =
                        i32::from(matches!(one, Some(Kind::Constant(Value::Integer(1)))));
                }
                Some("compare") => self.module.ignores_case = self.is_word_at(1, "text"),
                _ => return self.fail("This Option is not known."),
            }
            self.skip_statement();
            return Ok(());
        }
        if self.is_word("attribute") {
            self.skip_statement();
            return Ok(());
        }
        self.operators = 0;
        let line = self.line();
        let mut is_public = None;
        let mut is_static = false;
        while let Some(word) = self.word() {
            match &*word {
                "public" | "global" | "friend" => is_public = Some(true),
                "private" | "dim" => is_public = Some(false),
                "static" => is_static = true,
                _ => break,
            }
            self.at += 1;
        }
        // Procedures are public unless they say otherwise. Variables and constants are not.
        let is_open = is_public.unwrap_or(true);
        let is_shared = is_public.unwrap_or(false);
        let kind = match self.word().as_deref() {
            Some("sub") => ProcedureKind::Sub,
            Some("function") => ProcedureKind::Function,
            Some("property") => match self.word_at(1).as_deref() {
                Some("get") => ProcedureKind::Get,
                Some("let") => ProcedureKind::Let,
                Some("set") => ProcedureKind::Set,
                _ => return self.fail("Property needs Get, Let, or Set."),
            },
            Some("const") => {
                self.at += 1;
                for constant in self.constants(is_shared)? {
                    self.module.constants.push(Constant {
                        name: constant.name,
                        kind: constant.kind,
                        value: constant.constant,
                        previous: None,
                        is_public: is_shared,
                    });
                }
                return self.expect_end();
            }
            Some("enum") => return self.enumeration(is_open),
            Some("type") => return self.record(is_open),
            Some("declare") => return self.foreign(is_open),
            Some("event") => {
                self.skip_statement();
                return Ok(());
            }
            Some("implements") => {
                self.at += 1;
                let mut name = self.name()?.0;
                while self.eat_sign(".") {
                    name = self.name()?.0;
                }
                self.module.implements.push(name);
                return self.expect_end();
            }
            Some(word) if is_public.is_none() && letter_type(word).is_some() => {
                return self.letters(letter_type(word).unwrap_or_default());
            }
            _ if is_public.is_some() => {
                let variables = self.variables(is_shared, false)?;
                self.module.variables.extend(variables);
                return self.expect_end();
            }
            _ => return self.fail("A statement is outside of a procedure."),
        };
        self.at += 1 + usize::from(!matches!(
            kind,
            ProcedureKind::Sub | ProcedureKind::Function
        ));
        self.procedure(kind, is_open, is_static, line)
    }

    /// `DefInt A-C, X`: the type of names that start with these letters and have no type.
    fn letters(&mut self, kind: Type) -> Parsed<()> {
        self.at += 1;
        loop {
            let first = self.letter()?;
            let last = if self.eat_sign("-") {
                self.letter()?
            } else {
                first
            };
            let (first, last) = (first.min(last), first.max(last));
            self.module.letters[first..=last].fill(kind.clone());
            // All letters are also those that are not in the English alphabet.
            if (first, last) == (0, 25) {
                self.module.letters[26] = kind.clone();
            }
            if !self.eat_sign(",") {
                return self.expect_end();
            }
        }
    }

    fn letter(&mut self) -> Parsed<usize> {
        let found = match self.word().as_deref().map(str::as_bytes) {
            Some([letter @ b'a'..=b'z']) => usize::from(letter - b'a'),
            _ => return self.unexpected("A letter"),
        };
        self.at += 1;
        Ok(found)
    }

    fn enumeration(&mut self, is_public: bool) -> Parsed<()> {
        self.at += 1;
        let name = self.name()?.0;
        self.module.enumerations.push(name);
        self.expect_end()?;
        let mut previous = None;
        loop {
            if self.is_end() && self.peek().is_some() {
                self.at += 1;
                continue;
            }
            if self.is_word("end") && self.is_word_at(1, "enum") {
                self.at += 2;
                return self.expect_end();
            }
            let name = self.name()?.0;
            let value = if self.eat_sign("=") {
                Some(self.expression()?)
            } else {
                None
            };
            self.expect_end()?;
            let at = self.module.constants.len() as u32;
            self.module.constants.push(Constant {
                name,
                kind: Type::Long,
                value,
                previous,
                is_public,
            });
            previous = Some(at);
        }
    }

    fn record(&mut self, is_public: bool) -> Parsed<()> {
        self.at += 1;
        let name = self.name()?.0;
        self.expect_end()?;
        let mut fields = Vec::new();
        loop {
            if self.is_end() && self.peek().is_some() {
                self.at += 1;
                continue;
            }
            // A field may be named End, so the next word decides.
            if self.is_word("end") && self.is_word_at(1, "type") {
                self.at += 2;
                self.module.types.push(TypeDeclaration {
                    name,
                    fields,
                    is_public,
                });
                return self.expect_end();
            }
            // A field can have any name.
            let line = self.line();
            let named = self.name()?;
            fields.push(self.typed(named, line, false, true, false)?);
            self.expect_end()?;
        }
    }

    /// A procedure of a library. It is kept so that a call can say why it does not work.
    fn foreign(&mut self, is_public: bool) -> Parsed<()> {
        self.at += 1;
        self.eat("ptrsafe");
        self.at += 1;
        let name = self.name()?.0;
        self.skip_statement();
        self.module.procedures.push(Procedure {
            name,
            kind: ProcedureKind::Function,
            is_public,
            parameters: Vec::new(),
            locals: RefCell::default(),
            names: RefCell::default(),
            body: Vec::new(),
            slots: 0,
            numbers: Vec::new(),
            is_foreign: true,
        });
        Ok(())
    }

    fn constants(&mut self, is_public: bool) -> Parsed<Vec<Declaration>> {
        let mut out = Vec::new();
        loop {
            let line = self.line();
            let (name, suffix) = self.new_name()?;
            let kind = self.kind()?.map(|k| k.0).or(suffix);
            self.expect_sign("=")?;
            let constant = Some(self.expression()?);
            out.push(Declaration {
                name,
                kind: kind.unwrap_or_default(),
                bounds: None,
                makes_object: false,
                is_public,
                is_static: false,
                has_events: false,
                constant,
                line,
            });
            if !self.eat_sign(",") {
                return Ok(out);
            }
        }
    }

    fn variables(&mut self, is_public: bool, is_static: bool) -> Parsed<Vec<Declaration>> {
        let mut out = vec![self.variable(is_public, is_static)?];
        while self.eat_sign(",") {
            out.push(self.variable(is_public, is_static)?);
        }
        Ok(out)
    }

    fn variable(&mut self, is_public: bool, is_static: bool) -> Parsed<Declaration> {
        let line = self.line();
        let has_events = self.is_word("withevents") && !self.is_word_at(1, "as") && {
            self.at += 1;
            true
        };
        let named = self.new_name()?;
        self.typed(named, line, has_events, is_public, is_static)
    }

    /// What follows the name of a variable or field.
    fn typed(
        &mut self,
        (name, suffix): (Name, Option<Type>),
        line: u32,
        has_events: bool,
        is_public: bool,
        is_static: bool,
    ) -> Parsed<Declaration> {
        let bounds = if self.eat_sign("(") {
            Some(self.bounds()?)
        } else {
            None
        };
        let kind = self.kind()?;
        Ok(Declaration {
            makes_object: kind.as_ref().is_some_and(|k| k.1),
            kind: kind
                .map(|k| k.0)
                .or(suffix)
                .unwrap_or_else(|| self.module.type_for(&name)),
            name,
            bounds,
            is_public,
            is_static,
            has_events,
            constant: None,
            line,
        })
    }

    /// The sizes of an array, after the opening parenthesis.
    fn bounds(&mut self) -> Parsed<Vec<Bounds>> {
        let mut out = Vec::new();
        if self.eat_sign(")") {
            return Ok(out);
        }
        loop {
            let first = self.expression()?;
            out.push(if self.eat("to") {
                (Some(first), self.expression()?)
            } else {
                (None, first)
            });
            if !self.eat_sign(",") {
                self.expect_sign(")")?;
                return Ok(out);
            }
        }
    }

    /// `As New Collection`: the type, and whether the variable makes its object itself.
    fn kind(&mut self) -> Parsed<Option<(Type, bool)>> {
        if !self.eat("as") {
            return Ok(None);
        }
        let is_new = self.eat("new");
        let mut name = self.name()?.0;
        while self.eat_sign(".") {
            name = self.name()?.0;
        }
        let mut kind = Type::named(&name);
        if kind == Type::String && self.eat_sign("*") {
            let count = match self.peek().map(|t| &t.kind) {
                Some(Kind::Constant(value)) => length(value),
                Some(Kind::Word(name, _)) => {
                    // A constant of the procedure is known by now. Others can come later.
                    let locals = self.body.iter().flat_map(|b| &b.locals);
                    let found = locals.rev().find(|l| l.name.lower == name.lower);
                    match found.and_then(|l| l.constant.as_ref()) {
                        Some(Expr::Constant(value)) => length(value),
                        Some(_) => None,
                        None => {
                            let name = name.lower.clone();
                            self.at += 1;
                            return Ok(Some((Type::SizedString(name), is_new)));
                        }
                    }
                }
                _ => None,
            };
            let Some(count) = count else {
                return self.unexpected("The length of the text");
            };
            self.at += 1;
            kind = Type::FixedString(count);
        }
        Ok(Some((kind, is_new)))
    }

    fn procedure(
        &mut self,
        kind: ProcedureKind,
        is_public: bool,
        is_static: bool,
        line: u32,
    ) -> Parsed<()> {
        let (name, suffix) = self.new_name()?;
        self.body = Some(Body {
            locals: Vec::new(),
            names: HashMap::new(),
            steps: Vec::new(),
            labels: HashMap::new(),
            numbers: Vec::new(),
            jumps: Vec::new(),
            blocks: Vec::new(),
            slots: 0,
        });
        let mut parameters = Vec::new();
        let mut variables = Vec::new();
        if self.eat_sign("(") && !self.eat_sign(")") {
            loop {
                let (parameter, variable) = self.parameter()?;
                parameters.push(parameter);
                variables.push(variable);
                if !self.eat_sign(",") {
                    self.expect_sign(")")?;
                    break;
                }
            }
        }
        let has_result = matches!(kind, ProcedureKind::Function | ProcedureKind::Get);
        let result = self.kind()?.map(|k| k.0).or(suffix);
        let result = result.unwrap_or_else(|| {
            if has_result {
                self.module.type_for(&name)
            } else {
                Type::Variant
            }
        });
        // `As Long()` gives an array back.
        let bounds = if self.eat_sign("(") {
            self.expect_sign(")")?;
            Some(Vec::new())
        } else {
            None
        };
        self.expect_end()?;
        self.declare(Declaration {
            // Only functions have a variable with their own name.
            name: if has_result {
                name.clone()
            } else {
                Name::new("")
            },
            kind: result,
            bounds,
            makes_object: false,
            is_public: false,
            is_static: false,
            has_events: false,
            constant: None,
            line,
        })?;
        for variable in variables {
            self.declare(variable)?;
        }
        let end = match kind {
            ProcedureKind::Sub => "sub",
            ProcedureKind::Function => "function",
            _ => "property",
        };
        self.statements(end, is_static)?;
        let Some(mut body) = self.body.take() else {
            return Ok(());
        };
        if let Some(block) = body.blocks.last() {
            return error(block.line(), format!("{} has no end.", block.label()));
        }
        for (step, which, label) in std::mem::take(&mut body.jumps) {
            let Some(target) = body.labels.get(&label.lower).copied() else {
                let line = body.steps[step].line;
                return error(
                    line,
                    format!("There is no label \"{}\" in the procedure.", label.shown),
                );
            };
            body.steps[step].step.set_target(which, target);
        }
        self.module.procedures.push(Procedure {
            name,
            kind,
            is_public,
            parameters,
            locals: RefCell::new(body.locals),
            names: RefCell::new(body.names),
            body: body.steps,
            slots: body.slots,
            numbers: body.numbers,
            is_foreign: false,
        });
        Ok(())
    }

    fn parameter(&mut self) -> Parsed<(Parameter, Declaration)> {
        let is_optional = self.eat("optional");
        let is_value = self.eat("byval");
        self.eat("byref");
        let is_list = self.eat("paramarray");
        let mut variable = self.variable(false, false)?;
        if is_list {
            variable.kind = Type::Variant;
        }
        let default = if self.eat_sign("=") {
            Some(self.expression()?)
        } else {
            None
        };
        let parameter = Parameter {
            is_value,
            is_optional,
            is_list,
            default,
        };
        Ok((parameter, variable))
    }

    /// Adds a variable to the procedure.
    fn declare(&mut self, variable: Declaration) -> Parsed<()> {
        let line = variable.line;
        let Some(body) = &mut self.body else {
            return error(line, "A variable is outside of a procedure.");
        };
        if body.locals.len() >= MAX_LOCALS {
            return error(line, "The procedure has too many variables.");
        }
        let at = body.locals.len() as u32;
        let name = variable.name.clone();
        body.locals.push(Rc::new(variable));
        if !name.is_empty() && body.names.insert(name.lower.clone(), at).is_some() {
            return error(line, format!("\"{}\" is declared twice.", name.shown));
        }
        Ok(())
    }
}

fn suffix_type(sign: char) -> Type {
    match sign {
        '%' => Type::Integer,
        '&' => Type::Long,
        '!' => Type::Single,
        '#' => Type::Double,
        '@' => Type::Currency,
        '^' => Type::LongLong,
        _ => Type::String,
    }
}

/// The type that a statement such as DefInt gives.
fn letter_type(word: &str) -> Option<Type> {
    Some(match word.strip_prefix("def")? {
        "bool" => Type::Boolean,
        "byte" => Type::Byte,
        "int" => Type::Integer,
        "lng" => Type::Long,
        "lnglng" | "lngptr" => Type::LongLong,
        "cur" => Type::Currency,
        "sng" => Type::Single,
        "dbl" => Type::Double,
        "dec" => Type::Decimal,
        "date" => Type::Date,
        "str" => Type::String,
        "obj" => Type::Object,
        "var" => Type::Variant,
        _ => return None,
    })
}

/// The length of a text that is declared with one.
fn length(value: &Value) -> Option<u32> {
    let length = match value {
        Value::Integer(n) => i32::from(*n),
        Value::Long(n) => *n,
        _ => return None,
    };
    u32::try_from(length).ok().filter(|n| *n > 0)
}

impl Step {
    /// Sets where a step jumps to.
    fn set_target(&mut self, which: usize, target: usize) {
        use super::ast::{OnError, Resume};
        match self {
            Self::Jump(to)
            | Self::JumpUnless(_, to)
            | Self::JumpIf(_, to)
            | Self::Case(_, _, to)
            | Self::GoSub(to)
            | Self::For { end: to, .. }
            | Self::ForEach { end: to, .. }
            | Self::OnError(OnError::GoTo(to))
            | Self::Resume(Resume::GoTo(to)) => *to = target,
            Self::Choose { targets, .. } => targets[which] = target,
            _ => {}
        }
    }
}
