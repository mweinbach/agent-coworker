//! Groups of dates and numbers: which step each value falls in, and what the steps are called.

use super::{GroupBy, Item, Steps};
use crate::sheets::model::Value;
use crate::sheets::numfmt::{date_parts, format_value, general, serial_from_date};

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
/// A leap year, so that every day of a year has a place.
const LEAP_YEAR: i64 = 2024;
/// Steps of one group. More would be slower to read than the values themselves.
const MAX_STEPS: f64 = 10_000.0;

fn text(text: impl AsRef<str>) -> Item {
    Item::Text(text.as_ref().into())
}

fn short_date(serial: f64, date1904: bool) -> String {
    format_value("m/d/yyyy", &Value::Number(serial.floor()), date1904).text
}

fn numbers(items: &[Item]) -> impl Iterator<Item = f64> + '_ {
    items.iter().filter_map(|item| match item {
        Item::Number(v) | Item::Date(v) => Some(*v),
        _ => None,
    })
}

/// Puts the ends that follow the data where the data starts and ends.
pub fn fit(steps: &mut Steps, items: &[Item]) {
    let Some((low, high)) = numbers(items).fold(None, |ends: Option<(f64, f64)>, v| {
        Some(ends.map_or((v, v), |(low, high)| (low.min(v), high.max(v))))
    }) else {
        return;
    };
    let is_date = steps.by != GroupBy::Range;
    if steps.auto_start {
        steps.start = if is_date { low.floor() } else { low };
    }
    if steps.auto_end {
        steps.end = if is_date { high.floor() + 1.0 } else { high };
    }
}

fn count_steps(steps: &Steps) -> usize {
    let span = (steps.end - steps.start).max(0.0);
    let step = if steps.interval > 0.0 {
        steps.interval
    } else {
        1.0
    };
    ((span / step).floor() + 1.0).min(MAX_STEPS) as usize
}

/// Whether so many steps would be needed that the group is useless.
pub fn is_too_fine(steps: &Steps) -> bool {
    let is_stepped =
        steps.by == GroupBy::Range || (steps.by == GroupBy::Days && steps.interval > 1.0);
    is_stepped && (steps.interval <= 0.0 || (steps.end - steps.start) / steps.interval >= MAX_STEPS)
}

fn years(steps: &Steps, date1904: bool) -> (i64, i64) {
    let year = |serial: f64| date_parts(serial, date1904, 0).map_or(1900, |d| d.year);
    let first = year(steps.start);
    // The end itself is no longer part of the group.
    let last = year((steps.end - 1.0).max(steps.start)).max(first);
    (first, last)
}

/// The names of all steps, with one before the start and one after the end.
pub fn names(steps: &Steps, items: &[Item], date1904: bool) -> Vec<Item> {
    let is_date = steps.by != GroupBy::Range;
    let end = |value: f64| {
        if is_date {
            short_date(value, date1904)
        } else {
            general(value)
        }
    };
    let has_blank = items.contains(&Item::Blank);
    let mut out = vec![if has_blank {
        text("(blank)")
    } else {
        text(format!("<{}", end(steps.start)))
    }];
    match steps.by {
        GroupBy::Range => {
            let is_whole = |v: f64| v.fract() == 0.0;
            let whole =
                is_whole(steps.start) && is_whole(steps.interval) && numbers(items).all(is_whole);
            for step in 0..count_steps(steps) {
                let low = steps.start + step as f64 * steps.interval;
                let high = low + steps.interval - if whole { 1.0 } else { 0.0 };
                out.push(if low == high {
                    text(general(low))
                } else {
                    text(format!("{}-{}", general(low), general(high)))
                });
            }
        }
        GroupBy::Seconds | GroupBy::Minutes => {
            out.extend((0..60).map(|n| text(format!(":{n:02}"))));
        }
        GroupBy::Hours => out.extend((0..24).map(|hour| {
            let half = if hour < 12 { "AM" } else { "PM" };
            text(format!("{} {half}", (hour + 11) % 12 + 1))
        })),
        GroupBy::Days if steps.interval > 1.0 => {
            for step in 0..count_steps(steps) {
                let low = steps.start + step as f64 * steps.interval;
                if low >= steps.end {
                    break;
                }
                let high = (low + steps.interval).min(steps.end) - 1.0;
                out.push(text(format!(
                    "{} - {}",
                    short_date(low, date1904),
                    short_date(high, date1904)
                )));
            }
        }
        GroupBy::Days => {
            let first = serial_from_date(LEAP_YEAR, 1, 1, false);
            for day in 0..366 {
                if let Some(d) = date_parts(first + f64::from(day), false, 0) {
                    out.push(text(format!("{}-{}", d.day, MONTHS[d.month as usize - 1])));
                }
            }
        }
        GroupBy::Months => out.extend(MONTHS.iter().map(text)),
        GroupBy::Quarters => out.extend((1..=4).map(|n| text(format!("Qtr{n}")))),
        GroupBy::Years => {
            let (first, last) = years(steps, date1904);
            out.extend((first..=last).map(|year| text(year.to_string())));
        }
    }
    out.push(text(format!(">{}", end(steps.end))));
    out
}

/// The step a value falls in, by its number in [`names`].
pub fn place(steps: &Steps, item: &Item, count: usize, date1904: bool) -> u32 {
    let last = count.saturating_sub(1) as u32;
    let (Item::Number(value) | Item::Date(value)) = item else {
        return 0;
    };
    let value = *value;
    if value < steps.start {
        return 0;
    }
    let is_past = if steps.by == GroupBy::Range {
        value > steps.end
    } else {
        value >= steps.end
    };
    if is_past {
        return last;
    }
    let step = || ((value - steps.start) / steps.interval.max(f64::MIN_POSITIVE)).floor() as u32;
    let at = if steps.by == GroupBy::Range || (steps.by == GroupBy::Days && steps.interval > 1.0) {
        step()
    } else {
        let Some(d) = date_parts(value, date1904, 0) else {
            return last;
        };
        match steps.by {
            GroupBy::Seconds => d.second,
            GroupBy::Minutes => d.minute,
            GroupBy::Hours => d.hour,
            GroupBy::Days => {
                let day = serial_from_date(LEAP_YEAR, d.month, d.day, false);
                (day - serial_from_date(LEAP_YEAR, 1, 1, false)) as u32
            }
            GroupBy::Months => d.month - 1,
            GroupBy::Quarters => (d.month - 1) / 3,
            _ => (d.year - years(steps, date1904).0).max(0) as u32,
        }
    };
    (at.saturating_add(1)).min(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(by: GroupBy, start: f64, end: f64, interval: f64) -> Steps {
        Steps {
            by,
            start,
            end,
            interval,
            auto_start: true,
            auto_end: true,
        }
    }

    fn name(items: &[Item], at: u32) -> String {
        match &items[at as usize] {
            Item::Text(text) => text.to_string(),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn dates_fall_into_months_quarters_and_years() {
        let day = |y, m, d| Item::Date(serial_from_date(y, m, d, false));
        let items = vec![day(2023, 11, 5), day(2024, 2, 29), day(2025, 1, 1)];
        for (by, expected) in [
            (GroupBy::Months, ["Nov", "Feb", "Jan"]),
            (GroupBy::Quarters, ["Qtr4", "Qtr1", "Qtr1"]),
            (GroupBy::Years, ["2023", "2024", "2025"]),
            (GroupBy::Days, ["5-Nov", "29-Feb", "1-Jan"]),
        ] {
            let mut group = steps(by, 0.0, 0.0, 1.0);
            fit(&mut group, &items);
            let names = names(&group, &items, false);
            for (item, expected) in items.iter().zip(expected) {
                assert_eq!(
                    name(&names, place(&group, item, names.len(), false)),
                    expected
                );
            }
        }
    }

    #[test]
    fn numbers_fall_into_ranges_with_their_ends_apart() {
        let items: Vec<Item> = [3.0, 12.0, 19.0, 45.0].map(Item::Number).to_vec();
        let group = steps(GroupBy::Range, 10.0, 40.0, 10.0);
        let names = names(&group, &items, false);
        let found = items
            .iter()
            .map(|i| name(&names, place(&group, i, names.len(), false)));
        assert_eq!(found.collect::<Vec<_>>(), ["<10", "10-19", "10-19", ">40"]);
    }

    #[test]
    fn a_useless_or_broken_step_stays_small() {
        for interval in [0.0, -1.0, 1e-300, f64::INFINITY] {
            let group = steps(GroupBy::Range, 0.0, 1e300, interval);
            let names = names(&group, &[], false);
            assert!(names.len() <= 10_002);
            assert!((place(&group, &Item::Number(5.0), names.len(), false) as usize) < names.len());
        }
        assert!(is_too_fine(&steps(GroupBy::Range, 0.0, 1e9, 1.0)));
    }
}
