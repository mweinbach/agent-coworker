//! Finding the cell of a pivot table that shows a value for some items.

use super::tree::label;
use super::{Axis, GroupBy, GroupKind, Item, Line, LineKind, Pivot};
use crate::sheets::formula::token::same_name;
use crate::sheets::model::Value;
use crate::sheets::numfmt::general;

/// A field and one of its items, by its place in the list of the field.
type Wanted = (usize, u32);

/// The item that a value in a formula means.
fn item_place(pivot: &Pivot, field: usize, wanted: &Value) -> Option<u32> {
    let own = &pivot.cache.fields[field];
    let items = &pivot.fields[field].items;
    let text = match wanted {
        Value::Text(text) => text.trim().to_owned(),
        Value::Number(v) => general(*v),
        Value::Bool(v) => if *v { "TRUE" } else { "FALSE" }.into(),
        _ => return None,
    };
    let by_name = (0..items.len() as u32).find(|at| same_name(&label(pivot, field, *at), &text));
    let Value::Number(number) = wanted else {
        return by_name;
    };
    let by_value = || {
        items.iter().position(|i| {
            let value = own.shown_items().get(i.item as usize);
            matches!(value, Some(Item::Number(v) | Item::Date(v)) if v == number)
        })
    };
    // Months and quarters can be given by their number.
    let by_number = || {
        let steps = own.group.as_ref().map(|g| &g.kind);
        let is_counted = matches!(steps, Some(GroupKind::Steps(s)) if !matches!(s.by, GroupBy::Range | GroupBy::Years));
        let found = items.iter().position(|i| f64::from(i.item) == *number);
        found.filter(|_| is_counted)
    };
    by_name.or_else(|| by_value().or_else(by_number).map(|at| at as u32))
}

/// Whether the line itself shows the sums of its items, not only their names.
fn has_sums(pivot: &Pivot, line: &Line, levels: &[Axis]) -> bool {
    let path = &line.path;
    match line.kind {
        LineKind::Subtotal(None) | LineKind::Grand => true,
        LineKind::Subtotal(Some(_)) | LineKind::Blank => false,
        LineKind::Item if path.len() == levels.len() => true,
        // The line of a group shows its sums unless they stand below it.
        LineKind::Item => match path.len().checked_sub(1).map(|at| levels[at]) {
            Some(Axis::Field(field)) => {
                let own = &pivot.fields[field];
                own.default_subtotal && own.subtotal_on_top && own.outline
            }
            _ => false,
        },
    }
}

/// The line that stands for exactly these items, and for a value when those have lines.
fn line_place(
    pivot: &Pivot,
    lines: &[Line],
    levels: &[Axis],
    items: &[Wanted],
    data: u32,
) -> Option<u32> {
    let has_values = levels.contains(&Axis::Values) && pivot.data.len() > 1;
    let fits = |line: &Line| {
        let fields = levels
            .iter()
            .zip(&line.path)
            .filter_map(|(level, at)| match level {
                Axis::Field(field) => Some((*field, *at)),
                Axis::Values => None,
            });
        let own: Vec<Wanted> = match line.kind {
            LineKind::Grand => Vec::new(),
            _ => fields.collect(),
        };
        own.len() == items.len()
            && own.iter().all(|f| items.contains(f))
            && (!has_values || line.data == data)
            && has_sums(pivot, line, levels)
    };
    let is_total = |line: &Line| matches!(line.kind, LineKind::Subtotal(_));
    let found = lines
        .iter()
        .position(|l| is_total(l) && fits(l))
        .or_else(|| lines.iter().position(fits))?;
    Some(found as u32)
}

/// The value with this name, or the first one of the field with this name.
fn data_place(pivot: &Pivot, name: &str) -> Option<u32> {
    let name = name.trim();
    let by_name = pivot.data.iter().position(|d| same_name(&d.name, name));
    let by_field = || {
        let field = pivot.field(name)?;
        pivot.data.iter().position(|d| d.field == field)
    };
    by_name.or_else(by_field).map(|at| at as u32)
}

/// The cell that shows a value for some items, or none when the pivot table does not show it.
pub fn value_cell(pivot: &Pivot, value: &str, items: &[(String, Value)]) -> Option<(u32, u32)> {
    let data = data_place(pivot, value)?;
    let items = items.iter().map(|(name, item)| {
        let field = pivot.field(name)?;
        Some((field, item_place(pivot, field, item)?))
    });
    cell_of(pivot, data, items.collect::<Option<Vec<_>>>()?)
}

/// Takes the name at the start of a text, which ends at a space. Names can stand between single
/// quotes.
fn take_name<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let own = text.strip_prefix('\'');
    let rest = own.unwrap_or(text);
    let mut left = rest.chars();
    for wanted in name.trim().chars() {
        let mut lower = left.next()?.to_lowercase();
        if !wanted.to_lowercase().all(|c| lower.next() == Some(c)) {
            return None;
        }
    }
    let rest = left.as_str();
    let rest = if own.is_some() {
        rest.strip_prefix('\'')?
    } else {
        rest
    };
    (rest.is_empty() || rest.starts_with([' ', ','])).then_some(rest)
}

/// The cell that a text such as "Sum of Sales North Desk" names: a value and items, in any order.
/// Without a value there has to be only one. An item can name its field, as in Region[North].
pub fn cell_named(pivot: &Pivot, text: &str) -> Option<(u32, u32)> {
    /// Names in one text. Each is looked for among all items.
    const MAX_NAMES: usize = 32;
    let on_axis: Vec<usize> = (0..pivot.fields.len())
        .filter(|f| pivot.is_on_axis(*f))
        .collect();
    let mut data = None;
    let mut items: Vec<Wanted> = Vec::new();
    let mut rest = text.trim_start_matches([' ', ',']);
    for _ in 0..MAX_NAMES {
        if rest.is_empty() {
            break;
        }
        if let Some((name, inner)) = rest.split_once('[')
            && let Some((item, after)) = inner.split_once(']')
            && let Some(field) = pivot.field(name.trim().trim_matches('\''))
        {
            let item = Value::text(item.trim().trim_matches('\''));
            items.push((field, item_place(pivot, field, &item)?));
            rest = after.trim_start_matches([' ', ',']);
            continue;
        }
        // The longest name counts, so that "North East" is not "North".
        let mut best: Option<(&str, Option<Wanted>, u32)> = None;
        let mut offer = |left: Option<&'_ str>, item: Option<Wanted>, value: u32| {
            if let Some(left) = left
                && best.is_none_or(|b| left.len() < b.0.len())
            {
                best = Some((&rest[rest.len() - left.len()..], item, value));
            }
        };
        for (at, own) in pivot.data.iter().enumerate().filter(|_| data.is_none()) {
            offer(take_name(rest, &own.name), None, at as u32);
            offer(
                take_name(rest, &pivot.field_name(own.field)),
                None,
                at as u32,
            );
        }
        for &field in &on_axis {
            if items.iter().any(|i| i.0 == field) {
                continue;
            }
            for at in 0..pivot.fields[field].items.len() as u32 {
                offer(
                    take_name(rest, &label(pivot, field, at)),
                    Some((field, at)),
                    0,
                );
            }
        }
        let (left, item, value) = best?;
        match item {
            Some(item) => items.push(item),
            None => data = Some(value),
        }
        rest = left.trim_start_matches([' ', ',']);
    }
    let only = (pivot.data.len() == 1).then_some(0);
    let is_read = rest.is_empty();
    cell_of(pivot, data.or(only).filter(|_| is_read)?, items)
}

fn cell_of(pivot: &Pivot, data: u32, items: Vec<Wanted>) -> Option<(u32, u32)> {
    let (mut rows, mut columns) = (Vec::new(), Vec::new());
    for (field, at) in items {
        let axis = Axis::Field(field);
        if pivot.rows.contains(&axis) {
            rows.push((field, at));
        } else if pivot.columns.contains(&axis) {
            columns.push((field, at));
        } else {
            // A filter does not add a line, so it has to show this item already.
            let page = pivot.pages.iter().find(|p| p.field == field)?;
            let own = &pivot.fields[field].items;
            if page.item != own.get(at as usize).map(|i| i.item) {
                return None;
            }
        }
    }
    let row = line_place(pivot, &pivot.row_lines, &pivot.rows, &rows, data)?;
    let column = line_place(pivot, &pivot.column_lines, &pivot.columns, &columns, data)?;
    let row = pivot.area.top + pivot.first_data_row + row;
    let column = pivot.area.left + pivot.first_data_col + column;
    pivot.area.contains(row, column).then_some((row, column))
}
