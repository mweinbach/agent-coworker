//! Operations on what lies on top of the cells: tables, rules, charts, names, links, and print
//! settings.

use serde_json::Value as Json;

use super::cells::{Content, read_color, read_content, read_look};
use super::chart::{KINDS, NewChart, NewSeries};
use super::drawings::new_anchor;
use super::ops::{Action, BorderSpec, Look, Rule, SeriesSpec};
use super::pivots::Chosen;
use super::sheets::WORKBOOK_ORDER;
use super::structure::{bounds, each_rule, resize_columns};
use super::{Editor, element, format_number, split_range};
use crate::sheets::chart_data;
use crate::sheets::formula::parse::parse;
use crate::sheets::formula::rewrite::{rename_columns, to_file, uses_name, wrapping_shift};
use crate::sheets::formula::token::{Tok, same_name, tokenize};
use crate::sheets::model::{Area, MAX_COLS, Value, cell_name, col_name};
use crate::sheets::read_cells::unescape_text;
use crate::sheets::sheet_xml::ORDER;
use crate::sheets::styles::{Change, to_hex};
use crate::sheets::xml::{Document, Element};

pub const EMU_PER_POINT: f64 = 12_700.0;
pub const DRAWING_SPACE: &str =
    "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";
pub const DRAWING_MAIN: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
pub const CHART_SPACE: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";

const MAX_SERIES: usize = 50;

/// What a chart shows.
pub struct ChartSource {
    pub series: Vec<NewSeries>,
    pub categories: Option<String>,
    /// The most values that a series has.
    pub points: u64,
}

/// What the editor has to know about a table.
#[derive(Debug, Clone)]
pub struct TableFile {
    pub part: String,
    pub name: String,
    pub area: Area,
    pub header_rows: u32,
    pub totals_rows: u32,
    columns: Vec<String>,
}

/// How an element below this one names a relationship, such as `r:id`.
pub fn relationship_attribute(root: &mut Element) -> String {
    let known = root
        .attrs()
        .find(|(_, value)| value.contains("officeDocument") && value.ends_with("/relationships"))
        .and_then(|(key, _)| key.strip_prefix("xmlns:").map(str::to_owned));
    let prefix = known.unwrap_or_else(|| {
        root.set_attr("xmlns:r", crate::sheets::package::RELATIONSHIPS);
        "r".into()
    });
    format!("{prefix}:id")
}

/// An area with dollar signs, as names and charts store it.
fn absolute(area: Area) -> String {
    let cell = |row: u32, col: u32| format!("${}${}", col_name(col), row + 1);
    if area.is_all_rows() {
        format!("${}:${}", col_name(area.left), col_name(area.right))
    } else if area.is_all_cols() {
        format!("${}:${}", area.top + 1, area.bottom + 1)
    } else if area.cells() == 1 {
        cell(area.top, area.left)
    } else {
        format!(
            "{}:{}",
            cell(area.top, area.left),
            cell(area.bottom, area.right)
        )
    }
}

fn quote_text(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn is_name(name: &str) -> bool {
    let first = name
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_');
    first
        && name.chars().count() <= 255
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
        && Area::parse(name).is_none()
        && matches!(tokenize(name).as_deref(), Ok([only]) if matches!(only.tok, Tok::Name(None, _)))
        && !matches!(name, "R" | "C" | "r" | "c")
}

/// The value of a rule as a formula.
fn rule_value(value: &Json, date1904: bool) -> Result<String, String> {
    Ok(match read_content(value, false, "General", date1904)? {
        Content::Formula(formula) => {
            parse(&formula)?;
            to_file(&formula, None)
        }
        Content::Value(Value::Number(v)) | Content::Formatted(Value::Number(v), _) => {
            format_number(v)
        }
        Content::Value(Value::Text(text)) => quote_text(&text),
        Content::Value(Value::Bool(v)) => if v { "TRUE" } else { "FALSE" }.into(),
        _ => return Err("A rule needs a value to compare with.".into()),
    })
}

fn comparison(operator: &str) -> Result<&'static str, String> {
    Ok(match operator {
        ">" => "greaterThan",
        ">=" => "greaterThanOrEqual",
        "<" => "lessThan",
        "<=" => "lessThanOrEqual",
        "=" | "==" => "equal",
        "<>" | "!=" => "notEqual",
        "between" => "between",
        "not_between" => "notBetween",
        other => {
            return Err(format!(
                "\"{other}\" is not an operator. Use >, >=, <, <=, =, <>, between, or not_between."
            ));
        }
    })
}

impl Editor<'_> {
    pub fn apply_object(&mut self, action: &Action) -> Result<String, String> {
        match action {
            Action::AutoFilter {
                range,
                sheet,
                remove,
            } => self.auto_filter(range, sheet, *remove),
            Action::AddTable {
                range,
                sheet,
                name,
                style,
            } => self.add_table(range, sheet, name, style),
            Action::ResizeTable { name, range } => self.resize_table(name, range),
            Action::CreatePivot {
                source,
                at,
                sheet,
                name,
                overwrite,
                wish,
            } => self.create_pivot(
                source,
                at.as_deref(),
                sheet.as_deref(),
                name.as_deref(),
                wish,
                *overwrite,
            ),
            Action::ChangePivot {
                name,
                sheet,
                new_name,
                source,
                overwrite,
                wish,
            } => self.change_pivot(
                name,
                sheet,
                new_name.as_deref(),
                source.as_deref(),
                wish,
                *overwrite,
            ),
            Action::RefreshPivot {
                name,
                sheet,
                overwrite,
                from_file: Some(file),
                source,
                data,
            } => {
                let chosen = Chosen {
                    file,
                    data: data.as_deref(),
                    place: source.as_deref(),
                };
                self.refresh_from_file(name.as_deref(), sheet, &chosen, *overwrite)
            }
            Action::RefreshPivot {
                name,
                sheet,
                overwrite,
                ..
            } => self.refresh_pivots(name.as_deref(), sheet, *overwrite),
            Action::DeletePivot { name, sheet } => self.delete_pivot(name, sheet),
            Action::AddSlicer { .. } => self.add_slicer(action),
            Action::ChangeSlicer { .. } => self.change_slicer(action),
            Action::Slice { .. } => self.slice(action),
            Action::ConditionalFormat {
                range,
                sheet,
                rule,
                format,
            } => self.add_rule(range, sheet, rule, format),
            Action::ClearConditionalFormats { range, sheet } => {
                let (sheet, area) = self.place(range, sheet)?;
                self.clear_rules(sheet, "conditionalFormatting", area)?;
                Ok(format!(
                    "Removed the conditional formats of {}.",
                    self.name_of(sheet, area)
                ))
            }
            Action::Validation { .. } => self.add_validation(action),
            Action::ClearValidation { range, sheet } => {
                let (sheet, area) = self.place(range, sheet)?;
                self.clear_rules(sheet, "dataValidation", area)?;
                Ok(format!(
                    "Removed the input rules of {}.",
                    self.name_of(sheet, area)
                ))
            }
            Action::AddChart { .. } => self.add_chart(action),
            Action::ChangeChart { .. } => self.change_chart(action),
            Action::PlaceDrawing { .. } => self.place_drawing(action),
            Action::CopyDrawing {
                sheet,
                name,
                nth,
                to,
                dx,
                dy,
                from_file: None,
            } => self.copy_drawing(sheet, name, *nth, to, (*dx, *dy)),
            Action::CopyDrawing { .. } => Err("Another workbook cannot be read from here.".into()),
            Action::PasteDrawing {
                sheet,
                at,
                dx,
                dy,
                clip,
            } => self.paste_drawing(sheet, at, (*dx, *dy), clip),
            Action::AddPicture { .. } => self.add_picture(action),
            Action::DeleteDrawing { sheet, name, nth } => {
                let sheet = self.sheet(sheet)?;
                self.delete_drawing(sheet, name, *nth)
            }
            Action::DefineName { name, refers_to } => self.define_name(name, refers_to),
            Action::DeleteName { name } => self.delete_name(name),
            Action::Link {
                range,
                sheet,
                address,
                text,
            } => self.link(range, sheet, address, text),
            Action::PageSetup { .. } => self.page_setup(action),
            _ => Err("This operation is not supported.".into()),
        }
    }

    pub fn tables(&mut self, sheet: usize) -> Result<Vec<TableFile>, String> {
        if let Some(known) = self.tables.get(&sheet) {
            return Ok(known.clone());
        }
        let owner = self.file.sheets[sheet].part.clone();
        let mut tables = Vec::new();
        for link in self.file.package.relationships(&owner)? {
            if link.kind != "table" || link.external || !self.file.package.contains(&link.target) {
                continue;
            }
            let root = self.document(&link.target)?.root;
            let area = root.attr("ref").and_then(|r| Area::parse(&r));
            let name = root.attr("displayName").or_else(|| root.attr("name"));
            let (Some(area), Some(name)) = (area, name) else {
                continue;
            };
            let columns = root
                .child("tableColumns")
                .into_iter()
                .flat_map(Element::elements);
            tables.push(TableFile {
                part: link.target,
                name,
                area,
                header_rows: root.index("headerRowCount").unwrap_or(1).min(1) as u32,
                totals_rows: root.index("totalsRowCount").unwrap_or(0).min(1) as u32,
                columns: columns
                    .map(|c| unescape_text(c.attr("name").unwrap_or_default()))
                    .collect(),
            });
        }
        self.tables.insert(sheet, tables.clone());
        Ok(tables)
    }

    pub fn tables_at(
        &mut self,
        sheet: usize,
        area: Area,
    ) -> Result<impl Iterator<Item = TableFile>, String> {
        let tables = self.tables(sheet)?;
        Ok(tables
            .into_iter()
            .filter(move |t| t.area.intersect(area).is_some()))
    }

    /// Makes the column names of tables follow the text in their header cells.
    pub fn sync_tables(&mut self) -> Result<(), String> {
        for sheet in self.dirty_sheets.clone() {
            if sheet >= self.file.sheets.len() || self.file.sheets[sheet].xml.is_none() {
                continue;
            }
            for table in self.tables(sheet)? {
                if table.header_rows == 0 {
                    continue;
                }
                self.sync_table(sheet, &table)?;
            }
        }
        Ok(())
    }

    fn sync_table(&mut self, sheet: usize, table: &TableFile) -> Result<(), String> {
        let header = Area {
            bottom: table.area.top,
            ..table.area
        };
        let is_touched = |s: usize, a: Area| s == sheet && a.intersect(header).is_some();
        if !self.touched.iter().any(|(s, a)| is_touched(*s, *a)) {
            return Ok(());
        }
        let mut names: Vec<String> = Vec::new();
        for col in table.area.left..=table.area.right {
            let place = self.name_of(sheet, Area::cell(table.area.top, col));
            let name = match self.content_of(sheet, table.area.top, col, false)? {
                Content::Value(Value::Text(text)) if !text.trim().is_empty() => text.to_string(),
                Content::Value(value @ (Value::Number(_) | Value::Bool(_))) => {
                    let text = match value {
                        Value::Number(v) => format_number(v),
                        _ => format!("{}", value == Value::Bool(true)).to_uppercase(),
                    };
                    self.set_cell(
                        sheet,
                        table.area.top,
                        col,
                        Content::Value(Value::text(&text)),
                    )?;
                    text
                }
                _ => {
                    return Err(format!(
                        "{place} is a header of table \"{}\" and needs plain text.",
                        table.name
                    ));
                }
            };
            if names.iter().any(|n| same_name(n, &name)) {
                return Err(format!(
                    "{place} repeats the header \"{name}\". The columns of table \"{}\" need different names.",
                    table.name
                ));
            }
            names.push(name);
        }
        if names == table.columns {
            return Ok(());
        }
        let mut doc = self.document(&table.part)?;
        let columns = doc.root.child_mut("tableColumns");
        for (column, name) in columns
            .into_iter()
            .flat_map(Element::elements_mut)
            .zip(&names)
        {
            if unescape_text(column.attr("name").unwrap_or_default()) != *name {
                column.set_attr("name", &crate::sheets::sheet_xml::escape_text(name));
            }
        }
        self.file.package.set(&table.part, doc.to_xml());
        let renamed: Vec<(String, String)> = table
            .columns
            .iter()
            .zip(&names)
            .filter(|(old, new)| old != new && !old.is_empty())
            .map(|(old, new)| (old.clone(), new.clone()))
            .collect();
        self.tables.remove(&sheet);
        self.rewrite_formulas(
            |own, f| rename_columns(f, &table.name, own == Some(sheet), &renamed),
            false,
        )
    }

    fn auto_filter(
        &mut self,
        range: &Option<String>,
        sheet: &Option<String>,
        remove: bool,
    ) -> Result<String, String> {
        let (sheet, area) = match range {
            Some(range) => {
                let (sheet, area) = self.place(range, sheet)?;
                (sheet, Some(area))
            }
            None => (self.sheet(sheet)?, None),
        };
        let name = self.sheet_name(sheet).to_owned();
        if remove {
            let xml = self.xml_mut(sheet)?;
            let filter = xml.doc.root.child("autoFilter");
            let area = filter.and_then(|f| Area::parse(&f.attr("ref")?));
            if let Some(area) = area.filter(|a| a.top < a.bottom) {
                for (_, data) in xml.rows_mut(area.top + 1..=area.bottom) {
                    // Rows a filter hid would stay out of sight for good.
                    data.element.remove_attr("hidden");
                }
            }
            xml.doc.root.remove_all("autoFilter");
            if let Some(area) = area {
                // Totals leave out the rows a filter hides.
                self.touch(sheet, area);
            }
            self.set_name("_xlnm._FilterDatabase", Some(sheet), None)?;
            return Ok(format!("Removed the filter of sheet \"{name}\"."));
        }
        let area = area.ok_or("Give the \"range\" with its header row.")?;
        if self.tables_at(sheet, area)?.next().is_some() {
            return Err("The range has a table, which comes with its own filter.".into());
        }
        let xml = self.xml_mut(sheet)?;
        xml.doc.root.remove_all("autoFilter");
        let filter = element(xml.prefix(), "autoFilter").with("ref", area);
        xml.doc.root.insert_ordered(filter, ORDER);
        self.touch(sheet, area);
        let target = format!("{}!{}", self.quoted_name(sheet), absolute(area));
        self.set_name("_xlnm._FilterDatabase", Some(sheet), Some(&target))?;
        Ok(format!("Added a filter to {}.", self.name_of(sheet, area)))
    }

    /// Sets, replaces, or removes a defined name.
    pub fn set_name(
        &mut self,
        name: &str,
        sheet: Option<usize>,
        target: Option<&str>,
    ) -> Result<bool, String> {
        let root = &mut self.file.workbook.root;
        if target.is_none() && root.child("definedNames").is_none() {
            return Ok(false);
        }
        self.workbook_changed = true;
        let list = root.ensure_ordered("definedNames", WORKBOOK_ORDER);
        let is_same = |e: &Element| {
            e.index("localSheetId") == sheet && e.attr("name").is_some_and(|n| same_name(&n, name))
        };
        let known = list.elements_mut().find(|e| is_same(e));
        let existed = known.is_some();
        match (known, target) {
            (Some(known), Some(target)) => known.set_text(target),
            (None, Some(target)) => {
                let mut entry = element(list.prefix(), "definedName").with("name", name);
                if let Some(sheet) = sheet {
                    entry.set_attr("localSheetId", &sheet.to_string());
                }
                if name == "_xlnm._FilterDatabase" {
                    entry.set_attr("hidden", "1");
                }
                list.push(entry.with_text(target));
            }
            (_, None) => list.retain_elements(|e| !is_same(e)),
        }
        if list.elements().next().is_none() {
            root.remove_all("definedNames");
        }
        Ok(existed)
    }

    /// Calculates formulas again that are `wanted`, or use a name whose formula is.
    pub fn touch_users(&mut self, wanted: impl Fn(&str) -> bool) -> Result<(), String> {
        let list = self.file.workbook.root.child("definedNames");
        let mut names: Vec<(String, String)> = list
            .into_iter()
            .flat_map(Element::elements)
            .filter_map(|n| Some((n.attr("name")?, n.text())))
            .collect();
        let mut found: Vec<String> = Vec::new();
        let is_wanted = |formula: &str, found: &[String]| {
            wanted(formula) || found.iter().any(|name| uses_name(formula, name))
        };
        // Names can use other names.
        loop {
            let (more, rest): (Vec<_>, Vec<_>) =
                names.into_iter().partition(|(_, f)| is_wanted(f, &found));
            names = rest;
            if more.is_empty() {
                break;
            }
            found.extend(more.into_iter().map(|(name, _)| name));
        }
        for sheet in 0..self.file.sheets.len() {
            let Some(xml) = &self.file.sheets[sheet].xml else {
                continue;
            };
            let mut users = Vec::new();
            for (row, col) in xml.formula_cells() {
                let text = xml.cell(row, col).and_then(|e| Some(e.child("f")?.text()));
                if text.is_some_and(|t| t.trim().is_empty() || is_wanted(&t, &found)) {
                    users.push(Area::cell(row, col));
                }
            }
            users.into_iter().for_each(|cell| self.touch(sheet, cell));
        }
        Ok(())
    }

    fn define_name(&mut self, name: &str, refers_to: &str) -> Result<String, String> {
        if !is_name(name) {
            return Err(format!(
                "\"{name}\" cannot be a name. Start with a letter, use letters, digits, and _, and do not look like a cell address."
            ));
        }
        let text = refers_to.trim().trim_start_matches('=');
        let (prefix, address) = split_range(text)?;
        let target = match (prefix, Area::parse(address)) {
            (Some(sheet), Some(area)) => {
                let sheet = self.find_sheet(&sheet)?;
                format!("{}!{}", self.quoted_name(sheet), absolute(area))
            }
            (None, Some(_)) => {
                return Err(format!(
                    "Say which sheet {address} is on, as in \"Data!{address}\"."
                ));
            }
            _ => {
                parse(text)?;
                to_file(text, None)
            }
        };
        self.set_name(name, None, Some(&target))?;
        self.touch_users(|f| uses_name(f, name))?;
        Ok(format!("Defined the name \"{name}\" as {target}."))
    }

    fn delete_name(&mut self, name: &str) -> Result<String, String> {
        if name.starts_with("_xlnm") || !self.set_name(name, None, None)? {
            return Err(format!(
                "There is no name \"{name}\" for the whole workbook."
            ));
        }
        self.touch_users(|f| uses_name(f, name))?;
        Ok(format!("Deleted the name \"{name}\"."))
    }

    fn add_table(
        &mut self,
        range: &str,
        sheet: &Option<String>,
        name: &Option<String>,
        style: &Option<String>,
    ) -> Result<String, String> {
        let (sheet, area) = self.place(range, sheet)?;
        self.limited(area)?;
        if area.rows() < 2 {
            return Err("A table needs a header row and at least one row of data.".into());
        }
        if self.tables_at(sheet, area)?.next().is_some() {
            return Err("The range overlaps another table.".into());
        }
        self.check_no_pivot(sheet, area)?;
        if self
            .merges(sheet)?
            .iter()
            .any(|m| m.intersect(area).is_some())
        {
            return Err("The range has merged cells, which a table cannot have.".into());
        }
        let mut taken: Vec<String> = Vec::new();
        for i in 0..self.file.sheets.len() {
            taken.extend(self.tables(i)?.into_iter().map(|t| t.name));
        }
        let names = self.file.workbook.root.child("definedNames");
        taken.extend(
            names
                .into_iter()
                .flat_map(Element::elements)
                .filter_map(|n| n.attr("name")),
        );
        let is_taken = |name: &str| taken.iter().any(|t| same_name(t, name));
        let name = match name {
            Some(name) if !is_name(name) => {
                return Err(format!(
                    "\"{name}\" cannot be a table name. Use letters, digits, and _."
                ));
            }
            Some(name) if is_taken(name) => {
                return Err(format!("The name \"{name}\" is already in use."));
            }
            Some(name) => name.clone(),
            None => (1..)
                .map(|n| format!("Table{n}"))
                .find(|n| !is_taken(n))
                .unwrap_or_default(),
        };
        // The file numbers all tables of the workbook.
        let mut id = 1;
        for part in self.file.package.part_names() {
            if part.contains("/tables/") && part.ends_with(".xml") {
                id = id.max(self.document(&part)?.root.index("id").unwrap_or(0) + 1);
            }
        }
        let mut columns = Element::new("tableColumns").with("count", area.cols());
        for i in 1..=area.cols() {
            columns.push(Element::new("tableColumn").with("id", i).with("name", ""));
        }
        let style = match style.as_deref() {
            None => Some("TableStyleMedium2".to_owned()),
            Some("none") => None,
            Some(style) => Some(style.to_owned()),
        };
        let mut look = Element::new("tableStyleInfo");
        if let Some(style) = style {
            look.set_attr("name", &style);
        }
        for (name, on) in [
            ("showFirstColumn", 0),
            ("showLastColumn", 0),
            ("showRowStripes", 1),
            ("showColumnStripes", 0),
        ] {
            look.set_attr(name, &on.to_string());
        }
        let table = Element::new("table")
            .with(
                "xmlns",
                "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
            )
            .with("id", id)
            .with("name", &name)
            .with("displayName", &name)
            .with("ref", area)
            .with("totalsRowShown", 0)
            .with_child(Element::new("autoFilter").with("ref", area))
            .with_child(columns)
            .with_child(look);
        const TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml";
        let part = self.file.package.free_name("xl/tables/table", "xml");
        self.file
            .package
            .add_part(&part, TYPE, Document::new(table).to_xml())?;
        let owner = self.file.sheets[sheet].part.clone();
        let link = self.file.package.add_relationship(&owner, "table", &part)?;
        let attr = self.link_attribute(sheet)?;
        let xml = self.xml_mut(sheet)?;
        let prefix = xml.prefix().to_owned();
        // The table brings its own filter.
        let filter = xml
            .doc
            .root
            .child("autoFilter")
            .and_then(|f| Area::parse(&f.attr("ref")?));
        let drops_filter = filter.is_some_and(|f| f.intersect(area).is_some());
        if drops_filter {
            xml.doc.root.remove_all("autoFilter");
        }
        let parts = xml.doc.root.ensure_ordered("tableParts", ORDER);
        parts.push(element(&prefix, "tablePart").with(&attr, link));
        let count = parts.elements().count();
        parts.set_attr("count", &count.to_string());
        if drops_filter {
            self.set_name("_xlnm._FilterDatabase", Some(sheet), None)?;
        }
        self.tables.remove(&sheet);
        self.touch(
            sheet,
            Area::new((area.top, area.left), (area.top, area.right)),
        );
        self.sync_tables()?;
        self.touch_users(|f| uses_name(f, &name))?;
        Ok(format!(
            "Added table \"{name}\" at {}.",
            self.name_of(sheet, area)
        ))
    }

    fn resize_table(&mut self, name: &str, range: &str) -> Result<String, String> {
        self.sync_tables()?;
        let mut found = None;
        for sheet in 0..self.file.sheets.len() {
            let table = self
                .tables(sheet)?
                .into_iter()
                .find(|t| same_name(&t.name, name));
            found = found.or_else(|| table.map(|t| (sheet, t)));
        }
        let (sheet, table) = found.ok_or_else(|| format!("There is no table \"{name}\"."))?;
        let own = Some(self.sheet_name(sheet).to_owned());
        let (place, area) = self.place(range, &own)?;
        self.limited(area)?;
        if place != sheet || area.top != table.area.top || area.intersect(table.area).is_none() {
            return Err(format!(
                "The header row of table \"{name}\" has to stay in row {}.",
                table.area.top + 1
            ));
        }
        if table.totals_rows > 0 && area.bottom != table.area.bottom {
            return Err("The table has a totals row. Insert rows inside the table instead.".into());
        }
        if area.rows() < 1 + table.header_rows {
            return Err("A table needs at least one row of data.".into());
        }
        if self
            .tables(sheet)?
            .iter()
            .any(|t| t.part != table.part && t.area.intersect(area).is_some())
        {
            return Err("The range overlaps another table.".into());
        }
        self.check_no_pivot(sheet, area)?;
        let mut doc = self.document(&table.part)?;
        doc.root.set_attr("ref", &area.to_string());
        if let Some(filter) = doc.root.child_mut("autoFilter") {
            filter.set_attr("ref", &area.to_string());
        }
        let added = resize_columns(&mut doc.root, table.area, area, |c| {
            (area.left..=area.right).contains(&c).then_some(c)
        })?;
        self.file.package.set(&table.part, doc.to_xml());
        self.tables.remove(&sheet);
        if table.header_rows > 0 {
            for (col, name) in added {
                if self.content_of(sheet, area.top, col, true)? == Content::Empty {
                    self.set_cell(sheet, area.top, col, Content::Value(Value::text(name)))?;
                } else {
                    self.touch(sheet, Area::cell(area.top, col));
                }
            }
            self.xml_mut(sheet)?;
            self.sync_tables()?;
        }
        self.touch_users(|f| uses_name(f, &table.name))?;
        Ok(format!(
            "Table \"{}\" now covers {}.",
            table.name,
            self.name_of(sheet, area)
        ))
    }

    /// The name of the attribute that links a sheet to other parts.
    pub fn link_attribute(&mut self, sheet: usize) -> Result<String, String> {
        Ok(relationship_attribute(&mut self.xml_mut(sheet)?.doc.root))
    }

    /// Takes an area out of the rules of one kind, and drops rules that have nothing left.
    fn clear_rules(&mut self, sheet: usize, kind: &str, area: Area) -> Result<(), String> {
        let cut = |list: &str| -> Option<String> {
            let left: Vec<String> = list
                .split_whitespace()
                .filter_map(Area::parse)
                .flat_map(|own| subtract(own, area))
                .map(|a| a.to_string())
                .collect();
            (!left.is_empty()).then(|| left.join(" "))
        };
        let root = &mut self.xml_mut(sheet)?.doc.root;
        // Formulas are written for the first cell of a rule, which can be cut out.
        each_rule(root, &[kind], &mut |areas, formula| {
            let left = cut(areas).and_then(|a| bounds(&a));
            if let (Some(old), Some(new)) = (bounds(areas), left) {
                let (rows, cols) = (new.top - old.top, new.left - old.left);
                if (rows, cols) != (0, 0) {
                    let text = wrapping_shift(&formula.text(), rows.into(), cols.into());
                    formula.set_text(&text);
                }
            }
        });
        root.walk_mut(&mut |e| {
            for rule in e.elements_mut().filter(|r| r.local() == kind) {
                if let Some(list) = rule.attr("sqref") {
                    match cut(&list) {
                        Some(new) => rule.set_attr("sqref", &new),
                        None => rule.name.clear(),
                    }
                } else if let Some(place) = rule.child_mut("sqref") {
                    match cut(&place.text()) {
                        Some(new) => place.set_text(&new),
                        None => rule.name.clear(),
                    }
                }
            }
            e.retain_elements(|c| !c.name.is_empty());
        });
        let checks = root.child_mut("dataValidations");
        if let Some(checks) = checks {
            let count = checks.elements().count();
            checks.set_attr("count", &count.to_string());
            if count == 0 {
                root.remove_all("dataValidations");
            }
        }
        Ok(())
    }

    fn add_rule(
        &mut self,
        range: &str,
        sheet: &Option<String>,
        rule: &Rule,
        look: &Option<Look>,
    ) -> Result<String, String> {
        let (sheet, area) = self.place(range, sheet)?;
        let first = cell_name(area.top, area.left);
        let prefix = self.xml(sheet)?.prefix().to_owned();
        let e = |name: &str| element(&prefix, name);
        let formula = |text: &str| e("formula").with_text(text);
        let mut item = e("cfRule");
        let mut needs_look = true;
        let date1904 = self.file.date1904();
        match rule {
            Rule::Cell {
                operator,
                value,
                value2,
            } => {
                let operator = comparison(operator)?;
                item = item
                    .with("type", "cellIs")
                    .with("operator", operator)
                    .with_child(formula(&rule_value(value, date1904)?));
                if operator.ends_with("etween") {
                    let value2 = value2
                        .as_ref()
                        .ok_or("This operator needs \"value2\" as well.")?;
                    item.push(formula(&rule_value(value2, date1904)?));
                }
            }
            Rule::Formula { formula: text } => {
                let text = text.trim().trim_start_matches('=');
                parse(text)?;
                item = item
                    .with("type", "expression")
                    .with_child(formula(&to_file(text, None)));
            }
            Rule::Text { operator, text } => {
                let quoted = quote_text(text);
                let length = text.chars().count();
                let (kind, name, test) = match operator.as_deref().unwrap_or("contains") {
                    "contains" => (
                        "containsText",
                        "containsText",
                        format!("NOT(ISERROR(SEARCH({quoted},{first})))"),
                    ),
                    "not_contains" => (
                        "notContainsText",
                        "notContains",
                        format!("ISERROR(SEARCH({quoted},{first}))"),
                    ),
                    "begins_with" => (
                        "beginsWith",
                        "beginsWith",
                        format!("LEFT({first},{length})={quoted}"),
                    ),
                    "ends_with" => (
                        "endsWith",
                        "endsWith",
                        format!("RIGHT({first},{length})={quoted}"),
                    ),
                    other => {
                        return Err(format!(
                            "\"{other}\" is not an operator for text. Use contains, not_contains, begins_with, or ends_with."
                        ));
                    }
                };
                item = item
                    .with("type", kind)
                    .with("operator", name)
                    .with("text", text)
                    .with_child(formula(&test));
            }
            Rule::Top {
                count,
                percent,
                bottom,
            } => {
                item = item
                    .with("type", "top10")
                    .with("rank", count.unwrap_or(10).clamp(1, 1000));
                if percent == &Some(true) {
                    item.set_attr("percent", "1");
                }
                if bottom == &Some(true) {
                    item.set_attr("bottom", "1");
                }
            }
            Rule::Average { below } => {
                item = item.with("type", "aboveAverage");
                if below == &Some(true) {
                    item.set_attr("aboveAverage", "0");
                }
            }
            Rule::Duplicates { unique } => {
                let unique = unique == &Some(true);
                item = item.with(
                    "type",
                    if unique {
                        "uniqueValues"
                    } else {
                        "duplicateValues"
                    },
                );
            }
            Rule::Blanks { filled } => {
                let (kind, test) = if filled == &Some(true) {
                    ("notContainsBlanks", format!("LEN(TRIM({first}))>0"))
                } else {
                    ("containsBlanks", format!("LEN(TRIM({first}))=0"))
                };
                item = item.with("type", kind).with_child(formula(&test));
            }
            Rule::Errors {} => {
                item = item
                    .with("type", "containsErrors")
                    .with_child(formula(&format!("ISERROR({first})")));
            }
            Rule::ColorScale { colors } => {
                needs_look = false;
                let stops: &[(&str, &str)] = match colors.len() {
                    2 => &[("min", ""), ("max", "")],
                    3 => &[("min", ""), ("percentile", "50"), ("max", "")],
                    _ => {
                        return Err(
                            "A color scale has two or three \"colors\", from low to high.".into(),
                        );
                    }
                };
                let mut scale = e("colorScale");
                for (kind, value) in stops {
                    let mut stop = e("cfvo").with("type", kind);
                    if !value.is_empty() {
                        stop.set_attr("val", value);
                    }
                    scale.push(stop);
                }
                for color in colors {
                    scale.push(e("color").with("rgb", required_color(color)?));
                }
                item = item.with("type", "colorScale").with_child(scale);
            }
            Rule::DataBar { color } => {
                needs_look = false;
                let bar = e("dataBar")
                    .with_child(e("cfvo").with("type", "min"))
                    .with_child(e("cfvo").with("type", "max"))
                    .with_child(e("color").with(
                        "rgb",
                        required_color(color.as_deref().unwrap_or("#638EC6"))?,
                    ));
                item = item.with("type", "dataBar").with_child(bar);
            }
            Rule::Icons { set, reverse } => {
                needs_look = false;
                const SETS: &[&str] = &[
                    "3TrafficLights1",
                    "3Arrows",
                    "3ArrowsGray",
                    "3Flags",
                    "3Signs",
                    "3Symbols",
                    "3Symbols2",
                    "3TrafficLights2",
                    "4Arrows",
                    "4ArrowsGray",
                    "4Rating",
                    "4RedToBlack",
                    "4TrafficLights",
                    "5Arrows",
                    "5ArrowsGray",
                    "5Quarters",
                    "5Rating",
                ];
                let set = set.as_deref().unwrap_or(SETS[0]);
                if !SETS.contains(&set) {
                    return Err(format!(
                        "There is no icon set \"{set}\". Use one of: {}.",
                        SETS.join(", ")
                    ));
                }
                let count = u32::from(set.as_bytes()[0] - b'0');
                let mut icons = e("iconSet").with("iconSet", set);
                if reverse == &Some(true) {
                    icons.set_attr("reverse", "1");
                }
                for i in 0..count {
                    let share = (f64::from(i) * 100.0 / f64::from(count)).round();
                    icons.push(e("cfvo").with("type", "percent").with("val", share));
                }
                item = item.with("type", "iconSet").with_child(icons);
            }
        }
        if needs_look {
            let look = look.as_ref().ok_or(
                "Say how matching cells look with \"format\", such as {\"fill\": \"#FFC7CE\"}.",
            )?;
            let mut patch = read_look(look)?;
            if let Some(BorderSpec { all: Some(all), .. }) = &look.borders {
                let edge = super::cells::read_edge(all)?;
                patch.top = edge.clone();
                patch.bottom = edge.clone();
                patch.left = edge.clone();
                patch.right = edge;
            }
            let id = self.styles().add_change(&patch);
            item.set_attr("dxfId", &id.to_string());
        }
        let root = &mut self.xml_mut(sheet)?.doc.root;
        let mut last = 0;
        root.walk(&mut |e| {
            if e.local() == "cfRule" {
                last = last.max(e.index("priority").unwrap_or(0));
            }
        });
        item.set_attr("priority", &(last + 1).to_string());
        let list = element(&prefix, "conditionalFormatting")
            .with("sqref", area)
            .with_child(item);
        root.insert_ordered(list, ORDER);
        Ok(format!(
            "Added a conditional format to {}.",
            self.name_of(sheet, area)
        ))
    }

    fn add_validation(&mut self, action: &Action) -> Result<String, String> {
        let Action::Validation {
            range,
            sheet,
            kind,
            list,
            operator,
            value,
            value2,
            message,
            allow_other,
        } = action
        else {
            return Err("This is not an input rule.".into());
        };
        let (sheet, area) = self.place(range, sheet)?;
        let prefix = self.xml(sheet)?.prefix().to_owned();
        let formula = |name: &str, text: &str| element(&prefix, name).with_text(text);
        let date1904 = self.file.date1904();
        let mut item = element(&prefix, "dataValidation");
        let stored = match kind.as_str() {
            "list" | "whole" | "decimal" | "date" | "time" | "custom" => kind.as_str(),
            "text_length" => "textLength",
            other => {
                return Err(format!(
                    "\"{other}\" is not a type of input rule. Use list, whole, decimal, date, time, text_length, or custom."
                ));
            }
        };
        item.set_attr("type", stored);
        if stored != "list" && stored != "custom" {
            let operator = comparison(operator.as_deref().unwrap_or("between"))?;
            if operator != "between" {
                item.set_attr("operator", operator);
            }
        }
        item.set_attr("allowBlank", "1");
        if let Some(message) = message {
            item.set_attr("showInputMessage", "1");
            item.set_attr("prompt", &message.chars().take(255).collect::<String>());
        }
        if !allow_other {
            item.set_attr("showErrorMessage", "1");
        }
        item.set_attr("sqref", &area.to_string());
        match stored {
            "list" => {
                let source = match list {
                    Some(Json::Array(items)) => {
                        let mut words = Vec::new();
                        for item in items {
                            let word = match item {
                                Json::String(text) => text.clone(),
                                Json::Number(n) => n.to_string(),
                                _ => return Err("\"list\" holds texts or numbers.".into()),
                            };
                            if word.contains(',') {
                                return Err(format!(
                                    "\"{word}\" has a comma. Put the choices in cells and give their range as \"list\"."
                                ));
                            }
                            words.push(word);
                        }
                        let text = words.join(",");
                        if words.is_empty() || text.encode_utf16().count() > 255 {
                            return Err("\"list\" has at most 255 characters in total. Put longer lists in cells and give their range.".into());
                        }
                        quote_text(&text)
                    }
                    Some(Json::String(range)) => {
                        let range = range.trim().trim_start_matches('=');
                        let (name, address) = split_range(range)?;
                        match Area::parse(address) {
                            Some(area) => {
                                let sheet = match name {
                                    Some(name) => self.find_sheet(&name)?,
                                    None => sheet,
                                };
                                format!("{}!{}", self.quoted_name(sheet), absolute(area))
                            }
                            None => {
                                parse(range)?;
                                to_file(range, None)
                            }
                        }
                    }
                    _ => {
                        return Err(
                            "Give the choices as \"list\": a list of texts, or a range.".into()
                        );
                    }
                };
                item.push(formula("formula1", &source));
            }
            "custom" => {
                let value = value
                    .as_ref()
                    .ok_or("Give a formula that is true for allowed input as \"value\".")?;
                item.push(formula("formula1", &rule_value(value, date1904)?));
            }
            _ => {
                let value = value.as_ref().ok_or("Give the limit as \"value\".")?;
                item.push(formula("formula1", &rule_value(value, date1904)?));
                if item.attr("operator").is_none_or(|o| o == "notBetween") {
                    let value2 = value2
                        .as_ref()
                        .ok_or("Give the upper limit as \"value2\".")?;
                    item.push(formula("formula2", &rule_value(value2, date1904)?));
                }
            }
        }
        self.clear_rules(sheet, "dataValidation", area)?;
        let root = &mut self.xml_mut(sheet)?.doc.root;
        let checks = root.ensure_ordered("dataValidations", ORDER);
        checks.push(item);
        let count = checks.elements().count();
        checks.set_attr("count", &count.to_string());
        Ok(format!(
            "Added an input rule to {}.",
            self.name_of(sheet, area)
        ))
    }

    /// A range as charts store it, with its sheet and dollar signs.
    fn chart_range(&self, range: &str, sheet: usize) -> Result<(String, Area), String> {
        let own = Some(self.sheet_name(sheet).to_owned());
        let (sheet, area) = self.place(range.trim().trim_start_matches('='), &own)?;
        Ok((
            format!("{}!{}", self.quoted_name(sheet), absolute(area)),
            area,
        ))
    }

    /// What a chart shows, from a block of cells or from series that are given one by one.
    pub fn chart_series(
        &mut self,
        sheet: usize,
        is_scatter: bool,
        range: &Option<String>,
        series: &Option<Vec<SeriesSpec>>,
        categories: &Option<String>,
    ) -> Result<Option<ChartSource>, String> {
        if let Some(range) = range {
            if series.is_some() || categories.is_some() {
                return Err("Give either \"range\" or \"series\", not both.".into());
            }
            return self.block_series(sheet, is_scatter, range).map(Some);
        }
        let Some(series) = series else {
            return if categories.is_some() {
                Err("\"categories\" needs \"series\" as well.".into())
            } else {
                Ok(None)
            };
        };
        if series.is_empty() || series.len() > MAX_SERIES {
            return Err("\"series\" needs between 1 and 50 entries, each with \"values\".".into());
        }
        let mut points = 0;
        let mut new = Vec::new();
        for item in series {
            let (values, area) = self.chart_range(&item.values, sheet)?;
            if area.rows() > 1 && area.cols() > 1 {
                return Err(format!(
                    "\"values\" {area} has to be one row or one column. Add one series for each."
                ));
            }
            points = points.max(area.cells());
            if let Some(color) = &item.color {
                required_color(color)?;
            }
            let name = item.name.as_ref().map(|name| {
                let is_cell = split_range(name.trim_start_matches('='))
                    .ok()
                    .and_then(|(_, a)| Area::parse(a))
                    .is_some_and(|a| a.cells() == 1);
                // A name such as "Q1" is more likely a label than the cell Q1.
                let means_cell = is_cell && (name.starts_with('=') || name.contains('!'));
                match self.chart_range(name, sheet) {
                    Ok((reference, _)) if means_cell => Ok(reference),
                    _ => Err(name.clone()),
                }
            });
            new.push(NewSeries {
                name,
                values,
                color: item.color.clone(),
            });
        }
        let categories = categories
            .as_ref()
            .map(|c| self.chart_range(c, sheet))
            .transpose()?;
        Ok(Some(ChartSource {
            series: new,
            categories: categories.map(|c| c.0),
            points,
        }))
    }

    /// Reads the labels, names, and values of a block of cells.
    fn block_series(
        &mut self,
        sheet: usize,
        is_scatter: bool,
        range: &str,
    ) -> Result<ChartSource, String> {
        let mut own = sheet;
        let mut blocks = Vec::new();
        for part in chart_data::parts(range.trim().trim_start_matches('=')) {
            let near = Some(self.sheet_name(own).to_owned());
            let (place, area) = self.place(&part.replace('$', ""), &near)?;
            if !blocks.is_empty() && place != own {
                return Err("The parts of \"range\" have to be on one sheet.".into());
            }
            own = place;
            blocks.push(area);
        }
        let known = match blocks.iter().copied().reduce(Area::union) {
            Some(all) => self.current_values(own, all)?,
            None => None,
        };
        let book = match known {
            Some(book) => book,
            None => self.file.read()?,
        };
        let data = chart_data::read_block(&book, own, &blocks, is_scatter)?;
        if data.series.len() > MAX_SERIES {
            return Err(format!(
                "\"{range}\" has {} series, and a chart can show {MAX_SERIES}.",
                data.series.len()
            ));
        }
        let name = self.quoted_name(own);
        let full = |area: Area| format!("{name}!{}", absolute(area));
        let points = data.series.iter().map(|s| s.1.cells()).max();
        let series = data.series.into_iter().map(|(name, values)| NewSeries {
            name: name.map(|n| Ok(full(n))),
            values: full(values),
            color: None,
        });
        Ok(ChartSource {
            series: series.collect(),
            categories: data.categories.map(full),
            points: points.unwrap_or(0),
        })
    }

    fn add_chart(&mut self, action: &Action) -> Result<String, String> {
        let Action::AddChart {
            sheet,
            kind,
            range,
            series,
            categories,
            title,
            x_title,
            y_title,
            at,
            width,
            height,
            legend,
            stacked,
            labels,
            number_format,
        } = action
        else {
            return Err("This is not a chart.".into());
        };
        if !KINDS.contains(&kind.as_str()) {
            return Err(format!(
                "There is no chart type \"{kind}\". Use one of: {}.",
                KINDS.join(", ")
            ));
        }
        if let Some(legend) = legend
            && !["none", "top", "bottom", "left", "right"].contains(&legend.as_str())
        {
            return Err("\"legend\" is none, top, bottom, left, or right.".into());
        }
        let sheet = self.sheet(sheet)?;
        self.xml(sheet)?;
        let data = self.chart_series(sheet, kind == "scatter", range, series, categories)?;
        let data = data.ok_or("A chart needs a \"range\", or \"series\" with \"values\".")?;
        if range.is_none() && matches!(kind.as_str(), "pie" | "doughnut") && data.series.len() > 1 {
            return Err("A round chart shows one series.".into());
        }
        let points = data.points;
        let chart = NewChart {
            kind,
            series: data.series,
            categories: data.categories,
            title: title.as_deref(),
            x_title: x_title.as_deref(),
            y_title: y_title.as_deref(),
            legend: legend.as_deref(),
            stacked: *stacked,
            labels: *labels,
            number_format: number_format.as_deref(),
        };
        let xml = chart.to_xml(points.min(200) as usize);
        let from = match at {
            Some(at) => {
                let own = Some(self.sheet_name(sheet).to_owned());
                let (place, area) = self.place(at, &own)?;
                if place != sheet {
                    return Err("\"at\" has to be on the chart's own sheet.".into());
                }
                (area.top, area.left)
            }
            None => {
                let used = self.used_area(sheet)?;
                used.map_or((1, 1), |u| (u.top, (u.right + 2).min(MAX_COLS - 1)))
            }
        };
        let size = |value: &Option<f64>, usual: f64| match value {
            Some(v) if !(50.0..=3_000.0).contains(v) => {
                Err("\"width\" and \"height\" are points between 50 and 3000.".to_owned())
            }
            value => Ok(value.unwrap_or(usual)),
        };
        let size = (size(width, 480.0)?, size(height, 288.0)?);
        const TYPE: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
        let part = self.file.package.free_name("xl/charts/chart", "xml");
        self.file.package.add_part(&part, TYPE, xml)?;
        let name = self.place_chart(sheet, &part, from, size)?;
        Ok(format!(
            "Added {name} at {}.",
            self.name_of(sheet, Area::cell(from.0, from.1))
        ))
    }

    /// The part that holds the drawings of a sheet, which is made when it is missing.
    pub fn drawing_part(&mut self, sheet: usize) -> Result<String, String> {
        const TYPE: &str = "application/vnd.openxmlformats-officedocument.drawing+xml";
        let owner = self.file.sheets[sheet].part.clone();
        let links = self.file.package.relationships(&owner)?;
        let known = links
            .iter()
            .find(|l| l.kind == "drawing" && !l.external)
            .map(|l| l.target.clone());
        Ok(match known {
            Some(part) => part,
            None => {
                let part = self.file.package.free_name("xl/drawings/drawing", "xml");
                let root = Element::new("xdr:wsDr")
                    .with("xmlns:xdr", DRAWING_SPACE)
                    .with("xmlns:a", DRAWING_MAIN);
                self.file
                    .package
                    .add_part(&part, TYPE, Document::new(root).to_xml())?;
                let id = self
                    .file
                    .package
                    .add_relationship(&owner, "drawing", &part)?;
                let attr = self.link_attribute(sheet)?;
                let xml = self.xml_mut(sheet)?;
                let link = element(xml.prefix(), "drawing").with(&attr, id);
                xml.doc.root.insert_ordered(link, ORDER);
                part
            }
        })
    }

    /// Puts a chart on a sheet and returns the name it got.
    fn place_chart(
        &mut self,
        sheet: usize,
        part: &str,
        from: (u32, u32),
        size: (f64, f64),
    ) -> Result<String, String> {
        let drawing = self.drawing_part(sheet)?;
        let id = self
            .file
            .package
            .add_relationship(&drawing, "chart", part)?;
        let mut doc = self.document(&drawing)?;
        let mut last = 1;
        doc.root.walk(&mut |e| {
            if e.local() == "cNvPr" {
                last = last.max(e.index("id").unwrap_or(0));
            }
        });
        let name = format!("Chart {last}");
        let e = |name: &str| element("xdr:", name);
        let frame = e("graphicFrame")
            .with("macro", "")
            .with_child(
                e("nvGraphicFramePr")
                    .with_child(e("cNvPr").with("id", last + 1).with("name", &name))
                    .with_child(e("cNvGraphicFramePr")),
            )
            .with_child(
                e("xfrm")
                    .with_child(element("a:", "off").with("x", 0).with("y", 0))
                    .with_child(element("a:", "ext").with("cx", 0).with("cy", 0)),
            )
            .with_child(
                element("a:", "graphic").with_child(
                    element("a:", "graphicData")
                        .with("uri", CHART_SPACE)
                        .with_child(
                            element("c:", "chart")
                                .with("xmlns:c", CHART_SPACE)
                                .with("xmlns:r", crate::sheets::package::RELATIONSHIPS)
                                .with("r:id", id),
                        ),
                ),
            );
        let anchor = new_anchor(frame, from, size);
        doc.root.push(anchor);
        self.file.package.set(&drawing, doc.to_xml());
        Ok(name)
    }

    fn link(
        &mut self,
        range: &str,
        sheet: &Option<String>,
        address: &Option<Option<String>>,
        text: &Option<String>,
    ) -> Result<String, String> {
        let (sheet, area) = self.place(range, sheet)?;
        let address = address
            .as_ref()
            .ok_or("Give the \"address\", or null to remove a link.")?;
        let root = &mut self.xml_mut(sheet)?.doc.root;
        if let Some(links) = root.child_mut("hyperlinks") {
            links.retain_elements(|l| {
                let own = l.attr("ref").and_then(|r| Area::parse(&r));
                own.is_none_or(|a| a.intersect(area).is_none())
            });
            if links.elements().next().is_none() {
                root.remove_all("hyperlinks");
            }
        }
        let place = self.name_of(sheet, area);
        let Some(address) = address else {
            return Ok(format!("Removed the links of {place}."));
        };
        let prefix = self.xml(sheet)?.prefix().to_owned();
        let mut item = element(&prefix, "hyperlink").with("ref", area);
        if let Some(target) = address.strip_prefix('#') {
            let (name, cells) = split_range(target)?;
            if let Some(name) = name {
                self.find_sheet(&name)?;
            }
            if Area::parse(cells).is_none() && !is_name(cells) {
                return Err(format!(
                    "\"{address}\" is not a place in the workbook. Write it like \"#Data!A1\"."
                ));
            }
            item.set_attr("location", target);
        } else {
            let known = ["https://", "http://", "mailto:"]
                .iter()
                .any(|s| address.to_lowercase().starts_with(s));
            if !known || address.contains(char::is_whitespace) {
                return Err("A link starts with https://, http://, mailto:, or # for a place in the workbook.".into());
            }
            let owner = self.file.sheets[sheet].part.clone();
            let id = self
                .file
                .package
                .add_external_link(&owner, "hyperlink", address)?;
            let attr = self.link_attribute(sheet)?;
            item.set_attr(&attr, &id);
        }
        let root = &mut self.xml_mut(sheet)?.doc.root;
        root.ensure_ordered("hyperlinks", ORDER).push(item);
        if let Some(text) = text {
            self.set_cell(
                sheet,
                area.top,
                area.left,
                Content::Value(Value::text(text)),
            )?;
        }
        let look = Look {
            underline: Some(true),
            color: Some("#0563C1".into()),
            ..Look::default()
        };
        self.format(&place, &None, &look)?;
        Ok(format!("Linked {place} to {address}."))
    }

    fn page_setup(&mut self, action: &Action) -> Result<String, String> {
        let Action::PageSetup {
            sheet,
            orientation,
            paper,
            fit_width,
            fit_height,
            scale,
            print_area,
            repeat_rows,
            repeat_columns,
            gridlines,
            center,
            header,
            footer,
        } = action
        else {
            return Err("This is not a page setup.".into());
        };
        let sheet = self.sheet(sheet)?;
        let paper = match paper.as_deref() {
            None => None,
            Some("letter") => Some(1),
            Some("legal") => Some(5),
            Some("tabloid") => Some(3),
            Some("a3") => Some(8),
            Some("a4") => Some(9),
            Some("a5") => Some(11),
            Some(other) => {
                return Err(format!(
                    "\"{other}\" is not a paper. Use letter, legal, tabloid, a3, a4, or a5."
                ));
            }
        };
        if let Some(orientation) = orientation
            && !["portrait", "landscape"].contains(&orientation.as_str())
        {
            return Err("\"orientation\" is portrait or landscape.".into());
        }
        if scale.is_some_and(|s| !(10..=400).contains(&s)) {
            return Err("\"scale\" is a percentage between 10 and 400.".into());
        }
        let root = &mut self.xml_mut(sheet)?.doc.root;
        let fits = fit_width.is_some() || fit_height.is_some();
        if fits || scale.is_some() {
            let properties = root.ensure_ordered("sheetPr", ORDER);
            let page =
                properties.ensure_ordered("pageSetUpPr", &["tabColor", "outlinePr", "pageSetUpPr"]);
            if fits {
                page.set_attr("fitToPage", "1");
            } else {
                page.remove_attr("fitToPage");
            }
        }
        if fits || scale.is_some() || paper.is_some() || orientation.is_some() {
            let page = root.ensure_ordered("pageSetup", ORDER);
            // The settings of a printer driver would win over these.
            page.attrs()
                .map(|(name, _)| name.to_owned())
                .filter(|name| name.contains(':'))
                .collect::<Vec<_>>()
                .iter()
                .for_each(|name| page.remove_attr(name));
            if let Some(paper) = paper {
                page.set_attr("paperSize", &paper.to_string());
            }
            if let Some(orientation) = orientation {
                page.set_attr("orientation", orientation);
            }
            if let Some(scale) = scale {
                page.set_attr("scale", &scale.to_string());
            }
            if fits {
                page.set_attr("fitToWidth", &fit_width.unwrap_or(1).to_string());
                page.set_attr("fitToHeight", &fit_height.unwrap_or(0).to_string());
            }
        }
        for (name, value) in [("gridLines", gridlines), ("horizontalCentered", center)] {
            if let Some(value) = value {
                let options = root.ensure_ordered("printOptions", ORDER);
                options.set_attr(name, if *value { "1" } else { "0" });
            }
        }
        for (name, text) in [("oddHeader", header), ("oddFooter", footer)] {
            let Some(text) = text else { continue };
            let list = root.ensure_ordered("headerFooter", ORDER);
            list.remove_all(name);
            if !text.is_empty() {
                let text = if text.contains('&') {
                    text.clone()
                } else {
                    format!("&C{text}")
                };
                let e = element(list.prefix(), name).with_text(&text);
                list.insert_ordered(
                    e,
                    &[
                        "oddHeader",
                        "oddFooter",
                        "evenHeader",
                        "evenFooter",
                        "firstHeader",
                        "firstFooter",
                    ],
                );
            }
        }
        if let Some(area) = print_area {
            let target = if area == "none" {
                None
            } else {
                Some(self.chart_range(area, sheet)?.0)
            };
            self.set_name("_xlnm.Print_Area", Some(sheet), target.as_deref())?;
        }
        if repeat_rows.is_some() || repeat_columns.is_some() {
            let name = self.quoted_name(sheet);
            let mut parts = Vec::new();
            if let Some(columns) = repeat_columns {
                let columns = if columns.contains(':') {
                    columns.clone()
                } else {
                    format!("{columns}:{columns}")
                };
                let area = Area::parse(&columns).filter(|a| a.is_all_rows());
                let area = area.ok_or("\"repeat_columns\" is written like \"A:B\".")?;
                parts.push(format!("{name}!{}", absolute(area)));
            }
            if let Some(rows) = repeat_rows {
                let rows = if rows.contains(':') {
                    rows.clone()
                } else {
                    format!("{rows}:{rows}")
                };
                let area = Area::parse(&rows).filter(|a| a.is_all_cols());
                let area = area.ok_or("\"repeat_rows\" is written like \"1:2\".")?;
                parts.push(format!("{name}!{}", absolute(area)));
            }
            self.set_name("_xlnm.Print_Titles", Some(sheet), Some(&parts.join(",")))?;
        }
        Ok(format!(
            "Changed the page setup of sheet \"{}\".",
            self.sheet_name(sheet)
        ))
    }

    /// Stores a formula that fills an area, and marks it as one that grows with its result.
    pub fn store_array(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
        area: Area,
    ) -> Result<(), String> {
        let mark = self.dynamic_mark()?;
        let xml = self.xml_mut(sheet)?;
        let mut e = xml.cell_or_new(row, col);
        if let Some(f) = e.child_mut("f") {
            f.set_attr("t", "array");
            f.set_attr("ref", &area.to_string());
        }
        e.set_attr("cm", &mark.to_string());
        xml.set_cell(row, col, e);
        Ok(())
    }

    /// The number of the cell metadata that tells Excel a formula is dynamic, added when missing.
    fn dynamic_mark(&mut self) -> Result<usize, String> {
        const TYPE: &str =
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheetMetadata+xml";
        const ORDER: &[&str] = &[
            "metadataTypes",
            "metadataStrings",
            "mdxMetadata",
            "futureMetadata",
            "cellMetadata",
            "valueMetadata",
            "extLst",
        ];
        let owner = self.file.workbook_part.clone();
        let links = self.file.package.relationships(&owner)?;
        let known = links
            .into_iter()
            .find(|l| l.kind == "sheetMetadata" && !l.external);
        let part = match known {
            Some(link) => link.target,
            None => {
                let part = self.file.package.free_name("xl/metadata", "xml");
                let root = Element::new("metadata").with(
                    "xmlns",
                    "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
                );
                self.file
                    .package
                    .add_part(&part, TYPE, Document::new(root).to_xml())?;
                self.file
                    .package
                    .add_relationship(&owner, "sheetMetadata", &part)?;
                part
            }
        };
        let mut doc = self.document(&part)?;
        let root = &mut doc.root;
        let position = |root: &Element| {
            let types = root.child("metadataTypes")?;
            types
                .elements()
                .position(|t| t.attr("name").as_deref() == Some("XLDAPR"))
                .map(|i| i + 1)
        };
        if let Some(kind) = position(root) {
            let marks = root
                .child("cellMetadata")
                .into_iter()
                .flat_map(Element::elements);
            let found = marks.enumerate().find(|(_, bk)| {
                bk.child("rc")
                    .is_some_and(|rc| rc.index("t") == Some(kind) && rc.index("v") == Some(0))
            });
            if let Some((i, _)) = found {
                return Ok(i + 1);
            }
        }
        const FUTURE: &str = r#"<futureMetadata name="XLDAPR" count="1"><bk><extLst><ext uri="{bdbb8cdc-fa1e-496e-a857-3c3f30c029c3}"><xda:dynamicArrayProperties xmlns:xda="http://schemas.microsoft.com/office/spreadsheetml/2017/dynamicarray" fDynamic="1" fCollapsed="0"/></ext></extLst></bk></futureMetadata>"#;
        let push = |list: &mut Element, item: Element| {
            list.push(item);
            let count = list.elements().count();
            list.set_attr("count", &count.to_string());
            count
        };
        let kind = match position(root) {
            Some(kind) => kind,
            None => {
                let mut kind = Element::new("metadataType")
                    .with("name", "XLDAPR")
                    .with("minSupportedVersion", 120_000);
                for flag in [
                    "copy",
                    "pasteAll",
                    "pasteValues",
                    "merge",
                    "splitFirst",
                    "rowColShift",
                    "clearFormats",
                    "clearComments",
                    "assign",
                    "coerce",
                    "cellMeta",
                ] {
                    kind.set_attr(flag, "1");
                }
                root.insert_ordered(Document::parse(FUTURE)?.root, ORDER);
                push(root.ensure_ordered("metadataTypes", ORDER), kind)
            }
        };
        let mark = Element::new("bk").with_child(Element::new("rc").with("t", kind).with("v", 0));
        let count = push(root.ensure_ordered("cellMetadata", ORDER), mark);
        self.file.package.set(&part, doc.to_xml());
        Ok(count)
    }
}

pub fn required_color(text: &str) -> Result<String, String> {
    match read_color(text)? {
        Change::Set(color) => Ok(format!("FF{}", &to_hex(color)[1..])),
        _ => Err("A color is needed here, such as \"#1F4E78\".".into()),
    }
}

/// What is left of an area after another one is cut out.
pub fn subtract(area: Area, cut: Area) -> Vec<Area> {
    let Some(cut) = area.intersect(cut) else {
        return vec![area];
    };
    let mut left = Vec::new();
    if area.top < cut.top {
        left.push(Area {
            bottom: cut.top - 1,
            ..area
        });
    }
    if cut.bottom < area.bottom {
        left.push(Area {
            top: cut.bottom + 1,
            ..area
        });
    }
    let middle = Area {
        top: cut.top,
        bottom: cut.bottom,
        ..area
    };
    if area.left < cut.left {
        left.push(Area {
            right: cut.left - 1,
            ..middle
        });
    }
    if cut.right < area.right {
        left.push(Area {
            left: cut.right + 1,
            ..middle
        });
    }
    left
}
