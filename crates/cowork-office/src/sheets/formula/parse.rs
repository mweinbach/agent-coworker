//! Turns the pieces of a formula into a tree.

use std::sync::Arc;

use super::token::{Reference, SheetPrefix, Tok, Token, tokenize};
use crate::sheets::model::{ErrorKind, Value};

const MAX_DEPTH: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Power,
    Join,
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Value(Value),
    /// An argument left out between two commas.
    Missing,
    Array(Vec<Vec<Value>>),
    Reference(Option<SheetPrefix>, Reference),
    Name(Option<SheetPrefix>, String),
    Table(String, String),
    Negate(Box<Expr>),
    Plus(Box<Expr>),
    Percent(Box<Expr>),
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    /// The area from one reference to another, when an end is computed.
    Range(Box<Expr>, Box<Expr>),
    Intersect(Box<Expr>, Box<Expr>),
    Union(Vec<Expr>),
    /// All cells filled by the array formula in a cell.
    Spill(Box<Expr>),
    /// The one value that lines up with the formula's cell.
    Single(Box<Expr>),
    Call(String, Vec<Expr>),
    /// A call of something that is not a name, such as a LAMBDA.
    Invoke(Box<Expr>, Vec<Expr>),
}

impl Expr {
    /// Whether one of these functions is called anywhere in it.
    pub fn calls(&self, names: &[&str]) -> bool {
        let any = |list: &[Self]| list.iter().any(|e| e.calls(names));
        match self {
            Self::Value(_)
            | Self::Missing
            | Self::Array(_)
            | Self::Reference(..)
            | Self::Name(..)
            | Self::Table(..) => false,
            Self::Negate(a)
            | Self::Plus(a)
            | Self::Percent(a)
            | Self::Spill(a)
            | Self::Single(a) => a.calls(names),
            Self::Binary(_, a, b) | Self::Range(a, b) | Self::Intersect(a, b) => {
                a.calls(names) || b.calls(names)
            }
            Self::Union(list) => any(list),
            Self::Call(name, args) => names.contains(&name.as_str()) || any(args),
            Self::Invoke(function, args) => function.calls(names) || any(args),
        }
    }
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
}

/// Parses a formula without its equals sign.
pub fn parse(formula: &str) -> Result<Expr, String> {
    let mut parser = Parser {
        tokens: tokenize(formula)?,
        at: 0,
        depth: 0,
    };
    let expr = parser.expression(0)?;
    parser.skip_space();
    match parser.tokens.get(parser.at) {
        None => Ok(expr),
        Some(token) => Err(format!(
            "The formula has an unexpected \"{}\" at character {}.",
            &formula[token.span.clone()],
            formula[..token.span.start].chars().count() + 1
        )),
    }
}

fn binary(operator: &str) -> Option<(u8, BinaryOp)> {
    Some(match operator {
        "=" => (1, BinaryOp::Equal),
        "<>" => (1, BinaryOp::NotEqual),
        "<" => (1, BinaryOp::Less),
        "<=" => (1, BinaryOp::LessOrEqual),
        ">" => (1, BinaryOp::Greater),
        ">=" => (1, BinaryOp::GreaterOrEqual),
        "&" => (2, BinaryOp::Join),
        "+" => (3, BinaryOp::Add),
        "-" => (3, BinaryOp::Subtract),
        "*" => (4, BinaryOp::Multiply),
        "/" => (4, BinaryOp::Divide),
        "^" => (5, BinaryOp::Power),
        _ => return None,
    })
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.at).map(|t| &t.tok)
    }

    fn skip_space(&mut self) {
        while self.peek() == Some(&Tok::Space) {
            self.at += 1;
        }
    }

    fn take(&mut self, tok: &Tok) -> bool {
        self.skip_space();
        let found = self.peek() == Some(tok);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, tok: &Tok, name: &str) -> Result<(), String> {
        if self.take(tok) {
            Ok(())
        } else {
            Err(format!("The formula is missing a {name}."))
        }
    }

    fn expression(&mut self, min: u8) -> Result<Expr, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("The formula is nested too deeply.".into());
        }
        let mut left = self.prefixed()?;
        loop {
            self.skip_space();
            let Some(Tok::Operator(operator)) = self.peek() else {
                break;
            };
            let Some((level, op)) = binary(operator).filter(|(level, _)| *level > min) else {
                break;
            };
            self.at += 1;
            let right = self.expression(level)?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        self.depth -= 1;
        Ok(left)
    }

    /// Signs bind tighter than every operator but the percent sign, so -2^2 is 4.
    fn prefixed(&mut self) -> Result<Expr, String> {
        self.skip_space();
        let mut signs = Vec::new();
        while let Some(Tok::Operator(sign @ ("-" | "+" | "@"))) = self.peek() {
            signs.push(*sign);
            if signs.len() > MAX_DEPTH {
                return Err("The formula is nested too deeply.".into());
            }
            self.at += 1;
            self.skip_space();
        }
        let mut expr = self.reference_operators()?;
        for sign in signs.into_iter().rev() {
            let inner = Box::new(expr);
            expr = match sign {
                "-" => Expr::Negate(inner),
                "+" => Expr::Plus(inner),
                _ => Expr::Single(inner),
            };
        }
        loop {
            self.skip_space();
            if self.peek() != Some(&Tok::Operator("%")) {
                return Ok(expr);
            }
            self.at += 1;
            expr = Expr::Percent(Box::new(expr));
        }
    }

    /// Ranges with computed ends, and spaces that mean the overlap of two areas.
    fn reference_operators(&mut self) -> Result<Expr, String> {
        let mut left = self.primary()?;
        loop {
            let before = self.at;
            self.skip_space();
            let spaced = self.at > before;
            match self.peek() {
                Some(Tok::Operator(":")) => {
                    self.at += 1;
                    self.skip_space();
                    let right = self.primary()?;
                    left = Expr::Range(Box::new(left), Box::new(right));
                }
                Some(Tok::Reference(..) | Tok::Name(..) | Tok::Function(_) | Tok::Table(..))
                    if spaced && is_reference(&left) =>
                {
                    let right = self.primary()?;
                    left = Expr::Intersect(Box::new(left), Box::new(right));
                }
                _ => return Ok(left),
            }
        }
    }

    fn primary(&mut self) -> Result<Expr, String> {
        self.skip_space();
        let Some(token) = self.tokens.get(self.at) else {
            return Err("The formula ends too early.".into());
        };
        let tok = token.tok.clone();
        self.at += 1;
        let mut expr = match tok {
            Tok::Number(v) => Expr::Value(Value::Number(v)),
            Tok::Text(text) => Expr::Value(Value::Text(Arc::from(text))),
            Tok::Bool(v) => Expr::Value(Value::Bool(v)),
            Tok::Error(e) => Expr::Value(Value::Error(e)),
            Tok::Reference(sheet, reference) => Expr::Reference(sheet, reference),
            Tok::Name(sheet, name) => Expr::Name(sheet, name),
            Tok::Table(name, columns) => Expr::Table(name, columns),
            Tok::Function(name) => {
                let args = self.arguments()?;
                Expr::Call(name.to_ascii_uppercase(), args)
            }
            Tok::Open => {
                let first = self.expression(0)?;
                let mut parts = vec![first];
                while self.take(&Tok::Comma) {
                    parts.push(self.expression(0)?);
                }
                self.expect(&Tok::Close, "closing parenthesis")?;
                if parts.len() == 1 {
                    parts.remove(0)
                } else {
                    Expr::Union(parts)
                }
            }
            Tok::OpenBrace => self.array()?,
            _ => {
                return Err("The formula is missing a value between two operators.".into());
            }
        };
        loop {
            match self.peek() {
                Some(Tok::Operator("#")) => {
                    self.at += 1;
                    expr = Expr::Spill(Box::new(expr));
                }
                Some(Tok::Open) if matches!(expr, Expr::Call(..) | Expr::Invoke(..)) => {
                    self.at += 1;
                    let args = self.arguments()?;
                    expr = Expr::Invoke(Box::new(expr), args);
                }
                _ => return Ok(expr),
            }
        }
    }

    /// Reads arguments up to and including the closing parenthesis.
    fn arguments(&mut self) -> Result<Vec<Expr>, String> {
        let mut args = Vec::new();
        if self.take(&Tok::Close) {
            return Ok(args);
        }
        loop {
            self.skip_space();
            match self.peek() {
                Some(Tok::Comma | Tok::Close) => args.push(Expr::Missing),
                _ => args.push(self.expression(0)?),
            }
            if args.len() > 255 {
                return Err("A function has more than 255 arguments.".into());
            }
            if self.take(&Tok::Close) {
                return Ok(args);
            }
            self.expect(&Tok::Comma, "comma or closing parenthesis")?;
        }
    }

    fn array(&mut self) -> Result<Expr, String> {
        let mut rows = vec![Vec::new()];
        loop {
            self.skip_space();
            let negative = self.take(&Tok::Operator("-"));
            self.take(&Tok::Operator("+"));
            self.skip_space();
            let value = match self.peek() {
                Some(Tok::Number(v)) => Value::Number(if negative { -v } else { *v }),
                Some(Tok::Text(text)) => Value::text(text),
                Some(Tok::Bool(v)) => Value::Bool(*v),
                Some(Tok::Error(e)) => Value::Error(*e),
                _ => return Err("An array in braces can only hold plain values.".into()),
            };
            self.at += 1;
            rows.last_mut().expect("never empty").push(value);
            if self.take(&Tok::CloseBrace) {
                break;
            }
            if self.take(&Tok::Semicolon) {
                rows.push(Vec::new());
            } else {
                self.expect(&Tok::Comma, "closing brace")?;
            }
        }
        let width = rows[0].len();
        if rows.iter().any(|row| row.len() != width) {
            return Err("The rows of an array in braces have different lengths.".into());
        }
        Ok(Expr::Array(rows))
    }
}

fn is_reference(expr: &Expr) -> bool {
    match expr {
        Expr::Reference(..)
        | Expr::Name(..)
        | Expr::Table(..)
        | Expr::Range(..)
        | Expr::Intersect(..)
        | Expr::Union(_)
        | Expr::Value(Value::Error(ErrorKind::Ref)) => true,
        Expr::Call(name, _) => {
            matches!(
                name.as_str(),
                "INDEX" | "OFFSET" | "INDIRECT" | "CHOOSE" | "IF"
            )
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_what_is_wrong() {
        for (formula, part) in [
            ("SUM(A1", "missing a comma or closing parenthesis"),
            ("1+", "ends too early"),
            ("A1 5", "unexpected \"5\" at character 4"),
            ("{1,2;3}", "different lengths"),
            ("\"abc", "closing quote"),
            ("(1", "closing parenthesis"),
            ("1+*2", "between two operators"),
        ] {
            let err = parse(formula).unwrap_err();
            assert!(err.contains(part), "{formula}: {err}");
        }
        let deep = format!("{}1{}", "(".repeat(5000), ")".repeat(5000));
        assert!(parse(&deep).is_err());
    }

    #[test]
    fn spaces_only_intersect_between_references() {
        assert!(matches!(parse("A1:B2 B2:C3").unwrap(), Expr::Intersect(..)));
        assert!(matches!(parse(" A1 + 2 ").unwrap(), Expr::Binary(..)));
        assert!(matches!(parse("A1:INDEX(B:B,3)").unwrap(), Expr::Range(..)));
        assert!(matches!(parse("SUM((A1,B2))").unwrap(), Expr::Call(..)));
    }
}
