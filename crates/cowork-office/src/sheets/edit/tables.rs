//! Changing tables: their name, style, totals, and columns, and turning one into plain cells.

use std::collections::{BTreeMap, HashSet};

use super::cells::Content;
use super::objects::{TableFile, absolute, is_name};
use super::ops::Action;
use super::relocate::Cut;
use super::structure::resize_columns;
use super::{Editor, element};
use crate::sheets::formula::rewrite::{
    escape_column, quote_sheet, rename_table, to_file, uses_name,
};
use crate::sheets::formula::table_refs::{lose_column, narrow, plain_table, table_cells};
use crate::sheets::formula::token::same_name;
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, Value, Workbook, col_name};
use crate::sheets::sheet_xml::escape_text;
use crate::sheets::xml::Element;

pub const TABLE_ORDER: &[&str] = &[
    "autoFilter",
    "sortState",
    "tableColumns",
    "tableStyleInfo",
    "extLst",
];
/// What a cell with totals can show: its name in operations, its name in the file, and the number
/// that SUBTOTAL has for it.
pub const TOTALS: [(&str, &str, u32); 8] = [
    ("sum", "sum", 109),
    ("average", "average", 101),
    ("count", "count", 103),
    ("count_numbers", "countNums", 102),
    ("max", "max", 104),
    ("min", "min", 105),
    ("std_dev", "stdDev", 107),
    ("var", "var", 110),
];

/// Whether a part of a table is about the row that the formula is in.
fn is_this_row(columns: &str) -> bool {
    columns.starts_with("[@") || columns.to_ascii_lowercase().contains("[#this row]")
}

/// Follows a column that was added or taken away in the settings of a filter, which count from the
/// first column.
fn shift_filter(root: &mut Element, area: Area, at: u32, is_new: bool) {
    // How it was sorted last says nothing about the new columns.
    root.remove_all("sortState");
    let Some(filter) = root.child_mut("autoFilter") else {
        return;
    };
    filter.remove_all("sortState");
    filter.set_attr("ref", &area.to_string());
    filter.retain_elements(|e| {
        is_new || e.local() != "filterColumn" || e.index("colId") != Some(at as usize)
    });
    for column in filter.elements_mut() {
        let Some(old) = column.index("colId") else {
            continue;
        };
        let new = match (is_new, old.cmp(&(at as usize))) {
            (_, std::cmp::Ordering::Less) => old,
            (true, _) => old + 1,
            (false, _) => old - 1,
        };
        column.set_attr("colId", &new.to_string());
    }
}

impl Editor<'_> {
    pub fn find_table(&mut self, name: &str) -> Result<(usize, TableFile), String> {
        self.sync_tables()?;
        for sheet in 0..self.file.sheets.len() {
            let mut tables = self.tables(sheet)?.into_iter();
            if let Some(table) = tables.find(|t| same_name(&t.name, name)) {
                return Ok((sheet, table));
            }
        }
        Err(format!("There is no table \"{name}\"."))
    }

    /// Changes the part of a table.
    fn edit_table(
        &mut self,
        sheet: usize,
        part: &str,
        change: impl FnOnce(&mut Element),
    ) -> Result<(), String> {
        self.tables.remove(&sheet);
        self.shift_document(part, change)
    }

    pub fn change_table(&mut self, action: &Action) -> Result<String, String> {
        let Action::ChangeTable {
            name,
            new_name,
            style,
            row_stripes,
            column_stripes,
            first_column,
            last_column,
            filter_button,
            totals,
            column_totals,
        } = action
        else {
            return Err("This does not change a table.".into());
        };
        let (sheet, table) = self.find_table(name)?;
        self.xml(sheet)?;
        let flags = [
            ("showFirstColumn", *first_column),
            ("showLastColumn", *last_column),
            ("showRowStripes", *row_stripes),
            ("showColumnStripes", *column_stripes),
        ];
        if style.is_some() || flags.iter().any(|f| f.1.is_some()) {
            self.edit_table(sheet, &table.part, |root| {
                let look = root.ensure_ordered("tableStyleInfo", TABLE_ORDER);
                match style.as_deref() {
                    None => {}
                    Some("none" | "") => look.remove_attr("name"),
                    Some(style) => look.set_attr("name", style),
                }
                for (name, value) in flags {
                    if let Some(value) = value {
                        look.set_attr(name, if value { "1" } else { "0" });
                    }
                }
            })?;
        }
        if let Some(shows) = filter_button {
            self.show_filter(sheet, &table, *shows)?;
        }
        if let Some(shows) = totals {
            self.show_totals(sheet, &table, *shows)?;
        }
        if let Some(columns) = column_totals {
            self.set_totals(name, columns)?;
        }
        let Some(new_name) = new_name.as_deref().filter(|n| *n != table.name) else {
            return Ok(format!("Changed table \"{name}\"."));
        };
        self.rename_table(sheet, &table, new_name)?;
        Ok(format!(
            "Changed table \"{name}\", which is now \"{new_name}\"."
        ))
    }

    fn rename_table(
        &mut self,
        sheet: usize,
        table: &TableFile,
        new_name: &str,
    ) -> Result<(), String> {
        if !is_name(new_name) {
            return Err(format!(
                "\"{new_name}\" cannot be a table name. Use letters, digits, and _."
            ));
        }
        let mut is_taken = false;
        for i in 0..self.file.sheets.len() {
            let mut others = self.tables(i)?.into_iter().filter(|t| t.part != table.part);
            is_taken |= others.any(|t| same_name(&t.name, new_name));
        }
        let names = self.file.workbook.root.child("definedNames").into_iter();
        is_taken |= names
            .flat_map(Element::elements)
            .filter_map(|n| n.attr("name"))
            .any(|n| same_name(&n, new_name));
        if is_taken {
            return Err(format!("The name \"{new_name}\" is already in use."));
        }
        self.edit_table(sheet, &table.part, |root| {
            root.set_attr("name", new_name);
            root.set_attr("displayName", new_name);
        })?;
        self.rewrite_formulas(|_, f| rename_table(f, &table.name, new_name), false)?;
        // Pivot tables can read a table by its name.
        for part in self.file.package.part_names() {
            if !part.contains("pivotCacheDefinition") || !part.ends_with(".xml") {
                continue;
            }
            self.shift_document(&part, |root| {
                let source = root.child_mut("cacheSource");
                let source = source.and_then(|s| s.child_mut("worksheetSource"));
                if let Some(source) = source
                    && source
                        .attr("name")
                        .is_some_and(|n| same_name(&n, &table.name))
                    && source.rel_id("id").is_none()
                {
                    source.set_attr("name", new_name);
                }
            })?;
        }
        self.tables.clear();
        Ok(())
    }

    fn show_filter(&mut self, sheet: usize, table: &TableFile, shows: bool) -> Result<(), String> {
        let has_filter = self
            .document(&table.part)?
            .root
            .child("autoFilter")
            .is_some();
        if has_filter == shows {
            return Ok(());
        }
        if shows && table.header_rows == 0 {
            return Err("A table without a header row has no filter.".into());
        }
        let area = Area {
            bottom: table.area.bottom - table.totals_rows,
            ..table.area
        };
        self.edit_table(sheet, &table.part, |root| {
            root.remove_all("autoFilter");
            if shows {
                let filter = element(root.prefix(), "autoFilter").with("ref", area);
                root.insert_ordered(filter, TABLE_ORDER);
            }
        })?;
        if !shows && area.top < area.bottom {
            // Rows that the filter hid would stay out of sight for good.
            let rows = area.top + 1..=area.bottom;
            self.xml_mut(sheet)?.change_rows(rows, |_, data| {
                data.element.remove_attr("hidden");
            });
            self.touch(sheet, area);
        }
        Ok(())
    }

    fn show_totals(&mut self, sheet: usize, table: &TableFile, shows: bool) -> Result<(), String> {
        if (table.totals_rows > 0) == shows {
            return Ok(());
        }
        let area = table.area;
        if !shows {
            let old = Area {
                top: area.bottom,
                ..area
            };
            self.empty_cells(sheet, old)?;
            let new = Area {
                bottom: area.bottom - 1,
                ..area
            };
            self.edit_table(sheet, &table.part, |root| {
                root.set_attr("ref", &new.to_string());
                root.remove_attr("totalsRowCount");
            })?;
            return self.touch_users(|f| uses_name(f, &table.name));
        }
        if area.bottom + 1 >= MAX_ROWS {
            return Err("The sheet has no room for another row.".into());
        }
        let row = Area {
            top: area.bottom + 1,
            bottom: area.bottom + 1,
            ..area
        };
        if !self.stored_cells(sheet, row)?.is_empty() {
            let used = self.used_area(sheet)?.unwrap_or(row);
            let below = Area {
                bottom: used.bottom.max(row.bottom),
                ..row
            };
            self.push_cells(sheet, below, (1, 0), None)?;
        }
        let new = area.union(row);
        let mut is_empty = true;
        self.edit_table(sheet, &table.part, |root| {
            root.set_attr("ref", &new.to_string());
            root.set_attr("totalsRowCount", "1");
            root.remove_attr("totalsRowShown");
            let columns = root.child("tableColumns").into_iter();
            is_empty = !columns.flat_map(Element::elements).any(|c| {
                c.attr("totalsRowLabel").is_some() || c.attr("totalsRowFunction").is_some()
            });
        })?;
        let mut wanted = BTreeMap::new();
        let columns = self.document(&table.part)?.root;
        let columns = columns.child("tableColumns").cloned().unwrap_or_default();
        for (name, column) in table.columns.iter().zip(columns.elements()) {
            // What it had when the row was shown before comes back.
            let formula = column
                .child("totalsRowFormula")
                .map(|f| format!("={}", f.text()));
            let known = column.attr("totalsRowFunction").and_then(|own| {
                let known = TOTALS.iter().find(|t| t.1 == own);
                known.map(|t| t.0.to_owned())
            });
            let text = formula.or(known).or_else(|| column.attr("totalsRowLabel"));
            wanted.extend(text.map(|t| (name.clone(), t)));
        }
        if is_empty {
            // Excel starts with a total of the last column.
            let last = Area::cell(area.bottom, area.right);
            let value = self.content_of(sheet, last.top, last.left, true)?;
            let is_number = matches!(value, Content::Value(Value::Number(_)));
            if let Some(name) = table.columns.last().filter(|_| table.columns.len() > 1) {
                let kind = if is_number { "sum" } else { "count" };
                wanted.insert(name.clone(), kind.to_owned());
            }
            if let Some(name) = table.columns.first() {
                wanted.insert(name.clone(), "Total".into());
            }
        }
        self.set_totals(&table.name, &wanted)?;
        self.touch_users(|f| uses_name(f, &table.name))
    }

    /// Writes cells of the totals row, by the names of their columns.
    fn set_totals(&mut self, name: &str, columns: &BTreeMap<String, String>) -> Result<(), String> {
        let (sheet, table) = self.find_table(name)?;
        if table.totals_rows == 0 {
            return Err(format!(
                "Table \"{name}\" has no totals row. Add one with \"totals\": true."
            ));
        }
        for (column, wanted) in columns {
            let at = table.columns.iter().position(|c| same_name(c, column));
            let at = at.ok_or_else(|| format!("Table \"{name}\" has no column \"{column}\"."))?;
            let known = TOTALS.iter().find(|t| t.0 == wanted);
            let (content, attr, value) = match (known, wanted.strip_prefix('=')) {
                (Some((_, stored, code)), _) => {
                    let own = escape_column(&table.columns[at]);
                    let formula = format!("SUBTOTAL({code},{}[{own}])", table.name);
                    (
                        Content::Formula(formula),
                        Some(("totalsRowFunction", (*stored).to_owned())),
                        None,
                    )
                }
                (None, Some(formula)) => {
                    crate::sheets::formula::parse::parse(formula)?;
                    (
                        Content::Formula(formula.to_owned()),
                        Some(("totalsRowFunction", "custom".to_owned())),
                        Some(to_file(formula, Some(&table.name))),
                    )
                }
                (None, None) if matches!(wanted.as_str(), "none" | "") => {
                    (Content::Empty, None, None)
                }
                (None, None) => (
                    Content::Value(Value::text(wanted)),
                    Some(("totalsRowLabel", escape_text(wanted).into_owned())),
                    None,
                ),
            };
            self.edit_table(sheet, &table.part, |root| {
                let list = root.child_mut("tableColumns");
                let own = list.and_then(|l| l.elements_mut().nth(at));
                let Some(own) = own else { return };
                own.remove_attr("totalsRowLabel");
                own.remove_attr("totalsRowFunction");
                own.remove_all("totalsRowFormula");
                if let Some((attr, text)) = attr {
                    own.set_attr(attr, &text);
                }
                if let Some(formula) = value {
                    let formula = element(own.prefix(), "totalsRowFormula").with_text(&formula);
                    own.insert_ordered(
                        formula,
                        &["calculatedColumnFormula", "totalsRowFormula", "xmlColumnPr"],
                    );
                }
            })?;
            let col = table.area.left + at as u32;
            self.set_cell(sheet, table.area.bottom, col, content)?;
        }
        Ok(())
    }

    /// Takes the contents and the looks of some cells away.
    fn empty_cells(&mut self, sheet: usize, area: Area) -> Result<(), String> {
        for (row, col) in self.stored_cells(sheet, area)? {
            self.set_cell(sheet, row, col, Content::Empty)?;
            self.xml_mut(sheet)?.remove_cell(row, col);
        }
        self.touch(sheet, area);
        Ok(())
    }

    /// Moves cells by some rows and columns to make room, or to fill a gap. `own` is the table that
    /// they belong to, which the caller takes care of.
    fn push_cells(
        &mut self,
        sheet: usize,
        from: Area,
        by: (i64, i64),
        own: Option<&str>,
    ) -> Result<(), String> {
        self.limited(from)?;
        let place = |value: u32, by: i64, limit: u32| {
            u32::try_from(i64::from(value) + by)
                .ok()
                .filter(|v| *v < limit)
        };
        let to = (|| {
            Some(Area::new(
                (
                    place(from.top, by.0, MAX_ROWS)?,
                    place(from.left, by.1, MAX_COLS)?,
                ),
                (
                    place(from.bottom, by.0, MAX_ROWS)?,
                    place(from.right, by.1, MAX_COLS)?,
                ),
            ))
        })();
        let to = to.ok_or("The cells would run past the edge of the sheet.")?;
        let is_split = |area: Area| from.intersect(area).is_some() && !from.covers(area);
        let merges = self.merges(sheet)?;
        if let Some(area) = merges.into_iter().find(|m| is_split(*m)) {
            return Err(format!(
                "The merged cells {area} are in the way. Unmerge them first."
            ));
        }
        let tables = self.tables(sheet)?;
        let others = tables.iter().filter(|t| Some(t.part.as_str()) != own);
        if let Some(table) = others.into_iter().find(|t| is_split(t.area)) {
            return Err(format!(
                "Table \"{}\" in {} is in the way. Move it first.",
                table.name, table.area
            ));
        }
        if let Some((area, _)) = self.formula_areas(sheet)?.iter().find(|f| is_split(f.0)) {
            return Err(format!(
                "One formula fills {area}, which is in the way. Clear it first."
            ));
        }
        self.check_no_pivot(sheet, from)?;
        let cut = Cut {
            source: sheet,
            target: sheet,
            from,
            to,
        };
        self.check_what_if(sheet, cut)?;
        self.relocate(cut)
    }

    /// Adds a column to a table. The cells to its right make room.
    pub fn add_table_column(
        &mut self,
        name: &str,
        at: Option<u32>,
        header: Option<&str>,
    ) -> Result<String, String> {
        let (sheet, table) = self.find_table(name)?;
        let old = table.area;
        let at = at.unwrap_or(old.cols() + 1);
        if at == 0 || at > old.cols() + 1 {
            return Err(format!("\"at\" is between 1 and {}.", old.cols() + 1));
        }
        if old.right + 1 >= MAX_COLS {
            return Err("The sheet has no room for another column.".into());
        }
        self.limited(old)?;
        let col = old.left + at - 1;
        let new = Area {
            right: old.right + 1,
            ..old
        };
        let used = self.used_area(sheet)?.unwrap_or(old);
        let block = Area {
            left: col,
            right: used.right.max(old.right),
            ..old
        };
        let before = self.document(&table.part)?.root;
        let is_free = block.left > block.right || self.stored_cells(sheet, block)?.is_empty();
        if col <= old.right || !is_free {
            self.push_cells(sheet, block, (0, 1), Some(&table.part))?;
        }
        let mut doc = self.document(&table.part)?;
        let root = &mut doc.root;
        root.set_attr("ref", &new.to_string());
        root.remove_all("autoFilter");
        if let Some(filter) = before.child("autoFilter") {
            root.insert_ordered(filter.clone(), TABLE_ORDER);
        }
        let filtered = Area {
            bottom: new.bottom - table.totals_rows,
            ..new
        };
        shift_filter(root, filtered, at - 1, true);
        let place = |c: u32| Some(if c < col { c } else { c + 1 });
        let added = resize_columns(root, old, new, place)?;
        self.file.package.set(&table.part, doc.to_xml());
        self.tables.remove(&sheet);
        // It looks like the column before it.
        let model = if col > old.left { col - 1 } else { col + 1 };
        for row in old.top..=old.bottom {
            let style = self.style_of(sheet, row, model)?;
            if style != 0 {
                self.set_style(sheet, row, col, style)?;
            }
        }
        let header = header.map(str::to_owned);
        let text = header.or_else(|| added.first().map(|a| a.1.clone()));
        let text = text.unwrap_or_default();
        if table.header_rows > 0 {
            self.set_cell(sheet, new.top, col, Content::Value(Value::text(&text)))?;
            self.sync_tables()?;
        }
        self.touch_users(|f| uses_name(f, &table.name))?;
        Ok(format!(
            "Added column \"{text}\" to table \"{}\", which now covers {}.",
            table.name,
            self.name_of(sheet, new)
        ))
    }

    /// Deletes a column of a table with its cells. The cells to its right close the gap.
    pub fn delete_table_column(&mut self, name: &str, column: &str) -> Result<String, String> {
        let (sheet, table) = self.find_table(name)?;
        let old = table.area;
        let at = table.columns.iter().position(|c| same_name(c, column));
        let at = at.ok_or_else(|| format!("Table \"{name}\" has no column \"{column}\"."))?;
        if table.columns.len() == 1 {
            return Err("A table needs at least one column. Use delete_table instead.".into());
        }
        let col = old.left + at as u32;
        let own_name = self.sheet_name(sheet).to_owned();
        let gone = table.columns[at].clone();
        self.rewrite_formulas(
            |own, f| {
                let f = lose_column(f, &table.name, &gone);
                let rows = (old.top, old.bottom);
                narrow(&f, &own_name, own == Some(sheet), rows, col)
            },
            true,
        )?;
        let used = self.used_area(sheet)?.unwrap_or(old);
        let rest = Area {
            left: col + 1,
            right: used.right.max(old.right),
            ..old
        };
        let before = self.document(&table.part)?.root;
        if rest.left <= rest.right {
            self.push_cells(sheet, rest, (0, -1), Some(&table.part))?;
        } else {
            let last = Area {
                left: col,
                right: col,
                ..old
            };
            self.empty_cells(sheet, last)?;
        }
        let new = Area {
            right: old.right - 1,
            ..old
        };
        let mut doc = self.document(&table.part)?;
        let root = &mut doc.root;
        root.set_attr("ref", &new.to_string());
        root.remove_all("autoFilter");
        if let Some(filter) = before.child("autoFilter") {
            root.insert_ordered(filter.clone(), TABLE_ORDER);
        }
        let filtered = Area {
            bottom: new.bottom - table.totals_rows,
            ..new
        };
        shift_filter(root, filtered, at as u32, false);
        resize_columns(root, old, new, |c| match c.cmp(&col) {
            std::cmp::Ordering::Less => Some(c),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(c - 1),
        })?;
        self.file.package.set(&table.part, doc.to_xml());
        self.tables.remove(&sheet);
        self.touch_users(|f| uses_name(f, &table.name))?;
        Ok(format!(
            "Deleted column \"{gone}\" of table \"{}\", which now covers {}.",
            table.name,
            self.name_of(sheet, new)
        ))
    }

    /// Turns a table into plain cells. Formulas that named it name the cells instead.
    pub fn delete_table(&mut self, name: &str) -> Result<String, String> {
        let (sheet, table) = self.find_table(name)?;
        let book = self.file.read()?;
        let text = |own: Option<usize>, key: (usize, u32, u32), columns: &str| {
            place_text(&book, own, key, &table.name, columns)
        };
        self.rewrite_formulas(
            |own, f| {
                plain_table(f, &table.name, |columns| {
                    let is_later = is_this_row(columns);
                    (!is_later).then(|| text(own, (sheet, 0, 0), columns))
                })
            },
            true,
        )?;
        // What is left is about the row of each cell.
        for i in 0..self.file.sheets.len() {
            let Some(xml) = &self.file.sheets[i].xml else {
                continue;
            };
            let formula_of = |xml: &crate::sheets::sheet_xml::SheetXml, row: u32, col: u32| {
                let e = xml.cell(row, col)?;
                let f = e.child("f").cloned()?;
                uses_name(&f.text(), &table.name).then_some((e, f))
            };
            let mut groups = HashSet::new();
            let mut is_used = false;
            for (row, col) in xml.formula_cells() {
                if let Some((_, f)) = formula_of(xml, row, col) {
                    is_used = true;
                    groups.extend(f.attr("si"));
                }
            }
            if !is_used {
                continue;
            }
            self.expand_shared(i, |id| id.is_some_and(|id| groups.contains(id)))?;
            for (row, col) in self.xml(i)?.formula_cells() {
                let Some((mut e, f)) = formula_of(self.xml(i)?, row, col) else {
                    continue;
                };
                let new = plain_table(&f.text(), &table.name, |columns| {
                    Some(text(Some(i), (i, row, col), columns))
                });
                if let Some(f) = e.child_mut("f") {
                    f.set_text(&new);
                }
                self.xml_mut(i)?.set_cell(row, col, e);
                self.touch(i, Area::cell(row, col));
            }
        }
        self.rewrite_formulas(
            |_, f| plain_table(f, &table.name, |_| Some("#REF!".into())),
            true,
        )?;
        let owner = self.file.sheets[sheet].part.clone();
        let links = self.file.package.relationships(&owner)?;
        if let Some(link) = links.iter().find(|l| l.target == table.part) {
            self.unlink_table(sheet, &link.id)?;
        }
        self.file.package.remove(&table.part);
        self.forget();
        Ok(format!(
            "Table \"{}\" is plain cells now, at {}.",
            table.name,
            self.name_of(sheet, table.area)
        ))
    }
}

/// The cells that a part of a table stands for, as a formula on sheet `own` names them.
fn place_text(
    book: &Workbook,
    own: Option<usize>,
    key: (usize, u32, u32),
    table: &str,
    columns: &str,
) -> String {
    let Some((sheet, area)) = table_cells(book, key, table, columns) else {
        return "#REF!".into();
    };
    let text = if is_this_row(columns) {
        // It counts from the row it is in, so that it can be filled down.
        let cell = |col: u32| format!("${}{}", col_name(col), area.top + 1);
        match area.left == area.right {
            true => cell(area.left),
            false => format!("{}:{}", cell(area.left), cell(area.right)),
        }
    } else {
        absolute(area)
    };
    match own == Some(sheet) {
        true => text,
        false => format!("{}!{text}", quote_sheet(&book.sheets[sheet].name)),
    }
}
