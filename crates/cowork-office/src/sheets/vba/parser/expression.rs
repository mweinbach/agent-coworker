//! Reads expressions.

use std::cell::Cell;

use super::super::ast::{Argument, Binding, Expr};
use super::super::convert::Operator;
use super::super::lexer::{Kind, Name};
use super::super::value::Value;
use super::{Block, Parsed, Parser};

/// Expressions and conditions inside each other.
const MAX_DEPTH: u32 = 150;
/// Operators and calls in one statement, which can make a tree as deep as there are of them.
const MAX_OPERATORS: u32 = 5_000;

const NOT: u8 = 6;
const NEGATE: u8 = 13;

impl Parser {
    pub(super) fn expression(&mut self) -> Parsed<Expr> {
        self.binary(0)
    }

    /// Goes one level deeper into the text.
    pub(super) fn enter(&mut self) -> Parsed<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.fail("Too many expressions or conditions are inside each other.");
        }
        Ok(())
    }

    /// Reads operators that bind at least this strongly.
    fn binary(&mut self, least: u8) -> Parsed<Expr> {
        self.enter()?;
        let mut left = if self.eat("not") {
            Expr::Not(Box::new(self.binary(NOT)?))
        } else if self.eat_sign("-") {
            Expr::Negate(Box::new(self.binary(NEGATE)?))
        } else if self.eat_sign("+") {
            self.binary(NEGATE)?
        } else {
            self.operand(false)?
        };
        while let Some((operator, power)) = self.operator().filter(|o| o.1 >= least) {
            self.at += 1;
            self.operators += 1;
            if self.operators > MAX_OPERATORS {
                return self.fail("The expression is too long.");
            }
            let right = self.binary(power + 1)?;
            left = Expr::Binary(operator, Box::new(left), Box::new(right));
        }
        self.depth -= 1;
        Ok(left)
    }

    fn operator(&self) -> Option<(Operator, u8)> {
        Some(match &self.peek()?.kind {
            Kind::Word(name, None) => match &*name.lower {
                "imp" => (Operator::Implies, 1),
                "eqv" => (Operator::Equivalent, 2),
                "xor" => (Operator::Xor, 3),
                "or" => (Operator::Or, 4),
                "and" => (Operator::And, 5),
                "is" => (Operator::Is, 7),
                "like" => (Operator::Like, 7),
                "mod" => (Operator::Modulo, 10),
                _ => return None,
            },
            Kind::Sign(sign) => match *sign {
                "&" => (Operator::Join, 8),
                "+" => (Operator::Add, 9),
                "-" => (Operator::Subtract, 9),
                "\\" => (Operator::WholeDivide, 11),
                "*" => (Operator::Multiply, 12),
                "/" => (Operator::Divide, 12),
                "^" => (Operator::Power, 14),
                sign => (comparison(sign)?, 7),
            },
            _ => return None,
        })
    }

    /// A value with everything that is asked of it: members, items, and arguments.
    ///
    /// At the start of a statement, a parenthesis after a space starts the first argument.
    pub(super) fn operand(&mut self, starts_statement: bool) -> Parsed<Expr> {
        let mut left = self.start()?;
        loop {
            let Some(token) = self.peek().cloned() else {
                return Ok(left);
            };
            let before = self.tokens[self.at - 1].line;
            // A dot after a space belongs to a With block, unless the line goes on.
            let is_joined = !token.is_spaced || token.line != before;
            self.operators += 1;
            if self.operators > MAX_OPERATORS {
                return self.fail("The expression is too long.");
            }
            left = match token.kind {
                Kind::Sign("(") if !token.is_spaced || !starts_statement => {
                    self.at += 1;
                    let arguments = self.arguments(true)?;
                    self.expect_sign(")")?;
                    Expr::Call(Box::new(left), arguments)
                }
                Kind::Sign(".") if is_joined => {
                    self.at += 1;
                    // `sheet.[A1]` is short for `sheet.Evaluate("A1")`.
                    if let Some(Kind::Bracketed(text)) = self.peek().map(|t| &t.kind) {
                        let text = Expr::Constant(Value::text(&**text));
                        self.at += 1;
                        let evaluate = Expr::Member(Box::new(left), Name::new("Evaluate"));
                        Expr::Call(
                            Box::new(evaluate),
                            vec![Argument {
                                name: None,
                                value: Some(text),
                            }],
                        )
                    } else {
                        Expr::Member(Box::new(left), self.name()?.0)
                    }
                }
                Kind::Sign("!") if is_joined => {
                    self.at += 1;
                    Expr::Item(Box::new(left), self.name()?.0)
                }
                _ => return Ok(left),
            };
        }
    }

    fn start(&mut self) -> Parsed<Expr> {
        let Some(token) = self.peek().cloned() else {
            return self.unexpected("A value");
        };
        self.at += 1;
        Ok(match token.kind {
            Kind::Constant(value) => Expr::Constant(value),
            Kind::Bracketed(text) => Expr::Evaluate(text),
            Kind::Sign("(") => {
                let inner = self.expression()?;
                self.expect_sign(")")?;
                Expr::Group(Box::new(inner))
            }
            Kind::Sign(sign @ ("." | "!")) => {
                let Some(slot) = self.with_slot() else {
                    self.at -= 1;
                    return self
                        .fail("A name starts with a dot, but there is no With block around it.");
                };
                let name = self.name()?.0;
                let object = Box::new(Expr::With(slot));
                if sign == "." {
                    Expr::Member(object, name)
                } else {
                    Expr::Item(object, name)
                }
            }
            Kind::Word(name, suffix) => {
                match (&*name.lower, suffix) {
                    ("true", None) => return Ok(Expr::Constant(Value::Bool(true))),
                    ("false", None) => return Ok(Expr::Constant(Value::Bool(false))),
                    ("nothing", None) => return Ok(Expr::Constant(Value::Nothing)),
                    ("empty", None) => return Ok(Expr::Constant(Value::Empty)),
                    ("null", None) => return Ok(Expr::Constant(Value::Null)),
                    ("me", None) => return Ok(Expr::Me),
                    ("new", None) => return Ok(Expr::New(self.class_name()?)),
                    ("addressof", None) => {
                        // The name of the procedure is not one of its calls.
                        let name = Expr::Name(name, Cell::new(Binding::Unknown));
                        self.class_name()?;
                        return Ok(Expr::Call(Box::new(name), Vec::new()));
                    }
                    ("typeof", None) => {
                        self.enter()?;
                        let value = self.operand(false)?;
                        self.depth -= 1;
                        self.expect("is")?;
                        return Ok(Expr::TypeOf(Box::new(value), self.class_name()?));
                    }
                    (
                        "then" | "to" | "and" | "or" | "xor" | "mod" | "is" | "like" | "step"
                        | "else",
                        None,
                    ) => {
                        self.at -= 1;
                        return self.unexpected("A value");
                    }
                    _ => {}
                }
                Expr::Name(name, Cell::new(Binding::Unknown))
            }
            Kind::Sign(_) | Kind::End(_) => {
                self.at -= 1;
                return self.unexpected("A value");
            }
        })
    }

    fn class_name(&mut self) -> Parsed<Name> {
        let mut name = self.name()?.0;
        while self.eat_sign(".") {
            name = self.name()?.0;
        }
        Ok(name)
    }

    pub(super) fn with_slot(&self) -> Option<u32> {
        let blocks = &self.body.as_ref()?.blocks;
        blocks.iter().rev().find_map(|block| match block {
            Block::With { slot, .. } => Some(*slot),
            _ => None,
        })
    }

    /// Arguments up to the closing parenthesis or the end of the statement.
    pub(super) fn arguments(&mut self, in_parentheses: bool) -> Parsed<Vec<Argument>> {
        let mut out = Vec::new();
        loop {
            let is_last = if in_parentheses {
                self.is_sign(")")
            } else {
                self.is_end() || self.is_word("else")
            };
            if is_last {
                // `f(1, )` leaves the last argument out, and `f()` has none.
                if !out.is_empty() {
                    out.push(Argument {
                        name: None,
                        value: None,
                    });
                }
                return Ok(out);
            }
            if self.is_sign(",") {
                out.push(Argument {
                    name: None,
                    value: None,
                });
            } else {
                let name = if self.is_sign_at(1, ":=") {
                    let name: Name = self.name()?.0;
                    self.at += 1;
                    Some(name)
                } else {
                    None
                };
                let is_value = self.eat("byval");
                self.eat_sign("#");
                let mut value = self.expression()?;
                if is_value {
                    value = Expr::Group(Box::new(value));
                }
                out.push(Argument {
                    name,
                    value: Some(value),
                });
            }
            if !self.eat_sign(",") {
                return Ok(out);
            }
        }
    }
}

pub(super) fn comparison(sign: &str) -> Option<Operator> {
    Some(match sign {
        "=" => Operator::Equal,
        "<>" => Operator::NotEqual,
        "<" => Operator::Less,
        "<=" => Operator::LessOrEqual,
        ">" => Operator::Greater,
        ">=" => Operator::GreaterOrEqual,
        _ => return None,
    })
}
