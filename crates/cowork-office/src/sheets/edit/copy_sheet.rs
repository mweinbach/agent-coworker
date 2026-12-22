//! A copy of a whole sheet, with its tables, drawings, notes, and settings.

use std::collections::HashMap;

use super::Editor;
use super::sheets::change_elements;
use crate::sheets::formula::rewrite::{rename_sheet, rename_table};
use crate::sheets::formula::token::same_name;
use crate::sheets::sheet_xml::SheetXml;
use crate::sheets::xlsx::MAX_CELLS;
use crate::sheets::xml::Element;

/// Parts that every sheet needs for itself. Others, such as pictures, are used by both.
const OWN: [&str; 14] = [
    "drawing",
    "chart",
    "chartEx",
    "chartStyle",
    "chartColorStyle",
    "themeOverride",
    "chartUserShapes",
    "comments",
    "threadedComment",
    "vmlDrawing",
    "table",
    "pivotTable",
    "ctrlProp",
    "namedSheetView",
];
/// How far parts may lead to other parts.
const MAX_DEPTH: usize = 8;
const MAX_PARTS: usize = 10_000;

/// The numbers that Excel gives to parts for its own use belong to the original.
fn drop_marks(root: &mut Element) {
    root.walk_mut(&mut |e| {
        let own: Vec<String> = e.attrs().map(|(name, _)| name.to_owned()).collect();
        for name in own.iter().filter(|n| n.ends_with(":uid")) {
            e.remove_attr(name);
        }
    });
}

impl Editor<'_> {
    pub fn copy_sheet(
        &mut self,
        sheet: &str,
        name: Option<&str>,
        position: Option<usize>,
    ) -> Result<String, String> {
        self.sync_tables()?;
        let source = self.find_sheet(sheet)?;
        let old_name = self.sheet_name(source).to_owned();
        let name = match name {
            Some(name) => name.to_owned(),
            None => self.copy_name(&old_name),
        };
        self.check_new_name(&name, None)?;
        self.check_no_slicers(source)?;
        let old_part = self.file.sheets[source].part.clone();
        let links = self.file.package.relationships(&old_part)?;
        if links
            .iter()
            .any(|l| matches!(l.kind.as_str(), "slicer" | "timeline"))
        {
            return Err(format!(
                "Sheet \"{old_name}\" has slicers or timelines, so it can only be copied in Excel."
            ));
        }
        let cells: usize = self
            .file
            .sheets
            .iter()
            .filter_map(|s| s.xml.as_ref())
            .map(SheetXml::cell_count)
            .sum();
        let mut xml = self.xml(source)?.clone();
        if cells + xml.cell_count() > MAX_CELLS {
            return Err("The workbook would have too many cells.".into());
        }
        let root = &mut xml.doc.root;
        drop_marks(root);
        if let Some(properties) = root.child_mut("sheetPr") {
            properties.remove_attr("codeName");
        }
        if let Some(views) = root.child_mut("sheetViews") {
            for view in views.elements_mut() {
                view.remove_attr("tabSelected");
            }
        }
        let part = self.file.package.free_name("xl/worksheets/sheet", "xml");
        let last = self.enter_sheet(&name, &part, xml)?;
        let mut copied = HashMap::new();
        self.copy_parts(&old_part, &part, &mut copied, 0)?;
        self.copy_talks(&copied)?;
        let renamed = self.rename_copies(&copied)?;
        // Charts show the cells of their own sheet, and so do names that belong to it.
        for part in copied.values() {
            if part.contains("/charts/") && part.ends_with(".xml") {
                let mut doc = self.document(part)?;
                let change = |f: &str| rename_sheet(f, &old_name, Some(&name));
                if change_elements(&mut doc.root, &["f"], &change) {
                    self.file.package.set(part, doc.to_xml());
                }
            }
        }
        if !renamed.is_empty() {
            let change = |f: &str| {
                let start = f.to_owned();
                renamed
                    .iter()
                    .fold(start, |f, (old, new)| rename_table(&f, old, new))
            };
            self.rewrite_cells(last, change, false)?;
            self.rewrite_rules(last, change)?;
        }
        self.copy_names(source, last, &old_name, &name);
        self.forget();
        if let Some(used) = self.used_area(last)? {
            self.touch(last, used);
        }
        if let Some(position) = position {
            self.reorder(last, position)?;
        }
        Ok(format!("Copied sheet \"{old_name}\" as \"{name}\"."))
    }

    /// A name such as `Budget (2)`, as Excel gives it.
    fn copy_name(&self, old: &str) -> String {
        let taken = |name: &str| self.file.sheets.iter().any(|s| same_name(&s.name, name));
        let names = (2..).map(|n| {
            let end = format!(" ({n})");
            let mut name = String::new();
            for c in old.chars() {
                if name.encode_utf16().count() + c.len_utf16() + end.len() > 31 {
                    break;
                }
                name.push(c);
            }
            name + &end
        });
        names.into_iter().find(|n| !taken(n)).unwrap_or_default()
    }

    /// Copies the parts that belong to one part and connects them to its copy in the same way.
    fn copy_parts(
        &mut self,
        from: &str,
        to: &str,
        copied: &mut HashMap<String, String>,
        depth: usize,
    ) -> Result<(), String> {
        if depth > MAX_DEPTH || copied.len() > MAX_PARTS {
            return Err("The sheet has too many parts to copy.".into());
        }
        let links = self.file.package.relationships(from)?;
        let mut new = HashMap::new();
        for link in links.into_iter().filter(|l| !l.external) {
            if !OWN.contains(&link.kind.as_str()) || !self.file.package.contains(&link.target) {
                continue;
            }
            if let Some(known) = copied.get(&link.target) {
                new.insert(link.id, known.clone());
                continue;
            }
            let package = &mut self.file.package;
            let Some(bytes) = package.bytes(&link.target)? else {
                continue;
            };
            let (stem, extension) = link
                .target
                .rsplit_once('.')
                .unwrap_or((&link.target, "xml"));
            let stem = stem.trim_end_matches(|c: char| c.is_ascii_digit());
            let part = package.free_name(stem, extension);
            match package.content_type(&link.target)? {
                Some(kind) => package.add_part(&part, &kind, bytes)?,
                None => package.set(&part, bytes),
            }
            copied.insert(link.target.clone(), part.clone());
            self.copy_parts(&link.target, &part, copied, depth + 1)?;
            new.insert(link.id, part);
        }
        self.file.package.copy_relationships(from, to, &new)
    }

    /// Gives the comments of the copy numbers of their own. Their notes name them too.
    fn copy_talks(&mut self, copied: &HashMap<String, String>) -> Result<(), String> {
        let mut numbers: HashMap<String, String> = HashMap::new();
        for part in copied.values().filter(|p| p.contains("/threadedComments/")) {
            let mut doc = self.document(part)?;
            doc.root.walk_mut(&mut |e| {
                for name in ["id", "parentId"] {
                    let Some(old) = e.attr(name) else { continue };
                    let new = numbers.entry(old).or_insert_with(|| {
                        let new = uuid::Uuid::new_v4().to_string();
                        format!("{{{}}}", new.to_uppercase())
                    });
                    e.set_attr(name, new);
                }
            });
            self.file.package.set(part, doc.to_xml());
        }
        if numbers.is_empty() {
            return Ok(());
        }
        for part in copied.values() {
            let is_text = part.contains("comments") && !part.contains("/threadedComments/");
            if !is_text || !part.ends_with(".xml") {
                continue;
            }
            let mut doc = self.document(part)?;
            drop_marks(&mut doc.root);
            let authors = doc.root.child_mut("authors").into_iter();
            for author in authors.flat_map(Element::elements_mut) {
                let old = author.text();
                let new = old.strip_prefix("tc=").and_then(|id| numbers.get(id));
                if let Some(new) = new {
                    author.set_text(&format!("tc={new}"));
                }
            }
            self.file.package.set(part, doc.to_xml());
        }
        Ok(())
    }

    /// Gives copied tables names and numbers of their own, and returns the old and new names.
    fn rename_copies(
        &mut self,
        copied: &HashMap<String, String>,
    ) -> Result<Vec<(String, String)>, String> {
        let mut taken: Vec<String> = Vec::new();
        let mut last = 0;
        let is_table = |part: &str| part.contains("/tables/") && part.ends_with(".xml");
        for part in self.file.package.part_names() {
            if is_table(&part) {
                let root = self.document(&part)?.root;
                taken.extend(root.attr("displayName"));
                last = last.max(root.index("id").unwrap_or(0));
            }
        }
        let names = self.file.workbook.root.child("definedNames").into_iter();
        taken.extend(
            names
                .flat_map(Element::elements)
                .filter_map(|n| n.attr("name")),
        );
        let mut parts: Vec<&String> = copied.values().filter(|p| is_table(p)).collect();
        parts.sort();
        let mut renamed = Vec::new();
        for part in parts {
            let mut doc = self.document(part)?;
            let old = doc.root.attr("displayName").unwrap_or_default();
            let stem = old.trim_end_matches(|c: char| c.is_ascii_digit());
            let mut names = (1..).map(|n| format!("{stem}{n}"));
            let new = names.find(|n| !taken.iter().any(|t| same_name(t, n)));
            let new = new.unwrap_or_default();
            last += 1;
            drop_marks(&mut doc.root);
            doc.root.set_attr("id", &last.to_string());
            doc.root.set_attr("name", &new);
            doc.root.set_attr("displayName", &new);
            taken.push(new.clone());
            renamed.push((old, new));
            self.file.package.set(part, doc.to_xml());
        }
        for part in copied.values().filter(|p| is_table(p)) {
            const NAMES: &[&str] = &["calculatedColumnFormula", "totalsRowFormula"];
            self.shift_document(part, |root| {
                for (old, new) in &renamed {
                    change_elements(root, NAMES, &|f: &str| rename_table(f, old, new));
                }
            })?;
        }
        Ok(renamed)
    }

    /// Copies the names that belong to a sheet, such as its print area.
    fn copy_names(&mut self, source: usize, target: usize, old: &str, new: &str) {
        let Some(list) = self.file.workbook.root.child_mut("definedNames") else {
            return;
        };
        let own: Vec<Element> = list
            .elements()
            .filter(|n| n.index("localSheetId") == Some(source))
            .cloned()
            .collect();
        for mut name in own {
            name.set_attr("localSheetId", &target.to_string());
            let text = rename_sheet(&name.text(), old, Some(new));
            name.set_text(&text);
            list.push(name);
        }
        self.workbook_changed = true;
    }
}
