//! Filters of sheets and tables.

use serde_json::{Map, Value as Json, json};

use super::super::convert::{to_date, to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::{Array, Value};
use super::range::region;
use super::{By, Range, Thing, color_text, no_member, object};
use crate::sheets::filter::Rule;
use crate::sheets::model::{Area, Rgb, Sheet, col_name};
use crate::sheets::numfmt::date_parts;
use crate::sheets::pivot::filter::Period;

const OR: i32 = 2;
const VALUES: i32 = 7;
const DYNAMIC: i32 = 11;
const ABOVE_AVERAGE: i32 = 33;
const BELOW_AVERAGE: i32 = 34;

/// Spans of time in the order of their numbers, which start with 1.
const PERIODS: [Period; 16] = [
    Period::Today,
    Period::Yesterday,
    Period::Tomorrow,
    Period::ThisWeek,
    Period::LastWeek,
    Period::NextWeek,
    Period::ThisMonth,
    Period::LastMonth,
    Period::NextMonth,
    Period::ThisQuarter,
    Period::LastQuarter,
    Period::NextQuarter,
    Period::ThisYear,
    Period::LastYear,
    Period::NextYear,
    Period::YearToDate,
];

/// The number of a span of time in Excel. The parts of a year come after the others.
fn period_number(period: Period) -> i32 {
    match period {
        Period::Quarter(n) => 16 + i32::from(n),
        Period::Month(n) => 20 + i32::from(n),
        _ => (1..)
            .zip(PERIODS)
            .find(|p| p.1 == period)
            .map_or(0, |p| p.0),
    }
}

/// The filter of a sheet, or of one of its tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterOf {
    pub sheet: u32,
    pub table: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterThing {
    Whole(FilterOf),
    Columns(FilterOf),
    Column(FilterOf, u32),
}

pub fn type_name(thing: &FilterThing) -> &'static str {
    match thing {
        FilterThing::Whole(_) => "AutoFilter",
        FilterThing::Columns(_) => "Filters",
        FilterThing::Column(..) => "Filter",
    }
}

/// The cells with the header and the rules of a filter.
fn found<'a>(sheet: &'a Sheet, of: &FilterOf) -> Option<(Area, &'a [(u32, Rule)])> {
    let Some(name) = &of.table else {
        return Some((sheet.auto_filter?, &sheet.filter_rules));
    };
    let table = sheet.tables.iter().find(|t| t.name == *name)?;
    let area = Area {
        bottom: table.area.bottom - table.totals_rows,
        ..table.area
    };
    Some((area, &table.filter_rules))
}

/// Whether some rows may be hidden by a filter.
pub fn is_filtered(sheet: &Sheet) -> bool {
    let mut rules = sheet.tables.iter().map(|t| &t.filter_rules);
    !sheet.filter_rules.is_empty() || rules.any(|r| !r.is_empty())
}

impl Machine<'_> {
    pub(super) fn filter_get(&mut self, thing: &FilterThing, name: &str, args: &Args) -> Res {
        match thing {
            FilterThing::Whole(of) => self.whole_filter_get(of, name),
            FilterThing::Columns(of) => {
                let sheet = self.excel.book.sheet(of.sheet)?;
                let (area, _) = found(sheet, of).ok_or_else(|| Fault::new(91))?;
                match name {
                    "count" => Ok(Value::Long(area.cols() as i32)),
                    "" | "item" => {
                        let [index] = args.bind(["index"])?;
                        let index = self.long(&index, 0)?;
                        if !(1..=area.cols() as i32).contains(&index) {
                            return Err(Fault::new(9));
                        }
                        let column = FilterThing::Column(of.clone(), index as u32 - 1);
                        object(Thing::Filter(column))
                    }
                    _ => no_member(),
                }
            }
            FilterThing::Column(of, column) => {
                let sheet = self.excel.book.sheet(of.sheet)?;
                let (_, rules) = found(sheet, of).ok_or_else(|| Fault::new(91))?;
                let rule = rules.iter().find(|r| r.0 == *column).map(|r| &r.1);
                rule_get(rule, name)
            }
        }
    }

    fn whole_filter_get(&mut self, of: &FilterOf, name: &str) -> Res {
        let sheet = self.excel.book.sheet(of.sheet)?;
        let (area, rules) = found(sheet, of).ok_or_else(|| Fault::new(91))?;
        match name {
            "range" => Ok(self.excel.cells(of.sheet, area)),
            "filtermode" => Ok((!rules.is_empty()).into()),
            "filters" => object(Thing::Filter(FilterThing::Columns(of.clone()))),
            "showalldata" => {
                self.show_all(of)?;
                Ok(Value::Empty)
            }
            "applyfilter" => {
                self.set_filter(of.sheet, area, &[])?;
                Ok(Value::Empty)
            }
            "sort" => object(Thing::Sort(of.sheet, of.table.clone())),
            _ => no_member(),
        }
    }

    fn set_filter(&mut self, id: u32, area: Area, columns: &[Json]) -> Res<()> {
        self.charge_steps(area.rows() as usize)?;
        self.excel.book.calculate();
        let range = self.excel.book.name(id, area)?;
        let op = json!({"op": "auto_filter", "range": range, "columns": columns});
        self.excel.book.apply(op)
    }

    /// Takes the rules of a filter away, so all its rows are shown.
    fn show_all(&mut self, of: &FilterOf) -> Res<()> {
        let sheet = self.excel.book.sheet(of.sheet)?;
        let Some((area, rules)) = found(sheet, of) else {
            return Ok(());
        };
        if rules.is_empty() {
            return Ok(());
        }
        let columns = rules
            .iter()
            .map(|(column, _)| json!({"column": col_name(area.left + column)}));
        let columns: Vec<Json> = columns.collect();
        self.set_filter(of.sheet, area, &columns)
    }

    /// Shows all rows of a sheet that a filter hides, also one made by AdvancedFilter.
    pub(super) fn clear_filter(&mut self, id: u32) -> Res<()> {
        if let Some(area) = self.excel.filters.remove(&id).and_then(|r| r.first().ok()) {
            let rows = (area.top + 1).min(area.bottom)..=area.bottom;
            self.excel
                .book
                .rows(id, *rows.start(), *rows.end(), None, Some(false))?;
        }
        let sheet = self.excel.book.sheet(id)?;
        let tables = sheet.tables.iter().map(|t| Some(t.name.clone()));
        let all: Vec<Option<String>> = std::iter::once(None).chain(tables).collect();
        for table in all {
            self.show_all(&FilterOf { sheet: id, table })?;
        }
        Ok(())
    }

    pub(super) fn is_filter_on(&self, id: u32) -> Res<bool> {
        let is_advanced = self.excel.filters.contains_key(&id);
        Ok(is_advanced || is_filtered(self.excel.book.sheet(id)?))
    }

    /// Range.AutoFilter
    pub(super) fn range_filter(&mut self, range: &Range, args: &Args) -> Res {
        let [field, first, operator, second, button, _] = args.bind([
            "field",
            "criteria1",
            "operator",
            "criteria2",
            "visibledropdown",
            "subfield",
        ])?;
        let id = range.sheet;
        let own = range.first()?;
        let sheet = self.excel.book.sheet(id)?;
        let table = sheet
            .tables
            .iter()
            .find(|t| t.area.intersect(own).is_some());
        let of = FilterOf {
            sheet: id,
            table: table.map(|t| t.name.clone()),
        };
        let existing = found(sheet, &of).map(|f| f.0);
        let existing = existing.filter(|a| of.table.is_some() || a.intersect(own).is_some());
        if field.is_missing() && existing.is_some() {
            self.show_all(&of)?;
            if of.table.is_none() {
                let sheet = self.excel.book.sheet(id)?.name.clone();
                let op = json!({"op": "auto_filter", "sheet": sheet, "remove": true});
                self.excel.book.apply(op)?;
            }
            return Ok(Value::Bool(true));
        }
        let area = match existing {
            Some(area) => area,
            None if own.cells() == 1 => region(sheet, own),
            None => {
                let used = sheet.stored_area();
                let own = used.and_then(|u| u.intersect(own)).unwrap_or(own);
                // From its names alone, the list goes on as far as there are cells.
                let bottom = region(sheet, own).bottom;
                let is_header = own.rows() == 1 && own.top < bottom;
                Area {
                    bottom: if is_header { bottom } else { own.bottom },
                    ..own
                }
            }
        };
        if field.is_missing() {
            self.set_filter(id, area, &[])?;
            return Ok(Value::Bool(true));
        }
        let field = self.long(&field, 1)?;
        if field < 1 || field as u32 > area.cols() {
            return Err(Fault::excel(format!("The filter has no column {field}.")));
        }
        let first = self.plain(first)?;
        let second = self.plain(second)?;
        let operator = self.long(&operator, 1)?;
        let mut column = rule(&first, operator, &second)?;
        column.insert(
            "column".into(),
            col_name(area.left + field as u32 - 1).into(),
        );
        if !button.is_missing() {
            column.insert("hide_button".into(), (!self.truth(&button, true)?).into());
        }
        self.set_filter(id, area, &[column.into()])?;
        Ok(Value::Bool(true))
    }
}

/// A criterion as the operation writes it. Dates and numbers are compared by their value.
fn condition(value: &Value) -> Res<String> {
    let text = to_text(value)?;
    let has_sign = text.starts_with(['=', '<', '>']);
    Ok(if has_sign {
        text.to_string()
    } else {
        format!("={}", &*text)
    })
}

fn listed(value: &Value) -> Res<Vec<Value>> {
    Ok(match value {
        Value::Missing => Vec::new(),
        Value::Array(list) => list.values().to_vec(),
        value => vec![value.clone()],
    })
}

/// What the arguments of AutoFilter say about a column.
fn rule(first: &Value, operator: i32, second: &Value) -> Res<Map<String, Json>> {
    let mut rule = Map::new();
    let mut set = |name: &str, value: Json| {
        rule.insert(name.into(), value);
    };
    let count = || match first {
        Value::Missing => Ok(10),
        value => to_long(value),
    };
    match operator {
        0..=2 if first.is_missing() && second.is_missing() => {}
        0..=2 => {
            if matches!(first, Value::Array(_)) {
                // Without xlFilterValues, Excel takes the last item of a list.
                let last = listed(first)?.pop().unwrap_or(Value::Empty);
                set("where", json!([condition(&last)?]));
            } else {
                let given = [first, second].into_iter().filter(|v| !v.is_missing());
                let conditions = given.map(condition).collect::<Res<Vec<_>>>()?;
                set("where", json!(conditions));
                set("any", (operator == OR).into());
            }
        }
        3..=6 => {
            let name = if matches!(operator, 3 | 5) {
                "top"
            } else {
                "bottom"
            };
            set(name, count()?.max(1).into());
            set("percent", (operator >= 5).into());
        }
        VALUES => {
            let mut values = Vec::new();
            let mut has_blanks = false;
            for value in listed(first)? {
                let text = to_text(&value)?;
                let text = text.strip_prefix('=').unwrap_or(&text);
                if text.is_empty() {
                    has_blanks = true;
                } else {
                    values.push(text.to_owned());
                }
            }
            // Pairs of how much of a date counts, from the year (0) to the second (5), and the date.
            let mut dates = Vec::new();
            for pair in listed(second)?.chunks(2) {
                let [size, date] = pair else {
                    return Err(Fault::excel(
                        "Every date of a filter needs its size before it, from 0 for a year to 5 for a second.",
                    ));
                };
                let size = to_long(size)?.clamp(0, 5) as usize;
                let date = to_date(date)?;
                let parts = date_parts(date, false, 0).ok_or_else(|| Fault::new(13))?;
                let text = format!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    parts.year, parts.month, parts.day, parts.hour, parts.minute, parts.second
                );
                dates.push(text[..4 + 3 * size].to_owned());
            }
            if values.is_empty() && dates.is_empty() && !has_blanks {
                return Err(Fault::excel("Give the values to show in Criteria1."));
            }
            set("values", values.into());
            set("dates", dates.into());
            set("blanks", has_blanks.into());
        }
        8 => set("fill", color_text(first)?.into()),
        9 => set("font_color", color_text(first)?.into()),
        12 => set("fill", "none".into()),
        13 => set("font_color", "none".into()),
        DYNAMIC => match to_long(first)? {
            ABOVE_AVERAGE => set("average", "above".into()),
            BELOW_AVERAGE => set("average", "below".into()),
            number => {
                let period = Period::all().find(|p| period_number(*p) == number);
                let period =
                    period.ok_or_else(|| Fault::excel("There is no such filter by date."))?;
                set("period", period.op_name().into());
            }
        },
        _ => return Err(Fault::excel("Cells cannot be filtered by icons here.")),
    }
    Ok(rule)
}

fn color_value(color: Option<Rgb>) -> Value {
    let [r, g, b] = color.unwrap_or_default().map(i32::from);
    Value::Long(r | g << 8 | b << 16)
}

/// The members of Filter.
fn rule_get(rule: Option<&Rule>, name: &str) -> Res {
    let Some(rule) = rule else {
        return match name {
            "on" => Ok(Value::Bool(false)),
            "operator" | "count" => Ok(Value::Long(0)),
            "criteria1" | "criteria2" => {
                Err(Fault::excel("The filter shows all rows of this column."))
            }
            _ => no_member(),
        };
    };
    let text = |text: &str| Value::text(text);
    let nothing = || Fault::excel("The filter has no such criterion.");
    let (first, operator, second) = match rule {
        Rule::Conditions(conditions, is_any) => {
            let first = conditions.first().map(|c| text(c));
            let second = conditions.get(1).map(|c| text(c));
            let operator = match (&second, is_any) {
                (None, _) => 0,
                (_, true) => OR,
                (_, false) => 1,
            };
            (first, operator, second)
        }
        Rule::Values {
            values, has_blanks, ..
        } => {
            let blank = has_blanks.then(|| "=".to_owned());
            let all: Vec<Value> = values
                .iter()
                .map(|v| format!("={v}"))
                .chain(blank)
                .map(|v| text(&v))
                .collect();
            (
                Some(Value::Array(Array::list(1, all)?.into())),
                VALUES,
                None,
            )
        }
        Rule::Top {
            count,
            is_top,
            is_percent,
        } => {
            let operator = 3 + i32::from(!is_top) + 2 * i32::from(*is_percent);
            (Some(text(&count.to_string())), operator, None)
        }
        Rule::Fill(None) => (None, 12, None),
        Rule::FontColor(None) => (None, 13, None),
        Rule::Fill(color) => (Some(color_value(*color)), 8, None),
        Rule::FontColor(color) => (Some(color_value(*color)), 9, None),
        Rule::Average { is_above } => {
            let kind = if *is_above {
                ABOVE_AVERAGE
            } else {
                BELOW_AVERAGE
            };
            (Some(Value::Long(kind)), DYNAMIC, None)
        }
        Rule::Period(period) => (Some(Value::Long(period_number(*period))), DYNAMIC, None),
        Rule::Other => (None, 10, None),
    };
    match name {
        "on" => Ok(Value::Bool(true)),
        "operator" => Ok(Value::Long(operator)),
        "count" => Ok(Value::Long(if second.is_some() { 2 } else { 1 })),
        "criteria1" | "" => first.ok_or_else(nothing),
        "criteria2" => second.ok_or_else(nothing),
        _ => no_member(),
    }
}

impl super::Excel<'_> {
    /// Remembers that a filter with its criteria in cells hides rows of a sheet.
    pub(super) fn note_filter(&mut self, id: u32, area: Area) {
        let range = self.new_range(id, vec![area], By::Cells);
        self.filters.insert(id, range);
    }
}
