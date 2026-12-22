//! Excel number formats: turns a stored value and a format code into the text Excel shows.
//!
//! A code has up to four sections split by semicolons (positive, negative, zero, text), or
//! sections with their own conditions. Rounding works on the 15 significant digits Excel keeps, so
//! 1.005 shown with two decimals is 1.01. Names of months and days are English.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::model::Value;

/// Longest format code that is parsed. Excel allows 255 characters.
const MAX_CODE_CHARS: usize = 1024;
const MAX_CACHED_FORMATS: usize = 512;
/// The last serial day Excel can show, December 31, 9999.
const MAX_DATE_SERIAL: f64 = 2_958_466.0;
const MAX_DECIMALS: usize = 30;
/// Shown when a value cannot be expressed in its format, such as a negative date.
const UNPRINTABLE: &str = "########";

const MONTHS: [&str; 12] = [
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
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// A value as it is shown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Formatted {
    pub text: String,
    /// The color named by the format, such as `[Red]`.
    pub color: Option<[u8; 3]>,
    /// Where a repeated character fills the rest of the cell, as in accounting formats.
    pub fill: Option<(usize, char)>,
}

impl Formatted {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

/// The format code of a built-in format id, in its United States form.
pub fn builtin_format(id: u32) -> Option<&'static str> {
    Some(match id {
        0 => "General",
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        5 => "$#,##0_);($#,##0)",
        6 => "$#,##0_);[Red]($#,##0)",
        7 => "$#,##0.00_);($#,##0.00)",
        8 => "$#,##0.00_);[Red]($#,##0.00)",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 | 27..=31 | 36 | 50..=54 | 57 | 58 => "m/d/yyyy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 | 32 | 34 | 55 => "h:mm",
        21 | 33 | 35 | 56 => "h:mm:ss",
        22 => "m/d/yyyy h:mm",
        37 => "#,##0_);(#,##0)",
        38 => "#,##0_);[Red](#,##0)",
        39 => "#,##0.00_);(#,##0.00)",
        40 => "#,##0.00_);[Red](#,##0.00)",
        41 => "_(* #,##0_);_(* (#,##0);_(* \"-\"_);_(@_)",
        42 => "_($* #,##0_);_($* (#,##0);_($* \"-\"_);_(@_)",
        43 => "_(* #,##0.00_);_(* (#,##0.00);_(* \"-\"??_);_(@_)",
        44 => "_($* #,##0.00_);_($* (#,##0.00);_($* \"-\"??_);_(@_)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => return None,
    })
}

/// The built-in id of a format code, when it has one.
pub fn builtin_id(code: &str) -> Option<u32> {
    (0..=49u32).find(|&id| {
        !(27..=36).contains(&id) && builtin_format(id).is_some_and(|known| known == code)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Digit {
    Zero,
    Hash,
    Question,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DatePart {
    Year(usize),
    BuddhistYear(usize),
    Month(usize),
    Day(usize),
    Weekday(usize),
    Hour(usize),
    Minute(usize),
    Second(usize),
    /// Digits after the decimal point of the seconds.
    Fraction(usize),
    AmPm {
        short: bool,
        lower: bool,
    },
    ElapsedHours(usize),
    ElapsedMinutes(usize),
    ElapsedSeconds(usize),
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Literal(String),
    /// Repeats to fill the cell.
    Fill(char),
    Text,
    General,
    Digit(Digit),
    Point,
    Comma,
    Percent,
    Exponent {
        plus: bool,
    },
    Slash,
    Date(DatePart),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Comparison {
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    Equal,
    NotEqual,
}

#[derive(Debug, Clone, Default)]
struct Section {
    color: Option<[u8; 3]>,
    condition: Option<(Comparison, f64)>,
    tokens: Vec<Token>,
}

impl Section {
    fn is_date(&self) -> bool {
        self.tokens.iter().any(|t| matches!(t, Token::Date(_)))
    }

    fn has_text(&self) -> bool {
        self.tokens.contains(&Token::Text)
    }

    fn accepts(&self, value: f64) -> bool {
        let Some((comparison, bound)) = self.condition else {
            return true;
        };
        match comparison {
            Comparison::Less => value < bound,
            Comparison::LessOrEqual => value <= bound,
            Comparison::Greater => value > bound,
            Comparison::GreaterOrEqual => value >= bound,
            Comparison::Equal => value == bound,
            Comparison::NotEqual => value != bound,
        }
    }

    /// Whether every number the section accepts is negative, so it writes its own sign.
    fn only_negative(&self) -> bool {
        matches!(
            self.condition,
            Some((Comparison::Less, bound)) if bound <= 0.0
        ) || matches!(self.condition, Some((Comparison::LessOrEqual, bound)) if bound < 0.0)
    }
}

/// A parsed format code.
#[derive(Debug, Clone)]
pub struct NumberFormat {
    sections: Vec<Section>,
}

impl NumberFormat {
    /// Parses a code. Characters without a meaning are shown as they are.
    pub fn parse(code: &str) -> Self {
        let code: String = code.chars().take(MAX_CODE_CHARS).collect();
        let sections = split_sections(&code)
            .into_iter()
            .take(4)
            .map(|s| parse_section(&s))
            .collect();
        Self { sections }
    }

    /// Parses a code once per thread.
    pub fn cached(code: &str) -> Rc<Self> {
        thread_local! {
            static CACHE: RefCell<HashMap<String, Rc<NumberFormat>>> = RefCell::default();
        }
        CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            if let Some(known) = cache.get(code) {
                return known.clone();
            }
            if cache.len() >= MAX_CACHED_FORMATS {
                cache.clear();
            }
            let parsed = Rc::new(Self::parse(code));
            cache.insert(code.to_owned(), parsed.clone());
            parsed
        })
    }

    /// Whether numbers are shown as a date, a time, or a duration.
    pub fn is_date(&self) -> bool {
        self.sections.first().is_some_and(Section::is_date)
    }

    pub fn is_percent(&self) -> bool {
        let first = self.sections.first();
        first.is_some_and(|s| s.tokens.contains(&Token::Percent))
    }

    pub fn is_general(&self) -> bool {
        matches!(&self.sections[..], [only] if only.tokens == [Token::General])
    }

    /// Whether the format is for text, so typed numbers stay text.
    pub fn is_text(&self) -> bool {
        matches!(&self.sections[..], [only] if only.tokens == [Token::Text])
    }

    pub fn format(&self, value: &Value, date1904: bool) -> Formatted {
        match value {
            Value::Empty => Formatted::default(),
            Value::Bool(v) => Formatted::plain(if *v { "TRUE" } else { "FALSE" }),
            Value::Error(e) => Formatted::plain(e.as_str()),
            Value::Text(text) => self.format_text(text),
            Value::Number(v) => self.format_number(*v, date1904),
        }
    }

    fn format_text(&self, text: &str) -> Formatted {
        let section = match self.sections.get(3) {
            Some(section) => section,
            None => match self.sections.iter().find(|s| s.has_text()) {
                Some(section) => section,
                None => return Formatted::plain(text),
            },
        };
        let mut out = Formatted {
            color: section.color,
            ..Formatted::default()
        };
        for token in &section.tokens {
            match token {
                Token::Literal(s) => out.text.push_str(s),
                Token::Text | Token::General => out.text.push_str(text),
                Token::Fill(c) => out.fill = Some((out.text.len(), *c)),
                _ => {}
            }
        }
        out
    }

    fn format_number(&self, value: f64, date1904: bool) -> Formatted {
        if !value.is_finite() {
            return Formatted::plain("#NUM!");
        }
        let number_sections = self.sections.len().min(3);
        let conditional = self.sections[..number_sections]
            .iter()
            .any(|s| s.condition.is_some());
        let (section, signed) = if conditional {
            // A section without a condition takes what the ones before it left.
            let Some(section) = self.sections[..number_sections]
                .iter()
                .find(|s| s.accepts(value))
            else {
                return Formatted::plain(UNPRINTABLE);
            };
            (section, !section.only_negative())
        } else if value < 0.0 && number_sections >= 2 {
            (&self.sections[1], false)
        } else if value == 0.0 && number_sections >= 3 {
            (&self.sections[2], true)
        } else {
            (&self.sections[0], true)
        };
        let negative = value < 0.0 && signed;
        let mut out = if section.is_date() {
            // The sign of a duration or date is part of its value.
            let signed_value = if signed { value } else { value.abs() };
            format_date(&section.tokens, signed_value, date1904)
        } else {
            format_digits(&section.tokens, value.abs(), negative)
        };
        out.color = section.color;
        out
    }
}

/// Formats with a code, parsing it once per thread.
pub fn format_value(code: &str, value: &Value, date1904: bool) -> Formatted {
    NumberFormat::cached(code).format(value, date1904)
}

fn split_sections(code: &str) -> Vec<String> {
    let mut sections = vec![String::new()];
    let mut chars = code.chars();
    let mut quoted = false;
    let mut bracket = false;
    while let Some(c) = chars.next() {
        let current = sections.last_mut().expect("never empty");
        match c {
            '"' if !bracket => quoted = !quoted,
            '[' if !quoted => bracket = true,
            ']' if !quoted => bracket = false,
            '\\' | '_' | '*' if !quoted && !bracket => {
                current.push(c);
                current.extend(chars.next());
                continue;
            }
            ';' if !quoted && !bracket => {
                sections.push(String::new());
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    sections
}

fn color_by_name(name: &str) -> Option<[u8; 3]> {
    Some(match name.to_ascii_lowercase().as_str() {
        "black" => [0, 0, 0],
        "blue" => [0, 0, 255],
        "cyan" => [0, 255, 255],
        "green" => [0, 128, 0],
        "magenta" => [255, 0, 255],
        "red" => [255, 0, 0],
        "white" => [255, 255, 255],
        "yellow" => [255, 192, 0],
        other => {
            let index = other.strip_prefix("color")?.trim().parse::<usize>().ok()?;
            // Color1 to Color56 are the workbook palette, which starts at index 8.
            let hex = crate::xlsx::excel_indexed_color(index.checked_add(7)?)?;
            let value = u32::from_str_radix(hex.trim_start_matches('#'), 16).ok()?;
            [(value >> 16) as u8, (value >> 8) as u8, value as u8]
        }
    })
}

fn parse_condition(raw: &str) -> Option<(Comparison, f64)> {
    let (comparison, rest) = if let Some(rest) = raw.strip_prefix("<=") {
        (Comparison::LessOrEqual, rest)
    } else if let Some(rest) = raw.strip_prefix(">=") {
        (Comparison::GreaterOrEqual, rest)
    } else if let Some(rest) = raw.strip_prefix("<>") {
        (Comparison::NotEqual, rest)
    } else if let Some(rest) = raw.strip_prefix('<') {
        (Comparison::Less, rest)
    } else if let Some(rest) = raw.strip_prefix('>') {
        (Comparison::Greater, rest)
    } else {
        (Comparison::Equal, raw.strip_prefix('=')?)
    };
    Some((comparison, rest.trim().parse().ok()?))
}

fn push_literal(tokens: &mut Vec<Token>, text: &str) {
    match tokens.last_mut() {
        Some(Token::Literal(last)) => last.push_str(text),
        _ => tokens.push(Token::Literal(text.to_owned())),
    }
}

/// How often the letter at `start` repeats, ignoring case.
fn run_length(chars: &[char], start: usize) -> usize {
    let letter = chars[start].to_ascii_lowercase();
    chars[start..]
        .iter()
        .take_while(|c| c.to_ascii_lowercase() == letter)
        .count()
}

fn starts_with_ignore_case(chars: &[char], word: &str) -> bool {
    let mut rest = chars.iter();
    word.chars()
        .all(|w| rest.next().is_some_and(|c| c.eq_ignore_ascii_case(&w)))
}

fn parse_section(code: &str) -> Section {
    let chars: Vec<char> = code.chars().collect();
    let mut section = Section::default();
    let tokens = &mut section.tokens;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let rest = &chars[i..];
        match c {
            '"' => {
                let text: String = rest[1..].iter().take_while(|&&c| c != '"').collect();
                i += text.chars().count() + 2;
                push_literal(tokens, &text);
                continue;
            }
            '\\' => {
                if let Some(next) = rest.get(1) {
                    push_literal(tokens, next.encode_utf8(&mut [0; 4]));
                }
                i += 2;
                continue;
            }
            '_' => {
                if rest.len() > 1 {
                    push_literal(tokens, " ");
                }
                i += 2;
                continue;
            }
            '*' => {
                if let Some(next) = rest.get(1) {
                    tokens.push(Token::Fill(*next));
                }
                i += 2;
                continue;
            }
            '[' => {
                let inner: String = rest[1..].iter().take_while(|&&c| c != ']').collect();
                i += inner.chars().count() + 2;
                let lower = inner.to_ascii_lowercase();
                let repeats =
                    |letter: char| !lower.is_empty() && lower.chars().all(|c| c == letter);
                if let Some(currency) = inner.strip_prefix('$') {
                    push_literal(tokens, currency.split('-').next().unwrap_or_default());
                } else if repeats('h') {
                    tokens.push(Token::Date(DatePart::ElapsedHours(lower.len())));
                } else if repeats('m') {
                    tokens.push(Token::Date(DatePart::ElapsedMinutes(lower.len())));
                } else if repeats('s') {
                    tokens.push(Token::Date(DatePart::ElapsedSeconds(lower.len())));
                } else if let Some(condition) = parse_condition(&inner) {
                    section.condition = Some(condition);
                } else if let Some(color) = color_by_name(&inner) {
                    section.color = Some(color);
                }
                continue;
            }
            '@' => tokens.push(Token::Text),
            '0' => tokens.push(Token::Digit(Digit::Zero)),
            '#' => tokens.push(Token::Digit(Digit::Hash)),
            '?' => tokens.push(Token::Digit(Digit::Question)),
            '.' => {
                let zeros = rest[1..].iter().take_while(|&&c| c == '0').count();
                let after_seconds = tokens.iter().rev().find_map(|t| match t {
                    Token::Date(part) => Some(matches!(
                        part,
                        DatePart::Second(_) | DatePart::ElapsedSeconds(_)
                    )),
                    Token::Literal(_) => None,
                    _ => Some(false),
                });
                if zeros > 0 && after_seconds == Some(true) {
                    tokens.push(Token::Date(DatePart::Fraction(zeros.min(9))));
                    i += zeros + 1;
                    continue;
                }
                tokens.push(Token::Point);
            }
            ',' => tokens.push(Token::Comma),
            '%' => tokens.push(Token::Percent),
            '/' => tokens.push(Token::Slash),
            'E' | 'e' if matches!(rest.get(1), Some('+' | '-')) => {
                tokens.push(Token::Exponent {
                    plus: rest[1] == '+',
                });
                i += 2;
                continue;
            }
            _ if starts_with_ignore_case(rest, "general") => {
                tokens.push(Token::General);
                i += 7;
                continue;
            }
            _ if starts_with_ignore_case(rest, "am/pm") => {
                tokens.push(Token::Date(DatePart::AmPm {
                    short: false,
                    lower: false,
                }));
                i += 5;
                continue;
            }
            _ if starts_with_ignore_case(rest, "a/p") => {
                tokens.push(Token::Date(DatePart::AmPm {
                    short: true,
                    lower: c == 'a',
                }));
                i += 3;
                continue;
            }
            'y' | 'Y' | 'e' | 'E' | 'b' | 'B' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' => {
                let run = run_length(&chars, i);
                tokens.push(Token::Date(match c.to_ascii_lowercase() {
                    'y' => DatePart::Year(run),
                    'e' => DatePart::Year(4),
                    'b' => DatePart::BuddhistYear(run),
                    'm' => DatePart::Month(run),
                    'd' if run >= 3 => DatePart::Weekday(run),
                    'd' => DatePart::Day(run),
                    'h' => DatePart::Hour(run),
                    _ => DatePart::Second(run),
                }));
                i += run;
                continue;
            }
            'a' | 'A' if run_length(&chars, i) >= 3 => {
                let run = run_length(&chars, i);
                tokens.push(Token::Date(DatePart::Weekday(run)));
                i += run;
                continue;
            }
            _ => push_literal(tokens, c.encode_utf8(&mut [0; 4])),
        }
        i += 1;
    }
    minutes_from_months(tokens);
    section
}

/// `m` means minutes right after hours or right before seconds.
fn minutes_from_months(tokens: &mut [Token]) {
    let parts: Vec<usize> = (0..tokens.len())
        .filter(|&i| matches!(tokens[i], Token::Date(p) if !matches!(p, DatePart::AmPm { .. })))
        .collect();
    for (n, &i) in parts.iter().enumerate() {
        let Token::Date(DatePart::Month(run)) = tokens[i] else {
            continue;
        };
        let after_hours = n > 0
            && matches!(
                tokens[parts[n - 1]],
                Token::Date(DatePart::Hour(_) | DatePart::ElapsedHours(_))
            );
        let before_seconds = parts.get(n + 1).is_some_and(|&next| {
            matches!(
                tokens[next],
                Token::Date(DatePart::Second(_) | DatePart::ElapsedSeconds(_))
            )
        });
        if run <= 2 && (after_hours || before_seconds) {
            tokens[i] = Token::Date(DatePart::Minute(run));
        }
    }
}

/// A non-negative number as decimal digits: 0.d1d2d3... times 10 to the `point`.
#[derive(Debug, Clone)]
struct Decimal {
    digits: Vec<u8>,
    point: i32,
}

impl Decimal {
    /// Keeps the 15 significant digits Excel works with.
    fn new(value: f64) -> Self {
        if value == 0.0 || !value.is_finite() {
            return Self {
                digits: Vec::new(),
                point: 0,
            };
        }
        let text = format!("{:.14e}", value.abs());
        let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
        let mut digits: Vec<u8> = mantissa
            .bytes()
            .filter(u8::is_ascii_digit)
            .map(|b| b - b'0')
            .collect();
        while digits.last() == Some(&0) {
            digits.pop();
        }
        Self {
            digits,
            point: exponent.parse::<i32>().unwrap_or(0) + 1,
        }
    }

    fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    /// Rounds half away from zero, keeping `decimals` digits after the point.
    fn round(&mut self, decimals: i32) {
        let keep = self.point.saturating_add(decimals);
        if keep < 0 {
            self.digits.clear();
            return;
        }
        let keep = keep as usize;
        if keep >= self.digits.len() {
            return;
        }
        let up = self.digits[keep] >= 5;
        self.digits.truncate(keep);
        if up {
            let mut i = keep;
            loop {
                if i == 0 {
                    self.digits.insert(0, 1);
                    self.point += 1;
                    break;
                }
                i -= 1;
                if self.digits[i] == 9 {
                    self.digits.pop();
                } else {
                    self.digits[i] += 1;
                    break;
                }
            }
        }
        while self.digits.last() == Some(&0) {
            self.digits.pop();
        }
    }

    /// The digits before the point, without leading zeros. Empty for numbers below one.
    fn integer(&self) -> String {
        (0..self.point.max(0) as usize)
            .map(|i| char::from(b'0' + self.digits.get(i).copied().unwrap_or(0)))
            .collect::<String>()
            .trim_start_matches('0')
            .to_owned()
    }

    /// The digit at a place after the point, counted from zero.
    fn decimal(&self, place: usize) -> u8 {
        usize::try_from(self.point + place as i32)
            .ok()
            .and_then(|i| self.digits.get(i).copied())
            .unwrap_or(0)
    }

    fn decimals_used(&self) -> usize {
        usize::try_from(self.digits.len() as i32 - self.point).unwrap_or(0)
    }
}

fn trimmed_scientific(value: f64, decimals: i32) -> String {
    let mut digits = Decimal::new(value);
    let shift = digits.point - 1;
    digits.point = 1;
    digits.round(decimals);
    // Rounding 9.99 up to 10.0 moves the point.
    let exponent = shift + digits.point - 1;
    digits.point = 1;
    let mut text = digits.integer();
    let used = digits.decimals_used();
    if used > 0 {
        text.push('.');
        text.extend((0..used).map(|i| char::from(b'0' + digits.decimal(i))));
    }
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{text}E{sign}{:02}", exponent.abs())
}

/// A number in the General format, at most 11 characters wide without its sign.
pub fn general(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    if !value.is_finite() {
        return "#NUM!".into();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let size = value.abs();
    let body = if size >= 1e11 {
        trimmed_scientific(size, 5)
    } else {
        let mut digits = Decimal::new(size);
        let whole = digits.point.max(1);
        let decimals = (10 - whole).max(0);
        let exact = digits.decimals_used() as i32 <= decimals;
        if size < 1e-4 && !exact {
            trimmed_scientific(size, 5)
        } else {
            digits.round(decimals);
            let mut text = digits.integer();
            if text.is_empty() {
                text.push('0');
            }
            if text.len() > 11 {
                return format!("{sign}1E+11");
            }
            let used = digits.decimals_used();
            if used > 0 {
                text.push('.');
                text.extend((0..used).map(|i| char::from(b'0' + digits.decimal(i))));
            }
            text
        }
    };
    format!("{sign}{body}")
}

/// A number with all the digits Excel keeps, as shown in the formula bar.
pub fn full_precision(value: f64) -> String {
    if !value.is_finite() {
        return "#NUM!".into();
    }
    let size = value.abs();
    let sign = if value < 0.0 { "-" } else { "" };
    if size != 0.0 && !(1e-9..1e21).contains(&size) {
        return format!("{sign}{}", trimmed_scientific(size, 14));
    }
    let digits = Decimal::new(size);
    let mut text = digits.integer();
    if text.is_empty() {
        text.push('0');
    }
    let used = digits.decimals_used();
    if used > 0 {
        text.push('.');
        text.extend((0..used).map(|i| char::from(b'0' + digits.decimal(i))));
    }
    format!("{sign}{text}")
}

fn format_digits(tokens: &[Token], value: f64, negative: bool) -> Formatted {
    let mut out = Formatted::default();
    if negative {
        out.text.push('-');
    }
    let is_digit = |t: &Token| matches!(t, Token::Digit(_));
    let Some(first) = tokens.iter().position(is_digit) else {
        for token in tokens {
            match token {
                Token::Literal(s) => out.text.push_str(s),
                Token::General | Token::Text => out.text.push_str(&general(value)),
                Token::Fill(c) => out.fill = Some((out.text.len(), *c)),
                Token::Percent => out.text.push('%'),
                Token::Point => out.text.push('.'),
                Token::Comma => out.text.push(','),
                Token::Slash => out.text.push('/'),
                _ => {}
            }
        }
        // A section made of nothing but literals, such as "-" for zero, shows no sign.
        if negative
            && !tokens
                .iter()
                .any(|t| matches!(t, Token::General | Token::Text))
        {
            out.text.remove(0);
            out.fill = out.fill.map(|(at, c)| (at - 1, c));
        }
        return out;
    };
    let exponent = tokens
        .iter()
        .position(|t| matches!(t, Token::Exponent { .. }));
    let slash = tokens.iter().position(|t| *t == Token::Slash);
    let mut digits = Decimal::new(value);
    let percents = tokens.iter().filter(|t| **t == Token::Percent).count();
    digits.point = digits.point.saturating_add(2 * percents as i32);
    if let Some(slash) = slash
        && slash > first
        && tokens[slash + 1..]
            .iter()
            .any(|t| is_digit(t) || matches!(t, Token::Literal(_)))
    {
        format_fraction(
            tokens,
            slash,
            value * 100f64.powi(percents as i32),
            &mut out,
        );
        return out;
    }

    let mantissa_end = exponent.unwrap_or(tokens.len());
    let point = tokens[..mantissa_end]
        .iter()
        .position(|t| *t == Token::Point);
    let integer_end = point.unwrap_or(mantissa_end);
    let integer_places: Vec<usize> = (0..integer_end).filter(|&i| is_digit(&tokens[i])).collect();
    let decimal_places: Vec<usize> = (integer_end..mantissa_end)
        .filter(|&i| is_digit(&tokens[i]))
        .take(MAX_DECIMALS)
        .collect();
    let last_digit = decimal_places
        .last()
        .or(integer_places.last())
        .copied()
        .unwrap_or(first);
    // A comma between digits groups thousands. After the last digit it divides by a thousand.
    let grouped = integer_places
        .last()
        .is_some_and(|&last| tokens[first.min(last)..last].contains(&Token::Comma));
    // A format can have all its digits in the exponent.
    let scale = tokens
        .get(last_digit + 1..mantissa_end)
        .unwrap_or_default()
        .iter()
        .take_while(|t| **t == Token::Comma)
        .count()
        + point.map_or(0, |p| {
            integer_places.last().map_or(0, |&last| {
                tokens[last + 1..p]
                    .iter()
                    .filter(|t| **t == Token::Comma)
                    .count()
            })
        });
    digits.point = digits.point.saturating_sub(3 * scale as i32);

    let mut power = 0i32;
    if exponent.is_some() {
        let width = integer_places.len().max(1) as i32;
        if !digits.is_zero() {
            power = digits.point - 1;
            if width > 1 {
                power = power.div_euclid(width) * width;
            }
            digits.point -= power;
            let before = digits.point;
            digits.round(decimal_places.len() as i32);
            if digits.point > before && digits.point > width {
                power += width;
                digits.point -= width;
            }
        }
    } else {
        digits.round(decimal_places.len() as i32);
    }

    let whole = digits.integer();
    let whole = whole.as_bytes();
    let used = digits.decimals_used();
    let mut place = integer_places.len();
    let mut decimal = 0;
    let push_grouped = |text: &mut String, c: char, position: usize| {
        text.push(c);
        if grouped && position > 0 && position.is_multiple_of(3) {
            text.push(',');
        }
    };
    let mut skip_to = 0;
    for (i, token) in tokens.iter().enumerate() {
        if i < skip_to {
            continue;
        }
        match token {
            Token::Literal(s) => out.text.push_str(s),
            Token::Fill(c) => out.fill = Some((out.text.len(), *c)),
            Token::Text | Token::General => out.text.push_str(&general(value)),
            Token::Percent => out.text.push('%'),
            Token::Slash => out.text.push('/'),
            Token::Digit(kind) if i < integer_end => {
                place -= 1;
                if integer_places[0] == i && whole.len() > place {
                    // The first placeholder shows all remaining digits.
                    for (n, &b) in whole[..whole.len() - place].iter().enumerate() {
                        push_grouped(&mut out.text, char::from(b), whole.len() - 1 - n);
                    }
                } else if whole.len() > place {
                    let digit = char::from(whole[whole.len() - 1 - place]);
                    push_grouped(&mut out.text, digit, place);
                } else {
                    match kind {
                        Digit::Zero => push_grouped(&mut out.text, '0', place),
                        Digit::Question => out.text.push(' '),
                        Digit::Hash => {}
                    }
                }
            }
            Token::Digit(kind) if i < mantissa_end => {
                if decimal < MAX_DECIMALS {
                    let digit = digits.decimal(decimal);
                    if decimal < used || *kind == Digit::Zero {
                        out.text.push(char::from(b'0' + digit));
                    } else if *kind == Digit::Question {
                        out.text.push(' ');
                    }
                    decimal += 1;
                }
            }
            Token::Point if point == Some(i) => {
                if integer_places.is_empty() && !whole.is_empty() {
                    out.text
                        .push_str(std::str::from_utf8(whole).unwrap_or_default());
                }
                out.text.push('.');
            }
            Token::Point => out.text.push('.'),
            Token::Comma => {}
            Token::Exponent { plus } if exponent == Some(i) => {
                out.text.push('E');
                if power < 0 {
                    out.text.push('-');
                } else if *plus {
                    out.text.push('+');
                }
                let places = tokens[i + 1..].iter().take_while(|t| is_digit(t)).count();
                out.text
                    .push_str(&format!("{:0places$}", power.unsigned_abs()));
                skip_to = i + 1 + places;
            }
            _ => {}
        }
    }
    out
}

/// The closest fraction whose denominator is at most `max`.
fn closest_fraction(value: f64, max: u64) -> (u64, u64) {
    let (mut p0, mut q0, mut p1, mut q1) = (0u64, 1u64, 1u64, 0u64);
    let mut x = value;
    for _ in 0..64 {
        let a = x.floor();
        if a >= 1e15 {
            break;
        }
        let a = a as u64;
        let q2 = a.saturating_mul(q1).saturating_add(q0);
        if q2 > max {
            // A smaller last term can still be closer than the previous convergent.
            let k = (max - q0) / q1.max(1);
            let bound = (k.saturating_mul(p1) + p0, k * q1 + q0);
            let error = |(p, q): (u64, u64)| (p as f64 / q as f64 - value).abs();
            if q1 == 0 || error(bound) < error((p1, q1)) {
                return bound;
            }
            break;
        }
        let p2 = a.saturating_mul(p1).saturating_add(p0);
        (p0, q0, p1, q1) = (p1, q1, p2, q2);
        let rest = x - a as f64;
        if rest < 1e-12 {
            break;
        }
        x = 1.0 / rest;
    }
    (p1, q1.max(1))
}

fn format_fraction(tokens: &[Token], slash: usize, value: f64, out: &mut Formatted) {
    let is_digit = |t: &Token| matches!(t, Token::Digit(_));
    // The numerator is the run of placeholders right before the slash.
    let numerator_end = tokens[..slash]
        .iter()
        .rposition(is_digit)
        .map_or(0, |i| i + 1);
    let numerator_start = tokens[..numerator_end]
        .iter()
        .rposition(|t| !is_digit(t))
        .map_or(0, |i| i + 1);
    let has_whole = tokens[..numerator_start].iter().any(is_digit);
    let mut denominator_end = slash + 1;
    let mut fixed = String::new();
    let mut places = 0usize;
    while let Some(token) = tokens.get(denominator_end) {
        match token {
            Token::Digit(kind) => {
                places += 1;
                if *kind == Digit::Zero {
                    fixed.push('0');
                }
            }
            Token::Literal(s) if s.starts_with(|c: char| c.is_ascii_digit()) => {
                fixed.extend(s.chars().take_while(char::is_ascii_digit));
            }
            _ => break,
        }
        denominator_end += 1;
        if matches!(tokens[denominator_end - 1], Token::Literal(_)) {
            break;
        }
    }
    let whole = if has_whole { value.trunc() } else { 0.0 };
    let part = value - whole;
    let fixed_denominator = fixed.parse::<u64>().ok().filter(|&d| d > 0);
    let (mut numerator, denominator) = match fixed_denominator {
        Some(d) => ((part * d as f64).round() as u64, d),
        None => closest_fraction(part, 10u64.pow(places.clamp(1, 7) as u32) - 1),
    };
    let mut whole = whole;
    if has_whole && numerator == denominator {
        whole += 1.0;
        numerator = 0;
    }
    let hide = has_whole && numerator == 0;
    let width = numerator_end - numerator_start;
    for (i, token) in tokens.iter().enumerate() {
        match token {
            Token::Digit(_) if i < numerator_start => {
                let first = tokens[..i].iter().all(|t| !is_digit(t));
                if first && (whole > 0.0 || numerator == 0) {
                    out.text.push_str(&general(whole));
                }
            }
            Token::Digit(_) if i == numerator_start => {
                if hide {
                    out.text.extend(std::iter::repeat_n(' ', width));
                } else {
                    out.text.push_str(&format!("{numerator:>width$}"));
                }
            }
            Token::Slash if i == slash => {
                out.text.push(if hide { ' ' } else { '/' });
                let text = denominator.to_string();
                let width = places.max(text.len());
                if hide {
                    out.text.extend(std::iter::repeat_n(' ', width));
                } else {
                    out.text.push_str(&format!("{text:<width$}"));
                }
            }
            _ if i > slash && i < denominator_end => {
                if let Token::Literal(s) = token {
                    out.text
                        .push_str(s.trim_start_matches(|c: char| c.is_ascii_digit()));
                }
            }
            Token::Literal(s) => out.text.push_str(s),
            Token::Percent => out.text.push('%'),
            Token::Fill(c) => out.fill = Some((out.text.len(), *c)),
            _ => {}
        }
    }
}

/// A calendar date and time of day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateParts {
    pub year: i64,
    pub month: u32,
    /// Zero for the day before January 1, 1900.
    pub day: u32,
    /// Zero is Sunday.
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub nanos: u32,
}

/// Days since January 1, 1970.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from((month + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// Serial number of the first day of the 1970 epoch in the 1900 system.
const EPOCH_1970: i64 = 25_569;
/// Days between the 1900 and the 1904 system.
pub const DAYS_1904: f64 = 1462.0;

/// The serial day of a date. The 1900 system counts a February 29, 1900 that never was.
pub fn serial_from_date(year: i64, month: u32, day: u32, date1904: bool) -> f64 {
    let serial = days_from_civil(year, month, day) + EPOCH_1970;
    if date1904 {
        return serial as f64 - DAYS_1904;
    }
    let serial = if serial < 61 { serial - 1 } else { serial };
    serial as f64
}

/// Splits a serial into a date and time, rounding to `decimals` digits of a second.
pub fn date_parts(serial: f64, date1904: bool, decimals: usize) -> Option<DateParts> {
    let serial = if date1904 { serial + DAYS_1904 } else { serial };
    if !(0.0..MAX_DATE_SERIAL).contains(&serial) {
        return None;
    }
    let unit = 10i64.pow(decimals.min(9) as u32);
    let per_day = 86_400 * unit;
    let mut day = serial.floor() as i64;
    let mut ticks = ((serial - serial.floor()) * per_day as f64).round() as i64;
    if ticks >= per_day {
        ticks -= per_day;
        day += 1;
    }
    let (year, month, date) = match day {
        0 if !date1904 => (1900, 1, 0),
        60 if !date1904 => (1900, 2, 29),
        _ => civil_from_days(day - EPOCH_1970 + i64::from(day < 60 && !date1904)),
    };
    let seconds = ticks / unit;
    Some(DateParts {
        year,
        month,
        day: date,
        // Serial 1 is a Sunday in Excel because of the extra day in 1900.
        weekday: (day + 6).rem_euclid(7) as u32,
        hour: (seconds / 3600) as u32,
        minute: (seconds / 60 % 60) as u32,
        second: (seconds % 60) as u32,
        nanos: (ticks % unit * (1_000_000_000 / unit)) as u32,
    })
}

fn format_date(tokens: &[Token], value: f64, date1904: bool) -> Formatted {
    let decimals = tokens
        .iter()
        .filter_map(|t| match t {
            Token::Date(DatePart::Fraction(n)) => Some(*n),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let elapsed = tokens.iter().any(|t| {
        matches!(
            t,
            Token::Date(
                DatePart::ElapsedHours(_)
                    | DatePart::ElapsedMinutes(_)
                    | DatePart::ElapsedSeconds(_)
            )
        )
    });
    // Only durations and the 1904 system can show time before the first day.
    let negative = value < 0.0 && (elapsed || date1904);
    let size = if negative { value.abs() } else { value };
    let Some(parts) = date_parts(size, date1904 && !negative && !elapsed, decimals) else {
        return Formatted::plain(UNPRINTABLE);
    };
    let unit = 10f64.powi(decimals as i32);
    let total_seconds = ((size * 86_400.0 * unit).round() / unit).floor() as i64;
    let half_day = tokens
        .iter()
        .any(|t| matches!(t, Token::Date(DatePart::AmPm { .. })));
    let mut out = Formatted::default();
    if negative {
        out.text.push('-');
    }
    let text = &mut out.text;
    for token in tokens {
        let part = match token {
            Token::Date(part) => *part,
            Token::Literal(s) => {
                text.push_str(s);
                continue;
            }
            Token::Fill(c) => {
                out.fill = Some((text.len(), *c));
                continue;
            }
            Token::Slash => {
                text.push('/');
                continue;
            }
            Token::Comma => {
                text.push(',');
                continue;
            }
            Token::Point => {
                text.push('.');
                continue;
            }
            Token::Digit(Digit::Zero) => {
                text.push('0');
                continue;
            }
            _ => continue,
        };
        let padded = |n: i64, width: usize| format!("{n:0width$}");
        let short = |n: i64, run: usize| padded(n, run.min(2));
        text.push_str(&match part {
            DatePart::Year(run) if run <= 2 => padded(parts.year.rem_euclid(100), 2),
            DatePart::Year(_) => padded(parts.year, 4),
            DatePart::BuddhistYear(run) if run <= 2 => {
                padded((parts.year + 543).rem_euclid(100), 2)
            }
            DatePart::BuddhistYear(_) => padded(parts.year + 543, 4),
            DatePart::Month(run) => {
                let name = MONTHS[(parts.month as usize - 1).min(11)];
                match run {
                    1 | 2 => short(i64::from(parts.month), run),
                    3 => name[..3].to_owned(),
                    5 => name[..1].to_owned(),
                    _ => name.to_owned(),
                }
            }
            DatePart::Day(run) => short(i64::from(parts.day), run),
            DatePart::Weekday(run) => {
                let name = DAYS[parts.weekday as usize % 7];
                if run == 3 { &name[..3] } else { name }.to_owned()
            }
            DatePart::Hour(run) => {
                let hour = match (half_day, parts.hour % 12) {
                    (false, _) => parts.hour,
                    (true, 0) => 12,
                    (true, hour) => hour,
                };
                short(i64::from(hour), run)
            }
            DatePart::Minute(run) => short(i64::from(parts.minute), run),
            DatePart::Second(run) => short(i64::from(parts.second), run),
            DatePart::Fraction(places) => {
                let digits = format!("{:09}", parts.nanos);
                format!(".{}", &digits[..places.min(9)])
            }
            DatePart::AmPm { short, lower } => {
                let word = if parts.hour < 12 { "AM" } else { "PM" };
                let word = if short { &word[..1] } else { word };
                if lower {
                    word.to_ascii_lowercase()
                } else {
                    word.to_owned()
                }
            }
            DatePart::ElapsedHours(run) => padded(total_seconds / 3600, run),
            DatePart::ElapsedMinutes(run) => padded(total_seconds / 60, run),
            DatePart::ElapsedSeconds(run) => padded(total_seconds, run),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(code: &str, value: f64) -> String {
        NumberFormat::parse(code)
            .format(&Value::Number(value), false)
            .text
    }

    #[test]
    fn numbers_follow_their_placeholders() {
        for (code, value, expected) in [
            ("0", 2.5, "3"),
            ("0.00", 1.005, "1.01"),
            ("0.00", -3.1449, "-3.14"),
            ("#,##0", 1234567.0, "1,234,567"),
            ("#,##0", 0.0, "0"),
            ("#,###", 0.0, ""),
            ("#,##0.00", 999.999, "1,000.00"),
            ("0,000", 5.0, "0,005"),
            ("0.##", 1.5, "1.5"),
            ("0.##", 1.0, "1."),
            ("0.0?", 1.5, "1.5 "),
            ("???", 5.0, "  5"),
            (".00", 0.5, ".50"),
            (".00", 12.5, "12.50"),
            ("0%", 0.25, "25%"),
            ("0.0%", 0.12345, "12.3%"),
            ("0.00%", 1.1, "110.00%"),
            ("#,##0,", 1234567.0, "1,235"),
            ("0.0,,\"M\"", 12_345_678.0, "12.3M"),
            ("$#,##0.00", -5.5, "-$5.50"),
            ("$#,##0_);($#,##0)", -1500.0, "($1,500)"),
            ("$#,##0_);($#,##0)", 1500.0, "$1,500 "),
            ("[$€-407] #,##0.00", 12.0, "€ 12.00"),
            ("[$-409]0.0", 1.0, "1.0"),
            ("000-00-0000", 123456789.0, "123-45-6789"),
            ("(###) ###-####", 5551234567.0, "(555) 123-4567"),
            ("00000", 42.0, "00042"),
            ("0\"x\"", 3.0, "3x"),
            ("\\#0", 3.0, "#3"),
            ("0.00E+00", 12345.678, "1.23E+04"),
            ("0.00E+00", 0.000123, "1.23E-04"),
            ("0.0E-0", 1500.0, "1.5E3"),
            ("##0.0E+0", 12345.0, "12.3E+3"),
            ("##0.0E+0", 999_960.0, "1.0E+6"),
            ("0E+00", 0.0, "0E+00"),
            ("General", 0.1 + 0.2, "0.3"),
            ("General\" units\"", 4.0, "4 units"),
            ("@", 12.5, "12.5"),
            ("0.0000000000", 1.0 / 3.0, "0.3333333333"),
        ] {
            assert_eq!(show(code, value), expected, "{code} of {value}");
        }
    }

    #[test]
    fn sections_and_conditions_pick_the_right_format() {
        let code = "#,##0;(#,##0);\"zero\";\"text: \"@";
        assert_eq!(show(code, 5.0), "5");
        assert_eq!(show(code, -5.0), "(5)");
        assert_eq!(show(code, 0.0), "zero");
        let format = NumberFormat::parse(code);
        assert_eq!(format.format(&Value::text("hi"), false).text, "text: hi");
        assert_eq!(show(";;;", 5.0), "");
        assert_eq!(
            NumberFormat::parse(";;;")
                .format(&Value::text("x"), false)
                .text,
            ""
        );

        let code = "[<1000]0;[<1000000]0.0,\"K\";0.0,,\"M\"";
        assert_eq!(show(code, 950.0), "950");
        assert_eq!(show(code, 1500.0), "1.5K");
        assert_eq!(show(code, 2_500_000.0), "2.5M");
        assert_eq!(show(code, -5.0), "-5");

        let red = NumberFormat::parse("0;[Red]-0").format(&Value::Number(-2.0), false);
        assert_eq!((red.text.as_str(), red.color), ("-2", Some([255, 0, 0])));
        assert_eq!(show("[>=100][Blue]0;[Color 3]0.0", 5.0), "5.0");
    }

    #[test]
    fn accounting_formats_say_where_to_fill() {
        let code = builtin_format(44).unwrap();
        let shown = NumberFormat::parse(code).format(&Value::Number(1234.5), false);
        assert_eq!(shown.text, " $1,234.50 ");
        assert_eq!(shown.fill, Some((2, ' ')));
        let zero = NumberFormat::parse(code).format(&Value::Number(0.0), false);
        assert_eq!(zero.text, " $-   ");
        let negative = NumberFormat::parse(code).format(&Value::Number(-7.0), false);
        assert_eq!(negative.text, " $(7.00)");
    }

    #[test]
    fn fractions_use_the_closest_denominator() {
        assert_eq!(show("# ?/?", 1.5), "1 1/2");
        assert_eq!(show("# ?/?", 0.333), " 1/3");
        assert_eq!(show("# ??/??", 3.1414), "3 14/99");
        assert_eq!(show("?/?", 1.25), "5/4");
        assert_eq!(show("# ?/8", 2.4), "2 3/8");
        assert_eq!(show("# ?/?", 2.0), "2    ");
        assert_eq!(show("# ?/?", 0.999), "1    ");
        assert_eq!(show("# ??/16", 0.5), "  8/16");
    }

    #[test]
    fn dates_and_times_read_as_excel_shows_them() {
        let noon = 45_000.5;
        for (code, value, expected) in [
            ("yyyy-mm-dd", noon, "2023-03-15"),
            ("m/d/yy h:mm", noon, "3/15/23 12:00"),
            ("dddd, mmmm d, yyyy", noon, "Wednesday, March 15, 2023"),
            ("ddd dd mmm", noon, "Wed 15 Mar"),
            ("mmmmm", noon, "M"),
            ("h:mm AM/PM", noon, "12:00 PM"),
            ("h AM/PM", 0.0, "12 AM"),
            ("h:mm a/p", 0.75, "6:00 p"),
            ("hh:mm:ss", 0.999_999, "00:00:00"),
            ("mm:ss.00", 0.000_722_338, "01:02.41"),
            ("[h]:mm", 1.5, "36:00"),
            ("[mm]:ss", 0.05, "72:00"),
            ("[ss]", 0.001, "86"),
            ("[h]:mm:ss", -0.5, "-12:00:00"),
            ("yyyy-mm-dd", 60.0, "1900-02-29"),
            ("yyyy-mm-dd", 59.0, "1900-02-28"),
            ("yyyy-mm-dd", 1.0, "1900-01-01"),
            ("yyyy-mm-dd", 0.0, "1900-01-00"),
            ("ddd", 1.0, "Sun"),
            ("yyyy-mm-dd", -1.0, UNPRINTABLE),
            ("yyyy-mm-dd", 3e6, UNPRINTABLE),
            (
                "[$-F800]dddd, mmmm dd, yyyy",
                noon,
                "Wednesday, March 15, 2023",
            ),
            ("yyyy\"年\"m\"月\"d\"日\"", noon, "2023年3月15日"),
            ("m/d", noon, "3/15"),
        ] {
            assert_eq!(show(code, value), expected, "{code} of {value}");
        }
        let mac = NumberFormat::parse("yyyy-mm-dd").format(&Value::Number(0.0), true);
        assert_eq!(mac.text, "1904-01-01");
        assert_eq!(serial_from_date(2023, 3, 15, false), 45_000.0);
        assert_eq!(serial_from_date(1900, 1, 1, false), 1.0);
        assert_eq!(serial_from_date(1904, 1, 1, true), 0.0);
        assert!(NumberFormat::parse("[Red]d mmm").is_date());
        assert!(!NumberFormat::parse("[Red]0.00\"d\"").is_date());
    }

    #[test]
    fn general_keeps_eleven_characters() {
        for (value, expected) in [
            (0.0, "0"),
            (1234.5, "1234.5"),
            (-0.1, "-0.1"),
            (1.0 / 3.0, "0.333333333"),
            (12345.678901234, "12345.6789"),
            (12345678901.0, "12345678901"),
            (123456789012.0, "1.23457E+11"),
            (0.00001, "0.00001"),
            (0.0000123456, "1.23456E-05"),
            (1e100, "1E+100"),
            (999999999999.0, "1E+12"),
            (99999999999.6, "1E+11"),
        ] {
            assert_eq!(general(value), expected, "{value}");
        }
        assert_eq!(full_precision(0.1 + 0.2), "0.3");
        assert_eq!(full_precision(1234567.891234), "1234567.891234");
        assert_eq!(full_precision(1e-12), "1E-12");
    }

    #[test]
    fn malformed_codes_never_panic() {
        for code in [
            "",
            ";",
            "[",
            "[h",
            "\"",
            "\\",
            "_",
            "*",
            "0/",
            "/0",
            "?/",
            "E+",
            "0E+",
            ".",
            "0..0",
            "[$",
            "[>]0",
            "[Color 99]0",
            "#,,,.,,#",
            "0/0/0",
            "yyyyyyyyyyyy",
            "%%%%0",
            "# ?/0",
            "am/pm",
            "é0ü",
            "0 0/0 0",
        ] {
            for value in [0.0, -1.5, 1e300, 1e-300, 123.456] {
                let _ = show(code, value);
            }
            let _ = NumberFormat::parse(code).format(&Value::text("x"), true);
        }
    }

    #[test]
    fn builtin_ids_round_trip() {
        for id in [0, 1, 4, 9, 14, 22, 44, 49] {
            assert_eq!(builtin_id(builtin_format(id).unwrap()), Some(id));
        }
        assert_eq!(builtin_id("0.000"), None);
    }

    /// Formats come from files, so any text has to be safe.
    #[test]
    fn no_format_breaks_a_value() {
        const PARTS: &[&str] = &[
            "0", "#", "?", ".", ",", "%", "E+", "E-", "/", "1", "300", ";", "@", "General", "[h]",
            "[m]", "[s]", "[$-409]", "[Red]", "[>1]", "[<=-5]", "[", "]", "\"", "\"x\"", "\\", "_",
            "_)", "*", "* ", "y", "yyyy", "m", "mm", "mmmmm", "d", "dddd", "h", "hh", "s", "ss",
            ".000", "AM/PM", "A/P", " ", "-", "(", ")", "é", "😀", "e", "b", "g",
        ];
        let values = [
            0.0,
            1.0,
            -1.0,
            0.5,
            1234.5678,
            -1e9,
            45292.75,
            1e15,
            1e300,
            -1e300,
            1e-300,
            f64::MAX,
            f64::MIN_POSITIVE,
            2958465.99999,
        ];
        let rounds: usize = std::env::var("ROUNDS").map_or(3_000, |r| r.parse().unwrap());
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |count: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % count as u64) as usize
        };
        for _ in 0..rounds {
            let code: String = (0..=next(8)).map(|_| PARTS[next(PARTS.len())]).collect();
            for value in values {
                let run = || format_value(&code, &Value::Number(value), false);
                assert!(
                    std::panic::catch_unwind(run).is_ok(),
                    "{code:?} with {value}"
                );
            }
            format_value(&code, &Value::text("é"), true);
        }
    }
}
