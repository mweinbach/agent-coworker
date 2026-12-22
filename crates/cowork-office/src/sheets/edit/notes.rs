//! Notes and comments that go to another sheet together with their cells.
//!
//! A note is in two or three places: its text, the box that shows it, and for comments also the
//! conversation.

use std::collections::{HashMap, HashSet};

use super::Editor;
use super::relocate::{Cut, Fit};
use super::structure::move_notes;
use crate::sheets::model::{Area, cell_name};
use crate::sheets::sheet_xml::ORDER;
use crate::sheets::xml::{Document, Element};

/// Excel numbers the boxes of a sheet from its block on, and each block has this many.
const BLOCK: usize = 1024;
const THREADS: &str = "http://schemas.microsoft.com/office/2017/10/relationships/threadedComment";

/// What the part with the texts consists of.
const TEXT_PARTS: &[&str] = &["authors", "commentList"];

/// One of the parts of a sheet that hold notes.
struct Kind {
    /// The last word of the relationship.
    name: &'static str,
    /// The whole relationship when it is not one of the usual ones.
    link: &'static str,
    stem: &'static str,
    extension: &'static str,
    content_type: &'static str,
}

const TEXTS: Kind = Kind {
    name: "comments",
    link: "comments",
    stem: "xl/comments",
    extension: "xml",
    content_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.comments+xml",
};
const TALKS: Kind = Kind {
    name: "threadedComment",
    link: THREADS,
    stem: "xl/threadedComments/threadedComment",
    extension: "xml",
    content_type: "application/vnd.ms-excel.threadedcomments+xml",
};
const BOXES: Kind = Kind {
    name: "vmlDrawing",
    link: "vmlDrawing",
    stem: "xl/drawings/vmlDrawing",
    extension: "vml",
    content_type: "application/vnd.openxmlformats-officedocument.vmlDrawing",
};

fn place_of(item: &Element) -> Option<Area> {
    Area::parse(&item.attr("ref")?)
}

/// The cell that a box belongs to.
fn cell_of(shape: &Element) -> Option<(u32, u32)> {
    let data = shape.child("ClientData")?;
    let read = |name: &str| data.child(name)?.text().trim().parse().ok();
    Some((read("Row")?, read("Column")?))
}

/// Takes the entries out that `is_going` says yes to.
fn take(list: &mut Element, is_going: impl Fn(&Element) -> bool) -> Vec<Element> {
    let going = list.elements().filter(|e| is_going(e)).cloned().collect();
    list.retain_elements(|e| !is_going(e));
    going
}

/// The block of numbers that the boxes of a sheet have.
fn block_of(root: &Element) -> Option<usize> {
    let map = root.path(&["shapelayout", "idmap"])?;
    map.attr("data")?.split(',').next()?.trim().parse().ok()
}

impl Editor<'_> {
    /// The part of a sheet that holds notes of one kind.
    fn notes_part(&mut self, sheet: usize, kind: &Kind) -> Result<Option<String>, String> {
        let owner = self.file.sheets[sheet].part.clone();
        let links = self.file.package.relationships(&owner)?;
        let mut links: Vec<_> = links
            .into_iter()
            .filter(|l| l.kind == kind.name && !l.external)
            .collect();
        if kind.name == BOXES.name {
            // A sheet can have a second drawing of this kind, for its header.
            let root = &self.xml(sheet)?.doc.root;
            let id = |name: &str| root.child(name).and_then(|d| d.rel_id("id"));
            let (own, header) = (id("legacyDrawing"), id("legacyDrawingHF"));
            links.retain(|l| match &own {
                Some(id) => l.id == *id,
                None => Some(&l.id) != header.as_ref(),
            });
        }
        let parts = links.into_iter().map(|l| l.target);
        Ok(parts.into_iter().find(|p| self.file.package.contains(p)))
    }

    /// Adds an empty part like the one of another sheet.
    fn add_notes_part(
        &mut self,
        sheet: usize,
        kind: &Kind,
        root: Element,
    ) -> Result<String, String> {
        let owner = self.file.sheets[sheet].part.clone();
        let package = &mut self.file.package;
        let part = package.free_name(kind.stem, kind.extension);
        let doc = match kind.name == BOXES.name {
            // Older programs do not expect a declaration in this one.
            true => root.to_xml(),
            false => Document::new(root).to_xml(),
        };
        package.add_part(&part, kind.content_type, doc)?;
        let id = package.add_relationship(&owner, kind.link, &part)?;
        if kind.name == BOXES.name {
            let attr = self.link_attribute(sheet)?;
            let root = &mut self.xml_mut(sheet)?.doc.root;
            root.remove_all("legacyDrawing");
            let link = super::element(root.prefix(), "legacyDrawing").with(&attr, id);
            root.insert_ordered(link, ORDER);
        }
        Ok(part)
    }

    /// Moves the notes of cells that go to another sheet. Those of the cells that they replace go
    /// away.
    pub fn move_notes_across(&mut self, cut: Cut) -> Result<(), String> {
        self.move_note_texts(cut)?;
        self.move_talks(cut)?;
        self.move_boxes(cut)
    }

    fn move_note_texts(&mut self, cut: Cut) -> Result<(), String> {
        let in_from = |e: &Element| place_of(e).is_some_and(|a| cut.from.covers(a));
        let in_to = |e: &Element| place_of(e).is_some_and(|a| cut.to.covers(a));
        let known = self.notes_part(cut.target, &TEXTS)?;
        if let Some(part) = &known {
            self.shift_document(part, |root| {
                root.child_mut("commentList")
                    .into_iter()
                    .for_each(|list| list.retain_elements(|e| !in_to(e)));
            })?;
        }
        let Some(source) = self.notes_part(cut.source, &TEXTS)? else {
            return Ok(());
        };
        let mut doc = self.document(&source)?;
        let going = doc.root.child_mut("commentList");
        let going = going.map_or(Vec::new(), |list| take(list, in_from));
        if going.is_empty() {
            return Ok(());
        }
        let authors: Vec<String> = doc
            .root
            .child("authors")
            .map(|a| a.all("author").map(Element::text).collect())
            .unwrap_or_default();
        self.file.package.set(&source, doc.to_xml());
        let part = match known {
            Some(part) => part,
            None => {
                let mut root = doc.root.clone();
                for name in TEXT_PARTS {
                    root.child_mut(name)
                        .into_iter()
                        .for_each(|e| e.children.clear());
                }
                self.add_notes_part(cut.target, &TEXTS, root)?
            }
        };
        let mut new = self.document(&part)?;
        let fit = Fit::between(&doc.root, &new.root, false);
        let list = new.root.ensure_ordered("authors", TEXT_PARTS);
        let mut places: HashMap<String, usize> = HashMap::new();
        let mut count = 0;
        for author in list.all("author") {
            places.entry(author.text()).or_insert(count);
            count += 1;
        }
        for mut item in going {
            let author = item.index("authorId").and_then(|i| authors.get(i));
            let author = author.cloned().unwrap_or_default();
            let index = *places.entry(author).or_insert_with_key(|author| {
                let list = new.root.ensure_ordered("authors", TEXT_PARTS);
                list.push(super::element(list.prefix(), "author").with_text(author));
                count += 1;
                count - 1
            });
            item.set_attr("authorId", &index.to_string());
            place(&mut item, cut);
            fit.apply(&mut item);
            // Numbers of boxes from older files, which the new sheet counts by itself.
            if item.attr("shapeId").is_some() {
                item.set_attr("shapeId", "0");
            }
            new.root
                .ensure_ordered("commentList", TEXT_PARTS)
                .push(item);
        }
        self.file.package.set(&part, new.to_xml());
        Ok(())
    }

    fn move_talks(&mut self, cut: Cut) -> Result<(), String> {
        let in_from = |e: &Element| place_of(e).is_some_and(|a| cut.from.covers(a));
        let in_to = |e: &Element| place_of(e).is_some_and(|a| cut.to.covers(a));
        let known = self.notes_part(cut.target, &TALKS)?;
        if let Some(part) = &known {
            self.shift_document(part, |root| root.retain_elements(|e| !in_to(e)))?;
        }
        let Some(source) = self.notes_part(cut.source, &TALKS)? else {
            return Ok(());
        };
        let mut doc = self.document(&source)?;
        let going = take(&mut doc.root, in_from);
        if going.is_empty() {
            return Ok(());
        }
        self.file.package.set(&source, doc.to_xml());
        let part = match known {
            Some(part) => part,
            None => {
                let mut root = doc.root.clone();
                root.children.clear();
                self.add_notes_part(cut.target, &TALKS, root)?
            }
        };
        let mut new = self.document(&part)?;
        let fit = Fit::between(&doc.root, &new.root, false);
        for mut item in going {
            place(&mut item, cut);
            fit.apply(&mut item);
            new.root.push(item);
        }
        self.file.package.set(&part, new.to_xml());
        Ok(())
    }

    fn move_boxes(&mut self, cut: Cut) -> Result<(), String> {
        let is_in =
            |e: &Element, area: Area| cell_of(e).is_some_and(|(row, col)| area.contains(row, col));
        let known = self.notes_part(cut.target, &BOXES)?;
        if let Some(part) = &known {
            self.shift_document(part, |root| root.retain_elements(|e| !is_in(e, cut.to)))?;
        }
        let Some(source) = self.notes_part(cut.source, &BOXES)? else {
            return Ok(());
        };
        let mut doc = self.document(&source)?;
        let going = take(&mut doc.root, |e| is_in(e, cut.from));
        if going.is_empty() {
            return Ok(());
        }
        self.file.package.set(&source, doc.to_xml());
        let part = match known {
            Some(part) => part,
            None => {
                let mut root = doc.root.clone();
                root.retain_elements(|e| cell_of(e).is_none());
                let block = self.free_block()?.to_string();
                let layout = root.child_mut("shapelayout");
                if let Some(map) = layout.and_then(|l| l.child_mut("idmap")) {
                    map.set_attr("data", &block);
                }
                self.add_notes_part(cut.target, &BOXES, root)?
            }
        };
        let mut new = self.document(&part)?;
        let fit = Fit::between(&doc.root, &new.root, false);
        let links = self.file.package.relationships(&source)?;
        let mut next = block_of(&new.root).unwrap_or(1).min(1 << 20) * BLOCK;
        new.root.walk(&mut |e| {
            let id = e.attr("id").unwrap_or_default();
            let number = id
                .strip_prefix("_x0000_s")
                .and_then(|n| n.parse::<u32>().ok());
            next = next.max(number.unwrap_or(0) as usize);
        });
        // The outlines that boxes are drawn with.
        let known: HashSet<Option<String>> = new
            .root
            .all("shapetype")
            .map(|outline| outline.attr("id").map(Into::into))
            .collect();
        for outline in doc.root.all("shapetype") {
            if !known.contains(&outline.attr("id").map(Into::into)) {
                let mut outline = outline.clone();
                fit.apply(&mut outline);
                new.root.push(outline);
            }
        }
        for mut item in going {
            next += 1;
            item.set_attr("id", &format!("_x0000_s{next}"));
            // Boxes can be filled with a picture.
            let mut pictures = Vec::new();
            item.walk(&mut |e| pictures.extend(e.rel_id("relid")));
            for old in pictures {
                let Some(link) = links.iter().find(|l| l.id == old && !l.external) else {
                    continue;
                };
                let package = &mut self.file.package;
                let id = package.add_relationship(&part, &link.full_kind, &link.target)?;
                item.walk_mut(&mut |e| {
                    let own = e
                        .attrs()
                        .find(|(name, v)| name.ends_with(":relid") && *v == old);
                    if let Some(name) = own.map(|(name, _)| name.to_owned()) {
                        e.set_attr(&name, &id);
                    }
                });
            }
            let mut holder = Element::new("xml").with_child(item);
            move_notes(&mut holder, |row, col| {
                let area = cut.moved(Area::cell(row, col));
                Some((area.top, area.left))
            });
            for item in holder.elements() {
                let mut item = item.clone();
                fit.apply(&mut item);
                new.root.push(item);
            }
        }
        self.file.package.set(&part, new.to_xml());
        Ok(())
    }

    /// A block of numbers that the boxes of no other sheet have.
    fn free_block(&mut self) -> Result<usize, String> {
        let mut last = 0;
        for part in self.file.package.part_names() {
            if part.ends_with(".vml") {
                last = last.max(block_of(&self.document(&part)?.root).unwrap_or(0));
            }
        }
        Ok(last.min(1 << 20) + 1)
    }
}

fn place(item: &mut Element, cut: Cut) {
    if let Some(area) = place_of(item) {
        let area = cut.moved(area);
        item.set_attr("ref", &cell_name(area.top, area.left));
    }
}
