//! The RegExp of VBScript. Its patterns are translated for a matcher that takes about the same time
//! for every pattern, so a bad one cannot hang the macro. That matcher cannot look back or ahead.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::rc::Rc;

use regex::{Captures, Regex, RegexBuilder};

use super::super::convert::{to_bool, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::{Value, check_memory};

/// Memory that one pattern may use.
const MAX_PATTERN_BYTES: usize = 4 << 20;
/// Bytes of a text for each step that is counted.
const BYTES_PER_STEP: usize = 64;

#[derive(Debug, Default)]
pub struct Pattern {
    text: String,
    finds_all: bool,
    ignores_case: bool,
    has_lines: bool,
    /// The pattern in the form of the matcher, once it was used.
    ready: Option<Regex>,
}

/// One place where a pattern fits.
#[derive(Debug)]
pub struct Found {
    pub text: Value,
    /// In letters, counted from zero.
    pub start: usize,
    pub length: usize,
    /// What the parentheses found. Those that found nothing are Empty.
    pub parts: Vec<Value>,
}

impl Pattern {
    pub fn put(&mut self, name: &str, value: &Value) -> Res<()> {
        match name {
            "pattern" => self.text = to_text(value)?.to_string(),
            "global" => self.finds_all = to_bool(value)?,
            "ignorecase" => self.ignores_case = to_bool(value)?,
            "multiline" => self.has_lines = to_bool(value)?,
            _ => return Err(Fault::new(438)),
        }
        self.ready = None;
        Ok(())
    }

    fn matcher(&mut self) -> Res<Regex> {
        if let Some(ready) = &self.ready {
            return Ok(ready.clone());
        }
        let ready = RegexBuilder::new(&translate(&self.text)?)
            .case_insensitive(self.ignores_case)
            .multi_line(self.has_lines)
            .size_limit(MAX_PATTERN_BYTES)
            .dfa_size_limit(MAX_PATTERN_BYTES)
            .build();
        let ready = ready.map_err(|error| match error {
            regex::Error::CompiledTooBig(_) => problem("The pattern of the RegExp is too large."),
            _ => problem("The pattern of the RegExp is wrong."),
        })?;
        self.ready = Some(ready.clone());
        Ok(ready)
    }

    /// How many places are looked for.
    fn limit(&self) -> usize {
        if self.finds_all { usize::MAX } else { 1 }
    }
}

fn problem(text: &str) -> Box<Fault> {
    // The number that VBScript gives for a mistake in a pattern.
    Fault::with(5017, text)
}

pub(super) fn get(m: &mut Machine<'_>, pattern: &RefCell<Pattern>, name: &str, args: &Args) -> Res {
    match name {
        "pattern" => return Ok((&*pattern.borrow().text).into()),
        "global" => return Ok(pattern.borrow().finds_all.into()),
        "ignorecase" => return Ok(pattern.borrow().ignores_case.into()),
        "multiline" => return Ok(pattern.borrow().has_lines.into()),
        "test" | "execute" | "replace" => {}
        _ => return Err(Fault::new(438)),
    }
    let [text, new] = if name == "replace" {
        args.bind(["sourcestring", "replacevar"])?
    } else {
        let [text] = args.bind(["sourcestring"])?;
        [text, Value::Empty]
    };
    let text = to_text(&m.plain(text)?)?;
    m.charge_steps(text.len() / BYTES_PER_STEP)?;
    let matcher = pattern.borrow_mut().matcher()?;
    let limit = pattern.borrow().limit();
    match name {
        "test" => Ok(matcher.is_match(&text).into()),
        "replace" => {
            let new = to_text(&m.plain(new)?)?;
            replace(&matcher, &text, &new, limit).map(Value::from)
        }
        _ => {
            let found = find(&matcher, &text, limit)?;
            Ok(super::object(super::Library::Matches(Rc::new(found))))
        }
    }
}

fn find(matcher: &Regex, text: &str, limit: usize) -> Res<Vec<Found>> {
    let mut all = Vec::new();
    // Places are counted in letters, going on from the last one.
    let (mut bytes, mut letters) = (0, 0);
    for found in matcher.captures_iter(text).take(limit) {
        check_memory((found.len() + 4) * size_of::<Value>())?;
        let whole = found.get_match();
        letters += text[bytes..whole.start()].chars().count();
        bytes = whole.start();
        let parts = found.iter().skip(1);
        all.push(Found {
            text: whole.as_str().into(),
            start: letters,
            length: whole.as_str().chars().count(),
            parts: parts
                .map(|p| p.map_or(Value::Empty, |p| p.as_str().into()))
                .collect(),
        });
    }
    Ok(all)
}

fn replace(matcher: &Regex, text: &str, new: &str, limit: usize) -> Res<String> {
    let mut out = String::new();
    let mut from = 0;
    for found in matcher.captures_iter(text).take(limit) {
        let whole = found.get_match();
        out.push_str(&text[from..whole.start()]);
        insert(&found, text, new, &mut out);
        from = whole.end();
        check_memory(out.len())?;
    }
    out.push_str(&text[from..]);
    Ok(out)
}

/// Adds the new text, with what was found in the places of `$1`, `$&`, and the like.
fn insert(found: &Captures<'_>, text: &str, new: &str, out: &mut String) {
    let whole = found.get_match();
    let mut rest = new;
    while let Some((before, after)) = rest.split_once('$') {
        out.push_str(before);
        rest = after;
        let digits = after.bytes().take(2).take_while(u8::is_ascii_digit).count();
        // Two digits only count when there are so many parentheses.
        let number = (1..=digits).rev().find_map(|n| {
            let number: usize = after[..n].parse().ok()?;
            (1..found.len()).contains(&number).then_some((n, number))
        });
        if let Some((width, number)) = number {
            out.push_str(found.get(number).map_or("", |p| p.as_str()));
            rest = &after[width..];
            continue;
        }
        let part = match after.chars().next() {
            Some('$') => "$",
            Some('&') => whole.as_str(),
            Some('`') => &text[..whole.start()],
            Some('\'') => &text[whole.end()..],
            _ => {
                out.push('$');
                continue;
            }
        };
        out.push_str(part);
        rest = &after[1..];
    }
    out.push_str(rest);
}

const DIGIT: &str = "0-9";
const WORD: &str = "0-9A-Za-z_";
const SPACE: &str = r"\ \t\n\r\x0B\x0C\xA0\x{FEFF}";

/// Writes a pattern of VBScript as the matcher reads it.
fn translate(pattern: &str) -> Res<String> {
    let mut out = String::with_capacity(pattern.len() * 2);
    let mut rest = pattern;
    let mut in_set = false;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            '\\' => rest = escape(rest, in_set, &mut out)?,
            '[' if !in_set => {
                let after = rest.strip_prefix('^');
                let is_not = after.is_some();
                rest = after.unwrap_or(rest);
                if let Some(after) = rest.strip_prefix(']') {
                    // A set without letters fits nothing, and its opposite everything.
                    out.push_str(if is_not { r"[\s\S]" } else { r"[^\s\S]" });
                    rest = after;
                    continue;
                }
                in_set = true;
                out.push_str(if is_not { "[^" } else { "[" });
            }
            ']' if in_set => {
                in_set = false;
                out.push(']');
            }
            // These mean something to the matcher that they do not mean to VBScript.
            '[' | '&' | '~' => {
                out.push('\\');
                out.push(c);
            }
            '-' if in_set && rest.starts_with('-') => out.push_str(r"\-"),
            '(' if !in_set && rest.starts_with('?') => {
                if !rest.starts_with("?:") {
                    return Err(problem(
                        "Patterns that look ahead or behind, such as (?=...) and (?!...), do not work here.",
                    ));
                }
                out.push('(');
            }
            '{' if !in_set && !is_count(rest) => out.push_str(r"\{"),
            c => out.push(c),
        }
    }
    if in_set {
        return Err(problem("A [ in the pattern of the RegExp has no ]."));
    }
    Ok(out)
}

/// Whether `{` starts a number of times, as in `{2,3}`.
fn is_count(after: &str) -> bool {
    let Some((inside, _)) = after.split_once('}') else {
        return false;
    };
    let is_number = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    match inside.split_once(',') {
        Some((least, most)) => is_number(least) && (most.is_empty() || is_number(most)),
        None => is_number(inside),
    }
}

/// Translates what comes after a backslash, and gives what is left of the pattern.
fn escape<'a>(rest: &'a str, in_set: bool, out: &mut String) -> Res<&'a str> {
    let Some(c) = rest.chars().next() else {
        return Err(problem("The pattern of the RegExp ends with a backslash."));
    };
    let after = &rest[c.len_utf8()..];
    let set = match c.to_ascii_lowercase() {
        'd' => Some(DIGIT),
        'w' => Some(WORD),
        's' => Some(SPACE),
        _ => None,
    };
    if let Some(set) = set {
        // The opposite is a set of its own, also inside another one.
        let (open, close) = match (c.is_ascii_uppercase(), in_set) {
            (true, _) => ("[^", "]"),
            (false, true) => ("", ""),
            (false, false) => ("[", "]"),
        };
        let _ = write!(out, "{open}{set}{close}");
        return Ok(after);
    }
    let code = |count: usize| {
        let digits = after.get(..count)?;
        digits
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
            .then_some(digits)
    };
    let code = match c {
        'x' => code(2),
        'u' => code(4),
        _ => None,
    };
    if let Some(digits) = code {
        let _ = write!(out, r"\x{{{digits}}}");
        return Ok(&after[digits.len()..]);
    }
    match c {
        'b' if in_set => out.push_str(r"\x08"),
        'b' => out.push_str(r"(?-u:\b)"),
        'B' if !in_set => out.push_str(r"\B"),
        't' | 'n' | 'r' | 'f' | 'v' => {
            out.push('\\');
            out.push(c);
        }
        '1'..='9' if !in_set => {
            return Err(problem(
                "Patterns that use what they found before, such as \\1, do not work here.",
            ));
        }
        '0' => out.push_str(r"\x00"),
        'c' if after.starts_with(|c: char| c.is_ascii_alphabetic()) => {
            let _ = write!(out, r"\x{{{:x}}}", after.as_bytes()[0] & 0x1F);
            return Ok(&after[1..]);
        }
        c if c.is_alphanumeric() => out.push(c),
        '-' => out.push_str(r"\-"),
        c => out.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
    }
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first<'a>(pattern: &str, text: &'a str) -> Option<&'a str> {
        let translated = translate(pattern).unwrap_or_else(|e| panic!("{pattern}: {e}"));
        let matcher = Regex::new(&translated).unwrap_or_else(|e| panic!("{pattern}: {e}"));
        matcher.find(text).map(|m| m.as_str())
    }

    #[test]
    fn patterns_of_vbscript_are_understood() {
        for (pattern, text, found) in [
            (r"\d{3}-\d{4}", "call 555-1234 now", Some("555-1234")),
            (
                r"^[^@\s]+@[\w.-]+\.\w{2,}$",
                "a.b@c-d.org",
                Some("a.b@c-d.org"),
            ),
            (r"[[&&~~a]+", "x[&~a", Some("[&~a")),
            (r"[a\-z]+", "b-a", Some("-a")),
            (r"[\D]+", "12ab", Some("ab")),
            (r"\bcat\b", "a cat.", Some("cat")),
            (r"a{,2}", "a{,2}", Some("a{,2}")),
            (r"{x}", "{x}", Some("{x}")),
            (r"[^]", "\n", Some("\n")),
            (r"[]", "a", None),
            (r"\/\_\x42\cI", "/_B\t", Some("/_B\t")),
            (r"a # b", "a # b", Some("a # b")),
            (r"\w+", "é", None),
        ] {
            assert_eq!(first(pattern, text), found, "{pattern}");
        }
        assert_eq!(first(&format!("\\u{:04X}+", 0x41), "xAA"), Some("AA"));
        for bad in [r"(a)\1", "a(?=b)", "a(?!b)", "(?<=a)b", "[a", "\\"] {
            assert!(translate(bad).is_err(), "{bad}");
        }
    }
}
