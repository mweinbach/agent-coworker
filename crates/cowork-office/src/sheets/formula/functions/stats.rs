//! Counting, averages, spread, rank, and common distributions.

use super::{
    ANY, Criteria, Function, area_arg, collect_numbers, collect_pairs, is_missing, matching,
    number_at, number_of, operands, scalar, visit_values, whole_at,
};
use crate::sheets::formula::eval::{
    Array, Env, Operand, Place, Res, Stop, number, to_bool, to_number,
};
use crate::sheets::model::{Area, ErrorKind, Value};

pub const FUNCTIONS: &[Function] = &[
    operands("COUNT", 1, ANY, |env, args| {
        let mut count = 0.0;
        for arg in args {
            visit_values(env, arg, |value, typed| {
                let counts = matches!(value, Value::Number(_))
                    || (typed && !matches!(value, Value::Error(_)) && to_number(value).is_ok());
                count += f64::from(u8::from(counts));
                Ok(())
            })?;
        }
        Ok(count.into())
    }),
    operands("COUNTA", 1, ANY, |env, args| {
        let mut count = 0.0;
        for arg in args {
            visit_values(env, arg, |value, typed| {
                count += f64::from(u8::from(typed || !value.is_empty()));
                Ok(())
            })?;
        }
        Ok(count.into())
    }),
    operands("COUNTBLANK", 1, 1, |env, args| {
        let place = area_arg(&args[0])?;
        let mut filled = 0u64;
        env.visit(place, |_, _, value| {
            let blank = match value {
                Value::Empty => true,
                Value::Text(text) => text.is_empty(),
                _ => false,
            };
            filled += u64::from(!blank);
            Ok(())
        })?;
        Ok(((place.area.cells() - filled) as f64).into())
    }),
    operands("AVERAGE", 1, ANY, |env, args| {
        Ok(mean(&collect_numbers(env, args)?)?.into())
    }),
    operands("AVERAGEA", 1, ANY, |env, args| {
        Ok(mean(&collect_all(env, args)?)?.into())
    }),
    operands("MAX", 1, ANY, |env, args| {
        Ok(largest(&collect_numbers(env, args)?))
    }),
    operands("MIN", 1, ANY, |env, args| {
        Ok(smallest(&collect_numbers(env, args)?))
    }),
    operands("MAXA", 1, ANY, |env, args| {
        Ok(largest(&collect_all(env, args)?))
    }),
    operands("MINA", 1, ANY, |env, args| {
        Ok(smallest(&collect_all(env, args)?))
    }),
    operands("COUNTIF", 2, 2, count_ifs),
    operands("COUNTIFS", 2, ANY, count_ifs),
    operands("SUMIF", 2, 3, |env, args| {
        one_condition(env, args, |v| Ok(v.iter().fold(0.0, |a, b| a + b)))
    }),
    operands("AVERAGEIF", 2, 3, |env, args| {
        one_condition(env, args, mean)
    }),
    operands("SUMIFS", 3, ANY, |env, args| {
        many_conditions(env, args, |v| Ok(v.iter().fold(0.0, |a, b| a + b)))
    }),
    operands("AVERAGEIFS", 3, ANY, |env, args| {
        many_conditions(env, args, mean)
    }),
    operands("MAXIFS", 3, ANY, |env, args| {
        many_conditions(env, args, |v| {
            Ok(v.iter().copied().reduce(f64::max).unwrap_or(0.0))
        })
    }),
    operands("MINIFS", 3, ANY, |env, args| {
        many_conditions(env, args, |v| {
            Ok(v.iter().copied().reduce(f64::min).unwrap_or(0.0))
        })
    }),
    operands("MEDIAN", 1, ANY, |env, args| {
        Ok(percentile(collect_numbers(env, args)?, 0.5, true)?.into())
    }),
    operands("MODE", 1, ANY, |env, args| {
        Ok(mode(&collect_numbers(env, args)?)?.into())
    }),
    operands("MODE.SNGL", 1, ANY, |env, args| {
        Ok(mode(&collect_numbers(env, args)?)?.into())
    }),
    operands("STDEV", 1, ANY, |env, args| spread(env, args, true, true)),
    operands("STDEV.S", 1, ANY, |env, args| spread(env, args, true, true)),
    operands("STDEVP", 1, ANY, |env, args| spread(env, args, false, true)),
    operands("STDEV.P", 1, ANY, |env, args| {
        spread(env, args, false, true)
    }),
    operands("VAR", 1, ANY, |env, args| spread(env, args, true, false)),
    operands("VAR.S", 1, ANY, |env, args| spread(env, args, true, false)),
    operands("VARP", 1, ANY, |env, args| spread(env, args, false, false)),
    operands("VAR.P", 1, ANY, |env, args| spread(env, args, false, false)),
    operands("LARGE", 2, 2, |env, args| ranked(env, args, true)),
    operands("SMALL", 2, 2, |env, args| ranked(env, args, false)),
    operands("PERCENTILE", 2, 2, |env, args| {
        quantile(env, args, 1.0, true)
    }),
    operands("PERCENTILE.INC", 2, 2, |env, args| {
        quantile(env, args, 1.0, true)
    }),
    operands("PERCENTILE.EXC", 2, 2, |env, args| {
        quantile(env, args, 1.0, false)
    }),
    operands("QUARTILE", 2, 2, |env, args| quantile(env, args, 4.0, true)),
    operands("QUARTILE.INC", 2, 2, |env, args| {
        quantile(env, args, 4.0, true)
    }),
    operands("QUARTILE.EXC", 2, 2, |env, args| {
        quantile(env, args, 4.0, false)
    }),
    operands("RANK", 2, 3, |env, args| rank(env, args, false)),
    operands("RANK.EQ", 2, 3, |env, args| rank(env, args, false)),
    operands("RANK.AVG", 2, 3, |env, args| rank(env, args, true)),
    operands("PERCENTRANK", 2, 3, percent_rank),
    operands("PERCENTRANK.INC", 2, 3, percent_rank),
    operands("GEOMEAN", 1, ANY, |env, args| {
        let numbers = collect_numbers(env, args)?;
        if numbers.is_empty() || numbers.iter().any(|v| *v <= 0.0) {
            return Err(ErrorKind::Num.into());
        }
        Ok(
            (numbers.iter().map(|v| v.ln()).sum::<f64>() / numbers.len() as f64)
                .exp()
                .into(),
        )
    }),
    operands("HARMEAN", 1, ANY, |env, args| {
        let numbers = collect_numbers(env, args)?;
        if numbers.is_empty() || numbers.iter().any(|v| *v <= 0.0) {
            return Err(ErrorKind::Num.into());
        }
        Ok((numbers.len() as f64 / numbers.iter().map(|v| 1.0 / v).sum::<f64>()).into())
    }),
    operands("TRIMMEAN", 2, 2, |env, args| {
        let mut numbers = collect_numbers(env, &args[..1])?;
        let share = number_of(env, args, 1, 0.0)?;
        if !(0.0..1.0).contains(&share) {
            return Err(ErrorKind::Num.into());
        }
        numbers.sort_by(f64::total_cmp);
        let cut = (numbers.len() as f64 * share / 2.0).floor() as usize;
        Ok(mean(numbers.get(cut..numbers.len() - cut).unwrap_or_default())?.into())
    }),
    operands("AVEDEV", 1, ANY, |env, args| {
        let numbers = collect_numbers(env, args)?;
        let middle = mean(&numbers)?;
        Ok(mean(
            &numbers
                .iter()
                .map(|v| (v - middle).abs())
                .collect::<Vec<_>>(),
        )?
        .into())
    }),
    operands("DEVSQ", 1, ANY, |env, args| {
        let numbers = collect_numbers(env, args)?;
        let middle = mean(&numbers)?;
        Ok(numbers
            .iter()
            .map(|v| (v - middle).powi(2))
            .sum::<f64>()
            .into())
    }),
    operands("SKEW", 1, ANY, |env, args| {
        let numbers = collect_numbers(env, args)?;
        let n = numbers.len() as f64;
        let deviation = variance(&numbers, true)?.sqrt();
        if n < 3.0 || deviation == 0.0 {
            return Err(ErrorKind::Div0.into());
        }
        let middle = mean(&numbers)?;
        let cubes: f64 = numbers
            .iter()
            .map(|v| ((v - middle) / deviation).powi(3))
            .sum();
        Ok((n / ((n - 1.0) * (n - 2.0)) * cubes).into())
    }),
    operands("KURT", 1, ANY, |env, args| {
        let numbers = collect_numbers(env, args)?;
        let n = numbers.len() as f64;
        let deviation = variance(&numbers, true)?.sqrt();
        if n < 4.0 || deviation == 0.0 {
            return Err(ErrorKind::Div0.into());
        }
        let middle = mean(&numbers)?;
        let fourths: f64 = numbers
            .iter()
            .map(|v| ((v - middle) / deviation).powi(4))
            .sum();
        let scale = n * (n + 1.0) / ((n - 1.0) * (n - 2.0) * (n - 3.0));
        Ok((scale * fourths - 3.0 * (n - 1.0).powi(2) / ((n - 2.0) * (n - 3.0))).into())
    }),
    operands("CORREL", 2, 2, |env, args| {
        Ok(Fit::new(env, &args[0], &args[1])?.correlation()?.into())
    }),
    operands("PEARSON", 2, 2, |env, args| {
        Ok(Fit::new(env, &args[0], &args[1])?.correlation()?.into())
    }),
    operands("RSQ", 2, 2, |env, args| {
        Ok(Fit::new(env, &args[1], &args[0])?
            .correlation()?
            .powi(2)
            .into())
    }),
    operands("SLOPE", 2, 2, |env, args| {
        Ok(Fit::new(env, &args[1], &args[0])?.slope()?.into())
    }),
    operands("INTERCEPT", 2, 2, |env, args| {
        Ok(Fit::new(env, &args[1], &args[0])?.at(0.0)?.into())
    }),
    operands("FORECAST", 3, 3, forecast),
    operands("FORECAST.LINEAR", 3, 3, forecast),
    operands("STEYX", 2, 2, |env, args| {
        let fit = Fit::new(env, &args[1], &args[0])?;
        if fit.n < 3.0 || fit.xx == 0.0 {
            return Err(ErrorKind::Div0.into());
        }
        Ok(((fit.yy - fit.xy * fit.xy / fit.xx) / (fit.n - 2.0))
            .sqrt()
            .into())
    }),
    operands("COVAR", 2, 2, |env, args| covariance(env, args, 0.0)),
    operands("COVARIANCE.P", 2, 2, |env, args| covariance(env, args, 0.0)),
    operands("COVARIANCE.S", 2, 2, |env, args| covariance(env, args, 1.0)),
    operands("FREQUENCY", 2, 2, |env, args| {
        let data = collect_numbers(env, &args[..1])?;
        let bins = collect_numbers(env, &args[1..])?;
        let mut sorted: Vec<(f64, usize)> = bins.iter().copied().zip(0..).collect();
        sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut counts = vec![0.0; bins.len() + 1];
        for v in data {
            let at = sorted.partition_point(|b| b.0 < v);
            counts[sorted.get(at).map_or(bins.len(), |b| b.1)] += 1.0;
        }
        Ok(Array::new(
            counts.len() as u32,
            1,
            counts.into_iter().map(Value::Number).collect(),
        )
        .into())
    }),
    scalar("STANDARDIZE", 3, 3, |_, v| {
        let (x, middle, deviation) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
        if deviation <= 0.0 {
            return Err(ErrorKind::Num.into());
        }
        Ok(number((x - middle) / deviation))
    }),
    scalar("NORM.DIST", 4, 4, |_, v| normal(v)),
    scalar("NORMDIST", 4, 4, |_, v| normal(v)),
    scalar("NORM.S.DIST", 2, 2, |_, v| {
        let x = to_number(&v[0])?;
        Ok(number(if to_bool(&v[1])? {
            normal_below(x)
        } else {
            normal_density(x)
        }))
    }),
    scalar("NORMSDIST", 1, 1, |_, v| {
        Ok(number(normal_below(to_number(&v[0])?)))
    }),
    scalar("NORM.INV", 3, 3, |_, v| normal_inverse(v)),
    scalar("NORMINV", 3, 3, |_, v| normal_inverse(v)),
    scalar("NORM.S.INV", 1, 1, |_, v| {
        Ok(number(normal_quantile(to_number(&v[0])?)?))
    }),
    scalar("NORMSINV", 1, 1, |_, v| {
        Ok(number(normal_quantile(to_number(&v[0])?)?))
    }),
    scalar("CONFIDENCE.NORM", 3, 3, |_, v| confidence(v)),
    scalar("CONFIDENCE", 3, 3, |_, v| confidence(v)),
    scalar("EXPON.DIST", 3, 3, |_, v| {
        let (x, rate) = (to_number(&v[0])?, to_number(&v[1])?);
        if x < 0.0 || rate <= 0.0 {
            return Err(ErrorKind::Num.into());
        }
        let below = (-rate * x).exp();
        Ok(number(if to_bool(&v[2])? {
            1.0 - below
        } else {
            rate * below
        }))
    }),
    scalar("POISSON.DIST", 3, 3, |_, v| {
        let (k, average) = (whole_at(v, 0, 0.0)?, to_number(&v[1])?);
        if k < 0 || average < 0.0 || k > 100_000 {
            return Err(ErrorKind::Num.into());
        }
        let chance = |k: i64| {
            let log = if average == 0.0 && k == 0 {
                0.0
            } else {
                k as f64 * average.ln()
            };
            (log - average - log_factorial(k)).exp()
        };
        Ok(number(if to_bool(&v[2])? {
            (0..=k).map(chance).sum()
        } else {
            chance(k)
        }))
    }),
    scalar("BINOM.DIST", 4, 4, |_, v| {
        let (k, n, p) = (
            whole_at(v, 0, 0.0)?,
            whole_at(v, 1, 0.0)?,
            to_number(&v[2])?,
        );
        if k < 0 || k > n || !(0.0..=1.0).contains(&p) || n > 100_000 {
            return Err(ErrorKind::Num.into());
        }
        let chance = |k: i64| {
            let ways = log_factorial(n) - log_factorial(k) - log_factorial(n - k);
            let log = |count: i64, p: f64| {
                if count == 0 {
                    0.0
                } else {
                    count as f64 * p.ln()
                }
            };
            (ways + log(k, p) + log(n - k, 1.0 - p)).exp()
        };
        Ok(number(if to_bool(&v[3])? {
            (0..=k).map(chance).sum()
        } else {
            chance(k)
        }))
    }),
];

/// Every value as a number, where text in cells counts as zero.
fn collect_all(env: &Env<'_>, args: &[Operand]) -> Res<Vec<f64>> {
    let mut numbers = Vec::new();
    for arg in args {
        visit_values(env, arg, |value, typed| {
            match value {
                Value::Empty if !typed => {}
                Value::Text(_) if !typed => numbers.push(0.0),
                value => numbers.push(to_number(value)?),
            }
            Ok(())
        })?;
    }
    Ok(numbers)
}

pub fn mean(numbers: &[f64]) -> Res<f64> {
    if numbers.is_empty() {
        return Err(ErrorKind::Div0.into());
    }
    Ok(numbers.iter().sum::<f64>() / numbers.len() as f64)
}

fn largest(numbers: &[f64]) -> Operand {
    numbers
        .iter()
        .copied()
        .reduce(f64::max)
        .unwrap_or(0.0)
        .into()
}

fn smallest(numbers: &[f64]) -> Operand {
    numbers
        .iter()
        .copied()
        .reduce(f64::min)
        .unwrap_or(0.0)
        .into()
}

pub fn variance(numbers: &[f64], sample: bool) -> Res<f64> {
    let n = numbers.len() as f64 - f64::from(u8::from(sample));
    if n <= 0.0 {
        return Err(ErrorKind::Div0.into());
    }
    let middle = mean(numbers)?;
    Ok(numbers.iter().map(|v| (v - middle).powi(2)).sum::<f64>() / n)
}

fn spread(env: &Env<'_>, args: &[Operand], sample: bool, root: bool) -> Res {
    let result = variance(&collect_numbers(env, args)?, sample)?;
    Ok(if root { result.sqrt() } else { result }.into())
}

pub fn mode(numbers: &[f64]) -> Res<f64> {
    let mut counts = std::collections::HashMap::new();
    for v in numbers {
        *counts.entry(v.to_bits()).or_insert(0usize) += 1;
    }
    let most = counts.values().copied().max().filter(|&n| n > 1);
    let most = most.ok_or(Stop::Error(ErrorKind::Na))?;
    let first = numbers.iter().find(|v| counts[&v.to_bits()] == most);
    first.copied().ok_or(ErrorKind::Na.into())
}

pub fn nth(mut numbers: Vec<f64>, k: f64, largest: bool) -> Res<f64> {
    let k = k.ceil();
    if k < 1.0 || k > numbers.len() as f64 {
        return Err(ErrorKind::Num.into());
    }
    numbers.sort_by(f64::total_cmp);
    let k = k as usize;
    Ok(numbers[if largest { numbers.len() - k } else { k - 1 }])
}

pub fn percentile(mut numbers: Vec<f64>, share: f64, inclusive: bool) -> Res<f64> {
    let n = numbers.len() as f64;
    let place = if inclusive {
        share * (n - 1.0)
    } else {
        share * (n + 1.0) - 1.0
    };
    if numbers.is_empty() || !(0.0..=1.0).contains(&share) || place < 0.0 || place > n - 1.0 {
        return Err(ErrorKind::Num.into());
    }
    numbers.sort_by(f64::total_cmp);
    let low = place.floor() as usize;
    let high = (low + 1).min(numbers.len() - 1);
    Ok(numbers[low] + (numbers[high] - numbers[low]) * (place - place.floor()))
}

fn ranked(env: &Env<'_>, args: &[Operand], largest: bool) -> Res {
    let numbers = collect_numbers(env, &args[..1])?;
    env.map(&args[1..], |k| {
        env.spend(numbers.len() as u64)?;
        Ok(number(nth(numbers.clone(), to_number(&k[0])?, largest)?))
    })
}

fn quantile(env: &Env<'_>, args: &[Operand], parts: f64, inclusive: bool) -> Res {
    let numbers = collect_numbers(env, &args[..1])?;
    env.map(&args[1..], |k| {
        env.spend(numbers.len() as u64)?;
        let mut share = to_number(&k[0])?;
        if parts != 1.0 {
            share = share.trunc() / parts;
        }
        Ok(number(percentile(numbers.clone(), share, inclusive)?))
    })
}

fn rank(env: &Env<'_>, args: &[Operand], average: bool) -> Res {
    let numbers = collect_numbers(env, &args[1..2])?;
    let ascending = number_of(env, args, 2, 0.0)? != 0.0;
    env.map(&args[..1], |v| {
        env.spend(numbers.len() as u64)?;
        let value = to_number(&v[0])?;
        let ties = numbers.iter().filter(|n| **n == value).count();
        if ties == 0 {
            return Err(ErrorKind::Na.into());
        }
        let ahead = |n: &&f64| if ascending { **n < value } else { **n > value };
        let place = numbers.iter().filter(ahead).count() as f64 + 1.0;
        Ok(number(if average {
            place + (ties as f64 - 1.0) / 2.0
        } else {
            place
        }))
    })
}

fn percent_rank(env: &Env<'_>, args: &[Operand]) -> Res {
    let mut numbers = collect_numbers(env, &args[..1])?;
    let digits = number_of(env, args, 2, 3.0)?;
    let value = number_of(env, args, 1, 0.0)?;
    numbers.sort_by(f64::total_cmp);
    let (Some(low), Some(high)) = (numbers.first(), numbers.last()) else {
        return Err(ErrorKind::Num.into());
    };
    if value < *low || value > *high || digits < 1.0 {
        return Err(ErrorKind::Na.into());
    }
    if numbers.len() == 1 {
        return Ok(1.0.into());
    }
    let below = numbers.partition_point(|v| *v < value);
    let place = if numbers[below] == value {
        below as f64
    } else {
        let (a, b) = (numbers[below - 1], numbers[below]);
        below as f64 - 1.0 + (value - a) / (b - a)
    };
    let scale = 10f64.powf(digits.trunc());
    Ok(((place / (numbers.len() as f64 - 1.0) * scale + 1e-9).floor() / scale).into())
}

fn count_ifs(env: &Env<'_>, args: &[Operand]) -> Res {
    if !args.len().is_multiple_of(2) {
        return Err(ErrorKind::Value.into());
    }
    let ranges = args
        .iter()
        .step_by(2)
        .map(area_arg)
        .collect::<Res<Vec<_>>>()?;
    let wanted: Vec<Operand> = args.iter().skip(1).step_by(2).cloned().collect();
    env.map(&wanted, |values| {
        let tests: Vec<_> = ranges
            .iter()
            .copied()
            .zip(values.iter().map(Criteria::new))
            .collect();
        let (found, rest) = matching(env, &tests, None)?;
        Ok(number(found.len() as f64 + rest as f64))
    })
}

fn picked(env: &Env<'_>, tests: &[(Place, Criteria)], from: Place) -> Res<Vec<f64>> {
    let mut numbers = Vec::new();
    for (r, c) in matching(env, tests, Some(from))?.0 {
        match env.cell(from.sheet, from.area.top + r, from.area.left + c)? {
            Value::Number(v) => numbers.push(v),
            Value::Error(e) => return Err(e.into()),
            _ => {}
        }
    }
    Ok(numbers)
}

/// SUMIF and AVERAGEIF, whose sum area takes its size from the condition's area.
fn one_condition(env: &Env<'_>, args: &[Operand], total: fn(&[f64]) -> Res<f64>) -> Res {
    let range = area_arg(&args[0])?;
    let mut from = if is_missing(args, 2) {
        range
    } else {
        area_arg(&args[2])?
    };
    let area = Area {
        bottom: from.area.top + range.area.rows() - 1,
        right: from.area.left + range.area.cols() - 1,
        ..from.area
    };
    from.area = area;
    env.map(&args[1..2], |values| {
        let tests = [(range, Criteria::new(&values[0]))];
        Ok(number(total(&picked(env, &tests, from)?)?))
    })
}

fn many_conditions(env: &Env<'_>, args: &[Operand], total: fn(&[f64]) -> Res<f64>) -> Res {
    if args.len() % 2 != 1 {
        return Err(ErrorKind::Value.into());
    }
    let from = area_arg(&args[0])?;
    let ranges = args[1..]
        .iter()
        .step_by(2)
        .map(area_arg)
        .collect::<Res<Vec<_>>>()?;
    if ranges
        .iter()
        .any(|r| (r.area.rows(), r.area.cols()) != (from.area.rows(), from.area.cols()))
    {
        return Err(ErrorKind::Value.into());
    }
    let wanted: Vec<Operand> = args[1..].iter().skip(1).step_by(2).cloned().collect();
    env.map(&wanted, |values| {
        let tests: Vec<_> = ranges
            .iter()
            .copied()
            .zip(values.iter().map(Criteria::new))
            .collect();
        Ok(number(total(&picked(env, &tests, from)?)?))
    })
}

/// Sums behind a straight line through points.
struct Fit {
    n: f64,
    x: f64,
    y: f64,
    xx: f64,
    yy: f64,
    xy: f64,
}

impl Fit {
    fn new(env: &Env<'_>, x: &Operand, y: &Operand) -> Res<Self> {
        let pairs = collect_pairs(env, x, y)?;
        let (xs, ys): (Vec<f64>, Vec<f64>) = pairs.into_iter().unzip();
        let (x, y) = (mean(&xs)?, mean(&ys)?);
        let products = |a: &[f64], am: f64, b: &[f64], bm: f64| {
            a.iter()
                .zip(b)
                .map(|(a, b)| (a - am) * (b - bm))
                .sum::<f64>()
        };
        Ok(Self {
            n: xs.len() as f64,
            x,
            y,
            xx: products(&xs, x, &xs, x),
            yy: products(&ys, y, &ys, y),
            xy: products(&xs, x, &ys, y),
        })
    }

    fn slope(&self) -> Res<f64> {
        if self.xx == 0.0 {
            return Err(ErrorKind::Div0.into());
        }
        Ok(self.xy / self.xx)
    }

    fn at(&self, x: f64) -> Res<f64> {
        Ok(self.y + self.slope()? * (x - self.x))
    }

    fn correlation(&self) -> Res<f64> {
        if self.xx == 0.0 || self.yy == 0.0 {
            return Err(ErrorKind::Div0.into());
        }
        Ok(self.xy / (self.xx * self.yy).sqrt())
    }
}

fn forecast(env: &Env<'_>, args: &[Operand]) -> Res {
    let fit = Fit::new(env, &args[2], &args[1])?;
    env.map(&args[..1], |v| Ok(number(fit.at(to_number(&v[0])?)?)))
}

fn covariance(env: &Env<'_>, args: &[Operand], less: f64) -> Res {
    let fit = Fit::new(env, &args[0], &args[1])?;
    if fit.n - less <= 0.0 {
        return Err(ErrorKind::Div0.into());
    }
    Ok((fit.xy / (fit.n - less)).into())
}

fn log_factorial(n: i64) -> f64 {
    if n < 20 {
        return (1..=n).map(|i| i as f64).product::<f64>().ln();
    }
    // Stirling's series is exact to the last digit from here on.
    let x = n as f64 + 1.0;
    let r = 1.0 / (x * x);
    (x - 0.5) * x.ln() - x
        + 0.5 * (2.0 * std::f64::consts::PI).ln()
        + (1.0 / 12.0 - r * (1.0 / 360.0 - r * (1.0 / 1260.0 - r / 1680.0))) / x
}

fn normal_density(x: f64) -> f64 {
    (-x * x / 2.0).exp() / (2.0 * std::f64::consts::PI).sqrt()
}

/// The share of a normal distribution below `x`.
pub fn normal_below(x: f64) -> f64 {
    let size = x.abs();
    let above = if size < 3.0 {
        // Marsaglia's series around zero.
        let (mut term, mut total, mut i) = (size, size, 1.0);
        while term.abs() > 1e-17 {
            i += 2.0;
            term *= size * size / i;
            total += term;
        }
        0.5 - total * normal_density(size)
    } else {
        // Continued fraction for the tail.
        let fraction = (1..=120).rev().fold(size, |f, i| size + f64::from(i) / f);
        normal_density(size) / fraction
    };
    if x > 0.0 { 1.0 - above } else { above }
}

fn normal_quantile(p: f64) -> Res<f64> {
    if p <= 0.0 || p >= 1.0 {
        return Err(ErrorKind::Num.into());
    }
    if p == 0.5 {
        return Ok(0.0);
    }
    // A rough start, then Newton's method on the exact distribution.
    let tail = p.min(1.0 - p);
    let t = (-2.0 * tail.ln()).sqrt();
    let mut x = t
        - (2.515_517 + 0.802_853 * t + 0.010_328 * t * t)
            / (1.0 + 1.432_788 * t + 0.189_269 * t * t + 0.001_308 * t * t * t);
    x = -x;
    for _ in 0..20 {
        let step = (normal_below(x) - tail) / normal_density(x);
        // Halley's correction keeps the far tail from overshooting.
        let step = step / (1.0 + x * step / 2.0);
        x -= step;
        if step.abs() < 1e-15 * x.abs() {
            break;
        }
    }
    Ok(if p < 0.5 { x } else { -x })
}

fn normal(v: &[Value]) -> Res<Value> {
    let (x, middle, deviation) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
    if deviation <= 0.0 {
        return Err(ErrorKind::Num.into());
    }
    let z = (x - middle) / deviation;
    Ok(number(if to_bool(&v[3])? {
        normal_below(z)
    } else {
        normal_density(z) / deviation
    }))
}

fn normal_inverse(v: &[Value]) -> Res<Value> {
    let deviation = number_at(v, 2, 1.0)?;
    if deviation <= 0.0 {
        return Err(ErrorKind::Num.into());
    }
    Ok(number(
        to_number(&v[1])? + deviation * normal_quantile(to_number(&v[0])?)?,
    ))
}

fn confidence(v: &[Value]) -> Res<Value> {
    let (alpha, deviation, size) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
    if deviation <= 0.0 || size < 1.0 {
        return Err(ErrorKind::Num.into());
    }
    Ok(number(
        normal_quantile(1.0 - alpha / 2.0)? * deviation / size.trunc().sqrt(),
    ))
}
