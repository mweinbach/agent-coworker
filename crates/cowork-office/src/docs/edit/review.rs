//! Comments, tracked changes, and footnotes.

use std::collections::HashMap;

use crate::docs::document::Docx;
use crate::docs::layout::each_para;
use crate::docs::styles::StyleKind;
use crate::docs::xml::{NodeId, Xml, escape};

use super::blocks::{is_bare, paragraphs_in};
use super::clip::next_id;
use super::text::{has_original, mark_run_text, remove_property};
use super::{At, Editor, MAIN_NS};

/// A comment and where it is.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Comment {
    pub id: String,
    pub author: String,
    pub date: String,
    pub text: String,
    pub resolved: bool,
    /// The comment this one answers.
    pub parent: Option<String>,
    /// The first block it is on, and the text it is about.
    pub block: Option<String>,
    pub quote: String,
}

/// A tracked change.
#[derive(Debug, Clone, PartialEq)]
pub struct Tracked {
    pub id: String,
    /// insertion, deletion, moved from here, moved here, paragraph insertion, paragraph deletion,
    /// row insertion, row deletion, or formatting.
    pub kind: &'static str,
    pub author: String,
    pub date: String,
    pub block: Option<String>,
    pub text: String,
    /// Directly after the change before it and by the same author, like the two halves of a
    /// replacement.
    pub joined: bool,
}

fn last_para(xml: &Xml, comment: NodeId) -> Option<NodeId> {
    xml.all(comment, "p").last()
}

/// Every comment in the order of the comments part.
pub fn comments(docx: &Docx) -> Vec<Comment> {
    let Some(part) = docx.related("comments") else {
        return Vec::new();
    };
    let xml = docx.xml(&part);
    // Threads and their state are kept by the id of each comment's last paragraph.
    let mut threads: HashMap<String, (Option<String>, bool)> = HashMap::new();
    if let Some(extended) = docx.related("commentsExtended") {
        let xml = docx.xml(&extended);
        for item in xml.elements(xml.root()) {
            let get = |name: &str| xml.attr(item, name).map(|v| v.to_ascii_uppercase());
            if let Some(id) = get("paraId") {
                let done = matches!(get("done").as_deref(), Some("1" | "TRUE"));
                threads.insert(id, (get("paraIdParent"), done));
            }
        }
    }
    let mut spots: HashMap<String, (String, String)> = HashMap::new();
    each_para(&docx.body_blocks(), &mut |p| {
        for (id, start, end) in &p.comments {
            let quote = p.text.get(*start..*end).unwrap_or_default();
            spots
                .entry(id.clone())
                .and_modify(|s| {
                    s.1.push(' ');
                    s.1.push_str(quote);
                })
                .or_insert_with(|| (p.id.clone(), quote.to_owned()));
        }
    });
    let mut out: Vec<Comment> = Vec::new();
    let mut by_para: HashMap<String, String> = HashMap::new();
    for node in xml.all(xml.root(), "comment") {
        let attr = |name: &str| xml.attr(node, name).unwrap_or_default().into_owned();
        let id = attr("id");
        let blocks = docx.reader(&part).blocks(node, None);
        let mut lines = Vec::new();
        each_para(&blocks, &mut |p| {
            lines.push(
                p.text
                    .replace(crate::render::text::OBJECT_CHAR, "")
                    .trim()
                    .to_owned(),
            );
        });
        let key = last_para(xml, node)
            .and_then(|p| xml.attr(p, "paraId"))
            .map(|v| v.to_ascii_uppercase());
        let thread = key
            .as_ref()
            .and_then(|k| threads.get(k))
            .cloned()
            .unwrap_or_default();
        if let Some(key) = key {
            by_para.insert(key, id.clone());
        }
        let spot = spots.get(&id);
        out.push(Comment {
            author: attr("author"),
            date: attr("date"),
            text: lines.join("\n").trim().to_owned(),
            resolved: thread.1,
            parent: thread.0,
            block: spot.map(|s| s.0.clone()),
            quote: spot.map(|s| s.1.clone()).unwrap_or_default(),
            id,
        });
    }
    for comment in &mut out {
        comment.parent = comment.parent.take().and_then(|p| by_para.get(&p).cloned());
    }
    // A reply is resolved with its thread.
    let resolved: Vec<String> = out
        .iter()
        .filter(|c| c.resolved)
        .map(|c| c.id.clone())
        .collect();
    for comment in &mut out {
        if comment
            .parent
            .as_ref()
            .is_some_and(|p| resolved.contains(p))
        {
            comment.resolved = true;
        }
    }
    out
}

/// Every tracked change in the body, headers, footers, and notes.
pub fn changes(docx: &Docx) -> Vec<Tracked> {
    let mut out = Vec::new();
    for part in docx.parts.values() {
        let xml = &part.xml;
        let mut before = None;
        for node in xml.descendants(xml.root()) {
            let Some(kind) = change_kind(xml, node) else {
                continue;
            };
            let joined = matches!(kind, "insertion" | "deletion")
                && before.is_some()
                && neighbor(xml, node) == before
                && before.and_then(|b| xml.attr(b, "author")) == xml.attr(node, "author");
            before = Some(node);
            let para = std::iter::once(node)
                .chain(xml.ancestors(node))
                .find(|a| xml.is(*a, "p"));
            let row = || xml.ancestors(node).find(|a| xml.is(*a, "tr"));
            let para = para.or_else(|| paragraphs_in(xml, row()?).first().copied());
            let mut text = String::new();
            if matches!(kind, "insertion" | "deletion") {
                for inner in xml.descendants(node) {
                    match xml.tag(inner) {
                        "t" | "delText" => text.push_str(&xml.text(inner)),
                        "tab" => text.push('\t'),
                        _ => {}
                    }
                }
            } else if kind.starts_with("row")
                && let Some(row) = row()
            {
                for inner in xml.descendants(row) {
                    if matches!(xml.tag(inner), "t" | "delText") {
                        text.push_str(&xml.text(inner));
                        text.push(' ');
                    }
                }
            }
            let attr = |name: &str| xml.attr(node, name).unwrap_or_default().into_owned();
            out.push(Tracked {
                id: attr("id"),
                kind: match (xml.tag(node), kind) {
                    ("moveFrom", "deletion") => "moved from here",
                    ("moveTo", "insertion") => "moved here",
                    _ => kind,
                },
                author: attr("author"),
                date: attr("date"),
                block: para.and_then(|p| part.ids.get(&p).cloned()),
                text,
                joined,
            });
        }
    }
    out
}

/// The element before a change in its paragraph, past marks that show nothing.
fn neighbor(xml: &Xml, node: NodeId) -> Option<NodeId> {
    let parent = xml.parent(node).filter(|p| xml.is(*p, "p"))?;
    xml.children(parent)[..xml.index_in_parent(node)]
        .iter()
        .rev()
        .copied()
        .find(|n| {
            !matches!(
                xml.tag(*n),
                "" | "proofErr" | "bookmarkStart" | "bookmarkEnd"
            )
        })
}

pub(in crate::docs) fn change_kind(xml: &Xml, node: NodeId) -> Option<&'static str> {
    let added = match xml.tag(node) {
        "ins" | "moveTo" => true,
        "del" | "moveFrom" => false,
        "rPrChange" | "pPrChange" | "tblPrChange" | "trPrChange" | "tcPrChange"
        | "sectPrChange" | "tblGridChange" | "tblPrExChange" => return Some("formatting"),
        "cellIns" => return Some("cell insertion"),
        "cellDel" => return Some("cell deletion"),
        _ => return None,
    };
    let parent = xml.parent(node)?;
    Some(match (xml.tag(parent), added) {
        ("rPr", true) => "paragraph insertion",
        ("rPr", false) => "paragraph deletion",
        ("trPr", true) => "row insertion",
        ("trPr", false) => "row deletion",
        ("numPr", _) => "formatting",
        (_, true) => "insertion",
        (_, false) => "deletion",
    })
}

/// A tracked move: its changes in both places, and the marks around them.
#[derive(Default)]
struct Move {
    changes: Vec<NodeId>,
    marks: Vec<NodeId>,
}

/// The tracked moves in a part. The marks around the two places have the same name.
fn moves(xml: &Xml) -> Vec<Move> {
    let mut found: HashMap<String, Move> = HashMap::new();
    // Ranges that are open now: the kind of place, the id, and the name.
    let mut open: Vec<(&str, String, String)> = Vec::new();
    // The end of a paragraph comes after its text, but is written before it.
    let mut ends: Vec<(NodeId, NodeId, Option<String>)> = Vec::new();
    let close = |end: (NodeId, NodeId, Option<String>), found: &mut HashMap<String, Move>| {
        if let Some(name) = end.2 {
            found.entry(name).or_default().changes.push(end.0);
        }
    };
    for node in xml.descendants(xml.root()) {
        while let Some(end) = ends.pop_if(|e| !xml.ancestors(node).any(|a| a == e.1)) {
            close(end, &mut found);
        }
        let (kind, is_mark) = match xml.tag(node) {
            "moveFrom" => ("moveFrom", false),
            "moveTo" => ("moveTo", false),
            "moveFromRangeStart" | "moveFromRangeEnd" => ("moveFrom", true),
            "moveToRangeStart" | "moveToRangeEnd" => ("moveTo", true),
            _ => continue,
        };
        if !is_mark {
            let name = open.iter().rfind(|o| o.0 == kind).map(|o| o.2.clone());
            let in_end = xml.parent(node).is_some_and(|p| xml.is(p, "rPr"));
            let para = xml.ancestors(node).find(|a| xml.is(*a, "p"));
            match para.filter(|_| in_end) {
                Some(para) => ends.push((node, para, name)),
                None => close((node, node, name), &mut found),
            }
            continue;
        }
        let id = xml.attr(node, "id").unwrap_or_default().into_owned();
        if xml.tag(node).ends_with("Start") {
            let name = xml.attr(node, "name").unwrap_or_default().into_owned();
            found.entry(name.clone()).or_default().marks.push(node);
            for end in ends.iter_mut().filter(|e| xml.is(e.0, kind)) {
                end.2 = Some(name.clone());
            }
            open.push((kind, id, name));
        } else if let Some(at) = open.iter().rposition(|o| o.0 == kind && o.1 == id) {
            let (.., name) = open.remove(at);
            found.entry(name).or_default().marks.push(node);
        }
    }
    for end in ends {
        close(end, &mut found);
    }
    found.into_values().collect()
}

impl Editor {
    /// Accepts or rejects tracked changes. Returns how many. Both places of a move go together.
    pub(super) fn settle(
        &mut self,
        accept: bool,
        ids: &[String],
        author: Option<&str>,
    ) -> Result<usize, String> {
        let known = changes(&self.docx);
        if let Some(missing) = ids.iter().find(|id| !known.iter().any(|c| c.id == **id)) {
            return Err(format!(
                "There is no tracked change {missing}. Read the document with changes to see them."
            ));
        }
        let mut done = 0;
        let parts: Vec<String> = self.docx.parts.keys().cloned().collect();
        for part in parts {
            let xml = self.docx.xml(&part);
            let picked = |n: NodeId| {
                (ids.is_empty()
                    || xml
                        .attr(n, "id")
                        .is_some_and(|id| ids.iter().any(|i| *i == *id)))
                    && author.is_none_or(|a| xml.attr(n, "author").as_deref() == Some(a))
            };
            let everything = ids.is_empty() && author.is_none();
            let moves: Vec<Move> = moves(xml)
                .into_iter()
                .filter(|m| everything || m.changes.iter().any(|n| picked(*n)))
                .collect();
            let wanted: Vec<(NodeId, &'static str)> = xml
                .descendants(xml.root())
                .into_iter()
                .filter_map(|n| Some((n, change_kind(xml, n)?)))
                .filter(|(n, _)| picked(*n) || moves.iter().any(|m| m.changes.contains(n)))
                .collect();
            // Paragraph marks last: joining paragraphs moves what is in them.
            let (marks, rest): (Vec<_>, Vec<_>) = wanted
                .into_iter()
                .partition(|(_, kind)| kind.starts_with("paragraph"));
            for (node, kind) in rest {
                if self.docx.xml(&part).attached(node) {
                    self.settle_one(&part, node, kind, accept)?;
                }
                done += 1;
            }
            for (node, kind) in marks.into_iter().rev() {
                done += 1;
                let xml = self.docx.xml_mut(&part);
                let Some(para) = xml.ancestors(node).find(|a| xml.is(*a, "p")) else {
                    continue;
                };
                remove_property(xml, node);
                if (kind == "paragraph deletion") == accept && xml.attached(para) {
                    let at = At {
                        part: part.clone(),
                        node: para,
                    };
                    self.remove_mark(&at, accept)?;
                }
            }
            if !accept || done > 0 {
                let xml = self.docx.xml_mut(&part);
                for mark in moves.iter().flat_map(|m| &m.marks) {
                    xml.detach(*mark);
                }
                self.drop_empty_wrappers(&part);
            }
        }
        if done == 0 {
            return Err("There are no matching tracked changes.".into());
        }
        self.docx.refresh_formats();
        Ok(done)
    }

    fn settle_one(
        &mut self,
        part: &str,
        node: NodeId,
        kind: &str,
        accept: bool,
    ) -> Result<(), String> {
        let xml = self.docx.xml_mut(part);
        match kind {
            "insertion" | "deletion" => {
                if (kind == "insertion") == accept {
                    for run in xml.descendants(node) {
                        if xml.is(run, "r") && kind == "deletion" {
                            mark_run_text(xml, run, false);
                        }
                    }
                    xml.unwrap(node);
                } else {
                    xml.detach(node);
                }
            }
            "row insertion" | "row deletion" => {
                let row = xml.ancestors(node).find(|a| xml.is(*a, "tr"));
                xml.detach(node);
                if (kind == "row insertion") != accept
                    && let Some(row) = row
                {
                    let table = xml.ancestors(row).find(|a| xml.is(*a, "tbl"));
                    xml.detach(row);
                    if let Some(table) = table
                        && xml.child(table, "tr").is_none()
                    {
                        let parent = xml.parent(table);
                        xml.detach(table);
                        if let Some(parent) = parent {
                            self.close(part, parent)?;
                        }
                    }
                }
            }
            "cell insertion" | "cell deletion" => {
                let cell = xml.ancestors(node).find(|a| xml.is(*a, "tc"));
                xml.detach(node);
                if (kind == "cell insertion") != accept
                    && let Some(cell) = cell
                {
                    xml.detach(cell);
                }
            }
            _ => {
                let Some(props) = xml.parent(node) else {
                    return Ok(());
                };
                xml.detach(node);
                if accept || xml.is(props, "numPr") {
                    return Ok(());
                }
                // Put the old properties back, keeping what the change does not describe.
                let old = xml.elements(node).next();
                for child in xml.elements(props).collect::<Vec<_>>() {
                    let stays = matches!(
                        xml.tag(child),
                        "sectPr"
                            | "ins"
                            | "del"
                            | "moveFrom"
                            | "moveTo"
                            | "headerReference"
                            | "footerReference"
                    ) || (xml.is(props, "pPr") && xml.is(child, "rPr"));
                    if !stays {
                        xml.detach(child);
                    }
                }
                if let Some(old) = old {
                    let first = xml.elements(props).next();
                    for child in xml.elements(old).collect::<Vec<_>>() {
                        match first {
                            Some(first) if !matches!(xml.tag(first), "ins" | "del") => {
                                xml.insert_before(first, child);
                            }
                            _ => xml.append(props, child),
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Takes away a paragraph's end, and a section break in it, so that it runs into the next
    /// paragraph. `deleted` says whether that was a deletion or taking back an insertion.
    fn remove_mark(&mut self, at: &At, deleted: bool) -> Result<(), String> {
        let xml = self.docx.xml(&at.part);
        if is_bare(xml, at.node) {
            return self.remove_bare(at);
        }
        let keep = !self.para(at).text.is_empty() || !deleted && has_original(xml, at.node);
        self.drop_section(&at.part, at.node)?;
        // A table after it leaves the paragraph as it is.
        let Some(next) = self.next_paragraph(at) else {
            return Ok(());
        };
        let track = std::mem::replace(&mut self.track, false);
        let result = self.absorb(&at.part, at.node, next, keep);
        self.track = track;
        result
    }

    fn drop_empty_wrappers(&mut self, part: &str) {
        let xml = self.docx.xml_mut(part);
        for node in xml.descendants(xml.root()) {
            if matches!(xml.tag(node), "hyperlink" | "fldSimple")
                && xml.elements(node).next().is_none()
            {
                xml.detach(node);
            }
        }
    }

    // --- Comments ---------------------------------------------------------------------------

    pub(super) fn comments_part(&mut self) -> Result<String, String> {
        self.ensure_part(
            "comments",
            "word/comments.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml",
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:comments {MAIN_NS}/>"#
            ),
        )
    }

    /// Adds a comment to the comments part. Returns its id.
    fn new_comment(&mut self, text: &str) -> Result<String, String> {
        if text.trim().is_empty() {
            return Err("A comment needs text.".into());
        }
        let part = self.comments_part()?;
        let body = self.style_id("annotation text", StyleKind::Paragraph)?;
        let mark = self.style_id("annotation reference", StyleKind::Character)?;
        let xml = self.docx.xml_mut(&part);
        let root = xml.root();
        let id = next_id(xml, "comment").to_string();
        let author = &self.options.author;
        let initials: String = author
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .take(3)
            .collect();
        let paras: String = text
            .trim()
            .lines()
            .enumerate()
            .map(|(index, line)| {
                let reference = if index == 0 {
                    format!(
                        r#"<w:r><w:rPr><w:rStyle w:val="{}"/></w:rPr><w:annotationRef/></w:r>"#,
                        escape(&mark)
                    )
                } else {
                    String::new()
                };
                format!(
                    r#"<w:p><w:pPr><w:pStyle w:val="{}"/></w:pPr>{reference}<w:r>{}</w:r></w:p>"#,
                    escape(&body),
                    super::text::run_content(line)
                )
            })
            .collect();
        let node = xml.fragment(&format!(
            r#"<w:comment w:id="{id}" w:author="{}" w:date="{}" w:initials="{}">{paras}</w:comment>"#,
            escape(author),
            escape(&self.options.date),
            escape(&initials)
        ))?;
        xml.append(root, node);
        self.docx.name_new_paragraphs(&part, node);
        Ok(id)
    }

    pub(super) fn comment_node(&self, id: &str) -> Result<(String, NodeId), String> {
        let missing =
            || format!("There is no comment {id}. Read the document with comments to see them.");
        let part = self.docx.related("comments").ok_or_else(missing)?;
        let xml = self.docx.xml(&part);
        let node = xml
            .all(xml.root(), "comment")
            .find(|c| xml.attr(*c, "id").as_deref() == Some(id))
            .ok_or_else(missing)?;
        Ok((part, node))
    }

    /// The id a comment's thread entry goes by.
    fn comment_key(&mut self, id: &str) -> Result<String, String> {
        let (part, node) = self.comment_node(id)?;
        let last = last_para(self.docx.xml(&part), node).ok_or("The comment is damaged.")?;
        let key = self.docx.parts[&part]
            .ids
            .get(&last)
            .cloned()
            .unwrap_or_default();
        self.docx.xml_mut(&part).set_attr(last, "w14:paraId", &key);
        Ok(key)
    }

    /// The thread entry of a comment.
    fn thread(&mut self, id: &str) -> Result<(String, NodeId), String> {
        let key = self.comment_key(id)?;
        let part = self.ensure_part(
            "commentsExtended",
            "word/commentsExtended.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"/>"#,
        )?;
        let xml = self.docx.xml_mut(&part);
        let root = xml.root();
        let found = xml.elements(root).find(|n| {
            xml.attr(*n, "paraId")
                .is_some_and(|p| p.eq_ignore_ascii_case(&key))
        });
        let node = match found {
            Some(node) => node,
            None => {
                let node = xml.fragment(&format!(
                    r#"<w15:commentEx w15:paraId="{key}" w15:done="0"/>"#
                ))?;
                xml.append(root, node);
                node
            }
        };
        Ok((part, node))
    }

    /// Gives a comment that is back its place in its thread. Threads go by the ids of the
    /// comments' paragraphs, so those are kept.
    pub(super) fn restore_thread(
        &mut self,
        (part, new): (&str, NodeId),
        (copied, from, old): (&Docx, &str, NodeId),
        id: &str,
    ) -> Result<(), String> {
        let source = &copied.parts[from];
        let own = |n: &NodeId| source.xml.is(*n, "p");
        let before = source.xml.descendants(old).into_iter().filter(own);
        let xml = self.docx.xml(part);
        let now = xml.descendants(new).into_iter().filter(|n| xml.is(*n, "p"));
        let pairs: Vec<(NodeId, String)> = now
            .zip(before)
            .filter_map(|(now, before)| Some((now, source.ids.get(&before)?.clone())))
            .filter(|(_, id)| self.docx.find_paragraph(id).is_none())
            .collect();
        if let Some(part) = self.docx.parts.get_mut(part) {
            part.ids.extend(pairs);
        }
        self.docx.name_new_paragraphs(part, new);
        let key = last_para(&source.xml, old).and_then(|p| source.ids.get(&p));
        let Some((extended, key)) = copied.related("commentsExtended").zip(key) else {
            return Ok(());
        };
        let xml = copied.xml(&extended);
        let entry = xml.elements(xml.root()).find(|n| {
            xml.attr(*n, "paraId")
                .is_some_and(|p| p.eq_ignore_ascii_case(key))
        });
        let Some(entry) = entry else {
            return Ok(());
        };
        let (part, new) = self.thread(id)?;
        for name in ["done", "paraIdParent"] {
            if let Some(value) = xml.attr(entry, name) {
                let to = self.docx.xml_mut(&part);
                to.set_attr(new, &format!("w15:{name}"), &value);
            }
        }
        Ok(())
    }

    pub(super) fn add_comment(
        &mut self,
        at: &At,
        start: usize,
        end: usize,
        text: &str,
    ) -> Result<String, String> {
        if at.part != self.docx.main {
            return Err(
                "Comments go on the body of the document, not on headers, footers, or notes."
                    .into(),
            );
        }
        let id = self.new_comment(text)?;
        self.thread(&id)?;
        let mark = self.style_id("annotation reference", StyleKind::Character)?;
        let first = self
            .docx
            .xml_mut(&at.part)
            .fragment(&format!(r#"<w:commentRangeStart w:id="{id}"/>"#))?;
        let last = self
            .docx
            .xml_mut(&at.part)
            .fragment(&format!(r#"<w:commentRangeEnd w:id="{id}"/>"#))?;
        let reference = self.docx.xml_mut(&at.part).fragment(&format!(
            r#"<w:r><w:rPr><w:rStyle w:val="{}"/></w:rPr><w:commentReference w:id="{id}"/></w:r>"#,
            escape(&mark)
        ))?;
        // The end first, so that the start's offset still holds.
        self.insert_nodes(at, end, &[last, reference], false)?;
        self.insert_nodes(at, start, &[first], true)?;
        Ok(id)
    }

    pub(super) fn reply(&mut self, to: &str, text: &str) -> Result<String, String> {
        // Threads are one level deep: a reply to a reply joins the same thread.
        let parent = comments(&self.docx)
            .into_iter()
            .find(|c| c.id == to)
            .ok_or_else(|| {
                format!("There is no comment {to}. Read the document with comments to see them.")
            })?;
        let root = parent.parent.unwrap_or(parent.id);
        let key = self.comment_key(&root)?;
        self.thread(&root)?;
        let id = self.new_comment(text)?;
        let (part, entry) = self.thread(&id)?;
        self.docx
            .xml_mut(&part)
            .set_attr(entry, "w15:paraIdParent", &key);
        // The reply marks the same text as the comment it answers.
        let main = self.docx.main.clone();
        let xml = self.docx.xml_mut(&main);
        for node in xml.descendants(xml.root()) {
            if !matches!(
                xml.tag(node),
                "commentRangeStart" | "commentRangeEnd" | "commentReference"
            ) || xml.attr(node, "id").as_deref() != Some(&*root)
            {
                continue;
            }
            let source = if xml.is(node, "commentReference") {
                xml.parent(node).unwrap_or(node)
            } else {
                node
            };
            let copy = xml.clone_subtree(source)?;
            let target = if source == node {
                copy
            } else {
                xml.child(copy, "commentReference").unwrap_or(copy)
            };
            xml.set_attr(target, "w:id", &id);
            xml.insert_after(source, copy);
        }
        Ok(id)
    }

    pub(super) fn resolve_comment(&mut self, id: &str, resolved: bool) -> Result<(), String> {
        let (part, entry) = self.thread(id)?;
        let value = if resolved { "1" } else { "0" };
        self.docx.xml_mut(&part).set_attr(entry, "w15:done", value);
        Ok(())
    }

    /// Deletes a comment and its replies.
    pub(super) fn delete_comment(&mut self, id: &str) -> Result<(), String> {
        self.comment_node(id)?;
        let going: Vec<String> = comments(&self.docx)
            .into_iter()
            .filter(|c| c.id == id || c.parent.as_deref() == Some(id))
            .map(|c| c.id)
            .collect();
        let main = self.docx.main.clone();
        let xml = self.docx.xml_mut(&main);
        for node in xml.descendants(xml.root()) {
            let ours = matches!(
                xml.tag(node),
                "commentRangeStart" | "commentRangeEnd" | "commentReference"
            ) && xml
                .attr(node, "id")
                .is_some_and(|i| going.iter().any(|g| *g == *i));
            if !ours {
                continue;
            }
            let parent = xml.parent(node);
            xml.detach(node);
            if let Some(run) = parent.filter(|p| xml.is(*p, "r"))
                && xml.elements(run).all(|n| xml.is(n, "rPr"))
            {
                xml.detach(run);
            }
        }
        for id in going {
            self.drop_comment(&id)?;
        }
        Ok(())
    }

    /// Takes a comment out of the comments part.
    pub(super) fn drop_comment(&mut self, id: &str) -> Result<(), String> {
        let Ok((part, node)) = self.comment_node(id) else {
            return Ok(());
        };
        let key = self.comment_key(id)?;
        self.docx.xml_mut(&part).detach(node);
        if let Some(extended) = self.docx.related("commentsExtended") {
            let xml = self.docx.xml_mut(&extended);
            for entry in xml.elements(xml.root()).collect::<Vec<_>>() {
                if xml
                    .attr(entry, "paraId")
                    .is_some_and(|p| p.eq_ignore_ascii_case(&key))
                {
                    xml.detach(entry);
                }
            }
        }
        Ok(())
    }

    // --- Footnotes --------------------------------------------------------------------------

    pub(super) fn footnotes_part(&mut self) -> Result<String, String> {
        self.notes_part("footnote")
    }

    pub(super) fn endnotes_part(&mut self) -> Result<String, String> {
        self.notes_part("endnote")
    }

    fn notes_part(&mut self, note: &str) -> Result<String, String> {
        self.ensure_part(
            &format!("{note}s"),
            &format!("word/{note}s.xml"),
            &format!("application/vnd.openxmlformats-officedocument.wordprocessingml.{note}s+xml"),
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:{note}s {MAIN_NS}><w:{note} w:type="separator" w:id="-1"><w:p><w:pPr><w:spacing w:after="0" w:line="240" w:lineRule="auto"/></w:pPr><w:r><w:separator/></w:r></w:p></w:{note}><w:{note} w:type="continuationSeparator" w:id="0"><w:p><w:pPr><w:spacing w:after="0" w:line="240" w:lineRule="auto"/></w:pPr><w:r><w:continuationSeparator/></w:r></w:p></w:{note}></w:{note}s>"#
            ),
        )
    }

    pub(super) fn add_footnote(
        &mut self,
        at: &At,
        offset: usize,
        text: &str,
    ) -> Result<(), String> {
        if at.part != self.docx.main {
            return Err("Footnotes go in the body of the document.".into());
        }
        let part = self.footnotes_part()?;
        let style = self.style_id("footnote text", StyleKind::Paragraph)?;
        let mark = self.style_id("footnote reference", StyleKind::Character)?;
        let xml = self.docx.xml_mut(&part);
        let root = xml.root();
        let id = next_id(xml, "footnote").max(1);
        let node = xml.fragment(&format!(
            r#"<w:footnote w:id="{id}"><w:p><w:pPr><w:pStyle w:val="{}"/></w:pPr><w:r><w:rPr><w:rStyle w:val="{mark}"/></w:rPr><w:footnoteRef/></w:r><w:r>{}</w:r></w:p></w:footnote>"#,
            escape(&style),
            super::text::run_content(&format!(" {}", text.trim())),
            mark = escape(&mark),
        ))?;
        xml.append(root, node);
        self.docx.name_new_paragraphs(&part, node);
        let mut run = self.docx.xml_mut(&at.part).fragment(&format!(
            r#"<w:r><w:rPr><w:rStyle w:val="{}"/></w:rPr><w:footnoteReference w:id="{id}"/></w:r>"#,
            escape(&mark)
        ))?;
        if self.track {
            let tag = self.change_tag("ins");
            let xml = self.docx.xml_mut(&at.part);
            let wrapper = xml.fragment(&tag)?;
            xml.append(wrapper, run);
            run = wrapper;
        }
        self.insert_nodes(at, offset, &[run], false)
    }
}
