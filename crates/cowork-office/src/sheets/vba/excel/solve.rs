//! Range.GoalSeek and Range.DataSeries.

use super::super::book::{MAX_WRITE, Written};
use super::super::convert::{to_date, to_double};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::Range;
use crate::sheets::model::{self, Area, MAX_COLS, MAX_ROWS};
use crate::sheets::numfmt::{DAYS_1904, date_parts, serial_from_date};

/// Values that a search tries, and how close to the goal is close enough, as in Excel.
const MAX_TRIES: usize = 100;
const CLOSE: f64 = 0.001;

/// Cells that a series without a selected end may fill.
const MAX_STEPS: u32 = 100_000;

const GROWTH: i32 = 2;
const CHRONOLOGICAL: i32 = 3;
const AUTO_FILL: i32 = 4;
const COLUMNS: i32 = 2;

impl Machine<'_> {
    /// Changes one cell until the formula in the range gives the goal.
    pub(super) fn goal_seek(&mut self, range: &Range, args: &Args) -> Res {
        let [goal, changing] = args.bind(["goal", "changingcell"])?;
        let goal = self.number(&goal)?;
        let changing = self.range_argument(&changing)?;
        let (from, to) = (range.first()?, changing.first()?);
        if from.cells() != 1 || to.cells() != 1 {
            return Err(Fault::excel(
                "GoalSeek needs one cell with a formula and one to change.",
            ));
        }
        let is_formula = |m: &Self, id: u32, row: u32, col: u32| -> Res<bool> {
            let cell = m.excel.book.sheet(id)?.cell(row, col);
            Ok(cell.is_some_and(|c| c.formula.is_some()))
        };
        if !is_formula(self, range.sheet, from.top, from.left)? {
            return Err(Fault::excel("The cell with the goal has no formula."));
        }
        if is_formula(self, changing.sheet, to.top, to.left)? {
            return Err(Fault::excel(
                "The cell to change has a formula. It needs a value.",
            ));
        }
        let first = self.cell_value(changing.sheet, to.top, to.left, false)?;
        let start = match &first {
            Value::Empty => 0.0,
            value => to_double(value)?,
        };
        let distance = |m: &mut Self, x: f64| -> Res<Option<f64>> {
            m.tick()?;
            let new = Written::Number(x, None);
            m.excel.book.write(changing.sheet, to.top, to.left, new)?;
            let cell = m.excel.book.cell(range.sheet, from.top, from.left)?;
            let value = cell.and_then(|c| match c.value {
                model::Value::Number(v) => Some(v - goal),
                _ => None,
            });
            Ok(value.filter(|v| v.is_finite()))
        };
        if let Some(best) = seek(start, |x| distance(self, x))? {
            distance(self, best)?;
            return Ok(Value::Bool(true));
        }
        let old = self.written(&first)?;
        self.excel
            .book
            .write(changing.sheet, to.top, to.left, old)?;
        Ok(Value::Bool(false))
    }

    /// Fills rows or columns from their first cell on.
    pub(super) fn data_series(&mut self, range: &Range, args: &Args) -> Res {
        let [direction, kind, unit, step, stop, trend] =
            args.bind(["rowcol", "type", "date", "step", "stop", "trend"])?;
        let mut area = range.first()?;
        let is_down = match self.long(&direction, 0)? {
            0 => area.rows() >= area.cols(),
            direction => direction == COLUMNS,
        };
        if self.truth(&trend, false)? {
            return Err(Fault::excel(
                "Series with a trend cannot be made here. Use Range.AutoFill with xlLinearTrend.",
            ));
        }
        let kind = self.long(&kind, -4132)?;
        let unit = self.long(&unit, 1)?;
        let step = if step.is_missing() {
            1.0
        } else {
            self.number(&step)?
        };
        let stop = if stop.is_missing() {
            None
        } else {
            Some(self.series_end(&stop)?)
        };
        // From one cell, the series goes on until it reaches its end.
        if stop.is_some() && is_down && area.rows() == 1 {
            area.bottom = (area.top + MAX_STEPS).min(MAX_ROWS - 1);
        } else if stop.is_some() && !is_down && area.cols() == 1 {
            area.right = MAX_COLS - 1;
        }
        let (lines, places) = if is_down {
            (area.left..=area.right, area.top..=area.bottom)
        } else {
            (area.top..=area.bottom, area.left..=area.right)
        };
        if area.cells() > MAX_WRITE {
            return Err(Fault::excel("Select only the cells that should be filled."));
        }
        self.charge_steps(area.cells() as usize)?;
        let date1904 = self.excel.book.model.date1904;
        for line in lines {
            let at = |place: u32| {
                if is_down {
                    (place, line)
                } else {
                    (line, place)
                }
            };
            let (row, col) = at(*places.start());
            if kind == AUTO_FILL {
                let first = Area::cell(row, col);
                let (row, col) = at(*places.end());
                let all = first.union(Area::cell(row, col));
                let first = self
                    .excel
                    .new_range(range.sheet, vec![first], super::By::Cells);
                let all = self.excel.cells(range.sheet, all);
                self.range_get(&first, "autofill", &Args::new(vec![all]))?;
                continue;
            }
            let cell = self.excel.book.cell(range.sheet, row, col)?;
            let Some(model::Value::Number(start)) = cell.map(|c| c.value.clone()) else {
                continue;
            };
            let style = self.excel.book.sheet(range.sheet)?.style_at(row, col);
            let format = self.excel.book.model.style(style).number_format.to_string();
            let mut value = start;
            for (count, place) in places.clone().enumerate().skip(1) {
                value = match kind {
                    GROWTH => value * step,
                    CHRONOLOGICAL => match dated(start, unit, step, count as f64, date1904) {
                        Some(next) => next,
                        None => break,
                    },
                    _ => start + step * count as f64,
                };
                let is_past = |end: f64| if step < 0.0 { value < end } else { value > end };
                if !value.is_finite() || stop.is_some_and(is_past) {
                    break;
                }
                let (row, col) = at(place);
                let format = (format != "General").then(|| format.clone());
                let new = Written::Number(value, format);
                self.excel.book.write(range.sheet, row, col, new)?;
            }
        }
        Ok(Value::Bool(true))
    }

    fn series_end(&mut self, stop: &Value) -> Res<f64> {
        match self.plain(stop.clone())? {
            Value::Date(v) if self.excel.book.model.date1904 => Ok(v - DAYS_1904),
            Value::Text(text) if text.parse::<f64>().is_err() => to_date(&Value::Text(text)),
            value => to_double(&value),
        }
    }
}

/// The day so many steps after another, or none past the last one there is.
fn dated(start: f64, unit: i32, step: f64, count: f64, date1904: bool) -> Option<f64> {
    let months = match unit {
        3 => 1.0,
        4 => 12.0,
        2 => return weekdays(start, (step * count) as i64),
        _ => return Some(start + step * count),
    };
    let from = date_parts(start, date1904, 0)?;
    let month = from.year * 12 + i64::from(from.month) - 1 + (months * step * count) as i64;
    let (year, month) = (month.div_euclid(12), month.rem_euclid(12) as u32 + 1);
    if !(1900..=9999).contains(&year) {
        return None;
    }
    let first = serial_from_date(year, month, 1, date1904);
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let days = serial_from_date(next_year, next_month, 1, date1904) - first;
    Some(first + f64::from(from.day).min(days) - 1.0 + start.fract())
}

fn weekdays(start: f64, count: i64) -> Option<f64> {
    // Five working days are a week, so only the rest is counted one by one.
    let mut day = start + (count / 5 * 7) as f64;
    let mut rest = count % 5;
    while rest != 0 {
        let one = f64::from(rest.signum() as i32);
        day += one;
        // Serial 1 counts as a Sunday.
        if !matches!((day.floor() as i64 + 6).rem_euclid(7), 0 | 6) {
            rest -= rest.signum();
        }
    }
    (day >= 0.0).then_some(day)
}

/// Looks for the value where a function is zero: first along its slope, and then by halving
/// between two values where it has different signs.
fn seek(start: f64, mut at: impl FnMut(f64) -> Res<Option<f64>>) -> Res<Option<f64>> {
    let (mut a, Some(mut fa)) = (start, at(start)?) else {
        return Ok(None);
    };
    if fa.abs() < CLOSE / 1000.0 {
        return Ok(Some(a));
    }
    let mut b = if a == 0.0 { 0.01 } else { a * 1.01 };
    // The best value so far, and the last two with different signs.
    let mut best = (fa.abs(), a);
    let mut sides: Option<((f64, f64), f64)> = None;
    for _ in 0..MAX_TRIES {
        let Some(fb) = at(b)? else {
            // The function has no value there, so it goes back halfway.
            b = f64::midpoint(a, b);
            continue;
        };
        if fb.abs() < best.0 {
            best = (fb.abs(), b);
        }
        if fb.abs() < CLOSE / 1000.0 {
            break;
        }
        if let Some((side, other)) = &mut sides {
            if side.1.signum() == fb.signum() {
                *side = (b, fb);
            } else {
                *other = b;
            }
        } else if fa.signum() != fb.signum() {
            sides = Some(((a, fa), b));
        }
        let next = b - fb * (b - a) / (fb - fa);
        (a, fa) = (b, fb);
        b = match sides {
            Some((side, other)) => {
                let (low, high) = (side.0.min(other), side.0.max(other));
                if next.is_finite() && next > low && next < high {
                    next
                } else {
                    f64::midpoint(low, high)
                }
            }
            None if next.is_finite() => next,
            None => b * 2.0 + 1.0,
        };
    }
    if best.0 >= CLOSE {
        return Ok(None);
    }
    // The last digits are noise, as in 200.000000000001.
    let neat = format!("{:.10e}", best.1).parse().unwrap_or(best.1);
    let is_close = at(neat)?.is_some_and(|d| d.abs() < CLOSE / 1000.0);
    Ok(Some(if is_close { neat } else { best.1 }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_goal_is_found_along_a_slope_and_between_two_sides() {
        let find = |start: f64, f: fn(f64) -> f64| {
            seek(start, |x| Ok(Some(f(x)).filter(|v| v.is_finite()))).unwrap()
        };
        assert!((find(0.0, |x| x * 3.0 - 12.0).unwrap() - 4.0).abs() < 1e-6);
        assert!((find(1.0, |x| x * x * x - 27.0).unwrap() - 3.0).abs() < 1e-3);
        assert!((find(5.0, |x| x.ln() - 1.0).unwrap() - std::f64::consts::E).abs() < 1e-2);
        assert_eq!(find(1.0, |x| x * x + 1.0), None);
    }

    #[test]
    fn dates_go_on_by_months_and_working_days() {
        let day = |y, m, d| serial_from_date(y, m, d, false);
        assert_eq!(
            dated(day(2024, 1, 31), 3, 1.0, 1.0, false),
            Some(day(2024, 2, 29))
        );
        assert_eq!(
            dated(day(2024, 2, 29), 4, 1.0, 1.0, false),
            Some(day(2025, 2, 28))
        );
        // From a Friday to the Tuesday after the next weekend.
        assert_eq!(
            dated(day(2024, 5, 17), 2, 1.0, 2.0, false),
            Some(day(2024, 5, 21))
        );
        assert_eq!(
            dated(day(2024, 5, 17), 1, 7.0, 2.0, false),
            Some(day(2024, 5, 31))
        );
    }
}
