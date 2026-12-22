//! Filters by name, date, value, and rank: how the file stores them, how they are asked for, and
//! which items they keep.

use serde::{Deserialize, Serialize};

use super::change::Label;
use super::{Axis, Compare, Filter, FilterKind, Pivot};
use crate::sheets::edit::format_number;
use crate::sheets::input::parse_date_time;
use crate::sheets::model::Value;
use crate::sheets::numfmt::{date_parts, format_value, serial_from_date};
use crate::sheets::read_cells::unescape_text;
use crate::sheets::sheet_xml::escape_text;
use crate::sheets::xml::Element;

const NEWEST: &str = "http://schemas.microsoft.com/office/spreadsheetml/2010/11/main";
/// The extension that says that a filter by date looks at whole days.
const DAY_EXTENSION: &str = "{0605FD5F-26C8-4aeb-8148-2DB25E43C511}";

/// A span of time that moves with today, or a part of every year.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    Yesterday,
    Today,
    Tomorrow,
    LastWeek,
    ThisWeek,
    NextWeek,
    LastMonth,
    ThisMonth,
    NextMonth,
    LastQuarter,
    ThisQuarter,
    NextQuarter,
    LastYear,
    ThisYear,
    NextYear,
    YearToDate,
    /// A quarter of any year, from 1 to 4.
    Quarter(u8),
    /// A month of any year, from 1 to 12.
    Month(u8),
}

impl Period {
    /// The name in the file, the name in operations, and the name for people.
    pub const NAMES: [(Self, &'static str, &'static str, &'static str); 32] = [
        (Self::Yesterday, "yesterday", "yesterday", "yesterday"),
        (Self::Today, "today", "today", "today"),
        (Self::Tomorrow, "tomorrow", "tomorrow", "tomorrow"),
        (Self::LastWeek, "lastWeek", "last_week", "last week"),
        (Self::ThisWeek, "thisWeek", "this_week", "this week"),
        (Self::NextWeek, "nextWeek", "next_week", "next week"),
        (Self::LastMonth, "lastMonth", "last_month", "last month"),
        (Self::ThisMonth, "thisMonth", "this_month", "this month"),
        (Self::NextMonth, "nextMonth", "next_month", "next month"),
        (
            Self::LastQuarter,
            "lastQuarter",
            "last_quarter",
            "last quarter",
        ),
        (
            Self::ThisQuarter,
            "thisQuarter",
            "this_quarter",
            "this quarter",
        ),
        (
            Self::NextQuarter,
            "nextQuarter",
            "next_quarter",
            "next quarter",
        ),
        (Self::LastYear, "lastYear", "last_year", "last year"),
        (Self::ThisYear, "thisYear", "this_year", "this year"),
        (Self::NextYear, "nextYear", "next_year", "next year"),
        (
            Self::YearToDate,
            "yearToDate",
            "year_to_date",
            "this year until today",
        ),
        (Self::Quarter(1), "Q1", "quarter_1", "the first quarter"),
        (Self::Quarter(2), "Q2", "quarter_2", "the second quarter"),
        (Self::Quarter(3), "Q3", "quarter_3", "the third quarter"),
        (Self::Quarter(4), "Q4", "quarter_4", "the fourth quarter"),
        (Self::Month(1), "M1", "january", "January"),
        (Self::Month(2), "M2", "february", "February"),
        (Self::Month(3), "M3", "march", "March"),
        (Self::Month(4), "M4", "april", "April"),
        (Self::Month(5), "M5", "may", "May"),
        (Self::Month(6), "M6", "june", "June"),
        (Self::Month(7), "M7", "july", "July"),
        (Self::Month(8), "M8", "august", "August"),
        (Self::Month(9), "M9", "september", "September"),
        (Self::Month(10), "M10", "october", "October"),
        (Self::Month(11), "M11", "november", "November"),
        (Self::Month(12), "M12", "december", "December"),
    ];

    pub fn all() -> impl Iterator<Item = Self> {
        Self::NAMES.iter().map(|n| n.0)
    }

    fn row(self) -> &'static (Self, &'static str, &'static str, &'static str) {
        let own = Self::NAMES.iter().find(|n| n.0 == self);
        own.unwrap_or(&Self::NAMES[1])
    }

    pub fn file_name(self) -> &'static str {
        self.row().1
    }

    pub fn op_name(self) -> &'static str {
        self.row().2
    }

    pub fn words(self) -> &'static str {
        self.row().3
    }

    /// The first day, and the day after the last one. None for parts of every year.
    pub fn days(self, today: f64, date1904: bool) -> Option<(f64, f64)> {
        let today = today.floor();
        let now = date_parts(today, date1904, 0)?;
        // Counts months from the year 0, so that neighbors are one apart.
        let month_start = |month: i64| {
            let (year, month) = (month.div_euclid(12), month.rem_euclid(12) as u32 + 1);
            serial_from_date(year, month, 1, date1904)
        };
        let month = now.year * 12 + i64::from(now.month) - 1;
        let days = |from: f64, count: f64| Some((today + from, today + from + count));
        let months = |size: i64, by: i64| {
            let first = month.div_euclid(size) * size + by * size;
            Some((month_start(first), month_start(first + size)))
        };
        let sunday = -f64::from(now.weekday);
        match self {
            Self::Yesterday => days(-1.0, 1.0),
            Self::Today => days(0.0, 1.0),
            Self::Tomorrow => days(1.0, 1.0),
            Self::LastWeek => days(sunday - 7.0, 7.0),
            Self::ThisWeek => days(sunday, 7.0),
            Self::NextWeek => days(sunday + 7.0, 7.0),
            Self::LastMonth => months(1, -1),
            Self::ThisMonth => months(1, 0),
            Self::NextMonth => months(1, 1),
            Self::LastQuarter => months(3, -1),
            Self::ThisQuarter => months(3, 0),
            Self::NextQuarter => months(3, 1),
            Self::LastYear => months(12, -1),
            Self::ThisYear => months(12, 0),
            Self::NextYear => months(12, 1),
            Self::YearToDate => Some((months(12, 0)?.0, today + 1.0)),
            Self::Quarter(_) | Self::Month(_) => None,
        }
    }

    pub fn contains(self, serial: f64, today: f64, date1904: bool) -> bool {
        let part = |of: fn(u32) -> u32, wanted: u8| {
            let own = date_parts(serial, date1904, 0);
            own.is_some_and(|d| of(d.month) == u32::from(wanted))
        };
        match self {
            Self::Quarter(n) => part(|month| (month - 1) / 3 + 1, n),
            Self::Month(n) => part(|month| month, n),
            _ => {
                let days = self.days(today, date1904);
                days.is_some_and(|(first, end)| serial >= first && serial < end)
            }
        }
    }
}

impl FilterKind {
    /// Whether it compares a value, which has to be in the pivot table.
    pub fn needs_value(&self) -> bool {
        !self.is_by_date() && !matches!(self, Self::Name(..))
    }

    pub fn is_by_date(&self) -> bool {
        matches!(self, Self::Date { .. } | Self::Period(_))
    }

    /// Whether a filter by date lets a value through. None for other filters.
    pub fn keeps_date(&self, date: Option<f64>, today: f64, date1904: bool) -> Option<bool> {
        match self {
            Self::Date {
                compare,
                first,
                second,
                whole_days,
            } => {
                let round = |v: f64| if *whole_days { v.floor() } else { v };
                let fits = |v: f64| compare.fits(&round(v), &round(*first), &round(*second));
                Some(date.is_some_and(fits))
            }
            Self::Period(period) => Some(date.is_some_and(|v| period.contains(v, today, date1904))),
            _ => None,
        }
    }
}

impl Compare {
    /// The name in the file after "caption" or "value", after "date", in operations, and for people.
    const NAMES: [(Self, &'static str, &'static str, &'static str, &'static str); 14] = [
        (Self::Equal, "Equal", "Equal", "=", "is"),
        (Self::NotEqual, "NotEqual", "NotEqual", "<>", "is not"),
        (
            Self::Greater,
            "GreaterThan",
            "NewerThan",
            ">",
            "is greater than",
        ),
        (
            Self::GreaterOrEqual,
            "GreaterThanOrEqual",
            "NewerThanOrEqual",
            ">=",
            "is at least",
        ),
        (Self::Less, "LessThan", "OlderThan", "<", "is less than"),
        (
            Self::LessOrEqual,
            "LessThanOrEqual",
            "OlderThanOrEqual",
            "<=",
            "is at most",
        ),
        (Self::Between, "Between", "Between", "between", "is between"),
        (
            Self::NotBetween,
            "NotBetween",
            "NotBetween",
            "not_between",
            "is not between",
        ),
        (
            Self::BeginsWith,
            "BeginsWith",
            "",
            "begins_with",
            "begins with",
        ),
        (
            Self::NotBeginsWith,
            "NotBeginsWith",
            "",
            "not_begins_with",
            "does not begin with",
        ),
        (Self::EndsWith, "EndsWith", "", "ends_with", "ends with"),
        (
            Self::NotEndsWith,
            "NotEndsWith",
            "",
            "not_ends_with",
            "does not end with",
        ),
        (Self::Contains, "Contains", "", "contains", "contains"),
        (
            Self::NotContains,
            "NotContains",
            "",
            "not_contains",
            "does not contain",
        ),
    ];

    fn row(self) -> &'static (Self, &'static str, &'static str, &'static str, &'static str) {
        let own = Self::NAMES.iter().find(|n| n.0 == self);
        own.unwrap_or(&Self::NAMES[0])
    }

    pub fn op_name(self) -> &'static str {
        self.row().3
    }

    pub fn words(self) -> &'static str {
        self.row().4
    }

    pub fn all() -> impl Iterator<Item = Self> {
        Self::NAMES.iter().map(|n| n.0)
    }

    /// Whether it needs a second value.
    pub fn is_range(self) -> bool {
        matches!(self, Self::Between | Self::NotBetween)
    }

    /// Whether it looks at the letters of a name.
    pub fn is_about_text(self) -> bool {
        self.row().2.is_empty()
    }

    pub fn fits<T: PartialOrd + ?Sized>(self, value: &T, first: &T, second: &T) -> bool {
        match self {
            Self::Equal => value == first,
            Self::NotEqual => value != first,
            Self::Greater => value > first,
            Self::GreaterOrEqual => value >= first,
            Self::Less => value < first,
            Self::LessOrEqual => value <= first,
            Self::Between => value >= first && value <= second,
            Self::NotBetween => value < first || value > second,
            _ => true,
        }
    }
}

/// Reads a filter. None for one that is not understood here.
pub fn read(e: &Element, fields: usize, data: usize) -> Option<Filter> {
    let field = e.index("fld").filter(|f| *f < fields)?;
    let name = e.attr("type")?;
    let column = e.path(&["autoFilter", "filterColumn"]);
    let measure = e.index("iMeasureFld").unwrap_or(0);
    let named = |own: &str, is_date: bool| {
        let same = |n: &&(Compare, &str, &str, _, _)| if is_date { n.2 == own } else { n.1 == own };
        Compare::NAMES.iter().find(same).map(|n| n.0)
    };
    // The numbers a filter compares with. A list stands for one that has to be equal.
    let numbers = || -> Option<(f64, f64)> {
        let column = column?;
        let list = column.child("customFilters").or(column.child("filters"))?;
        let mut values = list.elements().map(|v| v.number("val"));
        let first = values.next()??;
        Some((first, values.next().flatten().unwrap_or(first)))
    };
    let kind = if let Some(own) = name.strip_prefix("caption") {
        FilterKind::Name(
            named(own, false)?,
            unescape_text(e.attr("stringValue1")?),
            unescape_text(e.attr("stringValue2").unwrap_or_default()),
        )
    } else if let Some(own) = name.strip_prefix("value") {
        let (first, second) = numbers()?;
        FilterKind::Value(named(own, false)?, first, second)
    } else if let Some(own) = name.strip_prefix("date") {
        let (first, second) = numbers()?;
        let ext = e.child("extLst").into_iter().flat_map(|l| l.all("ext"));
        let mut settings = ext.filter_map(|x| x.child("pivotFilter"));
        FilterKind::Date {
            compare: named(own, true)?,
            first,
            second,
            whole_days: settings.any(|s| s.flag("useWholeDay", false)),
        }
    } else if let Some(period) = Period::NAMES.iter().find(|n| n.1 == name) {
        FilterKind::Period(period.0)
    } else {
        let rank = column?.child("top10")?;
        let (value, top) = (rank.number("val")?, rank.flag("top", true));
        match name.as_str() {
            "count" => FilterKind::Top { count: value, top },
            "percent" => FilterKind::TopPercent {
                percent: value,
                top,
            },
            "sum" => FilterKind::TopSum { sum: value, top },
            _ => return None,
        }
    };
    if kind.needs_value() && measure >= data {
        return None;
    }
    Some(Filter {
        field,
        kind,
        measure,
    })
}

/// Text in a pattern where * and ? stand for others.
fn escape_pattern(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '*' | '?' | '~') {
            out.push('~');
        }
        out.push(c);
    }
    out
}

/// The conditions of a comparison, as the filters of cells store them.
fn conditions(prefix: &str, compare: Compare, first: &str, second: &str) -> Element {
    let element = |name: &str| Element::new(format!("{prefix}{name}"));
    let one = |operator: &str, value: String| {
        let mut e = element("customFilter");
        if operator != "equal" {
            e.set_attr("operator", operator);
        }
        e.set_attr("val", &value);
        e
    };
    let plain = |operator: &str| vec![one(operator, first.to_owned())];
    let pattern = |operator: &str, before: &str, after: &str| {
        vec![one(
            operator,
            format!("{before}{}{after}", escape_pattern(first)),
        )]
    };
    let list = match compare {
        Compare::Equal => plain("equal"),
        Compare::NotEqual => plain("notEqual"),
        Compare::Greater => plain("greaterThan"),
        Compare::GreaterOrEqual => plain("greaterThanOrEqual"),
        Compare::Less => plain("lessThan"),
        Compare::LessOrEqual => plain("lessThanOrEqual"),
        Compare::Between => vec![
            one("greaterThanOrEqual", first.to_owned()),
            one("lessThanOrEqual", second.to_owned()),
        ],
        Compare::NotBetween => vec![
            one("lessThan", first.to_owned()),
            one("greaterThan", second.to_owned()),
        ],
        Compare::BeginsWith => pattern("equal", "", "*"),
        Compare::NotBeginsWith => pattern("notEqual", "", "*"),
        Compare::EndsWith => pattern("equal", "*", ""),
        Compare::NotEndsWith => pattern("notEqual", "*", ""),
        Compare::Contains => pattern("equal", "*", "*"),
        Compare::NotContains => pattern("notEqual", "*", "*"),
    };
    let mut out = element("customFilters");
    if compare == Compare::Between {
        out.set_attr("and", "1");
    }
    for e in list {
        out.push(e);
    }
    out
}

/// A new filter for the file. `id` tells it from the others of the pivot table.
pub fn write(prefix: &str, filter: &Filter, id: usize, today: f64, date1904: bool) -> Element {
    let element = |name: &str| Element::new(format!("{prefix}{name}"));
    let mut e = element("filter").with("fld", filter.field);
    let number = |v: f64| format_number(v);
    let rank = |value: f64, top: bool, is_percent: bool| {
        let mut e = element("top10");
        if !top {
            e.set_attr("top", "0");
        }
        if is_percent {
            e.set_attr("percent", "1");
        }
        e.with("val", number(value))
            .with("filterVal", number(value))
    };
    let mut whole_days = false;
    let (name, inner) = match &filter.kind {
        FilterKind::Name(compare, first, second) => {
            e.set_attr("stringValue1", &escape_text(first));
            if compare.is_range() {
                e.set_attr("stringValue2", &escape_text(second));
            }
            (
                format!("caption{}", compare.row().1),
                conditions(prefix, *compare, &escape_text(first), &escape_text(second)),
            )
        }
        FilterKind::Value(compare, first, second) => (
            format!("value{}", compare.row().1),
            conditions(prefix, *compare, &number(*first), &number(*second)),
        ),
        FilterKind::Date {
            compare,
            first,
            second,
            whole_days: is_whole,
        } => {
            whole_days = *is_whole;
            (
                format!("date{}", compare.row().2),
                conditions(prefix, *compare, &number(*first), &number(*second)),
            )
        }
        FilterKind::Period(period) => {
            let mut e = element("dynamicFilter").with("type", period.row().1);
            if let Some((first, end)) = period.days(today, date1904) {
                e.set_attr("val", &number(first));
                e.set_attr("maxVal", &number(end));
            }
            (period.row().1.to_owned(), e)
        }
        FilterKind::Top { count, top } => ("count".into(), rank(*count, *top, false)),
        FilterKind::TopPercent { percent, top } => ("percent".into(), rank(*percent, *top, true)),
        FilterKind::TopSum { sum, top } => ("sum".into(), rank(*sum, *top, false)),
    };
    e.set_attr("type", &name);
    e.set_attr("evalOrder", "-1");
    e.set_attr("id", &id.to_string());
    if filter.kind.needs_value() {
        e.set_attr("iMeasureFld", &filter.measure.to_string());
    }
    let column = element("filterColumn").with("colId", 0).with_child(inner);
    e.push(element("autoFilter").with("ref", "A1").with_child(column));
    if whole_days {
        let setting = Element::new("x15:pivotFilter").with("useWholeDay", 1);
        let ext = element("ext")
            .with("uri", DAY_EXTENSION)
            .with("xmlns:x15", NEWEST)
            .with_child(setting);
        e.push(element("extLst").with_child(ext));
    }
    e
}

/// A filter as a person or a model asks for it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FilterWish {
    /// "label", "date", "value", "top", or "bottom".
    pub by: String,
    /// How to compare, or the span of time.
    pub is: Option<String>,
    pub value: Option<Label>,
    /// The other end for "between".
    pub and: Option<Label>,
    /// The value of the pivot table that is compared.
    pub of: Option<String>,
    pub count: Option<f64>,
    pub percent: Option<f64>,
    pub sum: Option<f64>,
}

impl FilterWish {
    /// What to ask for to get a filter that is there.
    pub fn of(pivot: &Pivot, filter: &Filter) -> Self {
        let value = |kind: &str| {
            let own = pivot.data.get(filter.measure);
            Self {
                by: kind.into(),
                of: own.map(|d| d.name.to_string()),
                ..Self::default()
            }
        };
        let compared = |own: Self, compare: Compare, first: Label, second: Label| Self {
            is: Some(compare.op_name().into()),
            value: Some(first),
            and: compare.is_range().then_some(second),
            ..own
        };
        let plain = |kind: &str| Self {
            by: kind.into(),
            ..Self::default()
        };
        let end = |top: &bool| if *top { "top" } else { "bottom" };
        match &filter.kind {
            FilterKind::Name(compare, first, second) => {
                let label = |text: &String| Label::Text(text.clone());
                compared(plain("label"), *compare, label(first), label(second))
            }
            FilterKind::Date {
                compare,
                first,
                second,
                ..
            } => {
                let date = |v: &f64| date_text(*v, pivot.date1904);
                compared(plain("date"), *compare, date(first), date(second))
            }
            FilterKind::Period(period) => Self {
                is: Some(period.op_name().into()),
                ..plain("date")
            },
            FilterKind::Value(compare, first, second) => {
                let (first, second) = (Label::Number(*first), Label::Number(*second));
                compared(value("value"), *compare, first, second)
            }
            FilterKind::Top { count, top } => Self {
                count: Some(*count),
                ..value(end(top))
            },
            FilterKind::TopPercent { percent, top } => Self {
                percent: Some(*percent),
                ..value(end(top))
            },
            FilterKind::TopSum { sum, top } => Self {
                sum: Some(*sum),
                ..value(end(top))
            },
        }
    }
}

/// A date as operations write it.
pub fn date_text(serial: f64, date1904: bool) -> Label {
    let format = if serial.fract() == 0.0 {
        "yyyy-mm-dd"
    } else {
        "yyyy-mm-dd hh:mm:ss"
    };
    Label::Text(format_value(format, &Value::Number(serial), date1904).text)
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum FilterWishes {
    One(Box<FilterWish>),
    Several(Vec<FilterWish>),
}

impl FilterWishes {
    fn list(&self) -> &[FilterWish] {
        match self {
            Self::One(one) => std::slice::from_ref(one),
            Self::Several(several) => several,
        }
    }
}

/// The value of the pivot table with this name, or the only one.
pub fn value_named(pivot: &Pivot, name: Option<&str>) -> Result<usize, String> {
    let names = || {
        let names = pivot.data.iter().take(40);
        let names: Vec<String> = names.map(|d| format!("\"{}\"", d.name)).collect();
        names.join(", ")
    };
    match name {
        Some(name) => {
            let lower = name.trim().to_lowercase();
            let own = pivot.data.iter();
            let at = own
                .clone()
                .position(|d| d.name.trim().to_lowercase() == lower);
            // The name of the field is enough when only one value reads it.
            let field = pivot.field(name);
            let mut same = own.enumerate().filter(|(_, d)| Some(d.field) == field);
            let by_field = same.next().filter(|_| same.next().is_none()).map(|f| f.0);
            at.or(by_field)
                .ok_or_else(|| format!("There is no value \"{name}\". The values are {}.", names()))
        }
        None if pivot.data.len() == 1 => Ok(0),
        None if pivot.data.is_empty() => Err(
            "The pivot table has no values to compare. Put a field among the values first.".into(),
        ),
        None => Err(format!(
            "Say which value to compare, as \"of\": one of {}.",
            names()
        )),
    }
}

pub fn number(label: &Label) -> Result<f64, String> {
    let number = match label {
        Label::Number(v) => Some(*v),
        other => other.text().trim().parse().ok(),
    };
    number
        .filter(|v: &f64| v.is_finite())
        .ok_or_else(|| format!("\"{}\" is not a number.", label.text()))
}

pub fn date(label: &Label, date1904: bool) -> Result<f64, String> {
    if let Label::Number(v) = label {
        return Ok(*v);
    }
    let text = label.text();
    let date = parse_date_time(&text, date1904).filter(|d| d.0 >= 1.0);
    date.map(|d| d.0)
        .ok_or_else(|| format!("\"{text}\" is not a date. Write dates such as \"2026-01-31\"."))
}

fn kind_of(pivot: &Pivot, wish: &FilterWish) -> Result<(FilterKind, usize), String> {
    let compare = || -> Result<Compare, String> {
        let name = wish.is.as_deref().unwrap_or("=").trim();
        // Dates are earlier or later rather than smaller or larger.
        let name = match name {
            "==" | "equals" => "=",
            "!=" => "<>",
            "before" => "<",
            "after" => ">",
            other => other,
        };
        let mut all = Compare::NAMES
            .iter()
            .filter(|n| wish.by == "label" || !n.2.is_empty());
        all.find(|n| n.3 == name).map(|n| n.0).ok_or_else(|| {
            let mut known: Vec<&str> = Compare::NAMES
                .iter()
                .filter(|n| wish.by == "label" || !n.2.is_empty())
                .map(|n| n.3)
                .collect();
            if wish.by == "date" {
                known.extend(["before", "after"]);
                known.extend(Period::NAMES.iter().map(|n| n.2));
            }
            format!(
                "\"{name}\" is not a way to compare. Use one of {}.",
                known.join(", ")
            )
        })
    };
    let ends = |compare: Compare| -> Result<(&Label, &Label), String> {
        let first = wish.value.as_ref().ok_or(
            "The filter needs a \"value\" to compare with, and \"and\" for the other end of \"between\".",
        )?;
        let second = match (&wish.and, compare.is_range()) {
            (Some(second), true) => second,
            (None, true) => return Err("\"between\" needs the other end as \"and\".".into()),
            (_, false) => first,
        };
        Ok((first, second))
    };
    let of = || value_named(pivot, wish.of.as_deref());
    Ok(match wish.by.as_str() {
        "label" => {
            let compare = compare()?;
            let (first, second) = ends(compare)?;
            let second = if compare.is_range() {
                second.text()
            } else {
                String::new()
            };
            (FilterKind::Name(compare, first.text(), second), 0)
        }
        "date" => {
            let period = wish.is.as_deref().and_then(|name| {
                let own = Period::NAMES.iter().find(|n| n.2 == name.trim());
                own.map(|n| n.0)
            });
            if let Some(period) = period {
                return Ok((FilterKind::Period(period), 0));
            }
            let compare = compare()?;
            let (first, second) = ends(compare)?;
            let (first, second) = (date(first, pivot.date1904)?, date(second, pivot.date1904)?);
            let kind = FilterKind::Date {
                compare,
                first: first.min(second),
                second: second.max(first),
                whole_days: first.fract() == 0.0 && second.fract() == 0.0,
            };
            (kind, 0)
        }
        "value" => {
            let compare = compare()?;
            let (first, second) = ends(compare)?;
            let (first, second) = (number(first)?, number(second)?);
            let kind = FilterKind::Value(compare, first.min(second), second.max(first));
            (kind, of()?)
        }
        by @ ("top" | "bottom") => {
            let top = by == "top";
            let fits = |v: f64, most: f64| v.is_finite() && v > 0.0 && v <= most;
            let kind = match (wish.count, wish.percent, wish.sum) {
                (Some(count), None, None) if fits(count, 1e6) => FilterKind::Top {
                    count: count.floor().max(1.0),
                    top,
                },
                (None, Some(percent), None) if fits(percent, 100.0) => {
                    FilterKind::TopPercent { percent, top }
                }
                (None, None, Some(sum)) if sum.is_finite() => FilterKind::TopSum { sum, top },
                _ => {
                    return Err(format!(
                        "A filter by \"{by}\" needs one of \"count\" (a number of items), \"percent\" (more than 0, up to 100), or \"sum\"."
                    ));
                }
            };
            (kind, of()?)
        }
        other => {
            return Err(format!(
                "A filter cannot be by \"{other}\". Use \"label\", \"date\", \"value\", \"top\", or \"bottom\"."
            ));
        }
    })
}

/// Replaces the filters of a field, and removes them when none are wanted.
pub fn set(pivot: &mut Pivot, field: usize, wishes: Option<&FilterWishes>) -> Result<(), String> {
    let list = wishes.map_or(&[][..], FilterWishes::list);
    let axis = Axis::Field(field);
    let is_placed = pivot.rows.contains(&axis) || pivot.columns.contains(&axis);
    // A timeline filters by the dates of any field.
    let is_dated = pivot.sliced.contains(&field) && list.iter().all(|w| w.by == "date");
    if !list.is_empty() && !is_placed && !is_dated {
        return Err(format!(
            "\"{}\" has to be in the rows or columns for such a filter. For a field in the filters, choose its items with \"show\" or \"hide\".",
            pivot.field_name(field)
        ));
    }
    let mut new: Vec<Filter> = Vec::new();
    for wish in list {
        let (kind, measure) = kind_of(pivot, wish)?;
        if kind.is_by_date() && !has_dates(pivot, field) {
            return Err(format!(
                "\"{}\" has no dates, so it cannot be filtered by date.",
                pivot.field_name(field)
            ));
        }
        // The file has room for one filter by what an item is and one by its value.
        if new
            .iter()
            .any(|f| f.kind.needs_value() == kind.needs_value())
        {
            return Err(
                "A field can have one filter by label or date and one by value, top, or bottom at the same time.".into(),
            );
        }
        new.push(Filter {
            field,
            kind,
            measure,
        });
    }
    pivot.filters.retain(|f| f.field != field);
    pivot.filters.extend(new);
    Ok(())
}

/// Whether the values under a field are dates, also when they are grouped.
pub fn has_dates(pivot: &Pivot, field: usize) -> bool {
    let fields = &pivot.cache.fields;
    let base = fields[field].group.as_ref().map_or(field, |g| g.base);
    fields.get(base).is_some_and(super::CacheField::has_dates)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: i64, month: u32, day: u32) -> f64 {
        serial_from_date(year, month, day, false)
    }

    #[test]
    fn periods_follow_the_calendar() {
        // A Wednesday.
        let today = day(2025, 1, 1) + 0.6;
        for (period, first, end) in [
            (Period::Yesterday, day(2024, 12, 31), day(2025, 1, 1)),
            (Period::Tomorrow, day(2025, 1, 2), day(2025, 1, 3)),
            (Period::LastWeek, day(2024, 12, 22), day(2024, 12, 29)),
            (Period::ThisWeek, day(2024, 12, 29), day(2025, 1, 5)),
            (Period::NextWeek, day(2025, 1, 5), day(2025, 1, 12)),
            (Period::LastMonth, day(2024, 12, 1), day(2025, 1, 1)),
            (Period::NextMonth, day(2025, 2, 1), day(2025, 3, 1)),
            (Period::LastQuarter, day(2024, 10, 1), day(2025, 1, 1)),
            (Period::NextQuarter, day(2025, 4, 1), day(2025, 7, 1)),
            (Period::LastYear, day(2024, 1, 1), day(2025, 1, 1)),
            (Period::NextYear, day(2026, 1, 1), day(2027, 1, 1)),
            (Period::YearToDate, day(2025, 1, 1), day(2025, 1, 2)),
        ] {
            assert_eq!(period.days(today, false), Some((first, end)), "{period:?}");
            assert!(period.contains(end - 0.01, today, false));
            assert!(!period.contains(end, today, false));
        }
        let leap = day(2024, 2, 29);
        assert!(Period::Month(2).contains(leap, today, false));
        assert!(Period::Quarter(1).contains(leap, today, false));
        assert!(!Period::Quarter(2).contains(leap, today, false));
        // The same days have other numbers in workbooks that count from 1904.
        let moved = |v: f64| v - 1462.0;
        assert_eq!(
            Period::ThisWeek.days(moved(today), true),
            Some((moved(day(2024, 12, 29)), moved(day(2025, 1, 5))))
        );
    }

    #[test]
    fn every_filter_is_read_as_it_was_written() {
        let text = || "a*b?~".to_owned();
        let mut kinds = vec![
            FilterKind::Top {
                count: 10.0,
                top: true,
            },
            FilterKind::TopPercent {
                percent: 12.5,
                top: false,
            },
            FilterKind::TopSum {
                sum: 1e6,
                top: true,
            },
        ];
        kinds.extend(Period::NAMES.map(|n| FilterKind::Period(n.0)));
        for (compare, _, date, ..) in Compare::NAMES {
            let second = if compare.is_range() {
                "z".to_owned()
            } else {
                String::new()
            };
            kinds.push(FilterKind::Name(compare, text(), second));
            if date.is_empty() {
                continue;
            }
            let other = if compare.is_range() { 7.5 } else { 2.0 };
            kinds.push(FilterKind::Value(compare, 2.0, other));
            for whole_days in [false, true] {
                kinds.push(FilterKind::Date {
                    compare,
                    first: 2.0,
                    second: other,
                    whole_days,
                });
            }
        }
        for kind in kinds {
            let filter = Filter {
                field: 1,
                measure: usize::from(kind.needs_value()),
                kind,
            };
            let xml = write("", &filter, 1, 45_000.0, false).to_xml();
            let doc = crate::sheets::xml::Document::parse(&xml).unwrap();
            assert_eq!(read(&doc.root, 2, 2), Some(filter), "{xml}");
        }
    }
}
