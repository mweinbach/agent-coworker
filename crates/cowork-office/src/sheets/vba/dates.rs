//! Dates as VBA counts them: days since December 30, 1899, with the time as a fraction.

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, Timelike};

const FIRST: f64 = -657_434.0;
const LAST: f64 = 2_958_466.0;
pub const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
pub const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// A date and time in its parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parts {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    /// Zero is Sunday.
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

fn epoch() -> NaiveDate {
    NaiveDate::from_ymd_opt(1899, 12, 30).unwrap_or_default()
}

pub fn is_valid(serial: f64) -> bool {
    (FIRST..LAST).contains(&serial)
}

pub fn parts(serial: f64) -> Parts {
    let serial = if is_valid(serial) { serial } else { 0.0 };
    // Before the first day, the fraction still counts forward.
    let mut day = serial.trunc() as i64;
    let mut seconds = (serial.fract().abs() * 86_400.0).round() as u32;
    if seconds >= 86_400 {
        seconds -= 86_400;
        day += if serial < 0.0 { -1 } else { 1 };
    }
    let date = epoch() + chrono::Duration::days(day);
    Parts {
        year: date.year(),
        month: date.month(),
        day: date.day(),
        weekday: date.weekday().num_days_from_sunday(),
        hour: seconds / 3600,
        minute: seconds / 60 % 60,
        second: seconds % 60,
    }
}

fn serial_of(date: NaiveDate) -> f64 {
    date.signed_duration_since(epoch()).num_days() as f64
}

/// A date from numbers that may run over, such as month 13.
pub fn from_parts(year: i64, month: i64, day: i64) -> Option<f64> {
    let year = match year {
        0..=29 => year + 2000,
        30..=99 => year + 1900,
        _ => year,
    };
    if ![year, month, day].iter().all(|v| v.abs() < 1_000_000) {
        return None;
    }
    let months = year * 12 + month - 1;
    let first = NaiveDate::from_ymd_opt(
        i32::try_from(months.div_euclid(12)).ok()?,
        months.rem_euclid(12) as u32 + 1,
        1,
    )?;
    Some(serial_of(first) + day as f64 - 1.0).filter(|v| is_valid(*v))
}

/// Puts a time next to a day, whose sign decides which way the fraction goes.
pub fn with_time(day: f64, seconds: f64) -> f64 {
    let time = seconds / 86_400.0;
    if day < 0.0 { day - time } else { day + time }
}

pub fn now() -> f64 {
    from_clock(Local::now().naive_local())
}

pub fn from_clock(now: NaiveDateTime) -> f64 {
    with_time(
        serial_of(now.date()),
        f64::from(now.num_seconds_from_midnight()),
    )
}

/// Adds months and keeps the day, or takes the last day of a shorter month.
pub fn add_months(serial: f64, months: i64) -> Option<f64> {
    let p = parts(serial);
    let all = i64::from(p.year) * 12 + i64::from(p.month) - 1 + months;
    let (year, month) = (all.div_euclid(12), all.rem_euclid(12) + 1);
    if !(100..=9999).contains(&year) {
        return None;
    }
    let last = parts(from_parts(year, month + 1, 0)?).day;
    let day = from_parts(year, month, i64::from(p.day.min(last)))?;
    Some(with_time(day, serial.fract().abs() * 86_400.0))
}

fn time_text(p: Parts) -> String {
    let half = if p.hour < 12 { "AM" } else { "PM" };
    let hour = (p.hour + 11) % 12 + 1;
    format!("{hour}:{:02}:{:02} {half}", p.minute, p.second)
}

/// A date as text, the way a computer set to English (United States) writes it.
pub fn to_text(serial: f64) -> String {
    let p = parts(serial);
    let has_time = (p.hour, p.minute, p.second) != (0, 0, 0);
    let date = format!("{}/{}/{}", p.month, p.day, p.year);
    match (serial.trunc() == 0.0, has_time) {
        (true, _) => time_text(p),
        (false, true) => format!("{date} {}", time_text(p)),
        (false, false) => date,
    }
}

/// Reads a date, a time, or both. The month comes first unless that is impossible.
pub fn parse(text: &str) -> Option<f64> {
    let text = text.trim();
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == ':' || c == '.';
    if text.len() > 60 || text.chars().any(|c| !is_word(c) && !" ,/-".contains(c)) {
        return None;
    }
    let mut time = None;
    let mut half = None;
    let mut parts: Vec<&str> = Vec::new();
    for word in text.split([' ', ',', '/', '-']).filter(|w| !w.is_empty()) {
        let lower = word.to_ascii_lowercase();
        let (clock, end) = match lower
            .strip_suffix("am")
            .or_else(|| lower.strip_suffix("pm"))
        {
            Some(rest) => (rest, Some(lower.ends_with("pm"))),
            None => (lower.as_str(), None),
        };
        if end.is_some() && (clock.is_empty() || clock.starts_with(|c: char| c.is_ascii_digit())) {
            half = end;
            if clock.is_empty() {
                // The hour can stand alone, as in `4 PM`.
                if time.is_none() {
                    time = Some(read_time(parts.pop()?)?);
                }
                continue;
            }
        }
        if clock.contains(':') || (end.is_some() && half.is_some()) {
            if time.replace(read_time(clock)?).is_some() {
                return None;
            }
        } else if DAYS
            .iter()
            .any(|d| lower == d.to_ascii_lowercase() || lower == d[..3].to_ascii_lowercase())
        {
            // The name of the day adds nothing.
        } else {
            parts.push(word);
        }
    }
    let mut seconds = time;
    if let Some(is_pm) = half {
        let time = seconds.as_mut()?;
        let hour = (*time / 3600.0).floor();
        if !(1.0..13.0).contains(&hour) {
            return None;
        }
        *time += 3600.0 * (hour % 12.0 + if is_pm { 12.0 } else { 0.0 } - hour);
    }
    if parts.is_empty() {
        return seconds.map(|s| s / 86_400.0);
    }
    Some(with_time(read_date(&parts)?, seconds.unwrap_or(0.0)))
}

fn read_time(text: &str) -> Option<f64> {
    let mut seconds = 0.0;
    let mut unit = 3600.0;
    for (i, part) in text.split(':').enumerate() {
        let limit = if i == 0 { 24.0 } else { 60.0 };
        let v: f64 = part.parse().ok().filter(|v| (0.0..limit).contains(v))?;
        if i > 2 {
            return None;
        }
        seconds += v * unit;
        unit /= 60.0;
    }
    Some(seconds)
}

fn read_date(parts: &[&str]) -> Option<f64> {
    let month_of = |word: &str| {
        let word = word.trim_end_matches('.').to_ascii_lowercase();
        let mut names = MONTHS.iter().map(|m| m.to_ascii_lowercase());
        names
            .position(|m| word.len() >= 3 && m.starts_with(&word))
            .map(|m| m as i64 + 1)
    };
    let number = |word: &str| word.parse::<i64>().ok().filter(|_| word.len() <= 4);
    let year_now = i64::from(Local::now().year());
    let (year, month, day) = match parts {
        [a, b, c] => match (month_of(a), month_of(b)) {
            (Some(month), None) => (number(c)?, month, number(b)?),
            (None, Some(month)) if a.len() == 4 => (number(a)?, month, number(c)?),
            (None, Some(month)) => (number(c)?, month, number(a)?),
            _ if a.len() == 4 => (number(a)?, number(b)?, number(c)?),
            _ => {
                let (a, b) = (number(a)?, number(b)?);
                let (month, day) = if a > 12 { (b, a) } else { (a, b) };
                (number(c)?, month, day)
            }
        },
        [a, b] => match (month_of(a), month_of(b)) {
            (Some(month), None) if number(b)? > 31 => (number(b)?, month, 1),
            (Some(month), None) => (year_now, month, number(b)?),
            (None, Some(month)) => (year_now, month, number(a)?),
            _ => {
                let (a, b) = (number(a)?, number(b)?);
                if b > 31 { (b, a, 1) } else { (year_now, a, b) }
            }
        },
        _ => return None,
    };
    if !(1..=12).contains(&month) || day < 1 {
        return None;
    }
    let serial = from_parts(year, month, day)?;
    (i64::from(self::parts(serial).month) == month).then_some(serial)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_read_and_written() {
        for (text, back) in [
            ("1/31/2026", "1/31/2026"),
            ("2026-01-31 14:05", "1/31/2026 2:05:00 PM"),
            ("31 January 2026", "1/31/2026"),
            ("Jan 5, 2026 9:30 am", "1/5/2026 9:30:00 AM"),
            ("31/1/26", "1/31/2026"),
            ("12:00 AM", "12:00:00 AM"),
            ("6:15:20 PM", "6:15:20 PM"),
            ("12/30/1899 6:00", "6:00:00 AM"),
            ("1/1/1800", "1/1/1800"),
        ] {
            assert_eq!(parse(text).map(to_text).as_deref(), Some(back), "{text}");
        }
        for bad in [
            "",
            "abc",
            "2/30/2026",
            "13/13/2026",
            "25:00",
            "1234",
            "1.5",
            "é",
            "1/2/3/4",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(parse("3/1/1900"), Some(61.0));
        assert_eq!(
            add_months(parse("1/31/2024").unwrap(), 1),
            parse("2/29/2024")
        );
    }
}
