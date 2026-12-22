//! Functions for dates and times.

use chrono::{Local, Timelike};

use super::super::convert::{to_date, to_double, to_long, to_text, to_whole};
use super::super::dates::{self, DAYS, MONTHS, Parts};
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::{Function, function, long_or};

pub(super) const TABLE: &[Function] = &[
    function("now", "", |_, _| Ok(Value::Date(dates::now()))),
    function("date", "", |_, _| Ok(Value::Date(dates::now().floor()))),
    function("time", "", |_, _| Ok(Value::Date(dates::now().fract()))),
    function("timer", "", |_, _| Ok(Value::Single(timer() as f32))),
    function("year", "date", |_, a| part(&a[0], |p| p.year)),
    function("month", "date", |_, a| part(&a[0], |p| p.month as i32)),
    function("day", "date", |_, a| part(&a[0], |p| p.day as i32)),
    function("hour", "time", |_, a| part(&a[0], |p| p.hour as i32)),
    function("minute", "time", |_, a| part(&a[0], |p| p.minute as i32)),
    function("second", "time", |_, a| part(&a[0], |p| p.second as i32)),
    function("weekday", "date,firstdayofweek?", |_, a| {
        let first = first_day(&a[1])?;
        part(&a[0], |p| (p.weekday as i32 + 7 - first) % 7 + 1)
    }),
    function("dateserial", "year,month,day", |_, a| {
        let serial = dates::from_parts(to_whole(&a[0])?, to_whole(&a[1])?, to_whole(&a[2])?);
        serial.map(Value::Date).ok_or_else(|| Fault::new(5))
    }),
    function("timeserial", "hour,minute,second", |_, a| {
        let (h, m, s) = (to_double(&a[0])?, to_double(&a[1])?, to_double(&a[2])?);
        date((h * 3600.0 + m * 60.0 + s) / 86_400.0)
    }),
    function("datevalue", "date", |_, a| {
        Ok(Value::Date(read(&a[0])?.trunc()))
    }),
    function("timevalue", "time", |_, a| {
        Ok(Value::Date(read(&a[0])?.fract().abs()))
    }),
    function("dateadd", "interval,number,date", add),
    function(
        "datediff",
        "interval,date1,date2,firstdayofweek?,firstweekofyear?",
        difference,
    ),
    function(
        "datepart",
        "interval,date,firstdayofweek?,firstweekofyear?",
        |_, a| {
            let first = first_day(&a[2])?;
            let serial = to_date(&a[1])?;
            let p = dates::parts(serial);
            Ok(Value::Integer(match &*to_text(&a[0])?.to_lowercase() {
                "yyyy" => p.year as i16,
                "q" => (p.month as i16 - 1) / 3 + 1,
                "m" => p.month as i16,
                "y" => day_of_year(serial) as i16,
                "d" => p.day as i16,
                "w" => (p.weekday as i16 + 7 - first as i16) % 7 + 1,
                "ww" => week(serial, first, long_or(&a[3], 1)?) as i16,
                "h" => p.hour as i16,
                "n" => p.minute as i16,
                "s" => p.second as i16,
                _ => return Err(Fault::new(5)),
            }))
        },
    ),
    function("monthname", "month,abbreviate?", |_, a| {
        name(&MONTHS, to_long(&a[0])? - 1, &a[1])
    }),
    function(
        "weekdayname",
        "weekday,abbreviate?,firstdayofweek?",
        |_, a| {
            let day = to_long(&a[0])?;
            if !(1..=7).contains(&day) {
                return Err(Fault::new(5));
            }
            name(&DAYS, (day - 1 + first_day(&a[2])?) % 7, &a[1])
        },
    ),
];

/// Seconds since midnight.
pub(super) fn timer() -> f64 {
    let now = Local::now();
    f64::from(now.num_seconds_from_midnight()) + f64::from(now.nanosecond() % 1_000_000_000) / 1e9
}

fn date(serial: f64) -> Res {
    if dates::is_valid(serial) {
        Ok(Value::Date(serial))
    } else {
        Err(Fault::new(5))
    }
}

fn read(value: &Value) -> Res<f64> {
    match value {
        Value::Text(text) => dates::parse(text).ok_or_else(|| Fault::new(13)),
        value => to_date(value),
    }
}

fn part(value: &Value, read: impl FnOnce(Parts) -> i32) -> Res {
    if matches!(value, Value::Null) {
        return Ok(Value::Null);
    }
    Ok(Value::Integer(read(dates::parts(to_date(value)?)) as i16))
}

/// The day that a week starts with, where zero is Sunday.
fn first_day(value: &Value) -> Res<i32> {
    match long_or(value, 1)? {
        0 => Ok(0),
        day @ 1..=7 => Ok(day - 1),
        _ => Err(Fault::new(5)),
    }
}

fn name(names: &[&str], at: i32, is_short: &Value) -> Res {
    let name = usize::try_from(at).ok().and_then(|at| names.get(at));
    let name = name.ok_or_else(|| Fault::new(5))?;
    let is_short = !is_short.is_missing() && super::super::convert::to_bool(is_short)?;
    Ok(if is_short { &name[..3] } else { name }.into())
}

fn add(_: &mut Machine<'_>, a: &[Value]) -> Res {
    let number = to_double(&a[1])?;
    let serial = to_date(&a[2])?;
    let count = number.trunc() as i64;
    let months = |months: i64| {
        let serial = dates::add_months(serial, months);
        serial.map(Value::Date).ok_or_else(|| Fault::new(5))
    };
    // Time is added in seconds, so that many small steps do not drift.
    let seconds = |unit: f64| date(((serial * 86_400.0).round() + count as f64 * unit) / 86_400.0);
    match &*to_text(&a[0])?.to_lowercase() {
        "yyyy" => months(count.saturating_mul(12)),
        "q" => months(count.saturating_mul(3)),
        "m" => months(count),
        "y" | "d" | "w" => date(serial + count as f64),
        "ww" => date(serial + count as f64 * 7.0),
        "h" => seconds(3600.0),
        "n" => seconds(60.0),
        "s" => seconds(1.0),
        _ => Err(Fault::new(5)),
    }
}

fn difference(_: &mut Machine<'_>, a: &[Value]) -> Res {
    let (from, to) = (to_date(&a[1])?, to_date(&a[2])?);
    let (p, q) = (dates::parts(from), dates::parts(to));
    let first = f64::from(first_day(&a[3])?);
    // December 30, 1899 was a Saturday, so this Sunday starts a week.
    let week = |serial: f64| ((serial.floor() - 1.0 - first) / 7.0).floor();
    let units = |unit: f64| {
        let count = |serial: f64| ((serial * 86_400.0).round() / unit).floor();
        count(to) - count(from)
    };
    let months = f64::from(q.year - p.year) * 12.0 + f64::from(q.month) - f64::from(p.month);
    let quarter = |p: &Parts| f64::from(p.year * 4 + (p.month as i32 - 1) / 3);
    let v = match &*to_text(&a[0])?.to_lowercase() {
        "yyyy" => f64::from(q.year - p.year),
        "q" => quarter(&q) - quarter(&p),
        "m" => months,
        "y" | "d" => to.floor() - from.floor(),
        "w" => ((to.floor() - from.floor()) / 7.0).trunc(),
        "ww" => week(to) - week(from),
        "h" => units(3600.0),
        "n" => units(60.0),
        "s" => units(1.0),
        _ => return Err(Fault::new(5)),
    };
    i32::try_from(v as i64)
        .map(Value::Long)
        .map_err(|_| Fault::new(6))
}

pub(in super::super) fn day_of_year(serial: f64) -> i32 {
    let year = i64::from(dates::parts(serial).year);
    (serial.floor() - dates::from_parts(year, 1, 1).unwrap_or(serial)) as i32 + 1
}

/// The number of the week in its year. `rule` says which week is the first one.
pub(in super::super) fn week(serial: f64, first: i32, rule: i32) -> i32 {
    let year = i64::from(dates::parts(serial).year);
    let start = |year: i64| {
        let new_year = dates::from_parts(year, 1, 1).unwrap_or(serial);
        let weekday = (dates::parts(new_year).weekday as i32 + 7 - first) % 7;
        // The first day of the week that has January 1 in it.
        let week = new_year - f64::from(weekday);
        let days_in_year = 7 - weekday;
        let is_first = match rule {
            2 => days_in_year >= 4,
            3 => days_in_year == 7,
            _ => true,
        };
        if is_first { week } else { week + 7.0 }
    };
    let serial = serial.floor();
    let mut first_week = start(year);
    if serial < first_week {
        first_week = start(year - 1);
    } else if rule != 1 && rule != 0 && serial >= start(year + 1) {
        first_week = start(year + 1);
    }
    ((serial - first_week) / 7.0).floor() as i32 + 1
}
