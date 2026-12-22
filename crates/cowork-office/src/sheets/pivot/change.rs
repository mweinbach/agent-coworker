//! Changes to the layout of a pivot table, as a person or a model asks for them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::cache::{Interner, refill};
use super::filter::{self, FilterWishes};
use super::tree::{compare_items, item_name};
use super::{
    Axis, BaseItem, Cache, CacheField, DataField, Function, Group, GroupBy, GroupKind, Item, Order,
    Page, Pivot, PivotField, PivotItem, ShowAs, Steps,
};

/// The word for the names of the values among the rows or columns.
pub const VALUES_NAME: &str = "Values";
const PERCENT: &str = "0.00%";

/// Tells `null` from a setting that is not there.
fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(d).map(Some)
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum ValueWish {
    Name(String),
    Full(FullValue),
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct FullValue {
    pub field: String,
    pub function: Option<String>,
    pub name: Option<String>,
    pub show_as: Option<String>,
    pub base_field: Option<String>,
    pub base_item: Option<Label>,
    #[serde(default, deserialize_with = "present")]
    pub number_format: Option<Option<String>>,
}

/// The name of an item, which may be written as a number.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Label {
    Bool(bool),
    Number(f64),
    Text(String),
}

impl Label {
    pub fn text(&self) -> String {
        match self {
            Self::Bool(v) => if *v { "TRUE" } else { "FALSE" }.into(),
            Self::Number(v) => crate::sheets::numfmt::general(*v),
            Self::Text(text) => text.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Subtotals {
    Flag(bool),
    Functions(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Collapsed {
    All(bool),
    Items(Vec<Label>),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum GroupSize {
    Step(f64),
    One(String),
    Several(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupWish {
    pub by: Option<GroupSize>,
    /// Where the steps start and end, as numbers or dates. Values from the end on are not grouped.
    pub start: Option<Label>,
    pub end: Option<Label>,
    /// Groups by name with their items.
    pub groups: Option<BTreeMap<String, Vec<Label>>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct FieldWish {
    pub sort: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub sort_by: Option<Option<String>>,
    /// The one column or row that `sort_by` looks at: fields of the other axis with an item of each.
    pub sort_in: Option<BTreeMap<String, Label>>,
    /// Filters by label, date, value, or rank. None removes them.
    #[serde(default, deserialize_with = "present")]
    pub filter: Option<Option<FilterWishes>>,
    /// Exactly these items are shown.
    pub show: Option<Vec<Label>>,
    /// Exactly these items are hidden.
    pub hide: Option<Vec<Label>>,
    /// The items in the order they should have.
    pub order: Option<Vec<Label>>,
    pub collapsed: Option<Collapsed>,
    pub subtotals: Option<Subtotals>,
    #[serde(default, deserialize_with = "present")]
    pub caption: Option<Option<String>>,
    pub show_empty: Option<bool>,
    /// Items that calculate with others of the field. None as the formula removes one.
    pub calculated: Option<BTreeMap<String, Option<String>>>,
    #[serde(default, deserialize_with = "present")]
    pub group: Option<Option<GroupWish>>,
    /// The form of its labels, as for the whole table.
    pub layout: Option<String>,
    /// Whether its subtotals stand at the "top" or "bottom" of their items.
    pub subtotals_at: Option<String>,
    pub repeat_labels: Option<bool>,
    pub blank_lines: Option<bool>,
}

/// What should be different. What is not given stays as it is.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Wish {
    pub rows: Option<Vec<String>>,
    pub columns: Option<Vec<String>>,
    pub filters: Option<Vec<String>>,
    pub values: Option<Vec<ValueWish>>,
    pub fields: BTreeMap<String, FieldWish>,
    /// New fields that calculate with others.
    /// Fields that calculate with others, by name. None as the formula removes one.
    pub calculated: BTreeMap<String, Option<String>>,
    pub layout: Option<String>,
    pub total_row: Option<bool>,
    pub total_column: Option<bool>,
    pub subtotals: Option<String>,
    pub repeat_labels: Option<bool>,
    pub blank_lines: Option<bool>,
    pub merge_labels: Option<bool>,
    pub style: Option<String>,
    pub row_stripes: Option<bool>,
    pub column_stripes: Option<bool>,
}

fn list(names: impl Iterator<Item = String>) -> String {
    let names: Vec<String> = names.take(40).map(|n| format!("\"{n}\"")).collect();
    names.join(", ")
}

fn unknown_field(pivot: &Pivot, name: &str) -> String {
    let names = (0..pivot.fields.len()).map(|f| pivot.field_name(f).to_string());
    format!(
        "There is no field \"{name}\". The fields are {}.",
        list(names)
    )
}

fn find(pivot: &Pivot, name: &str) -> Result<usize, String> {
    pivot.field(name).ok_or_else(|| unknown_field(pivot, name))
}

fn axes(pivot: &Pivot, names: &[String]) -> Result<Vec<Axis>, String> {
    let mut out: Vec<Axis> = Vec::new();
    for name in names {
        let axis = match pivot.field(name) {
            Some(field) => {
                if pivot.cache.fields[field].formula.is_some() {
                    return Err(format!(
                        "\"{name}\" is a calculated field, which can only be among the values."
                    ));
                }
                Axis::Field(field)
            }
            None if name.trim().eq_ignore_ascii_case(VALUES_NAME) => Axis::Values,
            None => return Err(unknown_field(pivot, name)),
        };
        if out.contains(&axis) {
            return Err(format!("\"{name}\" is in the same list twice."));
        }
        out.push(axis);
    }
    Ok(out)
}

/// All items of a field in their natural order, for a field that had none listed.
fn fill_items(pivot: &mut Pivot, field: usize) {
    if !pivot.fields[field].items.is_empty() {
        return;
    }
    let own = &pivot.cache.fields[field];
    let shown = own.shown_items();
    let mut items: Vec<PivotItem> = (0..shown.len() as u32).map(PivotItem::new).collect();
    let is_stepped = own
        .group
        .as_ref()
        .is_some_and(|g| matches!(g.kind, GroupKind::Steps(_)));
    if !is_stepped {
        items
            .sort_by(|a, b| compare_items(&shown[a.item as usize], &shown[b.item as usize], false));
    }
    pivot.fields[field].items = items;
}

/// Hides all items but one, when there is one.
fn show_only(field: &mut PivotField, only: Option<u32>) {
    if let Some(only) = only {
        for item in &mut field.items {
            item.hidden = item.item != only;
        }
    }
}

/// Puts fields among the rows, columns, and filters, and takes them away from where they were.
fn place_fields(pivot: &mut Pivot, wish: &Wish) -> Result<(), String> {
    let get =
        |names: &Option<Vec<String>>| names.as_ref().map(|names| axes(pivot, names)).transpose();
    let (rows, columns) = (get(&wish.rows)?, get(&wish.columns)?);
    let filters = get(&wish.filters)?;
    if filters.as_ref().is_some_and(|f| f.contains(&Axis::Values)) {
        return Err(
            "The names of the values can be in the rows or the columns, not in the filters.".into(),
        );
    }
    let given: Vec<Axis> = [&rows, &columns, &filters]
        .into_iter()
        .flatten()
        .flatten()
        .copied()
        .collect();
    for (at, axis) in given.iter().enumerate() {
        if given[..at].contains(axis) {
            let name = match axis {
                Axis::Field(field) => pivot.field_name(*field),
                Axis::Values => VALUES_NAME.into(),
            };
            return Err(format!(
                "\"{name}\" can only be in one place: the rows, the columns, or the filters."
            ));
        }
    }
    let before: Vec<bool> = (0..pivot.fields.len())
        .map(|f| pivot.is_on_axis(f))
        .collect();
    let old_pages = pivot.pages.clone();
    pivot.rows.retain(|a| !given.contains(a));
    pivot.columns.retain(|a| !given.contains(a));
    pivot
        .pages
        .retain(|p| !given.contains(&Axis::Field(p.field)));
    if let Some(rows) = rows {
        // The names of the values stay where they were when nothing is said about them.
        let keeps = pivot.rows.contains(&Axis::Values);
        pivot.rows = rows;
        if keeps {
            pivot.rows.push(Axis::Values);
        }
    }
    if let Some(columns) = columns {
        let keeps = pivot.columns.contains(&Axis::Values);
        pivot.columns = columns;
        if keeps {
            pivot.columns.push(Axis::Values);
        }
    }
    if let Some(filters) = filters {
        let page = |axis: Axis| match axis {
            Axis::Field(field) => {
                let known = old_pages.iter().find(|p| p.field == field);
                Some(known.cloned().unwrap_or(Page { field, item: None }))
            }
            Axis::Values => None,
        };
        pivot.pages = filters.into_iter().filter_map(page).collect();
    }
    for (field, was_on_axis) in before.into_iter().enumerate() {
        let is_page = pivot.pages.iter().any(|p| p.field == field);
        match (was_on_axis, pivot.is_on_axis(field)) {
            (false, true) => {
                let (compact, outline) = (pivot.compact, pivot.outline);
                let own = &mut pivot.fields[field];
                own.compact = compact;
                own.outline = outline;
                if own.order == Order::Manual && own.items.is_empty() {
                    own.order = Order::Ascending;
                }
                fill_items(pivot, field);
            }
            (true, false) => {
                let page = old_pages.iter().find(|p| p.field == field);
                if pivot.sliced.contains(&field) {
                    // Its slicer goes on filtering by it.
                    show_only(&mut pivot.fields[field], page.and_then(|p| p.item));
                    pivot
                        .filters
                        .retain(|f| f.field != field || !f.kind.needs_value());
                } else {
                    pivot.fields[field].items.clear();
                    pivot.filters.retain(|f| f.field != field);
                }
                pivot.fields[field].order_by = None;
                pivot.fields[field].order_in.clear();
            }
            (true, true) => {
                // One chosen item of a filter stays chosen as the only one that is shown.
                let old = old_pages.iter().find(|p| p.field == field);
                let only = old.and_then(|p| p.item).filter(|_| !is_page);
                show_only(&mut pivot.fields[field], only);
            }
            (false, false) => {}
        }
        if is_page {
            let own = &mut pivot.fields[field];
            own.several |= own.items.iter().any(|i| i.hidden);
            let is_sliced = pivot.sliced.contains(&field);
            pivot
                .filters
                .retain(|f| f.field != field || is_sliced && f.kind.is_by_date());
        }
    }
    Ok(())
}

/// The names of several values need a place, and a single one has its name in a heading.
fn place_values(pivot: &mut Pivot) {
    let is_values = |a: &Axis| *a == Axis::Values;
    if pivot.data.len() < 2 {
        pivot.rows.retain(|a| !is_values(a));
        pivot.columns.retain(|a| !is_values(a));
    } else if !pivot.rows.iter().chain(&pivot.columns).any(is_values) {
        pivot.columns.push(Axis::Values);
    }
}

/// Whether a field is added up or counted when nobody says how.
pub fn usual_function(cache: &Cache, field: usize) -> Function {
    let field = &cache.fields[field];
    if field.formula.is_some() {
        return Function::Sum;
    }
    let items = if field.is_stored {
        &field.items[..]
    } else {
        field.shown_items()
    };
    let has_number = items.iter().any(|i| matches!(i, Item::Number(_)));
    let only = items
        .iter()
        .all(|i| matches!(i, Item::Number(_) | Item::Blank));
    if has_number && only {
        Function::Sum
    } else {
        Function::Count
    }
}

/// The name Excel gives a value, with a number when it is taken.
fn value_name(function: Function, field: &str, used: &[DataField], cache: &Cache) -> Arc<str> {
    let name = format!("{} of {field}", function.caption());
    let is_free = |name: &str| {
        let lower = name.to_lowercase();
        !used.iter().any(|d| d.name.to_lowercase() == lower) && cache.field(name).is_none()
    };
    let mut free = name.clone();
    let mut count = 1;
    while !is_free(&free) {
        count += 1;
        free = format!("{name}{count}");
    }
    free.into()
}

fn place_data(pivot: &mut Pivot, values: &[ValueWish]) -> Result<(), String> {
    let old = std::mem::take(&mut pivot.data);
    let mut new: Vec<DataField> = Vec::new();
    for value in values {
        let full = match value {
            ValueWish::Name(name) => {
                let lower = name.to_lowercase();
                if let Some(known) = old.iter().find(|d| d.name.to_lowercase() == lower)
                    && !new.contains(known)
                {
                    new.push(known.clone());
                    continue;
                }
                &FullValue {
                    field: name.clone(),
                    ..FullValue::default()
                }
            }
            ValueWish::Full(full) => full,
        };
        let field = find(pivot, &full.field)?;
        let function = match &full.function {
            Some(name) => Some(Function::parse_op(name).ok_or_else(|| {
                let names = Function::NAMES.iter().map(|n| n.3.to_owned());
                format!(
                    "There is no function \"{name}\". Use one of {}.",
                    list(names)
                )
            })?),
            None => None,
        };
        let is_named = |d: &&DataField| full.name.as_deref().is_some_and(|n| *n == *d.name);
        let known = old
            .iter()
            .find(is_named)
            .filter(|d| d.field == field)
            .or_else(|| {
                let same =
                    |d: &&DataField| d.field == field && function.is_none_or(|f| f == d.function);
                old.iter().find(same).filter(|_| full.name.is_none())
            })
            .or_else(|| {
                // Another function in the same place keeps the look and the order.
                let same = |d: &&DataField| d.field == field && full.name.is_none();
                old.get(new.len()).filter(same)
            });
        let known = known.filter(|k| !new.iter().any(|n| n.name == k.name));
        let is_calculated = pivot.cache.fields[field].formula.is_some();
        let function = if is_calculated {
            Function::Sum
        } else {
            function
                .or(known.map(|k| k.function))
                .unwrap_or_else(|| usual_function(&pivot.cache, field))
        };
        let name = match (&full.name, known) {
            (Some(name), _) => {
                let lower = name.trim_end().to_lowercase();
                if name.trim().is_empty() {
                    return Err("A value needs a name.".into());
                }
                if new.iter().any(|d| d.name.to_lowercase() == lower) {
                    return Err(format!("Two values cannot both have the name \"{name}\"."));
                }
                let is_field = |f: &CacheField| f.name.to_lowercase() == name.to_lowercase();
                if pivot.cache.fields.iter().any(is_field) {
                    return Err(format!(
                        "A value cannot have the name of a field, \"{name}\". Choose another name."
                    ));
                }
                name.as_str().into()
            }
            (None, Some(known)) if known.function == function => known.name.clone(),
            _ => value_name(function, &pivot.field_name(field), &new, &pivot.cache),
        };
        let mut own = known.cloned().unwrap_or(DataField {
            field,
            name: name.clone(),
            function,
            show_as: ShowAs::Normal,
            base_field: 0,
            base_item: BaseItem::Item(0),
            format: None,
        });
        own.name = name;
        own.function = function;
        show_as(pivot, &mut own, full)?;
        if let Some(format) = &full.number_format {
            own.format = format.as_deref().map(Arc::from);
        }
        new.push(own);
    }
    // What points to a value by its number follows it.
    let moved = |at: usize| {
        let was = old.get(at)?;
        let by_name = new.iter().position(|d| d.name == was.name);
        by_name.or_else(|| new.get(at).filter(|d| d.field == was.field).map(|_| at))
    };
    for field in &mut pivot.fields {
        field.order_by = field.order_by.and_then(moved);
    }
    pivot
        .filters
        .retain_mut(|filter| match moved(filter.measure) {
            Some(at) => {
                filter.measure = at;
                true
            }
            None => !filter.kind.needs_value(),
        });
    pivot.data = new;
    Ok(())
}

fn show_as(pivot: &mut Pivot, own: &mut DataField, wish: &FullValue) -> Result<(), String> {
    let before = own.show_as;
    if let Some(name) = &wish.show_as {
        own.show_as = ShowAs::parse_op(name).ok_or_else(|| {
            let names = ShowAs::NAMES.iter().map(|n| n.2.to_owned());
            format!(
                "Values cannot be shown as \"{name}\". Use one of {}.",
                list(names)
            )
        })?;
    }
    let is_new = own.show_as != before;
    if let Some(name) = &wish.base_field {
        own.base_field = find(pivot, name)?;
    } else if is_new && own.show_as.needs_field() {
        let first = pivot.rows.iter().chain(&pivot.columns);
        let first = first.copied().find_map(|a| match a {
            Axis::Field(field) => Some(field),
            Axis::Values => None,
        });
        own.base_field = first
            .ok_or("Comparing values needs a field in the rows or columns. Put one there first.")?;
    }
    if own.show_as.needs_field() {
        let base = Axis::Field(own.base_field);
        if !pivot.rows.contains(&base) && !pivot.columns.contains(&base) {
            return Err(format!(
                "\"{}\" has to be in the rows or columns to compare values with it.",
                pivot.field_name(own.base_field)
            ));
        }
    }
    if let Some(item) = &wish.base_item {
        let name = item.text();
        own.base_item = match name.to_lowercase().as_str() {
            "previous" => BaseItem::Previous,
            "next" => BaseItem::Next,
            _ => {
                fill_items(pivot, own.base_field);
                let place = item_places(pivot, own.base_field, std::slice::from_ref(item))?[0];
                BaseItem::Item(pivot.fields[own.base_field].items[place].item)
            }
        };
    } else if is_new && own.show_as.needs_item() {
        own.base_item = BaseItem::Previous;
    }
    if is_new && wish.number_format.is_none() {
        let is_percent = own.format.as_deref() == Some(PERCENT);
        if own.show_as.is_percent() {
            own.format = Some(PERCENT.into());
        } else if is_percent {
            own.format = None;
        }
    }
    Ok(())
}

fn item_places(pivot: &Pivot, field: usize, labels: &[Label]) -> Result<Vec<usize>, String> {
    let names: Vec<String> = pivot.fields[field]
        .items
        .iter()
        .map(|i| item_name(pivot, field, i).to_lowercase())
        .collect();
    let own = pivot.cache.fields[field].shown_items();
    labels
        .iter()
        .map(|label| {
            let name = label.text();
            let lower = name.to_lowercase();
            let by_name = names.iter().position(|n| *n == lower);
            let by_value = || {
                let Label::Number(wanted) = label else {
                    return None;
                };
                pivot.fields[field].items.iter().position(|i| {
                    matches!(own.get(i.item as usize), Some(Item::Number(v) | Item::Date(v)) if v == wanted)
                })
            };
            by_name.or_else(by_value).ok_or_else(|| {
                let known = pivot.fields[field]
                    .items
                    .iter()
                    .filter(|i| !i.gone)
                    .map(|i| item_name(pivot, field, i));
                format!(
                    "\"{}\" has no item \"{name}\". Its items are {}.",
                    pivot.field_name(field),
                    list(known)
                )
            })
        })
        .collect()
}

fn change_field(pivot: &mut Pivot, name: &str, wish: &FieldWish) -> Result<(), String> {
    let field = find(pivot, name)?;
    change_form(&mut pivot.fields[field], wish)?;
    if let Some(caption) = &wish.caption {
        let taken = caption
            .as_ref()
            .and_then(|c| pivot.field(c))
            .is_some_and(|f| f != field);
        if taken {
            return Err(format!(
                "Another field already has the name \"{}\".",
                caption.as_deref().unwrap_or_default()
            ));
        }
        pivot.fields[field].caption = caption
            .as_deref()
            .filter(|c| !c.trim().is_empty() && **c != *pivot.cache.fields[field].name)
            .map(Arc::from);
    }
    if let Some(subtotals) = &wish.subtotals {
        let own = &mut pivot.fields[field];
        match subtotals {
            Subtotals::Flag(on) => {
                own.default_subtotal = *on;
                own.subtotals.clear();
            }
            Subtotals::Functions(names) => {
                own.subtotals = names
                    .iter()
                    .map(|n| {
                        Function::parse_op(n)
                            .ok_or_else(|| format!("There is no function \"{n}\"."))
                    })
                    .collect::<Result<_, _>>()?;
                own.default_subtotal = false;
            }
        }
    }
    if let Some(show) = wish.show_empty {
        pivot.fields[field].show_empty = show;
    }
    if let Some(items) = &wish.calculated {
        super::items::change(pivot, field, items)?;
        settle_calculated(pivot, field);
    }
    let needs_items = wish.show.is_some()
        || wish.hide.is_some()
        || wish.order.is_some()
        || wish.collapsed.is_some()
        || wish.sort.is_some()
        || wish.sort_by.is_some()
        || wish.sort_in.is_some()
        || wish.filter.is_some();
    if !needs_items {
        return Ok(());
    }
    if !pivot.can_filter(field) {
        return Err(format!(
            "\"{name}\" is not in the rows, columns, or filters. Put it there first."
        ));
    }
    fill_items(pivot, field);
    if let Some(sort) = &wish.sort {
        let own = &mut pivot.fields[field];
        own.order = match sort.as_str() {
            "ascending" => Order::Ascending,
            "descending" => Order::Descending,
            "manual" => Order::Manual,
            _ => return Err("\"sort\" is \"ascending\", \"descending\", or \"manual\".".into()),
        };
        own.order_by = own
            .order_by
            .filter(|_| own.order != Order::Manual && wish.sort_by.is_some());
    }
    if let Some(by) = &wish.sort_by {
        let by = by.as_deref();
        let at = by.map(|by| filter::value_named(pivot, Some(by)));
        let at = at.transpose()?;
        let own = &mut pivot.fields[field];
        own.order_by = at;
        if own.order == Order::Manual && at.is_some() {
            own.order = Order::Descending;
        }
    }
    if wish.sort.is_some() || wish.sort_by.is_some() || wish.sort_in.is_some() {
        pivot.fields[field].order_in = match &wish.sort_in {
            Some(within) => one_line(pivot, field, within)?,
            None => Vec::new(),
        };
    }
    if let Some(order) = &wish.order {
        let places = item_places(pivot, field, order)?;
        let own = &mut pivot.fields[field];
        own.order = Order::Manual;
        own.order_by = None;
        own.order_in.clear();
        let first: Vec<PivotItem> = places.iter().map(|p| own.items[*p].clone()).collect();
        let mut at = 0;
        own.items.retain(|_| {
            at += 1;
            !places.contains(&(at - 1))
        });
        own.items.splice(0..0, first);
    }
    let hidden = match (&wish.show, &wish.hide) {
        (Some(_), Some(_)) => return Err("Give \"show\" or \"hide\", not both.".into()),
        (Some(show), None) if show.is_empty() => Some(vec![false; pivot.fields[field].items.len()]),
        (Some(show), None) => {
            let mut hidden = vec![true; pivot.fields[field].items.len()];
            for place in item_places(pivot, field, show)? {
                hidden[place] = false;
            }
            Some(hidden)
        }
        (None, Some(hide)) => {
            let mut hidden = vec![false; pivot.fields[field].items.len()];
            for place in item_places(pivot, field, hide)? {
                hidden[place] = true;
            }
            Some(hidden)
        }
        (None, None) => None,
    };
    if let Some(hidden) = &hidden {
        choose(pivot, field, hidden)?;
    }
    if let Some(filters) = &wish.filter {
        filter::set(pivot, field, filters.as_ref())?;
        if hidden.is_none() && filters.is_some() {
            // A new filter starts from all items, as in Excel.
            for item in &mut pivot.fields[field].items {
                item.hidden = false;
            }
        }
    }
    match &wish.collapsed {
        None => {}
        Some(Collapsed::All(all)) => {
            for item in &mut pivot.fields[field].items {
                item.collapsed = *all;
            }
        }
        Some(Collapsed::Items(items)) => {
            let places = item_places(pivot, field, items)?;
            for (at, item) in pivot.fields[field].items.iter_mut().enumerate() {
                item.collapsed = places.contains(&at);
            }
        }
    }
    Ok(())
}

/// Lists new calculated items in the table, so that the same change can already choose them.
fn settle_calculated(pivot: &mut Pivot, field: usize) {
    if pivot.fields[field].items.is_empty() {
        return;
    }
    for own in &pivot.cache.calculated {
        let items = &mut pivot.fields[field].items;
        if own.field == field && !items.iter().any(|i| i.item == own.item) {
            items.push(PivotItem::new(own.item));
        }
    }
}

/// The column or row that gives the order, from the outside in.
fn one_line(
    pivot: &mut Pivot,
    field: usize,
    within: &BTreeMap<String, Label>,
) -> Result<Vec<(usize, u32)>, String> {
    if within.is_empty() {
        return Ok(Vec::new());
    }
    if pivot.fields[field].order_by.is_none() {
        return Err("Say which value to sort by as \"sort_by\".".into());
    }
    let is_row = pivot.rows.contains(&Axis::Field(field));
    let other = if is_row { &pivot.columns } else { &pivot.rows };
    let levels: Vec<usize> = fields_of(other);
    let mut items = vec![None; levels.len()];
    for (name, label) in within {
        let own = find(pivot, name)?;
        let level = levels.iter().position(|f| *f == own).ok_or_else(|| {
            let names = levels.iter().map(|f| pivot.field_name(*f).to_string());
            let place = if is_row { "columns" } else { "rows" };
            format!(
                "\"{name}\" is not in the {place}. Fields there are {}.",
                list(names)
            )
        })?;
        fill_items(pivot, own);
        let place = item_places(pivot, own, std::slice::from_ref(label))?[0];
        items[level] = Some((own, pivot.fields[own].items[place].item));
    }
    let given: Vec<(usize, u32)> = items.iter().map_while(|i| *i).collect();
    if given.len() < within.len() {
        let missing = pivot.field_name(levels[given.len()]);
        return Err(format!(
            "Name an item of \"{missing}\" as well, because it stands outside of the others."
        ));
    }
    Ok(given)
}

fn fields_of(axis: &[Axis]) -> Vec<usize> {
    let field = |a: &Axis| match a {
        Axis::Field(field) => Some(*field),
        Axis::Values => None,
    };
    axis.iter().filter_map(field).collect()
}

/// Goes back to the order of the totals when the column that gave the order is no longer there.
fn check_orders(pivot: &mut Pivot) {
    let (rows, columns) = (fields_of(&pivot.rows), fields_of(&pivot.columns));
    for (index, field) in pivot.fields.iter_mut().enumerate() {
        let other = if rows.contains(&index) {
            &columns
        } else {
            &rows
        };
        let within = field.order_in.iter().map(|o| o.0);
        if field.order_by.is_none() || !other.iter().copied().take(field.order_in.len()).eq(within)
        {
            field.order_in.clear();
        }
    }
}

/// Hides items of a field, or chooses the item of a filter.
fn choose(pivot: &mut Pivot, field: usize, hidden: &[bool]) -> Result<(), String> {
    if !hidden.contains(&false) {
        return Err(format!(
            "At least one item of \"{}\" has to be shown.",
            pivot.field_name(field)
        ));
    }
    let own = &mut pivot.fields[field];
    let page = pivot.pages.iter_mut().find(|p| p.field == field);
    let shown: Vec<usize> = (0..hidden.len()).filter(|i| !hidden[*i]).collect();
    let is_single = page.is_some() && shown.len() == 1 && hidden.len() > 1;
    if let Some(page) = page {
        page.item = is_single.then(|| own.items[shown[0]].item);
        own.several = !is_single && hidden.contains(&true);
    }
    for (item, hidden) in own.items.iter_mut().zip(hidden) {
        item.hidden = *hidden && !is_single;
    }
    // A choice by hand replaces filters by name or value.
    pivot.filters.retain(|f| f.field != field);
    Ok(())
}

/// Chooses the items of a field that another pivot table of the same data has chosen. Returns whether
/// that changes anything.
pub fn choose_like(pivot: &mut Pivot, field: usize, other: &Pivot) -> Result<bool, String> {
    fill_items(pivot, field);
    let items = other.fields[field].items.iter();
    let chosen: HashMap<u32, bool> = items.map(|i| (i.item, other.is_chosen(field, i))).collect();
    let own = &pivot.fields[field].items;
    let is_chosen: Vec<bool> = own.iter().map(|i| pivot.is_chosen(field, i)).collect();
    let hidden: Vec<bool> = own
        .iter()
        .zip(&is_chosen)
        .map(|(item, was)| !chosen.get(&item.item).unwrap_or(was))
        .collect();
    if is_chosen
        .iter()
        .zip(&hidden)
        .all(|(was, hides)| was != hides)
    {
        return Ok(false);
    }
    choose(pivot, field, &hidden)?;
    Ok(true)
}

/// Lets all items of a field in again that is nowhere in the table and no longer has a slicer.
pub fn let_go(pivot: &mut Pivot, field: usize) {
    if !pivot.is_on_axis(field) && !pivot.sliced.contains(&field) {
        pivot.fields[field].items.clear();
    }
    let is_placed = |axis: &[Axis]| axis.contains(&Axis::Field(field));
    if !is_placed(&pivot.rows) && !is_placed(&pivot.columns) {
        pivot.filters.retain(|f| f.field != field);
    }
}

fn free_field_name(cache: &Cache, name: &str) -> Arc<str> {
    let mut free = name.to_owned();
    let mut count = 1;
    while cache.field(&free).is_some() {
        count += 1;
        free = format!("{name}{count}");
    }
    free.into()
}

/// Adds a field to the cache that the source does not have.
fn add_field(pivot: &mut Pivot, field: CacheField) -> usize {
    let cache = Arc::make_mut(&mut pivot.cache);
    cache.fields.push(field);
    pivot.fields.push(PivotField {
        compact: pivot.compact,
        outline: pivot.outline,
        order: Order::Ascending,
        ..PivotField::default()
    });
    cache.fields.len() - 1
}

/// Puts new fields in front of the field they group.
fn put_before(pivot: &mut Pivot, field: usize, new: &[usize]) {
    for axis in [&mut pivot.rows, &mut pivot.columns] {
        if let Some(at) = axis.iter().position(|a| *a == Axis::Field(field)) {
            axis.splice(at..at, new.iter().map(|f| Axis::Field(*f)));
        }
    }
    for index in new {
        fill_items(pivot, *index);
    }
}

fn ungroup(pivot: &mut Pivot, field: usize) {
    let base = pivot.cache.fields[field]
        .group
        .as_ref()
        .map_or(field, |g| g.base);
    // Other pivot tables may use the fields that group this one, so those only leave this table.
    let groups: Vec<usize> = (0..pivot.cache.fields.len())
        .filter(|f| {
            *f != base
                && pivot.cache.fields[*f]
                    .group
                    .as_ref()
                    .is_some_and(|g| g.base == base)
        })
        .collect();
    let was_there = pivot.is_on_axis(base);
    let is_group = |a: &Axis| matches!(a, Axis::Field(f) if groups.contains(f));
    for axis in [&mut pivot.rows, &mut pivot.columns] {
        if !was_there && let Some(at) = axis.iter().position(is_group) {
            axis[at] = Axis::Field(base);
        }
        axis.retain(|a| !is_group(a));
    }
    pivot.pages.retain(|p| !groups.contains(&p.field));
    for group in groups {
        pivot.fields[group].items.clear();
    }
    if pivot.cache.fields[base].group.is_some() {
        Arc::make_mut(&mut pivot.cache).fields[base].group = None;
    }
    pivot.fields[base].items.clear();
    if pivot.is_on_axis(base) {
        fill_items(pivot, base);
    }
}

fn group(pivot: &mut Pivot, name: &str, wish: Option<&GroupWish>) -> Result<(), String> {
    let field = find(pivot, name)?;
    ungroup(pivot, field);
    let Some(wish) = wish else { return Ok(()) };
    let field = pivot.cache.fields[field]
        .group
        .as_ref()
        .map_or(field, |g| g.base);
    let own = &pivot.cache.fields[field];
    if !own.is_stored {
        return Err(format!("\"{name}\" cannot be grouped."));
    }
    if let Some(groups) = &wish.groups {
        return pick_groups(pivot, field, groups);
    }
    let of_kind = |test: fn(&Item) -> bool| {
        own.items.iter().any(test) && own.items.iter().all(|i| test(i) || *i == Item::Blank)
    };
    let is_date = of_kind(|i| matches!(i, Item::Date(_)));
    let is_number = of_kind(|i| matches!(i, Item::Number(_)));
    let end = |label: &Option<Label>| {
        let read = |label: &Label| {
            if is_date {
                super::filter::date(label, pivot.date1904)
            } else {
                super::filter::number(label)
            }
        };
        label.as_ref().map(read).transpose()
    };
    let (start, stop) = (end(&wish.start)?, end(&wish.end)?);
    let steps = |by: GroupBy, interval: f64| Steps {
        by,
        start: start.unwrap_or(0.0),
        end: stop.unwrap_or(0.0),
        interval,
        auto_start: wish.start.is_none(),
        auto_end: wish.end.is_none(),
    };
    let mut kinds: Vec<Steps> = match &wish.by {
        Some(GroupSize::Step(size)) if *size > 0.0 && is_number => {
            vec![steps(GroupBy::Range, *size)]
        }
        Some(GroupSize::Step(size)) if *size >= 1.0 && is_date => {
            vec![steps(GroupBy::Days, size.floor())]
        }
        Some(GroupSize::One(name)) if is_date => vec![steps(date_step(name)?, 1.0)],
        Some(GroupSize::Several(names)) if is_date && !names.is_empty() => names
            .iter()
            .map(|name| Ok(steps(date_step(name)?, 1.0)))
            .collect::<Result<_, String>>()?,
        _ if is_date => {
            return Err("Dates are grouped with \"by\": \"months\", \"quarters\", \"years\", \"days\", \"hours\", \"minutes\", or \"seconds\", several of them, or a number of days.".into());
        }
        _ if is_number => {
            return Err("Numbers are grouped with \"by\": the size of each step.".into());
        }
        _ => {
            return Err(format!(
                "\"{name}\" has other values than dates or numbers. Give \"groups\" with a name and the items of each group."
            ));
        }
    };
    kinds.sort_by_key(|s| GroupBy::NAMES.iter().position(|n| n.1 == s.by));
    kinds.dedup_by_key(|s| s.by);
    let items = own.items.clone();
    let date1904 = pivot.date1904;
    let base_name = own.name.clone();
    let mut made = Vec::new();
    for (at, steps) in kinds.into_iter().enumerate() {
        let mut fitted = steps.clone();
        super::group::fit(&mut fitted, &items);
        if fitted.end < fitted.start || super::group::is_too_fine(&fitted) {
            return Err("These steps would make too many groups. Use larger ones.".into());
        }
        let title = match steps.by {
            GroupBy::Years => "Years",
            GroupBy::Quarters => "Quarters",
            GroupBy::Months => "Months",
            GroupBy::Days => "Days",
            GroupBy::Hours => "Hours",
            _ => "Minutes",
        };
        let mut group = Group {
            base: field,
            kind: GroupKind::Steps(steps),
            items: Vec::new(),
        };
        refill(&mut group, &items, date1904);
        let group_kind = group.kind.clone();
        if at == 0 {
            Arc::make_mut(&mut pivot.cache).fields[field].group = Some(group);
            continue;
        }
        // A field that was made for this before is used again.
        let known = (0..pivot.fields.len()).find(|f| {
            let group = pivot.cache.fields[*f].group.as_ref();
            *f != field
                && !pivot.is_on_axis(*f)
                && group.is_some_and(|g| {
                    g.base == field
                        && matches!((&g.kind, &group_kind), (GroupKind::Steps(old), GroupKind::Steps(new)) if old.by == new.by)
                })
        });
        if let Some(known) = known {
            Arc::make_mut(&mut pivot.cache).fields[known].group = Some(group);
            made.push(known);
            continue;
        }
        let name = free_field_name(&pivot.cache, &format!("{title} ({base_name})"));
        made.push(add_field(
            pivot,
            CacheField {
                name,
                items: Vec::new(),
                format: "General".into(),
                formula: None,
                group: Some(group),
                is_stored: false,
                lists_items: false,
            },
        ));
    }
    pivot.fields[field].items.clear();
    // The largest step stands outside of the others.
    made.reverse();
    put_before(pivot, field, &made);
    if pivot.is_on_axis(field) {
        fill_items(pivot, field);
    }
    Ok(())
}

fn date_step(name: &str) -> Result<GroupBy, String> {
    GroupBy::parse(name)
        .filter(|by| *by != GroupBy::Range)
        .ok_or_else(|| {
            let names = GroupBy::NAMES[1..].iter().map(|n| n.0.to_owned());
            format!(
                "Dates cannot be grouped by \"{name}\". Use one of {}.",
                list(names)
            )
        })
}

fn pick_groups(
    pivot: &mut Pivot,
    field: usize,
    groups: &BTreeMap<String, Vec<Label>>,
) -> Result<(), String> {
    fill_items(pivot, field);
    let own = &pivot.cache.fields[field];
    let count = own.items.len();
    let mut places: Vec<Option<u32>> = vec![None; count];
    let mut list = Interner::default();
    for (name, items) in groups {
        let number = list.number(Item::Text(name.as_str().into()));
        for place in item_places(pivot, field, items)? {
            let item = pivot.fields[field].items[place].item as usize;
            if places[item].replace(number).is_some() {
                return Err(format!(
                    "An item can only be in one group, and one is in \"{name}\" and another."
                ));
            }
        }
    }
    let places = places
        .into_iter()
        .zip(&own.items)
        .map(|(place, item)| place.unwrap_or_else(|| list.number(item.clone())))
        .collect();
    let name = free_field_name(&pivot.cache, &format!("{}2", own.name));
    let new = CacheField {
        name,
        items: Vec::new(),
        format: "General".into(),
        formula: None,
        group: Some(Group {
            base: field,
            kind: GroupKind::Picked(places),
            items: list.items,
        }),
        is_stored: false,
        lists_items: false,
    };
    let new = add_field(pivot, new);
    put_before(pivot, field, &[new]);
    Ok(())
}

fn add_calculated(pivot: &mut Pivot, name: &str, formula: &str) -> Result<(), String> {
    let known = pivot.field(name);
    let own = known.filter(|f| pivot.cache.fields[*f].formula.is_some());
    if name.trim().is_empty() || known.is_some() && own.is_none() {
        return Err(format!(
            "There already is a field \"{name}\", or the name is empty."
        ));
    }
    let formula = formula.trim().trim_start_matches('=').trim();
    if formula.is_empty() {
        return Err(format!("The calculated field \"{name}\" needs a formula."));
    }
    if let Some(unknown) = super::values::unknown_name(&pivot.cache, formula) {
        return Err(unknown_field(pivot, &unknown));
    }
    if let Some(own) = own {
        let fields = &mut Arc::make_mut(&mut pivot.cache).fields;
        fields[own].formula = Some(formula.to_owned());
        return Ok(());
    }
    add_field(
        pivot,
        CacheField {
            name: name.trim().into(),
            items: Vec::new(),
            format: "General".into(),
            formula: Some(formula.to_owned()),
            group: None,
            is_stored: false,
            lists_items: false,
        },
    );
    Ok(())
}

/// Applies a wish. Fields may be added to the cache, always at the end.
pub fn apply(pivot: &mut Pivot, wish: &Wish) -> Result<(), String> {
    for (name, formula) in &wish.calculated {
        // Those that go are taken out of the shared data before this.
        if let Some(formula) = formula {
            add_calculated(pivot, name, formula)?;
        }
    }
    if let Some(layout) = &wish.layout {
        let (compact, outline) = form(layout)?;
        pivot.compact = compact;
        pivot.outline = outline;
        for field in &mut pivot.fields {
            field.compact = compact;
            field.outline = outline;
        }
    }
    place_fields(pivot, wish)?;
    for at in 0..pivot.sliced.len() {
        fill_items(pivot, pivot.sliced[at]);
    }
    for (name, field) in &wish.fields {
        if let Some(wish) = &field.group {
            group(pivot, name, wish.as_ref())?;
        }
    }
    if let Some(values) = &wish.values {
        place_data(pivot, values)?;
    }
    place_values(pivot);
    for (name, field) in &wish.fields {
        change_field(pivot, name, field)?;
    }
    if let Some(on) = wish.total_row {
        pivot.total_row = on;
    }
    pivot.merge_labels = wish.merge_labels.unwrap_or(pivot.merge_labels);
    if let Some(on) = wish.total_column {
        pivot.total_column = on;
    }
    if let Some(place) = &wish.subtotals {
        let (on, top) = match place.as_str() {
            "none" => (false, None),
            "top" => (true, Some(true)),
            "bottom" => (true, Some(false)),
            _ => return Err("\"subtotals\" is \"none\", \"top\", or \"bottom\".".into()),
        };
        for field in &mut pivot.fields {
            field.default_subtotal = on;
            field.subtotals.clear();
            field.subtotal_on_top = top.unwrap_or(field.subtotal_on_top);
        }
    }
    for field in &mut pivot.fields {
        field.repeat_labels = wish.repeat_labels.unwrap_or(field.repeat_labels);
        field.blank_line = wish.blank_lines.unwrap_or(field.blank_line);
    }
    if let Some(style) = &wish.style {
        let is_known = style.is_empty() || super::looks::is_known(style);
        if !is_known && pivot.style.name.as_deref() != Some(style) {
            return Err(format!(
                "There is no pivot table style \"{style}\". Use names such as \"PivotStyleLight16\" or \"PivotStyleMedium2\"."
            ));
        }
        pivot.style.name = (!style.is_empty()).then(|| style.as_str().into());
    }
    check_orders(pivot);
    pivot.style.row_stripes = wish.row_stripes.unwrap_or(pivot.style.row_stripes);
    pivot.style.column_stripes = wish.column_stripes.unwrap_or(pivot.style.column_stripes);
    // Values that are compared with a field need it in the table.
    for at in 0..pivot.data.len() {
        let base = Axis::Field(pivot.data[at].base_field);
        let is_there = pivot.rows.contains(&base) || pivot.columns.contains(&base);
        if pivot.data[at].show_as.needs_field() && !is_there {
            let own = &mut pivot.data[at];
            own.show_as = ShowAs::Normal;
            own.format = own.format.take().filter(|f| **f != *PERCENT);
        }
    }
    Ok(())
}

/// Moves a pivot table to a cache whose fields have other numbers. Returns the names of the fields
/// it used that are gone.
pub fn rebase(
    pivot: &Pivot,
    cache: Arc<Cache>,
    origin: &[Option<usize>],
    moved: &[Option<Vec<Option<u32>>>],
) -> (Pivot, Vec<String>) {
    let place = |old: usize| origin.iter().position(|o| *o == Some(old));
    let mut gone = Vec::new();
    let mut lost = |field: usize| {
        let name = pivot.field_name(field).to_string();
        if !gone.contains(&name) {
            gone.push(name);
        }
    };
    let mut new = pivot.clone();
    new.fields = origin
        .iter()
        .enumerate()
        .map(|(at, old)| {
            let Some(old) = old.and_then(|o| pivot.fields.get(o)) else {
                return PivotField {
                    compact: pivot.compact,
                    outline: pivot.outline,
                    ..PivotField::default()
                };
            };
            let mut field = old.clone();
            if let Some(Some(moved)) = moved.get(at) {
                // Two items can turn out to be the same one.
                let mut known = HashSet::new();
                field.items.retain_mut(|item| {
                    let to = moved.get(item.item as usize).copied().flatten();
                    item.item = to.unwrap_or(item.item);
                    to.is_some_and(|to| known.insert(to))
                });
            }
            field
        })
        .collect();
    for axis in [&mut new.rows, &mut new.columns] {
        axis.retain_mut(|a| {
            let Axis::Field(field) = a else { return true };
            match place(*field) {
                Some(to) => {
                    *field = to;
                    true
                }
                None => {
                    lost(*field);
                    false
                }
            }
        });
    }
    new.pages.retain_mut(|page| match place(page.field) {
        Some(to) => {
            if let (Some(item), Some(Some(moved))) = (page.item, moved.get(to)) {
                page.item = moved.get(item as usize).copied().flatten();
            }
            page.field = to;
            true
        }
        None => {
            lost(page.field);
            false
        }
    });
    let mut kept = Vec::new();
    for (at, data) in pivot.data.iter().enumerate() {
        let Some(field) = place(data.field) else {
            lost(data.field);
            continue;
        };
        let mut data = data.clone();
        data.field = field;
        match place(data.base_field) {
            Some(base) => {
                if let (BaseItem::Item(item), Some(Some(moved))) = (data.base_item, moved.get(base))
                {
                    let to = moved.get(item as usize).copied().flatten();
                    data.base_item = to.map_or(BaseItem::Previous, BaseItem::Item);
                }
                data.base_field = base;
            }
            None => {
                data.base_field = 0;
                data.show_as = ShowAs::Normal;
            }
        }
        kept.push((at, data));
    }
    let data_place = |old: usize| kept.iter().position(|k| k.0 == old);
    for field in &mut new.fields {
        field.order_by = field.order_by.and_then(data_place);
        for (other, item) in &mut field.order_in {
            let to = place(*other).and_then(|to| {
                let item = match moved.get(to) {
                    Some(Some(moved)) => moved.get(*item as usize).copied().flatten()?,
                    _ => *item,
                };
                Some((to, item))
            });
            let Some(to) = to else {
                field.order_in.clear();
                break;
            };
            (*other, *item) = to;
        }
    }
    new.filters.retain_mut(|filter| {
        let is_free = !filter.kind.needs_value();
        match (place(filter.field), data_place(filter.measure)) {
            (Some(field), Some(measure)) => {
                (filter.field, filter.measure) = (field, measure);
                true
            }
            (Some(field), None) if is_free => {
                (filter.field, filter.measure) = (field, 0);
                true
            }
            _ => false,
        }
    });
    new.data = kept.into_iter().map(|k| k.1).collect();
    new.sliced = pivot.sliced.iter().filter_map(|f| place(*f)).collect();
    new.cache = cache;
    place_values(&mut new);
    (new, gone)
}

/// Whether labels share a column, and whether groups start on a row of their own.
fn form(layout: &str) -> Result<(bool, bool), String> {
    match layout {
        "compact" => Ok((true, true)),
        "outline" => Ok((false, true)),
        "tabular" => Ok((false, false)),
        _ => Err("\"layout\" is \"compact\", \"outline\", or \"tabular\".".into()),
    }
}

/// Changes how the labels and subtotals of one field stand.
fn change_form(own: &mut PivotField, wish: &FieldWish) -> Result<(), String> {
    if let Some(layout) = &wish.layout {
        (own.compact, own.outline) = form(layout)?;
    }
    match wish.subtotals_at.as_deref() {
        None => {}
        Some("top") => own.subtotal_on_top = true,
        Some("bottom") => own.subtotal_on_top = false,
        Some(_) => return Err("\"subtotals_at\" is \"top\" or \"bottom\".".into()),
    }
    own.repeat_labels = wish.repeat_labels.unwrap_or(own.repeat_labels);
    own.blank_line = wish.blank_lines.unwrap_or(own.blank_line);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::VALUES;

    #[test]
    fn the_number_for_the_values_is_the_one_excel_uses() {
        assert_eq!(VALUES, -2);
        assert_eq!(VALUES as u32, 4_294_967_294);
    }
}
