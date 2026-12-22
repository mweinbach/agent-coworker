//! Writes numbers that have more digits than a Double into the places of a format.

use super::super::decimal::{Decimal, Rounding};
use super::super::fault::Res;

#[derive(Debug, PartialEq)]
enum Part {
    Sign(char),
    /// A place for a digit, and whether it shows a zero when there is none.
    Place(bool),
    Point,
}

/// The places of a format, and what it does to the number.
struct Layout {
    parts: Vec<Part>,
    has_groups: bool,
    percents: u32,
    thousands: u32,
}

impl Layout {
    fn read(code: &str) -> Self {
        let mut layout = Self {
            parts: Vec::new(),
            has_groups: false,
            percents: 0,
            thousands: 0,
        };
        let mut chars = code.chars();
        // Commas after a place separate groups when another place comes after them, and else they
        // divide by a thousand.
        let mut commas = 0;
        let (mut has_point, mut is_quoted) = (false, false);
        while let Some(c) = chars.next() {
            if is_quoted && c != '"' {
                layout.parts.push(Part::Sign(c));
                continue;
            }
            match c {
                ',' if layout
                    .parts
                    .last()
                    .is_some_and(|p| matches!(p, Part::Place(_))) =>
                {
                    commas += 1;
                    continue;
                }
                '0' | '#' => {
                    layout.has_groups |= commas > 0 && !has_point;
                    commas = 0;
                    layout.parts.push(Part::Place(c == '0'));
                    continue;
                }
                _ => {}
            }
            layout.thousands += std::mem::take(&mut commas);
            match c {
                '"' => is_quoted = !is_quoted,
                '\\' => layout.parts.extend(chars.next().map(Part::Sign)),
                '.' if !has_point => {
                    has_point = true;
                    layout.parts.push(Part::Point);
                }
                c => {
                    layout.percents += u32::from(c == '%');
                    layout.parts.push(Part::Sign(c));
                }
            }
        }
        layout.thousands += commas;
        layout
    }
}

/// A number in one section of a format that has no exponent in it.
pub fn write(value: Decimal, code: &str) -> Res<String> {
    let layout = Layout::read(code);
    let mut value = value;
    for _ in 0..layout.percents {
        value = value.times(Decimal::from(100))?;
    }
    for _ in 0..layout.thousands {
        value = value.over(Decimal::from(1000))?;
    }
    let point = layout.parts.iter().position(|p| *p == Part::Point);
    let (before, after) = layout.parts.split_at(point.unwrap_or(layout.parts.len()));
    let places = after.iter().filter(|p| matches!(p, Part::Place(_)));
    let value = value.rounded(places.count() as u32, Rounding::Away);
    let (whole, fraction) = value.parts();
    let mut out = String::new();
    if value.is_negative() {
        out.push('-');
    }
    write_whole(&whole, before, layout.has_groups, &mut out);
    write_fraction(&fraction, after, &mut out);
    Ok(out)
}

fn write_whole(digits: &str, parts: &[Part], has_groups: bool, out: &mut String) {
    let zeros = parts.iter().filter(|p| matches!(p, Part::Place(_)));
    let zeros = zeros.skip_while(|p| **p == Part::Place(false)).count();
    let digits = format!("{digits:0>zeros$}");
    // From the right, so that the first place gets all digits that are left.
    let mut left = digits.chars().rev().enumerate().peekable();
    let mut written = Vec::new();
    let first = parts.iter().position(|p| matches!(p, Part::Place(_)));
    let mut take = |count: usize, written: &mut Vec<char>| {
        for (at, digit) in left.by_ref().take(count) {
            if has_groups && at > 0 && at % 3 == 0 {
                written.push(',');
            }
            written.push(digit);
        }
    };
    if first.is_none() {
        take(usize::MAX, &mut written);
    }
    for (at, part) in parts.iter().enumerate().rev() {
        match part {
            Part::Place(_) if Some(at) == first => take(usize::MAX, &mut written),
            Part::Place(_) => take(1, &mut written),
            Part::Sign(c) => written.push(*c),
            Part::Point => {}
        }
    }
    out.extend(written.into_iter().rev());
}

fn write_fraction(digits: &str, parts: &[Part], out: &mut String) {
    let digits = digits.trim_end_matches('0');
    let mut digits = digits.chars();
    for (at, part) in parts.iter().enumerate() {
        match part {
            Part::Point => out.push('.'),
            Part::Sign(c) => out.push(*c),
            Part::Place(_) => {
                let needs_zero = || parts[at..].contains(&Part::Place(true));
                match digits.next() {
                    Some(digit) => out.push(digit),
                    None if needs_zero() => out.push('0'),
                    None => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_digits_get_their_places() {
        for (value, code, text) in [
            (
                "12345678901234567890.125",
                "#,##0.00",
                "12,345,678,901,234,567,890.13",
            ),
            ("-1234.5", "#,##0", "-1,235"),
            ("0.5", "#.00", ".50"),
            ("0.5", "0.0##", "0.5"),
            ("12.5", ".00", "12.50"),
            ("0.256", "0.0%", "25.6%"),
            ("123456789", "0.0,,\" M\"", "123.5 M"),
            ("7", "000", "007"),
            ("123456789", "000-00-0000", "123-45-6789"),
            ("-0.001", "0.00", "0.00"),
            ("5", "\\#0 \"kg\"", "#5 kg"),
            ("1000", "$#,##0.00", "$1,000.00"),
        ] {
            let number = Decimal::parse(value).unwrap().unwrap();
            assert_eq!(write(number, code).unwrap(), text, "{value} {code}");
        }
    }
}
