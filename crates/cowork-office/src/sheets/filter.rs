//! What the columns of a filter show.

use std::collections::HashSet;

use super::formula::{Criteria, now_serial};
use super::model::{Cell, CellFill, Rgb, Style, Value, Workbook};
use super::numfmt::{DateParts, date_parts, serial_from_date};
use super::styles::StyleSheet;
use super::xml::Element;

/// Values that a column may list, as many as Excel allows.
pub const MAX_VALUES: usize = 10_000;

/// Which cells of a column a filter shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Rule {
    Values {
        /// As the cells show them.
        values: Vec<String>,
        /// Dates such as 2024, 2024-05, or 2024-05-17 9:30, which stand for all in that time.
        dates: Vec<Vec<u32>>,
        has_blanks: bool,
    },
    /// One or two conditions such as ">=10" or "North*".
    Conditions(Vec<String>, bool),
    Top {
        count: u32,
        is_top: bool,
        is_percent: bool,
    },
    /// None is for cells without a fill.
    Fill(Option<Rgb>),
    /// None is for text in the usual color.
    FontColor(Option<Rgb>),
    Period(Period),
    Average {
        is_above: bool,
    },
    /// Something that is not understood. It stays in the file, and shows all rows.
    Other,
}

/// A span of time that moves with today, or a part of every year.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    /// Days from today.
    Day(i8),
    /// Weeks, months, quarters, and years from the present one.
    Week(i8),
    Month(i8),
    Quarter(i8),
    Year(i8),
    YearToDate,
    /// From 1 to 4, of any year.
    EveryQuarter(u8),
    /// From 1 to 12, of any year.
    EveryMonth(u8),
}

/// The number in Excel, the name in the file, and the name in operations.
pub const PERIODS: [(Period, i32, &str, &str); 32] = [
    (Period::Day(0), 1, "today", "today"),
    (Period::Day(-1), 2, "yesterday", "yesterday"),
    (Period::Day(1), 3, "tomorrow", "tomorrow"),
    (Period::Week(0), 4, "thisWeek", "this_week"),
    (Period::Week(-1), 5, "lastWeek", "last_week"),
    (Period::Week(1), 6, "nextWeek", "next_week"),
    (Period::Month(0), 7, "thisMonth", "this_month"),
    (Period::Month(-1), 8, "lastMonth", "last_month"),
    (Period::Month(1), 9, "nextMonth", "next_month"),
    (Period::Quarter(0), 10, "thisQuarter", "this_quarter"),
    (Period::Quarter(-1), 11, "lastQuarter", "last_quarter"),
    (Period::Quarter(1), 12, "nextQuarter", "next_quarter"),
    (Period::Year(0), 13, "thisYear", "this_year"),
    (Period::Year(-1), 14, "lastYear", "last_year"),
    (Period::Year(1), 15, "nextYear", "next_year"),
    (Period::YearToDate, 16, "yearToDate", "year_to_date"),
    (Period::EveryQuarter(1), 17, "Q1", "quarter_1"),
    (Period::EveryQuarter(2), 18, "Q2", "quarter_2"),
    (Period::EveryQuarter(3), 19, "Q3", "quarter_3"),
    (Period::EveryQuarter(4), 20, "Q4", "quarter_4"),
    (Period::EveryMonth(1), 21, "M1", "january"),
    (Period::EveryMonth(2), 22, "M2", "february"),
    (Period::EveryMonth(3), 23, "M3", "march"),
    (Period::EveryMonth(4), 24, "M4", "april"),
    (Period::EveryMonth(5), 25, "M5", "may"),
    (Period::EveryMonth(6), 26, "M6", "june"),
    (Period::EveryMonth(7), 27, "M7", "july"),
    (Period::EveryMonth(8), 28, "M8", "august"),
    (Period::EveryMonth(9), 29, "M9", "september"),
    (Period::EveryMonth(10), 30, "M10", "october"),
    (Period::EveryMonth(11), 31, "M11", "november"),
    (Period::EveryMonth(12), 32, "M12", "december"),
];

impl Period {
    /// The first day, and the day after the last one. None for parts of every year.
    pub fn days(self, today: f64, date1904: bool) -> Option<(f64, f64)> {
        let today = today.floor();
        let now = date_parts(today, date1904, 0)?;
        // Counted from the year 0, so months next to each other are one apart.
        let month = now.year * 12 + i64::from(now.month) - 1;
        let months = |size: i64, by: i8| {
            let first = (month.div_euclid(size) + i64::from(by)) * size;
            let start = |m: i64| {
                let (year, month) = (m.div_euclid(12), m.rem_euclid(12) as u32 + 1);
                serial_from_date(year, month, 1, date1904)
            };
            Some((start(first), start(first + size)))
        };
        match self {
            Self::Day(by) => Some((today + f64::from(by), today + f64::from(by) + 1.0)),
            Self::Week(by) => {
                let sunday = today - f64::from(now.weekday) + 7.0 * f64::from(by);
                Some((sunday, sunday + 7.0))
            }
            Self::Month(by) => months(1, by),
            Self::Quarter(by) => months(3, by),
            Self::Year(by) => months(12, by),
            Self::YearToDate => Some((months(12, 0)?.0, today + 1.0)),
            Self::EveryQuarter(_) | Self::EveryMonth(_) => None,
        }
    }

    fn contains(self, serial: f64, today: f64, date1904: bool) -> bool {
        let month = || date_parts(serial, date1904, 0).map(|d| d.month as u8);
        match self {
            Self::EveryQuarter(n) => month().is_some_and(|m| m.div_ceil(3) == n),
            Self::EveryMonth(n) => month() == Some(n),
            _ => {
                let days = self.days(today, date1904);
                days.is_some_and(|(first, end)| (first..end).contains(&serial))
            }
        }
    }
}

/// The parts of a date in the order in which a filter names them.
const PARTS: [&str; 6] = ["year", "month", "day", "hour", "minute", "second"];

fn parts_of(date: &DateParts) -> [u32; 6] {
    let year = u32::try_from(date.year).unwrap_or(0);
    [
        year,
        date.month,
        date.day,
        date.hour,
        date.minute,
        date.second,
    ]
}

/// Reads a date that may end early, such as 2024-05.
pub fn read_date(text: &str) -> Option<Vec<u32>> {
    let parts = text
        .trim()
        .split(['-', ' ', 'T', ':'])
        .filter(|p| !p.is_empty());
    let parts: Option<Vec<u32>> = parts.take(7).map(|p| p.parse().ok()).collect();
    let parts = parts.filter(|p| (1..=6).contains(&p.len()) && (1900..=9999).contains(&p[0]))?;
    let limits = [9999, 12, 31, 23, 59, 59];
    parts
        .iter()
        .zip(limits)
        .all(|(p, l)| *p <= l)
        .then_some(parts)
}

const OPERATORS: [(&str, &str); 6] = [
    ("<>", "notEqual"),
    (">=", "greaterThanOrEqual"),
    ("<=", "lessThanOrEqual"),
    (">", "greaterThan"),
    ("<", "lessThan"),
    ("=", "equal"),
];

impl Rule {
    /// Reads what a file says about a column.
    fn read(e: &Element, styles: &StyleSheet) -> Self {
        let Some(own) = e.elements().next() else {
            return Self::Other;
        };
        match own.local() {
            "filters" => {
                let date = |item: &Element| {
                    let own = PARTS.iter().map_while(|p| item.index(p));
                    let parts: Vec<u32> = own.map(|p| p.min(9999) as u32).collect();
                    (!parts.is_empty()).then_some(parts)
                };
                Self::Values {
                    values: own
                        .all("filter")
                        .take(MAX_VALUES)
                        .filter_map(|f| f.attr("val"))
                        .collect(),
                    dates: own
                        .all("dateGroupItem")
                        .take(MAX_VALUES)
                        .filter_map(date)
                        .collect(),
                    has_blanks: own.flag("blank", false),
                }
            }
            "customFilters" => {
                let condition = |f: &Element| {
                    let kind = f.attr("operator").unwrap_or_else(|| "equal".into());
                    let sign = OPERATORS.iter().find(|o| o.1 == kind)?.0;
                    let value = f.attr("val").unwrap_or_default();
                    // The file writes a space for cells without content.
                    Some(format!("{sign}{}", if value == " " { "" } else { &value }))
                };
                let conditions = own
                    .all("customFilter")
                    .take(2)
                    .filter_map(condition)
                    .collect();
                Self::Conditions(conditions, !own.flag("and", false))
            }
            "top10" => Self::Top {
                count: own.number("val").unwrap_or(10.0).clamp(1.0, 1e6) as u32,
                is_top: own.flag("top", true),
                is_percent: own.flag("percent", false),
            },
            "colorFilter" => {
                let is_fill = own.flag("cellColor", true);
                let color = own
                    .index("dxfId")
                    .and_then(|id| styles.filter_color(id, is_fill));
                if is_fill {
                    Self::Fill(color)
                } else {
                    Self::FontColor(color)
                }
            }
            "dynamicFilter" => {
                let kind = own.attr("type").unwrap_or_default();
                match kind.as_str() {
                    "aboveAverage" => Self::Average { is_above: true },
                    "belowAverage" => Self::Average { is_above: false },
                    kind => PERIODS
                        .iter()
                        .find(|p| p.2 == kind)
                        .map_or(Self::Other, |p| Self::Period(p.0)),
                }
            }
            _ => Self::Other,
        }
    }

    /// Writes what a file says about a column. None for a rule that only the file knows.
    pub fn write(&self, prefix: &str, styles: &mut StyleSheet, date1904: bool) -> Option<Element> {
        let new = |name: &str| Element::new(format!("{prefix}{name}"));
        Some(match self {
            Self::Values {
                values,
                dates,
                has_blanks,
            } => {
                let mut list = new("filters");
                if *has_blanks {
                    list.set_attr("blank", "1");
                }
                for value in values {
                    list.push(new("filter").with("val", value));
                }
                for date in dates {
                    let mut item = new("dateGroupItem");
                    for (name, part) in PARTS.iter().zip(date) {
                        item.set_attr(name, &part.to_string());
                    }
                    item.set_attr("dateTimeGrouping", PARTS[date.len().clamp(1, 6) - 1]);
                    list.push(item);
                }
                list
            }
            Self::Conditions(conditions, is_any) => {
                let mut list = new("customFilters");
                if !is_any {
                    list.set_attr("and", "1");
                }
                for condition in conditions {
                    let (sign, name) = OPERATORS
                        .into_iter()
                        .find(|o| condition.starts_with(o.0))
                        .unwrap_or(("", "equal"));
                    let mut item = new("customFilter");
                    if name != "equal" {
                        item.set_attr("operator", name);
                    }
                    let value = &condition[sign.len()..];
                    list.push(item.with("val", if value.is_empty() { " " } else { value }));
                }
                list
            }
            Self::Top {
                count,
                is_top,
                is_percent,
            } => {
                let mut top = new("top10");
                for (name, value, usual) in
                    [("top", *is_top, true), ("percent", *is_percent, false)]
                {
                    if value != usual {
                        top.set_attr(name, if value { "1" } else { "0" });
                    }
                }
                top.with("val", count)
            }
            Self::Fill(color) => {
                let id = styles.add_filter_color(*color, true);
                new("colorFilter").with("dxfId", id)
            }
            Self::FontColor(color) => {
                let id = styles.add_filter_color(*color, false);
                new("colorFilter").with("dxfId", id).with("cellColor", "0")
            }
            Self::Period(period) => {
                let name = PERIODS.iter().find(|p| p.0 == *period)?.2;
                let mut dynamic = new("dynamicFilter").with("type", name);
                if let Some((first, end)) = period.days(now_serial(date1904), date1904) {
                    dynamic.set_attr("val", &first.to_string());
                    dynamic.set_attr("maxVal", &end.to_string());
                }
                dynamic
            }
            Self::Average { is_above } => {
                let name = if *is_above {
                    "aboveAverage"
                } else {
                    "belowAverage"
                };
                new("dynamicFilter").with("type", name)
            }
            Self::Other => return None,
        })
    }

    /// Prepares the rule for the cells of a column.
    pub fn test<'a>(&self, book: &Workbook, cells: impl Iterator<Item = &'a Cell>) -> Test {
        let mut numbers: Vec<f64> = match self {
            Self::Top { .. } | Self::Average { .. } => {
                cells.filter_map(|c| c.value.as_number()).collect()
            }
            _ => Vec::new(),
        };
        match self {
            Self::Values {
                values,
                dates,
                has_blanks,
            } => Test::Values {
                values: values.iter().map(|v| v.to_lowercase()).collect(),
                dates: dates.iter().cloned().collect(),
                has_blanks: *has_blanks,
            },
            Self::Conditions(conditions, is_any) => {
                let criteria = conditions
                    .iter()
                    .map(|c| (Criteria::new(&Value::text(c)), c == "<>"));
                Test::Conditions(criteria.collect(), *is_any)
            }
            Self::Top {
                count,
                is_top,
                is_percent,
            } => {
                numbers.sort_by(f64::total_cmp);
                if *is_top {
                    numbers.reverse();
                }
                let count = *count as usize;
                let count = if *is_percent {
                    (numbers.len() * count / 100).max(1)
                } else {
                    count
                };
                let edge = numbers.get(count.min(numbers.len()).wrapping_sub(1));
                match edge {
                    Some(edge) if *is_top => Test::Between(*edge, f64::MAX),
                    Some(edge) => Test::Between(f64::MIN, *edge),
                    None => Test::None,
                }
            }
            Self::Average { is_above } => {
                let average = numbers.iter().sum::<f64>() / numbers.len() as f64;
                match (numbers.is_empty(), is_above) {
                    (true, _) => Test::None,
                    (_, true) => Test::Between(average.next_up(), f64::MAX),
                    (_, false) => Test::Between(f64::MIN, average.next_down()),
                }
            }
            Self::Fill(color) => Test::Fill(*color),
            Self::FontColor(color) => Test::FontColor(*color),
            Self::Period(period) => Test::Period(*period, now_serial(book.date1904)),
            Self::Other => Test::All,
        }
    }
}

/// A rule that is ready to look at cells.
pub enum Test {
    All,
    None,
    Values {
        values: HashSet<String>,
        dates: HashSet<Vec<u32>>,
        has_blanks: bool,
    },
    /// With whether a condition is only for cells with content.
    Conditions(Vec<(Criteria, bool)>, bool),
    Between(f64, f64),
    Fill(Option<Rgb>),
    FontColor(Option<Rgb>),
    Period(Period, f64),
}

impl Test {
    pub fn accepts(&self, book: &Workbook, cell: Option<&Cell>) -> bool {
        let number = || cell.and_then(|c| c.value.as_number());
        let style = || cell.map(|c| book.style(c.style));
        match self {
            Self::All => true,
            Self::None => false,
            Self::Values {
                values,
                dates,
                has_blanks,
            } => {
                let shown = cell.map(|c| book.shown(c).text).unwrap_or_default();
                if shown.trim().is_empty() {
                    return *has_blanks;
                }
                if values.contains(&shown.trim().to_lowercase()) {
                    return true;
                }
                let is_date = style().is_some_and(|s| is_date(s));
                let date = number().filter(|_| !dates.is_empty() && is_date);
                date.and_then(|n| date_parts(n, book.date1904, 0))
                    .is_some_and(|date| {
                        let parts = parts_of(&date);
                        (1..=6).any(|len| dates.contains(&parts[..len]))
                    })
            }
            Self::Conditions(conditions, is_any) => {
                let empty = Value::Empty;
                let value = cell.map_or(&empty, |c| &c.value);
                let mut found = conditions.iter().map(|(condition, needs_content)| {
                    let is_blank = matches!(value, Value::Text(t) if t.is_empty());
                    condition.matches(value) && !(*needs_content && is_blank)
                });
                if *is_any {
                    found.any(|f| f)
                } else {
                    found.all(|f| f)
                }
            }
            Self::Between(low, high) => number().is_some_and(|n| (*low..=*high).contains(&n)),
            Self::Fill(color) => {
                let fill = style()
                    .and_then(|s| s.fill.as_ref())
                    .and_then(CellFill::color);
                fill == *color
            }
            Self::FontColor(color) => {
                let own = style().and_then(|s| s.font.color);
                own.unwrap_or_default() == color.unwrap_or_default()
            }
            Self::Period(period, today) => {
                number().is_some_and(|n| period.contains(n, *today, book.date1904))
            }
        }
    }
}

fn is_date(style: &Style) -> bool {
    super::numfmt::NumberFormat::parse(&style.number_format).is_date()
}

/// The columns of an autoFilter element that have a rule, counted from its first column.
pub fn read_columns(filter: &Element, styles: &StyleSheet) -> Vec<(u32, Rule)> {
    let columns = filter
        .all("filterColumn")
        .take(super::model::MAX_COLS as usize);
    let read = |e: &Element| {
        // A column can be listed only because its button is hidden.
        e.elements().next()?;
        Some((e.index("colId")? as u32, Rule::read(e, styles)))
    };
    columns.filter_map(read).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: i64, month: u32, day: u32) -> f64 {
        serial_from_date(year, month, day, false)
    }

    #[test]
    fn periods_have_their_first_and_last_days() {
        // A Wednesday.
        let today = day(2025, 1, 1) + 0.6;
        for (period, first, end) in [
            (Period::Day(-1), day(2024, 12, 31), day(2025, 1, 1)),
            (Period::Week(0), day(2024, 12, 29), day(2025, 1, 5)),
            (Period::Month(-1), day(2024, 12, 1), day(2025, 1, 1)),
            (Period::Quarter(-1), day(2024, 10, 1), day(2025, 1, 1)),
            (Period::Year(1), day(2026, 1, 1), day(2027, 1, 1)),
            (Period::YearToDate, day(2025, 1, 1), day(2025, 1, 2)),
        ] {
            assert_eq!(period.days(today, false), Some((first, end)), "{period:?}");
        }
        assert!(Period::EveryQuarter(2).contains(day(1999, 6, 30), today, false));
        assert!(!Period::EveryMonth(5).contains(day(1999, 6, 30), today, false));
    }

    #[test]
    fn dates_of_a_filter_can_end_early() {
        assert_eq!(read_date("2024"), Some(vec![2024]));
        assert_eq!(read_date("2024-05-17 9:30"), Some(vec![2024, 5, 17, 9, 30]));
        assert_eq!(read_date("2024-13"), None);
        assert_eq!(read_date("May"), None);
    }
}
