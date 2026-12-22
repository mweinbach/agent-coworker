//! What a table looks like, its row of totals, and changes to its columns.

use serde_json::{Map, Value as Json, json};

use super::super::convert::to_long;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::{Thing, no_member, object};
use crate::sheets::model::{Area, Table};

/// How a column can be added up: the name in operations and in the file, by its number in Excel.
const TOTALS: [(&str, &str); 9] = [
    ("none", ""),
    ("sum", "sum"),
    ("average", "average"),
    ("count", "count"),
    ("count_numbers", "countNums"),
    ("min", "min"),
    ("max", "max"),
    ("std_dev", "stdDev"),
    ("var", "var"),
];

fn is_name(name: &str) -> bool {
    let is_word = name.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'));
    is_word && Area::parse(name).is_none() && name.chars().count() <= 255
}

impl Machine<'_> {
    fn change_table(&mut self, own: &str, key: &str, value: Json) -> Res<()> {
        let own = self.table(own)?.1.name;
        let mut op = json!({"op": "change_table", "name": own});
        op[key] = value;
        self.excel.book.apply(op)
    }

    /// Members of a table that are about its design, or that take it apart.
    pub(super) fn table_design_get(&mut self, own: &str, name: &str) -> Res {
        let (sheet, table) = self.table(own)?;
        match name {
            "showautofilter" | "showautofilterdropdown" => Ok(table.shows_filter.into()),
            "showtablestylerowstripes" => Ok(table.row_stripes.into()),
            "showtablestylecolumnstripes" => Ok(table.col_stripes.into()),
            "showtablestylefirstcolumn" => Ok(table.first_column.into()),
            "showtablestylelastcolumn" => Ok(table.last_column.into()),
            "sourcetype" => Ok(Value::Long(1)),
            "comment" | "summary" | "alternativetext" => Ok("".into()),
            "active" => {
                let cell = self.excel.selection().first()?;
                let is_here = self.excel.active == sheet;
                Ok((is_here && table.area.contains(cell.top, cell.left)).into())
            }
            "delete" | "unlist" => {
                self.excel
                    .book
                    .apply(json!({"op": "delete_table", "name": table.name}))?;
                if name == "delete" {
                    let range = self.excel.book.name(sheet, table.area)?;
                    self.excel
                        .book
                        .apply(json!({"op": "clear", "range": range, "what": "all"}))?;
                } else if table.style.is_some() {
                    self.excel
                        .note("Cells of a table that was turned into a range lose the colors of its style.");
                }
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn table_put(&mut self, own: &str, name: &str, value: Value) -> Res<()> {
        let flag = match name {
            "showautofilter" | "showautofilterdropdown" => Some("filter_button"),
            "showtablestylerowstripes" => Some("row_stripes"),
            "showtablestylecolumnstripes" => Some("column_stripes"),
            "showtablestylefirstcolumn" => Some("first_column"),
            "showtablestylelastcolumn" => Some("last_column"),
            "showtotals" => Some("totals"),
            _ => None,
        };
        if let Some(key) = flag {
            let is_on = self.truth(&value, true)?;
            return self.change_table(own, key, is_on.into());
        }
        match name {
            "tablestyle" => {
                let style = match self.plain(value)? {
                    Value::Empty | Value::Nothing => String::new(),
                    value => self.text(&value)?,
                };
                let style = Some(style).filter(|s| !s.is_empty());
                self.change_table(own, "style", style.unwrap_or_else(|| "none".into()).into())
            }
            "name" | "displayname" => {
                let new = self.text(&value)?;
                if !is_name(&new) {
                    return Err(Fault::excel(format!("A table cannot be named \"{new}\".")));
                }
                let old = self.table(own)?.1.name;
                if new == old {
                    return Ok(());
                }
                self.change_table(&old, "new_name", new.as_str().into())?;
                if !new.eq_ignore_ascii_case(&old) {
                    // The name means this table now, whatever had it before.
                    let renamed = &mut self.excel.renamed_tables;
                    renamed.retain(|(name, _)| !name.eq_ignore_ascii_case(&new));
                    renamed.push((old, new));
                }
                Ok(())
            }
            "showheaders" => match self.truth(&value, true)? {
                true => Ok(()),
                false => Err(Fault::with(438, "Tables always show their headers here.")),
            },
            "comment" | "summary" | "alternativetext" => {
                self.excel.note("Notes about tables were left out.");
                Ok(())
            }
            _ => no_member(),
        }
    }

    /// Adds a column before the one at a place, counted from 1, or after the last one.
    pub(super) fn add_table_column(&mut self, table: &Table, at: i32) -> Res {
        let count = table.area.cols() as i32;
        if !(1..=count + 1).contains(&at) {
            return Err(Fault::new(9));
        }
        self.excel
            .book
            .apply(json!({"op": "add_table_column", "name": table.name, "at": at}))?;
        object(Thing::TableColumn(table.name.clone(), at as u32 - 1))
    }

    pub(super) fn delete_table_column(&mut self, table: &Table, at: u32) -> Res {
        // Names that were typed into the header are known once the file was read again.
        self.excel.book.refresh()?;
        let table = self.table(&table.name)?.1;
        let column = table.columns.get(at as usize);
        let column = column.ok_or_else(|| Fault::with(424, "The column was deleted."))?;
        self.excel
            .book
            .apply(json!({"op": "delete_table_column", "name": table.name, "column": column}))?;
        Ok(Value::Empty)
    }

    pub(super) fn column_total_get(&mut self, table: &Table, at: u32) -> Res {
        let own = table.totals.get(at as usize).map_or("", String::as_str);
        let number = TOTALS.iter().position(|t| t.1 == own);
        // 9 is a formula of its own.
        Ok(number.unwrap_or(9).into())
    }

    pub(super) fn column_total_put(&mut self, table: &Table, at: u32, value: &Value) -> Res<()> {
        let value = self.plain(value.clone())?;
        let total = usize::try_from(to_long(&value)?).ok();
        let total = total
            .and_then(|i| TOTALS.get(i))
            .ok_or_else(|| Fault::excel("Write a formula into the cell of the total instead."))?;
        self.excel.book.refresh()?;
        let table = self.table(&table.name)?.1;
        let column = table.columns.get(at as usize);
        let column = column.ok_or_else(|| Fault::with(424, "The column was deleted."))?;
        if table.totals_rows == 0 {
            // The choice is kept in the row itself, so it has to be there.
            self.change_table(&table.name, "totals", true.into())?;
        }
        let totals = Map::from_iter([(column.clone(), total.0.into())]);
        self.change_table(&table.name, "column_totals", totals.into())
    }

    /// What the styles of a workbook say about a table style.
    pub(super) fn table_style_get(&mut self, style: &str, name: &str, args: &Args) -> Res {
        args.all();
        match name {
            "" | "name" | "namelocal" => Ok(style.into()),
            "builtin" => Ok(style.starts_with("TableStyle").into()),
            _ => no_member(),
        }
    }
}
