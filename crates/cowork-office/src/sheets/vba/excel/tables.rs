//! Tables, with their columns and rows.

use serde_json::json;

use super::super::book::Written;
use super::super::convert::{to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::filters::{FilterOf, FilterThing};
use super::{By, Thing, no_member, object};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, Table};

impl Machine<'_> {
    /// A table and the sheet it is on.
    pub(super) fn table(&mut self, name: &str) -> Res<(u32, Table)> {
        self.excel.book.refresh_for_names()?;
        let name = self.excel.table_name(name);
        let sheets = self.excel.book.model.sheets.iter().enumerate();
        let mut tables = sheets.flat_map(|(i, s)| s.tables.iter().map(move |t| (i, t)));
        let found = tables
            .find(|(_, t)| t.name.eq_ignore_ascii_case(&name))
            .map(|(i, t)| (i, t.clone()));
        let (index, table) =
            found.ok_or_else(|| Fault::with(424, format!("The table \"{name}\" is gone.")))?;
        Ok((self.excel.book.id(index), table))
    }

    pub(super) fn tables_get(&mut self, sheet: u32, name: &str, args: &Args) -> Res {
        self.excel.book.refresh_for_names()?;
        match name {
            "count" => Ok(self.excel.book.sheet(sheet)?.tables.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let tables = &self.excel.book.sheet(sheet)?.tables;
                let found = match &index {
                    Value::Text(text) => tables.iter().find(|t| t.name.eq_ignore_ascii_case(text)),
                    index => usize::try_from(to_long(index)? - 1)
                        .ok()
                        .and_then(|i| tables.get(i)),
                };
                let Some(found) = found else {
                    let shown = to_text(&index)?;
                    return Err(Fault::with(
                        9,
                        format!("There is no table \"{}\" on the sheet.", &*shown),
                    ));
                };
                object(Thing::Table(found.name.clone()))
            }
            "add" => {
                let [kind, source, _, has_header, _, style] = args.bind([
                    "sourcetype",
                    "source",
                    "linksource",
                    "xllistobjecthasheaders",
                    "destination",
                    "tablestylename",
                ])?;
                if self.long(&kind, 1)? != 1 {
                    return self.refuse("load data from outside (ListObjects.Add)");
                }
                let source = if source.is_missing() {
                    self.excel.selection()
                } else {
                    self.range_argument(&source)?
                };
                let mut area = source.first()?;
                if area.cells() == 1 {
                    area = super::range::region(self.excel.book.sheet(sheet)?, area);
                }
                if self.long(&has_header, 0)? == 2 {
                    self.add_header(sheet, &mut area)?;
                }
                let name = self.free_table_name();
                let mut op = json!({"op": "add_table", "range": self.excel.book.name(sheet, area)?, "name": name});
                if !style.is_missing() {
                    op["style"] = self.text(&style)?.into();
                }
                self.excel.book.apply(op)?;
                object(Thing::Table(name))
            }
            _ => no_member(),
        }
    }

    /// Puts names above cells that have none, which moves the cells down.
    fn add_header(&mut self, sheet: u32, area: &mut Area) -> Res<()> {
        self.push_away(
            sheet,
            Area {
                bottom: area.top,
                ..*area
            },
            true,
        )?;
        for (i, col) in (area.left..=area.right).enumerate() {
            self.excel.book.write(
                sheet,
                area.top,
                col,
                Written::Text(format!("Column{}", i + 1)),
            )?;
        }
        area.bottom += 1;
        Ok(())
    }

    fn free_table_name(&self) -> String {
        let tables = || self.excel.book.model.sheets.iter().flat_map(|s| &s.tables);
        let mut number = tables().count() + 1;
        loop {
            let name = format!("Table{number}");
            if !tables().any(|t| t.name.eq_ignore_ascii_case(&name)) {
                return name;
            }
            number += 1;
        }
    }

    fn table_area(&mut self, sheet: u32, area: Option<Area>) -> Res {
        Ok(match area {
            Some(area) => self.excel.cells(sheet, area),
            None => Value::Nothing,
        })
    }

    pub(super) fn table_get(&mut self, own: &str, name: &str, args: &Args) -> Res {
        let (sheet, table) = self.table(own)?;
        match name {
            "" | "name" | "displayname" => Ok(table.name.into()),
            "range" => self.table_area(sheet, Some(table.area)),
            "databodyrange" => self.table_area(sheet, table.data_area()),
            "headerrowrange" => {
                let header = Area {
                    bottom: table.area.top,
                    ..table.area
                };
                self.table_area(sheet, (table.header_rows > 0).then_some(header))
            }
            "totalsrowrange" => {
                let totals = Area {
                    top: table.area.bottom,
                    ..table.area
                };
                self.table_area(sheet, (table.totals_rows > 0).then_some(totals))
            }
            "listcolumns" if args.is_empty() => object(Thing::TableColumns(table.name)),
            "listcolumns" => self.table_columns_get(own, "item", args),
            "listrows" if args.is_empty() => object(Thing::TableRows(table.name)),
            "listrows" => self.table_rows_get(own, "item", args),
            "tablestyle" => object(Thing::TableStyle(table.style.unwrap_or_default())),
            "showheaders" => Ok((table.header_rows > 0).into()),
            "showtotals" => Ok((table.totals_rows > 0).into()),
            "showautofilter" => Ok(Value::Bool(true)),
            "autofilter" => object(Thing::Filter(FilterThing::Whole(FilterOf {
                sheet,
                table: Some(table.name),
            }))),
            "sort" => object(Thing::Sort(sheet, Some(table.name))),
            "parent" => object(Thing::Sheet(sheet)),
            "resize" => {
                let [range] = args.bind(["range"])?;
                let area = self.range_argument(&range)?.first()?;
                self.resize_table(sheet, &table.name, area)?;
                Ok(Value::Empty)
            }
            "delete" | "unlist" => Err(Fault::with(438, "Macros cannot take tables apart here.")),
            "refresh" | "querytable" => self.refuse("load data from outside (ListObject.Refresh)"),
            _ => no_member(),
        }
    }

    fn resize_table(&mut self, sheet: u32, name: &str, area: Area) -> Res<()> {
        let range = self.excel.book.name(sheet, area)?;
        self.excel
            .book
            .apply(json!({"op": "resize_table", "name": name, "range": range}))
    }

    pub(super) fn table_put(&mut self, own: &str, name: &str, value: Value) -> Res<()> {
        match name {
            "name" | "displayname" | "tablestyle" => {
                let value = self.text(&value)?;
                let own = self.excel.table_name(own);
                let made = self.excel.book.find_logged(|op| {
                    op["op"] == "add_table"
                        && op["name"]
                            .as_str()
                            .is_some_and(|n| n.eq_ignore_ascii_case(&own))
                });
                let Some(at) = made else {
                    if name == "tablestyle" {
                        self.excel
                            .note("The styles of tables that were in the file stay as they are.");
                        return Ok(());
                    }
                    return Err(Fault::with(
                        438,
                        "Only tables that the macro made can get another name here.",
                    ));
                };
                let key = if name == "tablestyle" {
                    "style"
                } else {
                    "name"
                };
                if name != "tablestyle" {
                    let is_valid = value.starts_with(|c: char| c.is_alphabetic() || c == '_')
                        && value
                            .chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
                        && Area::parse(&value).is_none();
                    if !is_valid || value.chars().count() > 255 {
                        return Err(Fault::excel(format!(
                            "A table cannot be named \"{value}\"."
                        )));
                    }
                    if !value.eq_ignore_ascii_case(&own) {
                        self.excel.renamed_tables.push((own.clone(), value.clone()));
                    }
                }
                let new = if value.is_empty() {
                    "none".to_owned()
                } else {
                    value
                };
                self.excel.book.revise(at, |op| op[key] = new.into())?;
                self.excel.book.refresh()
            }
            "showtotals" => {
                if self.truth(&value, false)? {
                    return Err(Fault::with(438, "Macros cannot add a row for totals here."));
                }
                Ok(())
            }
            "showautofilter"
            | "showautofilterdropdown"
            | "showtablestylerowstripes"
            | "showtablestylecolumnstripes"
            | "showtablestylefirstcolumn"
            | "showtablestylelastcolumn"
            | "comment" => {
                self.excel.note("Some settings of tables stay as they are.");
                Ok(())
            }
            _ => no_member(),
        }
    }

    pub(super) fn table_columns_get(&mut self, own: &str, name: &str, args: &Args) -> Res {
        let (sheet, table) = self.table(own)?;
        match name {
            "count" => Ok(table.area.cols().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let at = match &index {
                    Value::Text(text) => {
                        // The cells of the header are up to date when the list is not.
                        let row = table.area.top;
                        let header = (table.area.left..=table.area.right).position(|col| {
                            let cell = self
                                .excel
                                .book
                                .sheet(sheet)
                                .ok()
                                .and_then(|s| s.cell(row, col));
                            cell.is_some_and(|c| {
                                self.excel
                                    .book
                                    .model
                                    .shown(c)
                                    .text
                                    .eq_ignore_ascii_case(text)
                            })
                        });
                        header.or_else(|| {
                            table
                                .columns
                                .iter()
                                .position(|c| c.eq_ignore_ascii_case(text))
                        })
                    }
                    index => usize::try_from(to_long(index)? - 1)
                        .ok()
                        .filter(|i| *i < table.area.cols() as usize),
                };
                let Some(at) = at else {
                    let shown = to_text(&index)?;
                    return Err(Fault::with(
                        9,
                        format!("The table has no column \"{}\".", &*shown),
                    ));
                };
                object(Thing::TableColumn(table.name, at as u32))
            }
            "add" => {
                let [position] = args.bind(["position"])?;
                let count = table.area.cols();
                let at = self.long(&position, count as i32 + 1)?;
                if at != count as i32 + 1 {
                    return Err(Fault::excel(
                        "New columns can only be added at the end of a table here.",
                    ));
                }
                let col = table.area.right + 1;
                if col >= MAX_COLS {
                    return Err(Fault::excel("The sheet has no room for another column."));
                }
                let new = Area {
                    left: col,
                    right: col,
                    ..table.area
                };
                let is_free = self.is_free(sheet, new)?;
                if !is_free {
                    self.push_away(sheet, new, false)?;
                }
                let mut number = count + 1;
                while table
                    .columns
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(&format!("Column{number}")))
                {
                    number += 1;
                }
                self.excel.book.write(
                    sheet,
                    table.area.top,
                    col,
                    Written::Text(format!("Column{number}")),
                )?;
                self.resize_table(sheet, &table.name, table.area.union(new))?;
                object(Thing::TableColumn(table.name, count))
            }
            _ => no_member(),
        }
    }

    fn is_free(&mut self, sheet: u32, area: Area) -> Res<bool> {
        let rows = &self.excel.book.sheet(sheet)?.rows;
        let mut rows = rows.range(area.top..=area.bottom);
        Ok(!rows.any(|(_, r)| {
            r.cells_in(area.left, area.right)
                .iter()
                .any(|c| c.1.has_content())
        }))
    }

    pub(super) fn table_column_get(&mut self, own: &str, at: u32, name: &str) -> Res {
        let (sheet, table) = self.table(own)?;
        let col = table.area.left + at;
        if col > table.area.right {
            return Err(Fault::with(424, "The column was deleted."));
        }
        let column = |area: Area| Area {
            left: col,
            right: col,
            ..area
        };
        match name {
            "" | "name" => self.cell_value(sheet, table.area.top, col, false),
            "index" => Ok((at + 1).into()),
            "range" => self.table_area(sheet, Some(column(table.area))),
            "databodyrange" => self.table_area(sheet, table.data_area().map(column)),
            "total" => self.table_area(
                sheet,
                (table.totals_rows > 0).then(|| Area::cell(table.area.bottom, col)),
            ),
            "parent" => object(Thing::Table(table.name)),
            "delete" => Err(Fault::with(
                438,
                "Macros cannot delete single columns of a table here.",
            )),
            _ => no_member(),
        }
    }

    pub(super) fn table_column_put(
        &mut self,
        own: &str,
        at: u32,
        name: &str,
        value: Value,
    ) -> Res<()> {
        let (sheet, table) = self.table(own)?;
        match name {
            "" | "name" => {
                let name = self.text(&value)?;
                self.excel.book.write(
                    sheet,
                    table.area.top,
                    table.area.left + at,
                    Written::Text(name),
                )?;
                // The table takes its new name from the cell.
                self.excel.book.refresh()
            }
            "totalscalculation" => Err(Fault::with(
                438,
                "Macros cannot change the totals of a table here.",
            )),
            _ => no_member(),
        }
    }

    pub(super) fn table_rows_get(&mut self, own: &str, name: &str, args: &Args) -> Res {
        let (sheet, table) = self.table(own)?;
        let data = table.data_area();
        let count = data.map_or(0, Area::rows);
        match name {
            "count" => Ok(count.into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let at = u32::try_from(self.long(&index, 0)? - 1)
                    .ok()
                    .filter(|i| *i < count);
                object(Thing::TableRow(
                    table.name,
                    at.ok_or_else(|| Fault::new(9))?,
                ))
            }
            "add" => {
                let [position, _] = args.bind(["position", "alwaysinsert"])?;
                let at = self.long(&position, count as i32 + 1)?;
                if at < 1 || at > count as i32 + 1 {
                    return Err(Fault::new(9));
                }
                self.add_table_row(sheet, &table, at as u32 - 1)?;
                object(Thing::TableRow(table.name, at as u32 - 1))
            }
            _ => no_member(),
        }
    }

    /// Adds an empty row that has the looks and the formulas of the row above.
    fn add_table_row(&mut self, sheet: u32, table: &Table, at: u32) -> Res<()> {
        let first = table.area.top + table.header_rows;
        let row = first + at;
        let end = table.area.bottom + 1 - table.totals_rows;
        if table.area.bottom + 1 >= MAX_ROWS {
            return Err(Fault::excel("The sheet has no room for another row."));
        }
        let new = Area {
            top: row,
            bottom: row,
            ..table.area
        };
        let grown = Area {
            bottom: table.area.bottom + 1,
            ..table.area
        };
        if row < end || table.totals_rows > 0 {
            // The rows below, with the totals, go down by one.
            let below = Area {
                top: table.area.bottom + 1,
                bottom: table.area.bottom + 1,
                ..table.area
            };
            if !self.is_free(sheet, below)? {
                self.push_away(sheet, below, true)?;
            }
            let rest = Area {
                top: row,
                ..table.area
            };
            let op = json!({
                "op": "move", "from": self.excel.book.name(sheet, rest)?,
                "to": self.excel.book.name(sheet, Area::cell(row + 1, new.left))?,
            });
            self.excel.book.apply(op)?;
        } else if !self.is_free(sheet, new)? {
            self.push_away(sheet, new, true)?;
        }
        if self.table(&table.name)?.1.area != grown {
            self.resize_table(sheet, &table.name, grown)?;
        }
        let Some(model) = (if at > 0 {
            Some(row - 1)
        } else {
            (end > row).then_some(row + 1)
        }) else {
            return Ok(());
        };
        let model_area = Area {
            top: model,
            bottom: model,
            ..new
        };
        self.excel
            .book
            .copy((sheet, model_area), (sheet, new), "formats")?;
        for col in new.left..=new.right {
            let cell = self.excel.book.sheet(sheet)?.cell(model, col);
            if cell.is_some_and(|c| c.formula.is_some()) {
                self.excel.book.copy(
                    (sheet, Area::cell(model, col)),
                    (sheet, Area::cell(row, col)),
                    "all",
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn table_row_get(&mut self, own: &str, at: u32, name: &str) -> Res {
        let (sheet, table) = self.table(own)?;
        let data = table.data_area().filter(|d| at < d.rows());
        let data = data.ok_or_else(|| Fault::with(424, "The row was deleted."))?;
        let area = Area {
            top: data.top + at,
            bottom: data.top + at,
            ..data
        };
        match name {
            "range" => Ok(self.excel.range(sheet, vec![area], By::Cells)),
            "index" => Ok((at + 1).into()),
            "parent" => object(Thing::Table(table.name)),
            "delete" => {
                self.delete_table_rows(sheet, area)?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    /// Deletes rows of a table, which then gets shorter. False when the area is not in one.
    pub(super) fn delete_table_rows(&mut self, sheet: u32, area: Area) -> Res<bool> {
        let tables = &self.excel.book.sheet(sheet)?.tables;
        let table = tables.iter().find(|t| {
            t.data_area()
                .is_some_and(|d| d.covers(area) && (d.left, d.right) == (area.left, area.right))
        });
        let Some(table) = table.cloned() else {
            return Ok(false);
        };
        let data = table.data_area().unwrap_or(area);
        // A table keeps at least one row, which is then empty.
        let (area, is_all) = if area == data {
            (
                Area {
                    top: area.top + 1,
                    ..area
                },
                true,
            )
        } else {
            (area, false)
        };
        if is_all {
            self.clear_contents(
                sheet,
                Area {
                    bottom: data.top,
                    ..data
                },
            )?;
            if data.rows() == 1 {
                return Ok(true);
            }
        }
        let rest = Area {
            top: area.bottom + 1,
            bottom: table.area.bottom,
            ..area
        };
        if rest.top <= rest.bottom {
            let op = json!({
                "op": "move", "from": self.excel.book.name(sheet, rest)?,
                "to": self.excel.book.name(sheet, Area::cell(area.top, area.left))?,
            });
            self.excel.book.apply(op)?;
        } else {
            let range = self.excel.book.name(sheet, area)?;
            self.excel
                .book
                .apply(json!({"op": "clear", "range": range, "what": "all"}))?;
        }
        let shorter = Area {
            bottom: table.area.bottom - area.rows(),
            ..table.area
        };
        if self.table(&table.name)?.1.area != shorter {
            self.resize_table(sheet, &table.name, shorter)?;
        }
        Ok(true)
    }
}
