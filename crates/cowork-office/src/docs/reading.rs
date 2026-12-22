//! Reads a document again after an edit, but only the blocks that changed.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::content::{Number, Open};
use super::document::{Content, Docx, Notes};
use super::package::Relationship;
use super::styles::Formats;
use super::xml::{NodeId, Xml};

/// The content of a document, and what it takes to bring it up to date.
#[derive(Debug, Default)]
pub struct Reading {
    pub content: Content,
    formats: Arc<Formats>,
    body: Option<Source>,
    notes: [Option<Source>; 2],
    /// The elements of the body in order.
    children: Vec<Child>,
}

/// A part as it was when it was read.
#[derive(Debug)]
struct Source {
    part: String,
    xml: Xml,
    rels: Vec<Relationship>,
}

/// An element of the body.
#[derive(Debug, Clone)]
struct Child {
    node: NodeId,
    /// Its first block.
    first: usize,
    /// What was begun and not ended before it and after it. Usually nothing.
    before: Option<Box<Open>>,
    after: Option<Box<Open>>,
    numbers: Vec<Number>,
}

fn boxed(open: &Open) -> Option<Box<Open>> {
    (!open.is_empty()).then(|| Box::new(open.clone()))
}

impl Source {
    fn new(docx: &Docx, part: &str) -> Self {
        Self {
            part: part.to_owned(),
            xml: docx.xml(part).clone(),
            rels: docx.package.rels_of(part).to_vec(),
        }
    }

    /// The nodes of the part that changed. `None` when all of it has to be read again.
    fn changes(&self, docx: &Docx, part: &str) -> Option<Vec<NodeId>> {
        (self.part == part && self.rels == docx.package.rels_of(part))
            .then(|| docx.xml(part).differences(&self.xml))
            .flatten()
    }
}

impl Reading {
    pub fn update(&mut self, docx: &Docx) {
        let same_formats = Arc::ptr_eq(&self.formats, &docx.formats);
        self.formats = docx.formats.clone();
        let changes = self.body.as_ref().filter(|_| same_formats);
        let changes = changes.and_then(|b| b.changes(docx, &docx.main));
        if changes.as_ref().is_none_or(|c| !c.is_empty()) {
            self.read_body(docx, changes);
            self.body = Some(Source::new(docx, &docx.main));
        }
        let kinds = ["footnotes", "endnotes"];
        let content = [&mut self.content.footnotes, &mut self.content.endnotes];
        for ((kind, notes), source) in kinds.into_iter().zip(content).zip(&mut self.notes) {
            let Some(part) = docx.related(kind) else {
                *notes = Arc::default();
                *source = None;
                continue;
            };
            let old = source.as_ref().filter(|_| same_formats);
            let changes = old.and_then(|s| s.changes(docx, &part));
            if changes.is_none_or(|c| !c.is_empty()) {
                *notes = Arc::<Notes>::new(docx.notes(kind));
                *source = Some(Source::new(docx, &part));
            }
        }
    }

    /// Reads the body. Without `changes` nothing of what was read before is good.
    fn read_body(&mut self, docx: &Docx, changes: Option<Vec<NodeId>>) {
        let xml = docx.xml(&docx.main);
        let body = docx.body();
        let old = if changes.is_some() {
            std::mem::take(&mut self.children)
        } else {
            Vec::new()
        };
        let changed: HashSet<NodeId> = changes
            .into_iter()
            .flatten()
            .filter_map(|node| {
                let mut at = node;
                while let Some(parent) = xml.parent(at).filter(|p| *p != body) {
                    at = parent;
                }
                (xml.parent(at) == Some(body)).then_some(at)
            })
            .collect();
        let blocks = self.content.blocks.clone();
        let mut places: Option<HashMap<NodeId, usize>> = None;
        let mut next = 0;
        let mut reader = docx.reader(&docx.main);
        let mut out = Vec::with_capacity(blocks.len());
        let mut children = Vec::with_capacity(old.len());
        for node in xml.elements(body) {
            // Elements are mostly where they were, after those that were there before.
            if old.get(next).is_none_or(|c| c.node != node) {
                let places = places.get_or_insert_with(|| {
                    let places = old.iter().enumerate();
                    places.map(|(i, child)| (child.node, i)).collect()
                });
                next = places.get(&node).copied().unwrap_or(next);
            }
            let known = old.get(next).filter(|c| c.node == node);
            let before = boxed(&reader.open);
            let first = out.len();
            if let Some(child) = known.filter(|c| !changed.contains(&node) && c.before == before) {
                let end = old.get(next + 1).map_or(blocks.len(), |c| c.first);
                next += 1;
                // Items above can have come or gone, which gives this one another number.
                let numbering = &docx.formats.numbering;
                let counters = &mut reader.counters;
                let numbers: Vec<String> = child
                    .numbers
                    .iter()
                    .filter_map(|n| counters.next(numbering, n.list, n.level))
                    .collect();
                if numbers.iter().eq(child.numbers.iter().map(|n| &n.text)) {
                    out.extend_from_slice(&blocks[child.first..end]);
                    reader.open = child.after.as_deref().cloned().unwrap_or_default();
                    children.push(Child {
                        first,
                        ..child.clone()
                    });
                    continue;
                }
                reader.known_numbers = numbers.into();
            } else if known.is_some() {
                next += 1;
            }
            reader.read_child(node, None, &mut out);
            children.push(Child {
                node,
                first,
                before,
                after: boxed(&reader.open),
                numbers: std::mem::take(&mut reader.numbers),
            });
        }
        self.children = children;
        self.content.blocks = Arc::new(out);
    }
}
