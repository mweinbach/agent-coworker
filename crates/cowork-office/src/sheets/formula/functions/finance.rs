//! Loans, investments, and depreciation.

use super::{
    Function, collect_numbers, number_at, number_of, operands, scalar, visit_values, whole_at,
};
use crate::sheets::formula::eval::{Env, Operand, Res, number, to_number};
use crate::sheets::model::{ErrorKind, Value};

pub const FUNCTIONS: &[Function] = &[
    scalar("PMT", 3, 5, |_, v| {
        let (rate, periods, now) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
        Ok(number(payment(
            rate,
            periods,
            now,
            number_at(v, 3, 0.0)?,
            begins(v, 4)?,
        )?))
    }),
    scalar("IPMT", 4, 6, |_, v| Ok(number(split_payment(v)?.0))),
    scalar("PPMT", 4, 6, |_, v| Ok(number(split_payment(v)?.1))),
    scalar("PV", 3, 5, |_, v| {
        let (rate, periods, paid) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
        let (later, begins) = (number_at(v, 3, 0.0)?, begins(v, 4)?);
        if rate == 0.0 {
            return Ok(number(-(later + paid * periods)));
        }
        let growth = (1.0 + rate).powf(periods);
        Ok(number(
            -(later + paid * (1.0 + rate * begins) * (growth - 1.0) / rate) / growth,
        ))
    }),
    scalar("FV", 3, 5, |_, v| {
        let (rate, periods, paid) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
        Ok(number(future(
            rate,
            periods,
            paid,
            number_at(v, 3, 0.0)?,
            begins(v, 4)?,
        )))
    }),
    scalar("NPER", 3, 5, |_, v| {
        let (rate, paid, now) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
        let (later, begins) = (number_at(v, 3, 0.0)?, begins(v, 4)?);
        if rate == 0.0 {
            if paid == 0.0 {
                return Err(ErrorKind::Num.into());
            }
            return Ok(number(-(now + later) / paid));
        }
        let paid = paid * (1.0 + rate * begins);
        Ok(number(
            ((paid - later * rate) / (paid + now * rate)).ln() / (1.0 + rate).ln(),
        ))
    }),
    scalar("RATE", 3, 6, |_, v| {
        let (periods, paid, now) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
        let (later, begins) = (number_at(v, 3, 0.0)?, begins(v, 4)?);
        if periods <= 0.0 {
            return Err(ErrorKind::Num.into());
        }
        let guess = number_at(v, 5, 0.1)?;
        Ok(number(root(guess, |r| {
            future(r, periods, paid, now, begins) + later
        })?))
    }),
    operands("NPV", 2, 255, |env, args| {
        let rate = number_of(env, args, 0, 0.0)?;
        let flows = collect_numbers(env, &args[1..])?;
        if rate == -1.0 {
            return Err(ErrorKind::Div0.into());
        }
        Ok(number(present(rate, &flows) / (1.0 + rate)).into())
    }),
    operands("IRR", 1, 2, |env, args| {
        let flows = collect_numbers(env, &args[..1])?;
        both_signs(&flows)?;
        let guess = number_of(env, args, 1, 0.1)?;
        Ok(number(root(guess, |r| present(r, &flows))?).into())
    }),
    operands("MIRR", 3, 3, |env, args| {
        let flows = collect_numbers(env, &args[..1])?;
        both_signs(&flows)?;
        let (borrow, invest) = (number_of(env, args, 1, 0.0)?, number_of(env, args, 2, 0.0)?);
        let only = |keep: fn(f64) -> bool| -> Vec<f64> {
            flows
                .iter()
                .map(|v| if keep(*v) { *v } else { 0.0 })
                .collect()
        };
        let n = flows.len() as f64 - 1.0;
        let gained = present(invest, &only(|v| v > 0.0)) * (1.0 + invest).powf(n);
        let spent = present(borrow, &only(|v| v < 0.0));
        Ok(number((-gained / spent).powf(1.0 / n) - 1.0).into())
    }),
    operands("XNPV", 3, 3, |env, args| {
        let (flows, dates) = dated(env, &args[1], &args[2])?;
        Ok(number(present_dated(number_of(env, args, 0, 0.0)?, &flows, &dates)).into())
    }),
    operands("XIRR", 2, 3, |env, args| {
        let (flows, dates) = dated(env, &args[0], &args[1])?;
        both_signs(&flows)?;
        let guess = number_of(env, args, 2, 0.1)?;
        Ok(number(root(guess, |r| present_dated(r, &flows, &dates))?).into())
    }),
    scalar("SLN", 3, 3, |_, v| {
        let life = to_number(&v[2])?;
        if life == 0.0 {
            return Err(ErrorKind::Div0.into());
        }
        Ok(number((to_number(&v[0])? - to_number(&v[1])?) / life))
    }),
    scalar("SYD", 4, 4, |_, v| {
        let (cost, rest, life, period) = (
            to_number(&v[0])?,
            to_number(&v[1])?,
            to_number(&v[2])?,
            to_number(&v[3])?,
        );
        if life <= 0.0 || period < 1.0 || period > life {
            return Err(ErrorKind::Num.into());
        }
        Ok(number(
            (cost - rest) * (life - period + 1.0) * 2.0 / (life * (life + 1.0)),
        ))
    }),
    scalar("DDB", 4, 5, |_, v| {
        let (cost, rest, life, period) = (
            to_number(&v[0])?,
            to_number(&v[1])?,
            to_number(&v[2])?,
            to_number(&v[3])?,
        );
        let factor = number_at(v, 4, 2.0)?;
        if cost < 0.0 || rest < 0.0 || life <= 0.0 || period < 1.0 || period > life || factor <= 0.0
        {
            return Err(ErrorKind::Num.into());
        }
        let rate = (factor / life).min(1.0);
        let worth = |n: f64| (cost * (1.0 - rate).powf(n)).max(rest.min(cost));
        Ok(number((worth(period - 1.0) - worth(period)).max(0.0)))
    }),
    scalar("DB", 4, 5, |_, v| {
        let (cost, rest, life, period) = (
            to_number(&v[0])?,
            to_number(&v[1])?,
            to_number(&v[2])?,
            whole_at(v, 3, 1.0)?,
        );
        let months = number_at(v, 4, 12.0)?.trunc();
        let last = (life.trunc() as i64).saturating_add(i64::from(months < 12.0));
        if cost <= 0.0
            || rest < 0.0
            || life <= 0.0
            || period < 1
            || period > last
            || period > 10_000
        {
            return Err(ErrorKind::Num.into());
        }
        let rate = ((1.0 - (rest / cost).powf(1.0 / life)) * 1000.0).round() / 1000.0;
        let mut gone = 0.0;
        let mut now = 0.0;
        for n in 1..=period {
            now = if n == 1 {
                cost * rate * months / 12.0
            } else if n > life.trunc() as i64 {
                (cost - gone) * rate * (12.0 - months) / 12.0
            } else {
                (cost - gone) * rate
            };
            gone += now;
        }
        Ok(number(now))
    }),
    scalar("EFFECT", 2, 2, |_, v| {
        let (rate, periods) = (to_number(&v[0])?, to_number(&v[1])?.trunc());
        if rate <= 0.0 || periods < 1.0 {
            return Err(ErrorKind::Num.into());
        }
        Ok(number((1.0 + rate / periods).powf(periods) - 1.0))
    }),
    scalar("NOMINAL", 2, 2, |_, v| {
        let (rate, periods) = (to_number(&v[0])?, to_number(&v[1])?.trunc());
        if rate <= 0.0 || periods < 1.0 {
            return Err(ErrorKind::Num.into());
        }
        Ok(number(((1.0 + rate).powf(1.0 / periods) - 1.0) * periods))
    }),
    scalar("RRI", 3, 3, |_, v| {
        let (periods, now, later) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
        if periods <= 0.0 || now == 0.0 {
            return Err(ErrorKind::Num.into());
        }
        Ok(number((later / now).powf(1.0 / periods) - 1.0))
    }),
    scalar("PDURATION", 3, 3, |_, v| {
        let (rate, now, later) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
        if rate <= 0.0 || now <= 0.0 || later <= 0.0 {
            return Err(ErrorKind::Num.into());
        }
        Ok(number((later.ln() - now.ln()) / (1.0 + rate).ln()))
    }),
    scalar("CUMIPMT", 6, 6, |_, v| Ok(number(total_payments(v, true)?))),
    scalar("CUMPRINC", 6, 6, |_, v| {
        Ok(number(total_payments(v, false)?))
    }),
];

/// One when payments are made at the start of a period, zero for the end.
fn begins(v: &[Value], index: usize) -> Res<f64> {
    Ok(f64::from(u8::from(number_at(v, index, 0.0)? != 0.0)))
}

fn payment(rate: f64, periods: f64, now: f64, later: f64, begins: f64) -> Res<f64> {
    if periods == 0.0 {
        return Err(ErrorKind::Num.into());
    }
    if rate == 0.0 {
        return Ok(-(now + later) / periods);
    }
    let growth = (1.0 + rate).powf(periods);
    Ok(-(now * growth + later) * rate / ((growth - 1.0) * (1.0 + rate * begins)))
}

fn future(rate: f64, periods: f64, paid: f64, now: f64, begins: f64) -> f64 {
    if rate == 0.0 {
        return -(now + paid * periods);
    }
    let growth = (1.0 + rate).powf(periods);
    -(now * growth + paid * (1.0 + rate * begins) * (growth - 1.0) / rate)
}

/// The interest and the rest of one payment.
fn split_payment(v: &[Value]) -> Res<(f64, f64)> {
    let (rate, period, periods, now) = (
        to_number(&v[0])?,
        to_number(&v[1])?,
        to_number(&v[2])?,
        to_number(&v[3])?,
    );
    let (later, begins) = (number_at(v, 4, 0.0)?, begins(v, 5)?);
    if period < 1.0 || period > periods {
        return Err(ErrorKind::Num.into());
    }
    let paid = payment(rate, periods, now, later, begins)?;
    let interest = if begins == 1.0 && period == 1.0 {
        0.0
    } else {
        let owed = future(rate, period - 1.0, paid, now, begins) * rate;
        if begins == 1.0 {
            owed / (1.0 + rate)
        } else {
            owed
        }
    };
    Ok((interest, paid - interest))
}

fn total_payments(v: &[Value], interest: bool) -> Res<f64> {
    let (rate, periods, now) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
    let (first, last) = (whole_at(v, 3, 1.0)?, whole_at(v, 4, 1.0)?);
    if rate <= 0.0
        || periods <= 0.0
        || now <= 0.0
        || first < 1
        || last < first
        || last as f64 > periods
    {
        return Err(ErrorKind::Num.into());
    }
    if last - first > 100_000 {
        return Err(ErrorKind::Num.into());
    }
    let mut total = 0.0;
    for period in first..=last {
        let parts = split_payment(&[
            number(rate),
            number(period as f64),
            number(periods),
            number(now),
            Value::Number(0.0),
            v[5].clone(),
        ])?;
        total += if interest { parts.0 } else { parts.1 };
    }
    Ok(total)
}

/// The worth today of flows one period apart, starting now.
fn present(rate: f64, flows: &[f64]) -> f64 {
    flows
        .iter()
        .rev()
        .fold(0.0, |total, flow| total / (1.0 + rate) + flow)
}

fn present_dated(rate: f64, flows: &[f64], dates: &[f64]) -> f64 {
    flows
        .iter()
        .zip(dates)
        .map(|(flow, date)| flow / (1.0 + rate).powf((date - dates[0]) / 365.0))
        .sum()
}

fn dated(env: &Env<'_>, flows: &Operand, dates: &Operand) -> Res<(Vec<f64>, Vec<f64>)> {
    let read = |operand: &Operand| -> Res<Vec<f64>> {
        let mut list = Vec::new();
        visit_values(env, operand, |value, _| {
            list.push(to_number(value)?);
            Ok(())
        })?;
        Ok(list)
    };
    let (flows, dates) = (read(flows)?, read(dates)?);
    if flows.is_empty() || flows.len() != dates.len() || dates.iter().any(|d| *d < dates[0]) {
        return Err(ErrorKind::Num.into());
    }
    Ok((flows, dates.iter().map(|d| d.floor()).collect()))
}

fn both_signs(flows: &[f64]) -> Res<()> {
    if flows.iter().any(|v| *v > 0.0) && flows.iter().any(|v| *v < 0.0) {
        Ok(())
    } else {
        Err(ErrorKind::Num.into())
    }
}

/// The rate where `value` crosses zero: Newton's method from the guess, then a search of a wide span.
fn root(guess: f64, value: impl Fn(f64) -> f64) -> Res<f64> {
    let mut x = guess;
    for _ in 0..60 {
        let y = value(x);
        let step = 1e-6 * x.abs().max(1e-3);
        let slope = (value(x + step) - value(x - step)) / (2.0 * step);
        if !y.is_finite() || !slope.is_finite() || slope == 0.0 {
            break;
        }
        let next = x - y / slope;
        if next <= -1.0 || !next.is_finite() {
            break;
        }
        if (next - x).abs() < 1e-13 * next.abs().max(1.0) {
            return Ok(next);
        }
        x = next;
    }
    let mut low = -0.999_999;
    let mut found = None;
    for i in 0..400 {
        let high = -0.999_999 + 1.05f64.powi(i) * 0.001;
        let (a, b) = (value(low), value(high));
        if a.is_finite() && b.is_finite() && a.signum() != b.signum() {
            found = Some((low, high, a));
            break;
        }
        low = high;
    }
    let (mut low, mut high, at_low) = found.ok_or(ErrorKind::Num)?;
    for _ in 0..200 {
        let middle = (low + high) / 2.0;
        if value(middle).signum() == at_low.signum() {
            low = middle;
        } else {
            high = middle;
        }
    }
    Ok((low + high) / 2.0)
}
