//! Makes content of another document fit in this one: styles, lists, and the parts it needs.

use std::collections::{HashMap, HashSet};

use crate::docs::document::Docx;
use crate::docs::styles::StyleKind;
use crate::docs::xml::{NodeId, Xml};

use super::Editor;

/// What has been brought over so far: old and new ids.
#[derive(Default)]
struct Brought {
    styles: HashMap<String, Option<String>>,
    /// New ids of styles that this document did not have.
    new_styles: HashSet<String>,
    lists: HashMap<String, Option<String>>,
    definitions: HashMap<String, String>,
    /// New elements whose own references are still to be changed.
    queue: Vec<(String, NodeId)>,
    /// Styles that list levels name.
    level_styles: Vec<NodeId>,
}

fn number(xml: &Xml, node: NodeId, attr: &str) -> Option<i64> {
    xml.attr(node, attr)?.parse().ok()
}

/// The number after the highest one that elements with this tag have.
fn next_number(xml: &Xml, tag: &str, attr: &str) -> i64 {
    let all = xml.all(xml.root(), tag);
    all.filter_map(|n| number(xml, n, attr))
        .max()
        .map_or(1, |n| n.max(0) + 1)
}

impl Editor {
    /// Changes the styles and lists that new elements name to ones of this document. A style with
    /// the same name is the same style. Others are brought over with what they are based on.
    pub(super) fn adopt(
        &mut self,
        part: &str,
        nodes: &[NodeId],
        from: &Docx,
    ) -> Result<(), String> {
        let mut brought = Brought {
            queue: nodes.iter().map(|n| (part.to_owned(), *n)).collect(),
            ..Brought::default()
        };
        self.detach_ties(part, nodes);
        while let Some((part, node)) = brought.queue.pop() {
            for node in self.docx.xml(&part).descendants(node) {
                let xml = self.docx.xml(&part);
                let is_level = xml.parent(node).is_some_and(|p| xml.is(p, "lvl"));
                let kind = match xml.tag(node) {
                    "pStyle" if is_level => {
                        brought.level_styles.push(node);
                        continue;
                    }
                    "pStyle" | "next" => StyleKind::Paragraph,
                    "rStyle" => StyleKind::Character,
                    "tblStyle" => StyleKind::Table,
                    "basedOn" | "link" => {
                        let style = xml.parent(node);
                        let own = style.and_then(|s| xml.attr(s, "type")?.into_owned().into());
                        match (own.as_deref(), xml.is(node, "link")) {
                            (Some("character"), true) => StyleKind::Paragraph,
                            (_, true) => StyleKind::Character,
                            (Some("character"), _) => StyleKind::Character,
                            (Some("table"), _) => StyleKind::Table,
                            (Some("numbering"), _) => StyleKind::List,
                            _ => StyleKind::Paragraph,
                        }
                    }
                    "numId" => {
                        let id = xml.attr(node, "val").unwrap_or_default().into_owned();
                        if id != "0" {
                            let new = self.adopt_list(&id, from, &mut brought)?;
                            self.point(&part, node, new.as_deref());
                        }
                        continue;
                    }
                    _ => continue,
                };
                let id = xml.attr(node, "val").unwrap_or_default().into_owned();
                // The style that follows is of use, but not worth a style of its own.
                let is_optional = xml.is(node, "next");
                let new = self.adopt_style(&id, kind, is_optional, from, &mut brought)?;
                self.point(&part, node, new.as_deref());
            }
        }
        if let Some(part) = self.docx.related("numbering") {
            for node in std::mem::take(&mut brought.level_styles) {
                let xml = self.docx.xml(&part);
                let id = xml.attr(node, "val").unwrap_or_default().into_owned();
                let new = brought.styles.get(&id).cloned().flatten();
                let new = new.filter(|id| brought.new_styles.contains(id));
                self.point(&part, node, new.as_deref());
            }
        }
        self.docx.refresh_formats();
        Ok(())
    }

    /// Sets what an element names, or removes it when that isn't there.
    fn point(&mut self, part: &str, node: NodeId, new: Option<&str>) {
        let xml = self.docx.xml_mut(part);
        match new {
            Some(new) => xml.set_attr(node, "w:val", new),
            None => xml.detach(node),
        }
    }

    /// Takes away what only means something in the document the elements are from, and gives
    /// bookmarks numbers that are free here.
    fn detach_ties(&mut self, part: &str, nodes: &[NodeId]) {
        let parts = self.docx.parts.values();
        let highest = parts.map(|p| {
            let xml = &p.xml;
            let marks = xml.descendants(xml.root()).into_iter();
            let marks = marks.filter(|n| xml.is(*n, "bookmarkStart"));
            marks
                .filter_map(|n| number(xml, n, "id"))
                .max()
                .unwrap_or(0)
        });
        let mut next = highest.max().unwrap_or(0).max(0) + 1;
        let mut ids: HashMap<String, String> = HashMap::new();
        for node in nodes {
            let xml = self.docx.xml_mut(part);
            for node in xml.descendants(*node) {
                match xml.tag(node) {
                    "sectPr" | "dataBinding" => xml.detach(node),
                    "bookmarkStart" | "bookmarkEnd" => {
                        let old = xml.attr(node, "id").unwrap_or_default().into_owned();
                        let new = ids.entry(old).or_insert_with(|| {
                            next += 1;
                            (next - 1).to_string()
                        });
                        xml.set_attr(node, "w:id", new);
                    }
                    _ => {}
                }
            }
        }
    }

    fn adopt_style(
        &mut self,
        id: &str,
        kind: StyleKind,
        is_optional: bool,
        from: &Docx,
        brought: &mut Brought,
    ) -> Result<Option<String>, String> {
        if let Some(new) = brought.styles.get(id) {
            return Ok(new.clone());
        }
        let Some(style) = from.formats.styles.get(id) else {
            return Ok(None);
        };
        let styles = &self.docx.formats.styles;
        let here = styles
            .list
            .iter()
            .find(|s| s.kind == style.kind && s.name.eq_ignore_ascii_case(&style.name))
            .or_else(|| styles.find(&style.name, style.kind));
        if let Some(here) = here {
            let new = Some(here.id.clone());
            brought.styles.insert(id.to_owned(), new.clone());
            return Ok(new);
        }
        if is_optional || style.kind != kind {
            return Ok(None);
        }
        let source = from.related("styles").map(|part| from.xml(&part));
        let found = source.and_then(|xml| {
            let mut all = xml.all(xml.root(), "style");
            let node = all.find(|n| xml.attr(*n, "styleId").as_deref() == Some(id))?;
            Some((xml, node))
        });
        let Some((source, node)) = found else {
            return Ok(None);
        };
        let is_free =
            |id: &String| styles.get(id).is_none() && !brought.new_styles.contains(id.as_str());
        let new = std::iter::once(id.to_owned())
            .chain((2..).map(|n| format!("{id}{n}")))
            .find(is_free)
            .unwrap_or_default();
        let part = self.styles_part()?;
        let xml = self.docx.xml_mut(&part);
        let copy = xml.import(source, node)?;
        xml.set_attr(copy, "w:styleId", &new);
        xml.remove_attr(copy, "default");
        let root = xml.root();
        xml.append(root, copy);
        brought.styles.insert(id.to_owned(), Some(new.clone()));
        brought.new_styles.insert(new.clone());
        brought.queue.push((part, copy));
        Ok(Some(new))
    }

    fn adopt_list(
        &mut self,
        id: &str,
        from: &Docx,
        brought: &mut Brought,
    ) -> Result<Option<String>, String> {
        if let Some(new) = brought.lists.get(id) {
            return Ok(new.clone());
        }
        brought.lists.insert(id.to_owned(), None);
        let Some(source) = from.related("numbering").map(|part| from.xml(&part)) else {
            return Ok(None);
        };
        let root = source.root();
        let with = |tag: &str, attr: &str, value: &str| {
            let mut all = source.all(root, tag);
            all.find(|n| source.attr(*n, attr).as_deref() == Some(value))
        };
        let Some(list) = with("num", "numId", id) else {
            return Ok(None);
        };
        let definition = source.val(list, "abstractNumId").unwrap_or_default();
        let Some(mut node) = with("abstractNum", "abstractNumId", &definition) else {
            return Ok(None);
        };
        // A list style keeps its levels in a definition of its own.
        if let Some(style) = source.val(node, "numStyleLink") {
            let mut all = source.all(root, "abstractNum");
            if let Some(real) =
                all.find(|n| source.val(*n, "styleLink").as_deref() == Some(&*style))
            {
                node = real;
            }
        }
        let part = self.numbering_part()?;
        let definition_id = match brought.definitions.get(&*definition) {
            Some(id) => id.clone(),
            None => {
                let xml = self.docx.xml_mut(&part);
                let new = next_number(xml, "abstractNum", "abstractNumId").to_string();
                let copy = xml.import(source, node)?;
                xml.set_attr(copy, "w:abstractNumId", &new);
                for tag in ["nsid", "tmpl", "styleLink", "numStyleLink"] {
                    xml.remove_all(copy, tag);
                }
                for level in xml.all(copy, "lvl").collect::<Vec<_>>() {
                    xml.remove_all(level, "lvlPicBulletId");
                }
                self.put_definition(&part, copy);
                brought.queue.push((part.clone(), copy));
                brought
                    .definitions
                    .insert(definition.clone().into_owned(), new.clone());
                new
            }
        };
        let xml = self.docx.xml_mut(&part);
        let new = next_number(xml, "num", "numId").to_string();
        let copy = xml.import(source, list)?;
        xml.set_attr(copy, "w:numId", &new);
        if let Some(link) = xml.child(copy, "abstractNumId") {
            xml.set_attr(link, "w:val", &definition_id);
        }
        self.put_list(&part, copy);
        brought.queue.push((part, copy));
        brought.lists.insert(id.to_owned(), Some(new.clone()));
        Ok(Some(new))
    }

    /// Copies a part of another document that a drawing or object needs.
    pub(super) fn bring_part(
        &mut self,
        from: &Docx,
        kind: &str,
        name: &str,
    ) -> Result<String, String> {
        match kind {
            "image" => {
                let bytes = from.package.read(name)?;
                let package = &mut self.docx.package;
                package
                    .add_image(&bytes)
                    .or_else(|_| package.import(&from.package, name))
            }
            "chart" | "oleObject" | "package" | "diagramData" | "diagramLayout"
            | "diagramQuickStyle" | "diagramColors" => {
                self.docx.package.import(&from.package, name)
            }
            _ => Err(
                "What you copied has an object that can only be pasted in its own document.".into(),
            ),
        }
    }
}
