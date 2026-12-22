//! Functions for numbers, and those that change the type of a value.

use super::super::convert::{
    coerce, double, round_even, to_date, to_decimal, to_double, to_long, to_whole, whole,
};
use super::super::decimal::Rounding;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::{Type, Value};
use super::{Function, function, long_or};

pub(super) const TABLE: &[Function] = &[
    function("abs", "number", |_, a| match &a[0] {
        Value::Null => Ok(Value::Null),
        Value::Integer(v) => Ok(v.checked_abs().map_or(Value::Long(32_768), Value::Integer)),
        Value::Long(v) => Ok(whole(i64::from(*v).abs())),
        Value::Single(v) => Ok(Value::Single(v.abs())),
        Value::Currency(v) => Ok(Value::Currency(v.saturating_abs())),
        Value::Byte(_) => Ok(a[0].clone()),
        Value::LongLong(v) => Ok(v
            .checked_abs()
            .map_or(Value::Double((*v as f64).abs()), Value::LongLong)),
        Value::Decimal(v) => Ok(v.abs().into()),
        value => double(to_double(value)?.abs()),
    }),
    function("sgn", "number", |_, a| {
        if matches!(a[0], Value::Null) {
            return Ok(Value::Null);
        }
        let v = to_double(&a[0])?;
        Ok(Value::Integer(if v == 0.0 { 0 } else { v.signum() as i16 }))
    }),
    function("int", "number", |_, a| rounded(&a[0], 0, Rounding::Down)),
    function("fix", "number", |_, a| rounded(&a[0], 0, Rounding::Zero)),
    function("round", "number,numdigitsafterdecimal?", |_, a| {
        let digits = long_or(&a[1], 0)?;
        if !(0..=22).contains(&digits) {
            return Err(Fault::new(5));
        }
        rounded(&a[0], digits as u32, Rounding::Even)
    }),
    function("sqr", "number", |_, a| {
        let v = to_double(&a[0])?;
        if v < 0.0 {
            Err(Fault::new(5))
        } else {
            double(v.sqrt())
        }
    }),
    function("exp", "number", |_, a| double(to_double(&a[0])?.exp())),
    function("log", "number", |_, a| {
        let v = to_double(&a[0])?;
        if v <= 0.0 {
            Err(Fault::new(5))
        } else {
            double(v.ln())
        }
    }),
    function("sin", "number", |_, a| double(to_double(&a[0])?.sin())),
    function("cos", "number", |_, a| double(to_double(&a[0])?.cos())),
    function("tan", "number", |_, a| double(to_double(&a[0])?.tan())),
    function("atn", "number", |_, a| double(to_double(&a[0])?.atan())),
    function("rnd", "number?", random),
    function("randomize", "number?", |m, a| {
        let seed = match &a[0] {
            Value::Missing => super::dates::timer(),
            value => to_double(value)?,
        };
        // Two bytes come from the number, and the last one stays from before.
        let bits = (seed.to_bits() >> 32) as u32;
        m.seed = ((bits ^ bits >> 16) & 0xFFFF) << 8 | m.seed & 0xFF;
        Ok(Value::Empty)
    }),
    function("cbool", "expression", |_, a| to(&a[0], &Type::Boolean)),
    function("cbyte", "expression", |_, a| to(&a[0], &Type::Byte)),
    function("cint", "expression", |_, a| to(&a[0], &Type::Integer)),
    function("clng", "expression", |_, a| to(&a[0], &Type::Long)),
    function("clnglng", "expression", |_, a| to(&a[0], &Type::LongLong)),
    function("clngptr", "expression", |_, a| to(&a[0], &Type::LongLong)),
    function("csng", "expression", |_, a| to(&a[0], &Type::Single)),
    function("cdbl", "expression", |_, a| to(&a[0], &Type::Double)),
    function("cdec", "expression", |_, a| to(&a[0], &Type::Decimal)),
    function("ccur", "expression", |_, a| to(&a[0], &Type::Currency)),
    function("cdate", "expression", |_, a| to(&a[0], &Type::Date)),
    function("cvdate", "expression", |_, a| {
        Ok(Value::Date(to_date(&a[0])?))
    }),
    function("cstr", "expression", |_, a| match &a[0] {
        // Only this one tells an error in words.
        Value::Error(code) => Ok(Value::text(format!("Error {code}"))),
        value => to(value, &Type::String),
    }),
    function("cvar", "expression", |_, a| Ok(a[0].clone())),
    function("cverr", "expression", |_, a| {
        Ok(Value::Error(to_long(&a[0])?))
    }),
    function("pmt", "rate,nper,pv,fv?,due?", |m, a| {
        m.excel_function("PMT", a)
    }),
    function("ipmt", "rate,per,nper,pv,fv?,due?", |m, a| {
        m.excel_function("IPMT", a)
    }),
    function("ppmt", "rate,per,nper,pv,fv?,due?", |m, a| {
        m.excel_function("PPMT", a)
    }),
    function("pv", "rate,nper,pmt,fv?,due?", |m, a| {
        m.excel_function("PV", a)
    }),
    function("fv", "rate,nper,pmt,pv?,due?", |m, a| {
        m.excel_function("FV", a)
    }),
    function("nper", "rate,pmt,pv,fv?,due?", |m, a| {
        m.excel_function("NPER", a)
    }),
    function("rate", "nper,pmt,pv,fv?,due?,guess?", |m, a| {
        m.excel_function("RATE", a)
    }),
    function("npv", "rate,values", |m, a| m.excel_function("NPV", a)),
    function("irr", "values,guess?", |m, a| m.excel_function("IRR", a)),
    function("mirr", "values,financerate,reinvestrate", |m, a| {
        m.excel_function("MIRR", a)
    }),
    function("sln", "cost,salvage,life", |m, a| {
        m.excel_function("SLN", a)
    }),
    function("syd", "cost,salvage,life,period", |m, a| {
        m.excel_function("SYD", a)
    }),
    function("ddb", "cost,salvage,life,period,factor?", |m, a| {
        m.excel_function("DDB", a)
    }),
];

fn to(value: &Value, kind: &Type) -> Res {
    if let Value::Error(_) = value {
        return Err(Fault::new(13));
    }
    coerce(value.clone(), kind)
}

/// Rounds and keeps the type.
fn rounded(value: &Value, places: u32, how: Rounding) -> Res {
    let round = |v: f64| match how {
        Rounding::Down => v.floor(),
        Rounding::Zero => v.trunc(),
        _ => round_to(v, places as i32),
    };
    Ok(match value {
        Value::Null => Value::Null,
        Value::Byte(_) | Value::Integer(_) | Value::Long(_) | Value::LongLong(_) => value.clone(),
        Value::Bool(_) | Value::Empty => Value::Integer(to_whole(value)? as i16),
        Value::Single(v) => Value::Single(round(f64::from(*v)) as f32),
        Value::Date(v) => Value::Date(round(*v)),
        Value::Currency(_) => {
            Value::Currency(to_decimal(value)?.rounded(places, how).to_currency()?)
        }
        Value::Decimal(v) => v.rounded(places, how).into(),
        value => Value::Double(round(to_double(value)?)),
    })
}

/// Rounds to this many digits. A half goes to the even neighbor.
fn round_to(v: f64, digits: i32) -> f64 {
    let scale = 10f64.powi(digits);
    let scaled = v * scale;
    if !scaled.is_finite() || scaled.abs() > 1e15 {
        return v;
    }
    // Removes the last bits, so that 2.675 counts as a half.
    let clean = format!("{scaled:.9}").parse().unwrap_or(scaled);
    round_even(clean) / scale
}

/// The next number of the same series that VBA gives.
fn random(m: &mut Machine<'_>, a: &[Value]) -> Res {
    let number = match &a[0] {
        Value::Missing => 1.0,
        value => to_double(value)?,
    };
    if number < 0.0 {
        let bits = (number as f32).to_bits();
        m.seed = bits.wrapping_add(bits >> 24) & 0xFF_FFFF;
    }
    if number != 0.0 {
        m.seed = m.seed.wrapping_mul(0x43FD_43FD).wrapping_add(0xC3_9EC3) & 0xFF_FFFF;
    }
    Ok(Value::Single(m.seed as f32 / 16_777_216.0))
}
