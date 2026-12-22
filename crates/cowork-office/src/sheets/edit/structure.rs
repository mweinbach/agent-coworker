//! Inserting and deleting rows and columns, and everything that has to follow.

use std::collections::{BTreeMap, HashSet};

use super::ops::Action;
use super::{Editor, element};
use crate::sheets::formula::rewrite::{
    Shift, anchored_shift, copy_shift, rename_sheet, structure_shift,
};
use crate::sheets::formula::token::same_name;
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, cell_name, col_name};
use crate::sheets::xml::Element;

/// Moves a list of areas such as `A1:B2 D4`, or returns none when nothing is left of it.
fn move_list(list: &str, shift: Shift) -> Option<String> {
    let moved: Vec<String> = list
        .split_whitespace()
        .filter_map(|text| match Area::parse(text) {
            Some(area) => shift.area(area).map(|a| a.to_string()),
            None => Some(text.to_owned()),
        })
        .collect();
    (!moved.is_empty()).then(|| moved.join(" "))
}

/// Moves the attribute `name`, and says whether the element still stands for something.
fn move_attr(e: &mut Element, name: &str, shift: Shift) -> bool {
    let Some(old) = e.attr(name) else { return true };
    match move_list(&old, shift) {
        Some(new) => {
            if new != old {
                e.set_attr(name, &new);
            }
            true
        }
        None => false,
    }
}

/// Moves the elements in a list and drops those whose cells are gone.
fn move_items(root: &mut Element, list: &str, attr: &str, shift: Shift) {
    let Some(items) = root.child_mut(list) else {
        return;
    };
    for item in items.elements_mut() {
        if !move_attr(item, attr, shift) {
            item.name.clear();
        }
    }
    items.retain_elements(|e| !e.name.is_empty());
    let count = items.elements().count();
    if items.attr("count").is_some() {
        items.set_attr("count", &count.to_string());
    }
    if count == 0 {
        root.remove_all(list);
    }
}

/// Moves a filter with its columns. Returns whether it still covers cells.
fn move_filter(filter: &mut Element, shift: Shift) -> bool {
    let old = filter.attr("ref").and_then(|r| Area::parse(&r));
    if !move_attr(filter, "ref", shift) {
        return false;
    }
    let new = filter.attr("ref").and_then(|r| Area::parse(&r));
    if let (Some(old), Some(new), true) = (old, new, shift.columns) {
        for column in filter
            .elements_mut()
            .filter(|e| e.local() == "filterColumn")
        {
            let place = column.index("colId").map(|id| old.left + id as u32);
            match place.and_then(|p| shift.position(p)) {
                Some(p) => column.set_attr("colId", &(p - new.left).to_string()),
                None => column.name.clear(),
            }
        }
        filter.retain_elements(|e| !e.name.is_empty());
    }
    if let Some(sort) = filter.child_mut("sortState")
        && !move_sort(sort, shift)
    {
        filter.remove_all("sortState");
    }
    true
}

fn move_sort(sort: &mut Element, shift: Shift) -> bool {
    if !move_attr(sort, "ref", shift) {
        return false;
    }
    for condition in sort.elements_mut() {
        if !move_attr(condition, "ref", shift) {
            condition.name.clear();
        }
    }
    sort.retain_elements(|e| !e.name.is_empty());
    sort.elements().next().is_some()
}

/// The formulas of rules in the order they have in the sheet, and those of the columns of tables.
#[derive(Default)]
struct ShiftedRules {
    sheet: Vec<String>,
    tables: Vec<(String, Vec<String>)>,
}

fn each_column_formula(table: &mut Element, visit: &mut impl FnMut(&mut Element)) {
    table.walk_mut(&mut |e| {
        if e.local() == "calculatedColumnFormula" {
            visit(e);
        }
    });
}

/// The area around a list of areas. Formulas of rules are written for its first cell.
pub fn bounds(list: &str) -> Option<Area> {
    let areas = list.split_whitespace().filter_map(Area::parse);
    areas.reduce(Area::union)
}

/// The elements of conditional formats and input rules.
const RULES: &[&str] = &["conditionalFormatting", "dataValidation"];

/// Visits the formulas of rules of some kinds, old and new ones, with their areas.
pub fn each_rule(root: &mut Element, kinds: &[&str], visit: &mut impl FnMut(&str, &mut Element)) {
    root.walk_mut(&mut |rule| {
        if !kinds.contains(&rule.local()) {
            return;
        }
        let areas = rule.attr("sqref").or_else(|| {
            let place = rule.child("sqref")?;
            Some(place.text())
        });
        let Some(areas) = areas else { return };
        rule.walk_mut(&mut |e| {
            let is_formula = matches!(e.local(), "formula" | "formula1" | "formula2" | "f");
            if is_formula && e.elements().next().is_none() {
                visit(&areas, e);
            }
        });
    });
}

impl Editor<'_> {
    pub fn change_structure(&mut self, action: &Action) -> Result<String, String> {
        let (sheet, at, count, columns, delete) = match action {
            Action::InsertRows { sheet, at, count } => (sheet, *at, count, false, false),
            Action::DeleteRows { sheet, at, count } => (sheet, *at, count, false, true),
            Action::InsertColumns { sheet, at, count } => (
                sheet,
                super::cells::column_index(at)? + 1,
                count,
                true,
                false,
            ),
            Action::DeleteColumns { sheet, at, count } => (
                sheet,
                super::cells::column_index(at)? + 1,
                count,
                true,
                true,
            ),
            _ => return Err("This is not a change of rows or columns.".into()),
        };
        let sheet = self.sheet(sheet)?;
        let count = count.unwrap_or(1);
        let limit = if columns { MAX_COLS } else { MAX_ROWS };
        if at == 0
            || at > limit
            || count == 0
            || u64::from(at) + u64::from(count) - 1 > u64::from(limit)
        {
            return Err(
                "\"at\" and \"count\" have to stay inside the sheet. Rows count from 1.".into(),
            );
        }
        let shift = Shift {
            columns,
            at: at - 1,
            count,
            delete,
        };
        self.sync_tables()?;
        self.check_shift(sheet, shift)?;
        self.shift_sheet(sheet, shift)?;
        let what = |n: u32| match (columns, n) {
            (false, 1) => format!("row {at}"),
            (false, _) => format!("rows {at} to {}", at + count - 1),
            (true, 1) => format!("column {}", col_name(at - 1)),
            (true, _) => format!(
                "columns {} to {}",
                col_name(at - 1),
                col_name(at + count - 2)
            ),
        };
        let verb = if delete { "Deleted" } else { "Inserted" };
        Ok(format!(
            "{verb} {} on sheet \"{}\".",
            what(count),
            self.sheet_name(sheet)
        ))
    }

    /// Refuses changes that would tear something apart.
    fn check_shift(&mut self, sheet: usize, shift: Shift) -> Result<(), String> {
        let everywhere = Area::new((0, 0), (MAX_ROWS - 1, MAX_COLS - 1));
        if !shift.delete {
            let limit = if shift.columns { MAX_COLS } else { MAX_ROWS };
            let xml = self.xml(sheet)?;
            for (row, col) in self.stored_cells(sheet, everywhere)? {
                let index = if shift.columns { col } else { row };
                if index >= shift.at
                    && index + shift.count >= limit
                    && xml.cell(row, col).is_some_and(|c| !c.children.is_empty())
                {
                    return Err(format!(
                        "{} would be pushed off the sheet.",
                        cell_name(row, col)
                    ));
                }
            }
        }
        for (area, (row, col)) in self.formula_areas(sheet)? {
            if self.splits(area, shift) {
                return Err(format!(
                    "The formula in {} fills {area}, which cannot be split. Clear it first.",
                    cell_name(row, col)
                ));
            }
        }
        for table in self.tables(sheet)? {
            let area = table.area;
            let end = shift.at + shift.count;
            if shift.columns || !shift.delete || shift.area(area).is_none() {
                continue;
            }
            if table.header_rows > 0 && shift.at <= area.top && end > area.top {
                return Err(format!(
                    "Row {} is the header of table \"{}\". Delete the whole table, or leave its header.",
                    area.top + 1,
                    table.name
                ));
            }
            let data = (
                area.top + table.header_rows,
                area.bottom + 1 - table.totals_rows,
            );
            if shift.at <= data.0 && end >= data.1 {
                return Err(format!(
                    "Table \"{}\" needs at least one row of data.",
                    table.name
                ));
            }
        }
        for (_, place) in self.pivot_places(sheet)? {
            if self.splits(place, shift) {
                return Err(format!("The pivot table in {place} cannot be split."));
            }
        }
        Ok(())
    }

    /// Whether an area would change its size without going away.
    fn splits(&self, area: Area, shift: Shift) -> bool {
        shift
            .area(area)
            .is_some_and(|a| (a.rows(), a.cols()) != (area.rows(), area.cols()))
    }

    pub fn pivot_places(&mut self, sheet: usize) -> Result<Vec<(String, Area)>, String> {
        let part = self.file.sheets[sheet].part.clone();
        let mut places = Vec::new();
        for link in self.file.package.relationships(&part)? {
            if link.kind != "pivotTable" || link.external {
                continue;
            }
            let doc = self.document(&link.target)?;
            let place = doc.root.child("location").and_then(|l| l.attr("ref"));
            if let Some(area) = place.and_then(|r| Area::parse(&r)) {
                places.push((link.target, area));
            }
        }
        Ok(places)
    }

    /// Writes out the shared formulas on a sheet and those that name it. Followers of a shared
    /// formula can cross a change while its first cell does not.
    pub fn expand_users(&mut self, sheet: usize) -> Result<(), String> {
        let name = self.sheet_name(sheet).to_owned();
        for i in 0..self.file.sheets.len() {
            let Some(xml) = &self.file.sheets[i].xml else {
                continue;
            };
            let mut wanted = HashSet::new();
            for (row, col) in xml.formula_cells() {
                let Some(e) = xml.cell(row, col) else {
                    continue;
                };
                let Some(f) = e
                    .child("f")
                    .filter(|f| f.attr("t").as_deref() == Some("shared"))
                else {
                    continue;
                };
                let text = f.text();
                if i == sheet || rename_sheet(&text, &name, None) != text {
                    wanted.insert(f.attr("si"));
                }
            }
            if !wanted.is_empty() {
                self.expand_shared(i, |id| wanted.contains(&id.map(str::to_owned)))?;
            }
        }
        Ok(())
    }

    fn shift_sheet(&mut self, sheet: usize, shift: Shift) -> Result<(), String> {
        let name = self.sheet_name(sheet).to_owned();
        self.expand_users(sheet)?;
        let rules = self.shifted_rules(sheet, shift)?;
        self.rewrite_formulas(
            |own, f| structure_shift(f, &name, own == Some(sheet), shift),
            true,
        )?;
        self.store_rules(sheet, rules)?;
        self.shift_touched(sheet, shift);
        self.shift_cells(sheet, shift)?;
        self.shift_frame(sheet, shift)?;
        self.shift_parts(sheet, shift)?;
        self.rewrite_pivots(&name, |source| {
            move_attr(source, "ref", shift);
        })?;
        self.forget();
        // Whatever reads below or right of the change can have another result.
        let mut rest = Area::new((0, 0), (MAX_ROWS - 1, MAX_COLS - 1));
        if shift.columns {
            rest.left = shift.at;
        } else {
            rest.top = shift.at;
        }
        self.touch(sheet, rest);
        Ok(())
    }

    /// What the formulas of rules and table columns on a sheet are after rows or columns are gone.
    /// They count from the first cell of their area, which can be one of those that go.
    fn shifted_rules(&mut self, sheet: usize, shift: Shift) -> Result<ShiftedRules, String> {
        let mut found = ShiftedRules::default();
        if !shift.delete {
            return Ok(found);
        }
        let name = self.sheet_name(sheet).to_owned();
        let mut root = self.xml(sheet)?.doc.root.clone();
        each_rule(&mut root, RULES, &mut |areas, formula| {
            let old = bounds(areas);
            let new = move_list(areas, shift).and_then(|a| bounds(&a));
            let text = formula.text();
            found.sheet.push(match (old, new) {
                (Some(old), Some(new)) => {
                    anchored_shift(&text, &name, shift, (old.top, old.left), new)
                }
                _ => text,
            });
        });
        if shift.columns {
            return Ok(found);
        }
        for table in self.tables(sheet)? {
            let data = Area {
                top: table.area.top + table.header_rows,
                bottom: table.area.bottom - table.totals_rows,
                ..table.area
            };
            let Some(new) = shift.area(data) else {
                continue;
            };
            // Only the row counts: the column of the formula stays the same.
            let new = Area {
                right: new.left,
                ..new
            };
            let mut texts = Vec::new();
            each_column_formula(&mut self.document(&table.part)?.root, &mut |f| {
                let first = (data.top, data.left);
                texts.push(anchored_shift(&f.text(), &name, shift, first, new));
            });
            if !texts.is_empty() {
                found.tables.push((table.part, texts));
            }
        }
        Ok(found)
    }

    fn store_rules(&mut self, sheet: usize, rules: ShiftedRules) -> Result<(), String> {
        let store = |formula: &mut Element, text: Option<String>| {
            if let Some(text) = text.filter(|t| *t != formula.text()) {
                formula.set_text(&text);
            }
        };
        if !rules.sheet.is_empty() {
            let mut texts = rules.sheet.into_iter();
            let root = &mut self.xml_mut(sheet)?.doc.root;
            each_rule(root, RULES, &mut |_, formula| {
                store(formula, texts.next());
            });
        }
        for (part, texts) in rules.tables {
            let mut texts = texts.into_iter();
            self.shift_document(&part, |root| {
                each_column_formula(root, &mut |formula| store(formula, texts.next()));
            })?;
        }
        Ok(())
    }

    fn shift_touched(&mut self, sheet: usize, shift: Shift) {
        let place = |s: usize, area: Area| {
            if s == sheet {
                shift.area(area)
            } else {
                Some(area)
            }
        };
        let touched = std::mem::take(&mut self.touched);
        self.touched = touched
            .into_iter()
            .filter_map(|(s, a)| Some((s, place(s, a)?)))
            .collect();
        let fit = std::mem::take(&mut self.fit);
        self.fit = fit
            .into_iter()
            .filter_map(|(s, a)| Some((s, place(s, a)?)))
            .collect();
        self.typed = self
            .typed
            .iter()
            .filter_map(|&(s, row, col)| {
                let area = place(s, Area::cell(row, col))?;
                Some((s, area.top, area.left))
            })
            .collect();
    }

    fn shift_cells(&mut self, sheet: usize, shift: Shift) -> Result<(), String> {
        // Areas inside array formulas and what-if tables are attributes of the formula.
        for (_, (row, col)) in self.formula_areas(sheet)? {
            let xml = self.xml_mut(sheet)?;
            let Some(mut e) = xml.cell(row, col) else {
                continue;
            };
            if let Some(f) = e.child_mut("f") {
                for attr in ["ref", "r1", "r2"] {
                    if !move_attr(f, attr, shift) {
                        f.set_attr(attr, "#REF!");
                    }
                }
            }
            xml.set_cell(row, col, e);
        }
        let xml = self.xml_mut(sheet)?;
        if shift.columns {
            xml.move_columns(|c| shift.position(c));
        } else {
            xml.move_rows(|r| shift.position(r));
        }
        if shift.delete || shift.at == 0 {
            return Ok(());
        }
        // New cells look like the ones before them.
        let before = shift.at - 1;
        let prefix = xml.prefix().to_owned();
        let styled = |style: usize| element(&prefix, "c").with("s", style);
        if shift.columns {
            let rows: Vec<u32> = xml.rows.keys().copied().collect();
            for row in rows {
                let style = xml.cell(row, before).and_then(|c| c.index("s"));
                if let Some(style) = style.filter(|s| *s > 0) {
                    for col in shift.at..shift.at + shift.count.min(1_000) {
                        xml.set_cell(row, col, styled(style));
                    }
                }
            }
            return Ok(());
        }
        let Some(model) = xml.rows.get(&before) else {
            return Ok(());
        };
        let mut look = element(&prefix, "row");
        for name in ["s", "customFormat", "ht", "customHeight"] {
            if let Some(value) = model.element.attr(name) {
                look.set_attr(name, &value);
            }
        }
        let cols: Vec<u32> = model.cells.keys().copied().collect();
        let styles: Vec<(u32, usize)> = cols
            .into_iter()
            .filter_map(|col| Some((col, xml.cell(before, col)?.index("s").filter(|s| *s > 0)?)))
            .collect();
        if styles.is_empty() && look.attrs().next().is_none() {
            return Ok(());
        }
        for row in shift.at..shift.at + shift.count.min(10_000) {
            xml.row_mut(row).element = look.clone();
            for (col, style) in &styles {
                xml.set_cell(row, *col, styled(*style));
            }
        }
        Ok(())
    }

    /// Everything in the sheet's part besides the cells.
    fn shift_frame(&mut self, sheet: usize, shift: Shift) -> Result<(), String> {
        let xml = self.xml_mut(sheet)?;
        let root = &mut xml.doc.root;
        if shift.columns
            && let Some(cols) = root.child_mut("cols")
        {
            for col in cols.elements_mut() {
                let (Some(min), Some(max)) = (col.index("min"), col.index("max")) else {
                    continue;
                };
                let (first, last) = (
                    min as u32 - u32::from(min > 0),
                    max as u32 - u32::from(max > 0),
                );
                let mut span = shift.span(first, last);
                // New columns look like the one before them.
                if !shift.delete && shift.at == last + 1 {
                    span = Some((first, (last + shift.count).min(MAX_COLS - 1)));
                }
                match span {
                    Some((first, last)) => {
                        col.set_attr("min", &(first + 1).to_string());
                        col.set_attr("max", &(last + 1).to_string());
                    }
                    None => col.name.clear(),
                }
            }
            cols.retain_elements(|c| !c.name.is_empty());
            if cols.elements().next().is_none() {
                root.remove_all("cols");
            }
        }
        if let Some(views) = root.child_mut("sheetViews") {
            for view in views.elements_mut() {
                let split = if shift.columns { "xSplit" } else { "ySplit" };
                if let Some(pane) = view.child_mut("pane")
                    && pane.attr("state").is_some_and(|s| s.starts_with("frozen"))
                    && let Some(frozen) = pane.index(split).map(|n| n as u32)
                    && frozen > shift.at
                {
                    let gone = shift.count.min(frozen - shift.at);
                    let new = if shift.delete {
                        frozen - gone
                    } else {
                        frozen + shift.count
                    };
                    // A pane without any frozen rows or columns is not valid.
                    pane.set_attr(split, &new.max(1).to_string());
                }
                for selection in view.elements_mut().filter(|e| e.local() == "selection") {
                    if !move_attr(selection, "sqref", shift)
                        || !move_attr(selection, "activeCell", shift)
                    {
                        selection.remove_attr("sqref");
                        selection.remove_attr("activeCell");
                    }
                }
            }
        }
        if let Some(merges) = root.child_mut("mergeCells") {
            merges.retain_elements(|m| {
                let area = m
                    .attr("ref")
                    .and_then(|r| Area::parse(&r))
                    .and_then(|a| shift.area(a));
                area.is_some_and(|a| a.cells() > 1)
            });
        }
        for (list, attr) in [
            ("mergeCells", "ref"),
            ("dataValidations", "sqref"),
            ("hyperlinks", "ref"),
            ("ignoredErrors", "sqref"),
            ("protectedRanges", "sqref"),
            ("cellWatches", "r"),
        ] {
            move_items(root, list, attr, shift);
        }
        for name in ["autoFilter", "sortState"] {
            let keeps = root.child_mut(name).is_none_or(|e| {
                if name == "autoFilter" {
                    move_filter(e, shift)
                } else {
                    move_sort(e, shift)
                }
            });
            if !keeps {
                root.remove_all(name);
            }
        }
        for rules in root
            .elements_mut()
            .filter(|e| e.local() == "conditionalFormatting")
        {
            if !move_attr(rules, "sqref", shift) {
                rules.name.clear();
            }
        }
        root.retain_elements(|e| !e.name.is_empty());
        let breaks = if shift.columns {
            "colBreaks"
        } else {
            "rowBreaks"
        };
        if let Some(list) = root.child_mut(breaks) {
            for item in list.elements_mut() {
                match item.index("id").and_then(|id| shift.position(id as u32)) {
                    Some(id) => item.set_attr("id", &id.to_string()),
                    None => item.name.clear(),
                }
            }
            list.retain_elements(|e| !e.name.is_empty());
        }
        // Newer rules, checks, and sparklines keep their areas as text.
        if let Some(extensions) = root.child_mut("extLst") {
            extensions.walk_mut(&mut |e| {
                if e.local() == "sqref" {
                    let old = e.text();
                    let new = move_list(&old, shift);
                    if new.as_deref() != Some(old.as_str()) {
                        e.set_text(new.as_deref().unwrap_or("#REF!"));
                    }
                }
            });
            extensions.walk_mut(&mut |e| {
                e.retain_elements(|c| c.child("sqref").is_none_or(|s| s.text() != "#REF!"));
            });
        }
        Ok(())
    }

    /// The parts that belong to the sheet: tables, comments, drawings, and pivot tables.
    fn shift_parts(&mut self, sheet: usize, shift: Shift) -> Result<(), String> {
        let part = self.file.sheets[sheet].part.clone();
        for link in self.file.package.relationships(&part)? {
            if link.external || !self.file.package.contains(&link.target) {
                continue;
            }
            match link.kind.as_str() {
                "table" => self.shift_table(sheet, &link.id, &link.target, shift)?,
                "comments" => self.shift_document(&link.target, |root| {
                    move_items(root, "commentList", "ref", shift);
                })?,
                "threadedComment" => self.shift_document(&link.target, |root| {
                    for comment in root.elements_mut() {
                        if !move_attr(comment, "ref", shift) {
                            comment.name.clear();
                        }
                    }
                    root.retain_elements(|e| !e.name.is_empty());
                })?,
                "vmlDrawing" => self.shift_document(&link.target, |root| {
                    move_notes(root, |row, col| {
                        if shift.columns {
                            Some((row, shift.position(col)?))
                        } else {
                            Some((shift.position(row)?, col))
                        }
                    });
                })?,
                "drawing" => self.shift_document(&link.target, |root| {
                    root.elements_mut()
                        .for_each(|anchor| shift_anchor(anchor, shift));
                })?,
                "pivotTable" => self.shift_document(&link.target, |root| {
                    if let Some(place) = root.child_mut("location") {
                        move_attr(place, "ref", shift);
                    }
                })?,
                _ => {}
            }
        }
        Ok(())
    }

    pub fn shift_document(
        &mut self,
        part: &str,
        change: impl FnOnce(&mut Element),
    ) -> Result<(), String> {
        let mut doc = self.document(part)?;
        let before = doc.to_xml();
        change(&mut doc.root);
        let after = doc.to_xml();
        if after != before {
            self.file.package.set(part, after);
        }
        Ok(())
    }

    /// Moves rows inside an area, `moved` from old to new, with what belongs to their cells:
    /// looks, rich text, links, notes, and comments.
    pub fn reorder_rows(
        &mut self,
        sheet: usize,
        area: Area,
        moved: &BTreeMap<u32, u32>,
    ) -> Result<(), String> {
        let place = |row: u32, col: u32| match moved.get(&row) {
            Some(&to) if (area.left..=area.right).contains(&col) => to,
            _ => row,
        };
        let links = self.xml_mut(sheet)?.doc.root.child_mut("hyperlinks");
        for link in links.into_iter().flat_map(Element::elements_mut) {
            let Some(own) = link.attr("ref").and_then(|r| Area::parse(&r)) else {
                continue;
            };
            if own.intersect(area).is_none() {
                continue;
            }
            if own.rows() > 1 || !area.covers(own) {
                return Err(format!(
                    "The link on {own} covers several rows or reaches out of {area}, so it cannot move with a row. Remove it with the link operation and link each cell on its own, or sort a range that has all of it."
                ));
            }
            let row = place(own.top, own.left);
            let new = Area::new((row, own.left), (row, own.right));
            link.set_attr("ref", &new.to_string());
        }
        let mut cells = self.stored_cells(sheet, area)?;
        cells.retain(|(row, _)| moved.contains_key(row));
        let mut groups = HashSet::new();
        let xml = self.xml(sheet)?;
        for &(row, col) in &cells {
            let formula = xml.cell(row, col).and_then(|e| e.child("f").cloned());
            if let Some(f) = formula.filter(|f| f.attr("t").as_deref() == Some("shared")) {
                groups.insert(f.attr("si"));
            }
        }
        if !groups.is_empty() {
            self.expand_shared(sheet, |id| groups.contains(&id.map(str::to_owned)))?;
        }
        let xml = self.xml_mut(sheet)?;
        let taken: Vec<(u32, u32, Element)> = cells
            .into_iter()
            .filter_map(|(row, col)| {
                let e = xml.cell(row, col)?;
                xml.remove_cell(row, col);
                Some((row, col, e))
            })
            .collect();
        for (from, col, mut e) in taken {
            let to = moved[&from];
            if let Some(f) = e.child_mut("f") {
                let text = copy_shift(&f.text(), i64::from(to) - i64::from(from), 0);
                f.set_text(&text);
            }
            xml.set_cell(to, col, e);
        }
        let typed = self.typed.iter().map(|&(s, row, col)| match s == sheet {
            true => (s, place(row, col), col),
            false => (s, row, col),
        });
        self.typed = typed.collect();
        for &row in moved.keys() {
            let row = Area::new((row, area.left), (row, area.right));
            self.touch(sheet, row);
        }
        let move_ref = |e: &mut Element| {
            if let Some(at) = e.attr("ref").and_then(|r| Area::parse(&r)) {
                e.set_attr("ref", &cell_name(place(at.top, at.left), at.left));
            }
        };
        let part = self.file.sheets[sheet].part.clone();
        for link in self.file.package.relationships(&part)? {
            if link.external || !self.file.package.contains(&link.target) {
                continue;
            }
            match link.kind.as_str() {
                "comments" => self.shift_document(&link.target, |root| {
                    let list = root.child_mut("commentList");
                    let comments = list.into_iter().flat_map(Element::elements_mut);
                    comments.for_each(move_ref);
                })?,
                "threadedComment" => self.shift_document(&link.target, |root| {
                    root.elements_mut().for_each(move_ref);
                })?,
                "vmlDrawing" => self.shift_document(&link.target, |root| {
                    move_notes(root, |row, col| Some((place(row, col), col)));
                })?,
                _ => {}
            }
        }
        Ok(())
    }

    /// Takes a table off a sheet and leaves its part alone.
    pub fn unlink_table(&mut self, sheet: usize, id: &str) -> Result<(), String> {
        let owner = self.file.sheets[sheet].part.clone();
        self.file.package.remove_relationship(&owner, id)?;
        let list = &mut self.xml_mut(sheet)?.doc.root;
        if let Some(parts) = list.child_mut("tableParts") {
            parts.retain_elements(|p| p.rel_id("id").as_deref() != Some(id));
            let count = parts.elements().count();
            parts.set_attr("count", &count.to_string());
            if count == 0 {
                list.remove_all("tableParts");
            }
        }
        Ok(())
    }

    fn shift_table(
        &mut self,
        sheet: usize,
        id: &str,
        part: &str,
        shift: Shift,
    ) -> Result<(), String> {
        let mut doc = self.document(part)?;
        let root = &mut doc.root;
        let old = root
            .attr("ref")
            .and_then(|r| Area::parse(&r))
            .unwrap_or_default();
        let Some(new) = shift.area(old) else {
            self.file.package.remove(part);
            return self.unlink_table(sheet, id);
        };
        root.set_attr("ref", &new.to_string());
        if root
            .child_mut("autoFilter")
            .is_some_and(|f| !move_filter(f, shift))
        {
            root.remove_all("autoFilter");
        }
        if root
            .child_mut("sortState")
            .is_some_and(|s| !move_sort(s, shift))
        {
            root.remove_all("sortState");
        }
        let mut headers = Vec::new();
        if shift.columns && new.cols() != old.cols() {
            headers = resize_columns(root, old, new, |c| shift.position(c))?;
        }
        let has_header = root.index("headerRowCount") != Some(0);
        self.file.package.set(part, doc.to_xml());
        self.tables.remove(&sheet);
        if has_header {
            for (col, name) in headers {
                let text = crate::sheets::model::Value::text(name);
                self.set_cell(sheet, new.top, col, super::cells::Content::Value(text))?;
            }
        }
        Ok(())
    }
}

/// Fits a table's list of columns to its new area and returns the columns that are new, with the
/// names they got.
pub fn resize_columns(
    table: &mut Element,
    old: Area,
    new: Area,
    place: impl Fn(u32) -> Option<u32>,
) -> Result<Vec<(u32, String)>, String> {
    let list = table
        .child_mut("tableColumns")
        .ok_or("A table has no list of columns.")?;
    let prefix = list.prefix().to_owned();
    let mut slots: Vec<Option<Element>> = vec![None; new.cols() as usize];
    let mut next_id = 1;
    for (i, column) in list.elements().enumerate() {
        next_id = next_id.max(column.index("id").unwrap_or(0) + 1);
        let at = place(old.left + i as u32).and_then(|c| c.checked_sub(new.left));
        if let Some(slot) = at.and_then(|i| slots.get_mut(i as usize)) {
            *slot = Some(column.clone());
        }
    }
    let mut names: Vec<String> = slots
        .iter()
        .flatten()
        .filter_map(|c| c.attr("name"))
        .collect();
    let mut added = Vec::new();
    for (i, slot) in slots.iter_mut().enumerate() {
        if slot.is_some() {
            continue;
        }
        let name = (1..)
            .map(|n| format!("Column{n}"))
            .find(|n| !names.iter().any(|other| same_name(other, n)))
            .unwrap_or_default();
        *slot = Some(
            element(&prefix, "tableColumn")
                .with("id", next_id)
                .with("name", &name),
        );
        next_id += 1;
        names.push(name.clone());
        added.push((new.left + i as u32, name));
    }
    list.children.clear();
    slots.into_iter().flatten().for_each(|c| list.push(c));
    list.set_attr("count", &new.cols().to_string());
    Ok(added)
}

/// Moves a picture or chart with the cells it stands on.
fn shift_anchor(anchor: &mut Element, shift: Shift) {
    let fixed = anchor.attr("editAs").unwrap_or_default();
    if fixed == "absolute" || !matches!(anchor.local(), "oneCellAnchor" | "twoCellAnchor") {
        return;
    }
    let (index, offset) = if shift.columns {
        ("col", "colOff")
    } else {
        ("row", "rowOff")
    };
    let read = |anchor: &Element, corner: &str| -> Option<u32> {
        anchor.path(&[corner, index])?.text().trim().parse().ok()
    };
    // The end of a drawing can touch a cell without covering any of it.
    let place = |old: u32| shift.position(old).ok_or(shift.at);
    let (from, to) = (read(anchor, "from"), read(anchor, "to"));
    let Some(from) = from else { return };
    let new_from = place(from);
    let new_to = match (to, fixed.as_str()) {
        (Some(to), "oneCell") => {
            let start = new_from.unwrap_or_else(|at| at);
            Some(Ok(start + to.saturating_sub(from)))
        }
        (to, _) => to.map(place),
    };
    let mut write = |corner: &str, new: Result<u32, u32>| {
        let Some(corner) = anchor.child_mut(corner) else {
            return;
        };
        let (value, is_gone) = match new {
            Ok(value) => (value, false),
            Err(value) => (value, true),
        };
        if let Some(e) = corner.child_mut(index) {
            e.set_text(&value.to_string());
        }
        if is_gone && let Some(e) = corner.child_mut(offset) {
            e.set_text("0");
        }
    };
    write("from", new_from);
    if let Some(new_to) = new_to {
        write("to", new_to);
    }
}

/// Moves the boxes that show comments to where `place` says their cell is now.
pub fn move_notes(root: &mut Element, place: impl Fn(u32, u32) -> Option<(u32, u32)>) {
    for shape in root.elements_mut() {
        let Some(data) = shape.child_mut("ClientData") else {
            continue;
        };
        let read = |name: &str| data.child(name)?.text().trim().parse::<u32>().ok();
        let (Some(row), Some(col)) = (read("Row"), read("Column")) else {
            continue;
        };
        let Some((new_row, new_col)) = place(row, col) else {
            shape.name.clear();
            continue;
        };
        let by = (
            i64::from(new_row) - i64::from(row),
            i64::from(new_col) - i64::from(col),
        );
        if by == (0, 0) {
            continue;
        }
        for (name, value) in [("Row", new_row), ("Column", new_col)] {
            if let Some(e) = data.child_mut(name) {
                e.set_text(&value.to_string());
            }
        }
        if let Some(e) = data.child_mut("Anchor") {
            let mut numbers: Vec<i64> = e
                .text()
                .split(',')
                .filter_map(|n| n.trim().parse().ok())
                .collect();
            if numbers.len() == 8 {
                // Left, top, right, and bottom, each followed by an offset.
                for (at, by) in [(0, by.1), (2, by.0), (4, by.1), (6, by.0)] {
                    numbers[at] = (numbers[at] + by).max(0);
                }
                let numbers: Vec<String> = numbers.iter().map(i64::to_string).collect();
                e.set_text(&numbers.join(", "));
            }
        }
    }
    root.retain_elements(|e| !e.name.is_empty());
}
