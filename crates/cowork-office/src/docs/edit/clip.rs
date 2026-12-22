//! Copying content with everything in it, and pasting it in the same document or another one.

use std::collections::HashSet;

use crate::docs::document::Docx;
use crate::docs::xml::{NodeId, Xml};

use super::blocks::{field_runs, forget_changes, forget_marks, is_bare, unpaired};
use super::review::change_kind;
use super::text::mark_run_text;
use super::{At, Editor};

/// Content copied from a document, and the document as it was then.
#[derive(Debug, Clone)]
pub struct Copied {
    pub(super) docx: Docx,
    pub(super) part: String,
    pub(super) nodes: Vec<NodeId>,
    /// Whether the first and the last paragraph were copied from end to end.
    whole: (bool, bool),
}

impl Editor {
    /// Copies a range of text from each of these paragraphs. Paragraphs beside each other come
    /// with the tables and section breaks between them, and others by themselves.
    pub fn copy(&self, ranges: &[(At, usize, usize)]) -> Result<Copied, String> {
        let (Some(first), Some(last)) = (ranges.first(), ranges.last()) else {
            return Err("Nothing is selected.".into());
        };
        let part = first.0.part.clone();
        let is_whole = |range: &(At, usize, usize)| {
            range.1 == 0 && range.2 > 0 && range.2 == self.para(&range.0).text.len()
        };
        let whole = (is_whole(first), is_whole(last));
        let mut copy = self.clone();
        copy.track = false;
        let between = self.between(&first.0, &last.0);
        copy.split(&last.0, last.2)?;
        let start = if first.1 > 0 {
            copy.split(&first.0, first.1)?.node
        } else {
            first.0.node
        };
        let mut nodes = vec![start];
        if ranges.len() > 1 {
            match between {
                Some(between) => nodes.extend(between),
                None => {
                    nodes.extend(ranges[1..ranges.len() - 1].iter().map(|r| r.0.node));
                    // The breaks stay where they are, because the paragraphs do.
                    for node in &nodes {
                        let xml = copy.docx.xml_mut(&part);
                        if let Some(props) = xml.child(*node, "pPr") {
                            xml.remove_all(props, "sectPr");
                        }
                    }
                }
            }
            nodes.push(last.0.node);
        }
        // Half a field or half a bookmark would be damage where it is pasted.
        let xml = copy.docx.xml_mut(&part);
        let fields = field_runs(xml, &nodes);
        let inside: Vec<NodeId> = nodes.iter().flat_map(|n| xml.descendants(*n)).collect();
        let marks = unpaired(xml, &inside);
        for node in fields.starts.into_iter().chain(fields.ends).chain(marks) {
            xml.detach(node);
        }
        Ok(Copied {
            docx: copy.docx,
            part,
            nodes,
            whole,
        })
    }

    /// Puts copied content at a place in the text. Returns the place after it. `is_own` tells whether
    /// it was copied in this document, and not in another one.
    pub fn paste(
        &mut self,
        at: &At,
        offset: usize,
        copied: &Copied,
        is_own: bool,
    ) -> Result<(At, usize), String> {
        let part = &at.part;
        let mut nodes = Vec::with_capacity(copied.nodes.len());
        for node in &copied.nodes {
            let xml = self.docx.xml_mut(part);
            nodes.push(xml.import(copied.docx.xml(&copied.part), *node)?);
        }
        if !is_own {
            self.adopt(part, &nodes, &copied.docx)?;
        }
        self.settle_copy(at, &nodes, copied, is_own)?;
        self.put_nodes(at, offset, &nodes, copied.whole)
    }

    /// Puts new blocks at a place in the text, joined to the text around it. `whole` tells whether
    /// the first and the last paragraph keep their settings where they don't join other text.
    pub(super) fn put_nodes(
        &mut self,
        at: &At,
        offset: usize,
        nodes: &[NodeId],
        whole: (bool, bool),
    ) -> Result<(At, usize), String> {
        let part = &at.part;
        let before = self.para(at).text;
        let rest = self.split(at, offset)?;
        let mut place = at.node;
        for node in nodes {
            self.docx.xml_mut(part).insert_after(place, *node);
            place = *node;
            self.docx.name_new_paragraphs(part, *node);
            if self.track {
                self.mark_new(&At {
                    part: part.clone(),
                    node: *node,
                })?;
            }
        }
        let (first, last) = (nodes[0], place);
        let mut end = (rest.clone(), 0);
        if self.docx.xml(part).is(last, "p") {
            let last = At {
                part: part.clone(),
                node: last,
            };
            let keep = whole.1 && offset == before.len();
            end = (last.clone(), self.para(&last).text.len());
            self.absorb(part, last.node, rest.node, keep)?;
        }
        if self.docx.xml(part).is(first, "p") {
            // A paragraph that was copied whole keeps its settings in place of an empty one.
            let takes = whole.0 && offset == 0 && (nodes.len() > 1 || before.is_empty());
            self.absorb(part, at.node, first, !takes)?;
            if nodes.len() == 1 {
                end = (at.clone(), offset + end.1);
            }
        } else if is_bare(self.docx.xml(part), at.node) {
            self.remove_bare(at)?;
        }
        self.name_blocks(part);
        Ok(end)
    }

    /// Makes a copy fit in the document: ids that are used once, and the pictures, notes, and
    /// comments it refers to.
    fn settle_copy(
        &mut self,
        at: &At,
        nodes: &[NodeId],
        copied: &Copied,
        is_own: bool,
    ) -> Result<(), String> {
        let xml = self.docx.xml(&at.part);
        let in_body = xml.parent(at.node) == Some(self.docx.body()) && at.part == self.docx.main;
        let holds = |tag: &str| {
            let mut inside = nodes.iter().flat_map(|n| xml.descendants(*n));
            inside.any(|n| xml.is(n, tag))
        };
        if !in_body && holds("sectPr") {
            return Err("What you copied has a section break, which can only be in the body of the document, outside tables.".into());
        }
        if at.part != self.docx.main && (holds("footnoteReference") || holds("endnoteReference")) {
            return Err("What you copied has a footnote or endnote, which can only be in the body of the document.".into());
        }
        // Comments are a talk about their document, and stay there.
        let back = if is_own {
            self.restore_comments(at, nodes, copied)?
        } else {
            Vec::new()
        };
        // A bookmark moves with its text. The copy of one that is still there has none.
        let names = self.bookmark_names();
        let xml = self.docx.xml(&at.part);
        let id_of = |xml: &Xml, n: NodeId| xml.attr(n, "id").unwrap_or_default().into_owned();
        let known: HashSet<String> = nodes
            .iter()
            .flat_map(|n| xml.descendants(*n))
            .filter(|n| xml.is(*n, "bookmarkStart"))
            .filter(|n| {
                let name = xml.attr(*n, "name").unwrap_or_default();
                names.contains(&name.to_lowercase())
            })
            .map(|n| id_of(xml, n))
            .collect();
        for node in nodes {
            let xml = self.docx.xml_mut(&at.part);
            forget_marks(xml, *node, |xml, n| {
                let id = id_of(xml, n);
                if xml.tag(n).starts_with("comment") {
                    !back.contains(&id)
                } else {
                    known.contains(&id)
                }
            });
            if self.track {
                forget_changes(xml, *node);
            }
            self.renew_ids(&at.part, *node)?;
            self.carry_relations(&at.part, *node, (&copied.docx, &copied.part), is_own)?;
        }
        self.carry_notes(&at.part, nodes, copied, is_own)
    }

    pub(super) fn bookmark_names(&self) -> HashSet<String> {
        let parts = self.docx.parts.values();
        let all = parts.flat_map(|p| {
            let xml = &p.xml;
            let nodes = xml.descendants(xml.root()).into_iter();
            nodes
                .filter(|n| xml.is(*n, "bookmarkStart"))
                .filter_map(|n| Some(xml.attr(n, "name")?.to_lowercase()))
        });
        all.collect()
    }

    /// Gives paragraphs, drawings, changes, and controls in a copy ids of their own.
    fn renew_ids(&mut self, part: &str, copy: NodeId) -> Result<(), String> {
        for node in self.docx.xml(part).descendants(copy) {
            let xml = self.docx.xml_mut(part);
            match xml.tag(node) {
                "p" => xml.remove_attr(node, "paraId"),
                "sdtPr" => xml.remove_all(node, "id"),
                "wp:docPr" => {
                    let id = self.next_drawing().to_string();
                    self.docx.xml_mut(part).set_attr(node, "id", &id);
                    continue;
                }
                // Half of a move is an insertion or a deletion like any other.
                "moveTo" => xml.rename(node, "ins"),
                "moveFrom" => {
                    xml.rename(node, "del");
                    for run in xml.descendants(node) {
                        if xml.is(run, "r") {
                            mark_run_text(xml, run, true);
                        }
                    }
                }
                "moveFromRangeStart" | "moveFromRangeEnd" | "moveToRangeStart"
                | "moveToRangeEnd" => xml.detach(node),
                _ => {}
            }
            let xml = self.docx.xml_mut(part);
            if change_kind(xml, node).is_some() {
                self.next_change += 1;
                xml.set_attr(node, "w:id", &self.next_change.to_string());
            }
        }
        Ok(())
    }

    /// Points a copy at the pictures and addresses it had in the part it is from.
    fn carry_relations(
        &mut self,
        part: &str,
        copy: NodeId,
        (docx, from): (&Docx, &str),
        is_own: bool,
    ) -> Result<(), String> {
        for (node, key, id) in self.docx.xml(part).relations(copy) {
            let Some(rel) = docx.package.rels_of(from).iter().find(|r| r.id == id) else {
                continue;
            };
            let package = &mut self.docx.package;
            let mut target = rel.target.clone();
            let is_picture = rel.kind == "image" && !rel.external;
            if !is_own && !rel.external {
                target = self.bring_part(docx, &rel.kind, &target)?;
                let new = self.docx.package.relate(part, &rel.kind, &target, false)?;
                self.docx.xml_mut(part).change_attr(node, &key, &new);
                continue;
            }
            if !rel.external && !package.has(&target) {
                if !is_picture {
                    return Err("What you copied is no longer in the document.".into());
                }
                target = package.add_image(&docx.package.read(&target)?)?;
            }
            let same = |r: &crate::docs::package::Relationship| {
                r.id == id && r.target == target && r.kind == rel.kind && r.external == rel.external
            };
            if package.rels(part).iter().any(same) {
                continue;
            }
            if !is_picture && rel.kind != "hyperlink" {
                return Err("What you copied has a chart or another object that cannot be pasted in this part of the document.".into());
            }
            let new = package.relate(part, &rel.kind, &target, rel.external)?;
            self.docx.xml_mut(part).change_attr(node, &key, &new);
        }
        Ok(())
    }

    /// Gives a copy its footnotes and endnotes. One that is still in use is copied too.
    fn carry_notes(
        &mut self,
        part: &str,
        nodes: &[NodeId],
        copied: &Copied,
        is_own: bool,
    ) -> Result<(), String> {
        let xml = self.docx.xml(part);
        let in_use = |xml: &Xml, reference: NodeId| {
            let tag = xml.tag(reference);
            let same =
                |n: &NodeId| xml.is(*n, tag) && xml.attr(*n, "id") == xml.attr(reference, "id");
            xml.descendants(xml.root()).iter().any(same)
        };
        let references: Vec<(NodeId, bool)> = nodes
            .iter()
            .flat_map(|n| xml.descendants(*n))
            .filter(|n| matches!(xml.tag(*n), "footnoteReference" | "endnoteReference"))
            .map(|n| (n, in_use(xml, n)))
            .collect();
        for (reference, in_use) in references {
            let xml = self.docx.xml(part);
            let (kind, tag) = if xml.is(reference, "footnoteReference") {
                ("footnotes", "footnote")
            } else {
                ("endnotes", "endnote")
            };
            let id = xml.attr(reference, "id").unwrap_or_default().into_owned();
            let find = |docx: &Docx| {
                let part = docx.related(kind)?;
                let xml = docx.xml(&part);
                let note = xml
                    .all(xml.root(), tag)
                    .find(|n| xml.attr(*n, "id").as_deref() == Some(&*id))?;
                Some((note, xml.outer(note), part))
            };
            let Some((note, text, from)) = find(&copied.docx) else {
                continue;
            };
            if is_own && !in_use && find(&self.docx).is_some_and(|n| n.1 == text) {
                continue;
            }
            let to = if kind == "footnotes" {
                self.footnotes_part()?
            } else {
                self.endnotes_part()?
            };
            let xml = self.docx.xml_mut(&to);
            let new = xml.import(copied.docx.xml(&from), note)?;
            let id = next_id(xml, tag).max(1).to_string();
            xml.set_attr(new, "w:id", &id);
            let root = xml.root();
            xml.append(root, new);
            if !is_own {
                self.adopt(&to, &[new], &copied.docx)?;
            }
            self.renew_ids(&to, new)?;
            self.carry_relations(&to, new, (&copied.docx, &from), is_own)?;
            self.docx.name_new_paragraphs(&to, new);
            self.docx.xml_mut(part).set_attr(reference, "w:id", &id);
        }
        Ok(())
    }

    /// Brings back comments that went away when their text was cut. Returns the ids they have now.
    fn restore_comments(
        &mut self,
        at: &At,
        nodes: &[NodeId],
        copied: &Copied,
    ) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        let Some(from) = copied.docx.related("comments") else {
            return Ok(out);
        };
        let xml = self.docx.xml(&at.part);
        let references: Vec<NodeId> = nodes
            .iter()
            .flat_map(|n| xml.descendants(*n))
            .filter(|n| xml.is(*n, "commentReference"))
            .collect();
        for reference in references {
            let xml = self.docx.xml(&at.part);
            let id = xml.attr(reference, "id").unwrap_or_default().into_owned();
            let old = copied.docx.xml(&from);
            let found = old
                .all(old.root(), "comment")
                .find(|c| old.attr(*c, "id").as_deref() == Some(&*id));
            let Some(comment) = found else {
                continue;
            };
            let mut new_id = id.clone();
            if let Ok((part, now)) = self.comment_node(&id) {
                let xml = self.docx.xml(&part);
                if xml.outer(now) == old.outer(comment) {
                    continue;
                }
                // A newer comment has this id.
                new_id = next_id(xml, "comment")
                    .max(next_id(old, "comment"))
                    .to_string();
            }
            if at.part != self.docx.main {
                return Err(
                    "What you copied has a comment, which can only be in the body of the document."
                        .into(),
                );
            }
            let to = self.comments_part()?;
            let xml = self.docx.xml_mut(&to);
            let new = xml.import(old, comment)?;
            let root = xml.root();
            xml.append(root, new);
            xml.set_attr(new, "w:id", &new_id);
            self.carry_relations(&to, new, (&copied.docx, &from), true)?;
            self.restore_thread((&to, new), (&copied.docx, &from, comment), &new_id)?;
            let xml = self.docx.xml_mut(&at.part);
            for node in nodes
                .iter()
                .flat_map(|n| xml.descendants(*n))
                .collect::<Vec<_>>()
            {
                if xml.tag(node).starts_with("comment")
                    && xml.attr(node, "id").as_deref() == Some(&*id)
                {
                    xml.set_attr(node, "w:id", &new_id);
                }
            }
            out.push(new_id);
        }
        Ok(out)
    }
}

/// The number after the highest id of a kind of note.
pub(super) fn next_id(xml: &Xml, tag: &str) -> i64 {
    let ids = xml.all(xml.root(), tag);
    ids.filter_map(|n| xml.attr(n, "id")?.parse::<i64>().ok())
        .max()
        .map_or(0, |id| id + 1)
}
