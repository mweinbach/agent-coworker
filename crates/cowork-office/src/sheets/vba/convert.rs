//! Turns values into each other and calculates with them, by the rules of VBA.

use std::cmp::Ordering;

use super::byte_text;
use super::dates;
use super::decimal::Decimal;
use super::fault::{Fault, Res};
use super::value::{Text, Type, Value, check_memory};

fn mismatch<T>() -> Res<T> {
    Err(Fault::new(13))
}

/// Rounds a half to the even neighbor, as VBA does.
pub fn round_even(v: f64) -> f64 {
    v.round_ties_even()
}

/// A number written in text, with a sign, a currency sign, thousands separators, or &H.
pub fn parse_number(text: &str) -> Option<f64> {
    let text = text.trim();
    if let Some(digits) = text.strip_prefix("&H").or_else(|| text.strip_prefix("&h")) {
        let value = i64::from_str_radix(digits.trim_end_matches('&'), 16).ok()?;
        return Some(match digits.len() {
            0..=4 => f64::from(value as u16 as i16),
            5..=8 => f64::from(value as u32 as i32),
            _ => value as f64,
        });
    }
    if let Some(digits) = text.strip_prefix("&O").or_else(|| text.strip_prefix("&o")) {
        return i64::from_str_radix(digits.trim_end_matches('&'), 8)
            .ok()
            .map(|v| v as f64);
    }
    if text.ends_with('%') {
        return None;
    }
    // The cells of a sheet take numbers in the same forms, except for the letter D in exponents.
    let plain = text.strip_suffix('-').map(|t| format!("-{}", t.trim()));
    let text = plain.as_deref().unwrap_or(text).replace(['D', 'd'], "E");
    crate::sheets::input::parse_number(&text).map(|n| n.0)
}

pub fn to_double(value: &Value) -> Res<f64> {
    Ok(match value {
        Value::Empty => 0.0,
        Value::Bool(v) => {
            if *v {
                -1.0
            } else {
                0.0
            }
        }
        Value::Byte(v) => f64::from(*v),
        Value::Integer(v) => f64::from(*v),
        Value::Long(v) => f64::from(*v),
        Value::LongLong(v) => *v as f64,
        Value::Single(v) => f64::from(*v),
        Value::Double(v) | Value::Date(v) => *v,
        Value::Currency(v) => *v as f64 / 10_000.0,
        Value::Decimal(v) => v.to_double(),
        Value::Text(text) => parse_number(text).ok_or_else(|| Fault::new(13))?,
        Value::Null => return Err(Fault::new(94)),
        Value::Nothing => return Err(Fault::new(91)),
        Value::Missing
        | Value::Bytes(_)
        | Value::Error(_)
        | Value::Object(_)
        | Value::Array(_)
        | Value::Record(_) => {
            return mismatch();
        }
    })
}

/// A number with all the digits that its type has.
pub fn to_decimal(value: &Value) -> Res<Decimal> {
    match value {
        Value::Decimal(v) => Ok(**v),
        Value::Currency(v) => Ok(Decimal::from_currency(*v)),
        Value::LongLong(v) => Ok(Decimal::from(*v)),
        Value::Single(v) => Decimal::from_double(f64::from(*v), 7),
        Value::Text(text) => {
            let v = to_double(value)?;
            // Text can have more digits than another number.
            let sign = |c: char| c == '$' || c == ',' || c.is_whitespace();
            let plain: String = text.chars().filter(|c| !sign(*c)).collect();
            match Decimal::parse(&plain)? {
                Some(v) => Ok(v),
                None => Decimal::from_double(v, 15),
            }
        }
        _ => Decimal::from_double(to_double(value)?, 15),
    }
}

/// A finite number, or an overflow.
pub fn double(v: f64) -> Res {
    if v.is_finite() {
        Ok(Value::Double(v))
    } else {
        Err(Fault::new(6))
    }
}

/// A whole number, where a half goes to the even neighbor.
pub fn to_whole(value: &Value) -> Res<i64> {
    match value {
        Value::Byte(v) => Ok(i64::from(*v)),
        Value::Integer(v) => Ok(i64::from(*v)),
        Value::Long(v) => Ok(i64::from(*v)),
        Value::LongLong(v) => Ok(*v),
        Value::Decimal(v) => v.to_whole(),
        Value::Text(text) if text.len() > 15 => to_decimal(value)?.to_whole(),
        _ => {
            let v = round_even(to_double(value)?);
            if v.abs() < 9.2e18 {
                Ok(v as i64)
            } else {
                Err(Fault::new(6))
            }
        }
    }
}

pub fn to_long(value: &Value) -> Res<i32> {
    i32::try_from(to_whole(value)?).map_err(|_| Fault::new(6))
}

/// The smallest type for a whole number that is at least a Long.
pub fn whole(v: i64) -> Value {
    i32::try_from(v).map_or(Value::LongLong(v), Value::Long)
}

pub fn to_bool(value: &Value) -> Res<bool> {
    match value {
        Value::Bool(v) => Ok(*v),
        Value::Text(text) if text.trim().eq_ignore_ascii_case("true") => Ok(true),
        Value::Text(text) if text.trim().eq_ignore_ascii_case("false") => Ok(false),
        _ => Ok(to_double(value)? != 0.0),
    }
}

/// A number with this many digits, as Str and CStr write it.
fn digits(v: f64, count: usize) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if !v.is_finite() {
        return if v.is_nan() { "nan" } else { "inf" }.into();
    }
    let text = format!("{:.*e}", count - 1, v.abs());
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let mut digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    digits.truncate(digits.trim_end_matches('0').len().max(1));
    let sign = if v < 0.0 { "-" } else { "" };
    if exponent < -4 || exponent >= count as i32 {
        let (first, rest) = digits.split_at(1);
        let point = if rest.is_empty() { "" } else { "." };
        let side = if exponent < 0 { '-' } else { '+' };
        return format!("{sign}{first}{point}{rest}E{side}{:02}", exponent.abs());
    }
    if exponent < 0 {
        let zeros = "0".repeat(-exponent as usize - 1);
        return format!("{sign}0.{zeros}{digits}");
    }
    let whole = exponent as usize + 1;
    if digits.len() <= whole {
        return format!("{sign}{digits}{}", "0".repeat(whole - digits.len()));
    }
    format!("{sign}{}.{}", &digits[..whole], &digits[whole..])
}

fn currency_text(v: i64) -> String {
    let sign = if v < 0 { "-" } else { "" };
    let size = v.unsigned_abs();
    let text = format!("{sign}{}.{:04}", size / 10_000, size % 10_000);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

pub fn to_text(value: &Value) -> Res<Text> {
    Ok(match value {
        Value::Text(text) => text.clone(),
        Value::Empty => Text::new(""),
        Value::Bool(v) => Text::new(if *v { "True" } else { "False" }),
        Value::Byte(v) => Text::new(v.to_string()),
        Value::Integer(v) => Text::new(v.to_string()),
        Value::Long(v) => Text::new(v.to_string()),
        Value::LongLong(v) => Text::new(v.to_string()),
        Value::Single(v) => Text::new(digits(f64::from(*v), 7)),
        Value::Double(v) => Text::new(digits(*v, 15)),
        Value::Currency(v) => Text::new(currency_text(*v)),
        Value::Date(v) => Text::new(dates::to_text(*v)),
        Value::Decimal(v) => Text::new(v.to_string()),
        Value::Bytes(bytes) => Text::new(byte_text::decode(bytes)),
        Value::Array(array) if byte_text::is_byte_array(array) => {
            Text::new(byte_text::decode(&byte_text::of_array(array)))
        }
        Value::Error(code) => Text::new(format!("Error {code}")),
        Value::Null => return Err(Fault::new(94)),
        Value::Nothing => return Err(Fault::new(91)),
        Value::Missing | Value::Object(_) | Value::Array(_) | Value::Record(_) => {
            return mismatch();
        }
    })
}

pub fn to_date(value: &Value) -> Res<f64> {
    let serial = match value {
        Value::Text(text) => match dates::parse(text) {
            Some(serial) => serial,
            None => to_double(value)?,
        },
        _ => to_double(value)?,
    };
    if dates::is_valid(serial) {
        Ok(serial)
    } else {
        Err(Fault::new(6))
    }
}

pub fn to_currency(value: &Value) -> Res<i64> {
    if let Value::Currency(v) = value {
        return Ok(*v);
    }
    if let Value::Decimal(_) | Value::Text(_) | Value::LongLong(_) = value {
        return to_decimal(value)?.to_currency();
    }
    let v = round_even(to_double(value)? * 10_000.0);
    if v.abs() < 9.2e18 {
        Ok(v as i64)
    } else {
        Err(Fault::new(6))
    }
}

/// The value as a variable of this type holds it. Types that need the project are left alone.
pub fn coerce(value: Value, kind: &Type) -> Res {
    fn fit<T: TryFrom<i64>>(value: &Value) -> Res<T> {
        T::try_from(to_whole(value)?).map_err(|_| Fault::new(6))
    }
    Ok(match (kind, value) {
        (Type::Variant | Type::Named(_), value) => value,
        (Type::Boolean, value) => Value::Bool(to_bool(&value)?),
        (Type::Byte, value) => Value::Byte(fit(&value)?),
        (Type::Integer, value) => Value::Integer(fit(&value)?),
        (Type::Long, Value::Long(v)) => Value::Long(v),
        (Type::Long, value) => Value::Long(fit(&value)?),
        (Type::LongLong, value) => Value::LongLong(to_whole(&value)?),
        (Type::Single, value) => {
            let v = to_double(&value)? as f32;
            if !v.is_finite() {
                return Err(Fault::new(6));
            }
            Value::Single(v)
        }
        (Type::Double, value) => Value::Double(to_double(&value)?),
        (Type::Currency, value) => Value::Currency(to_currency(&value)?),
        (Type::Decimal, value @ Value::Decimal(_)) => value,
        (Type::Decimal, value) => to_decimal(&value)?.into(),
        (Type::Date, value) => Value::Date(to_date(&value)?),
        (Type::String, value) => Value::Text(to_text(&value)?),
        (Type::FixedString(count), value) => {
            let text = to_text(&value)?;
            let count = *count as usize;
            let part = text.part(0, count);
            let missing = count.saturating_sub(part.chars().count());
            check_memory(missing)?;
            Value::text(format!("{part}{}", " ".repeat(missing)))
        }
        // The length is looked up before anything is put into the variable.
        (Type::SizedString(_), value) => Value::Text(to_text(&value)?),
        (Type::Object, value @ (Value::Object(_) | Value::Nothing)) => value,
        (Type::Object, _) => return Err(Fault::new(424)),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    Add,
    Subtract,
    Multiply,
    Divide,
    WholeDivide,
    Modulo,
    Power,
    Join,
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    Is,
    Like,
    And,
    Or,
    Xor,
    Equivalent,
    Implies,
}

/// How far a number type reaches. The result of a calculation has the wider one.
fn rank(value: &Value) -> u8 {
    match value {
        Value::Byte(_) => 1,
        Value::Empty | Value::Bool(_) | Value::Integer(_) => 2,
        Value::Long(_) => 3,
        Value::LongLong(_) => 4,
        Value::Single(_) => 5,
        Value::Currency(_) => 7,
        Value::Date(_) => 8,
        _ => 6,
    }
}

/// The same for a Decimal, which wins over all other numbers.
fn decimal_arithmetic(op: Operator, a: &Value, b: &Value) -> Res {
    let (x, y) = (to_decimal(a)?, to_decimal(b)?);
    let v = match op {
        Operator::Add => x.plus(y),
        Operator::Subtract => x.minus(y),
        Operator::Multiply => x.times(y),
        _ => x.over(y),
    };
    Ok(v?.into())
}

fn is_decimal(a: &Value, b: &Value) -> bool {
    matches!(a, Value::Decimal(_)) || matches!(b, Value::Decimal(_))
}

/// Whether a number next to a Single leaves the result one.
fn is_single(first: u8, second: u8) -> bool {
    first.max(second) == 5 && first.min(second) != 3 && first.min(second) != 4
}

fn arithmetic(op: Operator, a: &Value, b: &Value) -> Res {
    let (first, second) = (rank(a), rank(b));
    let rank = first.max(second);
    if rank <= 4 {
        let (x, y) = (to_whole(a)?, to_whole(b)?);
        let exact = match op {
            Operator::Add => x.checked_add(y),
            Operator::Subtract => x.checked_sub(y),
            _ => x.checked_mul(y),
        };
        // A result that does not fit gets the next wider type, as it does in a Variant.
        return Ok(match exact {
            Some(v) if rank == 1 && u8::try_from(v).is_ok() => Value::Byte(v as u8),
            Some(v) if rank <= 2 && i16::try_from(v).is_ok() => Value::Integer(v as i16),
            Some(v) => whole(v),
            None => return arithmetic(op, &Value::Double(x as f64), &Value::Double(y as f64)),
        });
    }
    if is_decimal(a, b) && (rank != 8 || op == Operator::Multiply) {
        return decimal_arithmetic(op, a, b);
    }
    let (x, y) = (to_double(a)?, to_double(b)?);
    let v = match op {
        Operator::Add => x + y,
        Operator::Subtract => x - y,
        _ => x * y,
    };
    if !v.is_finite() {
        return Err(Fault::new(6));
    }
    Ok(match rank {
        5 if is_single(first, second) && (v as f32).is_finite() => Value::Single(v as f32),
        // A price times a number with a fraction is no price any more.
        7 if op == Operator::Multiply && matches!(first.min(second), 5 | 6) => Value::Double(v),
        7 => {
            let (x, y) = (i128::from(to_currency(a)?), i128::from(to_currency(b)?));
            let exact = match op {
                Operator::Add => x + y,
                Operator::Subtract => x - y,
                _ if first == second => (x * y + 5_000 * (x * y).signum()) / 10_000,
                _ => return Ok(Value::Currency(to_currency(&Value::Double(v))?)),
            };
            Value::Currency(i64::try_from(exact).map_err(|_| Fault::new(6))?)
        }
        // The time between two dates is a number.
        8 if op == Operator::Subtract && first == second => Value::Double(v),
        8 if op != Operator::Multiply && dates::is_valid(v) => Value::Date(v),
        _ => Value::Double(v),
    })
}

/// Joins two texts.
pub fn join(a: &Value, b: &Value) -> Res {
    if matches!((a, b), (Value::Null, Value::Null)) {
        return Ok(Value::Null);
    }
    if matches!(a, Value::Bytes(_)) || matches!(b, Value::Bytes(_)) {
        // Two halves can make a letter.
        let bytes = |v: &Value| match v {
            Value::Null => Ok(Vec::new()),
            v => byte_text::to_bytes(v),
        };
        let mut joined = bytes(a)?;
        joined.extend(bytes(b)?);
        return byte_text::from_bytes(joined);
    }
    let text = |v: &Value| match v {
        Value::Null => Ok(Text::new("")),
        v => to_text(v),
    };
    let (a, b) = (text(a)?, text(b)?);
    check_memory(a.len() + b.len())?;
    let mut joined = String::with_capacity(a.len() + b.len());
    joined.push_str(&a);
    joined.push_str(&b);
    Ok(Value::text(joined))
}

fn logic(op: Operator, a: &Value, b: &Value) -> Res {
    // Null means that the answer is not known, unless the other side decides it.
    if matches!(a, Value::Null) || matches!(b, Value::Null) {
        let other = if matches!(a, Value::Null) { b } else { a };
        let known = match other {
            Value::Null => None,
            other => Some(to_whole(other)?),
        };
        return Ok(match (op, known) {
            (Operator::And, Some(0)) => other.clone(),
            (Operator::Or, Some(v)) if v != 0 => other.clone(),
            _ => Value::Null,
        });
    }
    let apply = |x: i64, y: i64| match op {
        Operator::And => x & y,
        Operator::Or => x | y,
        Operator::Xor => x ^ y,
        Operator::Equivalent => !(x ^ y),
        _ => !x | y,
    };
    if let (Value::Bool(x), Value::Bool(y)) = (a, b) {
        return Ok(Value::Bool(apply(-i64::from(*x), -i64::from(*y)) != 0));
    }
    // Text such as "True" counts as a Boolean here.
    let number = |v: &Value| match v {
        Value::Text(t) if parse_number(t).is_none() => to_bool(v).map(|b| -i64::from(b)),
        v => to_whole(v),
    };
    let v = apply(number(a)?, number(b)?);
    Ok(if rank(a).max(rank(b)) <= 2 {
        i16::try_from(v).map_or_else(|_| whole(v), Value::Integer)
    } else {
        whole(v)
    })
}

pub fn not(value: &Value) -> Res {
    Ok(match value {
        Value::Null => Value::Null,
        Value::Bool(v) => Value::Bool(!v),
        Value::Byte(v) => Value::Byte(!v),
        Value::Empty => Value::Integer(-1),
        Value::Integer(v) => Value::Integer(!v),
        Value::Text(t) if parse_number(t).is_none() => Value::Bool(!to_bool(value)?),
        value => whole(!to_whole(value)?),
    })
}

pub fn negate(value: &Value) -> Res {
    Ok(match value {
        Value::Null => Value::Null,
        Value::Single(v) => Value::Single(-v),
        Value::Double(v) => Value::Double(-v),
        Value::Date(v) => Value::Date(-v),
        Value::Currency(v) => Value::Currency(v.checked_neg().ok_or_else(|| Fault::new(6))?),
        Value::Decimal(v) => v.negated().into(),
        Value::Text(_) => Value::Double(-to_double(value)?),
        value => arithmetic(Operator::Subtract, &Value::Integer(0), value)?,
    })
}

/// Whether text counts as larger or smaller by its letters or by their codes.
pub fn compare_text(a: &str, b: &str, ignores_case: bool) -> Ordering {
    if ignores_case {
        a.to_lowercase().cmp(&b.to_lowercase())
    } else {
        a.cmp(b)
    }
}

/// How a comparison treats a number next to text. That depends on how both are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mixed {
    /// One side is text by declaration, so both are compared as text.
    AsText,
    /// The number is one by declaration, so both are compared as numbers.
    AsNumbers,
    /// Both come from Variants, where any number is smaller than any text.
    ByKind,
}

/// Compares two values, or gives nothing when one of them is Null.
pub fn compare(a: &Value, b: &Value, ignores_case: bool, mixed: Mixed) -> Res<Option<Ordering>> {
    let number = |v: f64, w: f64| v.partial_cmp(&w).unwrap_or(Ordering::Equal);
    Ok(Some(match (a, b) {
        (Value::Null, _) | (_, Value::Null) => return Ok(None),
        (Value::Text(a), Value::Text(b)) => compare_text(a, b, ignores_case),
        (Value::Text(a), Value::Empty) => compare_text(a, "", ignores_case),
        (Value::Empty, Value::Text(b)) => compare_text("", b, ignores_case),
        (Value::Long(a), Value::Long(b)) => a.cmp(b),
        (Value::LongLong(_), _) | (_, Value::LongLong(_)) if rank(a).max(rank(b)) <= 4 => {
            to_whole(a)?.cmp(&to_whole(b)?)
        }
        (Value::Currency(a), Value::Currency(b)) => a.cmp(b),
        (Value::Error(a), Value::Error(b)) => a.cmp(b),
        (Value::Bytes(_), _) | (_, Value::Bytes(_)) => {
            byte_text::to_bytes(a)?.cmp(&byte_text::to_bytes(b)?)
        }
        (Value::Text(_), n) | (n, Value::Text(_)) if n.is_number() => {
            let is_text_first = matches!(a, Value::Text(_));
            match mixed {
                Mixed::AsText => compare_text(&to_text(a)?, &to_text(b)?, ignores_case),
                Mixed::ByKind if is_text_first => Ordering::Greater,
                Mixed::ByKind => Ordering::Less,
                Mixed::AsNumbers => {
                    let read = |v: &Value| {
                        if matches!(n, Value::Date(_)) {
                            to_date(v)
                        } else if matches!(n, Value::Bool(_)) {
                            to_bool(v).map(|b| if b { -1.0 } else { 0.0 })
                        } else {
                            to_double(v)
                        }
                    };
                    number(read(a)?, read(b)?)
                }
            }
        }
        // A number that is too large for a Decimal is compared with fewer digits.
        _ if is_decimal(a, b)
            && let (Ok(a), Ok(b)) = (to_decimal(a), to_decimal(b)) =>
        {
            a.cmp(&b)
        }
        _ => number(to_double(a)?, to_double(b)?),
    }))
}

/// Calculates with the numbers that most loops use, before all other types are looked at.
fn quick(op: Operator, a: &Value, b: &Value) -> Option<Value> {
    let long = |v: &Value| match v {
        Value::Integer(v) => Some(i32::from(*v)),
        Value::Long(v) => Some(*v),
        _ => None,
    };
    let order = match (a, b) {
        // Two Integers can have a result that is an Integer.
        (Value::Integer(_), Value::Integer(_)) => return None,
        (Value::Integer(_) | Value::Long(_), Value::Integer(_) | Value::Long(_)) => {
            let (x, y) = (long(a)?, long(b)?);
            let result = match op {
                Operator::Add => x.checked_add(y),
                Operator::Subtract => x.checked_sub(y),
                Operator::Multiply => x.checked_mul(y),
                _ => None,
            };
            if result.is_some() {
                return result.map(Value::Long);
            }
            x.cmp(&y)
        }
        (Value::Double(_), Value::Double(_) | Value::Integer(_) | Value::Long(_))
        | (Value::Integer(_) | Value::Long(_), Value::Double(_)) => {
            let double = |v: &Value| match v {
                Value::Double(v) => Some(*v),
                v => long(v).map(f64::from),
            };
            let (x, y) = (double(a)?, double(b)?);
            let result = match op {
                Operator::Add => Some(x + y),
                Operator::Subtract => Some(x - y),
                Operator::Multiply => Some(x * y),
                _ => None,
            };
            if let Some(result) = result.filter(|v| v.is_finite()) {
                return Some(Value::Double(result));
            }
            x.partial_cmp(&y)?
        }
        (Value::Currency(x), Value::Currency(y)) => {
            let result = match op {
                Operator::Add => x.checked_add(*y),
                Operator::Subtract => x.checked_sub(*y),
                _ => None,
            };
            if result.is_some() {
                return result.map(Value::Currency);
            }
            x.cmp(y)
        }
        _ => return None,
    };
    ordered(op, order).map(Value::Bool)
}

/// The answer of a comparison, when the operator is one.
fn ordered(op: Operator, order: Ordering) -> Option<bool> {
    Some(match op {
        Operator::Equal => order.is_eq(),
        Operator::NotEqual => order.is_ne(),
        Operator::Less => order.is_lt(),
        Operator::LessOrEqual => order.is_le(),
        Operator::Greater => order.is_gt(),
        Operator::GreaterOrEqual => order.is_ge(),
        _ => return None,
    })
}

pub fn calculate(op: Operator, a: &Value, b: &Value, ignores_case: bool, mixed: Mixed) -> Res {
    use Operator as O;
    if let Some(result) = quick(op, a, b) {
        return Ok(result);
    }
    match op {
        O::Join => return join(a, b),
        O::And | O::Or | O::Xor | O::Equivalent | O::Implies => return logic(op, a, b),
        O::Equal | O::NotEqual | O::Less | O::LessOrEqual | O::Greater | O::GreaterOrEqual => {
            let order = compare(a, b, ignores_case, mixed)?;
            let is_true = order.and_then(|order| ordered(op, order));
            return Ok(is_true.map_or(Value::Null, Value::Bool));
        }
        _ => {}
    }
    if matches!(a, Value::Null) || matches!(b, Value::Null) {
        return Ok(Value::Null);
    }
    match op {
        O::Like => {
            let (text, pattern) = (to_text(a)?, to_text(b)?);
            is_like(&text, &pattern, ignores_case).map(Value::Bool)
        }
        O::Add if matches!((a, b), (Value::Text(_), Value::Text(_) | Value::Empty)) => join(a, b),
        O::Add if matches!((a, b), (Value::Empty, Value::Text(_))) => join(a, b),
        O::Add | O::Subtract | O::Multiply => arithmetic(op, a, b),
        O::Divide if is_decimal(a, b) => decimal_arithmetic(op, a, b),
        O::Divide => {
            let (x, y) = (to_double(a)?, to_double(b)?);
            if y == 0.0 {
                return Err(Fault::new(if x == 0.0 { 6 } else { 11 }));
            }
            if is_single(rank(a), rank(b)) && ((x / y) as f32).is_finite() {
                return Ok(Value::Single((x / y) as f32));
            }
            double(x / y)
        }
        O::Power => {
            let (x, y) = (to_double(a)?, to_double(b)?);
            if x < 0.0 && y.fract() != 0.0 || x == 0.0 && y < 0.0 {
                return Err(Fault::new(5));
            }
            double(x.powf(y))
        }
        O::WholeDivide | O::Modulo => {
            let (x, y) = (to_whole(a)?, to_whole(b)?);
            if y == 0 {
                return Err(Fault::new(11));
            }
            let v = if op == O::Modulo {
                x.wrapping_rem(y)
            } else {
                x.wrapping_div(y)
            };
            Ok(if rank(a).max(rank(b)) <= 2 {
                i16::try_from(v).map_or_else(|_| whole(v), Value::Integer)
            } else {
                whole(v)
            })
        }
        _ => mismatch(),
    }
}

enum Like {
    Any,
    One,
    Digit,
    Char(char),
    Set(bool, Vec<(char, char)>),
}

fn like_parts(pattern: &str) -> Res<Vec<Like>> {
    let mut parts = Vec::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        parts.push(match c {
            '*' => Like::Any,
            '?' => Like::One,
            '#' => Like::Digit,
            '[' => {
                let is_not = chars.next_if_eq(&'!').is_some();
                let mut set = Vec::new();
                loop {
                    let first = match chars.next() {
                        None => return Err(Fault::new(93)),
                        Some(']') => break,
                        Some(c) => c,
                    };
                    let mut last = first;
                    if chars.peek() == Some(&'-') {
                        chars.next();
                        match chars.peek() {
                            // A dash at the end stands for itself.
                            Some(']') => set.push(('-', '-')),
                            Some(_) => last = chars.next().unwrap_or(first),
                            None => return Err(Fault::new(93)),
                        }
                    }
                    if last < first {
                        return Err(Fault::new(93));
                    }
                    set.push((first, last));
                }
                if set.is_empty() && !is_not {
                    continue;
                }
                Like::Set(is_not, set)
            }
            c => Like::Char(c),
        });
    }
    Ok(parts)
}

/// Compares text with a pattern of the Like operator.
pub fn is_like(text: &str, pattern: &str, ignores_case: bool) -> Res<bool> {
    let lower = |t: &str| {
        if ignores_case {
            t.to_lowercase()
        } else {
            t.to_owned()
        }
    };
    let parts = like_parts(&lower(pattern))?;
    let text: Vec<char> = lower(text).chars().collect();
    let (mut t, mut p) = (0, 0);
    let mut retry: Option<(usize, usize)> = None;
    loop {
        if p == parts.len() && t == text.len() {
            return Ok(true);
        }
        let fits = match (parts.get(p), text.get(t)) {
            (Some(Like::Any), _) => {
                retry = Some((t, p));
                p += 1;
                continue;
            }
            (Some(Like::One), Some(_)) => true,
            (Some(Like::Digit), Some(c)) => c.is_ascii_digit(),
            (Some(Like::Char(wanted)), Some(c)) => wanted == c,
            (Some(Like::Set(is_not, set)), Some(c)) => {
                set.iter().any(|(first, last)| (first..=last).contains(&c)) != *is_not
            }
            _ => false,
        };
        if fits {
            t += 1;
            p += 1;
        } else if let Some((from, any)) = retry.filter(|r| r.0 < text.len()) {
            retry = Some((from + 1, any));
            t = from + 1;
            p = any + 1;
        } else {
            return Ok(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_become_text_as_in_vba() {
        for (value, text) in [
            (Value::Double(0.1 + 0.2), "0.3"),
            (Value::Double(1e15), "1E+15"),
            (Value::Double(123_456_789_012_345.0), "123456789012345"),
            (Value::Double(0.0001), "0.0001"),
            (Value::Double(0.00001), "1E-05"),
            (Value::Double(-1.5e-7), "-1.5E-07"),
            (Value::Single(1.1), "1.1"),
            (Value::Currency(-125_000), "-12.5"),
            (Value::Bool(true), "True"),
        ] {
            assert_eq!(&*to_text(&value).unwrap(), text);
        }
        for (text, value) in [
            ("1,234.5", 1234.5),
            ("&HFF", 255.0),
            ("&HFFFF", -1.0),
            ("12-", -12.0),
            (" 3e2 ", 300.0),
        ] {
            assert_eq!(parse_number(text), Some(value), "{text}");
        }
        assert_eq!(parse_number("12a"), None);
    }

    #[test]
    fn like_knows_sets_digits_and_wildcards() {
        for (text, pattern, expected) in [
            ("F", "[A-Z]", true),
            ("f", "[!A-Z]", true),
            ("a2a", "a#a", true),
            ("aM5b", "a[L-P]#[!c-e]", true),
            ("BAT123khg", "B?T*", true),
            ("CAT123khg", "B?T*", false),
            ("a-", "a[x-]", true),
            ("", "*", true),
            ("abcabd", "*ab?", true),
        ] {
            assert_eq!(
                is_like(text, pattern, false).unwrap(),
                expected,
                "{text} {pattern}"
            );
        }
        assert!(is_like("a", "[a", false).is_err());
    }
}
