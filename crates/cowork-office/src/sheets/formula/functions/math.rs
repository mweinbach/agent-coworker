//! Arithmetic, rounding, trigonometry, and sums.

use super::{
    ANY, Function, Kind, collect_numbers, new, number_at, number_of, operands, places, scalar,
    visit_numbers, whole_at,
};
use crate::sheets::formula::eval::{
    Array, Env, Operand, Res, Stop, add, number, power, to_number, to_text,
};
use crate::sheets::formula::parse::parse;
use crate::sheets::model::{ErrorKind, Value};

type One = fn(f64) -> f64;

/// A function of one number.
macro_rules! one {
    ($name:literal, $run:expr) => {
        scalar($name, 1, 1, |_, v| {
            const RUN: One = $run;
            Ok(number(RUN(to_number(&v[0])?)))
        })
    };
}

pub const FUNCTIONS: &[Function] = &[
    operands("SUM", 1, ANY, |env, args| Ok(sum(env, args)?.into())),
    new("SUMPRODUCT", 1, ANY, Kind::Arrays(sum_product)),
    operands("SUMSQ", 1, ANY, |env, args| {
        Ok(collect_numbers(env, args)?
            .iter()
            .map(|v| v * v)
            .sum::<f64>()
            .into())
    }),
    operands("SUMXMY2", 2, 2, |env, args| {
        pair_sum(env, args, |a, b| (a - b) * (a - b))
    }),
    operands("SUMX2MY2", 2, 2, |env, args| {
        pair_sum(env, args, |a, b| a * a - b * b)
    }),
    operands("SUMX2PY2", 2, 2, |env, args| {
        pair_sum(env, args, |a, b| a * a + b * b)
    }),
    operands("PRODUCT", 1, ANY, |env, args| {
        let numbers = collect_numbers(env, args)?;
        Ok(if numbers.is_empty() {
            0.0
        } else {
            numbers.iter().product()
        }
        .into())
    }),
    one!("ABS", f64::abs),
    one!("INT", |v| snap(v).floor()),
    one!("SIGN", |v| if v == 0.0 { 0.0 } else { v.signum() }),
    one!("EXP", f64::exp),
    one!("SQRT", |v| if v < 0.0 { f64::NAN } else { v.sqrt() }),
    one!("SQRTPI", |v| if v < 0.0 {
        f64::NAN
    } else {
        (v * std::f64::consts::PI).sqrt()
    }),
    one!("LN", |v| if v <= 0.0 { f64::NAN } else { v.ln() }),
    one!("LOG10", |v| if v <= 0.0 { f64::NAN } else { v.log10() }),
    one!("SIN", f64::sin),
    one!("COS", f64::cos),
    one!("TAN", f64::tan),
    one!("ASIN", f64::asin),
    one!("ACOS", f64::acos),
    one!("ATAN", f64::atan),
    one!("SINH", f64::sinh),
    one!("COSH", f64::cosh),
    one!("TANH", f64::tanh),
    one!("ASINH", f64::asinh),
    one!("ACOSH", f64::acosh),
    one!("ATANH", f64::atanh),
    one!("SEC", |v| 1.0 / v.cos()),
    scalar("CSC", 1, 1, |_, v| inverse(to_number(&v[0])?.sin())),
    scalar("COT", 1, 1, |_, v| inverse(to_number(&v[0])?.tan())),
    one!("ACOT", |v| std::f64::consts::FRAC_PI_2 - v.atan()),
    one!("DEGREES", f64::to_degrees),
    one!("RADIANS", f64::to_radians),
    one!("EVEN", |v| away(v / 2.0) * 2.0),
    one!("ODD", |v| if v == 0.0 {
        1.0
    } else {
        v.signum() * (((v.abs() - 1.0) / 2.0).ceil().max(0.0) * 2.0 + 1.0)
    }),
    scalar("PI", 0, 0, |_, _| Ok(Value::Number(std::f64::consts::PI))),
    scalar("ATAN2", 2, 2, |_, v| {
        let (x, y) = (to_number(&v[0])?, to_number(&v[1])?);
        if x == 0.0 && y == 0.0 {
            return Err(ErrorKind::Div0.into());
        }
        Ok(number(y.atan2(x)))
    }),
    scalar("LOG", 1, 2, |_, v| {
        let (value, base) = (to_number(&v[0])?, number_at(v, 1, 10.0)?);
        if value <= 0.0 || base <= 0.0 {
            return Err(ErrorKind::Num.into());
        }
        if base == 1.0 {
            return Err(ErrorKind::Div0.into());
        }
        Ok(number(if base == 10.0 {
            value.log10()
        } else {
            value.ln() / base.ln()
        }))
    }),
    scalar("POWER", 2, 2, |_, v| {
        power(to_number(&v[0])?, to_number(&v[1])?)
    }),
    scalar("MOD", 2, 2, |_, v| {
        let (a, b) = (to_number(&v[0])?, to_number(&v[1])?);
        if b == 0.0 {
            return Err(ErrorKind::Div0.into());
        }
        Ok(number(add(a, -(b * snap(a / b).floor()))))
    }),
    scalar("QUOTIENT", 2, 2, |_, v| {
        let (a, b) = (to_number(&v[0])?, to_number(&v[1])?);
        if b == 0.0 {
            return Err(ErrorKind::Div0.into());
        }
        Ok(number((a / b).trunc()))
    }),
    scalar("ROUND", 2, 2, |_, v| round_with(v, |x| (x + 0.5).floor())),
    scalar("ROUNDUP", 2, 2, |_, v| round_with(v, f64::ceil)),
    scalar("ROUNDDOWN", 2, 2, |_, v| round_with(v, f64::floor)),
    scalar("TRUNC", 1, 2, |_, v| round_with(v, f64::floor)),
    scalar("MROUND", 2, 2, |_, v| {
        let (value, step) = (to_number(&v[0])?, to_number(&v[1])?);
        if step == 0.0 {
            return Ok(Value::Number(0.0));
        }
        if value * step < 0.0 {
            return Err(ErrorKind::Num.into());
        }
        Ok(number(tidy((snap(value / step) + 0.5).floor() * step)))
    }),
    scalar("CEILING", 2, 2, |_, v| {
        let (value, step) = (to_number(&v[0])?, to_number(&v[1])?);
        if value > 0.0 && step < 0.0 {
            return Err(ErrorKind::Num.into());
        }
        Ok(number(multiple(value, step, f64::ceil)))
    }),
    scalar("FLOOR", 2, 2, |_, v| {
        let (value, step) = (to_number(&v[0])?, to_number(&v[1])?);
        if value > 0.0 && step < 0.0 {
            return Err(ErrorKind::Num.into());
        }
        if step == 0.0 && value != 0.0 {
            return Err(ErrorKind::Div0.into());
        }
        Ok(number(multiple(value, step, f64::floor)))
    }),
    scalar("CEILING.MATH", 1, 3, |_, v| {
        let (value, step) = (to_number(&v[0])?, number_at(v, 1, 1.0)?.abs());
        let away = value < 0.0 && number_at(v, 2, 0.0)? != 0.0;
        Ok(number(multiple(
            value,
            step,
            if away { f64::floor } else { f64::ceil },
        )))
    }),
    scalar("FLOOR.MATH", 1, 3, |_, v| {
        let (value, step) = (to_number(&v[0])?, number_at(v, 1, 1.0)?.abs());
        let toward = value < 0.0 && number_at(v, 2, 0.0)? != 0.0;
        Ok(number(multiple(
            value,
            step,
            if toward { f64::ceil } else { f64::floor },
        )))
    }),
    scalar("CEILING.PRECISE", 1, 2, precise_ceiling),
    scalar("ISO.CEILING", 1, 2, precise_ceiling),
    scalar("FLOOR.PRECISE", 1, 2, |_, v| {
        let step = number_at(v, 1, 1.0)?.abs();
        Ok(number(multiple(to_number(&v[0])?, step, f64::floor)))
    }),
    scalar("FACT", 1, 1, |_, v| {
        let n = whole_at(v, 0, 0.0)?;
        if !(0..=170).contains(&n) {
            return Err(ErrorKind::Num.into());
        }
        Ok(number((1..=n).map(|i| i as f64).product()))
    }),
    scalar("FACTDOUBLE", 1, 1, |_, v| {
        let n = whole_at(v, 0, 0.0)?;
        if !(-1..=300).contains(&n) {
            return Err(ErrorKind::Num.into());
        }
        Ok(number((1..=n).rev().step_by(2).map(|i| i as f64).product()))
    }),
    scalar("COMBIN", 2, 2, |_, v| {
        combinations(whole_at(v, 0, 0.0)?, whole_at(v, 1, 0.0)?)
    }),
    scalar("COMBINA", 2, 2, |_, v| {
        let (n, k) = (whole_at(v, 0, 0.0)?, whole_at(v, 1, 0.0)?);
        if n == 0 && k == 0 {
            return Ok(Value::Number(1.0));
        }
        combinations(n + k - 1, k)
    }),
    scalar("PERMUT", 2, 2, |_, v| {
        let (n, k) = (whole_at(v, 0, 0.0)?, whole_at(v, 1, 0.0)?);
        if n < 0 || k < 0 || n < k || k > 1000 {
            return Err(ErrorKind::Num.into());
        }
        Ok(number((0..k).map(|i| (n - i) as f64).product()))
    }),
    operands("GCD", 1, ANY, |env, args| divisors(env, args, 0, gcd)),
    operands("LCM", 1, ANY, |env, args| {
        divisors(env, args, 1, |a, b| {
            if a == 0 || b == 0 {
                0
            } else {
                (a / gcd(a, b)).saturating_mul(b)
            }
        })
    }),
    scalar("BASE", 2, 3, |_, v| {
        let (value, radix, width) = (
            whole_at(v, 0, 0.0)?,
            whole_at(v, 1, 0.0)?,
            whole_at(v, 2, 0.0)?,
        );
        if value < 0 || !(2..=36).contains(&radix) || !(0..=255).contains(&width) {
            return Err(ErrorKind::Num.into());
        }
        Ok(Value::text(in_base(value, radix, width as usize)))
    }),
    scalar("DECIMAL", 2, 2, |_, v| {
        let radix = whole_at(v, 1, 10.0)?;
        if !(2..=36).contains(&radix) {
            return Err(ErrorKind::Num.into());
        }
        from_base(&to_text(&v[0])?, radix as u32)
    }),
    scalar("BIN2DEC", 1, 1, |_, v| signed_from(&to_text(&v[0])?, 2)),
    scalar("OCT2DEC", 1, 1, |_, v| signed_from(&to_text(&v[0])?, 8)),
    scalar("HEX2DEC", 1, 1, |_, v| signed_from(&to_text(&v[0])?, 16)),
    scalar("DEC2BIN", 1, 2, |_, v| signed_to(v, 2)),
    scalar("DEC2OCT", 1, 2, |_, v| signed_to(v, 8)),
    scalar("DEC2HEX", 1, 2, |_, v| signed_to(v, 16)),
    scalar("BITAND", 2, 2, |_, v| bits(v, |a, b| a & b)),
    scalar("BITOR", 2, 2, |_, v| bits(v, |a, b| a | b)),
    scalar("BITXOR", 2, 2, |_, v| bits(v, |a, b| a ^ b)),
    scalar("ROMAN", 1, 1, |_, v| {
        let mut n = whole_at(v, 0, 0.0)?;
        if !(0..=3999).contains(&n) {
            return Err(ErrorKind::Value.into());
        }
        let mut text = String::new();
        for (value, letters) in ROMAN {
            while n >= value {
                text.push_str(letters);
                n -= value;
            }
        }
        Ok(Value::text(text))
    }),
    scalar("ARABIC", 1, 1, |_, v| {
        let text = to_text(&v[0])?.trim().to_ascii_uppercase();
        let (sign, digits) = text
            .strip_prefix('-')
            .map_or((1.0, text.as_str()), |t| (-1.0, t));
        let mut rest = digits;
        let mut total = 0i64;
        while !rest.is_empty() {
            let (value, letters) = ROMAN
                .into_iter()
                .find(|(_, letters)| rest.starts_with(letters))
                .ok_or(ErrorKind::Value)?;
            total += value;
            rest = &rest[letters.len()..];
        }
        Ok(number(sign * total as f64))
    }),
    operands("SERIESSUM", 4, 4, |env, args| {
        let (x, n, m) = (
            number_of(env, args, 0, 0.0)?,
            number_of(env, args, 1, 0.0)?,
            number_of(env, args, 2, 0.0)?,
        );
        let terms = collect_numbers(env, &args[3..])?;
        let term = |(i, a): (usize, &f64)| a * x.powf(n + i as f64 * m);
        Ok(terms.iter().enumerate().map(term).sum::<f64>().into())
    }),
    operands("SUBTOTAL", 2, ANY, subtotal),
    new("AGGREGATE", 3, ANY, Kind::Mixed(aggregate, |i| i > 1)),
    new("MMULT", 2, 2, Kind::Arrays(multiply_matrices)),
    new(
        "MDETERM",
        1,
        1,
        Kind::Arrays(|env, args| Ok(eliminate(square(env, &args[0])?, None).0.into())),
    ),
    new(
        "MINVERSE",
        1,
        1,
        Kind::Arrays(|env, args| {
            let matrix = square(env, &args[0])?;
            let n = matrix.len();
            let (determinant, inverse) = eliminate(matrix, Some(n));
            if determinant == 0.0 {
                return Err(ErrorKind::Num.into());
            }
            Ok(Array::build(n as u32, n as u32, |r, c| {
                number(inverse[r as usize][c as usize])
            })?
            .into())
        }),
    ),
    operands("MUNIT", 1, 1, |env, args| {
        let n = number_of(env, args, 0, 0.0)?;
        if !(1.0..=1000.0).contains(&n) {
            return Err(ErrorKind::Value.into());
        }
        Ok(Array::build(n as u32, n as u32, |r, c| {
            number(f64::from(u8::from(r == c)))
        })?
        .into())
    }),
];

const ROMAN: [(i64, &str); 13] = [
    (1000, "M"),
    (900, "CM"),
    (500, "D"),
    (400, "CD"),
    (100, "C"),
    (90, "XC"),
    (50, "L"),
    (40, "XL"),
    (10, "X"),
    (9, "IX"),
    (5, "V"),
    (4, "IV"),
    (1, "I"),
];

pub fn sum(env: &Env<'_>, args: &[Operand]) -> Res<f64> {
    // Keeps the bits that plain addition loses, so long columns of cents add up.
    let (mut total, mut lost) = (0.0f64, 0.0f64);
    visit_numbers(env, args, |v| {
        let next = total + v;
        lost += if total.abs() >= v.abs() {
            (total - next) + v
        } else {
            (v - next) + total
        };
        total = next;
        Ok(())
    })?;
    Ok(if lost.is_finite() {
        add(total, lost)
    } else {
        total
    })
}

/// A quotient that should be whole but misses by rounding noise becomes whole.
fn snap(v: f64) -> f64 {
    let near = v.round();
    if (v - near).abs() < near.abs().max(1.0) * 1e-14 {
        near
    } else {
        v
    }
}

/// Drops digits past the fifteenth.
fn tidy(v: f64) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return v;
    }
    format!("{v:.14e}").parse().unwrap_or(v)
}

fn away(v: f64) -> f64 {
    v.signum() * v.abs().ceil()
}

fn inverse(v: f64) -> Res<Value> {
    if v == 0.0 {
        return Err(ErrorKind::Div0.into());
    }
    Ok(number(1.0 / v))
}

fn multiple(value: f64, step: f64, round: fn(f64) -> f64) -> f64 {
    if step == 0.0 {
        return 0.0;
    }
    tidy(round(snap(value / step)) * step)
}

fn precise_ceiling(_: &Env<'_>, v: &[Value]) -> Res<Value> {
    let step = number_at(v, 1, 1.0)?.abs();
    Ok(number(multiple(to_number(&v[0])?, step, f64::ceil)))
}

/// Rounds the size of a number at a decimal place, so both signs behave alike.
fn round_with(v: &[Value], round: fn(f64) -> f64) -> Res<Value> {
    let value = to_number(&v[0])?;
    let digits = whole_at(v, 1, 0.0)?.clamp(-308, 308) as i32;
    let scale = 10f64.powi(digits.abs());
    let scaled = if digits >= 0 {
        value.abs() * scale
    } else {
        value.abs() / scale
    };
    // A number has about 15 digits, so there is nothing to round after them.
    if value == 0.0 || (digits > 0 && scaled >= 1e15) {
        return Ok(number(value));
    }
    let rounded = round(tidy(scaled));
    let result = if digits >= 0 {
        rounded / scale
    } else {
        rounded * scale
    };
    Ok(number(value.signum() * result))
}

fn combinations(n: i64, k: i64) -> Res<Value> {
    if n < 0 || k < 0 || n < k {
        return Err(ErrorKind::Num.into());
    }
    let k = k.min(n - k);
    if k > 10_000 {
        return Err(ErrorKind::Num.into());
    }
    let product = (0..k).fold(1.0, |p, i| p * (n - i) as f64 / (i + 1) as f64);
    Ok(number(product.round()))
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

fn divisors(env: &Env<'_>, args: &[Operand], start: u64, step: fn(u64, u64) -> u64) -> Res {
    let mut result = start;
    for v in collect_numbers(env, args)? {
        if !(0.0..9.0e15).contains(&v) {
            return Err(ErrorKind::Num.into());
        }
        result = step(result, v as u64);
    }
    Ok((result as f64).into())
}

fn in_base(mut value: i64, radix: i64, width: usize) -> String {
    let mut digits = Vec::new();
    while value > 0 || digits.is_empty() {
        let digit = char::from_digit((value % radix) as u32, radix as u32).unwrap_or('0');
        digits.push(digit.to_ascii_uppercase());
        value /= radix;
    }
    while digits.len() < width {
        digits.push('0');
    }
    digits.iter().rev().collect()
}

fn from_base(text: &str, radix: u32) -> Res<Value> {
    let text = text.trim();
    if text.is_empty() || text.len() > 255 {
        return Err(ErrorKind::Num.into());
    }
    let mut total = 0.0;
    for c in text.chars() {
        let digit = c.to_digit(radix).ok_or(ErrorKind::Num)?;
        total = total * f64::from(radix) + f64::from(digit);
    }
    Ok(number(total))
}

/// Ten digits, where the highest bit is the sign.
fn signed_from(text: &str, radix: u32) -> Res<Value> {
    if text.len() > 10 {
        return Err(ErrorKind::Num.into());
    }
    let Value::Number(value) = from_base(if text.is_empty() { "0" } else { text }, radix)? else {
        return Err(ErrorKind::Num.into());
    };
    let span = f64::from(radix).powi(10);
    Ok(number(if value >= span / 2.0 {
        value - span
    } else {
        value
    }))
}

fn signed_to(v: &[Value], radix: i64) -> Res<Value> {
    let value = whole_at(v, 0, 0.0)?;
    let width = whole_at(v, 1, 0.0)?;
    let span = radix.pow(10);
    if value >= span / 2 || value < -(span / 2) || !(0..=10).contains(&width) {
        return Err(ErrorKind::Num.into());
    }
    let text = in_base(
        if value < 0 { value + span } else { value },
        radix,
        width as usize,
    );
    if width > 0 && value >= 0 && text.len() > width as usize {
        return Err(ErrorKind::Num.into());
    }
    Ok(Value::text(text))
}

fn bits(v: &[Value], run: fn(u64, u64) -> u64) -> Res<Value> {
    let (a, b) = (whole_at(v, 0, 0.0)?, whole_at(v, 1, 0.0)?);
    if a < 0 || b < 0 || a >= 1 << 48 || b >= 1 << 48 {
        return Err(ErrorKind::Num.into());
    }
    Ok(number(run(a as u64, b as u64) as f64))
}

fn pair_sum(env: &Env<'_>, args: &[Operand], run: fn(f64, f64) -> f64) -> Res {
    let pairs = super::collect_pairs(env, &args[0], &args[1])?;
    Ok(pairs.iter().map(|&(a, b)| run(a, b)).sum::<f64>().into())
}

fn sum_product(env: &Env<'_>, args: &[Operand]) -> Res {
    let mut arrays = Vec::with_capacity(args.len());
    for arg in args {
        arrays.push(match arg {
            // Areas of the same size have to stay the same size.
            Operand::Area(place) if args.len() > 1 && place.area.cells() <= 1_000_000 => {
                let mut values = vec![Value::Empty; place.area.cells() as usize];
                let area = place.area;
                env.visit(*place, |row, col, value| {
                    let at = (row - area.top) as usize * area.cols() as usize
                        + (col - area.left) as usize;
                    values[at] = value.clone();
                    Ok(())
                })?;
                std::rc::Rc::new(Array::new(area.rows(), area.cols(), values))
            }
            arg => env.array(arg)?,
        });
    }
    let shape = |a: &Array| (a.rows, a.cols);
    if args.len() > 1
        && args
            .iter()
            .all(|a| matches!(a, Operand::Area(p) if p.area.cells() > 1_000_000))
    {
        // Whole columns: every array was cut at its last row, so pad the shorter ones.
        let rows = arrays.iter().map(|a| a.rows).min().unwrap_or(0);
        let cols = arrays[0].cols;
        if arrays.iter().any(|a| a.cols != cols) {
            return Err(ErrorKind::Value.into());
        }
        let mut total = 0.0;
        for i in 0..(rows * cols) as usize {
            total += product_at(&arrays, i)?;
        }
        return Ok(total.into());
    }
    if arrays.iter().any(|a| shape(a) != shape(&arrays[0])) {
        return Err(ErrorKind::Value.into());
    }
    let mut total = 0.0;
    for i in 0..arrays[0].data.len() {
        total += product_at(&arrays, i)?;
    }
    Ok(total.into())
}

fn product_at(arrays: &[std::rc::Rc<Array>], index: usize) -> Res<f64> {
    let mut product = 1.0;
    for array in arrays {
        product *= match &array.data[index] {
            Value::Number(v) => *v,
            Value::Error(e) => return Err((*e).into()),
            _ => 0.0,
        };
    }
    Ok(product)
}

/// The statistic behind a SUBTOTAL or AGGREGATE number.
fn statistic(code: i64, values: &[Value], option: Option<f64>) -> Res<f64> {
    let numbers: Vec<f64> = values.iter().filter_map(Value::as_number).collect();
    if code != 2
        && code != 3
        && let Some(Value::Error(e)) = values.iter().find(|v| matches!(v, Value::Error(_)))
    {
        return Err((*e).into());
    }
    let option = || option.ok_or(Stop::Error(ErrorKind::Value));
    use super::stats;
    match code {
        1 => stats::mean(&numbers),
        2 => Ok(numbers.len() as f64),
        3 => Ok(values.iter().filter(|v| !v.is_empty()).count() as f64),
        4 => Ok(numbers.iter().copied().reduce(f64::max).unwrap_or(0.0)),
        5 => Ok(numbers.iter().copied().reduce(f64::min).unwrap_or(0.0)),
        6 => Ok(if numbers.is_empty() {
            0.0
        } else {
            numbers.iter().product()
        }),
        7 => stats::variance(&numbers, true).map(f64::sqrt),
        8 => stats::variance(&numbers, false).map(f64::sqrt),
        9 => Ok(numbers.iter().fold(0.0, |a, b| add(a, *b))),
        10 => stats::variance(&numbers, true),
        11 => stats::variance(&numbers, false),
        12 => stats::percentile(numbers, 0.5, true),
        13 => stats::mode(&numbers),
        14 => stats::nth(numbers, option()?, true),
        15 => stats::nth(numbers, option()?, false),
        16 => stats::percentile(numbers, option()?, true),
        17 => stats::percentile(numbers, option()? / 4.0, true),
        18 => stats::percentile(numbers, option()?, false),
        19 => stats::percentile(numbers, option()? / 4.0, false),
        _ => Err(ErrorKind::Value.into()),
    }
}

/// The values to count, without other subtotals and, when asked, without hidden rows and errors.
fn visible_values(
    env: &Env<'_>,
    args: &[Operand],
    skip_hidden: bool,
    skip_errors: bool,
    skip_totals: bool,
) -> Res<Vec<Value>> {
    let mut values = Vec::new();
    for arg in args {
        let Some(areas) = places(arg) else {
            super::visit_values(env, arg, |value, _| {
                if !(skip_errors && matches!(value, Value::Error(_))) {
                    values.push(value.clone());
                }
                Ok(())
            })?;
            continue;
        };
        for place in areas {
            let sheet = env.book().sheets.get(place.sheet).ok_or(ErrorKind::Ref)?;
            let filtered = |row: u32| {
                sheet
                    .auto_filter
                    .into_iter()
                    .chain(sheet.tables.iter().map(|t| t.area))
                    .any(|a| (a.top..=a.bottom).contains(&row))
            };
            env.visit(*place, |row, col, value| {
                let hidden = sheet.rows.get(row).is_some_and(|r| r.hidden);
                if hidden && (skip_hidden || filtered(row)) {
                    return Ok(());
                }
                if skip_errors && matches!(value, Value::Error(_)) {
                    return Ok(());
                }
                let is_total = skip_totals
                    && sheet
                        .cell(row, col)
                        .and_then(|c| c.formula.as_deref())
                        .is_some_and(is_total_formula);
                if !is_total {
                    values.push(value.clone());
                }
                Ok(())
            })?;
        }
    }
    Ok(values)
}

/// Whether a formula has a total of its own. The words can also be in a text or a sheet name.
fn is_total_formula(formula: &str) -> bool {
    let upper = formula.to_ascii_uppercase();
    (upper.contains("SUBTOTAL") || upper.contains("AGGREGATE"))
        && parse(formula).is_ok_and(|expr| expr.calls(&["SUBTOTAL", "AGGREGATE"]))
}

fn subtotal(env: &Env<'_>, args: &[Operand]) -> Res {
    let code = number_of(env, args, 0, 0.0)?.trunc() as i64;
    let (code, skip_hidden) = if code > 100 {
        (code - 100, true)
    } else {
        (code, false)
    };
    if !(1..=11).contains(&code) {
        return Err(ErrorKind::Value.into());
    }
    let values = visible_values(env, &args[1..], skip_hidden, false, true)?;
    Ok(statistic(code, &values, None)?.into())
}

fn aggregate(env: &Env<'_>, args: &[Operand]) -> Res {
    let code = number_of(env, args, 0, 0.0)?.trunc() as i64;
    let option = number_of(env, args, 1, 0.0)?.trunc() as i64;
    if !(1..=19).contains(&code) || !(0..=7).contains(&option) {
        return Err(ErrorKind::Value.into());
    }
    let (data, extra) = if code >= 14 {
        let extra = number_of(env, args, 3, f64::NAN)?;
        (&args[2..3], Some(extra).filter(|v| v.is_finite()))
    } else {
        (&args[2..], None)
    };
    let values = visible_values(
        env,
        data,
        matches!(option, 1 | 3 | 5 | 7),
        matches!(option, 2 | 3 | 6 | 7),
        option <= 3,
    )?;
    Ok(statistic(code, &values, extra)?.into())
}

fn matrix(env: &Env<'_>, operand: &Operand) -> Res<Vec<Vec<f64>>> {
    let array = env.array(operand)?;
    (0..array.rows)
        .map(|r| {
            array
                .row(r)
                .iter()
                .map(|v| v.as_number().ok_or(Stop::Error(ErrorKind::Value)))
                .collect()
        })
        .collect()
}

fn square(env: &Env<'_>, operand: &Operand) -> Res<Vec<Vec<f64>>> {
    let matrix = matrix(env, operand)?;
    if matrix.len() != matrix[0].len() || matrix.len() > 200 {
        return Err(ErrorKind::Value.into());
    }
    env.spend((matrix.len() as u64).pow(3))?;
    Ok(matrix)
}

fn multiply_matrices(env: &Env<'_>, args: &[Operand]) -> Res {
    let (a, b) = (matrix(env, &args[0])?, matrix(env, &args[1])?);
    if a[0].len() != b.len() {
        return Err(ErrorKind::Value.into());
    }
    env.spend(a.len() as u64 * b.len() as u64 * b[0].len() as u64)?;
    let cell = |r: u32, c: u32| {
        number(
            a[r as usize]
                .iter()
                .zip(&b)
                .map(|(x, row)| x * row[c as usize])
                .sum(),
        )
    };
    Ok(Array::build(a.len() as u32, b[0].len() as u32, cell)?.into())
}

/// Gauss elimination with row swaps. Returns the determinant, and the inverse when asked for.
fn eliminate(mut m: Vec<Vec<f64>>, identity: Option<usize>) -> (f64, Vec<Vec<f64>>) {
    let n = m.len();
    let mut inverse: Vec<Vec<f64>> = (0..identity.unwrap_or(0))
        .map(|r| (0..n).map(|c| f64::from(u8::from(r == c))).collect())
        .collect();
    let mut determinant = 1.0;
    for i in 0..n {
        let pivot = (i..n)
            .max_by(|&a, &b| m[a][i].abs().total_cmp(&m[b][i].abs()))
            .unwrap_or(i);
        if m[pivot][i].abs() < 1e-14 {
            return (0.0, inverse);
        }
        if pivot != i {
            m.swap(pivot, i);
            if identity.is_some() {
                inverse.swap(pivot, i);
            }
            determinant = -determinant;
        }
        let scale = m[i][i];
        determinant *= scale;
        for c in 0..n {
            m[i][c] /= scale;
            if identity.is_some() {
                inverse[i][c] /= scale;
            }
        }
        for r in 0..n {
            let factor = m[r][i];
            if r == i || factor == 0.0 {
                continue;
            }
            for c in 0..n {
                m[r][c] -= factor * m[i][c];
                if identity.is_some() {
                    inverse[r][c] -= factor * inverse[i][c];
                }
            }
        }
    }
    (tidy(determinant), inverse)
}
