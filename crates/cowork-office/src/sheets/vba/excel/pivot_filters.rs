//! Filters of a pivot field by name, date, value, and rank.

use std::rc::Rc;

use super::super::convert::{to_date, to_double, to_long};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::pivot_fields::field_of;
use super::pivots::PivotThing;
use super::{Thing, no_member, object};
use crate::sheets::pivot::change::{FieldWish, Label};
use crate::sheets::pivot::filter::{FilterWish, FilterWishes, date_text};
use crate::sheets::pivot::{Axis, Filter, Pivot};

/// The types of filters in the order of their numbers, which start with 1: what is looked at, and
/// how it is compared or what is counted.
const TYPES: [(&str, &str); 68] = [
    ("top", "count"),
    ("bottom", "count"),
    ("top", "percent"),
    ("bottom", "percent"),
    ("top", "sum"),
    ("bottom", "sum"),
    ("value", "="),
    ("value", "<>"),
    ("value", ">"),
    ("value", ">="),
    ("value", "<"),
    ("value", "<="),
    ("value", "between"),
    ("value", "not_between"),
    ("label", "="),
    ("label", "<>"),
    ("label", "begins_with"),
    ("label", "not_begins_with"),
    ("label", "ends_with"),
    ("label", "not_ends_with"),
    ("label", "contains"),
    ("label", "not_contains"),
    ("label", ">"),
    ("label", ">="),
    ("label", "<"),
    ("label", "<="),
    ("label", "between"),
    ("label", "not_between"),
    ("date", "="),
    ("date", "<>"),
    ("date", "<"),
    ("date", "<="),
    ("date", ">"),
    ("date", ">="),
    ("date", "between"),
    ("date", "not_between"),
    ("date", "tomorrow"),
    ("date", "today"),
    ("date", "yesterday"),
    ("date", "next_week"),
    ("date", "this_week"),
    ("date", "last_week"),
    ("date", "next_month"),
    ("date", "this_month"),
    ("date", "last_month"),
    ("date", "next_quarter"),
    ("date", "this_quarter"),
    ("date", "last_quarter"),
    ("date", "next_year"),
    ("date", "this_year"),
    ("date", "last_year"),
    ("date", "year_to_date"),
    ("date", "quarter_1"),
    ("date", "quarter_2"),
    ("date", "quarter_3"),
    ("date", "quarter_4"),
    ("date", "january"),
    ("date", "february"),
    ("date", "march"),
    ("date", "april"),
    ("date", "may"),
    ("date", "june"),
    ("date", "july"),
    ("date", "august"),
    ("date", "september"),
    ("date", "october"),
    ("date", "november"),
    ("date", "december"),
];

fn own_filters(pivot: &Pivot, field: usize) -> impl Iterator<Item = &Filter> {
    pivot.filters.iter().filter(move |f| f.field == field)
}

fn type_number(wish: &FilterWish) -> i32 {
    let is = match (&wish.is, wish.count, wish.percent) {
        (Some(is), _, _) => is,
        (None, Some(_), _) => "count",
        (None, None, Some(_)) => "percent",
        _ => "sum",
    };
    let place = TYPES.iter().position(|t| *t == (&*wish.by, is));
    place.map_or(0, |at| at as i32 + 1)
}

fn label_value(label: Option<Label>) -> Value {
    match label {
        Some(Label::Number(v)) => Value::Double(v),
        Some(label) => label.text().into(),
        None => Value::Empty,
    }
}

impl Machine<'_> {
    pub(super) fn pivot_filters_get(
        &mut self,
        part: &Rc<str>,
        own: &Rc<str>,
        name: &str,
        args: &Args,
    ) -> Res {
        match name {
            "add" | "add2" => self.add_pivot_filter(part, own, args),
            "count" => {
                let pivot = self.pivot(part)?;
                Ok(own_filters(pivot, field_of(pivot, own)?).count().into())
            }
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let at = usize::try_from(to_long(&index)? - 1).map_err(|_| Fault::new(9))?;
                let pivot = self.pivot(part)?;
                if at >= own_filters(pivot, field_of(pivot, own)?).count() {
                    return Err(Fault::new(9));
                }
                object(Thing::Pivot(PivotThing::Filter(
                    part.clone(),
                    own.clone(),
                    at,
                )))
            }
            "parent" => object(Thing::Pivot(PivotThing::Field(part.clone(), own.clone()))),
            _ => no_member(),
        }
    }

    pub(super) fn pivot_filter_get(
        &mut self,
        part: &Rc<str>,
        own: &Rc<str>,
        at: usize,
        name: &str,
    ) -> Res {
        let pivot = self.pivot(part)?;
        let field = field_of(pivot, own)?;
        let filter = own_filters(pivot, field).nth(at);
        let filter = filter.ok_or_else(|| Fault::with(424, "The filter was deleted."))?;
        let wish = FilterWish::of(pivot, filter);
        let amount = wish.count.or(wish.percent).or(wish.sum);
        match name {
            "filtertype" => Ok(Value::Long(type_number(&wish))),
            "value1" => Ok(amount.map_or_else(|| label_value(wish.value), Value::Double)),
            "value2" => Ok(label_value(wish.and)),
            "active" => Ok(Value::Bool(true)),
            "order" => Ok((at + 1).into()),
            "datafield" => match wish.of {
                Some(value) => object(Thing::Pivot(PivotThing::Value(part.clone(), value.into()))),
                None => Ok(Value::Nothing),
            },
            "pivotfield" | "parent" => {
                object(Thing::Pivot(PivotThing::Field(part.clone(), own.clone())))
            }
            "delete" => {
                let others = own_filters(pivot, field).enumerate();
                let others = others.filter(|(place, _)| *place != at);
                let wishes = others.map(|(_, f)| FilterWish::of(pivot, f)).collect();
                self.set_filters(part, field, wishes)?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    fn set_filters(&mut self, part: &str, field: usize, wishes: Vec<FilterWish>) -> Res<()> {
        let open = self.open_pivot(part)?;
        let wish = FieldWish {
            filter: Some(Some(FilterWishes::Several(wishes))),
            ..FieldWish::default()
        };
        open.apply_field(field, wish)?;
        open.field(field).filter = true;
        Ok(())
    }

    /// Adds a filter. As in Excel, it replaces the others of the field unless the pivot table
    /// allows several. Even then there is one by name or date, and one by value or rank.
    fn put_filter(&mut self, part: &Rc<str>, own: &Rc<str>, new: FilterWish) -> Res<()> {
        let several = self.pivot_table_get(part, "allowmultiplefilters", &Args::default())?;
        let several = matches!(several, Value::Bool(true));
        let pivot = self.pivot(part)?;
        let field = field_of(pivot, own)?;
        let axis = Axis::Field(field);
        if !pivot.rows.contains(&axis) && !pivot.columns.contains(&axis) {
            return Err(Fault::excel(format!(
                "\"{own}\" has to be in the rows or columns for such a filter. For a field in the filters, set CurrentPage, or Visible of its items."
            )));
        }
        let is_by_name = |wish: &FilterWish| matches!(&*wish.by, "label" | "date");
        let old = own_filters(pivot, field).map(|f| FilterWish::of(pivot, f));
        let mut wishes: Vec<FilterWish> = old
            .filter(|old| several && is_by_name(old) != is_by_name(&new))
            .collect();
        wishes.push(new);
        self.set_filters(part, field, wishes)?;
        if !several {
            self.open_pivot(part)?.show_items(field);
        }
        Ok(())
    }

    fn add_pivot_filter(&mut self, part: &Rc<str>, own: &Rc<str>, args: &Args) -> Res {
        let [kind, data, first, second, _, _, _, _, _] = args.bind([
            "type",
            "datafield",
            "value1",
            "value2",
            "order",
            "name",
            "description",
            "memberpropertyfield",
            "wholedayfilter",
        ])?;
        let number = to_long(&kind)?;
        let place = usize::try_from(number - 1).ok();
        let (by, is) = place
            .and_then(|at| TYPES.get(at))
            .copied()
            .ok_or_else(|| Fault::excel("There is no such filter of a pivot table."))?;
        let of = match data.is_missing() {
            true => None,
            false => Some(self.text(&data)?),
        };
        let first = self.plain(first)?;
        let second = self.plain(second)?;
        let label = |value: &Value| -> Res<Option<Label>> {
            Ok(match value {
                Value::Missing => None,
                value => Some(match by {
                    "date" => date_text(to_date(value)?, false),
                    "label" => Label::Text(super::super::convert::to_text(value)?.to_string()),
                    _ => Label::Number(to_double(value)?),
                }),
            })
        };
        let mut wish = FilterWish {
            by: by.into(),
            of,
            ..FilterWish::default()
        };
        match is {
            "count" => wish.count = Some(to_double(&first)?),
            "percent" => wish.percent = Some(to_double(&first)?),
            "sum" => wish.sum = Some(to_double(&first)?),
            is => {
                wish.is = Some(is.into());
                (wish.value, wish.and) = (label(&first)?, label(&second)?);
            }
        }
        self.put_filter(part, own, wish)?;
        let pivot = self.pivot(part)?;
        let count = own_filters(pivot, field_of(pivot, own)?).count();
        let at = count.saturating_sub(1);
        object(Thing::Pivot(PivotThing::Filter(
            part.clone(),
            own.clone(),
            at,
        )))
    }

    /// The way of older macros to show only the first or last items by their value.
    pub(super) fn auto_show(&mut self, part: &Rc<str>, own: &Rc<str>, args: &Args) -> Res {
        const AUTOMATIC: i32 = -4105;
        const MANUAL: i32 = -4135;
        const TOP: i32 = -4160;
        const BOTTOM: i32 = -4107;
        let [kind, range, count, value] = args.bind(["type", "range", "count", "field"])?;
        match self.long(&kind, AUTOMATIC)? {
            AUTOMATIC => {
                let by = match self.long(&range, TOP)? {
                    TOP => "top",
                    BOTTOM => "bottom",
                    _ => return Err(Fault::new(5)),
                };
                let wish = FilterWish {
                    by: by.into(),
                    count: Some(f64::from(self.long(&count, 10)?)),
                    of: Some(self.text(&value)?),
                    ..FilterWish::default()
                };
                self.put_filter(part, own, wish)?;
            }
            MANUAL => {
                let pivot = self.pivot(part)?;
                let field = field_of(pivot, own)?;
                let others = own_filters(pivot, field).filter(|f| !f.kind.needs_value());
                let wishes = others.map(|f| FilterWish::of(pivot, f)).collect();
                self.set_filters(part, field, wishes)?;
            }
            _ => return Err(Fault::new(5)),
        }
        Ok(Value::Empty)
    }
}
