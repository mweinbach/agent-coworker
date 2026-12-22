//! The fields of a pivot table, its values, and the items of a field.

use std::rc::Rc;

use super::super::convert::to_long;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::{Array, Value};
use super::pivot_state::{OpenPivot, order_name, places, source_name};
use super::pivots::{FieldKind, PivotThing};
use super::{Thing, no_member, object};
use crate::sheets::formula::token::same_name;
use crate::sheets::pivot::change::{FieldWish, FullValue, Subtotals, VALUES_NAME, ValueWish};
use crate::sheets::pivot::{Axis, BaseItem, Function, Item, Order, Pivot, PivotItem, ShowAs};

/// The numbers of the functions in Excel.
const FUNCTIONS: [(i32, Function); 11] = [
    (-4157, Function::Sum),
    (-4112, Function::Count),
    (-4106, Function::Average),
    (-4136, Function::Max),
    (-4139, Function::Min),
    (-4149, Function::Product),
    (-4113, Function::CountNumbers),
    (-4155, Function::StdDev),
    (-4156, Function::StdDevP),
    (-4164, Function::Var),
    (-4165, Function::VarP),
];

const CALCULATIONS: [(i32, ShowAs); 15] = [
    (-4143, ShowAs::Normal),
    (2, ShowAs::Difference),
    (3, ShowAs::PercentOf),
    (4, ShowAs::PercentDifference),
    (5, ShowAs::RunningTotal),
    (6, ShowAs::PercentOfRow),
    (7, ShowAs::PercentOfColumn),
    (8, ShowAs::PercentOfTotal),
    (9, ShowAs::Index),
    (10, ShowAs::PercentOfParentRow),
    (11, ShowAs::PercentOfParentColumn),
    (12, ShowAs::PercentOfParent),
    (13, ShowAs::PercentRunningTotal),
    (14, ShowAs::RankAscending),
    (15, ShowAs::RankDescending),
];

/// The filter that shows everything, as Excel names it.
const ALL_ITEMS: &str = "(All)";

fn number_of<T: PartialEq>(list: &[(i32, T)], wanted: &T) -> Value {
    let found = list.iter().find(|l| l.1 == *wanted);
    found.map_or(Value::Null, |l| Value::Long(l.0))
}

fn meant_by<T: Copy>(list: &[(i32, T)], number: i32) -> Res<T> {
    let found = list.iter().find(|l| l.0 == number);
    found.map(|l| l.1).ok_or_else(|| Fault::new(5))
}

fn no_field(pivot: &Pivot, name: &str) -> Box<Fault> {
    let known = pivot
        .cache
        .fields
        .iter()
        .take(20)
        .map(|f| format!("\"{}\"", f.name));
    let known = known.collect::<Vec<_>>().join(", ");
    Fault::excel(format!(
        "The pivot table has no field \"{name}\". It has {known}."
    ))
}

pub(super) fn field_of(pivot: &Pivot, name: &str) -> Res<usize> {
    pivot.field(name).ok_or_else(|| no_field(pivot, name))
}

fn value_of(pivot: &Pivot, name: &str) -> Res<usize> {
    let found = pivot.data.iter().position(|d| same_name(&d.name, name));
    found.ok_or_else(|| no_field(pivot, name))
}

/// The name of an item in the data, whatever the pivot table calls it.
fn item_source(pivot: &Pivot, field: usize, number: u32) -> String {
    pivot.item_name(field, &PivotItem::new(number))
}

pub(super) fn item_thing(pivot: &Pivot, part: &Rc<str>, field: usize, number: u32) -> PivotThing {
    PivotThing::Item(
        part.clone(),
        source_name(pivot, field).into(),
        number,
        item_source(pivot, field, number).into(),
    )
}

/// The items of a field. One that is in no list yet has them in the order of the data.
fn items_of(pivot: &Pivot, field: usize) -> Vec<PivotItem> {
    let own = &pivot.fields[field].items;
    if !own.is_empty() {
        return own.clone();
    }
    let count = pivot.cache.fields[field].shown_items().len() as u32;
    (0..count).map(PivotItem::new).collect()
}

/// The place of an item in the list of its field. Its number can be another one after a refresh.
fn place_of(pivot: &Pivot, field: usize, (number, name): (u32, &str)) -> Res<usize> {
    let items = &pivot.fields[field].items;
    let by_number = items.iter().position(|i| i.item == number);
    by_number
        .filter(|_| item_source(pivot, field, number) == name)
        .or_else(|| {
            let mut all = items.iter();
            all.position(|i| item_source(pivot, field, i.item) == name)
        })
        .ok_or_else(|| {
            Fault::excel(format!(
                "\"{name}\" is not in the rows, columns, or filters of the pivot table now."
            ))
        })
}

/// Whether an item is shown, where a filter can also choose a single one.
fn is_shown(pivot: &Pivot, field: usize, item: &PivotItem) -> bool {
    let page = pivot.pages.iter().find(|p| p.field == field);
    let only = page.and_then(|p| p.item);
    !item.hidden && only.is_none_or(|o| o == item.item)
}

fn keep(values: &[crate::sheets::pivot::DataField]) -> Vec<ValueWish> {
    values
        .iter()
        .map(|d| ValueWish::Name(d.name.to_string()))
        .collect()
}

impl OpenPivot {
    /// Takes the filters of a field away.
    pub(super) fn show_all(&mut self, field: usize) {
        let filters = &mut self.pivot.filters;
        let count = filters.len();
        filters.retain(|f| f.field != field);
        if filters.len() != count {
            self.field(field).filter = true;
        }
        self.show_items(field);
    }

    /// Shows every item that was hidden by hand.
    pub(super) fn show_items(&mut self, field: usize) {
        let pivot = &mut self.pivot;
        let mut is_new = false;
        for page in pivot.pages.iter_mut().filter(|p| p.field == field) {
            is_new |= page.item.take().is_some();
        }
        for item in &mut pivot.fields[field].items {
            is_new |= std::mem::take(&mut item.hidden);
        }
        if is_new {
            self.field(field).items = true;
        }
    }

    /// Puts a field into one of the three lists, or into none, at a place counted from 0.
    fn move_to(&mut self, axis: Axis, list: Option<usize>, at: usize) -> Res<()> {
        let mut lists = places(&self.pivot);
        for list in &mut lists {
            list.retain(|a| *a != axis);
        }
        if let Some(list) = list {
            let at = at.min(lists[list].len());
            lists[list].insert(at, axis);
        }
        self.place(&lists)
    }
}

impl Machine<'_> {
    /// The fields that a list has, as objects.
    fn field_list(&self, part: &Rc<str>, kind: FieldKind) -> Res<Vec<PivotThing>> {
        let pivot = self.pivot(part)?;
        let own = |field: usize| PivotThing::Field(part.clone(), source_name(pivot, field).into());
        let from_axes = |axes: &[Axis]| -> Vec<PivotThing> {
            let thing = |axis: &Axis| match axis {
                Axis::Field(field) => own(*field),
                Axis::Values => PivotThing::ValueNames(part.clone()),
            };
            axes.iter().map(thing).collect()
        };
        let values = pivot
            .data
            .iter()
            .map(|d| PivotThing::Value(part.clone(), (*d.name).into()));
        let is_used = |f: &usize| pivot.is_on_axis(*f) || pivot.data.iter().any(|d| d.field == *f);
        let all = 0..pivot.fields.len();
        Ok(match kind {
            FieldKind::All => all.map(own).collect(),
            FieldKind::Rows => from_axes(&pivot.rows),
            FieldKind::Columns => from_axes(&pivot.columns),
            FieldKind::Filters => pivot.pages.iter().map(|p| own(p.field)).collect(),
            FieldKind::Values => values.collect(),
            FieldKind::Visible => all
                .filter(|f| pivot.is_on_axis(*f))
                .map(own)
                .chain(values)
                .collect(),
            FieldKind::Hidden => all.filter(|f| !is_used(f)).map(own).collect(),
            FieldKind::Calculated => all
                .filter(|f| pivot.cache.fields[*f].formula.is_some())
                .map(own)
                .collect(),
        })
    }

    pub(super) fn pivot_fields_get(
        &mut self,
        part: &Rc<str>,
        kind: FieldKind,
        name: &str,
        args: &Args,
    ) -> Res {
        match name {
            "count" => Ok(self.field_list(part, kind)?.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let Value::Text(wanted) = &index else {
                    let at = usize::try_from(to_long(&index)? - 1).map_err(|_| Fault::new(9))?;
                    let found = self.field_list(part, kind)?.into_iter().nth(at);
                    return object(Thing::Pivot(found.ok_or_else(|| Fault::new(9))?));
                };
                let pivot = self.pivot(part)?;
                let value = pivot.data.iter().find(|d| same_name(&d.name, wanted));
                let thing = match (value, pivot.field(wanted)) {
                    (Some(value), _) if kind != FieldKind::Calculated => {
                        PivotThing::Value(part.clone(), (*value.name).into())
                    }
                    (_, Some(field)) => {
                        PivotThing::Field(part.clone(), source_name(pivot, field).into())
                    }
                    // Older versions call the names of the values "Data".
                    _ if same_name(wanted, VALUES_NAME) || same_name(wanted, "Data") => {
                        PivotThing::ValueNames(part.clone())
                    }
                    _ => return Err(no_field(pivot, wanted)),
                };
                if !matches!(kind, FieldKind::All) && !self.field_list(part, kind)?.contains(&thing)
                {
                    return Err(Fault::excel(format!(
                        "The field \"{}\" is not in this part of the pivot table.",
                        &**wanted
                    )));
                }
                object(Thing::Pivot(thing))
            }
            "add" if kind == FieldKind::Calculated => {
                let [name, formula, _] = args.bind(["name", "formula", "usestandardformula"])?;
                let (name, formula) = (self.text(&name)?, self.text(&formula)?);
                self.settle_pivot()?;
                let mut op = self.named_pivot("change_pivot", part)?;
                op["calculated"] = serde_json::json!({&*name: formula});
                self.apply_pivot(op)?;
                object(Thing::Pivot(PivotThing::Field(part.clone(), name.into())))
            }
            _ => no_member(),
        }
    }

    /// AddDataField, which adds a value.
    pub(super) fn add_value(&mut self, part: &Rc<str>, args: &Args) -> Res {
        let [field, caption, function] = args.bind(["field", "caption", "function"])?;
        let field = match &field {
            Value::Object(o) => match o.as_excel() {
                Some(Thing::Pivot(PivotThing::Field(_, name))) => name.to_string(),
                _ => return Err(Fault::new(13)),
            },
            _ => self.text(&field)?,
        };
        let caption = match caption {
            Value::Missing => None,
            caption => Some(self.text(&caption)?),
        };
        let function = match function {
            Value::Missing => None,
            function => Some(meant_by(&FUNCTIONS, self.long(&function, 0)?)?),
        };
        let open = self.open_pivot(part)?;
        let mut values = keep(&open.pivot.data);
        values.push(ValueWish::Full(FullValue {
            field,
            function: function.map(|f| f.op_name().to_owned()),
            name: caption,
            ..FullValue::default()
        }));
        open.set_values(values)?;
        let name = open.pivot.data.last().map(|d| Rc::from(&*d.name));
        let name = name.ok_or_else(|| Fault::new(51))?;
        object(Thing::Pivot(PivotThing::Value(part.clone(), name)))
    }

    /// The last value that is made of a field that is in none of the lists. Older macros go on with
    /// the field itself after they made it a value.
    fn value_for(&self, part: &str, field: usize) -> Res<Option<Rc<str>>> {
        let pivot = self.pivot(part)?;
        let mut values = pivot.data.iter().rev();
        let value = values.find(|d| d.field == field && !pivot.is_on_axis(field));
        Ok(value.map(|d| Rc::from(&*d.name)))
    }

    pub(super) fn pivot_field_get(
        &mut self,
        part: &Rc<str>,
        own: &Rc<str>,
        name: &str,
        args: &Args,
    ) -> Res {
        let field = field_of(self.pivot(part)?, own)?;
        if matches!(
            name,
            "function" | "calculation" | "numberformat" | "basefield" | "baseitem"
        ) && let Some(value) = self.value_for(part, field)?
        {
            return self.pivot_value_get(part, &value, name, args);
        }
        let pivot = self.pivot(part)?;
        let axis = Axis::Field(field);
        let at = &pivot.fields[field];
        match name {
            "" | "name" | "caption" | "value" => Ok((*pivot.field_name(field)).into()),
            "sourcename" => Ok((**own).into()),
            "orientation" => Ok(Value::Long(match list_of(pivot, axis) {
                Some((list, _)) => list as i32 + 1,
                None if pivot.data.iter().any(|d| d.field == field) => 4,
                None => 0,
            })),
            "position" => match list_of(pivot, axis) {
                Some((_, at)) => Ok((at + 1).into()),
                None => Err(Fault::excel(format!(
                    "The field \"{own}\" is not in the rows, columns, or filters."
                ))),
            },
            "pivotitems" | "childitems" => {
                object(Thing::Pivot(PivotThing::Items(part.clone(), own.clone())))
            }
            "currentpage" => {
                let page = pivot.pages.iter().find(|p| p.field == field);
                let page = page.ok_or_else(|| {
                    Fault::excel(format!("The field \"{own}\" is not among the filters."))
                })?;
                match page.item {
                    Some(item) => object(Thing::Pivot(item_thing(pivot, part, field, item))),
                    None => Ok(ALL_ITEMS.into()),
                }
            }
            "enablemultiplepageitems" => Ok(at.several.into()),
            "datatype" => {
                let own = &pivot.cache.fields[field];
                let has_text = own.items.iter().any(|i| matches!(i, Item::Text(_)));
                Ok(Value::Long(match (own.has_dates(), has_text) {
                    (_, true) => -4158,
                    (true, _) => 2,
                    _ => -4145,
                }))
            }
            "iscalculated" => Ok(pivot.cache.fields[field].formula.is_some().into()),
            "formula" => match &pivot.cache.fields[field].formula {
                Some(formula) => Ok(format!("={formula}").into()),
                None => Err(Fault::excel("Only calculated fields have a formula.")),
            },
            "showallitems" => Ok(at.show_empty.into()),
            "autosortorder" => Ok(Value::Long(match at.order {
                Order::Manual => -4135,
                Order::Ascending => 1,
                Order::Descending => 2,
            })),
            "autosortfield" => {
                let by = at.order_by.and_then(|by| pivot.data.get(by));
                Ok(by.map_or_else(|| (*pivot.field_name(field)).into(), |d| (*d.name).into()))
            }
            "layoutform" => Ok(Value::Long(if at.outline { 1 } else { 0 })),
            "layoutcompactrow" => Ok(at.compact.into()),
            "layoutblankline" => Ok(at.blank_line.into()),
            "layoutsubtotallocation" => Ok(Value::Long(if at.subtotal_on_top { 1 } else { 2 })),
            "repeatlabels" => Ok(at.repeat_labels.into()),
            "subtotals" => {
                let [index] = args.bind(["index"])?;
                let on = |place: usize| -> Value {
                    match place {
                        0 => at.default_subtotal,
                        place => at.subtotals.contains(&FUNCTIONS[place - 1].1),
                    }
                    .into()
                };
                if index.is_missing() {
                    return Ok(Value::Array(
                        Array::list(1, (0..12).map(on).collect())?.into(),
                    ));
                }
                match to_long(&index)? {
                    place @ 1..=12 => Ok(on(place as usize - 1)),
                    _ => Err(Fault::new(9)),
                }
            }
            "parent" => object(Thing::Pivot(PivotThing::Table(part.clone()))),
            "autosort" => self.sort_field(part, field, args),
            "clearallfilters" | "clearmanualfilter" | "clearvaluefilters" | "clearlabelfilters" => {
                self.open_pivot(part)?.show_all(field);
                Ok(Value::Empty)
            }
            "delete" => Err(Fault::excel(
                "Fields cannot be deleted here. Set Orientation to xlHidden to take one out.",
            )),
            "autoshow" => self.auto_show(part, own, args),
            "pivotfilters" => object(Thing::Pivot(PivotThing::Filters(part.clone(), own.clone()))),
            _ => no_member(),
        }
    }

    fn sort_field(&mut self, part: &str, field: usize, args: &Args) -> Res {
        let [order, by, line, _] = args.bind(["order", "field", "pivotline", "customsubtotal"])?;
        let order = match self.long(&order, 1)? {
            1 => Order::Ascending,
            2 => Order::Descending,
            -4135 => Order::Manual,
            _ => return Err(Fault::new(5)),
        };
        let by = self.text(&by)?;
        if !line.is_missing() {
            self.excel.note(
                "Pivot tables are sorted by the totals of a value, not by one of its columns or rows.",
            );
        }
        let open = self.open_pivot(part)?;
        let is_own = by.is_empty() || open.pivot.field(&by) == Some(field);
        let by = if is_own || order == Order::Manual {
            None
        } else {
            Some(
                open.pivot.data[value_of(&open.pivot, &by)?]
                    .name
                    .to_string(),
            )
        };
        open.apply_field(
            field,
            FieldWish {
                sort: Some(order_name(order).to_owned()),
                sort_by: Some(by),
                ..FieldWish::default()
            },
        )?;
        let change = open.field(field);
        change.sort = true;
        change.placed = 0;
        Ok(Value::Empty)
    }

    pub(super) fn pivot_field_put(
        &mut self,
        part: &Rc<str>,
        own: &Rc<str>,
        name: &str,
        args: &Args,
        value: &Value,
    ) -> Res<()> {
        let field = field_of(self.pivot(part)?, own)?;
        let is_of_value = matches!(
            name,
            "function"
                | "calculation"
                | "numberformat"
                | "basefield"
                | "baseitem"
                | "caption"
                | "name"
                | "position"
        );
        if is_of_value && let Some(known) = self.value_for(part, field)? {
            return self.pivot_value_put(part, &known, name, value);
        }
        match name {
            "orientation" => {
                let wanted = to_long(value)?;
                let open = self.open_pivot(part)?;
                match wanted {
                    1..=3 => {
                        let list = wanted as usize - 1;
                        if list_of(&open.pivot, Axis::Field(field)).is_some_and(|l| l.0 == list) {
                            return Ok(());
                        }
                        open.move_to(Axis::Field(field), Some(list), usize::MAX)
                    }
                    0 if open.pivot.is_on_axis(field) => open.move_to(Axis::Field(field), None, 0),
                    0 => {
                        let values = open.pivot.data.iter().filter(|d| d.field != field);
                        let values: Vec<_> = values.cloned().collect();
                        open.set_values(keep(&values))
                    }
                    4 => {
                        if open.pivot.is_on_axis(field) {
                            open.move_to(Axis::Field(field), None, 0)?;
                        }
                        let field = Value::text(&**own);
                        self.add_value(part, &Args::new(vec![field])).map(|_| ())
                    }
                    _ => Err(Fault::new(5)),
                }
            }
            "position" => {
                let at = place_number(value)?;
                let open = self.open_pivot(part)?;
                let axis = Axis::Field(field);
                let (list, _) = list_of(&open.pivot, axis).ok_or_else(|| {
                    Fault::excel(format!(
                        "Put the field \"{own}\" into the rows, columns, or filters first."
                    ))
                })?;
                open.move_to(axis, Some(list), at)
            }
            "" | "name" | "caption" | "value" => {
                let caption = self.text(value)?;
                let open = self.open_pivot(part)?;
                open.apply_field(
                    field,
                    FieldWish {
                        caption: Some(Some(caption)),
                        ..FieldWish::default()
                    },
                )?;
                open.field(field).caption = true;
                Ok(())
            }
            "currentpage" => {
                let wanted = self.text(value)?;
                let open = self.open_pivot(part)?;
                if !open.pivot.pages.iter().any(|p| p.field == field) {
                    return Err(Fault::excel(format!(
                        "The field \"{own}\" is not among the filters."
                    )));
                }
                let items = &open.pivot.fields[field].items;
                let named = |i: &PivotItem| same_name(&open.pivot.item_name(field, i), &wanted);
                let found = items.iter().find(|i| named(i)).map(|i| i.item);
                if found.is_none() && !same_name(&wanted, ALL_ITEMS) {
                    return Err(Fault::excel(format!(
                        "The field \"{own}\" has no item \"{wanted}\"."
                    )));
                }
                open.show_all(field);
                for page in &mut open.pivot.pages {
                    if page.field == field {
                        page.item = found;
                    }
                }
                open.pivot.fields[field].several = false;
                open.field(field).items = true;
                Ok(())
            }
            "enablemultiplepageitems" => {
                let several = self.truth(value, false)?;
                let open = self.open_pivot(part)?;
                if !several && open.pivot.fields[field].items.iter().any(|i| i.hidden) {
                    open.show_all(field);
                }
                open.pivot.fields[field].several = several;
                Ok(())
            }
            "showallitems" => {
                let show = self.truth(value, false)?;
                let open = self.open_pivot(part)?;
                open.pivot.fields[field].show_empty = show;
                open.field(field).show_empty = true;
                Ok(())
            }
            "subtotals" => self.set_subtotals(part, field, args, value),
            "layoutform"
            | "layoutcompactrow"
            | "layoutblankline"
            | "layoutsubtotallocation"
            | "repeatlabels" => {
                let number = to_long(value)?;
                if self.open_pivot(part)?.is_uniform() {
                    // What all fields get would come after this.
                    self.settle_pivot()?;
                }
                let open = self.open_pivot(part)?;
                let own = &mut open.pivot.fields[field];
                match name {
                    "layoutform" => {
                        own.outline = number == 1;
                        own.compact &= own.outline;
                    }
                    "layoutcompactrow" => own.compact = number != 0,
                    "layoutblankline" => own.blank_line = number != 0,
                    "repeatlabels" => own.repeat_labels = number != 0,
                    _ => own.subtotal_on_top = number == 1,
                }
                open.field(field).form = true;
                Ok(())
            }
            // Whether the person may move the field, and how it is printed.
            "dragtocolumn"
            | "dragtodata"
            | "dragtohide"
            | "dragtopage"
            | "dragtorow"
            | "layoutpagebreak"
            | "includenewitemsinfilter"
            | "enableitemselection"
            | "databasesort"
            | "hiddenlevel"
            | "showdetail"
            | "drilleddown" => Ok(()),
            _ => no_member(),
        }
    }

    fn set_subtotals(&mut self, part: &str, field: usize, args: &Args, value: &Value) -> Res<()> {
        let [index] = args.bind(["index"])?;
        let mut on: Vec<bool> = Vec::new();
        match (value, index.is_missing()) {
            (Value::Array(list), true) => {
                for value in list.values().to_vec() {
                    on.push(self.truth(&value, false)?);
                }
                on.resize(12, false);
            }
            (value, true) => {
                on.push(self.truth(value, false)?);
                on.resize(12, false);
            }
            (value, false) => {
                let own = &self.pivot(part)?.fields[field];
                on.push(own.default_subtotal);
                on.extend(FUNCTIONS.iter().map(|f| own.subtotals.contains(&f.1)));
                let at = place_number(&index)?;
                let is_on = self.truth(value, false)?;
                *on.get_mut(at).ok_or_else(|| Fault::new(9))? = is_on;
                // The automatic subtotal and chosen ones take turns.
                if is_on && at == 0 {
                    on[1..].fill(false);
                } else if is_on {
                    on[0] = false;
                }
            }
        }
        if self.open_pivot(part)?.is_uniform() {
            self.settle_pivot()?;
        }
        let chosen = FUNCTIONS.iter().zip(&on[1..]).filter(|(_, on)| **on);
        let chosen: Vec<String> = chosen.map(|(f, _)| f.1.op_name().to_owned()).collect();
        let subtotals = if on[0] || chosen.is_empty() {
            Subtotals::Flag(on[0])
        } else {
            Subtotals::Functions(chosen)
        };
        let open = self.open_pivot(part)?;
        open.apply_field(
            field,
            FieldWish {
                subtotals: Some(subtotals),
                ..FieldWish::default()
            },
        )?;
        open.field(field).subtotals = true;
        Ok(())
    }

    pub(super) fn value_names_get(&mut self, part: &Rc<str>, name: &str) -> Res {
        let place = list_of(self.pivot(part)?, Axis::Values);
        match name {
            "" | "name" | "caption" | "value" => Ok(VALUES_NAME.into()),
            "orientation" => Ok(Value::Long(place.map_or(0, |p| p.0 as i32 + 1))),
            "position" => match place {
                Some((_, at)) => Ok((at + 1).into()),
                None => Err(Fault::excel(
                    "The names of the values are only shown for several values.",
                )),
            },
            "parent" => object(Thing::Pivot(PivotThing::Table(part.clone()))),
            _ => no_member(),
        }
    }

    pub(super) fn value_names_put(&mut self, part: &str, name: &str, value: &Value) -> Res<()> {
        match name {
            "orientation" => {
                let wanted = to_long(value)?;
                let open = self.open_pivot(part)?;
                if open.pivot.data.len() < 2 {
                    // Excel remembers this for a second value, and it changes nothing now.
                    return Ok(());
                }
                match wanted {
                    1 | 2 => open.move_to(Axis::Values, Some(wanted as usize - 1), usize::MAX),
                    _ => Err(Fault::excel(
                        "The names of the values can be in the rows or the columns.",
                    )),
                }
            }
            "position" => {
                let at = place_number(value)?;
                let open = self.open_pivot(part)?;
                match list_of(&open.pivot, Axis::Values) {
                    Some((list, _)) => open.move_to(Axis::Values, Some(list), at),
                    None => Ok(()),
                }
            }
            "caption" | "name" => {
                self.excel
                    .note("Some captions and headings of a pivot table were left as they are.");
                Ok(())
            }
            _ => no_member(),
        }
    }

    /// The name that a value has now. Variables may still know the one before.
    fn value_name(&self, part: &str, name: &str) -> String {
        let mut name = name.to_owned();
        for (table, old, new) in &self.excel.renamed_values {
            if **table == *part && same_name(old, &name) {
                name.clone_from(new);
            }
        }
        name
    }

    fn rename_value(&mut self, part: &str, old: &str, at: usize) -> Res<()> {
        let new = self.pivot(part)?.data[at].name.to_string();
        if new != old {
            // A name that is used again means the value that has it now.
            let list = &mut self.excel.renamed_values;
            list.retain(|(table, old, _)| **table != *part || !same_name(old, &new));
            list.push((part.to_owned(), old.to_owned(), new));
        }
        Ok(())
    }

    pub(super) fn pivot_value_get(
        &mut self,
        part: &Rc<str>,
        own: &str,
        name: &str,
        args: &Args,
    ) -> Res {
        let own = self.value_name(part, own);
        let pivot = self.pivot(part)?;
        let at = value_of(pivot, &own)?;
        let data = &pivot.data[at];
        match name {
            "" | "name" | "caption" | "value" => Ok((*data.name).into()),
            "sourcename" => Ok(source_name(pivot, data.field).into()),
            "orientation" => Ok(Value::Long(4)),
            "position" => Ok((at + 1).into()),
            "function" => Ok(number_of(&FUNCTIONS, &data.function)),
            "calculation" => Ok(number_of(&CALCULATIONS, &data.show_as)),
            "numberformat" => Ok(data.format.as_deref().unwrap_or("General").into()),
            "basefield" => Ok(source_name(pivot, data.base_field).into()),
            "baseitem" => Ok(match data.base_item {
                BaseItem::Previous => "(previous)".into(),
                BaseItem::Next => "(next)".into(),
                BaseItem::Item(number) => item_source(pivot, data.base_field, number).into(),
            }),
            "datarange" => {
                let table = PivotThing::Table(part.clone());
                self.pivot_get(&table, "databodyrange", &Args::default())
            }
            "parent" => object(Thing::Pivot(PivotThing::Table(part.clone()))),
            "delete" => {
                args.all();
                self.pivot_value_put(part, &own, "orientation", &Value::Long(0))?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn pivot_value_put(
        &mut self,
        part: &Rc<str>,
        own: &str,
        name: &str,
        value: &Value,
    ) -> Res<()> {
        let own = self.value_name(part, own);
        let at = value_of(self.pivot(part)?, &own)?;
        let text = match name {
            "" | "name" | "caption" | "value" | "numberformat" | "basefield" | "baseitem" => {
                self.text(value)?
            }
            _ => String::new(),
        };
        let number = match name {
            "function" | "calculation" | "orientation" => to_long(value)?,
            _ => 0,
        };
        let open = self.open_pivot(part)?;
        let data = open.pivot.data[at].clone();
        let mut full = FullValue {
            field: source_name(&open.pivot, data.field),
            function: Some(data.function.op_name().to_owned()),
            name: Some(own.clone()),
            ..FullValue::default()
        };
        match name {
            "" | "name" | "caption" | "value" => {
                // It keeps everything but its name.
                let mut values = keep(&open.pivot.data);
                let format = data.format.as_ref().map(ToString::to_string);
                full.name = Some(text);
                full.number_format = Some(format);
                values[at] = ValueWish::Full(full);
                open.set_values(values)?;
                let new = &mut open.pivot.data[at];
                new.show_as = data.show_as;
                new.base_field = data.base_field;
                new.base_item = data.base_item;
                return self.rename_value(part, &own, at);
            }
            "function" => {
                let function = meant_by(&FUNCTIONS, number)?;
                let usual = format!("{} of {}", data.function.caption(), full.field);
                full.function = Some(function.op_name().to_owned());
                // A name that Excel made up follows the function.
                if own.starts_with(&usual) && function != data.function {
                    full.name = None;
                }
            }
            "calculation" => {
                let show_as = meant_by(&CALCULATIONS, number)?;
                full.show_as = Some(show_as.op_name().to_owned());
            }
            "numberformat" => {
                let general = text.eq_ignore_ascii_case("general");
                full.number_format = Some((!general).then_some(text));
            }
            "basefield" => {
                let base = field_of(&open.pivot, &text)?;
                if !open.pivot.rows.contains(&Axis::Field(base))
                    && !open.pivot.columns.contains(&Axis::Field(base))
                {
                    return Err(Fault::excel(format!(
                        "\"{text}\" has to be in the rows or columns to compare values with it."
                    )));
                }
                let first = open.pivot.fields[base].items.first().map_or(0, |i| i.item);
                let own = &mut open.pivot.data[at];
                if own.base_field != base && matches!(own.base_item, BaseItem::Item(_)) {
                    own.base_item = BaseItem::Item(first);
                }
                own.base_field = base;
                open.values_changed();
                return Ok(());
            }
            "baseitem" => {
                let item = match text.to_lowercase().as_str() {
                    "(previous)" => BaseItem::Previous,
                    "(next)" => BaseItem::Next,
                    _ => {
                        let pivot = &open.pivot;
                        let mut items = pivot.fields[data.base_field].items.iter();
                        let found =
                            items.find(|i| same_name(&pivot.item_name(data.base_field, i), &text));
                        BaseItem::Item(
                            found
                                .ok_or_else(|| {
                                    Fault::excel(format!("There is no item \"{text}\"."))
                                })?
                                .item,
                        )
                    }
                };
                open.pivot.data[at].base_item = item;
                open.values_changed();
                return Ok(());
            }
            "position" => {
                let place = place_number(value)?;
                let mut values = keep(&open.pivot.data);
                let moved = values.remove(at);
                values.insert(place.min(values.len()), moved);
                return open.set_values(values);
            }
            "orientation" if number == 4 => return Ok(()),
            "orientation" if number == 0 => {
                let mut values = keep(&open.pivot.data);
                values.remove(at);
                return open.set_values(values);
            }
            "orientation" => {
                return Err(Fault::excel(
                    "A value can only be taken out, with Orientation = xlHidden.",
                ));
            }
            _ => return no_member(),
        }
        let mut values = keep(&open.pivot.data);
        values[at] = ValueWish::Full(full);
        open.set_values(values)?;
        self.rename_value(part, &own, at)
    }

    pub(super) fn pivot_items_get(
        &mut self,
        part: &Rc<str>,
        own: &Rc<str>,
        name: &str,
        args: &Args,
    ) -> Res {
        let pivot = self.pivot(part)?;
        let field = field_of(pivot, own)?;
        match name {
            "count" => {
                let count = pivot.fields[field].items.len();
                let all = pivot.cache.fields[field].shown_items().len();
                Ok(if count == 0 { all } else { count }.into())
            }
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let pivot = self.pivot(part)?;
                let items = &pivot.fields[field].items;
                let found = match &index {
                    Value::Text(text) => {
                        let list = items_of(pivot, field);
                        let own = |i: &&PivotItem| same_name(&pivot.item_name(field, i), text);
                        let count = list.len();
                        let found = list.iter().find(own).map(|i| i.item);
                        self.charge_steps(count / 16)?;
                        found
                    }
                    index => {
                        let at = usize::try_from(to_long(index)? - 1).map_err(|_| Fault::new(9))?;
                        if items.is_empty() {
                            let count = pivot.cache.fields[field].shown_items().len();
                            (at < count).then_some(at as u32)
                        } else {
                            items.get(at).map(|i| i.item)
                        }
                    }
                };
                let pivot = self.pivot(part)?;
                match found {
                    Some(item) => object(Thing::Pivot(item_thing(pivot, part, field, item))),
                    None => {
                        let wanted = super::super::convert::to_text(&index)?;
                        Err(Fault::excel(format!(
                            "The field \"{own}\" has no item \"{}\".",
                            &*wanted
                        )))
                    }
                }
            }
            _ => no_member(),
        }
    }

    pub(super) fn pivot_item_get(
        &mut self,
        part: &Rc<str>,
        own: &Rc<str>,
        item: (u32, &str),
        name: &str,
    ) -> Res {
        let pivot = self.pivot(part)?;
        let field = field_of(pivot, own)?;
        let is_listed = !pivot.fields[field].items.is_empty();
        match name {
            "sourcename" => return Ok(item.1.into()),
            "parent" => {
                return object(Thing::Pivot(PivotThing::Field(part.clone(), own.clone())));
            }
            // Items of a field that is not used are what the data has.
            "" | "name" | "caption" | "value" if !is_listed => return Ok(item.1.into()),
            "visible" | "showdetail" if !is_listed => return Ok(Value::Bool(true)),
            _ => {}
        }
        let at = place_of(pivot, field, item)?;
        let own = &pivot.fields[field].items[at];
        match name {
            "" | "name" | "caption" | "value" => Ok(pivot.item_name(field, own).into()),
            "visible" => Ok(is_shown(pivot, field, own).into()),
            "showdetail" | "drilleddown" => Ok((!own.collapsed).into()),
            "position" => Ok((at + 1).into()),
            "iscalculated" => Ok(Value::Bool(false)),
            "delete" => Err(Fault::excel(
                "Items come from the data. Set Visible to False to hide one.",
            )),
            _ => no_member(),
        }
    }

    pub(super) fn pivot_item_put(
        &mut self,
        part: &str,
        own: &str,
        item: (u32, &str),
        name: &str,
        value: &Value,
    ) -> Res<()> {
        let value = match name {
            "position" => Value::Long(place_number(value)? as i32),
            "visible" | "showdetail" | "drilleddown" => self.truth(value, true)?.into(),
            "caption" | "name" | "value" | "" => {
                return Err(Fault::excel("Items cannot get another name here."));
            }
            _ => return no_member(),
        };
        let open = self.open_pivot(part)?;
        let field = field_of(&open.pivot, own)?;
        let at = place_of(&open.pivot, field, item)?;
        match (name, value) {
            ("visible", Value::Bool(show)) => {
                if is_shown(&open.pivot, field, &open.pivot.fields[field].items[at]) == show {
                    return Ok(());
                }
                let mut shown = 0;
                for (place, item) in open.pivot.fields[field].items.iter().enumerate() {
                    shown += usize::from(place != at && is_shown(&open.pivot, field, item));
                    if shown > 0 {
                        break;
                    }
                }
                if !show && shown == 0 {
                    return Err(Fault::excel(format!(
                        "At least one item of \"{own}\" has to be shown."
                    )));
                }
                // A filter with a single item becomes one with several.
                for page in &mut open.pivot.pages {
                    if page.field == field
                        && let Some(only) = page.item.take()
                    {
                        for item in &mut open.pivot.fields[field].items {
                            item.hidden = item.item != only;
                        }
                    }
                }
                open.pivot.fields[field].items[at].hidden = !show;
                open.pivot.filters.retain(|f| f.field != field);
                open.field(field).items = true;
            }
            ("position", Value::Long(place)) => {
                let list = &mut open.pivot.fields[field];
                let item = list.items.remove(at);
                let place = (place as usize).min(list.items.len());
                list.items.insert(place, item);
                list.order = Order::Manual;
                list.order_by = None;
                let change = open.field(field);
                change.sort = false;
                change.placed = change.placed.max(at + 1).max(place + 1);
            }
            (_, Value::Bool(open_item)) => {
                open.pivot.fields[field].items[at].collapsed = !open_item;
                open.field(field).collapsed = true;
            }
            _ => {}
        }
        Ok(())
    }
}

/// The list that something is in: rows, columns, or filters, and its place there.
fn list_of(pivot: &Pivot, axis: Axis) -> Option<(usize, usize)> {
    let lists = places(pivot);
    let found = |(at, list): (usize, &Vec<Axis>)| Some((at, list.iter().position(|a| *a == axis)?));
    lists.iter().enumerate().find_map(found)
}

/// A place that macros count from 1.
fn place_number(value: &Value) -> Res<usize> {
    let at = to_long(value)?;
    usize::try_from(at - 1).map_err(|_| Fault::new(5))
}
