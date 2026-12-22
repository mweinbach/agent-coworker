//! Number formats for chart labels.

/// Formats `value` with a spreadsheet format code such as `#,##0.0` or `0%`.
pub fn format_number(value: f64, code: &str) -> String {
    if !value.is_finite() {
        return String::new();
    }
    let code = code.trim();
    if code.is_empty() || code.eq_ignore_ascii_case("general") {
        return general(value);
    }
    let sections = split_sections(code);
    let (section, value) = match sections.as_slice() {
        [_, negative, ..] if value < 0.0 => (negative.as_str(), -value),
        [_, _, zero, ..] if value == 0.0 => (zero.as_str(), value),
        [first, ..] => (first.as_str(), value),
        [] => return general(value),
    };
    if section.eq_ignore_ascii_case("general") {
        return general(value);
    }
    if is_date(section) {
        return date(value, section).unwrap_or_else(|| general(value));
    }
    numeric(value, section)
}

/// Splits on `;` outside quotes.
fn split_sections(code: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    let mut escaped = false;
    for c in code.chars() {
        if c == ';' && !quoted && !escaped {
            out.push(String::new());
            continue;
        }
        if c == '"' && !escaped {
            quoted = !quoted;
        }
        escaped = c == '\\' && !escaped;
        if let Some(last) = out.last_mut() {
            last.push(c);
        }
    }
    out
}

/// As few digits as needed, up to about nine, the way a cell with no format shows a number.
pub fn general(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    let size = value.abs();
    if !(1e-9..1e11).contains(&size) {
        return format!("{value:.2E}");
    }
    let digits = (9 - size.log10().floor() as i32 - 1).clamp(0, 9) as usize;
    let text = format!("{value:.digits$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

fn is_date(section: &str) -> bool {
    let mut quoted = false;
    let mut bracket = false;
    let mut digits = false;
    let mut letters = false;
    for c in section.chars() {
        match c {
            '"' => quoted = !quoted,
            '[' => bracket = true,
            ']' => bracket = false,
            _ if quoted || bracket => {}
            '0' | '#' | '?' => digits = true,
            'y' | 'm' | 'd' | 'h' | 's' | 'Y' | 'M' | 'D' | 'H' | 'S' => letters = true,
            _ => {}
        }
    }
    letters && !digits
}

fn date(value: f64, section: &str) -> Option<String> {
    use chrono::{Datelike as _, Duration, NaiveDate, Timelike as _};
    if !(0.0..3_000_000.0).contains(&value) {
        return None;
    }
    let base = NaiveDate::from_ymd_opt(1899, 12, 30)?.and_hms_opt(0, 0, 0)?;
    let at = base + Duration::seconds((value * 86_400.0).round() as i64);
    let lower = section.to_lowercase();
    let twelve = lower.contains("am/pm") || lower.contains("a/p");
    let mut out = String::new();
    let mut chars = section.chars().peekable();
    let mut after_hour = false;
    while let Some(c) = chars.next() {
        match c.to_ascii_lowercase() {
            '"' => {
                for c in chars.by_ref().take_while(|c| *c != '"') {
                    out.push(c);
                }
            }
            '\\' => out.extend(chars.next()),
            '[' => for _ in chars.by_ref().take_while(|c| *c != ']') {},
            '_' | '*' => {
                chars.next();
            }
            'a' if twelve => {
                while chars
                    .peek()
                    .is_some_and(|c| matches!(c.to_ascii_lowercase(), 'm' | '/' | 'p'))
                {
                    chars.next();
                }
                out.push_str(if at.hour() < 12 { "AM" } else { "PM" });
            }
            unit @ ('y' | 'm' | 'd' | 'h' | 's') => {
                let mut n = 1;
                while chars.peek().is_some_and(|c| c.to_ascii_lowercase() == unit) {
                    chars.next();
                    n += 1;
                }
                let before_seconds = chars.clone().find(|c| c.is_ascii_alphabetic());
                let minutes = unit == 'm' && n <= 2 && (after_hour || before_seconds == Some('s'));
                let part = match (unit, n) {
                    ('y', 1..=2) => format!("{:02}", at.year() % 100),
                    ('y', _) => at.year().to_string(),
                    ('m', 1) if minutes => at.minute().to_string(),
                    ('m', _) if minutes => format!("{:02}", at.minute()),
                    ('m', 1) => at.month().to_string(),
                    ('m', 2) => format!("{:02}", at.month()),
                    ('m', 3) => at.format("%b").to_string(),
                    ('m', 5) => at.format("%b").to_string().chars().take(1).collect(),
                    ('m', _) => at.format("%B").to_string(),
                    ('d', 1) => at.day().to_string(),
                    ('d', 2) => format!("{:02}", at.day()),
                    ('d', 3) => at.format("%a").to_string(),
                    ('d', _) => at.format("%A").to_string(),
                    ('h', _) => {
                        let hour = if twelve {
                            (at.hour() + 11) % 12 + 1
                        } else {
                            at.hour()
                        };
                        if n == 1 {
                            hour.to_string()
                        } else {
                            format!("{hour:02}")
                        }
                    }
                    (_, 1) => at.second().to_string(),
                    _ => format!("{:02}", at.second()),
                };
                out.push_str(&part);
                after_hour = unit == 'h';
            }
            _ => out.push(c),
        }
    }
    Some(out)
}

fn numeric(value: f64, section: &str) -> String {
    let mut before = String::new();
    let mut after = String::new();
    let mut pattern = String::new();
    let mut percent = 0;
    let mut chars = section.chars().peekable();
    while let Some(c) = chars.next() {
        let text = match c {
            '"' => chars.by_ref().take_while(|c| *c != '"').collect(),
            '\\' => chars.next().map(String::from).unwrap_or_default(),
            '[' => {
                // `[$€-407]` holds a currency sign. Colors and conditions are skipped.
                let inner: String = chars.by_ref().take_while(|c| *c != ']').collect();
                inner
                    .strip_prefix('$')
                    .map(|s| s.split('-').next().unwrap_or(s).to_owned())
                    .unwrap_or_default()
            }
            '_' => {
                chars.next();
                String::new()
            }
            '*' => {
                chars.next();
                String::new()
            }
            '0' | '#' | '?' | '.' | ',' => {
                pattern.push(c);
                continue;
            }
            'E' | 'e' if chars.peek().is_some_and(|c| matches!(c, '+' | '-')) => {
                pattern.push('E');
                chars.next();
                continue;
            }
            '%' => {
                percent += 1;
                "%".into()
            }
            c => c.to_string(),
        };
        if pattern.is_empty() {
            before.push_str(&text);
        } else {
            after.push_str(&text);
        }
    }
    if pattern.is_empty() {
        return before + &after;
    }
    let mut value = value * 100f64.powi(percent);
    if let Some((mantissa, exponent)) = pattern.split_once('E') {
        let decimals = mantissa.split_once('.').map_or(0, |(_, d)| d.len());
        let power = if value == 0.0 {
            0
        } else {
            value.abs().log10().floor() as i32
        };
        let scaled = value / 10f64.powi(power);
        let sign = if power < 0 { '-' } else { '+' };
        let width = exponent.len();
        return format!(
            "{before}{scaled:.decimals$}E{sign}{:0width$}{after}",
            power.abs()
        );
    }
    // Commas after the last digit divide by a thousand each.
    let trimmed = pattern.trim_end_matches(',');
    value /= 1000f64.powi((pattern.len() - trimmed.len()) as i32);
    let (whole, fraction) = trimmed.split_once('.').unwrap_or((trimmed, ""));
    let grouped = whole.contains(',');
    let decimals = fraction.len().min(12);
    let required = fraction.trim_end_matches(['#', '?']).len();
    let text = format!("{:.decimals$}", value.abs());
    let (digits, mut rest) = match text.split_once('.') {
        Some((a, b)) => (a.to_owned(), b.to_owned()),
        None => (text, String::new()),
    };
    while rest.len() > required && rest.ends_with('0') {
        rest.pop();
    }
    let least = whole.chars().filter(|c| *c == '0').count();
    let mut digits = format!("{digits:0>least$}");
    if least == 0 && digits == "0" && !rest.is_empty() {
        digits.clear();
    }
    if grouped {
        let mut out = String::new();
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push(',');
            }
            out.push(c);
        }
        digits = out;
    }
    let is_zero = !digits.contains(|c: char| ('1'..='9').contains(&c))
        && !rest.contains(|c: char| ('1'..='9').contains(&c));
    let sign = if value < 0.0 && !is_zero { "-" } else { "" };
    let point = if rest.is_empty() { "" } else { "." };
    format!("{sign}{before}{digits}{point}{rest}{after}")
}

#[cfg(test)]
mod tests {
    use super::format_number;

    #[test]
    fn formats_follow_their_codes() {
        for (value, code, expected) in [
            (1234.5, "General", "1234.5"),
            (0.1 + 0.2, "General", "0.3"),
            (1234567.0, "#,##0", "1,234,567"),
            (0.256, "0%", "26%"),
            (0.256, "0.0%", "25.6%"),
            (-1234.5, "$#,##0.00", "-$1,234.50"),
            (-5.0, "0.0;(0.0)", "(5.0)"),
            (12_300_000.0, "$#,##0.0,,\"M\"", "$12.3M"),
            (2.5, "0.0\"x\"", "2.5x"),
            (45_292.0, "m/d/yyyy", "1/1/2024"),
            (45_292.0, "mmm-yy", "Jan-24"),
            (0.75, "h:mm AM/PM", "6:00 PM"),
            (12345.0, "0.00E+00", "1.23E+04"),
            (3.0, "[$€-407]#,##0", "€3"),
            (0.0, "0;-0;\"none\"", "none"),
        ] {
            assert_eq!(format_number(value, code), expected, "{code}");
        }
    }
}
