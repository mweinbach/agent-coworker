//! Dates and times.

use super::{
    Function, Kind, collect_numbers, is_missing, new, number_at, operands, scalar, whole_at,
};
use crate::sheets::formula::eval::{Env, Operand, Res, number, to_bool, to_number, to_text};
use crate::sheets::model::{ErrorKind, Value};
use crate::sheets::numfmt::{DateParts, date_parts, serial_from_date};

pub const FUNCTIONS: &[Function] = &[
    operands("TODAY", 0, 0, |env, _| Ok(env.session.now.floor().into())),
    operands("NOW", 0, 0, |env, _| Ok(env.session.now.into())),
    scalar("DATE", 3, 3, |env, v| {
        let mut year = whole_at(v, 0, 0.0)?;
        let (month, day) = (whole_at(v, 1, 1.0)?, whole_at(v, 2, 1.0)?);
        if (0..1900).contains(&year) {
            year += 1900;
        }
        if month.abs() > 1_000_000 || day.abs() > 10_000_000 {
            return Err(ErrorKind::Num.into());
        }
        let first = month_start(env, year, month)?;
        checked(first + day as f64 - 1.0)
    }),
    scalar("TIME", 3, 3, |_, v| {
        let seconds =
            whole_at(v, 0, 0.0)? * 3600 + whole_at(v, 1, 0.0)? * 60 + whole_at(v, 2, 0.0)?;
        if seconds < 0 {
            return Err(ErrorKind::Num.into());
        }
        Ok(number((seconds % 86_400) as f64 / 86_400.0))
    }),
    scalar("YEAR", 1, 1, |env, v| {
        Ok(number(parts(env, v)?.year as f64))
    }),
    scalar("MONTH", 1, 1, |env, v| {
        Ok(number(f64::from(parts(env, v)?.month)))
    }),
    scalar("DAY", 1, 1, |env, v| {
        Ok(number(f64::from(parts(env, v)?.day)))
    }),
    scalar("HOUR", 1, 1, |env, v| {
        Ok(number(f64::from(parts(env, v)?.hour)))
    }),
    scalar("MINUTE", 1, 1, |env, v| {
        Ok(number(f64::from(parts(env, v)?.minute)))
    }),
    scalar("SECOND", 1, 1, |env, v| {
        Ok(number(f64::from(parts(env, v)?.second)))
    }),
    scalar("WEEKDAY", 1, 2, |env, v| {
        let day = i64::from(parts(env, v)?.weekday);
        let kind = whole_at(v, 1, 1.0)?;
        Ok(number(match kind {
            1 => day + 1,
            2 => (day + 6) % 7 + 1,
            3 => (day + 6) % 7,
            11..=17 => (day - (kind - 10) + 7) % 7 + 1,
            _ => return Err(ErrorKind::Num.into()),
        } as f64))
    }),
    scalar("WEEKNUM", 1, 2, |env, v| {
        let kind = whole_at(v, 1, 1.0)?;
        if kind == 21 {
            return iso_week(env, v);
        }
        let first_weekday = match kind {
            1 | 17 => 0,
            2 | 11 => 1,
            12..=16 => kind - 10,
            _ => return Err(ErrorKind::Num.into()),
        };
        let serial = to_number(&v[0])?.floor();
        let start = serial_from_date(parts(env, v)?.year, 1, 1, env.book().date1904);
        let offset = (i64::from(weekday(env, start)?) - first_weekday).rem_euclid(7) as f64;
        Ok(number(((serial - start + offset) / 7.0).floor() + 1.0))
    }),
    scalar("ISOWEEKNUM", 1, 1, iso_week),
    scalar("EDATE", 2, 2, |env, v| {
        let p = parts(env, v)?;
        let months = whole_at(v, 1, 0.0)?;
        checked(same_day(env, &p, months)?)
    }),
    scalar("EOMONTH", 2, 2, |env, v| {
        let p = parts(env, v)?;
        let months = whole_at(v, 1, 0.0)?;
        checked(month_start(env, p.year, i64::from(p.month) + months + 1)? - 1.0)
    }),
    scalar("DAYS", 2, 2, |_, v| {
        Ok(number(
            to_number(&v[0])?.floor() - to_number(&v[1])?.floor(),
        ))
    }),
    scalar("DAYS360", 2, 3, |env, v| {
        let european = v.len() > 2 && to_bool(&v[2])?;
        Ok(number(days_360(
            env,
            to_number(&v[0])?,
            to_number(&v[1])?,
            european,
        )?))
    }),
    scalar("YEARFRAC", 2, 3, |env, v| {
        let (mut start, mut end) = (to_number(&v[0])?.floor(), to_number(&v[1])?.floor());
        if start > end {
            std::mem::swap(&mut start, &mut end);
        }
        Ok(number(match whole_at(v, 2, 0.0)? {
            0 => days_360(env, start, end, false)? / 360.0,
            1 => {
                let (a, b) = (at(env, start)?, at(env, end)?);
                (end - start) / year_length(env, &a, &b, start, end)
            }
            2 => (end - start) / 360.0,
            3 => (end - start) / 365.0,
            4 => days_360(env, start, end, true)? / 360.0,
            _ => return Err(ErrorKind::Num.into()),
        }))
    }),
    scalar("DATEDIF", 3, 3, |env, v| {
        let (start, end) = (to_number(&v[0])?.floor(), to_number(&v[1])?.floor());
        if start > end {
            return Err(ErrorKind::Num.into());
        }
        let (a, b) = (at(env, start)?, at(env, end)?);
        let months = (b.year - a.year) * 12 + i64::from(b.month)
            - i64::from(a.month)
            - i64::from(b.day < a.day);
        Ok(number(
            match to_text(&v[2])?.to_ascii_uppercase().as_str() {
                "D" => end - start,
                "M" => months as f64,
                "Y" => (months / 12) as f64,
                "YM" => (months % 12) as f64,
                "MD" => {
                    let back = i64::from(b.day < a.day);
                    let from = month_start(env, b.year, i64::from(b.month) - back)?;
                    end - (from + f64::from(a.day) - 1.0)
                }
                "YD" => {
                    let passed = (b.month, b.day) >= (a.month, a.day);
                    let year = b.year - i64::from(!passed);
                    end - (month_start(env, year, i64::from(a.month))? + f64::from(a.day) - 1.0)
                }
                _ => return Err(ErrorKind::Num.into()),
            },
        ))
    }),
    operands("NETWORKDAYS", 2, 3, |env, args| net_days(env, args, None)),
    operands("NETWORKDAYS.INTL", 2, 4, |env, args| {
        net_days(env, args, Some(2))
    }),
    operands("WORKDAY", 2, 3, |env, args| work_day(env, args, None)),
    operands("WORKDAY.INTL", 2, 4, |env, args| {
        work_day(env, args, Some(2))
    }),
    new(
        "RAND",
        0,
        0,
        Kind::Scalar(|env, _| Ok(Value::Number(random(env)))),
    ),
    scalar("RANDBETWEEN", 2, 2, |env, v| {
        let (low, high) = (number_at(v, 0, 0.0)?.ceil(), number_at(v, 1, 0.0)?.floor());
        if low > high {
            return Err(ErrorKind::Num.into());
        }
        Ok(number(low + (random(env) * (high - low + 1.0)).floor()))
    }),
];

/// A number from 0 up to 1 that differs per cell and moment. Not for anything secret.
fn random(env: &Env<'_>) -> f64 {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u32(env.key.1);
    hasher.write_u32(env.key.2);
    (hasher.finish() >> 11) as f64 / (1u64 << 53) as f64
}

fn at(env: &Env<'_>, serial: f64) -> Res<DateParts> {
    date_parts(serial, env.book().date1904, 0).ok_or(ErrorKind::Num.into())
}

fn parts(env: &Env<'_>, v: &[Value]) -> Res<DateParts> {
    at(env, to_number(&v[0])?)
}

fn weekday(env: &Env<'_>, serial: f64) -> Res<u32> {
    Ok(at(env, serial)?.weekday)
}

fn checked(serial: f64) -> Res<Value> {
    if !(0.0..2_958_466.0).contains(&serial) {
        return Err(ErrorKind::Num.into());
    }
    Ok(number(serial))
}

/// The first day of a month, where the month can lie outside 1 to 12.
fn month_start(env: &Env<'_>, year: i64, month: i64) -> Res<f64> {
    let year = year + (month - 1).div_euclid(12);
    let month = (month - 1).rem_euclid(12) as u32 + 1;
    if !(1900..=10_000).contains(&year) {
        return Err(ErrorKind::Num.into());
    }
    Ok(serial_from_date(year, month, 1, env.book().date1904))
}

/// The same day some months later, or the last day of a shorter month.
fn same_day(env: &Env<'_>, p: &DateParts, months: i64) -> Res<f64> {
    if months.abs() > 200_000 {
        return Err(ErrorKind::Num.into());
    }
    let month = i64::from(p.month) + months;
    let start = month_start(env, p.year, month)?;
    let next = month_start(env, p.year, month + 1)?;
    Ok((start + f64::from(p.day) - 1.0).min(next - 1.0))
}

fn iso_week(env: &Env<'_>, v: &[Value]) -> Res<Value> {
    let serial = to_number(&v[0])?.floor();
    // The week belongs to the year of its Thursday.
    let thursday = serial - f64::from((weekday(env, serial)? + 6) % 7) + 3.0;
    let start = serial_from_date(at(env, thursday)?.year, 1, 1, env.book().date1904);
    Ok(number(((thursday - start) / 7.0).floor() + 1.0))
}

fn is_month_end(env: &Env<'_>, p: &DateParts) -> Res<bool> {
    Ok(month_start(env, p.year, i64::from(p.month) + 1)?
        - month_start(env, p.year, i64::from(p.month))?
        == f64::from(p.day))
}

fn days_360(env: &Env<'_>, start: f64, end: f64, european: bool) -> Res<f64> {
    let (a, b) = (at(env, start)?, at(env, end)?);
    let (mut first, mut last) = (i64::from(a.day), i64::from(b.day));
    if european {
        first = first.min(30);
        last = last.min(30);
    } else {
        if is_month_end(env, &a)? {
            first = 30;
        }
        if last == 31 && first >= 30 {
            last = 30;
        }
    }
    let months = (b.year - a.year) * 12 + i64::from(b.month) - i64::from(a.month);
    Ok((months * 30 + last - first) as f64)
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn year_length(env: &Env<'_>, a: &DateParts, b: &DateParts, start: f64, end: f64) -> f64 {
    let within_a_year =
        a.year == b.year || (b.year == a.year + 1 && (b.month, b.day) <= (a.month, a.day));
    if !within_a_year {
        let days: f64 = (a.year..=b.year)
            .map(|y| 365.0 + f64::from(u8::from(is_leap(y))))
            .sum();
        return days / (b.year - a.year + 1) as f64;
    }
    let has_leap_day = [a.year, b.year].iter().any(|&y| {
        let day = serial_from_date(y, 2, 29, env.book().date1904);
        is_leap(y) && (start..=end).contains(&day)
    });
    if has_leap_day || (a.year == b.year && is_leap(a.year)) {
        366.0
    } else {
        365.0
    }
}

/// Which days of the week are free, starting on Monday.
fn weekend(env: &Env<'_>, args: &[Operand], index: Option<usize>) -> Res<[bool; 7]> {
    let mut free = [false, false, false, false, false, true, true];
    let Some(index) = index.filter(|&i| !is_missing(args, i)) else {
        return Ok(free);
    };
    match env.single(&args[index])? {
        Value::Text(text) => {
            if text.len() != 7
                || text.bytes().any(|b| b != b'0' && b != b'1')
                || &*text == "1111111"
            {
                return Err(ErrorKind::Value.into());
            }
            for (day, b) in free.iter_mut().zip(text.bytes()) {
                *day = b == b'1';
            }
        }
        value => {
            let code = to_number(&value)? as i64;
            free = [false; 7];
            match code {
                1..=7 => {
                    let first = (code + 4) % 7;
                    free[first as usize] = true;
                    free[(first as usize + 1) % 7] = true;
                }
                11..=17 => free[((code - 11 + 6) % 7) as usize] = true,
                _ => return Err(ErrorKind::Num.into()),
            }
        }
    }
    Ok(free)
}

struct Calendar {
    free: [bool; 7],
    holidays: std::collections::HashSet<i64>,
}

impl Calendar {
    fn new(env: &Env<'_>, args: &[Operand], weekend_at: Option<usize>) -> Res<Self> {
        let holidays = weekend_at.map_or(2, |i| i + 1);
        let holidays = match args.get(holidays) {
            Some(list) if !matches!(list, Operand::Missing) => {
                collect_numbers(env, std::slice::from_ref(list))?
            }
            _ => Vec::new(),
        };
        Ok(Self {
            free: weekend(env, args, weekend_at)?,
            holidays: holidays.into_iter().map(|v| v.floor() as i64).collect(),
        })
    }

    fn works(&self, env: &Env<'_>, day: i64) -> Res<bool> {
        let weekday = weekday(env, day as f64)?;
        Ok(!self.free[(weekday as usize + 6) % 7] && !self.holidays.contains(&day))
    }
}

/// A day of a calendar, which is far below the numbers that days are counted with.
fn day_of(value: &Value) -> Res<i64> {
    let day = to_number(value)?.floor();
    if day.abs() > 1e9 {
        return Err(ErrorKind::Num.into());
    }
    Ok(day as i64)
}

fn net_days(env: &Env<'_>, args: &[Operand], weekend_at: Option<usize>) -> Res {
    let calendar = Calendar::new(env, args, weekend_at)?;
    env.map(&args[..2], |v| {
        let (start, end) = (day_of(&v[0])?, day_of(&v[1])?);
        let (low, high) = (start.min(end), start.max(end));
        env.spend((high - low) as u64)?;
        let mut count = 0;
        for day in low..=high {
            count += i64::from(calendar.works(env, day)?);
        }
        Ok(number(if start > end { -count } else { count } as f64))
    })
}

fn work_day(env: &Env<'_>, args: &[Operand], weekend_at: Option<usize>) -> Res {
    let calendar = Calendar::new(env, args, weekend_at)?;
    env.map(&args[..2], |v| {
        let mut day = day_of(&v[0])?;
        let mut left = to_number(&v[1])?.trunc() as i64;
        let step = left.signum();
        while left != 0 {
            env.spend(1)?;
            day += step;
            if calendar.works(env, day)? {
                left -= step;
            }
        }
        checked(day as f64)
    })
}
