//! Pivot tables: the lists of them, the data they are made of, and new ones.

use std::rc::Rc;

use serde_json::json;

use super::super::convert::to_long;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::r1c1::to_a1;
use super::super::value::Value;
use super::{Range, SheetKind, Thing, no_member, object};
use crate::sheets::formula::rewrite::quote_sheet;
use crate::sheets::formula::token::same_name;
use crate::sheets::model::Area;
use crate::sheets::pivot::Source;

/// Which fields of a pivot table are meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    All,
    Rows,
    Columns,
    Filters,
    Values,
    Visible,
    Hidden,
    Calculated,
}

/// A part of a pivot table. The pivot table is named by its part in the file, which stays the same
/// when it gets another name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PivotThing {
    Caches,
    /// Data that a pivot table can be made of: cells or a name.
    NewCache(Rc<str>),
    /// The data of a pivot table that is there.
    Cache(Rc<str>),
    Tables(u32),
    Table(Rc<str>),
    Fields(Rc<str>, FieldKind),
    /// A field by its name in the data.
    Field(Rc<str>, Rc<str>),
    /// The names of the values as something that can be in the rows or columns.
    ValueNames(Rc<str>),
    /// One of the values by its name.
    Value(Rc<str>, Rc<str>),
    Items(Rc<str>, Rc<str>),
    /// An item by its field, its number in the data, and its name there.
    Item(Rc<str>, Rc<str>, u32, Rc<str>),
    /// The filters of a field by name, date, value, and rank.
    Filters(Rc<str>, Rc<str>),
    /// One of them, by its place.
    Filter(Rc<str>, Rc<str>, usize),
}

pub(super) fn type_name(thing: &PivotThing) -> &'static str {
    match thing {
        PivotThing::Caches => "PivotCaches",
        PivotThing::NewCache(_) | PivotThing::Cache(_) => "PivotCache",
        PivotThing::Tables(_) => "PivotTables",
        PivotThing::Table(_) => "PivotTable",
        PivotThing::Fields(..) => "PivotFields",
        PivotThing::Field(..) | PivotThing::ValueNames(_) | PivotThing::Value(..) => "PivotField",
        PivotThing::Items(..) => "PivotItems",
        PivotThing::Item(..) => "PivotItem",
        PivotThing::Filters(..) => "PivotFilters",
        PivotThing::Filter(..) => "PivotFilter",
    }
}

/// Whether a text such as "R1C1:R20C5" or "C1:C5" counts rows and columns by number.
fn is_r1c1(text: &str) -> bool {
    let digits = |text: &str| {
        let count = text.bytes().take_while(u8::is_ascii_digit).count();
        (count > 0).then(|| text[count..].to_owned())
    };
    let corner = |text: &str| {
        let after_row = text.strip_prefix('R').and_then(digits);
        let rest = after_row.clone().unwrap_or_else(|| text.to_owned());
        let after_column = rest.strip_prefix('C').and_then(digits);
        after_column
            .or(after_row)
            .is_some_and(|rest| rest.is_empty())
    };
    let text = text.to_ascii_uppercase();
    text.split(':').count() <= 2 && text.split(':').all(corner)
}

impl Machine<'_> {
    pub(super) fn pivot_get(&mut self, thing: &PivotThing, name: &str, args: &Args) -> Res {
        match thing {
            PivotThing::Caches => self.caches_get(name, args),
            PivotThing::NewCache(source) => self.new_cache_get(source, name, args),
            PivotThing::Cache(part) => self.cache_get(part, name, args),
            PivotThing::Tables(sheet) => self.pivot_tables_get(*sheet, name, args),
            PivotThing::Table(part) => self.pivot_table_get(part, name, args),
            PivotThing::Fields(part, kind) => self.pivot_fields_get(part, *kind, name, args),
            PivotThing::Field(part, field) => self.pivot_field_get(part, field, name, args),
            PivotThing::ValueNames(part) => self.value_names_get(part, name),
            PivotThing::Value(part, value) => self.pivot_value_get(part, value, name, args),
            PivotThing::Items(part, field) => self.pivot_items_get(part, field, name, args),
            PivotThing::Item(part, field, number, own) => {
                self.pivot_item_get(part, field, (*number, own), name)
            }
            PivotThing::Filters(part, field) => self.pivot_filters_get(part, field, name, args),
            PivotThing::Filter(part, field, at) => self.pivot_filter_get(part, field, *at, name),
        }
    }

    pub(super) fn pivot_put(
        &mut self,
        thing: &PivotThing,
        name: &str,
        args: &Args,
        value: Value,
    ) -> Res<()> {
        // Fields and items can be given as objects, which mean their names.
        let value = match value {
            Value::Array(_) => value,
            value => self.plain(value)?,
        };
        match thing {
            PivotThing::Cache(part) => self.cache_put(part, name, &value),
            PivotThing::NewCache(_) if is_cache_setting(name) => Ok(()),
            PivotThing::Table(part) => self.pivot_table_put(part, name, &value),
            PivotThing::Field(part, field) => self.pivot_field_put(part, field, name, args, &value),
            PivotThing::ValueNames(part) => self.value_names_put(part, name, &value),
            PivotThing::Value(part, own) => self.pivot_value_put(part, own, name, &value),
            PivotThing::Item(part, field, number, own) => {
                self.pivot_item_put(part, field, (*number, own), name, &value)
            }
            _ => no_member(),
        }
    }

    /// The parts of all pivot tables, or of those on one sheet.
    fn pivot_parts(&self, sheet: Option<u32>) -> Res<Vec<Rc<str>>> {
        let index = sheet.map(|s| self.excel.book.index(s)).transpose()?;
        let sheets = self.excel.book.model.sheets.iter().enumerate();
        let sheets = sheets.filter(|(i, _)| index.is_none_or(|index| index == *i));
        let parts = sheets.flat_map(|(_, s)| s.pivots.iter().map(|p| Rc::from(p.part.as_str())));
        Ok(parts.collect())
    }

    /// One pivot table for each of the different sources of data.
    fn cache_parts(&self) -> Vec<Rc<str>> {
        let mut seen = Vec::new();
        let sheets = self.excel.book.model.sheets.iter();
        for pivot in sheets.flat_map(|s| &s.pivots) {
            if !seen.iter().any(|(cache, _)| *cache == pivot.cache.part) {
                seen.push((pivot.cache.part.clone(), Rc::from(pivot.part.as_str())));
            }
        }
        seen.into_iter().map(|s| s.1).collect()
    }

    fn caches_get(&mut self, name: &str, args: &Args) -> Res {
        match name {
            "count" => Ok(self.cache_parts().len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let at = usize::try_from(self.long(&index, 0)? - 1).map_err(|_| Fault::new(9))?;
                let part = self.cache_parts().into_iter().nth(at);
                object(Thing::Pivot(PivotThing::Cache(
                    part.ok_or_else(|| Fault::new(9))?,
                )))
            }
            "create" | "add" => {
                let [kind, source, _] = args.bind(["sourcetype", "sourcedata", "version"])?;
                match self.long(&kind, 1)? {
                    1 => {}
                    2 => return self.refuse("load data from outside (PivotCaches.Create)"),
                    3 => {
                        return Err(Fault::excel(
                            "Pivot tables from several ranges cannot be made here. Put the data into one table first.",
                        ));
                    }
                    _ => {
                        return Err(Fault::excel(
                            "Pivot tables can only be made from cells or a table here.",
                        ));
                    }
                }
                let source = self.pivot_source(&source)?;
                object(Thing::Pivot(PivotThing::NewCache(source.into())))
            }
            _ => no_member(),
        }
    }

    /// Where the data of a pivot table is, as operations name it. Recorded macros write
    /// "Sheet1!R1C1:R20C5".
    pub(super) fn pivot_source(&mut self, value: &Value) -> Res<String> {
        if let Some(range) = range_in(value) {
            return self.full_address(&range);
        }
        let text = self.text(value)?;
        let text = text.trim().trim_start_matches('=');
        let model = &self.excel.book.model;
        let mut tables = model.sheets.iter().flat_map(|s| &s.tables);
        if tables.any(|t| same_name(&t.name, text))
            || model.names.iter().any(|n| same_name(&n.name, text))
        {
            return Ok(text.to_owned());
        }
        // A table can be named with its parts, such as "Sales[#All]".
        if let Some((table, _)) = text.split_once('[') {
            return Ok(table.to_owned());
        }
        self.place_text(text)
    }

    /// Cells in a text in either way of writing, with the name of their sheet.
    fn place_text(&self, text: &str) -> Res<String> {
        let (sheet, cells) = match text.rsplit_once('!') {
            Some((sheet, cells)) => (sheet.to_owned(), cells),
            None => {
                let active = &self.excel.book.sheet(self.excel.active)?.name;
                (quote_sheet(active), text)
            }
        };
        // Recorded macros can also name the file, as in "[Sales.xlsm]Data".
        let sheet = match sheet.split_once(']') {
            Some((_, name)) if sheet.starts_with("'[") => format!("'{name}"),
            Some((_, name)) if sheet.starts_with('[') => name.to_owned(),
            _ => sheet,
        };
        let cells = if is_r1c1(cells) {
            to_a1(cells, 0, 0)
        } else {
            cells.to_owned()
        };
        if Area::parse(&cells).is_none() {
            return Err(Fault::excel(format!(
                "There is no table, name, or range \"{text}\"."
            )));
        }
        Ok(format!("{sheet}!{cells}"))
    }

    fn new_cache_get(&mut self, source: &str, name: &str, args: &Args) -> Res {
        match name {
            "sourcedata" => Ok(source.into()),
            "sourcetype" => Ok(Value::Long(1)),
            "createpivottable" => {
                let [at, table, _, _] = args.bind([
                    "tabledestination",
                    "tablename",
                    "readdata",
                    "defaultversion",
                ])?;
                self.create_pivot(source, &at, &table)
            }
            "refresh" => Ok(Value::Empty),
            _ => no_member(),
        }
    }

    fn create_pivot(&mut self, source: &str, at: &Value, name: &Value) -> Res {
        self.settle_pivot()?;
        let mut op = json!({"op": "create_pivot", "source": source});
        let place = match range_in(at) {
            Some(range) => self.excel.book.name(range.sheet, range.first()?)?,
            None => match self.text(at)? {
                text if text.is_empty() => {
                    // Without a place it gets a sheet of its own.
                    self.sheets_get(&SheetKind::Worksheets, "add", &Args::default())?;
                    self.excel.book.name(self.excel.active, Area::cell(2, 0))?
                }
                text => self.place_text(&text)?,
            },
        };
        op["at"] = place.into();
        if !name.is_missing() {
            op["name"] = self.text(name)?.into();
        }
        let before = self.pivot_parts(None)?;
        self.apply_pivot(op)?;
        let mut parts = self.pivot_parts(None)?.into_iter();
        let part = parts.find(|p| !before.contains(p));
        object(Thing::Pivot(PivotThing::Table(
            part.ok_or_else(|| Fault::new(51))?,
        )))
    }

    fn cache_get(&mut self, part: &str, name: &str, args: &Args) -> Res {
        match name {
            "sourcedata" => self.source_data(part),
            "sourcetype" => {
                let source = &self.pivot(part)?.cache.source;
                Ok(Value::Long(if matches!(source, Source::Other(_)) {
                    2
                } else {
                    1
                }))
            }
            "index" => {
                let cache = self.pivot(part)?.cache.part.clone();
                let own = self.cache_parts().into_iter().position(|p| {
                    self.stored_pivot(&p)
                        .is_ok_and(|(_, p)| p.cache.part == cache)
                });
                Ok((own.unwrap_or(0) + 1).into())
            }
            "refresh" => self.refresh_pivot(part),
            "createpivottable" => {
                let [at, table, _, _] = args.bind([
                    "tabledestination",
                    "tablename",
                    "readdata",
                    "defaultversion",
                ])?;
                let source = self.source_text(part)?;
                self.create_pivot(&source, &at, &table)
            }
            "refreshonfileopen" | "optimizecache" | "savepassword" => Ok(Value::Bool(false)),
            "enablerefresh" => Ok(Value::Bool(true)),
            "missingitemslimit" => Ok(Value::Long(-1)),
            "parent" => object(Thing::Workbook),
            _ => no_member(),
        }
    }

    fn cache_put(&mut self, part: &str, name: &str, value: &Value) -> Res<()> {
        match name {
            "sourcedata" => self.change_source(part, value),
            _ if is_cache_setting(name) => Ok(()),
            _ => no_member(),
        }
    }

    /// Where the data is, as an operation names it.
    pub(super) fn source_text(&self, part: &str) -> Res<String> {
        match &self.pivot(part)?.cache.source {
            Source::Range { sheet, area } => Ok(format!("{}!{area}", quote_sheet(sheet))),
            Source::Name(name) => Ok(name.clone()),
            other => Err(no_place(other)),
        }
    }

    /// The same as Excel gives it, with the numbers of rows and columns.
    pub(super) fn source_data(&self, part: &str) -> Res {
        Ok(match &self.pivot(part)?.cache.source {
            Source::Range { sheet, area } => format!(
                "{}!R{}C{}:R{}C{}",
                quote_sheet(sheet),
                area.top + 1,
                area.left + 1,
                area.bottom + 1,
                area.right + 1
            ),
            Source::Name(name) => name.clone(),
            other => return Err(no_place(other)),
        }
        .into())
    }

    pub(super) fn change_source(&mut self, part: &str, value: &Value) -> Res<()> {
        self.settle_pivot()?;
        let source = self.pivot_source(value)?;
        let mut op = self.named_pivot("change_pivot", part)?;
        op["source"] = source.into();
        self.apply_pivot(op)
    }

    /// An operation for one pivot table, which says where it is.
    pub(super) fn named_pivot(&self, op: &str, part: &str) -> Res<serde_json::Value> {
        let (sheet, pivot) = self.stored_pivot(part)?;
        let sheet = &self.excel.book.sheet(sheet)?.name;
        Ok(json!({"op": op, "name": pivot.name, "sheet": sheet}))
    }

    pub(super) fn refresh_pivot(&mut self, part: &str) -> Res {
        self.settle_pivot()?;
        let op = self.named_pivot("refresh_pivot", part)?;
        self.apply_pivot(op)?;
        Ok(Value::Bool(true))
    }

    /// Workbook.RefreshAll, for the data that is in the workbook.
    pub(super) fn refresh_all(&mut self) -> Res {
        self.excel.book.refresh()?;
        if self
            .excel
            .book
            .model
            .sheets
            .iter()
            .any(|s| !s.pivots.is_empty())
        {
            self.apply_pivot(json!({"op": "refresh_pivot"}))?;
        }
        self.excel
            .note("Pivot tables were refreshed. Data from outside of the workbook was not loaded.");
        Ok(Value::Empty)
    }

    pub(super) fn pivot_tables_get(&mut self, sheet: u32, name: &str, args: &Args) -> Res {
        let parts = self.pivot_parts(Some(sheet))?;
        let table = |part: Rc<str>| object(Thing::Pivot(PivotThing::Table(part)));
        match name {
            "count" => Ok(parts.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let found = match &index {
                    Value::Text(text) => parts
                        .iter()
                        .find(|part| self.pivot(part).is_ok_and(|p| same_name(&p.name, text))),
                    index => usize::try_from(to_long(index)? - 1)
                        .ok()
                        .and_then(|at| parts.get(at)),
                };
                match found {
                    Some(part) => table(part.clone()),
                    None => Err(Fault::excel(format!(
                        "There is no such pivot table on the sheet \"{}\".",
                        self.excel.book.sheet(sheet)?.name
                    ))),
                }
            }
            "add" => {
                let [cache, at, name, _, _] = args.bind([
                    "pivotcache",
                    "tabledestination",
                    "tablename",
                    "readdata",
                    "defaultversion",
                ])?;
                let source = self.cache_source(&cache)?;
                self.create_pivot(&source, &at, &name)
            }
            _ => no_member(),
        }
    }

    /// The data that a PivotCache object stands for.
    pub(super) fn cache_source(&self, cache: &Value) -> Res<String> {
        let thing = match cache {
            Value::Object(o) => o.as_excel(),
            _ => None,
        };
        match thing {
            Some(Thing::Pivot(PivotThing::NewCache(source))) => Ok(source.to_string()),
            Some(Thing::Pivot(PivotThing::Cache(part))) => self.source_text(part),
            _ => Err(Fault::new(13)),
        }
    }

    /// The way of old macros, Worksheet.PivotTableWizard.
    pub(super) fn pivot_wizard(&mut self, args: &Args) -> Res {
        let given = args.bind_list(&[
            "sourcetype",
            "sourcedata",
            "tabledestination",
            "tablename",
            "rowgrand",
            "columngrand",
            "savedata",
            "hasautoformat",
            "autopage",
            "reserved",
            "backgroundquery",
            "optimizecache",
            "pagefieldorder",
            "pagefieldwrapcount",
            "readdata",
            "connection",
        ])?;
        let source = Args::new(given[..2].to_vec());
        let cache = self.caches_get("create", &source)?;
        let source = self.cache_source(&cache)?;
        let made = self.create_pivot(&source, &given[2], &given[3])?;
        if let Value::Object(o) = &made
            && let Some(Thing::Pivot(table)) = o.as_excel()
        {
            for (name, value) in [("rowgrand", &given[4]), ("columngrand", &given[5])] {
                if !value.is_missing() {
                    self.pivot_put(table, name, &Args::default(), value.clone())?;
                }
            }
        }
        Ok(made)
    }

    /// The pivot table that a cell belongs to.
    pub(super) fn pivot_at(&self, range: &Range) -> Res<Option<Rc<str>>> {
        let area = range.first()?;
        let pivots = &self.excel.book.sheet(range.sheet)?.pivots;
        let found = pivots.iter().find(|p| p.contains(area.top, area.left));
        Ok(found.map(|p| Rc::from(p.part.as_str())))
    }
}

/// The range that a value is, if it is one.
pub(super) fn range_in(value: &Value) -> Option<Range> {
    match value {
        Value::Object(o) => match o.as_excel() {
            Some(Thing::Range(range)) => Some(range.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Why a pivot table has no single place in this workbook with its data.
fn no_place(source: &Source) -> Box<Fault> {
    let reason = source.why_unread();
    Fault::excel(reason.unwrap_or_else(|| "The data comes from several places.".into()))
}

/// Settings of the data that recorded macros write and that change nothing here.
fn is_cache_setting(name: &str) -> bool {
    [
        "refreshonfileopen",
        "missingitemslimit",
        "enablerefresh",
        "optimizecache",
        "backgroundquery",
        "refreshperiod",
        "maintainconnection",
        "upgradeonrefresh",
    ]
    .contains(&name)
}
