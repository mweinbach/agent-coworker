//! The members of a pivot table.

use std::rc::Rc;

use serde_json::json;

use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::pivot_state::places;
use super::pivots::{FieldKind, PivotThing};
use super::{Thing, no_member, object};
use crate::sheets::model::Area;
use crate::sheets::pivot::change::VALUES_NAME;
use crate::sheets::pivot::find::value_cell;
use crate::sheets::pivot::{Axis, Pivot};

/// Settings that recorded macros write and that change nothing here, with what Excel starts with.
const SETTINGS: [(&str, Start); 34] = [
    ("allowmultiplefilters", Start::No),
    ("alttext", Start::Text),
    ("autoformat", Start::Yes),
    ("cacheindex", Start::Number(1)),
    ("calculatedmembersinfilters", Start::No),
    ("compactrowindent", Start::Number(1)),
    ("displaycontexttooltips", Start::Yes),
    ("displayemptycolumn", Start::No),
    ("displayemptyrow", Start::No),
    ("displayimmediateitems", Start::Yes),
    ("displaymemberpropertytooltips", Start::No),
    ("enabledatavalueediting", Start::No),
    ("enabledrilldown", Start::Yes),
    ("enablefielddialog", Start::Yes),
    ("enablefieldlist", Start::Yes),
    ("enablewizard", Start::Yes),
    ("enablewriteback", Start::No),
    ("fieldlistsortascending", Start::No),
    ("hasautoformat", Start::Yes),
    ("ingriddropzones", Start::No),
    ("manualupdate", Start::No),
    ("pagefieldorder", Start::Number(2)),
    ("pagefieldwrapcount", Start::Number(0)),
    ("preserveformatting", Start::Yes),
    ("printdrillindicators", Start::No),
    ("printtitles", Start::No),
    ("repeatitemsoneachprintedpage", Start::Yes),
    ("savedata", Start::Yes),
    ("showdrillindicators", Start::Yes),
    ("smallgrid", Start::No),
    ("sortusingcustomlists", Start::Yes),
    ("subtotalhiddenpageitems", Start::No),
    ("summary", Start::Text),
    ("totalsannotation", Start::No),
];

/// Settings that would change what the pivot table shows, which the file keeps as it is.
const KEPT: [(&str, Start); 11] = [
    ("compactlayoutcolumnheader", Start::Text),
    ("compactlayoutrowheader", Start::Text),
    ("displayerrorstring", Start::No),
    ("displayfieldcaptions", Start::Yes),
    ("displaynullstring", Start::Yes),
    ("errorstring", Start::Text),
    ("grandtotalname", Start::Text),
    ("nullstring", Start::Text),
    ("showtablestylecolumnheaders", Start::Yes),
    ("showtablestylerowheaders", Start::Yes),
    ("showvaluesrow", Start::No),
];

#[derive(Clone, Copy)]
enum Start {
    Yes,
    No,
    Number(i32),
    Text,
}

impl Start {
    fn value(self) -> Value {
        match self {
            Self::Yes => Value::Bool(true),
            Self::No => Value::Bool(false),
            Self::Number(v) => Value::Long(v),
            Self::Text => "".into(),
        }
    }
}

fn setting(name: &str) -> Option<Start> {
    let mut all = SETTINGS.iter().chain(&KEPT);
    all.find(|s| s.0 == name).map(|s| s.1)
}

impl Machine<'_> {
    pub(super) fn pivot_table_get(&mut self, part: &Rc<str>, name: &str, args: &Args) -> Res {
        let fields = |kind| object(Thing::Pivot(PivotThing::Fields(part.clone(), kind)));
        match name {
            "" | "name" | "value" => Ok(self.pivot(part)?.name.as_str().into()),
            "pivotfields" => fields(FieldKind::All),
            "rowfields" => fields(FieldKind::Rows),
            "columnfields" => fields(FieldKind::Columns),
            "pagefields" => fields(FieldKind::Filters),
            "datafields" => fields(FieldKind::Values),
            "visiblefields" => fields(FieldKind::Visible),
            "hiddenfields" => fields(FieldKind::Hidden),
            "calculatedfields" => fields(FieldKind::Calculated),
            "datapivotfield" => object(Thing::Pivot(PivotThing::ValueNames(part.clone()))),
            "pivotcache" => object(Thing::Pivot(PivotThing::Cache(part.clone()))),
            "sourcedata" => self.source_data(part),
            "parent" => object(Thing::Sheet(self.stored_pivot(part)?.0)),
            "refreshtable" | "update" => self.refresh_pivot(part),
            "rowgrand" => Ok(self.pivot(part)?.total_column.into()),
            "columngrand" => Ok(self.pivot(part)?.total_row.into()),
            "tablestyle2" | "tablestyle" => {
                Ok(self.pivot(part)?.style.name.as_deref().unwrap_or("").into())
            }
            "mergelabels" => Ok(self.pivot(part)?.merge_labels.into()),
            "showtablestylerowstripes" => Ok(self.pivot(part)?.style.row_stripes.into()),
            "showtablestylecolumnstripes" => Ok(self.pivot(part)?.style.column_stripes.into()),
            "version" | "pivottableversion" => Ok(Value::Long(6)),
            "tablerange1" | "tablerange2" | "databodyrange" | "columnrange" | "rowrange"
            | "pagerange" | "datalabelrange" => self.pivot_range(part, name),
            "adddatafield" => self.add_value(part, args),
            "addfields" => self.add_fields(part, args),
            "cleartable" => self.clear_table(part),
            "clearallfilters" => {
                let open = self.open_pivot(part)?;
                for field in 0..open.pivot.fields.len() {
                    open.show_all(field);
                }
                Ok(Value::Empty)
            }
            "changepivotcache" => {
                let [cache] = args.bind(["pivotcache"])?;
                let source = self.cache_source(&cache)?;
                self.change_source(part, &source.into())?;
                Ok(Value::Empty)
            }
            "rowaxislayout" => {
                let [layout] = args.bind(["rowlayout"])?;
                let layout = match self.long(&layout, 0)? {
                    0 => "compact",
                    1 => "tabular",
                    2 => "outline",
                    _ => return Err(Fault::new(5)),
                };
                self.set_pivot(part, "layout", layout)
            }
            "subtotallocation" => {
                let [place] = args.bind(["location"])?;
                let place = match self.long(&place, 1)? {
                    1 => "top",
                    2 => "bottom",
                    _ => return Err(Fault::new(5)),
                };
                self.set_pivot(part, "subtotals", place)
            }
            "repeatalllabels" => {
                let [repeat] = args.bind(["repeat"])?;
                let repeat = self.long(&repeat, 2)? == 2;
                self.set_pivot(part, "repeat_labels", repeat)
            }
            "getpivotdata" => self.pivot_data(part, args),
            "pivotselect" => {
                let [what, _, _] = args.bind(["name", "mode", "usestandardname"])?;
                let whole = self.text(&what)?.is_empty();
                let range = if whole { "tablerange2" } else { "tablerange1" };
                let range = self.pivot_range(part, range)?;
                match super::pivots::range_in(&range) {
                    Some(range) => self.range_get(&range, "select", &Args::default()),
                    None => Err(Fault::new(51)),
                }
            }
            "showpages" | "drilldown" | "drillup" | "drillto" | "pivotchart" | "createcubefile"
            | "changeconnection" | "listformulas" | "pivotformulas" => Err(Fault::with(
                438,
                format!("PivotTable.{name} cannot be used here."),
            )),
            _ => match setting(name) {
                Some(start) => {
                    let known = self.excel.settings.get(&format!("{part}|{name}"));
                    Ok(known.cloned().unwrap_or_else(|| start.value()))
                }
                None => no_member(),
            },
        }
    }

    pub(super) fn pivot_table_put(&mut self, part: &Rc<str>, name: &str, value: &Value) -> Res<()> {
        match name {
            "" | "name" | "value" => {
                self.settle_pivot()?;
                let mut op = self.named_pivot("change_pivot", part)?;
                op["new_name"] = self.text(value)?.into();
                self.apply_pivot(op)
            }
            // The names say which lines are added up, not where the totals stand.
            "rowgrand" => self.set_pivot_truth(part, "total_column", value),
            "columngrand" => self.set_pivot_truth(part, "total_row", value),
            "mergelabels" => self.set_pivot_truth(part, "merge_labels", value),
            "showtablestylerowstripes" => self.set_pivot_truth(part, "row_stripes", value),
            "showtablestylecolumnstripes" => self.set_pivot_truth(part, "column_stripes", value),
            "tablestyle2" | "tablestyle" => {
                let style = self.text(value)?;
                self.set_pivot(part, "style", style).map(|_| ())
            }
            "sourcedata" => self.change_source(part, value),
            _ => {
                if setting(name).is_none() {
                    return no_member();
                }
                let known = self.pivot_table_get(part, name, &Args::default())?;
                let is_other = self.text(&known)? != self.text(value)?;
                if is_other && KEPT.iter().any(|k| k.0 == name) {
                    self.excel
                        .note("Some captions and headings of a pivot table were left as they are.");
                }
                let key = format!("{part}|{name}");
                self.excel.settings.insert(key, value.clone());
                Ok(())
            }
        }
    }

    fn set_pivot(&mut self, part: &str, name: &str, value: impl Into<serde_json::Value>) -> Res {
        self.open_pivot(part)?.set(name, value)?;
        Ok(Value::Empty)
    }

    fn set_pivot_truth(&mut self, part: &str, name: &str, value: &Value) -> Res<()> {
        let value = self.truth(value, true)?;
        self.set_pivot(part, name, value).map(|_| ())
    }

    fn pivot_range(&mut self, part: &str, name: &str) -> Res {
        self.settle_pivot()?;
        let (sheet, pivot) = self.stored_pivot(part)?;
        match range_of(pivot, name) {
            Some(area) => Ok(self.excel.cells(sheet, area)),
            None if name == "pagerange" => Ok(Value::Nothing),
            None => Err(Fault::excel(
                "The pivot table does not have such cells now. Give it fields first.",
            )),
        }
    }

    /// AddFields, which older macros use to fill a pivot table at once.
    fn add_fields(&mut self, part: &str, args: &Args) -> Res {
        let [rows, columns, pages, keeps] =
            args.bind(["rowfields", "columnfields", "pagefields", "addtotable"])?;
        let keeps = self.truth(&keeps, false)?;
        let mut given = Vec::new();
        for list in [&rows, &columns, &pages] {
            let names: Vec<Value> = match list {
                Value::Missing => Vec::new(),
                Value::Array(array) => array.values().to_vec(),
                one => vec![one.clone()],
            };
            let names = names.iter().map(|n| self.text(n));
            given.push((names.collect::<Res<Vec<String>>>()?, list.is_missing()));
        }
        let open = self.open_pivot(part)?;
        let mut lists = places(&open.pivot);
        for (list, (names, is_missing)) in lists.iter_mut().zip(&given) {
            if !keeps && !is_missing {
                list.clear();
            }
            for name in names {
                let axis = match open.pivot.field(name) {
                    Some(field) => Axis::Field(field),
                    None if matches!(&**name, VALUES_NAME | "Data") => Axis::Values,
                    None => {
                        return Err(Fault::excel(format!(
                            "The pivot table has no field \"{name}\"."
                        )));
                    }
                };
                if !list.contains(&axis) {
                    list.push(axis);
                }
            }
        }
        open.place(&lists)?;
        Ok(Value::Bool(true))
    }

    /// Takes everything out of the pivot table, which stays in its place.
    fn clear_table(&mut self, part: &str) -> Res {
        let open = self.open_pivot(part)?;
        for field in 0..open.pivot.fields.len() {
            open.show_all(field);
        }
        open.place(&Default::default())?;
        open.set_values(Vec::new())?;
        Ok(Value::Empty)
    }

    /// The cell with the total of some items.
    fn pivot_data(&mut self, part: &str, args: &Args) -> Res {
        self.settle_pivot()?;
        let mut given = Vec::new();
        for value in args.all() {
            given.push(self.plain(value.clone())?);
        }
        let mut given = given.into_iter();
        let wanted = match given.next() {
            Some(value) => self.text(&value)?,
            None => {
                let pivot = self.pivot(part)?;
                let first = pivot.data.first();
                first.map(|d| d.name.to_string()).unwrap_or_default()
            }
        };
        let mut items = Vec::new();
        while let Some(field) = given.next() {
            let item = given.next().ok_or_else(|| Fault::new(5))?;
            let item = super::worksheet_function::to_model(&item)?;
            items.push((self.text(&field)?, item));
        }
        let (sheet, pivot) = self.stored_pivot(part)?;
        let (row, col) = value_cell(pivot, &wanted, &items)
            .ok_or_else(|| Fault::excel("The pivot table does not show such a value."))?;
        Ok(self.excel.cells(sheet, Area::cell(row, col)))
    }

    /// Range.PivotTable, and the field and item that a cell of one shows.
    pub(super) fn pivot_of_range(&mut self, range: &super::Range, name: &str) -> Res {
        let nothing = || Fault::excel("The cell does not belong to a pivot table.");
        let part = self.pivot_at(range)?.ok_or_else(nothing)?;
        if name == "pivottable" {
            return object(Thing::Pivot(PivotThing::Table(part)));
        }
        let area = range.first()?;
        let pivot = self.pivot(&part)?;
        let found = label_at(pivot, area.top, area.left);
        let Some((field, place)) = found else {
            return Err(Fault::excel("The cell does not show a field."));
        };
        let own: Rc<str> = super::pivot_state::source_name(pivot, field).into();
        if name == "pivotfield" {
            return object(Thing::Pivot(PivotThing::Field(part, own)));
        }
        let item = place.and_then(|at| pivot.fields[field].items.get(at as usize));
        let item = item.ok_or_else(|| Fault::excel("The cell does not show an item."))?;
        let thing = super::pivot_fields::item_thing(pivot, &part, field, item.item);
        object(Thing::Pivot(thing))
    }

    /// Range.Group and Range.Ungroup on a label of a pivot table. Tells whether it was one.
    pub(super) fn group_pivot(&mut self, range: &super::Range, wish: Option<&Args>) -> Res<bool> {
        let Some(part) = self.pivot_at(range)? else {
            return Ok(false);
        };
        let area = range.first()?;
        let pivot = self.pivot(&part)?;
        let (field, _) = label_at(pivot, area.top, area.left)
            .ok_or_else(|| Fault::excel("Select a label of the field that should be grouped."))?;
        let labels = || -> Vec<String> {
            let mut labels = Vec::new();
            for area in range.areas.borrow().iter() {
                for row in area.top..=area.bottom.min(pivot.area.bottom) {
                    for col in area.left..=area.right.min(pivot.area.right) {
                        if let Some((own, Some(place))) = label_at(pivot, row, col)
                            && own == field
                            && let Some(item) = pivot.fields[field].items.get(place as usize)
                        {
                            labels.push(pivot.item_name(field, item));
                        }
                    }
                }
            }
            labels
        };
        let name = super::pivot_state::source_name(pivot, field);
        let own = &pivot.cache.fields[field];
        let steps = own.shown_items().iter().all(|i| {
            use crate::sheets::pivot::Item;
            matches!(i, Item::Blank | Item::Number(_) | Item::Date(_))
        });
        let has_dates = own.has_dates();
        let group = match wish {
            None => serde_json::Value::Null,
            Some(args) if steps => {
                let [start, end, by, periods] = args.bind(["start", "end", "by", "periods"])?;
                let mut group = json!({});
                for (key, value) in [("start", &start), ("end", &end)] {
                    let value = self.plain(value.clone())?;
                    if !matches!(value, Value::Missing | Value::Bool(_)) {
                        group[key] = self.number(&value)?.into();
                    }
                }
                group["by"] = match (&periods, has_dates) {
                    (Value::Array(list), true) => {
                        let mut names = Vec::new();
                        let all = [
                            "seconds", "minutes", "hours", "days", "months", "quarters", "years",
                        ];
                        for (is_on, name) in list.values().to_vec().iter().zip(all) {
                            if self.truth(is_on, false)? {
                                names.push(name);
                            }
                        }
                        match (names.as_slice(), by.is_missing()) {
                            // Several days in one step.
                            (["days"], false) => self.number(&by)?.into(),
                            _ => json!(names),
                        }
                    }
                    (_, true) => json!(["months"]),
                    (_, false) if by.is_missing() => 10.into(),
                    (_, false) => self.number(&by)?.into(),
                };
                group
            }
            Some(_) => json!({"groups": {"Group1": labels()}}),
        };
        self.settle_pivot()?;
        let mut op = self.named_pivot("change_pivot", &part)?;
        op["fields"] = json!({name: {"group": group}});
        self.apply_pivot(op)?;
        Ok(true)
    }
}

/// The cells that a part of a pivot table takes.
fn range_of(pivot: &Pivot, name: &str) -> Option<Area> {
    let area = pivot.area;
    let first_row = area.top + pivot.first_data_row;
    let first_col = area.left + pivot.first_data_col;
    let within = |top, left, bottom, right| {
        let found = Area {
            top,
            left,
            bottom,
            right,
        };
        (top <= bottom && left <= right && area.covers(found)).then_some(found)
    };
    match name {
        "tablerange1" => Some(area),
        "tablerange2" => Some(pivot.frame().whole()),
        "pagerange" => pivot.page_area(),
        "databodyrange" if !pivot.data.is_empty() => {
            within(first_row, first_col, area.bottom, area.right)
        }
        // The heading of the rows belongs to them.
        "rowrange" if !pivot.rows.is_empty() => within(
            first_row.saturating_sub(1).max(area.top),
            area.left,
            area.bottom,
            first_col.saturating_sub(1).max(area.left),
        ),
        "columnrange" => within(area.top, first_col, first_row.saturating_sub(1), area.right),
        "datalabelrange" if !pivot.data.is_empty() => Some(Area::cell(area.top, area.left)),
        _ => None,
    }
}

/// The levels of the rows that share a column of labels.
fn levels_in(pivot: &Pivot, col: u32) -> std::ops::RangeInclusive<usize> {
    let mut at = 0;
    let mut first = 0;
    for (level, axis) in pivot.rows.iter().enumerate() {
        let shares = match axis {
            Axis::Field(field) => pivot.fields[*field].is_compact(),
            Axis::Values => pivot.compact,
        };
        let is_last = level + 1 == pivot.rows.len();
        if at == col && (!shares || is_last) {
            return first..=level;
        }
        if !shares {
            at += 1;
            first = level + 1;
        }
    }
    0..=0
}

/// The field whose name or item a cell shows, and the place of the item in the list of the field.
fn label_at(pivot: &Pivot, row: u32, col: u32) -> Option<(usize, Option<u32>)> {
    for (page, (top, left)) in pivot.pages.iter().zip(pivot.page_cells()) {
        if row == top && (col == left || col == left + 1) {
            return Some((page.field, None));
        }
    }
    let row = row.checked_sub(pivot.area.top)?;
    let col = col.checked_sub(pivot.area.left)?;
    let field = |axis: Option<&Axis>| match axis {
        Some(Axis::Field(field)) => Some(*field),
        _ => None,
    };
    if col < pivot.first_data_col {
        let levels = levels_in(pivot, col);
        let Some(line) = row.checked_sub(pivot.first_data_row) else {
            return field(pivot.rows.get(*levels.start())).map(|f| (f, None));
        };
        let line = pivot.row_lines.get(line as usize)?;
        let level = (*levels.end()).min(line.path.len().checked_sub(1)?);
        let place = line.path.get(level).copied();
        return field(pivot.rows.get(level)).map(|f| (f, place));
    }
    let level = row.checked_sub(pivot.first_header_row)? as usize;
    if row >= pivot.first_data_row {
        return None;
    }
    let line = pivot
        .column_lines
        .get((col - pivot.first_data_col) as usize)?;
    field(pivot.columns.get(level)).map(|f| (f, line.path.get(level).copied()))
}
