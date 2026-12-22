//! What protected sheets and workbooks keep a macro from changing.
//!
//! Protection guards against mistakes. The person and the AI agent can still change everything in
//! the app, while a macro is stopped where Excel stops it.

use serde_json::Value as Json;

use super::book::Book;
use super::changes::changed_cells;
use super::fault::{Fault, Res};
use crate::sheets::edit::split_range;
use crate::sheets::model::{Area, Sheet};
use crate::sheets::protection::Protection;

/// Areas are checked cell by cell up to this size, and larger ones by what is stored in them.
const MAX_CHECKED: u64 = 1_000_000;

fn is_protected(sheet: &Sheet) -> Box<Fault> {
    Fault::excel(format!(
        "\"{}\" is protected, so this cannot be changed. Take the protection off first with Worksheet.Unprotect.",
        sheet.name
    ))
}

/// What has to be allowed for an operation that does not change the contents of cells.
fn part_of(op: &str) -> Option<&'static str> {
    Some(match op {
        "format" | "format_text" | "conditional_format" | "clear_conditional_formats" => {
            "format_cells"
        }
        "columns" => "format_columns",
        "rows" => "format_rows",
        "insert_columns" => "insert_columns",
        "insert_rows" => "insert_rows",
        "delete_columns" => "delete_columns",
        "delete_rows" => "delete_rows",
        "link" => "insert_links",
        "sort" => "sort",
        "auto_filter" | "filter" => "filter",
        "create_pivot" | "change_pivot" | "delete_pivot" => "pivot_tables",
        "note" | "add_shape" | "change_shape" | "delete_drawing" | "place_drawing"
        | "copy_drawing" | "paste_drawing" | "add_chart" | "change_chart" | "format_chart" => {
            "objects"
        }
        // Nothing that a sheet can allow lets these through.
        "merge"
        | "unmerge"
        | "validation"
        | "clear_validation"
        | "add_table"
        | "resize_table"
        | "change_table"
        | "add_table_column"
        | "delete_table_column"
        | "delete_table"
        | "outline"
        | "allow_edits" => "",
        _ => return None,
    })
}

impl Book<'_> {
    fn protection_of<'s>(&self, sheet: &'s Sheet, index: usize) -> Option<&'s Protection> {
        let is_guarded = |_: &&'s Protection| !self.is_trusted(self.id(index));
        sheet.protection.as_ref().filter(is_guarded)
    }

    /// Lets macros change a protected sheet, or keeps them from it again.
    pub fn trust(&mut self, id: u32, is_trusted: bool) {
        self.trusted.retain(|t| *t != id);
        if is_trusted {
            self.trusted.push(id);
        }
    }

    pub fn is_trusted(&self, id: u32) -> bool {
        self.trusted.contains(&id)
    }

    /// Fails unless a protected sheet allows something, by its name in the operations.
    pub fn guard_part(&self, id: u32, part: &str) -> Res<()> {
        let index = self.index(id)?;
        let sheet = &self.model.sheets[index];
        match self.protection_of(sheet, index) {
            Some(protection) if !protection.allows(part) => Err(is_protected(sheet)),
            _ => Ok(()),
        }
    }

    /// Fails when cells are locked on a protected sheet.
    pub fn guard_cells(&self, index: usize, area: Area) -> Res<()> {
        let sheet = &self.model.sheets[index];
        if self.protection_of(sheet, index).is_none() || self.is_open(sheet, area) {
            return Ok(());
        }
        Err(is_protected(sheet))
    }

    fn is_open(&self, sheet: &Sheet, area: Area) -> bool {
        let free = sheet.edit_ranges.iter().filter(|r| !r.has_password);
        if free.flat_map(|r| &r.areas).any(|a| a.covers(area)) {
            return true;
        }
        let is_unlocked = |style: u32| self.model.style(style).unlocked;
        if area.cells() <= MAX_CHECKED {
            let mut rows = area.top..=area.bottom;
            return rows.all(|row| {
                (area.left..=area.right).all(|col| is_unlocked(sheet.style_at(row, col)))
            });
        }
        let has_column = |col: u32| {
            let style = sheet.column(col).and_then(|c| c.style);
            is_unlocked(style.unwrap_or(0))
        };
        let mut rows = (sheet.rows.iter()).filter(|r| (area.top..=area.bottom).contains(&r.0));
        (area.left..=area.right).all(has_column)
            && rows.all(|(_, row)| {
                let cells = row.cells.iter();
                let mut inside = cells.filter(|c| (area.left..=area.right).contains(&c.0));
                inside.all(|(_, cell)| is_unlocked(cell.style))
            })
    }

    /// Fails when an operation is not possible because of protection.
    pub fn guard(&self, op: &Json) -> Res<()> {
        let sheets = &self.model.sheets;
        let name = op["op"].as_str().unwrap_or_default();
        let changes_sheets = matches!(
            name,
            "add_sheet" | "delete_sheet" | "rename_sheet" | "move_sheet" | "copy_sheet"
        ) || name == "sheet_view" && !op["hidden"].is_null();
        if changes_sheets && self.model.lock.structure {
            return Err(Fault::excel(
                "The workbook is protected, so its sheets stay as they are. Take the protection off first with Workbook.Unprotect.",
            ));
        }
        if sheets.iter().all(|s| s.protection.is_none()) {
            return Ok(());
        }
        let find = |sheet: Option<&str>| match sheet {
            Some(name) => self.model.sheet_index(name),
            None => Some(self.model.active),
        };
        // Taking a look from other cells, or away, is formatting too.
        let only_looks = (op["what"] == "formats").then_some("format_cells");
        if let Some(part) = part_of(name).or(only_looks) {
            let keys = ["range", "columns", "rows", "to", "at"];
            let named = keys
                .iter()
                .filter_map(|k| split_range(op[*k].as_str()?).ok());
            let named = named.filter_map(|r| r.0).next();
            let table = op["name"].as_str().filter(|_| name.contains("table"));
            let of_table = table.and_then(|table| {
                let has = |s: &Sheet| s.tables.iter().any(|t| t.name.eq_ignore_ascii_case(table));
                sheets.iter().position(has)
            });
            let sheet = named.as_deref().or(op["sheet"].as_str());
            let index = if sheet.is_none() && of_table.is_some() {
                of_table
            } else {
                find(sheet)
            };
            if let Some(index) = index {
                self.guard_part(self.id(index), part)?;
            }
            // Rows and columns that may be removed still keep their locked cells.
            if !(name.starts_with("delete_") || name == "sort") {
                return Ok(());
            }
        }
        for (sheet, area) in changed_cells(op) {
            if let Some(index) = find(sheet.as_deref()) {
                self.guard_cells(index, area)?;
            }
        }
        Ok(())
    }
}
