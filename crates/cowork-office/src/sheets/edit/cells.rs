//! Operations on the content and look of cells.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde_json::Value as Json;

use super::ops::{Action, BorderSpec, Column, Gradient, Look, What};
use super::sort::{Criterion, order};
use super::{
    EditOp, Editor, FormulaArea, FormulaAreas, SharedCells, element, format_number, full_name,
};
use crate::sheets::formula::parse::parse;
use crate::sheets::formula::rewrite::{copy_shift, from_file, needs_table, to_file};
use crate::sheets::input::{Input, MAX_CELL_CHARS, formatted_input, parse_date_time, parse_typed};
use crate::sheets::model::{
    Area, Edge, HAlign, LineStyle, MAX_COLS, MAX_ROWS, VAlign, Value, Workbook, cell_name,
    col_name, parse_col,
};
use crate::sheets::numfmt::{NumberFormat, format_value};
use crate::sheets::read_cells::{SharedText, unescape_text};
use crate::sheets::sheet_xml::{Order, text_element};
use crate::sheets::styles::{Change, PATTERNS, StylePatch, hex};
use crate::sheets::xml::Element;

/// Colors in one gradient.
const MAX_STOPS: usize = 10;
/// Why Replace leaves a date, time, or percentage alone.
const NOT_AS_TYPED: &str = "the text is only in its stored number or its look, not in the value as it is typed, such as 2026-01-31 or 25%. Set such cells instead.";
const NOT_A_DATE: &str = "the result would not be a date, time, or percentage.";

/// Texts added to the workbook's list of texts, written when the file is saved.
#[derive(Default)]
pub struct NewStrings {
    added: Vec<String>,
    known: HashMap<String, usize>,
}

/// What a cell is set to.
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Empty,
    Value(Value),
    Formula(String),
    /// A value that brings a number format, such as a date.
    Formatted(Value, String),
}

impl Editor<'_> {
    pub fn apply(&mut self, op: &EditOp) -> Result<String, String> {
        match &op.action {
            Action::Set {
                range,
                sheet,
                value,
                values,
                cells,
                as_typed,
                array,
            } => {
                if *array {
                    let formula = value.as_ref().and_then(Option::as_ref);
                    let (range, formula) = (range.as_deref(), formula.unwrap_or(&Json::Null));
                    return self.set_array(range.unwrap_or_default(), sheet, formula);
                }
                self.set(range, sheet, value, values, cells, *as_typed)
            }
            Action::Clear { range, sheet, what } => self.clear(range, sheet, *what),
            Action::Copy {
                from,
                to,
                sheet,
                what,
            } => self.copy(from, to, sheet, *what),
            Action::Move { from, to, sheet } => self.move_cells(from, to, sheet),
            Action::Replace {
                find,
                replace,
                range,
                sheet,
                whole_cell,
                match_case,
            } => self.replace(find, replace, range, sheet, *whole_cell, *match_case),
            Action::Sort {
                range,
                sheet,
                by,
                header,
                match_case,
                across,
            } => {
                let criteria = Criterion::read(by, *match_case, *across)?;
                self.sort(range, sheet, &criteria, *header, *across)
            }
            Action::Format { range, sheet, look } => self.format(range, sheet, look),
            Action::FormatText {
                range,
                sheet,
                start,
                length,
                look,
            } => self.format_text(range, sheet, (*start, *length), look),
            action => self.apply_other(action),
        }
    }

    #[allow(clippy::type_complexity)]
    fn set(
        &mut self,
        range: &Option<String>,
        sheet: &Option<String>,
        value: &Option<Option<Json>>,
        values: &Option<Vec<Vec<Json>>>,
        cells: &Option<BTreeMap<String, Json>>,
        as_typed: bool,
    ) -> Result<String, String> {
        const HOW: &str = "Give \"cells\", or \"range\" with \"value\" or \"values\".";
        match (range, value, values, cells) {
            (None, None, None, Some(cells)) => {
                let mut names = Vec::new();
                for (address, value) in cells {
                    let (sheet, area) = self.place(address, sheet)?;
                    if area.cells() != 1 {
                        return Err(format!(
                            "\"{address}\" in \"cells\" has to be a single cell."
                        ));
                    }
                    let content = self.read_for(sheet, (area.top, area.left), value, as_typed)?;
                    self.set_cell(sheet, area.top, area.left, content)?;
                    names.push(self.name_of(sheet, area));
                }
                Ok(match names.as_slice() {
                    [] => return Err("\"cells\" is empty.".into()),
                    [one] => format!("Set {one}."),
                    [first, .., last] => {
                        format!("Set {} cells from {first} to {last}.", names.len())
                    }
                })
            }
            (Some(range), Some(value), None, None) => {
                let (sheet, area) = self.place(range, sheet)?;
                self.limited(area)?;
                let value = value.as_ref().unwrap_or(&Json::Null);
                for row in area.top..=area.bottom {
                    for col in area.left..=area.right {
                        let content = match self.read_for(sheet, (row, col), value, as_typed)? {
                            Content::Formula(formula) => Content::Formula(copy_shift(
                                &formula,
                                i64::from(row - area.top),
                                i64::from(col - area.left),
                            )),
                            other => other,
                        };
                        self.set_cell(sheet, row, col, content)?;
                    }
                }
                Ok(format!("Set {}.", self.name_of(sheet, area)))
            }
            (Some(range), None, Some(values), None) => {
                let (sheet, area) = self.place(range, sheet)?;
                let rows = values.len() as u64;
                let cols = values.iter().map(Vec::len).max().unwrap_or(0) as u64;
                if rows == 0 || cols == 0 {
                    return Err("\"values\" is empty.".into());
                }
                if area.cells() > 1
                    && (u64::from(area.rows()), u64::from(area.cols())) != (rows, cols)
                {
                    return Err(format!(
                        "\"values\" has {rows} rows and {cols} columns, and {area} has {} and {}. Give only the top left cell, or make them the same size.",
                        area.rows(),
                        area.cols()
                    ));
                }
                if u64::from(area.top) + rows > u64::from(MAX_ROWS)
                    || u64::from(area.left) + cols > u64::from(MAX_COLS)
                {
                    return Err("\"values\" runs past the edge of the sheet.".into());
                }
                let area = Area::new(
                    (area.top, area.left),
                    (area.top + rows as u32 - 1, area.left + cols as u32 - 1),
                );
                self.limited(area)?;
                for (r, row) in values.iter().enumerate() {
                    for (c, value) in row.iter().enumerate() {
                        let (row, col) = (area.top + r as u32, area.left + c as u32);
                        let content = self.read_for(sheet, (row, col), value, as_typed)?;
                        self.set_cell(sheet, row, col, content)?;
                    }
                }
                Ok(format!(
                    "Set {} ({rows} rows, {cols} columns).",
                    self.name_of(sheet, area)
                ))
            }
            _ => Err(HOW.into()),
        }
    }

    /// Reads a JSON value for a cell, whose number format decides what text means.
    fn read_for(
        &mut self,
        sheet: usize,
        (row, col): (u32, u32),
        value: &Json,
        as_typed: bool,
    ) -> Result<Content, String> {
        let format = match value {
            Json::String(_) => self.format_at(sheet, row, col)?,
            _ => "General".into(),
        };
        read_content(value, as_typed, &format, self.file.date1904())
    }

    /// The table a formula is in, when the formula leaves out its name.
    fn table_around(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
        formula: &str,
    ) -> Result<Option<String>, String> {
        if !needs_table(formula) {
            return Ok(None);
        }
        let table = self.tables_at(sheet, Area::cell(row, col))?.next();
        match table {
            Some(table) => Ok(Some(table.name)),
            None => Err(format!(
                "{} is not in a table, so its formula has to name the table, as in Sales[@Price]. Or add the table first.",
                self.name_of(sheet, Area::cell(row, col))
            )),
        }
    }

    fn format_at(&mut self, sheet: usize, row: u32, col: u32) -> Result<Arc<str>, String> {
        let style = self.style_of(sheet, row, col)?;
        let styles = &self.file.styles;
        let format = self.formats.entry(style);
        Ok(format.or_insert_with(|| styles.format_of(style)).clone())
    }

    /// Puts something in a cell and keeps its look.
    pub fn set_cell(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
        content: Content,
    ) -> Result<(), String> {
        let content = check_content(content)
            .map_err(|e| format!("{}: {e}", self.name_of(sheet, Area::cell(row, col))))?;
        self.release_cell(sheet, row, col, content == Content::Empty)?;
        let is_new = self.xml(sheet)?.cell(row, col).is_none();
        let mut e = self.xml(sheet)?.cell_or_new(row, col);
        // A new cell looks like the row or column it is in.
        if is_new && content != Content::Empty {
            let style = self.style_of(sheet, row, col)?;
            if style > 0 {
                e.set_attr("s", &style.to_string());
            }
        }
        let prefix = self.xml(sheet)?.prefix().to_owned();
        e.children.clear();
        for name in ["t", "cm", "vm"] {
            e.remove_attr(name);
        }
        let mut value = None;
        match content {
            Content::Empty => {}
            Content::Formula(formula) => {
                let table = self.table_around(sheet, row, col, &formula)?;
                let mut f = element(&prefix, "f");
                f.set_text(&to_file(&formula, table.as_deref()));
                e.push(f);
                self.typed.insert((sheet, row, col));
            }
            Content::Value(v) => value = Some(v),
            Content::Formatted(v, code) => {
                value = Some(v);
                let base = e.index("s").unwrap_or(0) as u32;
                if self.is_general(base) {
                    let patch = StylePatch {
                        number_format: Some(code),
                        ..StylePatch::default()
                    };
                    let style = self.styles().patched(base, &patch)?;
                    e.set_attr("s", &style.to_string());
                }
            }
        }
        if let Some(value) = value {
            let (kind, text) = match value {
                Value::Empty => (None, String::new()),
                Value::Number(v) => (None, format_number(v)),
                Value::Text(text) => (Some("s"), self.string_index(&text).to_string()),
                Value::Bool(v) => (Some("b"), u8::from(v).to_string()),
                Value::Error(error) => (Some("e"), error.as_str().into()),
            };
            if let Some(kind) = kind {
                e.set_attr("t", kind);
            }
            e.push(text_element(format!("{prefix}v"), &text));
        }
        let is_plain = e.children.is_empty() && e.attrs().all(|(name, _)| name == "r");
        let xml = self.xml_mut(sheet)?;
        if is_plain {
            xml.remove_cell(row, col);
        } else {
            xml.set_cell(row, col, e);
        }
        self.touch(sheet, Area::cell(row, col));
        Ok(())
    }

    fn is_general(&self, style: u32) -> bool {
        let formats = self.file.styles.doc.root.child("cellXfs");
        formats
            .and_then(|f| f.elements().nth(style as usize))
            .is_none_or(|xf| xf.index("numFmtId").unwrap_or(0) == 0)
    }

    /// Makes sure that a cell can change without breaking what it belongs to: merged cells, pivot
    /// tables, array formulas, and shared formulas.
    fn release_cell(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
        clears: bool,
    ) -> Result<(), String> {
        if !clears
            && let Some(merge) = self.merge_at(sheet, row, col)
            && (merge.top, merge.left) != (row, col)
        {
            return Err(format!(
                "{} is hidden under the merged cells {merge}. Use {} instead, or unmerge first.",
                self.name_of(sheet, Area::cell(row, col)),
                cell_name(merge.top, merge.left)
            ));
        }
        self.check_no_pivot(sheet, Area::cell(row, col))?;
        self.release_formula(sheet, row, col)
    }

    fn merge_at(&mut self, sheet: usize, row: u32, col: u32) -> Option<Area> {
        if !self.merge_areas.contains_key(&sheet) {
            let areas = self.merges(sheet).unwrap_or_default();
            self.merge_areas.insert(sheet, areas);
        }
        self.merge_areas[&sheet]
            .iter()
            .copied()
            .find(|a| a.contains(row, col))
    }

    fn release_formula(&mut self, sheet: usize, row: u32, col: u32) -> Result<(), String> {
        while let Some((area, (top, left))) = self.formula_area_at(sheet, row, col)? {
            if (row, col) != (top, left) {
                return Err(format!(
                    "{} is filled by the formula in {}. Change or clear {} instead.",
                    self.name_of(sheet, Area::cell(row, col)),
                    cell_name(top, left),
                    cell_name(top, left)
                ));
            }
            // The other cells only show results of this formula.
            let cells = self.stored_cells(sheet, area)?;
            let xml = self.xml_mut(sheet)?;
            for (r, c) in cells {
                if (r, c) == (row, col) {
                    continue;
                }
                if let Some(mut e) = xml.cell(r, c) {
                    e.children.clear();
                    e.remove_attr("t");
                    xml.set_cell(r, c, e);
                }
            }
            self.touch(sheet, area);
            if let Some(known) = self.formula_areas.get_mut(&sheet) {
                known.remove((row, col));
            }
        }
        self.detach_shared(sheet, row, col)
    }

    /// Areas filled by one formula: arrays and what-if tables. They are few, and kept between
    /// operations on cells.
    pub fn formula_areas(&mut self, sheet: usize) -> Result<Vec<FormulaArea>, String> {
        self.find_formula_areas(sheet)?;
        Ok(self.formula_areas[&sheet].all())
    }

    fn formula_area_at(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
    ) -> Result<Option<FormulaArea>, String> {
        self.find_formula_areas(sheet)?;
        Ok(self.formula_areas[&sheet].at(row, col))
    }

    fn find_formula_areas(&mut self, sheet: usize) -> Result<(), String> {
        if self.formula_areas.contains_key(&sheet) {
            return Ok(());
        }
        let xml = self.xml(sheet)?;
        let mut found = FormulaAreas::default();
        for (row, col) in xml.marked_formula_cells() {
            let Some(e) = xml.cell(row, col) else {
                continue;
            };
            let Some(f) = e.child("f") else { continue };
            if matches!(f.attr("t").as_deref(), Some("array" | "dataTable"))
                && let Some(area) = f.attr("ref").and_then(|r| Area::parse(&r))
            {
                if area == Area::cell(row, col) {
                    found.single.insert((row, col));
                } else {
                    found.large.push((area, (row, col)));
                }
            }
        }
        self.formula_areas.insert(sheet, found);
        Ok(())
    }

    /// Gives the followers of a shared formula their own text when its first cell changes.
    fn detach_shared(&mut self, sheet: usize, row: u32, col: u32) -> Result<(), String> {
        let xml = self.xml(sheet)?;
        let Some(f) = xml.cell(row, col).and_then(|e| e.child("f").cloned()) else {
            return Ok(());
        };
        if f.attr("t").as_deref() != Some("shared") || f.text().trim().is_empty() {
            return Ok(());
        }
        let id = f.attr("si");
        self.expand_shared(sheet, |other| other == id.as_deref())
    }

    /// Writes shared formulas out in each cell that uses them.
    pub fn expand_shared(
        &mut self,
        sheet: usize,
        wanted: impl Fn(Option<&str>) -> bool,
    ) -> Result<(), String> {
        if !self.shared_cells.contains_key(&sheet) {
            let xml = self.xml(sheet)?;
            let mut groups = SharedCells::new();
            for (row, col) in xml.marked_formula_cells() {
                let formula = xml.cell(row, col).and_then(|e| e.child("f").cloned());
                if let Some(f) = formula.filter(|f| f.attr("t").as_deref() == Some("shared")) {
                    groups.entry(f.attr("si")).or_default().push((row, col));
                }
            }
            self.shared_cells.insert(sheet, groups);
        }
        let groups = self.shared_cells[&sheet].iter();
        let cells = groups
            .filter(|(id, _)| wanted(id.as_deref()))
            .flat_map(|(_, cells)| cells);
        let xml = self.xml(sheet)?;
        let mut masters: HashMap<String, (u32, u32, String)> = HashMap::new();
        let mut members = Vec::new();
        for &(row, col) in cells {
            let Some(e) = xml.cell(row, col) else {
                continue;
            };
            let Some(f) = e.child("f") else { continue };
            let id = f.attr("si");
            if f.attr("t").as_deref() != Some("shared") || !wanted(id.as_deref()) {
                continue;
            }
            let id = id.unwrap_or_default();
            let text = f.text();
            if !text.trim().is_empty() {
                masters.insert(id.clone(), (row, col, text));
            }
            members.push((row, col, id, e));
        }
        if members.is_empty() {
            return Ok(());
        }
        let xml = self.xml_mut(sheet)?;
        for (row, col, id, mut e) in members {
            let Some((top, left, text)) = masters.get(&id) else {
                continue;
            };
            let shift = |a: u32, b: u32| i64::from(a) - i64::from(b);
            let text = copy_shift(text, shift(row, *top), shift(col, *left));
            if let Some(f) = e.child_mut("f") {
                for name in ["t", "si", "ref"] {
                    f.remove_attr(name);
                }
                f.set_text(&text);
            }
            xml.set_cell(row, col, e);
        }
        Ok(())
    }

    /// The number of a text in the workbook's list of texts.
    pub fn string_index(&mut self, text: &str) -> usize {
        if self.strings.known.is_empty() {
            for (i, item) in self.file.strings.iter().enumerate() {
                if item.runs.is_empty() {
                    self.strings.known.entry(item.text.to_string()).or_insert(i);
                }
            }
        }
        if let Some(index) = self.strings.known.get(text) {
            return *index;
        }
        let strings = Arc::make_mut(&mut self.file.strings);
        let index = strings.len();
        strings.push(SharedText {
            text: text.into(),
            runs: Vec::new(),
        });
        self.strings.known.insert(text.to_owned(), index);
        self.strings.added.push(text.to_owned());
        index
    }

    pub fn save_strings(&mut self) -> Result<(), String> {
        let added = std::mem::take(&mut self.strings.added);
        if added.is_empty() {
            return Ok(());
        }
        const TYPE: &str =
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml";
        const EMPTY: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"></sst>"#;
        let owner = self.file.workbook_part.clone();
        let part = match &self.file.strings_part {
            Some(part) if self.file.package.contains(part) => part.clone(),
            _ => {
                let part = "xl/sharedStrings.xml".to_owned();
                self.file.package.add_part(&part, TYPE, EMPTY)?;
                self.file
                    .package
                    .add_relationship(&owner, "sharedStrings", &part)?;
                self.file.strings_part = Some(part.clone());
                part
            }
        };
        let text = self.file.package.text(&part)?.unwrap_or_default();
        // The list can be long, so new items go in as text instead of rebuilding all of it.
        let start = text
            .find("sst")
            .ok_or("The workbook's list of texts cannot be read.")?;
        let prefix = text[..start].rsplit('<').next().unwrap_or("").to_owned();
        let mut items = String::new();
        for text in &added {
            element(&prefix, "si")
                .with_child(text_element(format!("{prefix}t"), text))
                .write(&mut items);
        }
        let close = format!("</{prefix}sst>");
        let mut text = match text.rfind(&close) {
            Some(end) => format!("{}{items}{}", &text[..end], &text[end..]),
            None => {
                let end = text
                    .rfind("/>")
                    .ok_or("The workbook's list of texts cannot be read.")?;
                format!("{}>{items}{close}{}", &text[..end], &text[end + 2..])
            }
        };
        // The counts are optional, and wrong now.
        if let Some(tag_end) = text[start..].find('>').map(|i| start + i) {
            let mut tag = text[..tag_end].to_owned();
            for name in [" count=\"", " uniqueCount=\""] {
                if let Some(at) = tag.find(name)
                    && let Some(end) = tag[at + name.len()..].find('"')
                {
                    tag.replace_range(at..at + name.len() + end + 1, "");
                }
            }
            text.replace_range(..tag_end, &tag);
        }
        self.file.package.set(&part, text);
        Ok(())
    }

    fn clear(&mut self, range: &str, sheet: &Option<String>, what: What) -> Result<String, String> {
        let (sheet, area) = self.place(range, sheet)?;
        if what == What::Validation {
            self.clear_rules(sheet, "dataValidation", area)?;
        }
        let empties = matches!(what, What::All | What::Contents | What::Values);
        if empties {
            self.clear_pivots(sheet, area)?;
        }
        let cells = self.stored_cells(sheet, area)?;
        if empties {
            for (row, col) in &cells {
                // Results inside the area go with their formula.
                match self.formula_area_at(sheet, *row, *col)? {
                    Some((_, at)) if at != (*row, *col) && area.contains(at.0, at.1) => continue,
                    _ => self.set_cell(sheet, *row, *col, Content::Empty)?,
                }
            }
        }
        if matches!(what, What::All | What::Formats) {
            for (row, col) in cells {
                self.set_style(sheet, row, col, 0)?;
            }
            if area.is_all_rows() {
                self.style_columns(sheet, area.left, area.right, |_, _| Ok(0))?;
            }
            if area.is_all_cols() {
                let xml = self.xml_mut(sheet)?;
                xml.change_rows(area.top..=area.bottom, |_, row| {
                    row.element.remove_attr("s");
                    row.element.remove_attr("customFormat");
                });
            }
        }
        let label = match what {
            What::All => "Cleared",
            What::Contents | What::Values => "Cleared the content of",
            What::Formats => "Cleared the formats of",
            What::Validation => "Cleared the input rules of",
        };
        Ok(format!("{label} {}.", self.name_of(sheet, area)))
    }

    /// The cells of an area that are in the file.
    pub fn stored_cells(&self, sheet: usize, area: Area) -> Result<Vec<(u32, u32)>, String> {
        Ok(self.xml(sheet)?.cells_in(area))
    }

    pub fn set_style(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
        style: u32,
    ) -> Result<(), String> {
        let xml = self.xml_mut(sheet)?;
        let mut e = xml.cell_or_new(row, col);
        if style == 0 {
            e.remove_attr("s");
        } else {
            e.set_attr("s", &style.to_string());
        }
        if e.children.is_empty() && style == 0 {
            xml.remove_cell(row, col);
            // Without a cell, the style of the row or column would show again.
            if self.style_of(sheet, row, col)? != 0 {
                self.xml_mut(sheet)?.set_cell(row, col, e);
            }
        } else {
            xml.set_cell(row, col, e);
        }
        Ok(())
    }

    /// The style a cell shows, which can come from its row or column.
    pub fn style_of(&self, sheet: usize, row: u32, col: u32) -> Result<u32, String> {
        let xml = self.xml(sheet)?;
        if let Some(cell) = xml.cell(row, col) {
            return Ok(cell.index("s").unwrap_or(0) as u32);
        }
        if let Some(element) = xml.row_element(row)
            && element.flag("customFormat", false)
        {
            return Ok(element.index("s").unwrap_or(0) as u32);
        }
        let number = col as usize + 1;
        let span = xml.doc.root.child("cols").and_then(|cols| {
            cols.elements().find(|c| {
                c.index("min").is_some_and(|m| m <= number)
                    && c.index("max").is_some_and(|m| m >= number)
            })
        });
        Ok(span.and_then(|c| c.index("style")).unwrap_or(0) as u32)
    }

    fn copy(
        &mut self,
        from: &str,
        to: &str,
        sheet: &Option<String>,
        what: What,
    ) -> Result<String, String> {
        let (source_sheet, source) = self.place(from, sheet)?;
        let (target_sheet, target) = self.place(to, sheet)?;
        let used = self.used_area(source_sheet)?;
        // Whole columns and rows are copied as far as there is something in them.
        let mut source = source;
        let (all_rows, all_cols) = (source.is_all_rows(), source.is_all_cols());
        if all_rows || all_cols {
            let filled = used.and_then(|u| u.intersect(source));
            // What is empty before the first filled cell counts, so that everything keeps its place.
            if all_rows {
                source.bottom = filled.map_or(source.top, |f| f.bottom);
            }
            if all_cols {
                source.right = filled.map_or(source.left, |f| f.right);
            }
        }
        if what == What::Validation {
            return self.copy_checks((source_sheet, source), (target_sheet, target));
        }
        self.limited(source)?;
        let tiles = |target: u32, source: u32| {
            if target.is_multiple_of(source) {
                target / source
            } else {
                1
            }
        };
        let whole = target.is_all_rows() || target.is_all_cols();
        let (down, across) = if whole {
            (1, 1)
        } else {
            (
                tiles(target.rows(), source.rows()),
                tiles(target.cols(), source.cols()),
            )
        };
        let bottom = u64::from(target.top) + u64::from(down) * u64::from(source.rows()) - 1;
        let right = u64::from(target.left) + u64::from(across) * u64::from(source.cols()) - 1;
        if bottom >= u64::from(MAX_ROWS) || right >= u64::from(MAX_COLS) {
            return Err("The copy runs past the edge of the sheet.".into());
        }
        let filled = Area::new((target.top, target.left), (bottom as u32, right as u32));
        self.limited(filled)?;
        let current = match what {
            What::Values => self.current_values(source_sheet, source)?,
            _ => None,
        };
        let mut cells = Vec::new();
        for row in source.top..=source.bottom {
            for col in source.left..=source.right {
                let content = match &current {
                    Some(book) => match value_in(book, source_sheet, row, col) {
                        Value::Empty => Content::Empty,
                        value => Content::Value(value),
                    },
                    None => self.content_of(source_sheet, row, col, what == What::Values)?,
                };
                let style = self.style_of(source_sheet, row, col)?;
                cells.push((row - source.top, col - source.left, content, style));
            }
        }
        let merges: Vec<Area> = self
            .merges(source_sheet)?
            .into_iter()
            .filter(|m| source.covers(*m))
            .collect();
        for tile_row in 0..down {
            for tile_col in 0..across {
                let top = target.top + tile_row * source.rows();
                let left = target.left + tile_col * source.cols();
                for (r, c, content, style) in &cells {
                    let (row, col) = (top + r, left + c);
                    if (target_sheet, row, col) == (source_sheet, source.top + r, source.left + c) {
                        continue;
                    }
                    if what != What::Formats {
                        let content = match content {
                            Content::Formula(formula) => Content::Formula(copy_shift(
                                formula,
                                i64::from(row) - i64::from(source.top + r),
                                i64::from(col) - i64::from(source.left + c),
                            )),
                            other => other.clone(),
                        };
                        if self
                            .merge_at(target_sheet, row, col)
                            .is_none_or(|m| (m.top, m.left) == (row, col))
                        {
                            self.set_cell(target_sheet, row, col, content)?;
                        }
                    }
                    if matches!(what, What::All | What::Formats) {
                        self.set_style(target_sheet, row, col, *style)?;
                    }
                }
                if what == What::All {
                    for merge in &merges {
                        let area = Area {
                            top: merge.top - source.top + top,
                            bottom: merge.bottom - source.top + top,
                            left: merge.left - source.left + left,
                            right: merge.right - source.left + left,
                        };
                        if self
                            .merges(target_sheet)?
                            .iter()
                            .all(|m| m.intersect(area).is_none())
                        {
                            self.add_merge(target_sheet, area)?;
                        }
                    }
                }
            }
        }
        Ok(format!(
            "Copied {} to {}.",
            self.name_of(source_sheet, source),
            self.name_of(target_sheet, filled)
        ))
    }

    pub fn used_area(&self, sheet: usize) -> Result<Option<Area>, String> {
        Ok(self.xml(sheet)?.bounds())
    }

    /// What is in a cell, as something that can be put in another one.
    pub fn content_of(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
        only_value: bool,
    ) -> Result<Content, String> {
        let xml = self.xml(sheet)?;
        let Some(e) = xml.cell(row, col) else {
            return Ok(Content::Empty);
        };
        if !only_value && let Some(f) = e.child("f") {
            let mut text = f.text();
            if text.trim().is_empty() && f.attr("t").as_deref() == Some("shared") {
                text = self.shared_text(sheet, row, col, &f.attr("si").unwrap_or_default())?;
            }
            if !text.trim().is_empty() {
                return Ok(Content::Formula(from_file(&text)));
            }
        }
        let raw = e.child("v").map(Element::text);
        let value = match (e.attr("t").as_deref(), raw) {
            (Some("inlineStr"), _) => {
                let mut text = String::new();
                if let Some(is) = e.child("is") {
                    is.walk(&mut |t| {
                        if t.local() == "t" {
                            text.push_str(&t.text());
                        }
                    });
                }
                Value::text(unescape_text(text))
            }
            (_, None) => return Ok(Content::Empty),
            (Some("s"), Some(raw)) => {
                let item = raw
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| self.file.strings.get(i));
                item.map_or(Value::Empty, |i| Value::Text(i.text.clone()))
            }
            (Some("b"), Some(raw)) => Value::Bool(raw.trim() == "1"),
            (Some("e"), Some(raw)) => crate::sheets::model::ErrorKind::parse(raw.trim())
                .map_or_else(|| Value::text(&raw), Value::Error),
            (Some("str" | "d"), Some(raw)) => Value::text(unescape_text(raw)),
            (_, Some(raw)) => raw
                .trim()
                .parse::<f64>()
                .map_or_else(|_| Value::text(&raw), Value::Number),
        };
        Ok(Content::Value(value))
    }

    /// The formula of a cell that only names the group it shares its formula with.
    fn shared_text(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
        id: &str,
    ) -> Result<String, String> {
        if !self.shared.contains_key(&sheet) {
            let xml = self.xml(sheet)?;
            let mut groups = HashMap::new();
            for (top, left) in xml.marked_formula_cells() {
                let Some(e) = xml.cell(top, left) else {
                    continue;
                };
                let Some(f) = e.child("f") else { continue };
                if let Some(id) = f.attr("si")
                    && !f.text().trim().is_empty()
                {
                    groups.insert(id, (top, left, f.text()));
                }
            }
            self.shared.insert(sheet, groups);
        }
        let Some((top, left, text)) = self.shared[&sheet].get(id) else {
            return Ok(String::new());
        };
        let shift = |a: u32, b: u32| i64::from(a) - i64::from(b);
        Ok(copy_shift(text, shift(row, *top), shift(col, *left)))
    }

    /// Replaces text in formulas and in values as they are typed: dates as 2026-01-31, and
    /// percentages as 25%.
    fn replace(
        &mut self,
        find: &str,
        replace: &str,
        range: &Option<String>,
        sheet: &Option<String>,
        whole_cell: bool,
        match_case: bool,
    ) -> Result<String, String> {
        if find.is_empty() {
            return Err("\"find\" is empty.".into());
        }
        let everywhere = Area::new((0, 0), (MAX_ROWS - 1, MAX_COLS - 1));
        let places: Vec<(usize, Area)> = match (range, sheet) {
            (Some(range), sheet) => vec![self.place(range, sheet)?],
            (None, Some(name)) => vec![(self.find_sheet(name)?, everywhere)],
            (None, None) => (0..self.file.sheets.len())
                .filter(|&i| self.file.sheets[i].xml.is_some())
                .map(|i| (i, everywhere))
                .collect(),
        };
        let pattern = regex::RegexBuilder::new(&regex::escape(find))
            .case_insensitive(!match_case)
            .build()
            .map_err(|_| "\"find\" is too long.")?;
        let date1904 = self.file.date1904();
        let mut count = 0;
        // Cells left alone, by reason: how many, and the first one.
        let mut skipped: BTreeMap<&str, (usize, String)> = BTreeMap::new();
        for (sheet, area) in places {
            let pivots = self.pivot_places(sheet)?;
            for (row, col) in self.stored_cells(sheet, area)? {
                // Pivot tables take their text from their data.
                let cell = Area::cell(row, col);
                if pivots.iter().any(|p| p.frame.touches(cell)) {
                    continue;
                }
                let content = self.content_of(sheet, row, col, false)?;
                let code = self.format_at(sheet, row, col)?;
                let mut typed = None;
                let old = match &content {
                    Content::Value(Value::Text(text)) => text.to_string(),
                    Content::Formula(formula) => formula.clone(),
                    Content::Value(Value::Number(v)) => {
                        typed = formatted_input(*v, &NumberFormat::cached(&code), date1904);
                        typed.clone().unwrap_or_else(|| format_number(*v))
                    }
                    _ => continue,
                };
                let is_match = |text: &str| match pattern.find(text) {
                    Some(m) => !whole_cell || m.len() == text.len(),
                    None => false,
                };
                let mut skip = |reason: &'static str| {
                    let name = full_name(&self.file.sheets[sheet].name, Area::cell(row, col));
                    skipped.entry(reason).or_insert((0, name)).0 += 1;
                };
                if !is_match(&old) {
                    if let (Some(_), Content::Value(value @ Value::Number(v))) = (&typed, &content)
                        && (is_match(&format_number(*v))
                            || is_match(&format_value(&code, value, date1904).text))
                    {
                        skip(NOT_AS_TYPED);
                    }
                    continue;
                }
                let new = pattern
                    .replace_all(&old, regex::NoExpand(replace))
                    .into_owned();
                let content = match content {
                    Content::Formula(_) => Content::Formula(new),
                    _ if typed.is_some() => match parse_typed(&new, &code, date1904) {
                        Input::Value(value @ Value::Number(_), _) => Content::Value(value),
                        _ => {
                            skip(NOT_A_DATE);
                            continue;
                        }
                    },
                    Content::Value(Value::Number(_)) => match new.parse::<f64>() {
                        Ok(v) if v.is_finite() => Content::Value(Value::Number(v)),
                        _ => Content::Value(Value::text(new)),
                    },
                    _ => Content::Value(Value::text(new)),
                };
                self.set_cell(sheet, row, col, content)?;
                count += 1;
            }
        }
        let mut step = format!("Replaced \"{find}\" in {count} cells.");
        for (reason, (count, first)) in skipped {
            step.push_str(&format!(
                " Skipped {count} with a date, time, or percentage, such as {first}: {reason}"
            ));
        }
        Ok(step)
    }

    fn sort(
        &mut self,
        range: &str,
        sheet: &Option<String>,
        by: &[Criterion],
        header: bool,
        across: bool,
    ) -> Result<String, String> {
        let (sheet, mut area) = self.place(range, sheet)?;
        if by.is_empty() {
            return Err("\"by\" needs at least one column.".into());
        }
        let whole = area.is_all_rows();
        if whole {
            let used = self.used_area(sheet)?.and_then(|u| u.intersect(area));
            area = used.ok_or("The range is empty.")?;
        }
        self.limited(area)?;
        if header && across {
            area.left += 1;
        } else if header {
            area.top += 1;
        }
        if across && area.left >= area.right {
            return Err("The range has fewer than two columns to sort.".into());
        }
        if !across && area.top >= area.bottom {
            return Err("The range has fewer than two rows to sort.".into());
        }
        if self
            .merges(sheet)?
            .iter()
            .any(|m| m.intersect(area).is_some())
        {
            return Err("The range has merged cells. Unmerge them first.".into());
        }
        if self
            .formula_areas(sheet)?
            .iter()
            .any(|(a, _)| a.intersect(area).is_some())
        {
            return Err("The range has an array formula, which cannot be sorted.".into());
        }
        self.check_no_pivot(sheet, area)?;
        if across {
            self.sort_columns(sheet, area, by)?;
            return Ok(format!(
                "Sorted the columns of {}.",
                self.name_of(sheet, area)
            ));
        }
        for key in by {
            if !(area.left..=area.right).contains(&key.line) {
                return Err(format!("Column {} is outside {area}.", col_name(key.line)));
            }
        }
        let current = match self.current_values(sheet, area)? {
            Some(book) => book,
            None => self.file.read()?,
        };
        let mut values = Vec::with_capacity(by.len());
        for key in by {
            let cell = |row| current.sheets[sheet].cell(row, key.line);
            let rows = area.top..=area.bottom;
            let column: Vec<Value> = rows.map(|row| key.value(&current, cell(row))).collect();
            values.push(column);
        }
        drop(current);
        let mut rows: Vec<u32> = (area.top..=area.bottom).collect();
        rows.sort_by(|a, b| {
            let value = |row: &u32| {
                let at = (row - area.top) as usize;
                values.iter().map(move |column| &column[at])
            };
            order(by, value(a), value(b))
        });
        drop(values);
        self.reorder_rows(sheet, area, &Order::new(area.top, &rows))?;
        Ok(format!("Sorted {}.", self.name_of(sheet, area)))
    }

    pub fn format(
        &mut self,
        range: &str,
        sheet: &Option<String>,
        look: &Look,
    ) -> Result<String, String> {
        let (sheet, area) = self.place(range, sheet)?;
        let patch = read_look(look)?;
        let sides = look.borders.as_ref().map(BorderSides::read).transpose()?;
        // Cells at the edges of the range can get other borders than those inside.
        let mut known: HashMap<(u32, [bool; 4]), u32> = HashMap::new();
        let mut restyle =
            |editor: &mut Self, old: u32, row: u32, col: u32| -> Result<u32, String> {
                let edges = [
                    row == area.top,
                    row == area.bottom,
                    col == area.left,
                    col == area.right,
                ];
                let edges = if sides.is_some() { edges } else { [false; 4] };
                if let Some(style) = known.get(&(old, edges)) {
                    return Ok(*style);
                }
                let mut patch = patch.clone();
                if let Some(sides) = &sides {
                    sides.apply(&mut patch, edges);
                }
                let style = editor.styles().patched(old, &patch)?;
                known.insert((old, edges), style);
                Ok(style)
            };
        if area.is_all_rows() || area.is_all_cols() {
            for (row, col) in self.stored_cells(sheet, area)? {
                let old = self.style_of(sheet, row, col)?;
                let style = restyle(self, old, row, col)?;
                self.set_style(sheet, row, col, style)?;
            }
            if area.is_all_rows() {
                self.style_columns(sheet, area.left, area.right, |editor, (old, col)| {
                    restyle(editor, old, 1, col)
                })?;
            } else {
                self.limited(Area::new((area.top, 0), (area.bottom, 0)))?;
                for row in area.top..=area.bottom {
                    let element = &self.xml_mut(sheet)?.row_mut(row).element;
                    let old = if element.flag("customFormat", false) {
                        element.index("s")
                    } else {
                        None
                    };
                    let style = restyle(self, old.unwrap_or(0) as u32, row, 1)?;
                    let element = &mut self.xml_mut(sheet)?.row_mut(row).element;
                    element.set_attr("s", &style.to_string());
                    element.set_attr("customFormat", "1");
                }
            }
        } else {
            self.limited(area)?;
            for row in area.top..=area.bottom {
                for col in area.left..=area.right {
                    let old = self.style_of(sheet, row, col)?;
                    let style = restyle(self, old, row, col)?;
                    self.set_style(sheet, row, col, style)?;
                }
            }
        }
        Ok(format!("Formatted {}.", self.name_of(sheet, area)))
    }

    /// Changes the style of whole columns.
    fn style_columns(
        &mut self,
        sheet: usize,
        first: u32,
        last: u32,
        mut style: impl FnMut(&mut Self, (u32, u32)) -> Result<u32, String>,
    ) -> Result<(), String> {
        for col in self.split_columns(sheet, first, last)? {
            let element = self.column_mut(sheet, col.0)?;
            let old = element.index("style").unwrap_or(0) as u32;
            let new = style(self, (old, col.0))?;
            let default = self.default_width(sheet)?;
            let element = self.column_mut(sheet, col.0)?;
            if new == 0 {
                element.remove_attr("style");
            } else {
                element.set_attr("style", &new.to_string());
            }
            // Excel wants a width on every column entry.
            if element.attr("width").is_none() {
                element.set_attr("width", &default.to_string());
            }
        }
        Ok(())
    }
}

pub fn column_index(column: &Column) -> Result<u32, String> {
    let index = match column {
        Column::Number(n) => n.checked_sub(1).filter(|n| *n < MAX_COLS),
        Column::Letters(text) => parse_col(text.trim()),
    };
    index.ok_or_else(|| "A column is written as a letter, such as \"C\".".into())
}

fn value_in(book: &Workbook, sheet: usize, row: u32, col: u32) -> Value {
    let cell = book.sheets[sheet].cell(row, col);
    cell.map_or(Value::Empty, |cell| cell.value.clone())
}

/// A formula with only what Excel would accept, or a reason why not.
fn check_content(content: Content) -> Result<Content, String> {
    match &content {
        Content::Formula(formula) => {
            parse(formula)?;
        }
        Content::Value(Value::Text(text)) if text.chars().count() > MAX_CELL_CHARS => {
            return Err(format!("A cell holds at most {MAX_CELL_CHARS} characters."));
        }
        _ => {}
    }
    Ok(content)
}

/// Reads a JSON value for a cell with a number format. Text that starts with an equals sign is a
/// formula, and an ISO date is a date, unless the cell is for text.
pub fn read_content(
    value: &Json,
    as_typed: bool,
    format: &str,
    date1904: bool,
) -> Result<Content, String> {
    Ok(match value {
        Json::Null => Content::Empty,
        Json::Bool(v) => Content::Value(Value::Bool(*v)),
        Json::Number(v) => {
            let v = v
                .as_f64()
                .filter(|v| v.is_finite())
                .ok_or("The number is too large.")?;
            Content::Value(Value::Number(v))
        }
        Json::String(text) if as_typed => match parse_typed(text, format, date1904) {
            Input::Empty => Content::Empty,
            Input::Formula(formula) => Content::Formula(formula),
            Input::Value(value, Some(format)) => Content::Formatted(value, format.to_string()),
            Input::Value(value, None) => Content::Value(value),
            Input::Text(text) => Content::Value(Value::text(text)),
        },
        Json::String(text) => {
            if let Some(formula) = text.strip_prefix('=').filter(|f| !f.trim().is_empty()) {
                Content::Formula(formula.trim().to_owned())
            } else if let Some(forced) = text.strip_prefix('\'') {
                Content::Value(Value::text(forced))
            } else if NumberFormat::cached(format).is_text() && !text.is_empty() {
                Content::Value(Value::text(text))
            } else if let Some((serial, format)) = iso_date(text, date1904) {
                Content::Formatted(Value::Number(serial), format.into())
            } else if text.is_empty() {
                Content::Empty
            } else {
                Content::Value(Value::text(text))
            }
        }
        Json::Array(_) | Json::Object(_) => {
            return Err("A cell takes text, a number, true, false, or null.".into());
        }
    })
}

fn iso_date(text: &str, date1904: bool) -> Option<(f64, &'static str)> {
    let shape = |i: usize, c: u8| match i {
        4 | 7 => c == b'-',
        _ => c.is_ascii_digit(),
    };
    let day = text.get(..10)?;
    if !day.bytes().enumerate().all(|(i, c)| shape(i, c)) {
        return None;
    }
    match text.as_bytes().get(10) {
        None => Some((parse_date_time(text, date1904)?.0, "yyyy-mm-dd")),
        Some(b' ' | b'T') => Some((
            parse_date_time(&text.replace('T', " "), date1904)?.0,
            "yyyy-mm-dd hh:mm",
        )),
        _ => None,
    }
}

pub fn read_color(text: &str) -> Result<Change<[u8; 3]>, String> {
    if matches!(text.trim(), "none" | "") {
        return Ok(Change::Clear);
    }
    hex(text).map(Change::Set).ok_or_else(|| {
        format!("\"{text}\" is not a color. Write it like \"#1F4E78\", or \"none\".")
    })
}

pub fn read_look(look: &Look) -> Result<StylePatch, String> {
    let color = |text: &Option<String>| text.as_deref().map_or(Ok(Change::Keep), read_color);
    let one_of = |name: &str, value: &str, names: &str| {
        format!("\"{value}\" is not a value for \"{name}\". Use {names}.")
    };
    if let Some(size) = look.size
        && !(1.0..=409.0).contains(&size)
    {
        return Err("A font size is between 1 and 409.".into());
    }
    if let Some(rotation) = look.rotation
        && !(-90..=90).contains(&rotation)
        && rotation != 255
    {
        return Err("\"rotation\" is between -90 and 90 degrees.".into());
    }
    let horizontal = match look.align.as_deref() {
        None => None,
        Some("general") => Some(HAlign::General),
        Some("left") => Some(HAlign::Left),
        Some("center") => Some(HAlign::Center),
        Some("right") => Some(HAlign::Right),
        Some("justify") => Some(HAlign::Justify),
        Some("fill") => Some(HAlign::Fill),
        Some("center_across") => Some(HAlign::CenterAcross),
        Some(other) => {
            return Err(one_of(
                "align",
                other,
                "general, left, center, right, justify, fill, or center_across",
            ));
        }
    };
    let vertical = match look.valign.as_deref() {
        None => None,
        Some("top") => Some(VAlign::Top),
        Some("center" | "middle") => Some(VAlign::Center),
        Some("bottom") => Some(VAlign::Bottom),
        Some(other) => return Err(one_of("valign", other, "top, center, or bottom")),
    };
    Ok(StylePatch {
        bold: look.bold,
        italic: look.italic,
        underline: look.underline,
        strike: look.strike,
        font: look.font.clone().filter(|f| !f.trim().is_empty()),
        size: look.size,
        color: color(&look.color)?,
        fill: color(&look.fill)?,
        number_format: look
            .number_format
            .clone()
            .map(|f| if f.is_empty() { "General".into() } else { f }),
        horizontal,
        vertical,
        wrap: look.wrap,
        shrink: look.shrink,
        indent: look.indent.map(|i| i.min(250)),
        rotation: look.rotation,
        script: look.script.as_deref().map(read_script).transpose()?,
        locked: look.locked,
        hides_formula: look.hide_formula,
        pattern: read_pattern(look)?,
        gradient: look.gradient.as_ref().map(read_gradient).transpose()?,
        ..StylePatch::default()
    })
}

/// The lines or dots over a fill, with their color.
fn read_script(script: &str) -> Result<i8, String> {
    match script {
        "super" => Ok(1),
        "sub" => Ok(-1),
        "none" => Ok(0),
        _ => Err("\"script\" is super, sub, or none.".into()),
    }
}

fn read_pattern(look: &Look) -> Result<Option<(String, [u8; 3])>, String> {
    let Some(pattern) = &look.pattern else {
        return Ok(None);
    };
    if !PATTERNS.contains(&pattern.as_str()) {
        return Err(format!(
            "There is no pattern \"{pattern}\". Use one of: {}.",
            PATTERNS.join(", ")
        ));
    }
    let color = match look.pattern_color.as_deref().map(read_color).transpose()? {
        Some(Change::Set(color)) => color,
        _ => [0; 3],
    };
    Ok(Some((pattern.clone(), color)))
}

fn read_gradient(gradient: &Gradient) -> Result<(f64, Vec<[u8; 3]>), String> {
    let colors: Vec<[u8; 3]> = gradient
        .colors
        .iter()
        .take(MAX_STOPS + 1)
        .filter_map(|c| hex(c))
        .collect();
    if colors.len() != gradient.colors.len() || !(2..=MAX_STOPS).contains(&colors.len()) {
        return Err(format!(
            "\"gradient\" needs 2 to {MAX_STOPS} \"colors\", such as \"#1F4E78\"."
        ));
    }
    if !(-360.0..=360.0).contains(&gradient.angle) {
        return Err("\"angle\" is a number of degrees up to 360.".into());
    }
    Ok((gradient.angle, colors))
}

/// Reads a border such as `thin`, `medium #1F4E78`, or `none`.
pub fn read_edge(text: &str) -> Result<Change<Edge>, String> {
    let mut edge = Edge {
        style: LineStyle::Thin,
        color: [0, 0, 0],
    };
    for word in text.split_whitespace() {
        if word == "none" {
            return Ok(Change::Clear);
        }
        if let Some(style) = LineStyle::parse(word) {
            edge.style = style;
        } else if let Some(color) = hex(word) {
            edge.color = color;
        } else {
            return Err(format!(
                "\"{text}\" is not a border. Write a style and a color, such as \"thin #BFBFBF\", or \"none\". Styles: {}.",
                LineStyle::NAMES.map(|n| n.0).join(", ")
            ));
        }
    }
    Ok(Change::Set(edge))
}

struct BorderSides {
    outline: [Change<Edge>; 4],
    horizontal: Change<Edge>,
    vertical: Change<Edge>,
}

impl BorderSides {
    fn read(spec: &BorderSpec) -> Result<Self, String> {
        let first = |options: &[&Option<String>]| {
            let text = options.iter().find_map(|o| o.as_deref());
            text.map_or(Ok(Change::Keep), read_edge)
        };
        let side = |own: &Option<String>| first(&[own, &spec.outline, &spec.all]);
        Ok(Self {
            outline: [
                side(&spec.top)?,
                side(&spec.bottom)?,
                side(&spec.left)?,
                side(&spec.right)?,
            ],
            horizontal: first(&[&spec.inside_horizontal, &spec.inside, &spec.all])?,
            vertical: first(&[&spec.inside_vertical, &spec.inside, &spec.all])?,
        })
    }

    fn apply(&self, patch: &mut StylePatch, [first_row, last_row, first_col, last_col]: [bool; 4]) {
        let pick = |at_edge: bool, outer: &Change<Edge>, inner: &Change<Edge>| {
            if at_edge {
                outer.clone()
            } else {
                inner.clone()
            }
        };
        patch.top = pick(first_row, &self.outline[0], &self.horizontal);
        patch.bottom = pick(last_row, &self.outline[1], &self.horizontal);
        patch.left = pick(first_col, &self.outline[2], &self.vertical);
        patch.right = pick(last_col, &self.outline[3], &self.vertical);
    }
}
