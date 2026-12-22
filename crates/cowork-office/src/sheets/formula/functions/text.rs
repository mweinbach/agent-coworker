//! Text.

use super::{
    ANY, Function, Pattern, is_missing, number_at, number_of, operands, scalar, visit_values,
    whole_at,
};
use crate::sheets::formula::eval::{
    Array, Res, Stop, number, text_to_number, to_bool, to_number, to_text,
};
use crate::sheets::input::{MAX_CELL_CHARS, parse_date_time};
use crate::sheets::model::{ErrorKind, Value};
use crate::sheets::numfmt::format_value;

pub const FUNCTIONS: &[Function] = &[
    scalar("LEN", 1, 1, |_, v| {
        Ok(number(units(&to_text(&v[0])?).len() as f64))
    }),
    scalar("LEFT", 1, 2, |_, v| {
        let count = whole_at(v, 1, 1.0)?;
        part(&to_text(&v[0])?, 0, count)
    }),
    scalar("RIGHT", 1, 2, |_, v| {
        let text = to_text(&v[0])?;
        let count = whole_at(v, 1, 1.0)?;
        let start = (units(&text).len() as i64 - count).max(0);
        part(&text, start, count)
    }),
    scalar("MID", 3, 3, |_, v| {
        let start = whole_at(v, 1, 1.0)?;
        if start < 1 {
            return Err(ErrorKind::Value.into());
        }
        part(&to_text(&v[0])?, start - 1, whole_at(v, 2, 0.0)?)
    }),
    scalar("UPPER", 1, 1, |_, v| {
        // Excel keeps letters that need two others to be written large, such as ß.
        let upper = |c: char| {
            let mut large = c.to_uppercase();
            if large.len() == 1 {
                large.next().unwrap_or(c)
            } else {
                c
            }
        };
        Ok(Value::text(
            to_text(&v[0])?.chars().map(upper).collect::<String>(),
        ))
    }),
    scalar("LOWER", 1, 1, |_, v| {
        Ok(Value::text(to_text(&v[0])?.to_lowercase()))
    }),
    scalar("PROPER", 1, 1, |_, v| {
        let mut out = String::new();
        let mut inside = false;
        for c in to_text(&v[0])?.chars() {
            if inside {
                out.extend(c.to_lowercase());
            } else {
                out.extend(c.to_uppercase());
            }
            inside = c.is_alphabetic();
        }
        Ok(Value::text(out))
    }),
    scalar("TRIM", 1, 1, |_, v| {
        let text = to_text(&v[0])?;
        let words: Vec<&str> = text.split(' ').filter(|w| !w.is_empty()).collect();
        Ok(Value::text(words.join(" ")))
    }),
    scalar("CLEAN", 1, 1, |_, v| {
        Ok(Value::text(
            to_text(&v[0])?.replace(|c: char| (c as u32) < 32, ""),
        ))
    }),
    scalar("EXACT", 2, 2, |_, v| {
        Ok(Value::Bool(to_text(&v[0])? == to_text(&v[1])?))
    }),
    scalar("REPT", 2, 2, |_, v| {
        let (text, count) = (to_text(&v[0])?, whole_at(v, 1, 0.0)?);
        if count < 0 || text.len() as i64 * count > MAX_CELL_CHARS as i64 {
            return Err(ErrorKind::Value.into());
        }
        Ok(Value::text(text.repeat(count as usize)))
    }),
    scalar("CONCATENATE", 1, ANY, |_, v| {
        limited(v.iter().map(to_text).collect::<Res<String>>()?)
    }),
    operands("CONCAT", 1, ANY, |env, args| {
        let mut out = String::new();
        for arg in args {
            visit_values(env, arg, |value, _| {
                out.push_str(&to_text(value)?);
                check_length(&out)
            })?;
        }
        Ok(Value::text(out).into())
    }),
    operands("TEXTJOIN", 3, ANY, |env, args| {
        let separators = env
            .array(&args[0])?
            .data
            .iter()
            .map(to_text)
            .collect::<Res<Vec<_>>>()?;
        let skip_empty = is_missing(args, 1) || to_bool(&env.single(&args[1])?)?;
        let mut out = String::new();
        let mut count = 0;
        for arg in &args[2..] {
            for value in &env.array(arg)?.data {
                let text = to_text(value)?;
                if skip_empty && text.is_empty() {
                    continue;
                }
                if count > 0 {
                    out.push_str(&separators[(count - 1) % separators.len()]);
                }
                out.push_str(&text);
                check_length(&out)?;
                count += 1;
            }
        }
        Ok(Value::text(out).into())
    }),
    scalar("SUBSTITUTE", 3, 4, |_, v| {
        let (text, old, new) = (to_text(&v[0])?, to_text(&v[1])?, to_text(&v[2])?);
        if old.is_empty() {
            return Ok(Value::text(text));
        }
        if v.len() < 4 || v[3].is_empty() {
            return limited(text.replace(&old, &new));
        }
        let nth = whole_at(v, 3, 1.0)?;
        if nth < 1 {
            return Err(ErrorKind::Value.into());
        }
        let Some((at, _)) = text.match_indices(&old).nth(nth as usize - 1) else {
            return Ok(Value::text(text));
        };
        limited(format!("{}{new}{}", &text[..at], &text[at + old.len()..]))
    }),
    scalar("REPLACE", 4, 4, |_, v| {
        let text = to_text(&v[0])?;
        let (start, count) = (whole_at(v, 1, 1.0)?, whole_at(v, 2, 0.0)?);
        if start < 1 || count < 0 {
            return Err(ErrorKind::Value.into());
        }
        let all = units(&text);
        let start = (start as usize - 1).min(all.len());
        let end = (start + count as usize).min(all.len());
        let before = String::from_utf16_lossy(&all[..start]);
        let after = String::from_utf16_lossy(&all[end..]);
        limited(before + &to_text(&v[3])? + &after)
    }),
    scalar("FIND", 2, 3, |_, v| {
        let (needle, text) = (to_text(&v[0])?, to_text(&v[1])?);
        let start = start_at(v, &text)?;
        let from: usize = text.chars().take(start).map(char::len_utf8).sum();
        let at = text[from..].find(&needle).ok_or(ErrorKind::Value)?;
        Ok(number(
            text[..from + at].encode_utf16().count() as f64 + 1.0,
        ))
    }),
    scalar("SEARCH", 2, 3, |_, v| {
        let (needle, text) = (to_text(&v[0])?, to_text(&v[1])?);
        let start = start_at(v, &text)?;
        let pattern = Pattern::new(&needle);
        let chars: Vec<char> = text.to_lowercase().chars().collect();
        let at =
            (start..=chars.len()).find(|&i| pattern.match_length(&chars[i..], false).is_some());
        let at = at.ok_or(ErrorKind::Value)?;
        Ok(number(
            chars[..at].iter().map(|c| c.len_utf16()).sum::<usize>() as f64 + 1.0,
        ))
    }),
    scalar("TEXT", 2, 2, |env, v| {
        let code = to_text(&v[1])?;
        let value = match &v[0] {
            Value::Empty => Value::Number(0.0),
            // Text that reads as a number is formatted as one.
            Value::Text(text) => text_to_number(text).map_or_else(|| v[0].clone(), Value::Number),
            other => other.clone(),
        };
        if code.is_empty() {
            return Ok(Value::text(""));
        }
        Ok(Value::text(
            format_value(&code, &value, env.book().date1904).text,
        ))
    }),
    scalar("VALUE", 1, 1, |_, v| match &v[0] {
        Value::Bool(_) => Err(ErrorKind::Value.into()),
        value => Ok(number(to_number(value)?)),
    }),
    scalar("NUMBERVALUE", 1, 3, |_, v| {
        let text = to_text(&v[0])?;
        let sign = |i: usize, default: char| -> Res<char> {
            match v.get(i) {
                Some(value) => to_text(value)?
                    .chars()
                    .next()
                    .ok_or(ErrorKind::Value.into()),
                None => Ok(default),
            }
        };
        let (point, group) = (sign(1, '.')?, sign(2, ',')?);
        let plain: String = text
            .chars()
            .filter(|c| *c != group && !c.is_whitespace())
            .map(|c| if c == point { '.' } else { c })
            .collect();
        if plain.is_empty() {
            return Ok(Value::Number(0.0));
        }
        text_to_number(&plain)
            .map(number)
            .ok_or(ErrorKind::Value.into())
    }),
    scalar("FIXED", 1, 3, |_, v| {
        let grouped = v.len() < 3 || !to_bool(&v[2])?;
        fixed(v, if grouped { "#,##0" } else { "0" }, "")
    }),
    scalar("DOLLAR", 1, 2, |_, v| fixed(v, "$#,##0", ")")),
    scalar("CHAR", 1, 1, |_, v| {
        let code = whole_at(v, 0, 0.0)?;
        if !(1..=255).contains(&code) {
            return Err(ErrorKind::Value.into());
        }
        Ok(Value::text(from_windows(code as u8).to_string()))
    }),
    scalar("CODE", 1, 1, |_, v| {
        let c = to_text(&v[0])?.chars().next().ok_or(ErrorKind::Value)?;
        let code = (1..=255u8).find(|&b| from_windows(b) == c);
        Ok(number(f64::from(code.unwrap_or(b'?'))))
    }),
    scalar("UNICHAR", 1, 1, |_, v| {
        let code = u32::try_from(whole_at(v, 0, 0.0)?).ok().filter(|&c| c > 0);
        let c = code.and_then(char::from_u32).ok_or(ErrorKind::Value)?;
        Ok(Value::text(c.to_string()))
    }),
    scalar("UNICODE", 1, 1, |_, v| {
        let c = to_text(&v[0])?.chars().next().ok_or(ErrorKind::Value)?;
        Ok(number(f64::from(c as u32)))
    }),
    operands("T", 1, 1, |env, args| {
        Ok(match env.single(&args[0])? {
            value @ (Value::Text(_) | Value::Error(_)) => value,
            _ => Value::text(""),
        }
        .into())
    }),
    operands("N", 1, 1, |env, args| {
        Ok(match env.single(&args[0])? {
            value @ (Value::Number(_) | Value::Error(_)) => value,
            Value::Bool(v) => Value::Number(f64::from(u8::from(v))),
            _ => Value::Number(0.0),
        }
        .into())
    }),
    scalar("TEXTBEFORE", 2, 6, |_, v| {
        let text = to_text(&v[0])?;
        match split_point(v, &text)? {
            Some((start, _)) => Ok(Value::text(&text[..start])),
            None => v.get(5).cloned().ok_or(ErrorKind::Na.into()),
        }
    }),
    scalar("TEXTAFTER", 2, 6, |_, v| {
        let text = to_text(&v[0])?;
        match split_point(v, &text)? {
            Some((_, end)) => Ok(Value::text(&text[end..])),
            None => v.get(5).cloned().ok_or(ErrorKind::Na.into()),
        }
    }),
    operands("TEXTSPLIT", 2, 6, |env, args| {
        let text = to_text(&env.single(&args[0])?)?;
        let separators = |index: usize| -> Res<Vec<String>> {
            if is_missing(args, index) {
                return Ok(Vec::new());
            }
            env.array(&args[index])?.data.iter().map(to_text).collect()
        };
        let (cols, rows) = (separators(1)?, separators(2)?);
        let skip_empty = !is_missing(args, 3) && to_bool(&env.single(&args[3])?)?;
        if number_of(env, args, 4, 0.0)? != 0.0 {
            return Err(Stop::Unsupported("TEXTSPLIT that ignores case".into()));
        }
        let pad = if is_missing(args, 5) {
            Value::Error(ErrorKind::Na)
        } else {
            env.single(&args[5])?
        };
        let table: Vec<Vec<String>> = split(&text, &rows, skip_empty)
            .iter()
            .map(|row| split(row, &cols, skip_empty))
            .collect();
        let width = table.iter().map(Vec::len).max().unwrap_or(1).max(1);
        Ok(
            Array::build(table.len().max(1) as u32, width as u32, |r, c| {
                table
                    .get(r as usize)
                    .and_then(|row| row.get(c as usize))
                    .map_or_else(|| pad.clone(), Value::text)
            })?
            .into(),
        )
    }),
    scalar("DATEVALUE", 1, 1, |env, v| {
        let (serial, _) = parse_date_time(&to_text(&v[0])?).ok_or(ErrorKind::Value)?;
        let shift = if env.book().date1904 { 1462.0 } else { 0.0 };
        Ok(number(serial.floor() - shift))
    }),
    scalar("TIMEVALUE", 1, 1, |_, v| {
        let (serial, _) = parse_date_time(&to_text(&v[0])?).ok_or(ErrorKind::Value)?;
        Ok(number(serial.fract()))
    }),
];

/// Excel counts text in UTF-16 units.
fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn part(text: &str, start: i64, count: i64) -> Res<Value> {
    if count < 0 {
        return Err(ErrorKind::Value.into());
    }
    if text.is_ascii() {
        let start = (start as usize).min(text.len());
        let end = start.saturating_add(count as usize).min(text.len());
        return Ok(Value::text(&text[start..end]));
    }
    let all = units(text);
    let start = (start as usize).min(all.len());
    let end = start.saturating_add(count as usize).min(all.len());
    Ok(Value::text(String::from_utf16_lossy(&all[start..end])))
}

fn check_length(text: &str) -> Res<()> {
    if text.len() > MAX_CELL_CHARS && text.chars().count() > MAX_CELL_CHARS {
        return Err(ErrorKind::Value.into());
    }
    Ok(())
}

fn limited(text: String) -> Res<Value> {
    check_length(&text)?;
    Ok(Value::text(text))
}

/// The optional start position of FIND and SEARCH, counted from zero.
fn start_at(v: &[Value], text: &str) -> Res<usize> {
    let start = whole_at(v, 2, 1.0)?;
    if start < 1 || start as usize > text.chars().count() + 1 {
        return Err(ErrorKind::Value.into());
    }
    Ok(start as usize - 1)
}

fn fixed(v: &[Value], whole: &str, close: &str) -> Res<Value> {
    let value = to_number(&v[0])?;
    let digits = number_at(v, 1, 2.0)?.trunc();
    if digits.abs() > 100.0 {
        return Err(ErrorKind::Value.into());
    }
    let digits = digits as i32;
    let (value, decimals) = if digits < 0 {
        let scale = 10f64.powi(-digits);
        ((value / scale).abs().round() * scale * value.signum(), 0)
    } else {
        (value, digits.min(30) as usize)
    };
    let mut code = whole.to_owned();
    if decimals > 0 {
        code.push('.');
        code.push_str(&"0".repeat(decimals));
    }
    if !close.is_empty() {
        code = format!("{code};({code})");
    }
    Ok(Value::text(
        format_value(&code, &Value::Number(value), false).text,
    ))
}

/// The Windows Latin code page, which CHAR and CODE use.
fn from_windows(code: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match code {
        0x80..=0x9F => HIGH[usize::from(code - 0x80)],
        _ => char::from(code),
    }
}

/// Where the text of TEXTBEFORE and TEXTAFTER is cut.
fn split_point(v: &[Value], text: &str) -> Res<Option<(usize, usize)>> {
    let separator = to_text(&v[1])?;
    let nth = whole_at(v, 2, 1.0)?;
    if nth == 0 {
        return Err(ErrorKind::Value.into());
    }
    if separator.is_empty() {
        return Ok(Some(if nth > 0 {
            (0, 0)
        } else {
            (text.len(), text.len())
        }));
    }
    let ignore_case = whole_at(v, 3, 0.0)? != 0;
    let lower = |s: &str| {
        if ignore_case {
            s.to_ascii_lowercase()
        } else {
            s.to_owned()
        }
    };
    let (haystack, needle) = (lower(text), lower(&separator));
    let mut found: Vec<usize> = haystack.match_indices(&needle).map(|m| m.0).collect();
    if whole_at(v, 4, 0.0)? != 0 {
        // The end of the text counts as a separator.
        if nth > 0 {
            found.push(text.len());
        } else {
            found.insert(0, 0);
        }
    }
    let index = if nth > 0 {
        nth as usize - 1
    } else {
        match found.len().checked_sub(nth.unsigned_abs() as usize) {
            Some(index) => index,
            None => return Ok(None),
        }
    };
    Ok(found
        .get(index)
        .map(|&at| (at, (at + needle.len()).min(text.len()))))
}

fn split(text: &str, separators: &[String], skip_empty: bool) -> Vec<String> {
    let separators: Vec<&str> = separators
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    let mut parts = vec![String::new()];
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some(separator) = separators.iter().find(|s| rest.starts_with(**s)) {
            parts.push(String::new());
            rest = &rest[separator.len()..];
        } else {
            parts.last_mut().expect("never empty").push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    if skip_empty {
        parts.retain(|p| !p.is_empty());
    }
    parts
}
