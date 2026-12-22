//! Range.TextToColumns: splits texts at signs or at fixed places.

use std::collections::HashMap;

use super::super::book::Written;
use super::super::convert::to_long;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::Range;
use crate::sheets::model::MAX_COLS;
use crate::sheets::numfmt::serial_from_date;

const FIXED: i32 = 2;
/// How a part is read: as text, or not at all.
const TEXT: i32 = 2;
const SKIP: i32 = 9;

/// Which number is the thousands sign and which the decimal one.
struct Signs {
    decimal: char,
    thousands: char,
    has_minus_behind: bool,
}

/// The order of day, month, and year for the kinds 3 to 8 and 10.
fn date_order(kind: i32) -> Option<[usize; 3]> {
    // Where the year, the month, and the day are.
    Some(match kind {
        3 => [2, 0, 1],
        4 => [2, 1, 0],
        5 => [0, 1, 2],
        6 => [1, 0, 2],
        7 => [1, 2, 0],
        8 => [0, 2, 1],
        10 => [0, 1, 2],
        _ => return None,
    })
}

/// Reads a date whose parts are in a known order, such as 31.12.2024 or 311224.
fn read_date(text: &str, order: [usize; 3], date1904: bool) -> Option<f64> {
    let text = text.trim();
    let mut parts: Vec<&str> = text
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .collect();
    if let [digits] = parts[..]
        && matches!(digits.len(), 6 | 8)
    {
        let year = digits.len() - 4;
        parts.clear();
        let mut at = 0;
        for place in 0..3 {
            let size = if order[0] == place { year } else { 2 };
            parts.push(&digits[at..at + size]);
            at += size;
        }
    }
    let [_, _, _] = parts[..] else { return None };
    let number = |at: usize| parts[order[at]].parse::<i64>().ok();
    let (mut year, month, day) = (number(0)?, number(1)?, number(2)?);
    if year < 100 {
        year += if year < 30 { 2000 } else { 1900 };
    }
    if !(1900..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let first = serial_from_date(year, month as u32, 1, date1904);
    let next = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month as u32 + 1)
    };
    let days = serial_from_date(next.0, next.1, 1, date1904) - first;
    (day as f64 <= days).then_some(first + day as f64 - 1.0)
}

/// Writes a number with other signs in the usual way, or leaves the text as it is.
fn plain_number(text: String, signs: &Signs) -> String {
    let mut own = text.trim().to_owned();
    if signs.has_minus_behind
        && let Some(number) = own.strip_suffix('-')
        && number.starts_with(|c: char| c.is_ascii_digit())
    {
        own = format!("-{number}");
    }
    if (signs.decimal, signs.thousands) != ('.', ',') {
        let is_number = |c: char| {
            c.is_ascii_digit() || c == signs.decimal || c == signs.thousands || "+-".contains(c)
        };
        if own.chars().all(is_number) && own.contains(|c: char| c.is_ascii_digit()) {
            let kept = own.chars().filter(|c| *c != signs.thousands);
            own = kept
                .map(|c| if c == signs.decimal { '.' } else { c })
                .collect();
        }
    }
    if own.parse::<f64>().is_ok() {
        own
    } else {
        text
    }
}

fn at_signs(text: &str, signs: &[char], quote: Option<char>, joins: bool) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut is_quoted = false;
    let mut after_sign = false;
    for c in text.chars() {
        let part_is_empty = parts.last().is_none_or(String::is_empty);
        if Some(c) == quote && (is_quoted || part_is_empty) {
            is_quoted = !is_quoted;
        } else if signs.contains(&c) && !is_quoted {
            if !(joins && after_sign) {
                parts.push(String::new());
            }
            after_sign = true;
            continue;
        } else if let Some(part) = parts.last_mut() {
            part.push(c);
        }
        after_sign = false;
    }
    parts
}

fn at_places(text: &str, starts: &[usize]) -> Vec<String> {
    let letters: Vec<char> = text.chars().collect();
    let ends = starts.iter().skip(1).copied().chain([usize::MAX]);
    let parts = starts.iter().zip(ends).map(|(start, end)| {
        let end = end.min(letters.len());
        let part = letters.get(*start..end).unwrap_or_default();
        part.iter().collect::<String>().trim().to_owned()
    });
    parts.collect()
}

impl Machine<'_> {
    pub(super) fn text_to_columns(&mut self, range: &Range, args: &Args) -> Res {
        let names = [
            "destination",
            "datatype",
            "textqualifier",
            "consecutivedelimiter",
            "tab",
            "semicolon",
            "comma",
            "space",
            "other",
            "otherchar",
            "fieldinfo",
            "decimalseparator",
            "thousandsseparator",
            "trailingminusnumbers",
        ];
        let values = args.bind(names)?;
        let [
            target,
            kind,
            qualifier,
            joins,
            tab,
            semicolon,
            comma,
            space,
            other,
            other_char,
            fields,
            decimal,
            thousands,
            minus,
        ] = &values;
        let is_fixed = self.long(kind, 1)? == FIXED;
        let mut signs = Vec::new();
        for (value, sign) in [(tab, '\t'), (semicolon, ';'), (comma, ','), (space, ' ')] {
            if self.truth(value, false)? {
                signs.push(sign);
            }
        }
        if self.truth(other, false)? {
            signs.extend(self.text(other_char)?.chars().next());
        }
        let quote = match self.long(qualifier, 1)? {
            1 => Some('"'),
            2 => Some('\''),
            _ => None,
        };
        let joins = self.truth(joins, false)?;
        let mut sign = |value: &Value, usual: char| -> Res<char> {
            if value.is_missing() {
                return Ok(usual);
            }
            Ok(self.text(value)?.chars().next().unwrap_or(usual))
        };
        let numbers = Signs {
            decimal: sign(decimal, '.')?,
            thousands: sign(thousands, ',')?,
            has_minus_behind: self.truth(minus, true)?,
        };
        // How each part is read, by its number or by the place where it starts.
        let mut kinds: HashMap<usize, i32> = HashMap::new();
        let mut starts = Vec::new();
        if let Value::Array(list) = self.plain(fields.clone())? {
            for (i, item) in list.values().iter().enumerate() {
                let (place, kind) = match item {
                    Value::Array(pair) => match pair.values() {
                        [place, kind] => (to_long(place)?, to_long(kind)?),
                        _ => return Err(Fault::new(5)),
                    },
                    kind => (i as i32 + 1, to_long(kind)?),
                };
                let place = usize::try_from(place).map_err(|_| Fault::new(5))?;
                let number = if is_fixed {
                    starts.len()
                } else {
                    place.wrapping_sub(1)
                };
                kinds.insert(number, kind);
                starts.push(place);
            }
        }
        if is_fixed && !starts.is_sorted() || is_fixed && starts.is_empty() {
            return Err(Fault::excel(
                "Say where the columns start, as in FieldInfo:=Array(Array(0, 1), Array(5, 1)).",
            ));
        }
        let area = self.used_part(range.sheet, range.first()?)?;
        if area.cols() != 1 {
            return Err(Fault::excel("Only one column can be split at a time."));
        }
        let target = if target.is_missing() {
            range.clone()
        } else {
            self.range_argument(target)?
        };
        let first = target.first()?;
        let date1904 = self.excel.book.model.date1904;
        for row in area.top..=area.bottom {
            self.tick()?;
            let value = self.cell_value(range.sheet, row, area.left, false)?;
            if matches!(value, Value::Empty) {
                continue;
            }
            let text = self.text(&value)?;
            let parts = if is_fixed {
                at_places(&text, &starts)
            } else {
                at_signs(&text, &signs, quote, joins)
            };
            let mut col = first.left;
            for (i, part) in parts.into_iter().enumerate() {
                let kind = kinds.get(&i).copied().unwrap_or(1);
                if kind == SKIP {
                    continue;
                }
                if col >= MAX_COLS {
                    break;
                }
                let date = date_order(kind).and_then(|order| read_date(&part, order, date1904));
                let new = match date {
                    Some(date) => Written::Number(date, Some("m/d/yyyy".into())),
                    None if part.is_empty() => Written::Empty,
                    None if kind == TEXT => Written::Text(part),
                    None => Written::Typed(plain_number(part, &numbers)),
                };
                let row = first.top + (row - area.top);
                self.excel.book.write(target.sheet, row, col, new)?;
                col += 1;
            }
        }
        Ok(Value::Bool(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_read_in_the_given_order() {
        let day = |text: &str, kind: i32| read_date(text, date_order(kind).unwrap(), false);
        let expected = Some(serial_from_date(2024, 12, 31, false));
        assert_eq!(day("31.12.2024", 4), expected);
        assert_eq!(day("12/31/24", 3), expected);
        assert_eq!(day("20241231", 5), expected);
        assert_eq!(day("311224", 4), expected);
        assert_eq!(day("31.12.2024", 3), None);
        assert_eq!(day("30.02.2024", 4), None);
    }

    #[test]
    fn numbers_with_other_signs_are_understood() {
        let german = Signs {
            decimal: ',',
            thousands: '.',
            has_minus_behind: true,
        };
        let read = |text: &str| plain_number(text.to_owned(), &german);
        assert_eq!(read("1.234,5-"), "-1234.5");
        assert_eq!(read("A-"), "A-");
        assert_eq!(read("1.2.2024 x"), "1.2.2024 x");
    }
}
