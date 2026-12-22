//! Splits the text of a module into words, and leaves out what #If leaves out.

use std::collections::HashMap;
use std::rc::Rc;

use super::dates;
use super::value::Value;

/// A name, in lower case for comparing and as it is written for messages.
#[derive(Debug, Clone)]
pub struct Name {
    pub lower: Rc<str>,
    pub shown: Rc<str>,
}

impl Name {
    pub fn new(shown: &str) -> Self {
        let lower = shown.to_lowercase();
        let shown: Rc<str> = shown.into();
        Self {
            lower: if lower == *shown {
                shown.clone()
            } else {
                lower.into()
            },
            shown,
        }
    }
}

impl std::ops::Deref for Name {
    type Target = str;

    fn deref(&self) -> &str {
        &self.lower
    }
}

#[derive(Debug, Clone)]
pub enum Kind {
    /// A name or keyword, with the sign that gives its type, as in `count%`.
    Word(Name, Option<char>),
    /// A name in brackets, which is never a keyword.
    Bracketed(String),
    Constant(Value),
    Sign(&'static str),
    /// The end of a line, or a colon.
    End(bool),
}

#[derive(Debug, Clone)]
pub struct Token {
    pub kind: Kind,
    pub line: u32,
    /// Whether a space comes before it. `f (x)` and `f(x)` are different calls.
    pub is_spaced: bool,
}

/// What is wrong in the text of a module, and in which line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub line: u32,
    pub text: String,
}

pub fn error<T>(line: u32, text: impl Into<String>) -> Result<T, SyntaxError> {
    Err(SyntaxError {
        line,
        text: text.into(),
    })
}

const SIGNS: [&str; 24] = [
    ":=", "<>", "><", "<=", "=<", ">=", "=>", "(", ")", ",", ".", "!", "&", "+", "-", "*", "/",
    "\\", "^", "=", "<", ">", ";", "#",
];

/// The words of a module.
pub fn tokens(source: &str) -> Result<Vec<Token>, SyntaxError> {
    let mut out = Vec::new();
    let mut lines = active_lines(source)?.into_iter();
    while let Some((number, line)) = lines.next() {
        let mut number = number;
        let mut line = line;
        let mut is_first = true;
        loop {
            let (text, goes_on) = match continued(line) {
                Some(text) => (text, true),
                None => (line, false),
            };
            let is_comment = line_tokens(text, number, is_first, &mut out)?;
            is_first = false;
            if !goes_on {
                break;
            }
            match lines.next() {
                Some((next, _)) if is_comment => {
                    // A comment that goes on takes the next line with it.
                    number = next;
                    line = "'";
                }
                Some(next) => (number, line) = next,
                None => break,
            }
        }
        out.push(Token {
            kind: Kind::End(false),
            line: number,
            is_spaced: false,
        });
    }
    Ok(out)
}

fn continued(line: &str) -> Option<&str> {
    let text = line.trim_end().strip_suffix('_')?;
    text.ends_with([' ', '\t']).then_some(text)
}

/// Adds the words of one line. Tells whether it ends in a comment.
fn line_tokens(
    text: &str,
    line: u32,
    is_first: bool,
    out: &mut Vec<Token>,
) -> Result<bool, SyntaxError> {
    let mut rest = text;
    let mut starts_statement = is_first;
    loop {
        let trimmed = rest.trim_start_matches([' ', '\t', '\u{a0}', '\u{c}', '\r']);
        let is_spaced = trimmed.len() < rest.len() || rest.len() == text.len();
        rest = trimmed;
        let Some(first) = rest.chars().next() else {
            return Ok(false);
        };
        if first == '\'' {
            return Ok(true);
        }
        let mut chars = rest.chars();
        let kind = if first == '"' {
            let mut content = String::new();
            chars.next();
            loop {
                match chars.next() {
                    None => return error(line, "A text has no closing quotation mark."),
                    Some('"') if chars.clone().next() == Some('"') => {
                        chars.next();
                        content.push('"');
                    }
                    Some('"') => break,
                    Some(c) => content.push(c),
                }
            }
            rest = chars.as_str();
            Kind::Constant(Value::text(content))
        } else if first == '[' {
            let Some((name, after)) = rest[1..].split_once(']') else {
                return error(line, "A name in brackets has no closing bracket.");
            };
            rest = after;
            Kind::Bracketed(name.to_owned())
        } else if first == ':' && !rest.starts_with(":=") {
            rest = &rest[1..];
            starts_statement = true;
            out.push(Token {
                kind: Kind::End(true),
                line,
                is_spaced,
            });
            continue;
        } else if first.is_alphabetic() || first == '_' {
            let end = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            let word = &rest[..end];
            rest = &rest[end..];
            if starts_statement && word.eq_ignore_ascii_case("rem") {
                return Ok(true);
            }
            let next = rest.chars().nth(1);
            let suffix = rest.chars().next().filter(|c| match c {
                '%' | '$' | '#' | '@' => true,
                '&' => !next.is_some_and(|n| n.is_alphanumeric() || n == '"' || n == '_'),
                '!' => !next.is_some_and(|n| n.is_alphabetic() || n == '[' || n == '_'),
                _ => false,
            });
            if suffix.is_some() {
                rest = &rest[1..];
            }
            Kind::Word(Name::new(word), suffix)
        } else if let Some((value, after)) = number(rest, line)? {
            rest = after;
            Kind::Constant(value)
        } else if let Some((date, after)) = rest
            .strip_prefix('#')
            .and_then(|r| r.split_once('#'))
            .and_then(|(date, after)| Some((dates::parse(date)?, after)))
        {
            rest = after;
            Kind::Constant(Value::Date(date))
        } else if let Some(sign) = SIGNS.iter().find(|s| rest.starts_with(**s)) {
            rest = &rest[sign.len()..];
            Kind::Sign(match *sign {
                "><" => "<>",
                "=<" => "<=",
                "=>" => ">=",
                sign => sign,
            })
        } else {
            return error(line, format!("\"{first}\" cannot be used here."));
        };
        starts_statement = false;
        out.push(Token {
            kind,
            line,
            is_spaced,
        });
    }
}

fn number(text: &str, line: u32) -> Result<Option<(Value, &str)>, SyntaxError> {
    let too_large = || SyntaxError {
        line,
        text: "A number is too large.".into(),
    };
    for (prefix, radix) in [("&h", 16), ("&o", 8)] {
        let Some(digits) = text
            .get(..2)
            .filter(|p| p.eq_ignore_ascii_case(prefix))
            .map(|_| &text[2..])
        else {
            continue;
        };
        let end = digits
            .find(|c: char| !c.is_digit(radix))
            .unwrap_or(digits.len());
        if end == 0 {
            return Ok(None);
        }
        let v = u64::from_str_radix(&digits[..end], radix).map_err(|_| too_large())?;
        let rest = &digits[end..];
        if let Some(rest) = rest.strip_prefix('&') {
            let v = u32::try_from(v).map_err(|_| too_large())?;
            return Ok(Some((Value::Long(v as i32), rest)));
        }
        let rest = rest.strip_prefix(['%', '^']).unwrap_or(rest);
        // The highest bit is the sign, also for short numbers.
        let value = if let Ok(v) = u16::try_from(v) {
            Value::Integer(v as i16)
        } else if let Ok(v) = u32::try_from(v) {
            Value::Long(v as i32)
        } else {
            Value::LongLong(v as i64)
        };
        return Ok(Some((value, rest)));
    }
    let digits = |t: &str| t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let mut end = digits(text);
    let mut is_whole = true;
    if text[end..].starts_with('.') {
        let more = digits(&text[end + 1..]);
        if end == 0 && more == 0 {
            return Ok(None);
        }
        is_whole = false;
        end += 1 + more;
    }
    if end == 0 {
        return Ok(None);
    }
    if text[end..].starts_with(['e', 'E', 'd', 'D']) {
        let after = &text[end + 1..];
        let sign = usize::from(after.starts_with(['+', '-']));
        let more = digits(&after[sign..]);
        if more > 0 {
            is_whole = false;
            end += 1 + sign + more;
        }
    }
    let rest = &text[end..];
    let v: f64 = text[..end]
        .replace(['d', 'D'], "e")
        .parse()
        .map_err(|_| too_large())?;
    if !v.is_finite() {
        return Err(too_large());
    }
    let whole = text[..end].parse::<i64>().ok().filter(|_| is_whole);
    let long = whole.and_then(|v| i32::try_from(v).ok());
    let suffix = rest.chars().next();
    let value = match (suffix, long) {
        (Some('%'), Some(v)) if i16::try_from(v).is_ok() => Value::Integer(v as i16),
        (Some('&'), Some(v)) => Value::Long(v),
        (Some('!'), _) => Value::Single(v as f32),
        (Some('#'), _) => Value::Double(v),
        (Some('@'), _) if v.abs() < 9e14 => Value::Currency((v * 10_000.0).round() as i64),
        (Some('^'), _) if rest.len() == 1 && whole.is_some() => Value::LongLong(whole.unwrap_or(0)),
        (_, Some(v)) => {
            let value = i16::try_from(v).map_or(Value::Long(v), Value::Integer);
            return Ok(Some((value, rest)));
        }
        _ => return Ok(Some((Value::Double(v), rest))),
    };
    Ok(Some((value, &rest[1..])))
}

/// The lines that #If keeps, counted from 1.
fn active_lines(source: &str) -> Result<Vec<(u32, &str)>, SyntaxError> {
    // A block is active, or was active before, or none of it was active yet.
    #[derive(PartialEq)]
    enum Part {
        Active,
        Done,
        Waiting,
        /// Inside a part that is left out.
        Outside,
    }
    let mut constants: HashMap<String, f64> = [
        ("vba6", -1.0),
        ("vba7", -1.0),
        ("win32", -1.0),
        ("win64", -1.0),
    ]
    .map(|(name, v)| (name.to_owned(), v))
    .into();
    let mut blocks: Vec<Part> = Vec::new();
    let mut out = Vec::new();
    for (i, text) in source.lines().enumerate() {
        let line = i as u32 + 1;
        let is_active = blocks.last().is_none_or(|b| *b == Part::Active);
        let lower = text.trim().to_lowercase();
        let Some(directive) = lower.strip_prefix('#').map(str::trim_start) else {
            if is_active {
                out.push((line, text));
            }
            continue;
        };
        let condition = |text: &str| {
            let text = text.split('\'').next().unwrap_or_default().trim();
            let text = text.strip_suffix("then").unwrap_or(text);
            condition(text, &constants).ok_or(SyntaxError {
                line,
                text: "This #If condition cannot be read.".into(),
            })
        };
        if let Some(text) = directive.strip_prefix("if ") {
            blocks.push(if !is_active {
                Part::Outside
            } else if condition(text)? != 0.0 {
                Part::Active
            } else {
                Part::Waiting
            });
        } else if let Some(text) = directive.strip_prefix("elseif ") {
            match blocks.last_mut() {
                Some(b) if *b == Part::Active => *b = Part::Done,
                Some(b) if *b == Part::Waiting && condition(text)? != 0.0 => *b = Part::Active,
                Some(_) => {}
                None => return error(line, "#ElseIf without #If."),
            }
        } else if directive.starts_with("else") {
            match blocks.last_mut() {
                Some(b) if *b == Part::Active => *b = Part::Done,
                Some(b) if *b == Part::Waiting => *b = Part::Active,
                Some(_) => {}
                None => return error(line, "#Else without #If."),
            }
        } else if directive.starts_with("end if") {
            if blocks.pop().is_none() {
                return error(line, "#End If without #If.");
            }
        } else if let Some((name, value)) = directive
            .strip_prefix("const ")
            .and_then(|t| t.split_once('='))
        {
            if is_active {
                let value = condition(value)?;
                constants.insert(name.trim().to_owned(), value);
            }
        } else if is_active {
            // Such as a line that goes on with a number for a file.
            out.push((line, text));
        }
        if blocks.len() > 100 {
            return error(line, "Too many #If blocks are inside each other.");
        }
    }
    Ok(out)
}

/// The value of an #If condition: names and numbers with Not, And, Or, and comparisons.
fn condition(text: &str, constants: &HashMap<String, f64>) -> Option<f64> {
    fn parts<'a>(text: &'a str, word: &str) -> Option<(&'a str, &'a str)> {
        text.rfind(word)
            .map(|at| (&text[..at], &text[at + word.len()..]))
    }
    let text = text.trim();
    if text.len() > 500 {
        return None;
    }
    let truth = |v: bool| if v { -1.0 } else { 0.0 };
    let value = |text: &str| condition(text, constants);
    if let Some((a, b)) = parts(text, " or ") {
        return Some(truth((value(a)? != 0.0) | (value(b)? != 0.0)));
    }
    if let Some((a, b)) = parts(text, " and ") {
        return Some(truth((value(a)? != 0.0) & (value(b)? != 0.0)));
    }
    if let Some(a) = text.strip_prefix("not ") {
        return Some(truth(value(a)? == 0.0));
    }
    for (sign, test) in [
        (">=", (|a, b| a >= b) as fn(f64, f64) -> bool),
        ("<=", |a, b| a <= b),
        ("<>", |a, b| a != b),
        ("=", |a, b| a == b),
        (">", |a, b| a > b),
        ("<", |a, b| a < b),
    ] {
        if let Some((a, b)) = text.split_once(sign) {
            return Some(truth(test(value(a)?, value(b)?)));
        }
    }
    let inner = text.strip_prefix('(').and_then(|t| t.strip_suffix(')'));
    if let Some(inner) = inner {
        return value(inner);
    }
    match text {
        "true" => Some(-1.0),
        "false" => Some(0.0),
        _ if text.starts_with(|c: char| c.is_ascii_digit() || c == '-') => text.parse().ok(),
        // A name that is not known counts as zero.
        _ if text.chars().all(|c| c.is_alphanumeric() || c == '_') && !text.is_empty() => {
            Some(constants.get(text).copied().unwrap_or(0.0))
        }
        _ => None,
    }
}
