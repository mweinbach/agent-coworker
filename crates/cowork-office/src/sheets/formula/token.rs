//! Splits a formula into pieces that remember their place, so references can be changed without
//! touching the rest of the text.

use std::ops::Range;

use crate::sheets::model::{Area, ErrorKind, MAX_COLS, MAX_ROWS, col_name, parse_col, parse_row};

/// Excel's limit for the text of one formula.
pub const MAX_FORMULA_CHARS: usize = 8192;

/// One end of a reference. A whole column has no row, and a whole row has no column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Corner {
    pub row: Option<u32>,
    pub col: Option<u32>,
    pub row_fixed: bool,
    pub col_fixed: bool,
}

/// A cell or area as written, with its dollar signs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reference {
    pub first: Corner,
    pub last: Option<Corner>,
}

impl Reference {
    pub fn area(self) -> Area {
        let last = self.last.unwrap_or(self.first);
        Area::new(
            (self.first.row.unwrap_or(0), self.first.col.unwrap_or(0)),
            (
                last.row.unwrap_or(MAX_ROWS - 1),
                last.col.unwrap_or(MAX_COLS - 1),
            ),
        )
    }

    pub fn is_whole_columns(self) -> bool {
        self.first.row.is_none()
    }

    pub fn is_whole_rows(self) -> bool {
        self.first.col.is_none()
    }
}

impl std::fmt::Display for Corner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(col) = self.col {
            let dollar = if self.col_fixed { "$" } else { "" };
            write!(f, "{dollar}{}", col_name(col))?;
        }
        if let Some(row) = self.row {
            let dollar = if self.row_fixed { "$" } else { "" };
            write!(f, "{dollar}{}", row + 1)?;
        }
        Ok(())
    }
}

impl std::fmt::Display for Reference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.first.fmt(f)?;
        match self.last {
            Some(last) => write!(f, ":{last}"),
            None => Ok(()),
        }
    }
}

/// The sheet named before an exclamation mark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetPrefix {
    pub name: String,
    /// The second name of a reference across several sheets, such as `Jan:Dec!A1`.
    pub last: Option<String>,
    /// Whether the reference is to another file.
    pub external: bool,
}

impl SheetPrefix {
    pub fn is(&self, name: &str) -> bool {
        !self.external && self.last.is_none() && same_name(&self.name, name)
    }
}

pub fn same_name(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Space,
    Number(f64),
    Text(String),
    Bool(bool),
    Error(ErrorKind),
    Reference(Option<SheetPrefix>, Reference),
    /// A defined name, or a variable of LET and LAMBDA.
    Name(Option<SheetPrefix>, String),
    /// A function name. Its opening parenthesis is part of the token.
    Function(String),
    /// A table name and what follows it in brackets.
    Table(String, String),
    Operator(&'static str),
    Open,
    Close,
    Comma,
    Semicolon,
    OpenBrace,
    CloseBrace,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub span: Range<usize>,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '\\' | '?' | '$')
}

fn word_end(text: &str, start: usize) -> usize {
    text[start..]
        .find(|c| !is_word(c))
        .map_or(text.len(), |n| start + n)
}

/// The end of a bracketed part that starts at `start`. A single quote escapes the next character.
pub fn brackets_end(text: &str, start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut chars = text[start..].char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\'' => {
                chars.next();
            }
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(start + i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// The end of a quoted part that starts at `start`, and its content without doubled quotes.
fn quoted(text: &str, start: usize, quote: char) -> Option<(usize, String)> {
    let mut content = String::new();
    let mut chars = text[start + 1..].char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c != quote {
            content.push(c);
        } else if chars.peek().is_some_and(|next| next.1 == quote) {
            chars.next();
            content.push(quote);
        } else {
            return Some((start + 1 + i + 1, content));
        }
    }
    None
}

fn parse_corner(word: &str) -> Option<Corner> {
    let col_fixed = word.starts_with('$');
    let rest = word.strip_prefix('$').unwrap_or(word);
    let letters = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
    let (letters, digits) = rest.split_at(letters);
    if letters.is_empty() {
        // The dollar sign before a lone number belongs to the row.
        return Some(Corner {
            row: Some(parse_row(digits)?),
            col: None,
            row_fixed: col_fixed,
            col_fixed: false,
        });
    }
    let row_fixed = digits.starts_with('$');
    let digits = digits.strip_prefix('$').unwrap_or(digits);
    let col = parse_col(letters)?;
    if digits.is_empty() {
        return (!row_fixed).then_some(Corner {
            row: None,
            col: Some(col),
            row_fixed: false,
            col_fixed,
        });
    }
    if digits.starts_with('0') {
        return None;
    }
    Some(Corner {
        row: Some(parse_row(digits)?),
        col: Some(col),
        row_fixed,
        col_fixed,
    })
}

/// Reads a reference that starts at `start`, and returns it with its end.
fn reference_at(text: &str, start: usize) -> Option<(Reference, usize)> {
    let end = word_end(text, start);
    let first = parse_corner(&text[start..end])?;
    let is_cell = first.row.is_some() && first.col.is_some();
    if text[end..].starts_with(':') {
        let last_end = word_end(text, end + 1);
        if let Some(last) = parse_corner(&text[end + 1..last_end])
            && last.row.is_some() == first.row.is_some()
            && last.col.is_some() == first.col.is_some()
            && !text[last_end..].starts_with(['(', '!', '['])
        {
            let last = Some(last);
            return Some((Reference { first, last }, last_end));
        }
    }
    (is_cell && !text[end..].starts_with(['(', '!', '[']))
        .then_some((Reference { first, last: None }, end))
}

fn split_prefix(raw: &str) -> SheetPrefix {
    let external = raw.contains('[');
    let sheets = raw.rsplit(']').next().unwrap_or(raw);
    match sheets.split_once(':') {
        Some((first, last)) => SheetPrefix {
            name: first.to_owned(),
            last: Some(last.to_owned()),
            external,
        },
        None => SheetPrefix {
            name: sheets.to_owned(),
            last: None,
            external,
        },
    }
}

/// Reads a sheet name with its exclamation mark, and returns the end.
fn prefix_at(text: &str, start: usize) -> Option<(SheetPrefix, usize)> {
    if text[start..].starts_with('\'') {
        let (end, content) = quoted(text, start, '\'')?;
        return text[end..]
            .starts_with('!')
            .then(|| (split_prefix(&content), end + 1));
    }
    let mut end = start;
    if text[start..].starts_with('[') {
        end = brackets_end(text, start)?;
    }
    end = word_end(text, end);
    if text[end..].starts_with(':') {
        let second = word_end(text, end + 1);
        if text[second..].starts_with('!') {
            end = second;
        }
    }
    (end > start && text[end..].starts_with('!'))
        .then(|| (split_prefix(&text[start..end]), end + 1))
}

fn number_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let digits = |mut i: usize| {
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let mut end = digits(start);
    if bytes.get(end) == Some(&b'.') {
        end = digits(end + 1);
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent = digits(end + 1 + sign);
        if exponent > end + 1 + sign {
            end = exponent;
        }
    }
    end
}

/// Splits a formula without its equals sign.
pub fn tokenize(text: &str) -> Result<Vec<Token>, String> {
    if text.chars().count() > MAX_FORMULA_CHARS {
        return Err(format!(
            "The formula is longer than {MAX_FORMULA_CHARS} characters."
        ));
    }
    let mut tokens = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let (tok, end) = token_at(text, at, c)?;
        tokens.push(Token { tok, span: at..end });
        at = end;
    }
    Ok(tokens)
}

fn token_at(text: &str, at: usize, c: char) -> Result<(Tok, usize), String> {
    let rest = &text[at..];
    let single = |tok| Ok((tok, at + 1));
    match c {
        c if c.is_whitespace() => {
            let end = rest.find(|c: char| !c.is_whitespace());
            return Ok((Tok::Space, end.map_or(text.len(), |n| at + n)));
        }
        '"' => {
            return quoted(text, at, '"')
                .map(|(end, content)| (Tok::Text(content), end))
                .ok_or_else(|| "The formula has text without a closing quote.".to_owned());
        }
        '(' => return single(Tok::Open),
        ')' => return single(Tok::Close),
        ',' => return single(Tok::Comma),
        ';' => return single(Tok::Semicolon),
        '{' => return single(Tok::OpenBrace),
        '}' => return single(Tok::CloseBrace),
        '#' => {
            return match ErrorKind::at_start_of(rest) {
                Some(error) => Ok((Tok::Error(error), at + error.as_str().len())),
                None => single(Tok::Operator("#")),
            };
        }
        _ => {}
    }
    for operator in [
        "<=", ">=", "<>", "+", "-", "*", "/", "^", "&", "=", "<", ">", "%", ":", "@",
    ] {
        if rest.starts_with(operator) {
            return Ok((Tok::Operator(operator), at + operator.len()));
        }
    }

    if c == '\'' || c == '[' || is_word(c) {
        if let Some((prefix, end)) = prefix_at(text, at) {
            let after = &text[end..];
            if let Some(error) = ErrorKind::at_start_of(after) {
                return Ok((Tok::Error(error), end + error.as_str().len()));
            }
            if let Some((reference, end)) = reference_at(text, end) {
                return Ok((Tok::Reference(Some(prefix), reference), end));
            }
            let name_end = word_end(text, end);
            if name_end > end && !text[name_end..].starts_with('(') {
                let name = text[end..name_end].to_owned();
                return Ok((Tok::Name(Some(prefix), name), name_end));
            }
            return Err(format!("\"{}\" is not a reference.", &text[at..name_end]));
        }
        if c == '[' {
            // Inside a table, its own columns are written without its name.
            let end = brackets_end(text, at).ok_or("The formula has an open bracket.")?;
            return Ok((Tok::Table(String::new(), text[at..end].to_owned()), end));
        }
    }
    if let Some((reference, end)) = reference_at(text, at) {
        return Ok((Tok::Reference(None, reference), end));
    }
    if c.is_ascii_digit() || (c == '.' && rest[1..].starts_with(|c: char| c.is_ascii_digit())) {
        let end = number_end(text, at);
        let value = text[at..end]
            .parse()
            .map_err(|_| format!("\"{}\" is not a number.", &text[at..end]))?;
        return Ok((Tok::Number(value), end));
    }
    if is_word(c) {
        let end = word_end(text, at);
        let word = &text[at..end];
        if text[end..].starts_with('(') {
            return Ok((Tok::Function(word.to_owned()), end + 1));
        }
        if text[end..].starts_with('[') {
            let close = brackets_end(text, end).ok_or("The formula has an open bracket.")?;
            let columns = text[end..close].to_owned();
            return Ok((Tok::Table(word.to_owned(), columns), close));
        }
        return Ok((
            match word {
                w if w.eq_ignore_ascii_case("true") => Tok::Bool(true),
                w if w.eq_ignore_ascii_case("false") => Tok::Bool(false),
                w => Tok::Name(None, w.to_owned()),
            },
            end,
        ));
    }
    Err(format!("The formula has an unexpected \"{c}\"."))
}
