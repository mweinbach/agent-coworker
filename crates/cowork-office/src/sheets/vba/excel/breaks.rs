//! Where new pages start when a sheet is printed.

use serde_json::{Value as Json, json};

use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::features::Feature;
use super::{By, Range, Thing, no_member, object};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, col_name};

impl Machine<'_> {
    /// The first rows or columns of new pages that were set by hand, counted from zero.
    fn breaks_on(&mut self, sheet: u32, is_row: bool) -> Res<Vec<u32>> {
        self.excel.book.refresh()?;
        let page = &self.excel.book.sheet(sheet)?.page;
        let mut breaks = match is_row {
            true => page.row_breaks.clone(),
            false => page.col_breaks.clone(),
        };
        breaks.sort_unstable();
        Ok(breaks)
    }

    fn set_breaks(&mut self, sheet: u32, is_row: bool, mut breaks: Vec<u32>) -> Res<()> {
        breaks.sort_unstable();
        breaks.dedup();
        let (key, list): (&str, Json) = match is_row {
            true => ("row_breaks", breaks.iter().map(|b| b + 1).collect()),
            false => (
                "column_breaks",
                breaks.iter().map(|b| col_name(*b)).collect(),
            ),
        };
        let mut op = json!({"op": "page_setup", "sheet": self.excel.book.sheet(sheet)?.name});
        op[key] = list;
        self.excel.book.apply(op)
    }

    /// Adds a break before a range, or takes it away.
    pub(super) fn change_break(
        &mut self,
        sheet: u32,
        is_row: bool,
        at: u32,
        is_on: bool,
    ) -> Res<()> {
        let mut breaks = self.breaks_on(sheet, is_row)?;
        breaks.retain(|b| *b != at);
        if is_on && at > 0 {
            breaks.push(at);
        }
        self.set_breaks(sheet, is_row, breaks)
    }

    pub(super) fn reset_breaks(&mut self, sheet: u32) -> Res<()> {
        let name = self.excel.book.sheet(sheet)?.name.clone();
        self.excel.book.apply(
            json!({"op": "page_setup", "sheet": name, "row_breaks": [], "column_breaks": []}),
        )
    }

    pub(super) fn breaks_get(&mut self, sheet: u32, is_row: bool, name: &str, args: &Args) -> Res {
        match name {
            "count" => Ok(self.breaks_on(sheet, is_row)?.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.long(&index, 1)?;
                let breaks = self.breaks_on(sheet, is_row)?;
                let at = usize::try_from(index - 1).ok().and_then(|i| breaks.get(i));
                let at = *at.ok_or_else(|| Fault::with(9, "There is no such page break."))?;
                object(Thing::Feature(Feature::Break(sheet, is_row, at)))
            }
            "add" => {
                let [before] = args.bind(["before"])?;
                let first = self.range_argument(&before)?.first()?;
                let at = if is_row { first.top } else { first.left };
                if at == 0 {
                    return Err(Fault::excel(
                        "A page break needs a cell with something before it.",
                    ));
                }
                self.change_break(sheet, is_row, at, true)?;
                object(Thing::Feature(Feature::Break(sheet, is_row, at)))
            }
            "parent" => object(Thing::Sheet(sheet)),
            _ => no_member(),
        }
    }

    pub(super) fn break_get(&mut self, sheet: u32, is_row: bool, at: u32, name: &str) -> Res {
        match name {
            "location" => {
                let cell = if is_row {
                    Area::cell(at, 0)
                } else {
                    Area::cell(0, at)
                };
                Ok(self.excel.cells(sheet, cell))
            }
            // Set by hand, and over the whole sheet.
            "type" => Ok(Value::Long(-4135)),
            "extent" => Ok(Value::Long(1)),
            "parent" => object(Thing::Sheet(sheet)),
            "delete" => {
                self.change_break(sheet, is_row, at, false)?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn break_put(
        &mut self,
        sheet: u32,
        is_row: bool,
        at: u32,
        name: &str,
        value: &Value,
    ) -> Res<()> {
        match name {
            "location" => {
                let first = self.range_argument(value)?.first()?;
                let new = if is_row { first.top } else { first.left };
                let mut breaks = self.breaks_on(sheet, is_row)?;
                breaks.retain(|b| *b != at && *b != new);
                breaks.push(new);
                self.set_breaks(sheet, is_row, breaks)
            }
            "type" if self.long(value, -4135)? == -4142 => {
                self.change_break(sheet, is_row, at, false)
            }
            "type" => Ok(()),
            _ => no_member(),
        }
    }

    /// Range.PageBreak: whether a page ends before whole rows or columns.
    pub(super) fn page_break_get(&mut self, range: &Range) -> Res {
        let (is_row, at) = Self::break_line(range)?;
        let has = self.breaks_on(range.sheet, is_row)?.contains(&at);
        Ok(Value::Long(if has { -4135 } else { -4142 }))
    }

    pub(super) fn page_break_put(&mut self, range: &Range, value: &Value) -> Res<()> {
        let (is_row, at) = Self::break_line(range)?;
        let is_on = self.long(value, -4142)? == -4135;
        self.change_break(range.sheet, is_row, at, is_on)
    }

    fn break_line(range: &Range) -> Res<(bool, u32)> {
        let area = range.first()?;
        let is_row = range.by == By::Rows || area.cols() == MAX_COLS;
        let is_column = range.by == By::Columns || area.rows() == MAX_ROWS;
        match (is_row, is_column) {
            (true, _) => Ok((true, area.top)),
            (_, true) => Ok((false, area.left)),
            _ => Err(Fault::excel("Set PageBreak for a whole row or column.")),
        }
    }
}
