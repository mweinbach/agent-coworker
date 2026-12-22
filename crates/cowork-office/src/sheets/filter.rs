//! What the columns of a filter show.

use std::collections::HashSet;

use super::formula::{Criteria, now_serial};
use super::model::{Cell, CellFill, MAX_ROWS, Rgb, Sheet, Table, Value, Workbook};
use super::numfmt::{NumberFormat, date_parts};
use super::pivot::filter::Period;
use super::read_cells::unescape_text;
use super::sheet_xml::escape_text;
use super::styles::StyleSheet;
use super::xml::Element;

/// Values that a new filter may list, as many as Excel shows.
pub const MAX_VALUES: usize = 10_000;
/// Values that are read from a file.
const MAX_READ: usize = MAX_ROWS as usize;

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

/// The parts of a date in the order in which a filter names them.
const PARTS: [&str; 6] = ["year", "month", "day", "hour", "minute", "second"];

/// What a cell shows when it is one of many choices.
pub fn shown(book: &Workbook, cell: Option<&Cell>) -> String {
    let text = cell.map(|c| book.shown(c).text).unwrap_or_default();
    text.trim().to_owned()
}

/// The date in a cell, as its parts from the year on.
pub fn date_of(book: &Workbook, cell: Option<&Cell>) -> Option<Vec<u32>> {
    let cell = cell?;
    let serial = cell.value.as_number()?;
    if !NumberFormat::cached(&book.style(cell.style).number_format).is_date() {
        return None;
    }
    let d = date_parts(serial, book.date1904, 0)?;
    let year = u32::try_from(d.year).ok()?;
    Some(vec![year, d.month, d.day, d.hour, d.minute, d.second])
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
                        .take(MAX_READ)
                        .filter_map(|f| f.attr("val").map(unescape_text))
                        .collect(),
                    dates: own
                        .all("dateGroupItem")
                        .take(MAX_READ)
                        .filter_map(date)
                        .collect(),
                    has_blanks: own.flag("blank", false),
                }
            }
            "customFilters" => {
                let condition = |f: &Element| {
                    let kind = f.attr("operator").unwrap_or_else(|| "equal".into());
                    let sign = OPERATORS.iter().find(|o| o.1 == kind)?.0;
                    let value = f.attr("val").map(unescape_text).unwrap_or_default();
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
                    kind => Period::NAMES
                        .iter()
                        .find(|p| p.1 == kind)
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
                    list.push(new("filter").with("val", escape_text(value)));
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
                    let value = if value.is_empty() { " " } else { value };
                    list.push(item.with("val", escape_text(value)));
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
                let mut dynamic = new("dynamicFilter").with("type", period.file_name());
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
                let text = shown(book, cell);
                if text.is_empty() {
                    return *has_blanks;
                }
                if values.contains(&text.to_lowercase()) {
                    return true;
                }
                let date = (!dates.is_empty()).then(|| date_of(book, cell)).flatten();
                date.is_some_and(|date| (1..=date.len()).any(|len| dates.contains(&date[..len])))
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

/// Whether each row between the header and the totals of a table passes the filters of some of its
/// columns.
pub fn passing(
    book: &Workbook,
    sheet: &Sheet,
    table: &Table,
    counts: impl Fn(u32) -> bool,
) -> Vec<bool> {
    let Some(data) = table.data_area() else {
        return Vec::new();
    };
    let rows = data.top..=data.bottom;
    let mut passing = vec![true; data.rows() as usize];
    for (column, rule) in table.filter_rules.iter().filter(|r| counts(r.0)) {
        let col = data.left + column;
        let own = sheet.rows.range(rows.clone());
        let test = rule.test(book, own.filter_map(|(_, r)| r.cell(col)));
        for (row, passes) in rows.clone().zip(&mut passing) {
            *passes = *passes && test.accepts(book, sheet.cell(row, col));
        }
    }
    passing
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

    #[test]
    fn dates_of_a_filter_can_end_early() {
        assert_eq!(read_date("2024"), Some(vec![2024]));
        assert_eq!(read_date("2024-05-17 9:30"), Some(vec![2024, 5, 17, 9, 30]));
        assert_eq!(read_date("2024-13"), None);
        assert_eq!(read_date("May"), None);
    }
}
