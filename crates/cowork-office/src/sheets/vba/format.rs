//! The Format function.

mod number;

use super::convert::{to_date, to_decimal, to_double, to_text};
use super::dates::{self, DAYS, MONTHS};
use super::fault::Res;
use super::functions::{day_of_year, week};
use super::value::Value;
use crate::sheets::model;
use crate::sheets::numfmt;

/// How weeks are counted: the day that starts one, where zero is Sunday, and which one is the
/// first of the year.
#[derive(Debug, Clone, Copy)]
pub struct Weeks {
    pub first_day: i32,
    pub rule: i32,
}

impl Weeks {
    pub const USUAL: Self = Self {
        first_day: 0,
        rule: 1,
    };
}

/// A value as text, in a format with a name or one made of signs.
pub fn format(value: &Value, code: &str, weeks: Weeks) -> Res<String> {
    if matches!(value, Value::Null) {
        // Only the fourth part of a format is for Null.
        let text = sections(code).get(3).map(|code| quoted(code));
        return Ok(text.map_or(String::new(), |code| {
            numfmt::format_value(&code, &model::Value::Number(0.0), false).text
        }));
    }
    if code.is_empty() {
        return Ok(to_text(value)?.to_string());
    }
    let lower = code.to_lowercase();
    if let Some(code) = date_name(&lower) {
        return Ok(match to_date(value) {
            Ok(serial) => date(serial, code, weeks),
            Err(_) => to_text(value)?.to_string(),
        });
    }
    let number = match value {
        Value::Text(text) => super::convert::parse_number(text),
        value => to_double(value).ok(),
    };
    let choose = |yes: &str, no: &str| match number {
        Some(v) => Ok((if v == 0.0 { no } else { yes }).to_owned()),
        None => Ok(to_text(value)?.to_string()),
    };
    let code = match &*lower {
        "general number" => {
            return Ok(match (value, number) {
                (Value::Text(_), Some(v)) => to_text(&Value::Double(v))?.to_string(),
                _ => to_text(value)?.to_string(),
            });
        }
        "currency" => "$#,##0.00;($#,##0.00)",
        "fixed" => "0.00",
        "standard" => "#,##0.00",
        "percent" => "0.00%",
        "scientific" => "0.00E+00",
        "yes/no" => return choose("Yes", "No"),
        "true/false" => return choose("True", "False"),
        "on/off" => return choose("On", "Off"),
        _ => code,
    };
    if is_date_code(code) && (matches!(value, Value::Date(_)) || !has_placeholder(code)) {
        if let Ok(serial) = to_date(value) {
            return Ok(date(serial, code, weeks));
        }
        return Ok(to_text(value)?.to_string());
    }
    if code.contains(['@', '&', '<', '>', '!']) && !has_placeholder(code) {
        return Ok(text(&to_text(value)?, code));
    }
    match number {
        Some(number) => Ok(number_text(value, number, code)),
        None => Ok(to_text(value)?.to_string()),
    }
}

/// The parts of a format for positive and negative numbers, zero, and Null.
fn sections(code: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let (mut is_quoted, mut is_escaped) = (false, false);
    for (at, c) in code.char_indices() {
        match c {
            _ if std::mem::take(&mut is_escaped) => {}
            '\\' => is_escaped = true,
            '"' => is_quoted = !is_quoted,
            ';' if !is_quoted => {
                out.push(&code[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    out.push(&code[start..]);
    out
}

/// A number in the part of the format that is for it. A part that is empty is the first one.
fn number_text(value: &Value, number: f64, code: &str) -> String {
    let sections = sections(code);
    let part = |at: usize| sections.get(at).copied().filter(|s| !s.is_empty());
    let own = match number {
        v if v < 0.0 => part(1),
        0.0 => part(2),
        _ => None,
    };
    let is_plain = own.is_some();
    let section = own.unwrap_or(sections[0]);
    if section.is_empty() {
        return String::new();
    }
    if let Value::Decimal(_) | Value::Currency(_) | Value::LongLong(_) = value
        && !signs(section).any(|c| matches!(c, 'e' | 'E'))
        && let Ok(exact) = to_decimal(value)
        && let Ok(text) = number::write(if is_plain { exact.abs() } else { exact }, section)
    {
        return text;
    }
    let number = if is_plain { number.abs() } else { number };
    numfmt::format_value(&quoted(section), &model::Value::Number(number), false).text
}

fn date_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "general date" => "c",
        "long date" => "dddddd",
        "medium date" => "dd-mmm-yy",
        "short date" => "ddddd",
        "long time" => "ttttt",
        "medium time" => "hh:nn AM/PM",
        "short time" => "hh:nn",
        _ => return None,
    })
}

/// The signs of a format that are not in quotation marks.
fn signs(code: &str) -> impl Iterator<Item = char> {
    let mut is_quoted = false;
    let mut is_escaped = false;
    code.chars().filter(move |c| {
        if std::mem::take(&mut is_escaped) {
            return false;
        }
        match c {
            '\\' => is_escaped = true,
            '"' => is_quoted = !is_quoted,
            _ => return !is_quoted,
        }
        false
    })
}

fn has_placeholder(code: &str) -> bool {
    signs(code).any(|c| matches!(c, '0' | '#'))
}

fn is_date_code(code: &str) -> bool {
    signs(code).any(|c| {
        matches!(
            c.to_ascii_lowercase(),
            'd' | 'm' | 'y' | 'h' | 'n' | 's' | 'q' | 'w' | 'c' | 't'
        )
    })
}

/// Puts letters in quotation marks, since the formats of cells do not take them without.
fn quoted(code: &str) -> String {
    let mut out = String::new();
    let mut chars = code.chars().peekable();
    let mut is_quoted = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                is_quoted = !is_quoted;
                out.push(c);
            }
            '\\' if !is_quoted => {
                out.push(c);
                out.extend(chars.next());
            }
            'e' | 'E' if !is_quoted && matches!(chars.peek(), Some('+' | '-')) => out.push('E'),
            c if !is_quoted && c.is_alphabetic() => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

/// Letters in the places of `@` and `&`, filled from the right unless there is a `!`.
fn text(value: &str, code: &str) -> String {
    let code = match code.split_once(';') {
        Some((_, empty)) if value.is_empty() => empty,
        Some((full, _)) => full,
        None => code,
    };
    let value = if code.contains('<') {
        value.to_lowercase()
    } else if code.contains('>') {
        value.to_uppercase()
    } else {
        value.to_owned()
    };
    let places = signs(code).filter(|c| matches!(c, '@' | '&')).count();
    if places == 0 {
        return value;
    }
    let letters: Vec<char> = value.chars().collect();
    let missing = places.saturating_sub(letters.len());
    let fills_left = signs(code).any(|c| c == '!');
    let mut letters = letters.into_iter();
    let mut out = String::new();
    let mut place = 0;
    let (mut is_quoted, mut is_escaped) = (false, false);
    for c in code.chars() {
        match c {
            _ if std::mem::take(&mut is_escaped) => out.push(c),
            '"' => is_quoted = !is_quoted,
            _ if is_quoted => out.push(c),
            '\\' => is_escaped = true,
            '<' | '>' | '!' => {}
            '@' | '&' => {
                let is_empty = !fills_left && place < missing;
                let letter = if is_empty { None } else { letters.next() };
                match letter {
                    Some(letter) => out.push(letter),
                    None if c == '@' => out.push(' '),
                    None => {}
                }
                place += 1;
                if place == places {
                    out.extend(letters.by_ref());
                }
            }
            c => out.push(c),
        }
    }
    out
}

fn date(serial: f64, code: &str, weeks: Weeks) -> String {
    let p = dates::parts(serial);
    let lower = code.to_ascii_lowercase();
    let has_half = lower.contains("am/pm") || lower.contains("a/p") || lower.contains("ampm");
    let hour = if has_half {
        (p.hour + 11) % 12 + 1
    } else {
        p.hour
    };
    let mut out = String::new();
    let mut rest = code;
    let mut follows_hour = false;
    while let Some(c) = rest.chars().next() {
        if c == '"' {
            let (inside, after) = rest[1..].split_once('"').unwrap_or((&rest[1..], ""));
            out.push_str(inside);
            rest = after;
            continue;
        }
        if c == '\\' {
            let mut chars = rest[1..].chars();
            out.extend(chars.next());
            rest = chars.as_str();
            continue;
        }
        let start = rest.get(..5).unwrap_or(rest).to_ascii_lowercase();
        let half = [
            ("am/pm", "AM", "PM"),
            ("ampm", "AM", "PM"),
            ("a/p", "A", "P"),
        ];
        if let Some((sign, am, pm)) = half.iter().find(|h| start.starts_with(h.0)) {
            let text = if p.hour < 12 { am } else { pm };
            let is_small = rest.starts_with('a');
            out.push_str(&if is_small {
                text.to_lowercase()
            } else {
                (*text).to_owned()
            });
            rest = &rest[sign.len()..];
            continue;
        }
        let letter = c.to_ascii_lowercase();
        let count = rest
            .chars()
            .take_while(|r| r.eq_ignore_ascii_case(&c))
            .count();
        let is_letter = letter.is_ascii_alphabetic();
        let mut used = count;
        let is_minute = follows_hour && letter == 'm' && count <= 2;
        let text = match (letter, count) {
            ('d', 1) => p.day.to_string(),
            ('d', 2) => format!("{:02}", p.day),
            ('d', 3) => DAYS[p.weekday as usize][..3].to_owned(),
            ('d', 4) => DAYS[p.weekday as usize].to_owned(),
            ('d', 5) => format!("{}/{}/{}", p.month, p.day, p.year),
            ('d', _) => {
                used = count.min(6);
                let (day, month) = (DAYS[p.weekday as usize], MONTHS[p.month as usize - 1]);
                format!("{day}, {month} {}, {}", p.day, p.year)
            }
            ('m' | 'n', 1) if letter == 'n' || is_minute => p.minute.to_string(),
            ('m' | 'n', _) if letter == 'n' || is_minute => format!("{:02}", p.minute),
            ('m', 1) => p.month.to_string(),
            ('m', 2) => format!("{:02}", p.month),
            ('m', 3) => MONTHS[p.month as usize - 1][..3].to_owned(),
            ('m', _) => MONTHS[p.month as usize - 1].to_owned(),
            ('y', 1) => day_of_year(serial).to_string(),
            ('y', 2) => format!("{:02}", p.year % 100),
            ('y', _) => format!("{:04}", p.year),
            ('h', 1) => hour.to_string(),
            ('h', _) => format!("{hour:02}"),
            ('s', 1) => p.second.to_string(),
            ('s', _) => format!("{:02}", p.second),
            ('q', _) => ((p.month - 1) / 3 + 1).to_string(),
            ('w', 1) => ((p.weekday as i32 + 7 - weeks.first_day) % 7 + 1).to_string(),
            ('w', _) => week(serial, weeks.first_day, weeks.rule).to_string(),
            ('c', _) => dates::to_text(serial),
            ('t', 5..) => {
                used = 5;
                let half = if p.hour < 12 { "AM" } else { "PM" };
                format!(
                    "{}:{:02}:{:02} {half}",
                    (p.hour + 11) % 12 + 1,
                    p.minute,
                    p.second
                )
            }
            _ => {
                used = 1;
                c.to_string()
            }
        };
        if is_letter {
            follows_hour = letter == 'h';
        }
        out.push_str(&text);
        rest = &rest[c.len_utf8() * used..];
    }
    out
}
