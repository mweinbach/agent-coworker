//! Reads what a person types into a cell, the way Excel does.

use super::model::{ErrorKind, Value};
use super::numfmt::{NumberFormat, date_parts, full_precision, serial_from_date};

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Empty,
    /// Without the equals sign.
    Formula(String),
    /// A value, and the number format it suggests for a cell that has none.
    Value(Value, Option<&'static str>),
    Text(String),
}

/// Longest text a cell can hold.
pub const MAX_CELL_CHARS: usize = 32_767;

/// Reads text typed into a cell that has a number format. A cell for text keeps it as it is, and a
/// percent cell takes 7 as 7%. Numbers below 1 stay what they are there, so 0.07 is 7% as well.
pub fn parse_typed(raw: &str, format: &str, date1904: bool) -> Input {
    let format = NumberFormat::cached(format);
    if format.is_text() && !raw.is_empty() {
        return Input::Text(raw.strip_prefix('\'').unwrap_or(raw).to_owned());
    }
    match parse_input(raw, date1904) {
        Input::Value(Value::Number(v), None | Some("#,##0" | "#,##0.00"))
            if format.is_percent() && v.abs() >= 1.0 =>
        {
            Input::Value(Value::Number(v / 100.0), None)
        }
        input => input,
    }
}

pub fn parse_input(raw: &str, date1904: bool) -> Input {
    if raw.is_empty() {
        return Input::Empty;
    }
    if let Some(text) = raw.strip_prefix('\'') {
        return Input::Text(text.to_owned());
    }
    let trimmed = raw.trim();
    if let Some(formula) = trimmed.strip_prefix('=')
        && !formula.trim().is_empty()
    {
        return Input::Formula(formula.trim().to_owned());
    }
    if trimmed.eq_ignore_ascii_case("true") || trimmed.eq_ignore_ascii_case("false") {
        let value = Value::Bool(trimmed.eq_ignore_ascii_case("true"));
        return Input::Value(value, None);
    }
    if let Some(error) = ErrorKind::parse(trimmed) {
        return Input::Value(Value::Error(error), None);
    }
    if let Some((number, format)) = parse_number(trimmed) {
        return Input::Value(Value::Number(number), format);
    }
    if let Some((serial, format)) = parse_date_time(trimmed, date1904) {
        return Input::Value(Value::Number(serial), Some(format));
    }
    Input::Text(raw.to_owned())
}

/// A number with optional sign, currency, thousands separators, percent, or parentheses.
pub fn parse_number(text: &str) -> Option<(f64, Option<&'static str>)> {
    let mut rest = text.trim();
    let mut negative = false;
    if let Some(inner) = rest.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
        negative = true;
        rest = inner.trim();
    }
    let mut currency = false;
    for _ in 0..2 {
        if let Some(r) = rest.strip_prefix('-').filter(|_| !negative) {
            negative = true;
            rest = r.trim_start();
        } else if let Some(r) = rest.strip_prefix('+') {
            rest = r.trim_start();
        }
        if let Some(r) = rest.strip_prefix('$').filter(|_| !currency) {
            currency = true;
            rest = r.trim_start();
        }
    }
    let percent = rest.ends_with('%');
    if percent {
        rest = rest[..rest.len() - 1].trim_end();
    }
    if !rest.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        || !rest
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b',' | b'e' | b'E' | b'+' | b'-'))
    {
        return None;
    }
    let (whole, tail) = rest.split_at(rest.find(['.', 'e', 'E']).unwrap_or(rest.len()));
    let grouped = whole.contains(',');
    if grouped {
        let groups: Vec<&str> = whole.split(',').collect();
        if groups[0].is_empty() || groups[0].len() > 3 || groups[1..].iter().any(|g| g.len() != 3) {
            return None;
        }
    }
    if tail.contains(',') {
        return None;
    }
    let mut value: f64 = format!("{}{tail}", whole.replace(',', "")).parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    if percent {
        value /= 100.0;
    }
    if negative {
        value = -value;
    }
    let decimals = tail.starts_with('.');
    let format = match (percent, currency, grouped) {
        (true, ..) if decimals => Some("0.00%"),
        (true, ..) => Some("0%"),
        (_, true, _) if decimals => Some("$#,##0.00"),
        (_, true, _) => Some("$#,##0"),
        (_, _, true) if decimals => Some("#,##0.00"),
        (_, _, true) => Some("#,##0"),
        _ if tail.contains(['e', 'E']) => Some("0.00E+00"),
        _ => None,
    };
    Some((value, format))
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

fn month_by_name(word: &str) -> Option<u32> {
    let word = word.trim_end_matches('.').to_ascii_lowercase();
    if word.len() < 3 {
        return None;
    }
    const FULL: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let at = MONTHS.iter().zip(FULL).position(|(short, full)| {
        word == *short || word == full || (word == "sept" && *short == "sep")
    })?;
    Some(at as u32 + 1)
}

fn small(text: &str, max_len: usize) -> Option<u32> {
    if text.is_empty() || text.len() > max_len || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn full_year(text: &str) -> Option<i64> {
    let year = i64::from(small(text, 4)?);
    match text.len() {
        // Excel puts 30 to 99 in the last century.
        1 | 2 => Some(if year < 30 { 2000 + year } else { 1900 + year }),
        4 => Some(year),
        _ => None,
    }
}

fn valid_date(year: i64, month: u32, day: u32, date1904: bool) -> Option<f64> {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    let first = if date1904 { 1904 } else { 1900 };
    ((first..=9999).contains(&year) && (1..=days).contains(&day))
        .then(|| serial_from_date(year, month, day, date1904))
}

/// Year first with dashes or slashes, month first with slashes, or a month's name.
fn parse_date(text: &str, date1904: bool) -> Option<(f64, &'static str)> {
    let separators: &[char] = &['-', '/', ' ', ','];
    let parts: Vec<&str> = text.split(separators).filter(|p| !p.is_empty()).collect();
    let [a, b, c] = parts[..] else { return None };
    let slashes = text.matches('/').count() == 2;
    let dashes = text.matches('-').count() == 2;
    if a.len() == 4 && (slashes || dashes) {
        let serial = valid_date(full_year(a)?, small(b, 2)?, small(c, 2)?, date1904)?;
        return Some((serial, "yyyy-mm-dd"));
    }
    if (slashes || dashes) && !text.contains(' ') {
        if let (Some(month), Some(day)) = (small(a, 2), small(b, 2)) {
            return Some((valid_date(full_year(c)?, month, day, date1904)?, "m/d/yyyy"));
        }
        let serial = valid_date(full_year(c)?, month_by_name(b)?, small(a, 2)?, date1904)?;
        return Some((serial, "d-mmm-yy"));
    }
    if slashes || dashes || c.len() != 4 {
        return None;
    }
    let (month, day) = match (month_by_name(a), month_by_name(b)) {
        (Some(month), None) => (month, small(b, 2)?),
        (None, Some(month)) => (month, small(a, 2)?),
        _ => return None,
    };
    Some((valid_date(full_year(c)?, month, day, date1904)?, "d-mmm-yy"))
}

/// Hours and minutes, with optional seconds and AM or PM, as part of a day.
fn parse_time(text: &str) -> Option<(f64, &'static str)> {
    let lower = text.to_ascii_lowercase();
    let half = ["am", "pm"].iter().position(|h| lower.ends_with(h));
    let digits = if half.is_some() {
        lower[..lower.len() - 2].trim_end()
    } else {
        &lower
    };
    let parts: Vec<&str> = digits.split(':').collect();
    let (hours, minutes, seconds) = match parts[..] {
        [h, m] => (small(h, 2)?, small(m, 2)?, 0.0),
        [h, m, s] => {
            let valid = s.bytes().all(|b| b.is_ascii_digit() || b == b'.');
            let seconds: f64 = s.parse().ok().filter(|_| valid)?;
            (small(h, 2)?, small(m, 2)?, seconds)
        }
        _ => return None,
    };
    if minutes > 59 || !(0.0..60.0).contains(&seconds) {
        return None;
    }
    let hours = match half {
        Some(half) if (1..=12).contains(&hours) => hours % 12 + 12 * half as u32,
        None if hours < 24 => hours,
        _ => return None,
    };
    let format = match (half.is_some(), parts.len()) {
        (true, 2) => "h:mm AM/PM",
        (true, _) => "h:mm:ss AM/PM",
        (false, 2) => "h:mm",
        (false, _) => "h:mm:ss",
    };
    let total = f64::from(hours * 3600 + minutes * 60) + seconds;
    Some((total / 86_400.0, format))
}

/// A date, a time, or both, in the 1900 system or the one that starts in 1904.
pub fn parse_date_time(text: &str, date1904: bool) -> Option<(f64, &'static str)> {
    let text = text.trim();
    if !text.is_ascii() || text.len() > 40 || !text.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(found) = parse_date(text, date1904).or_else(|| parse_time(text)) {
        return Some(found);
    }
    let split = text
        .match_indices([' ', 'T'])
        .find(|(i, _)| text[i + 1..].contains(':') && !text[..*i].contains(':'))?
        .0;
    let (date, _) = parse_date(text[..split].trim_end(), date1904)?;
    let time = text[split + 1..].trim_end_matches('Z').trim();
    let (time, _) = parse_time(time)?;
    let format = if text.starts_with(|c: char| c.is_ascii_digit()) && text.as_bytes()[4] == b'-' {
        "yyyy-mm-dd h:mm"
    } else {
        "m/d/yyyy h:mm"
    };
    Some((date + time, format))
}

/// How a number is typed into a cell for dates or percentages, or none when digits are all it takes.
pub fn formatted_input(value: f64, format: &NumberFormat, date1904: bool) -> Option<String> {
    if format.is_date() {
        date_input(value, date1904)
    } else {
        format
            .is_percent()
            .then(|| format!("{}%", full_precision(value * 100.0)))
    }
}

/// A serial as a date or time that `parse_input` reads back to the same value.
pub fn date_input(serial: f64, date1904: bool) -> Option<String> {
    let parts = date_parts(serial, date1904, 0)?;
    let days = serial.floor();
    let exact = ((serial - days) * 86_400.0).round() / 86_400.0 + days;
    if (exact - serial).abs() > 1e-9 || parts.day == 0 && days != 0.0 {
        return None;
    }
    let date = format!("{:04}-{:02}-{:02}", parts.year, parts.month, parts.day);
    let time = format!("{:02}:{:02}:{:02}", parts.hour, parts.minute, parts.second);
    Some(if serial == days && days != 0.0 {
        date
    } else if days == 0.0 {
        time
    } else {
        format!("{date} {time}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(raw: &str) -> Option<(f64, Option<&'static str>)> {
        match parse_input(raw, false) {
            Input::Value(Value::Number(v), format) => Some((v, format)),
            _ => None,
        }
    }

    #[test]
    fn numbers_bring_their_format() {
        assert_eq!(number("-12.5"), Some((-12.5, None)));
        assert_eq!(number(".5"), Some((0.5, None)));
        assert_eq!(number("$1,234.50"), Some((1234.5, Some("$#,##0.00"))));
        assert_eq!(number("-$5"), Some((-5.0, Some("$#,##0"))));
        assert_eq!(number("(1,000)"), Some((-1000.0, Some("#,##0"))));
        assert_eq!(number("25%"), Some((0.25, Some("0%"))));
        assert_eq!(number("1.5e3"), Some((1500.0, Some("0.00E+00"))));
        for text in [
            "1,23",
            "1.2.3",
            "12 apples",
            "1-2",
            "e5",
            "١٢٣",
            "１２３",
            "--5",
            "inf",
            "NaN",
        ] {
            assert_eq!(parse_input(text, false), Input::Text(text.into()), "{text}");
        }
    }

    #[test]
    fn dates_and_times_become_serials() {
        for text in [
            "2023-03-15",
            "3/15/2023",
            "3/15/23",
            "15-Mar-2023",
            "Mar 15, 2023",
            "15 March 2023",
        ] {
            assert_eq!(number(text).map(|n| n.0), Some(45_000.0), "{text}");
        }
        assert_eq!(
            number("2023-03-15 12:00"),
            Some((45_000.5, Some("yyyy-mm-dd h:mm")))
        );
        assert_eq!(number("6:00 PM"), Some((0.75, Some("h:mm AM/PM"))));
        for text in [
            "2023-02-30",
            "13/13/2023",
            "25:00",
            "1/2",
            "555-12-1234",
            "10-20-30-40",
            "May",
        ] {
            assert_eq!(parse_input(text, false), Input::Text(text.into()), "{text}");
        }
        for serial in [45_000.0, 45_000.75, 0.5] {
            let text = date_input(serial, false).unwrap();
            assert_eq!(number(&text).map(|n| n.0), Some(serial), "{text}");
        }
    }

    #[test]
    fn formulas_and_forced_text() {
        assert_eq!(parse_input("=A1+1", false), Input::Formula("A1+1".into()));
        assert_eq!(parse_input("=", false), Input::Text("=".into()));
        assert_eq!(parse_input("'007", false), Input::Text("007".into()));
        assert_eq!(
            parse_input("true", false),
            Input::Value(Value::Bool(true), None)
        );
        assert_eq!(
            parse_input("#N/A", false),
            Input::Value(Value::Error(ErrorKind::Na), None)
        );
    }
}
