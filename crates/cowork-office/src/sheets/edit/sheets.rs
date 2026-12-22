//! Operations on whole sheets, and on their rows, columns, and views.

use super::ops::{Action, Size};
use super::{Editor, element};
use crate::sheets::formula::rewrite::{delete_sheet, quote_sheet, rename_sheet, runs_across};
use crate::sheets::formula::token::same_name;
use crate::sheets::model::{
    Area, DEFAULT_COLUMN_CHARS, MAX_COLS, MAX_ROWS, Visibility, cell_name, col_name,
};
use crate::sheets::sheet_xml::{ORDER, SheetXml};
use crate::sheets::styles::{Change, to_hex};
use crate::sheets::xlsx::SheetFile;
use crate::sheets::xml::Element;

pub const WORKBOOK_ORDER: &[&str] = &[
    "fileVersion",
    "fileSharing",
    "workbookPr",
    "workbookProtection",
    "bookViews",
    "sheets",
    "functionGroups",
    "externalReferences",
    "definedNames",
    "calcPr",
    "oleSize",
    "customWorkbookViews",
    "pivotCaches",
    "smartTagPr",
    "smartTagTypes",
    "webPublishing",
    "fileRecoveryPr",
    "webPublishObjects",
    "extLst",
];
const SHEET_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";
const MAX_NAME_CHARS: usize = 31;

/// Whether Excel accepts a sheet name.
pub fn check_sheet_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("A sheet needs a name.".into());
    }
    if name.encode_utf16().count() > MAX_NAME_CHARS {
        return Err(format!(
            "\"{name}\" is too long. A sheet name has at most {MAX_NAME_CHARS} characters."
        ));
    }
    if name.contains([':', '\\', '/', '?', '*', '[', ']']) || name.chars().any(char::is_control) {
        return Err(format!(
            "\"{name}\" has a character that sheet names cannot have: : \\ / ? * [ ]"
        ));
    }
    if name.starts_with('\'') || name.ends_with('\'') {
        return Err("A sheet name cannot start or end with an apostrophe.".into());
    }
    if name.eq_ignore_ascii_case("history") {
        return Err("Excel keeps the name \"History\" for itself. Choose another one.".into());
    }
    Ok(())
}

impl Editor<'_> {
    pub fn apply_other(&mut self, action: &Action) -> Result<String, String> {
        match action {
            Action::ChangeMacros { changes, password } => {
                self.change_macros(changes, password.as_deref())
            }
            Action::AddSheet { name, position } => self.add_sheet(name, *position),
            Action::CopySheet {
                sheet,
                name,
                position,
            } => self.copy_sheet(sheet, name.as_deref(), *position),
            Action::ProtectSheet {
                sheet,
                password,
                allow,
            } => self.protect_sheet(sheet, password, allow),
            Action::UnprotectSheet { sheet, password } => self.unprotect_sheet(sheet, password),
            Action::ProtectWorkbook { password } => self.protect_workbook(password),
            Action::UnprotectWorkbook { password } => self.unprotect_workbook(password),
            Action::AllowEdits {
                sheet,
                name,
                range,
                password,
            } => self.allow_edits(sheet, name, range.as_deref(), password),
            Action::RenameSheet { sheet, name } => self.rename_sheet(sheet, name),
            Action::DeleteSheet { sheet } => self.delete_sheet(sheet),
            Action::MoveSheet { sheet, position } => self.move_sheet(sheet, *position),
            Action::SheetView {
                sheet,
                hidden,
                tab_color,
                gridlines,
                active,
                view,
            } => {
                let sheet = self.sheet(sheet)?;
                let done = self.sheet_view(sheet, *hidden, tab_color, *gridlines, *active)?;
                self.change_view(sheet, view)?;
                Ok(done)
            }
            Action::Merge {
                range,
                sheet,
                across,
            } => self.merge(range, sheet, *across),
            Action::Unmerge { range, sheet } => self.unmerge(range, sheet),
            Action::Columns {
                columns,
                sheet,
                width,
                hidden,
            } => self.size_columns(columns, sheet, width, *hidden),
            Action::Rows {
                rows,
                sheet,
                height,
                hidden,
            } => self.size_rows(rows, sheet, height, *hidden),
            Action::Freeze {
                sheet,
                rows,
                columns,
            } => {
                let sheet = self.sheet(sheet)?;
                self.freeze(sheet, *rows, *columns)
            }
            Action::Outline(change) => self.outline(change),
            Action::InsertRows { .. }
            | Action::DeleteRows { .. }
            | Action::InsertColumns { .. }
            | Action::DeleteColumns { .. } => self.change_structure(action),
            action => self.apply_object(action),
        }
    }

    pub fn sheet_list(&mut self) -> Result<&mut Element, String> {
        self.workbook_changed = true;
        let list = self.file.workbook.root.child_mut("sheets");
        list.ok_or_else(|| "The workbook has no list of sheets.".to_owned())
    }

    pub fn check_new_name(&self, name: &str, except: Option<usize>) -> Result<(), String> {
        check_sheet_name(name)?;
        let taken = self
            .file
            .sheets
            .iter()
            .enumerate()
            .any(|(i, s)| Some(i) != except && same_name(&s.name, name));
        if taken {
            return Err(format!("There is already a sheet \"{name}\"."));
        }
        Ok(())
    }

    pub fn add_sheet(&mut self, name: &str, position: Option<usize>) -> Result<String, String> {
        self.check_new_name(name, None)?;
        const XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><dimension ref="A1"/><sheetViews><sheetView workbookViewId="0"/></sheetViews><sheetFormatPr defaultRowHeight="15"/><sheetData/><pageMargins left="0.7" right="0.7" top="0.75" bottom="0.75" header="0.3" footer="0.3"/></worksheet>"#;
        let part = self.file.package.free_name("xl/worksheets/sheet", "xml");
        let last = self.enter_sheet(name, &part, SheetXml::parse(XML.into(), 1)?.0)?;
        if let Some(position) = position {
            self.reorder(last, position)?;
        }
        Ok(format!("Added sheet \"{name}\"."))
    }

    /// Puts a new sheet at the end of the list and returns its place.
    pub fn enter_sheet(&mut self, name: &str, part: &str, xml: SheetXml) -> Result<usize, String> {
        self.file.package.add_part(part, SHEET_TYPE, "")?;
        let owner = self.file.workbook_part.clone();
        let link = self
            .file
            .package
            .add_relationship(&owner, "worksheet", part)?;
        let id_name = self.relationship_attribute();
        let list = self.sheet_list()?;
        let next = list
            .elements()
            .filter_map(|s| s.index("sheetId"))
            .max()
            .unwrap_or(0)
            + 1;
        let entry = element(list.prefix(), "sheet")
            .with("name", name)
            .with("sheetId", next)
            .with(&id_name, link);
        list.push(entry);
        self.file.sheets.push(SheetFile {
            name: name.to_owned(),
            visibility: Visibility::Visible,
            part: part.to_owned(),
            xml: Some(xml),
        });
        let last = self.file.sheets.len() - 1;
        // The part is written with the others when the file is saved.
        self.dirty_sheets.insert(last);
        Ok(last)
    }

    /// The name of the attribute that links to other parts, with the prefix the workbook uses.
    pub fn relationship_attribute(&mut self) -> String {
        let root = &mut self.file.workbook.root;
        let known = root
            .attrs()
            .find(|(_, value)| {
                value.ends_with("officeDocument/2006/relationships")
                    || value.ends_with("officeDocument/relationships")
            })
            .and_then(|(key, _)| key.strip_prefix("xmlns:").map(str::to_owned));
        let prefix = known.unwrap_or_else(|| {
            root.set_attr("xmlns:r", crate::sheets::package::RELATIONSHIPS);
            "r".into()
        });
        format!("{prefix}:id")
    }

    /// Moves a sheet to a place counted from 1.
    pub fn reorder(&mut self, from: usize, position: usize) -> Result<(), String> {
        let count = self.file.sheets.len();
        if position == 0 || position > count {
            return Err(format!("\"position\" is between 1 and {count}."));
        }
        let to = position - 1;
        if from == to {
            return Ok(());
        }
        let list = self.sheet_list()?;
        let entries: Vec<Element> = list.elements().cloned().collect();
        let mut order: Vec<usize> = (0..entries.len()).collect();
        let moved = order.remove(from);
        order.insert(to, moved);
        for (slot, old) in list.elements_mut().zip(&order) {
            *slot = entries[*old].clone();
        }
        let sheet = self.file.sheets.remove(from);
        self.file.sheets.insert(to, sheet);
        let place = |old: usize| order.iter().position(|o| *o == old);
        self.renumber(place)
    }

    /// Follows sheets to their new place everywhere they are known by number.
    fn renumber(&mut self, place: impl Fn(usize) -> Option<usize>) -> Result<(), String> {
        self.dirty_sheets = self.dirty_sheets.iter().filter_map(|s| place(*s)).collect();
        self.touched = std::mem::take(&mut self.touched)
            .into_iter()
            .filter_map(|(s, a)| Some((place(s)?, a)))
            .collect();
        self.typed = self
            .typed
            .iter()
            .filter_map(|k| Some((place(k.0)?, k.1, k.2)))
            .collect();
        self.fit = std::mem::take(&mut self.fit)
            .into_iter()
            .filter_map(|(s, a)| Some((place(s)?, a)))
            .collect();
        self.forget();
        self.workbook_changed = true;
        let root = &mut self.file.workbook.root;
        if let Some(names) = root.child_mut("definedNames") {
            names.retain_elements(|n| n.index("localSheetId").is_none_or(|s| place(s).is_some()));
            for name in names.elements_mut() {
                if let Some(new) = name.index("localSheetId").and_then(&place) {
                    name.set_attr("localSheetId", &new.to_string());
                }
            }
            if names.elements().next().is_none() {
                root.remove_all("definedNames");
            }
        }
        let last = self.file.sheets.len().saturating_sub(1);
        if let Some(views) = root.child_mut("bookViews") {
            for view in views.elements_mut() {
                for attr in ["activeTab", "firstSheet"] {
                    if let Some(old) = view.index(attr) {
                        view.set_attr(attr, &place(old).unwrap_or(old.min(last)).to_string());
                    }
                }
            }
        }
        Ok(())
    }

    fn move_sheet(&mut self, sheet: &str, position: usize) -> Result<String, String> {
        let index = self.find_sheet(sheet)?;
        let name = self.sheet_name(index).to_owned();
        // A sheet can move into or out of references that run across sheets.
        let order: Vec<String> = self.file.sheets.iter().map(|s| s.name.clone()).collect();
        self.touch_users(|f| (0..order.len()).any(|place| runs_across(f, place, &order)))?;
        self.reorder(index, position)?;
        Ok(format!("Moved sheet \"{name}\" to position {position}."))
    }

    fn rename_sheet(&mut self, sheet: &str, name: &str) -> Result<String, String> {
        let index = self.find_sheet(sheet)?;
        self.check_new_name(name, Some(index))?;
        let old = self.sheet_name(index).to_owned();
        let list = self.sheet_list()?;
        if let Some(entry) = list.elements_mut().nth(index) {
            entry.set_attr("name", name);
        }
        self.file.sheets[index].name = name.to_owned();
        self.rewrite_formulas(|_, formula| rename_sheet(formula, &old, Some(name)), false)?;
        self.rewrite_pivots(&old, |source| source.set_attr("sheet", name))?;
        // Links inside the workbook name the sheet too.
        for i in 0..self.file.sheets.len() {
            let Some(xml) = &self.file.sheets[i].xml else {
                continue;
            };
            let Some(links) = xml.doc.root.child("hyperlinks") else {
                continue;
            };
            let renamed: Vec<Option<String>> = links
                .elements()
                .map(|l| {
                    let location = l.attr("location")?;
                    let new = rename_sheet(&location, &old, Some(name));
                    (new != location).then_some(new)
                })
                .collect();
            if renamed.iter().all(Option::is_none) {
                continue;
            }
            let links = self.xml_mut(i)?.doc.root.child_mut("hyperlinks");
            for (link, new) in links
                .into_iter()
                .flat_map(Element::elements_mut)
                .zip(renamed)
            {
                if let Some(new) = new {
                    link.set_attr("location", &new);
                }
            }
        }
        Ok(format!("Renamed sheet \"{old}\" to \"{name}\"."))
    }

    fn delete_sheet(&mut self, sheet: &str) -> Result<String, String> {
        let index = self.find_sheet(sheet)?;
        let others =
            |s: &(usize, &SheetFile)| s.0 != index && s.1.visibility == Visibility::Visible;
        if !self.file.sheets.iter().enumerate().any(|s| others(&s)) {
            return Err("A workbook needs at least one visible sheet.".into());
        }
        self.drop_slicers_of_sheet(index)?;
        let name = self.sheet_name(index).to_owned();
        let order: Vec<String> = self.file.sheets.iter().map(|s| s.name.clone()).collect();
        self.touch_users(|f| delete_sheet(f, &name, &order) != f || runs_across(f, index, &order))?;
        let entry = self
            .file
            .workbook
            .root
            .child("sheets")
            .and_then(|s| s.elements().nth(index))
            .cloned();
        let mut position = 0;
        self.sheet_list()?.retain_elements(|_| {
            position += 1;
            position - 1 != index
        });
        let gone = self.file.sheets.remove(index);
        let owner = self.file.workbook_part.clone();
        if let Some(id) = entry.and_then(|e| e.rel_id("id")) {
            self.file.package.remove_relationship(&owner, &id)?;
        }
        self.remove_with_children(&gone.part)?;
        self.drop_unused_caches()?;
        self.renumber(|old| match old.cmp(&index) {
            std::cmp::Ordering::Less => Some(old),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(old - 1),
        })?;
        self.rewrite_formulas(|_, formula| delete_sheet(formula, &name, &order), true)?;
        Ok(format!("Deleted sheet \"{name}\"."))
    }

    /// Removes a part and the parts that only it uses.
    pub fn remove_with_children(&mut self, part: &str) -> Result<(), String> {
        let links = self.file.package.relationships(part)?;
        self.file.package.remove(part);
        for link in links.into_iter().filter(|l| !l.external) {
            let is_used = self.is_used(&link.target)?;
            if !is_used && self.file.package.contains(&link.target) {
                self.remove_with_children(&link.target)?;
            }
        }
        Ok(())
    }

    pub fn is_used(&mut self, part: &str) -> Result<bool, String> {
        for name in self.file.package.part_names() {
            let Some((folder, file)) = name.rsplit_once("_rels/") else {
                continue;
            };
            let Some(file) = file.strip_suffix(".rels") else {
                continue;
            };
            let owner = format!("{folder}{file}");
            if self
                .file
                .package
                .relationships(&owner)?
                .iter()
                .any(|l| l.target == part)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn sheet_view(
        &mut self,
        sheet: usize,
        hidden: Option<bool>,
        tab_color: &Option<String>,
        gridlines: Option<bool>,
        active: Option<bool>,
    ) -> Result<String, String> {
        let name = self.sheet_name(sheet).to_owned();
        if let Some(hidden) = hidden {
            let is_visible = |s: &SheetFile| s.visibility == Visibility::Visible;
            let others = self
                .file
                .sheets
                .iter()
                .enumerate()
                .any(|(i, s)| i != sheet && is_visible(s));
            if hidden && !others {
                return Err("A workbook needs at least one visible sheet.".into());
            }
            if let Some(entry) = self.sheet_list()?.elements_mut().nth(sheet) {
                if hidden {
                    entry.set_attr("state", "hidden");
                } else {
                    entry.remove_attr("state");
                }
            }
            self.file.sheets[sheet].visibility = if hidden {
                Visibility::Hidden
            } else {
                Visibility::Visible
            };
        }
        if active == Some(true) || (hidden == Some(true) && self.active_sheet() == sheet) {
            let target = if active == Some(true) {
                sheet
            } else {
                let mut visible = self
                    .file
                    .sheets
                    .iter()
                    .map(|s| s.visibility == Visibility::Visible);
                visible.position(|v| v).unwrap_or(0)
            };
            self.set_active(target)?;
        }
        if let Some(color) = tab_color {
            let color = super::cells::read_color(color)?;
            let xml = self.xml_mut(sheet)?;
            let prefix = xml.prefix().to_owned();
            let properties = xml.doc.root.ensure_ordered("sheetPr", ORDER);
            properties.remove_all("tabColor");
            if let Change::Set(color) = color {
                let tab =
                    element(&prefix, "tabColor").with("rgb", format!("FF{}", &to_hex(color)[1..]));
                properties.insert_ordered(tab, &["tabColor", "outlinePr", "pageSetUpPr"]);
            }
        }
        if let Some(gridlines) = gridlines {
            let view = self.view_mut(sheet)?;
            if gridlines {
                view.remove_attr("showGridLines");
            } else {
                view.set_attr("showGridLines", "0");
            }
        }
        Ok(format!("Changed the view of sheet \"{name}\"."))
    }

    fn active_sheet(&self) -> usize {
        let view = self.file.workbook.root.path(&["bookViews", "workbookView"]);
        view.and_then(|v| v.index("activeTab")).unwrap_or(0)
    }

    fn set_active(&mut self, sheet: usize) -> Result<(), String> {
        self.workbook_changed = true;
        let views = self
            .file
            .workbook
            .root
            .ensure_ordered("bookViews", WORKBOOK_ORDER);
        views
            .ensure_ordered("workbookView", &["workbookView"])
            .set_attr("activeTab", &sheet.to_string());
        for i in 0..self.file.sheets.len() {
            let Some(xml) = &self.file.sheets[i].xml else {
                continue;
            };
            let selected = xml
                .doc
                .root
                .path(&["sheetViews", "sheetView"])
                .is_some_and(|v| v.flag("tabSelected", false));
            if selected != (i == sheet) {
                let view = self.view_mut(i)?;
                if i == sheet {
                    view.set_attr("tabSelected", "1");
                } else {
                    view.remove_attr("tabSelected");
                }
            }
        }
        Ok(())
    }

    pub fn view_mut(&mut self, sheet: usize) -> Result<&mut Element, String> {
        let xml = self.xml_mut(sheet)?;
        let views = xml.doc.root.ensure_ordered("sheetViews", ORDER);
        let view = views.ensure_ordered("sheetView", &["sheetView"]);
        if view.attr("workbookViewId").is_none() {
            view.set_attr("workbookViewId", "0");
        }
        Ok(view)
    }

    fn freeze(&mut self, sheet: usize, rows: u32, columns: u32) -> Result<String, String> {
        if rows >= MAX_ROWS || columns >= MAX_COLS {
            return Err("There are not that many rows or columns.".into());
        }
        let name = self.sheet_name(sheet).to_owned();
        let view = self.view_mut(sheet)?;
        let prefix = view.prefix().to_owned();
        view.remove_all("pane");
        // Selections name the pane they are in.
        view.remove_all("selection");
        if rows == 0 && columns == 0 {
            return Ok(format!("Unfroze the panes of sheet \"{name}\"."));
        }
        let active = match (rows, columns) {
            (0, _) => "topRight",
            (_, 0) => "bottomLeft",
            _ => "bottomRight",
        };
        let mut pane = element(&prefix, "pane");
        if columns > 0 {
            pane.set_attr("xSplit", &columns.to_string());
        }
        if rows > 0 {
            pane.set_attr("ySplit", &rows.to_string());
        }
        pane.set_attr("topLeftCell", &cell_name(rows, columns));
        pane.set_attr("activePane", active);
        pane.set_attr("state", "frozen");
        view.insert_ordered(pane, &["pane", "selection", "pivotSelection", "extLst"]);
        view.insert_ordered(
            element(&prefix, "selection").with("pane", active),
            &["pane", "selection", "pivotSelection", "extLst"],
        );
        Ok(format!(
            "Froze {rows} rows and {columns} columns of sheet \"{name}\"."
        ))
    }

    pub fn merges(&self, sheet: usize) -> Result<Vec<Area>, String> {
        let list = self.xml(sheet)?.doc.root.child("mergeCells");
        let areas = list.into_iter().flat_map(Element::elements);
        Ok(areas.filter_map(|m| Area::parse(&m.attr("ref")?)).collect())
    }

    pub fn add_merge(&mut self, sheet: usize, area: Area) -> Result<(), String> {
        let xml = self.xml_mut(sheet)?;
        let prefix = xml.prefix().to_owned();
        let list = xml.doc.root.ensure_ordered("mergeCells", ORDER);
        list.push(element(&prefix, "mergeCell").with("ref", area));
        let count = list.elements().count();
        list.set_attr("count", &count.to_string());
        self.merge_areas.remove(&sheet);
        Ok(())
    }

    fn merge(
        &mut self,
        range: &str,
        sheet: &Option<String>,
        across: bool,
    ) -> Result<String, String> {
        let (sheet, area) = self.place(range, sheet)?;
        if area.cells() < 2 {
            return Err("Merging needs at least two cells.".into());
        }
        self.limited(area)?;
        if self.tables_at(sheet, area)?.next().is_some() {
            return Err("Cells in a table cannot be merged.".into());
        }
        self.check_no_pivot(sheet, area)?;
        let existing = self.merges(sheet)?;
        if let Some(other) = existing
            .iter()
            .find(|m| m.intersect(area).is_some() && !area.covers(**m))
        {
            return Err(format!(
                "{area} overlaps the merged cells {other}. Unmerge them first."
            ));
        }
        self.remove_merges(sheet, area)?;
        let parts: Vec<Area> = if across {
            (area.top..=area.bottom)
                .map(|row| Area::new((row, area.left), (row, area.right)))
                .collect()
        } else {
            vec![area]
        };
        for part in parts {
            // Excel keeps only the first cell's content, so anything else would be out of sight.
            for (row, col) in self.stored_cells(sheet, part)? {
                let has_content = self
                    .xml(sheet)?
                    .cell(row, col)
                    .is_some_and(|c| !c.children.is_empty());
                if (row, col) != (part.top, part.left) && has_content {
                    return Err(format!(
                        "{} has content that merging would hide. Clear it or move it first.",
                        self.name_of(sheet, Area::cell(row, col))
                    ));
                }
            }
            if part.cells() > 1 {
                self.add_merge(sheet, part)?;
            }
        }
        Ok(format!("Merged {}.", self.name_of(sheet, area)))
    }

    pub fn remove_merges(&mut self, sheet: usize, area: Area) -> Result<usize, String> {
        let before = self.merges(sheet)?.len();
        if before == 0 {
            return Ok(0);
        }
        self.merge_areas.remove(&sheet);
        let root = &mut self.xml_mut(sheet)?.doc.root;
        let Some(list) = root.child_mut("mergeCells") else {
            return Ok(0);
        };
        list.retain_elements(|m| {
            let own = m.attr("ref").and_then(|r| Area::parse(&r));
            own.is_none_or(|a| a.intersect(area).is_none())
        });
        let count = list.elements().count();
        list.set_attr("count", &count.to_string());
        if count == 0 {
            root.remove_all("mergeCells");
        }
        Ok(before - count)
    }

    fn unmerge(&mut self, range: &str, sheet: &Option<String>) -> Result<String, String> {
        let (sheet, area) = self.place(range, sheet)?;
        match self.remove_merges(sheet, area)? {
            0 => Err(format!(
                "{} has no merged cells.",
                self.name_of(sheet, area)
            )),
            count => Ok(format!(
                "Unmerged {count} areas in {}.",
                self.name_of(sheet, area)
            )),
        }
    }

    pub fn default_width(&self, sheet: usize) -> Result<f64, String> {
        let format = self.xml(sheet)?.doc.root.child("sheetFormatPr");
        Ok(format
            .and_then(|f| f.number("defaultColWidth"))
            .unwrap_or(DEFAULT_COLUMN_CHARS))
    }

    /// Makes sure that the columns have entries of their own, and returns them as spans.
    pub fn split_columns(
        &mut self,
        sheet: usize,
        first: u32,
        last: u32,
    ) -> Result<Vec<(u32, u32)>, String> {
        let xml = self.xml_mut(sheet)?;
        let prefix = xml.prefix().to_owned();
        let cols = xml.doc.root.ensure_ordered("cols", ORDER);
        let (first, last) = (first as usize + 1, last as usize + 1);
        let mut entries: Vec<Element> = Vec::new();
        let mut spans = Vec::new();
        let mut next = first;
        let mut old: Vec<Element> = cols.elements().cloned().collect();
        old.sort_by_key(|c| c.index("min"));
        let mut add = |entries: &mut Vec<Element>, mut e: Element, min: usize, max: usize| {
            e.set_attr("min", &min.to_string());
            e.set_attr("max", &max.to_string());
            if min >= first && max <= last {
                spans.push((min as u32 - 1, max as u32 - 1));
            }
            entries.push(e);
        };
        for e in old {
            let (Some(min), Some(max)) = (e.index("min"), e.index("max")) else {
                continue;
            };
            if max < first || min > last {
                if min > last && next <= last {
                    add(&mut entries, element(&prefix, "col"), next, last);
                    next = last + 1;
                }
                entries.push(e);
                continue;
            }
            if min < first {
                add(&mut entries, e.clone(), min, first - 1);
            }
            let start = min.max(first);
            if next < start {
                add(&mut entries, element(&prefix, "col"), next, start - 1);
            }
            let end = max.min(last);
            add(&mut entries, e.clone(), start, end);
            next = end + 1;
            if max > last {
                add(&mut entries, e, last + 1, max);
            }
        }
        if next <= last {
            add(&mut entries, element(&prefix, "col"), next, last);
        }
        cols.children.clear();
        entries.into_iter().for_each(|e| cols.push(e));
        Ok(spans)
    }

    /// The entry that starts at a column, after `split_columns` made one.
    pub fn column_mut(&mut self, sheet: usize, first: u32) -> Result<&mut Element, String> {
        let number = first as usize + 1;
        let cols = self.xml_mut(sheet)?.doc.root.child_mut("cols");
        let mut entries = cols.into_iter().flat_map(Element::elements_mut);
        entries
            .find(|c| c.index("min") == Some(number))
            .ok_or_else(|| format!("Column {} has no entry.", col_name(first)))
    }

    fn size_columns(
        &mut self,
        columns: &str,
        sheet: &Option<String>,
        width: &Option<Size>,
        hidden: Option<bool>,
    ) -> Result<String, String> {
        let columns = if columns.contains(':') || columns.ends_with(|c: char| c.is_ascii_digit()) {
            columns.to_owned()
        } else {
            // A single letter stands for the whole column.
            let letters = columns.rsplit('!').next().unwrap_or(columns);
            format!("{columns}:{letters}")
        };
        let (sheet, area) = self.place(&columns, sheet)?;
        let auto = match width {
            None if hidden.is_none() => return Err("Give \"width\" or \"hidden\".".into()),
            None => false,
            Some(Size::Word(word)) if word == "auto" => true,
            Some(Size::Word(word)) if word == "default" => false,
            Some(Size::Number(n)) if (0.0..=255.0).contains(n) => false,
            Some(_) => {
                return Err(
                    "\"width\" is a number of characters up to 255, \"auto\", or \"default\"."
                        .into(),
                );
            }
        };
        if auto {
            self.fit.push((sheet, area));
        }
        let default = self.default_width(sheet)?;
        for (first, _) in self.split_columns(sheet, area.left, area.right)? {
            let e = self.column_mut(sheet, first)?;
            if let Some(Size::Number(n)) = width {
                e.set_attr("width", &n.to_string());
                e.set_attr("customWidth", "1");
            }
            if width
                .as_ref()
                .is_some_and(|w| matches!(w, Size::Word(w) if w == "default"))
            {
                e.remove_attr("width");
                e.remove_attr("customWidth");
            }
            if e.attr("width").is_none() {
                e.set_attr("width", &default.to_string());
            }
            match hidden {
                Some(true) => e.set_attr("hidden", "1"),
                Some(false) => e.remove_attr("hidden"),
                None => {}
            }
        }
        Ok(format!("Changed columns {}.", self.name_of(sheet, area)))
    }

    fn size_rows(
        &mut self,
        rows: &str,
        sheet: &Option<String>,
        height: &Option<Size>,
        hidden: Option<bool>,
    ) -> Result<String, String> {
        let rows = if rows.contains(':') || rows.ends_with(|c: char| c.is_ascii_alphabetic()) {
            rows.to_owned()
        } else {
            let number = rows.rsplit('!').next().unwrap_or(rows);
            format!("{rows}:{number}")
        };
        let (sheet, area) = self.place(&rows, sheet)?;
        match height {
            None if hidden.is_none() => return Err("Give \"height\" or \"hidden\".".into()),
            Some(Size::Word(word)) if word != "auto" => {
                return Err("\"height\" is a number of points up to 409, or \"auto\".".into());
            }
            Some(Size::Number(n)) if !(0.0..=409.0).contains(n) => {
                return Err("\"height\" is a number of points up to 409, or \"auto\".".into());
            }
            _ => {}
        }
        self.limited(Area::new((area.top, 0), (area.bottom, 0)))?;
        for row in area.top..=area.bottom {
            let e = &mut self.xml_mut(sheet)?.row_mut(row).element;
            match height {
                Some(Size::Number(n)) => {
                    e.set_attr("ht", &n.to_string());
                    e.set_attr("customHeight", "1");
                }
                // Without a height, the row follows its content.
                Some(_) => {
                    e.remove_attr("ht");
                    e.remove_attr("customHeight");
                }
                None => {}
            }
            match hidden {
                Some(true) => e.set_attr("hidden", "1"),
                Some(false) => e.remove_attr("hidden"),
                None => {}
            }
        }
        let area = Area {
            left: 0,
            right: MAX_COLS - 1,
            ..area
        };
        if hidden.is_some() {
            // Totals can leave out hidden rows.
            self.touch(sheet, area);
        }
        Ok(format!("Changed rows {}.", self.name_of(sheet, area)))
    }

    /// Changes the formulas of the whole workbook: in cells, names, rules, and charts. `change` gets
    /// the sheet a formula is on, if any. Cells whose formula changed are calculated again when
    /// `affects_values` is set.
    pub fn rewrite_formulas(
        &mut self,
        change: impl Fn(Option<usize>, &str) -> String + Sync,
        affects_values: bool,
    ) -> Result<(), String> {
        for sheet in 0..self.file.sheets.len() {
            if self.file.sheets[sheet].xml.is_none() {
                continue;
            }
            self.rewrite_cells(
                sheet,
                |formula| change(Some(sheet), formula),
                affects_values,
            )?;
            self.rewrite_rules(sheet, |formula| change(Some(sheet), formula))?;
            for table in self.tables(sheet)? {
                const NAMES: &[&str] = &["calculatedColumnFormula", "totalsRowFormula"];
                let mut doc = self.document(&table.part)?;
                if change_elements(&mut doc.root, NAMES, &|f| change(Some(sheet), f)) {
                    self.file.package.set(&table.part, doc.to_xml());
                }
            }
            self.rewrite_text_links(sheet, |formula| change(Some(sheet), formula))?;
        }
        let names = self.file.workbook.root.child_mut("definedNames");
        for name in names.into_iter().flat_map(Element::elements_mut) {
            let old = name.text();
            let new = change(None, &old);
            if new != old {
                name.set_text(&new);
                self.workbook_changed = true;
            }
        }
        for part in self.file.package.part_names() {
            let is_chart =
                part.contains("/charts/") && part.ends_with(".xml") && !part.contains("_rels");
            if !is_chart {
                continue;
            }
            let mut doc = self.document(&part)?;
            if change_elements(&mut doc.root, &["f"], &|f| change(None, f)) {
                self.file.package.set(&part, doc.to_xml());
            }
        }
        Ok(())
    }

    pub fn rewrite_cells(
        &mut self,
        sheet: usize,
        change: impl Fn(&str) -> String + Sync,
        affects_values: bool,
    ) -> Result<(), String> {
        // A group can only stay together when nothing in it changes.
        let xml = self.xml(sheet)?;
        let mut masters = std::collections::HashMap::new();
        let mut split = std::collections::HashSet::new();
        for (row, col) in xml.marked_formula_cells() {
            let Some(e) = xml.cell(row, col) else {
                continue;
            };
            let Some(f) = e.child("f") else { continue };
            if f.attr("t").as_deref() != Some("shared") {
                continue;
            }
            let id = f.attr("si").unwrap_or_default();
            let text = f.text();
            if !text.trim().is_empty() {
                masters.insert(id.clone(), text);
            }
            // The first formula names the same sheets as all the others.
            if masters.get(&id).is_some_and(|text| change(text) != *text) {
                split.insert(id);
            }
        }
        if !split.is_empty() {
            self.expand_shared(sheet, |id| id.is_some_and(|id| split.contains(id)))?;
        }
        if self.file.sheets[sheet].xml.is_none() {
            return Ok(());
        }
        let was_dirty = self.dirty_sheets.contains(&sheet);
        let changed = self.xml_mut(sheet)?.change_formulas(|f| Some(change(f)));
        if changed.is_empty() && !was_dirty {
            self.dirty_sheets.remove(&sheet);
        }
        if affects_values {
            for (row, col) in changed {
                self.touch(sheet, Area::cell(row, col));
            }
        }
        Ok(())
    }

    pub fn rewrite_rules(
        &mut self,
        sheet: usize,
        change: impl Fn(&str) -> String,
    ) -> Result<(), String> {
        const NAMES: &[&str] = &["formula", "formula1", "formula2", "f"];
        let mut root = self.xml(sheet)?.doc.root.clone();
        if change_elements(&mut root, NAMES, &change) {
            self.xml_mut(sheet)?.doc.root = root;
        }
        Ok(())
    }

    /// Text boxes and shapes can show what a cell has.
    fn rewrite_text_links(
        &mut self,
        sheet: usize,
        change: impl Fn(&str) -> String,
    ) -> Result<(), String> {
        let owner = self.file.sheets[sheet].part.clone();
        for link in self.file.package.relationships(&owner)? {
            if link.kind != "drawing" || link.external || !self.file.package.contains(&link.target)
            {
                continue;
            }
            let mut doc = self.document(&link.target)?;
            let mut changed = false;
            doc.root.walk_mut(&mut |e| {
                let Some(old) = e.attr("textlink").filter(|t| !t.is_empty()) else {
                    return;
                };
                let new = change(&old);
                if new != old {
                    e.set_attr("textlink", &new);
                    changed = true;
                }
            });
            if changed {
                self.file.package.set(&link.target, doc.to_xml());
            }
        }
        Ok(())
    }

    /// Changes where pivot tables read their data from `sheet`.
    pub fn rewrite_pivots(
        &mut self,
        sheet: &str,
        change: impl Fn(&mut Element),
    ) -> Result<(), String> {
        for part in self.file.package.part_names() {
            if !part.contains("pivotCacheDefinition") || !part.ends_with(".xml") {
                continue;
            }
            let mut doc = self.document(&part)?;
            let mut changed = false;
            if let Some(source) = doc.root.child_mut("cacheSource") {
                source.walk_mut(&mut |place| {
                    if matches!(place.local(), "worksheetSource" | "rangeSet")
                        && place.attr("sheet").is_some_and(|s| same_name(&s, sheet))
                        // With a link it is a sheet of another workbook.
                        && place.rel_id("id").is_none()
                    {
                        change(place);
                        changed = true;
                    }
                });
            }
            if changed {
                self.file.package.set(&part, doc.to_xml());
            }
        }
        Ok(())
    }

    pub fn quoted_name(&self, sheet: usize) -> String {
        quote_sheet(self.sheet_name(sheet))
    }
}

/// Changes the text of elements with one of the names, and says whether any changed.
pub fn change_elements(
    root: &mut Element,
    names: &[&str],
    change: &impl Fn(&str) -> String,
) -> bool {
    let mut changed = false;
    root.walk_mut(&mut |e| {
        if names.contains(&e.local()) && e.elements().next().is_none() {
            let old = e.text();
            let new = change(&old);
            if new != old {
                e.set_text(&new);
                changed = true;
            }
        }
    });
    changed
}
