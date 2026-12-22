//! Functions for text.

use std::rc::Rc;

use super::super::byte_text::from_bytes;
use super::super::convert::{compare_text, to_double, to_long, to_text, to_whole};
use super::super::fault::{Fault, Res};
use super::super::format::{self, Weeks};
use super::super::machine::Machine;
use super::super::value::{Array, Text, Type, Value, check_memory};
use super::dates::first_day;
use super::{Function, function, long_or, text_or};
use crate::sheets::package::{from_windows, to_windows};

pub(super) const TABLE: &[Function] = &[
    function("len", "expression", |_, a| match &a[0] {
        Value::Null => Ok(Value::Null),
        Value::Bytes(bytes) => Ok((bytes.len() / 2).into()),
        value => Ok(to_text(value)?.count().into()),
    }),
    function("left", "string,length", |_, a| {
        part(&a[0], |_| Ok(0), &a[1])
    }),
    function("right", "string,length", |_, a| {
        let length = count(&a[1])?;
        part(&a[0], |all| Ok(all.saturating_sub(length)), &a[1])
    }),
    function("mid", "string,start,length?", |_, a| {
        let start = to_long(&a[1])?;
        part(
            &a[0],
            |_| {
                let start = usize::try_from(start).ok().and_then(|s| s.checked_sub(1));
                start.ok_or_else(|| Fault::new(5))
            },
            &a[2],
        )
    }),
    function("instr", "...", in_text),
    function(
        "instrrev",
        "stringcheck,stringmatch,start?,compare?",
        in_text_from_end,
    ),
    function("lcase", "string", |_, a| map(&a[0], str::to_lowercase)),
    function("ucase", "string", |_, a| map(&a[0], str::to_uppercase)),
    function("trim", "string", |_, a| {
        map(&a[0], |t| t.trim_matches(' ').into())
    }),
    function("ltrim", "string", |_, a| {
        map(&a[0], |t| t.trim_start_matches(' ').into())
    }),
    function("rtrim", "string", |_, a| {
        map(&a[0], |t| t.trim_end_matches(' ').into())
    }),
    function("strreverse", "expression", |_, a| {
        map(&a[0], |t| t.chars().rev().collect())
    }),
    function("space", "number", |_, a| repeat(' ', count(&a[0])?)),
    function("string", "number,character", |_, a| {
        let letter = match &a[1] {
            Value::Text(text) => text.chars().next().ok_or_else(|| Fault::new(5))?,
            code => letter(to_long(code)?.rem_euclid(256))?,
        };
        repeat(letter, count(&a[0])?)
    }),
    function(
        "replace",
        "expression,find,replace,start?,count?,compare?",
        replace,
    ),
    function("split", "expression,delimiter?,limit?,compare?", split),
    function("join", "sourcearray,delimiter?", join),
    function("filter", "sourcearray,match,include?,compare?", filter),
    function("strcomp", "string1,string2,compare?", |m, a| {
        if matches!(a[0], Value::Null) || matches!(a[1], Value::Null) {
            return Ok(Value::Null);
        }
        let ignores_case = ignores_case(m, &a[2])?;
        let order = compare_text(&to_text(&a[0])?, &to_text(&a[1])?, ignores_case);
        Ok(Value::Integer(order as i16))
    }),
    function("asc", "string", |_, a| code(&a[0], true)),
    function("ascw", "string", |_, a| code(&a[0], false)),
    function("chr", "charcode", |_, a| {
        Ok(letter(to_long(&a[0])?)?.to_string().into())
    }),
    function("chrw", "charcode", |_, a| {
        let code = to_long(&a[0])?;
        // Large codes can be written as negative numbers.
        let code = if code < 0 { code + 0x1_0000 } else { code };
        let code = u16::try_from(code).map_err(|_| Fault::new(5))?;
        // Half of a letter waits for its other half.
        from_bytes(code.to_le_bytes().to_vec())
    }),
    function("str", "number", |_, a| {
        let text = match &a[0] {
            Value::Bool(_) | Value::Date(_) => return to_text(&a[0]).map(Value::Text),
            value if value.is_number() => to_text(value)?,
            value => to_text(&Value::Double(to_double(value)?))?,
        };
        // Other than CStr, it leaves out the zero before the point.
        let (sign, size) = match text.strip_prefix('-') {
            Some(size) => ("-", size),
            None => (" ", &*text),
        };
        let bare = size.strip_prefix('0').filter(|t| !t.is_empty());
        Ok(format!("{sign}{}", bare.unwrap_or(size)).into())
    }),
    function("val", "string", |_, a| Ok(val(&to_text(&a[0])?).into())),
    function("hex", "number", |_, a| {
        Ok(bits(&a[0], |v| format!("{v:X}"))?.into())
    }),
    function("oct", "number", |_, a| {
        Ok(bits(&a[0], |v| format!("{v:o}"))?.into())
    }),
    function(
        "format",
        "expression,format?,firstdayofweek?,firstweekofyear?",
        |_, a| {
            let weeks = Weeks {
                first_day: first_day(&a[2])?,
                rule: long_or(&a[3], 1)?,
            };
            Ok(format::format(&a[0], &text_or(&a[1], "")?, weeks)?.into())
        },
    ),
    function("formatnumber", DIGITS, |_, a| fixed(a, "", "")),
    function("formatcurrency", DIGITS, |_, a| fixed(a, "$", "")),
    function("formatpercent", DIGITS, |_, a| fixed(a, "", "%")),
    function("formatdatetime", "date,namedformat?", |_, a| {
        let name = match long_or(&a[1], 0)? {
            0 => "General Date",
            1 => "Long Date",
            2 => "Short Date",
            3 => "Long Time",
            4 => "Short Time",
            _ => return Err(Fault::new(5)),
        };
        Ok(format::format(&a[0], name, Weeks::USUAL)?.into())
    }),
];

const DIGITS: &str = "expression,numdigitsafterdecimal?,includeleadingdigit?,useparensfornegativenumbers?,groupdigits?";

fn count(value: &Value) -> Res<usize> {
    usize::try_from(to_long(value)?).map_err(|_| Fault::new(5))
}

fn part(value: &Value, start: impl FnOnce(usize) -> Res<usize>, length: &Value) -> Res {
    if matches!(value, Value::Null) {
        return Ok(Value::Null);
    }
    let text = to_text(value)?;
    let length = match length {
        Value::Missing => usize::MAX,
        length => count(length)?,
    };
    let start = start(text.count())?;
    Ok(text.part(start, length).into())
}

fn map(value: &Value, change: impl FnOnce(&str) -> String) -> Res {
    if matches!(value, Value::Null) {
        return Ok(Value::Null);
    }
    let text = to_text(value)?;
    check_memory(text.len() * 2)?;
    Ok(change(&text).into())
}

fn repeat(letter: char, count: usize) -> Res {
    check_memory(count.saturating_mul(letter.len_utf8()))?;
    Ok(std::iter::repeat_n(letter, count)
        .collect::<String>()
        .into())
}

/// Whether to compare by letters: as the argument says, or else as the module says.
fn ignores_case(m: &Machine<'_>, compare: &Value) -> Res<bool> {
    match compare {
        Value::Missing => Ok(m.ignores_case()),
        compare => Ok(to_long(compare)? == 1),
    }
}

/// Where a text starts inside another one, counted in characters from zero.
fn find(text: &str, wanted: &str, from: usize) -> Option<usize> {
    let start = text.char_indices().nth(from).map_or(text.len(), |c| c.0);
    let at = text[start..].find(wanted)?;
    Some(from + text[start..start + at].chars().count())
}

fn folded(text: &Text, ignores_case: bool) -> String {
    if !ignores_case {
        return text.to_string();
    }
    // One letter for each letter, so that places stay the same.
    let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
    text.chars().map(lower).collect()
}

fn in_text(m: &mut Machine<'_>, a: &[Value]) -> Res {
    // The start comes first, but only when it is there.
    let (start, rest) = match a.len() {
        2 => (1, a),
        3 | 4 => (to_long(&a[0])?, &a[1..]),
        _ => return Err(Fault::new(450)),
    };
    if start < 1 {
        return Err(Fault::new(5));
    }
    if matches!(rest[0], Value::Null) || matches!(rest[1], Value::Null) {
        return Ok(Value::Null);
    }
    let ignores_case = ignores_case(m, rest.get(2).unwrap_or(&Value::Missing))?;
    let text = to_text(&rest[0])?;
    let wanted = folded(&to_text(&rest[1])?, ignores_case);
    let start = start as usize - 1;
    if start >= text.count() {
        return Ok(Value::Long(0));
    }
    let found = find(&folded(&text, ignores_case), &wanted, start);
    Ok(found.map_or(0, |at| at + 1).into())
}

fn in_text_from_end(m: &mut Machine<'_>, a: &[Value]) -> Res {
    let ignores_case = ignores_case(m, &a[3])?;
    let text = to_text(&a[0])?;
    let wanted = to_text(&a[1])?;
    let last = match long_or(&a[2], -1)? {
        -1 => text.count(),
        n if n > 0 => n as usize,
        _ => return Err(Fault::new(5)),
    };
    if last > text.count() {
        return Ok(Value::Long(0));
    }
    if wanted.is_empty() {
        return Ok(last.into());
    }
    let start = folded(&Text::new(text.part(0, last)), ignores_case);
    let found = start.rfind(&folded(&wanted, ignores_case));
    Ok(found.map_or(0, |at| start[..at].chars().count() + 1).into())
}

fn replace(m: &mut Machine<'_>, a: &[Value]) -> Res {
    let ignores_case = ignores_case(m, &a[5])?;
    let text = to_text(&a[0])?;
    let find = folded(&to_text(&a[1])?, ignores_case);
    let new = to_text(&a[2])?;
    let start = long_or(&a[3], 1)?;
    let limit = long_or(&a[4], -1)?;
    if start < 1 || limit < -1 {
        return Err(Fault::new(5));
    }
    let text = Text::new(text.part(start as usize - 1, usize::MAX));
    if find.is_empty() || limit == 0 {
        return Ok(Value::Text(text));
    }
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let searched = folded(&text, ignores_case);
    let hits = searched.matches(&*find).take(limit).count();
    check_memory(text.len().saturating_add(hits.saturating_mul(new.len())))?;
    if !ignores_case {
        return Ok(text.replacen(&*find, &new, limit).into());
    }
    // The places are counted in letters, since a small letter can have another size.
    let letters: Vec<char> = text.chars().collect();
    let width = find.chars().count();
    let mut out = String::new();
    let mut at = 0;
    let mut bytes = 0;
    for (place, hit) in searched.match_indices(&*find).take(limit) {
        let count = searched[bytes..place].chars().count();
        out.extend(&letters[at..at + count]);
        out.push_str(&new);
        at += count + width;
        bytes = place + hit.len();
    }
    out.extend(&letters[at..]);
    Ok(out.into())
}

fn split(m: &mut Machine<'_>, a: &[Value]) -> Res {
    let ignores_case = ignores_case(m, &a[3])?;
    let text = to_text(&a[0])?;
    let delimiter = text_or(&a[1], " ")?;
    let limit = long_or(&a[2], -1)?;
    let limit = usize::try_from(limit).unwrap_or(usize::MAX).max(1);
    let parts: Vec<Value> = if text.is_empty() {
        Vec::new()
    } else if delimiter.is_empty() {
        vec![Value::Text(text)]
    } else {
        check_memory(text.matches(&*delimiter).count().saturating_mul(100))?;
        if ignores_case && delimiter.chars().any(char::is_alphabetic) {
            let folded = folded(&text, true);
            let mut out = Vec::new();
            let mut from = 0;
            let wanted = delimiter.to_lowercase();
            let width = delimiter.chars().count();
            while out.len() + 1 < limit
                && let Some(at) = find(&folded, &wanted, from)
            {
                out.push(text.part(from, at - from).into());
                from = at + width;
            }
            out.push(text.part(from, usize::MAX).into());
            out
        } else {
            text.splitn(limit, &*delimiter).map(Value::from).collect()
        }
    };
    let mut array = Array::list(0, parts)?;
    array.element = Type::String;
    Ok(Value::Array(Rc::new(array)))
}

fn texts(value: &Value) -> Res<Vec<Text>> {
    let Value::Array(array) = value else {
        return Err(Fault::new(13));
    };
    if array.dimensions.len() > 1 {
        return Err(Fault::new(13));
    }
    array.values().iter().map(to_text).collect()
}

fn join(_: &mut Machine<'_>, a: &[Value]) -> Res {
    let parts = texts(&a[0])?;
    let delimiter = text_or(&a[1], " ")?;
    let size: usize = parts.iter().map(|p| p.len() + delimiter.len()).sum();
    check_memory(size)?;
    let mut out = String::with_capacity(size);
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.push_str(&delimiter);
        }
        out.push_str(part);
    }
    Ok(out.into())
}

fn filter(m: &mut Machine<'_>, a: &[Value]) -> Res {
    let ignores_case = ignores_case(m, &a[3])?;
    let wanted = folded(&to_text(&a[1])?, ignores_case);
    let keeps = match &a[2] {
        Value::Missing => true,
        value => super::super::convert::to_bool(value)?,
    };
    let parts = texts(&a[0])?.into_iter();
    let kept = parts.filter(|p| folded(p, ignores_case).contains(&*wanted) == keeps);
    let mut array = Array::list(0, kept.map(Value::Text).collect())?;
    array.element = Type::String;
    Ok(Value::Array(Rc::new(array)))
}

fn code(value: &Value, is_ansi: bool) -> Res {
    let text = to_text(value)?;
    let letter = text.chars().next().ok_or_else(|| Fault::new(5))?;
    if is_ansi {
        let code = to_windows(letter).unwrap_or(b'?');
        return Ok(Value::Integer(i16::from(code)));
    }
    if let Value::Bytes(bytes) = value
        && let [low, high, ..] = ***bytes
    {
        return Ok(Value::Integer(i16::from_le_bytes([low, high])));
    }
    // Codes over 32767 are negative, as in VBA. A letter with a longer code has two of them.
    Ok(Value::Integer(letter.encode_utf16(&mut [0; 2])[0] as i16))
}

/// The letter of a code of the code page of Windows.
fn letter(code: i32) -> Res<char> {
    let code = u8::try_from(code).map_err(|_| Fault::new(5))?;
    Ok(from_windows(code))
}

/// The number at the start of a text, where spaces do not matter.
fn val(text: &str) -> f64 {
    let text: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .take(400)
        .collect();
    if text
        .get(..2)
        .is_some_and(|p| p.eq_ignore_ascii_case("&h") || p.eq_ignore_ascii_case("&o"))
    {
        let radix = if text[1..].starts_with(['h', 'H']) {
            16
        } else {
            8
        };
        let digits = &text[2..];
        let end = digits
            .find(|c: char| !c.is_digit(radix))
            .unwrap_or(digits.len());
        return super::super::convert::parse_number(&text[..2 + end]).unwrap_or(0.0);
    }
    let mut end = 0;
    let (mut has_point, mut has_exponent) = (false, false);
    for (at, c) in text.char_indices() {
        let previous = text[..at].chars().next_back();
        let is_after_exponent = matches!(previous, Some('e' | 'E' | 'd' | 'D'));
        match c {
            '0'..='9' => end = at + 1,
            '.' if !has_point && !has_exponent => has_point = true,
            '+' | '-' if at == 0 || is_after_exponent => {}
            'e' | 'E' | 'd' | 'D' if !has_exponent && end > 0 => has_exponent = true,
            _ => break,
        }
    }
    text[..end].replace(['d', 'D'], "e").parse().unwrap_or(0.0)
}

/// The bits of a whole number, as many as its type has.
fn bits(value: &Value, write: impl FnOnce(u64) -> String) -> Res<String> {
    let v = to_whole(value)?;
    Ok(write(match value {
        Value::Integer(_) => u64::from(v as u16),
        _ if i32::try_from(v).is_ok() => u64::from(v as u32),
        _ => v as u64,
    }))
}

/// FormatNumber and those like it.
fn fixed(a: &[Value], before: &str, after: &str) -> Res {
    let digits = match long_or(&a[1], -1)? {
        -1 => 2,
        digits => usize::try_from(digits).map_err(|_| Fault::new(5))?.min(30),
    };
    let yes = |value: &Value, default: bool| -> Res<bool> {
        Ok(match long_or(value, -2)? {
            -2 => default,
            v => v != 0,
        })
    };
    let whole = if yes(&a[4], true)? { "#,##" } else { "" };
    let zero = if yes(&a[2], true)? { "0" } else { "#" };
    let point = if digits > 0 { "." } else { "" };
    let plain = format!("{before}{whole}{zero}{point}{}{after}", "0".repeat(digits));
    let code = if yes(&a[3], !before.is_empty())? {
        format!("{plain};({plain})")
    } else {
        plain
    };
    let number = match &a[0] {
        // These have digits that another type has no room for.
        Value::Decimal(_) | Value::Currency(_) | Value::LongLong(_) => a[0].clone(),
        value => Value::Double(to_double(value)?),
    };
    Ok(format::format(&number, &code, Weeks::USUAL)?.into())
}
