//! A pivot table while a macro changes it.
//!
//! Recorded macros set one thing after the other, and the pivot table is only worked out anew when
//! something else is looked at. Until then the changes are made to a copy of its layout, which is
//! also what the macro reads. All of them become one operation.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{Map, Value as Json, json};

use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::Thing;
use crate::sheets::pivot::change::{self, FieldWish, VALUES_NAME, Wish};
use crate::sheets::pivot::filter::FilterWish;
use crate::sheets::pivot::{Axis, BaseItem, Order, Pivot};

/// What is different about one field.
#[derive(Debug, Default)]
pub(super) struct FieldChange {
    pub sort: bool,
    /// How many of the first items have a new place.
    pub placed: usize,
    pub items: bool,
    /// The filters by name, date, value, or rank.
    pub filter: bool,
    pub collapsed: bool,
    pub subtotals: bool,
    pub caption: bool,
    pub show_empty: bool,
    /// The form of the labels, the place of the subtotals, and the empty lines.
    pub form: bool,
}

pub(super) struct OpenPivot {
    sheet: u32,
    pub pivot: Pivot,
    /// Settings of the whole table that were given, as the operation names them.
    settings: Map<String, Json>,
    has_places: bool,
    has_values: bool,
    fields: BTreeMap<usize, FieldChange>,
    /// Fields that were taken out. They come back without the choices they had.
    left: BTreeSet<usize>,
}

/// The name of a field in the data.
pub(super) fn source_name(pivot: &Pivot, field: usize) -> String {
    let field = pivot.cache.fields.get(field);
    field.map(|f| f.name.to_string()).unwrap_or_default()
}

/// The three lists of fields: rows, columns, and filters.
pub(super) fn places(pivot: &Pivot) -> [Vec<Axis>; 3] {
    let pages = pivot.pages.iter().map(|p| Axis::Field(p.field)).collect();
    [pivot.rows.clone(), pivot.columns.clone(), pages]
}

fn names(pivot: &Pivot, axes: &[Axis]) -> Vec<String> {
    let name = |axis: &Axis| match axis {
        Axis::Field(field) => source_name(pivot, *field),
        Axis::Values => VALUES_NAME.to_owned(),
    };
    axes.iter().map(name).collect()
}

impl OpenPivot {
    /// Makes a change with the words of the operation.
    pub fn apply(&mut self, wish: &Wish) -> Res<()> {
        change::apply(&mut self.pivot, wish).map_err(Fault::excel)
    }

    pub fn field(&mut self, field: usize) -> &mut FieldChange {
        self.fields.entry(field).or_default()
    }

    /// The same for one field, where the operation has a setting for it.
    pub fn apply_field(&mut self, field: usize, wish: FieldWish) -> Res<()> {
        let name = source_name(&self.pivot, field);
        self.apply(&Wish {
            fields: BTreeMap::from([(name, wish)]),
            ..Wish::default()
        })
    }

    /// Changes a setting of the whole table.
    pub fn set(&mut self, name: &str, value: impl Into<Json>) -> Res<()> {
        let one = Map::from_iter([(name.to_owned(), value.into())]);
        let wish = serde_json::from_value(Json::Object(one.clone()));
        self.apply(&wish.map_err(|e| Fault::excel(e.to_string()))?)?;
        self.settings.extend(one);
        Ok(())
    }

    /// Whether something is given that all fields get after their own settings.
    pub fn is_uniform(&self) -> bool {
        let common = ["layout", "subtotals", "repeat_labels", "blank_lines"];
        common.iter().any(|name| self.settings.contains_key(*name))
    }

    pub fn place(&mut self, [rows, columns, filters]: &[Vec<Axis>; 3]) -> Res<()> {
        let count = self.pivot.fields.len();
        let before: Vec<bool> = (0..count).map(|f| self.pivot.is_on_axis(f)).collect();
        self.apply(&Wish {
            rows: Some(names(&self.pivot, rows)),
            columns: Some(names(&self.pivot, columns)),
            filters: Some(names(&self.pivot, filters)),
            ..Wish::default()
        })?;
        self.has_places = true;
        for (field, was_there) in before.into_iter().enumerate() {
            match (was_there, self.pivot.is_on_axis(field)) {
                (true, false) => {
                    self.left.insert(field);
                    if let Some(change) = self.fields.get_mut(&field) {
                        change.sort = false;
                        change.placed = 0;
                        change.items = false;
                        change.filter = false;
                        change.collapsed = false;
                    }
                }
                (false, true) if self.left.contains(&field) => {
                    let change = self.field(field);
                    change.sort = true;
                    change.items = true;
                    change.collapsed = true;
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn set_values(&mut self, values: Vec<change::ValueWish>) -> Res<()> {
        self.apply(&Wish {
            values: Some(values),
            ..Wish::default()
        })?;
        self.has_values = true;
        Ok(())
    }

    /// Says that the values were changed directly.
    pub fn values_changed(&mut self) {
        self.has_values = true;
    }

    /// All changes as one operation, or none when there are none.
    fn operation(&self, sheet: &str) -> Option<Json> {
        let pivot = &self.pivot;
        let mut op = self.settings.clone();
        if self.has_places {
            let [rows, columns, filters] = places(pivot);
            op.insert("rows".into(), json!(names(pivot, &rows)));
            op.insert("columns".into(), json!(names(pivot, &columns)));
            op.insert("filters".into(), json!(names(pivot, &filters)));
        }
        if self.has_values {
            op.insert("values".into(), self.values());
        }
        let fields: Map<String, Json> = self
            .fields
            .iter()
            .map(|(field, change)| (source_name(pivot, *field), self.field_json(*field, change)))
            .filter(|f| f.1.as_object().is_some_and(|f| !f.is_empty()))
            .collect();
        if !fields.is_empty() {
            op.insert("fields".into(), Json::Object(fields));
        }
        if op.is_empty() {
            return None;
        }
        op.insert("op".into(), "change_pivot".into());
        op.insert("name".into(), pivot.name.as_str().into());
        op.insert("sheet".into(), sheet.into());
        Some(Json::Object(op))
    }

    fn values(&self) -> Json {
        let pivot = &self.pivot;
        let value = |data: &crate::sheets::pivot::DataField| {
            let mut value = json!({
                "field": source_name(pivot, data.field),
                "function": data.function.op_name(),
                "name": &*data.name,
                "show_as": data.show_as.op_name(),
                "number_format": data.format.as_deref(),
            });
            if data.show_as.needs_field() {
                value["base_field"] = source_name(pivot, data.base_field).into();
            }
            if data.show_as.needs_item() {
                let name = match data.base_item {
                    BaseItem::Previous => Some("previous".to_owned()),
                    BaseItem::Next => Some("next".to_owned()),
                    BaseItem::Item(number) => {
                        let items = &pivot.fields[data.base_field].items;
                        let item = items.iter().find(|i| i.item == number);
                        item.map(|i| pivot.item_name(data.base_field, i))
                    }
                };
                if let Some(name) = name {
                    value["base_item"] = name.into();
                }
            }
            value
        };
        pivot.data.iter().map(value).collect()
    }

    fn field_json(&self, field: usize, change: &FieldChange) -> Json {
        let pivot = &self.pivot;
        let own = &pivot.fields[field];
        let mut json = Map::new();
        let mut put = |name: &str, value: Json| {
            json.insert(name.to_owned(), value);
        };
        let name = |item: &crate::sheets::pivot::PivotItem| pivot.item_name(field, item);
        if change.sort {
            let by = own.order_by.and_then(|at| pivot.data.get(at));
            put("sort", order_name(own.order).into());
            put("sort_by", json!(by.map(|d| &*d.name)));
        }
        if change.placed > 0 {
            let first = own.items.iter().take(change.placed).map(name);
            put("order", first.collect());
        }
        if change.items {
            let page = pivot.pages.iter().find(|p| p.field == field);
            let only = page.and_then(|p| p.item);
            let is_hidden = |i: &&crate::sheets::pivot::PivotItem| {
                i.hidden || only.is_some_and(|o| o != i.item)
            };
            let hidden = own.items.iter().filter(is_hidden).count();
            let shown = own.items.len() - hidden;
            if hidden == 0 {
                put("show", json!([]));
            } else if shown <= hidden {
                let list = own.items.iter().filter(|i| !is_hidden(i)).map(name);
                put("show", list.collect());
            } else {
                put(
                    "hide",
                    own.items.iter().filter(is_hidden).map(name).collect(),
                );
            }
        }
        if change.filter {
            let filters = pivot.filters.iter().filter(|f| f.field == field);
            let wishes: Vec<FilterWish> = filters.map(|f| FilterWish::of(pivot, f)).collect();
            put("filter", json!(wishes));
        }
        if change.collapsed {
            let closed = own.items.iter().filter(|i| i.collapsed);
            put("collapsed", closed.map(name).collect());
        }
        if change.subtotals {
            put(
                "subtotals",
                match own.subtotals.as_slice() {
                    [] => own.default_subtotal.into(),
                    functions => functions.iter().map(|f| f.op_name()).collect(),
                },
            );
        }
        if change.caption {
            put("caption", json!(own.caption.as_deref()));
        }
        if change.show_empty {
            put("show_empty", own.show_empty.into());
        }
        if change.form {
            put("layout", layout_name(own.compact, own.outline).into());
            let place = if own.subtotal_on_top { "top" } else { "bottom" };
            put("subtotals_at", place.into());
            put("repeat_labels", own.repeat_labels.into());
            put("blank_lines", own.blank_line.into());
        }
        Json::Object(json)
    }
}

pub(super) fn order_name(order: Order) -> &'static str {
    match order {
        Order::Manual => "manual",
        Order::Ascending => "ascending",
        Order::Descending => "descending",
    }
}

pub(super) fn layout_name(compact: bool, outline: bool) -> &'static str {
    match (compact, outline) {
        (true, true) => "compact",
        (false, true) => "outline",
        (_, false) => "tabular",
    }
}

impl Machine<'_> {
    /// The pivot table with this part in the file, and the sheet it is on.
    pub(super) fn stored_pivot(&self, part: &str) -> Res<(u32, &Arc<Pivot>)> {
        let sheets = self.excel.book.model.sheets.iter().enumerate();
        let mut all = sheets.flat_map(|(i, s)| s.pivots.iter().map(move |p| (i, p)));
        all.find(|(_, p)| p.part == part)
            .map(|(i, p)| (self.excel.book.id(i), p))
            .ok_or_else(|| Fault::with(424, "The pivot table was deleted."))
    }

    /// A pivot table with the changes made so far. Its cells may still be the old ones.
    pub(super) fn pivot(&self, part: &str) -> Res<&Pivot> {
        match &self.excel.open_pivot {
            Some(open) if open.pivot.part == part => Ok(&open.pivot),
            _ => self.stored_pivot(part).map(|p| &**p.1),
        }
    }

    /// The copy of a pivot table that takes changes.
    pub(super) fn open_pivot(&mut self, part: &str) -> Res<&mut OpenPivot> {
        let is_open = |o: &OpenPivot| o.pivot.part == part;
        if !self.excel.open_pivot.as_ref().is_some_and(is_open) {
            self.settle_pivot()?;
            self.excel.book.refresh()?;
            let (sheet, pivot) = self.stored_pivot(part)?;
            if let Some(reason) = pivot.obstacle.as_ref().or(pivot.cache.obstacle.as_ref()) {
                return Err(Fault::excel(format!(
                    "This pivot table cannot be changed here. {reason}"
                )));
            }
            let pivot = Pivot::clone(pivot);
            self.excel.open_pivot = Some(OpenPivot {
                sheet,
                pivot,
                settings: Map::new(),
                has_places: false,
                has_values: false,
                fields: BTreeMap::new(),
                left: BTreeSet::new(),
            });
        }
        self.excel.open_pivot.as_mut().ok_or_else(|| Fault::new(51))
    }

    /// Lets the pivot table that was changed fill its cells.
    pub fn settle_pivot(&mut self) -> Res<()> {
        let Some(open) = self.excel.open_pivot.take() else {
            return Ok(());
        };
        let sheet = self.excel.book.sheet(open.sheet)?.name.clone();
        match open.operation(&sheet) {
            Some(op) => self.apply_pivot(op),
            None => Ok(()),
        }
    }

    /// Applies an operation for pivot tables. Cells in the way are only replaced when the macro
    /// turned the question about them off, as in Excel.
    pub(super) fn apply_pivot(&mut self, mut op: Json) -> Res<()> {
        let asks = self.excel.settings.get("displayalerts");
        if matches!(asks, Some(super::super::value::Value::Bool(false))) {
            op["overwrite"] = true.into();
        }
        self.excel.book.apply(op).map_err(|mut fault| {
            if let Some(at) = fault.text.find(" Move them away, or let") {
                fault.text.truncate(at);
                fault.text.push_str(
                    " Clear them first, or let the macro set Application.DisplayAlerts to False.",
                );
            }
            fault
        })
    }

    /// Settles the changed pivot table before anything else is used. Naming another part of the
    /// same or another pivot table does not count.
    pub(super) fn leave_pivot(&mut self, thing: &Thing, name: &str) -> Res<()> {
        if self.excel.open_pivot.is_none() {
            return Ok(());
        }
        let only_names = match thing {
            Thing::Pivot(_) => true,
            Thing::Application => matches!(
                name,
                "activesheet" | "sheets" | "worksheets" | "activeworkbook" | "thisworkbook"
            ),
            Thing::Workbook => matches!(name, "activesheet" | "sheets" | "worksheets"),
            Thing::Sheets(_) => matches!(name, "" | "item"),
            Thing::Sheet(_) => name == "pivottables",
            _ => false,
        };
        if only_names {
            Ok(())
        } else {
            self.settle_pivot()
        }
    }
}
