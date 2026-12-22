//! Functions that see text as bytes, and StrConv.

use super::super::byte_text::{from_bytes, to_bytes};
use super::super::convert::{to_long, to_text};
use super::super::fault::{Fault, Res};
use super::super::value::{Value, check_memory};
use super::{Function, function};
use crate::sheets::package::{from_windows, to_windows};

pub(super) const TABLE: &[Function] = &[
    function("lenb", "expression", |_, a| match &a[0] {
        Value::Null => Ok(Value::Null),
        value => Ok(to_bytes(value)?.len().into()),
    }),
    function("leftb", "string,length", |_, a| {
        part(&a[0], |_| Ok(0), &a[1])
    }),
    function("rightb", "string,length", |_, a| {
        let length = count(&a[1])?;
        part(&a[0], |all| Ok(all.saturating_sub(length)), &a[1])
    }),
    function("midb", "string,start,length?", |_, a| {
        let start = count(&a[1])?.checked_sub(1).ok_or_else(|| Fault::new(5))?;
        part(&a[0], |_| Ok(start), &a[2])
    }),
    function("instrb", "...", |_, a| {
        let (start, rest) = match a.len() {
            2 => (1, a),
            3 | 4 => (count(&a[0])?, &a[1..]),
            _ => return Err(Fault::new(450)),
        };
        if matches!(rest[0], Value::Null) || matches!(rest[1], Value::Null) {
            return Ok(Value::Null);
        }
        let start = start.checked_sub(1).ok_or_else(|| Fault::new(5))?;
        let (text, wanted) = (to_bytes(&rest[0])?, to_bytes(&rest[1])?);
        let found = text
            .get(start..)
            .filter(|rest| !rest.is_empty())
            .and_then(|rest| memchr::memmem::find(rest, &wanted));
        Ok(found.map_or(0, |at| start + at + 1).into())
    }),
    function("ascb", "string", |_, a| {
        let bytes = to_bytes(&a[0])?;
        bytes
            .first()
            .map(|b| Value::Byte(*b))
            .ok_or_else(|| Fault::new(5))
    }),
    function("chrb", "charcode", |_, a| {
        let code = u8::try_from(to_long(&a[0])?).map_err(|_| Fault::new(6))?;
        from_bytes(vec![code])
    }),
    function("strconv", "string,conversion,localeid?", |_, a| {
        convert(&a[0], to_long(&a[1])?)
    }),
];

fn count(value: &Value) -> Res<usize> {
    usize::try_from(to_long(value)?).map_err(|_| Fault::new(5))
}

fn part(value: &Value, start: impl FnOnce(usize) -> Res<usize>, length: &Value) -> Res {
    if matches!(value, Value::Null) {
        return Ok(Value::Null);
    }
    let bytes = to_bytes(value)?;
    let length = match length {
        Value::Missing => usize::MAX,
        length => count(length)?,
    };
    let start = start(bytes.len())?.min(bytes.len());
    let end = start.saturating_add(length).min(bytes.len());
    from_bytes(bytes[start..end].to_vec())
}

/// Changes the letters of a text, as the bits of `how` say.
fn convert(value: &Value, how: i32) -> Res {
    const WIDE: i32 = 4;
    const NARROW: i32 = 8;
    const KATAKANA: i32 = 16;
    const HIRAGANA: i32 = 32;
    const TO_UNICODE: i32 = 64;
    const FROM_UNICODE: i32 = 128;
    if matches!(value, Value::Null) {
        return Ok(Value::Null);
    }
    if !(1..256).contains(&how) {
        return Err(Fault::new(5));
    }
    if how & TO_UNICODE != 0 {
        let bytes = to_bytes(value)?;
        check_memory(bytes.len() * 2)?;
        let letters = bytes.into_iter().map(from_windows);
        return Ok(letters.collect::<String>().into());
    }
    let text = to_text(value)?;
    check_memory(text.len() * 4)?;
    let text = match how & 3 {
        0 => text.to_string(),
        1 => text.to_uppercase(),
        2 => text.to_lowercase(),
        _ => proper(&text),
    };
    let moved = |c: char, by: i32| char::from_u32((c as i32 + by) as u32).unwrap_or(c);
    let text: String = text
        .chars()
        .map(|c| match c {
            ' ' if how & WIDE != 0 => '\u{3000}',
            '!'..='~' if how & WIDE != 0 => moved(c, 0xFEE0),
            '\u{3000}' if how & NARROW != 0 => ' ',
            '\u{FF01}'..='\u{FF5E}' if how & NARROW != 0 => moved(c, -0xFEE0),
            '\u{3041}'..='\u{3096}' if how & KATAKANA != 0 => moved(c, 0x60),
            '\u{30A1}'..='\u{30F6}' if how & HIRAGANA != 0 => moved(c, -0x60),
            c => c,
        })
        .collect();
    if how & FROM_UNICODE != 0 {
        let bytes = text.chars().map(|c| to_windows(c).unwrap_or(b'?'));
        return from_bytes(bytes.collect());
    }
    Ok(text.into())
}

/// Each word with a capital letter.
fn proper(text: &str) -> String {
    let mut is_start = true;
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if is_start {
            out.extend(c.to_uppercase());
        } else {
            out.extend(c.to_lowercase());
        }
        is_start = c.is_whitespace() || c == '\0';
    }
    out
}
