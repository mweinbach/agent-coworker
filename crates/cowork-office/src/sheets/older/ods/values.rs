//! Lengths, dates, and colors the way OpenDocument files write them.

use crate::sheets::xml::Element;

const DAY: f64 = 86_400.0;

/// A length such as `2.54cm` in points.
pub fn points(text: &str) -> Option<f64> {
    let text = text.trim();
    let unit = text.find(|c: char| c.is_ascii_alphabetic())?;
    let value: f64 = text[..unit].parse().ok()?;
    let factor = match &text[unit..] {
        "pt" => 1.0,
        "in" | "inch" => 72.0,
        "cm" => 72.0 / 2.54,
        "mm" => 7.2 / 2.54,
        "pc" => 12.0,
        "px" => 0.75,
        _ => return None,
    };
    Some(value * factor).filter(|p| p.abs() < 1e8)
}

/// `150%` as 1.5.
pub fn share(text: &str) -> Option<f64> {
    let number: f64 = text.trim().strip_suffix('%')?.parse().ok()?;
    Some(number / 100.0).filter(|s| s.abs() < 1_000.0)
}

/// How often a cell, a row, or a column is repeated.
pub fn repeat(e: &Element, name: &str) -> u32 {
    let count = e.attr(name).and_then(|v| v.trim().parse::<u32>().ok());
    count.unwrap_or(1).max(1)
}

/// A duration such as `PT10H30M00S` as a part of a day.
pub fn duration(text: &str) -> Option<f64> {
    let (sign, text) = text.strip_prefix('-').map_or((1.0, text), |t| (-1.0, t));
    let text = text.strip_prefix('P')?;
    let (days, time) = text.split_once('T').unwrap_or((text, ""));
    let mut total = 0.0;
    let mut number = String::new();
    for (part, units) in [
        (days, &[('D', DAY)][..]),
        (time, &[('H', 3600.0), ('M', 60.0), ('S', 1.0)][..]),
    ] {
        for c in part.chars() {
            if c.is_ascii_digit() || matches!(c, '.' | ',') {
                number.push(if c == ',' { '.' } else { c });
                continue;
            }
            let unit = units.iter().find(|u| u.0 == c)?;
            total += number.parse::<f64>().ok()? * unit.1;
            number.clear();
        }
    }
    Some(sign * total / DAY).filter(|v| v.is_finite())
}

/// Days from the first of March of the year zero, which puts leap days at the end of a year.
fn day_number(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let month = (month + 9) % 12;
    365 * year + year.div_euclid(4) - year.div_euclid(100)
        + year.div_euclid(400)
        + (153 * month + 2) / 5
        + day
        - 1
}

/// A date with or without a time, as the number that a workbook has for it.
pub fn date(text: &str, date1904: bool) -> Option<f64> {
    let (day, time) = text.trim().split_once('T').unwrap_or((text.trim(), ""));
    let mut parts = day.splitn(3, '-').map(|p| p.parse::<i64>().ok());
    let [year, month, date] = [parts.next()??, parts.next()??, parts.next()??];
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&date) {
        return None;
    }
    let mut seconds = 0.0;
    let time = time.trim_end_matches('Z');
    for (part, unit) in time.splitn(3, ':').zip([3600.0, 60.0, 1.0]) {
        if !part.is_empty() {
            seconds += part.replace(',', ".").parse::<f64>().ok()? * unit;
        }
    }
    let start = if date1904 {
        day_number(1904, 1, 1)
    } else {
        day_number(1899, 12, 30)
    };
    let mut days = day_number(year, month, date) - start;
    // Excel counts a leap day in 1900 that never was.
    if !date1904 && (1..=60).contains(&days) {
        days -= 1;
    }
    let value = days as f64 + seconds / DAY;
    (value >= 0.0 && value.is_finite()).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_durations_are_parts_of_a_day() {
        assert_eq!(duration("PT12H00M00S"), Some(0.5));
        assert_eq!(duration("-P1DT6H"), Some(-1.25));
        assert_eq!(duration("PTxS"), None);
    }

    #[test]
    fn dates_are_days_as_excel_counts_them() {
        assert_eq!(date("2024-03-01", false), Some(45_352.0));
        assert_eq!(date("2024-03-01T18:00:00", false), Some(45_352.75));
        assert_eq!(date("2024-03-01", true), Some(43_890.0));
        assert_eq!(date("1900-01-01", false), Some(1.0));
        assert_eq!(date("1900-03-01", false), Some(61.0));
        assert_eq!(date("1899-12-30T06:00:00", false), Some(0.25));
        assert_eq!(date("1850-01-01", false), None);
        assert_eq!(date("2024-13-01", false), None);
    }
}
